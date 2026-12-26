# AGENTS.md

Guidance for AI coding agents working in this repository. This file describes the **current state**
of the code only — history and rationale live in the git log and in the load-bearing doc comments
(`src/headless.rs`, `src/brp/`), and in [`docs/agents/adr/`](docs/agents/adr/) (design
decisions — the extraction from prototype_19, the generalization boundary, headless-rendering
ownership, the bundled guides, the extension ergonomics, the pre-flight precondition design,
the token-efficiency tool set, robustness testing, and playing real games — time control,
world access, widget state — and the agent-ergonomics set: tool groups, per-session state,
logs, step scripts, no built-in save states — annotated screenshots: a checked SVG
subset rendered on the CPU — and provenance stamps, the monospace annotation font, the
physics view's return and strict tool arguments — four fuzz drivers, the MCP fuzz target and
sealed findings — and, proposed, a shared SVG sanitizer crate with bevy_markup, a human playtest overlay
with session recording, and MCP as the only listener, on the harness's own dispatch, with no BRP —
and persistent layered entity ids, proposed). When a change alters behavior described here, update this
file in the same change; do not append changelog entries. Release-facing changes go in
[`CHANGELOG.md`](CHANGELOG.md) in the same change.

## Rules

- **This crate is a debug/QA tool surface. Never enable it in player-facing builds** and never
  relax the localhost-only bind. The harness's one listener is MCP, and it requires a bearer
  token (ADR 0020) and rejects foreign hosts (rmcp `allowed_hosts`): a web page in the
  developer's browser can reach any localhost port. The harness adds no BRP: `bevy_remote`'s
  HTTP server is unauthenticated and checks no `Content-Type`/`Origin`/`Host`, so a host that
  adds it opens that to every page — the host's decision, never the harness's. The README
  states this; keep it stated.
- **`src/*.rs` doc comments are load-bearing**: they record why (e.g. why `init_asset` calls are
  `contains_resource`-guarded, why real `MouseMotion` events are injected instead of resource
  writes). Keep them true when you change behavior; that is where the next agent looks first.
- **Rust edition 2024**: type positions use `Future`, not `std::future::Future` (prelude).
  Same for other prelude traits — no fully qualified paths where the prelude suffices.
- **Never stub, mock, or "scaffold" a fallback**: this crate's value is that every path actually
  works. If a feature can't be finished, say so instead of shipping a no-op.
