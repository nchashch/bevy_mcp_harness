//! Decides the version the harness reports (`game/client_info` `harness_version`, the
//! `{{harness}}` annotation anchor): the crate's version when this build *is* that release,
//! `<unreleased>` otherwise. `Cargo.toml` keeps the last released version while `main` moves
//! ahead of it, so the version field alone would label unreleased code as the release.
//!
//! - Built from a published package: cargo writes `.cargo_vcs_info.json` into every packaged
//!   crate, so its presence means crates.io (or a vendored copy of it) — the release, unless
//!   it says `"dirty": true` (`cargo package --allow-dirty` of uncommitted changes).
//! - Built from a checkout: the release only when `HEAD` carries the tag `v<version>` and the
//!   tracked files are unchanged.
//! - Anything else — `main` ahead of the tag, local changes, no git — is `<unreleased>`.
//!
//! A packaged build watches `.cargo_vcs_info.json` as well: `cargo package` verifies in the
//! checkout's `target/`, and the checkout's next build must not keep the package's answer.
//!
//! The script reruns when the answer can change, and only then: a rerun recompiles the crate
//! and relinks everything using it. It watches `HEAD`, the branch it points at, the tags and
//! `packed-refs`, and the index only while `HEAD` is tagged. Off a tag, the answer is
//! `<unreleased>` whatever the files are, and `git status`, `add` and `fetch` (which write the
//! index and refs) recompiled the crate every time (review_0002 B04).
use std::path::Path;
use std::process::Command;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    // The physics view, whichever precision chose avian3d's collider backend: one cfg for
    // the code both features share.
    println!("cargo::rustc-check-cfg=cfg(physics_view)");
    if std::env::var_os("CARGO_FEATURE_PHYSICS_DEBUG").is_some()
        || std::env::var_os("CARGO_FEATURE_PHYSICS_DEBUG_F64").is_some()
    {
        println!("cargo::rustc-cfg=physics_view");
    }
    let vcs_info = Path::new(&dir).join(".cargo_vcs_info.json");
    let (released, commit) = if let Ok(info) = std::fs::read_to_string(&vcs_info) {
        // `cargo package` verifies the package in the checkout's own `target/`, and its
        // build-script run can share the checkout's (same package, same features): an
        // answer from the packaged copy, watching only `build.rs`, then stayed fresh for the
        // checkout, which reported the release for unreleased code. Watching this file —
        // missing in a checkout, and a missing path counts as changed — reruns the script
        // there, and it takes the git branch.
        println!("cargo:rerun-if-changed={}", vcs_info.display());
        let compact: String = info.split_whitespace().collect();
        // `"sha1":"<commit>"`: the commit the package was made from.
        let sha1 = compact
            .split("\"sha1\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .map(str::to_owned);
        (!compact.contains("\"dirty\":true"), sha1)
    } else {
        released_checkout(&dir, &version)
    };
    // The commit (the run record's `harness_commit`): `HEAD` and its branch are watched, so
    // it stays current without rerunning on every index write.
    if let Some(commit) =
        commit.filter(|c| c.len() >= 7 && c.chars().all(|c| c.is_ascii_hexdigit()))
    {
        println!("cargo:rustc-env=BEVY_MCP_HARNESS_COMMIT={commit}");
    }
    let reported = if released {
        version.as_str()
    } else {
        "<unreleased>"
    };
    println!("cargo:rustc-env=BEVY_MCP_HARNESS_VERSION={reported}");
}

/// Whether the checkout at `dir` is the tagged, clean `v<version>`, and its `HEAD` commit;
/// prints the paths to watch (see the module docs).
fn released_checkout(dir: &str, version: &str) -> (bool, Option<String>) {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let watch = |path: &Path| {
        // A missing path would count as changed on every build.
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    };
    let (Some(git_dir), Some(common_dir)) = (
        git(&["rev-parse", "--absolute-git-dir"]),
        git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]),
    ) else {
        return (false, None);
    };
    let (git_dir, common_dir) = (Path::new(&git_dir), Path::new(&common_dir));
    watch(&git_dir.join("HEAD"));
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch(&common_dir.join(branch));
    }
    watch(&common_dir.join("refs/tags"));
    watch(&common_dir.join("packed-refs"));
    let head = git(&["rev-parse", "HEAD"]);
    let tagged = git(&["tag", "--points-at", "HEAD"])
        .is_some_and(|tags| tags.lines().any(|tag| tag.trim() == format!("v{version}")));
    if !tagged {
        return (false, head);
    }
    watch(&git_dir.join("index"));
    let clean = git(&["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|status| status.is_empty());
    (clean, head)
}
