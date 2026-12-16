//! Fuzzes the MCP surface: the served app (both real listeners on loopback ports, in this
//! process) driven through one MCP session with every tool listed — tool calls with
//! fuzzer-chosen arguments, raw JSON-RPC bodies, hostile headers, and raw bodies on BRP
//! (`bevy_mcp_harness::fuzz::mcp_target`; the first byte picks the shape).
//!
//! Contract: every request is answered in time, every tool call answers a result or a
//! well-formed error, nothing panics on any thread, and the app still answers afterwards.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 64 * 1024 {
        return;
    }
    bevy_mcp_harness::fuzz::mcp_target(data);
});
