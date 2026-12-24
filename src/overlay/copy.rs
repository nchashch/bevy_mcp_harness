//! A click on one of the overlay's labels, or on a tooltip, copies its text to the clipboard.
//!
//! A label is any overlay text block a click does nothing else to: none of the elements
//! from the one hit up to the overlay's root has a click binding (`data-on-*`), is a
//! `<button>`, a link or a text field. Rows of the Runs view and the outliner pick what they
//! show, so their labels don't copy; the text around them does. The copied text is the
//! block's, without the zero-width spaces the overlay puts in long words so they wrap
//! (`runs::breakable`): they made pasted paths useless.
//!
//! An element with a `data-copy` attribute copies that text instead, wherever in it the
//! click lands: a selected entity's component printout copies whole, as Markdown.
//!
//! Feedback: the label's text turns green for [`FLASH_SECS`], and one "Copied to clipboard"
//! notice shows above it for [`NOTICE_SECS`]. A click while the notice is up moves and
//! re-arms that same notice (spamming a label never stacks notices) and flashes the label
//! again. A press anywhere off the copied element dismisses the notice at once. A press on
//! the notice dismisses it too and goes no further: the notice blocks the pointer, so
//! nothing hidden behind it is clicked or shows its tooltip.

use bevy::input::mouse::MouseButtonInput;
use bevy::input::touch::TouchInput;
use bevy::picking::events::PointerClick;
use bevy::picking::pointer::{PointerButton, PointerId, PointerLocation};
use bevy::prelude::*;
use bevy::text::{EditableText, TextColor, TextSpan};
use bevy::ui::widget::Text;
use bevy::ui::{UiGlobalTransform, UiTransform, Val2};
use bevy::window::PrimaryWindow;
use bevy_clipboard::Clipboard;
use bevy_markup::prelude::{
    ElementSignals, HtmlElement, HtmlStylesheet, HtmlUi, HtmlUiSystems, SignalTrigger,
    TemplateContext,
};

use super::hints::Hint;
use super::{HarnessUi, OverlayRoot, OverlayScale, STYLESHEET};

/// How long a copied label stays green (real seconds).
pub(crate) const FLASH_SECS: f64 = 0.45;

/// How long the notice stays up after the last copy (real seconds).
pub(crate) const NOTICE_SECS: f64 = 1.6;

/// What the flash mixes into a label's color, and how much.
const FLASH_TOWARD: Color = Color::srgb(0.42, 0.95, 0.55);
const FLASH_MIX: f32 = 0.6;

/// The pixels between the copied element and the notice, and the least room to the
/// window's edges, before the overlay's scale.
const NOTICE_GAP: f32 = 6.0;
const MARGIN: f32 = 4.0;

/// Where a notice waits until it has been laid out once (it has no size before).
const OFF_SCREEN: f32 = -100_000.0;

/// The longest text copied, in bytes (labels are the overlay's own, but kept bounded).
const MAX_COPY_BYTES: usize = 1 << 20;

/// Where copies go. The OS clipboard (Bevy's [`Clipboard`], created on the first copy if
/// the game has none); the crate's tests keep them in memory instead, never touching the
/// desktop's.
#[derive(Resource)]
pub(crate) struct CopyTarget {
    /// `Some`: copies are pushed here, not to the clipboard.
    pub(crate) memory: Option<Vec<String>>,
}

impl Default for CopyTarget {
    fn default() -> Self {
        Self {
            memory: cfg!(test).then(Vec::new),
        }
    }
}

/// A copied label, flashing: each text entity of it with the color it had and the one it
/// shows.
#[derive(Component)]
pub(crate) struct CopyFlash {
    pub(crate) until: f64,
    colors: Vec<(Entity, Color, Color)>,
}

/// The one "Copied to clipboard" notice, and the element it sits by (logical px).
#[derive(Component)]
pub(crate) struct CopyNotice {
    pub(crate) until: f64,
    by: Rect,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<CopyTarget>()
        .add_systems(Update, copy_on_click)
        .add_systems(
            PostUpdate,
            (
                // After the build: a restyle the same frame writes the spec's colors first.
                flash_copied.after(HtmlUiSystems::Build),
                place_notice.before(bevy::ui::UiSystems::Layout),
            ),
        );
}

