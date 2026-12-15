//! Fuzzing and robustness-test glue (feature `fuzzing`; `#[doc(hidden)]`, **not covered by
//! semver**). The harness's network surface is two JSON-RPC endpoints: BRP (`game/*` methods,
//! handlers with `&mut World`) and MCP (tool arguments, validated in `mcp/`). Both are
//! localhost-only, but a page in the developer's browser can reach BRP (README, "Security"),
//! and a panic in a BRP handler takes the whole app down (`Entity::from_bits` on a caller's
//! id did). So every input is treated as hostile, and this module is the in-process entry
//! point the fuzz targets (`testing/fuzz/`), the robustness tests (`tests/`) and the seed
//! replay share:
//!
//! - [`BrpHarness`]: a render-less app with the real plugin internals (`crate::install`:
//!   same methods, same registry, same headless machinery; no HTTP listeners), a small scene
//!   (3D camera, a named entity, a clickable UI button), and [`BrpHarness::call`], which runs a
//!   registered method exactly as `bevy_remote` does (`run_system_with` on its `SystemId`).
//! - [`brp_target`] / [`pure_target`]: the two fuzz entry points, each checking its
//!   invariants with `assert!` (a fuzzer reports a panic as a finding).
//! - Thin `pub` wrappers over the crate-internal parsers and validators.

use std::cell::RefCell;
use std::path::PathBuf;

use arbitrary::{Result as ArbResult, Unstructured};
use bevy::prelude::*;
use bevy::remote::{BrpError, RemoteMethodSystemId, RemoteMethods, RemotePlugin, error_codes};
use serde_json::{Map, Value, json};

use crate::{McpHarnessConfig, OffscreenMode};

// ---------------------------------------------------------------------------
// The in-process BRP app
// ---------------------------------------------------------------------------

/// A render-less host with the harness installed and its BRP methods callable in-process.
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
    commands.spawn((Name::new("fuzz_cube"), Mesh3d(meshes.add(Cuboid::default())), Transform::default()));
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
    let dir = std::env::temp_dir().join("bevy_mcp_harness_fuzz").join(format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir is writable");
    std::fs::write(dir.join(SEED_CAPTURE), test_png(64, 48)).expect("temp dir is writable");
    dir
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
        screenshots_dir: screenshots_dir.to_owned(),
        ..Default::default()
    }
}

/// Runs the same app as [`BrpHarness`], but served: the full [`crate::BevyMcpHarnessPlugin`]
/// with both listeners on the given loopback ports, frames at ~60 Hz, on its own thread for
/// the rest of the process. For tests that attack the HTTP surfaces themselves.
pub fn spawn_server(brp_port: u16, mcp_port: u16) {
    std::thread::Builder::new()
        .name("fuzz-served-app".into())
        .spawn(move || {
            let screenshots_dir = fresh_screenshots_dir();
            let mut app = render_less_app();
            app.add_plugins((
                bevy::app::ScheduleRunnerPlugin::run_loop(std::time::Duration::from_millis(16)),
                crate::BevyMcpHarnessPlugin {
                    config: McpHarnessConfig {
                        brp_port,
                        mcp_port,
                        state_snapshot: Some(std::sync::Arc::new(served_snapshot)),
                        ..harness_config(&screenshots_dir)
                    },
                },
            ));
            app.add_systems(Startup, spawn_scene);
            app.init_resource::<ServedStats>();
            app.add_systems(Update, count_served_stats);
            app.run();
        })
        .expect("spawning the app thread");
}

/// What the served app's game logic did, for tests checking a tool's *effect*: presses of the
/// Play button the classic way (`Changed<Interaction>` reading `Pressed`), and game-clock
/// seconds spent with W held (zero while paused; exact under `step_frames`).
#[derive(Resource, Default)]
struct ServedStats {
    play_presses: u32,
    w_held_secs: f64,
}

