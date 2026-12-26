//! The capture modal: a run's capture over the whole window, as large as it fits, where a
//! person picks what the capture shows and writes a note about it after the fact.
//!
//! The capture is decoded off the main thread at the window's width, with its sidecar (the
//! capture's own frame record: `entities` with their screen boxes and depths, `ui` rects).
//! It is drawn as an `ImageNode` the harness sizes ([`fit`]) under the bar (`capture.html`:
//! its name, Name…/Rename…, Previous / Next, Close), beside the side panel
//! (`capture_note.html`: what is picked, Write a note…, and the capture's notes, rendered,
//! scrolling) — under the capture in a portrait window. A click on the image picks from the
//! sidecar ([`candidates`]): the UI nodes and entities whose box holds the point, UI first
//! (it is drawn on top), each smallest first — a box is the screen bounds of a shape, so a
//! barrel's box sits inside the wall's behind it. A click again at the same spot takes the
//! next one; Shift+click adds or removes. The picks are outlined in yellow, entities other
//! notes on the capture are about in blue, links being picked and an entity whose link was
//! clicked in a note in orange: marks are children of the image placed in percent of it, so
//! they need no measuring. Write a note… opens the note editor (`super::super::dialogs`);
//! the note (`game/note` with `capture`, `picked` and `at`) goes to that run's notes file.
//! The editor's Link… hands the clicks to link mode: what is picked there becomes
//! `[label](entity:<id>)` links in the note. A click beside the image, Close or Esc closes
//! the modal.
//!
//! **Zoom.** Ctrl+wheel over the capture zooms at the pointer ([`zoom_at`]: the capture's point
//! under it stays, as far as the image can move), from fitted to [`MAX_ZOOM`]; zoomed, the
//! wheel moves it (Shift+wheel across) and so does a right- or middle-button drag (the left
//! button picks); Ctrl+0 fits it again; another capture opens fitted. The image is placed
//! absolutely in its room ([`size_image`]), centered and moved by the pan, never past its edges
//! ([`clamp_pan`]). The marks are its children in percent and a click maps through its rect, so
//! picking and outlines work at any zoom.
//!
//! **Pixel-exact picking.** A Capture taken with an ids view (`human-ids`, `crate::ids`) gives
//! every pixel's entity, for every view of that Capture (they show the same paused frame): the
//! modal uses the opened capture if it is the ids view, else the ids view among the rest of its
//! Capture — before it back to the plain view, after it up to the next plain one ([`ids_for`]).
//! A
//! click then picks what is drawn under the pointer first — the box candidates follow, for
//! what is behind it — a click on nothing drawn picks nothing, and an unidentified pixel
//! falls back to the boxes. Picks with pixels are outlined along their shape (an RGBA image
//! over the capture, [`crate::ids::outlines`]), not their box, and a single pick says how many
//! pixels of it the capture shows. Outlines are drawn at the image's size on screen (zoomed
//! too, within [`MAX_OUTLINE_PIXELS`]), so they keep their width; zoomed past the decoded size,
//! the capture is decoded again at its own ([`sharpen`]), and shown over two screen pixels a
//! pixel it is sampled nearest.
//!
//! **The hierarchy** (review_0003 C03, F01). Captures record the trees of what they show
//! (`hierarchy`, `crate::components::capture_hierarchy`); [`super::hierarchy::Tree`] reads it,
//! or pieces it from an older sidecar's `components` ancestors. An entity without a name is
//! called after the named one it is part of (`goblin_1 › mesh 8v0`), else by its index and
//! generation. The side panel's outliner lists every tree of the capture, as Blender's does —
//! with nothing picked too, to pick from it rather than hunt in the image — the way to the
//! last pick opened, the rest folded (+/−), ↑ ↓ walking the rows; a click on a row picks its
//! entity (a model's named root has no box of its own: its parts do), the pointer on a row
//! outlines its entity cyan in the capture. The rest of a pick's tree is outlined thinner in
//! a desaturated yellow, so a part shows as part of a whole. The field above the outliner
//! searches the capture's entities fuzzily (`search.rs`): the outliner then shows the
//! matches in their trees, best first. A right click on the capture deselects.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use bevy::asset::RenderAssetUsages;
use bevy::input::keyboard::Key;
use bevy::picking::events::PointerPress;
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bevy_markup::prelude::{HtmlElement, HtmlStylesheet, HtmlUi, TemplateContext};
use serde_json::{Value, json};

use super::hierarchy::{Tree, entity_text};
use super::search::SearchIndex;
use super::{RunsAction, RunsView, breakable};
use crate::brp::HarnessUi;
use crate::overlay::{OverlayRoot, OverlayScale, STYLESHEET};

/// The modal's decoded width when there is no window to measure (it decodes at the window's
/// width otherwise, never past the capture's own).
const LARGE_WIDTH: u32 = 1920;
/// The modal's padding, before the overlay's scale.
const MODAL_PADDING: f32 = 16.0;
/// A click within this many capture pixels of the last one takes the next candidate there.
const SAME_SPOT: f32 = 4.0;
/// The most notes about the capture the modal lists (the run's detail has them all).
const MAX_LISTED: usize = 8;
/// The largest sidecar read.
const MAX_SIDECAR_BYTES: u64 = 16 << 20;

/// The capture shown in the modal.
pub(super) struct Enlarged {
    pub(super) index: usize,
    loaded: Option<Loaded>,
    task: Option<Task<Option<Decoded>>>,
    /// What the person picked, in order: what the next note is about.
    pub(super) picked: Vec<Pick>,
    /// Link mode (the editor's Link…): clicks pick what to link instead.
    linking: bool,
    links: Vec<Pick>,
    /// The last click, in capture pixels, and how many candidates it had.
    at: Option<Vec2>,
    here: usize,
    cycle: usize,
    /// The view: 1 fits the capture to the room (up to [`MAX_ZOOM`]), and how far the image's
    /// center is from the room's, in logical px (kept within the image's edges).
    zoom: f32,
    pan: Vec2,
    /// The outliner's rows opened and closed by hand, and the entity whose row the pointer is
    /// over (outlined in the capture).
    open: BTreeSet<u64>,
    closed: BTreeSet<u64>,
    hovered: Option<u64>,
    /// The outliner's keyboard cursor: the row ↑ ↓ walk to, which Enter picks alone and
    /// Shift+Enter adds or removes (`select_cursor`); `None` walks from the last pick. A pick
    /// from the outliner moves it there; one in the capture clears it.
    cursor: Option<u64>,
    /// The filter field's text, the entities it finds (`None`: no filter) and whether they
    /// were found in the capture loaded now; whether the field had the focus before this
    /// frame's keys ([`filter_keys`]).
    filter: String,
    matches: Option<BTreeMap<u64, u32>>,
    searched: bool,
    pub(super) filter_focused: bool,
    /// The gesture help is open (the bar's `?`).
    pub(super) help: bool,
    /// How far the pointer moved since the last right or middle press on the capture: a right
    /// click that didn't drag (pan) deselects ([`right_click_capture`]).
    moved: f32,
    /// The selection whose outliner row was last scrolled into view ([`reveal_selection`]).
    revealed: Option<u64>,
    /// The capture decoded at its own size, for a zoom past the decoded one (review_0003 C05,
    /// F03), and whether it replaced it; whether the image samples its nearest pixel.
    sharp: Option<Task<Option<Image>>>,
    sharpened: bool,
    nearest: bool,
}

/// Tab / Shift+Tab: the Capture's next or previous view (as its tabs list them), round.
pub(super) fn step_view(world: &mut World, step: i32) {
    let next = {
        let view = world.resource::<RunsView>();
        let Some(enlarged) = view.enlarged.as_ref() else {
            return;
        };
        let group = view.groups.get(enlarged.index).copied();
        let members: Vec<usize> = (0..view.captures.len())
            .filter(|&i| group.is_some() && view.groups.get(i).copied() == group)
            .collect();
        let Some(at) = members.iter().position(|&i| i == enlarged.index) else {
            return;
        };
        if members.len() < 2 {
            return;
        }
        let count = members.len() as i32;
        members[(at as i32 + step).rem_euclid(count) as usize]
    };
    switch_view(world, next);
}

/// The gesture help behind the side panel's `?` (review U8: one line was too long for the
/// panel), with the person's keys (`key`: `Bindings::labels`); a line about an action without
/// a key is left out.
fn help_lines(exact: bool, key: &Value) -> Vec<String> {
    let k = |id: &str| key[id].as_str().unwrap_or_default().to_owned();
    let both = |a: &str, b: &str| match (k(a), k(b)) {
        (a, b) if a.is_empty() && b.is_empty() => None,
        (a, b) if b.is_empty() => Some(a),
        (a, b) if a.is_empty() => Some(b),
        (a, b) => Some(format!("{a} / {b}")),
    };
    let mut lines = vec![
        if exact {
            "Click picks exactly what is drawn; again at the same spot: what is behind it."
        } else {
            "Click picks what is there; again at the same spot: the one behind it."
        }
        .to_owned(),
        "Shift+click adds or removes a pick. Right-click clears the picks.".to_owned(),
        match k("fit").as_str() {
            "" => "Ctrl+wheel zooms at the pointer.".to_owned(),
            fit => format!("Ctrl+wheel zooms at the pointer; {fit} fits the capture again."),
        },
        "Zoomed: the wheel, or a right or middle drag, moves the capture (Shift+wheel: across)."
            .to_owned(),
    ];
    if let Some(keys) = both("previous_capture", "next_capture") {
        lines.push(format!(
            "{keys}: the previous or next Capture, in the view shown."
        ));
    }
    if !k("caption").is_empty() {
        lines.push(format!("{} captions the Capture.", k("caption")));
    }
    if let Some(keys) = both("next_view", "previous_view") {
        lines.push(format!(
            "{keys}: the Capture's next or previous view (plain, ids, depth, …)."
        ));
    }
    lines.push(match k("raw_depth").as_str() {
        "" => "Depth is shown with its contrast stretched (nearer is still brighter; the file \
               is unchanged)."
            .to_owned(),
        raw => format!(
            "Depth is shown with its contrast stretched (nearer is still brighter; the file is \
             unchanged); {raw} shows it raw."
        ),
    });
    if let Some(keys) = both("hierarchy_up", "hierarchy_down") {
        lines.push(format!(
            "{keys} walk the hierarchy (while searching, its matches). Shift+click a row adds it."
        ));
    }
    let (select, toggle) = (k("hierarchy_select"), k("hierarchy_toggle"));
    if !select.is_empty() || !toggle.is_empty() {
        let mut line = String::new();
        if !select.is_empty() {
            line.push_str(&format!("{select} picks the row walked to alone"));
        }
        if !toggle.is_empty() {
            line.push_str(&format!(
                "{}{toggle} adds it or removes it",
                if line.is_empty() { "" } else { ", " }
            ));
        }
        lines.push(format!(
            "{line} (searching: the best match without a walk)."
        ));
    }
    lines.push(match k("search").as_str() {
        "" => "Esc leaves the search.".to_owned(),
        search => format!("{search} searches; Esc or Enter leaves the search."),
    });
    lines.push(
        "Esc closes this help, then the capture. Keys… in the panel rebinds them.".to_owned(),
    );
    lines
}

/// The closest zoom (× the fitted size), and each wheel notch's factor.
const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;
/// Wheel pixels (a trackpad's) per zoom step.
const PIXELS_PER_STEP: f32 = 50.0;

struct Decoded {
    image: Image,
    capture_size: UVec2,
    sidecar: Option<Value>,
    ids: Option<IdsMap>,
    tree: Tree,
    index: SearchIndex,
    depth: bool,
}

