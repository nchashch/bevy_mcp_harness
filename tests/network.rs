//! The network surface, attacked over real loopback HTTP: a served app
//! (`bevy_mcp_harness::fuzz::spawn_server` — the full plugin, its MCP listener, a frame loop)
//! gets requests without the token, hostile MCP tool arguments and broken MCP sessions, and
//! must answer every request and keep running. The in-process suites (`brp_robustness`,
//! `mcp_properties`) cover the handlers; this covers what sits in front of them — the bearer
//! token, the HTTP server, JSON-RPC framing, rmcp's argument deserialization and the
//! MCP→method dispatch (ADR 0020).
//!
//! One server per test binary (ports picked free at start); every test talks to it.

use std::sync::OnceLock;
use std::time::Duration;

use arbitrary::Unstructured;
use bevy_mcp_harness::fuzz;
use serde_json::{Value, json};

/// Built-in tools a session lists at first (`ToolProfile::Core`), and in all.
const CORE_TOOLS: usize = 14;
const BUILTIN_TOOLS: usize = 31;

struct Server {
    mcp: String,
    /// The served app's methods, called in-process (the app's own view of a tool's effect).
    app: fuzz::ServedApp,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("a free loopback port")
}

fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(start_server)
}

/// A served app of its own, up and answering.
fn start_server() -> Server {
    let mcp_port = free_port();
    let app = fuzz::spawn_server(mcp_port);
    let server = Server {
        mcp: format!("http://127.0.0.1:{mcp_port}/mcp"),
        app,
    };
    assert!(
        server.app.call("game/client_info", json!({})).is_ok(),
        "the served app answers its methods"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::net::TcpStream::connect(("127.0.0.1", mcp_port)).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "the MCP listener did not come up within 60 s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    server
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .expect("http client")
}

/// Deterministic pseudo-random bytes (xorshift), so a failure reproduces.
fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn assert_app_alive() {
    let info = server()
        .app
        .call("game/client_info", json!({}))
        .expect("the app still answers");
    assert!(info.is_object(), "{info}");
}

// ---------------------------------------------------------------------------
// The bearer token (ADR 0020)
// ---------------------------------------------------------------------------

/// Without the token, or with a wrong one, every request is 401 before rmcp reads it: the
/// blind cross-origin `text/plain` POST a web page can send included. (Until ADR 0020 that
/// POST drove BRP: `bevy_remote` checks no `Content-Type`, `Origin` or `Host`.)
#[test]
fn mcp_refuses_requests_without_the_token() {
    let server = server();
    runtime().block_on(async {
        let client = client();
        let initialize = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "network-test", "version": "0"},
        }});
        let accept = "application/json, text/event-stream";
        for authorization in [
            None,
            Some("Bearer wrong-token".to_owned()),
            Some(format!("Bearer {}x", fuzz::SERVED_TOKEN)),
            Some(fuzz::SERVED_TOKEN.to_owned()),
            Some(format!("Basic {}", fuzz::SERVED_TOKEN)),
            Some("Bearer ".to_owned()),
        ] {
            let mut request = client
                .post(&server.mcp)
                .header("Accept", accept)
                .json(&initialize);
            if let Some(value) = &authorization {
                request = request.header("Authorization", value);
            }
            let response = request.send().await.unwrap();
            assert_eq!(response.status().as_u16(), 401, "{authorization:?}");
            assert!(response.headers().get("mcp-session-id").is_none());
        }
        let blind = client
            .post(&server.mcp)
            .header("Content-Type", "text/plain")
            .header("Origin", "http://evil.example")
            .body(initialize.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(blind.status().as_u16(), 401);
        // With the token, the same request opens a session.
        let mut mcp = Mcp::connect().await;
        assert_eq!(mcp.tools().await.len(), CORE_TOOLS);
    });
    assert_app_alive();
}

// ---------------------------------------------------------------------------
// MCP over HTTP
// ---------------------------------------------------------------------------

struct Mcp {
    client: reqwest::Client,
    url: String,
    session: String,
    next_id: u64,
    /// The server's `initialize` instructions.
    instructions: String,
    /// The server's `initialize` `serverInfo`.
    server_info: Value,
}

/// The JSON-RPC message in a Streamable HTTP response: plain JSON, or the `data:` line of an
/// SSE stream that carries a JSON object.
fn message_of(content_type: &str, body: &str) -> Option<Value> {
    if content_type.starts_with("text/event-stream") {
        body.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(Value::is_object)
    } else {
        serde_json::from_str(body).ok()
    }
}

impl Mcp {
    async fn connect() -> Self {
        Self::connect_to(&server().mcp).await
    }

    async fn connect_to(url: &str) -> Self {
        let mcp = Self::connect_unidentified_to(url).await;
        // Every call after it is recorded with who made it; the others refuse until then.
        let _ = mcp
            .post(
                json!({"jsonrpc": "2.0", "id": 900_000, "method": "tools/call", "params": {
            "name": "identify", "arguments": {"model": "none", "harness": "tests/network.rs"}}}),
            )
            .await
            .text()
            .await;
        mcp
    }

    async fn connect_unidentified() -> Self {
        Self::connect_unidentified_to(&server().mcp).await
    }

