//! The Tools menu: every MCP tool the game serves, called from the overlay by a person.
//!
//! The menu is an MCP client of the game's own listener, on a session of its own, as an agent
//! is: what it lists is what the server serves (`tools/list` before and after `enable_tools
//! {"groups": ["all"]}`, the groups `enable_tools {}` describes, the server's instructions),
//! and a call goes through the same `tools/call` path, argument checks included. So a person
//! can do anything an agent can with the game open, and see exactly what an agent is given.
//!
//! The client runs on a thread of its own (`overlay-tools`, a current-thread tokio runtime):
//! the menu sends it [`Request`]s and reads its [`Answer`]s each frame. One call at a time.

use std::sync::Mutex;
use std::sync::mpsc;

use bevy::prelude::*;
use bevy::text::EditableText;
use bevy_markup::prelude::*;
use serde_json::{Value, json};

use super::{HarnessUi, OverlayRoot, OverlayScale, STYLESHEET};

/// Where the game's MCP listener is, for the menu's client: inserted by the plugin when the
/// listener is on (`--no-listener` leaves the menu with nothing to call).
#[derive(Resource, Clone)]
pub(crate) struct ToolsEndpoint {
    pub port: u16,
    pub token: Option<String>,
    /// The host's own tools (`McpHarnessConfig::extra_tools`), listed apart.
    pub game_tools: Vec<String>,
    /// The built-ins the host hid (`disabled_tools`): not served, listed for the audit.
    pub hidden: Vec<String>,
}

/// What the client thread is asked to do.
enum Request {
    Reload,
    Call { name: String, arguments: Value },
}

/// What it answers.
enum Answer {
    Loaded(Result<Catalogue, String>),
    Called {
        name: String,
        result: Result<Value, String>,
    },
}

struct Link {
    requests: tokio::sync::mpsc::UnboundedSender<Request>,
    answers: Mutex<mpsc::Receiver<Answer>>,
}

/// Every tool the server serves, as its client sees them.
#[derive(Clone, Default)]
struct Catalogue {
    instructions: String,
    /// Sections in order: listed at the start, each group, the game's own.
    sections: Vec<Section>,
}

#[derive(Clone)]
struct Section {
    title: String,
    about: String,
    tools: Vec<Tool>,
}

#[derive(Clone)]
struct Tool {
    name: String,
    description: String,
    schema: Value,
}

/// The last call's answer, as shown.
struct Shown {
    tool: String,
    arguments: String,
    error: bool,
    text: String,
}

/// The menu's state.
#[derive(Resource, Default)]
pub(crate) struct ToolsMenu {
    pub open: bool,
    link: Option<Link>,
    /// `None` while the list is loading.
    catalogue: Option<Result<Catalogue, String>>,
    selected: Option<String>,
    /// The tool being called; the next call waits for it.
    running: Option<String>,
    shown: Option<Shown>,
    message: Option<String>,
    instructions: bool,
    schema: bool,
    /// Counts selections: the arguments field's id carries it, so a new selection spawns a
    /// fresh field holding that tool's skeleton.
    generation: u32,
}

/// What the menu's controls ask for.
#[derive(Debug, Clone)]
pub(crate) enum ToolsAction {
    Toggle,
    Pick(String),
    Call,
    Reload,
    Instructions,
    Schema,
}

impl ToolsAction {
    pub(crate) fn from_signal(name: &str, payload: &Value) -> Option<Self> {
        Some(match name {
            "harness:tools" => Self::Toggle,
            "harness:tools-call" => Self::Call,
            "harness:tools-reload" => Self::Reload,
            "harness:tools-instructions" => Self::Instructions,
            "harness:tools-schema" => Self::Schema,
            "harness:tools-pick" => Self::Pick(payload["name"].as_str()?.to_owned()),
            _ => return None,
        })
    }
}

#[derive(Component)]
struct ToolsRoot;

#[derive(Component)]
struct ToolsUi;