/// Text that clicking `hit` copies, the entity whose text flashes (and its descendants'),
/// and the entity the
/// notice sits by; `None` when the click does something else or there is no text.
#[allow(clippy::type_complexity)]
fn copy_target(
    hit: Entity,
    parents: &Query<&ChildOf>,
    ui: &Query<
        (
            Option<&HtmlElement>,
            Option<&ElementSignals>,
            Has<EditableText>,
            Has<Text>,
        ),
        With<HarnessUi>,
    >,
    hints: &Query<(&Hint, &TemplateContext)>,
    children: &Query<&Children>,
    texts: &Query<(Option<&Text>, Option<&TextSpan>)>,
) -> Option<(String, Entity, Entity)> {
    let chain: Vec<Entity> = std::iter::once(hit)
        .chain(parents.iter_ancestors(hit))
        .collect();
    // A tooltip copies its whole text, wherever on its panel the click lands.
    if let Some((root, text)) = chain.iter().find_map(|&entity| {
        let (_, context) = hints.get(entity).ok()?;
        Some((entity, context.get("text")?.as_str()?.to_owned()))
    }) {
        let block = text_block_below(root, children, texts).unwrap_or(root);
        return Some((clean(&text), block, root)).filter(|(text, ..)| !text.is_empty());
    }
    let mut block = None;
    for &entity in &chain {
        let Ok((element, signals, editable, text)) = ui.get(entity) else {
            // Past the overlay's nodes (a game's UI around it, or none).
            break;
        };
        let acts = signals.is_some_and(|signals| {
            signals.0.iter().any(|binding| {
                !matches!(binding.trigger, SignalTrigger::Enter | SignalTrigger::Leave)
            })
        });
        let control = element.is_some_and(|element| {
            matches!(
                element.tag.as_str(),
                "button" | "a" | "input" | "textarea" | "select"
            )
        });
        if acts || control || editable {
            return None;
        }
        // An element that names what it copies (`data-copy`): all of it, wherever in it the
        // click lands (a component printout copies as one Markdown text).
        if let Some(copy) = element.and_then(|element| element.dataset.get("copy")) {
            let text = clean(copy);
            return (!text.is_empty()).then_some((text, entity, entity));
        }
        if text && block.is_none() {
            block = Some(entity);
        }
    }
    let block = block?;
    let text = clean(&block_text(block, children, texts));
    (!text.is_empty()).then_some((text, block, block))
}

/// The first text block at or below `root`, depth first.
fn text_block_below(
    root: Entity,
    children: &Query<&Children>,
    texts: &Query<(Option<&Text>, Option<&TextSpan>)>,
) -> Option<Entity> {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if texts.get(entity).is_ok_and(|(text, _)| text.is_some()) {
            return Some(entity);
        }
        if let Ok(kids) = children.get(entity) {
            stack.extend(kids.iter().rev());
        }
    }
    None
}

/// A text block's text: its own and its spans', in document order.
fn block_text(
    block: Entity,
    children: &Query<&Children>,
    texts: &Query<(Option<&Text>, Option<&TextSpan>)>,
) -> String {
    let mut out = String::new();
    let mut stack = vec![block];
    while let Some(entity) = stack.pop() {
        if let Ok((text, span)) = texts.get(entity) {
            let piece = text.map(|t| t.0.as_str()).or(span.map(|s| s.0.as_str()));
            if let Some(piece) = piece
                && out.len() + piece.len() <= MAX_COPY_BYTES
            {
                out.push_str(piece);
            }
        }
        if let Ok(kids) = children.get(entity) {
            stack.extend(kids.iter().rev());
        }
    }
    out
}

/// `text` without the invisible break opportunities the overlay inserts, trimmed.
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{200B}' | '\u{00AD}' | '\u{2060}'))
        .collect::<String>()
        .trim()
        .to_owned()
}

