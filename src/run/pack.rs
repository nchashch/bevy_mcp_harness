//! Packing a finished run folder into one `<run>.tar.zst` beside it, for keeping or sending —
//! the overlay's Pack button (`scripts/pack-run.sh` makes the same archive with the `tar` and
//! `zstd` tools).
//!
//! A run writes everything uncompressed while the game plays; packing compresses it once.
//! zstd level 19 (measured, `src/record/format.rs`: a 10-hour recording, 278 MB, packs to
//! 28 MB) with at most two workers: one worker is ~120 MB of compressor memory, and a level-19
//! job is large enough that more workers only help archives past ~100 MB. It runs on a thread
//! of its own, never in a frame; the archive is written to `<run>.tar.zst.tmp` and renamed, so
//! an archive that exists is whole.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The archive a run folder packs into: `<run>.tar.zst` beside it.
pub(crate) fn archive_path(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_owned();
    name.push(".tar.zst");
    dir.with_file_name(name)
}

/// A pack in progress.
pub(crate) struct PackJob {
    pub(crate) dir: PathBuf,
    /// Bytes of the folder's files, and how many have gone into the archive.
    total: u64,
    done: Arc<AtomicU64>,
    result: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

impl PackJob {
    /// Starts packing `dir` on a thread of its own.
    pub(crate) fn start(dir: PathBuf) -> Self {
        let total = folder_size(&dir);
        let done = Arc::new(AtomicU64::new(0));
        let result = Arc::new(Mutex::new(None));
        let job = PackJob {
            dir: dir.clone(),
            total,
            done: done.clone(),
            result: result.clone(),
        };
        let spawned = std::thread::Builder::new().name("run-pack".into()).spawn({
            let result = result.clone();
            move || {
                let out = pack(&dir, &done).map_err(|error| error.to_string());
                *result.lock().unwrap_or_else(|p| p.into_inner()) = Some(out);
            }
        });
        if let Err(error) = spawned {
            *result.lock().unwrap_or_else(|p| p.into_inner()) = Some(Err(error.to_string()));
        }
        job
    }

    /// 0–1, by bytes read from the folder.
    pub(crate) fn progress(&self) -> f32 {
        if self.total == 0 {
            return 1.0;
        }
        (self.done.load(Ordering::Relaxed) as f64 / self.total as f64).min(1.0) as f32
    }

    /// The archive, or why there is none, once the job ended.
    pub(crate) fn result(&self) -> Option<Result<PathBuf, String>> {
        self.result
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

/// Packs `dir` into [`archive_path`]: a tar whose one top-level entry is the folder (as
/// `tar -C <parent> -cf - <run>` makes it), through zstd 19 with a checksum.
pub(crate) fn pack(dir: &Path, done: &AtomicU64) -> std::io::Result<PathBuf> {
    let out = archive_path(dir);
    let mut temp_name = out.file_name().unwrap_or_default().to_owned();
    temp_name.push(".tmp");
    let temp = out.with_file_name(temp_name);
    let name = dir
        .file_name()
        .ok_or_else(|| std::io::Error::other("a run folder has a name"))?;
    let written = (|| {
        let file = std::io::BufWriter::new(std::fs::File::create(&temp)?);
        let mut encoder = zstd::stream::write::Encoder::new(file, 19)?;
        encoder.include_checksum(true)?;
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .saturating_sub(1)
            .clamp(1, 2) as u32;
        encoder.multithread(workers)?;
        let mut builder = tar::Builder::new(Counting {
            inner: &mut encoder,
            done,
        });
        builder.follow_symlinks(false);
        builder.append_dir_all(name, dir)?;
        builder.into_inner()?;
        encoder
            .finish()?
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    std::fs::rename(&temp, &out)?;
    Ok(out)
}

/// Counts the bytes going into the tar, for [`PackJob::progress`] (headers too, so it can
/// pass the files' total by a little: the progress is clamped).
struct Counting<'a, W> {
    inner: W,
    done: &'a AtomicU64,
}

impl<W: Write> Write for Counting<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// The bytes of every file under `dir`.
pub(crate) fn folder_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The archive unpacks to the folder: one top-level entry named like it, every file's bytes.
    #[test]
    fn a_packed_run_unpacks_to_the_same_files() {
        let dir = crate::brp::tests::test_run_dir().join("1797-15710");
        std::fs::create_dir_all(dir.join("captures")).unwrap();
        std::fs::write(dir.join("run.json"), r#"{"pid": 1}"#).unwrap();
        let frames = "{\"frame\":1,\"dt_ns\":16666667}\n".repeat(20_000);
        std::fs::write(dir.join("captures/1-a.png"), [7u8; 5000]).unwrap();
        std::fs::create_dir_all(dir.join("recording")).unwrap();
        std::fs::write(dir.join("recording/frames.jsonl"), &frames).unwrap();

        let job = PackJob::start(dir.clone());
        let out = loop {
            if let Some(result) = job.result() {
                break result.unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(out, dir.with_file_name("1797-15710.tar.zst"));
        assert_eq!(job.progress(), 1.0);
        assert!(!dir.with_file_name("1797-15710.tar.zst.tmp").exists());
        let packed = std::fs::metadata(&out).unwrap().len();
        assert!(
            packed * 20 < folder_size(&dir),
            "compressed: {packed} bytes"
        );

        let decoder = zstd::stream::read::Decoder::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut archive = tar::Archive::new(decoder);
        let mut files = std::collections::BTreeMap::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            if entry.header().entry_type().is_file() {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                files.insert(path.display().to_string(), bytes);
            }
        }
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            [
                "1797-15710/captures/1-a.png",
                "1797-15710/recording/frames.jsonl",
                "1797-15710/run.json"
            ]
        );
        assert_eq!(
            files["1797-15710/recording/frames.jsonl"],
            frames.as_bytes()
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
