//! The BRP surface under hostile input. Every `game/*` method is called in-process through the
//! real `RemoteMethods` registry (`bevy_mcp_harness::fuzz::BrpHarness` — the plugin's own
//! install path, minus the HTTP listeners) and must answer with a result or a well-formed
//! JSON-RPC error. A panic in a BRP handler takes the whole app down, and BRP is reachable
//! from any web page the developer has open (README, "Security"), so these are crash tests
//! as much as contract tests.

use arbitrary::Unstructured;
use bevy::prelude::*;
use bevy_mcp_harness::MethodError;
use bevy_mcp_harness::fuzz::{self, BrpHarness, with_harness};
use proptest::prelude::*;
use serde_json::{Value, json};

fn call_ok(harness: &mut BrpHarness, method: &str, params: Value) -> Value {
    harness
        .call(method, Some(params.clone()))
        .unwrap_or_else(|err| panic!("{method} {params}: {}", err.message))
}

fn call_err(harness: &mut BrpHarness, method: &str, params: Value) -> MethodError {
    match harness.call(method, Some(params.clone())) {
        Ok(value) => panic!("{method} {params} should fail, got {value}"),
        Err(err) => err,
    }
}

#[test]
fn the_method_list_is_the_documented_surface() {
    with_harness(|harness| {
        let expected: &[&str] = &[
            "game/annotate",
            "game/annotate/get",
            "game/cameras",
            "game/capture_name",
            "game/client_info",
            "game/entities_on_screen",
            "game/exit",
            "game/find",
            "game/gamepad",
            "game/inspect",
            "game/keyboard",
            "game/logs",
            "game/mouse",
            #[cfg(feature = "record")]
            "game/note",
            #[cfg(feature = "record")]
            "game/notes",
            #[cfg(feature = "overlay")]
            "game/panel",
            "game/plan_check",
            "game/run_name",
            "game/screenshot",
            "game/screenshot/get",
            "game/state",
            "game/time",
            "game/type",
            "game/ui",
        ];
        assert_eq!(harness.methods(), expected);
    });
}

/// `Entity::from_bits` panics on bits that aren't a valid entity; one request with such an id
/// used to crash the app. Every bit pattern must be a clean result or `invalid params`.
#[test]
fn entity_ids_from_the_network_never_panic() {
    with_harness(|harness| {
        let hostile = [
            json!(0u64),
            json!(u64::from(u32::MAX)),
            json!(u64::MAX),
            json!(18_446_744_069_414_584_320u64),
            json!((1u64 << 32) | u64::from(u32::MAX)),
            json!("18446744069414584320"),
            json!(" 4294967295 "),
            json!(-1),
            json!(1.5),
            json!("camera"),
            json!([1]),
        ];
        for camera in hostile {
            match harness.call("game/entities_on_screen", Some(json!({"camera": camera}))) {
                Ok(value) => panic!("camera {camera} is not a camera, got {value}"),
                Err(err) => {
                    assert!(
                        matches!(
                            err.code,
                            MethodError::INVALID_PARAMS | MethodError::INTERNAL_ERROR
                        ),
                        "camera {camera}: {} {}",
                        err.code,
                        err.message
                    );
                }
            }
            harness.update();
        }
        // An explicit `null` is "not given" (as for every optional param): the default camera.
        let default = harness
            .call("game/entities_on_screen", Some(json!({})))
            .unwrap();
        let null = harness
            .call("game/entities_on_screen", Some(json!({"camera": null})))
            .unwrap();
        assert_eq!(null["camera_entity"], default["camera_entity"]);
    });
}

proptest! {
    #[test]
    fn parse_entity_param_accepts_exactly_the_valid_bit_patterns(bits in any::<u64>()) {
        let parsed = fuzz::parse_entity_param(&json!(bits));
        let valid = bevy::ecs::entity::Entity::try_from_bits(bits);
        prop_assert_eq!(parsed.as_ref().ok().copied(), valid);
        if let Ok(entity) = parsed {
            prop_assert_eq!(entity.to_bits(), bits, "round trip");
            prop_assert_eq!(
                fuzz::parse_entity_param(&json!(bits.to_string())).ok(),
                Some(entity),
                "the decimal-string form parses to the same entity"
            );
        }
    }
}

