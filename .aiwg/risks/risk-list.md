# Risk List

| Field | Value |
|---|---|
| Template | `management/risk-list-template.md` |
| Derived from | `AGENTS.md`, ADRs 0004, 0009, bug_0001, `Cargo.toml`, consumers' manifests (2026-10-28) |
| Source state | `a33ac6f`, 2026-10-28 |
| Owner | Project owner (all risks) |

Scales High / Medium / Low; Exposure = Impact × Likelihood. Never renumber.

## Register

| Risk ID | Description | Impact | Likelihood | Exposure | Mitigation Strategy | Owner | Status | Residual Risk |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| R-001 | bug_0001: mocked-pointer clicks intermittently deadlock headless hosts; every studio project's agent QA runs through this crate. The report is uncommitted. | High | Medium | HxM=High | Commit the report; localize with a thread dump at the stall; add a click-loop soak test to the example. | Owner | Open | Medium |
| R-002 | `AGENTS.md` and the playtest guide are stale (Bevy 0.19, 8 built-in tools, "no unit-test suite"), and both are compiled into the binary, so agents are told wrong things by `read_guide`. | Medium | High | MxH=High | Update both; release 0.4.1 so hosts serve the corrected text. | Owner | Open | Low |
| R-003 | prototype_19 is on 0.3.1 (Bevy 0.19) with `physics_debug`, which 0.4.0 removed for lack of an avian3d release on Bevy 0.20. avian3d 0.8.0 (2026-10-20) supports 0.20, so the feature can return. | Medium | Medium | MxM=Medium | Restore `physics_debug` on avian3d 0.8 and release, before prototype_19 migrates (its migration plan, Phase 0). | Owner | Open | Low |
| R-004 | The smoke test is manual ("verify by running"): a regression in a tool path ships if the run is skipped. | Medium | Medium | MxM=Medium | Script the example run (launch, call each tool, tear down) into CI. | Owner | Open | Low |
| R-005 | BRP is unauthenticated: a host built with the dev feature exposes world access to any local process. | High | Low | HxL=Medium | Localhost bind; dev feature only; never in player builds (`AGENTS.md` Rules). | Owner | Accepted | Low |
| R-006 | Screenshots verified on one GPU (NVIDIA, Vulkan) and render-less only; software Vulkan (CI runners) untested. | Low | Medium | LxM=Low | A lavapipe run, as bevy_markup's golden images do. | Owner | Open | Low |
| R-007 | Repository on the personal `nchashch` account; the studio's other repositories are on `noeticbasho`. | Medium | Low | MxL=Low | Transfer when convenient. | Owner | Open | Low |

## Sources

- @AGENTS.md
- @docs/agents/adr/0004-agent-guides-bundled-into-the-binary.md
- @docs/agents/bug_reports/bug_0001.md
- @docs/agents/skills/playtest.md
