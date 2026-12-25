//! The playtest overlay (feature `overlay`, ADR 0019): F4 opens a panel in the game, built with
//! bevy_markup, through which a person uses the harness's own methods (pause, step, capture,
//! the runs and their captures, notes on them) and reads what an agent posted for them. F5,
//! open or not, is a quick capture: the game paused, every view captured, the game resumed.
//!
//! A person points at things in captures, not in the live game: a capture is frozen, keeps
//! what each entity held (`crate::components`) and, with the ids view, picks exactly what is
//! drawn under a click. Notes are written beside the capture, in the Runs view.
//!
//! The overlay is another caller of the dispatch, like an MCP session: every action is a method
//! call by `human` ([`crate::dispatch::run_as`]), run in the dispatch schedule after `Last` and
//! recorded as a tool call. Frame by frame:
//!
//! - `First`, [`intercept`], before the recorder copies input: F4 and F5 are rewritten into a
//!   key nothing reacts to; F4 toggles the overlay, F5 takes a quick capture. While it is open,
//!   a mouse button off the overlay is rewritten into a button picking skips, mouse motion is zeroed (a mouse-look camera stays put) and the wheel off the overlay is
//!   zeroed. A written message can't be removed — every reader has its own cursor — but it can
//!   be rewritten (bevy_playtest_recorder's ADR 0001). winit sends each input again inside a
//!   `WindowEvent`, which bevy_picking reads: rewritten the same way.
//! - `PreUpdate`, [`isolate_input`] and [`isolate_pads`]: while open, `ButtonInput<KeyCode>`/
//!   `<MouseButton>`, touches and the gamepads are emptied inside `InputSystems`, right after
//!   bevy's input systems, so every reader ordered after that set sees nothing — the person
//!   types into the note box (text input reads the messages), the game reads nothing. Opening releases every held key and button with real
//!   messages, so the game doesn't keep walking, and a replay sees the same releases.
//! - `PreUpdate`, [`filter_signals`], after bevy_markup's `HtmlSignalSystems` (by then every
//!   signal from this frame's pointer input — clicks, submits, enter/leave — is written, and no
//!   `Update` reader has run): a signal from the overlay that isn't the
//!   overlay's own (`harness:`) is renamed, so content an agent included can't fire the game's
//!   handlers; a press on the agent's panel is recorded as a note and renamed
//!   `harness:panel:<name>`.
//! - `Update`, [`read_signals`]: the overlay's buttons become actions.
//! - `PostUpdate`: markers on every overlay node (`game/ui` leaves them out), and the overlay
//!   hidden while a capture is in flight. Plain captures wait a frame while the
//!   overlay is installed (`DeferPlainCaptures`), so the frame captured is the one where it hid.
//! - The dispatch schedule, [`run_actions`]: the actions, as method calls.
//! - `Last`, [`free_cursor`]: while open, the primary window's cursor is unlocked and shown
//!   (a first-person game's locked cursor couldn't point at the overlay); closing restores
//!   the cursor options it had when the overlay opened.
//!
//! The agent's panel (`game/panel`) is markup the agent sends: written into the embedded asset
//! source (`embedded://bevy_mcp_harness/panel/<seq>.html`) and loaded by bevy_markup's loader,
//! so its includes are resolved — within the embedded source — under the loader's rules (no
//! network, no path out of the root). The markup may not name another asset source
//! ([`check_panel_sources`]).

mod bindings;
pub(crate) mod copy;
mod dialogs;
mod display;
mod hints;
mod markdown;
mod runs;
mod scroll;
mod settings;
mod text_clicks;
pub(crate) mod tools;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::asset::{LoadState, embedded_asset};
use bevy::camera::visibility::VisibilitySystems;
use bevy::input::ButtonState;
use bevy::input::InputSystems;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey, NativeKeyCode};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::input::touch::{TouchInput, TouchPhase, Touches};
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
    CaptureInFlight, DeferPlainCaptures, HarnessUi, client_key, invalid_params, parse_params,
};
use crate::dispatch::{DispatchRun, HarnessDispatch, MethodResult, run_as};
use crate::record::{NoteCaptures, NoteKind, OverlayHasInput, RecordSystems, add_note, frame_now};

pub use bindings::OverlayBindings;
/// How long the line saying what a quick capture took stays up, in seconds.
const TOAST_SECONDS: f64 = 4.0;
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

/// "A message from the agent — F4", or what a quick capture took, while the overlay is closed.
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
    Capture,
    /// F5: pause, capture every view, resume.
    QuickCapture,
    /// The accessibility toggle: black out the window while debug views are captured.
    ToggleBlackout,
    Press {
        name: String,
        payload: Value,
    },
    Runs(runs::RunsAction),
    Dialog(dialogs::DialogAction),
    Keys(bindings::KeysAction),
    Display(display::DisplayAction),
    Tools(tools::ToolsAction),
}

