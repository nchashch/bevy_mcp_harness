//! Recording: a new session directory, the input the game sees each frame, its pause and speed,
//! the tool calls, and one line per frame written on a separate thread.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::input::gamepad::{GamepadConnection, RawGamepadEvent};
use bevy::input::gestures::{DoubleTapGesture, PanGesture, PinchGesture, RotationGesture};
use bevy::input::keyboard::{KeyboardFocusLost, KeyboardInput};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::input::touch::{TouchInput, TouchPhase};
use bevy::prelude::*;
use bevy::time::TimeSystems;
use bevy::window::{CursorEntered, CursorLeft, CursorMoved, FileDragAndDrop, Ime};
use serde::Serialize;
use serde_json::Value;

use super::format::{self, Entry, FrameRecord, RecordedInput, SessionHeader};
use bevy::input::ButtonState;

use super::{FrameLog, OverlayHasInput, Phase, RecordSeed, RecordSystems, recording};
use crate::dispatch::{DispatchRun, DispatchedRequest, HarnessDispatch};

/// Mixed into a session's start time for its seed.
pub(super) const SEED_MIX: u64 = 0x9e37_79b9_7f4a_7c15;

/// The digest every this many frames.
const DIGEST_EVERY: u64 = 60;

#[derive(Resource)]
struct Session {
    digest_every: u64,
}

/// Lines for the writer thread. A slow disk never stalls a frame. Dropped with the app, it
/// waits for the thread to write what it was sent.
#[derive(Resource)]
struct LineWriter {
    sender: Option<Sender<String>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        drop(self.sender.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn install(app: &mut App, dir: &Path, app_name: &str) {
    let started_unix_ms = unix_ms();
    let seed = started_unix_ms ^ SEED_MIX;
    let (header, writer) = match open_session(dir, app_name, seed, started_unix_ms) {
        Ok(opened) => opened,
        Err(err) => {
            // Recording is on by default: an unwritable directory or I/O failure should not
            // kill the host game during plugin build (review_0005 E09).
            error!("recording disabled ({}): {err}", dir.display());
            app.insert_resource(RecordSeed(seed))
                .insert_resource(Phase::Off);
            return;
        }
    };

    app.insert_resource(RecordSeed(header.seed))
        .insert_resource(Phase::Recording)
        .insert_resource(Session {
            digest_every: header.digest_every,
        })
        .insert_resource(writer)
        .add_systems(
            First,
            (
                collect_inputs
                    .in_set(RecordSystems::Input)
                    .run_if(window_inputs_registered),
                sample_time.after(TimeSystems),
            )
                .run_if(recording),
        )
        .add_systems(
            PreUpdate,
            collect_gamepads
                .in_set(RecordSystems::Gamepad)
                .run_if(recording)
                .run_if(resource_exists::<Messages<RawGamepadEvent>>),
        )
        .add_systems(
            Last,
            record_digest
                .in_set(RecordSystems::Digest)
                .run_if(recording),
        )
        .add_systems(
            HarnessDispatch,
            flush_frame.after(DispatchRun).run_if(recording),
        );
    info!("recording the session to {}", dir.display());
}

fn open_session(
    dir: &Path,
    app_name: &str,
    seed: u64,
    started_unix_ms: u64,
) -> Result<(SessionHeader, LineWriter), String> {
    let build = format::build_id().map_err(|err| format!("hashing the executable: {err}"))?;
    let header = SessionHeader {
        format: format::FORMAT_VERSION,
        game: app_name.to_owned(),
        build,
        seed,
        started_unix_ms,
        digest_every: DIGEST_EVERY,
    };
    let encoded = serde_json::to_vec_pretty(&header)
        .map_err(|err| format!("encoding session header: {err}"))?;
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(dir.join("session.json"), encoded))
        .map_err(|err| format!("{}: {err}", dir.display()))?;
    let writer = spawn_line_writer(dir.join("frames.jsonl"))?;
    Ok((header, writer))
}

/// Whether the app has every message [`WindowInputs`] reads: an app without `InputPlugin` or
/// `WindowPlugin` (a dedicated server on `MinimalPlugins`) has no window input to record, and
/// reading an unregistered message fails the system's validation (a panic under the default
/// error handler).
fn window_inputs_registered(world: &World) -> bool {
    fn has<M: Message>(world: &World) -> bool {
        world.contains_resource::<Messages<M>>()
    }
    has::<KeyboardInput>(world)
        && has::<MouseButtonInput>(world)
        && has::<MouseMotion>(world)
        && has::<MouseWheel>(world)
        && has::<KeyboardFocusLost>(world)
        && has::<CursorMoved>(world)
        && has::<CursorEntered>(world)
        && has::<CursorLeft>(world)
        && has::<TouchInput>(world)
        && has::<PinchGesture>(world)
        && has::<RotationGesture>(world)
        && has::<DoubleTapGesture>(world)
        && has::<PanGesture>(world)
        && has::<Ime>(world)
        && has::<FileDragAndDrop>(world)
}

/// The window's input messages (winit writes them before the frame): everything bevy turns
/// into game input except the gamepads, which arrive in `PreUpdate` ([`collect_gamepads`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct WindowInputs<'w, 's> {
    keyboard: MessageReader<'w, 's, KeyboardInput>,
    buttons: MessageReader<'w, 's, MouseButtonInput>,
    motion: MessageReader<'w, 's, MouseMotion>,
    wheel: MessageReader<'w, 's, MouseWheel>,
    focus_lost: MessageReader<'w, 's, KeyboardFocusLost>,
    cursor: MessageReader<'w, 's, CursorMoved>,
    entered: MessageReader<'w, 's, CursorEntered>,
    left: MessageReader<'w, 's, CursorLeft>,
    touches: MessageReader<'w, 's, TouchInput>,
    pinch: MessageReader<'w, 's, PinchGesture>,
    rotation: MessageReader<'w, 's, RotationGesture>,
    double_tap: MessageReader<'w, 's, DoubleTapGesture>,
    pan: MessageReader<'w, 's, PanGesture>,
    ime: MessageReader<'w, 's, Ime>,
    files: MessageReader<'w, 's, FileDragAndDrop>,
}

