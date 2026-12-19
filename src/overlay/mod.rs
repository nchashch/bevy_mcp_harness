//! The playtest overlay (feature `overlay`, ADR 0019): F4 opens a panel in the game, built with
//! bevy_markup, through which a person uses the harness's own methods (pause, step, select,
//! capture, notes) and reads what an agent posted for them.
//!
//! The overlay is another caller of the dispatch, like an MCP session: every action is a method
//! call by `human` ([`crate::dispatch::run_as`]), run in the dispatch schedule after `Last` and
//! recorded as a tool call. Frame by frame:
//!
//! - `First`, [`intercept`], before the recorder copies input: F4 is rewritten into a key nothing
//!   reacts to and toggles the overlay. While it is open, a mouse button off the overlay is
//!   rewritten into a button picking skips (in select mode the click selects what is under it),
//!   mouse motion is zeroed (a mouse-look camera stays put) and the wheel off the overlay is
//!   zeroed. A written message can't be removed — every reader has its own cursor — but it can
//!   be rewritten (bevy_playtest_recorder's ADR 0001). winit sends each input again inside a
//!   `WindowEvent`, which bevy_picking reads: rewritten the same way.
//! - `PreUpdate`, [`isolate_input`]: while open, `ButtonInput<KeyCode>`/`<MouseButton>` are
//!   emptied after bevy's input systems — the person types into the note box (text input reads
//!   the messages), the game reads nothing. Opening releases every held key and button with real
//!   messages, so the game doesn't keep walking, and a replay sees the same releases.
//! - `PreUpdate`, [`filter_signals`], after bevy_markup's `HtmlSignalSystems` (by then every
//!   signal from this frame's pointer input — clicks, submits, enter/leave — is written, and no
//!   `Update` reader has run): a signal from the overlay that isn't the
//!   overlay's own (`harness:`) is renamed, so content an agent included can't fire the game's
//!   handlers; a press on the agent's panel is recorded as a note and renamed
//!   `harness:panel:<name>`.
//! - `Update`, [`read_signals`]: the overlay's buttons become actions.
//! - `PostUpdate`: markers on every overlay node (`game/ui` leaves them out), selection outlines,
//!   and the overlay hidden while a capture is in flight. Plain captures wait a frame while the
//!   overlay is installed (`DeferPlainCaptures`), so the frame captured is the one where it hid.
//! - The dispatch schedule, [`run_actions`]: the actions, as method calls.
//!
//! The agent's panel (`game/panel`) is markup the agent sends: written into the embedded asset
//! source (`embedded://bevy_mcp_harness/panel/<seq>.html`) and loaded by bevy_markup's loader,
//! so its includes are resolved — within the embedded source — under the loader's rules (no
//! network, no path out of the root). The markup may not name another asset source
//! ([`check_panel_sources`]).

