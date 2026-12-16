//! Shared by the fuzzcheck harnesses.
use std::path::Path;

/// Whether fuzzcheck's coverage sensor observes `file`: bevy_mcp_harness's own source.
///
/// `default_options()` observes only files below the current directory — this crate, the
/// harness closures alone — so the fuzzer would get no feedback from the library.
pub fn observed(file: &Path, _function: &str) -> bool {
    let library = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("the fuzzcheck crate lives at testing/fuzz/fuzzcheck")
        .join("src");
    file.starts_with(library)
}

/// Fails the test when the run found a failing input. `launch()` only returns the result:
/// discarded, a run that printed `failures(1)` still passed and `cargo fuzzcheck` exited 0.
pub fn finish<T>(result: fuzzcheck::FuzzingResult<T>) {
    assert!(
        !result.found_test_failure,
        "fuzzcheck found a failing input (see fuzz/<test>/artifacts/ or the run's stats)"
    );
}
