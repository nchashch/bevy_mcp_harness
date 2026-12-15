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

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use bevy::log::BoxedLayer;
use bevy::log::tracing::{self, Level};
use bevy::log::tracing_subscriber::{self, Layer};
use bevy::prelude::*;

/// How many log entries the buffer keeps; older ones are dropped first.
pub const LOG_CAPACITY: usize = 2000;
/// The longest message kept, in characters (longer ones are cut, with a marker).
const MAX_MESSAGE_CHARS: usize = 2000;

/// Log targets not captured: the harness's own network stack (the MCP server, its HTTP
/// client and server). Every tool call logged a few `rmcp` lines, so an agent reading the
/// game's log at `info` read mostly about its own requests.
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
    /// The `FrameCount` when it was logged.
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
pub(crate) fn update_log_frame(
    buffer: Option<Res<LogBuffer>>,
    frame: Option<Res<bevy::diagnostic::FrameCount>>,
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
        let target = event.metadata().target();
        if IGNORED_TARGETS.iter().any(|ignored| {
            target
                .strip_prefix(ignored)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        }) {
            return;
        }
        let mut message = MessageVisitor::default();
        event.record(&mut message);
        let mut text = message.message;
        if !message.fields.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&message.fields.join(" "));
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            text = text.chars().take(MAX_MESSAGE_CHARS).collect::<String>() + " …[cut]";
        }
        let metadata = event.metadata();
        let frame = self.0.frame.load(Ordering::Relaxed);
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
