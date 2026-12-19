//! The session directory: `session.json` (a [`SessionHeader`]) and `frames.jsonl.zst` (one
//! [`FrameRecord`] per line, one line per frame, through a zstd stream).
//!
//! JSON Lines, so a recording can be read by hand and by any tool (a classifier reading it
//! for review, ADR 0019): `zstdcat frames.jsonl.zst | jq`. Fields that are empty on most frames
//! are left out of the line.
//!
//! Compressed because the size of a playtest's package is what a recording costs — encoding is
//! a fraction of a microsecond a frame in every format tried. Measured on a generated playtest
//! (`src/record/bench.rs`, `scripts/recording-bench.sh`; 10 h, 2.16 M frames): plain JSON
//! Lines 28 MB an hour, this 3.6. A binary format gained little once compressed (postcard
//! with the same compression, 3.1) for mirror types and a file no one can read; how often the
//! stream is flushed mattered more than the format — flushed every frame, zstd made half the
//! difference (7 MB an hour), since each flush ends a block. So the writer flushes once a
//! second (`recorder::FLUSH_EVERY`): a game killed outright loses at most its last second; a
//! clean exit or a panic finishes the stream. A stream cut short reads up to its last flush.
//!
//! serde_json needs its `float_roundtrip` feature here: without it, a digest read back from
//! the file was one ulp off the live value in about one run in five, and replay reported a
//! divergence that wasn't there (found by bevy_playtest_recorder's prototype).

use std::fs::File;
use std::hash::Hasher;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyCode};
use bevy::input::mouse::{MouseButton, MouseScrollUnit};
use bevy::input::touch::TouchPhase;
use bevy::math::{Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The format this build writes and reads.
pub(crate) const FORMAT_VERSION: u32 = 2;

/// The frames file in a session directory.
pub(crate) const FRAMES_FILE: &str = "frames.jsonl.zst";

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
/// it to its own primary window).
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
}

/// Something that happened on a frame, other than input.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub(crate) enum Entry {
    /// A game message registered with `record_message`.
    Message { name: String, value: Value },
    /// A tool call that ran this frame (after `Last`): the method, its params (with the
    /// caller's `client` key: `human` for the overlay, `mcp-<n>` for an MCP session) and
    /// whether it succeeded. Replay doesn't run them again: their input and time effects are
    /// in the recorded inputs and frame times.
    Tool {
        /// `mcp` or `human` (the overlay).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        method: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<Value>,
        ok: bool,
    },
    /// A note (`game/note`), or a press on a button in the agent's panel.
    Note(super::Note),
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

/// Reads a session directory. A stream cut short (the game was killed) reads to its last
/// flush, and a truncated last line is dropped; the frames before it replay.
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
    let frames_path = dir.join(FRAMES_FILE);
    let decoder = File::open(&frames_path)
        .and_then(zstd::stream::read::Decoder::new)
        .map_err(|err| format!("{}: {err}", frames_path.display()))?;
    // A read error is the end of a cut stream: what came before it is whole.
    let lines: Vec<String> = BufReader::new(decoder)
        .lines()
        .map_while(Result::ok)
        .collect();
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
