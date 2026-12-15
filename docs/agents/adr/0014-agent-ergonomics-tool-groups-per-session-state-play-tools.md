# 14. Agent ergonomics: tool groups, per-session state, and play tools

Date: 2026-12-16

## Status

Accepted — implemented: `src/mcp/play.rs` (`CORE_TOOLS`, `TOOL_GROUPS`, `enable_tools`,
`logs`, `click_entity`, `aim_at`, world `wait_until`), `src/logs.rs` + `src/brp/logs.rs`,
`src/brp/marks.rs`, `game/time` step scripts (`src/brp/time.rs`), `ui::ui_diff`,
`brp::PerClient`, `world::default_state_snapshot`, and their coverage in `tests/`.

## Context

After ADR 0013 an agent could finish the demo games, but at a cost visible in its
transcripts:

- **Every turn paid for every tool.** `tools/list` was ≈ 7k tokens for 22 tools, most of
  which a given session never calls (a menu test never steps frames; a 2D test never aims).
- **Seeing why something failed needed the terminal.** The game's own `warn!`s went to
  stderr, which an MCP-only agent can't read.
- **Real-time play was one call per frame.** A jump held for 4 frames, or "how many frames
  until I land", meant a call per frame and reasoning over each answer. Aiming a mouse-look
  camera meant the agent computing `atan(offset / focal) / sensitivity` with a sensitivity
  it didn't know.
- **3D objects had no click tool**, and the agent couldn't tell when something covered them.
- **Read state was per process**: a second agent's first `ui_tree` could come back
  `unchanged` for a view only the first had seen, and any UI change sent the whole tree.
- **`game_state` was `{}`** on a game without a hook, though most games keep their
  interesting state in reflected `States` and resources.

## Decision

1. **Core tools plus groups, every tool still callable.** A session lists 12 core tools and
   the host's own; `enable_tools` adds groups and sends `tools/list_changed`. Calls route
   through the full router, so a client that ignores the notification loses only the schema
   — hiding is about context cost, never capability. `ToolProfile` lets a host start with
   more. Schemas are compacted (no `$schema`, `format`, `minimum: 0`).
2. **Log capture is a tracing layer the host passes to `LogPlugin`.** bevy installs the
   global subscriber once inside `LogPlugin::build`; there is no later hook a plugin could
   use, so this is a one-line opt-in rather than automatic. Without it `logs` says what to
   add. The harness's own transport targets are excluded, or reading the log would fill it.
3. **Read state is per client** (`PerClient`, LRU of 64): `game/ui` per client and filter,
   screenshot suppression and the log cursor per client. The MCP server passes its session
   key; BRP callers may pass `client`.
4. **UI re-reads are diffs** keyed by entity id, sent only when smaller than the list and
   only when render order is unchanged for the rows both dumps hold — a diff that can't
   express a reordering is not sent.
5. **Step scripts**: `inputs` for exact frames, `record`ed values per frame, an `until`
   condition, all validated before the first frame runs. The game sees a frame-k input on
   frame k, by the same message injection as the device tools.
6. **Closed-loop helpers stay honest**: `click_entity` presses only where bevy_picking hovers
   the entity (it never fakes a pick event); `aim_at` learns the gain from the game's
   response instead of assuming a sensitivity.
7. **A default `game/state`** from reflected states and non-engine resources, capped.
8. **Set-of-marks** drawn on the served view only; the file on disk stays the unmarked
   record (ADR 0011).

**Save states are not built in.** What a game's state *is* (which entities, resources,
assets, external systems) is game-specific; a generic world snapshot would restore some of
it and silently miss the rest, which is worse than none. The documented pattern is the host
exposing its own save/load through `register_game_method` + a `HarnessTool`.

## Consequences

- The default `tools/list` is ≈ 3k tokens (13 tools in the example), all groups ≈ 6k.
- An agent needs one `enable_tools` call to use the scene/world/time tools; the tool
  descriptions and `INSTRUCTIONS` name the groups so it knows to.
- Hosts that want logs make a one-line `LogPlugin` change; the demo games and the example
  show it.
- `tests/network.rs` counts the core and built-in tools; changing a group means updating
  `CORE_TOOLS` / `BUILTIN_TOOLS` there.