- **Verify by running.** A compiling change is not a done change: run
  `examples/headless.rs` and exercise the changed surface over MCP (recipes under
  "Commands"). `cargo test --all-targets --features fuzzing` covers the pure functions,
  `no_render` scenes (`src/brp/tests.rs`, `src/brp/proptests.rs`) and the robustness suites
  under `tests/` (hostile input to every handler, the input-mock state machine, the MCP
  validators' properties, fuzz seeds, the real listeners over loopback HTTP — ADR 0012),
  and the harness side of a capture (a test fires `ScreenshotCaptured` itself: encode,
  camera and debug-view restores, marks). What the GPU draws is `tests/render.rs`, on a
  Vulkan device — lavapipe will do (below); run it when touching captures.
- **Every network input is untrusted** (ADR 0012): method params and MCP arguments answer with
  a result or a JSON-RPC error, never a panic — a panic in a method kills the host app.
  Caller mistakes are `invalid params` (-32602, the
  `brp::invalid_params` helper), not `internal error` (an MCP tool answers either as an
  `isError` result, ADR 0024). A method reads its params through
  a typed struct and `brp::parse_params` (a wrongly typed field is an error naming the field,
  never silently ignored). **Never call `Entity::from_bits` on caller input** (it panics on
  invalid bits — one request crashed the app): an entity id field is a `brp::EntityParam`.
  A new method or tool gets hostile-input coverage for free from the suites (they enumerate
  the registry and `tools/list`); a new parser or validator gets a property in `tests/` and
  a branch in `fuzz::pure_target`.
- **MCP handlers never touch the Bevy `World`.** They run on a separate thread; all `World`
  access lives in the harness's methods (one-shot systems run by its dispatch, `src/dispatch.rs`).
  A new tool that "just reads one component" still goes through a method.
- **The public API is the crate root, and stays minimal.** `brp`, `mcp` and `headless` are
  private modules; what a host uses is re-exported at the root (the plugin and its config,
  `register_game_method*`, `HarnessClient`/`HarnessTool`, `HarnessTimeEvent`, `MethodResult`/`MethodError`,
  `McpAuth`, `log_capture_layer`, `CaptureComponents` and the `Salient` attribute, the `record` feature's `RecordMode`/`RecordSeed`/
  `RecordAppExt`, the `overlay` feature's `OverlayBindings`, the headless
  marker types (`HarnessCaptureCamera`, `HeadlessUiCameraBootstrap`, `NoRenderMode`, `OffscreenRenderTarget`), the hook type aliases, a few constants; `schemars`/`serde_json`, which the
  hook and tool signatures use). Every public item is a semver promise: a tool's argument
  struct once was one, so each new argument was formally a breaking change. Make a new item
  public only when a host needs it, and run `cargo semver-checks --only-explicit-features
  --features playtest,physics_debug` before a release (its default turns on every feature,
  and `physics_debug` with `physics_debug_f64` doesn't build: avian3d takes one backend).
- **Check dependency advisories regularly**: `cargo deny check advisories` (RustSec) at the
  start of a session that touches dependencies, before every release, and whenever the
  weekly `advisories.yml` run fails. The harness parses untrusted network input with its
  dependencies (rmcp's HTTP transport, serde_json), so an advisory there is a hole in the
  harness. Fix with `cargo update`; for a direct dependency, also raise its minimum version
  in `Cargo.toml`, since hosts resolve their own lockfile and never read ours. Accept an
  advisory only when no upgrade exists, in `deny.toml`, with the reason. 0.5.0's release
  preparation found 16 in a stale `Cargo.lock`.

## What this is

`bevy_mcp_harness` — a reusable Bevy 0.20 (Rust, edition 2024) plugin that exposes a localhost
tool surface so LLM agents can inspect state, capture screenshots, and drive input for automated
QA playtesting. Ported from PROTOTYPE_19's `dev/tool_api` (ADR 0009) and generalized: the
prototype-specific gameplay methods (`game/input` action mocks, `game/select`, `game/trigger`,
`game/levels`, `game/select_level`) were dropped — they were bound to that project's crates.
Everything here compiles against plain bevy + rmcp.

Two layers, in one process, and no BRP (ADR 0020):

1. **The harness's methods** (`src/brp/`, run by `src/dispatch.rs`): the game tools —
   `game/state`, `game/client_info`,
   `game/cameras`, `game/entities_on_screen`, `game/screenshot` + `game/screenshot/get`,
   `game/ui`, `game/gamepad`, `game/keyboard`, `game/type`, `game/mouse`, `game/find` +
   `game/inspect` (reflected world data, read only — no method writes the world, ADR 0022), `game/time` (pause, speed, exact frame
   steps with scripted inputs, recorded values and a stop condition), `game/logs` (the
   captured log), `game/annotate` + `game/annotate/get` (an SVG overlay drawn onto a copy of
   a capture), `game/plan_check` (a method's declared precondition; the MCP `plan_check`
   tool checks tool calls — existence, listing, arguments against each tool's schema — and
   asks it for the rest, ADR 0024), `game/exit` (`exit.rs`: `PendingExit`, `AppExit` 300 ms
   later from `exit_when_due`; `install_exit_signals` in the plugin's `finish` makes SIGINT,
   SIGTERM and SIGHUP end the game the same way, over an ignored SIGINT too), `game/run_name` (a person's name for a run, in its `run.json`),
   `game/capture_name` (one for a capture, in its sidecar);
   with feature `record`, `game/note` + `game/notes`; with `overlay`, `game/panel`.
   Taps (`input.rs`): a device method with `tap: true` presses now and queues the release
   in `PendingTaps`; `release_taps` (in `HarnessDispatch` after `DispatchRun`) arms it the
   first frame and writes the release `hold_frames` game frames later. A test that calls a
   method directly calls `release_taps` right after it, as the dispatch would.
   `game/note`, `game/run_name` and `game/capture_name` have no MCP tool: the overlay calls
   them in-process. One module per surface (`info`, `screenshot` + `marks` +
   `render_debug` + `ids_view`, `annotate`, `ui`, `cursor`, `input`, `world`, `time`, `logs`), all
   re-exported at `crate::brp` (the directory keeps its old name); `brp/mod.rs` keeps the
   shared helpers. A method is a one-shot system `In<Option<Value>> -> MethodResult`
   registered by name in `HarnessMethods`; callers send `Request`s over an `async_channel`
   (`RequestSender`), and `process_requests` runs them in arrival order in the
   `HarnessDispatch` schedule, right after `Last` (where `bevy_remote`'s `RemoteLast` ran —
   every ordering note below that says "after `Last`" means this). `dispatch::run_as` names the
   caller (`mcp`, `human`) for the session record. Registration works before or after the
   plugin is added.
2. **MCP server** (`src/mcp/`): a session is a `GameTools` made by `ToolsFactory`, whatever the
   transport — the HTTP listener, or (feature `agent`) `connect_in_process`, an rmcp server
   on one end of a `tokio::io::duplex` pipe. rmcp Streamable HTTP (session-based: rmcp's default
   `LocalSessionManager`), on `127.0.0.1:15710/mcp`, behind a bearer token (`McpAuth`: by
   default `BEVY_MCP_HARNESS_TOKEN`, else 32 random bytes written 0600 to
   `mcp_harness/mcp_token` (`mcp_token-<port>` off the default port); `require_token`
   compares in constant time and answers 401 with `WWW-Authenticate: Bearer`). 31 built-in
   tools plus host `extra_tools`, calling the methods through [`HarnessClient`] (the request
   channel; 30 s per-call timeout). Results are compact JSON text. **Every tool error is a
   tool result with `isError: true`** (ADR 0024: `answer_call` turns a tool's
   `invalid params`/`internal error` into one; some clients never show the model a
   JSON-RPC error); only an unknown tool or a malformed request stays a protocol error.
   Messages name tools and arguments (`ui_tree`, `game_state`), never `game/*` methods.
   **An argument the tool's schema doesn't declare is refused** (`call_tool` →
   `unknown_arguments`, for built-ins and `extra_tools` alike, naming the nearest declared
   name): serde drops unknown fields, so `screenshot {"debug_view": …}` once took a plain
   capture without a word. Schemas with combinators or open `additionalProperties` are not
   checked.
   **A session identifies itself first** (ADR 0023): `identify {model, harness, label?}`
   (`mcp/play.rs`, kept per session in `GameTools::identity`); any other call before it is
   an `isError` result (`descriptions::IDENTIFY_FIRST`), unless
   `McpHarnessConfig::require_identity` is off. Every `tools/call` is logged
   (`GameTools::call_tool` → `dispatch::McpCallLog` → `McpCallMade` messages in `First`):
   session, the client's `initialize` name/version, the identity, tool, arguments (≤ 16 KiB),
   outcome, duration; the recorder writes each as `Entry::Call`, and the session's
   `HarnessClient` names it (`mcp-<n>`) on every method request (`Request::origin` →
   `DispatchedRequest::by`).
   **A session lists the core tools first** (`mcp/play.rs` `CORE_TOOLS`: `identify`,
   `client_info`, `game_state`, `ui_tree`, `screenshot`, `click_node`, `keyboard_input`,
   `type_text`, `mouse_input`, `wait_until`, `logs`, `read_guide`, `enable_tools`,
   `exit_game` — 14) plus the host's
   `extra_tools`; `enable_tools` adds `TOOL_GROUPS` to that session's list (`scene`:
   `cameras`, `entities_on_screen`, `click_entity`, `aim_at`; `world`: `find_entities`,
   `inspect`; `time`: `time_control`, `step_frames`; `input`: `gamepad_input`,
   `input_sequence`; `checks`: `game_assert`, `plan_check`; `report`: `annotate`, `utc_now`;
   `human`: `post_instructions`, `read_notes`, `wait_for_human` — answering that the game was
   built without `overlay`/`record` when it was) and sends
   `notifications/tools/list_changed`. Every tool stays *callable* whether listed or not
   (`call_tool` routes through the full router; only `list_tools` uses the session's
   filtered one) — a client that never refreshes its list loses nothing but the schema.
   `McpHarnessConfig::tool_profile` (`ToolProfile::Core` default, `With(groups/tools)`,
   `All`) sets the starting list. Schemas are compacted (`compact_schema`: no `$schema`,
   `format`, `minimum: 0`; whitespace-collapsed descriptions; keys of a `properties` table are
   names and stay — a `format` argument once vanished) — the default `tools/list` is
   ≈ 3k tokens, all 30 ≈ 7k. Each `GameTools` (one per MCP session) carries a `session` key
   (`mcp-<n>`) that it passes as `client` to `game/ui`, `game/screenshot/get` and
   `game/logs`, so their read-state is per session.
   Each tool's description (what the agent reads in `tools/list`) is a const in
   `mcp/descriptions.rs`; change it with the tool. The play tools (`enable_tools`, `logs`,
   `click_entity`, `aim_at`, world `wait_until`, `annotate`, `utc_now`) live in `mcp/play.rs`.
   `utc_now` reads the process clock in the MCP handler (no `World`, so no method call).
   `read_guide` serves the agent guides bundled into the binary at compile time
   (`include_str!` of `docs/agents/skills/playtest.md`, `docs/agents/skills/bugreport.md`,
   `AGENTS.md`, `README.md`) — whole document, one `## ` section by number/title prefix, or an
   index. (`docs/agents/skills/playtest-prototype19.md`, one consumer app's flow, is not
   bundled.) A pure-MCP agent can read the playbook from the server itself, zero setup.

`src/annotate.rs` owns the annotation pipeline as pure functions (anchors → allowlist →
usvg parse → render); `src/lib.rs` owns `BevyMcpHarnessPlugin` + `McpHarnessConfig` (`build` = the MCP listener (unless
`mcp_listener: false`) + `install`, which adds everything else — split so the fuzz glue can install the methods
without binding ports); `src/headless.rs` owns the render-less/offscreen support machinery;
`src/fuzz.rs` (feature `fuzzing`, `#[doc(hidden)]`, not semver) is the test/fuzz glue:
`BrpHarness` (the real methods in-process, through `dispatch::run`), `spawn_server` (a
served app plus a `ServedApp` handle that calls its methods over the channel), the fuzz entry points, wrappers
over internal validators. `examples/headless.rs` is the canonical host
composition and the smoke-test fixture. Four demo games show the tools on real game shapes
and are played over MCP by `tests/demos.rs`: `menu_ui` (menus, widgets, a scroll list,
typing), `arena_2d` (real-time 2D, no state hook — pause, step, inspect), `fps_3d`
(first-person 3D — camera, aiming, mesh picking), `quest_3d` (third-person 3D, no state hook —
set-ups with its own `teleport` cheat, the log as a run's record; the README's annotated screenshot). They share `examples/shared/host.rs`; each
file's doc comment lists the agent walkthrough the test runs. A fifth, `physics_3d`
(`required-features = ["physics_debug"]`, not in `tests/demos.rs`), is the live fixture for
the `physics` debug view: Avian3D bodies on a ramp, the barrel's collider a box.

## Extension points (host apps)

Both work after the plugin was added as a normal cargo dependency — no forking:

- **Custom methods**: `register_game_method(app, "game/x", system)` — one line per method,
  before or after the plugin. `register_game_method_with_precondition` adds a
  declared [`PreconditionFn`] (`fn(&World, params) -> Result<(), String>`) surfaced by the
  `game/plan_check` pre-flight method + MCP `plan_check` tool, so an agent can verify an
  intended call sequence would pass before sending it (advisory — the method's own checks
  remain the source of truth). Handlers run in the main world with `&mut World` access. Must
  be called where `&mut App` lives (`main` after the plugin, or a later plugin). Gotcha:
  filter the method's queries on the game's own marker components — the harness's cursor
  overlay spawns `ComputedNode`/`UiGlobalTransform` UI nodes that otherwise pollute
  `.single()`.
- **Custom MCP tools**: `McpHarnessConfig::extra_tools: Vec<HarnessTool>`. `HarnessTool::new`
  generates the input schema from the args struct (schemars), deserializes/validates arguments
  before invoking, and hands the callback a `HarnessClient`. Call `.with_method("game/x")`
  when the tool name differs from the underlying method so `plan_check` runs that method's
  declared precondition. Conventional shape: the callback calls the host's own custom method.
  Returning `Ok(json)` serves compact JSON text content; `Err(msg)` becomes a tool error. The
  host needs `serde`, `schemars`, `serde_json` (and `rmcp` only to name rmcp types) as direct
  dependencies.

## Commands

```sh
cargo build --examples                 # the lib + examples/headless.rs + the demo games
cargo run -q --example headless        # render-less host: no wgpu, no window
cargo run -q --example headless -- --render   # + render plugins (real Vulkan, offscreen)
cargo run -q --example menu_ui                # also arena_2d, fps_3d, quest_3d: a window, human-playable
cargo run -q --example menu_ui -- --offscreen # no window (GPU into an image); --no-render: no GPU
cargo run -q --example physics_3d --features physics_debug -- --offscreen   # the physics view's fixture
cargo test --all-targets --features fuzzing && cargo test --doc   # what CI runs
cargo test --lib --features overlay,render_debug   # the overlay and record/replay tests (src/overlay/tests.rs, src/record/tests.rs)
cargo run -q --release --example quest_3d --features playtest   # recorded by default; F4: the playtest overlay, every view; the run under mcp_harness/runs/latest/
cargo run -q --example menu_ui --features overlay -- --replay mcp_harness/runs/<run>/recording   # same build only
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
  cargo test --features render_debug,physics_debug --test render -- --ignored   # captures, lavapipe
scripts/fuzz-<libfuzzer|honggfuzz|fuzzcheck|test-fuzz>.sh <brp|pure|mcp> [seconds]   # nightly + the driver
scripts/fuzz-triage.sh [run-id]        # decrypt, replay and group a Nightly fuzz run's findings (age key)
scripts/mutants.sh <mcp|brp|all> [cargo-mutants args]   # results: target/mutants.out/
scripts/recording-bench.sh [10m,1h,10h] [formats]   # recording formats compared: target/recording-bench/results.md
scripts/pack-run.sh [run folder]       # a finished run folder as one <run>.tar.zst (default: mcp_harness/runs/latest)
cargo deny check advisories            # RustSec advisories against Cargo.lock (deny.toml: accepted ones)
cargo test --release --lib --features playtest,hotpath -- --ignored --nocapture profile_the_overlay   # hotpath: each overlay state's frame time and every system
cargo run --release --example quest_3d --features playtest,hotpath   # hotpath's report on exit (`hotpath-alloc`: allocations)
```

Tests (`tests/*.rs` need `--features fuzzing`): `brp_robustness` (hostile params to every
`game/*` method in-process), `input_model` (proptest-state-machine model of keyboard/mouse/
gamepad: held sets, one-frame edges, reset counts), `mcp_properties` (MCP validators against
independent oracles), `annotate` (anchors against arithmetic, the SVG allowlist as data,
renders against pixel sets), `arbtest` (arbitrary bytes through the three fuzz targets), `panic_log` (a target's
panic on another thread reaches the panic log, in a child process), `fuzz_corpus`
(replays `testing/fuzz/libfuzzer/seeds/` — add every fuzz finding there), `network` (the real
listeners over loopback: malformed bodies, hostile tool arguments, broken sessions, foreign
`Host`; `mcp_tools_do_what_they_say` checks every tool's effect against the app — extend it
when a tool changes; `mcp_refuses_requests_without_the_token`), `demos` (builds the four demo games with `$CARGO build --example` and plays each
over MCP, render-less, checking every action against the game — the examples' doc comments
are its script; `cargo test --all-targets` alone would leave a stale example binary; a demo
is stopped with SIGINT, so an instrumented run writes its coverage), `render` (`#[ignore]`d:
the `headless --render` and `physics_3d --offscreen` examples on a Vulkan device, their
captures checked by pixel — the start-up capture, `depth`/`normals`/`wireframe`, the `ids`
view (the red cube's centre names the red cube, nothing unidentified, the game put back), a camera
capture putting the cameras back, marks on the view only, the physics view for one capture).
Fuzz targets (`src/fuzz.rs`, run by four drivers under `testing/fuzz/` — libFuzzer,
honggfuzz, fuzzcheck, test-fuzz/AFL++; ADR 0017; excluded from the package): `brp` (method
calls + frames + a reset that must release everything), `pure` (validators, parsers, PNG
crop/downscale) and `mcp` (the served app over loopback HTTP: tool calls, raw JSON-RPC,
hostile headers and `Authorization` values (a request without the token must get 401); every request answered within 20 s, a panic on any thread
aborts, the tools' own waits capped by `cap_waits`). honggfuzz is not vendored: its
scripts pass `CFLAGS=-DTRUE=true` for current binutils, and the crate is pinned to the
installed `cargo-hfuzz` (`=0.5.62`). Its build script copies the `honggfuzz` executable
to `hfuzz_target/honggfuzz`, which rust-cache prunes (a file at a target directory's root):
restored, the build is up to date and never copies it again, so `scripts/fuzz-honggfuzz.sh`
drops the honggfuzz crate's build state when the executable is missing (every honggfuzz
campaign failed at start from the first cached night until this). Every target appends its
panics, any thread's, with a backtrace, to the file `BEVY_MCP_HARNESS_FUZZ_PANIC_LOG` names
(`fuzz::log_panics`; `scripts/fuzz-ci-run.sh` sets
`testing/fuzz/private/<driver>-<target>-panics.log`, sealed with the logs): AFL++ discards
the target's stderr. A served app's files go to a per-process temp directory, and each
process first removes those of exited processes (`prune_dead_processes_dirs`): AFL++ runs
inputs in new processes, and ~10 000 left-behind directories exhausted the temp dir's quota —
the target's abort on that panic was the nightly test-fuzz `mcp` "crash". CI: `ci.yml` (the tests above; its `render` job installs lavapipe —
`mesa-vulkan-drivers` — and runs `render` with `--ignored`), `nightly.yml` (twelve campaigns: each
driver × target, 30–60 min, corpora carried over; logs, crashing inputs and corpora sealed
with `age` to `.github/fuzz-artifacts.age.pub` — the job log shows counts only, never an
input), `mutants.yml` (weekly, informational), `advisories.yml` (`cargo deny check
advisories` weekly and on manifest/lockfile changes; accepted advisories are listed with
reasons in `deny.toml`), `cache.yml` (builds the `mutants`, `fuzz`
and `fuzz-<driver>` caches the scheduled jobs restore; keep their `env` equal).

The example runs ~10 minutes (60 fps, exits at frame 36000), logs observation lines every 120
frames, and brings up the MCP listener. Drive it from another terminal, with the token (set
`BEVY_MCP_HARNESS_TOKEN` when starting the example, or read `mcp_harness/mcp_token`):

```sh
TOKEN=$(cat mcp_harness/mcp_token)
# MCP (Streamable HTTP with sessions — capture the session id from the initialize
# response and send it as Mcp-Session-Id afterwards; every request carries the token):
SID=$(curl -si http://127.0.0.1:15710/mcp -X POST -H 'Content-Type: application/json' \
  -H "Authorization: Bearer $TOKEN" \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26",
       "capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}' \
  | grep -i mcp-session-id | tr -d '\r' | awk '{print $2}')
# then notifications/initialized + tools/list / tools/call with -H "Mcp-Session-Id: $SID"
# A method directly: tools/call — there is no other door (ADR 0020).
```

Verification checklist when touching a surface (the methods through their tools):
`game/client_info` (mode flags), `game/ui`
(dump lists the example button), `game/keyboard` (`{"key":"KeyW","pressed":true}` then watch the
example's own log lines flip `KeyW pressed=true`), `game/screenshot` (clean error in no_render;
PNG + crop + `unchanged:true` suppression when rendered — and a crop of an unchanged frame
still serves an image), `game/entities_on_screen` (the example's five meshes, `red_cube` left of
center and `metal_sphere` right — render-less too), `debug_view` `depth` then `normals` with
`--features render_debug -- --render` (both show the scene, neither is black). MCP:
`tools/list` shows 15 tools (14 core + the example's `demo_button`; 32 after `enable_tools
{"groups":["all"]}`), `tools/call
demo_button` round-trips, `tools/call read_guide {"guide":"playtest","section":"6"}` returns
the Screenshots section, `tools/call annotate` with an anchored `<rect>` on a capture
writes `<capture>-annotated.png` with the box where the sidecar says (render-less too, on a
PNG placed in the screenshots dir). For UI, input, time or world changes, also run `tests/demos.rs` and
play the touched demo `--offscreen` (a screenshot of `fps_3d` right after start shows the scene,
not only the HUD) and in its window (the default), where a person and the agent share the
pointer.

Operational notes for agent-driven sessions: run the example as a supervised background process
and gate on the MCP port listening; **a stale process from a previous run holds the port** —
the new run logs `AddrInUse` while the ready-check passes against the *old* process, which
answers every call. Kill it before concluding anything. A background job of a
non-interactive shell starts with SIGINT ignored, so bevy's Ctrl-C handler doesn't install
("Skipping installing `Ctrl+C` handler") and SIGINT doesn't stop the game: restore SIGINT
in the launcher, or the recorder's last lines are only flushed on a clean exit.

## Configuration (`McpHarnessConfig`)

- Port: MCP `DEFAULT_MCP_PORT` (15710). **MCP must never bind 15703** — that is
  `bevy_remote`'s render-subapp BRP port, which a host adding `bevy_remote` binds. A taken
  port moves to the next free one of `MCP_PORT_SEARCH` (16), skipping 15703
  (`mcp::reserve_port`, a std bind at plugin `build`, before `install`: the run folder's
  name, `run.json`, the token file and `client_info` take the port bound; the listener is
  handed to tokio). `mcp_port_exact` (`--mcp-port-exact`) binds only the configured port;
  a Replay relaunch (`RELAUNCH_ENV`) also keeps its port and waits for its parent's.
  `role: Option<String>` (`"client"`, `"server"`, …) is what tells kinds apart, not a port
  convention: `client_info` and `run.json` report it. `ports: BTreeMap<String, u16>`: the
  game's own listeners (`"game_udp"`, `"brp"`), reported the same way. The game chooses them
  with its own flags and defaults; the harness never allocates them (a cross-process
  allocator was tried and dropped, 2026-12-25: one server per machine needs none, a second
  one is given its port by hand, and an agent's fleet of headless clients needs no BRP —
  everything goes through MCP). `logs.rs` keeps the last error line (`LogBuffer::last_error`, cut at
  300 chars) for `summary.log.last_error`.
  `mcp_listener: false` (`--no-listener`) opens no port: the methods still run in-process
  (the overlay, the recorder, tests).
- `auth: McpAuth`: `Token` (default: `BEVY_MCP_HARNESS_TOKEN`, else a random token in
  `mcp_harness/mcp_token`, 0600), `Fixed(String)`, `None` (no token — loopback only, any
  local page can call it).
- `--mcp-port` / `--no-render` / `--no-listener` (and, with `record` — a default feature — `--no-record` /
  `--replay <dir>`; every run records unless `--no-record`, ADR 0022; with `overlay`, `--overlay-scale <factor>`, `--overlay-key <inputs>`,
  `--quick-capture-key <inputs>`) are read by `McpHarnessConfig::from_env` /
  `from_env_with_default_port(mcp)` (servers with their own conventions).
- **`run_dir: Option<PathBuf>`: one folder per run** (`src/run.rs`; a run is one start of
  the game to its exit). `None` = a new `<cwd>/mcp_harness/runs/<unix ms>-<port>/` (no
  `-<port>` without the listener; `-2`, `-3`… if it exists — `create_dir` fails on an
  existing folder, so two games never share one), and `runs/latest` is re-pointed at it
  (Unix: a symlink made beside it and renamed over it). In it: `run.json` (`display` — windowed, offscreen, headless — and at the end
  `participants` and `kind`, `run/kind.rs`, ADR 0023: an agent is an MCP session other than
  the overlay's Tools menu (`mcp::OVERLAY_CLIENT`); a person is window input (`WindowEvent`
  keys, buttons, wheel, touch, IME commits, dropped files — the agent's mocks never write
  them; not the cursor passing over), a real pad's (not `AgentVirtualGamepad`), the
  overlay's controls (`human` calls) or the Tools menu; a replay is `replay`; app, harness
  version, `build` — which build this run is, `build_info.rs`: the game's `crate`,
  `version`, `commit` (+ `dirty`, `commit_from`: `build` when `McpHarnessConfig::game_build`
  / `game_build!()` carries one from `GIT_COMMIT`/`VERGEN_GIT_SHA`, else `checkout`: `git
  rev-parse HEAD` in `CARGO_MANIFEST_DIR` at start, `GIT_OPTIONAL_LOCKS=0`), read from
  `game_build`, else the env `cargo run` gives the process (a library can't see the game's
  `CARGO_PKG_*` when it compiles); `debug_assertions`; `harness_version` and
  `harness_commit` (`build.rs`: `HEAD`, which it already watches, or the package's
  `.cargo_vcs_info.json` `sha1`); `game/client_info` reports it as `game_build` —,
  executable, args, cwd, pid, port, start; written at install and again when
  `RunRecord` is dropped — a clean exit drops the app — with `ended_utc`, `frames` and
  `exit`: `success`, `error <code>` (bevy's Ctrl+C handler exits with 130), `panicked`
  (dropped while unwinding), `dropped without AppExit` (the exit is read in
  `HarnessDispatch`, after the frame's last schedule: read in `Last`, unordered with
  bevy's `exit_on_all_closed`, a closed window's exit was missed); `ended_unix_ms: null` means a hard
  crash; and `summary` (`src/run/summary.rs`): notes with each one's first line (≤ 50),
  captures (PNGs with a sidecar), annotated copies (PNGs with an SVG), whether recorded —
  read from the folder, so a crashed run is summarized the same way by whoever reads it —
  plus what only the running game knows: tool calls by caller, polls left out like the
  recording does (`record`), and the log's warning and error counts (with the log layer);
  and `name` once a person named the run (`game/run_name`: ≤ 80 characters, one line; for
  this run kept in `RunRecord` so the final `run.json` has it, for a run beside it
  rewritten in place — `run_dir_named` takes one plain folder name that holds a
  `run.json`, never a path; a game still running elsewhere loses it when it writes its own
  at exit)),
  `log.txt`, `captures/`, `notes.jsonl`, `recording/`, and `calls.jsonl` (`run/calls.rs`,
  ADR 0025: every MCP call from any client, with `seq` — also the recording's
  `Entry::Call.seq` —, identity, whole arguments, `ok`, ms and the result; text over 64 KiB
  and every image to `calls/<seq>-<i>.<ext>`; written by `GameTools::call_tool` through the
  `CallJournal` resource). `run.json` also takes `participants.agents[].usage` and
  `summary.usage` from `AgentUsage` (what a client reported of its own tokens — only the
  in-process agent does; never estimated), and top-level sections from `RunSections` (the
  agent's `playtest`). `--run-dir <dir>` sets the folder. The paths are the
  `RunPaths` resource, which every writer reads; tests give each app a temp `run_dir`
  (`brp::tests::test_run_dir`), or it would write into the working directory. A folder that
  can't be created is a warning, not fatal.
- `screenshots_dir: Option<PathBuf>`: `None` = the run's `captures/`; set it to keep a
  host's own convention (a directory shared by concurrent games would serve one game's
  capture to another's poll — such a host calls the public
  `isolated_screenshots_dir(base, mcp_port)` for a `client-<port>/` subdirectory). Outside
  the run folder the run's readers (the overlay's Runs view, notes about captures, packs) miss
  the captures: they read `<run>/captures`; a startup warning says so.
- `record: RecordMode` (feature `record`): `Off`, `Record { dir }` (`None` = the run's
  `recording/`), `Replay { dir }`.
- `overlay_scale: f32` (feature `overlay`, default 1, clamped 0.5–4): the playtest
  overlay's starting size, on top of the window's scale factor; the person's own UI and text
  size from the overlay's Display section (kept in the settings file's `[display]`,
  `OverlayBindings::file`) win over it at the next start.
- `overlay_bindings: OverlayBindings` (feature `overlay`): what opens the overlay (`toggle`,
  default `F4`) and takes a quick capture (`quick_capture`, default `F5`), as strings —
  `"Shift+F5"`, `"Q"`, `"Mouse:Back"`, `"Wheel:Down"`, `"Gamepad:Select"` — two per action;
  and `file` (default `assets/bevy_mcp_harness.toml` under the working directory): the
  overlay's settings file (`overlay/settings.rs`), TOML, a table per menu — `[keys]` (every
  action's inputs, by id) and `[display]` (`ui_scale`, `text_scale`) — each menu rewriting
  only its own and keeping the rest (hand edits too); what is in it wins over the config at
  the next start, a menu's Reset removes its table. Files over 256 KiB or not TOML read as
  empty (warned). The unreleased `mcp_harness/overlay_bindings.json` /
  `overlay_display.json` are read once while the default file doesn't exist. Test apps set
  `file: None`.
- Feature `playtest` = `overlay` (+ `record`) + `render_debug`; not the physics view, which
  builds avian3d into the game at the game's precision — an avian3d game adds
  `physics_debug` (f32) or `physics_debug_f64` alongside.
- `offscreen: OffscreenMode`: `Owned(size)` = the harness owns the full headless stack
  (target + bootstrap UI camera + retarget chain + cursor overlay); `HostManaged(handle)` =
  the host keeps its own target/resource and machinery (for hosts whose headless code also
  runs without this crate compiled in) and the harness reads the handle + adds only the cursor
  overlay; `Windowed` = primary-window captures.
- `no_render: true`: `NoRenderMode` marker (screenshot methods return a clean error). The
  `target_info` shim is added only in `Owned` — a `HostManaged` host feeds its own.
- `render_on_demand: bool` (default `true`; `--render-continuous` disables, `--render-on-demand`
  enables): in offscreen modes (`Owned` / `HostManaged`) with rendering enabled, wraps
  `RenderApp`'s extract (`brp::install_on_demand_render`) to hide offscreen cameras via
  `bypass_change_detection` while idle, keeping `MainWorld` cameras, UI layout, picking, and
  `AssetEvent` extraction untouched while cutting CPU/lavapipe idle load. Wakes for any
  `CaptureInFlight` or `Screenshot` entity plus `ON_DEMAND_GRACE_FRAMES` (4) and waits for
  `CAMERA_READY_FRAMES` (2) consecutive `waiting == 0` render passes (so Bevy's GPU light
  clustering is populated) before capturing. `client_info` reports `render_on_demand` and
  `render_frames_drawn`.
- `state_snapshot` / `client_info_host`: the host's `game/state` payload, and extra mode flags
  merged under `"host"` in `game/client_info` (the harness payload is otherwise closed).
- `capture_components: CaptureComponents`: which components every capture keeps the values
  of (default: the game's crates, whole; `CaptureComponents::salient_only()` for only those
  marked `#[reflect(Component, @bevy_mcp_harness::Salient)]`; `.with("Transform")` adds a
  type). Marked components are always kept.
- `capture_blackout: bool` (default on — the captures are the same either way;
  `--no-capture-blackout` turns it off, `--capture-blackout` is accepted; the overlay toggles
  it at run time): accessibility — the window goes black while a debug view is captured instead of
  flashing its colours (below, "The capture curtain").
- `clickable: Option<ClickableFn>`: the host's clickable-UI convention for `game/ui` beyond
  `bevy_ui::Interaction` and the accessibility roles (e.g. an HTML-markup UI's click hooks).
  `Interaction` holders and nodes with an interactive `AccessibilityNode` role (every
  `bevy_ui_widgets` widget) are always clickable.
- `tool_profile: ToolProfile`: which built-ins a session lists at first (above).
- Log capture is not a config field: the host passes `bevy_mcp_harness::log_capture_layer`
  as `LogPlugin::custom_layer` (bevy installs the global subscriber once, inside
  `LogPlugin::build`, so a plugin added later can't). It inserts the `LogBuffer` resource:
  a 2000-entry ring of `{seq, frame, level, target, message}` (fields appended as
  `key=value`, messages cut at 2000 chars); the harness's own transport targets (`rmcp`,
  `hyper`, `h2`, `reqwest`, `axum`, `tower`, `bevy_mcp_harness::mcp`) are not captured,
  or reading the log would fill it. Without the layer `game/logs` errors with the line
  to add. **The same layer writes the run's `log.txt`**: every event past the filter,
  those targets included, uncut, `<UTC ms> <LEVEL> frame=<n> <target>: <message>`. Events
  before the file opens (`PreStartup`, so a `LogPlugin` added after the harness works too)
  are held, at most 20 000, and written first; a writer thread writes (a slow disk never
  stalls the logging thread), and `RunRecord`'s drop closes it after the final `run.json`,
  joining the thread so the last lines reach the disk.
- `disabled_tools` hides meaningless built-ins from `tools/list` and rejects calls.
- `extra_tools` + `register_game_method(app, "game/x", system)` for game-specific MCP tools
  and methods.

## Headless support: what the plugin adds, and why

All guarded so a full `DefaultPlugins` host is unaffected:

- `Assets<Image>` **only if missing** → then `OffscreenRenderTarget` (Rgba8UnormSrgb +
  `COPY_SRC`, needed by the screenshot readback), the `HeadlessUiCameraBootstrap` camera, and
  the `retarget_cameras_to_offscreen → maintain_default_ui_camera → keep_ui_camera_drawn_last`
  chain in `Update` (see `src/headless.rs` for the ordering invariants: exactly one clearer,
  `IsDefaultUiCamera` holder drawn last, `Projection::set_changed()` to force `target_info`
  recompute for late-retargeted cameras).
- `no_render`: `NoRenderMode` marker + `shim_camera_computed`, the part of `bevy_render`'s
  `camera_system` a render-less host still needs: `Camera.computed.target_info` (`bevy_ui`
  layout and `bevy_picking`'s UI backend read exactly that) and the projection's aspect +
  `computed.clip_from_view` (`world_to_viewport` projects through it — identity left
  `entities_on_screen` empty).
- **Visibility propagation** (`bevy::camera::visibility::VisibilityPlugin`): normally added by
  the render app (`RenderPlugin → CameraPlugin`); render-less hosts never get it, and without
  it every UI node stays `InheritedVisibility(false)` — `game/ui` sees nothing and picking is
  blind. Added when missing, together with `Assets<Mesh>` /
  `Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>` (its bounds systems validate those
  stores unconditionally and panic without them) and `CameraProjectionPlugin` (the frusta its
  culling reads — `CameraPlugin` adds the two together; without it every frustum is all zeros
  and `ViewVisibility` is arbitrary).
- **Pipeline warm-up for captures**: the render world's `PipelineCache` compile backlog is
  mirrored into the main world (`PendingPipelines`, wired in `Plugin::finish`). A plain
  capture requested while pipelines compile waits for them (`PendingPlainCapture`, at most 300
  frames) — the first screenshot of a fresh 3D scene showed only the UI over the clear colour.
  It also waits until the render app has run `RENDER_STARTUP_FRAMES` (3) frames: before
  them nothing is queued, so "none compiling" is meaningless — a capture asked for at frame
  1 came back all black (lavapipe, where the first frames take seconds).
  A `debug_view` capture (`render_debug`) waits `WARMUP_FRAMES` (5) and then the same way;
  five frames alone served a black `normals` capture right after a `depth` one.
- **A primary `Window` entity** when an `Owned` offscreen host has none (render-less hosts):
  inert without winit, sized like the target. bevy's click-to-focus (`PointerFocusPlugin`)
  requests focus only with one present — a clicked text field never focused, so typing went
  nowhere — and bevy_picking casts no mesh/sprite ray without one.
- **Classic `Interaction` under the agent pointer** (`headless::drive_pointer_interaction`,
  `PreUpdate` after `UiSystems::Focus`): upstream's `ui_focus_system` follows only a window's
  OS cursor — never an image target, never the agent's pointer in a window — so classic
  `Button`+`Interaction` menus, most existing games, never fired for the agent. The driver
  re-derives it for the pointer's target (the offscreen image, else the primary window) from
  the agent pointer and the left button with upstream's rules (`UiStack` top-down, `FocusPolicy` Pass/Block, clip-aware hit
  test, Pressed held until release), writing only real transitions so `Changed<Interaction>`
  fires once per press.
- The agent cursor overlay (`brp/cursor.rs`): spawns only while an offscreen target exists; recolors
  by hover (`CURSOR_HOVER` = `srgb(1.0, 0.85, 0.1)` = `(255, 217, 26)` in captures — verified
  pixel-level) and press state; `Pickable::IGNORE` so it never occludes the UI it mirrors.

## Hard-won invariants (do not regress)

- **`init_asset::<A>` is not idempotent.** It constructs a *fresh* `Assets<A>` and
  `insert_resource` replaces an existing store — divorcing it from handles the server already
  issued → `index out of bounds` in `bevy_asset`'s `handle_internal_asset_events` (observed as
  len 1, index 5, on rendered hosts). Every `init_asset` here is `contains_resource`-guarded.
  The same applies to the `Mesh`/`SkinnedMeshInverseBindposes` inits.
- **`game/keyboard` needs bevy's `serialize` feature** (this crate enables it): `KeyCode`
  variants deserialize by name through KeyCode's own serde impl.
- **Keys and mouse buttons are injected as `KeyboardInput`/`MouseButtonInput` messages,
  never written to `ButtonInput` directly.** Methods run after `Last`; the next
  frame's `keyboard_input_system`/`mouse_button_input_system` call `clear()` in `PreUpdate`,
  so a direct `press()` is seen by `pressed()` only and `just_pressed` never fires (review_0001
  A01, confirmed by probe; covered by `keyboard_mock_produces_press_and_release_edges`).
- **Gamepad mocking injects `RawGamepadEvent`s** (what `bevy_gilrs` sends), never writes
  `analog` or `digital` directly. Input crates (bevy_enhanced_input 0.26 confirmed) read
  `Gamepad::get` = analog (a `digital_mut().press()`-only mock silently did nothing);
  bevy-idiomatic code reads `pressed`/`just_pressed` = digital (an analog-only mock never
  fired them). `gamepad_event_processing_system` sets both, with edges and the pad's
  `GamepadSettings` dead zones. The virtual pad is a `Gamepad` (which requires
  `GamepadSettings`) plus `AgentVirtualGamepad`.
- **Mouse motion/scroll must be injected as real `MouseMotion`/`MouseWheel` events.** Bevy's
  `accumulate_mouse_motion_system` overwrites the `Accumulated*` resources every frame; a
  direct `insert_resource` is wiped before any reader sees it (confirmed live: `dx: 200`
  produced zero look rotation).
- **`bevy_ui::Interaction` under the agent pointer is the harness's**: upstream resets every
  off-window node to `None` each frame (and in a window follows only the OS cursor), so
  `drive_pointer_interaction` runs *after* `UiSystems::Focus` and rewrites it. In a window
  the agent pointer is bevy_picking's `PointerId::Mouse`, which the real mouse moves too, so a
  person's clicks still come out as upstream's. An unchanged value is written with
  `bypass_change_detection` and its stored tick restored — otherwise upstream's reset plus
  this rewrite flagged `Changed<Interaction>` every frame and a classic button fired on every
  frame of a hover. The game sees one `Pressed` transition per click (`tests/network.rs`
  counts it).
- **`game/ui` rects are the visible part.** A node's layout rect is cut by its
  `CalculatedClip` (scroll areas, `Overflow::clip`) and the frame; fully clipped nodes are
  not reported. The clip rects live in the clipping node's local space: map them back axis
  by axis, not through the full affine — a one-axis clip (`scroll_y`) is infinite on the
  other axis, and the matrix's zero off-diagonal times infinity is NaN, which
  `Rect::intersect` silently ignored. `click_node` additionally re-reads the UI after moving
  the pointer and refuses to press when the target isn't the hovered node (an overlay
  covers it).
- **Tool-internal `game/ui` reads use `peek`** (no unchanged-suppression bookkeeping):
  `click_node`'s target lookup once recorded the dump as seen, and the agent's next
  `ui_tree` answered `unchanged` with no nodes it had ever received.
- **Per-client read state** (`brp::PerClient`, LRU of 64 clients, keys ≤ 64 bytes): the
  unchanged suppression of `game/ui` (keyed by client *and* filter — a filtered read and
  an unfiltered one are different views; one slot per client once let a `click_node`
  post-dump turn the agent's next `ui_tree` into a full dump), of `game/screenshot/get`,
  and the `game/logs` cursor. Callers without `client` share the `""` slot.
- **`game/ui` diffs** (`ui::ui_diff`) are keyed by entity id: `None` (→ full dump) on a
  row without an id, a duplicate id, or rows common to both dumps in a different order —
  render order is information, and a diff that can't express it must not be sent. An
  added row carries `after` (the previous row's id in the new list) so the full list is
  reconstructible (`fuzz::apply_ui_diff` is the property's oracle). A diff is sent only
  when its JSON is smaller than the node list.
- **The `physics` debug view drives the host's `PhysicsDebugPlugin` and never adds it**
  (`brp/physics_debug.rs`, avian3d 0.8). Its debug renderer doesn't compile without a collider
  backend, and avian3d refuses two, so the feature names the game's precision:
  `physics_debug` takes `parry-f32` (avian's default), `physics_debug_f64` takes `parry-f64`
  — one hard-coded backend once made every f64 avian3d game fail to build. `build.rs` sets
  `cfg(physics_view)` for either; the code gates on that. Verified live on an f64 copy of
  `physics_3d`. Added by the harness, the plugin
  starts enabled, so players see the collider gizmos. Its `change_mesh_visibility` also runs on the
  first frame and writes `Visibility::Inherited` on every rigid body. The capture writes
  `GizmoConfigStore` through `bypass_change_detection`: avian rewrites rigid-body visibility
  whenever the store changes, and `extract_gizmo_data` reads it every frame either way. It is
  one capture: the host's `enabled` and `collider_color` are restored on `ScreenshotCaptured`
  (a second request while one is pending keeps the first's saved settings). Before turning
  anything on it checks that `PhysicsPlugins` resources exist (`PhysicsLengthUnit`,
  `ColliderTrees`, `SolverBodies`, `Time<Substeps>`): avian's enabled draw systems read them,
  and a missing one would fail validation, which panics the game. Verified live on
  `physics_3d --offscreen`: physics captures carry the collider gizmos (1117 orange px), and the
  plain capture after them has none.
- **The `ids` view never touches the game's camera** (`brp/ids_view.rs`, `crate::ids`;
  feature `render_debug`). Bevy 0.20 has no entity-id pass (picking casts CPU rays; only
  meshlets have a visibility buffer), so for one capture every reflected
  `MeshMaterial3d<M>` on a mesh entity is taken off (`ReflectComponent::take`; a game's own
  material types are found by their registration, which `MaterialPlugin` makes) and an
  `IdsMaterial` put on: an unlit flat colour, red/green the row's bytes, blue a check byte,
  written as `srgb_to_linear(byte)` so the sRGB target stores the byte (a standard
  material's cut-out kept; blended surfaces cut at half alpha). It is drawn by a harness copy
  of the scene camera (`IdsCamera` + `headless::HarnessCaptureCamera`, which
  `keep_ui_camera_drawn_last` skips — it handed the copy the game's clear colour): cleared
  black, MSAA, tonemapping and deband dither off, none of the game camera's post passes;
  the other cameras on the target inactive; a windowed game without `IsDefaultUiCamera`
  gets one on bevy_ui's choice, or the UI moved to the copy; gizmo groups off (without
  change detection). **Set up in `Update`** (`prepare`): a camera spawned after `PostUpdate`
  has no directional-light cascades, and bevy_pbr's render unwraps them — the first try
  panicked the render thread. The copy follows the game camera in `PostUpdate` between
  propagation and `UpdateFrusta`; the runner (`Last`) swaps meshes that appeared, waits out
  the warm-up and spawns the capture with its own encoder (`spawn_capture_with`): colours
  to rows (a colour that doesn't check is `UNIDENTIFIED` 65535, never guessed), the UI
  painted from the capture's `ui` rects (rows with text, a name or a role, under 90 % of the
  frame), a 16-bit grey PNG. The frame record gets `ids: {rows, meshes}`
  (`extend_capture_record`); the first poll adds each row's `pixels` and `box` from the
  file (`ids_table_with_coverage`; a row with none is `null`, its index kept by place) and
  `unidentified_pixels`, and serves false colour. Everything is restored on
  `ScreenshotCaptured`, and by the runner if the capture stopped blocking without one.
  Checked live: 127 meshes of `quest_3d`, 0 unidentified; the plain capture after it is
  byte-identical to the one before.
- **Set-of-marks** (`brp/marks.rs`): marks are collected when the capture is *requested*
  (the frame being captured), stored in `LastCaptureParams`, and drawn on the served view
  after crop/downscale (scaled by the view's `coordinate_scale`, offset by the crop) —
  never on the file on disk. Every pixel write is bounds-checked; a mark off the view is
  skipped. The tag sits above the box (inside it at the top edge), so it doesn't cover the
  object.
- **Annotations never hand the agent's SVG to usvg** (`src/annotate.rs`, ADR 0015). The
  overlay is network input rendered in the game process, and SVG rendering can kill a process
  outright: bevy_markup's ADR 0038 measured usvg's converter overflowing the stack (an abort —
  nothing to catch) on a few KB of nested references, filter chains running 30 s+, and
  `href`s reading files from disk. `sanitize_svg` parses with roxmltree (no DTD, 50 000-node
  limit), keeps an allowlist (`ELEMENTS`; attributes by value kind in `attribute_kind`;
  `style` declarations checked like attributes and written back as attributes), bounds
  elements (2000), depth (16), numbers (±100 000), list sizes, text and opacity layers, and
  writes a **new** document from what it kept — no `url()`/`href` survives except the
  built-in `marker-end="url(#arrow)"`; transforms are `translate`/`rotate` only (a user unit
  stays a capture pixel). `parse_overlay` then gives usvg no resources dir and an image
  resolver that refuses both closures, and checks a dash budget on the parsed geometry (a
  fine dasharray on a long path is millions of segments). Widening the allowlist means
  re-deriving these bounds — read ADR 0038's probe first.
- **Annotations are drawn off the frame and off the capture.** `game/annotate` does the
  cheap checks synchronously (so mistakes answer at once) and spawns the parse, render and
  PNG encode on `AsyncComputeTaskPool` (`Annotations` holds ≤ 4 in flight); the output is
  `<capture stem>-<label>.png` + the rendered `.svg` beside it via `.tmp` + rename. Anchors
  resolve against the capture's **sidecar** (`frame`, `entities`, `ui`, `marks` of that
  frame — see "A capture's tables are its own frame's"), never the live game. `stamp`
  (`annotate::stamp_svg`) is the provenance plate drawn by the harness, three lines:
  `<app_name> at <commit> · frame <n> · +<MM:SS.t>` (the capture's `frame` and startup
  uptime `elapsed_secs` from the sidecar, falling back to the live world; omitted when
  absent), `<UTC time> · bevy_mcp_harness <version>`, `annotated by
  <model>`. `model` and `commit` are the agent's, `app_name` the host's
  (`McpHarnessConfig::app_name`, default the executable's name; the demos set theirs) — each
  ≤ 64 characters, no control characters or U+FFFE/U+FFFF, XML-escaped. In a corner,
  sized `characters × 7 + 28` px. It is appended after the anchors
  are expanded (`{{` in a model name stays text) and goes through `sanitize_svg` with the
  rest. Fonts (`assets/fonts/`,
  *not* in LFS — `include_bytes!` of an LFS pointer would compile; the README there records
  the build): the default and `monospace` family is Iosevka Slab Mono Fixed, regular + bold.
  It is strictly 0.5 em with no ligatures, so the skills size panels by character count. It
  ships as null-transform WOFF2 subsets, decoded once by `src/woff2.rs`, because fontdb reads
  only TTF/OTF. The decoder refuses transformed `glyf`/`loca` instead of reconstructing
  them, so re-subset with `transform_tables=set()`. It is every generic family. No other
  font is bundled (DejaVu Sans was, until this font replaced it); system fonts load once,
  last, as the fallback.
- **The harness version is decided at build time** (`build.rs` → `HARNESS_VERSION`, reported
  as `client_info` `harness_version` and by the `{{harness}}` anchor): the crate version only
  when the build is that release — a published package (cargo puts `.cargo_vcs_info.json` in
  every package) or a checkout at the `v<version>` tag with clean tracked files — and
  `<unreleased>` otherwise. `Cargo.toml` keeps the last release's number while `main` moves
  ahead, so reporting it alone labelled unreleased code as the release. A package whose
  `.cargo_vcs_info.json` says `"dirty": true` is unreleased. A packaged build also watches
  `.cargo_vcs_info.json`: `cargo package` verifies in the checkout's `target/` and can share
  its build-script run, and the checkout then reported `0.5.0` for unreleased code until
  `build.rs` changed (a missing watched file reruns the script). The script watches `HEAD`, its
  branch, `refs/tags` and `packed-refs`, and the index only while `HEAD` is tagged: a rerun
  recompiles the crate, and watching the index and every ref recompiled it after each
  `git status`/`add`/`fetch` (review_0002 B04). `/build.rs` must stay
  in the package `include` list. `{{harness}}` writes the version XML-escaped (`&lt;unreleased&gt;`).
- **`{{utc}}`, `{{harness}}`, `{{frame}}`, and `{{uptime}}` are the text anchors**: `{{utc}}` expands to the time the annotation was requested
  (`Anchors::now`, `annotate::format_utc`: `2026-12-16 14:05 UTC`, a hand-rolled
  `civil_from_days` — no date crate), for the stamp every annotated image carries (playtest
  §6a step 4); `{{frame}}` and `{{uptime}}` expand to the capture's game frame and
  `+MM:SS.t` (or `+H:MM:SS.t`) time since startup (`annotate::format_uptime`, from the
  sidecar's `frame`/`elapsed_secs`). Placed in an attribute they fail the allowlist like any non-number. `utc_now`
  shares `annotate::utc_parts`; `tests/annotate.rs` checks both against `date -u` values and a
  day-counting oracle.
- **Step scripts** (`game/time` `step` `inputs`/`record`/`until`): everything is validated
  before anything is mutated (`input::validate_device_call` runs the device methods' own
  param parsing; `world::ValueRef::resolve` checks names and takes a first reading). A
  frame-k entry is injected at request time for k = 0, otherwise in `Last` of frame k−1 —
  the messages are read in frame k's `PreUpdate`. Records and `until` are read in `Last`
  of each frame, after the game's systems. The report (`{"action":"report"}`) says
  `frames_run` and `stopped_by` (`frames` / `until` / `cancelled`); a pause or resume
  during a step cancels it. A failing scripted call (e.g. a `move_to` with no pointer
  target) is collected in `errors`, not fatal.
- **The default `game/state`** (`world::default_state_snapshot`, used when the host
  registered no hook): reflected `State<S>` values by `S`'s short name and the reflected
  resources of non-engine crates (`ENGINE_CRATES` — an explicit list, not a `bevy` prefix,
  so a `bevy_*` game crate is still reported), 24 resources at most, values over 1 KiB
  replaced by a size note.
- **`aim_at`'s gain is learned, not assumed**: the camera's mouse sensitivity is the game's.
  It probes 5–20 counts per axis when no `counts_per_px` is given, then corrects by secant
  (`secant_gain`: `None` for a response under half a pixel). It waits 3 frames after each
  motion (the `game/time` status frame counter), so it is exact when paused.
- **`click_entity` presses only where picking hovers the entity** (the `game/ui` dump's
  `hovered_entities`, read with `peek`): the center first, then four points at 25 %/75 %
  of the box inside the viewport. The error names what is in front, or the missing
  picking backend when nothing is hovered anywhere.
- **Frame stepping is exact by construction** (`game/time` `step`): it pauses
  `Time<Virtual>`, swaps `TimeUpdateStrategy` to `ManualDuration(frame_ms)` (the previous
  strategy is kept in `FrameStep` and restored — it isn't `Clone`, so it is moved out and
  back), unpauses, and `advance_frame_step` (`Last`) counts the frames down, then pauses and
  releases the step's `hold_keys`. 30 frames × 10 ms advance `elapsed` by exactly 0.3 s.
  `Time::set_relative_speed` panics on negative/non-finite speeds — validated first.
- **No tool writes the world** (ADR 0022): `game/set` / `set_value` were removed. An agent
  plays through input like a person; a game's test shortcuts are its own methods
  (`register_game_method` + a `HarnessTool`: `arena_2d`'s and `quest_3d`'s `teleport`), kept
  in `dispatch::GameMethods`, and replay runs each again at its frame
  (`replay::rerun_game_methods`, in `HarnessDispatch` before `DispatchRun`, warning when it
  succeeds or fails differently from the recording).
- **Typing** (`game/keyboard`, `game/type`): the logical key and text follow a US layout with
  Shift applied (`US_LAYOUT`: letters, digits/`!@#…`, punctuation). `game/type` writes every
  message in one frame (Shift down, key down/up, Shift up per character), so `just_pressed`
  fires once per key in order; characters outside the table go out as
  `KeyCode::Unidentified` with the character as logical key and text.
- **Agent positions are physical pixels; a window pointer is logical.** Screenshots, `game/ui`
  rects and the entity tables are physical; bevy_picking keeps a window's `PointerLocation` in
  logical pixels. `brp::pointer_scale` converts at that boundary (`current_pointer_location`
  reads physical, `to_picking` writes logical, `Move` deltas too) — writing physical pixels
  put every agent click at twice the distance on a scale-2 display, off the window.
- **Mouse pointer target** = offscreen image if present, else the primary window
  (`WindowRef::Primary.normalize(Some(entity))` — `NormalizedWindowRef` is a private-field
  newtype over `Entity`, not an enum). `move_to` errors when neither exists.
- **`game/screenshot/get` unchanged-suppression** hashes the *served view's* PNG bytes
  (`DefaultHasher`) — after crop/downscale, not the file: a crop of an unchanged frame is an
  image the agent hasn't seen (review_0001 A02). Identical pixels → identical bytes, so a byte
  hash is an image hash. `unchanged: true` omits `png_base64` on purpose; `refresh: true`
  forces it. Polls name their capture by `path` (the MCP tool always does), so a poll can't be
  answered with the previous capture while the new one encodes.
- **Captures are encoded off the main thread** (`AsyncComputeTaskPool`) to `<path>.tmp`, then
  renamed: a poll sees no file or the whole file, never half of one.
- **A capture keeps what its entities held** (`src/components.rs`): the frame record's
  `components`, `{"<id>": {name?, ancestors, values: {Type: value}}}`, for every entity of
  its `entities` and `ui` tables (and an ids capture's meshes, `add_capture_components`) —
  an ancestor gets an entry only when it holds a kept component (a glTF mesh is a child of
  the entity the game knows). Kept (`McpHarnessConfig::capture_components`,
  `CaptureComponents`): by default every reflected component of a crate not in
  `ENGINE_CRATES` (third-party crates count as the game's), always those whose type carries
  the custom reflect attribute `@bevy_mcp_harness::Salient`, and types named in `also`.
  Values are kept whole — a playtest's lost detail costs more than disk — except one whose
  JSON is over 1 MiB, replaced by `{"omitted": "<n> bytes…"}`. Serialized on the main
  thread at the request (it needs the world); `quest_3d`'s 130 entries are 40 KB of
  sidecar. Every record also has `utc_ms` and `utc` (ISO 8601): a caption replaces the
  file name as a capture's label, and the time in a file name is no record to rely on.
- **A capture's tables are its own frame's** (`CaptureRecords`, review_0002 B01): every
  capture is spawned through `spawn_capture`, which records `frame`, the view
  (`debug_view`: `plain`, `depth`, …, carried from the request by `CaptureInFlight`, since a
  deferred view is spawned frames later), the `game/state` payload, the `entities` table and
  the `ui` rects in the same call. The poll serves that
  record and writes it to the sidecar. Reading them at the poll described a frame several
  later: on `arena_2d`, running, a box 34 px off the player. The deferred runners (plain
  warm-up, debug views, physics) are in `Last` and requests in `HarnessDispatch`, both after
  `PostUpdate`, so the record and the render see the same propagated transforms and layout.
  A poll of a capture this process didn't take reads its sidecar, else the live world with
  `frame: null`.
- **The capture curtain** (`brp/curtain.rs`, `capture_blackout`): in a window the debug
  views are drawn on screen for the frames a capture takes — a flash of flat colour, bad for
  photosensitive people. With the option on, a request for any view but `plain` (after its
  fallible checks, before the view's set-up) moves every camera on the primary window to an
  offscreen image of the window's physical size (`Bgra8UnormSrgb` + `COPY_SRC`, kept between
  raises), marks bevy_ui's camera `IsDefaultUiCamera` if none is (or the UI would go to the
  black camera), and spawns a black `Camera2d` (`HarnessCaptureCamera`, an empty render
  layer) on the window. The request's own frame has no camera on the window, and bevy's
  `prepare_windows` then skips it: it keeps its last frame, then black. Captures — plain
  ones too — are taken from the image while it is up (`capture_image`, read by
  `capture_screenshot` and `default_scene_camera`), **with the cameras' `ImageRenderTarget`,
  scale factor included**: a screenshot replaces the output of the cameras whose target
  *equals* its own, and that equality compares the scale factor — captured at 1.0 while the
  cameras drew at the window's 2.04, every capture was all black. Lowered (targets and
  marker put back, the camera despawned) after `GRACE_FRAMES` (8) frames with no capture
  in flight, so the overlay's run of views is one stretch of black. Checked live in a
  window: the window black mid-curtain, all five views of an F5 drawn, the camera back on
  the window after.
- **One capture at a time** (`CaptureInFlight`, review_0002 B03): set by the request,
  cleared by its `ScreenshotCaptured`. A request meanwhile is refused with
  `CAPTURE_IN_PROGRESS` and the pending path; the MCP `capture` retries on it. Each deferred
  kind was one resource, so a second request replaced the first's path (never taken), a
  second wireframe request saved the harness's own config as the host's, and a camera
  capture's restore is one resource. After `MAX_IN_FLIGHT_FRAMES` (600) a capture that never
  completed stops blocking. Every fallible check (the physics view's availability, an
  overlay's camera) runs before the request writes anything (review_0002 B02: a rejected
  physics request left the cameras reordered).
- **Camera-targeted captures** (`{"camera": id}`) raise `Camera.order` to 900_000, deactivate
  the other content cameras on the same target, raise the `IsDefaultUiCamera` holder to
  900_001 (UI and cursor stay in this frame's capture), and restore all of it via
  `CameraCaptureRestore` on `ScreenshotCaptured` — raising the order alone composited the view
  over the other cameras' frame (review_0001 A08). `keep_ui_camera_drawn_last` considers only
  *active* cameras, or it would hand the clear to a deactivated one. The capture reuses the
  shared offscreen texture — a brand-new image is unknown to the render app and `Screenshot`
  warns forever.
- **One default-camera rule** (`brp::default_scene_camera`): active, on the capture surface,
  never `HeadlessUiCameraBootstrap`, `Camera3d` first, then highest order. The
  `entities_on_screen` default, the screenshot `entities` table and `debug_view` all use it —
  the UI camera is drawn last, so "highest order" alone projected the scene through it
  (review_0001 A04). Entity projections are scaled to physical pixels
  (`world_to_viewport` is logical) to share the screenshot's space.
- **rmcp 3.15 API notes**: `ServerInfo` is a deprecated alias — use `ServerConfig`;
  `#[tool_handler(router = self.router)]` takes an arbitrary expr (that is how `extra_tools`
  join the router); dynamic routes are `ToolRoute::new_dyn` over `ToolCallContext` (public
  `arguments` field); `CallToolResult` → `CallToolResponse` via `Into`.
- **bevy 0.19.1 (vs 0.19.0) API drift** the port hit: `RenderTarget::as_image()` returns
  `&Handle<Image>` (0.19.0 returned `&ImageRenderTarget`); built-in BRP methods are `world.*`
  (not `bevy/*`); `world.query` selects via `data.components` (plural) + `filter.with`;
  `FrameCount`/`FrameCountPlugin` live in `bevy::diagnostic`; `TimePlugin` in `bevy::time`;
  `PipelinedRenderingPlugin` in `bevy::render::pipelined_rendering`;
  `SkinnedMeshInverseBindposes` in `bevy::mesh::skinning`; `NormalizedWindowRef` in
  `bevy::window`; `TextFont::font_size` is a `FontSize` (`Px`/`Vw`/…), not an f32.
- **Rendered headless must disable `PipelinedRenderingPlugin`** (the render app runs a frame
  behind; with `ScheduleRunnerPlugin` driving, no-winit pipelining breaks) — the example shows
  the proven composition (`DefaultPlugins` minus winit + pipelining, plus a primary `Window`
  entity: without winit it never gets a `RawHandleWrapper`, so the renderer never extracts it,
  but bevy_picking 0.20's `Location::is_in_viewport` returns `false` with no primary window —
  even for image targets — so without it no ray is cast and mesh/sprite picking never hits
  offscreen. UI picking doesn't need it).

## Recording and the playtest overlay (features `record`, `overlay`; ADR 0019)

- **A session** (`src/record/`) is `session.json` + `frames.jsonl`, a line per frame: the
  real-time delta, `paused`/`speed` of `Time<Virtual>` as bevy's time update used them
  (sampled in `First` after `TimeSystems`), the input the game saw (a person's and the
  agent's mocks alike — after the overlay rewrote its own), entries (tool calls with `by`
  `mcp`/`human`, minus pure reads — `game/notes`, `game/logs`, the polls; notes; the overlay
  opening and closing; `record_message` messages) and every 60 frames the game's digest. The
  line is flushed after the frame's tool calls (`HarnessDispatch`, after `DispatchRun`), on a
  writer thread. **Uncompressed while the game runs; a finished run folder is compressed
  whole** (`scripts/pack-run.sh`: tar through `zstd -19 -T0`). Chosen by measurement
  (`src/record/bench.rs`, `scripts/recording-bench.sh`: a generated playtest in the
  recorder's own types, in JSON Lines, MessagePack, postcard and bitcode, uncompressed,
  gzip, lz4, zstd 1–19, flushed per frame or per second, each decoded again and compared):
  encoding costs under 0.2 µs a frame in every format but bitcode (0.55); 10 h are 278 MB of
  JSON Lines, which `zstd -19` packs to 28 MB in 13 s on 16 cores — smaller than anything
  compressed while recording (zstd 9 in the writer: 36 MB and ~80 MB of compressor memory in
  the game) and than a binary format compressed alike (postcard: 31 MB, for positional
  mirror types and an unreadable file). `serde_json/float_roundtrip` is on with `record`: a
  digest read back one ulp off was a divergence that wasn't there.
- **Every input kind bevy has is recorded** (`RecordedInput`): keys, mouse buttons, motion,
  wheel, focus loss, the cursor (`CursorMoved`/`Entered`/`Left`), touches, touchpad gestures
  (pinch, rotation, double tap, pan), IME (preedit, commit, enabled, disabled), file drag and
  drop (the path: replay needs the file still there) and gamepads. The window kinds are read
  in `First` (`collect_inputs`, `WindowInputs`); the pads in `PreUpdate`
  (`collect_gamepads`, `RecordSystems::Gamepad`: in `InputSystems` after bevy_gilrs and the
  overlay's `intercept_gamepad`, before bevy applies them) as raw events — connection (name,
  vendor and product ids), button values 0–1, axis values — keyed by the pad's
  `Entity::to_bits`. While the overlay has the input only releases are recorded: keys and
  buttons released, a finger lifted or canceled whose touch was recorded, a pad button or
  axis back at 0, pads plugged in or out. Opening the overlay lets go of everything with real
  messages (keys, buttons, a `Canceled` touch per finger down, `release_gamepads`: a raw 0
  for each held button and axis), and `isolate_input` empties `Touches` while it is open;
  closing records a `CursorMoved` to where the pointer is now (or `CursorLeft`), since its
  moves under the overlay weren't. A gamepad's held stick stays at 0 after closing until it
  moves, live and on replay alike.
- **Replay** (`--replay <dir>`) refuses another build (a hash of the executable), then per
  frame, before `TimeSystems`: `ManualDuration(recorded dt)`, the recorded pause and speed,
  live input dropped, the recorded input injected — each window kind as its own message and
  as a `WindowEvent` (picking reads the pointer from those; before, a replayed click never
  reached picking), the cursor also put in `Window::cursor_position` (bevy_winit then moves
  the system pointer there), other window events (resizes, focus) kept. The pads in
  `PreUpdate` (`drive_gamepads`, `Pads`): live pad events dropped (a pad on the replaying
  machine stays unconnected, also after detaching), a recorded pad spawned when it connects,
  or at its first input for one with no connection event (`game/gamepad`'s virtual pad, a
  pad there before recording). `game/mouse`'s `move_to` goes to picking directly
  (`PointerInput`) and is not in the recording. The harness's tool calls are not run again —
  their input and time effects are already in the frame, and none writes the world; the
  game's own methods are (above). It stops at
  the first digest that differs (logging the differing keys) or at the end, and detaches:
  live time and input from there. `src/record/tests.rs` records a game through the methods
  (keys, a pause, a note) and replays it to the same `f32`; a changed game diverges at frame
  60; `every_kind_of_input_replays` plays a pad (connected, a button, a stick), the virtual
  pad, a touch, the cursor, IME text, gestures and a file drop, and the replay's game reads
  the same; the overlay's `opening_lets_go_of_pads_and_fingers_in_the_recording` holds a
  stick and a finger across F4 and replays it.
- **Notes** (`game/note`, `game/notes`) are kept in a ring of 256 with a per-client read
  cursor, recorded or not, and each is appended as a JSON line to
  the run folder's `notes.jsonl` (created at the first note; both methods answer its path
  as `file`) — without a recording a person's notes were lost when the
  game exited; a note snapshots its entities (reflected components, the game's
  `describe_entity`). The overlay's are author `human`, presses on the agent's panel
  `kind: press` with the button's `data-with` — clicks and submits only; the panel's
  other signals (enter, leave, press, release) are renamed and dropped. A note's `frame` is the game's
  (`GameFrame`, `game_frame.rs`: updates with `Time<Virtual>` unpaused, counted in `First`
  after the time update; a step's frames count, the overlay's paused ones don't), as are a
  capture's, the log's, `run.json`'s `frames` (`updates` counts every update) and
  `game/time`'s `frame` (`updates` too). App updates stay for the recording's timeline
  (replay), a capture's in-flight age and frame-counted waits.
  **Every note is attached to something** (`about`, `record::About`, resolved by
  `resolve_about`): no `capture` is the run (`run`: this one, or a run folder beside it by
  name); a `capture` is that capture, in the run whose `captures/` holds it
  (`run::locate_capture`: this run's capture directory wherever the host put it, else
  `<runs>/<run>/captures/`, by canonical path — a capture anywhere else is this run's, by
  the path given, with no sidecar read); with live `entities` (this run's captures only) or
  `picked` (ids from the capture's sidecar, any run's) and `at`, those entities in it,
  their sidecar rows copied with `table: entities|ui`. The note goes to the notes file of
  the run it is about, and a note about another run carries `from_run`. A copied row
  carries `components`: what the capture kept for the entity and its ancestors
  (`record::sidecar_row`, `components::values_for`). A note's text is Markdown; **entity links** in it, `[label](entity:<id>)`
  (`<id>`: the u64 or the logs' `612v0` form, `record::entity_link_id` — the Runs view reads it too; `record::entity_links`, pulldown-cmark: a link in a code span is text), are resolved
  like `picked` (`resolve_links`, ≤ 32): with a capture, to its sidecar rows; on this run
  without one, to live entities (`entity`, `name`); a link to nothing is invalid params.
  They go into the note as `links` (each row plus its `label`). Every note has `utc_ms`.
  The overlay renders notes with `overlay/markdown.rs` (`note_html`): Markdown's own
  elements only — raw HTML becomes escaped text (so a note can't put a `data-on-click`
  button in the overlay), an image its alt text, a web link its text and address, an
  entity link stays `<a href="entity:N">` (bevy_markup's `open` signal; `filter_signals`
  turns it into picking the entity in the open capture, like a click on it). A typed line break is a newline
  (bevy_markup draws no `<br>`; `.md p, .md li` are `pre-wrap`). A proptest checks the
  output uses only the allowed tags.
- **The overlay calls methods, never reaches around them**: pause/resume/step are
  `game/time`, Capture is `game/screenshot` once per view this build has (plain, then
  `ids` — right after plain, when the game has a 3D camera and `PbrPlugin`, else the status
  says why not — and `depth`/`normals`/`wireframe` with `render_debug` — the status says so
  without it —,
  `physics` when available; not motion vectors, all zero in the paused frame the overlay
  shows; a build with the physics view in a game without avian3d's `PhysicsDebugPlugin`
  says after the capture why there is no physics one), one at a
  time, labelled `human-<view>`, each then polled with `game/screenshot/get` so its sidecar is
  written. **F5 is a quick capture**, the overlay open or not (`quick_capture`): it pauses the
  game unless paused, takes the same views, and resumes it when they are written
  (`finish_capture`; if the overlay opened meanwhile, it keeps the game paused and resumes
  on close); while the overlay is closed a toast (the `Notice` node, 4 s of real time) says
  what it took or why not. A note on a capture is `game/note` with the capture, the picks
  and every view's file of its Capture in `views` (`{"plain": …, "ids": …}`; `views_of`:
  the nearest plain capture at or before it and those after it up to the next plain one,
  by the sidecars' `debug_view`) — the files of one Capture were told apart only by order
  and size. **A person points at things in captures, never in the live game**: the
  overlay has no live selection and no note on the game as it runs (its controls are
  Pause/Resume, Step, Capture, Runs, Close, and in a window the black-screen toggle) — a capture is frozen, keeps the components,
  and with the ids view picks exactly; the note is written beside it. All through `dispatch::run_as(…,
  Some("human"))` in `HarnessDispatch`, so they are recorded like an agent's.
- **The overlay's key bindings** (`overlay/bindings.rs`; F4 and F5 below are the
  defaults): each action has two slots, each an input — a key with the modifiers held for it
  (exactly those: with Shift held, a plain `F4` binding doesn't fire and F4 is the game's),
  a modifier alone, a mouse button but `Left` (the overlay's click), a wheel direction (one
  action per turn: events under 0.3 s apart are one), a gamepad button (pressed from 0.75,
  released under 0.65, as `GamepadSettings`' defaults). `Escape` isn't bindable (it cancels
  and closes dialogs). Those two are the global actions; the rest of `bindings::Bound` (18 in
  all: pause/resume, step, note, the capture modal's and the note editor's keys) act only in
  the open overlay and take keys only (a mouse button or the wheel there is the overlay's own
  gesture; binding one is refused with a message). `intercept` looks up only the global ones;
  the others reach their handlers (`overlay_keys` in `mod.rs`, `escape_closes_the_modal`,
  `dialog_keys`), which ask `Bindings::pressed(bound, key, held, typing)`: exactly the
  modifiers bound, a repeat only for actions that repeat (step, Capture/view steps, walking),
  and a text-typing key left to a focused field unless the binding holds Ctrl/Alt/Super.
  `Bindings::labels()` (cached, `"A"`, `"Ctrl+0 or Ctrl+Numpad0"`) is every overlay
  template's `key`, which the hints and the capture's help (`help_lines`) read. The Keys
  menu is a modal (`keys.html`, `update_keys_menu`: a dimmed root over the window, its list
  scrolling, grouped by where the keys act; Esc closes it, the modal's keys wait while it is
  open). It sets them like a game's options: click a slot, and
  the next input is bound (a modifier alone on its release; the left button stays a click,
  so Cancel and Unbind work); an input bound elsewhere moves, the overlay's last toggle
  can't be removed (a file without one gets the default back). Modifiers are tracked from the
  key messages (`ButtonInput` is emptied while open). A key that types text goes to a
  focused text field (the editor, `InputFocus` on an `EditableText`) unless Ctrl, Alt or
  Super is held. The wheel over the open overlay scrolls it, bound or not. Gamepads are
  intercepted in `PreUpdate` (`intercept_gamepad`, in `InputSystems` before
  `gamepad_event_processing_system`: bevy_gilrs and the agent's virtual pad write raw events
  there, after `First`), the value zeroed on `RawGamepadEvent` and bevy_gilrs' separate
  `RawGamepadButtonChangedEvent`; the recorder records no gamepads. Hints, the notice and
  the quick capture's line name the current bindings. Checked live in a window
  (`--quick-capture-key Wheel:Down,Mouse:Back --overlay-key F4,Gamepad:Select`): each drove
  its action.
- **The overlay's input is not the game's.** Its bound inputs (F4 and F5 by default) are
  rewritten in `First` (`MessageMutator`, the typed message and its `WindowEvent` copy;
  gamepads in `PreUpdate`, above) — keys into `KeyCode::Unidentified`, mouse buttons into
  `MouseButton::Other(u16::MAX)`, wheel events zeroed — their releases too. While open: mouse buttons off the overlay become
  `MouseButton::Other(u16::MAX)` (picking skips it), motion is zeroed, the wheel off the overlay zeroed, and
  `ButtonInput<KeyCode/MouseButton>`, `Touches` and every `Gamepad`'s buttons and axes are
  emptied *inside* `InputSystems`, after bevy's own input systems (`isolate_input`,
  `isolate_pads`): a game reader ordered only `.after(InputSystems)` — bevy_enhanced_input's
  sets are — could run before an isolation placed there too, and Escape under the overlay
  opened prototype_19's pause menu (text input reads messages, so the editor types).
  **Input isolation** of the rest (review_0003 C02): `ButtonInput<Key>` is emptied later in
  `PreUpdate` (`isolate_late_input`, after `HtmlSignalSystems`, `InputFocusSystems::Dispatch` and
  `PickingSystems::Last`): Bevy's text input reads modifiers from `ButtonInput<Key>` in its
  focus-dispatch observers, so it has to be whole until then. Being emptied every frame, it
  would forget a held key; the overlay keeps its own copy from the keyboard messages
  (`OverlayKeys`, `mirror_keys` after `InputSystems`), puts it back into `ButtonInput<Key>`
  each frame while open, and reads modifiers only from it (Ctrl+wheel, Shift+click,
  Ctrl+Enter, Ctrl+0). Tests hold a modifier with `game/keyboard`, not by writing the
  resource. **Game modals and the cursor** while open: the game's `HtmlModal` roots lose the
  marker (`demote_game_modals`, `PostUpdate` before bevy_markup's focus repair; closing puts
  it back), since a visible modal confines bevy_markup's focus and its repair took the focus
  off the note box every frame; and the primary window's `CursorOptions` are unlocked and
  shown (`free_cursor`, `Last`, after a game that re-locks it each frame), the ones from
  opening restored on close. **`RemSize`** (review_0003 C01): bevy_markup sets the global `RemSize` to each UI's
  root `font-size` when it builds it, so the overlay's builds resized every `Val::Rem` in the
  game; `restore_rem_size` (after `HtmlUiSystems::Build`) undoes a change this frame to
  exactly the overlay's root size (`ROOT_FONT_PX` × UI × text size). **Notes are written in the editor** (`overlay/dialogs.rs`,
  `editor.html`; Write a note… on a run or a capture): one dialog
  over the window (`GlobalZIndex` MAX-4, the rename box MAX-3 over it, the capture modal
  MAX-6 under), a `<textarea>` beside the rendered preview (stacked when the viewport is
  under 760 px × scale), both scrolling with scrollbars (`scroll.rs` scrolls an
  `EditableText` by `TextEdit::ScrollBy`, from the wheel too — Bevy's text input has no
  wheel scrolling). The template re-renders as the preview changes; bevy_markup keeps a
  field's typed text while its initial value is unchanged, so `initial` (the draft it
  opened with) stays fixed. Enter is a newline, Ctrl/Cmd+Enter adds (`dialog_keys` reads
  `OverlayKeys` and the focused field); Esc closes the
  topmost dialog (rename, then link mode, then the editor) and the editor keeps its draft
  per subject (`Dialogs::drafts`, keyed by what the note is about). Link… inserts entity
  links at the cursor (`TextEdit::Insert`): on a capture the editor steps aside for link mode, whose clicks pick into a list of their own (outlined
  orange) until Insert. Naming a run, or captioning a capture, is the rename box
  (`rename.html`; its `noun` says which — a capture's button is Caption…/Edit caption…,
  stored as the sidecar's `name`, the file name untouched so paths in notes stay valid; the
  capture's time shows beside it, from the sidecar's `utc_ms`, else the file name): Enter
  in the field or Save saves (bevy_markup submits only from a submit button), and it is
  built fresh each time, so the field shows the current name. A field's cursor is drawn in
  the stylesheet's `caret-color` (bevy_markup gives every field the `TextCursorStyle`
  Bevy's renderer needs to draw one). A dialog's field takes the focus once it exists
  (`focus_fields`): otherwise bevy_markup focused the first focusable element of whichever
  template loaded first. Opening releases every held key, button, finger and pad input with
  real messages, and only releases are recorded while open (`OverlayHasInput`), so a replay
  agrees on what is held after it closes (see the recording section). The agent pointer's clicks go to picking directly
  (`PointerInput`), not through these rewrites.
- **The overlay is not in captures or `game/ui`.** Every node under an overlay root carries
  `HarnessUi` (`mark_overlay_nodes`), which `collect_rows` filters. While the overlay feature
  is installed, `DeferPlainCaptures` makes a plain capture wait one frame, and the overlay
  hides while `CaptureInFlight` exists (before visibility propagation), so the frame captured
  is one where it is hidden — checked live: a capture with the overlay open is byte-identical
  to one without.
- **The agent's panel is loaded, not parsed in place.** `game/panel` writes the markup into
  the `EmbeddedAssetRegistry` as `embedded://bevy_mcp_harness/panel/<seq>.html` (`.md` for
  Markdown) and loads it through bevy_markup's loader — bevy_markup has no way to build a
  template from a string. So includes resolve, under the loader's rules, **inside the
  embedded source**: a partial at `embedded://bevy_mcp_harness/panel/x.html` includes; the
  game's own files (the default source) can't be reached by path (`/fonts/README.md`,
  `../../../fonts/README.md` both fail to load); `check_panel_sources` refuses any other
  `scheme://` in a template tag, `src`/`href` or `url(…)`. Signals from the panel are
  renamed `harness:panel:<name>` in `PreUpdate` after picking (`filter_signals`), and other
  non-`harness:` signals from overlay nodes `harness:blocked:<name>`; the overlay acts only
  on `harness:` signals from its own nodes. In Markdown a button must sit in a `<div>`: alone
  on a line it is inline HTML in a paragraph, and bevy_markup builds a paragraph as text —
  the button is gone without an error.
- **The Runs view** (`src/overlay/runs.rs`, the overlay's Runs button; `src/run/list.rs`,
  `src/run/pack.rs`): the run folders beside this one, newest first, read from their
  `run.json` whenever the view opens or refreshes (no index: the folders are the record),
  on `AsyncComputeTaskPool` with each folder's size (`list::with_sizes`, `folder_bytes`
  ≤ 100 000 entries; shown per run, in the detail and in the header's total: nothing prunes
  run folders, so a person sees what they take — review_0003 C07), `finish_listing`
  reselecting the run that was selected; a run without a `summary` (this one, a crash) is
  summarized from its files. Why Replay can't run (`replay_blocker`, which reads the
  recording's `session.json`) is worked out when a run is selected and when the build hash
  arrives, into `RunsView::replay` — it was read every frame (C06); Replay and Pack carry
  `.off` when they can't act. The running run's frame count is this frame. The selected
  run's notes (≤ 200) and captures (≤ 60) are read then; each capture is decoded and scaled
  on `AsyncComputeTaskPool` at the drawn width × `overlay_scale` and written into the
  embedded source **beside the template** (`bevy_mcp_harness/overlay/runs/<gen>/<n>.png`,
  named in the template as `runs/<gen>/<n>.png`: bevy_markup skips an `<img src>` with
  `://` and draws `<img>` as an `InlineImage` in text), a new generation per selection (the
  asset server caches by path), the previous one removed. **Pack** is a `tar` through
  `zstd` 19 with at most two workers (a worker is ~120 MB; level-19 jobs are big enough that
  more only help past ~100 MB) on a `run-pack` thread, to `<run>.tar.zst.tmp` then renamed;
  never the run still being written. **Replay** needs a recording whose `session.json`
  `build` equals this executable's (`build_id`, hashed once off the main thread); it
  spawns `current_exe` with the same args minus `--record`/`--replay <dir>`, plus
  `--replay <run>/recording` (`relaunch_args`) and `BEVY_MCP_HARNESS_RELAUNCHED=1`, then
  writes `AppExit::Success`. Only with that variable does `serve_mcp` retry an `AddrInUse`
  bind (100 ms, up to 10 s): otherwise a stale process holding the port is an error at once.
  A host whose config doesn't read the flags (`from_env`) won't replay. Text from run
  folders reaches the template through `{{ }}`, which escapes it. The list and the detail
  scroll (`src/overlay/scroll.rs`): `is="harness-scroll"` adds `ScrollArea` (the harness
  adds `ScrollAreaPlugin` if the game lacks it), `is="harness-scrollbar"
  data-target="<id>"` is a track whose `.scroll-thumb` position the template takes from
  `scroll["<id>"]`, measured each frame into `Scrollbars`; dragging the thumb and pressing
  the track scroll. bevy_markup has no scrollbars of its own (its demo's are app code), and
  its element names are global — hence the `harness-` prefix. A scrolling area beside its
  track needs `min-width: 0`: a flex item is at least as wide as its content, and a long run
  card widened the list over its own track, which then sat under the detail. A thumbnail
  opens its capture in a **modal** over the whole window (`src/overlay/runs/modal.rs`):
  decoded with its sidecar at the window's physical width into `Assets<Image>`, drawn as an
  `ImageNode` under the bar (`capture.html`) and beside the side panel
  (`capture_note.html`; under the image when the viewport is portrait or narrower than
  twice the panel, `lay_out_modal` — at 640 px and scale 2 the panel alone was wider than
  the window), at the largest size that keeps its aspect (`fit`) in the room its area
  measured at the last layout — an estimated chrome height left it small. The side panel
  lists the capture's notes, rendered, each under a line naming what it is about (`on_html`:
  the entities as `entity:` links, which pick them like a note's own links), in a scroll pane of at least 96 px × scale (under
  the image the panel's other lines left the list no height — the note on a capture that
  seemed missing in the modal). A click on the image **picks** from
  the sidecar (`candidates`): UI rows with text or a name, then entity boxes, each
  smallest first, boxes over 90 % of the capture left out; again at the same spot (≤ 4
  capture px) takes the next, Shift+click adds or removes. **With an ids view** of the same
  Capture (the opened capture if it is one, else the `ids` capture among the rest of its
  Capture: back to its plain view, then forward to the next plain one, `ids_for` — every view
  shows the same paused frame, so depth, normals, wireframe and physics pick and outline
  exactly too; until 2026-12-24 it looked only forward, and every view after `ids` fell back
  to boxes) the pixel under the click comes first (`picks_at`): what is drawn
  there, then the boxes behind it; nothing where nothing is drawn; the boxes alone on an
  unidentified pixel. Picks are outlined yellow and
  entities other notes on the capture are about blue — children of the image placed in
  percent, so nothing is measured; with an ids view, what has pixels is outlined along its
  shape instead (`ids::outlines`, an RGBA image over the capture, scanning only the marked
  rows' box) and a single pick says how many pixels of it are in view. Every outline, shape
  or box, is its colour (3 logical px for a pick, × the overlay scale) between two dark
  `ids::OUTLINE_HALO` bands (2 px each): a plain line blended into the normals and wireframe
  views; a clicked entity link in a note picks its entity (Clear picks drops it). The panel's
  "n of m things here" line is always there: when it appeared after the first pick, the
  image shrank and the second click missed. Write a note… opens the editor on the picks;
  its Add is `game/note` with `capture`, `picked` and `at`. **A Capture's views are one**
  (`capture_groups`: a `<ms>-human-<view>` file joins the one before it unless it is a
  `plain` view; anything else is its own; `leads`): one thumbnail ("n views"), the bar's
  "1 of n" counts Captures, `<`/`>` (and A / D) go by Capture — to its file of the view
  shown, else its first — the image shown staying until `poll_modal` replaces it with the
  next one decoded (taken down at once, each step flashed an empty modal); `update_contexts`
  likewise leaves the bar's and the side panel's contexts alone while nothing is loaded, so
  they change with the image (in between, the panel lost its outliner and values and the
  layout jumped on every step; the bar shows no "loading…"), and the views are tabs
  (`view-<name>`, `RunsAction::View`, `switch_view`: the same frame, so picks, link mode,
  zoom and pan stay — review_0003 U1, F02). A click beside the image, Close or Esc closes
  it. A capture's name (from its sidecar) is its label, on the thumbnail and in the bar;
  without one it is its time of day and what it is (`18:13:20 · ids`), not its stem's Unix
  milliseconds. **The hierarchy** (review_0003 C03, F01): every capture's sidecar has
  `hierarchy` (`components::capture_hierarchy`: each listed entity's root and everything under
  it, breadth first, ≤ `MAX_HIERARCHY` 4096 entities, ≤ 256 children listed per entity,
  `{parent?, children, more?, name?, kind?, components?}` — `kind` from the components held:
  camera, light, mesh, sprite, text, ui; `components` their short type names, Bevy's too,
  ≤ 64 of ≤ 96 chars, what the search finds an entity by). `runs/hierarchy.rs` `Tree` reads it, or an older sidecar's
  `components` ancestors (depth-capped: a sidecar is untrusted). Unnamed entities are labelled
  after their nearest named ancestor (`goblin_1 › mesh 8v0`) or by index and generation
  (`entity 12v3`, `hierarchy::entity_text`), never their 64 bits. A pick stays what is drawn
  (the mesh): its owner is one click away in the **outliner** (side panel, "Hierarchy"): every
  tree of the capture (`Tree::roots`: entities without a known parent, named first by name),
  shown with nothing picked too, the way to the last pick opened, other rows with children folded
  (`fold-<id>`, +/−; `Enlarged::open`/`closed`, kept across view tabs), ≤ 200 rows; a row
  click is `RunsAction::OutlinePick` (`pick_entity`: rows without a box pick too —
  `record::sidecar_row` falls back to the `hierarchy` table, `table: "hierarchy"`, so notes
  can be about a model's root; what shows open is added to `open` first, so moving the pick
  never folds the rows under the pointer), ↑ ↓ walk a cursor over the rows (`Enlarged::cursor`,
  `RunsAction::OutlineStep`, `step_outliner`: from the cursor, else the last pick, else the
  first or last row; it picks nothing, its row is `cursor` and outlined in the hover colour),
  Enter picks it alone and Shift+Enter adds or removes it (`Bound::Select`/`ToggleSelect`,
  `RunsAction::OutlineSelect`, `select_cursor`; searching, a cursor off the matches gives
  way to the best match; the search field lets go; never while another text field — the
  note editor — has the focus); a pick from the outliner moves the cursor there, one in the
  capture, Clear picks and a right click clear it; a right click on the capture or beside it clears the picks (or links)
  unless the pointer moved over `CLICK_SLOP` 4 px since the press (`Enlarged::moved`, summed by
  `drag_capture`: that was a pan; `right_click_capture`); the outliner is its own
  `harness-scroll` pane (`#capture-outline`, `max-height: 30%` of the side panel) above the
  notes', and `reveal_selection` triggers Bevy's `ScrollIntoView` on a new selection's row
  once it is laid out. **The search** (`runs/search.rs`): `#outline-filter` above the
  outliner (its text is the field's own: no `value`, so re-renders keep it, and it stays as
  the modal steps through Captures). `SearchIndex::build`, on the decode task, gives each
  tree entity short fields (label, name, kind, `12v3` and its bits, component type names,
  `component.field=value` per recorded value — `f32`s printed short —, a UI node's text;
  ≤ 128 value fields, ≤ 160 chars each: a sidecar is untrusted). `search` matches with
  `nucleo-matcher` (fzf syntax, case ignored), each word against one field at a time (so no
  word spans two fields); every word must match, a `!word` matching any field drops the
  entity; scores under half the best are dropped. `read_filter` searches on a change or a new
  capture (`Enlarged::searched`), `Tree::rows(.., matches)` then shows the matches and the
  way to each (`context` rows), opened, siblings best first by their subtree's best score
  (fuzzy scores are too close for a cutoff to separate `gob2`'s goblin_2 from goblin_1's
  `goblin.speed=1.2`; the order does). `note_filter_focus` records at the frame's end
  whether the field had the focus, for the next frame's keys (Bevy may already have
  dropped it on Esc): then ← → and the letters (A / D, C, R) are the field's, ↑ ↓ walk the matches only, Enter picks the
  cursor or the best match (`OutlineSelect`) and leaves the field, Esc leaves the field (`OutlineBlur`), and so does a press on the
  capture. `fold_entity` reads whether a row shows open from the rows themselves.
  `data-on-enter`/`leave` set
  `Enlarged::hovered`, outlined cyan
  (`Mark::Hovered`). The rest of each pick's tree is `Mark::Tree`: 1 px thinner, the pick's
  hue desaturated (`[196, 182, 128]`), drawn in a first `ids::outlines` pass that the picks'
  pass is composited over; entity ids reach the template as strings (64-bit ids don't fit
  the template engine's numbers). Outline images are drawn at the image's **on-screen size**
  (its `ComputedNode`, ≤ `MAX_OUTLINE_PIXELS` 4096 × 2304, scaled down past it; `Marks`
  carries the size so a zoom redraws): a zoomed outline keeps its width (C04). **Sharpening**
  (`sharpen`, C05/F03): shown wider than its decoded width, the capture is decoded again at
  its own size (≤ 8192 a side) on a task and replaces it; shown at ≥ 2 screen pixels per
  pixel its `Image::sampler` is nearest. A sidecar's `debug_view` is read by the thumbnail task (`SidecarMeta`), not
  again per modal open (sidecars are up to 16 MiB). The hint is one short line of gestures. The detail is headed by the
  run's name, then sections under rules: the summary, the notes **on the run** (rendered,
  with time, frame and author — a capture's notes are in its modal, and the thumbnail
  carries their count), the captures. Rename… opens the rename box (an empty Save is
  refused; Remove the name deletes it). A finished run's note count is recounted from its file
  (`summary::count_notes`), and an archive older than its `run.json` or notes is
  `pack_stale` ("packed (out of date)"). The detail's template is filled after the
  scrollbars are measured (`ScrollbarsMeasured`): in either order it was a frame behind.
  **Zoom**: Ctrl+wheel over the capture zooms at the pointer (`zoom_at`, ×1.25 a notch, up to
  8×; the capture's point under the pointer stays as far as the image can move — it never
  shows past its edges, `clamp_pan`); zoomed, the wheel pans (Shift+wheel across) and so does
  a right/middle drag; Ctrl+0 fits. No zoom buttons (they were annoying to hit): the bar
  shows the zoom (`244 %`) while zoomed. The top bar holds only the title and Close; under
  the capture, `capture_nav.html` (a second `ModalBar`, the same context) has
  `<` (previous Capture), the view tabs centred, and `>` (next). Tab / Shift+Tab step through
  the views round (`RunsAction::ViewStep`, `step_view`; not while the filter is focused). Keys
  for the left hand (the right on the mouse), none while typing or with Ctrl: A / D the
  previous / next Capture (were ← →), C the caption box, R depth raw, `/` the search field
  (`OutlineFocus`, `focus_filter`; matched by the logical key, so any layout). Every pick is
  marked in the outliner (`Tree::rows`'s `picked`, each opened the way to; `selected` is the
  active one, or the cursor, which ↑ ↓ walk from), and Shift+click on a row adds or removes one (`pick_entity`'s
  `add`, read from `OverlayKeys`). N, in every mode (`note_key`, `RunsAction::WriteNote`): a
  note on the capture in the modal, else on the run selected in the Runs view, else on the
  run being played (`Subject::Live`, `game/note` without `run`); not while a text field has
  the focus, a dialog is open, Keys waits for an input, or Ctrl / Alt / Super is held.
  Every overlay button has a `data-hint` (what it does, its key; rebindable keys from the
  context): `hints.rs` shows it after a 0.45 s rest (real time) by the pointer
  (`hints::place`: below-right of it, left of it at the right edge, above it at the foot,
  clamped into the window), `hint.html`, an `OverlayRoot` (hidden in captures). It stays
  where it opened and takes the pointer: it stays while the pointer hasn't moved since it
  opened or is on it, and goes `HINT_LINGER_SECS` (2 s) after it is neither
  (`hint_expired`), or at once on a press off it — read from the raw `MouseButtonInput` /
  `TouchInput` messages, since a press on empty space hits nothing and picking reports
  none; another button's rest replaces it, and one that went by itself shows
  again only once the pointer has left its button (`Hovered::dismissed`). It is laid out
  at the window's corner and moved by its `UiTransform` (`place_hints`, before layout, at
  last frame's size; off screen until it has one: `hide_for_capture` owns every overlay
  root's `Visibility`), so its size never depends on where it is; its text wraps at a `max-width` the template is given
  (`text_width`: 322 px × scale, or what a narrow window leaves). A width the panel only
  clamped (CSS `max-width` on the root) left the text measured one line long: over the
  panel's edge and off the screen. Not
  bevy_markup's `data-tooltip`: `HtmlTooltips` is one global resource, the game's.
  Copy on click (`copy.rs`): a primary click (`PointerClick` messages) on an overlay text
  block copies its text, unless something from the hit up does something else with it (a
  click binding other than enter/leave, a `<button>`, link, field). The nearest element
  with `data-copy` copies that text instead (a capture's component printout: its title and
  Markdown); a hint copies its whole text. Zero-width spaces (`runs::breakable`) are
  removed. Copies go to Bevy's `Clipboard` (`bevy_clipboard` with `system_clipboard` +
  `wayland`, a dependency of the `overlay` feature; created on the first copy if the game
  has none) or, under `cfg(test)`, to `CopyTarget::memory`: the tests never touch the
  desktop's clipboard. Feedback: the block's `TextColor`s mix toward green for
  `FLASH_SECS` (`flash_copied`, after the build, re-reading a color a restyle wrote) and one
  `CopyNotice` ("Copied to clipboard", or the error) sits above it for `NOTICE_SECS`; a
  click while it is up moves and re-arms it (never a second notice). A press anywhere off
  the copied element (raw mouse/touch input, as for hints) dismisses it at once. The notice
  blocks the pointer (no `pointer-events: none`): a press on it only dismisses it, the
  click reaches nothing it hides, and hovering it shows no tooltip from behind it.
  Clicks in the overlay's text fields (`text_clicks.rs`): bevy_picking counts every press on
  an entity within 500 ms as the next of a multi-click wherever it lands, and Bevy's text
  input selects a word on the second, all on the third; `recount_presses` (PreUpdate, after
  picking, before `apply_text_edits`) counts the overlay fields' presses again, each within
  4 logical px of the last as well, and replaces the press edit Bevy queued when the counts
  differ. Test apps put their run in a folder of their own (`test_run_dir().join("run")`):
  the Runs view lists the run folder's parent, and a shared one listed every run all tests
  ever left in the temp directory (2,500: 0.5 s a debug frame).
  Profiling (`hotpath`, `hotpath-alloc` features, as bevy_markup has them: every scheduled
  harness system carries `cfg_attr(feature = "hotpath", hotpath::measure)`, each example's
  `main` `hotpath::main`, and the features turn on bevy_markup's own measurements;
  without them hotpath isn't a dependency). `profile_the_overlay` (ignored, release) times
  each overlay state over 120 runs and counts the frames the Runs view changed in. Its
  first run (2026-12-24) found the overlay's templates rebuilt on idle frames: a template
  value is built when its resource changes, and `as_mut`/`resource_mut` through change
  detection marks a change even when nothing is written — `RunsView` by six polls
  (`poll_runs`, `finish_listing`, `poll_modal`, `sharpen`, `reveal_selection`,
  `read_filter`, `note_filter_focus`), `Overlay` by `run_actions` and `advance_capture`,
  `BindState` by `intercept`'s `begin_frame`, and the controls' frame number by
  `FrameCount`. Each now reads first and writes only on a change (or bypasses change
  detection for bookkeeping no template reads); the controls' number refreshes 4 times a
  second, the Runs view's live run once (Runs view frame 2.8 → 0.6 ms release, the
  controls 0.7 → 0.3 ms). A per-frame poll of a resource a template reads: read through
  `Res`/`as_ref`, or `bypass_change_detection` and `set_changed` on what arrived;
  `--features bevy/track_location` + `changed_by()` names the writer. Faster frames
  exposed a test that waited frames for a decode (`an_ids_view_makes_picking_pixel_exact`:
  a press on a capture still loading picks nothing): wait for `bar.loading == false`.
  Linking (the editor's Link…, Ctrl+R — "reference", the left hand's while the right picks;
  Ctrl+R again inserts) picks exactly as picking does, into `Enlarged::links`: a click
  replaces, Shift+click adds or removes, on the capture and in the outliner, which marks the
  links; the modal's picking keys (`/`, ↑ ↓, Enter, Tab, Ctrl+0) work while linking
  (`picking` in `escape_closes_the_modal`; the rest waits for the editor), and Esc in the
  search leaves the search, not link mode (`dialog_keys` reads `RunsView::searching`, the
  frame-end record: Bevy's field may drop the focus on that Esc first). Insert writes a
  link per pick, in order. The side panel's foot
  has Caption… on the left — far from Close, which it sat next to — and `?` on the right
  (`button.square`: 1.2em wide, centred; also `<` `>`; `RunsAction::Help`, `Enlarged::help`): the gesture help
  (`help_lines`) as a popup under the top bar (`.help-pop`, absolute; the bar's root is
  `<html class="capture-bar">`, `z-index: 2`, so it draws over the capture area); Esc closes
  the help before the modal. The side panel keeps only the no-sidecar hint. A depth view is
  shown contrast-stretched (`ids::depth_contrast`, in `open_for_display` like the ids false
  colour; thumbnails too): reverse-Z puts most of a scene in a few dark greys, so each grey
  level goes through one increasing table — 0 (nothing drawn) stays black, the levels present
  spread over 48..255 by histogram equalization (80 %) blended with a linear stretch (20 %);
  nearer stays brighter, equal stays equal, non-grey pixels (the game's UI) are untouched, the
  file is never changed. `is_depth_capture`: the file name (`-depth`) or the sidecar's
  `debug_view` (searched, not parsed, ≤ 64 MiB). R or the nav's "raw depth"
  (`RunsAction::RawDepth`, `RunsView::raw_depth`) re-decodes it as captured. A bound mouse button pressed over the open overlay is the overlay's,
  never a binding (`BindState::button`'s `over_open`; the wheel already was), so a binding
  on Right or Middle can't take the modal's drag (C08). The image is absolutely positioned in `CaptureArea`
  (`size_image`: centered + pan): a flex item larger than its container isn't centered on the
  cross axis in taffy, which put a zoomed capture's top at the room's top. Ctrl is read from
  `OverlayKeys` (see "Input isolation" below).
  A pick in the modal lists **what the capture kept for it** (`value_groups`, under "Values
  in this capture"): its own components, then each ancestor's that has any ("barrel — from
  goblin"), pretty-printed as Markdown and rendered like a note
  (`markdown::values_markdown` → `note_html`): each component's name in bold, a plain value
  beside it, a struct's fields as a nested list; values in code spans, numbers at three
  decimals (scientific far from 1), up to four numbers as a tuple (`(1, 2.5, 0)`: vectors,
  quaternions, colours), short lists of plain values on one line; cut at 6 levels, 32 items,
  240 characters a string (the sidecar keeps the value whole). Names are escaped and values
  are code, so a run folder's text can't make markup. A pick with none says how to mark
  components `Salient`.
- **The overlay fits the window** (`place_panels`, `PostUpdate` before `UiSystems::Layout`,
  every frame from the UI camera's logical viewport; the layout is the pure
  `panel_layout`). The controls column is at most the window less its margins, in both
  axes, and scrolls (`ScrollArea`; its children `flex-shrink: 0`). The Runs view sits left
  of the controls when 480 px × scale fit there (up to 720), otherwise over them at full
  width — a fixed-width view half-covered the controls under ~1150 px; below 580 px × scale
  it is `narrow`: the list above the run (2 : 3 of the height) and no folder path in the
  header. Text from run folders goes through `runs::breakable` (U+200B after `/`, `_`, `-`,
  `.` … and every 16 characters): bevy_text breaks only where Unicode allows, a path is one
  word, and bevy_markup has no `word-break`. A `.bar` wraps and its `.state` shrinks to its
  longest word — `min-width: 0` there shrank it to nothing. `the_overlay_fits_every_window`
  checks 640 × 480 to 3840 × 2160, portrait and scales 1–3 (every panel and the modal in
  the window, nothing wider than its panel, the Runs view beside or over the controls);
  the render-less app measures text so that a squeezed bar or an unwrapped modal bar didn't
  fail it — those two were checked live (the demos take `--size <w>x<h>`).
- **The overlay's look**: its own stylesheet (`src/overlay/overlay.css`, embedded) and the
  bundled Iosevka registered in `FontFamilies` as `bevy-mcp-harness-mono` — the game's
  `DefaultStylesheet` and fonts are untouched. The agent's panel gets the same stylesheet.
  **`overlay_scale`** multiplies every `px` length of that stylesheet (`scale_css`, on the
  embedded text, re-registered under the same embedded path) and the sizes the overlay sets
  in Rust (panel width and offsets, the notice): text is laid out at
  the larger size, so it stays sharp — `UiScale` would resize the game's UI too, a
  `UiTransform` scale would stretch rendered glyphs. Lengths an agent writes inline in its
  panel are not scaled; its text inherits the scaled font size.
  The **Display section** (`overlay/display.rs`, the controls' Display button) changes it
  while the game runs: UI size (`OverlayScale`, 50–400 % by 10 %) and Text size
  (`OverlayTextScale`, 50–300 %, × the UI size, only `font-size` declarations —
  `scale_css`'s `text` — and the notice). A change rewrites the stylesheet into the embedded
  registry and `AssetServer::reload`s it, so bevy_markup restyles every overlay template in
  place; `place_panels` re-reads the scale each frame (the controls column and the Runs
  view's insets). Dialogs and the capture modal size at spawn — they cover the window, so the
  controls can't change it under them. Kept in the settings file's `[display]`
  (`OverlayBindings::file`; none in tests: they set that file to `None`); Reset goes back to
  the config's UI size and 100 % text and removes the table.

## The in-process playtest agent (feature `agent`; ADR 0025)

`--playtest <file.toml>` (`McpHarnessConfig::playtest`) starts `agent::start` in the
plugin's `build`. It loads the definition (`agent/definition.rs`: serde with
`deny_unknown_fields`; FNV-1a 64 of the file's bytes is its identity; a definition that
fails to load ends the game with exit code 2) and runs `agent/runner.rs` on a
`playtest-agent` thread with its own tokio runtime:
1. `ToolsFactory::connect_in_process`, then an rmcp client (`AGENT_CLIENT`) on the pipe.
2. `identify` (its answer's `session` keys the usage), `enable_tools` for
   `tools.enable_groups`, then `tools/list`. `tools.allow` filters the list, `identify` is
   left out, and `submit_report` is added. The runner answers `submit_report` itself,
   checked with `mcp::argument_problems`.
3. Turns through `agent/model.rs`'s `Model` trait, within `budget`.
4. `agent/report.json`, `agent/agent.json`, `agent/transcript.jsonl`, `AgentUsage` and
   `RunSections("playtest")`.
5. `exit_game {code}`: 0 pass, 1 fail, 2 blocked, unless `end.exit_game = false`.

Every way a playtest ends is a report: a run without `submit_report` is `blocked`, with the
stop reason. Each transcript line holds what the conversation gained since the last answer
(the previous turn's tool results), then this turn's answer, so the whole conversation
replays from it without writing it N times. Only `provider = "scripted"` is built:
`ScriptedModel` plays `[[model.script]]` (calls and usage per turn) whatever the tools
answer. The rig-backed providers are refused by name until they're built (see ADR 0025's
prior art).

Test: `tests/agent.rs` builds `menu_ui` with `agent` and plays
`tests/playtests/menu_settings.toml` with `--no-render --no-listener --run-dir`. It checks
the exit code, the report, `agent.json`'s turns, calls and usage, the transcript (both
results of a two-call turn), `run.json`'s `usage`/`playtest`/`kind`, and `calls.jsonl`'s
tools, seqs and answers. The examples' `main` returns `AppExit`, so a verdict is the
process's exit code.

## Known limitations

- The playtest overlay (feature `overlay`) is a first version. Its signal filter runs after
  bevy_markup's `HtmlSignalSystems` (`PreUpdate`), so every pointer signal — click, press,
  release, submit, enter, leave — is renamed before a game's `Update` reader; an activation
  is emitted where the game calls `HtmlFocus::activate`, so one the game itself triggers (its
  own bindings, e.g. a gamepad's, which the overlay doesn't empty) on a focused panel element
  can be read before the rename. By default it takes F4 (bevy_dev_tools has F1–F3) and F5 (many games'
  quicksave), which a game that binds them no longer sees — rebind them (`overlay_bindings`,
  the Keys… menu) when a game needs them.
- **The Tools menu** (`overlay/tools.rs`, `tools.html`) is an MCP client of the game's own
  listener (rmcp's streamable-HTTP client on reqwest, no TLS: loopback; a thread
  `overlay-tools` with a current-thread runtime, `Request`/`Answer` channels, one call at a
  time), given its port and token by `ToolsEndpoint` (inserted when the listener starts;
  without one the menu says the listener is off). It identifies as model `person`, harness
  `bevy_mcp_harness overlay`, and lists what the server serves: `tools/list` first (listed
  at the start), the groups `enable_tools {}` describes, `tools/list` after `enable_tools
  all`, the host's `extra_tools` as the game's own, `disabled_tools` named as hidden, and
  the server's instructions. The arguments field's id carries a selection counter, so each
  selection spawns a fresh field with that tool's skeleton (its required arguments). While
  the overlay is open it empties the game's input state, a tool's mocks included. In a window the overlay vanishes for the frames a capture takes.
  A window the compositor hides (another desktop, minimized, covered) is throttled to about
  one frame a second (seen under XWayland), so an agent driving a hidden window waits. Whether an
  `<img src>` in the panel can show a game asset (the default source) is untested.
  Picking in a capture's modal is pixel-exact only with an ids view of the same Capture
  (3D meshes; a 2D game, or a capture taken without `render_debug`, picks by the sidecar's
  boxes, the smallest under the click — a guess at what is in front), and an entity without
  a `Name` — most children, like a gate's bars — is listed as `entity <id>`.
- The `ids` view swaps materials: vertex shaders that move vertices (a material's own
  `vertex_shader`) are drawn unmoved; sprites, `Mesh2d`, particles and custom render passes
  are not swapped and show as unidentified; other material types than the standard one are
  drawn opaque (their cut-outs are lost). It matches the plain capture exactly only while
  the game is paused; in a window the flat colours show for the frames it takes; the game
  sees its material components removed and re-added.
- Replay reproduces input, frame times, pauses and speed, and the game's own methods; not
  anything outside the frame loop; a game with gameplay outside `FixedUpdate`-style determinism (an
  unseeded RNG — use `RecordSeed` — or wall-clock reads) diverges, and the digest says where.
- In a window, the agent and a person share one pointer (bevy_picking's `PointerId::Mouse`)
  and one left button: moving the real mouse over the window moves the agent's pointer.
  `click_node`/`click_entity` re-check the hover before pressing and refuse rather than
  misclick; a retry once the real mouse is still works.
- In render-less hosts, `game/screenshot` cannot work by definition — it returns a descriptive
  error; don't "fix" it to return an empty image.
- Without a snapshot hook, `game/state` is the default snapshot — states and reflected
  resources only; game state held in components (a player's health) needs the hook or
  `inspect`.
- The canonical example's UI is a single button (over a static scene of five named
  primitives, two lights and `main_camera`); the demo games cover menus, widgets, scrolling,
  2D, first- and third-person 3D. Text is exercised through the default font only. CJK /
  missing-glyph behavior of the `game/ui` text dump is inherited from bevy_text and untested
  here.
- Screenshots are verified on one real GPU (NVIDIA, Vulkan), on lavapipe (`tests/render.rs`,
  in CI) and on the render-less path; no other GPU vendor or backend has been tried.
- Log capture needs the host's one-line `LogPlugin` change; events logged before `LogPlugin`
  builds, and logs from other processes, are not captured.
- `annotate` draws a subset of SVG: no gradients, filters, masks, clip paths, patterns,
  images, `<use>`, stylesheets or custom markers (one built-in arrowhead), and no
  scale/skew/matrix transforms. Text is laid out by usvg (no wrapping — one line per
  `<text>`/`<tspan>`); `warnings` report text that runs past the image or past the filled
  shape drawn behind it (the last one under the text's center), never shapes. The richer
  HTML/CSS route (bevy_markup) is not built.
- `aim_at` assumes mouse-look: relative motion turns the camera. A game that aims with a
  gamepad stick or keys needs `step_frames` with a held input instead.
- `game/keyboard` / `game/type` follow a US layout; Shift is the only modifier applied
  (no AltGr, no Caps Lock, no dead keys).
- `game/find` / `game/inspect` see only reflected types: a component or resource
  without `#[derive(Reflect)]` + `#[reflect(Component/Resource)]` (and registration) is listed
  under `unreflected` / absent. `arena_2d` shows the two lines that fix it.
- Frame stepping drives `Time<Virtual>`; systems that read `Time<Real>` or wall-clock time,
  aren't paused by it.
  `FixedUpdate` follows virtual time, so it steps too.
- A `crop` hanging off the frame is served as its intersection with the frame — down to one
  pixel when it starts outside (with a `coordinate_scale` to match); only a zero-size crop is
  an error.

## Dependency notes

- `rmcp` 3.15 (at least: older versions cache tool schemas without a bound, RUSTSEC-2026-0461) (`server`, `macros`, `schemars`,
  `transport-streamable-http-server` features) runs its own tokio runtime on a dedicated
  `mcp-server` thread — spawned in `start_mcp_server`, two worker threads, never `async` into
  Bevy.
- `async-channel` carries requests from the MCP thread to the dispatch, and each reply back;
  `HarnessClient::call` waits at most `CALL_TIMEOUT` (30 s), so a frozen app surfaces as an
  error instead of a hung tool call. `getrandom` makes the MCP token. `reqwest` is only the
  `fuzzing` feature's loopback client (tests and fuzz targets).
- `bevy_markup` 0.10 from crates.io (features `overlay` → `text-input`; 0.10.0 is the first
  release with `HtmlSignalSystems`, which `filter_signals` orders after). It was a path
  dependency on `../bevy_markup` from 2026-12-18 to 2026-12-24, and cargo resolves optional
  path dependencies too, so every checkout without that sibling — CI's included — failed to
  resolve; don't go back to a path dependency for the committed manifest (a local
  `[patch.crates-io]` in `.cargo/config.toml` tries unreleased bevy_markup changes instead).
  CI doesn't build `overlay`: after a bevy_markup bump run `cargo clippy --lib --features
  overlay -- -D warnings` and `cargo test --lib --features overlay overlay`. bevy_markup has
  this crate only as a dev-dependency (no cycle).
- `tar` 0.4 and `zstd` 0.14 (`zstdmt`), feature `overlay` only: the Runs view's Pack. zstd
  builds the C library (`zstd-sys`); a build without `overlay` has neither.
- `resvg` 0.50 (`text`, `system-fonts`; no `raster-images`) — the same line as bevy_markup's
  `svg` feature, so one copy when both are in a tree. Only `src/annotate.rs` uses it.
- `image` 0.25 (`png` only) is the same line bevy_render pulls for screenshots — capture crops
  (`imageops::crop_imm`) and PNG encoding happen on the host side of the `ScreenshotCaptured`
  observer.
- Host-facing extension API: `HarnessClient`, `HarnessTool` (crate root). The host also
  needs `serde` + `schemars` derives for its args structs — that is the only reason they are
  public-facing.
