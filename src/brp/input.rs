//! Device-level input mocks: `game/keyboard`, `game/mouse`, `game/gamepad`. Each injects the
//! messages/events the real input backend sends, so the app's own input systems see a
//! physical device (see the "Hard-won invariants" in AGENTS.md for why never a direct write).

use super::*;
use bevy::input::gamepad::GamepadInput;

/// Marks the one synthetic gamepad entity `gamepad_method` mocks input on — spawned lazily on
/// first use, not at `Startup`, so a session that never touches `game/gamepad` never pays for
/// it. Distinct from [`Gamepad`] itself only so this entity is unambiguously identifiable
/// (`world.query`-able) as agent-injected rather than a real, `bevy_gilrs`-detected controller —
/// nothing reads this marker at runtime.
#[derive(Component)]
pub(crate) struct AgentVirtualGamepad;

/// How many frames a tap holds its key or button when the call names none.
pub(crate) const DEFAULT_TAP_FRAMES: u32 = 2;
/// The longest a tap holds (10 s at 60 fps).
pub(crate) const MAX_TAP_FRAMES: u32 = 600;

/// The releases of taps still held (`tap: true` on a key, a mouse button or a gamepad
/// button): each is the device call that lets go, run after its frames (review_0004 D04).
/// A tap is a press now and its release later, through the same device methods as any other
/// input, so it records and replays like one, and works the same from `keyboard_input`,
/// `input_sequence` and `step_frames`' `inputs`.
#[derive(Resource, Default)]
pub(crate) struct PendingTaps(Vec<PendingTap>);

impl PendingTaps {
    /// No tap is waiting for its release.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

struct PendingTap {
    device: &'static str,
    release: serde_json::Value,
    frames: u32,
    /// Set at the end of the frame the press was made: the countdown starts on the next one,
    /// so the key is down for exactly `frames` frames.
    armed: bool,
}

/// `tap` and `hold_frames`, checked: `Some(frames)` for a tap. A tap is a press, so
/// `pressed: false` with it is the caller's mistake.
fn tap_frames(
    tap: Option<bool>,
    hold_frames: Option<u32>,
    pressed: Option<bool>,
) -> Result<Option<u32>, MethodError> {
    if tap != Some(true) {
        return match hold_frames {
            Some(_) => Err(invalid_params("hold_frames applies to tap: true")),
            None => Ok(None),
        };
    }
    if pressed == Some(false) {
        return Err(invalid_params(
            "tap: true presses and then releases; leave out pressed",
        ));
    }
    let frames = hold_frames.unwrap_or(DEFAULT_TAP_FRAMES);
    if !(1..=MAX_TAP_FRAMES).contains(&frames) {
        return Err(invalid_params(format!(
            "hold_frames: {frames} is not in 1..={MAX_TAP_FRAMES}"
        )));
    }
    Ok(Some(frames))
}

/// `tap`/`hold_frames` on an input that isn't a button: the caller's mistake.
fn no_tap(tap: Option<bool>, hold_frames: Option<u32>) -> Result<(), MethodError> {
    if tap.is_some() || hold_frames.is_some() {
        return Err(invalid_params(
            "tap and hold_frames apply to a key or a button (input \"button\")",
        ));
    }
    Ok(())
}

/// Queues the release of a tap just pressed.
fn queue_release(world: &mut World, device: &'static str, release: serde_json::Value, frames: u32) {
    world
        .get_resource_or_insert_with(PendingTaps::default)
        .0
        .push(PendingTap {
            device,
            release,
            frames,
            armed: false,
        });
}

/// Cancels any queued tap releases for `device` (called on `reset` so a stale tap cannot
/// prematurely release a later press — review_0005 E10).
fn cancel_pending_taps(world: &mut World, device: &str) {
    if let Some(mut pending) = world.get_resource_mut::<PendingTaps>() {
        pending.0.retain(|tap| tap.device != device);
    }
}

/// `HarnessDispatch`, after the frame's requests (and `Last`'s scripted step inputs): counts
/// the held taps down and lets go of those that are done.
pub(crate) fn release_taps(world: &mut World) {
    let Some(mut pending) = world.get_resource_mut::<PendingTaps>() else {
        return;
    };
    if pending.0.is_empty() {
        return;
    }
    let mut due = Vec::new();
    pending.0.retain_mut(|tap| {
        if !tap.armed {
            tap.armed = true;
            return true;
        }
        tap.frames -= 1;
        if tap.frames == 0 {
            due.push((tap.device, std::mem::take(&mut tap.release)));
            false
        } else {
            true
        }
    });
    for (device, release) in due {
        if let Err(err) = run_device_call(world, device, release) {
            warn!(
                "bevy_mcp_harness: releasing a tap ({device}) failed: {}",
                err.message
            );
        }
    }
}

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
pub(crate) fn gamepad_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    use bevy::input::gamepad::{
        RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
    };
    let params: GamepadParams = parse_params(params.0)?;
    if !matches!(params.input, GamepadInputKind::Button) {
        no_tap(params.tap, params.hold_frames)?;
    }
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
        RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            gamepad_entity,
            button,
            value,
        ))
    };
    let axis_event = |axis, value| {
        RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(gamepad_entity, axis, value))
    };

    match params.input {
        GamepadInputKind::Button => {
            let name = params
                .button
                .ok_or_else(|| invalid_params("missing button"))?;
            let button = parse_gamepad_button(&name)
                .ok_or_else(|| invalid_params(format!("unknown button {name:?}")))?;
            let tap = tap_frames(params.tap, params.hold_frames, params.pressed)?;
            let pressed = params.pressed.unwrap_or(true);
            // `1.0`/`0.0` is what a real digital button reports through this same path.
            world.write_message(button_event(button, if pressed { 1.0 } else { 0.0 }));
            let mut answer =
                json!({"gamepad_entity": gamepad_entity, "button": name, "pressed": pressed});
            if let Some(frames) = tap {
                let release = json!({"input": "button", "button": name, "pressed": false});
                queue_release(world, "gamepad", release, frames);
                answer["tap"] = json!({"hold_frames": frames});
            }
            Ok(answer)
        }
        GamepadInputKind::Axis => {
            let name = params.axis.ok_or_else(|| invalid_params("missing axis"))?;
            let axis = parse_gamepad_axis(&name)
                .ok_or_else(|| invalid_params(format!("unknown axis {name:?}")))?;
            let value = params
                .value
                .ok_or_else(|| invalid_params("missing value"))?;
            // Checked after the cast: a finite f64 like 1e300 is an infinite f32.
            let value = Some(value as f32)
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid_params("value must be a finite f32"))?;
            world.write_message(axis_event(axis, value));
            Ok(json!({"gamepad_entity": gamepad_entity, "axis": name, "value": value}))
        }
        GamepadInputKind::Reset => {
            cancel_pending_taps(world, "gamepad");
            let released: Vec<RawGamepadEvent> = effective_gamepad_values(world, gamepad_entity)
                .into_iter()
                .filter(|(_, value)| *value != 0.0)
                .map(|(input, _)| match input {
                    GamepadInput::Button(button) => button_event(button, 0.0),
                    GamepadInput::Axis(axis) => axis_event(axis, 0.0),
                })
                .collect();
            let count = released.len();
            for event in released {
                world.write_message(event);
            }
            Ok(json!({"gamepad_entity": gamepad_entity, "reset": true, "released": count}))
        }
    }
}

