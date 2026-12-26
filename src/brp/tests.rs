//! Regression tests for the BRP game tools (`super` = `crate::brp`).
//!
//! Two tiers, per the 0.4.0 test-suite decision:
//!
//! - **Tier 1 — pure functions**: hand-maintained name tables (a bevy rename/addition fails
//!   the exhaustive-variant matches at compile time, not in a live session), the crop/downscale
//!   math that had two coordinate-space bugs, the alignment block, the UI filter and the
//!   unchanged-suppression hash.
//! - **Tier 2 — `no_render` test scenes**: the render-less composition (UI layout and picking
//!   are render-free logic) booted for real, then `ui_dump_snapshot`/`entities_on_screen_data`
//!   asserted over constructed trees and component states. The `Interaction`/`Hovered`/
//!   `Pressed` projection is not a state machine in our code — it is a pure projection of
//!   component state — so tests drive it by inserting components directly.
//!
//! Captures run to completion here by firing `ScreenshotCaptured` with a small image (the
//! render app's one contribution): the encode, the camera and debug-view restores, marks.
//! What the GPU draws is `tests/render.rs` (a Vulkan device; lavapipe in CI); the MCP HTTP
//! layer is `tests/network.rs`.

use bevy::app::TaskPoolPlugin;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{InheritedVisibility, ViewVisibility};
use bevy::diagnostic::FrameCountPlugin;
use bevy::ecs::system::In;
use bevy::input::gamepad::{GamepadAxis, GamepadButton};
use bevy::input::mouse::MouseButton;
use bevy::math::{Mat4, UVec2, Vec3, Vec3A};
use bevy::picking::backend::HitData;
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::time::TimePlugin;
use bevy::ui::Pressed;
use bevy::window::ExitCondition;
use serde_json::json;

// ---------------------------------------------------------------------------
// Tier 1: name tables — exhaustive-variant matches fail to COMPILE when bevy
// gains a variant the parse table doesn't know about (the migration guard).
// ---------------------------------------------------------------------------

/// Every `GamepadButton` variant except `Other` — the exact set the mock must serve. Written as
/// an exhaustive match WITHOUT a wildcard: a new bevy variant is a compile error here, which
/// forces the `parse_gamepad_button` table update instead of leaving a button unreachable.
fn gamepad_button_name(button: &GamepadButton) -> &str {
    match button {
        GamepadButton::South => "South",
        GamepadButton::East => "East",
        GamepadButton::North => "North",
        GamepadButton::West => "West",
        GamepadButton::C => "C",
        GamepadButton::Z => "Z",
        GamepadButton::LeftTrigger => "LeftTrigger",
        GamepadButton::LeftTrigger2 => "LeftTrigger2",
        GamepadButton::RightTrigger => "RightTrigger",
        GamepadButton::RightTrigger2 => "RightTrigger2",
        GamepadButton::Select => "Select",
        GamepadButton::Start => "Start",
        GamepadButton::Mode => "Mode",
        GamepadButton::LeftThumb => "LeftThumb",
        GamepadButton::RightThumb => "RightThumb",
        GamepadButton::DPadUp => "DPadUp",
        GamepadButton::DPadDown => "DPadDown",
        GamepadButton::DPadLeft => "DPadLeft",
        GamepadButton::DPadRight => "DPadRight",
        GamepadButton::Other(_) => unreachable!("Other buttons are not mockable by name"),
    }
}

#[test]
fn gamepad_button_table_covers_every_variant() {
    let all = [
        GamepadButton::South,
        GamepadButton::East,
        GamepadButton::North,
        GamepadButton::West,
        GamepadButton::C,
        GamepadButton::Z,
        GamepadButton::LeftTrigger,
        GamepadButton::LeftTrigger2,
        GamepadButton::RightTrigger,
        GamepadButton::RightTrigger2,
        GamepadButton::Select,
        GamepadButton::Start,
        GamepadButton::Mode,
        GamepadButton::LeftThumb,
        GamepadButton::RightThumb,
        GamepadButton::DPadUp,
        GamepadButton::DPadDown,
        GamepadButton::DPadLeft,
        GamepadButton::DPadRight,
    ];
    assert_eq!(all.len(), 19, "the mock's documented button count");
    for button in all {
        assert_eq!(
            super::parse_gamepad_button(gamepad_button_name(&button))
                .map(|parsed| parsed == button),
            Some(true),
            "{}",
            gamepad_button_name(&button)
        );
    }
    assert_eq!(super::parse_gamepad_button("Nonsense"), None);
    assert_eq!(super::parse_gamepad_button(""), None);
}

#[test]
fn gamepad_axis_table_covers_every_variant() {
    let all = [
        (GamepadAxis::LeftStickX, "LeftStickX"),
        (GamepadAxis::LeftStickY, "LeftStickY"),
        (GamepadAxis::LeftZ, "LeftZ"),
        (GamepadAxis::RightStickX, "RightStickX"),
        (GamepadAxis::RightStickY, "RightStickY"),
        (GamepadAxis::RightZ, "RightZ"),
    ];
    assert_eq!(all.len(), 6, "the mock's documented axis count");
    for (axis, name) in all {
        assert_eq!(
            super::parse_gamepad_axis(name).map(|parsed| parsed == axis),
            Some(true)
        );
    }
    assert_eq!(super::parse_gamepad_axis("Nonsense"), None);
}

#[test]
fn mouse_button_table_matches_documented_names() {
    let all = [
        (MouseButton::Left, "Left"),
        (MouseButton::Right, "Right"),
        (MouseButton::Middle, "Middle"),
        (MouseButton::Back, "Back"),
        (MouseButton::Forward, "Forward"),
    ];
    for (button, name) in all {
        assert_eq!(
            super::parse_mouse_button(name).map(|parsed| parsed == button),
            Some(true)
        );
    }
    // `Other` devices exist in bevy but are unreachable by name — documented.
    assert_eq!(super::parse_mouse_button("Other"), None);
    // The three click-capable buttons drive bevy_picking's pointer buttons; the rest don't.
    assert_eq!(
        super::mouse_button_to_pointer_button(MouseButton::Left),
        Some(bevy::picking::pointer::PointerButton::Primary)
    );
    assert_eq!(
        super::mouse_button_to_pointer_button(MouseButton::Right),
        Some(bevy::picking::pointer::PointerButton::Secondary)
    );
    assert_eq!(
        super::mouse_button_to_pointer_button(MouseButton::Middle),
        Some(bevy::picking::pointer::PointerButton::Middle)
    );
    assert_eq!(
        super::mouse_button_to_pointer_button(MouseButton::Back),
        None
    );
    assert_eq!(
        super::mouse_button_to_pointer_button(MouseButton::Other(9)),
        None
    );
}

// Feature-gated: CI's `cargo build --all-targets` runs WITHOUT --all-features, and the
// render_debug module (plus bevy_dev_tools) doesn't exist there.
#[cfg(feature = "render_debug")]
#[test]
fn render_debug_mode_table_round_trips_every_mode() {
    use super::render_debug;
    use bevy_dev_tools::render_debug::RenderDebugMode;
    // Exhaustive (no wildcard): a new bevy_dev_tools mode is a compile error here.
    let all: Vec<(&str, RenderDebugMode)> = vec![
        ("depth", RenderDebugMode::Depth),
        ("normals", RenderDebugMode::Normal),
        ("motion_vectors", RenderDebugMode::MotionVectors),
        ("deferred", RenderDebugMode::Deferred),
        ("deferred_base_color", RenderDebugMode::DeferredBaseColor),
        ("deferred_emissive", RenderDebugMode::DeferredEmissive),
        (
            "deferred_metallic_roughness",
            RenderDebugMode::DeferredMetallicRoughness,
        ),
        (
            "depth_pyramid",
            RenderDebugMode::DepthPyramid { mip_level: 0 },
        ),
    ];
    for (name, mode) in all {
        assert_eq!(render_debug::parse_mode(name), Ok(mode), "{name}");
    }
    assert!(render_debug::parse_mode("Nonsense").is_err());
    // `"wireframe"`/`"physics"` are handled by their own branches — never overlay modes.
    assert!(render_debug::parse_mode("wireframe").is_err());
    assert!(render_debug::parse_mode("physics").is_err());

    // Prepass requirements per mode (the deferred-runner's warm-up contract).
    assert!(render_debug::required_prepasses(&RenderDebugMode::Depth).contains(&"DepthPrepass"));
    assert!(render_debug::required_prepasses(&RenderDebugMode::Normal).contains(&"NormalPrepass"));
    assert!(
        render_debug::required_prepasses(&RenderDebugMode::MotionVectors)
            .contains(&"MotionVectorPrepass")
    );
    assert!(
        render_debug::required_prepasses(&RenderDebugMode::Deferred).contains(&"DeferredPrepass")
    );
    assert!(
        render_debug::required_prepasses(&RenderDebugMode::DepthPyramid { mip_level: 2 })
            .contains(&"DepthPrepass")
    );
}

// ---------------------------------------------------------------------------
// Tier 1: parse_crop — clamped-intersection contract at the parse boundary.
// ---------------------------------------------------------------------------

#[test]
fn parse_crop_accepts_valid_rects_and_rounds() {
    assert_eq!(
        super::parse_crop(&json!([10, 20, 300, 400])),
        Some([10, 20, 300, 400])
    );
    // Floats round to pixels.
    assert_eq!(
        super::parse_crop(&json!([10.4, 20.6, 0.5, 1.5])),
        Some([10, 21, 1, 2])
    );
    // A zero-size crop (after rounding) is rejected: it used to be served as a 1×1 image
    // with a meaningless coordinate_scale.
    assert_eq!(super::parse_crop(&json!([0, 0, 0, 0])), None);
    assert_eq!(super::parse_crop(&json!([5, 5, 0.4, 3])), None);
    assert_eq!(super::parse_crop(&json!([0, 0, 1, 1])), Some([0, 0, 1, 1]));
}

#[test]
fn parse_crop_rejects_malformed_input() {
    assert_eq!(super::parse_crop(&json!([1, 2, 3])), None, "wrong length");
    assert_eq!(super::parse_crop(&json!([1, 2, 3, 4, 5])), None, "too long");
    assert_eq!(super::parse_crop(&json!([-1, 0, 0, 0])), None, "negative");
    assert_eq!(
        super::parse_crop(&json!([0, 0, 0, "x"])),
        None,
        "non-numeric"
    );
    // Non-finite floats are rejected (a NaN crop would poison every later comparison).
    assert_eq!(super::parse_crop(&json!([0, 0, 0, f64::NAN])), None);
    assert_eq!(super::parse_crop(&json!([0, 0, f64::INFINITY, 1])), None);
    assert_eq!(super::parse_crop(&json!("not an array")), None);
    assert_eq!(super::parse_crop(&json!(null)), None);
}

// ---------------------------------------------------------------------------
// Tier 1: encode_served_view — the crop-then-downscale math (the persistent
// record stays full-resolution; this is only what the agent is served).
// ---------------------------------------------------------------------------

/// A 4x2 PNG of distinct per-pixel colors (deterministic content for crop assertions).
pub(crate) fn tiny_png(width: u32, height: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let r = (x * 40) as u8;
            let g = (y * 100 + 20) as u8;
            let b = (x * 10 + y * 30 + 5) as u8;
            img.put_pixel(x, y, image::Rgba([r, g, b, 255]));
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn decode_dims(png: &[u8]) -> (u32, u32) {
    let img = image::load_from_memory(png).unwrap();
    (img.width(), img.height())
}

#[test]
fn served_view_without_params_is_identity() {
    let png = tiny_png(4, 2);
    let (bytes, size) = super::encode_served_view(&png, None, None).unwrap();
    assert_eq!(size, [4, 2]);
    assert_eq!(decode_dims(&bytes), (4, 2));
    // Re-encoding is deterministic (same pixels → same bytes → unchanged-suppression works).
    let (bytes2, _) = super::encode_served_view(&png, None, None).unwrap();
    assert_eq!(bytes, bytes2);
}

#[test]
fn served_view_crop_takes_the_sub_rect() {
    let png = tiny_png(4, 2);
    // Crop [2, 0, 2, 2]: right half. The crop is applied before any resize, in pixel space.
    let (bytes, size) = super::encode_served_view(&png, Some([2, 0, 2, 2]), None).unwrap();
    assert_eq!(size, [2, 2]);
    let img = image::load_from_memory(&bytes).unwrap().to_rgb8();
    let source = image::load_from_memory(&png).unwrap().to_rgb8();
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        assert_eq!(
            img.get_pixel(x, y),
            source.get_pixel(x + 2, y),
            "crop must preserve pixel identity (crop before resize)"
        );
    }
}

#[test]
fn served_view_crop_clamps_out_of_range_rects() {
    let png = tiny_png(4, 2);
    // A rect hanging off the frame degrades to the intersection, not a panic.
    let (_, size) = super::encode_served_view(&png, Some([2, 1, 100, 100]), None).unwrap();
    assert_eq!(size, [2, 1], "intersection of [2,1,100,100] with 4x2");
    let (_, size) = super::encode_served_view(&png, Some([100, 100, 10, 10]), None).unwrap();
    assert_eq!(size, [1, 1], "fully out of range degrades to a 1px pixel");
}

#[test]
fn served_view_downscale_fits_the_long_edge_preserving_aspect() {
    let png = tiny_png(320, 160);
    let (bytes, size) = super::encode_served_view(&png, None, Some(64)).unwrap();
    let (w, h) = decode_dims(&bytes);
    assert_eq!(size, [w, h]);
    assert!(w.max(h) <= 64, "long edge fits max_dimension");
    assert_eq!(w, 64);
    assert_eq!(h, 32, "aspect preserved within rounding");
    // At-or-below the limit: no upscale.
    let (_, size) = super::encode_served_view(&png, None, Some(1000)).unwrap();
    assert_eq!(size, [320, 160]);
}

#[test]
fn served_view_applies_crop_before_resize() {
    let png = tiny_png(320, 160);
    // Cropping a 160x160 region then asking for 64: the crop's long edge (160) is what scales,
    // not the frame's — a cropped region keeps full effective resolution.
    let (bytes, size) = super::encode_served_view(&png, Some([0, 0, 160, 160]), Some(64)).unwrap();
    let (w, h) = decode_dims(&bytes);
    assert_eq!((w, h), (64, 64));
    assert_eq!(size, [64, 64]);
}

#[test]
fn served_view_rejects_non_png_gracefully() {
    assert!(super::encode_served_view(b"not a png", None, None).is_none());
}

// ---------------------------------------------------------------------------
// Tier 1: screenshot_get_alignment — the coordinate-mapping block.
// ---------------------------------------------------------------------------

#[test]
fn alignment_unknowable_scale_without_capture_size() {
    let mut world = World::new();
    let png = tiny_png(1280, 800);
    let alignment = super::screenshot_get_alignment(&mut world, &png, Some([640, 400]), None, None);
    // A downscaled view with no capture-size resource and no crop: the coordinate space is
    // unknowable — the harness reports null rather than guessing 1.0.
    assert_eq!(alignment["png_size"], json!([1280, 800]));
    assert_eq!(
        alignment["capture_size"],
        json!(null),
        "no CaptureTarget resource"
    );
    assert_eq!(alignment["view"]["size"], json!([640, 400]));
    assert_eq!(alignment["view"]["crop"], json!(null));
    assert_eq!(alignment["view"]["coordinate_scale"], json!(null));
}

#[test]
fn alignment_reports_downscale_and_crop_scales() {
    let mut world = World::new();
    let png = tiny_png(640, 400);
    let alignment =
        super::screenshot_get_alignment(&mut world, &png, Some([640, 400]), None, Some(640));
    assert_eq!(alignment["view"]["max_dimension"], json!(640));
    // capture_size unknown (no resource) → the scale is genuinely unknowable → null.
    assert_eq!(alignment["view"]["coordinate_scale"], json!(null));

    // With a crop: scale = crop.w / view.w (crop applies before resize).
    let alignment = super::screenshot_get_alignment(
        &mut world,
        &png,
        Some([200, 150]),
        Some([200, 150, 400, 300]),
        Some(200),
    );
    assert_eq!(alignment["view"]["coordinate_scale"], json!(2.0));

    // With a capture target present feeds the scale even without a crop.
    let mut world = World::new();
    world.insert_resource(super::CaptureTarget(Handle::default()));
    let mut images = bevy::asset::Assets::default();
    images
        .insert(
            world.resource::<super::CaptureTarget>().0.id(),
            bevy::image::Image::new(
                bevy::render::render_resource::Extent3d {
                    width: 1280,
                    height: 800,
                    depth_or_array_layers: 1,
                },
                bevy::render::render_resource::TextureDimension::D2,
                vec![0; 1280 * 800 * 4],
                bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
                bevy::asset::RenderAssetUsages::default(),
            ),
        )
        .unwrap();
    world.insert_resource(images);
    let png = tiny_png(640, 400);
    let alignment = super::screenshot_get_alignment(&mut world, &png, Some([640, 400]), None, None);
    assert_eq!(alignment["capture_size"], json!([1280, 800]));
    assert_eq!(alignment["view"]["coordinate_scale"], json!(2.0));
}

