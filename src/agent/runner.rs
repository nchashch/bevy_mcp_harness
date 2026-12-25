//! The playtest loop (ADR 0025): connect over the in-memory pipe, identify, give the model
//! the tools, run turns within the budget, take the report, write the agent's files and the
//! run's usage, end the game.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::definition::Loaded;
use super::model::{Message, Model, Request, ToolCall, ToolSpec, Turn, TurnUsage};

/// The name the agent's MCP client gives in `initialize`, and its `identify` harness.
pub(crate) const AGENT_CLIENT: &str = "bevy_mcp_harness-agent";

/// The tool the runner adds and answers itself: the game never sees it.
pub(crate) const SUBMIT_REPORT: &str = "submit_report";

/// The longest wait for one tool call (the tools' own limits are shorter).
const CALL_TIMEOUT: Duration = Duration::from_secs(180);

const SYSTEM: &str = "You are playtesting a video game through its tools. Reach the goal the \
way a player would: observe with ui_tree, game_state and screenshot, act with click_node, \
keyboard_input, mouse_input and type_text, and check outcomes with wait_until. A tool error \
says what to fix; read it and try again. When the goal is done, or clearly can't be done, \
call submit_report exactly once: verdict pass (it works), fail (it is broken: say what you \
expected and what happened, with evidence such as state values or capture paths) or blocked \
(you couldn't get far enough to tell). Don't stop without calling submit_report.";

/// Where the agent's files go and what it shares with the run's record.
pub(crate) struct Outputs {
    /// The run folder; the agent writes `agent/` inside it.
    pub run_dir: PathBuf,
    pub usage: crate::run::AgentUsage,
    pub sections: crate::run::RunSections,
}

/// How a playtest ended.
#[derive(Debug, Clone)]
pub(crate) struct Outcome {
    pub verdict: String,
    pub stop_reason: String,
}

