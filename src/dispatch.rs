//! The harness's own request dispatch (ADR 0020): a registry of methods, a channel, and one
//! system that runs what arrived, once per frame. Every tool is a method here: the MCP server
//! sends on the channel from its own thread, and so do the overlay and the tests. Nothing of
//! this is on BRP: a host that adds `bevy_remote`'s plugins gets bevy's built-ins and its own
//! methods there, never the harness's.
//!
//! The shape is `bevy_remote`'s, which the tools borrowed until ADR 0020: a method is a
//! one-shot system `In<Option<Value>> -> MethodResult` with `&mut World` access, run with
//! `World::run_system_with`. Requests run in [`HarnessDispatch`], a schedule right after
//! `Last` (where `bevy_remote`'s `RemoteLast` runs), so the timing the handlers rely on holds:
//! - injected input messages are read in the next frame's `PreUpdate`;
//! - a capture requested here records the frame's propagated transforms and laid-out UI
//!   (`PostUpdate` has run);
//! - step scripts, which inject from `Last`, run before the frame's requests.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::app::MainScheduleOrder;
use bevy::ecs::schedule::ScheduleLabel;
use bevy::ecs::system::SystemId;
use bevy::prelude::*;
use serde_json::Value;

/// What a method returns: the result (JSON by default), or a [`MethodError`].
pub type MethodResult<T = Value> = Result<T, MethodError>;

/// A method's failure, with a JSON-RPC error code: [`MethodError::INVALID_PARAMS`] for the
/// caller's mistake, [`MethodError::INTERNAL_ERROR`] for anything else. The MCP server
/// serves it as a tool error naming the code, the message and the data.
#[derive(Clone, Debug, PartialEq)]
pub struct MethodError {
    /// The JSON-RPC error code.
    pub code: i16,
    /// What went wrong, for the agent to read.
    pub message: String,
    /// Optional structured detail.
    pub data: Option<Value>,
}

impl MethodError {
    /// The method doesn't exist (-32601).
    pub const METHOD_NOT_FOUND: i16 = -32601;
    /// The caller's params are wrong (-32602).
    pub const INVALID_PARAMS: i16 = -32602;
    /// Anything that isn't the caller's mistake (-32603).
    pub const INTERNAL_ERROR: i16 = -32603;

    /// An internal error (-32603) with this message.
    pub fn internal(message: impl ToString) -> Self {
        Self {
            code: Self::INTERNAL_ERROR,
            message: message.to_string(),
            data: None,
        }
    }

    /// An `invalid params` error (-32602): the caller's mistake.
    pub fn invalid_params(message: impl ToString) -> Self {
        Self {
            code: Self::INVALID_PARAMS,
            message: message.to_string(),
            data: None,
        }
    }

    /// The error as the JSON object an agent reads: `{code, message[, data]}`.
    pub(crate) fn to_json(&self) -> Value {
        let mut error = serde_json::json!({"code": self.code, "message": self.message});
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        error
    }
}

impl std::fmt::Display for MethodError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

/// The default `game/state` calls `bevy_remote`'s built-in method functions directly (they need only the type registry and a `World`, not its plugins).
impl From<bevy::remote::BrpError> for MethodError {
    fn from(error: bevy::remote::BrpError) -> Self {
        Self {
            code: error.code,
            message: error.message,
            data: error.data,
        }
    }
}

/// The method id type: a registered one-shot system.
pub(crate) type MethodId = SystemId<In<Option<Value>>, MethodResult>;

/// Every method by name: the harness's `game/*` and the host's (`register_game_method`).
#[derive(Resource, Default)]
pub(crate) struct HarnessMethods(pub HashMap<String, MethodId>);

impl HarnessMethods {
    /// The method names, sorted.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.0.keys().cloned().collect();
        names.sort();
        names
    }
}

/// One request on the channel: a method, its params, and where the answer goes.
pub(crate) struct Request {
    pub method: String,
    pub params: Option<Value>,
    pub reply: async_channel::Sender<MethodResult>,
    /// Who sent it, for the record: an MCP session's key (`mcp-<n>`), or `None` (`mcp`).
    pub origin: Option<Arc<str>>,
}

