//! Fuzzing and robustness-test glue (feature `fuzzing`; `#[doc(hidden)]`, **not covered by
//! semver**). The harness's network surface is one listener, MCP (tool arguments, validated in
//! `mcp/`, behind a bearer token), whose tools call the harness's methods (`game/*`, handlers
//! with `&mut World`, ADR 0020) with what the agent sent. It is localhost-only, and a panic in
//! a method takes the whole app down (`Entity::from_bits` on a caller's id did). So every
//! input is treated as hostile, and this module is the in-process entry point the fuzz
//! targets (`testing/fuzz/`), the robustness tests (`tests/`) and the seed replay share:
//!
//! - [`BrpHarness`]: a render-less app with the real plugin internals (`crate::install`:
//!   same methods, same registry, same headless machinery; no listener), a small scene
//!   (3D camera, a named entity, a clickable UI button), and [`BrpHarness::call`], which runs a
//!   registered method exactly as the dispatch does (`crate::dispatch::run`).
//! - [`brp_target`] / [`pure_target`] / [`mcp_target`]: the three fuzz entry points, each
//!   checking its invariants with `assert!` (a fuzzer reports a panic as a finding). The MCP
//!   one serves the app on a loopback port and drives the listener over HTTP.
//! - Thin `pub` wrappers over the crate-internal parsers and validators.

use std::cell::RefCell;
use std::path::PathBuf;

use arbitrary::{Result as ArbResult, Unstructured};
use bevy::prelude::*;
use serde_json::{Map, Value, json};

use crate::MethodError;

use crate::{McpHarnessConfig, OffscreenMode};

// ---------------------------------------------------------------------------
// The in-process app
// ---------------------------------------------------------------------------

/// A render-less host with the harness installed and its methods callable in-process.
pub struct BrpHarness {
    app: App,
    methods: Vec<String>,
    screenshots_dir: PathBuf,
}

/// The method prefix the glue installs (the default).
pub const PREFIX: &str = "game";

/// The capture the screenshots directory is seeded with, so `screenshot/get` crops and
/// downscales a real PNG (no_render can't capture one).
pub const SEED_CAPTURE: &str = "1000-seed.png";

#[derive(Component)]
struct FuzzButton;

// `Interaction` is the harness's default clickable convention (deprecated upstream in favor
// of picking's `Hovered`/`Pressed`, which this scene doesn't need).
#[allow(deprecated)]
fn spawn_scene(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 2.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
        Name::new("fuzz_camera"),
    ));
    // A mesh (so it gets an `Aabb` and `entities_on_screen` projects it) at the origin, which
    // the camera looks at: its projection is centered in the 1280×800 frame.
    commands.spawn((
        Name::new("fuzz_cube"),
        Mesh3d(meshes.add(Cuboid::default())),
        Transform::default(),
    ));
    commands
        .spawn(Node {
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        })
        .with_children(|root| {
            root.spawn((
                FuzzButton,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(560.0),
                    top: Val::Px(360.0),
                    width: Val::Px(160.0),
                    height: Val::Px(80.0),
                    ..default()
                },
                Interaction::default(),
            ))
            .with_children(|button| {
                button.spawn(Text::new("Play"));
            });
        });
}

/// A small real PNG (gradient), the same shape `game/screenshot` writes.
pub fn test_png(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x * 7) as u8, (y * 11) as u8, ((x + y) * 3) as u8])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encoding a PNG into memory cannot fail");
    out.into_inner()
}

/// A fresh per-process screenshots directory, seeded with [`SEED_CAPTURE`].
fn fresh_screenshots_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static PRUNE: std::sync::Once = std::sync::Once::new();
    let base = std::env::temp_dir().join("bevy_mcp_harness_fuzz");
    PRUNE.call_once(|| prune_dead_processes_dirs(&base));
    let dir = base.join(format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir is writable");
    std::fs::write(dir.join(SEED_CAPTURE), test_png(64, 48)).expect("temp dir is writable");
    dir
}

/// Removes the directories [`fresh_screenshots_dir`] made for processes that have exited
/// (named `<pid>-<n>`; Linux, where `/proc/<pid>` says whether one is alive). AFL++ runs
/// each input in a new process, and each left its directory behind: ~10 000 inputs into a
/// campaign the temp dir's quota ran out, creating the next one panicked, and the mcp
/// target's hook turned that into an abort — four nightly "crashes" that were the harness's.
fn prune_dead_processes_dirs(base: &std::path::Path) {
    if !std::path::Path::new("/proc/self").exists() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let me = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|name| name.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok());
        if let Some(pid) = pid
            && pid != me
            && !std::path::Path::new(&format!("/proc/{pid}")).exists()
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The render-less host composition of `examples/headless.rs` (UI layout and picking are
/// render-free), without the harness.
fn render_less_app() -> App {
    let mut app = App::new();
    app.add_plugins((
        bevy::app::TaskPoolPlugin::default(),
        bevy::diagnostic::FrameCountPlugin,
        bevy::time::TimePlugin,
        bevy::transform::TransformPlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..default()
        },
        bevy::asset::AssetPlugin::default(),
        bevy::text::TextPlugin,
        bevy::ui::UiPlugin,
        bevy::input::InputPlugin,
        bevy::picking::PickingPlugin,
        bevy::picking::input::PointerInputPlugin,
        bevy::picking::InteractionPlugin,
    ));
    // `UiPlugin`'s image sizing reads `Assets<TextureAtlasLayout>`; render-side plugins
    // normally register it.
    app.init_asset::<bevy::image::TextureAtlasLayout>();
    app
}

fn harness_config(screenshots_dir: &std::path::Path) -> McpHarnessConfig {
    McpHarnessConfig {
        offscreen: OffscreenMode::Owned(crate::DEFAULT_OFFSCREEN_SIZE),
        no_render: true,
        // The run's files beside the seeded capture, which is served from the same directory.
        run_dir: Some(screenshots_dir.to_owned()),
        screenshots_dir: Some(screenshots_dir.to_owned()),
        ..Default::default()
    }
}

/// The bearer token the served app's MCP listener requires.
pub const SERVED_TOKEN: &str = "served-app-test-token";

/// A served app: its methods callable in-process from any thread (the way the MCP server
/// calls them), for tests that check a tool's effect or reset state between inputs.
#[derive(Clone)]
pub struct ServedApp {
    sender: crate::dispatch::RequestSender,
}

impl ServedApp {
    /// Calls a method and waits for its answer (at most 20 s: a frame answers it).
    pub fn call(&self, method: &str, params: Value) -> Result<Value, MethodError> {
        let answer = self.sender.send(method, Some(params));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match answer.try_recv() {
                Ok(result) => return result,
                Err(async_channel::TryRecvError::Closed) => {
                    return Err(MethodError::internal("the served app stopped"));
                }
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "{method}: no answer within 20 s"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
    }
}

/// Runs the same app as [`BrpHarness`], but served: the full [`crate::BevyMcpHarnessPlugin`]
/// with its MCP listener on the given loopback port (token [`SERVED_TOKEN`]), frames at
/// ~60 Hz, on its own thread for the rest of the process. For tests that attack the listener
/// itself.
pub fn spawn_server(mcp_port: u16) -> ServedApp {
    spawn_server_at(mcp_port, std::time::Duration::from_millis(16))
}

/// [`spawn_server`] with a given wait between frames (the MCP fuzz target runs 1 ms frames:
/// every method call waits for a frame).
fn spawn_server_at(mcp_port: u16, frame: std::time::Duration) -> ServedApp {
    let (handle, handed) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("fuzz-served-app".into())
        .spawn(move || {
            let screenshots_dir = fresh_screenshots_dir();
            let mut app = render_less_app();
            app.add_plugins((
                bevy::app::ScheduleRunnerPlugin::run_loop(frame),
                crate::BevyMcpHarnessPlugin {
                    config: McpHarnessConfig {
                        mcp_port,
                        // The caller connects to the port it chose: never another game's.
                        mcp_port_exact: true,
                        mcp_listener: true,
                        auth: crate::McpAuth::Fixed(SERVED_TOKEN.to_owned()),
                        state_snapshot: Some(std::sync::Arc::new(served_snapshot)),
                        app_name: Some("served_app".to_owned()),
                        ..harness_config(&screenshots_dir)
                    },
                },
            ));
            app.add_systems(Startup, spawn_scene);
            app.init_resource::<ServedStats>();
            app.add_systems(Update, count_served_stats);
            let sender = app
                .world()
                .resource::<crate::dispatch::RequestSender>()
                .clone();
            let _ = handle.send(ServedApp { sender });
            app.run();
        })
        .expect("spawning the app thread");
    handed.recv().expect("the served app's request channel")
}

/// What the served app's game logic did, for tests checking a tool's *effect*: presses of the
/// Play button the classic way (`Changed<Interaction>` reading `Pressed`), and game-clock
/// seconds spent with W held (zero while paused; exact under `step_frames`).
#[derive(Resource, Default)]
struct ServedStats {
    play_presses: u32,
    w_held_secs: f64,
}

#[expect(
    deprecated,
    reason = "the classic Interaction button pattern is what is under test"
)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn count_served_stats(
    buttons: Query<&Interaction, (With<FuzzButton>, Changed<Interaction>)>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut stats: ResMut<ServedStats>,
) {
    stats.play_presses += buttons
        .iter()
        .filter(|i| **i == Interaction::Pressed)
        .count() as u32;
    if keys.pressed(KeyCode::KeyW) {
        stats.w_held_secs += time.delta_secs_f64();
    }
}