mod dialogs;
mod markdown;
mod runs;
mod scroll;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::asset::{LoadState, embedded_asset};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::VisibilitySystems;
use bevy::input::ButtonState;
use bevy::input::InputSystems;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey, NativeKeyCode};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::PointerId;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowEvent};
use bevy_markup::BevyMarkupPlugin;
use bevy_markup::prelude::{
    ElementSignal, HtmlSignalSystems, HtmlStylesheet, HtmlTemplate, HtmlUi, HtmlUiSystems,
    SignalTrigger, TemplateContext,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::brp::{
    CaptureInFlight, DeferPlainCaptures, HarnessUi, client_key, default_scene_camera,
    invalid_params, parse_params,
};
use crate::dispatch::{DispatchRun, HarnessDispatch, MethodResult, run_as};
use crate::record::{NoteCaptures, NoteKind, OverlayHasInput, RecordSystems, add_note, frame_now};

/// The key that opens and closes the overlay.
const TOGGLE_KEY: KeyCode = KeyCode::F4;
/// A mouse button no game binds and picking ignores.
const NEUTRAL_BUTTON: MouseButton = MouseButton::Other(u16::MAX);
/// The longest panel markup accepted.
const MAX_PANEL_BYTES: usize = 64 * 1024;
/// The overlay's stylesheet, also given to the agent's panel.
const STYLESHEET: &str = "embedded://bevy_mcp_harness/overlay/overlay.css";

/// A root of the overlay's UI (the panel, the outline layer, the notice).
#[derive(Component)]
struct OverlayRoot;

/// The overlay's controls (re-rendered from [`TemplateContext`]).
#[derive(Component)]
struct Controls;

/// Where the agent's panel goes.
#[derive(Component)]
struct PanelSlot;

/// Every node of the agent's panel: its signals are presses, recorded and renamed.
#[derive(Component, Clone, Copy)]
struct AgentPanelUi;

/// The layer selection outlines are drawn in.
#[derive(Component)]
struct OutlineLayer;

/// "A message from the agent — F4", while the overlay is closed.
#[derive(Component)]
struct Notice;

/// What the person asked for, carried out in [`run_actions`].
#[derive(Debug, Clone)]
enum Action {
    Toggle,
    Close,
    Pause,
    Resume,
    Step,
    Select,
    SelectHovered,
    ClearSelection,
    Capture,
    /// Note…: the note editor, for a note on the game now.
    Write,
    Press {
        name: String,
        payload: Value,
    },
    Runs(runs::RunsAction),
    Dialog(dialogs::DialogAction),
}

#[derive(Resource, Default)]
struct Overlay {
    open: bool,
    select: bool,
    /// Select mode was on when the Runs view opened: closing the view turns it back on.
    /// While the view is open select mode is off — a click while browsing runs selected
    /// what was behind the pointer, and the hover box followed the cursor over the list.
    select_before_runs: bool,
    selected: Vec<Entity>,
    /// The overlay paused the game when it opened: closing resumes it.
    paused_it: bool,
    actions: Vec<Action>,
    capture: CaptureJob,
    /// The plain capture of the last finished capture job, for the next note.
    last_capture: Option<String>,
    /// A note about the selection waiting for its capture: a note about entities is about
    /// them in a capture, so one sent without a Capture takes a plain one first.
    pending_note: Option<String>,
    status: Option<String>,
}

/// The overlay's capture: the plain view and every debug view this build has, one capture at
/// a time, then each polled once so its sidecar is written.
#[derive(Default)]
struct CaptureJob {
    queue: VecDeque<&'static str>,
    taken: Vec<(&'static str, String)>,
    unpolled: Vec<String>,
    /// A view this build has that the game can't show, and why (said after the capture).
    skipped: Option<String>,
}

/// The agent's panel.
#[derive(Resource, Default)]
struct AgentPanel {
    seq: u64,
    handle: Option<Handle<HtmlTemplate>>,
    path: Option<PathBuf>,
    frame: u32,
    /// The `seq` built into the open overlay.
    shown: u64,
    /// The `seq` the person has seen (the notice shows until they open the overlay).
    seen: u64,
}

/// The controls column (the controls, the note box, the agent's panel), top right.
#[derive(Component)]
struct ControlsColumn;

/// The controls column's width, the Runs view's widest and narrowest beside it, and the margin
/// around the panels, in pixels before the overlay's scale.
const CONTROLS_WIDTH: f32 = 400.0;
const RUNS_WIDTH: f32 = 720.0;
const RUNS_MIN_WIDTH: f32 = 480.0;
const MARGIN: f32 = 12.0;
/// Below this width (× scale) the Runs view stacks its list above the run.
const RUNS_SIDE_BY_SIDE: f32 = 580.0;

/// Where the panels go in a viewport of `viewport` logical pixels.
#[derive(Debug, PartialEq)]
pub(super) struct PanelLayout {
    /// The controls column's width and tallest: never larger than the window less its
    /// margins (it scrolls past that).
    pub(super) controls_width: f32,
    pub(super) controls_max_height: f32,
    /// The Runs view's right inset and its widest.
    pub(super) runs_right: f32,
    pub(super) runs_max_width: f32,
}

/// The panels' layout. The Runs view sits left of the controls when at least
/// [`RUNS_MIN_WIDTH`] fits there, up to [`RUNS_WIDTH`]; otherwise it takes the whole width,
/// over the controls. A fixed-width Runs view half-covered the controls in any window under
/// ~1150 px (at scale 1), and at a large scale the controls ran off a small window's left
/// edge.
pub(super) fn panel_layout(viewport: Vec2, scale: f32) -> PanelLayout {
    let margin = MARGIN * scale;
    let controls_width = (CONTROLS_WIDTH * scale)
        .min(viewport.x - 2.0 * margin)
        .max(0.0);
    let controls_max_height = (viewport.y - 2.0 * margin).max(0.0);
    let beside = viewport.x - 3.0 * margin - controls_width;
    if beside >= RUNS_MIN_WIDTH * scale {
        PanelLayout {
            controls_width,
            controls_max_height,
            runs_right: 2.0 * margin + controls_width,
            runs_max_width: beside.min(RUNS_WIDTH * scale),
        }
    } else {
        PanelLayout {
            controls_width,
            controls_max_height,
            runs_right: margin,
            runs_max_width: (viewport.x - 2.0 * margin).max(0.0),
        }
    }
}

/// [`overlay_viewport`] as a system parameter, for the dialogs and the capture modal.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct OverlayViewport<'w, 's> {
    cameras: Query<'w, 's, (&'static Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
}

impl OverlayViewport<'_, '_> {
    /// The overlay's viewport in logical pixels.
    pub(super) fn size(&self) -> Option<Vec2> {
        overlay_viewport(&self.cameras, &self.windows)
    }
}

/// The overlay's viewport in logical pixels: the default UI camera's, else the primary
/// window's.
fn overlay_viewport(
    cameras: &Query<(&Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    windows: &Query<&Window, With<PrimaryWindow>>,
) -> Option<Vec2> {
    let camera = cameras
        .iter()
        .filter(|(camera, _)| camera.is_active)
        .max_by_key(|(camera, is_default)| (*is_default, camera.order))
        .and_then(|(camera, _)| camera.logical_viewport_size());
    camera.or_else(|| {
        windows
            .single()
            .ok()
            .map(|window| Vec2::new(window.width(), window.height()))
    })
}

/// Places the controls column and the Runs view for the viewport, every frame (a window can
/// be resized at any time); only real changes are written.
fn place_panels(
    scale: Res<OverlayScale>,
    cameras: Query<(&Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut controls: Query<&mut Node, (With<ControlsColumn>, Without<runs::RunsRoot>)>,
    mut runs: Query<&mut Node, (With<runs::RunsRoot>, Without<ControlsColumn>)>,
    mut view: ResMut<runs::RunsView>,
) {
    let Some(viewport) = overlay_viewport(&cameras, &windows) else {
        return;
    };
    let layout = panel_layout(viewport, scale.0);
    for mut node in &mut controls {
        let (width, max_height) = (
            Val::Px(layout.controls_width),
            Val::Px(layout.controls_max_height),
        );
        if node.width != width || node.max_height != max_height {
            node.width = width;
            node.max_height = max_height;
        }
    }
    for mut node in &mut runs {
        let (right, max_width) = (Val::Px(layout.runs_right), Val::Px(layout.runs_max_width));
        if node.right != right || node.max_width != max_width {
            node.right = right;
            node.max_width = max_width;
        }
    }
    let narrow = layout.runs_max_width < RUNS_SIDE_BY_SIDE * scale.0;
    if view.narrow != narrow {
        view.narrow = narrow;
    }
}

/// The overlay's size factor ([`McpHarnessConfig::overlay_scale`](crate::McpHarnessConfig)),
/// clamped: its stylesheet's lengths and the sizes set here are multiplied by it.
#[derive(Resource, Clone, Copy)]
struct OverlayScale(f32);

impl OverlayScale {
    fn new(scale: f32) -> Self {
        Self(if scale.is_finite() {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        })
    }

    fn px(self, px: f32) -> Val {
        Val::Px(px * self.0)
    }
}

/// `css` with every `<number>px` multiplied by `scale` — the overlay's stylesheet at the
/// configured size. Only for the harness's own stylesheet: it writes every length in `px`,
/// and no other token ends a number with `px`.
fn scale_css(css: &str, scale: f32) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let starts_number = (bytes[i].is_ascii_digit() || bytes[i] == b'.')
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.'));
        if !starts_number {
            i += 1;
            continue;
        }
        let end = i + bytes[i..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit() || **byte == b'.')
            .count();
        if css[end..].starts_with("px")
            && let Ok(value) = css[i..end].parse::<f32>()
        {
            out.push_str(&css[copied..i]);
            // Two decimals: a sub-pixel length rounds in layout anyway.
            out.push_str(&format!("{}", (value * scale * 100.0).round() / 100.0));
            copied = end;
        }
        i = end;
    }
    out.push_str(&css[copied..]);
    out
}

pub(crate) fn install(app: &mut App, scale: f32) {
    if !app.world().contains_resource::<AssetServer>() {
        warn!("playtest overlay: no AssetPlugin, so no overlay (bevy_markup loads its templates)");
        return;
    }
    if !app.is_plugin_added::<BevyMarkupPlugin>() {
        app.add_plugins(BevyMarkupPlugin);
    }
    register_font(app);
    embedded_asset!(app, "overlay.html");
    embedded_asset!(app, "editor.html");
    embedded_asset!(app, "rename.html");
    embedded_asset!(app, "scrollbar.html");
    embedded_asset!(app, "panel_header.html");
    embedded_asset!(app, "runs.html");
    embedded_asset!(app, "capture.html");
    embedded_asset!(app, "capture_note.html");
    embedded_asset!(app, "overlay.css");
    let scale = OverlayScale::new(scale);
    if scale.0 != 1.0 {
        // The same embedded path, the lengths scaled: replaces what `embedded_asset!` put there.
        let path = "bevy_mcp_harness/overlay/overlay.css";
        app.world()
            .resource::<EmbeddedAssetRegistry>()
            .insert_asset(
                path.into(),
                Path::new(path),
                scale_css(include_str!("overlay.css"), scale.0).into_bytes(),
            );
    }
    app.insert_resource(scale);
    crate::dispatch::register(app, "game/panel", panel_method);
    app.init_resource::<Overlay>()
        .init_resource::<AgentPanel>()
        .insert_resource(DeferPlainCaptures)
        .add_systems(First, intercept.before(RecordSystems::Input))
        .add_systems(
            PreUpdate,
            (
                isolate_input.after(InputSystems),
                filter_signals.after(HtmlSignalSystems),
            ),
        )
        .add_systems(Update, read_signals)
        .add_systems(
            PostUpdate,
            (
                (update_controls, show_panel, show_notice).before(HtmlUiSystems::Render),
                mark_overlay_nodes.after(HtmlUiSystems::Build),
                place_panels.before(bevy::ui::UiSystems::Layout),
                hide_for_capture.before(VisibilitySystems::VisibilityPropagate),
            ),
        )
        .add_systems(
            PostUpdate,
            draw_outlines
                .after(bevy::transform::TransformSystems::Propagate)
                .before(bevy::ui::UiSystems::Prepare),
        )
        .add_systems(HarnessDispatch, run_actions.before(DispatchRun));
    scroll::install(app);
    runs::install(app);
    dialogs::install(app);
}

/// The overlay's font family: the bundled Iosevka Slab Mono Fixed that annotations use
/// (`assets/fonts/`), regular and bold — a game's own fonts and `DefaultStylesheet` are the
/// game's, and the overlay reads the same in every game. Registered under its own name in
/// bevy_markup's `FontFamilies`, so it changes nothing for the game's templates.
const FONT_FAMILY: &str = "bevy-mcp-harness-mono";

/// The overlay font's regular face, for the plain-text notice.
#[derive(Resource)]
struct OverlayFont(Handle<bevy::text::Font>);

fn register_font(app: &mut App) {
    let decoded = [crate::annotate::IOSEVKA, crate::annotate::IOSEVKA_BOLD]
        .map(|woff2| crate::woff2::decode(woff2).map(bevy::text::Font::from_bytes));
    let [Ok(regular), Ok(bold)] = decoded else {
        warn!(
            "playtest overlay: the bundled font didn't decode; the overlay uses the default font"
        );
        return;
    };
    let world = app.world_mut();
    let Some(mut fonts) = world.get_resource_mut::<Assets<bevy::text::Font>>() else {
        return;
    };
    let (regular, bold) = (fonts.add(regular), fonts.add(bold));
    world.insert_resource(OverlayFont(regular.clone()));
    if let Some(mut families) = world.get_resource_mut::<bevy_markup::prelude::FontFamilies>() {
        families.insert(
            FONT_FAMILY,
            bevy_markup::prelude::FontFaces::new(regular).with_bold(bold),
        );
    }
}

/// Whether the mouse pointer is over the overlay (last frame's hover map).
fn over_overlay(hover: Option<&HoverMap>, ui: &Query<(), With<HarnessUi>>) -> bool {
    hover
        .and_then(|hover| hover.get(&PointerId::Mouse))
        .is_some_and(|hits| hits.keys().any(|entity| ui.contains(*entity)))
}

/// See the module docs: F4, and the person's input while the overlay is open.
#[allow(clippy::too_many_arguments)]
fn intercept(
    mut overlay: ResMut<Overlay>,
    hover: Option<Res<HoverMap>>,
    ui: Query<(), With<HarnessUi>>,
    mut keyboard: MessageMutator<KeyboardInput>,
    mut buttons: MessageMutator<MouseButtonInput>,
    mut motion: MessageMutator<MouseMotion>,
    mut wheel: MessageMutator<MouseWheel>,
    mut window_events: MessageMutator<WindowEvent>,
) {
    let open = overlay.open;
    let over = over_overlay(hover.as_deref(), &ui);
    for key in keyboard.read() {
        if key.key_code == TOGGLE_KEY {
            if key.state == ButtonState::Pressed && !key.repeat {
                overlay.actions.push(Action::Toggle);
            }
            neutralize_key(key);
        }
    }
    for button in buttons.read() {
        if !open || over {
            continue;
        }
        if overlay.select
            && button.button == MouseButton::Left
            && button.state == ButtonState::Pressed
        {
            overlay.actions.push(Action::SelectHovered);
        }
        button.button = NEUTRAL_BUTTON;
    }
    for motion in motion.read() {
        if open {
            motion.delta = Vec2::ZERO;
        }
    }
    for wheel in wheel.read() {
        if open && !over {
            wheel.x = 0.0;
            wheel.y = 0.0;
        }
    }
    for event in window_events.read() {
        match event {
            WindowEvent::KeyboardInput(key) if key.key_code == TOGGLE_KEY => neutralize_key(key),
            WindowEvent::MouseButtonInput(button) if open && !over => {
                button.button = NEUTRAL_BUTTON;
            }
            WindowEvent::MouseMotion(motion) if open => motion.delta = Vec2::ZERO,
            WindowEvent::MouseWheel(wheel) if open && !over => {
                wheel.x = 0.0;
                wheel.y = 0.0;
            }
            _ => {}
        }
    }
}

fn neutralize_key(key: &mut KeyboardInput) {
    key.key_code = KeyCode::Unidentified(NativeKeyCode::Unidentified);
    key.logical_key = Key::Unidentified(NativeKey::Unidentified);
    key.text = None;
}

/// While open, the game's button state is empty: what the person types and clicks is the
/// overlay's.
fn isolate_input(
    overlay: Res<Overlay>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut buttons: ResMut<ButtonInput<MouseButton>>,
) {
    if overlay.open {
        keys.reset_all();
        buttons.reset_all();
    }
}

/// Renames signals from the overlay that aren't its own, and turns the agent panel's into
/// presses. In `PreUpdate`, after `HtmlSignalSystems` (every pointer signal of the frame —
/// click, press, release, submit, enter, leave — is written by then) and before the game's
/// `Update` readers. An activation (`HtmlFocus::activate`) is emitted when the game triggers
/// it, so one the game itself triggers on a focused overlay element can reach its readers first.
fn filter_signals(
    mut signals: MessageMutator<ElementSignal>,
    panel: Query<(), With<AgentPanelUi>>,
    ui: Query<(), With<HarnessUi>>,
    mut overlay: ResMut<Overlay>,
) {
    for signal in signals.read() {
        if panel.contains(signal.target) {
            if signal.name.starts_with("harness:") {
                // The agent's markup used the overlay's own names: not its to use.
                signal.name = format!("harness:panel:{}", signal.name).into();
                continue;
            }
            // A click (or a form's submit) is the person's answer; hover, press and release
            // are only renamed — a `data-on-enter` would otherwise send a note per hover.
            if matches!(signal.trigger, SignalTrigger::Click | SignalTrigger::Submit) {
                overlay.actions.push(Action::Press {
                    name: signal.name.to_string(),
                    payload: signal.payload.clone(),
                });
            }
            signal.name = format!("harness:panel:{}", signal.name).into();
        } else if ui.contains(signal.target) && !signal.name.starts_with("harness:") {
            // A click on an entity link in a rendered note (bevy_markup's `open`).
            if signal.name.as_ref() == "open"
                && let Some(entity) = signal
                    .payload
                    .get("href")
                    .and_then(Value::as_str)
                    .and_then(markdown::entity_id)
            {
                overlay
                    .actions
                    .push(Action::Runs(runs::RunsAction::ShowEntity(entity)));
            }
            signal.name = format!("harness:blocked:{}", signal.name).into();
        }
    }
}

/// The overlay's buttons. Only signals from the overlay's own nodes count: the game's UI
/// can't name a `harness:` action.
fn read_signals(
    mut signals: MessageReader<ElementSignal>,
    ui: Query<(), (With<HarnessUi>, Without<AgentPanelUi>)>,
    mut overlay: ResMut<Overlay>,
) {
    for signal in signals.read() {
        if !ui.contains(signal.target) {
            continue;
        }
        let action = match signal.name.as_ref() {
            "harness:close" => Action::Close,
            "harness:pause" => Action::Pause,
            "harness:resume" => Action::Resume,
            "harness:step" => Action::Step,
            "harness:select" => Action::Select,
            "harness:clear-selection" => Action::ClearSelection,
            "harness:capture" => Action::Capture,
            "harness:write" => Action::Write,
            name => match runs::RunsAction::from_signal(name, &signal.payload) {
                Some(action) => Action::Runs(action),
                None => match dialogs::DialogAction::from_signal(name, &signal.payload) {
                    Some(action) => Action::Dialog(action),
                    None => continue,
                },
            },
        };
        overlay.actions.push(action);
    }
}

/// A method call by the overlay; a failure becomes the status line.
fn call(world: &mut World, method: &str, params: Value) -> Option<Value> {
    match run_as(world, method, Some(params), Some("human")) {
        Ok(value) => Some(value),
        Err(err) => {
            world.resource_mut::<Overlay>().status = Some(format!("{method}: {}", err.message));
            None
        }
    }
}

fn run_actions(world: &mut World) {
    let actions = std::mem::take(&mut world.resource_mut::<Overlay>().actions);
    for action in actions {
        match action {
            Action::Toggle if world.resource::<Overlay>().open => close(world),
            Action::Toggle => open(world),
            Action::Close => close(world),
            Action::Runs(action) => runs::act(world, action),
            Action::Pause => {
                call(world, "game/time", json!({"action": "pause"}));
                // The person paused it: closing leaves it paused.
                world.resource_mut::<Overlay>().paused_it = false;
            }
            Action::Resume => {
                call(world, "game/time", json!({"action": "resume"}));
                world.resource_mut::<Overlay>().paused_it = false;
            }
            Action::Step => {
                call(world, "game/time", json!({"action": "step", "frames": 1}));
            }
            Action::Select if world.resource::<runs::RunsView>().open => {
                // Select while browsing runs: back to the game, selecting.
                runs::act(world, runs::RunsAction::Close);
                world.resource_mut::<Overlay>().select = true;
            }
            Action::Select => {
                let mut overlay = world.resource_mut::<Overlay>();
                overlay.select = !overlay.select;
            }
            Action::SelectHovered => select_hovered(world),
            Action::ClearSelection => world.resource_mut::<Overlay>().selected.clear(),
            Action::Capture => start_capture(world),
            Action::Write => {
                let about = live_about(world);
                dialogs::open_editor(world, dialogs::Subject::Live, about);
            }
            Action::Dialog(action) => dialogs::act(world, action),
            Action::Press { name, payload } => {
                let data = (!payload.is_null()).then_some(payload);
                add_note(
                    world,
                    "human",
                    NoteKind::Press,
                    name,
                    &[],
                    NoteCaptures::default(),
                    data,
                );
            }
        }
    }
    advance_capture(world);
}

fn open(world: &mut World) {
    if world.resource::<Overlay>().open {
        return;
    }
    // Release what the person holds, so the game doesn't keep walking while the overlay is
    // open — real messages, read in the next frame's `PreUpdate` and recorded.
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .unwrap_or(Entity::PLACEHOLDER);
    let keys: Vec<KeyCode> = world
        .get_resource::<ButtonInput<KeyCode>>()
        .map(|keys| keys.get_pressed().copied().collect())
        .unwrap_or_default();
    for key_code in keys {
        world.write_message(KeyboardInput {
            key_code,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: ButtonState::Released,
            text: None,
            repeat: false,
            window,
        });
    }
    let buttons: Vec<MouseButton> = world
        .get_resource::<ButtonInput<MouseButton>>()
        .map(|buttons| buttons.get_pressed().copied().collect())
        .unwrap_or_default();
    for button in buttons {
        world.write_message(MouseButtonInput {
            button,
            state: ButtonState::Released,
            window,
        });
    }
    let paused = world
        .get_resource::<Time<Virtual>>()
        .is_some_and(Time::is_paused);
    let paused_it = !paused && call(world, "game/time", json!({"action": "pause"})).is_some();
    {
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.open = true;
        overlay.paused_it = paused_it;
        overlay.status = None;
    }
    world.resource_mut::<OverlayHasInput>().0 = true;
    crate::record::push_entry(world, crate::record::Entry::Overlay { open: true });
    spawn_overlay(world);
    info!("playtest overlay open (F4 closes it)");
}

fn close(world: &mut World) {
    if !world.resource::<Overlay>().open {
        return;
    }
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, (With<OverlayRoot>, Without<Notice>)>()
        .iter(world)
        .collect();
    for root in roots {
        world.entity_mut(root).despawn();
    }
    runs::on_overlay_closed(world);
    dialogs::on_overlay_closed(world);
    let paused_it = {
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.open = false;
        overlay.select = false;
        overlay.select_before_runs = false;
        std::mem::take(&mut overlay.paused_it)
    };
    world.resource_mut::<AgentPanel>().shown = 0;
    if paused_it
        && world
            .get_resource::<Time<Virtual>>()
            .is_some_and(Time::is_paused)
    {
        call(world, "game/time", json!({"action": "resume"}));
    }
    world.resource_mut::<OverlayHasInput>().0 = false;
    crate::record::push_entry(world, crate::record::Entry::Overlay { open: false });
    info!("playtest overlay closed");
}

fn spawn_overlay(world: &mut World) {
    let assets = world.resource::<AssetServer>().clone();
    let stylesheet = HtmlStylesheet(assets.load(STYLESHEET));
    let scale = *world.resource::<OverlayScale>();
    let ui_root = |extra: Node| (OverlayRoot, HarnessUi, GlobalZIndex(i32::MAX - 8), extra);
    world.spawn((
        ui_root(Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        }),
        OutlineLayer,
        Pickable::IGNORE,
    ));
    world
        .spawn((
            ui_root(Node {
                position_type: PositionType::Absolute,
                top: scale.px(12.0),
                right: scale.px(12.0),
                width: scale.px(CONTROLS_WIDTH),
                flex_direction: FlexDirection::Column,
                row_gap: scale.px(8.0),
                // Taller than the window (a small one, a large scale, a long agent panel):
                // capped by `place_panels`, and the wheel scrolls it.
                overflow: Overflow::scroll_y(),
                ..default()
            }),
            ControlsColumn,
            bevy::ui_widgets::ScrollArea,
        ))
        .with_children(|root| {
            root.spawn((
                Controls,
                HarnessUi,
                HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/overlay.html")),
                stylesheet.clone(),
                TemplateContext::new(),
                // Full size in a capped column: it scrolls instead of squashing them.
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_shrink: 0.0,
                    ..default()
                },
            ));
            root.spawn((
                PanelSlot,
                HarnessUi,
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: scale.px(4.0),
                    flex_shrink: 0.0,
                    ..default()
                },
            ));
        });
}

