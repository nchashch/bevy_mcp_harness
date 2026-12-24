# 22. One input path; the recording is what an agent plays

Date: 2026-12-24

## Status

Accepted (decisions below; not built yet). Raised by the maintainer (2026-12-24) after every input kind became recordable
(`d004c4c`): "unify every kind of input handling in a single codepath, so human recording
and an agent producing a TAS-style input sequence work the same, and replaying a recording
and processing an agent's input file work the same … have the `.jsonl` recording be the
thing the agent produces, also logged, so agent runs are reproducible without running any
LLM, deterministically if the game seeds its randomness". Nothing here is built.

Decided by the maintainer the same day (below: *Decisions*): `game/set` goes; one pointer,
held by the agent or the person, never both; recording on by default, for every run.

Related: ADR 0019 (recording and replay, open question 1: `game/set` and agent time
control), ADR 0020 (the dispatch every method runs on).

## Context

Input reaches the game by five routes today, each writing bevy's messages its own way:

| Route | Where | Recorded? |
|---|---|---|
| A person (winit) | messages before the frame | yes, read in `First` (`collect_inputs`) / `PreUpdate` (`collect_gamepads`) |
| `game/keyboard`, `game/mouse` buttons/motion/wheel, `game/gamepad` | written in `HarnessDispatch`, after `Last` | yes, as the messages they wrote |
| `game/mouse` `move_to`, the pointer half of a click, `click_node` | `PointerInput` on the capture target, straight to picking | **no** |
| `step_frames`' input script | `run_device_call` per frame from `FrameStep.script`, in `Last` | yes, as the device calls' messages |
| The overlay's releases on opening | messages in `open` | yes |
| Replay | `drive` (`First`) and `drive_gamepads` (`PreUpdate`) | — |

And beside input, two tool effects change the game without input: `game/time` (pause,
speed, steps — reproduced through the recorded frame times) and `game/set` (written to the
world directly; **not** reproduced, ADR 0019 open question 1).

