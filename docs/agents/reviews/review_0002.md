# review_0002 — Pre-release review 2026-12-16 (the crate at `e97e801`)

| field | value |
|---|---|
| ID | review_0002 |
| Date | 2026-12-16 |
| Commit reviewed | `e97e801ff2757860b50306d57833f4300bd9f349` (0.4.0 plus 35 commits on `main`) |
| Scope | Everything added since `v0.4.0`, with most attention on the newest code: annotations (`src/annotate.rs`, `src/brp/annotate.rs`), the WOFF2 decoder (`src/woff2.rs`), the physics view (`src/brp/physics_debug.rs`), strict tool arguments (`src/mcp/mod.rs` `unknown_arguments`), the build-time version (`build.rs`), the screenshot request and poll path (`src/brp/screenshot.rs`), and the release packaging |
| Method | One session. Ran `cargo package`. Read the new modules in full and the screenshot path around them. Probed live over BRP and MCP against the demo games (`arena_2d`, `physics_3d`) and the `headless` example (`--render`, built with `physics_debug`). |
| Focus | Flaws and bugs before the 0.5.0 crates.io release; features second |
| Result | 10 findings (`B01`–`B10`): 1 high, 2 medium, 2 low, 5 release/records; 2 feature proposals; 1 withdrawn hypothesis |
| Changes | This report only; the fixes follow in the same session (see "Filed") |
| Discovery agent | Claude Code session, `claude-opus-5-5` |
| Machine | Arch Linux (kernel 7.3.8), rustc 1.99.1 (58cf8f9c3 2026-10-13) |

## Coverage — read this first

**Probed** ([probe], output quoted): B01, B02, B03, B04.

**Read** ([code]): `src/woff2.rs`, `src/brp/physics_debug.rs`,
`src/brp/annotate.rs` (request path), `build.rs`, `unknown_arguments` and
`call_tool` in `src/mcp/mod.rs`, `screenshot_start_method` and
`screenshot_get_method` in `src/brp/screenshot.rs`, `Cargo.toml`, the README's
release-facing sections, and the CHANGELOG head. Non-test `src/` code was
swept for `unwrap`/`expect`/`panic!`/`unreachable!`.

**Not covered:** the older surfaces (input mocks, UI dump, time control,
world access) beyond what the new code touches, fuzzing or mutation runs,
and a windowed run.

## Validation

CI on `main` was green for `e97e801` (`gh run list`), and so was the full local suite
(`cargo test --all-targets --features fuzzing`, doc tests, clippy for the three
feature sets, `cargo doc` with warnings denied) run in the commits before it.