/// What [`collect_inputs`] keeps between frames.
#[derive(Default)]
pub(super) struct InputTrack {
    /// The overlay had the input last frame.
    overlay: bool,
    /// Keys down in the recording, so a release during the overlay is recorded only for a key
    /// that was held in the game (not keys typed into the overlay's note editor, review_0005 E12).
    keys: std::collections::HashSet<KeyCode>,
    /// Mouse buttons down in the recording, for the same reason.
    buttons: std::collections::HashSet<MouseButton>,
    /// Fingers down in the recording, so a lift during the overlay is recorded only for a
    /// finger whose touch was.
    fingers: std::collections::HashSet<u64>,
}

/// Copies the input the game will see this frame (after the overlay rewrote its own keys).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn collect_inputs(
    mut input: WindowInputs,
    overlay: Res<OverlayHasInput>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut track: Local<InputTrack>,
    mut log: ResMut<FrameLog>,
) {
    let inputs = &mut log.current.inputs;
    let was = std::mem::replace(&mut track.overlay, overlay.0);
    if was && !overlay.0 {
        // The pointer moved under the overlay, unrecorded: put it where the game finds it now
        // (`Window::cursor_position`, which replay sets from these).
        inputs.push(
            match windows.single().ok().and_then(Window::cursor_position) {
                Some(position) => RecordedInput::CursorMoved {
                    position,
                    delta: None,
                },
                None => RecordedInput::CursorLeft,
            },
        );
    }
    if overlay.0 {
        // The person is using the overlay: the game sees nothing (`overlay::isolate_input`),
        // so nothing is the game's input except releases of keys, buttons and fingers that
        // were already held in the game (the overlay releases what is held when it opens, by
        // real messages; keys/buttons pressed while typing in the overlay stay out).
        for key in input.keyboard.read() {
            if key.state == ButtonState::Released && track.keys.remove(&key.key_code) {
                inputs.push(RecordedInput::Key {
                    code: key.key_code,
                    logical: key.logical_key.clone(),
                    state: key.state,
                    text: None,
                    repeat: false,
                });
            }
        }
        for button in input.buttons.read() {
            if button.state == ButtonState::Released && track.buttons.remove(&button.button) {
                inputs.push(RecordedInput::MouseButton {
                    button: button.button,
                    state: button.state,
                });
            }
        }
        for touch in input.touches.read() {
            if matches!(touch.phase, TouchPhase::Ended | TouchPhase::Canceled)
                && track.fingers.remove(&touch.id)
            {
                inputs.push(touch_input(touch));
            }
        }
        input.motion.clear();
        input.wheel.clear();
        input.focus_lost.clear();
        input.cursor.clear();
        input.entered.clear();
        input.left.clear();
        input.pinch.clear();
        input.rotation.clear();
        input.double_tap.clear();
        input.pan.clear();
        input.ime.clear();
        input.files.clear();
        return;
    }
    for key in input.keyboard.read() {
        match key.state {
            ButtonState::Pressed => {
                track.keys.insert(key.key_code);
            }
            ButtonState::Released => {
                track.keys.remove(&key.key_code);
            }
        }
        inputs.push(RecordedInput::Key {
            code: key.key_code,
            logical: key.logical_key.clone(),
            state: key.state,
            text: key.text.as_ref().map(ToString::to_string),
            repeat: key.repeat,
        });
    }
    for button in input.buttons.read() {
        match button.state {
            ButtonState::Pressed => {
                track.buttons.insert(button.button);
            }
            ButtonState::Released => {
                track.buttons.remove(&button.button);
            }
        }
        inputs.push(RecordedInput::MouseButton {
            button: button.button,
            state: button.state,
        });
    }
    inputs.extend(
        input
            .motion
            .read()
            .map(|motion| RecordedInput::MouseMotion {
                delta: motion.delta,
            }),
    );
    inputs.extend(input.wheel.read().map(|wheel| RecordedInput::MouseWheel {
        unit: wheel.unit,
        x: wheel.x,
        y: wheel.y,
        phase: wheel.phase,
    }));
    for _ in input.focus_lost.read() {
        track.keys.clear();
        inputs.push(RecordedInput::KeyboardFocusLost);
    }
    inputs.extend(input.cursor.read().map(|moved| RecordedInput::CursorMoved {
        position: moved.position,
        delta: moved.delta,
    }));
    inputs.extend(input.entered.read().map(|_| RecordedInput::CursorEntered));
    inputs.extend(input.left.read().map(|_| RecordedInput::CursorLeft));
    for touch in input.touches.read() {
        match touch.phase {
            TouchPhase::Started => {
                track.fingers.insert(touch.id);
            }
            TouchPhase::Ended | TouchPhase::Canceled => {
                track.fingers.remove(&touch.id);
            }
            TouchPhase::Moved => {}
        }
        inputs.push(touch_input(touch));
    }
    inputs.extend(
        input
            .pinch
            .read()
            .map(|pinch| RecordedInput::Pinch { delta: pinch.0 }),
    );
    inputs.extend(
        input
            .rotation
            .read()
            .map(|rotation| RecordedInput::Rotation { delta: rotation.0 }),
    );
    inputs.extend(input.double_tap.read().map(|_| RecordedInput::DoubleTap));
    inputs.extend(
        input
            .pan
            .read()
            .map(|pan| RecordedInput::Pan { delta: pan.0 }),
    );
    inputs.extend(input.ime.read().map(|ime| match ime {
        Ime::Preedit { value, cursor, .. } => RecordedInput::ImePreedit {
            value: value.clone(),
            cursor: *cursor,
        },
        Ime::Commit { value, .. } => RecordedInput::ImeCommit {
            value: value.clone(),
        },
        Ime::Enabled { .. } => RecordedInput::ImeEnabled,
        Ime::Disabled { .. } => RecordedInput::ImeDisabled,
    }));
    inputs.extend(input.files.read().map(|file| match file {
        FileDragAndDrop::DroppedFile { path_buf, .. } => RecordedInput::FileDropped {
            path: path_buf.clone(),
        },
        FileDragAndDrop::HoveredFile { path_buf, .. } => RecordedInput::FileHovered {
            path: path_buf.clone(),
        },
        FileDragAndDrop::HoveredFileCanceled { .. } => RecordedInput::FileHoverCanceled,
    }));
}

