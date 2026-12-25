# review_0005 — Repository and live MCP review 2026-12-25 (the crate at `f747023`)

| field | value |
|---|---|
| ID | review_0005 |
| Date | 2026-12-25 |
| Commit reviewed | `f747023bbf2e52ef3046f3242733b78d7d35c9c1` (0.5.0 plus 53 unpushed commits on `main`) |
| Scope | Whole-repository review with emphasis on everything added since `review_0004` (`src/agent/`, `src/run/`, `src/dispatch.rs`, `src/brp/exit.rs`, port fallback, `612v0` entity ids, `review_0004` fixes), plus `src/mcp/`, `src/brp/`, `src/record/`, `src/overlay/tools.rs`, `src/lib.rs`, `Cargo.toml` packaging, CI, and security advisories. |
| Method | One session. Ran the test suites (default + `playtest` + `agent` + `fuzzing`, doctests, `physics_debug` / `physics_debug_f64`, ignored GPU `tests/render.rs` on lavapipe), clippy, `cargo doc`, `cargo deny check advisories`, and `cargo package --list`. Read the core modules and swept non-test `src/` for panicking calls. Probed live over Streamable HTTP MCP against `menu_ui --no-render` (with `--features playtest,agent`), `quest_3d --offscreen` (with `--features render_debug`), and a real multi-process host (`../prototype_19` `p19-server` + `p19-client --headless-render`). |
| Focus | Bugs, regressions, packaging/release defects, real-host integration gaps, and improvement opportunities |
| Result | 14 findings (`E01`–`E14`): 4 high, 5 medium, 5 low; 5 improvement proposals (`H01`–`H05`) |
| Changes | This report only; no code changed |
| Discovery agent | Antigravity session (Gemini) |
| Machine | Arch Linux (kernel `7.3.9-arch1-1`), `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `bevy 0.20.1`, `bevy_markup 0.10.0`, `rmcp 3.15.0` |

## Coverage — read this first

**Probed** ([probe], call and answer quoted): E01 (`cargo package --list`), E02 (`menu_ui` paused vs unpaused taps & `type_text {clear: true}`), E03 (`prototype_19` `plan_check` on all 6 custom tools), E04 (`menu_ui` `--mcp-port-exact` collision clobbering `mcp_token`), E05 (`menu_ui --playtest` 3 scenarios), E06 (`prototype_19` `p19-server` `client_info` and `run.json`), E07 (`prototype_19` `p19-client` `run.json` `summary.tool_calls`), E10 (`gamepad_input` vs `mouse_input` `tap` validation), E11 (`inspect` missing-component error), E12 (`plan_check` omitted `arguments`), E13 (`annotate_draws_anchored_shapes_on_a_copy_of_the_capture` flake under parallel `--features playtest`). Also verified live (passing): `quest_3d --offscreen` `screenshot {marks: true}` + `annotate` with stamp; `p19-server` + `p19-client` auto-port search (`15850` → `15851`), rendered `ids`/`depth` debug views, and `exit_game` triggering `p19-client`'s `hold_exit_for_leave` with immediate server disconnect (`connection_count: 0` within 0.5 s) and clean `run.json` endings on both processes.

**Read** ([code]): `Cargo.toml`, `deny.toml`, `.github/workflows/ci.yml`, `src/lib.rs`, `src/dispatch.rs`, `src/game_frame.rs`, `src/headless.rs`, `src/logs.rs`, `src/build_info.rs`, `src/components.rs`, `src/agent/{mod,definition,model,runner}.rs`, `src/run/{mod,calls,kind,pack}.rs`, `src/mcp/{mod,play,descriptions}.rs`, `src/brp/{mod,exit,info,input,time,ui,screenshot,world,curtain,annotate}.rs`, `src/record/{mod,recorder,replay}.rs`, `src/overlay/tools.rs`, the `c4d52a4` diff of `src/overlay/mod.rs`, `src/annotate.rs` (anchor stage), and `docs/agents/api-friction.md`. Also inspected `../prototype_19`'s harness integration (`crates/client/src/dev/tool_api.rs`, `crates/server/src/tools.rs`, `crates/client/src/lifecycle/networking.rs`).

**Not covered:** `src/overlay/{bindings,copy,dialogs,display,hints,markdown,runs,scroll,settings,text_clicks}.rs` beyond `review_0003`'s coverage and `c4d52a4`; `src/woff2.rs`; `src/ids.rs`; `src/brp/{ids_view,render_debug,physics_debug,marks,cursor,logs}.rs` line by line; fuzzing or mutation campaigns; windowed/HiDPI sessions; live gamepad hardware.

Evidence levels: **[probe]** = reproduced live; **[code]** = from reading the code only.

## Validation

| Command | Result |
|---|---|
| `cargo deny check advisories` | Pass (`advisories ok`) |
| `cargo clippy --lib --no-default-features -- -D warnings` | Pass |
| `cargo clippy --all-targets --features fuzzing,playtest,agent -- -D warnings` | Pass |
| `cargo doc --no-deps` | Pass, no warnings |
| `cargo test --doc` | Pass: 9 passed |
| `cargo test --lib --features physics_debug physics` + `physics_debug_f64` | Pass: 4 + 4 passed |
| `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json cargo test --features render_debug,physics_debug --test render -- --ignored` | Pass: 3 passed (17.2 s) |
| `cargo test --all-targets --features fuzzing,playtest,agent --no-fail-fast` | **1 failed** in `--lib` (E13: `annotate_draws_anchored_shapes_on_a_copy_of_the_capture` timed out at 6 s; passed in 0.17 s standalone); all other 216 lib tests and all integration suites (`agent`, `annotate`, `arbtest`, `brp_robustness`, `demos`, `fuzz_corpus`, `input_model`, `mcp_properties`, `network`, `panic_log`) passed |
| `cargo package --list --allow-dirty` | **Broken for `overlay`/`playtest`** (E01: all 14 `.html`/`.css` assets omitted) |

## Summary

The architecture is unusually well-engineered. Production code has almost no unguarded panics (every `.unwrap()`/`.expect()` sweep across non-test `src/` found only guarded invariants, OS-randomness failure, and server thread startup). Security hygiene is strong: `cargo deny` is clean, the bearer token check is constant-time with 0600 files, and the SVG sanitizer bounds every usvg hazard. The `review_0004` fixes mostly landed well — in particular, `exit_game` in `Last` (`ExitSystems`) worked end-to-end on `prototype_19`, letting a connected client send `ClientDespawn` and leave the server cleanly before exiting, and automatic MCP port search cleanly separated `p19-server` (`15850`) and `p19-client` (`15851`).

The real defects are four high-severity bugs plus gaps in the new in-process agent and real-host integration:

- **Publishing breaks `overlay` and `playtest` (E01):** `Cargo.toml`'s `include` allowlist omits all 14 `src/overlay/*.{html,css}` files used by `embedded_asset!`, and CI's `cargo publish --dry-run` only builds default features.
- **Paused-game `wait_frames` regression (E02):** `GameTools::frame()` reads `game/time`'s `"frame"` (`GameFrame`, frozen when paused) instead of `"updates"` (`FrameCount`), making `tap`, `type_text {clear: true}`, `scroll_into_view`, and `aim_at` stall 2–8+ seconds on every paused call.
- **`plan_check` misses real host preconditions (E03):** `plan_check` assumes every tool backs `game/<tool_name>`, silently skipping 5 of 6 declared preconditions on `prototype_19` (`inject_input`, `trigger_event`, `select_target`, `list_levels`, `aim_observer_camera`).
- **Port-collision token clobbering (E04):** Failing to bind under `--mcp-port-exact` (or port exhaustion) still overwrites `mcp_harness/mcp_token-<port>` on disk, locking new clients out of the already-running game with HTTP 401 while leaving a bogus `mcp_port` in `run.json`.
- **In-process `--playtest` agent rough edges (E05):** `enable_tools` never refreshes the runner's `specs`, `connect()` failures leave the headless game hanging forever, and non-`submit_report` endings drop the final turn's tool outputs from `transcript.jsonl`.
- **Headless server metadata and poll bloat (E06, E07):** `p19-server` reports `rendering: true` and `display: "windowed"`, and read-only polls (`game/state`, `game/ui`, `game/time status`) are missing from `recorder::is_read_only`, inflating `summary.tool_calls` and bloating `frames.jsonl`.

## Findings

### Release and packaging

**E01 · high · Published crate omits all 14 overlay `.html`/`.css` assets, breaking `overlay` and `playtest` builds from crates.io** [probe]

**Location:** `Cargo.toml:19-35` (`include`), `.github/workflows/ci.yml:125-126` (`cargo publish --dry-run`).

`Cargo.toml` uses an explicit `include` allowlist that lists `"/src/**/*.rs"` and `"/src/**/*.wesl"`, but neither `.html` nor `.css`. `src/overlay/` embeds 14 files via `embedded_asset!` (`overlay.css`, `overlay.html`, `capture.html`, `capture_nav.html`, `capture_note.html`, `copy_notice.html`, `editor.html`, `hint.html`, `keys.html`, `panel_header.html`, `rename.html`, `runs.html`, `scrollbar.html`, `tools.html`).

