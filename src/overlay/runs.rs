//! The overlay's Runs view: every run folder beside this one (`crate::run::list`), newest
//! first, and the selected run's notes, capture thumbnails, Pack
//! (`crate::run::pack`, on a thread of its own) and Replay (the game started again with
//! `--replay`, see [`relaunch_args`]). A thumbnail clicked opens the capture in a modal over
//! the whole window, fitted to it and decoded at the window's resolution (`capture.html`):
//! Previous / Next step through the run's captures; Close, Esc or a click on the image
//! closes it.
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
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bevy_markup::prelude::{HtmlStylesheet, HtmlUi, TemplateContext};
use serde_json::{Value, json};

use super::{OverlayRoot, OverlayScale, STYLESHEET};
use crate::brp::HarnessUi;
use crate::run::RunPaths;
use crate::run::list::{RunEntry, duration_text, list_runs, read_run, started_text};
use crate::run::pack::PackJob;

/// The most captures a run's detail shows (the rest are counted).
const MAX_THUMBNAILS: usize = 60;
/// The most notes a run's detail shows, and the longest note text shown.
const MAX_NOTES: usize = 200;
const MAX_NOTE_CHARS: usize = 2000;
/// The thumbnail width in pixels, before the overlay's scale (`overlay.css` draws them at
/// this width: keep them equal).
const THUMB_WIDTH: u32 = 154;
/// The modal's decoded width when there is no window to measure (it decodes at the window's
/// width otherwise, never past the capture's own).
const LARGE_WIDTH: u32 = 1920;

#[derive(Debug, Clone)]
pub(super) enum RunsAction {
    Toggle,
    Close,
    Refresh,
    Select(usize),
    Pack,
    Replay,
    Open(usize),
    Shut,
    Previous,
    Next,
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
        Some(match name {
            "harness:runs" => Self::Toggle,
            "harness:runs-close" => Self::Close,
            "harness:runs-refresh" => Self::Refresh,
            "harness:runs-select" => Self::Select(index()?),
            "harness:runs-pack" => Self::Pack,
            "harness:runs-replay" => Self::Replay,
            "harness:runs-open" => Self::Open(index()?),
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

type ImageTask = Task<Option<Vec<u8>>>;
/// A decoded capture for the modal, with its size in pixels.
type LargeTask = Task<Option<(Vec<u8>, UVec2)>>;

struct CaptureView {
    path: PathBuf,
    label: String,
    thumb: Option<String>,
    task: Option<ImageTask>,
}

/// The capture shown in the modal.
struct Enlarged {
    index: usize,
    src: Option<String>,
    /// The decoded image's size in pixels, once decoded.
    size: Option<UVec2>,
    task: Option<LargeTask>,
}

/// The modal's root node (an [`OverlayRoot`], so closing the overlay takes it down).
#[derive(Component)]
pub(super) struct CaptureModal;

/// The modal's template node.
#[derive(Component)]
struct CaptureModalUi;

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
    captures_count: usize,
    enlarged: Option<Enlarged>,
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
}

impl RunsView {
    /// What the template is shown (tests read the view through it).
    #[cfg(test)]
    pub(super) fn context(&self) -> Value {
        context_value(self)
    }
}

/// What the capture modal's template is shown, if it is open (for tests).
#[cfg(test)]
pub(super) fn modal_context(world: &mut World) -> Option<Value> {
    let mut ui = world.query_filtered::<&TemplateContext, With<CaptureModalUi>>();
    let context = ui.iter(world).next()?;
    let mut out = serde_json::Map::new();
    for key in ["label", "position", "count", "src", "width", "height"] {
        let value = context
            .get(key)
            .and_then(|value| serde_json::to_value(value).ok())
            .unwrap_or(Value::Null);
        out.insert(key.to_owned(), value);
    }
    Some(Value::Object(out))
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<RunsView>()
        .add_systems(Update, (poll_runs, escape_closes_the_modal))
        .add_systems(
            PostUpdate,
            (update_context, update_modal_context)
                .before(bevy_markup::prelude::HtmlUiSystems::Render),
        );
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
        RunsAction::Open(index) => enlarge(world, index),
        RunsAction::Shut => shut_modal(world),
        RunsAction::Previous | RunsAction::Next => {
            let view = world.resource::<RunsView>();
            let (Some(enlarged), count) = (&view.enlarged, view.captures.len()) else {
                return;
            };
            let index = if matches!(action, RunsAction::Next) {
                (enlarged.index + 1) % count
            } else {
                (enlarged.index + count - 1) % count
            };
            enlarge(world, index);
        }
    }
}

fn open_view(world: &mut World) {
    let Some(paths) = world.get_resource::<RunPaths>().cloned() else {
        return;
    };
    let runs_dir = paths.dir.parent().map(Path::to_owned).unwrap_or_default();
    let entries = list_runs(&runs_dir, &paths.dir);
    let needs_build = world.resource::<RunsView>().build.is_none();
    {
        let mut view = world.resource_mut::<RunsView>();
        view.open = true;
        view.runs_dir = runs_dir;
        view.entries = entries;
        view.message = None;
        if needs_build && view.build_task.is_none() {
            view.build_task =
                Some(AsyncComputeTaskPool::get().spawn(async { crate::record::build_id().ok() }));
        }
    }
    {
        let mut overlay = world.resource_mut::<super::Overlay>();
        overlay.select_before_runs = std::mem::take(&mut overlay.select);
    }
    spawn_view(world);
    select(world, 0);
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
    shut_modal(world);
    on_overlay_closed(world);
    let mut overlay = world.resource_mut::<super::Overlay>();
    overlay.select = std::mem::take(&mut overlay.select_before_runs);
}

/// The overlay closed, with the view's nodes: forget the selection and its images. A pack
/// in progress carries on.
pub(super) fn on_overlay_closed(world: &mut World) {
    let assets = {
        let mut view = world.resource_mut::<RunsView>();
        view.open = false;
        view.selected = None;
        view.captures.clear();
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
                top: scale.px(12.0),
                bottom: scale.px(12.0),
                left: scale.px(12.0),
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
    let entries = list_runs(&world.resource::<RunsView>().runs_dir, &paths.dir);
    let index = selected_dir
        .and_then(|dir| entries.iter().position(|entry| entry.dir == dir))
        .unwrap_or(0);
    world.resource_mut::<RunsView>().entries = entries;
    select(world, index);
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
                let label = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let file = path.clone();
                CaptureView {
                    task: Some(pool.spawn(async move { scaled_png(&file, thumb_width) })),
                    path,
                    label,
                    thumb: None,
                }
            })
            .collect();
        std::mem::take(&mut view.assets)
    };
    remove_assets(world, &old_assets);
    shut_modal(world);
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
    let Ok(file) = std::fs::File::open(dir.join("notes.jsonl")) else {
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
            notes.push(json!({
                "frame": note["frame"],
                "author": note["author"],
                "press": note["kind"] == "press",
                "text": breakable(&text),
            }));
        }
    }
    (notes, count)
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

