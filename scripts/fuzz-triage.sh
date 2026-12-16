#!/bin/bash
# Triage of the nightly fuzz findings, locally: downloads a Nightly fuzz run's sealed
# bundles (scripts/fuzz-seal.sh), decrypts them with the maintainer's age key, replays
# every crashing input against the current code, groups them by crash signature and
# archives one sample per reproducing signature. Everything stays in the gitignored
# testing/fuzz/private/.
#
# Usage:
#   scripts/fuzz-triage.sh [run-id]          # default: the newest completed Nightly fuzz run
#   scripts/fuzz-triage.sh --local <dir>     # sealed bundles already on disk
# Env:
#   BEVY_MCP_HARNESS_FUZZ_KEY  the age identity (default: bevy_markup's,
#                              ~/.config/bevy_markup/fuzz-artifacts.key — the workspace's one
#                              fuzz key; .github/fuzz-artifacts.age.pub is its recipient)
#   BEVY_MCP_HARNESS_NIGHTLY   toolchain for the replays (default: nightly)
#   TRIAGE_SLOW_MS             an input that finishes but takes longer is reported as slow
#                              (default 2000; mcp's inputs are HTTP round trips)
#   TRIAGE_CORPORA=1           decrypt the corpus bundles too
#
# Output:
#   testing/fuzz/private/inbox/<run>/           decrypted bundles, triage.md and results.tsv
#                                               (signature, ms, peak KB per input)
#   testing/fuzz/private/findings/<signature>/  one sample + replay log per reproducing
#                                               signature (kept across runs)
# Inputs of libFuzzer, honggfuzz and fuzzcheck (raw bytes, the same harnesses) are replayed
# with `cargo fuzz run`; test-fuzz's own format is listed with the command that replays it.
set -euo pipefail
cd "$(dirname "$0")/.."

key=${BEVY_MCP_HARNESS_FUZZ_KEY:-$HOME/.config/bevy_markup/fuzz-artifacts.key}
toolchain=${BEVY_MCP_HARNESS_NIGHTLY:-nightly}
private=testing/fuzz/private
[ -f "$key" ] || { echo "no age key at $key (BEVY_MCP_HARNESS_FUZZ_KEY)" >&2; exit 2; }
command -v age >/dev/null || { echo "age is not installed" >&2; exit 2; }

if [ "${1:-}" = "--local" ]; then
    sealed=$(realpath "$2")
    run=local-$(date -u +%Y%m%d-%H%M%S)
else
    run=${1:-$(gh run list --workflow "Nightly fuzz" --status completed --limit 1 \
        --json databaseId --jq '.[0].databaseId')}
    sealed=""
fi
inbox=$private/inbox/$run
findings=$private/findings
mkdir -p "$inbox" "$findings"

if [ -z "$sealed" ]; then
    echo "downloading the sealed bundles of Nightly fuzz run $run"
    gh run download "$run" -p 'fuzz-sealed-*' -D "$inbox/download"
    sealed=$inbox/download
fi

# Decrypt: logs and crashes always, corpora only with TRIAGE_CORPORA=1.
while IFS= read -r bundle; do
    name=$(basename "$bundle" .tar.gz.age)
    case $name in corpus-*) [ "${TRIAGE_CORPORA:-0}" = 1 ] || continue ;; esac
    mkdir -p "$inbox/$name"
    age -d -i "$key" "$bundle" | tar -xzf - -C "$inbox/$name"
done < <(find "$sealed" -name '*.tar.gz.age' | sort)

report=$inbox/triage.md
replays=$inbox/replays
mkdir -p "$replays"
declare -A count samples drivers
slow_ms=${TRIAGE_SLOW_MS:-2000}
results=$inbox/results.tsv
printf 'signature\tms\tpeak_kb\tinput\n' >"$results"
manual=()
host=$(rustc "+$toolchain" -vV | sed -n 's/^host: //p')

signature_of() {
    # The first line naming the failure: a panic's location, a sanitizer's report, a
    # libFuzzer verdict or a signal. Paths are made relative to the checkout (and $HOME),
    # so one bug has one signature on every machine.
    { grep -m1 -oE "panicked at [^ ]+|ERROR: AddressSanitizer: [a-z-]+|ERROR: libFuzzer: [a-z-]+|SUMMARY: [A-Za-z]+: [a-z-]+|deadly signal|fatal runtime error: [a-z ]+" "$1" ||
        echo "unclassified"; } | sed -e "s|$PWD/||g" -e "s|$HOME/|~/|g" -e 's/:$//'
}

