//! Clicks in the overlay's text fields count as double and triple clicks only at one place.
//!
//! Bevy's text input selects a word on a press it counts as the second, and everything on
//! the third (`bevy_ui_widgets`' `on_pointer_press`), and bevy_picking counts every press on
//! the same entity within `PickingSettings::multi_click_interval` (500 ms), wherever it lands.
//! A person who clicks to put the cursor somewhere and quickly clicks somewhere else got a
//! word selected, and a third click selected the whole note. Desktops count a press as the
//! next of a multi-click only near the last one (Windows: a 4 px box).
//!
//! [`recount_presses`] runs after picking, before Bevy applies the queued edits: it counts
//! each overlay field's presses again, requiring each within [`MULTI_CLICK_DISTANCE`] of the
//! last as well, and where its count differs from Bevy's replaces the edit Bevy queued for
//! that press with the one for its own count. Only the overlay's fields: a game's are the
//! game's.

use std::collections::HashMap;
use std::time::Instant;

use bevy::input::keyboard::Key;
use bevy::picking::PickingSettings;
use bevy::picking::events::PointerPress;
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use bevy::ui::{ComputedUiRenderTargetInfo, UiGlobalTransform};

use super::HarnessUi;

/// How far (logical px) a press may land from the last for a double or triple click.
pub(crate) const MULTI_CLICK_DISTANCE: f32 = 4.0;

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PreUpdate,
        recount_presses.after(bevy::picking::PickingSystems::Last),
    );
}

/// The last press on each field: where (logical px), when, and its count.
#[derive(Default)]
struct LastPress(HashMap<Entity, (Vec2, Instant, u8)>);

#[allow(clippy::type_complexity)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn recount_presses(
    mut presses: MessageReader<PointerPress>,
    mut last: Local<LastPress>,
    settings: Option<Res<PickingSettings>>,
    keys: Res<super::OverlayKeys>,
    ui_scale: Res<UiScale>,
    mut fields: Query<
        (
            &mut EditableText,
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
        ),
        With<HarnessUi>,
    >,
) {
    let interval = settings.map_or(std::time::Duration::from_millis(500), |s| {
        s.multi_click_interval
    });
    let now = Instant::now();
    for press in presses.read() {
        if press.button != PointerButton::Primary {
            continue;
        }
        let Ok((mut text, node, target, transform)) = fields.get_mut(press.entity) else {
            continue;
        };
        let at = press.pointer.position;
        // As bevy_picking: the interval is read at the press.
        last.0.retain(|_, (_, when, _)| now - *when <= interval);
        let count = match last.0.get(&press.entity) {
            Some((was, _, count)) if was.distance(at) <= MULTI_CLICK_DISTANCE => {
                count.saturating_add(1)
            }
            _ => 1,
        };
        last.0.insert(press.entity, (at, now, count));
        let bevy_count = press.count.min(3);
        if count.min(3) == bevy_count {
            continue;
        }
        // Bevy's computation of the point in the text (`on_pointer_press`).
        let Some(local) = transform.try_inverse().and_then(|inverse| {
            let local = inverse.transform_point2(at * target.scale_factor() / ui_scale.0);
            node.content_box()
                .contains(local)
                .then(|| local - node.content_box().min + text.viewport.offset)
        }) else {
            continue;
        };
        let ours = match count {
            1 if keys.0.pressed(Key::Shift) => TextEdit::ShiftClickExtension(local),
            1 => TextEdit::MoveToPoint(local),
            2 => TextEdit::SelectWordAtPoint(local),
            _ => TextEdit::SelectAll,
        };
        // The edit Bevy queued for this press: the last press edit in the queue.
        if let Some(queued) = text.pending_edits.iter_mut().rev().find(|edit| {
            matches!(
                edit,
                TextEdit::MoveToPoint(_)
                    | TextEdit::ShiftClickExtension(_)
                    | TextEdit::SelectWordAtPoint(_)
                    | TextEdit::SelectAll
            )
        }) {
            *queued = ours;
        }
    }
}
