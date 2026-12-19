//! Recording: a new session directory, the input the game sees each frame, its pause and speed,
//! the tool calls, and one line per frame written on a separate thread.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::input::keyboard::{KeyboardFocusLost, KeyboardInput};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::prelude::*;
use bevy::time::TimeSystems;
use serde::Serialize;
use serde_json::Value;

use super::format::{self, Entry, FrameRecord, RecordedInput, SessionHeader};
use bevy::input::ButtonState;

use super::{FrameLog, OverlayHasInput, Phase, RecordSeed, RecordSystems, exit_with, recording};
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
    let header = SessionHeader {
        format: format::FORMAT_VERSION,
        game: app_name.to_owned(),
        build: format::build_id()
            .unwrap_or_else(|err| exit_with(&format!("hashing the executable: {err}"))),
        seed: started_unix_ms ^ SEED_MIX,
        started_unix_ms,
        digest_every: DIGEST_EVERY,
    };
    std::fs::create_dir_all(dir)
        .and_then(|()| {
            std::fs::write(
                dir.join("session.json"),
                serde_json::to_vec_pretty(&header)?,
            )
        })
        .unwrap_or_else(|err| exit_with(&format!("{}: {err}", dir.display())));
    let writer = spawn_line_writer(dir.join(format::FRAMES_FILE));

    app.insert_resource(RecordSeed(header.seed))
        .insert_resource(Phase::Recording)
        .insert_resource(Session {
            digest_every: header.digest_every,
        })
        .insert_resource(writer)
        .add_systems(
            First,
            (
                collect_inputs.in_set(RecordSystems::Input),
                sample_time.after(TimeSystems),
            )
                .run_if(recording),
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

/// Copies the input the game will see this frame (after the overlay rewrote its own keys).
fn collect_inputs(
    mut keyboard: MessageReader<KeyboardInput>,
    mut buttons: MessageReader<MouseButtonInput>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    mut focus_lost: MessageReader<KeyboardFocusLost>,
    overlay: Res<OverlayHasInput>,
    mut log: ResMut<FrameLog>,
) {
    let inputs = &mut log.current.inputs;
    if overlay.0 {
        // The person is using the overlay: the game sees nothing (`overlay::isolate_input`),
        // so nothing is the game's input except releases.
        inputs.extend(
            keyboard
                .read()
                .filter(|key| key.state == ButtonState::Released)
                .map(|key| RecordedInput::Key {
                    code: key.key_code,
                    logical: key.logical_key.clone(),
                    state: key.state,
                    text: None,
                    repeat: false,
                }),
        );
        inputs.extend(
            buttons
                .read()
                .filter(|button| button.state == ButtonState::Released)
                .map(|button| RecordedInput::MouseButton {
                    button: button.button,
                    state: button.state,
                }),
        );
        motion.clear();
        wheel.clear();
        focus_lost.clear();
        return;
    }
    inputs.extend(keyboard.read().map(|key| RecordedInput::Key {
        code: key.key_code,
        logical: key.logical_key.clone(),
        state: key.state,
        text: key.text.as_ref().map(ToString::to_string),
        repeat: key.repeat,
    }));
    inputs.extend(buttons.read().map(|button| RecordedInput::MouseButton {
        button: button.button,
        state: button.state,
    }));
    inputs.extend(motion.read().map(|motion| RecordedInput::MouseMotion {
        delta: motion.delta,
    }));
    inputs.extend(wheel.read().map(|wheel| RecordedInput::MouseWheel {
        unit: wheel.unit,
        x: wheel.x,
        y: wheel.y,
        phase: wheel.phase,
    }));
    inputs.extend(focus_lost.read().map(|_| RecordedInput::KeyboardFocusLost));
}

/// The pause and speed bevy's time update just used: a pause asked for during frame N (the
/// overlay, `game/time`) takes effect in frame N+1's update, and is recorded on N+1, where
/// replay applies it before the same update.
fn sample_time(time: Res<Time<Virtual>>, mut log: ResMut<FrameLog>) {
    log.current.paused = time.was_paused();
    let speed = if time.was_paused() {
        time.relative_speed_f64()
    } else {
        time.effective_speed_f64()
    };
    log.current.speed = (speed != 1.0).then_some(speed);
}

fn record_digest(world: &mut World) {
    let every = world.resource::<Session>().digest_every;
    if !world.resource::<FrameLog>().index.is_multiple_of(every) {
        return;
    }
    if let Some(digest) = super::digest(world) {
        world.resource_mut::<FrameLog>().current.digest = Some(digest);
    }
}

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
fn flush_frame(
    time: Res<Time<Real>>,
    writer: Res<LineWriter>,
    mut requests: MessageReader<DispatchedRequest>,
    mut log: ResMut<FrameLog>,
) {
    let tools: Vec<Entry> = requests
        .read()
        // Reads aren't events of the session: polling notes or the log every frame would
        // bury what happened.
        .filter(|request| !is_read_only(&request.method))
        .map(|request| Entry::Tool {
            by: request.by.map(str::to_owned),
            method: request.method.clone(),
            params: request.params.clone(),
            ok: request.ok,
        })
        .collect();
    let index = log.index;
    let mut frame = std::mem::take(&mut log.current);
    frame.entries.extend(tools);
    frame.frame = index;
    frame.dt_ns = time.delta().as_nanos() as u64;
    if index.is_multiple_of(60) {
        frame.unix_ms = Some(unix_ms());
    }
    send_line(&writer, index, &frame);
    log.index += 1;
}

/// Polls and reads that change nothing in the game.
fn is_read_only(method: &str) -> bool {
    matches!(
        method,
        "game/notes"
            | "game/logs"
            | "game/screenshot/get"
            | "game/annotate/get"
            | "game/client_info"
            | "game/plan_check"
    )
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

/// The frames' zstd level: 9 was the best size for its cost in `scripts/recording-bench.sh`
/// (19 was 17 % smaller at 30× the writer's time; 3 was 20 % larger).
const ZSTD_LEVEL: i32 = 9;
/// The writer flushes the stream every this many frames, and after a second without one: a
/// game killed outright loses at most its last second. Flushing every frame, as the writer
/// did, ends a zstd block each time and doubled the file (see `format.rs`).
pub(super) const FLUSH_EVERY: u32 = 60;
const FLUSH_AFTER: Duration = Duration::from_secs(1);

/// Writes each line into the zstd stream as it comes, flushes per [`FLUSH_EVERY`], and
/// finishes the stream when the channel closes (the app dropped, on a clean exit or a panic).
fn spawn_line_writer(path: PathBuf) -> LineWriter {
    let (sender, receiver) = channel::<String>();
    let file = std::fs::File::create(&path)
        .unwrap_or_else(|err| exit_with(&format!("{}: {err}", path.display())));
    let thread = std::thread::Builder::new()
        .name("session-writer".into())
        .spawn(move || {
            if let Err(err) = write_lines(file, &receiver) {
                eprintln!(
                    "bevy_mcp_harness: writing {}: {err}; recording stopped",
                    path.display()
                );
            }
        })
        .unwrap_or_else(|err| exit_with(&format!("starting the session writer: {err}")));
    LineWriter {
        sender: Some(sender),
        thread: Some(thread),
    }
}

fn write_lines(file: std::fs::File, receiver: &Receiver<String>) -> std::io::Result<()> {
    let mut out = zstd::stream::write::Encoder::new(std::io::BufWriter::new(file), ZSTD_LEVEL)?;
    let mut unflushed = 0;
    let mut flushed_at = Instant::now();
    loop {
        match receiver.recv_timeout(FLUSH_AFTER) {
            Ok(line) => {
                writeln!(out, "{line}")?;
                unflushed += 1;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if unflushed >= FLUSH_EVERY || (unflushed > 0 && flushed_at.elapsed() >= FLUSH_AFTER) {
            // Ends a zstd block and writes it through the `BufWriter` to the file.
            out.flush()?;
            unflushed = 0;
            flushed_at = Instant::now();
        }
    }
    out.finish()?.flush()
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