/// Caller mistakes are JSON-RPC `invalid params` (-32602), so a client can tell "fix your
/// call" from "the app is broken".
#[test]
fn caller_mistakes_are_invalid_params() {
    with_harness(|harness| {
        let mistakes = [
            ("game/keyboard", json!({"key": "NotAKey"})),
            ("game/keyboard", json!({})),
            ("game/mouse", json!({"input": "teleport"})),
            ("game/mouse", json!({"input": "button", "button": "Thumb"})),
            ("game/gamepad", json!({"input": "button", "button": "Nope"})),
            (
                "game/gamepad",
                json!({"input": "axis", "axis": "Nope", "value": 0.5}),
            ),
            ("game/screenshot/get", json!({"path": "../outside.png"})),
            ("game/screenshot/get", json!({"path": "/etc/passwd"})),
            ("game/screenshot/get", json!({"path": fuzz::SEED_CAPTURE})),
            ("game/entities_on_screen", json!({"camera": "abc"})),
            ("game/logs", json!({"level": "loud"})),
            ("game/annotate", json!({})),
            ("game/annotate", json!({"svg": 7})),
            (
                "game/annotate",
                json!({"svg": "<rect/>", "path": "/etc/passwd"}),
            ),
            (
                "game/annotate",
                json!({"svg": "<rect/>", "path": "../outside.png"}),
            ),
            (
                "game/annotate",
                json!({"svg": "<use href='#x'/>", "path": fuzz::SEED_CAPTURE}),
            ),
            (
                "game/annotate",
                json!({"svg": "<rect x='{{e:nobody.x}}'/>", "path": fuzz::SEED_CAPTURE}),
            ),
            (
                "game/annotate",
                json!({"svg": "<g>".repeat(20_000), "path": fuzz::SEED_CAPTURE}),
            ),
            (
                "game/annotate",
                json!({"svg": "<rect/>", "path": fuzz::SEED_CAPTURE, "extra": 1}),
            ),
            ("game/annotate/get", json!({})),
            ("game/annotate/get", json!({"path": "/etc/passwd"})),
            (
                "game/annotate/get",
                json!({"path": "nope.png", "crop": [0, 0, 0, 5]}),
            ),
            ("game/logs", json!({"client": "k".repeat(65)})),
            ("game/ui", json!({"client": "k".repeat(65)})),
            ("game/screenshot/get", json!({"client": 7})),
            (
                "game/inspect",
                json!({"resource": "Time<Virtual>", "path": ".no_such_field"}),
            ),
            (
                "game/inspect",
                json!({"resource": "Time<Virtual>", "path": ".context", "components": ["A", "B"]}),
            ),
            ("game/inspect", json!({"path": ".x"})),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"frame": 0}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"keyboard": {"key": "KeyW"}}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "frames": 5, "inputs": [{"frame": 5, "keyboard": {"key": "KeyW"}}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"frame": 0, "keyboard": {"key": "KeyW"}, "mouse": {"input": "reset"}}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"frame": 0, "keyboard": {"key": "KeyQQ"}}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"frame": 0, "gamepad": {"input": "axis", "axis": "LeftStickX"}}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"frame": 0, "mouse": {"input": "move_to", "x": 1}}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "inputs": [{"frame": 0, "keyboard": {"key": "KeyW"}, "extra": 1}]}),
            ),
            ("game/time", json!({"action": "step", "inputs": [7]})),
            (
                "game/time",
                json!({"action": "step", "record": [{"resource": "NoSuchResource"}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "record": [{"component": "Transform"}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "record": [{"resource": "Time<Virtual>", "path": ".nope"}]}),
            ),
            (
                "game/time",
                json!({"action": "step", "until": {"resource": "Time<Virtual>", "path": ".context.paused", "op": "gt", "value": 1}}),
            ),
            (
                "game/time",
                json!({"action": "step", "until": {"resource": "Time<Virtual>", "op": "zz", "value": 1}}),
            ),
            (
                "game/time",
                json!({"action": "step", "until": {"resource": "Time<Virtual>"}}),
            ),
        ];
        for (method, params) in mistakes {
            let err = call_err(harness, method, params.clone());
            assert_eq!(
                err.code,
                MethodError::INVALID_PARAMS,
                "{method} {params}: {}",
                err.message
            );
            harness.update();
        }
        harness.reset();
    });
}