/// `game/gamepad` params (see [`gamepad_method`]). A flat struct, not a serde-tagged enum:
/// serde buffers a tagged enum's fields, and `parse_params` could no longer name a wrongly
/// typed one. Each `input` arm checks the fields it needs.
#[derive(serde::Deserialize)]
struct GamepadParams {
    input: GamepadInputKind,
    button: Option<String>,
    pressed: Option<bool>,
    tap: Option<bool>,
    hold_frames: Option<u32>,
    axis: Option<String>,
    value: Option<f64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum GamepadInputKind {
    Button,
    Axis,
    Reset,
}

/// The virtual pad's button and axis values once this frame's pending `RawGamepadEvent`s land —
/// the gamepad counterpart of [`effective_held`]: a press sent earlier in the same frame is
/// still only a message.
fn effective_gamepad_values(world: &World, gamepad_entity: Entity) -> Vec<(GamepadInput, f32)> {
    use bevy::input::gamepad::RawGamepadEvent;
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
    values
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
    state
        .into_iter()
        .filter(|(_, pressed)| *pressed)
        .map(|(button, _)| button)
        .collect()
}

/// The window entity injected input messages claim to come from: the primary window when one
/// exists, else `Entity::PLACEHOLDER` (headless — bevy's input systems never read the field;
/// it only exists for consumers that care which window received the input).
pub(crate) fn input_window(world: &mut World) -> Entity {
    let mut windows = world.query_filtered::<Entity, With<bevy::window::PrimaryWindow>>();
    windows.single(world).unwrap_or(Entity::PLACEHOLDER)
}

/// Errors unless messages of type `M` are registered (their plugin — `InputPlugin` for the
/// device messages — was added). `World::write_message` on an unregistered type only logs, and
/// the mock would silently do nothing.
pub(crate) fn require_messages<M: bevy::ecs::message::Message>(
    world: &World,
    plugin: &str,
) -> Result<(), MethodError> {
    if world.contains_resource::<bevy::ecs::message::Messages<M>>() {
        Ok(())
    } else {
        Err(MethodError::internal(format!(
            "{} messages are not registered — the host has no {plugin}",
            std::any::type_name::<M>()
        )))
    }
}

/// The printable keys of a US layout: key, the character it types, the character it types with
/// Shift held. The one table both directions read — [`logical_key_for`] (key → what it types)
/// and [`key_for_char`] (character → which key, with or without Shift, `game/type`).
const US_LAYOUT: &[(KeyCode, char, char)] = &[
    (KeyCode::KeyA, 'a', 'A'),
    (KeyCode::KeyB, 'b', 'B'),
    (KeyCode::KeyC, 'c', 'C'),
    (KeyCode::KeyD, 'd', 'D'),
    (KeyCode::KeyE, 'e', 'E'),
    (KeyCode::KeyF, 'f', 'F'),
    (KeyCode::KeyG, 'g', 'G'),
    (KeyCode::KeyH, 'h', 'H'),
    (KeyCode::KeyI, 'i', 'I'),
    (KeyCode::KeyJ, 'j', 'J'),
    (KeyCode::KeyK, 'k', 'K'),
    (KeyCode::KeyL, 'l', 'L'),
    (KeyCode::KeyM, 'm', 'M'),
    (KeyCode::KeyN, 'n', 'N'),
    (KeyCode::KeyO, 'o', 'O'),
    (KeyCode::KeyP, 'p', 'P'),
    (KeyCode::KeyQ, 'q', 'Q'),
    (KeyCode::KeyR, 'r', 'R'),
    (KeyCode::KeyS, 's', 'S'),
    (KeyCode::KeyT, 't', 'T'),
    (KeyCode::KeyU, 'u', 'U'),
    (KeyCode::KeyV, 'v', 'V'),
    (KeyCode::KeyW, 'w', 'W'),
    (KeyCode::KeyX, 'x', 'X'),
    (KeyCode::KeyY, 'y', 'Y'),
    (KeyCode::KeyZ, 'z', 'Z'),
    (KeyCode::Digit1, '1', '!'),
    (KeyCode::Digit2, '2', '@'),
    (KeyCode::Digit3, '3', '#'),
    (KeyCode::Digit4, '4', '$'),
    (KeyCode::Digit5, '5', '%'),
    (KeyCode::Digit6, '6', '^'),
    (KeyCode::Digit7, '7', '&'),
    (KeyCode::Digit8, '8', '*'),
    (KeyCode::Digit9, '9', '('),
    (KeyCode::Digit0, '0', ')'),
    (KeyCode::Minus, '-', '_'),
    (KeyCode::Equal, '=', '+'),
    (KeyCode::BracketLeft, '[', '{'),
    (KeyCode::BracketRight, ']', '}'),
    (KeyCode::Backslash, '\\', '|'),
    (KeyCode::Semicolon, ';', ':'),
    (KeyCode::Quote, '\'', '"'),
    (KeyCode::Comma, ',', '<'),
    (KeyCode::Period, '.', '>'),
    (KeyCode::Slash, '/', '?'),
    (KeyCode::Backquote, '`', '~'),
    (KeyCode::Space, ' ', ' '),
];

/// The logical key and text a US-layout keyboard produces for `key` — what winit would put in
/// `KeyboardInput::logical_key`/`text`. Printable keys ([`US_LAYOUT`]) produce their character,
/// shifted when `shift` is held (`KeyA` → `"a"`, with Shift `"A"`; `Digit1` with Shift `"!"`),
/// and text, so text-input widgets receive them; named keys (`Escape`, `Enter`, `ArrowUp`,
/// `F1`, …) map to the `Key` variant of the same name, with the `Left`/`Right` suffix stripped
/// from modifiers (`ShiftLeft` → `Shift`); anything else is `Key::Unidentified`. Control/Alt
/// are not applied (a held Control does not turn `KeyC` into a copy shortcut's text).
pub(crate) fn logical_key_for(
    key: KeyCode,
    name: &str,
    shift: bool,
) -> (bevy::input::keyboard::Key, Option<String>) {
    use bevy::input::keyboard::{Key, NativeKey};
    if let Some(&(_, plain, shifted)) = US_LAYOUT.iter().find(|(code, ..)| *code == key) {
        if key == KeyCode::Space {
            return (Key::Space, Some(" ".to_owned()));
        }
        let character = if shift { shifted } else { plain }.to_string();
        return (Key::Character(character.as_str().into()), Some(character));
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

/// The US-layout key that types `character`, and whether Shift must be held — the inverse of
/// [`logical_key_for`] over [`US_LAYOUT`]. `None` for characters no US key types (`é`, `日`).
pub(crate) fn key_for_char(character: char) -> Option<(KeyCode, bool)> {
    US_LAYOUT.iter().find_map(|&(key, plain, shifted)| {
        if character == plain {
            Some((key, false))
        } else if character == shifted {
            Some((key, true))
        } else {
            None
        }
    })
}

/// Whether a Shift key is held, counting presses/releases injected earlier this frame (the
/// same view `reset` uses — a Shift press and a letter sent in one frame type a capital).
pub(crate) fn shift_held(world: &World) -> bool {
    use bevy::input::keyboard::KeyboardInput;
    effective_held::<KeyCode, KeyboardInput>(world, |message| {
        Some((
            message.key_code,
            message.state == bevy::input::ButtonState::Pressed,
        ))
    })
    .iter()
    .any(|key| matches!(key, KeyCode::ShiftLeft | KeyCode::ShiftRight))
}

/// One injected `KeyboardInput` message for `key` (see [`keyboard_method`]).
pub(crate) fn keyboard_message(
    key: KeyCode,
    name: &str,
    pressed: bool,
    shift: bool,
    window: Entity,
) -> bevy::input::keyboard::KeyboardInput {
    let (logical_key, text) = logical_key_for(key, name, shift);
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
/// **Why not `ButtonInput::press` directly:** methods run in `HarnessDispatch`, after `Last`;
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
///   follow a US layout, with a held Shift applied (see [`logical_key_for`]).
/// - `{"reset": true}` — release every held key (one release message each), including a press
///   sent earlier in the same frame (see `effective_held`); returns `released`.
pub(crate) fn keyboard_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    use bevy::input::keyboard::KeyboardInput;
    let params: KeyboardParams = parse_params(params.0)?;
    require_messages::<KeyboardInput>(world, "InputPlugin")?;
    let window = input_window(world);
    if params.reset == Some(true) {
        no_tap(params.tap, params.hold_frames)?;
        cancel_pending_taps(world, "keyboard");
        let held: Vec<KeyCode> = effective_held::<KeyCode, KeyboardInput>(world, |message| {
            Some((
                message.key_code,
                message.state == bevy::input::ButtonState::Pressed,
            ))
        });
        for key in &held {
            let name = serde_json::to_value(key)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            world.write_message(keyboard_message(*key, &name, false, false, window));
        }
        return Ok(json!({"reset": true, "released": held.len()}));
    }
    let name = params
        .key
        .ok_or_else(|| invalid_params("missing key (or reset: true)"))?;
    let key = parse_key(&name)?;
    let tap = tap_frames(params.tap, params.hold_frames, params.pressed)?;
    let pressed = params.pressed.unwrap_or(true);
    let shift = shift_held(world);
    world.write_message(keyboard_message(key, &name, pressed, shift, window));
    let mut answer = json!({"key": name, "pressed": pressed});
    if let Some(frames) = tap {
        queue_release(
            world,
            "keyboard",
            json!({"key": name, "pressed": false}),
            frames,
        );
        answer["tap"] = json!({"hold_frames": frames});
    }
    Ok(answer)
}

/// The key names an agent reaches for that aren't `KeyCode` names, and the name meant.
const KEY_ALIASES: &[(&str, &str)] = &[
    ("esc", "Escape"),
    ("return", "Enter"),
    ("ctrl", "ControlLeft"),
    ("control", "ControlLeft"),
    ("shift", "ShiftLeft"),
    ("alt", "AltLeft"),
    ("option", "AltLeft"),
    ("cmd", "SuperLeft"),
    ("command", "SuperLeft"),
    ("super", "SuperLeft"),
    ("meta", "SuperLeft"),
    ("win", "SuperLeft"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("del", "Delete"),
    ("ins", "Insert"),
    ("pgup", "PageUp"),
    ("pgdn", "PageDown"),
    ("pagedn", "PageDown"),
    ("spacebar", "Space"),
    (" ", "Space"),
    ("bksp", "Backspace"),
    ("back", "Backspace"),
    ("capslock", "CapsLock"),
    ("-", "Minus"),
    ("=", "Equal"),
    (",", "Comma"),
    (".", "Period"),
    ("/", "Slash"),
    (";", "Semicolon"),
    ("'", "Quote"),
    ("`", "Backquote"),
    ("[", "BracketLeft"),
    ("]", "BracketRight"),
    ("\\", "Backslash"),
];

/// A `KeyCode` by its exact name. An unknown name answers with the name meant, when there is
/// one (`Esc` → `Escape`, `w` → `KeyW`, `5` → `Digit5`, `escape` → `Escape`), and the naming
/// pattern, instead of every variant serde knows (1.6 KB; review_0004 D11).
pub(crate) fn parse_key(name: &str) -> Result<KeyCode, MethodError> {
    if let Ok(key) = serde_json::from_value::<KeyCode>(json!(name)) {
        return Ok(key);
    }
    let lower = name.trim().to_lowercase();
    let mut candidates: Vec<String> = Vec::new();
    if let Some((_, meant)) = KEY_ALIASES.iter().find(|(alias, _)| *alias == lower) {
        candidates.push((*meant).to_owned());
    }
    let mut chars = lower.chars();
    if let (Some(single), None) = (chars.next(), chars.next()) {
        if single.is_ascii_alphabetic() {
            candidates.push(format!("Key{}", single.to_ascii_uppercase()));
        } else if single.is_ascii_digit() {
            candidates.push(format!("Digit{single}"));
        }
    }
    for side in ["shift", "control", "alt", "super"] {
        for (suffix, cap) in [("left", "Left"), ("right", "Right")] {
            if lower == format!("{side}{suffix}") || lower == format!("{side}_{suffix}") {
                let mut word = side.to_owned();
                word[..1].make_ascii_uppercase();
                candidates.push(format!("{word}{cap}"));
            }
        }
    }
    // The right name in the wrong case (`escape`, `keyw`, `arrowup`), read off serde's own
    // list of variants: what `KeyCode` accepts is exactly what its error names.
    let listed = serde_json::from_value::<KeyCode>(json!("\u{0}"))
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    let variants: Vec<&str> = listed.split('`').skip(3).step_by(2).collect();
    if let Some(variant) = variants.iter().find(|v| v.to_lowercase() == lower) {
        candidates.push((*variant).to_owned());
    }
    if candidates.is_empty()
        && let Some((variant, distance)) = variants
            .iter()
            .map(|v| (*v, crate::mcp::edit_distance(&v.to_lowercase(), &lower)))
            .min_by_key(|(_, distance)| *distance)
        && distance <= 2
    {
        candidates.push(variant.to_owned());
    }
    let hint = match candidates.first() {
        Some(meant) => format!(" — did you mean `{meant}`?"),
        None => String::new(),
    };
    Err(invalid_params(format!(
        "unknown key {name:?}{hint} Keys are KeyCode names: KeyA…KeyZ, Digit0…Digit9, Space, \
         Enter, Escape, Tab, Backspace, ArrowUp/ArrowDown/ArrowLeft/ArrowRight, ShiftLeft, \
         ControlLeft, AltLeft, F1…F12, Minus, Equal, Comma, Period, Slash."
    )))
}

/// The most characters one `game/type` call types.
pub(crate) const MAX_TYPE_CHARS: usize = 2000;

/// `game/type` — types a string: for each character, the key presses a person on a US layout
/// makes (Shift down, key down, key up, Shift up for `"A"` or `"!"`), all injected as
/// `KeyboardInput` messages this frame. Bevy's input systems and text-input widgets read every
/// message of a frame in order, so one call types the whole string; a game that reads
/// `ButtonInput::just_pressed` sees each key once. `\n` is Enter, `\t` is Tab, `\u{8}`
/// (`\b` in JSON) is Backspace — to clear a field before typing. A character no
/// US key types (`é`, `日`) is sent the way an IME commits it: a `KeyboardInput` carrying that
/// character as its logical key and text, with an unidentified key code.
///
/// Params: `{"text": "Bob 7!"}`. Returns `{"typed": <characters>, "messages": <count>}`.
pub(crate) fn type_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKeyCode};
    #[derive(serde::Deserialize)]
    struct TypeParams {
        text: String,
    }
    let TypeParams { text } = parse_params(params.0)?;
    let count = text.chars().count();
    if count > MAX_TYPE_CHARS {
        return Err(invalid_params(format!(
            "text is {count} characters; at most {MAX_TYPE_CHARS} per call"
        )));
    }
    require_messages::<KeyboardInput>(world, "InputPlugin")?;
    let window = input_window(world);
    let shift_down = shift_held(world);
    let mut messages = Vec::new();
    let tap = |key: KeyCode, shift: bool, messages: &mut Vec<KeyboardInput>| {
        let name = serde_json::to_value(key)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        messages.push(keyboard_message(key, &name, true, shift, window));
        messages.push(keyboard_message(key, &name, false, shift, window));
    };
    for character in text.chars() {
        match character {
            '\n' | '\r' => tap(KeyCode::Enter, shift_down, &mut messages),
            '\t' => tap(KeyCode::Tab, shift_down, &mut messages),
            '\u{8}' => tap(KeyCode::Backspace, shift_down, &mut messages),
            _ => match key_for_char(character) {
                Some((key, needs_shift)) if needs_shift && !shift_down => {
                    messages.push(keyboard_message(
                        KeyCode::ShiftLeft,
                        "ShiftLeft",
                        true,
                        true,
                        window,
                    ));
                    tap(key, true, &mut messages);
                    messages.push(keyboard_message(
                        KeyCode::ShiftLeft,
                        "ShiftLeft",
                        false,
                        false,
                        window,
                    ));
                }
                Some((key, _)) => tap(key, shift_down, &mut messages),
                None => {
                    let text: bevy::platform::prelude::String = character.to_string();
                    for state in [
                        bevy::input::ButtonState::Pressed,
                        bevy::input::ButtonState::Released,
                    ] {
                        messages.push(KeyboardInput {
                            key_code: KeyCode::Unidentified(NativeKeyCode::Unidentified),
                            logical_key: Key::Character(text.as_str().into()),
                            state,
                            text: (state == bevy::input::ButtonState::Pressed)
                                .then(|| text.as_str().into()),
                            repeat: false,
                            window,
                        });
                    }
                }
            },
        }
    }
    let sent = messages.len();
    for message in messages {
        world.write_message(message);
    }
    Ok(json!({"typed": count, "messages": sent}))
}

/// `game/keyboard` params (see [`keyboard_method`]).
#[derive(serde::Deserialize)]
struct KeyboardParams {
    reset: Option<bool>,
    key: Option<String>,
    pressed: Option<bool>,
    tap: Option<bool>,
    hold_frames: Option<u32>,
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
pub(crate) const AGENT_POINTER: bevy::picking::pointer::PointerId =
    bevy::picking::pointer::PointerId::Mouse;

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
        .and_then(|entity| bevy::window::WindowRef::Primary.normalize(Some(entity)))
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
            let mut windows = world.query_filtered::<&Window, With<bevy::window::PrimaryWindow>>();
            windows
                .single(world)
                .ok()
                .map(|window| window.resolution.physical_size().as_vec2() / 2.0)
                .unwrap_or(FALLBACK)
        }
        _ => FALLBACK,
    }
}

