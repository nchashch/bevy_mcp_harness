//! The overlay's Runs view: every run folder beside this one (`crate::run::list`), newest
//! first, and the selected run's notes, capture thumbnails, Pack
//! (`crate::run::pack`, on a thread of its own) and Replay (the game started again with
//! `--replay`, see [`relaunch_args`]). A thumbnail clicked opens the capture in a modal over
//! the whole window ([`modal`]), where a person picks what it shows and writes a note about
//! it. A run is named (`game/run_name`, kept in its `run.json`) and gets notes of its own in
//! its detail; every note is listed with what it is about.
//!
//! The folders are the only record: the view reads them when it opens and on Refresh. A
//! capture is shown by decoding its PNG off the main thread into a thumbnail (or a larger
//! copy) and writing that into the embedded asset source beside the view's template, which
//! loads it — `embedded://bevy_mcp_harness/overlay/runs/<generation>/<n>.png`, named in the
//! template as `runs/<generation>/<n>.png` (bevy_markup takes only paths relative to the
//! template; a `src` with `://` is skipped). A new generation per selection, since the asset
//! server caches by path; the previous generation's files are removed. Text
//! from the folders (notes, names) goes in through the template's `{{ }}`, which escapes it.

use std::path::{Path, PathBuf};

use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::input::keyboard::Key;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bevy_markup::prelude::{HtmlStylesheet, HtmlUi, TemplateContext};
use serde_json::{Value, json};

use super::{OverlayRoot, OverlayScale, STYLESHEET};
use crate::brp::HarnessUi;
use crate::run::RunPaths;
use crate::run::list::{RunEntry, bytes_text, duration_text, read_run, started_text};
use crate::run::pack::PackJob;

mod hierarchy;
mod modal;
mod search;
#[cfg(test)]
pub(super) use modal::{CaptureImage, CaptureModal, modal_state};
#[cfg(test)]
pub(super) use modal::{pretend_decoding, shown_label};

/// The most captures a run's detail shows (the rest are counted).
const MAX_THUMBNAILS: usize = 60;
/// The most notes a run's detail shows, and the longest note text shown.
const MAX_NOTES: usize = 200;
const MAX_NOTE_CHARS: usize = 2000;
/// The thumbnail width in pixels, before the overlay's scale (`overlay.css` draws them at
/// this width: keep them equal).
const THUMB_WIDTH: u32 = 154;

#[derive(Debug, Clone)]
pub(super) enum RunsAction {
    Toggle,
    Close,
    Refresh,
    Select(usize),
    Pack,
    Replay,
    Open(usize),
    /// Another view of the Capture in the modal (its tabs): picks, zoom and pan kept.
    View(usize),
    /// The capture modal's `?`: its gesture help shown or put away.
    Help,
    /// Tab / Shift+Tab in the capture modal: the Capture's next or previous view.
    ViewStep(i32),
    /// R, or the depth view's button: depth shown raw, or contrast-stretched again.
    RawDepth,
    Shut,
    Previous,
    Next,
    /// The note editor, for a note on the capture in the modal or the picks in it.
    WriteCaptureNote,
    /// Clear the modal's picks.
    Unpick,
    /// The note editor, for a note on the selected run.
    WriteRunNote,
    /// The rename box, for the selected run or the capture in the modal.
    RenameRun,
    RenameCapture,
    /// An entity link in a note was clicked: show the entity.
    ShowEntity(u64),
    /// The outliner (review_0003 F01): a row clicked picks its entity, a row hovered outlines
    /// it in the capture, its +/− folds it.
    OutlinePick(u64),
    OutlineHover(Option<u64>),
    OutlineUnhover(u64),
    OutlineFold(u64),
    /// ↑ ↓: the outliner's cursor to the row above or below.
    OutlineStep(i32),
    /// Enter: the cursor picked alone; Shift+Enter (`true`): added or removed.
    OutlineSelect(bool),
    /// Esc in the filter field, or a press on the capture: the field lets go of the focus.
    OutlineBlur,
    /// `/` in the capture modal: the filter field takes the focus.
    OutlineFocus,
    /// N: a note on what the overlay shows — the capture in the modal, else the run selected
    /// in the Runs view, else the run being played.
    WriteNote,
}

impl RunsAction {
    /// The view's signal, as an action.
    pub(super) fn from_signal(name: &str, payload: &Value) -> Option<Self> {
        let index = || {
            payload
                .get("index")
                .and_then(Value::as_u64)
                .map(|i| i as usize)
        };
        // An entity id as text: 64-bit ids don't all fit the template engine's numbers.
        let entity = || {
            payload
                .get("entity")
                .and_then(Value::as_str)
                .and_then(|id| id.parse::<u64>().ok())
        };
        Some(match name {
            "harness:runs" => Self::Toggle,
            "harness:runs-write-capture-note" => Self::WriteCaptureNote,
            "harness:runs-unpick" => Self::Unpick,
            "harness:runs-write-run-note" => Self::WriteRunNote,
            "harness:runs-rename-run" => Self::RenameRun,
            "harness:runs-rename-capture" => Self::RenameCapture,
            "harness:runs-close" => Self::Close,
            "harness:runs-refresh" => Self::Refresh,
            "harness:runs-select" => Self::Select(index()?),
            "harness:runs-pack" => Self::Pack,
            "harness:runs-replay" => Self::Replay,
            "harness:runs-open" => Self::Open(index()?),
            "harness:runs-view" => Self::View(index()?),
            "harness:runs-help" => Self::Help,
            "harness:runs-raw-depth" => Self::RawDepth,
            "harness:runs-outline-pick" => Self::OutlinePick(entity()?),
            "harness:runs-outline-hover" => Self::OutlineHover(Some(entity()?)),
            "harness:runs-outline-unhover" => Self::OutlineUnhover(entity()?),
            "harness:runs-outline-fold" => Self::OutlineFold(entity()?),
            "harness:runs-shut" => Self::Shut,
            "harness:runs-previous" => Self::Previous,
            "harness:runs-next" => Self::Next,
            _ => return None,
        })
    }
}

/// The view's root node (an [`OverlayRoot`], so closing the overlay takes it down).
#[derive(Component)]
pub(super) struct RunsRoot;

/// The template's node.
#[derive(Component)]
struct RunsUi;

/// A thumbnail (PNG bytes), and the capture's name and time from its sidecar.
type ImageTask = Task<(Option<Vec<u8>>, SidecarMeta)>;

