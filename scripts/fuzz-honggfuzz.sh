#!/bin/sh
# honggfuzz-rs (hardware-counter feedback) over bevy_mcp_harness::fuzz targets.
# Usage: scripts/fuzz-honggfuzz.sh <brp|pure|mcp> [seconds=60]
#
# The bundled honggfuzz C source (honggfuzz 0.5.62, linux/bfd.c) compares against `TRUE`,
# which binutils' bfd.h stopped defining in 2.39. Its Makefile takes CFLAGS from the
# environment (`CFLAGS ?=`), so the define stands in for patching (and vendoring) the
# crate; `-mtune=native` is dropped from its defaults on the way. The outer `timeout`
# bounds the run; honggfuzz's own --run_time does not stop it.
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

root=$(pwd)
cd testing/fuzz/honggfuzz
# A clang+mold linker from a user's ~/.cargo/config.toml can't link the hfuzz runtime
# (undefined symbols); the system `cc` can (= bevy_markup's scripts).
export HFUZZ_BUILD_ARGS='--config target.x86_64-unknown-linux-gnu.linker="cc"'
export CFLAGS="${CFLAGS:--O3 -funroll-loops} -DTRUE=true -DFALSE=false"
# cargo-hfuzz builds with `-C target-cpu=native`: a build cached on a runner with AVX-512
# dies with SIGILL on one without. Our RUSTFLAGS come after its own, so this one wins.
export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=x86-64"
# Build first (unbounded: a cold build can exceed the run budget); the timeout then bounds
# only the run. `timeout` exits 124 when the budget elapses: a normal end for a campaign.
# honggfuzz's build script compiles the `honggfuzz` executable and copies it to
# hfuzz_target/honggfuzz, beside the build. A build restored from a cache without it — rust-cache
# prunes files at a target directory's root, so CI's every night — is up to date for cargo,
# the script never runs again, and `cargo hfuzz run` can't start ("cannot execute
# hfuzz_target/honggfuzz"). Then drop that crate's build state (cargo's old layout,
# build/honggfuzz-<hash> + .fingerprint/honggfuzz-<hash>, and its new one, build/honggfuzz/),
# so the script runs again.
if [ ! -x hfuzz_target/honggfuzz ] && [ -d hfuzz_target ]; then
    echo "fuzz-honggfuzz: hfuzz_target/honggfuzz is missing; rebuilding the honggfuzz crate" >&2
    find hfuzz_target -mindepth 2 -maxdepth 5 -type d \
        \( -path '*/build/honggfuzz' -o -path '*/build/honggfuzz-*' -o -path '*/.fingerprint/honggfuzz-*' \) \
        -prune -exec rm -rf {} +
fi
cargo "+$toolchain" hfuzz build --bin "$target"
[ -x hfuzz_target/honggfuzz ] || { echo "fuzz-honggfuzz: the build left no hfuzz_target/honggfuzz" >&2; exit 1; }
# The committed cargo-fuzz seeds (the same byte format) join the working corpus; files
# already there are kept.
mkdir -p "hfuzz_workspace/$target/input"
cp -n "../libfuzzer/seeds/$target"/* "hfuzz_workspace/$target/input/" 2>/dev/null || true
# FUZZ_EXTRA_CORPUS: more corpus directories to start from (space-separated; CI passes
# cargo-fuzz's corpus of the same target).
for extra in ${FUZZ_EXTRA_CORPUS:-}; do
    case "$extra" in
        /*) dir=$extra ;;
        *) dir="$root/$extra" ;;
    esac
    cp -n "$dir"/* "hfuzz_workspace/$target/input/" 2>/dev/null || true
done
# honggfuzz kills an input after 1 s by default: too tight for Bevy on a loaded runner.
# = cargo-fuzz's -timeout (30 s for mcp, whose requests time out after 20). The 4 GiB
# address-space limit (= -rss_limit_mb) makes a memory blowup a saved crash.
case $target in mcp) t=30 ;; *) t=10 ;; esac
export HFUZZ_RUN_ARGS="${HFUZZ_RUN_ARGS:--t $t --rlimit_as 4096}"
# honggfuzz keeps fuzzing after a crash and writes each one as a `*.fuzz` file in the
# target's workspace, so the exit status says nothing about crashes: count the files
# before and after (earlier runs' crashes are not this run's).
crashes() {
    find "hfuzz_workspace/$target" -maxdepth 1 -name '*.fuzz' 2>/dev/null | wc -l
}
before=$(crashes)
set +e
timeout "$duration" cargo "+$toolchain" hfuzz run "$target"
status=$?
set -e
after=$(crashes)
if [ "$after" -gt "$before" ]; then
    echo "honggfuzz found $((after - before)) new crash(es) in testing/fuzz/honggfuzz/hfuzz_workspace/$target/" >&2
    exit 1
fi
case $status in
    0 | 124) exit 0 ;;
    *) exit $status ;;
esac
