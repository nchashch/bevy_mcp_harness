#!/bin/sh
# Installs one fuzz driver's tools (unless already installed) and builds its targets, so
# scripts/fuzz-<driver>.sh only has to run them. CI's nightly jobs call it after restoring
# the driver's build cache (then it compiles little). Locally it is optional: the run
# scripts build what they need. cargo-fuzz has no entry here: its jobs install the prebuilt
# binary.
# Usage: scripts/fuzz-setup.sh <honggfuzz|fuzzcheck|test-fuzz>
#
# The tool versions are the ones the drivers were verified with; fuzzcheck's vendored crate
# must match its cargo subcommand.
set -eu
cd "$(dirname "$0")/.."

driver=${1:-}
toolchain=${BEVY_MCP_HARNESS_NIGHTLY:-nightly}
targets="brp pure mcp"

# install <binary> <crate> <version>
install() {
    if command -v "$1" >/dev/null 2>&1; then
        return
    fi
    cargo "+$toolchain" install --locked "$2" --version "$3"
}

case "$driver" in
    honggfuzz)
        # = scripts/fuzz-honggfuzz.sh: its CFLAGS build the bundled C source against
        # current binutils, for cargo-hfuzz's own honggfuzz binary too.
        export CFLAGS="${CFLAGS:--O3 -funroll-loops} -DTRUE=true -DFALSE=false"
        install cargo-hfuzz honggfuzz 0.5.62
        cd testing/fuzz/honggfuzz
        export HFUZZ_BUILD_ARGS='--config target.x86_64-unknown-linux-gnu.linker="cc"'
        export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=x86-64"
        for target in $targets; do
            cargo "+$toolchain" hfuzz build --bin "$target"
        done
        ;;
    fuzzcheck)
        install cargo-fuzzcheck cargo-fuzzcheck 0.13.0
        # cargo-fuzzcheck has no build-only mode: a one-second run builds.
        cd testing/fuzz/fuzzcheck
        for target in $targets; do
            cargo "+$toolchain" fuzzcheck --test "$target" "fuzz_$target" \
                --stop-after-duration 1
        done
        ;;
    test-fuzz)
        install cargo-afl cargo-afl 0.18.2
        install cargo-test-fuzz cargo-test-fuzz 8.1.1
        # AFL++ itself, built per rustc version into the user's data directory; `--build`
        # fails when it is already there.
        cargo "+$toolchain" afl config --build 2>&1 || true
        cd testing/fuzz/test-fuzz
        export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=x86-64"
        for target in $targets; do
            cargo "+$toolchain" test-fuzz --no-run "tests::fuzz_$target"
        done
        ;;
    *)
        echo "usage: $0 <honggfuzz|fuzzcheck|test-fuzz>" >&2
        exit 2
        ;;
esac
