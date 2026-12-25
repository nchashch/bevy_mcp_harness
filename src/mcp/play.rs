//! The play tools added on top of the proxies in `mod.rs`: `logs`, `click_entity`, `aim_at`,
//! and `enable_tools` with the tool groups behind it. A second `tool_router` block, merged
//! into the instance router in [`GameTools::new`].

use super::*;
use crate::compare::compare_op;

/// Tools listed in `tools/list` from the start (the [`crate::ToolProfile::Core`] profile):
/// what a session needs to look at a game and drive it. Every other built-in belongs to a
/// [`TOOL_GROUPS`] entry, listed once a session calls `enable_tools` (or by profile).
pub(crate) const CORE_TOOLS: &[&str] = &[
    "identify",
    "client_info",
    "game_state",
    "ui_tree",
    "screenshot",
    "click_node",
    "keyboard_input",
    "type_text",
    "mouse_input",
    "wait_until",
    "logs",
    "read_guide",
    "enable_tools",
    "exit_game",
];

/// The optional tool groups: name, what it is for (shown by `enable_tools`), its tools.
pub(crate) const TOOL_GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "scene",
        "2D/3D scenes: cameras, entities projected to the screen, clicking and aiming at them",
        &["cameras", "entities_on_screen", "click_entity", "aim_at"],
    ),
    (
        "world",
        "read the game's reflected components and resources",
        &["find_entities", "inspect"],
    ),
    (
        "time",
        "pause, slow down, and step the game frame by frame with scripted input",
        &["time_control", "step_frames"],
    ),
    (
        "input",
        "gamepad, and timed multi-device input scripts",
        &["gamepad_input", "input_sequence"],
    ),
    (
        "checks",
        "batched assertions and pre-flight checks",
        &["game_assert", "plan_check"],
    ),
    (
        "human",
        "work with a human playtester: post a panel in their in-game overlay (F4), read their notes, wait for them",
        &["post_instructions", "read_notes", "wait_for_human"],
    ),
    (
        "report",
        "draw boxes, arrows and text on a screenshot, anchored to entities and UI, for a human; the current time in UTC",
        &["annotate", "utc_now"],
    ),
];

/// The built-in tools a profile lists (host `extra_tools` are always listed).
pub(crate) fn profile_tools(profile: &crate::ToolProfile) -> std::collections::HashSet<String> {
    let mut listed: std::collections::HashSet<String> =
        CORE_TOOLS.iter().map(|tool| (*tool).to_owned()).collect();
    let groups: Vec<&str> = match profile {
        crate::ToolProfile::Core => Vec::new(),
        crate::ToolProfile::With(groups) => groups.iter().map(String::as_str).collect(),
        crate::ToolProfile::All => TOOL_GROUPS.iter().map(|(name, _, _)| *name).collect(),
    };
    for (name, _, tools) in TOOL_GROUPS {
        if groups.contains(name) {
            listed.extend(tools.iter().map(|tool| (*tool).to_owned()));
        }
    }
    listed
}

/// Every built-in tool name (core + groups).
pub(crate) fn builtin_tools() -> impl Iterator<Item = &'static str> {
    CORE_TOOLS.iter().copied().chain(
        TOOL_GROUPS
            .iter()
            .flat_map(|(_, _, tools)| tools.iter().copied()),
    )
}

/// What an MCP session says it is (`identify`).
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct Identity {
    pub model: String,
    pub harness: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The `identify` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct IdentifyParams {
    /// The model you are, as its maker names it: `claude-opus-5-5`, `gpt-5.2-codex`,
    /// `gemini-3-pro`, … — `person` for a human.
    pub model: String,
    /// The agent harness running you: `Claude Code`, `Codex`, `Antigravity`, `OpenCode`,
    /// `OMP`, … with its version if you know it.
    pub harness: String,
    /// Optional: your own name for this agent, when several play at once (`tester-a`).
    pub label: Option<String>,
}

/// The longest `identify` value kept.
const IDENTITY_CHARS: usize = 120;

fn identity_value(field: &str, value: &str) -> Result<String, ErrorData> {
    let value = value.trim();
    if value.is_empty()
        || value.chars().count() > IDENTITY_CHARS
        || value.chars().any(char::is_control)
    {
        return Err(ErrorData::invalid_params(
            format!("{field}: 1 to {IDENTITY_CHARS} characters, no control characters"),
            None,
        ));
    }
    Ok(value.to_owned())
}

/// The `enable_tools` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct EnableToolsParams {
    /// Groups to list: `scene`, `world`, `time`, `input`, `checks`, `report`, `human`, or `all`. Omit to just
    /// see the groups.
    pub groups: Option<Vec<String>>,
}

