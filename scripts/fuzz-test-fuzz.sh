#!/bin/sh
# test-fuzz (AFL++ via cargo-afl). Corpus seeds come from ordinary `cargo test` runs of the
# test-fuzz crate (its `seed_*` tests run the committed cargo-fuzz seeds).
# Usage: scripts/fuzz-test-fuzz.sh <brp|pure|mcp> [seconds=60]
#
# The AFL variables skip the core-pattern and CPU-governor checks, which need root.
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
    brp|pure|mcp) target=$1 ;;
    *) echo "usage: $0 <brp|pure|mcp> [seconds=60]" >&2; exit 2 ;;
esac
duration=${2:-60}
# CI pins a dated nightly (BEVY_MCP_HARNESS_NIGHTLY, see nightly.yml); locally, the
# current nightly.
toolchain=${BEVY_MCP_HARNESS_NIGHTLY:-nightly}

cd testing/fuzz/test-fuzz
export AFL_I_DONT_CARE_ABOUT_MISSING_CRASHES=1
export AFL_SKIP_CPUFREQ=1
# A target fuzzed for a while continues that session: without this afl-fuzz refuses to
# start over an output directory holding more than 25 minutes of results.
export AFL_AUTORESUME=1
# cargo-afl builds with `target-cpu=native`, proc macros included, and a cached macro hits
# SIGILL on a runner with an older CPU. Its flags come first, so this one wins.
export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=x86-64"
# AFL's per-input limit (ms): Bevy's first input is slow, and mcp's requests time out
# after 20 s.
case $target in mcp) export AFL_HANG_TMOUT=30000 ;; *) export AFL_HANG_TMOUT=10000 ;; esac
# The seeds: `#[test_fuzz]` records each call's argument under target/corpus.
cargo "+$toolchain" test --quiet "tests::seed_$target"
# Build first (unbounded: a cold build can exceed the run budget); the timeout then bounds
# only the run. `timeout` exits 124 when the budget elapses: a normal end for a campaign.
cargo "+$toolchain" test-fuzz --no-run "tests::fuzz_$target"
# AFL keeps fuzzing after a crash and records each one in its output's `crashes/`
# directory, so the exit status says nothing about crashes: count the files before and
# after.
crashes() {
    find target/afl/output -path "*fuzz_$target/*/crashes/*" -type f \
        ! -name README.txt 2>/dev/null | wc -l
}
before=$(crashes)
set +e
timeout "$duration" cargo "+$toolchain" test-fuzz "tests::fuzz_$target"
status=$?
# afl-fuzz writes its resume state while it shuts down, after `timeout` returned: wait for
# it, or the seal step reads a file that is still changing.
for _ in $(seq 30); do
    pgrep -f "afl-fuzz.*fuzz_$target" >/dev/null || break
    sleep 1
done
set -e
after=$(crashes)
if [ "$after" -gt "$before" ]; then
    echo "AFL found $((after - before)) new crash(es) under testing/fuzz/test-fuzz/target/afl/output/" >&2
    exit 1
fi
case $status in
    0 | 124) exit 0 ;;
    *) exit $status ;;
esac
