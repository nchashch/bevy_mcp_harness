//! The model behind the playtest agent: one request in, one turn out, with the usage the
//! provider reported (ADR 0025 decision 6). The scripted model plays the definition's
//! `[[model.script]]`; the rig-backed providers implement the same trait.

use std::future::Future;
use std::pin::Pin;

use serde::Serialize;
use serde_json::Value;

use super::definition::{ModelSpec, ScriptTurn};

/// A tool as the model sees it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// A tool call the model made.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// The conversation, in order.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub(crate) enum Message {
    User {
        text: String,
    },
    Assistant {
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        calls: Vec<ToolCall>,
    },
    Tool {
        id: String,
        name: String,
        text: String,
        is_error: bool,
    },
}

/// One request: the whole conversation so far.
pub(crate) struct Request<'a> {
    #[allow(dead_code)]
    pub system: &'a str,
    #[allow(dead_code)]
    pub messages: &'a [Message],
    #[allow(dead_code)]
    pub tools: &'a [ToolSpec],
}

/// What a turn cost, as the provider reported it: `None` where it reported nothing.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct TurnUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// The model's answer to one request.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct Turn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub calls: Vec<ToolCall>,
    pub usage: TurnUsage,
}

pub(crate) type TurnFuture<'a> = Pin<Box<dyn Future<Output = Result<Turn, String>> + Send + 'a>>;

/// A model the agent can ask.
pub(crate) trait Model: Send {
    /// One turn.
    fn complete<'a>(&'a mut self, request: Request<'a>) -> TurnFuture<'a>;
}

/// The model a definition names.
pub(crate) fn from_spec(spec: &ModelSpec) -> Result<Box<dyn Model>, String> {
    match spec.provider.as_str() {
        "scripted" => Ok(Box::new(ScriptedModel::new(spec.script.clone()))),
        other => Err(format!("model.provider \"{other}\" isn't built yet")),
    }
}

/// Plays the script's turns in order, whatever the tools answered; past its end, it ends
/// its turn without calling anything (the runner reports that as the stop reason).
pub(crate) struct ScriptedModel {
    script: std::vec::IntoIter<ScriptTurn>,
    turn: u32,
}

impl ScriptedModel {
    pub(crate) fn new(script: Vec<ScriptTurn>) -> Self {
        Self {
            script: script.into_iter(),
            turn: 0,
        }
    }
}

impl Model for ScriptedModel {
    fn complete<'a>(&'a mut self, _request: Request<'a>) -> TurnFuture<'a> {
        self.turn += 1;
        let turn = self.turn;
        let next = self.script.next();
        Box::pin(async move {
            let Some(script) = next else {
                return Ok(Turn::default());
            };
            Ok(Turn {
                text: script.text,
                calls: script
                    .calls
                    .into_iter()
                    .enumerate()
                    .map(|(index, call)| ToolCall {
                        id: format!("call-{turn}-{index}"),
                        name: call.tool,
                        arguments: call.arguments,
                    })
                    .collect(),
                usage: TurnUsage {
                    input_tokens: script.input_tokens,
                    output_tokens: script.output_tokens,
                    ..Default::default()
                },
            })
        })
    }
}
