//! The overlay's key bindings, every one rebindable in its Keys menu (a modal over the
//! window: click a slot, press the input). Two slots per action ([`Bound`]):
//!
//! - The global two, which act while the game runs too — open / close the overlay, quick
//!   capture — take any key (with Ctrl, Shift, Alt or Super held, or a modifier alone), a mouse
//!   button but the left one (the overlay's own click), a wheel direction or a gamepad button.
//!   Their defaults come from the config (`McpHarnessConfig::overlay_bindings`,
//!   `--overlay-key`, `--quick-capture-key`).
//! - The rest act only in the open overlay (pause, step, note, the capture modal's keys, the
//!   note editor's) and take keys: the mouse and gamepad are the overlay's own there. Their
//!   handlers read them with [`Bindings::pressed`]; the hints and the help show them
//!   ([`Bindings::labels`], every template's `key`).
//!
//! What the person sets is kept in the settings file's `[keys]` table (`settings.rs`; default
//! `assets/bevy_mcp_harness.toml`) and wins over the config at the next start; Reset to
//! defaults removes the table.
//!
//! A bound input is the overlay's, never the game's: its press and its release are rewritten
//! (`super::intercept` for keys, buttons and the wheel in `First`; [`intercept_gamepad`] for
//! gamepads in `PreUpdate`, where bevy_gilrs and the agent's virtual pad write them, before
//! bevy turns them into button state). A key that types text is left to a focused text field
//! (the note editor) unless Ctrl, Alt or Super is held, so binding `KeyQ` doesn't make the
//! editor lose every q. Escape is not bindable: it cancels a binding and closes dialogs.

use std::collections::HashSet;
use std::path::PathBuf;
use std::str::FromStr;

use bevy::input::ButtonState;
use bevy::input::gamepad::{GamepadButton, RawGamepadButtonChangedEvent, RawGamepadEvent};
use bevy::prelude::*;
use serde_json::{Value, json};

use super::{Action, Overlay};

const CTRL: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const SUPER: u8 = 8;
/// A gamepad button counts as pressed from this value, as released below [`PAD_RELEASE`]
/// (`GamepadSettings`' default thresholds).
const PAD_PRESS: f32 = 0.75;
const PAD_RELEASE: f32 = 0.65;
/// Wheel events closer than this (real seconds) are one turn: a trackpad sends dozens.
const WHEEL_GAP: f64 = 0.3;
/// Slots per action.
pub(crate) const SLOTS: usize = 2;

/// The overlay's key bindings in a host's config (feature `overlay`): each action's inputs,
/// written like `"F4"`, `"Shift+F5"`, `"Ctrl+KeyQ"`, `"Q"`, `"Mouse:Back"`, `"Mouse:Right"`,
/// `"Wheel:Down"`, `"Gamepad:Select"` (a [`KeyCode`], [`MouseButton`] or [`GamepadButton`]
/// variant name; modifiers `Ctrl`, `Shift`, `Alt`, `Super`). At most two per action are used.
/// A person rebinds them, and every key the overlay has, in its Keys menu; what they set is
/// kept in [`file`](Self::file) and wins over these at the next start.
///
/// ```
/// let mut bindings = bevy_mcp_harness::OverlayBindings::default();
/// bindings.toggle = vec!["F4".into(), "Gamepad:Select".into()];
/// bindings.quick_capture = vec!["Mouse:Forward".into()];
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OverlayBindings {
    /// Opens and closes the overlay (default `F4`).
    pub toggle: Vec<String>,
    /// Pauses, captures every view, resumes (default `F5`).
    pub quick_capture: Vec<String>,
    /// The overlay's settings file: where the person's keys (`[keys]`) and the overlay's UI
    /// and text sizes (`[display]`) are kept, as TOML (default `assets/bevy_mcp_harness.toml`,
    /// under the working directory, beside the game's assets); `None` keeps them for this run
    /// only. Before it existed they were kept in `mcp_harness/overlay_bindings.json` and
    /// `overlay_display.json`, read once while the default file doesn't exist yet.
    pub file: Option<PathBuf>,
}

impl Default for OverlayBindings {
    fn default() -> Self {
        Self {
            toggle: vec!["F4".to_owned()],
            quick_capture: vec!["F5".to_owned()],
            file: Some(super::settings::default_file()),
        }
    }
}

impl OverlayBindings {
    /// `--overlay-key <inputs>` and `--quick-capture-key <inputs>`, comma-separated.
    pub(crate) fn from_args(args: &[String]) -> Self {
        let list = |flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .and_then(|i| args.get(i + 1))
                .map(|value| {
                    value
                        .split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
        };
        let default = Self::default();
        Self {
            toggle: list("--overlay-key").unwrap_or(default.toggle),
            quick_capture: list("--quick-capture-key").unwrap_or(default.quick_capture),
            file: default.file,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Wheel {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Input {
    Key(KeyCode),
    Mouse(MouseButton),
    Wheel(Wheel),
    Gamepad(GamepadButton),
}

/// An input with the modifiers held for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Binding {
    mods: u8,
    input: Input,
}

fn modifier_bit(key: KeyCode) -> u8 {
    match key {
        KeyCode::ControlLeft | KeyCode::ControlRight => CTRL,
        KeyCode::ShiftLeft | KeyCode::ShiftRight => SHIFT,
        KeyCode::AltLeft | KeyCode::AltRight => ALT,
        KeyCode::SuperLeft | KeyCode::SuperRight => SUPER,
        _ => 0,
    }
}

fn variant<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(Value::String(name.to_owned())).ok()
}

fn variant_name<T: serde::Serialize + std::fmt::Debug>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => format!("{value:?}"),
    }
}

impl FromStr for Binding {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let (input, modifiers) = parts.split_last().ok_or("empty binding")?;
        let mut mods = 0;
        for modifier in modifiers {
            mods |= match modifier.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => CTRL,
                "shift" => SHIFT,
                "alt" => ALT,
                "super" | "cmd" | "meta" | "win" => SUPER,
                _ => {
                    return Err(format!(
                        "`{modifier}` is not a modifier (Ctrl, Shift, Alt, Super)"
                    ));
                }
            };
        }
        let lower = input.to_ascii_lowercase();
        let input = if let Some(button) = lower.strip_prefix("mouse:") {
            Input::Mouse(match button {
                "left" => {
                    return Err("the left mouse button is the overlay's own click".to_owned());
                }
                "right" => MouseButton::Right,
                "middle" => MouseButton::Middle,
                "back" => MouseButton::Back,
                "forward" => MouseButton::Forward,
                other => match other.parse::<u16>() {
                    Ok(n) if n != u16::MAX => MouseButton::Other(n),
                    _ => {
                        return Err(format!(
                            "`{input}`: Mouse:Right, Middle, Back, Forward or a number"
                        ));
                    }
                },
            })
        } else if let Some(direction) = lower.strip_prefix("wheel:") {
            Input::Wheel(match direction {
                "up" => Wheel::Up,
                "down" => Wheel::Down,
                "left" => Wheel::Left,
                "right" => Wheel::Right,
                _ => return Err(format!("`{input}`: Wheel:Up, Down, Left or Right")),
            })
        } else if lower.starts_with("gamepad:") {
            let name = &input["gamepad:".len()..];
            Input::Gamepad(variant(name).ok_or_else(|| {
                format!(
                    "`{name}` is not a gamepad button (South, North, Select, Start, LeftTrigger…)"
                )
            })?)
        } else {
            let mut chars = input.chars();
            let key = match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    variant(&format!("Key{}", c.to_ascii_uppercase()))
                }
                (Some(c), None) if c.is_ascii_digit() => variant(&format!("Digit{c}")),
                _ => variant(input),
            }
            .ok_or_else(|| format!("`{input}` is not a key (F4, KeyQ, Q, Digit1, Backquote…)"))?;
            if key == KeyCode::Escape {
                return Err("Escape cancels a binding and closes dialogs: not bindable".to_owned());
            }
            Input::Key(key)
        };
        Ok(Self { mods, input })
    }
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (bit, name) in [
            (CTRL, "Ctrl"),
            (SHIFT, "Shift"),
            (ALT, "Alt"),
            (SUPER, "Super"),
        ] {
            if self.mods & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.input {
            Input::Key(key) => write!(f, "{}", variant_name(&key)),
            Input::Mouse(MouseButton::Other(n)) => write!(f, "Mouse:{n}"),
            Input::Mouse(button) => write!(f, "Mouse:{button:?}"),
            Input::Wheel(direction) => write!(f, "Wheel:{direction:?}"),
            Input::Gamepad(button) => write!(f, "Gamepad:{}", variant_name(&button)),
        }
    }
}