/// The controls' template values, written when they change (an equal render is a no-op in
/// bevy_markup, but the context write itself is change detection).
fn update_controls(
    overlay: Res<Overlay>,
    time: Option<Res<Time<Virtual>>>,
    frame: Option<Res<bevy::diagnostic::FrameCount>>,
    phase: Option<Res<crate::record::Phase>>,
    names: Query<&Name>,
    mut controls: Query<&mut TemplateContext, With<Controls>>,
) {
    let Ok(mut context) = controls.single_mut() else {
        return;
    };
    let selected: Vec<String> = overlay
        .selected
        .iter()
        .map(|&entity| {
            names
                .get(entity)
                .map_or_else(|_| format!("{entity}"), |name| name.to_string())
        })
        .collect();
    let capture = if !overlay.capture.queue.is_empty() || !overlay.capture.unpolled.is_empty() {
        Some("capturing…".to_owned())
    } else if !overlay.capture.taken.is_empty() {
        let views: Vec<&str> = overlay
            .capture
            .taken
            .iter()
            .map(|(view, _)| *view)
            .collect();
        overlay.last_capture.as_ref().map(|path| {
            let name = Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
            let skipped = overlay
                .capture
                .skipped
                .as_ref()
                .map_or_else(String::new, |why| format!(" ({why})"));
            format!(
                "captured {} → {name}{MISSING_VIEWS}{skipped}",
                views.join(", ")
            )
        })
    } else {
        None
    };
    let next = TemplateContext::from_serialize(&json!({
        "frame": frame.map_or(0, |frame| frame.0),
        "paused": time.is_some_and(|time| time.is_paused()),
        "recording": phase.is_some_and(|phase| *phase == crate::record::Phase::Recording),
        "select": overlay.select,
        "selected": selected,
        "capture": capture,
        "status": overlay.status,
    }));
    if context.0 != next.0 {
        *context = next;
    }
}

