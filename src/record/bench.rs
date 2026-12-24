//! The recording-format benchmark: a generated playtest, written in several formats and
//! compressions, measured for size, encode and write cost, and decode time.
//!
//! Run it with `scripts/recording-bench.sh` (an `#[ignore]`d test, in release). The generator
//! builds the recorder's own [`FrameRecord`]s, frame by frame, from a seeded model of a
//! playtest — a person playing (held movement keys with OS key repeat, mouse look, clicks,
//! game messages), menus (typing, scrolling), idle stretches, the overlay (paused, a Capture
//! of five views, notes with entity snapshots, an agent's panel) and an agent driving the game
//! (keys, typing, clicks, screenshots, frame steps with scripts, a game's own method, annotations) —
//! with a digest every 60 frames and the wall clock every 60. JSON Lines is written the way
//! `recorder.rs` writes it: `serde_json::to_string` of the frame, a line, a flush per frame
//! (the writer thread empties its channel every frame in a running game).
//!
//! The binary formats can't take the recorder's types as they are: postcard and bitcode are
//! positional, so a field left out (`skip_serializing_if`) shifts every field after it, and
//! they can't read internally tagged enums or free-form JSON (`deserialize_any`). They get
//! [`binary`] mirror types: every field present, externally tagged enums, the free-form JSON
//! (digest, tool params, message values, components) as JSON text. MessagePack is
//! self-describing and takes the recorder's types unchanged.
//!
//! Every format is decoded again and, for the shortest duration, compared frame by frame with
//! the generator's output (through `serde_json::Value`, so a format that loses anything fails).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyCode};
use bevy::input::mouse::{MouseButton, MouseScrollUnit};
use bevy::input::touch::TouchPhase;
use bevy::math::{Vec2, Vec3};
use serde_json::{Map, Value, json};

use super::format::{EntitySnapshot, Entry, FrameRecord, RecordedInput};
use super::{Note, NoteKind};

const FPS: u64 = 60;

// ---------------------------------------------------------------------------------------------
// The generator.
// ---------------------------------------------------------------------------------------------

