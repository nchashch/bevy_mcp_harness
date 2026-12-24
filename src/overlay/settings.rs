//! The overlay's settings file: what the person set in its Keys and Display menus, in one TOML
//! file (default `assets/bevy_mcp_harness.toml`, [`OverlayBindings::file`]). Each menu owns a
//! table (`[keys]`, `[display]`) and rewrites only its own, keeping the rest of the file —
//! another table, or anything the person added by hand. What is in it wins over the config
//! at the next start; Reset in a menu removes that menu's table.
//!
//! Before it there were two JSON files in `mcp_harness/` (`overlay_bindings.json`,
//! `overlay_display.json`): read once, when the TOML file doesn't exist yet, so a person's
//! keys and sizes carry over ([`legacy`]).
//!
//! [`OverlayBindings::file`]: crate::OverlayBindings

use std::path::{Path, PathBuf};

use bevy::prelude::*;

/// The largest settings file read: it is small, and anything larger isn't ours.
const MAX_SETTINGS_BYTES: u64 = 256 * 1024;

/// What opens the file, for a person reading it.
const HEADER: &str = "\
# bevy_mcp_harness: the playtest overlay's settings, as set in its Keys and Display menus.
# Each key takes up to two inputs: \"F4\", \"Shift+F5\", \"Ctrl+KeyR\", \"N\", \"Mouse:Back\",
# \"Wheel:Down\", \"Gamepad:Select\" (modifiers Ctrl, Shift, Alt, Super). Edit freely; what is
# here wins over the game's config at the next start.
";

/// The file's tables, or an empty one (missing, too large or not TOML: warned once).
pub(crate) fn read(file: &Path) -> toml::Table {
    let Ok(meta) = std::fs::metadata(file) else {
        return toml::Table::new();
    };
    if meta.len() > MAX_SETTINGS_BYTES {
        warn!(
            "playtest overlay: {} is too large to be its settings",
            file.display()
        );
        return toml::Table::new();
    }
    match std::fs::read_to_string(file).map(|text| text.parse::<toml::Table>()) {
        Ok(Ok(table)) => table,
        Ok(Err(err)) => {
            warn!("playtest overlay: {}: {err}", file.display());
            toml::Table::new()
        }
        Err(err) => {
            warn!("playtest overlay: {}: {err}", file.display());
            toml::Table::new()
        }
    }
}

/// Puts `table` under `section` (`None`: removes it), keeping the rest of the file; written to
/// a `.tmp` file, then renamed. `Some(error)` when it failed.
pub(crate) fn write(file: &Path, section: &str, table: Option<toml::Table>) -> Option<String> {
    let mut all = read(file);
    match table {
        Some(table) => {
            all.insert(section.to_owned(), toml::Value::Table(table));
        }
        None => {
            all.remove(section);
        }
    }
    let write = || -> Result<(), String> {
        if let Some(dir) = file.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
        }
        let body = toml::to_string_pretty(&all).map_err(|err| err.to_string())?;
        let tmp = file.with_extension("toml.tmp");
        std::fs::write(&tmp, format!("{HEADER}\n{body}")).map_err(|err| err.to_string())?;
        std::fs::rename(&tmp, file).map_err(|err| err.to_string())
    };
    write()
        .err()
        .map(|err| format!("couldn't save the settings to {}: {err}", file.display()))
}

/// The old JSON file of `name` (`overlay_bindings.json`, `overlay_display.json`), read only
/// while the settings file doesn't exist and only for the default place, as a JSON value.
pub(crate) fn legacy(file: &Path, name: &str) -> Option<serde_json::Value> {
    if file.exists() || file != default_file() {
        return None;
    }
    let old = PathBuf::from("mcp_harness").join(name);
    if std::fs::metadata(&old).ok()?.len() > MAX_SETTINGS_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(old).ok()?).ok()
}

/// Where the settings are kept unless the config says otherwise.
pub(crate) fn default_file() -> PathBuf {
    PathBuf::from("assets").join("bevy_mcp_harness.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each menu writes its own table and keeps the other's, and what was added by hand.
    #[test]
    fn each_section_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!("settings-{}", std::process::id()));
        let file = dir.join("deep").join("s.toml");
        let mut keys = toml::Table::new();
        keys.insert("toggle".into(), toml::Value::from(vec!["F4"]));
        assert_eq!(write(&file, "keys", Some(keys)), None);
        let mut display = toml::Table::new();
        display.insert("ui_scale".into(), toml::Value::from(1.5));
        assert_eq!(write(&file, "display", Some(display)), None);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# bevy_mcp_harness"), "{text}");
        std::fs::write(&file, format!("{text}\n[mine]\nx = 1\n")).unwrap();
        assert_eq!(write(&file, "keys", None), None);
        let all = read(&file);
        assert!(all.get("keys").is_none());
        assert_eq!(all["display"]["ui_scale"].as_float(), Some(1.5));
        assert_eq!(all["mine"]["x"].as_integer(), Some(1));
        std::fs::write(&file, "not = [toml").unwrap();
        assert!(read(&file).is_empty(), "a broken file reads as nothing");
        let _ = std::fs::remove_dir_all(dir);
    }
}