fn served_snapshot(world: &mut World) -> serde_json::Value {
    let stats = world.resource::<ServedStats>();
    serde_json::json!({"play_presses": stats.play_presses, "w_held_secs": stats.w_held_secs})
}

impl Default for BrpHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl BrpHarness {
    /// Boots the app (three frames, so layout, picking and the camera shim have run).
    pub fn new() -> Self {
        let screenshots_dir = fresh_screenshots_dir();
        let mut app = render_less_app();
        crate::install(&mut app, &harness_config(&screenshots_dir));
        app.add_systems(Startup, spawn_scene);
        for _ in 0..3 {
            app.update();
        }

        let methods: Vec<String> = app
            .world()
            .resource::<crate::dispatch::HarnessMethods>()
            .names()
            .into_iter()
            .filter(|name| name.starts_with(&format!("{PREFIX}/")))
            .collect();
        Self {
            app,
            methods,
            screenshots_dir,
        }
    }

    /// The harness's own methods (`game/*`), sorted.
    pub fn methods(&self) -> &[String] {
        &self.methods
    }

    /// Where `game/screenshot/get` reads captures from.
    pub fn screenshots_dir(&self) -> &std::path::Path {
        &self.screenshots_dir
    }

    /// Runs a registered method the way the dispatch does, without a frame in between.
    pub fn call(&mut self, method: &str, params: Option<Value>) -> Result<Value, MethodError> {
        crate::dispatch::run(self.app.world_mut(), method, params)
    }

    /// The seeded capture's path, as `game/screenshot` returns paths.
    pub fn seed_path(&self) -> String {
        self.screenshots_dir
            .join(SEED_CAPTURE)
            .display()
            .to_string()
    }

    /// Stands in for a finished `game/screenshot` call with these params (no_render can't
    /// capture): validates `crop`/`max_dimension` exactly as the method does, then records
    /// the seeded capture as the last request, so `game/screenshot/get` serves that view.
    pub fn stage_capture(&mut self, params: Option<&Value>) -> Result<(), MethodError> {
        let (crop, max_dimension) = crate::brp::parse_view_params(params)?;
        self.app
            .world_mut()
            .insert_resource(crate::brp::LastCaptureParams {
                path: self.screenshots_dir.join(SEED_CAPTURE),
                crop,
                max_dimension,
                ..Default::default()
            });
        Ok(())
    }

    /// One frame.
    pub fn update(&mut self) {
        self.app.update();
    }

    pub fn world(&self) -> &World {
        self.app.world()
    }

    pub fn world_mut(&mut self) -> &mut World {
        self.app.world_mut()
    }

    /// Releases every mocked input and forgets per-agent read state, so one fuzz input
    /// can't leak held keys or unchanged-suppression into the next (libFuzzer reproduces a
    /// finding in a fresh process).
    pub fn reset(&mut self) {
        // A running step first: its script would press keys again after the releases below.
        if let Err(err) = self.call(&format!("{PREFIX}/time"), Some(json!({"action": "resume"}))) {
            panic!("time resume failed: {}", err.message);
        }
        // Each device's own reset form (keyboard: a flag; mouse and gamepad: an input kind).
        for (device, params) in [
            ("keyboard", json!({"reset": true})),
            ("mouse", json!({"input": "reset"})),
            ("gamepad", json!({"input": "reset"})),
        ] {
            if let Err(err) = self.call(&format!("{PREFIX}/{device}"), Some(params)) {
                panic!("{device} reset failed: {}", err.message);
            }
        }
        let world = self.app.world_mut();
        world.insert_resource(crate::brp::LastServedCapture::default());
        world.insert_resource(crate::brp::LastUiDump::default());
        world.insert_resource(crate::brp::LogCursors::default());
        world.remove_resource::<crate::brp::LastCaptureParams>();
        // An exit the input asked for, and taps waiting for their release.
        world.remove_resource::<crate::brp::PendingExit>();
        world.insert_resource(crate::brp::PendingTaps::default());
        self.app.update();
        self.app.update();
    }
}

/// Every error a harness method may answer with: a JSON-RPC code and a message. A handler
/// inventing a code (or an empty message) is a contract break the targets report.
pub fn assert_wellformed_error(method: &str, err: &MethodError) {
    let known = [
        MethodError::INVALID_PARAMS,
        MethodError::INTERNAL_ERROR,
        MethodError::METHOD_NOT_FOUND,
    ];
    assert!(
        known.contains(&err.code),
        "{method}: unexpected error code {} ({})",
        err.code,
        err.message
    );
    assert!(
        !err.message.trim().is_empty(),
        "{method}: empty error message"
    );
}

// ---------------------------------------------------------------------------
// Structured JSON generation from fuzz bytes
// ---------------------------------------------------------------------------

/// Parameter names the handlers read — a fuzzer guessing them byte by byte would rarely get
/// past "unknown key" paths.
pub const PARAM_KEYS: &[&str] = &[
    "key",
    "pressed",
    "reset",
    "input",
    "button",
    "axis",
    "value",
    "x",
    "y",
    "dx",
    "dy",
    "unit",
    "camera",
    "crop",
    "max_dimension",
    "label",
    "path",
    "refresh",
    "debug_view",
    "debug_views",
    "text_contains",
    "clickable_only",
    "calls",
    "method",
    "params",
    "entities",
    "name",
];

/// String values the handlers branch on, plus path and id shapes that once mattered.
pub const PARAM_STRINGS: &[&str] = &[
    "KeyW",
    "KeyA",
    "Space",
    "ShiftLeft",
    "Enter",
    "Digit1",
    "Escape",
    "Left",
    "Right",
    "Middle",
    "Back",
    "Forward",
    "South",
    "East",
    "LeftTrigger2",
    "LeftStickX",
    "RightStickY",
    "move_to",
    "move",
    "button",
    "scroll",
    "line",
    "pixel",
    "depth",
    "normals",
    "wireframe",
    "physics",
    "motion_vectors",
    "deferred",
    "game/screenshot",
    "game/keyboard",
    "game/ui",
    "game/mouse",
    "world.query",
    "..",
    "../escape.png",
    "/etc/passwd",
    "a/b",
    "",
    " ",
    "1000-seed.png",
    "/tmp/bevy_mcp_harness_fuzz/",
    "4294967295",
    "18446744069414584320",
    "Play",
    "play",
    "\u{0}",
    "é",
];

/// Numbers at the edges the handlers convert: entity bits, `u32` casts, `f32` ranges.
pub const PARAM_NUMBERS: &[f64] = &[
    0.0,
    1.0,
    -1.0,
    0.5,
    -0.0,
    2.0,
    64.0,
    640.0,
    4096.0,
    4097.0,
    65535.0,
    4294967295.0,
    4294967296.0,
    9007199254740993.0,
    1e308,
    -1e308,
    1e-300,
    f32::MAX as f64,
    3.5e38,
];

/// One JSON value, biased towards what the handlers parse. `depth` bounds nesting.
pub fn arbitrary_value(u: &mut Unstructured, depth: u32) -> ArbResult<Value> {
    let tag = if depth == 0 {
        u.int_in_range(0..=4)?
    } else {
        u.int_in_range(0..=8)?
    };
    Ok(match tag {
        0 => Value::Null,
        1 => Value::Bool(u.arbitrary()?),
        2 => arbitrary_number(u)?,
        3 => Value::String((*u.choose(PARAM_STRINGS)?).to_owned()),
        4 => Value::String(u.arbitrary::<String>()?),
        5 | 6 => Value::Object(arbitrary_object(u, depth - 1)?),
        7 => {
            let len = u.int_in_range(0..=5)?;
            Value::Array(
                (0..len)
                    .map(|_| arbitrary_value(u, depth - 1))
                    .collect::<ArbResult<_>>()?,
            )
        }
        // A four-number array: the crop shape.
        _ => Value::Array(
            (0..4)
                .map(|_| arbitrary_number(u))
                .collect::<ArbResult<_>>()?,
        ),
    })
}

fn arbitrary_number(u: &mut Unstructured) -> ArbResult<Value> {
    Ok(match u.int_in_range(0..=4)? {
        0 => json!(u.choose(PARAM_NUMBERS)?),
        1 => json!(u.arbitrary::<u64>()?),
        2 => json!(u.arbitrary::<i64>()?),
        3 => json!(u.int_in_range(0u32..=2000)?),
        // Non-finite floats have no JSON form; serde_json turns them into null.
        _ => json!(u.arbitrary::<f64>()?),
    })
}