#[expect(deprecated, reason = "the classic Interaction button pattern is what is under test")]
fn count_served_stats(
    buttons: Query<&Interaction, (With<FuzzButton>, Changed<Interaction>)>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut stats: ResMut<ServedStats>,
) {
    stats.play_presses += buttons.iter().filter(|i| **i == Interaction::Pressed).count() as u32;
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
        app.add_plugins(RemotePlugin::default());
        crate::install(&mut app, &harness_config(&screenshots_dir));
        app.add_systems(Startup, spawn_scene);
        for _ in 0..3 {
            app.update();
        }

        let mut methods: Vec<String> = app
            .world()
            .resource::<RemoteMethods>()
            .methods()
            .into_iter()
            .filter(|name| name.starts_with(&format!("{PREFIX}/")))
            .collect();
        methods.sort();
        Self {
            app,
            methods,
            screenshots_dir,
        }
    }

    /// The harness's own methods (`game/*`), sorted. `bevy_remote`'s `world.*` built-ins are
    /// upstream's surface and are not fuzzed here.
    pub fn methods(&self) -> &[String] {
        &self.methods
    }

    /// Where `game/screenshot/get` reads captures from.
    pub fn screenshots_dir(&self) -> &std::path::Path {
        &self.screenshots_dir
    }

    /// Runs a registered method the way `bevy_remote` does, without a frame in between.
    pub fn call(&mut self, method: &str, params: Option<Value>) -> Result<Value, BrpError> {
        let world = self.app.world_mut();
        let Some(id) = world.resource::<RemoteMethods>().get(method).copied() else {
            return Err(BrpError {
                code: error_codes::METHOD_NOT_FOUND,
                message: format!("method {method} not found"),
                data: None,
            });
        };
        match id {
            RemoteMethodSystemId::Instant(id) => world
                .run_system_with(id, params)
                .map_err(|err| BrpError::internal(format!("system error: {err}")))?,
            RemoteMethodSystemId::Watching(_) => Err(BrpError::internal(
                "watching methods are not driven by the glue",
            )),
        }
    }

    /// The seeded capture's path, as `game/screenshot` returns paths.
    pub fn seed_path(&self) -> String {
        self.screenshots_dir.join(SEED_CAPTURE).display().to_string()
    }

    /// Stands in for a finished `game/screenshot` call with these params (no_render can't
    /// capture): validates `crop`/`max_dimension` exactly as the method does, then records
    /// the seeded capture as the last request, so `game/screenshot/get` serves that view.
    pub fn stage_capture(&mut self, params: Option<&Value>) -> Result<(), BrpError> {
        let (crop, max_dimension) = crate::brp::parse_view_params(params)?;
        self.app.world_mut().insert_resource(crate::brp::LastCaptureParams {
            path: self.screenshots_dir.join(SEED_CAPTURE),
            crop,
            max_dimension,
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
        world.remove_resource::<crate::brp::LastCaptureParams>();
        self.app.update();
        self.app.update();
    }
}

/// Every error a harness method may answer with: a JSON-RPC code and a message. A handler
/// inventing a code (or an empty message) is a contract break the targets report.
pub fn assert_wellformed_error(method: &str, err: &BrpError) {
    let known = [
        error_codes::INVALID_PARAMS,
        error_codes::INTERNAL_ERROR,
        error_codes::METHOD_NOT_FOUND,
    ];
    assert!(
        known.contains(&err.code),
        "{method}: unexpected error code {} ({})",
        err.code,
        err.message
    );
    assert!(!err.message.trim().is_empty(), "{method}: empty error message");
}

// ---------------------------------------------------------------------------
// Structured JSON generation from fuzz bytes
// ---------------------------------------------------------------------------

/// Parameter names the handlers read — a fuzzer guessing them byte by byte would rarely get
/// past "unknown key" paths.
pub const PARAM_KEYS: &[&str] = &[
    "key", "pressed", "reset", "input", "button", "axis", "value", "x", "y", "dx", "dy",
    "unit", "camera", "crop", "max_dimension", "label", "path", "refresh", "debug_view",
    "debug_views", "text_contains", "clickable_only", "calls", "method", "params", "entities",
    "name",
];

/// String values the handlers branch on, plus path and id shapes that once mattered.
pub const PARAM_STRINGS: &[&str] = &[
    "KeyW", "KeyA", "Space", "ShiftLeft", "Enter", "Digit1", "Escape", "Left", "Right",
    "Middle", "Back", "Forward", "South", "East", "LeftTrigger2", "LeftStickX", "RightStickY",
    "move_to", "move", "button", "scroll", "line", "pixel", "depth", "normals", "wireframe",
    "physics", "motion_vectors", "deferred", "game/screenshot", "game/keyboard", "game/ui",
    "game/mouse", "world.query", "..", "../escape.png", "/etc/passwd", "a/b", "", " ",
    "1000-seed.png", "/tmp/bevy_mcp_harness_fuzz/", "4294967295", "18446744069414584320", "Play", "play", "\u{0}", "é",
];

/// Numbers at the edges the handlers convert: entity bits, `u32` casts, `f32` ranges.
pub const PARAM_NUMBERS: &[f64] = &[
    0.0, 1.0, -1.0, 0.5, -0.0, 2.0, 64.0, 640.0, 4096.0, 4097.0, 65535.0, 4294967295.0,
    4294967296.0, 9007199254740993.0, 1e308, -1e308, 1e-300, f32::MAX as f64, 3.5e38,
];

/// One JSON value, biased towards what the handlers parse. `depth` bounds nesting.
pub fn arbitrary_value(u: &mut Unstructured, depth: u32) -> ArbResult<Value> {
    let tag = if depth == 0 { u.int_in_range(0..=4)? } else { u.int_in_range(0..=8)? };
    Ok(match tag {
        0 => Value::Null,
        1 => Value::Bool(u.arbitrary()?),
        2 => arbitrary_number(u)?,
        3 => Value::String((*u.choose(PARAM_STRINGS)?).to_owned()),
        4 => Value::String(u.arbitrary::<String>()?),
        5 | 6 => Value::Object(arbitrary_object(u, depth - 1)?),
        7 => {
            let len = u.int_in_range(0..=5)?;
            Value::Array((0..len).map(|_| arbitrary_value(u, depth - 1)).collect::<ArbResult<_>>()?)
        }
        // A four-number array: the crop shape.
        _ => Value::Array((0..4).map(|_| arbitrary_number(u)).collect::<ArbResult<_>>()?),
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
                    let Ok(params) = arbitrary_params(&mut u) else { break };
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
            world.resource::<ButtonInput<KeyCode>>().get_pressed().count(),
            0,
            "reset left keys held"
        );
        assert_eq!(
            world.resource::<ButtonInput<MouseButton>>().get_pressed().count(),
            0,
            "reset left mouse buttons held"
        );
    });
}

