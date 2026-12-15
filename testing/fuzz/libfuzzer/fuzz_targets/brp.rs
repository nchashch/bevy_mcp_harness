//! Fuzzes the BRP surface: the harness's `game/*` methods, called in-process through the
//! real `RemoteMethods` registry with fuzzer-shaped params (`bevy_mcp_harness::fuzz::
//! brp_target`: first byte even = structured params, odd = the rest is JSON text sent to every
//! method).
//!
//! Contract: no handler panics (a panic in a BRP handler kills the host app), every error is
//! a well-formed JSON-RPC error, and a reset releases every mocked input.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 64 * 1024 {
        return;
    }
    bevy_mcp_harness::fuzz::brp_target(data);
});
