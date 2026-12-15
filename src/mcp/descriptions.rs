//! The text an agent reads about each MCP tool (`tools/list`) and about the server
//! (`initialize` instructions). Kept out of the handlers so `mod.rs` reads as code; each const
//! is attached by `#[rmcp::tool(description = …)]` on the tool of the same name. These are the
//! tools' contract with the agent — update one in the same change as its tool's behavior.

/// The `initialize` instructions.
pub(super) const INSTRUCTIONS: &str = "\
    Tool API for a Bevy app (dev/QA only). Start with read_guide (no arguments: the index; then \
    guide \"playtest\") and client_info. Inspect with game_state, ui_tree, screenshot, cameras, \
    and entities_on_screen; drive it with keyboard_input, gamepad_input, mouse_input, \
    click_node, and input_sequence; check outcomes with wait_until and game_assert; pre-flight a \
    plan with plan_check.";

/// `game_state`.
pub(super) const GAME_STATE: &str = "\
    Snapshot of the current game state as registered by the host app (app state, player \
    entity/position/health, whatever the game exposes). Empty object if the host registered no \
    snapshot hook. Call this before/after other tools to see what changed.";

/// `screenshot`.
pub(super) const SCREENSHOT: &str = "\
    Capture a screenshot of the game. Returns a JSON text block (path of the full-resolution PNG \
    on disk, the game's ground-truth `state` — same payload as game_state, so you never need to \
    read numbers off the HUD — the on-screen `entities` table, and `alignment`) followed by the \
    PNG as image content. Optional `crop` [x,y,w,h] serves just a region (read the rect off \
    ui_tree first) — cheaper and sharper than a full frame. Optional `max_dimension` (64..=4096) \
    downscales the served PNG to fit that many pixels on the long edge — use ~640 for overview \
    checks (did it render, is the menu up) to cut vision tokens ~4×; omit for full-resolution \
    detail reads. The file on disk is always the full frame. A visible crosshair marks your \
    mocked mouse cursor when running headless (red = idle, yellow = hovering, white = left \
    held). If the text block says unchanged:true, there is no image: the served view is \
    IDENTICAL to the last image you were served — read the included state instead, or pass \
    refresh:true if you really need the image again. `debug_views` (render_debug builds) returns \
    one text+image pair per view.";

/// `cameras`.
pub(super) const CAMERAS: &str = "\
    List every camera: entity id (pass it as screenshot's camera via BRP, or to \
    entities_on_screen), name, position, forward vector, yaw/pitch (radians), and whether it is \
    active.";

/// `entities_on_screen`.
pub(super) const ENTITIES_ON_SCREEN: &str = "\
    Project every visible entity with a bounding box through a camera into screenshot pixel \
    space: entity id, name, center [x,y], bounding_box [x,y,w,h], depth — nearest first. Use it \
    to say which entity is at a pixel without guessing from the image. The current frame; a \
    screenshot's own table (in its text block) is the captured frame.";

/// `client_info`.
pub(super) const CLIENT_INFO: &str = "\
    Report this harness's launch configuration: no_render flag, brp_port, mcp_port, \
    screenshots_dir, whether screenshots are available, and the offscreen target size \
    (headless). Call this FIRST on any session — it tells you which tools are meaningful here \
    (e.g. no_render clients have no screenshots and never load world visuals) and which port \
    each surface is on when testing several clients at once.";

/// `read_guide`.
pub(super) const READ_GUIDE: &str = "\
    Read the agent guides bundled with this MCP server: `playtest` (the headless playtesting \
    playbook: launch recipes, input mocking, screenshots, failure modes), `bugreport` \
    (bug-reporting skill), `agents` (harness architecture + invariants), `readme` (usage). Call \
    with no arguments first for an index of guides and their sections; then read the whole guide \
    or one section by number/title prefix (e.g. section \"6\" = Screenshots, \"12\" = \
    prototype_19 specifics, \"reporting\"). Read the playtest guide BEFORE driving the app \
    headlessly.";

/// `plan_check`.
pub(super) const PLAN_CHECK: &str = "\
    Pre-flight check a sequence of intended calls BEFORE sending them. `calls` is a list of BRP \
    method names (e.g. \"game/trigger\") or objects {\"method\": \"game/input\", \"params\": \
    {...}}. Returns per-call ok:true, or ok:false with the reason (unknown method; declared \
    precondition unmet — e.g. game/input requires an in-game local player, game/screenshot \
    requires rendering). Methods without a declared precondition report ok:true with \
    precondition:none — the harness can only vouch for what the host declared. Use this to plan \
    a multi-step flow and catch state-machine mistakes cheaply.";

/// `wait_until`.
pub(super) const WAIT_UNTIL: &str = "\
    Wait until the app reaches a state, polling server-side — ONE call instead of a \
    sleep/re-poll loop. source: game_state (the app's state snapshot) or game_ui (the UI dump). \
    Conditions (at least one): path+equals (dot-separated key path into the payload vs an \
    expected value, e.g. path \"game_state\" equals \"InGame\"), or — for game_ui — \
    text_contains (any node's text, case-insensitive). Polls every interval_ms (default 200) \
    until met or timeout_ms (default 10000) elapses; returns {met, attempts, elapsed_ms, last} \
    where last is the final payload (for game_ui it is already filtered to the matching nodes). \
    Prefer this over sleeping between calls.";

