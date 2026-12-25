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
//! outlive the game in a run without a recording (`--no-record`).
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
pub(crate) mod format;
pub(crate) mod recorder;
pub(crate) mod replay;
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
/// [`crate::McpHarnessConfig::record`]. Every run records by default (into the run folder's
/// `recording/`): forgetting to turn it on loses a run that can't be played again, and it
/// costs well under a microsecond a frame. `from_env` reads `--no-record` and
/// `--replay <dir>` (`--record`, the default, is still accepted).
#[derive(Clone, Debug)]
pub enum RecordMode {
    /// Neither (notes are still kept for `read_notes`).
    Off,
    /// Record a session into this directory (created), or, with `None`, into the run
    /// folder's `recording/` (the default).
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

impl Default for RecordMode {
    fn default() -> Self {
        Self::Record { dir: None }
    }
}

impl RecordMode {
    /// The mode `--no-record` / `--replay <dir>` in `args` ask for: recording otherwise.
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
        if args.iter().any(|arg| arg == "--no-record") {
            return Self::Off;
        }
        Self::default()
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
    /// `PreUpdate`, in `InputSystems` before bevy applies the gamepads' raw events: records
    /// them, or on replay puts the recorded ones in their place.
    Gamepad,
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
    /// What the note is attached to: a run, a capture, or entities in a capture. Every note
    /// has one (a line written before it existed reads as about its file's run).
    #[serde(default)]
    pub about: About,
    /// The run that wrote it, when that isn't [`About::run`]: a note added later, from the
    /// Runs view of another run, to a run's capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_run: Option<String>,
    /// When it was written (Unix ms; lines from before it have none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc_ms: Option<u64>,
    /// The entities its text links to, `[label](entity:<id>)` in its Markdown: each one's
    /// sidecar row from [`About::capture`] (as in [`About::entities`]) with `label`, the
    /// link's text, or `{entity, name, label}` for a live entity of a note on this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Value>,
}

/// What a note is attached to. No capture: the run. A capture and no entities: the capture.
/// Both: those entities as that capture shows them.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct About {
    /// The run's folder name (`<ms>-<port>`).
    pub run: String,
    /// The capture: its file name in the run's `captures/`, else the path as given (a host's
    /// own screenshots directory).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<String>,
    /// The capture's frame, from its sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u32>,
    /// The entities in the capture: each one's row from the capture's sidecar (`entity`,
    /// `name`, `bounding_box`/`rect`, `depth`, …; `table`: `entities` or `ui`), copied so
    /// the note says what was picked without the sidecar, or `{entity, name}` when the
    /// sidecar has no row for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<Value>,
    /// Where in the capture (its pixels) the person picked them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f32; 2]>,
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

/// The largest sidecar read for a note's `about`.
const MAX_SIDECAR_BYTES: u64 = 16 << 20;

/// A capture's sidecar (`<capture>.json`), if it can be read.
fn read_sidecar(capture: &Path) -> Option<Value> {
    let path = capture.with_extension("json");
    if std::fs::metadata(&path).ok()?.len() > MAX_SIDECAR_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The sidecar row of `entity`: from its `entities` table (3D, 2D), else its `ui` rows, else
/// its place in the `hierarchy` table (name, kind, parent), with `table` saying which, and `components`: the values the capture kept for it and its
/// ancestors (`crate::components`), `[{entity, name?, values}]`, nearest first.
pub(crate) fn sidecar_row(sidecar: &Value, entity: u64) -> Option<Value> {
    let mut row = ["entities", "ui"]
        .into_iter()
        .find_map(|table| {
            let mut row = sidecar[table]
                .as_array()?
                .iter()
                .find(|row| row["entity"].as_u64() == Some(entity))?
                .clone();
            row["table"] = json!(table);
            Some(row)
        })
        // An entity in the capture's tree without a row of its own (the named root of a
        // model, whose parts have the boxes): picked from the modal's outliner.
        .or_else(|| {
            let node = sidecar["hierarchy"].get(entity.to_string())?;
            let mut row = json!({"entity": entity, "table": "hierarchy"});
            for key in ["name", "kind", "parent"] {
                if !node[key].is_null() {
                    row[key] = node[key].clone();
                }
            }
            Some(row)
        })?;
    let components: Vec<Value> = crate::components::values_for(&sidecar["components"], entity)
        .into_iter()
        .filter(|(_, _, values)| values.as_object().is_some_and(|values| !values.is_empty()))
        .map(|(entity, name, values)| json!({"entity": entity, "name": name, "values": values}))
        .collect();
    if !components.is_empty() {
        row["components"] = json!(components);
    }
    Some(row)
}

/// The most entity links one note keeps.
const MAX_NOTE_LINKS: usize = 32;
/// The scheme of an entity link in a note's Markdown: `[barrel](entity:4294966645)`.
pub(crate) const ENTITY_LINK: &str = "entity:";

/// The entity an `entity:` link destination names: `entity:<bits>` (the u64 the tools report,
/// as the editor inserts it) or `entity:<index>v<generation>` (Bevy's `Display` form, as the
/// game's logs print it — typed or pasted by hand). Digits only, no sign or space: anything
/// else is no entity link. A `v` form that names no valid entity (index `u32::MAX`) is none.
pub(crate) fn entity_link_id(dest: &str) -> Option<u64> {
    let id = dest.strip_prefix(ENTITY_LINK)?;
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if digits(id) {
        return id.parse().ok();
    }
    let (index, generation) = id.split_once('v')?;
    if !digits(index) || !digits(generation) {
        return None;
    }
    crate::brp::entity_bits_from_text(id).filter(|&bits| Entity::try_from_bits(bits).is_some())
}

/// The entity links of a note's Markdown, in order: each link's text and the id in its
/// `entity:<id>` destination (see [`entity_link_id`]). Links in code are text, as Markdown
/// says; a destination that isn't `entity:` and an id is no entity link.
pub(crate) fn entity_links(text: &str) -> Vec<(String, u64)> {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let mut links = Vec::new();
    let mut open: Option<(String, u64)> = None;
    for event in Parser::new(text) {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                open = entity_link_id(&dest_url).map(|id| (String::new(), id));
            }
            Event::Text(part) | Event::Code(part) => {
                if let Some((label, _)) = open.as_mut() {
                    label.push_str(&part);
                }
            }
            Event::End(TagEnd::Link) => links.extend(open.take()),
            _ => {}
        }
    }
    links
}

