# review_0001 — Code review 2026-12-15 (the crate at `ab71d27`)

| field | value |
|---|---|
| ID | review_0001 |
| Date | 2026-12-15 |
| Commit reviewed | `ab71d277a576eccbecbf995de70da585c60cba07` (0.4.0 on bevy 0.20, plus AIWG setup and docs) |
| Scope | The whole crate: `src/lib.rs`, `src/mcp.rs`, `src/brp.rs`, `src/headless.rs`, `examples/headless.rs`, CI, and the agent-facing docs served by `read_guide` |
| Method | One session. Ran CI's command list. Read every `src/` file in full. Ran live behaviour probes over BRP and MCP against a rendered (NVIDIA/Vulkan) temporary probe example and against the render-less `examples/headless.rs`. The probe example was removed afterwards. |
| Focus | Correctness of the tool surface as an agent sees it, input-mock fidelity, security of the localhost surfaces, and refactoring opportunities |
| Result | 16 findings (`A01`–`A16`): 3 high, 6 medium, 6 low, 1 records |
| Changes | This report only; no code changed |
| Discovery agent | Claude Code session, `claude-opus-5-5` |
| Machine | Arch Linux (kernel 7.3.8), rustc 1.99.1 (58cf8f9c3 2026-10-13) |

## Coverage — read this first

**Probed** ([probe], output quoted): A01, A02, A03 (empty-result part),
A04, A05, A06, A07.

