# Skill: Playtesting a Bevy app with the bevy_mcp_harness

> Note: file paths in these guides (`docs/agents/…`, `crates/client/…`) refer to the
> **bevy_mcp_harness repository**, not the app being tested — the guides are served from the
> harness binary itself.

Read this before driving an app as an agent. It is the distilled, battle-tested
playbook for launching a Bevy app headlessly, driving it through the QA tool API,
observing state, capturing what you see, and avoiding every trap hit so far.
Written for **any Bevy 0.20 project** that hosts `BevyMcpHarnessPlugin` (this
repository is the harness; `examples/headless.rs` is the reference fixture).
Supplements (does not replace) this repo's `AGENTS.md`.

Sections marked **[p19]** at the end collect the parts that are specific to
prototype_19 (the app this harness was extracted from): its launch flags, its
game flow, its server, and its documentation-system conventions. Everything else
applies to any Bevy app that hosts the plugin.

**Default observation method: data, not pixels** (§6) — understand the world
via `game/state`/`game/ui`/`find_entities`/`inspect`; screenshot only when asked or when the
thing under test is inherently visual. If the data surface is missing what you
need, report the API gap rather than falling back to screenshots.

**Default input method: gamepad** (§4) for UI navigation, because gamepad mocks
are discrete and level-triggered (no pixel coordinates, no timing races) and
they flow through the same binding resolution a human's controller does. Use
keyboard/mouse when the task explicitly targets them.

## 1. The processes

| Process | Binary | Ports |
|---|---|---|
| App under test (headless agent host) | the host binary with `BevyMcpHarnessPlugin` configured | MCP :15710 (configurable; bearer token) — the harness's only port, no BRP |
| Game server (if the game is client/server) | the host's server binary — it can host the harness too, on different ports | app-specific |
| You (the agent) | an MCP client (or a script speaking MCP with the token) | talks to the app's MCP port |

In this repository the app under test is `cargo run -q --example headless`
(render-less) or `cargo run -q --example headless -- --render` (rendered,
offscreen Vulkan). In a game repo it is whatever binary hosts the plugin.

Render-less hosting (`no_render: true` in `McpHarnessConfig`): everything in
this playbook works **except screenshots** — the render plugins (and the
wgpu/Vulkan instance) are absent, so no GPU driver is needed and CPU cost drops
by an order of magnitude. UI layout, `game/ui`, hover/clicks, input mocking are
identical (`bevy_ui`'s layout/picking is render-free logic; the harness's
`shim_camera_computed` feeds the camera values UI and `entities_on_screen` read
back from the render side). Default choice for gameplay/UI/logic fleets on small boxes; use a
rendered host when a check is inherently visual (§6).

## 1a. Host configurations — call `game/client_info` first

Every app reports its effective launch configuration via `game/client_info`
(mode flags, surface ports, `run_dir`, `screenshots_dir`, `target_size`, and `harness_version`: the
crate version for a released harness, `<unreleased>` for code ahead of the last release). **Call it before
anything else on a fresh session** — it tells you which tools are meaningful
here, without trusting whatever launch line someone else used.

| Composition | Configuration | Renders? | Screenshots? | Notes |
|---|---|---|---|---|
| Rendered headless | `offscreen: OffscreenMode::Owned(size)` | yes, into a shared offscreen texture | ✓ (crop, unchanged-suppression) | All cameras are retargeted into one texture; agent-cursor crosshair overlay is drawn into captures |
| **Render-less headless** | `no_render: true` (typically with `OffscreenMode::Owned` too) | **no** (no Vulkan needed at all) | ✗ clean error — use `game/ui` + `find_entities`/`inspect` | UI layout, `game/ui`, hover/clicks, input mocking all work; worlds/meshes never render |
| Windowed | neither (default `McpHarnessConfig`) | real window | ✓ primary window | OS cursor is visible (no crosshair overlay); `game/mouse` targets the window's pixel space |
| Fleet member | `--mcp-port N` (via `from_env`) | per above | ✓ (each run has its own folder) | Many instances, one machine (§8) |

Particularities worth remembering:

- CLI flags `--mcp-port N` / `--no-render` / `--no-listener` (and `--no-record` /
  `--replay <dir>` with the `record` feature, on by default: every run records unless
  `--no-record`) are read by
  `McpHarnessConfig::from_env` if the host opts into it. Reported flags in
  `game/client_info` are the **effective** ones — trust them over the launch
  line.
- In render-less mode `screenshots` returns a **descriptive error** — that is
  correct behavior; don't work around it, switch to a rendered host.
- The agent-cursor crosshair is drawn only when an offscreen target exists
  (windowed hosts show the real OS cursor).

## 1b. Build and environment

- Build first, and **verify the build actually succeeded**:

  ```sh
  cargo build --examples 2>&1 | grep -cE "^error"   # must print 0
  ```

  A failed build leaves the *previous* binary in place; rerunning then silently
  tests stale code. This bit us more than once.
- The harness is a normal dependency of the host app — there is no feature gate
  in the harness itself. **The host decides** whether player-facing builds
  include it (they never should: it is a cheat/debug surface, localhost bind only,
  behind a token).
- The host's asset setup is its own concern (Bevy's usual `AssetPlugin` rules);
  nothing here needs special env vars.

## 2. Launch / teardown recipe

```sh
LOG=/tmp/bevy-playtest; mkdir -p "$LOG"   # the redirects below fail if it's missing
pkill -x <app-binary> 2>/dev/null; sleep 1
ss -tlnp | grep -E ":15710"                 # harness port free?

# app under test — put a hard lifetime on it (timeout N) and keep N big enough
# for the whole test; a dead app answers with connection-refused (silent with -s).
# Give it a token you know (otherwise read mcp_harness/mcp_token):
export BEVY_MCP_HARNESS_TOKEN=$(head -c 24 /dev/urandom | base64)
(timeout 300 cargo run -q --example headless > "$LOG/app.log" 2>&1 &)
sleep 5

# sanity: the MCP server must have come up
grep -i "mcp tool server listening" "$LOG/app.log"
```

Hard rules learned the hard way:

- **Never `pkill -f <partial-path>`** — the pattern can match your *own shell's*
  command line and kills the test command itself (no output, no log file). Use
  `pkill -x <exact-binary-name>`.
- **Stale processes hold :15710.** Worse, a stale *old* process makes the
  port-based ready check pass while your freshly launched instance fails its own
  MCP bind (`AddrInUse` in its log) — so your calls hit the **old binary** and
  "your change did nothing". Always teardown first, verify with `ss`, and grep
  the fresh log for the MCP listening line.
- A background job of a non-interactive shell starts with SIGINT *ignored*: bevy logs
  "Skipping installing `Ctrl+C` handler" and SIGINT won't stop it. Stop it with SIGTERM,
  or restore SIGINT in the launcher when a clean exit matters (a recorded session's last
  lines).
- `timeout N` kills the app at N seconds wall-clock *including your thinking
  time between tool calls*. Budget generously; restart if it expires mid-test.
- Restart the app between test rounds unless you specifically want to test
  against existing state.

## 3. The tool API surface

**Identify first**: `identify {"model": "<the model you are, e.g. claude-opus-5-5>",
"harness": "<the agent harness running you: Claude Code, Codex, Antigravity, OpenCode, OMP, …>"}`
(and `"label"` when several agents play at once). Every other tool refuses until you have,
and the run's record names you on every call you make.

**MCP sessions start with 13 core tools** (`identify`, `client_info`, `game_state`, `ui_tree`,
`screenshot`, `click_node`, `keyboard_input`, `type_text`, `mouse_input`, `wait_until`,
`logs`, `read_guide`, `enable_tools`) plus the host's own. The rest come in groups:
`enable_tools {"groups":["scene"]}` lists them (the server notifies the client that the
tool list changed) — `scene` (`cameras`, `entities_on_screen`, `click_entity`, `aim_at`),
`world` (`find_entities`, `inspect`), `time` (`time_control`,
`step_frames`), `input` (`gamepad_input`, `input_sequence`), `checks` (`game_assert`,
`plan_check`), `report` (`annotate`, `utc_now`), `human` (`post_instructions`,
`read_notes`, `wait_for_human` — §9a), or `all`. `enable_tools {}` describes the groups without adding any. An
unlisted tool can still be called by name — a client that never refreshes its list loses
nothing but the schema.

Every tool calls one of the harness's methods (`game/*`), which run inside the game's
frame; **MCP is the only way in** — the harness has no BRP (ADR 0020). From a script, speak
MCP: `initialize`, then `tools/call`, each request with `Authorization: Bearer <token>` and
the `Mcp-Session-Id` from `initialize` (AGENTS.md "Commands" has the curl recipe).

The methods (the host may register more — §11), with the tool that calls each:

