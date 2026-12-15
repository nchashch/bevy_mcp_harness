//! Decides the version the harness reports (`game/client_info` `harness_version`, the
//! `{{harness}}` annotation anchor): the crate's version when this build *is* that release,
//! `<unreleased>` otherwise. `Cargo.toml` keeps the last released version while `main` moves
//! ahead of it, so the version field alone would label unreleased code as the release.
//!
//! - Built from a published package: cargo writes `.cargo_vcs_info.json` into every packaged
//!   crate, so its presence means crates.io (or a vendored copy of it) — the release.
//! - Built from a checkout: the release only when `HEAD` carries the tag `v<version>` and the
//!   tracked files are unchanged.
//! - Anything else — `main` ahead of the tag, local changes, no git — is `<unreleased>`.
use std::path::Path;
use std::process::Command;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    let released = if Path::new(&dir).join(".cargo_vcs_info.json").exists() {
        true
    } else {
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        // Re-run when HEAD, the refs (tags included) or the index move.
        if let Some(git_dir) = git(&["rev-parse", "--absolute-git-dir"]) {
            let git_dir = Path::new(git_dir.trim());
            for watched in ["HEAD", "refs", "packed-refs", "index"] {
                let path = git_dir.join(watched);
                if path.exists() {
                    println!("cargo:rerun-if-changed={}", path.display());
                }
            }
        }
        let tagged = git(&["tag", "--points-at", "HEAD"])
            .is_some_and(|tags| tags.lines().any(|tag| tag.trim() == format!("v{version}")));
        let clean = git(&["status", "--porcelain", "--untracked-files=no"])
            .is_some_and(|status| status.trim().is_empty());
        tagged && clean
    };
    let reported = if released {
        version.as_str()
    } else {
        "<unreleased>"
    };
    println!("cargo:rustc-env=BEVY_MCP_HARNESS_VERSION={reported}");
}