/// Builds the agent's panel into the open overlay when a new one was posted.
fn show_panel(
    mut commands: Commands,
    mut panel: ResMut<AgentPanel>,
    overlay: Res<Overlay>,
    assets: Res<AssetServer>,
    slot: Query<(Entity, Option<&Children>), With<PanelSlot>>,
) {
    let Ok((slot, children)) = slot.single() else {
        return;
    };
    if !overlay.open || panel.seq == 0 || panel.shown == panel.seq {
        // Refresh the header's error line once the load settles.
        return;
    }
    let Some(handle) = panel.handle.clone() else {
        return;
    };
    let state = assets.load_state(&handle);
    if matches!(state, LoadState::Loading | LoadState::NotLoaded) {
        return;
    }
    for &child in children.into_iter().flatten() {
        commands.entity(child).despawn();
    }
    let error = match state {
        LoadState::Failed(err) => Some(err.to_string()),
        _ => None,
    };
    let stylesheet = HtmlStylesheet(assets.load(STYLESHEET));
    commands.entity(slot).with_children(|slot| {
        slot.spawn((
            HarnessUi,
            HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/panel_header.html")),
            stylesheet.clone(),
            TemplateContext::from_serialize(&json!({
                "posted": format!("frame {}", panel.frame),
                "error": error,
            })),
            Node {
                flex_direction: FlexDirection::Column,
                ..default()
            },
        ));
        if error.is_none() {
            slot.spawn((
                HarnessUi,
                AgentPanelUi,
                HtmlUi::new(handle),
                stylesheet,
                Node {
                    flex_direction: FlexDirection::Column,
                    ..default()
                },
            ));
        }
    });
    panel.shown = panel.seq;
    panel.seen = panel.seq;
}