/// A binding as a person reads it in a hint: `A`, `0`, `/`, `↑`, `Ctrl+R`, `F5`.
fn short_label(binding: &Binding) -> String {
    let full = binding.to_string();
    let (mods, last) = full
        .rsplit_once('+')
        .map_or(("", full.as_str()), |(m, l)| (m, l));
    let short = match last {
        "Slash" => "/".to_owned(),
        "Period" => ".".to_owned(),
        "Comma" => ",".to_owned(),
        "ArrowUp" => "↑".to_owned(),
        "ArrowDown" => "↓".to_owned(),
        "ArrowLeft" => "←".to_owned(),
        "ArrowRight" => "→".to_owned(),
        other => other
            .strip_prefix("Key")
            .or_else(|| other.strip_prefix("Digit"))
            .unwrap_or(other)
            .to_owned(),
    };
    if mods.is_empty() {
        short
    } else {
        format!("{mods}+{short}")
    }
}

/// What a binding does. The first two act while the game runs too (their inputs are then the
/// overlay's, never the game's); the rest only while the overlay is open, where every input
/// is the overlay's anyway — the game keeps all its keys while the overlay is closed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Bound {
    Toggle,
    QuickCapture,
    PauseResume,
    Step,
    Note,
    PreviousCapture,
    NextCapture,
    NextView,
    PreviousView,
    Caption,
    RawDepth,
    Search,
    WalkUp,
    WalkDown,
    Select,
    ToggleSelect,
    Fit,
    Help,
    AddNote,
    Link,
}

impl Bound {
    pub(crate) const ALL: [Bound; 20] = [
        Bound::Toggle,
        Bound::QuickCapture,
        Bound::PauseResume,
        Bound::Step,
        Bound::Note,
        Bound::PreviousCapture,
        Bound::NextCapture,
        Bound::NextView,
        Bound::PreviousView,
        Bound::Caption,
        Bound::RawDepth,
        Bound::Search,
        Bound::WalkUp,
        Bound::WalkDown,
        Bound::Select,
        Bound::ToggleSelect,
        Bound::Fit,
        Bound::Help,
        Bound::AddNote,
        Bound::Link,
    ];

    /// Its key in the settings file and in signals.
    fn id(self) -> &'static str {
        match self {
            Bound::Toggle => "toggle",
            Bound::QuickCapture => "quick_capture",
            Bound::PauseResume => "pause_resume",
            Bound::Step => "step",
            Bound::Note => "note",
            Bound::PreviousCapture => "previous_capture",
            Bound::NextCapture => "next_capture",
            Bound::NextView => "next_view",
            Bound::PreviousView => "previous_view",
            Bound::Caption => "caption",
            Bound::RawDepth => "raw_depth",
            Bound::Search => "search",
            Bound::WalkUp => "hierarchy_up",
            Bound::WalkDown => "hierarchy_down",
            Bound::Select => "hierarchy_select",
            Bound::ToggleSelect => "hierarchy_toggle",
            Bound::Fit => "fit",
            Bound::Help => "help",
            Bound::AddNote => "add_note",
            Bound::Link => "link",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Bound::Toggle => "Open / close the overlay",
            Bound::QuickCapture => "Quick capture",
            Bound::PauseResume => "Pause / resume the game",
            Bound::Step => "Step one frame",
            Bound::Note => "Write a note",
            Bound::PreviousCapture => "Previous Capture",
            Bound::NextCapture => "Next Capture",
            Bound::NextView => "Next view",
            Bound::PreviousView => "Previous view",
            Bound::Caption => "Caption the capture",
            Bound::RawDepth => "Depth raw / stretched",
            Bound::Search => "Search the hierarchy",
            Bound::WalkUp => "Hierarchy: row above",
            Bound::WalkDown => "Hierarchy: row below",
            Bound::Select => "Hierarchy: pick that row alone",
            Bound::ToggleSelect => "Hierarchy: add / remove that row",
            Bound::Fit => "Fit the capture",
            Bound::Help => "Gesture help",
            Bound::AddNote => "Add the note",
            Bound::Link => "Link… / insert the links",
        }
    }

    /// Where it acts, as the Keys menu groups them.
    fn group(self) -> &'static str {
        match self {
            Bound::Toggle | Bound::QuickCapture => "While playing",
            Bound::PauseResume | Bound::Step | Bound::Note => "In the overlay",
            Bound::AddNote | Bound::Link => "In the note editor",
            _ => "In a capture",
        }
    }

    /// Acts while the overlay is closed too.
    fn global(self) -> bool {
        matches!(self, Bound::Toggle | Bound::QuickCapture)
    }

    /// A held key repeats it (stepping and walking), where the others act once per press.
    fn repeats(self) -> bool {
        matches!(
            self,
            Bound::Step
                | Bound::PreviousCapture
                | Bound::NextCapture
                | Bound::NextView
                | Bound::PreviousView
                | Bound::WalkUp
                | Bound::WalkDown
        )
    }

    /// Its inputs unless the config or the person says otherwise (the first two come from the
    /// config, [`OverlayBindings`]).
    fn defaults(self) -> &'static [&'static str] {
        match self {
            Bound::Toggle => &["F4"],
            Bound::QuickCapture => &["F5"],
            Bound::PauseResume => &["Space"],
            Bound::Step => &["Period"],
            Bound::Note => &["KeyN"],
            // The left hand's, the right on the mouse.
            Bound::PreviousCapture => &["KeyA"],
            Bound::NextCapture => &["KeyD"],
            Bound::NextView => &["Tab"],
            Bound::PreviousView => &["Shift+Tab"],
            Bound::Caption => &["KeyC"],
            Bound::RawDepth => &["KeyR"],
            Bound::Search => &["Slash"],
            Bound::WalkUp => &["ArrowUp"],
            Bound::WalkDown => &["ArrowDown"],
            Bound::Select => &["Enter", "NumpadEnter"],
            Bound::ToggleSelect => &["Shift+Enter", "Shift+NumpadEnter"],
            Bound::Fit => &["Ctrl+Digit0", "Ctrl+Numpad0"],
            Bound::Help => &["Shift+Slash"],
            Bound::AddNote => &["Ctrl+Enter"],
            // "Reference": R, which the left hand reaches.
            Bound::Link => &["Ctrl+KeyR"],
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|bound| bound.id() == id)
    }
}

