//! The demo games (`examples/menu_ui.rs`, `arena_2d.rs`, `fps_3d.rs`, `quest_3d.rs`), played over MCP the
//! way their doc comments describe: each test launches the built example render-less (`--no-render`) on free
//! ports and drives it through the real MCP listener, checking every action against the
//! game's own state. The examples are the documentation of what an agent can do; this keeps
//! that documentation true.
//!
//! The binaries are built here, by `cargo build --example ...` (`$CARGO`, the cargo running the
//! tests), and launched from the paths cargo reports: `cargo test --all-targets` compiles
//! examples as test harnesses and leaves `target/*/examples/<name>` as whatever the last
//! `cargo build` made — a stale binary that once made this suite test old code.

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A running demo; stopped on drop, so a failed assertion leaves no process holding ports.
struct Demo {
    child: Child,
    mcp: Mcp,
}

impl Drop for Demo {
    /// Ctrl-C first: the demo exits through `AppExit` and returns from `main`, so an
    /// instrumented build (`cargo llvm-cov`) writes its profile — a killed one writes
    /// nothing. Killed if it is still running after a few seconds.
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-INT", &self.child.id().to_string()])
                .status();
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("a free loopback port")
}

const DEMOS: [&str; 4] = ["menu_ui", "arena_2d", "fps_3d", "quest_3d"];

/// The demo's executable, freshly built (once per test binary, all three together).
fn example_binary(name: &str) -> std::path::PathBuf {
    static BUILT: OnceLock<HashMap<String, std::path::PathBuf>> = OnceLock::new();
    let built = BUILT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let mut command = Command::new(cargo);
        command.args(["build", "--quiet", "--message-format=json"]);
        for demo in DEMOS {
            command.args(["--example", demo]);
        }
        let output = command
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "building the demos failed");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|message| message["reason"] == json!("compiler-artifact"))
            .filter_map(|message| {
                let name = message["target"]["name"].as_str()?.to_owned();
                let executable = message["executable"].as_str()?.into();
                Some((name, executable))
            })
            .collect()
    });
    built
        .get(name)
        .unwrap_or_else(|| panic!("cargo reported no executable for {name}"))
        .clone()
}

/// The bearer token the demos are started with (their MCP listener requires it, ADR 0020).
const TOKEN: &str = "demos-test-token";