/// While the overlay is closed, a line tells the person the agent posted something.
fn show_notice(
    mut commands: Commands,
    panel: Res<AgentPanel>,
    overlay: Res<Overlay>,
    notice: Query<Entity, With<Notice>>,
    font: Option<Res<OverlayFont>>,
    scale: Res<OverlayScale>,
) {
    let scale = *scale;
    let wanted = !overlay.open && panel.seq > panel.seen;
    match (wanted, notice.single()) {
        (true, Err(_)) => {
            commands.spawn((
                OverlayRoot,
                Notice,
                HarnessUi,
                GlobalZIndex(i32::MAX - 8),
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    top: scale.px(12.0),
                    right: scale.px(12.0),
                    padding: UiRect::axes(scale.px(10.0), scale.px(6.0)),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.06, 0.08, 0.1)),
                Text::new("F4: a message from the agent"),
                TextFont {
                    font: font
                        .as_ref()
                        .map(|font| font.0.clone().into())
                        .unwrap_or_default(),
                    font_size: bevy::text::FontSize::Px(14.0 * scale.0),
                    ..default()
                },
                TextColor(Color::srgb(0.5, 0.86, 1.0)),
            ));
        }
        (false, Ok(entity)) => commands.entity(entity).despawn(),
        _ => {}
    }
}

/// Every node under an overlay root is the harness's (`game/ui` skips them); every node under
/// the panel slot's panel is the agent's (its signals are presses).
fn mark_overlay_nodes(
    mut commands: Commands,
    roots: Query<Entity, With<OverlayRoot>>,
    panels: Query<Entity, With<AgentPanelUi>>,
    children: Query<&Children>,
    marked: Query<(Has<HarnessUi>, Has<AgentPanelUi>)>,
) {
    for root in &roots {
        for entity in children.iter_descendants(root) {
            if marked.get(entity).is_ok_and(|(ui, _)| !ui) {
                commands.entity(entity).try_insert(HarnessUi);
            }
        }
    }
    for panel in &panels {
        for entity in children.iter_descendants(panel) {
            if marked.get(entity).is_ok_and(|(_, agent)| !agent) {
                commands.entity(entity).try_insert(AgentPanelUi);
            }
        }
    }
}

/// The overlay is not part of the game: hidden in every capture.
fn hide_for_capture(
    in_flight: Option<Res<CaptureInFlight>>,
    mut roots: Query<&mut Visibility, With<OverlayRoot>>,
) {
    let wanted = if in_flight.is_some() {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    };
    for mut visibility in &mut roots {
        visibility.set_if_neq(wanted);
    }
}

