//! The entity hierarchy of a capture, for the modal's outliner and its tree outline
//! (review_0003 C03, F01): from the sidecar's `hierarchy` table (captures since 0.6), else
//! pieced together from what older sidecars have — each `components` entry's `ancestors` and
//! the tables' names.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

/// One entity of the tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct TreeNode {
    pub(super) parent: Option<u64>,
    pub(super) children: Vec<u64>,
    /// Children the capture didn't list (past its per-entity limit).
    pub(super) more: u64,
    pub(super) name: Option<String>,
    pub(super) kind: Option<String>,
    /// Its components' short type names (captures since 0.10), for the search.
    pub(super) components: Vec<String>,
}

/// The entities a capture knows the place of.
#[derive(Clone, Debug, Default)]
pub(super) struct Tree {
    nodes: HashMap<u64, TreeNode>,
}

/// The most component names kept of an entity, and the longest field kept (in chars): a
/// sidecar is untrusted, and every field is matched on each keystroke of a search.
pub(super) const MAX_COMPONENTS: usize = 64;
pub(super) const MAX_FIELD_CHARS: usize = 160;

/// The most rows the outliner shows (the rest are counted).
pub(super) const MAX_ROWS: usize = 200;
/// The deepest a walk up or down the tree goes: a sidecar is untrusted input, and a cycle in
/// it must end.
const MAX_DEPTH: usize = 64;

/// `12v3`: an entity without a name, as Bevy writes it (index, generation), rather than its
/// 64 bits (`entity 4294966755`, review_0003 C03).
pub(super) fn entity_text(bits: u64) -> String {
    bevy::prelude::Entity::try_from_bits(bits)
        .map_or_else(|| bits.to_string(), |entity| entity.to_string())
}

impl Tree {
    pub(super) fn from_sidecar(sidecar: &Value) -> Self {
        let mut tree = Tree::default();
        if let Some(table) = sidecar["hierarchy"].as_object() {
            for (id, entry) in table {
                let Ok(id) = id.parse::<u64>() else { continue };
                tree.nodes.insert(
                    id,
                    TreeNode {
                        parent: entry["parent"].as_u64(),
                        children: entry["children"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_u64)
                            .collect(),
                        more: entry["more"].as_u64().unwrap_or(0),
                        name: text(&entry["name"]),
                        kind: text(&entry["kind"]),
                        components: entry["components"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .take(MAX_COMPONENTS)
                            .map(|name| name.chars().take(MAX_FIELD_CHARS).collect())
                            .collect(),
                    },
                );
            }
            return tree;
        }
        // An older sidecar: parents from each components entry's ancestors.
        if let Some(components) = sidecar["components"].as_object() {
            for (id, entry) in components {
                let Ok(id) = id.parse::<u64>() else { continue };
                let mut child = id;
                for ancestor in entry["ancestors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .take(MAX_DEPTH)
                {
                    tree.link(child, ancestor);
                    child = ancestor;
                }
                if let Some(name) = text(&entry["name"]) {
                    tree.nodes.entry(id).or_default().name = Some(name);
                }
            }
        }
        for table in ["entities", "ui"] {
            for row in sidecar[table].as_array().into_iter().flatten() {
                if let (Some(id), Some(name)) = (row["entity"].as_u64(), text(&row["name"])) {
                    tree.nodes.entry(id).or_default().name.get_or_insert(name);
                }
            }
        }
        tree
    }

    fn link(&mut self, child: u64, parent: u64) {
        if child == parent {
            return;
        }
        let node = self.nodes.entry(child).or_default();
        if node.parent.is_some() {
            return;
        }
        node.parent = Some(parent);
        let parent = self.nodes.entry(parent).or_default();
        if !parent.children.contains(&child) {
            parent.children.push(child);
        }
    }

    /// Every entity the tree knows.
    pub(super) fn entities(&self) -> impl Iterator<Item = u64> + '_ {
        self.nodes.keys().copied()
    }

    pub(super) fn get(&self, entity: u64) -> Option<&TreeNode> {
        self.nodes.get(&entity)
    }

    /// `entity`'s ancestors, nearest first.
    pub(super) fn ancestors(&self, entity: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut next = self.get(entity).and_then(|node| node.parent);
        while let Some(parent) = next {
            if out.len() >= MAX_DEPTH || out.contains(&parent) || parent == entity {
                break;
            }
            out.push(parent);
            next = self.get(parent).and_then(|node| node.parent);
        }
        out
    }

    pub(super) fn root_of(&self, entity: u64) -> u64 {
        self.ancestors(entity).last().copied().unwrap_or(entity)
    }

    /// Every entity under `root` (itself included), at most `limit`.
    pub(super) fn subtree(&self, root: u64, limit: usize) -> Vec<u64> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![(root, 0)];
        while let Some((entity, depth)) = stack.pop() {
            if out.len() >= limit || depth > MAX_DEPTH || !seen.insert(entity) {
                continue;
            }
            out.push(entity);
            if let Some(node) = self.get(entity) {
                stack.extend(node.children.iter().rev().map(|&child| (child, depth + 1)));
            }
        }
        out
    }

