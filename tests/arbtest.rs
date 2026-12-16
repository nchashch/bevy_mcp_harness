//! Arbitrary bytes through the fuzz targets, as ordinary tests: a few seconds of random input
//! on every `cargo test`, so a regression that a nightly fuzz campaign would find shows up on
//! the next push. A failure prints the seed; re-run it with
//! `arbtest(...).seed(0x…)` to reproduce.

use arbtest::arbtest;

#[test]
fn brp_target_survives_arbitrary_bytes() {
    arbtest(|u| {
        let len = u.arbitrary_len::<u8>()?;
        bevy_mcp_harness::fuzz::brp_target(u.bytes(len)?);
        Ok(())
    })
    .budget_ms(3_000);
}

#[test]
fn pure_target_survives_arbitrary_bytes() {
    arbtest(|u| {
        let len = u.arbitrary_len::<u8>()?;
        bevy_mcp_harness::fuzz::pure_target(u.bytes(len)?);
        Ok(())
    })
    .budget_ms(2_000);
}

#[test]
fn mcp_target_survives_arbitrary_bytes() {
    arbtest(|u| {
        let len = u.arbitrary_len::<u8>()?;
        bevy_mcp_harness::fuzz::mcp_target(u.bytes(len)?);
        Ok(())
    })
    .budget_ms(4_000);
}
