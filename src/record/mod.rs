//! Session recording and replay (feature `record`, ADR 0019), and notes.
//!
//! A recorded session is a directory: `session.json` and one JSON line per frame with the
//! frame's real-time delta, whether game time was paused, the input the game saw (a person's
//! and an agent's mocks alike), the tool calls that ran, notes, the game's recorded messages,
//! and every `digest_every` frames the game's state digest. Replay runs the same build with
//! the recorded deltas, pauses and input, and stops at the first digest that differs
//! (`replay.rs`). Ported from bevy_playtest_recorder's prototype (its ADR 0001), whose findings
//! carry over: rewriting input in place keeps keys from the game; a game with its gameplay in
//! `FixedUpdate` and a seeded RNG replays exactly; serde_json needs `float_roundtrip`.
//!
//! Notes (`game/note`) are what a person or an agent says about the game at a frame, with
//! snapshots of the entities they are about. They are kept for `game/notes` (the agent's
//! `read_notes`) whether or not a session is being recorded, and written to the session when
//! one is. Every note is also appended, as one JSON line, to the run folder's `notes.jsonl`
//! (`crate::run`; created at the first note, beside the run's captures): a person's notes
//! outlive the game without `--record`.
//!
//! Frame order while recording:
//! - `First`: the overlay rewrites its own keys (feature `overlay`), then
//!   [`RecordSystems::Input`] copies the input the game will see; after bevy's time update, the
//!   frame's pause and speed are sampled.
//! - `Last`: the digest, after the game's systems.
//! - [`crate::dispatch::HarnessDispatch`]: the tool calls run, then the frame's line is sent to
//!   the writer thread.

#[cfg(test)]
mod bench;
mod format;
pub(crate) mod recorder;
mod replay;
mod snapshot;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(feature = "overlay")]
pub(crate) use format::build_id;
pub(crate) use format::{EntitySnapshot, Entry};

use crate::brp::{EntityParam, PerClient, client_key, invalid_params, parse_params};
use crate::dispatch::MethodResult;

/// Whether this run records a session, replays one, or neither — see
/// [`crate::McpHarnessConfig::record`]. `from_env` reads `--record` (into the run folder's
/// `recording/`) and `--replay <dir>`.
#[derive(Clone, Debug, Default)]
pub enum RecordMode {
    /// Neither (notes are still kept for `read_notes`).
    #[default]
    Off,
    /// Record a session into this directory (created), or, with `None`, into the run
    /// folder's `recording/`.
    Record {
        /// The session directory; `None` = `<run folder>/recording`.
        dir: Option<PathBuf>,
    },
    /// Replay the session in this directory. The build must be the one that recorded it.
    Replay {
        /// The session directory.
        dir: PathBuf,
    },
}

impl RecordMode {
    /// The mode `--record` / `--replay <dir>` in `args` ask for.
    pub(crate) fn from_args(args: &[String]) -> Self {
        if let Some(dir) = args
            .iter()
            .position(|arg| arg == "--replay")
            .and_then(|i| args.get(i + 1))
        {
            return Self::Replay {
                dir: PathBuf::from(dir),
            };
        }
        if args.iter().any(|arg| arg == "--record") {
            return Self::Record { dir: None };
        }
        Self::Off
    }
}

/// The seed a game should start its RNG from, so a replay draws the same numbers: chosen per
/// recorded session, read back from it on replay, and time-based otherwise.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordSeed(pub u64);

/// What a game registers so its sessions replay and read well.
pub trait RecordAppExt {
    /// Record every `M` the game sends, as an entry on the frame it was read. These are the
    /// game's story ("player took damage") for whoever reads the session.
    fn record_message<M: Message + Serialize>(&mut self) -> &mut Self;

    /// The values that must match on replay: player position, health, score. Called every
    /// `digest_every` frames in `Last`; return a JSON object, so a divergence report can name
    /// the values that differ. Keep it small.
    fn record_digest(
        &mut self,
        digest: impl Fn(&mut World) -> Value + Send + Sync + 'static,
    ) -> &mut Self;

    /// Describe an entity in game terms for a note about it ("goblin, chasing, hp 0"). Return
    /// `None` for entities the game has nothing to say about.
    fn describe_entity(
        &mut self,
        describe: impl Fn(&World, Entity) -> Option<String> + Send + Sync + 'static,
    ) -> &mut Self;
}

