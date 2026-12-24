//! Scrolling panels for the overlay's templates (the Runs view's list and detail): two custom
//! elements, after bevy_markup's demo (`examples/demo/shell.rs`), which keeps scrollbars app
//! code — the library has none.
//!
//! - `is="harness-scroll"`: the element (CSS `overflow-y: scroll`) gets Bevy's `ScrollArea`,
//!   which scrolls it by the wheel or trackpad over it.
//! - `<div class="scrollbar" is="harness-scrollbar" data-target="<id>">` with a
//!   `.scroll-thumb` child: a track beside the scrolling element with that `id` — a
//!   `harness-scroll` element, or a `<textarea>`, whose text scrolls inside it (its
//!   `EditableText` viewport; the wheel over it scrolls it too, [`scroll_field`]). The
//!   `scrollbar` macro (`scrollbar.html`) writes one.
//!   [`update_scrollbars`] measures every target each frame into [`Scrollbars`], which the
//!   template reads (`scroll["<id>"]`: `show`, the thumb's `top` and `height` in % of the
//!   track, `dragging`) — template values, not `Node` writes: a `:hover` restyle rebuilds an
//!   element's `Node` from its CSS, so a written `top` wouldn't survive hovering the thumb.
//!   Dragging the thumb scrolls by the same fraction of the content; pressing the track pages
//!   toward the pointer.
//!
//! The names carry the `harness-` prefix because bevy_markup's element names are global and a
//! later definition replaces an earlier one: a game's own `scrollbar` element stays its own.

use std::collections::BTreeMap;

use bevy::ecs::system::SystemParam;
use bevy::picking::events::{
    PointerDrag, PointerDragEnd, PointerDragStart, PointerPress, PointerScroll,
};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit, TextLayoutInfo};
use bevy::ui::UiGlobalTransform;
use bevy::ui_widgets::ScrollArea;
use bevy_markup::prelude::{ElementConnected, HtmlCustomElementsExt, HtmlElement, HtmlElements};
use serde::Serialize;

pub(super) fn install(app: &mut App) {
    if !app.is_plugin_added::<bevy::ui_widgets::ScrollAreaPlugin>() {
        app.add_plugins(bevy::ui_widgets::ScrollAreaPlugin);
    }
    app.init_resource::<Scrollbars>()
        .define_html_element("harness-scroll", scroll_area)
        .define_html_element("harness-scrollbar", scrollbar)
        .add_observer(start_thumb_drag)
        .add_observer(end_thumb_drag)
        .add_observer(drag_thumb)
        .add_observer(press_track)
        .add_observer(scroll_field)
        .add_systems(
            PostUpdate,
            update_scrollbars
                .in_set(ScrollbarsMeasured)
                .before(bevy_markup::prelude::HtmlUiSystems::Render),
        );
}

/// [`Scrollbars`] is measured for this frame: templates that show it run after.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ScrollbarsMeasured;

/// Every overlay scrollbar's template values, by its target's `id`.
#[derive(Resource, Default)]
pub(super) struct Scrollbars {
    pub(super) states: BTreeMap<String, ScrollbarState>,
    /// The target whose thumb is being dragged (`.dragging` while the pointer is off it).
    dragged: Option<String>,
}

#[derive(Serialize, Clone, Copy, PartialEq, Default, Debug)]
pub(super) struct ScrollbarState {
    /// The target overflows: the track shows.
    pub(super) show: bool,
    /// The thumb's `top` and `height`, in % of the track.
    pub(super) top: f32,
    pub(super) height: f32,
    pub(super) dragging: bool,
}

/// A scrollbar track: the `id` it follows, in its template.
#[derive(Component)]
struct HarnessScrollbar {
    root: Entity,
    target: String,
}

fn scroll_area(element: In<ElementConnected>, mut commands: Commands) {
    commands.entity(element.entity).insert(ScrollArea);
}

fn scrollbar(track: In<ElementConnected>, mut commands: Commands) {
    if let Some(target) = track.data("target") {
        commands.entity(track.entity).insert(HarnessScrollbar {
            root: track.root,
            target: target.to_owned(),
        });
    }
}