/// A text color as the flash shows it.
fn flashed(color: Color) -> Color {
    color.mix(&FLASH_TOWARD, FLASH_MIX)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn copy_on_click(
    mut commands: Commands,
    mut clicks: MessageReader<PointerClick>,
    time: Res<Time<Real>>,
    parents: Query<&ChildOf>,
    ui: Query<
        (
            Option<&HtmlElement>,
            Option<&ElementSignals>,
            Has<EditableText>,
            Has<Text>,
        ),
        With<HarnessUi>,
    >,
    hints: Query<(&Hint, &TemplateContext)>,
    children: Query<&Children>,
    texts: Query<(Option<&Text>, Option<&TextSpan>)>,
    colors: Query<&TextColor>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform)>,
    mut flashes: Query<&mut CopyFlash>,
    mut notices: Query<(Entity, &mut CopyNotice, &mut TemplateContext), Without<Hint>>,
    (mut target, clipboard, assets): (
        ResMut<CopyTarget>,
        Option<ResMut<Clipboard>>,
        Res<AssetServer>,
    ),
    (pointers, mut buttons, mut touches): (
        Query<(&PointerId, &PointerLocation)>,
        MessageReader<MouseButtonInput>,
        MessageReader<TouchInput>,
    ),
) {
    let now = time.elapsed_secs_f64();
    // A press off what was copied dismisses the notice at once, and so does a press on the
    // notice itself: it blocks the pointer, so that press reaches nothing behind it. A
    // press on the copied element keeps it, for the click to re-arm.
    let presses = super::hints::presses(
        super::hints::pointer_position(&pointers),
        &mut buttons,
        &mut touches,
    );
    let mut dismissed = None;
    let mut shown = None;
    if let Ok((entity, notice, _)) = notices.single() {
        shown = Some(entity);
        let own = nodes
            .get(entity)
            .ok()
            .map(|(node, at)| {
                let scale = node.inverse_scale_factor();
                Rect::from_center_size(at.translation * scale, node.size() * scale)
            })
            .filter(|rect| rect.size() != Vec2::ZERO);
        if presses.iter().any(|at| {
            at.is_none_or(|at| !notice.by.contains(at) || own.is_some_and(|own| own.contains(at)))
        }) {
            dismissed = Some(entity);
        }
    }
    let mut clipboard = clipboard;
    let mut created: Option<Clipboard> = None;
    // One copy a frame: two clicks landing together copy the last.
    let mut copied = None;
    for click in clicks.read() {
        if click.button != PointerButton::Primary {
            continue;
        }
        // The notice's own text never copies: a click there only dismisses it.
        if shown.is_some_and(|notice| {
            click.entity == notice || parents.iter_ancestors(click.entity).any(|a| a == notice)
        }) {
            continue;
        }
        if let Some(found) = copy_target(click.entity, &parents, &ui, &hints, &children, &texts) {
            copied = Some(found);
        }
    }
    let Some((text, block, by)) = copied else {
        if let Some(entity) = dismissed {
            commands.entity(entity).despawn();
        }
        return;
    };
    let outcome = if let Some(memory) = target.memory.as_mut() {
        memory.push(text.clone());
        Ok(())
    } else if let Some(clipboard) = clipboard.as_mut() {
        clipboard.set_text(text.clone())
    } else {
        created
            .get_or_insert_with(Clipboard::default)
            .set_text(text.clone())
    };
    if let Some(created) = created {
        commands.insert_resource(created);
    }
    let line = match &outcome {
        Ok(()) => "Copied to clipboard".to_owned(),
        Err(error) => format!("Couldn't copy: {error}"),
    };
    if let Err(error) = &outcome {
        warn!("bevy_mcp_harness overlay: copying a label failed: {error}");
    }
    // The label flashes: every text entity of it, from the color it shows now.
    let mut entities = vec![block];
    let mut stack: Vec<Entity> = children
        .get(block)
        .map(|kids| kids.iter().collect())
        .unwrap_or_default();
    while let Some(entity) = stack.pop() {
        entities.push(entity);
        if let Ok(kids) = children.get(entity) {
            stack.extend(kids.iter());
        }
    }
    let until = now + FLASH_SECS;
    if let Ok(mut flash) = flashes.get_mut(block) {
        // Again while it flashes: longer, from the colors it had.
        flash.until = until;
    } else {
        let colors = entities
            .iter()
            .filter_map(|&entity| {
                let color = colors.get(entity).ok()?.0;
                Some((entity, color, flashed(color)))
            })
            .collect();
        commands
            .entity(block)
            .try_insert(CopyFlash { until, colors });
    }
    let by = nodes
        .get(by)
        .map(|(node, at)| {
            let scale = node.inverse_scale_factor();
            Rect::from_center_size(at.translation * scale, node.size() * scale)
        })
        .unwrap_or(Rect::from_center_size(Vec2::ZERO, Vec2::ZERO));
    let until = now + NOTICE_SECS;
    // A copy the same frame as the press off: the notice moves to the new element.
    if let Ok((_, mut notice, mut context)) = notices.single_mut() {
        notice.until = until;
        notice.by = by;
        if context.get("text").and_then(|t| t.as_str()) != Some(line.as_str()) {
            context.insert("text", &line);
        }
        return;
    }
    commands.spawn((
        CopyNotice { until, by },
        OverlayRoot,
        HarnessUi,
        // Over the tooltip it may sit by.
        GlobalZIndex(i32::MAX),
        HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/copy_notice.html")),
        HtmlStylesheet(assets.load(STYLESHEET)),
        TemplateContext::new().with("text", &line),
        // Pickable (the default): it blocks the pointer, so a click on it reaches nothing
        // it hides and hovering it shows no tooltip for something behind it.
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

/// `PostUpdate`, after the build: a flashing label shows its flash colors (a restyle since
/// the click wrote new ones: those become the colors it goes back to); a finished flash
/// gives the colors back.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn flash_copied(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut flashes: Query<(Entity, &mut CopyFlash)>,
    mut colors: Query<&mut TextColor>,
) {
    let now = time.elapsed_secs_f64();
    for (entity, mut flash) in &mut flashes {
        let done = now >= flash.until;
        for (text, was, shown) in &mut flash.colors {
            let Ok(mut color) = colors.get_mut(*text) else {
                continue;
            };
            if color.0 != *shown {
                *was = color.0;
                *shown = flashed(color.0);
            }
            let wanted = if done { *was } else { *shown };
            if color.0 != wanted {
                color.0 = wanted;
            }
        }
        if done {
            commands.entity(entity).try_remove::<CopyFlash>();
        }
    }
}

/// Where a notice of `size` goes by an element at `by` in a `viewport` (logical px): above
/// it, below it when there's no room above, inside the window whatever happens.
pub(crate) fn notice_at(by: Rect, size: Vec2, viewport: Vec2, scale: f32) -> Vec2 {
    let (gap, margin) = (NOTICE_GAP * scale, MARGIN * scale);
    let mut at = Vec2::new(by.min.x, by.min.y - gap - size.y);
    if at.y < margin {
        at.y = by.max.y + gap;
    }
    let most = (viewport - size - Vec2::splat(margin)).max(Vec2::splat(margin));
    at.clamp(Vec2::splat(margin), most)
}

/// `PostUpdate`, before layout: the notice by its element at last frame's size, gone when
/// its time is up.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn place_notice(
    mut commands: Commands,
    time: Res<Time<Real>>,
    scale: Res<OverlayScale>,
    cameras: Query<(&Camera, Has<bevy::ui::IsDefaultUiCamera>)>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut notices: Query<(Entity, &CopyNotice, &ComputedNode, &mut UiTransform)>,
) {
    let now = time.elapsed_secs_f64();
    let viewport = super::overlay_viewport(&cameras, &windows);
    for (entity, notice, node, mut transform) in &mut notices {
        if now >= notice.until {
            commands.entity(entity).despawn();
            continue;
        }
        let size = node.size() * node.inverse_scale_factor();
        let Some(viewport) = viewport.filter(|_| size != Vec2::ZERO) else {
            continue;
        };
        let at = notice_at(notice.by, size, viewport, scale.0);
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
    fn copied_text_loses_the_overlays_break_opportunities() {
        assert_eq!(
            clean(" /home/\u{200B}a/runs/\u{200B}2026-12-24\u{00AD}T05 "),
            "/home/a/runs/2026-12-24T05"
        );
    }

    #[test]
    fn the_notice_sits_above_what_was_copied_and_in_the_window() {
        let viewport = Vec2::new(800.0, 600.0);
        let size = Vec2::new(160.0, 24.0);
        let label = Rect::new(100.0, 300.0, 400.0, 320.0);
        let at = notice_at(label, size, viewport, 1.0);
        assert_eq!(at, Vec2::new(100.0, 300.0 - NOTICE_GAP - 24.0));
        // At the top: below it.
        let top = Rect::new(100.0, 2.0, 400.0, 22.0);
        assert_eq!(notice_at(top, size, viewport, 1.0).y, 22.0 + NOTICE_GAP);
        // At the right edge: pulled in.
        let right = Rect::new(780.0, 300.0, 800.0, 320.0);
        let at = notice_at(right, size, viewport, 1.0);
        assert!(at.x + size.x <= viewport.x - MARGIN + 0.01, "{at}");
    }
}