fn touch_input(touch: &TouchInput) -> RecordedInput {
    RecordedInput::Touch {
        phase: touch.phase,
        position: touch.position,
        force: touch.force,
        id: touch.id,
    }
}

/// Copies the gamepad input the game will see this frame: the raw events a backend
/// (bevy_gilrs, or `game/gamepad`'s virtual pad) wrote, after the overlay zeroed its own
/// buttons (`intercept_gamepad`) and before bevy applies them. While the overlay has the
/// input only releases are the game's: a button or axis back at 0 (the overlay zeroes what is
/// held when it opens, by real events), and pads plugged in or out.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn collect_gamepads(
    mut raw: MessageReader<RawGamepadEvent>,
    overlay: Res<OverlayHasInput>,
    mut log: ResMut<FrameLog>,
) {
    for event in raw.read() {
        let input = match event {
            RawGamepadEvent::Connection(event) => match &event.connection {
                GamepadConnection::Connected {
                    name,
                    vendor_id,
                    product_id,
                } => RecordedInput::GamepadConnected {
                    gamepad: event.gamepad.to_bits(),
                    name: name.clone(),
                    vendor_id: *vendor_id,
                    product_id: *product_id,
                },
                GamepadConnection::Disconnected => RecordedInput::GamepadDisconnected {
                    gamepad: event.gamepad.to_bits(),
                },
            },
            RawGamepadEvent::Button(event) if !overlay.0 || event.value == 0.0 => {
                RecordedInput::GamepadButton {
                    gamepad: event.gamepad.to_bits(),
                    button: event.button,
                    value: event.value,
                }
            }
            RawGamepadEvent::Axis(event) if !overlay.0 || event.value == 0.0 => {
                RecordedInput::GamepadAxis {
                    gamepad: event.gamepad.to_bits(),
                    axis: event.axis,
                    value: event.value,
                }
            }
            _ => continue,
        };
        log.current.inputs.push(input);
    }
}

