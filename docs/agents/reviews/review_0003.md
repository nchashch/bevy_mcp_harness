# review_0003 — Playtest overlay review 2026-12-24 (the crate at `31afeaf`)

| field | value |
|---|---|
| ID | review_0003 |
| Date | 2026-12-24 |
| Commit reviewed | `31afeaf0ab23ce6b0312434434913f84efdfc129` (0.5.0 plus 38 commits on `main`, the last 5 not pushed) |
| Scope | The playtest overlay as a whole (`src/overlay/`: controls, Keys, Display, Runs view, capture modal, note editor, rename box, agent panel), with the most attention on the newest work: pixel-exact picking on every view, outlines, the Display section, Markdown component values, zoom. Its run-folder reads (`src/run/list.rs`, `summary.rs`). The full test suite under the `playtest` feature set. |
| Method | One session. Read the overlay modules and templates. Ran the whole suite with `--features playtest,fuzzing`. Probed `quest_3d --offscreen` over MCP: the overlay opened, a Capture taken, the Runs view, the capture modal, picks, Ctrl+wheel zoom and the note editor driven with mouse and key mocks, and screenshotted. Overlays are hidden in captures, so the probe build ran from a throwaway worktree with that one check behind an env var. |
| Focus | Code, UI/UX design, anything else |
| Result | 10 findings (`C01`–`C10`): 3 medium, 6 low, 1 test/CI; 8 UX notes (`U1`–`U8`); 3 feature proposals (`F01`–`F03`), F01 from the user |
| Changes | This report only |
| Discovery agent | Claude Code session, `claude-opus-5-5` |
| Machine | Arch Linux (kernel 7.3.9), rustc 1.99.1 (58cf8f9c3 2026-10-13), bevy 0.20.1, bevy_markup 0.10.0 |

## Coverage — read this first

**Probed** ([probe], output or screenshot described): C03, C04, C09, U1–U8.

**Read** ([code]): `src/overlay/mod.rs`, `dialogs.rs`, `display.rs`, `markdown.rs`,
`runs.rs`, `runs/modal.rs`, the start of `bindings.rs`, every overlay template
and the head of `overlay.css`, `src/run/list.rs` and `summary.rs` (the parts the
Runs view calls), and bevy_markup's `RemSize` sync (`src/build/mod.rs`).

**Not covered:** `scroll.rs`; most of `bindings.rs` (the capture state machine);
the recorder and replay; `src/brp/` and `src/mcp/` beyond the two failing tests;
fuzzing or mutation runs; a windowed run (only `--offscreen`); a gamepad; HiDPI.

## Validation

| Command | Result |
|---|---|
| `cargo test --lib --features overlay,render_debug -- overlay ids` | 49 passed |
| `cargo clippy --all-targets --features overlay,render_debug,fuzzing -- -D warnings` | clean |
| `cargo test --no-fail-fast --all-targets --features playtest,fuzzing` | **2 failed** (C09); lib 148 passed, every other binary passed |
| CI on `f5571ba` (the last pushed commit) | green (`gh run list`) |

## Summary

The overlay hangs together. In the probe, every flow worked:

- Capture took all five views.
- The Runs view listed them.
- The modal picked pixel-exactly and outlined the goblin through its halo.
- Zoom kept the goblin under the pointer.
- The editor previewed Markdown and entity links.

The agent's panel can't name an overlay action (its `harness:` names are renamed), and notes render raw HTML as text.

The real defects are where the overlay touches the game it is supposed to leave alone:

- **C01:** the overlay's stylesheet resets Bevy's global `RemSize`, so it resizes any rem-based game UI.
- **C02:** typed keys and gamepad buttons still reach the game while the overlay is open.

The largest UX gap is hierarchy (**C03**). A click on part of a model picks an unnamed child mesh, labelled with its raw entity bits ("entity 4294966755"), and the note is then "about" that id. The user's outliner proposal (F01) is the natural fix.

The suite is red under `playtest` (C09), but only because of two test assumptions. CI never builds the overlay's or the recorder's tests, so nothing on CI would notice.

## Findings

### The overlay and the game

**C01 · medium · The overlay sets Bevy's global `RemSize`** [code]

**Location:** `src/overlay/overlay.css:1–4` (`html { font-size: 14px }`), scaled
by `display.rs` (`scale_css`: UI size × text size); bevy_markup 0.10
`src/build/mod.rs:789–791` (`commands.insert_resource(RemSize(root_size))`).