    async fn connect_unidentified_to(url: &str) -> Self {
        let client = client();
        let url = url.to_owned();
        let response = client
            .post(&url)
            .bearer_auth(fuzz::SERVED_TOKEN)
            .header("Accept", "application/json, text/event-stream")
            .json(
                &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "network-test", "version": "0"},
                }}),
            )
            .send()
            .await
            .expect("initialize");
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .expect("a session id")
            .to_owned();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let body = response.text().await.unwrap_or_default();
        let initialized = message_of(&content_type, &body).unwrap_or_default();
        let instructions = initialized["result"]["instructions"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mcp = Self {
            client,
            url,
            session,
            next_id: 1,
            instructions,
            server_info: initialized["result"]["serverInfo"].clone(),
        };
        mcp.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        mcp
    }

    async fn post(&self, body: Value) -> reqwest::Response {
        self.client
            .post(&self.url)
            .bearer_auth(fuzz::SERVED_TOKEN)
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Session-Id", &self.session)
            .json(&body)
            .send()
            .await
            .expect("the MCP server answers")
    }

    /// One request; returns the JSON-RPC response message.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let response = self
            .post(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let status = response.status();
        let body = response.text().await.expect("a body");
        let message = message_of(&content_type, &body).unwrap_or_else(|| {
            panic!("{method} {params}: {status}, no JSON-RPC message in {body:?}")
        });
        assert_eq!(message["id"], json!(id), "{method}: {message}");
        message
    }

    async fn tools(&mut self) -> Vec<Value> {
        let listed = self.request("tools/list", json!({})).await;
        listed["result"]["tools"].as_array().expect("tools").clone()
    }

    /// Lists every tool group in this session; returns the full tool list.
    async fn all_tools(&mut self) -> Vec<Value> {
        let enabled = self
            .request(
                "tools/call",
                json!({"name": "enable_tools", "arguments": {"groups": ["all"]}}),
            )
            .await;
        assert_eq!(enabled["result"]["isError"], json!(false), "{enabled}");
        self.tools().await
    }
}

/// A call's answer is a result (with content; possibly `isError`) or a JSON-RPC error.
fn assert_tool_answer(tool: &str, arguments: &Value, message: &Value) {
    match (message.get("result"), message.get("error")) {
        (Some(result), None) => assert!(
            result["content"].is_array(),
            "{tool} {arguments}: result without content: {message}"
        ),
        (None, Some(error)) => assert!(
            error["code"].is_i64() && error["message"].is_string(),
            "{tool} {arguments}: malformed error: {message}"
        ),
        _ => panic!("{tool} {arguments}: neither result nor error: {message}"),
    }
}

#[test]
fn mcp_tools_answer_wrong_typed_arguments() {
    runtime().block_on(async {
        let mut mcp = Mcp::connect().await;
        assert_eq!(
            mcp.tools().await.len(),
            CORE_TOOLS,
            "a session starts with the core set"
        );
        let tools = mcp.all_tools().await;
        assert_eq!(tools.len(), BUILTIN_TOOLS, "the built-in tool set");
        let hostile = [
            json!(null),
            json!("x"),
            json!(-1),
            json!(1e308),
            json!({}),
            json!([1]),
        ];
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            // `exit_game` ends the shared app on any valid call (`{}` among these): its own
            // test serves an app of its own.
            if name == "exit_game" {
                continue;
            }
            let properties: Vec<String> = tool["inputSchema"]["properties"]
                .as_object()
                .map(|props| props.keys().cloned().collect())
                .unwrap_or_default();
            let mut cases = vec![json!(null), json!({}), json!([]), json!("args")];
            for property in &properties {
                for value in &hostile {
                    cases.push(json!({ property.clone(): value }));
                }
            }
            for mut arguments in cases {
                // `wait_for_human` waits for a note (120 s by default) when it can: with
                // `record`, a call without a usable timeout would outlast the client's.
                if name == "wait_for_human"
                    && let Some(object) = arguments.as_object_mut()
                    && object.get("timeout_ms").is_none_or(Value::is_null)
                {
                    object.insert("timeout_ms".to_owned(), json!(1));
                }
                let message = mcp
                    .request("tools/call", json!({"name": name, "arguments": arguments}))
                    .await;
                assert_tool_answer(name, &arguments, &message);
            }
        }
        assert_eq!(mcp.tools().await.len(), BUILTIN_TOOLS, "still serving");
        assert_app_alive();
    });
}

#[test]
fn mcp_tools_answer_arbitrary_arguments() {
    runtime().block_on(async {
        let mut mcp = Mcp::connect().await;
        let names: Vec<String> = mcp
            .all_tools()
            .await
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            // `exit_game` ends the shared app (see `mcp_tools_answer_wrong_typed_arguments`).
            .filter(|name| name != "exit_game")
            .collect();
        for seed in 0..160u64 {
            let data = bytes(seed + 1000, 512);
            let mut u = Unstructured::new(&data);
            let name = &names[seed as usize % names.len()];
            let arguments = fuzz::arbitrary_object(&mut u, 2)
                .map(Value::Object)
                .unwrap_or_default();
            let message = mcp
                .request("tools/call", json!({"name": name, "arguments": arguments}))
                .await;
            assert_tool_answer(name, &arguments, &message);
        }
        let unknown = mcp
            .request("tools/call", json!({"name": "nope", "arguments": {}}))
            .await;
        assert!(unknown.get("error").is_some(), "{unknown}");
        assert_app_alive();
    });
}