/// A JSON object with keys mostly from [`PARAM_KEYS`].
pub fn arbitrary_object(u: &mut Unstructured, depth: u32) -> ArbResult<Map<String, Value>> {
    let len = u.int_in_range(0..=5)?;
    let mut map = Map::new();
    for _ in 0..len {
        let key = if u.ratio(7, 8)? {
            (*u.choose(PARAM_KEYS)?).to_owned()
        } else {
            u.arbitrary::<String>()?
        };
        map.insert(key, arbitrary_value(u, depth)?);
    }
    Ok(map)
}

/// A method's params: mostly an object, sometimes absent or another JSON type.
pub fn arbitrary_params(u: &mut Unstructured) -> ArbResult<Option<Value>> {
    Ok(match u.int_in_range(0..=9)? {
        0 => None,
        1 => Some(arbitrary_value(u, 2)?),
        _ => Some(Value::Object(arbitrary_object(u, 2)?)),
    })
}

// ---------------------------------------------------------------------------
// Fuzz targets
// ---------------------------------------------------------------------------

thread_local! {
    static HARNESS: RefCell<Option<BrpHarness>> = const { RefCell::new(None) };
}

/// Runs `f` on this thread's harness, booting it on first use.
pub fn with_harness<R>(f: impl FnOnce(&mut BrpHarness) -> R) -> R {
    HARNESS.with(|cell| {
        let mut slot = cell.borrow_mut();
        f(slot.get_or_insert_with(BrpHarness::new))
    })
}

/// The BRP target: up to 8 calls to the harness's methods with fuzzer-chosen params (and
/// frames between some of them), then a reset. The first byte picks the params encoding:
/// even → structured ([`arbitrary_params`]); odd → the rest of the input is a JSON text, sent
/// to every method once (libFuzzer's dictionary and the committed seeds speak JSON).
///
/// Invariants: no handler panics; every error is [`assert_wellformed_error`]; the app keeps
/// updating; after the reset no mocked key or button is held.
pub fn brp_target(data: &[u8]) {
    log_panics();
    with_harness(|harness| {
        let methods = harness.methods().to_vec();
        match data.split_first() {
            Some((mode, json_text)) if mode % 2 == 1 => {
                let Ok(params) = serde_json::from_slice::<Value>(json_text) else {
                    return;
                };
                for method in &methods {
                    if let Err(err) = harness.call(method, Some(params.clone())) {
                        assert_wellformed_error(method, &err);
                    }
                    harness.update();
                }
            }
            _ => {
                let mut u = Unstructured::new(data.get(1..).unwrap_or_default());
                for _ in 0..8 {
                    if u.is_empty() {
                        break;
                    }
                    let Ok(method) = (if u.ratio(15, 16).unwrap_or(true) {
                        u.choose(&methods).cloned()
                    } else {
                        u.arbitrary::<String>().map(|s| format!("{PREFIX}/{s}"))
                    }) else {
                        break;
                    };
                    let Ok(params) = arbitrary_params(&mut u) else {
                        break;
                    };
                    // Sometimes stage a capture with these params first, so the following
                    // `screenshot/get` crops/downscales a real PNG the fuzzer shaped.
                    if method.ends_with("/screenshot/get")
                        && u.ratio(1, 2).unwrap_or(false)
                        && let Err(err) = harness.stage_capture(params.as_ref())
                    {
                        assert_wellformed_error("stage_capture", &err);
                    }
                    if let Err(err) = harness.call(&method, params) {
                        assert_wellformed_error(&method, &err);
                    }
                    if u.arbitrary::<bool>().unwrap_or(true) {
                        harness.update();
                    }
                }
            }
        }
        harness.reset();
        let world = harness.world();
        assert_eq!(
            world
                .resource::<ButtonInput<KeyCode>>()
                .get_pressed()
                .count(),
            0,
            "reset left keys held"
        );
        assert_eq!(
            world
                .resource::<ButtonInput<MouseButton>>()
                .get_pressed()
                .count(),
            0,
            "reset left mouse buttons held"
        );
    });
}

// ---------------------------------------------------------------------------
// The MCP target: the served app over loopback HTTP
// ---------------------------------------------------------------------------

/// The served app the MCP target drives: one per process, with one MCP session that has
/// every tool group listed.
struct McpFuzz {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    mcp: String,
    app: ServedApp,
    session: String,
    tools: Vec<String>,
    next_id: std::sync::atomic::AtomicU64,
}

/// How long one MCP request may take before the target reports a hang. The tools'
/// own waits are capped first ([`cap_waits`]), so nothing legitimate comes near it.
const MCP_FUZZ_REQUEST: std::time::Duration = std::time::Duration::from_secs(20);

/// The environment variable naming a file every panic in a fuzz target is appended to.
pub const PANIC_LOG_VAR: &str = "BEVY_MCP_HARNESS_FUZZ_PANIC_LOG";

/// Appends every panic — any thread's: message, location, thread, backtrace — to the file
/// [`PANIC_LOG_VAR`] names, then runs the previous hook. AFL++ (test-fuzz) discards a
/// target's stderr, so four nightly crashes of the mcp target were recorded as `sig:06` and
/// nothing else, and none reproduced alone; the nightly points this into its sealed logs.
/// Installed once, by the first call of any target; a no-op without the variable.
fn log_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(path) = std::env::var_os(PANIC_LOG_VAR) else {
            return;
        };
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            use std::io::Write;
            let thread = std::thread::current();
            let entry = format!(
                "=== panic, pid {}, thread {}, unix ms {}\n{info}\n{}\n",
                std::process::id(),
                thread.name().unwrap_or("<unnamed>"),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |time| time.as_millis()),
                std::backtrace::Backtrace::force_capture(),
            );
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = file.write_all(entry.as_bytes());
            }
            previous(info);
        }));
    });
}

impl McpFuzz {
    fn get() -> &'static McpFuzz {
        static FUZZ: std::sync::OnceLock<McpFuzz> = std::sync::OnceLock::new();
        FUZZ.get_or_init(McpFuzz::start)
    }

    fn start() -> McpFuzz {
        // A panic on any thread is a finding: the app's (a method), rmcp's tasks (an MCP
        // handler) or this one. Panics off the fuzzer's thread would otherwise only end that
        // thread or task, and the fuzzer would never see them.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            std::process::abort();
        }));
        let free_port = || {
            std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|listener| listener.local_addr())
                .map(|address| address.port())
                .expect("a free loopback port")
        };
        let mcp_port = free_port();
        let app = spawn_server_at(mcp_port, std::time::Duration::from_millis(1));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a tokio runtime");
        let client = reqwest::Client::builder()
            .timeout(MCP_FUZZ_REQUEST)
            .build()
            .expect("an HTTP client");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::net::TcpStream::connect(("127.0.0.1", mcp_port)).is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "port {mcp_port} never listened"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut fuzz = McpFuzz {
            runtime,
            client,
            mcp: format!("http://127.0.0.1:{mcp_port}/mcp"),
            app,
            session: String::new(),
            tools: Vec::new(),
            next_id: std::sync::atomic::AtomicU64::new(1),
        };
        let (status, headers, _) = fuzz.post_mcp(
            None,
            serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                           "clientInfo": {"name": "fuzz", "version": "0"}}}))
            .unwrap(),
        );
        assert!(status.is_success(), "initialize: {status}");
        fuzz.session = headers
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .expect("a session id")
            .to_owned();
        fuzz.post_mcp(
            None,
            serde_json::to_vec(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .unwrap(),
        );
        let identified = fuzz.call_tool("identify", &json!({"model": "none", "harness": "fuzz"}));
        assert_eq!(
            identified["result"]["isError"],
            json!(false),
            "{identified}"
        );
        let enabled = fuzz.call_tool("enable_tools", &json!({"groups": ["all"]}));
        assert_eq!(enabled["result"]["isError"], json!(false), "{enabled}");
        let listed = fuzz.request("tools/list", json!({}));
        fuzz.tools = listed["result"]["tools"]
            .as_array()
            .expect("a tool list")
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            // `exit_game` would end the served app every later input needs; the network
            // tests cover it on an app of its own.
            .filter(|name| name != "exit_game")
            .collect();
        fuzz
    }

    /// Posts `body` to the MCP endpoint with the token and the session (unless `headers`
    /// replaces the defaults). Returns status, headers and body; a transport failure or a
    /// timeout is a finding.
    fn post_mcp(
        &self,
        headers: Option<Vec<(String, Vec<u8>)>>,
        body: Vec<u8>,
    ) -> (reqwest::StatusCode, reqwest::header::HeaderMap, String) {
        let mut request = self.client.post(&self.mcp).body(body);
        match headers {
            Some(headers) => {
                for (name, value) in headers {
                    if let (Ok(name), Ok(value)) = (
                        reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                        reqwest::header::HeaderValue::from_bytes(&value),
                    ) {
                        request = request.header(name, value);
                    }
                }
            }
            None => {
                request = request
                    .header("Authorization", format!("Bearer {SERVED_TOKEN}"))
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json, text/event-stream");
                if !self.session.is_empty() {
                    request = request.header("Mcp-Session-Id", &self.session);
                }
            }
        }
        self.runtime.block_on(async {
            let response = request
                .send()
                .await
                .unwrap_or_else(|error| panic!("the MCP listener did not answer: {error}"));
            let status = response.status();
            let headers = response.headers().clone();
            let text = response
                .text()
                .await
                .unwrap_or_else(|error| panic!("the MCP answer broke off: {error}"));
            (status, headers, text)
        })
    }

    /// One JSON-RPC request on the session; returns the response message.
    fn request(&self, method: &str, params: Value) -> Value {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let (status, headers, text) = self.post_mcp(None, serde_json::to_vec(&body).unwrap());
        let content_type = headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let message = mcp_message(content_type, &text)
            .unwrap_or_else(|| panic!("{method}: {status}, no JSON-RPC message in {text:?}"));
        assert_eq!(
            message["id"],
            json!(id),
            "{method}: answered another id: {message}"
        );
        message
    }

    fn call_tool(&self, name: &str, arguments: &Value) -> Value {
        let message = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_tool_answer(name, arguments, &message);
        message
    }

    /// After every input: the app still answers, and nothing the input held carries over
    /// (a running step, held keys and buttons, a pause).
    fn reset(&self) {
        let alive = self.app.call(&format!("{PREFIX}/client_info"), json!({}));
        assert!(alive.is_ok(), "the app stopped answering: {alive:?}");
        for (device, params) in [
            ("time", json!({"action": "resume"})),
            ("keyboard", json!({"reset": true})),
            ("mouse", json!({"input": "reset"})),
            ("gamepad", json!({"input": "reset"})),
        ] {
            let answer = self.app.call(&format!("{PREFIX}/{device}"), params);
            assert!(answer.is_ok(), "{device} reset failed: {answer:?}");
        }
    }
}