bevy_markup syncs `RemSize` (one resource for the whole app) to each UI's
root `font-size` on every build. When the overlay opens, `RemSize` becomes
14 px × the overlay's sizes (Bevy's default is 16). Closing the overlay doesn't restore it.

**Impact:** every `Val::Rem` in the game's own UI resizes when the
overlay opens or the person changes the Display sizes, and stays resized.
Captures taken with the overlay show the game at a size it never has otherwise.
A game that uses bevy_markup with another root size fights the overlay on every rebuild.
This is AGENTS.md's "`RemSize` is global" gotcha in bevy_markup, now hit by the harness.

**Fix direction:** keep the overlay out of `RemSize`. One way is a bevy_markup option
not to sync it (per `HtmlUi` or global), used by the harness. Another is for the
harness to save `RemSize` before the overlay builds and restore it every frame
after `HtmlUiSystems::Build`. The first fixes it for every bevy_markup user; it
needs a bevy_markup change and an ADR there.

**C02 · medium · Logical keys and gamepads reach the game while the overlay is open** [code]

**Location:** `src/overlay/mod.rs:566–575` (`isolate_input`: `ButtonInput<KeyCode>`
and `ButtonInput<MouseButton>` only); `open()` (`:723–760`) releases held keys
and mouse buttons, not gamepad buttons.

`ButtonInput<Key>` (logical keys) is left alone. The capture modal, the
editor and the zoom rely on that to read Ctrl and Shift. Gamepad button and axis state is
not touched at all. A game that reads `ButtonInput<Key>`, or the gamepad (a Start
button that opens its pause menu, a menu navigated with the D-pad), still gets
everything the person types into a note and every pad press. Virtual time is paused, but
input-driven state changes don't need time.

**Fix direction:** keep a private copy of `ButtonInput<Key>` for the overlay's
own reads (filled before `isolate_input` empties it), then reset the game's
`ButtonInput<Key>` and `ButtonInput<GamepadButton>` / `Gamepad` state while open.
`open()` should also release held gamepad buttons. Test with a game system that
counts logical-key and pad presses while the overlay is open.

### The capture modal

**C03 · medium (UX) · A click on part of a model picks an unnamed child mesh** [probe]

**Location:** `src/overlay/runs/modal.rs` `picks_at` (the ids row's entity as the
first pick), `label_of` (`entity <bits>` fallback); `about()`/`names()`
(the editor's title).

Probe: `quest_3d`, a Capture of the castle path. A click on goblin_1's body
picks `goblin_1 (1180 px in view)`. A click on its head picks
`entity 4294966755 (437 px in view)`. Its values are listed as
"entity 4294966755 — from goblin_1". The editor's title is
"Note on entity 4294966755 in the capture …", and the note's `about` names
that id. The ears belong to neither outline. Most scenes are glTF hierarchies whose
meshes are unnamed children, so most clicks land on a mesh that means nothing to the person.
The id is the raw `to_bits` value, not Bevy's `index v generation` form.

**Fix direction:** label a child by its nearest named ancestor
("goblin_1 › mesh"). Let a click pick that ancestor by default, with Alt+click or "click
again" going down to the mesh, and outline the ancestor's whole subtree (the
union of its descendants' ids rows). Print unnamed entities as `index v gen`.
F01 gives the person the tree to move along.

**C04 · low · Shape outlines grow with the zoom; box outlines don't** [probe]

**Location:** `modal.rs` `update_marks`: the outline image is drawn at the decoded
size (`loaded.shown`) and stretched over the image node at 100 %.

At 244 % the 3 px band and its 2 px halo became about 7 px and blocky, with the halo's
pixel steps visible. Box marks are `Outline`s in logical px and stay 3 px.
At 8× a shape's outline is 24 px and covers small picks. The outline is also redrawn on the main
thread at the decoded size (window width) for every change of picks.

**Fix direction:** draw the outline image at the image node's on-screen size
for the current zoom (at most the window's), or divide the thickness by the
zoom. Make the redraw a task, like the decode.

**C05 · low · Zoom upsamples a window-width copy** [code]

**Location:** `modal.rs` `enlarge` (decoded at `window.physical_width()`), `decode`.

The capture is decoded at the window's width and drawn with linear filtering,
so a zoom beyond about 1× of the room adds blur, not detail. A 1280-px capture in a
856-px room already loses a third of its pixels at 100 %. The zoom's purpose,
looking closely at what a capture shows, works only up to the room's size.

**Fix direction:** F03.

### The Runs view

**C06 · low · The Runs view reads a file from disk every frame** [code]

**Location:** `src/overlay/runs.rs:1011` (`context_value` → `replay_blocker`,
`:745–772`: `std::fs::read(recording/session.json)` and a JSON parse), called
by `update_context` every `PostUpdate` while the view is open.

For a recorded run, the selected run's `session.json` is read and parsed every
frame. The same pass rebuilds the whole template context: up to 200 notes with
their rendered HTML, and captures × notes comparisons for the badges. It only then
compares it with the last one. On a slow or network disk the read is a stall
per frame while the game is paused.

**Fix direction:** compute the replay blocker when a run is selected (and on
Refresh or when the build hash arrives). Keep it in `RunsView`.

**C07 · low · The Runs view's folder reads block the main thread, and run folders are never pruned** [code]

**Location:** `runs.rs` `open_view`/`refresh` → `run::list::list_runs` (every run's
`run.json`, its notes file; `summary::summarize` for runs without a summary —
crashed ones), `select` (`read_notes`, `capture_files`), `modal.rs` `views_of`
(up to 12 sidecars of ≤ 16 MiB each, read when a note is added).

Every game start adds a folder under `mcp_harness/runs/`, and a quick capture
writes five or six full-size PNGs. Nothing removes old runs. After some weeks of
playtesting, opening Runs reads hundreds of folders on the main thread.

**Fix direction:** list the runs on a task (show the newest
first as they arrive), and read only `debug_view` from the neighbours' sidecars (or
cache it in `CaptureView`). Pruning stays the user's call (review_0002 declined
deleting captures automatically). A "Delete run" button, or a size line in the
header ("214 runs, 3.1 GB"), would make the growth visible.

