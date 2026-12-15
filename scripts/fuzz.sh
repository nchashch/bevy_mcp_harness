#!/bin/sh
# cargo-fuzz (libFuzzer + AddressSanitizer) over bevy_mcp_harness::fuzz targets.
# Usage: scripts/fuzz.sh <brp|pure> [seconds=60] [libFuzzer flags...]
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
    brp|pure) target=$1 ;;
    *) echo "usage: $0 <brp|pure> [seconds=60]" >&2; exit 2 ;;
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
# `-timeout=10` bounds one input: libFuzzer's default (1200 s) is longer than a campaign, so
# a hang could never surface. `brp` reads JSON: its dictionary holds the parameter names.
fuzz_dir="testing/fuzz/libfuzzer"
mkdir -p "$fuzz_dir/corpus/$target"
dict=""
if [ -f "$fuzz_dir/$target.dict" ]; then dict="-dict=$fuzz_dir/$target.dict"; fi
# shellcheck disable=SC2086 # $dict is empty or one word on purpose
exec cargo "+$toolchain" fuzz run --fuzz-dir "$fuzz_dir" --target "$host" "$target" \
    "$fuzz_dir/corpus/$target" "$fuzz_dir/seeds/$target" -- \
    -max_total_time="$duration" -max_len=65536 -timeout=10 $dict "$@"