/// The JSON-RPC message of an MCP answer: the body (JSON) or its first `data:` event (SSE).
fn mcp_message(content_type: &str, body: &str) -> Option<Value> {
    if content_type.starts_with("text/event-stream") {
        body.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(Value::is_object)
    } else {
        serde_json::from_str(body).ok()
    }
}

/// A tool call's answer is a result with content (possibly `isError`) or a well-formed
/// JSON-RPC error.
fn assert_tool_answer(tool: &str, arguments: &Value, message: &Value) {
    match (message.get("result"), message.get("error")) {
        (Some(result), None) => assert!(
            result["content"].is_array(),
            "{tool} {arguments}: a result without content: {message}"
        ),
        (None, Some(error)) => assert!(
            error["code"].is_i64() && error["message"].is_string(),
            "{tool} {arguments}: a malformed error: {message}"
        ),
        _ => panic!("{tool} {arguments}: neither result nor error: {message}"),
    }
}

/// Caps the tools' legitimate waits, anywhere in the arguments: `wait_until` may poll for 60
/// s, `input_sequence` sleep 1 s per step, `step_frames` run 3600 frames. Under the fuzzer
/// those are hangs that aren't bugs; with them capped, a slow answer is one.
pub fn cap_waits(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                let cap = match key.as_str() {
                    "timeout_ms" => Some(500.0),
                    "interval_ms" => Some(100.0),
                    "step_delay_ms" | "tick_ms" => Some(5.0),
                    "frames" | "max_frames" => Some(120.0),
                    "max_moves" => Some(3.0),
                    _ => None,
                };
                match (cap, value.as_f64()) {
                    (Some(cap), Some(number)) if number > cap => *value = json!(cap as u64),
                    _ => cap_waits(value),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(cap_waits),
        _ => {}
    }
}

/// [`cap_waits`], plus the waits a tool makes when the arguments don't mention them:
/// `wait_for_human` waits 120 s for a note by default and `wait_until` 10 s, `click_node`'s
/// `wait_for` 5 s. Under `record`, a `wait_for_human {}` outlasted the target's 20 s request
/// limit (one in ten arbtest runs aborted on "the MCP answer broke off", as some nightly mcp
/// crashes did).
pub fn cap_tool_waits(tool: &str, arguments: &mut Value) {
    cap_waits(arguments);
    let waits_by_default = matches!(tool, "wait_until" | "wait_for_human");
    if waits_by_default && arguments.is_null() {
        *arguments = json!({});
    }
    let Some(object) = arguments.as_object_mut() else {
        return;
    };
    if waits_by_default {
        object.entry("timeout_ms").or_insert(json!(500));
    }
    if tool == "click_node"
        && let Some(Value::Object(wait)) = object.get_mut("wait_for")
    {
        wait.entry("timeout_ms").or_insert(json!(500));
    }
}

/// The MCP target: the served app (the real listener, over loopback HTTP), driven through
/// one MCP session with every tool listed. The first byte picks the input's shape:
///
/// - 0: up to 4 `tools/call`s, tool and arguments chosen by [`Unstructured`] (an unknown
///   name now and then);
/// - 1: the second byte picks a tool, the rest is a JSON text sent as its arguments (the
///   dictionary and the seeds speak JSON);
/// - 2: the rest is a raw JSON-RPC body on the session (rmcp's parsing, every method);
/// - 3: fuzzer-chosen headers (the token among them, or not) and body on the MCP endpoint,
///   then a raw body without the token, which must be refused with 401.
///
/// Invariants: every request is answered (no transport error, within
/// [`MCP_FUZZ_REQUEST`]); every tool call answers a result with content or a well-formed
/// error; a request with an id answers that id; nothing panics on any thread; the app
/// still answers afterwards. Tools' long waits are capped ([`cap_waits`]).
pub fn mcp_target(data: &[u8]) {
    log_panics();
    let fuzz = McpFuzz::get();
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    match mode % 4 {
        0 => {
            let mut u = Unstructured::new(rest);
            for _ in 0..4 {
                if u.is_empty() {
                    break;
                }
                let name = if u.ratio(15, 16).unwrap_or(true) {
                    u.choose(&fuzz.tools).cloned().unwrap_or_default()
                } else {
                    u.arbitrary::<String>().unwrap_or_default()
                };
                let Ok(arguments) = arbitrary_object(&mut u, 3) else {
                    break;
                };
                let mut arguments = Value::Object(arguments);
                cap_tool_waits(&name, &mut arguments);
                fuzz.call_tool(&name, &arguments);
            }
        }
        1 => {
            let Some((&tool, json_text)) = rest.split_first() else {
                return;
            };
            let Ok(mut arguments) = serde_json::from_slice::<Value>(json_text) else {
                return;
            };
            let name = &fuzz.tools[tool as usize % fuzz.tools.len()];
            cap_tool_waits(name, &mut arguments);
            fuzz.call_tool(name, &arguments);
        }
        2 => {
            // A body that parses as a request with an id and a method must answer that id;
            // anything else must get some HTTP answer.
            let request = serde_json::from_slice::<Value>(rest).ok();
            let mut body = rest.to_vec();
            if let Some(mut request) = request.clone() {
                cap_waits(&mut request);
                if request["method"] == json!("tools/call")
                    && let Some(params) = request.get_mut("params").and_then(Value::as_object_mut)
                    && let Some(tool) = params
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                {
                    let waits = matches!(tool.as_str(), "wait_until" | "wait_for_human");
                    if waits || params.contains_key("arguments") {
                        cap_tool_waits(&tool, params.entry("arguments").or_insert(Value::Null));
                    }
                }
                body = serde_json::to_vec(&request).unwrap();
            }
            let (_, headers, text) = fuzz.post_mcp(None, body);
            if let Some(request) = request
                && request["jsonrpc"] == json!("2.0")
                && request["method"].is_string()
                && (request["id"].is_u64() || request["id"].is_string())
            {
                let content_type = headers
                    .get("content-type")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("");
                if let Some(message) = mcp_message(content_type, &text) {
                    assert!(
                        message.get("result").is_some() || message.get("error").is_some(),
                        "neither result nor error: {message}"
                    );
                }
            }
        }
        _ => {
            let mut u = Unstructured::new(rest);
            let mut headers = Vec::new();
            for name in [
                "Authorization",
                "Host",
                "Content-Type",
                "Accept",
                "Mcp-Session-Id",
                "Origin",
            ] {
                match u.int_in_range(0..=2u8).unwrap_or(0) {
                    0 => {}
                    1 => headers.push((
                        name.to_owned(),
                        u.arbitrary::<Vec<u8>>().unwrap_or_default(),
                    )),
                    _ => {
                        let value = match name {
                            "Authorization" => format!("Bearer {SERVED_TOKEN}"),
                            "Host" => "127.0.0.1".to_owned(),
                            "Content-Type" => "application/json".to_owned(),
                            "Accept" => "application/json, text/event-stream".to_owned(),
                            "Mcp-Session-Id" => fuzz.session.clone(),
                            _ => "http://127.0.0.1".to_owned(),
                        };
                        headers.push((name.to_owned(), value.into_bytes()));
                    }
                }
            }
            let mcp_body = u.arbitrary::<Vec<u8>>().unwrap_or_default();
            fuzz.post_mcp(Some(headers), mcp_body);
            let unauthenticated = u.take_rest().to_vec();
            let (status, _, _) = fuzz.post_mcp(
                Some(vec![(
                    "Content-Type".to_owned(),
                    b"application/json".to_vec(),
                )]),
                unauthenticated,
            );
            assert_eq!(
                status,
                reqwest::StatusCode::UNAUTHORIZED,
                "a request without the token was not refused"
            );
        }
    }
    fuzz.reset();
}

