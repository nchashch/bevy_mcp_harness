//! Device-level input mocks: `game/keyboard`, `game/mouse`, `game/gamepad`. Each injects the
//! messages/events the real input backend sends, so the app's own input systems see a
//! physical device (see the "Hard-won invariants" in AGENTS.md for why never a direct write).

use super::*;

/// Marks the one synthetic gamepad entity `gamepad_method` mocks input on — spawned lazily on
/// first use, not at `Startup`, so a session that never touches `game/gamepad` never pays for
/// it. Distinct from [`Gamepad`] itself only so this entity is unambiguously identifiable
/// (`world.query`-able) as agent-injected rather than a real, `bevy_gilrs`-detected controller —
/// nothing reads this marker at runtime.
#[derive(Component)]
struct AgentVirtualGamepad;

/// `game/gamepad` — mocks a real gamepad's button/axis state on a synthetic, agent-owned
/// gamepad entity by injecting the `RawGamepadEvent`s a real controller backend (`bevy_gilrs`)
/// sends. Bevy's own `gamepad_event_processing_system` (`PreUpdate`) applies them on the next
/// frame exactly as for a physical pad: the `analog` value, the thresholded `digital` state
/// (so `Gamepad::pressed`/`just_pressed`/`just_released` work), the dead zones of the entity's
/// `GamepadSettings`, and the processed `GamepadButtonChangedEvent`/
/// `GamepadButtonStateChangedEvent`/`GamepadAxisChangedEvent` messages.
///
/// The load-bearing property: the injected state flows through an input crate's *real* binding
/// resolution (dead zones, `Scale` modifiers, shared-device ownership, per-context device
/// selection) exactly like a human's controller does, rather than skipping straight to "this
/// action fired with this value." `bevy_enhanced_input` reads `Gamepad::get` — the `analog`
/// map — confirmed against `bevy_enhanced_input-0.26.0/src/context/input_reader.rs`'s
/// `Binding::GamepadButton` arm (a `digital_mut().press()`-only mock compiled but never
/// opened a pause menu); bevy-idiomatic game code reads `digital` (`Gamepad::pressed`). The raw
/// event path sets both, and writing either map directly would lose the `just_*` edges to the
/// next frame's `digital.clear()` (review_0001 A01). Contexts that don't set a `GamepadDevice`
/// default to `GamepadDevice::Any`, so this entity is read like any connected controller.
///
/// Gamepad button/stick state is level-triggered on a real controller (held until physically
/// released) — so this mirrors that instead of introducing an auto-expiry mechanism: every
/// `press`/`release`/`set_axis` call is a persistent state change the caller is responsible for
/// undoing (release what you press). `{"input": "reset"}` clears all button/axis state in one
/// call — cheap insurance against a forgotten release leaving an input stuck for the rest of
/// the session; reach for it between unrelated test scenarios rather than trying to track
/// exactly what's still held.
///
/// Params:
/// - `{"input": "button", "button": "South", "pressed": true}` — press or release one of the 19
///   standard `GamepadButton` variants (see [`parse_gamepad_button`] for the exact names).
/// - `{"input": "axis", "axis": "LeftStickX", "value": 0.8}` — set one of the 6 standard
///   `GamepadAxis` variants to a value in roughly −1.0..1.0 (see [`parse_gamepad_axis`]).
///   Values inside the dead zone read as 0, as on a real stick.
/// - `{"input": "reset"}` — release every button and zero every axis on the virtual gamepad.
pub(crate) fn gamepad_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    use bevy::input::gamepad::{
        GamepadInput, RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
    };
    let Some(params) = params.0 else {
        return Err(invalid_params("missing params"));
    };
    let input = params
        .get("input")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| invalid_params("missing params.input"))?;
    require_messages::<RawGamepadEvent>(world, "InputPlugin")?;

    // Lazily find-or-spawn the one virtual gamepad entity (`Gamepad` requires
    // `GamepadSettings`, which the event processing reads). Not `Startup`-spawned: see
    // `AgentVirtualGamepad`'s doc comment.
    let gamepad_entity = {
        let mut query = world.query_filtered::<Entity, With<AgentVirtualGamepad>>();
        match query.single(world) {
            Ok(entity) => entity,
            Err(_) => world.spawn((Gamepad::default(), AgentVirtualGamepad)).id(),
        }
    };
    let button_event = |button, value| {
        RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(gamepad_entity, button, value))
    };
    let axis_event = |axis, value| {
        RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(gamepad_entity, axis, value))
    };

    match input {
        "button" => {
            let button_name = params
                .get("button")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid_params("missing params.button"))?;
            let button = parse_gamepad_button(button_name)
                .ok_or_else(|| invalid_params(format!("unknown button {button_name:?}")))?;
            let pressed = params
                .get("pressed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            // `1.0`/`0.0` is what a real digital button reports through this same path.
            world.write_message(button_event(button, if pressed { 1.0 } else { 0.0 }));
            Ok(json!({"gamepad_entity": gamepad_entity, "button": button_name, "pressed": pressed}))
        }
        "axis" => {
            let axis_name = params
                .get("axis")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid_params("missing params.axis"))?;
            let axis = parse_gamepad_axis(axis_name)
                .ok_or_else(|| invalid_params(format!("unknown axis {axis_name:?}")))?;
            let value = params
                .get("value")
                .and_then(serde_json::Value::as_f64)
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid_params("missing or non-finite params.value"))?
                as f32;
            world.write_message(axis_event(axis, value));
            Ok(json!({"gamepad_entity": gamepad_entity, "axis": axis_name, "value": value}))
        }
        "reset" => {
            // The pad's values once this frame's pending events land (see `effective_held`):
            // a press sent earlier in the same frame is still only a message.
            let mut values: Vec<(GamepadInput, f32)> = world
                .get::<Gamepad>(gamepad_entity)
                .map(|gamepad| {
                    gamepad
                        .get_analog_axes()
                        .filter_map(|input| Some((*input, gamepad.get(*input)?)))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(pending) = world.get_resource::<Messages<RawGamepadEvent>>() {
                for event in pending.iter_current_update_messages() {
                    let (input, value) = match event {
                        RawGamepadEvent::Button(e) if e.gamepad == gamepad_entity => {
                            (GamepadInput::Button(e.button), e.value)
                        }
                        RawGamepadEvent::Axis(e) if e.gamepad == gamepad_entity => {
                            (GamepadInput::Axis(e.axis), e.value)
                        }
                        _ => continue,
                    };
                    match values.iter_mut().find(|(have, _)| *have == input) {
                        Some(slot) => slot.1 = value,
                        None => values.push((input, value)),
                    }
                }
            }
            let held: Vec<RawGamepadEvent> = values
                .into_iter()
                .filter(|(_, value)| *value != 0.0)
                .map(|(input, _)| match input {
                    GamepadInput::Button(button) => button_event(button, 0.0),
                    GamepadInput::Axis(axis) => axis_event(axis, 0.0),
                })
                .collect();
            let released = held.len();
            for event in held {
                world.write_message(event);
            }
            Ok(json!({"gamepad_entity": gamepad_entity, "reset": true, "released": released}))
        }
        other => Err(invalid_params(format!(
            "unknown input {other:?} (expected button|axis|reset)"
        ))),
    }
}