impl RecordAppExt for App {
    fn record_message<M: Message + Serialize>(&mut self) -> &mut Self {
        self.add_systems(
            Last,
            recorder::record_messages::<M>
                .before(RecordSystems::Digest)
                .run_if(recording),
        )
    }

    fn record_digest(
        &mut self,
        digest: impl Fn(&mut World) -> Value + Send + Sync + 'static,
    ) -> &mut Self {
        self.insert_resource(DigestHook(Box::new(digest)))
    }

    fn describe_entity(
        &mut self,
        describe: impl Fn(&World, Entity) -> Option<String> + Send + Sync + 'static,
    ) -> &mut Self {
        self.insert_resource(DescribeHook(Box::new(describe)))
    }
}

#[derive(Resource)]
pub(crate) struct DigestHook(pub Box<dyn Fn(&mut World) -> Value + Send + Sync>);

type DescribeFn = dyn Fn(&World, Entity) -> Option<String> + Send + Sync;

#[derive(Resource)]
pub(crate) struct DescribeHook(pub Box<DescribeFn>);

/// The game's digest for this frame, if it registered one. The hook is taken out of the world
/// while it runs, since it needs `&mut World`.
pub(crate) fn digest(world: &mut World) -> Option<Value> {
    let hook = world.remove_resource::<DigestHook>()?;
    let value = (hook.0)(world);
    world.insert_resource(hook);
    Some(value)
}

/// What this run is doing with sessions.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Off,
    Recording,
    Replaying,
    /// A replay ended (finished or diverged): live input and time again.
    Detached,
}

pub(crate) fn recording(phase: Option<Res<Phase>>) -> bool {
    phase.is_some_and(|phase| *phase == Phase::Recording)
}

pub(crate) fn replaying(phase: Option<Res<Phase>>) -> bool {
    phase.is_some_and(|phase| *phase == Phase::Replaying)
}

/// The recorder's systems, for ordering against: the overlay rewrites its keys before
/// [`RecordSystems::Input`] copies what the game sees.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RecordSystems {
    Input,
    Digest,
}

/// The overlay has the input (feature `overlay`): while it is open the game sees no input,
/// and only releases are recorded — the overlay releases every held key and button when it
/// opens, by real messages, so live and replay agree on what is held after it closes.
#[derive(Resource, Default)]
pub(crate) struct OverlayHasInput(pub bool);

/// The frame being recorded. Systems add to `current` during the frame; the flush writes it
/// after the frame's tool calls and starts the next. Also kept in replay, where `index` is the
/// frame being replayed.
#[derive(Resource, Default)]
pub(crate) struct FrameLog {
    pub index: u64,
    pub current: format::FrameRecord,
}

/// Adds an entry to the frame being recorded (nothing when not recording).
pub(crate) fn push_entry(world: &mut World, entry: Entry) {
    if world
        .get_resource::<Phase>()
        .is_some_and(|phase| *phase == Phase::Recording)
    {
        world.resource_mut::<FrameLog>().current.entries.push(entry);
    }
}

/// A note about the game: from a person (the overlay, author `human`) or an agent (author
/// `agent`), or a press on a button of the agent's panel (`kind: press`, `text` = the signal).
#[derive(Serialize, Deserialize, Debug, Clone)]
pub(crate) struct Note {
    pub seq: u64,
    pub frame: u32,
    pub author: String,
    pub kind: NoteKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<EntitySnapshot>,
    /// The capture the note is about (a path `game/screenshot` returned); the plain view when
    /// the overlay took several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<String>,
    /// Every view of that moment by name (`plain`, `depth`, `normals`, …): the overlay's
    /// Capture takes one file per view.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub views: BTreeMap<String, String>,
    /// A press's `data-with` payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NoteKind {
    Note,
    Press,
}

/// The most notes kept for `game/notes`; the oldest go first.
const MAX_NOTES: usize = 256;
/// The longest note text accepted.
const MAX_NOTE_TEXT: usize = 4000;
/// The most entities one note may be about.
const MAX_NOTE_ENTITIES: usize = 32;
/// The most views one note may name, and the longest view name.
const MAX_NOTE_VIEWS: usize = 16;
const MAX_VIEW_NAME: usize = 32;
/// The longest capture path a note keeps.
const MAX_CAPTURE_PATH: usize = 1024;

/// The captures a note is about: one path, and every view of that moment by name.
#[derive(Default)]
pub(crate) struct NoteCaptures {
    pub capture: Option<String>,
    pub views: BTreeMap<String, String>,
}

