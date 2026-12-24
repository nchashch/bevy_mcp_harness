# Architecture Decision Records

Short, dated writeups of specific significant decisions made in this project — the
alternatives considered, why one was picked, and what it cost. These are deliberately
separate from [`AGENTS.md`](../../AGENTS.md): `AGENTS.md` describes the *current* state of
the code and gets rewritten as things change, which means the reasoning trail behind a past
decision (what was tried first, why it didn't work, what the tradeoff actually was) tends to
get compressed away or dropped entirely once it's no longer "current." ADRs are meant to stay
put — even once a decision is superseded, the old record stays as history rather than being
edited to match.

Each record uses the same shape: **Context** (the problem, forces, constraints), **Decision**
(what was actually done), **Alternatives considered**, **Consequences** (what it bought, what
it cost, what's still open).

Provenance note specific to this repository: the harness was **extracted** from
prototype_19's `crates/client/src/dev/tool_api.rs` (decision record
[0009](https://github.com/nchashch/prototype_19/blob/main/docs/agents/adr/0009-agent-tool-api-via-brp.md)
in that repository, plus 0010–0012 for the input-mocking/vision/no-render layers). The ADRs
here cover this crate's own decisions: the extraction boundary, the generalizations, and
everything learned from the first real host adoption (prototype_19 itself).

## Index

| # | Title | Status |
|---|-------|--------|
| [0001](./0001-extract-the-agent-tool-api-into-a-reusable-crate.md) | Extract the agent tool API into a reusable `bevy_mcp_harness` crate | Accepted |
| [0002](./0002-generalization-boundary-what-stays-generic.md) | Generalization boundary: what stays generic, what the host provides | Accepted |
| [0003](./0003-host-owned-vs-harness-owned-headless-rendering.md) | Host-owned vs harness-owned headless rendering (`OffscreenMode`) | Accepted |
| [0004](./0004-agent-guides-bundled-into-the-binary.md) | Agent guides bundled into the binary and served via `read_guide` | Accepted |
| [0005](./0005-extension-ergonomics-from-the-first-host-adoption.md) | Extension ergonomics from the first real host adoption (prototype_19) | Accepted |
| [0006](./0006-pre-flight-preconditions-and-no-pddl-planner.md) | Pre-flight preconditions (`plan_check`) — and no PDDL planner | Accepted |
| [0007](./0007-token-efficiency-tool-set.md) | Token-efficiency tool set: suppression, server-side waiting, compound actions, downscale, sequences, assertions | Accepted |
| [0008](./0008-entity-to-pixel-correlation.md) | Entity-to-pixel correlation (`entities_on_screen`) | Accepted |
| [0009](./0009-render-debug-views-on-screenshots.md) | Render-debug views on screenshots (`debug_view` parameter) | Accepted |
| [0010](./0010-batched-debug-views.md) | Batched debug views in one tool call (`debug_views` parameter) | Accepted |
| [0011](./0011-always-full-res-captures-and-annotation-workflow.md) | Always-persist full-resolution captures, and the annotation workflow | Accepted |
| [0012](./0012-robustness-testing-property-fuzz-mutation.md) | Robustness testing: hostile-input suites, property and model tests, fuzzing, mutation testing | Accepted |
| [0013](./0013-playing-real-games-time-control-world-access-widget-state.md) | Playing real games: time control, world access, widget state, and owning `Interaction` offscreen | Accepted |
| [0014](./0014-agent-ergonomics-tool-groups-per-session-state-play-tools.md) | Agent ergonomics: tool groups, per-session state, and play tools (no built-in save states) | Accepted |
| [0015](./0015-annotated-screenshots-checked-svg-subset.md) | Annotated screenshots: a checked SVG subset, rendered on the CPU | Accepted |
| [0016](./0016-provenance-monospace-annotations-physics-view-strict-arguments.md) | Annotation provenance and a monospace font; the physics view's return; strict tool arguments | Accepted |
| [0017](./0017-four-fuzz-drivers-mcp-target-sealed-findings.md) | Four fuzz drivers, an MCP target, sealed findings and build caches | Accepted |
| [0018](./0018-shared-svg-sanitizer-crate.md) | A shared SVG sanitizer crate for bevy_markup and bevy_mcp_harness | Proposed |
| [0019](./0019-human-playtest-overlay-and-session-recording.md) | A human playtest overlay and session recording ("centaur" mode) | Accepted (first version) |
| [0020](./0020-mcp-only-own-dispatch-no-brp.md) | MCP only, on the harness's own dispatch; no harness methods on BRP | Accepted |
| [0021](./0021-persistent-layered-entity-ids.md) | Persistent, layered ids for the things in a game | Proposed |
| [0022](./0022-one-input-path-recordings-as-the-agents-input.md) | One input path; the recording is what an agent plays | Accepted |
| [0023](./0023-who-made-each-call.md) | Who made each call: identified sessions, every call recorded, a run's kind | Accepted |
| [0024](./0024-tool-errors-as-results-exit-taps-tool-plans.md) | Tool errors as results; ending the game; taps; plans over tools; one vocabulary | Accepted |
| [0025](./0025-in-process-playtest-agent.md) | An in-process playtest agent, declarative playtests, and exact run accounting | Accepted (first steps) |

New records should be added to this index in the same commit that adds the file.
