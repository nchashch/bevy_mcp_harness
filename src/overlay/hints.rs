//! Tooltips on the overlay's buttons: what each does and its key, from a `data-hint`
//! attribute. A short rest of the pointer on the button shows it beside the button
//! (bevy_markup's [`HtmlAnchor`]: below, flipping above at the window's foot).
//!
//! The harness's own, not bevy_markup's `data-tooltip`: that one is configured by one global
//! resource (`HtmlTooltips`), which is the game's to set — the overlay setting it would take
//! the game's tooltips over, or lose its own to the game's.

use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy_markup::prelude::{
    AnchorPlacement, HtmlAnchor, HtmlElement, HtmlStylesheet, HtmlUi, TemplateContext,
};

use super::{OverlayRoot, STYLESHEET};
use crate::brp::HarnessUi;

/// How long the pointer rests on a button before its hint shows (real time: the game is
/// usually paused). Shorter flashed hints across the panel as the pointer crossed it.
const HINT_DELAY_SECS: f32 = 0.45;

/// The pixels between a button and its hint.
const HINT_GAP: f32 = 6.0;

/// The hint's longest text, in characters (the attribute is the overlay's own, but kept
/// bounded all the same).
const MAX_HINT_CHARS: usize = 240;

/// A hint's root, and the element it is for.
#[derive(Component)]
pub(super) struct Hint {
    element: Entity,
}

/// The overlay element under the pointer that has a hint, and since when (real seconds).
#[derive(Resource, Default)]
struct Hovered {
    at: Option<(Entity, f64)>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<Hovered>()
        .add_systems(Update, show_hints);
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
    mut hints: Query<(Entity, &Hint, &mut TemplateContext)>,
    assets: Res<AssetServer>,
) {
    let now = time.elapsed_secs_f64();
    let under = hover_map.as_ref().and_then(|map| {
        map.values()
            .flat_map(|hits| hits.keys())
            .find_map(|&hit| hinted(hit, &elements, &parents))
    });
    // The rest starts over on another element.
    match (&under, hovered.at) {
        (Some((element, _)), Some((was, _))) if *element == was => {}
        (Some((element, _)), _) => hovered.at = Some((*element, now)),
        (None, _) => hovered.at = None,
    }
    let wanted = under.filter(|_| {
        hovered
            .at
            .is_some_and(|(_, since)| now - since >= f64::from(HINT_DELAY_SECS))
    });
    let mut shown = false;
    for (entity, hint, mut context) in &mut hints {
        match &wanted {
            Some((element, text)) if hint.element == *element => {
                shown = true;
                if context.get("text").and_then(|value| value.as_str()) != Some(text.as_str()) {
                    context.insert("text", text);
                }
            }
            _ => commands.entity(entity).despawn(),
        }
    }
    if let (Some((element, text)), false) = (wanted, shown) {
        commands.spawn((
            Hint { element },
            OverlayRoot,
            HarnessUi,
            // Over everything of the overlay, the capture modal included.
            GlobalZIndex(i32::MAX),
            HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/hint.html")),
            HtmlStylesheet(assets.load(STYLESHEET)),
            TemplateContext::new().with("text", &text),
            // The hint never takes the pointer: it would end its own hover.
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                ..default()
            },
            HtmlAnchor::new(element, AnchorPlacement::Below).with_gap(HINT_GAP),
        ));
    }
}