struct Loaded {
    /// The capture's own size in pixels (the sidecar's space).
    capture_size: UVec2,
    /// The decoded image's size (the outlines are drawn at it).
    shown: UVec2,
    sidecar: Option<Value>,
    ids: Option<IdsMap>,
    /// The entity hierarchy (the sidecar's `hierarchy`, else pieced from older tables).
    tree: Tree,
    /// What the filter field searches (`search.rs`).
    index: SearchIndex,
    /// A depth view ([`crate::ids::is_depth_capture`]): shown contrast-stretched unless raw.
    depth: bool,
}

/// The rows of the ids capture taken with the opened one, and its table.
struct IdsMap {
    values: Vec<u16>,
    size: UVec2,
    /// Row `v - 1`: `(entity, pixels)`; `None` for a row nothing of is drawn.
    rows: Vec<Option<(u64, u64)>>,
}

impl IdsMap {
    /// The ids capture at `path`, with its sidecar's `ids` table.
    fn load(path: &Path, sidecar: &Value) -> Option<Self> {
        let (values, [width, height]) = crate::ids::decode_png(&std::fs::read(path).ok()?)?;
        let rows = sidecar["ids"]["rows"]
            .as_array()?
            .iter()
            .map(|row| Some((row["entity"].as_u64()?, row["pixels"].as_u64().unwrap_or(0))))
            .collect();
        Some(Self {
            values,
            size: UVec2::new(width, height),
            rows,
        })
    }

    /// The row index under `at` (capture pixels of a `capture`-sized capture).
    fn at(&self, at: Vec2, capture: UVec2) -> Option<u16> {
        let p = (at / capture.max(UVec2::ONE).as_vec2() * self.size.as_vec2()).floor();
        if p.x < 0.0 || p.y < 0.0 || p.x >= self.size.x as f32 || p.y >= self.size.y as f32 {
            return None;
        }
        self.values
            .get(p.y as usize * self.size.x as usize + p.x as usize)
            .copied()
    }

    fn entity(&self, index: u16) -> Option<u64> {
        let row = self.rows.get(usize::from(index).checked_sub(1)?)?;
        row.map(|(entity, _)| entity)
    }

    fn index_of(&self, entity: u64) -> Option<u16> {
        let i = self
            .rows
            .iter()
            .position(|row| row.is_some_and(|(e, _)| e == entity))?;
        u16::try_from(i + 1).ok()
    }

    fn pixels(&self, entity: u64) -> Option<u64> {
        self.rows
            .iter()
            .flatten()
            .find(|(e, _)| *e == entity)
            .map(|(_, n)| *n)
    }
}

/// The ids capture of the same Capture as `path`: `path` itself if it is one, else one among
/// its neighbours. A Capture's files follow each other, plain first (plain, ids, depth,
/// normals, wireframe, physics: the overlay's `capture_views`), so for a view after the ids
/// one it is *behind* it: `preceding` (the captures taken before it, nearest first) is searched
/// back to the Capture's plain view, then `following` (taken after it, oldest first) up to the
/// next Capture's plain view. Every view of a Capture shows the same paused frame from the same
/// camera, so the ids pixels are exact for each of them.
fn ids_for(
    path: &Path,
    sidecar: Option<&Value>,
    preceding: &[PathBuf],
    following: &[PathBuf],
) -> Option<IdsMap> {
    let kind = sidecar.and_then(|sidecar| sidecar["debug_view"].as_str());
    if let (Some("ids"), Some(sidecar)) = (kind, sidecar) {
        return IdsMap::load(path, sidecar);
    }
    // Not the plain view: the Capture began before it.
    if kind != Some("plain") {
        for previous in preceding {
            let Some(sidecar) = read_sidecar(previous) else {
                break;
            };
            match sidecar["debug_view"].as_str() {
                Some("ids") => return IdsMap::load(previous, &sidecar),
                Some("plain") | None => break,
                Some(_) => {}
            }
        }
    }
    for next in following {
        let sidecar = read_sidecar(next)?;
        match sidecar["debug_view"].as_str()? {
            "ids" => return IdsMap::load(next, &sidecar),
            "plain" => return None,
            _ => {}
        }
    }
    None
}

/// A UI node or an entity in the capture, from its sidecar.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pick {
    pub(super) entity: u64,
    pub(super) label: String,
    /// Its box in capture pixels.
    pub(super) rect: Rect,
}

/// The modal's root node (an [`OverlayRoot`], so closing the overlay takes it down).
#[derive(Component)]
pub(in crate::overlay) struct CaptureModal;

/// The bar's template node.
#[derive(Component)]
struct ModalBar;

/// The note box's template node.
#[derive(Component)]
pub(in crate::overlay) struct ModalNote;

/// The room the capture is fitted to (a click on it, beside the image, closes).
#[derive(Component)]
struct CaptureArea;

/// The row of the capture's area and the side panel (a column in a portrait window).
#[derive(Component)]
struct ModalBody;

/// The capture itself; its children are the marks.
#[derive(Component)]
pub(in crate::overlay) struct CaptureImage;

/// How a mark is drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mark {
    /// What another note on the capture is about.
    Noted,
    Picked,
    /// Being picked to link.
    Link,
    /// The rest of a pick's entity tree.
    Tree,
    /// The outliner row under the pointer.
    Hovered,
}

/// The marks drawn on the image: boxes (in percent of it) and, with an ids view, shapes by
/// row index.
#[derive(Component, Default, PartialEq)]
struct Marks(Vec<(Rect, Mark)>, Vec<(u16, Mark)>, UVec2);

/// The most entities of a pick's tree outlined, and the most pixels an outline image has
/// (a zoomed capture's is drawn at its size on screen, scaled down past this).
const MAX_TREE_MARKS: usize = 1024;
const MAX_OUTLINE_PIXELS: u32 = 4096 * 2304;

/// A pick's outline width in logical pixels, before the overlay's scale (a noted entity's is
/// one less, a link's one more), and the dark halo on each side of it.
const OUTLINE_WIDTH: f32 = 3.0;
const OUTLINE_HALO_WIDTH: f32 = 2.0;

/// The side panel's width, before the overlay's scale.
const SIDE_WIDTH: f32 = 380.0;

pub(super) fn install(app: &mut App) {
    app.add_systems(
        Update,
        (
            poll_modal,
            sharpen,
            read_filter,
            escape_closes_the_modal,
            reveal_selection,
            note_filter_focus,
        )
            .chain(),
    )
    .add_systems(
        PostUpdate,
        lay_out_modal.before(bevy::ui::UiSystems::Layout),
    )
    .add_systems(
        PostUpdate,
        (
            size_image.before(bevy::ui::UiSystems::Layout),
            (update_contexts, update_marks).before(bevy_markup::prelude::HtmlUiSystems::Render),
        ),
    )
    .add_observer(press_capture)
    .add_observer(wheel_capture)
    .add_observer(drag_capture)
    .add_observer(right_click_capture);
}

/// A capture decoded and scaled to `width` (never up), its own size, its sidecar and the ids
/// view of its Capture (see [`ids_for`]).
fn decode(
    path: &Path,
    width: u32,
    preceding: &[PathBuf],
    following: &[PathBuf],
    raw_depth: bool,
) -> Option<Decoded> {
    let image = crate::ids::open_for_display(path, raw_depth)?;
    let own = UVec2::new(image.width(), image.height());
    let width = width.min(own.x).max(1);
    let height = ((own.y as u64 * width as u64) / own.x.max(1) as u64).max(1) as u32;
    let scaled = image.thumbnail_exact(width, height);
    let sidecar = read_sidecar(path);
    let capture_size = sidecar
        .as_ref()
        .and_then(|sidecar| {
            let size = sidecar["alignment"]["capture_size"].as_array()?;
            Some(UVec2::new(
                u32::try_from(size.first()?.as_u64()?).ok()?,
                u32::try_from(size.get(1)?.as_u64()?).ok()?,
            ))
        })
        .filter(|size| size.x > 0 && size.y > 0)
        .unwrap_or(own);
    let ids = ids_for(path, sidecar.as_ref(), preceding, following);
    let tree = sidecar.as_ref().map(Tree::from_sidecar).unwrap_or_default();
    let index = SearchIndex::build(&tree, sidecar.as_ref());
    Some(Decoded {
        image: Image::from_dynamic(scaled, true, RenderAssetUsages::default()),
        capture_size,
        sidecar,
        ids,
        tree,
        index,
        depth: crate::ids::is_depth_capture(path),
    })
}

fn read_sidecar(capture: &Path) -> Option<Value> {
    let path = capture.with_extension("json");
    if std::fs::metadata(&path).ok()?.len() > MAX_SIDECAR_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// A `[x, y, w, h]` box.
fn rect_of(value: &Value) -> Option<Rect> {
    let v: Vec<f32> = value
        .as_array()?
        .iter()
        .map(|n| n.as_f64().map(|n| n as f32))
        .collect::<Option<_>>()?;
    let [x, y, w, h] = v[..] else { return None };
    (w > 0.0 && h > 0.0 && [x, y, w, h].iter().all(|n| n.is_finite()))
        .then(|| Rect::new(x, y, x + w, y + h))
}

/// What a sidecar row is called: its name, else its text, else its id (`entity 12v3`).
pub(super) fn label_of(row: &Value) -> String {
    row_text(row).unwrap_or_else(|| {
        format!(
            "entity {}",
            entity_text(row["entity"].as_u64().unwrap_or(0))
        )
    })
}

/// A row's own name, else its text (shortened, quoted).
fn row_text(row: &Value) -> Option<String> {
    if let Some(name) = row["name"].as_str().filter(|name| !name.is_empty()) {
        return Some(name.to_owned());
    }
    let text = row["text"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())?;
    let mut short: String = text.chars().take(24).collect();
    if text.chars().count() > 24 {
        short.push('…');
    }
    Some(format!("“{short}”"))
}

/// What the modal calls an entity: its row's name or text, else after the named entity it is
/// part of (`goblin_1 › mesh 8v0`, review_0003 C03).
fn label_in(loaded: &Loaded, entity: u64) -> String {
    let row = loaded
        .sidecar
        .as_ref()
        .and_then(|sidecar| crate::record::sidecar_row(sidecar, entity));
    loaded.tree.label(entity, row.as_ref().and_then(row_text))
}

/// What a click at `at` (capture pixels) can pick from `sidecar`: the UI nodes whose rect
/// holds it, then the entities whose screen box does, each smallest first. UI nodes without
/// text or a name (layout containers) and boxes covering most of the capture (a root node,
/// the ground) are left out: they would hold every click.
pub(super) fn candidates(sidecar: &Value, capture_size: UVec2, at: Vec2) -> Vec<Pick> {
    let whole = capture_size.as_vec2();
    let big = whole.x * whole.y * 0.9;
    let area = |rect: &Rect| rect.width() * rect.height();
    let mut out = Vec::new();
    for (table, key) in [("ui", "rect"), ("entities", "bounding_box")] {
        let mut hits: Vec<Pick> = sidecar[table]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| table == "entities" || row["text"].is_string() || row["name"].is_string())
            .filter_map(|row| {
                let rect = rect_of(&row[key])?;
                let entity = row["entity"].as_u64()?;
                (rect.contains(at) && area(&rect) < big).then(|| Pick {
                    entity,
                    label: label_of(row),
                    rect,
                })
            })
            .collect();
        hits.sort_by(|a, b| area(&a.rect).total_cmp(&area(&b.rect)));
        out.extend(hits);
    }
    out
}

