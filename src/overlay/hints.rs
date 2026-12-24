//! Tooltips on the overlay's buttons: what each does and its key, from a `data-hint`
//! attribute. A short rest of the pointer on the button shows it by the pointer: below and
//! right of it, left of it near the window's right edge, above it near the foot
//! ([`place`]), never off the window. Its text wraps at a width it is measured with (the
//! template's `max-width`, at most the window's): a width the panel only clamped afterwards
//! left the text one line long, over the panel's edge and off the screen.
//!
//! The harness's own, not bevy_markup's `data-tooltip`: that one is configured by one global
//! resource (`HtmlTooltips`), which is the game's to set — the overlay setting it would take
//! the game's tooltips over, or lose its own to the game's.

use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::{PointerId, PointerLocation};
use bevy::prelude::*;
use bevy::ui::{UiTransform, Val2};
use bevy::window::PrimaryWindow;
use bevy_markup::prelude::{HtmlElement, HtmlStylesheet, HtmlUi, TemplateContext};

use super::{OverlayRoot, OverlayScale, STYLESHEET};
use crate::brp::HarnessUi;

/// How long the pointer rests on a button before its hint shows (real time: the game is
/// usually paused). Shorter flashed hints across the panel as the pointer crossed it.
const HINT_DELAY_SECS: f32 = 0.45;

/// The widest a hint's text runs before it wraps, in pixels before the overlay's scale (the
/// panel adds its padding and border, `.hint-root`).
const HINT_TEXT_WIDTH: f32 = 322.0;

/// The panel's padding and border on both sides, before the scale (`.hint-root`).
const HINT_CHROME: f32 = 18.0;

/// Where the panel sits from the pointer: below and right of it, clear of the arrow.
const BELOW_RIGHT: Vec2 = Vec2::new(14.0, 20.0);

/// The gap to the pointer when the panel goes left of it or above it.
const BEFORE: f32 = 8.0;

/// The least room between the panel and the window's edges.
const MARGIN: f32 = 4.0;

/// The hint's longest text, in characters (the attribute is the overlay's own, but kept
/// bounded all the same).
const MAX_HINT_CHARS: usize = 240;

