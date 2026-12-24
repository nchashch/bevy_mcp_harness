//! Tooltips on the overlay's buttons: what each does and its key, from a `data-hint`
//! attribute. A short rest of the pointer on the button shows it by the pointer: below and
//! right of it, left of it near the window's right edge, above it near the foot
//! ([`place`]), never off the window. It stays where it opened, so the pointer can go onto
//! it (a click there copies its text, `copy.rs`). It stays while the pointer hasn't moved
//! since it opened or is on it, and goes [`HINT_LINGER_SECS`] after the pointer is neither
//! ([`hint_expired`]), or at once on a press anywhere off it (empty space included); another
//! button's rest replaces it. Its text wraps at a width it is measured with (the
//! template's `max-width`, at most the window's): a width the panel only clamped afterwards
//! left the text one line long, over the panel's edge and off the screen.
//!
//! The harness's own, not bevy_markup's `data-tooltip`: that one is configured by one global
//! resource (`HtmlTooltips`), which is the game's to set — the overlay setting it would take
//! the game's tooltips over, or lose its own to the game's.

use bevy::input::ButtonState;
use bevy::input::mouse::MouseButtonInput;
use bevy::input::touch::{TouchInput, TouchPhase};
use bevy::picking::hover::HoverMap;
use bevy::picking::pointer::{PointerId, PointerLocation};
use bevy::prelude::*;
use bevy::ui::{UiGlobalTransform, UiTransform, Val2};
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

/// How long a hint stays after the pointer moved away from where it opened and off the
/// panel (real seconds).
pub(crate) const HINT_LINGER_SECS: f64 = 2.0;

/// Where a hint waits until it has been laid out once (it has no size before).
const OFF_SCREEN: f32 = -100_000.0;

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
pub(crate) struct Hint {
    element: Entity,
    /// Where the pointer was when it opened, in logical pixels of the window: the panel is
    /// placed from it and stays there.
    pointer: Vec2,
    /// Since when the pointer has moved and is off the panel (real seconds).
    leaving: Option<f64>,
}