#[derive(Resource, Default)]
struct Overlay {
    open: bool,
    /// The overlay paused the game when it opened: closing resumes it.
    paused_it: bool,
    /// The primary window's cursor when the overlay opened: closing puts it back. A game
    /// that locks and hides the cursor (a first-person camera) left it locked under the
    /// overlay, which the person then couldn't point at.
    cursor_before: Vec<(Entity, bevy::window::CursorOptions)>,
    /// The game's `HtmlModal` roots, unmarked while the overlay is open: a visible modal
    /// confines bevy_markup's focus to itself, so its repair took the focus off the note box
    /// every frame and nothing could be typed over a game menu. Closing marks them again.
    demoted_modals: Vec<Entity>,
    actions: Vec<Action>,
    capture: CaptureJob,
    /// The plain capture of the last finished capture job, for the status line.
    last_capture: Option<String>,
    status: Option<String>,
    /// The line shown while the overlay is closed, after a quick capture, and until when
    /// (`Time<Real>` seconds; `None`: while the capture runs).
    toast: Option<(String, Option<f64>)>,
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
    /// A quick capture (F5) paused the game for this job: resumed when it is done.
    resume_after: bool,
    /// Started by F5: its outcome is also the closed overlay's toast.
    quick: bool,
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
/// The Runs view's distance from the window's top, bottom and left, before the scale.
const RUNS_INSET: f32 = 12.0;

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
#[cfg_attr(feature = "hotpath", hotpath::measure)]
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
        // The other insets follow the scale too: the Display section changes it live.
        let inset = scale.px(RUNS_INSET);
        if node.right != right
            || node.max_width != max_width
            || node.top != inset
            || node.bottom != inset
            || node.left != inset
        {
            node.right = right;
            node.max_width = max_width;
            node.top = inset;
            node.bottom = inset;
            node.left = inset;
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

/// `css` with every `<number>px` multiplied by `scale`, and by `text` too in a `font-size`
/// declaration — the overlay's stylesheet at the person's sizes. Only for the harness's own
/// stylesheet: it writes every length in `px`, and no other token ends a number with `px`.
fn scale_css(css: &str, scale: f32, text: f32) -> String {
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
            let factor = if declares_font_size(&css[..i]) {
                scale * text
            } else {
                scale
            };
            // Two decimals: a sub-pixel length rounds in layout anyway.
            out.push_str(&format!("{}", (value * factor * 100.0).round() / 100.0));
            copied = end;
        }
        i = end;
    }
    out.push_str(&css[copied..]);
    out
}

/// Whether the declaration `before` ends in is a `font-size` one: the property name after the
/// last `{`, `;` or comment, before its `:`.
fn declares_font_size(before: &str) -> bool {
    let start = before.rfind(['{', ';', '/']).map_or(0, |i| i + 1);
    before[start..]
        .split_once(':')
        .is_some_and(|(property, _)| property.trim() == "font-size")
}

pub(crate) fn install(app: &mut App, scale: f32, keys: &OverlayBindings) {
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
    embedded_asset!(app, "capture_nav.html");
    embedded_asset!(app, "hint.html");
    embedded_asset!(app, "copy_notice.html");
    embedded_asset!(app, "keys.html");
    embedded_asset!(app, "overlay.css");
    // The person's sizes (the Display section) if saved, else the config's; the stylesheet at
    // them replaces, at the same embedded path, what `embedded_asset!` put there.
    let (scale, text, display) = display::load(scale, keys.file.clone());
    display::write_stylesheet(app.world(), scale, text);
    app.insert_resource(scale)
        .insert_resource(text)
        .insert_resource(display);
    crate::dispatch::register(app, "game/panel", panel_method);
    app.insert_resource(bindings::Bindings::load(keys))
        .init_resource::<bindings::BindState>()
        .add_systems(
            PreUpdate,
            bindings::intercept_gamepad
                .in_set(InputSystems)
                .before(bevy::input::gamepad::gamepad_event_processing_system)
                .before(RecordSystems::Gamepad)
                .run_if(resource_exists::<Messages<bevy::input::gamepad::RawGamepadEvent>>),
        );
    app.add_observer(
        |built: On<bevy_markup::prelude::HtmlUiBuilt>,
         ui: Query<(), With<HarnessUi>>,
         before: Option<ResMut<RemBefore>>| game_ui_built(built.entity, ui, before),
    )
    .add_observer(
        |built: On<bevy_markup::prelude::HtmlUiRestyled>,
         ui: Query<(), With<HarnessUi>>,
         before: Option<ResMut<RemBefore>>| game_ui_built(built.entity, ui, before),
    );
    app.init_resource::<Overlay>()
        .init_resource::<OverlayKeys>()
        .init_resource::<AgentPanel>()
        .init_resource::<RemBefore>()
        .insert_resource(DeferPlainCaptures)
        .add_systems(First, intercept.before(RecordSystems::Input))
        .add_systems(
            PreUpdate,
            (
                // Inside `InputSystems`, right after bevy's own input systems: everything
                // ordered after the set — bevy_enhanced_input's `EnhancedInputSystems` is — sees
                // the emptied state. Only `.after(InputSystems)`, the order against such a
                // reader was the scheduler's choice, and Escape under the overlay opened the
                // game's pause menu when the reader ran first.
                (mirror_keys, isolate_input, isolate_pads)
                    .chain()
                    .in_set(InputSystems)
                    .after(bevy::input::keyboard::keyboard_input_system)
                    .after(bevy::input::mouse::mouse_button_input_system)
                    .after(bevy::input::touch::touch_screen_input_system)
                    .after(bevy::input::gamepad::gamepad_event_processing_system),
                filter_signals.after(HtmlSignalSystems),
                isolate_late_input
                    .after(HtmlSignalSystems)
                    .after(bevy::input_focus::InputFocusSystems::Dispatch)
                    .after(bevy::picking::PickingSystems::Last),
            ),
        )
        .add_systems(Update, (read_signals, overlay_keys))
        .add_systems(
            PostUpdate,
            (
                (update_controls, show_panel, show_notice).before(HtmlUiSystems::Render),
                mark_overlay_nodes.after(HtmlUiSystems::Build),
                remember_rem_size.before(HtmlUiSystems::Build),
                restore_rem_size
                    .after(HtmlUiSystems::Build)
                    .before(bevy::ui::UiSystems::Layout),
                place_panels.before(bevy::ui::UiSystems::Layout),
                hide_for_capture.before(VisibilitySystems::VisibilityPropagate),
            ),
        )
        .add_systems(HarnessDispatch, run_actions.before(DispatchRun))
        .add_systems(Last, free_cursor)
        .add_systems(
            PostUpdate,
            demote_game_modals.before(bevy_markup::prelude::HtmlUiSystems::Render),
        );
    scroll::install(app);
    runs::install(app);
    dialogs::install(app);
    hints::install(app);
    copy::install(app);
    text_clicks::install(app);
    tools::install(app);
    app.add_systems(Update, bindings::escape_closes_the_menu)
        .add_systems(
            PostUpdate,
            bindings::update_keys_menu
                .after(scroll::ScrollbarsMeasured)
                .before(bevy_markup::prelude::HtmlUiSystems::Render),
        );
}