/// The pure target: the parsers and validators that see caller input without touching a
/// `World`. The first byte picks the function; each checks its contract.
pub fn pure_target(data: &[u8]) {
    log_panics();
    let Some((&selector, rest)) = data.split_first() else {
        return;
    };
    let mut u = Unstructured::new(rest);
    let _ = match selector % 16 {
        15 => check_stamp(&mut u),
        14 => {
            // The bundled-font decoder: any bytes are an sfnt or an error, never a panic.
            let _ = woff2_decode(rest);
            Ok(())
        }
        13 => check_annotation(&mut u),
        12 => check_targets_and_schemas(&mut u),
        11 => check_marks_and_comparisons(&mut u),
        10 => check_ui_diff(&mut u),
        9 => check_typing_and_clipping(&mut u),
        0 => check_plan_sequence(&mut u),
        1 => check_plan_wait(&mut u),
        2 => check_expectations(&mut u),
        3 => check_click_target(&mut u),
        4 => check_json_path_and_equality(&mut u),
        5 => check_read_guide(&mut u),
        6 => check_labels_and_crops(&mut u),
        7 => check_png(rest),
        _ => check_markdown_sections(rest),
    };
}

fn check_plan_sequence(u: &mut Unstructured) -> ArbResult<()> {
    let len = u.int_in_range(0..=120)?;
    let mut steps = Vec::with_capacity(len);
    for _ in 0..len {
        steps.push(match u.int_in_range(0..=3)? {
            0 => json!({"ticks": arbitrary_number(u)?}),
            1 => {
                let device = *u.choose(&["keyboard", "mouse", "gamepad", "ticks", "other"])?;
                json!({ device: Value::Object(arbitrary_object(u, 1)?) })
            }
            2 => Value::Object(arbitrary_object(u, 1)?),
            _ => arbitrary_value(u, 1)?,
        });
    }
    let tick_ms = u.arbitrary::<Option<f64>>()?;
    if let Ok((tick, plan)) = plan_sequence(&steps, tick_ms) {
        assert_eq!(plan.len(), steps.len());
        assert!(plan.len() <= crate::mcp::MAX_SEQUENCE_STEPS);
        assert!(
            tick >= std::time::Duration::from_millis(1)
                && tick <= std::time::Duration::from_secs(1)
        );
        let mut total = 0u64;
        for step in &plan {
            match step {
                SequenceStep::Wait(ticks) => total += ticks,
                SequenceStep::Device(device, params) => {
                    assert!(matches!(device.as_str(), "keyboard" | "mouse" | "gamepad"));
                    assert!(params.is_object());
                }
            }
        }
        assert!(total <= crate::mcp::MAX_SEQUENCE_TICKS);
        // The longest sleep the plan can ask for fits a Duration.
        let _ = tick
            .checked_mul(total as u32)
            .expect("plan sleep fits a Duration");
    }
    Ok(())
}

fn check_plan_wait(u: &mut Unstructured) -> ArbResult<()> {
    let source = *u.choose(&["game_state", "game_ui", "game_screenshot", ""])?;
    let path: Option<String> = u.arbitrary()?;
    let equals = if u.arbitrary()? {
        Some(arbitrary_value(u, 2)?)
    } else {
        None
    };
    let text: Option<String> = u.arbitrary()?;
    if let Ok((method, condition)) = plan_wait(source, path, equals.clone(), text.as_deref()) {
        assert!(matches!(method, "state" | "ui"));
        match &condition {
            WaitCondition::UiText(needle) => {
                assert_eq!(source, "game_ui");
                assert!(equals.is_none() && !needle.is_empty());
            }
            WaitCondition::PathEquals(_, expected) => assert_eq!(Some(expected), equals.as_ref()),
        }
        let _ = wait_met(&condition, &arbitrary_value(u, 3)?);
    }
    Ok(())
}

fn check_expectations(u: &mut Unstructured) -> ArbResult<()> {
    let len = u.int_in_range(0..=8)?;
    let mut expectations = Vec::with_capacity(len);
    for _ in 0..len {
        let mut exp = arbitrary_object(u, 1)?;
        exp.insert(
            "source".into(),
            json!(*u.choose(&["game_state", "game_ui", "nope"])?),
        );
        if u.arbitrary()? {
            let op = *u.choose(&[
                "eq",
                "ne",
                "gt",
                "gte",
                "lt",
                "lte",
                "exists",
                "text_contains",
                "x",
            ])?;
            exp.insert("op".into(), json!(op));
        }
        expectations.push(Value::Object(exp));
    }
    let mut payloads = Map::new();
    payloads.insert("game_state".into(), arbitrary_value(u, 3)?);
    payloads.insert("game_ui".into(), json!({"nodes": arbitrary_value(u, 3)?}));
    match assert_sources(&expectations) {
        Ok(sources) => {
            assert!(!sources.is_empty());
            let (passed, failures) = evaluate_expectations(&expectations, &payloads);
            assert_eq!(
                passed as usize + failures.len(),
                expectations.len(),
                "every expectation yields exactly one outcome"
            );
        }
        Err(_) => assert!(
            expectations.is_empty() || expectations.iter().any(|e| e["source"] == "nope"),
            "assert_sources rejected only empty or unknown-source input"
        ),
    }
    Ok(())
}

fn check_click_target(u: &mut Unstructured) -> ArbResult<()> {
    let len = u.int_in_range(0..=6)?;
    let mut nodes = Vec::with_capacity(len);
    for _ in 0..len {
        let mut node = arbitrary_object(u, 1)?;
        if u.arbitrary()? {
            node.insert("clickable".into(), json!(true));
        }
        if u.arbitrary()? {
            node.insert(
                "rect".into(),
                Value::Array(
                    (0..4)
                        .map(|_| arbitrary_number(u))
                        .collect::<ArbResult<_>>()?,
                ),
            );
        }
        nodes.push(Value::Object(node));
    }
    let dump = json!({"nodes": nodes});
    let selector = match u.int_in_range(0..=2)? {
        0 => ClickSelector::from_params(Some(u.arbitrary()?), None, None),
        1 => ClickSelector::from_params(None, Some(u.arbitrary()?), None),
        _ => ClickSelector::from_params(None, None, Some(u.arbitrary()?)),
    }
    .expect("one selector is valid");
    if let Ok((node, _center)) = find_click_target(&dump, &selector) {
        assert_eq!(node["clickable"], json!(true));
        // click_node's hover check: over a node only when its own row says so.
        if crate::mcp::pointer_is_over(&dump, node).is_ok() {
            assert!(
                node["pointer_hovered"] == json!(true)
                    || matches!(node["interaction"].as_str(), Some("Hovered" | "Pressed"))
                    || nodes_with_entity(&dump, &node["entity"]) > 1,
                "pointer_is_over accepted a row that isn't hovered: {node}"
            );
        }
    }
    Ok(())
}

fn nodes_with_entity(dump: &Value, entity: &Value) -> usize {
    dump["nodes"].as_array().map_or(0, |nodes| {
        nodes.iter().filter(|n| &n["entity"] == entity).count()
    })
}

/// `game/type`'s character table round-trips through the logical-key table, and the dump's
/// visible-rect cut stays inside both the node and the frame.
fn check_typing_and_clipping(u: &mut Unstructured) -> ArbResult<()> {
    let character: char = u.arbitrary()?;
    if let Some((key, shift)) = crate::brp::key_for_char(character) {
        let name = serde_json::to_value(key)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        assert_eq!(
            crate::brp::logical_key_for(key, &name, shift).1,
            Some(character.to_string())
        );
    }
    let [x, y, w, h, fw, fh]: [f32; 6] = u.arbitrary()?;
    let layout = bevy::math::Rect::new(x, y, x + w, y + h);
    let frame =
        (fw.is_finite() && fh.is_finite()).then(|| UVec2::new(fw.abs() as u32, fh.abs() as u32));
    if let Some(visible) = crate::brp::visible_rect(layout, None, frame) {
        assert!(
            visible.width() >= 1.0 && visible.height() >= 1.0,
            "{visible:?}"
        );
        assert!(
            visible.min.x >= layout.min.x.min(layout.max.x) - 1e-3,
            "{visible:?} outside {layout:?}"
        );
        if let Some(frame) = frame {
            assert!(
                visible.min.x >= 0.0 && visible.max.x <= frame.x as f32 + 1e-3,
                "{visible:?} off {frame}"
            );
        }
    }
    Ok(())
}

/// `game/ui`'s diff: when it answers, applying it to the previous rows gives the next rows.
fn check_ui_diff(u: &mut Unstructured) -> ArbResult<()> {
    let rows = |u: &mut Unstructured| -> ArbResult<Vec<Value>> {
        let len = u.int_in_range(0..=8)?;
        (0..len)
            .map(|_| {
                let mut row = arbitrary_object(u, 1)?;
                if u.ratio(7, 8)? {
                    row.insert("entity".into(), json!(u.int_in_range(0..=10u64)?));
                }
                Ok(Value::Object(row))
            })
            .collect()
    };
    let previous = rows(u)?;
    let next = rows(u)?;
    if let Some(diff) = ui_diff(&previous, &next) {
        assert_eq!(
            apply_ui_diff(&previous, &diff),
            next,
            "diff {diff} of {previous:?} → {next:?}"
        );
    }
    assert!(ui_diff(&next, &next).is_none_or(|diff| apply_ui_diff(&next, &diff) == next));
    Ok(())
}