async fn launch(name: &str) -> Demo {
    let mcp = free_port();
    let child = Command::new(example_binary(name))
        .args(["--no-render", "--mcp-port", &mcp.to_string()])
        .env("BEVY_MCP_HARNESS_TOKEN", TOKEN)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the demo starts");
    let url = format!("http://127.0.0.1:{mcp}/mcp");
    let deadline = Instant::now() + Duration::from_secs(120);
    while std::net::TcpStream::connect(("127.0.0.1", mcp)).is_err() {
        assert!(
            Instant::now() < deadline,
            "{name}: MCP never listened on {mcp}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut demo = Demo {
        child,
        mcp: Mcp::connect(&url).await,
    };
    // The startup systems have spawned the first screen once the UI has nodes.
    while demo.ui().await.is_empty() {
        assert!(Instant::now() < deadline, "{name}: no UI after startup");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    demo
}

impl Demo {
    /// A tool call that must succeed; its JSON payload.
    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        let message = self.mcp.request(name, &arguments).await;
        let result = &message["result"];
        assert_eq!(
            result["isError"],
            json!(false),
            "{name} {arguments}: {message}"
        );
        let text = result["content"][0]["text"].as_str().expect("a text block");
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
    }

    /// A tool call that must fail as a tool error; its text.
    async fn call_err(&mut self, name: &str, arguments: Value) -> String {
        let message = self.mcp.request(name, &arguments).await;
        let error = message["result"]["content"][0]["text"]
            .as_str()
            .filter(|_| message["result"]["isError"] == json!(true))
            .or_else(|| message["error"]["message"].as_str());
        error
            .unwrap_or_else(|| panic!("{name} {arguments} should fail: {message}"))
            .to_owned()
    }

    /// Sends `signal` (`kill`'s spelling) and waits up to 10 s for the demo to exit.
    #[cfg(unix)]
    fn signal(&mut self, signal: &str) -> bool {
        let _ = Command::new("kill")
            .args([signal, &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    async fn ui(&mut self) -> Vec<Value> {
        let dump = self.call("ui_tree", json!({"refresh": true})).await;
        dump["nodes"].as_array().cloned().unwrap_or_default()
    }

    /// A key tap: down for two game frames, up before the call answers.
    async fn press(&mut self, key: &str) {
        let tapped = self
            .call("keyboard_input", json!({"key": key, "tap": true}))
            .await;
        assert_eq!(tapped["tap"]["hold_frames"], json!(2), "{tapped}");
    }

    /// Polls `game_state` until `path` equals `expected` (UI and input act over frames).
    async fn expect_state(&mut self, path: &str, expected: Value) {
        let found = self
            .call("wait_until", json!({"source": "game_state", "path": path, "equals": expected, "timeout_ms": 5000}))
            .await;
        assert_eq!(
            found["met"],
            json!(true),
            "{path} never became {expected}: {found}"
        );
    }
}

fn row<'a>(rows: &'a [Value], key: &str, value: &str) -> Option<&'a Value> {
    rows.iter().find(|row| row[key] == json!(value))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

#[test]
fn menu_ui_walkthrough() {
    runtime().block_on(async {
        let mut demo = launch("menu_ui").await;
        // A classic `Interaction` button, driven on the offscreen target.
        demo.call("click_node", json!({"text_contains": "New Game"}))
            .await;
        demo.expect_state("screen", json!("Playing")).await;
        demo.press("Escape").await;
        demo.expect_state("screen", json!("Paused")).await;
        demo.call("click_node", json!({"text_contains": "Main Menu"}))
            .await;
        demo.expect_state("screen", json!("MainMenu")).await;
        demo.call("click_node", json!({"text_contains": "Settings"}))
            .await;
        demo.expect_state("screen", json!("Settings")).await;

        // Widget state is in the dump.
        let rows = demo.ui().await;
        let field = row(&rows, "name", "name_field").expect("the name field");
        assert_eq!(
            (&field["role"], &field["value"]),
            (&json!("TextInput"), &json!("Player"))
        );
        let slider = row(&rows, "name", "volume_slider").expect("the slider");
        assert_eq!(
            (&slider["role"], &slider["value"]),
            (&json!("Slider"), &json!(50.0))
        );
        let checkbox = row(&rows, "name", "fullscreen_checkbox").expect("the checkbox");
        assert_eq!(
            (&checkbox["role"], &checkbox["checked"]),
            (&json!("CheckBox"), &json!(false))
        );
        // The level list shows five rows; the rest are scrolled out and not on screen.
        assert!(row(&rows, "text", "Level 5").is_some() && row(&rows, "text", "Level 7").is_none());
        let error = demo
            .call_err("click_node", json!({"text_contains": "Level 7"}))
            .await;
        assert!(error.contains("no clickable node"), "{error}");

        // Typing: focus the field, clear it with Backspace, type with Shift + punctuation.
        // `text_contains` also matches a node's `name` (and a field's value).
        demo.call("click_node", json!({"text_contains": "name_field"}))
            .await;
        let typed = demo
            .call("type_text", json!({"text": "\u{8}".repeat(6) + "Bob 7!"}))
            .await;
        assert_eq!(typed["typed"], json!(12));
        demo.expect_state("player_name", json!("Bob 7!")).await;

        demo.call("click_node", json!({"text_contains": "Fullscreen"}))
            .await;
        demo.expect_state("fullscreen", json!(true)).await;
        let rows = demo.ui().await;
        assert_eq!(
            row(&rows, "name", "fullscreen_checkbox").unwrap()["checked"],
            json!(true)
        );
        // A re-read after a change is a diff: the toggled checkbox, not the whole menu.
        demo.call("ui_tree", json!({"clickable_only": true, "refresh": true}))
            .await;
        demo.call("click_node", json!({"text_contains": "Fullscreen"}))
            .await;
        demo.expect_state("fullscreen", json!(false)).await;
        let reread = demo.call("ui_tree", json!({"clickable_only": true})).await;
        let changed = reread["diff"]["changed"]
            .as_array()
            .unwrap_or_else(|| panic!("a diff: {reread}"));
        let checkbox =
            row(changed, "name", "fullscreen_checkbox").unwrap_or_else(|| panic!("{reread}"));
        assert_eq!(checkbox["checked"], json!(false), "{reread}");
        demo.call("click_node", json!({"text_contains": "Fullscreen"}))
            .await;
        demo.expect_state("fullscreen", json!(true)).await;

        // Scroll the list (negative y = down), then the revealed row takes the click.
        let list = row(&rows, "name", "level_list").expect("the list")["rect"].clone();
        let center = |i: usize| list[i].as_f64().unwrap() + list[i + 2].as_f64().unwrap() / 2.0;
        demo.call(
            "mouse_input",
            json!({"input": "move_to", "x": center(0), "y": center(1)}),
        )
        .await;
        demo.call(
            "mouse_input",
            json!({"input": "wheel", "y": -1.0, "unit": "Line"}),
        )
        .await;
        demo.call(
            "wait_until",
            json!({"source": "game_ui", "text_contains": "Level 7", "timeout_ms": 5000}),
        )
        .await;
        demo.call("click_node", json!({"text_contains": "Level 7"}))
            .await;
        demo.expect_state("level", json!(7)).await;

        // The same gestures in one call each (ADR 0024): a row below the fold, clicked and
        // waited for; a slider set by a drag (a click on its track doesn't move it); a field
        // cleared and typed.
        let clicked = demo
            .call(
                "click_node",
                json!({"text_contains": "Level 20", "scroll_into_view": true,
                       "wait_for": {"source": "game_state", "path": "level", "equals": 20}}),
            )
            .await;
        assert!(
            clicked["scrolled"]["wheel_turns"].as_u64().unwrap_or(0) > 0,
            "{clicked}"
        );
        assert_eq!(clicked["waited"]["met"], json!(true), "{clicked}");
        let dragged = demo
            .call(
                "click_node",
                json!({"text_contains": "volume_slider", "drag_to": [0.8, 0.5]}),
            )
            .await;
        let volume = demo.call("game_state", json!({})).await["volume"]
            .as_f64()
            .unwrap_or_else(|| panic!("a volume: {dragged}"));
        assert!((70.0..=95.0).contains(&volume), "{volume}: {dragged}");
        demo.call("click_node", json!({"text_contains": "name_field"}))
            .await;
        demo.call("type_text", json!({"text": "Ada", "clear": true}))
            .await;
        demo.expect_state("player_name", json!("Ada")).await;

        // SIGTERM ends the game through `AppExit`: the run records its end.
        #[cfg(unix)]
        {
            let info = demo.call("client_info", json!({})).await;
            let run_dir = std::path::PathBuf::from(info["run_dir"].as_str().expect("a run_dir"));
            assert!(demo.signal("-TERM"), "the demo outlived SIGTERM");
            let record: Value =
                serde_json::from_str(&std::fs::read_to_string(run_dir.join("run.json")).unwrap())
                    .unwrap();
            assert_eq!(record["exit"], json!("error 130"), "{record}");
            assert!(record["ended_utc"].is_string(), "{record}");
        }
    });
}

#[test]
fn arena_2d_walkthrough() {
    runtime().block_on(async {
        let mut demo = launch("arena_2d").await;
        let enabled = demo.call("enable_tools", json!({"groups": ["world", "time", "scene"]})).await;
        assert_eq!(enabled["added"].as_array().map(Vec::len), Some(8), "{enabled}");
        let paused = demo.call("time_control", json!({"action": "pause"})).await;
        assert_eq!(paused["paused"], json!(true));
        // No snapshot hook: the default one shows the Phase state and the Score resource.
        let state = demo.call("game_state", json!({})).await;
        assert_eq!((&state["states"]["Phase"], &state["resources"]["Score"]), (&json!("Playing"), &json!(0)), "{state}");

        // No state hook: the world itself, through reflection.
        let enemies = demo.call("find_entities", json!({"name_contains": "enemy"})).await;
        assert_eq!(enemies["total"], json!(2));
        assert_eq!(demo.call("inspect", json!({"resource": "Score"})).await["value"], json!(0));
        let player = demo.call("find_entities", json!({"name_contains": "player"})).await["entities"][0]["entity"].clone();
        let x_of = |inspected: &Value| inspected["components"]["Transform"]["translation"][0].as_f64().unwrap();
        let transform = json!({"entity": player, "components": ["Transform"]});
        let enemy = json!({"entity": enemies["entities"][0]["entity"], "components": ["Transform"]});

        // Paused: the patrols hold still.
        let before = demo.call("inspect", enemy.clone()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(demo.call("inspect", enemy.clone()).await, before, "a paused enemy moved");

        // 30 frames holding D: exactly half a second at 220 px/s.
        let start = x_of(&demo.call("inspect", transform.clone()).await);
        let stepped = demo.call("step_frames", json!({"frames": 30, "hold_keys": ["KeyD"]})).await;
        assert_eq!((&stepped["stepped"], &stepped["time"]["paused"]), (&json!(30), &json!(true)));
        let moved = x_of(&demo.call("inspect", transform.clone()).await) - start;
        assert!((moved - 110.0).abs() < 0.01, "moved {moved}, expected 110");
        assert_ne!(demo.call("inspect", enemy.clone()).await, before, "stepping advanced the patrols");

        // A frame-indexed script: D down on frame 0, up on frame 10 — the recorded x climbs
        // 220/60 px a frame for exactly ten frames, then holds.
        let x = json!({"entity": player, "component": "Transform", "path": ".translation.x"});
        let scripted = demo.call("step_frames", json!({
            "frames": 14,
            "inputs": [{"frame": 0, "keyboard": {"key": "KeyD"}}, {"frame": 10, "keyboard": {"key": "KeyD", "pressed": false}}],
            "record": [x],
        })).await;
        let xs: Vec<f64> = scripted["recorded"][0]["values"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert_eq!(xs.len(), 15, "{scripted}");
        for (frame, pair) in xs.windows(2).enumerate() {
            let step = pair[1] - pair[0];
            let expected = if frame < 10 { 220.0 / 60.0 } else { 0.0 };
            assert!((step - expected).abs() < 1e-3, "frame {frame}: moved {step}: {xs:?}");
        }
        // Frame-counted waiting: with D held, the exact frame the player passes x + 50.
        let goal = xs[14] + 50.0;
        let waited = demo.call("wait_until", json!({
            "source": "world", "entity": player, "component": "Transform", "path": ".translation.x",
            "op": "gt", "equals": goal, "max_frames": 1,
        })).await;
        assert_eq!(waited["met"], json!(false), "one frame is not enough: {waited}");
        let passed = demo.call("step_frames", json!({
            "frames": 120, "hold_keys": ["KeyD"],
            "until": {"entity": player, "component": "Transform", "path": ".translation.x", "op": "gt", "value": goal},
        })).await;
        assert_eq!((&passed["stopped_by"], &passed["stepped"]), (&json!("until"), &json!(14)), "{passed}");
        // A real-time wait on a world value: the value is already there.
        let met = demo.call("wait_until", json!({
            "source": "world", "entity": player, "component": "Transform", "path": ".translation.x", "op": "gt", "equals": goal,
        })).await;
        assert_eq!(met["met"], json!(true), "{met}");

        // The game's own cheat, onto a coin: the next frame collects it.
        demo.call("teleport", json!({"to": "coin_4"})).await;
        demo.call("step_frames", json!({"frames": 1})).await;
        assert_eq!(demo.call("inspect", json!({"resource": "Score"})).await["value"], json!(1));

        // Onto an enemy: the step stops on the frame the game ends, and the game's own warning
        // is in the log.
        demo.call("logs", json!({})).await;
        demo.call("teleport", json!({"to": enemies["entities"][0]["name"]})).await;
        let over = demo.call("step_frames", json!({"frames": 10, "until": {"resource": "State<Phase>", "value": "GameOver"}})).await;
        assert_eq!((&over["stopped_by"], &over["stepped"]), (&json!("until"), &json!(1)), "{over}");
        let logs = demo.call("logs", json!({})).await;
        let messages: Vec<&str> = logs["entries"].as_array().unwrap().iter().filter_map(|e| e["message"].as_str()).collect();
        assert!(messages.iter().any(|m| m.starts_with("game over: the player was hit by enemy_")), "{logs}");
        assert_eq!(demo.call("logs", json!({})).await["entries"], json!([]), "read once");
    });
}

#[test]
fn fps_3d_walkthrough() {
    runtime().block_on(async {
        let mut demo = launch("fps_3d").await;
        let cameras = demo.call("cameras", json!({})).await;
        let eye = cameras["cameras"]
            .as_array()
            .and_then(|cameras| cameras.iter().find(|c| c["name"] == json!("eye_camera")))
            .expect("the eye camera")
            .clone();
        assert_eq!(
            eye["position"],
            json!([0.0, 1.7000000476837158, 6.0]),
            "world position: {eye}"
        );
        assert!(eye["parent"].is_u64(), "a child of the player body: {eye}");

        // The blue orb (visible from the start) reacts to cursor picking. Aimed at, its center
        // is under the crosshair — a UI node that takes the hover — so click_entity clicks
        // another point of it, as a player would.
        demo.call("aim_at", json!({"name": "blue_orb"})).await;
        let clicked = demo.call("click_entity", json!({"name": "blue_orb"})).await;
        assert_ne!(
            clicked["at"],
            json!([640.0, 400.0]),
            "the covered center was skipped: {clicked}"
        );
        demo.expect_state("targets_hit", json!(1)).await;
        let error = demo
            .call_err("click_entity", json!({"name": "no_such_thing"}))
            .await;
        assert!(error.contains("not on screen"), "{error}");

        demo.call("time_control", json!({"action": "pause"})).await;
        let walked = demo
            .call("step_frames", json!({"frames": 30, "hold_keys": ["KeyW"]}))
            .await;
        // Forward is the view's (turned toward the orb): 2 m along the ground from (0, 6).
        let at = |i: usize| walked["state"]["player_position"][i].as_f64().unwrap();
        let walked_m = (at(0).powi(2) + (at(2) - 6.0).powi(2)).sqrt();
        assert!((walked_m - 2.0).abs() < 1e-3, "2 m forward: {walked}");

        // Aim: aim_at closes the loop — turn, re-project, correct — and learns the mouse gain
        // (this game: 0.003 rad per count at ≈ 965.7 px/rad → 0.345 counts per px).
        let aimed = demo.call("aim_at", json!({"name": "target_1"})).await;
        assert_eq!(aimed["centered"], json!(true), "{aimed}");
        let gain = aimed["counts_per_px"][0].as_f64().unwrap();
        assert!((gain - 1.0 / (965.7 * 0.003)).abs() < 0.03, "{aimed}");
        let center = &aimed["target"]["center"];
        assert!(
            (center[0].as_f64().unwrap() - 640.0).abs() <= 4.0
                && (center[1].as_f64().unwrap() - 400.0).abs() <= 4.0
        );
        let click = json!([
            {"mouse": {"input": "button", "button": "Left", "pressed": true}},
            {"mouse": {"input": "button", "button": "Left", "pressed": false}},
        ]);
        demo.call("input_sequence", json!({"steps": click})).await;
        demo.expect_state("targets_hit", json!(2)).await;
    });
}

/// A minimal Streamable HTTP MCP client (one session).
struct Mcp {
    client: reqwest::Client,
    url: String,
    session: String,
    next_id: u64,
}

#[test]
fn quest_3d_walkthrough() {
    runtime().block_on(async {
        let mut demo = launch("quest_3d").await;
        demo.call(
            "enable_tools",
            json!({"groups": ["scene", "world", "time"]}),
        )
        .await;
        demo.call("time_control", json!({"action": "pause"})).await;
        let quest = json!({"hearts": 3, "gold": 0, "has_ring": false, "gate_open": false});
        let state = demo.call("game_state", json!({})).await;
        assert_eq!(
            (&state["states"]["Phase"], &state["resources"]["Quest"]),
            (&json!("Playing"), &quest),
            "{state}"
        );

        // The chest opens on a click: mesh picking, render-less.
        let clicked = demo.call("click_entity", json!({"name": "chest"})).await;
        assert_eq!(
            clicked["state"]["resources"]["Quest"]["gold"],
            json!(50),
            "{clicked}"
        );

        // 30 frames holding A: exactly 2 m to the left at 4 m/s.
        let hero = demo
            .call("find_entities", json!({"name_contains": "hero"}))
            .await["entities"][0]["entity"]
            .clone();
        let at = json!({"entity": hero, "components": ["Transform"], "path": ".translation"});
        let start = demo.call("inspect", at.clone()).await;
        demo.call("step_frames", json!({"frames": 30, "hold_keys": ["KeyA"]}))
            .await;
        let end = demo.call("inspect", at.clone()).await;
        let x = |v: &Value| v["value"][0].as_f64().unwrap_or_else(|| panic!("{v}"));
        assert!((x(&start) - x(&end) - 2.0).abs() < 1e-3, "{start} → {end}");

        let goblins = demo
            .call("find_entities", json!({"name_contains": "goblin"}))
            .await;
        assert_eq!(goblins["total"], json!(3), "{goblins}");
        let goblin = demo
            .call(
                "inspect",
                json!({"entity": goblins["entities"][0]["entity"], "components": ["Goblin"]}),
            )
            .await;
        assert!(
            goblin["components"]["Goblin"]["chasing"].is_boolean(),
            "{goblin}"
        );

        // Set up the end game directly, with the game's own cheat: onto the ring, then in
        // front of the gate.
        demo.call("teleport", json!({"to": "ring"})).await;
        let stepped = demo.call("step_frames", json!({"frames": 1})).await;
        assert_eq!(
            stepped["state"]["resources"]["Quest"]["has_ring"],
            json!(true),
            "{stepped}"
        );
        let refused = demo.call_err("teleport", json!({"to": "ring"})).await;
        assert!(refused.contains("the ring is taken"), "{refused}");
        demo.call("teleport", json!({"to": "gate"})).await;
        let walked = demo
            .call(
                "step_frames",
                json!({
                    "frames": 120, "hold_keys": ["KeyW"],
                    "until": {"resource": "Quest", "path": ".gate_open", "op": "eq", "value": true},
                }),
            )
            .await;
        assert_eq!(
            (&walked["stopped_by"], &walked["stepped"]),
            (&json!("until"), &json!(1)),
            "{walked}"
        );
        // 3.5 m through the gate at 4 m/s: 53 frames to cross z = -13.5.
        let walked = demo
            .call("step_frames", json!({"frames": 60, "hold_keys": ["KeyW"]}))
            .await;
        assert_eq!(walked["state"]["states"]["Phase"], json!("Won"), "{walked}");

        // The game's own account of the run.
        let logs = demo
            .call(
                "logs",
                json!({"level": "info", "target": "quest_3d", "since": 0}),
            )
            .await;
        let messages: Vec<&str> = logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["message"].as_str())
            .collect();
        for line in [
            "opened the chest: +50 gold",
            "picked up the Ring of Opening",
            "the gate opens",
            "the hero entered the castle",
        ] {
            assert!(messages.contains(&line), "{line:?} not in {messages:?}");
        }
    });
}

fn message_of(content_type: &str, body: &str) -> Option<Value> {
    if content_type.starts_with("text/event-stream") {
        body.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(Value::is_object)
    } else {
        serde_json::from_str(body).ok()
    }
}

impl Mcp {
    async fn connect(url: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .expect("http client");
        let response = client
            .post(url)
            .bearer_auth(TOKEN)
            .header("Accept", "application/json, text/event-stream")
            .json(
                &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "demos-test", "version": "0"},
                }}),
            )
            .send()
            .await
            .expect("initialize");
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .expect("a session id")
            .to_owned();
        let mcp = Self {
            client,
            url: url.to_owned(),
            session,
            next_id: 1,
        };
        mcp.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        // Every call after it is recorded with who made it; the others refuse until then.
        let _ = mcp
            .post(
                json!({"jsonrpc": "2.0", "id": 900_000, "method": "tools/call", "params": {
            "name": "identify", "arguments": {"model": "none", "harness": "tests/demos.rs"}}}),
            )
            .await
            .text()
            .await;
        mcp
    }

    async fn post(&self, body: Value) -> reqwest::Response {
        self.client
            .post(&self.url)
            .bearer_auth(TOKEN)
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Session-Id", &self.session)
            .json(&body)
            .send()
            .await
            .expect("the MCP server answers")
    }

    /// One `tools/call`; the JSON-RPC response message.
    async fn request(&mut self, name: &str, arguments: &Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let params = json!({"name": name, "arguments": arguments});
        let response = self
            .post(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params}))
            .await;
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let body = response.text().await.expect("a body");
        message_of(&content_type, &body)
            .unwrap_or_else(|| panic!("{name}: no JSON-RPC message in {body:?}"))
    }
}
