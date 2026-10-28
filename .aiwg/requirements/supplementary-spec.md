# Supplementary Specification (Non-Functional Requirements)

| Field | Value |
|---|---|
| Template | `requirements/supplementary-spec-template.md` |
| Derived from | `AGENTS.md` ("Rules", "Hard-won invariants", "Headless support", "Configuration"), ADRs 0003, 0007, `.github/workflows/ci.yml` |
| Source state | `de20c66`, 2026-10-28 |

Numbered, testable statements with what verifies each ("—" = no automated check; "smoke" = the manual example run over BRP/MCP that `AGENTS.md` requires). `AGENTS.md` is authoritative.

## Security

| ID | Requirement | Source | Verified by |
|---|---|---|---|
| NFR-SEC-001 | Binds only to 127.0.0.1 (BRP and MCP) | `AGENTS.md` Rules | — |
| NFR-SEC-002 | Never enabled in player-facing builds (hosts gate it behind a dev feature) | `AGENTS.md` Rules | — (host convention) |
| NFR-SEC-003 | MCP handlers never touch the `World`; all access goes through BRP handler systems | `AGENTS.md` Rules | — (code review) |

## Reliability

| ID | Requirement | Source | Verified by |
|---|---|---|---|
| NFR-REL-001 | A full `DefaultPlugins` host is unaffected: every headless addition is guarded (`init_asset` only when the store is missing) | `AGENTS.md` invariants | smoke (rendered example) |
| NFR-REL-002 | A render-less host boots with a working UI tree | ADR 0003 | `no_render_scene_boots_and_dumps_a_button` |
| NFR-REL-003 | Mocked input reaches the game: keyboard by `KeyCode` name, gamepad through the analog map, mouse as real events | `AGENTS.md` invariants | `gamepad_button_table_covers_every_variant`, `gamepad_axis_table_covers_every_variant`, `mouse_button_table_matches_documented_names`; smoke |
| NFR-REL-004 | Mocked clicks never stall the app loop | bug_0001 | — (open) |
| NFR-REL-005 | The UI dump's interaction state follows the first clickable ancestor (pressed beats hovered across a subtree) | `AGENTS.md` | `interaction_fold_matches_first_clickable_ancestor_groups` (proptest), `dump_interaction_state_machine`, `dump_pressed_beats_hovered_across_subtree` |

## Performance (tokens)

| ID | Requirement | Source | Verified by |
|---|---|---|---|
| NFR-PERF-001 | An unchanged screenshot or UI dump is suppressed (`unchanged: true`) | ADR 0007 | `dump_filters_and_unchanged_suppression`, `hash_value_is_deterministic_and_sensitive` |
| NFR-PERF-002 | Served views follow the crop/downscale contract (crop before resize, aspect kept, out-of-range clamped, non-PNG rejected) | ADR 0007, 0011 | `served_view_dims_follow_the_contract`, `served_view_crop_pixels_come_from_the_crop_rect` (proptests), `served_view_*` unit tests |
| NFR-PERF-003 | Crop parameters are a clean reject or four rounded counts | ADR 0007 | `parse_crop_is_a_clean_reject_or_four_rounded_counts` (proptest), `parse_crop_*` |

## Supportability

| ID | Requirement | Source | Verified by |
|---|---|---|---|
| NFR-SUP-001 | The library builds against minimal Bevy without winit/Wayland | `Cargo.toml` | CI "Guard — the lib must not pull winit/Wayland" |
| NFR-SUP-002 | Clippy and rustdoc warning-free; publishable standalone | `AGENTS.md` | CI clippy, doc, publish dry-run |
| NFR-SUP-003 | Every changed surface is verified by running the example over BRP/MCP | `AGENTS.md` Rules | — (manual smoke) |
| NFR-SUP-004 | `AGENTS.md` and the guides describe the current code (agents read them through `read_guide`) | `AGENTS.md`, ADR 0004 | — (stale on 2026-10-28: Bevy 0.19, tool count, test suite) |

## Design Constraints

| ID | Requirement | Source |
|---|---|---|
| NFR-DES-001 | Bevy 0.20, `default-features = false`; only what the code touches | `Cargo.toml` |
| NFR-DES-002 | Generic: no host-specific code; extension points for game methods and tools | ADR 0002, 0005 |
| NFR-DES-003 | MCP must never bind 15703 (`bevy_remote`'s render-subapp port) | `AGENTS.md` Configuration |
| NFR-DES-004 | No stubs, mocks or fallbacks that pretend to work | `AGENTS.md` Rules |

## Sources

- @AGENTS.md
- @docs/agents/adr/0002-generalization-boundary-what-stays-generic.md
- @docs/agents/adr/0003-host-owned-vs-harness-owned-headless-rendering.md
- @docs/agents/adr/0004-agent-guides-bundled-into-the-binary.md
- @docs/agents/adr/0007-token-efficiency-tool-set.md
- @docs/agents/adr/0011-always-full-res-captures-and-annotation-workflow.md
- @docs/agents/bug_reports/bug_0001.md