/// A scrollbar's target: a scroll area (`ScrollPosition`), or a text field, which scrolls
/// its text inside itself (`EditableText::viewport`, in the text layout's units).
#[derive(SystemParam)]
struct Targets<'w, 's> {
    html: HtmlElements<'w, 's>,
    areas:
        Query<'w, 's, (&'static mut ScrollPosition, &'static ComputedNode), Without<EditableText>>,
    fields: Query<'w, 's, (&'static mut EditableText, &'static TextLayoutInfo)>,
}

/// A target's scroll position, visible height and content height, in its own units.
#[derive(Clone, Copy)]
struct Measured {
    scroll: f32,
    visible: f32,
    content: f32,
}

impl Targets<'_, '_> {
    fn target(&self, track: &HarnessScrollbar) -> Option<Entity> {
        self.html.by_id(track.root, &track.target)
    }

    fn measure(&self, target: Entity) -> Option<Measured> {
        if let Ok((text, layout)) = self.fields.get(target) {
            return Some(Measured {
                scroll: text.viewport.offset.y,
                visible: text.viewport.size.y,
                content: layout.size.y,
            });
        }
        let (scroll, node) = self.areas.get(target).ok()?;
        let scale = node.inverse_scale_factor;
        Some(Measured {
            scroll: scroll.y,
            visible: node.size.y * scale,
            content: node.content_size.y * scale,
        })
    }

    /// Scrolls `target` to `y` (its own units), within its content.
    fn scroll_to(&mut self, target: Entity, y: f32) {
        let Some(measured) = self.measure(target) else {
            return;
        };
        let y = y.clamp(0.0, (measured.content - measured.visible).max(0.0));
        if let Ok((mut text, _)) = self.fields.get_mut(target) {
            // The widget's own edit: it keeps the viewport inside the layout.
            text.queue_edit(TextEdit::ScrollBy(Vec2::new(0.0, y - measured.scroll)));
        } else if let Ok((mut position, _)) = self.areas.get_mut(target) {
            position.y = y;
        }
    }
}

/// The thumb for a scroll state: `None` when the content fits.
pub(super) fn thumb(scroll: f32, visible: f32, content: f32) -> Option<(f32, f32)> {
    if content <= visible + 0.5 || content <= 0.0 {
        return None;
    }
    // Rounded to 0.1 %, so the template re-renders only when the thumb visibly moves.
    let round = |percent: f32| (percent * 10.0).round() / 10.0;
    let height = (visible / content * 100.0).max(8.0);
    let top = (scroll.clamp(0.0, content - visible) / (content - visible)) * (100.0 - height);
    Some((round(top), round(height)))
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_scrollbars(
    tracks: Query<&HarnessScrollbar>,
    targets: Targets,
    mut scrollbars: ResMut<Scrollbars>,
) {
    let mut states = BTreeMap::new();
    for track in &tracks {
        let Some(m) = targets.target(track).and_then(|t| targets.measure(t)) else {
            continue;
        };
        let state = match thumb(m.scroll, m.visible, m.content) {
            Some((top, height)) => ScrollbarState {
                show: true,
                top,
                height,
                dragging: scrollbars.dragged.as_deref() == Some(track.target.as_str()),
            },
            None => ScrollbarState::default(),
        };
        states.insert(track.target.clone(), state);
    }
    if scrollbars.states != states {
        scrollbars.states = states;
    }
}

/// The track of a thumb entity (its parent), if it is a `.scroll-thumb`.
fn track_of_thumb<'a>(
    entity: Entity,
    elements: &Query<&HtmlElement>,
    parents: &Query<&ChildOf>,
    tracks: &'a Query<(&HarnessScrollbar, &ComputedNode, &UiGlobalTransform)>,
) -> Option<(&'a HarnessScrollbar, &'a ComputedNode)> {
    let is_thumb = elements
        .get(entity)
        .is_ok_and(|element| element.classes.iter().any(|class| class == "scroll-thumb"));
    if !is_thumb {
        return None;
    }
    let parent = parents.get(entity).ok()?.parent();
    tracks
        .get(parent)
        .ok()
        .map(|(track, node, _)| (track, node))
}

