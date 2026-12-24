//! Agent vision aids, part one: `game/ui` gives labeled rects + text instead of OCR. (Part
//! two, the agent cursor, is [`super::cursor`].) Everything here exists so a vision model
//! reads LESS off the pixels.

use super::*;

/// What each client was last shown by `game/ui` under each filter (see [`PerClient`]; the slot
/// key is client + filter): the hash of the filtered node list and the rows themselves. Keyed
/// by filter too, so `click_node`'s full post-click dump doesn't make the agent's next
/// `clickable_only` read a full one. An identical next read
/// omits `nodes` (`unchanged: true`) — agents re-read the UI after every input mostly to check
/// "did anything change", and the full dump is the most expensive repeated read. A changed
/// read under the same filter is answered as a diff against these rows when that is smaller.
#[derive(Resource, Default)]
pub(crate) struct LastUiDump(pub(crate) PerClient<SeenUi>);

/// One client's last `game/ui` read.
#[derive(Default)]
pub(crate) struct SeenUi {
    hash: Option<u64>,
    rows: Vec<serde_json::Value>,
}

/// `game/ui` read filters.
#[derive(Default)]
pub(crate) struct UiFilter {
    pub(crate) clickable_only: bool,
    pub(crate) text_contains: Option<String>,
    /// Also list rows scrolled out of their scroll area (`scrolled_out`), and give every row
    /// inside one its `scroll_area` (review_0004 D07).
    pub(crate) include_hidden: bool,
}

/// `game/ui` params (see [`ui_dump_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct UiParams {
    clickable_only: Option<bool>,
    text_contains: Option<String>,
    include_hidden: Option<bool>,
    refresh: Option<bool>,
    peek: Option<bool>,
    client: Option<String>,
}