/// What a click at `at` picks from: with an ids view, what is drawn there first, then the box
/// candidates behind it — nothing where nothing is drawn, the boxes alone on an unidentified
/// pixel; without one, the boxes ([`candidates`]).
fn picks_at(loaded: &Loaded, at: Vec2) -> Vec<Pick> {
    let Some(sidecar) = &loaded.sidecar else {
        return Vec::new();
    };
    let mut boxes = candidates(sidecar, loaded.capture_size, at);
    for pick in &mut boxes {
        pick.label = label_in(loaded, pick.entity);
    }
    let Some(ids) = &loaded.ids else {
        return boxes;
    };
    match ids.at(at, loaded.capture_size) {
        None | Some(crate::ids::UNIDENTIFIED) => boxes,
        Some(0) => Vec::new(),
        Some(index) => {
            let Some(entity) = ids.entity(index) else {
                return boxes;
            };
            let row = crate::record::sidecar_row(sidecar, entity);
            let rect = row
                .as_ref()
                .and_then(|row| rect_of(&row["bounding_box"]).or_else(|| rect_of(&row["rect"])))
                .unwrap_or(Rect::from_center_size(at, Vec2::ONE));
            let first = Pick {
                entity,
                label: label_in(loaded, entity),
                rect,
            };
            std::iter::once(first.clone())
                .chain(boxes.into_iter().filter(|pick| pick.entity != first.entity))
                .collect()
        }
    }
}

/// Opens capture `index` of the selected run in the modal (spawning it if it isn't open).
/// Another view of the same Capture, from the modal's tabs: the same frame, so the picks, the
/// zoom and the pan stay. Another Capture is opened afresh.
pub(super) fn switch_view(world: &mut World, index: usize) {
    let kept = {
        let view = world.resource::<RunsView>();
        view.enlarged.as_ref().and_then(|enlarged| {
            (view.groups.get(enlarged.index) == view.groups.get(index)).then(|| {
                (
                    enlarged.picked.clone(),
                    enlarged.linking,
                    enlarged.links.clone(),
                    enlarged.zoom,
                    enlarged.pan,
                    (enlarged.open.clone(), enlarged.closed.clone()),
                )
            })
        })
    };
    enlarge(world, index);
    if let Some((picked, linking, links, zoom, pan, (open, closed))) = kept
        && let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut()
    {
        enlarged.open = open;
        enlarged.closed = closed;
        enlarged.picked = picked;
        enlarged.linking = linking;
        enlarged.links = links;
        enlarged.zoom = zoom;
        enlarged.pan = pan;
    }
}

pub(super) fn enlarge(world: &mut World, index: usize) {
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
        // The rest of its Capture, if it was taken with others: those before it (nearest
        // first) and after it (oldest first).
        let preceding: Vec<PathBuf> = view.captures[..index]
            .iter()
            .rev()
            .take(MAX_VIEWS)
            .map(|capture| capture.path.clone())
            .collect();
        let following: Vec<PathBuf> = view
            .captures
            .iter()
            .skip(index + 1)
            .take(MAX_VIEWS)
            .map(|capture| capture.path.clone())
            .collect();
        let raw_depth = view.raw_depth;
        view.enlarged = Some(Enlarged {
            index,
            loaded: None,
            task: Some(
                AsyncComputeTaskPool::get()
                    .spawn(async move { decode(&file, width, &preceding, &following, raw_depth) }),
            ),
            picked: Vec::new(),
            linking: false,
            links: Vec::new(),
            at: None,
            here: 0,
            cycle: 0,
            zoom: 1.0,
            pan: Vec2::ZERO,
            open: BTreeSet::new(),
            closed: BTreeSet::new(),
            hovered: None,
            cursor: None,
            revealed: None,
            moved: 0.0,
            help: false,
            filter: String::new(),
            matches: None,
            searched: false,
            filter_focused: false,
            sharp: None,
            sharpened: false,
            nearest: false,
        });
    }
    // The image shown stays until the next one is decoded (`poll_modal` replaces it): taken
    // down at once, each step to another capture flashed an empty modal.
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
    let template = |path: &str, node: Node| {
        (
            HarnessUi,
            HtmlUi::new(assets.load(format!("embedded://bevy_mcp_harness/overlay/{path}"))),
            HtmlStylesheet(assets.load(STYLESHEET)),
            TemplateContext::new(),
            node,
        )
    };
    let column_node = || Node {
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        ..default()
    };
    let column = column_node();
    world
        .spawn((
            OverlayRoot,
            CaptureModal,
            HarnessUi,
            GlobalZIndex(i32::MAX - 6),
            // Opaque enough that the Runs view's text doesn't read through (review_0003 U4).
            BackgroundColor(Color::srgba(0.02, 0.03, 0.04, 0.97)),
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                bottom: Val::Px(0.0),
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                padding: UiRect::all(scale.px(MODAL_PADDING)),
                row_gap: scale.px(8.0),
                flex_direction: FlexDirection::Column,
                ..default()
            },
        ))
        .with_children(|root| {
            root.spawn((ModalBar, template("capture.html", column.clone())));
            root.spawn((
                ModalBody,
                HarnessUi,
                Node {
                    flex_direction: FlexDirection::Row,
                    flex_grow: 1.0,
                    flex_shrink: 1.0,
                    flex_basis: Val::Px(0.0),
                    min_height: Val::Px(0.0),
                    column_gap: scale.px(12.0),
                    row_gap: scale.px(8.0),
                    ..default()
                },
            ))
            .with_children(|body| {
                // The capture, and under it the Capture's navigation (`capture_nav.html`,
                // the bar's context too).
                body.spawn((
                    HarnessUi,
                    Node {
                        flex_direction: FlexDirection::Column,
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        flex_basis: Val::Px(0.0),
                        min_height: Val::Px(0.0),
                        min_width: Val::Px(0.0),
                        row_gap: scale.px(6.0),
                        ..default()
                    },
                ))
                .with_children(|column| {
                    // The room the capture gets: what the bar, the navigation and the side
                    // panel leave.
                    column.spawn((
                        CaptureArea,
                        HarnessUi,
                        Node {
                            flex_grow: 1.0,
                            flex_shrink: 1.0,
                            flex_basis: Val::Px(0.0),
                            min_height: Val::Px(0.0),
                            min_width: Val::Px(0.0),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            overflow: Overflow::clip(),
                            ..default()
                        },
                    ));
                    column.spawn((ModalBar, template("capture_nav.html", column_node())));
                });
                // Sized by `lay_out_modal`: beside the capture, or under it.
                body.spawn((
                    ModalNote,
                    template(
                        "capture_note.html",
                        Node {
                            flex_direction: FlexDirection::Column,
                            width: scale.px(SIDE_WIDTH),
                            min_height: Val::Px(0.0),
                            flex_shrink: 0.0,
                            ..default()
                        },
                    ),
                ));
            });
        });
}

/// Closes the modal, if it is open.
pub(super) fn shut_modal(world: &mut World) {
    world.resource_mut::<RunsView>().enlarged = None;
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<CaptureModal>>()
        .iter(world)
        .collect();
    for root in roots {
        world.entity_mut(root).despawn();
    }
}

/// Esc closes the modal (the overlay's input isolation empties `ButtonInput`, not messages)
/// — unless a dialog is open over it: Esc is the dialog's.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn escape_closes_the_modal(
    mut keys: MessageReader<bevy::input::keyboard::KeyboardInput>,
    held: Res<crate::overlay::OverlayKeys>,
    mut view: ResMut<RunsView>,
    dialogs: Res<crate::overlay::dialogs::Dialogs>,
    mut overlay: ResMut<crate::overlay::Overlay>,
    bindings: Res<crate::overlay::bindings::Bindings>,
    binding: Res<crate::overlay::bindings::BindState>,
    focus: Option<Res<bevy::input_focus::InputFocus>>,
    fields: Query<(Entity, &HtmlElement)>,
    editable: Query<(), With<bevy::text::EditableText>>,
) {
    use crate::overlay::bindings::Bound;
    // The Keys menu over everything takes every key.
    if binding.open {
        keys.clear();
        return;
    }
    // The filter field focused before these keys: ← → move its caret, Esc leaves it, Enter
    // picks the best match; ↑ ↓ still walk (the matches).
    let typing = view
        .enlarged
        .as_ref()
        .is_some_and(|enlarged| enlarged.filter_focused);
    let (mut escape, mut fit_key, mut step, mut walk) = (false, false, 0, 0);
    let mut enter: Option<bool> = None;
    let mut views = 0;
    // The keys are the person's (the Keys menu, `bindings.rs`); by default the left hand's
    // letters while the right is on the mouse: A / D step through the run's Captures
    // (review_0003 U6 had ← →), C captions, R shows depth raw, Tab / Shift+Tab step views,
    // `/` searches (its own press reaches no field: the focus moves after text input read
    // this frame's keys), ↑ ↓ walk the outliner, Ctrl+0 fits, ? shows the help. A key that
    // types text is the search field's while it has the focus (`typing`).
    let (mut caption, mut raw, mut search, mut help) = (false, false, false, false);
    let pressed = |bound: Bound, key: &bevy::input::keyboard::KeyboardInput| {
        bindings.pressed(bound, key, &held.0, typing)
    };
    // Enter picks the outliner's cursor from the search field too (a one-line field: Enter
    // types nothing there); never from another field, the note editor's newline.
    let filter = filter_field(fields.iter());
    let elsewhere = focus
        .and_then(|focus| focus.get())
        .is_some_and(|entity| Some(entity) != filter && editable.contains(entity));
    let picks = |bound: Bound, key: &bevy::input::keyboard::KeyboardInput| {
        !elsewhere && bindings.pressed(bound, key, &held.0, false)
    };
    for key in keys.read() {
        if key.state != bevy::input::ButtonState::Pressed {
            continue;
        }
        escape |= key.key_code == KeyCode::Escape;
        if picks(Bound::ToggleSelect, key) {
            enter = Some(true);
        } else if picks(Bound::Select, key) {
            enter = Some(false);
        }
        search |= pressed(Bound::Search, key);
        if pressed(Bound::PreviousCapture, key) {
            step = -1;
        }
        if pressed(Bound::NextCapture, key) {
            step = 1;
        }
        caption |= pressed(Bound::Caption, key);
        raw |= pressed(Bound::RawDepth, key);
        help |= pressed(Bound::Help, key);
        if pressed(Bound::NextView, key) {
            views = 1;
        }
        if pressed(Bound::PreviousView, key) {
            views = -1;
        }
        if pressed(Bound::WalkUp, key) {
            walk = -1;
        }
        if pressed(Bound::WalkDown, key) {
            walk = 1;
        }
        fit_key |= pressed(Bound::Fit, key);
    }
    // Ctrl+0: back to the fitted view.
    // Linking (the editor stepped aside) picks as the modal does: its picking keys work; the
    // rest (another Capture, the caption, raw depth, closing) waits for the editor.
    let picking = !dialogs.any_open() || dialogs.linking();
    if fit_key
        && picking
        && let Some(enlarged) = view.enlarged.as_mut()
    {
        (enlarged.zoom, enlarged.pan) = (1.0, Vec2::ZERO);
    }
    if step != 0 && view.enlarged.is_some() && !dialogs.any_open() {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(if step < 0 {
                RunsAction::Previous
            } else {
                RunsAction::Next
            }));
    }
    if caption && view.enlarged.is_some() && !dialogs.any_open() {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::RenameCapture));
    }
    if help && view.enlarged.is_some() && !dialogs.any_open() {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::Help));
    }
    if search && view.enlarged.is_some() && picking {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::OutlineFocus));
    }
    if raw && view.enlarged.is_some() && !dialogs.any_open() {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::RawDepth));
    }
    if views != 0 && view.enlarged.is_some() && picking {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::ViewStep(views)));
    }
    if walk != 0 && view.enlarged.is_some() && picking {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::OutlineStep(walk)));
    }
    if let Some(add) = enter
        && view.enlarged.is_some()
        && picking
    {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::OutlineSelect(add)));
    }
    // Esc in the search while linking leaves the search (the dialog leaves it alone).
    if escape && typing && dialogs.linking() && view.enlarged.is_some() {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::OutlineBlur));
    }
    if escape && view.enlarged.is_some() && !dialogs.any_open() {
        let help = view.enlarged.as_ref().is_some_and(|enlarged| enlarged.help);
        overlay
            .actions
            .push(crate::overlay::Action::Runs(if typing {
                RunsAction::OutlineBlur
            } else if help {
                RunsAction::Help
            } else {
                RunsAction::Shut
            }));
    }
}