impl Outcome {
    /// The game's exit code for this verdict: 0 pass, 1 fail, 2 blocked.
    pub(crate) fn exit_code(&self) -> u8 {
        match self.verdict.as_str() {
            "pass" => 0,
            "fail" => 1,
            _ => 2,
        }
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

/// Plays the playtest against a session of `tools`. Never panics on the model's or the
/// game's behaviour: every way it ends is an [`Outcome`] with a report.
pub(crate) async fn run(
    tools: crate::mcp::ToolsFactory,
    loaded: Loaded,
    outputs: Outputs,
) -> Outcome {
    let started = Instant::now();
    let started_ms = crate::run::unix_ms();
    let agent_dir = outputs.run_dir.join("agent");
    if let Err(error) = std::fs::create_dir_all(&agent_dir) {
        bevy::log::warn!("{}: {error}", agent_dir.display());
    }
    let mut state = State {
        transcript: Transcript::open(&agent_dir.join("transcript.jsonl")),
        turns: Vec::new(),
        tool_calls: 0,
        tool_errors: 0,
        report: None,
    };
    let (outcome, session, client) = match connect(&tools, &loaded).await {
        Ok((client, session, specs)) => {
            let outcome = play(&client, &loaded, specs, &mut state, started).await;
            (outcome, Some(session), Some(client))
        }
        Err(error) => (
            Outcome {
                verdict: "blocked".into(),
                stop_reason: format!("the agent couldn't start: {error}"),
            },
            None,
            None,
        ),
    };

    let report = state.report.clone().unwrap_or_else(|| {
        json!({
            "verdict": outcome.verdict,
            "summary": format!("No report: {}.", outcome.stop_reason),
        })
    });
    let totals = totals(&state.turns);
    let mut usage = json!({
        "source": "runner",
        "provider": loaded.definition.model.provider,
        "model": loaded.definition.model.model,
        "turns": state.turns.len(),
    });
    merge_numbers(&mut usage, &totals);
    let ended_ms = crate::run::unix_ms();
    let agent = json!({
        "playtest": loaded.definition.playtest.name,
        "definition": loaded.path.display().to_string(),
        "definition_fnv1a64": loaded.hash,
        "model": {
            "provider": loaded.definition.model.provider,
            "model": loaded.definition.model.model,
            "base_url": loaded.definition.model.base_url,
            "temperature": loaded.definition.model.temperature,
            "seed": loaded.definition.model.seed,
            "max_tokens": loaded.definition.model.max_tokens,
        },
        "budget": loaded.definition.budget,
        "session": session,
        "started_utc": crate::run::iso_utc(started_ms),
        "ended_utc": crate::run::iso_utc(ended_ms),
        "wall_ms": started.elapsed().as_millis() as u64,
        "turns": state.turns.len(),
        "usage": usage,
        "usage_per_turn": state.turns,
        "tool_calls": state.tool_calls,
        "tool_errors": state.tool_errors,
        "verdict": outcome.verdict,
        "stop_reason": outcome.stop_reason,
    });
    write_json(&agent_dir.join("report.json"), &report);
    write_json(&agent_dir.join("agent.json"), &agent);
    if let Some(session) = &session {
        outputs.usage.report(session, usage.clone());
    }
    outputs.sections.set(
        "playtest",
        json!({
            "name": loaded.definition.playtest.name,
            "definition": loaded.path.display().to_string(),
            "definition_fnv1a64": loaded.hash,
            "provider": loaded.definition.model.provider,
            "model": loaded.definition.model.model,
            "session": session,
            "verdict": outcome.verdict,
            "stop_reason": outcome.stop_reason,
            "turns": state.turns.len(),
            "wall_ms": started.elapsed().as_millis() as u64,
            "files": {
                "report": "agent/report.json",
                "agent": "agent/agent.json",
                "transcript": "agent/transcript.jsonl",
                "calls": "calls.jsonl",
            },
        }),
    );
    bevy::log::info!(
        "playtest {}: {} ({}), {} turns",
        loaded.definition.playtest.name,
        outcome.verdict,
        outcome.stop_reason,
        state.turns.len()
    );
    if let Some(client) = client {
        if loaded.definition.end.exit_game {
            let code = outcome.exit_code();
            if let Err(error) = call(&client, "exit_game", json!({"code": code})).await {
                bevy::log::warn!("playtest: exit_game failed: {error}");
            }
        }
        let _ = client.cancel().await;
    } else if loaded.definition.end.exit_game {
        // `connect()` failed before an MCP session existed: still end headless games with
        // the blocked exit code via the in-process dispatch channel (review_0005 E05).
        let code = outcome.exit_code();
        let dispatch = crate::HarnessClient::new(tools.sender.clone());
        if let Err(error) = dispatch.call("game/exit", json!({"code": code})).await {
            bevy::log::warn!("playtest: game/exit failed: {error}");
        }
    }
    outcome
}

struct State {
    transcript: Transcript,
    turns: Vec<Value>,
    tool_calls: u64,
    tool_errors: u64,
    report: Option<Value>,
}

/// `initialize`, `identify`, the groups, the tool list. Returns the session id.
async fn connect(
    tools: &crate::mcp::ToolsFactory,
    loaded: &Loaded,
) -> Result<(Client, String, Vec<ToolSpec>), String> {
    use rmcp::ServiceExt;
    let stream = tools.connect_in_process();
    let mut info = rmcp::model::ClientConfig::default();
    info.client_info.name = AGENT_CLIENT.into();
    info.client_info.version = crate::HARNESS_VERSION.into();
    let client = info
        .serve(stream)
        .await
        .map_err(|error| format!("MCP initialize: {error}"))?;
    let definition = &loaded.definition;
    let identified = call(
        &client,
        "identify",
        json!({
            "model": definition.model.model,
            "harness": AGENT_CLIENT,
            "label": definition.playtest.name,
        }),
    )
    .await?;
    let session = identified
        .1
        .get("session")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("identify answered no session: {}", identified.1))?
        .to_owned();
    if !definition.tools.enable_groups.is_empty() {
        let (ok, answer) = call(
            &client,
            "enable_tools",
            json!({"groups": definition.tools.enable_groups}),
        )
        .await?;
        if !ok {
            return Err(format!("enable_tools: {answer}"));
        }
    }
    let specs = fetch_specs(&client, definition.tools.allow.as_deref()).await?;
    if let Some(allow) = &definition.tools.allow {
        let missing: Vec<&String> = allow
            .iter()
            .filter(|name| specs.iter().all(|spec| &spec.name != *name))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "tools.allow names tools the session doesn't list: {missing:?} (enable their \
                 group with tools.enable_groups)"
            ));
        }
    }
    Ok((client, session, specs))
}

