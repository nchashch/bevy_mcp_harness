# Changelog

All notable changes to bevy_mcp_harness are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
Before 1.0, a minor version bump (0.2 → 0.3) may contain breaking changes.

The design history behind these changes lives in
[`docs/agents/adr/`](docs/agents/adr/README.md).

## [Unreleased]

### Breaking

- **Tool errors are tool results** ([ADR 0024](docs/agents/adr/0024-tool-errors-as-results-exit-taps-tool-plans.md)):
  bad arguments and failures answer `isError: true` with the message as text, instead of a
  JSON-RPC `-32602`/`-32603` error that some clients never show the model. An unknown tool
  is still a protocol error. Messages name tools (`ui_tree`, `game_state`), never `game/*`
  methods, and `HarnessClient::call`'s error text no longer wraps a JSON-RPC error object.
- **`plan_check` checks tool calls**: `{"calls": [{"tool": "click_node", "arguments":
  {…}}, "step_frames"]}`. Per call: whether the tool exists (with a near name), whether it
  is listed yet (and the `enable_tools` group that lists it), its arguments against the
  tool's schema, and whether the game can run it now. It took `game/*` method names.
- **SIGTERM and SIGHUP end the game gracefully**, as SIGINT does: through `AppExit`, so
  `run.json` records the end (exit code 130). A game started as a background job (SIGINT
  ignored) is covered too.
- **Screenshot marks are numbered in reading order** (top to bottom, left to right), not
  back to front, and their labels scale with `max_dimension`.

- **An MCP session must call `identify` first** ([ADR 0023](docs/agents/adr/0023-who-made-each-call.md)):
  `identify {"model": "claude-opus-5-5", "harness": "Claude Code"}` (and a `label` to tell
  several agents apart); every other tool refuses until then. Every call in a run's record
  names the session, the client and this identity. `McpHarnessConfig::require_identity =
  false` turns the requirement off.
- **Removed `set_value` (`game/set`)** ([ADR 0022](docs/agents/adr/0022-one-input-path-recordings-as-the-agents-input.md)):
  no tool writes the world any more. An agent plays the game through input as a person does,
  so its runs are about the game, not the engine, and replay from their input. A game offers
  test shortcuts (a teleport, a level skip) as its own methods (`register_game_method`) and
  tools (`HarnessTool`); `arena_2d` and `quest_3d` now have a `teleport` tool.
- **Replay runs the game's own methods again**, at the frame and in the order they ran, so a
  run that used a game's cheat replays; a method that succeeds or fails differently warns.
- **Every run is recorded by default** ([ADR 0022](docs/agents/adr/0022-one-input-path-recordings-as-the-agents-input.md)):
  `record` is a default feature and recording the default mode, into the run folder's
  `recording/`; forgetting to turn it on lost runs that couldn't be played again, and it
  costs under a microsecond a frame. `--no-record` (or `RecordMode::Off`, or
  `default-features = false`) turns it off; `--record` is still accepted.
- **Frame numbers are the game's**: a note's, a capture's and a log line's `frame`,
  `run.json`'s `frames` and `game/time`'s `frame` count the updates in which the game's clock
  ran (see Game frames under Added), not every app update; `updates` has the old count.
- **↑ ↓ in the capture's hierarchy no longer pick**: they walk a cursor, and Enter picks.
- **No BRP** ([ADR 0020](docs/agents/adr/0020-mcp-only-own-dispatch-no-brp.md)): the
  harness adds neither `bevy_remote` plugin and registers nothing on BRP. Its methods run on
  its own dispatch (one-shot systems, once per frame after `Last`) and the MCP server calls
  them over an in-process channel. Removed: `McpHarnessConfig::brp_port`, `--brp-port`,
  `method_prefix`, `from_env_with_defaults` (now `from_env_with_default_port(mcp)`).
  `BrpClient` is `HarnessClient`; method handlers return `MethodResult` (`MethodError`)
  instead of `bevy::remote::BrpResult`. A game that wants BRP adds `bevy_remote` itself.
- **The MCP server requires a bearer token** (`McpHarnessConfig::auth`, `McpAuth`): from
  `BEVY_MCP_HARNESS_TOKEN`, or generated and written 0600 to `mcp_harness/mcp_token`;
  `McpAuth::None` turns it off. Clients send `Authorization: Bearer <token>`.
- `client_info` reports `mcp_port` and `mcp_listener` instead of `brp_port`.
- **Each run of the game has a folder of its own**, `mcp_harness/runs/<ms>-<port>/` (with
  `runs/latest` linking to the newest on Unix): `run.json`, `log.txt`, `captures/`,
  `notes.jsonl` and, with `--record`, `recording/`. Captures went to one
  `mcp_harness/screenshots/` shared by every run, and recordings to `mcp_harness/sessions/`.
  `McpHarnessConfig::screenshots_dir` is an `Option` (`None`: the run's `captures/`;
  `isolated_screenshots_dir` remains for a host's own directory); `RecordMode::Record`
  takes `dir: Option<PathBuf>` (`None`: the run's `recording/`).

### Added

- **On-demand offscreen rendering (`McpHarnessConfig::render_on_demand`, default `true`)**:
  headless offscreen clients (`OffscreenMode::Owned` / `HostManaged`) now skip extracting
  offscreen cameras between captures and wake automatically when `screenshot` is called
  (waiting for pipelines and two consecutive active render passes so GPU light clustering
  settles, then returning to sleep after 4 grace frames). Main-world cameras, UI layout,
  picking, and `AssetEvent` extraction keep running normally, while CPU software rendering
  (lavapipe) drops to near-idle CPU and lower pre-capture RAM during text-only turns. Pass
  `--render-continuous` (or `render_on_demand: false`) to keep rendering every frame.
  `client_info` now reports `render_on_demand` and `render_frames_drawn`.
- **Frame number and uptime in annotation stamps and capture sidecars**: captures now record
  `elapsed_secs` (real time since startup) in their `<capture>.json` sidecar alongside
  `frame`; `annotate`'s provenance `stamp` appends `· frame <n> · +<MM:SS.t>` to line 1
  (and exposes `{{frame}}` and `{{uptime}}` text anchors for custom SVG overlays).
- **`input_sequence` turn-based mode (`pause_after`, `include_state`, `observe`)**: setting
  `pause_after: true` turns `input_sequence` into one atomic offline turn — resumes if paused,
  executes timed device inputs in real time (staying synchronized with networked game servers
  via `HarnessTimeEvent`), pauses again (even on step failure), and returns post-turn `state`
  and optional `observed` entity component values (`find_entities`) in the same response.
- **`HarnessTimeEvent`**: Bevy `Event` (`Paused { stepping }`, `Resumed { stepping }`,
  `SpeedChanged { speed }`) triggered whenever the harness changes `Time<Virtual>` — via MCP
  `time_control`/`step_frames`, the F4 playtest overlay (open/close, Pause, Resume, Step), or
  F5 quick capture. Observe it with `app.add_observer(...)` to synchronize external clocks or
  send pause/unpause messages to a game server.
- **`screenshot {view}`**: captures from an arbitrary 3D world-space viewpoint
  `{position, look_at, up?, fov_deg?, hide_ui?}` by spawning a temporary `Camera3d` tagged
  with the newly re-exported [`HarnessCaptureCamera`] component for one capture (despawned
  afterwards), eliminating the need for a separate observer client to take third-person shots.
  Host apps can query `With<HarnessCaptureCamera>` to reveal first-person-hidden local avatars
  during the capture.
- **`find_entities {values}`**: accepts a list of up to 16 short component names (e.g.
  `["Position", "Rotation", "LinearVelocity"]`) and returns their reflected JSON values inline
  under each match's `values` map in a single call, enabling low-token vision-free playtesting
  without `1 + N` `inspect` round-trips.
- **`HarnessTool::with_method(name)`**: associates a custom host MCP tool with the
  `register_game_method_with_precondition` method it calls, so `plan_check` runs the
  declared precondition even when the tool name differs from the method name (e.g.
  `inject_input` → `game/input`).
- **A game whose MCP port is taken listens on the next free one**, of 16 from the configured
  port (15710-15725 by default, never 15703), and says so in its log; the token file, the run
  folder's name, `run.json` and `client_info`'s `mcp_port` carry the port bound. A second game
  started without flags got no listener at all. An agent finds the games on a machine by
  probing from 15710 up (the playtest guide). `--mcp-port-exact`
  (`McpHarnessConfig::mcp_port_exact`) keeps the old behavior, for launchers that assign
  ports: a taken port fails instead of moving. `MCP_PORT_SEARCH` is the count.
- **`McpHarnessConfig::ports`**: the game's own ports by name (a server's game port, a BRP
  port), as the game chose them; `client_info` and `run.json` report them, so an agent reads
  a server's game port over MCP.
- **A run that ends without `AppExit` names its last error**: `run.json`'s
  `summary.log.last_error` (and the Runs view's detail) holds the last error the game logged
  — bevy quitting on a GPU out-of-memory, say — where it said only "dropped without AppExit".
- **`McpHarnessConfig::role`**: what kind of process the game is (`"client"`, `"server"`, …),
  reported by `client_info` and recorded in `run.json` as `role`. A server takes its port
  like any game, so an agent tells it from a client by this, not by a port convention.
- **Entity ids in the logs' form**: every tool argument that takes an entity (`inspect`,
  `click_entity`, `click_node`, `aim_at`, `wait_until`, `screenshot`/`entities_on_screen`/
  `aim_at` `camera`) and every BRP method's entity param accepts Bevy's `Display` form
  `"612v0"` (index v generation, as `info!("{entity}")` prints it) besides the u64 the tools
  report, so an id from a log line pastes as it is. Their schemas allow an integer or a string. Games
  take entities the same way: `EntityId` in a `HarnessTool`'s params struct, and
  `entity_from_json` in a method's handler. A note's entity links take it too,
  `[the barrel](entity:612v0)`, in the note tool and the Runs view alike.

- **Playtests from a file, played by the game itself** (feature `agent`, [ADR 0025](docs/agents/adr/0025-in-process-playtest-agent.md)):
  `--playtest <file.toml>` runs a declarative playtest (goal, model and its parameters,
  budget, tools) inside the game's process. The agent speaks MCP to the game over an
  in-memory pipe, with no port, and writes `agent/report.json` (verdict, summary, steps,
  findings), `agent/transcript.jsonl` and `agent/agent.json` (turns, tokens per turn and in
  total, wall time, stop reason). The game exits with the verdict: 0 pass, 1 fail, 2 blocked.
  This release has the `scripted` provider, which plays calls written in the file; model
  providers are next.
- **Every MCP call's answer is recorded**: the run folder's `calls.jsonl`, one line per call
  from any client, with whole arguments and the result (large text and images in `calls/`).
  `run.json` adds `participants.agents[].usage` and `summary.usage` for clients that
  report their tokens (the in-process agent), and `playtest`.
- `--run-dir <dir>` puts the run folder there.
- The examples exit with the app's exit code (`exit_game {"code": n}`, a playtest's
  verdict).