/// The size the modal draws an image of `image` pixels at, in logical pixels: as large as
/// fits in `room` (the window less the modal's padding, bar and note box), keeping its aspect.
pub(super) fn fit(image: UVec2, room: Vec2) -> Vec2 {
    let image = image.as_vec2().max(Vec2::ONE);
    let factor = (room.x / image.x).min(room.y / image.y).max(0.0);
    (image * factor).floor()
}

/// The decoded capture: into `Assets<Image>`, and its node into the area.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn poll_modal(
    mut commands: Commands,
    mut view: ResMut<RunsView>,
    mut images: Option<ResMut<Assets<Image>>>,
    areas: Query<Entity, With<CaptureArea>>,
    old_images: Query<Entity, With<CaptureImage>>,
) {
    // Polled without change detection: a `RunsView` change rebuilds the Runs view's template
    // value (`runs::update_context`), and every per-frame `as_mut` here marked one. Only a
    // finished decode does.
    let Some(task) = view
        .bypass_change_detection()
        .enlarged
        .as_mut()
        .and_then(|enlarged| enlarged.task.as_mut())
    else {
        return;
    };
    let Some(decoded) = block_on(future::poll_once(task)) else {
        return;
    };
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    enlarged.task = None;
    let (Some(decoded), Some(images), Ok(area)) = (decoded, images.as_mut(), areas.single()) else {
        return;
    };
    let shown = decoded.image.size();
    let handle = images.add(decoded.image);
    for old in &old_images {
        commands.entity(old).despawn();
    }
    commands.entity(area).with_child((
        CaptureImage,
        HarnessUi,
        Marks::default(),
        ImageNode::new(handle),
        Node {
            // Sized and placed by `size_image` once the area is measured: absolute, since a
            // flex item larger than its container isn't centered on the cross axis.
            position_type: PositionType::Absolute,
            width: Val::Px(0.0),
            height: Val::Px(0.0),
            flex_shrink: 0.0,
            ..default()
        },
    ));
    enlarged.loaded = Some(Loaded {
        capture_size: decoded.capture_size,
        shown,
        sidecar: decoded.sidecar,
        ids: decoded.ids,
        tree: decoded.tree,
        index: decoded.index,
        depth: decoded.depth,
    });
    enlarged.searched = false;
}

/// The largest side the modal decodes a capture at when zoomed.
const MAX_SHARP_SIDE: u32 = 8192;

/// Zoomed past the decoded size, the capture is decoded again at its own size (on a task) and
/// replaces the window-width one; each source pixel shown over two screen pixels or more is
/// sampled nearest, not blurred (review_0003 C05, F03).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn sharpen(
    mut view: ResMut<RunsView>,
    mut images: Query<(&mut ImageNode, &ComputedNode), With<CaptureImage>>,
    mut assets: Option<ResMut<Assets<Image>>>,
) {
    let Ok((mut node, computed)) = images.single_mut() else {
        return;
    };
    // The sharp image's bookkeeping, which no template reads: written without marking the
    // view changed (a change rebuilds the Runs view's template value, `runs::update_context`).
    let view = view.bypass_change_detection();
    let raw_depth = view.raw_depth;
    let path = {
        let Some(enlarged) = &view.enlarged else {
            return;
        };
        view.captures
            .get(enlarged.index)
            .map(|capture| capture.path.clone())
    };
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    let on_screen = computed.size().x;
    if let Some(task) = enlarged.sharp.as_mut()
        && let Some(done) = block_on(future::poll_once(task))
    {
        enlarged.sharp = None;
        if let (Some(image), Some(assets)) = (done, assets.as_mut()) {
            node.image = assets.add(image);
            enlarged.nearest = false;
        }
    }
    if !enlarged.sharpened
        && enlarged.sharp.is_none()
        && on_screen > loaded.shown.x as f32 * 1.05
        && loaded.capture_size.x > loaded.shown.x
        && let Some(path) = path
    {
        enlarged.sharpened = true;
        enlarged.sharp = Some(AsyncComputeTaskPool::get().spawn(async move {
            let image = crate::ids::open_for_display(&path, raw_depth)?;
            let (w, h) = (image.width(), image.height());
            let side = w.max(h);
            let image = if side > MAX_SHARP_SIDE {
                let f = MAX_SHARP_SIDE as f32 / side as f32;
                image.thumbnail_exact(
                    ((w as f32 * f) as u32).max(1),
                    ((h as f32 * f) as u32).max(1),
                )
            } else {
                image
            };
            Some(Image::from_dynamic(
                image,
                true,
                RenderAssetUsages::default(),
            ))
        }));
    }
    let Some(assets) = assets.as_mut() else {
        return;
    };
    let Some(width) = assets.get(&node.image).map(|image| image.width()) else {
        return;
    };
    let nearest = on_screen >= 2.0 * width as f32;
    if nearest != enlarged.nearest
        && let Some(mut image) = assets.get_mut(&node.image)
    {
        image.sampler = if nearest {
            bevy::image::ImageSampler::nearest()
        } else {
            bevy::image::ImageSampler::Default
        };
        enlarged.nearest = nearest;
    }
}

/// The side panel beside the capture, or under it when the window is taller than wide or
/// beside it would leave the capture less than the panel's own width (a portrait window
/// left the capture a sliver; at 640 px and scale 2 the panel alone was wider than the
/// window).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn lay_out_modal(
    scale: Res<OverlayScale>,
    viewport: crate::overlay::OverlayViewport,
    mut bodies: Query<&mut Node, (With<ModalBody>, Without<ModalNote>)>,
    mut sides: Query<&mut Node, (With<ModalNote>, Without<ModalBody>)>,
) {
    let (Ok(mut body), Ok(mut side)) = (bodies.single_mut(), sides.single_mut()) else {
        return;
    };
    // The UI camera's logical viewport, as the panels use: an offscreen game's `Window`
    // isn't the size of its target.
    let Some(viewport) = viewport.size() else {
        return;
    };
    let side_px = SIDE_WIDTH * scale.0;
    let under = viewport.y > viewport.x || viewport.x < side_px * 2.0;
    let (direction, width, height) = if under {
        (FlexDirection::Column, Val::Auto, Val::Percent(50.0))
    } else {
        (FlexDirection::Row, scale.px(SIDE_WIDTH), Val::Auto)
    };
    if body.flex_direction != direction {
        body.flex_direction = direction;
    }
    if side.width != width || side.height != height {
        side.width = width;
        side.height = height;
    }
}

/// Fits the image to the room its area had at the last layout — measured, not estimated: an
/// estimate of the bar's height left the capture a third smaller than the room at
/// `--overlay-scale 2`.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn size_image(
    view: Res<RunsView>,
    areas: Query<&ComputedNode, With<CaptureArea>>,
    mut images: Query<&mut Node, With<CaptureImage>>,
) {
    let Some(loaded) = view.enlarged.as_ref().and_then(|e| e.loaded.as_ref()) else {
        return;
    };
    let (Ok(area), Ok(mut node)) = (areas.single(), images.single_mut()) else {
        return;
    };
    let room = area.size() * area.inverse_scale_factor();
    if room.x <= 0.0 || room.y <= 0.0 {
        return;
    }
    let Some(enlarged) = view.enlarged.as_ref() else {
        return;
    };
    // Centered in the room, moved by the pan; zoomed, it overflows the room, which clips it.
    let size = fit(loaded.capture_size, room) * enlarged.zoom;
    let at = (room - size) / 2.0 + clamp_pan(enlarged.pan, size, room);
    let (width, height) = (Val::Px(size.x), Val::Px(size.y));
    let (left, top) = (Val::Px(at.x), Val::Px(at.y));
    if node.width != width || node.height != height || node.left != left || node.top != top {
        node.width = width;
        node.height = height;
        node.left = left;
        node.top = top;
    }
}

/// `pan` kept so an image of `size` in a `room` covers it where it can: it moves at most as
/// far as it overflows on each side, and not at all along an axis it fits.
pub(super) fn clamp_pan(pan: Vec2, size: Vec2, room: Vec2) -> Vec2 {
    let reach = ((size - room) / 2.0).max(Vec2::ZERO);
    pan.clamp(-reach, reach)
}

/// The view after zooming by `factor` at `at` (logical px), for an image fitted at `fitted`
/// in a room of `room` centered at `center`: the capture's point under the pointer stays there.
pub(super) fn zoom_at(
    (zoom, pan): (f32, Vec2),
    factor: f32,
    at: Vec2,
    fitted: Vec2,
    room: Vec2,
    center: Vec2,
) -> (f32, Vec2) {
    let next = (zoom * factor).clamp(1.0, MAX_ZOOM);
    if next == 1.0 {
        return (1.0, Vec2::ZERO);
    }
    let size = fitted * zoom;
    let image_center = center + clamp_pan(pan, size, room);
    // Where the pointer is on the image, in fractions of it from its center.
    let on_image = (at - image_center) / size;
    let next_size = fitted * next;
    let next_center = at - on_image * next_size;
    (next, clamp_pan(next_center - center, next_size, room))
}

/// Ctrl+wheel over the capture zooms at the pointer; zoomed, the wheel moves it (Shift: across).
fn wheel_capture(
    mut scroll: On<bevy::picking::events::PointerScroll>,
    images: Query<(), With<CaptureImage>>,
    areas: Query<(&ComputedNode, &bevy::ui::UiGlobalTransform), With<CaptureArea>>,
    keys: Res<crate::overlay::OverlayKeys>,
    ratio: Res<bevy::input::mouse::MouseScrollPixelsPerLine>,
    mut view: ResMut<RunsView>,
) {
    if !images.contains(scroll.entity) && !areas.contains(scroll.entity) {
        return;
    }
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    let Ok((area, transform)) = areas.single() else {
        return;
    };
    let scale = area.inverse_scale_factor;
    let room = area.size() * scale;
    if room.x <= 0.0 || room.y <= 0.0 {
        return;
    }
    let center = transform.translation * scale;
    let fitted = fit(loaded.capture_size, room);
    if keys.0.pressed(Key::Control) {
        scroll.propagate(false);
        let steps = match scroll.unit {
            bevy::input::mouse::MouseScrollUnit::Line => scroll.y,
            bevy::input::mouse::MouseScrollUnit::Pixel => scroll.y / PIXELS_PER_STEP,
        };
        (enlarged.zoom, enlarged.pan) = zoom_at(
            (enlarged.zoom, enlarged.pan),
            ZOOM_STEP.powf(steps),
            scroll.pointer.position,
            fitted,
            room,
            center,
        );
    } else if enlarged.zoom > 1.0 {
        scroll.propagate(false);
        let pixels = scroll.to_pixels(&ratio);
        let mut delta = Vec2::new(pixels.x, pixels.y);
        if keys.0.pressed(Key::Shift) {
            delta = Vec2::new(delta.y, delta.x);
        }
        enlarged.pan = clamp_pan(enlarged.pan + delta, fitted * enlarged.zoom, room);
    }
}