/// The sending end, cloned to every caller (the MCP server, the overlay, tests).
#[derive(Resource, Clone)]
pub(crate) struct RequestSender(pub async_channel::Sender<Request>);

impl RequestSender {
    /// Sends a request and returns where its answer will arrive. A closed channel (the app
    /// is gone) answers at once with an internal error.
    #[cfg_attr(not(feature = "fuzzing"), allow(dead_code))]
    pub(crate) fn send(
        &self,
        method: impl Into<String>,
        params: Option<Value>,
    ) -> async_channel::Receiver<MethodResult> {
        self.send_as(method, params, None)
    }

    /// [`Self::send`], naming who sends it (an MCP session's key) for the record.
    pub(crate) fn send_as(
        &self,
        method: impl Into<String>,
        params: Option<Value>,
        origin: Option<Arc<str>>,
    ) -> async_channel::Receiver<MethodResult> {
        let (reply, answer) = async_channel::bounded(1);
        let method = method.into();
        if let Err(err) = self.0.try_send(Request {
            method: method.clone(),
            params,
            reply,
            origin,
        }) {
            let (reply, answer) = async_channel::bounded(1);
            let _ = reply.try_send(Err(MethodError::internal(format!(
                "{method}: the app is not taking requests ({err})"
            ))));
            return answer;
        }
        answer
    }
}

/// The receiving end, drained by [`process_requests`].
#[derive(Resource)]
pub(crate) struct RequestReceiver(pub async_channel::Receiver<Request>);

/// The schedule requests run in: right after `Last` (see the module docs).
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HarnessDispatch;

/// The set [`process_requests`] runs in, for systems that read what the requests did (the
/// recorder writes the frame after it).
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DispatchRun;

/// The methods the game registered (`register_game_method`), as opposed to the harness's own:
/// the only way a tool call changes the game other than input and time (ADR 0022), so replay
/// runs them again at the frame they ran.
#[derive(Resource, Default)]
pub(crate) struct GameMethods(pub std::collections::HashSet<String>);

/// A request as the recorder sees it, after it ran (the `record` feature logs every one).
#[cfg(feature = "record")]
#[derive(Message, Clone, Debug)]
pub(crate) struct DispatchedRequest {
    /// Who asked: an MCP session's key (`mcp-<n>`; `mcp` for a request that names none),
    /// `human` (the overlay's own controls), `replay`, or `None` (an in-process caller:
    /// tests, the fuzz glue).
    pub by: Option<String>,
    pub method: String,
    pub params: Option<Value>,
    pub ok: bool,
}

/// Adds the registry, the channel and the schedule. Idempotent.
pub(crate) fn install(app: &mut App) {
    if app.world().contains_resource::<HarnessMethods>() {
        return;
    }
    let (sender, receiver) = async_channel::unbounded();
    app.init_resource::<HarnessMethods>()
        .init_resource::<GameMethods>()
        .insert_resource(RequestSender(sender))
        .insert_resource(RequestReceiver(receiver))
        .init_schedule(HarnessDispatch);
    #[cfg(feature = "record")]
    app.add_message::<DispatchedRequest>();
    app.init_resource::<McpCallLog>()
        .add_message::<McpCallMade>()
        .add_systems(First, announce_mcp_calls);
    app.world_mut()
        .resource_mut::<MainScheduleOrder>()
        .insert_after(Last, HarnessDispatch);
    app.add_systems(HarnessDispatch, process_requests.in_set(DispatchRun));
    // Taps pressed this frame (by a request, or by a step's script in `Last`) arm here; the
    // countdown starts next frame.
    app.add_systems(HarnessDispatch, crate::brp::release_taps.after(DispatchRun));
    // In `Last`, in bevy's `ExitSystems` — where a closed window writes its `AppExit` — so a
    // game system ordered after that set sees this exit too, before the app ends at the end of
    // the frame (a game that leaves its server first holds the exit there). From the dispatch,
    // after `Last`, it reached no game system at all. One frame later than the request at
    // most, and the exit waits `EXIT_DELAY` anyway.
    app.add_systems(
        Last,
        crate::brp::exit_when_due.in_set(bevy::window::ExitSystems),
    );
}

