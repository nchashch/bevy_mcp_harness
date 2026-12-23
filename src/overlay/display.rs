//! The overlay's Display section: the person sizes the overlay for their screen while it runs.
//! **UI size** scales everything the overlay draws (its stylesheet's lengths and the sizes the
//! harness sets, [`OverlayScale`]); **Text size** scales only the text on top of that
//! ([`OverlayTextScale`]: the stylesheet's `font-size`s and the notice's font). The UI size
//! starts at the config's (`McpHarnessConfig::overlay_scale`, `--overlay-scale`), the text
//! size at 100 %.
//!
//! A change rewrites the stylesheet ([`super::scale_css`]) into the embedded asset it is loaded
//! from and reloads it, so bevy_markup restyles every overlay template in place; the panels the
//! harness places each frame follow the same frame. A dialog or the capture modal (which cover
//! the window, so nothing can be changed under them) takes the size when it next opens.
//!
//! What the person sets is kept in `overlay_display.json` beside the bindings file
//! ([`OverlayBindings::file`](crate::OverlayBindings), default `mcp_harness/`) and wins over the
//! config at the next start, as the bindings do; Reset goes back to the config's and removes
//! the file. Without a bindings file nothing is kept.

use std::path::{Path, PathBuf};

use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::prelude::*;
use serde_json::{Value, json};

use super::{OverlayScale, STYLESHEET};

/// The UI size's range and step.
pub(crate) const UI_MIN: f32 = 0.5;
pub(crate) const UI_MAX: f32 = 4.0;
/// The text size's range and step, on top of the UI size.
pub(crate) const TEXT_MIN: f32 = 0.5;
pub(crate) const TEXT_MAX: f32 = 3.0;
const STEP: f32 = 0.1;

/// The embedded path the stylesheet is served from (see [`STYLESHEET`]).
const EMBEDDED_PATH: &str = "bevy_mcp_harness/overlay/overlay.css";

/// The text's size factor on top of [`OverlayScale`].
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayTextScale(pub(crate) f32);

impl OverlayTextScale {
    pub(crate) fn new(scale: f32) -> Self {
        Self(clamp(scale, TEXT_MIN, TEXT_MAX))
    }
}

/// The Display section's state: the config's UI size (what Reset goes back to), where the
/// person's settings are kept, whether the section is open and its last message.
#[derive(Resource, Debug)]
pub(crate) struct DisplayState {
    config_ui: f32,
    file: Option<PathBuf>,
    pub(crate) open: bool,
    message: Option<String>,
}

fn clamp(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        // To the step: 1.1 + 0.1 stays 1.2, not 1.2000001.
        ((value / STEP).round() * STEP).clamp(min, max)
    } else {
        1.0
    }
}

/// `overlay_display.json` beside the bindings file.
pub(crate) fn file_beside(bindings: Option<&Path>) -> Option<PathBuf> {
    bindings.map(|file| file.with_file_name("overlay_display.json"))
}

/// The starting sizes: the saved ones if there are, else the config's UI size and 100 % text.
pub(crate) fn load(
    config_ui: f32,
    file: Option<PathBuf>,
) -> (OverlayScale, OverlayTextScale, DisplayState) {
    let mut ui = OverlayScale::new(config_ui);
    let mut text = OverlayTextScale::new(1.0);
    if let Some(path) = &file
        && let Ok(bytes) = std::fs::read(path)
    {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(saved) => {
                if let Some(value) = saved["ui_scale"].as_f64() {
                    ui = OverlayScale::new(clamp(value as f32, UI_MIN, UI_MAX));
                }
                if let Some(value) = saved["text_scale"].as_f64() {
                    text = OverlayTextScale::new(value as f32);
                }
            }
            Err(err) => warn!("playtest overlay: {}: {err}", path.display()),
        }
    }
    let display = DisplayState {
        config_ui: OverlayScale::new(config_ui).0,
        file,
        open: false,
        message: None,
    };
    (ui, text, display)
}

/// The stylesheet at these sizes, into the embedded asset the overlay loads. `false` when it is
/// the stylesheet as written (nothing to replace at startup).
pub(crate) fn write_stylesheet(world: &World, ui: OverlayScale, text: OverlayTextScale) -> bool {
    let Some(registry) = world.get_resource::<EmbeddedAssetRegistry>() else {
        return false;
    };
    if ui.0 == 1.0 && text.0 == 1.0 && !world.contains_resource::<Rescaled>() {
        return false;
    }
    registry.insert_asset(
        EMBEDDED_PATH.into(),
        Path::new(EMBEDDED_PATH),
        super::scale_css(include_str!("overlay.css"), ui.0, text.0).into_bytes(),
    );
    true
}