Probe (`cargo package --list --allow-dirty | grep -E "overlay|html|css|wesl|tests\.rs"`):
- `src/brp/ids_view.wesl` is present;
- **0 `.html` and 0 `.css` files** appear in the packaged file list.

CI's `cargo publish --dry-run` builds with default features (`record` only), so it never compiles `overlay` or `playtest` from the packaged tarball and stays green.

Two smaller packaging nits in the same manifest:
- `src/overlay/tests.rs`, `src/record/tests.rs`, and `src/record/bench.rs` are packaged even though `src/brp/tests.rs` and `src/brp/proptests.rs` are excluded (`!/src/brp/tests.rs`);
- `Cargo.toml:7` still reads `"Localhost MCP + BRP tool surface..."` after ADR 0020 removed BRP.

**Impact:** Any crates.io release published from this state will fail to compile for every downstream user enabling `overlay` or `playtest`.

**Fix direction:** Add `"/src/**/*.html"` and `"/src/**/*.css"` to `Cargo.toml`'s `include` (and exclude the remaining `tests.rs`/`bench.rs` files). In CI, verify the packaged crate compiles with `--features playtest,agent` and `--features physics_debug` (H05).

### MCP runtime and port management

**E02 · high · `wait_frames` reads `GameFrame` instead of `FrameCount`, causing 2–8+ s stalls on paused games** [probe]

