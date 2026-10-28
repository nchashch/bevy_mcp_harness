# Defect Register

| Field | Value |
|---|---|
| Derived from | `docs/agents/bug_reports/README.md`, bug_0001 (both uncommitted), `docs/agents/api-friction.md` |
| Source state | `de20c66`, 2026-10-28 |

An index; the bug reports are authoritative.

| Bug | Status | Severity | Found by | Component | Regression coverage |
|---|---|---|---|---|---|
| bug_0001 mocked-pointer clicks intermittently deadlock the app loop (BRP goes silent) | Open | S2 | omp agent (GLM), headless QA of bevy_markup's examples, 2026-10-11 | `brp` mocked pointer / `game/mouse`, site not localized | none (observed twice, then not reproduced in 100+ clicks) |

API friction from the prototype_19 migration (`api-friction.md`) is tracked separately; fixed entries are marked there.

## Sources

- @docs/agents/bug_reports/README.md
- @docs/agents/bug_reports/bug_0001.md
- @docs/agents/api-friction.md
