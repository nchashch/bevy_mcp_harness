//! The text an agent reads about each MCP tool (`tools/list`) and about the server
//! (`initialize` instructions). Kept out of the handlers so `mod.rs` reads as code; each const
//! is attached by `#[rmcp::tool(description = …)]` on the tool of the same name. These are the
//! tools' contract with the agent — update one in the same change as its tool's behavior.
//! Every listed description is paid for on every agent turn: say what the tool does, what it
//! returns, and the one thing an agent gets wrong without being told — not more.

/// The `initialize` instructions.
pub(super) const INSTRUCTIONS: &str = "\
    Tool API for a Bevy app (dev/QA only). First call identify (the model you are, the agent \
    harness running you): every call is recorded with it, and the others refuse until then. \
    Then client_info and read_guide (no arguments: \
    the index; then guide \"playtest\"). Look with game_state, ui_tree, screenshot (marks:true \
    numbers what you can act on) and logs; act with click_node, keyboard_input, type_text, \
    mouse_input; wait with wait_until; end the game with exit_game. More tools come in groups — enable_tools lists them: \
    scene (cameras, entities_on_screen, click_entity, aim_at), world (find_entities, inspect), \
    time (time_control, step_frames: pause, step exact frames with scripted input), \
    input (gamepad_input, input_sequence: timed inputs or turn-based with pause_after + observe), checks (game_assert, plan_check), report (annotate: \
    draw on a screenshot for a human, utc_now), human (post_instructions, read_notes, \
    wait_for_human: collaborate with a person in the playtest overlay). Several games on one \
    machine listen on consecutive \
    ports from 15710 (a game whose port is taken takes the next free one, a server as a \
    client): client_info's app_name, role (client, server, …) and mcp_port say which one \
    this is.";

/// `game_state`.
pub(super) const GAME_STATE: &str = "\
    The game's state: the host's snapshot (screen, player, score — whatever it exposes), or by \
    default every State<T> and the game's reflected resources. Read it before and after acting.";

/// `screenshot`.
pub(super) const SCREENSHOT: &str = "\
    Capture the game. Pause first (time_control pause or input_sequence pause_after:true) so \
    plain, debug_views, view cameras, and the sidecar all record the exact same frozen frame. \
    Returns a text block (path of the full-resolution PNG; the captured \
    `frame`, its `state` as game_state gives it and its on-screen `entities` table, recorded \
    in that frame; `alignment`) then the image. \
    `max_dimension` ~640 for overview checks (≈4× fewer vision tokens); `crop` [x,y,w,h] (a \
    rect from ui_tree) for a sharp region. `marks: true` draws a numbered box on every \
    on-screen entity and clickable UI element and adds a `marks` table (mark → entity, name or \
    text, center) — act on a mark's center instead of estimating pixels. Headless, a crosshair \
    shows your cursor (red idle, yellow hovering, white pressed). `unchanged: true` = no image: \
    identical to the last one you were served (refresh:true forces it). `camera` captures \
    through an existing camera entity; `view` (`{position, look_at, up?, fov_deg?, hide_ui?}`) \
    captures from an arbitrary 3D viewpoint for one frame (despawned afterwards). `debug_views` \
    (render_debug builds): depth, normals, wireframe, …; ids: every 3D mesh in a flat false \
    colour, with an `ids` table (row → entity, its pixels in view and their box) — which \
    entity is at a pixel and how much of it shows, exactly; physics (physics_debug builds): \
    Avian3D collider gizmos (every collider's shape outlined) over the scene. One image each.";

/// `cameras`.
pub(super) const CAMERAS: &str = "\
    Every camera: entity id, name, world position, forward, yaw/pitch (radians), order, active. \
    `parent` = attached to another entity (a first-person eye): move the parent, not it.";

/// `entities_on_screen`.
pub(super) const ENTITIES_ON_SCREEN: &str = "\
    Every visible entity with a bounding box projected through a camera (default: the main \
    scene camera) into screenshot pixels: entity, name, center, bounding_box, depth (nearest \
    first; in 2D smaller = on top), plus the camera's viewport. Which entity is at a pixel, \
    without guessing from the image.";

/// `client_info`.
pub(super) const CLIENT_INFO: &str = "\
    The harness's configuration: no_render (no screenshots), ports, run_dir (this run's \
    folder: run.json, the whole log in log.txt, captures, notes), screenshots_dir, the \
    offscreen target size, harness_version (the release, or <unreleased> for code ahead of \
    it), app_name (the game, as annotate stamps name it). Call it first: it says which tools \
    mean anything on this host.";