/// The pointer's current position **in screenshot pixels** (physical), read back from its own
/// `PointerLocation` component so a relative `"motion"` move (below) computes the right new
/// absolute position — falls back to the target's center if nothing has moved it yet this
/// session.
///
/// Every position the harness exchanges with an agent is physical: screenshots, `game/ui`
/// rects and the entity tables share that space. bevy_picking keeps a *window* pointer in
/// logical pixels (an image target's scale is 1), so positions cross that boundary through
/// [`pointer_scale`] here and in [`to_picking`] — writing physical pixels to a window pointer
/// put every click at twice the distance on a scale-2 display, off the window.
pub(crate) fn current_pointer_location(
    world: &mut World,
    target: &bevy::camera::NormalizedRenderTarget,
) -> bevy::picking::pointer::Location {
    use bevy::picking::pointer::{Location, PointerLocation};
    let mut query = world.query::<(&bevy::picking::pointer::PointerId, &PointerLocation)>();
    let found = query
        .iter(world)
        .find(|(id, _)| **id == AGENT_POINTER)
        .and_then(|(_, loc)| loc.location.clone());
    match found {
        Some(mut location) => {
            location.position *= pointer_scale(world, &location.target);
            location
        }
        None => Location {
            target: target.clone(),
            position: target_center(world, target),
        },
    }
}