#[test]
fn alignment_parses_png_ihdr_and_rejects_garbage() {
    let mut world = World::new();
    let png = tiny_png(32, 16);
    let alignment = super::screenshot_get_alignment(&mut world, &png, Some([32, 16]), None, None);
    assert_eq!(alignment["png_size"], json!([32, 16]));
    // Garbage bytes: no IHDR to read; the served view is the raw bytes.
    let alignment = super::screenshot_get_alignment(&mut world, b"junk", None, None, None);
    assert_eq!(alignment["png_size"], json!(null));
    assert_eq!(alignment["view"]["size"], json!(null));
}

// ---------------------------------------------------------------------------
// Tier 1: UiFilter and the unchanged-suppression hash.
// ---------------------------------------------------------------------------

#[test]
fn ui_filter_parses_params() {
    let filter = |params: Option<serde_json::Value>| {
        super::parse_params::<super::UiParams>(params).map(|p| super::UiFilter::from_params(&p))
    };
    let f = filter(Some(
        json!({"clickable_only": true, "text_contains": "  Play  "}),
    ))
    .unwrap();
    assert!(f.clickable_only);
    assert_eq!(
        f.text_contains.as_deref(),
        Some("play"),
        "trimmed and lowercased"
    );
    let f = filter(Some(json!({"text_contains": ""}))).unwrap();
    assert!(!f.clickable_only);
    assert_eq!(f.text_contains, None, "empty string means no filter");
    for empty in [
        Some(json!({})),
        None,
        Some(serde_json::Value::Null),
        Some(json!({"text_contains": null})),
    ] {
        let f = filter(empty.clone()).unwrap();
        assert!(!f.clickable_only && f.text_contains.is_none(), "{empty:?}");
    }
    // A wrongly typed filter is the caller's mistake, named — it used to be silently ignored.
    let err = filter(Some(json!({"clickable_only": "yes"})))
        .err()
        .expect("an error");
    assert_eq!(err.code, crate::MethodError::INVALID_PARAMS);
    assert!(
        err.message.starts_with("clickable_only: invalid type"),
        "{}",
        err.message
    );
}

/// `game/ui`'s filter as the handler builds it.
fn ui_filter(params: Option<serde_json::Value>) -> super::UiFilter {
    super::UiFilter::from_params(&super::parse_params(params).unwrap())
}

#[test]
fn ui_filter_keeps_semantics() {
    let all = ui_filter(None);
    assert!(all.keeps(Some("anything"), false));
    assert!(all.keeps(None, false));

    let clickable = ui_filter(Some(json!({"clickable_only": true})));
    assert!(clickable.keeps(None, true));
    assert!(
        !clickable.keeps(Some("Play"), false),
        "non-clickable dropped"
    );

    let text = ui_filter(Some(json!({"text_contains": "play"})));
    assert!(text.keeps(Some("PLAY"), false), "case-insensitive");
    assert!(text.keeps(Some("Replay"), false), "substring");
    assert!(!text.keeps(Some("Pause"), false));
    assert!(!text.keeps(None, false), "no text, no match");
    assert!(
        !text.keeps(None, true),
        "clickable without text still filtered"
    );

    let both = ui_filter(Some(
        json!({"clickable_only": true, "text_contains": "play"}),
    ));
    assert!(both.keeps(Some("Play"), true), "both conditions met");
    assert!(
        !both.keeps(Some("Play"), false),
        "text matches but not clickable"
    );
    assert!(!both.keeps(Some("Pause"), true));
}

#[test]
fn hash_value_is_deterministic_and_sensitive() {
    let a = json!({"nodes": [{"text": "Play", "rect": [1, 2, 3, 4]}]});
    // Deterministic across calls (serde_json objects are BTreeMaps — key order insensitive).
    assert_eq!(super::hash_value(&a), super::hash_value(&a.clone()));
    let reordered = json!({"nodes": [{"rect": [1, 2, 3, 4], "text": "Play"}]});
    assert_eq!(
        super::hash_value(&a),
        super::hash_value(&reordered),
        "object key order must not change the hash (suppress identical re-reads)"
    );
    // Any node change → different hash (a state change must re-serve the dump).
    let changed = json!({"nodes": [{"text": "Pause", "rect": [1, 2, 3, 4]}]});
    assert_ne!(super::hash_value(&a), super::hash_value(&changed));
    let rect_moved = json!({"nodes": [{"text": "Play", "rect": [2, 2, 3, 4]}]});
    assert_ne!(super::hash_value(&a), super::hash_value(&rect_moved));
    // Array order matters (back-to-front render order is meaningful).
    let swapped = json!({"nodes": [{"text": "Pause", "rect": [1, 2, 3, 4]}, {"text": "Play", "rect": [1, 2, 3, 4]}]});
    assert_ne!(super::hash_value(&a), super::hash_value(&swapped));
}

// ---------------------------------------------------------------------------
// Tier 2: the no_render test scene — the render-less composition booted for
// real, the dump asserted over constructed trees and component states.
// ---------------------------------------------------------------------------

/// The render-less composition from `examples/headless.rs` (UI layout and picking are
/// render-free logic): booted here so tests exercise the REAL dump path — `UiStack`,
/// `ComputedNode`, the bootstrap UI camera, the shim — not a mock world.
pub(crate) fn no_render_app() -> App {
    no_render_app_with(|_| {})
}

/// A fresh run folder for a test app, under the temp dir (an app without one would make a
/// run folder in the working directory).
pub(crate) fn test_run_dir() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir()
        .join("bevy_mcp_harness_tests")
        .join(format!(
            "run-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// [`no_render_app`] with the harness config adjusted first.
pub(crate) fn no_render_app_with(edit: impl FnOnce(&mut crate::McpHarnessConfig)) -> App {
    let mut config = crate::McpHarnessConfig {
        offscreen: crate::OffscreenMode::Owned(crate::DEFAULT_OFFSCREEN_SIZE),
        no_render: true,
        // In-process only: no port to fight over between parallel tests.
        mcp_listener: false,
        // In a folder of its own: the overlay's Runs view lists the run folder's parent, and
        // a shared one listed every run any test left in the temp directory (thousands:
        // half a second a frame with the view open).
        run_dir: Some(test_run_dir().join("run")),
        // Parallel tests share the run folder: a test that records says where.
        #[cfg(feature = "record")]
        record: crate::RecordMode::Off,
        ..Default::default()
    };
    // The person's saved bindings live in the working directory: not a test's to read.
    #[cfg(feature = "overlay")]
    {
        config.overlay_bindings.file = None;
    }
    edit(&mut config);
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        FrameCountPlugin,
        TimePlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        },
        bevy::asset::AssetPlugin::default(),
        bevy::text::TextPlugin,
        bevy::ui::UiPlugin,
        // The widgets' text-input systems read `InputFocus`.
        bevy::input_focus::InputFocusPlugin,
        bevy::ui_widgets::UiWidgetsPlugins,
        bevy::input::InputPlugin,
        bevy::picking::PickingPlugin,
        bevy::picking::input::PointerInputPlugin,
        bevy::picking::InteractionPlugin,
        crate::BevyMcpHarnessPlugin { config },
    ));
    // `UiPlugin`'s Image-widget sizing systems read `Assets<TextureAtlasLayout>`; a render-side
    // plugin normally registers it (see examples/headless.rs for the same init).
    app.init_asset::<bevy::image::TextureAtlasLayout>();
    app
}

/// ADR 0020: the harness adds no BRP — neither of `bevy_remote`'s plugins, so no listener
/// and no `RemoteMethods` with `game/*` in it — and its methods are in its own registry.
#[test]
fn the_harness_adds_no_brp() {
    let mut app = no_render_app();
    app.update();
    assert!(!app.is_plugin_added::<bevy::remote::RemotePlugin>());
    assert!(!app.is_plugin_added::<bevy::remote::http::RemoteHttpPlugin>());
    assert!(
        !app.world()
            .contains_resource::<bevy::remote::RemoteMethods>()
    );
    let methods = app.world().resource::<crate::dispatch::HarnessMethods>();
    assert!(methods.0.contains_key("game/ui"), "{:?}", methods.names());
    assert_eq!(
        crate::dispatch::run(app.world_mut(), "world.query", None)
            .unwrap_err()
            .code,
        crate::MethodError::METHOD_NOT_FOUND,
        "bevy_remote's built-ins are not the harness's"
    );
}

/// One interactive widget button with a text label child, at a known position. Carries the
/// legacy `Interaction` (the harness's default `clickable` convention) so the row is kept;
/// state tests layer the bevy-0.20 components on top.
fn spawn_button(commands: &mut Commands) -> (Entity, Entity) {
    let button = commands
        .spawn((
            #[expect(deprecated)]
            bevy::ui::Interaction::None,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(560.0),
                top: Val::Px(360.0),
                width: Val::Px(160.0),
                height: Val::Px(80.0),
                ..default()
            },
            BackgroundColor(Color::srgb(0.2, 0.4, 0.8)),
        ))
        .id();
    let label = commands
        .spawn((
            Node::default(),
            ChildOf(button),
            Text::new("Play"),
            TextFont {
                font_size: FontSize::Px(32.0),
                ..default()
            },
        ))
        .id();
    (button, label)
}

/// The button and its label, resolved through the real hierarchy (ChildOf) — the label is the
/// only (Node, Text) entity; the button is its parent. (A `(Entity, Entity)` query with
/// `With<Node> + With<Text>` returns the LABEL twice — both tuple elements are the same
/// entity — which would silently aim every state insert at the label.)
fn button_and_label(world: &mut World) -> (Entity, Entity) {
    world
        .query_filtered::<(Entity, &ChildOf), (With<Text>, With<Node>)>()
        .single(world)
        .map(|(label, child_of)| (child_of.0, label))
        .expect("the button + label pair")
}

/// The dump through the real `ui_dump_method` (params, filters, suppression).
fn dump_ui(world: &mut World, params: serde_json::Value) -> serde_json::Value {
    super::ui_dump_method(In(Some(params)), world).unwrap()
}

fn rows(dump: &serde_json::Value) -> Vec<&serde_json::Value> {
    dump["nodes"]
        .as_array()
        .map(|nodes| nodes.iter().collect())
        .unwrap_or_default()
}

fn row<'a>(dump: &'a serde_json::Value, text: &str) -> &'a serde_json::Value {
    rows(dump)
        .into_iter()
        .find(|row| row["text"] == json!(text))
        .unwrap_or_else(|| panic!("no row with text {text:?} in {}", dump["nodes"]))
}

/// `button_interacts` marks the button (bevy 0.20 widget state, no legacy components).
fn button_row_interactions(dump: &serde_json::Value) -> Vec<String> {
    rows(dump)
        .iter()
        .map(|row| row["interaction"].as_str().unwrap_or("").to_owned())
        .collect()
}

/// Marks `entity` hovered in the hover map (the authoritative hover source in bevy 0.20 —
/// the `Hovered` component is opt-in and never auto-inserted).
fn set_hovered(world: &mut World, hovered: Entity, camera: Entity) {
    let mut hits = bevy::ecs::entity::EntityHashMap::default();
    hits.insert(hovered, HitData::new(camera, 0.0, None, None));
    world.insert_resource(HoverMap(bevy::platform::collections::HashMap::from([(
        bevy::picking::pointer::PointerId::Mouse,
        hits,
    )])));
}

#[test]
fn no_render_scene_boots_and_dumps_a_button() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    // The canary: the composition boots, lays out, and the dump reads it. The bevy-0.20
    // migration's `InputFocus` panic and the double-plugin-add panic would have died here.
    let dump = dump_ui(app.world_mut(), json!({}));
    let row = row(&dump, "Play");
    assert_eq!(row["clickable"], json!(true), "the button is interactive");
    assert_eq!(row["interaction"], json!("Idle"));
    let rect: Vec<i64> = row["rect"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!(rect, [560, 360, 160, 80], "laid-out rect in pixel space");
}

#[test]
fn dump_interaction_state_machine() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    let camera = app
        .world_mut()
        .query_filtered::<Entity, With<Camera>>()
        .single(app.world())
        .expect("the harness's bootstrap UI camera");
    let (button, label) = button_and_label(app.world_mut());

    // Idle baseline.
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Play")["interaction"], json!("Idle"));

    // Hover the LABEL child: picking hovers the topmost node, and the kept interactive
    // ancestor (the button) must read Hovered — this is the bevy-0.20 gap that read Idle.
    // (No `app.update()` after the insert: the picking hover systems recompute the map from
    // pointer input, which has no hits here — the inserted map IS the fixture.)
    set_hovered(app.world_mut(), label, camera);
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Play")["interaction"], json!("Hovered"));

    // Press (the widget's `Pressed` component on the button) — beats Hovered.
    app.world_mut().entity_mut(button).insert(Pressed);
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Play")["interaction"], json!("Pressed"));

    // Release: back to Hovered.
    app.world_mut().entity_mut(button).remove::<Pressed>();
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Play")["interaction"], json!("Hovered"));

    // Pointer away: Idle again.
    world_clear_hover(app.world_mut());
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Play")["interaction"], json!("Idle"));
}

fn world_clear_hover(world: &mut World) {
    world.remove_resource::<HoverMap>();
}

/// The legacy convention still reads: `Interaction` (deprecated but maintained) is what
/// non-widget hosts use; its Pressed/Hovered map into the same field.
#[test]
fn dump_reads_legacy_interaction() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    // Insert AFTER the last update: `ui_focus_system` resets `Interaction` to `None` every
    // frame for nodes the cursor isn't over — same live behavior as a real host.
    let (button, _) = button_and_label(app.world_mut());
    #[expect(deprecated)]
    app.world_mut()
        .entity_mut(button)
        .insert(bevy::ui::Interaction::Hovered);
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(
        row(&dump, "Play")["interaction"],
        json!("Hovered"),
        "dump: {dump}"
    );
}

/// The fold must not hide a pressed state behind a stronger-looking sibling, and Pressed
/// must beat Hovered regardless of which node carries them.
#[test]
fn dump_pressed_beats_hovered_across_subtree() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    let camera = app
        .world_mut()
        .query_filtered::<Entity, With<Camera>>()
        .single(app.world())
        .unwrap();
    let (button, label) = button_and_label(app.world_mut());
    // Label hovered, button pressed: the strongest subtree state wins.
    set_hovered(app.world_mut(), label, camera);
    app.world_mut().entity_mut(button).insert(Pressed);
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Play")["interaction"], json!("Pressed"));
}

#[test]
fn dump_filters_and_unchanged_suppression() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    // clickable_only keeps the interactive row.
    let dump = dump_ui(app.world_mut(), json!({"clickable_only": true}));
    assert_eq!(rows(&dump).len(), 1);
    // text_contains: hit and miss.
    let dump = dump_ui(
        app.world_mut(),
        json!({"refresh": true, "text_contains": "play"}),
    );
    assert_eq!(rows(&dump).len(), 1);
    let dump = dump_ui(
        app.world_mut(),
        json!({"refresh": true, "text_contains": "pause"}),
    );
    assert_eq!(rows(&dump).len(), 0);

    // Unchanged suppression: an identical re-read omits `nodes`; a state change re-serves.
    let first = dump_ui(app.world_mut(), json!({"refresh": true}));
    assert!(first["nodes"].is_array());
    let second = dump_ui(app.world_mut(), json!({}));
    assert_eq!(second["unchanged"], json!(true));
    assert_eq!(second["node_count"], json!(1));
    assert!(second["nodes"].is_null());
    // A hover changes the interaction field → different hash → full dump.
    let camera = app
        .world_mut()
        .query_filtered::<Entity, With<Camera>>()
        .single(app.world())
        .unwrap();
    let (_, label) = button_and_label(app.world_mut());
    set_hovered(app.world_mut(), label, camera);
    let third = dump_ui(app.world_mut(), json!({}));
    assert_eq!(third["unchanged"], json!(null));
    assert_eq!(row(&third, "Play")["interaction"], json!("Hovered"));
}

#[test]
fn dump_serves_the_clickable_hook() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        FrameCountPlugin,
        TimePlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        },
        bevy::asset::AssetPlugin::default(),
        bevy::text::TextPlugin,
        bevy::ui::UiPlugin,
        bevy::input_focus::InputFocusPlugin,
        bevy::ui_widgets::UiWidgetsPlugins,
        bevy::input::InputPlugin,
        bevy::picking::PickingPlugin,
        bevy::picking::input::PointerInputPlugin,
        bevy::picking::InteractionPlugin,
        crate::BevyMcpHarnessPlugin {
            config: crate::McpHarnessConfig {
                offscreen: crate::OffscreenMode::Owned(crate::DEFAULT_OFFSCREEN_SIZE),
                no_render: true,
                // In-process only: no port to fight over between parallel tests.
                mcp_listener: false,
                run_dir: Some(test_run_dir().join("run")),
                #[cfg(feature = "record")]
                record: crate::RecordMode::Off,
                // A host convention without `Interaction`: the widget button.
                clickable: Some(std::sync::Arc::new(|world, entity| {
                    world.get::<bevy::ui_widgets::Button>(entity).is_some()
                })),
                ..Default::default()
            },
        },
    ));
    // Same render-side gap as `no_render_app`.
    app.init_asset::<bevy::image::TextureAtlasLayout>();
    app.add_systems(Startup, |mut commands: Commands| {
        commands.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(100.0),
                top: Val::Px(100.0),
                width: Val::Px(64.0),
                height: Val::Px(32.0),
                ..default()
            },
            bevy::ui_widgets::Button,
            children![(
                Node::default(),
                Text::new("Start"),
                TextFont {
                    font_size: FontSize::Px(24.0),
                    ..default()
                },
            )],
        ));
    });
    for _ in 0..3 {
        app.update();
    }
    let dump = dump_ui(app.world_mut(), json!({}));
    assert_eq!(row(&dump, "Start")["clickable"], json!(true));
}