### Bindings

**C08 · low · A bound mouse button or wheel takes the modal's gestures** [code]

**Location:** `src/overlay/mod.rs` `intercept` (`keys.button_taken`,
`keys.wheel_taken` apply while the overlay is open too); `modal.rs`
`drag_capture` (right or middle drag), `wheel_capture`.

`Mouse:Right`, `Mouse:Middle` and `Wheel:*` are bindable. Bound, a right-drag on a
zoomed capture toggles the overlay, or takes a quick capture, instead of panning.
A bound wheel direction scrolls and zooms nothing. Not probed.

**Fix direction:** while the pointer is over the overlay, let the overlay's own
gestures win over a binding that has no modifier, or refuse bindings that the
overlay uses itself (left is already refused).

### Records

**C09 · test/CI · The suite fails under `playtest`, and CI never runs it** [probe]

**Location:** `tests/brp_robustness.rs:30–54`
(`the_method_list_is_the_documented_surface`), `tests/network.rs:294`
(`mcp_tools_answer_wrong_typed_arguments`); `.github/workflows/ci.yml:88–105`
(tests and clippy with `fuzzing` and `physics_debug` only).

- The method-list test's `expected` is the default build's list. Under `record`/`overlay` it
  also has `game/note`, `game/notes`, `game/panel`.
- The tool test calls `wait_for_human {}`, which with `record` waits its default
  120 s for a note. The client's 30 s timeout fires (`reqwest … TimedOut`, the
  tool found by logging each call).

Both are test assumptions, not defects. But CI builds neither `overlay` nor
`record`, so the overlay's 49 tests and the recorder's tests only ever run
locally. Nothing on CI would notice if any of them broke.

**Fix direction:** make the expected list feature-aware, and give `wait_for_human` a
`timeout_ms` in the test. Add a CI step `cargo test --all-targets --features
playtest,fuzzing`; it needs the window-free feature set CI already uses, so check
`overlay`'s dependencies first.

**C10 · low · `wait_for_human`'s default wait is longer than many clients wait** [code]

**Location:** `src/mcp/play.rs:540` (default 120 s, at most 600 s, no progress
notifications).

An MCP client with a shorter request timeout gives up first and reports an error,
not `timed_out: true`. Not checked against specific clients.

**Fix direction:** send MCP progress notifications while waiting, or lower the
default and say in the tool description that the agent should call again.

## UX notes

Seen in the probe (1280×800, UI and text 100 %):

- **U1 · Capture names.** Thumbnails and the modal's title show raw stems
  (`1798069704949-human-plain`). One Capture's five views are five
  separate thumbnails, and "2 of 6" counts views, not Captures. Show
  "23:48:24 · plain" and group a Capture's views under one thumbnail. F02 moves
  the view choice into the modal.
