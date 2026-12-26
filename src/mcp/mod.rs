//! The in-process MCP server (rmcp, Streamable HTTP with sessions) — the protocol surface whose
//! tools dispatch to the harness's one-shot methods in [`crate::brp`] over an in-process
//! channel ([`crate::dispatch`]). The MCP layer owns only the protocol surface (tool listing +
//! schemas), never the `World` (the handlers are async and run outside Bevy's world; all `World`
//! access stays in the method systems).

use bevy::log::{error, info, warn};
use rmcp::handler::server::router::tool::{ToolRoute, ToolRouter};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ErrorData, ServerConfig, Tool};
use serde_json::{Value, json};
use std::sync::Arc;

// The agent-facing guides, compiled into the binary (include_str = compile-time, so they ship
// with `cargo add bevy_mcp_harness` and are readable from the MCP server with zero setup — no
// repo checkout, no CWD assumptions). Paths are relative to this source file.
mod descriptions;
mod play;
pub(crate) use play::Identity;
#[cfg(feature = "fuzzing")]
pub(crate) use play::{click_points, plan_world_wait, secant_gain};

const PLAYTEST_GUIDE: &str = include_str!("../../docs/agents/skills/playtest.md");
const BUGREPORT_GUIDE: &str = include_str!("../../docs/agents/skills/bugreport.md");
const AGENTS_DOC: &str = include_str!("../../AGENTS.md");
const README_DOC: &str = include_str!("../../README.md");

/// (name, document) pairs served by the `read_guide` tool.
const GUIDES: &[(&str, &str)] = &[
    ("playtest", PLAYTEST_GUIDE),
    ("bugreport", BUGREPORT_GUIDE),
    ("agents", AGENTS_DOC),
    ("readme", README_DOC),
];

/// The `read_guide` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ReadGuideParams {
    /// Which guide to read: `playtest` (the headless playtesting playbook), `bugreport` (the
    /// bug-reporting skill), `agents` (AGENTS.md — harness architecture, invariants, gotchas),
    /// or `readme` (README.md — usage). Omit (or pass `list`) to get an index of the guides
    /// with their section headings.
    pub guide: Option<String>,
    /// Optional: read only one `## ` section of the guide, matched by number or title prefix
    /// (e.g. `"6"` → "6. Screenshots", `"4b"`, `"reporting"`, `"prototype_19"`). First match
    /// wins; omit for the whole document.
    pub section: Option<String>,
}

/// Splits a Markdown document into `(title, body)` chunks at `## ` headings (one per `##`
/// section, `###` subsections included in their parent).
pub(crate) fn markdown_sections(doc: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current: Option<(String, usize)> = None;
    let line_count = doc.lines().count();
    for (idx, line) in doc.lines().enumerate() {
        if let Some(title) = line.strip_prefix("## ").map(str::trim) {
            if let Some((started, start)) = current.take() {
                out.push((started, doc_lines_range(doc, start, idx)));
            }
            current = Some((title.to_owned(), idx));
        }
    }
    if let Some((started, start)) = current {
        out.push((started, doc_lines_range(doc, start, line_count)));
    }
    out
}

/// `doc.lines()`-based `[start, end)` slice (end exclusive), joined back with newlines.
fn doc_lines_range(doc: &str, start: usize, end: usize) -> String {
    doc.lines()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `read_guide` tool's body — shared by the whole-document, section, and index paths.
pub(crate) fn read_guide_body(
    guide: Option<String>,
    section: Option<String>,
) -> Result<String, ErrorData> {
    match guide.as_deref().map(str::trim) {
        None | Some("") | Some("list") => {
            let mut index =
                String::from("# Bundled guides\n\nRead with read_guide(guide, [section]).\n");
            for (name, doc) in GUIDES {
                index.push_str(&format!("\n## `{name}` — {} bytes\n", doc.len()));
                for (title, _) in markdown_sections(doc) {
                    index.push_str(&format!("- {title}\n"));
                }
            }
            Ok(index)
        }
        Some(name) => {
            let Some((_, doc)) = GUIDES.iter().find(|(n, _)| *n == name) else {
                let names: Vec<&str> = GUIDES.iter().map(|(n, _)| *n).collect();
                return Err(ErrorData::invalid_params(
                    format!("unknown guide {name:?} — available: {}", names.join(", ")),
                    None,
                ));
            };
            let Some(query) = section.as_deref().map(str::trim).filter(|q| !q.is_empty()) else {
                return Ok((*doc).to_owned());
            };
            let q = query.to_lowercase();
            let sections = markdown_sections(doc);
            let found = sections.iter().find(|(title, _)| {
                let title = title.to_lowercase();
                let unnumbered = title
                    .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ' ')
                    .trim()
                    .to_lowercase();
                title.starts_with(&q) || unnumbered.starts_with(&q)
            });
            match found {
                Some((_, body)) => Ok((*body).to_owned()),
                None => {
                    let titles: Vec<&str> =
                        sections.iter().map(|(title, _)| title.as_str()).collect();
                    Err(ErrorData::invalid_params(
                        format!(
                            "no section matching {query:?} in {name:?} — sections: {}",
                            titles.join(" | ")
                        ),
                        None,
                    ))
                }
            }
        }
    }
}

/// The `exit_game` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ExitGameParams {
    /// The process's exit code: 0 (the default) for success, 1..=255 for a failure (a test
    /// run that found a bug).
    pub code: Option<u8>,
}

/// An entity id argument: the u64 the tools report (`to_bits`), its decimal string, or
/// Bevy's `index v generation` form the game's logs print (`"612v0"`). Forwarded to the game
/// as the u64, so the methods behind the tools see one form. Text that names no valid entity
/// is an `invalid params` error here, before any call. A game's own tool takes an entity the
/// same way with an `EntityId` field in its params struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityId(pub u64);

impl<'de> serde::Deserialize<'de> for EntityId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = <Value as serde::Deserialize>::deserialize(deserializer)?;
        crate::brp::entity_from_value(&value)
            .map(|entity| EntityId(entity.to_bits()))
            .ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "expected an entity id (a u64 as the tools report it, or the logs' \
                     \"612v0\" form), got {value}"
                ))
            })
    }
}

impl serde::Serialize for EntityId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl schemars::JsonSchema for EntityId {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "EntityId".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": ["integer", "string"],
            "description": "An entity id: the u64 the tools report, or the logs' \"612v0\" form.",
        })
    }

    fn inline_schema() -> bool {
        true
    }
}

/// The `plan_check` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PlanCheckParams {
    /// The calls to check, in order: `{"tool": "click_node", "arguments": {...}}`, or a bare
    /// tool name (`"screenshot"`) to check only that it exists and can run now.
    pub calls: Vec<serde_json::Value>,
}

/// What is wrong with `args` for a tool with input schema `schema`: unknown arguments,
/// missing required ones, and arguments whose JSON type (or `enum` value) the schema doesn't
/// allow — every problem, not the first. A property without a `type` (a free JSON value, a
/// `$ref`) is taken as given. What the tool checks beyond its schema (one selector of
/// several, a value range) shows only when it runs.
pub(crate) fn argument_problems(
    tool: &str,
    schema: &serde_json::Map<String, Value>,
    args: &serde_json::Map<String, Value>,
) -> Vec<String> {
    fn type_name(value: &Value) -> &'static str {
        match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }
    fn allows(schema: &Value, value: &Value) -> Option<String> {
        let actual = type_name(value);
        let types: Vec<&str> = match schema.get("type") {
            Some(Value::String(name)) => vec![name.as_str()],
            Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
            _ => return None,
        };
        let fits = types
            .iter()
            .any(|expected| *expected == actual || (*expected == "number" && actual == "integer"));
        if !fits {
            // `null` is how an optional argument's schema says "may be left out".
            let expected: Vec<&str> = types.into_iter().filter(|name| *name != "null").collect();
            return Some(format!("is {actual}, expected {}", expected.join(" or ")));
        }
        if let Some(Value::Array(options)) = schema.get("enum")
            && !options.contains(value)
        {
            return Some(format!(
                "is {value}, expected one of {}",
                options
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let (Value::Array(items), Some(item_schema)) = (value, schema.get("items")) {
            for (index, item) in items.iter().enumerate() {
                if let Some(problem) = allows(item_schema, item) {
                    return Some(format!("[{index}] {problem}"));
                }
            }
        }
        None
    }
    let mut problems = Vec::new();
    if let Some(message) = unknown_arguments(tool, schema, args) {
        problems.push(message);
    }
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !args.contains_key(name) {
            problems.push(format!("{tool}: missing required argument `{name}`"));
        }
    }
    if let Some(Value::Object(properties)) = schema.get("properties") {
        for (name, value) in args {
            if let Some(problem) = properties
                .get(name)
                .and_then(|schema| allows(schema, value))
            {
                problems.push(format!("{tool}: `{name}` {problem}"));
            }
        }
    }
    problems
}

/// The `entities_on_screen` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct EntitiesOnScreenParams {
    /// Camera entity id (from `cameras`) to project through. Default: the scene camera the
    /// screenshot `entities` table uses (the topmost active 3D camera on the capture target).
    pub camera: Option<EntityId>,
}

/// The `ui_tree` tool's parameters — all optional.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct UiTreeParams {
    /// Only dump interactive rows (the "find the button" read).
    pub clickable_only: Option<bool>,
    /// Only rows whose text, value or name contains this substring (case-insensitive).
    pub text_contains: Option<String>,
    /// Force a full dump. By default a re-read answers `{unchanged: true}` (nodes omitted) or
    /// `{diff: {added, removed, changed}}` against the last dump you were shown.
    pub refresh: Option<bool>,
    /// Also list rows scrolled out of view, marked `scrolled_out` (above | below | left |
    /// right; their rect is where they would be — not clickable there), and give rows in a
    /// scroll area its `scroll_area` {entity, rect}. click_node scroll_into_view reaches them.
    pub include_hidden: Option<bool>,
}

/// The `wait_until` tool's parameters. Conditions: `path` + `equals` (a dot-separated key path
/// into the polled payload, compared to an expected value), or — for `game/ui` —
/// `text_contains` (any node's text matching, case-insensitive). At least one condition is
/// required.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct WaitUntilParams {
    /// `game_state`, `ui_tree`, or `world`.
    pub source: String,
    /// world: the entity, with `component`.
    pub entity: Option<EntityId>,
    /// world: component name.
    pub component: Option<String>,
    /// world: resource name, instead of entity + component.
    pub resource: Option<String>,
    /// world: eq (default) | ne | gt | gte | lt | lte.
    pub op: Option<String>,
    /// world: step up to this many frames instead of waiting in real time (1..=3600; ends
    /// paused).
    pub max_frames: Option<u32>,
    /// game_state/ui_tree: dot path into the payload (`player.hp`); world: reflect path
    /// (`.translation.y`). Omitted = the whole value.
    pub path: Option<String>,
    /// The value to compare with (numbers compare numerically).
    pub equals: Option<serde_json::Value>,
    /// ui_tree: any node's text contains this (case-insensitive).
    pub text_contains: Option<String>,
    /// Poll interval, ms (200; 50..=2000).
    pub interval_ms: Option<u64>,
    /// Give up after this many ms (10000; 100..=60000) with `met: false`.
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum WaitCondition {
    /// Lowercased needle; the `game/ui` fetch filters server-side, so "met" is "any node".
    UiText(String),
    PathEquals(String, serde_json::Value),
}

/// Validates `wait_until`'s arguments into the BRP method suffix to poll and the condition.
pub(crate) fn plan_wait(
    source: &str,
    path: Option<String>,
    equals: Option<Value>,
    text_contains: Option<&str>,
) -> Result<(&'static str, WaitCondition), ErrorData> {
    let source_method = match source {
        "game_state" => "state",
        // The tool's name; `game_ui` is the older spelling (review_0004 D01).
        "ui_tree" | "game_ui" => "ui",
        other => {
            return Err(ErrorData::invalid_params(
                format!("unknown source {other:?} (expected game_state|ui_tree|world)"),
                None,
            ));
        }
    };
    let needle = text_contains.map(str::trim).filter(|t| !t.is_empty());
    let condition = match (needle, equals) {
        (Some(_), Some(_)) => {
            return Err(ErrorData::invalid_params(
                "provide either path+equals or text_contains, not both",
                None,
            ));
        }
        (Some(_), None) if source_method != "ui" => {
            return Err(ErrorData::invalid_params(
                "text_contains only applies to source ui_tree (use path+equals for game_state)",
                None,
            ));
        }
        (Some(needle), None) => WaitCondition::UiText(needle.to_lowercase()),
        // An omitted/empty path compares the whole payload.
        (None, Some(expected)) => WaitCondition::PathEquals(path.unwrap_or_default(), expected),
        (None, None) => {
            return Err(ErrorData::invalid_params(
                "provide path+equals, or text_contains (ui_tree only)",
                None,
            ));
        }
    };
    Ok((source_method, condition))
}

/// Whether one polled payload meets a `wait_until` condition.
pub(crate) fn wait_met(condition: &WaitCondition, payload: &Value) -> bool {
    match condition {
        WaitCondition::UiText(_) => payload
            .get("nodes")
            .and_then(Value::as_array)
            .is_some_and(|nodes| !nodes.is_empty()),
        WaitCondition::PathEquals(path, expected) => {
            values_equal(json_path(payload, path).unwrap_or(&Value::Null), expected)
        }
    }
}

pub(crate) use crate::compare::{json_path, values_equal};

/// The `click_node` tool's parameters — exactly one selector.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ClickNodeParams {
    /// Case-insensitive substring of the node's text (buttons aggregate their label, so
    /// `"Connect"` matches the Connect button's row).
    pub text_contains: Option<String>,
    /// The node's entity id, as ui_tree lists it.
    pub entity: Option<EntityId>,
    /// The node's exact `[x, y, w, h]` rect, as ui_tree reported it.
    pub rect: Option<Vec<f64>>,
    /// Where in the node to click, as fractions of its visible rect: `[0, 0]` its top-left,
    /// `[1, 1]` its bottom-right; default `[0.5, 0.5]`, the center. A slider at 80%:
    /// `[0.8, 0.5]`.
    pub at: Option<Vec<f64>>,
    /// When the node is scrolled out of its scroll area (or cut by it), wheel that area —
    /// real input, as a person would — until it is in view, then click. Fails naming the area
    /// if it never comes into view.
    pub scroll_into_view: Option<bool>,
    /// Drag instead of click: press at `at`, move to this point (fractions of the same rect)
    /// in steps, release there — a slider's thumb or track to 80%: `at` its thumb or
    /// `[0.5, 0.5]`, `drag_to` `[0.8, 0.5]`. Bevy's sliders take a click on the track as the
    /// start of a drag (`TrackClick::Drag`, the default), so a click alone doesn't move them.
    pub drag_to: Option<Vec<f64>>,
    /// After the click, wait for this (wait_until's condition: `{source: game_state|ui_tree,
    /// path, equals}` or `{source: ui_tree, text_contains}`, `timeout_ms` (5000)); the answer
    /// carries `waited: {met, elapsed_ms, last}`.
    pub wait_for: Option<serde_json::Value>,
    /// Milliseconds between move→press→release so bevy's per-frame hover/click processing
    /// sees each step. Default 50, clamped 0..=1000.
    pub step_delay_ms: Option<u64>,
}

/// `click_node`'s `at`, checked: two fractions in 0..=1.
pub(crate) fn click_fraction(at: Option<&[f64]>) -> Result<[f64; 2], ErrorData> {
    match at {
        None => Ok([0.5, 0.5]),
        Some(&[fx, fy]) if (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy) => Ok([fx, fy]),
        Some(other) => Err(ErrorData::invalid_params(
            format!("at: {other:?} must be [fx, fy], each in 0..=1 (fractions of the node's rect)"),
            None,
        )),
    }
}

