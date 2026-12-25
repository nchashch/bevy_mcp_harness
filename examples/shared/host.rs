//! The host composition the demo games (`menu_ui`, `arena_2d`, `fps_3d`, `quest_3d`) share.
//! Three modes ([`Mode`]):
//! - default — a real window: a person plays with keyboard and mouse while an agent drives the
//!   same game over MCP; screenshots are captures of the window.
//! - `--offscreen` — GPU rendering into an image, no window (what `examples/headless.rs`
//!   `--render` spells out with comments): agent-only, screenshots work.
//! - `--no-render` — no GPU, no window, no screenshots (`tests/demos.rs`, CI).
//!
//! `--mcp-port` moves the listener and `--no-listener` opens none
//! (`McpHarnessConfig::from_env`). `--size <w>x<h>` sizes the window or the offscreen target
//! (default 1280x800, which the walkthroughs' coordinates assume): checking a layout, such
//! as the playtest overlay's, at another resolution.
use std::time::Duration;

use bevy::app::{ScheduleRunnerPlugin, TaskPoolPlugin};
use bevy::diagnostic::FrameCountPlugin;
use bevy::picking::input::PointerInputPlugin;
use bevy::prelude::*;
use bevy::time::TimePlugin;
use bevy::window::ExitCondition;
use bevy_mcp_harness::{BevyMcpHarnessPlugin, DEFAULT_OFFSCREEN_SIZE, McpHarnessConfig};

/// Bevy's log plugin with the harness's capture layer: the agent's `logs` tool reads what the
/// game logs.
fn log_plugin() -> bevy::log::LogPlugin {
    bevy::log::LogPlugin {
        custom_layer: bevy_mcp_harness::log_capture_layer,
        ..default()
    }
}

/// How the demo runs: chosen by `--offscreen` / `--no-render`, a window otherwise.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Window,
    Offscreen,
    NoRender,
}

pub fn mode() -> Mode {
    let flag = |name: &str| std::env::args().any(|arg| arg == name);
    if flag("--no-render") {
        Mode::NoRender
    } else if flag("--offscreen") {
        Mode::Offscreen
    } else {
        Mode::Window
    }
}

/// `--size <w>x<h>`, else [`DEFAULT_OFFSCREEN_SIZE`]. A malformed size is an error at start.
pub fn size() -> UVec2 {
    let args: Vec<String> = std::env::args().collect();
    let Some(value) = args
        .iter()
        .position(|arg| arg == "--size")
        .and_then(|i| args.get(i + 1))
    else {
        return DEFAULT_OFFSCREEN_SIZE;
    };
    let parsed = value
        .split_once('x')
        .and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?)))
        .filter(|size| size.x >= 64 && size.y >= 64 && size.x <= 8192 && size.y <= 8192);
    parsed.unwrap_or_else(|| panic!("--size {value}: expected <width>x<height>, 64 to 8192"))
}

/// The app with the harness added; `customize` sets the game's hooks (`state_snapshot`, …).
/// `title` names the window.
pub fn host_app(title: &str, customize: impl FnOnce(&mut McpHarnessConfig)) -> App {
    let mode = mode();
    let mut app = App::new();
    if mode == Mode::Window {
        // The full DefaultPlugins: winit opens the window and reads the real keyboard, mouse
        // and gamepads. Same logical size as the offscreen target, so coordinates in the
        // walkthroughs carry over. The game keeps running at full rate unfocused, so an agent
        // can drive it while the window sits behind a terminal.
        app.add_plugins(DefaultPlugins.set(log_plugin()).set(WindowPlugin {
            primary_window: Some(Window {
                title: title.to_owned(),
                resolution: (size().x, size().y).into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(bevy::winit::WinitSettings {
            focused_mode: bevy::winit::UpdateMode::Continuous,
            unfocused_mode: bevy::winit::UpdateMode::Continuous,
        });
        let config = McpHarnessConfig {
            offscreen: bevy_mcp_harness::OffscreenMode::Windowed,
            ..McpHarnessConfig::from_env()
        };
        return finish(app, config, customize);
    }
    if mode == Mode::Offscreen {
        // DefaultPlugins minus winit (no window to open) and pipelined rendering (breaks under
        // ScheduleRunnerPlugin), plus a primary `Window` entity: bevy_picking casts no ray
        // without one, even for the offscreen target the harness renders to.
        app.add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>()
                .set(log_plugin())
                .set(bevy::window::WindowPlugin {
                    primary_window: Some(Window::default()),
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
        );
    } else {
        // Just what game logic, UI layout and picking need — no render plugins at all.
        app.add_plugins((
            TaskPoolPlugin::default(),
            FrameCountPlugin,
            TimePlugin,
            bevy::transform::TransformPlugin,
            log_plugin(),
            bevy::window::WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            },
            bevy::asset::AssetPlugin::default(),
            bevy::text::TextPlugin,
            bevy::ui::UiPlugin,
            bevy::ui_widgets::UiWidgetsPlugins,
            bevy::input_focus::InputFocusPlugin,
            bevy::input::InputPlugin,
            bevy::picking::PickingPlugin,
            PointerInputPlugin,
            bevy::picking::InteractionPlugin,
        ));
        // Routes key presses to the focused widget: a text field types nothing without it.
        // Ctrl-C (SIGINT) exits through `AppExit`, as with `DefaultPlugins`: `tests/demos.rs`
        // stops a demo that way, so an instrumented run writes its coverage.
        app.add_plugins((
            bevy::input_focus::InputDispatchPlugin,
            bevy::state::app::StatesPlugin,
            bevy::app::TerminalCtrlCHandlerPlugin,
        ));
        // UiPlugin's image-node systems read it; a render plugin normally registers it.
        app.init_asset::<bevy::image::TextureAtlasLayout>();
    }
    app.add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(
        1.0 / 60.0,
    )));
    let config = McpHarnessConfig {
        offscreen: bevy_mcp_harness::OffscreenMode::Owned(size()),
        no_render: mode == Mode::NoRender,
        ..McpHarnessConfig::from_env()
    };
    finish(app, config, customize)
}

fn finish(
    mut app: App,
    mut config: McpHarnessConfig,
    customize: impl FnOnce(&mut McpHarnessConfig),
) -> App {
    // The name annotated images are stamped with (`<app_name> at <commit>`): this example's
    // — the file is compiled into each demo, so this is that demo's binary name.
    config.app_name = Some(env!("CARGO_BIN_NAME").to_owned());
    config.game_build = Some(bevy_mcp_harness::game_build!());
    customize(&mut config);
    app.add_plugins(BevyMcpHarnessPlugin { config });
    app
}
