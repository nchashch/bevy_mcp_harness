//! Model-based test of the input mocks (`game/keyboard`, `game/mouse`, `game/gamepad`):
//! random sequences of presses, releases, resets and idle frames, driven through the real
//! handlers, are checked after every frame against a reference model of what a real device
//! would have produced — the held set, the one-frame `just_pressed`/`just_released` edges
//! (review_0001 A01: the mocks once produced no edges at all), the gamepad's digital *and*
//! analog state, and the `released` count each reset reports.

use std::collections::{BTreeMap, BTreeSet};

use bevy::input::gamepad::{Gamepad, GamepadAxis, GamepadButton};
use bevy::prelude::*;
use bevy_mcp_harness::fuzz::{BrpHarness, with_harness};
use proptest::prelude::*;
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};
use serde_json::json;

const KEYS: &[&str] = &["KeyW", "KeyA", "Space", "ShiftLeft"];
const MOUSE: &[&str] = &["Left", "Right", "Middle"];
const PAD_BUTTONS: &[&str] = &["South", "East", "LeftTrigger2"];
const PAD_AXES: &[&str] = &["LeftStickX", "RightStickY"];

fn key_code(name: &str) -> KeyCode {
    match name {
        "KeyW" => KeyCode::KeyW,
        "KeyA" => KeyCode::KeyA,
        "Space" => KeyCode::Space,
        "ShiftLeft" => KeyCode::ShiftLeft,
        other => unreachable!("{other}"),
    }
}

fn mouse_button(name: &str) -> MouseButton {
    match name {
        "Left" => MouseButton::Left,
        "Right" => MouseButton::Right,
        "Middle" => MouseButton::Middle,
        other => unreachable!("{other}"),
    }
}

fn pad_button(name: &str) -> GamepadButton {
    match name {
        "South" => GamepadButton::South,
        "East" => GamepadButton::East,
        "LeftTrigger2" => GamepadButton::LeftTrigger2,
        other => unreachable!("{other}"),
    }
}

fn pad_axis(name: &str) -> GamepadAxis {
    match name {
        "LeftStickX" => GamepadAxis::LeftStickX,
        "RightStickY" => GamepadAxis::RightStickY,
        other => unreachable!("{other}"),
    }
}

#[derive(Clone, Debug)]
enum Op {
    Key(&'static str, bool),
    KeyReset,
    Mouse(&'static str, bool),
    MouseReset,
    Pad(&'static str, bool),
    /// -1, 0 or 1: values the default dead/live zones pass through unchanged.
    PadAxis(&'static str, i8),
    PadReset,
    /// Idle frames: edges from the previous op expire.
    Frames(u8),
}

/// What a real device would have produced. `prev_*` is the held set one frame ago, so
/// `just_pressed = held − prev` and `just_released = prev − held`.
#[derive(Clone, Debug, Default)]
struct Model {
    keys: BTreeSet<&'static str>,
    prev_keys: BTreeSet<&'static str>,
    mouse: BTreeSet<&'static str>,
    prev_mouse: BTreeSet<&'static str>,
    pad: BTreeSet<&'static str>,
    prev_pad: BTreeSet<&'static str>,
    axes: BTreeMap<&'static str, i8>,
    /// The `released` count the last op's reset must report.
    released: Option<usize>,
}

impl ReferenceStateMachine for Model {
    type State = Model;
    type Transition = Op;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model::default()).boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Op> {
        prop_oneof![
            4 => (prop::sample::select(KEYS), any::<bool>()).prop_map(|(k, p)| Op::Key(k, p)),
            1 => Just(Op::KeyReset),
            3 => (prop::sample::select(MOUSE), any::<bool>()).prop_map(|(b, p)| Op::Mouse(b, p)),
            1 => Just(Op::MouseReset),
            3 => (prop::sample::select(PAD_BUTTONS), any::<bool>()).prop_map(|(b, p)| Op::Pad(b, p)),
            2 => (prop::sample::select(PAD_AXES), -1i8..=1).prop_map(|(a, v)| Op::PadAxis(a, v)),
            1 => Just(Op::PadReset),
            2 => (1u8..=3).prop_map(Op::Frames),
        ]
        .boxed()
    }

    fn apply(mut state: Model, op: &Op) -> Model {
        state.prev_keys = state.keys.clone();
        state.prev_mouse = state.mouse.clone();
        state.prev_pad = state.pad.clone();
        state.released = None;
        match *op {
            Op::Key(key, true) => {
                state.keys.insert(key);
            }
            Op::Key(key, false) => {
                state.keys.remove(key);
            }
            Op::KeyReset => {
                state.released = Some(state.keys.len());
                state.keys.clear();
            }
            Op::Mouse(button, true) => {
                state.mouse.insert(button);
            }
            Op::Mouse(button, false) => {
                state.mouse.remove(button);
            }
            Op::MouseReset => {
                state.mouse.clear();
            }
            Op::Pad(button, true) => {
                state.pad.insert(button);
            }
            Op::Pad(button, false) => {
                state.pad.remove(button);
            }
            Op::PadAxis(axis, value) => {
                state.axes.insert(axis, value);
            }
            Op::PadReset => {
                let nonzero_axes = state.axes.values().filter(|v| **v != 0).count();
                state.released = Some(state.pad.len() + nonzero_axes);
                state.pad.clear();
                state.axes.clear();
            }
            Op::Frames(_) => {}
        }
        state
    }
}

struct InputMocks;

fn call(harness: &mut BrpHarness, method: &str, params: serde_json::Value) -> serde_json::Value {
    harness
        .call(method, Some(params.clone()))
        .unwrap_or_else(|err| panic!("{method} {params}: {}", err.message))
}

fn check_buttons<T: Copy + Eq + std::hash::Hash + Send + Sync + std::fmt::Debug + 'static>(
    what: &str,
    input: &ButtonInput<T>,
    held: &BTreeSet<&'static str>,
    prev: &BTreeSet<&'static str>,
    map: fn(&str) -> T,
) {
    use std::collections::HashSet;
    let set = |names: &mut dyn Iterator<Item = &&'static str>| -> HashSet<T> {
        names.map(|name| map(name)).collect()
    };
    let pressed: HashSet<T> = input.get_pressed().copied().collect();
    let just_pressed: HashSet<T> = input.get_just_pressed().copied().collect();
    let just_released: HashSet<T> = input.get_just_released().copied().collect();
    assert_eq!(pressed, set(&mut held.iter()), "{what}: held");
    assert_eq!(
        just_pressed,
        set(&mut held.difference(prev)),
        "{what}: just_pressed"
    );
    assert_eq!(
        just_released,
        set(&mut prev.difference(held)),
        "{what}: just_released"
    );
}

impl StateMachineTest for InputMocks {
    type SystemUnderTest = ();
    type Reference = Model;