/// The rows of a note's entity links: from the capture's sidecar, or, for a note on this
/// run without a capture, the live entity's name. A link to an entity in neither is a
/// mistake, named.
fn resolve_links(
    world: &World,
    text: &str,
    about: &About,
    sidecar: Option<&Value>,
) -> Result<Vec<Value>, crate::dispatch::MethodError> {
    let links = entity_links(text);
    if links.len() > MAX_NOTE_LINKS {
        return Err(invalid_params(format!(
            "text: at most {MAX_NOTE_LINKS} entity links"
        )));
    }
    let current = crate::run::folder_name(&world.resource::<crate::run::RunPaths>().dir);
    let mut rows = Vec::with_capacity(links.len());
    for (label, id) in links {
        // As the note may have written it: the bits, then the logs' form.
        let name = match Entity::try_from_bits(id) {
            Some(entity) => format!("entity:{id} ({entity})"),
            None => format!("entity:{id}"),
        };
        let mut row = if let Some(sidecar) = sidecar {
            sidecar_row(sidecar, id).ok_or_else(|| {
                invalid_params(format!(
                    "text: the link to {name} names nothing in the capture's sidecar"
                ))
            })?
        } else if about.capture.is_none() && about.run == current {
            let entity = Entity::try_from_bits(id)
                .filter(|&entity| world.get_entity(entity).is_ok())
                .ok_or_else(|| {
                    invalid_params(format!("text: the link to {name}: no such entity"))
                })?;
            json!({"entity": id, "name": world.get::<Name>(entity).map(|name| name.as_str())})
        } else {
            return Err(invalid_params(format!(
                "text: the link to {name} needs a capture with a sidecar to point into"
            )));
        };
        row["label"] = json!(label);
        rows.push(row);
    }
    Ok(rows)
}