struct CaptureView {
    path: PathBuf,
    /// The file's stem: what notes and the folder call it.
    stem: String,
    /// The name a person gave it (`game/capture_name`, in its sidecar), once read.
    name: Option<String>,
    /// When it was taken (Unix ms): its sidecar's `utc_ms`, else the file name's prefix.
    captured_ms: Option<u64>,
    /// The view it shows, once its sidecar is read (`None` before, or without one).
    debug_view: Option<String>,
    thumb: Option<String>,
    task: Option<ImageTask>,
}

impl CaptureView {
    /// Its name, else when it was taken and what it is: `23:48:24 · plain` for a view of the
    /// overlay's Capture, `23:48:24 · <label>` for another capture, its stem without a time
    /// (review_0003 U1: the stems' Unix milliseconds read as noise).
    pub(super) fn label(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        let what = self
            .stem
            .split_once('-')
            .map_or(self.stem.as_str(), |(_, rest)| rest);
        let what = what.strip_prefix("human-").unwrap_or(what);
        match self.captured_ms {
            Some(ms) => format!("{} · {what}", clock_text(ms)),
            None => self.stem.clone(),
        }
    }

    /// The view of an overlay Capture this file is (`<ms>-human-<view>`), from its name.
    pub(super) fn capture_view(&self) -> Option<&str> {
        self.stem.split_once('-')?.1.strip_prefix("human-")
    }