| Command | Result |
|---|---|
| `cargo package --offline` | Pass: 0.62 MB `.crate`, verify build passes; ships the two WOFF2 fonts, their license and README, the two skills, `AGENTS.md`, `README.md`, `CHANGELOG.md`, `build.rs`, `examples/headless.rs` |
| `curl https://github.com/nchashch/bevy_mcp_harness/raw/HEAD/docs/screenshots/physics_3d-annotated.png` | `200 image/png 644014` — the URL crates.io writes for a relative README image (as on bevy_markup's crates.io page) follows Git LFS |

## Summary

The new code is careful where it reads untrusted input. The WOFF2 decoder
checks every read and only ever sees the bundled fonts. The annotate `path`
must name a `.png` directly in the screenshots directory. The unknown-argument
check is bounded by the caller's own input. The only non-test `expect` is
guarded by a check a few lines above it.

The defects are in the screenshot pipeline's timing, and they are the kind CI can't see:

- **Annotation anchors and the screenshot's entity table describe a later
  frame than the image** (B01). The tables are read from the live world when
  the capture is first polled, not when it is taken. Anything that moves is
  boxed where it went next. The README's images were made paused, so they
  don't show it.
- **The physics view breaks the request handler's own rule** that a rejected
  request changes nothing (B02), and a second deferred capture silently drops
  the first (B03).
- **`build.rs` recompiles the crate after `git status`** (B04).

The rest is release housekeeping (B06–B09) and two small records (B05, B10).

## Findings

### Screenshots

**B01 · high · The entity and UI tables, and with them annotation anchors,
are read at poll time, not capture time** [probe]

**Location:** `src/brp/screenshot.rs:826–868` (`screenshot_get_method`:
`screenshot_get_entities`, `sidecar_ui_table` and `game_state_snapshot` run
when the first poll finds the file, and `write_sidecar` stores them).

The capture is taken in the frame after the request. The PNG is encoded on a
task, and the poll that finds the file runs some frames after that. The
`entities`/`ui` tables in the response and in the sidecar (`<capture>.json`)
are computed in that later frame. ADR 0015 and AGENTS.md say anchors resolve
against "the capture's sidecar (`entities`, `ui`, `marks` of that frame)";
only `marks` are (`LastCaptureParams`, collected at request time).

Probe: `arena_2d --offscreen`, running (not paused), `KeyD` held (the player
moves 220 px/s), MCP `screenshot`. The table:

```
player [735, 380, 40, 40]
```

Blue pixels of the player in the PNG: x = 701–740. The box is 34 px to the
right, about nine frames late.

**Impact:** every `{{e:…}}`/`{{ui:…}}` anchor on a running game boxes where
the object went next. So does an agent reading the response's entity table to
point at things. The state in the response is also the poll frame's, which
the playtest skill states but which is rarely what an agent wants.

**Fix direction:** collect entities, UI and state when the capture is
requested (where marks are collected) and keep them with the request by path.
Deferred captures (debug views, plain captures waiting for pipelines) collect
them in the frame their `Screenshot` is spawned.

**B02 · medium · A rejected `physics` capture leaves the cameras reordered**
[probe]

**Location:** `src/brp/screenshot.rs:255` (`LastCaptureParams` written),
`:263` (`begin_camera_capture`), `:302` (`physics_debug::begin_capture(world,
path)?` — the first point that can reject).

`screenshot_start_method` says "Everything is validated before the world is
touched: a rejected request changes nothing." The physics view's availability
check runs after the camera capture is set up.

Probe: `headless --render` built with `physics_debug` (no avian in the app):

```
game/screenshot {"camera":4294966807,"debug_view":"physics"}
  → error: debug_view "physics" draws the game's own avian3d debug renderer, …
game/cameras → 4294966817 order 900001, 4294966807 main_camera order 900000
```

They are restored only by the next capture that succeeds (its
`ScreenshotCaptured` runs `restore_camera_order`).

**Impact:** in a window, a host with more cameras on the target (minimap,
split screen) has them switched off until the next successful capture; with
none to follow, for good. The stale `LastCaptureParams` also points at a file
that will never exist.

**Fix direction:** check the physics view's availability with the other
checks, before anything is written.

**B03 · medium · A second deferred capture drops the first** [probe]

**Location:** `src/brp/physics_debug.rs:146` (`insert_resource(PendingPhysicsCapture
{ path, … })`), `src/brp/render_debug.rs:98` (`PendingDebugView`), `:120`
(`PendingWireframeCapture`), `src/brp/screenshot.rs` `PendingPlainCapture`.

Each deferred capture kind is one resource. A second request replaces it,
path and all. The first capture is never taken.

Probe: `physics_3d --offscreen`, two `game/screenshot {"debug_view":"physics"}`
back to back, polled five seconds later:

```
…-first.png:  {"result":{"path":…,"ready":false}}
…-second.png: {"result":{"alignment":{"capture_size":[1280,800],…
ls: 1797380441461-second.json 1797380441461-second.png
```

**Impact:** an agent (or two MCP sessions) asking for two views in a row waits
on the first until the tool's poll times out, and is told nothing about why.

**Fix direction:** refuse a deferred capture while one is pending, with an
error naming the pending path (the agent polls it, then asks again). Queuing
was considered and rejected: a debug view changes the game's render settings
for its frames, and two interleaved ones would need their own restore order.

### Build

**B04 · low · `build.rs` recompiles the crate whenever git touches the index
or a ref** [probe]

**Location:** `build.rs:31–40` (`rerun-if-changed` on `HEAD`, the whole
`refs` directory, `packed-refs` and `index`).

Probe: `touch .git/index; cargo build --lib -v`:

```
Dirty bevy_mcp_harness v0.4.0 (…): the file `.git/index` has changed
Compiling bevy_mcp_harness v0.4.0 (…)
```

`git status` refreshes the index, `git add`/`commit` write it, and `git fetch`
writes refs. Every one recompiles the crate and relinks everything that uses
it. Crates.io users are not affected (the package has no `.git`); anyone
building from a checkout or a path dependency is.

**Fix direction:** the index matters only when `HEAD` carries the release tag
(otherwise the answer is `<unreleased>` whatever the files are). Watch `HEAD`,
the branch it points at, `refs/tags` and `packed-refs` always, and the index
only when tagged.

**B05 · low · `.cargo_vcs_info.json` is also written for a dirty package**
[code]

**Location:** `build.rs:18`.

`cargo package --allow-dirty` writes the file with `"dirty": true`; such a
build reports itself as the release.

**Fix direction:** read the file and treat `"dirty": true` as unreleased.

### Release

**B06 · release · The version is still 0.4.0** [code]

`Cargo.toml` `version = "0.4.0"`. Since 0.4.0, MCP calls with undeclared
arguments are rejected (previously ignored), annotation text renders in a
different font and width, and `McpHarnessConfig` (public fields, not
`#[non_exhaustive]`) gained fields. That is 0.5.0.

**B07 · release · The CHANGELOG's "Unreleased" needs its 0.5.0 heading** [code]

**B08 · release · README: compatibility table and "Status" are stale** [code]

The Bevy compatibility table has no row for the next release. "Status" says
"Some tools above are on `main` and not yet in a release: `type_text`,
`find_entities` / `inspect` / `set_value`, `time_control` and `step_frames`".
That list is incomplete (annotate, `utc_now`, `logs`, `plan_check`, …) and
false after the release.

**B09 · release · The release needs the `v0.5.0` tag on its commit** [code]

`build.rs` reports a checkout's version only at the `v<version>` tag. Without
the tag, every checkout build of the released commit says `<unreleased>`.

### Records

**B10 · records · Small inaccuracies** [code]

- `src/woff2.rs:12–14`: "the output is bounded by the header's declared size".
  The bound is `MAX_SFNT_SIZE` (64 MiB); `totalSfntSize` is checked against it
  but not against the output.
- `src/mcp/mod.rs:2014`: `call_tool` clones the whole argument map for the
  unknown-argument check. That includes an annotate SVG of up to
  `MAX_SVG_BYTES`, on every call; a borrow suffices.
- `Cargo.toml` has no `rust-version`. The code uses let-chains (Rust 1.88);
  older toolchains get a syntax error instead of cargo's version message.

## Withdrawn

**README images on crates.io.** I first assumed crates.io rewrites relative
images to `raw.githubusercontent.com`, which serves Git LFS pointers (checked:
`200 text/plain`, 131 bytes, `version https://git-lfs.github.com/spec/v1`).
bevy_markup's crates.io README (same LFS setup) showed otherwise: crates.io
writes `https://github.com/<repo>/raw/HEAD/<path>`, which follows LFS
(`200 image/png 644014` for ours). No change needed.

## Checked, no finding

- **WOFF2 decoder:** every read through the bounds-checked `Cursor`; table
  lengths summed in `u64` against the decompressed size; decompression
  capped; the sfnt header arithmetic stays in `u16` for ≤ 4095 tables. The
  property test and the fuzz branch cover arbitrary, cut and flipped input.
- **`game/annotate` path:** `capture_path` accepts only a `.png` whose parent
  is the screenshots directory (`dir/../x.png` has parent `dir/..`).
- **`unknown_arguments`:** checks against the full router (an unlisted tool's
  own arguments are never rejected), skips schemas it can't read exactly, and
  computes one edit distance (first unknown name × short declared names).
- **The physics view's restore:** written with `bypass_change_detection`
  (unit-tested), restored on `ScreenshotCaptured`, and verified live earlier
  (collider gizmos in the physics capture; none in the plain capture after it:
  7048 cyan pixels against 0).
- **Panics:** the only non-test `expect` (`screenshot.rs:113`) follows the
  `contains_resource` check it names.

## Feature proposals

**F01 · `annotate {"stamp": true}`.** The playtest skill requires a two-line
provenance plate on every annotated image, and the agent builds it by hand:
a plate sized by character count, two `<text>` rows, bold, a corner clear of
the HUD. The harness knows every part except the model and the commit. A
`stamp` argument (`{"model": …, "commit": …, "corner"?: …}`) would draw it
the same way every time.

**F02 · State at capture time.** With B01 fixed, `state` (the `game/state`
payload) can be recorded with the entity and UI tables, so a capture's record
says what the game was in that frame.

Not proposed: deleting old captures automatically. The screenshots directory
is the record of past sessions; what to delete is the user's call.

## Triage

1. **B01** — annotations' central promise.
2. **B02, B03** — silent failures an agent can't diagnose.
3. **B04, B05** — build friction and a wrong label.
4. **B06–B09** — the release commit.
5. **B10**, F01, F02.

## Filed

No bug reports were filed; the findings were fixed in the session that wrote
this report. CHANGELOG 0.5.0 maps each fix to its finding id.

## Fix disposition — 2026-12-16

**Fixed and verified live:**

- **B01:** every capture goes through `spawn_capture`, which records `frame`,
  `state`, `entities` and `ui` (`CaptureRecords`); the poll and the sidecar serve
  that. The deferred runners moved from `Update` to `Last`, so the record and the
  render see the same propagated frame. `arena_2d`, running with D held, three
  captures: table x 724–763 / pixels 724–763 (frame 60), 873–912 / 873–912
  (frame 71), 1003–1042 / 1003–1043 (frame 81, the last column anti-aliased).
  Test: `a_capture_serves_the_tables_of_its_own_frame`.
- **B02:** the physics view's and an overlay's checks run before anything is
  written. `headless --render` with `physics_debug`: after the refusal, cameras
  `[(None, active, 2), (main_camera, active, 1)]`, and the next capture starts.
  Test: `a_rejected_physics_capture_changes_nothing` (CI's physics step now runs
  the `physics` filter).
- **B03:** `CaptureInFlight`, one capture at a time; a request meanwhile is
  refused with `another capture is in progress (<first path>)`, and the MCP
  `capture` retries on it. `physics_3d`: back-to-back BRP requests → the second
  refused, the first written. Two MCP sessions at once → both captures served
  (the second about 0.9 s later), each with its collider gizmos (3409 cyan px), and the
  plain capture after them with none. Test: `one_capture_at_a_time`.
- **B04:** `touch .git/index; git status; cargo build -v` → `Fresh
  bevy_mcp_harness`.
- **B05:** `cargo package --allow-dirty` (`"dirty": true`) → the verify build
  reports `<unreleased>`.

**Fixed (release):** B06 `version = "0.5.0"`; B07 CHANGELOG `[0.5.0] -
2026-12-16` with an empty `[Unreleased]` and compare links, plus the missing
entry for the unknown-argument rejection (breaking); B08 compatibility row and
"Status" paragraph. **B09** is the tag on the release commit, for the person
releasing (`git tag v0.5.0` on the commit that is published).

**B10:** the WOFF2 comment states the real bound; `call_tool` borrows the
arguments; `rust-version = "1.97.1"` — Bevy 0.20's own minimum, which is above
the let-chains floor named in the finding.

**F01:** `annotate {"stamp": {"model", "commit", "corner"?}}`
(`annotate::stamp_svg`), with properties in `tests/annotate.rs` (corner,
width arithmetic, escaping, the allowlist; the text fits its plate per the
renderer's own overflow check), a `fuzz::pure_target` branch, and a
`tests/network.rs` check over MCP. Live on `physics_3d`: the plate top-right,
`annotated by Claude Opus 5.5 at 444a538+dirty` / `2026-12-16 00:33 UTC ·
bevy_mcp_harness <unreleased>`. The playtest skill and the tool description
use it; drawing by hand stays documented.

**F02:** `state` is part of the frame record (B01).

Not done, by decision: automatic deletion of old captures.