#[test]
fn screenshot_get_crops_and_downscales_the_seeded_capture() {
    with_harness(|harness| {
        harness.reset();
        let seed = harness.seed_path();
        let full = call_ok(harness, "game/screenshot/get", json!({"path": seed}));
        assert_eq!(full["ready"], json!(true));
        assert!(full["png_base64"].is_string());
        // Crops past the edge are clamped to the image, never a panic or an empty image.
        for (crop, size) in [
            (json!([60, 40, 100, 100]), [4, 8]),
            (json!([0, 0, 1, 1]), [1, 1]),
            (json!([63, 47, 1, 1]), [1, 1]),
        ] {
            harness
                .stage_capture(Some(&json!({"crop": crop})))
                .unwrap_or_else(|err| panic!("crop {crop}: {}", err.message));
            let view = call_ok(harness, "game/screenshot/get", json!({"path": seed}));
            assert!(view["png_base64"].is_string(), "crop {crop}: {view}");
            assert_eq!(
                view["alignment"]["view"]["size"],
                json!(size),
                "crop {crop}: {view}"
            );
        }
        // A crop wholly outside the frame degrades to the corner pixel (the documented
        // intersection rule), never a panic.
        harness
            .stage_capture(Some(&json!({"crop": [64, 48, 10, 10]})))
            .unwrap();
        let view = call_ok(harness, "game/screenshot/get", json!({"path": seed}));
        assert_eq!(view["alignment"]["view"]["size"], json!([1, 1]), "{view}");
        // max_dimension is clamped to at least 64, so the 64x48 seed is served whole.
        harness
            .stage_capture(Some(&json!({"max_dimension": 1})))
            .unwrap();
        let view = call_ok(
            harness,
            "game/screenshot/get",
            json!({"path": seed, "refresh": true}),
        );
        assert_eq!(view["alignment"]["view"]["size"], json!([64, 48]), "{view}");
        for zero_size in [
            json!([0, 0, 0, 0]),
            json!([10, 10, 0, 5]),
            json!([1, 1, 4, 0.4]),
        ] {
            let err = harness
                .stage_capture(Some(&json!({"crop": zero_size})))
                .unwrap_err();
            assert_eq!(err.code, MethodError::INVALID_PARAMS, "crop {zero_size}");
        }
        assert!(
            harness
                .stage_capture(Some(&json!({"max_dimension": -1})))
                .is_err()
        );
    });
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Any method, any params: a result or a well-formed error, and the app keeps updating.
    #[test]
    fn every_method_survives_hostile_params(
        method in any::<prop::sample::Index>(),
        bytes in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        with_harness(|harness| {
            let method = method.get(harness.methods()).clone();
            let params = fuzz::arbitrary_params(&mut Unstructured::new(&bytes)).unwrap_or(None);
            match harness.call(&method, params) {
                Ok(value) => {
                    serde_json::to_string(&value).expect("a result serializes");
                }
                Err(err) => fuzz::assert_wellformed_error(&method, &err),
            }
            harness.update();
            harness.reset();
        });
    }

    /// The same bytes as JSON text, sent to every method (what a blind cross-origin POST
    /// delivers).
    #[test]
    fn json_text_params_survive_every_method(text in "\\PC{0,64}") {
        let mut data = vec![1u8];
        data.extend_from_slice(text.as_bytes());
        fuzz::brp_target(&data);
    }
}

/// A long random session leaves the app healthy: frames advance and the UI still dumps.
#[test]
fn the_app_survives_a_long_random_session() {
    let mut harness = BrpHarness::new();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut bytes = vec![0u8; 4096];
    for _ in 0..50 {
        for byte in &mut bytes {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *byte = seed as u8;
        }
        let mut u = Unstructured::new(&bytes);
        for _ in 0..10 {
            let Ok(method) = u.choose(harness.methods()).cloned() else {
                break;
            };
            let params = fuzz::arbitrary_params(&mut u).unwrap_or(None);
            if let Err(err) = harness.call(&method, params) {
                fuzz::assert_wellformed_error(&method, &err);
            }
            harness.update();
        }
    }
    harness.reset();
    let ui = call_ok(
        &mut harness,
        "game/ui",
        json!({"refresh": true, "text_contains": "play"}),
    );
    assert_eq!(ui["nodes"].as_array().map(Vec::len), Some(1), "{ui}");
}

/// Found by the `brp` fuzz target: a reset in the same frame as a press (BRP answers every
/// pending request in one frame) must release that press too, though `ButtonInput` hasn't
/// seen it yet.
#[test]
fn a_reset_releases_presses_from_the_same_frame() {
    let mut harness = BrpHarness::new();
    for (method, press, reset) in [
        (
            "game/keyboard",
            json!({"key": "KeyW"}),
            json!({"reset": true}),
        ),
        (
            "game/mouse",
            json!({"input": "button", "button": "Left", "pressed": true}),
            json!({"input": "reset"}),
        ),
        (
            "game/gamepad",
            json!({"input": "button", "button": "South", "pressed": true}),
            json!({"input": "reset"}),
        ),
    ] {
        call_ok(&mut harness, method, press);
        let answer = call_ok(&mut harness, method, reset);
        assert_eq!(answer["released"], json!(1), "{method}: {answer}");
        harness.update();
        harness.update();
        let world = harness.world_mut();
        assert_eq!(
            world
                .resource::<ButtonInput<KeyCode>>()
                .get_pressed()
                .count(),
            0,
            "{method}"
        );
        assert_eq!(
            world
                .resource::<ButtonInput<MouseButton>>()
                .get_pressed()
                .count(),
            0,
            "{method}"
        );
        let mut pads = world.query::<&bevy::input::gamepad::Gamepad>();
        for pad in pads.iter(world) {
            assert_eq!(pad.digital().get_pressed().count(), 0, "{method}");
        }
    }
}