// ---------------------------------------------------------------------------
// Tier 2: entities_on_screen projection — the local-space Aabb and depth math
// (two real bugs found in this code path), verified against a hand-computed
// camera (the `computed` fields are exactly what the render app writes).
// ---------------------------------------------------------------------------

/// A synthetic 3D camera at the origin looking down -Z (bevy's RH convention), 90° vertical
/// fov over a 100x100 viewport: a point at view-space (0, 0, -d) projects to the center, and
/// world offset ±d/√2 at that depth lands on the frame edge.
fn projection_camera(world: &mut World) -> Entity {
    let fov: f32 = std::f32::consts::FRAC_PI_2;
    #[expect(deprecated)] // glam renamed the constructor; the matrix shape is what the test needs
    let clip_from_view = Mat4::perspective_rh(fov, 1.0, 0.1, 100.0);
    world
        .spawn((
            Camera {
                computed: bevy::camera::ComputedCameraValues {
                    clip_from_view,
                    target_info: Some(bevy::camera::RenderTargetInfo {
                        physical_size: UVec2::splat(100),
                        scale_factor: 1.0,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            },
            bevy::camera::Camera3d::default(),
            GlobalTransform::default(),
        ))
        .id()
}

fn aabb_entity(
    world: &mut World,
    name: &str,
    translation: Vec3,
    center: Vec3,
    half_extents: f32,
) -> Entity {
    world
        .spawn((
            Aabb {
                center: Vec3A::from(center),
                half_extents: Vec3A::splat(half_extents),
            },
            GlobalTransform::from_translation(translation),
            InheritedVisibility::VISIBLE,
            ViewVisibility::VISIBLE,
            Name::new(name.to_string()),
        ))
        .id()
}

fn visible_entities(world: &mut World) -> Vec<(String, [f64; 2], [f64; 4], f64)> {
    super::screenshot_get_entities(world)
        .as_array()
        .expect("entities array")
        .iter()
        .map(|e| {
            (
                e["name"].as_str().unwrap().to_owned(),
                [
                    e["center"][0].as_f64().unwrap(),
                    e["center"][1].as_f64().unwrap(),
                ],
                [
                    e["bounding_box"][0].as_f64().unwrap(),
                    e["bounding_box"][1].as_f64().unwrap(),
                    e["bounding_box"][2].as_f64().unwrap(),
                    e["bounding_box"][3].as_f64().unwrap(),
                ],
                e["depth"].as_f64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn projection_projects_local_aabbs_through_the_world_transform() {
    let mut world = World::new();
    projection_camera(&mut world);
    // An entity whose LOCAL aabb is offset: world center must be local + translation —
    // this is the local-space bug (projecting `aabb.center` directly returned 0 entities
    // / wrong pixels for every translated entity).
    aabb_entity(
        &mut world,
        "offset",
        Vec3::new(0.0, 0.0, -2.0),
        Vec3::new(0.5, 0.0, 0.0),
        1.0,
    );
    let entities = visible_entities(&mut world);
    assert_eq!(entities.len(), 1);
    let (name, center, _, depth) = &entities[0];
    assert_eq!(name, "offset");
    // A 90° fov over 100px: half the viewport height maps to tan(45°)=1 per unit depth.
    // World center (0.5, 0, -2): x_ndc = 0.5/2 → px = 50 + 12.5.
    assert!((center[0] - 62.5).abs() < 2.0, "center {center:?}");
    assert!((center[1] - 50.0).abs() < 2.0, "center {center:?}");
    // Depth is the WORLD center along the camera's view axis: 2.0 — not the Euclidean
    // distance √(2² + 0.5²) ≈ 2.06 (which ordered 2D sprites by distance from the screen
    // center), and not the local-center bug's 0 (the origin-local center, in the camera plane).
    assert!((depth - 2.0).abs() < 0.01, "depth {depth}");
}

#[test]
fn projection_sorts_nearest_first_and_excludes_behind_camera() {
    let mut world = World::new();
    projection_camera(&mut world);
    aabb_entity(
        &mut world,
        "near",
        Vec3::new(0.0, 0.0, -2.0),
        Vec3::ZERO,
        1.0,
    );
    aabb_entity(
        &mut world,
        "far",
        Vec3::new(0.0, 0.0, -6.0),
        Vec3::ZERO,
        1.0,
    );
    aabb_entity(
        &mut world,
        "behind",
        Vec3::new(0.0, 0.0, 2.0),
        Vec3::ZERO,
        1.0,
    );
    let entities = visible_entities(&mut world);
    assert_eq!(
        entities.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
        vec!["near", "far"],
        "behind-camera culled, nearest-first sort"
    );
    let (_, _, _, near_depth) = &entities[0];
    let (_, _, _, far_depth) = &entities[1];
    assert!((near_depth - 2.0).abs() < 0.05, "near {near_depth}");
    assert!((far_depth - 6.0).abs() < 0.05, "far {far_depth}");
    assert!(near_depth < far_depth);
}

#[test]
fn projection_projects_all_corners_for_2d_bbox() {
    let mut world = World::new();
    projection_camera(&mut world);
    // Half extent 0.5 at depth 2, centered: corners span z ∈ [-2.5, -1.5], x/y ∈ ±0.5. The
    // bbox comes from the WIDEST projection — the near face (depth 1.5): ndc ±0.5/1.5 →
    // px 33.3..66.7 on the 100px viewport. (The center projects to 50,50.)
    aabb_entity(
        &mut world,
        "cube",
        Vec3::new(0.0, 0.0, -2.0),
        Vec3::ZERO,
        0.5,
    );
    let entities = visible_entities(&mut world);
    let (_, center, bbox, _) = &entities[0];
    assert!((center[0] - 50.0).abs() < 2.0);
    assert!((center[1] - 50.0).abs() < 2.0);
    assert!(
        (bbox[0] - 33.3).abs() < 2.0 && (bbox[1] - 33.3).abs() < 2.0,
        "bbox origin {bbox:?}"
    );
    assert!(
        (bbox[2] - 33.3).abs() < 2.0 && (bbox[3] - 33.3).abs() < 2.0,
        "bbox size {bbox:?}"
    );
}

#[test]
fn projection_excludes_invisible_entities() {
    let mut world = World::new();
    projection_camera(&mut world);
    let visible = aabb_entity(
        &mut world,
        "visible",
        Vec3::new(0.0, 0.0, -2.0),
        Vec3::ZERO,
        1.0,
    );
    let hidden = aabb_entity(
        &mut world,
        "hidden",
        Vec3::new(0.0, 0.0, -3.0),
        Vec3::ZERO,
        1.0,
    );
    world.entity_mut(hidden).insert(InheritedVisibility::HIDDEN);
    let _ = visible;
    let entities = visible_entities(&mut world);
    assert_eq!(
        entities.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
        vec!["visible"]
    );
}

#[test]
fn button_row_interactions_helper_reads_rows() {
    // Guard on the test helper itself: an all-empty dump yields empty interactions.
    let dump = json!({"nodes": []});
    assert!(button_row_interactions(&dump).is_empty());
}

// ---------------------------------------------------------------------------
// Tier 2: input mocks are injected as real messages, so the edge-triggered
// reads (`just_pressed`/`just_released`) and the gamepad's digital state work
// (review_0001 A01 — a direct `ButtonInput::press` after `Last` lost
// `just_pressed` to the next frame's `clear()`).
// ---------------------------------------------------------------------------

/// A booted render-less app (a few frames, so the plugins' startup work is done).
fn booted_app() -> App {
    let mut app = no_render_app();
    for _ in 0..3 {
        app.update();
    }
    app
}

#[test]
fn keyboard_mock_produces_press_and_release_edges() {
    let mut app = booted_app();
    super::keyboard_method(In(Some(json!({"key": "KeyW"}))), app.world_mut()).unwrap();
    app.update();
    let keys = app.world().resource::<ButtonInput<KeyCode>>();
    assert!(
        keys.just_pressed(KeyCode::KeyW),
        "the frame after the call sees just_pressed"
    );
    assert!(keys.pressed(KeyCode::KeyW));
    // The logical key comes along (US layout): `ButtonInput<Key>` sees the character.
    let logical = app
        .world()
        .resource::<ButtonInput<bevy::input::keyboard::Key>>();
    assert!(logical.pressed(bevy::input::keyboard::Key::Character("w".into())));

    app.update();
    let keys = app.world().resource::<ButtonInput<KeyCode>>();
    assert!(!keys.just_pressed(KeyCode::KeyW), "an edge lasts one frame");
    assert!(
        keys.pressed(KeyCode::KeyW),
        "level-triggered: held until released"
    );

    super::keyboard_method(In(Some(json!({"reset": true}))), app.world_mut()).unwrap();
    app.update();
    let keys = app.world().resource::<ButtonInput<KeyCode>>();
    assert!(
        keys.just_released(KeyCode::KeyW),
        "reset releases with a release edge"
    );
    assert!(!keys.pressed(KeyCode::KeyW));
}

#[test]
fn keyboard_mock_rejects_unknown_keys_as_invalid_params() {
    let mut app = booted_app();
    let err =
        super::keyboard_method(In(Some(json!({"key": "KeyWW"}))), app.world_mut()).unwrap_err();
    assert_eq!(err.code, crate::MethodError::INVALID_PARAMS);
}

#[test]
fn logical_keys_follow_a_us_layout() {
    use bevy::input::keyboard::Key;
    assert_eq!(
        super::logical_key_for(KeyCode::KeyA, "KeyA", false),
        (Key::Character("a".into()), Some("a".to_owned()))
    );
    assert_eq!(
        super::logical_key_for(KeyCode::KeyA, "KeyA", true),
        (Key::Character("A".into()), Some("A".to_owned())),
        "a held Shift types the capital"
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Digit7, "Digit7", false),
        (Key::Character("7".into()), Some("7".to_owned()))
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Digit1, "Digit1", true).1,
        Some("!".to_owned())
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Period, "Period", false).1,
        Some(".".to_owned())
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Slash, "Slash", true).1,
        Some("?".to_owned())
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Space, "Space", true).0,
        Key::Space
    );
    assert_eq!(
        super::logical_key_for(KeyCode::ShiftLeft, "ShiftLeft", false).0,
        Key::Shift
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Escape, "Escape", false).0,
        Key::Escape
    );
    assert_eq!(
        super::logical_key_for(KeyCode::ArrowUp, "ArrowUp", false).0,
        Key::ArrowUp
    );
    assert_eq!(
        super::logical_key_for(KeyCode::Enter, "Enter", false).1,
        Some("\r".to_owned())
    );
}

#[test]
fn every_printable_ascii_character_has_a_key_that_types_it() {
    for character in (' '..='~').chain(std::iter::once('A')) {
        let (key, shift) =
            super::key_for_char(character).unwrap_or_else(|| panic!("no key types {character:?}"));
        let name = serde_json::to_value(key)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            super::logical_key_for(key, &name, shift).1,
            Some(character.to_string()),
            "{name} with shift={shift} must type {character:?}"
        );
    }
    assert_eq!(super::key_for_char('é'), None);
}

#[test]
fn mouse_mock_produces_press_and_release_edges() {
    let mut app = booted_app();
    let press = json!({"input": "button", "button": "Left", "pressed": true});
    super::mouse_method(In(Some(press)), app.world_mut()).unwrap();
    app.update();
    let buttons = app.world().resource::<ButtonInput<MouseButton>>();
    assert!(buttons.just_pressed(MouseButton::Left));
    let release = json!({"input": "button", "button": "Left", "pressed": false});
    super::mouse_method(In(Some(release)), app.world_mut()).unwrap();
    app.update();
    let buttons = app.world().resource::<ButtonInput<MouseButton>>();
    assert!(buttons.just_released(MouseButton::Left));
    assert!(!buttons.pressed(MouseButton::Left));
}

#[test]
fn gamepad_mock_sets_analog_and_digital_state() {
    let mut app = booted_app();
    let press = json!({"input": "button", "button": "South", "pressed": true});
    super::gamepad_method(In(Some(press)), app.world_mut()).unwrap();
    app.update();
    let mut pads = app.world_mut().query::<&Gamepad>();
    let pad = pads.single(app.world()).unwrap();
    assert_eq!(
        pad.get(GamepadButton::South),
        Some(1.0),
        "analog (bevy_enhanced_input reads it)"
    );
    assert!(
        pad.just_pressed(GamepadButton::South),
        "digital edge (Gamepad::just_pressed)"
    );
    assert!(pad.pressed(GamepadButton::South));

    let axis = json!({"input": "axis", "axis": "LeftStickX", "value": 0.8});
    super::gamepad_method(In(Some(axis)), app.world_mut()).unwrap();
    app.update();
    let pad = pads.single(app.world()).unwrap();
    assert!(
        pad.get(GamepadAxis::LeftStickX)
            .is_some_and(|value| value > 0.7)
    );

    super::gamepad_method(In(Some(json!({"input": "reset"}))), app.world_mut()).unwrap();
    app.update();
    let pad = pads.single(app.world()).unwrap();
    assert!(pad.just_released(GamepadButton::South));
    assert_eq!(pad.get(GamepadButton::South), Some(0.0));
    assert_eq!(pad.get(GamepadAxis::LeftStickX), Some(0.0));
}

// ---------------------------------------------------------------------------
// Tier 2: screenshot/get — the unchanged suppression keys on the SERVED view
// (review_0001 A02), and polls name their capture by path.
// ---------------------------------------------------------------------------