/// Marks that the stylesheet was replaced once: from then on 100 % is written too.
#[derive(Resource)]
struct Rescaled;

/// The Display section's buttons.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DisplayAction {
    Toggle,
    /// UI size, by steps.
    Ui(i32),
    /// Text size, by steps.
    Text(i32),
    Reset,
}

impl DisplayAction {
    pub(crate) fn from_signal(name: &str, payload: &Value) -> Option<Self> {
        let step = || {
            payload
                .get("step")
                .and_then(Value::as_i64)
                .map(|step| step.clamp(-10, 10) as i32)
        };
        Some(match name {
            "harness:display" => Self::Toggle,
            "harness:display-ui" => Self::Ui(step()?),
            "harness:display-text" => Self::Text(step()?),
            "harness:display-reset" => Self::Reset,
            _ => return None,
        })
    }
}

pub(crate) fn run(world: &mut World, action: DisplayAction) {
    let ui = *world.resource::<OverlayScale>();
    let text = *world.resource::<OverlayTextScale>();
    let (next_ui, next_text) = match action {
        DisplayAction::Toggle => {
            let mut display = world.resource_mut::<DisplayState>();
            display.open = !display.open;
            display.message = None;
            return;
        }
        DisplayAction::Ui(step) => (
            OverlayScale::new(clamp(ui.0 + step as f32 * STEP, UI_MIN, UI_MAX)),
            text,
        ),
        DisplayAction::Text(step) => (ui, OverlayTextScale::new(text.0 + step as f32 * STEP)),
        DisplayAction::Reset => {
            let config_ui = world.resource::<DisplayState>().config_ui;
            (OverlayScale::new(config_ui), OverlayTextScale::new(1.0))
        }
    };
    let message = if action == DisplayAction::Reset {
        Some(
            remove(world.resource::<DisplayState>().file.as_deref())
                .unwrap_or_else(|| "Back to the configured size.".to_owned()),
        )
    } else if (next_ui.0, next_text.0) == (ui.0, text.0) {
        Some("That's the limit.".to_owned())
    } else {
        save(
            world.resource::<DisplayState>().file.as_deref(),
            next_ui,
            next_text,
        )
    };
    world.resource_mut::<DisplayState>().message = message;
    if (next_ui.0, next_text.0) == (ui.0, text.0) {
        return;
    }
    world.insert_resource(next_ui);
    world.insert_resource(next_text);
    world.insert_resource(Rescaled);
    if write_stylesheet(world, next_ui, next_text) {
        world.resource::<AssetServer>().reload(STYLESHEET);
    }
    info!(
        "playtest overlay: UI size {:.0} %, text size {:.0} %",
        next_ui.0 * 100.0,
        next_text.0 * 100.0
    );
}

/// Writes the sizes (`.tmp`, then renamed); `Some(error)` when it failed.
fn save(file: Option<&Path>, ui: OverlayScale, text: OverlayTextScale) -> Option<String> {
    let file = file?;
    let write = || -> std::io::Result<()> {
        if let Some(dir) = file.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("json.tmp");
        let body = json!({"ui_scale": ui.0, "text_scale": text.0});
        std::fs::write(&tmp, serde_json::to_vec_pretty(&body)?)?;
        std::fs::rename(&tmp, file)
    };
    write()
        .err()
        .map(|err| format!("couldn't save the sizes to {}: {err}", file.display()))
}

fn remove(file: Option<&Path>) -> Option<String> {
    match std::fs::remove_file(file?) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Some(format!(
            "couldn't remove {}: {err}",
            file.map(Path::display)
                .map(|d| d.to_string())
                .unwrap_or_default()
        )),
        _ => None,
    }
}

/// The Display section, for the controls' template.
pub(crate) fn context(display: &DisplayState, ui: OverlayScale, text: OverlayTextScale) -> Value {
    let percent = |value: f32| (value * 100.0).round() as i64;
    json!({
        "open": display.open,
        "ui": percent(ui.0),
        "text": percent(text.0),
        "ui_less": ui.0 > UI_MIN,
        "ui_more": ui.0 < UI_MAX,
        "text_less": text.0 > TEXT_MIN,
        "text_more": text.0 < TEXT_MAX,
        "message": display.message,
    })
}