/// `click_node`'s `wait_for`, checked: the poll source, the condition and the timeout (ms).
pub(crate) fn plan_click_wait(
    wait: &Value,
) -> Result<(&'static str, WaitCondition, u64), ErrorData> {
    let object = wait.as_object().ok_or_else(|| {
        ErrorData::invalid_params(
            "wait_for must be an object like wait_until's arguments",
            None,
        )
    })?;
    for key in object.keys() {
        if !["source", "path", "equals", "text_contains", "timeout_ms"].contains(&key.as_str()) {
            return Err(ErrorData::invalid_params(
                format!(
                    "wait_for: unknown field `{key}` (source, path, equals, text_contains, \
                     timeout_ms; for a world value use wait_until)"
                ),
                None,
            ));
        }
    }
    let source = object
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ErrorData::invalid_params("wait_for: missing source (game_state | ui_tree)", None)
        })?;
    let (method, condition) = plan_wait(
        source,
        object
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned),
        object.get("equals").cloned(),
        object.get("text_contains").and_then(Value::as_str),
    )
    .map_err(|err| ErrorData::invalid_params(format!("wait_for: {}", err.message), None))?;
    let timeout = object
        .get("timeout_ms")
        .map(|value| {
            value.as_u64().ok_or_else(|| {
                ErrorData::invalid_params("wait_for: timeout_ms must be a whole number", None)
            })
        })
        .transpose()?
        .unwrap_or(5000);
    Ok((method, condition, timeout))
}

fn source_is_ui(wait: Option<&Value>) -> bool {
    matches!(
        wait.and_then(|wait| wait.get("source"))
            .and_then(Value::as_str),
        Some("ui_tree" | "game_ui")
    )
}

/// The point `at` (fractions) of a `[x, y, w, h]` rect, kept a pixel inside it.
pub(crate) fn point_in(rect: [f64; 4], [fx, fy]: [f64; 2]) -> [f64; 2] {
    let [x, y, w, h] = rect;
    let inside = |start: f64, size: f64, fraction: f64| {
        let point = start + size * fraction;
        if size >= 2.0 {
            point.clamp(start + 0.5, start + size - 0.5)
        } else {
            start + size / 2.0
        }
    };
    [inside(x, w, fx), inside(y, h, fy)]
}

/// `click_node`'s selector: exactly one of the three.
#[derive(Debug, PartialEq)]
pub(crate) enum ClickSelector {
    /// Lowercased substring of the node's text.
    Text(String),
    Entity(u64),
    Rect(Vec<f64>),
}

impl ClickSelector {
    pub(crate) fn from_params(
        text_contains: Option<String>,
        entity: Option<u64>,
        rect: Option<Vec<f64>>,
    ) -> Result<Self, ErrorData> {
        match (text_contains, entity, rect) {
            (Some(text), None, None) => Ok(Self::Text(text.to_lowercase())),
            (None, Some(entity), None) => Ok(Self::Entity(entity)),
            (None, None, Some(rect)) => Ok(Self::Rect(rect)),
            _ => Err(ErrorData::invalid_params(
                "provide exactly one of: text_contains | entity | rect",
                None,
            )),
        }
    }

    fn matches(&self, node: &Value) -> bool {
        match self {
            // The label, a field's contents, or the entity's `Name`: an icon button or an
            // empty text field has no text, and "name_field" is how the dump calls it.
            Self::Text(needle) => ["text", "value", "name"].iter().any(|key| {
                node.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.to_lowercase().contains(needle))
            }),
            Self::Entity(want) => node.get("entity").and_then(Value::as_u64) == Some(*want),
            // Element-wise numeric equality: the dump's rects are integers and the selector
            // arrives as floats — `json!(560.0) != json!(560)`, so whole-value equality never
            // matched a rect copied from a dump.
            Self::Rect(want) => node
                .get("rect")
                .and_then(Value::as_array)
                .is_some_and(|have| {
                    have.len() == want.len()
                        && have.iter().zip(want).all(|(h, w)| h.as_f64() == Some(*w))
                }),
        }
    }
}

/// The first clickable node in a UI dump that the selector matches (dump order =
/// back-to-front), and its rect's center in pointer-pixel space: what the fuzz glue checks;
/// `click_node` uses [`find_click_node`] and its `at`.
#[cfg(feature = "fuzzing")]
pub(crate) fn find_click_target<'a>(
    dump: &'a Value,
    selector: &ClickSelector,
) -> Result<(&'a Value, [f64; 2]), ErrorData> {
    let (node, [x, y, w, h]) = find_click_node(dump, selector)?;
    Ok((node, [x + w / 2.0, y + h / 2.0]))
}

/// The first clickable node in a UI dump that the selector matches, and its rect. A row the
/// dump marks `scrolled_out` (an `include_hidden` read) is found too: the caller scrolls it
/// into view before clicking.
pub(crate) fn find_click_node<'a>(
    dump: &'a Value,
    selector: &ClickSelector,
) -> Result<(&'a Value, [f64; 4]), ErrorData> {
    let nodes = dump
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| ErrorData::internal_error("the UI read returned no nodes array", None))?;
    let node = nodes
        .iter()
        .find(|node| {
            node.get("clickable").and_then(Value::as_bool) == Some(true) && selector.matches(node)
        })
        .ok_or_else(|| {
            ErrorData::internal_error(
                match selector {
                    ClickSelector::Text(needle) => format!(
                        "no clickable node with text, value or name containing {needle:?} — call ui_tree and pick from the clickable rows (clickable_only:true keeps this read small); a row scrolled out of view: pass scroll_into_view: true"
                    ),
                    _ => "no clickable node matches — call ui_tree and pick from the clickable rows; a row scrolled out of view: pass scroll_into_view: true".to_owned(),
                },
                None,
            )
        })?;
    let rect: Vec<f64> = node
        .get("rect")
        .and_then(Value::as_array)
        .and_then(|values| values.iter().map(Value::as_f64).collect())
        .ok_or_else(|| ErrorData::internal_error("matched node has no rect", None))?;
    let [x, y, w, h] = rect[..] else {
        return Err(ErrorData::internal_error(
            "matched node's rect is not [x, y, w, h]",
            None,
        ));
    };
    Ok((node, [x, y, w, h]))
}

/// Whether the pointer is over `node`, per a `game/ui` dump taken after moving onto it: the
/// node's row reads hovered/pressed (its own hover, a hovered descendant's — a button's label
/// — or its driven `Interaction`). `Err` names what the pointer is over instead.
pub(crate) fn pointer_is_over(dump: &Value, node: &Value) -> Result<(), String> {
    let nodes = dump
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let row = nodes
        .iter()
        .find(|row| row.get("entity") == node.get("entity"));
    let hovered = row.is_some_and(|row| {
        row.get("pointer_hovered") == Some(&json!(true))
            || matches!(
                row.get("interaction").and_then(Value::as_str),
                Some("Hovered" | "Pressed")
            )
    });
    if hovered {
        return Ok(());
    }
    let over: Vec<String> = nodes
        .iter()
        .filter(|row| row.get("pointer_hovered") == Some(&json!(true)))
        .map(|row| {
            let label = row
                .get("text")
                .or_else(|| row.get("name"))
                .and_then(Value::as_str);
            match label {
                Some(label) => format!("{} ({label:?})", row["entity"]),
                None => row["entity"].to_string(),
            }
        })
        .collect();
    Err(if row.is_none() {
        "nothing: the node is no longer on screen".to_owned()
    } else if over.is_empty() {
        "no pickable node".to_owned()
    } else {
        over.join(", ")
    })
}

/// The `type_text` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct TypeTextParams {
    /// The text to type (at most 2000 characters). `\n` presses Enter, `\t` Tab, `\b`
    /// Backspace; capitals
    /// and symbols hold Shift as a person would on a US layout.
    pub text: String,
    /// `true`: empty the focused field first, as a person would (Ctrl+A, Backspace; then, if
    /// ui_tree still shows a value, Ctrl+End and a Backspace per character). `text` may then
    /// be empty.
    pub clear: Option<bool>,
}

/// The `find_entities` tool's parameters — all optional.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct FindEntitiesParams {
    /// Case-insensitive substring of the entity's `Name`.
    pub name_contains: Option<String>,
    /// Component names (short, e.g. `Transform`, `Camera3d`; or full type paths) the entity
    /// must all have.
    pub with: Option<Vec<String>>,
    /// List each match's components by short name.
    pub components: Option<bool>,
    /// Short component names (e.g. `["Position", "LinearVelocity"]`, at most 16) whose
    /// reflected values are returned inline under each match's `values` map in one call.
    pub values: Option<Vec<String>>,
    /// Most entities to list (default 50, at most 500); `total` counts every match.
    pub limit: Option<u32>,
}

/// The `inspect` tool's parameters: an entity, a resource, or neither (list the resources).
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct InspectParams {
    /// Entity id (from find_entities, ui_tree, cameras, entities_on_screen).
    pub entity: Option<EntityId>,
    /// Only these components of the entity, by short name (default: every reflected one).
    pub components: Option<Vec<String>>,
    /// A resource by short name (e.g. `Time<Virtual>`), instead of an entity.
    pub resource: Option<String>,
    /// Just this field: a reflect path (`.translation.x`) into the one component named in
    /// `components` (or the resource). Answers `{…, value}` — a small read.
    pub path: Option<String>,
}

/// The `time_control` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct TimeControlParams {
    /// `status` | `pause` | `resume` | `speed`.
    pub action: String,
    /// With `speed`: clock speed relative to real time, 0..=100 (0.25 = quarter speed).
    pub speed: Option<f64>,
}

/// The `step_frames` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct StepFramesParams {
    /// Frames to advance (1..=3600, default 1).
    pub frames: Option<u32>,
    /// Keys held for exactly these frames (pressed on the first, released after the last),
    /// by KeyCode name.
    pub hold_keys: Option<Vec<String>>,
    /// Game-clock milliseconds per frame (default 16.67 = 60 fps, 1..=1000).
    pub frame_ms: Option<f64>,
    /// Also capture a screenshot of the frame the step ends on.
    pub screenshot: Option<bool>,
    /// With `screenshot`: downscale the served image's long edge to this many pixels.
    pub max_dimension: Option<u32>,
    /// Input applied at exact frames of the step: `[{"frame": 0, "keyboard": {"key": "KeyW"}},
    /// {"frame": 12, "keyboard": {"key": "Space"}}, {"frame": 20, "mouse": {"input":
    /// "motion", "dx": 40}}]` — each entry is one keyboard_input / mouse_input / gamepad_input
    /// call's arguments, frame 0-based. Keys stay held until a later entry releases them
    /// (`"pressed": false`).
    pub inputs: Option<Vec<Value>>,
    /// Values to read before the first frame and after every frame (at most 16):
    /// `[{"entity": 42, "component": "Transform", "path": ".translation.y"}, {"resource":
    /// "Score"}]` → `recorded: [{…, values: [v0, v1, …]}]`.
    pub record: Option<Vec<Value>>,
    /// Stop early after the first frame on which this holds: `{"entity": 42, "component":
    /// "Transform", "path": ".translation.y", "op": "lt", "value": 0}` (op: eq | ne | gt |
    /// gte | lt | lte).
    pub until: Option<Value>,
}

/// Entity observation query for `input_sequence`'s `observe` parameter (same semantics as
/// `find_entities`, returned inline under `observed` after the sequence finishes).
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ObserveEntitiesParams {
    /// Entities must carry every component listed (short names, e.g. `["Cube"]`).
    pub with: Option<Vec<String>>,
    /// Substring match on `Name` (case-insensitive).
    pub name_contains: Option<String>,
    /// Reflected component values to include inline per match (up to 16 short names,
    /// e.g. `["Position", "LinearVelocity"]`).
    pub values: Option<Vec<String>>,
    /// Max matches returned (default 50, max 200).
    pub limit: Option<usize>,
}

/// The `input_sequence` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct InputSequenceParams {
    /// Steps: a device-mock call (`{"keyboard": {…}}`, `{"gamepad": {…}}`, `{"mouse": {…}}` —
    /// the inner object is that mock's full params) or a wait (`{"ticks": 60}` — 60 frames ≈
    /// 1 s at 60 Hz). Max 100 steps; total wait budget 3600 ticks.
    pub steps: Vec<serde_json::Value>,
    /// Milliseconds per tick for `ticks` steps. Default 16.7 (60 Hz), clamped 1..=1000.
    pub tick_ms: Option<f64>,
    /// Turn-based mode: resume the clock if paused before running `steps`, then pause it again
    /// afterwards (even on step error). Triggers `HarnessTimeEvent` so networked hosts can
    /// pause/unpause their server in lockstep. Defaults `include_state` to `true` and omits
    /// the verbose per-step echo on success.
    pub pause_after: Option<bool>,
    /// Include the post-sequence `game_state` snapshot under `state`. Defaults to `true` when
    /// `pause_after` is `true`, otherwise `false`.
    pub include_state: Option<bool>,
    /// Query matching world entities (`find_entities`) after the sequence finishes (and after
    /// pausing when `pause_after` is `true`) and return the result under `observed`.
    pub observe: Option<ObserveEntitiesParams>,
}

/// `input_sequence` limits: steps per call, and the total of all `ticks` waits.
pub(crate) const MAX_SEQUENCE_STEPS: usize = 100;
pub(crate) const MAX_SEQUENCE_TICKS: u64 = 3600;

/// One validated `input_sequence` step.
#[derive(Debug, PartialEq)]
pub(crate) enum SequenceStep {
    Wait(u64),
    Device(String, Value),
}

/// Validates a whole `input_sequence` script before anything is sent (so a typo in step 7
/// can't leave steps 0..6's presses held): the tick length, and every step as a wait or a
/// device call with object params, within [`MAX_SEQUENCE_STEPS`] and [`MAX_SEQUENCE_TICKS`].
pub(crate) fn plan_sequence(
    steps: &[Value],
    tick_ms: Option<f64>,
) -> Result<(std::time::Duration, Vec<SequenceStep>), ErrorData> {
    if steps.len() > MAX_SEQUENCE_STEPS {
        return Err(ErrorData::invalid_params(
            format!(
                "too many steps ({}) — max {MAX_SEQUENCE_STEPS}",
                steps.len()
            ),
            None,
        ));
    }
    let tick_ms = tick_ms.unwrap_or(16.7);
    if !tick_ms.is_finite() {
        return Err(ErrorData::invalid_params(
            "tick_ms must be a finite number",
            None,
        ));
    }
    let tick = std::time::Duration::from_secs_f64(tick_ms.clamp(1.0, 1000.0) / 1000.0);

    // Validate the whole script before sending anything, so a typo in step 7 can't leave
    // steps 0..6's presses held.
    let mut plan = Vec::with_capacity(steps.len());
    let mut total_ticks = 0u64;
    for (idx, step) in steps.iter().enumerate() {
        let Some(object) = step.as_object() else {
            return Err(ErrorData::invalid_params(
                format!("step {idx} must be an object"),
                None,
            ));
        };
        // Exactly one key: `{"ticks": 5, "keyboard": …}` or a step naming two devices would
        // otherwise run one of them and silently drop the other.
        let mut keys = object.keys();
        let (Some(kind), None) = (keys.next(), keys.next()) else {
            return Err(ErrorData::invalid_params(
                format!(
                    "step {idx}: expected exactly one of keyboard|gamepad|mouse|ticks, got {:?}",
                    object.keys().collect::<Vec<_>>()
                ),
                None,
            ));
        };
        if kind == "ticks" {
            let ticks = object[kind].as_u64().ok_or_else(|| {
                ErrorData::invalid_params(
                    format!("step {idx}: ticks must be a non-negative integer"),
                    None,
                )
            })?;
            // Saturating: a wrapping sum let `[3000, u64::MAX - 2999]` pass the budget, and
            // the step's sleep then overflowed `Duration` (a panic on the server thread).
            total_ticks = total_ticks.saturating_add(ticks);
            if total_ticks > MAX_SEQUENCE_TICKS {
                return Err(ErrorData::invalid_params(
                    format!(
                        "step {idx}: total wait {total_ticks} ticks exceeds the budget of \
                         {MAX_SEQUENCE_TICKS}"
                    ),
                    None,
                ));
            }
            plan.push(SequenceStep::Wait(ticks));
            continue;
        }
        if !matches!(kind.as_str(), "keyboard" | "gamepad" | "mouse") {
            return Err(ErrorData::invalid_params(
                format!("step {idx}: expected one of keyboard|gamepad|mouse|ticks, got {kind:?}"),
                None,
            ));
        }
        let device = kind;
        let params = object[kind].clone();
        if !params.is_object() {
            return Err(ErrorData::invalid_params(
                format!("step {idx}: {device} must be an object of mock params"),
                None,
            ));
        }
        plan.push(SequenceStep::Device(device.clone(), params));
    }
    Ok((tick, plan))
}

