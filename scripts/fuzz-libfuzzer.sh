#!/bin/sh
# cargo-fuzz (libFuzzer + AddressSanitizer) over bevy_mcp_harness::fuzz targets.
# Usage: scripts/fuzz-libfuzzer.sh <brp|pure|mcp> [seconds=60] [libFuzzer flags...]
# FUZZ_EXTRA_CORPUS: more read-only corpus directories (space-separated; CI passes
# honggfuzz's corpus of the same target: the same harness and byte format).
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
    brp|pure|mcp) target=$1 ;;
    *) echo "usage: $0 <brp|pure|mcp> [seconds=60]" >&2; exit 2 ;;
esac
duration=${2:-60}
shift $(( $# < 2 ? $# : 2 ))
# CI pins a dated nightly (BEVY_MCP_HARNESS_NIGHTLY, see nightly.yml) so its build caches
# survive across days; locally, the current nightly.
toolchain=${BEVY_MCP_HARNESS_NIGHTLY:-nightly}

# cargo-fuzz defaults --target to the triple *it* was built for; prebuilt binaries (e.g.
# CI's install-action) are musl, which ASan can't use.
host=$(rustc "+$toolchain" -vV | sed -n 's/^host: //p')

# The working corpus (gitignored; carried over between nightly runs in CI) comes first:
# libFuzzer writes new inputs only there. The committed seeds are read-only extra input.
# `-timeout` bounds one input: libFuzzer's default (1200 s) is longer than a campaign, so a
# hang could never surface. `mcp` gets 30 s: its requests time out after 20
# (`fuzz::MCP_FUZZ_REQUEST`), which reports a hang with the request that caused it. `brp`
# and `mcp` read JSON: their dictionaries hold the parameter and tool names.
fuzz_dir="testing/fuzz/libfuzzer"
mkdir -p "$fuzz_dir/corpus/$target"
timeout=10
if [ "$target" = mcp ]; then timeout=30; fi
dict=""
if [ -f "$fuzz_dir/$target.dict" ]; then dict="-dict=$fuzz_dir/$target.dict"; fi
# Extra directories that don't exist are skipped: libFuzzer exits on a missing corpus
# directory (the other driver's corpus cache misses on the first night).
extra=""
for dir in ${FUZZ_EXTRA_CORPUS:-}; do
    if [ -d "$dir" ]; then extra="$extra $dir"; fi
done
# shellcheck disable=SC2086 # $dict and $extra are word lists on purpose
exec cargo "+$toolchain" fuzz run --fuzz-dir "$fuzz_dir" --target "$host" "$target" \
    "$fuzz_dir/corpus/$target" "$fuzz_dir/seeds/$target" $extra -- \
    -max_total_time="$duration" -max_len=65536 -timeout="$timeout" $dict "$@"