/// `read_guide`.
pub(super) const READ_GUIDE: &str = "\
    The bundled guides: `playtest` (the playbook — read it before driving a game), \
    `bugreport`, `agents` (harness internals), `readme`. No arguments: an index of guides and \
    sections; then a whole guide or one section by number or title prefix.";

/// `exit_game`.
pub(super) const EXIT_GAME: &str = "\
    End the game, as closing its window does: the run's run.json gets its end, exit and \
    summary (a killed process leaves them empty). Answers {exiting, code, run_dir}; the game \
    exits ~300 ms later, and this session ends with it. code: the exit code (0).";

/// `plan_check`.
pub(super) const PLAN_CHECK: &str = "\
    Check a plan of tool calls without running them: calls = [{tool, arguments}] (or bare \
    tool names). Per call ok:true, or ok:false with problems — no such tool (nearest name), \
    unknown or missing arguments, wrong argument types, a precondition unmet now (a \
    screenshot needs rendering). A tool not listed yet says which enable_tools group lists \
    it. Checks are against each tool's schema: ok:true doesn't promise the call succeeds.";

/// `wait_until`.
pub(super) const WAIT_UNTIL: &str = "\
    Wait for a condition server-side — one call instead of a sleep/re-poll loop. source \
    game_state or ui_tree: path + equals (dot path into the payload), or text_contains (ui_tree: \
    any node's text). source world: one reflected value — entity + component or resource, a \
    reflect `path` (\".translation.y\"), `op` (eq|ne|gt|gte|lt|lte) and `equals`; with \
    `max_frames` it steps the game frame by frame instead (ends paused) and reports the exact \
    frame. Polls every interval_ms (200) until timeout_ms (10000). Returns {met, …, last}.";

/// `click_node`.
pub(super) const CLICK_NODE: &str = "\
    Click a UI element: one selector — text_contains (its label, value or name, \
    case-insensitive), entity, or rect from a dump. Moves the pointer to its center (`at` \
    [fx, fy]: a point as fractions of its rect), checks nothing covers it (fails naming what \
    does), presses and releases Left, and returns the UI after the click. drag_to [fx, fy]: \
    drag there instead (a slider to 80%: [0.8, 0.5] — a click alone doesn't move one). \
    scroll_into_view: true wheels its scroll area first until it is in view; \
    wait_for: a wait_until condition ({source, path, equals} | {source: ui_tree, \
    text_contains}, timeout_ms 5000) checked after the click, its result in `waited`.";

/// `click_entity`.
pub(super) const CLICK_ENTITY: &str = "\
    Click a 2D/3D object: by entity id or name (substring, nearest on screen). Projects it, \
    moves the pointer to its center, checks bevy_picking reports it under the pointer (fails \
    naming what is there instead), then presses and releases `button` (Left). Returns the \
    entity, where it clicked, and game_state. skip_hover_check for games that raycast from the \
    cursor without a picking backend.";

/// `aim_at`.
pub(super) const AIM_AT: &str = "\
    Turn a mouse-look camera onto an entity (id or name): moves the mouse, re-projects, and \
    corrects until the target's center is within tolerance_px (4) of the view center, \
    calibrating the mouse counts per pixel as it goes. Returns {centered, error_px, moves, \
    counts_per_px, target}; pass counts_per_px back next time to skip calibration. Fails if \
    the target is not on screen — turn toward it first (mouse_input motion).";

/// `logs`.
pub(super) const LOGS: &str = "\
    What the game logged since you last asked: warnings and errors by default (`level` info \
    or debug for more), filtered by `contains` / `target`. Returns {entries: [{seq, frame, \
    level, target, message}], next, omitted, missed}. Check it when something looks wrong — \
    the game often already said why. Needs the host's one-line LogPlugin setup (the error \
    says which).";

/// `annotate`.
pub(super) const ANNOTATE: &str = "\
    Draw on a copy of a screenshot to show a human something: `svg` = SVG elements in the \
    capture's pixels (g rect circle ellipse line polyline polygon path text tspan; presentation \
    attributes or style=\"…\"; transform translate/rotate; marker-end=\"url(#arrow)\" for an \
    arrowhead; no url()/href/use/filter/image/class). Anchors put things on what the capture \
    showed: {{e:<entity id or name>.<field>}}, {{ui:<id, name or text>.<field>}}, \
    {{m:<mark>.<field>}}, {{image.<field>}}; fields x y w h cx cy right bottom, plus an offset \
    (`{{e:enemy_0.y-30}}`). Writes <capture>-<label>.png (full size, beside the capture) and \
    shows it to you; reference that file in your report. Default text: Iosevka Slab Mono Fixed \
    16px, monospaced with no ligatures — every character is exactly 0.5 × font-size wide, and \
    box drawing, blocks and Braille line up for ASCII-art tables and charts. Give text a stroke (paint-order=\"stroke\") to read on any \
    background. Text is not wrapped: one line per <text>; draw a panel before its text, \
    characters × font-size / 2 wide plus padding. `warnings` say how far text runs past the image or the \
    panel behind it — widen and draw again. Stamp every image: `stamp` = {model: your model \
    name, commit: the game's 8-char git commit (+dirty for uncommitted changes; never \
    invented), corner?: top-right (default), top-left, bottom-right, bottom-left} draws a \
    bold plate: \"<app> at <commit> · frame <n> · +<MM:SS.t>\", the UTC time and harness \
    version, \"annotated by <model>\" — the harness writes the app's name (client_info \
    app_name), capture frame, uptime since startup, UTC time and version. \
    `svg` may be left out to stamp only. ({{utc}}, {{harness}}, {{frame}} and {{uptime}} write \
    the same into your own text.)";