/// `click_node`.
pub(super) const CLICK_NODE: &str = "\
    Click a UI node by matching it in the game/ui dump: text_contains (case-insensitive \
    substring of the node's text — buttons aggregate their label), entity, or rect (exact \
    [x,y,w,h] from a previous dump). Exactly one selector. The flow executed server-side: dump \
    game/ui → match a CLICKABLE node → move_to its center → press Left → release Left → return \
    the POST-CLICK full game/ui dump (so you see the effect without another call). Fails with a \
    readable error when no clickable node matches (read game/ui and pick from the clickable \
    rows). step_delay_ms (default 50) spaces move→press→release so bevy's per-frame hover/click \
    processing sees each step.";

/// `input_sequence`.
pub(super) const INPUT_SEQUENCE: &str = "\
    Execute a SCRIPTED SEQUENCE of device-mock inputs with internal timing — one call instead of \
    a chain of keyboard_input/gamepad_input/mouse_input calls with waits. `steps`: each is a \
    device-mock call ({\"keyboard\": {\"key\": \"KeyW\", \"pressed\": true}} or {\"gamepad\": \
    {\"input\": \"button\", \"button\": \"South\", \"pressed\": true}} or {\"mouse\": \
    {\"input\": \"move_to\", \"x\": 640, \"y\": 400}}) or a wait ({\"ticks\": 60} — 60 frames ≈ \
    1 s at 60 Hz; tick_ms overrides). The full p19-style choreography (hold W, wait, jump, \
    release, turn) is one call. Level-triggered mocks stay held exactly as the sequence leaves \
    them — budget explicit releases. Total wait budget: 3600 ticks. Afterwards observe with \
    game_state or wait_until.";

/// `game_assert`.
pub(super) const GAME_ASSERT: &str = "\
    Assert expectations about the app's state/UI and get a compact pass/fail + mismatches (with \
    actuals) — write expectations instead of reading full dumps and reasoning over them. \
    `expectations`: each is {\"source\": \"game_state\"|\"game_ui\", \"path\": \
    \"dot.separated.key\" (into the payload), \"op\": \
    \"eq\"|\"ne\"|\"gt\"|\"gte\"|\"lt\"|\"lte\"|\"exists\"|\"text_contains\", \"value\": ...} — \
    text_contains (game_ui) checks any node's text, case-insensitive; path may be omitted when \
    op is text_contains. Numbers compare numerically. Returns {passed, passed_count, \
    failed_count, failures: [{expectation, actual}], payloads} where payloads holds the fetched \
    sources (game_state is small; game_ui is the full dump).";

/// `ui_tree`.
pub(super) const UI_TREE: &str = "\
    Dump the UI tree as an accessibility-tree-style list: every visible UI node's rect [x,y,w,h] \
    in the SAME screenshot pixel space game/mouse move_to consumes, its text (button labels), \
    and interaction/hover state. Read THIS to find what to click and where, then use mouse_input \
    move_to + button Left to click it. Much more reliable than estimating coordinates from the \
    screenshot image. Also useful to verify text rendered (the dump shows the string regardless \
    of font issues). Unchanged suppression: a re-read whose filtered node list is identical to \
    the previous one returns {unchanged: true, node_count, pointer} WITHOUT the nodes — pass \
    refresh:true to force a full dump. Filters: clickable_only (the find-the-button read), \
    text_contains (substring, case-insensitive).";

/// `gamepad_input`.
pub(super) const GAMEPAD_INPUT: &str = "\
    Mock a real gamepad's button/stick state directly, so it flows through the actual \
    binding/dead-zone/context resolution the game's input crate does for a human's controller — \
    unlike action-level mocks, this reaches UI navigation (menus, pause screens) too. `input`: \
    `button` (name one of the 19 standard GamepadButton names, `pressed` true/false — held until \
    you release it, like a real controller, not duration-based), `axis` (name one of the 6 \
    standard GamepadAxis names, `value` roughly -1..1), or `reset` (releases/zeros everything — \
    use this between unrelated test scenarios so a forgotten release doesn't linger). Example: \
    press Start to open a pause menu, then South to activate whatever's focused.";

/// `keyboard_input`.
pub(super) const KEYBOARD_INPUT: &str = "\
    Mock a real keyboard key, held until released — the same ButtonInput<KeyCode> resource the \
    game's input bindings read for a physical key. `key` is the exact Rust KeyCode variant name \
    (KeyW, KeyA..KeyZ, Digit0..Digit9, Escape, Space, Enter, Tab, ArrowUp/Down/Left/Right, \
    ShiftLeft/Right, ControlLeft/Right, AltLeft/Right, etc — every KeyCode variant works). \
    `pressed` true (default) or false. Or pass `reset: true` to release every held key.";

/// `mouse_input`.
pub(super) const MOUSE_INPUT: &str = "\
    Mock real mouse input — buttons, motion, absolute cursor position, and wheel — through both \
    the raw ButtonInput<MouseButton>/AccumulatedMouseMotion/AccumulatedMouseScroll resources the \
    game's input bindings read AND bevy_picking's real PointerInput event pipeline, so this can \
    click actual UI buttons (not just drive mouse-bound gameplay actions). `input`: `button` \
    (`button`: Left|Right|Middle|Back|Forward, `pressed` true/default or false — held until \
    released), `motion` (`dx`/`dy` relative delta, like a mouse-look turn), `move_to` (`x`/`y` \
    absolute position in the screenshot pixel space — use this to click something at a known \
    pixel from a screenshot or a game/ui dump), `wheel` (`x`/`y` scroll amount, `unit`: \
    Line|Pixel), `reset` (releases every button, zeros the accumulators). Level-triggered: \
    buttons stay held until you release or reset.";