/// Physical pixels per bevy_picking pointer unit on `target`: the window's scale factor for a
/// window, 1 for an image.
pub(crate) fn pointer_scale(
    world: &mut World,
    target: &bevy::camera::NormalizedRenderTarget,
) -> f32 {
    let bevy::camera::NormalizedRenderTarget::Window(window) = target else {
        return 1.0;
    };
    world
        .get::<Window>(window.entity())
        .map_or(1.0, |window| window.resolution.scale_factor())
}

/// A physical-pixel location (the harness's space) as bevy_picking expects it on its target.
fn to_picking(
    world: &mut World,
    mut location: bevy::picking::pointer::Location,
) -> bevy::picking::pointer::Location {
    location.position /= pointer_scale(world, &location.target);
    location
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
pub(crate) fn mouse_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: MouseParams = parse_params(params.0)?;
    if !matches!(params.input, MouseInputKind::Button) {
        no_tap(params.tap, params.hold_frames)?;
    }
    let target = pointer_target(world);
    let xy = Vec2::new(params.x.unwrap_or(0.0), params.y.unwrap_or(0.0));
    match params.input {
        MouseInputKind::Button => {
            let button = params
                .button
                .ok_or_else(|| invalid_params("missing button"))?;
            let tap = tap_frames(params.tap, params.hold_frames, params.pressed)?;
            let mut answer = mouse_button(world, target, &button, params.pressed.unwrap_or(true))?;
            if let Some(frames) = tap {
                let release = json!({"input": "button", "button": button, "pressed": false});
                queue_release(world, "mouse", release, frames);
                answer["tap"] = json!({"hold_frames": frames});
            }
            Ok(answer)
        }
        MouseInputKind::Motion => {
            let delta = Vec2::new(params.dx.unwrap_or(0.0), params.dy.unwrap_or(0.0));
            mouse_motion(world, target, delta)
        }
        MouseInputKind::MoveTo => mouse_move_to(world, target, xy),
        MouseInputKind::Wheel => mouse_wheel(world, target, xy, params.unit.unwrap_or_default()),
        MouseInputKind::Reset => mouse_reset(world, target),
    }
}