/// `utc_now`.
pub(super) const UTC_NOW: &str = "\
    The current date and time in UTC, from the game's clock: {utc: \"2026-12-16 14:05:09 UTC\", \
    iso8601, unix_secs}. Use it to timestamp reports and the stamp on annotated images (in an \
    annotate overlay, {{utc}} writes the time directly); never write a time by hand.";

/// `identify`.
pub(super) const IDENTIFY: &str = "\
    Say who you are, before any other tool: `model` (the model you are, e.g. claude-opus-5-5, \
    gpt-5.2-codex) and `harness` (the agent harness running you: Claude Code, Codex, \
    Antigravity, OpenCode, OMP, …, with its version if known); `label` to tell several agents \
    apart. The run's record names you on every call you make, so a person reviewing it knows \
    which agent did what. Answers {session, identity}.";

/// The refusal of a call before `identify`.
pub(super) const IDENTIFY_FIRST: &str = "\
    This session hasn't identified itself. Call identify {\"model\": \"<the model you are>\", \
    \"harness\": \"<the agent harness running you: Claude Code, Codex, OpenCode, …>\"} first: \
    every call is recorded with who made it.";

/// `enable_tools`.
pub(super) const ENABLE_TOOLS: &str = "\
    List more tools in this session: `groups` scene | world | time | input | checks | report | human | \
    all. \
    No arguments: the groups, their tools and which are listed.";

/// `input_sequence`.
pub(super) const INPUT_SEQUENCE: &str = "\
    Run device inputs with timing in one call: `steps`, each a call ({\"keyboard\": {…}}, \
    {\"gamepad\": {…}}, {\"mouse\": {…}} — that tool's arguments) or a wait ({\"ticks\": 60} ≈ \
    1 s). Inputs stay held as the sequence leaves them — release explicitly, or press with \
    tap: true (released hold_frames, 2, frames later). At most 3600 ticks. Set \
    `pause_after: true` for turn-based play (resumes if paused, runs steps in real time, \
    pauses again, and returns `state`; also works across networked client/server pause sync). \
    Optional `include_state` and `observe` ({with, name_contains, values, limit}) return \
    post-turn state and entity values in the same response. For frame-exact deterministic \
    stepping on a single-process game use step_frames.";

/// `game_assert`.
pub(super) const GAME_ASSERT: &str = "\
    Check expectations in one call: each {source: game_state|ui_tree, path, op: \
    eq|ne|gt|gte|lt|lte|exists|text_contains, value}. Returns {passed, failed_count, failures \
    with actual values, payloads}.";

/// `ui_tree`.
pub(super) const UI_TREE: &str = "\
    The UI as rows, back to front: each visible node's rect [x,y,w,h] (the pixels mouse_input \
    move_to uses; the visible part — `clipped` when cut), text, and when present name, role, \
    value (a field's contents, a slider's number), checked, focused, disabled, interaction, \
    clickable. Find what to click here, not in the image. A re-read answers {unchanged: true} \
    or {diff: {added, removed, changed}} against what you were last shown; refresh:true for \
    the full list. Filters: clickable_only, text_contains (text, value or name). include_hidden: true also lists \
    rows scrolled out of view (`scrolled_out`) with their `scroll_area`.";

/// `gamepad_input`.
pub(super) const GAMEPAD_INPUT: &str = "\
    A virtual gamepad, as the game's input code sees a real one: `button` (GamepadButton name, \
    pressed true/false — held until released; tap: true presses and releases, hold_frames \
    2), `axis` (GamepadAxis name, value -1..1), or `reset`. Reaches UI navigation too.";

/// `keyboard_input`.
pub(super) const KEYBOARD_INPUT: &str = "\
    Press (`pressed` true, default) or release a key by KeyCode name (KeyW, Digit1, Space, \
    Enter, Escape, ArrowUp, ShiftLeft, …), held until released — or tap: true, pressed for \
    hold_frames (2) frames and released before the answer; `reset: true` releases all. For \
    text use type_text.";