fn start_thumb_drag(
    drag: On<PointerDragStart>,
    elements: Query<&HtmlElement>,
    parents: Query<&ChildOf>,
    tracks: Query<(&HarnessScrollbar, &ComputedNode, &UiGlobalTransform)>,
    mut scrollbars: ResMut<Scrollbars>,
) {
    if let Some((track, _)) = track_of_thumb(drag.entity, &elements, &parents, &tracks) {
        scrollbars.dragged = Some(track.target.clone());
    }
}

fn end_thumb_drag(drag: On<PointerDragEnd>, mut scrollbars: ResMut<Scrollbars>) {
    if drag.original_event_target() == drag.entity && scrollbars.dragged.is_some() {
        scrollbars.dragged = None;
    }
}

/// Dragging a thumb scrolls its target by the same fraction of the content.
fn drag_thumb(
    drag: On<PointerDrag>,
    elements: Query<&HtmlElement>,
    parents: Query<&ChildOf>,
    tracks: Query<(&HarnessScrollbar, &ComputedNode, &UiGlobalTransform)>,
    mut targets: Targets,
) {
    let Some((track, track_node)) = track_of_thumb(drag.entity, &elements, &parents, &tracks)
    else {
        return;
    };
    let Some(target) = targets.target(track) else {
        return;
    };
    let Some(m) = targets.measure(target) else {
        return;
    };
    let track_height = track_node.size.y * track_node.inverse_scale_factor;
    if track_height <= 0.0 {
        return;
    }
    targets.scroll_to(target, m.scroll + drag.delta.y * m.content / track_height);
}

/// Pressing the track (not its thumb) pages toward the pointer.
fn press_track(
    press: On<PointerPress>,
    tracks: Query<(&HarnessScrollbar, &ComputedNode, &UiGlobalTransform)>,
    mut targets: Targets,
) {
    if press.original_event_target() != press.entity || press.button != PointerButton::Primary {
        return;
    }
    let Ok((track, track_node, transform)) = tracks.get(press.entity) else {
        return;
    };
    let Some(target) = targets.target(track) else {
        return;
    };
    let Some(m) = targets.measure(target) else {
        return;
    };
    if m.content <= 0.0 {
        return;
    }
    // The pointer is logical pixels; the track's transform is physical.
    let scale = track_node.inverse_scale_factor;
    let track_height = track_node.size.y * scale;
    let track_top = transform.translation.y * scale - track_height / 2.0;
    let thumb_middle = track_top + (m.scroll + m.visible / 2.0) / m.content * track_height;
    let direction = if press.pointer.position.y < thumb_middle {
        -1.0
    } else {
        1.0
    };
    targets.scroll_to(target, m.scroll + direction * m.visible * 0.8);
}

/// The wheel over one of the overlay's text fields scrolls its text (Bevy's text input
/// scrolls only to keep the cursor in view).
fn scroll_field(
    mut scroll: On<PointerScroll>,
    overlay: Query<(), With<crate::brp::HarnessUi>>,
    ratio: Res<bevy::input::mouse::MouseScrollPixelsPerLine>,
    mut fields: Query<(&mut EditableText, &TextLayoutInfo)>,
) {
    if !overlay.contains(scroll.entity) {
        return;
    }
    let Ok((mut text, layout)) = fields.get_mut(scroll.entity) else {
        return;
    };
    scroll.propagate(false);
    let delta = scroll.to_pixels(&ratio).y * layout.scale_factor;
    text.queue_edit(TextEdit::ScrollBy(Vec2::new(0.0, -delta)));
}

#[cfg(test)]
mod tests {
    use super::thumb;

    /// No thumb when the content fits; the thumb's height is the visible fraction (at least
    /// 8 %) and it travels the rest of the track, top at 0 and bottom at 100 %.
    #[test]
    fn the_thumb_is_the_visible_part() {
        assert_eq!(thumb(0.0, 400.0, 400.0), None);
        assert_eq!(thumb(0.0, 400.0, 800.0), Some((0.0, 50.0)));
        assert_eq!(thumb(400.0, 400.0, 800.0), Some((50.0, 50.0)));
        assert_eq!(thumb(200.0, 400.0, 800.0), Some((25.0, 50.0)));
        let (top, height) = thumb(1e9, 100.0, 10_000.0).unwrap();
        assert_eq!((top, height), (92.0, 8.0));
    }
}