/// The `logs` tool's parameters — all optional.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct LogsParams {
    /// Least severe level to include: `error`, `warn` (default), `info`, `debug`, `trace`.
    pub level: Option<String>,
    /// Only entries whose message contains this (case-insensitive).
    pub contains: Option<String>,
    /// Only entries whose target (module path) contains this.
    pub target: Option<String>,
    /// Read from this `seq` on instead of where you last stopped (0 = everything kept).
    pub since: Option<u64>,
    /// Most entries to return (default 50, at most 500); the newest are kept.
    pub limit: Option<u32>,
}

/// The `post_instructions` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PostInstructionsParams {
    /// The panel's markup: HTML (default) or Markdown.
    pub markup: Option<String>,
    /// `html` (default) or `markdown`.
    pub format: Option<String>,
    /// Take the panel down instead.
    pub clear: Option<bool>,
}

/// The `read_notes` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ReadNotesParams {
    /// Whose notes: `human` (default), `agent`, or `all`.
    pub from: Option<String>,
}

/// The `wait_for_human` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct WaitForHumanParams {
    /// How long to wait (default 120000 ms, at most 600000).
    pub timeout_ms: Option<u64>,
}

/// How often a waiting `wait_for_human` reports progress to a client that asked for it.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// A `game/panel` or `game/notes` call that failed because the game has no such method: built
/// without the feature.
fn feature_missing(err: ErrorData, feature: &str) -> ErrorData {
    if err.message.contains("not found") {
        ErrorData::internal_error(
            format!(
                "this game was built without bevy_mcp_harness's `{feature}` cargo feature \
                 ({})",
                err.message
            ),
            None,
        )
    } else {
        err
    }
}

/// The `annotate` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AnnotateParams {
    /// SVG elements in the capture's pixel space; `{{e:name.cx}}`-style anchors become numbers.
    /// May be left out when `stamp` is given.
    pub svg: Option<String>,
    /// Draws the provenance stamp in a corner (bold, plate sized to the text): `<app> at
    /// <commit>`, the UTC time and harness version, and `annotated by <model>`; the harness
    /// writes the app's name, the time and the version.
    pub stamp: Option<StampArgs>,
    /// The capture to draw on (the `path` a screenshot returned); default: the latest.
    pub path: Option<String>,
    /// Output name suffix: `<capture>-<label>.png` (default `annotated`; same label overwrites).
    pub label: Option<String>,
    /// Downscale the image you are shown to this long edge (default 1024; the file stays full size).
    pub max_dimension: Option<u32>,
    /// Show only this region `[x, y, w, h]` of the result (capture pixels).
    pub crop: Option<Vec<f64>>,
}

/// The `annotate` tool's `stamp`.
#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct StampArgs {
    /// Your model name as you know it, e.g. `Claude Opus 5.5`.
    pub model: String,
    /// The game's git commit: `git rev-parse HEAD | cut -c1-8`, plus `+dirty` with uncommitted
    /// changes to running code; `no commit` without a repository. Never made up.
    pub commit: String,
    /// `top-right` (default), `top-left`, `bottom-right` or `bottom-left` — clear of the HUD.
    pub corner: Option<String>,
}

/// The `click_entity` tool's parameters: an entity id or a name.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ClickEntityParams {
    /// Entity id (from entities_on_screen, find_entities, a screenshot's marks).
    pub entity: Option<EntityId>,
    /// Case-insensitive substring of the entity's `Name` — the nearest on-screen match.
    pub name: Option<String>,
    /// Mouse button: `Left` (default), `Right`, `Middle`.
    pub button: Option<String>,
    /// Click even if bevy_picking doesn't report the entity under the pointer — for games
    /// that raycast from the cursor themselves, without a picking backend.
    pub skip_hover_check: Option<bool>,
}

/// The `aim_at` tool's parameters.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AimAtParams {
    /// Entity id to aim at.
    pub entity: Option<EntityId>,
    /// Or a case-insensitive substring of its `Name`.
    pub name: Option<String>,
    /// The camera to aim (default: the main scene camera).
    pub camera: Option<EntityId>,
    /// Done when the target's center is this close to the view center, in pixels (default 4).
    pub tolerance_px: Option<f64>,
    /// Mouse counts per pixel `[x, y]` from a previous aim_at answer: skips calibration.
    pub counts_per_px: Option<Vec<f64>>,
    /// Most correction moves (default 10, at most 30).
    pub max_moves: Option<u32>,
}

