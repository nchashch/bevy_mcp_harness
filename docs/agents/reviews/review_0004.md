# review_0004 — Agent ergonomics of the MCP surface 2026-12-24 (the crate at `ca29359`)

| field | value |
|---|---|
| ID | review_0004 |
| Date | 2026-12-24 |
| Commit reviewed | `ca29359130756ba6b89ebf8337b741cebb3db2ee` (0.5.0 plus unpushed commits on `main`) |
| Scope | The MCP tool surface as an agent meets it: the server's instructions, `tools/list`, every core tool and the `checks`, `time`, `world`, `scene` and `report` groups, their errors, the bundled guides, and what a run folder records when an agent ends the game. |
| Method | One session, as an agent with no harness-internal knowledge beyond the server's own instructions. Ran `menu_ui --offscreen` and `arena_2d --offscreen` with a fixed token and drove them over Streamable HTTP (a small session-keeping client: the client's `.mcp.json` has no token header, so it can't connect natively). menu_ui: Settings → name → Level 7 → Fullscreen → `game_assert` → New Game → Escape → Paused → Resume. arena_2d: pause, `entities_on_screen`, `step_frames` with `hold_keys` + `until` + `record` + `screenshot` to collect the coin above the player, `annotate`, deliberate bad calls. Then `pkill` (the guide's teardown) and a read of the run folder. |
| Focus | Ergonomics for AI agents: simplification, consistency, missing surfaces |
| Result | 13 findings (`D01`–`D13`): 3 high, 5 medium, 5 low; 4 feature proposals (`G01`–`G04`, from the user's selection) |
| Changes | This report only |
| Discovery agent | Claude Code session, `claude-opus-5-5` |
| Machine | Arch Linux (kernel 7.3.9), NVIDIA (Vulkan), bevy 0.20.1, bevy_markup 0.10.0 |

## Coverage — read this first

**Probed** ([probe], call and answer quoted): every finding below.

**Not covered:** `click_entity`, `aim_at`, `cameras` (no 3D example run), `gamepad_input`,
`input_sequence`, the `human` group, `--no-render`, a windowed run, a second concurrent
session, `tools/list_changed` handling in a real client.

## Summary

The core loop works. The server's instructions are a good map (identify, then look, act,
wait; the groups). `click_node` returns the UI after the click and `ui_tree` re-reads as
`unchanged` or a diff, so the menu flow (Settings → type a name → Level 7 → Fullscreen)
took about ten calls, and one `game_assert` confirmed all three values. `step_frames` is
excellent: one call held W until `Score >= 1`, recorded the player's y every frame and
returned the screenshot. Most errors suggest the fix (`"Time"` → "similar: `Time<Virtual>`";
`annotate` lists its arguments).

What gets in the way:

- The BRP layer leaks into the MCP surface (D01): names, error prefixes, and `plan_check`,
  which can't check an MCP call at all (D02).
- An agent can't end the game, and the documented teardown (`pkill`) leaves the run
  unfinished: `run.json` never gets its end, kind or participants (D03).
- Traps that cost a call each time: keys stay held (D04), `wait_until` on a paused game just
  times out (D05).
- Missing shortcuts: no click position inside an element (D06), scrolled-out rows invisible
  and no scroll-into-view (D07), no field clear (D08).

## Findings

### Consistency

**D01 · high · BRP method names leak into the MCP surface** [probe]

ADR 0020 makes MCP the only door, and an agent only ever sees tool names. Yet:

- Tool descriptions name BRP methods: `click_node`'s `entity` is "as `game/ui` dumps it",
  its `rect` "as a previous `game/ui` dump reported it".
- `wait_until` takes `source: "game_ui"` where the tool is `ui_tree`; `"game_state"`
  happens to match.