/// Notes, and how far each reader has read.
#[derive(Resource, Default)]
pub(crate) struct Notes {
    next_seq: u64,
    notes: VecDeque<Note>,
    cursors: PerClient<u64>,
    /// This run's notes file, once the first note named it.
    file: Option<PathBuf>,
    /// A write failed and was logged: later failures are not.
    file_warned: bool,
}

impl Notes {
    /// Adds a note (given everything but its `seq`) and returns its `seq`.
    pub(crate) fn add(&mut self, mut note: Note) -> u64 {
        self.next_seq += 1;
        note.seq = self.next_seq;
        if self.notes.len() >= MAX_NOTES {
            self.notes.pop_front();
        }
        self.notes.push_back(note);
        self.next_seq
    }

    /// The notes by these authors after `client`'s cursor, which moves past them.
    fn read(&mut self, client: &str, authors: &[&str]) -> Vec<Note> {
        let after = *self.cursors.slot(client);
        let unread: Vec<Note> = self
            .notes
            .iter()
            .filter(|note| note.seq > after && authors.contains(&note.author.as_str()))
            .cloned()
            .collect();
        *self.cursors.slot(client) = self.next_seq;
        unread
    }
}

/// The frame a note is stamped with (the app's frame counter).
pub(crate) fn frame_now(world: &World) -> u32 {
    world
        .get_resource::<bevy::diagnostic::FrameCount>()
        .map_or(0, |frame| frame.0)
}

/// Records a note: snapshots its entities, keeps it for `game/notes`, writes it to the
/// session. Returns its `seq`.
pub(crate) fn add_note(
    world: &mut World,
    author: &str,
    kind: NoteKind,
    text: String,
    entities: &[Entity],
    captures: NoteCaptures,
    data: Option<Value>,
) -> u64 {
    let snapshots: Vec<EntitySnapshot> = entities
        .iter()
        .filter_map(|&entity| snapshot::entity(world, entity))
        .collect();
    let mut note = Note {
        seq: 0,
        frame: frame_now(world),
        author: author.to_owned(),
        kind,
        text,
        entities: snapshots,
        capture: captures.capture,
        views: captures.views,
        data,
    };
    let seq = world.resource_mut::<Notes>().add(note.clone());
    note.seq = seq;
    persist(world, &note);
    let names: Vec<_> = note
        .entities
        .iter()
        .filter_map(|entity| entity.name.as_deref())
        .collect();
    info!(
        "frame {}: {} {:?} from {author} about {names:?}",
        note.frame,
        match kind {
            NoteKind::Note => "note",
            NoteKind::Press => "panel press",
        },
        note.text
    );
    push_entry(world, Entry::Note(note));
    seq
}

#[derive(Deserialize)]
struct NoteParams {
    text: String,
    #[serde(default)]
    entities: Vec<EntityParam>,
    capture: Option<String>,
    #[serde(default)]
    views: BTreeMap<String, String>,
    client: Option<String>,
}

/// `game/note` — records a note at this frame: `text` (at most 4000 characters), optional
/// `entities` (ids, at most 32; each is snapshotted with its reflected components and the
/// game's description), `capture` (a capture path the note is about) and `views` (every view of
/// that moment by name, `{"plain": path, "depth": path, …}`, at most 16). Author `human` when
/// the overlay sends it (`client: "human"`), `agent` otherwise. Answers `{seq, frame, file}`
/// (`file`: this run's notes file).
pub(crate) fn note_method(params: In<Option<Value>>, world: &mut World) -> MethodResult {
    let NoteParams {
        text,
        entities,
        capture,
        views,
        client,
    } = parse_params(params.0)?;
    let client = client_key(client)?;
    if text.trim().is_empty() {
        return Err(invalid_params("text: a note needs text"));
    }
    if text.chars().count() > MAX_NOTE_TEXT {
        return Err(invalid_params(format!(
            "text: at most {MAX_NOTE_TEXT} characters"
        )));
    }
    if entities.len() > MAX_NOTE_ENTITIES {
        return Err(invalid_params(format!(
            "entities: at most {MAX_NOTE_ENTITIES}"
        )));
    }
    if capture
        .as_ref()
        .is_some_and(|path| path.len() > MAX_CAPTURE_PATH)
    {
        return Err(invalid_params(format!(
            "capture: at most {MAX_CAPTURE_PATH} bytes"
        )));
    }
    if views.len() > MAX_NOTE_VIEWS {
        return Err(invalid_params(format!("views: at most {MAX_NOTE_VIEWS}")));
    }
    if let Some((name, _)) = views.iter().find(|(name, path)| {
        name.is_empty() || name.len() > MAX_VIEW_NAME || path.len() > MAX_CAPTURE_PATH
    }) {
        return Err(invalid_params(format!(
            "views: {name:?}: a name of 1–{MAX_VIEW_NAME} bytes and a path of at most \
             {MAX_CAPTURE_PATH}"
        )));
    }
    let entities: Vec<Entity> = entities.into_iter().map(|EntityParam(e)| e).collect();
    if let Some(missing) = entities
        .iter()
        .find(|&&entity| world.get_entity(entity).is_err())
    {
        return Err(invalid_params(format!(
            "entities: {} does not exist",
            missing.to_bits()
        )));
    }
    let author = if client == "human" { "human" } else { "agent" };
    let seq = add_note(
        world,
        author,
        NoteKind::Note,
        text,
        &entities,
        NoteCaptures { capture, views },
        None,
    );
    Ok(json!({"seq": seq, "frame": frame_now(world), "file": notes_file(world)}))
}