/// The `game_assert` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AssertParams {
    /// Expectations, each `{"source": "game_state"|"ui_tree", "path": "dot.separated.key",
    /// "op": "eq"|"ne"|"gt"|"gte"|"lt"|"lte"|"exists"|"text_contains", "value": …}`.
    /// `text_contains` (ui_tree) checks any node's text, case-insensitive; numbers compare
    /// numerically.
    pub expectations: Vec<serde_json::Value>,
}

/// Validates `game_assert`'s expectations and returns the sources to fetch. Every source is
/// checked before anything is fetched: the fetch maps a source onto a BRP method, so an
/// unchecked source would call arbitrary `{prefix}/*` methods (a capture, an input mock) from
/// what should be a read (review_0001 A06).
pub(crate) fn assert_sources(
    expectations: &[Value],
) -> Result<std::collections::BTreeSet<&'static str>, ErrorData> {
    if expectations.is_empty() {
        return Err(ErrorData::invalid_params(
            "provide at least one expectation",
            None,
        ));
    }
    let mut sources = std::collections::BTreeSet::new();
    for (idx, expectation) in expectations.iter().enumerate() {
        match expectation.get("source").and_then(Value::as_str) {
            Some("game_state") => {
                sources.insert("game_state");
            }
            Some("game_ui") => {
                sources.insert("game_ui");
            }
            // The tool's name; `game_ui` is the older spelling (review_0004 D01).
            Some("ui_tree") => {
                sources.insert("ui_tree");
            }
            other => {
                return Err(ErrorData::invalid_params(
                    format!(
                        "expectation {idx}: unknown source {} (expected game_state|ui_tree)",
                        other.map_or("(missing)".to_owned(), |source| format!("{source:?}"))
                    ),
                    None,
                ));
            }
        }
    }
    Ok(sources)
}

/// Evaluates `game_assert` expectations against the fetched payloads (keyed by source):
/// the pass count and one failure entry (with the actual value, or an `error`) per miss.
pub(crate) fn evaluate_expectations(
    expectations: &[Value],
    payloads: &serde_json::Map<String, Value>,
) -> (u32, Vec<Value>) {
    let mut passed_count = 0u32;
    let mut failures = Vec::new();
    for expectation in expectations {
        let source = expectation
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("");
        let path = expectation
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("");
        let op = expectation.get("op").and_then(Value::as_str).unwrap_or(
            if expectation.get("text_contains").is_some() {
                "text_contains"
            } else {
                "eq"
            },
        );
        let Some(payload) = payloads.get(source) else {
            failures.push(json!({
                "expectation": expectation,
                "error": format!("source {source:?} was not fetched (expected game_state|ui_tree)"),
            }));
            continue;
        };
        let actual = json_path(payload, path).cloned().unwrap_or(Value::Null);

        let passed = match op {
            "exists" => !actual.is_null(),
            "text_contains" => {
                // A missing or non-string needle is an error, not "" — the empty needle is in
                // every text, so the assertion would pass vacuously.
                let Some(needle) = expectation
                    .get("text_contains")
                    .or_else(|| expectation.get("value"))
                    .and_then(Value::as_str)
                else {
                    failures.push(json!({
                        "expectation": expectation,
                        "error": "op \"text_contains\" requires a string (text_contains or value)",
                    }));
                    continue;
                };
                let needle = needle.to_lowercase();
                node_texts(payload).any(|text| text.to_lowercase().contains(&needle))
            }
            op => {
                let Some(expected) = expectation.get("value") else {
                    failures.push(json!({
                        "expectation": expectation,
                        "error": format!("op {op:?} requires a value"),
                    }));
                    continue;
                };
                match op {
                    "eq" => values_equal(&actual, expected),
                    "ne" => !values_equal(&actual, expected),
                    "gt" | "gte" | "lt" | "lte" => {
                        let (Some(x), Some(y)) = (actual.as_f64(), expected.as_f64()) else {
                            failures.push(json!({
                                "expectation": expectation,
                                "actual": actual,
                                "error": format!("op {op:?} requires numeric values"),
                            }));
                            continue;
                        };
                        match op {
                            "gt" => x > y,
                            "gte" => x >= y,
                            "lt" => x < y,
                            _ => x <= y,
                        }
                    }
                    _ => {
                        failures.push(json!({
                            "expectation": expectation,
                            "error": format!("unknown op {op:?} (expected eq|ne|gt|gte|lt|lte|exists|text_contains)"),
                        }));
                        continue;
                    }
                }
            }
        };
        if passed {
            passed_count += 1;
        } else {
            failures.push(json!({ "expectation": expectation, "actual": actual }));
        }
    }
    (passed_count, failures)
}

/// The display text of every node in a UI dump payload.
fn node_texts(payload: &serde_json::Value) -> impl Iterator<Item = &str> {
    payload
        .get("nodes")
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| node.get("text").and_then(Value::as_str))
        })
        .into_iter()
        .flatten()
}

/// The handle handed to every [`HarnessTool`] callback: it calls the app's methods — the
/// harness's `game/*` and those the host registered with [`crate::register_game_method`] —
/// over the harness's in-process channel (ADR 0020), the way the built-in tools do.
///
/// Clones share the channel. Each call times out after `CALL_TIMEOUT` (30 s): requests are
/// answered once per frame, so a stalled app (a debugger breakpoint, a long blocking load)
/// would otherwise hang every tool call forever.
#[derive(Clone)]
pub struct HarnessClient {
    sender: crate::dispatch::RequestSender,
    /// The MCP session it calls for (`mcp-<n>`), named on every request for the record.
    origin: Option<Arc<str>>,
}

/// The name the overlay's Tools menu gives as an MCP client: a person's calls, in the record
/// and `run.json`, apart from any agent's.
pub(crate) const OVERLAY_CLIENT: &str = "bevy_mcp_harness overlay";

/// How long one method call may take before [`HarnessClient::call`] gives up.
pub const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

impl HarnessClient {
    pub(crate) fn new(sender: crate::dispatch::RequestSender) -> Self {
        Self {
            sender,
            origin: None,
        }
    }

    /// This client, calling for the session `origin`.
    fn for_session(mut self, origin: &str) -> Self {
        self.origin = Some(Arc::from(origin));
        self
    }

    /// One method call: its result, or the error as the text an agent reads: the method's
    /// message (and its `data`, when it has some). Never the internal method name or the
    /// JSON-RPC code: an agent knows only tools (review_0004 D01).
    pub async fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let answer = self
            .sender
            .send_as(method, Some(params), self.origin.clone());
        match tokio::time::timeout(CALL_TIMEOUT, answer.recv()).await {
            Err(_) => Err(format!(
                "the app did not answer within {} s (frozen, paused in a debugger, or blocked \
                 in a long load?)",
                CALL_TIMEOUT.as_secs()
            )),
            Ok(Err(_)) => Err("the app stopped before answering".to_owned()),
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(match &error.data {
                Some(data) => format!("{} ({data})", error.message),
                None => error.message,
            }),
        }
    }
}

/// Who may call the MCP surface. Every request must carry `Authorization: Bearer <token>`
/// unless this is [`McpAuth::None`]; anything else is HTTP 401 before rmcp reads the body
/// (ADR 0020). The token keeps out web pages in the developer's browser and other users on
/// the machine — not processes running as the developer, which can read it.
#[derive(Clone, Debug, Default)]
pub enum McpAuth {
    /// A bearer token: `BEVY_MCP_HARNESS_TOKEN` from the environment when set (put the same
    /// value in the agent's MCP config, e.g. `.mcp.json`'s `headers` with `${VAR}`), otherwise
    /// a random one written to `mcp_harness/mcp_token` (owner-only; `mcp_token-<port>` for a
    /// non-default port), whose path is logged.
    #[default]
    Token,
    /// This token (tests, hosts that manage their own secret).
    Fixed(String),
    /// No authentication — any local web page can call the tools. Logs a warning at start.
    None,
}

/// The environment variable [`McpAuth::Token`] reads.
pub(crate) const TOKEN_ENV: &str = "BEVY_MCP_HARNESS_TOKEN";

/// The token the listener will require, per [`McpAuth`]. A generated token is written to a
/// file only the user can read; if that fails, the listener still requires it (and nobody
/// can connect until the file can be written) — never falls back to no authentication.
pub(crate) fn resolve_token(auth: &McpAuth, mcp_port: u16) -> Option<String> {
    match auth {
        McpAuth::None => {
            warn!(
                "mcp listener has no authentication (McpAuth::None): any local web page can \
                 call the tools"
            );
            None
        }
        McpAuth::Fixed(token) => Some(token.clone()),
        McpAuth::Token => {
            if let Some(token) = std::env::var(TOKEN_ENV).ok().filter(|t| !t.is_empty()) {
                info!("mcp listener requires the bearer token from {TOKEN_ENV}");
                return Some(token);
            }
            let token = random_token();
            let path = token_path(mcp_port);
            match write_private(&path, &token) {
                Ok(()) => info!(
                    "mcp listener requires a bearer token; it is in {} (or set {TOKEN_ENV})",
                    path.display()
                ),
                Err(err) => error!(
                    "mcp listener: could not write its token to {}: {err}; set {TOKEN_ENV} \
                     to connect",
                    path.display()
                ),
            }
            Some(token)
        }
    }
}

/// Where a generated token is written: `mcp_harness/mcp_token`, or `mcp_token-<port>` for a
/// non-default port (several clients on one machine).
pub(crate) fn token_path(mcp_port: u16) -> std::path::PathBuf {
    let name = if mcp_port == crate::DEFAULT_MCP_PORT {
        "mcp_token".to_owned()
    } else {
        format!("mcp_token-{mcp_port}")
    };
    std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("mcp_harness")
        .join(name)
}

/// 32 random bytes from the OS, as hex.
fn random_token() -> String {
    let mut bytes = [0u8; 32];
    if let Err(err) = getrandom::fill(&mut bytes) {
        // No OS randomness is not something to paper over with a weak token.
        panic!("mcp listener: no OS randomness for its token: {err}");
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes `contents` to `path`, readable and writable by the owner only (Unix mode 0600; the
/// directory is created as needed). Replaces an existing file.
fn write_private(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(contents.as_bytes())
}

/// Compares in time independent of where the inputs differ (lengths may leak).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The listener's gate: the bearer token, before rmcp sees anything.
async fn require_token(
    axum::extract::State(token): axum::extract::State<Arc<str>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let given = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if given.is_some_and(|given| constant_time_eq(given.as_bytes(), token.as_bytes())) {
        return next.run(request).await;
    }
    (
        axum::http::StatusCode::UNAUTHORIZED,
        [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
        "missing or wrong bearer token (Authorization: Bearer <token>; see the game's log for \
         where the token is)",
    )
        .into_response()
}

type ToolFuture = std::pin::Pin<Box<dyn Future<Output = Result<serde_json::Value, String>> + Send>>;
type ToolCallback = Arc<dyn Fn(HarnessClient, serde_json::Value) -> ToolFuture + Send + Sync>;

/// A host-supplied MCP tool, registered via [`crate::McpHarnessConfig::extra_tools`] and served
/// by the harness's MCP server alongside the built-ins. The callback receives parsed arguments
/// (schema generated from `P` via schemars) and a [`HarnessClient`]; return the tool's result as
/// JSON (served as pretty-printed text content) or an `Err` message (surfaced as a tool error).
///
/// The host never touches rmcp types: everything (schema, dispatch, error mapping) is handled
/// here.
#[derive(Clone)]
pub struct HarnessTool {
    name: String,
    description: String,
    input_schema: serde_json::Value,
    call: ToolCallback,
    /// Optional harness method name (e.g. `"game/levels"`) whose registered precondition
    /// `plan_check` should evaluate for this tool (review_0005 E03).
    precondition_method: Option<String>,
}

impl HarnessTool {
    /// The tool's name, as `tools/list` shows it.
    #[cfg_attr(not(feature = "overlay"), allow(dead_code))]
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Defines a tool whose arguments deserialize into `P` (its JSON schema is generated
    /// automatically). `call` runs on the MCP server thread — never touch the Bevy `World`
    /// from it; drive the app through the [`HarnessClient`] instead.
    pub fn new<P, F, Fut>(name: impl Into<String>, description: impl Into<String>, call: F) -> Self
    where
        P: serde::de::DeserializeOwned + schemars::JsonSchema,
        F: Fn(HarnessClient, P) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<serde_json::Value, String>> + Send + 'static,
    {
        let input_schema = serde_json::to_value(schemars::schema_for!(P))
            .unwrap_or_else(|_| json!({"type": "object"}));
        let call: ToolCallback =
            Arc::new(
                move |client, args| match serde_json::from_value::<P>(args) {
                    Ok(parsed) => Box::pin(call(client, parsed)),
                    Err(err) => Box::pin(async move { Err(format!("invalid arguments: {err}")) }),
                },
            );
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            call,
            precondition_method: None,
        }
    }

    /// Associates this tool with the harness method (registered with
    /// [`crate::register_game_method_with_precondition`]) whose precondition `plan_check`
    /// should evaluate before calling it. Needed whenever the tool's name differs from the
    /// method's suffix after `game/` (e.g. tool `"list_levels"` backed by `"game/levels"`).
    pub fn with_method(mut self, method: impl Into<String>) -> Self {
        self.precondition_method = Some(method.into());
        self
    }

    /// Wraps the tool as an rmcp route on the harness's server struct. The callback gets a
    /// clone of the harness method client and the raw JSON arguments (already schema-validated by
    /// `HarnessTool::new`'s deserialization).
    fn into_route(self, client: HarnessClient) -> ToolRoute<GameTools> {
        let input_schema = match self.input_schema {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        let call = self.call;
        ToolRoute::new_dyn(
            Tool::new(self.name, self.description, Arc::new(input_schema)),
            move |context| {
                let client = client.clone();
                let call = call.clone();
                let args = serde_json::Value::Object(context.arguments.unwrap_or_default());
                Box::pin(async move {
                    match call(client, args).await {
                        Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                            value.to_string(),
                        )])
                        .into()),
                        // `isError: true` content, not a protocol-level error: an expected
                        // failure ("no local player connected") is a normal tool outcome the
                        // agent reads and reacts to, not a server fault.
                        Err(message) => {
                            Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into())
                        }
                    }
                })
            },
        )
    }
}

/// Binds the MCP surface. The MCP port defaults to [`crate::DEFAULT_MCP_PORT`] — NOT 15703,
/// which is `bevy_remote`'s render-subapp BRP port (`DEFAULT_RENDER_PORT`, active whenever
/// `bevy_render` runs): binding our MCP listener there made the render app's BRP bind fail and
/// the main BRP pipeline hang in release builds.
/// What an MCP session is made of: one [`GameTools`] per session, whatever the transport
/// (the HTTP listener, or the in-process agent's pipe, ADR 0025).
#[derive(Clone)]
pub(crate) struct ToolsFactory {
    pub sender: crate::dispatch::RequestSender,
    /// Where every tool call is logged for the record.
    pub calls: crate::dispatch::McpCallLog,
    /// Every call's answer, for the run folder's `calls.jsonl`.
    pub journal: Option<crate::run::CallJournal>,
    pub disabled_tools: Vec<String>,
    pub extra_tools: Vec<HarnessTool>,
    pub profile: crate::ToolProfile,
    pub require_identity: bool,
}

impl ToolsFactory {
    /// A fresh session.
    fn session(&self) -> GameTools {
        GameTools::new(self)
    }

    /// Serves one session over an in-memory pipe and returns the client's end (ADR 0025):
    /// the in-process agent speaks MCP to it exactly as an external client does over HTTP.
    /// Must be called inside a tokio runtime; the session ends when the client's end drops.
    #[cfg(feature = "agent")]
    pub(crate) fn connect_in_process(&self) -> tokio::io::DuplexStream {
        use rmcp::ServiceExt;
        let (client, server) = tokio::io::duplex(1 << 20);
        let tools = self.session();
        tokio::spawn(async move {
            match tools.serve(server).await {
                Ok(running) => {
                    let _ = running.waiting().await;
                }
                Err(error) => warn!("in-process MCP session didn't start: {error}"),
            }
        });
        client
    }
}