- Errors are prefixed with the method: `error from game/keyboard: {"code":-32602,…}`,
  `error from game/time: …`, `error from game/inspect: …` (a JSON-RPC error object inside
  the tool's text).
- The playtest guide's flow summary (§10) says `game/client_info`, `game/ui` + `game/state`,
  `{prefix}/plan_check` (`"game/plan_check"`), `game/gamepad`/`game/keyboard`/`game/mouse`.

**Impact:** an agent learns two vocabularies and has to map between them; the guide's
recipes name things the agent cannot call.

**Fix direction:** every user-facing string speaks tool names; errors from a proxied method
are the method's message alone (`unknown key "Esc": …`); `wait_until` takes `ui_tree` as the
source (keeping `game_ui` as an alias); the guide's flow uses tool names.

**D02 · high · `plan_check` checks BRP methods, not MCP calls** [probe]

```
plan_check {"calls":[{"tool":"click_node","arguments":{"text_contains":"Back"}}, …]}
→ {"all_ok":false,"calls":[{"call":"","ok":false,"reason":"unknown method (registered:
   [\"game/annotate\", …22 names…])"}, …]}
```

Its schema asks for "BRP method names (`"game/trigger"`) or `{method, params}`". An MCP
agent has no way to name `click_node`, `type_text` or `wait_until`, which are composed in the
MCP layer and have no method. The answer lists 22 internal names and an empty `"call":""`.

**Fix direction:** take `{tool, arguments}` (the shape `step_frames`' `inputs` use), validate
the arguments against the tool's own schema (unknown arguments, missing required ones, wrong
types), then apply the tool's declared preconditions (rendering, a group not listed, an
identity). Keep BRP names out of the answer. (G04.)

**D03 · high · An agent can't end the game, and ending it from outside loses the run's ending** [probe]