/// The pause and speed bevy's time update just used: a pause asked for during frame N (the
/// overlay, `game/time`) takes effect in frame N+1's update, and is recorded on N+1, where
/// replay applies it before the same update.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn sample_time(time: Res<Time<Virtual>>, mut log: ResMut<FrameLog>) {
    log.current.paused = time.was_paused();
    let speed = if time.was_paused() {
        time.relative_speed_f64()
    } else {
        time.effective_speed_f64()
    };
    log.current.speed = (speed != 1.0).then_some(speed);
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn record_digest(world: &mut World) {
    let every = world.resource::<Session>().digest_every;
    if !world.resource::<FrameLog>().index.is_multiple_of(every) {
        return;
    }
    if let Some(digest) = super::digest(world) {
        world.resource_mut::<FrameLog>().current.digest = Some(digest);
    }
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(super) fn record_messages<M: Message + Serialize>(
    mut messages: MessageReader<M>,
    mut log: ResMut<FrameLog>,
) {
    let name = short_type_name::<M>();
    for message in messages.read() {
        let value = serde_json::to_value(message)
            .unwrap_or_else(|err| Value::String(format!("<not serializable: {err}>")));
        log.current.entries.push(Entry::Message {
            name: name.to_owned(),
            value,
        });
    }
}

/// Writes the frame: its tool calls (they ran just before, in the dispatch), its real-time
/// delta, and every 60 frames the wall clock.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn flush_frame(
    time: Res<Time<Real>>,
    writer: Res<LineWriter>,
    mut requests: MessageReader<DispatchedRequest>,
    mut calls: MessageReader<crate::dispatch::McpCallMade>,
    mut log: ResMut<FrameLog>,
) {
    let tools: Vec<Entry> = requests
        .read()
        // Reads aren't events of the session: polling notes, state, ui, time status or the
        // log every frame would bury what happened.
        .filter(|request| !is_read_only(&request.method, request.params.as_ref()))
        .map(|request| Entry::Tool {
            by: request.by.clone(),
            method: request.method.clone(),
            params: request.params.clone(),
            ok: request.ok,
        })
        .collect();
    let index = log.index;
    let mut frame = std::mem::take(&mut log.current);
    frame.entries.extend(tools);
    frame.entries.extend(calls.read().cloned().map(Entry::Call));
    frame.frame = index;
    frame.dt_ns = time.delta().as_nanos() as u64;
    if index.is_multiple_of(60) {
        frame.unix_ms = Some(unix_ms());
    }
    send_line(&writer, index, &frame);
    log.index += 1;
}