/// A capture decoded and scaled to `width` (never up), as PNG bytes; `None` if it can't be
/// read.
fn scaled_png(path: &Path, width: u32) -> Option<Vec<u8>> {
    let image = image::open(path).ok()?;
    let width = width.min(image.width()).max(1);
    let height =
        ((image.height() as u64 * width as u64) / image.width().max(1) as u64).max(1) as u32;
    let small = image.thumbnail_exact(width, height);
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// A capture decoded and scaled to `width` (never up), as PNG bytes, with its size.
fn scaled_png_sized(path: &Path, width: u32) -> Option<(Vec<u8>, UVec2)> {
    let png = scaled_png(path, width)?;
    let size = image::load_from_memory(&png).ok()?;
    Some((png, UVec2::new(size.width(), size.height())))
}

/// Opens capture `index` of the selected run in the modal (spawning it if it isn't open).
fn enlarge(world: &mut World, index: usize) {
    let width = world
        .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
        .iter(world)
        .next()
        .map_or(LARGE_WIDTH, |window| window.physical_width().max(1));
    {
        let mut view = world.resource_mut::<RunsView>();
        let Some(capture) = view.captures.get(index) else {
            return;
        };
        let file = capture.path.clone();
        view.enlarged = Some(Enlarged {
            index,
            src: None,
            size: None,
            task: Some(
                AsyncComputeTaskPool::get().spawn(async move { scaled_png_sized(&file, width) }),
            ),
        });
    }
    if world
        .query_filtered::<(), With<CaptureModal>>()
        .iter(world)
        .next()
        .is_none()
    {
        spawn_modal(world);
    }
}

/// The modal: the whole window, dimmed, above the Runs view.
fn spawn_modal(world: &mut World) {
    let assets = world.resource::<AssetServer>().clone();
    let scale = *world.resource::<OverlayScale>();
    world
        .spawn((
            OverlayRoot,
            CaptureModal,
            HarnessUi,
            GlobalZIndex(i32::MAX - 6),
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.88)),
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                bottom: Val::Px(0.0),
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                padding: UiRect::all(scale.px(MODAL_PADDING)),
                flex_direction: FlexDirection::Column,
                ..default()
            },
        ))
        .with_children(|root| {
            root.spawn((
                CaptureModalUi,
                HarnessUi,
                HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/capture.html")),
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

/// The modal's padding, before the overlay's scale.
const MODAL_PADDING: f32 = 16.0;

/// Closes the modal, if it is open.
fn shut_modal(world: &mut World) {
    world.resource_mut::<RunsView>().enlarged = None;
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<CaptureModal>>()
        .iter(world)
        .collect();
    for root in roots {
        world.entity_mut(root).despawn();
    }
}

/// Esc closes the modal (the overlay's input isolation empties `ButtonInput`, not messages).
fn escape_closes_the_modal(
    mut keys: MessageReader<bevy::input::keyboard::KeyboardInput>,
    view: Res<RunsView>,
    mut overlay: ResMut<super::Overlay>,
) {
    let escape = keys.read().any(|key| {
        key.key_code == KeyCode::Escape && key.state == bevy::input::ButtonState::Pressed
    });
    if escape && view.enlarged.is_some() {
        overlay.actions.push(super::Action::Runs(RunsAction::Shut));
    }
}

/// The size the modal draws an image of `image` pixels at, in logical pixels: as large as
/// fits in `room` (the window less the modal's padding and bar), keeping its aspect.
pub(super) fn fit(image: UVec2, room: Vec2) -> Vec2 {
    let image = image.as_vec2().max(Vec2::ONE);
    let factor = (room.x / image.x).min(room.y / image.y).max(0.0);
    (image * factor).floor()
}

/// The modal's values. The capture is fitted to the room its area (`#capture-image`, the
/// window less the modal's padding, bar and hint) has once laid out — measured, not
/// estimated: an estimate of the bar's height left the capture a third smaller than the
/// room at `--overlay-scale 2`. Until the area is measured the capture isn't shown.
fn update_modal_context(
    view: Res<RunsView>,
    areas: Query<(&bevy_markup::prelude::HtmlElement, &ComputedNode), With<HarnessUi>>,
    mut ui: Query<&mut TemplateContext, With<CaptureModalUi>>,
) {
    let (Ok(mut context), Some(enlarged)) = (ui.single_mut(), &view.enlarged) else {
        return;
    };
    let room = areas
        .iter()
        .find(|(element, _)| element.id.as_deref() == Some("capture-image"))
        .map(|(_, node)| node.size() * node.inverse_scale_factor())
        .filter(|room| room.x > 0.0 && room.y > 0.0);
    let shown = enlarged.size.zip(room).map(|(size, room)| fit(size, room));
    let value = json!({
        "label": view.captures.get(enlarged.index).map(|c| breakable(&c.label)),
        "position": enlarged.index + 1,
        "count": view.captures.len(),
        "more": view.captures.len() > 1,
        "src": enlarged.src.as_ref().filter(|_| shown.is_some()),
        "width": shown.map(|s| s.x),
        "height": shown.map(|s| s.y),
    });
    let next = TemplateContext::from_serialize(&value);
    if context.0 != next.0 {
        *context = next;
    }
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
        format!("Packing {}…", folder_name(&entry.dir))
    });
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Why the selected run can't be replayed now, or `None` when it can.
fn replay_blocker(view: &RunsView, entry: &RunEntry) -> Option<String> {
    let Some(recording) = entry.recording() else {
        return Some("Not recorded: start the game with --record to replay a run.".to_owned());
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
/// flags (port, rendering, scale), without `--record` and any `--replay <dir>`, plus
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
            "--record" => {}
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
fn poll_runs(mut view: ResMut<RunsView>, registry: Option<Res<EmbeddedAssetRegistry>>) {
    if let Some(task) = view.build_task.as_mut()
        && let Some(build) = block_on(future::poll_once(task))
    {
        view.build = build;
        view.build_task = None;
    }
    if let Some(job) = &view.pack
        && let Some(result) = job.result()
    {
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
            && let Some(png) = block_on(future::poll_once(task))
        {
            capture.task = None;
            if let Some(png) = png {
                let name = format!("runs/{generation}/{index}.png");
                let path = format!("bevy_mcp_harness/overlay/{name}");
                registry.insert_asset(PathBuf::from(&path), Path::new(&path), png);
                capture.thumb = Some(name);
                written.push(PathBuf::from(path));
            }
        }
    }
    if let Some(enlarged) = view.enlarged.as_mut()
        && let Some(task) = enlarged.task.as_mut()
        && let Some(decoded) = block_on(future::poll_once(task))
    {
        enlarged.task = None;
        if let Some((png, size)) = decoded {
            let name = format!("runs/{generation}/large-{}.png", enlarged.index);
            let path = format!("bevy_mcp_harness/overlay/{name}");
            registry.insert_asset(PathBuf::from(&path), Path::new(&path), png);
            enlarged.src = Some(name);
            enlarged.size = Some(size);
            written.push(PathBuf::from(path));
        }
    }
    view.assets.extend(written);
}

/// The template's values, written when they change.
fn update_context(
    view: Res<RunsView>,
    scrollbars: Res<super::scroll::Scrollbars>,
    mut ui: Query<&mut TemplateContext, With<RunsUi>>,
) {
    let Ok(mut context) = ui.single_mut() else {
        return;
    };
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
            if let Some(log) = s.log
                && log.errors > 0
            {
                counts.push(format!("{} errors", log.errors));
            }
            if s.recorded {
                counts.push("recorded".to_owned());
            }
            if entry.packed {
                counts.push("packed".to_owned());
            }
            json!({
                "index": index,
                "selected": view.selected == Some(index),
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
            let log = s
                .log
                .map(|log| format!("log: {} warnings, {} errors", log.warnings, log.errors));
            let packing = view.pack.as_ref().filter(|job| job.dir == entry.dir);
            let pack_label = match packing {
                Some(job) => format!("Packing {:.0} %", job.progress() * 100.0),
                None if entry.packed => "Pack again".to_owned(),
                None => "Pack".to_owned(),
            };
            let pack_hint = if entry.packed {
                Some(breakable(&format!(
                    "Packed: {}",
                    crate::run::pack::archive_path(&entry.dir).display()
                )))
            } else if entry.current {
                Some("This run can be packed after the game exits.".to_owned())
            } else {
                None
            };
            json!({
                "name": breakable(&folder_name(&entry.dir)),
                "dir": breakable(&entry.dir.display().to_string()),
                "app": breakable(entry.record["app_name"].as_str().unwrap_or("?")),
                "started": started_text(entry.started_ms()),
                "duration": duration_of(entry),
                "frames": entry.record["frames"].as_u64().map_or("?".to_owned(), |f| f.to_string()),
                "end": end,
                "end_class": end_class,
                "calls": calls,
                "log": log,
                "pack_label": pack_label,
                "pack_hint": pack_hint,
                "replay_hint": replay_blocker(view, entry).map(|hint| breakable(&hint)),
                "notes_count": view.notes_count,
                "notes": view.notes,
                "captures_count": view.captures_count,
                "captures_more": view.captures_count.saturating_sub(view.captures.len()),
                "captures": view.captures.iter().enumerate().map(|(index, capture)| json!({
                    "index": index,
                    "label": breakable(&capture.label),
                    "thumb": capture.thumb,
                })).collect::<Vec<_>>(),
            })
        });
    json!({
        "dir": breakable(&view.runs_dir.display().to_string()),
        "count": match view.entries.len() {
            1 => "1 run".to_owned(),
            n => format!("{n} runs"),
        },
        "runs": runs,
        "detail": detail,
        "message": view.message.as_deref().map(breakable),
    })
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

    /// The modal's capture is as large as the room allows, at the capture's aspect: limited
    /// by the height for a wide room, by the width for a tall one, and scaled up when small.
    #[test]
    fn a_capture_fits_the_modal_keeping_its_aspect() {
        assert_eq!(
            fit(UVec2::new(1280, 800), Vec2::new(1248.0, 672.0)),
            Vec2::new(1075.0, 672.0)
        );
        assert_eq!(
            fit(UVec2::new(1280, 800), Vec2::new(600.0, 2000.0)),
            Vec2::new(600.0, 375.0)
        );
        assert_eq!(
            fit(UVec2::new(320, 200), Vec2::new(1280.0, 800.0)),
            Vec2::new(1280.0, 800.0)
        );
        assert_eq!(fit(UVec2::new(0, 0), Vec2::new(-5.0, 100.0)), Vec2::ZERO);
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