/// `mouse_input`.
pub(super) const MOUSE_INPUT: &str = "\
    The mouse, as the game and bevy_picking see a real one: `button` (Left|Right|Middle|Back|\
    Forward, pressed true/false — held until released; tap: true clicks, hold_frames 2), \
    `move_to` (x, y in screenshot pixels), \
    `motion` (dx, dy — mouse-look), `wheel` (x, y; unit Line|Pixel; negative y scrolls down), \
    `reset`.";

/// `type_text`.
pub(super) const TYPE_TEXT: &str = "\
    Type a string into whatever has focus (click the field first), as a person on a US \
    layout would: Shift for capitals and symbols, \\n Enter, \\t Tab, \\b Backspace. \
    clear: true empties the field first. Check the field's `value` in ui_tree.";

/// `find_entities`.
pub(super) const FIND_ENTITIES: &str = "\
    Find entities by `name_contains` and/or `with` (component names, all required); \
    `components: true` lists each match's component names; `values: [\"Transform\", …]` reads \
    those components' values inline per match in one call (token-efficient alternative to \
    screenshots or per-entity inspect loops). Only reflected, registered types are visible.";

/// `inspect`.
pub(super) const INSPECT: &str = "\
    Read the game's data: {entity} → its reflected components (`components` narrows); \
    {resource} → a resource; add `path` (\".translation.x\") with one component or the \
    resource for just that value; no arguments → the resources present.";

/// `time_control`.
pub(super) const TIME_CONTROL: &str = "\
    The game clock: pause (gameplay that reads Time freezes; rendering, UI and these tools \
    keep working), resume, speed (0.25 = quarter speed), status → {paused, speed, \
    elapsed_secs, frame, stepping}. Pause to think, then step_frames (single-process) or \
    input_sequence with pause_after: true (real-time / networked turns).";

/// `step_frames`.
pub(super) const STEP_FRAMES: &str = "\
    Advance exactly `frames` frames (1) of `frame_ms` (16.67) game time each, then stay \
    paused. `hold_keys` are held for exactly those frames; `inputs` applies tool calls at exact \
    frames ([{frame, keyboard|mouse|gamepad: {…}}]; tap: true releases hold_frames later, \
    within the step or after it); `record` returns values every frame \
    ([{entity, component, path} | {resource}]); `until` stops at the first frame a value \
    meets a condition ({…, op, value}). Returns {stepped, stopped_by, recorded, time, state}; \
    `screenshot: true` adds the final frame.";

pub(super) const POST_INSTRUCTIONS: &str = "\
Show the human playtester a panel in the game's playtest overlay (feature `overlay`): HTML, or \
Markdown with format \"markdown\", at most 64 KiB, rendered by bevy_markup under a fixed \"From \
the agent\" header. They see a notice until they press F4. Buttons (`<button \
data-on-click=\"retry\" data-with='{\"level\":2}'>`) come back as `press` notes in read_notes, \
never to the game; in Markdown put a button in a `<div>` (alone on a line it becomes paragraph \
text). `{% include %}` resolves inside the embedded asset source only; naming another \
source is refused. Answers when the panel has loaded (or the loader's error). clear: true takes \
it down.";

pub(super) const READ_NOTES: &str = "\
Notes since you last read: what the human playtester wrote in the overlay (with snapshots of the \
entities they selected, `capture` and `views`: each view of their capture by name, \
plain/depth/normals/…) and presses on your panel's buttons. Every note's `about` says what it is \
attached to: `run` (a run folder's name) alone is the whole run; with `capture` (a file in that \
run's captures/) and `frame`, that capture; with `entities` (the capture sidecar's rows: entity, \
name, bounding_box or rect, depth) and `at` (the clicked pixel), those entities in it. A note \
with `from_run` was added later, from the Runs view, to an earlier run's capture. `text` is \
Markdown; its entity links `[label](entity:<id>)` (the u64, or the logs' `612v0` form) are resolved in `links` (the sidecar row, or \
the live entity, plus `label`). `utc_ms`: when it was written. from: human (default), agent, all. `file`: this run's notes file (every note, kept after the game exits).";

pub(super) const WAIT_FOR_HUMAN: &str = "\
Wait until the human playtester sends a note or presses a button on your panel, then return the \
new notes (as read_notes). timeout_ms: default 120000, at most 600000. If your client gives up on \
requests sooner, pass a shorter timeout_ms and call again: a wait that ends without a note \
returns timed_out: true. With a progressToken, progress is reported every 5 s.";