**Location:** `src/mcp/play.rs:936-957` (`GameTools::frame`, `wait_frames`), `src/brp/time.rs:444-445` (`time_status`), `src/game_frame.rs:7-8`.

Commit `6ea49ca` changed `game/time`'s `"frame"` field from `FrameCount` to `GameFrame` (which freezes whenever `Time<Virtual>` is paused) and exposed `FrameCount` as `"updates"`. `src/game_frame.rs:7-8` explicitly documents the invariant: *"What still counts updates: ... and an agent's waits measured in frames."* However, `GameTools::frame()` (`src/mcp/play.rs:941`) still reads `status.get("frame")`.

Probe (`menu_ui --no-render`):
```text
unpaused tap: True 95ms {'key': 'Space', 'pressed': True, 'tap': {'hold_frames': 2}}
paused status: {'elapsed_secs': 0.209921595, 'frame': 11, 'paused': True, 'speed': 1.0, 'stepping': 0, 'updates': 11}
paused tap: True 2234ms {'key': 'Space', 'pressed': True, 'tap': {'hold_frames': 2}}
paused type_text(clear=true): True 8536ms {'cleared': True, 'messages': 8, 'typed': 3}
```

Every `wait_frames` call on a paused game spins every 15 ms (~140 wasted `game/time` polls) until its `2 s + 50 ms × frames` deadline expires, even though `release_taps` runs in `HarnessDispatch` on every update and already released the input ~33 ms after press. `click_node {scroll_into_view: true}` stalls ~2.1 s *per wheel turn*, `type_text {clear: true}` stalls 8.5–16 s, and `aim_at` stalls ~2.15 s per move.

**Impact:** Agents working on a paused game (the standard `time_control pause` / `step_frames` workflow) hit multi-second timeouts on every tap, field clear, and scroll, and flood `game/time` with hundreds of polls.

**Fix direction:** Read `status.get("updates").or_else(|| status.get("frame"))` in `GameTools::frame()`. Add a test in `tests/network.rs` asserting a paused `keyboard_input {tap: true}` completes in <500 ms.

**E03 · high · `plan_check` silently skips preconditions for host tools whose tool name differs from their method suffix (5 of 6 in `prototype_19`)** [probe]

**Location:** `src/mcp/mod.rs:2383-2409` (`plan_check`), `src/mcp/mod.rs:1217-1255` (`HarnessTool`).

`plan_check` checks preconditions by sending `{"method": self.method(&name), "params": args}` (`"game/<tool_name>"`) to `game/plan_check` and treating any `"unknown method"` response as `ok: true` (assuming the tool has no precondition).

Probe (`prototype_19` `p19-client --headless-render`, before connecting to the server; `p19-client` registers preconditions on `game/input`, `game/trigger`, `game/select`, `game/levels`, `game/observer_camera`, `game/select_level` behind `extra_tools` named `inject_input`, `trigger_event`, `select_target`, `list_levels`, `aim_observer_camera`, `select_level`):
```text
plan_check with valid args (not connected):
  inject_input           -> ok=True problems=None
  trigger_event          -> ok=True problems=None
  select_target          -> ok=True problems=None
  list_levels            -> ok=True problems=None
  select_level           -> ok=False problems=["can't run now: no MessageSender<LoadLevelRequest> (not connected?)"]
  aim_observer_camera    -> ok=True problems=None
  ACTUAL list_levels     -> ok=False data="no Levels entity replicated yet (not in the lobby?)"
```

Only `select_level` ran its precondition — solely because its MCP tool name happened to equal its method suffix. The other 5 host tools silently passed `plan_check` even when their declared preconditions were unmet. (The same mismatch applies to built-ins whose tool name differs from their method suffix, e.g. `game_state` → `game/state`, `ui_tree` → `game/ui`, `type_text` → `game/type`, though today only `game/screenshot` registers a built-in precondition.)

**Impact:** `plan_check` gives false-positive `ok: true` answers on real host tools — defeating the main purpose of `register_game_method_with_precondition`.

**Fix direction:** Add a builder method on `HarnessTool` (e.g. `.with_method("game/levels")` or `.with_precondition_method(...)`) so a host tool declares which method's precondition backs it, and use an explicit built-in tool→method map in `plan_check` (H01).

**E04 · high · `--mcp-port-exact` (or port exhaustion) clobbers a running game's `mcp_token` file and misreports `mcp_port`** [probe]

**Location:** `src/lib.rs:615-641`, `src/mcp/mod.rs:1363-1397` (`reserve_port`), `src/mcp/mod.rs:1105-1136` (`resolve_token`), `src/run/mod.rs:296`.

When `reserve_port` cannot bind (either `--mcp-port-exact` hits `AddrInUse`, or all 16 ports `15710..=15725` are taken), it returns `None` and leaves `config.mcp_port` unchanged. `BevyMcpHarnessPlugin::build` still calls `install` (which writes `"mcp_port": <taken port>` into `run.json` and `client_info`) and still calls `resolve_token(&config.auth, config.mcp_port)`, overwriting `mcp_harness/mcp_token` (or `mcp_token-<port>`) with a brand-new random secret before the server thread fails with `AddrInUse` and exits.

