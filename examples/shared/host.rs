//! The host composition the demo games (`menu_ui`, `arena_2d`, `fps_3d`) share — the same one
//! `examples/headless.rs` spells out with comments: render-less by default (no GPU, no
//! window; screenshots unavailable), `--render` for real offscreen GPU rendering.
//! `--brp-port` / `--mcp-port` move the listeners (`McpHarnessConfig::from_env`).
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

/// The app with the harness added; `customize` sets the game's hooks (`state_snapshot`, …).
pub fn host_app(customize: impl FnOnce(&mut McpHarnessConfig)) -> App {
    let render = std::env::args().any(|arg| arg == "--render");
    let mut app = App::new();
    if render {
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
        app.add_plugins((
            bevy::input_focus::InputDispatchPlugin,
            bevy::state::app::StatesPlugin,
        ));
        // UiPlugin's image-node systems read it; a render plugin normally registers it.
        app.init_asset::<bevy::image::TextureAtlasLayout>();
    }
    app.add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(
        1.0 / 60.0,
    )));
    let mut config = McpHarnessConfig {
        offscreen: bevy_mcp_harness::OffscreenMode::Owned(DEFAULT_OFFSCREEN_SIZE),
        no_render: !render,
        ..McpHarnessConfig::from_env()
    };
    customize(&mut config);
    app.add_plugins(BevyMcpHarnessPlugin { config });
    app
}