type Slots = Vec<[Option<Binding>; SLOTS]>;

/// One action's slots from a list of inputs (bad ones warned and skipped).
fn row_of(list: &[String], from: &str) -> [Option<Binding>; SLOTS] {
    let mut row = [None; SLOTS];
    let parsed = list.iter().filter_map(|text| {
        text.parse::<Binding>()
            .map_err(|err| warn!("playtest overlay: {from}: binding `{text}`: {err}"))
            .ok()
    });
    for (slot, binding) in row.iter_mut().zip(parsed) {
        *slot = Some(binding);
    }
    row
}

/// The bindings in force.
#[derive(Resource)]
pub(crate) struct Bindings {
    slots: Slots,
    defaults: Slots,
    file: Option<PathBuf>,
    /// [`Self::labels`], kept so the templates' contexts compare equal frame to frame.
    labels: Value,
}

impl Bindings {
    pub(crate) fn load(config: &OverlayBindings) -> Self {
        let defaults: Slots = Bound::ALL
            .into_iter()
            .map(|bound| match bound {
                Bound::Toggle => row_of(&config.toggle, "config"),
                Bound::QuickCapture => row_of(&config.quick_capture, "config"),
                _ => {
                    let list: Vec<String> =
                        bound.defaults().iter().map(|s| (*s).to_owned()).collect();
                    row_of(&list, "defaults")
                }
            })
            .collect();
        let mut slots = defaults.clone();
        if let Some(file) = &config.file {
            let from = file.display().to_string();
            // The `[keys]` table, else (once, before there was a settings file) the old JSON.
            let saved: Option<Vec<(String, Vec<String>)>> = super::settings::read(file)
                .get("keys")
                .and_then(toml::Value::as_table)
                .map(|table| {
                    table
                        .iter()
                        .map(|(id, list)| {
                            let list = list
                                .as_array()
                                .map(|list| {
                                    list.iter()
                                        .filter_map(|v| v.as_str().map(str::to_owned))
                                        .collect()
                                })
                                .unwrap_or_default();
                            (id.clone(), list)
                        })
                        .collect()
                })
                .or_else(|| {
                    let old = super::settings::legacy(file, "overlay_bindings.json")?;
                    Some(
                        old.as_object()?
                            .iter()
                            .map(|(id, list)| {
                                let list = list
                                    .as_array()
                                    .map(|list| {
                                        list.iter()
                                            .filter_map(|v| v.as_str().map(str::to_owned))
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                (id.clone(), list)
                            })
                            .collect(),
                    )
                });
            for (id, list) in saved.unwrap_or_default() {
                match Bound::from_id(&id) {
                    Some(bound) => slots[bound as usize] = row_of(&list, &from),
                    None => warn!("playtest overlay: {from}: `{id}` is no action"),
                }
            }
            // Without a way to open the overlay, there is no way to fix that in it.
            if slots[Bound::Toggle as usize].iter().all(Option::is_none) {
                slots[Bound::Toggle as usize] = defaults[Bound::Toggle as usize];
            }
        }
        let mut bindings = Self {
            slots,
            defaults,
            file: config.file.clone(),
            labels: Value::Null,
        };
        bindings.refresh();
        bindings
    }

    fn refresh(&mut self) {
        let mut map = serde_json::Map::new();
        for (bound, row) in Bound::ALL.into_iter().zip(&self.slots) {
            let list: Vec<String> = row.iter().flatten().map(short_label).collect();
            map.insert(bound.id().to_owned(), json!(list.join(" or ")));
        }
        self.labels = Value::Object(map);
    }

    /// The global action `mods` + `input` does (the in-overlay ones are read by their
    /// handlers, [`Self::pressed`], from keys that reach them).
    fn lookup(&self, mods: u8, input: Input) -> Option<Bound> {
        let wanted = Binding { mods, input };
        Bound::ALL
            .into_iter()
            .zip(&self.slots)
            .find(|(bound, row)| bound.global() && row.contains(&Some(wanted)))
            .map(|(bound, _)| bound)
    }

    /// Whether `key` presses `bound`: one of its keys, with exactly the modifiers bound held
    /// (`held`: the logical keys, [`super::OverlayKeys`]). A held key repeats only an action
    /// that [repeats](Bound::repeats). `typing`: a text field has the focus; a key that types
    /// text is then the field's, unless the binding holds Ctrl, Alt or Super.
    pub(crate) fn pressed(
        &self,
        bound: Bound,
        key: &bevy::input::keyboard::KeyboardInput,
        held: &ButtonInput<bevy::input::keyboard::Key>,
        typing: bool,
    ) -> bool {
        use bevy::input::keyboard::Key;
        if key.state != ButtonState::Pressed || (key.repeat && !bound.repeats()) {
            return false;
        }
        let mut mods = 0;
        for (logical, bit) in [
            (Key::Control, CTRL),
            (Key::Shift, SHIFT),
            (Key::Alt, ALT),
            (Key::Super, SUPER),
        ] {
            if held.pressed(logical) {
                mods |= bit;
            }
        }
        let mods = mods & !modifier_bit(key.key_code);
        let wanted = Binding {
            mods,
            input: Input::Key(key.key_code),
        };
        if typing && key.text.is_some() && mods & (CTRL | ALT | SUPER) == 0 {
            return false;
        }
        self.slots[bound as usize].contains(&Some(wanted))
    }

    /// Every action's inputs as the hints write them (`"A"`, `"Ctrl+0 or Ctrl+Numpad0"`; `""`
    /// for none), by id: every overlay template's `key` (`{{ key.next_capture }}`).
    pub(crate) fn labels(&self) -> &Value {
        &self.labels
    }

    /// The first binding of `bound`, for hints ("F5 captures…").
    pub(crate) fn label(&self, bound: Bound) -> Option<String> {
        self.slots[bound as usize]
            .iter()
            .flatten()
            .next()
            .map(ToString::to_string)
    }

    /// Puts `binding` in a slot, taking it from wherever else it was; says what moved.
    fn set(&mut self, bound: Bound, slot: usize, binding: Binding) -> String {
        let mut moved = None;
        for (other, row) in Bound::ALL.into_iter().zip(self.slots.iter_mut()) {
            for (i, existing) in row.iter_mut().enumerate() {
                if *existing == Some(binding) && (other, i) != (bound, slot) {
                    *existing = None;
                    if other != bound {
                        moved = Some(other);
                    }
                }
            }
        }
        self.slots[bound as usize][slot] = Some(binding);
        let mut message = format!("{binding} → {}.", bound.name());
        if let Some(other) = moved {
            message.push_str(&format!(" It no longer does “{}”.", other.name()));
        }
        if self.slots[0].iter().all(Option::is_none) {
            // Taken from the overlay's only toggle: give that one back.
            self.slots[0] = self.defaults[0];
            message.push_str(" The overlay key went back to its default.");
        }
        self.refresh();
        message
    }

    fn unbind(&mut self, bound: Bound, slot: usize) -> Result<(), String> {
        let others = self.slots[bound as usize]
            .iter()
            .enumerate()
            .filter(|(i, b)| *i != slot && b.is_some())
            .count();
        if bound == Bound::Toggle && others == 0 {
            return Err("The overlay needs a key to open it: bind another first.".to_owned());
        }
        self.slots[bound as usize][slot] = None;
        self.refresh();
        Ok(())
    }

    /// Every action's inputs, as the settings file's `[keys]` table.
    fn to_table(&self) -> toml::Table {
        let mut table = toml::Table::new();
        for (bound, row) in Bound::ALL.into_iter().zip(&self.slots) {
            let list: Vec<toml::Value> = row
                .iter()
                .flatten()
                .map(|binding| toml::Value::String(binding.to_string()))
                .collect();
            table.insert(bound.id().to_owned(), toml::Value::Array(list));
        }
        table
    }

    /// Writes the bindings into the settings file's `[keys]`; `Some(error)` when it failed.
    fn save(&self) -> Option<String> {
        super::settings::write(self.file.as_ref()?, "keys", Some(self.to_table()))
    }

    fn reset(&mut self) -> Option<String> {
        self.slots = self.defaults.clone();
        self.refresh();
        super::settings::write(self.file.as_ref()?, "keys", None)
    }
}

/// What an input did.
#[derive(Debug, PartialEq)]
pub(crate) enum Hit {
    Action(Bound),
    /// The input for the slot being set.
    Captured(Binding),
    Cancel,
}

/// What the bindings track between inputs.
#[derive(Resource, Default)]
pub(crate) struct BindState {
    /// Modifiers held (from the key messages: `ButtonInput` is emptied while the overlay is
    /// open).
    held: u8,
    /// Inputs whose press was the overlay's: their release is too.
    consumed: HashSet<Input>,
    /// The slot waiting for an input.
    capturing: Option<(Bound, usize)>,
    /// A modifier pressed alone while setting a slot: bound if released alone.
    lone_modifier: Option<KeyCode>,
    pads: HashSet<(Entity, GamepadButton)>,
    wheel_last: Option<f64>,
    /// This frame's taken keys and buttons, for winit's `WindowEvent` copies of them.
    keys_taken: Vec<(KeyCode, ButtonState)>,
    buttons_taken: Vec<(MouseButton, ButtonState)>,
    wheel_taken: bool,
    /// The Keys menu is open.
    pub(crate) open: bool,
    message: Option<String>,
}

impl BindState {
    /// The Keys menu is waiting for an input to bind: every key is that input's.
    pub(crate) fn capturing(&self) -> bool {
        self.capturing.is_some()
    }
}

impl BindState {
    pub(crate) fn begin_frame(&mut self) {
        self.keys_taken.clear();
        self.buttons_taken.clear();
        self.wheel_taken = false;
    }

    pub(crate) fn key_taken(&self, code: KeyCode, state: ButtonState) -> bool {
        self.keys_taken.contains(&(code, state))
    }

    pub(crate) fn button_taken(&self, button: MouseButton, state: ButtonState) -> bool {
        self.buttons_taken.contains(&(button, state))
    }

    pub(crate) fn wheel_taken(&self) -> bool {
        self.wheel_taken
    }

    /// A key message. `typing`: a text field has focus and the key types text. Returns
    /// whether the overlay takes it (the game never sees it) and what it did.
    pub(crate) fn key(
        &mut self,
        bindings: &Bindings,
        code: KeyCode,
        state: ButtonState,
        repeat: bool,
        typing: bool,
    ) -> (bool, Option<Hit>) {
        let (taken, hit) = self.key_inner(bindings, code, state, repeat, typing);
        if taken {
            self.keys_taken.push((code, state));
        }
        (taken, hit)
    }

    fn key_inner(
        &mut self,
        bindings: &Bindings,
        code: KeyCode,
        state: ButtonState,
        repeat: bool,
        typing: bool,
    ) -> (bool, Option<Hit>) {
        let bit = modifier_bit(code);
        let mods = self.held & !bit;
        match state {
            ButtonState::Pressed => self.held |= bit,
            ButtonState::Released => self.held &= !bit,
        }
        let input = Input::Key(code);
        if self.capturing.is_some() {
            return match state {
                ButtonState::Pressed if repeat => (true, None),
                ButtonState::Pressed if code == KeyCode::Escape => (true, Some(Hit::Cancel)),
                ButtonState::Pressed if bit != 0 => {
                    self.lone_modifier = Some(code);
                    (false, None)
                }
                ButtonState::Pressed => {
                    self.lone_modifier = None;
                    self.consumed.insert(input);
                    (true, Some(Hit::Captured(Binding { mods, input })))
                }
                ButtonState::Released if bit != 0 && self.lone_modifier == Some(code) => {
                    self.lone_modifier = None;
                    (false, Some(Hit::Captured(Binding { mods, input })))
                }
                ButtonState::Released => (self.consumed.remove(&input), None),
            };
        }
        match state {
            ButtonState::Pressed if self.consumed.contains(&input) => (true, None),
            ButtonState::Pressed if typing && mods & (CTRL | ALT | SUPER) == 0 => (false, None),
            ButtonState::Pressed => match bindings.lookup(mods, input) {
                Some(bound) => {
                    self.consumed.insert(input);
                    (true, (!repeat).then_some(Hit::Action(bound)))
                }
                None => (false, None),
            },
            ButtonState::Released => (self.consumed.remove(&input), None),
        }
    }

    /// A mouse button message.
    pub(crate) fn button(
        &mut self,
        bindings: &Bindings,
        button: MouseButton,
        state: ButtonState,
        over_open: bool,
    ) -> (bool, Option<Hit>) {
        let input = Input::Mouse(button);
        let (taken, hit) = match state {
            ButtonState::Released => (self.consumed.remove(&input), None),
            // The left button clicks the overlay, never a binding.
            ButtonState::Pressed if button == MouseButton::Left => (false, None),
            ButtonState::Pressed if self.capturing.is_some() => {
                self.consumed.insert(input);
                let binding = Binding {
                    mods: self.held,
                    input,
                };
                (true, Some(Hit::Captured(binding)))
            }
            // Over the open overlay its own gestures win (the capture modal's right-drag pans,
            // its wheel zooms): a binding acts only off it (review_0003 C08).
            ButtonState::Pressed if over_open => (false, None),
            ButtonState::Pressed => match bindings.lookup(self.held, input) {
                Some(bound) => {
                    self.consumed.insert(input);
                    (true, Some(Hit::Action(bound)))
                }
                None => (false, None),
            },
        };
        if taken {
            self.buttons_taken.push((button, state));
        }
        (taken, hit)
    }

    /// A wheel message; `now` is real time in seconds. Returns whether to zero it.
    pub(crate) fn wheel(
        &mut self,
        bindings: &Bindings,
        x: f32,
        y: f32,
        now: f64,
    ) -> (bool, Option<Hit>) {
        let direction = if y.abs() >= x.abs() {
            match y {
                y if y > 0.0 => Wheel::Up,
                y if y < 0.0 => Wheel::Down,
                _ => return (false, None),
            }
        } else if x > 0.0 {
            Wheel::Right
        } else {
            Wheel::Left
        };
        let input = Input::Wheel(direction);
        let same_turn = self.wheel_last.is_some_and(|last| now - last < WHEEL_GAP);
        let hit = if self.capturing.is_some() {
            Some(Hit::Captured(Binding {
                mods: self.held,
                input,
            }))
        } else if let Some(bound) = bindings.lookup(self.held, input) {
            (!same_turn).then_some(Hit::Action(bound))
        } else if same_turn && self.wheel_taken {
            None
        } else {
            return (false, None);
        };
        self.wheel_last = Some(now);
        self.wheel_taken = true;
        (true, hit)
    }

    /// A gamepad button's raw value. Returns whether to zero it.
    pub(crate) fn pad(
        &mut self,
        bindings: &Bindings,
        gamepad: Entity,
        button: GamepadButton,
        value: f32,
    ) -> (bool, Option<Hit>) {
        let key = (gamepad, button);
        let was = self.pads.contains(&key);
        let pressed = if was {
            value > PAD_RELEASE
        } else {
            value >= PAD_PRESS
        };
        if pressed {
            self.pads.insert(key);
        } else {
            self.pads.remove(&key);
        }
        let input = Input::Gamepad(button);
        if pressed && !was {
            let binding = Binding {
                mods: self.held,
                input,
            };
            if self.capturing.is_some() {
                self.consumed.insert(input);
                return (true, Some(Hit::Captured(binding)));
            }
            if let Some(bound) = bindings.lookup(self.held, input) {
                self.consumed.insert(input);
                return (true, Some(Hit::Action(bound)));
            }
            return (false, None);
        }
        if !pressed && was {
            return (self.consumed.remove(&input), None);
        }
        (self.consumed.contains(&input), None)
    }
}

/// Carries out what an input did: an action for the overlay, or the slot being set.
pub(crate) fn apply(
    hit: Hit,
    bindings: &mut Bindings,
    state: &mut BindState,
    overlay: &mut Overlay,
) {
    match hit {
        Hit::Action(Bound::Toggle) => overlay.actions.push(Action::Toggle),
        Hit::Action(Bound::QuickCapture) => overlay.actions.push(Action::QuickCapture),
        // `lookup` finds only the global actions; the others are their handlers'.
        Hit::Action(_) => {}
        Hit::Cancel => {
            state.capturing = None;
            state.message = None;
        }
        Hit::Captured(binding) => {
            if let Some((bound, slot)) = state.capturing.take() {
                if !bound.global() && !matches!(binding.input, Input::Key(_)) {
                    // Over the overlay, buttons and the wheel are its own gestures.
                    state.message = Some(format!(
                        "“{}” acts in the overlay, where the mouse and gamepad are its own: \
                         bind a key.",
                        bound.name()
                    ));
                    state.capturing = Some((bound, slot));
                    return;
                }
                let mut message = bindings.set(bound, slot, binding);
                if let Some(err) = bindings.save() {
                    message = err;
                }
                info!("playtest overlay: {message}");
                state.message = Some(message);
            }
        }
    }
}

/// `PreUpdate`, before bevy turns raw gamepad events into button state: a bound gamepad
/// button's press and release become zero, and act.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn intercept_gamepad(
    mut bindings: ResMut<Bindings>,
    mut state: ResMut<BindState>,
    mut overlay: ResMut<Overlay>,
    mut raw: MessageMutator<RawGamepadEvent>,
    mut raw_buttons: MessageMutator<RawGamepadButtonChangedEvent>,
) {
    let mut zeroed = Vec::new();
    for event in raw.read() {
        if let RawGamepadEvent::Button(event) = event {
            let (zero, hit) = state.pad(&bindings, event.gamepad, event.button, event.value);
            if zero {
                event.value = 0.0;
                zeroed.push((event.gamepad, event.button));
            }
            if let Some(hit) = hit {
                apply(hit, &mut bindings, &mut state, &mut overlay);
            }
        }
    }
    // bevy_gilrs writes each button change twice: as a `RawGamepadEvent` and on its own.
    for event in raw_buttons.read() {
        if zeroed.contains(&(event.gamepad, event.button)) {
            event.value = 0.0;
        }
    }
}

/// The Keys menu's buttons.
#[derive(Debug, Clone)]
pub(crate) enum KeysAction {
    Toggle,
    Set(Bound, usize),
    Unbind,
    Cancel,
    Reset,
}

impl KeysAction {
    pub(crate) fn from_signal(name: &str, payload: &Value) -> Option<Self> {
        Some(match name {
            "harness:keys" => Self::Toggle,
            "harness:keys-unbind" => Self::Unbind,
            "harness:keys-cancel" => Self::Cancel,
            "harness:keys-reset" => Self::Reset,
            "harness:keys-set" => {
                let bound = Bound::from_id(payload.get("action")?.as_str()?)?;
                let slot = payload.get("slot")?.as_u64()? as usize;
                (slot < SLOTS).then_some(Self::Set(bound, slot))?
            }
            _ => return None,
        })
    }
}

pub(crate) fn run(world: &mut World, action: KeysAction) {
    world.resource_scope(|world, mut bindings: Mut<Bindings>| {
        let mut state = world.resource_mut::<BindState>();
        match action {
            KeysAction::Toggle => {
                state.open = !state.open;
                state.capturing = None;
                state.message = None;
            }
            KeysAction::Set(bound, slot) => {
                state.capturing = Some((bound, slot));
                state.lone_modifier = None;
                state.message = None;
            }
            KeysAction::Cancel => state.capturing = None,
            KeysAction::Unbind => {
                if let Some((bound, slot)) = state.capturing.take() {
                    state.message = Some(match bindings.unbind(bound, slot) {
                        Ok(()) => bindings.save().unwrap_or_else(|| {
                            format!("{}: slot {} unbound.", bound.name(), slot + 1)
                        }),
                        Err(err) => err,
                    });
                }
            }
            KeysAction::Reset => {
                state.capturing = None;
                state.message = Some(
                    bindings
                        .reset()
                        .unwrap_or_else(|| "Back to the defaults.".to_owned()),
                );
            }
        }
    });
}

/// The Keys menu's root (the dimmed window) and its template.
#[derive(Component)]
struct KeysRoot;

#[derive(Component)]
pub(crate) struct KeysUi;

/// The Keys menu's width, before the overlay's scale.
const MENU_WIDTH: f32 = 640.0;

/// `PostUpdate`, before bevy_markup renders: the Keys menu is there while it is open and the
/// overlay is (closing the overlay closes it), its context written when it changes.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn update_keys_menu(world: &mut World) {
    let overlay_open = world.resource::<Overlay>().open;
    if !overlay_open {
        world.resource_mut::<BindState>().open = false;
    }
    let open = world.resource::<BindState>().open;
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<KeysRoot>>()
        .iter(world)
        .collect();
    if !open {
        for root in roots {
            world.entity_mut(root).despawn();
        }
        return;
    }
    if roots.is_empty() {
        let root = super::dialogs::spawn_root(world, KeysRoot, i32::MAX - 2, true);
        let assets = world.resource::<AssetServer>().clone();
        let scale = *world.resource::<super::OverlayScale>();
        let template = world
            .spawn((
                KeysUi,
                super::HarnessUi,
                bevy_markup::prelude::HtmlUi::new(
                    assets.load("embedded://bevy_mcp_harness/overlay/keys.html"),
                ),
                bevy_markup::prelude::HtmlStylesheet(assets.load(super::STYLESHEET)),
                bevy_markup::prelude::TemplateContext::new(),
                Node {
                    flex_direction: FlexDirection::Column,
                    width: scale.px(MENU_WIDTH),
                    max_width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
            ))
            .id();
        world.entity_mut(root).add_child(template);
    }
    let bar = world
        .resource::<super::scroll::Scrollbars>()
        .states
        .get("keys-list")
        .copied()
        .unwrap_or_default();
    let bindings = world.resource::<Bindings>();
    let value = json!({
        "keys": context(bindings, world.resource::<BindState>()),
        "key": bindings.labels(),
        "scroll": {"keys-list": bar},
    });
    let next = bevy_markup::prelude::TemplateContext::from_serialize(&value);
    let mut contexts =
        world.query_filtered::<&mut bevy_markup::prelude::TemplateContext, With<KeysUi>>();
    for mut context in contexts.iter_mut(world) {
        if context.0 != next.0 {
            *context = next.clone();
        }
    }
}

/// Esc closes the Keys menu (while it waits for an input, Esc cancels that instead and is
/// taken before this reads it).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn escape_closes_the_menu(
    mut keys: MessageReader<bevy::input::keyboard::KeyboardInput>,
    mut state: ResMut<BindState>,
) {
    let escape = keys
        .read()
        .any(|key| key.state == ButtonState::Pressed && key.key_code == KeyCode::Escape);
    if escape && state.open && state.capturing.is_none() {
        state.open = false;
        state.message = None;
    }
}

