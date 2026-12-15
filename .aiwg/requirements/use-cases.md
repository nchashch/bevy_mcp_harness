# Use-Case Briefs

| Field | Value |
|---|---|
| Template | `requirements/use-case-brief-template.md` (one brief per section) |
| Derived from | `AGENTS.md` ("What this is", "Extension points", "Configuration", "Commands"), ADRs 0001–0011, `docs/agents/skills/playtest.md` |
| Source state | `a33ac6f`, 2026-10-28 |

Status: **Built** or **Planned**. IDs are stable.

## Actors

| Actor | Who |
|---|---|
| Host developer | Adds `BevyMcpHarnessPlugin` to a Bevy app behind a dev feature |
| Agent | AI agent playtesting the host over MCP (or BRP directly) |
| Host app | The running Bevy app (windowed, offscreen or render-less) |

## Built

### UC-001 — Agent connects and learns the host

- **Main success scenario:** the agent initializes an MCP session on `127.0.0.1:15710/mcp`, lists tools, calls `client_info` (mode flags: render-less, offscreen, windowed, host extras), then reads the playbook with `read_guide`.
- **Notes:** guides are served from the binary (ADR 0004). Source: `AGENTS.md`.

### UC-002 — Agent observes the app

- **Main success scenario:** `game_state` (the host's snapshot), `ui_tree` (laid-out nodes, clickable flags, hover from picking), `screenshot` with crop/downscale and unchanged suppression, `entities_on_screen` correlation.
- **Notes:** offscreen `Interaction` stays `Idle`; picking is the truth. Sources: ADR 0007, 0008, 0011.

### UC-003 — Agent drives input

- **Main success scenario:** `keyboard_input`, `mouse_input` (real `MouseMotion`/`MouseWheel` events, pointer on the offscreen target or window), `gamepad_input` (analog map), `click_node`, `input_sequence`.
- **Notes:** bug_0001 — mocked clicks can deadlock a headless app. Sources: `AGENTS.md` invariants, ADR 0007.

### UC-004 — Agent waits and asserts server-side

- **Main success scenario:** `wait_until` and `game_assert` evaluate conditions in the server instead of the agent polling.
- **Source:** ADR 0007.

### UC-005 — Agent checks a plan before acting

- **Main success scenario:** `plan_check` evaluates an intended call sequence against the methods' declared preconditions; advisory, the methods still check.
- **Source:** ADR 0006.

### UC-006 — Host developer adds game-specific tools

- **Main success scenario:** `register_game_method(app, "game/x", system)` (optionally with a precondition) and `McpHarnessConfig::extra_tools` with `HarnessTool::new`; `method_prefix` and `disabled_tools` adapt the surface (a dedicated server's `server/*`).
- **Sources:** ADR 0002, 0005, `docs/agents/api-friction.md`.

### UC-007 — Host runs headless

- **Main success scenario:** render-less (`no_render`) or offscreen (`OffscreenMode::Owned` / `HostManaged`); the plugin adds what render-less hosts lack (image assets, cameras, visibility propagation, a cursor overlay), each guarded.
- **Source:** ADR 0003, `AGENTS.md` "Headless support".

### UC-008 — Agent captures render-debug views

- **Main success scenario:** a screenshot with `debug_view` / batched `debug_views` (depth, normals, motion vectors) behind the `render_debug` feature.
- **Notes:** physics views removed in 0.4.0. Sources: ADR 0009, 0010.

## Planned

### UC-101 — Physics debug views again

- **Status:** waiting for an avian3d release on Bevy 0.20. Source: `Cargo.toml` comment.

## Sources

- @AGENTS.md
- @docs/agents/adr/0003-host-owned-vs-harness-owned-headless-rendering.md
- @docs/agents/adr/0005-extension-ergonomics-from-the-first-host-adoption.md
- @docs/agents/adr/0006-pre-flight-preconditions-and-no-pddl-planner.md
- @docs/agents/adr/0007-token-efficiency-tool-set.md
- @docs/agents/adr/0008-entity-to-pixel-correlation.md
- @docs/agents/adr/0009-render-debug-views-on-screenshots.md
- @docs/agents/adr/0010-batched-debug-views.md
- @docs/agents/adr/0011-always-full-res-captures-and-annotation-workflow.md
- @docs/agents/bug_reports/bug_0001.md
- @docs/agents/skills/playtest.md