for dir in "$inbox"/*/; do
    dir=${dir%/}
    bundle=$(basename "$dir")
    case $bundle in download | replays | corpus-*) continue ;; esac
    driver=${bundle%-*}
    target=${bundle##*-}
    case $driver in
        # Only where each driver saves crashing inputs: the bundles also hold corpus files
        # (honggfuzz's input/, AFL's queue/).
        libfuzzer) files=$(find "$dir/testing/fuzz/libfuzzer/artifacts" -mindepth 2 -maxdepth 2 -type f 2>/dev/null || true) ;;
        honggfuzz) files=$(find "$dir/testing/fuzz/honggfuzz/hfuzz_workspace" -mindepth 2 -maxdepth 2 -name '*.fuzz' 2>/dev/null || true) ;;
        fuzzcheck) files=$(find "$dir/testing/fuzz/fuzzcheck/fuzz" -path '*/artifacts/*' -type f 2>/dev/null || true) ;;
        test-fuzz)
            while IFS= read -r file; do
                [ -n "$file" ] && manual+=("$driver $target: $file")
            done < <(find "$dir" -path '*/crashes/*' -type f ! -name README.txt 2>/dev/null)
            continue ;;
        *) continue ;;
    esac
    for file in $files; do
        out=$replays/$(basename "$file").log
        # CI's per-input limits (scripts/fuzz-libfuzzer.sh), so a timeout or an
        # out-of-memory reproduces as one; GNU time records the peak memory of the fuzz
        # binary (cargo's largest child).
        case $target in mcp) limit=30 ;; *) limit=10 ;; esac
        if /usr/bin/time -f '%M' -o "$out.rss" timeout 180 \
            cargo "+$toolchain" fuzz run --fuzz-dir testing/fuzz/libfuzzer --target "$host" "$target" "$file" \
            -- -runs=1 -timeout="$limit" -rss_limit_mb=3072 >"$out" 2>&1; then
            sig="does not reproduce"
        else
            sig="$target: $(signature_of "$out")"
        fi
        # libFuzzer's own time for the input (cargo's start-up excluded; none when the
        # input crashed).
        ms=$(grep -m1 -oE 'Executed .* in [0-9]+ ms' "$out" | grep -oE '[0-9]+ ms$' | cut -d' ' -f1 || true)
        kb=$(tail -1 "$out.rss" 2>/dev/null || true)
        # A slow input that finishes is a finding too: on the runner, under ASan and
        # several workers, it crossed the limit.
        if [ "$sig" = "does not reproduce" ] && [ "${ms:-0}" -ge "$slow_ms" ]; then
            sig="$target: slow (over ${slow_ms} ms, no crash)"
        fi
        printf '%s\t%s\t%s\t%s\n' "$sig" "${ms:-}" "${kb:-}" "${file#"$inbox"/}" >>"$results"
        count[$sig]=$((${count[$sig]:-0} + 1))
        drivers[$sig]="${drivers[$sig]:-} $driver"
        # Keep the smallest input as the sample.
        prev=${samples[$sig]:-}
        if [ -z "$prev" ] || [ "$(stat -c %s "$file")" -lt "$(stat -c %s "$prev")" ]; then
            samples[$sig]=$file
        fi
    done
done

{
    echo "# Fuzz triage: Nightly fuzz run $run ($(date -u +%Y-%m-%dT%H:%MZ))"
    echo
    echo "| Signature | Inputs | Drivers | Sample | Archived |"
    echo "|---|---|---|---|---|"
    for sig in "${!count[@]}"; do
        sample=${samples[$sig]}
        archived=""
        if [ "$sig" != "does not reproduce" ]; then
            slug=$(printf '%s' "$sig" | sha256sum | cut -c1-12)
            dest=$findings/$slug
            if [ ! -d "$dest" ]; then
                mkdir -p "$dest"
                cp "$sample" "$dest/input"
                cp "$replays/$(basename "$sample").log" "$dest/replay.log"
                printf '%s\nfirst seen: Nightly fuzz run %s\n' "$sig" "$run" >"$dest/signature.txt"
                archived="new: $dest"
            else
                archived="known: $dest"
            fi
        fi
        drv=$(printf '%s\n' ${drivers[$sig]} | sort -u | tr '\n' ' ')
        echo "| \`$sig\` | ${count[$sig]} | $drv | \`${sample#"$inbox"/}\` | $archived |"
    done
    if [ ${#manual[@]} -gt 0 ]; then
        echo
        echo "Inputs in test-fuzz's own format (replay with test-fuzz):"
        echo
        printf -- '- %s\n' "${manual[@]}"
        echo
        echo "\`cd testing/fuzz/test-fuzz && cargo +nightly test-fuzz tests::fuzz_<target> --replay\` with the file in its corpus."
    fi
} >"$report"

echo
cat "$report"
echo
echo "logs: $inbox/*/testing/fuzz/private/*.log; replays: $replays/; per input: $results"
