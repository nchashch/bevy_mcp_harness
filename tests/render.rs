//! The GPU capture path on a real Vulkan device: `examples/headless.rs --render` and
//! `physics_3d --offscreen`, built with `render_debug` + `physics_debug`, driven over BRP, the
//! captures checked pixel by pixel. Everything else in `tests/` is render-less; this is what
//! the render app actually draws, encodes and hands back.
//!
//! Needs a Vulkan device, so it is `#[ignore]`d by default. CI runs it on lavapipe (Mesa's
//! software Vulkan, `mesa-vulkan-drivers`):
//!
//! ```sh
//! VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
//!   cargo test --features render_debug,physics_debug --test render -- --ignored
//! ```
//!
//! Without `VK_ICD_FILENAMES` it runs on whatever GPU the machine has.
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

/// A running example; stopped on drop (Ctrl-C, then kill), as in `tests/demos.rs`.
struct Game {
    child: Child,
    mcp: String,
    session: String,
    client: reqwest::blocking::Client,
}

/// The bearer token the examples are started with (ADR 0020).
const TOKEN: &str = "render-test-token";

impl Drop for Game {
    fn drop(&mut self) {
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
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The examples, freshly built with the debug-view features (once per test binary).
fn example_binary(name: &str) -> PathBuf {
    static BUILT: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    let built = BUILT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let output = Command::new(cargo)
            .args(["build", "--quiet", "--message-format=json"])
            .args(["--features", "render_debug,physics_debug"])
            .args(["--example", "headless", "--example", "physics_3d"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "building the examples failed");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|message| message["reason"] == json!("compiler-artifact"))
            .filter_map(|message| {
                let name = message["target"]["name"].as_str()?.to_owned();
                Some((name, message["executable"].as_str()?.into()))
            })
            .collect()
    });
    built
        .get(name)
        .unwrap_or_else(|| panic!("cargo reported no executable for {name}"))
        .clone()
}

fn launch(name: &str, mode: &str) -> Game {
    let mcp = free_port();
    let child = Command::new(example_binary(name))
        .args([mode, "--mcp-port", &mcp.to_string()])
        .env("BEVY_MCP_HARNESS_TOKEN", TOKEN)
        .current_dir(std::env::temp_dir())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the example starts");
    let deadline = Instant::now() + Duration::from_secs(120);
    while std::net::TcpStream::connect(("127.0.0.1", mcp)).is_err() {
        assert!(Instant::now() < deadline, "{name}: MCP never listened");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut game = Game {
        child,
        mcp: format!("http://127.0.0.1:{mcp}/mcp"),
        session: String::new(),
        client: reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap(),
    };
    let response = game
        .post(
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": {"name": "render-test", "version": "0"},
            }}),
        )
        .unwrap();
    game.session = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .expect("a session id")
        .to_owned();
    let _ = response.text();
    game.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .unwrap();
    // Every call after it is recorded with who made it; the others refuse until then.
    let _ = game
        .post(
            json!({"jsonrpc": "2.0", "id": 900_000, "method": "tools/call", "params": {
            "name": "identify", "arguments": {"model": "none", "harness": "tests/render.rs"}}}),
        )
        .unwrap()
        .text();
    game
}

/// A served capture: the poll's answer and its image.
struct Capture {
    poll: Value,
    view: image::RgbImage,
    disk: image::RgbImage,
}

impl Game {
    fn post(&self, body: Value) -> reqwest::Result<reqwest::blocking::Response> {
        let mut request = self
            .client
            .post(&self.mcp)
            .bearer_auth(TOKEN)
            .header("Accept", "application/json, text/event-stream")
            .json(&body);
        if !self.session.is_empty() {
            request = request.header("Mcp-Session-Id", &self.session);
        }
        request.send()
    }

