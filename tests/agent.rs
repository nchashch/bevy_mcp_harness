//! The in-process playtest agent end to end (ADR 0025): `menu_ui --playtest <file>` with a
//! scripted model, no listener, a run folder of the test's own. The game must play the
//! script over the in-memory pipe, end itself with the verdict's exit code, and leave the
//! report, transcript, usage and every call's answer in the run folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// `menu_ui` built with `agent` (the test binary's own features don't reach a cargo build).
fn menu_ui() -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args([
            "build",
            "--quiet",
            "--message-format=json",
            "--example",
            "menu_ui",
            "--features",
            "agent",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stderr(Stdio::inherit())
        .output()
        .expect("cargo runs");
    assert!(output.status.success(), "building menu_ui failed");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["target"]["name"] == json!("menu_ui"))
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .expect("cargo reported menu_ui's executable")
}

fn read_json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Runs the playtest; returns the exit code and the run folder.
fn play(definition: &Path) -> (Option<i32>, PathBuf) {
    let run_dir = std::env::temp_dir().join(format!(
        "bevy_mcp_harness-agent-{}-{}",
        std::process::id(),
        definition.file_stem().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&run_dir);
    let mut child = Command::new(menu_ui())
        .args(["--no-render", "--no-listener", "--run-dir"])
        .arg(&run_dir)
        .arg("--playtest")
        .arg(definition)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("menu_ui starts");
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return (status.code(), run_dir);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the playtest never ended the game");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_scripted_playtest_runs_in_process_and_accounts_for_itself() {
    let definition =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/playtests/menu_settings.toml");
    let (code, run_dir) = play(&definition);
    assert_eq!(code, Some(0), "pass is exit code 0 ({})", run_dir.display());

    // The report the script submitted, and the agent's own record.
    let report = read_json(&run_dir.join("agent/report.json"));
    assert_eq!(report["verdict"], json!("pass"), "{report}");
    let agent = read_json(&run_dir.join("agent/agent.json"));
    assert_eq!(agent["turns"], json!(5), "{agent}");
    assert_eq!(agent["tool_calls"], json!(5), "{agent}");
    assert_eq!(
        agent["tool_errors"],
        json!(0),
        "a scripted call failed: {agent}"
    );
    assert_eq!(agent["stop_reason"], json!("report submitted"));
    assert_eq!(agent["usage"]["input_tokens"], json!(9900), "{agent}");
    assert_eq!(agent["usage"]["output_tokens"], json!(165), "{agent}");
    assert_eq!(agent["usage_per_turn"][2]["input_tokens"], json!(2100));
    assert_eq!(agent["definition_fnv1a64"].as_str().map(str::len), Some(16));

    // The transcript: every turn's answer, the report's result last.
    let transcript = std::fs::read_to_string(run_dir.join("agent/transcript.jsonl")).unwrap();
    let lines: Vec<Value> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines[0]["new_messages"][0]["role"], json!("user"));
    // A turn's line holds what the conversation gained since the last answer: the tool
    // results the previous turn's calls got.
    assert_eq!(
        lines[1]["new_messages"][0]["role"],
        json!("tool"),
        "{}",
        lines[1]
    );
    assert_eq!(lines[1]["new_messages"][0]["name"], json!("ui_tree"));
    let both: Vec<&Value> = lines[4]["new_messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| &message["name"])
        .collect();
    assert_eq!(
        both,
        [&json!("game_state"), &json!("ui_tree")],
        "{}",
        lines[4]
    );
    assert!(
        lines.last().unwrap()["new_messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["text"] == json!("report received")),
        "{transcript}"
    );

    // run.json: the run's end, its kind, the agent's usage and the playtest.
    let record = read_json(&run_dir.join("run.json"));
    assert_eq!(record["exit"], json!("success"), "{record}");
    assert_eq!(record["kind"], json!("agent, headless"), "{record}");
    let agents = record["participants"]["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1, "{record}");
    assert_eq!(agents[0]["client"], json!("bevy_mcp_harness-agent"));
    assert_eq!(agents[0]["label"], json!("menu-settings"));
    assert_eq!(agents[0]["usage"]["turns"], json!(5), "{record}");
    assert_eq!(agents[0]["usage"]["source"], json!("runner"));
    assert_eq!(
        record["summary"]["usage"]["input_tokens"],
        json!(9900),
        "{record}"
    );
    assert_eq!(record["playtest"]["verdict"], json!("pass"), "{record}");
    assert_eq!(
        record["playtest"]["definition_fnv1a64"],
        agent["definition_fnv1a64"]
    );

    // calls.jsonl: every call (identify, the five, exit_game) with its answer.
    let calls: Vec<Value> = std::fs::read_to_string(run_dir.join("calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let tools: Vec<&str> = calls
        .iter()
        .map(|call| call["tool"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "identify",
            "ui_tree",
            "click_node",
            "click_node",
            "game_state",
            "ui_tree",
            "exit_game"
        ],
        "{calls:?}"
    );
    let seqs: Vec<u64> = calls
        .iter()
        .map(|call| call["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, [1, 2, 3, 4, 5, 6, 7]);
    let drag = &calls[3];
    assert_eq!(drag["arguments"]["drag_to"], json!([0.8, 0.5]));
    let answer: Value =
        serde_json::from_str(drag["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        answer["dragged_to"].as_array().map(Vec::len),
        Some(2),
        "{answer}"
    );
    let state: Value =
        serde_json::from_str(calls[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let volume = state["volume"].as_f64().unwrap();
    assert!((70.0..=95.0).contains(&volume), "{volume}");
    let _ = std::fs::remove_dir_all(&run_dir);
}

#[test]
fn a_definition_that_cant_be_read_ends_the_game_blocked() {
    let dir =
        std::env::temp_dir().join(format!("bevy_mcp_harness-agent-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let definition = dir.join("bad.toml");
    std::fs::write(
        &definition,
        "[playtest]\nname = \"x\"\ngoal = \"y\"\n[model]\nprovider = \"scripted\"\nmodel = \"s\"\ntemprature = 1\n",
    )
    .unwrap();
    let (code, run_dir) = play(&definition);
    assert_eq!(code, Some(2));
    let _ = std::fs::remove_dir_all(&run_dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// review_0005 E05: calling `enable_tools` refreshes the runner's `specs` so newly enabled
/// tools work on the very next turn, and `tools.allow` accepts `"submit_report"`.
#[test]
fn enable_tools_refreshes_specs_and_allows_submit_report_in_allow() {
    let dir = std::env::temp_dir().join(format!(
        "bevy_mcp_harness-agent-enable-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let definition = dir.join("enable_and_find.toml");
    std::fs::write(
        &definition,
        r#"[playtest]
name = "enable-and-find"
goal = "Enable world tools and call find_entities."

[model]
provider = "scripted"
model = "scripted"

[[model.script]]
calls = [{ tool = "enable_tools", arguments = { groups = ["world"] } }]

[[model.script]]
calls = [{ tool = "find_entities", arguments = { limit = 2 } }]

[[model.script]]
calls = [{ tool = "submit_report", arguments = { verdict = "pass", summary = "find_entities ran" } }]
"#,
    )
    .unwrap();
    let (code, run_dir) = play(&definition);
    assert_eq!(code, Some(0), "run dir: {}", run_dir.display());
    let agent = read_json(&run_dir.join("agent/agent.json"));
    assert_eq!(agent["tool_calls"], json!(2), "{agent}");
    assert_eq!(agent["tool_errors"], json!(0), "{agent}");
    assert_eq!(agent["verdict"], json!("pass"), "{agent}");

    // Also check `tools.allow` accepting `"submit_report"`.
    let allow_def = dir.join("allow_submit.toml");
    std::fs::write(
        &allow_def,
        r#"[playtest]
name = "allow-submit"
goal = "Submit immediately."

[tools]
allow = ["game_state", "submit_report"]

[model]
provider = "scripted"
model = "scripted"

[[model.script]]
calls = [{ tool = "submit_report", arguments = { verdict = "pass", summary = "allowed" } }]
"#,
    )
    .unwrap();
    let (code2, run_dir2) = play(&allow_def);
    assert_eq!(code2, Some(0), "run dir: {}", run_dir2.display());
    let _ = std::fs::remove_dir_all(&run_dir);
    let _ = std::fs::remove_dir_all(&run_dir2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// review_0005 E05: when `connect()` fails (e.g. unknown group in `tools.enable_groups`), the
/// runner still exits the headless game with code 2 instead of hanging forever.
#[test]
fn connect_failure_exits_headless_game_blocked() {
    let dir = std::env::temp_dir().join(format!(
        "bevy_mcp_harness-agent-connect-fail-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let definition = dir.join("bad_group.toml");
    std::fs::write(
        &definition,
        r#"[playtest]
name = "bad-group"
goal = "Fail in connect()."

[tools]
enable_groups = ["nonexistent_group"]

[model]
provider = "scripted"
model = "scripted"

[[model.script]]
calls = [{ tool = "game_state", arguments = {} }]
"#,
    )
    .unwrap();
    let (code, run_dir) = play(&definition);
    assert_eq!(code, Some(2), "connect() error must exit blocked (code 2)");
    let report = read_json(&run_dir.join("agent/report.json"));
    assert_eq!(report["verdict"], json!("blocked"), "{report}");
    let _ = std::fs::remove_dir_all(&run_dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// review_0005 E05: when `max_turns` runs out before `submit_report`, the final turn's tool
/// results are still flushed to `agent/transcript.jsonl`.
#[test]
fn budget_exhaustion_flushes_final_turn_tool_results() {
    let dir = std::env::temp_dir().join(format!(
        "bevy_mcp_harness-agent-flush-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let definition = dir.join("budget_flush.toml");
    std::fs::write(
        &definition,
        r#"[playtest]
name = "budget-flush"
goal = "Run one tool and hit max_turns."

[budget]
max_turns = 1

[model]
provider = "scripted"
model = "scripted"

[[model.script]]
calls = [{ tool = "game_state", arguments = {} }]
"#,
    )
    .unwrap();
    let (code, run_dir) = play(&definition);
    assert_eq!(code, Some(2));
    let transcript = std::fs::read_to_string(run_dir.join("agent/transcript.jsonl")).unwrap();
    let lines: Vec<Value> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "turn 1 answer + flushed tool result: {transcript}");
    assert_eq!(lines[1]["new_messages"][0]["role"], json!("tool"), "{transcript}");
    assert_eq!(lines[1]["new_messages"][0]["name"], json!("game_state"), "{transcript}");
    let _ = std::fs::remove_dir_all(&run_dir);
    let _ = std::fs::remove_dir_all(&dir);
}