/// Lists the session's tools, applies `tools.allow` when present, and appends `submit_report`.
async fn fetch_specs(
    client: &Client,
    allow: Option<&[String]>,
) -> Result<Vec<ToolSpec>, String> {
    let listed = client
        .list_all_tools()
        .await
        .map_err(|error| format!("tools/list: {error}"))?;
    let mut specs: Vec<ToolSpec> = listed
        .into_iter()
        .filter(|tool| tool.name != "identify")
        .filter(|tool| {
            allow.is_none_or(|allow| allow.iter().any(|name| name == tool.name.as_ref()))
        })
        .map(|tool| ToolSpec {
            name: tool.name.to_string(),
            description: tool.description.as_deref().unwrap_or_default().to_owned(),
            input_schema: Value::Object((*tool.input_schema).clone()),
        })
        .collect();
    specs.push(report_tool());
    Ok(specs)
}

/// The turns, until a report, the budget or an error.
async fn play(
    client: &Client,
    loaded: &Loaded,
    mut specs: Vec<ToolSpec>,
    state: &mut State,
    started: Instant,
) -> Outcome {
    let mut messages = vec![Message::User {
        text: loaded.definition.playtest.goal.clone(),
    }];
    let mut written = 0;
    let mut last_turn = 0;
    let outcome = play_turns(
        client,
        loaded,
        &mut specs,
        state,
        started,
        &mut messages,
        &mut written,
        &mut last_turn,
    )
    .await;
    // Flush any tool results produced on the final turn, whatever ended the loop
    // (submit_report, max_turns, max_tokens, deadline, or a model error on the next turn).
    if last_turn > 0 && written < messages.len() {
        state.transcript.write(&json!({
            "turn": last_turn,
            "new_messages": &messages[written..],
        }));
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn play_turns(
    client: &Client,
    loaded: &Loaded,
    specs: &mut Vec<ToolSpec>,
    state: &mut State,
    started: Instant,
    messages: &mut Vec<Message>,
    written: &mut usize,
    last_turn: &mut u32,
) -> Outcome {
    let definition = &loaded.definition;
    let budget = &definition.budget;
    let deadline = started + Duration::from_secs(budget.max_seconds);
    let system = match &definition.playtest.instructions {
        Some(extra) => format!("{SYSTEM}\n\n{extra}"),
        None => SYSTEM.to_owned(),
    };
    let mut model: Box<dyn Model> = match super::model::from_spec(&definition.model) {
        Ok(model) => model,
        Err(error) => return blocked(error),
    };
    let mut tokens: u64 = 0;
    for turn_number in 1..=budget.max_turns {
        if Instant::now() >= deadline {
            return blocked(format!(
                "the time budget ran out ({} s)",
                budget.max_seconds
            ));
        }
        let request = Request {
            system: &system,
            messages,
            tools: specs,
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let turn = match tokio::time::timeout(left, model.complete(request)).await {
            Ok(Ok(turn)) => turn,
            Ok(Err(error)) => return blocked(format!("the model failed: {error}")),
            Err(_) => {
                return blocked(format!(
                    "the time budget ran out ({} s)",
                    budget.max_seconds
                ));
            }
        };
        // The transcript: what this request added to the conversation, then the answer.
        state.transcript.write(&json!({
            "turn": turn_number,
            "new_messages": &messages[*written..],
            "answer": turn,
        }));
        *last_turn = turn_number;
        tokens += turn.usage.input_tokens.unwrap_or(0) + turn.usage.output_tokens.unwrap_or(0);
        state.turns.push(turn_usage(turn_number, &turn.usage));
        let Turn { text, calls, .. } = turn;
        messages.push(Message::Assistant {
            text,
            calls: calls.clone(),
        });
        // The answer is in this turn's line; what follows it goes in the next.
        *written = messages.len();
        if calls.is_empty() {
            return blocked("the model ended its turn without calling submit_report".into());
        }
        let mut reported = false;
        let mut timed_out = false;
        for tool_call in calls {
            let (text, is_error) = if reported {
                ("not run: the report was already submitted".to_owned(), true)
            } else if tool_call.name == SUBMIT_REPORT {
                match check_report(&tool_call, specs) {
                    Ok(report) => {
                        state.report = Some(report);
                        reported = true;
                        ("report received".to_owned(), false)
                    }
                    Err(problems) => (problems, true),
                }
            } else if specs.iter().all(|spec| spec.name != tool_call.name) {
                state.tool_calls += 1;
                (
                    format!(
                        "{} isn't one of your tools; you have: {}",
                        tool_call.name,
                        names(specs)
                    ),
                    true,
                )
            } else {
                state.tool_calls += 1;
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    timed_out = true;
                    (
                        format!("the time budget ran out ({} s)", budget.max_seconds),
                        true,
                    )
                } else {
                    let limit = CALL_TIMEOUT.min(left);
                    match tokio::time::timeout(
                        limit,
                        call(client, &tool_call.name, tool_call.arguments.clone()),
                    )
                    .await
                    {
                        Ok(Ok((ok, answer))) => {
                            if ok && tool_call.name == "enable_tools" {
                                match fetch_specs(client, definition.tools.allow.as_deref()).await {
                                    Ok(updated) => *specs = updated,
                                    Err(error) => bevy::log::warn!(
                                        "playtest: refreshing tools after enable_tools failed: {error}"
                                    ),
                                }
                            }
                            (model_text(&answer), !ok)
                        }
                        Ok(Err(error)) => (error, true),
                        Err(_) => {
                            if Instant::now() >= deadline {
                                timed_out = true;
                                (
                                    format!("the time budget ran out ({} s)", budget.max_seconds),
                                    true,
                                )
                            } else {
                                (format!("no answer in {} s", limit.as_secs().max(1)), true)
                            }
                        }
                    }
                }
            };
            if is_error && tool_call.name != SUBMIT_REPORT && !reported {
                state.tool_errors += 1;
            }
            messages.push(Message::Tool {
                id: tool_call.id,
                name: tool_call.name,
                text,
                is_error,
            });
            if timed_out {
                return blocked(format!(
                    "the time budget ran out ({} s)",
                    budget.max_seconds
                ));
            }
        }
        if reported {
            let verdict = state.report.as_ref().map_or("blocked", |report| {
                report["verdict"].as_str().unwrap_or("blocked")
            });
            return Outcome {
                verdict: verdict.to_owned(),
                stop_reason: "report submitted".into(),
            };
        }
        if let Some(max) = budget.max_tokens
            && tokens > max
        {
            return blocked(format!("the token budget ran out ({tokens} of {max})"));
        }
    }
    blocked(format!("the turn budget ran out ({})", budget.max_turns))
}

fn blocked(stop_reason: String) -> Outcome {
    Outcome {
        verdict: "blocked".into(),
        stop_reason,
    }
}

fn names(specs: &[ToolSpec]) -> String {
    specs
        .iter()
        .map(|spec| spec.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The report's schema, as the model sees it.
fn report_tool() -> ToolSpec {
    ToolSpec {
        name: SUBMIT_REPORT.into(),
        description: "End the playtest with your report. Call it exactly once.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "verdict": {"type": "string", "enum": ["pass", "fail", "blocked"],
                    "description": "pass: it works; fail: it is broken; blocked: you couldn't tell"},
                "summary": {"type": "string", "description": "What you did and found, in a few sentences."},
                "steps": {"type": "array", "items": {"type": "string"},
                    "description": "What you did, in order."},
                "findings": {"type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "title": {"type": "string"},
                        "severity": {"type": "string", "enum": ["high", "medium", "low"]},
                        "expected": {"type": "string"},
                        "observed": {"type": "string"},
                        "evidence": {"type": "array", "items": {"type": "string"}}
                    },
                    "required": ["title", "severity"]
                }}
            },
            "required": ["verdict", "summary"]
        }),
    }
}

