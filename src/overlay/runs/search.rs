//! The capture modal's entity search: the filter field above the outliner.
//!
//! When a capture loads, every entity in its tree gets a list of short text fields
//! ([`SearchIndex::build`]):
//! - its label, name and kind;
//! - its id as Bevy writes it (`12v3`) and as its 64 bits;
//! - its components' type names (`Camera3d`, `Goblin`; captures since 0.10);
//! - each recorded value flattened to `component.field=value` (`goblin.speed=1.2`);
//! - the text a UI node shows.
//!
//! A query is matched with Helix's fuzzy matcher (`nucleo-matcher`), case ignored. Its words,
//! split on spaces, must all match: each word on its own, against one field at a time, so
//! `gob2` finds `goblin_2` but no word is matched across two fields. The fzf syntax works:
//! `'exact`, `^prefix`, `suffix$`, `!not`. Entities scoring under half the best score are
//! dropped, so a loose scattering of letters doesn't list everything; the outliner lists the
//! rest best first ([`super::hierarchy::Tree::rows`] orders siblings by their subtree's best
//! score while a filter is on).

use std::collections::BTreeMap;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32String};
use serde_json::Value;

use super::hierarchy::{MAX_FIELD_CHARS, Tree, entity_text};

/// The most value fields kept of an entity, and how deep a value is flattened.
const MAX_VALUE_FIELDS: usize = 128;
const MAX_VALUE_DEPTH: usize = 8;
/// The longest query matched, in chars.
const MAX_QUERY_CHARS: usize = 200;

/// Each entity's fields, ready to match.
#[derive(Default)]
pub(super) struct SearchIndex {
    entries: Vec<(u64, Vec<Utf32String>)>,
}

impl SearchIndex {
    pub(super) fn build(tree: &Tree, sidecar: Option<&Value>) -> Self {
        let mut ui_text: BTreeMap<u64, String> = BTreeMap::new();
        if let Some(sidecar) = sidecar {
            for row in sidecar["ui"].as_array().into_iter().flatten() {
                if let (Some(entity), Some(text)) = (row["entity"].as_u64(), row["text"].as_str()) {
                    ui_text.insert(entity, text.to_owned());
                }
            }
        }
        let mut entities: Vec<u64> = tree.entities().collect();
        entities.sort_unstable();
        let entries = entities
            .into_iter()
            .map(|entity| {
                let mut fields: Vec<String> = vec![
                    tree.label(entity, None),
                    entity_text(entity),
                    entity.to_string(),
                ];
                if let Some(node) = tree.get(entity) {
                    fields.extend(node.name.clone());
                    fields.extend(node.kind.clone());
                    fields.extend(node.components.iter().cloned());
                }
                if let Some(text) = ui_text.get(&entity) {
                    fields.push(text.clone());
                }
                if let Some(values) =
                    sidecar.and_then(|s| s["components"][entity.to_string()]["values"].as_object())
                {
                    let mut flat = Vec::new();
                    for (component, value) in values {
                        fields.push(component.clone());
                        flatten(&component.to_lowercase(), value, 0, &mut flat);
                    }
                    fields.extend(flat.into_iter().take(MAX_VALUE_FIELDS));
                }
                fields.sort();
                fields.dedup();
                let fields = fields
                    .into_iter()
                    .filter(|field| !field.trim().is_empty())
                    .map(|field| {
                        Utf32String::from(field.chars().take(MAX_FIELD_CHARS).collect::<String>())
                    })
                    .collect();
                (entity, fields)
            })
            .collect();
        SearchIndex { entries }
    }

    /// The entities `query` finds, with their scores; `None` for a blank query (no filter).
    pub(super) fn search(&self, query: &str) -> Option<BTreeMap<u64, u32>> {
        let query: String = query.chars().take(MAX_QUERY_CHARS).collect();
        if query.trim().is_empty() {
            return None;
        }
        let pattern = Pattern::parse(&query, CaseMatching::Ignore, Normalization::Smart);
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut found = BTreeMap::new();
        'entities: for (entity, fields) in &self.entries {
            let mut total = 0u32;
            for atom in &pattern.atoms {
                if atom.negative {
                    // A negative word drops the entity if any field has it.
                    if fields
                        .iter()
                        .any(|field| atom.score(field.slice(..), &mut matcher).is_none())
                    {
                        continue 'entities;
                    }
                    continue;
                }
                let best = fields
                    .iter()
                    .filter_map(|field| atom.score(field.slice(..), &mut matcher))
                    .max();
                match best {
                    Some(score) => total += u32::from(score),
                    None => continue 'entities,
                }
            }
            found.insert(*entity, total);
        }
        let best = found.values().copied().max().unwrap_or(0);
        found.retain(|_, score| *score * 2 >= best);
        Some(found)
    }
}

