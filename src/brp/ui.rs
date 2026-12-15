//! Agent vision aids, part one: `game/ui` gives labeled rects + text instead of OCR. (Part
//! two, the agent cursor, is [`super::cursor`].) Everything here exists so a vision model
//! reads LESS off the pixels.

use super::*;

/// The nodes payload of the last `game/ui` dump served in full. If the next read's filtered
/// node list hashes identically, the response omits `nodes` (`unchanged: true`) — agents
/// re-read the UI after every input mostly to check "did anything change", and the full dump
/// is the most expensive repeated read. Hashing the *filtered* node list means a changed
/// filter is a changed hash (full dump).
#[derive(Resource, Default)]
pub(crate) struct LastUiDump {
    hash: Option<u64>,
}

/// `game/ui` read filters.
#[derive(Default)]
pub(crate) struct UiFilter {
    pub(crate) clickable_only: bool,
    pub(crate) text_contains: Option<String>,
}

impl UiFilter {
    pub(crate) fn from_params(params: Option<&serde_json::Value>) -> Self {
        let get = |key: &str| {
            params
                .and_then(|p| p.get(key))
                .and_then(serde_json::Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        Self {
            clickable_only: params
                .and_then(|p| p.get("clickable_only"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            text_contains: get("text_contains").map(|s| s.to_lowercase()),
        }
    }

    pub(crate) fn keeps(&self, row_text: Option<&str>, clickable: bool) -> bool {
        if self.clickable_only && !clickable {
            return false;
        }
        match &self.text_contains {
            Some(needle) => row_text.is_some_and(|text| text.to_lowercase().contains(needle)),
            None => true,
        }
    }
}

/// `game/ui` — an accessibility-tree-style dump of the current UI: every laid-out node in
/// back-to-front render order with its rect **in screenshot pixel space** (the same space
/// `game/mouse`'s `move_to`/clicks consume), plus per-node text (a text block's `Text` +
/// `TextSpan` runs), clickability (a `bevy_ui` `Interaction` holder — buttons), pressed/hovered
/// state, bevy_picking's real hovered-entity set, and the mocked pointer's position. Turns
/// "find the button in the image and guess its pixel center" into "read the row, click its
/// rect" — and doubles as ground truth for verifying text actually rendered (a screenshot shows
/// tofu/blank for missing fonts; this shows the string either way, so disagreement between the
/// two localizes the failure).
///
/// Headless caveat: `interaction` mirrors `bevy_ui::Interaction`, and upstream's
/// `ui_focus_system` only updates `Interaction` for cameras rendering to a *window* — on an
/// offscreen target it stays `Idle`. The picking-backed fields (`pointer_hovered`,
/// `hovered_entities`) are the reliable headless hover/press signal; press state is additionally
/// visible through the mocked left button (`game/mouse` "button").
///
/// Node filtering: zero-size (`Display::None`/collapsed), invisible, and rotated nodes are
/// skipped (a rotated node's axis-aligned rect would be a lie). Text rows whose text is already
/// included in a dumped interactive ancestor's subtree (a button's label) are folded into that
/// ancestor and not emitted twice. The agent cursor's own overlay nodes are excluded. In
/// headless mode only nodes targeting the offscreen capture are dumped; windowed dumps
/// everything.
///
/// Read filters (optional params):
/// - `{"clickable_only": true}` — only interactive rows (the "find the button" read).
/// - `{"text_contains": "Play"}` — rows whose text matches (case-insensitive substring).
/// - `{"refresh": true}` — force a full dump even when the filtered node list is identical to
///   the last read.
///
/// Unchanged suppression: the filtered node list is hashed; identical to the previous read →
/// `{unchanged: true, node_count, pointer, hovered_entities}` **without** `nodes` (the agent
/// already holds that dump). The filter is part of the hash — a different filter is a
/// different read.
pub(crate) fn ui_dump_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    if !world.contains_resource::<UiStack>() {
        return Err(BrpError::internal(
            "no UI on this host (bevy_ui's UiPlugin is not added): game/ui has nothing to dump",
        ));
    }
    let filter = UiFilter::from_params(params.0.as_ref());
    let refresh = params
        .0
        .as_ref()
        .and_then(|p| p.get("refresh"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let mut dump = ui_dump_snapshot(world, &filter);

    let node_count = dump["nodes"].as_array().map(|nodes| nodes.len()).unwrap_or(0);
    let hash = hash_value(&dump["nodes"]);
    let unchanged = !refresh
        && world
            .get_resource::<LastUiDump>()
            .is_some_and(|last| last.hash == Some(hash));

    if let Some(mut last) = world.get_resource_mut::<LastUiDump>() {
        last.hash = Some(hash);
    }
    if unchanged {
        // The agent already holds this exact dump; keep only the cheap, changing fields.
        let mut payload = serde_json::Map::new();
        for key in ["pointer", "hovered_entities", "target_size"] {
            if let Some(value) = dump.get(key) {
                payload.insert(key.to_owned(), value.clone());
            }
        }
        payload.insert("unchanged".into(), json!(true));
        payload.insert("node_count".into(), json!(node_count));
        payload.insert(
            "note".into(),
            json!("nodes omitted — identical to the previous game/ui read; pass refresh:true to force a full dump"),
        );
        return Ok(serde_json::Value::Object(payload));
    }
    dump["node_count"] = json!(node_count);
    Ok(dump)
}

/// The [`ui_dump_method`] payload. See that function's doc comment for the semantics and the
/// read filters.
// `bevy_ui::Interaction` is deprecated in bevy 0.20 (→ `picking::hover::Hovered` + `ui::Pressed`),
// but it is still maintained (`ui_focus_system`) and still what bevy's own `Button` requires — and
// it is the documented source of the dump's `interaction` field. The dump already reads the new
// `Hovered` too; the full widgets migration is a separate change with its own verification.
#[expect(deprecated)]
fn ui_dump_snapshot(world: &mut World, filter: &UiFilter) -> serde_json::Value {
    let offscreen = world
        .get_resource::<CaptureTarget>()
        .map(|target| target.0.clone());

    // Headless: only nodes whose UI camera renders into the capture target. The vec is empty
    // (== unfiltered) in windowed mode, where every camera's node is fair game.
    let target_cameras: Vec<Entity> = match &offscreen {
        Some(handle) => {
            let mut cameras = world.query::<(Entity, &RenderTarget)>();
            cameras
                .iter(world)
                .filter(|(_, target)| {
                    target
                        .as_image()
                        .is_some_and(|image| image.id() == handle.id())
                })
                .map(|(entity, _)| entity)
                .collect()
        }
        None => Vec::new(),
    };

    let target_size = offscreen.as_ref().and_then(|handle| {
        world
            .get_resource::<Assets<Image>>()
            .and_then(|images| images.get(handle))
            .map(|image| image.size())
    });

    let pointer = pointer_target(world).map(|target| current_pointer_location(world, &target));
    let hovered_entities: Vec<Entity> = world
        .get_resource::<bevy::picking::hover::HoverMap>()
        .and_then(|map| map.0.get(&AGENT_POINTER))
        .map(|hits| hits.keys().copied().collect())
        .unwrap_or_default();

    // UiStack order IS render order (back-to-front) — the dump inherits it, so the model can
    // reason about occlusion ("a later row draws on top of an earlier one").
    let stack = world
        .get_resource::<UiStack>()
        .map(|stack| stack.uinodes.clone())
        .unwrap_or_default();

    // The host's clickable convention (e.g. an HTML-markup UI whose buttons declare
    // `data-on-click`-style hooks instead of `bevy_ui::Interaction`), evaluated up front over
    // the stack — the hook takes `&World`, which the per-row query pass below would otherwise
    // conflict with.
    let extra_clickable: std::collections::HashSet<Entity> = match world
        .get_resource::<McpHarnessConfig>()
        .and_then(|config| config.clickable.clone())
    {
        Some(clickable) => stack
            .iter()
            .copied()
            .filter(|&entity| clickable(world, entity))
            .collect(),
        None => Default::default(),
    };

    let mut nodes = world.query_filtered::<(
        &ComputedNode,
        &UiGlobalTransform,
        &ComputedUiTargetCamera,
        Option<&InheritedVisibility>,
        Option<&bevy::ui::Interaction>,
        Option<&bevy::ui::Pressed>,
        Option<&PickHovered>,
    ), (
        Without<AgentCursorRoot>,
        Without<AgentCursorBar>,
    )>();
    let mut texts = world.query::<&Text>();
    let mut spans = world.query::<&TextSpan>();
    let mut children = world.query::<&Children>();
    let mut parents = world.query::<&ChildOf>();

    // First pass: raw rows in stack order. A row is interactive iff it carries a `bevy_ui`
    // `Interaction` — the one interaction convention every bevy UI surface uses (the focus
    // system only updates nodes that have it) — or the host's `clickable` hook claims it.
    // Pressed/hovered come from `Interaction` itself, hovered also from picking's own
    // `Hovered` component.
    struct Row {
        entity: Entity,
        rect: [i32; 4],
        clickable: bool,
        interaction: Option<String>,
        text: Option<String>,
    }
    let mut rows = Vec::new();
    for &entity in &stack {
        let Ok((node, transform, target, visibility, interaction, pressed, hovered)) =
            nodes.get(world, entity)
        else {
            continue;
        };
        let size = node.size();
        if size == Vec2::ZERO {
            continue;
        }
        if visibility.is_some_and(|visibility| !visibility.get()) {
            continue;
        }
        if !target_cameras.is_empty()
            && !target
                .get()
                .is_some_and(|camera| target_cameras.contains(&camera))
        {
            continue;
        }
        // An axis-aligned rect of a rotated node would be a lie.
        let (_, angle, translation) = transform.to_scale_angle_translation();
        if angle.abs() > 0.01 {
            continue;
        }
        let clickable = interaction.is_some() || extra_clickable.contains(&entity);
        let interaction = if matches!(interaction, Some(bevy::ui::Interaction::Pressed))
            || pressed.is_some()
        {
            Some("Pressed".to_owned())
        } else if matches!(interaction, Some(bevy::ui::Interaction::Hovered))
            || hovered.is_some_and(|hovered| hovered.0)
        {
            Some("Hovered".to_owned())
        } else if clickable {
            Some("Idle".to_owned())
        } else {
            None
        };
        // Interactive rows aggregate their subtree text (that's the button's label); plain
        // nodes show only their own text (a `Text` block with its `TextSpan` runs) — otherwise
        // the root panel row would repeat every label on screen.
        let text = if clickable {
            subtree_text(entity, &*world, &mut texts, &mut spans, &mut children)
        } else {
            direct_text(entity, &*world, &mut texts, &mut spans, &mut children)
        };
        rows.push(Row {
            entity,
            rect: [
                (translation.x - size.x / 2.0).round() as i32,
                (translation.y - size.y / 2.0).round() as i32,
                size.x.round() as i32,
                size.y.round() as i32,
            ],
            clickable,
            interaction,
            text,
        });
    }

    // Read filters (`clickable_only` / `text_contains`) — applied before the ancestor fold so
    // a kept interactive row still folds its kept-label children.
    rows.retain(|row| filter.keeps(row.text.as_deref(), row.clickable));

    // Second pass: fold a non-interactive row away if it sits under a dumped interactive
    // ancestor (the button-label case — its text is already in the button's row).
    let clickable: HashSet<Entity> = rows
        .iter()
        .filter(|row| row.clickable)
        .map(|row| row.entity)
        .collect();
    // Interaction propagates up the fold: picking hovers the TOPMOST node — often a label
    // child — while the interactive ancestor is the row the dump keeps. Under the legacy
    // `Interaction` the focus system set the blocking ancestor, so the kept row showed the
    // state; with the bevy-0.20 widget components (`Hovered`/`Pressed` land on whatever the
    // pick hit), the kept row must inherit the strongest descendant state or a hovered button
    // reads `Idle`. Pressed beats Hovered beats Idle.
    let rank = |interaction: &Option<String>| match interaction.as_deref() {
        Some("Pressed") => 2,
        Some("Hovered") => 1,
        _ => 0,
    };
    // The authoritative hover source: the hover map itself. bevy 0.20's `Hovered` component is
    // opt-in (only maintained on entities that already carry it — nothing inserts it on
    // hover), so the dump marks every row on the hovered entity's ancestor chain as Hovered.
    {
        let row_by_entity: HashMap<Entity, usize> = rows
            .iter()
            .enumerate()
            .map(|(idx, row)| (row.entity, idx))
            .collect();
        for &hovered_entity in &hovered_entities {
            let mut current = hovered_entity;
            for _ in 0..16 {
                if let Some(&idx) = row_by_entity.get(&current)
                    && rank(&rows[idx].interaction) < 1
                {
                    rows[idx].interaction = Some("Hovered".to_owned());
                }
                let Ok(parent) = parents.get(world, current) else {
                    break;
                };
                current = parent.0;
            }
        }
    }
    let mut upgrades: HashMap<Entity, Option<String>> = HashMap::new();
    for row in rows.iter().filter(|row| !row.clickable && row.interaction.is_some()) {
        let mut current = row.entity;
        let mut strength = rank(&row.interaction);
        for _ in 0..16 {
            let Ok(parent) = parents.get(world, current) else {
                break;
            };
            current = parent.0;
            if clickable.contains(&current) {
                let entry = upgrades.entry(current).or_insert_with(|| row.interaction.clone());
                if rank(entry) < strength {
                    *entry = row.interaction.clone();
                }
                break;
            }
            // Nested non-interactive layers don't dilute; keep walking with the same strength.
            strength = strength.max(rank(&upgrades.get(&current).cloned().flatten()));
        }
    }
    for row in rows.iter_mut() {
        if let Some(upgrade) = upgrades.get(&row.entity)
            && rank(upgrade) > rank(&row.interaction)
        {
            row.interaction = upgrade.clone();
        }
    }
    let mut covered_by_ancestor = |entity: Entity| -> bool {
        let mut current = entity;
        for _ in 0..16 {
            let Ok(parent) = parents.get(world, current) else {
                return false;
            };
            current = parent.0;
            if clickable.contains(&current) {
                return true;
            }
        }
        false
    };
    rows.retain(|row| row.clickable || !covered_by_ancestor(row.entity));

    let nodes_json: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| {
            let mut entry = serde_json::Map::new();
            entry.insert("entity".into(), json!(row.entity));
            entry.insert("rect".into(), json!(row.rect));
            if row.clickable {
                entry.insert("clickable".into(), json!(true));
            }
            if let Some(text) = &row.text {
                entry.insert("text".into(), json!(text));
            }
            if let Some(interaction) = &row.interaction {
                entry.insert("interaction".into(), json!(interaction));
            }
            if hovered_entities.contains(&row.entity) {
                entry.insert("pointer_hovered".into(), json!(true));
            }
            serde_json::Value::Object(entry)
        })
        .collect();

    json!({
        "note": "Nodes in back-to-front render order. rect = [x, y, w, h] in screenshot pixel space — the same coordinates game/mouse move_to consumes. `clickable: true` = a real interactive node (safe to click). `text` is the node's own text (buttons: their whole label). `interaction`: Pressed | Hovered | Idle. `pointer_hovered`: the mocked pointer is over this node right now.",
        "target_size": target_size.map(|size| json!([size.x, size.y])),
        "pointer": pointer.map(|location| {
            json!({
                "x": location.position.x.round() as i32,
                "y": location.position.y.round() as i32,
            })
        }),
        "hovered_entities": hovered_entities,
        "nodes": nodes_json,
    })
}

/// The text carried by `entity`'s whole subtree: each text block ([`direct_text`]) in child
/// order, joined with spaces. `None` when the subtree carries no non-empty text.
fn subtree_text(
    entity: Entity,
    world: &World,
    texts: &mut QueryState<&Text>,
    spans: &mut QueryState<&TextSpan>,
    children: &mut QueryState<&Children>,
) -> Option<String> {
    if texts.get(world, entity).is_ok() {
        return direct_text(entity, world, texts, spans, children);
    }
    let mut parts: Vec<String> = Vec::new();
    if let Ok(kids) = children.get(world, entity) {
        for kid in kids.iter() {
            if let Some(more) = subtree_text(kid, world, texts, spans, children) {
                parts.push(more);
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The text of `entity`'s own text block: its `Text` followed by its `TextSpan` runs, runs
/// concatenated as rendered. No descent into other nodes, so a container doesn't repeat every
/// descendant label (buttons aggregate via [`subtree_text`] instead).
fn direct_text(
    entity: Entity,
    world: &World,
    texts: &mut QueryState<&Text>,
    spans: &mut QueryState<&TextSpan>,
    children: &mut QueryState<&Children>,
) -> Option<String> {
    fn span_runs(
        entity: Entity,
        world: &World,
        spans: &mut QueryState<&TextSpan>,
        children: &mut QueryState<&Children>,
        out: &mut String,
    ) {
        let Ok(kids) = children.get(world, entity) else {
            return;
        };
        for kid in kids.iter() {
            if let Ok(span) = spans.get(world, kid) {
                out.push_str(span);
                span_runs(kid, world, spans, children, out);
            }
        }
    }
    let text = texts.get(world, entity).ok()?;
    let mut out = text.0.clone();
    span_runs(entity, world, spans, children, &mut out);
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!out.is_empty()).then_some(out)
}