So an agent's session, recorded, replays only when it used neither the pointer nor
`game/set`; and an agent that wants to play a planned sequence writes it in one format
(`step_frames`' `{"frame": n, "keyboard": {...}}` script) while the harness records it in
another (`RecordedInput` lines).

## Proposal

### One queue, one applier

Every producer enqueues `RecordedInput` values for a frame into one `InputQueue`; one
applier writes them as bevy's messages at one point of the frame — the window kinds in
`First` (before `InputSystems`, where winit's would be), the pads in `PreUpdate`
(`RecordSystems::Gamepad`, where a backend's are). The recorder records at the applier:
what was applied, plus the live window and pad messages it read at the same point, after
the overlay's filter. Producers:

- **Live input** (winit, bevy_gilrs) stays as messages: the applier reads them where it
  writes queued ones, so a person's frame and a queued frame go through the same filter and
  are recorded the same way.
- **The device methods** (`game/keyboard`, `game/mouse`, `game/gamepad`) translate their
  params into `RecordedInput`s and enqueue them for the next frame instead of writing
  messages. Their conveniences stay (keys by name, `type` text, a click as press + release,
  `reset` from the held state).
- **`step_frames`' script** becomes queue entries at frame offsets; `FrameStep.script` and
  `run_device_call` go. The script accepts recording lines as well as device calls.
- **The overlay's releases** enqueue.
- **Replay and an agent's file** enqueue a whole file.

Replaying a recording and playing an agent's file are then the same operation with a
different source; recording a person and recording an agent are the same operation too.

### The pointer is input like any other

`RecordedInput::Pointer { target, position, action }` for a pointer on a target without a
window: the offscreen capture target an agent works on (`--offscreen`, `--no-render`).
Applied as `PointerInput` (what `move_to` writes today), recorded, replayed. On a windowed
game the agent's `move_to` becomes a `CursorMoved` with the window's cursor set — what a
person's mouse produces — so a windowed recording has one kind of pointer whoever moved it.

### No tool rewrites the world

`game/set` (the `set_value` tool) is removed rather than recorded (*Decisions*). The agent
plays the game through the path a person does; a game that wants test shortcuts (a
teleport, a level skip, god mode) exposes them as its own methods
(`register_game_method`, a `HarnessTool`), named and typed by the game. `game/time` keeps its present
reproduction (recorded frame times, pause and speed). Reads (`game/ui`, `game/query`,
captures, annotations, logs) are not re-run; the render debug views must leave the game's
state as they found it — checked by the replay digest.

### The recording format is the agent's input format

One schema, `frames.jsonl` lines, read by replay and by a new `play_inputs` tool:

- A **recording** is dense: a line per update, with `dt_ns`, `paused`, `speed`, entries.
- An **agent's file** is sparse: lines only for frames with input,
  `{"frame": 12, "inputs": [{"input": "key", "code": "Space", "state": "Pressed", …}]}`;
  `frame` counts the game's frames from the start of the play (`GameFrame`, so paused
  updates don't count), each frame lasting `frame_ms` (default the step's 16.67).
- `play_inputs {lines | path, frame_ms, record, until}` plays a file from the current state
  as a step does (pausing at its end, returning the step's result). `--replay <file>` plays
  one from the start of a fresh run; an agent's file has no build id, so replay warns
  instead of refusing.
- Every agent session's input is in the run's recording (recorded by default): handed back to
  `play_inputs` or `--replay`, it plays the run again without the agent — or another agent
  edits it and plays the edit.

### Determinism is the game's part

A replay reproduces the run when the game's state depends only on input, frame times and
`RecordSeed`: a seeded RNG, gameplay in `FixedUpdate` or on `Time`, no wall-clock reads.
Asset loading is the harness's known gap: a load that finishes a frame later on replay
changes what the game saw. The digest says where a replay parted (ADR 0019); the playtest
docs say how to make a game replayable.

## Decisions (2026-12-24)

1. **No `game/set`.** "It would make more sense to have the agent interact with the game
   via the same path as the human without the ability to god-mode rewrite the world, with
   specific explicit cheats exposed only via custom MCP endpoints by the game dev. The MCP
   surface is more rigid and structured — agents do better with those, and the results are
   more interpretable. The point is to test a particular game, not the Bevy engine."
   `inspect` and `find_entities` stay: reading is observing.
2. **One pointer, one owner at a time.** The agent's pointer is the game's mouse — no second
   cursor — and while the agent holds it, the person's mouse input is dropped (and recorded
   as nothing); otherwise the person's mouse is the game's and the agent's pointer tools
   take it over. "At any one time either the agent's replay is inputting mouse events or
   the human player is — never both."
3. **Recording on by default, for every run**, agent or person, `--no-record` to opt out:
   "the cost of forgetting to turn on recording and then not having a valuable run recorded
   is very high."

## What has to be found out first

1. **When the agent's hold on the pointer ends** (decision 2): the person presses the
   overlay key, the agent releases it explicitly, or a quiet interval with no agent pointer
   input passes?
2. **The applier's ordering against live input** inside one frame: queued before live, or
   after? Today a method's message lands after winit's of the same frame. Pick one, and
   make the recording's order the order applied.
3. **Asset loads on replay**: can replay hold frames until the loads the recording saw
   finished (a recorded "assets settled" mark), or is a documented limit enough?
(Recording by default, the former fourth question, is decision 3; cost measured in ADR
0019: under 0.2 µs a frame, 278 MB per 10 h uncompressed.)

## Consequences if adopted

- One injection path to test, fuzz and model (`tests/input_model.rs` models the methods;
  it would model the queue).
- `game/keyboard` and friends keep their params and results; what changes is when their
  messages exist (next frame's `First`, not right away — a method that read back "the
  pending message" (`effective_held`) reads the queue instead).
- `step_frames`' script syntax stays and gains a second spelling (recording lines).
- Without `game/set`, every session is replayable from its input; ADR 0019 open question 1
  closes. Tests and demos that set state up must play to it or call a game's own method.
- Agent runs become artifacts: an input file anyone can play without an LLM, diff against
  another run's, or bisect a bug with (play the first half, look).

## Implementation order

1. The queue and the applier; the device methods, the step script and the overlay's
   releases moved onto it; the recorder reading at the applier. No behaviour change: the
   existing input, step and record tests pass unchanged.
2. `RecordedInput::Pointer`; `move_to`, clicks and `click_node` through the queue (windowed
   per question 1).
3. `game/set` and `set_value` removed; the examples' shortcuts become their own methods.
4. Sparse agent files: the schema, `play_inputs`, `step_frames` taking lines, `--replay` of
   an agent file.
5. The pointer's single owner (decision 2), and the playtest docs on making a game
   replayable. (Recording on by default, decision 3, goes first: it is small.)
