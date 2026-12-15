# bevy_mcp_harness

A localhost MCP + BRP tool surface for agent-driven QA playtesting of Bevy apps.

**Dev/QA tooling only — never enable in player-facing builds.** BRP is unauthenticated by
design; both surfaces bind to `127.0.0.1` only.

**Localhost is not a full boundary for BRP.** `bevy_remote`'s HTTP server checks neither
`Content-Type`, `Origin` nor `Host`, so any web page open in your browser while the app runs
can send it a blind `text/plain` POST (no CORS preflight) — driving input, spawning or
despawning entities — and a DNS-rebinding page can also read the answers. The MCP listener
rejects foreign `Host` headers (403); BRP can't, from outside `bevy_remote`. Run harness builds
only while you need them, prefer a non-default `--brp-port`, and don't browse untrusted sites
meanwhile.

For an example of this being used in a demo see [this repo](https://github.com/nchashch/p19).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), your choice — the same
terms as Bevy itself.

## Bevy compatibility

| bevy_mcp_harness | bevy |
|---|---|
| 0.4 | 0.20 |
| 0.3 | 0.19.1 |
| 0.2 | 0.19.1 |
| 0.1 | 0.19.1 |

One harness line per bevy minor release. 0.1.x requires bevy **0.19.1 or later 0.19.x** — the
crate reads bevy internals whose shape changed within 0.19 (e.g. `RenderTarget::as_image()`
returning `&Handle<Image>`), so it will not compile against 0.19.0. Harness patch releases
never require a bevy bump.

## Architecture

Three layers:

1. **BRP** (`bevy_remote`): JSON-RPC 2.0 over HTTP on `127.0.0.1:15702`. The built-in methods
   (`world/query`, `world/get_components`, `world/spawn_entity`, …) expose the whole reflected
   ECS.
2. **Custom BRP methods** — the game tools:
   - `game/state` — the host-registered snapshot (see `McpHarnessConfig::state_snapshot`);
     empty object when the host registers no hook.
   - `game/client_info` — mode flags + surface ports; call first on a fresh session.
   - `game/cameras` — every camera: entity id (usable as `game/screenshot`'s `camera` param),
     world position, look angles, order, active flag, and `parent` for a camera attached to
     another entity (a first-person eye).
   - `game/screenshot` / `game/screenshot/get` — async capture → full-resolution PNG on disk
     (persistent, human-browsable, with a `.json` state sidecar) → base64 on poll. Optional
     `label`, `crop` `[x,y,w,h]`, and `camera` params; `crop` and `max_dimension` shape only
     the **served view** (the token-efficient image the agent looks at) — the file on disk is
     always the full-resolution, uncropped frame. Polls name their capture by `path`; a
     poll whose served view (after crop/downscale) is identical to the last one served
     answers `unchanged: true` without re-sending the image (`refresh: true` forces it). With the `render_debug` feature, a `debug_view` param
     renders rendering internals into the capture (`depth`, `normals`, `motion_vectors`,
     `deferred*`, `depth_pyramid`, `wireframe`; the `physics` collider-gizmo view needs
     `avian3d` and returns a clean error on this line until avian3d supports bevy 0.20 —
     see [ADR 0009](docs/agents/adr/0009-render-debug-views-on-screenshots.md)).
     Every screenshot response embeds an `entities` table: visible `Aabb` entities projected
     into screenshot pixel space (`{entity, name, center, bounding_box, depth}`,
     nearest-first) — see
     [ADR 0008](docs/agents/adr/0008-entity-to-pixel-correlation.md).
   - `game/entities_on_screen` — the same entity-projection table standalone, without a
     capture (default camera: the topmost active 3D camera on the capture target).
   - `game/ui` — accessibility-tree dump: every laid-out node in back-to-front render order
     with its **visible** rect in screenshot pixel space (cut to its scroll area; nodes
     scrolled out are absent), text, clickability (classic `Interaction` buttons and every
     `bevy_ui_widgets` widget), widget state (`name`, `role`, `value` — a text field's
     contents, a slider's value —, `checked`, `focused`, `disabled`), pressed/hovered state,
     the hovered-entity set, and the mocked pointer's position. Read this instead of OCR-ing
     screenshots. Classic `Button` + `Interaction` menus work on the offscreen target too:
     the harness drives `Interaction` there (upstream bevy only does it for windows).
   - `game/gamepad` — mocks a real gamepad's button/axis state on a synthetic gamepad entity,
     so injected state flows through the app's real binding resolution (dead zones, device
     selection) exactly like a human's controller: it sends the `RawGamepadEvent`s a
     controller backend would, so both `Gamepad::get` (analog) and `Gamepad::pressed`/
     `just_pressed` (digital) work. Level-triggered; `{"input":"reset"}` to release
     everything.
   - `game/keyboard` — a real key by exact `KeyCode` variant name
     (`{"key":"KeyW","pressed":true}`, or `{"reset":true}`), injected as the `KeyboardInput`
     message winit would send — `ButtonInput<KeyCode>` including `just_pressed`, plus
     `ButtonInput<Key>` and text for text inputs (US layout, a held Shift applied).
   - `game/type` — a whole string (`{"text":"Bob 7!\n"}`, up to 2000 characters) as the key
     presses that type it, Shift included; `\n` Enter, `\t` Tab, `\b` Backspace.
   - `game/mouse` — real `MouseButtonInput`/`MouseMotion`/`MouseWheel` messages (so
     `ButtonInput<MouseButton>` edges and the accumulators come from bevy's own systems),
     and drives `bevy_picking`'s `PointerInput` pipeline for cursor position and UI clicks
     (`button` / `motion` / `move_to` / `wheel` / `reset`; a negative wheel `y` scrolls
     down). Writing the input resources directly doesn't work: bevy's input systems clear or
     overwrite them every frame.
   - `game/find` / `game/inspect` / `game/set` — the reflected world by short type names:
     find entities by name and components, read an entity's components or a resource, write
     one field (`{"entity":..,"component":"Transform","path":".translation.x","value":2.5}`).
     The game's own types appear once they derive `Reflect` and are registered.
   - `game/time` — pause / resume / speed for `Time<Virtual>`, and `step`: exactly N frames
     of a fixed length (default 1/60 s) with keys held, then paused again — deterministic,
     frame-by-frame control of real-time play, TAS-style.
3. **MCP server** (`rmcp`, Streamable HTTP with sessions) on `127.0.0.1:15710/mcp`: tools
   `client_info`, `game_state`, `ui_tree`, `screenshot`, `cameras`, `entities_on_screen`,
   `keyboard_input`, `type_text`, `gamepad_input`, `mouse_input`, `input_sequence`,
   `click_node`, `wait_until`, `game_assert`, `find_entities`, `inspect`, `set_value`,
   `time_control`, `step_frames`, `plan_check`, `read_guide` — thin proxies to the BRP
   methods over loopback HTTP (each call times out after 30 s, so a frozen app gives an
   error, not a hang). Results are compact JSON; when the game refuses a call the tool result
   says so with `isError: true`. `click_node` checks the pointer is really over its target
   before pressing (an overlay covering the button makes it fail, naming the overlay);
   `step_frames` steps and returns the new `game_state` (and optionally a screenshot) in one
   call. The `screenshot` tool returns a JSON text block (`path`, `state`, `entities`,
   `alignment`, `unchanged`) followed by the image, and accepts `debug_views: ["depth", …]` to capture several render-debug views in one call —
   one tool call returns N image blocks of the same scene moment, with path-matched polling
   so captures can't be attributed to the wrong view
   ([ADR 0010](docs/agents/adr/0010-batched-debug-views.md)). `plan_check` pre-flights
   an intended call sequence against **declared preconditions**
   (`register_game_method_with_precondition`; the built-in `screenshot` declares one too), so
   an agent catches state-machine mistakes — "play before connect", "screenshot with no
   rendering" — before sending anything.
   `read_guide` serves the agent guides bundled into the binary
   (`docs/agents/skills/playtest.md`, `docs/agents/skills/bugreport.md`, `AGENTS.md`,
   `README.md`) — an agent connected to the MCP server can
   read the playtesting playbook with zero setup: `read_guide` with no arguments returns the
   index; `{"guide":"playtest","section":"6"}` returns one section.

Headless support (`McpHarnessConfig::offscreen`): `OffscreenMode::Owned(size)` — every camera
is retargeted into a shared offscreen texture (with the UI-camera ordering invariant
maintained), captures read that texture, and the agent cursor overlay renders the mocked
pointer's position/hover/press state into captures. `OffscreenMode::HostManaged(handle)` is
for hosts with existing headless camera machinery: they keep their own target/resource and the
harness adds only the cursor overlay. `no_render: true` additionally runs with no wgpu/Vulkan
at all — UI layout, `game/ui`, hover, and clicks still work; screenshots return a clean error.

Mouse-driven tests of the world itself (mesh or sprite picking, dragging a 3D model, clicking
through a `ViewportNode`) and click-to-focus on text fields need a primary `Window` entity:
bevy_picking 0.20 casts no ray without one, even for image targets, and bevy's click-to-focus
does nothing. With `OffscreenMode::Owned` the harness spawns an inert one (no OS window
without winit) when the host has none; a host may also compose its own with
`WindowPlugin { primary_window: Some(Window::default()), .. }` (`examples/headless.rs
--render` does; details in the playtest guide, §4b).

Customization beyond the config fields (`state_snapshot`, `client_info_host` for game-specific
mode flags, `clickable` for non-`Interaction` UI conventions, `extra_tools`, `method_prefix`
for non-game apps, `disabled_tools`, `register_game_method`): see `AGENTS.md` and the crate
docs.

## Cargo features

All off by default — hosts opt into what they need:

| Feature | Pulls | Enables |
|---|---|---|
| `render_debug` | `bevy_dev_tools`, `bevy_core_pipeline`, `bevy_pbr` | the `debug_view` / `debug_views` overlay modes and `wireframe` ([ADR 0009](docs/agents/adr/0009-render-debug-views-on-screenshots.md)) |
| `fuzzing` | `arbitrary` | `bevy_mcp_harness::fuzz` — the crate's own test and fuzz glue (`#[doc(hidden)]`, not covered by semver; hosts don't need it) |

The repository tests the network surface as hostile input — every BRP method and MCP tool
with malformed and arbitrary arguments, a model of the input mocks, property tests of the
validators, cargo-fuzz targets run nightly, and weekly mutation testing
([ADR 0012](docs/agents/adr/0012-robustness-testing-property-fuzz-mutation.md);
`cargo test --all-targets --features fuzzing`).

The `physics_debug` feature (the `physics` Avian3D collider-gizmo view) is **absent on this
bevy line**: the newest avian3d release requires bevy 0.19, so no avian3d version can compile
against bevy 0.20 — `debug_view: "physics"` returns a clean error instead. The feature
returns when avian3d updates.

The base dependency is `bevy` with `default-features = false` and only the features this
crate's code touches — hosts whose Bevy is minimal (headless dedicated servers) don't inherit
`bevy_winit`/Wayland system deps. Hosts enable the rest of Bevy's features themselves.

One bevy-0.20 caveat this crate can't move: **bevy_remote 0.20 unconditionally depends on
`bevy_dev_tools`, which unconditionally depends on `bevy_audio` → cpal → alsa-sys** — so
compiling *any* bevy-0.20 app that uses bevy_remote (this crate's BRP layer included) needs
ALSA headers on Linux (`libasound2-dev` on Debian/Ubuntu). That is bevy-internal, applies to
every bevy_remote host, and is unrelated to this crate's feature list; runtime audio is not
initialized (the harness never touches `bevy_audio`).

## Usage

```toml
[dependencies]
bevy_mcp_harness = { path = "..." }
```

```rust
use bevy::prelude::*;
use bevy_mcp_harness::{BevyMcpHarnessPlugin, McpHarnessConfig};

// Windowed app — tool surfaces only:
App::new().add_plugins(BevyMcpHarnessPlugin::default());

// Headless agent host (compose without winit/render plugins yourself):
App::new()
    .add_plugins(BevyMcpHarnessPlugin {
        config: McpHarnessConfig {
            offscreen: bevy_mcp_harness::OffscreenMode::Owned(bevy_mcp_harness::DEFAULT_OFFSCREEN_SIZE),
            no_render: false,
            ..McpHarnessConfig::from_env() // reads --brp-port N / --mcp-port N / --no-render
        },
    });
```

`examples/headless.rs` is a complete host with a small lit 3D scene of named primitives and one
UI button — render-less by default, `--render` for real captures; run it and drive it with
curl:

```text
curl -s http://127.0.0.1:15702 -X POST -H 'Content-Type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"game/ui","params":{}}'
```

### Demo games

Three small games show what an agent can do on real game shapes. Point an MCP client (Claude
Code: `claude mcp add --transport http bevy http://127.0.0.1:15710/mcp`) at one and ask it to
play; each file's doc comment lists the tool calls, and `tests/demos.rs` plays all three that
way in CI.

| Example | The game | What it shows |
|---|---|---|
| `menu_ui` | Main menu → settings (text field, slider, checkbox, 30-level scroll list) → HUD → pause menu | `ui_tree` widget state, `click_node` on classic and widget buttons, scrolling, `type_text`, `game_assert` |
| `arena_2d` | Top-down 2D: collect coins, dodge patrolling enemies | `time_control` pause, `step_frames` with held keys (exact, deterministic), `find_entities` / `inspect` / `set_value` on a game with no state hook — only `Reflect` |
| `fps_3d` | First-person room: shoot targets, open a door, reach the exit | `cameras`, aiming with `mouse_input` motion + `entities_on_screen`, mesh picking, stepping a walk |

```sh
cargo run --example menu_ui -- --render    # drop --render for a GPU-less run (no screenshots)
```

## Extending with game-specific tools

Both extension points are available to the host app at any time, before or after the plugin is
added (the crate is a normal cargo dependency — no forking needed):

1. **Custom BRP methods** — attach a system to `bevy::remote::RemoteMethods`; handlers run in
   the main world with `&mut World` access:

   ```rust
   let id = app.register_system(my_game_state_method);
   app.world_mut()
       .resource_mut::<bevy::remote::RemoteMethods>()
       .insert("game/my_state", bevy::remote::RemoteMethodSystemId::Instant(id));
   ```

2. **Custom MCP tools** — pass `HarnessTool`s via `McpHarnessConfig::extra_tools`. Arguments
   deserialize into your own struct (schema generated via schemars); the callback gets a
   `BrpClient` (loopback JSON-RPC to this app's BRP surface — including your custom methods
   from step 1) and returns JSON:

   ```rust
   BevyMcpHarnessPlugin {
       config: McpHarnessConfig {
           extra_tools: vec![HarnessTool::new(
               "my_state",
               "Game-specific state snapshot.",
               |client: BrpClient, args: MyToolArgs| async move {
                   client.call("game/my_state", serde_json::json!({ "detailed": args.detailed }))
                       .await
               },
           )],
           ..Default::default()
       },
   }
   ```

   The host needs `rmcp`, `serde`, `schemars`, and `serde_json` as direct dependencies only
   for the argument-struct derives. `examples/headless.rs` demonstrates both halves end to end
   (`game/demo_button` + the `demo_button` MCP tool).

## Ports

- BRP: 15702 (`bevy::remote::http::DEFAULT_PORT`); `--brp-port N` for fleet testing.
- MCP: 15710 — deliberately NOT 15703, which is `bevy_remote`'s render-subapp BRP port
  (binding the MCP listener there breaks the render app's BRP bind).
- Fleet isolation: a non-default `brp_port` captures into a per-client
  `screenshots/client-<port>/` directory so concurrent clients don't cross-contaminate.