Probe (`menu_ui --no-render`, isolated cwd, port `15820`):
```text
p1 token works: True
# start p2 with --mcp-port 15820 --mcp-port-exact
token changed on disk?: True (len1=64, len2=64)
new client with disk token connected?: False -> initialize HTTP 401: missing or wrong bearer token
p2 alive?: True p2 run.json mcp_port: 15820
```

**Impact:** A failed launch on a taken port silently breaks authentication for the already-running game on that port (every subsequent client reading the token file gets HTTP 401), while the second process stays alive with no listener and a misleading `run.json`.

**Fix direction:** Return a typed enum from `reserve_port` (`Bound(TcpListener)`, `DeferredRelaunch`, `Failed(io::Error)`). On `Failed`, log the error, skip `resolve_token` and `start_mcp_server`, and set `config.mcp_listener = false` (or fail startup when `mcp_port_exact` is set) so the running game's token file is never touched and `run.json` records `mcp_port: null`.

### In-process playtest agent (`--playtest`, ADR 0025)

**E05 · medium · `--playtest` breaks on `enable_tools`, hangs forever when `connect()` fails, and drops final tool outputs from `transcript.jsonl`** [probe]

**Location:** `src/agent/runner.rs:79-92`, `167-175`, `233-262`, `266-395`; `src/agent/mod.rs:19-31`.

Three defects reproduced live on `menu_ui --no-render --no-listener --playtest <file.toml>` (built with `--features playtest,agent`):

1. **`enable_tools` never updates the runner's `specs`:** `enable_tools` is exposed in `specs`, so the model can call it and gets `{"added": ["find_entities", "inspect"], ...}`. Because `play()` keeps `specs: &[ToolSpec]` immutable, calling `find_entities` on the next turn is rejected by the runner itself:
   ```text
   turn 2 tool enable_tools is_error=False: {"added":["find_entities","inspect"], ...}
   turn 3 tool find_entities is_error=True: find_entities isn't one of your tools; you have: click_node, client_info, enable_tools, ...
   3a agent.json tool_calls/tool_errors: 1 1
   ```
   (Notice also that `tool_errors` incremented for the rejected call while `tool_calls` did not, making `tool_errors` count errors outside `tool_calls`.)
2. **`connect()` failure leaves headless games hanging forever:** `agent::start` exits with code 2 when `definition::load` fails so headless playtests don't hang, but if `connect()` fails (e.g. a typo in `tools.enable_groups` or `tools.allow`), `runner::run` receives `client = None`, writes `agent/report.json` (`verdict: "blocked"`), and never calls `exit_game`:
   ```text
   3b HUNG past 4s after connect() failed! (killing)
   3b report.json: {'summary': 'No report: the agent couldn\'t start: enable_tools: "unknown group \\"nonexistent_group\\" ...".', 'verdict': 'blocked'}
   ```
3. **Final turn's tool results are lost from `transcript.jsonl` on non-`submit_report` exits:** When `max_turns` or `max_tokens` runs out, `play()` returns before flushing `messages[written..]` (`3c: exit: 2, transcript lines: 1, contains game_state tool result?: False`).

Two code-only issues in the same loop (`[code]`):
- `CALL_TIMEOUT` (`runner.rs:355`, 180 s) does not respect `deadline` (`budget.max_seconds`), so a slow tool call can overrun a short wall-time budget by up to 3 minutes;
- `tools.allow = ["ui_tree", "submit_report"]` is rejected (`runner.rs:249-261`) because `submit_report` is appended *after* checking for missing allowed names.

**Fix direction:** Make `specs` mutable in `play()` and refresh it via `client.list_all_tools()` after `enable_tools` succeeds (or omit `enable_tools` when `tools.allow` restricts the list); when `connect()` fails and `end.exit_game` is true, send `game/exit` directly through `tools.sender`; flush remaining `messages[written..]` to `transcript.jsonl` on every exit path; cap tool call timeouts to `CALL_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()))`; count unknown-tool errors consistently with `tool_calls`.

### Real-host metadata, recording, and input synchronization

**E06 · medium · Headless servers without `RenderPlugin`/`WindowPlugin` report `rendering: true`, `screenshots_available: true`, and `display: "windowed"`** [probe]

**Location:** `src/brp/info.rs:63-64` (`client_info_method`), `src/run/kind.rs:20-28` (`display`).

Both `client_info_method` and `run::kind::display` derive rendering/windowed status purely from `config.no_render` and `config.offscreen`, without checking whether `RenderPlugin` or a `PrimaryWindow` actually exists in the app.

Probe (`prototype_19` `p19-server`, which runs on `MinimalPlugins` without `--no-render`):
```json
server client_info: {"app_name": "p19-server", "role": "server", "no_render": false, "rendering": true, "screenshots_available": true}
server_run/run.json: {"app_name": "p19-server", "role": "server", "display": "windowed", "kind": "agent, windowed"}
```

**Impact:** Agents inspecting a dedicated server via `client_info` are told it is rendering and screenshots are available; `run.json` mislabels headless server runs as `"agent, windowed"`.

**Fix direction:** Detect `has_render = !config.no_render && app.is_plugin_added::<bevy::render::RenderPlugin>()` (as `src/lib.rs:783` already does for `render_debug`) at install time and use it in `client_info_method` (`rendering`, `screenshots_available`) and `run::kind::display` (`"headless"` when `!has_render`).

