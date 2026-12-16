//! Replays the committed fuzz seeds (`testing/fuzz/libfuzzer/seeds/<target>/`) and, when
//! present, the local working corpus (`testing/fuzz/libfuzzer/corpus/<target>/`, gitignored)
//! through the same `bevy_mcp_harness::fuzz` entry points the cargo-fuzz targets call — so a
//! seed that once crashed the app (`seeds/brp/entity_invalid_bits`) is a regression test on
//! stable Rust, and coverage tools can measure what fuzzing reaches.

use std::path::PathBuf;

/// Every input of the seeds (and corpus, if present) for one target. Over-long inputs are
/// skipped, as the fuzz targets do.
fn corpus(target: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut inputs = Vec::new();
    // The published crate excludes `testing/` (Cargo.toml `exclude`): nothing to replay there.
    // In the repository the seeds are committed and their absence is an error below.
    if !PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testing/fuzz")
        .is_dir()
    {
        eprintln!("fuzz_corpus: no testing/fuzz (a packaged crate) — skipped");
        return inputs;
    }
    for dir in [
        "testing/fuzz/libfuzzer/seeds",
        "testing/fuzz/libfuzzer/corpus",
    ] {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(dir)
            .join(target);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut found: Vec<_> = entries
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let bytes = std::fs::read(&path).ok()?;
                (bytes.len() <= 64 * 1024).then_some((path, bytes))
            })
            .collect();
        found.sort();
        eprintln!("fuzz_corpus: {} inputs from {}", found.len(), dir.display());
        inputs.extend(found);
    }
    assert!(
        !inputs.is_empty(),
        "no inputs: testing/fuzz/libfuzzer/seeds/{target}/ is committed"
    );
    inputs
}

#[test]
fn brp_seeds_replay_cleanly() {
    for (path, bytes) in corpus("brp") {
        eprintln!("replaying {}", path.display());
        bevy_mcp_harness::fuzz::brp_target(&bytes);
    }
}

#[test]
fn pure_seeds_replay_cleanly() {
    for (path, bytes) in corpus("pure") {
        eprintln!("replaying {}", path.display());
        bevy_mcp_harness::fuzz::pure_target(&bytes);
    }
}

#[test]
fn mcp_seeds_replay_cleanly() {
    for (path, bytes) in corpus("mcp") {
        eprintln!("replaying {}", path.display());
        bevy_mcp_harness::fuzz::mcp_target(&bytes);
    }
}