/// An entity on screen, from an `entities_on_screen` answer: by id, or the nearest whose name
/// contains `name`.
pub(crate) fn pick_on_screen<'a>(
    answer: &'a Value,
    entity: Option<u64>,
    name: Option<&str>,
) -> Result<&'a Value, String> {
    let entities = answer
        .get("entities")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let found = match (entity, name.map(str::trim).filter(|name| !name.is_empty())) {
        (Some(id), None) => entities
            .iter()
            .find(|row| row.get("entity").and_then(Value::as_u64) == Some(id)),
        (None, Some(name)) => {
            let needle = name.to_lowercase();
            entities.iter().find(|row| {
                row.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
            })
        }
        _ => return Err("name the target by entity or name (one of them)".to_owned()),
    };
    found.ok_or_else(|| {
        let what = entity.map_or_else(|| format!("named {:?}", name.unwrap_or_default()), |id| format!("{id}"));
        let names: Vec<&str> = entities.iter().filter_map(|row| row.get("name").and_then(Value::as_str)).take(20).collect();
        format!(
            "entity {what} is not on screen (culled, hidden, behind the camera, or without an Aabb); \
             on screen: {names:?}"
        )
    })
}

/// Where `click_entity` tries to click a projected entity, in order: its center, then four
/// points halfway between the center and the bounding box's corners — each inside the
/// viewport (`[x, y, w, h]`); none when the entity is entirely outside it.
pub(crate) fn click_points(target: &Value, viewport: &Value) -> Vec<[f64; 2]> {
    let numbers = |value: &Value| -> Option<Vec<f64>> {
        value
            .as_array()?
            .iter()
            .map(Value::as_f64)
            .collect::<Option<Vec<f64>>>()
    };
    let (Some(center), Some(bbox), Some(view)) = (
        center_of(target),
        numbers(&target["bounding_box"]),
        numbers(viewport),
    ) else {
        return Vec::new();
    };
    let [bx, by, bw, bh] = bbox[..] else {
        return Vec::new();
    };
    let [vx, vy, vw, vh] = view[..] else {
        return Vec::new();
    };
    let inside = |[x, y]: [f64; 2]| x >= vx && x < vx + vw && y >= vy && y < vy + vh;
    let mut points = vec![center];
    for (fx, fy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
        points.push([(bx + bw * fx).round(), (by + bh * fy).round()]);
    }
    points
        .into_iter()
        .filter(|point| point.iter().all(|v| v.is_finite()) && inside(*point))
        .collect()
}

/// The hovered entities for an error message: a UI row's text/name/rect when the dump has it,
/// else the bare id.
fn describe_hovered(dump: &Value, hovered: &[u64]) -> Vec<Value> {
    let nodes = dump
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    hovered
        .iter()
        .map(|id| {
            match nodes
                .iter()
                .find(|node| node.get("entity").and_then(Value::as_u64) == Some(*id))
            {
                Some(node) => {
                    let mut row = json!({"entity": id, "ui_rect": node["rect"]});
                    for key in ["text", "name"] {
                        if let Some(value) = node.get(key) {
                            row[key] = value.clone();
                        }
                    }
                    row
                }
                None => json!(id),
            }
        })
        .collect()
}

/// A row's `center` as `[x, y]`.
fn center_of(row: &Value) -> Option<[f64; 2]> {
    let center = row.get("center")?.as_array()?;
    Some([center.first()?.as_f64()?, center.get(1)?.as_f64()?])
}

/// One axis of `aim_at`'s gain update (the secant method): after `counts` mouse counts moved
/// the target's on-screen error from `before` to `after` pixels, the counts per pixel of error
/// removed. `None` when the move had no measurable effect (the axis doesn't steer, or the
/// change is below a pixel), or the estimate is not finite.
pub(crate) fn secant_gain(counts: f64, before: f64, after: f64) -> Option<f64> {
    let removed = before - after;
    let gain = counts / removed;
    (removed.abs() >= 0.5 && gain.is_finite() && gain != 0.0).then_some(gain)
}

#[rmcp::tool_router(router = play_router, vis = "pub(super)")]
impl GameTools {
    /// Says who this session is: every call it makes is recorded with it.
    #[rmcp::tool(description = descriptions::IDENTIFY)]
    async fn identify(
        &self,
        Parameters(IdentifyParams {
            model,
            harness,
            label,
        }): Parameters<IdentifyParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let identity = Identity {
            model: identity_value("model", &model)?,
            harness: identity_value("harness", &harness)?,
            label: label
                .filter(|label| !label.trim().is_empty())
                .map(|label| identity_value("label", &label))
                .transpose()?,
        };
        *self
            .identity
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(identity.clone());
        Self::text_result(json!({"session": self.session, "identity": identity}))
    }