**E07 · medium · Read-only poll methods (`game/state`, `game/ui`, `game/time` status/report, `game/find`, `game/inspect`, `game/cameras`, `game/entities_on_screen`) are recorded in `frames.jsonl` and counted as `summary.tool_calls`** [probe]

**Location:** `src/record/recorder.rs:469-479` (`is_read_only`), `src/run/mod.rs:486-492` (`count_tool_calls`).

`recorder::is_read_only` only skips `game/notes`, `game/logs`, `game/screenshot/get`, `game/annotate/get`, `game/client_info`, and `game/plan_check`. All other read-only methods — including `game/state`, `game/ui`, and `game/time` (`status`/`report`), which `wait_until`, `wait_frames`, and `click_node` poll repeatedly — are recorded as `Entry::Tool` in `frames.jsonl` and counted in `run.json`'s `summary.tool_calls`.

Probe (`prototype_19` `p19-client`): ~15 MCP calls during the session produced:
```json
client_run/summary: {"captures": 4, "notes": 0, "recorded": false, "tool_calls": {"mcp-1": 67}}
```
Most of the 67 counted calls were `wait_until` polling `game/state` every 200 ms and `click_node` peeking `game/ui`. In a recorded session (`default = ["record"]`), every poll also writes an `Entry::Tool` entry into `recording/frames.jsonl`, contradicting `recorder.rs:445` (*"Reads aren't events of the session: polling notes or the log every frame would bury what happened"*).

**Impact:** Inflated `summary.tool_calls` numbers in `run.json` and noisy/bloated `frames.jsonl` recordings whenever `wait_until` or `wait_frames` runs.

**Fix direction:** Expand `is_read_only(method, params)` to exclude `game/state`, `game/ui`, `game/cameras`, `game/entities_on_screen`, `game/find`, `game/inspect`, and `game/time` when `action` is `None | Some("status" | "report")`.

**E08 · medium · `click_node` and `click_entity` synchronize steps with fixed wall-clock sleeps (50–80 ms) instead of frames** [code]

**Location:** `src/mcp/mod.rs:2521, 2544, 2555, 2568` (`click_node`), `src/mcp/play.rs:743, 787, 789` (`click_entity`).

Unlike `scroll_into_view`, `chord`, `after_tap`, and `aim_at` (which synchronize via `wait_frames`), `click_node` and `click_entity` use fixed `tokio::time::sleep` calls (50 ms default / 80 ms hover check).

Real-host measurement (`prototype_19` `p19-client --headless-render`):
```text
p19-client frame rate: updates 11 -> 16 in 2.0s (2.5 fps)
```
At 2.5 fps (400 ms/frame — also typical of software Vulkan/lavapipe or heavy debug scenes), 50 ms is a fraction of one frame. When `move_to` + 50 ms + hover check lands before the move frame runs, `pointer_is_over` sees stale hover state; when `press` + 50 ms + `release` lands in the same frame, `process_requests` drains both into one frame's messages.

**Impact:** Flaky or missed UI/entity clicks on slow renderers or heavy 3D games unless the caller manually guesses and passes a large `step_delay_ms`.

**Fix direction:** Synchronize `click_node` and `click_entity` steps by at least 1–2 update frames using `wait_frames` (once E02 is fixed), keeping `step_delay_ms` as an optional extra wall-clock floor when non-zero.

**E09 · medium · Default-on recorder calls `std::process::exit(2)` on I/O errors during `Plugin::build`** [code]

**Location:** `src/record/recorder.rs:60-74`, `498`, `520`; `src/record/mod.rs:892-895` (`exit_with`); compare `src/run/mod.rs:256-266`.

Recording is on by default (`default = ["record"]`). `run::install` treats directory/file creation failures as non-fatal (*"A folder that can't be created is logged, not fatal: the game still runs"*). Immediately afterwards, `recorder::install` calls `exit_with` (`std::process::exit(2)`) if creating `recording/`, writing `session.json`, creating `frames.jsonl`, or hashing the executable fails.

**Impact:** Launching a game with default harness features from a read-only working directory (or sandboxed container without `--no-record`) aborts the process with code 2 during plugin build, skipping `Drop` on initialized resources.

**Fix direction:** Keep `exit_with` for explicit `--replay` failures (replaying a missing/mismatched recording should fail loudly), but degrade automatic default recording to `Phase::Off` with an `error!` log on I/O errors.

### Validation, consistency, and edge cases

**E10 · low · `gamepad_input` silently ignores `tap`/`hold_frames` on `axis`/`reset`, and `keyboard_input` ignores them on `reset: true`** [probe]

**Location:** `src/mcp/mod.rs:2745-2754` (`gamepad_input`), `src/mcp/mod.rs:2780-2787` (`keyboard_input`); compare `src/mcp/mod.rs:2811-2816` (`mouse_input`); `src/brp/input.rs:231-245`, `569-584`, `1165-1209` (resets vs `PendingTaps`).

Probe (`menu_ui --no-render`):
```text
gamepad axis+tap: True {'axis': 'LeftStickX', 'gamepad_entity': 4294966816, 'value': 0.5}
mouse motion+tap: False tap and hold_frames apply to input "button"
```