/// Polls and reads that change nothing in the game.
pub(crate) fn is_read_only(method: &str, params: Option<&Value>) -> bool {
    match method {
        "game/notes"
        | "game/logs"
        | "game/screenshot/get"
        | "game/annotate/get"
        | "game/client_info"
        | "game/plan_check"
        | "game/state"
        | "game/ui"
        | "game/cameras"
        | "game/entities_on_screen"
        | "game/find"
        | "game/inspect" => true,
        "game/time" => match params
            .and_then(Value::as_object)
            .and_then(|object| object.get("action"))
        {
            None | Some(Value::Null) => true,
            Some(Value::String(action)) => matches!(action.as_str(), "status" | "report"),
            _ => false,
        },
        _ => false,
    }
}

fn send_line(writer: &LineWriter, index: u64, frame: &FrameRecord) {
    match serde_json::to_string(frame) {
        Ok(line) => {
            // The writer thread is gone only if the disk failed; it said so when it stopped.
            if let Some(sender) = &writer.sender {
                let _ = sender.send(line);
            }
        }
        Err(err) => error!("frame {index} not recorded: {err}"),
    }
}

/// Writes each line as it comes and flushes when the channel is empty, so a crash loses at
/// most the frame being written.
fn spawn_line_writer(path: PathBuf) -> Result<LineWriter, String> {
    let (sender, receiver) = channel::<String>();
    let file =
        std::fs::File::create(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    let thread = std::thread::Builder::new()
        .name("session-writer".into())
        .spawn(move || {
            let mut out = std::io::BufWriter::new(file);
            while let Ok(line) = receiver.recv() {
                let written = writeln!(out, "{line}")
                    .and_then(|()| {
                        receiver
                            .try_iter()
                            .try_for_each(|line| writeln!(out, "{line}"))
                    })
                    .and_then(|()| out.flush());
                if let Err(err) = written {
                    eprintln!(
                        "bevy_mcp_harness: writing {}: {err}; recording stopped",
                        path.display()
                    );
                    return;
                }
            }
        })
        .map_err(|err| format!("starting the session writer: {err}"))?;
    Ok(LineWriter {
        sender: Some(sender),
        thread: Some(thread),
    })
}

pub(super) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn short_type_name<T>() -> &'static str {
    let full = std::any::type_name::<T>();
    full.rsplit("::").next().unwrap_or(full)
}
