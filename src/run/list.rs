//! Every run folder beside this one, as the overlay's Runs view lists them: read from each
//! folder's `run.json`, the only record of a run (there is no index to go stale — a folder
//! deleted, moved in or unpacked is simply there or not). Measured: reading 1 000 `run.json`
//! files takes milliseconds, so the list is read whenever the view opens or refreshes — on a
//! task, with each folder's size ([`with_sizes`]).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::summary::{self, Summary};

/// One run folder.
#[derive(Clone, Debug)]
pub(crate) struct RunEntry {
    pub(crate) dir: PathBuf,
    /// The folder's `run.json`.
    pub(crate) record: Value,
    /// Its `summary`, or one read from the folder when it has none (still running, crashed).
    pub(crate) summary: Summary,
    /// This process's own run.
    pub(crate) current: bool,
    /// `<run>.tar.zst` exists beside it.
    pub(crate) packed: bool,
    /// The archive is older than the folder's `run.json` or notes: a name or a note was
    /// added after it was packed.
    pub(crate) pack_stale: bool,
    /// What the folder holds on disk, in bytes, when it was measured ([`with_sizes`]).
    pub(crate) bytes: Option<u64>,
}

impl RunEntry {
    pub(crate) fn started_ms(&self) -> u64 {
        self.record["started_unix_ms"].as_u64().unwrap_or(0)
    }

    pub(crate) fn ended_ms(&self) -> Option<u64> {
        self.record["ended_unix_ms"].as_u64()
    }

    /// How it ended, for a person: `running` (this run), `ended` / `exited with error 130` /
    /// `panicked`, or `no end` (it crashed, or another game is still running it).
    pub(crate) fn end(&self) -> (String, &'static str) {
        if self.current {
            return ("running (this run)".to_owned(), "live");
        }
        match (self.ended_ms(), self.record["exit"].as_str()) {
            (None, _) => ("no end: crashed, or still running".to_owned(), "bad"),
            (Some(_), Some("success")) => ("ended".to_owned(), "ok"),
            (Some(_), Some("panicked")) => ("panicked".to_owned(), "bad"),
            (Some(_), Some(exit)) if exit.starts_with("error ") => {
                // Bevy's Ctrl+C handler exits with 130: a person stopping the game.
                let code = &exit["error ".len()..];
                if code == "130" {
                    ("stopped (Ctrl+C)".to_owned(), "ok")
                } else {
                    (format!("exited with error {code}"), "bad")
                }
            }
            (Some(_), other) => (other.unwrap_or("ended").to_owned(), "ok"),
        }
    }

    /// The name a person gave it (`game/run_name`).
    pub(crate) fn name(&self) -> Option<&str> {
        self.record["name"].as_str().filter(|name| !name.is_empty())
    }

    /// The recording's directory, when the run has one.
    pub(crate) fn recording(&self) -> Option<PathBuf> {
        self.summary.recorded.then(|| self.dir.join("recording"))
    }
}

/// The run folders in `runs` (folders with a `run.json`), newest first. `current` is this
/// process's run folder. The current run and runs without a summary are summarized from
/// their files.
pub(crate) fn list_runs(runs: &Path, current: &Path) -> Vec<RunEntry> {
    let mut entries: Vec<RunEntry> = std::fs::read_dir(runs)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| read_run(&entry.path(), current))
        .collect();
    entries.sort_by(|a, b| {
        b.started_ms()
            .cmp(&a.started_ms())
            .then_with(|| b.dir.cmp(&a.dir))
    });
    entries
}

/// One run folder, or `None` when it has no readable `run.json`.
pub(crate) fn read_run(dir: &Path, current: &Path) -> Option<RunEntry> {
    let record: Value = serde_json::from_slice(&std::fs::read(dir.join("run.json")).ok()?).ok()?;
    let current = dir == current;
    let summary = match serde_json::from_value::<Summary>(record["summary"].clone()) {
        // Notes can be added after the run ended (to its captures, from the Runs view).
        Ok(mut summary) if !current => {
            summary.notes = summary::count_notes(dir);
            summary
        }
        _ => summary::summarize(dir, &dir.join("captures")),
    };
    let modified = |path: PathBuf| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let archive = modified(super::pack::archive_path(dir));
    let changed = [dir.join("run.json"), dir.join(super::NOTES_FILE)]
        .into_iter()
        .filter_map(modified)
        .max();
    Some(RunEntry {
        dir: dir.to_owned(),
        packed: archive.is_some(),
        pack_stale: archive
            .zip(changed)
            .is_some_and(|(archive, changed)| changed > archive),
        record,
        summary,
        current,
        bytes: None,
    })
}

/// [`list_runs`], each with what its folder holds on disk ([`folder_bytes`]): for the Runs
/// view, which lists on a task — every game start adds a folder and nothing removes them,
/// so a person sees what they take (review_0003 C07).
pub(crate) fn with_sizes(runs: &Path, current: &Path) -> Vec<RunEntry> {
    let mut entries = list_runs(runs, current);
    for entry in &mut entries {
        entry.bytes = Some(folder_bytes(&entry.dir));
    }
    entries
}

/// The bytes of the files under `dir` (links not followed, at most [`MAX_WALKED`] entries).
pub(crate) fn folder_bytes(dir: &Path) -> u64 {
    let mut total = 0;
    let mut walked = 0;
    let mut stack = vec![dir.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            walked += 1;
            if walked > MAX_WALKED {
                return total;
            }
            match entry.metadata() {
                Ok(meta) if meta.is_dir() => stack.push(entry.path()),
                Ok(meta) if meta.is_file() => total += meta.len(),
                _ => {}
            }
        }
    }
    total
}