/// The nearest non-UI entity under the mouse pointer, or its nearest named ancestor.
///
/// First what the game's picking hovers, without UI nodes and windows: bevy_picking's window
/// backend reports the window under every pointer, so in a game without a mesh or sprite
/// backend (`physics_3d`) the window was the only hit, and select mode selected the window.
/// When picking hovers nothing else, the overlay casts its own ray at meshes from the scene
/// camera through the pointer ([`ray_cast_meshes`]), so selecting works in such a game too.
fn hovered_entity(world: &mut World) -> Option<Entity> {
    let hits: Vec<(Entity, f32)> = world
        .get_resource::<HoverMap>()
        .and_then(|map| map.get(&PointerId::Mouse))
        .map(|hits| {
            hits.iter()
                .map(|(entity, hit)| (*entity, hit.depth))
                .collect()
        })
        .unwrap_or_default();
    let mut lineage = world.query::<(Has<Name>, Option<&ChildOf>, Has<Node>, Has<Window>)>();
    let picked = hits
        .into_iter()
        .filter(|(entity, _)| {
            lineage
                .get(world, *entity)
                .is_ok_and(|(_, _, is_ui, is_window)| !is_ui && !is_window)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(entity, _)| entity);
    let nearest = match picked {
        Some(entity) => entity,
        None => ray_cast_meshes(world)?,
    };
    let mut entity = nearest;
    loop {
        match lineage.get(world, entity) {
            Ok((true, ..)) => return Some(entity),
            Ok((false, Some(child_of), ..)) => entity = child_of.parent(),
            _ => return Some(nearest),
        }
    }
}

/// Select mode's own mesh ray cast, kept between frames (the outline of what is under the
/// pointer is looked up every frame).
#[derive(Resource)]
struct MeshCaster(
    bevy::ecs::system::SystemState<
        bevy::picking::mesh_picking::ray_cast::MeshRayCast<'static, 'static>,
    >,
);

/// The nearest visible mesh under the mouse pointer, through the default scene camera.
fn ray_cast_meshes(world: &mut World) -> Option<Entity> {
    use bevy::picking::mesh_picking::ray_cast::MeshRayCastSettings;
    use bevy::picking::pointer::PointerLocation;
    let position = world
        .query::<(&PointerId, &PointerLocation)>()
        .iter(world)
        .find(|(id, _)| **id == PointerId::Mouse)
        .and_then(|(_, location)| location.location())
        .map(|location| location.position)?;
    let camera = default_scene_camera(world)?;
    let (camera, transform) = (
        world.get::<Camera>(camera)?,
        world.get::<GlobalTransform>(camera)?,
    );
    let ray = camera.viewport_to_world(transform, position).ok()?;
    if !world.contains_resource::<Assets<Mesh>>() {
        return None;
    }
    if !world.contains_resource::<MeshCaster>() {
        let state = bevy::ecs::system::SystemState::new(world);
        world.insert_resource(MeshCaster(state));
    }
    world.resource_scope(|world, mut caster: Mut<MeshCaster>| {
        let mut cast = caster.0.get_mut(world).ok()?;
        let settings = MeshRayCastSettings::default();
        cast.cast_ray(ray, &settings)
            .first()
            .map(|(entity, _)| *entity)
    })
}

fn select_hovered(world: &mut World) {
    let Some(target) = hovered_entity(world) else {
        world.resource_mut::<Overlay>().status =
            Some("nothing under the pointer to select (no picking hit)".to_owned());
        return;
    };
    let mut overlay = world.resource_mut::<Overlay>();
    match overlay.selected.iter().position(|&entity| entity == target) {
        Some(index) => {
            overlay.selected.remove(index);
        }
        None => overlay.selected.push(target),
    }
}

/// Boxes around the selection (cyan) and, in select mode, what is under the pointer (yellow),
/// projected through the default scene camera into the UI's logical pixels.
fn draw_outlines(world: &mut World) {
    let Some(layer) = world
        .query_filtered::<Entity, With<OutlineLayer>>()
        .iter(world)
        .next()
    else {
        return;
    };
    let mut boxes: Vec<(Rect, Color)> = Vec::new();
    let overlay_select = world.resource::<Overlay>().select;
    let selected = world.resource::<Overlay>().selected.clone();
    let hovered = overlay_select.then(|| hovered_entity(world)).flatten();
    if let Some(camera) = default_scene_camera(world) {
        let mut targets: Vec<(Entity, Color)> = selected
            .iter()
            .map(|&entity| (entity, Color::srgb(0.2, 0.9, 1.0)))
            .collect();
        if let Some(entity) = hovered.filter(|entity| !selected.contains(entity)) {
            targets.push((entity, Color::srgb(1.0, 0.85, 0.1)));
        }
        for (entity, color) in targets {
            if let Some(rect) = screen_rect(world, camera, entity) {
                boxes.push((rect, color));
            }
        }
    }
    let old: Vec<Entity> = world
        .get::<Children>(layer)
        .map(|children| children.to_vec())
        .unwrap_or_default();
    for child in old {
        world.entity_mut(child).despawn();
    }
    let scale = world.resource::<OverlayScale>().0;
    for (rect, color) in boxes {
        let (gap, line) = (3.0 * scale, 2.0 * scale);
        let child = world
            .spawn((
                HarnessUi,
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(rect.min.x - gap),
                    top: Val::Px(rect.min.y - gap),
                    width: Val::Px(rect.width() + 2.0 * gap),
                    height: Val::Px(rect.height() + 2.0 * gap),
                    border: UiRect::all(Val::Px(line)),
                    ..default()
                },
                BorderColor::all(color),
            ))
            .id();
        world.entity_mut(layer).add_child(child);
    }
}

/// An entity's box on screen, in the camera's logical viewport pixels: its `Aabb` projected
/// (all eight corners), or a 24 px square around its origin without one.
fn screen_rect(world: &World, camera_entity: Entity, entity: Entity) -> Option<Rect> {
    let camera = world.get::<Camera>(camera_entity)?;
    let camera_transform = world.get::<GlobalTransform>(camera_entity)?;
    let transform = world.get::<GlobalTransform>(entity)?;
    let Some(aabb) = world.get::<Aabb>(entity) else {
        let center = camera
            .world_to_viewport(camera_transform, transform.translation())
            .ok()?;
        return Some(Rect::from_center_size(center, Vec2::splat(24.0)));
    };
    let (center, half) = (Vec3::from(aabb.center), Vec3::from(aabb.half_extents));
    let mut rect: Option<Rect> = None;
    for corner in 0..8 {
        let sign = Vec3::new(
            if corner & 1 == 0 { -1.0 } else { 1.0 },
            if corner & 2 == 0 { -1.0 } else { 1.0 },
            if corner & 4 == 0 { -1.0 } else { 1.0 },
        );
        let point = transform.transform_point(center + half * sign);
        let Ok(projected) = camera.world_to_viewport(camera_transform, point) else {
            continue;
        };
        rect = Some(match rect {
            Some(rect) => rect.union_point(projected),
            None => Rect::from_center_size(projected, Vec2::ZERO),
        });
    }
    rect
}

/// The views a capture takes: the plain frame, then every debug view this build has.
/// Said after a capture in a build without `render_debug`, so the person knows why there was
/// only one view.
const MISSING_VIEWS: &str = if cfg!(feature = "render_debug") {
    ""
} else {
    " (ids, depth, normals and wireframe need the render_debug or playtest feature)"
};