    fn file(&self) -> String {
        self.path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

#[derive(Resource, Default)]
pub(super) struct RunsView {
    pub(super) open: bool,
    /// Too narrow for the list beside the run: the list goes above it (`place_panels`).
    pub(super) narrow: bool,
    runs_dir: PathBuf,
    entries: Vec<RunEntry>,
    selected: Option<usize>,
    notes: Vec<Value>,
    notes_count: usize,
    captures: Vec<CaptureView>,
    /// [`capture_groups`] of `captures`.
    groups: Vec<usize>,
    captures_count: usize,
    enlarged: Option<modal::Enlarged>,
    /// The capture modal shows depth views as captured, not contrast-stretched (R).
    raw_depth: bool,
    generation: u64,
    /// Embedded files written for the current generation, removed with it.
    assets: Vec<PathBuf>,
    /// A pack in progress; it carries on while the view is closed.
    pack: Option<PackJob>,
    message: Option<String>,
    /// This executable's build hash (`record::format::build_id`), computed once off the main
    /// thread: Replay needs the build that recorded the run.
    build: Option<String>,
    build_task: Option<Task<Option<String>>>,
    /// Why the selected run can't be replayed now ([`replay_blocker`]): worked out when a run
    /// is selected and when the build hash arrives, not per frame — it reads the recording's
    /// `session.json` (review_0003 C06).
    replay: Option<String>,
    /// The run folders being read (with their sizes) off the main thread, and the folder to
    /// select when they are.
    list_task: Option<Task<Vec<RunEntry>>>,
    reselect: Option<PathBuf>,
    /// The running run's frame count (the game's, `GameFrame`), as shown: refreshed at most
    /// once a second (`frame_at`, unix ms), as its duration is: a new count each frame
    /// re-rendered and rebuilt the whole view — every run, the detail and its notes — every
    /// frame the view was open while the game ran.
    frame: u64,
    frame_at: u64,
}

impl RunsView {
    /// The capture modal's search had the focus at the last frame's end (Bevy's text input may
    /// drop it on this frame's Esc before anyone reads it).
    pub(super) fn searching(&self) -> bool {
        self.enlarged
            .as_ref()
            .is_some_and(|enlarged| enlarged.filter_focused)
    }

    /// What the template is shown (tests read the view through it).
    #[cfg(test)]
    pub(super) fn context(&self) -> Value {
        context_value(self)
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<RunsView>()
        .add_systems(Update, (poll_runs, finish_listing))
        .add_systems(
            PostUpdate,
            // After the scrollbars are measured: in either order the template was a frame
            // behind, and which one ran first changed when systems were added.
            update_context
                .after(super::scroll::ScrollbarsMeasured)
                .before(bevy_markup::prelude::HtmlUiSystems::Render),
        );
    modal::install(app);
}

pub(super) fn act(world: &mut World, action: RunsAction) {
    match action {
        RunsAction::Toggle if world.resource::<RunsView>().open => close_view(world),
        RunsAction::Toggle => open_view(world),
        RunsAction::Close => close_view(world),
        RunsAction::Refresh => refresh(world),
        RunsAction::Select(index) => select(world, index),
        RunsAction::Pack => pack(world),
        RunsAction::Replay => replay(world),
        RunsAction::Open(index) => modal::enlarge(world, index),
        RunsAction::View(index) => modal::switch_view(world, index),
        RunsAction::ViewStep(step) => modal::step_view(world, step),
        RunsAction::RawDepth => {
            let mut view = world.resource_mut::<RunsView>();
            view.raw_depth = !view.raw_depth;
            // Decoded again, the picks, zoom and pan kept.
            if let Some(index) = view.enlarged.as_ref().map(|enlarged| enlarged.index) {
                modal::switch_view(world, index);
            }
        }
        RunsAction::Help => {
            if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
                enlarged.help = !enlarged.help;
            }
        }
        RunsAction::Shut => modal::shut_modal(world),
        RunsAction::Unpick => modal::unpick(world),
        RunsAction::WriteCaptureNote => {
            if let Some(about) = modal::about(world) {
                super::dialogs::open_editor(world, super::dialogs::Subject::Capture, about);
            }
        }
        RunsAction::WriteRunNote => {
            if let Some(entry) = selected_entry(world) {
                let about = format!("the run {}", run_title(&entry));
                super::dialogs::open_editor(world, super::dialogs::Subject::Run, about);
            }
        }
        RunsAction::RenameRun => {
            if let Some(entry) = selected_entry(world) {
                super::dialogs::open_rename(
                    world,
                    super::dialogs::RenameTarget::Run(crate::run::folder_name(&entry.dir)),
                    format!("Name the run {}", crate::run::folder_name(&entry.dir)),
                    entry.name().unwrap_or_default().to_owned(),
                );
            }
        }
        RunsAction::RenameCapture => {
            let target = {
                let view = world.resource::<RunsView>();
                view.enlarged
                    .as_ref()
                    .and_then(|e| view.captures.get(e.index))
                    .map(|c| {
                        (
                            c.path.clone(),
                            c.stem.clone(),
                            c.name.clone(),
                            c.captured_ms,
                        )
                    })
            };
            if let Some((path, stem, name, captured)) = target {
                let taken = captured
                    .map_or_else(String::new, |ms| format!(", taken {}", captured_text(ms)));
                super::dialogs::open_rename(
                    world,
                    super::dialogs::RenameTarget::Capture(path),
                    format!("Caption for {stem}{taken}"),
                    name.unwrap_or_default(),
                );
            }
        }
        RunsAction::ShowEntity(entity) => modal::show_entity(world, entity),
        RunsAction::OutlinePick(entity) => {
            // Shift+click on a row adds to the picks, as on the capture.
            let add = world
                .get_resource::<crate::overlay::OverlayKeys>()
                .is_some_and(|keys| keys.0.pressed(Key::Shift));
            modal::pick_entity(world, entity, add);
        }
        RunsAction::OutlineHover(entity) => modal::hover_entity(world, entity, None),
        RunsAction::OutlineUnhover(entity) => modal::hover_entity(world, None, Some(entity)),
        RunsAction::OutlineFold(entity) => modal::fold_entity(world, entity),
        RunsAction::OutlineStep(step) => modal::step_outliner(world, step),
        RunsAction::OutlineSelect(add) => modal::select_cursor(world, add),
        RunsAction::OutlineBlur => modal::blur_filter(world),
        RunsAction::OutlineFocus => modal::focus_filter(world),
        RunsAction::WriteNote => {
            let (modal, runs) = {
                let view = world.resource::<RunsView>();
                (view.enlarged.is_some(), view.open)
            };
            if modal {
                act(world, RunsAction::WriteCaptureNote);
            } else if runs && selected_entry(world).is_some() {
                act(world, RunsAction::WriteRunNote);
            } else {
                super::dialogs::open_editor(
                    world,
                    super::dialogs::Subject::Live,
                    "this run, being played".to_owned(),
                );
            }
        }
        RunsAction::Previous | RunsAction::Next => {
            // By Capture: its first file (the plain view); the tabs switch views.
            let view = world.resource::<RunsView>();
            let Some(enlarged) = &view.enlarged else {
                return;
            };
            let leads: Vec<usize> = leads(&view.groups);
            let Some(at) = leads
                .iter()
                .position(|&lead| Some(&lead) == view.groups.get(enlarged.index))
            else {
                return;
            };
            let count = leads.len();
            let next = if matches!(action, RunsAction::Next) {
                (at + 1) % count
            } else {
                (at + count - 1) % count
            };
            // The same view of the next Capture, if it has one (flipping through the depth
            // views stays on depth), else its first.
            let current = view.captures[enlarged.index]
                .capture_view()
                .map(str::to_owned);
            let lead = leads[next];
            let index = (lead..view.captures.len())
                .take_while(|&i| view.groups.get(i) == Some(&lead))
                .find(|&i| view.captures[i].capture_view().map(str::to_owned) == current)
                .unwrap_or(lead);
            modal::enlarge(world, index);
        }
    }
}

/// The first file of every Capture, in order.
pub(super) fn leads(groups: &[usize]) -> Vec<usize> {
    groups
        .iter()
        .enumerate()
        .filter(|(index, group)| index == *group)
        .map(|(index, _)| index)
        .collect()
}

/// A method call for the view, as the person: an error is its message.
fn call(world: &mut World, method: &str, params: Value) -> Result<Value, String> {
    crate::dispatch::run_as(world, method, Some(params), Some("human")).map_err(|e| e.message)
}

/// A note was written: the selected run's notes read again, and `message` said.
fn noted(world: &mut World, message: &str) {
    let dir = selected_entry(world).map(|entry| entry.dir);
    let mut view = world.resource_mut::<RunsView>();
    if let Some(dir) = dir {
        let (notes, count) = read_notes(&dir);
        view.notes = notes;
        view.notes_count = count;
    }
    let count = view.notes_count;
    if let Some(index) = view.selected
        && let Some(entry) = view.entries.get_mut(index)
    {
        entry.summary.notes = count;
    }
    view.message = Some(message.to_owned());
}

/// A note on the selected run, from the note editor.
pub(super) fn run_note(world: &mut World, text: String) -> Result<(), String> {
    let entry = selected_entry(world).ok_or("No run is selected.")?;
    let run = crate::run::folder_name(&entry.dir);
    call(
        world,
        "game/note",
        json!({"text": text, "run": run, "client": "human"}),
    )?;
    noted(world, "Note added to the run.");
    Ok(())
}

/// A note on the run being played (N in the main panel), from the note editor.
pub(super) fn live_note(world: &mut World, text: String) -> Result<(), String> {
    call(world, "game/note", json!({"text": text, "client": "human"}))?;
    noted(world, "Note added to this run.");
    Ok(())
}

/// A note on the capture in the modal (or the picks in it), from the note editor.
pub(super) fn annotate(world: &mut World, text: String) -> Result<(), String> {
    let (method, params) = modal::note_params(world, text).ok_or("No capture is open.")?;
    call(world, method, params)?;
    modal::noted(world);
    noted(world, "Note added to the capture.");
    Ok(())
}

/// The editor's Link… on a capture: the modal takes the clicks.
pub(super) fn start_linking(world: &mut World) {
    modal::set_linking(world, true);
}

/// What was picked to link, as Markdown links; linking ends.
pub(super) fn take_link_picks(world: &mut World) -> Vec<String> {
    modal::take_links(world)
}

pub(super) fn link_message(world: &mut World, message: &str) {
    world.resource_mut::<RunsView>().message = Some(message.to_owned());
}

/// A run or a capture was renamed (`""`: its name removed): what the view shows follows.
pub(super) fn renamed(world: &mut World, name: &str) {
    let name = (!name.is_empty()).then(|| name.to_owned());
    let current = world
        .get_resource::<RunPaths>()
        .map(|paths| paths.dir.clone())
        .unwrap_or_default();
    let selected = selected_entry(world);
    let mut view = world.resource_mut::<RunsView>();
    let capture = view.enlarged.as_ref().map(|e| e.index);
    if let Some(index) = capture {
        if let Some(capture) = view.captures.get_mut(index) {
            capture.name = name.clone();
        }
    } else if let (Some(index), Some(entry)) = (view.selected, selected)
        && let Some(fresh) = read_run(&entry.dir, &current)
    {
        view.entries[index] = fresh;
    }
    view.message = Some(
        match (capture.is_some(), name.is_some()) {
            (true, true) => "Caption saved.",
            (true, false) => "Caption removed.",
            (false, true) => "Named.",
            (false, false) => "Name removed.",
        }
        .to_owned(),
    );
}

/// A run as a person knows it: its name, else its folder.
fn run_title(entry: &RunEntry) -> String {
    entry
        .name()
        .map(str::to_owned)
        .unwrap_or_else(|| crate::run::folder_name(&entry.dir))
}

fn open_view(world: &mut World) {
    let Some(paths) = world.get_resource::<RunPaths>().cloned() else {
        return;
    };
    let runs_dir = paths.dir.parent().map(Path::to_owned).unwrap_or_default();
    let needs_build = world.resource::<RunsView>().build.is_none();
    {
        let mut view = world.resource_mut::<RunsView>();
        view.open = true;
        view.runs_dir = runs_dir.clone();
        view.message = None;
        view.reselect = None;
        view.list_task = Some(list_task(runs_dir, paths.dir.clone()));
        if needs_build && view.build_task.is_none() {
            view.build_task =
                Some(AsyncComputeTaskPool::get().spawn(async { crate::record::build_id().ok() }));
        }
    }
    spawn_view(world);
}

/// The run folders, with their sizes, read on the async pool (a person's runs folder grows with
/// every game start: review_0003 C07).
fn list_task(runs: PathBuf, current: PathBuf) -> Task<Vec<RunEntry>> {
    AsyncComputeTaskPool::get().spawn(async move { crate::run::list::with_sizes(&runs, &current) })
}

/// The listing is in: shown, and the run that was selected selected again (else the newest).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn finish_listing(world: &mut World) {
    let entries = {
        // Polled without change detection (a change rebuilds the view's template value,
        // `update_context`); the listing that arrives marks it changed below.
        let mut view = world.resource_mut::<RunsView>();
        let view = view.bypass_change_detection();
        let Some(task) = view.list_task.as_mut() else {
            return;
        };
        let Some(entries) = block_on(future::poll_once(task)) else {
            return;
        };
        view.list_task = None;
        entries
    };
    let mut view = world.resource_mut::<RunsView>();
    if !view.open {
        return;
    }
    let index = view
        .reselect
        .take()
        .and_then(|dir| entries.iter().position(|entry| entry.dir == dir))
        .unwrap_or(0);
    view.entries = entries;
    select(world, index);
}

/// Takes the view down (the overlay closing does too: [`on_overlay_closed`]).
fn close_view(world: &mut World) {
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<RunsRoot>>()
        .iter(world)
        .collect();
    for root in roots {
        world.entity_mut(root).despawn();
    }
    modal::shut_modal(world);
    on_overlay_closed(world);
}

/// The overlay closed, with the view's nodes: forget the selection and its images. A pack
/// in progress carries on.
pub(super) fn on_overlay_closed(world: &mut World) {
    let assets = {
        let mut view = world.resource_mut::<RunsView>();
        view.open = false;
        view.selected = None;
        view.captures.clear();
        view.groups.clear();
        view.notes.clear();
        view.enlarged = None;
        std::mem::take(&mut view.assets)
    };
    remove_assets(world, &assets);
}

fn remove_assets(world: &World, assets: &[PathBuf]) {
    if let Some(registry) = world.get_resource::<EmbeddedAssetRegistry>() {
        for path in assets {
            registry.remove_asset(path);
        }
    }
}

fn spawn_view(world: &mut World) {
    let assets = world.resource::<AssetServer>().clone();
    let scale = *world.resource::<OverlayScale>();
    world
        .spawn((
            OverlayRoot,
            RunsRoot,
            HarnessUi,
            GlobalZIndex(i32::MAX - 8),
            Node {
                position_type: PositionType::Absolute,
                top: scale.px(super::RUNS_INSET),
                bottom: scale.px(super::RUNS_INSET),
                left: scale.px(super::RUNS_INSET),
                // Within the window: at a large scale, 720 px × scale ran off its edge.
                right: scale.px(12.0),
                max_width: scale.px(720.0),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                ..default()
            },
        ))
        .with_children(|root| {
            root.spawn((
                RunsUi,
                HarnessUi,
                HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/runs.html")),
                HtmlStylesheet(assets.load(STYLESHEET)),
                TemplateContext::new(),
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    min_height: Val::Px(0.0),
                    ..default()
                },
            ));
        });
}