- **`exit_game {code?}`** (a core tool): ends the game 300 ms after answering, so the run
  records its end.
- **Taps**: `tap: true` (and `hold_frames`, default 2) on `keyboard_input`, `mouse_input`
  buttons and `gamepad_input` buttons, and in `input_sequence` and `step_frames`' inputs:
  pressed now, released exactly `hold_frames` game frames later, answered after the release.
- **`click_node` does the whole gesture**: `at` [fx, fy] (a point of the node's rect),
  `drag_to` [fx, fy] (drag there: how a slider is set), `scroll_into_view` (wheels the
  node's scroll area until it shows), `wait_for` (`{source, path, equals}` or
  `{source: "ui_tree", text_contains}`, polled after the click; checked before anything is
  pressed). The answer reports `at`, `dragged_to`, `scrolled` and `waited`.
- **`ui_tree {include_hidden: true}`** lists rows scrolled out of their area, with
  `scrolled_out` (the side) and `scroll_area` (its entity and rect). `text_contains` also
  matches a row's name (`"volume_slider"`), as `click_node` does.
- **`type_text {clear: true}`** empties the focused field first.
- `serverInfo` names the harness and its version.
- An unknown key name answers "did you mean `Escape`?" and the naming pattern, not every
  key; an unknown argument "did you mean `text_contains`?".
- `find_entities {}` adds `common` (the most common components, with counts) and leaves
  out Bevy's resource entities. `inspect` prints one line per unserializable component.
- `wait_until` on a paused game says it is paused.
- **Copy from the overlay with a click**: a click on any label (text that isn't a button,
  link or field), on a tooltip, or on a capture's component printout copies it to the
  clipboard, without the invisible break characters long words carry. A printout copies
  whole, its entity's name and its components as Markdown, ready for a chat, a message or
  a comment. The text flashes green and one "Copied to clipboard" notice shows above it
  (clicking again re-arms that notice instead of adding more; a click anywhere else
  dismisses it at once). A click on the notice only dismisses it: it never reaches
  what the notice hides, and hovering the notice shows no tooltip from behind it. The `overlay` feature now
  enables Bevy's OS clipboard (`bevy_clipboard`'s `system_clipboard` and `wayland`).

- **The overlay's Tools menu** (F4 → Tools…): every MCP tool the game serves, grouped as an
  agent finds them, with its description, arguments and schema and the server's
  instructions; call any tool with JSON arguments and read its answer. It is an MCP client of
  the game's own listener, so a person can do what an agent does, and see exactly what an
  agent is given.
- **Every MCP call is recorded** with who made it: session, client name and version, the
  identity it gave, the tool, its arguments, the outcome and its duration (`Entry::Call`).
- **`run.json` says what kind of run it was**: `display` (windowed, offscreen, headless),
  `participants` (each agent session; the person's input and overlay calls) and `kind`
  (`agent, headless`, `person, windowed`, `agent + person, windowed`, `replay`, …).

- **Enter picks in the capture's hierarchy**: ↑ ↓ walk a cursor over the rows (outlined in
  the capture, picking nothing yet), Enter picks that row alone and Shift+Enter adds or
  removes it, as Shift+click does, so several can be picked from the keyboard. In the search,
  Enter picks the row walked to, or the best match, and leaves the search field. Both keys
  are rebindable in Keys….