/// `game/mouse` params (see [`mouse_method`]); flat for the same reason as [`GamepadParams`].
/// `x`/`y` are the `move_to` position or the `wheel` amount.
#[derive(serde::Deserialize)]
struct MouseParams {
    input: MouseInputKind,
    button: Option<String>,
    pressed: Option<bool>,
    tap: Option<bool>,
    hold_frames: Option<u32>,
    dx: Option<f32>,
    dy: Option<f32>,
    x: Option<f32>,
    y: Option<f32>,
    unit: Option<ScrollUnit>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum MouseInputKind {
    Button,
    Motion,
    MoveTo,
    Wheel,
    Reset,
}

/// `MouseScrollUnit` by name (`Line` — the default — or `Pixel`).
#[derive(serde::Deserialize, serde::Serialize, Clone, Copy, Default)]
enum ScrollUnit {
    #[default]
    Line,
    Pixel,
}

/// `{"input": "button"}`.
fn mouse_button(
    world: &mut World,
    target: Option<bevy::camera::NormalizedRenderTarget>,
    name: &str,
    pressed: bool,
) -> MethodResult {
    use bevy::input::ButtonState;
    use bevy::input::mouse::MouseButtonInput;
    use bevy::picking::pointer::{PointerAction, PointerInput};
    let button = parse_mouse_button(name)
        .ok_or_else(|| invalid_params(format!("unknown button {name:?}")))?;
    // A real `MouseButtonInput` message, not `ButtonInput::press`: the direct write
    // loses `just_pressed` to `mouse_button_input_system`'s `clear()` (see
    // `keyboard_method`'s doc comment — same schedule problem).
    require_messages::<MouseButtonInput>(world, "InputPlugin")?;
    let window = input_window(world);
    world.write_message(MouseButtonInput {
        button,
        state: if pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        },
        window,
    });
    if let (Some(pointer_button), Some(target)) = (mouse_button_to_pointer_button(button), target) {
        let location = current_pointer_location(world, &target);
        let location = to_picking(world, location);
        let action = if pressed {
            PointerAction::Press(pointer_button)
        } else {
            PointerAction::Release(pointer_button)
        };
        world.write_message(PointerInput::new(AGENT_POINTER, location, action));
    }
    Ok(json!({"button": name, "pressed": pressed}))
}