/// The longest answer shown: a `ui` dump can be megabytes.
const SHOWN_BYTES: usize = 64 * 1024;

pub(super) fn install(app: &mut App) {
    bevy::asset::embedded_asset!(app, "tools.html");
    app.init_resource::<ToolsMenu>()
        .add_systems(Update, escape_closes)
        .add_systems(
            PostUpdate,
            update_menu
                .after(super::scroll::ScrollbarsMeasured)
                .before(HtmlUiSystems::Render),
        );
}

pub(super) fn act(world: &mut World, action: ToolsAction) {
    match action {
        ToolsAction::Toggle => {
            let open = !world.resource::<ToolsMenu>().open;
            world.resource_mut::<ToolsMenu>().open = open;
        }
        ToolsAction::Pick(name) => {
            let mut menu = world.resource_mut::<ToolsMenu>();
            if menu.selected.as_deref() != Some(name.as_str()) {
                menu.selected = Some(name);
                menu.generation += 1;
                menu.message = None;
            }
        }
        ToolsAction::Reload => {
            let mut menu = world.resource_mut::<ToolsMenu>();
            if let Some(link) = &menu.link
                && link.requests.send(Request::Reload).is_ok()
            {
                menu.catalogue = None;
            }
        }
        ToolsAction::Instructions => {
            let mut menu = world.resource_mut::<ToolsMenu>();
            menu.instructions = !menu.instructions;
        }
        ToolsAction::Schema => {
            let mut menu = world.resource_mut::<ToolsMenu>();
            menu.schema = !menu.schema;
        }
        ToolsAction::Call => call(world),
    }
}

/// Calls the selected tool with the field's arguments.
fn call(world: &mut World) {
    let (name, generation) = {
        let menu = world.resource::<ToolsMenu>();
        if menu.running.is_some() {
            return;
        }
        let Some(name) = menu.selected.clone() else {
            return;
        };
        (name, menu.generation)
    };
    let text = field_text(world, &field_id(generation)).unwrap_or_default();
    let arguments = match parse_arguments(&text) {
        Ok(arguments) => arguments,
        Err(message) => {
            world.resource_mut::<ToolsMenu>().message = Some(message);
            return;
        }
    };
    let mut menu = world.resource_mut::<ToolsMenu>();
    let Some(link) = &menu.link else {
        return;
    };
    let shown = serde_json::to_string(&arguments).unwrap_or_default();
    if link
        .requests
        .send(Request::Call {
            name: name.clone(),
            arguments,
        })
        .is_err()
    {
        menu.message = Some("The tool client stopped; Reload starts it again.".into());
        menu.link = None;
        return;
    }
    menu.running = Some(name.clone());
    menu.message = None;
    menu.shown = Some(Shown {
        tool: name,
        arguments: shown,
        error: false,
        text: String::new(),
    });
}

/// The field's text as a call's arguments: a JSON object (blank: none).
pub(crate) fn parse_arguments(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("The arguments must be a JSON object: { … }.".into()),
        Err(error) => Err(format!("The arguments aren't JSON: {error}.")),
    }
}

fn field_id(generation: u32) -> String {
    format!("tools-args-{generation}")
}

fn field_text(world: &mut World, id: &str) -> Option<String> {
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<ToolsUi>>()
        .iter(world)
        .collect();
    let mut state = bevy::ecs::system::SystemState::<HtmlElements>::new(world);
    let field = {
        let elements = state.get(world).ok()?;
        roots.iter().find_map(|&root| elements.by_id(root, id))?
    };
    world
        .get::<EditableText>(field)
        .map(|text| text.value().to_string())
}

/// Esc closes the menu.
fn escape_closes(
    mut keys: MessageReader<bevy::input::keyboard::KeyboardInput>,
    mut menu: ResMut<ToolsMenu>,
) {
    let escape = keys.read().any(|key| {
        key.state == bevy::input::ButtonState::Pressed && key.key_code == KeyCode::Escape
    });
    if escape && menu.open {
        menu.open = false;
    }
}