/// The overlay element under the pointer that has a hint, and since when (real seconds);
/// the element whose hint went by itself (shown again once the pointer leaves it).
#[derive(Resource, Default)]
struct Hovered {
    at: Option<(Entity, f64)>,
    dismissed: Option<Entity>,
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

/// The pointer's position in the window (logical px): the mouse's, else the first pointer
/// that has one.
pub(crate) fn pointer_position(pointers: &Query<(&PointerId, &PointerLocation)>) -> Option<Vec2> {
    let at = |(_, location): (&PointerId, &PointerLocation)| {
        location.location.as_ref().map(|location| location.position)
    };
    pointers
        .iter()
        .find(|(id, _)| **id == PointerId::Mouse)
        .and_then(at)
        .or_else(|| pointers.iter().find_map(at))
}

/// Where this frame's presses landed (logical px): a mouse press at `pointer`, a touch
/// where it started. Raw input, not picking: a press on empty space hits nothing, so
/// picking reports none.
pub(crate) fn presses(
    pointer: Option<Vec2>,
    buttons: &mut MessageReader<MouseButtonInput>,
    touches: &mut MessageReader<TouchInput>,
) -> Vec<Option<Vec2>> {
    let mut presses: Vec<Option<Vec2>> = buttons
        .read()
        .filter(|press| press.state == ButtonState::Pressed)
        .map(|_| pointer)
        .collect();
    presses.extend(
        touches
            .read()
            .filter(|touch| touch.phase == TouchPhase::Started)
            .map(|touch| Some(touch.position)),
    );
    presses
}

/// Whether a hint stays: the pointer hasn't moved since it opened, or is on it; else it
/// goes [`HINT_LINGER_SECS`] after the pointer first was neither. `leaving` keeps when that
/// was; `true` when the hint should go now.
pub(crate) fn hint_expired(
    anchor: Vec2,
    panel: Option<Rect>,
    pointer: Option<Vec2>,
    leaving: &mut Option<f64>,
    now: f64,
) -> bool {
    let still = pointer.is_some_and(|at| at.distance(anchor) < 0.5);
    let over = pointer
        .zip(panel)
        .is_some_and(|(at, panel)| panel.contains(at));
    if still || over {
        *leaving = None;
        return false;
    }
    now - *leaving.get_or_insert(now) >= HINT_LINGER_SECS
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn show_hints(
    mut commands: Commands,
    time: Res<Time<Real>>,
    hover_map: Option<Res<HoverMap>>,
    elements: Query<(&HtmlElement, Has<HarnessUi>)>,
    parents: Query<&ChildOf>,
    mut hovered: ResMut<Hovered>,
    mut hints: Query<(
        Entity,
        &mut Hint,
        &mut TemplateContext,
        &ComputedNode,
        &UiGlobalTransform,
    )>,
    pointers: Query<(&PointerId, &PointerLocation)>,
    assets: Res<AssetServer>,
    (scale, cameras, windows): Viewport,
    (mut buttons, mut touches): (MessageReader<MouseButtonInput>, MessageReader<TouchInput>),
) {
    let now = time.elapsed_secs_f64();
    let pointer = pointer_position(&pointers);
    // Where this frame's presses landed (logical px; a mouse press at the pointer): one off
    // the hint dismisses it at once. Raw input, not picking: a press on empty space hits
    // nothing, so picking reports none.
    let presses = presses(pointer, &mut buttons, &mut touches);
    let under = hover_map.as_ref().and_then(|map| {
        map.values()
            .flat_map(|hits| hits.keys())
            .find_map(|&hit| hinted(hit, &elements, &parents))
    });
    // The rest starts over on another element; a dismissed hint shows again only after
    // the pointer has left its element.
    match (&under, hovered.at) {
        (Some((element, _)), Some((was, _))) if *element == was => {}
        (Some((element, _)), _) => hovered.at = Some((*element, now)),
        (None, _) => hovered.at = None,
    }
    if hovered.dismissed.is_some()
        && under.as_ref().map(|(element, _)| *element) != hovered.dismissed
    {
        hovered.dismissed = None;
    }
    let wanted = under.filter(|(element, _)| {
        hovered.dismissed != Some(*element)
            && hovered
                .at
                .is_some_and(|(_, since)| now - since >= f64::from(HINT_DELAY_SECS))
    });
    let mut shown = false;
    for (entity, mut hint, mut context, node, at) in &mut hints {
        // Another element's rest is done: its hint replaces this one.
        if wanted
            .as_ref()
            .is_some_and(|(element, _)| *element != hint.element)
        {
            commands.entity(entity).despawn();
            continue;
        }
        // Its element gone (an update replaced it): the hint goes with it.
        let Some(text) = elements
            .get(hint.element)
            .ok()
            .and_then(|(element, _)| element.dataset.get("hint"))
            .map(|text| text.trim().chars().take(MAX_HINT_CHARS).collect::<String>())
            .filter(|text| !text.is_empty())
        else {
            commands.entity(entity).despawn();
            continue;
        };
        let size = node.size() * node.inverse_scale_factor();
        let panel = (size != Vec2::ZERO)
            .then(|| Rect::from_center_size(at.translation * node.inverse_scale_factor(), size));
        let anchor = hint.pointer;
        let pressed_off = presses
            .iter()
            .any(|at| at.zip(panel).is_none_or(|(at, panel)| !panel.contains(at)));
        if pressed_off || hint_expired(anchor, panel, pointer, &mut hint.leaving, now) {
            hovered.dismissed = Some(hint.element);
            commands.entity(entity).despawn();
            continue;
        }
        shown |= wanted
            .as_ref()
            .is_none_or(|(element, _)| *element == hint.element);
        if context.get("text").and_then(|value| value.as_str()) != Some(text.as_str()) {
            context.insert("text", &text);
        }
    }
    if let (Some((element, text)), false) = (wanted, shown) {
        commands.spawn((
            Hint {
                element,
                // Pinned where it opened: the pointer can go onto it.
                pointer: pointer.unwrap_or_default(),
                leaving: None,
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
            // Laid out at the window's corner, so its size never depends on where it is,
            // and moved by its transform ([`place_hints`]); off the screen until it has a
            // size (`hide_for_capture` owns every overlay root's `Visibility`).
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                ..default()
            },
            UiTransform {
                translation: Val2::px(OFF_SCREEN, OFF_SCREEN),
                ..UiTransform::IDENTITY
            },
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
/// template), and its panel by where it opened at the size it was laid out at last frame —
/// on the screen once it has one.
#[allow(clippy::type_complexity)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn place_hints(
    scale: Res<OverlayScale>,
    cameras: Query<(&Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut hints: Query<(&Hint, &ComputedNode, &mut UiTransform, &mut TemplateContext)>,
) {
    let Some(viewport) = super::overlay_viewport(&cameras, &windows) else {
        return;
    };
    let width = text_width(viewport, scale.0);
    for (hint, node, mut transform, mut context) in &mut hints {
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

#[cfg(test)]
mod linger_tests {
    use super::*;

    #[test]
    fn a_hint_stays_while_the_pointer_is_still_or_on_it() {
        let anchor = Vec2::new(100.0, 100.0);
        let panel = Some(Rect::new(114.0, 120.0, 400.0, 160.0));
        let mut leaving = None;
        // Not moved: stays however long.
        assert!(!hint_expired(
            anchor,
            panel,
            Some(anchor),
            &mut leaving,
            0.0
        ));
        assert!(!hint_expired(
            anchor,
            panel,
            Some(anchor),
            &mut leaving,
            60.0
        ));
        // Moved, off the panel: goes two seconds later, not before.
        let away = Some(Vec2::new(50.0, 50.0));
        assert!(!hint_expired(anchor, panel, away, &mut leaving, 61.0));
        assert!(!hint_expired(anchor, panel, away, &mut leaving, 62.9));
        // Onto the panel in time: stays, and the clock starts over.
        let on = Some(Vec2::new(200.0, 140.0));
        assert!(!hint_expired(anchor, panel, on, &mut leaving, 62.95));
        assert_eq!(leaving, None);
        assert!(!hint_expired(anchor, panel, on, &mut leaving, 100.0));
        assert!(!hint_expired(anchor, panel, away, &mut leaving, 101.0));
        assert!(hint_expired(anchor, panel, away, &mut leaving, 103.0));
        // No pointer at all (it left the window): as moved away.
        let mut leaving = None;
        assert!(!hint_expired(anchor, panel, None, &mut leaving, 0.0));
        assert!(hint_expired(
            anchor,
            panel,
            None,
            &mut leaving,
            HINT_LINGER_SECS
        ));
    }
}