fn refresh(world: &mut World) {
    let Some(paths) = world.get_resource::<RunPaths>().cloned() else {
        return;
    };
    let selected_dir = {
        let view = world.resource::<RunsView>();
        view.selected
            .and_then(|i| view.entries.get(i))
            .map(|entry| entry.dir.clone())
    };
    let mut view = world.resource_mut::<RunsView>();
    view.reselect = selected_dir;
    let runs = view.runs_dir.clone();
    view.list_task = Some(list_task(runs, paths.dir));
}

/// Shows run `index`: its notes in full, and its captures as thumbnails being made.
fn select(world: &mut World, index: usize) {
    // Decoded at the size they are drawn, so a scaled overlay's thumbnails stay sharp.
    let thumb_width = (THUMB_WIDTH as f32 * world.resource::<OverlayScale>().0) as u32;
    let old_assets = {
        let mut view = world.resource_mut::<RunsView>();
        let Some(entry) = view.entries.get(index).cloned() else {
            view.selected = None;
            return;
        };
        view.selected = Some(index);
        view.enlarged = None;
        view.replay = replay_blocker(&view, &entry);
        view.generation += 1;
        let (notes, notes_count) = read_notes(&entry.dir);
        view.notes = notes;
        view.notes_count = notes_count;
        let files = crate::run::summary::capture_files(&entry.dir.join("captures"));
        view.captures_count = files.len();
        let pool = AsyncComputeTaskPool::get();
        view.captures = files
            .into_iter()
            .take(MAX_THUMBNAILS)
            .map(|path| {
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let file = path.clone();
                CaptureView {
                    task: Some(pool.spawn(async move {
                        (scaled_png(&file, thumb_width), sidecar_meta(&file))
                    })),
                    path,
                    captured_ms: stem_ms(&stem),
                    debug_view: None,
                    stem,
                    name: None,
                    thumb: None,
                }
            })
            .collect();
        view.groups = capture_groups(&view.captures);
        std::mem::take(&mut view.assets)
    };
    remove_assets(world, &old_assets);
    modal::shut_modal(world);
    scroll_detail_to_top(world);
}

/// Another run's detail starts at its top.
fn scroll_detail_to_top(world: &mut World) {
    let mut areas = world.query_filtered::<(&bevy_markup::prelude::HtmlElement, &mut ScrollPosition), With<HarnessUi>>();
    for (element, mut position) in areas.iter_mut(world) {
        if element.id.as_deref() == Some("runs-detail") {
            *position = ScrollPosition::default();
        }
    }
}