/// The open overlay's own keys that act everywhere in it (`bindings::Bound`, rebindable):
/// write a note on what it shows (`RunsAction::WriteNote`; N), pause or resume the game
/// (Space), step a frame (`.`). Never while a text field has the focus (unless the key holds
/// Ctrl, Alt or Super), a dialog or the Keys menu is open, or the Keys menu waits for an input.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn overlay_keys(
    mut keys: MessageReader<KeyboardInput>,
    held: Res<OverlayKeys>,
    mut overlay: ResMut<Overlay>,
    dialogs: Res<dialogs::Dialogs>,
    (bindings, binding): (Res<bindings::Bindings>, Res<bindings::BindState>),
    time: Option<Res<Time<Virtual>>>,
    (focus, elements): (
        Option<Res<bevy::input_focus::InputFocus>>,
        Query<&bevy_markup::prelude::HtmlElement>,
    ),
) {
    use bindings::Bound;
    let typing = focus
        .and_then(|focus| focus.get())
        .and_then(|entity| elements.get(entity).ok())
        .is_some_and(|element| matches!(element.tag.as_str(), "input" | "textarea"));
    let quiet = !overlay.open || dialogs.any_open() || binding.open || binding.capturing();
    for key in keys.read() {
        if quiet {
            continue;
        }
        let pressed = |bound| bindings.pressed(bound, key, &held.0, typing);
        if pressed(Bound::Note) {
            overlay
                .actions
                .push(Action::Runs(runs::RunsAction::WriteNote));
        }
        if pressed(Bound::PauseResume) {
            let paused = time.as_ref().is_some_and(|time| time.is_paused());
            overlay.actions.push(if paused {
                Action::Resume
            } else {
                Action::Pause
            });
        }
        if pressed(Bound::Step) {
            overlay.actions.push(Action::Step);
        }
    }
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

/// See the module docs: the bound inputs, and the person's input while the overlay is open.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn intercept(
    mut overlay: ResMut<Overlay>,
    mut bindings: ResMut<bindings::Bindings>,
    mut keys: ResMut<bindings::BindState>,
    real: Option<Res<Time<Real>>>,
    focus: Option<Res<bevy::input_focus::InputFocus>>,
    fields: Query<(), With<bevy::text::EditableText>>,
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
    // A focused text field (the note editor) types its letters, bound or not.
    let in_field = focus
        .and_then(|focus| focus.get())
        .is_some_and(|entity| fields.contains(entity));
    let now = real.map_or(0.0, |real| real.elapsed_secs_f64());
    // The frame's taken inputs cleared without marking the state changed: the controls'
    // template value is rebuilt on a change (`update_controls`), and this ran every frame.
    keys.bypass_change_detection().begin_frame();
    let mut hits = Vec::new();
    for key in keyboard.read() {
        let typing = in_field && key.text.is_some();
        let (taken, hit) = keys.key(&bindings, key.key_code, key.state, key.repeat, typing);
        hits.extend(hit);
        if taken {
            neutralize_key(key);
        }
    }
    for button in buttons.read() {
        let (taken, hit) = keys.button(&bindings, button.button, button.state, open && over);
        hits.extend(hit);
        if taken || (open && !over) {
            button.button = NEUTRAL_BUTTON;
        }
    }
    for motion in motion.read() {
        if open {
            motion.delta = Vec2::ZERO;
        }
    }
    for wheel in wheel.read() {
        // Over the open overlay the wheel scrolls it, bound or not.
        let (taken, hit) = if open && over {
            (false, None)
        } else {
            keys.wheel(&bindings, wheel.x, wheel.y, now)
        };
        hits.extend(hit);
        if taken || (open && !over) {
            wheel.x = 0.0;
            wheel.y = 0.0;
        }
    }
    for hit in hits {
        bindings::apply(hit, &mut bindings, &mut keys, &mut overlay);
    }
    for event in window_events.read() {
        match event {
            WindowEvent::KeyboardInput(key) if keys.key_taken(key.key_code, key.state) => {
                neutralize_key(key)
            }
            WindowEvent::MouseButtonInput(button)
                if (open && !over) || keys.button_taken(button.button, button.state) =>
            {
                button.button = NEUTRAL_BUTTON;
            }
            WindowEvent::MouseMotion(motion) if open => motion.delta = Vec2::ZERO,
            WindowEvent::MouseWheel(wheel) if (open && !over) || keys.wheel_taken() => {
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

/// The logical keys held, for the overlay's own reads (Ctrl+wheel, Shift+click, Ctrl+Enter, Esc):
/// kept from the keyboard messages, since the game's `ButtonInput<Key>` is emptied every frame
/// the overlay is open ([`isolate_late_input`]) and so forgets a key held across frames.
#[derive(Resource, Default)]
pub(crate) struct OverlayKeys(pub(crate) ButtonInput<Key>);

/// Keeps [`OverlayKeys`]; while the overlay is open, puts it back into `ButtonInput<Key>` for
/// this frame's text field and picking observers (Bevy's text input reads modifiers there).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn mirror_keys(
    overlay: Res<Overlay>,
    mut messages: MessageReader<KeyboardInput>,
    mut lost: MessageReader<bevy::input::keyboard::KeyboardFocusLost>,
    mut mirror: ResMut<OverlayKeys>,
    keys: Option<ResMut<ButtonInput<Key>>>,
) {
    mirror.0.clear();
    for message in messages.read() {
        match message.state {
            ButtonState::Pressed => mirror.0.press(message.logical_key.clone()),
            ButtonState::Released => mirror.0.release(message.logical_key.clone()),
        }
    }
    if lost.read().count() > 0 {
        mirror.0.release_all();
    }
    if overlay.open
        && let Some(mut keys) = keys
    {
        *keys = mirror.0.clone();
    }
}

/// While open, the game's button and touch state is empty: what the person types, clicks and
/// touches is the overlay's.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn isolate_input(
    overlay: Res<Overlay>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut buttons: ResMut<ButtonInput<MouseButton>>,
    touches: Option<ResMut<Touches>>,
) {
    if overlay.open {
        keys.reset_all();
        buttons.reset_all();
        if let Some(mut touches) = touches {
            touches.reset_all();
        }
    }
}

/// While open, the logical keys are emptied too, once the overlay's text field, focus dispatch
/// and picking have read them this frame: a game reading `ButtonInput<Key>` saw every letter
/// of a note (review_0003 C02).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn isolate_late_input(overlay: Res<Overlay>, keys: Option<ResMut<ButtonInput<Key>>>) {
    if !overlay.open {
        return;
    }
    if let Some(mut keys) = keys {
        keys.reset_all();
    }
}

/// While open, the gamepads hold nothing: a pad's Start opened the game's menu under the
/// overlay (review_0003 C02). The overlay's own pad bindings read the pad *events*, which stay.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn isolate_pads(overlay: Res<Overlay>, mut pads: Query<&mut Gamepad>) {
    if !overlay.open {
        return;
    }
    for mut pad in &mut pads {
        pad.digital_mut().reset_all();
        let analog = pad.analog_mut();
        let axes: Vec<_> = analog.all_axes().copied().collect();
        for axis in axes {
            analog.set(axis, 0.0);
        }
    }
}

