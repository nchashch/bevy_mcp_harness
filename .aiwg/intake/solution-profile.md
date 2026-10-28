# Solution Profile (Current System)

| Field | Value |
|---|---|
| Derived from | `AGENTS.md`, ADRs 0001–0011, bug_0001, CI workflow |
| Source state | `de20c66`, 2026-10-28 |

## Current Profile

**Published developer tool (0.x), used by four studio projects.** Strong design records (11 ADRs, an API friction log, hard-won invariants in `AGENTS.md` and load-bearing doc comments) and a "verify by running" rule with the headless example as the fixture. Since 2026-10-09 the code has been idle while its documentation drifted, and one open defect affects every host's QA sessions.

| Dimension | Level | Evidence |
|---|---|---|
| Security | Adequate for a dev tool | localhost-only bind, debug-only rule; BRP unauthenticated by design |
| Reliability | Medium | invariants recorded; bug_0001 (intermittent deadlock) open |
| Testing & quality | Medium | 37 tests incl. property tests; the smoke test is manual (the example over BRP/MCP); one GPU verified |
| Process rigor | High | ADRs, friction log, bug-report skill, CI with a minimal-Bevy guard and publish dry-run |

## Recommended Profile Adjustments

- Update `AGENTS.md` and the guides to Bevy 0.20, the test suite and the 13-tool surface: agents read them from the binary (R-002).
- Automate the example smoke test in CI (launch, call each tool, tear down), so "verify by running" doesn't depend on an agent remembering it (R-004).

## Improvement Roadmap

1. Localize bug_0001.
2. Documentation to the current state; release 0.4.1 so hosts get the corrected guides.
3. `physics_debug` back when avian3d supports Bevy 0.20.

## Sources

- @AGENTS.md
- @docs/agents/adr/README.md
- @docs/agents/bug_reports/bug_0001.md
- @docs/agents/api-friction.md