`brp::gamepad_method` already calls `no_tap`, but `mcp::gamepad_input` drops `tap`/`hold_frames` when constructing the JSON for `"axis"` and `"reset"`; `mcp::keyboard_input` similarly drops `tap`/`hold_frames`/`key` when `reset == Some(true)`. Separately (`[code]`), calling `reset` on a device does not cancel queued releases in `PendingTaps` for that device, so a long tap (`hold_frames: 60`) followed by `reset` and a fresh press can have the fresh press prematurely released by the stale tap.

**Fix direction:** Mirror `mouse_input`'s guard at the top of `gamepad_input` and `keyboard_input`, and remove pending taps for that device inside `reset`.

**E11 · low · `NvG` entity-id consistency gaps: `inspect` missing-component error and `annotate` anchors** [probe] / [code]

**Location:** `src/brp/world.rs:362-364` (`inspect_entity`), `src/annotate.rs:163` (`Anchors::rect`).

- **[probe]** On `menu_ui`, `inspect {"entity": 4294966927, "components": ["Camera3d"]}` answered `entity 368v0 has no ["Camera3d"]` — bare `Display` form only, missing `entity_label`'s `to_bits (NvG)` format used everywhere else after `review_0004` D09.
- **[code]** Commits `2e5164e` and `261f593` added `612v0` support to every entity-id tool argument and note link, but `src/annotate.rs:163` still parses anchor ids with `key.parse::<u64>()`, rejecting `{{e:612v0.cx}}` and `{{ui:612v0.x}}`.

**Fix direction:** Use `super::entity_label(entity)` at `src/brp/world.rs:363`, and use `crate::brp::entity_bits_from_text` in `src/annotate.rs:163`.

**E12 · low · Small contract and edge-case gaps (`plan_check`, `curtain`, deferred `marks`, `recorder`, `world`)** [probe] / [code]

- **`plan_check` skips required arguments when `arguments` is omitted on an object entry** `[probe]`: `plan_check {"calls": [{"tool": "type_text"}]}` returns `ok: true`, whereas `{"tool": "type_text", "arguments": {}}` returns `missing required argument 'text'` (`src/mcp/mod.rs:2357-2361`). Bare string `"type_text"` is documented as existence+precondition only, but an object call `{"tool": "type_text"}` should validate against `{}`.
- **Windowed `Curtain` can stay black if a capture never completes** `[code]`: `capture_in_flight_error` (`src/brp/screenshot.rs:316-330`) ignores a stalled `CaptureInFlight` past `MAX_IN_FLIGHT_FRAMES` only when a *later* capture request arrives. Without a second request, `curtain::lower_when_idle` (`src/brp/curtain.rs:215`) sees `CaptureInFlight` indefinitely and never restores the window cameras. Expire stale `CaptureInFlight` inside `lower_when_idle` too.
- **Deferred screenshot `marks` are collected at request time, not capture time** `[code]`: `screenshot_start_method` (`src/brp/screenshot.rs:507-519`) calls `collect_marks` immediately, while deferred captures (pipeline warm-up, `debug_view`, overlay `DeferPlainCaptures`) call `record_capture` and render frames later in `spawn_capture` — an echo of `review_0002` B01 if anything moves during warm-up.
- **Typing into the overlay leaks stray `Released` events into recordings** `[code]`: `src/record/recorder.rs:196-218` records every `ButtonState::Released` while `overlay.0` is true (to capture `overlay::open()`'s release of held game keys), so releasing keys typed into the note editor also enters `frames.jsonl`. Track which keys/buttons were held when the overlay opened and record only their releases.
- **Unconditional `.resource::<AppTypeRegistry>()` in `find_method`/`inspect_method`** `[code]`: `src/brp/world.rs:128, 271` panic if a minimal world lacks `AppTypeRegistry`, whereas `ValueRef::resolve` (line 406) and `default_state_snapshot` (line 565) use `get_resource`.

### Tests and documentation

**E13 · low · Test flake under parallel `--features playtest`: `annotate_draws_anchored_shapes_on_a_copy_of_the_capture` times out at 6 s** [probe]

**Location:** `src/brp/tests.rs:2081-2089` (`annotate_until_ready`).

Failed once during `cargo test --all-targets --features fuzzing,playtest,agent` (`panicked at src/brp/tests.rs:2089:5: annotation never finished`), and passed in 0.17 s standalone. In a bare-world unit test without `playtest`, `AsyncComputeTaskPool::try_get()` is `None` so `annotate_method` renders synchronously. In the combined `--lib` binary with `playtest`, overlay tests initialize the global `AsyncComputeTaskPool`, moving this test onto the shared pool where debug-mode `resvg` + `fontdb::load_system_fonts()` under 217-test contention can exceed the hardcoded `600 × 10 ms = 6 s` poll cap.

**Fix direction:** Raise `annotate_until_ready`'s poll cap (e.g. 30 s, matching the MCP tool) or use wall-clock timeout with a generous budget.

**E14 · low (docs/records) · Stale docs and minor hygiene nits** [code]

- `src/mcp/descriptions.rs:9-22` (`INSTRUCTIONS`): lists `scene`, `world`, `time`, `input`, `checks`, `report`, omitting the `human` group (`post_instructions`, `read_notes`, `wait_for_human`), even though `ENABLE_TOOLS` lists it.
- `src/mcp/mod.rs:2, 1258, 1562`: doc comments still say MCP tools proxy `"to the BRP methods ... over loopback HTTP"` (stale since ADR 0020).
- `src/agent/model.rs:5`: `use std::future::Future;` violates AGENTS.md's Rust 2024 prelude rule.
- `docs/agents/api-friction.md`: headings #2, #3, #4, #6, #7, #9 still say `⚠️ open` even though their bodies say `**Status: FIXED**` (and #7 still references the removed `method_prefix`).
- `examples/*` (and `prototype_19`) leave `McpHarnessConfig::game_build` unset, so binaries run directly outside `cargo run` report `game_build: {crate: null, version: null, commit: null}` (deferred from `review_0004`).

## Opportunities for improvement

**H01 · Bind preconditions to `HarnessTool` directly.** Add `HarnessTool::with_method(name)` (or `with_precondition(PreconditionFn)`) so `plan_check` knows the exact precondition for every custom host tool regardless of naming conventions (fixes E03 cleanly and removes the implicit `game/<tool_name>` coupling).

**H02 · Live-instance discovery and token cleanup for multi-process fleets.** In multi-process runs (`p19-server` + multiple `p19-client`s), an agent currently probes `15710..=15725` and matches `mcp_token-<port>` files that persist indefinitely after exited runs. Writing a small `mcp_harness/active/<port>.json` (`pid`, `app_name`, `role`, `ports`, `run_dir`, `token_file`) on bind and removing both it and the generated token file on clean drop (plus pruning dead PIDs on start) makes multi-process discovery instant and avoids stale token clutter.

**H03 · Complete ADR 0025's live LLM provider + vision pass-through.** `src/agent/model.rs` currently supports only `scripted`, and `runner.rs:502` drops image blocks from tool results. Adding one real provider (OpenAI-compatible / Ollama) and passing `screenshot`/`annotate` image blocks to vision-capable models turns `--playtest` from a scripted test runner into an autonomous QA runner.

**H04 · Optional diff mode for `click_node`'s `post_ui`.** On larger UIs (e.g. `prototype_19`'s menus and HUD), `click_node` always calls `game/ui {"refresh": true}` and returns the entire UI tree on every click (also noted in `review_0004`). Returning the session's `ui_diff` (or offering `post_ui: "diff" | "full" | "none"`) reduces per-turn token usage significantly.