/// A world with just what `screenshot_get_method` reads, capturing into a fresh directory.
fn capture_world(name: &str) -> (World, std::path::PathBuf) {
    let dir = std::env::temp_dir()
        .join("bevy_mcp_harness_tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut world = World::new();
    world.insert_resource(crate::McpHarnessConfig::default());
    world.insert_resource(crate::run::RunPaths {
        dir: dir.clone(),
        captures: dir.clone(),
    });
    world.init_resource::<super::LastServedCapture>();
    (world, dir)
}

fn poll(world: &mut World, params: serde_json::Value) -> serde_json::Value {
    super::screenshot_get_method(In(Some(params)), world).unwrap()
}

#[test]
fn screenshot_unchanged_suppression_keys_on_the_served_view() {
    let (mut world, dir) = capture_world("served-view");
    let path = dir.join("1-capture.png");
    std::fs::write(&path, tiny_png(32, 16)).unwrap();
    let request = |crop, max_dimension| super::LastCaptureParams {
        path: path.clone(),
        crop,
        max_dimension,
        ..Default::default()
    };

    world.insert_resource(request(None, None));
    assert!(
        poll(&mut world, json!({}))["png_base64"].is_string(),
        "first read serves the image"
    );
    let again = poll(&mut world, json!({}));
    assert_eq!(again["unchanged"], json!(true));
    assert!(again.get("png_base64").is_none());
    assert!(again["state"].is_object(), "state still comes along");

    // Same file, different view: the agent has NOT seen this image.
    world.insert_resource(request(Some([0, 0, 8, 8]), None));
    assert!(
        poll(&mut world, json!({}))["png_base64"].is_string(),
        "a crop is a new view"
    );
    world.insert_resource(request(None, Some(64)));
    // 32x16 fits within 64: the served view equals the full frame served first — but the
    // crop came in between, so this is again a new image to the agent.
    assert!(poll(&mut world, json!({}))["png_base64"].is_string());
    // `refresh` forces the image even when unchanged.
    assert!(poll(&mut world, json!({"refresh": true}))["png_base64"].is_string());
}

#[test]
fn screenshot_poll_by_path_waits_for_that_capture() {
    let (mut world, dir) = capture_world("by-path");
    std::fs::write(dir.join("1-old.png"), tiny_png(4, 4)).unwrap();
    let pending = dir.join("2-new.png");
    let response = poll(&mut world, json!({"path": pending.display().to_string()}));
    assert_eq!(
        response["ready"],
        json!(false),
        "the older capture on disk is not served"
    );
    std::fs::write(&pending, tiny_png(4, 4)).unwrap();
    let response = poll(&mut world, json!({"path": pending.display().to_string()}));
    assert_eq!(response["ready"], json!(true));
    assert_eq!(response["path"], json!(pending.display().to_string()));
    let outside = poll_err(&mut world, json!({"path": "/etc/passwd"}));
    assert_eq!(outside.code, crate::MethodError::INVALID_PARAMS);
}

fn poll_err(world: &mut World, params: serde_json::Value) -> crate::MethodError {
    super::screenshot_get_method(In(Some(params)), world).unwrap_err()
}

#[test]
fn capture_labels_are_sanitized_and_collisions_sort_after() {
    assert_eq!(super::sanitize_label("a/b c"), "a_b_c");
    assert_eq!(super::sanitize_label(""), "capture");
    assert_eq!(super::sanitize_label(&"x".repeat(100)).len(), 64);
    let (_, dir) = capture_world("labels");
    let first = super::next_screenshot_path(&dir, Some("same"));
    std::fs::write(&first, b"").unwrap();
    let second = super::next_screenshot_path(&dir, Some("same"));
    assert_ne!(first, second);
    assert!(
        second.file_name() > first.file_name(),
        "a same-millisecond collision must sort AFTER the original: {first:?} vs {second:?}"
    );
    assert_eq!(
        second.parent(),
        Some(dir.as_path()),
        "the label can't escape the directory"
    );
}

// ---------------------------------------------------------------------------
// Tier 2: the default scene camera — never the harness's bootstrap UI camera
// (review_0001 A04).
// ---------------------------------------------------------------------------

#[test]
fn default_scene_camera_skips_the_bootstrap_ui_camera() {
    let mut app = booted_app();
    let bootstrap = app
        .world_mut()
        .query_filtered::<Entity, With<crate::HeadlessUiCameraBootstrap>>()
        .single(app.world())
        .unwrap();
    assert_eq!(
        super::default_scene_camera(app.world_mut()),
        None,
        "only the bootstrap UI camera exists: no scene camera, not the UI camera"
    );
    let scene = app.world_mut().spawn(Camera3d::default()).id();
    app.update(); // retargeted onto the offscreen target
    assert_eq!(super::default_scene_camera(app.world_mut()), Some(scene));
    let order = |app: &App, entity| app.world().get::<Camera>(entity).unwrap().order;
    assert!(
        order(&app, bootstrap) > order(&app, scene),
        "the UI camera is drawn last"
    );
}

#[test]
fn ui_camera_maintenance_ignores_inactive_cameras() {
    let mut app = booted_app();
    let first = app.world_mut().spawn(Camera3d::default()).id();
    let second = app.world_mut().spawn(Camera3d::default()).id();
    app.update();
    let clear = |app: &App, entity| app.world().get::<Camera>(entity).unwrap().clear_color;
    assert!(matches!(clear(&app, first), ClearColorConfig::Default));
    assert!(matches!(clear(&app, second), ClearColorConfig::None));
    // The lowest-order camera goes inactive: the next active camera must take the clear, or
    // nothing clears the shared target.
    app.world_mut().get_mut::<Camera>(first).unwrap().is_active = false;
    app.update();
    assert!(matches!(clear(&app, second), ClearColorConfig::Default));
}

/// The dump reports widget state from the widgets themselves (`bevy_ui_widgets` — no host
/// `clickable` hook) and cuts rows to their scroll area: a playtest clicked a list row that had
/// scrolled out of view, and the click landed on the button drawn at that spot.
#[test]
fn dump_reports_widgets_and_clips_scrolled_rows() {
    use bevy::ui_widgets::{Checkbox, Slider, SliderRange, SliderValue, TextInput};
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        let list = commands
            .spawn((Node {
                position_type: PositionType::Absolute,
                left: Val::Px(100.0),
                top: Val::Px(100.0),
                width: Val::Px(200.0),
                height: Val::Px(100.0),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                ..default()
            },))
            .id();
        for i in 0..6 {
            commands.spawn((
                ChildOf(list),
                bevy::ui_widgets::Button,
                Node {
                    height: Val::Px(40.0),
                    flex_shrink: 0.0,
                    ..default()
                },
                children![Text::new(format!("Row {i}"))],
            ));
        }
        let at = |top: f32| Node {
            position_type: PositionType::Absolute,
            left: Val::Px(400.0),
            top: Val::Px(top),
            width: Val::Px(200.0),
            height: Val::Px(30.0),
            ..default()
        };
        commands.spawn((
            Name::new("fullscreen"),
            Checkbox,
            bevy::ui::Checked,
            at(100.0),
        ));
        commands.spawn((
            Name::new("volume"),
            Slider::default(),
            SliderValue(42.0),
            SliderRange::new(0.0, 100.0),
            at(150.0),
        ));
        let field = commands
            .spawn((
                Name::new("name_field"),
                TextInput,
                bevy::text::EditableText::new("Player"),
                at(200.0),
            ))
            .id();
        commands.insert_resource(bevy::input_focus::InputFocus::from_entity(field));
    });
    for _ in 0..4 {
        app.update();
    }
    let dump = dump_ui(app.world_mut(), json!({"refresh": true}));
    let first = row(&dump, "Row 0");
    assert_eq!(
        (first["rect"].clone(), first["clipped"].clone()),
        (json!([100, 100, 200, 40]), json!(null))
    );
    assert_eq!(
        first["clickable"],
        json!(true),
        "a widget button needs no host hook: {first}"
    );
    assert_eq!(first["role"], json!("Button"));
    let cut = row(&dump, "Row 2");
    assert_eq!(
        (cut["rect"].clone(), cut["clipped"].clone()),
        (json!([100, 180, 200, 20]), json!(true))
    );
    assert!(
        rows(&dump).iter().all(|row| row["text"] != json!("Row 3")),
        "a row scrolled fully out of view is not on screen: {}",
        dump["nodes"]
    );

    let by_name = |name: &str| {
        rows(&dump)
            .into_iter()
            .find(|row| row["name"] == json!(name))
            .unwrap_or_else(|| panic!("no row named {name}: {}", dump["nodes"]))
            .clone()
    };
    let checkbox = by_name("fullscreen");
    assert_eq!(
        (checkbox["role"].clone(), checkbox["checked"].clone()),
        (json!("CheckBox"), json!(true))
    );
    assert_eq!(checkbox["clickable"], json!(true));
    let slider = by_name("volume");
    assert_eq!(
        (slider["role"].clone(), slider["value"].clone()),
        (json!("Slider"), json!(42.0))
    );
    let field = by_name("name_field");
    assert_eq!(
        (field["value"].clone(), field["focused"].clone()),
        (json!("Player"), json!(true))
    );
    // The text filter finds a field by its contents.
    let found = dump_ui(
        app.world_mut(),
        json!({"text_contains": "playe", "refresh": true}),
    );
    assert_eq!(rows(&found).len(), 1, "{found}");
}

#[test]
fn visible_rect_cuts_to_clip_and_frame() {
    use bevy::math::Rect;
    let layout = Rect::new(-10.0, 50.0, 30.0, 90.0);
    let frame = Some(UVec2::new(100, 100));
    assert_eq!(
        super::visible_rect(layout, None, frame),
        Some(Rect::new(0.0, 50.0, 30.0, 90.0))
    );
    assert_eq!(
        super::visible_rect(Rect::new(120.0, 0.0, 130.0, 10.0), None, frame),
        None
    );
    let clipped = bevy::ui::CalculatedClip::FullyClipped;
    assert_eq!(super::visible_rect(layout, Some(&clipped), frame), None);
}

/// `game/time` validates before touching the clock: `Time::set_relative_speed` panics on a
/// negative or non-finite speed, and a panic in a BRP handler kills the app.
#[test]
fn time_method_validates_and_steps_exact_frames() {
    let mut app = booted_app();
    let call = |app: &mut App, params: serde_json::Value| {
        super::time_method(In(Some(params)), app.world_mut())
    };
    for bad in [
        json!({"action": "speed", "speed": -1.0}),
        json!({"action": "speed"}),
        json!({"action": "step", "frames": 0}),
        json!({"action": "step", "frames": 4000}),
        json!({"action": "step", "frame_ms": 0.0}),
        json!({"action": "step", "hold_keys": ["NoSuchKey"]}),
        json!({"action": "rewind"}),
    ] {
        let err = call(&mut app, bad.clone()).expect_err(&bad.to_string());
        assert_eq!(
            err.code,
            crate::MethodError::INVALID_PARAMS,
            "{bad}: {}",
            err.message
        );
    }
    let paused = call(&mut app, json!({"action": "pause"})).unwrap();
    assert_eq!(paused["paused"], json!(true));
    let start = paused["elapsed_secs"].as_f64().unwrap();
    app.update();
    assert_eq!(
        call(&mut app, json!({})).unwrap()["elapsed_secs"].as_f64(),
        Some(start),
        "paused"
    );

    let stepping = call(
        &mut app,
        json!({"action": "step", "frames": 3, "frame_ms": 20.0}),
    )
    .unwrap();
    assert_eq!(stepping["stepping"], json!(3));
    assert!(
        call(&mut app, json!({"action": "step"})).is_err(),
        "one step at a time"
    );
    for _ in 0..6 {
        app.update();
    }
    let done = call(&mut app, json!({})).unwrap();
    assert_eq!(
        (done["stepping"].clone(), done["paused"].clone()),
        (json!(0), json!(true))
    );
    let advanced = done["elapsed_secs"].as_f64().unwrap() - start;
    assert!(
        (advanced - 0.06).abs() < 1e-9,
        "3 frames of 20 ms, then paused again: {advanced}"
    );
}

#[test]
fn time_method_triggers_harness_time_events_on_transitions() {
    #[derive(Resource, Default)]
    struct Seen(Vec<crate::HarnessTimeEvent>);

    let mut app = booted_app();
    app.init_resource::<Seen>().add_observer(
        |event: On<crate::HarnessTimeEvent>, mut seen: ResMut<Seen>| {
            seen.0.push(*event);
        },
    );
    let call = |app: &mut App, params: serde_json::Value| {
        super::time_method(In(Some(params)), app.world_mut()).unwrap()
    };

    // Pause, then redundant pause (fires once).
    call(&mut app, json!({"action": "pause"}));
    call(&mut app, json!({"action": "pause"}));
    // Speed change, then redundant same speed (fires once).
    call(&mut app, json!({"action": "speed", "speed": 0.5}));
    call(&mut app, json!({"action": "speed", "speed": 0.5}));
    // Step 2 frames from paused: Resumed { stepping: true } then Paused { stepping: true }.
    call(&mut app, json!({"action": "step", "frames": 2}));
    for _ in 0..3 {
        app.update();
    }
    // Step cancelled by resume: Resumed { stepping: true }, no spurious pause/resume bounce.
    call(&mut app, json!({"action": "step", "frames": 5}));
    call(&mut app, json!({"action": "resume"}));
    // Redundant resume (no-op).
    call(&mut app, json!({"action": "resume"}));
    // Step started while running then cancelled by pause: Paused { stepping: false } once.
    call(&mut app, json!({"action": "step", "frames": 5}));
    call(&mut app, json!({"action": "pause"}));
    // Final resume.
    call(&mut app, json!({"action": "resume"}));

    use crate::HarnessTimeEvent as E;
    assert_eq!(
        app.world().resource::<Seen>().0,
        vec![
            E::Paused { stepping: false },
            E::SpeedChanged { speed: 0.5 },
            E::Resumed { stepping: true },
            E::Paused { stepping: true },
            E::Resumed { stepping: true },
            E::Paused { stepping: false },
            E::Resumed { stepping: false },
        ]
    );
}

/// A `peek` read (an MCP tool's own check) neither answers `unchanged` nor counts as seen:
/// the agent's next read still gets the full dump.
#[test]
fn peek_reads_leave_the_unchanged_suppression_alone() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    let world = app.world_mut();
    assert!(dump_ui(world, json!({"peek": true}))["nodes"].is_array());
    assert!(
        dump_ui(world, json!({"peek": true}))["nodes"].is_array(),
        "peek never suppresses"
    );
    let first = dump_ui(world, json!({}));
    assert!(
        first["nodes"].is_array(),
        "the agent's first read is full after peeks: {first}"
    );
    assert_eq!(dump_ui(world, json!({}))["unchanged"], json!(true));
}

// ---------------------------------------------------------------------------
// Play surfaces: step scripts, recording, `until`, value reads, the default
// snapshot, log capture, per-client reads and UI diffs, set-of-marks drawing.
// ---------------------------------------------------------------------------

/// A reflected game resource: counts the frames KeyW was held.
#[derive(Resource, Reflect, Default)]
#[reflect(Resource)]
struct HeldFrames(u32);

fn count_held(keys: Res<ButtonInput<KeyCode>>, mut held: ResMut<HeldFrames>) {
    if keys.pressed(KeyCode::KeyW) {
        held.0 += 1;
    }
}

fn counting_app() -> App {
    let mut app = no_render_app();
    app.register_type::<HeldFrames>()
        .init_resource::<HeldFrames>()
        .add_systems(Update, count_held);
    for _ in 0..3 {
        app.update();
    }
    app
}

fn time_call(app: &mut App, params: serde_json::Value) -> serde_json::Value {
    super::time_method(In(Some(params)), app.world_mut())
        .unwrap_or_else(|err| panic!("{}", err.message))
}

fn run_step(app: &mut App, params: serde_json::Value) -> serde_json::Value {
    time_call(app, params);
    for _ in 0..200 {
        app.update();
        if time_call(app, json!({}))["stepping"] == json!(0) {
            break;
        }
    }
    time_call(app, json!({"action": "report"}))["report"].clone()
}

#[test]
fn step_scripts_inputs_by_frame_records_and_stops_on_until() {
    let mut app = counting_app();
    time_call(&mut app, json!({"action": "pause"}));
    // W down on frame 0, up on frame 3: held for frames 0, 1, 2.
    let report = run_step(
        &mut app,
        json!({"action": "step", "frames": 6,
               "inputs": [{"frame": 3, "keyboard": {"key": "KeyW", "pressed": false}},
                          {"frame": 0, "keyboard": {"key": "KeyW"}}],
               "record": [{"resource": "HeldFrames", "path": ".0"}]}),
    );
    assert_eq!(report["stopped_by"], json!("frames"), "{report}");
    assert_eq!(report["frames_run"], json!(6));
    assert_eq!(
        report["recorded"][0]["values"],
        json!([0, 1, 2, 3, 3, 3, 3]),
        "{report}"
    );
    assert_eq!(report["recorded"][0]["resource"], json!("HeldFrames"));

    // Until: stops after the first frame on which the value holds, not at `frames`.
    let report = run_step(
        &mut app,
        json!({"action": "step", "frames": 50, "hold_keys": ["KeyW"],
               "until": {"resource": "HeldFrames", "path": ".0", "op": "gte", "value": 6}}),
    );
    assert_eq!(
        (report["stopped_by"].clone(), report["frames_run"].clone()),
        (json!("until"), json!(3)),
        "{report}"
    );
    let read = super::inspect_method(
        In(Some(json!({"resource": "HeldFrames", "path": ".0"}))),
        app.world_mut(),
    )
    .unwrap();
    assert_eq!(read["value"], json!(6), "{read}");
    // Paused afterwards, and hold_keys released even though `until` ended the step.
    app.update();
    app.update();
    assert!(
        !app.world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::KeyW)
    );
    assert_eq!(time_call(&mut app, json!({}))["paused"], json!(true));

    // Pausing mid-step cancels it and says so.
    time_call(&mut app, json!({"action": "step", "frames": 10}));
    app.update();
    time_call(&mut app, json!({"action": "pause"}));
    let report = time_call(&mut app, json!({"action": "report"}))["report"].clone();
    assert_eq!(report["stopped_by"], json!("cancelled"), "{report}");
}

#[test]
fn inspect_reads_one_value_at_a_reflect_path() {
    let mut app = counting_app();
    let world = app.world_mut();
    let inspect = |world: &mut World, params: serde_json::Value| {
        super::inspect_method(In(Some(params)), world)
    };
    assert_eq!(
        inspect(world, json!({"resource": "HeldFrames", "path": ""})).unwrap()["value"],
        json!(0)
    );
    let camera = world
        .query_filtered::<Entity, With<Camera>>()
        .iter(world)
        .next()
        .unwrap();
    let x = inspect(
        world,
        json!({"entity": camera.to_bits(), "component": "Transform", "path": ".translation.x"}),
    )
    .unwrap();
    assert_eq!(x["value"], json!(0.0), "{x}");
    let err = inspect(
        world,
        json!({"entity": camera.to_bits(), "component": "Transform", "path": ".nope"}),
    )
    .unwrap_err();
    assert_eq!(
        err.code,
        crate::MethodError::INVALID_PARAMS,
        "{}",
        err.message
    );
}

#[test]
fn default_state_snapshot_reports_the_games_reflected_resources() {
    let mut app = counting_app();
    let snapshot = super::game_state_snapshot(app.world_mut());
    assert_eq!(snapshot["resources"]["HeldFrames"], json!(0), "{snapshot}");
    let resources = snapshot["resources"].as_object().unwrap();
    assert!(
        resources
            .keys()
            .all(|name| !name.starts_with("Time") && !name.contains("Mcp")),
        "bevy's and the harness's resources are left out: {snapshot}"
    );
    assert_eq!(
        super::game_state_snapshot(&mut World::new()),
        json!({}),
        "no registry, no panic"
    );
}