#[test]
fn mcp_rejects_broken_sessions_and_foreign_hosts() {
    let server = server();
    runtime().block_on(async {
        let client = client();
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let status = |response: reqwest::Response| response.status().as_u16();

        // DNS rebinding: a request naming another host is refused (rmcp `allowed_hosts`).
        let foreign = client
            .post(&server.mcp)
            .bearer_auth(fuzz::SERVED_TOKEN)
            .header("Host", "evil.example")
            .header("Accept", "application/json, text/event-stream")
            .json(&call)
            .send()
            .await
            .unwrap();
        assert_eq!(status(foreign), 403);

        // No session, a made-up session, garbage framing, a huge body: 4xx, never a crash.
        let accept = "application/json, text/event-stream";
        let no_session = client
            .post(&server.mcp)
            .bearer_auth(fuzz::SERVED_TOKEN)
            .header("Accept", accept)
            .json(&call)
            .send()
            .await
            .unwrap();
        assert!((400..500).contains(&status(no_session)));
        let bogus = client
            .post(&server.mcp)
            .bearer_auth(fuzz::SERVED_TOKEN)
            .header("Accept", accept)
            .header("Mcp-Session-Id", "not-a-session")
            .json(&call)
            .send()
            .await
            .unwrap();
        assert!((400..500).contains(&status(bogus)));
        for body in [
            b"{".to_vec(),
            bytes(3, 2048),
            vec![b'['; 50_000],
            vec![b' '; 4 << 20],
        ] {
            let response = client
                .post(&server.mcp)
                .bearer_auth(fuzz::SERVED_TOKEN)
                .header("Accept", accept)
                .header("Content-Type", "application/json")
                .body(body)
                .send()
                .await
                .expect("an answer");
            assert!((400..500).contains(&status(response)));
        }

        // A real session still works afterwards.
        let mut mcp = Mcp::connect().await;
        assert_eq!(mcp.tools().await.len(), CORE_TOOLS);
    });
}