| Method | Params | Effect |
|---|---|---|
| `game/state` | — | The **host-registered** state snapshot (app state, player position/health, whatever the game exposes). Without a hook, a default one: `{states: {Phase: "Playing"}, resources: {Score: 0}}` — every registered `State<T>` and the game's reflected resources (engine types left out, 24 at most, large values elided). Empty when the game reflects nothing — a host-app gap, not a harness bug |
| `game/logs` (MCP `logs`) | `{"level":"warn"\|"error"\|"info"\|"debug"\|"trace", "contains":"…", "target":"my_game", "since":<seq>, "limit":50}` all optional | The game's log since this client last asked (warn and up by default): `{entries:[{seq, frame, level, target, message}], next, omitted, missed}`. `frame` is the `FrameCount` when it was logged; `missed` counts entries that fell out of the 2000-entry ring before being read; `since` re-reads from a sequence number. Needs the host to pass `bevy_mcp_harness::log_capture_layer` as `LogPlugin::custom_layer` — the error says so otherwise. Read it whenever something looks wrong: a game that `warn!`s explains itself |
| `game/client_info` | — | This host's effective launch configuration: `no_render`, ports, `run_dir`, `screenshots_dir`, `screenshots_available`, offscreen `target_size`. Call first on a fresh session |
| `game/cameras` | — | Lists camera entities with their **world** poses, order, and `parent` (a camera attached to a player body: move the parent) — the ids `game/screenshot {"camera": <id>}` accepts |
| `game/screenshot` | `{"label":"..."}`, `{"crop":[x,y,w,h]}`, `{"camera":<id>}`, `{"max_dimension":640}`, `{"debug_view":"depth"\|"normals"\|"motion_vectors"\|"wireframe"\|"ids"\|...}`, `{"marks":true}` optional | Async capture; the file written into the configured screenshots dir is **always the full-resolution, uncropped frame** (persistent, never consumed — the human-browsable record, and the thing to annotate/embed in reports: coordinate tables map onto it 1:1). `crop` and `max_dimension` shape only the **served view** (`png_base64` — what you look at): `crop` saves only that sub-rect — same pixel space as `game/ui` rects — and `max_dimension` downscales the view's long edge (aspect preserved) — ~640 for overview checks costs ~4× fewer vision tokens; `crop` is applied before the resize so a cropped region keeps full effective resolution. `debug_view` renders debug overlays into the capture: `depth` / `normals` / `motion_vectors` / `wireframe` / `deferred*` / `depth_pyramid` (the `render_debug` feature), `physics` (Avian3D collider wireframes; the `physics_debug` feature) — the overlay + its prepass pipelines are applied deferred (a few warm-up frames) so the debug view appears on the FIRST capture; the camera restores after. `marks: true` numbers the on-screen entities (nearest first) and the clickable UI nodes on the served view — a coloured box per element with its number tagged above it — and the poll answers a `marks` table `[{mark, kind: "entity"\|"ui", entity, name/text, center, rect}]` (60 at most): point at "mark 4" instead of estimating coordinates, then `click_entity`/`click_node` it by `entity`. The file on disk stays unmarked |
| `game/screenshot/get` | `{"path":"<from game/screenshot>"}`, `{"refresh":true}` optional | `{"ready":true,"png_base64":...,"path":...,"state":{...game/state...},"entities":[...],"alignment":{...}}` for the capture named by `path` (default: the most recent request's capture — pass `path` so a poll can never be answered with the previous capture while the new one encodes; `ready:false` until that file exists). The `state` is sampled at poll time, so every capture arrives with its ground truth attached — never OCR the HUD. `entities` is the per-frame entity-projection table (same as `game/entities_on_screen`, but for the captured frame). `alignment` says how the coordinate tables map onto the file (`png_size` — always the full-res capture, 1:1) and onto the served view (`view.coordinate_scale`, `view.crop`, `view.size`). The same payload is written to a `<capture>.json` sidecar next to the PNG, so the record is self-contained for post-hoc annotation. If the served view (after crop/downscale) is byte-identical to the last image served in full, responds `{"ready":true,"unchanged":true,"path","state","entities","alignment"}` WITHOUT `png_base64` — don't re-request; read the state (`refresh:true` forces the image). A crop or downscale of an unchanged frame is a new view and is served. The MCP `screenshot` tool returns all of this as a JSON text block followed by the image (text only when `unchanged`) |
| `game/ui` | `{"clickable_only":true}`, `{"text_contains":"Play"}`, `{"refresh":true}` optional | Accessibility-tree-style UI dump: every visible UI node's `rect` `[x,y,w,h]` **in the same pixel space `game/mouse move_to` consumes** — the *visible* part: a row inside a scroll area is cut to it (`clipped: true`), and rows scrolled out of view are absent (scroll with `game/mouse` `wheel` to reveal them). Per row: its text (button labels), `clickable: true` on interactive nodes (classic `Interaction` holders and every `bevy_ui_widgets` widget), widget state — `name` (the entity's `Name`), `role` (`Button`, `CheckBox`, `Slider`, `TextInput`, …), `value` (a text field's contents, a slider's number), `checked`, `focused`, `disabled` —, `interaction` (`Pressed`\|`Hovered`\|`Idle`; driven by the harness on the offscreen target too), `pointer_hovered`, the hovered-entity set, and the mocked pointer's position. Back-to-front render order. Read this to decide *what to click and where* — and crop screenshots to these rects — instead of estimating from pixels. **Unchanged suppression and diffs**: a re-read whose filtered node list is identical to the previous one answers `{unchanged: true, node_count, pointer, hovered_entities}` WITHOUT `nodes`; one that changed answers `{diff: {added, removed, changed}, node_count, …}` when that is smaller than the list — `changed` and `added` are whole rows, `removed` entity ids, each added row has `after` (the row it follows; `null` = first). Re-reads after inputs are cheap; pass `refresh: true` to force a full dump (e.g. after losing the earlier one to context compaction). The previous dump is remembered per MCP session and per filter. Filters: `clickable_only` is the find-the-button read; `text_contains` matches text or value, case-insensitively |
| `game/gamepad` | see §4a | Device-level gamepad mock (buttons/axes); drives UI navigation |
| `game/keyboard` | see §4b | Device-level keyboard mock: injected `KeyboardInput` messages → `ButtonInput<KeyCode>`/`ButtonInput<Key>`, `just_pressed` included; a held Shift applies (US layout) |
| `game/type` (MCP `type_text`) | `{"text":"Bob 7!\n"}` | Types a whole string (≤ 2000 characters) as the key presses that produce it — Shift for capitals and `!@#…`, `\n` Enter, `\t` Tab, `\b` Backspace — all in one frame, each key's `just_pressed` once. Focus the field first (`click_node`); clear it with `\b`s |
| `game/find` / `game/inspect` (MCP `find_entities` / `inspect`) | see §5; `inspect` takes `component` + `path` for one value | The reflected world by **short** type names: find entities, read components/resources. Reading only: nothing writes the world |
| `game/time` (MCP `time_control`, `step_frames`) | see §4d | Pause / resume / speed for game time, and exact frame steps with held keys, scripted inputs, recorded values and a stop condition |
| `game/entities_on_screen` also | — | answers the camera's `viewport` `[x,y,w,h]` (physical pixels) |
| `game/mouse` | see §4b | Device-level mouse mock: buttons, `move_to`, relative motion, wheel; drives real UI clicks through `bevy_picking` |
| `click_node` (MCP only) | `{"text_contains":"Connect"}` or `{"entity":…}` or `{"rect":[…]}` — exactly one | **Compound UI click — one call instead of the dump/move/press/release/re-dump sequence.** Server-side: dump `game/ui` → match a CLICKABLE node (`text_contains` is a case-insensitive substring of the node's aggregated text, its `value`, or its `name` — `"name_field"` finds an empty text field) → `move_to` its center → **check the pointer is over that node** (an overlay or modal on top makes the call fail, naming what covers it — nothing is pressed) → press Left → release Left (spaced `step_delay_ms`, default 50) → return the **post-click full `game/ui` dump**. Fails readably when no clickable node matches (a row scrolled out of view doesn't: scroll first). Follow with a `wait_until` for the transition the click should cause (UI state may settle a frame or two after the returned dump) |
| `wait_until` (MCP only) | `{"source":"game_state"\|"game_ui", "path":"game_state", "equals":"InGame", "timeout_ms":10000, "interval_ms":200}`, `{"source":"game_ui","text_contains":"Paused"}`, or `{"source":"world", "entity":<id>, "component":"Transform", "path":".translation.x", "op":"gt", "equals":100, "max_frames":120}` (or `"resource":"Score"`) | **Server-side polling with a timeout — one call instead of a sleep/re-poll loop.** Polls the chosen payload every `interval_ms` until a condition is met or `timeout_ms` elapses; returns `{met, attempts, elapsed_ms, last}` where `last` is the final payload (for `game_ui` already filtered to matching nodes). Conditions: `path` + `equals` (dot-separated key path into the payload; numbers compare numerically), or `text_contains` for `game_ui`. Always prefer this over sleeping between calls — the connect→play→InGame transition is one `wait_until`, not a blind sleep. `source: "world"` waits on one reflected value (a reflect `path`, `op` = `eq`/`ne`/`gt`/`gte`/`lt`/`lte`); with `max_frames` it steps the paused game frame by frame and stops on the frame the condition holds — `{met, frames, last}`, exact and independent of wall-clock speed |
| `click_entity` (MCP, group `scene`) | `{"name":"blue_orb"}` or `{"entity":<id>}`, `"button"`, `"skip_hover_check"` | Click a 2D/3D object: finds it in `entities_on_screen`, moves the pointer to its center (then to points around it), and presses only where **bevy_picking hovers that entity** — a UI node in front (a crosshair, a HUD panel) is named in the error, nothing pressed. Needs the game's picking backend (`MeshPickingPlugin`, sprite picking); `skip_hover_check: true` clicks the center regardless. Returns `{clicked, entity, at, state}` |
| `aim_at` (MCP, group `scene`) | `{"name":"target_1"}` or `{"entity":<id>}`, `"tolerance_px":4`, `"max_moves":10`, `"counts_per_px":[gx,gy]` | Mouse-look aiming, closed loop: relative motion, 3 frames, re-project, correct. Probes the gain (motion counts per pixel) per axis, then corrects by secant; returns `{centered, error_px, moves, counts_per_px, target}` — pass `counts_per_px` back on the next call to skip the probe. Pause first for exact results (it steps frames while paused) |
| `game/entities_on_screen` (MCP `entities_on_screen`; `game/cameras` is MCP `cameras`) | `{"camera":<id>}` optional | Projects all visible `Aabb` entities through a camera into screenspace (physical pixels, the screenshot's space). Default camera: the topmost active 3D camera on the capture target — never the harness's own UI camera; the screenshot `entities` table uses the same one. Returns `{entity, name, center: [x,y], bounding_box: [x,y,w,h], depth}` per entity, sorted by depth (nearest first). Lets the agent correlate pixels on a screenshot to entity ids without OCR. Also embedded in `game/screenshot/get` responses |
| `game/annotate` + `game/annotate/get` (MCP `annotate`, group `report`) | `{"svg":"<rect x='{{e:enemy_0.x}}' …/>", "path":<capture>, "label":"annotated"}`; poll `{"path":<result>, "max_dimension", "crop"}` | Draws a checked SVG subset, positioned by anchors into the capture's sidecar tables, onto a copy of a capture: `<capture>-<label>.png` (+ the drawn `.svg`). The poll answers `ready:false` while it renders off-thread, then the image (view-shaped), `size` and `warnings` (text past an edge, or past the panel behind it). See §6a |
| `utc_now` (MCP only, group `report`) | — | The current date and time in UTC from the game process's clock: `{utc: "2026-12-16 14:05:09 UTC", iso8601, unix_secs}`. For report dates and stamps when you have no shell — and instead of ever writing a time by hand. See §6a, §9 |
| `plan_check` | `{"calls":["game/trigger",{"method":"game/input","params":{...}}]}` | Pre-flight check an intended call sequence: per-call `ok`/`reason` against **declared preconditions** (unknown methods reported with the registered list). Methods without a declared precondition report `ok: true, precondition: "none"` — the harness vouches only for what the host declared. See §10 step 6 |
| `game/note` / `game/notes` (feature `record`; MCP `read_notes`) | `{"text":"…","entities":[ids],"capture":"<path>","picked":[sidecar ids],"at":[x,y],"run":"<folder>"}` / `{"from":"human"\|"agent"\|"all"}` | Notes attached to a run, a capture or entities in a capture (`about`), with snapshots of live entities; `notes` answers what this session hasn't read yet. See §9a |
| `game/panel` (feature `overlay`; MCP `post_instructions`) | `{"markup":"…","format":"markdown"}`, `{}`, `{"clear":true}` | Your panel in the person's playtest overlay. See §9a |
| `game_assert` (MCP only) | `{"expectations":[{"source":"game_state","path":"hit_points","op":"eq","value":100},{"source":"game_ui","text_contains":"Paused"}]}` | **Declarative verification — write expectations instead of reading full dumps and reasoning over them.** ops: `eq`/`ne`/`gt`/`gte`/`lt`/`lte` (numeric-lenient) over a `path` into the payload, `exists`, and `text_contains` (game_ui, case-insensitive). Returns `{passed, passed_count, failed_count, failures: [{expectation, actual}], payloads}` — only the mismatches come back with actuals, so verification is one compact call. Pairs with `plan_check` (plan says "this should work"; assert says "it did") and `wait_until` (wait for it, then assert it) |

Bevy's own `world.*` methods (BRP) are not part of the harness. A host that adds
`bevy_remote` itself has them on its own BRP port — the host's surface, not this one.

## 4. Input injection semantics

**Prefer gamepad-style input for UI navigation** — gamepad mocks are discrete,
level-triggered presses (hold/release — no pixel coordinates, no analog
calibration, no timing races like a mouse click's press/release pair), and they
flow through the app input crate's *real* binding resolution exactly like a
human's controller. Reach for `game/mouse`/`game/keyboard` when the task
explicitly targets those devices — §4b documents their extra gotchas.

Device-level mocks are the only kind in this crate: `game/gamepad` mocks a real
gamepad's button/axis state (`bevy_input::gamepad::Gamepad` on a synthetic,
lazily-spawned entity — created on first use, not at boot), `game/keyboard`
and `game/mouse` inject the `KeyboardInput`/`MouseButtonInput` messages winit
would send (so `ButtonInput` state, `just_pressed` included, comes from bevy's
own input systems), and `game/mouse` drives cursor motion/position through
`bevy_picking`'s own event pipeline. The
point of device-level mocking: the value flows through the app input crate's
*real* binding resolution — dead zones, which context currently owns a shared
physical input, per-context device selection — exactly like a human's
controller. This is what makes UI navigation testable at all.

Gamepad state is **level-triggered, not duration-based** — a button/axis you set
stays exactly as you left it until you explicitly change it again, matching a
real controller. Budget an explicit release call for everything you press, or
use `{"input":"reset"}` once you're done with a scenario.

```sh
# press and release, like a human
{"input":"button","button":"South","pressed":true}
{"input":"button","button":"South","pressed":false}

# axes: roughly -1.0..1.0, e.g. left stick forward
{"input":"axis","axis":"LeftStickY","value":1.0}

# release/zero everything in one call — cheap insurance against a forgotten
# release leaving something stuck for the rest of the session; reach for this
# between unrelated test scenarios
{"input":"reset"}
```

Standard button names (19, matches `GamepadButton`, `Other(u8)` not exposed):
`South`, `East`, `North`, `West`, `C`, `Z`, `LeftTrigger`, `LeftTrigger2`,
`RightTrigger`, `RightTrigger2`, `Select`, `Start`, `Mode`, `LeftThumb`,
`RightThumb`, `DPadUp`, `DPadDown`, `DPadLeft`, `DPadRight`. Standard axis names
(6, matches `GamepadAxis`): `LeftStickX`, `LeftStickY`, `LeftZ`, `RightStickX`,
`RightStickY`, `RightZ`.

**The trap behind the gamepad mock's design**: input crates' gamepad-button
readers (bevy_enhanced_input 0.26 confirmed) call `Gamepad::get`, which reads the
**`analog`** field; bevy-idiomatic game code calls `Gamepad::pressed`/
`just_pressed`, which read **`digital`**. A mock that writes only one of them
works for one kind of consumer and silently does nothing for the other (an
early `digital_mut().press()` version never opened a bevy_enhanced_input pause
menu; the later analog-only version never fired `Gamepad::just_pressed`).
`game/gamepad` therefore injects `RawGamepadEvent`s — what `bevy_gilrs` sends for
a physical pad — and bevy's own `gamepad_event_processing_system` sets both maps
plus the edges, with the dead zones of the pad's `GamepadSettings`. Don't "fix"
it to write either map directly.

**A UI element only reacts if the app made it interactive**: a classic
`Interaction` component (bevy's old `Button` requires one), a `bevy_ui_widgets`
widget (`Button`, `Checkbox`, `Slider`, `TextInput`, … — they carry an
accessibility role), or the host's `clickable` convention. A node with none of
these is invisible to confirm/hover logic even when it renders — check
`game/ui`'s `clickable` flag before blaming input mocking. A text field also
needs a `TabIndex` to take focus on click: `focused` stays absent otherwise, and
typing goes nowhere (a game bug worth reporting).

## 4a. Seeing focus and driving navigation

Typical headless navigation loop: press a direction (e.g. `DPadUp`), release it,
re-read `game/ui` to see which row the focus moved to, then press the confirm
button (`South` is the near-universal confirm). Focused elements commonly draw a
focus ring (`bevy_ui::Outline`) — `find_entities {"with":["Outline"]}` finds the
focused element if the app draws one (and `game/ui` marks it `focused` for widgets).

Whether a gamepad press moves focus depends on the app's bindings (bevy
has `bevy_ui::FocusPolicy`, directional-navigation helpers, and input-crate
`UiNavigate`-style actions; bevy's `bevy_ui::widget::Button` + `Interaction`
pair is the minimum). If nothing moves: check with `inspect` what actions/bindings the
app registered — this is an app-side gap, not a harness one. **[p19]**: the
prototype binds `Cardinal::dpad()` to `UiNavigate` octants and South/Enter to
`UiConfirm`, so DPad + South drive every menu — details in §12.

## 4b. Keyboard + mouse (`game/keyboard`, `game/mouse`) — real UI clicks too

```sh
# hold W through the actual KeyCode binding, then release
{"key":"KeyW","pressed":true}
{"key":"KeyW","pressed":false}

# release every held key
{"reset":true}
```

`key` is the exact Rust `KeyCode` variant name (`KeyW`, `Digit1`, `Escape`,
`Space`, `Enter`, `Tab`, `ArrowUp`, `ShiftLeft`, `ControlLeft`, …) — deserialized
directly via `KeyCode`'s own `serde` impl (the harness enables bevy's
`serialize` feature), so every one of Bevy's 160+ variants works, not a
hand-picked subset. Level-triggered like `game/gamepad`, not duration-based —
budget a release call, or use `{"reset":true}`.