/// What the MCP server serves, and to whom.
pub(crate) struct McpServer {
    pub tools: ToolsFactory,
    pub port: u16,
    pub token: Option<String>,
    /// The port, bound at plugin build by [`reserve_port`]; `None`: bound by the server.
    pub listener: Option<std::net::TcpListener>,
}

/// The port bevy_remote's render sub-app binds in a game that adds it: never the harness's.
const BRP_RENDER_PORT: u16 = 15703;

/// The ports a game tries for its MCP listener, in order: the configured one, then the next
/// ones up to [`MCP_PORT_SEARCH`](crate::MCP_PORT_SEARCH) in all (only it with `exact`),
/// skipping bevy_remote's render port.
pub(crate) fn candidate_ports(port: u16, exact: bool) -> Vec<u16> {
    let count = if exact { 1 } else { crate::MCP_PORT_SEARCH };
    (0..count)
        .filter_map(|step| port.checked_add(step))
        .filter(|&candidate| candidate != BRP_RENDER_PORT || candidate == port)
        .collect()
}

/// Outcome of reserving the MCP port at plugin build ([`reserve_port`]).
pub(crate) enum PortReservation {
    /// Bound and ready to hand to the tokio server.
    Bound(std::net::TcpListener),
    /// Overlay Replay relaunch: the parent holds the port until it finishes exiting, so the
    /// server thread retries binding on `config.mcp_port`.
    DeferredRelaunch,
    /// Could not bind any candidate port (already in use with `--mcp-port-exact`, all
    /// [`MCP_PORT_SEARCH`](crate::MCP_PORT_SEARCH) ports taken, or an OS bind error).
    Unavailable,
}

/// Binds the MCP listener at plugin build, moving `config.mcp_port` to the port bound: the
/// configured one, else the next free one (see [`candidate_ports`]). Returns
/// [`PortReservation::DeferredRelaunch`] for a game started by the overlay's Replay (which
/// waits for its exiting parent's port instead of moving), and [`PortReservation::Unavailable`]
/// when no candidate port can be bound — the caller then skips starting the listener and
/// never overwrites another running game's token file (review_0005 E04).
pub(crate) fn reserve_port(config: &mut crate::McpHarnessConfig) -> PortReservation {
    if std::env::var_os(RELAUNCH_ENV).is_some() {
        return PortReservation::DeferredRelaunch;
    }
    let wanted = config.mcp_port;
    let candidates = candidate_ports(wanted, config.mcp_port_exact);
    for &port in &candidates {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                if let Err(err) = listener.set_nonblocking(true) {
                    error!("mcp port {port}: {err}; listener disabled");
                    return PortReservation::Unavailable;
                }
                if port != wanted {
                    let taken = if port - wanted == 1 {
                        format!("port {wanted} is")
                    } else {
                        format!("ports {wanted}-{} are", port - 1)
                    };
                    warn!(
                        "mcp {taken} taken (other games?): listening on {port} instead \
                         (--mcp-port-exact refuses to move)"
                    );
                }
                config.mcp_port = port;
                return PortReservation::Bound(listener);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(err) => {
                error!("mcp port {port}: {err}; listener disabled");
                return PortReservation::Unavailable;
            }
        }
    }
    if config.mcp_port_exact {
        error!(
            "mcp port {wanted} is already in use (--mcp-port-exact): listener disabled so the \
             running game's token file is untouched"
        );
    } else {
        let last = candidates.last().copied().unwrap_or(wanted);
        error!("mcp ports {wanted}-{last} are all in use: listener disabled");
    }
    PortReservation::Unavailable
}

pub(crate) fn start_mcp_server(server: McpServer) {
    std::thread::Builder::new()
        .name("mcp-server".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("mcp server: tokio runtime should build");
            if let Err(err) = runtime.block_on(serve_mcp(server)) {
                error!("mcp server stopped: {err:?}");
            }
        })
        .expect("mcp server: thread should spawn");
}

async fn serve_mcp(server: McpServer) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use rmcp::transport::streamable_http_server::StreamableHttpService;
    use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;

    let McpServer {
        tools,
        port: mcp_port,
        token,
        listener,
    } = server;
    let session_manager: std::sync::Arc<LocalSessionManager> = Default::default();
    let service = StreamableHttpService::new(
        move || Ok(tools.session()),
        session_manager,
        Default::default(),
    );
    let mut router = axum::Router::new().nest_service("/mcp", service);
    if let Some(token) = token {
        router = router.layer(axum::middleware::from_fn_with_state(
            Arc::<str>::from(token),
            require_token,
        ));
    }
    let listener = match listener {
        Some(listener) => tokio::net::TcpListener::from_std(listener)?,
        None => bind_listener(mcp_port).await?,
    };
    info!("mcp tool server listening on http://127.0.0.1:{mcp_port}/mcp");
    axum::serve(listener, router).await?;
    Ok(())
}

/// Set on a game the overlay started again to replay a run (`overlay/runs.rs`): the old
/// game holds the port until it has exited, a moment after it started this one.
pub(crate) const RELAUNCH_ENV: &str = "BEVY_MCP_HARNESS_RELAUNCHED";

/// Binds the MCP port. A game started by the overlay's Replay retries for up to 10 s while
/// the port is in use (its parent is exiting); any other game fails at once, so a stale
/// process holding the port is reported, not waited for.
async fn bind_listener(mcp_port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let relaunched = std::env::var_os(RELAUNCH_ENV).is_some();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match tokio::net::TcpListener::bind(("127.0.0.1", mcp_port)).await {
            Err(error)
                if relaunched
                    && error.kind() == std::io::ErrorKind::AddrInUse
                    && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            result => return result,
        }
    }
}

/// The `gamepad_input` tool's parameters — see `game/gamepad`'s doc comment for
/// the full button/axis name lists and why this is a genuinely different mechanism from an
/// action-level mock.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct GamepadInputParams {
    /// Which kind of input this call sets: `button`, `axis`, or `reset` (releases everything).
    pub input: String,
    /// `button`: one of the 19 standard `GamepadButton` names (`South`, `East`, `North`,
    /// `West`, `C`, `Z`, `LeftTrigger`, `LeftTrigger2`, `RightTrigger`, `RightTrigger2`,
    /// `Select`, `Start`, `Mode`, `LeftThumb`, `RightThumb`, `DPadUp`, `DPadDown`, `DPadLeft`,
    /// `DPadRight`).
    pub button: Option<String>,
    /// `button`: `true` to press (default), `false` to release. Held until you explicitly
    /// release it — this is level-triggered like a real controller, not duration-based.
    pub pressed: Option<bool>,
    /// `true`: press, hold `hold_frames` frames, release — a tap in one call (answers once
    /// it is released). Without it a press is held until you release it.
    pub tap: Option<bool>,
    /// With `tap`: frames to hold (default 2, 1..=600).
    pub hold_frames: Option<u32>,
    /// `axis`: one of the 6 standard `GamepadAxis` names (`LeftStickX`, `LeftStickY`, `LeftZ`,
    /// `RightStickX`, `RightStickY`, `RightZ`).
    pub axis: Option<String>,
    /// `axis`: the value to set, roughly −1.0..1.0 for sticks.
    pub value: Option<f64>,
}

/// The `keyboard_input` tool's parameters — see `brp::keyboard_method`'s doc comment.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct KeyboardInputParams {
    /// `true` to release every currently-pressed key, ignoring `key`/`pressed`.
    pub reset: Option<bool>,
    /// The exact Rust `KeyCode` variant name, e.g. `KeyW`, `Digit1`, `Escape`, `Space`, `Enter`,
    /// `Tab`, `ArrowUp`, `ShiftLeft`, `ControlLeft`, `AltLeft`.
    pub key: Option<String>,
    /// `true` to press (default), `false` to release. Held until you explicitly release it —
    /// level-triggered like a real key, not duration-based.
    pub pressed: Option<bool>,
    /// `true`: press, hold `hold_frames` frames, release — a tap in one call (answers once
    /// it is released). Without it a press is held until you release it.
    pub tap: Option<bool>,
    /// With `tap`: frames to hold (default 2, 1..=600).
    pub hold_frames: Option<u32>,
}

/// The `mouse_input` tool's parameters — see `brp::mouse_method`'s doc comment for the
/// full design (why cursor motion/clicks go through `bevy_picking`'s real event pipeline).
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct MouseInputParams {
    /// Which kind of input this call sets: `button`, `motion`, `move_to`, `wheel`, or `reset`.
    pub input: String,
    /// `button`: `Left`, `Right`, `Middle`, `Back`, or `Forward` (matches `MouseButton`).
    pub button: Option<String>,
    /// `button`: `true` to press (default), `false` to release. Held until released.
    pub pressed: Option<bool>,
    /// `true`: press, hold `hold_frames` frames, release — a tap in one call (answers once
    /// it is released). Without it a press is held until you release it.
    pub tap: Option<bool>,
    /// With `tap`: frames to hold (default 2, 1..=600).
    pub hold_frames: Option<u32>,
    /// `motion`: relative X delta this call. `move_to`: absolute X in the screenshot pixel
    /// space. `wheel`: horizontal scroll amount.
    pub x: Option<f64>,
    /// `motion`: relative Y delta this call. `move_to`: absolute Y. `wheel`: vertical scroll
    /// amount (most wheels only use this one).
    pub y: Option<f64>,
    /// `motion`: alias for `x` (relative dx) — either name works.
    pub dx: Option<f64>,
    /// `motion`: alias for `y` (relative dy).
    pub dy: Option<f64>,
    /// `wheel`: `Line` (default, one detent per unit) or `Pixel` (raw pixel scroll).
    pub unit: Option<String>,
}

/// A device call's params with `pressed` (when given) and `tap`/`hold_frames` (when given)
/// filled in; the method checks them.
fn with_tap(mut params: Value, tap: Option<bool>, hold_frames: Option<u32>) -> Value {
    if params.get("pressed") == Some(&Value::Null) {
        params
            .as_object_mut()
            .map(|object| object.remove("pressed"));
    }
    if let Some(tap) = tap {
        params["tap"] = json!(tap);
    }
    if let Some(frames) = hold_frames {
        params["hold_frames"] = json!(frames);
    }
    params
}

/// The MCP tool surface — every tool dispatches to the harness's methods over an in-process
/// channel ([`crate::dispatch`]); all `World` access lives in the method handlers in [`crate::brp`]. The router is per-instance so
/// host-supplied [`HarnessTool`]s can be added at construction (routes are dynamic closures —
/// no compile-time coupling on the host side).
#[derive(Clone)]
struct GameTools {
    client: HarnessClient,
    /// Every tool: built-ins, then the host's `extra_tools`. Calls route through this one, so
    /// a tool works whether or not it is listed.
    router: ToolRouter<GameTools>,
    /// This session's key, sent as `client` on reads with per-client state (unchanged
    /// suppression, UI diffs, log cursors): one MCP session = one `GameTools` (the service
    /// factory runs per session), so two agents never answer for each other.
    session: String,
    /// The built-in tools `tools/list` shows this session (see `play::CORE_TOOLS`); grows
    /// with `enable_tools`.
    listed: Arc<std::sync::RwLock<std::collections::HashSet<String>>>,
    /// Every call this session makes, for the record (`McpCallMade`).
    calls: crate::dispatch::McpCallLog,
    /// Who this session said it is (`identify`); every call is recorded with it.
    identity: Arc<std::sync::RwLock<Option<play::Identity>>>,
    /// Calls before `identify` are refused (`McpHarnessConfig::require_identity`).
    require_identity: bool,
    /// Every call's answer, for `calls.jsonl`.
    journal: Option<crate::run::CallJournal>,
    /// Explicit tool → backing method name for host `extra_tools` (`HarnessTool::with_method`),
    /// so `plan_check` evaluates the right registered precondition (review_0005 E03).
    tool_methods: Arc<std::collections::HashMap<String, String>>,
}

impl GameTools {
    fn new(factory: &ToolsFactory) -> Self {
        let ToolsFactory {
            sender,
            calls,
            journal,
            disabled_tools,
            extra_tools,
            profile,
            require_identity,
        } = factory.clone();
        static SESSIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let session = format!(
            "mcp-{}",
            SESSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let client = HarnessClient::new(sender).for_session(&session);
        let tool_methods: std::collections::HashMap<String, String> = extra_tools
            .iter()
            .filter_map(|tool| {
                tool.precondition_method
                    .as_ref()
                    .map(|method| (tool.name.clone(), method.clone()))
            })
            .collect();
        let mut router = ToolRouter::new();
        let all = (Self::tool_router() + Self::play_router())
            .into_iter()
            .chain(
                extra_tools
                    .into_iter()
                    .map(|tool| tool.into_route(client.clone())),
            );
        for mut route in all {
            route.attr.input_schema = Arc::new(compact_schema(&route.attr.input_schema));
            router.add_route(route);
        }
        // Hidden tools disappear from tools/list AND fail on call — for hosts where a
        // built-in is meaningless (a headless dedicated server hides screenshots/UI/input).
        for name in disabled_tools {
            router.disable_route(name);
        }
        Self {
            client,
            router,
            session,
            listed: Arc::new(std::sync::RwLock::new(play::profile_tools(&profile))),
            calls,
            identity: Default::default(),
            require_identity,
            journal,
            tool_methods: Arc::new(tool_methods),
        }
    }

    /// The router as `tools/list` shows it this session: built-ins not listed yet are hidden
    /// (they still answer calls — see `router`).
    fn listed_router(&self) -> ToolRouter<GameTools> {
        let listed = self
            .listed
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut router = self.router.clone();
        for tool in play::builtin_tools() {
            if !listed.contains(tool) {
                router.disable_route(tool);
            }
        }
        router
    }

    /// The method a built-in tool calls.
    fn method(&self, name: &str) -> String {
        format!("game/{name}")
    }

    /// The method whose declared precondition `plan_check` checks for `tool`: a host's
    /// explicit [`HarnessTool::with_method`] binding, else the built-in tool→method map,
    /// else `game/<tool>` (review_0005 E03).
    fn precondition_method(&self, tool: &str) -> String {
        if let Some(method) = self.tool_methods.get(tool) {
            return method.clone();
        }
        let suffix = match tool {
            "game_state" => "state",
            "ui_tree" => "ui",
            "keyboard_input" => "keyboard",
            "mouse_input" => "mouse",
            "gamepad_input" => "gamepad",
            "type_text" => "type",
            "find_entities" => "find",
            "time_control" | "step_frames" => "time",
            "exit_game" => "exit",
            "post_instructions" => "panel",
            "read_notes" | "wait_for_human" => "notes",
            other => other,
        };
        self.method(suffix)
    }
}

/// The arguments `args` passes that `schema` (a tool's input schema) doesn't declare, as the
/// error an agent reads — `None` when every argument is known. serde ignores unknown fields, so
/// a misspelt argument (`debug_view` for `debug_views`) silently did nothing: the call ran
/// without it and looked like it had worked. The message names the nearest declared argument
/// and lists them all. A schema this can't read exactly (combinators, `additionalProperties`
/// allowed or a schema of its own) accepts everything, as before.
pub(crate) fn unknown_arguments(
    tool: &str,
    schema: &serde_json::Map<String, Value>,
    args: &serde_json::Map<String, Value>,
) -> Option<String> {
    if ["allOf", "anyOf", "oneOf", "$ref", "patternProperties"]
        .iter()
        .any(|key| schema.contains_key(*key))
        || schema
            .get("additionalProperties")
            .is_some_and(|extra| *extra != json!(false))
    {
        return None;
    }
    let known: Vec<&str> = match schema.get("properties") {
        Some(Value::Object(properties)) => properties.keys().map(String::as_str).collect(),
        Some(_) => return None,
        None => Vec::new(),
    };
    let unknown: Vec<&str> = args
        .keys()
        .map(String::as_str)
        .filter(|name| !known.contains(name))
        .collect();
    let first = *unknown.first()?;
    let names = |list: &[&str]| {
        list.iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut message = format!(
        "{tool}: unknown argument{} {}",
        if unknown.len() == 1 { "" } else { "s" },
        names(&unknown)
    );
    let nearest = nearest_name(first, &known);
    if let Some((_, name)) = nearest {
        message.push_str(&format!(" — did you mean `{name}`?"));
    }
    if known.is_empty() {
        message.push_str(&format!("; {tool} takes no arguments"));
    } else {
        message.push_str(&format!("; {tool} takes {}", names(&known)));
    }
    Some(message)
}

/// The declared name an agent most likely meant by `given`: one that contains it or that it
/// contains, as a word (`text` → `text_contains`, `debug_view` → `debug_views`), else the
/// nearest by edit distance within a quarter of its length (at least 2). Containment comes
/// first: `text` is as near `rect` by edits as it is a prefix of `text_contains`.
pub(crate) fn nearest_name<'a>(given: &str, known: &[&'a str]) -> Option<(usize, &'a str)> {
    let given_lower = given.to_lowercase();
    let contained = known
        .iter()
        .filter(|name| {
            let name = name.to_lowercase();
            given_lower.len() >= 3
                && (name.starts_with(&given_lower)
                    || given_lower.starts_with(&name)
                    || name.split('_').any(|word| word == given_lower))
        })
        .min_by_key(|name| name.len().abs_diff(given.len()));
    if let Some(name) = contained {
        return Some((0, name));
    }
    known
        .iter()
        .map(|name| (edit_distance(given, name), *name))
        .filter(|(distance, name)| *distance <= 2.max(name.len() / 4))
        .min()
}

