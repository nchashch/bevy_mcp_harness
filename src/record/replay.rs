//! Replay: run the session's frames again, in the same build, and stop at the first frame
//! whose state digest differs.
//!
//! Each frame, before bevy's time update, [`drive`] sets `Time<Real>`'s delta to the recorded
//! one (`TimeUpdateStrategy::ManualDuration`) and `Time<Virtual>`'s pause and speed to the
//! recorded ones, so `Time<Virtual>` and the `FixedUpdate` accumulator advance exactly as they
//! did, and injects the frame's recorded input. Live input is dropped first: the replay is the
//! only player. The harness's tool calls are not run again: their input and time effects are
//! what was recorded, and none writes the world (ADR 0022). The game's own methods
//! (`register_game_method`: its cheats) are, at the frame they ran ([`rerun_game_methods`]).
//! In `Last`, [`check`] compares the digest.
//!
//! When the session ends, or a digest differs, replay detaches: time and input are live again
//! and the game plays on from there.

use std::path::Path;
use std::time::Duration;

use std::collections::HashMap;

use bevy::input::gamepad::{
    GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent,
    RawGamepadButtonChangedEvent, RawGamepadEvent,
};
use bevy::input::gestures::{DoubleTapGesture, PanGesture, PinchGesture, RotationGesture};
use bevy::input::keyboard::{KeyboardFocusLost, KeyboardInput};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::input::touch::TouchInput;
use bevy::prelude::*;
use bevy::time::{TimeSystems, TimeUpdateStrategy};
use bevy::window::{
    CursorEntered, CursorLeft, CursorMoved, FileDragAndDrop, Ime, PrimaryWindow, WindowEvent,
};
use serde_json::Value;

use super::format::{self, Entry, FrameRecord, RecordedInput};
use super::{FrameLog, Phase, RecordSeed, RecordSystems, exit_with, replaying};

#[derive(Resource)]
struct Replay {
    frames: Vec<FrameRecord>,
    digests_matched: u64,
}

/// The game's methods this frame called ([`crate::dispatch::GameMethods`]), for
/// [`rerun_game_methods`] at the point they ran: the dispatch after `Last`.
#[derive(Resource, Default)]
struct Reruns(Vec<(u64, String, Option<Value>, bool)>);

/// This frame's gamepad input, for [`drive_gamepads`] in `PreUpdate` (where a backend writes
/// it), and the entity standing in for each recorded pad.
#[derive(Resource, Default)]
struct Pads {
    pending: Vec<RecordedInput>,
    entities: HashMap<u64, Entity>,
}

pub(super) fn install(app: &mut App, dir: &Path) {
    let (header, frames) = format::read_session(dir).unwrap_or_else(|err| exit_with(&err));
    let build = format::build_id()
        .unwrap_or_else(|err| exit_with(&format!("hashing the executable: {err}")));
    if header.build != build {
        exit_with(&format!(
            "{} was recorded by build {} of {}; this is build {build}. A session replays only \
             in the build that recorded it.",
            dir.display(),
            header.build,
            header.game
        ));
    }
    info!("replaying {} frames from {}", frames.len(), dir.display());
    app.insert_resource(RecordSeed(header.seed))
        .insert_resource(Phase::Replaying)
        .insert_resource(Replay {
            frames,
            digests_matched: 0,
        })
        .init_resource::<Pads>()
        .init_resource::<Reruns>()
        .add_systems(
            crate::dispatch::HarnessDispatch,
            rerun_game_methods
                .before(crate::dispatch::DispatchRun)
                .run_if(replaying),
        )
        .add_systems(First, drive.before(TimeSystems).run_if(replaying))
        .add_systems(
            PreUpdate,
            drive_gamepads
                .in_set(RecordSystems::Gamepad)
                .run_if(replaying)
                .run_if(resource_exists::<Messages<RawGamepadEvent>>),
        )
        .add_systems(Last, check.in_set(RecordSystems::Digest).run_if(replaying));
}