**Edge-triggered consumers work** (`just_pressed`/`just_released` — a console
toggle on backtick, jump, pause on Escape). The mock injects the `KeyboardInput`
message winit would send; bevy's `keyboard_input_system` applies it on the next
frame's `PreUpdate`, so `Update` systems see the edge for exactly one frame.
(Before review_0001 A01 the mock wrote `ButtonInput` directly after `Last`,
and the next frame's `clear()` wiped `just_pressed` before any reader ran —
prototype_19 playtest 0021 F2.) A press and a release sent in the same frame (an
`input_sequence` tap with no `ticks` between) read as `just_pressed` *and*
`just_released` with `pressed` false — as for a very fast physical tap; put
`{"ticks":2}` between them when the consumer polls `pressed`. The message also
carries a US-layout logical key and text (`KeyA` → `"a"`, `Digit1` → `"1"`,
`Space` → `" "`, `Slash` → `"/"`), so text inputs reading `KeyboardInput` receive
characters; a held Shift applies (`ShiftLeft`+`KeyA` types `"A"`, `Digit1` →
`"!"`) — no other modifiers. To enter text, `type_text` does all of this for a
whole string.

`game/mouse` is discriminated by `input`:

```sh
# move the cursor to an absolute pixel position — the SAME space game/screenshot
# captures (offscreen target, or the primary window when there is one), so you
# can click exactly what you see in a screenshot. Read the target's rect off
# `game/ui` (its rects are in this exact space) rather than estimating from pixels.
{"input":"move_to","x":640,"y":400}

# press then release Left — this is a REAL click: it injects a
# MouseButtonInput message (→ ButtonInput<MouseButton>, just_pressed included,
# for mouse-bound gameplay actions) AND fires a
# bevy_picking PointerInput on the pointer bevy_picking's own
# spawn_mouse_pointer already spawns at Startup (headless or not) — so it
# actually clicks whatever UI node is under the cursor, through the real
# hit-testing pipeline, not a shortcut
{"input":"button","button":"Left","pressed":true}
{"input":"button","button":"Left","pressed":false}

# relative motion (mouse-look) — dx/dy, like a real MouseMotion delta
{"input":"motion","dx":200,"dy":0}

# scroll wheel
{"input":"wheel","x":0,"y":1,"unit":"Line"}

# release all buttons + zero motion/scroll accumulators (does not recenter
# the cursor)
{"input":"reset"}
```

Button names: `Left`, `Right`, `Middle`, `Back`, `Forward` (matches
`MouseButton`). `Back`/`Forward` reach `ButtonInput` only (no picking
equivalent). Wheel `unit` is `Line` (default) or `Pixel`.

**Verified live** (prototype_19, playtest 0022): clicking a menu button at its
`game/ui` rect transitioned the app's game state; hovering shows the hovered
state in `game/ui` rows; the whole click → hit-test → signal/Interaction
pipeline is the real one.

**Clicking the world (mesh/sprite picking, `ViewportNode`s) on a headless
host needs a primary `Window` entity.** UI clicks work without one (the UI
backend hit-tests nodes directly), but bevy_picking 0.20's ray backends
don't: `RayMap::repopulate` only casts a ray when
`Location::is_in_viewport` passes, and that returns `false` whenever
`primary_window.single()` fails — before it even compares the pointer's
target with the camera's, so an image target (the offscreen texture, or a
`ViewportNode`'s forwarded pointer) never gets a ray. Symptom: `move_to` and
`button` calls succeed, `game/ui` shows the hover, but no `Pointer<…>` event
ever reaches a mesh (`RayMap` stays empty for every pointer). Fix, in the
host's headless composition: give `WindowPlugin` a primary window. Without
winit it never gets a native handle (`RawHandleWrapper`), so the renderer
never extracts it, and the harness still targets the offscreen texture:

```rust
.set(bevy::window::WindowPlugin {
    // A Window entity with no OS window behind it: bevy_picking's ray
    // casting requires a primary window even for image targets.
    primary_window: Some(Window::default()),
    exit_condition: ExitCondition::DontExit,
    ..default()
})
```