**H05 · Feature-complete package verification in CI.** Extend `.github/workflows/ci.yml`'s `Publish dry-run` job to unpack the built `.crate` tarball into a temp directory and run `cargo check --features playtest,agent` and `cargo check --features physics_debug`, permanently catching missing packaged assets like E01.

## Triage

| ID | Severity | Plan |
|---|---|---|
| E01 | high | fix before any release (include overlay `.html`/`.css` + H05 CI gate) |
| E02 | high | fix (`GameTools::frame()` reads `"updates"`) |
| E03 | high | fix (H01: explicit method/precondition binding on `HarnessTool` + built-in map) |
| E04 | high | fix (`reserve_port` failure never clobbers token file or sets `mcp_port`) |
| E05 | medium | fix (refresh `specs` on `enable_tools`, exit on `connect()` error, flush final transcript, cap `CALL_TIMEOUT` to budget) |
| E06 | medium | fix (detect `RenderPlugin` for `rendering`, `screenshots_available`, `display`) |
| E07 | medium | fix (add read-only methods and `game/time` status/report to `is_read_only`) |
| E08 | medium | fix (frame-synchronized steps in `click_node`/`click_entity` once E02 is fixed) |
| E09 | medium | fix (degrade default recording I/O errors to `Phase::Off` instead of `exit(2)`) |
| E10 | low | fix (`gamepad_input`/`keyboard_input` `tap` validation + cancel `PendingTaps` on reset) |
| E11 | low | fix (`entity_label` in `inspect_entity`, `entity_bits_from_text` in `annotate`) |
| E12 | low | fix (`plan_check` omitted `arguments`, `curtain` timeout, deferred `marks`, overlay release tracking, `AppTypeRegistry` guard) |
| E13 | low | fix (raise `annotate_until_ready` timeout) |
| E14 | low | fix (docs, `INSTRUCTIONS` `human` group, prelude import, `game_build!` in examples) |

## Fix disposition (2026-12-26)

All 14 findings (`E01`–`E14`) plus `H01` and `H05` were fixed after `62fbdc4`. Each fix has a
regression test, the packaged `.crate` archive was unpacked and checked with both
`--features playtest,agent` and `--features physics_debug`, the lavapipe `tests/render.rs`
suite passed (3/3), and the live MCP probe (`menu_ui` + `quest_3d --offscreen`) re-verified
`E02`, `E04`, `E05`, `E10`, `E11`, `E12`, and `E14` empirically.