    /// One tool call: its content blocks, or the error.
    fn tool(&self, name: &str, arguments: Value) -> Result<Vec<Value>, Value> {
        let response = self
            .post(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                         "params": {"name": name, "arguments": arguments}}))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let body = response.text().unwrap();
        // Plain JSON, or the `data:` line of an SSE stream.
        let message: Value = body
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(Value::is_object)
            .or_else(|| serde_json::from_str(&body).ok())
            .unwrap_or_else(|| panic!("{name}: no JSON-RPC message in {body:?}"));
        let result = &message["result"];
        if result["isError"] == json!(false) {
            Ok(result["content"].as_array().cloned().unwrap_or_default())
        } else {
            Err(message)
        }
    }

    /// A tool's text block, as JSON.
    fn ok(&self, name: &str, arguments: Value) -> Value {
        let blocks = self
            .tool(name, arguments)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        serde_json::from_str(blocks[0]["text"].as_str().expect("a text block")).unwrap()
    }

    /// One capture through the `screenshot` tool (it waits for the renderer: lavapipe draws a
    /// frame in tens of milliseconds to seconds; a cold pipeline cache, more). `refresh`, so
    /// the image is always served.
    fn capture(&self, mut arguments: Value) -> Capture {
        arguments["refresh"] = json!(true);
        let blocks = self
            .tool("screenshot", arguments.clone())
            .unwrap_or_else(|error| panic!("screenshot {arguments}: {error}"));
        let poll: Value = serde_json::from_str(blocks[0]["text"].as_str().unwrap()).unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(blocks[1]["data"].as_str().expect("an image block"))
            .unwrap();
        let path = poll["path"].as_str().expect("a capture path").to_owned();
        Capture {
            view: image::load_from_memory(&png).unwrap().to_rgb8(),
            disk: image::open(&path).unwrap().to_rgb8(),
            poll,
        }
    }
}

fn colours(image: &image::RgbImage) -> usize {
    image
        .pixels()
        .map(|pixel| pixel.0)
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// Pixels within `tolerance` of `rgb` on every channel.
fn count_near(image: &image::RgbImage, rgb: [u8; 3], tolerance: u8) -> usize {
    image
        .pixels()
        .filter(|pixel| (0..3).all(|c| pixel.0[c].abs_diff(rgb[c]) <= tolerance))
        .count()
}

/// The canonical example's five primitives, two lights and camera, captured plain, through
/// the debug views, through a named camera and with marks — each image checked for what it
/// must show.
#[test]
#[ignore = "needs a Vulkan device (lavapipe in CI)"]
fn the_capture_path_draws_the_scene() {
    let game = launch("headless", "--render");

    // Asked for the moment MCP answers: the capture waits for the renderer (one taken at
    // frame 1 was all black).
    let first = game.capture(json!({}));
    assert!(colours(&first.view) > 1000, "a scene, not a cleared frame");
    assert_eq!(first.view, first.disk, "a plain capture is served as saved");
    let frame = first.poll["frame"].as_u64().expect("the capture's frame");
    let entities = first.poll["entities"].as_array().expect("the entity table");
    for name in ["red_cube", "metal_sphere"] {
        assert!(
            entities.iter().any(|row| row["name"] == json!(name)),
            "{name} in the capture's table: {entities:?}"
        );
    }

    // Each debug view shows the scene in its own way: neither black nor the plain image.
    for view in ["depth", "normals", "wireframe"] {
        let capture = game.capture(json!({"debug_views": [view]}));
        assert!(colours(&capture.view) > 50, "{view}: not a blank frame");
        assert_ne!(capture.view, first.view, "{view}: not the plain capture");
    }
    // ...for that capture only: the next plain capture is the scene again.
    let after = game.capture(json!({}));
    assert!(after.poll["frame"].as_u64().unwrap() > frame);
    assert!(colours(&after.view) > 1000);

    // A camera capture borrows the camera for one frame and puts every camera back.
    let cameras = |game: &Game| {
        let mut rows: Vec<(u64, i64, bool)> = game.ok("cameras", json!({}))["cameras"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["entity"].as_u64().unwrap(),
                    row["order"].as_i64().unwrap(),
                    row["active"].as_bool().unwrap(),
                )
            })
            .collect();
        rows.sort();
        rows
    };
    let before = cameras(&game);
    let main = game.ok("cameras", json!({}))["cameras"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == json!("main_camera"))
        .and_then(|row| row["entity"].as_u64())
        .expect("main_camera");
    let through = game.capture(json!({"camera": main}));
    assert!(colours(&through.view) > 1000);
    assert_eq!(cameras(&game), before, "the cameras are put back");

    // Arbitrary-transform `view` capture: renders from a temporary 3D camera, projects
    // entities from that viewpoint, and despawns the temporary camera afterwards.
    let from_view = game.capture(json!({
        "view": {
            "position": [0.0, 6.0, 6.0],
            "look_at": [0.0, 0.5, 0.0],
            "fov_deg": 55.0,
        }
    }));
    assert!(colours(&from_view.view) > 1000, "view capture rendered the scene");
    assert_ne!(from_view.view, first.view, "view capture shows a different viewpoint");
    let view_entities = from_view.poll["entities"].as_array().expect("view entities table");
    assert!(
        view_entities.iter().any(|row| row["name"] == json!("red_cube")),
        "red_cube projected from the view camera: {view_entities:?}"
    );
    assert_eq!(cameras(&game), before, "the temporary view camera was despawned");

    // Marks: numbered boxes on the served view, the file on disk clean.
    let marked = game.capture(json!({"marks": true}));
    let marks = marked.poll["marks"].as_array().expect("a marks table");
    assert!(
        marks.iter().any(|mark| mark["name"] == json!("red_cube")),
        "{marks:?}"
    );
    assert_ne!(marked.view, marked.disk, "the boxes are on the view");
    assert!(colours(&marked.disk) > 1000);
}