#[test]
fn log_capture_keeps_the_games_events_and_reads_on_per_client() {
    use bevy::log::tracing_subscriber::layer::SubscriberExt;
    let mut app = App::new();
    let layer = crate::log_capture_layer(&mut app).expect("a layer");
    let subscriber = bevy::log::tracing_subscriber::Registry::default().with(layer);
    bevy::log::tracing::subscriber::with_default(subscriber, || {
        bevy::log::warn!(target: "my_game::combat", hp = 0, "player died");
        bevy::log::info!(target: "my_game", "level loaded");
        bevy::log::error!(target: "rmcp::service", "the harness's own transport: not captured");
        bevy::log::error!(target: "my_game", "texture missing");
    });
    let world = app.world_mut();
    let logs = |world: &mut World, params: serde_json::Value| {
        super::logs_method(In(Some(params)), world).unwrap()
    };
    let first = logs(world, json!({"client": "a"}));
    let messages: Vec<&str> = first["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    assert_eq!(
        messages,
        ["player died hp=0", "texture missing"],
        "warn and up, rmcp left out: {first}"
    );
    assert_eq!(first["entries"][0]["level"], json!("warn"));
    assert_eq!(
        logs(world, json!({"client": "a"}))["entries"],
        json!([]),
        "read on from the cursor"
    );
    assert_eq!(
        logs(world, json!({"client": "b", "level": "info"}))["entries"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let filtered = logs(world, json!({"client": "c", "contains": "TEXTURE"}));
    assert_eq!(
        filtered["entries"].as_array().unwrap().len(),
        1,
        "{filtered}"
    );
    let limited = logs(world, json!({"since": 0, "level": "trace", "limit": 1}));
    assert_eq!(
        (
            limited["entries"][0]["message"].clone(),
            limited["omitted"].clone()
        ),
        (json!("texture missing"), json!(2))
    );

    let mut plain = World::new();
    let err = super::logs_method(In(None), &mut plain).unwrap_err();
    assert!(
        err.message.contains("log_capture_layer"),
        "says how to turn it on: {}",
        err.message
    );
}

#[test]
fn ui_reads_are_per_client_and_answer_with_diffs() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
        // More rows, so one changed row is smaller than the whole list.
        for i in 0..6 {
            commands.spawn((
                Text::new(format!("Label {i}")),
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(30.0 * i as f32),
                    ..default()
                },
            ));
        }
    });
    for _ in 0..3 {
        app.update();
    }
    let world = app.world_mut();
    assert!(dump_ui(world, json!({"client": "a"}))["nodes"].is_array());
    assert!(
        dump_ui(world, json!({"client": "b"}))["nodes"].is_array(),
        "b has seen nothing yet"
    );
    assert_eq!(
        dump_ui(world, json!({"client": "a"}))["unchanged"],
        json!(true)
    );
    // A filter is its own read: a's filtered dump is full, then unchanged.
    assert!(dump_ui(world, json!({"client": "a", "clickable_only": true}))["nodes"].is_array());
    assert_eq!(
        dump_ui(world, json!({"client": "a"}))["unchanged"],
        json!(true),
        "the unfiltered slot is kept"
    );

    let camera = world
        .query_filtered::<Entity, With<Camera>>()
        .single(world)
        .unwrap();
    let (button, label) = button_and_label(world);
    set_hovered(world, label, camera);
    let changed = dump_ui(world, json!({"client": "a"}));
    let diff = &changed["diff"];
    assert_eq!(
        diff["changed"][0]["entity"],
        json!(button.to_bits()),
        "{changed}"
    );
    assert_eq!(diff["changed"][0]["interaction"], json!("Hovered"));
    assert_eq!(
        (diff["added"].clone(), diff["removed"].clone()),
        (json!([]), json!([]))
    );
    assert!(changed["nodes"].is_null());
    assert!(
        dump_ui(world, json!({"client": "a", "refresh": true}))["nodes"].is_array(),
        "refresh: full"
    );
}

#[test]
fn ui_diff_places_added_rows_and_refuses_reordering() {
    let row = |id: u64, text: &str| json!({"entity": id, "text": text});
    let before = [row(1, "a"), row(2, "b"), row(3, "c")];
    let after = [row(1, "a"), row(4, "new"), row(3, "C")];
    let diff = super::ui_diff(&before, &after).unwrap();
    assert_eq!(diff["removed"], json!([2]));
    assert_eq!(diff["changed"], json!([row(3, "C")]));
    assert_eq!(
        diff["added"],
        json!([{"entity": 4, "text": "new", "after": 1}])
    );
    assert!(
        super::ui_diff(&before, &[row(3, "c"), row(1, "a")]).is_none(),
        "order is information"
    );
    assert!(super::ui_diff(&before, &[json!({"text": "no id"})]).is_none());
}

#[test]
fn marks_are_boxes_with_a_numbered_tag_above_them() {
    let mut image = image::RgbImage::new(60, 60);
    let marks = [super::Mark {
        number: 1,
        rect: [10.0, 30.0, 20.0, 10.0],
    }];
    super::draw_marks(&mut image, &marks, [0.0, 0.0], 1.0);
    let lit = |x, y| image.get_pixel(x, y).0 != [0, 0, 0];
    assert!(
        lit(10, 30) && lit(29, 39) && lit(20, 30) && lit(10, 35),
        "the outline"
    );
    assert!(!lit(20, 35), "the inside stays clear");
    assert!(lit(10, 29) && lit(10, 16), "the tag sits above the box");
    // Through a crop origin and a downscale, off-image marks are skipped, never a panic.
    let mut small = image::RgbImage::new(30, 30);
    let wild = [
        super::Mark {
            number: 2,
            rect: [100.0, 100.0, 20.0, 20.0],
        },
        super::Mark {
            number: 3,
            rect: [-1e30, -5.0, 1e30, f32::INFINITY],
        },
    ];
    super::draw_marks(&mut small, &wild, [10.0, 10.0], 0.5);
    super::draw_marks(&mut small, &marks, [0.0, 0.0], 0.5);
    assert!(
        small.get_pixel(5, 15).0 != [0, 0, 0],
        "the box at half scale"
    );
}

#[test]
fn screenshot_suppression_is_per_client() {
    let (mut world, dir) = capture_world("per-client");
    let path = dir.join("1-capture.png");
    std::fs::write(&path, tiny_png(16, 16)).unwrap();
    world.insert_resource(super::LastCaptureParams {
        path,
        ..Default::default()
    });
    assert!(poll(&mut world, json!({"client": "a"}))["png_base64"].is_string());
    assert!(
        poll(&mut world, json!({"client": "b"}))["png_base64"].is_string(),
        "b never saw it"
    );
    assert_eq!(
        poll(&mut world, json!({"client": "a"}))["unchanged"],
        json!(true)
    );
}

// ---------------------------------------------------------------------------
// game/annotate: anchors from the sidecar, the allowlist, the render, the poll.
// ---------------------------------------------------------------------------

/// A black `width`×`height` RGB PNG.
fn black_png(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(width, height)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn annotate_until_ready(
    world: &mut World,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let started = super::annotate_method(In(Some(params)), world).map_err(|err| err.message)?;
    // Generous wall-clock budget: in a combined test binary where overlay tests initialize
    // `AsyncComputeTaskPool`, debug-mode `resvg` + system font loading under parallel test
    // load can take more than a few seconds (review_0005 E13).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let polled = super::annotate_get_method(In(Some(json!({"path": started["path"]}))), world)
            .map_err(|err| err.message)?;
        if polled["ready"] == json!(true) {
            return Ok(polled);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("annotation never finished");
}

#[test]
fn annotate_draws_anchored_shapes_on_a_copy_of_the_capture() {
    let (mut world, dir) = capture_world("annotate");
    let capture = dir.join("1-capture.png");
    std::fs::write(&capture, black_png(64, 40)).unwrap();
    std::fs::write(
        capture.with_extension("json"),
        json!({
            "entities": [{"entity": 7, "name": "enemy.1", "bounding_box": [10, 8, 12, 6]}],
            "ui": [{"entity": 9, "text": "Play", "rect": [40, 20, 10, 10]}],
        })
        .to_string(),
    )
    .unwrap();
    // Filled rects on whole pixels: the oracle is exact — those pixels, and no others.
    let svg = "<rect x='{{e:enemy.1.x}}' y='{{e:enemy.1.y}}' width='{{e:enemy.1.w}}' height='{{e:enemy.1.h}}' fill='#ff0000'/>\
               <rect x='{{ui:Play.x}}' y='{{ui:Play.bottom-4}}' width='2' height='4' style='fill: rgb(0, 0, 255)'/>";
    let done = annotate_until_ready(
        &mut world,
        json!({"path": capture, "svg": svg, "label": "check"}),
    )
    .unwrap();
    let output = dir.join("1-capture-check.png");
    assert_eq!(done["path"], json!(output.display().to_string()));
    assert_eq!(done["size"], json!([64, 40]));
    assert!(done.get("warnings").is_none(), "{done}");
    let image = image::open(&output).unwrap().to_rgb8();
    for (x, y, pixel) in image.enumerate_pixels() {
        let red = (10..22).contains(&x) && (8..14).contains(&y);
        let blue = (40..42).contains(&x) && (26..30).contains(&y);
        let expected = if red {
            [255, 0, 0]
        } else if blue {
            [0, 0, 255]
        } else {
            [0, 0, 0]
        };
        assert_eq!(pixel.0, expected, "pixel ({x}, {y})");
    }
    let svg_written = std::fs::read_to_string(output.with_extension("svg")).unwrap();
    assert!(
        svg_written.contains("x=\"10\"") && svg_written.contains("fill=\"rgb(0, 0, 255)\""),
        "{svg_written}"
    );
    assert_eq!(
        std::fs::read(&capture).unwrap(),
        black_png(64, 40),
        "the capture is untouched"
    );

    // A view for the agent: downscaled, the file stays full size.
    let view = super::annotate_get_method(
        In(Some(json!({"path": output, "max_dimension": 32}))),
        &mut world,
    )
    .unwrap();
    assert_eq!(
        (view["size"].clone(), view["view_size"].clone()),
        (json!([64, 40]), json!([32, 20]))
    );

    // Text past the edge is reported; the default path is the newest capture.
    let warned = annotate_until_ready(
        &mut world,
        json!({"svg": "<text x='50' y='20' font-size='20'>far too long</text>"}),
    )
    .unwrap();
    let warnings = warned["warnings"].as_array().unwrap();
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .contains("\"far too long\" runs past the right edge"),
        "{warned}"
    );

    // Caller mistakes, each named.
    let error = |world: &mut World, params: serde_json::Value| {
        annotate_until_ready(world, params).unwrap_err()
    };
    assert!(
        error(&mut world, json!({"svg": "<rect x='{{e:ghost.x}}'/>"}))
            .contains("\"e:ghost\": not in this capture")
    );
    assert!(
        error(&mut world, json!({"svg": "<rect x='{{e:enemy.1.z}}'/>"})).contains("field one of")
    );
    assert!(
        error(&mut world, json!({"svg": "<image href='/etc/passwd'/>"}))
            .contains("<image> is not allowed")
    );
    assert!(
        error(
            &mut world,
            json!({"svg": "<rect style='filter: url(#x)'/>"})
        )
        .contains("style property \"filter\"")
    );
    assert!(
        error(
            &mut world,
            json!({"svg": "<line x2='9000' stroke='red' stroke-dasharray='0.01'/>"})
        )
        .contains("dasharray too fine")
    );
    assert!(
        error(
            &mut world,
            json!({"svg": "<rect/>", "path": "/etc/passwd.png"})
        )
        .contains("is not a capture")
    );
    assert!(
        error(
            &mut world,
            json!({"svg": "<rect/>", "path": dir.join("missing.png")})
        )
        .contains("no capture at")
    );
    let oversized = "<g/>".repeat(crate::annotate::MAX_SVG_BYTES / 4 + 1);
    assert!(error(&mut world, json!({"svg": oversized})).contains("bytes; at most"));
    let unknown =
        super::annotate_get_method(In(Some(json!({"path": dir.join("nope.png")}))), &mut world)
            .unwrap_err();
    assert!(
        unknown.message.contains("no annotation at"),
        "{}",
        unknown.message
    );
}

#[test]
fn the_screenshot_sidecar_carries_the_ui_and_marks_tables_for_anchors() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    let dir = super::screenshots_dir(app.world()).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("9{}-sidecar.png", std::process::id()));
    std::fs::write(&path, tiny_png(16, 16)).unwrap();
    let marks = json!([{"mark": 1, "kind": "ui", "rect": [1, 2, 3, 4]}]);
    app.world_mut().insert_resource(super::LastCaptureParams {
        path: path.clone(),
        marks_table: Some(marks.clone()),
        ..Default::default()
    });
    poll(app.world_mut(), json!({"path": path}));
    let sidecar: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.with_extension("json")).unwrap()).unwrap();
    let ui = sidecar["ui"].as_array().unwrap();
    assert!(
        ui.iter()
            .any(|row| row["text"] == json!("Play") && row["rect"].is_array()),
        "{sidecar}"
    );
    assert_eq!(sidecar["marks"], marks);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("json"));
}

/// A window pointer is logical in bevy_picking, everything the agent sees is physical: on a
/// scale-2 window, `move_to` (200, 100) must reach picking as (100, 50), and the pointer must
/// read back as (200, 100). Writing physical pixels put every agent click in a window at twice
/// the distance — off the window (found playing `quest_3d` in a window on a HiDPI display).
#[test]
fn a_window_pointer_takes_logical_pixels_and_reads_back_physical() {
    use bevy::ecs::message::Messages;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::picking::pointer::{PointerAction, PointerId, PointerInput, PointerLocation};
    let mut world = World::new();
    world.init_resource::<Messages<PointerInput>>();
    world.init_resource::<Messages<bevy::input::mouse::MouseMotion>>();
    // A `PointerId`'s insert hook registers it here.
    world.init_resource::<bevy::picking::pointer::PointerMap>();
    let mut window = Window::default();
    window.resolution =
        bevy::window::WindowResolution::new(640, 400).with_scale_factor_override(2.0);
    world.spawn((window, bevy::window::PrimaryWindow));
    let pointer = world
        .spawn((PointerId::Mouse, PointerLocation::default()))
        .id();

    let moved = world
        .run_system_once_with(
            super::mouse_method,
            Some(json!({"input": "move_to", "x": 200, "y": 100})),
        )
        .expect("the system runs");
    assert_eq!(
        moved.expect("move_to succeeds"),
        json!({"x": 200.0, "y": 100.0})
    );
    let messages = world.resource::<Messages<PointerInput>>();
    let sent: Vec<&PointerInput> = messages.iter_current_update_messages().collect();
    assert_eq!(sent.len(), 1, "one pointer move");
    assert_eq!(
        sent[0].location.position,
        Vec2::new(100.0, 50.0),
        "logical on the window"
    );
    let PointerAction::Move { delta } = sent[0].action else {
        panic!("a move: {:?}", sent[0].action);
    };
    // From the window's center (320, 200 physical → the fallback) to (200, 100): (-120, -100)
    // physical, halved.
    assert_eq!(delta, Vec2::new(-60.0, -50.0));

    // bevy_picking stores what it was sent; the harness reads it back in its own space.
    let location = sent[0].location.clone();
    world.get_mut::<PointerLocation>(pointer).unwrap().location = Some(location.clone());
    let target = location.target.clone();
    let read = super::current_pointer_location(&mut world, &target);
    assert_eq!(
        read.position,
        Vec2::new(200.0, 100.0),
        "physical, like the screenshot"
    );
}

// ---------------------------------------------------------------------------
// review_0002: a capture's tables are its own frame's (B01), one capture at a time (B03),
// and a rejected request changes nothing (B02).
// ---------------------------------------------------------------------------

fn start_capture(
    world: &mut World,
    params: serde_json::Value,
) -> Result<String, crate::MethodError> {
    super::screenshot_start_method(In(Some(params)), world)
        .map(|started| started["path"].as_str().unwrap().to_owned())
}

/// A game component, for the values a capture keeps.
#[derive(Component, Reflect)]
#[reflect(Component)]
struct Hp(u32);

/// The entity table a poll serves is the one recorded when the capture was taken: the object
/// moved after the request, and the poll still boxes it where the image shows it. The sidecar
/// keeps what the object held then (its components) and when the capture was taken.
#[test]
fn a_capture_serves_the_tables_of_its_own_frame() {
    let (mut world, _dir) = capture_world("own-frame");
    // The game's frame (`GameFrame`), which captures, notes and logs carry.
    world.insert_resource(crate::GameFrame(7));
    projection_camera(&mut world);
    let mover = aabb_entity(
        &mut world,
        "mover",
        Vec3::new(0.0, 0.0, -10.0),
        Vec3::ZERO,
        1.0,
    );
    world
        .get_resource_or_init::<AppTypeRegistry>()
        .write()
        .register::<Hp>();
    world.entity_mut(mover).insert(Hp(3));
    let path = start_capture(&mut world, json!({})).unwrap();
    world.get_mut::<Hp>(mover).unwrap().0 = 0;
    let recorded = visible_entities(&mut world);
    *world.get_mut::<GlobalTransform>(mover).unwrap() =
        GlobalTransform::from_translation(Vec3::new(4.0, 0.0, -10.0));
    assert_ne!(
        visible_entities(&mut world),
        recorded,
        "the live table moved"
    );
    world.insert_resource(crate::GameFrame(19));
    std::fs::write(&path, tiny_png(16, 16)).unwrap();
    let served = poll(&mut world, json!({"path": path}));
    assert_eq!(served["frame"], json!(7), "{served}");
    let center = &served["entities"][0]["center"];
    assert_eq!(
        [center[0].as_f64(), center[1].as_f64()],
        [Some(recorded[0].1[0]), Some(recorded[0].1[1])],
        "{served}"
    );
    let sidecar: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::path::Path::new(&path).with_extension("json")).unwrap(),
    )
    .unwrap();
    assert_eq!(sidecar["entities"], served["entities"]);
    assert_eq!(sidecar["frame"], json!(7));
    assert_eq!(served["debug_view"], json!("plain"), "{served}");
    assert_eq!(sidecar["debug_view"], json!("plain"));
    assert_eq!(
        sidecar["components"][mover.to_bits().to_string()]["values"]["Hp"],
        json!(3),
        "the value on the captured frame: {sidecar}"
    );
    let utc_ms = sidecar["utc_ms"].as_u64().expect("its time");
    assert_eq!(sidecar["utc"], json!(crate::run::iso_utc(utc_ms)));
}