/// The run's notes, oldest first (at most [`MAX_NOTES`]), and how many it has.
fn read_notes(dir: &Path) -> (Vec<Value>, usize) {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(dir.join(crate::run::NOTES_FILE)) else {
        return (Vec::new(), 0);
    };
    let mut notes = Vec::new();
    let mut count = 0;
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(note) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        count += 1;
        if notes.len() < MAX_NOTES {
            let text = note["text"].as_str().unwrap_or("");
            let text = if text.chars().count() > MAX_NOTE_CHARS {
                text.chars().take(MAX_NOTE_CHARS).collect::<String>() + " …"
            } else {
                text.to_owned()
            };
            let about = &note["about"];
            // The capture by file name: `about`, else a note from before it (`capture`, a path).
            let capture = about["capture"]
                .as_str()
                .or_else(|| note["capture"].as_str())
                .map(|capture| {
                    Path::new(capture)
                        .file_name()
                        .map_or(capture.to_owned(), |f| f.to_string_lossy().into_owned())
                });
            let entities = about["entities"].as_array().cloned().unwrap_or_default();
            let stem = capture
                .as_deref()
                .map(|c| c.strip_suffix(".png").unwrap_or(c).to_owned());
            let on = match (&stem, entities.as_slice()) {
                (None, _) => "the run".to_owned(),
                (Some(stem), []) => format!("capture {stem}"),
                (Some(stem), rows) => {
                    let labels: Vec<String> = rows.iter().map(modal::label_of).collect();
                    format!("{} in {stem}", labels.join(", "))
                }
            };
            // The same, with each entity an `entity:` link (as a note's links render):
            // a click picks it in the capture modal.
            let on_html = match (&stem, entities.as_slice()) {
                (Some(stem), rows) if !rows.is_empty() => {
                    let links: Vec<String> = rows.iter().map(entity_link_html).collect();
                    format!("{} in {}", links.join(", "), escape_html(&breakable(stem)))
                }
                _ => escape_html(&breakable(&on)),
            };
            let later = note["from_run"].is_string();
            // A note added later was written at another run's frame: the capture's says more.
            let frame = if later {
                about["frame"].clone()
            } else {
                note["frame"].clone()
            };
            let when = note["utc_ms"].as_u64().map(crate::run::list::started_text);
            notes.push(json!({
                "frame": frame,
                "when": when,
                "author": note["author"],
                "press": note["kind"] == "press",
                "text": breakable(&text),
                "html": super::markdown::note_html(&text),
                "on": breakable(&on),
                "on_html": on_html,
                "later": later,
                "capture": capture,
                "entities": entities,
            }));
        }
    }
    (notes, count)
}

/// `text` safe inside HTML.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A note's sidecar row as an `entity:` link with its label; its label alone, escaped,
/// when it has no id.
fn entity_link_html(row: &Value) -> String {
    let label = escape_html(&breakable(&modal::label_of(row)));
    match row["entity"].as_u64() {
        Some(entity) => format!(
            "<a href=\"{}{entity}\">{label}</a>",
            crate::record::ENTITY_LINK
        ),
        None => label,
    }
}

/// The longest run of characters without a break the Runs view shows.
const MAX_UNBROKEN: usize = 16;

/// `text` with break opportunities (U+200B, zero-width space) after path separators and
/// punctuation, and every [`MAX_UNBROKEN`] characters in a longer word: bevy_text breaks
/// lines only where Unicode allows, a path is one word, and a word is never narrower than
/// its text: a runs folder's path laid the header out past a small window's edge.
/// bevy_markup has no `word-break`/`overflow-wrap`.
pub(super) fn breakable(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut unbroken = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c.is_whitespace() || c == '\u{200B}' {
            unbroken = 0;
            continue;
        }
        unbroken += 1;
        // Not before a space or the end: a break is there already.
        let breaks_next = chars.peek().is_none_or(|next| next.is_whitespace());
        let after = matches!(
            c,
            '/' | '\\' | '_' | '-' | '.' | ',' | ':' | '=' | '&' | '?'
        );
        if !breaks_next && (after || unbroken >= MAX_UNBROKEN) {
            out.push('\u{200B}');
            unbroken = 0;
        }
    }
    out
}

/// What a capture's sidecar says of it: the name a person gave it (`game/capture_name`) and
/// when it was taken.
#[derive(Default)]
struct SidecarMeta {
    name: Option<String>,
    utc_ms: Option<u64>,
    /// The view it shows (`plain`, `ids`, `depth`, …).
    debug_view: Option<String>,
}

fn sidecar_meta(capture: &Path) -> SidecarMeta {
    let read = || -> Option<Value> {
        let sidecar = capture.with_extension("json");
        if std::fs::metadata(&sidecar).ok()?.len() > 16 << 20 {
            return None;
        }
        serde_json::from_slice(&std::fs::read(sidecar).ok()?).ok()
    };
    let Some(value) = read() else {
        return SidecarMeta::default();
    };
    SidecarMeta {
        name: value["name"].as_str().map(str::to_owned),
        utc_ms: value["utc_ms"].as_u64(),
        debug_view: value["debug_view"].as_str().map(str::to_owned),
    }
}