| Item | Fix | Verification |
|---|---|---|
| E01, H05 | Added `"/src/**/*.html"` and `"/src/**/*.css"` to `Cargo.toml`'s `include`, excluded test/bench sources (`src/overlay/tests.rs`, `src/record/tests.rs`, `src/record/bench.rs`), updated `description` (removed `+ BRP`), and extended `.github/workflows/ci.yml`'s `Publish dry-run` job to check the unpacked `.crate` with `--features playtest,agent` and `--features physics_debug`. | `cargo package --allow-dirty --offline --no-verify` + unpack + `cargo check` with both feature sets |
| E02 | `GameTools::frame()` reads `game/time`'s `updates` (`FrameCount`, falling back to `frame`); `game_frame::install` ensures `FrameCountPlugin` is installed. | `network` (`mcp_tools_do_what_they_say`: paused tap < 1 s); live probe (paused tap 100 ms, paused `type_text {clear: true}` 299 ms) |
| E03, H01 | Added `HarnessTool::with_method(name)` and explicit built-in tool→method mapping (`GameTools::precondition_method`) so `plan_check` evaluates preconditions for built-ins and custom host tools regardless of naming. | `mcp::tests::precondition_method_maps_builtins_and_custom_with_method` |
| E04 | `reserve_port` returns `PortReservation::{Bound, DeferredRelaunch, Unavailable}`; on `Unavailable`, `BevyMcpHarnessPlugin::build` sets `config.mcp_listener = false` before `install`/`resolve_token`. | `config_tests::port_collision_does_not_clobber_token_or_claim_port`; live probe (token unchanged, `p2` `run.json` `mcp_port: null`) |
| E05 | `agent::runner`: refresh `specs` via `list_all_tools()` after `enable_tools`, exit via `HarnessClient::new(tools.sender)` on `connect()` error when `end.exit_game` is set, flush remaining `messages[written..]` to `transcript.jsonl` on every exit path, cap tool-call timeout to `deadline`, append `submit_report` before checking `tools.allow`, and count unknown-tool errors in `tool_calls`. | `tests/agent.rs` (`enable_tools_refreshes_specs_and_allows_submit_report_in_allow`, `connect_failure_exits_headless_game_blocked`, `budget_exhaustion_flushes_final_turn_tool_results`); live probe |
| E06 | Added `RenderAvailable` resource set in `install` and reconciled in `Plugin::finish` (`RenderPlugin`/`RenderApp`); used by `client_info_method`, `screenshot_precondition`, `screenshot_start_method`, and `run::kind::display` (with `RunRecord::set_display`). | `config_tests::minimal_app_without_render_plugin_reports_headless` |
| E07 | Expanded `recorder::is_read_only(method, params)` to exclude `game/state`, `game/ui`, `game/cameras`, `game/entities_on_screen`, `game/find`, `game/inspect`, and `game/time` `status`/`report` (and omitted action). | `record::tests::read_only_methods_and_time_status_are_not_recorded_or_counted` |
| E08 | Replaced fixed sleeps in `click_node` and `click_entity` with `GameTools::wait_step(frames, min_delay)` (frame-synchronized via `wait_frames`, keeping `step_delay_ms` as an optional minimum floor). | `tests/network.rs`, `tests/demos.rs`, `tests/agent.rs` |
| E09 | Refactored `recorder::install` / `spawn_line_writer` to log `error!` and fall back to `Phase::Off` + `RecordSeed` on I/O errors; kept `exit_with` only for explicit `--replay`. | `record::tests::unwritable_recording_dir_degrades_to_off_instead_of_exiting` |
| E10 | Added `tap`/`hold_frames` guards to `gamepad_input` (non-button) and `keyboard_input`/`keyboard_method` (`reset: true`), and `cancel_pending_taps` on keyboard/mouse/gamepad resets. | `brp::tests::reset_cancels_pending_taps`, `tests/network.rs`, live probe |
| E11 | Used `entity_label(entity)` in `inspect_entity` missing-component errors and `entity_bits_from_text` in `Anchors::rect` for `e:`/`ui:` anchors. | `tests/network.rs`, `tests/annotate.rs::anchors_accept_display_entity_ids`, live probe |
| E12 | Validated omitted `arguments` on `plan_check` object calls against `{}`; expired stale `CaptureInFlight` in `curtain::lower_when_idle`; moved `collect_marks` into `record_capture` for deferred captures; tracked held keys/buttons in `InputTrack` while `OverlayHasInput` is active; guarded `AppTypeRegistry` with `get_resource` in `find_method`/`inspect_method`. | `mcp::tests::precondition_method_maps_builtins_and_custom_with_method`, `tests/network.rs`, `brp::tests::curtain_expires_stale_in_flight_capture`, `brp::tests::deferred_capture_collects_marks_on_capture_frame`, `brp::tests::find_and_inspect_return_errors_without_type_registry`, `record::tests::typing_in_overlay_does_not_leak_stray_key_releases` |
| E13 | Raised `annotate_until_ready` timeout from 6 s to a 30 s wall-clock deadline. | `cargo test --lib --features fuzzing,playtest,agent` |
| E14 | Added `human` group to `INSTRUCTIONS`; fixed stale BRP/loopback comments in `src/mcp/mod.rs`; removed `use std::future::Future;` in `src/agent/model.rs`; updated fixed headings in `docs/agents/api-friction.md`; set `game_build: Some(bevy_mcp_harness::game_build!())` in `examples/shared/host.rs` and `examples/headless.rs`. | `cargo clippy --all-targets --features fuzzing,playtest,agent -- -D warnings`, live probe (`quest_3d` `game_build`) |

Left as future opportunities (`H02`–`H04`): multi-process instance discovery / stale token cleanup (`H02`), live LLM provider + vision pass-through (`H03`), and optional `post_ui: "diff"` mode for `click_node` (`H04`).

## Filed

No bug reports were filed; nothing was fixed in the session that wrote this report.
