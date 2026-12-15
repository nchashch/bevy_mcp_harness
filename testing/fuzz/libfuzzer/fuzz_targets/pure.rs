//! Fuzzes the parsers and validators that see caller input without a `World`: the MCP tools'
//! argument validation (`input_sequence`, `wait_until`, `game_assert`, `click_node`),
//! `read_guide`, JSON paths and equality, capture labels and crops, PNG headers and the
//! served-view crop/downscale (`bevy_mcp_harness::fuzz::pure_target`; the first byte picks the
//! function).
//!
//! Contract: never panics, and each function's documented invariants hold.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 64 * 1024 {
        return;
    }
    bevy_mcp_harness::fuzz::pure_target(data);
});
