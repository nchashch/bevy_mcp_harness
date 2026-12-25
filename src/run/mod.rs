//! The run folder: everything one run of the game (start-up to exit) produced, in one place.
//!
//! ```text
//! mcp_harness/runs/
//! ├── latest -> 1797…-15710     the newest run (a symlink, Unix only)
//! └── <unix ms>-<port>/         `-<port>` only with the MCP listener on
//!     ├── run.json              what ran (the game's crate, version, commit), when, and how it ended
//!     ├── log.txt               the whole log (with `log_capture_layer`)
//!     ├── captures/             screenshots, sidecars, annotated copies
//!     ├── notes.jsonl           every note, at the first one
//!     └── recording/            unless `--no-record`
//! ```
//!
//! Everything is written uncompressed while the game plays; `scripts/pack-run.sh`, or the
//! overlay's Runs view ([`pack`]), compresses a finished folder into one `<run>.tar.zst` for
//! keeping or sending. The view lists the folders with [`list`], from their `run.json`.
//!
//! Captures and notes went to one `screenshots/` directory shared by every run, and a
//! recording to `sessions/`: telling one playtest's files from another's took timestamps, and
//! nothing could be handed over or deleted as one piece.
//!
//! `run.json` is written when the harness is installed and again when the app is dropped,
//! with the end time, the frame count and how the run ended. A run that crashed hard (killed,
//! aborted) keeps `ended_unix_ms: null`, which says so. On a clean exit bevy drops the app,
//! and with it [`RunRecord`]; a panic unwinding out of the app drops it too, and is recorded
//! as `"exit": "panicked"`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::app::AppExit;
use bevy::diagnostic::FrameCount;
use bevy::prelude::*;
use serde_json::{Value, json};

use crate::McpHarnessConfig;
use crate::logs::LogBuffer;

mod calls;
pub(crate) use calls::{CallJournal, JournalEntry};
pub(crate) mod kind;
#[cfg(feature = "agent")]
pub(crate) use kind::AgentUsage;
#[cfg(feature = "overlay")]
pub(crate) mod list;
#[cfg(feature = "overlay")]
pub(crate) mod pack;
pub(crate) mod summary;

/// Where this run's files go. Inserted at install; everything that writes a file reads it.
#[derive(Resource, Clone, Debug)]
pub(crate) struct RunPaths {
    /// The run folder.
    pub(crate) dir: PathBuf,
    /// Captures: [`McpHarnessConfig::screenshots_dir`], else `<dir>/captures`.
    pub(crate) captures: PathBuf,
}

impl RunPaths {
    /// The folder holding the run folders: this one's parent.
    pub(crate) fn runs(&self) -> Option<&Path> {
        self.dir.parent()
    }

    /// The recording's directory (recorded unless `--no-record`).
    #[cfg_attr(not(feature = "record"), allow(dead_code))]
    pub(crate) fn recording(&self) -> PathBuf {
        self.dir.join("recording")
    }

    /// The log file.
    pub(crate) fn log(&self) -> PathBuf {
        self.dir.join("log.txt")
    }
}

/// A run folder's notes file.
pub(crate) const NOTES_FILE: &str = "notes.jsonl";

/// The longest run name.
pub(crate) const MAX_RUN_NAME: usize = 80;

/// A run folder's name (`<ms>-<port>`).
pub(crate) fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The run folder `name` beside this one: one plain path component, holding a `run.json`.
/// Caller input: never a path that leaves the runs folder.
/// Whether a run name from the network is one plain folder name: joined to the runs folder,
/// it names a folder in it, never the folder itself, its parent or a path elsewhere.
pub(crate) fn plain_folder_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}

pub(crate) fn run_dir_named(
    paths: &RunPaths,
    name: &str,
) -> Result<PathBuf, crate::dispatch::MethodError> {
    let plain = plain_folder_name(name);
    let dir = paths
        .runs()
        .filter(|_| plain)
        .map(|runs| runs.join(name))
        .filter(|dir| dir.join("run.json").is_file());
    dir.ok_or_else(|| {
        crate::brp::invalid_params(format!("run: no run folder {name:?} beside this one"))
    })
}

