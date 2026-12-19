#!/usr/bin/env bash
# Compares recording formats and compressions on a generated playtest (src/record/bench.rs):
# size, encode and write cost per frame, decode time. Results: target/recording-bench/results.md.
#
#   scripts/recording-bench.sh [durations] [formats]
#   scripts/recording-bench.sh 10m,1h,10h          # the default
#   scripts/recording-bench.sh 1h jsonl,postcard   # only variants whose name contains these
#   scripts/recording-bench.sh 10h =jsonl          # exactly this variant
#
# RECORDING_BENCH_KEEP=1 keeps the files; RECORDING_BENCH_OUT=<dir> writes them elsewhere.
set -euo pipefail
cd "$(dirname "$0")/.."
export RECORDING_BENCH_DURATIONS="${1:-10m,1h,10h}"
if [[ -n "${2:-}" ]]; then export RECORDING_BENCH_FORMATS="$2"; fi
exec cargo test --release --lib --features record record::bench::recording_formats \
  -- --ignored --exact --nocapture
