# Option Matrix (Project Context and Priorities)

| Field | Value |
|---|---|
| Derived from | `AGENTS.md`, ADRs 0001, 0002, 0004, 0007 |
| Source state | `de20c66`, 2026-10-28 |

## Project Reality

- A dev-time library for agents; its users are Bevy hosts and the agents driving them.
- The studio's QA method (agent playtesting) runs through it: prototype_19, bevy_markup's examples, vtuber, asset_inspector.

## Priorities (weights sum to 10)

| Priority | Weight | Evidence |
|---|---|---|
| Every path really works (no stubs, verified by running) | 3 | `AGENTS.md` Rules |
| Generic: no host-specific code, extension points instead | 3 | ADR 0002, 0005 |
| Token efficiency for agents | 2 | ADR 0007 |
| Stays out of player builds; light dependencies | 2 | `AGENTS.md` Rules, `Cargo.toml` |

## Trade-offs Already Made

- No PDDL planner: advisory pre-flight checks instead (ADR 0006).
- `Interaction` stays `Idle` offscreen; picking is the headless source of truth (`AGENTS.md`).
- Guides compiled into the binary, so they ship with the version that matches them (ADR 0004) — and go stale with it.

## Sources

- @AGENTS.md
- @docs/agents/adr/0001-extract-the-agent-tool-api-into-a-reusable-crate.md
- @docs/agents/adr/0002-generalization-boundary-what-stays-generic.md
- @docs/agents/adr/0004-agent-guides-bundled-into-the-binary.md
- @docs/agents/adr/0006-pre-flight-preconditions-and-no-pddl-planner.md
- @docs/agents/adr/0007-token-efficiency-tool-set.md