/// The pure target: the parsers and validators that see caller input without touching a
/// `World`. The first byte picks the function; each checks its contract.
pub fn pure_target(data: &[u8]) {
    let Some((&selector, rest)) = data.split_first() else {
        return;
    };
    let mut u = Unstructured::new(rest);
    let _ = match selector % 10 {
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
            tick >= std::time::Duration::from_millis(1) && tick <= std::time::Duration::from_secs(1)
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
        let _ = tick.checked_mul(total as u32).expect("plan sleep fits a Duration");
    }
    Ok(())
}

fn check_plan_wait(u: &mut Unstructured) -> ArbResult<()> {
    let source = *u.choose(&["game_state", "game_ui", "game_screenshot", ""])?;
    let path: Option<String> = u.arbitrary()?;
    let equals = if u.arbitrary()? { Some(arbitrary_value(u, 2)?) } else { None };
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
        exp.insert("source".into(), json!(*u.choose(&["game_state", "game_ui", "nope"])?));
        if u.arbitrary()? {
            let op = *u.choose(&["eq", "ne", "gt", "gte", "lt", "lte", "exists", "text_contains", "x"])?;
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
            expectations.is_empty()
                || expectations.iter().any(|e| e["source"] == "nope"),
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
                Value::Array((0..4).map(|_| arbitrary_number(u)).collect::<ArbResult<_>>()?),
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
    dump["nodes"].as_array().map_or(0, |nodes| nodes.iter().filter(|n| &n["entity"] == entity).count())
}

/// `game/type`'s character table round-trips through the logical-key table, and the dump's
/// visible-rect cut stays inside both the node and the frame.
fn check_typing_and_clipping(u: &mut Unstructured) -> ArbResult<()> {
    let character: char = u.arbitrary()?;
    if let Some((key, shift)) = crate::brp::key_for_char(character) {
        let name = serde_json::to_value(key).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        assert_eq!(crate::brp::logical_key_for(key, &name, shift).1, Some(character.to_string()));
    }
    let [x, y, w, h, fw, fh]: [f32; 6] = u.arbitrary()?;
    let layout = bevy::math::Rect::new(x, y, x + w, y + h);
    let frame = (fw.is_finite() && fh.is_finite()).then(|| UVec2::new(fw.abs() as u32, fh.abs() as u32));
    if let Some(visible) = crate::brp::visible_rect(layout, None, frame) {
        assert!(visible.width() >= 1.0 && visible.height() >= 1.0, "{visible:?}");
        assert!(visible.min.x >= layout.min.x.min(layout.max.x) - 1e-3, "{visible:?} outside {layout:?}");
        if let Some(frame) = frame {
            assert!(visible.min.x >= 0.0 && visible.max.x <= frame.x as f32 + 1e-3, "{visible:?} off {frame}");
        }
    }
    Ok(())
}

fn check_json_path_and_equality(u: &mut Unstructured) -> ArbResult<()> {
    let a = arbitrary_value(u, 3)?;
    let b = arbitrary_value(u, 3)?;
    assert!(values_equal(&a, &a), "values_equal is reflexive: {a}");
    assert_eq!(values_equal(&a, &b), values_equal(&b, &a), "values_equal is symmetric");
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
        clean.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "label {clean:?} has a character outside [A-Za-z0-9_-]"
    );
    let crop = arbitrary_value(u, 1)?;
    if let Some([_, _, w, h]) = parse_crop(&crop) {
        assert!(w > 0 && h > 0, "a parsed crop has an area");
    }
    let _ = ui_filter(Some(&Value::Object(arbitrary_object(u, 1)?)));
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
            assert_eq!(png_dimensions(&png), Some([vw, vh]), "served size matches the PNG");
        }
    }
    Ok(())
}

