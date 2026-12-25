//! Log capture for the `logs` tool: the game's own `tracing` events (warnings, errors, panics
//! announced in the log) kept in a bounded buffer an agent can read. Without it, what the game
//! printed reached only whoever watched the terminal — the agent saw a blank screenshot and
//! never the "pipeline failed to compile" warning that explained it.
//!
//! `tracing`'s global subscriber is installed once, by `LogPlugin`, before this plugin is
//! built, and can't take a layer afterwards. So the host passes [`log_capture_layer`] to it:
//!
//! ```no_run
//! # use bevy::prelude::*;
//! App::new().add_plugins(DefaultPlugins.set(bevy::log::LogPlugin {
//!     custom_layer: bevy_mcp_harness::log_capture_layer,
//!     ..default()
//! }));
//! ```
//!
//! The buffer sees what passes `LogPlugin`'s filter (by default `info` and up, `wgpu` at
//! `error`). Each entry carries the frame it was logged in.
//!
//! The same layer writes the whole log to the run folder's `log.txt` (`crate::run`): every
//! event that passes the filter, the harness's own network stack included, uncut, one line
//! each — `2026-12-19T14:05:03.123Z  INFO frame=42 target: message key=value`. The ring keeps
//! the last [`LOG_CAPACITY`] events for an agent; the file keeps the run. Events logged before
//! the harness opens the file (`PreStartup`: `LogPlugin` builds before the game's plugins) are
//! held, at most [`MAX_PENDING_LINES`], and written first. A writer thread does the writing, so
//! a slow disk never stalls whoever logged.

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use bevy::log::BoxedLayer;
use bevy::log::tracing::{self, Level};
use bevy::log::tracing_subscriber::{self, Layer};
use bevy::prelude::*;

/// How many log entries the buffer keeps; older ones are dropped first.
pub const LOG_CAPACITY: usize = 2000;
/// The longest message kept, in characters (longer ones are cut, with a marker).
const MAX_MESSAGE_CHARS: usize = 2000;

/// How much of the last error the run's summary keeps.
const MAX_LAST_ERROR_CHARS: usize = 300;
/// Log lines held for the file before it is open; later ones are counted, not kept (a layer
/// used without the harness would otherwise hold every line forever).
pub(crate) const MAX_PENDING_LINES: usize = 20_000;

/// Log targets not captured: the harness's own network stack (the MCP server, its HTTP
/// client and server). Every tool call logged a few `rmcp` lines, so an agent reading the
/// game's log at `info` read mostly about its own requests.
///
/// The log file keeps them: it isn't read through the harness, and it is the whole run.
const IGNORED_TARGETS: &[&str] = &[
    "rmcp",
    "hyper",
    "h2",
    "reqwest",
    "axum",
    "tower",
    "bevy_mcp_harness::mcp",
];

/// One captured log event.
#[derive(Clone)]
pub(crate) struct LogEntry {
    /// Increases by one per event, from 1: the cursor `game/logs` reads after.
    pub(crate) seq: u64,
    /// The game's frame ([`crate::GameFrame`]) when it was logged.
    pub(crate) frame: u32,
    pub(crate) level: Level,
    pub(crate) target: String,
    pub(crate) message: String,
}

#[derive(Default)]
pub(crate) struct LogRing {
    pub(crate) entries: VecDeque<LogEntry>,
    pub(crate) last_seq: u64,
}

/// The captured log: shared between the `tracing` layer (any thread) and `game/logs`.
#[derive(Resource, Clone, Default)]
pub struct LogBuffer {
    pub(crate) ring: Arc<Mutex<LogRing>>,
    frame: Arc<AtomicU32>,
    file: Arc<Mutex<FileSink>>,
    /// Warnings and errors logged this run (every target), for the run's summary.
    warnings: Arc<AtomicU64>,
    errors: Arc<AtomicU64>,
    /// The last error logged (target and message, cut), for the run's summary: a game that
    /// ends without `AppExit` — bevy quitting on a GPU out-of-memory, say — says why there.
    last_error: Arc<Mutex<Option<String>>>,
}

/// Where the layer sends a line for the log file.
enum FileSink {
    /// Not open yet: lines are held (and counted past [`MAX_PENDING_LINES`]).
    Pending {
        lines: Vec<String>,
        dropped: usize,
    },
    Open(LineWriter),
    /// Closed at the end of the run (or never to be opened).
    Closed,
}

impl Default for FileSink {
    fn default() -> Self {
        Self::Pending {
            lines: Vec::new(),
            dropped: 0,
        }
    }
}

/// The log file's writer thread. Dropped, it waits for the thread to write what it was sent.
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