/// A right- or middle-button drag on the zoomed capture moves it (the left button picks).
fn drag_capture(
    drag: On<bevy::picking::events::PointerDrag>,
    images: Query<(), With<CaptureImage>>,
    areas: Query<&ComputedNode, With<CaptureArea>>,
    mut view: ResMut<RunsView>,
) {
    if drag.button == PointerButton::Primary || !images.contains(drag.entity) {
        return;
    }
    let (Some(enlarged), Ok(area)) = (view.enlarged.as_mut(), areas.single()) else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    let room = area.size() * area.inverse_scale_factor;
    let size = fit(loaded.capture_size, room) * enlarged.zoom;
    enlarged.pan = clamp_pan(enlarged.pan + drag.delta, size, room);
    enlarged.moved += drag.delta.length();
}

/// How far a right click may move and still deselect rather than pan, in logical px.
const CLICK_SLOP: f32 = 4.0;

/// The capture and the room around it.
type ClickTargets = Or<(With<CaptureImage>, With<CaptureArea>)>;

/// A right click on the capture or beside it (not a drag, which pans) deselects: the picks,
/// or in link mode the links chosen so far.
fn right_click_capture(
    click: On<bevy::picking::events::PointerClick>,
    targets: Query<(), ClickTargets>,
    mut view: ResMut<RunsView>,
) {
    if click.button != PointerButton::Secondary
        || click.original_event_target() != click.entity
        || !targets.contains(click.entity)
    {
        return;
    }
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    if enlarged.moved > CLICK_SLOP {
        return;
    }
    if enlarged.linking {
        enlarged.links.clear();
    } else {
        enlarged.picked.clear();
    }
    enlarged.cursor = None;
    enlarged.at = None;
    enlarged.here = 0;
    enlarged.cycle = 0;
}

/// A press on the capture picks (Shift: adds or removes); beside it, closes.
fn press_capture(
    press: On<PointerPress>,
    images: Query<(&ComputedNode, &bevy::ui::UiGlobalTransform), With<CaptureImage>>,
    areas: Query<(), With<CaptureArea>>,
    keys: Res<crate::overlay::OverlayKeys>,
    mut view: ResMut<RunsView>,
    mut overlay: ResMut<crate::overlay::Overlay>,
) {
    if press.original_event_target() != press.entity {
        return;
    }
    if images.contains(press.entity) {
        // Back from the filter field to the capture: ← → step through Captures again.
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::OutlineBlur));
    }
    if press.button != PointerButton::Primary {
        // A right or middle press starts what may be a pan or a right click.
        if let Some(enlarged) = view.enlarged.as_mut() {
            enlarged.moved = 0.0;
        }
        return;
    }
    if areas.contains(press.entity) {
        overlay
            .actions
            .push(crate::overlay::Action::Runs(RunsAction::Shut));
        return;
    }
    let Ok((node, transform)) = images.get(press.entity) else {
        return;
    };
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    // The pointer is logical pixels; the node's transform and size are physical.
    let scale = node.inverse_scale_factor;
    let size = node.size() * scale;
    let min = transform.translation * scale - size / 2.0;
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let at = (press.pointer.position - min) / size * loaded.capture_size.as_vec2();
    if loaded.sidecar.is_none() {
        return;
    }
    let here = picks_at(loaded, at);
    let again = enlarged
        .at
        .is_some_and(|last| last.distance(at) <= SAME_SPOT);
    enlarged.cycle = if again { enlarged.cycle + 1 } else { 0 };
    enlarged.at = Some(at);
    enlarged.here = here.len();
    // A pick in the capture: the outliner walks from it again.
    enlarged.cursor = None;
    let list = if enlarged.linking {
        &mut enlarged.links
    } else {
        &mut enlarged.picked
    };
    let Some(pick) = here.get(enlarged.cycle % here.len().max(1)).cloned() else {
        if !keys.0.pressed(Key::Shift) {
            list.clear();
        }
        return;
    };
    if keys.0.pressed(Key::Shift) {
        if let Some(i) = list.iter().position(|p| p.entity == pick.entity) {
            list.remove(i);
        } else {
            list.push(pick);
        }
    } else {
        *list = vec![pick];
    }
}

/// The capture's notes (from the run's detail): those whose `about` names this file.
fn notes_on<'a>(view: &'a RunsView, file: &'a str) -> impl Iterator<Item = &'a Value> {
    view.notes
        .iter()
        .filter(move |note| note["capture"].as_str() == Some(file))
}

/// The selected capture's file name.
fn file_of(view: &RunsView, index: usize) -> Option<String> {
    let path: &PathBuf = &view.captures.get(index)?.path;
    Some(path.file_name()?.to_string_lossy().into_owned())
}