/// Set-of-marks drawing never panics and stays inside the image; the comparison ops agree
/// with their definitions; the aim gain is finite and non-zero when it answers.
fn check_marks_and_comparisons(u: &mut Unstructured) -> ArbResult<()> {
    let (w, h) = (u.int_in_range(0..=64u32)?, u.int_in_range(0..=64u32)?);
    let mut image = image::RgbImage::new(w, h);
    let count = u.int_in_range(0..=12)?;
    let mut marks = Vec::with_capacity(count);
    for _ in 0..count {
        marks.push(u.arbitrary::<[f32; 4]>()?);
    }
    let (origin, scale): ([f32; 2], f32) = (u.arbitrary()?, u.arbitrary()?);
    draw_marks(&mut image, &marks, origin, scale);
    assert_eq!(image.dimensions(), (w, h));

    let (a, b) = (arbitrary_value(u, 1)?, arbitrary_value(u, 1)?);
    let op = *u.choose(&["eq", "ne", "gt", "gte", "lt", "lte", "nope"])?;
    match compare_op(op, &a, &b) {
        Ok(holds) => match op {
            "eq" => assert_eq!(holds, values_equal(&a, &b)),
            "ne" => assert_eq!(holds, !values_equal(&a, &b)),
            _ => {
                let (x, y) = (a.as_f64().expect("numeric"), b.as_f64().expect("numeric"));
                let expected = match op {
                    "gt" => x > y,
                    "gte" => x >= y,
                    "lt" => x < y,
                    _ => x <= y,
                };
                assert_eq!(holds, expected, "{x} {op} {y}");
            }
        },
        Err(_) => assert!(op == "nope" || a.as_f64().is_none() || b.as_f64().is_none()),
    }
    let [counts, before, after]: [f64; 3] = u.arbitrary()?;
    if let Some(gain) = secant_gain(counts, before, after) {
        assert!(gain.is_finite() && gain != 0.0 && (before - after).abs() >= 0.5);
    }
    Ok(())
}

/// click_entity's points lie in the viewport; a compacted schema is a fixed point; the world
/// wait planner accepts exactly entity+component or resource.
fn check_targets_and_schemas(u: &mut Unstructured) -> ArbResult<()> {
    let number = |u: &mut Unstructured| -> ArbResult<Value> {
        Ok(if u.ratio(1, 8)? {
            arbitrary_value(u, 0)?
        } else {
            json!(u.int_in_range(-2000..=3000i32)?)
        })
    };
    let target = json!({
        "center": [number(u)?, number(u)?],
        "bounding_box": [number(u)?, number(u)?, number(u)?, number(u)?],
    });
    let viewport = json!([number(u)?, number(u)?, number(u)?, number(u)?]);
    for [x, y] in click_points(&target, &viewport) {
        let view: Vec<f64> = viewport
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_f64)
            .collect();
        assert!(x >= view[0] && x < view[0] + view[2] && y >= view[1] && y < view[1] + view[3]);
    }
    let schema = arbitrary_object(u, 3)?;
    let once = compact_schema(&schema);
    assert_eq!(compact_schema(&once), once, "compacting is idempotent");
    // Unknown arguments: arbitrary schemas never panic; on a plain properties schema the
    // verdict is exactly "some key isn't declared".
    let args = arbitrary_object(u, 1)?;
    let _ = unknown_arguments("t", &schema, &args);
    let properties = arbitrary_object(u, 0)?;
    let plain = json!({"type": "object", "properties": properties});
    let verdict = unknown_arguments("t", plain.as_object().unwrap(), &args);
    assert_eq!(
        verdict.is_some(),
        args.keys().any(|key| !properties.contains_key(key)),
        "{verdict:?}"
    );
    assert!(!once.contains_key("$schema") && !once.contains_key("format"));
    let entity: Option<u64> = u.arbitrary()?;
    let component: Option<String> = u.arbitrary()?;
    let resource: Option<String> = u.arbitrary()?;
    let equals = if u.arbitrary()? {
        Some(arbitrary_value(u, 1)?)
    } else {
        None
    };
    let op: Option<String> = if u.arbitrary()? {
        Some((*u.choose(&["eq", "gt", "zz"])?).to_owned())
    } else {
        None
    };
    let shape_ok = matches!(
        (entity, &component, &resource),
        (Some(_), Some(_), None) | (None, None, Some(_))
    );
    if let Ok(target) = plan_world_wait(entity, component, resource, u.arbitrary()?, op, equals) {
        assert!(shape_ok && target.is_object(), "{target}");
    }
    Ok(())
}

/// The annotation stamp: any app name, model, commit and corner on any image size is a plate that
/// passes the SVG allowlist, or an error — never a panic, never markup from the fields.
fn check_stamp(u: &mut Unstructured) -> ArbResult<()> {
    let app: String = u.arbitrary()?;
    let model: String = u.arbitrary()?;
    let commit: String = u.arbitrary()?;
    let corner: Option<String> = u.arbitrary()?;
    let size = [u.int_in_range(0..=8192)?, u.int_in_range(0..=8192)?];
    let now: u64 = u.arbitrary()?;
    let frame: Option<u64> = u.arbitrary()?;
    let elapsed_secs: Option<f64> = u.arbitrary()?;
    if let Ok(svg) = annotation_stamp_with_timing(
        &app,
        &model,
        &commit,
        corner.as_deref(),
        size,
        now,
        frame,
        elapsed_secs,
    ) {
        let body = sanitize_svg(&svg).expect("a stamp passes the allowlist");
        assert_eq!(body.matches("<text").count(), 3, "{body}");
    }
    Ok(())
}

/// An overlay from a small grammar over allowed and forbidden elements, attributes and values
/// (or raw text), through the whole annotate pipeline on a tiny capture: anchors expand or
/// fail, the sanitizer is idempotent on what it accepts, and rendering answers without a panic
/// and keeps the capture's size.
fn check_annotation(u: &mut Unstructured) -> ArbResult<()> {
    const ELEMENTS: &[&str] = &[
        "rect", "circle", "line", "path", "polyline", "text", "tspan", "g", "use", "image",
        "style", "svg", "filter", "marker",
    ];
    const ATTRIBUTES: &[&str] = &[
        "x",
        "y",
        "width",
        "height",
        "r",
        "cx",
        "cy",
        "x1",
        "y2",
        "d",
        "points",
        "transform",
        "fill",
        "stroke",
        "stroke-width",
        "stroke-dasharray",
        "opacity",
        "font-size",
        "marker-end",
        "style",
        "href",
        "class",
        "id",
        "filter",
        "text-anchor",
        "paint-order",
    ];
    const VALUES: &[&str] = &[
        "0",
        "5",
        "-3.5",
        "1e5",
        "1e9",
        "50%",
        "none",
        "red",
        "#0f08",
        "url(#arrow)",
        "url(#x)",
        "M0 0 L10 10 Z",
        "M0,0 a5 5 0 0110 10",
        "translate(3,4) rotate(30)",
        "scale(2)",
        "1 2",
        "0.001",
        "stroke",
        "middle",
        "fill:red;stroke-width:3",
        "{{image.w-2}}",
        "{{e:a.cx}}",
        "{{ui:b.bottom+1}}",
        "{{m:1.x}}",
        "{{nope}}",
        "NaN",
    ];
    let svg = if u.ratio(1, 6)? {
        u.arbitrary::<String>()?
    } else {
        let mut svg = String::new();
        for _ in 0..u.int_in_range(0..=6)? {
            let element = *u.choose(ELEMENTS)?;
            svg.push('<');
            svg.push_str(element);
            for _ in 0..u.int_in_range(0..=4)? {
                svg.push_str(&format!(
                    " {}=\"{}\"",
                    u.choose(ATTRIBUTES)?,
                    u.choose(VALUES)?
                ));
            }
            if u.arbitrary()? {
                svg.push_str(&format!(
                    ">{}</{element}>",
                    u.arbitrary::<String>()?.replace('<', "")
                ));
            } else {
                svg.push_str("/>");
            }
        }
        svg
    };
    let sidecar = json!({
        "entities": [{"entity": 1, "name": "a", "bounding_box": [2, 2, 4, 4]}],
        "ui": [{"entity": 2, "name": "b", "rect": [1, 1, 3, 3]}],
        "marks": [{"mark": 1, "rect": [0, 0, 2, 2]}],
    });
    let sidecar = if u.arbitrary()? {
        sidecar
    } else {
        arbitrary_value(u, 3)?
    };
    let Ok((expanded, _)) = expand_anchors(&svg, [16, 12], Some(&sidecar)) else {
        return Ok(());
    };
    if let Ok(body) = sanitize_svg(&expanded) {
        assert_eq!(
            sanitize_svg(&body).as_ref(),
            Ok(&body),
            "sanitizing is idempotent"
        );
        let capture = tiny_png_bytes(16, 12);
        if let Ok((png, size)) = annotate_png(&capture, &body) {
            assert_eq!(size, [16, 12]);
            assert_eq!(png_dimensions(&png), Some([16, 12]));
        }
    }
    Ok(())
}