pub(crate) fn parse_gamepad_button(name: &str) -> Option<GamepadButton> {
    Some(match name {
        "South" => GamepadButton::South,
        "East" => GamepadButton::East,
        "North" => GamepadButton::North,
        "West" => GamepadButton::West,
        "C" => GamepadButton::C,
        "Z" => GamepadButton::Z,
        "LeftTrigger" => GamepadButton::LeftTrigger,
        "LeftTrigger2" => GamepadButton::LeftTrigger2,
        "RightTrigger" => GamepadButton::RightTrigger,
        "RightTrigger2" => GamepadButton::RightTrigger2,
        "Select" => GamepadButton::Select,
        "Start" => GamepadButton::Start,
        "Mode" => GamepadButton::Mode,
        "LeftThumb" => GamepadButton::LeftThumb,
        "RightThumb" => GamepadButton::RightThumb,
        "DPadUp" => GamepadButton::DPadUp,
        "DPadDown" => GamepadButton::DPadDown,
        "DPadLeft" => GamepadButton::DPadLeft,
        "DPadRight" => GamepadButton::DPadRight,
        _ => return None,
    })
}

pub(crate) fn parse_gamepad_axis(name: &str) -> Option<GamepadAxis> {
    Some(match name {
        "LeftStickX" => GamepadAxis::LeftStickX,
        "LeftStickY" => GamepadAxis::LeftStickY,
        "LeftZ" => GamepadAxis::LeftZ,
        "RightStickX" => GamepadAxis::RightStickX,
        "RightStickY" => GamepadAxis::RightStickY,
        "RightZ" => GamepadAxis::RightZ,
        _ => return None,
    })
}

