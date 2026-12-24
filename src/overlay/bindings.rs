//! The overlay's key bindings: which input opens and closes it, and which takes a quick
//! capture. Any key (with Ctrl, Shift, Alt or Super held, or a modifier alone), a mouse button
//! but the left one (the overlay's own click), a wheel direction or a gamepad button; two
//! slots per action. Set in the config (`McpHarnessConfig::overlay_bindings`, `--overlay-key`,
//! `--quick-capture-key`), and by the person in the overlay's Keys section: click a slot,
//! press the input. What they set is kept in a file (default `mcp_harness/overlay_bindings.json`)
//! and wins over the config at the next start; Reset to defaults goes back to the config's.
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
/// A person rebinds them in the overlay; what they set is kept in [`file`](Self::file) and
/// wins over these at the next start.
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
    /// Where the person's own bindings are kept (default `mcp_harness/overlay_bindings.json`,
    /// under the working directory); `None` keeps them for this run only.
    pub file: Option<PathBuf>,
}

impl Default for OverlayBindings {
    fn default() -> Self {
        Self {
            toggle: vec!["F4".to_owned()],
            quick_capture: vec!["F5".to_owned()],
            file: Some(PathBuf::from("mcp_harness").join("overlay_bindings.json")),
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

/// What a binding does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Bound {
    Toggle,
    QuickCapture,
}

impl Bound {
    const ALL: [Bound; 2] = [Bound::Toggle, Bound::QuickCapture];

    fn id(self) -> &'static str {
        match self {
            Bound::Toggle => "toggle",
            Bound::QuickCapture => "quick_capture",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Bound::Toggle => "Open / close the overlay",
            Bound::QuickCapture => "Quick capture",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|bound| bound.id() == id)
    }
}

type Slots = [[Option<Binding>; SLOTS]; 2];

fn slots_of(lists: [&[String]; 2], from: &str) -> Slots {
    let mut slots = [[None; SLOTS]; 2];
    for (row, list) in slots.iter_mut().zip(lists) {
        let parsed = list.iter().filter_map(|text| {
            text.parse::<Binding>()
                .map_err(|err| warn!("playtest overlay: {from}: binding `{text}`: {err}"))
                .ok()
        });
        for (slot, binding) in row.iter_mut().zip(parsed) {
            *slot = Some(binding);
        }
    }
    slots
}

/// The bindings in force.
#[derive(Resource)]
pub(crate) struct Bindings {
    slots: Slots,
    defaults: Slots,
    file: Option<PathBuf>,
}

impl Bindings {
    pub(crate) fn load(config: &OverlayBindings) -> Self {
        let defaults = slots_of([&config.toggle, &config.quick_capture], "config");
        let mut slots = defaults;
        if let Some(file) = &config.file
            && let Ok(text) = std::fs::read_to_string(file)
        {
            match serde_json::from_str::<Value>(&text) {
                Ok(saved) => {
                    let from = file.display().to_string();
                    for (i, bound) in Bound::ALL.into_iter().enumerate() {
                        if let Some(list) = saved.get(bound.id()).and_then(Value::as_array) {
                            let list: Vec<String> = list
                                .iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect();
                            slots[i] = slots_of([&list, &[]], &from)[0];
                        }
                    }
                    // Without a way to open the overlay, there is no way to fix that in it.
                    if slots[0].iter().all(Option::is_none) {
                        slots[0] = defaults[0];
                    }
                }
                Err(err) => warn!("playtest overlay: {}: {err}", file.display()),
            }
        }
        Self {
            slots,
            defaults,
            file: config.file.clone(),
        }
    }

    fn lookup(&self, mods: u8, input: Input) -> Option<Bound> {
        let wanted = Binding { mods, input };
        Bound::ALL
            .into_iter()
            .zip(&self.slots)
            .find(|(_, row)| row.contains(&Some(wanted)))
            .map(|(bound, _)| bound)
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
        Ok(())
    }

    fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (bound, row) in Bound::ALL.into_iter().zip(&self.slots) {
            let list: Vec<String> = row.iter().flatten().map(ToString::to_string).collect();
            map.insert(bound.id().to_owned(), json!(list));
        }
        Value::Object(map)
    }

    /// Writes the bindings to the file (`.tmp`, then renamed); `Some(error)` when it failed.
    fn save(&self) -> Option<String> {
        let file = self.file.as_ref()?;
        let write = || -> std::io::Result<()> {
            if let Some(dir) = file.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = file.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&self.to_json())?)?;
            std::fs::rename(&tmp, file)
        };
        write()
            .err()
            .map(|err| format!("couldn't save the bindings to {}: {err}", file.display()))
    }

    fn reset(&mut self) -> Option<String> {
        self.slots = self.defaults;
        let file = self.file.as_ref()?;
        match std::fs::remove_file(file) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                Some(format!("couldn't remove {}: {err}", file.display()))
            }
            _ => None,
        }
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
    /// The Keys section is open.
    pub(crate) open: bool,
    message: Option<String>,
}

impl BindState {
    /// The Keys section is waiting for an input to bind: every key is that input's.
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
        Hit::Cancel => {
            state.capturing = None;
            state.message = None;
        }
        Hit::Captured(binding) => {
            if let Some((bound, slot)) = state.capturing.take() {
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

/// The Keys section's buttons.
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

/// The Keys section, for the controls' template.
pub(crate) fn context(bindings: &Bindings, state: &BindState) -> Value {
    let rows: Vec<Value> = Bound::ALL
        .into_iter()
        .map(|bound| {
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
            json!({"id": bound.id(), "name": bound.name(), "slots": slots})
        })
        .collect();
    json!({
        "open": state.open,
        "rows": rows,
        "capturing": state.capturing.map(|(bound, _)| bound.name()),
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
        let file = dir.join("bindings.json");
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
        std::fs::write(&file, r#"{"toggle": [], "quick_capture": ["F6"]}"#).unwrap();
        let fixed = Bindings::load(&config);
        assert_eq!(
            fixed.lookup(0, Input::Key(KeyCode::F4)),
            Some(Bound::Toggle)
        );
        assert_eq!(
            fixed.lookup(0, Input::Key(KeyCode::F6)),
            Some(Bound::QuickCapture)
        );
        let _ = std::fs::remove_dir_all(dir);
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
