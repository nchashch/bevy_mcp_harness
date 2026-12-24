//! Which build of the game a run is (`run.json`'s `build`, `game/client_info`'s
//! `game_build`): the game's crate name, version and git commit, so a run, its captures and
//! notes say exactly what they were taken from.
//!
//! The harness is a library: it can't read the game's `CARGO_PKG_*` when it is compiled. So:
//!
//! - [`McpHarnessConfig::game_build`](crate::McpHarnessConfig::game_build) set with
//!   [`game_build!`](crate::game_build) bakes them in when the game compiles (and a commit,
//!   when its build sets `GIT_COMMIT` or vergen's `VERGEN_GIT_SHA`);
//! - else `cargo run` (and `cargo test`) sets `CARGO_PKG_NAME`, `CARGO_PKG_VERSION` and
//!   `CARGO_MANIFEST_DIR` for the process it starts: read at start, with no change to the
//!   game.
//!
//! Without a commit from the build, it is read from the crate's checkout when the run starts
//! (`git rev-parse HEAD`, and whether tracked files differ: `dirty`), and says so
//! (`commit_from: "checkout"`): `cargo run` builds right before it runs, so that is the
//! build's, but a binary run long after its build may name a later commit.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// The game's build, which `run.json` (`build`) and `game/client_info` (`game_build`) report.
/// Make one with [`game_build!`](crate::game_build); without one the harness reads what
/// `cargo run` gives the process (`CARGO_PKG_NAME`, `CARGO_PKG_VERSION`,
/// `CARGO_MANIFEST_DIR`). Without a commit from the build, it is read from the crate's
/// checkout when the run starts (`commit_from: "checkout"`, with `dirty`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct GameBuild {
    /// The game crate's name (`CARGO_PKG_NAME`).
    pub crate_name: Option<String>,
    /// Its version (`CARGO_PKG_VERSION`).
    pub version: Option<String>,
    /// The commit it was built from, when the build knows it.
    pub commit: Option<String>,
    /// The crate's directory: where the commit is read at start when the build carries none.
    pub manifest_dir: Option<PathBuf>,
}

impl GameBuild {
    /// What [`game_build!`](crate::game_build) expands to; empty strings count as unknown.
    pub fn new(crate_name: &str, version: &str, commit: Option<&str>, manifest_dir: &str) -> Self {
        let some = |text: &str| (!text.trim().is_empty()).then(|| text.trim().to_owned());
        Self {
            crate_name: some(crate_name),
            version: some(version),
            commit: commit.and_then(some),
            manifest_dir: some(manifest_dir).map(PathBuf::from),
        }
    }

    /// From the environment `cargo run` gives the process; `None` when it isn't there.
    pub(crate) fn from_cargo_env() -> Option<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let crate_name = var("CARGO_PKG_NAME")?;
        Some(Self {
            crate_name: Some(crate_name),
            version: var("CARGO_PKG_VERSION"),
            commit: var("GIT_COMMIT"),
            manifest_dir: var("CARGO_MANIFEST_DIR").map(PathBuf::from),
        })
    }

    /// The record's `build`: the game's crate, version and commit (read from its checkout
    /// when the build carries none), and the harness's own version and commit.
    pub(crate) fn record(config: Option<&Self>) -> Value {
        let found = config.cloned().or_else(Self::from_cargo_env);
        let (commit, dirty, from) = match &found {
            Some(GameBuild {
                commit: Some(commit),
                ..
            }) => (Some(commit.clone()), None, Some("build")),
            Some(GameBuild {
                manifest_dir: Some(dir),
                ..
            }) => match checkout(dir) {
                Some((commit, dirty)) => (Some(commit), Some(dirty), Some("checkout")),
                None => (None, None, None),
            },
            _ => (None, None, None),
        };
        let found = found.unwrap_or_default();
        json!({
            "crate": found.crate_name,
            "version": found.version,
            "commit": commit,
            "dirty": dirty,
            "commit_from": from,
            "debug_assertions": cfg!(debug_assertions),
            "harness_version": crate::HARNESS_VERSION,
            "harness_commit": option_env!("BEVY_MCP_HARNESS_COMMIT"),
        })
    }
}

/// `dir`'s checkout: its `HEAD` commit, and whether tracked files differ from it. `None`
/// without git or outside a checkout.
fn checkout(dir: &Path) -> Option<(String, bool)> {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            // Reading only: no index refresh written behind the person's back.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let commit = git(&["rev-parse", "HEAD"]).filter(|commit| !commit.is_empty())?;
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|status| !status.is_empty());
    Some((commit, dirty))
}

/// The game's [`GameBuild`], read when the game compiles: its crate name, version and
/// directory, and a commit when its build sets `GIT_COMMIT` or `VERGEN_GIT_SHA`.
///
/// ```
/// let mut config = bevy_mcp_harness::McpHarnessConfig::default();
/// config.game_build = Some(bevy_mcp_harness::game_build!());
/// ```
#[macro_export]
macro_rules! game_build {
    () => {
        $crate::GameBuild::new(
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION"),
            option_env!("GIT_COMMIT").or(option_env!("VERGEN_GIT_SHA")),
            env!("CARGO_MANIFEST_DIR"),
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This crate's own build (cargo test sets its env): the name, version and the commit of
    /// its checkout — which a checkout without git leaves out, not wrong.
    #[test]
    fn the_record_names_the_crate_version_and_commit() {
        let record = GameBuild::record(Some(&crate::game_build!()));
        assert_eq!(record["crate"], "bevy_mcp_harness");
        assert_eq!(record["version"], env!("CARGO_PKG_VERSION"));
        if let Some((commit, _)) = checkout(Path::new(env!("CARGO_MANIFEST_DIR"))) {
            assert_eq!(record["commit"], commit.as_str());
            assert_eq!(record["commit_from"], "checkout");
            assert!(record["dirty"].is_boolean());
        }
        let built = GameBuild::new("game", "1.2.3", Some("abc123"), "/nowhere");
        let record = GameBuild::record(Some(&built));
        assert_eq!(record["commit"], "abc123");
        assert_eq!(record["commit_from"], "build");
        assert_eq!(record["dirty"], Value::Null);
        let unknown = GameBuild::new("game", "", Some(" "), "/nowhere/at/all");
        let record = GameBuild::record(Some(&unknown));
        assert_eq!(record["version"], Value::Null);
        assert_eq!(record["commit"], Value::Null, "no checkout there");
    }
}
