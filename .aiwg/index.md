# SDLC Index — bevy_mcp_harness

_Generated: 2026-10-28 — 9 pages · consumer `sdlc-complete` · workspace `noetic-basho-technologies` (root: `../aiwg`)_

Derived pages cite their sources with `@path` mentions; provenance records are in `.aiwg/research/provenance/records/`. Authoritative: `AGENTS.md`, `docs/agents/adr/`, `docs/agents/bug_reports/`, `docs/agents/skills/`.

## Intake (3)
- [Project intake](intake/project-intake.md) — localhost BRP + MCP tool surface for agent QA of Bevy apps; 0.4.0 on crates.io; used by four studio projects
- [Solution profile](intake/solution-profile.md) — published dev tool; strong design records, docs drifted since 2026-10-09
- [Option matrix](intake/option-matrix.md) — priorities: every path works, generic, token-efficient, out of player builds

## Requirements (2)
- [Use-case briefs](requirements/use-cases.md) — UC-001–008 built (connect, observe, drive input, wait/assert, plan check, extend, headless, debug views); UC-101 planned (physics views)
- [Supplementary specification](requirements/supplementary-spec.md) — security, reliability, token, supportability requirements with their checks

## Risks (1)
- [Risk list](risks/risk-list.md) — R-001–007; highest: bug_0001 deadlock, stale docs served to agents by `read_guide`

## Testing (2)
- [Test strategy](testing/test-strategy.md) — 37 unit/property tests, manual smoke over BRP/MCP, CI build guards
- [Defect register](testing/defect-register.md) — bug_0001 open (S2)

## Architecture (1)
- [Architecture](architecture/README.md) — pointer to `AGENTS.md` and ADRs 0001–0011
