//! Same harness as `../libfuzzer/fuzz_targets/brp.rs` and `../honggfuzz/targets/brp.rs`,
//! driven by fuzzcheck (`bevy_mcp_harness::fuzz::brp_target`). Contract: never panics.
//! Run with `scripts/fuzz-fuzzcheck.sh brp`, which copies the committed seeds
//! (`../libfuzzer/seeds/brp`) into the corpus: the corpus files are the raw bytes
//! (`ByteSerializer`), as in the byte-oriented drivers.
use fuzzcheck::ByteSerializer;
use fuzzcheck::DefaultMutator;

mod common;

#[test]
fn fuzz_brp() {
    let result = fuzzcheck::fuzz_test(|data: &Vec<u8>| {
        if data.len() <= 64 * 1024 {
            bevy_mcp_harness::fuzz::brp_target(data);
        }
    })
    .mutator(Vec::<u8>::default_mutator())
    .serializer(ByteSerializer::new("brp"))
    .default_sensor_and_pool_with_custom_filter(common::observed)
    .arguments_from_cargo_fuzzcheck()
    .launch();
    common::finish(result);
}
