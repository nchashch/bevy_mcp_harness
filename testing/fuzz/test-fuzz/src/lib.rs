//! The same harnesses as `../libfuzzer`, `../honggfuzz` and `../fuzzcheck`, as test-fuzz
//! targets. test-fuzz seeds its corpus from ordinary `cargo test` runs (the `seed_*` tests
//! below run the committed cargo-fuzz seeds through each target), then drives them with
//! AFL++:
//!
//! ```sh
//! cargo test                                     # from this directory: seeds the corpus
//! cargo +nightly test-fuzz tests::fuzz_mcp       # also fuzz_brp, fuzz_pure
//! ```
//!
//! Contract: never panics. Run with `scripts/fuzz-test-fuzz.sh <target>`.
#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    // test-fuzz serializes each call's argument: keep the byte-level interface of the other
    // drivers.
    #[test_fuzz::test_fuzz]
    fn fuzz_brp(data: Vec<u8>) {
        if data.len() <= 64 * 1024 {
            bevy_mcp_harness::fuzz::brp_target(&data);
        }
    }

    #[test_fuzz::test_fuzz]
    fn fuzz_pure(data: Vec<u8>) {
        if data.len() <= 64 * 1024 {
            bevy_mcp_harness::fuzz::pure_target(&data);
        }
    }

    #[test_fuzz::test_fuzz]
    fn fuzz_mcp(data: Vec<u8>) {
        if data.len() <= 64 * 1024 {
            bevy_mcp_harness::fuzz::mcp_target(&data);
        }
    }

    /// The committed cargo-fuzz seeds of `target`.
    fn seeds(target: &str) -> Vec<Vec<u8>> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../libfuzzer/seeds")
            .join(target);
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
            .map(|entry| entry.expect("a seed").path())
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "no seeds in {}", dir.display());
        paths
            .iter()
            .map(|path| std::fs::read(path).expect("a seed's bytes"))
            .collect()
    }

    // Each call is recorded by `#[test_fuzz]` under target/corpus: AFL starts from these.
    #[test]
    fn seed_brp() {
        seeds("brp").into_iter().for_each(fuzz_brp);
    }

    #[test]
    fn seed_pure() {
        seeds("pure").into_iter().for_each(fuzz_pure);
    }

    #[test]
    fn seed_mcp() {
        seeds("mcp").into_iter().for_each(fuzz_mcp);
    }
}