/// What a note is about, from `game/note`'s `run`, `capture`, `picked` and `at`, and the
/// live entities it snapshots. Also the folder the note goes to and the capture's sidecar.
fn resolve_about(
    world: &World,
    run: Option<&str>,
    capture: Option<&str>,
    picked: &[u64],
    at: Option<[f32; 2]>,
    live: &[EntitySnapshot],
) -> Result<(About, PathBuf, Option<Value>), crate::dispatch::MethodError> {
    let paths = world.resource::<crate::run::RunPaths>();
    let current = crate::run::folder_name(&paths.dir);
    let named = run
        .map(|name| crate::run::run_dir_named(paths, name))
        .transpose()?;
    let Some(capture) = capture else {
        if !picked.is_empty() || at.is_some() {
            return Err(invalid_params(
                "picked, at: entities and points are in a capture: name it in `capture`",
            ));
        }
        let dir = named.unwrap_or_else(|| paths.dir.clone());
        let about = About {
            run: crate::run::folder_name(&dir),
            ..default()
        };
        return Ok((about, dir, None));
    };
    let located = crate::run::locate_capture(paths, capture);
    let (dir, name, sidecar) = match &located {
        Some(found) => (
            found.run.clone(),
            found.file.clone(),
            read_sidecar(&found.path),
        ),
        // A capture outside the run folders (a host's own directory): this run's, by path.
        None => (paths.dir.clone(), capture.to_owned(), None),
    };
    let run_name = crate::run::folder_name(&dir);
    if let Some(named) = &named
        && crate::run::folder_name(named) != run_name
    {
        return Err(invalid_params(format!(
            "run: the capture is {run_name}'s, not {}",
            crate::run::folder_name(named)
        )));
    }
    if run_name != current && !live.is_empty() {
        return Err(invalid_params(
            "entities: live entities are this run's; for another run's capture name its              sidecar's entities in `picked`",
        ));
    }
    if !picked.is_empty() && sidecar.is_none() {
        return Err(invalid_params(
            "picked: the capture has no sidecar to pick from (a capture in a run folder, \
             polled once)",
        ));
    }
    let mut entities = Vec::new();
    for &entity in picked {
        let row = sidecar
            .as_ref()
            .and_then(|sidecar| sidecar_row(sidecar, entity))
            .ok_or_else(|| {
                invalid_params(format!("picked: {entity} isn't in the capture's sidecar"))
            })?;
        entities.push(row);
    }
    for snapshot in live {
        let row = sidecar
            .as_ref()
            .and_then(|sidecar| sidecar_row(sidecar, snapshot.id))
            .unwrap_or_else(|| json!({"entity": snapshot.id, "name": snapshot.name}));
        entities.push(row);
    }
    let about = About {
        run: run_name,
        capture: Some(name),
        frame: sidecar
            .as_ref()
            .and_then(|sidecar| sidecar["frame"].as_u64())
            .and_then(|frame| u32::try_from(frame).ok()),
        entities,
        at,
    };
    Ok((about, dir, sidecar))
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

/// The frame a note is stamped with: the game's ([`crate::GameFrame`]), not the updates that
/// ran while it was paused.
pub(crate) fn frame_now(world: &World) -> u32 {
    crate::game_frame::now(world)
}

/// Records a note about this run (a press on the agent's panel): snapshots its entities,
/// keeps it for `game/notes`, writes it to the session. Returns its `seq`.
#[cfg_attr(not(feature = "overlay"), allow(dead_code))]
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
    let dir = world.resource::<crate::run::RunPaths>().dir.clone();
    let about = About {
        run: crate::run::folder_name(&dir),
        ..default()
    };
    add_note_about(
        world,
        author,
        kind,
        text,
        snapshots,
        captures,
        data,
        about,
        Vec::new(),
        &dir,
    )
}

