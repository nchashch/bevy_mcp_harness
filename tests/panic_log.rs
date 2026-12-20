//! The fuzz targets' panic log (`fuzz::PANIC_LOG_VAR`): AFL++ discards a target's stderr, so
//! without it a crash is a signal number and nothing else. The hook is process-wide, so the
//! panicking half runs in a child process (this test binary again, by name).
#![cfg(feature = "fuzzing")]

use bevy_mcp_harness::fuzz;

const CHILD: &str = "BEVY_MCP_HARNESS_PANIC_LOG_CHILD";

#[test]
fn a_targets_panic_on_another_thread_is_logged_with_a_backtrace() {
    if std::env::var_os(CHILD).is_some() {
        // The child: the first call of a target installs the hook; then a thread panics.
        fuzz::pure_target(&[]);
        let _ = std::thread::Builder::new()
            .name("probe-thread".into())
            .spawn(|| panic!("the probe panic"))
            .unwrap()
            .join();
        return;
    }
    let dir =
        std::env::temp_dir().join(format!("bevy_mcp_harness_panic_log_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("panics.log");
    let _ = std::fs::remove_file(&log);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_targets_panic_on_another_thread_is_logged_with_a_backtrace",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env(fuzz::PANIC_LOG_VAR, &log)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the child's own test passes: a thread's panic is joined"
    );
    let text = std::fs::read_to_string(&log).expect("the panic log was written");
    assert!(text.contains("thread probe-thread"), "{text}");
    assert!(text.contains("the probe panic"), "{text}");
    assert!(text.contains("tests/panic_log.rs"), "the location: {text}");
    assert!(text.lines().count() > 3, "a backtrace: {text}");
    let _ = std::fs::remove_dir_all(dir);
}