    /// Its own name, else — for a part of something named — the nearest named ancestor and
    /// what it is (`goblin_1 › mesh`), else what it is and its id (`mesh 12v3`). `fallback`
    /// is what the tables call it (a UI node's text), used before the ancestor's name.
    pub(super) fn label(&self, entity: u64, fallback: Option<String>) -> String {
        let node = self.get(entity);
        if let Some(name) = node.and_then(|node| node.name.clone()) {
            return name;
        }
        if let Some(fallback) = fallback {
            return fallback;
        }
        let what = node
            .and_then(|node| node.kind.clone())
            .unwrap_or_else(|| "part".to_owned());
        match self
            .ancestors(entity)
            .into_iter()
            .find_map(|ancestor| self.get(ancestor)?.name.clone())
        {
            Some(owner) => format!("{owner} › {what} {}", entity_text(entity)),
            None if node.and_then(|node| node.kind.as_ref()).is_some() => {
                format!("{what} {}", entity_text(entity))
            }
            None => format!("entity {}", entity_text(entity)),
        }
    }

    /// The tops of the capture's trees: entities without a parent the capture knows. Named
    /// ones first, by name; then the rest by what they are and their id — a stable order to
    /// walk.
    pub(super) fn roots(&self) -> Vec<u64> {
        let mut roots: Vec<u64> = self
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.parent
                    .is_none_or(|parent| !self.nodes.contains_key(&parent))
            })
            .map(|(&id, _)| id)
            .collect();
        roots.sort_by_cached_key(|&id| {
            let node = self.get(id);
            (
                node.and_then(|node| node.name.as_ref()).is_none(),
                node.and_then(|node| node.name.clone())
                    .unwrap_or_default()
                    .to_lowercase(),
                node.and_then(|node| node.kind.clone()).unwrap_or_default(),
                id,
            )
        });
        roots
    }

    /// The outliner's rows: every tree of the capture from its root ([`Tree::roots`]), so
    /// something can be found and picked here rather than in the image; with a `selected`
    /// entity, each entity on the path to it expanded, and it; and whatever is in `open`;
    /// every other entity with children folded. At most [`MAX_ROWS`].
    /// `selected` is the active pick (the last, which ↑ ↓ walk from); `picked` every pick
    /// (Shift+click adds), each marked and opened the way to.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rows(
        &self,
        selected: Option<u64>,
        picked: &BTreeSet<u64>,
        open: &BTreeSet<u64>,
        closed: &BTreeSet<u64>,
        hovered: Option<u64>,
        on_screen: &dyn Fn(u64) -> bool,
        matches: Option<&BTreeMap<u64, u32>>,
    ) -> (Vec<Value>, usize) {
        // A search on: only the matches and the way to each, opened, siblings best first (the
        // best score in each subtree), as Blender's outliner filters.
        let best_in: Option<HashMap<u64, u32>> = matches.map(|matches| {
            let mut best_in = HashMap::new();
            for (&entity, &score) in matches {
                for at in std::iter::once(entity).chain(self.ancestors(entity)) {
                    let best = best_in.entry(at).or_insert(score);
                    *best = (*best).max(score);
                }
            }
            best_in
        });
        let shown = |entities: &[u64]| -> Vec<u64> {
            match &best_in {
                None => entities.to_vec(),
                Some(best_in) => {
                    let mut shown: Vec<u64> = entities
                        .iter()
                        .copied()
                        .filter(|entity| best_in.contains_key(entity))
                        .collect();
                    shown.sort_by_key(|entity| std::cmp::Reverse(best_in[entity]));
                    shown
                }
            }
        };
        let mut path: BTreeSet<u64> = BTreeSet::new();
        for &pick in picked.iter().chain(selected.iter()) {
            path.extend(self.ancestors(pick));
            path.insert(pick);
        }
        let is_picked = |entity: u64| Some(entity) == selected || picked.contains(&entity);
        let mut rows = Vec::new();
        let mut hidden = 0usize;
        let mut seen = BTreeSet::new();
        let mut stack: Vec<(u64, usize)> = shown(&self.roots())
            .into_iter()
            .rev()
            .map(|root| (root, 0))
            .collect();
        if let Some(selected) = selected
            && self.get(selected).is_none()
        {
            stack.clear();
        }
        while let Some((entity, depth)) = stack.pop() {
            if depth > MAX_DEPTH || !seen.insert(entity) {
                continue;
            }
            if rows.len() >= MAX_ROWS {
                hidden += 1;
                continue;
            }
            let node = self.get(entity);
            let children = node.map_or(&[][..], |node| &node.children[..]);
            let more = node.map_or(0, |node| node.more);
            let listed = shown(children);
            let expanded = !listed.is_empty()
                && !closed.contains(&entity)
                && (best_in.is_some() || path.contains(&entity) || open.contains(&entity));
            rows.push(json!({
                "entity": entity,
                "label": self.label(entity, None),
                "kind": node.and_then(|node| node.kind.clone()),
                "depth": depth,
                "indent": depth * 14,
                "children": children.len() as u64 + more,
                "expanded": expanded,
                "selected": is_picked(entity),
                "on_path": path.contains(&entity) && !is_picked(entity),
                "hovered": Some(entity) == hovered,
                "on_screen": on_screen(entity),
                "match": matches.is_some_and(|matches| matches.contains_key(&entity)),
                "context": matches.is_some_and(|matches| !matches.contains_key(&entity)),
            }));
            if expanded {
                stack.extend(listed.iter().rev().map(|&child| (child, depth + 1)));
            }
        }
        (rows, hidden)
    }
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(index: u32) -> u64 {
        bevy::prelude::Entity::from_raw_u32(index)
            .unwrap()
            .to_bits()
    }

    fn sample() -> Value {
        let (goblin, body, sword, mesh, lamp) = (bits(5), bits(6), bits(7), bits(8), bits(9));
        json!({
            "hierarchy": {
                goblin.to_string(): {"children": [body, sword], "name": "goblin_1"},
                body.to_string(): {"parent": goblin, "children": [mesh]},
                sword.to_string(): {"parent": goblin, "children": [], "name": "sword"},
                mesh.to_string(): {"parent": body, "children": [], "kind": "mesh"},
                lamp.to_string(): {"children": [], "kind": "light"},
            }
        })
    }

    /// A part of something named is called after it; an unnamed entity by what it is and its
    /// index and generation, never its 64 bits.
    #[test]
    fn parts_are_named_after_their_owner() {
        let tree = Tree::from_sidecar(&sample());
        assert_eq!(tree.label(bits(8), None), "goblin_1 › mesh 8v0");
        assert_eq!(tree.label(bits(6), None), "goblin_1 › part 6v0");
        assert_eq!(tree.label(bits(7), None), "sword");
        assert_eq!(tree.label(bits(9), None), "light 9v0");
        assert_eq!(tree.label(bits(10), None), "entity 10v0");
        assert_eq!(tree.label(bits(8), Some("“Gold”".into())), "“Gold”");
        assert_eq!(tree.root_of(bits(8)), bits(5));
        assert_eq!(
            tree.subtree(bits(5), 100),
            [bits(5), bits(6), bits(8), bits(7)]
        );
        assert_eq!(tree.subtree(bits(5), 2).len(), 2);
    }

    /// The outliner opens the path to the selection and the selection; everything else with
    /// children is folded unless opened, and a closed row stays closed.
    #[test]
    fn the_outliner_opens_the_path_to_the_selection() {
        let tree = Tree::from_sidecar(&sample());
        let none = BTreeSet::new();
        let visible = |_: u64| true;
        // Nothing picked: every tree, folded, named roots first.
        let (rows, _) = tree.rows(None, &BTreeSet::new(), &none, &none, None, &visible, None);
        let labels: Vec<&str> = rows
            .iter()
            .map(|row| row["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["goblin_1", "light 9v0"]);
        assert_eq!(rows[0]["expanded"], json!(false));
        let (rows, hidden) = tree.rows(
            Some(bits(7)),
            &BTreeSet::new(),
            &none,
            &none,
            None,
            &visible,
            None,
        );
        let labels: Vec<&str> = rows
            .iter()
            .map(|row| row["label"].as_str().unwrap())
            .collect();
        assert_eq!(
            labels,
            ["goblin_1", "goblin_1 › part 6v0", "sword", "light 9v0"]
        );
        assert_eq!(hidden, 0);
        assert_eq!(rows[1]["expanded"], json!(false), "the body is folded");
        assert_eq!(rows[1]["children"], json!(1));
        assert_eq!(rows[2]["selected"], json!(true));
        assert_eq!(rows[0]["on_path"], json!(true));
        let open: BTreeSet<u64> = [bits(6)].into();
        let (rows, _) = tree.rows(
            Some(bits(7)),
            &BTreeSet::new(),
            &open,
            &none,
            Some(bits(8)),
            &visible,
            None,
        );
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[2]["hovered"], json!(true));
        assert_eq!(rows[2]["indent"], json!(28));
        let closed: BTreeSet<u64> = [bits(5)].into();
        let (rows, _) = tree.rows(
            Some(bits(7)),
            &BTreeSet::new(),
            &none,
            &closed,
            None,
            &visible,
            None,
        );
        assert_eq!(rows.len(), 2, "the root closed by hand");
    }

    /// An older sidecar: the tree from the components' ancestors and the tables' names; a
    /// cycle in an untrusted sidecar ends.
    #[test]
    fn older_sidecars_give_the_tree_from_ancestors() {
        let (goblin, mesh) = (bits(5), bits(8));
        let sidecar = json!({
            "components": {
                mesh.to_string(): {"ancestors": [bits(6), goblin], "values": {}},
                goblin.to_string(): {"values": {}, "name": "goblin_1"},
            },
            "entities": [{"entity": mesh, "name": null}],
        });
        let tree = Tree::from_sidecar(&sidecar);
        assert_eq!(tree.label(mesh, None), "goblin_1 › part 8v0");
        assert_eq!(tree.subtree(goblin, 100), [goblin, bits(6), mesh]);
        let cyclic = json!({"hierarchy": {
            "1": {"parent": 2, "children": [2]},
            "2": {"parent": 1, "children": [1]},
        }});
        let tree = Tree::from_sidecar(&cyclic);
        assert!(tree.ancestors(1).len() <= 2);
        assert_eq!(tree.subtree(1, 100), [1, 2]);
        let none = BTreeSet::new();
        assert!(
            tree.rows(
                Some(1),
                &BTreeSet::new(),
                &none,
                &none,
                None,
                &|_| true,
                None
            )
            .0
            .len()
                <= 2
        );
        assert!(
            tree.rows(None, &BTreeSet::new(), &none, &none, None, &|_| true, None)
                .0
                .is_empty(),
            "no root"
        );
    }

    /// A search shows only the matches and the way to each, opened, siblings best first; the
    /// ancestors are context, not matches.
    #[test]
    fn a_search_shows_the_matches_in_their_trees_best_first() {
        let tree = Tree::from_sidecar(&sample());
        let none = BTreeSet::new();
        let visible = |_: u64| true;
        // The light and the sword match, the sword better.
        let matches = BTreeMap::from([(bits(9), 50), (bits(7), 90)]);
        let (rows, _) = tree.rows(
            None,
            &BTreeSet::new(),
            &none,
            &none,
            None,
            &visible,
            Some(&matches),
        );
        let labels: Vec<&str> = rows
            .iter()
            .map(|row| row["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["goblin_1", "sword", "light 9v0"]);
        assert_eq!(rows[0]["context"], json!(true));
        assert_eq!(rows[0]["expanded"], json!(true));
        assert_eq!(rows[1]["match"], json!(true));
        let closed = BTreeSet::from([bits(5)]);
        let (rows, _) = tree.rows(
            None,
            &BTreeSet::new(),
            &none,
            &closed,
            None,
            &visible,
            Some(&matches),
        );
        assert_eq!(rows.len(), 2, "a match's way can still be folded by hand");
        let (rows, _) = tree.rows(
            None,
            &BTreeSet::new(),
            &none,
            &none,
            None,
            &visible,
            Some(&BTreeMap::new()),
        );
        assert!(rows.is_empty(), "nothing found");
    }
}