#[derive(Deserialize)]
struct NotesParams {
    /// `human` (default), `agent` or `all`.
    from: Option<String>,
    client: Option<String>,
}

/// `game/notes` — the notes since this client's last read (`from`: `human`, the default, for a
/// person's notes and panel presses; `agent`; or `all`), oldest first, and `file`: this run's
/// notes file (every note so far, kept after the game exits), `null` before the first note.
pub(crate) fn notes_method(params: In<Option<Value>>, world: &mut World) -> MethodResult {
    let NotesParams { from, client } = parse_params(params.0)?;
    let client = client_key(client)?;
    let authors: &[&str] = match from.as_deref() {
        None | Some("human") => &["human"],
        Some("agent") => &["agent"],
        Some("all") => &["human", "agent"],
        Some(other) => {
            return Err(invalid_params(format!(
                "from: `human`, `agent` or `all`, not {other:?}"
            )));
        }
    };
    let notes = world.resource_mut::<Notes>().read(&client, authors);
    Ok(json!({"notes": notes, "frame": frame_now(world), "file": notes_file(world)}))
}

/// Appends `note` to this run's notes file (see the module docs). Synchronous: a note is one
/// short line, written when a person or an agent sends one, not every frame. A failure is
/// logged once and never fails the note.
fn persist(world: &mut World, note: &Note) {
    let Some(run) = world.get_resource::<crate::run::RunPaths>() else {
        return;
    };
    let (dir, path) = (run.dir.clone(), run.notes());
    let mut notes = world.resource_mut::<Notes>();
    let first = notes.file.replace(path.clone()).is_none();
    match append_line(&dir, &path, note) {
        Ok(()) if first => info!("notes are written to {}", path.display()),
        Ok(()) => {}
        Err(error) if !notes.file_warned => {
            notes.file_warned = true;
            warn!("notes: can't write {}: {error}", path.display());
        }
        Err(_) => {}
    }
}

fn append_line(dir: &Path, path: &Path, note: &Note) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut line = serde_json::to_vec(note)?;
    line.push(b'\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(&line)
}

/// The notes file's path for a method answer, once a note was written.
fn notes_file(world: &World) -> Value {
    world
        .resource::<Notes>()
        .file
        .as_ref()
        .map_or(Value::Null, |path| json!(path.display().to_string()))
}

/// Adds notes, the two note methods, and the recorder or the replay per `mode`.
pub(crate) fn install(
    app: &mut App,
    mode: &RecordMode,
    app_name: &str,
    run: &crate::run::RunPaths,
) {
    app.init_resource::<Notes>()
        .init_resource::<FrameLog>()
        .init_resource::<OverlayHasInput>();
    crate::dispatch::register(app, "game/note", note_method);
    crate::dispatch::register(app, "game/notes", notes_method);
    match mode {
        RecordMode::Off => {
            app.insert_resource(Phase::Off)
                .insert_resource(RecordSeed(recorder::unix_ms() ^ recorder::SEED_MIX));
        }
        RecordMode::Record { dir } => recorder::install(
            app,
            &dir.clone().unwrap_or_else(|| run.recording()),
            app_name,
        ),
        RecordMode::Replay { dir } => replay::install(app, dir),
    }
}

/// Prints `message` and exits: a session that can't be written or replayed is not a game to
/// play on silently.
pub(crate) fn exit_with(message: &str) -> ! {
    eprintln!("bevy_mcp_harness: {message}");
    std::process::exit(2)
}