/// `{"input": "motion"}`: a relative delta.
fn mouse_motion(
    world: &mut World,
    target: Option<bevy::camera::NormalizedRenderTarget>,
    delta: Vec2,
) -> MethodResult {
    use bevy::picking::pointer::{PointerAction, PointerInput};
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
        let scale = pointer_scale(world, &location.target);
        let location = to_picking(world, location);
        world.write_message(PointerInput::new(
            AGENT_POINTER,
            location,
            PointerAction::Move {
                delta: delta / scale,
            },
        ));
    }
    Ok(json!({"dx": delta.x, "dy": delta.y}))
}

/// `{"input": "move_to"}`: an absolute position in screenshot pixel space.
fn mouse_move_to(
    world: &mut World,
    target: Option<bevy::camera::NormalizedRenderTarget>,
    position: Vec2,
) -> MethodResult {
    use bevy::picking::pointer::{Location, PointerAction, PointerInput};
    let Some(target) = target else {
        return Err(MethodError::internal(
            "no pointer target (no offscreen target configured and no primary window)",
        ));
    };
    let previous = current_pointer_location(world, &target);
    let delta = position - previous.position;
    let location = Location {
        target: previous.target,
        position,
    };
    let scale = pointer_scale(world, &location.target);
    let location = to_picking(world, location);
    world.write_message(PointerInput::new(
        AGENT_POINTER,
        location,
        PointerAction::Move {
            delta: delta / scale,
        },
    ));
    Ok(json!({"x": position.x, "y": position.y}))
}

