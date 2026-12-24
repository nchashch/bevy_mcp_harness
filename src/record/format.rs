//! The session directory: `session.json` (a [`SessionHeader`]) and `frames.jsonl` (one
//! [`FrameRecord`] per line, one line per frame).
//!
//! JSON Lines, so a recording can be read by hand and by any tool (a classifier reading it
//! for review, ADR 0019). Fields that are empty on most frames are left out of the line.
//!
//! Uncompressed while the game runs, and flushed every frame (`recorder.rs`): a crash loses at
//! most the frame being written, and the game spends nothing on compression. A finished run
//! folder is compressed whole for keeping or sending (`scripts/pack-run.sh`: tar through
//! `zstd -19`). Measured on a generated playtest (`src/record/bench.rs`,
//! `scripts/recording-bench.sh`; 10 h, 2.16 M frames, 278 MB of JSON Lines): `zstd -19` of the
//! finished file makes 28 MB in 13 s on 16 cores, smaller than any format compressed while
//! recording (zstd 9 in the writer: 36 MB, and ~80 MB of compressor memory in the game; zstd 19:
//! 30 MB, ~215 MB). Encoding costs under 0.2 µs a frame in JSON as in any binary format tried
//! (MessagePack, postcard, bitcode), and a binary format compressed came out at most 15 %
//! smaller — not worth mirror types and a file no one can read.
//!
//! serde_json needs its `float_roundtrip` feature here: without it, a digest read back from
//! the file was one ulp off the live value in about one run in five, and replay reported a
//! divergence that wasn't there (found by bevy_playtest_recorder's prototype).

use std::fs::File;
use std::hash::Hasher;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use bevy::input::ButtonState;
use bevy::input::gamepad::{GamepadAxis, GamepadButton};
use bevy::input::keyboard::{Key, KeyCode};
use bevy::input::mouse::{MouseButton, MouseScrollUnit};
use bevy::input::touch::{ForceTouch, TouchPhase};
use bevy::math::{Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The format this build writes and reads.
pub(crate) const FORMAT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct SessionHeader {
    pub format: u32,
    /// The app's name (`McpHarnessConfig::resolved_app_name`).
    pub game: String,
    /// A hash of the executable: replay refuses any other build.
    pub build: String,
    pub seed: u64,
    pub started_unix_ms: u64,
    pub digest_every: u64,
}

#[derive(Serialize, Deserialize, Default, Debug)]
pub(crate) struct FrameRecord {
    /// Counted from the first recorded frame.
    pub frame: u64,
    /// `Time<Real>`'s delta this frame: replay runs the frame with exactly this. A frame step
    /// (`game/time`) shows here as its `frame_ms`.
    pub dt_ns: u64,
    /// Game time was paused this frame (the overlay, an agent's `time_control`): replay pauses
    /// it for the same frames.
    #[serde(default, skip_serializing_if = "is_false")]
    pub paused: bool,
    /// `Time<Virtual>`'s relative speed this frame, when it wasn't 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// The input the game saw this frame, in order: a person's and an agent's mocks alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<RecordedInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<Entry>,
    /// The game's state digest, every `digest_every` frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Value>,
    /// Wall-clock time every 60 frames, to place notes from outside the game (a voice
    /// transcript) on frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unix_ms: Option<u64>,
}

/// One input message, as bevy's input types; the window it came from is left out (replay sends
/// it to its own primary window). Positions are logical pixels, as bevy's messages have them.
/// Every kind bevy turns into input: keyboard, mouse, cursor, touch, gestures, IME, file drops
/// and gamepads (a pad by its recorded entity, `Entity::to_bits`: replay spawns its own).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "input", rename_all = "snake_case")]
pub(crate) enum RecordedInput {
    Key {
        code: KeyCode,
        logical: Key,
        state: ButtonState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        repeat: bool,
    },
    MouseButton {
        button: MouseButton,
        state: ButtonState,
    },
    MouseMotion {
        delta: Vec2,
    },
    MouseWheel {
        unit: MouseScrollUnit,
        x: f32,
        y: f32,
        phase: TouchPhase,
    },
    KeyboardFocusLost,
    /// The cursor's position in the window (`CursorMoved`; picking and `Window::cursor_position`
    /// read it), and its entering and leaving the window.
    CursorMoved {
        position: Vec2,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delta: Option<Vec2>,
    },
    CursorEntered,
    CursorLeft,
    /// A finger on a touchscreen (phones, tablets, handhelds): `id` tells fingers apart.
    Touch {
        phase: TouchPhase,
        position: Vec2,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        force: Option<ForceTouch>,
        id: u64,
    },
    /// Touchpad gestures (macOS, iOS).
    Pinch {
        delta: f32,
    },
    Rotation {
        delta: f32,
    },
    DoubleTap,
    Pan {
        delta: Vec2,
    },
    /// Text composed by an input method (CJK, a handheld's on-screen keyboard).
    ImePreedit {
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<(usize, usize)>,
    },
    ImeCommit {
        value: String,
    },
    ImeEnabled,
    ImeDisabled,
    /// A file dragged onto the window (replay drops the same path: it must still be there).
    FileDropped {
        path: std::path::PathBuf,
    },
    FileHovered {
        path: std::path::PathBuf,
    },
    FileHoverCanceled,
    /// A gamepad plugged in (on replay, a new entity stands in for `gamepad`) or unplugged.
    GamepadConnected {
        gamepad: u64,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vendor_id: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        product_id: Option<u16>,
    },
    GamepadDisconnected {
        gamepad: u64,
    },
    /// A button's raw value (0–1; triggers in between) and an axis's (−1–1), before
    /// `GamepadSettings` filter them, as bevy_gilrs sends them.
    GamepadButton {
        gamepad: u64,
        button: GamepadButton,
        value: f32,
    },
    GamepadAxis {
        gamepad: u64,
        axis: GamepadAxis,
        value: f32,
    },
}

impl RecordedInput {
    /// Gamepad input arrives in `PreUpdate` (bevy_gilrs), the rest before the frame (winit):
    /// each is recorded and replayed where it arrives.
    pub(crate) fn is_gamepad(&self) -> bool {
        matches!(
            self,
            Self::GamepadConnected { .. }
                | Self::GamepadDisconnected { .. }
                | Self::GamepadButton { .. }
                | Self::GamepadAxis { .. }
        )
    }
}

/// Something that happened on a frame, other than input.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub(crate) enum Entry {
    /// A game message registered with `record_message`.
    Message { name: String, value: Value },
    /// A method call that ran this frame (after `Last`): the method, its params and whether
    /// it succeeded. Replay doesn't run the harness's again (their input and time effects are
    /// in the recorded inputs and frame times); it runs the game's own. Polls are left out
    /// (`is_read_only`); the MCP call they serve is a [`Entry::Call`].
    Tool {
        /// Who called: the MCP session (`mcp-<n>`, as its [`Entry::Call`]s name it), `human`
        /// (the overlay's own controls) or `replay`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        method: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<Value>,
        ok: bool,
    },
    /// An MCP tool call that ended this frame, every one, reads included: which session and
    /// client made it (the name and version the client gave when it connected — the
    /// overlay's Tools menu is `bevy_mcp_harness overlay`, a person), the tool, its
    /// arguments, whether it succeeded and how long it took.
    Call(crate::dispatch::McpCallMade),
    /// A note (`game/note`), or a press on a button in the agent's panel.
    /// Boxed: with what it is about, a note is many times the other entries' size.
    Note(Box<super::Note>),
    /// The overlay opened or closed.
    Overlay { open: bool },
}