impl LogBuffer {
    /// Opens the log file at `path` and writes the held lines to it first. Called once.
    pub(crate) fn open_file(&self, path: &Path) -> std::io::Result<()> {
        let file = std::fs::File::create(path)?;
        let (sender, receiver) = channel::<String>();
        let shown = path.display().to_string();
        let thread = std::thread::Builder::new()
            .name("run-log-writer".into())
            .spawn(move || {
                let mut out = std::io::BufWriter::new(file);
                // Never logs (it would write to itself): a failure goes to stderr, once.
                while let Ok(line) = receiver.recv() {
                    let written = writeln!(out, "{line}")
                        .and_then(|()| {
                            receiver
                                .try_iter()
                                .try_for_each(|line| writeln!(out, "{line}"))
                        })
                        .and_then(|()| out.flush());
                    if let Err(error) = written {
                        eprintln!("bevy_mcp_harness: writing {shown}: {error}; log file stopped");
                        return;
                    }
                }
            })?;
        let mut sink = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let FileSink::Pending { lines, dropped } = &mut *sink {
            for line in lines.drain(..) {
                let _ = sender.send(line);
            }
            if *dropped > 0 {
                let _ = sender.send(format!(
                    "[bevy_mcp_harness: {dropped} lines logged before this file opened were not kept]"
                ));
            }
        }
        *sink = FileSink::Open(LineWriter {
            sender: Some(sender),
            thread: Some(thread),
        });
        Ok(())
    }

    /// Warnings and errors logged so far.
    pub(crate) fn counts(&self) -> (u64, u64) {
        (
            self.warnings.load(Ordering::Relaxed),
            self.errors.load(Ordering::Relaxed),
        )
    }

    /// The last error logged, `target: message`.
    pub(crate) fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Closes the log file, after the writer wrote everything sent to it. Lines logged later
    /// are dropped.
    pub(crate) fn close_file(&self) {
        let previous = std::mem::replace(
            &mut *self
                .file
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            FileSink::Closed,
        );
        // Joins the writer outside the lock: a line logged meanwhile must not wait on it.
        drop(previous);
    }

    fn write_line(&self, line: String) {
        let mut sink = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &mut *sink {
            FileSink::Pending { lines, dropped } => {
                if lines.len() < MAX_PENDING_LINES {
                    lines.push(line);
                } else {
                    *dropped += 1;
                }
            }
            FileSink::Open(writer) => {
                if let Some(sender) = &writer.sender {
                    let _ = sender.send(line);
                }
            }
            FileSink::Closed => {}
        }
    }
}

/// Captures the game's log for the `logs` tool — pass it as `LogPlugin::custom_layer` (bevy
/// installs the global subscriber once, in `LogPlugin::build`, so a plugin added later can't
/// add a layer). To keep a layer of your own as well, return both:
/// `Some(Box::new(vec![log_capture_layer(app)?, my_layer]))`.
pub fn log_capture_layer(app: &mut App) -> Option<BoxedLayer> {
    let buffer = LogBuffer::default();
    app.insert_resource(buffer.clone());
    Some(Box::new(CaptureLayer(buffer)))
}

/// Keeps the buffer's frame number current (`First`, so a frame's logs carry its number).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn update_log_frame(
    buffer: Option<Res<LogBuffer>>,
    frame: Option<Res<crate::GameFrame>>,
) {
    if let (Some(buffer), Some(frame)) = (buffer, frame) {
        buffer.frame.store(frame.0, Ordering::Relaxed);
    }
}

struct CaptureLayer(LogBuffer);

impl<S: tracing::Subscriber> Layer<S> for CaptureLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _context: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let metadata = event.metadata();
        let target = metadata.target();
        let mut message = MessageVisitor::default();
        event.record(&mut message);
        let mut text = message.message;
        if !message.fields.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&message.fields.join(" "));
        }
        let frame = self.0.frame.load(Ordering::Relaxed);
        match *metadata.level() {
            Level::WARN => {
                self.0.warnings.fetch_add(1, Ordering::Relaxed);
            }
            Level::ERROR => {
                self.0.errors.fetch_add(1, Ordering::Relaxed);
                let line: String = format!("{target}: {text}")
                    .chars()
                    .take(MAX_LAST_ERROR_CHARS)
                    .collect();
                *self
                    .0
                    .last_error
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(line);
            }
            _ => {}
        }
        self.0.write_line(format!(
            "{} {:>5} frame={frame} {target}: {text}",
            crate::run::iso_utc(crate::run::unix_ms()),
            metadata.level()
        ));
        if IGNORED_TARGETS.iter().any(|ignored| {
            target
                .strip_prefix(ignored)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        }) {
            return;
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            text = text.chars().take(MAX_MESSAGE_CHARS).collect::<String>() + " …[cut]";
        }
        // A poisoned lock means a reader panicked mid-read; the ring itself is still sound.
        let mut ring = self
            .0
            .ring
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ring.last_seq += 1;
        let seq = ring.last_seq;
        if ring.entries.len() == LOG_CAPACITY {
            ring.entries.pop_front();
        }
        ring.entries.push_back(LogEntry {
            seq,
            frame,
            level: *metadata.level(),
            target: metadata.target().to_owned(),
            message: text,
        });
    }
}

/// Collects an event's `message` and its other fields (`key=value`).
#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: Vec<String>,
}

impl tracing::field::Visit for MessageVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_owned();
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }
}