`examples/headless.rs --render` composes this way. **Verified live**
(bevy_markup's `canvas` example, offscreen, 2026-11-09): with
`primary_window: None` a drag over a 3D portrait did nothing; with the
window it turned the model through mesh picking, and a click changed its
armor.

**The gotcha that cost real debugging time, same shape as the gamepad
analog/digital one**: `AccumulatedMouseMotion`/`AccumulatedMouseScroll` cannot
be set with a direct `world.insert_resource(...)` — Bevy's own
`accumulate_mouse_motion_system`/`accumulate_mouse_scroll_system` unconditionally
overwrite them from `MouseMotion`/`MouseWheel` **events** every single frame
(their own doc comments say "reset to zero every frame"), so a direct write is
silently wiped before any input crate's reader ever observes it — confirmed
live: look yaw stayed exactly `0.0` after a `dx:200` motion call with the
resource-write approach, no error anywhere. `game/mouse` instead writes real
`MouseMotion`/`MouseWheel` events (`world.write_message(...)`), letting those
systems compute the accumulated value on their own schedule, same as a real
winit event would. Don't "fix" it back to a direct resource write on a future
refactor.

## 4c. Real desktop-window testing (no offscreen target) — synthetic OS input quirks

Everything above mocks input at the ECS level: no real window, no real OS input
device. Sometimes you need the *other* thing — a real windowed app driven by
genuine synthetic OS input (a real uinput/Wayland device, indistinguishable from
actual hardware to the app) — e.g. to close the loop on something ECS-level
mocking can't test: OS-level behaviour (window focus, IME composition, key
repeat, layouts and modifiers producing text). The
harness's tools work identically in a windowed host —
`game/state`, `game/screenshot` (falls back to the primary window when no
offscreen target exists), `game/keyboard`/`game/gamepad`, the world tools;
`game/mouse` targets the window's pixel space (physical pixels, like the
screenshot, on any display scale).

**A person may be playing the same window.** The demo games open a window by
default, and a person can play it with their own keyboard and mouse while you
drive it. You share one pointer and one set of keys and buttons: their mouse
over the window moves your pointer, and their key presses mix with your held
keys. So a `step_frames` recording can include moves you didn't make, and
`click_node`/`click_entity` can refuse because the pointer moved after they
placed it (retry). `time_control` pauses their game too: resume it when you're
done. When a result doesn't add up, check `logs` for events you didn't cause
before deciding it's a bug.

This section was learned on a real Sway (wlroots) session with two monitors;
take the specifics with a grain of salt on a different compositor, but the
*shape* of each gotcha (especially the acceleration one) is likely to recur
anywhere.

**Tool availability, this compositor**: `xdotool` **does not work at all** —
it's X11/XWayland-only, and a native Wayland surface isn't found by
`xdotool search --name ...`. `wtype` (the Wayland virtual-keyboard-protocol
tool) installed and ran with no error, but its key events **never reached the
app** — no visible effect, not even a console toggle — despite the window
holding real compositor keyboard focus (confirmed via `swaymsg -t get_tree`'s
`focused: true`). Wasn't root-caused (compositor config restricting the
virtual-keyboard protocol to specific clients is one guess). **`ydotool` is the
one that reliably works** — don't burn time on `wtype` first if it's not
already known-working on the target compositor.

`ydotool` needs setup, all one-time per session:
```sh
# ydotoold needs /dev/uinput access — check for an existing ACL first
getfacl /dev/uinput   # if it grants your user rw, no sudo needed at all
ydotoold --socket-path=/tmp/.ydotool_socket --socket-own=$(id -u):$(id -g) &
disown
export YDOTOOL_SOCKET=/tmp/.ydotool_socket   # needed by every ydotool call after this
```
`ydotool key <code>:1 <code>:0` (press+release) and `ydotool key <code>:1`/
`<code>:0` (hold/release separately) take raw Linux keycodes from
`/usr/include/linux/input-event-codes.h` (`KEY_W`=17, `KEY_ENTER`=28,
`KEY_ESC`=1, `KEY_UP`=103, `KEY_DOWN`=108, `KEY_GRAVE`=41, …) — not X11
keysyms, not the `KeyCode` names `game/keyboard` uses. `ydotool click <mask>`
buttons are **bit-flag hex**, not plain enum values — read the mask, don't
guess: `0x00` alone means "left button, do nothing" (down bit *and* up bit
both unset — a real, easy-to-make mistake, confirmed by testing: it compiles/
runs/exits 0 and produces literally no click at all); `0xC0` is a real
down-then-up left click; `0x40`/`0x80` are down-only/up-only (for a deliberate
held-drag). Mouse movement (`ydotool mousemove`) is **relative-only on this
compositor** — checking `cat /sys/class/input/eventNN/device/uevent` for the
`ydotoold virtual device` node showed `EV=7` (SYN|KEY|REL, no ABS bit at all),
meaning `--absolute` isn't backed by real absolute positioning hardware and is
at best a software approximation on top of relative deltas — don't trust it
for pixel-accurate targeting.

**The real gotcha, the one that cost the most time**: `ydotool mousemove`'s
relative deltas get warped by **libinput pointer acceleration** by default
("adaptive" profile) — a single large synthetic jump (e.g. "move by 900px to
reach a button") does not land 900px away, because acceleration curves are
tuned for continuous human motion, not one instantaneous synthetic delta.
Confirmed by testing: an absolute-feeling two-step move (pin to a corner with
a huge relative jump, then move by the exact target offset) landed wildly off
target with acceleration on, then landed pixel-exact once acceleration was
disabled. Fix, **per input device**, no restart needed:
```sh
swaymsg input "9011:26214:ydotoold_virtual_device" accel_profile flat
swaymsg input "9011:26214:ydotoold_virtual_device" pointer_accel 0
```
(get the exact device identifier from `swaymsg -t get_seats`, under
`ydotoold virtual device` — the vendor:product pair shown above is what that
session's `ydotoold` happened to register as, not guaranteed stable). With
acceleration flat, the pin-then-move-by-exact-delta pattern is reliable:
```sh
ydotool mousemove -x -5000 -y -5000   # slams into the top-left corner (0,0), any compositor clamps this
ydotool mousemove -x <target_x> -y <target_y>   # now a true relative delta from a known origin
```
**Re-pin before every click**, don't reuse a previously-computed origin — the
compositor's cursor-position bookkeeping does not appear to survive every
cursor-lock/unlock transition cleanly (e.g. an FPS game grabbing the cursor for
camera-look, then releasing it for a menu); a move that worked right after
pinning silently no-op'd once the cursor had been locked and unlocked again in
between, even with acceleration still flat. When in doubt, take a fresh
`grim -o <output>` screenshot and re-derive the cursor's actual last-known
position from the image rather than trusting your last computed target.

**Confirm target pixel coordinates from a *real* screenshot of the *actual*
resolution**, not a guess scaled from a downsampled preview — a rendered chat
image's stated "displayed at WxH, multiply by N" note is for *your* viewing
math only; once you load the actual PNG file (`PIL.Image.open(...)`), its
`.size` **is already the real resolution** — multiplying by the display
scale factor *again* on top of that is a real, easy mistake (confirmed by
testing: sampled the wrong pixels searching for a button, found nothing,
before realizing the file was already full-res). `grim -o <output-name>`
(`swaymsg -t get_outputs` for the name, e.g. `DP-2`) grabs the *whole
desktop*, not just the app window — use it whenever you need to see the
**real OS cursor** (a real screenshot shows the actual system cursor arrow;
`game/screenshot`'s in-app capture does not, since the cursor is
compositor-side, not part of the rendered frame) or confirm a window's actual
on-screen position/size (`swaymsg -t get_tree`, cross-checked against
`swaymsg -t get_outputs` for the output's own origin offset if there's more
than one monitor — a window's own `rect`/`geometry` is relative to its output,
not the global compositor space, unless that output happens to sit at `(0,0)`).

## 4d. Real-time play: pause and step frames

A real-time game doesn't wait for you: by the time a screenshot has been looked
at, the enemy has moved. Stop the clock instead:

- `time_control {"action":"pause"}` freezes game time (`Time<Virtual>`): movement,
  timers, physics and animation that use `Time` stop. UI, input and rendering keep
  running, so you can still read `game/ui`, take screenshots and click menus.
  `{"action":"speed","speed":0.25}` slows the game down instead; `resume` and
  `status` do what they say.
- `step_frames {"frames":30,"hold_keys":["KeyD"],"screenshot":true}` advances
  **exactly** 30 frames of 1/60 s each (`frame_ms` to change it) with D held, then
  pauses again and returns the new `game_state` (and the frame). Same steps,
  same result: a jump can be timed to the frame, and a dodge between two enemies
  worked out step by step, tool-assisted-speedrun style.
- **Scripted input**: `"inputs": [{"frame":0,"keyboard":{"key":"Space"}},
  {"frame":4,"keyboard":{"key":"Space","pressed":false}},
  {"frame":6,"mouse":{"input":"button","button":"Left"}}]` — each entry is one
  `keyboard`/`mouse`/`gamepad` call (the same params as those tools), applied so the
  game sees it on exactly that frame. A jump held for 4 frames is one call.
  Everything is validated before the first frame runs.
- **Recording**: `"record": [{"entity":<id>,"component":"Transform","path":".translation.y"},
  {"resource":"Score","path":""}]` (≤ 16) answers `recorded: [{…, values: [v0, v1, …]}]`
  — the value before the step and after each frame. A jump arc, a cooldown or an
  acceleration curve in one call, without a screenshot.
- **Stop condition**: `"until": {"resource":"State<Phase>","value":"GameOver"}` or
  `{"entity":…,"component":…,"path":…,"op":"gt","value":100}` ends the step on the
  first frame it holds (`stopped_by: "until"`, `stepped` = frames run) — "how many
  frames until I land", "does the enemy reach me before the door closes".
  `stopped_by` is `frames`, `until` or `cancelled` (a pause or resume mid-step).
- Mouse look and clicks while paused apply on the next stepped frame:
  `mouse_input {"input":"motion","dx":…}` then `step_frames {"frames":1}`.
  To aim at something, `aim_at {"name":"target_1"}` closes the loop for you
  (enable the `scene` group); `click_entity` clicks a 2D/3D object, checking that
  picking really hovers it first (examples/fps_3d.rs).

Systems that read real (wall-clock) time aren't paused; `FixedUpdate` follows
game time and is.

## 5. Probing the world

**The world tools** (group `world`) — short type names, no schema to learn:
`find_entities {"name_contains":"enemy"}` (or `{"with":["Player"]}`, `components:
true` to list each entity's components) → `inspect {"entity":<id>}` (all reflected
components, or `"components":["Transform"]`) → `inspect {"resource":"Score"}`, or
`inspect {}` for the list of resources; `inspect {"entity":<id>,"component":"Transform",
"path":".translation.x"}` (or `{"resource":"Score","path":".0"}`) reads one value. No tool writes the world: you get to a test situation by
playing to it, or with a shortcut the game itself offers as a tool of its own (a
`teleport`, a level skip — `arena_2d` and `quest_3d` have `teleport`); its calls
are recorded and replayed like your input. Only reflected types are visible (`#[derive(Reflect)]` +
`#[reflect(Component)]`, registered); components the game didn't reflect are
listed under `unreflected`. When a short name is ambiguous the error lists the
full paths — pass one. Spawning and despawning are the game's own methods (§11).

**Serialization failure ≠ absence.** Components holding asset handles (`Mesh3d`,
`RenderTarget`, …) can't be serialized (`Arc<StrongHandle>` lacks
`ReflectSerialize`): they are listed but their value is an error, not missing.
`Assets<Image>` / `Assets<Mesh>` are not reflected at all — count *entities*
carrying handles instead.

Entity ids appear in **two formats**: the tools return a large u64 bit-pattern, while
the app *log* prints `index+generation` form (`1224v1`). They are the same
entity — e.g. `8589933367` ≡ log `1224v1` (roughly `2^33 − 1225`). Don't
conclude "different entity" when comparing a log line to a query result.

## 6. Screenshots

**Screenshots are a last resort, not your eyes.** Understand the world through
the structured data surfaces first: `game/state`, `game/ui` (labeled rects +
text for everything on screen), and `find_entities`/`inspect`.
They are cheaper, exact, and stable in a way pixels never are (a vision model
reading a rendered frame is the least reliable instrument in this toolbox).
Take a screenshot **only** when:
- the task explicitly asks for one, or
- the thing under test is *inherently* visual — rendering, lighting, materials,
  particles, camera framing, UI compositing/layout. (Even then, `game/ui` is
  the right tool for UI *content*; pixels only answer "did it render right".)

For gameplay, UI, and logic testing, the structured data should be sufficient —
and if it isn't, **that's an API gap to report and fix** (a field missing from
`game/state`, a query the dump doesn't expose — hosts add these via custom
methods, §11), not a reason to fall back to reading pixels. File the gap in
your report (§9) instead of squelching it with screenshots.

- `game/screenshot {"label":"ingame"}` →
  `<screenshots_dir>/<millistamp>-ingame.png` (persistent, never consumed —
  the human-browsable record, **always the full-resolution, uncropped
  frame**). Poll `game/screenshot/get {"path": <the path game/screenshot returned>}`
  until `ready:true` (~1–3s), or just `ls` the configured screenshots dir.
- In headless mode the capture reads the **shared offscreen texture** = exactly
  what the agent "sees". `{"crop":[x,y,w,h]}` (read the rect off `game/ui`) and
  `{"max_dimension":640}` shape **only the served view** (`png_base64` — what
  you look at, to cut vision tokens; crop is applied before the resize so a
  cropped region keeps full effective resolution). The file on disk is never
  cropped or downscaled — use it for annotation and report embeds.
  `{"camera": <id>}` renders one camera's view (its render target is
  borrowed for one frame, then restored).