/// `barrel`, `barrel and “Gold 3”`, `barrel, crate and 2 more`.
fn names(picked: &[Pick]) -> String {
    let labels: Vec<&str> = picked.iter().map(|p| p.label.as_str()).collect();
    match labels.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// The most picks whose values the side panel lists (each value is cut by
/// `markdown::values_markdown`; the sidecar keeps the whole value).
const MAX_VALUE_PICKS: usize = 4;

/// What the capture kept for each pick (`crate::components`): a group per entity that holds
/// values — the pick's own, then each ancestor's ("from goblin") — pretty-printed as Markdown
/// (`markdown`) and rendered (`html`): each component in bold, its fields a nested list.
/// `None` for a capture that kept no components (taken before they were kept).
fn value_groups(sidecar: Option<&Value>, picked: &[Pick]) -> Option<Vec<Value>> {
    let components = sidecar?.get("components").filter(|c| c.is_object())?;
    let mut groups = Vec::new();
    for pick in picked.iter().take(MAX_VALUE_PICKS) {
        let mut any = false;
        for (index, (entity, name, values)) in
            crate::components::values_for(components, pick.entity)
                .into_iter()
                .enumerate()
        {
            let Some(values) = values.as_object().filter(|values| !values.is_empty()) else {
                continue;
            };
            any = true;
            let title = if index == 0 {
                pick.label.clone()
            } else {
                format!(
                    "{} — from {}",
                    pick.label,
                    name.unwrap_or_else(|| format!("entity {entity}"))
                )
            };
            // Pretty-printed: each component's name, its fields as a nested list.
            let markdown = super::super::markdown::values_markdown(values);
            let html = super::super::markdown::note_html(&markdown);
            // A click on the group copies all of it (`overlay/copy.rs`, `data-copy`): the
            // printout as Markdown, for a chat, a message or a comment.
            let copy = format!("{title}\n\n{}", markdown.trim_end());
            groups.push(json!({
                "title": breakable(&title),
                "markdown": markdown,
                "html": html,
                "copy": copy,
            }));
        }
        if !any {
            groups.push(json!({
                "title": breakable(&pick.label),
                "none": true,
            }));
        }
    }
    Some(groups)
}

/// What the bar and the note box are shown.
fn contexts(view: &RunsView) -> Option<(Value, Value)> {
    let enlarged = view.enlarged.as_ref()?;
    let file = file_of(view, enlarged.index).unwrap_or_default();
    let label = view
        .captures
        .get(enlarged.index)
        .map(|capture| breakable(&capture.label()));
    let capture = view.captures.get(enlarged.index);
    // Position by Capture; the views of this one as tabs (review_0003 U1, F02).
    let leads = super::leads(&view.groups);
    let group = view
        .groups
        .get(enlarged.index)
        .copied()
        .unwrap_or(enlarged.index);
    let position = leads.iter().position(|&lead| lead == group).unwrap_or(0);
    let tabs: Vec<Value> = view
        .captures
        .iter()
        .enumerate()
        .filter(|(i, _)| view.groups.get(*i) == Some(&group))
        .map(|(i, member)| {
            json!({
                "index": i,
                "view": member.capture_view().unwrap_or("plain"),
                "on": i == enlarged.index,
            })
        })
        .collect();
    let bar = json!({
        "label": label,
        "stem": capture.map(|c| breakable(&c.stem)),
        "named": capture.is_some_and(|c| c.name.is_some()),
        "captured": capture.and_then(|c| c.captured_ms).map(super::captured_text),
        "position": position + 1,
        "count": leads.len(),
        "more": leads.len() > 1,
        "tabs": if tabs.len() > 1 { tabs } else { Vec::new() },
        "picked": !enlarged.picked.is_empty(),
        "loading": enlarged.loaded.is_none(),
        // Zoomed in: how far, in the bar (no buttons: Ctrl+wheel zooms, Ctrl+0 fits).
        "zoom": (enlarged.zoom > 1.0).then(|| format!("{:.0}", enlarged.zoom * 100.0)),
        "help": enlarged.help,
        // A depth view: its contrast is stretched for showing, unless shown raw (R).
        "depth": enlarged.loaded.as_ref().is_some_and(|loaded| loaded.depth),
        "raw_depth": view.raw_depth,
        "exact": enlarged.loaded.as_ref().is_some_and(|l| l.ids.is_some()),
    });
    let notes: Vec<&Value> = notes_on(view, &file).collect();
    let listed: Vec<Value> = notes
        .iter()
        .rev()
        .take(MAX_LISTED)
        .rev()
        .map(|note| {
            json!({"on": note["on"], "on_html": note["on_html"], "who": note["author"], "text": note["text"],
                   "html": note["html"], "when": note["when"], "later": note["later"]})
        })
        .collect();
    let sidecar = enlarged.loaded.as_ref().map(|l| l.sidecar.is_some());
    let ids = enlarged.loaded.as_ref().and_then(|l| l.ids.as_ref());
    let about = match enlarged.picked.as_slice() {
        [] => "Picked: nothing — a note is on the whole capture".to_owned(),
        [one] => match ids.and_then(|ids| ids.pixels(one.entity)) {
            Some(pixels) => format!("Picked: {} ({pixels} px in view)", one.label),
            None => format!("Picked: {}", one.label),
        },
        picked => format!("Picked: {}", names(picked)),
    };
    let here = (enlarged.here > 1).then(|| {
        format!(
            "{} of {} things here: click again for the next",
            enlarged.cycle % enlarged.here + 1,
            enlarged.here
        )
    });
    // Without a sidecar nothing can be picked: said where the picks would be.
    let hint = (sidecar == Some(false)).then_some("No sidecar: notes are on the whole capture.");
    let values = enlarged
        .loaded
        .as_ref()
        .and_then(|loaded| value_groups(loaded.sidecar.as_ref(), &enlarged.picked))
        .unwrap_or_default();
    // The outliner (review_0003 F01): every tree of the capture — with nothing picked too, to
    // find and pick from — opened along the way to the selection.
    let outliner = enlarged.loaded.as_ref().and_then(|loaded| {
        let selected = outliner_selection(enlarged);
        let on_screen = |entity: u64| {
            ids.and_then(|ids| ids.pixels(entity))
                .is_some_and(|pixels| pixels > 0)
                || loaded.sidecar.as_ref().is_some_and(|sidecar| {
                    sidecar["entities"].as_array().is_some_and(|rows| {
                        rows.iter()
                            .any(|row| row["entity"].as_u64() == Some(entity))
                    })
                })
        };
        let (rows, more) = outliner_rows(enlarged, loaded, selected, &on_screen);
        // Shown while a search finds nothing, so its field stays to edit.
        if rows.is_empty() && enlarged.matches.is_none() {
            return None;
        }
        let rows: Vec<Value> = rows
            .into_iter()
            .map(|mut row| {
                let entity = row["entity"].as_u64().unwrap_or(0);
                row["id"] = json!(entity.to_string());
                row["label"] = json!(breakable(row["label"].as_str().unwrap_or_default()));
                row["depth_class"] =
                    json!(format!("d{}", row["depth"].as_u64().unwrap_or(0).min(12)));
                row
            })
            .collect();
        Some(json!({
            "rows": rows,
            "more": more,
            "filtering": enlarged.matches.is_some(),
            "found": enlarged.matches.as_ref().map_or(0, BTreeMap::len),
        }))
    });
    let note = json!({
        "help": enlarged.help,
        "named": capture.is_some_and(|c| c.name.is_some()),
        "outliner": outliner,
        "about": breakable(&about),
        "values": values,
        "here": here,
        "picked": !enlarged.picked.is_empty(),
        "linking": enlarged.linking,
        "links": (!enlarged.links.is_empty()).then(|| breakable(&names(&enlarged.links))),
        "notes": listed,
        "count": notes.len(),
        "message": view.message.as_deref().map(breakable),
        "hint": hint,
    });
    Some((bar, note))
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_contexts(
    view: Res<RunsView>,
    scrollbars: Res<crate::overlay::scroll::Scrollbars>,
    mut bars: Query<&mut TemplateContext, (With<ModalBar>, Without<ModalNote>)>,
    mut notes: Query<&mut TemplateContext, (With<ModalNote>, Without<ModalBar>)>,
    keys: Res<crate::overlay::bindings::Bindings>,
) {
    // While the next capture decodes (a few frames), the bar and the side panel keep showing
    // the last one, then change with the image at once: shown in between, the panel lost its
    // outliner and values for those frames, and the layout jumped on every ← →.
    let loading = view
        .enlarged
        .as_ref()
        .is_some_and(|enlarged| enlarged.loaded.is_none());
    if loading && notes.iter().any(|context| !context.0.is_empty()) {
        return;
    }
    let Some((mut bar, mut note)) = contexts(&view) else {
        return;
    };
    bar["key"] = keys.labels().clone();
    bar["help_lines"] = json!(help_lines(
        bar["exact"].as_bool().unwrap_or(false),
        keys.labels()
    ));
    note["key"] = keys.labels().clone();
    note["scroll"] = json!({
        "capture-notes": scrollbars.states.get("capture-notes").copied().unwrap_or_default(),
        "capture-outline": scrollbars.states.get("capture-outline").copied().unwrap_or_default(),
    });
    for (mut context, value) in bars
        .iter_mut()
        .map(|c| (c, &bar))
        .chain(notes.iter_mut().map(|c| (c, &note)))
    {
        let next = TemplateContext::from_serialize(value);
        if context.0 != next.0 {
            *context = next;
        }
    }
}

/// The picks (yellow), the rest of their entity tree (a thinner, desaturated yellow:
/// review_0003 F01), the outliner row under the pointer (cyan) and the entities other notes on
/// this capture are about (blue), as children of the image placed in percent of it. Shapes are
/// drawn at the image's size on screen, so a zoomed outline stays as thick as a fitted one
/// (C04), up to [`MAX_OUTLINE_PIXELS`].
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_marks(
    mut commands: Commands,
    view: Res<RunsView>,
    scale: Res<OverlayScale>,
    mut images: Query<(Entity, &mut Marks, &ComputedNode), With<CaptureImage>>,
    mut assets: Option<ResMut<Assets<Image>>>,
) {
    let Ok((image, mut drawn, node)) = images.single_mut() else {
        return;
    };
    let Some(enlarged) = &view.enlarged else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    let size = loaded.capture_size.as_vec2();
    let percent = |rect: Rect| Rect::from_corners(rect.min / size * 100.0, rect.max / size * 100.0);
    let file = file_of(&view, enlarged.index).unwrap_or_default();
    let row_rect = |row: &Value| rect_of(&row["bounding_box"]).or_else(|| rect_of(&row["rect"]));
    // With an ids view, what has pixels is outlined along its shape, the rest by its box.
    let shape = |entity: Option<u64>| {
        let ids = loaded.ids.as_ref()?;
        let index = ids.index_of(entity?)?;
        (ids.pixels(entity?)? > 0).then_some(index)
    };
    let mut marks: Vec<(Rect, Mark)> = Vec::new();
    let mut shapes: Vec<(u16, Mark)> = Vec::new();
    let mut mark = |entity: Option<u64>, rect: Option<Rect>, kind: Mark| match shape(entity) {
        Some(index) => {
            shapes.retain(|(i, _)| *i != index);
            shapes.push((index, kind));
        }
        None => {
            if let Some(rect) = rect.filter(|rect| rect.width() > 0.0 && rect.height() > 0.0) {
                marks.push((percent(rect), kind));
            }
        }
    };
    for note in notes_on(&view, &file) {
        for row in note["entities"].as_array().into_iter().flatten() {
            mark(row["entity"].as_u64(), row_rect(row), Mark::Noted);
        }
    }
    let (picks, kind) = if enlarged.linking {
        (&enlarged.links, Mark::Link)
    } else {
        (&enlarged.picked, Mark::Picked)
    };
    // The rest of each pick's tree: what it is a part of, and its parts.
    let sidecar_rect = |entity: u64| {
        let rows = loaded.sidecar.as_ref()?["entities"].as_array()?;
        rows.iter()
            .find(|row| row["entity"].as_u64() == Some(entity))
            .and_then(|row| rect_of(&row["bounding_box"]))
    };
    let mut in_tree: BTreeSet<u64> = BTreeSet::new();
    for pick in picks {
        let root = loaded.tree.root_of(pick.entity);
        in_tree.extend(loaded.tree.subtree(root, MAX_TREE_MARKS));
    }
    for pick in picks {
        in_tree.remove(&pick.entity);
    }
    for &entity in &in_tree {
        mark(Some(entity), sidecar_rect(entity), Mark::Tree);
    }
    for pick in picks {
        mark(Some(pick.entity), Some(pick.rect), kind);
    }
    // The outliner's cursor, what Enter would pick, in the hover colour (the pointer's row
    // wins); not over a pick, which shows as one.
    let shown = enlarged.hovered.or(enlarged
        .cursor
        .filter(|cursor| !picks.iter().any(|pick| pick.entity == *cursor)));
    if let Some(hovered) = shown {
        mark(Some(hovered), sidecar_rect(hovered), Mark::Hovered);
    }
    // The size the shapes are drawn at: the image's on screen, scaled down past the budget.
    let shown = node.size().max(Vec2::ONE);
    let budget = (MAX_OUTLINE_PIXELS as f32 / (shown.x * shown.y))
        .sqrt()
        .min(1.0);
    let out = (shown * budget).round().max(Vec2::ONE).as_uvec2();
    let marks = Marks(
        marks,
        shapes,
        if loaded.ids.is_some() {
            out
        } else {
            UVec2::ZERO
        },
    );
    if *drawn == marks {
        return;
    }
    commands.entity(image).despawn_children();
    if let (Some(ids), Some(assets), false) = (&loaded.ids, assets.as_mut(), marks.1.is_empty()) {
        // The colour on the shape's border, a dark halo on both sides of it: visible on
        // every view (normals and wireframe blended a thin yellow line in). Its width is in
        // screen pixels: the node's are physical, the overlay's scale and the window's both in.
        let px = node.inverse_scale_factor.recip() * budget;
        let width = |logical: f32| (logical * scale.0 * px).round().max(1.0) as u32;
        let halo = width(OUTLINE_HALO_WIDTH);
        let pass = |thin: bool| {
            let colours: Vec<(u16, [u8; 4])> = marks
                .1
                .iter()
                .filter(|(_, kind)| (*kind == Mark::Tree) == thin)
                .map(|&(index, kind)| (index, rgba(kind)))
                .collect();
            let thickness = width(if thin {
                OUTLINE_WIDTH - 1.0
            } else {
                OUTLINE_WIDTH
            });
            crate::ids::outlines(
                &ids.values,
                ids.size.into(),
                out.into(),
                &colours,
                thickness,
                halo,
            )
        };
        // The tree under, the picks over it.
        let mut pixels = pass(true);
        let picks = pass(false);
        for (under, over) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(picks.as_chunks::<4>().0)
        {
            if over[3] > 0 {
                *under = *over;
            }
        }
        let outline = Image::new(
            bevy::render::render_resource::Extent3d {
                width: out.x,
                height: out.y,
                depth_or_array_layers: 1,
            },
            bevy::render::render_resource::TextureDimension::D2,
            pixels,
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        commands.entity(image).with_child((
            HarnessUi,
            Pickable::IGNORE,
            ImageNode::new(assets.add(outline)),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
        ));
    }
    let [r, g, b, a] = crate::ids::OUTLINE_HALO;
    let halo_colour = Color::srgba_u8(r, g, b, a);
    for (rect, mark) in &marks.0 {
        let [r, g, b, a] = rgba(*mark);
        let color = Color::srgba_u8(r, g, b, a);
        let width = match mark {
            Mark::Picked | Mark::Hovered => OUTLINE_WIDTH,
            Mark::Noted | Mark::Tree => OUTLINE_WIDTH - 1.0,
            Mark::Link => OUTLINE_WIDTH + 1.0,
        };
        // The same framing as the shapes: a dark band under the colour, wider by the halo on
        // each side; the colour is its child (one node per mark, drawn above it).
        commands.entity(image).with_child((
            HarnessUi,
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(rect.min.x),
                top: Val::Percent(rect.min.y),
                width: Val::Percent(rect.width()),
                height: Val::Percent(rect.height()),
                ..default()
            },
            Outline::new(
                scale.px(width + 2.0 * OUTLINE_HALO_WIDTH),
                Val::ZERO,
                halo_colour,
            ),
            children![(
                HarnessUi,
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                Outline::new(scale.px(width), scale.px(OUTLINE_HALO_WIDTH), color),
            )],
        ));
    }
    *drawn = marks;
}

/// A mark's colour as RGBA bytes (the outlines'), as its box outline draws it.
fn rgba(mark: Mark) -> [u8; 4] {
    match mark {
        Mark::Picked => [255, 217, 26, 255],
        Mark::Noted => [128, 219, 255, 204],
        Mark::Link => [255, 115, 26, 255],
        // The pick's hue, desaturated and a little darker: part of it, not it.
        Mark::Tree => [196, 182, 128, 235],
        Mark::Hovered => [64, 232, 255, 255],
    }
}

/// What a note written now would be about, for the editor: the picks in the capture, or
/// the capture.
pub(super) fn about(world: &World) -> Option<String> {
    let view = world.resource::<RunsView>();
    let enlarged = view.enlarged.as_ref()?;
    let capture = view.captures.get(enlarged.index)?.label().to_owned();
    Some(if enlarged.picked.is_empty() {
        format!("the capture {capture}")
    } else {
        format!("{} in the capture {capture}", names(&enlarged.picked))
    })
}

/// The `game/note` call for a note on the capture in the modal, or the picks in it, at the
/// last click.
pub(super) fn note_params(world: &World, text: String) -> Option<(&'static str, Value)> {
    let view = world.resource::<RunsView>();
    let enlarged = view.enlarged.as_ref()?;
    let path = view.captures.get(enlarged.index)?.path.clone();
    let picked: Vec<u64> = enlarged.picked.iter().map(|p| p.entity).collect();
    let at = enlarged.at.filter(|_| !picked.is_empty());
    let mut params = json!({"text": text, "capture": path.display().to_string(),
                            "client": "human"});
    if !picked.is_empty() {
        params["picked"] = json!(picked);
    }
    if let Some(at) = at {
        params["at"] = json!([at.x, at.y]);
    }
    let views = views_of(view, enlarged.index);
    if views.len() > 1 {
        params["views"] = Value::Object(views);
    }
    Some(("game/note", params))
}

/// The most captures looked at on either side of one for the rest of its Capture.
const MAX_VIEWS: usize = 12;

/// Every view's file of the Capture capture `index` belongs to, by view: the files of one
/// Capture follow each other, a plain view first (`human-plain`, `human-ids`, `human-depth`,
/// …), so it is the nearest plain one at or before it and those after it up to the next
/// plain one. The views are read from the sidecars.
fn views_of(view: &RunsView, index: usize) -> serde_json::Map<String, Value> {
    // From the thumbnail task's read of each sidecar; a sidecar it hasn't read yet is read
    // here (they are up to 16 MiB with components: review_0003 C07).
    let debug_view = |i: usize| -> Option<String> {
        let capture = view.captures.get(i)?;
        if capture.task.is_none() {
            return capture.debug_view.clone();
        }
        read_sidecar(&capture.path)?["debug_view"]
            .as_str()
            .map(str::to_owned)
    };
    let mut views = serde_json::Map::new();
    let Some(start) = (0..=index)
        .rev()
        .take(MAX_VIEWS)
        .find(|&i| debug_view(i).as_deref() == Some("plain"))
    else {
        return views;
    };
    let end = (start + MAX_VIEWS).min(view.captures.len());
    for (offset, capture) in view.captures[start..end].iter().enumerate() {
        let Some(kind) = debug_view(start + offset) else {
            break;
        };
        if offset > 0 && kind == "plain" {
            break;
        }
        if views.contains_key(&kind) {
            break;
        }
        views.insert(kind, json!(capture.path.display().to_string()));
    }
    if !views.contains_key(&debug_view(index).unwrap_or_default()) {
        // The opened capture isn't among them (no plain view before it): no Capture to name.
        views.clear();
    }
    views
}

/// A note on the capture was added: the picks it was about are dropped.
pub(super) fn noted(world: &mut World) {
    if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
        enlarged.picked.clear();
        enlarged.here = 0;
    }
}

/// Link mode on or off: clicks pick what to link, kept apart from what the note is about.
pub(super) fn set_linking(world: &mut World, linking: bool) {
    if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
        enlarged.linking = linking;
        enlarged.links.clear();
        enlarged.here = 0;
        enlarged.at = None;
    }
}