/// Levenshtein distance over chars (argument names are short).
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous + usize::from(ca != *cb);
            previous = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(row[j + 1] + 1);
        }
    }
    row[b.len()]
}

/// An input schema as `tools/list` serves it: without what an agent doesn't act on — the
/// `$schema` URI, integer `format`s, `minimum: 0` on unsigned fields — and with the doc
/// comments' line breaks folded. Every listed schema is read on every agent turn; this cut
/// about a fifth of them.
pub(crate) fn compact_schema(
    schema: &serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    // `names`: the map is a `properties`/`$defs` table, whose keys are names, not keywords —
    // a property called `format` once vanished from `post_instructions`, and calls naming it
    // were refused as unknown arguments.
    fn compact(value: &Value, names: bool) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(key, value)| {
                        names
                            || !(key.as_str() == "$schema"
                                || key.as_str() == "format"
                                || (key.as_str() == "minimum" && **value == json!(0)))
                    })
                    .map(|(key, value)| {
                        let value = match (key.as_str(), value) {
                            ("description", Value::String(text)) if !names => {
                                Value::String(text.split_whitespace().collect::<Vec<_>>().join(" "))
                            }
                            _ => compact(
                                value,
                                !names
                                    && matches!(
                                        key.as_str(),
                                        "properties" | "$defs" | "definitions"
                                    ),
                            ),
                        };
                        (key.clone(), value)
                    })
                    .collect(),
            ),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| compact(item, false)).collect())
            }
            other => other.clone(),
        }
    }
    match compact(&Value::Object(schema.clone()), false) {
        Value::Object(map) => map,
        _ => unreachable!("an object compacts to an object"),
    }
}

/// Arbitrary-transform 3D camera viewpoint for `screenshot {view}`.
#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct ScreenshotViewParams {
    /// World-space camera position `[x, y, z]`.
    pub position: [f64; 3],
    /// World-space point `[x, y, z]` to look at.
    pub look_at: [f64; 3],
    /// Optional world-space up vector `[x, y, z]` (default `[0, 1, 0]`).
    pub up: Option<[f64; 3]>,
    /// Optional vertical field of view in degrees (`1..=179`).
    pub fov_deg: Option<f64>,
    /// Hide UI during this capture (default `true` so HUD/crosshairs stay out of third-person shots).
    pub hide_ui: Option<bool>,
}

/// The `screenshot` tool's parameters — both optional; omit them for a full-frame capture.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ScreenshotParams {
    /// Filename label: the PNG is saved as `<millis>-<label>.png`.
    pub label: Option<String>,
    /// Serve only this `[x, y, w, h]` region (screenshot pixels, e.g. a ui_tree rect). The
    /// file on disk is always the full frame.
    pub crop: Option<Vec<f64>>,
    /// Downscale the served image to fit this many pixels on its long edge (64..=4096).
    pub max_dimension: Option<u32>,
    /// render_debug builds: `depth`, `normals`, `motion_vectors`, `wireframe`, `ids`,
    /// `deferred`, `deferred_base_color`, `deferred_emissive`, `deferred_metallic_roughness`,
    /// `depth_pyramid` — one image each.
    pub debug_views: Option<Vec<String>>,
    /// Return the image even if identical to the last one you were served.
    pub refresh: Option<bool>,
    /// Number on-screen entities and clickable UI on the image; adds a `marks` table.
    pub marks: Option<bool>,
    /// Capture through this camera (an entity id from `cameras`) for one frame; every camera
    /// is put back afterwards. Mutually exclusive with `view`.
    pub camera: Option<EntityId>,
    /// Capture from an arbitrary 3D viewpoint `{position, look_at, up?, fov_deg?, hide_ui?}`
    /// using a temporary camera for one frame (despawned afterwards). Mutually exclusive with `camera`.
    pub view: Option<ScreenshotViewParams>,
}

/// How many times [`GameTools::capture`] polls, and how long it waits between polls.
const CAPTURE_POLLS: u32 = 60;
const CAPTURE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(150);

/// The content blocks for one finished capture: a text block with everything but the image
/// (`path`, `state`, `entities`, `alignment`, and `unchanged: true` when the image is omitted
/// because the agent already holds it), then the image when there is one.
fn screenshot_blocks(debug_view: Option<&str>, mut result: Value) -> Vec<ContentBlock> {
    let png = result
        .as_object_mut()
        .and_then(|object| object.remove("png_base64"))
        .and_then(|value| value.as_str().map(str::to_owned));
    if let Some(object) = result.as_object_mut() {
        object.remove("ready");
        if let Some(view) = debug_view {
            object.insert("debug_view".into(), json!(view));
        }
        if object.get("unchanged") == Some(&json!(true)) {
            object.insert(
                "note".into(),
                json!("image omitted: identical to the last image you were served"),
            );
        }
    }
    let text = result.to_string();
    let mut blocks = vec![ContentBlock::text(text)];
    if let Some(png) = png {
        blocks.push(ContentBlock::image(png, "image/png"));
    }
    blocks
}