/// A second capture while one is in flight is refused with the first's path — it used to
/// replace the deferred capture's path, and the first was never taken — and a capture that
/// never completes stops blocking after `MAX_IN_FLIGHT_FRAMES`.
#[test]
fn one_capture_at_a_time() {
    let (mut world, _dir) = capture_world("in-flight");
    world.insert_resource(bevy::diagnostic::FrameCount(1));
    let first = start_capture(&mut world, json!({"label": "first"})).unwrap();
    let refused = start_capture(&mut world, json!({"label": "second"})).unwrap_err();
    assert!(
        refused.message.starts_with(super::CAPTURE_IN_PROGRESS),
        "{}",
        refused.message
    );
    assert!(refused.message.contains(&first), "{}", refused.message);
    world.insert_resource(bevy::diagnostic::FrameCount(
        1 + 2 * super::MAX_WARMUP_FRAMES,
    ));
    start_capture(&mut world, json!({"label": "third"})).expect("the stuck capture is given up");
}

/// The physics view's availability is checked before the camera capture is set up: a
/// rejected request leaves the cameras, the last-capture record and the in-flight marker as
/// they were.
#[cfg(physics_view)]
#[test]
fn a_rejected_physics_capture_changes_nothing() {
    let (mut world, _dir) = capture_world("physics-rejected");
    let camera = projection_camera(&mut world);
    let other = projection_camera(&mut world);
    let error = start_capture(
        &mut world,
        json!({"camera": camera.to_bits(), "debug_view": "physics"}),
    )
    .unwrap_err();
    assert!(
        error.message.contains("PhysicsDebugPlugin"),
        "{}",
        error.message
    );
    for entity in [camera, other] {
        let state = world.get::<Camera>(entity).unwrap();
        assert_eq!((state.order, state.is_active), (0, true));
    }
    assert!(world.get_resource::<super::LastCaptureParams>().is_none());
    assert!(world.get_resource::<super::CaptureInFlight>().is_none());
    assert!(
        world
            .get_resource::<super::CameraCaptureRestore>()
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// Captures run to completion without a GPU: the render app's part is one event,
// `ScreenshotCaptured`, fired here with a small image. What follows it — the encode, the
// camera restore, the debug views' restores, the in-flight release — is the harness's code.
// ---------------------------------------------------------------------------

/// A captured frame of one colour, as the render app hands it over.
fn captured_image(width: u32, height: u32, rgba: [u8; 4]) -> Image {
    Image::new_fill(
        bevy::render::render_resource::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        bevy::render::render_resource::TextureDimension::D2,
        &rgba,
        bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
        bevy::asset::RenderAssetUsages::default(),
    )
}

/// The spawned `Screenshot` entities.
fn screenshots(world: &mut World) -> Vec<Entity> {
    world
        .query_filtered::<Entity, With<Screenshot>>()
        .iter(world)
        .collect()
}

/// Completes the one pending capture the way the render app does, and despawns it.
fn complete_capture(world: &mut World, image: Image) {
    let pending = screenshots(world);
    assert_eq!(pending.len(), 1, "one capture spawned");
    world.trigger(ScreenshotCaptured {
        entity: pending[0],
        image,
    });
    world.flush();
    world.despawn(pending[0]);
}

/// Waits for the encoded file: the encode runs on `AsyncComputeTaskPool` once any test in
/// this process has started the pool, inline otherwise.
fn wait_for_file(path: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !std::path::Path::new(path).exists() {
        assert!(std::time::Instant::now() < deadline, "{path} never written");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A camera capture end to end: the borrowed camera is raised and the others switched off
/// for the frame; when the frame arrives it is encoded to the path (no task pool here, so
/// synchronously), the cameras are put back and the next capture may start.
#[test]
fn a_captured_frame_is_encoded_and_releases_the_cameras() {
    let (mut world, _dir) = capture_world("completed");
    world.insert_resource(bevy::diagnostic::FrameCount(3));
    let camera = projection_camera(&mut world);
    let other = projection_camera(&mut world);
    let path = start_capture(&mut world, json!({"camera": camera.to_bits()})).unwrap();
    let state = |world: &World, entity| {
        let camera = world.get::<Camera>(entity).unwrap();
        (camera.order, camera.is_active)
    };
    assert_eq!(state(&world, camera), (super::CAPTURE_CAMERA_ORDER, true));
    assert_eq!(state(&world, other), (0, false));
    assert!(world.contains_resource::<super::CaptureInFlight>());

    complete_capture(&mut world, captured_image(4, 3, [200, 30, 40, 255]));
    wait_for_file(&path);
    let saved = image::open(&path).unwrap().to_rgb8();
    assert_eq!(saved.dimensions(), (4, 3));
    assert!(saved.pixels().all(|pixel| pixel.0 == [200, 30, 40]));
    assert!(
        !std::path::Path::new(&path)
            .with_extension("png.tmp")
            .exists()
    );
    assert_eq!(state(&world, camera), (0, true));
    assert_eq!(state(&world, other), (0, true));
    assert!(!world.contains_resource::<super::CaptureInFlight>());
    assert!(!world.contains_resource::<super::CameraCaptureRestore>());
    start_capture(&mut world, json!({})).expect("the next capture starts");
}

/// A plain capture waits while the renderer is not warm — pipelines compiling (the first
/// capture of a fresh 3D scene showed only the UI), or the render app not past its first
/// frames (a capture at frame 1 was all black) — then is taken; past `MAX_WARMUP_FRAMES` it
/// is taken anyway.
#[test]
fn a_plain_capture_waits_for_a_warm_renderer() {
    use std::sync::atomic::Ordering::Relaxed;
    // (pipelines compiling, render frames run) while waiting, then after.
    let cases = [
        ((5, 3), (0, 3), 3),
        ((0, 0), (0, 3), 3),
        ((5, 3), (5, 3), super::MAX_WARMUP_FRAMES),
        ((0, 1), (0, 2), super::MAX_WARMUP_FRAMES),
    ];
    for ((waiting, rendered), (waiting_after, rendered_after), frames) in cases {
        let (mut world, _dir) = capture_world("warmup");
        let pending = super::PendingPipelines::default();
        world.insert_resource(pending.clone());
        pending.waiting.store(waiting, Relaxed);
        pending.rendered.store(rendered, Relaxed);
        let started = super::screenshot_start_method(In(Some(json!({}))), &mut world).unwrap();
        assert!(
            started["note"].as_str().unwrap().contains("starting"),
            "{started}"
        );
        for _ in 0..2 {
            super::plain_capture_runner(&mut world);
        }
        assert!(screenshots(&mut world).is_empty(), "still waiting");
        pending.waiting.store(waiting_after, Relaxed);
        pending.rendered.store(rendered_after, Relaxed);
        for _ in 2..frames {
            super::plain_capture_runner(&mut world);
        }
        assert_eq!(
            screenshots(&mut world).len(),
            1,
            "taken after {frames} frames"
        );
    }
    // Warm: taken at once.
    let (mut world, _dir) = capture_world("warm");
    let pending = super::PendingPipelines::default();
    pending
        .rendered
        .store(super::RENDER_STARTUP_FRAMES, Relaxed);
    world.insert_resource(pending);
    let started = super::screenshot_start_method(In(Some(json!({}))), &mut world).unwrap();
    assert!(started.get("note").is_none(), "{started}");
    assert_eq!(screenshots(&mut world).len(), 1);
}

/// Marks number the on-screen entities nearest first, and are drawn on the served view only:
/// the poll's image has the boxes, the file on disk stays the clean capture.
#[test]
fn marks_number_entities_nearest_first_and_draw_on_the_view_only() {
    let (mut world, _dir) = capture_world("marks");
    projection_camera(&mut world);
    aabb_entity(
        &mut world,
        "far",
        Vec3::new(2.0, 0.0, -10.0),
        Vec3::ZERO,
        1.0,
    );
    aabb_entity(
        &mut world,
        "near",
        Vec3::new(-1.0, 0.0, -5.0),
        Vec3::ZERO,
        1.0,
    );
    let path = start_capture(&mut world, json!({"marks": true})).unwrap();
    complete_capture(&mut world, captured_image(100, 100, [128, 128, 128, 255]));
    wait_for_file(&path);
    let served = poll(&mut world, json!({"path": path}));
    let marks = served["marks"].as_array().unwrap();
    let names: Vec<&str> = marks.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["near", "far"], "{served}");
    assert_eq!(marks[0]["mark"], json!(1));
    use base64::Engine as _;
    let view = image::load_from_memory(
        &base64::engine::general_purpose::STANDARD
            .decode(served["png_base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap()
    .to_rgb8();
    let grey = |pixel: &image::Rgb<u8>| pixel.0 == [128, 128, 128];
    assert!(view.pixels().any(|pixel| !grey(pixel)), "boxes on the view");
    let disk = image::open(&path).unwrap().to_rgb8();
    assert!(disk.pixels().all(grey), "the file stays clean");
}

/// Clickable UI rows get marks too, after the entities, with their text.
#[test]
fn marks_cover_clickable_ui_rows() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        spawn_button(&mut commands);
    });
    for _ in 0..3 {
        app.update();
    }
    let (marks, table) = super::collect_marks(app.world_mut(), None);
    let play = table
        .iter()
        .find(|row| row["text"] == json!("Play"))
        .unwrap_or_else(|| panic!("the Play button is marked: {table:?}"));
    assert_eq!(play["kind"], json!("ui"));
    let number = play["mark"].as_u64().unwrap() as u32;
    let mark = marks.iter().find(|mark| mark.number == number).unwrap();
    let [x, y, w, h] = mark.rect;
    let center = [
        play["center"][0].as_f64().unwrap(),
        play["center"][1].as_f64().unwrap(),
    ];
    assert!(
        (x as f64..=(x + w) as f64).contains(&center[0])
            && (y as f64..=(y + h) as f64).contains(&center[1]),
        "{play}"
    );
}

/// The physics view turns the host's gizmos on for the capture, spawns it after warm-up and
/// puts the host's settings back when the frame arrives.
#[cfg(physics_view)]
#[test]
fn a_physics_capture_restores_the_host_gizmos() {
    use avian3d::debug_render::PhysicsGizmos;
    use bevy::gizmos::AppGizmoBuilder;
    use bevy::gizmos::config::GizmoConfigStore;
    let (mut world, _dir) = capture_world("physics-restore");
    let mut app = App::new();
    app.init_resource::<GizmoConfigStore>();
    app.init_gizmo_group::<PhysicsGizmos>();
    let store = app
        .world_mut()
        .remove_resource::<GizmoConfigStore>()
        .unwrap();
    world.insert_resource(store);
    {
        let mut store = world.resource_mut::<GizmoConfigStore>();
        let (config, physics) = store.config_mut::<PhysicsGizmos>();
        config.enabled = false;
        // No colour of the host's own: the capture uses the harness's, then clears it again.
        physics.collider_color = None;
    }
    world.insert_resource(avian3d::prelude::PhysicsLengthUnit::default());
    world.insert_resource(avian3d::collider_tree::ColliderTrees::default());
    world.insert_resource(avian3d::dynamics::solver::solver_body::SolverBodies::default());
    world.insert_resource(Time::<avian3d::prelude::Substeps>::default());
    let host = |world: &World| {
        let (config, physics) = world
            .resource::<GizmoConfigStore>()
            .get_config::<PhysicsGizmos>()
            .unwrap();
        (config.enabled, physics.collider_color)
    };
    let path = start_capture(&mut world, json!({"debug_view": "physics"})).unwrap();
    assert_eq!(
        host(&world),
        (true, Some(super::physics_debug::COLLIDER_COLOR))
    );
    for _ in 0..8 {
        super::physics_debug::runner(&mut world);
    }
    complete_capture(&mut world, captured_image(4, 4, [0, 255, 128, 255]));
    wait_for_file(&path);
    assert_eq!(host(&world), (false, None), "the host's settings are back");
    assert!(!world.contains_resource::<super::CaptureInFlight>());
}

/// The wireframe view sets a global `WireframeConfig` for the capture and puts the host's
/// back (none here) when the frame arrives.
#[cfg(feature = "render_debug")]
#[test]
fn a_wireframe_capture_restores_the_host_config() {
    use bevy::pbr::wireframe::WireframeConfig;
    let (mut world, _dir) = capture_world("wireframe-restore");
    start_capture(&mut world, json!({"debug_view": "wireframe"})).unwrap();
    assert!(world.resource::<WireframeConfig>().global);
    for _ in 0..8 {
        super::render_debug::wireframe_runner(&mut world);
    }
    complete_capture(&mut world, captured_image(4, 4, [0, 0, 0, 255]));
    assert!(!world.contains_resource::<WireframeConfig>());
    assert!(!world.contains_resource::<super::CaptureInFlight>());
}

/// An overlay view adds the overlay and the prepasses it needs to the camera for the
/// capture, and removes what it added when the frame arrives.
#[cfg(feature = "render_debug")]
#[test]
fn an_overlay_capture_restores_the_camera() {
    use bevy::core_pipeline::prepass::DepthPrepass;
    use bevy_dev_tools::render_debug::RenderDebugOverlay;
    let (mut world, _dir) = capture_world("overlay-restore");
    let camera = projection_camera(&mut world);
    let path = start_capture(&mut world, json!({"debug_view": "depth"})).unwrap();
    super::render_debug::runner(&mut world);
    assert!(world.get::<RenderDebugOverlay>(camera).is_some());
    assert!(world.get::<DepthPrepass>(camera).is_some());
    for _ in 0..8 {
        super::render_debug::runner(&mut world);
    }
    complete_capture(&mut world, captured_image(4, 4, [0, 0, 0, 255]));
    assert!(world.get::<RenderDebugOverlay>(camera).is_none());
    assert!(world.get::<DepthPrepass>(camera).is_none());
    assert!(!world.contains_resource::<super::CaptureInFlight>());
    // The view is named in the poll and the sidecar, though the capture was spawned frames
    // after the request.
    wait_for_file(&path);
    let served = poll(&mut world, json!({"path": path}));
    assert_eq!(served["debug_view"], json!("depth"), "{served}");
    let sidecar: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::path::Path::new(&path).with_extension("json")).unwrap(),
    )
    .unwrap();
    assert_eq!(sidecar["debug_view"], json!("depth"));
}

// ---------------------------------------------------------------------------
// review_0004: taps, key names, hidden rows, reading order, short errors.
// ---------------------------------------------------------------------------

/// Calls a device method as the dispatch does: the method, then the same frame's
/// `release_taps` (which arms a new tap), then frames.
fn call_device(app: &mut App, method: &str, params: serde_json::Value) -> serde_json::Value {
    let world = app.world_mut();
    let answer = match method {
        "keyboard" => super::keyboard_method(In(Some(params)), world),
        "mouse" => super::mouse_method(In(Some(params)), world),
        "gamepad" => super::gamepad_method(In(Some(params)), world),
        other => panic!("{other}"),
    }
    .unwrap();
    super::release_taps(world);
    answer
}

#[test]
fn a_tap_holds_its_key_for_exactly_hold_frames() {
    for hold in [1u32, 3, 7] {
        let mut app = booted_app();
        let answer = call_device(
            &mut app,
            "keyboard",
            json!({"key": "Space", "tap": true, "hold_frames": hold}),
        );
        assert_eq!(answer["tap"]["hold_frames"], json!(hold), "{answer}");
        let (mut held, mut presses, mut releases) = (0, 0, 0);
        for _ in 0..hold + 6 {
            app.update();
            let keys = app.world().resource::<ButtonInput<KeyCode>>();
            held += u32::from(keys.pressed(KeyCode::Space));
            presses += u32::from(keys.just_pressed(KeyCode::Space));
            releases += u32::from(keys.just_released(KeyCode::Space));
        }
        assert_eq!(
            (held, presses, releases),
            (hold, 1, 1),
            "hold_frames {hold}"
        );
        assert!(app.world().resource::<super::PendingTaps>().is_empty());
    }
    // The default is two frames, and a mouse button and a gamepad button tap the same way.
    let mut app = booted_app();
    call_device(
        &mut app,
        "mouse",
        json!({"input": "button", "button": "Left", "tap": true}),
    );
    let mut held = 0;
    for _ in 0..8 {
        app.update();
        held += u32::from(
            app.world()
                .resource::<ButtonInput<MouseButton>>()
                .pressed(MouseButton::Left),
        );
    }
    assert_eq!(held, 2);
    call_device(
        &mut app,
        "gamepad",
        json!({"input": "button", "button": "South", "tap": true, "hold_frames": 4}),
    );
    let mut held = 0;
    for _ in 0..10 {
        app.update();
        let mut pads = app.world_mut().query::<&Gamepad>();
        held += u32::from(
            pads.iter(app.world())
                .any(|pad| pad.pressed(GamepadButton::South)),
        );
    }
    assert_eq!(held, 4);
}

#[test]
fn tap_arguments_are_checked() {
    let mut app = booted_app();
    for (method, params, says) in [
        ("keyboard", json!({"key": "Space", "hold_frames": 3}), "tap"),
        (
            "keyboard",
            json!({"key": "Space", "tap": true, "pressed": false}),
            "pressed",
        ),
        (
            "keyboard",
            json!({"key": "Space", "tap": true, "hold_frames": 0}),
            "hold_frames",
        ),
        (
            "keyboard",
            json!({"key": "Space", "tap": true, "hold_frames": 601}),
            "hold_frames",
        ),
        (
            "mouse",
            json!({"input": "motion", "x": 1.0, "tap": true}),
            "tap",
        ),
        (
            "gamepad",
            json!({"input": "axis", "axis": "LeftStickX", "value": 1.0, "tap": true}),
            "tap",
        ),
    ] {
        let world = app.world_mut();
        let error = match method {
            "keyboard" => super::keyboard_method(In(Some(params.clone())), world),
            "mouse" => super::mouse_method(In(Some(params.clone())), world),
            _ => super::gamepad_method(In(Some(params.clone())), world),
        }
        .unwrap_err();
        assert_eq!(error.code, crate::MethodError::INVALID_PARAMS, "{params}");
        assert!(error.message.contains(says), "{params}: {}", error.message);
        // A refused call presses nothing and queues nothing.
        assert!(
            world.resource::<super::PendingTaps>().is_empty(),
            "{params}"
        );
    }
    app.update();
    assert!(
        app.world()
            .resource::<ButtonInput<KeyCode>>()
            .get_pressed()
            .next()
            .is_none()
    );
}

#[test]
fn key_names_are_exact_and_near_misses_are_named() {
    assert_eq!(super::parse_key("Escape").unwrap(), KeyCode::Escape);
    assert_eq!(super::parse_key("KeyW").unwrap(), KeyCode::KeyW);
    for (wrong, meant) in [
        ("Esc", "Escape"),
        ("esc", "Escape"),
        ("Return", "Enter"),
        ("a", "KeyA"),
        ("W", "KeyW"),
        ("7", "Digit7"),
        ("Shift", "ShiftLeft"),
        ("ctrl", "ControlLeft"),
        ("shift_right", "ShiftRight"),
        ("escape", "Escape"),
        ("arrowup", "ArrowUp"),
        ("up", "ArrowUp"),
        ("KeyWW", "KeyW"),
        ("Spcae", "Space"),
    ] {
        let error = super::parse_key(wrong).unwrap_err();
        assert!(
            error.message.contains(&format!("did you mean `{meant}`?")),
            "{wrong}: {}",
            error.message
        );
        // The message is short: the keys an agent needs, not serde's 160 variants.
        assert!(error.message.len() < 400, "{}", error.message);
    }
    let none = super::parse_key("Xyzzy-plugh").unwrap_err();
    assert!(!none.message.contains("did you mean"), "{}", none.message);
}

#[test]
fn hidden_rows_are_listed_with_their_side_and_scroll_area() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        let list = commands
            .spawn((
                Name::new("levels"),
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(100.0),
                    top: Val::Px(100.0),
                    width: Val::Px(200.0),
                    height: Val::Px(100.0),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
            ))
            .id();
        for i in 0..6 {
            commands.spawn((
                ChildOf(list),
                bevy::ui_widgets::Button,
                Node {
                    height: Val::Px(40.0),
                    flex_shrink: 0.0,
                    ..default()
                },
                children![Text::new(format!("Row {i}"))],
            ));
        }
    });
    for _ in 0..4 {
        app.update();
    }
    let list = {
        let mut names = app.world_mut().query::<(Entity, &Name)>();
        names
            .iter(app.world())
            .find(|(_, name)| name.as_str() == "levels")
            .unwrap()
            .0
    };
    let plain = dump_ui(app.world_mut(), json!({"refresh": true}));
    assert!(rows(&plain).iter().all(|row| row["text"] != json!("Row 4")));
    assert!(
        rows(&plain)
            .iter()
            .all(|row| row.get("scroll_area").is_none()),
        "without include_hidden rows carry no scroll_area"
    );

    let dump = dump_ui(
        app.world_mut(),
        json!({"refresh": true, "include_hidden": true}),
    );
    let hidden = row(&dump, "Row 4");
    assert_eq!(hidden["scrolled_out"], json!("below"), "{hidden}");
    assert_eq!(
        hidden["rect"],
        json!([100, 260, 200, 40]),
        "its layout rect"
    );
    assert_eq!(hidden["clipped"], json!(null));
    let area = json!({"entity": list, "rect": [100, 100, 200, 100]});
    assert_eq!(hidden["scroll_area"], area);
    let visible = row(&dump, "Row 0");
    assert_eq!(
        (
            visible["scrolled_out"].clone(),
            visible["scroll_area"].clone()
        ),
        (json!(null), area)
    );
    assert_eq!(row(&dump, "Row 2")["clipped"], json!(true));

    // Scrolled to the bottom, the first rows are out above.
    app.world_mut()
        .entity_mut(list)
        .insert(bevy::ui::ScrollPosition(Vec2::new(0.0, 140.0)));
    for _ in 0..3 {
        app.update();
    }
    let dump = dump_ui(
        app.world_mut(),
        json!({"refresh": true, "include_hidden": true}),
    );
    assert_eq!(row(&dump, "Row 0")["scrolled_out"], json!("above"));
    assert_eq!(row(&dump, "Row 5")["scrolled_out"], json!(null));
}