fn drive(world: &mut World) {
    let index = world.resource::<FrameLog>().index as usize;
    let Some(frame) = world.resource::<Replay>().frames.get(index) else {
        detach(world, index as u64, false);
        return;
    };
    let dt = Duration::from_nanos(frame.dt_ns);
    let (paused, speed) = (frame.paused, frame.speed.unwrap_or(1.0));
    let inputs = frame.inputs.clone();

    world.insert_resource(TimeUpdateStrategy::ManualDuration(dt));
    let mut time = world.resource_mut::<Time<Virtual>>();
    if paused {
        time.pause();
    } else {
        time.unpause();
    }
    if time.relative_speed_f64() != speed {
        time.set_relative_speed_f64(speed);
    }
    drop_live_input(world);
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .unwrap_or(Entity::PLACEHOLDER);
    let (pads, inputs): (Vec<_>, Vec<_>) = inputs.into_iter().partition(RecordedInput::is_gamepad);
    world.resource_mut::<Pads>().pending = pads;
    for input in inputs {
        inject(world, input, window);
    }
}

/// Puts the frame's recorded gamepad input in place of the live one (a pad on this machine,
/// `game/gamepad`): before bevy applies the raw events, after the backend wrote them. A
/// recorded pad gets an entity of its own when it connects — or at its first input, for a pad
/// that was there before recording (`game/gamepad`'s virtual pad has no connection event).
fn drive_gamepads(world: &mut World) {
    world.resource_mut::<Messages<RawGamepadEvent>>().clear();
    clear::<GamepadConnectionEvent>(world);
    clear::<RawGamepadButtonChangedEvent>(world);
    clear::<RawGamepadAxisChangedEvent>(world);
    let pending = std::mem::take(&mut world.resource_mut::<Pads>().pending);
    for input in pending {
        match input {
            RecordedInput::GamepadConnected {
                gamepad,
                name,
                vendor_id,
                product_id,
            } => {
                connect(
                    world,
                    gamepad,
                    GamepadConnection::Connected {
                        name,
                        vendor_id,
                        product_id,
                    },
                );
            }
            RecordedInput::GamepadDisconnected { gamepad } => {
                connect(world, gamepad, GamepadConnection::Disconnected);
            }
            RecordedInput::GamepadButton {
                gamepad,
                button,
                value,
            } => {
                let event = RawGamepadButtonChangedEvent::new(pad(world, gamepad), button, value);
                world.write_message(RawGamepadEvent::Button(event));
                world.write_message(event);
            }
            RecordedInput::GamepadAxis {
                gamepad,
                axis,
                value,
            } => {
                let event = RawGamepadAxisChangedEvent::new(pad(world, gamepad), axis, value);
                world.write_message(RawGamepadEvent::Axis(event));
                world.write_message(event);
            }
            _ => {}
        }
    }
}

/// Writes a recorded pad's connection change, as bevy_gilrs does (both messages), spawning
/// the pad's entity the first time.
fn connect(world: &mut World, id: u64, connection: GamepadConnection) -> Entity {
    let known = world.resource::<Pads>().entities.get(&id).copied();
    let entity = known.unwrap_or_else(|| {
        let entity = world.spawn_empty().id();
        world.resource_mut::<Pads>().entities.insert(id, entity);
        entity
    });
    let event = GamepadConnectionEvent::new(entity, connection);
    world.write_message(RawGamepadEvent::Connection(event.clone()));
    world.write_message(event);
    entity
}

/// A recorded pad's entity; one that never connected in the recording connects first.
fn pad(world: &mut World, id: u64) -> Entity {
    match world.resource::<Pads>().entities.get(&id) {
        Some(entity) => *entity,
        None => connect(
            world,
            id,
            GamepadConnection::Connected {
                name: "recorded gamepad".to_owned(),
                vendor_id: None,
                product_id: None,
            },
        ),
    }
}

/// Runs the game's methods the recorded frame called, in their order, where they ran (the
/// dispatch after `Last`, before this frame's live requests).
fn rerun_game_methods(world: &mut World) {
    for (frame, method, params, ok) in std::mem::take(&mut world.resource_mut::<Reruns>().0) {
        let result = crate::dispatch::run_as(world, &method, params, Some("replay"));
        if result.is_ok() != ok {
            warn!(
                "frame {frame}: {method} {} on replay, {} when recorded",
                if result.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                },
                if ok { "succeeded" } else { "failed" }
            );
        }
    }
}

fn clear<M: Message>(world: &mut World) {
    if let Some(mut messages) = world.get_resource_mut::<Messages<M>>() {
        messages.clear();
    }
}