/// What was picked to link, as Markdown links; link mode ends.
pub(super) fn take_links(world: &mut World) -> Vec<String> {
    let links = world
        .resource::<RunsView>()
        .enlarged
        .as_ref()
        .map(|e| {
            e.links
                .iter()
                .map(|pick| crate::overlay::markdown::entity_link(&pick.label, pick.entity))
                .collect()
        })
        .unwrap_or_default();
    set_linking(world, false);
    if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
        enlarged.linking = false;
    }
    links
}

/// An entity link in a note was clicked: the entity is picked in the open capture, as a
/// click on it would (Clear picks, or a click elsewhere, drops it). A separate mark for
/// it couldn't be taken away again.
pub(super) fn show_entity(world: &mut World, entity: u64) {
    let mut view = world.resource_mut::<RunsView>();
    let pick = view.enlarged.as_ref().and_then(|enlarged| {
        let sidecar = enlarged.loaded.as_ref()?.sidecar.as_ref()?;
        let row = crate::record::sidecar_row(sidecar, entity)?;
        let rect = rect_of(&row["bounding_box"]).or_else(|| rect_of(&row["rect"]))?;
        Some(Pick {
            entity,
            label: label_in(enlarged.loaded.as_ref()?, entity),
            rect,
        })
    });
    match (view.enlarged.as_mut(), pick) {
        (Some(enlarged), Some(pick)) if !enlarged.linking => {
            enlarged.picked = vec![pick];
            enlarged.here = 0;
            enlarged.at = None;
            view.message = None;
        }
        (Some(enlarged), Some(_)) if enlarged.linking => {}
        (Some(_), _) => view.message = Some(format!("entity:{entity} isn't in this capture.")),
        (None, _) => {
            view.message = Some(format!(
                "entity:{entity} is a live entity of that run: it is in no capture to show."
            ))
        }
    }
}

/// An outliner row clicked: its entity picked (in link mode, added to the links), whether or
/// not the capture has a row for it — the named root of a model usually has no box of its
/// own; its parts do.
/// Picks `entity` from the outliner: alone, or with `add` (Shift+click) added to the picks —
/// removed if it is one already, as Shift+click on the capture does. Linking, the same into
/// what to link.
pub(super) fn pick_entity(world: &mut World, entity: u64, add: bool) {
    let mut view = world.resource_mut::<RunsView>();
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    let opened = shown_open(enlarged, loaded);
    let rect = loaded
        .sidecar
        .as_ref()
        .and_then(|sidecar| crate::record::sidecar_row(sidecar, entity))
        .and_then(|row| rect_of(&row["bounding_box"]).or_else(|| rect_of(&row["rect"])))
        .unwrap_or_default();
    let pick = Pick {
        entity,
        label: label_in(loaded, entity),
        rect,
    };
    enlarged.open.extend(opened);
    enlarged.cursor = Some(entity);
    // Linking picks exactly as picking does, into its own list.
    let list = if enlarged.linking {
        &mut enlarged.links
    } else {
        &mut enlarged.picked
    };
    if add {
        match list.iter().position(|p| p.entity == entity) {
            Some(i) => {
                list.remove(i);
            }
            None => list.push(pick),
        }
    } else {
        *list = vec![pick];
    }
    enlarged.here = 0;
    enlarged.at = None;
}

/// The rows that show open now: kept open as the pick or the cursor moves on (the way to the
/// old one was open only as its way, and folding it shifted the rows under the pointer and
/// the keys).
fn shown_open(enlarged: &Enlarged, loaded: &Loaded) -> Vec<u64> {
    let (rows, _) = outliner_rows(enlarged, loaded, outliner_selection(enlarged), &|_| true);
    rows.iter()
        .filter(|row| row["expanded"] == json!(true))
        .filter_map(|row| row["entity"].as_u64())
        .collect()
}

/// The pointer entered an outliner row (`entered`) or left one (`left`: cleared only if it is
/// still the hovered one — the next row's enter may come first).
pub(super) fn hover_entity(world: &mut World, entered: Option<u64>, left: Option<u64>) {
    if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
        match (entered, left) {
            (Some(entity), _) => enlarged.hovered = Some(entity),
            (None, Some(entity)) if enlarged.hovered == Some(entity) => enlarged.hovered = None,
            _ => {}
        }
    }
}

/// An outliner row's +/−: folded if it shows its children, else opened.
pub(super) fn fold_entity(world: &mut World, entity: u64) {
    let mut view = world.resource_mut::<RunsView>();
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    // Whether its row shows open now (a search opens the way to each match by itself).
    let (rows, _) = outliner_rows(enlarged, loaded, outliner_selection(enlarged), &|_| true);
    let expanded = rows
        .iter()
        .any(|row| row["entity"].as_u64() == Some(entity) && row["expanded"] == json!(true));
    if expanded {
        enlarged.open.remove(&entity);
        enlarged.closed.insert(entity);
    } else {
        enlarged.closed.remove(&entity);
        enlarged.open.insert(entity);
    }
}

/// A new selection — by ↑ ↓, a click in the capture, a note's link — has its outliner row
/// scrolled into view (Bevy's `ScrollIntoView`, the least scroll that shows it), once the row
/// is laid out: a row just opened appears a frame or two later.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn reveal_selection(
    mut view: ResMut<RunsView>,
    rows: Query<(Entity, &HtmlElement, &ComputedNode)>,
    mut commands: Commands,
) {
    // `revealed` is scroll bookkeeping no template reads: written without marking the view
    // changed (a change rebuilds the Runs view's template value, `runs::update_context`).
    let Some(enlarged) = view.bypass_change_detection().enlarged.as_mut() else {
        return;
    };
    let selected = outliner_selection(enlarged);
    if selected == enlarged.revealed {
        return;
    }
    let Some(entity) = selected else {
        enlarged.revealed = None;
        return;
    };
    let id = format!("outline-{entity}");
    if let Some((row, ..)) = rows
        .iter()
        .find(|(_, element, node)| element.id.as_deref() == Some(&id) && node.size() != Vec2::ZERO)
    {
        commands.trigger(bevy::ui_widgets::ScrollIntoView { entity: row });
        enlarged.revealed = selected;
    }
}

/// The outliner's rows for `selected` (see [`Tree::rows`]).
fn outliner_rows(
    enlarged: &Enlarged,
    loaded: &Loaded,
    selected: Option<u64>,
    on_screen: &dyn Fn(u64) -> bool,
) -> (Vec<Value>, usize) {
    let picks = if enlarged.linking {
        &enlarged.links
    } else {
        &enlarged.picked
    };
    let picked: BTreeSet<u64> = picks.iter().map(|pick| pick.entity).collect();
    let (mut rows, hidden) = loaded.tree.rows(
        selected,
        &picked,
        &enlarged.open,
        &enlarged.closed,
        None,
        on_screen,
        enlarged.matches.as_ref(),
    );
    // The cursor's row: marked as such, and picked-looking only if it is a pick (the tree
    // marks `selected` as one, which it is only when the cursor is unset).
    if let Some(cursor) = enlarged.cursor {
        for row in &mut rows {
            if row["entity"].as_u64() == Some(cursor) {
                row["cursor"] = json!(true);
                row["selected"] = json!(picked.contains(&cursor));
            }
        }
    }
    (rows, hidden)
}

/// The filter field's id in `capture_note.html`.
const FILTER_FIELD: &str = "outline-filter";

/// The filter field's entity, if the note shows it.
fn filter_field<'a>(fields: impl IntoIterator<Item = (Entity, &'a HtmlElement)>) -> Option<Entity> {
    fields
        .into_iter()
        .find(|(_, element)| element.id.as_deref() == Some(FILTER_FIELD))
        .map(|(entity, _)| entity)
}

/// The filter field's text searched in the capture's index when it changes, or when another
/// capture loads under it (the field stays as the modal steps through Captures).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn read_filter(
    mut view: ResMut<RunsView>,
    fields: Query<(&HtmlElement, &bevy::text::EditableText)>,
) {
    let text = fields
        .iter()
        .find(|(element, _)| element.id.as_deref() == Some(FILTER_FIELD))
        .map(|(_, editable)| editable.value().to_string())
        .unwrap_or_default();
    // Compared before `as_mut`, which marks the view changed (and a change rebuilds the Runs
    // view's template value, `runs::update_context`) every frame.
    let Some(enlarged) = view.enlarged.as_ref() else {
        return;
    };
    if enlarged.loaded.is_none() || (enlarged.searched && text == enlarged.filter) {
        return;
    }
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    let Some(loaded) = &enlarged.loaded else {
        return;
    };
    enlarged.matches = loaded.index.search(&text);
    enlarged.filter = text;
    enlarged.searched = true;
}

/// Whether the filter field has the focus, for the next frame's keys: Bevy's text input may
/// already have let go of it (Esc) by the time this frame's keys are read.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn note_filter_focus(
    mut view: ResMut<RunsView>,
    focus: Option<Res<bevy::input_focus::InputFocus>>,
    fields: Query<(Entity, &HtmlElement)>,
) {
    // Read first, written only on a change: `as_mut` through `ResMut` marks the whole view
    // changed, and its template's value is rebuilt on every change (`runs::update_context`).
    let Some(was) = view
        .enlarged
        .as_ref()
        .map(|enlarged| enlarged.filter_focused)
    else {
        return;
    };
    let field = filter_field(fields);
    let focused = field.is_some() && focus.and_then(|focus| focus.get()) == field;
    if was != focused
        && let Some(enlarged) = view.enlarged.as_mut()
    {
        enlarged.filter_focused = focused;
    }
}