/// `PostUpdate`, before bevy_markup renders: the menu is there while it and the overlay are
/// open; the client's answers are read and the template's context written.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn update_menu(world: &mut World) {
    if !world.resource::<super::Overlay>().open && world.resource::<ToolsMenu>().open {
        world.resource_mut::<ToolsMenu>().open = false;
    }
    let open = world.resource::<ToolsMenu>().open;
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, With<ToolsRoot>>()
        .iter(world)
        .collect();
    if !open {
        for root in roots {
            world.entity_mut(root).despawn();
        }
        read_answers(world);
        return;
    }
    if roots.is_empty() {
        spawn_menu(world);
    }
    if world.resource::<ToolsMenu>().link.is_none()
        && world.resource::<ToolsMenu>().catalogue.is_none()
    {
        start(world);
    }
    read_answers(world);
    let scroll = world.resource::<super::scroll::Scrollbars>();
    let bars = json!({
        "tools-list": scroll.states.get("tools-list").copied().unwrap_or_default(),
        "tools-detail": scroll.states.get("tools-detail").copied().unwrap_or_default(),
    });
    let value = context(world.resource::<ToolsMenu>(), bars);
    let next = TemplateContext::from_serialize(&value);
    let mut contexts = world.query_filtered::<&mut TemplateContext, With<ToolsUi>>();
    for mut context in contexts.iter_mut(world) {
        if context.0 != next.0 {
            *context = next.clone();
        }
    }
}

/// Starts the client, or says why there is none.
fn start(world: &mut World) {
    let endpoint = world.get_resource::<ToolsEndpoint>().cloned();
    let mut menu = world.resource_mut::<ToolsMenu>();
    match endpoint {
        Some(endpoint) => menu.link = Some(spawn_link(endpoint)),
        None => {
            menu.catalogue = Some(Err(
                "The MCP listener is off (--no-listener): there are no tools to call.".into(),
            ));
        }
    }
}

fn read_answers(world: &mut World) {
    let answers: Vec<Answer> = {
        let menu = world.resource::<ToolsMenu>();
        let Some(link) = &menu.link else {
            return;
        };
        let receiver = link.answers.lock().unwrap_or_else(|p| p.into_inner());
        receiver.try_iter().collect()
    };
    if answers.is_empty() {
        return;
    }
    let mut menu = world.resource_mut::<ToolsMenu>();
    for answer in answers {
        match answer {
            Answer::Loaded(catalogue) => {
                if let Ok(catalogue) = &catalogue
                    && menu.selected.is_none()
                {
                    menu.selected = catalogue
                        .sections
                        .first()
                        .and_then(|section| section.tools.first())
                        .map(|tool| tool.name.clone());
                    menu.generation += 1;
                }
                menu.catalogue = Some(catalogue);
            }
            Answer::Called { name, result } => {
                menu.running = None;
                let arguments = menu
                    .shown
                    .as_ref()
                    .map(|shown| shown.arguments.clone())
                    .unwrap_or_default();
                let (error, text) = match result {
                    Ok(result) => (
                        result["isError"].as_bool().unwrap_or(false),
                        result_text(&result),
                    ),
                    Err(message) => (true, message),
                };
                menu.shown = Some(Shown {
                    tool: name,
                    arguments,
                    error,
                    text,
                });
            }
        }
    }
}