/// The window entity injected input messages claim to come from: the primary window when one
/// exists, else `Entity::PLACEHOLDER` (headless — bevy's input systems never read the field;
/// it only exists for consumers that care which window received the input).
/// What a reset must release: the buttons held once this frame's still-unprocessed input
/// messages land — `ButtonInput`'s state, overridden per button by the last pending message for
/// it. BRP answers every pending request in one frame and the input systems only read the
/// messages next frame, so `ButtonInput` alone misses a press sent just before the reset in the
/// same frame (found by the `brp` fuzz target: press + reset left the key held).
fn effective_held<T, M>(world: &World, pending: impl Fn(&M) -> Option<(T, bool)>) -> Vec<T>
where
    T: Copy + Eq + std::hash::Hash + Send + Sync + 'static,
    M: bevy::ecs::message::Message,
{
    let mut state: Vec<(T, bool)> = world
        .get_resource::<ButtonInput<T>>()
        .map(|input| input.get_pressed().map(|button| (*button, true)).collect())
        .unwrap_or_default();
    if let Some(messages) = world.get_resource::<Messages<M>>() {
        for (button, pressed) in messages.iter_current_update_messages().filter_map(&pending) {
            match state.iter_mut().find(|(have, _)| *have == button) {
                Some(slot) => slot.1 = pressed,
                None => state.push((button, pressed)),
            }
        }
    }
    state.into_iter().filter(|(_, pressed)| *pressed).map(|(button, _)| button).collect()
}

fn input_window(world: &mut World) -> Entity {
    let mut windows = world.query_filtered::<Entity, With<bevy::window::PrimaryWindow>>();
    windows.single(world).unwrap_or(Entity::PLACEHOLDER)
}

/// Errors unless messages of type `M` are registered (their plugin — `InputPlugin` for the
/// device messages — was added). `World::write_message` on an unregistered type only logs, and
/// the mock would silently do nothing.
fn require_messages<M: bevy::ecs::message::Message>(
    world: &World,
    plugin: &str,
) -> Result<(), BrpError> {
    if world.contains_resource::<bevy::ecs::message::Messages<M>>() {
        Ok(())
    } else {
        Err(BrpError::internal(format!(
            "{} messages are not registered — the host has no {plugin}",
            std::any::type_name::<M>()
        )))
    }
}

/// The logical key and text a US-layout, unshifted keyboard produces for `key` — what winit
/// would put in `KeyboardInput::logical_key`/`text`. Letters and digits produce characters
/// (and text, so text-input widgets receive them); named keys (`Escape`, `Enter`, `ArrowUp`,
/// `F1`, …) map to the `Key` variant of the same name, with the `Left`/`Right` suffix stripped
/// from modifiers (`ShiftLeft` → `Shift`); anything else is `Key::Unidentified`.
pub(crate) fn logical_key_for(
    key: KeyCode,
    name: &str,
) -> (bevy::input::keyboard::Key, Option<String>) {
    use bevy::input::keyboard::{Key, NativeKey};
    let character = name
        .strip_prefix("Key")
        .filter(|rest| rest.len() == 1)
        .map(str::to_lowercase)
        .or_else(|| {
            name.strip_prefix("Digit")
                .filter(|rest| rest.len() == 1)
                .map(str::to_owned)
        });
    if let Some(character) = character {
        return (Key::Character(character.as_str().into()), Some(character));
    }
    if key == KeyCode::Space {
        return (Key::Space, Some(" ".to_owned()));
    }
    let named = ["Left", "Right"]
        .iter()
        .find_map(|suffix| {
            name.strip_suffix(suffix)
                .filter(|stem| matches!(*stem, "Shift" | "Control" | "Alt" | "Super" | "Meta"))
        })
        .unwrap_or(name);
    let logical = serde_json::from_value::<Key>(json!(named))
        .unwrap_or(Key::Unidentified(NativeKey::Unidentified));
    let text = matches!(logical, Key::Enter).then(|| "\r".to_owned());
    (logical, text)
}

