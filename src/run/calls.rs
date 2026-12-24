//! Every MCP tool call's answer, from any client: the run folder's `calls.jsonl` (ADR 0025).
//!
//! One line per call: `seq` (also in the recording's `Entry::Call`, which joins the two), the
//! time, the session, client and identity, the tool, its arguments (whole), `ok`, the
//! duration and the result. Text blocks up to [`INLINE_TEXT`] bytes stay in the line; longer
//! ones, and every image or audio block, are written to `calls/<seq>-<i>.<ext>` and named
//! there. Written by the MCP server's threads as each call ends, under one lock, so lines
//! never interleave.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{Value, json};

/// The longest text block kept inside a line; a longer one goes to a file.
pub(crate) const INLINE_TEXT: usize = 64 * 1024;

/// `calls.jsonl` and its `calls/` folder. Cloned into every MCP session; `seq` is shared.
#[derive(bevy::prelude::Resource, Clone)]
pub(crate) struct CallJournal(Arc<Journal>);

struct Journal {
    dir: PathBuf,
    file: Mutex<Option<std::fs::File>>,
    seq: AtomicU64,
}

/// One call, as `call_tool` saw it.
pub(crate) struct JournalEntry<'a> {
    pub seq: u64,
    pub session: &'a str,
    pub client: &'a str,
    pub version: &'a str,
    pub identity: Option<&'a crate::mcp::Identity>,
    pub tool: &'a str,
    pub arguments: &'a Value,
    pub ok: bool,
    pub ms: u64,
}

impl CallJournal {
    /// The journal of the run folder `dir`; the file is created at the first call.
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self(Arc::new(Journal {
            dir,
            file: Mutex::new(None),
            seq: AtomicU64::new(1),
        }))
    }

    /// The next call's number (1, 2, …), shared by every session.
    pub(crate) fn next_seq(&self) -> u64 {
        self.0.seq.fetch_add(1, Ordering::Relaxed)
    }

    /// Appends the call and writes its large blocks out. A failure is logged once per
    /// call; the call itself has already been answered.
    pub(crate) fn record(&self, entry: &JournalEntry, result: Value) {
        let result = self.outsource(entry.seq, result);
        let line = json!({
            "seq": entry.seq,
            "unix_ms": crate::run::unix_ms(),
            "session": entry.session,
            "client": entry.client,
            "version": entry.version,
            "model": entry.identity.map(|identity| &identity.model),
            "harness": entry.identity.map(|identity| &identity.harness),
            "label": entry.identity.and_then(|identity| identity.label.as_ref()),
            "tool": entry.tool,
            "arguments": entry.arguments,
            "ok": entry.ok,
            "ms": entry.ms,
            "result": result,
        });
        let mut file = self
            .0
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if file.is_none() {
            match std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path())
            {
                Ok(opened) => *file = Some(opened),
                Err(error) => {
                    bevy::log::warn!("{}: {error}", self.path().display());
                    return;
                }
            }
        }
        if let Some(file) = file.as_mut()
            && let Err(error) = writeln!(file, "{line}")
        {
            bevy::log::warn!("{}: {error}", self.path().display());
        }
    }

    /// `calls.jsonl`.
    pub(crate) fn path(&self) -> PathBuf {
        self.0.dir.join("calls.jsonl")
    }

    /// The result with every image/audio block, and every text block past [`INLINE_TEXT`],
    /// written to `calls/<seq>-<i>.<ext>` and replaced by `{"type", "file", "bytes"}`.
    fn outsource(&self, seq: u64, mut result: Value) -> Value {
        let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) else {
            return result;
        };
        for (index, block) in content.iter_mut().enumerate() {
            let kind = block["type"].as_str().unwrap_or_default().to_owned();
            let (bytes, extension) = match kind.as_str() {
                "text" => match block["text"].as_str() {
                    Some(text) if text.len() > INLINE_TEXT => {
                        (text.as_bytes().to_vec(), "txt".to_owned())
                    }
                    _ => continue,
                },
                "image" | "audio" => {
                    let Some(data) = block["data"].as_str() else {
                        continue;
                    };
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
                        continue;
                    };
                    let mime = block["mimeType"].as_str().unwrap_or_default();
                    (bytes, extension_of(mime).to_owned())
                }
                _ => continue,
            };
            let name = format!("calls/{seq}-{index}.{extension}");
            let path = self.0.dir.join(&name);
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, &bytes));
            match written {
                Ok(()) => {
                    let mime = block.get("mimeType").cloned();
                    *block = json!({"type": kind, "file": name, "bytes": bytes.len()});
                    if let Some(mime) = mime {
                        block["mimeType"] = mime;
                    }
                }
                Err(error) => bevy::log::warn!("{}: {error}", path.display()),
            }
        }
        result
    }
}

/// A file extension for a block's MIME type.
fn extension_of(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/mpeg" => "mp3",
        _ => "bin",
    }
}
