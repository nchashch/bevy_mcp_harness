//! Same harness as `../libfuzzer/fuzz_targets/brp.rs`, driven by honggfuzz instead
//! (`bevy_mcp_harness::fuzz::brp_target`). Contract: never panics. Run with
//! `scripts/fuzz-honggfuzz.sh brp`.
fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            if data.len() > 64 * 1024 {
                return;
            }
            bevy_mcp_harness::fuzz::brp_target(data);
        });
    }
}