- **Every kind of input is recorded and replayed**: gamepads (plugged in and out, buttons,
  triggers, sticks; `game/gamepad`'s virtual pad too), touchscreens (each finger), touchpad
  gestures (pinch, rotation, double tap, pan), the cursor's position (a replay puts the
  window's cursor where it was), text from an input method (IME) and files dropped on the
  window — for phones, tablets and handhelds like the Steam Deck. Before, only keyboard and
  mouse input was recorded.
- **Game frames**: notes, captures, the log, `run.json` and `game/time` number frames by
  the game's frames, the updates in which its clock ran (the new `GameFrame` resource).
  With the overlay open, or the game paused, the number stands still; Step advances it by
  one. `run.json`'s `updates` and `game/time`'s `updates` count every update.
- **Profiling with hotpath**: the `hotpath` feature measures every system the harness
  schedules (and bevy_markup's pipeline), and each example prints the report on exit
  (`cargo run --release --example quest_3d --features playtest,hotpath`);
  `hotpath-alloc` measures allocations instead.
- **Right-click deselects in the capture modal**: a right click on the capture (not a right
  drag, which pans) clears the picks, or in link mode the links chosen so far.

- **The `ids` debug view** (`render_debug`): `screenshot {"debug_views": ["ids"]}` draws every
  3D mesh in a flat colour that encodes its entity (a harness copy of the camera, the
  materials swapped by reflection for one capture and put back), saves a 16-bit grey PNG of
  rows, serves it in false colour and answers an `ids` table: each row's entity, pixels in
  view and their box, and the count of pixels it couldn't identify (sprites, gizmos, custom
  passes). The overlay's Capture takes it right after the plain view; in the capture modal,
  on any view of that Capture (plain, depth, normals, wireframe, physics), a click then picks
  exactly what is drawn under it, picks are outlined along their shape (framed by a dark
  halo, so the outline shows on every view) and
  a single pick says how many pixels of it show. `render_debug` now also enables
  `bevy/bevy_gizmos` (the view turns gizmos off for its frame).
- In the capture modal, the line over each note names the entities it is about as links:
  a click picks the entity in the capture, as a link in a note's text does.
- **Captures keep component values**: every capture's sidecar has `components`, what each
  entity in it (and the ancestors holding game components) held on that frame — by default
  every reflected component of the game's crates, kept whole (only a value over 1 MiB of
  JSON becomes a size note). Mark the ones that matter with the reflect attribute
  `#[reflect(Component, @bevy_mcp_harness::Salient)]` — always kept — and choose with
  `McpHarnessConfig::capture_components` (`CaptureComponents::salient_only()`,
  `.with("Transform")` for a type you can't mark). In the capture modal a pick lists its
  values, and a note on it carries them (`about.entities[].components`). Every sidecar also
  has the capture's time (`utc_ms`, `utc`).
- **F5: a quick capture** while playing, the overlay open or not: the game pauses, every
  view is captured, the game resumes, and a line says what was taken. The game never sees
  F5.
- **Rebindable overlay keys**: what opens the overlay and takes a quick capture (F4 and F5
  by default) is `McpHarnessConfig::overlay_bindings` (`OverlayBindings`, `--overlay-key`,
  `--quick-capture-key`) — keys with modifiers, mouse buttons, wheel directions, gamepad
  buttons, two per action. The overlay's **Keys…** menu (a modal over the window) rebinds
  every key the overlay has, to taste: these two, and the keys in it — Space pauses or
  resumes, `.` steps a frame (held, it keeps stepping), N writes a note, and in a capture
  A / D, Tab / Shift+Tab, C, R, `/`, ↑ ↓, Ctrl+0 and `?`; in the note editor Ctrl+Enter and
  Ctrl+R. The hints and the capture's help name the keys as bound.
- **Which build a run is**: `run.json` has a `build` object — the game's crate name,
  version and git commit (with whether tracked files were changed), the harness's version
  and commit — and `game/client_info` reports it as `game_build`. With `cargo run` it needs
  nothing; for a binary started otherwise, set `McpHarnessConfig::game_build` to
  `bevy_mcp_harness::game_build!()` (it takes a commit from `GIT_COMMIT` or
  `VERGEN_GIT_SHA` at the game's build).
- **Overlay settings file**: what the person sets in the Keys and Display menus is kept in
  `assets/bevy_mcp_harness.toml` (`OverlayBindings::file`), one table each (`[keys]`,
  `[display]`), readable and editable by hand; it wins over the config at the next start.
- **Black screen during captures** (accessibility), on by default:
  `McpHarnessConfig::capture_blackout`, or the overlay's toggle in a window. While a debug
  view (ids, depth, normals, wireframe, colliders) is captured, the game draws into an image
  and the window shows black, instead of flashing the view's colours. The captures are the
  same either way. `--no-capture-blackout` (or `capture_blackout: false`) turns it off.
- `McpHarnessConfig::mcp_listener` (`--no-listener`): no port; the methods still run
  in-process.
- The `screenshot` tool takes `camera` (it was a BRP-only parameter).
- Feature `record`: session recording (`--record`) and replay in the same build
  (`--replay <dir>`), stopping at the first frame whose digest (`RecordAppExt::record_digest`)
  differs; `record_message`, `describe_entity`, `RecordSeed`; notes (`game/note`,
  `game/notes`).
- Feature `overlay` (experimental, on bevy_markup 0.10 from crates.io): the F4 playtest overlay — pause,
  step, capture every debug view, notes for the agent on runs and captures — and the
  agent's panel
  (`game/panel`). A `human` tool group: `post_instructions`, `read_notes`,
  `wait_for_human`. Every note is appended to the run folder's `notes.jsonl`, recorded or
  not. Notes are written in an editor (Write a note… on a run or a capture): a
  large dialog with the text beside its Markdown preview, the text scrolling with its own
  scrollbar; Enter starts a new line, Ctrl+Enter (Cmd+Enter) or Add note adds it, Esc puts
  it away and keeps the draft. `overlay_scale` (`--overlay-scale <factor>`) sizes the
  overlay, for high-DPI monitors; the overlay's **Display** section changes the UI size and
  the text size (on top of it) while the game runs, kept for the next start (the settings
  file's `[display]`) — Reset goes back to the configured size. While the
  overlay is open the game reads none of what the person types or presses — key codes,
  logical keys, mouse buttons, gamepad buttons and sticks — and the overlay leaves the game's
  `RemSize` (its `rem` units) as the game set it. `wait_for_human` reports progress every
  5 s to a client that sends a `progressToken`, and ends when the client cancels.
- Notes are Markdown, shown rendered in the overlay: headings, emphasis, code, lists,
  quotes, tables. Raw HTML in a note is shown as text, an image as its alt text and a web
  link as its text and address; a typed line break is a line break. A note links entities
  with `[label](entity:<id>)`: Link… in the editor inserts links to what is picked in the
  capture, `game/note` resolves each to its sidecar row (or the
  live entity) under `links`, and a click on one picks the entity in the capture. Every
  note records when it was written (`utc_ms`), shown beside its frame.
- Feature `playtest`: `overlay`, `record` and `render_debug` in one flag
  (the physics view stays separate: it builds avian3d into the game).
- Feature `physics_debug_f64`: the `physics` view for avian3d games on `f64`.
- `McpHarnessConfig::run_dir`: where this run's folder is (default a new one per run).
  `run.json` says what ran (app, harness version, executable, arguments, pid, port) and
  when, and at exit how it ended (`exit`, `frames`, `ended_utc`; still `null` after a hard
  crash) and a `summary`: notes and their first lines, captures, annotated copies, whether
  recorded, tool calls by caller, the log's warnings and errors. `client_info` reports
  `run_dir`.
- The overlay's **Runs** view: every run folder beside this one, newest first, with how it
  ended (a run with no end crashed); a run's notes, its captures as thumbnails (click one
  for a larger view), **Pack** (the folder as `<run>.tar.zst` beside it, on a thread of its
  own; not the run still being written) and **Replay** (the game starts again with the
  same flags and `--replay <run>/recording`, and this one exits; only a recording made by
  this build). A game started by Replay waits up to 10 s for the MCP port its parent is
  releasing. The list
  and the selected run scroll, each with a scrollbar (wheel, drag the
  thumb, or click the track). A thumbnail opens the capture over the whole window, as
  large as it fits; Previous/Next step through the run's captures, Esc or a click closes it.
- Every note is attached to something: the run, a capture, or entities in a capture
  (`about` in `notes.jsonl` and `read_notes`). In the Runs view a capture's modal picks what it shows from its sidecar
  — click, click again for the one behind, Shift+click for more — and adds a note about
  them after the fact, written to that run's notes (`from_run` says from where); a run's
  detail adds a note on the run and lists every note with what it is about. A run can be
  named (`name` in its `run.json`, shown on its card); a pack made before a name or note
  says it is out of date. A capture can be captioned (Caption… in its modal;
  `game/capture_name`: `name` in its sidecar, the file name unchanged), shown on its
  thumbnail and in its modal beside the time it was taken. A note on a capture lists every
  view of its Capture (`views`).
- **The capture modal shows the entity hierarchy**: a Blender-style outliner in the side
  panel lists every entity tree in the capture, with nothing picked too, so you can pick
  from it instead of hunting in the image; ↑ ↓ walk its rows. With a pick, the way from its
  root is opened (the rest folded with +/−; what is open stays open as the pick moves). It
  scrolls in its own pane, 30% of the panel at most, so the values and notes below stay
  in reach, and a new pick's row scrolls into view. A click on a row picks that entity, even a model's root that has no box
  of its own; the pointer on a row outlines its entity in the capture. The rest of the
  picked entity's tree is outlined in a thinner, desaturated yellow, so a part shows as part
  of a whole. Captures record that tree in their sidecar (`hierarchy`). Entities without a
  name are labelled after the named entity they belong to (`goblin_1 › mesh 8v0`) or by index
  and generation, not by their 64-bit id.
- **Search the capture's entities**: a field above the outliner finds entities by name,
  component type (`Camera3d`, your own `Goblin`), recorded value (`chasing=true`,
  `speed=1.2`, a string), id (`12v3`) or the text a UI node shows. Matching is fuzzy
  (`gob2` finds `goblin_2`) and ignores case; every word must match, and fzf's `'exact`,
  `^prefix`, `suffix$` and `!not` work. The outliner shows the matches in their trees, best
  first; ↑ ↓ walk the matches, Enter picks the best one, Esc leaves the field. Captures now
  record each entity's component type names (`components` in the sidecar's `hierarchy`).
- Zoomed in the capture modal, outlines keep their width, the capture is decoded again at its
  full size, and past 2× its pixels show sharp, not blurred.
- The Runs view reads the run folders off the main thread and shows what each takes on
  disk, and the total. Replay and Pack look disabled when they can't act, and the running
  run shows its frame count. The views of one Capture are one thumbnail; in the capture
  modal they are tabs that keep the picks, zoom and pan, "1 of n" counts Captures, and A / D
  step through them in the view shown (from a depth view, to the next Capture's depth view),
  the capture shown, its title and its side panel staying until the next one is decoded and
  then changing at once (no "loading…" text, no layout jumping between Captures). Captures without a name are labelled by time of day and view, not by
  their file name. The modal's backdrop doesn't let the Runs view show through; its gesture
  help is behind a `?` at the foot of the side panel (a popup; Esc closes it first), and it
  has no zoom buttons: Ctrl+wheel zooms at the pointer, Ctrl+0 fits, and the bar shows the
  zoom while zoomed. Under the capture: `<` and `>` for the previous and next Capture, its
  views between them; Tab / Shift+Tab step through the views. Caption… moved to the foot of
  the side panel, away from Close; C opens it. `/` focuses the search. Every pick shows in the
  outliner, and Shift+click on a row adds or removes one. N writes a note anywhere in the
  overlay: on the capture, on the run selected in the Runs view, or on the run being played.
  Every overlay button has a tooltip: what it does and its key.
  In the note editor, Ctrl+R is Link… (and Insert while linking); what to link is picked
  exactly as anything is — click, Shift+click for several, the outliner and its search — and
  each pick gets its link, in order. A depth view is shown with its contrast
  stretched (nearer is still brighter, nothing drawn stays black; the file is unchanged), in
  the modal and on thumbnails; R or "raw depth" shows it as captured. Links in notes are blue and underlined, apart from code.
  A mouse button bound to an overlay action no longer takes the modal's drag.
- The Runs view's run detail has a typographic hierarchy: the run's name as a heading,
  sections (Summary, Notes on the run, Captures) under rules. It lists only the notes on
  the run; a capture's notes are in its modal, beside the capture (under it in a narrow or
  portrait window), and its thumbnail shows how many it has. Naming a run or a capture is a
  small dialog (Enter saves, Esc cancels) instead of a field always on screen.
- The overlay fits any window, from 640 × 480 to 4K and portrait, at every
  `--overlay-scale`: the controls column shrinks to the window and scrolls, the Runs view
  narrows beside the controls or covers them (it half-covered them under ~1150 px), and
  stacks its list above the run when narrow; long paths and labels wrap. The demos take
  `--size <w>x<h>`.
- The overlay's select mode works in a game without mesh picking (`physics_3d`): it casts
  its own ray at the meshes under the pointer. It selected the window there — bevy_picking
  reports the window under every pointer, and that was the only hit.
- The overlay's Capture says when a build with the physics view takes no physics capture
  because the game doesn't run avian3d's `PhysicsDebugPlugin` (it skipped the view without
  a word).
- `scripts/pack-run.sh`: a finished run folder as one `<run>.tar.zst` (zstd -19), for
  keeping or sending — a run writes uncompressed while the game plays. 10 hours of recording,
  278 MB, pack to 28 MB in 13 s on 16 cores. `scripts/recording-bench.sh` measures the
  alternatives (MessagePack, postcard, bitcode; gzip, lz4, zstd while recording) on a
  generated playtest.
- With `log_capture_layer`, the whole log of the run is written to its `log.txt`: every
  line that passes `LogPlugin`'s filter, uncut, with time and frame, including the lines
  logged before the harness started and the harness's own network targets that the `logs`
  tool leaves out.
- A capture's poll and `.json` sidecar name its view (`debug_view`: `plain`, `depth`, …).
  The overlay labels each view's file (`<ms>-human-depth.png`), and its notes link every
  view of the Capture (`views`, next to `capture`); `game/note` takes `views`.

### Fixed

- **Packaged crate now includes overlay `.html`/`.css` assets** (review_0005 E01):
  `Cargo.toml`'s `include` list omitted `src/**/*.html` and `src/**/*.css`, breaking
  downstream `--features overlay`/`playtest` builds from crates.io, and packaged
  `src/overlay/tests.rs`, `src/record/tests.rs` and `src/record/bench.rs`. CI's
  `Publish dry-run` job now unpacks the `.crate` archive and checks it with
  `--features playtest,agent` and `--features physics_debug`.
- **Paused games no longer stall `wait_frames`, taps, `type_text {clear}` or `scroll_into_view`**
  (review_0005 E02): `GameTools::frame()` now reads `game/time`'s `updates` (`FrameCount`,
  which advances while virtual time is paused) instead of `frame` (`GameFrame`), and
  `game_frame::install` ensures `FrameCountPlugin` is present.
- **`plan_check` runs preconditions for built-in and custom host tools** (review_0005 E03,
  E12): built-in tool names map explicitly to their `game/*` methods, custom tools bind
  their method via `HarnessTool::with_method`, and object entries with omitted `arguments`
  (`{"tool": "type_text"}`) validate required arguments against `{}`.
- **Port-reservation failure never overwrites a running game's token file** (review_0005 E04):
  `reserve_port` returns a typed `PortReservation`, and on `Unavailable` (e.g.
  `--mcp-port-exact` on a taken port) `BevyMcpHarnessPlugin::build` disables `mcp_listener`
  before `install`/`resolve_token`, leaving the existing game's token file intact and
  recording `mcp_port: null` in `run.json`.
- **In-process playtest agent (`--playtest`) fixes** (review_0005 E05): `enable_tools`
  refreshes the runner's active `specs` so newly enabled tools work immediately; `connect()`
  failures exit headless games with code 2 via `game/exit` instead of hanging; final-turn
  tool results flush to `agent/transcript.jsonl` on every exit path; tool-call timeouts are
  capped to the remaining wall-clock budget; `tools.allow` accepts `"submit_report"`; and
  unknown-tool errors count consistently in `tool_calls`.
- **Headless servers without `RenderPlugin` report headless** (review_0005 E06):
  `RenderAvailable` detects whether `RenderPlugin`/`RenderApp` is installed (reconciled in
  `Plugin::finish`), so dedicated servers on `MinimalPlugins` report `rendering: false`,
  `screenshots_available: false`, `display: "headless"` in `run.json`, and fail
  `game/screenshot` in `plan_check`.
- **Read-only polls no longer bloat `frames.jsonl` or `summary.tool_calls`** (review_0005 E07):
  `recorder::is_read_only` now excludes `game/state`, `game/ui`, `game/cameras`,
  `game/entities_on_screen`, `game/find`, `game/inspect`, and `game/time` `status`/`report`.
- **`click_node` and `click_entity` synchronize steps on frames** (review_0005 E08): steps
  wait on update frames (with `step_delay_ms` as an optional minimum wall-clock floor) rather
  than fixed 50–80 ms sleeps that raced on slow/software renderers.
- **Default recording I/O errors no longer abort startup with `exit(2)`** (review_0005 E09):
  unwritable recording paths log an `error!` and degrade to `Phase::Off` (explicit `--replay`
  still exits with code 2 on failure).
- **Input validation, entity-id consistency, and edge-case fixes** (review_0005 E10–E14):
  `gamepad_input` and `keyboard_input` reject `tap`/`hold_frames` on non-button/reset calls;
  device resets cancel queued `PendingTaps`; `inspect` missing-component errors use
  `entity_label` (`bits (NvG)`); `annotate` `e:`/`ui:` anchors accept `NvG` ids; `curtain`
  expires stalled `CaptureInFlight` entries past `MAX_IN_FLIGHT_FRAMES`; deferred captures
  collect `marks` on the capture frame; typing in the overlay no longer leaks stray
  `Released` events into recordings; `find_method`/`inspect_method` return errors instead of
  panicking when `AppTypeRegistry` is absent; `INSTRUCTIONS` mentions the `human` tool group;
  examples populate `game_build!()`.
- **Notes can be typed over a game's modal menu**: while the overlay is open, the game's
  `HtmlModal` roots aren't modal (closing gives the marker back). A visible modal kept
  bevy_markup's focus inside it, so the note box lost the focus every frame and took no
  text over a pause menu or an options screen.
- **The overlay frees the cursor**: opening it unlocks and shows the primary window's
  cursor, also when the game locks it again every frame, and closing restores what the
  cursor was. A first-person game's locked cursor couldn't point at the overlay.
- **Escape (and every other key, button and pad input) under the open overlay never reaches
  the game's input readers**: the overlay empties the input inside bevy's `InputSystems`,
  so a reader ordered after that set, as bevy_enhanced_input's are, never sees it. Placed
  only after the set, the overlay could lose that race, and Escape closed the game's menu
  under it.
- A `screenshots_dir` outside the run folder is warned about at startup: the overlay's Runs
  view, notes about captures and run packs read the run's `captures/`, so they missed such
  captures without a word.
- `exit_game` writes its `AppExit` in `Last`, in bevy's
  `ExitSystems`, where a closed window writes its own: a game system ordered after that set
  now sees it before the app ends — to leave a server first, say. It was written after
  `Last`, where no game system could react.
- **A game without window input no longer panics when recording**: a dedicated server on
  `MinimalPlugins` (no `InputPlugin`/`WindowPlugin`) failed the recorder's input collection
  on its first frame ("Message not initialized"). The recorder skips input collection
  there and records frames as before, and the overlay (`playtest`), which needs input, isn't
  installed without `InputPlugin`.
- **`render_debug` without a renderer is quiet**: the debug-view overlay plugin is added
  only when the app has `RenderPlugin`, so `--no-render` games and servers no longer log
  "Sub app did not exist" for its resource extraction.

- **The overlay's tooltips are readable wherever their button is**: the text wraps inside
  the panel (a long one ran over the panel's edge and off the screen) at any UI and text
  size, and the panel follows the pointer: below and right of it, left of it at the
  window's right edge, above it at the foot, never off the window. A
  tooltip stays where it opened: the pointer can go onto it, and it stays while the
  pointer hasn't moved since it opened or is on it, going 2 s after it is neither, or at
  once when you click anywhere off it.

- **A replayed click reaches the UI**: replay now also writes the input as the window events
  picking reads, so clicks and hovers on UI and picked meshes happen in the replay too.
- **Opening the overlay lets go of fingers and gamepads**, as it did of keys and mouse
  buttons: a held stick or a finger on the screen no longer keeps acting in the game while
  the overlay is open, and the game no longer sees touches meant for the overlay.
- Clicking in the overlay's text fields (the note editor, the captions, the search) moves
  the cursor: two quick clicks at different places selected a word, and a third the whole
  text. A double or triple click now needs its clicks within 4 px of each other.
- The overlay no longer rebuilds its panels on frames where nothing changed: polls marked
  them changed every frame. The Runs view takes 0.6 ms a frame instead of 2.8 (120 runs,
  release), and the frame number in the controls and the running run's frame count refresh
  a few times a second.
- The overlay panel's buttons no longer jump on Step: the step's frame read as "running" and
  swapped Resume for Pause.
- A quick capture's (F5) plain view no longer shows the overlay's "Quick capture: capturing…"
  line: there is no line while capturing, and a line that appears during a capture starts
  hidden.

- A game whose window was closed ended its run as `"exit": "dropped without AppExit"`:
  `run.json` read the exit in `Last`, unordered with bevy's `exit_on_all_closed`, which
  writes it there. It is read after the frame's last schedule now.
- `physics_debug` broke the build of every avian3d game on `f64`: it took avian3d's
  `parry-f32` backend, and avian3d refuses two. It still takes `parry-f32`;
  `physics_debug_f64` takes `parry-f64`.
- A tool argument named `format` was dropped from its schema by the compactor, and calls
  naming it were refused as unknown arguments.

## [0.5.0] - 2026-12-16

Fixes from [review_0001](docs/agents/reviews/review_0001.md) and
[review_0002](docs/agents/reviews/review_0002.md) (finding ids in brackets), and
robustness testing ([ADR 0012](docs/agents/adr/0012-robustness-testing-property-fuzz-mutation.md),
[ADR 0017](docs/agents/adr/0017-four-fuzz-drivers-mcp-target-sealed-findings.md))
with the bugs it found.

### Security

- Dependency minimums raised past known advisories, so a host's own resolution can't pick the
  vulnerable versions: `rmcp` 3.15 (its Streamable HTTP server cached tool schemas without a
  bound, RUSTSEC-2026-0461), `serde_json` 1.0.157 (parsing a `Value` from untrusted input —
  BRP params, MCP arguments — could overflow the stack, RUSTSEC-2026-0650) and `tokio`
  1.53.3 (RUSTSEC-2026-0386). The lockfile is updated too, which also moves the loopback
  client's rustls, rustls-webpki and webpki-roots past their advisories.
- **A single BRP request crashed the host app**: `game/entities_on_screen` passed the
  caller's `camera` id to `Entity::from_bits`, which panics on bits that aren't a valid
  entity (`{"camera": 18446744069414584320}`), and BRP is reachable from any web page in the
  developer's browser. Entity ids from the network now go through `try_from_bits` and invalid
  ones are `invalid params`; `game/screenshot`'s `camera` shares the parser.

### Added

- `McpHarnessConfig::app_name`: the game's name on the annotation stamp, now three lines —
  `<app_name> at <commit>`, `<UTC time> · bevy_mcp_harness <version>`, `annotated by
  <model>`. Unset, it is the executable's name; `client_info` reports it as `app_name`.
- **The `physics` debug view is back** (`physics_debug` feature, avian3d 0.8 on Bevy 0.20).
  `debug_view: "physics"` captures the frame with Avian3D's collider gizmos (every collider's shape) drawn over
  it, for that capture only. The game adds avian's `PhysicsDebugPlugin` itself. The harness
  doesn't, because adding it would show the collider gizmos to players and un-hide hidden rigid
  bodies. Without the plugin, or without physics running, the view answers with what to add.
  The toggle never marks the gizmo store changed, so the game's mesh visibility is left
  alone. The new `physics_3d` example shows it: the barrel's box collider is visible only in
  that view.
- `examples/quest_3d.rs`, a fourth demo game: a third-person castle courtyard (goblins, a ring,
  a gate, a chest) played over MCP by `tests/demos.rs`. The README opens with a frame of it
  annotated by an agent, and the game's log of that run.
- **Annotated screenshots** — `game/annotate` + `game/annotate/get` (MCP `annotate`, group
  `report`): the agent writes SVG in the capture's pixels, with anchors
  (`{{e:enemy_0.cx}}`, `{{ui:Play.bottom+8}}`, `{{m:3.x}}`, `{{image.w-200}}`) resolved from
  the capture's sidecar, and the harness draws it onto a copy of the capture
  (`<capture>-<label>.png`, plus the drawn `.svg`) and shows the result. Only a checked SVG
  subset is accepted (no references, files, filters or scale transforms; bounded size, depth
  and dash cost), because the overlay is rendered in the game process. Text that runs past an
  edge, or past the panel drawn behind it, is reported with the amount. Text renders in the bundled DejaVu Sans (regular and bold), falling back
  to system fonts. New dependency: `resvg` 0.50.
- `{{utc}}` in an `annotate` overlay writes the time of the annotation in UTC, and the MCP
  tool `utc_now` (group `report`) returns the current time in UTC from the game's clock —
  for dates in reports and the stamp the playtest skill now requires on every annotated
  image (`annotated by <model> at <commit>` / `<time> · bevy_mcp_harness <version>`, set
  in bold so it stays legible when the image is viewed small), without a shell or a guess.
- `game/client_info` reports `harness` and `harness_version`, and `{{harness}}` writes
  `bevy_mcp_harness <version>` into an overlay. The version is the crate's release, or
  `<unreleased>` when the code runs ahead of it: `main` past the release tag, or local
  changes. A new `build.rs` decides this at build time.
- The screenshot sidecar (`<capture>.json`) also records the frame's `ui` rows and `marks`.
- **Fewer tools listed, more available**: an MCP session lists 12 core tools plus the host's
  own; `enable_tools` adds groups (`scene`, `world`, `time`, `input`, `checks`, `all`) and
  notifies the client (`tools.listChanged`). Unlisted tools stay callable.
  `McpHarnessConfig::tool_profile` (`ToolProfile::Core` / `With` / `All`) picks the starting
  list. Tool schemas are compacted and the descriptions rewritten shorter: the default
  `tools/list` went from ≈ 7k tokens (22 tools) to ≈ 3k (13).
- **The game's log** — `game/logs` (MCP `logs`): warnings and errors (or any level) since
  the agent last read, with the frame each was logged on, filterable by text and target.
  The host passes `bevy_mcp_harness::log_capture_layer` as `LogPlugin::custom_layer`.
- **`click_entity`** (group `scene`): click a 2D/3D object by name or id; presses only where
  bevy_picking hovers that entity, trying points around the center when something covers
  it, and names the occluder or the missing picking backend otherwise.
- **`aim_at`** (group `scene`): mouse-look aiming in a closed loop that learns the game's
  mouse gain (motion counts per pixel) and returns it for the next call.
- **Step scripts**: `step_frames` / `game/time` `step` take `inputs` (keyboard, mouse and
  gamepad calls for exact frames), `record` (values read after every frame) and `until`
  (stop on the frame a condition holds); the answer says `stopped_by`. `{"action":"report"}`
  reads the last step's report.
- **Waiting on the world**: `wait_until` `source: "world"` on one reflected value with
  `op`, polled in real time or, with `max_frames`, stepped frame by frame. `inspect` takes
  `component` + `path` to read one value.
- **A default `game/state`** when the host registers no hook: every reflected `State<T>` and
  the game's reflected resources.
- **Set-of-marks screenshots**: `screenshot {"marks": true}` numbers the on-screen entities
  and clickable UI nodes on the served image and returns the table of marks.
- **`game/ui` diffs**: a re-read that changed answers `{diff: {added, removed, changed}}`
  when that is smaller than the node list.
- `game/entities_on_screen` answers the camera's `viewport`.
- The README describes how a game can expose its own save/load to an agent.
- **Frame stepping and time control** — `game/time` (MCP `time_control`, `step_frames`):
  pause / resume / speed for `Time<Virtual>`, and `step`: exactly N frames of a fixed length
  with keys held, then paused again. `step_frames` returns the new `game_state` and
  optionally a screenshot. Real-time games can now be played deterministically, frame by
  frame.
- **World access over MCP** — `game/find`, `game/inspect`, `game/set` (MCP `find_entities`,
  `inspect`, `set_value`): find entities by name and components, read reflected components
  and resources, write one field, all by short type names (`Transform`, `Score`).
- **Typing** — `game/type` (MCP `type_text`): a whole string (up to 2000 characters) as the
  key presses that type it, Shift included; `\n` Enter, `\t` Tab, `\b` Backspace.
- `game/ui` reports widget state: `name`, `role` (from the accessibility node), `value` (a
  text field's contents, a slider's value), `checked`, `focused`, `disabled`. Every
  `bevy_ui_widgets` widget is `clickable` without a host hook; `text_contains` also matches
  values.
- `click_node`'s `text_contains` also matches a node's `value` and `name`.
- Three demo games — `examples/menu_ui.rs`, `arena_2d.rs`, `fps_3d.rs` — each documented with
  the agent walkthrough it supports; `tests/demos.rs` plays all three over MCP.
- `game/cameras` reports `order` and `parent`.

- `examples/headless.rs` has a small static 3D scene: five named primitives (ground, cube,
  sphere, torus, cylinder) with PBR materials, a shadowed directional light, a point light and
  a named `main_camera` — so `entities_on_screen`, the screenshot tables and the `debug_view`
  overlays have content. Its render-less composition adds `TransformPlugin`.

- Robustness testing (ADR 0012): a `fuzzing` feature exposing `bevy_mcp_harness::fuzz`
  (`#[doc(hidden)]`, not covered by semver — the in-process BRP harness, a served-app
  launcher, fuzz entry points); integration suites under `tests/` (hostile params to every
  method, a model-based input-mock state machine, MCP validator properties, arbitrary bytes,
  fuzz-seed replay, and the real listeners over loopback HTTP); cargo-fuzz targets `brp` and
  `pure` with committed seeds (`testing/fuzz/libfuzzer/`, `scripts/fuzz.sh`); nightly fuzzing
  and weekly mutation testing workflows (`scripts/mutants.sh`).

- MCP tools `cameras` and `entities_on_screen` (proxies to `game/cameras` and
  `game/entities_on_screen`, which a pure-MCP agent couldn't reach before) [A16].
- `game/screenshot/get` takes optional `path` (poll that capture) and `refresh` (serve the
  image even when unchanged); the MCP `screenshot` tool takes `refresh` [A03, A13].
- `annotate` takes `stamp: {model, commit, corner?}` and draws the provenance plate itself:
  bold, sized to its text, 16 px from a corner, with the UTC time and harness version written
  by the harness. `svg` may be left out to stamp only [F01].
- Screenshot responses and sidecars carry `frame`, the frame the capture shows [B01, F02].

### Fixed

- **Screenshot tables and annotation anchors described a later frame than the image**: the
  `entities` table, the `ui` rects and `state` were read when the capture was first polled.
  On a running game, a box landed 34 px off a moving player. They are now recorded in the
  frame the capture is taken (`state` too) [B01, F02].
- **A rejected `physics` capture left the cameras reordered** (with `camera`, the other
  cameras on the target stayed off) until the next successful capture. Every check now runs
  before the request changes anything [B02].
- **A second deferred capture silently dropped the first** (its file was never written, and
  its poll answered `ready:false` until the tool timed out); a second wireframe request
  could leave wireframes on for good. Captures are now one at a time: a request while one is
  in flight is refused with its path, and the MCP `screenshot` tool waits and retries [B03].
- **`build.rs` recompiled the crate after every `git status`, `add` or `fetch`** in a checkout.
  It now watches the index only while `HEAD` is tagged [B04]. A `cargo package
  --allow-dirty` build no longer reports itself as the release [B05].

- **The agent's mouse missed in a window on a HiDPI display**: positions were written to
  bevy_picking in physical pixels, which it reads as logical for a window — on a scale-2
  display every `move_to`, `click_node` and `click_entity` landed at twice the distance,
  off the window. Positions now convert at that boundary (offscreen images were unaffected).
- **Classic `Button` + `Interaction` menus ignored the agent in a window**: upstream follows
  only the OS cursor there. The harness's `Interaction` driver, which already did this on the
  offscreen image, now covers the primary window too; a person's own clicks are unchanged.

- **Classic `Button` + `Interaction` menus never fired on the offscreen target** (upstream
  `ui_focus_system` only updates `Interaction` for window cameras), while `click_node`
  reported success. The harness now drives `Interaction` there with upstream's rules, and a
  click changes it once per press.
- **A click on a row scrolled out of view landed on whatever was drawn there**: `game/ui`
  reported layout rects. Rows are now cut to their scroll area / clip (`clipped: true`) and
  left out when fully hidden.
- **`click_node` reported `clicked: true` for a node it never reached**. It now checks the
  pointer is over the target before pressing and fails, naming the covering node, when an
  overlay is on top.
- **Shift was ignored**: `ShiftLeft` + `KeyA` typed `"a"`, and punctuation keys typed
  nothing. Keys now follow a US layout with Shift applied.
- **Text fields couldn't be focused by clicking on a render-less host** (bevy's
  click-to-focus needs a primary `Window` entity): the harness spawns an inert one for
  `OffscreenMode::Owned` hosts that have none. `examples/headless.rs` adds
  `InputDispatchPlugin`, which delivers key presses to the focused field.
- **The first screenshot of a 3D scene showed only the UI**: it was taken while the scene's
  shaders compiled. A capture now waits for compiling pipelines (at most 300 frames).
- After a failed `click_node`, the agent's next `ui_tree` came back `unchanged` with no
  nodes: the tool's own UI read counted as seen. Tool-internal reads no longer touch the
  suppression state (`game/ui` `peek`).
- `game/cameras` reported a child camera's local transform (a first-person eye sat at the
  origin whatever the player did); it now reports the world position and angles.
- `entities_on_screen` sorted by distance to the camera, which in 2D ordered sprites by how
  far from the screen center they are; it now sorts by depth along the view axis (2D:
  front-most first, depths may be negative). `-0` depths read `0`.

- `game/entities_on_screen` (and the screenshot `entities` table) on a render-less host: the
  camera's `clip_from_view` stayed identity, so every projection fell outside the frame and
  the table was empty; and with no frustum computed, visibility culling kept or dropped meshes
  at random. The `no_render` shim now sets the projection like `camera_system` does, and the
  harness adds `CameraProjectionPlugin` when missing (next to `VisibilityPlugin`).
- A `debug_view` capture whose pipelines were still compiling after the fixed 5-frame warm-up
  came back black (`normals` right after `depth`, on a mesh scene). The capture now also waits
  until no render pipeline is compiling (at most 300 frames).

- **Mocked keys and mouse buttons now produce `just_pressed`/`just_released`** [A01]. They
  are injected as `KeyboardInput`/`MouseButtonInput` messages instead of being written to
  `ButtonInput` from `RemoteLast`, where the next frame's `clear()` wiped the edge before any
  `Update` system could read it. Keys also carry a US-layout logical key and text, so
  `ButtonInput<Key>` and text inputs see them.
- **The gamepad mock sets digital state too** [A01]: it injects `RawGamepadEvent`s, so
  `Gamepad::pressed`/`just_pressed` work alongside `Gamepad::get` (analog), with the pad's
  dead zones applied.
- The screenshot unchanged-suppression hashes the served view, so a crop or downscale of an
  unchanged frame is served instead of answering `unchanged` with no image [A02].
- The MCP `screenshot` tool returns a JSON text block (`path`, `state`, `entities`,
  `alignment`, `unchanged`) before the image, never an empty result; it polls its own
  capture by path (never the previous one), and a poll timeout is an error [A03].
- `entities_on_screen`, the screenshot `entities` table and `debug_view` share one default
  camera: the topmost active 3D camera on the capture surface, never the harness's UI
  camera (which projected the scene to a 1×1 box at the centre) [A04]. Projections are in
  physical pixels, like the screenshot and `game/ui` [A09].
- `input_sequence` validates the whole script before sending anything, clamps `tick_ms`
  (a negative value panicked the handler and hung the client), enforces the 3600-tick
  budget across all steps, and reports a failing step with what already ran [A05].
- `game_assert` accepts only the `game_state`/`game_ui` sources; any other source used to
  call the matching `game/*` method (a capture, an input mock) [A06].
- Camera-targeted captures show that camera's view alone: the other content cameras on the
  target are deactivated for the capture, and the UI stays on top in the same frame [A08].
  `keep_ui_camera_drawn_last` only considers active cameras. `debug_view` with `camera`
  restores the camera's order afterwards.
- The MCP→BRP client reuses one connection pool and times out after 30 s instead of hanging
  on a frozen app [A10].
- `click_node` waits a frame after the release before reading the post-click UI [A11].
- `wait_until` rejects `text_contains` together with `path`+`equals`, and an omitted `path`
  compares the whole payload; equality compares integers exactly (entity ids above 2^53)
  [A12].
- Capture labels are sanitized (a `/` made the capture vanish), same-millisecond captures
  sort after the original, and captures are encoded off the main thread and renamed into
  place; polls without a crop or downscale serve the file without re-encoding [A14, A15].
- BRP input errors (unknown key, bad crop, …) are JSON-RPC `invalid params` (-32602), not
  internal errors.
- `input_sequence` summed `ticks` with a wrapping add in release builds:
  `[3000, u64::MAX - 2999]` passed the 3600-tick budget and its sleep then overflowed a
  `Duration` on the MCP server thread (a debug build panicked at once). A step naming two
  devices (or a device and `ticks`) ran one and dropped the other; it is now rejected.
- `click_node`'s `rect` selector never matched: it compared the dump's integer rect to the
  caller's float rect by JSON equality (`560 != 560.0`).
- `game_assert` `text_contains` without a string needle passed vacuously (an empty needle is
  in every text); it is now a failure with an error.
- `game/entities_on_screen` with an unparseable `camera` silently used the default camera;
  it is now `invalid params`.
- `debug_view` and wireframe captures `expect`ed an offscreen target (a panic in windowed
  hosts) and a camera despawned before the capture frame panicked; they capture the primary
  window, and the despawned case drops the capture and restores the camera state.
- `game/ui` on a host without `UiPlugin` panicked; it now returns an error.
- A device reset in the same frame as a press (BRP answers every pending request in one
  frame) missed that press — it was still a message, not yet in `ButtonInput` — and left the
  key, button or gamepad input held. Resets now apply the frame's pending input messages
  first (found by the `brp` fuzz target; its crash inputs are committed seeds). The mouse
  reset now reports `released` like the keyboard and gamepad resets.
- `annotate`: an attribute set both directly and in `style` (`stroke-width="3"
  style="stroke-width:0"`) was written twice, so the sanitized overlay was not
  well-formed XML and usvg refused it. It is now written once, with the `style`
  value (CSS precedence). Found by fuzzcheck.
- `annotate`: a stamp `model` or `commit` holding U+FFFE or U+FFFF (not XML characters)
  failed as "not well-formed XML" in the overlay; the field is now refused by name. Found
  by honggfuzz.
- A screenshot asked for as the game starts came back all black: the capture waited for
  compiling pipelines, but before the renderer's first frames none are queued yet. It now
  also waits for the first three rendered frames (seen at frame 1 on lavapipe, where those
  frames take seconds).

### Changed

- **Breaking:** the public API is the crate root only. The `brp`, `mcp` and `headless`
  modules are private: the MCP tools' argument structs, the BRP handlers and helpers, the
  headless systems and `start_mcp_server` were never meant for hosts, and each new tool
  argument was formally a breaking change. Still public at the root: `BevyMcpHarnessPlugin`,
  `McpHarnessConfig`, `OffscreenMode`, `ToolProfile`, `register_game_method`,
  `register_game_method_with_precondition`, `BrpClient`, `HarnessTool`, `log_capture_layer`,
  `isolated_screenshots_dir`, `OffscreenRenderTarget` (its handle and `size`; `new` is
  internal), `NoRenderMode`, `HeadlessUiCameraBootstrap`, the hook types and the constants.
  `LogBuffer` and `LOG_CAPACITY` are no longer exported (a host had nothing to call on them).
- **Breaking:** `McpHarnessConfig` has two new public fields, `tool_profile` and `app_name`.
  A host that builds it with `..Default::default()` (as the examples do) needs no change; one
  that lists every field must add them.
- The deferred capture runners run in `Last` (were `Update`), after transforms and UI layout
  are propagated, so a capture and its record show the same frame [B01].
- `rust-version = "1.97.1"` (Bevy 0.20's own minimum) [B10].
- **Annotation text defaults to Iosevka Slab Mono Fixed** (bundled, regular and bold, a
  0.28 MB WOFF2 subset covering Latin, Greek, Cyrillic, arrows, math, box drawing, blocks
  and Braille). It is monospaced with no ligatures: every character is exactly half the font
  size wide, so agents size panels by character count, and ASCII-art tables and charts line
  up. It replaces DejaVu Sans as every generic family. DejaVu is no longer bundled, so the
  package is 1.2 MB smaller, and characters outside the subset fall back to the system's
  fonts. Existing overlays render narrower than before.
- **MCP tools reject arguments they don't declare** (`invalid params`, -32602). The error
  names the nearest real argument and lists them all. A misspelt argument used to be dropped
  without a word: `screenshot {"debug_view": "physics"}` took a plain capture, because the
  tool's argument is `debug_views`. This applies to host `extra_tools` too. A client that
  sent extra fields on purpose now gets an error.
- The demo games open a window by default, playable with a keyboard and mouse while an agent
  plays over MCP: `--offscreen` renders without a window (the old `--render`), `--no-render`
  runs without a GPU (the old default). `fps_3d` captures the mouse on a click (Esc releases
  it), and the games fit windows of any shape.

- The unchanged suppression of `game/ui` and `game/screenshot/get`, and the new log cursor,
  are kept per MCP session (BRP callers: a `client` param) and, for `game/ui`, per filter.
  A second agent's first read is a full one; it used to come back `unchanged` for a view
  only the other agent had seen.
- `tests/demos.rs` plays the new tools in the three demo games.
- MCP tool results are compact JSON (they were pretty-printed: about a third more tokens).
- **Breaking: an MCP tool call with an argument the tool doesn't declare is `invalid params`**
  (-32602), naming the nearest declared argument (`did you mean debug_views?`) and listing
  them all — built-ins and host `extra_tools` alike. Unknown arguments used to be dropped
  without a word: `screenshot {"debug_view": "physics"}` took a plain capture. Schemas with
  combinators or open `additionalProperties` are not checked.
- A BRP execution error in an MCP tool is a tool result with `isError: true` (the agent sees
  the game's message) instead of a JSON-RPC error; malformed calls stay JSON-RPC errors.
  `game/screenshot` in `no_render` is such a result.
- `game/ui` no longer repeats its long explanatory `note` in every response, and
  `game/cameras` drops its `note`.
- The `mouse_input` description says which way the wheel scrolls (negative `y` = down).
- `bevy`'s `bevy_input_focus` feature is enabled (for `InputFocus` in `game/ui`).
- A zero-size `crop` (width or height 0 after rounding) is `invalid params`; it used to be
  served as a 1×1 image with a meaningless `coordinate_scale`.
- BRP methods parse their params into typed structs. A wrongly typed field is now `invalid
  params` naming the field (`refresh: invalid type: string "yes", expected a boolean`); it
  used to be ignored silently (`"refresh": "yes"` was no refresh, `"dx": "a"` a zero move).
  An explicit `null` reads as "not given" for every optional field (`"camera": null` is the
  default camera; it used to be an error), and an unknown `input` kind lists the accepted
  ones. `game/gamepad` rejects an axis `value` that overflows `f32`.
- The published crate carries only the library, the example, the four documents
  `read_guide` serves, the changelog and the licenses (an `include` allowlist). Earlier
  packages also shipped the repository's agent workspace (`.aiwg/` with its activity log,
  `.claude/` hooks and skills, `CLAUDE.md`, `WORKSPACE.md`), the design docs and the
  `tests/` suites.

- `examples/headless.rs --render` composes with a primary `Window` entity (no OS window:
  winit stays off). bevy_picking 0.20 casts no ray without a primary window, even for image
  targets, so mouse clicks on a headless host reached UI nodes but never meshes or sprites.
  The README, `AGENTS.md` and the playtest guide (§4b, §7, §11) describe the setup for hosts
  whose tests click the world.
- The README and `AGENTS.md` state that BRP accepts cross-origin `text/plain` POSTs and
  foreign `Host` headers (`bevy_remote` checks neither), so a web page can drive a running
  harness build; the MCP listener rejects them [A07]. Agent docs updated for bevy 0.20, the
  test suite, the 16-tool list and the session-based MCP transport [A16].

### Testing

- Fuzzing runs four drivers — cargo-fuzz, honggfuzz, fuzzcheck and test-fuzz (AFL++) —
  over three targets, nightly. The new `mcp` target drives the served app through both
  real listeners: tool calls with fuzzed arguments, raw JSON-RPC, hostile headers, raw BRP
  bodies, with every request answered in time and a panic on any thread a crash. Findings
  are encrypted with `age` before upload (`scripts/fuzz-triage.sh` decrypts and replays
  them), and `cache.yml` builds each fuzz driver's and the mutants' dependencies once
  instead of in every job (ADR 0017).
- `tests/render.rs` runs the capture path on a Vulkan device — CI uses lavapipe, Mesa's
  software Vulkan: the start-up capture, the `depth`, `normals` and `wireframe` views, a
  camera capture (the cameras put back), marks (on the served view only) and the physics
  view (the collider gizmos for one capture). The lib tests complete captures without a
  device by firing `ScreenshotCaptured` themselves, covering the encode and every
  restore. The demo games stop on SIGINT, so their coverage counts.

## [0.4.0] - 2026-10-09

### Changed

- **Bevy 0.20** (the 0.4 line; the 0.3 line stays on bevy 0.19.1). The minimal-Bevy
  feature list is unchanged (all nine features exist in 0.20); `bevy_dev_tools` bumps with
  it. Host-facing behavior changes:
  - **`physics_debug` is absent on this line.** The newest avian3d (0.7) requires
    bevy `^0.19`, so no avian3d release compiles against bevy 0.20 — keeping the feature
    would break every `--all-features` build. `debug_view: "physics"` now returns a clean
    error instead of silently producing a plain capture (the previous no-feature fallback,
    a latent bug this exposed). The feature returns when avian3d updates.
  - **`game/ui` reads bevy 0.20's widget state**: the dump now also reads
    `bevy_ui::Pressed` and marks hover from the **hover map** (bevy 0.20's `Hovered`
    component is opt-in — only maintained on entities that already carry it, so it never
    appears on a widget button). A hovered/pressed state on a label child propagates up to
    the kept interactive ancestor (the fold), matching the legacy `Interaction` semantics:
    a hovered widget button reads `Hovered`, not `Idle`. Verified live end-to-end: Idle →
    Hovered → Pressed → Hovered on the example's widget button.
  - The example migrates to the `ui_widgets::Button` widget (`ButtonPlugin` observers +
    `InputFocusPlugin` in the render-less composition — `DefaultPlugins` provides both in
    the rendered branch) and registers a `clickable` hook for the new widget — the
    documented extension point, since the harness's default `clickable` convention (legacy
    `Interaction`) is unchanged and `bevy_ui::Interaction` remains deprecated-but-maintained
    in 0.20 (bevy's own `Button` still requires it). Legacy-UI hosts see no behavior change.

### Added

- **Test suite** — 34 unit/scene tests + 3 property tests (`proptest`
  dev-dependency), targeting the code where the real bugs lived:
  - **Tier 1 (pure functions)**: the hand-maintained name tables written as
    exhaustive-variant matches (a bevy rename/addition of `GamepadButton`/
    `GamepadAxis`/`MouseButton`/`RenderDebugMode` fails to *compile*, forcing
    the parse-table update instead of a silently-unreachable mock);
    `parse_crop`'s boundary contract; `encode_served_view`'s crop/downscale
    math against synthetic PNGs; the alignment block's IHDR parse and
    unknowable-scale null; `UiFilter` semantics; the unchanged-suppression
    hash's determinism and sensitivity.
  - **Tier 2 (`no_render` test scenes)**: the render-less composition booted
    for real (UI layout and picking are render-free logic) — a boot canary
    that would have caught the 0.20 `InputFocus` panic and the
    `ButtonPlugin` double-add before the example did; the
    `Interaction`/`Hovered`/`Pressed` projection asserted over constructed
    trees and component states; the `clickable` hook; unchanged-suppression
    behavior; and the `entities_on_screen` projection against hand-set
    `Camera.computed` values (the same public fields the render app writes).
  - **Property tests**: `parse_crop` (512 cases, LLM-plausible numeric
    domain — clean reject or four rounded counts), `encode_served_view`
    (256 cases — dims follow the crop-then-fit formula exactly, output
    decodes, crop pixels are pixel-identical to the clamped sub-rect), and
    the interaction fold (64 cases — random UI trees with random states;
    clickable rows read the strongest state of their first-clickable-ancestor
    group, covered rows fold, uncovered rows keep hover). Shrunk failures
    persist to `proptest-regressions/` and re-run on every test invocation.

### Fixed

- **`entities_on_screen` depth was camera-distance to the LOCAL AABB
  center** — every origin-centered mesh read as camera-to-world-origin
  (measured live: 141.48 for the level camera, 0.0 for the spawn cameras),
  breaking the nearest-first sort. Depth is now the distance to the world
  center. Caught by the projection tests; p19 (the 0.3.1/bevy-0.19 line)
  gets this at its bevy-0.20 migration.

## [0.3.1] - 2026-10-09

### Changed

- **Captures always save the full-resolution frame** ([ADR
  0011](docs/agents/adr/0011-always-full-res-captures-and-annotation-workflow.md)).
  The file on disk is
  never cropped or downscaled: `crop` and `max_dimension` now shape only the
  *served view* (`png_base64` — the token-efficient image the agent looks at),
  applied at poll time to the full-res file. The agent-facing tool surface is
  unchanged — this completes 0.3.0's documented "persistent, human-browsable
  record" intent rather than changing it; scripts that read the screenshots
  directory directly (report flows, file parsers) see full-resolution frames
  where they previously saw the downscaled/cropped view. The report/human
  artifact is the high-res file, and the coordinate tables (`entities`,
  `game/ui` rects) map onto it 1:1 — annotators draw directly on it, no
  scaling math.

### Added

- **Self-contained annotation sidecars** — every `<capture>.json` sidecar now
  carries the per-frame `entities` projection table and an `alignment` block
  (the file's `png_size`, the `capture_size`, and the served
  `view` `{size, crop, max_dimension, coordinate_scale}`) beside the PNG path
  and the `state` snapshot. The per-frame entity table lived only in the poll
  response before — unrecoverable post-hoc, since `entities_on_screen`
  projects the *current* frame. A later session, a human, or the report flow
  can annotate an existing capture with no harness calls; the annotation
  convention (boxes/labels from the tables, `<name>-annotated.png` beside the
  untouched original) is documented in the playtest guide §6a and
  cross-referenced from the bugreport guide's Evidence section.
- [ADR 0011](docs/agents/adr/0011-always-full-res-captures-and-annotation-workflow.md)
  records the two-readers split and the annotation workflow.

## [0.3.0] - 2026-10-08

### Added

- **Render-debug views on screenshots** (`render_debug` feature;
  [ADR 0009](docs/agents/adr/0009-render-debug-views-on-screenshots.md)).
  `game/screenshot` accepts a `debug_view` parameter: `depth`, `normals`,
  `motion_vectors`, `deferred`, `deferred_base_color`, `deferred_emissive`,
  `deferred_metallic_roughness`, `depth_pyramid` (the `bevy_dev_tools` F1
  overlay), `wireframe` (`bevy_pbr`'s global `WireframeConfig` toggle), and —
  under the separate `physics_debug` feature — `physics` (Avian3D collider
  gizmos via `bevy_gizmos`, a persistent toggle rather than a one-shot
  overlay). Overlay and wireframe captures run through a two-phase deferred
  runner (apply camera state → warm-up frames for pipeline compile → spawn the
  capture → restore the camera's previous state on `ScreenshotCaptured`),
  which eliminates the warm-up race that otherwise made the first debug
  capture show the plain render. All views verified live against a real
  rendering host, pixel-level (depth 16.9 KB grayscale vs ~590 KB full-color;
  wireframe/physics confirmed by their green line pixels).
- **Batched debug views** (`debug_views` on the MCP `screenshot` tool;
  [ADR 0010](docs/agents/adr/0010-batched-debug-views.md)). One tool call
  captures N views of the same scene moment and returns N image blocks —
  instead of N round trips whose captures drift apart as the game advances.
  Each view's poll matches on the exact capture path its own `capturing`
  response returned, so captures cannot be attributed to the wrong view (a
  naive "newest PNG" poll did exactly that). `["physics", "wireframe",
  "depth"]` verified in a single call.
- **Entity-to-pixel correlation** ([ADR
  0008](docs/agents/adr/0008-entity-to-pixel-correlation.md)). The
  `game/entities_on_screen` BRP method — and the `entities` array embedded in
  every `game/screenshot/get` response — projects each visible `Aabb`-bearing
  entity through the active 3D camera into screenshot pixel space:
  `{entity, name, center, bounding_box, depth}`, sorted nearest-first. The
  same coordinates `game/mouse move_to` consumes, so "click entity X" is read
  off the screenshot response rather than estimated from the image. Entities
  are skipped behind the camera; UI cameras are never used for projection.
- **CI** (`.github/workflows/ci.yml`): a minimal-Bevy lib guard (the lib
  feature list must build without Bevy's default features — the wayland-sys
  regression that motivated 0.2.1 fails here if reintroduced), build/tests/
  clippy/docs across the feature matrix, examples, and a publish dry-run.
  Lib tests run in the all-targets job: dev-dependencies pull full Bevy, so
  the minimal-guard job must not see them.

### Fixed

- `entities_on_screen` projected `Aabb` centers in the entity's **local**
  space, placing every entity behind the camera (0 results) — AABBs are now
  transformed through the entity's `GlobalTransform` before projection, and
  the projected bounding box is computed from all 8 transformed corners
  (correct for rotated entities).
- The physics view's `PhysicsDebugPlugin` add panicked on hosts that already
  add it themselves (prototype_19's own UI code does) — the harness's add is
  now guarded with `is_plugin_added`.

## [0.2.1] - 2026-10-08

### Fixed

- **Minimal Bevy dependency.** The harness now declares `bevy` with
  `default-features = false` and only the features its code touches
  (`bevy_camera`, `bevy_log`, `bevy_mesh`, `bevy_picking`, `bevy_remote`,
  `bevy_render`, `bevy_text`, `bevy_ui`, `serialize`). Hosts whose Bevy is
  minimal — a headless dedicated server embedding the harness — no longer
  inherit Bevy's default set, which pulled `bevy_winit`/Wayland and broke
  GPU-less CI builds on `wayland-sys`'s `pkg-config` probe. Examples build
  against the full feature set via a dev-dependency; host builds of the lib
  never see it.

## [0.2.0] - 2026-10-08

### Added

- **Pre-flight preconditions.** `register_game_method_with_precondition`
  declares a `PreconditionFn` (`fn(&World, params) -> Result<(), String>`)
  per method, and the `{prefix}/plan_check` BRP method + `plan_check` MCP tool
  pre-flight an intended call sequence against those declarations — per-call
  `ok`/`reason` (unknown methods report the registered list). Advisory by
  design: the method's own checks remain the source of truth at call time. The
  built-in `screenshot` declares one (rendering enabled + a capture target).
  [ADR 0006](docs/agents/adr/0006-pre-flight-preconditions-and-no-pddl-planner.md)
  records why a PDDL planner was declined.
- **Token-efficiency tool set** ([ADR
  0007](docs/agents/adr/0007-token-efficiency-tool-set.md)):
  - **`game/ui` unchanged-suppression and filters.** The filtered node list is
    hashed; a re-read identical to the previous one answers
    `{unchanged: true, node_count, pointer, hovered_entities}` without `nodes`.
    Filters: `clickable_only` (the find-the-button read) and `text_contains`
    (case-insensitive). `refresh: true` forces a full dump.
  - **`wait_until` (MCP only).** Server-side polling with a timeout over
    `game_state` or `game_ui` — one call instead of a sleep/re-poll loop.
    Conditions: a dot-separated `path` + `equals` (numbers compare
    numerically), or `text_contains` for `game/ui`; returns `{met, attempts,
    elapsed_ms, last}`.
  - **`click_node` (MCP only).** Compound UI click: dump → match a clickable
    node (`text_contains`/`entity`/`rect`) → `move_to` its center → press →
    release → return the post-click full UI dump. One call instead of the
    dump/move/press/release/re-dump sequence.
  - **`screenshot` `max_dimension`** (64..=4096): downscales the encoded PNG to
    fit the long edge (aspect preserved, Lanczos3) — ~640 for overview checks
    costs ~4× fewer vision pixels; the capture stays full-resolution and the
    crop is applied before the resize.
  - **`input_sequence` (MCP only).** Scripted device-mock choreography:
    `{"keyboard": {…}}`/`{"gamepad": {…}}`/`{"mouse": {…}}` steps with
    `{"ticks": n}` waits, executed with internal timing. One call instead of a
    chain of mock calls with sleeps between.
  - **`game_assert` (MCP only).** Declarative verification:
    `{source, path, op, value}` expectations (`eq`/`ne`/`gt`/`gte`/`lt`/`lte`/
    `exists`/`text_contains`, numbers compared numerically) return compact
    pass/fail with only the mismatches and their actuals.
- **Orchestration-tools boundary.** Tools that sleep or iterate over time
  (`wait_until`, `click_node`, `input_sequence`, `game_assert`) are MCP-only —
  a BRP handler runs inside the app's frame loop and cannot block. Instant,
  single-shot tools stay BRP methods. [ADR
  0007](docs/agents/adr/0007-token-efficiency-tool-set.md).
- **Architecture Decision Records** in `docs/agents/adr/`: the extraction
  from prototype_19 (0001), the generalization boundary (0002), headless
  rendering ownership (0003), the bundled guides (0004), the extension
  ergonomics (0005) and the pre-flight design (0006).

### Fixed

- Built-in MCP tools double-prefixed their BRP targets under a non-default
  `method_prefix` (`game/game/ui`) — all built-in calls now go through one
  prefix-aware helper.

## [0.1.0] - 2026-10-08

First release. Extracted from prototype_19's `dev::tool_api`
([ADR 0001](docs/agents/adr/0001-extract-the-agent-tool-api-into-a-reusable-crate.md)),
with the generalization boundary of
[ADR 0002](docs/agents/adr/0002-generalization-boundary-what-stays-generic.md)
and the first real host adoption's ergonomics
([ADR 0005](docs/agents/adr/0005-extension-ergonomics-from-the-first-host-adoption.md))
already folded in.

### Added

- **BRP layer.** The Bevy Remote Protocol server (guarded — added only when the
  host hasn't, so hosts like Skein that own `RemotePlugin` coexist), with
  custom `game/*` methods:
  - `game/state` — the host-registered snapshot hook
    (`McpHarnessConfig::state_snapshot`), fused into every screenshot response
    and written to a `.json` sidecar beside each capture.
  - `game/client_info` — effective launch flags, ports, capture-target size,
    screenshots availability.
  - `game/cameras` — camera entities and poses (ids usable as `screenshot`'s
    `camera` param).
  - `game/screenshot` + `game/screenshot/get` — async capture to a persistent
    PNG (with optional `label`, `crop` in `game/ui` pixel space, `camera`
    targeting with automatic order restore), base64 on poll with
    **unchanged-suppression** for pixel-identical re-reads, the `game/state`
    payload fused into every response, and a `.json` sidecar per capture.
  - `game/ui` — accessibility-tree dump in screenshot pixel space:
    back-to-front `UiStack` order, rects, text (`Text`/`TextSpan` aggregation
    for buttons), `clickable`, interaction/hover state, the mocked pointer's
    position, and the hovered-entity set.
  - **Device-level input mocks** through the app input crate's real binding
    resolution: `game/gamepad` (the `Gamepad` `analog` map on a synthetic
    entity — the trap that a `digital` write compiles and silently does
    nothing), `game/keyboard` (`ButtonInput<KeyCode>` by exact `KeyCode` serde
    name), `game/mouse` (buttons + real `MouseMotion`/`MouseWheel` **events** —
    the accumulated resources are overwritten every frame — plus
    `bevy_picking`'s `PointerInput` pipeline for position and UI clicks).
- **MCP server.** rmcp Streamable HTTP (stateless) on its own thread; tools are
  thin proxies to BRP over loopback HTTP — all `World` access stays in BRP
  systems. Built-in tools: `client_info`, `game_state`, `ui_tree`, `screenshot`,
  `keyboard_input`, `gamepad_input`, `mouse_input`.
- **Agent guides bundled into the binary** and served via the `read_guide`
  tool (whole document, one `##` section by number/title prefix, or an index):
  the playtesting playbook, the bug-reporting skill, `AGENTS.md` and the
  README — zero-setup onboarding for an agent that only sees the MCP server.
- **Headless rendering support.** `offscreen_size` configures a shared offscreen
  texture that all cameras are retargeted into (with the camera-ordering
  invariants: exactly one clearer, the `IsDefaultUiCamera` holder drawn last,
  and a `Projection::set_changed()` nudge so late-retargeted cameras resolve
  their render target at all); a bootstrap UI camera exists before any content
  camera; and the agent cursor overlay renders the mocked pointer's
  position/hover/press state into captures. `no_render` runs with no
  wgpu/Vulkan at all — UI layout, `game/ui`, hover and clicks still work via a
  `target_info` shim; screenshots return a clean error. Renders are produced
  with **guarded `init_asset` calls** (`init_asset` replaces an existing store
  and divorces it from issued handles — index-out-of-bounds panics) and the
  visibility-propagation plugin added when missing (render-less hosts never get
  it otherwise, leaving every UI node invisible to `game/ui` and picking).
- **Fleet testing.** `--brp-port`/`--mcp-port`/`--no-render` read from the
  process args; a non-default BRP port isolates captures into a per-client
  `screenshots/client-<port>/` directory so concurrent clients don't
  cross-contaminate.
- **Host extension surface.** Custom BRP methods (any plugin, any time —
  `RemoteMethods` is looked up per request) and `extra_tools` MCP tools
  (`HarnessTool`: schemars-generated schemas, argument validation, a
  `BrpClient` loopback handle, errors served as `isError` content).
- **Host-owned headless rendering.** `offscreen_target: Option<Handle<Image>>`
  for hosts whose headless camera machinery also runs without this crate
  compiled in — the harness wraps the host's handle internally and adds only
  the cursor overlay. (Superseded in 0.2.0 by `OffscreenMode`, which carries
  the handle without a public duplicate resource.)
- **Ergonomics.** `from_env` (client-flavored defaults:
  `--brp-port`/`--mcp-port`/`--no-render`), `from_env_with_defaults` (servers
  with their own port conventions), `isolated_screenshots_dir` (the fleet
  isolation rule, public), `register_game_method` (one-line custom method
  registration with a visible warning when `RemoteMethods` is missing),
  `client_info_host` (host mode flags merged under a `"host"` key),
  `clickable` (pluggable clickable convention for `game/ui` — prototype_19's
  bevy_markup `data-on-click` buttons dump `clickable: true`),
  `method_prefix`/`disabled_tools` (a dedicated server serves `server/state`
  and hides the tools that are meaningless without a world render/window),
  and `pub use schemars; pub use serde_json;` re-exports.

[Unreleased]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/nchashch/bevy_mcp_harness/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/nchashch/bevy_mcp_harness/releases/tag/v0.1.0