/// The ids view on the canonical example: every pixel names what is drawn there — the red
/// cube's centre names the red cube, nothing is unidentified, each row's pixels sit in its
/// box — the file is 16-bit rows and the agent is served false colour; and the game is put
/// back: the cameras as they were, the next plain capture the same scene as before.
#[test]
#[ignore = "needs a Vulkan device (lavapipe in CI)"]
fn the_ids_view_names_every_pixel() {
    let game = launch("headless", "--render");
    // Sorted: the listing follows the query, whose order changes with archetypes.
    let cameras = |game: &Game| {
        let mut rows = game.ok("cameras", json!({}))["cameras"]
            .as_array()
            .unwrap()
            .clone();
        rows.sort_by_key(|row| row["entity"].as_u64());
        rows
    };
    let cameras_before = cameras(&game);
    let plain = game.capture(json!({}));
    let ids = game.capture(json!({"debug_views": ["ids"]}));
    assert_eq!(ids.poll["debug_view"], json!("ids"), "{}", ids.poll);
    let table = &ids.poll["ids"];
    assert_eq!(table["unidentified_pixels"], json!(0), "{table}");
    let rows = table["rows"].as_array().expect("the rows");
    let png = std::fs::read(ids.poll["path"].as_str().unwrap()).unwrap();
    let grey = image::load_from_memory(&png).unwrap();
    let image::DynamicImage::ImageLuma16(grey) = grey else {
        panic!("the file is 16-bit grey: {:?}", grey.color());
    };
    let entities = plain.poll["entities"].as_array().unwrap();
    for name in ["red_cube", "metal_sphere", "green_torus"] {
        let row = entities
            .iter()
            .find(|row| row["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} in {entities:?}"));
        let [x, y] = [0, 1].map(|i| row["center"][i].as_u64().unwrap() as u32);
        let v = grey.get_pixel(x, y).0[0];
        assert!(v > 0 && usize::from(v) <= rows.len(), "{name}: row {v}");
        let named = &rows[usize::from(v) - 1];
        assert_eq!(
            named["entity"], row["entity"],
            "{name} at its centre: {named}"
        );
        // Its pixels in its projected box.
        let bound: Vec<i64> = (0..4)
            .map(|i| row["bounding_box"][i].as_i64().unwrap())
            .collect();
        let tight: Vec<i64> = (0..4).map(|i| named["box"][i].as_i64().unwrap()).collect();
        assert!(
            tight[0] >= bound[0] - 2
                && tight[1] >= bound[1] - 2
                && tight[0] + tight[2] <= bound[0] + bound[2] + 2
                && tight[1] + tight[3] <= bound[1] + bound[3] + 2,
            "{name}: pixels {tight:?} in its box {bound:?}"
        );
    }
    assert!(
        rows.iter().any(|row| row["ui"] == json!(true)),
        "the example's button, painted from its rect: {rows:?}"
    );
    // Served in false colour: the rows' colours, not near-black grey.
    assert!(colours(&ids.view) >= 6, "false colour");
    assert_ne!(ids.view, ids.disk);

    // The game as it was.
    assert_eq!(cameras(&game), cameras_before);
    let after = game.capture(json!({}));
    let differ = plain
        .view
        .pixels()
        .zip(after.view.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        differ * 1000 < (plain.view.width() * plain.view.height()) as usize,
        "the materials are back: {differ} pixels differ from the capture before"
    );
}

