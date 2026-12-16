//! Same harness as `../libfuzzer/fuzz_targets/mcp.rs`, driven by honggfuzz instead
//! (`bevy_mcp_harness::fuzz::mcp_target`). Contract: never panics. Run with
//! `scripts/fuzz-honggfuzz.sh mcp`.
fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            if data.len() > 64 * 1024 {
                return;
            }
            bevy_mcp_harness::fuzz::mcp_target(data);
        });
    }
}