/// Registers `system` as the method `name`, replacing any method of that name.
pub(crate) fn register<S, M>(app: &mut App, name: impl Into<String>, system: S) -> MethodId
where
    S: IntoSystem<In<Option<Value>>, MethodResult, M> + Send + Sync + 'static,
{
    install(app);
    let id = app.register_system(system);
    app.world_mut()
        .resource_mut::<HarnessMethods>()
        .0
        .insert(name.into(), id);
    id
}

/// Runs a method now, in this world. The one place a method runs: [`process_requests`] and
/// the in-process callers (the fuzz glue) both come through here.
#[cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]
pub(crate) fn run(world: &mut World, method: &str, params: Option<Value>) -> MethodResult {
    run_as(world, method, params, None)
}

/// [`run`], naming the caller for the session record (`DispatchedRequest::by`).
#[cfg_attr(not(feature = "record"), allow(unused_variables))]
pub(crate) fn run_as(
    world: &mut World,
    method: &str,
    params: Option<Value>,
    by: Option<&str>,
) -> MethodResult {
    let Some(id) = world
        .get_resource::<HarnessMethods>()
        .and_then(|methods| methods.0.get(method).copied())
    else {
        return Err(MethodError {
            code: MethodError::METHOD_NOT_FOUND,
            message: format!("method {method} not found"),
            data: None,
        });
    };
    #[cfg(feature = "record")]
    let logged = params.clone();
    let result = world
        .run_system_with(id, params)
        .map_err(|err| MethodError::internal(format!("{method}: system error: {err}")))
        .and_then(|result| result);
    #[cfg(feature = "record")]
    world.write_message(DispatchedRequest {
        by: by.map(str::to_owned),
        method: method.to_owned(),
        params: logged,
        ok: result.is_ok(),
    });
    result
}

/// Drains the channel and runs each request in arrival order. A request whose caller stopped
/// waiting still runs (it may have effects); its answer is dropped.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn process_requests(world: &mut World) {
    let receiver = world.resource::<RequestReceiver>().0.clone();
    while let Ok(request) = receiver.try_recv() {
        let by = request.origin.as_deref().unwrap_or("mcp");
        let result = run_as(world, &request.method, request.params, Some(by));
        let _ = request.reply.try_send(result);
    }
}

/// One MCP tool call, as the server saw it: who made it (the session, and the client's name
/// and version from its `initialize`), the tool, its arguments, and how it ended. Every call
/// is one, reads included; the recorder writes them into the frame they ended in, and
/// `run.json` counts them per session.
#[derive(Message, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct McpCallMade {
    /// The call's line in the run folder's `calls.jsonl` (ADR 0025); 0 when none was kept.
    #[serde(default)]
    pub seq: u64,
    pub session: String,
    pub client: String,
    pub version: String,
    /// What the session said it is (`identify`): the model, the agent harness running it
    /// (Claude Code, Codex, …) and a label of its own, if it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub tool: String,
    pub arguments: Value,
    pub ok: bool,
    pub ms: u64,
}

/// Where the MCP server's threads leave [`McpCallMade`]s for the app to announce.
#[derive(Resource, Clone, Default)]
pub(crate) struct McpCallLog(pub Arc<std::sync::Mutex<Vec<McpCallMade>>>);

impl McpCallLog {
    pub(crate) fn push(&self, call: McpCallMade) {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(call);
    }
}

/// `First`: the calls that ended since the last frame, as messages.
fn announce_mcp_calls(log: Res<McpCallLog>, mut calls: MessageWriter<McpCallMade>) {
    let ended = std::mem::take(&mut *log.0.lock().unwrap_or_else(|p| p.into_inner()));
    calls.write_batch(ended);
}