/// The Unix ms a capture's file name starts with (`1797713144423-human-plain`): its time when
/// the sidecar (from before captures kept one) doesn't say.
fn stem_ms(stem: &str) -> Option<u64> {
    let digits = stem.split('-').next()?;
    (digits.len() >= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// `20:45:03`: a capture's time of day (UTC).
fn clock_text(ms: u64) -> String {
    let [_, _, _, hour, minute, second] = crate::annotate::utc_parts(ms / 1000);
    format!("{hour:02}:{minute:02}:{second:02}")
}

/// Which Capture each file belongs to, as the index of its first file: the overlay's Capture
/// writes its views one after another, `human-plain` first (`capture_views`), and every view
/// shows the same paused frame, so they are one thumbnail with view tabs in the modal
/// (review_0003 U1, F02). Any other capture is a Capture of its own.
fn capture_groups(captures: &[CaptureView]) -> Vec<usize> {
    let mut groups: Vec<usize> = Vec::with_capacity(captures.len());
    for (index, capture) in captures.iter().enumerate() {
        let joins = index > 0
            && matches!(capture.capture_view(), Some(view) if view != "plain")
            && captures[groups[index - 1]].capture_view().is_some();
        groups.push(if joins { groups[index - 1] } else { index });
    }
    groups
}

/// `2026-12-19 20:45:03 UTC`: when a capture was taken.
pub(super) fn captured_text(ms: u64) -> String {
    let [year, month, day, hour, minute, second] = crate::annotate::utc_parts(ms / 1000);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// A capture decoded and scaled to `width` (never up), as PNG bytes (an ids capture in false
/// colour, a depth capture contrast-stretched); `None` if it can't be read.
fn scaled_png(path: &Path, width: u32) -> Option<Vec<u8>> {
    let image = crate::ids::open_for_display(path, false)?;
    let width = width.min(image.width()).max(1);
    let height =
        ((image.height() as u64 * width as u64) / image.width().max(1) as u64).max(1) as u32;
    let small = image.thumbnail_exact(width, height);
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn selected_entry(world: &World) -> Option<RunEntry> {
    let view = world.resource::<RunsView>();
    view.selected.and_then(|i| view.entries.get(i)).cloned()
}

fn pack(world: &mut World) {
    let Some(entry) = selected_entry(world) else {
        return;
    };
    let mut view = world.resource_mut::<RunsView>();
    view.message = Some(if entry.current {
        "This run is still being written: pack it after the game exits.".to_owned()
    } else if view.pack.is_some() {
        "A run is being packed already.".to_owned()
    } else {
        view.pack = Some(PackJob::start(entry.dir.clone()));
        format!("Packing {}…", crate::run::folder_name(&entry.dir))
    });
}

/// Why the selected run can't be replayed now, or `None` when it can.
fn replay_blocker(view: &RunsView, entry: &RunEntry) -> Option<String> {
    let Some(recording) = entry.recording() else {
        return Some("Not recorded: this run was started with --no-record.".to_owned());
    };
    if entry.current {
        return Some("This run is still recording.".to_owned());
    }
    let Some(build) = &view.build else {
        return Some(if view.build_task.is_some() {
            "Checking this build…".to_owned()
        } else {
            "This build's hash couldn't be read, so a replay can't be checked.".to_owned()
        });
    };
    let recorded = std::fs::read(recording.join("session.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|header| header["build"].as_str().map(str::to_owned));
    match recorded {
        Some(recorded) if &recorded == build => None,
        Some(_) => Some(
            "Recorded by another build of the game: a replay needs the build that recorded it."
                .to_owned(),
        ),
        None => Some("Its recording has no readable session.json.".to_owned()),
    }
}

fn replay(world: &mut World) {
    let Some(entry) = selected_entry(world) else {
        return;
    };
    if let Some(blocker) = replay_blocker(world.resource::<RunsView>(), &entry) {
        world.resource_mut::<RunsView>().message = Some(blocker);
        return;
    }
    let Some(recording) = entry.recording() else {
        return;
    };
    let args = relaunch_args(std::env::args().skip(1), &recording);
    let spawned = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .args(&args)
            // The new game binds the same port this one is about to release: it retries.
            .env(crate::mcp::RELAUNCH_ENV, "1")
            .spawn()
    });
    match spawned {
        Ok(child) => {
            info!(
                "replaying {} in a new game (pid {}); this one exits",
                recording.display(),
                child.id()
            );
            world.write_message(AppExit::Success);
        }
        Err(error) => {
            world.resource_mut::<RunsView>().message =
                Some(format!("Couldn't start the game again: {error}"));
        }
    }
}

/// This process's arguments for the game started again to replay `recording`: the same
/// flags (port, rendering, scale), without `--record`/`--no-record` and any `--replay <dir>`, plus
/// `--replay <recording>`. A host whose config doesn't read the flags (`from_env`) won't
/// replay.
pub(super) fn relaunch_args(
    args: impl IntoIterator<Item = String>,
    recording: &Path,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--record" | "--no-record" => {}
            "--replay" => {
                args.next();
            }
            _ => out.push(arg),
        }
    }
    out.push("--replay".to_owned());
    out.push(recording.display().to_string());
    out
}

/// Finished thumbnails, the enlarged capture, the build hash and a pack.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn poll_runs(
    mut tracked: ResMut<RunsView>,
    registry: Option<Res<EmbeddedAssetRegistry>>,
    frame: Option<Res<crate::GameFrame>>,
) {
    // Polled without change detection, marked changed only when something arrived: the
    // template's value is built only on a change (`update_context`), and polling each frame
    // through `ResMut` marked it changed every frame.
    let mut changed = false;
    let view = tracked.bypass_change_detection();
    poll(view, registry.as_deref(), frame.as_deref(), &mut changed);
    if changed {
        tracked.set_changed();
    }
}

fn poll(
    view: &mut RunsView,
    registry: Option<&EmbeddedAssetRegistry>,
    frame: Option<&crate::GameFrame>,
    changed: &mut bool,
) {
    let frame = frame.map_or(0, |frame| u64::from(frame.0));
    let now = crate::run::unix_ms();
    if view.frame != frame && now.saturating_sub(view.frame_at) >= 1000 {
        view.frame = frame;
        view.frame_at = now;
        *changed = true;
    }
    if let Some(task) = view.build_task.as_mut()
        && let Some(build) = block_on(future::poll_once(task))
    {
        *changed = true;
        view.build = build;
        view.build_task = None;
        // Replay waited on the hash ("Checking this build…").
        if let Some(entry) = view.selected.and_then(|i| view.entries.get(i)).cloned() {
            view.replay = replay_blocker(view, &entry);
        }
    }
    if let Some(job) = &view.pack
        && let Some(result) = job.result()
    {
        *changed = true;
        let dir = job.dir.clone();
        view.message = Some(match result {
            Ok(out) => format!(
                "Packed: {} ({:.1} MB)",
                out.display(),
                std::fs::metadata(&out).map_or(0, |m| m.len()) as f64 / 1e6
            ),
            Err(error) => format!("Packing failed: {error}"),
        });
        view.pack = None;
        let current = view
            .entries
            .iter()
            .find(|entry| entry.current)
            .map(|entry| entry.dir.clone())
            .unwrap_or_default();
        if let Some(entry) = view.entries.iter_mut().find(|entry| entry.dir == dir)
            && let Some(fresh) = read_run(&dir, &current)
        {
            *entry = fresh;
        }
    }
    let Some(registry) = registry else {
        return;
    };
    let generation = view.generation;
    let mut written = Vec::new();
    for (index, capture) in view.captures.iter_mut().enumerate() {
        if let Some(task) = capture.task.as_mut()
            && let Some((png, meta)) = block_on(future::poll_once(task))
        {
            *changed = true;
            capture.task = None;
            capture.name = meta.name;
            capture.captured_ms = meta.utc_ms.or(capture.captured_ms);
            capture.debug_view = meta.debug_view;
            if let Some(png) = png {
                let name = format!("runs/{generation}/{index}.png");
                let path = format!("bevy_mcp_harness/overlay/{name}");
                registry.insert_asset(PathBuf::from(&path), Path::new(&path), png);
                capture.thumb = Some(name);
                written.push(PathBuf::from(path));
            }
        }
    }
    view.assets.extend(written);
}

/// The template's values, written when they change.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_context(
    view: Res<RunsView>,
    scrollbars: Res<super::scroll::Scrollbars>,
    mut ui: Query<&mut TemplateContext, With<RunsUi>>,
    keys: Res<super::bindings::Bindings>,
) {
    let Ok(mut context) = ui.single_mut() else {
        return;
    };
    // Only when something it reads changed (or a new view has none yet): the value holds
    // every run, and building it to compare cost the most of any harness system each frame
    // the view was open (hotpath, 120 runs: 0.3 ms). The live run's duration and frame count
    // change with `view` (`poll_runs`, once a second).
    if !(view.is_changed() || scrollbars.is_changed() || keys.is_changed()) && !context.0.is_empty()
    {
        return;
    }
    let mut value = context_value(&view);
    // Both scrollbars, hidden until measured: the template indexes them before they exist.
    let mut scroll = json!({
        "runs-list": super::scroll::ScrollbarState::default(),
        "runs-detail": super::scroll::ScrollbarState::default(),
    });
    for (id, state) in &scrollbars.states {
        scroll[id] = json!(state);
    }
    value["scroll"] = scroll;
    value["narrow"] = json!(view.narrow);
    value["key"] = keys.labels().clone();
    let next = TemplateContext::from_serialize(&value);
    if context.0 != next.0 {
        *context = next;
    }
}