    /// Lists more tool groups for this session (and says which exist).
    #[rmcp::tool(description = descriptions::ENABLE_TOOLS)]
    async fn enable_tools(
        &self,
        peer: rmcp::Peer<rmcp::RoleServer>,
        Parameters(EnableToolsParams { groups }): Parameters<EnableToolsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let requested = groups.unwrap_or_default();
        let mut added = Vec::new();
        {
            let mut listed = self
                .listed
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for group in &requested {
                let matching: Vec<_> = TOOL_GROUPS
                    .iter()
                    .filter(|(name, _, _)| group == "all" || group == name)
                    .collect();
                if matching.is_empty() {
                    let names: Vec<&str> = TOOL_GROUPS.iter().map(|(name, _, _)| *name).collect();
                    return Err(ErrorData::invalid_params(
                        format!("unknown group {group:?} (one of {names:?}, or all)"),
                        None,
                    ));
                }
                for (_, _, tools) in matching {
                    for tool in *tools {
                        if listed.insert((*tool).to_owned()) {
                            added.push(*tool);
                        }
                    }
                }
            }
        }
        if !added.is_empty() {
            // The client re-reads tools/list on this; one that ignores it can still call the
            // tools by name — listing is the only thing a group changes.
            let _ = peer.notify_tool_list_changed().await;
        }
        let listed = self
            .listed
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let groups: Vec<Value> = TOOL_GROUPS
            .iter()
            .map(|(name, purpose, tools)| {
                json!({
                    "group": name,
                    "for": purpose,
                    "tools": tools,
                    "listed": tools.iter().all(|tool| listed.contains(*tool)),
                })
            })
            .collect();
        Self::text_result(json!({"added": added, "groups": groups}))
    }

    /// What the game logged (warnings and errors by default) since you last asked.
    #[rmcp::tool(description = descriptions::LOGS)]
    async fn logs(
        &self,
        Parameters(LogsParams {
            level,
            contains,
            target,
            since,
            limit,
        }): Parameters<LogsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = json!({
            "level": level, "contains": contains, "target": target, "since": since,
            "limit": limit, "client": self.session,
        });
        let result = self.brp(&self.method("logs"), params).await?;
        Self::text_result(result)
    }