/// Where a capture is: the run folder whose `captures/` holds it (this run's capture
/// directory counts, wherever the host put it), its file name and its resolved path. `None`
/// for a file that doesn't exist or lies anywhere else.
pub(crate) struct CaptureAt {
    pub(crate) run: PathBuf,
    pub(crate) file: String,
    pub(crate) path: PathBuf,
}

pub(crate) fn locate_capture(paths: &RunPaths, capture: &str) -> Option<CaptureAt> {
    let path = std::fs::canonicalize(capture).ok()?;
    let file = path.file_name()?.to_str()?.to_owned();
    let parent = path.parent()?;
    if std::fs::canonicalize(&paths.captures).is_ok_and(|captures| captures == parent) {
        return Some(CaptureAt {
            run: paths.dir.clone(),
            file,
            path,
        });
    }
    let runs = std::fs::canonicalize(paths.runs()?).ok()?;
    let run = parent.parent()?;
    if parent.file_name()? != "captures" || run.parent()? != runs {
        return None;
    }
    // This run by its own path, so a note's folder compares equal to `RunPaths::dir`.
    let run = if std::fs::canonicalize(&paths.dir).is_ok_and(|dir| dir == run) {
        paths.dir.clone()
    } else {
        run.to_path_buf()
    };
    Some(CaptureAt { run, file, path })
}

/// `run.json`, kept to be written again when the app is dropped.
#[derive(Resource)]
pub(crate) struct RunRecord {
    path: PathBuf,
    record: Value,
    /// How the app said it ends (`AppExit`), once it did.
    exit: Option<String>,
    /// The game's frames ([`crate::GameFrame`]: with its clock running) and every update.
    frames: u32,
    updates: u32,
    /// The log, once its file is open: closed after the final `run.json`, so the log's last
    /// line is written before the process exits.
    log: Option<LogBuffer>,
    paths: RunPaths,
    /// Tool calls by caller (feature `record`, which announces them).
    tool_calls: Option<std::collections::BTreeMap<String, u64>>,
    /// Who drove the run (`kind.rs`), for `participants` and `kind`.
    participation: kind::Participation,
    display: &'static str,
    /// What clients reported of their own cost (ADR 0025).
    usage: kind::AgentUsage,
    sections: RunSections,
}

/// Top-level sections other parts of the harness add to the final `run.json` (the in-process
/// agent's `playtest`, ADR 0025), from any thread.
#[derive(Resource, Clone, Default)]
pub(crate) struct RunSections(std::sync::Arc<std::sync::Mutex<serde_json::Map<String, Value>>>);

impl RunSections {
    /// Sets the section `key` (replacing an earlier one).
    #[cfg_attr(not(feature = "agent"), allow(dead_code))]
    pub(crate) fn set(&self, key: &str, value: Value) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key.to_owned(), value);
    }
}

impl RunRecord {
    /// The record's `build` (`build_info.rs`): which build of the game this run is.
    pub(crate) fn build(&self) -> &Value {
        &self.record["build"]
    }

    /// Updates `display` once [`crate::BevyMcpHarnessPlugin::finish`] knows whether a renderer
    /// was installed (reconciling plugins added after the harness).
    pub(crate) fn set_display(&mut self, display: &'static str) {
        if self.display == display {
            return;
        }
        self.display = display;
        self.record["display"] = json!(display);
        if let Err(error) = write_json(&self.path, &self.record) {
            warn!("{}: {error}", self.path.display());
        }
    }
}