/// Typed params: a wrongly typed field is `invalid params` naming that field. The hand-rolled
/// parsing this replaced read most of these as "not given" (`refresh: "yes"` was no refresh,
/// `dx: "a"` a zero move).
#[test]
fn wrongly_typed_fields_are_named() {
    with_harness(|harness| {
        let cases = [
            ("game/ui", json!({"refresh": "yes"}), "refresh"),
            ("game/ui", json!({"text_contains": 3}), "text_contains"),
            ("game/screenshot/get", json!({"refresh": 1}), "refresh"),
            ("game/screenshot/get", json!({"path": false}), "path"),
            (
                "game/entities_on_screen",
                json!({"camera": "main"}),
                "camera",
            ),
            (
                "game/keyboard",
                json!({"key": "KeyW", "pressed": "no"}),
                "pressed",
            ),
            ("game/mouse", json!({"input": "motion", "dx": "a"}), "dx"),
            (
                "game/mouse",
                json!({"input": "wheel", "unit": "Furlong"}),
                "unit",
            ),
            (
                "game/gamepad",
                json!({"input": "axis", "axis": "LeftStickX", "value": "max"}),
                "value",
            ),
            ("game/plan_check", json!({"calls": "game/ui"}), "calls"),
        ];
        for (method, params, field) in cases {
            let err = harness.call(method, Some(params.clone())).unwrap_err();
            assert_eq!(
                err.code,
                MethodError::INVALID_PARAMS,
                "{method} {params}: {}",
                err.message
            );
            assert!(
                err.message.contains(field),
                "{method} {params}: the error names {field}: {}",
                err.message
            );
            harness.update();
        }
        // A missing variant tag and an unknown one list what is accepted.
        let err = harness
            .call("game/mouse", Some(json!({"input": "teleport"})))
            .unwrap_err();
        assert!(err.message.contains("move_to"), "{}", err.message);
        let err = harness.call("game/gamepad", Some(json!({}))).unwrap_err();
        assert!(err.message.contains("input"), "{}", err.message);
    });
}

/// Render-less scene projection: with no render app, the harness computes what `camera_system`
/// and `CameraProjectionPlugin` normally do — the camera's frustum (or visibility culling runs
/// against an all-zero one and drops meshes at random) and its `clip_from_view` (or
/// `world_to_viewport` puts every point off-frame). Each gap alone left `entities_on_screen`
/// missing meshes on a render-less host.
#[test]
fn render_less_scene_projection_works() {
    let mut harness = BrpHarness::new();
    let mesh = harness
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::default());
    // Right of the cube at the origin the camera looks at; off-center is what the all-zero
    // frustum culled.
    harness.world_mut().spawn((
        Name::new("right_cube"),
        Mesh3d(mesh),
        Transform::from_xyz(2.0, 0.0, 0.0),
    ));
    for _ in 0..3 {
        harness.update();
    }

    let world = harness.world_mut();
    let mut cameras = world.query::<(&Name, &bevy::camera::primitives::Frustum)>();
    let (_, frustum) = cameras
        .iter(world)
        .find(|(name, _)| name.as_str() == "fuzz_camera")
        .expect("the scene camera has a Frustum");
    assert!(
        frustum
            .half_spaces
            .iter()
            .all(|half| half.normal_d() != Vec4::ZERO),
        "the frustum is computed, not all zeros"
    );

    let result = harness
        .call("game/entities_on_screen", Some(json!({})))
        .unwrap();
    let center = |name: &str| -> Vec<f64> {
        let entry = result["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} is on screen: {result}"));
        serde_json::from_value(entry["center"].clone()).unwrap()
    };
    let (origin, right) = (center("fuzz_cube"), center("right_cube"));
    assert!(
        (origin[0] - 640.0).abs() < 2.0 && (origin[1] - 400.0).abs() < 2.0,
        "{origin:?}"
    );
    assert!(
        right[0] > origin[0] + 100.0,
        "x = 2 projects right of center: {right:?}"
    );
}