/// What finds the window's logical size, and the overlay's scale.
type Viewport<'w, 's> = (
    Res<'w, OverlayScale>,
    Query<'w, 's, (&'static Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    Query<'w, 's, &'static Window, With<PrimaryWindow>>,
);

/// A hint's root, and the element it is for.
#[derive(Component)]
pub(super) struct Hint {
    element: Entity,
    /// The pointer resting on it, in logical pixels of the window.
    pointer: Vec2,
}

/// The overlay element under the pointer that has a hint, and since when (real seconds).
#[derive(Resource, Default)]
struct Hovered {
    at: Option<(Entity, f64)>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<Hovered>()
        .add_systems(Update, show_hints)
        .add_systems(PostUpdate, place_hints.before(bevy::ui::UiSystems::Layout));
}

/// The nearest overlay element at or above `hit` with a `data-hint`.
fn hinted(
    hit: Entity,
    elements: &Query<(&HtmlElement, Has<HarnessUi>)>,
    parents: &Query<&ChildOf>,
) -> Option<(Entity, String)> {
    std::iter::once(hit)
        .chain(parents.iter_ancestors(hit))
        .find_map(|entity| {
            let (element, ours) = elements.get(entity).ok()?;
            let text = element.dataset.get("hint")?.trim();
            (ours && !text.is_empty())
                .then(|| (entity, text.chars().take(MAX_HINT_CHARS).collect()))
        })
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn show_hints(
    mut commands: Commands,
    time: Res<Time<Real>>,
    hover_map: Option<Res<HoverMap>>,
    elements: Query<(&HtmlElement, Has<HarnessUi>)>,
    parents: Query<&ChildOf>,
    mut hovered: ResMut<Hovered>,
    mut hints: Query<(Entity, &mut Hint, &mut TemplateContext)>,
    pointers: Query<(&PointerId, &PointerLocation)>,
    assets: Res<AssetServer>,
    (scale, cameras, windows): Viewport,
) {
    let now = time.elapsed_secs_f64();
    let under = hover_map.as_ref().and_then(|map| {
        map.iter().find_map(|(pointer, hits)| {
            hits.keys()
                .find_map(|&hit| hinted(hit, &elements, &parents))
                .map(|(element, text)| (element, text, *pointer))
        })
    });
    let at = |pointer: PointerId| {
        pointers
            .iter()
            .find(|(id, _)| **id == pointer)
            .and_then(|(_, location)| location.location.as_ref())
            .map(|location| location.position)
    };
    let under = under.map(|(element, text, pointer)| (element, text, at(pointer)));
    // The rest starts over on another element.
    match (&under, hovered.at) {
        (Some((element, ..)), Some((was, _))) if *element == was => {}
        (Some((element, ..)), _) => hovered.at = Some((*element, now)),
        (None, _) => hovered.at = None,
    }
    let wanted = under.filter(|_| {
        hovered
            .at
            .is_some_and(|(_, since)| now - since >= f64::from(HINT_DELAY_SECS))
    });
    let mut shown = false;
    for (entity, mut hint, mut context) in &mut hints {
        match &wanted {
            Some((element, text, pointer)) if hint.element == *element => {
                shown = true;
                if let Some(pointer) = pointer
                    && hint.pointer != *pointer
                {
                    hint.pointer = *pointer;
                }
                if context.get("text").and_then(|value| value.as_str()) != Some(text.as_str()) {
                    context.insert("text", text);
                }
            }
            _ => commands.entity(entity).despawn(),
        }
    }
    if let (Some((element, text, pointer)), false) = (wanted, shown) {
        commands.spawn((
            Hint {
                element,
                pointer: pointer.unwrap_or_default(),
            },
            OverlayRoot,
            HarnessUi,
            // Over everything of the overlay, the capture modal included.
            GlobalZIndex(i32::MAX),
            HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/hint.html")),
            HtmlStylesheet(assets.load(STYLESHEET)),
            // Spawned with its width: laid out once without one, it would show a frame wide.
            TemplateContext::new().with("text", &text).with(
                "width",
                &super::overlay_viewport(&cameras, &windows)
                    .map_or(HINT_TEXT_WIDTH * scale.0, |viewport| {
                        text_width(viewport, scale.0)
                    }),
            ),
            // The hint never takes the pointer: it would end its own hover.
            Pickable::IGNORE,
            // Laid out at the window's corner, so its size never depends on where it is,
            // and moved by its transform ([`place_hints`]); hidden until it has a size.
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                ..default()
            },
            UiTransform::IDENTITY,
            Visibility::Hidden,
        ));
    }
}

/// The widest a hint's text runs in a `viewport` (logical pixels): 322 px × scale, or what
/// the window leaves beside the panel's padding, border and margins.
fn text_width(viewport: Vec2, scale: f32) -> f32 {
    (HINT_TEXT_WIDTH * scale)
        .min(viewport.x - (2.0 * MARGIN + HINT_CHROME) * scale)
        .max(40.0)
        .floor()
}

/// Where a panel of `size` goes for a pointer at `pointer` in a `viewport` (logical pixels):
/// below and right of the pointer; left of it when it would cross the right edge, above it
/// when it would cross the foot; inside the window whatever happens.
pub(crate) fn place(pointer: Vec2, size: Vec2, viewport: Vec2, scale: f32) -> Vec2 {
    let margin = MARGIN * scale;
    let mut at = pointer + BELOW_RIGHT * scale;
    if at.x + size.x > viewport.x - margin {
        at.x = pointer.x - BEFORE * scale - size.x;
    }
    if at.y + size.y > viewport.y - margin {
        at.y = pointer.y - BEFORE * scale - size.y;
    }
    let most = (viewport - size - Vec2::splat(margin)).max(Vec2::splat(margin));
    at.clamp(Vec2::splat(margin), most)
}

/// `PostUpdate`, before layout: each hint's text width for the window (`width` in its
/// template), and its panel by the pointer at the size it was laid out at last frame —
/// shown once it has one.
#[allow(clippy::type_complexity)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn place_hints(
    scale: Res<OverlayScale>,
    cameras: Query<(&Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut hints: Query<(
        &Hint,
        &ComputedNode,
        &mut UiTransform,
        &mut Visibility,
        &mut TemplateContext,
    )>,
) {
    let Some(viewport) = super::overlay_viewport(&cameras, &windows) else {
        return;
    };
    let width = text_width(viewport, scale.0);
    for (hint, node, mut transform, mut visibility, mut context) in &mut hints {
        if context.get("width").and_then(|w| w.as_f64()) != Some(f64::from(width)) {
            context.insert("width", &width);
        }
        let size = node.size() * node.inverse_scale_factor();
        if size == Vec2::ZERO {
            continue;
        }
        let at = place(hint.pointer, size, viewport, scale.0);
        let translation = Val2::px(at.x, at.y);
        if transform.translation != translation {
            transform.translation = translation;
        }
        if *visibility != Visibility::Inherited {
            *visibility = Visibility::Inherited;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hint_goes_where_the_window_has_room_for_it() {
        let viewport = Vec2::new(800.0, 600.0);
        let size = Vec2::new(300.0, 80.0);
        let rect = |at: Vec2| Rect::from_corners(at, at + size);
        // Room everywhere: below and right of the pointer.
        let middle = Vec2::new(200.0, 200.0);
        assert_eq!(place(middle, size, viewport, 1.0), middle + BELOW_RIGHT);
        // The right edge: left of the pointer; the foot: above; the corner: both.
        for (pointer, left, above) in [
            (Vec2::new(700.0, 200.0), true, false),
            (Vec2::new(200.0, 580.0), false, true),
            (Vec2::new(790.0, 590.0), true, true),
        ] {
            let at = place(pointer, size, viewport, 1.0);
            let placed = rect(at);
            assert_eq!(placed.max.x <= pointer.x, left, "{pointer} → {placed:?}");
            assert_eq!(placed.max.y <= pointer.y, above, "{pointer} → {placed:?}");
            assert!(!placed.contains(pointer), "{pointer} → {placed:?}");
            assert!(
                placed.min.cmpge(Vec2::ZERO).all() && placed.max.cmple(viewport).all(),
                "{placed:?} on screen"
            );
        }
        // Wider than the room on either side: in the window all the same.
        let wide = Vec2::new(780.0, 80.0);
        let at = place(Vec2::new(400.0, 100.0), wide, viewport, 1.0);
        assert!(at.x >= 0.0 && at.x + wide.x <= viewport.x, "{at}");
        // The text's width leaves the panel's chrome room in a narrow window.
        assert_eq!(text_width(Vec2::new(1280.0, 800.0), 1.0), HINT_TEXT_WIDTH);
        let narrow = text_width(Vec2::new(300.0, 800.0), 1.0);
        assert!(narrow + HINT_CHROME + 2.0 * MARGIN <= 300.0, "{narrow}");
    }
}
