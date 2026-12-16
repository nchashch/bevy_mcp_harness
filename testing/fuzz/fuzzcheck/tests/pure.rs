//! Same harness as `../libfuzzer/fuzz_targets/pure.rs` and `../honggfuzz/targets/pure.rs`,
//! driven by fuzzcheck (`bevy_mcp_harness::fuzz::pure_target`). Contract: never panics.
//! Run with `scripts/fuzz-fuzzcheck.sh pure`, which copies the committed seeds
//! (`../libfuzzer/seeds/pure`) into the corpus: the corpus files are the raw bytes
//! (`ByteSerializer`), as in the byte-oriented drivers.
use fuzzcheck::ByteSerializer;
use fuzzcheck::DefaultMutator;

mod common;

#[test]
fn fuzz_pure() {
    let result = fuzzcheck::fuzz_test(|data: &Vec<u8>| {
        if data.len() <= 64 * 1024 {
            bevy_mcp_harness::fuzz::pure_target(data);
        }
    })
    .mutator(Vec::<u8>::default_mutator())
    .serializer(ByteSerializer::new("pure"))
    .default_sensor_and_pool_with_custom_filter(common::observed)
    .arguments_from_cargo_fuzzcheck()
    .launch();
    common::finish(result);
}