#[test]
fn rects_past_a_scroll_area_are_on_its_side() {
    let area = Rect::new(100.0, 100.0, 300.0, 200.0);
    let at = |x: f32, y: f32| Rect::from_corners(Vec2::new(x, y), Vec2::new(x + 50.0, y + 20.0));
    assert_eq!(super::scrolled_side(at(120.0, 60.0), area), Some("above"));
    assert_eq!(super::scrolled_side(at(120.0, 80.0), area), Some("above"));
    assert_eq!(super::scrolled_side(at(120.0, 200.0), area), Some("below"));
    assert_eq!(super::scrolled_side(at(40.0, 120.0), area), Some("left"));
    assert_eq!(super::scrolled_side(at(300.0, 120.0), area), Some("right"));
    assert_eq!(
        super::scrolled_side(at(120.0, 90.0), area),
        None,
        "cut, not out"
    );
}

#[test]
fn marks_read_top_to_bottom_left_to_right() {
    // A menu, given back to front: a row of two buttons a few pixels out of line, then two
    // buttons below, then a title above.
    let rows = vec![
        ([300.0, 202.0, 80.0, 30.0], "right"),
        ([100.0, 200.0, 80.0, 30.0], "left"),
        ([100.0, 300.0, 280.0, 30.0], "bottom"),
        ([100.0, 250.0, 280.0, 30.0], "middle"),
        ([100.0, 100.0, 280.0, 60.0], "title"),
    ];
    let order: Vec<&str> = super::in_reading_order(rows)
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    assert_eq!(order, ["title", "left", "right", "middle", "bottom"]);
    // Any input order, no panic: the sort compares by one key at a time.
    let many: Vec<([f32; 4], usize)> = (0..200)
        .map(|i| {
            let i = i as f32;
            (
                [
                    (i * 37.0) % 500.0,
                    (i * 53.0) % 400.0,
                    10.0 + i % 30.0,
                    5.0 + i % 40.0,
                ],
                0,
            )
        })
        .collect();
    assert_eq!(super::in_reading_order(many).len(), 200);
}

#[test]
fn reflect_errors_keep_their_first_sentence() {
    let long = "type `foo::Bar` did not register the `ReflectSerialize` or `ReflectSerializeWithRegistry` type data. For certain types, this may need to be registered manually using `register_type_data` (stack: `foo::Bar`)";
    assert_eq!(
        super::short_error(&long),
        "type `foo::Bar` did not register the `ReflectSerialize` or `ReflectSerializeWithRegistry` type data."
    );
    let endless = "x".repeat(500);
    assert_eq!(super::short_error(&endless).chars().count(), 160);
}

#[test]
fn entity_errors_name_the_id_the_tools_use() {
    let entity = Entity::from_raw_u32(7).unwrap();
    let label = super::entity_label(entity);
    assert!(
        label.starts_with(&format!("{} (", entity.to_bits())),
        "{label}"
    );
}

#[test]
fn exit_writes_app_exit_after_its_delay() {
    let mut app = booted_app();
    let answer = super::exit_method(In(Some(json!({"code": 3}))), app.world_mut()).unwrap();
    assert_eq!(
        (answer["exiting"].clone(), answer["code"].clone()),
        (json!(true), json!(3))
    );
    app.update();
    assert!(
        app.should_exit().is_none(),
        "not before the answer has had time to leave"
    );
    std::thread::sleep(super::EXIT_DELAY + std::time::Duration::from_millis(50));
    app.update();
    assert_eq!(
        app.should_exit(),
        Some(AppExit::Error(std::num::NonZero::new(3).unwrap()))
    );
}

#[test]
fn ui_rows_match_by_name_and_find_skips_resource_entities() {
    let mut app = no_render_app();
    app.add_systems(Startup, |mut commands: Commands| {
        commands.spawn((
            Name::new("volume_slider"),
            bevy::ui_widgets::Button,
            Node {
                width: Val::Px(120.0),
                height: Val::Px(20.0),
                ..default()
            },
        ));
    });
    for _ in 0..4 {
        app.update();
    }
    // A slider has no text and a number for a value: its name is what an agent knows.
    let dump = dump_ui(
        app.world_mut(),
        json!({"refresh": true, "text_contains": "VOLUME"}),
    );
    assert_eq!(rows(&dump).len(), 1, "{dump}");
    assert_eq!(rows(&dump)[0]["name"], json!("volume_slider"));

    // Bevy 0.20 keeps each resource on an entity: none of them is the game's.
    let world = app.world_mut();
    let answer = super::find_method(In(Some(json!({"limit": 500}))), world).unwrap();
    let resource_entities: Vec<u64> = {
        let mut query = world.query_filtered::<Entity, With<bevy::ecs::resource::IsResource>>();
        query.iter(world).map(|entity| entity.to_bits()).collect()
    };
    assert!(!resource_entities.is_empty());
    let listed = answer["entities"].as_array().unwrap();
    assert!(
        listed
            .iter()
            .all(|row| !resource_entities.contains(&row["entity"].as_u64().unwrap())),
        "{answer}"
    );
    assert!(
        answer["common"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["component"] != json!("IsResource")),
        "{answer}"
    );
}

/// `game/exit`'s `AppExit` is written in `Last`, in bevy's `ExitSystems` (where a closed window
/// writes its own), so a game system after that set sees it in the frame the app ends. Written
/// after `Last`, in the dispatch, it reached no game system at all: a game that leaves its
/// server on exit (p19 holds the exit there) never got the chance.
#[test]
fn exit_game_reaches_systems_after_bevys_exit_systems() {
    #[derive(Resource, Default)]
    struct Seen(bool);
    let mut app = no_render_app();
    app.init_resource::<Seen>();
    app.add_systems(
        Last,
        (|exits: Res<Messages<AppExit>>, mut seen: ResMut<Seen>| {
            if !exits.is_empty() {
                seen.0 = true;
            }
        })
        .after(bevy::window::ExitSystems),
    );
    app.update();
    crate::dispatch::run(app.world_mut(), "game/exit", None).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.world().resource::<Messages<AppExit>>().is_empty() {
        assert!(std::time::Instant::now() < deadline, "no AppExit");
        std::thread::sleep(std::time::Duration::from_millis(20));
        app.update();
    }
    assert!(
        app.world().resource::<Seen>().0,
        "the exit was written after the game's last system"
    );
}

/// `entity_from_value` reads the logs' `index v generation` form as the same entity
/// `to_bits` names (BRP callers get it too, not only the MCP tools).
#[test]
fn entity_ids_read_the_display_form() {
    // Bevy's own `Display` against the bits, at generations 0 and 1 and the largest index.
    for bits in [4294966683_u64, 8589933367, (7 << 32) | 1] {
        let entity = Entity::try_from_bits(bits).unwrap();
        let shown = format!("{entity}");
        assert_eq!(
            super::entity_from_value(&serde_json::json!(shown)),
            Some(entity),
            "{shown}"
        );
        assert_eq!(
            super::entity_from_value(&serde_json::json!(bits)),
            Some(entity)
        );
    }
    assert_eq!(
        format!("{}", Entity::try_from_bits(8589933367).unwrap()),
        "1224v1"
    );
    // The placeholder's index, and overflowing parts, name no entity.
    for bad in [
        "4294967295v0",
        "4294967296v0",
        "1v4294967296",
        "-1v0",
        "PLACEHOLDER",
    ] {
        assert_eq!(
            super::entity_from_value(&serde_json::json!(bad)),
            None,
            "{bad}"
        );
    }
}

/// review_0005 E10: resetting a device cancels any pending tap releases queued for it so a
/// fresh press afterwards is not prematurely released by the stale tap.
#[test]
fn reset_cancels_pending_taps() {
    let mut app = no_render_app();
    app.update();
    // Queue a long keyboard tap, reset keyboard, then press the same key normally.
    crate::dispatch::run(
        app.world_mut(),
        "game/keyboard",
        Some(json!({"key": "KeyW", "tap": true, "hold_frames": 5})),
    )
    .unwrap();
    app.update();
    assert!(
        !app.world().resource::<super::PendingTaps>().is_empty(),
        "tap queued"
    );
    crate::dispatch::run(
        app.world_mut(),
        "game/keyboard",
        Some(json!({"reset": true})),
    )
    .unwrap();
    assert!(
        app.world().resource::<super::PendingTaps>().is_empty(),
        "keyboard reset cancels pending keyboard taps"
    );
    // Reject tap/hold_frames on keyboard reset.
    assert!(
        crate::dispatch::run(
            app.world_mut(),
            "game/keyboard",
            Some(json!({"reset": true, "tap": true})),
        )
        .is_err()
    );
    // Fresh press must remain held past the old tap's hold_frames.
    crate::dispatch::run(
        app.world_mut(),
        "game/keyboard",
        Some(json!({"key": "KeyW", "pressed": true})),
    )
    .unwrap();
    for _ in 0..8 {
        app.update();
    }
    assert!(
        app.world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::KeyW),
        "fresh KeyW press was prematurely released by cancelled tap"
    );

    // Same for mouse and gamepad resets.
    crate::dispatch::run(
        app.world_mut(),
        "game/mouse",
        Some(json!({"input": "button", "button": "Left", "tap": true, "hold_frames": 5})),
    )
    .unwrap();
    app.update();
    crate::dispatch::run(
        app.world_mut(),
        "game/mouse",
        Some(json!({"input": "reset"})),
    )
    .unwrap();
    assert!(app.world().resource::<super::PendingTaps>().is_empty());

    crate::dispatch::run(
        app.world_mut(),
        "game/gamepad",
        Some(json!({"input": "button", "button": "South", "tap": true, "hold_frames": 5})),
    )
    .unwrap();
    app.update();
    crate::dispatch::run(
        app.world_mut(),
        "game/gamepad",
        Some(json!({"input": "reset"})),
    )
    .unwrap();
    assert!(app.world().resource::<super::PendingTaps>().is_empty());
}

/// review_0005 E12: `find_method` and `inspect_method` return a clean error rather than
/// panicking on a world without `AppTypeRegistry`.
#[test]
fn find_and_inspect_return_errors_without_type_registry() {
    let mut world = World::new();
    let entity = world.spawn_empty().id();
    let find_err = super::find_method(In(Some(json!({}))), &mut world).unwrap_err();
    assert!(
        find_err.message.contains("AppTypeRegistry"),
        "{}",
        find_err.message
    );
    let inspect_err = super::inspect_method(
        In(Some(json!({"entity": entity.to_bits()}))),
        &mut world,
    )
    .unwrap_err();
    assert!(
        inspect_err.message.contains("AppTypeRegistry"),
        "{}",
        inspect_err.message
    );
}

