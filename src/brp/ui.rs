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

/// `game/ui` params (see [`ui_dump_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct UiParams {
    clickable_only: Option<bool>,
    text_contains: Option<String>,
    refresh: Option<bool>,
}

impl UiFilter {
    /// A blank `text_contains` filters nothing; the needle matches case-insensitively.
    pub(crate) fn from_params(params: &UiParams) -> Self {
        Self {
            clickable_only: params.clickable_only.unwrap_or(false),
            text_contains: params
                .text_contains
                .as_deref()
                .map(str::trim)
                .filter(|needle| !needle.is_empty())
                .map(str::to_lowercase),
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
    let params: UiParams = parse_params(params.0)?;
    let filter = UiFilter::from_params(&params);
    let refresh = params.refresh.unwrap_or(false);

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
fn ui_dump_snapshot(world: &mut World, filter: &UiFilter) -> serde_json::Value {
    let scope = DumpScope::read(world);
    let mut rows = collect_rows(world, &scope);
    // Read filters (`clickable_only` / `text_contains`) — applied before the ancestor fold so
    // a kept interactive row still folds its kept-label children.
    rows.retain(|row| filter.keeps(row.text.as_deref(), row.clickable));

    let mut parents = world.query::<&ChildOf>();
    let mut ancestors = |entity| ancestors(world, &mut parents, entity);
    mark_hover_chains(&mut rows, &scope.hovered_entities, &mut ancestors);
    lift_states_to_clickable(&mut rows, &mut ancestors);
    fold_into_clickable_ancestors(&mut rows, &mut ancestors);

    let nodes: Vec<serde_json::Value> =
        rows.iter().map(|row| row.to_json(&scope.hovered_entities)).collect();
    json!({
        "note": "Nodes in back-to-front render order. rect = [x, y, w, h] in screenshot pixel space — the same coordinates game/mouse move_to consumes. `clickable: true` = a real interactive node (safe to click). `text` is the node's own text (buttons: their whole label). `interaction`: Pressed | Hovered | Idle. `pointer_hovered`: the mocked pointer is over this node right now.",
        "target_size": scope.target_size.map(|size| json!([size.x, size.y])),
        "pointer": scope.pointer.map(|location| {
            json!({
                "x": location.position.x.round() as i32,
                "y": location.position.y.round() as i32,
            })
        }),
        "hovered_entities": scope.hovered_entities,
        "nodes": nodes,
    })
}

/// What a dump is read against, gathered before the per-row pass.
struct DumpScope {
    /// Headless: the cameras rendering into the capture target — only their nodes are dumped.
    /// Empty (= unfiltered) in windowed mode, where every camera's node is fair game.
    target_cameras: Vec<Entity>,
    target_size: Option<UVec2>,
    pointer: Option<bevy::picking::pointer::Location>,
    /// bevy_picking's hover set for the mocked pointer.
    hovered_entities: Vec<Entity>,
    /// `UiStack` order IS render order (back-to-front) — the dump inherits it, so the model can
    /// reason about occlusion ("a later row draws on top of an earlier one").
    stack: Vec<Entity>,
    /// Nodes the host's clickable convention claims (e.g. an HTML-markup UI whose buttons
    /// declare `data-on-click`-style hooks instead of `bevy_ui::Interaction`), evaluated up
    /// front — the hook takes `&World`, which the per-row query pass would conflict with.
    extra_clickable: HashSet<Entity>,
}

impl DumpScope {
    fn read(world: &mut World) -> Self {
        let offscreen = world.get_resource::<CaptureTarget>().map(|target| target.0.clone());
        let target_cameras = match &offscreen {
            Some(handle) => world
                .query::<(Entity, &RenderTarget)>()
                .iter(world)
                .filter(|(_, target)| target.as_image().is_some_and(|image| image.id() == handle.id()))
                .map(|(entity, _)| entity)
                .collect(),
            None => Vec::new(),
        };
        let target_size = offscreen.as_ref().and_then(|handle| {
            world
                .get_resource::<Assets<Image>>()
                .and_then(|images| images.get(handle))
                .map(|image| image.size())
        });
        let pointer = pointer_target(world).map(|target| current_pointer_location(world, &target));
        let hovered_entities = world
            .get_resource::<bevy::picking::hover::HoverMap>()
            .and_then(|map| map.0.get(&AGENT_POINTER))
            .map(|hits| hits.keys().copied().collect())
            .unwrap_or_default();
        let stack: Vec<Entity> =
            world.get_resource::<UiStack>().map(|stack| stack.uinodes.clone()).unwrap_or_default();
        let extra_clickable = match world
            .get_resource::<McpHarnessConfig>()
            .and_then(|config| config.clickable.clone())
        {
            Some(clickable) => stack.iter().copied().filter(|&entity| clickable(world, entity)).collect(),
            None => HashSet::new(),
        };
        Self { target_cameras, target_size, pointer, hovered_entities, stack, extra_clickable }
    }
}

/// One dumped node.
struct Row {
    entity: Entity,
    rect: [i32; 4],
    clickable: bool,
    /// `None` for a plain node nothing is happening to (interactive rows are at least `Idle`).
    state: Option<RowState>,
    text: Option<String>,
}

/// A row's `interaction`, weakest first: where states combine, the strongest wins.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RowState {
    Idle,
    Hovered,
    Pressed,
}

impl Row {
    fn to_json(&self, hovered_entities: &[Entity]) -> serde_json::Value {
        let mut entry = serde_json::Map::new();
        entry.insert("entity".into(), json!(self.entity));
        entry.insert("rect".into(), json!(self.rect));
        if self.clickable {
            entry.insert("clickable".into(), json!(true));
        }
        if let Some(text) = &self.text {
            entry.insert("text".into(), json!(text));
        }
        if let Some(state) = self.state {
            let name = match state {
                RowState::Idle => "Idle",
                RowState::Hovered => "Hovered",
                RowState::Pressed => "Pressed",
            };
            entry.insert("interaction".into(), json!(name));
        }
        if hovered_entities.contains(&self.entity) {
            entry.insert("pointer_hovered".into(), json!(true));
        }
        serde_json::Value::Object(entry)
    }
}

/// The raw rows, in stack order: laid-out, visible, unrotated nodes on the capture target. A
/// row is interactive iff it carries a `bevy_ui` `Interaction` — the one interaction convention
/// every bevy UI surface uses (the focus system only updates nodes that have it) — or the
/// host's `clickable` hook claims it. Pressed/hovered come from `Interaction` itself, hovered
/// also from picking's own `Hovered` component.
// `bevy_ui::Interaction` is deprecated in bevy 0.20 (→ `picking::hover::Hovered` + `ui::Pressed`),
// but it is still maintained (`ui_focus_system`) and still what bevy's own `Button` requires — and
// it is the documented source of the dump's `interaction` field. The dump already reads the new
// `Hovered` too; the full widgets migration is a separate change with its own verification.
#[expect(deprecated)]
fn collect_rows(world: &mut World, scope: &DumpScope) -> Vec<Row> {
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

    let mut rows = Vec::new();
    for &entity in &scope.stack {
        let Ok((node, transform, target, visibility, interaction, pressed, hovered)) =
            nodes.get(world, entity)
        else {
            continue;
        };
        let size = node.size();
        if size == Vec2::ZERO || visibility.is_some_and(|visibility| !visibility.get()) {
            continue;
        }
        if !scope.target_cameras.is_empty()
            && !target.get().is_some_and(|camera| scope.target_cameras.contains(&camera))
        {
            continue;
        }
        // An axis-aligned rect of a rotated node would be a lie.
        let (_, angle, translation) = transform.to_scale_angle_translation();
        if angle.abs() > 0.01 {
            continue;
        }
        let clickable = interaction.is_some() || scope.extra_clickable.contains(&entity);
        let state = if matches!(interaction, Some(bevy::ui::Interaction::Pressed)) || pressed.is_some() {
            Some(RowState::Pressed)
        } else if matches!(interaction, Some(bevy::ui::Interaction::Hovered))
            || hovered.is_some_and(|hovered| hovered.0)
        {
            Some(RowState::Hovered)
        } else {
            clickable.then_some(RowState::Idle)
        };
        // Interactive rows aggregate their subtree text (that's the button's label); plain
        // nodes show only their own text (a `Text` block with its `TextSpan` runs) — otherwise
        // the root panel row would repeat every label on screen.
        let text = if clickable {
            subtree_text(entity, world, &mut texts, &mut spans, &mut children)
        } else {
            direct_text(entity, world, &mut texts, &mut spans, &mut children)
        };
        let rect = [
            (translation.x - size.x / 2.0).round() as i32,
            (translation.y - size.y / 2.0).round() as i32,
            size.x.round() as i32,
            size.y.round() as i32,
        ];
        rows.push(Row { entity, rect, clickable, state, text });
    }
    rows
}

/// `entity`'s ancestors, nearest first — at most 16 levels, so a malformed hierarchy can't
/// loop the walk.
fn ancestors(world: &World, parents: &mut QueryState<&ChildOf>, entity: Entity) -> Vec<Entity> {
    let mut chain = Vec::new();
    let mut current = entity;
    while chain.len() < 16 {
        let Ok(parent) = parents.get(world, current) else {
            break;
        };
        current = parent.0;
        chain.push(current);
    }
    chain
}

/// Marks every row on a hovered entity's ancestor chain (the entity itself included) at least
/// `Hovered`. The hover map is the authoritative hover source: bevy 0.20's `Hovered` component
/// is opt-in (only maintained on entities that already carry it — nothing inserts it on hover).
fn mark_hover_chains(
    rows: &mut [Row],
    hovered_entities: &[Entity],
    ancestors: &mut impl FnMut(Entity) -> Vec<Entity>,
) {
    let row_by_entity: HashMap<Entity, usize> =
        rows.iter().enumerate().map(|(idx, row)| (row.entity, idx)).collect();
    for &hovered in hovered_entities {
        for entity in std::iter::once(hovered).chain(ancestors(hovered)).take(16) {
            if let Some(&idx) = row_by_entity.get(&entity) {
                rows[idx].state = rows[idx].state.max(Some(RowState::Hovered));
            }
        }
    }
}

/// Gives each interactive row the strongest state among the plain rows beneath it (up to the
/// next interactive row). Picking hovers the TOPMOST node — often a label child — while the
/// interactive ancestor is the row the dump keeps. Under the legacy `Interaction` the focus
/// system set the blocking ancestor, so the kept row showed the state; with the bevy-0.20
/// widget components (`Hovered`/`Pressed` land on whatever the pick hit), the kept row must
/// inherit the strongest descendant state or a hovered button reads `Idle`.
fn lift_states_to_clickable(rows: &mut [Row], ancestors: &mut impl FnMut(Entity) -> Vec<Entity>) {
    let clickable: HashSet<Entity> =
        rows.iter().filter(|row| row.clickable).map(|row| row.entity).collect();
    let mut lifted: HashMap<Entity, RowState> = HashMap::new();
    for row in rows.iter().filter(|row| !row.clickable) {
        let Some(state) = row.state else {
            continue;
        };
        if let Some(owner) = ancestors(row.entity).into_iter().find(|a| clickable.contains(a)) {
            let entry = lifted.entry(owner).or_insert(state);
            *entry = (*entry).max(state);
        }
    }
    for row in rows.iter_mut() {
        if let Some(&state) = lifted.get(&row.entity) {
            row.state = row.state.max(Some(state));
        }
    }
}

/// Drops plain rows that sit under a dumped interactive ancestor (the button-label case — the
/// label's text is already in the button's row).
fn fold_into_clickable_ancestors(
    rows: &mut Vec<Row>,
    ancestors: &mut impl FnMut(Entity) -> Vec<Entity>,
) {
    let clickable: HashSet<Entity> =
        rows.iter().filter(|row| row.clickable).map(|row| row.entity).collect();
    rows.retain(|row| {
        row.clickable || !ancestors(row.entity).iter().any(|a| clickable.contains(a))
    });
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