/// The text block of a successful tool call, parsed as JSON when it is JSON.
async fn tool(mcp: &mut Mcp, name: &str, arguments: Value) -> Value {
    let message = mcp
        .request("tools/call", json!({"name": name, "arguments": arguments}))
        .await;
    let result = &message["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "{name} {arguments}: {message}"
    );
    let text = result["content"][0]["text"].as_str().expect("a text block");
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// Each tool does what its description says, checked against the served app's own state
/// (its methods, called in-process). The other network tests only check that tools answer well-formed; this one checks
/// they answer *correctly*. The first mutation run of `mcp.rs` found every tool handler could
/// be replaced by `Ok(Default::default())` without a test failing. A private server: the
/// other tests send random input to the shared one concurrently.
#[test]
fn mcp_tools_do_what_they_say() {
    let server = start_server();
    runtime().block_on(async {
        let mut mcp = Mcp::connect_to(&server.mcp).await;
        let call = |method: &'static str, params: Value| {
            let answer = server.app.call(method, params).unwrap();
            async move { answer }
        };

        // Tool groups: unlisted tools answer by name; enable_tools lists them and says so once.
        assert_eq!(mcp.tools().await.len(), CORE_TOOLS);
        let status = tool(&mut mcp, "time_control", json!({"action": "status"})).await;
        assert_eq!(status["paused"], json!(false), "callable unlisted: {status}");
        let enabled = tool(&mut mcp, "enable_tools", json!({"groups": ["time"]})).await;
        assert_eq!(enabled["added"], json!(["time_control", "step_frames"]), "{enabled}");
        let again = tool(&mut mcp, "enable_tools", json!({"groups": ["time"]})).await;
        assert_eq!(again["added"], json!([]), "{again}");
        assert_eq!(mcp.tools().await.len(), CORE_TOOLS + 2);
        // A caller's mistake is a tool result with isError (ADR 0024), its message saying what
        // to change — not a protocol error the agent's client may hide.
        let bad = mcp.request("tools/call", json!({"name": "enable_tools", "arguments": {"groups": ["nope"]}})).await;
        assert_eq!(bad["result"]["isError"], json!(true), "{bad}");
        assert_eq!(mcp.all_tools().await.len(), BUILTIN_TOOLS);
        // A schema as served: no `$schema`, no integer formats.
        let listed = serde_json::to_string(&mcp.tools().await).unwrap();
        assert!(!listed.contains("$schema") && !listed.contains("uint32"), "compacted schemas");

        // The served app passes no capture layer to LogPlugin: logs says how to turn it on.
        let logs = mcp.request("tools/call", json!({"name": "logs", "arguments": {}})).await;
        assert_eq!(logs["result"]["isError"], json!(true), "{logs}");
        assert!(logs["result"]["content"][0]["text"].as_str().unwrap().contains("log_capture_layer"), "{logs}");

        let info = tool(&mut mcp, "client_info", json!({})).await;
        assert_eq!(info["no_render"], json!(true), "{info}");
        assert_eq!(info["app_name"], json!("served_app"), "{info}");
        assert_eq!(
            (&info["harness"], &info["harness_version"]),
            (&json!("bevy_mcp_harness"), &json!(bevy_mcp_harness::HARNESS_VERSION)),
            "{info}"
        );

        // annotate (render-less is fine: it draws on a file): a capture and its sidecar in the
        // screenshots dir, an anchored box, the drawn file and the image shown back.
        let dir = std::path::PathBuf::from(info["screenshots_dir"].as_str().unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        let capture = dir.join("5-annotate.png");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(40, 30).write_to(&mut png, image::ImageFormat::Png).unwrap();
        std::fs::write(&capture, png.into_inner()).unwrap();
        let sidecar = json!({"entities": [{"entity": 3, "name": "crate", "bounding_box": [4, 5, 6, 7]}]});
        std::fs::write(capture.with_extension("json"), sidecar.to_string()).unwrap();
        let svg = "<rect x='{{e:crate.x}}' y='{{e:crate.y}}' width='{{e:crate.w}}' height='{{e:crate.h}}' fill='white'/>";
        let annotated = mcp
            .request("tools/call", json!({"name": "annotate", "arguments": {"svg": svg, "path": capture}}))
            .await;
        let content = &annotated["result"]["content"];
        assert_eq!(content[1]["type"], json!("image"), "{annotated}");
        let meta: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!((meta["anchors"].clone(), meta["size"].clone()), (json!(4), json!([40, 30])), "{meta}");
        let drawn = image::open(dir.join("5-annotate-annotated.png")).unwrap().to_rgb8();
        assert_eq!((drawn.get_pixel(4, 5).0, drawn.get_pixel(9, 11).0), ([255; 3], [255; 3]));
        assert_eq!((drawn.get_pixel(3, 5).0, drawn.get_pixel(10, 12).0), ([0; 3], [0; 3]));
        let refused = mcp
            .request("tools/call", json!({"name": "annotate", "arguments": {"svg": "<use href='#a'/>", "path": capture}}))
            .await;
        assert_eq!(refused["result"]["isError"], json!(true), "{refused}");
        // A misspelt argument is a caller mistake, not silently dropped: `debug_view` (the BRP
        // name) on the MCP screenshot tool, whose argument is `debug_views`.
        let misspelt = mcp
            .request("tools/call", json!({"name": "screenshot", "arguments": {"debug_view": "physics"}}))
            .await;
        assert_eq!(misspelt["result"]["isError"], json!(true), "{misspelt}");
        assert!(misspelt["result"]["content"][0]["text"].as_str().unwrap().contains("did you mean `debug_views`?"), "{misspelt}");
        let extra = mcp.request("tools/call", json!({"name": "utc_now", "arguments": {"tz": "UTC"}})).await;
        assert_eq!(extra["result"]["isError"], json!(true), "{extra}");
        // utc_now: the clock, three ways that agree; {{utc}} writes it into an overlay.
        let clock = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let before = clock();
        let now = tool(&mut mcp, "utc_now", json!({})).await;
        let secs = now["unix_secs"].as_u64().unwrap_or_else(|| panic!("{now}"));
        assert!((before..=clock()).contains(&secs), "{now}");
        assert_eq!(now["utc"], json!(fuzz::format_utc(secs).replace(" UTC", &format!(":{:02} UTC", secs % 60))), "{now}");
        let iso = now["iso8601"].as_str().unwrap();
        assert_eq!(iso.replace('T', " ").replace('Z', " UTC"), now["utc"].as_str().unwrap(), "{now}");
        let stamped = mcp
            .request("tools/call", json!({"name": "annotate", "arguments": {"svg": "<text x='1' y='12' font-size='10'>{{utc}}</text>", "path": capture, "label": "stamp"}}))
            .await;
        assert_eq!(stamped["result"]["content"][1]["type"], json!("image"), "{stamped}");
        let svg_drawn = std::fs::read_to_string(dir.join("5-annotate-stamp.svg")).unwrap();
        assert!(svg_drawn.contains(&iso[..4]) && svg_drawn.contains(" UTC</text>"), "{svg_drawn}");
        // `stamp` alone: the harness draws the plate in the asked corner with the time and
        // version; on a white capture its pixels are dark, the opposite corner untouched.
        let plate_capture = dir.join("6-plate.png");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(640, 120, image::Rgb([255; 3])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        std::fs::write(&plate_capture, png.into_inner()).unwrap();
        let stamp = json!({"model": "Test <Model>", "commit": "abcdef12", "corner": "bottom-left"});
        let plated = mcp
            .request("tools/call", json!({"name": "annotate", "arguments": {"stamp": stamp, "path": plate_capture}}))
            .await;
        let meta: Value = serde_json::from_str(plated["result"]["content"][0]["text"].as_str().unwrap()).unwrap_or_else(|_| panic!("{plated}"));
        assert!(meta.get("warnings").is_none_or(|w| w.as_array().is_some_and(Vec::is_empty)), "{meta}");
        let plate_svg = std::fs::read_to_string(dir.join("6-plate-annotated.svg")).unwrap();
        assert!(
            plate_svg.contains(">served_app at abcdef12 · frame ") && plate_svg.contains(" · +"),
            "{plate_svg}"
        );
        assert!(plate_svg.contains(">annotated by Test &lt;Model&gt;<"), "{plate_svg}");
        assert!(plate_svg.contains(&format!("bevy_mcp_harness {}", bevy_mcp_harness::HARNESS_VERSION.replace('<', "&lt;").replace('>', "&gt;"))), "{plate_svg}");
        let plate_drawn = image::open(dir.join("6-plate-annotated.png")).unwrap().to_rgb8();
        assert!(plate_drawn.get_pixel(18, 120 - 18).0[0] < 100, "the plate, bottom-left");
        assert_eq!(plate_drawn.get_pixel(630, 10).0, [255; 3], "top-right untouched");
        let nothing = mcp
            .request("tools/call", json!({"name": "annotate", "arguments": {"path": plate_capture}}))
            .await;
        assert!(nothing.to_string().contains("nothing to draw"), "{nothing}");
        assert_eq!(server.mcp, format!("http://127.0.0.1:{}/mcp", info["mcp_port"]));
        assert_eq!(
            tool(&mut mcp, "game_state", json!({})).await,
            json!({"play_presses": 0, "w_held_secs": 0.0})
        );

        let cameras = tool(&mut mcp, "cameras", json!({})).await;
        let scene_camera = cameras["cameras"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == json!("fuzz_camera"))
            .unwrap_or_else(|| panic!("the scene camera is listed: {cameras}"))["entity"]
            .clone();
        let on_screen = tool(&mut mcp, "entities_on_screen", json!({})).await;
        assert_eq!(on_screen["camera_entity"], scene_camera, "the default is the scene camera");
        // The cube at the origin the camera looks at projects to the frame's center. (Render-
        // less: this needs the harness's frustum update, or culling drops the cube at random.)
        let cube = on_screen["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == json!("fuzz_cube"))
            .unwrap_or_else(|| panic!("the cube is on screen: {on_screen}"));
        let center: Vec<f64> = serde_json::from_value(cube["center"].clone()).unwrap();
        assert!((center[0] - 640.0).abs() < 2.0 && (center[1] - 400.0).abs() < 2.0, "{cube}");
        assert_eq!(on_screen["viewport"], json!([0, 0, 1280, 800]), "{on_screen}");
        // Already centered: aim_at moves nothing.
        let aimed = tool(&mut mcp, "aim_at", json!({"name": "fuzz_cube"})).await;
        assert_eq!((aimed["centered"].clone(), aimed["moves"].clone()), (json!(true), json!(0)), "{aimed}");
        // The UI (a full-screen root, the Play button) covers the cube for picking:
        // click_entity refuses, naming what is in front (skipping the check: below).
        let refused = mcp.request("tools/call", json!({"name": "click_entity", "arguments": {"name": "fuzz_cube"}})).await;
        assert_eq!(refused["result"]["isError"], json!(true), "{refused}");
        let why = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(why.contains("covers it") && why.contains("\"Play\""), "{refused}");
        let missing = mcp.request("tools/call", json!({"name": "click_entity", "arguments": {"name": "nothing_named_this"}})).await;
        assert!(missing["result"]["content"][0]["text"].as_str().unwrap().contains("not on screen"), "{missing}");

        assert_eq!(
            mcp.server_info,
            json!({"name": "bevy_mcp_harness", "version": bevy_mcp_harness::HARNESS_VERSION}),
            "the server names itself, not rmcp"
        );
        assert!(
            mcp.instructions.contains("read_guide") && mcp.instructions.contains("click_node"),
            "the server's instructions name the tools: {}",
            mcp.instructions
        );
        let filtered = tool(&mut mcp, "ui_tree", json!({"text_contains": "quit", "refresh": true})).await;
        assert_eq!(filtered["nodes"], json!([]), "the text filter reaches game/ui: {filtered}");
        for bad_crop in [json!([0, 0, -1, 1]), json!([0, 0, 1])] {
            let shot = mcp
                .request("tools/call", json!({"name": "screenshot", "arguments": {"crop": bad_crop}}))
                .await;
            assert_eq!(shot["result"]["isError"], json!(true), "crop {bad_crop}: {shot}");
        }
        let ui = tool(&mut mcp, "ui_tree", json!({"clickable_only": true, "refresh": true})).await;
        assert_eq!(ui["nodes"][0]["text"], json!("Play"), "{ui}");
        let again = tool(&mut mcp, "ui_tree", json!({"clickable_only": true})).await;
        assert_eq!(again["unchanged"], json!(true), "{again}");
        // Another session has seen nothing yet: its first read is the full dump.
        let mut other = Mcp::connect_to(&server.mcp).await;
        let first = tool(&mut other, "ui_tree", json!({"clickable_only": true})).await;
        assert_eq!(first["nodes"][0]["text"], json!("Play"), "per-session state: {first}");

        let guide = tool(&mut mcp, "read_guide", json!({"guide": "playtest", "section": "6"})).await;
        assert!(guide.as_str().unwrap().starts_with("## 6. Screenshots"));
        // plan_check speaks tools: a precondition, a misspelt tool, arguments against the
        // schema, a tool this session hasn't listed (none of it in BRP names).
        let plan = tool(
            &mut mcp,
            "plan_check",
            json!({"calls": [
                "screenshot",
                {"tool": "clik_node", "arguments": {}},
                {"tool": "click_node", "arguments": {"text": "Play", "entity": true}},
                {"tool": "ui_tree", "arguments": {"clickable_only": true}},
                {"tool": "type_text", "arguments": {}},
                {"tool": "type_text"},
                "type_text",
            ]}),
        )
        .await;
        assert_eq!(plan["all_ok"], json!(false), "{plan}");
        let problems = |index: usize| plan["calls"][index]["problems"].to_string();
        assert!(problems(0).contains("no_render"), "no_render can't capture: {plan}");
        assert!(problems(1).contains("did you mean `click_node`?"), "{plan}");
        assert!(problems(2).contains("did you mean `text_contains`?") && problems(2).contains("`entity` is boolean"), "{plan}");
        assert_eq!(plan["calls"][3]["ok"], json!(true), "{plan}");
        assert!(problems(4).contains("missing required argument `text`"), "{plan}");
        assert!(problems(5).contains("missing required argument `text`"), "object call with omitted arguments validates required args: {plan}");
        assert_eq!(plan["calls"][6]["ok"], json!(true), "bare string checks existence+precondition only: {plan}");
        assert!(!plan.to_string().contains("game/"), "no method names: {plan}");
        // An execution failure is a tool error the agent can read, not an opaque protocol error.
        let shot = mcp.request("tools/call", json!({"name": "screenshot", "arguments": {}})).await;
        assert_eq!(shot["result"]["isError"], json!(true), "{shot}");
        assert!(shot["result"]["content"][0]["text"].as_str().unwrap().contains("no_render"), "{shot}");

        // Input tools reach the app: a reset over BRP reports what they left held.
        tool(&mut mcp, "keyboard_input", json!({"key": "KeyW", "pressed": true})).await;
        tool(&mut mcp, "gamepad_input", json!({"input": "button", "button": "South", "pressed": true})).await;
        let sequence = tool(
            &mut mcp,
            "input_sequence",
            json!({"steps": [{"keyboard": {"key": "KeyA", "pressed": true}}, {"ticks": 3}]}),
        )
        .await;
        assert_eq!(sequence["steps_executed"], json!(2), "{sequence}");
        assert_eq!(call("game/keyboard", json!({"reset": true})).await["released"], json!(2));
        assert_eq!(call("game/gamepad", json!({"input": "reset"})).await["released"], json!(1));

        // Turn-based `input_sequence`: resumes if paused, runs steps, re-pauses, and returns
        // post-turn `state` and `observed` entities in one call.
        tool(&mut mcp, "time_control", json!({"action": "pause"})).await;
        let turn = tool(
            &mut mcp,
            "input_sequence",
            json!({
                "steps": [{"keyboard": {"key": "KeyB", "tap": true}}, {"ticks": 3}],
                "pause_after": true,
                "observe": {"name_contains": "fuzz_cube", "values": ["Transform"]},
            }),
        )
        .await;
        assert_eq!(turn["steps_executed"], json!(2), "{turn}");
        assert_eq!(turn["paused"], json!(true), "{turn}");
        assert!(turn["state"].is_object(), "{turn}");
        assert_eq!(turn["observed"]["total"], json!(1), "{turn}");
        assert!(
            turn["observed"]["entities"][0]["values"]["Transform"].is_object(),
            "{turn}"
        );
        assert_eq!(
            tool(&mut mcp, "time_control", json!({"action": "status"})).await["paused"],
            json!(true)
        );
        tool(&mut mcp, "time_control", json!({"action": "resume"})).await;

        let moved = tool(&mut mcp, "mouse_input", json!({"input": "move_to", "x": 10, "y": 20})).await;
        assert_eq!((moved["x"].as_f64(), moved["y"].as_f64()), (Some(10.0), Some(20.0)));

        // click_node hovers and clicks the button; the post-click dump shows the hover.
        let click = tool(&mut mcp, "click_node", json!({"rect": [560, 360, 160, 80]})).await;
        let button = click["node"]["entity"].clone();
        assert_eq!(click["node"]["text"], json!("Play"), "{click}");
        assert!(
            click["post_ui"]["hovered_entities"].as_array().unwrap().contains(&button),
            "{click}"
        );
        // The game saw the click the classic way — `Changed<Interaction>` reading `Pressed` —
        // exactly once, though the button was held across several frames.
        let state = tool(&mut mcp, "game_state", json!({})).await;
        assert_eq!(state["play_presses"], json!(1), "{state}");
        // Skipping the hover check clicks the cube's projected center — where the Play button
        // is drawn, so the game counts a second press.
        let clicked = tool(&mut mcp, "click_entity", json!({"name": "fuzz_cube", "skip_hover_check": true})).await;
        assert_eq!(clicked["at"], json!([640.0, 400.0]), "{clicked}");
        assert_eq!(clicked["state"]["play_presses"], json!(2), "{clicked}");
        // click_node at a point of the node, then waiting for the state it causes, in one call.
        let clicked = tool(
            &mut mcp,
            "click_node",
            json!({"text_contains": "play", "at": [0.1, 0.9],
                   "wait_for": {"source": "game_state", "path": "play_presses", "equals": 3}}),
        )
        .await;
        assert_eq!(clicked["at"], json!([576.0, 432.0]), "{clicked}");
        assert_eq!(clicked["waited"]["met"], json!(true), "{clicked}");
        // A bad wait is refused before anything is pressed.
        let refused = mcp
            .request("tools/call", json!({"name": "click_node", "arguments": {"text_contains": "play", "wait_for": {"source": "world"}}}))
            .await;
        assert_eq!(refused["result"]["isError"], json!(true), "{refused}");
        assert_eq!(tool(&mut mcp, "game_state", json!({})).await["play_presses"], json!(3));
        // A tap answers once its key is up again: nothing is left held.
        let tapped = tool(&mut mcp, "keyboard_input", json!({"key": "KeyW", "tap": true, "hold_frames": 5})).await;
        assert_eq!(tapped["tap"]["hold_frames"], json!(5), "{tapped}");
        assert_eq!(call("game/keyboard", json!({"reset": true})).await["released"], json!(0));
        let near = mcp.request("tools/call", json!({"name": "keyboard_input", "arguments": {"key": "Esc", "tap": true}})).await;
        assert!(near["result"]["content"][0]["text"].as_str().unwrap().contains("did you mean `Escape`?"), "{near}");
        // review_0005 E10: tap/hold_frames are rejected on non-button gamepad inputs and keyboard reset.
        let bad_pad = mcp.request("tools/call", json!({"name": "gamepad_input", "arguments": {"input": "axis", "axis": "LeftStickX", "value": 0.5, "tap": true}})).await;
        assert_eq!(bad_pad["result"]["isError"], json!(true), "{bad_pad}");
        assert!(bad_pad["result"]["content"][0]["text"].as_str().unwrap().contains("tap"), "{bad_pad}");
        let bad_key_reset = mcp.request("tools/call", json!({"name": "keyboard_input", "arguments": {"reset": true, "tap": true}})).await;
        assert_eq!(bad_key_reset["result"]["isError"], json!(true), "{bad_key_reset}");

        // World access by short names: find (including inline `values`), inspect (reading only: no tool writes the world).
        let found = tool(&mut mcp, "find_entities", json!({"name_contains": "FUZZ_CUBE", "with": ["Transform"], "values": ["Transform"]})).await;
        assert_eq!(found["total"], json!(1), "{found}");
        assert_eq!(found["entities"][0]["values"]["Transform"]["translation"], json!([0.0, 0.0, 0.0]), "{found}");
        let cube = found["entities"][0]["entity"].clone();
        // `screenshot` refuses camera + view together before touching the world.
        let both_cam_view = mcp
            .request("tools/call", json!({"name": "screenshot", "arguments": {"camera": cube, "view": {"position": [0, 2, 5], "look_at": [0, 0, 0]}}}))
            .await;
        assert_eq!(both_cam_view["result"]["isError"], json!(true), "{both_cam_view}");
        assert!(both_cam_view["result"]["content"][0]["text"].as_str().unwrap().contains("not both"), "{both_cam_view}");
        let inspected = tool(&mut mcp, "inspect", json!({"entity": cube, "components": ["Transform"]})).await;
        assert_eq!(inspected["components"]["Transform"]["translation"], json!([0.0, 0.0, 0.0]), "{inspected}");
        let gone = mcp.request("tools/call", json!({"name": "set_value", "arguments": {}})).await;
        assert!(gone["error"].is_object() || gone["result"]["isError"] == json!(true), "{gone}");
        let unknown = mcp
            .request("tools/call", json!({"name": "inspect", "arguments": {"entity": cube, "components": ["NoSuchThing"]}}))
            .await;
        assert_eq!(unknown["result"]["isError"], json!(true), "{unknown}");
        // review_0005 E11: missing-component error uses `entity_label` (`bits (NvG)`).
        let absent = mcp
            .request("tools/call", json!({"name": "inspect", "arguments": {"entity": cube, "components": ["Node"]}}))
            .await;
        assert_eq!(absent["result"]["isError"], json!(true), "{absent}");
        let absent_text = absent["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            absent_text.contains(&cube.to_string()) && absent_text.contains('v'),
            "expected entity_label with bits and NvG: {absent_text}"
        );
        let clock = tool(&mut mcp, "inspect", json!({"resource": "Time<Virtual>"})).await;
        assert!(clock["value"]["context"].is_object(), "{clock}");
        let x = tool(&mut mcp, "inspect", json!({"entity": cube, "components": ["Transform"], "path": ".translation.x"})).await;
        assert_eq!(x["value"], json!(0.0), "{x}");
        let paused = tool(&mut mcp, "inspect", json!({"resource": "Time<Virtual>", "path": ".context.paused"})).await;
        assert_eq!(paused["value"], json!(false), "{paused}");

        // Typing: every key it pressed is released again.
        let typed = tool(&mut mcp, "type_text", json!({"text": "Hi, 7!"})).await;
        assert_eq!(typed["typed"], json!(6), "{typed}");
        assert_eq!(call("game/keyboard", json!({"reset": true})).await["released"], json!(0));

        // The clock: paused, held keys move nothing; a step advances exactly N frames of
        // frame_ms each, with the held key down for exactly those frames.
        let paused = tool(&mut mcp, "time_control", json!({"action": "pause"})).await;
        assert_eq!(paused["paused"], json!(true), "{paused}");
        let held_before = tool(&mut mcp, "game_state", json!({})).await["w_held_secs"].as_f64().unwrap();
        tool(&mut mcp, "keyboard_input", json!({"key": "KeyW"})).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        tool(&mut mcp, "keyboard_input", json!({"key": "KeyW", "pressed": false})).await;
        let state = tool(&mut mcp, "game_state", json!({})).await;
        assert_eq!(state["w_held_secs"].as_f64(), Some(held_before), "paused: no game time passes: {state}");
        // review_0005 E02: tapping while virtual time is paused waits on `updates`, not `frame`,
        // so it completes in a few frames instead of stalling for the 2 s timeout.
        let tap_started = std::time::Instant::now();
        let paused_tap = tool(&mut mcp, "keyboard_input", json!({"key": "KeyW", "tap": true, "hold_frames": 2})).await;
        assert!(
            tap_started.elapsed() < Duration::from_secs(1),
            "paused tap stalled for {:?}: {paused_tap}",
            tap_started.elapsed()
        );
        assert_eq!(call("game/keyboard", json!({"reset": true})).await["released"], json!(0));
        let before = tool(&mut mcp, "time_control", json!({"action": "status"})).await;
        let stepped = tool(&mut mcp, "step_frames", json!({"frames": 30, "frame_ms": 10, "hold_keys": ["KeyW"]})).await;
        assert_eq!(stepped["time"]["paused"], json!(true), "{stepped}");
        let advanced = stepped["time"]["elapsed_secs"].as_f64().unwrap() - before["elapsed_secs"].as_f64().unwrap();
        assert!((advanced - 0.3).abs() < 1e-6, "30 frames of 10 ms: {advanced}");
        let held = stepped["state"]["w_held_secs"].as_f64().unwrap() - held_before;
        assert!((held - 0.3).abs() < 1e-6, "W held for exactly the stepped frames: {stepped}");
        assert!(stepped["time"]["frame"].as_u64().unwrap() >= before["frame"].as_u64().unwrap() + 30);
        // A frame-indexed script: W down on frame 0, up on frame 5 — held for exactly 5 of the
        // 10 frames; a recorded value has one reading before the step and one per frame.
        let before = tool(&mut mcp, "game_state", json!({})).await["w_held_secs"].as_f64().unwrap();
        let scripted = tool(&mut mcp, "step_frames", json!({
            "frames": 10, "frame_ms": 10,
            "inputs": [{"frame": 0, "keyboard": {"key": "KeyW"}}, {"frame": 5, "keyboard": {"key": "KeyW", "pressed": false}}],
            "record": [{"entity": cube, "component": "Transform", "path": ".translation.x"}],
        })).await;
        let held = scripted["state"]["w_held_secs"].as_f64().unwrap() - before;
        assert!((held - 0.05).abs() < 1e-6, "W held frames 0..5: {scripted}");
        assert_eq!(scripted["recorded"][0]["values"], json!(vec![0.0; 11]), "{scripted}");
        assert_eq!(scripted["stopped_by"], json!("frames"), "{scripted}");
        let until = tool(&mut mcp, "step_frames", json!({
            "frames": 50, "until": {"entity": cube, "component": "Transform", "path": ".translation.x", "op": "gte", "value": 0.0},
        })).await;
        assert_eq!((until["stopped_by"].clone(), until["stepped"].clone()), (json!("until"), json!(1)), "{until}");
        let typo = mcp.request("tools/call", json!({"name": "step_frames", "arguments": {
            "inputs": [{"frame": 0, "keyboard": {"key": "KeyQQ"}}],
        }})).await;
        assert_eq!(typo["result"]["isError"], json!(true), "a bad script entry fails the step: {typo}");
        let waited = tool(&mut mcp, "wait_until", json!({
            "source": "world", "entity": cube, "component": "Transform", "path": ".translation.x",
            "op": "gt", "equals": 100, "max_frames": 6,
        })).await;
        assert_eq!((waited["met"].clone(), waited["frames"].clone()), (json!(false), json!(6)), "{waited}");
        let world_met = tool(&mut mcp, "wait_until", json!({
            "source": "world", "entity": cube, "component": "Transform", "path": ".translation.x", "equals": 0.0,
        })).await;
        assert_eq!(world_met["met"], json!(true), "{world_met}");

        let resumed = tool(&mut mcp, "time_control", json!({"action": "resume"})).await;
        assert_eq!(resumed["paused"], json!(false), "{resumed}");

        let met = tool(&mut mcp, "wait_until", json!({"source": "game_ui", "text_contains": "PLAY"})).await;
        assert_eq!(met["met"], json!(true), "{met}");
        let unmet = tool(
            &mut mcp,
            "wait_until",
            json!({"source": "game_state", "path": "hp", "equals": 3, "timeout_ms": 300, "interval_ms": 50}),
        )
        .await;
        assert_eq!(unmet["met"], json!(false), "{unmet}");
        assert!(unmet["attempts"].as_u64().unwrap() >= 2, "it polled: {unmet}");
        assert!(unmet["elapsed_ms"].as_u64().unwrap() >= 300, "it waited: {unmet}");

        let assert_ui = |needle: &str| json!({"expectations": [
            {"source": "game_ui", "text_contains": needle},
            {"source": "game_state", "op": "exists"},
        ]});
        let pass = tool(&mut mcp, "game_assert", assert_ui("play")).await;
        assert_eq!((pass["passed"].clone(), pass["passed_count"].clone()), (json!(true), json!(2)));
        // Again, unchanged UI: game_assert reads the full dump, not an `unchanged` stub.
        let pass = tool(&mut mcp, "game_assert", assert_ui("play")).await;
        assert_eq!(pass["passed"], json!(true), "{pass}");
        assert!(pass["payloads"]["game_ui"]["nodes"].is_array() && pass["payloads"]["game_state"].is_object());
        let fail = tool(&mut mcp, "game_assert", assert_ui("quit")).await;
        assert_eq!((fail["passed"].clone(), fail["failed_count"].clone()), (json!(false), json!(1)));
    });
}

/// A session that hasn't said who it is gets nothing but `identify`: every call in a run's
/// record names the model and the agent harness that made it.
#[test]
fn a_session_identifies_itself_before_any_other_call() {
    let _server = server();
    runtime().block_on(async {
        let mut mcp = Mcp::connect_unidentified().await;
        let refused = mcp
            .request(
                "tools/call",
                json!({"name": "client_info", "arguments": {}}),
            )
            .await;
        assert_eq!(refused["result"]["isError"], json!(true), "{refused}");
        assert!(refused.to_string().contains("identify"), "{refused}");
        let bad = mcp
            .request(
                "tools/call",
                json!({"name": "identify", "arguments": {"model": "", "harness": "x"}}),
            )
            .await;
        assert_eq!(
            bad["result"]["isError"],
            json!(true),
            "an empty model is refused: {bad}"
        );
        let identified = mcp
            .request(
                "tools/call",
                json!({"name": "identify", "arguments": {
                    "model": "claude-opus-5-5", "harness": "Claude Code", "label": "tester-a",
                }}),
            )
            .await;
        assert_eq!(
            identified["result"]["isError"],
            json!(false),
            "{identified}"
        );
        let info = mcp
            .request(
                "tools/call",
                json!({"name": "client_info", "arguments": {}}),
            )
            .await;
        assert_eq!(info["result"]["isError"], json!(false), "{info}");
    });
}

/// `exit_game` ends the app through `AppExit`: the answer arrives first, then the app stops
/// answering, and its `run.json` records the end (review_0004 D03: a killed game's stayed
/// unfinished). A private server: this one ends.
#[test]
fn exit_game_ends_the_run_cleanly() {
    let server = start_server();
    let run_dir = runtime().block_on(async {
        let mut mcp = Mcp::connect_to(&server.mcp).await;
        let info = tool(&mut mcp, "client_info", json!({})).await;
        let exiting = tool(&mut mcp, "exit_game", json!({"code": 4})).await;
        assert_eq!(
            (exiting["exiting"].clone(), exiting["code"].clone()),
            (json!(true), json!(4)),
            "{exiting}"
        );
        assert_eq!(exiting["run_dir"], info["run_dir"], "{exiting}");
        std::path::PathBuf::from(info["run_dir"].as_str().unwrap())
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let record = loop {
        let record: Value = std::fs::read_to_string(run_dir.join("run.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if !record["ended_utc"].is_null() {
            break record;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "run.json never got its end: {record}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(record["exit"], json!("error 4"), "{record}");
    assert_eq!(record["kind"], json!("agent, headless"), "{record}");
    assert_eq!(
        record["participants"]["agents"][0]["calls"],
        json!(3),
        "{record}"
    );
    assert!(
        server.app.call("game/client_info", json!({})).is_err(),
        "the app stopped"
    );
}
