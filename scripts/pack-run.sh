#!/usr/bin/env bash
# Packs a finished run folder into one archive, for keeping or sending: <run>.tar.zst beside it.
# A run writes everything uncompressed while the game plays (run.json, log.txt, captures/,
# notes.jsonl, recording/); this compresses the whole folder once, with zstd -19 on every core
# (measured: a 10-hour recording, 278 MB, became 28 MB in 13 s on 16 cores).
#
#   scripts/pack-run.sh [run folder] [archive]   # default: mcp_harness/runs/latest
#   tar --zstd -xf <run>.tar.zst                 # unpack (or: zstd -dc <archive> | tar -x)
#
# Needs tar and zstd. Warns when run.json says the run hasn't ended: the game may still be
# writing, or it crashed (then the archive is still worth sending).
set -euo pipefail

run_arg="${1:-mcp_harness/runs/latest}"
if [[ ! -d "$run_arg" ]]; then
  echo "pack-run: $run_arg is not a folder" >&2
  exit 2
fi
run="$(cd "$run_arg" && pwd -P)"
if [[ ! -f "$run/run.json" ]]; then
  echo "pack-run: $run has no run.json: not a run folder" >&2
  exit 2
fi
command -v zstd >/dev/null || { echo "pack-run: zstd is not installed" >&2; exit 2; }
out="${2:-$run.tar.zst}"

if grep -q '"ended_unix_ms": null' "$run/run.json"; then
  echo "pack-run: warning: run.json has no end: the game is still running, or it crashed" >&2
fi

tar -C "$(dirname "$run")" -cf - "$(basename "$run")" | zstd -19 -T0 -q -f -o "$out"

size() { du -sh --apparent-size "$1" | cut -f1; }
echo "$out: $(size "$out") (the folder: $(size "$run"))"