/// The most directory entries [`folder_bytes`] reads in one run folder.
const MAX_WALKED: usize = 100_000;

/// `812 KB`, `3.1 MB`, `2.4 GB`.
pub(crate) fn bytes_text(bytes: u64) -> String {
    let b = bytes as f64;
    if b < 1e6 {
        format!("{:.0} KB", (b / 1e3).max(if bytes > 0 { 1.0 } else { 0.0 }))
    } else if b < 1e9 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.1} GB", b / 1e9)
    }
}

/// `1 h 02 min`, `4 min 10 s`, `12 s`.
pub(crate) fn duration_text(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {:02} s", seconds / 60, seconds % 60),
        _ => format!("{} h {:02} min", seconds / 3600, seconds % 3600 / 60),
    }
}

/// `2026-12-19 10:30 UTC`.
pub(crate) fn started_text(ms: u64) -> String {
    let [year, month, day, hour, minute, _] = crate::annotate::utc_parts(ms / 1000);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn sizes_are_written_for_people_and_summed_from_the_files() {
        assert_eq!(bytes_text(0), "0 KB");
        assert_eq!(bytes_text(10), "1 KB");
        assert_eq!(bytes_text(812_000), "812 KB");
        assert_eq!(bytes_text(3_140_000), "3.1 MB");
        assert_eq!(bytes_text(2_400_000_000), "2.4 GB");
        let dir = std::env::temp_dir().join(format!("bmh-size-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("captures")).unwrap();
        std::fs::write(dir.join("run.json"), [0u8; 100]).unwrap();
        std::fs::write(dir.join("captures/a.png"), [0u8; 1000]).unwrap();
        assert_eq!(folder_bytes(&dir), 1100);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn run(runs: &Path, name: &str, record: Value) -> PathBuf {
        let dir = runs.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("run.json"), record.to_string()).unwrap();
        dir
    }

    /// Newest first; how each ended in words; a crashed run (no end) summarized from its
    /// files; this run marked and summarized live; packed when its archive is beside it;
    /// folders without a `run.json` skipped.
    #[test]
    fn runs_are_listed_newest_first_with_how_they_ended() {
        let runs = crate::brp::tests::test_run_dir();
        run(
            &runs,
            "1000-15710",
            json!({"started_unix_ms": 1000, "ended_unix_ms": 61_000, "exit": "error 130",
                   "summary": {"notes": 3, "note_lines": [], "captures": 2, "annotations": 0,
                               "recorded": true, "log": {"warnings": 1, "errors": 0}}}),
        );
        let crashed = run(
            &runs,
            "2000-15710",
            json!({"started_unix_ms": 2000, "ended_unix_ms": null}),
        );
        std::fs::write(
            crashed.join("notes.jsonl"),
            format!(
                "{}\n",
                json!({"frame": 1, "author": "human", "kind": "note", "text": "boom"})
            ),
        )
        .unwrap();
        let current = run(&runs, "3000-15710", json!({"started_unix_ms": 3000}));
        run(
            &runs,
            "500-15710",
            json!({"started_unix_ms": 500, "ended_unix_ms": 900, "exit": "panicked"}),
        );
        std::fs::create_dir_all(runs.join("not-a-run")).unwrap();
        std::fs::write(runs.join("1000-15710.tar.zst"), "").unwrap();

        let entries = list_runs(&runs, &current);
        // A note added after packing makes the archive out of date.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            runs.join("1000-15710/notes.jsonl"),
            format!(
                "{}\n",
                json!({"text": "later", "about": {"run": "1000-15710"}})
            ),
        )
        .unwrap();
        let later = read_run(&runs.join("1000-15710"), &current).unwrap();
        assert!(later.pack_stale);
        assert_eq!(later.summary.notes, 1);
        let names: Vec<_> = entries
            .iter()
            .map(|e| e.dir.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["3000-15710", "2000-15710", "1000-15710", "500-15710"]
        );
        assert_eq!(entries[0].end(), ("running (this run)".to_owned(), "live"));
        assert!(entries[0].current);
        assert_eq!(entries[1].end().1, "bad");
        assert_eq!(entries[1].summary.notes, 1, "summarized from its files");
        assert_eq!(entries[2].end(), ("stopped (Ctrl+C)".to_owned(), "ok"));
        assert!(entries[2].packed);
        assert_eq!(entries[2].summary.captures, 2, "its own summary");
        assert_eq!(
            entries[2].summary.notes, 0,
            "notes are counted in the folder: notes can be added after the run ended"
        );
        assert!(
            !entries[2].pack_stale,
            "nothing changed since it was packed"
        );
        assert_eq!(
            entries[2].recording(),
            Some(runs.join("1000-15710/recording"))
        );
        assert_eq!(entries[3].end(), ("panicked".to_owned(), "bad"));
        assert!(!entries[3].packed);
        let _ = std::fs::remove_dir_all(&runs);
    }

    #[test]
    fn durations_and_starts_read_well() {
        assert_eq!(duration_text(12_400), "12 s");
        assert_eq!(duration_text(250_000), "4 min 10 s");
        assert_eq!(duration_text(3_720_000), "1 h 02 min");
        assert_eq!(started_text(1_797_350_859_675), "2026-12-15 16:07 UTC");
    }
}
