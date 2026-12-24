# 24. Tool errors as results; ending the game; taps; plans over tools; one vocabulary

Date: 2026-12-25

## Status

Accepted. Follows review_0004 (an agent's playtest of `menu_ui` and `arena_2d` over MCP,
headless), whose findings the maintainer asked to fix "systematically", with four new
surfaces named: `exit_game`; `click_node` with `at`, `scroll_into_view` and `wait_for`; a
tap input step everywhere; a `plan_check` over MCP tool calls with arguments validated
against each tool's schema.

Related: ADR 0016 (strict tool arguments: this record changes how their errors are
delivered, not whether they are errors), ADR 0020 (MCP only), ADR 0022 (agents act through
the same input paths as people), ADR 0023 (identified sessions, the run's record).

## Context

The playtest found the MCP surface speaking two languages. ADR 0020 made MCP the only door,
but descriptions, errors and the playtest guide still named the internal `game/*` methods
(`game/ui`, `error from game/keyboard: {"code":-32602,…}`), `wait_until` took
`source: "game_ui"` for the `ui_tree` tool, and `plan_check` checked method names an agent
never calls. Argument errors came back two ways: some as JSON-RPC errors, which some clients
don't show the model at all, others as tool results marked `isError`.

Four tasks took several calls and guesswork each: ending the game (no tool; a `kill` lost
the run's ending in `run.json`); pressing a key (one call to press, another to release, the
frames between them up to the client); clicking a list row below the fold (no row listed,
nothing to scroll it); clicking and then waiting for the effect (two calls, the second's
timing guessed).

## Decision

1. **Tool errors are tool results.** A tool that refuses its arguments, or fails while
   running, answers a `CallToolResult` with `isError: true` and the message as its text.
   Only protocol faults (an unknown tool, a malformed request) stay JSON-RPC errors. The
   messages name tools and arguments, never `game/*` methods, and carry no nested JSON-RPC
   error object. ADR 0016's strictness stands: an unknown argument is still refused, now
   with "did you mean …?" (`nearest_name`: containment first, then edit distance).
2. **One vocabulary: tool names.** Descriptions, errors, the playtest and bug-report guides
   and `wait_until`/`game_assert` sources speak of `ui_tree`, `game_state`, `cameras`.
   `game_ui` stays accepted as an alias. `initialize` names the harness and its version
   (`serverInfo`), not the MCP SDK.
3. **`exit_game` and graceful signals.** `exit_game {code?}` writes `AppExit` 300 ms later,
   after the answer is sent, so the run records its end as a closed window does. SIGINT,
   SIGTERM and SIGHUP do the same (`ctrlc` with its `termination` feature, through Bevy's
   `TerminalCtrlCHandlerPlugin` handler; the harness installs it when the game lacks the
   plugin). A background job starts with SIGINT ignored, where `ctrlc` refuses: the harness
   then installs the handler over that disposition. It never replaces a `ctrlc` handler the
   game or Bevy set.
4. **Taps at the input layer.** `tap: true` (with `hold_frames`, default 2) on
   `keyboard_input`, `mouse_input` buttons and `gamepad_input` buttons, and in
   `input_sequence` and `step_frames`' inputs: the press is written now and the release
   exactly `hold_frames` game frames later, by a system in the harness's dispatch schedule
   (`PendingTaps`, `release_taps`). The MCP tool waits for the release before answering, so
   the next call starts with nothing held. It is the same input a person's key gives
   (ADR 0022), not a shortcut.
5. **`click_node` does the whole gesture.** `at` [fx, fy] picks a point of the node's rect
   (half a pixel inside it). `drag_to` drags there instead, which a Bevy slider needs: it
   takes a click on its track as a drag start. `scroll_into_view` wheels the node's scroll
   area with real wheel input until the node is visible. `wait_for` polls `game_state` or
   `ui_tree` after the click until a condition holds. The wait is checked before anything
   is pressed. `ui_tree {include_hidden: true}` lists rows scrolled out of their area, each
   with the side it went out on and its area's entity and rect.
6. **`plan_check` checks tool calls.** It takes `{tool, arguments}` (or a bare name) and
   reports for each call:
   - whether the tool exists, with a near name if not;
   - whether it is listed yet, naming the `enable_tools` group that lists it;
   - its arguments against the tool's own input schema: unknown and missing ones, top-level
     types, enums and array items;
   - whether the game can run it now (the method's own precondition).

   Nothing runs.

Smaller decisions from the same review:
- An unknown key gets "did you mean `Escape`?" rather than every `KeyCode`. Aliases are
  suggested, not accepted, so a key name means one thing.
- `type_text {clear: true}` empties the focused field first.
- `wait_until` on a paused game says so.
- Errors about an entity echo the id the agent sent.
- Screenshot marks are numbered in reading order, sized for the downscale.
- `inspect` prints one line per unserializable component.
- `find_entities {}` summarizes the common components and leaves out Bevy's resource
  entities.

## Consequences

- **Breaking for clients:** a script that caught JSON-RPC `-32602` for bad arguments must
  read `result.isError` instead. `HarnessClient::call`'s error text changed. `plan_check`'s
  input is now tool calls. Marks are numbered differently. SIGTERM, which used to kill the
  game at once, now exits through `AppExit`, with code 130.
- A model sees every refusal and can correct itself on the next call, whatever the client.
- One new dependency on desktop targets: `ctrlc` (already in Bevy's tree; the harness only
  enables its `termination` feature).
- The tap release and `click_node`'s wait run inside one tool call. The arbtest MCP target
  caps those waits (`cap_tool_waits`), and caps the tools that wait by default, as
  `wait_for_human`'s 120 s did; one in ten arbtest runs had aborted on it.
- Replacing an ignored SIGINT means a script's background game now hears the terminal's
  Ctrl+C too and ends its run cleanly. A game that set its own non-`ctrlc` SIGINT handler
  would lose it. None of the examples or known users does.
