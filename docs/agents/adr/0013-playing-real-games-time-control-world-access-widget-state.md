# 13. Playing real games: time control, world access, widget state, and owning `Interaction` offscreen

Date: 2026-12-15

## Status

Accepted — implemented: `game/time` + `step_frames` (`src/brp/time.rs`), `game/find` /
`game/inspect` / `game/set` (`src/brp/world.rs`), `game/type`, widget state and clipping in
`game/ui`, `headless::drive_offscreen_interaction` (now `drive_pointer_interaction`, which
covers windows too), and the three demo games played by `tests/demos.rs`.

## Context

The harness was built against one game (prototype_19) and one example with a single button.
To find out what an agent hits on other game shapes, three small games were built and played
through the MCP tools: a menu-heavy app (classic and widget buttons, a text field, a slider, a
checkbox, a scrolling list), a real-time 2D arena with no state hook, and a first-person 3D
room. The agent could not finish basic tasks in any of them:

- **Classic buttons were dead.** `Button` + `Interaction` — the pattern most existing bevy
  menus use — never fired on the offscreen target, because upstream `ui_focus_system` only
  updates `Interaction` for window cameras. `click_node` still answered `clicked: true`.
- **Clicks landed on the wrong thing.** `game/ui` reported layout rects, so a list row scrolled
  out of view looked clickable; clicking "Level 7" pressed the "Back" button drawn at that
  spot. Nothing checked what was actually under the pointer.
- **Widgets were opaque.** A text field's contents, a slider's value and a checkbox's state
  existed only as pixels; checkboxes and sliders weren't even `clickable`.
- **Typing was broken.** Shift was ignored, punctuation produced no text, and there was no
  way to type a string short of one `keyboard_input` per key.
- **The world was invisible to an MCP-only agent.** Without a host `game/state` hook, the
  arena's score and positions were out of reach (BRP's `world.*` needs full type paths and
  is not an MCP tool).
- **Real time won.** Between a screenshot and the agent's reaction the enemies moved;
  there was no pause and no way to advance by a known amount.

## Decision

1. **The harness owns `Interaction` on its offscreen target.** A `PreUpdate` system after
   `UiSystems::Focus` re-derives it from the agent pointer and mocked left button with
   upstream's rules (top-down `UiStack`, `FocusPolicy`, clip-aware hit test, `Pressed` held
   until release). Unchanged values keep their change tick, so `Changed<Interaction>` sees
   real transitions only. This reverses the earlier rule "don't synthesize `interaction`":
   reporting `Idle` was honest, but it left every classic menu unplayable, and the fix is to
   give the game the input it would get from a window, not to fake the dump.
2. **`game/ui` reports what is visible and what widgets hold.** Rects are cut by
   `CalculatedClip` and the frame; fully clipped nodes are dropped. State comes from the
   widgets' own components (`AccessibilityNode` role and numeric value, `EditableText`,
   `Checkable`/`Checked`, `InputFocus`, `Name`) — no new host hook. `click_node` re-reads the
   UI after moving and refuses to press when its target isn't hovered.
3. **Typing is a first-class action.** A US layout table with Shift; `game/type` sends a
   string as ordered key messages in one frame.
4. **Reflected world access by short names**, as three MCP tools that proxy to BRP methods
   (`find`, `inspect`, `set`). They reuse `bevy_remote`'s reflection serializers and mutate
   handlers; the harness only resolves names and validates ids first (the built-in mutate
   panics on a missing entity). Unreflected types stay invisible by design: the fix is two
   derive lines in the game, and the demo shows them.
5. **Time control through `Time<Virtual>`**, not a custom schedule runner. Pause, speed, and
   `step` — which swaps `TimeUpdateStrategy` to a fixed `ManualDuration` for N frames, then
   pauses and restores the previous strategy. Frames keep running while paused (UI, input,
   rendering), so the agent can still look and act; only game time stops. A step is exact
   (30 × 10 ms = 0.3 s of `elapsed`), which makes a run reproducible, TAS-style.
6. **The demo games are fixtures, not samples.** `tests/demos.rs` builds and plays each over
   MCP, render-less, checking every step against the game's state. The walkthroughs in their
   doc comments are what the test does.

## Consequences

- Classic and widget UIs both work headless; `interaction` is meaningful offscreen.
- An agent can play a real-time game deterministically and set up situations directly
  (`set_value`) instead of playing to them.
- Systems reading wall-clock time (`Time<Real>`) aren't paused by `game/time`; `FixedUpdate`
  follows virtual time and is.
- Only one slider-value / checkbox convention is understood: the `bevy_ui_widgets` one.
  Third-party widget crates show up as plain nodes unless they set an accessibility role or
  the host supplies `clickable`.
- Playing the games found two more harness bugs fixed alongside: the first screenshot of a
  3D scene was taken before its shaders compiled, and render-less hosts couldn't focus a
  text field by clicking (bevy's click-to-focus needs a primary `Window` entity, which the
  harness now spawns for owned offscreen hosts that have none).
