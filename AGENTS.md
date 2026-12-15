# AGENTS.md

Guidance for AI coding agents working in this repository. This file describes the **current state**
of the code only — history and rationale live in the git log and in the load-bearing doc comments
(`src/headless.rs`, `src/brp/`), and in [`docs/agents/adr/`](docs/agents/adr/) (design
decisions — the extraction from prototype_19, the generalization boundary, headless-rendering
ownership, the bundled guides, the extension ergonomics, the pre-flight precondition design,
and the token-efficiency tool set). When a change alters behavior described here, update this
file in the same change; do not append changelog entries. Release-facing changes go in
[`CHANGELOG.md`](CHANGELOG.md) in the same change.

## Rules

- **This crate is a debug/QA tool surface. Never enable it in player-facing builds** and never
  relax the localhost-only bind. BRP is unauthenticated by design — and `bevy_remote`'s HTTP
  server checks no `Content-Type`/`Origin`/`Host`, so a web page in the developer's browser
  can drive it with a blind `text/plain` POST (or read it via DNS rebinding); the MCP listener
  rejects foreign hosts (rmcp `allowed_hosts`). The README states this; keep it stated.
- **`src/*.rs` doc comments are load-bearing**: they record why (e.g. why `init_asset` calls are
  `contains_resource`-guarded, why real `MouseMotion` events are injected instead of resource
  writes). Keep them true when you change behavior; that is where the next agent looks first.
- **Rust edition 2024**: type positions use `Future`, not `std::future::Future` (prelude).
  Same for other prelude traits — no fully qualified paths where the prelude suffices.
- **Never stub, mock, or "scaffold" a fallback**: this crate's value is that every path actually
  works. If a feature can't be finished, say so instead of shipping a no-op.