/// The report's arguments, checked against its schema (the same check `plan_check` uses).
fn check_report(call: &ToolCall, specs: &[ToolSpec]) -> Result<Value, String> {
    let schema = specs
        .iter()
        .find(|spec| spec.name == SUBMIT_REPORT)
        .and_then(|spec| spec.input_schema.as_object().cloned())
        .unwrap_or_default();
    let Some(arguments) = call.arguments.as_object() else {
        return Err("submit_report takes an object".into());
    };
    let mut problems = crate::mcp::argument_problems(SUBMIT_REPORT, &schema, arguments);
    if let Some(findings) = arguments.get("findings").and_then(Value::as_array) {
        for (index, finding) in findings.iter().enumerate() {
            if finding["title"].as_str().is_none_or(str::is_empty) {
                problems.push(format!("findings[{index}] needs a title"));
            }
            if !matches!(
                finding["severity"].as_str(),
                Some("high" | "medium" | "low")
            ) {
                problems.push(format!(
                    "findings[{index}].severity must be high, medium or low"
                ));
            }
        }
    }
    if problems.is_empty() {
        Ok(call.arguments.clone())
    } else {
        Err(format!(
            "the report wasn't taken: {}. Call submit_report again.",
            problems.join("; ")
        ))
    }
}

/// One MCP tool call: `(ok, the answer's JSON, or its text as a string)`.
async fn call(client: &Client, name: &str, arguments: Value) -> Result<(bool, Value), String> {
    let mut params = rmcp::model::CallToolRequestParams::new(name.to_owned());
    if let Value::Object(arguments) = arguments {
        params = params.with_arguments(arguments);
    }
    let result = client
        .call_tool(params)
        .await
        .map_err(|error| format!("{name}: {error}"))?;
    let ok = result.is_error != Some(true);
    let text: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| match block {
            rmcp::model::ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.join("\n");
    let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    Ok((ok, value))
}

/// A tool's answer as the model reads it. Images aren't passed on yet (the scripted model
/// reads nothing; vision models are the rig step): the text says where the image went.
fn model_text(answer: &Value) -> String {
    match answer {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn turn_usage(turn: u32, usage: &TurnUsage) -> Value {
    let mut value = serde_json::to_value(usage).unwrap_or_default();
    value["turn"] = json!(turn);
    value
}

/// Each numeric field summed over the turns; a field no turn reported is left out.
fn totals(turns: &[Value]) -> Value {
    let mut total = serde_json::Map::new();
    for turn in turns {
        for (key, value) in turn.as_object().into_iter().flatten() {
            if key == "turn" {
                continue;
            }
            let Some(number) = value.as_f64() else {
                continue;
            };
            let sum = total.get(key).and_then(Value::as_f64).unwrap_or(0.0) + number;
            let sum = if value.is_u64() && sum.fract() == 0.0 {
                json!(sum as u64)
            } else {
                json!(sum)
            };
            total.insert(key.clone(), sum);
        }
    }
    Value::Object(total)
}

fn merge_numbers(into: &mut Value, from: &Value) {
    for (key, value) in from.as_object().into_iter().flatten() {
        into[key] = value.clone();
    }
}

fn write_json(path: &Path, value: &Value) {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    if let Err(error) = std::fs::write(path, text + "\n") {
        bevy::log::warn!("{}: {error}", path.display());
    }
}

/// `agent/transcript.jsonl`: one line per turn.
struct Transcript(Option<std::fs::File>);

impl Transcript {
    fn open(path: &Path) -> Self {
        match std::fs::File::create(path) {
            Ok(file) => Self(Some(file)),
            Err(error) => {
                bevy::log::warn!("{}: {error}", path.display());
                Self(None)
            }
        }
    }

    fn write(&mut self, line: &Value) {
        if let Some(file) = self.0.as_mut()
            && let Err(error) = writeln!(file, "{line}")
        {
            bevy::log::warn!("transcript: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_are_checked_against_their_schema() {
        let specs = vec![report_tool()];
        let call = |arguments: Value| ToolCall {
            id: "c".into(),
            name: SUBMIT_REPORT.into(),
            arguments,
        };
        assert!(check_report(&call(json!({"verdict": "pass", "summary": "ok"})), &specs).is_ok());
        let missing = check_report(&call(json!({"verdict": "pass"})), &specs).unwrap_err();
        assert!(missing.contains("summary"), "{missing}");
        let verdict =
            check_report(&call(json!({"verdict": "great", "summary": "s"})), &specs).unwrap_err();
        assert!(verdict.contains("verdict"), "{verdict}");
        let finding = check_report(
            &call(json!({"verdict": "fail", "summary": "s", "findings": [{"title": "x", "severity": "huge"}]})),
            &specs,
        )
        .unwrap_err();
        assert!(finding.contains("severity"), "{finding}");
    }

    #[test]
    fn usage_totals_sum_what_was_reported() {
        let turns = vec![
            turn_usage(
                1,
                &TurnUsage {
                    input_tokens: Some(100),
                    output_tokens: Some(7),
                    ..Default::default()
                },
            ),
            turn_usage(
                2,
                &TurnUsage {
                    input_tokens: Some(150),
                    cost_usd: Some(0.5),
                    ..Default::default()
                },
            ),
        ];
        let total = totals(&turns);
        assert_eq!(
            total,
            json!({"input_tokens": 250, "output_tokens": 7, "cost_usd": 0.5})
        );
    }

    #[test]
    fn verdicts_are_exit_codes() {
        let outcome = |verdict: &str| Outcome {
            verdict: verdict.into(),
            stop_reason: String::new(),
        };
        assert_eq!(
            (
                outcome("pass").exit_code(),
                outcome("fail").exit_code(),
                outcome("blocked").exit_code()
            ),
            (0, 1, 2)
        );
    }
}