/// `value` under `path` as `path.field=value` lines (lowercase paths; floats that came from
/// an `f32` printed as one: `1.2`, not `1.2000000476837158`).
fn flatten(path: &str, value: &Value, depth: usize, out: &mut Vec<String>) {
    if out.len() >= MAX_VALUE_FIELDS || depth > MAX_VALUE_DEPTH {
        return;
    }
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                flatten(
                    &format!("{path}.{}", key.to_lowercase()),
                    value,
                    depth + 1,
                    out,
                );
            }
        }
        Value::Array(items) => {
            // A short list of scalars (a vector, a color) reads best on one line.
            if items.len() <= 4
                && items
                    .iter()
                    .all(|item| !item.is_object() && !item.is_array())
            {
                let parts: Vec<String> = items.iter().map(scalar).collect();
                out.push(format!("{path}=[{}]", parts.join(", ")));
            }
            for (i, item) in items.iter().enumerate() {
                flatten(&format!("{path}.{i}"), item, depth + 1, out);
            }
        }
        _ => out.push(format!("{path}={}", scalar(value))),
    }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if !number.is_i64() && !number.is_u64() => {
                let short = float as f32;
                if f64::from(short) == float {
                    short.to_string()
                } else {
                    float.to_string()
                }
            }
            _ => number.to_string(),
        },
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bits(index: u32) -> u64 {
        bevy::prelude::Entity::from_raw_u32(index)
            .unwrap()
            .to_bits()
    }

    fn sample() -> (Tree, Value) {
        let (camera, goblin, mesh, goblin2, chest, label) =
            (bits(1), bits(2), bits(3), bits(4), bits(5), bits(6));
        let sidecar = json!({
            "hierarchy": {
                camera.to_string(): {"children": [], "kind": "camera",
                    "components": ["Camera", "Camera3d", "Transform"]},
                goblin.to_string(): {"children": [mesh], "name": "goblin_1",
                    "components": ["Goblin", "Name", "Transform"]},
                mesh.to_string(): {"parent": goblin, "children": [], "kind": "mesh",
                    "components": ["Mesh3d", "Transform"]},
                goblin2.to_string(): {"children": [], "name": "goblin_2",
                    "components": ["Goblin", "Name"]},
                chest.to_string(): {"children": [], "name": "chest",
                    "components": ["Chest", "Name"]},
                label.to_string(): {"children": [], "kind": "text",
                    "components": ["Node", "Text"]},
            },
            "components": {
                goblin.to_string(): {"ancestors": [], "values": {"Goblin":
                    {"chasing": false, "speed": 1.2000000476837158, "from": [-14.0, 7.0]}}},
                goblin2.to_string(): {"ancestors": [], "values": {"Goblin":
                    {"chasing": true, "speed": 2.5, "from": [3.0, 4.0]}}},
                chest.to_string(): {"ancestors": [], "values": {"Chest": {"open": false,
                    "loot": "Ring of Opening"}}},
            },
            "ui": [{"entity": label, "rect": [0, 0, 10, 10], "text": "Find the Ring"}],
        });
        (Tree::from_sidecar(&sidecar), sidecar)
    }

    /// The entities found, by index.
    fn found(index: &SearchIndex, query: &str) -> Vec<u32> {
        let mut found: Vec<u32> = index
            .search(query)
            .unwrap()
            .into_keys()
            .filter_map(bevy::prelude::Entity::try_from_bits)
            .map(|entity| entity.index_u32())
            .collect();
        found.sort_unstable();
        found
    }

    /// The best-scoring entity's index.
    fn best(index: &SearchIndex, query: &str) -> u32 {
        let found = index.search(query).unwrap();
        let (&entity, _) = found.iter().max_by_key(|(_, score)| **score).unwrap();
        bevy::prelude::Entity::try_from_bits(entity)
            .unwrap()
            .index_u32()
    }

    /// Entities are found by component type, by name loosely spelled, by a value, by an id,
    /// by UI text; every word must match, and a negative word drops.
    #[test]
    fn entities_are_found_by_components_values_and_loose_names() {
        let (tree, sidecar) = sample();
        let index = SearchIndex::build(&tree, Some(&sidecar));
        assert!(
            index.search("  ").is_none(),
            "a blank query filters nothing"
        );
        assert_eq!(found(&index, "Camera3D"), [1], "case ignored");
        assert_eq!(found(&index, "Goblin"), [2, 3, 4]);
        // Fuzzy: goblin_2 first (goblin_1's `goblin.speed=1.2` also has g-o-b-2, further apart).
        assert_eq!(best(&index, "gob2"), 4, "fuzzy: goblin_2");
        assert_eq!(best(&index, "chst"), 5, "fuzzy: chest");
        assert_eq!(found(&index, "chasing=true"), [4]);
        assert_eq!(found(&index, "speed=1.2"), [2], "f32 values print short");
        assert_eq!(found(&index, "goblin !chasing=true"), [2, 3]);
        assert_eq!(found(&index, "mesh3d goblin"), [3], "every word");
        assert_eq!(found(&index, "ring opening"), [5], "a string value");
        assert_eq!(found(&index, "find the ring"), [6], "a UI node's text");
        assert_eq!(found(&index, "5v0"), [5], "an id as Bevy writes it");
        assert_eq!(found(&index, &bits(5).to_string()), [5], "an id's bits");
        assert_eq!(found(&index, "[-14, 7]"), [2], "a vector");
        assert!(found(&index, "zzqx").is_empty());
    }

    /// A hostile sidecar's long fields and deep values stay bounded.
    #[test]
    fn fields_are_bounded() {
        let mut deep = json!(1);
        for _ in 0..100 {
            deep = json!({"a": deep});
        }
        let wide: serde_json::Map<String, Value> =
            (0..1000).map(|i| (format!("f{i}"), json!(i))).collect();
        let sidecar = json!({
            "hierarchy": {bits(1).to_string(): {"children": [], "name": "x".repeat(10_000)}},
            "components": {bits(1).to_string(): {"values": {"Deep": deep, "Wide": wide}}},
        });
        let tree = Tree::from_sidecar(&sidecar);
        let index = SearchIndex::build(&tree, Some(&sidecar));
        let (_, fields) = &index.entries[0];
        assert!(fields.len() <= 8 + MAX_VALUE_FIELDS, "{}", fields.len());
        assert!(fields.iter().all(|field| field.len() <= MAX_FIELD_CHARS));
        assert!(index.search(&"q".repeat(100_000)).unwrap().is_empty());
    }
}