**Read** ([code]): every line of `lib.rs`, `mcp.rs`, `brp.rs` and
`headless.rs`; `examples/headless.rs`; `ci.yml`; `Cargo.toml`. These
upstream sources were checked where a finding depends on them:
`bevy_remote-0.20.0` (`RemoteLast` scheduling, `http.rs`),
`bevy_input-0.20.0` (`keyboard_input_system`'s `clear()`),
`bevy_camera-0.20.0` (`world_to_viewport`), and `rmcp-3.5.1`
(`StreamableHttpServerConfig::default`).

**Not covered:** `brp_tests.rs` and `brp_proptests.rs` (run, not read
line by line). The `render_debug` feature (read, but not built or
probed). Windowed (winit) hosts, HiDPI, and the `HostManaged` mode (A10
is code-only). The ADRs and the playtest/bugreport guides beyond
spot checks. No fuzzing, no mutation run.

Evidence levels: **[probe]** = reproduced live; **[code]** = from reading
the code and upstream sources only.

## Validation

All commands ran against the installed dependency set with
`CARGO_PROFILE_DEV_DEBUG=0` (ci.yml's env).

| Command | Result |
|---|---|
| `cargo build --all-targets` | Pass |
| `cargo test --all-targets` | Pass: 33 passed |
| `cargo test --doc` | Pass: 5 passed |
| `cargo clippy --all-targets -- -D warnings` | Pass |
| `cargo doc --no-deps` | Pass, no warnings |
| Temporary probe example (rendered, two `Camera3d`s and a cube, per-frame input counters exposed as `probe/counters`) | Confirmed A01–A07 as quoted below |

All of CI passed even with A01–A07 present. The test suite covers
pure functions and render-less scenes. None of these defects is in that
category.

## Summary

The harness's core design holds up. BRP owns all `World` access, MCP is
a thin proxy, and the headless camera choreography's invariants are
written down where the next person will look for them. Every
hard-won invariant in AGENTS.md that I checked against the code is
still true (see "Checked, no finding").

The defects are at the edges an agent actually uses:

- **Input mocks only work for level-triggered reads.** `just_pressed`
  never fires for keyboard or mouse, and `Gamepad::pressed` never fires
  for the gamepad (A01). Most game code reads exactly these: "on Space
  pressed, jump"; "on Escape pressed, pause". The example and its log
  only check `pressed()`, which is why this went unnoticed.
- **The MCP `screenshot` tool can return an empty, successful
  result.** It does so for every crop or downscale of an unchanged
  frame (A02). It also hides `unchanged`, never returns the
  ground-truth state its description promises, and reports a poll
  timeout as success (A03).
- **Several compound tools don't validate their input.** One bad
  `tick_ms` panics the handler and leaves the client waiting forever
  (A05). `game_assert` will call any `game/*` method, including
  `game/screenshot` and the input mocks (A06).
- **BRP accepts cross-origin requests.** It will act on a
  `Content-Type: text/plain` POST that carries a foreign `Host` and
  `Origin`, so any web page open in the developer's browser can drive
  the game blind (A07). The MCP listener correctly answers 403 to the
  same request.

The refactoring opportunities (end of report) mostly come down to one
theme. `brp.rs` is 2 400 lines, and the same logic is repeated in it
with small differences. A04 (two different "default camera" rules) and
A02/A03 (two screenshot poll loops) are bugs caused by that
duplication.

## Findings

### Input mocks

**A01 · high · Mocked presses never produce `just_pressed`; the
gamepad's digital state is never set** [probe]

**Location:** `src/brp.rs:2123` (`keyboard_method`), `:2283`
(`mouse_method` button arm), `:2046` (`gamepad_method`).

BRP requests are processed in `RemoteLast`, after `Last`
(`bevy_remote-0.20.0/src/lib.rs:832–844`). `keyboard_method` and
`mouse_method` call `ButtonInput::press` there. On the next frame,
`keyboard_input_system` and `mouse_button_input_system` run in
`PreUpdate` and call `clear()` (`bevy_input-0.20.0/src/keyboard.rs:177`),
which wipes `just_pressed` before any `Update` system can read it. The
gamepad mock writes only `analog`. That is correct for
`bevy_enhanced_input` (AGENTS.md's invariant), but `Gamepad::pressed` /
`just_pressed`, the Bevy-idiomatic API, read `digital`.

Probe: KeyW pressed, then Left mouse, then gamepad South. Per-frame
counters in an `Update` system:

```
{"key_just_pressed":0,"key_pressed_frames":18,"mouse_just_pressed":0,
 "pad_analog_pressed_frames":10,"pad_digital_pressed_frames":0}
```

**Impact:** any edge-triggered binding is untestable. That includes
jump, pause on Escape, confirm, Tab focus, and bevy's `ButtonInput`-based
examples. It also includes any game that reads `KeyboardInput` messages
(text input, `bevy_ui` widgets), because no message is sent at all. An agent
sees the call succeed and the game do nothing, and will likely report a
false game bug.

**Fix direction:** handle keys and buttons the same way AGENTS.md
already prescribes for `MouseMotion`/`MouseWheel`: inject real messages
(`KeyboardInput` with `window: Entity::PLACEHOLDER`, `MouseButtonInput`)
and let bevy's own systems update `ButtonInput`. That yields
`just_pressed`/`just_released` in the right frame and reaches text input
too. For the gamepad, write `digital` *as well as* `analog` (the
invariant forbids digital *instead of* analog), or emit
`RawGamepadButtonChangedEvent` so `gamepad_event_processing_system`
sets both. The fixture needs a matching `just_pressed` counter so this
can't regress.

### Screenshots

**A02 · high · The unchanged-frame suppression ignores the requested
view, so a crop or downscale of an unchanged frame returns nothing**
[probe]

**Location:** `src/brp.rs:950–970` (`screenshot_get_method`).

The suppression hashes the *file* bytes, which are always the
full-resolution frame. The crop and `max_dimension` shape only the
served view. After a full capture has been served, a cropped capture of
the same scene has an identical file hash, so the poll answers
`unchanged: true` and leaves out `png_base64`. The agent never saw that
crop.

Probe (MCP `screenshot`, static scene):

```
{}                              -> [('image', 59044)] isError=False
{"crop":[500,300,300,200]}      -> []                 isError=False
{"max_dimension":320}           -> []                 isError=False
```

**Impact:** the token-saving workflow the playbook teaches (overview,
then crop to the region of interest) fails on the second step whenever
nothing moved, which is the common case in menus.

**Fix direction:** hash the served view (`view_bytes`), or hash the
file together with `(crop, max_dimension)`. Add a fixture step: a full
capture, then a crop of the same frame, must return an image.

**A03 · high · The MCP `screenshot` tool hides failures and the
unchanged flag, and can serve the previous capture** [probe] for the
empty result, [code] for the rest

**Location:** `src/mcp.rs:586–672`.

- When the poll returns `unchanged: true`, the plain path pushes no
  block and returns an empty success (A02's probe). The
  `debug_views` path reads the same answer as "no png yet" and keeps
  polling until it reports `screenshot timed out … (is the game
  rendering?)`.
- When all 60 polls fail, the plain path returns `Ok` with no content
  instead of an error. The `debug_views` path does return an error.
- The plain path doesn't compare `path` with the one
  `game/screenshot` returned. The debug path does. The first poll
  (150 ms) takes whatever capture is newest on disk. If the new frame
  isn't written yet, that is the *previous* capture, served as this
  one.
- The tool description says it returns "the PNG … PLUS the game's
  ground-truth state as JSON text". It returns only the image.
  `state`, `entities`, `alignment`, `path` and `unchanged` are all
  dropped.

**Impact:** an empty successful response gives the agent no
information, and a stale image gives it wrong information. The
"do not ask for it again; read the included state instead" advice in
the description is impossible to follow, because nothing is included.

**Fix direction:** use one poll helper for both paths. It should match
`path`, treat `unchanged` as ready, and return a timeout as an error.
Always add a text block with `{path, unchanged, state, entities,
alignment}` next to the image (or in place of it when unchanged).

**A04 · medium · `entities_on_screen` defaults to the UI camera in
`Owned` mode and returns garbage** [probe]

**Location:** `src/brp.rs:870–885`; compare `screenshot_get_entities`
at `:897`, which filters `With<Camera3d>`.

The default is the "highest-order active camera". In `Owned` mode
`keep_ui_camera_drawn_last` makes that the bootstrap `Camera2d`, so 3D
entities are projected through an orthographic UI camera. Probe (cube
at the origin, `main3d` at z = 6):

```
{"camera_entity":4294966827,   <- the unnamed bootstrap UI camera
 "entities":[{"bounding_box":[640,400,1,1],"center":[640,400],
              "depth":0.0,"name":"cube"}]}
```

The real cube spans about 176 × 176 px. The screenshot sidecar uses the
other rule (Camera3d only), so the two tables disagree on the same
frame.

**Fix direction:** have one `default_capture_camera(world)` that every
caller uses (see Refactoring). Exclude `HeadlessUiCameraBootstrap` and
2D cameras.

**A05 · medium · `input_sequence` panics on a bad `tick_ms`, its wait
budget is per step rather than total, and failures discard progress**
[probe]

**Location:** `src/mcp.rs:888–926`.

`Duration::from_secs_f64(tick_ms / 1000.0)` panics for negative, NaN or
overflowing values. The panic kills the handler task and the HTTP
request never gets a response (the probe client hung until killed).
From the probe log:

```
thread 'tokio-rt-worker' panicked at …/core/src/time.rs:962:23:
cannot convert float seconds to Duration: value is negative
```

The schema says "total wait budget 3600 ticks", but the code clamps
each step to 3600. `[{"ticks":3600},{"ticks":3600}]` ran and reported
7 200 ticks waited, so the real limit is 360 000 ticks (100 minutes at
60 Hz). If a step fails mid-sequence, the call returns `Err` and the
`executed` list is lost. Any keys pressed before the failure stay held,
and the agent isn't told which ones.

**Fix direction:** validate `tick_ms` (finite, clamp e.g. 1..=1000).
Enforce the total budget. On error, return the partial `steps` along
with the failing index (as `isError` content), or release what the
sequence pressed.

**A06 · medium · `game_assert` calls arbitrary `{prefix}/*` methods
before it validates `source`** [probe]

**Location:** `src/mcp.rs:951–967`.

The code fetches each distinct `source` as
`method(source.strip_prefix("game_"))` and only then rejects unknown
sources. `"source":"game_screenshot"` took a real capture (the
screenshots directory went from 4 to 5 files) and the assertion
*passed* against the `capturing` reply. `"game_keyboard"` called
`game/keyboard` with `{}`. With `game_gamepad`, `{}` is rejected, but
any host method that accepts empty params would run.

**Fix direction:** accept only `game_state` and `game_ui`, checked
before any fetch. The same allowlist belongs in `wait_until`, which
already does this correctly. Consider moving both to one `Source` enum
deserialized by serde.

### Security

**A07 · medium (security) · BRP accepts cross-origin "simple" requests
and foreign `Host` headers (CSRF / DNS-rebinding)** [probe]

**Location:** `src/lib.rs:400–405`. The behaviour comes from
`bevy_remote`'s HTTP server, which checks neither `Content-Type`,
`Origin` nor `Host`.

```
$ curl http://127.0.0.1:15702 -H 'Content-Type: text/plain' \
    -H 'Origin: http://evil.example' -H 'Host: attacker.example:15702' \
    -d '{"jsonrpc":"2.0","id":1,"method":"game/keyboard","params":{"key":"KeyW","pressed":true}}'
{"jsonrpc":"2.0","id":1,"result":{"key":"KeyW","pressed":true}}
# the example's log then printed: KeyW pressed=true
```

A `text/plain` POST is a CORS "simple request", so it isn't
preflighted. Any page open in the developer's browser can send it
blind. Through DNS rebinding it can also read the responses. That page
gets `world.*` (spawn, despawn, insert, mutate components) and every
`game/*` method. The MCP listener rejects the same request with
`403 Forbidden` (rmcp's `allowed_hosts`). "Localhost-only" is the
crate's stated security boundary, and for BRP it doesn't hold against
the browser.

**Fix direction:** this can't be fixed fully from outside
`bevy_remote`. Options: report it upstream (a `Host` allowlist and a
JSON `Content-Type` requirement); have the harness own the BRP
transport behind an axum layer that checks `Host`/`Origin`; or, at
minimum, document it next to the "never in player builds" rule
(AGENTS.md, README) and recommend a non-default `--brp-port`.

### Camera captures and coordinates

**A08 · medium · Camera-targeted captures lose their clear, so the
requested view is drawn over the other cameras' frame** [code]

**Location:** `src/brp.rs:445–463` against
`src/headless.rs:200–275`.

`screenshot_start_method` raises the camera to order 900 000 with
`ClearColorConfig::Default`. On the next `Update`,
`keep_ui_camera_drawn_last` Phase 3 sees that this camera isn't the
lowest-order one and resets its clear to `None`, which happens before
the frame renders. The capture then shows the requested camera's
geometry on top of whatever the other cameras drew, not that camera's
view alone. Phase 1 also moves the UI camera to 900 001 for the length
of the capture.

The probe could not tell the views apart: the probe's symmetric cube
looks the same from +X and +Z. The UI overlay (cursor) was also
missing from the camera capture, though it was present in the plain
capture. Treat this as unconfirmed until a probe uses an asymmetric
scene.

**Fix direction:** while `CameraCaptureRestore` exists, either set
`is_active = false` on the other cameras that target the capture image
(and restore them afterwards), or skip the clear/order maintenance
in `keep_ui_camera_drawn_last`.

**A09 · low · `entities_on_screen` coordinates are logical; `game/ui`
and the screenshots are physical** [code]

**Location:** `src/brp.rs:790–813`. `Camera::world_to_viewport` uses
`logical_viewport_rect()` (`bevy_camera-0.20.0/src/camera.rs:546`),
while `game/ui` rects come from `UiGlobalTransform`/`ComputedNode`,
which are physical. Offscreen image targets have scale factor 1, so the
headless path is unaffected. On a windowed HiDPI host (scale 2) every
entity box comes out at half scale against the PNG.

**Fix direction:** multiply by the target's scale factor
(`camera.target_scaling_factor()`), and report the space in
`alignment`.

### MCP layer

**A10 · medium · `BrpClient` builds a new HTTP client for every call
and has no timeout** [code]

**Location:** `src/mcp.rs:264–287`.

`reqwest::Client::new()` runs on every call, so each call gets a fresh
connection pool and rustls config with no keep-alive reuse. The
screenshot tool makes up to 61 calls per capture. There is also no
timeout. If the app stalls (a debugger breakpoint, a long asset load,
a deadlocked frame), every MCP tool call hangs indefinitely, and so
does every host `HarnessTool`.

**Fix direction:** keep one `reqwest::Client` inside `BrpClient`
(it is `Clone` and `Arc`-backed) and give it a timeout. When the
timeout fires, return a readable error ("app not responding within N
s"), not a hang.

**A11 · low · `click_node` reads the post-click UI with no frame after
the release** [code]

**Location:** `src/mcp.rs:859–866`. Move and press are each followed by
`step_delay`; release is followed straight away by the `game/ui` read.
Click observers run on the release, in the frame after the BRP write,
so `post_ui` can show the state from *before* the click took effect.
That defeats the purpose of "so you see the effect without another
call".

**Fix direction:** sleep `step_delay` (at least one frame) after the
release.

**A12 · low · `wait_until` and `values_equal` edge semantics** [code]

**Location:** `src/mcp.rs:174–195`, `:726–761`.

- If `path` is omitted, `equals` compares against `null`
  (`json_path(payload, "")` looks up the key `""`). Either the whole
  payload or an error was probably intended.
- If both `text_contains` and `path`+`equals` are given on `game_ui`,
  the text condition is silently dropped.
- `values_equal` compares through `f64`, so two different u64 entity
  ids above 2^53 compare equal. Entity bits put the generation in the
  high 32 bits, which gets there after about 2^21 respawns of one
  index. Compare `as_u64`/`as_i64` first.

**A13 · low · Unchanged suppression is global state shared by every
client and by the compound tools** [code]

**Location:** `LastUiDump`, `LastServedCapture` (`src/brp.rs:37`,
`:733`).

These are one resource per process. Two agents (or an agent plus a
human's `curl`) hide reads from each other. `wait_until`, `click_node`
and `game_assert` also overwrite the hash with their own `refresh:
true` reads. Each of those *does* return the dump it read, so a single
agent is consistent. With a second MCP session, its first `ui_tree` can
come back `unchanged` for a dump it never saw.

**Fix direction:** document the single-agent assumption. Or key the
hash by an optional client token, and pass the MCP session id through
as that token.

### Smaller defects

**A14 · low · Capture filenames and the newest-file rule** [code]

**Location:** `src/brp.rs:301–332`.

- `label` is used in the filename unsanitized. A label containing `/`
  names a subdirectory that doesn't exist, so `save_with_format` fails
  (logged), nothing appears, and the MCP tool times out with
  "is the game rendering?". Reject the label or replace the character.
- Same-millisecond disambiguation writes `<stem>-1.png`, but `-`
  (0x2D) sorts before `.` (0x2E), so the newer file loses to the older
  `<stem>.png` in `newest_screenshot`.
- `newest_screenshot` lists the whole directory on every poll, and
  the directory only ever grows. Track the pending capture's path
  (already known in `LastCaptureParams`) instead of scanning.

**A15 · low (performance) · Every screenshot poll decodes and
re-encodes the full PNG on the main thread** [code]

**Location:** `src/brp.rs:688–726`, `:914–1001`, `:657–680`.

`encode_served_view` decodes and re-encodes the PNG even when neither
`crop` nor `max_dimension` is set. Each poll also runs the entity
projection and the host's state hook, even while `ready: false` would
do. The capture encode in `save_encoded_to_disk` is synchronous inside
the observer, not async as the doc comment at `:335` says, so a
full-resolution PNG encode blocks a frame. At 1280 × 800 it costs a
frame or two; at 4K it is noticeable.

**Fix direction:** serve the file bytes as they are when no view is
requested. Return early with `ready: false` before doing any of the
work. Move the encode to `AsyncComputeTaskPool` (and write to a
temporary name, then rename, so a poll never sees half a file once it
is off-thread).

### Records

**A16 · records · Agent-facing docs have drifted from the code**
[code]

`AGENTS.md` and `README.md` are compiled into the binary and served by
`read_guide`, so agents read this drift as fact.

- AGENTS.md says "a reusable Bevy 0.19 … plugin". The crate is on
  0.20 (`Cargo.toml`).
- AGENTS.md: "The crate has no unit-test suite by design". There are
  33 unit/property tests and 5 doctests, and CI runs them.
- AGENTS.md's checklist says "`tools/list` shows 9 tools (8 built-ins
  + …)". There are 13 built-ins.
- AGENTS.md's BRP method list leaves out `game/entities_on_screen`.
- The crate docs (`lib.rs:8–9`) and `mcp.rs:249` name `bevy/query`
  etc.; the methods are `world.*` now.
- The server `instructions` (`mcp.rs:1185`) list 6 of the 13 tools
  and don't mention `read_guide`, which the playbook requires reading
  first.
- MCP is described as "stateless" throughout, but the service uses
  `LocalSessionManager` with rmcp's default `legacy_session_mode:
  true`, i.e. stateful sessions. That is why AGENTS.md needs the "stateless
  mode still mints a session id" caveat.
- Commit `def10e7` says it exposes `entities_on_screen` "via MCP", but
  there is no MCP tool for it or for `game/cameras`. A pure-MCP agent
  can reach neither.
- The screenshot tool's description (A03) and the `input_sequence`
  schema (A05) promise behaviour that the code doesn't implement.

## Checked, no finding

- **`init_asset` guards:** all three (`Image`, `Mesh`,
  `SkinnedMeshInverseBindposes`) are `contains_resource`-guarded.
- **Mouse motion and wheel** go in as real `MouseMotion`/`MouseWheel`
  messages, as the invariant requires. (`reset` inserts zeroed
  `Accumulated*` resources directly, which is harmless because the next
  frame recomputes them.)
- **Gamepad `analog` writes** match the documented
  `bevy_enhanced_input` requirement (A01 is about what's *missing*,
  not about this).
- **Bind addresses:** both surfaces are on `127.0.0.1`. MCP's
  `allowed_hosts` rejected a foreign `Host` with 403 [probe].
- **MCP never touches the `World`:** every tool, `HarnessTool`
  included, goes through `BrpClient`.
- **MCP port 15703 is avoided** (`DEFAULT_MCP_PORT` = 15710).
- **`encode_served_view` crop clamping:** an out-of-range crop
  degrades to the intersection, and a zero size is clamped to 1. The
  proptests cover this.
- **`ui_dump` fold:** a hovered label promotes its clickable ancestor,
  and Pressed beats Hovered beats Idle, as documented.
- **Camera retarget `Projection::set_changed()`** is present on every
  claim.

## Refactoring opportunities

Ordered by how many findings each would have prevented.

1. **Split `brp.rs` (2 443 lines) into modules:** `brp/screenshot.rs`
   (with `render_debug`), `brp/ui.rs`, `brp/input.rs`
   (keyboard/mouse/gamepad), `brp/info.rs` (state, client_info,
   cameras, entities, plan_check). Each piece is already
   self-contained, and AGENTS.md's "doc comments are load-bearing"
   rule is easier to keep when a module fits in one read.
2. **Write one camera resolver.** The "which camera" rule exists four
   times with different filters: `entities_on_screen_method` (any
   active camera), `screenshot_get_entities` (`Camera3d`),
   `render_debug::resolve_camera` (on the capture target), and
   `screenshot_start_method`. A04 is the two of them disagreeing.
3. **Write one screenshot poll.** The two loops in `mcp.rs` have
   already diverged (path matching, timeout handling): A03.
4. **Typed params per BRP method.** Every handler pulls fields by hand
   with `params.0.as_ref().and_then(|p| p.get("…"))` (around 40 times),
   and every bad input comes back as `BrpError::internal` (-32603), so
   a client can't tell its own mistake from a server fault. A
   `#[derive(Deserialize)]` struct per method with `BrpError::
   invalid_params` gives uniform errors and fewer lines. The MCP param
   structs could then be serialized straight through
   (`skip_serializing_if = "Option::is_none"`) instead of rebuilding the
   JSON by hand in `gamepad_input`/`mouse_input`/`keyboard_input`.
5. **Table-driven method registration** in `BevyMcpHarnessPlugin::build`
   (`lib.rs:526–555`): a `[(name, system)]` list instead of 11
   `register_system` and 11 `insert` lines.
6. **Small cleanups:**
   - Model prepass names as an enum (or a small bitset) instead of
     string literals matched in two places (`brp.rs:531`, `:1241`).
   - Use an `Interaction` enum instead of `Option<String>` with a
     string `rank` in the UI fold.
   - `GameTools::text_result` doesn't need to be `async`.
   - `register_game_method_with_precondition` silently drops the
     precondition when `GamePreconditions` is missing. Log that the
     same way the `RemoteMethods` case is logged.
7. **Test the fixture, not just functions.** CI runs no BRP/MCP
   round-trip. A short integration test that starts the no-render
   example and checks `tools/list`, a keyboard `just_pressed` counter
   (A01), a bad-input call (A05/A06) and `read_guide` would have caught
   five of these findings. AGENTS.md's "verify by running" rule
   already describes this test; it just isn't automated.

## Triage

1. **A01:** edge-triggered input is the most common thing a playtest
   drives. Switch to injected messages, which the crate already does
   for motion and wheel.
2. **A02, A03:** the screenshot tool is the main vision surface, and
   it returns empty results without signalling a failure.
3. **A05, A06:** hostile or confused input should get a clean error,
   not a hung client or a side effect.
4. **A07:** a decision (upstream, own the transport, or document),
   then the docs.
5. **A04, A08, A10.**
6. **A16**, in the same change as whichever fix touches the docs
   first. `read_guide` serves them to agents.
7. The rest.

## Filed

No bug reports were filed; the findings were fixed in the following
session instead (2026-12-15, the commit after this report). CHANGELOG
"Unreleased" maps each fix to its finding id.

**Fixed and verified live** with the same probe setup (rendered probe
example plus `examples/headless.rs`):

- A01: probe counters showed `key_just_pressed: 1`,
  `mouse_just_pressed: 1` and `pad_digital_just_pressed: 1`.
- A02/A03: crop after full read → text + image; same crop again →
  text with `unchanged: true`; `refresh` → image.
- A04: default camera is `side3d`; its box matches the rendered
  square's pixels.
- A05: `tick_ms: -1` clamps; 7 200 ticks are refused; a failing step
  returns `isError` with the steps that ran.
- A06: `game_screenshot` is rejected before any capture.
- A08: `camera` captures of the two cameras each show one view, with
  the HUD and cursor on top.
- A14: a label `a/b` is saved as `…-a_b.png`.
- The MCP tool list has 16 tools.

**Fixed, covered by unit tests:** A09 (scaling only, which is 1 on the
probed targets), A11, A12, A15. A10 has no automated test.

**Fixed in the docs only:**

- A07: README and AGENTS.md now document the hole. The harness can't
  close it from outside `bevy_remote`. Reporting it upstream is still
  open.
- A13: documented as a single-agent assumption; `refresh` added as the
  escape hatch.
- A16: drift corrected.

**Changed beyond the findings:**

- `keep_ui_camera_drawn_last` ignores inactive cameras (found while
  fixing A08).
- `debug_view` + `camera` restores the camera's order (another A08-area
  gap).
- BRP caller mistakes return `invalid params`.
- Added MCP tools `cameras` and `entities_on_screen`.
- Added 13 regression tests (10 in `brp_tests.rs`, 3 in `mcp.rs`).

**Not done:**

- The `brp.rs` module split, typed param structs, and table-driven
  registration (Refactoring 1, 4, 5).
- An automated MCP round-trip test (Refactoring 7).