impl Drop for RunRecord {
    fn drop(&mut self) {
        let ended = unix_ms();
        let exit = if std::thread::panicking() {
            "panicked".to_owned()
        } else {
            self.exit
                .clone()
                .unwrap_or_else(|| "dropped without AppExit".to_owned())
        };
        self.record["ended_unix_ms"] = json!(ended);
        self.record["ended_utc"] = json!(iso_utc(ended));
        self.record["frames"] = json!(self.frames);
        self.record["updates"] = json!(self.updates);
        self.record["exit"] = json!(exit);
        let overlay_calls = self
            .tool_calls
            .as_ref()
            .and_then(|calls| calls.get("human").copied())
            .unwrap_or(0);
        let (participants, kind) =
            self.participation
                .describe(self.display, overlay_calls, &self.usage);
        self.record["participants"] = participants;
        self.record["kind"] = json!(kind);
        let mut summary = summary::summarize(&self.paths.dir, &self.paths.captures);
        summary.tool_calls = self.tool_calls.take();
        summary.log = self.log.as_ref().map(|log| {
            let (warnings, errors) = log.counts();
            summary::LogCounts {
                warnings,
                errors,
                last_error: log.last_error(),
            }
        });
        self.record["summary"] = serde_json::to_value(&summary).unwrap_or(Value::Null);
        if let Some(usage) = self.usage.total() {
            self.record["summary"]["usage"] = usage;
        }
        let sections = self
            .sections
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for (key, value) in sections {
            self.record[key] = value;
        }
        if let Err(error) = write_json(&self.path, &self.record) {
            eprintln!("bevy_mcp_harness: {}: {error}", self.path.display());
        }
        if let Some(log) = self.log.take() {
            log.close_file();
        }
    }
}

/// Creates this run's folder and its `run.json`, and adds the systems that keep the record
/// and open the log file. A folder that can't be created is logged, not fatal: the game still
/// runs, and whatever writes into the folder reports its own failure.
pub(crate) fn install(app: &mut App, config: &McpHarnessConfig, rendering: bool) -> RunPaths {
    let started = unix_ms();
    let dir = match create_run_dir(config, started) {
        Ok(dir) => dir,
        Err((dir, error)) => {
            warn!("run folder {}: {error}", dir.display());
            dir
        }
    };
    if let Some(captures) = &config.screenshots_dir
        && !captures.starts_with(&dir)
    {
        warn!(
            "screenshots_dir {} is outside the run folder {}: the overlay's Runs view, notes \
             about captures and run packs read <run>/captures, so they won't see this run's \
             captures (leave screenshots_dir unset: run folders are per game already)",
            captures.display(),
            dir.display()
        );
    }
    let paths = RunPaths {
        captures: config
            .screenshots_dir
            .clone()
            .unwrap_or_else(|| dir.join("captures")),
        dir,
    };
    let record = json!({
        "app_name": config.resolved_app_name(),
        "role": config.role,
        "ports": config.ports,
        "harness_version": crate::HARNESS_VERSION,
        // Which build this run is: the game's crate, version and commit (`build_info.rs`).
        "build": crate::build_info::GameBuild::record(config.game_build.as_ref()),
        "executable": std::env::current_exe().ok().map(|exe| exe.display().to_string()),
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().ok().map(|cwd| cwd.display().to_string()),
        "pid": std::process::id(),
        "mcp_port": config.mcp_listener.then_some(config.mcp_port),
        // How the game was shown; with who drove it, `kind` at the end: `agent, headless`,
        // `agent, windowed`, `person, windowed`, `agent + person, windowed`, `replay`, …
        "display": kind::display(config, rendering),
        "kind": null,
        "participants": null,
        "started_unix_ms": started,
        "started_utc": iso_utc(started),
        "ended_unix_ms": null,
        "ended_utc": null,
        "frames": null,
        "updates": null,
        "exit": null,
        "summary": null,
    });
    let path = paths.dir.join("run.json");
    if let Err(error) = write_json(&path, &record) {
        warn!("{}: {error}", path.display());
    }
    info!("this run's files: {}", paths.dir.display());
    let usage = kind::AgentUsage::default();
    let sections = RunSections::default();
    app.insert_resource(paths.clone())
        .insert_resource(CallJournal::new(paths.dir.clone()))
        .insert_resource(usage.clone())
        .insert_resource(sections.clone())
        .insert_resource(RunRecord {
            path,
            record,
            exit: None,
            frames: 0,
            updates: 0,
            log: None,
            paths: paths.clone(),
            tool_calls: cfg!(feature = "record").then(Default::default),
            participation: Default::default(),
            display: kind::display(config, rendering),
            usage,
            sections,
        })
        // PreStartup, not here: the host may add `LogPlugin` (and so the log buffer) after
        // this plugin. What was logged before is held and written first.
        .add_systems(PreStartup, open_log_file)
        .add_systems(
            crate::dispatch::HarnessDispatch,
            (track_run, kind::count_mcp_calls, kind::notice_person)
                .after(crate::dispatch::DispatchRun),
        );
    crate::dispatch::register(app, "game/run_name", run_name_method);
    crate::dispatch::register(app, "game/capture_name", capture_name_method);
    #[cfg(feature = "record")]
    app.add_systems(
        crate::dispatch::HarnessDispatch,
        count_tool_calls.after(crate::dispatch::DispatchRun),
    );
    paths
}