/// SplitMix64: seeded, so every format encodes the same playtest.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }
    /// Roughly normal, mean 0, deviation 1 (Irwin–Hall of four).
    fn normal(&mut self) -> f64 {
        (self.unit() + self.unit() + self.unit() + self.unit() - 2.0) * 1.732
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.next() as usize % items.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Segment {
    Play,
    Menu,
    Idle,
    Overlay,
    Agent,
}

struct Enemy {
    id: u64,
    name: String,
    pos: [f32; 3],
    hp: f32,
    state: &'static str,
}

struct Pending {
    at: u64,
    input: RecordedInput,
}

/// A playtest, one frame per call.
struct Playtest {
    rng: Rng,
    frame: u64,
    unix_ms: u64,
    segment: Segment,
    segment_left: u64,
    /// Held keys and the frame each was pressed (for key repeat).
    held: Vec<(KeyCode, char, u64)>,
    next_move_change: u64,
    looking: bool,
    pending: Vec<Pending>,
    typing_left: u32,
    next_agent_call: u64,
    speed: Option<f64>,
    player: [f32; 3],
    yaw: f32,
    health: f32,
    stamina: f32,
    score: u64,
    quest_stage: u32,
    enemies: Vec<Enemy>,
    note_seq: u64,
    shots: u64,
}

const MOVE_KEYS: [(KeyCode, char); 4] = [
    (KeyCode::KeyW, 'w'),
    (KeyCode::KeyA, 'a'),
    (KeyCode::KeyS, 's'),
    (KeyCode::KeyD, 'd'),
];

fn f(value: f32) -> Value {
    // As the game's reflected values reach the recorder: an f32 through `serde_json::to_value`.
    json!(value)
}

fn key(code: KeyCode, character: Option<char>, state: ButtonState, repeat: bool) -> RecordedInput {
    let logical = match character {
        Some(c) => Key::Character(c.to_string().into()),
        None => match code {
            KeyCode::Space => Key::Space,
            KeyCode::Enter => Key::Enter,
            KeyCode::Backspace => Key::Backspace,
            KeyCode::ShiftLeft => Key::Shift,
            KeyCode::Escape => Key::Escape,
            _ => Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
        },
    };
    let text = (state == ButtonState::Pressed)
        .then(|| match (character, code) {
            (Some(c), _) => Some(c.to_string()),
            (None, KeyCode::Space) => Some(" ".to_owned()),
            (None, KeyCode::Enter) => Some("\r".to_owned()),
            _ => None,
        })
        .flatten();
    RecordedInput::Key {
        code,
        logical,
        state,
        text,
        repeat,
    }
}

fn char_code(c: char) -> KeyCode {
    match c.to_ascii_lowercase() {
        'a' => KeyCode::KeyA,
        'b' => KeyCode::KeyB,
        'c' => KeyCode::KeyC,
        'd' => KeyCode::KeyD,
        'e' => KeyCode::KeyE,
        'g' => KeyCode::KeyG,
        'h' => KeyCode::KeyH,
        'i' => KeyCode::KeyI,
        'l' => KeyCode::KeyL,
        'm' => KeyCode::KeyM,
        'n' => KeyCode::KeyN,
        'o' => KeyCode::KeyO,
        'r' => KeyCode::KeyR,
        's' => KeyCode::KeyS,
        't' => KeyCode::KeyT,
        'u' => KeyCode::KeyU,
        'w' => KeyCode::KeyW,
        'y' => KeyCode::KeyY,
        ' ' => KeyCode::Space,
        _ => KeyCode::KeyX,
    }
}

const NOTE_TEXTS: [&str; 6] = [
    "the goblin walks through the wall here",
    "the gate opens before the ring is picked up — is that intended? The quest log still says find the ring.",
    "jump is too floaty",
    "after closing the inventory the camera keeps turning to the left until I touch the mouse again. Happens every time, both with the mouse and the gamepad. Repro: open inventory while moving, close it.",
    "ok",
    "frame rate drops near the waterfall; the shadows flicker on the bridge",
];

impl Playtest {
    fn new(seed: u64) -> Self {
        let mut rng = Rng(seed);
        let enemies = (0..12)
            .map(|i| Enemy {
                id: 4_294_966_000 + i * 7,
                name: format!("{}_{i}", ["goblin", "archer", "wolf"][i as usize % 3]),
                pos: [rng.normal() as f32 * 20.0, 0.0, rng.normal() as f32 * 20.0],
                hp: 30.0,
                state: "Idle",
            })
            .collect();
        Self {
            rng,
            frame: 0,
            unix_ms: 1_797_676_218_623,
            segment: Segment::Play,
            segment_left: 30 * FPS,
            held: Vec::new(),
            next_move_change: 0,
            looking: true,
            pending: Vec::new(),
            typing_left: 0,
            next_agent_call: 0,
            speed: None,
            player: [0.0, 0.0, 0.0],
            yaw: 0.0,
            health: 100.0,
            stamina: 100.0,
            score: 0,
            quest_stage: 1,
            enemies,
            note_seq: 0,
            shots: 0,
        }
    }

    fn next_frame(&mut self) -> FrameRecord {
        let mut out = FrameRecord {
            frame: self.frame,
            ..Default::default()
        };
        let jitter = self.rng.normal() * 300_000.0;
        let hitch = if self.rng.chance(1.0 / 2000.0) {
            self.rng.range(30_000_000, 200_000_000) as f64
        } else {
            0.0
        };
        out.dt_ns = (16_666_667.0 + jitter + hitch).max(1_000_000.0) as u64;
        self.unix_ms += out.dt_ns / 1_000_000;

        if self.segment_left == 0 {
            self.switch_segment(&mut out);
        }
        self.segment_left -= 1;

        // Releases scheduled by earlier presses (a click, a jump), unless the overlay took them.
        let now = self.frame;
        let (due, later): (Vec<_>, Vec<_>) = self.pending.drain(..).partition(|p| p.at <= now);
        self.pending = later;
        out.inputs.extend(due.into_iter().map(|p| p.input));

        match self.segment {
            Segment::Play => self.play(&mut out),
            Segment::Menu => self.menu(&mut out),
            Segment::Idle => {
                if self.rng.chance(0.02) {
                    out.inputs.push(RecordedInput::MouseMotion {
                        delta: Vec2::new(self.rng.normal() as f32, self.rng.normal() as f32),
                    });
                }
            }
            Segment::Overlay => self.overlay(&mut out),
            Segment::Agent => self.agent(&mut out),
        }
        out.paused = self.segment == Segment::Overlay;
        out.speed = self.speed;
        self.simulate();
        if self.frame.is_multiple_of(60) {
            out.digest = Some(self.digest());
            out.unix_ms = Some(self.unix_ms);
        }
        self.frame += 1;
        out
    }

    fn switch_segment(&mut self, out: &mut FrameRecord) {
        let was = self.segment;
        let roll = self.rng.unit();
        self.segment = match roll {
            r if r < 0.55 => Segment::Play,
            r if r < 0.65 => Segment::Menu,
            r if r < 0.75 => Segment::Idle,
            r if r < 0.85 => Segment::Overlay,
            _ => Segment::Agent,
        };
        let seconds = match self.segment {
            Segment::Play => self.rng.range(20, 180),
            Segment::Menu => self.rng.range(5, 40),
            Segment::Idle => self.rng.range(5, 60),
            Segment::Overlay => self.rng.range(15, 120),
            Segment::Agent => self.rng.range(10, 90),
        };
        self.segment_left = seconds * FPS;
        self.speed = None;
        if was == Segment::Overlay && self.segment != Segment::Overlay {
            out.entries.push(Entry::Overlay { open: false });
            out.entries.push(self.tool(
                "human",
                "game/time",
                json!({"action": "resume", "client": "human"}),
            ));
        }
        if self.segment == Segment::Overlay && was != Segment::Overlay {
            // Opening releases everything held, with real messages.
            for (code, c, _) in self.held.drain(..) {
                out.inputs
                    .push(key(code, Some(c), ButtonState::Released, false));
            }
            out.inputs.extend(self.pending.drain(..).map(|p| p.input));
            out.entries.push(Entry::Overlay { open: true });
            out.entries.push(self.tool(
                "human",
                "game/time",
                json!({"action": "pause", "client": "human"}),
            ));
        }
        if self.segment == Segment::Agent && self.rng.chance(0.3) {
            self.speed = Some(0.5);
        }
    }

    fn tool(&mut self, by: &str, method: &str, params: Value) -> Entry {
        Entry::Tool {
            by: Some(by.to_owned()),
            method: method.to_owned(),
            params: Some(params),
            ok: !self.rng.chance(0.03),
        }
    }

    fn play(&mut self, out: &mut FrameRecord) {
        if self.frame >= self.next_move_change {
            self.next_move_change = self.frame + self.rng.range(18, 150);
            // Let go of some keys, press others.
            let mut kept = Vec::new();
            for (code, c, since) in self.held.drain(..) {
                if self.rng.chance(0.5) {
                    out.inputs
                        .push(key(code, Some(c), ButtonState::Released, false));
                } else {
                    kept.push((code, c, since));
                }
            }
            self.held = kept;
            if self.rng.chance(0.8) {
                let (code, c) = *self.rng.pick(&MOVE_KEYS);
                if !self.held.iter().any(|(held, ..)| *held == code) {
                    out.inputs
                        .push(key(code, Some(c), ButtonState::Pressed, false));
                    self.held.push((code, c, self.frame));
                }
            }
            if self.rng.chance(0.1) {
                self.looking = !self.looking;
            }
        }
        // OS key repeat: after 0.5 s, about 30 a second, with text.
        for (code, c, since) in &self.held {
            if self.frame > since + 30 && (self.frame - since).is_multiple_of(2) {
                out.inputs
                    .push(key(*code, Some(*c), ButtonState::Pressed, true));
            }
        }
        if self.looking {
            for _ in 0..self.rng.range(1, 2) {
                let delta = Vec2::new(
                    (self.rng.normal() * 4.0) as f32,
                    (self.rng.normal() * 1.5) as f32,
                );
                self.yaw += delta.x * 0.002;
                out.inputs.push(RecordedInput::MouseMotion { delta });
            }
        }
        if self.rng.chance(1.0 / 45.0) {
            out.inputs.push(RecordedInput::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Pressed,
            });
            let at = self.frame + self.rng.range(4, 10);
            self.pending.push(Pending {
                at,
                input: RecordedInput::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Released,
                },
            });
        }
        for (code, p) in [(KeyCode::Space, 1.0 / 200.0), (KeyCode::KeyE, 1.0 / 400.0)] {
            if self.rng.chance(p) {
                let c = (code == KeyCode::KeyE).then_some('e');
                out.inputs.push(key(code, c, ButtonState::Pressed, false));
                let at = self.frame + self.rng.range(4, 12);
                self.pending.push(Pending {
                    at,
                    input: key(code, c, ButtonState::Released, false),
                });
            }
        }
        if self.rng.chance(1.0 / 120.0) {
            out.entries.push(self.game_message());
        }
    }

    fn game_message(&mut self) -> Entry {
        let enemy = &self.enemies[self.rng.next() as usize % self.enemies.len()];
        let (name, value) = match self.rng.range(0, 3) {
            0 => (
                "DamageTaken",
                json!({"amount": f(self.rng.range(1, 20) as f32), "source": enemy.name,
                       "position": [f(self.player[0]), f(self.player[1]), f(self.player[2])]}),
            ),
            1 => (
                "EnemyKilled",
                json!({"enemy": enemy.id, "name": enemy.name, "by": "sword", "score": 50}),
            ),
            2 => (
                "ItemPicked",
                json!({"item": *self.rng.pick(&["potion", "arrow", "coin", "ring_of_opening"]),
                       "count": self.rng.range(1, 5)}),
            ),
            _ => (
                "QuestAdvanced",
                json!({"quest": "the_gate", "stage": self.quest_stage}),
            ),
        };
        Entry::Message {
            name: name.to_owned(),
            value,
        }
    }

    fn menu(&mut self, out: &mut FrameRecord) {
        if self.rng.chance(0.6) {
            out.inputs.push(RecordedInput::MouseMotion {
                delta: Vec2::new(
                    (self.rng.normal() * 6.0) as f32,
                    (self.rng.normal() * 6.0) as f32,
                ),
            });
        }
        if self.rng.chance(1.0 / 90.0) {
            out.inputs.push(RecordedInput::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Pressed,
            });
            let at = self.frame + 5;
            self.pending.push(Pending {
                at,
                input: RecordedInput::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Released,
                },
            });
        }
        if self.rng.chance(1.0 / 30.0) {
            out.inputs.push(RecordedInput::MouseWheel {
                unit: MouseScrollUnit::Line,
                x: 0.0,
                y: if self.rng.chance(0.5) { 1.0 } else { -1.0 },
                phase: TouchPhase::Moved,
            });
        }
        if self.typing_left == 0 && self.rng.chance(1.0 / 600.0) {
            self.typing_left = self.rng.range(5, 30) as u32;
        }
        if self.typing_left > 0 && self.frame.is_multiple_of(7) {
            self.typing_left -= 1;
            let c = *self
                .rng
                .pick(&['a', 'e', 'i', 'o', 'n', 'r', 's', 't', 'l', ' ']);
            let code = char_code(c);
            let ch = (c != ' ').then_some(c);
            out.inputs.push(key(code, ch, ButtonState::Pressed, false));
            out.inputs.push(key(code, ch, ButtonState::Released, false));
        }
    }

    fn overlay(&mut self, out: &mut FrameRecord) {
        // While open the game sees nothing; a step now and then, a Capture and a note.
        if self.rng.chance(1.0 / 240.0) {
            out.entries.push(self.tool(
                "human",
                "game/time",
                json!({"action": "step", "frames": 1, "client": "human"}),
            ));
        }
        if self.rng.chance(1.0 / 900.0) {
            let mut views = BTreeMap::new();
            for view in ["plain", "depth", "normals", "wireframe", "physics"] {
                self.shots += 1;
                let path = format!(
                    "/home/user/game/mcp_harness/runs/1797676218623-15710/captures/{}-human-{view}.png",
                    self.unix_ms + self.shots
                );
                out.entries.push(self.tool(
                    "human",
                    "game/screenshot",
                    json!({"label": format!("human-{view}"), "debug_view": view, "client": "human"}),
                ));
                views.insert(view.to_owned(), path);
            }
            let entities: Vec<EntitySnapshot> =
                (0..self.rng.range(0, 3)).map(|_| self.snapshot()).collect();
            self.note_seq += 1;
            let text = (*self.rng.pick(&NOTE_TEXTS)).to_owned();
            out.entries.push(self.tool(
                "human",
                "game/note",
                json!({"text": text, "entities": entities.iter().map(|e| e.id).collect::<Vec<_>>(),
                       "capture": views["plain"], "views": views, "client": "human"}),
            ));
            out.entries.push(Entry::Note(Box::new(Note {
                seq: self.note_seq,
                frame: self.frame as u32,
                author: "human".to_owned(),
                kind: NoteKind::Note,
                text,
                entities,
                capture: Some(views["plain"].clone()),
                views,
                data: None,
                // The mirror types carry no `about`: the generated notes leave it empty.
                about: Default::default(),
                from_run: None,
                utc_ms: None,
                links: Vec::new(),
            })));
        }
        if self.rng.chance(1.0 / 3000.0) {
            let markup = format!(
                "<div class=\"panel\"><h2>Check the gate</h2><p>Walk to the gate with the ring \
                 and press E. Does it open before the ring is picked up?</p>{}</div>",
                (0..3)
                    .map(|i| format!("<button data-on-click=\"answer\" data-with='{{\"choice\":{i}}}'>Option {i}</button>"))
                    .collect::<String>()
            );
            out.entries.push(self.tool(
                "mcp",
                "game/panel",
                json!({"markup": markup, "format": "html", "client": "mcp-1"}),
            ));
        }
    }

    fn agent(&mut self, out: &mut FrameRecord) {
        if self.frame < self.next_agent_call {
            return;
        }
        self.next_agent_call = self.frame + self.rng.range(30, 180);
        let client = "mcp-1";
        match self.rng.range(0, 7) {
            0 => {
                let (code, c) = *self.rng.pick(&MOVE_KEYS);
                out.entries.push(self.tool(
                    "mcp",
                    "game/keyboard",
                    json!({"key": format!("{code:?}"), "pressed": true, "client": client}),
                ));
                out.inputs
                    .push(key(code, Some(c), ButtonState::Pressed, false));
                let at = self.frame + self.rng.range(20, 90);
                self.pending.push(Pending {
                    at,
                    input: key(code, Some(c), ButtonState::Released, false),
                });
            }
            1 => {
                let text = *self.rng.pick(&["hello", "Sir Gawain", "open sesame", "42"]);
                out.entries.push(self.tool(
                    "mcp",
                    "game/type",
                    json!({"text": text, "client": client}),
                ));
                for c in text.chars() {
                    let code = char_code(c);
                    let ch = (c != ' ').then_some(c);
                    if c.is_ascii_uppercase() {
                        out.inputs
                            .push(key(KeyCode::ShiftLeft, None, ButtonState::Pressed, false));
                    }
                    out.inputs.push(key(code, ch, ButtonState::Pressed, false));
                    out.inputs.push(key(code, ch, ButtonState::Released, false));
                    if c.is_ascii_uppercase() {
                        out.inputs.push(key(
                            KeyCode::ShiftLeft,
                            None,
                            ButtonState::Released,
                            false,
                        ));
                    }
                }
            }
            2 => {
                let (x, y) = (self.rng.range(0, 1279), self.rng.range(0, 799));
                out.entries.push(self.tool(
                    "mcp",
                    "game/mouse",
                    json!({"action": "move_to", "x": x, "y": y, "client": client}),
                ));
                out.entries.push(self.tool(
                    "mcp",
                    "game/mouse",
                    json!({"action": "click", "button": "Left", "client": client}),
                ));
                out.inputs.push(RecordedInput::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Pressed,
                });
                out.inputs.push(RecordedInput::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Released,
                });
            }
            3 => {
                self.shots += 1;
                let label = format!("step-{}", self.shots);
                out.entries.push(self.tool(
                    "mcp",
                    "game/screenshot",
                    json!({"label": label, "marks": true, "client": client}),
                ));
            }
            4 => {
                out.entries.push(self.tool(
                    "mcp",
                    "game/time",
                    json!({"action": "step", "frames": 30, "frame_ms": 16.666,
                           "inputs": [{"frame": 0, "method": "game/keyboard",
                                       "params": {"key": "KeyW", "pressed": true}},
                                      {"frame": 20, "method": "game/keyboard",
                                       "params": {"key": "KeyW", "pressed": false}}],
                           "record": [{"entity": "hero", "component": "Transform",
                                       "path": ".translation"}],
                           "until": {"entity": "hero", "component": "Health", "path": ".current",
                                     "op": "lt", "value": 50},
                           "client": client}),
                ));
            }
            5 => {
                let enemy = self.enemies[self.rng.next() as usize % self.enemies.len()].id;
                out.entries.push(self.tool(
                    "mcp",
                    "game/wound",
                    json!({"entity": enemy, "health": 1.0, "client": client}),
                ));
            }
            _ => {
                let boxes: String = (0..self.rng.range(2, 6))
                    .map(|i| {
                        format!(
                            "<rect x=\"{{{{entity:{i}.x}}}}\" y=\"{{{{entity:{i}.y}}}}\" \
                             width=\"{{{{entity:{i}.w}}}}\" height=\"{{{{entity:{i}.h}}}}\" \
                             fill=\"none\" stroke=\"#ff7f0e\" stroke-width=\"3\"/>\
                             <text x=\"{{{{entity:{i}.x}}}}\" y=\"{{{{entity:{i}.top}}}}\" \
                             fill=\"#ff7f0e\" font-size=\"18\">goblin {i}</text>"
                        )
                    })
                    .collect();
                out.entries.push(self.tool(
                    "mcp",
                    "game/annotate",
                    json!({"capture": format!("/home/user/game/mcp_harness/runs/x/captures/{}-step.png", self.unix_ms),
                           "svg": format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{boxes}\
                                           <path d=\"M 100 700 L 640 400\" stroke=\"#1f77b4\" \
                                           stroke-dasharray=\"8 6\" marker-end=\"url(#arrow)\"/></svg>"),
                           "label": "route", "model": "claude-opus-5-5", "commit": "f345bd3",
                           "client": client}),
                ));
            }
        }
    }

    fn snapshot(&mut self) -> EntitySnapshot {
        let enemy = &self.enemies[self.rng.next() as usize % self.enemies.len()];
        let mut components = Map::new();
        components.insert(
            "Transform".into(),
            json!({"translation": [f(enemy.pos[0]), f(enemy.pos[1]), f(enemy.pos[2])],
                   "rotation": [f(0.0), f(0.38268343), f(0.0), f(0.9238795)],
                   "scale": [f(1.0), f(1.0), f(1.0)]}),
        );
        components.insert(
            "GlobalTransform".into(),
            json!([
                f(0.70710677),
                f(0.0),
                f(-0.70710677),
                f(0.0),
                f(1.0),
                f(0.0),
                f(0.70710677),
                f(0.0),
                f(0.70710677),
                f(enemy.pos[0]),
                f(enemy.pos[1]),
                f(enemy.pos[2])
            ]),
        );
        components.insert(
            "Health".into(),
            json!({"current": f(enemy.hp), "max": f(30.0)}),
        );
        components.insert(
            "Enemy".into(),
            json!({"state": enemy.state, "target": 4294966660u64, "speed": f(3.5)}),
        );
        components.insert("Name".into(), json!(enemy.name));
        components.insert("Visibility".into(), json!("Inherited"));
        EntitySnapshot {
            id: enemy.id,
            name: Some(enemy.name.clone()),
            path: vec!["level".to_owned(), "enemies".to_owned(), enemy.name.clone()],
            description: Some(format!(
                "{}, {}, hp {}",
                enemy.name,
                enemy.state.to_lowercase(),
                enemy.hp
            )),
            translation: Some(Vec3::from_array(enemy.pos)),
            components,
        }
    }

    fn simulate(&mut self) {
        let paused = self.segment == Segment::Overlay;
        if paused {
            return;
        }
        let speed = 4.0 / FPS as f32;
        for (code, ..) in &self.held {
            match code {
                KeyCode::KeyW => self.player[2] -= speed,
                KeyCode::KeyS => self.player[2] += speed,
                KeyCode::KeyA => self.player[0] -= speed,
                KeyCode::KeyD => self.player[0] += speed,
                _ => {}
            }
        }
        self.stamina =
            (self.stamina + if self.held.is_empty() { 0.3 } else { -0.1 }).clamp(0.0, 100.0);
        for enemy in &mut self.enemies {
            let dx = self.player[0] - enemy.pos[0];
            let dz = self.player[2] - enemy.pos[2];
            let near = dx * dx + dz * dz < 100.0;
            enemy.state = if near { "Chasing" } else { "Patrolling" };
            let step = if near { 0.04 } else { 0.01 };
            enemy.pos[0] += dx.signum() * step;
            enemy.pos[2] += dz.signum() * step;
        }
        if self.rng.chance(1.0 / 300.0) {
            self.health = (self.health - self.rng.range(1, 15) as f32).max(1.0);
        }
        if self.rng.chance(1.0 / 900.0) {
            self.score += 50;
        }
        if self.rng.chance(1.0 / 20_000.0) {
            self.quest_stage += 1;
        }
    }

    fn digest(&self) -> Value {
        json!({
            "player": {"x": f(self.player[0]), "y": f(self.player[1]), "z": f(self.player[2]),
                       "yaw": f(self.yaw), "health": f(self.health), "stamina": f(self.stamina)},
            "score": self.score,
            "quest_stage": self.quest_stage,
            "enemies_alive": self.enemies.iter().filter(|e| e.hp > 0.0).count(),
            "enemies": self.enemies.iter().take(4).map(|e| json!({"id": e.id,
                "x": f(e.pos[0]), "z": f(e.pos[2]), "state": e.state})).collect::<Vec<_>>(),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// The binary mirror types (see the module docs).
// ---------------------------------------------------------------------------------------------

mod binary {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    pub struct Frame {
        pub frame: u64,
        pub dt_ns: u64,
        pub paused: bool,
        pub speed: Option<f64>,
        pub inputs: Vec<Input>,
        pub entries: Vec<BEntry>,
        pub digest: Option<String>,
        pub unix_ms: Option<u64>,
    }

    #[derive(Serialize, Deserialize)]
    pub enum Input {
        Key {
            code: KeyCode,
            logical: Key,
            state: ButtonState,
            text: Option<String>,
            repeat: bool,
        },
        MouseButton {
            button: MouseButton,
            state: ButtonState,
        },
        MouseMotion {
            delta: Vec2,
        },
        MouseWheel {
            unit: MouseScrollUnit,
            x: f32,
            y: f32,
            phase: TouchPhase,
        },
        KeyboardFocusLost,
        /// The kinds the generated playtest doesn't produce (cursor, touch, gestures, IME,
        /// files, gamepads), as the recorder's JSON.
        Other(String),
    }

    #[derive(Serialize, Deserialize)]
    pub enum BEntry {
        /// The kinds the generated playtest doesn't produce (MCP calls), as the recorder's JSON.
        Other(String),
        Message {
            name: String,
            value: String,
        },
        Tool {
            by: Option<String>,
            method: String,
            params: Option<String>,
            ok: bool,
        },
        Note(BNote),
        Overlay {
            open: bool,
        },
    }

    #[derive(Serialize, Deserialize)]
    pub struct BNote {
        pub seq: u64,
        pub frame: u32,
        pub author: String,
        pub kind: NoteKind,
        pub text: String,
        pub entities: Vec<BEntity>,
        pub capture: Option<String>,
        pub views: BTreeMap<String, String>,
        pub data: Option<String>,
    }

    #[derive(Serialize, Deserialize)]
    pub struct BEntity {
        pub id: u64,
        pub name: Option<String>,
        pub path: Vec<String>,
        pub description: Option<String>,
        pub translation: Option<Vec3>,
        pub components: String,
    }

    fn text(value: &Value) -> String {
        serde_json::to_string(value).unwrap()
    }
    fn value(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    impl From<&FrameRecord> for Frame {
        fn from(frame: &FrameRecord) -> Self {
            Frame {
                frame: frame.frame,
                dt_ns: frame.dt_ns,
                paused: frame.paused,
                speed: frame.speed,
                inputs: frame
                    .inputs
                    .iter()
                    .map(|input| match input.clone() {
                        RecordedInput::Key {
                            code,
                            logical,
                            state,
                            text,
                            repeat,
                        } => Input::Key {
                            code,
                            logical,
                            state,
                            text,
                            repeat,
                        },
                        RecordedInput::MouseButton { button, state } => {
                            Input::MouseButton { button, state }
                        }
                        RecordedInput::MouseMotion { delta } => Input::MouseMotion { delta },
                        RecordedInput::MouseWheel { unit, x, y, phase } => {
                            Input::MouseWheel { unit, x, y, phase }
                        }
                        RecordedInput::KeyboardFocusLost => Input::KeyboardFocusLost,
                        other => Input::Other(serde_json::to_string(&other).unwrap()),
                    })
                    .collect(),
                entries: frame
                    .entries
                    .iter()
                    .map(|entry| match entry {
                        Entry::Message { name, value } => BEntry::Message {
                            name: name.clone(),
                            value: text(value),
                        },
                        Entry::Tool {
                            by,
                            method,
                            params,
                            ok,
                        } => BEntry::Tool {
                            by: by.clone(),
                            method: method.clone(),
                            params: params.as_ref().map(text),
                            ok: *ok,
                        },
                        Entry::Note(note) => BEntry::Note(BNote {
                            seq: note.seq,
                            frame: note.frame,
                            author: note.author.clone(),
                            kind: note.kind,
                            text: note.text.clone(),
                            entities: note
                                .entities
                                .iter()
                                .map(|e| BEntity {
                                    id: e.id,
                                    name: e.name.clone(),
                                    path: e.path.clone(),
                                    description: e.description.clone(),
                                    translation: e.translation,
                                    components: text(&Value::Object(e.components.clone())),
                                })
                                .collect(),
                            capture: note.capture.clone(),
                            views: note.views.clone(),
                            data: note.data.as_ref().map(text),
                        }),
                        Entry::Overlay { open } => BEntry::Overlay { open: *open },
                        other => BEntry::Other(serde_json::to_string(other).unwrap()),
                    })
                    .collect(),
                digest: frame.digest.as_ref().map(text),
                unix_ms: frame.unix_ms,
            }
        }
    }

    impl From<Frame> for FrameRecord {
        fn from(frame: Frame) -> Self {
            FrameRecord {
                frame: frame.frame,
                dt_ns: frame.dt_ns,
                paused: frame.paused,
                speed: frame.speed,
                inputs: frame
                    .inputs
                    .into_iter()
                    .map(|input| match input {
                        Input::Key {
                            code,
                            logical,
                            state,
                            text,
                            repeat,
                        } => RecordedInput::Key {
                            code,
                            logical,
                            state,
                            text,
                            repeat,
                        },
                        Input::MouseButton { button, state } => {
                            RecordedInput::MouseButton { button, state }
                        }
                        Input::MouseMotion { delta } => RecordedInput::MouseMotion { delta },
                        Input::MouseWheel { unit, x, y, phase } => {
                            RecordedInput::MouseWheel { unit, x, y, phase }
                        }
                        Input::KeyboardFocusLost => RecordedInput::KeyboardFocusLost,
                        Input::Other(json) => serde_json::from_str(&json).unwrap(),
                    })
                    .collect(),
                entries: frame
                    .entries
                    .into_iter()
                    .map(|entry| match entry {
                        BEntry::Other(json) => serde_json::from_str(&json).unwrap(),
                        BEntry::Message { name, value: v } => Entry::Message {
                            name,
                            value: value(&v),
                        },
                        BEntry::Tool {
                            by,
                            method,
                            params,
                            ok,
                        } => Entry::Tool {
                            by,
                            method,
                            params: params.as_deref().map(value),
                            ok,
                        },
                        BEntry::Note(note) => Entry::Note(Box::new(Note {
                            seq: note.seq,
                            frame: note.frame,
                            author: note.author,
                            kind: note.kind,
                            text: note.text,
                            entities: note
                                .entities
                                .into_iter()
                                .map(|e| EntitySnapshot {
                                    id: e.id,
                                    name: e.name,
                                    path: e.path,
                                    description: e.description,
                                    translation: e.translation,
                                    components: match value(&e.components) {
                                        Value::Object(map) => map,
                                        _ => Map::new(),
                                    },
                                })
                                .collect(),
                            capture: note.capture,
                            views: note.views,
                            data: note.data.as_deref().map(value),
                            about: Default::default(),
                            from_run: None,
                            utc_ms: None,
                            links: Vec::new(),
                        })),
                        BEntry::Overlay { open } => Entry::Overlay { open },
                    })
                    .collect(),
                digest: frame.digest.as_deref().map(value),
                unix_ms: frame.unix_ms,
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Formats, compressions, and the measurement.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Codec {
    /// The recorder's format: a JSON line per frame.
    Jsonl,
    /// MessagePack with field names (the recorder's types unchanged), length-prefixed.
    Msgpack,
    /// postcard over the mirror types, length-prefixed.
    Postcard,
    /// bitcode (serde) over the mirror types, length-prefixed.
    Bitcode,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Compression {
    None,
    Gzip(u32),
    Lz4,
    Zstd(i32),
}

/// When the writer flushes (what a crash can lose at most).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flush {
    /// Every frame, as the recorder's writer does in a running game.
    Frame,
    /// Every 60 frames (a second).
    Second,
}

#[derive(Clone, Copy, Debug)]
struct Variant {
    codec: Codec,
    compression: Compression,
    flush: Flush,
}

impl Variant {
    fn name(&self) -> String {
        let codec = match self.codec {
            Codec::Jsonl => "jsonl",
            Codec::Msgpack => "msgpack",
            Codec::Postcard => "postcard",
            Codec::Bitcode => "bitcode",
        };
        let compression = match self.compression {
            Compression::None => String::new(),
            Compression::Gzip(level) => format!("+gzip-{level}"),
            Compression::Lz4 => "+lz4".to_owned(),
            Compression::Zstd(level) => format!("+zstd-{level}"),
        };
        let flush = match self.flush {
            Flush::Frame => "",
            Flush::Second => " (flush/s)",
        };
        format!("{codec}{compression}{flush}")
    }

    fn file_name(&self) -> String {
        self.name()
            .replace(" (flush/s)", "-flush-s")
            .replace('+', "-")
    }
}

fn variants() -> Vec<Variant> {
    use Codec::*;
    use Compression::*;
    let v = |codec, compression, flush| Variant {
        codec,
        compression,
        flush,
    };
    vec![
        v(Jsonl, None, Flush::Frame),
        v(Jsonl, Gzip(6), Flush::Frame),
        v(Jsonl, Gzip(6), Flush::Second),
        v(Jsonl, Lz4, Flush::Frame),
        v(Jsonl, Lz4, Flush::Second),
        v(Jsonl, Zstd(1), Flush::Frame),
        v(Jsonl, Zstd(3), Flush::Frame),
        v(Jsonl, Zstd(3), Flush::Second),
        v(Jsonl, Zstd(9), Flush::Frame),
        v(Jsonl, Zstd(9), Flush::Second),
        v(Jsonl, Zstd(19), Flush::Second),
        v(Msgpack, None, Flush::Frame),
        v(Msgpack, Zstd(3), Flush::Frame),
        v(Postcard, None, Flush::Frame),
        v(Postcard, Zstd(3), Flush::Frame),
        v(Postcard, Zstd(3), Flush::Second),
        v(Postcard, Zstd(9), Flush::Second),
        v(Bitcode, None, Flush::Frame),
        v(Bitcode, Zstd(3), Flush::Frame),
    ]
}

enum Sink {
    Plain(BufWriter<File>),
    Gzip(flate2::write::GzEncoder<BufWriter<File>>),
    Lz4(lz4_flex::frame::FrameEncoder<BufWriter<File>>),
    Zstd(zstd::stream::write::Encoder<'static, BufWriter<File>>),
}

impl Sink {
    fn new(path: &Path, compression: Compression) -> Self {
        let file = BufWriter::new(File::create(path).unwrap());
        match compression {
            Compression::None => Sink::Plain(file),
            Compression::Gzip(level) => Sink::Gzip(flate2::write::GzEncoder::new(
                file,
                flate2::Compression::new(level),
            )),
            Compression::Lz4 => Sink::Lz4(lz4_flex::frame::FrameEncoder::new(file)),
            Compression::Zstd(level) => {
                Sink::Zstd(zstd::stream::write::Encoder::new(file, level).unwrap())
            }
        }
    }
    fn writer(&mut self) -> &mut dyn Write {
        match self {
            Sink::Plain(w) => w,
            Sink::Gzip(w) => w,
            Sink::Lz4(w) => w,
            Sink::Zstd(w) => w,
        }
    }
    fn finish(self) {
        match self {
            Sink::Plain(mut w) => w.flush().unwrap(),
            Sink::Gzip(w) => w.finish().unwrap().flush().unwrap(),
            Sink::Lz4(w) => w.finish().unwrap().flush().unwrap(),
            Sink::Zstd(w) => w.finish().unwrap().flush().unwrap(),
        }
    }
}

fn source(path: &Path, compression: Compression) -> Box<dyn BufRead> {
    let file = BufReader::new(File::open(path).unwrap());
    match compression {
        Compression::None => Box::new(file),
        Compression::Gzip(_) => Box::new(BufReader::new(flate2::bufread::GzDecoder::new(file))),
        Compression::Lz4 => Box::new(BufReader::new(lz4_flex::frame::FrameDecoder::new(file))),
        Compression::Zstd(_) => Box::new(BufReader::new(
            zstd::stream::read::Decoder::with_buffer(file).unwrap(),
        )),
    }
}

fn write_varint(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// `None` at a clean end of the stream.
fn read_varint(input: &mut dyn BufRead) -> Option<usize> {
    let mut n = 0usize;
    let mut shift = 0;
    loop {
        let mut byte = [0u8];
        if input.read(&mut byte).ok()? == 0 {
            return None;
        }
        n |= ((byte[0] & 0x7f) as usize) << shift;
        if byte[0] & 0x80 == 0 {
            return Some(n);
        }
        shift += 7;
    }
}

/// The bytes one frame adds to the stream (before compression), as the main thread would
/// produce them: what a game pays inside its frame.
fn encode(codec: Codec, frame: &FrameRecord, mirror: Option<&binary::Frame>) -> Vec<u8> {
    match codec {
        Codec::Jsonl => {
            // As `recorder::send_line` and the writer's `writeln!`.
            let mut line = serde_json::to_string(frame).unwrap().into_bytes();
            line.push(b'\n');
            line
        }
        Codec::Msgpack => framed(rmp_serde::to_vec_named(frame).unwrap()),
        Codec::Postcard => framed(postcard::to_stdvec(mirror.unwrap()).unwrap()),
        Codec::Bitcode => framed(bitcode::serialize(mirror.unwrap()).unwrap()),
    }
}

fn framed(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 3);
    write_varint(&mut out, body.len());
    out.extend_from_slice(&body);
    out
}

fn decode_next(codec: Codec, input: &mut dyn BufRead, line: &mut String) -> Option<FrameRecord> {
    if codec == Codec::Jsonl {
        line.clear();
        if input.read_line(line).unwrap() == 0 {
            return None;
        }
        return Some(serde_json::from_str(line).unwrap());
    }
    let len = read_varint(input)?;
    let mut body = vec![0; len];
    input.read_exact(&mut body).unwrap();
    Some(match codec {
        Codec::Msgpack => rmp_serde::from_slice(&body).unwrap(),
        Codec::Postcard => postcard::from_bytes::<binary::Frame>(&body).unwrap().into(),
        Codec::Bitcode => bitcode::deserialize::<binary::Frame>(&body).unwrap().into(),
        Codec::Jsonl => unreachable!(),
    })
}

struct Measured {
    name: String,
    bytes: u64,
    encode: Duration,
    encode_max: Duration,
    write: Duration,
    decode: Duration,
    verified: bool,
}

const SEED: u64 = 0x5eed_2026_1219;

fn measure(variant: Variant, frames: u64, dir: &Path, verify: bool, keep: bool) -> Measured {
    let path = dir.join(format!("{}-{}", frames, variant.file_name()));
    let mut playtest = Playtest::new(SEED);
    let mut sink = Sink::new(&path, variant.compression);
    let (mut encode_total, mut encode_max, mut write) =
        (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    for _ in 0..frames {
        let frame = playtest.next_frame();
        // The mirror conversion is outside the timing: a binary format would be the
        // recorder's own types, not a conversion.
        let mirror = matches!(variant.codec, Codec::Postcard | Codec::Bitcode)
            .then(|| binary::Frame::from(&frame));
        let start = Instant::now();
        let bytes = encode(variant.codec, &frame, mirror.as_ref());
        let encoded = start.elapsed();
        encode_total += encoded;
        encode_max = encode_max.max(encoded);
        let start = Instant::now();
        let writer = sink.writer();
        writer.write_all(&bytes).unwrap();
        if variant.flush == Flush::Frame || frame.frame % 60 == 59 {
            writer.flush().unwrap();
        }
        write += start.elapsed();
    }
    let start = Instant::now();
    sink.finish();
    write += start.elapsed();
    let bytes = std::fs::metadata(&path).unwrap().len();

    // Decode: the time replay would spend loading it.
    let start = Instant::now();
    let mut input = source(&path, variant.compression);
    let mut line = String::new();
    let mut count = 0u64;
    while let Some(frame) = decode_next(variant.codec, &mut *input, &mut line) {
        std::hint::black_box(&frame);
        count += 1;
    }
    let decode = start.elapsed();
    assert_eq!(count, frames, "{}: frames decoded", variant.name());

    if verify {
        let mut playtest = Playtest::new(SEED);
        let mut input = source(&path, variant.compression);
        while let Some(frame) = decode_next(variant.codec, &mut *input, &mut line) {
            let expected = playtest.next_frame();
            assert_eq!(
                serde_json::to_value(&frame).unwrap(),
                serde_json::to_value(&expected).unwrap(),
                "{}: frame {} decodes to what was written",
                variant.name(),
                expected.frame
            );
        }
    }
    if !keep {
        let _ = std::fs::remove_file(&path);
    }
    Measured {
        name: variant.name(),
        bytes,
        encode: encode_total,
        encode_max,
        write,
        decode,
        verified: verify,
    }
}

/// A variant name against one filter entry: a part of the name, or `=name` for exactly it.
fn matches_filter(name: &str, filter: &str) -> bool {
    match filter.strip_prefix('=') {
        Some(exact) => name == exact,
        None => name.contains(filter),
    }
}

/// `10m`, `1h`, `10h`, `90s`.
fn parse_duration(text: &str) -> u64 {
    let (number, unit) = text.split_at(text.len() - 1);
    let number: u64 = number.parse().expect("a duration like 10m, 1h, 10h");
    number
        * match unit {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            _ => panic!("a duration like 10m, 1h, 10h, not {text}"),
        }
}

/// What the generated playtest holds over `frames`.
fn contents(frames: u64) -> String {
    let mut playtest = Playtest::new(SEED);
    let (mut inputs, mut entries, mut notes, mut tools, mut busy) = (0, 0, 0, 0, 0);
    for _ in 0..frames {
        let frame = playtest.next_frame();
        inputs += frame.inputs.len();
        entries += frame.entries.len();
        busy += usize::from(!frame.inputs.is_empty() || !frame.entries.is_empty());
        for entry in &frame.entries {
            match entry {
                Entry::Note(_) => notes += 1,
                Entry::Tool { .. } => tools += 1,
                _ => {}
            }
        }
    }
    format!(
        "The playtest: {inputs} inputs, {entries} entries ({tools} tool calls, {notes} notes); \
         {busy} of {frames} frames carry input or entries."
    )
}

#[test]
#[ignore = "a benchmark: scripts/recording-bench.sh"]
fn recording_formats() {
    let durations = std::env::var("RECORDING_BENCH_DURATIONS").unwrap_or("10m,1h,10h".into());
    let filter = std::env::var("RECORDING_BENCH_FORMATS").ok();
    let keep = std::env::var("RECORDING_BENCH_KEEP").is_ok_and(|v| v == "1");
    let dir = PathBuf::from(
        std::env::var("RECORDING_BENCH_OUT").unwrap_or("target/recording-bench".into()),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let mut report = String::new();

    let shortest = durations.split(',').map(parse_duration).min().unwrap();
    for duration in durations.split(',') {
        let seconds = parse_duration(duration);
        let frames = seconds * FPS;
        let verify = seconds == shortest;
        report += &format!(
            "## {duration} ({frames} frames)\n\n{}\n\n",
            contents(frames)
        );
        report += "| format | size | vs jsonl | MB/hour | encode µs/frame (max) | write µs/frame | decode s | checked |\n|---|---:|---:|---:|---:|---:|---:|---|\n";
        let mut baseline = None;
        for variant in variants() {
            if filter
                .as_deref()
                .is_some_and(|f| !f.split(',').any(|f| matches_filter(&variant.name(), f)))
            {
                continue;
            }
            let m = measure(variant, frames, &dir, verify, keep);
            let base = *baseline.get_or_insert(m.bytes);
            let row = format!(
                "| {} | {:.2} MB | {:.1}× | {:.1} | {:.2} ({:.0}) | {:.2} | {:.2} | {} |\n",
                m.name,
                m.bytes as f64 / 1e6,
                base as f64 / m.bytes as f64,
                m.bytes as f64 / 1e6 / (seconds as f64 / 3600.0),
                m.encode.as_secs_f64() * 1e6 / frames as f64,
                m.encode_max.as_secs_f64() * 1e6,
                m.write.as_secs_f64() * 1e6 / frames as f64,
                m.decode.as_secs_f64(),
                if m.verified { "round-trip" } else { "count" },
            );
            eprint!("{duration}: {row}");
            report += &row;
        }
        report += "\n";
    }
    std::fs::write(dir.join("results.md"), &report).unwrap();
    println!(
        "\n{report}\nwritten to {}",
        dir.join("results.md").display()
    );
}