/// The tool definitions live in this block; the handlers call the harness's methods.
#[rmcp::tool_router]
impl GameTools {
    /// One method call (named `brp` from before ADR 0020); maps its error into an MCP tool
    /// error.
    async fn brp(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, rmcp::ErrorData> {
        self.client
            .call(method, params)
            .await
            .map_err(|err| rmcp::ErrorData::internal_error(err, None))
    }

    /// `wait_until`'s poll for a `game_state` / `ui_tree` condition: `{met, attempts,
    /// elapsed_ms, last}` (and the paused note when it ends unmet).
    async fn poll_until(
        &self,
        source_method: &str,
        condition: &WaitCondition,
        interval_ms: u64,
        timeout_ms: u64,
    ) -> Result<Value, ErrorData> {
        let interval = std::time::Duration::from_millis(interval_ms.clamp(50, 2000));
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(timeout_ms.clamp(100, 60_000));
        let mut attempts = 0u32;
        let started = std::time::Instant::now();
        loop {
            attempts += 1;
            let fetch_params = match &condition {
                WaitCondition::UiText(needle) => {
                    json!({"text_contains": needle, "peek": true})
                }
                _ => json!({}),
            };
            let payload = self.brp(&self.method(source_method), fetch_params).await?;
            let met = wait_met(condition, &payload);
            if met || std::time::Instant::now() >= deadline {
                let mut response = json!({
                    "met": met,
                    "attempts": attempts,
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                    "last": payload,
                });
                if !met {
                    self.note_paused(&mut response).await;
                }
                return Ok(response);
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Wheels `node`'s scroll area until it is in view (not `scrolled_out`, not `clipped`)
    /// and answers it as the UI now shows it, with the wheel lines it took. Real input: the
    /// pointer goes over the area and the wheel turns, so a recording replays it. A turn that
    /// overshoots (the row went from below to above) switches to 24 px turns.
    async fn scroll_into_view(&self, mut node: Value) -> Result<(Value, [f64; 4], u32), ErrorData> {
        const MAX_TURNS: u32 = 80;
        let rect_of = |node: &Value| -> Option<[f64; 4]> {
            let rect: Vec<f64> = node
                .get("rect")?
                .as_array()?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<_>>()?;
            rect.try_into().ok()
        };
        let entity = node
            .get("entity")
            .and_then(Value::as_u64)
            .ok_or_else(|| ErrorData::internal_error("the node has no entity id", None))?;
        let mut turns = 0u32;
        let mut fine = false;
        let mut last_direction = 0.0f64;
        let mut stuck = 0u32;
        loop {
            let rect = rect_of(&node)
                .ok_or_else(|| ErrorData::internal_error("the node has no rect", None))?;
            let side = node.get("scrolled_out").and_then(Value::as_str);
            let clipped = node.get("clipped") == Some(&json!(true));
            let area = node.get("scroll_area").and_then(rect_of);
            if side.is_none() && (!clipped || area.is_none()) {
                return Ok((node, rect, turns));
            }
            let Some(area) = area else {
                return Err(ErrorData::internal_error(
                    format!(
                        "not clicked: the node is scrolled out ({side:?}) and no scroll area holds it"
                    ),
                    None,
                ));
            };
            // Wheel up (+1) when the node is above, or cut at the area's top; down otherwise.
            let [ax, ay, aw, ah] = area;
            let [_, ny, _, nh] = rect;
            let (dx, dy) = match side {
                Some("above") => (0.0, 1.0),
                Some("below") => (0.0, -1.0),
                Some("left") => (1.0, 0.0),
                Some("right") => (-1.0, 0.0),
                _ if ny <= ay + 0.5 => (0.0, 1.0),
                _ if ny + nh >= ay + ah - 0.5 => (0.0, -1.0),
                // Cut at a side: horizontal.
                _ if rect[0] <= ax + 0.5 => (1.0, 0.0),
                _ => (-1.0, 0.0),
            };
            let direction = dx + dy * 2.0;
            if last_direction != 0.0 && direction == -last_direction {
                fine = true;
            }
            last_direction = direction;
            if turns >= MAX_TURNS || stuck >= 3 {
                if side.is_none() {
                    // As far as it scrolls: cut, but on screen.
                    return Ok((node, rect, turns));
                }
                return Err(ErrorData::internal_error(
                    format!(
                        "not clicked: {turns} wheel turns over the scroll area at {area:?} didn't \
                         bring the node into view (still {}). Node: {node}",
                        side.unwrap_or("cut")
                    ),
                    None,
                ));
            }
            let center = json!({"input": "move_to", "x": ax + aw / 2.0, "y": ay + ah / 2.0});
            self.brp(&self.method("mouse"), center).await?;
            let wheel = if fine {
                json!({"input": "wheel", "x": dx * 24.0, "y": dy * 24.0, "unit": "Pixel"})
            } else {
                json!({"input": "wheel", "x": dx, "y": dy, "unit": "Line"})
            };
            self.brp(&self.method("mouse"), wheel).await?;
            turns += 1;
            let since = self.frame().await?;
            self.wait_frames(since, 2).await?;
            let dump = self
                .brp(
                    &self.method("ui"),
                    json!({"peek": true, "include_hidden": true}),
                )
                .await?;
            let (found, _) = find_click_node(&dump, &ClickSelector::Entity(entity))?;
            let found = found.clone();
            stuck = if rect_of(&found) == Some(rect) {
                stuck + 1
            } else {
                0
            };
            node = found;
        }
    }

    /// Empties the focused text field with key presses (review_0004 D08): Ctrl+A and
    /// Backspace, then — when the UI still shows a value — Ctrl+End and one Backspace per
    /// character. Answers `true` when the field reads empty after, `"unverified"` when no
    /// focused row with a value is in the UI dump (a game's own field).
    async fn clear_focused_field(&self) -> Result<Value, ErrorData> {
        self.chord("ControlLeft", "KeyA").await?;
        self.brp(&self.method("type"), json!({"text": "\u{8}"}))
            .await?;
        let since = self.frame().await?;
        self.wait_frames(since, 2).await?;
        let Some(left) = self.focused_value().await? else {
            return Ok(json!("unverified"));
        };
        let count = left.chars().count();
        if count == 0 {
            return Ok(json!(true));
        }
        if count > crate::brp::MAX_TYPE_CHARS {
            return Err(ErrorData::internal_error(
                format!(
                    "the field holds {count} characters; clearing it needs at most {}",
                    crate::brp::MAX_TYPE_CHARS
                ),
                None,
            ));
        }
        self.chord("ControlLeft", "End").await?;
        self.brp(&self.method("type"), json!({"text": "\u{8}".repeat(count)}))
            .await?;
        let since = self.frame().await?;
        self.wait_frames(since, 2).await?;
        match self.focused_value().await? {
            Some(rest) if !rest.is_empty() => Err(ErrorData::internal_error(
                format!("couldn't clear the focused field: it still reads {rest:?}"),
                None,
            )),
            _ => Ok(json!(true)),
        }
    }

    /// Holds `modifier`, taps `key`, lets go of `modifier`, a frame apart each, so the game
    /// sees the modifier down when the key goes down.
    async fn chord(&self, modifier: &str, key: &str) -> Result<(), ErrorData> {
        self.brp(
            &self.method("keyboard"),
            json!({"key": modifier, "pressed": true}),
        )
        .await?;
        let since = self.frame().await?;
        self.wait_frames(since, 1).await?;
        let tapped = self
            .brp(
                &self.method("keyboard"),
                json!({"key": key, "tap": true, "hold_frames": 1}),
            )
            .await;
        self.after_tap(tapped.as_ref().unwrap_or(&Value::Null))
            .await?;
        self.brp(
            &self.method("keyboard"),
            json!({"key": modifier, "pressed": false}),
        )
        .await?;
        let since = self.frame().await?;
        self.wait_frames(since, 1).await?;
        tapped.map(|_| ())
    }

    /// The focused UI row's `value` as text, if the UI dump has a focused row with one.
    async fn focused_value(&self) -> Result<Option<String>, ErrorData> {
        let dump = self.brp(&self.method("ui"), json!({"peek": true})).await?;
        Ok(dump
            .get("nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|row| row.get("focused") == Some(&json!(true)))
            .and_then(|row| row.get("value"))
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    /// After a device call: a tap answers once its release has run, so the next read sees the
    /// key or button up again.
    async fn after_tap(&self, result: &Value) -> Result<(), ErrorData> {
        let Some(frames) = result
            .get("tap")
            .and_then(|tap| tap.get("hold_frames"))
            .and_then(Value::as_u64)
        else {
            return Ok(());
        };
        let since = self.frame().await?;
        // The release is written `frames` frames after the press and applied the frame after.
        self.wait_frames(since, frames + 2).await
    }

    /// A wait that ended unmet on a paused game says so: nothing that reads game time moves
    /// while it is paused, and `step_frames` always leaves it paused (review_0004 D05).
    async fn note_paused(&self, response: &mut Value) {
        let paused = self
            .brp(&self.method("time"), json!({"action": "status"}))
            .await
            .ok()
            .and_then(|status| status.get("paused").and_then(Value::as_bool))
            .unwrap_or(false);
        if paused {
            response["paused"] = json!(true);
            response["note"] = json!(
                "the game is paused, so nothing that reads game time moved: resume it with \
                 time_control {\"action\":\"resume\"}, or step it (step_frames, or wait_until \
                 source world with max_frames)"
            );
        }
    }

    fn text_result(result: serde_json::Value) -> Result<CallToolResult, ErrorData> {
        Ok(CallToolResult::success(vec![ContentBlock::text(
            // Compact: an agent reads tokens, not indentation (pretty-printing tripled the
            // cost of a ui_tree read — every rect spread over six lines).
            result.to_string(),
        )]))
    }

    /// Starts one capture and polls `screenshot/get` for exactly that capture (by the `path`
    /// the start returned — never the previous capture still on disk) until it is ready.
    /// `unchanged: true` counts as ready. Not ready after [`CAPTURE_POLLS`] polls is an error.
    /// The game takes one capture at a time ([`crate::brp::CAPTURE_IN_PROGRESS`]): while
    /// another session's capture is in flight, the start is retried at the poll interval.
    async fn capture(&self, params: Value) -> Result<Value, ErrorData> {
        let mut attempts = 0;
        let start = loop {
            match self.brp(&self.method("screenshot"), params.clone()).await {
                Err(error)
                    if attempts < CAPTURE_POLLS
                        && error.message.contains(crate::brp::CAPTURE_IN_PROGRESS) =>
                {
                    attempts += 1;
                    tokio::time::sleep(CAPTURE_POLL_INTERVAL).await;
                }
                other => break other?,
            }
        };
        let path = start
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| ErrorData::internal_error("screenshot start returned no path", None))?
            .to_owned();
        let mut poll = json!({"path": path, "client": self.session});
        if params.get("refresh") == Some(&json!(true)) {
            poll["refresh"] = json!(true);
        }
        for _ in 0..CAPTURE_POLLS {
            tokio::time::sleep(CAPTURE_POLL_INTERVAL).await;
            let result = self
                .brp(&self.method("screenshot/get"), poll.clone())
                .await?;
            if result.get("ready").and_then(Value::as_bool) == Some(true) {
                return Ok(result);
            }
        }
        Err(ErrorData::internal_error(
            format!(
                "screenshot {path} not ready after {} ms (is the game rendering?)",
                CAPTURE_POLLS as u128 * CAPTURE_POLL_INTERVAL.as_millis()
            ),
            None,
        ))
    }

    /// The host's `game/state` snapshot (empty unless the app registered a snapshot hook).
    #[rmcp::tool(description = descriptions::GAME_STATE)]
    async fn game_state(&self) -> Result<CallToolResult, ErrorData> {
        let result = self.brp(&self.method("state"), json!({})).await?;
        Self::text_result(result)
    }

    /// Captures a screenshot of the game (PNG) and returns it as image content PLUS the game's
    /// ground-truth state as JSON. The capture is async (one render frame), so this polls
    /// `game/screenshot/get` briefly. Optional `crop` targets a region of interest.
    #[rmcp::tool(description = descriptions::SCREENSHOT)]
    async fn screenshot(
        &self,
        Parameters(ScreenshotParams {
            label,
            crop,
            max_dimension,
            debug_views,
            refresh,
            marks,
            camera,
            view,
        }): Parameters<ScreenshotParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if camera.is_some() && view.is_some() {
            return Err(ErrorData::invalid_params(
                "pass camera or view, not both".to_owned(),
                None,
            ));
        }
        let mut base_params = json!({});
        if let Some(camera) = camera {
            base_params["camera"] = json!(camera);
        }
        if let Some(view) = view {
            base_params["view"] = json!(view);
        }
        if marks == Some(true) {
            base_params["marks"] = json!(true);
        }
        if let Some(label) = label {
            base_params["label"] = json!(label);
        }
        if let Some(crop) = crop {
            if crop.len() != 4 || crop.iter().any(|v| !v.is_finite() || *v < 0.0) {
                return Err(ErrorData::invalid_params(
                    "crop must be [x, y, w, h] — four non-negative pixel numbers".to_owned(),
                    None,
                ));
            }
            base_params["crop"] = json!(crop);
        }
        if let Some(max_dimension) = max_dimension {
            base_params["max_dimension"] = json!(max_dimension.clamp(64, 4096));
        }

        if refresh == Some(true) {
            base_params["refresh"] = json!(true);
        }

        let views: Vec<Option<String>> = match debug_views {
            Some(views) => views
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(Some)
                .collect(),
            None => Vec::new(),
        };
        let views = if views.is_empty() { vec![None] } else { views };

        let mut blocks: Vec<ContentBlock> = Vec::new();
        for view in &views {
            let mut params = base_params.clone();
            if let Some(view) = view {
                params["debug_view"] = json!(view);
            }
            let result = self.capture(params).await?;
            blocks.extend(screenshot_blocks(view.as_deref(), result));
        }
        Ok(CallToolResult::success(blocks))
    }

    /// Lists every camera (`game/cameras`).
    #[rmcp::tool(description = descriptions::CAMERAS)]
    async fn cameras(&self) -> Result<CallToolResult, ErrorData> {
        let result = self.brp(&self.method("cameras"), json!({})).await?;
        Self::text_result(result)
    }

    /// Projects the visible entities through a camera (`game/entities_on_screen`).
    #[rmcp::tool(description = descriptions::ENTITIES_ON_SCREEN)]
    async fn entities_on_screen(
        &self,
        Parameters(EntitiesOnScreenParams { camera }): Parameters<EntitiesOnScreenParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = match camera {
            Some(camera) => json!({"camera": camera}),
            None => json!({}),
        };
        let result = self.brp(&self.method("entities_on_screen"), params).await?;
        Self::text_result(result)
    }

    /// Reports this harness's launch configuration: mode flags and surface ports.
    #[rmcp::tool(description = descriptions::CLIENT_INFO)]
    async fn client_info(&self) -> Result<CallToolResult, ErrorData> {
        let result = self.brp(&self.method("client_info"), json!({})).await?;
        Self::text_result(result)
    }

    /// Serves the agent guides bundled into the harness binary at compile time: the headless
    /// playtesting playbook, the bug-reporting skill, AGENTS.md, and the README. Available with
    /// zero setup — no repo checkout needed; paths mentioned inside the guides refer to the
    /// harness repository.
    #[rmcp::tool(description = descriptions::READ_GUIDE)]
    async fn read_guide(
        &self,
        Parameters(ReadGuideParams { guide, section }): Parameters<ReadGuideParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let text = read_guide_body(guide, section)?;
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }

    /// Checks a plan of tool calls without running any (review_0004 D02/G04): per call, that
    /// the tool exists (else the nearest names), that it is listed this session (else the
    /// `enable_tools` group to list it), that its arguments fit its schema
    /// ([`argument_problems`]), and that its declared precondition holds now (a screenshot
    /// needs rendering; a host's own). Answers in tool names only.
    #[rmcp::tool(description = descriptions::PLAN_CHECK)]
    async fn plan_check(
        &self,
        Parameters(PlanCheckParams { calls }): Parameters<PlanCheckParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let listed = self
            .listed
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let names: Vec<String> = self
            .router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        let no_arguments = serde_json::Map::new();
        let mut results = Vec::with_capacity(calls.len());
        // Index into `results` → the precondition check sent for it.
        let mut preconditions: Vec<(usize, Value)> = Vec::new();
        for call in &calls {
            let (name, arguments, bare) = match call {
                Value::String(name) => (name.clone(), None, true),
                Value::Object(object) => match object.get("tool").and_then(Value::as_str) {
                    Some(name) => (name.to_owned(), object.get("arguments"), false),
                    None => {
                        results.push(json!({
                            "call": call, "ok": false,
                            "problems": ["each call is a tool name or {tool, arguments}"],
                        }));
                        continue;
                    }
                },
                _ => {
                    results.push(json!({
                        "call": call, "ok": false,
                        "problems": ["each call is a tool name or {tool, arguments}"],
                    }));
                    continue;
                }
            };
            let mut entry = json!({"tool": name});
            let Some(tool) = self.router.get(&name) else {
                let known: Vec<&str> = names.iter().map(String::as_str).collect();
                entry["ok"] = json!(false);
                entry["problems"] = json!([match nearest_name(&name, &known) {
                    Some((_, known)) => format!("no tool {name:?} — did you mean `{known}`?"),
                    None => format!("no tool {name:?}"),
                }]);
                results.push(entry);
                continue;
            };
            let mut problems = Vec::new();
            match arguments {
                None if bare => {}
                None => {
                    // An object entry `{"tool": "type_text"}` with no `arguments` is a call
                    // with `{}`: check required arguments against the schema (review_0005 E12).
                    problems.extend(argument_problems(&name, &tool.input_schema, &no_arguments));
                }
                Some(Value::Object(args)) => {
                    problems.extend(argument_problems(&name, &tool.input_schema, args));
                }
                Some(other) => problems.push(format!("arguments must be an object, not {other}")),
            }
            if play::builtin_tools().any(|builtin| builtin == name)
                && !listed.contains(&name)
                && let Some((group, _, _)) = play::TOOL_GROUPS
                    .iter()
                    .find(|(_, _, tools)| tools.contains(&name.as_str()))
            {
                entry["listed"] = json!(false);
                entry["note"] = json!(format!(
                    "not listed yet: enable_tools {{\"groups\": [\"{group}\"]}} lists it (calls work either way)"
                ));
            }
            entry["ok"] = json!(problems.is_empty());
            if !problems.is_empty() {
                entry["problems"] = json!(problems);
            } else {
                let args = match arguments {
                    Some(Value::Object(args)) => Value::Object(args.clone()),
                    _ => Value::Object(no_arguments.clone()),
                };
                preconditions.push((
                    results.len(),
                    json!({"method": self.precondition_method(&name), "params": args}),
                ));
            }
            results.push(entry);
        }
        if !preconditions.is_empty() {
            let checks: Vec<Value> = preconditions
                .iter()
                .map(|(_, check)| check.clone())
                .collect();
            let answer = self
                .brp(&self.method("plan_check"), json!({"calls": checks}))
                .await?;
            let answered = answer["calls"].as_array().cloned().unwrap_or_default();
            for ((index, _), check) in preconditions.iter().zip(answered) {
                // A tool with no method of its own (click_node is several calls) or no declared
                // precondition passes: there's nothing to check before it runs.
                if check["ok"] == json!(false)
                    && let Some(reason) = check["reason"].as_str()
                    && !reason.starts_with("unknown method")
                {
                    results[*index]["ok"] = json!(false);
                    results[*index]["problems"] = json!([format!("can't run now: {reason}")]);
                }
            }
        }
        let all_ok = results.iter().all(|entry| entry["ok"] == json!(true));
        Self::text_result(json!({"all_ok": all_ok, "calls": results}))
    }

    /// Server-side polling with a timeout: one call instead of a sleep/re-poll loop, so
    /// waiting for a state transition costs one tool round trip instead of N.
    #[rmcp::tool(description = descriptions::WAIT_UNTIL)]
    async fn wait_until(
        &self,
        Parameters(WaitUntilParams {
            source,
            entity,
            component,
            resource,
            op,
            max_frames,
            path,
            equals,
            text_contains,
            interval_ms,
            timeout_ms,
        }): Parameters<WaitUntilParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if source == "world" {
            return self
                .wait_until_world(
                    entity.map(|id| id.0),
                    component,
                    resource,
                    path,
                    op,
                    equals,
                    max_frames,
                    interval_ms,
                    timeout_ms,
                )
                .await;
        }
        if max_frames.is_some() || op.is_some() {
            return Err(ErrorData::invalid_params(
                "max_frames and op apply to source world",
                None,
            ));
        }
        let (source_method, condition) =
            plan_wait(&source, path, equals, text_contains.as_deref())?;
        let response = self
            .poll_until(
                source_method,
                &condition,
                interval_ms.unwrap_or(200),
                timeout_ms.unwrap_or(10_000),
            )
            .await?;
        Self::text_result(response)
    }

    /// Compound UI click: dump → match a clickable node → move the mocked pointer to its
    /// center → press → release → return the post-click UI dump. One call replaces the
    /// dump/move/press/release/re-dump sequence.
    #[rmcp::tool(description = descriptions::CLICK_NODE)]
    async fn click_node(
        &self,
        Parameters(ClickNodeParams {
            text_contains,
            entity,
            rect,
            at,
            scroll_into_view,
            drag_to,
            wait_for,
            step_delay_ms,
        }): Parameters<ClickNodeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let selector = ClickSelector::from_params(text_contains, entity.map(|id| id.0), rect)?;
        let fraction = click_fraction(at.as_deref())?;
        let drag = drag_to
            .as_deref()
            .map(|to| click_fraction(Some(to)))
            .transpose()
            .map_err(|error| {
                ErrorData::invalid_params(error.message.replacen("at:", "drag_to:", 1), None)
            })?;
        // Checked before anything is pressed: a bad wait must not leave a click done and the
        // call failed.
        let wait = wait_for.as_ref().map(plan_click_wait).transpose()?;
        let scroll = scroll_into_view == Some(true);
        let step_delay =
            std::time::Duration::from_millis(step_delay_ms.unwrap_or(50).clamp(0, 1000));

        // 1. Fresh full dump. `peek`: the agent never sees this read, so it must not count as
        // seen for the unchanged suppression (see `ui_dump_method`'s doc).
        let dump = self
            .brp(
                &self.method("ui"),
                json!({"peek": true, "include_hidden": scroll}),
            )
            .await?;
        let (node, rect) = find_click_node(&dump, &selector)?;
        let (node, rect, turns) = if scroll {
            self.scroll_into_view(node.clone()).await?
        } else {
            (node.clone(), rect, 0)
        };
        let [x, y] = point_in(rect, fraction);

        // 2. Move to the point. The rect is already in pointer-pixel space (the visible part
        // of the node — a scroll area's clip applied).
        let center = json!({"input": "move_to", "x": x, "y": y});
        self.brp(&self.method("mouse"), center).await?;
        self.wait_step(2, step_delay.max(std::time::Duration::from_millis(50)))
            .await?;

        // Verify the pointer is over the node before pressing: something drawn on top (a
        // modal, an overlapping panel) would take the click, and the tool would report
        // success on a node it never touched.
        let hover = self.brp(&self.method("ui"), json!({"peek": true})).await?;
        if let Err(occluder) = pointer_is_over(&hover, &node) {
            return Err(ErrorData::internal_error(
                format!(
                    "not clicked: the pointer at ({x}, {y}) is over {occluder}, not the target — \
                     the node is covered or not hit-testable. Target: {node}"
                ),
                None,
            ));
        }

        // 3. Press + release through both mechanisms (ButtonInput and bevy_picking), with at
        // least a frame between them so click detectors see press and release as separate events
        // even on slow renderers (review_0005 E08).
        self.brp(
            &self.method("mouse"),
            json!({"input": "button", "button": "Left", "pressed": true}),
        )
        .await?;
        self.wait_step(1, step_delay).await?;
        // A drag moves the held pointer in six steps, a frame or more apart, so bevy_picking
        // sees a drag start and the motion.
        let dragged = match drag {
            Some(to) => {
                let [tx, ty] = point_in(rect, to);
                for step in 1..=6 {
                    let t = f64::from(step) / 6.0;
                    let point =
                        json!({"input": "move_to", "x": x + (tx - x) * t, "y": y + (ty - y) * t});
                    self.brp(&self.method("mouse"), point).await?;
                    self.wait_step(1, step_delay.max(std::time::Duration::from_millis(20)))
                        .await?;
                }
                Some([tx, ty])
            }
            None => None,
        };
        self.brp(
            &self.method("mouse"),
            json!({"input": "button", "button": "Left", "pressed": false}),
        )
        .await?;
        // The release is applied on the next frame and click observers run after it: wait
        // before reading, or the post-click dump can predate the click's effect.
        self.wait_step(2, step_delay.max(std::time::Duration::from_millis(50)))
            .await?;

        // 4. The wait, when asked for, then the UI after it all — the effect read.
        let waited = match wait {
            Some((source_method, condition, timeout_ms)) => Some(
                self.poll_until(source_method, &condition, 100, timeout_ms)
                    .await?,
            ),
            None => None,
        };
        let post = self
            .brp(
                &self.method("ui"),
                json!({"refresh": true, "client": self.session}),
            )
            .await?;
        let mut response = json!({
            "clicked": true,
            "node": node,
            "at": [x, y],
            "post_ui": post,
        });
        if turns > 0 {
            response["scrolled"] = json!({"wheel_turns": turns});
        }
        if let Some(to) = dragged {
            response["dragged_to"] = json!(to);
        }
        if let Some(mut waited) = waited {
            // `last` is the polled payload; for ui_tree it repeats `post_ui`.
            if source_is_ui(wait_for.as_ref()) {
                waited.as_object_mut().map(|object| object.remove("last"));
            }
            response["waited"] = waited;
        }
        Self::text_result(response)
    }

    /// Scripted device-mock input with internal timing: one call instead of a chain of mock
    /// calls with sleeps between them. With `pause_after: true`, runs as an atomic offline
    /// turn: resumes if paused, runs `steps` in wall-clock time, pauses again, and returns
    /// post-turn `state` (and optional `observed` entities).
    #[rmcp::tool(description = descriptions::INPUT_SEQUENCE)]
    async fn input_sequence(
        &self,
        Parameters(InputSequenceParams {
            steps,
            tick_ms,
            pause_after,
            include_state,
            observe,
        }): Parameters<InputSequenceParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let (tick, plan) = plan_sequence(&steps, tick_ms)?;
        let turn = pause_after == Some(true);
        let want_state = include_state.unwrap_or(turn);

        if turn {
            self.brp(&self.method("time"), json!({"action": "resume"}))
                .await?;
        }

        let mut executed = Vec::new();
        let started = std::time::Instant::now();
        for (idx, step) in plan.into_iter().enumerate() {
            match step {
                SequenceStep::Wait(ticks) => {
                    tokio::time::sleep(tick.mul_f64(ticks as f64)).await;
                    executed.push(json!({"step": idx, "waited_ticks": ticks}));
                }
                SequenceStep::Device(device, params) => {
                    if let Err(err) = self.brp(&self.method(&device), params).await {
                        if turn {
                            let _ = self
                                .brp(&self.method("time"), json!({"action": "pause"}))
                                .await;
                        }
                        // A failed step is a tool error the agent reads, with what already ran —
                        // presses from earlier steps are still held.
                        let response = json!({
                            "failed_step": idx,
                            "error": err.message,
                            "steps_executed": executed.len(),
                            "steps": executed,
                            "note": "earlier steps were applied; inputs they pressed are still held — reset or release them",
                        });
                        return Ok(CallToolResult::error(vec![ContentBlock::text(
                            response.to_string(),
                        )]));
                    }
                    executed.push(json!({"step": idx, "device": device}));
                }
            }
        }
        if turn {
            self.brp(&self.method("time"), json!({"action": "pause"}))
                .await?;
        }
        let mut response = json!({
            "steps_executed": executed.len(),
            "elapsed_ms": started.elapsed().as_millis() as u64,
        });
        if turn {
            response["paused"] = json!(true);
        } else {
            response["steps"] = json!(executed);
        }
        if want_state {
            response["state"] = self.brp(&self.method("state"), json!({})).await?;
        }
        if let Some(ObserveEntitiesParams {
            with,
            name_contains,
            values,
            limit,
        }) = observe
        {
            response["observed"] = self
                .brp(
                    &self.method("find"),
                    json!({
                        "with": with,
                        "name_contains": name_contains,
                        "values": values,
                        "limit": limit,
                    }),
                )
                .await?;
        }
        Self::text_result(response)
    }

    /// Declarative verification: the agent writes compact expectations instead of reading a
    /// full state/dump and reasoning over it; the harness returns pass/fail with only the
    /// mismatches (including actuals).
    #[rmcp::tool(description = descriptions::GAME_ASSERT)]
    async fn game_assert(
        &self,
        Parameters(AssertParams { expectations }): Parameters<AssertParams>,
    ) -> Result<CallToolResult, ErrorData> {
        // Validate every source before fetching anything: the fetch maps a source onto a BRP
        // method, so an unchecked source would call arbitrary `{prefix}/*` methods (a capture,
        // an input mock) from what should be a read.
        let sources = assert_sources(&expectations)?;
        let mut payloads = serde_json::Map::new();
        for source in &sources {
            let ui = matches!(*source, "game_ui" | "ui_tree");
            let fetch_params = if ui { json!({"peek": true}) } else { json!({}) };
            payloads.insert(
                (*source).to_owned(),
                self.brp(&self.method(if ui { "ui" } else { "state" }), fetch_params)
                    .await?,
            );
        }

        let (passed_count, failures) = evaluate_expectations(&expectations, &payloads);
        let response = json!({
            "passed": failures.is_empty(),
            "passed_count": passed_count,
            "failed_count": failures.len(),
            "failures": failures,
            "payloads": payloads,
        });
        Self::text_result(response)
    }

    /// Dumps the UI tree: labeled rects + text for every visible UI node, in screenshot pixel
    /// space, so clicks can target coordinates read off this dump instead of guessed from
    /// pixels.
    #[rmcp::tool(description = descriptions::UI_TREE)]
    async fn ui_tree(
        &self,
        Parameters(UiTreeParams {
            clickable_only,
            text_contains,
            refresh,
            include_hidden,
        }): Parameters<UiTreeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut params = json!({});
        if clickable_only == Some(true) {
            params["clickable_only"] = json!(true);
        }
        if let Some(text) = text_contains
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params["text_contains"] = json!(text);
        }
        if refresh == Some(true) {
            params["refresh"] = json!(true);
        }
        if include_hidden == Some(true) {
            params["include_hidden"] = json!(true);
        }
        params["client"] = json!(self.session);
        let result = self.brp(&self.method("ui"), params).await?;
        Self::text_result(result)
    }

    /// Mocks real gamepad button/stick state (not an action-level mock — see the tool
    /// description). Held until explicitly released/reset.
    #[rmcp::tool(description = descriptions::GAMEPAD_INPUT)]
    async fn gamepad_input(
        &self,
        Parameters(GamepadInputParams {
            input,
            button,
            pressed,
            tap,
            hold_frames,
            axis,
            value,
        }): Parameters<GamepadInputParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if input != "button" && (tap.is_some() || hold_frames.is_some()) {
            return Err(ErrorData::invalid_params(
                "tap and hold_frames apply to input \"button\"",
                None,
            ));
        }
        let params = match input.as_str() {
            "button" => {
                let button = button.ok_or_else(|| {
                    ErrorData::invalid_params("missing button for input=\"button\"", None)
                })?;
                with_tap(
                    json!({"input": "button", "button": button, "pressed": pressed}),
                    tap,
                    hold_frames,
                )
            }
            "axis" => {
                let axis = axis.ok_or_else(|| {
                    ErrorData::invalid_params("missing axis for input=\"axis\"", None)
                })?;
                let value = value.ok_or_else(|| {
                    ErrorData::invalid_params("missing value for input=\"axis\"", None)
                })?;
                json!({"input": "axis", "axis": axis, "value": value})
            }
            "reset" => json!({"input": "reset"}),
            other => {
                return Err(ErrorData::invalid_params(
                    format!("unknown input {other:?} (expected button|axis|reset)"),
                    None,
                ));
            }
        };
        let result = self.brp(&self.method("gamepad"), params).await?;
        self.after_tap(&result).await?;
        Self::text_result(result)
    }

    /// Mocks real keyboard key state (`ButtonInput<KeyCode>`). Held until explicitly
    /// released/reset.
    #[rmcp::tool(description = descriptions::KEYBOARD_INPUT)]
    async fn keyboard_input(
        &self,
        Parameters(KeyboardInputParams {
            reset,
            key,
            pressed,
            tap,
            hold_frames,
        }): Parameters<KeyboardInputParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = if reset == Some(true) {
            if tap.is_some() || hold_frames.is_some() {
                return Err(ErrorData::invalid_params(
                    "tap and hold_frames do not apply to reset: true",
                    None,
                ));
            }
            json!({"reset": true})
        } else {
            let key = key.ok_or_else(|| {
                ErrorData::invalid_params("missing key (or pass reset: true)", None)
            })?;
            with_tap(json!({"key": key, "pressed": pressed}), tap, hold_frames)
        };
        let result = self.brp(&self.method("keyboard"), params).await?;
        self.after_tap(&result).await?;
        Self::text_result(result)
    }

    /// Mocks real mouse button/motion/wheel state plus cursor position, driving both raw input
    /// resources and `bevy_picking`'s real event pipeline so UI clicks/hover work too.
    #[rmcp::tool(description = descriptions::MOUSE_INPUT)]
    async fn mouse_input(
        &self,
        Parameters(MouseInputParams {
            input,
            button,
            pressed,
            tap,
            hold_frames,
            x,
            y,
            dx,
            dy,
            unit,
        }): Parameters<MouseInputParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if input != "button" && (tap.is_some() || hold_frames.is_some()) {
            return Err(ErrorData::invalid_params(
                "tap and hold_frames apply to input \"button\"",
                None,
            ));
        }
        let params = match input.as_str() {
            "button" => {
                let button = button.ok_or_else(|| {
                    ErrorData::invalid_params("missing button for input=\"button\"", None)
                })?;
                with_tap(
                    json!({"input": "button", "button": button, "pressed": pressed}),
                    tap,
                    hold_frames,
                )
            }
            "motion" => {
                json!({
                    "input": "motion",
                    "dx": dx.or(x).unwrap_or(0.0),
                    "dy": dy.or(y).unwrap_or(0.0),
                })
            }
            "move_to" => {
                let x = x.ok_or_else(|| {
                    ErrorData::invalid_params("missing x for input=\"move_to\"", None)
                })?;
                let y = y.ok_or_else(|| {
                    ErrorData::invalid_params("missing y for input=\"move_to\"", None)
                })?;
                json!({"input": "move_to", "x": x, "y": y})
            }
            "wheel" => {
                json!({
                    "input": "wheel",
                    "x": x.unwrap_or(0.0),
                    "y": y.unwrap_or(0.0),
                    "unit": unit.unwrap_or_else(|| "Line".to_string()),
                })
            }
            "reset" => json!({"input": "reset"}),
            other => {
                return Err(ErrorData::invalid_params(
                    format!("unknown input {other:?} (expected button|motion|move_to|wheel|reset)"),
                    None,
                ));
            }
        };
        let result = self.brp(&self.method("mouse"), params).await?;
        self.after_tap(&result).await?;
        Self::text_result(result)
    }

    /// Types a string as key presses (Shift for capitals and symbols).
    #[rmcp::tool(description = descriptions::TYPE_TEXT)]
    async fn type_text(
        &self,
        Parameters(TypeTextParams { text, clear }): Parameters<TypeTextParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let cleared = if clear == Some(true) {
            Some(self.clear_focused_field().await?)
        } else {
            None
        };
        let mut result = if text.is_empty() && cleared.is_some() {
            json!({"typed": 0})
        } else {
            self.brp(&self.method("type"), json!({"text": text}))
                .await?
        };
        if let Some(cleared) = cleared {
            result["cleared"] = cleared;
        }
        Self::text_result(result)
    }

    /// Entities by name / components, through the app's type registry.
    #[rmcp::tool(description = descriptions::FIND_ENTITIES)]
    async fn find_entities(
        &self,
        Parameters(FindEntitiesParams {
            name_contains,
            with,
            components,
            values,
            limit,
        }): Parameters<FindEntitiesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = json!({
            "name_contains": name_contains,
            "with": with,
            "components": components,
            "values": values,
            "limit": limit,
        });
        let result = self.brp(&self.method("find"), params).await?;
        Self::text_result(result)
    }

    /// An entity's components or a resource's value, by short names.
    #[rmcp::tool(description = descriptions::INSPECT)]
    async fn inspect(
        &self,
        Parameters(InspectParams {
            entity,
            components,
            resource,
            path,
        }): Parameters<InspectParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params =
            json!({"entity": entity, "components": components, "resource": resource, "path": path});
        let result = self.brp(&self.method("inspect"), params).await?;
        Self::text_result(result)
    }

    /// Pause / resume / speed / status of the game clock.
    #[rmcp::tool(description = descriptions::TIME_CONTROL)]
    async fn time_control(
        &self,
        Parameters(TimeControlParams { action, speed }): Parameters<TimeControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if !matches!(action.as_str(), "status" | "pause" | "resume" | "speed") {
            return Err(ErrorData::invalid_params(
                format!(
                    "unknown action {action:?} (status | pause | resume | speed; step_frames steps)"
                ),
                None,
            ));
        }
        let result = self
            .brp(
                &self.method("time"),
                json!({"action": action, "speed": speed}),
            )
            .await?;
        Self::text_result(result)
    }

    /// Advances a paused game exactly N frames, then reports the state (and a screenshot).
    #[rmcp::tool(description = descriptions::STEP_FRAMES)]
    async fn step_frames(
        &self,
        Parameters(StepFramesParams {
            frames,
            hold_keys,
            frame_ms,
            screenshot,
            max_dimension,
            inputs,
            record,
            until,
        }): Parameters<StepFramesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let frames = frames.unwrap_or(1);
        let params = json!({
            "action": "step", "frames": frames, "hold_keys": hold_keys, "frame_ms": frame_ms,
            "inputs": inputs, "record": record, "until": until,
        });
        self.brp(&self.method("time"), params).await?;
        // Frames run at the app's real frame rate (~60 fps), whatever `frame_ms` the game
        // clock advances by — `finish_step` budgets for that.
        let (report, time) = self.finish_step(frames).await?;
        let state = self.brp(&self.method("state"), json!({})).await?;
        let mut answer = json!({"stepped": report.get("frames_run"), "time": time, "state": state});
        for key in ["stopped_by", "recorded", "errors"] {
            if let Some(value) = report.get(key) {
                answer[key] = value.clone();
            }
        }
        if screenshot != Some(true) {
            return Self::text_result(answer);
        }
        let mut capture_params = json!({"refresh": true});
        if let Some(max_dimension) = max_dimension {
            capture_params["max_dimension"] = json!(max_dimension);
        }
        let captured = self.capture(capture_params).await?;
        let mut blocks = vec![ContentBlock::text(answer.to_string())];
        blocks.extend(screenshot_blocks(None, captured));
        Ok(CallToolResult::success(blocks))
    }
}

// `router = self.router`: the per-instance router includes the host's `extra_tools` (dynamic
// routes added in `GameTools::new`), so `tools/list` and `tools/call` serve them alongside the
// compile-time built-ins.
//
// `tools/list` and `get_tool` read `listed_router()` (this session's listed groups); calls go
// through the full `self.router`, so an unlisted tool still answers when called by name.
#[rmcp::tool_handler(router = self.listed_router())]
impl rmcp::ServerHandler for GameTools {
    /// Rejects arguments the tool doesn't declare ([`unknown_arguments`]). Routes the call,
    /// then turns every failure of a tool that exists into an `isError: true` result carrying
    /// the message: its execution failures (the app answered with an error, a capture timed
    /// out, no node matched) and the caller's mistakes (an unknown or misspelt argument, a
    /// wrong value). As a JSON-RPC error, some clients never show the model why its call
    /// failed, so it can't correct itself (MCP: tool errors belong in the result; ADR 0024,
    /// review_0004 D10). Only an unknown tool stays a protocol error.
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        let started = std::time::Instant::now();
        let (client, version) = context
            .peer
            .peer_info()
            .map(|info| {
                (
                    info.client_info.name.clone(),
                    info.client_info.version.clone(),
                )
            })
            .unwrap_or_default();
        let tool = request.name.to_string();
        let seq = self
            .journal
            .as_ref()
            .map_or(0, crate::run::CallJournal::next_seq);
        let whole_arguments = Value::Object(request.arguments.clone().unwrap_or_default());
        let arguments = recorded_arguments(request.arguments.as_ref());
        let answer = if self.require_identity && tool != "identify" && self.identity().is_none() {
            Ok(
                CallToolResult::error(vec![ContentBlock::text(descriptions::IDENTIFY_FIRST)])
                    .into(),
            )
        } else {
            self.answer_call(request, context).await
        };
        let ok = matches!(&answer, Ok(response) if !response_is_error(response));
        let identity = self.identity();
        let ms = started.elapsed().as_millis() as u64;
        if let Some(journal) = &self.journal {
            let result = match &answer {
                Ok(rmcp::model::CallToolResponse::Complete(result)) => {
                    serde_json::to_value(result).unwrap_or_default()
                }
                Ok(_) => json!({"result_type": "not complete"}),
                Err(error) => json!({"error": {"code": error.code.0, "message": error.message}}),
            };
            journal.record(
                &crate::run::JournalEntry {
                    seq,
                    session: &self.session,
                    client: &client,
                    version: &version,
                    identity: identity.as_ref(),
                    tool: &tool,
                    arguments: &whole_arguments,
                    ok,
                    ms,
                },
                result,
            );
        }
        self.calls.push(crate::dispatch::McpCallMade {
            seq,
            session: self.session.clone(),
            client,
            version,
            model: identity.as_ref().map(|identity| identity.model.clone()),
            harness: identity.as_ref().map(|identity| identity.harness.clone()),
            label: identity.and_then(|identity| identity.label),
            tool,
            arguments,
            ok,
            ms,
        });
        answer
    }

    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = rmcp::model::ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .build();
        info.instructions = Some(descriptions::INSTRUCTIONS.into());
        // rmcp's default names rmcp itself (review_0004 D12); client_info names the game.
        let mut server = rmcp::model::Implementation::from_build_env();
        server.name = "bevy_mcp_harness".to_owned();
        server.version = crate::HARNESS_VERSION.to_owned();
        info.server_info = server;
        info
    }
}

/// The longest arguments a call's record keeps whole: an annotate SVG can be most of a
/// megabyte. Longer ones are recorded by their size.
const RECORDED_ARGUMENTS: usize = 16 * 1024;

fn recorded_arguments(arguments: Option<&serde_json::Map<String, Value>>) -> Value {
    let Some(arguments) = arguments else {
        return json!({});
    };
    let value = Value::Object(arguments.clone());
    let bytes = serde_json::to_string(&value).map_or(0, |text| text.len());
    if bytes > RECORDED_ARGUMENTS {
        json!({"not_kept": format!("{bytes} bytes of arguments")})
    } else {
        value
    }
}

/// A tool's answer that is an `isError` result.
fn response_is_error(response: &rmcp::model::CallToolResponse) -> bool {
    matches!(
        response,
        rmcp::model::CallToolResponse::Complete(result) if result.is_error == Some(true)
    )
}

impl GameTools {
    /// Who this session said it is, once it did.
    pub(super) fn identity(&self) -> Option<play::Identity> {
        self.identity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// `call_tool` past its record keeping: see there.
    async fn answer_call(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        // Borrowed, not cloned: an annotate SVG can be most of a megabyte.
        let no_arguments = serde_json::Map::new();
        let Some(tool) = self.router.get(&request.name) else {
            let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
            return self.router.call(call).await;
        };
        if let Some(message) = unknown_arguments(
            &request.name,
            &tool.input_schema,
            request.arguments.as_ref().unwrap_or(&no_arguments),
        ) {
            return Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into());
        }
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        match self.router.call(call).await {
            Err(error)
                if error.code == rmcp::model::ErrorCode::INTERNAL_ERROR
                    || error.code == rmcp::model::ErrorCode::INVALID_PARAMS =>
            {
                Ok(
                    CallToolResult::error(vec![ContentBlock::text(error.message.to_string())])
                        .into(),
                )
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A taken port moves to the next ones, never onto bevy_remote's render port; exact
    /// tries only the configured one.
    #[test]
    fn a_taken_port_moves_to_the_next_ones() {
        assert_eq!(
            super::candidate_ports(15710, false),
            (15710..15726).collect::<Vec<_>>()
        );
        assert_eq!(super::candidate_ports(15710, true), [15710]);
        let near = super::candidate_ports(15700, false);
        assert!(!near.contains(&15703) && near.contains(&15704), "{near:?}");
        assert_eq!(
            super::candidate_ports(15703, true),
            [15703],
            "asked for: kept"
        );
        assert_eq!(super::candidate_ports(u16::MAX, false), [u16::MAX]);
    }

    /// A game whose port another process holds listens on the next free one, and the config
    /// (which names the run folder and the token file) says so; exact gives the bind up.
    #[test]
    fn reserving_skips_a_held_port() {
        // Two free neighbours: hold the first, the second is where the game goes.
        let (held, port) = (0..64)
            .find_map(|_| {
                let held = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
                let port = held.local_addr().ok()?.port();
                std::net::TcpListener::bind(("127.0.0.1", port.checked_add(1)?)).ok()?;
                Some((held, port))
            })
            .expect("two free neighbouring ports");
        let mut config = crate::McpHarnessConfig {
            mcp_port: port,
            ..Default::default()
        };
        let listener = match super::reserve_port(&mut config) {
            super::PortReservation::Bound(listener) => listener,
            _ => panic!("expected the next port to be bound"),
        };
        assert!(
            config.mcp_port > port && config.mcp_port <= port.saturating_add(15),
            "expected a port after {port}, got {}",
            config.mcp_port
        );
        assert_eq!(listener.local_addr().unwrap().port(), config.mcp_port);
        let mut exact = crate::McpHarnessConfig {
            mcp_port: port,
            mcp_port_exact: true,
            ..Default::default()
        };
        assert!(matches!(
            super::reserve_port(&mut exact),
            super::PortReservation::Unavailable
        ));
        assert_eq!(exact.mcp_port, port, "exact never moves");
        drop(held);
    }

    #[test]
    fn values_equal_is_lenient_on_number_shape_but_exact_on_integers() {
        assert!(values_equal(&json!(100), &json!(100.0)));
        assert!(values_equal(&json!("InGame"), &json!("InGame")));
        assert!(!values_equal(&json!(1), &json!("1")));
        // Two distinct entity ids above 2^53 collapse to the same f64.
        let (a, b) = (
            json!(9_007_199_254_740_993u64),
            json!(9_007_199_254_740_992u64),
        );
        assert!(!values_equal(&a, &b));
    }

    #[test]
    fn json_path_walks_objects_and_arrays_and_empty_is_the_root() {
        let payload = json!({"a": {"b": [10, {"c": true}]}});
        assert_eq!(json_path(&payload, "a.b.0"), Some(&json!(10)));
        assert_eq!(json_path(&payload, "a.b.1.c"), Some(&json!(true)));
        assert_eq!(json_path(&payload, "a.x"), None);
        assert_eq!(json_path(&payload, ""), Some(&payload));
    }

    #[test]
    fn screenshot_blocks_carry_the_metadata_and_flag_unchanged() {
        let served =
            json!({"ready": true, "path": "/p.png", "state": {"hp": 3}, "png_base64": "AAAA"});
        let blocks = screenshot_blocks(None, served);
        assert_eq!(blocks.len(), 2, "text + image");
        let text = blocks[0].as_text().expect("text block").text.clone();
        let meta: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(meta["state"], json!({"hp": 3}));
        assert!(meta.get("png_base64").is_none() && meta.get("ready").is_none());
        assert!(meta.get("note").is_none(), "a served image needs no note");

        let unchanged = json!({"ready": true, "unchanged": true, "path": "/p.png", "state": {}});
        let blocks = screenshot_blocks(Some("depth"), unchanged);
        assert_eq!(
            blocks.len(),
            1,
            "no image when unchanged — but never an empty result"
        );
        let meta: Value = serde_json::from_str(&blocks[0].as_text().unwrap().text).unwrap();
        assert_eq!(meta["unchanged"], json!(true));
        assert_eq!(meta["debug_view"], json!("depth"));
        assert!(
            meta["note"].as_str().is_some_and(|n| n.contains("omitted")),
            "{meta}"
        );
    }

    /// Entity arguments take the logs' `612v0` form as well as the u64 the tools report,
    /// and reach the game as the u64.
    #[test]
    fn entity_arguments_take_the_logs_form() {
        let parse =
            |value: Value| serde_json::from_value::<InspectParams>(json!({"entity": value}));
        let bits = |value: Value| parse(value).unwrap().entity.unwrap().0;
        assert_eq!(bits(json!(4294966683_u64)), 4294966683);
        assert_eq!(bits(json!("4294966683")), 4294966683);
        assert_eq!(bits(json!("612v0")), 4294966683);
        // Generation 1: the playtest guide's example.
        assert_eq!(bits(json!(" 1224v1 ")), 8589933367);
        // A bare decimal string stays the bits, as before: "612" is index 4294966683.
        assert_eq!(bits(json!("612")), 612);
        for bad in [
            json!("612v"),
            json!("v0"),
            json!("4294967295v0"),
            json!("x"),
        ] {
            let error = parse(bad.clone()).err().unwrap().to_string();
            assert!(error.contains("612v0"), "{bad}: {error}");
        }
        let forwarded = json!({"entity": parse(json!("612v0")).unwrap().entity});
        assert_eq!(forwarded, json!({"entity": 4294966683_u64}));
        // The schema lets plan_check pass the string form.
        let schema = compact_schema(
            serde_json::to_value(schemars::schema_for!(InspectParams))
                .unwrap()
                .as_object()
                .unwrap(),
        );
        let args = json!({"entity": "612v0"});
        assert!(argument_problems("inspect", &schema, args.as_object().unwrap()).is_empty());
    }

    #[test]
    fn argument_problems_name_every_mismatch() {
        let schema = compact_schema(
            serde_json::to_value(schemars::schema_for!(ClickNodeParams))
                .unwrap()
                .as_object()
                .unwrap(),
        );
        let args = |value: Value| value.as_object().unwrap().clone();
        assert!(
            argument_problems(
                "click_node",
                &schema,
                &args(json!({"text_contains": "Play", "at": [0.2, 0.5]}))
            )
            .is_empty()
        );
        let problems = argument_problems(
            "click_node",
            &schema,
            &args(json!({"text": "Play", "entity": true, "at": [0.2, "x"], "scroll_into_view": 1})),
        );
        let all = problems.join(" | ");
        for expected in [
            "unknown argument `text`",
            "did you mean `text_contains`",
            "`entity` is boolean, expected integer or string",
            "`at` [1] is string, expected number",
            "`scroll_into_view` is integer, expected boolean",
        ] {
            assert!(all.contains(expected), "{expected}: {all}");
        }
        // A required argument.
        let schema = compact_schema(
            serde_json::to_value(schemars::schema_for!(TypeTextParams))
                .unwrap()
                .as_object()
                .unwrap(),
        );
        assert_eq!(
            argument_problems("type_text", &schema, &args(json!({"clear": true}))),
            ["type_text: missing required argument `text`"]
        );
    }

    #[test]
    fn click_points_stay_inside_the_rect() {
        assert_eq!(click_fraction(None).unwrap(), [0.5, 0.5]);
        assert_eq!(click_fraction(Some(&[0.8, 0.5])).unwrap(), [0.8, 0.5]);
        for bad in [&[1.2, 0.5][..], &[0.5], &[-0.1, 0.0], &[0.1, 0.2, 0.3]] {
            assert!(click_fraction(Some(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(
            point_in([100.0, 50.0, 200.0, 20.0], [0.5, 0.5]),
            [200.0, 60.0]
        );
        assert_eq!(
            point_in([100.0, 50.0, 200.0, 20.0], [0.8, 0.5]),
            [260.0, 60.0]
        );
        // The edges are kept half a pixel inside, so the click lands on the node.
        assert_eq!(
            point_in([100.0, 50.0, 200.0, 20.0], [0.0, 1.0]),
            [100.5, 69.5]
        );
        assert_eq!(point_in([100.0, 50.0, 1.0, 1.0], [1.0, 0.0]), [100.5, 50.5]);
    }

    #[test]
    fn drag_targets_are_fractions_too() {
        // `drag_to` goes through `click_fraction`; its error names the argument.
        let error = super::click_fraction(Some(&[1.5, 0.5]))
            .map_err(|error| error.message.replacen("at:", "drag_to:", 1))
            .unwrap_err();
        assert!(error.starts_with("drag_to:"), "{error}");
        let [x, y] = super::point_in([100.0, 50.0, 200.0, 20.0], [0.8, 0.5]);
        assert_eq!([x, y], [260.0, 60.0]);
    }

    #[test]
    fn click_waits_are_checked_before_the_click() {
        let (method, _, timeout) =
            plan_click_wait(&json!({"source": "game_state", "path": "screen", "equals": "Play"}))
                .unwrap();
        assert_eq!((method, timeout), ("state", 5000));
        let (method, _, timeout) = plan_click_wait(
            &json!({"source": "ui_tree", "text_contains": "Paused", "timeout_ms": 800}),
        )
        .unwrap();
        assert_eq!((method, timeout), ("ui", 800));
        for (bad, says) in [
            (json!("InGame"), "object"),
            (json!({"path": "screen", "equals": 1}), "missing source"),
            (
                json!({"source": "world", "path": "x", "equals": 1}),
                "wait_for",
            ),
            (
                json!({"source": "game_state", "text_contains": "x"}),
                "ui_tree",
            ),
            (
                json!({"source": "ui_tree", "text_contains": "x", "interval_ms": 5}),
                "unknown field `interval_ms`",
            ),
            (
                json!({"source": "ui_tree", "text_contains": "x", "timeout_ms": "1s"}),
                "timeout_ms",
            ),
        ] {
            let error = plan_click_wait(&bad)
                .err()
                .unwrap_or_else(|| panic!("{bad} passed"));
            assert!(error.message.contains(says), "{bad}: {}", error.message);
        }
    }

    /// review_0005 E03 / H01: `plan_check` maps built-in tools to their actual `game/*`
    /// methods and respects `HarnessTool::with_method` for custom host tools whose tool name
    /// differs from their registered method name.
    #[test]
    fn precondition_method_maps_builtins_and_custom_with_method() {
        use std::sync::Arc;
        let run_dir = crate::brp::tests::test_run_dir();
        let mut app = crate::brp::tests::no_render_app_with(|config| {
            config.run_dir = Some(run_dir.clone());
            config.extra_tools = vec![
                HarnessTool::new(
                    "inject_input",
                    "Custom game input tool",
                    |_client, _args: serde_json::Value| async { Ok(json!({})) },
                )
                .with_method("game/input"),
            ];
        });
        crate::register_game_method_with_precondition(
            &mut app,
            "game/input",
            Some(Arc::new(|_world, _params| {
                Err("no local player connected".to_owned())
            })),
            |_params: bevy::prelude::In<Option<Value>>, _world: &mut bevy::prelude::World| {
                Ok(json!({}))
            },
        );
        let factory = crate::tools_factory(
            &app,
            &app.world().resource::<crate::McpHarnessConfig>().clone(),
        );
        let tools = GameTools::new(&factory);
        assert_eq!(tools.precondition_method("game_state"), "game/state");
        assert_eq!(tools.precondition_method("ui_tree"), "game/ui");
        assert_eq!(tools.precondition_method("keyboard_input"), "game/keyboard");
        assert_eq!(tools.precondition_method("inject_input"), "game/input");
        // End-to-end: call `plan_check` on `inject_input` while pumping the app on a worker.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let answer = runtime.block_on(async {
                tools
                    .plan_check(Parameters(PlanCheckParams {
                        calls: vec![
                            json!("inject_input"),
                            json!({"tool": "inject_input", "arguments": {}}),
                            json!({"tool": "type_text"}),
                            json!("type_text"),
                        ],
                    }))
                    .await
                    .unwrap()
            });
            let _ = done_tx.send(answer);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let result = loop {
            app.update();
            if let Ok(answer) = done_rx.try_recv() {
                break answer;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "plan_check timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        handle.join().unwrap();
        let text = match &result.content[0] {
            rmcp::model::ContentBlock::Text(t) => &t.text,
            other => panic!("expected text: {other:?}"),
        };
        let plan: Value = serde_json::from_str(text).unwrap();
        assert_eq!(plan["all_ok"], json!(false), "{plan}");
        assert_eq!(plan["calls"][0]["ok"], json!(false), "{plan}");
        assert!(
            plan["calls"][0]["problems"]
                .to_string()
                .contains("no local player connected"),
            "{plan}"
        );
        assert_eq!(plan["calls"][1]["ok"], json!(false), "{plan}");
        assert!(
            plan["calls"][1]["problems"]
                .to_string()
                .contains("no local player connected"),
            "{plan}"
        );
        // Object call with omitted `arguments` validates required arguments (E12).
        assert_eq!(plan["calls"][2]["ok"], json!(false), "{plan}");
        assert!(
            plan["calls"][2]["problems"]
                .to_string()
                .contains("missing required argument `text`"),
            "{plan}"
        );
        // Bare string checks existence + precondition only.
        assert_eq!(plan["calls"][3]["ok"], json!(true), "{plan}");
        drop(app);
        let _ = std::fs::remove_dir_all(&run_dir);
    }
}