/// A name a person gave a run or a capture: trimmed, `None` when empty (the name removed);
/// at most [`MAX_RUN_NAME`] characters on one line.
fn person_name(name: Option<String>) -> Result<Option<String>, crate::dispatch::MethodError> {
    let name = name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    if let Some(name) = &name {
        if name.chars().count() > MAX_RUN_NAME {
            return Err(crate::brp::invalid_params(format!(
                "name: at most {MAX_RUN_NAME} characters"
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(crate::brp::invalid_params(
                "name: no control characters (one line)",
            ));
        }
    }
    Ok(name)
}

#[derive(serde::Deserialize)]
struct CaptureNameParams {
    capture: String,
    name: Option<String>,
}

/// `game/capture_name` — names a capture, for a person sorting a run's captures: `name` (as
/// `game/run_name`'s; empty or `null` removes it) in the sidecar of `capture`, a capture in
/// a run folder (this run's captures directory, or `<runs>/<run>/captures/`). The file
/// keeps its name — notes point at it. The sidecar is written once, at the capture's first
/// poll, and never again, so the name stays. Answers `{run, capture, name}`.
pub(crate) fn capture_name_method(
    params: In<Option<Value>>,
    world: &mut World,
) -> crate::dispatch::MethodResult {
    let CaptureNameParams { capture, name } = crate::brp::parse_params(params.0)?;
    let name = person_name(name)?;
    if capture.len() > 1024 {
        return Err(crate::brp::invalid_params("capture: at most 1024 bytes"));
    }
    let paths = world.resource::<RunPaths>().clone();
    let found = locate_capture(&paths, &capture).ok_or_else(|| {
        crate::brp::invalid_params(format!(
            "capture: {capture:?} isn't a capture in a run folder's captures/"
        ))
    })?;
    let sidecar = found.path.with_extension("json");
    let mut record: Value = std::fs::read(&sidecar)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(Value::is_object)
        .ok_or_else(|| {
            crate::brp::invalid_params(format!(
                "capture: {} has no sidecar to keep a name in (polled once, it gets one)",
                found.file
            ))
        })?;
    match &name {
        Some(name) => record["name"] = json!(name),
        None => {
            if let Some(object) = record.as_object_mut() {
                object.remove("name");
            }
        }
    }
    write_json(&sidecar, &record).map_err(|error| {
        crate::dispatch::MethodError::internal(format!("{}: {error}", sidecar.display()))
    })?;
    Ok(json!({"run": folder_name(&found.run), "capture": found.file, "name": name}))
}

#[derive(serde::Deserialize)]
struct RunNameParams {
    run: Option<String>,
    name: Option<String>,
}

/// `game/run_name` — names a run, for a person sorting their runs: `name` (at most 80
/// characters, no control characters; empty or `null` removes it) in the `run.json` of
/// `run` (a run folder beside this one; default this run). This run's name is also kept in
/// [`RunRecord`], so its final `run.json` keeps it. A game still running in another process
/// writes its own `run.json` when it exits, without the name. Answers `{run, name}`.
pub(crate) fn run_name_method(
    params: In<Option<Value>>,
    world: &mut World,
) -> crate::dispatch::MethodResult {
    let RunNameParams { run, name } = crate::brp::parse_params(params.0)?;
    let name = person_name(name)?;
    let paths = world.resource::<RunPaths>().clone();
    let dir = match run {
        Some(run) => run_dir_named(&paths, &run)?,
        None => paths.dir.clone(),
    };
    let value = name.clone().map_or(Value::Null, Value::String);
    let written = if dir == paths.dir {
        let mut record = world.resource_mut::<RunRecord>();
        record.record["name"] = value;
        write_json(&record.path, &record.record)
    } else {
        let path = dir.join("run.json");
        std::fs::read(&path)
            .and_then(|bytes| {
                serde_json::from_slice::<Value>(&bytes).map_err(std::io::Error::other)
            })
            .and_then(|mut record| {
                if !record.is_object() {
                    return Err(std::io::Error::other("not a JSON object"));
                }
                record["name"] = value;
                write_json(&path, &record)
            })
    };
    written.map_err(|error| {
        crate::dispatch::MethodError::internal(format!(
            "{}: {error}",
            dir.join("run.json").display()
        ))
    })?;
    Ok(json!({"run": folder_name(&dir), "name": name}))
}

/// Counts the frame's tool calls by caller — those the recording lists, not polls.
#[cfg(feature = "record")]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn count_tool_calls(
    mut requests: MessageReader<crate::dispatch::DispatchedRequest>,
    mut record: ResMut<RunRecord>,
) {
    let Some(counts) = record.tool_calls.as_mut() else {
        return;
    };
    for request in requests.read() {
        if let Some(by) = &request.by
            && !crate::record::recorder::is_read_only(&request.method, request.params.as_ref())
        {
            *counts.entry(by.to_owned()).or_default() += 1;
        }
    }
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn open_log_file(
    buffer: Option<Res<LogBuffer>>,
    paths: Res<RunPaths>,
    mut record: ResMut<RunRecord>,
) {
    let Some(buffer) = buffer else {
        return;
    };
    match buffer.open_file(&paths.log()) {
        Ok(()) => record.log = Some(buffer.clone()),
        Err(error) => warn!("{}: {error}", paths.log().display()),
    }
}

/// Keeps the frame count, and how the app said it ends. Read after `Last` and the tool calls
/// (`HarnessDispatch`): bevy's `exit_on_all_closed` writes `AppExit` in `Last`, unordered
/// against a reader there, so a closed window once left a run "dropped without AppExit";
/// `App` checks for `AppExit` after every schedule of the frame has run.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn track_run(
    (frame, updates): (Option<Res<crate::GameFrame>>, Option<Res<FrameCount>>),
    mut exits: MessageReader<AppExit>,
    mut record: ResMut<RunRecord>,
) {
    if let Some(frame) = frame {
        record.frames = frame.0;
    }
    if let Some(updates) = updates {
        record.updates = updates.0;
    }
    if let Some(exit) = exits.read().last() {
        record.exit = Some(match exit {
            AppExit::Success => "success".to_owned(),
            AppExit::Error(code) => format!("error {code}"),
        });
    }
}

/// [`McpHarnessConfig::run_dir`] (created if missing), or a new folder under
/// `<cwd>/mcp_harness/runs/`: `<ms>-<port>`, with `-2`, `-3`… when that exists (two games
/// started in the same millisecond). `create_dir` fails on an existing folder, so two
/// processes never share one.
fn create_run_dir(
    config: &McpHarnessConfig,
    started: u64,
) -> Result<PathBuf, (PathBuf, std::io::Error)> {
    if let Some(dir) = &config.run_dir {
        return std::fs::create_dir_all(dir)
            .map(|()| dir.clone())
            .map_err(|error| (dir.clone(), error));
    }
    let runs = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("mcp_harness/runs");
    create_run_dir_in(&runs, config, started)
}

/// [`create_run_dir`]'s new folder, under `runs`.
fn create_run_dir_in(
    runs: &Path,
    config: &McpHarnessConfig,
    started: u64,
) -> Result<PathBuf, (PathBuf, std::io::Error)> {
    let stem = if config.mcp_listener {
        format!("{started}-{}", config.mcp_port)
    } else {
        started.to_string()
    };
    std::fs::create_dir_all(runs).map_err(|error| (runs.join(&stem), error))?;
    let mut name = stem.clone();
    for n in 2.. {
        match std::fs::create_dir(runs.join(&name)) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => {
                name = format!("{stem}-{n}");
            }
            Err(error) => return Err((runs.join(&name), error)),
        }
    }
    link_latest(runs, &name);
    Ok(runs.join(name))
}

/// Points `runs/latest` at the new run: a symlink made beside it and renamed over it, so a
/// reader never finds it missing. Unix only; a failure is not worth a warning.
fn link_latest(runs: &Path, name: &str) {
    #[cfg(unix)]
    {
        let temp = runs.join(format!(".latest-{}", std::process::id()));
        let _ = std::fs::remove_file(&temp);
        if std::os::unix::fs::symlink(name, &temp).is_ok()
            && std::fs::rename(&temp, runs.join("latest")).is_err()
        {
            let _ = std::fs::remove_file(&temp);
        }
    }
    #[cfg(not(unix))]
    let _ = (runs, name);
}

/// Writes `value` pretty-printed through a `.tmp` and a rename, so a reader never sees half
/// of it.
fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&temp, path)
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// `2026-12-19T14:05:03.123Z`.
pub(crate) fn iso_utc(unix_ms: u64) -> String {
    let [year, month, day, hour, minute, second] = crate::annotate::utc_parts(unix_ms / 1000);
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        unix_ms % 1000
    )
}