/// review_0005 E12: `curtain::lower_when_idle` expires a stalled `CaptureInFlight` past
/// `MAX_IN_FLIGHT_FRAMES` so a windowed blackout curtain cannot stay black forever if a
/// screenshot observer never fires.
#[test]
fn curtain_expires_stale_in_flight_capture() {
    let (mut world, dir) = capture_world("curtain-expire");
    // Windowed mode (no offscreen CaptureTarget): curtain raises for debug views.
    world.remove_resource::<crate::headless::CaptureTarget>();
    world.init_resource::<Assets<Image>>();
    world.insert_resource(bevy::diagnostic::FrameCount(1));
    world.insert_resource(super::curtain::CaptureBlackout(true));
    let _window = world
        .spawn((
            bevy::window::Window::default(),
            bevy::window::PrimaryWindow,
        ))
        .id();
    let cam = world.spawn((Camera2d, bevy::camera::RenderTarget::default())).id();
    super::curtain::raise_for(&mut world, "depth");
    assert!(
        world.contains_resource::<super::curtain::Curtain>(),
        "curtain raised"
    );
    world.insert_resource(super::CaptureInFlight::for_test_at(
        dir.join("stalled.png"),
        1,
    ));
    // Still fresh: curtain stays up.
    world.resource_mut::<bevy::diagnostic::FrameCount>().0 = 10;
    super::curtain::lower_when_idle(&mut world);
    assert!(world.contains_resource::<super::CaptureInFlight>());
    assert!(world.contains_resource::<super::curtain::Curtain>());

    // Past MAX_IN_FLIGHT_FRAMES: stale capture expires and curtain lowers after GRACE_FRAMES.
    world.resource_mut::<bevy::diagnostic::FrameCount>().0 = 1 + super::MAX_IN_FLIGHT_FRAMES + 1;
    for _ in 0..=super::curtain::GRACE_FRAMES {
        super::curtain::lower_when_idle(&mut world);
    }
    assert!(
        !world.contains_resource::<super::CaptureInFlight>(),
        "stale CaptureInFlight expired"
    );
    assert!(
        !world.contains_resource::<super::curtain::Curtain>(),
        "curtain lowered once stale capture expired"
    );
    assert!(
        matches!(
            world.get::<bevy::camera::RenderTarget>(cam),
            Some(bevy::camera::RenderTarget::Window(
                bevy::window::WindowRef::Primary
            ))
        ),
        "window camera restored"
    );
}

/// review_0005 E12: deferred captures (waiting for pipeline warm-up) collect `marks` on the
/// capture frame, not the request frame, matching `record_capture`.
#[test]
fn deferred_capture_collects_marks_on_capture_frame() {
    let (mut world, _dir) = capture_world("deferred-marks");
    projection_camera(&mut world);
    let mover = aabb_entity(
        &mut world,
        "mover",
        Vec3::new(0.0, 0.0, -10.0),
        Vec3::ZERO,
        1.0,
    );
    // Simulate pipelines still compiling so the plain capture is deferred.
    let pending = super::PendingPipelines::default();
    pending
        .waiting
        .store(1, std::sync::atomic::Ordering::Relaxed);
    pending.rendered.store(
        super::RENDER_STARTUP_FRAMES,
        std::sync::atomic::Ordering::Relaxed,
    );
    world.insert_resource(pending.clone());

    let _path = start_capture(&mut world, json!({"marks": true})).unwrap();
    assert!(
        world.contains_resource::<super::PendingPlainCapture>(),
        "capture deferred while pipelines compile"
    );
    assert!(
        world.resource::<super::LastCaptureParams>().marks.is_empty(),
        "marks not collected yet on request frame"
    );

    // Move the entity before the capture actually fires.
    *world.get_mut::<GlobalTransform>(mover).unwrap() =
        GlobalTransform::from_translation(Vec3::new(4.0, 0.0, -10.0));
    let expected = visible_entities(&mut world);
    let expected_box = expected[0].2.map(|v| v as f32);

    // Finish pipeline warm-up and run the deferred capture runner.
    pending
        .waiting
        .store(0, std::sync::atomic::Ordering::Relaxed);
    super::plain_capture_runner(&mut world);
    let marks = &world.resource::<super::LastCaptureParams>().marks;
    assert_eq!(marks.len(), 1);
    assert_eq!(
        marks[0].rect, expected_box,
        "marks reflect capture-frame position, not request-frame position"
    );
}

/// `game/find` `values` returns requested reflected components inline per matched entity in a
/// single call (omitting optional components an entity doesn't carry, rejecting unknown names
/// or > 16 names up front).
#[test]
fn find_entities_returns_requested_component_values_inline() {
    let mut app = no_render_app();
    app.register_type::<Hp>();
    let a = app
        .world_mut()
        .spawn((
            Name::new("cube_a"),
            Transform::from_xyz(1.0, 2.0, 3.0),
            Hp(50),
        ))
        .id();
    let b = app
        .world_mut()
        .spawn((Name::new("cube_b"), Transform::from_xyz(4.0, 5.0, 6.0)))
        .id();
    app.update();

    let answer = crate::dispatch::run(
        app.world_mut(),
        "game/find",
        Some(json!({
            "name_contains": "cube_",
            "values": ["Transform", "Hp", "Transform"],
        })),
    )
    .unwrap();
    assert_eq!(answer["total"], json!(2), "{answer}");
    let rows = answer["entities"].as_array().unwrap();
    let row_a = rows
        .iter()
        .find(|row| row["entity"] == json!(a.to_bits()))
        .unwrap();
    let row_b = rows
        .iter()
        .find(|row| row["entity"] == json!(b.to_bits()))
        .unwrap();
    assert_eq!(
        row_a["values"]["Transform"]["translation"],
        json!([1.0, 2.0, 3.0])
    );
    assert_eq!(row_a["values"]["Hp"], json!(50));
    assert_eq!(
        row_b["values"]["Transform"]["translation"],
        json!([4.0, 5.0, 6.0])
    );
    assert!(
        row_b["values"].get("Hp").is_none(),
        "missing optional component is omitted: {row_b}"
    );

    // Unknown component name fails cleanly even when no entities match.
    let bad = crate::dispatch::run(
        app.world_mut(),
        "game/find",
        Some(json!({"name_contains": "nobody", "values": ["NotAComponent"]})),
    )
    .unwrap_err();
    assert_eq!(bad.code, crate::MethodError::INVALID_PARAMS);

    // Over 16 requested values fails cleanly.
    let too_many: Vec<&str> = vec!["Transform"; 17];
    let over = crate::dispatch::run(
        app.world_mut(),
        "game/find",
        Some(json!({"values": too_many})),
    )
    .unwrap_err();
    assert_eq!(over.code, crate::MethodError::INVALID_PARAMS);
}

/// `game/screenshot` `view` validates geometry, spawns a temporary `HarnessCaptureCamera`
/// `Camera3d`, deactivates any existing `Camera3d` (even one holding `IsDefaultUiCamera`),
/// defers for warm-up frames, and despawns the temporary camera on restore.
#[test]
fn view_capture_spawns_temp_camera_and_despawns_on_restore() {
    let (mut world, _dir) = capture_world("view-capture");
    // Simulate a first-person Camera3d that ALSO holds IsDefaultUiCamera (like prototype_19).
    let fps_cam = world
        .spawn((
            Camera3d::default(),
            Camera::default(),
            bevy::camera::RenderTarget::default(),
            bevy::ui::IsDefaultUiCamera,
            Msaa::Off,
        ))
        .id();

    // Validation failures leave the world untouched.
    for bad in [
        json!({"camera": fps_cam.to_bits(), "view": {"position": [0, 2, 5], "look_at": [0, 0, 0]}}),
        json!({"view": {"position": [1, 1, 1], "look_at": [1, 1, 1]}}),
        json!({"view": {"position": [0, 2, 5], "look_at": [0, 0, 0], "up": [0, 0, 0]}}),
        json!({"view": {"position": [0, 5, 0], "look_at": [0, 0, 0], "up": [0, 1, 0]}}),
        json!({"view": {"position": [0, 2, 5], "look_at": [0, 0, 0], "fov_deg": 0.0}}),
        json!({"view": {"position": [0, 2, 5], "look_at": [0, 0, 0], "fov_deg": 180.0}}),
    ] {
        let err = super::screenshot_start_method(In(Some(bad.clone())), &mut world).unwrap_err();
        assert_eq!(err.code, crate::MethodError::INVALID_PARAMS, "{bad}: {}", err.message);
        assert!(world.get::<Camera>(fps_cam).unwrap().is_active, "{bad}");
        assert!(
            world
                .query_filtered::<Entity, With<crate::HarnessCaptureCamera>>()
                .iter(&world)
                .count()
                == 0,
            "{bad}"
        );
    }

    // Valid view capture spawns HarnessCaptureCamera, deactivates fps_cam, and defers 2 frames.
    let _path = start_capture(
        &mut world,
        json!({
            "view": {
                "position": [3.0, 4.0, 5.0],
                "look_at": [0.0, 1.0, 0.0],
                "fov_deg": 60.0,
            }
        }),
    )
    .unwrap();
    let temp_cams: Vec<Entity> = world
        .query_filtered::<Entity, With<crate::HarnessCaptureCamera>>()
        .iter(&world)
        .collect();
    assert_eq!(temp_cams.len(), 1, "one temporary capture camera spawned");
    let temp = temp_cams[0];
    assert!(
        !world.get::<Camera>(fps_cam).unwrap().is_active,
        "3D FPS camera deactivated even though it carries IsDefaultUiCamera"
    );
    assert_eq!(
        world.get::<Msaa>(temp).copied(),
        Some(Msaa::Off),
        "cloned Msaa from template camera"
    );
    assert!(
        world.contains_resource::<super::PendingPlainCapture>(),
        "view capture defers for camera warm-up"
    );

    // With PendingPipelines present, plain_capture_runner waits until the temp camera has
    // resolved `target_info` AND the render world reports it extracted with 0 waiting pipelines.
    let pending = super::PendingPipelines::default();
    pending.rendered.store(
        super::RENDER_STARTUP_FRAMES,
        std::sync::atomic::Ordering::Relaxed,
    );
    world.insert_resource(pending.clone());

    // Not ready yet: neither `target_info` nor render-world extraction has completed.
    super::plain_capture_runner(&mut world);
    assert!(world.contains_resource::<super::PendingPlainCapture>());

    // Main-world `target_info` resolved, but render world hasn't extracted the camera yet.
    world.get_mut::<Camera>(temp).unwrap().computed.target_info =
        Some(bevy::camera::RenderTargetInfo {
            physical_size: UVec2::new(1280, 800),
            scale_factor: 1.0,
        });
    super::plain_capture_runner(&mut world);
    assert!(world.contains_resource::<super::PendingPlainCapture>());

    // Render world extracted `temp` with 1 pipeline still compiling: still waits.
    pending
        .waiting
        .store(1, std::sync::atomic::Ordering::Relaxed);
    super::plain_capture_runner(&mut world);
    assert!(world.contains_resource::<super::PendingPlainCapture>());

    // Render world completes with 0 waiting pipelines: 1 pass is not enough (GPU light
    // clustering needs CAMERA_READY_FRAMES consecutive passes), 2 passes captures!
    pending
        .waiting
        .store(0, std::sync::atomic::Ordering::Relaxed);
    pending
        .ready_cameras
        .lock()
        .unwrap()
        .insert(temp.to_bits(), super::CAMERA_READY_FRAMES - 1);
    super::plain_capture_runner(&mut world);
    assert!(world.contains_resource::<super::PendingPlainCapture>());
    pending
        .ready_cameras
        .lock()
        .unwrap()
        .insert(temp.to_bits(), super::CAMERA_READY_FRAMES);
    super::plain_capture_runner(&mut world);
    assert!(!world.contains_resource::<super::PendingPlainCapture>());

    // Restore despawns the temporary camera and re-activates the FPS camera.
    super::undo_camera_capture(&mut world);
    assert!(world.get_entity(temp).is_err(), "temp camera despawned");
    assert!(
        world.get::<Camera>(fps_cam).unwrap().is_active,
        "original FPS camera restored"
    );
}

#[test]
fn on_demand_render_gates_extract_and_waits_for_fresh_frame() {
    use bevy::app::{AppLabel, SubApp};
    use bevy::camera::RenderTarget;
    use bevy::render::RenderApp;
    use std::path::PathBuf;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let mut app = App::new();
    app.init_resource::<Assets<Image>>();
    let target_handle = {
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        crate::headless::OffscreenRenderTarget::new(640, 480, &mut images).0
    };
    app.insert_resource(crate::headless::CaptureTarget(target_handle.clone()));

    let active_cam = app
        .world_mut()
        .spawn((
            Camera::default(),
            RenderTarget::Image(target_handle.clone().into()),
        ))
        .id();
    let inactive_cam = app
        .world_mut()
        .spawn((
            Camera {
                is_active: false,
                ..default()
            },
            RenderTarget::Image(target_handle.clone().into()),
        ))
        .id();
    // Resolve target_info so `active_capture_cameras_ready` can check `ready_cameras`.
    app.world_mut()
        .get_mut::<Camera>(active_cam)
        .unwrap()
        .computed
        .target_info = Some(bevy::camera::RenderTargetInfo {
        physical_size: UVec2::new(640, 480),
        scale_factor: 1.0,
    });

    // Install a minimal mock RenderApp whose extract observes `Camera::is_active`.
    let saw_active_during_extract = Arc::new(AtomicBool::new(false));
    let saw_inactive_during_extract = Arc::new(AtomicBool::new(false));
    let probe_active = saw_active_during_extract.clone();
    let probe_inactive = saw_inactive_during_extract.clone();
    let mut render_sub = SubApp::new();
    render_sub.set_extract(move |main, _render| {
        probe_active.store(
            main.get::<Camera>(active_cam).unwrap().is_active,
            Ordering::SeqCst,
        );
        probe_inactive.store(
            main.get::<Camera>(inactive_cam).unwrap().is_active,
            Ordering::SeqCst,
        );
    });
    app.insert_sub_app(RenderApp, render_sub);
    super::install_on_demand_render(&mut app);

    let run_extract = |app: &mut App| {
        let bevy::app::SubApps { main, sub_apps } = app.sub_apps_mut();
        sub_apps
            .get_mut(&RenderApp.intern())
            .unwrap()
            .extract(main.world_mut());
    };

    // Idle: active_cam is suppressed ONLY inside extract, then immediately restored in MainWorld.
    let change_tick_before = app
        .world()
        .entity(active_cam)
        .get_ref::<Camera>()
        .unwrap()
        .last_changed();
    run_extract(&mut app);
    assert!(
        !saw_active_during_extract.load(Ordering::SeqCst),
        "idle extract sees offscreen camera inactive"
    );
    assert!(
        !saw_inactive_during_extract.load(Ordering::SeqCst),
        "already-inactive camera stays inactive"
    );
    assert!(
        app.world().get::<Camera>(active_cam).unwrap().is_active,
        "main-world active camera restored immediately after extract"
    );
    assert!(
        !app.world().get::<Camera>(inactive_cam).unwrap().is_active,
        "already-inactive camera is not accidentally activated"
    );
    assert_eq!(
        app.world()
            .entity(active_cam)
            .get_ref::<Camera>()
            .unwrap()
            .last_changed(),
        change_tick_before,
        "extract suppression bypasses change detection"
    );

    // While CaptureInFlight is present, extract keeps the camera active.
    app.insert_resource(super::CaptureInFlight::for_test_at(
        PathBuf::from("/tmp/on-demand-test.png"),
        0,
    ));
    run_extract(&mut app);
    assert!(
        saw_active_during_extract.load(Ordering::SeqCst),
        "capture in flight wakes camera extraction"
    );
    assert!(
        !saw_inactive_during_extract.load(Ordering::SeqCst),
        "already-inactive camera still inactive during capture"
    );

    // After CaptureInFlight clears, ON_DEMAND_GRACE_FRAMES stay awake, then it sleeps again.
    app.world_mut().remove_resource::<super::CaptureInFlight>();
    for _ in 0..super::ON_DEMAND_GRACE_FRAMES {
        run_extract(&mut app);
        assert!(
            saw_active_during_extract.load(Ordering::SeqCst),
            "grace frames stay awake"
        );
    }
    run_extract(&mut app);
    assert!(
        !saw_active_during_extract.load(Ordering::SeqCst),
        "returns to sleep once grace window expires"
    );

    // Plain capture waits for `ready_cameras` when waking from on-demand sleep.
    let pending = super::PendingPipelines::default();
    pending
        .rendered
        .store(super::RENDER_STARTUP_FRAMES, Ordering::Relaxed);
    app.insert_resource(pending.clone());
    assert!(
        !super::active_capture_cameras_ready(app.world()),
        "sleeping (empty ready_cameras) defers plain capture for 1 fresh frame"
    );
    pending
        .ready_cameras
        .lock()
        .unwrap()
        .insert(active_cam.to_bits(), super::CAMERA_READY_FRAMES - 1);
    assert!(
        !super::active_capture_cameras_ready(app.world()),
        "1 pass after wake still waits for GPU light clustering"
    );
    pending
        .ready_cameras
        .lock()
        .unwrap()
        .insert(active_cam.to_bits(), super::CAMERA_READY_FRAMES);
    assert!(
        super::active_capture_cameras_ready(app.world()),
        "ready once active capture camera completed CAMERA_READY_FRAMES passes with 0 waiting pipelines"
    );
}