/// Renames signals from the overlay that aren't its own, and turns the agent panel's into
/// presses. In `PreUpdate`, after `HtmlSignalSystems` (every pointer signal of the frame —
/// click, press, release, submit, enter, leave — is written by then) and before the game's
/// `Update` readers. An activation (`HtmlFocus::activate`) is emitted when the game triggers
/// it, so one the game itself triggers on a focused overlay element can reach its readers first.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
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
#[cfg_attr(feature = "hotpath", hotpath::measure)]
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
            "harness:capture" => Action::Capture,
            "harness:blackout" => Action::ToggleBlackout,
            name => match runs::RunsAction::from_signal(name, &signal.payload) {
                Some(action) => Action::Runs(action),
                None => match dialogs::DialogAction::from_signal(name, &signal.payload) {
                    Some(action) => Action::Dialog(action),
                    None => match bindings::KeysAction::from_signal(name, &signal.payload) {
                        Some(action) => Action::Keys(action),
                        None => match display::DisplayAction::from_signal(name, &signal.payload) {
                            Some(action) => Action::Display(action),
                            None => match tools::ToolsAction::from_signal(name, &signal.payload) {
                                Some(action) => Action::Tools(action),
                                None => continue,
                            },
                        },
                    },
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

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn run_actions(world: &mut World) {
    // None most frames: looked at first, since `resource_mut` marks the overlay changed (and
    // a change rebuilds the controls' template value, `update_controls`).
    let actions = if world.resource::<Overlay>().actions.is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut world.resource_mut::<Overlay>().actions)
    };
    for action in actions {
        match action {
            Action::Toggle if world.resource::<Overlay>().open => close(world),
            Action::Toggle => open(world),
            Action::Close => close(world),
            Action::Runs(action) => runs::act(world, action),
            Action::Keys(action) => bindings::run(world, action),
            Action::Display(action) => display::run(world, action),
            Action::Tools(action) => tools::act(world, action),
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
            Action::Capture => start_capture(world),
            Action::QuickCapture => quick_capture(world),
            Action::ToggleBlackout => {
                let mut blackout = world.resource_mut::<crate::brp::curtain::CaptureBlackout>();
                blackout.0 = !blackout.0;
                info!(
                    "playtest overlay: black screen during captures {}",
                    if blackout.0 { "on" } else { "off" }
                );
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
    // Fingers down are lifted (canceled) and pads let go, the same way.
    let fingers: Vec<(u64, Vec2)> = world
        .get_resource::<Touches>()
        .map(|touches| {
            touches
                .iter()
                .map(|touch| (touch.id(), touch.position()))
                .collect()
        })
        .unwrap_or_default();
    for (id, position) in fingers {
        world.write_message(TouchInput {
            phase: TouchPhase::Canceled,
            position,
            window,
            force: None,
            id,
        });
    }
    release_gamepads(world);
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
    let cursor_before = world
        .query_filtered::<(Entity, &bevy::window::CursorOptions), With<PrimaryWindow>>()
        .iter(world)
        .map(|(window, cursor)| (window, cursor.clone()))
        .collect();
    world.resource_mut::<Overlay>().cursor_before = cursor_before;
    world.resource_mut::<OverlayHasInput>().0 = true;
    crate::record::push_entry(world, crate::record::Entry::Overlay { open: true });
    spawn_overlay(world);
    info!("playtest overlay open ({} closes it)", toggle_label(world));
}

/// Raw events setting every button and axis a pad holds back to 0, read where a backend's
/// are (bevy_gilrs writes each change twice: in `RawGamepadEvent` and on its own).
fn release_gamepads(world: &mut World) {
    use bevy::input::gamepad::{
        GamepadInput, RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
    };
    if !world.contains_resource::<Messages<RawGamepadEvent>>() {
        return;
    }
    let held: Vec<(Entity, GamepadInput)> = world
        .query::<(Entity, &Gamepad)>()
        .iter(world)
        .flat_map(|(entity, pad)| {
            let analog = pad
                .analog()
                .all_axes()
                .filter(|input| pad.analog().get(**input).is_some_and(|value| value != 0.0))
                .copied();
            let digital = pad
                .digital()
                .get_pressed()
                .map(|button| GamepadInput::Button(*button));
            let mut inputs: Vec<GamepadInput> = Vec::new();
            for input in analog.chain(digital) {
                if !inputs.contains(&input) {
                    inputs.push(input);
                }
            }
            inputs.into_iter().map(move |input| (entity, input))
        })
        .collect();
    for (pad, input) in held {
        match input {
            GamepadInput::Button(button) => {
                let event = RawGamepadButtonChangedEvent::new(pad, button, 0.0);
                world.write_message(RawGamepadEvent::Button(event));
                world.write_message(event);
            }
            GamepadInput::Axis(axis) => {
                let event = RawGamepadAxisChangedEvent::new(pad, axis, 0.0);
                world.write_message(RawGamepadEvent::Axis(event));
                world.write_message(event);
            }
        }
    }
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
    let demoted = std::mem::take(&mut world.resource_mut::<Overlay>().demoted_modals);
    for root in demoted {
        if let Ok(mut entity) = world.get_entity_mut(root) {
            entity.insert(bevy_markup::prelude::HtmlModal);
        }
    }
    let cursor_before = std::mem::take(&mut world.resource_mut::<Overlay>().cursor_before);
    for (window, cursor) in cursor_before {
        if let Some(mut current) = world.get_mut::<bevy::window::CursorOptions>(window) {
            *current = cursor;
        }
    }
    world.resource_mut::<OverlayHasInput>().0 = false;
    crate::record::push_entry(world, crate::record::Entry::Overlay { open: false });
    info!("playtest overlay closed");
}

/// While open, the primary window's cursor is free and shown, whatever the game set: written
/// in `Last`, after the game's systems, so a game that re-locks the cursor every frame doesn't
/// take it back (winit applies the component after `Last`). Only a change is written.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn free_cursor(
    overlay: Res<Overlay>,
    mut cursors: Query<&mut bevy::window::CursorOptions, With<PrimaryWindow>>,
) {
    if !overlay.open {
        return;
    }
    for mut cursor in &mut cursors {
        if cursor.grab_mode != bevy::window::CursorGrabMode::None || !cursor.visible {
            cursor.grab_mode = bevy::window::CursorGrabMode::None;
            cursor.visible = true;
        }
    }
}

/// While open, no game root is an `HtmlModal`: the overlay's fields keep the focus the person
/// gives them. Checked every frame, so a modal the game opens under the overlay is unmarked too;
/// each goes back on close. Before bevy_markup's focus repair (after its `Build`).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn demote_game_modals(
    mut overlay: ResMut<Overlay>,
    modals: Query<Entity, (With<bevy_markup::prelude::HtmlModal>, Without<HarnessUi>)>,
    mut commands: Commands,
) {
    if !overlay.open {
        return;
    }
    for root in &modals {
        commands
            .entity(root)
            .remove::<bevy_markup::prelude::HtmlModal>();
        if !overlay.demoted_modals.contains(&root) {
            overlay.demoted_modals.push(root);
        }
    }
}

fn spawn_overlay(world: &mut World) {
    let assets = world.resource::<AssetServer>().clone();
    let stylesheet = HtmlStylesheet(assets.load(STYLESHEET));
    let scale = *world.resource::<OverlayScale>();
    let ui_root = |extra: Node| (OverlayRoot, HarnessUi, GlobalZIndex(i32::MAX - 8), extra);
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
/// What opens the overlay, for messages ("F4 → Runs").
fn toggle_label(world: &World) -> String {
    world
        .get_resource::<bindings::Bindings>()
        .and_then(|keys| keys.label(bindings::Bound::Toggle))
        .unwrap_or_else(|| "the overlay's key".to_owned())
}

/// What the controls show besides resources (`update_controls`): the frame number shown and
/// when (real seconds), and what the value was last built from — the frame shown, paused,
/// recording, windowed, the curtain.
#[derive(Default)]
struct ControlsShown {
    frame: u32,
    at: f64,
    inputs: Option<(u32, bool, bool, bool, bool)>,
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_controls(
    overlay: Res<Overlay>,
    keys: Res<bindings::Bindings>,
    key_state: Res<bindings::BindState>,
    time: Option<Res<Time<Virtual>>>,
    step: Option<Res<crate::brp::FrameStep>>,
    frame: Option<Res<crate::GameFrame>>,
    real: Option<Res<Time<Real>>>,
    mut shown: Local<ControlsShown>,
    phase: Option<Res<crate::record::Phase>>,
    blackout: Option<Res<crate::brp::curtain::CaptureBlackout>>,
    offscreen: Option<Res<crate::headless::CaptureTarget>>,
    sizes: (
        Res<display::DisplayState>,
        Res<OverlayScale>,
        Res<display::OverlayTextScale>,
    ),
    mut controls: Query<&mut TemplateContext, With<Controls>>,
    tools: Res<tools::ToolsMenu>,
) {
    let Ok(mut context) = controls.single_mut() else {
        return;
    };
    // The game's frame (`GameFrame`: still while paused), refreshed at most 4 times a second
    // while it runs (and every frame of a step): a new number each frame re-rendered and
    // rebuilt the panel every frame (hotpath: the overlay's builds ran in 533 of 632 frames).
    let now_frame = frame.map_or(0, |frame| frame.0);
    let real_now = real.as_ref().map_or(0.0, |real| real.elapsed_secs_f64());
    let stepping = step.as_ref().is_some_and(|step| step.running());
    if shown.frame != now_frame && (stepping || real_now - shown.at >= 0.25) {
        (shown.frame, shown.at) = (now_frame, real_now);
    }
    // A step unpauses virtual time for its frames: still paused to the person, or the panel
    // flipped to "running" and swapped Resume for Pause for a frame — the layout jumped on
    // every Step.
    let paused = time.is_some_and(|time| time.is_paused()) || stepping;
    let recording = phase.is_some_and(|phase| *phase == crate::record::Phase::Recording);
    // The curtain is a window's: an offscreen game's captures flash on no screen.
    let windowed = offscreen.is_none();
    let blackout = blackout.is_some_and(|b| b.0);
    // Built only when something it reads changed: the value (every binding with its labels)
    // cost 90 µs a frame to build and compare (hotpath), most of what the open overlay cost.
    let inputs = (shown.frame, paused, recording, windowed, blackout);
    let resources_changed = overlay.is_changed()
        || keys.is_changed()
        || key_state.is_changed()
        || tools.is_changed()
        || sizes.0.is_changed()
        || sizes.1.is_changed()
        || sizes.2.is_changed();
    if !resources_changed && !context.is_added() && shown.inputs == Some(inputs) {
        return;
    }
    shown.inputs = Some(inputs);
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
        "frame": shown.frame,
        "paused": paused,
        "recording": recording,
        "capture": capture,
        "status": overlay.status,
        "windowed": windowed,
        "blackout": blackout,
        "keys": bindings::context(&keys, &key_state),
        "tools_open": tools.open,
        "key": keys.labels(),
        "display": display::context(&sizes.0, *sizes.1, *sizes.2),
    }));
    if context.0 != next.0 {
        *context = next;
    }
}