/// The views Capture takes. `ids` comes right after `plain`, so the two show the same paused
/// frame and the capture modal finds it (it looks among the captures after a plain one).
/// Motion vectors are left out: the overlay pauses the game, and a paused frame's are all
/// zero. The deferred buffers need a deferred camera, which most games don't use.
///
/// A build with the physics view whose game doesn't run avian3d with its `PhysicsDebugPlugin`
/// (every demo but `physics_3d`) takes no physics capture, and the second value says so —
/// otherwise the view went missing without a word.
fn capture_views(world: &mut World) -> (VecDeque<&'static str>, Option<String>) {
    #[cfg_attr(not(any(feature = "render_debug", physics_view)), allow(unused_mut))]
    let mut views = VecDeque::from(["plain"]);
    #[cfg_attr(not(any(feature = "render_debug", physics_view)), allow(unused_mut))]
    let mut skipped: Option<String> = None;
    #[cfg(feature = "render_debug")]
    {
        match crate::brp::ids_view::check_available(world, None) {
            Ok(_) => views.push_back("ids"),
            Err(error) => {
                info!("playtest overlay: no ids capture: {}", error.message);
                skipped = Some(
                    "no ids view (picking in this capture goes by boxes): the game has no 3D \
                     camera or no PbrPlugin"
                        .to_owned(),
                );
            }
        }
        views.extend(["depth", "normals", "wireframe"]);
    }
    #[cfg(physics_view)]
    match crate::brp::physics_debug::check_available(world) {
        Ok(()) => views.push_back("physics"),
        Err(error) => {
            info!("playtest overlay: no physics capture: {}", error.message);
            let physics =
                "no physics view: the game doesn't run avian3d with its PhysicsDebugPlugin";
            skipped = Some(match skipped {
                Some(ids) => format!("{ids}; {physics}"),
                None => physics.to_owned(),
            });
        }
    }
    let _ = world;
    (views, skipped)
}

/// Just the plain view: the capture a note about the selection is attached to.
fn start_plain_capture(world: &mut World) {
    world.resource_mut::<Overlay>().capture = CaptureJob {
        queue: VecDeque::from(["plain"]),
        ..default()
    };
}

fn start_capture(world: &mut World) {
    if world.contains_resource::<crate::NoRenderMode>() {
        world.resource_mut::<Overlay>().status =
            Some("this run doesn't render: no captures".to_owned());
        return;
    }
    let (views, skipped) = capture_views(world);
    let mut overlay = world.resource_mut::<Overlay>();
    if !overlay.capture.queue.is_empty() || !overlay.capture.unpolled.is_empty() {
        return;
    }
    overlay.capture = CaptureJob {
        queue: views,
        skipped,
        ..default()
    };
    overlay.last_capture = None;
}

/// One capture at a time; then each polled until its PNG is written (the poll writes the
/// sidecar with the capture's own frame record).
fn advance_capture(world: &mut World) {
    if world.contains_resource::<CaptureInFlight>() {
        return;
    }
    if let Some(view) = world.resource_mut::<Overlay>().capture.queue.pop_front() {
        // One label per view: the files of one Capture name what they show.
        let mut params = json!({"label": format!("human-{view}")});
        if view != "plain" {
            params["debug_view"] = json!(view);
        }
        let Some(result) = call(world, "game/screenshot", params) else {
            let pending = {
                let mut overlay = world.resource_mut::<Overlay>();
                overlay.capture.queue.clear();
                overlay.pending_note.take()
            };
            // No capture to attach it to: the note is about the run, with the selection.
            if let Some(text) = pending {
                let _ = send_note_now(world, text);
            }
            return;
        };
        if let Some(path) = result.get("path").and_then(Value::as_str) {
            let mut overlay = world.resource_mut::<Overlay>();
            overlay.capture.taken.push((view, path.to_owned()));
            overlay.capture.unpolled.push(path.to_owned());
        }
        return;
    }
    let unpolled = world.resource::<Overlay>().capture.unpolled.clone();
    if unpolled.is_empty() {
        return;
    }
    let mut still = Vec::new();
    for path in unpolled {
        // A capture's PNG is written off the main thread: not there yet is `ready: false`.
        let ready = run_as(
            world,
            "game/screenshot/get",
            Some(json!({"path": path, "refresh": true, "client": "human"})),
            Some("human"),
        )
        .ok()
        .and_then(|result| result.get("ready").and_then(Value::as_bool))
        .unwrap_or(true);
        if !ready {
            still.push(path);
        }
    }
    let pending = {
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.capture.unpolled = still;
        if !overlay.capture.unpolled.is_empty() {
            return;
        }
        overlay.last_capture = overlay.capture.taken.first().map(|(_, path)| path.clone());
        overlay.pending_note.take()
    };
    if let Some(text) = pending {
        let _ = send_note(world, text);
    }
}

/// What a note written now on the game would be about, for the editor.
fn live_about(world: &mut World) -> String {
    let overlay = world.resource::<Overlay>();
    let selected = overlay.selected.clone();
    let capture = overlay.last_capture.clone();
    let names: Vec<String> = selected
        .iter()
        .map(|&entity| {
            world
                .get::<Name>(entity)
                .map_or_else(|| format!("{entity}"), |name| name.to_string())
        })
        .collect();
    let file = |path: &str| {
        Path::new(path)
            .file_name()
            .map_or_else(|| path.to_owned(), |f| f.to_string_lossy().into_owned())
    };
    match (names.as_slice(), capture) {
        ([], None) => "this run".to_owned(),
        ([], Some(capture)) => format!("the capture {}", file(&capture)),
        (names, Some(capture)) => format!("{} in the capture {}", names.join(", "), file(&capture)),
        (names, None) => format!("{} (a capture is taken when you add it)", names.join(", ")),
    }
}

/// The selection as Markdown entity links, for the editor's Link….
fn selection_links(world: &mut World) -> Vec<String> {
    let selected = world.resource::<Overlay>().selected.clone();
    selected
        .iter()
        .map(|&entity| {
            let label = world
                .get::<Name>(entity)
                .map_or_else(|| format!("entity {entity}"), |name| name.to_string());
            markdown::entity_link(&label, entity.to_bits())
        })
        .collect()
}

/// A note on the game now, from the editor: about the selection (taking a plain capture
/// first when there is none), the last Capture, or the run.
fn send_note(world: &mut World, text: String) -> Result<(), String> {
    if text.is_empty() {
        return Err("Type a note first.".to_owned());
    }
    let needs_capture = {
        let overlay = world.resource::<Overlay>();
        !overlay.selected.is_empty()
            && overlay.last_capture.is_none()
            && overlay.capture.queue.is_empty()
            && overlay.capture.unpolled.is_empty()
    };
    if needs_capture && !world.contains_resource::<crate::NoRenderMode>() {
        start_plain_capture(world);
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.pending_note = Some(text);
        overlay.status = Some("capturing the selection for the note…".to_owned());
        return Ok(());
    }
    send_note_now(world, text)
}