- **U2 · Buttons that can't work look like buttons that can.** Replay on an
  unrecorded run and Pack on the running one look enabled; only the hint under them
  says why they don't work. Use the `.off` style the Display steppers already use.
- **U3 · "? frames"** for the running run: the current frame is known.
- **U4 · The modal's backdrop lets the Runs view show through.** At alpha 0.88
  the Runs text above and beside the capture is still legible, which is noise
  around the image. Use an opaque or near-opaque backdrop.
- **U5 · Links and code look alike in notes.** Inline code and entity links
  are both orange in the preview and in notes. Underline links, or give code a
  background.
- **U6 · Zoom is hidden.** The only clues are the footer hint and the level
  inside it. There are no +/−/Fit buttons, no keyboard Previous/Next (←/→), and
  no trackpad pinch (`PinchGesture`). A small zoom chip with Fit in the bar would
  make it discoverable.
- **U7 · The controls wrap their last button.** At 100 %, Close sits alone on a
  second row of the Playtest panel. A narrower label set or a 380-px panel would avoid it.
- **U8 · Long prose hints.** The modal's footer runs to four lines when zoomed
  ("Click something to pick exactly what is drawn there (again: what is behind
  it), Shift+click for more. Zoom 244 %: …"). Key–action pairs ("Click pick ·
  Shift+click add · Ctrl+wheel zoom · Esc close") read faster.

Code nit: `overlay.html` writes `data-with` JSON by hand
(`'{"action": "{{ row.id }}", …}'`), the pattern bevy_markup's docs warn
against. The values are the harness's own ids, so it is safe; `{{ {…} | json }}` is
the idiom.

## Feature proposals