/// Builds the agent's panel into the open overlay when a new one was posted.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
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

/// While the overlay is closed, a line tells the person what a quick capture took (for
/// [`TOAST_SECONDS`]) and that the agent posted something.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn show_notice(
    mut commands: Commands,
    panel: Res<AgentPanel>,
    mut overlay: ResMut<Overlay>,
    real: Option<Res<Time<Real>>>,
    mut notice: Query<(Entity, &mut Text), With<Notice>>,
    font: Option<Res<OverlayFont>>,
    scale: Res<OverlayScale>,
    text_scale: Res<display::OverlayTextScale>,
    keys: Res<bindings::Bindings>,
    in_flight: Option<Res<CaptureInFlight>>,
) {
    let scale = *scale;
    let toggle = keys
        .label(bindings::Bound::Toggle)
        .unwrap_or_else(|| "the overlay's key".to_owned());
    let now = real.map_or(0.0, |real| real.elapsed_secs_f64());
    if overlay
        .toast
        .as_ref()
        .is_some_and(|(_, until)| until.is_some_and(|until| now >= until))
    {
        overlay.toast = None;
    }
    let mut lines: Vec<String> = Vec::new();
    if !overlay.open {
        if let Some((toast, _)) = &overlay.toast {
            lines.push(toast.clone());
        }
        if panel.seq > panel.seen {
            lines.push(format!("A message from the agent — {toggle} opens it"));
        }
    }
    let wanted = (!lines.is_empty()).then(|| lines.join("\n"));
    match (wanted, notice.single_mut()) {
        (Some(text), Err(_)) => {
            commands.spawn((
                OverlayRoot,
                Notice,
                HarnessUi,
                // Spawned hidden during a capture: `hide_for_capture` may already have run this
                // frame, and the line showed in the quick capture's plain view.
                if in_flight.is_some() {
                    Visibility::Hidden
                } else {
                    Visibility::Inherited
                },
                GlobalZIndex(i32::MAX - 8),
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    top: scale.px(12.0),
                    right: scale.px(12.0),
                    max_width: Val::Percent(60.0),
                    padding: UiRect::axes(scale.px(10.0), scale.px(6.0)),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.06, 0.08, 0.1)),
                Text::new(text),
                TextFont {
                    font: font
                        .as_ref()
                        .map(|font| font.0.clone().into())
                        .unwrap_or_default(),
                    font_size: bevy::text::FontSize::Px(14.0 * scale.0 * text_scale.0),
                    ..default()
                },
                TextColor(Color::srgb(0.5, 0.86, 1.0)),
            ));
        }
        (Some(text), Ok((_, mut shown))) => {
            if shown.0 != text {
                shown.0 = text;
            }
        }
        (None, Ok((entity, _))) => commands.entity(entity).despawn(),
        (None, Err(_)) => {}
    }
}