/// Sends the note: about the last finished Capture (and the selection in it), else the run.
/// A failure is also the status line (a note sent after its capture has no editor open).
fn send_note_now(world: &mut World, text: String) -> Result<(), String> {
    // The last finished Capture: its plain file as `capture`, every view's file in `views`.
    let (entities, capture, views) = {
        let overlay = world.resource::<Overlay>();
        let views: serde_json::Map<String, Value> = if overlay.last_capture.is_some() {
            overlay
                .capture
                .taken
                .iter()
                .map(|(view, path)| ((*view).to_owned(), json!(path)))
                .collect()
        } else {
            serde_json::Map::new()
        };
        (
            overlay.selected.clone(),
            overlay.last_capture.clone(),
            views,
        )
    };
    let ids: Vec<u64> = entities.iter().map(|entity| entity.to_bits()).collect();
    let params = json!({"text": text, "entities": ids, "capture": capture, "views": views,
                        "client": "human"});
    let result = match run_as(world, "game/note", Some(params), Some("human")) {
        Ok(result) => result,
        Err(error) => {
            world.resource_mut::<Overlay>().status = Some(format!("game/note: {}", error.message));
            return Err(error.message);
        }
    };
    let seq = result.get("seq").and_then(Value::as_u64).unwrap_or(0);
    {
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.selected.clear();
        overlay.last_capture = None;
        overlay.capture.taken.clear();
        overlay.status = Some(format!("note {seq} sent"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct PanelParams {
    /// The panel: HTML, or Markdown with `format: "markdown"`.
    markup: Option<String>,
    format: Option<String>,
    /// Take the panel down.
    clear: Option<bool>,
    client: Option<String>,
}

/// `game/panel` — the agent's panel in the playtest overlay. `{"markup": "<p>…</p>"}` (HTML, or
/// Markdown with `"format": "markdown"`; at most 64 KiB) posts it: the person sees a notice
/// until they open the overlay (F4), where it shows under a fixed "From the agent" header. The
/// markup is loaded by bevy_markup's loader from the embedded asset source: `{% include %}`
/// resolves within it (the loader refuses network sources and paths out of the root), and the
/// markup may not name any other asset source. Its buttons (`data-on-click="name"`, optional
/// `data-with`) reach the agent as `press` notes (`game/notes`), never the game. `{}` answers the
/// panel's state: `seq`, `state` (`none`, `loading`, `loaded`, `failed` with the loader's
/// `error`), `seen` (the person opened the overlay since it was posted), `overlay_open`.
/// `{"clear": true}` takes it down.
pub(crate) fn panel_method(params: In<Option<Value>>, world: &mut World) -> MethodResult {
    let PanelParams {
        markup,
        format,
        clear,
        client,
    } = parse_params(params.0)?;
    client_key(client)?;
    let extension = match format.as_deref() {
        None | Some("html") => "html",
        Some("markdown") => "md",
        Some(other) => {
            return Err(invalid_params(format!(
                "format: `html` or `markdown`, not {other:?}"
            )));
        }
    };
    if clear == Some(true) {
        let old = {
            let mut panel = world.resource_mut::<AgentPanel>();
            panel.handle = None;
            panel.seq += 1;
            panel.seen = panel.seq;
            panel.path.take()
        };
        remove_panel_asset(world, old);
        let slot = world
            .query_filtered::<Option<&Children>, With<PanelSlot>>()
            .iter(world)
            .next()
            .flatten()
            .map(|children| children.to_vec())
            .unwrap_or_default();
        for child in slot {
            world.entity_mut(child).despawn();
        }
        return Ok(json!({"cleared": true}));
    }
    if let Some(markup) = markup {
        if markup.len() > MAX_PANEL_BYTES {
            return Err(invalid_params(format!(
                "markup: at most {MAX_PANEL_BYTES} bytes"
            )));
        }
        check_panel_sources(&markup).map_err(invalid_params)?;
        let seq = world.resource::<AgentPanel>().seq + 1;
        let path = PathBuf::from(format!("bevy_mcp_harness/panel/{seq}.{extension}"));
        world.resource::<EmbeddedAssetRegistry>().insert_asset(
            path.clone(),
            &path,
            markup.into_bytes(),
        );
        let handle: Handle<HtmlTemplate> = world
            .resource::<AssetServer>()
            .load(format!("embedded://{}", path.display()));
        let frame = frame_now(world);
        let old = {
            let mut panel = world.resource_mut::<AgentPanel>();
            panel.seq = seq;
            panel.handle = Some(handle);
            panel.frame = frame;
            panel.path.replace(path)
        };
        remove_panel_asset(world, old);
        info!("frame {frame}: the agent posted panel {seq}");
        return Ok(json!({"seq": seq, "state": "loading"}));
    }
    let panel = world.resource::<AgentPanel>();
    let (state, error) = match &panel.handle {
        None => ("none", None),
        Some(handle) => match world.resource::<AssetServer>().load_state(handle) {
            LoadState::Loaded => ("loaded", None),
            LoadState::Failed(err) => ("failed", Some(err.to_string())),
            _ => ("loading", None),
        },
    };
    Ok(json!({
        "seq": panel.seq,
        "state": state,
        "error": error,
        "seen": panel.seq != 0 && panel.seen >= panel.seq,
        "overlay_open": world.resource::<Overlay>().open,
    }))
}

fn remove_panel_asset(world: &World, path: Option<PathBuf>) {
    if let Some(path) = path {
        world
            .resource::<EmbeddedAssetRegistry>()
            .remove_asset(Path::new(&path));
    }
}

/// The agent's markup may name no asset source but the embedded one: no `://` in a template
/// tag (`{% include %}`, `{% import %}`, …), a `src`/`href` value or a CSS `url(…)` other than
/// `embedded://`. The loader already refuses `http(s)://` and paths out of the root; this keeps
/// the panel off the app's other named sources (saves, a mod directory). Text may mention URLs.
pub(crate) fn check_panel_sources(markup: &str) -> Result<(), String> {
    let mut places: Vec<&str> = Vec::new();
    let mut rest = markup;
    while let Some(open) = rest.find("{%") {
        let after = &rest[open + 2..];
        let end = after.find("%}").unwrap_or(after.len());
        places.push(&after[..end]);
        rest = &after[end..];
    }
    let lower = markup.to_ascii_lowercase();
    for key in ["src=", "href=", "url("] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(key) {
            let start = from + at + key.len();
            let value = markup[start..]
                .trim_start_matches(['"', '\'', ' '])
                .split(['"', '\'', ')', ' ', '>'])
                .next()
                .unwrap_or_default();
            places.push(value);
            from = start;
        }
    }
    for place in places {
        let mut search = place;
        while let Some(at) = search.find("://") {
            let scheme_start = search[..at]
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .map_or(0, |i| i + 1);
            let scheme = &search[scheme_start..at];
            if !scheme.eq_ignore_ascii_case("embedded") {
                return Err(format!(
                    "markup: the panel may load only from the embedded asset source; it names \
                     `{scheme}://`"
                ));
            }
            search = &search[at + 3..];
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