fn check(world: &mut World) {
    let index = world.resource::<FrameLog>().index;
    let Some(frame) = world.resource::<Replay>().frames.get(index as usize) else {
        return;
    };
    let recorded_digest = frame.digest.clone();
    let game_methods = world.resource::<crate::dispatch::GameMethods>();
    let reruns: Vec<_> = frame
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Tool {
                method, params, ok, ..
            } if game_methods.0.contains(method) => {
                Some((index, method.clone(), params.clone(), *ok))
            }
            _ => None,
        })
        .collect();
    for entry in &frame.entries {
        match entry {
            Entry::Note(note) => {
                let names: Vec<_> = note
                    .entities
                    .iter()
                    .filter_map(|e| e.name.as_deref())
                    .collect();
                info!(
                    "frame {index}: {} noted {:?} about {names:?}",
                    note.author, note.text
                );
            }
            Entry::Tool { method, ok, .. } => {
                debug!("frame {index}: tool {method} (ok: {ok}) — not run again");
            }
            _ => {}
        }
    }

    world.resource_mut::<Reruns>().0 = reruns;
    if let Some(recorded) = recorded_digest {
        let Some(live) = super::digest(world) else {
            warn!(
                "the session has digests but the game registered none: replay can't check itself"
            );
            world.resource_mut::<FrameLog>().index += 1;
            return;
        };
        if live != recorded {
            for difference in differences(&recorded, &live) {
                error!("frame {index}: {difference}");
            }
            detach(world, index, true);
            return;
        }
        world.resource_mut::<Replay>().digests_matched += 1;
    }
    world.resource_mut::<FrameLog>().index += 1;
}

/// The result of a replay, for whoever ran it (a test, a tool).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReplayEnded {
    pub frame: u64,
    pub diverged: bool,
    pub digests_matched: u64,
}

/// Stops replaying: live time and live input from here on.
fn detach(world: &mut World, frame: u64, diverged: bool) {
    let matched = world.resource::<Replay>().digests_matched;
    world.resource_mut::<Time<Virtual>>().unpause();
    world.insert_resource(TimeUpdateStrategy::Automatic);
    world.insert_resource(Phase::Detached);
    world.insert_resource(ReplayEnded {
        frame,
        diverged,
        digests_matched: matched,
    });
    let what = if diverged { "diverged" } else { "finished" };
    info!(
        "replay {what} at frame {frame}, {matched} digests matched. The game is on live input now."
    );
}

/// Input from the window or an agent during replay. The replayed frames are the only input.
fn drop_live_input(world: &mut World) {
    clear::<KeyboardInput>(world);
    clear::<MouseButtonInput>(world);
    clear::<MouseMotion>(world);
    clear::<MouseWheel>(world);
    clear::<KeyboardFocusLost>(world);
    clear::<CursorMoved>(world);
    clear::<CursorEntered>(world);
    clear::<CursorLeft>(world);
    clear::<TouchInput>(world);
    clear::<PinchGesture>(world);
    clear::<RotationGesture>(world);
    clear::<DoubleTapGesture>(world);
    clear::<PanGesture>(world);
    clear::<Ime>(world);
    clear::<FileDragAndDrop>(world);
    // Picking reads the pointer from `WindowEvent`s: keep this frame's other window events
    // (resizes, focus, close requests), drop its input.
    if let Some(mut events) = world.get_resource_mut::<Messages<WindowEvent>>() {
        let kept: Vec<WindowEvent> = events
            .iter_current_update_messages()
            .filter(|event| !is_input(event))
            .cloned()
            .collect();
        events.clear();
        events.write_batch(kept);
    }
}

fn is_input(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::KeyboardInput(_)
            | WindowEvent::KeyboardFocusLost(_)
            | WindowEvent::MouseButtonInput(_)
            | WindowEvent::MouseMotion(_)
            | WindowEvent::MouseWheel(_)
            | WindowEvent::CursorMoved(_)
            | WindowEvent::CursorEntered(_)
            | WindowEvent::CursorLeft(_)
            | WindowEvent::TouchInput(_)
            | WindowEvent::PinchGesture(_)
            | WindowEvent::RotationGesture(_)
            | WindowEvent::DoubleTapGesture(_)
            | WindowEvent::PanGesture(_)
            | WindowEvent::Ime(_)
            | WindowEvent::FileDragAndDrop(_)
    )
}