/// Every node under an overlay root is the harness's (`game/ui` skips them); every node under
/// the panel slot's panel is the agent's (its signals are presses).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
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
#[cfg_attr(feature = "hotpath", hotpath::measure)]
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

/// The overlay stylesheet's root `font-size` before the person's sizes (`overlay.css`'s
/// `html` rule).
const ROOT_FONT_PX: f32 = 14.0;

/// `RemSize` as it was before bevy_markup's build ran this frame, and whether one of the game's
/// own UIs was built or restyled this frame (each build sets `RemSize`).
#[derive(Resource, Default)]
struct RemBefore(Option<f32>, bool);

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn remember_rem_size(rem: Option<Res<bevy::text::RemSize>>, mut before: ResMut<RemBefore>) {
    *before = RemBefore(rem.map(|rem| rem.0), false);
}

/// A UI that isn't the overlay's was built or restyled: its `RemSize` stands.
fn game_ui_built(
    entity: Entity,
    ui: Query<(), With<HarnessUi>>,
    before: Option<ResMut<RemBefore>>,
) {
    if !ui.contains(entity)
        && let Some(mut before) = before
    {
        before.1 = true;
    }
}

/// bevy_markup sets Bevy's global `RemSize` to each UI's root `font-size` when it builds it,
/// and so to the overlay's: every `Val::Rem` in the game's own UI changed size while the
/// overlay was open, and stayed so (review_0003 C01). A change this frame when only the
/// overlay's UIs were built is undone, and so is one to exactly the overlay's root size (a game
/// UI built the same frame, before it). The game's own bevy_markup UIs keep syncing it.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn restore_rem_size(
    rem: Option<ResMut<bevy::text::RemSize>>,
    before: Res<RemBefore>,
    scale: Res<OverlayScale>,
    text: Res<display::OverlayTextScale>,
) {
    let Some(mut rem) = rem else {
        return;
    };
    // As `scale_css` writes it: two decimals.
    let overlay = (ROOT_FONT_PX * scale.0 * text.0 * 100.0).round() / 100.0;
    if rem.0 != before.0.unwrap_or(rem.0) && (!before.1 || (rem.0 - overlay).abs() < 0.01) {
        rem.0 = before.0.unwrap_or(rem.0);
    }
}

