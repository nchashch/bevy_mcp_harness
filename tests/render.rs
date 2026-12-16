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
    brp: String,
    client: reqwest::blocking::Client,
}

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
    let (brp, mcp) = (free_port(), free_port());
    let child = Command::new(example_binary(name))
        .args([
            mode,
            "--brp-port",
            &brp.to_string(),
            "--mcp-port",
            &mcp.to_string(),
        ])
        .current_dir(std::env::temp_dir())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the example starts");
    let deadline = Instant::now() + Duration::from_secs(120);
    while std::net::TcpStream::connect(("127.0.0.1", brp)).is_err() {
        assert!(Instant::now() < deadline, "{name}: BRP never listened");
        std::thread::sleep(Duration::from_millis(50));
    }
    Game {
        child,
        brp: format!("http://127.0.0.1:{brp}"),
        client: reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap(),
    }
}

/// A served capture: the poll's answer and its image.
struct Capture {
    poll: Value,
    view: image::RgbImage,
    disk: image::RgbImage,
}

impl Game {
    fn call(&self, method: &str, params: Value) -> Result<Value, Value> {
        let response: Value = self
            .client
            .post(&self.brp)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .and_then(|response| response.json())
            .unwrap_or_else(|error| panic!("{method}: {error}"));
        match response.get("result") {
            Some(result) => Ok(result.clone()),
            None => Err(response["error"].clone()),
        }
    }

    fn ok(&self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    /// Requests a capture and polls it until it is served (lavapipe draws a frame in tens of
    /// milliseconds to seconds; a cold pipeline cache, more).
    fn capture(&self, params: Value) -> Capture {
        let started = self.ok("game/screenshot", params);
        let path = started["path"].as_str().expect("a capture path").to_owned();
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let poll = self.ok(
                "game/screenshot/get",
                json!({"path": path, "refresh": true}),
            );
            if poll["ready"] == json!(true) {
                let png = base64::engine::general_purpose::STANDARD
                    .decode(poll["png_base64"].as_str().expect("an image"))
                    .unwrap();
                return Capture {
                    view: image::load_from_memory(&png).unwrap().to_rgb8(),
                    disk: image::open(&path).unwrap().to_rgb8(),
                    poll,
                };
            }
            assert!(Instant::now() < deadline, "{path} never served: {poll}");
            std::thread::sleep(Duration::from_millis(100));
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

    // Asked for the moment BRP answers: the capture waits for the renderer (one taken at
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
        let capture = game.capture(json!({"debug_view": view}));
        assert!(colours(&capture.view) > 50, "{view}: not a blank frame");
        assert_ne!(capture.view, first.view, "{view}: not the plain capture");
    }
    // ...for that capture only: the next plain capture is the scene again.
    let after = game.capture(json!({}));
    assert!(after.poll["frame"].as_u64().unwrap() > frame);
    assert!(colours(&after.view) > 1000);

    // A camera capture borrows the camera for one frame and puts every camera back.
    let cameras = |game: &Game| {
        let mut rows: Vec<(u64, i64, bool)> = game.ok("game/cameras", json!({}))["cameras"]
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
    let main = game.ok("game/cameras", json!({}))["cameras"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == json!("main_camera"))
        .and_then(|row| row["entity"].as_u64())
        .expect("main_camera");
    let through = game.capture(json!({"camera": main}));
    assert!(colours(&through.view) > 1000);
    assert_eq!(cameras(&game), before, "the cameras are put back");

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

/// The physics view on a real Avian3D game: the collider gizmos are in the physics capture
/// (the game's cyan), and gone from the plain capture after it.
#[test]
#[ignore = "needs a Vulkan device (lavapipe in CI)"]
fn the_physics_view_draws_the_colliders_for_one_capture() {
    let game = launch("physics_3d", "--offscreen");
    let cyan = [51, 242, 255];
    let physics = game.capture(json!({"debug_view": "physics"}));
    let outlined = count_near(&physics.view, cyan, 40);
    assert!(outlined > 500, "collider gizmos drawn: {outlined} cyan px");
    let plain = game.capture(json!({}));
    assert_eq!(
        count_near(&plain.view, cyan, 40),
        0,
        "and only for that capture"
    );
}
