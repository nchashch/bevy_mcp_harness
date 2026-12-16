# 12. Robustness testing: hostile-input suites, property and model tests, fuzzing, mutation testing

Date: 2026-12-15

## Status

Two of its rejections ("all four fuzz drivers", "sealed findings") are superseded by
[ADR 0017](./0017-four-fuzz-drivers-mcp-target-sealed-findings.md), which also adds an `mcp`
target and build caches. The rest stands.

Accepted — implemented: the `fuzzing` feature (`src/fuzz.rs`), six integration suites under
`tests/`, two cargo-fuzz targets in `testing/fuzz/libfuzzer/`, `scripts/fuzz.sh` and
`scripts/mutants.sh`, and the `ci.yml` / `nightly.yml` / `mutants.yml` workflows.

## Context

The crate's whole job is to accept requests from outside the process: JSON-RPC over BRP
(`game/*` handlers with `&mut World`) and MCP tool calls. Both listeners are loopback-only,
but loopback is not a trust boundary here. `bevy_remote` checks no `Content-Type`, `Origin` or
`Host`, so any web page the developer has open can POST to BRP (review_0001 A07). And the agent
on the other end writes its arguments from a model's output, so malformed input is normal
traffic, not an attack.

A panic in a BRP handler runs on the main thread and takes the host game down with it. Until
this change, the suites tested the documented behaviour of each tool (unit tests,
`no_render` scenes, a few proptests). Nothing tested what happens off the documented path.
Scoping this work found the cost of that, all on caller input:

- **A one-request crash.** `{"camera": 18446744069414584320}` to `game/entities_on_screen`
  killed the app: `Entity::from_bits` panics on bits that are not a valid entity. A web page
  could send it.
- **A broken validator.** `input_sequence` summed `ticks` with `+=`. That is a panic in a
  debug build; in a release build it wraps, so `[3000, u64::MAX - 2999]` passed the 3600-tick
  budget, and the plan then overflowed a `Duration` on the MCP server thread.
- **A silently broken tool.** `click_node`'s `rect` selector compared the dump's integer rects
  with the caller's float rects by JSON equality (`560 != 560.0`), so it never matched
  anything.
- **Silent misreads:**
  - an `input_sequence` step naming two devices ran one and dropped the other;
  - a `game_assert` `text_contains` with no string passed vacuously;
  - a zero-size crop was served as a 1×1 image;
  - `entities_on_screen` with an unparseable `camera` fell back to the default camera;
  - `debug_view`/wireframe captures `expect`ed an offscreen target, so they panicked in
    windowed hosts;
  - a camera despawned between a `debug_view` request and its frame panicked `entity_mut`.

The sibling crate `bevy_markup` had already settled on the shape of a response: internal glue
behind a feature, property suites, fuzzing, and mutation testing. Its ADR 0044 ("every input
is untrusted") makes the same call for a different input surface.

## Decision

1. **Every network input is untrusted.** BRP params, MCP arguments and paths into the
   screenshots directory are all treated as hostile. A handler answers with a result or a
   JSON-RPC error. Caller mistakes are `invalid params` (-32602); `internal error` (-32603)
   is for state the caller can't fix. A handler never panics on input. The rule to remember:
   never call `Entity::from_bits` on caller input; use `brp::parse_entity_param` (since
   the typed-params refactor: `brp::EntityParam`).
2. **One in-process glue, `bevy_mcp_harness::fuzz`** (feature `fuzzing`, `#[doc(hidden)]`,
   not covered by semver). It provides:
   - `BrpHarness`, a render-less app built through the plugin's own `install` path (the same
     methods, registry and headless machinery, without the two listeners), with `call`
     running a method exactly as `bevy_remote` does;
   - `spawn_server`, the same app served on given ports;
   - the two fuzz entry points;
   - wrappers over the crate-internal validators.

   `BevyMcpHarnessPlugin::build` was split into the listeners plus `install` for this,
   because fuzzer processes cannot all bind the same ports. Every suite and target goes
   through this glue, so they cannot drift apart.
3. **MCP validation is pure functions.** The validation for `input_sequence`, `wait_until`,
   `game_assert` and `click_node` moved out of the async handlers into `plan_sequence`,
   `plan_wait` / `wait_met`, `assert_sources` / `evaluate_expectations` and
   `ClickSelector` / `find_click_target`. The handlers now only do I/O.