impl UiFilter {
    /// A blank `text_contains` filters nothing; the needle matches case-insensitively.
    pub(crate) fn from_params(params: &UiParams) -> Self {
        Self {
            clickable_only: params.clickable_only.unwrap_or(false),
            include_hidden: params.include_hidden.unwrap_or(false),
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
/// back-to-front render order with its **visible** rect in screenshot pixel space (the same
/// space `game/mouse`'s `move_to`/clicks consume), plus per-node text (a text block's `Text` +
/// `TextSpan` runs), clickability, widget state, pressed/hovered state, bevy_picking's real
/// hovered-entity set, and the mocked pointer's position. Turns "find the button in the image
/// and guess its pixel center" into "read the row, click its rect" — and doubles as ground
/// truth for verifying text actually rendered (a screenshot shows tofu/blank for missing
/// fonts; this shows the string either way, so disagreement between the two localizes the
/// failure).
///
/// Clickable: an `Interaction` holder (classic buttons), an interactive accessibility role
/// (every `bevy_ui_widgets` widget — button, checkbox, slider, text input …), or the host's
/// `clickable` hook. Widget state comes from the widgets themselves (see [`read_widget`]):
/// `name` (the entity's `Name`), `role`, `value` (a text field's contents, a slider's value),
/// `checked`, `focused` (`InputFocus`), `disabled` — the state a menu playtest asserts on and
/// a screenshot shows only as pixels.
///
/// Clipping: a node inside a scroll area or `Overflow::clip` parent is reported by its visible
/// part (`clipped: true` when cut), and not at all when scrolled fully out of view. Reporting
/// the layout rect sent a click at a scrolled-out list row onto whatever was drawn there.
///
/// `interaction` mirrors `Interaction`, which the harness drives from the agent pointer
/// (`headless::drive_pointer_interaction` — upstream follows only a window's OS cursor). The
/// picking-backed fields (`pointer_hovered`, `hovered_entities`) are the other headless
/// hover signal.
///
/// Node filtering: zero-size (`Display::None`/collapsed), invisible, fully clipped and rotated
/// nodes are skipped (a rotated node's axis-aligned rect would be a lie). Text rows whose text
/// is already included in a dumped interactive ancestor's subtree (a button's label) are
/// folded into that ancestor and not emitted twice. The agent cursor's own overlay nodes are
/// excluded. In headless mode only nodes targeting the offscreen capture are dumped; windowed
/// dumps everything.
///
/// Read filters (optional params):
/// - `{"clickable_only": true}` — only interactive rows (the "find the button" read).
/// - `{"text_contains": "Play"}` — rows whose text, value or `Name` matches
///   (case-insensitive substring).
/// - `{"refresh": true}` — force a full dump even when the filtered node list is identical to
///   the last read.
/// - `{"peek": true}` — a full dump that leaves the suppression state alone: for reads the
///   agent never sees (the MCP tools' own checks — `click_node` resolving its target,
///   `wait_until`, `game_assert`). A `refresh` read records the dump as seen, so an agent's
///   next `ui_tree` after a failed `click_node` came back `unchanged` with no nodes: the dump
///   the agent "already held" was one only the tool had read.
///
/// Unchanged suppression and diffs, per `client` (an opaque key — the MCP server sends its
/// session's, so two agents never answer for each other; callers without one share a slot):
/// the filtered node list is compared with the one this client was last shown under the same
/// filter.
/// - Identical → `{unchanged: true, node_count, pointer, hovered_entities}` **without**
///   `nodes` (the agent already holds that dump).
/// - Changed, rows in the same order → `{diff: {added, removed, changed},
///   node_count, …}` when that is smaller than the full list (see [`ui_diff`]): an agent that
///   toggled one checkbox reads one row, not the menu.
/// - Otherwise, or with `refresh` → the full dump.
pub(crate) fn ui_dump_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    if !world.contains_resource::<UiStack>() {
        return Err(MethodError::internal(
            "no UI on this host (bevy_ui's UiPlugin is not added): ui_tree has nothing to dump",
        ));
    }
    let params: UiParams = parse_params(params.0)?;
    let client = client_key(params.client.clone())?;
    let filter = UiFilter::from_params(&params);
    let peek = params.peek.unwrap_or(false);
    let refresh = peek || params.refresh.unwrap_or(false);

    let mut dump = ui_dump_snapshot(world, &filter);

    let node_count = dump["nodes"]
        .as_array()
        .map(|nodes| nodes.len())
        .unwrap_or(0);
    let hash = hash_value(&dump["nodes"]);
    let slot = format!(
        "{client}\u{0}{}\u{0}{}\u{0}{}",
        filter.clickable_only,
        filter.include_hidden,
        filter.text_contains.as_deref().unwrap_or_default()
    );
    let rows: Vec<serde_json::Value> = dump["nodes"].as_array().cloned().unwrap_or_default();
    let mut answer = None;
    if !refresh
        && let Some(seen) = world
            .get_resource::<LastUiDump>()
            .and_then(|last| last.0.get(&slot))
    {
        if seen.hash == Some(hash) {
            answer = Some(json!({"unchanged": true}));
        } else if seen.hash.is_some()
            && let Some(diff) = ui_diff(&seen.rows, &rows)
            && serde_json::to_string(&diff).map_or(usize::MAX, |text| text.len())
                < serde_json::to_string(&dump["nodes"]).map_or(0, |text| text.len())
        {
            answer = Some(json!({"diff": diff}));
        }
    }
    if !peek && let Some(mut last) = world.get_resource_mut::<LastUiDump>() {
        *last.0.slot(&slot) = SeenUi {
            hash: Some(hash),
            rows,
        };
    }
    if let Some(serde_json::Value::Object(mut payload)) = answer {
        // The agent already holds (most of) this dump; add the cheap, changing fields.
        for key in ["pointer", "hovered_entities", "target_size"] {
            if let Some(value) = dump.get(key) {
                payload.insert(key.to_owned(), value.clone());
            }
        }
        payload.insert("node_count".into(), json!(node_count));
        return Ok(serde_json::Value::Object(payload));
    }
    dump["node_count"] = json!(node_count);
    Ok(dump)
}

/// The change from one `game/ui` row list to the next, keyed by each row's `entity`:
/// `{added: [rows + after], removed: [entity ids], changed: [rows (whole)]}`. Each added row
/// carries `after`: the entity of the row it follows in the new list (`null` = first). `None`
/// when it can't be expressed that way — a row without an entity id, a repeated id, or rows
/// that both lists hold appearing in another order. Applying it reproduces the new list
/// exactly: drop `removed`, replace `changed` by entity, then insert each `added` row (in
/// order) after its `after`.
pub(crate) fn ui_diff(
    previous: &[serde_json::Value],
    next: &[serde_json::Value],
) -> Option<serde_json::Value> {
    fn keyed(rows: &[serde_json::Value]) -> Option<HashMap<u64, &serde_json::Value>> {
        let mut map = HashMap::with_capacity(rows.len());
        for row in rows {
            if map.insert(row.get("entity")?.as_u64()?, row).is_some() {
                return None;
            }
        }
        Some(map)
    }
    let before = keyed(previous)?;
    let after = keyed(next)?;
    let common_before = previous
        .iter()
        .filter_map(|row| row["entity"].as_u64())
        .filter(|id| after.contains_key(id));
    let common_after = next
        .iter()
        .filter_map(|row| row["entity"].as_u64())
        .filter(|id| before.contains_key(id));
    if !common_before.eq(common_after) {
        return None;
    }
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut previous_id = serde_json::Value::Null;
    for row in next {
        let id = row["entity"].as_u64()?;
        let after = std::mem::replace(&mut previous_id, json!(id));
        match before.get(&id) {
            None => {
                let mut row = row.clone();
                if let Some(object) = row.as_object_mut() {
                    object.insert("after".into(), after);
                }
                added.push(row);
            }
            Some(old) if *old != row => changed.push(row.clone()),
            Some(_) => {}
        }
    }
    let removed: Vec<u64> = previous
        .iter()
        .filter_map(|row| row["entity"].as_u64())
        .filter(|id| !after.contains_key(id))
        .collect();
    Some(json!({"added": added, "removed": removed, "changed": changed}))
}

/// The [`ui_dump_method`] payload. See that function's doc comment for the semantics and the
/// read filters.
pub(crate) fn ui_dump_snapshot(world: &mut World, filter: &UiFilter) -> serde_json::Value {
    let scope = DumpScope::read(world);
    let mut rows = collect_rows(world, &scope, filter.include_hidden);
    // Read filters (`clickable_only` / `text_contains`) — applied before the ancestor fold so
    // a kept interactive row still folds its kept-label children.
    // A row's text, its value or its `Name` (as `click_node` matches): a slider has no text
    // and a number for a value; `"volume_slider"` found nothing here while click_node found it.
    rows.retain(|row| {
        let value = row.widget.value.as_ref().and_then(|value| value.as_str());
        filter.keeps(row.text.as_deref(), row.clickable)
            || value.is_some_and(|value| filter.keeps(Some(value), row.clickable))
            || row
                .widget
                .name
                .as_deref()
                .is_some_and(|name| filter.keeps(Some(name), row.clickable))
    });

    let mut parents = world.query::<&ChildOf>();
    let mut ancestors = |entity| ancestors(world, &mut parents, entity);
    mark_hover_chains(&mut rows, &scope.hovered_entities, &mut ancestors);
    lift_states_to_clickable(&mut rows, &mut ancestors);
    fold_into_clickable_ancestors(&mut rows, &mut ancestors);

    let nodes: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| row.to_json(&scope.hovered_entities))
        .collect();
    json!({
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
        let offscreen = world
            .get_resource::<CaptureTarget>()
            .map(|target| target.0.clone());
        let target_cameras = match &offscreen {
            Some(handle) => world
                .query::<(Entity, &RenderTarget)>()
                .iter(world)
                .filter(|(_, target)| {
                    target
                        .as_image()
                        .is_some_and(|image| image.id() == handle.id())
                })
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
        let stack: Vec<Entity> = world
            .get_resource::<UiStack>()
            .map(|stack| stack.uinodes.clone())
            .unwrap_or_default();
        let extra_clickable = match world
            .get_resource::<McpHarnessConfig>()
            .and_then(|config| config.clickable.clone())
        {
            Some(clickable) => stack
                .iter()
                .copied()
                .filter(|&entity| clickable(world, entity))
                .collect(),
            None => HashSet::new(),
        };
        Self {
            target_cameras,
            target_size,
            pointer,
            hovered_entities,
            stack,
            extra_clickable,
        }
    }
}

/// One dumped node.
struct Row {
    entity: Entity,
    /// The node's *visible* rect: its layout rect cut to its `CalculatedClip` (a scroll area's
    /// viewport) and to the frame.
    rect: [i32; 4],
    /// The node extends past what is visible (`rect` is the visible part).
    clipped: bool,
    /// Listed with `include_hidden` only: the node is scrolled out of its scroll area, to this
    /// side of it (`above`, `below`, `left`, `right`); `rect` is then its layout rect, where it
    /// would be, not something to click.
    scrolled_out: Option<&'static str>,
    /// With `include_hidden`: the nearest scroll area the node is in — its entity and visible
    /// rect (where to put the pointer to wheel it).
    scroll_area: Option<(Entity, [i32; 4])>,
    clickable: bool,
    /// `None` for a plain node nothing is happening to (interactive rows are at least `Idle`).
    state: Option<RowState>,
    text: Option<String>,
    widget: Widget,
}

/// What a widget row says about itself beyond text: its `Name`, accessibility role, value
/// (a slider's number, a text field's contents), checked/focused/disabled state.
#[derive(Default)]
struct Widget {
    name: Option<String>,
    role: Option<String>,
    value: Option<serde_json::Value>,
    checked: Option<bool>,
    focused: bool,
    disabled: bool,
}

/// Accessibility roles (`AccessibilityNode`, by their `Debug` name) of nodes a person clicks or
/// types into. `bevy_ui_widgets` gives every widget one, so its buttons, checkboxes, sliders and
/// text inputs are clickable rows without a host hook.
const INTERACTIVE_ROLES: &[&str] = &[
    "Button",
    "CheckBox",
    "Switch",
    "RadioButton",
    "Slider",
    "SpinButton",
    "TextInput",
    "MultilineTextInput",
    "SearchInput",
    "EmailInput",
    "NumberInput",
    "PasswordInput",
    "PhoneNumberInput",
    "UrlInput",
    "DateInput",
    "DateTimeInput",
    "TimeInput",
    "WeekInput",
    "MonthInput",
    "ComboBox",
    "EditableComboBox",
    "Link",
    "MenuItem",
    "MenuItemCheckBox",
    "MenuItemRadio",
    "Tab",
    "ListBoxOption",
    "TreeItem",
    "DisclosureTriangle",
    "ColorWell",
];

/// Roles too generic to be worth a field on every row.
const QUIET_ROLES: &[&str] = &[
    "Unknown",
    "GenericContainer",
    "Label",
    "TextRun",
    "Paragraph",
];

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
        if let Some(name) = &self.widget.name {
            entry.insert("name".into(), json!(name));
        }
        if let Some(role) = &self.widget.role {
            entry.insert("role".into(), json!(role));
        }
        entry.insert("rect".into(), json!(self.rect));
        if self.clipped {
            entry.insert("clipped".into(), json!(true));
        }
        if let Some(side) = self.scrolled_out {
            entry.insert("scrolled_out".into(), json!(side));
        }
        if let Some((area, rect)) = self.scroll_area {
            entry.insert("scroll_area".into(), json!({"entity": area, "rect": rect}));
        }
        if self.clickable {
            entry.insert("clickable".into(), json!(true));
        }
        if let Some(text) = &self.text {
            entry.insert("text".into(), json!(text));
        }
        if let Some(value) = &self.widget.value {
            entry.insert("value".into(), value.clone());
        }
        if let Some(checked) = self.widget.checked {
            entry.insert("checked".into(), json!(checked));
        }
        if self.widget.focused {
            entry.insert("focused".into(), json!(true));
        }
        if self.widget.disabled {
            entry.insert("disabled".into(), json!(true));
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

/// The harness's own UI (the playtest overlay, feature `overlay`): every node of it carries
/// this, and `game/ui` (and so `click_node` and a capture's `ui` table) leaves it out — the
/// agent is testing the game, not the harness.
#[derive(Component, Clone, Copy, Default)]
pub(crate) struct HarnessUi;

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
fn collect_rows(world: &mut World, scope: &DumpScope, include_hidden: bool) -> Vec<Row> {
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
        Without<HarnessUi>,
    )>();
    let mut texts = world.query::<&Text>();
    let mut spans = world.query::<&TextSpan>();
    let mut children = world.query::<&Children>();
    let mut clips = world.query::<&bevy::ui::CalculatedClip>();
    let mut parents = world.query::<&ChildOf>();
    let mut overflows = world.query::<(&Node, &ComputedNode, &UiGlobalTransform)>();
    let mut widgets = world.query::<(
        Option<&Name>,
        Option<&bevy::a11y::AccessibilityNode>,
        Option<&bevy::text::EditableText>,
        Has<bevy::ui::Checkable>,
        Has<bevy::ui::Checked>,
        Has<bevy::ui::InteractionDisabled>,
    )>();
    let focus = world
        .get_resource::<bevy::input_focus::InputFocus>()
        .and_then(|focus| focus.get());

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
            && !target
                .get()
                .is_some_and(|camera| scope.target_cameras.contains(&camera))
        {
            continue;
        }
        // An axis-aligned rect of a rotated node would be a lie.
        let (_, angle, translation) = transform.to_scale_angle_translation();
        if angle.abs() > 0.01 {
            continue;
        }
        let layout = Rect::from_center_size(translation, size);
        // The nearest scrolling ancestor and its visible rect, for `include_hidden`.
        let scroll_area = include_hidden
            .then(|| {
                let mut at = entity;
                while let Ok(parent) = parents.get(world, at) {
                    at = parent.parent();
                    let Ok((style, node, transform)) = overflows.get(world, at) else {
                        continue;
                    };
                    let scrolls = |axis: bevy::ui::OverflowAxis| {
                        matches!(axis, bevy::ui::OverflowAxis::Scroll)
                    };
                    if scrolls(style.overflow.x) || scrolls(style.overflow.y) {
                        let area = Rect::from_center_size(transform.translation, node.size());
                        let area =
                            visible_rect(area, clips.get(world, at).ok(), scope.target_size)?;
                        return Some((at, area));
                    }
                }
                None
            })
            .flatten();
        let mut scrolled_out = None;
        let visible = match visible_rect(layout, clips.get(world, entity).ok(), scope.target_size) {
            Some(visible) => visible,
            // Scrolled out of its scroll area, or entirely off the frame: not on screen, and a
            // click at its rect would land on whatever IS there (a hidden list row's rect
            // overlapped the Back button below the list, and clicking the row pressed Back).
            // With `include_hidden`, a row scrolled out of an area is listed, marked.
            None => match scroll_area.and_then(|(_, area)| scrolled_side(layout, area)) {
                Some(side) => {
                    scrolled_out = Some(side);
                    layout
                }
                None => continue,
            },
        };
        let widget = read_widget(world, &mut widgets, entity, focus);
        let interactive_role = widget
            .role
            .as_deref()
            .is_some_and(|role| INTERACTIVE_ROLES.contains(&role));
        let clickable =
            interaction.is_some() || interactive_role || scope.extra_clickable.contains(&entity);
        let state =
            if matches!(interaction, Some(bevy::ui::Interaction::Pressed)) || pressed.is_some() {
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
            visible.min.x.round() as i32,
            visible.min.y.round() as i32,
            visible.width().round() as i32,
            visible.height().round() as i32,
        ];
        let clipped = scrolled_out.is_none()
            && ((visible.min - layout.min).length() > 0.5
                || (visible.max - layout.max).length() > 0.5);
        let scroll_area = scroll_area.map(|(area, rect)| {
            (
                area,
                [
                    rect.min.x.round() as i32,
                    rect.min.y.round() as i32,
                    rect.width().round() as i32,
                    rect.height().round() as i32,
                ],
            )
        });
        rows.push(Row {
            entity,
            rect,
            clipped,
            scrolled_out,
            scroll_area,
            clickable,
            state,
            text,
            widget,
        });
    }
    rows
}

/// Which side of a scroll area's visible rect `layout` lies wholly past, if it does.
pub(crate) fn scrolled_side(layout: Rect, area: Rect) -> Option<&'static str> {
    if layout.max.y <= area.min.y {
        Some("above")
    } else if layout.min.y >= area.max.y {
        Some("below")
    } else if layout.max.x <= area.min.x {
        Some("left")
    } else if layout.min.x >= area.max.x {
        Some("right")
    } else {
        None
    }
}

/// The part of `layout` that is on screen: inside every rect of its `CalculatedClip` (scroll
/// areas, `Overflow::clip` ancestors) and inside the frame. `None` when nothing is left.
pub(crate) fn visible_rect(
    layout: Rect,
    clip: Option<&bevy::ui::CalculatedClip>,
    frame: Option<UVec2>,
) -> Option<Rect> {
    // A non-finite layout (a NaN transform) is nowhere; intersecting NaN with the frame would
    // otherwise come back as the whole frame (found by the `pure` fuzz property).
    if !(layout.min.is_finite() && layout.max.is_finite()) {
        return None;
    }
    let mut visible = layout;
    if let Some(clip) = clip {
        for clip_rect in clip.rects()? {
            // The clip rect lives in the clipping node's local space; bring its corners back
            // to UI space. Axis by axis, not through the full affine: a single-axis clip
            // (`Overflow::scroll_y`) is infinite along the other axis, and the matrix's zero
            // off-diagonal times infinity is NaN — which `Rect::intersect` silently ignored,
            // dropping the clip. (Rotated nodes are skipped before this.)
            let to_world = clip_rect.world_to_clip_local.inverse();
            let (scale, offset) = (to_world.matrix2, to_world.translation);
            let map = |p: Vec2| {
                Vec2::new(
                    p.x * scale.x_axis.x + offset.x,
                    p.y * scale.y_axis.y + offset.y,
                )
            };
            let [a, b] = [clip_rect.rect.min, clip_rect.rect.max].map(map);
            visible = visible.intersect(Rect::from_corners(a, b));
        }
    }
    if let Some(frame) = frame {
        visible = visible.intersect(Rect::new(0.0, 0.0, frame.x as f32, frame.y as f32));
    }
    (visible.width() >= 1.0 && visible.height() >= 1.0).then_some(visible)
}

type WidgetQuery<'a> = QueryState<(
    Option<&'a Name>,
    Option<&'a bevy::a11y::AccessibilityNode>,
    Option<&'a bevy::text::EditableText>,
    Has<bevy::ui::Checkable>,
    Has<bevy::ui::Checked>,
    Has<bevy::ui::InteractionDisabled>,
)>;