/// A call's content as text: each text block (JSON pretty-printed), each image named.
pub(crate) fn result_text(result: &Value) -> String {
    let mut out = String::new();
    for block in result["content"].as_array().into_iter().flatten() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        match block["type"].as_str() {
            Some("text") => {
                let text = block["text"].as_str().unwrap_or_default();
                match serde_json::from_str::<Value>(text) {
                    Ok(value) if value.is_object() || value.is_array() => {
                        out.push_str(&serde_json::to_string_pretty(&value).unwrap_or_default());
                    }
                    _ => out.push_str(text),
                }
            }
            Some("image") => {
                let bytes = block["data"].as_str().map_or(0, |data| data.len() * 3 / 4);
                out.push_str(&format!(
                    "[an image, {}, {} KB — the agent sees it here]",
                    block["mimeType"].as_str().unwrap_or("?"),
                    bytes / 1024
                ));
            }
            other => out.push_str(&format!("[a {} block]", other.unwrap_or("?"))),
        }
    }
    if out.is_empty() {
        out.push_str("(no content)");
    }
    if out.len() > SHOWN_BYTES {
        let mut end = SHOWN_BYTES;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        let more = out.len() - end;
        out.truncate(end);
        out.push_str(&format!("\n… {more} more bytes"));
    }
    out
}

/// A skeleton of a tool's arguments: its required ones, each an empty value of its type.
pub(crate) fn skeleton(schema: &Value) -> String {
    let mut object = serde_json::Map::new();
    for name in schema["required"].as_array().into_iter().flatten() {
        let Some(name) = name.as_str() else { continue };
        let property = &schema["properties"][name];
        let value = match type_of(property).as_str() {
            "string" => json!(""),
            "number" | "integer" => json!(0),
            "boolean" => json!(false),
            "array" => json!([]),
            "object" => json!({}),
            _ => property["enum"]
                .as_array()
                .and_then(|values| values.first().cloned())
                .unwrap_or(Value::Null),
        };
        object.insert(name.to_owned(), value);
    }
    if object.is_empty() {
        "{}".into()
    } else {
        serde_json::to_string_pretty(&Value::Object(object)).unwrap_or_default()
    }
}

/// A property's type in a word or two.
fn type_of(property: &Value) -> String {
    if let Some(values) = property["enum"].as_array() {
        let names: Vec<String> = values
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect();
        return format!("one of {}", names.join(" | "));
    }
    match &property["type"] {
        Value::String(kind) => kind.clone(),
        Value::Array(kinds) => {
            let kinds: Vec<&str> = kinds
                .iter()
                .filter_map(Value::as_str)
                .filter(|kind| *kind != "null")
                .collect();
            kinds.join(" | ")
        }
        _ if property.get("anyOf").is_some() || property.get("oneOf").is_some() => {
            "several shapes".into()
        }
        _ => "any".into(),
    }
}