    fn init_test(_: &Model) {
        with_harness(BrpHarness::reset);
    }

    fn apply((): (), model: &Model, op: Op) {
        with_harness(|harness| {
            let response = match op {
                Op::Key(key, pressed) => call(
                    harness,
                    "game/keyboard",
                    json!({"key": key, "pressed": pressed}),
                ),
                Op::KeyReset => call(harness, "game/keyboard", json!({"reset": true})),
                Op::Mouse(button, pressed) => call(
                    harness,
                    "game/mouse",
                    json!({"input": "button", "button": button, "pressed": pressed}),
                ),
                Op::MouseReset => call(harness, "game/mouse", json!({"input": "reset"})),
                Op::Pad(button, pressed) => call(
                    harness,
                    "game/gamepad",
                    json!({"input": "button", "button": button, "pressed": pressed}),
                ),
                Op::PadAxis(axis, value) => call(
                    harness,
                    "game/gamepad",
                    json!({"input": "axis", "axis": axis, "value": f32::from(value)}),
                ),
                Op::PadReset => call(harness, "game/gamepad", json!({"input": "reset"})),
                Op::Frames(n) => {
                    for _ in 1..n {
                        harness.update();
                    }
                    json!({})
                }
            };
            if let Some(released) = model.released {
                assert_eq!(response["released"], json!(released), "{op:?}: {response}");
            }
            harness.update();

            let world = harness.world_mut();
            check_buttons(
                "keyboard",
                world.resource::<ButtonInput<KeyCode>>(),
                &model.keys,
                &model.prev_keys,
                key_code,
            );
            check_buttons(
                "mouse",
                world.resource::<ButtonInput<MouseButton>>(),
                &model.mouse,
                &model.prev_mouse,
                mouse_button,
            );
            let mut pads = world.query::<&Gamepad>();
            if let Some(pad) = pads.iter(world).next() {
                check_buttons(
                    "gamepad",
                    pad.digital(),
                    &model.pad,
                    &model.prev_pad,
                    pad_button,
                );
                for name in PAD_BUTTONS {
                    let expected = if model.pad.contains(name) { 1.0 } else { 0.0 };
                    assert_eq!(
                        pad.get(pad_button(name)),
                        Some(expected),
                        "gamepad {name} analog"
                    );
                }
                for name in PAD_AXES {
                    let expected = f32::from(model.axes.get(name).copied().unwrap_or(0));
                    assert_eq!(
                        pad.get(pad_axis(name)),
                        Some(expected),
                        "gamepad axis {name}"
                    );
                }
            } else {
                assert!(
                    model.pad.is_empty() && model.axes.values().all(|v| *v == 0),
                    "the model holds gamepad input but no gamepad exists"
                );
            }
        });
    }
}

prop_state_machine! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn input_mocks_follow_the_device_model(sequential 1..40 => InputMocks);
}