/// One injected `KeyboardInput` message for `key` (see [`keyboard_method`]).
fn keyboard_message(
    key: KeyCode,
    name: &str,
    pressed: bool,
    window: Entity,
) -> bevy::input::keyboard::KeyboardInput {
    let (logical_key, text) = logical_key_for(key, name);
    bevy::input::keyboard::KeyboardInput {
        key_code: key,
        logical_key,
        state: if pressed {
            bevy::input::ButtonState::Pressed
        } else {
            bevy::input::ButtonState::Released
        },
        // Only presses produce text, as with winit.
        text: text.filter(|_| pressed).map(|text| text.as_str().into()),
        repeat: false,
        window,
    }
}

/// `game/keyboard` — mocks a real keyboard key by injecting the `KeyboardInput` message winit
/// would send. Bevy's own `keyboard_input_system` (`PreUpdate`) turns it into
/// `ButtonInput<KeyCode>`/`ButtonInput<Key>` state on the next frame, so `pressed`,
/// `just_pressed` and `just_released` all behave as for a physical key, and anything reading
/// `KeyboardInput` messages directly (text input, focus navigation) sees the key too.
///
/// **Why not `ButtonInput::press` directly:** BRP handlers run in `RemoteLast`, after `Last`;
/// `keyboard_input_system` calls `ButtonInput::clear()` at the start of the next frame's
/// `PreUpdate`, wiping `just_pressed` before any `Update` system can read it — a direct write
/// is visible to `pressed()` only (confirmed by probe, review_0001 A01). Same reasoning as the
/// `MouseMotion` injection in [`mouse_method`].
///
/// Level-triggered like a real key: held until released. A press and a release delivered in the
/// same frame (an `input_sequence` tap without a wait) read as `just_pressed` and
/// `just_released` in that frame, exactly as bevy handles a fast physical tap.
///
/// Params:
/// - `{"key": "KeyW", "pressed": true}` — press or release a `KeyCode` by its exact Rust variant
///   name, deserialized directly via `KeyCode`'s own `serde` impl (requires bevy's `serialize`
///   feature, enabled by this crate) rather than a hand-maintained name list — every one of
///   Bevy's 160+ variants works, not just a hand-picked subset (e.g. `KeyA`..`KeyZ`,
///   `Digit0`..`Digit9`, `Escape`, `Space`, `Enter`, `Tab`, `ArrowUp`/`Down`/`Left`/`Right`,
///   `ShiftLeft`/`Right`, `ControlLeft`/`Right`, `AltLeft`/`Right`). The logical key and text
///   follow a US layout without modifiers (see [`logical_key_for`]).
/// - `{"reset": true}` — release every held key (one release message each), including a press
///   sent earlier in the same frame (see `effective_held`); returns `released`.
pub(crate) fn keyboard_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    use bevy::input::keyboard::KeyboardInput;
    let Some(params) = params.0 else {
        return Err(invalid_params("missing params"));
    };
    require_messages::<KeyboardInput>(world, "InputPlugin")?;
    let window = input_window(world);
    if params.get("reset").and_then(serde_json::Value::as_bool) == Some(true) {
        let held: Vec<KeyCode> = effective_held::<KeyCode, KeyboardInput>(world, |message| {
            Some((message.key_code, message.state == bevy::input::ButtonState::Pressed))
        });
        for key in &held {
            let name = serde_json::to_value(key)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            world.write_message(keyboard_message(*key, &name, false, window));
        }
        return Ok(json!({"reset": true, "released": held.len()}));
    }
    let key_name = params
        .get("key")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| invalid_params("missing params.key"))?;
    let key: KeyCode = serde_json::from_value(json!(key_name))
        .map_err(|err| invalid_params(format!("unknown key {key_name:?}: {err}")))?;
    let pressed = params
        .get("pressed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    world.write_message(keyboard_message(key, key_name, pressed, window));
    Ok(json!({"key": key_name, "pressed": pressed}))
}

/// The pointer this whole method drives. **Not a synthetic entity we spawn** — unlike
/// `game/gamepad`'s virtual `Gamepad`, `bevy_picking`'s own `spawn_mouse_pointer` (part of its
/// default plugin set) unconditionally spawns a `PointerId::Mouse` entity at `Startup`
/// regardless of whether a window exists — headless mode already has a real mouse pointer
/// entity, it just never receives real `PointerInput` events (those come from `WindowEvent`s
/// this mode never gets, since there's no window). `PointerId::Custom(Uuid)` exists in
/// `bevy_picking` specifically "for mocking inputs", but reusing the real `PointerId::Mouse` is
/// simpler (no new `uuid` dependency, no lazy-spawn bookkeeping) and arguably more faithful —
/// it *is* the mouse, not a stand-in for it.
pub(crate) const AGENT_POINTER: bevy::picking::pointer::PointerId = bevy::picking::pointer::PointerId::Mouse;