/// The views a capture takes: the plain frame, then every debug view this build has.
/// Said after a capture in a build without `render_debug`, so the person knows why there was
/// only one view.
const MISSING_VIEWS: &str = if cfg!(feature = "render_debug") {
    ""
} else {
    " (ids, depth, normals and wireframe need the render_debug or playtest feature)"
};

/// The views Capture takes. `ids` comes right after `plain`; every view shows the same paused
/// frame, and the capture modal finds the ids view from any of them (back to the plain one).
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
    // Looked at before `resource_mut`, which marks the overlay changed (and a change rebuilds
    // the controls' template value, `update_controls`) every frame.
    let queued = !world.resource::<Overlay>().capture.queue.is_empty();
    if queued && let Some(view) = world.resource_mut::<Overlay>().capture.queue.pop_front() {
        // One label per view: the files of one Capture name what they show.
        let mut params = json!({"label": format!("human-{view}")});
        if view != "plain" {
            params["debug_view"] = json!(view);
        }
        let Some(result) = call(world, "game/screenshot", params) else {
            world.resource_mut::<Overlay>().capture.queue.clear();
            if world.resource::<Overlay>().capture.unpolled.is_empty() {
                finish_capture(world);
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
    {
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.capture.unpolled = still;
        if !overlay.capture.unpolled.is_empty() {
            return;
        }
        overlay.last_capture = overlay.capture.taken.first().map(|(_, path)| path.clone());
    }
    finish_capture(world);
}

/// F5: pauses the game (unless it is paused), takes every view, and resumes it when the
/// views are written ([`finish_capture`]) — one key while playing, the notes written later
/// beside the capture.
fn quick_capture(world: &mut World) {
    let busy = {
        let overlay = world.resource::<Overlay>();
        !overlay.capture.queue.is_empty() || !overlay.capture.unpolled.is_empty()
    };
    if busy {
        return;
    }
    let paused = world
        .get_resource::<Time<Virtual>>()
        .is_some_and(Time::is_paused);
    let paused_it = !paused && call(world, "game/time", json!({"action": "pause"})).is_some();
    start_capture(world);
    if world.resource::<Overlay>().capture.queue.is_empty() {
        // No capture started (a run that doesn't render): say why, and play on.
        let mut overlay = world.resource_mut::<Overlay>();
        let why = overlay
            .status
            .clone()
            .unwrap_or_else(|| "no capture".to_owned());
        overlay.toast = Some((format!("Quick capture: {why}"), None));
        set_toast_expiry(world);
        if paused_it {
            call(world, "game/time", json!({"action": "resume"}));
        }
        return;
    }
    let mut overlay = world.resource_mut::<Overlay>();
    overlay.capture.resume_after = paused_it;
    overlay.capture.quick = true;
    // No line while capturing: it would say nothing the person doesn't know, and a line on
    // screen is one more thing that must stay out of the capture.
    overlay.toast = None;
}

/// A capture job is done (or stopped): the quick capture's game resumed and its toast set.
fn finish_capture(world: &mut World) {
    let toggle = toggle_label(world);
    let (resume, quick, line) = {
        let mut overlay = world.resource_mut::<Overlay>();
        let resume = std::mem::take(&mut overlay.capture.resume_after);
        let quick = std::mem::take(&mut overlay.capture.quick);
        let views: Vec<&str> = overlay
            .capture
            .taken
            .iter()
            .map(|(view, _)| *view)
            .collect();
        let line = match overlay.capture.taken.first() {
            Some((_, path)) => {
                let name = Path::new(path)
                    .file_name()
                    .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
                format!(
                    "Quick capture: {} → {name} ({toggle} → Runs to write notes on it)",
                    views.join(", ")
                )
            }
            None => format!(
                "Quick capture: none{}",
                overlay
                    .status
                    .as_ref()
                    .map_or_else(String::new, |status| format!(" — {status}"))
            ),
        };
        (resume, quick, line)
    };
    if quick {
        world.resource_mut::<Overlay>().toast = Some((line, None));
        set_toast_expiry(world);
    }
    if !resume {
        return;
    }
    if world.resource::<Overlay>().open {
        // Opened during the capture: the overlay keeps the game paused, and closing resumes it.
        world.resource_mut::<Overlay>().paused_it = true;
    } else if world
        .get_resource::<Time<Virtual>>()
        .is_some_and(Time::is_paused)
    {
        call(world, "game/time", json!({"action": "resume"}));
    }
}

/// The toast stays up [`TOAST_SECONDS`] from now (real time: the game may be paused).
fn set_toast_expiry(world: &mut World) {
    let now = world
        .get_resource::<Time<Real>>()
        .map_or(0.0, Time::elapsed_secs_f64);
    if let Some((_, until)) = world.resource_mut::<Overlay>().toast.as_mut() {
        *until = Some(now + TOAST_SECONDS);
    }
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