- The response embeds what the capture shows, recorded in the frame it was taken: its
  `frame` number, the `game/state` payload, and the `entities` projection table (plus the
  `ui` rects in the sidecar), and an `alignment` block. The same is written to a
  `<capture>.json` sidecar next to the PNG, which `annotate`'s anchors read. The sidecar
  also keeps `components` — what each entity in the frame held, by default every
  reflected component of the game's crates (`{"<id>": {name, ancestors, values}}`; a mesh's
  game state is often on an ancestor) — and the time (`utc`). On a running game the world
  has moved on by the time the image arrives: for the live state, call `game_state` or
  `inspect`.
- Annotate captures by measuring pixels, not by eyeballing memory: unique-color
  counts via PIL tell you instantly whether a frame rendered (hundreds of
  colors), is the clear color (1 color), or is a menu (~200 colors).

- **Debug views** — `game/screenshot {"debug_view": "depth"}` renders the
  bevy_dev_tools F1 overlay into the capture: `depth` (grayscale — very small
  PNG, very few unique colors), `normals` (pastel palette), `motion_vectors`
  (dark at rest). Use these to inspect rendering internals without leaving the
  harness — far cheaper than an OCR pass on a full-color frame.
- **Which entity is at a pixel, exactly** — `screenshot {"debug_views":["ids"]}`
  (`render_debug` builds, 3D meshes) draws every mesh in a flat false colour and answers an
  `ids` table: `rows[v - 1]` is `{entity, pixels, box}` for pixel value `v` of the 16-bit
  grey file on disk (0 = nothing drawn, 65535 = drawn but not identified — a sprite, a gizmo,
  a custom pass; rows nothing of shows are `null`). Use it when boxes overlap (a barrel in
  front of a wall: both boxes hold the click) or to ask how much of a thing is in view
  (`pixels`, and `box`, the tight box of what shows — the entities table's `bounding_box`
  bounds the whole shape, hidden parts included). Pause first: on a running game the ids
  frame is a few frames after the plain one.
- **Colliders** — `game/screenshot {"debug_view": "physics"}` (MCP `screenshot
  {"debug_views":["physics"]}`; `physics_debug` builds of an Avian3D game) draws every
  collider's shape outlined over the scene (avian's collider gizmos, not mesh wireframes),
  in the game's debug colours (avian's default is orange), for that one capture. Compare
  each outline with its mesh: a box around a cylinder, a collider offset from its model,
  or a wall with no outline at all are physics
  bugs no plain screenshot shows. The error, when there is one, names the line the game
  needs (avian's `PhysicsDebugPlugin`).

## 6a. Annotating captures (for reports and bug filings)

When a finding needs a picture for a human — "this enemy clips through the wall", "the
label overflows here" — draw on the capture with the **`annotate` tool** (group `report`:
`enable_tools {"groups":["report"]}`). It needs no Python, no image library and no pixel
arithmetic: boxes land exactly because their coordinates come from the capture's own tables.