/// A black `width`×`height` RGB PNG.
pub fn tiny_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::new(width, height);
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encodes");
    out.into_inner()
}

/// `annotate::expand_anchors` against a capture of `size` and its sidecar.
pub fn expand_anchors(
    svg: &str,
    size: [u32; 2],
    sidecar: Option<&Value>,
) -> Result<(String, usize), String> {
    crate::annotate::expand_anchors(svg, &crate::annotate::Anchors::from_sidecar(size, sidecar))
}

/// [`expand_anchors`] with the clock `{{utc}}` reads set to `now` (Unix seconds).
pub fn expand_anchors_at(
    svg: &str,
    size: [u32; 2],
    sidecar: Option<&Value>,
    now: u64,
) -> Result<(String, usize), String> {
    let anchors = crate::annotate::Anchors {
        now,
        ..crate::annotate::Anchors::from_sidecar(size, sidecar)
    };
    crate::annotate::expand_anchors(svg, &anchors)
}

/// `annotate::format_utc`: Unix seconds as `YYYY-MM-DD HH:MM UTC`.
pub fn format_utc(secs: u64) -> String {
    crate::annotate::format_utc(secs)
}

/// `annotate::sanitize_svg`: the checked body, or why not.
pub fn sanitize_svg(svg: &str) -> Result<String, String> {
    crate::annotate::sanitize_svg(svg)
}

/// The annotate pipeline after the anchors: `(png, size)`.
pub fn annotate_png(capture: &[u8], expanded_svg: &str) -> Result<(Vec<u8>, [u32; 2]), String> {
    crate::annotate::annotate(capture, expanded_svg).map(|(png, size, _)| (png, size))
}

/// The overflow warnings for a sanitized body on a capture of `size`.
pub fn annotation_warnings(body: &str, size: [u32; 2]) -> Result<Vec<String>, String> {
    let tree = crate::annotate::parse_overlay(&crate::annotate::overlay_document(body, size))?;
    Ok(crate::annotate::overflow_warnings(&tree, size))
}

fn check_json_path_and_equality(u: &mut Unstructured) -> ArbResult<()> {
    let a = arbitrary_value(u, 3)?;
    let b = arbitrary_value(u, 3)?;
    assert!(values_equal(&a, &a), "values_equal is reflexive: {a}");
    assert_eq!(
        values_equal(&a, &b),
        values_equal(&b, &a),
        "values_equal is symmetric"
    );
    if a == b {
        assert!(values_equal(&a, &b));
    }
    let path: String = u.arbitrary()?;
    let _ = json_path(&a, &path);
    assert_eq!(json_path(&a, ""), Some(&a));
    Ok(())
}

fn check_read_guide(u: &mut Unstructured) -> ArbResult<()> {
    let guide = if u.arbitrary()? {
        Some((*u.choose(&["playtest", "bugreport", "agents", "readme", "list", ""])?).to_owned())
    } else {
        u.arbitrary()?
    };
    let section: Option<String> = u.arbitrary()?;
    let _ = read_guide(guide, section);
    Ok(())
}

fn check_labels_and_crops(u: &mut Unstructured) -> ArbResult<()> {
    let label: String = u.arbitrary()?;
    let clean = sanitize_label(&label);
    assert!(!clean.is_empty() && clean.len() <= 64, "label {clean:?}");
    assert!(
        clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "label {clean:?} has a character outside [A-Za-z0-9_-]"
    );
    let crop = arbitrary_value(u, 1)?;
    if let Some([_, _, w, h]) = parse_crop(&crop) {
        assert!(w > 0 && h > 0, "a parsed crop has an area");
    }
    let _ = ui_filter(Some(&Value::Object(arbitrary_object(u, 1)?)));
    // A run name (`game/note` `run`, `game/run_name`) never leaves the runs folder.
    let name: String = u.arbitrary()?;
    if plain_folder_name(&name) {
        let mut parts = std::path::Path::new(&name).components();
        assert!(
            matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name.as_str())
                && parts.next().is_none(),
            "run name {name:?} is more than one folder"
        );
    }
    Ok(())
}

fn check_png(bytes: &[u8]) -> ArbResult<()> {
    let _ = png_dimensions(bytes);
    // The decoder is the image crate's; bound the claimed size so the target measures the
    // harness's crop/downscale path, not allocation of a hostile 2^31-pixel header.
    if let Some([w, h]) = png_dimensions(bytes)
        && u64::from(w) * u64::from(h) <= 1 << 20
    {
        let crop = (bytes.len() > 40).then(|| {
            let b = |i: usize| u32::from(bytes[i]);
            [b(30), b(31), b(32) + 1, b(33) + 1]
        });
        if let Some((png, [vw, vh])) = served_view(bytes, crop, Some(64)) {
            assert!(vw <= 64 && vh <= 64, "max_dimension bounds the view");
            assert_eq!(
                png_dimensions(&png),
                Some([vw, vh]),
                "served size matches the PNG"
            );
        }
        // The same bytes as an ids capture (a run folder's file is anyone's): its rows, the
        // poll's table, the false-colour view and outlines, never a panic.
        if let Some((values, [iw, ih])) = crate::ids::decode_png(bytes) {
            assert_eq!(values.len() as u64, u64::from(iw) * u64::from(ih));
            let rows = usize::from(bytes[bytes.len() / 2] % 8);
            let (coverage, unidentified) = crate::ids::coverage(&values, iw, rows);
            let counted: u64 = coverage.iter().map(|c| c.pixels).sum::<u64>() + unidentified;
            assert!(counted <= values.len() as u64);
            let table = json!({"rows": vec![json!({"entity": 1}); rows], "meshes": rows});
            let table = crate::brp::ids_table_with_coverage(&table, bytes).expect("decoded once");
            assert_eq!(table["rows"].as_array().map(Vec::len), Some(rows));
            assert!(crate::ids::false_colour_png(bytes).is_some());
            let marked = [
                (1u16, [255, 0, 0, 255]),
                (crate::ids::UNIDENTIFIED, [0, 0, 255, 255]),
            ];
            let out = crate::ids::outlines(&values, [iw, ih], [37, 23], &marked, 2, 2);
            assert_eq!(out.len(), 37 * 23 * 4);
        }
    }
    Ok(())
}

fn check_markdown_sections(bytes: &[u8]) -> ArbResult<()> {
    let text = String::from_utf8_lossy(bytes);
    for (title, body) in markdown_sections(&text) {
        assert!(
            body.starts_with("## "),
            "section {title:?} body starts at its heading"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Wrappers over crate internals (tests and targets call these)
// ---------------------------------------------------------------------------

/// A validated `input_sequence` step (mirror of the crate-internal type).
#[derive(Debug, Clone, PartialEq)]
pub enum SequenceStep {
    Wait(u64),
    Device(String, Value),
}

/// A validated `wait_until` condition (mirror of the crate-internal type).
#[derive(Debug, Clone, PartialEq)]
pub enum WaitCondition {
    UiText(String),
    PathEquals(String, Value),
}

impl WaitCondition {
    fn internal(&self) -> crate::mcp::WaitCondition {
        match self.clone() {
            Self::UiText(needle) => crate::mcp::WaitCondition::UiText(needle),
            Self::PathEquals(path, value) => crate::mcp::WaitCondition::PathEquals(path, value),
        }
    }
}

/// A validated `click_node` selector.
pub struct ClickSelector(crate::mcp::ClickSelector);

impl ClickSelector {
    pub fn from_params(
        text_contains: Option<String>,
        entity: Option<u64>,
        rect: Option<Vec<f64>>,
    ) -> Result<Self, String> {
        crate::mcp::ClickSelector::from_params(text_contains, entity, rect)
            .map(Self)
            .map_err(|e| e.message.into_owned())
    }
}

pub fn plan_sequence(
    steps: &[Value],
    tick_ms: Option<f64>,
) -> Result<(std::time::Duration, Vec<SequenceStep>), String> {
    let (tick, plan) =
        crate::mcp::plan_sequence(steps, tick_ms).map_err(|e| e.message.into_owned())?;
    let plan = plan
        .into_iter()
        .map(|step| match step {
            crate::mcp::SequenceStep::Wait(ticks) => SequenceStep::Wait(ticks),
            crate::mcp::SequenceStep::Device(device, params) => {
                SequenceStep::Device(device, params)
            }
        })
        .collect();
    Ok((tick, plan))
}

pub fn plan_wait(
    source: &str,
    path: Option<String>,
    equals: Option<Value>,
    text_contains: Option<&str>,
) -> Result<(&'static str, WaitCondition), String> {
    let (method, condition) = crate::mcp::plan_wait(source, path, equals, text_contains)
        .map_err(|e| e.message.into_owned())?;
    let condition = match condition {
        crate::mcp::WaitCondition::UiText(needle) => WaitCondition::UiText(needle),
        crate::mcp::WaitCondition::PathEquals(path, value) => {
            WaitCondition::PathEquals(path, value)
        }
    };
    Ok((method, condition))
}

pub fn wait_met(condition: &WaitCondition, payload: &Value) -> bool {
    crate::mcp::wait_met(&condition.internal(), payload)
}

pub fn assert_sources(
    expectations: &[Value],
) -> Result<std::collections::BTreeSet<&'static str>, String> {
    crate::mcp::assert_sources(expectations).map_err(|e| e.message.into_owned())
}

pub fn evaluate_expectations(
    expectations: &[Value],
    payloads: &Map<String, Value>,
) -> (u32, Vec<Value>) {
    crate::mcp::evaluate_expectations(expectations, payloads)
}

pub fn find_click_target<'a>(
    dump: &'a Value,
    selector: &ClickSelector,
) -> Result<(&'a Value, [f64; 2]), String> {
    crate::mcp::find_click_target(dump, &selector.0).map_err(|e| e.message.into_owned())
}

pub fn json_path<'a>(payload: &'a Value, path: &str) -> Option<&'a Value> {
    crate::mcp::json_path(payload, path)
}

