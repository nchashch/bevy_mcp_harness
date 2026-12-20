# 17. Four fuzz drivers, an MCP target, sealed findings and build caches

Date: 2026-12-16

## Status

Accepted. It supersedes two rejections in ADR 0012: "all four of bevy_markup's fuzz drivers"
and "sealed (encrypted) findings". Implemented:

- **Targets:** `mcp_target` and `cap_waits` in `src/fuzz.rs`, run by every driver.
- **Driver crates:** `testing/fuzz/{honggfuzz,fuzzcheck,test-fuzz}`.
- **Scripts:**
  - `scripts/fuzz-{libfuzzer,honggfuzz,fuzzcheck,test-fuzz}.sh` run the drivers;
  - `scripts/fuzz-setup.sh` installs and builds them;
  - `scripts/fuzz-ci-run.sh`, `scripts/fuzz-seal.sh` and `scripts/fuzz-triage.sh` run,
    seal and triage a campaign.
- **Workflows:** `nightly.yml` and `cache.yml`.

## Context

ADR 0012 shipped cargo-fuzz over two targets: `brp`, the BRP handlers in-process, and
`pure`, the validators. It rejected the other three drivers, because these inputs are small
JSON handled by shallow code. It rejected encryption, because a crash input for a localhost
debug tool seemed not to be sensitive. Three things changed:

- **MCP had no fuzz target.** Its tools were fuzzed only through their validators, in
  `pure`, and through a few hundred fixed inputs in `tests/network.rs`. The real path was
  never fuzzed:
  - rmcp's request parsing and sessions;
  - each tool's handler;
  - the BRP calls a tool makes;
  - the app's answer.
  
  That path is what an agent drives. BRP is reachable from any web page in the
  developer's browser (README, "Security"), so the HTTP layer is part of the attack
  surface.
- **Different drivers find different bugs.** In bevy_markup, honggfuzz, fuzzcheck and AFL++
  each found inputs the others had not. The shallow-code argument matters less once a
  target drives the whole served app.
- **A finding is a recipe.** It is an input that crashes or hangs a game through its debug
  surface. Artifacts and logs of a public repository are public. A recipe published before
  the fix is worse than one triaged privately. bevy_markup's sealing already works and
  costs one recipient line.

## Decision

1. **A third target, `mcp`.** It runs the served app with both real listeners on loopback
   ports, inside the fuzzing process, at 1 ms frames. One MCP session has every tool
   listed. The first byte of an input picks its shape:
   - tool calls with arguments built from the bytes;
   - one tool with a JSON text as its arguments;
   - a raw JSON-RPC body;
   - fuzzer-chosen headers and body on MCP, then a raw body on BRP.

   The invariants:
   - every request is answered within 20 s (`MCP_FUZZ_REQUEST`);
   - every tool call answers a result with content, or a well-formed error;
   - a request with an id gets that id back;
   - nothing panics on any thread: a panic hook aborts the process, so a panic in a
     BRP handler or an rmcp task is a crash the driver sees;
   - the app still answers afterwards;
   - each input ends with a reset over BRP: time resumed, devices released.

   The tools' legitimate waits are capped first (`cap_waits`). `wait_until` may poll for
   60 s and `step_frames` may run 3,600 frames; under the cap, slowness is a finding.
   About 30 inputs a second locally, from 41k edges at the start.
2. **Four drivers over the same harnesses:**
   - **cargo-fuzz** (libFuzzer + ASan);
   - **honggfuzz:** not vendored. honggfuzz 0.5.62's C source compares against `TRUE`,
     which binutils 2.39 removed from `bfd.h`. Its Makefile reads `CFLAGS` from the
     environment, so `-DTRUE=true -DFALSE=false` replaces bevy_markup's 38 MB vendored
     copy, whose only change is those two lines. The library is pinned to `=0.5.62` to
     match `cargo-hfuzz`.
   - **fuzzcheck:** vendored from bevy_markup (1.2 MB). Its edition-2024 port of the
     derive macro is a real source change.
   - **test-fuzz / AFL++:** seeded by `seed_*` tests that run the committed seeds.

   libFuzzer, honggfuzz and fuzzcheck share the raw-byte seed format. Each night they
   start from the committed seeds, and libFuzzer and honggfuzz also start from each
   other's corpus.
3. **Findings are sealed.** `scripts/fuzz-ci-run.sh` writes each campaign's output to a
   private log, and the job prints counts only: coverage, corpus size, crashes.
   `scripts/fuzz-seal.sh` encrypts logs, crashing inputs and corpora with `age` to
   `.github/fuzz-artifacts.age.pub`. That is bevy_markup's recipient: one maintainer key
   for the workspace. `scripts/fuzz-triage.sh` downloads a run, decrypts it, replays every
   raw-byte input through cargo-fuzz, groups the results by signature (slow inputs too)
   and archives one sample per signature under the gitignored `testing/fuzz/private/`.
4. **Build caches, as in bevy_markup.** `cache.yml` builds a `mutants`, `fuzz` or
   `fuzz-<driver>` cache once per dependency or toolchain change: on push to main, and
   daily before the schedules. On a hit it only restores, which keeps the entry alive.
   The nightly and mutants jobs restore with `save-if: false` and warn on a miss.
   rust-cache keys on the toolchain and on every `CARGO*`/`RUST*` variable, so producer
   and consumer `env` blocks are kept equal.

## Consequences

- Twelve fuzz jobs a night instead of two. The jobs cost compute time, not maintainer time.
  On a cache hit no job compiles Bevy's dependencies.
- A finding appears in the job summary as a count. Reading it needs the maintainer's key,
  locally. A fixed finding's input goes to `testing/fuzz/libfuzzer/seeds/<target>/`, where
  `tests/fuzz_corpus.rs` replays it on every push. test-fuzz's inputs are serialized in
  its own format and are replayed with test-fuzz.
- `mcp` is slow (HTTP round trips, a frame per BRP call) and stateful (one served app per
  process). Some findings may need a few inputs in a row to reproduce. Triage replays
  each input alone, in a fresh process, and reports what does not reproduce.
- `tests/fuzz_corpus.rs` and `tests/arbtest.rs` run `mcp` too, so the target is exercised
  on every push.
- In practice: four test-fuzz `mcp` crashes (`sig:06`, 12–28 minutes into a campaign) did not
  reproduce alone, and AFL++ had discarded the target's stderr, so nothing said what
  aborted. Every target now appends its panics, with a thread name and a backtrace, to a
  sealed panic log (`BEVY_MCP_HARNESS_FUZZ_PANIC_LOG`). With it, a local campaign showed the
  cause: AFL++ runs inputs in new processes, each served app left a temp directory behind,
  and ~10 000 of them exhausted the temp dir's quota; creating the next panicked. A
  process now removes the directories of exited ones first. And the build caches broke
  honggfuzz: rust-cache prunes the `honggfuzz` executable its build script leaves at the
  target directory's root, which a restored build never writes again; the driver script
  rebuilds that crate when the executable is missing.