/// The physics view on a real Avian3D game: the collider gizmos are in the physics capture
/// (the game's cyan), and gone from the plain capture after it.
#[test]
#[ignore = "needs a Vulkan device (lavapipe in CI)"]
fn the_physics_view_draws_the_colliders_for_one_capture() {
    let game = launch("physics_3d", "--offscreen");
    let cyan = [51, 242, 255];
    let physics = game.capture(json!({"debug_views": ["physics"]}));
    let outlined = count_near(&physics.view, cyan, 40);
    assert!(outlined > 500, "collider gizmos drawn: {outlined} cyan px");
    let plain = game.capture(json!({}));
    assert_eq!(
        count_near(&plain.view, cyan, 40),
        0,
        "and only for that capture"
    );
}

/// On-demand offscreen rendering (default for offscreen hosts): before any screenshot is
/// requested, zero render frames are drawn while `ui_tree`, `cameras`, and `entities_on_screen`
/// keep working normally; taking a screenshot wakes the renderer, draws the full scene, and
/// returns to sleep after the grace window; a subsequent capture wakes it cleanly again.
#[test]
#[ignore = "needs a Vulkan device (lavapipe in CI)"]
fn on_demand_rendering_sleeps_between_captures() {
    let game = launch("headless", "--render");

    // Let the main loop tick without taking a screenshot: on-demand rendering must stay asleep.
    std::thread::sleep(Duration::from_millis(400));
    let info = game.ok("client_info", json!({}));
    assert_eq!(info["render_on_demand"], json!(true), "{info}");
    assert_eq!(
        info["render_frames_drawn"],
        json!(0),
        "no frames drawn before the first screenshot: {info}"
    );

    // Non-screenshot tools still see active cameras, laid-out UI, and projected entities.
    let ui = game.ok("ui_tree", json!({}));
    assert!(
        ui["nodes"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|n| n["text"] == json!("Play"))),
        "ui_tree works while renderer sleeps: {ui}"
    );
    let cams = game.ok("cameras", json!({}));
    assert!(
        cams["cameras"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|c| c["name"] == json!("main_camera") && c["active"] == json!(true))),
        "main-world Camera::is_active stays true while sleeping: {cams}"
    );
    let eos = game.ok("entities_on_screen", json!({}));
    assert!(
        eos["entities"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|e| e["name"] == json!("red_cube"))),
        "entities_on_screen works while renderer sleeps: {eos}"
    );
    assert_eq!(
        game.ok("client_info", json!({}))["render_frames_drawn"],
        json!(0),
        "text-only tools do not wake the renderer"
    );

    // First screenshot wakes the renderer, compiles pipelines, and draws the full scene.
    let first = game.capture(json!({}));
    assert!(colours(&first.view) > 1000, "woke up and rendered the scene");
    let after_first = game.ok("client_info", json!({}))["render_frames_drawn"]
        .as_u64()
        .unwrap();
    assert!(after_first > 0, "at least one frame drawn for capture");

    // Wait past ON_DEMAND_GRACE_FRAMES, then confirm the renderer went back to sleep.
    std::thread::sleep(Duration::from_millis(350));
    let settled = game.ok("client_info", json!({}))["render_frames_drawn"]
        .as_u64()
        .unwrap();
    std::thread::sleep(Duration::from_millis(450));
    let later = game.ok("client_info", json!({}))["render_frames_drawn"]
        .as_u64()
        .unwrap();
    assert_eq!(
        later, settled,
        "renderer returned to sleep after capture (settled={settled}, later={later})"
    );

    // A second capture from an arbitrary `view` wakes the renderer cleanly again.
    let second = game.capture(json!({
        "view": {
            "position": [0.0, 6.0, 6.0],
            "look_at": [0.0, 0.5, 0.0],
            "fov_deg": 55.0,
        }
    }));
    assert!(colours(&second.view) > 1000, "second wake rendered the view");
    assert_ne!(second.view, first.view, "second capture shows the new view");
    let after_second = game.ok("client_info", json!({}))["render_frames_drawn"]
        .as_u64()
        .unwrap();
    assert!(after_second > settled, "woke up to render the second capture");
}