/// `{"input": "wheel"}`.
fn mouse_wheel(
    world: &mut World,
    target: Option<bevy::camera::NormalizedRenderTarget>,
    amount: Vec2,
    unit: ScrollUnit,
) -> MethodResult {
    use bevy::input::mouse::MouseScrollUnit;
    use bevy::input::touch::TouchPhase;
    use bevy::picking::pointer::{PointerAction, PointerInput};
    let scroll_unit = match unit {
        ScrollUnit::Line => MouseScrollUnit::Line,
        ScrollUnit::Pixel => MouseScrollUnit::Pixel,
    };
    let Vec2 { x, y } = amount;
    // Same reasoning as `mouse_motion`: a real `MouseWheel` event, not a direct
    // resource write, so `accumulate_mouse_scroll_system` computes
    // `AccumulatedMouseScroll` on its own terms. `window: Entity::PLACEHOLDER` is safe
    // here — that system never reads the field, it only exists for consumers that care
    // which window received the scroll.
    world.write_message(bevy::input::mouse::MouseWheel {
        unit: scroll_unit,
        x,
        y,
        window: Entity::PLACEHOLDER,
        phase: TouchPhase::Moved,
    });
    if let Some(target) = target {
        let location = current_pointer_location(world, &target);
        let location = to_picking(world, location);
        let action = PointerAction::Scroll {
            unit: scroll_unit,
            x,
            y,
            phase: TouchPhase::Moved,
        };
        world.write_message(PointerInput::new(AGENT_POINTER, location, action));
    }
    Ok(json!({"x": x, "y": y, "unit": unit}))
}

