#!/bin/bash
# Encrypts files for the nightly fuzz jobs' artifacts: the given paths (the ones that exist)
# are packed and encrypted with age to the recipient in .github/fuzz-artifacts.age.pub, into
# testing/fuzz/sealed/<name>.tar.gz.age. A public repository's artifacts can be downloaded
# by anyone signed in to GitHub, and a fuzz finding here is a way to crash, hang or abuse a
# game's debug surface (BRP is reachable from a web page in the developer's browser —
# README, "Security"): nothing a fuzzer found leaves the runner unencrypted, so findings
# stay private until they are fixed (scripts/fuzz-triage.sh decrypts them locally).
# Usage: scripts/fuzz-seal.sh <name> <path>...
set -euo pipefail
cd "$(dirname "$0")/.."

name=$1
shift
existing=()
for path in "$@"; do
    [ -e "$path" ] && existing+=("$path")
done
if [ ${#existing[@]} -eq 0 ]; then
    echo "fuzz-seal: nothing to seal for $name"
    exit 0
fi
mkdir -p testing/fuzz/sealed
# GNU tar exits 1 when a file changed while it was read (a fuzzer still writing its
# state): the archive is complete, so that's not a failure. 2 is fatal, and so is any
# failure of age.
set +o pipefail
tar --warning=no-file-changed -czf - "${existing[@]}" |
    age -R .github/fuzz-artifacts.age.pub -o "testing/fuzz/sealed/$name.tar.gz.age"
codes=("${PIPESTATUS[@]}")
set -o pipefail
if [ "${codes[0]}" -gt 1 ] || [ "${codes[1]}" -ne 0 ]; then
    echo "fuzz-seal: $name failed (tar ${codes[0]}, age ${codes[1]})" >&2
    exit 1
fi
echo "fuzz-seal: $name ($(du -sh "testing/fuzz/sealed/$name.tar.gz.age" | cut -f1))"