fn check_markdown_sections(bytes: &[u8]) -> ArbResult<()> {
    let text = String::from_utf8_lossy(bytes);
    for (title, body) in markdown_sections(&text) {
        assert!(body.starts_with("## "), "section {title:?} body starts at its heading");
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
            crate::mcp::SequenceStep::Device(device, params) => SequenceStep::Device(device, params),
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
        crate::mcp::WaitCondition::PathEquals(path, value) => WaitCondition::PathEquals(path, value),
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

pub fn evaluate_expectations(expectations: &[Value], payloads: &Map<String, Value>) -> (u32, Vec<Value>) {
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

pub fn sanitize_label(label: &str) -> String {
    crate::brp::sanitize_label(label)
}

pub fn parse_crop(value: &Value) -> Option<[u32; 4]> {
    crate::brp::parse_crop(value)
}

/// An entity id param as the handlers parse it (`brp::EntityParam`).
pub fn parse_entity_param(value: &Value) -> Result<Entity, BrpError> {
    crate::brp::parse_params::<crate::brp::EntityParam>(Some(value.clone())).map(|param| param.0)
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
pub fn ui_filter(params: Option<&Value>) -> Result<(bool, Option<String>), BrpError> {
    let params = crate::brp::parse_params::<crate::brp::UiParams>(params.cloned())?;
    let filter = crate::brp::UiFilter::from_params(&params);
    Ok((filter.clickable_only, filter.text_contains))
}

pub fn logical_key(key: KeyCode, name: &str, shift: bool) -> (bevy::input::keyboard::Key, Option<String>) {
    crate::brp::logical_key_for(key, name, shift)
}

/// `game/type`'s character → (key, needs Shift) map.
pub fn key_for_char(character: char) -> Option<(KeyCode, bool)> {
    crate::brp::key_for_char(character)
}