/// The render target the mocked pointer acts on: the offscreen capture target when one exists,
/// otherwise the primary window (when there is one). `None` in a window-less app with no
/// offscreen target — there is nowhere to point.
pub(crate) fn pointer_target(world: &mut World) -> Option<bevy::camera::NormalizedRenderTarget> {
    if let Some(target) = world.get_resource::<CaptureTarget>() {
        return Some(bevy::camera::NormalizedRenderTarget::Image(
            target.0.clone().into(),
        ));
    }
    let mut windows = world.query_filtered::<Entity, With<bevy::window::PrimaryWindow>>();
    windows
        .single(world)
        .ok()
        .and_then(|entity| {
            bevy::window::WindowRef::Primary.normalize(Some(entity))
        })
        .map(bevy::camera::NormalizedRenderTarget::Window)
}

/// The center of `target` in its own pixel space — the pointer's parking position before
/// anything has moved it. Derived from the actual target rather than a baked constant, so the
/// size and the fallback can't drift apart.
fn target_center(world: &mut World, target: &bevy::camera::NormalizedRenderTarget) -> Vec2 {
    const FALLBACK: Vec2 = Vec2::new(640.0, 400.0);
    match target {
        bevy::camera::NormalizedRenderTarget::Image(handle) => world
            .get_resource::<Assets<Image>>()
            .and_then(|images| images.get(&handle.handle))
            .map(|image| image.size().as_vec2() / 2.0)
            .unwrap_or(FALLBACK),
        bevy::camera::NormalizedRenderTarget::Window(_) => {
            let mut windows =
                world.query_filtered::<&Window, With<bevy::window::PrimaryWindow>>();
            windows
                .single(world)
                .ok()
                .map(|window| window.resolution.physical_size().as_vec2() / 2.0)
                .unwrap_or(FALLBACK)
        }
        _ => FALLBACK,
    }
}

/// The pointer's current position, read back from its own `PointerLocation` component so a
/// relative `"motion"` move (below) computes the right new absolute position — falls back to
/// the target's center if nothing has moved it yet this session.
pub(crate) fn current_pointer_location(
    world: &mut World,
    target: &bevy::camera::NormalizedRenderTarget,
) -> bevy::picking::pointer::Location {
    use bevy::picking::pointer::{Location, PointerLocation};
    let mut query = world.query::<(&bevy::picking::pointer::PointerId, &PointerLocation)>();
    query
        .iter(world)
        .find(|(id, _)| **id == AGENT_POINTER)
        .and_then(|(_, loc)| loc.location.clone())
        .unwrap_or(Location {
            target: target.clone(),
            position: target_center(world, target),
        })
}