    /// Draws an SVG overlay onto a copy of a capture (`game/annotate`) and shows the result.
    #[rmcp::tool(description = descriptions::ANNOTATE)]
    async fn annotate(
        &self,
        Parameters(AnnotateParams {
            svg,
            stamp,
            path,
            label,
            max_dimension,
            crop,
        }): Parameters<AnnotateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut view = json!({"max_dimension": max_dimension.unwrap_or(1024).clamp(64, 4096)});
        if let Some(crop) = crop {
            if crop.len() != 4 || crop.iter().any(|v| !v.is_finite() || *v < 0.0) {
                return Err(ErrorData::invalid_params(
                    "crop must be [x, y, w, h]".to_owned(),
                    None,
                ));
            }
            view["crop"] = json!(crop);
        }
        let started = self
            .brp(
                &self.method("annotate"),
                json!({"svg": svg.unwrap_or_default(), "stamp": stamp, "path": path, "label": label}),
            )
            .await?;
        view["path"] = started["path"].clone();
        for _ in 0..300 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let mut result = self.brp(&self.method("annotate/get"), view.clone()).await?;
            if result["ready"] != json!(true) {
                continue;
            }
            let png = result
                .as_object_mut()
                .and_then(|object| object.remove("png_base64"));
            if let Some(object) = result.as_object_mut() {
                object.remove("ready");
                object.insert("capture".into(), started["capture"].clone());
                object.insert("anchors".into(), started["anchors"].clone());
            }
            let mut blocks = vec![ContentBlock::text(result.to_string())];
            if let Some(png) = png.as_ref().and_then(Value::as_str) {
                blocks.push(ContentBlock::image(png.to_owned(), "image/png"));
            }
            return Ok(CallToolResult::success(blocks));
        }
        Err(ErrorData::internal_error(
            format!("annotation {} not ready after 30 s", started["path"]),
            None,
        ))
    }

    /// Posts the agent's panel into the playtest overlay and waits for it to load.
    #[rmcp::tool(description = descriptions::POST_INSTRUCTIONS)]
    async fn post_instructions(
        &self,
        Parameters(PostInstructionsParams {
            markup,
            format,
            clear,
        }): Parameters<PostInstructionsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if markup.is_none() && clear != Some(true) {
            return Err(ErrorData::invalid_params(
                "give markup, or clear: true".to_owned(),
                None,
            ));
        }
        let method = self.method("panel");
        let posted = self
            .brp(
                &method,
                json!({"markup": markup, "format": format, "clear": clear, "client": self.session}),
            )
            .await
            .map_err(|err| feature_missing(err, "overlay"))?;
        if clear == Some(true) {
            return Self::text_result(posted);
        }
        // The loader runs on the asset thread pool: a few frames.
        for _ in 0..100 {
            let state = self.brp(&method, json!({"client": self.session})).await?;
            match state["state"].as_str() {
                Some("loaded") => return Self::text_result(state),
                Some("failed") => {
                    return Ok(CallToolResult::error(vec![ContentBlock::text(
                        state.to_string(),
                    )]));
                }
                _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
        Err(ErrorData::internal_error(
            format!("panel {} not loaded after 5 s", posted["seq"]),
            None,
        ))
    }

    /// The human playtester's notes and panel presses since this session last read them.
    #[rmcp::tool(description = descriptions::READ_NOTES)]
    async fn read_notes(
        &self,
        Parameters(ReadNotesParams { from }): Parameters<ReadNotesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = self
            .brp(
                &self.method("notes"),
                json!({"from": from, "client": self.session}),
            )
            .await
            .map_err(|err| feature_missing(err, "record"))?;
        Self::text_result(result)
    }

    /// Waits for the human playtester's next note or panel press.
    #[rmcp::tool(description = descriptions::WAIT_FOR_HUMAN)]
    async fn wait_for_human(
        &self,
        Parameters(WaitForHumanParams { timeout_ms }): Parameters<WaitForHumanParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let timeout = std::time::Duration::from_millis(timeout_ms.unwrap_or(120_000).min(600_000));
        let started = std::time::Instant::now();
        // A client that asked for progress (`_meta.progressToken`) hears from the wait every
        // few seconds, so a long wait doesn't look like a stalled request (review_0003 C10).
        let token = context.meta.get_progress_token();
        let mut last_progress = started;
        loop {
            if let Some(token) = &token
                && last_progress.elapsed() >= PROGRESS_EVERY
            {
                last_progress = std::time::Instant::now();
                let waited = started.elapsed().as_secs_f64();
                let _ = context
                    .peer
                    .notify_progress(
                        rmcp::model::ProgressNotificationParam::new(token.clone(), waited)
                            .with_total(timeout.as_secs_f64())
                            .with_message(format!(
                                "waiting for the human: {waited:.0} s of {:.0} s",
                                timeout.as_secs_f64()
                            )),
                    )
                    .await;
            }
            if context.ct.is_cancelled() {
                return Err(ErrorData::internal_error("the wait was cancelled", None));
            }
            let result = self
                .brp(
                    &self.method("notes"),
                    json!({"from": "human", "client": self.session}),
                )
                .await
                .map_err(|err| feature_missing(err, "record"))?;
            let any = result["notes"]
                .as_array()
                .is_some_and(|notes| !notes.is_empty());
            if any {
                return Self::text_result(result);
            }
            if started.elapsed() >= timeout {
                return Self::text_result(json!({
                    "notes": [],
                    "frame": result["frame"],
                    "timed_out": true,
                }));
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    /// Ends the game as closing it does, so its run records the end (review_0004 D03).
    #[rmcp::tool(description = descriptions::EXIT_GAME)]
    async fn exit_game(
        &self,
        Parameters(ExitGameParams { code }): Parameters<ExitGameParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut params = json!({});
        if let Some(code) = code {
            params["code"] = json!(code);
        }
        let result = self.brp(&self.method("exit"), params).await?;
        Self::text_result(result)
    }

    /// The current time in UTC, from the game process's clock — for stamping reports and
    /// annotated images without a shell (or a guess).
    #[rmcp::tool(description = descriptions::UTC_NOW)]
    async fn utc_now(&self) -> Result<CallToolResult, ErrorData> {
        let secs = crate::annotate::unix_now();
        let [year, month, day, hour, minute, second] = crate::annotate::utc_parts(secs);
        Self::text_result(json!({
            "utc": format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC"),
            "iso8601": format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"),
            "unix_secs": secs,
        }))
    }

    /// Clicks a 2D/3D entity: project, point, verify the hover, press and release.
    #[rmcp::tool(description = descriptions::CLICK_ENTITY)]
    async fn click_entity(
        &self,
        Parameters(ClickEntityParams {
            entity,
            name,
            button,
            skip_hover_check,
        }): Parameters<ClickEntityParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let button = button.unwrap_or_else(|| "Left".to_owned());
        if crate::brp::parse_mouse_button(&button).is_none() {
            return Err(ErrorData::invalid_params(
                format!("unknown button {button:?} (Left | Right | Middle)"),
                None,
            ));
        }
        if entity.is_some() == name.is_some() {
            return Err(ErrorData::invalid_params(
                "name the target by entity or name (one of them)",
                None,
            ));
        }
        let projection = self
            .brp(&self.method("entities_on_screen"), json!({}))
            .await?;
        let target = pick_on_screen(&projection, entity.map(|id| id.0), name.as_deref())
            .map_err(|message| ErrorData::internal_error(message, None))?
            .clone();
        let id = target
            .get("entity")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let viewport = projection.get("viewport").cloned().unwrap_or_default();
        let points = click_points(&target, &viewport);
        if points.is_empty() {
            return Err(ErrorData::internal_error(
                format!(
                    "entity {id} is projected outside the view — turn toward it first. Target: {target}"
                ),
                None,
            ));
        }
        // The center first; if something covers it (a crosshair, a part in front), the
        // points a person would try next — the hover check decides, as for a real click.
        let mut tried = Vec::new();
        let mut clicked_at = None;
        for [x, y] in points {
            self.brp(
                &self.method("mouse"),
                json!({"input": "move_to", "x": x, "y": y}),
            )
            .await?;
            // Picking updates the hover map on the next frames (wait by updates so slow
            // renderers don't check hover before the move lands — review_0005 E08).
            self.wait_step(2, std::time::Duration::from_millis(80))
                .await?;
            if skip_hover_check == Some(true) {
                clicked_at = Some([x, y]);
                break;
            }
            let dump = self
                .brp(&self.method("ui"), json!({"peek": true}))
                .await
                .unwrap_or_default();
            let hovered: Vec<u64> = dump
                .get("hovered_entities")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            if hovered.contains(&id) {
                clicked_at = Some([x, y]);
                break;
            }
            tried.push(json!({"at": [x, y], "hovered": describe_hovered(&dump, &hovered)}));
        }
        let Some([x, y]) = clicked_at else {
            let nothing = tried
                .iter()
                .all(|attempt| attempt["hovered"].as_array().is_some_and(Vec::is_empty));
            let reason = if nothing {
                "nothing is under the pointer for bevy_picking — the game needs a picking backend \
                 (MeshPickingPlugin for meshes, SpritePickingPlugin for sprites) and a primary \
                 Window entity; a game that raycasts from the cursor itself: pass \
                 skip_hover_check: true"
            } else {
                "something in front covers it at every point tried (a UI node with the default \
                 Pickable blocks the click for a player too)"
            };
            return Err(ErrorData::internal_error(
                format!(
                    "not clicked: entity {id}: {reason}. Tried: {}. Target: {target}",
                    json!(tried)
                ),
                None,
            ));
        };
        let press =
            |pressed: bool| json!({"input": "button", "button": button, "pressed": pressed});
        self.brp(&self.method("mouse"), press(true)).await?;
        self.wait_step(1, std::time::Duration::from_millis(50))
            .await?;
        self.brp(&self.method("mouse"), press(false)).await?;
        self.wait_step(2, std::time::Duration::from_millis(50))
            .await?;
        let state = self.brp(&self.method("state"), json!({})).await?;
        Self::text_result(json!({"clicked": true, "entity": target, "at": [x, y], "state": state}))
    }

    /// Turns a mouse-look camera until the target sits at the view center.
    #[rmcp::tool(description = descriptions::AIM_AT)]
    async fn aim_at(
        &self,
        Parameters(AimAtParams {
            entity,
            name,
            camera,
            tolerance_px,
            counts_per_px,
            max_moves,
        }): Parameters<AimAtParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if entity.is_some() == name.is_some() {
            return Err(ErrorData::invalid_params(
                "name the target by entity or name (one of them)",
                None,
            ));
        }
        let tolerance = tolerance_px.unwrap_or(4.0).clamp(0.5, 100.0);
        let max_moves = max_moves.unwrap_or(10).clamp(1, 30);
        let mut gain: [Option<f64>; 2] = match counts_per_px.as_deref() {
            None => [None, None],
            Some(&[x, y]) if x.is_finite() && y.is_finite() && x != 0.0 && y != 0.0 => {
                [Some(x), Some(y)]
            }
            Some(_) => {
                return Err(ErrorData::invalid_params(
                    "counts_per_px must be [x, y], finite and non-zero",
                    None,
                ));
            }
        };
        let projection_params = json!({"camera": camera});
        // The target's offset from the viewport center, in pixels.
        let read = |answer: Value| -> Result<([f64; 2], Value), ErrorData> {
            let target = pick_on_screen(&answer, entity.map(|id| id.0), name.as_deref())
                .map_err(|message| ErrorData::internal_error(message, None))?
                .clone();
            let [cx, cy] = center_of(&target).ok_or_else(|| {
                ErrorData::internal_error(format!("no center for {target}"), None)
            })?;
            let viewport: Vec<f64> = answer
                .get("viewport")
                .and_then(Value::as_array)
                .map(|values| values.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default();
            let [vx, vy, vw, vh] = viewport[..] else {
                return Err(ErrorData::internal_error(
                    "the camera reports no viewport",
                    None,
                ));
            };
            Ok(([cx - (vx + vw / 2.0), cy - (vy + vh / 2.0)], target))
        };
        let (mut error, mut target) = read(
            self.brp(
                &self.method("entities_on_screen"),
                projection_params.clone(),
            )
            .await?,
        )?;
        let mut moves = 0u32;
        // Per axis: false once a move had no effect on it (the axis doesn't steer the view).
        let mut steers = [true, true];
        while moves < max_moves && (error[0].abs() > tolerance || error[1].abs() > tolerance) {
            let mut counts = [0.0f64; 2];
            for axis in 0..2 {
                if !steers[axis] || error[axis].abs() <= tolerance / 2.0 {
                    continue;
                }
                counts[axis] = match gain[axis] {
                    Some(gain) => gain * error[axis],
                    // Uncalibrated: a small probe in the likely direction (mouse right turns
                    // the view right, moving a target on the right toward the center).
                    None => error[axis].signum() * error[axis].abs().clamp(5.0, 20.0),
                }
                .clamp(-5000.0, 5000.0);
            }
            if counts == [0.0, 0.0] {
                break;
            }
            let frame_before = self.frame().await?;
            self.brp(
                &self.method("mouse"),
                json!({"input": "motion", "dx": counts[0], "dy": counts[1]}),
            )
            .await?;
            // Motion is read next frame and the camera's transform propagates after it.
            self.wait_frames(frame_before, 3).await?;
            moves += 1;
            let answer = self
                .brp(
                    &self.method("entities_on_screen"),
                    projection_params.clone(),
                )
                .await?;
            let (next, next_target) = read(answer).map_err(|err| {
                ErrorData::internal_error(
                    format!(
                        "{} — lost the target after moving the mouse ({counts:?} counts); last error \
                         {error:?} px; pass a smaller counts_per_px",
                        err.message
                    ),
                    None,
                )
            })?;
            for axis in 0..2 {
                if counts[axis] == 0.0 {
                    continue;
                }
                match secant_gain(counts[axis], error[axis], next[axis]) {
                    Some(estimate) => gain[axis] = Some(estimate),
                    None if gain[axis].is_none() => steers[axis] = false,
                    None => {}
                }
            }
            error = next;
            target = next_target;
        }
        let centered = error[0].abs() <= tolerance && error[1].abs() <= tolerance;
        let mut answer = json!({
            "centered": centered,
            "error_px": [error[0].round(), error[1].round()],
            "moves": moves,
            "counts_per_px": gain,
            "target": target,
        });
        if !centered {
            answer["note"] = json!(if steers.contains(&false) {
                "an axis did not respond to mouse motion — the camera may not be mouse-look, or \
                 that axis is clamped (pitch limits)"
            } else {
                "not centered within max_moves; call again (pass counts_per_px from this answer)"
            });
        }
        Self::text_result(answer)
    }
}

impl GameTools {
    /// The app's current update frame count (`FrameCount`: advances on every app update, even
    /// while `Time<Virtual>` is paused — see `crate::game_frame` and review_0005 E02). Falls
    /// back to `"frame"` if `"updates"` is absent.
    pub(super) async fn frame(&self) -> Result<u64, ErrorData> {
        let status = self
            .brp(&self.method("time"), json!({"action": "status"}))
            .await?;
        Ok(status
            .get("updates")
            .and_then(Value::as_u64)
            .or_else(|| status.get("frame").and_then(Value::as_u64))
            .unwrap_or_default())
    }

    /// Waits until `frames` app updates have run after `since` (at most 2 s plus 50 ms a frame).
    pub(super) async fn wait_frames(&self, since: u64, frames: u64) -> Result<(), ErrorData> {
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_secs(2)
            + std::time::Duration::from_millis(50 * frames);
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            if self.frame().await? >= since + frames || std::time::Instant::now() > deadline {
                return Ok(());
            }
        }
    }

    /// Waits for at least `frames` app updates AND at least `min_delay` wall time
    /// (review_0005 E08): slow renderers (2–5 fps offscreen/lavapipe) never collapse
    /// move→hover or press→release into a single frame, while fast headless loops still honor
    /// `min_delay`.
    pub(super) async fn wait_step(
        &self,
        frames: u64,
        min_delay: std::time::Duration,
    ) -> Result<(), ErrorData> {
        let started = std::time::Instant::now();
        if let Ok(since) = self.frame().await {
            let _ = self.wait_frames(since, frames).await;
        }
        if let Some(remaining) = min_delay.checked_sub(started.elapsed())
            && !remaining.is_zero()
        {
            tokio::time::sleep(remaining).await;
        }
        Ok(())
    }

    /// Polls a running `game/time` step until it ends; returns its report and the clock.
    pub(super) async fn finish_step(&self, frames: u32) -> Result<(Value, Value), ErrorData> {
        let budget = std::time::Duration::from_millis(5_000 + 50 * u64::from(frames));
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            let answer = self
                .brp(&self.method("time"), json!({"action": "report"}))
                .await?;
            let status = answer.get("status").cloned().unwrap_or_default();
            if status.get("stepping").and_then(Value::as_u64) == Some(0) {
                return Ok((answer.get("report").cloned().unwrap_or_default(), status));
            }
            if started.elapsed() > budget {
                return Err(ErrorData::internal_error(
                    format!("step of {frames} frames still running after {budget:?}: {status}"),
                    None,
                ));
            }
        }
    }
}

/// `wait_until`'s world condition, checked: the value to read (inspect params), the op, and
/// the operand.
pub(crate) fn plan_world_wait(
    entity: Option<u64>,
    component: Option<String>,
    resource: Option<String>,
    path: Option<String>,
    op: Option<String>,
    equals: Option<Value>,
) -> Result<(Value, String, Value), ErrorData> {
    let target = match (entity, component, resource) {
        (Some(entity), Some(component), None) => json!({"entity": entity, "component": component}),
        (None, None, Some(resource)) => json!({"resource": resource}),
        _ => {
            return Err(ErrorData::invalid_params(
                "source world reads entity + component, or resource",
                None,
            ));
        }
    };
    let op = op.unwrap_or_else(|| "eq".to_owned());
    let expected = equals.ok_or_else(|| {
        ErrorData::invalid_params(
            "source world needs equals (the value to compare with)",
            None,
        )
    })?;
    // The op and operand types: an ordering op needs a number to compare with.
    compare_op(&op, &expected, &expected).map_err(|err| ErrorData::invalid_params(err, None))?;
    let mut target = target;
    target["path"] = json!(path.unwrap_or_default());
    Ok((target, op, expected))
}

impl GameTools {
    /// `wait_until` with `source: world`: polls `inspect` (milliseconds), or with `max_frames`
    /// steps the game with an `until` condition evaluated in the app every frame (frames).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn wait_until_world(
        &self,
        entity: Option<u64>,
        component: Option<String>,
        resource: Option<String>,
        path: Option<String>,
        op: Option<String>,
        equals: Option<Value>,
        max_frames: Option<u32>,
        interval_ms: Option<u64>,
        timeout_ms: Option<u64>,
    ) -> Result<CallToolResult, ErrorData> {
        let (target, op, expected) =
            plan_world_wait(entity, component, resource, path, op, equals)?;
        if let Some(frames) = max_frames {
            let mut until = target.clone();
            until["op"] = json!(op);
            until["value"] = expected;
            let params = json!({"action": "step", "frames": frames, "until": until});
            self.brp(&self.method("time"), params).await?;
            let (report, time) = self.finish_step(frames).await?;
            let last = self.brp(&self.method("inspect"), target).await?;
            let mut answer = json!({
                "met": report.get("stopped_by") == Some(&json!("until")),
                "frames": report.get("frames_run"),
                "last": last.get("value"),
                "time": time,
            });
            if let Some(errors) = report.get("errors") {
                answer["errors"] = errors.clone();
            }
            return Self::text_result(answer);
        }
        let interval = std::time::Duration::from_millis(interval_ms.unwrap_or(200).clamp(50, 2000));
        let started = std::time::Instant::now();
        let deadline = started
            + std::time::Duration::from_millis(timeout_ms.unwrap_or(10_000).clamp(100, 60_000));
        let mut attempts = 0u32;
        loop {
            attempts += 1;
            let read = self.brp(&self.method("inspect"), target.clone()).await?;
            let value = read.get("value").cloned().unwrap_or_default();
            let met = compare_op(&op, &value, &expected)
                .map_err(|err| ErrorData::internal_error(err, None))?;
            if met || std::time::Instant::now() >= deadline {
                let mut response = json!({
                    "met": met,
                    "attempts": attempts,
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                    "last": value,
                });
                if !met {
                    self.note_paused(&mut response).await;
                }
                return Self::text_result(response);
            }
            tokio::time::sleep(interval).await;
        }
    }
}