#[cfg(test)]
mod tests {
    use bevy::log::tracing;
    use bevy::log::tracing_subscriber::{self, layer::SubscriberExt};
    use serde_json::json;

    use super::*;
    use crate::brp::tests::{no_render_app_with, test_run_dir};

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// A game that ends without `AppExit` — bevy quitting on a GPU out-of-memory — names the
    /// last error it logged in its summary, so the run says why it ended.
    #[test]
    fn a_dropped_run_names_its_last_error() {
        let dir = test_run_dir();
        let mut app = no_render_app_with(|config| config.run_dir = Some(dir.clone()));
        let layer = crate::log_capture_layer(&mut app).unwrap();
        let subscriber = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            error!("Caught rendering error: Validation Error");
            error!("Quitting the application due to OutOfMemory RenderError");
            app.update();
            drop(app);
        });
        let record = read_json(&dir.join("run.json"));
        assert_eq!(record["exit"], json!("dropped without AppExit"));
        let last = record["summary"]["log"]["last_error"]
            .as_str()
            .unwrap_or_default();
        assert!(
            last.ends_with("Quitting the application due to OutOfMemory RenderError"),
            "{record}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One run, one folder: `run.json` from the start, the whole log (lines from before the
    /// file opened, the harness's network targets the `logs` tool skips, a message longer
    /// than the tool keeps), the notes, the captures directory, and at exit the end.
    #[test]
    fn a_run_keeps_its_record_log_and_notes_in_its_folder() {
        let dir = test_run_dir();
        let mut app = no_render_app_with(|config| {
            config.run_dir = Some(dir.clone());
            config.role = Some("server".to_owned());
        });
        let layer = crate::log_capture_layer(&mut app).unwrap();
        let subscriber = tracing_subscriber::registry().with(layer);
        let long = "x".repeat(3000);
        tracing::subscriber::with_default(subscriber, || {
            info!("before the file opened");
            let record = read_json(&dir.join("run.json"));
            assert_eq!(record["pid"], json!(std::process::id()));
            assert_eq!(record["mcp_port"], json!(null), "no listener");
            assert_eq!(record["role"], json!("server"));
            assert_eq!(record["ended_unix_ms"], json!(null));
            assert!(record["started_utc"].as_str().unwrap().ends_with('Z'));
            // Which build: `cargo test` gives the process the crate's env, as `cargo run`
            // gives a game's; the commit is read from the checkout, when there is one.
            let build = &record["build"];
            assert_eq!(build["crate"], "bevy_mcp_harness", "{build}");
            assert_eq!(build["version"], env!("CARGO_PKG_VERSION"));
            assert_eq!(build["harness_version"], crate::HARNESS_VERSION);
            if std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".git")
                .exists()
            {
                let commit = build["commit"].as_str().expect("the checkout's commit");
                assert_eq!(commit.len(), 40, "{commit}");
                assert_eq!(build["commit_from"], "checkout");
                assert_eq!(build["harness_commit"], commit, "the same checkout");
            }

            for _ in 0..3 {
                app.update();
            }
            info!(target: "rmcp::service", "a tool call");
            warn!("{long}");
            #[cfg(feature = "record")]
            {
                let note = crate::dispatch::run(
                    app.world_mut(),
                    "game/note",
                    Some(json!({"text": "the crate floats"})),
                )
                .unwrap();
                assert_eq!(
                    note["file"],
                    json!(dir.join("notes.jsonl").display().to_string())
                );
                // A person's call and a poll: only the call is counted.
                for (method, params) in [
                    ("game/time", json!({"action": "pause"})),
                    ("game/notes", json!({})),
                ] {
                    crate::dispatch::run_as(app.world_mut(), method, Some(params), Some("human"))
                        .unwrap();
                }
            }
            let info = crate::dispatch::run(app.world_mut(), "game/client_info", None).unwrap();
            assert_eq!(info["run_dir"], json!(dir.display().to_string()));
            assert_eq!(info["role"], json!("server"), "what kind of game answers");
            assert_eq!(
                info["screenshots_dir"],
                json!(dir.join("captures").display().to_string())
            );
            app.world_mut().write_message(AppExit::Success);
            app.update();
            drop(app);
        });

        let record = read_json(&dir.join("run.json"));
        assert_eq!(record["exit"], json!("success"));
        let summary = &record["summary"];
        assert_eq!(summary["log"]["warnings"], json!(1), "{summary}");
        assert_eq!(summary["captures"], json!(0));
        #[cfg(feature = "record")]
        {
            assert_eq!(summary["notes"], json!(1), "{summary}");
            assert_eq!(summary["note_lines"][0]["line"], json!("the crate floats"));
            assert_eq!(summary["tool_calls"], json!({"human": 1}), "{summary}");
        }
        assert!(record["frames"].as_u64().unwrap() >= 3, "{record}");
        assert!(record["ended_unix_ms"].as_u64() >= record["started_unix_ms"].as_u64());
        let log = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert!(
            lines[0].ends_with("INFO frame=0 bevy_mcp_harness::run::tests: before the file opened"),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.ends_with("rmcp::service: a tool call"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains(" WARN frame=") && line.ends_with(&long)),
            "the log file keeps a message whole"
        );
        #[cfg(feature = "record")]
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without `run_dir`, each run gets a new folder under `mcp_harness/runs/`, named for the
    /// start and the port, never shared, and `latest` names the newest.
    #[test]
    fn default_run_folders_are_new_per_run() {
        let cwd =
            std::env::temp_dir().join(format!("bevy_mcp_harness_runs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cwd);
        std::fs::create_dir_all(&cwd).unwrap();
        // `create_run_dir` resolves against the working directory; tests share one process,
        // so this test names the folder through the same function with an explicit base.
        let config = McpHarnessConfig::default();
        let runs = cwd.join("mcp_harness/runs");
        let first = create_run_dir_in(&runs, &config, 1_000).unwrap();
        let second = create_run_dir_in(&runs, &config, 1_000).unwrap();
        assert_eq!(first, runs.join("1000-15710"));
        assert_eq!(
            second,
            runs.join("1000-15710-2"),
            "same millisecond, same port"
        );
        let quiet = McpHarnessConfig {
            mcp_listener: false,
            ..Default::default()
        };
        assert_eq!(
            create_run_dir_in(&runs, &quiet, 2_000).unwrap(),
            runs.join("2000")
        );
        #[cfg(unix)]
        assert_eq!(
            std::fs::read_link(runs.join("latest")).unwrap(),
            Path::new("2000")
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// A run that never wrote its summary (it crashed) is summarized from its files the same
    /// way: notes with their first lines, captures (a sidecar beside), annotated copies (an
    /// SVG beside), the recording.
    #[test]
    fn a_folder_is_summarized_from_its_files() {
        let dir = test_run_dir();
        let captures = dir.join("captures");
        std::fs::create_dir_all(captures.join("..").join("recording")).unwrap();
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(dir.join("recording/session.json"), "{}").unwrap();
        for name in [
            "1-a.png",
            "1-a.json",
            "2-b.png",
            "2-b.json",
            "2-b-route.png",
            "2-b-route.svg",
        ] {
            std::fs::write(captures.join(name), "").unwrap();
        }
        let long = "y".repeat(300);
        std::fs::write(
            dir.join("notes.jsonl"),
            format!(
                "{}\n{}\nnot json\n",
                json!({"frame": 7, "author": "human", "kind": "note", "text": "\n  the gate opens early\nmore"}),
                json!({"frame": 9, "author": "human", "kind": "press", "text": long}),
            ),
        )
        .unwrap();
        let summary = summary::summarize(&dir, &captures);
        assert_eq!(
            (summary.notes, summary.captures, summary.annotations),
            (2, 2, 1)
        );
        assert!(summary.recorded);
        assert_eq!(summary.note_lines[0].line, "the gate opens early");
        assert_eq!(summary.note_lines[0].frame, 7);
        assert_eq!(summary.note_lines[1].kind, "press");
        assert_eq!(summary.note_lines[1].line.chars().count(), 120);
        assert!(summary.note_lines[1].line.ends_with('…'));
        assert_eq!(summary.tool_calls, None, "counted only while running");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panic out of the app still finishes `run.json`, and says so.
    /// An exit written in `Last`, where bevy's `exit_on_all_closed` writes it when the last
    /// window closes, is the run's exit.
    #[test]
    fn an_exit_written_in_last_is_recorded() {
        let dir = test_run_dir();
        let mut app = no_render_app_with(|config| config.run_dir = Some(dir.clone()));
        app.add_systems(Last, |mut exits: MessageWriter<AppExit>| {
            exits.write(AppExit::from_code(3));
        });
        app.update();
        drop(app);
        assert_eq!(read_json(&dir.join("run.json"))["exit"], json!("error 3"));
    }

    #[test]
    fn a_panicking_run_is_recorded_as_panicked() {
        let dir = test_run_dir();
        let mut app = no_render_app_with(|config| config.run_dir = Some(dir.clone()));
        app.update();
        app.add_systems(Update, || panic!("the game broke"));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut app = app;
            app.update();
        }));
        assert!(result.is_err());
        let record = read_json(&dir.join("run.json"));
        assert_eq!(record["exit"], json!("panicked"));
        assert!(record["ended_unix_ms"].is_u64());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn iso_utc_has_milliseconds() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(1_797_350_859_675), "2026-12-15T16:07:39.675Z");
    }
}