- **Verify by running.** A compiling change is not a done change: run
  `examples/headless.rs` and exercise the changed surface over BRP/MCP (recipes under
  "Commands"). `cargo test --all-targets --features fuzzing` covers the pure functions,
  `no_render` scenes (`src/brp/tests.rs`, `src/brp/proptests.rs`) and the robustness suites
  under `tests/` (hostile input to every handler, the input-mock state machine, the MCP
  validators' properties, fuzz seeds, the real listeners over loopback HTTP — ADR 0012); it
  does not cover the GPU capture pipeline — the example is the live fixture for that.
- **Every network input is untrusted** (ADR 0012): BRP params and MCP arguments answer with a
  result or a JSON-RPC error, never a panic — a panic in a BRP handler kills the host app,
  and any web page can reach BRP. Caller mistakes are `invalid params` (-32602, the
  `brp::invalid_params` helper), not `internal error`. A BRP method reads its params through
  a typed struct and `brp::parse_params` (a wrongly typed field is an error naming the field,
  never silently ignored). **Never call `Entity::from_bits` on caller input** (it panics on
  invalid bits — one request crashed the app): an entity id field is a `brp::EntityParam`.
  A new method or tool gets hostile-input coverage for free from the suites (they enumerate
  the registry and `tools/list`); a new parser or validator gets a property in `tests/` and
  a branch in `fuzz::pure_target`.
- **MCP handlers never touch the Bevy `World`.** They run on a separate thread; all `World`
  access lives in BRP handler systems. A new tool that "just reads one component" still goes
  through BRP.

## What this is

`bevy_mcp_harness` — a reusable Bevy 0.20 (Rust, edition 2024) plugin that exposes a localhost
tool surface so LLM agents can inspect state, capture screenshots, and drive input for automated
QA playtesting. Ported from PROTOTYPE_19's `dev/tool_api` (ADR 0009) and generalized: the
prototype-specific gameplay methods (`game/input` action mocks, `game/select`, `game/trigger`,
`game/levels`, `game/select_level`) were dropped — they were bound to that project's crates.
Everything here compiles against plain bevy + rmcp.

Three layers, in one data flow:

1. **BRP** (`bevy_remote`): JSON-RPC 2.0 over HTTP, `127.0.0.1:15702` by default. Built-in
   methods are `world.*` (`world.query`, `world.get_components`, `world.spawn_entity`, …);
   custom methods are `game.*`. `RemoteMethods` is looked up per request, so methods can be
   attached any time.
2. **Custom BRP methods** (`src/brp/`): the game tools — `game/state`, `game/client_info`,
   `game/cameras`, `game/entities_on_screen`, `game/screenshot` + `game/screenshot/get`,
   `game/ui`, `game/gamepad`, `game/keyboard`, `game/mouse`, `game/plan_check` (pre-flight
   for an intended call sequence against declared preconditions). One module per surface
   (`info`, `screenshot` + `render_debug`, `ui`, `cursor`, `input`), all re-exported at
   `crate::brp`; `brp/mod.rs` keeps the shared helpers. Handlers are plain systems
   registered into `RemoteMethods` in `BevyMcpHarnessPlugin::build`.
3. **MCP server** (`src/mcp/`): rmcp Streamable HTTP (session-based: rmcp's default
   `LocalSessionManager`), on `127.0.0.1:15710/mcp`. Tools (`client_info`, `game_state`,
   `ui_tree`, `screenshot`, `cameras`, `entities_on_screen`, `keyboard_input`,
   `gamepad_input`, `mouse_input`, `input_sequence`, `click_node`, `wait_until`,
   `game_assert`, `plan_check`, `read_guide`, plus host `extra_tools`) proxy to BRP over
   loopback HTTP via [`BrpClient`] (one shared connection pool, 30 s per-call timeout).
   Each tool's description (what the agent reads in `tools/list`) is a const in
   `mcp/descriptions.rs`; change it with the tool.
   `read_guide` serves the agent guides bundled into the binary at compile time
   (`include_str!` of `docs/agents/skills/playtest.md`, `docs/agents/skills/bugreport.md`,
   `AGENTS.md`, `README.md`) — whole document, one `## ` section by number/title prefix, or an
   index. A pure-MCP agent can read the playbook from the server itself, zero setup.

`src/lib.rs` owns `BevyMcpHarnessPlugin` + `McpHarnessConfig` (`build` = the two listeners +
`install`, which adds everything else — split so the fuzz glue can install the methods
without binding ports); `src/headless.rs` owns the render-less/offscreen support machinery;
`src/fuzz.rs` (feature `fuzzing`, `#[doc(hidden)]`, not semver) is the test/fuzz glue:
`BrpHarness` (the real methods in-process), `spawn_server`, the fuzz entry points, wrappers
over internal validators. `examples/headless.rs` is the canonical host
composition and the smoke-test fixture.

## Extension points (host apps)

Both work after the plugin was added as a normal cargo dependency — no forking:

- **Custom BRP methods**: `register_game_method(app, "game/x", system)` — one line per method
  (warns when `RemoteMethods` is missing). `register_game_method_with_precondition` adds a
  declared [`PreconditionFn`] (`fn(&World, params) -> Result<(), String>`) surfaced by the
  `{prefix}/plan_check` pre-flight method + MCP `plan_check` tool, so an agent can verify an
  intended call sequence would pass before sending it (advisory — the method's own checks
  remain the source of truth). Handlers run in the main world with `&mut World` access. Must
  be called where `&mut App` lives (`main` after the plugin, or a later plugin). Gotcha:
  filter the method's queries on the game's own marker components — the harness's cursor
  overlay spawns `ComputedNode`/`UiGlobalTransform` UI nodes that otherwise pollute
  `.single()`.
- **Custom MCP tools**: `McpHarnessConfig::extra_tools: Vec<HarnessTool>`. `HarnessTool::new`
  generates the input schema from the args struct (schemars), deserializes/validates arguments
  before invoking, and hands the callback a `BrpClient`. Conventional shape: the callback
  proxies to the host's own custom BRP method. Returning `Ok(json)` serves pretty-printed text
  content; `Err(msg)` becomes a tool error. The host needs `serde`, `schemars`, `serde_json`
  (and `rmcp` only to name rmcp types) as direct dependencies.

## Commands

```sh
cargo build --examples                 # the lib + examples/headless.rs
cargo run -q --example headless        # render-less host: no wgpu, no window
cargo run -q --example headless -- --render   # + render plugins (real Vulkan, offscreen)
cargo test --all-targets --features fuzzing && cargo test --doc   # what CI runs
scripts/fuzz.sh <brp|pure> [seconds]   # cargo-fuzz (nightly + cargo-fuzz installed)
scripts/mutants.sh <mcp|brp|all> [cargo-mutants args]   # results: target/mutants.out/
```

Tests (`tests/*.rs` need `--features fuzzing`): `brp_robustness` (hostile params to every
`game/*` method in-process), `input_model` (proptest-state-machine model of keyboard/mouse/
gamepad: held sets, one-frame edges, reset counts), `mcp_properties` (MCP validators against
independent oracles), `arbtest` (arbitrary bytes through both fuzz targets), `fuzz_corpus`
(replays `testing/fuzz/libfuzzer/seeds/` — add every fuzz finding there), `network` (the real
listeners over loopback: malformed bodies, hostile tool arguments, broken sessions, foreign
`Host`; `mcp_tools_do_what_they_say` checks every tool's effect against the app — extend it
when a tool changes; it also pins the upstream BRP hole, so it fails when `bevy_remote`
closes it).
Fuzz targets (`testing/fuzz/libfuzzer/`, excluded from the package): `brp` (method calls +
frames + a reset that must release everything) and `pure` (validators, parsers, PNG
crop/downscale). CI: `ci.yml` (the tests above), `nightly.yml` (30 min per target, corpus
carried over, crashing inputs uploaded), `mutants.yml` (weekly, informational).

The example runs ~10 minutes (60 fps, exits at frame 36000), logs observation lines every 120
frames, and brings up both surfaces. Drive it from another terminal:

```sh
# BRP (plain JSON-RPC, POST any method):
curl -s http://127.0.0.1:15702 -X POST -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"game/ui","params":{}}'

# MCP (Streamable HTTP with sessions — capture the session id from the initialize
# response and send it as Mcp-Session-Id afterwards):
SID=$(curl -si http://127.0.0.1:15710/mcp -X POST -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26",
       "capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}' \
  | grep -i mcp-session-id | tr -d '\r' | awk '{print $2}')
# then notifications/initialized + tools/list / tools/call with -H "Mcp-Session-Id: $SID"
```

Verification checklist when touching a surface: `game/client_info` (mode flags), `game/ui`
(dump lists the example button), `game/keyboard` (`{"key":"KeyW","pressed":true}` then watch the
example's own log lines flip `KeyW pressed=true`), `game/screenshot` (clean error in no_render;
PNG + crop + `unchanged:true` suppression when rendered — and a crop of an unchanged frame
still serves an image), `game/entities_on_screen` (the example's five meshes, `red_cube` left of
center and `metal_sphere` right — render-less too), `debug_view` `depth` then `normals` with
`--features render_debug -- --render` (both show the scene, neither is black). MCP:
`tools/list` shows 16 tools (15 built-ins + the example's `demo_button`), `tools/call
demo_button` round-trips, `tools/call read_guide {"guide":"playtest","section":"6"}` returns
the Screenshots section.

Operational notes for agent-driven sessions: run the example as a supervised background process
and gate on port 15702 listening; **a stale process from a previous run holds the ports** — its
BRP will answer and its MCP bind makes the new run log `AddrInUse` while the BRP ready-check
passes against the *old* process. Kill it before concluding anything.

## Configuration (`McpHarnessConfig`)

- Ports: BRP `bevy::remote::http::DEFAULT_PORT` (15702), MCP `DEFAULT_MCP_PORT` (15710).
  **MCP must never bind 15703** — that is `bevy_remote`'s render-subapp BRP port (binding the
  MCP listener there breaks the render app's BRP bind).
- `--brp-port` / `--mcp-port` / `--no-render` are read by `McpHarnessConfig::from_env`
  (client-flavored defaults) / `from_env_with_defaults(brp, mcp)` (servers with their own
  conventions). Fleet isolation: a non-default `brp_port` captures into `screenshots/
  client-<port>/` — hosts with their own screenshots convention call the public
  `isolated_screenshots_dir(base, brp_port)` to get the same rule.
- `offscreen: OffscreenMode`: `Owned(size)` = the harness owns the full headless stack
  (target + bootstrap UI camera + retarget chain + cursor overlay); `HostManaged(handle)` =
  the host keeps its own target/resource and machinery (for hosts whose headless code also
  runs without this crate compiled in) and the harness reads the handle + adds only the cursor
  overlay; `Windowed` = primary-window captures.
- `no_render: true`: `NoRenderMode` marker (screenshot methods return a clean error). The
  `target_info` shim is added only in `Owned` — a `HostManaged` host feeds its own.
- `state_snapshot` / `client_info_host`: the host's `game/state` payload, and extra mode flags
  merged under `"host"` in `game/client_info` (the harness payload is otherwise closed).
- `clickable: Option<ClickableFn>`: the host's clickable-UI convention for `game/ui` beyond
  `bevy_ui::Interaction` (e.g. an HTML-markup UI's click hooks). `Interaction` holders are
  always clickable.
- `method_prefix` (default `"game"`) renames the BRP methods (`server/state` on a dedicated
  server); `disabled_tools` hides meaningless built-ins from `tools/list` and rejects calls.
- `extra_tools` + `register_game_method(app, "game/x", system)` for game-specific MCP tools
  and BRP methods.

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
- **`debug_view` warm-up** (`render_debug`): the deferred capture waits `WARMUP_FRAMES` (5) and
  then until the render world's `PipelineCache` has no pipeline left compiling (mirrored into
  the main world by `PendingPipelines`, wired in `Plugin::finish`), at most 300 frames. Five
  frames alone served a black `normals` capture right after a `depth` one.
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
  never written to `ButtonInput` directly.** BRP handlers run in `RemoteLast`; the next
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
- **`bevy_ui::Interaction` does not update for image-target cameras** — upstream
  `ui_focus_system` only considers cameras rendering to a window. On the offscreen target
  `interaction` stays `Idle`; the headless source of truth is picking (`pointer_hovered`,
  `hovered_entities` from `HoverMap`) plus the mocked left button state. Don't "fix" the dump
  to synthesize hover from `HoverMap` into `interaction` without relitigating that decision.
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
- **rmcp 3.5 API notes**: `ServerInfo` is a deprecated alias — use `ServerConfig`;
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

## Known limitations

- `game/ui`'s `interaction` field reads `Idle` for all nodes on an offscreen target (see the
  `Interaction` invariant above). `clickable`, `pointer_hovered`, and `hovered_entities` are
  the reliable headless signals.
- In render-less hosts, `game/screenshot` cannot work by definition — it returns a descriptive
  error; don't "fix" it to return an empty image.
- `game/state` returns `{}` unless the host registers a snapshot hook — the harness cannot know
  game-specific state.
- The example's UI is a single button (over a static scene of five named primitives, two lights
  and `main_camera`); text is exercised through the default font only. CJK /
  missing-glyph behavior of the `game/ui` text dump is inherited from bevy_text and untested
  here.
- Screenshots are verified on one real GPU (NVIDIA, Vulkan) and the render-less path; no
  lavapipe/software-Vulkan run has been done in this repo.
- The unchanged suppression (`game/ui`, `game/screenshot/get`) is one state per process: it
  assumes one agent per harness instance. A second client's first read can come back
  `unchanged` for a view only the other client saw; `refresh: true` forces it.
- `game/keyboard`'s logical key and text follow a US layout with no modifiers applied
  (`ShiftLeft` + `KeyA` types `"a"`).
- A `crop` hanging off the frame is served as its intersection with the frame — down to one
  pixel when it starts outside (with a `coordinate_scale` to match); only a zero-size crop is
  an error.

## Dependency notes

- `rmcp` 3.5.1 (`server`, `macros`, `schemars`,
  `transport-streamable-http-server` features) runs its own tokio runtime on a dedicated
  `mcp-server` thread — spawned in `start_mcp_server`, two worker threads, never `async` into
  Bevy.
- `reqwest` (rustls, no default features) is the loopback HTTP client for MCP→BRP; keep it
  dependency-light. One `reqwest::Client` per `BrpClient` (clones share its pool), with a
  `BRP_CALL_TIMEOUT` (30 s) so a frozen app surfaces as an error instead of a hung tool call.
- `image` 0.25 (`png` only) is the same line bevy_render pulls for screenshots — capture crops
  (`imageops::crop_imm`) and PNG encoding happen on the host side of the `ScreenshotCaptured`
  observer.
- Host-facing extension API re-exports: `BrpClient`, `HarnessTool` (crate root). The host also
  needs `serde` + `schemars` derives for its args structs — that is the only reason they are
  public-facing.