/// `game/mouse` — mocks real mouse button/motion/wheel/cursor-position state. Buttons and
/// motion/wheel deltas are injected as the messages winit would send (`MouseButtonInput`,
/// `MouseMotion`, `MouseWheel`), which bevy's input systems fold into the resources input
/// crates' bindings read (`ButtonInput<MouseButton>`, `AccumulatedMouseMotion`,
/// `AccumulatedMouseScroll`). Cursor position and clicks go through `bevy_picking`'s
/// real event pipeline instead (`PointerInput`/`PointerAction` — see [`AGENT_POINTER`]'s doc
/// comment) since UI hover/click hit-testing needs a *position*, which the button/motion
/// resources above don't carry — this is the mechanism that makes clicking an actual UI button
/// (as opposed to just a raw mouse-bound gameplay action) possible at all through this tool.
///
/// A real mouse click drives both mechanisms simultaneously in real life (`ButtonInput` for
/// direct mouse-bound gameplay bindings, `PointerInput` for UI hit-testing), so `"button"`
/// below updates both at once for `Left`/`Right`/`Middle` (mapped to `PointerButton`'s
/// `Primary`/`Secondary`/`Middle` — `Back`/`Forward`/`Other` update `ButtonInput` only, since
/// `PointerButton` has no equivalent).
///
/// Params:
/// - `{"input":"button","button":"Left","pressed":true}` — `Left`/`Right`/`Middle`/`Back`/
///   `Forward` (matches `MouseButton`). Level-triggered: held until an explicit
///   `pressed:false` call.
/// - `{"input":"motion","dx":10,"dy":-5}` — a *relative* delta, matching real mouse-motion
///   events: sets this tick's `AccumulatedMouseMotion` (for camera-look-style bindings) and
///   also moves the tracked cursor position by the same delta (for hover), mirroring how a
///   single physical mouse movement feeds both systems in reality regardless of which one a
///   given game state is actually listening to.
/// - `{"input":"move_to","x":640,"y":400}` — sets the cursor to an *absolute* position in the
///   same pixel space `game/screenshot` captures, for UI hover/click testing when you already
///   know where something is from a screenshot or a `game/ui` dump. Doesn't touch
///   `AccumulatedMouseMotion` — this is a convenience teleport, not a simulated drag.
/// - `{"input":"wheel","x":0,"y":1,"unit":"Line"}` — `unit` is `Line` (default) or `Pixel`,
///   matching `MouseScrollUnit`.
/// - `{"input":"reset"}` — releases every mouse button (both mechanisms; including a press sent
///   earlier in the same frame, see `effective_held`) and zeros the motion/wheel accumulators;
///   returns `released`. Doesn't move the cursor back to center.
///
/// Buttons are injected as real `MouseButtonInput` messages (bevy's `mouse_button_input_system`
/// applies them on the next frame's `PreUpdate`), so `just_pressed`/`just_released` work — see
/// [`keyboard_method`] for why a direct `ButtonInput::press` doesn't.
pub(crate) fn mouse_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    use bevy::input::ButtonState;
    use bevy::input::mouse::{
        AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButtonInput, MouseScrollUnit,
    };
    use bevy::input::touch::TouchPhase;
    use bevy::picking::pointer::{PointerAction, PointerButton, PointerInput};

    let Some(params) = params.0 else {
        return Err(invalid_params("missing params"));
    };
    let input = params
        .get("input")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| invalid_params("missing params.input"))?;
    let target = pointer_target(world);

    match input {
        "button" => {
            let button_name = params
                .get("button")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid_params("missing params.button"))?;
            let button = parse_mouse_button(button_name)
                .ok_or_else(|| invalid_params(format!("unknown button {button_name:?}")))?;
            let pressed = params
                .get("pressed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            // A real `MouseButtonInput` message, not `ButtonInput::press`: the direct write
            // loses `just_pressed` to `mouse_button_input_system`'s `clear()` (see
            // `keyboard_method`'s doc comment — same schedule problem).
            require_messages::<MouseButtonInput>(world, "InputPlugin")?;
            let window = input_window(world);
            world.write_message(MouseButtonInput {
                button,
                state: if pressed { ButtonState::Pressed } else { ButtonState::Released },
                window,
            });
            if let (Some(pointer_button), Some(target)) =
                (mouse_button_to_pointer_button(button), target)
            {
                let location = current_pointer_location(world, &target);
                let action = if pressed {
                    PointerAction::Press(pointer_button)
                } else {
                    PointerAction::Release(pointer_button)
                };
                world.write_message(PointerInput::new(AGENT_POINTER, location, action));
            }
            Ok(json!({"button": button_name, "pressed": pressed}))
        }
        "motion" => {
            let dx = params.get("dx").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let dy = params.get("dy").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let delta = Vec2::new(dx, dy);
            // A direct `insert_resource(AccumulatedMouseMotion{..})` doesn't stick: Bevy's own
            // `accumulate_mouse_motion_system` (bevy_input-0.19.0/src/mouse.rs:259-268)
            // unconditionally overwrites this resource from `MouseMotion` events every frame
            // ("reset to zero every frame", per its own doc comment) — it ran before our BRP
            // write reached the world in one live test, wiping the value before an input
            // crate's reader ever saw it (confirmed: `look_yaw` stayed exactly 0.0 after a
            // `dx: 200` call that should have turned the camera). Writing a real `MouseMotion`
            // event instead lets that system pick it up in its own scheduled slot, whichever
            // frame that lands on — the same mechanism a real winit mouse-delta uses.
            world.write_message(bevy::input::mouse::MouseMotion { delta });
            if let Some(target) = target {
                let mut location = current_pointer_location(world, &target);
                location.position += delta;
                world.write_message(PointerInput::new(
                    AGENT_POINTER,
                    location,
                    PointerAction::Move { delta },
                ));
            }
            Ok(json!({"dx": dx, "dy": dy}))
        }
        "move_to" => {
            let Some(target) = target else {
                return Err(BrpError::internal(
                    "no pointer target (no offscreen target configured and no primary window)",
                ));
            };
            let x = params.get("x").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let y = params.get("y").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let previous = current_pointer_location(world, &target);
            let position = Vec2::new(x, y);
            let location = bevy::picking::pointer::Location {
                target: previous.target,
                position,
            };
            world.write_message(PointerInput::new(
                AGENT_POINTER,
                location,
                PointerAction::Move {
                    delta: position - previous.position,
                },
            ));
            Ok(json!({"x": x, "y": y}))
        }
        "wheel" => {
            let x = params.get("x").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let y = params.get("y").and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
            let unit_name = params
                .get("unit")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Line");
            let unit = match unit_name {
                "Line" => MouseScrollUnit::Line,
                "Pixel" => MouseScrollUnit::Pixel,
                other => {
                    return Err(invalid_params(format!(
                        "unknown scroll unit {other:?} (expected Line|Pixel)"
                    )));
                }
            };
            // Same reasoning as `"motion"` above: a real `MouseWheel` event, not a direct
            // resource write, so `accumulate_mouse_scroll_system` computes
            // `AccumulatedMouseScroll` on its own terms. `window: Entity::PLACEHOLDER` is safe
            // here — that system never reads the field, it only exists for consumers that care
            // which window received the scroll.
            world.write_message(bevy::input::mouse::MouseWheel {
                unit,
                x,
                y,
                window: Entity::PLACEHOLDER,
                phase: TouchPhase::Moved,
            });
            if let Some(target) = target {
                let location = current_pointer_location(world, &target);
                world.write_message(PointerInput::new(
                    AGENT_POINTER,
                    location,
                    PointerAction::Scroll {
                        unit,
                        x,
                        y,
                        phase: TouchPhase::Moved,
                    },
                ));
            }
            Ok(json!({"x": x, "y": y, "unit": unit_name}))
        }
        "reset" => {
            require_messages::<MouseButtonInput>(world, "InputPlugin")?;
            let window = input_window(world);
            let held: Vec<MouseButton> =
                effective_held::<MouseButton, MouseButtonInput>(world, |message| {
                    Some((message.button, message.state == ButtonState::Pressed))
                });
            let released = held.len();
            for button in held {
                world.write_message(MouseButtonInput {
                    button,
                    state: ButtonState::Released,
                    window,
                });
            }
            if let Some(target) = target {
                let location = current_pointer_location(world, &target);
                for button in [
                    PointerButton::Primary,
                    PointerButton::Secondary,
                    PointerButton::Middle,
                ] {
                    world.write_message(PointerInput::new(
                        AGENT_POINTER,
                        location.clone(),
                        PointerAction::Release(button),
                    ));
                }
            }
            world.insert_resource(AccumulatedMouseMotion { delta: Vec2::ZERO });
            world.insert_resource(AccumulatedMouseScroll {
                unit: MouseScrollUnit::Line,
                delta: Vec2::ZERO,
            });
            Ok(json!({"reset": true, "released": released}))
        }
        other => Err(invalid_params(format!(
            "unknown input {other:?} (expected button|motion|move_to|wheel|reset)"
        ))),
    }
}

pub(crate) fn parse_mouse_button(name: &str) -> Option<MouseButton> {
    Some(match name {
        "Left" => MouseButton::Left,
        "Right" => MouseButton::Right,
        "Middle" => MouseButton::Middle,
        "Back" => MouseButton::Back,
        "Forward" => MouseButton::Forward,
        _ => return None,
    })
}

pub(crate) fn mouse_button_to_pointer_button(
    button: MouseButton,
) -> Option<bevy::picking::pointer::PointerButton> {
    match button {
        MouseButton::Left => Some(bevy::picking::pointer::PointerButton::Primary),
        MouseButton::Right => Some(bevy::picking::pointer::PointerButton::Secondary),
        MouseButton::Middle => Some(bevy::picking::pointer::PointerButton::Middle),
        MouseButton::Back | MouseButton::Forward | MouseButton::Other(_) => None,
    }
}
