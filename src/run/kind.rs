//! Who drove a run, and how it was shown: `run.json`'s `display`, `participants` and `kind`.
//!
//! An agent is an MCP session that made a call (the overlay's Tools menu is a person's, by
//! its client name); a person is input from the window or a real gamepad — the agent's
//! mocks never come through the window (`WindowEvent`) or a pad other than its virtual one,
//! and a replay's are left out — or the overlay's own controls.

use std::collections::BTreeMap;

use bevy::input::gamepad::RawGamepadEvent;
use bevy::prelude::*;
use bevy::window::WindowEvent;
use serde::Serialize;
use serde_json::{Value, json};

use super::RunRecord;

/// How the game was shown: `windowed`, `offscreen` (rendered without a window) or
/// `headless` (`--no-render`: nothing rendered).
pub(crate) fn display(config: &crate::McpHarnessConfig) -> &'static str {
    if config.no_render {
        "headless"
    } else if matches!(config.offscreen, crate::OffscreenMode::Windowed) {
        "windowed"
    } else {
        "offscreen"
    }
}

/// One MCP session, as its calls named it.
#[derive(Serialize, Default, Clone, Debug)]
pub(crate) struct Session {
    pub client: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub calls: u64,
    pub failed: u64,
}

/// What the run saw of who drove it.
#[derive(Default, Debug)]
pub(crate) struct Participation {
    pub sessions: BTreeMap<String, Session>,
    /// Inputs from the window or a real gamepad.
    pub person_inputs: u64,
    pub replayed: bool,
}

impl Participation {
    /// `participants` and `kind`, for the final `run.json`. `overlay_calls`: the overlay's
    /// own controls' method calls (`human`).
    pub(crate) fn describe(&self, display: &str, overlay_calls: u64) -> (Value, String) {
        let (people, agents): (Vec<_>, Vec<_>) = self
            .sessions
            .iter()
            .partition(|(_, session)| session.client == crate::mcp::OVERLAY_CLIENT);
        let menu_calls: u64 = people.iter().map(|(_, session)| session.calls).sum();
        let person = self.person_inputs > 0 || overlay_calls > 0 || menu_calls > 0;
        let agents: Vec<Value> = agents
            .iter()
            .map(|(id, session)| {
                let mut value = serde_json::to_value(session).unwrap_or_default();
                value["session"] = json!(id);
                value
            })
            .collect();
        let kind = if self.replayed {
            "replay".to_owned()
        } else {
            match (!agents.is_empty(), person) {
                (true, true) => format!("agent + person, {display}"),
                (true, false) => format!("agent, {display}"),
                (false, true) => format!("person, {display}"),
                (false, false) => format!("idle, {display}"),
            }
        };
        let participants = json!({
            "agents": agents,
            "person": {
                "inputs": self.person_inputs,
                "overlay_calls": overlay_calls,
                "tools_menu_calls": menu_calls,
            },
        });
        (participants, kind)
    }
}

/// Counts each MCP call under its session.
pub(super) fn count_mcp_calls(
    mut calls: MessageReader<crate::dispatch::McpCallMade>,
    mut record: ResMut<RunRecord>,
) {
    for call in calls.read() {
        let session = record
            .participation
            .sessions
            .entry(call.session.clone())
            .or_default();
        session.client.clone_from(&call.client);
        session.version.clone_from(&call.version);
        if call.model.is_some() {
            session.model.clone_from(&call.model);
            session.harness.clone_from(&call.harness);
            session.label.clone_from(&call.label);
        }
        session.calls += 1;
        if !call.ok {
            session.failed += 1;
        }
    }
}

/// Counts a person's input: the window's (keys, buttons, wheel, touch, typed text, dropped
/// files; not the cursor merely passing over) and a real gamepad's. Read by hand so a game
/// without windows or gamepads still runs it.
#[allow(clippy::too_many_arguments)]
pub(super) fn notice_person(
    windows: Option<Res<Messages<WindowEvent>>>,
    mut window_cursor: Local<bevy::ecs::message::MessageCursor<WindowEvent>>,
    pads: Option<Res<Messages<RawGamepadEvent>>>,
    mut pad_cursor: Local<bevy::ecs::message::MessageCursor<RawGamepadEvent>>,
    virtual_pads: Query<(), With<crate::brp::input::AgentVirtualGamepad>>,
    #[cfg(feature = "record")] phase: Option<Res<crate::record::Phase>>,
    mut record: ResMut<RunRecord>,
) {
    #[cfg(feature = "record")]
    let replaying = phase.is_some_and(|phase| *phase == crate::record::Phase::Replaying);
    #[cfg(not(feature = "record"))]
    let replaying = false;
    let mut inputs = 0;
    if let Some(windows) = windows {
        inputs += window_cursor
            .read(&windows)
            .filter(|event| {
                matches!(
                    event,
                    WindowEvent::KeyboardInput(_)
                        | WindowEvent::MouseButtonInput(_)
                        | WindowEvent::MouseWheel(_)
                        | WindowEvent::TouchInput(_)
                        | WindowEvent::Ime(bevy::window::Ime::Commit { .. })
                        | WindowEvent::FileDragAndDrop(
                            bevy::window::FileDragAndDrop::DroppedFile { .. }
                        )
                )
            })
            .count() as u64;
    }
    if let Some(pads) = pads {
        inputs += pad_cursor
            .read(&pads)
            .filter(|event| {
                let (gamepad, moved) = match event {
                    RawGamepadEvent::Button(button) => (button.gamepad, true),
                    RawGamepadEvent::Axis(axis) => (axis.gamepad, axis.value.abs() > 0.5),
                    RawGamepadEvent::Connection(connection) => (connection.gamepad, false),
                };
                moved && !virtual_pads.contains(gamepad)
            })
            .count() as u64;
    }
    if replaying {
        record.participation.replayed = true;
    } else if inputs > 0 {
        record.participation.person_inputs += inputs;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(client: &str, model: Option<&str>) -> Session {
        Session {
            client: client.into(),
            model: model.map(str::to_owned),
            harness: model.map(|_| "Claude Code".to_owned()),
            calls: 3,
            ..Default::default()
        }
    }

    #[test]
    fn a_runs_kind_says_who_drove_it_and_how_it_was_shown() {
        let mut run = Participation::default();
        assert_eq!(run.describe("windowed", 0).1, "idle, windowed");
        run.person_inputs = 1;
        assert_eq!(run.describe("windowed", 0).1, "person, windowed");
        run.person_inputs = 0;
        run.sessions.insert(
            "mcp-1".into(),
            session("claude-code", Some("claude-opus-5-5")),
        );
        let (participants, kind) = run.describe("headless", 0);
        assert_eq!(kind, "agent, headless");
        assert_eq!(participants["agents"][0]["session"], json!("mcp-1"));
        assert_eq!(participants["agents"][0]["model"], json!("claude-opus-5-5"));
        assert_eq!(run.describe("windowed", 2).1, "agent + person, windowed");
        // The Tools menu is a person's, not an agent's.
        let mut menu = Participation::default();
        menu.sessions.insert(
            "mcp-2".into(),
            session(crate::mcp::OVERLAY_CLIENT, Some("person")),
        );
        let (participants, kind) = menu.describe("windowed", 0);
        assert_eq!(kind, "person, windowed");
        assert_eq!(participants["agents"], json!([]));
        assert_eq!(participants["person"]["tools_menu_calls"], json!(3));
        run.replayed = true;
        assert_eq!(run.describe("windowed", 0).1, "replay");
    }
}