fn context_value(view: &RunsView) -> Value {
    let runs: Vec<Value> = view
        .entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let (end, end_class) = entry.end();
            let s = &entry.summary;
            let mut counts = vec![
                format!("{} notes", s.notes),
                format!("{} captures", s.captures),
            ];
            if let Some(log) = &s.log
                && log.errors > 0
            {
                counts.push(format!("{} errors", log.errors));
            }
            if s.recorded {
                counts.push("recorded".to_owned());
            }
            if entry.pack_stale {
                counts.push("packed (out of date)".to_owned());
            } else if entry.packed {
                counts.push("packed".to_owned());
            }
            if let Some(bytes) = entry.bytes {
                counts.push(bytes_text(bytes));
            }
            json!({
                "index": index,
                "selected": view.selected == Some(index),
                "title": entry.name().map(breakable),
                "started": started_text(entry.started_ms()),
                "duration": duration_of(entry),
                "end": end,
                "end_class": end_class,
                "counts": counts.join(" · "),
            })
        })
        .collect();
    let detail = view
        .selected
        .and_then(|i| view.entries.get(i))
        .map(|entry| {
            let (end, end_class) = entry.end();
            let s = &entry.summary;
            let calls = s.tool_calls.as_ref().map(|calls| {
                let by = |who: &str| calls.get(who).copied().unwrap_or(0);
                format!(
                    "tool calls: {} by an agent, {} from this overlay",
                    by("mcp"),
                    by("human")
                )
            });
            let log = s.log.as_ref().map(|log| {
                let counts = format!("log: {} warnings, {} errors", log.warnings, log.errors);
                match &log.last_error {
                    Some(last) => format!("{counts} (last: {last})"),
                    None => counts,
                }
            });
            let packing = view.pack.as_ref().filter(|job| job.dir == entry.dir);
            let pack_label = match packing {
                Some(job) => format!("Packing {:.0} %", job.progress() * 100.0),
                None if entry.packed => "Pack again".to_owned(),
                None => "Pack".to_owned(),
            };
            let pack_hint = if entry.packed {
                let stale = if entry.pack_stale {
                    " (out of date: named or noted since; Pack again)"
                } else {
                    ""
                };
                Some(breakable(&format!(
                    "Packed: {}{stale}",
                    crate::run::pack::archive_path(&entry.dir).display()
                )))
            } else if entry.current {
                Some("This run can be packed after the game exits.".to_owned())
            } else {
                None
            };
            // The run's own notes: a note on a capture is listed with the capture (its
            // thumbnail counts them).
            let run_notes: Vec<&Value> = view
                .notes
                .iter()
                .filter(|note| note["capture"].is_null())
                .collect();
            json!({
                "title": entry.name().map(breakable),
                "name": breakable(&crate::run::folder_name(&entry.dir)),
                "dir": breakable(&entry.dir.display().to_string()),
                "app": breakable(entry.record["app_name"].as_str().unwrap_or("?")),
                "started": started_text(entry.started_ms()),
                "duration": duration_of(entry),
                // The running run has no count in its `run.json` yet: this frame is it.
                "frames": entry.record["frames"].as_u64()
                    .or(entry.current.then_some(view.frame))
                    .map_or("?".to_owned(), |f| f.to_string()),
                "end": end,
                "end_class": end_class,
                "calls": calls,
                "log": log,
                "pack_label": pack_label,
                "pack_hint": pack_hint,
                "replay_hint": view.replay.as_deref().map(breakable),
                "can_pack": !entry.current && view.pack.is_none(),
                "size": entry.bytes.map(bytes_text),
                "notes_count": run_notes.len(),
                "notes": run_notes,
                "capture_notes": view.notes.len() - run_notes.len(),
                // Captures, not files (the views of one are one), plus files not listed.
                "captures_count": leads(&view.groups).len()
                    + view.captures_count.saturating_sub(view.captures.len()),
                "captures_more": view.captures_count.saturating_sub(view.captures.len()),
                // One thumbnail per Capture: its first view, with how many it has.
                "captures": view.captures.iter().enumerate()
                    .filter(|(index, _)| view.groups.get(*index) == Some(index))
                    .map(|(index, capture)| {
                    let members: Vec<String> = view.captures.iter().enumerate()
                        .filter(|(i, _)| view.groups.get(*i) == Some(&index))
                        .map(|(_, member)| member.file())
                        .collect();
                    let notes = view.notes.iter()
                        .filter(|note| note["capture"].as_str()
                            .is_some_and(|file| members.iter().any(|member| member == file)))
                        .count();
                    json!({
                        "index": index,
                        "views": (members.len() > 1).then_some(members.len()),
                        "label": breakable(&if members.len() > 1 { capture.label().trim_end_matches(" · plain").to_owned() } else { capture.label() }),
                        "named": capture.name.is_some(),
                        // A named capture's label no longer carries its time: say it.
                        "time": capture.name.as_ref().and(capture.captured_ms).map(|ms| {
                            let [_, _, _, hour, minute, second] =
                                crate::annotate::utc_parts(ms / 1000);
                            format!("{hour:02}:{minute:02}:{second:02} UTC")
                        }),
                        "thumb": capture.thumb,
                        "notes": notes,
                    })
                }).collect::<Vec<_>>(),
            })
        });
    json!({
        "dir": breakable(&view.runs_dir.display().to_string()),
        "count": runs_count(view),
        "runs": runs,
        "detail": detail,
        "message": view.message.as_deref().map(breakable),
    })
}