/// A row's [`Widget`] facts. Values come from what the widgets themselves maintain: the
/// accessibility node's numeric value (`bevy_ui_widgets` sliders keep it in step with
/// `SliderValue`), a text field's `EditableText`, `Checkable`/`Checked`, `InteractionDisabled`,
/// and `InputFocus` for keyboard focus.
fn read_widget(
    world: &World,
    widgets: &mut WidgetQuery,
    entity: Entity,
    focus: Option<Entity>,
) -> Widget {
    let Ok((name, access, editable, checkable, checked, disabled)) = widgets.get(world, entity)
    else {
        return Widget::default();
    };
    let role = access
        .map(|node| format!("{:?}", node.role()))
        .filter(|role| !QUIET_ROLES.contains(&role.as_str()));
    let value = editable
        .map(|text| json!(text.value().to_string()))
        .or_else(|| {
            access
                .and_then(|node| node.numeric_value())
                .map(|value| json!(value))
        });
    Widget {
        name: name.map(|name| name.as_str().to_owned()),
        role,
        value,
        checked: checkable.then_some(checked),
        focused: focus == Some(entity),
        disabled: disabled || access.is_some_and(|node| node.is_disabled()),
    }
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
    let row_by_entity: HashMap<Entity, usize> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| (row.entity, idx))
        .collect();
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
    let clickable: HashSet<Entity> = rows
        .iter()
        .filter(|row| row.clickable)
        .map(|row| row.entity)
        .collect();
    let mut lifted: HashMap<Entity, RowState> = HashMap::new();
    for row in rows.iter().filter(|row| !row.clickable) {
        let Some(state) = row.state else {
            continue;
        };
        if let Some(owner) = ancestors(row.entity)
            .into_iter()
            .find(|a| clickable.contains(a))
        {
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
    let clickable: HashSet<Entity> = rows
        .iter()
        .filter(|row| row.clickable)
        .map(|row| row.entity)
        .collect();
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
