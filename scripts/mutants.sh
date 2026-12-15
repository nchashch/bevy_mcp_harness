#!/bin/sh
# Mutation testing (cargo-mutants) in groups: each group mutates one part of the library and
# runs only the test binaries that exercise it, so a mutant's build+test takes seconds, not a
# full `cargo test`.
# Usage: scripts/mutants.sh <mcp|brp|all> [cargo-mutants args...]   e.g. --shard 0/4 -j 2
# Results: target/mutants.out/ (missed.txt lists the survivors: add a test, or note why the mutant
# is equivalent).
set -eu
cd "$(dirname "$0")/.."

group=${1:-}
case "$group" in
    mcp)
        files="-f src/mcp/*.rs"
        tests="--test mcp_properties --test network --lib"
        ;;
    brp)
        files="-f src/brp/*.rs -f src/headless.rs -f src/lib.rs"
        tests="--test brp_robustness --test input_model --test fuzz_corpus --test arbtest --test network --lib"
        ;;
    all)
        files=""
        tests=""
        ;;
    *)
        echo "usage: $0 <mcp|brp|all> [cargo-mutants args...]" >&2
        exit 2
        ;;
esac
shift

# Debuginfo is most of a Bevy test build; mutants never need it.
export CARGO_PROFILE_DEV_DEBUG=0
# Each job builds in its own copy of the tree with its own Bevy target dir (several GB): keep
# the copies on disk, not in a RAM-backed /tmp (a two-job run filled a 31 GB tmpfs).
mkdir -p target/mutants-tmp
export TMPDIR="${MUTANTS_TMPDIR:-$PWD/target/mutants-tmp}"
test_args=""
for arg in $tests; do test_args="$test_args --cargo-test-arg=$arg"; done
# The globs in $files are for cargo-mutants, not the shell.
set -f
# shellcheck disable=SC2086 # word lists on purpose
exec cargo mutants $files $test_args "$@"