/// `3 runs, 41.2 MB` (what the folders hold), or that they are being read.
fn runs_count(view: &RunsView) -> String {
    if view.list_task.is_some() && view.entries.is_empty() {
        return "reading the runs…".to_owned();
    }
    let count = match view.entries.len() {
        1 => "1 run".to_owned(),
        n => format!("{n} runs"),
    };
    let total: u64 = view.entries.iter().filter_map(|entry| entry.bytes).sum();
    if total > 0 {
        format!("{count}, {}", bytes_text(total))
    } else {
        count
    }
}

fn duration_of(entry: &RunEntry) -> String {
    let end = entry
        .ended_ms()
        .or_else(|| entry.current.then(crate::run::unix_ms));
    end.map_or("?".to_owned(), |end| {
        duration_text(end.saturating_sub(entry.started_ms()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    fn capture(stem: &str) -> CaptureView {
        CaptureView {
            path: PathBuf::from(format!("{stem}.png")),
            stem: stem.to_owned(),
            name: None,
            captured_ms: stem_ms(stem),
            debug_view: None,
            thumb: None,
            task: None,
        }
    }

    /// The overlay's Capture writes its views one after another, the plain one first: one
    /// group, its first file the thumbnail. An agent's capture, or a plain view after another
    /// Capture's views, starts a new one.
    #[test]
    fn a_captures_views_are_one_group() {
        let captures: Vec<CaptureView> = [
            "1766600000000-human-plain",
            "1766600000100-human-ids",
            "1766600000200-human-depth",
            "1766600005000-gate",
            "1766600009000-human-plain",
            "1766600009100-human-normals",
            "1766600020000-human-ids",
        ]
        .into_iter()
        .map(capture)
        .collect();
        let groups = capture_groups(&captures);
        assert_eq!(groups, [0, 0, 0, 3, 4, 4, 4]);
        assert_eq!(leads(&groups), [0, 3, 4]);
        // Labels: the time of day and what it is, not the stem's milliseconds.
        assert_eq!(captures[1].label(), "18:13:20 · ids");
        assert_eq!(captures[3].label(), "18:13:25 · gate");
        assert_eq!(capture("gate").label(), "gate", "no time, the stem");
        // A lone ids view (an earlier harness, or a Capture whose plain view failed) joins the
        // Capture before it only after one of its views.
        assert_eq!(
            capture_groups(&[capture("1-gate"), capture("2-human-ids")]),
            [0, 1]
        );
    }

    /// The same flags, without recording or an earlier replay, then the run's recording.
    #[test]
    fn a_replay_keeps_the_flags_and_swaps_record_for_replay() {
        let recording = Path::new("/runs/1797-15710/recording");
        assert_eq!(
            relaunch_args(
                strings(&["--record", "--mcp-port", "15720", "--overlay-scale", "2"]),
                recording
            ),
            strings(&[
                "--mcp-port",
                "15720",
                "--overlay-scale",
                "2",
                "--replay",
                "/runs/1797-15710/recording"
            ])
        );
        assert_eq!(
            relaunch_args(strings(&["--replay", "/old", "--offscreen"]), recording),
            strings(&["--offscreen", "--replay", "/runs/1797-15710/recording"])
        );
    }

    /// Replay is refused, with the reason, for a run without a recording, this run, another
    /// build's recording, and before this build's hash is known.
    #[test]
    fn a_replay_needs_a_finished_recording_from_this_build() {
        let runs = crate::brp::tests::test_run_dir();
        let dir = runs.join("1000-15710");
        std::fs::create_dir_all(dir.join("recording")).unwrap();
        std::fs::write(dir.join("run.json"), r#"{"started_unix_ms": 1000}"#).unwrap();
        let entry = |current: &Path| read_run(&dir, current).unwrap();
        let mut view = RunsView::default();
        let elsewhere = runs.join("other");

        assert!(
            replay_blocker(&view, &entry(&elsewhere))
                .unwrap()
                .starts_with("Not recorded")
        );
        std::fs::write(dir.join("recording/session.json"), r#"{"build": "abc"}"#).unwrap();
        assert!(
            replay_blocker(&view, &entry(&dir))
                .unwrap()
                .contains("still recording")
        );
        assert!(
            replay_blocker(&view, &entry(&elsewhere))
                .unwrap()
                .contains("hash")
        );
        view.build = Some("def".to_owned());
        assert!(
            replay_blocker(&view, &entry(&elsewhere))
                .unwrap()
                .contains("another build")
        );
        view.build = Some("abc".to_owned());
        assert_eq!(replay_blocker(&view, &entry(&elsewhere)), None);
        let _ = std::fs::remove_dir_all(&runs);
    }

    /// A thumbnail keeps the capture's aspect, is never larger than the capture, and an
    /// unreadable file is no thumbnail rather than an error.
    #[test]
    fn thumbnails_keep_the_aspect_and_never_grow() {
        let dir = crate::brp::tests::test_run_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("capture.png");
        image::RgbaImage::from_pixel(1280, 720, image::Rgba([200, 30, 30, 255]))
            .save(&path)
            .unwrap();
        let size = |png: Vec<u8>| {
            let image = image::load_from_memory(&png).unwrap();
            (image.width(), image.height())
        };
        assert_eq!(size(scaled_png(&path, 154).unwrap()), (154, 86));
        assert_eq!(size(scaled_png(&path, 4000).unwrap()), (1280, 720));
        std::fs::write(dir.join("broken.png"), "not a png").unwrap();
        assert_eq!(scaled_png(&dir.join("broken.png"), 154), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
