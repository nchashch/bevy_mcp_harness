//! Same harness as `../libfuzzer/fuzz_targets/pure.rs`, driven by honggfuzz instead
//! (`bevy_mcp_harness::fuzz::pure_target`). Contract: never panics. Run with
//! `scripts/fuzz-honggfuzz.sh pure`.
fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            if data.len() > 64 * 1024 {
                return;
            }
            bevy_mcp_harness::fuzz::pure_target(data);
        });
    }
}