/// `{"input": "reset"}`.
fn mouse_reset(
    world: &mut World,
    target: Option<bevy::camera::NormalizedRenderTarget>,
) -> MethodResult {
    use bevy::input::ButtonState;
    use bevy::input::mouse::{
        AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButtonInput, MouseScrollUnit,
    };
    use bevy::picking::pointer::{PointerAction, PointerButton, PointerInput};
    require_messages::<MouseButtonInput>(world, "InputPlugin")?;
    cancel_pending_taps(world, "mouse");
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
        let location = to_picking(world, location);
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

/// Checks one device call (`keyboard` / `mouse` / `gamepad` + its params) the way the method
/// would, without acting on it: the param struct, key / button / axis names, and the fields
/// each kind needs. `game/time` step scripts validate every entry up front with it, so a typo
/// fails the request instead of silently skipping frame 40's input.
pub(crate) fn validate_device_call(
    device: &str,
    params: &serde_json::Value,
) -> Result<(), MethodError> {
    let params = Some(params.clone());
    match device {
        "keyboard" => {
            let params: KeyboardParams = parse_params(params)?;
            if params.reset == Some(true) {
                return no_tap(params.tap, params.hold_frames);
            }
            let name = params
                .key
                .ok_or_else(|| invalid_params("missing key (or reset: true)"))?;
            tap_frames(params.tap, params.hold_frames, params.pressed)?;
            parse_key(&name).map(|_| ())
        }
        "mouse" => {
            let params: MouseParams = parse_params(params)?;
            if !matches!(params.input, MouseInputKind::Button) {
                no_tap(params.tap, params.hold_frames)?;
            }
            match params.input {
                MouseInputKind::Button => {
                    tap_frames(params.tap, params.hold_frames, params.pressed)?;
                    let button = params
                        .button
                        .ok_or_else(|| invalid_params("missing button"))?;
                    parse_mouse_button(&button)
                        .map(|_| ())
                        .ok_or_else(|| invalid_params(format!("unknown mouse button {button:?}")))
                }
                MouseInputKind::MoveTo if params.x.is_none() || params.y.is_none() => {
                    Err(invalid_params("move_to needs x and y"))
                }
                _ => Ok(()),
            }
        }
        "gamepad" => {
            let params: GamepadParams = parse_params(params)?;
            if !matches!(params.input, GamepadInputKind::Button) {
                no_tap(params.tap, params.hold_frames)?;
            }
            match params.input {
                GamepadInputKind::Button => {
                    tap_frames(params.tap, params.hold_frames, params.pressed)?;
                    let button = params
                        .button
                        .ok_or_else(|| invalid_params("missing button"))?;
                    parse_gamepad_button(&button)
                        .map(|_| ())
                        .ok_or_else(|| invalid_params(format!("unknown gamepad button {button:?}")))
                }
                GamepadInputKind::Axis => {
                    let axis = params.axis.ok_or_else(|| invalid_params("missing axis"))?;
                    parse_gamepad_axis(&axis)
                        .ok_or_else(|| invalid_params(format!("unknown gamepad axis {axis:?}")))?;
                    params
                        .value
                        .map(|_| ())
                        .ok_or_else(|| invalid_params("axis needs a value"))
                }
                GamepadInputKind::Reset => Ok(()),
            }
        }
        other => Err(invalid_params(format!(
            "unknown device {other:?} (keyboard | mouse | gamepad)"
        ))),
    }
}

/// Runs one validated device call through its real method — the same path as a BRP request.
pub(crate) fn run_device_call(
    world: &mut World,
    device: &str,
    params: serde_json::Value,
) -> MethodResult {
    match device {
        "keyboard" => keyboard_method(In(Some(params)), world),
        "mouse" => mouse_method(In(Some(params)), world),
        "gamepad" => gamepad_method(In(Some(params)), world),
        other => Err(invalid_params(format!("unknown device {other:?}"))),
    }
}