fn context(menu: &ToolsMenu, scroll: Value) -> Value {
    let (sections, instructions, error, served) = match &menu.catalogue {
        None => (Vec::new(), String::new(), None, 0),
        Some(Err(error)) => (Vec::new(), String::new(), Some(error.clone()), 0),
        Some(Ok(catalogue)) => {
            let served = catalogue.sections.iter().map(|s| s.tools.len()).sum();
            let sections = catalogue
                .sections
                .iter()
                .map(|section| {
                    json!({
                        "title": section.title,
                        "about": section.about,
                        "tools": section.tools.iter().map(|tool| json!({
                            "name": tool.name,
                            "on": menu.selected.as_deref() == Some(tool.name.as_str()),
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            (sections, catalogue.instructions.clone(), None, served)
        }
    };
    let selected = menu
        .catalogue
        .as_ref()
        .and_then(|c| c.as_ref().ok())
        .and_then(|catalogue| {
            let name = menu.selected.as_deref()?;
            catalogue.sections.iter().find_map(|section| {
                let tool = section.tools.iter().find(|tool| tool.name == name)?;
                let required: Vec<&str> = tool.schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let params: Vec<Value> = tool.schema["properties"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, property)| {
                        json!({
                            "name": name,
                            "type": type_of(property),
                            "required": required.contains(&name.as_str()),
                            "about": property["description"].as_str().unwrap_or_default(),
                        })
                    })
                    .collect();
                Some(json!({
                    "name": tool.name,
                    "section": section.title,
                    "description": tool.description,
                    "params": params,
                    "schema": serde_json::to_string_pretty(&tool.schema).unwrap_or_default(),
                    "skeleton": skeleton(&tool.schema),
                    "field": field_id(menu.generation),
                }))
            })
        });
    json!({
        "loading": menu.catalogue.is_none(),
        "error": error,
        "served": served,
        "sections": sections,
        "instructions": instructions,
        "show_instructions": menu.instructions,
        "show_schema": menu.schema,
        "selected": selected,
        "running": menu.running,
        "message": menu.message,
        "shown": menu.shown.as_ref().map(|shown| json!({
            "tool": shown.tool,
            "arguments": shown.arguments,
            "error": shown.error,
            "text": shown.text,
            "waiting": menu.running.is_some(),
        })),
        "scroll": scroll,
    })
}

fn spawn_menu(world: &mut World) {
    let assets = world.resource::<AssetServer>().clone();
    let scale = *world.resource::<OverlayScale>();
    world
        .spawn((
            OverlayRoot,
            ToolsRoot,
            HarnessUi,
            GlobalZIndex(i32::MAX - 7),
            Node {
                position_type: PositionType::Absolute,
                top: scale.px(super::RUNS_INSET),
                bottom: scale.px(super::RUNS_INSET),
                left: scale.px(super::RUNS_INSET),
                right: scale.px(12.0),
                max_width: scale.px(960.0),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                ..default()
            },
        ))
        .with_children(|root| {
            root.spawn((
                ToolsUi,
                HarnessUi,
                HtmlUi::new(assets.load("embedded://bevy_mcp_harness/overlay/tools.html")),
                HtmlStylesheet(assets.load(STYLESHEET)),
                TemplateContext::new(),
                Node {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    min_height: Val::Px(0.0),
                    ..default()
                },
            ));
        });
}

/// Starts the client thread; it loads the catalogue first.
fn spawn_link(endpoint: ToolsEndpoint) -> Link {
    let (requests, mut incoming) = tokio::sync::mpsc::unbounded_channel();
    let (answer, answers) = mpsc::channel();
    let started = std::thread::Builder::new()
        .name("overlay-tools".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = answer.send(Answer::Loaded(Err(format!("no runtime: {error}"))));
                    return;
                }
            };
            runtime.block_on(async move {
                let client = match connect(&endpoint).await {
                    Ok(client) => client,
                    Err(error) => {
                        let _ = answer.send(Answer::Loaded(Err(error)));
                        return;
                    }
                };
                let _ = answer.send(Answer::Loaded(catalogue(&client, &endpoint).await));
                while let Some(request) = incoming.recv().await {
                    let sent = match request {
                        Request::Reload => {
                            answer.send(Answer::Loaded(catalogue(&client, &endpoint).await))
                        }
                        Request::Call { name, arguments } => {
                            let result = call_tool(&client, &name, arguments).await;
                            answer.send(Answer::Called { name, result })
                        }
                    };
                    if sent.is_err() {
                        break;
                    }
                }
                let _ = client.cancel().await;
            });
        });
    if let Err(error) = started {
        error!("overlay: the tool client's thread didn't start: {error}");
    }
    Link {
        requests,
        answers: Mutex::new(answers),
    }
}

type Client = rmcp::service::RunningService<rmcp::RoleClient, rmcp::model::ClientConfig>;

async fn connect(endpoint: &ToolsEndpoint) -> Result<Client, String> {
    use rmcp::ServiceExt;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    let mut config = StreamableHttpClientTransportConfig::with_uri(format!(
        "http://127.0.0.1:{}/mcp",
        endpoint.port
    ));
    config.auth_header = endpoint.token.clone();
    let mut info = rmcp::model::ClientConfig::default();
    info.client_info.name = crate::mcp::OVERLAY_CLIENT.into();
    info.client_info.version = crate::HARNESS_VERSION.into();
    info.serve(StreamableHttpClientTransport::from_config(config))
        .await
        .map_err(|error| format!("couldn't reach the game's MCP listener: {error}"))
}

async fn call_tool(client: &Client, name: &str, arguments: Value) -> Result<Value, String> {
    let mut params = rmcp::model::CallToolRequestParams::new(name.to_owned());
    if let Value::Object(arguments) = arguments {
        params = params.with_arguments(arguments);
    }
    client
        .call_tool(params)
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| serde_json::to_value(result).map_err(|error| error.to_string()))
}

/// The catalogue as the server serves it to this session.
async fn catalogue(client: &Client, endpoint: &ToolsEndpoint) -> Result<Catalogue, String> {
    let list = async || -> Result<Vec<Value>, String> {
        let tools = client.list_all_tools().await.map_err(|e| e.to_string())?;
        tools
            .into_iter()
            .map(|tool| serde_json::to_value(tool).map_err(|e| e.to_string()))
            .collect()
    };
    call_tool(
        client,
        "identify",
        json!({"model": "person", "harness": crate::mcp::OVERLAY_CLIENT}),
    )
    .await?;
    let first = list().await?;
    let groups = call_tool(client, "enable_tools", json!({})).await?;
    let groups: Value = groups["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    call_tool(client, "enable_tools", json!({"groups": ["all"]})).await?;
    let all = list().await?;
    let instructions = client
        .peer_info()
        .and_then(|info| info.instructions.clone())
        .unwrap_or_default();
    Ok(sort(&first, &groups, &all, endpoint, instructions))
}

/// Sorts the served tools into sections: listed at the start, each group, the game's own.
fn sort(
    first: &[Value],
    groups: &Value,
    all: &[Value],
    endpoint: &ToolsEndpoint,
    instructions: String,
) -> Catalogue {
    let tool = |value: &Value| Tool {
        name: value["name"].as_str().unwrap_or_default().to_owned(),
        description: value["description"].as_str().unwrap_or_default().to_owned(),
        schema: value["inputSchema"].clone(),
    };
    let is_game = |name: &str| endpoint.game_tools.iter().any(|game| game == name);
    let mut placed = std::collections::HashSet::new();
    let mut sections = vec![Section {
        title: "Listed at the start".into(),
        about: "what a session's tools/list shows before enable_tools".into(),
        tools: first
            .iter()
            .map(tool)
            .filter(|tool| !is_game(&tool.name))
            .collect(),
    }];
    for group in groups["groups"].as_array().into_iter().flatten() {
        let names: Vec<&str> = group["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        sections.push(Section {
            title: format!("Group {}", group["group"].as_str().unwrap_or("?")),
            about: group["for"].as_str().unwrap_or_default().to_owned(),
            tools: all
                .iter()
                .map(tool)
                .filter(|tool| names.contains(&tool.name.as_str()))
                .collect(),
        });
    }
    let mut game = Section {
        title: "The game's own".into(),
        about: "tools this game adds: its shortcuts and its state".into(),
        tools: Vec::new(),
    };
    for value in all {
        let tool = tool(value);
        if is_game(&tool.name) {
            game.tools.push(tool);
        }
    }
    sections.push(game);
    for section in &sections {
        for tool in &section.tools {
            placed.insert(tool.name.clone());
        }
    }
    let rest: Vec<Tool> = all
        .iter()
        .map(tool)
        .filter(|tool| !placed.contains(&tool.name))
        .collect();
    if !rest.is_empty() {
        sections.push(Section {
            title: "Other".into(),
            about: "served, in no group".into(),
            tools: rest,
        });
    }
    if !endpoint.hidden.is_empty() {
        sections.push(Section {
            title: "Hidden by the game".into(),
            about: format!(
                "not served (disabled_tools): {}",
                endpoint.hidden.join(", ")
            ),
            tools: Vec::new(),
        });
    }
    sections.retain(|section| !section.tools.is_empty() || section.title.starts_with("Hidden"));
    Catalogue {
        instructions,
        sections,
    }
}