/// Esc in the filter field, or a press on the capture: the field lets go of the focus, so
/// ← → step through Captures again.
/// `/`: the filter field takes the focus (shown, as a keyboard focus is), to type a search.
pub(super) fn focus_filter(world: &mut World) {
    let field = {
        let mut fields = world.query::<(Entity, &HtmlElement)>();
        filter_field(fields.iter(world))
    };
    if let Some(field) = field {
        world.insert_resource(bevy::input_focus::InputFocus::from_entity(field));
        world.insert_resource(bevy::input_focus::InputFocusVisible(true));
    }
}

pub(super) fn blur_filter(world: &mut World) {
    let field = {
        let mut fields = world.query::<(Entity, &HtmlElement)>();
        filter_field(fields.iter(world))
    };
    if let Some(mut focus) = world.get_resource_mut::<bevy::input_focus::InputFocus>()
        && field.is_some()
        && focus.get() == field
    {
        focus.clear();
    }
}

/// ↑ ↓ walk the outliner: its cursor moves to the row above or below (from the last pick, or
/// with none to the first or the last row); Enter picks it ([`select_cursor`]).
pub(super) fn step_outliner(world: &mut World, step: i32) {
    let next = {
        let view = world.resource::<RunsView>();
        let Some(enlarged) = view.enlarged.as_ref() else {
            return;
        };
        let Some(loaded) = enlarged.loaded.as_ref() else {
            return;
        };
        let selected = outliner_selection(enlarged);
        let (rows, _) = outliner_rows(enlarged, loaded, selected, &|_| true);
        // A search on: only its matches, not the ancestors shown around them.
        let filtering = enlarged.matches.is_some();
        let entities: Vec<u64> = rows
            .iter()
            .filter(|row| !filtering || row["match"] == json!(true))
            .filter_map(|row| row["entity"].as_u64())
            .collect();
        if entities.is_empty() {
            return;
        }
        let at = selected.and_then(|selected| entities.iter().position(|&e| e == selected));
        let index = match (at, step < 0) {
            (None, false) => 0,
            (None, true) => entities.len() - 1,
            (Some(at), true) => at.saturating_sub(1),
            (Some(at), false) => (at + 1).min(entities.len() - 1),
        };
        entities[index]
    };
    let mut view = world.resource_mut::<RunsView>();
    let Some(enlarged) = view.enlarged.as_mut() else {
        return;
    };
    if let Some(loaded) = &enlarged.loaded {
        let opened = shown_open(enlarged, loaded);
        enlarged.open.extend(opened);
    }
    enlarged.cursor = Some(next);
}

/// Clear picks: none picked, and the outliner's cursor gone with them.
pub(super) fn unpick(world: &mut World) {
    if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
        enlarged.picked.clear();
        enlarged.cursor = None;
    }
}

/// Enter: the outliner's cursor picked alone; Shift+Enter (`add`): added to the picks, or
/// removed if it is one, as Shift+click does. Searching, a cursor off the matches gives way to
/// the best match, and the search field lets go of the focus.
pub(super) fn select_cursor(world: &mut World, add: bool) {
    let target = {
        let view = world.resource::<RunsView>();
        let Some(enlarged) = view.enlarged.as_ref() else {
            return;
        };
        let Some(loaded) = enlarged.loaded.as_ref() else {
            return;
        };
        let (rows, _) = outliner_rows(enlarged, loaded, outliner_selection(enlarged), &|_| true);
        let filtering = enlarged.matches.is_some();
        let candidates: Vec<u64> = rows
            .iter()
            .filter(|row| !filtering || row["match"] == json!(true))
            .filter_map(|row| row["entity"].as_u64())
            .collect();
        match enlarged.cursor {
            Some(cursor) if candidates.contains(&cursor) => Some(cursor),
            _ if filtering => candidates.first().copied(),
            _ => None,
        }
    };
    if let Some(target) = target {
        pick_entity(world, target, add);
    }
    blur_filter(world);
}

/// The entity the outliner is about: its cursor, else the last pick (in link mode, the last
/// link).
fn outliner_selection(enlarged: &Enlarged) -> Option<u64> {
    let picks = if enlarged.linking {
        &enlarged.links
    } else {
        &enlarged.picked
    };
    enlarged
        .cursor
        .or_else(|| picks.last().map(|pick| pick.entity))
}

/// The image's handle, the picks' labels and both templates' values (for tests).
#[cfg(test)]
pub(in crate::overlay) fn modal_state(world: &mut World) -> Option<Value> {
    let view = world.resource::<RunsView>();
    let (mut bar, note) = contexts(view)?;
    let labels = world
        .resource::<crate::overlay::bindings::Bindings>()
        .labels();
    bar["help_lines"] = json!(help_lines(bar["exact"].as_bool().unwrap_or(false), labels));
    let picked: Vec<&str> = view
        .enlarged
        .as_ref()?
        .picked
        .iter()
        .map(|p| p.label.as_str())
        .collect();
    Some(json!({"bar": bar, "note": note, "picked": picked}))
}

/// The modal as it is while capture `index` decodes: nothing loaded, the decode not done.
#[cfg(test)]
pub(in crate::overlay) fn pretend_decoding(world: &mut World, index: usize) {
    if let Some(enlarged) = world.resource_mut::<RunsView>().enlarged.as_mut() {
        enlarged.index = index;
        enlarged.loaded = None;
        enlarged.task = None;
    }
}

/// The bar's label as its template shows it now (not as [`contexts`] would make it).
#[cfg(test)]
pub(in crate::overlay) fn shown_label(world: &mut World) -> Option<String> {
    let mut bars = world.query_filtered::<&TemplateContext, With<ModalBar>>();
    let context = bars.iter(world).next()?;
    context
        .get("label")
        .and_then(|label| label.as_str().map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The modal's capture is as large as the room allows, at the capture's aspect: limited
    /// by the height for a wide room, by the width for a tall one, and scaled up when small.
    /// Zooming keeps the capture's point under the pointer where the image can move there,
    /// stays between fitted and `MAX_ZOOM`, and the pan never shows past the image's edges.
    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        let (room, center, fitted) = (
            Vec2::new(800.0, 400.0),
            Vec2::new(400.0, 200.0),
            Vec2::new(711.0, 400.0),
        );
        // At the center: no pan.
        let (zoom, pan) = zoom_at((1.0, Vec2::ZERO), 2.0, center, fitted, room, center);
        assert_eq!((zoom, pan), (2.0, Vec2::ZERO));
        // Off center: the point under the pointer stays.
        let at = Vec2::new(500.0, 250.0);
        let (zoom, pan) = zoom_at((1.0, Vec2::ZERO), 2.0, at, fitted, room, center);
        let image_min = center + pan - fitted * zoom / 2.0;
        let before = (at - (center - fitted / 2.0)) / fitted;
        let after = (at - image_min) / (fitted * zoom);
        assert!(before.distance(after) < 1e-4, "{before} {after}");
        // Limits: never past MAX_ZOOM, back to the fitted view (no pan) at 1.
        assert_eq!(
            zoom_at((7.0, pan), 4.0, at, fitted, room, center).0,
            MAX_ZOOM
        );
        assert_eq!(
            zoom_at((2.0, pan), 0.25, at, fitted, room, center),
            (1.0, Vec2::ZERO)
        );
        // A pan stops at the image's edge, and not at all along an axis it fits.
        assert_eq!(
            clamp_pan(Vec2::new(900.0, 50.0), Vec2::new(1000.0, 300.0), room),
            Vec2::new(100.0, 0.0)
        );
    }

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

    /// UI first, then entities, smallest box first; containers without text, boxes covering
    /// most of the capture and boxes that miss are left out.
    #[test]
    fn a_click_picks_from_the_sidecar_smallest_first() {
        let sidecar = json!({
            "entities": [
                {"entity": 1, "name": "wall", "bounding_box": [0, 0, 600, 300]},
                {"entity": 2, "name": "barrel", "bounding_box": [100, 100, 40, 60]},
                {"entity": 3, "bounding_box": [90, 90, 100, 100]},
                {"entity": 4, "name": "ground", "bounding_box": [0, 0, 640, 480]},
                {"entity": 5, "name": "far", "bounding_box": [400, 400, 10, 10]},
            ],
            "ui": [
                {"entity": 10, "rect": [0, 0, 640, 480]},
                {"entity": 11, "rect": [80, 80, 200, 40]},
                {"entity": 12, "rect": [100, 100, 80, 20], "text": "Gold 3"},
            ],
        });
        let labels: Vec<String> =
            candidates(&sidecar, UVec2::new(640, 480), Vec2::new(110.0, 110.0))
                .into_iter()
                .map(|pick| pick.label)
                .collect();
        // An unnamed entity by its index and generation (this fixture's 3 isn't a real
        // entity's bits, so its index reads large).
        assert_eq!(
            labels,
            [
                "“Gold 3”",
                "barrel",
                &format!("entity {}", entity_text(3)),
                "wall"
            ]
        );
        assert!(candidates(&sidecar, UVec2::new(640, 480), Vec2::new(630.0, 470.0)).is_empty());
        assert!(candidates(&json!({}), UVec2::new(640, 480), Vec2::ZERO).is_empty());
        // Hostile rows: no panic, nothing picked.
        let odd = json!({"entities": [{"entity": "x", "bounding_box": [0, 0, 9, 9]},
                                      {"entity": 1, "bounding_box": [0, 0]},
                                      {"entity": 2, "bounding_box": [0, 0, -5, 5]},
                                      {"entity": 3, "bounding_box": "nope"}],
                         "ui": 7});
        assert!(candidates(&odd, UVec2::new(640, 480), Vec2::new(1.0, 1.0)).is_empty());
    }

    /// Every view of a Capture finds its ids view: the plain view and the ids view itself,
    /// and the views taken after the ids one (depth, normals, wireframe, physics), which
    /// looked only forward and fell back to boxes. A view of the next Capture, which has no
    /// ids view, doesn't borrow the previous Capture's.
    #[test]
    fn every_view_of_a_capture_finds_its_ids_view() {
        let dir = crate::brp::tests::test_run_dir().join("captures");
        std::fs::create_dir_all(&dir).unwrap();
        let views = [
            "plain",
            "ids",
            "depth",
            "normals",
            "wireframe",
            "physics",
            "plain",
            "depth",
        ];
        let paths: Vec<PathBuf> = views
            .iter()
            .enumerate()
            .map(|(i, view)| {
                let path = dir.join(format!("{}-human-{view}.png", 1500 + i));
                let mut sidecar = json!({"debug_view": view});
                if *view == "ids" {
                    let png = crate::ids::encode_png(vec![1; 4 * 2], [4, 2]).unwrap();
                    std::fs::write(&path, png).unwrap();
                    sidecar["ids"] = json!({"rows": [{"entity": 42, "pixels": 8}]});
                }
                std::fs::write(path.with_extension("json"), sidecar.to_string()).unwrap();
                path
            })
            .collect();
        let found = |index: usize| {
            let preceding: Vec<PathBuf> = paths[..index].iter().rev().cloned().collect();
            let following = &paths[index + 1..];
            ids_for(
                &paths[index],
                read_sidecar(&paths[index]).as_ref(),
                &preceding,
                following,
            )
            .and_then(|ids| ids.entity(1))
        };
        for (index, view) in views.iter().enumerate().take(6) {
            assert_eq!(found(index), Some(42), "{view} ({index})");
        }
        assert_eq!(found(6), None, "the next Capture's plain view");
        assert_eq!(found(7), None, "the next Capture's depth view");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