1. **Take the screenshot first** (`marks: true` if you'll point at numbered things). Its
   poll writes `<capture>.json` — the sidecar with that frame's `entities`, `ui` and `marks`
   tables, which anchors resolve against. Anchors use the frame you captured, not the live
   game, so they stay right while the game moves on.
2. **Write SVG in the capture's pixels, with anchors for positions**:

   ```xml
   <rect x="{{e:enemy_0.x-4}}" y="{{e:enemy_0.y-4}}" width="{{e:enemy_0.w+8}}"
         height="{{e:enemy_0.h+8}}" fill="none" stroke="#ff3b30" stroke-width="4" rx="6"/>
   <line x1="{{e:enemy_0.right+160}}" y1="{{e:enemy_0.y-80}}" x2="{{e:enemy_0.right+8}}"
         y2="{{e:enemy_0.cy}}" stroke="#ff3b30" stroke-width="4" marker-end="url(#arrow)"/>
   <text x="{{e:enemy_0.right+166}}" y="{{e:enemy_0.y-86}}" font-size="24" font-weight="bold"
         fill="white" stroke="black" stroke-width="5" paint-order="stroke">clips into the wall</text>
   ```

   - Anchors: `{{e:<entity id or exact name>.<field>}}` (the `entities` table),
     `{{ui:<id, exact name or exact text>.<field>}}`, `{{m:<mark>.<field>}}`,
     `{{image.<field>}}`. Fields `x y w h cx cy right bottom`, plus an offset (`+8`,
     `-4.5`). An unknown or ambiguous name is an error that lists what the capture has.
     `{{utc}}` is text, not a number: the time of the annotation, `2026-12-16 14:05 UTC`
     (for the stamp below).
   - Elements: `g rect circle ellipse line polyline polygon path text tspan`. Presentation
     attributes or `style="…"`; `transform` with `translate`/`rotate`;
     `marker-end="url(#arrow)"` for an arrowhead in the line's colour. Not allowed: other
     `url()`s, `href`, `<use>`, `<image>`, filters, masks, `<style>`, `class`, scale
     transforms — the overlay is drawn inside the game process, so only a checked subset is
     accepted (each refusal names the element or attribute).
   - Text: Iosevka Slab Mono Fixed 16 px by default, bold available. It is monospaced with
     no ligatures, so every character is one cell of exactly `0.5 × font-size` and
     ASCII-art boxes, tables and bar charts line up. It covers Latin, Greek, Cyrillic, box
     drawing (`┌─┬─┐ │ ├─┼─┤ └─┴─┘`), blocks (`▁▂▃▄▅▆▇█`), Braille dots (`⠿`), arrows
     (`→ ⇒ ↑`), circled numbers (`① ②`), check marks (`✓ ✗`) and math symbols. It is
     every generic family (`sans-serif` too). Other scripts (CJK, emoji) fall back to the
     system's fonts, and so does a family you name explicitly, which then renders
     differently from machine to machine.
   - **ASCII-art tables and charts**: one `<text>` per row, with `xml:space="preserve"` (or
     runs of spaces collapse and the columns slip), and rows exactly `1.25 × font-size`
     apart (20 px at 16 px). At that spacing box-drawing verticals join from row to row. A
     row of N characters is `N × font-size / 2` wide, so the panel behind it is exact. A bar
     chart is a row of `▁▂▃▄▅▆▇█`, and Braille (`⡠⠔⠊⠉⠑⠢⣀`) gives a finer sparkline. `stroke` + `paint-order="stroke"` gives an outline that reads on any
     background. Text that runs past the image comes back as a `warnings` entry saying which
     edge and by how much — move it and annotate again (the same `label` overwrites).
   - **Text on panels** (a caption box, a label plate): nothing measures or wraps text for
     you — each `<text>` is one line, as wide as its characters make it, and a panel you
     size by guess is easily too small (the first README showcase shipped a title running
     42 px past its caption box). So:
     1. Keep lines short; split a long caption into several `<text>` lines,
        `1.3 × font-size` apart, rather than one long one.
     2. Size the panel from the longest line. In the default font a line is exactly
        `characters × font-size / 2` wide, bold included. Add at least `font-size` of
        padding on each side. A 20 px line of 70 characters needs a panel of
        `70 × 10 + 2 × 20 = 740` px.
     3. Draw the panel **before** its text: it must be behind the text, and the check below
        only treats an earlier filled shape as the panel.
     4. Read `warnings`: text that sticks out of the filled shape behind it is reported as
        `text "…" runs past the panel behind it on the right by 42 px`. Widen the panel by
        that amount plus your padding (or shorten the line) and annotate again; a panel
        warning is never acceptable in a report image.
     5. Look for panels overlapping each other or the game's own HUD: shapes aren't
        checked, only text. Corners are the usual place for a second plate; keep them
        clear of the caption.
3. **Look at what you made.** The tool returns the result (downscaled to `max_dimension`,
   1024 by default) — check that it says what you meant before you put it in a report.
4. **Stamp every annotated image** — required, so the image explains itself when it is
   seen alone (pasted in a chat, attached to an issue): a small plate in a corner, three lines:

   ```text
   <app> at <commit>
   <time> · bevy_mcp_harness <version>
   annotated by <model>
   ```

   - `<app>`: the game's name, which the host configures (`client_info` `app_name`); the
     harness writes it.

   - `<model>`: your own model name as you know it (`Claude Opus 5.5`), not a vendor name
     or "an AI".
   - `<commit>`: the first 8 characters of the git commit the game was built from —
     `git rev-parse HEAD | cut -c1-8` — plus `+dirty` when `git status --porcelain` shows
     uncommitted changes to code that was running. Without a shell, ask the user; never
     make one up. With no repository at all, write `no commit`.
   - `<time>`: `{{utc}}` — the harness writes the time of the annotation in UTC. Never
     type a time: you don't know the current time, and a local time is ambiguous.
   - `bevy_mcp_harness <version>`: `{{harness}}` writes both — the crate's version when the
     game runs a released harness, `<unreleased>` when it runs code ahead of the last release
     (`main`, local changes). `client_info` reports the same as `harness_version`. Never
     write a version from `Cargo.toml` by hand: it names the last release, not what runs.

   Let the harness draw it: pass `stamp` with the two parts only you know.

   ```json
   "stamp": {"model": "Claude Opus 5.5", "commit": "a1bb6a67", "corner": "top-right"}
   ```

   It draws the plate in the corner (`top-right` by default; `top-left`, `bottom-right`,
   `bottom-left`), 16 px from the edges, sized to the text, in bold — at 14 px the regular
   weight's thin strokes blur away once the image is downscaled. It writes the app's name, the
   time and the version itself. Pick a corner clear of the game's HUD and your other panels. `stamp`
   works with or without `svg`, so an image can be stamped alone.

   Drawing it yourself (a corner position the argument doesn't offer): a `<rect>` plate and
   three `<text font-weight="bold">` lines — `<app> at <commit>` with `client_info`'s
   `app_name`, then `{{utc}} · {{harness}}`, then `annotated by <model>` — sized by the
   panel rule above. Raw captures are never stamped: they stay the untouched record, and their
   sidecar and file name (a millisecond timestamp) already carry the time.
5. **Naming and provenance**: the result is `<capture>-<label>.png` beside the capture (full
   resolution; `label` defaults to `annotated`), with the exact SVG drawn as
   `<capture>-<label>.svg` next to it. The raw capture stays the record of what rendered; the
   annotated copy is the illustration. In reports reference the annotated copy and say in
   the caption what the marks mean ("red: projected AABB of `enemy_0`, from `entities`").
   Curate both into the report's `screenshots/playtest_NNNN/` dir per §9.
6. **Post-hoc annotation works too**: any capture with a sidecar can be annotated later, by
   a later session or a human — `annotate {"path": "<capture>.png", …}`.
7. **What annotations are for**: illustrating a finding, not replacing the data. A report
   cites the exact numbers (`bounding_box`, `depth`, `game/state` values) in prose and uses
   the image as the human-readable pointer. Never encode data *only* in the annotation.

Outside MCP (a script, a human's notebook) the same sidecar drives any imaging library:
its tables are in full-resolution capture pixels, 1:1 with the PNG file, so draw on the file,
not on a cropped/downscaled view (`alignment.view` documents a view's scale and crop).

## 7. Known failure modes & recovery

| Symptom | Cause | Recovery |
|---|---|---|
| Empty bodies from a script | App dead (timeout expired) or malformed shell quoting | `ps aux \| grep -c "[<binary-name>]"`; rebuild the request |
| HTTP 401 | No or wrong `Authorization: Bearer` token | The game's `BEVY_MCP_HARNESS_TOKEN`, or `mcp_harness/mcp_token` (`mcp_token-<port>` off the default port) |
| Curls return nothing *and* app alive | **zsh doesn't word-split unquoted vars** — `H='-H …'; curl $H …` passes one giant arg | Always write literal URLs/headers in curls |
| Fresh instance logs `mcp server stopped: AddrInUse` — **but the port still answers** | A stale process from a previous run holds the port; your port-based ready check passed against the *old* process and your calls are hitting *it* (your change will look like it "did nothing") | Kill the stale process (`pkill -x`), verify `ss` shows nothing, relaunch, confirm the fresh log's `mcp tool server listening` line |
| `game/screenshot` errors "no rendering enabled" | Host configured `no_render` — correct behavior | Use `game/ui` + the world tools, or relaunch rendered |
| `game/state` returns `{}` | The host registered no `state_snapshot` hook, and reflects no states or resources | Ask for the hook, or use `find_entities`/`inspect` on the game's own components |
| `logs` errors "log capture is off" | The host's `LogPlugin` has no `custom_layer: bevy_mcp_harness::log_capture_layer` | Ask for it; meanwhile read the process's stderr |
| A tool you expected isn't listed | It is in a group not yet enabled | `enable_tools {"groups":[…]}` (or call it by name anyway) |
| Test results look impossible / old behavior | Stale binary from a failed build | Rebuild, `grep -cE "^error"` must be 0 |
| Mouse clicks hit UI but never meshes/sprites on a headless host: `Pointer<…>` events never reach world entities, `RayMap` is empty; or a clicked text field never shows `focused` | bevy_picking 0.20's ray casting and bevy's click-to-focus require a primary `Window` entity even for image targets (§4b) | The harness spawns one for `OffscreenMode::Owned` hosts that have none; a `HostManaged`/custom host composes `primary_window: Some(Window::default())` (no winit: no OS window is created) |
| The first screenshot of a 3D scene shows only the UI over a flat background | Shaders were still compiling — the harness now waits for them (the poll may say `ready:false` for a moment) | Poll again; if it persists, the camera isn't rendering to the capture target (`cameras`) |
| `pkill -f` kills your own test command | `-f` matches your shell's own command line | Use `pkill -x` |
| Rendered host hangs at startup: log stops after `SystemInfo`, no `AdapterInfo`, no window | NVIDIA's Vulkan ICD calls `XOpenDisplay` during instance creation whenever `DISPLAY` is set; a wedged or never-started Xwayland leaves that `connect` blocked forever (main thread in `unix_wait_for_peer`; `ss -xl` shows `/tmp/.X11-unix/X0` with a full backlog, `LISTEN 1 1`) | Launch with `env -u DISPLAY` (winit uses Wayland anyway); restarting the compositor restores Xwayland. Not an app bug |

## 8. Multi-instance / fleet testing

Every extra headless instance past the first needs its own port (the default
is a per-host singleton — a second instance on it fails with `AddrInUse`):

```sh
# instance N: MCP on 1700N (via McpHarnessConfig::from_env flags)
BEVY_MCP_HARNESS_TOKEN=$TOKEN <app-binary> --mcp-port 1700$N
# connect an MCP client to http://127.0.0.1:1700$N/mcp with the token
```

Every run captures into its own folder (`mcp_harness/runs/<ms>-<port>/captures/`), so
one instance's `game/screenshot/get` never returns another's capture; a non-default port
also keeps the generated token in `mcp_token-<port>`.

A common fleet shape: one rendered host (the fleet's *eye* — screenshots on
demand, including `{"camera": id}` captures) serving vision for many render-less
instances that run gameplay/logic. Budget cores per instance accordingly and
measure on your target machine.

For client/server games: a *server* binary can host the harness too (its own
ports, its own custom methods) so an agent can compare authoritative server
state against a client's predicted view when debugging desync. **[p19]** does
exactly this — see §12.

## 9. Reporting

**Every run gets a report, no exceptions.** Any session where an app gets
started, driven through the tools in any way, and then torn down — a
full formal state tour, a five-minute poke to sanity-check one thing, a
targeted bug-reproduction pass, a one-off check while debugging something else —
gets a filed report. "This was too small/informal to write up" is exactly the
case this rule exists to rule out: the value is in the accumulating, searchable
history (what was tried, what was observed, on what date, against what commit),
not in any single run being significant. Don't wait to be asked.

**Layout convention** (adopted from prototype_19; adapt the directory names to
the host repo):

- One Markdown file per report: `<reports-dir>/playtest_NNNN.md` (find the next
  free number; four digits, zero-padded; never reuse or renumber). GitHub-
  flavored Markdown, tracked in git, renders directly — no build step.
- Curated screenshots this report actually references live in a sibling
  `screenshots/playtest_NNNN/` directory — copy in only what's worth keeping
  from the raw capture staging dir, don't dump every capture. If the repo uses
  Git LFS for binaries, keep screenshots LFS-tracked and the reports plain
  git (prototype_19's `.gitattributes` pattern covers
  `docs/agents/playtests/screenshots/**/*.png` — see §12).
- An `index.md` (newest first: date, commit, agent, link, one-paragraph
  summary) is part of filing a report, not an optional later chore.

**House style**:

- `# Agent Playtest NNNN — <title>` as the only H1, then a two-column metadata
  table (`| Field | Value |`) with at least Date, Commit, Agent, App/mode.
- **Every date and time is UTC, read from a clock**: `utc_now` (group `report`), or
  `date -u +"%Y-%m-%d %H:%M UTC"` in a shell. Never write one from memory or estimate
  it, and never in local time without a zone: write `2026-12-16 14:05 UTC`.
- `##` for sections (Purpose, Method, State tour/Verification, Findings, …),
  `###` below that. Name the findings section `## Findings` so other documents
  can link `playtest_NNNN.md#findings`.
- Figures: a relative image link plus an italic caption paragraph directly under
  it — `![<file>.png](screenshots/playtest_NNNN/<file>.png)` then `*<caption>*`.
- Findings as bold-led paragraphs or bullets (`**F1 — <headline>**: …`); results
  tables as ordinary Markdown tables; command output in fenced code blocks.
- Escape a literal `|` inside table cells as `\|`, and a literal `<word>` outside
  code as `\<word>` (GitHub would otherwise swallow it as an HTML tag).

**The findings section isn't just confirmed bugs.** Record observations,
suspicions, things that looked odd but weren't chased down, open questions,
anything that would help a *future* session pick up the thread faster — not
only what got definitively proven. **Tool-API gaps belong here too**: if
`game/state`/`game/ui`/the world tools didn't expose something you needed to understand the
world and you were tempted to read it off a screenshot instead (§6), write down
exactly what was missing — those gaps get fixed (a custom method on the host,
or an upgrade to the harness), and every one reported makes the data-first
workflow cover more. Say what's uncertain as uncertain; don't inflate a hunch
into a confirmed finding, but don't omit it either. Cross-reference earlier
reports by number when a run confirms, contradicts, or narrows something an
earlier one said.

**The report's metadata table needs a `Commit` field** — the git `HEAD` the run
was actually performed against, so the chronology and the actual code under test
stay unambiguous later. Don't guess from memory or approximate dates:
cross-reference the run's own screenshot timestamps (millisecond epoch in the
filename — `date -d @<ms/1000>` or equivalent) against
`git log --format="%h %ci %s"`, then confirm the candidate commit's changed
files actually match what the session touched (`git show --stat <hash>`) before
trusting a timestamp match alone. If code changed *during* the run (a
diagnose-and-fix playtest, not a pure state tour), a single hash can be actively
misleading — record both the starting commit and the one any fix landed as, and
say so explicitly, rather than picking one and implying it covers the whole run.

If the host repo has a human-only documentation area, **never write into it** —
reports go in the agent-facing area only. **[p19]** enforces this as
`docs/humans/` (see §12).

## 9a. Playing with a person (group `human`)

A game built with the `overlay` feature (or `playtest`, which adds the render debug views to
its Capture) has a playtest overlay a person opens with **F4** (F4 and F5 are defaults the
person can rebind, in its Keys… menu, to other keys, mouse buttons, the wheel or a gamepad
button — the menu rebinds every key the overlay has, kept in `assets/bevy_mcp_harness.toml`;
the overlay's hints name the current ones):
it pauses the game, and the person can step frames, capture every debug view at once (F5
does that while they play, without opening it) and, in its Runs view, write you notes on
the run or on a capture — picking things in the capture (an editor with a Markdown preview;
Enter is a newline, Ctrl+Enter adds it). The window goes black while the debug
views are captured, rather than flashing their colours ("Black screen during captures", on
by default; a person turns it off there, or the game runs with `--no-capture-blackout`);
your captures are the same either way. `enable_tools {"groups":["human"]}`:

- `post_instructions {"markup":"…","format":"markdown"}` puts your panel in that overlay —
  what to try, what to look at, buttons for their answer. A button with
  `data-on-click="name"` (and optional `data-with='{"k":1}'`) comes back to you as a note of
  `kind: "press"`; it never reaches the game. In Markdown, put a button inside a `<div>`
  (alone on a line it is dropped). `{}` reads the panel's state (`seen`: the person
  opened the overlay since), `{"clear":true}` removes it.
- `wait_for_human {"timeout_ms":120000}` blocks until the person sends a note or presses a
  button; `read_notes` answers what this session hasn't read (`from`: `human`, `agent`,
  `all`). Every note is also in the run folder's `notes.jsonl` (`read_notes` answers
  its path as `file`), so a person's notes survive the game. A note on a capture carries the capture's
  path (`capture`) and `views`: every view of that Capture by name (`plain`, `ids`, `depth`,
  `normals`, `wireframe`, `physics`), each a PNG named `<ms>-human-<view>.png` with a
  `.json` sidecar of the view, time (`utc`), state, entities, UI and `components` for that
  frame — `annotate` it for a report. A capture may carry a person's caption (`name`).
- Every note's `about` says what it is attached to: `{"run": …}` alone is the whole run;
  with `capture` (a file in that run's `captures/`) and `frame`, that capture; with
  `entities` (rows of the capture's sidecar: `entity`, `name`, `bounding_box` or `rect`,
  `depth`, and `components` — what the thing and its parents held then, `[{entity, name,
  values}]`: the health, the state, the target the person saw) and `at` (the clicked
  pixel), those things in it — what to box in an
  `annotate` call. A note with `from_run` was added later, from the Runs view of another
  game, to an earlier run's capture: the run in `about.run` is the one it is about, not
  yours. An entity id there is that run's; in your game it may name something else.
- A note's `text` is Markdown, and may link entities: `[the barrel](entity:4294966645)`.
  Each link is resolved when the note is written and listed under `links` — the capture
  sidecar's row (`entity`, `name`, `bounding_box` or `rect`, `table`) plus the `label` the
  person gave it, or for a note on the run without a capture `entity` and `name`.
  Read `links` rather than parsing the text: it says which thing the link meant in that
  frame. `utc_ms` is when the note was written (older notes have only `frame`).
- While the overlay is open the game's input state (keys, buttons, touches, pads) is
  emptied every frame, the person's and your input tools' alike; it resumes when they close
  it (F4 or Close). The person can call your tools too, from its Tools… menu: those calls are
  recorded as theirs (client `bevy_mcp_harness overlay`).
- Everything a run produced is in its folder, `run_dir` in `client_info`
  (`mcp_harness/runs/<ms>-<port>/`, `runs/latest` is the newest): `run.json` (what ran,
  how it ended, and what kind of run it was: `kind` `agent, headless`, `agent + person,
  windowed`, …, with each agent session under `participants`), `log.txt` (the whole log, uncut — `logs` serves only the last 2000 lines
  and skips the harness's network lines), `captures/`, `notes.jsonl`. Unless the game ran with `--no-record`, the
  whole session — their input, yours, every tool call and note — is in its `recording/`;
  `--replay <dir>` plays it back in the same build. Cite the run folder and frame in a
  report. Everything is uncompressed while the game runs; `scripts/pack-run.sh <run folder>`
  makes it one `.tar.zst` to keep or send (about a tenth of the size). The person has the
  same in the overlay's **Runs** view: every run with how it ended and its name, its notes
  and captures (a thumbnail opens full-window, where they pick things in it and note them
  after the fact, and can name the capture — `name` in its sidecar), Pack, and Replay (the game starts again replaying the selected recording — this game
  exits, and your MCP session with it).

## 10. Practical flow summary

1. Teardown (`pkill -x`), verify harness ports free (§2).
2. Build; confirm zero errors.
3. Start the app (hard `timeout`, log to a file), confirm the MCP listening
   line in the log (§2).
4. `game/client_info` first (§1a).
5. `game/ui` + `game/state` (screenshot only if the task is visual — §6).
6. Planning a multi-step flow? Pre-flight it with `{prefix}/plan_check`
   (`"game/plan_check"`) — it reports which calls in the sequence would fail
   right now, and why (declared preconditions: in-game, connected, target
   selected). Re-check after state changes instead of learning the state
   machine by failed calls.
7. Drive with `game/gamepad`/`game/keyboard`/`game/mouse` (or one
   `input_sequence` call for choreography); verify with `game_assert`
   expectations instead of re-reading full dumps; sample `game/state` and
   `inspect` when you need the raw view. Screenshots only on explicit request or
   for inherently visual checks (§6) — `max_dimension: 640` for overview
   reads; report any data-surface gap you hit (§9).
8. Something looks wrong — a click did nothing, a state never came? Read
   `logs` before guessing: the game's own warnings and errors since your last read.
9. Capture logs; teardown when done (or leave the process for the user, saying
   which processes are yours).
10. Write the playtest report and its index entry (§9).

## 11. Host-app integration checklist

For a game/app that wants to be drivable by this playbook:

- Add `bevy_mcp_harness` and `BevyMcpHarnessPlugin` (dev/QA builds only).
- Windowed app: `BevyMcpHarnessPlugin::default()`. Headless agent host: compose
  without winit yourself (see `examples/headless.rs`) and set
  `offscreen: OffscreenMode::Owned(size)`; add `no_render: true` for GPU-less hosts
  (also add `InputFocusPlugin` + `InputDispatchPlugin`, or text fields type nothing).
- Headless host whose tests click the world (mesh/sprite picking, drags,
  `ViewportNode`s): keep a primary `Window` entity
  (`primary_window: Some(Window::default())`) — bevy_picking's ray casting
  needs one even offscreen (§4b).
- Register a `state_snapshot` hook so `game/state` carries your game's real
  state (position, health, app states) — this is what makes the data-first
  workflow (§6) possible at all. Without one, `register_type_state::<S>()` and
  reflected resources give a usable default.
- Pass `bevy_mcp_harness::log_capture_layer` as `LogPlugin::custom_layer` so `logs`
  works, and `warn!` when something goes wrong in a way a tester should know.
- Save states are the game's to implement: expose your own save/load as
  `game/save` + `game/load` methods and `extra_tools`, and an agent can retry from a
  set-up situation.
- Add custom methods for game-specific actions/queries (menu flows, spawns,
  combat) — `game/state` + `game/ui` + the world tools cover inspection; actions need
  your own methods. See `AGENTS.md` "Extension points".
- Wrap them as `extra_tools` MCP tools: MCP is the only way an agent reaches them.
- Use `bevy_ui_widgets` widgets (or classic `Interaction` buttons) so `game/ui`
  reports them `clickable` with their state, and give each a `Name` — agents
  click `"name_field"` far more reliably than a guessed label.
- Derive `Reflect` on the components and resources an agent should see
  (`#[reflect(Component)]` / `#[reflect(Resource)]`, `app.register_type`):
  `inspect` then reads them without a custom method. Shortcuts for tests (teleport,
  refill health, skip to level 7) are methods the game registers
  (`register_game_method`) with a tool that calls them: typed, named by the game, and
  run again on replay.

## 12. prototype_19 specifics

The harness was extracted from prototype_19 (`p19`, a Bevy 0.19 multiplayer
game: client/server over lightyear, Avian physics, bevy_enhanced_input,
bevy_markup UI, Steam Deck as min-spec target). The learnings below only apply
when testing *that* app (or one sharing its architecture); they are kept here so
the generic sections above stay clean and nothing learned is lost.

### Launch flags and modes (p19's own CLI, read pre-sync by `p19-client`)

| Configuration | Launch flags | Renders? | Screenshots? | World visuals? | Typical use |
|---|---|---|---|---|---|
| Headless agent host (default) | `--mcp` | yes, offscreen 1280×800 (Steam Deck 800p) | ✓ (crop, unchanged-suppression) | ✓ load + replicate | Full playtesting, visual checks included |
| GPU-less agent host | `--mcp --no-render` | **no** (no Vulkan needed at all) | ✗ clean error | ✗ never load (implies `--no-common-assets`) | Gameplay/UI/logic fleets on small boxes; ~0.7 core + ~0.3 GB vs ~1.3 cores + ~1.1 GB |
| `--no-common-assets` | alone or implied | yes | ✓ | none via manifest — content only via `ClientWorldAsset`s by path; fonts/sounds/icons fall back to embedded/`None` | Plaintext-asset-root playtesting |
| Windowed dev client | none, but built with `--features dev-tools` (not a default feature) | real window | ✓ | ✓ | Human-visible sessions |
| Fleet member | `--mcp --brp-port N --mcp-port N` | per above | ✓ (isolated dir) | per above | Many clients, one server |
| **Observer** | `--mcp --headless-render` | yes, at **2 fps** (logic still 60 Hz via catch-up) | ✓ on demand | ✓ load + replicate | The fleet's *eye*: joins with **no player character** |

Observer particularities: join with `game/trigger {"event":"observe"}` (sends
`ObserveRequest` — joins the game room without spawning a player; `game/state`
never shows a `position`, that's correct); aim the `ObserverCamera` via
`world.mutate_components` on its `Transform`, then
`game/screenshot {"camera": <id>}`. The 2 fps loop means logic runs in batched
catch-up ticks — don't use the observer for timing-sensitive measurement.
Only `bevy_mod_outline`/`bevy_hanabi`/FPS-overlay plugins are skipped under
`--no-render` — "particle effect fired" / "outline appeared" cannot be tested
there. `--no-render` implies `--mcp` + `--no-common-assets`; `game/client_info`
reports the effective flags.

### The three processes (p19)

| Process | Binary | Ports |
|---|---|---|
| Game server | `target/release/p19-server` | UDP :6000 (game) · HTTPS :6001 (connect-token endpoint) · server QA: BRP :15701 + MCP :15711 (`server/state`) |
| Client (headless agent host) | `target/debug/p19-client --mcp` | BRP :15702 · MCP :15710 |
| You (the agent) | shell + curl/python | talks to :15702 |

The server exposes `server/state`: authoritative app state, every connected
client, every live player's server-side transform/HP/owning connection.
Compare it against a client's `game/state` when debugging desync (the client's
view is predicted and room-filtered).

### p19-only harness methods (lived in `dev/tool_api.rs`; not ported to this crate)

| Method | Params | Effect |
|---|---|---|
| `game/input` | §5 of the p19 playbook | Action-level `ActionMock` on the replicated BEI action entities (`Movement`/`Jump`), plus `rotate` (radians total, spread across `ticks`, mocking the client-local camera action — ADR 0017). Rides the exact replicated-BEI/prediction pipeline. Bypasses binding modifiers. **Blocked while the dev console or pause modal is open** (`gate_replicated_input_context` deactivates the whole `PlayerInputContext`) |
| `game/trigger` | `{"event":"connect"\|"play"\|"observe"\|"disconnect"\|"spawn_cube"\|"spawn_npc"\|"attack"\|"kill"}` | Fires the app's own client-local events — the same ones the menu buttons / hotkeys fire |
| `game/select` | `{"entity":..}` / `{"nearest":true}` / `{"name":".."}` | Injects crosshair targeting headlessly (`Selected`); `nearest` excludes the local player by entity (a `Without<LocalPlayer>` filter on a resource excludes nothing). Pair with `game/trigger attack\|kill` — the crosshair raycast needs a real window |
| `game/levels` | — | Server-replicated `Levels` singleton (lobby only) |
| `game/select_level` | `{"asset_path":"levels/minimal.level.ron"}` | Sends `LoadLevelRequest` (the lobby picker's exact message) |

### Get-in-game sequence (p19)

```sh
# 1. connect → poll game/state until game_state == "Lobby" (~2s)
curl … "game/trigger" '{"event":"connect"}'
# 2. game/levels → pick asset_path (only level: levels/minimal.level.ron)
# 3. select_level — ONLY on a fresh server; skip if already in-game
curl … "game/select_level" '{"asset_path":"levels/minimal.level.ron"}'; sleep 3
# 4. play → poll until "position" appears (player spawns at (0, 0.92, 0), grounded, 100 HP)
curl … "game/trigger" '{"event":"play"}'
```

State-machine facts: `InGameRequest` is handled only while the server is in
`ServerState::InGame` and **silently dropped otherwise** (e.g. while `Loading`).
`select_level` while a level is `Loading`/`LevelLoaded` is **rejected** by the
server's `LevelState` guard — restart the server to switch levels. `position`
appears only once the client has `Controlled` on its player;
`game_state:"InGame"` *without* `position` means you inherited a zombie player's
`ClientInGame` on reconnect — restart the server. `connected:false` in
`game/state` can lag reality; trust the client log's `connected to server` line.
Connect requires the token endpoint (:6001); the server's self-signed cert is
pinned trust-on-first-use (`assets/client/network/token-tls-fingerprint.txt`;
delete to re-trust a rotated cert).

### p19 input specifics

- **Default input method: gamepad** — the Steam Deck is the primary/min-spec
  target, so a playtesting agent emulates a Deck player: drive UI with
  `game/gamepad` (DPad navigation + South to confirm) and gameplay with
  `game/input`/`game/gamepad`.
- `game/input` examples (ticks ≈ 16.7 ms each; `{"action":"movement","x":0,"y":1,"ticks":120}`
  ≈ 24.7 units at full deflection; jump is a 2-tick press, airtime shorter than a
  capture round-trip; rotate's `yaw_delta` is radians total, positive = turn
  right / `pitch_delta` positive = look down — measured: yaw 0.5/pitch 0.2 →
  camera and server both (−0.5, −0.2); yaw 0 faces −Z per ahoy's `CharacterLook`).
- UI navigation specifics: the pause modal opens on `Start` (bound in
  `PlayerControls`); "Resume" auto-focuses; `DPadUp` moves focus to "Main Menu";
  South **and Enter** are `UiConfirm`'s bindings (both emit the focused
  element's `data-on-click` signal, same as a mouse click). The focused element
  draws an `Outline` while `InputFocusVisible` is set — find it via
  `world.query` for `bevy_markup::html::HtmlElement` with
  `"filter":{"with":["bevy_ui::ui_node::Outline"]}`. Every clickable element has
  a stable `id`; focus survives rebuilds by id. Wheel/edge paging in a selector
  re-renders its 5 rows (`slot-0`..`slot-4`) — re-read `game/ui` after each step.
- Known cosmetic limitation: `game/gamepad` doesn't flip `InputDeviceState` to
  `Gamepad` (control-tip icons stay keyboard-styled) — that state tracks real
  input *events*, the mock writes persistent component state. Every actual
  gameplay/UI effect is real.
- Enter works headlessly only since the bevy_markup migration (ADR 0015) —
  before it, `bevy_input_focus::dispatch_focused_input` needed a `PrimaryWindow`.
  Every button is now confirmed by `MenuControls`' `UiConfirm` action (gamepad
  South *and* Enter), which needs no window (playtest 0022).
- Real-window windowed-client note: `game/mouse`'s `move_to`/`button` in the
  p19 version required the `OffscreenRenderTarget` (only in `--mcp` mode) —
  in a real window `move_to` errored cleanly and `button` set the raw
  `ButtonInput` but never generated a real click. The harness generalization
  (pointer target = offscreen **or** primary window) supersedes this; the p19
  code predates it.

### p19 failure modes & recovery (not generic)

| Symptom | Cause | Recovery |
|---|---|---|
| `game/state` says InGame but no `position`, forever | Zombie-player inheritance: a previous client's `Lifetime::Persistent` player replicated its `ClientInGame` to your fresh connection without `Controlled` | Restart the server |
| `select_level` appears to do nothing | A level is already `Loading`/`LevelLoaded`; the server's `LevelState` guard rejects further requests (logged server-side) | Just `play`; restart the server to switch levels |
| Server floods `server_late_input_mismatch` when a second client joins | Join-burst replication hitch blows the 2-tick input-delay headroom; self-heals in ~10 ticks | Benign — don't fix |

### Multi-client with a human (p19)

The user's windowed client and your headless client can share a server: user
gets in-game normally; you launch `--mcp`, `connect`, **skip `select_level`**
(the server is already in-game; a second request is rejected anyway) and `play`
directly. All players share one spawn point — if the user stands there you
spawn stacked on their head (playtest 0018); have them step away first.
Expect the benign `server_late_input_mismatch` burst during your join.
Capacity: each rendered `--mcp` client is a software-Vulkan (lavapipe) Bevy
instance; measured ~10 clients ≈ 13 cores + ~1 GB each — budget accordingly.
Each instance generates a fresh nanosecond netcode client-id — no collision.

### p19 visual divergences in `--mcp` (mechanics in `AGENTS.md`'s headless camera section; investigations: playtests 0003/0004)

- Menu/lobby: UI and the real `.glb` background both render, UI composited on
  top. The in-game HUD (including the crosshair) renders too.
- In-game: the starfield HDRI skybox and level geometry render correctly.
  `levels/minimal.level.ron`'s floor renders black specifically because that
  level's content has zero light entities anywhere — not a `--mcp` bug,
  confirmed via BRP, would be black on a windowed client too.

### p19 reporting/documentation system (the conventions §9 generalizes)

- `docs/humans/` is human-only: never create, edit, move or delete anything
  there (see p19's `AGENTS.md` "Rules"). Reports go in `docs/agents/` only.
- Playtest reports: `docs/agents/playtests/playtest_NNNN.md` + index
  (`index.md`, newest first) + curated screenshots under
  `docs/agents/playtests/screenshots/playtest_NNNN/` (Git LFS via
  `.gitattributes`; confirm `git lfs status` shows them as LFS objects before
  committing). Raw capture staging: `docs/agents/playtests/dist/screenshots/`
  (gitignored, never committed).
- Bug reports: `docs/agents/bug_reports/bug_XXXX.md` + ledger in its
  `README.md` (see `docs/agents/skills/bugreport.md`).
- Skills: `docs/agents/skills/{playtest,bugreport}.md`; decisions:
  `docs/agents/adr/` (0009 tool API, 0011 vision/fleet, 0012 no-render,
  0015 bevy_markup, 0017 client-owned look).
- Isolated playtest assets: `docs/agents/playtests/playtest_assets/
  playtest_NNNN/{server,client}/assets/` — fully plaintext (hand-written JSON
  `.glb` with Skein components, a per-run `common_assets.assets.ron` remap,
  `.level.ron`, `config.toml`, one locale), launched via `BEVY_ASSET_ROOT`.
  Fully optional engine furniture via `#[asset(key = "...", optional)]`
  Option handles (playtest 0010), or skip the manifest entirely with
  `--no-common-assets` (placeholder collection, immediate MainMenu). The
  recommended mode is still the trimmed-manifest one (keeps `MeshPrimitive`
  world visuals). Template: `playtest_assets/playtest_0009/` + its report.
- Build check for the harness gate: `cargo build -p p19-client --features
  dev-tools` (the tool API is behind the `dev-tools` cargo feature — works in
  dev *and* release; the gate is the feature, never the profile).
- Asset roots resolve via `p19_shared::paths::asset_dir`; `BEVY_ASSET_ROOT=<dir>`
  points a binary at an isolated asset set (`<dir>/assets/` is used). Don't set
  `CARGO_MANIFEST_DIR` — it no longer affects asset loading.
