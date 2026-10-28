# Test Strategy

| Field | Value |
|---|---|
| Template | `test/test-strategy-template.md` (condensed) |
| Derived from | `AGENTS.md` ("Rules", "Commands"), `.github/workflows/ci.yml`, `src/*` tests |
| Source state | `de20c66`, 2026-10-28 |

## Context and Objectives

The crate's promise is that every tool path really works on real hosts. `AGENTS.md` makes the headless example the fixture ("verify by running"); unit and property tests pin the pure parts (crop parsing, served-view geometry, the UI dump's interaction fold, input tables, projection).

## Test Levels and Scope

| Level | What | Where | When |
|---|---|---|---|
| Unit | crop/served-view math, input name tables, UI filter, hashing, projection, PNG header parsing (34) | `src/*.rs` | CI |
| Property | crop parsing, served-view contract and pixels, interaction fold (3) | `src/brp_proptests.rs` | CI |
| Headless scene | a render-less app boots and dumps a button; dump state machine | `src/*.rs` tests | CI |
| Smoke | `examples/headless.rs` (render-less and `--render`) driven over BRP and MCP per the checklist | manual | per change |
| Build guards | minimal-Bevy lib without winit/Wayland; clippy, doc, publish dry-run | CI | every push |
| Host use | agent QA sessions in prototype_19, bevy_markup, vtuber, asset_inspector | consumers | ongoing |

**In scope:** the crate. **Out of scope:** hosts' own tools, Bevy, rmcp.

## Automation Strategy

CI (`ci.yml`): a lib job against minimal Bevy (the winit/Wayland guard, clippy, docs) and an all-targets job (build, tests, clippy, publish dry-run). The smoke test isn't automated (risk R-004).

## Defect Management

Bug reports in `docs/agents/bug_reports/` per `docs/agents/skills/bugreport.md` (ledger in its `README.md`; uncommitted on 2026-10-28). Index: @.aiwg/testing/defect-register.md. API gaps from host migrations: `docs/agents/api-friction.md`.

## Requirements and Risk Coverage

Each requirement's "Verified by" column in @.aiwg/requirements/supplementary-spec.md names its check. No automated check: the security rules (NFR-SEC-001–003), NFR-REL-004 (bug_0001), the smoke run (NFR-SUP-003), documentation currency (NFR-SUP-004).

## Sources

- @AGENTS.md
- @docs/agents/skills/bugreport.md
- @docs/agents/skills/playtest.md
- @docs/agents/api-friction.md
