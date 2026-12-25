//! What a run folder holds, read from its own files: written into `run.json` at exit
//! (`summary`), and read the same way for a run that never got there (it crashed), so the
//! overlay's Runs view shows the same thing for both.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most note lines a summary keeps (the rest are counted).
pub(crate) const MAX_NOTE_LINES: usize = 50;
/// The longest note line kept, in characters.
const MAX_NOTE_LINE_CHARS: usize = 120;

/// A run's summary. Everything but `tool_calls` and `log` is read from the folder;
/// those two are counted while the game runs, so a crashed run has none.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct Summary {
    pub(crate) notes: usize,
    /// The first line of each note, oldest first, at most [`MAX_NOTE_LINES`].
    pub(crate) note_lines: Vec<NoteLine>,
    /// Captures: PNGs with a sidecar.
    pub(crate) captures: usize,
    /// Annotated copies: PNGs with the SVG they were drawn from.
    pub(crate) annotations: usize,
    /// The run has a recording (`recording/session.json`).
    pub(crate) recorded: bool,
    /// Tool calls the recording would list (not polls), by caller: `mcp`, `human`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tool_calls: Option<BTreeMap<String, u64>>,
    /// Warnings and errors in the log (with `log_capture_layer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) log: Option<LogCounts>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct NoteLine {
    pub(crate) frame: u64,
    pub(crate) author: String,
    /// `note`, or `press` (a button on the agent's panel).
    pub(crate) kind: String,
    pub(crate) line: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct LogCounts {
    pub(crate) warnings: u64,
    pub(crate) errors: u64,
    /// The last error logged (`target: message`): why a run that ended without `AppExit`
    /// ended, when the game logged it (bevy quitting on a render error does).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
}

/// How many notes the folder's notes file holds (lines that parse).
#[cfg_attr(not(feature = "overlay"), allow(dead_code))]
pub(crate) fn count_notes(dir: &Path) -> usize {
    std::fs::File::open(dir.join(crate::run::NOTES_FILE)).map_or(0, |file| {
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter(|line| serde_json::from_str::<serde::de::IgnoredAny>(line).is_ok())
            .count()
    })
}

/// Reads the folder's notes, captures and recording. A file that can't be read counts as
/// empty: a summary is a description, never a reason to fail.
pub(crate) fn summarize(dir: &Path, captures: &Path) -> Summary {
    let mut summary = Summary::default();
    if let Ok(file) = std::fs::File::open(dir.join(crate::run::NOTES_FILE)) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(note) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            summary.notes += 1;
            if summary.note_lines.len() < MAX_NOTE_LINES {
                summary.note_lines.push(NoteLine {
                    frame: note["frame"].as_u64().unwrap_or(0),
                    author: note["author"].as_str().unwrap_or("").to_owned(),
                    kind: note["kind"].as_str().unwrap_or("note").to_owned(),
                    line: first_line(note["text"].as_str().unwrap_or("")),
                });
            }
        }
    }
    for path in capture_files(captures) {
        if path.with_extension("json").exists() {
            summary.captures += 1;
        } else if path.with_extension("svg").exists() {
            summary.annotations += 1;
        }
    }
    summary.recorded = dir.join("recording/session.json").exists();
    summary
}

/// The PNGs in a captures directory, sorted by name (oldest first: names start with the
/// millisecond).
pub(crate) fn capture_files(captures: &Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(captures)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "png"))
        .collect();
    files.sort();
    files
}

fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() > MAX_NOTE_LINE_CHARS {
        line.chars()
            .take(MAX_NOTE_LINE_CHARS - 1)
            .collect::<String>()
            + "…"
    } else {
        line.to_owned()
    }
}