pub fn values_equal(a: &Value, b: &Value) -> bool {
    crate::mcp::values_equal(a, b)
}

pub fn read_guide(guide: Option<String>, section: Option<String>) -> Result<String, String> {
    crate::mcp::read_guide_body(guide, section).map_err(|e| e.message.into_owned())
}

pub fn markdown_sections(doc: &str) -> Vec<(String, String)> {
    crate::mcp::markdown_sections(doc)
}

pub fn plain_folder_name(name: &str) -> bool {
    crate::run::plain_folder_name(name)
}

pub fn sanitize_label(label: &str) -> String {
    crate::brp::sanitize_label(label)
}

pub fn parse_crop(value: &Value) -> Option<[u32; 4]> {
    crate::brp::parse_crop(value)
}

/// An entity id param as the handlers parse it (`brp::EntityParam`).
pub fn parse_entity_param(value: &Value) -> Result<Entity, MethodError> {
    crate::brp::parse_params::<crate::brp::EntityParam>(Some(value.clone())).map(|param| param.0)
}

/// `game/ui`'s row diff (see `brp::ui_diff`).
pub fn ui_diff(previous: &[Value], next: &[Value]) -> Option<Value> {
    crate::brp::ui_diff(previous, next)
}

/// Applies a [`ui_diff`] the way its doc says an agent does: drop `removed`, replace
/// `changed` by entity, then insert each `added` row after its `after` (`null` = first).
pub fn apply_ui_diff(previous: &[Value], diff: &Value) -> Vec<Value> {
    let list = |key: &str| -> Vec<Value> { diff[key].as_array().cloned().unwrap_or_default() };
    let (removed, changed) = (list("removed"), list("changed"));
    let mut rows: Vec<Value> = previous
        .iter()
        .filter(|row| !removed.contains(&row["entity"]))
        .map(|row| {
            changed
                .iter()
                .find(|c| c["entity"] == row["entity"])
                .cloned()
                .unwrap_or_else(|| row.clone())
        })
        .collect();
    for mut row in list("added") {
        let after = row
            .as_object_mut()
            .and_then(|object| object.remove("after"))
            .unwrap_or_default();
        let at = match after {
            Value::Null => 0,
            id => rows
                .iter()
                .position(|r| r["entity"] == id)
                .map_or(rows.len(), |index| index + 1),
        };
        rows.insert(at, row);
    }
    rows
}

/// Set-of-marks drawing on an RGB image (`rect`s in capture pixels; see `brp::draw_marks`).
pub fn draw_marks(image: &mut image::RgbImage, rects: &[[f32; 4]], origin: [f32; 2], scale: f32) {
    let marks: Vec<crate::brp::Mark> = rects
        .iter()
        .enumerate()
        .map(|(index, rect)| crate::brp::Mark {
            number: index as u32 + 1,
            rect: *rect,
        })
        .collect();
    crate::brp::draw_marks(image, &marks, origin, scale);
}

pub fn compare_op(op: &str, actual: &Value, expected: &Value) -> Result<bool, String> {
    crate::compare::compare_op(op, actual, expected)
}

pub fn secant_gain(counts: f64, before: f64, after: f64) -> Option<f64> {
    crate::mcp::secant_gain(counts, before, after)
}

pub fn click_points(target: &Value, viewport: &Value) -> Vec<[f64; 2]> {
    crate::mcp::click_points(target, viewport)
}

pub fn compact_schema(schema: &Map<String, Value>) -> Map<String, Value> {
    crate::mcp::compact_schema(schema)
}

/// `tools/call`'s unknown-argument check: the error message, or `None` when every argument
/// is declared by `schema`.
pub fn unknown_arguments(
    tool: &str,
    schema: &Map<String, Value>,
    args: &Map<String, Value>,
) -> Option<String> {
    crate::mcp::unknown_arguments(tool, schema, args)
}

/// The bundled-font WOFF2 decoder (`src/woff2.rs`): an sfnt, or why not.
pub fn woff2_decode(woff2: &[u8]) -> Result<Vec<u8>, String> {
    crate::woff2::decode(woff2)
}

/// `game/annotate`'s `stamp` plate of the app `app` for an image of `size` at Unix time `now`.
pub fn annotation_stamp(
    app: &str,
    model: &str,
    commit: &str,
    corner: Option<&str>,
    size: [u32; 2],
    now: u64,
) -> Result<String, String> {
    annotation_stamp_with_timing(app, model, commit, corner, size, now, None, None)
}

/// [`annotation_stamp`] with capture `frame` and `elapsed_secs` since startup.
#[allow(clippy::too_many_arguments)]
pub fn annotation_stamp_with_timing(
    app: &str,
    model: &str,
    commit: &str,
    corner: Option<&str>,
    size: [u32; 2],
    now: u64,
    frame: Option<u64>,
    elapsed_secs: Option<f64>,
) -> Result<String, String> {
    crate::annotate::stamp_svg(
        app,
        &crate::annotate::Stamp {
            model: model.to_owned(),
            commit: commit.to_owned(),
            corner: corner.map(str::to_owned),
        },
        size,
        now,
        crate::annotate::StampTiming {
            frame,
            elapsed_secs,
        },
    )
}

/// Formats seconds since startup as `+MM:SS.t` / `+H:MM:SS.t` (`crate::annotate::format_uptime`).
pub fn format_uptime(secs: f64) -> String {
    crate::annotate::format_uptime(secs)
}

/// Levenshtein distance (the unknown-argument check's "did you mean").
pub fn edit_distance(a: &str, b: &str) -> usize {
    crate::mcp::edit_distance(a, b)
}

/// `wait_until`'s world condition: the inspect params it reads (`Err` = invalid params).
pub fn plan_world_wait(
    entity: Option<u64>,
    component: Option<String>,
    resource: Option<String>,
    path: Option<String>,
    op: Option<String>,
    equals: Option<Value>,
) -> Result<Value, String> {
    crate::mcp::plan_world_wait(entity, component, resource, path, op, equals)
        .map(|(target, _, _)| target)
        .map_err(|e| e.message.into_owned())
}

pub fn png_dimensions(bytes: &[u8]) -> Option<[u32; 2]> {
    crate::brp::png_dimensions(bytes)
}

pub fn served_view(
    bytes: &[u8],
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
) -> Option<(Vec<u8>, [u32; 2])> {
    crate::brp::encode_served_view(bytes, crop, max_dimension)
}

/// `game/ui`'s filter, as `(clickable_only, text_contains)`.
pub fn ui_filter(params: Option<&Value>) -> Result<(bool, Option<String>), MethodError> {
    let params = crate::brp::parse_params::<crate::brp::UiParams>(params.cloned())?;
    let filter = crate::brp::UiFilter::from_params(&params);
    Ok((filter.clickable_only, filter.text_contains))
}

pub fn logical_key(
    key: KeyCode,
    name: &str,
    shift: bool,
) -> (bevy::input::keyboard::Key, Option<String>) {
    crate::brp::logical_key_for(key, name, shift)
}

/// `game/type`'s character → (key, needs Shift) map.
pub fn key_for_char(character: char) -> Option<(KeyCode, bool)> {
    crate::brp::key_for_char(character)
}

#[cfg(test)]
mod prune_tests {
    /// An exited process's directory goes, a live one's (this process's) stays.
    #[test]
    fn the_dirs_of_exited_processes_are_removed() {
        if !std::path::Path::new("/proc/self").exists() {
            return;
        }
        let base =
            std::env::temp_dir().join(format!("bevy_mcp_harness_prune_{}", std::process::id()));
        let dead = base.join("4294967294-0"); // above any pid_max
        let alive = base.join(format!("{}-0", std::process::id()));
        let other = base.join("not-a-pid");
        for dir in [&dead, &alive, &other] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("run.json"), "{}").unwrap();
        }
        super::prune_dead_processes_dirs(&base);
        assert!(!dead.exists());
        assert!(alive.exists() && other.exists());
        let _ = std::fs::remove_dir_all(base);
    }
}