4. **Suites, each with a different oracle:**
   - `tests/brp_robustness.rs`: every `game/*` method gets hostile params in-process,
     including every entity bit pattern. Errors must be well-formed, caller mistakes must be
     `invalid params`, and the app must survive a long random session.
   - `tests/input_model.rs`: a `proptest-state-machine` model of a real keyboard, mouse and
     gamepad. Held sets, one-frame edges, digital and analog gamepad state, and the
     `released` count from each reset are checked after every frame.
   - `tests/mcp_properties.rs`: each validator against an independent oracle (accepted iff
     the documented rules hold), plus algebraic properties: `eq` xor `ne`, path round trips,
     sections tiling the document, idempotent labels.
   - `tests/arbtest.rs`: arbitrary bytes through both fuzz targets for a few seconds on every
     `cargo test`.
   - `tests/fuzz_corpus.rs`: replays the committed seeds, so a crash input found once stays
     a stable-Rust regression test.
   - `tests/network.rs`: the real listeners over loopback HTTP. It sends malformed BRP bodies,
     hostile params, wrong-typed and arbitrary MCP tool arguments, broken sessions, a 4 MiB
     body and foreign `Host` headers. It also pins the known upstream BRP hole, so the README
     gets updated when `bevy_remote` closes it.
5. **cargo-fuzz only**, with two targets:
   - `brp`: up to 8 calls with structured params plus frames, or a JSON text sent to every
     method, then a reset that must release everything;
   - `pure`: the validators and parsers, including the PNG crop/downscale path.

   Seeds and a libFuzzer dictionary are committed. `nightly.yml` runs 30 minutes per target,
   carries the corpus over between nights, and uploads crashing inputs as plain artifacts.
6. **Mutation testing is scheduled and informational.** cargo-mutants runs weekly in groups
   (`mcp`; `brp` in three shards), each group building only the test binaries that test it.
   Survivors are listed in the job summary, to be triaged into tests or notes.

## Alternatives considered

- **All four of bevy_markup's fuzz drivers** (cargo-fuzz, honggfuzz, fuzzcheck, AFL++ via
  test-fuzz). These inputs are small JSON documents handled by shallow code, where a second
  engine adds little coverage and a lot of CI and script upkeep. Rejected; the glue makes
  adding a driver a small change later.
- **Sealed (encrypted) findings, like bevy_markup's.** A crash input for a localhost debug
  tool is not sensitive enough to justify a committed key and a triage script. Rejected:
  plain artifacts with 14-day retention.
- **Fuzzing `bevy_remote`'s `world.*` built-ins too.** They are upstream's surface. A crash
  there would be reported upstream, not fixed here. Excluded from the targets; the network
  test still sends them malformed framing.
- **An MCP test against a stubbed BRP.** That would break the never-mock rule, and it would
  test the stub. The network suite runs the real proxy against the real app instead.
- **`proptest-stateful`**, as bevy_markup uses. It pins proptest ≤ 1.5. `proptest-state-machine`
  is proptest's own companion crate and works with the 1.x proptest already in use.

## Consequences

- The first fuzz campaign (5 minutes, `brp`, 4 workers) found a bug the hand-written suites
  had missed within minutes: a reset in the same frame as a press left the press held (the
  press was still a pending message). Fixed by `effective_held`; the four crash inputs are
  committed seeds, and `a_reset_releases_presses_from_the_same_frame` pins it.
- The first mutation run (`mcp` group, 156 mutants) left 56 survivors. They exposed two gaps:
  - The exact limits of `input_sequence` (100 steps, 3600 ticks), `read_guide` lookup by
    unnumbered title, and `game_assert`'s `exists` op had no tests. They have tests now.
  - Every MCP tool handler could be replaced by `Ok(Default::default())` and the suites
    still passed. They checked that tools answer well-formed, not that they answer
    correctly. `network::mcp_tools_do_what_they_say` now checks each tool against the served
    app's own state.
  - A targeted rerun then left these survivors:
    - the `screenshot`/`capture` success paths, which need a rendering host (the example
      covers them, CI can't);
    - the `extra_tools` argument route (no extra tool in the served test app);
    - one equivalent mutant in `read_guide`'s title trimming.

- The crash and the validator bugs above are fixed, and each has a test that fails without
  the fix. The tick-overflow and rect tests were checked that way by putting the bug back.
- `cargo test` needs `--features fuzzing` for the six suites (CI passes it). Without the
  feature they are skipped through `required-features`, so a plain `cargo test` still works.
- A zero-size `crop` is now `invalid params`. It used to be served as a 1×1 image. This
  changes behaviour that a previous unit test had pinned.
- Mutation copies each hold a Bevy `target/` of several GB. `scripts/mutants.sh` keeps them
  under `target/mutants-tmp`, because a two-job run filled a 31 GB RAM-backed `/tmp`.
- The network suite opens real loopback ports (picked free at start) and takes about 15 s.
  The input model boots one app per test thread and resets it between cases.
- Still open:
  - an out-of-frame crop is still served as its 1-pixel intersection (documented; it could
    become an error);
  - the GPU capture path (a rendered host) is still verified only by running the example;
  - the first mutation run's survivors have not been triaged yet.
