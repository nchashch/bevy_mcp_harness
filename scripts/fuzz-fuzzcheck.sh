#!/bin/sh
# fuzzcheck (its own coverage sensor over `-C instrument-coverage`).
# Usage: scripts/fuzz-fuzzcheck.sh <brp|pure|mcp> [seconds=60]
#
# Uses the vendored, edition-2024 fuzzcheck in testing/fuzz/fuzzcheck/vendor/.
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

cd testing/fuzz/fuzzcheck
# The corpus files are the raw bytes (`ByteSerializer`), so the committed cargo-fuzz seeds
# join it; files already there are kept.
mkdir -p "fuzz/fuzz_$target/corpus"
cp -n "../libfuzzer/seeds/$target"/* "fuzz/fuzz_$target/corpus/" 2>/dev/null || true
# `--stop-after-first-failure`: fuzzcheck then saves the failing input under
# fuzz/fuzz_<target>/artifacts/ and exits non-zero. Count the files before and after
# (earlier runs' failures are not this run's), like the other drivers' scripts.
failures() {
    find "fuzz/fuzz_$target/artifacts" -type f 2>/dev/null | wc -l
}
before=$(failures)
# `cargo fuzzcheck` exits 0 even when the test binary failed, so the test harness's own
# verdict is read from the output.
log=$(mktemp)
trap 'rm -f "$log"' EXIT
set +e
cargo "+$toolchain" fuzzcheck --test "$target" "fuzz_$target" \
    --stop-after-duration "$duration" --stop-after-first-failure 2>&1 | tee "$log"
status=0
if grep -aq 'test result: FAILED' "$log"; then
    status=1
fi
if ! grep -aq 'test result:' "$log"; then
    echo "fuzzcheck printed no test result (build error?)" >&2
    status=1
fi
set -e
after=$(failures)
if [ "$after" -gt "$before" ]; then
    echo "fuzzcheck found $((after - before)) new failing input(s) in testing/fuzz/fuzzcheck/fuzz/fuzz_$target/artifacts/" >&2
    exit 1
fi
exit $status