/// An entity as it was on a frame: enough to find it again on replay and to show what state it
/// was in.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub(crate) struct EntitySnapshot {
    /// `Entity::to_bits`. The same on replay only if spawning happened in the same order:
    /// confirm by `name` and `components`.
    pub id: u64,
    pub name: Option<String>,
    /// Names from the root down to this entity, for an entity that is a child.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    /// The game's own description, from `describe_entity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub translation: Option<Vec3>,
    /// Every reflected component, by short type name.
    pub components: Map<String, Value>,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// A hash of the running executable. A recording replays only in the build that made it: any
/// change to the game is a different game.
pub(crate) fn build_id() -> std::io::Result<String> {
    let mut file = File::open(std::env::current_exe()?)?;
    let mut hasher = std::hash::DefaultHasher::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.write(&buffer[..read]);
    }
    Ok(format!("{:016x}", hasher.finish()))
}

/// Reads a session directory. A truncated last line (the game was killed while writing it)
/// is dropped; the frames before it replay.
pub(crate) fn read_session(dir: &Path) -> Result<(SessionHeader, Vec<FrameRecord>), String> {
    let header_path = dir.join("session.json");
    let header: SessionHeader = File::open(&header_path)
        .map_err(|err| format!("{}: {err}", header_path.display()))
        .and_then(|file| {
            serde_json::from_reader(file).map_err(|err| format!("{}: {err}", header_path.display()))
        })?;
    if header.format != FORMAT_VERSION {
        return Err(format!(
            "session format {} (this build reads {FORMAT_VERSION})",
            header.format
        ));
    }
    let frames_path = dir.join("frames.jsonl");
    let file =
        File::open(&frames_path).map_err(|err| format!("{}: {err}", frames_path.display()))?;
    let lines: Vec<String> = BufReader::new(file)
        .lines()
        .collect::<Result<_, _>>()
        .map_err(|err| format!("{}: {err}", frames_path.display()))?;
    let mut frames = Vec::with_capacity(lines.len());
    for (number, line) in lines.iter().enumerate() {
        match serde_json::from_str::<FrameRecord>(line) {
            Ok(frame) => frames.push(frame),
            Err(_) if number + 1 == lines.len() => break,
            Err(err) => {
                return Err(format!(
                    "{} line {}: {err}",
                    frames_path.display(),
                    number + 1
                ));
            }
        }
    }
    Ok((header, frames))
}
