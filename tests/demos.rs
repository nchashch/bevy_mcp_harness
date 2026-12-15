//! The demo games (`examples/menu_ui.rs`, `arena_2d.rs`, `fps_3d.rs`), played over MCP the
//! way their doc comments describe: each test launches the built example render-less on free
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

/// A running demo; killed on drop, so a failed assertion leaves no process holding ports.
struct Demo {
    child: Child,
    mcp: Mcp,
}

impl Drop for Demo {
    fn drop(&mut self) {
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

const DEMOS: [&str; 3] = ["menu_ui", "arena_2d", "fps_3d"];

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
    built.get(name).unwrap_or_else(|| panic!("cargo reported no executable for {name}")).clone()
}

async fn launch(name: &str) -> Demo {
    let (brp, mcp) = (free_port(), free_port());
    let child = Command::new(example_binary(name))
        .args(["--brp-port", &brp.to_string(), "--mcp-port", &mcp.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the demo starts");
    let url = format!("http://127.0.0.1:{mcp}/mcp");
    let deadline = Instant::now() + Duration::from_secs(120);
    while std::net::TcpStream::connect(("127.0.0.1", mcp)).is_err() {
        assert!(Instant::now() < deadline, "{name}: MCP never listened on {mcp}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut demo = Demo { child, mcp: Mcp::connect(&url).await };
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
        assert_eq!(result["isError"], json!(false), "{name} {arguments}: {message}");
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
        error.unwrap_or_else(|| panic!("{name} {arguments} should fail: {message}")).to_owned()
    }

    async fn ui(&mut self) -> Vec<Value> {
        let dump = self.call("ui_tree", json!({"refresh": true})).await;
        dump["nodes"].as_array().cloned().unwrap_or_default()
    }

    async fn press(&mut self, key: &str) {
        let steps = json!([
            {"keyboard": {"key": key}}, {"ticks": 2},
            {"keyboard": {"key": key, "pressed": false}}, {"ticks": 2},
        ]);
        self.call("input_sequence", json!({"steps": steps})).await;
    }

    /// Polls `game_state` until `path` equals `expected` (UI and input act over frames).
    async fn expect_state(&mut self, path: &str, expected: Value) {
        let found = self
            .call("wait_until", json!({"source": "game_state", "path": path, "equals": expected, "timeout_ms": 5000}))
            .await;
        assert_eq!(found["met"], json!(true), "{path} never became {expected}: {found}");
    }
}

fn row<'a>(rows: &'a [Value], key: &str, value: &str) -> Option<&'a Value> {
    rows.iter().find(|row| row[key] == json!(value))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime")
}

#[test]
fn menu_ui_walkthrough() {
    runtime().block_on(async {
        let mut demo = launch("menu_ui").await;
        // A classic `Interaction` button, driven on the offscreen target.
        demo.call("click_node", json!({"text_contains": "New Game"})).await;
        demo.expect_state("screen", json!("Playing")).await;
        demo.press("Escape").await;
        demo.expect_state("screen", json!("Paused")).await;
        demo.call("click_node", json!({"text_contains": "Main Menu"})).await;
        demo.expect_state("screen", json!("MainMenu")).await;
        demo.call("click_node", json!({"text_contains": "Settings"})).await;
        demo.expect_state("screen", json!("Settings")).await;

        // Widget state is in the dump.
        let rows = demo.ui().await;
        let field = row(&rows, "name", "name_field").expect("the name field");
        assert_eq!((&field["role"], &field["value"]), (&json!("TextInput"), &json!("Player")));
        let slider = row(&rows, "name", "volume_slider").expect("the slider");
        assert_eq!((&slider["role"], &slider["value"]), (&json!("Slider"), &json!(50.0)));
        let checkbox = row(&rows, "name", "fullscreen_checkbox").expect("the checkbox");
        assert_eq!((&checkbox["role"], &checkbox["checked"]), (&json!("CheckBox"), &json!(false)));
        // The level list shows five rows; the rest are scrolled out and not on screen.
        assert!(row(&rows, "text", "Level 5").is_some() && row(&rows, "text", "Level 7").is_none());
        let error = demo.call_err("click_node", json!({"text_contains": "Level 7"})).await;
        assert!(error.contains("no clickable node"), "{error}");

        // Typing: focus the field, clear it with Backspace, type with Shift + punctuation.
        // `text_contains` also matches a node's `name` (and a field's value).
        demo.call("click_node", json!({"text_contains": "name_field"})).await;
        let typed = demo.call("type_text", json!({"text": "\u{8}".repeat(6) + "Bob 7!"})).await;
        assert_eq!(typed["typed"], json!(12));
        demo.expect_state("player_name", json!("Bob 7!")).await;

        demo.call("click_node", json!({"text_contains": "Fullscreen"})).await;
        demo.expect_state("fullscreen", json!(true)).await;
        let rows = demo.ui().await;
        assert_eq!(row(&rows, "name", "fullscreen_checkbox").unwrap()["checked"], json!(true));

        // Scroll the list (negative y = down), then the revealed row takes the click.
        let list = row(&rows, "name", "level_list").expect("the list")["rect"].clone();
        let center = |i: usize| list[i].as_f64().unwrap() + list[i + 2].as_f64().unwrap() / 2.0;
        demo.call("mouse_input", json!({"input": "move_to", "x": center(0), "y": center(1)})).await;
        demo.call("mouse_input", json!({"input": "wheel", "y": -1.0, "unit": "Line"})).await;
        demo.call("wait_until", json!({"source": "game_ui", "text_contains": "Level 7", "timeout_ms": 5000})).await;
        demo.call("click_node", json!({"text_contains": "Level 7"})).await;
        demo.expect_state("level", json!(7)).await;
    });
}

#[test]
fn arena_2d_walkthrough() {
    runtime().block_on(async {
        let mut demo = launch("arena_2d").await;
        let paused = demo.call("time_control", json!({"action": "pause"})).await;
        assert_eq!(paused["paused"], json!(true));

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
        assert_ne!(demo.call("inspect", enemy).await, before, "stepping advanced the patrols");

        // Teleport onto a coin: the next frame collects it.
        let coin = demo.call("find_entities", json!({"name_contains": "coin_4"})).await["entities"][0]["entity"].clone();
        let coin_at = demo.call("inspect", json!({"entity": coin, "components": ["Transform"]})).await["components"]["Transform"]["translation"].clone();
        for (axis, path) in [(0, ".translation.x"), (1, ".translation.y")] {
            let value = coin_at[axis].clone();
            demo.call("set_value", json!({"entity": player, "component": "Transform", "path": path, "value": value})).await;
        }
        demo.call("step_frames", json!({"frames": 1})).await;
        assert_eq!(demo.call("inspect", json!({"resource": "Score"})).await["value"], json!(1));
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
        assert_eq!(eye["position"], json!([0.0, 1.7000000476837158, 6.0]), "world position: {eye}");
        assert!(eye["parent"].is_u64(), "a child of the player body: {eye}");

        demo.call("time_control", json!({"action": "pause"})).await;
        let walked = demo.call("step_frames", json!({"frames": 30, "hold_keys": ["KeyW"]})).await;
        let z = walked["state"]["player_position"][2].as_f64().unwrap();
        assert!((z - 4.0).abs() < 1e-4, "2 m forward from z = 6: {z}");

        // Aim: turn by the target's angular offset from the screen center (this game turns
        // 0.003 rad per motion count; 1280×800 at a 45° vertical FOV is ≈ 965.7 px/rad).
        let mut centered = false;
        for _ in 0..4 {
            let seen = demo.call("entities_on_screen", json!({})).await;
            let target = seen["entities"]
                .as_array()
                .and_then(|all| all.iter().find(|e| e["name"] == json!("target_1")))
                .expect("target_1 on screen")
                .clone();
            let [x, y] = [0, 1].map(|i| target["center"][i].as_f64().unwrap());
            if (x - 640.0).abs() <= 2.0 && (y - 400.0).abs() <= 2.0 {
                centered = true;
                break;
            }
            let turn = |offset: f64| (offset / 965.7).atan() / 0.003;
            demo.call("mouse_input", json!({"input": "motion", "dx": turn(x - 640.0), "dy": turn(y - 400.0)})).await;
            demo.call("step_frames", json!({"frames": 1})).await;
        }
        assert!(centered, "aiming never centered target_1");
        let click = json!([
            {"mouse": {"input": "button", "button": "Left", "pressed": true}},
            {"mouse": {"input": "button", "button": "Left", "pressed": false}},
        ]);
        demo.call("input_sequence", json!({"steps": click})).await;
        demo.expect_state("targets_hit", json!(1)).await;
    });
}

/// A minimal Streamable HTTP MCP client (one session).
struct Mcp {
    client: reqwest::Client,
    url: String,
    session: String,
    next_id: u64,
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
        let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().expect("http client");
        let response = client
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "demos-test", "version": "0"},
            }}))
            .send()
            .await
            .expect("initialize");
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .expect("a session id")
            .to_owned();
        let mcp = Self { client, url: url.to_owned(), session, next_id: 1 };
        mcp.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        mcp
    }

    async fn post(&self, body: Value) -> reqwest::Response {
        self.client
            .post(&self.url)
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
        let response = self.post(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params})).await;
        let content_type =
            response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let body = response.text().await.expect("a body");
        message_of(&content_type, &body).unwrap_or_else(|| panic!("{name}: no JSON-RPC message in {body:?}"))
    }
}