**F01 · An outliner in the side panel (the user's request).** It would work like Blender's
outliner. When something is picked, the side panel shows its place in the
entity tree:

- its ancestors up to the root, the entity itself, and its children, expandable;
- each row with its name (else `index v gen`) and a marker for what it is
  (mesh, light, UI node, has kept values);
- hover outlines that row's entity in the capture, a click picks it, and picking a
  parent outlines its whole subtree.

In the capture itself, the rest of the picked entity's tree gets an outline of its
own (the user's addition). The pick keeps its saturated yellow band. The other members of its tree
(the ancestors up to the root, its siblings and descendants under that root) get a desaturated, thinner
band of the same hue, with the same dark halo. A pick then shows at a glance whether it is a
whole object or one part of a larger one. That tree outline is distinct from the
outliner's row highlight (hover in the side panel), which keeps its own colour, so
"picked", "part of the same tree" and "the row under the pointer" never look
alike. `crate::ids::outlines` already takes a colour per ids row, so the tree is one
more set of rows in the same image (C04's redraw applies).

Together they fix C03: the person sees the goblin, its head and ears as one thing and
picks the level they mean. Data:

- The sidecar's `components` map already holds each
  drawn entity's `name` and `ancestors`. The quest_3d probe had 130 entries for
  127 drawn entities, 26 of them named. That is enough for the drawn part of
  the tree.
- Siblings and children that draw nothing aren't recorded. A `hierarchy`
  table at capture time (`CaptureRecords`: entity → parent, name, kind; bounded,
  e.g. 4096 entities, ordered by depth) would complete it.
- The tree's rows can reuse the ids rows' pixel counts ("437 px").

**F02 · A Capture's views as tabs in the modal.** Plain, ids, depth, normals,
wireframe, physics as a row of tabs that switches the image and keeps the zoom, pan and
picks. They already share one frame and one ids map (`ids_for`). This replaces
Previous/Next through five near-identical files (U1).

**F03 · Full resolution when zoomed.** Decode the capture at its own size, on
the task as now, when the zoom passes the decoded size, and keep the window-width copy
for 100 %. Above 2× the capture's own pixels, sample nearest, so pixel-level
inspection shows pixels. Draw outlines at the shown size (C04).

## Triage

1. **C01, C02** — the overlay changes the game it is meant to observe.
2. **C03 + F01** — what a pick means; the person's main act in the modal.
3. **C09** — so CI would see the overlay break.
4. **C04, C05 + F03** — zoom that inspects.
5. **C06, C07** — main-thread reads; growth of run folders.
6. U1–U8, F02, C08, C10.

## Filed

No bug reports were filed; nothing was fixed in the session that wrote this
report.

## Fix disposition (2026-12-24)

Every finding, note and proposal was addressed in three commits after `407579b`:
`cf3dc39` (input and `RemSize`, the suite under `playtest`), `9208ea6` (the Runs view and
the modal's chrome), and the commit that adds this section (the hierarchy, zoom). Each fix
has a test that fails without it, checked by turning the fix off where noted.

| Item | Fix | Test |
|---|---|---|
| C01 | `restore_rem_size` after `HtmlUiSystems::Build`: a change in a frame where only overlay UIs were built (observed through `HtmlUiBuilt`/`HtmlUiRestyled`) is undone, as is one to exactly the overlay's root size. The first version matched the size alone and missed the frame where the overlay's sheet lags a Display change. | `the_overlay_leaves_the_games_rem_size_and_input_alone` (fails off: 15.4) |
| C02 | `isolate_late_input` empties `ButtonInput<Key>` and every `Gamepad` after focus dispatch, picking and bevy_markup's signals; the overlay keeps its own key state (`OverlayKeys`) and puts it back each open frame, so the text field and held modifiers work. | the same test (fails off: the game read `q`); Shift+click and Ctrl+wheel now held through `game/keyboard` |
| C03 | Unnamed entities labelled after their named owner (`goblin_1 › mesh 8v0`) or `entity 12v3`. A pick stays what is drawn (it is what the note's pixels and values are about); its owner is one click away in the outliner, which picks entities without a box too (`sidecar_row` falls back to `hierarchy`). | `parts_are_named_after_their_owner`, `a_click_picks_from_the_sidecar_smallest_first`, `an_ids_view_makes_picking_pixel_exact` |
| C04 | Outline images drawn at the image's on-screen size (≤ 4096 × 2304 px), redrawn on zoom. Kept on the main thread: the scan is bounded by the marked shapes' boxes. | `an_ids_view_…` (outline width = on-screen width) |
| C05, F03 | `sharpen`: zoomed past the decoded width, decoded again at the capture's own size (≤ 8192) on a task; ≥ 2 screen px per pixel samples nearest. | `a_zoomed_capture_is_decoded_at_its_own_size` (fails off), `an_ids_view_…` (sampler) |
| C06 | The replay blocker is computed on select and when the build hash arrives. | covered by the Runs view test's `replay_hint` |
| C07 | Run folders listed on a task with their sizes (per run, total); `debug_view` from the thumbnail task's sidecar read. No delete button: removing a run folder from the overlay is destructive enough to want its own design; the size line makes the growth visible. | `sizes_are_written_for_people_and_summed_from_the_files`, the Runs view test |
| C08 | A bound mouse button pressed over the open overlay is the overlay's, like the wheel already was. Bindings on Right/Middle stay allowed: they still act off the overlay. | `bindings` unit test |
| C09 | Feature-aware method list, `timeout_ms` for `wait_for_human` in the tool test, a CI `Playtest` step (clippy + tests with `fuzzing,playtest`). | the suite under `playtest` |
| C10 | MCP progress every 5 s with a `progressToken`, cancellation ends the wait, the description says to pass a shorter `timeout_ms` and call again. Default kept at 120 s. | `mcp_tools_answer_wrong_typed_arguments` |
| U1, F02 | A Capture's views are one thumbnail and tabs in the modal (picks, link mode, zoom, pan and outliner folds kept); "1 of n" and Previous/Next by Capture; unnamed captures labelled `18:13:20 · ids`. | `a_captures_views_are_one_group`, `an_ids_view_…`, the Runs view test |
| U2, U3 | `.off` on Replay/Pack when they can't act; the running run's frame count is this frame. | the Runs view test |
| U4–U8 | Opaque backdrop; links blue and underlined; − Fit + and ← →; the zoom buttons and Close in one non-wrapping group; a one-line hint. | `zoom_buttons_step_about_the_middle`, `an_ids_view_…` |
| nit | `data-with` from `json(k=v)`. (A map literal `{{ {"k": v} \| json }}` doesn't render in bevy_markup 0.10's engine, though its AGENTS.md shows one: to fix there.) | every overlay test |
| F01 | The outliner ("Hierarchy" in the side panel: the way to the pick opened, +/− folds, row click picks, row hover outlines cyan) and the tree outline (the rest of each pick's tree, 1 px thinner, desaturated yellow, under the picks). Captures record `hierarchy` (≤ 4096 entities). | `the_outliner_opens_the_path_to_the_selection`, `older_sidecars_give_the_tree_from_ancestors`, `captures_keep_the_trees_of_what_they_show`, `an_ids_view_…` (tree colour, hover colour, folding) |