There is no tool to quit. The playtest guide's teardown is `pkill -x`. The harness installs
no signal handler, so SIGTERM/SIGINT end the process without `AppExit`. After `pkill`, both
runs' `run.json` read `"ended_utc": null, "exit": null, "kind": null, "participants": null,
"summary": null`, so the ADR 0023 run kind and participants are never written for the most
common agent run.

**Fix direction:** an `exit_game` tool (`AppExit::Success`, or an error code) that answers
before the app goes; SIGTERM/SIGINT write `AppExit` so the normal end-of-run path runs (a
second signal kills at once); the guide's teardown calls `exit_game` first. (G01.)

### Traps

**D04 · medium · `keyboard_input` holds a key until a second call releases it** [probe]

`keyboard_input {"key":"Escape"}` pressed Escape and left it held (by design: "level-triggered
like a real key"). Every key press an agent means as a tap is two calls, and forgetting the
release leaves a key down for the rest of the session (a held Shift corrupts later typing).
`input_sequence` and `step_frames`' `inputs` have the same shape.

**Fix direction:** `tap: true` (press, hold a few frames, release) on `keyboard_input`, and the
same for mouse and gamepad buttons, accepted everywhere an input step is (G03).

**D05 · medium · `wait_until` on a paused game times out silently** [probe]

`step_frames` ends paused. A later `wait_until {"source":"game_state",…}` polls a game whose
virtual clock doesn't move and answers `{"met":false,"attempts":4,…}` with no hint why.

**Fix direction:** when the game is paused and the condition isn't met, say so in the answer
(`"paused": true` and a note: resume with `time_control`, or pass `max_frames` to step).

### Missing shortcuts

**D06 · medium · `click_node` clicks only an element's center** [probe]

A slider is set by where it's clicked; `click_node {"text_contains":"volume_slider"}` hits
the center (50 stays 50). Setting 80 needs `ui_tree` for the rect, arithmetic, then
`mouse_input` move/press/release: four calls.

**Fix direction:** `at: [fx, fy]`, a position inside the element as fractions of its rect
(default `[0.5, 0.5]`). (G02.)

**D07 · medium · Scrolled-out rows are invisible, and nothing scrolls a row into view** [probe]

`ui_tree` lists only what's visible (by design: what you can click). An agent can't learn that
"Level 7" exists below the fold, or how far it is. `mouse_input wheel y:-3` over the list
jumped from Levels 1–5 to 10–15 (3 lines = ~9 rows); a second wheel back was needed, and
`click_node {"text_contains":"Level 7"}` failed meanwhile with "no clickable node".

**Fix direction:** `click_node {"scroll_into_view": true}`: when the match is inside a
`ScrollPosition` ancestor but scrolled out (or clipped), wheel that ancestor with real input
(so recordings replay) until the match is fully visible, then click. Its failure names the
scroll container and the match's offset. (G02.) Later: `ui_tree {"include_hidden": true}`
listing scrolled-out rows as `scrolled_out: "above" | "below"`.

**D08 · low · Clearing a text field needs its length in Backspaces** [probe]

The menu README's own recipe is `type_text {"text":"\b\b\b\b\b\bBob 7!"}`: six Backspaces for
"Player". An agent has to read the value first and count.

**Fix direction:** `type_text {"clear": true}`: select all (Ctrl+A) and delete before typing,
as a person would; real input, so it replays. Fields that don't support select-all fall back
to End + Backspace × the field's length when `ui_tree` knows it.

**D13 · low · `click_node` and "then wait" are two calls** [probe]

Every state-changing click (Back, New Game, Resume) was followed by a `wait_until`.

**Fix direction:** `click_node {"wait_for": {…}}` taking `wait_until`'s condition; the answer
carries the wait's result. (G02.)

### Identity and errors

**D09 · medium · Entity ids come in three forms** [probe]

Tools use raw `to_bits` numbers (`4294966826`); logs use Bevy's `477v0`; and
`inspect {"entity":123}` answers "no entity 4294967172v0", neither what was sent nor what
`ui_tree` shows.

**Fix direction:** errors echo the id as the agent gave it (and its `NvG` form). Longer term,
one form everywhere (bits in JSON, `NvG` as a display alias accepted on input).

**D10 · low · Argument errors come back two ways** [probe]

`click_node` with two selectors and `annotate` with an unknown argument answer with a JSON-RPC
error (`-32602`); other bad calls answer with a tool result marked `isError`. MCP prefers the
tool result for errors the model should correct: some clients don't show protocol errors to the
model at all.

**Fix direction:** argument validation failures inside a tool become `isError` results.

**D11 · low · An unknown key name answers with 1.6 KB of key names** [probe]

`keyboard_input {"key":"Esc"}` lists every `KeyCode` variant.

**Fix direction:** "did you mean `Escape`?" (common aliases: Esc, Ctrl, Shift, Alt, Return,
Up/Down/Left/Right, single letters and digits) plus the naming pattern (`KeyA`, `Digit1`,
`ArrowUp`, `ShiftLeft`).

### Smaller

**D12 · low · Grab bag** [probe]

- Screenshot marks are unreadable at `max_dimension: 800` (the labels don't scale with the
  downscale) and numbered back to front (Back is 1, the name field 9).
- `initialize` answers `serverInfo: {"name":"rmcp","version":"3.15.0"}`: the SDK, not the
  harness or the game.
- `inspect` prints, per unserializable component, a paragraph ("… did not register the
  `ReflectSerialize` … `register_type_data` …").
- `find_entities {}` dumps every entity id with no names; a summary would be more useful.
- The `playtest` guide is 89 KB and ends in "12. prototype_19 specifics" in a generic guide.
- The examples' `game_build` (commit, crate, version) is all null: they don't show what a game
  should set.
- After `click_node` on a button that changes the screen, the pointer stays where it clicked
  and hovers whatever the next screen puts there (Level 3 after Settings). Realistic, but
  worth a line in the guide.

## Feature proposals (the user's selection)

**G01 · `exit_game`** — D03.

**G02 · `click_node` with `at`, `scroll_into_view` and `wait_for`** — D06, D07, D13: one call
for click-somewhere-in-it, reach-it-in-a-list and click-then-wait.

**G03 · A tap input step everywhere** — D04: `tap` on `keyboard_input`, `mouse_input` buttons
and `gamepad_input` buttons, and in `input_sequence` and `step_frames`' `inputs`.

**G04 · `plan_check` over MCP tool calls** — D02: `{tool, arguments}`, arguments validated
against each tool's schema.

## Triage

| ID | Severity | Plan |
|---|---|---|
| D01 | high | fix |
| D02 | high | fix (G04) |
| D03 | high | fix (G01 + signals) |
| D04 | medium | fix (G03) |
| D05 | medium | fix |
| D06 | medium | fix (G02) |
| D07 | medium | fix (G02); `include_hidden` later |
| D08 | low | fix |
| D09 | medium | fix the echo; one form later |
| D10 | low | fix |
| D11 | low | fix |
| D12 | low | serverInfo, inspect, marks order; the rest noted |
| D13 | low | fix (G02) |