/// Records a note attached to `about`, into the notes file of the run folder `dir`.
#[allow(clippy::too_many_arguments)]
fn add_note_about(
    world: &mut World,
    author: &str,
    kind: NoteKind,
    text: String,
    snapshots: Vec<EntitySnapshot>,
    captures: NoteCaptures,
    data: Option<Value>,
    about: About,
    links: Vec<Value>,
    dir: &Path,
) -> u64 {
    let current = crate::run::folder_name(&world.resource::<crate::run::RunPaths>().dir);
    let from_run = (about.run != current).then_some(current);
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
        about,
        from_run,
        utc_ms: Some(crate::run::unix_ms()),
        links,
    };
    let seq = world.resource_mut::<Notes>().add(note.clone());
    note.seq = seq;
    persist(world, &note, dir);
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
    push_entry(world, Entry::Note(Box::new(note)));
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
    run: Option<String>,
    #[serde(default)]
    picked: Vec<u64>,
    at: Option<[f32; 2]>,
    client: Option<String>,
}

/// `game/note` — records a note: `text` (at most 4000 characters), attached to a run, a
/// capture, or entities in a capture ([`About`]):
/// - nothing more: this run; `run`: the run folder of that name beside this one;
/// - `capture` (a capture path): that capture, in the run whose `captures/` holds it;
/// - and `entities` (live ids, at most 32; each snapshotted with its reflected components and
///   the game's description; this run's captures only) or `picked` (ids from the capture's
///   sidecar, any run's, at most 32), with `at` (the point in the capture's pixels): those
///   entities in that capture, their sidecar rows copied.
///
/// `views` names every view of that moment, `{"plain": path, "depth": path, …}`, at most 16.
/// The note goes to the notes file of the run it is about. Author `human` when the overlay
/// sends it (`client: "human"`), `agent` otherwise. Answers `{seq, frame, file}` (`file`: the
/// notes file written).
pub(crate) fn note_method(params: In<Option<Value>>, world: &mut World) -> MethodResult {
    let NoteParams {
        text,
        entities,
        capture,
        views,
        run,
        picked,
        at,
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
    if entities.len() > MAX_NOTE_ENTITIES || picked.len() > MAX_NOTE_ENTITIES {
        return Err(invalid_params(format!(
            "entities, picked: at most {MAX_NOTE_ENTITIES} each"
        )));
    }
    if at.is_some_and(|at| at.iter().any(|v| !v.is_finite() || v.abs() > 1e6)) {
        return Err(invalid_params("at: two finite pixel coordinates"));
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
    let snapshots: Vec<EntitySnapshot> = entities
        .iter()
        .filter_map(|&entity| snapshot::entity(world, entity))
        .collect();
    let (about, dir, sidecar) = resolve_about(
        world,
        run.as_deref(),
        capture.as_deref(),
        &picked,
        at,
        &snapshots,
    )?;
    let links = resolve_links(world, &text, &about, sidecar.as_ref())?;
    let author = if client == "human" { "human" } else { "agent" };
    let seq = add_note_about(
        world,
        author,
        NoteKind::Note,
        text,
        snapshots,
        NoteCaptures { capture, views },
        None,
        about,
        links,
        &dir,
    );
    let file = dir.join(crate::run::NOTES_FILE);
    Ok(json!({"seq": seq, "frame": frame_now(world), "file": file.display().to_string()}))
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

/// Appends `note` to the notes file of the run folder `dir` — this run's, or the run it is
/// about (see the module docs). Synchronous: a note is one short line, written when a person
/// or an agent sends one, not every frame. A failure is logged once and never fails the note.
fn persist(world: &mut World, note: &Note, dir: &Path) {
    let Some(run) = world.get_resource::<crate::run::RunPaths>() else {
        return;
    };
    let this_run = run.dir == dir;
    let path = dir.join(crate::run::NOTES_FILE);
    let mut notes = world.resource_mut::<Notes>();
    let first = this_run && notes.file.replace(path.clone()).is_none();
    match append_line(dir, &path, note) {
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
        .init_resource::<OverlayHasInput>()
        .configure_sets(
            PreUpdate,
            RecordSystems::Gamepad
                .in_set(bevy::input::InputSystems)
                .before(bevy::input::gamepad::gamepad_connection_system)
                .before(bevy::input::gamepad::gamepad_event_processing_system),
        );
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

/// Prints `message` and exits: an explicit `--replay` that can't be read or verified should
/// fail loudly rather than run live silently.
pub(crate) fn exit_with(message: &str) -> ! {
    eprintln!("bevy_mcp_harness: {message}");
    std::process::exit(2)
}