/// Writes `message` as winit does: on its own and as a `WindowEvent`, which picking reads.
fn send<M: Message + Clone + Into<WindowEvent>>(world: &mut World, message: M) {
    if let Some(mut events) = world.get_resource_mut::<Messages<WindowEvent>>() {
        events.write(message.clone().into());
    }
    if world.contains_resource::<Messages<M>>() {
        world.write_message(message);
    }
}

fn inject(world: &mut World, input: RecordedInput, window: Entity) {
    match input {
        RecordedInput::Key {
            code,
            logical,
            state,
            text,
            repeat,
        } => send(
            world,
            KeyboardInput {
                key_code: code,
                logical_key: logical,
                state,
                text: text.map(Into::into),
                repeat,
                window,
            },
        ),
        RecordedInput::MouseButton { button, state } => send(
            world,
            MouseButtonInput {
                button,
                state,
                window,
            },
        ),
        RecordedInput::MouseMotion { delta } => send(world, MouseMotion { delta }),
        RecordedInput::MouseWheel { unit, x, y, phase } => send(
            world,
            MouseWheel {
                unit,
                x,
                y,
                window,
                phase,
            },
        ),
        RecordedInput::KeyboardFocusLost => send(world, KeyboardFocusLost),
        RecordedInput::CursorMoved { position, delta } => {
            // What winit does before it sends the message: the window's cursor, which games
            // read (`Window::cursor_position`). bevy_winit moves the system pointer to it.
            set_cursor(world, window, Some(position));
            send(
                world,
                CursorMoved {
                    window,
                    position,
                    delta,
                },
            );
        }
        RecordedInput::CursorEntered => send(world, CursorEntered { window }),
        RecordedInput::CursorLeft => {
            set_cursor(world, window, None);
            send(world, CursorLeft { window });
        }
        RecordedInput::Touch {
            phase,
            position,
            force,
            id,
        } => send(
            world,
            TouchInput {
                phase,
                position,
                window,
                force,
                id,
            },
        ),
        RecordedInput::Pinch { delta } => send(world, PinchGesture(delta)),
        RecordedInput::Rotation { delta } => send(world, RotationGesture(delta)),
        RecordedInput::DoubleTap => send(world, DoubleTapGesture),
        RecordedInput::Pan { delta } => send(world, PanGesture(delta)),
        RecordedInput::ImePreedit { value, cursor } => send(
            world,
            Ime::Preedit {
                window,
                value,
                cursor,
            },
        ),
        RecordedInput::ImeCommit { value } => send(world, Ime::Commit { window, value }),
        RecordedInput::ImeEnabled => send(world, Ime::Enabled { window }),
        RecordedInput::ImeDisabled => send(world, Ime::Disabled { window }),
        RecordedInput::FileDropped { path } => send(
            world,
            FileDragAndDrop::DroppedFile {
                window,
                path_buf: path,
            },
        ),
        RecordedInput::FileHovered { path } => send(
            world,
            FileDragAndDrop::HoveredFile {
                window,
                path_buf: path,
            },
        ),
        RecordedInput::FileHoverCanceled => {
            send(world, FileDragAndDrop::HoveredFileCanceled { window });
        }
        RecordedInput::GamepadConnected { .. }
        | RecordedInput::GamepadDisconnected { .. }
        | RecordedInput::GamepadButton { .. }
        | RecordedInput::GamepadAxis { .. } => {}
    }
}

fn set_cursor(world: &mut World, window: Entity, position: Option<Vec2>) {
    if let Some(mut window) = world.get_mut::<Window>(window)
        && window.cursor_position() != position
    {
        window.set_cursor_position(position);
    }
}

/// The digest's top-level values that differ, as "name: recorded …, replay …".
fn differences(recorded: &Value, live: &Value) -> Vec<String> {
    let (Value::Object(recorded), Value::Object(live)) = (recorded, live) else {
        return vec![format!("digest: recorded {recorded}, replay {live}")];
    };
    let mut names: Vec<&String> = recorded.keys().chain(live.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|name| recorded.get(*name) != live.get(*name))
        .map(|name| {
            let show = |value: Option<&Value>| value.map_or("absent".to_owned(), Value::to_string);
            format!(
                "{name}: recorded {}, replay {}",
                show(recorded.get(name)),
                show(live.get(name))
            )
        })
        .collect()
}