/// What a slot of `bound` takes, for the menu's words.
fn takes(bound: Bound) -> &'static str {
    if bound.global() {
        "A key (Ctrl, Shift, Alt held if you like, or one of them alone), a mouse button but \
         the left, the wheel or a gamepad button."
    } else {
        "A key, Ctrl, Shift, Alt held if you like (in the overlay, the mouse and gamepad are \
         its own)."
    }
}

/// The Keys menu and the controls' key labels.
pub(crate) fn context(bindings: &Bindings, state: &BindState) -> Value {
    let mut group = "";
    let rows: Vec<Value> = Bound::ALL
        .into_iter()
        .map(|bound| {
            let first = bound.group() != group;
            group = bound.group();
            let slots: Vec<Value> = (0..SLOTS)
                .map(|slot| {
                    let capturing = state.capturing == Some((bound, slot));
                    let label = if capturing {
                        "press…".to_owned()
                    } else {
                        bindings.slots[bound as usize][slot]
                            .map_or_else(|| "—".to_owned(), |b| b.to_string())
                    };
                    json!({"slot": slot, "label": label, "capturing": capturing})
                })
                .collect();
            json!({
                "id": bound.id(),
                "name": bound.name(),
                "group": bound.group(),
                "first": first,
                "takes": takes(bound),
                "slots": slots,
            })
        })
        .collect();
    json!({
        "open": state.open,
        "rows": rows,
        "capturing": state.capturing.map(|(bound, _)| bound.name()),
        "takes": state.capturing.map(|(bound, _)| takes(bound)),
        "file": bindings.file.as_ref().map(|file| file.display().to_string()),
        "message": state.message,
        "toggle": bindings.label(Bound::Toggle),
        "quick": bindings.label(Bound::QuickCapture),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parse(text: &str) -> Binding {
        text.parse().unwrap_or_else(|err| panic!("{text}: {err}"))
    }

    #[test]
    fn bindings_parse_and_print() {
        for (text, printed) in [
            ("F4", "F4"),
            ("shift+F5", "Shift+F5"),
            ("Q", "KeyQ"),
            ("1", "Digit1"),
            ("Alt+Ctrl+KeyQ", "Ctrl+Alt+KeyQ"),
            ("Mouse:back", "Mouse:Back"),
            ("Mouse:9", "Mouse:9"),
            ("wheel:Down", "Wheel:Down"),
            ("Ctrl+Wheel:Up", "Ctrl+Wheel:Up"),
            ("Gamepad:Select", "Gamepad:Select"),
            ("ShiftLeft", "ShiftLeft"),
        ] {
            assert_eq!(parse(text).to_string(), printed);
        }
        for bad in [
            "",
            "Escape",
            "Mouse:Left",
            "Hyper+F4",
            "Gamepad:Nope",
            "Wheel:In",
            "F99",
        ] {
            assert!(bad.parse::<Binding>().is_err(), "{bad}");
        }
        // f5 isn't a variant name, but F5 is; lower-case names are refused rather than guessed.
        assert!("f5".parse::<Binding>().is_err());
    }

    fn bindings() -> Bindings {
        let config = OverlayBindings {
            toggle: vec!["F4".into(), "Gamepad:Select".into()],
            quick_capture: vec!["Shift+Wheel:Down".into(), "Mouse:Back".into()],
            file: None,
        };
        Bindings::load(&config)
    }

    #[test]
    fn a_bound_input_acts_and_its_release_is_taken_too() {
        let b = bindings();
        let mut s = BindState::default();
        let press = ButtonState::Pressed;
        let release = ButtonState::Released;
        assert_eq!(
            s.key(&b, KeyCode::F4, press, false, false),
            (true, Some(Hit::Action(Bound::Toggle)))
        );
        assert_eq!(
            s.key(&b, KeyCode::F4, press, true, false),
            (true, None),
            "a repeat"
        );
        assert_eq!(s.key(&b, KeyCode::F4, release, false, false), (true, None));
        // With Shift held, F4 is another input: the game's.
        s.key(&b, KeyCode::ShiftLeft, press, false, false);
        assert_eq!(s.key(&b, KeyCode::F4, press, false, false), (false, None));
        s.key(&b, KeyCode::F4, release, false, false);
        // Shift+wheel down, once per turn of the wheel.
        assert_eq!(
            s.wheel(&b, 0.0, -1.0, 10.0),
            (true, Some(Hit::Action(Bound::QuickCapture)))
        );
        assert_eq!(s.wheel(&b, 0.0, -1.0, 10.1), (true, None));
        assert_eq!(
            s.wheel(&b, 0.0, -1.0, 11.0),
            (true, Some(Hit::Action(Bound::QuickCapture)))
        );
        s.key(&b, KeyCode::ShiftLeft, release, false, false);
        assert_eq!(
            s.wheel(&b, 0.0, -1.0, 12.0),
            (false, None),
            "no Shift: the game's"
        );
        // A gamepad button: pressed past the threshold, held, released below it.
        let pad = Entity::from_raw_u32(7).unwrap();
        assert_eq!(s.pad(&b, pad, GamepadButton::Select, 0.5), (false, None));
        assert_eq!(
            s.pad(&b, pad, GamepadButton::Select, 1.0),
            (true, Some(Hit::Action(Bound::Toggle)))
        );
        assert_eq!(s.pad(&b, pad, GamepadButton::Select, 0.9), (true, None));
        assert_eq!(s.pad(&b, pad, GamepadButton::Select, 0.0), (true, None));
        assert_eq!(s.pad(&b, pad, GamepadButton::South, 1.0), (false, None));
        assert_eq!(
            s.button(&b, MouseButton::Back, press, false),
            (true, Some(Hit::Action(Bound::QuickCapture)))
        );
        assert_eq!(
            s.button(&b, MouseButton::Back, release, false),
            (true, None)
        );
        assert_eq!(s.button(&b, MouseButton::Left, press, false), (false, None));
        // Over the open overlay a bound button is the overlay's gesture (review_0003 C08); its
        // release is not taken either, since its press wasn't.
        assert_eq!(s.button(&b, MouseButton::Back, press, true), (false, None));
        assert_eq!(
            s.button(&b, MouseButton::Back, release, true),
            (false, None)
        );
    }

    #[test]
    fn a_text_field_keeps_its_letters() {
        let config = OverlayBindings {
            toggle: vec!["KeyQ".into(), "Ctrl+KeyQ".into()],
            file: None,
            ..OverlayBindings::default()
        };
        let b = Bindings::load(&config);
        let mut s = BindState::default();
        assert_eq!(
            s.key(&b, KeyCode::KeyQ, ButtonState::Pressed, false, true),
            (false, None)
        );
        s.key(&b, KeyCode::KeyQ, ButtonState::Released, false, true);
        s.key(&b, KeyCode::ControlLeft, ButtonState::Pressed, false, true);
        assert_eq!(
            s.key(&b, KeyCode::KeyQ, ButtonState::Pressed, false, true),
            (true, Some(Hit::Action(Bound::Toggle)))
        );
    }

    #[test]
    fn setting_a_slot_takes_the_next_input_and_moves_it() {
        let mut b = bindings();
        let mut s = BindState::default();
        let mut overlay = Overlay::default();
        s.capturing = Some((Bound::QuickCapture, 0));
        // The left button is for clicking the overlay's own buttons.
        assert_eq!(
            s.button(&b, MouseButton::Left, ButtonState::Pressed, true),
            (false, None)
        );
        // F4 is the toggle's: setting it here moves it, and the toggle keeps its gamepad key.
        let (taken, hit) = s.key(&b, KeyCode::F4, ButtonState::Pressed, false, false);
        assert!(taken);
        apply(hit.unwrap(), &mut b, &mut s, &mut overlay);
        assert!(overlay.actions.is_empty(), "binding doesn't act");
        assert_eq!(
            b.lookup(0, Input::Key(KeyCode::F4)),
            Some(Bound::QuickCapture)
        );
        assert_eq!(b.label(Bound::Toggle).as_deref(), Some("Gamepad:Select"));
        assert!(s.message.as_deref().unwrap().contains("no longer"));
        // Its release is taken too: it was the overlay's press.
        assert_eq!(
            s.key(&b, KeyCode::F4, ButtonState::Released, false, false),
            (true, None)
        );
        // The toggle's last key can't be unbound.
        assert!(b.unbind(Bound::Toggle, 1).is_err());
        // A modifier alone, bound on its release; Escape cancels.
        s.capturing = Some((Bound::QuickCapture, 1));
        s.key(&b, KeyCode::ShiftRight, ButtonState::Pressed, false, false);
        let (_, hit) = s.key(&b, KeyCode::ShiftRight, ButtonState::Released, false, false);
        assert_eq!(hit.map(|h| matches!(h, Hit::Captured(_))), Some(true));
        s.capturing = Some((Bound::QuickCapture, 1));
        assert_eq!(
            s.key(&b, KeyCode::Escape, ButtonState::Pressed, false, false),
            (true, Some(Hit::Cancel))
        );
        // Reset: the config's again.
        b.reset();
        assert_eq!(b.lookup(0, Input::Key(KeyCode::F4)), Some(Bound::Toggle));
    }

    #[test]
    fn the_persons_bindings_are_kept_in_the_file() {
        let dir = crate::brp::tests::test_run_dir();
        let file = dir.join("settings.toml");
        let config = OverlayBindings {
            file: Some(file.clone()),
            ..OverlayBindings::default()
        };
        let mut b = Bindings::load(&config);
        b.set(Bound::QuickCapture, 1, parse("Gamepad:North"));
        assert_eq!(b.save(), None);
        let again = Bindings::load(&config);
        assert_eq!(
            again.lookup(0, Input::Gamepad(GamepadButton::North)),
            Some(Bound::QuickCapture)
        );
        assert_eq!(
            again.lookup(0, Input::Key(KeyCode::F5)),
            Some(Bound::QuickCapture)
        );
        // A file that leaves the overlay without a key is overruled for that key.
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("quick_capture = [\n    \"F5\",\n    \"Gamepad:North\",\n]")
                || text.contains(r#"quick_capture = ["F5", "Gamepad:North"]"#),
            "{text}"
        );
        std::fs::write(
            &file,
            "[keys]\ntoggle = []\nquick_capture = [\"F6\"]\nnext_capture = [\"Ctrl+KeyE\"]\n",
        )
        .unwrap();
        let fixed = Bindings::load(&config);
        assert_eq!(
            fixed.lookup(0, Input::Key(KeyCode::F4)),
            Some(Bound::Toggle)
        );
        assert_eq!(
            fixed.lookup(0, Input::Key(KeyCode::F6)),
            Some(Bound::QuickCapture)
        );
        assert_eq!(fixed.labels()["next_capture"], "Ctrl+E");
        assert_eq!(
            fixed.labels()["previous_capture"],
            "A",
            "the rest keep their defaults"
        );
        assert_eq!(fixed.labels()["fit"], "Ctrl+0 or Ctrl+Numpad0");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An action of the open overlay takes keys: a mouse button there is the overlay's own
    /// gesture. The slot keeps waiting, and says why.
    #[test]
    fn in_overlay_actions_take_keys_only() {
        let mut b = Bindings::load(&OverlayBindings {
            file: None,
            ..OverlayBindings::default()
        });
        let mut state = BindState {
            capturing: Some((Bound::Step, 0)),
            ..BindState::default()
        };
        let mut overlay = Overlay::default();
        apply(
            Hit::Captured(parse("Mouse:Back")),
            &mut b,
            &mut state,
            &mut overlay,
        );
        assert_eq!(b.labels()["step"], ".", "unchanged");
        assert_eq!(state.capturing, Some((Bound::Step, 0)), "still waiting");
        assert!(state.message.as_deref().unwrap().contains("bind a key"));
        apply(
            Hit::Captured(parse("Shift+KeyE")),
            &mut b,
            &mut state,
            &mut overlay,
        );
        assert_eq!(b.labels()["step"], "Shift+E");
        // The global ones still take any input.
        state.capturing = Some((Bound::QuickCapture, 1));
        apply(
            Hit::Captured(parse("Mouse:Back")),
            &mut b,
            &mut state,
            &mut overlay,
        );
        assert_eq!(b.labels()["quick_capture"], "F5 or Mouse:Back");
    }

    /// Every action has a default, no two share one, and each prints back as it is written.
    #[test]
    fn defaults_are_distinct_and_parse() {
        let b = Bindings::load(&OverlayBindings {
            file: None,
            ..OverlayBindings::default()
        });
        let mut seen = Vec::new();
        for (bound, row) in Bound::ALL.into_iter().zip(&b.slots) {
            assert!(row[0].is_some(), "{bound:?} has a default");
            for binding in row.iter().flatten() {
                assert!(!seen.contains(binding), "{binding} twice");
                seen.push(*binding);
            }
            assert_eq!(Bound::from_id(bound.id()), Some(bound));
        }
    }

    fn any_binding() -> impl Strategy<Value = Binding> {
        let input = prop_oneof![
            prop::sample::select(vec![
                KeyCode::F4,
                KeyCode::KeyQ,
                KeyCode::Digit7,
                KeyCode::Backquote,
                KeyCode::ShiftLeft,
                KeyCode::NumpadAdd,
            ])
            .prop_map(Input::Key),
            prop::sample::select(vec![
                MouseButton::Right,
                MouseButton::Middle,
                MouseButton::Back,
                MouseButton::Forward,
                MouseButton::Other(5),
            ])
            .prop_map(Input::Mouse),
            prop::sample::select(vec![Wheel::Up, Wheel::Down, Wheel::Left, Wheel::Right])
                .prop_map(Input::Wheel),
            prop::sample::select(vec![
                GamepadButton::South,
                GamepadButton::Select,
                GamepadButton::LeftTrigger2,
                GamepadButton::DPadUp,
            ])
            .prop_map(Input::Gamepad),
        ];
        (0u8..16, input).prop_map(|(mods, input)| Binding { mods, input })
    }

    proptest! {
        /// What is printed (the file, the overlay) parses back to the same binding.
        #[test]
        fn printed_bindings_parse_back(binding in any_binding()) {
            prop_assert_eq!(binding.to_string().parse::<Binding>(), Ok(binding));
        }

        /// Any text is a binding or an error, never a panic.
        #[test]
        fn any_text_parses_or_errs(text in ".{0,40}") {
            let _ = text.parse::<Binding>();
        }
    }
}
