//! The agent/QA tool API — a localhost tool surface on a Bevy app so LLM agents can inspect
//! game state, capture screenshots, and drive input for automated QA/playtesting. Ported from
//! PROTOTYPE_19's `dev/tool_api` (ADR 0009) and generalized into a reusable plugin.
//!
//! Two layers, in one process:
//!
//! 1. **The harness's methods** as the game tools, run by its own dispatch (ADR 0020): one-shot
//!    systems with `&mut World` access, once per frame after `Last`. `game/state` (an optional
//!    host-registered snapshot hook — agents work better with a small structured view than raw
//!    ECS dumps), `game/screenshot` + `game/screenshot/get` (capture via bevy's `Screenshot` →
//!    PNG on disk → base64 on poll), `game/gamepad` (injects the `RawGamepadEvent`s a
//!    controller backend sends, for a synthetic gamepad entity, so the state flows through
//!    input crates' *real* binding resolution — dead zones, shared-device ownership,
//!    per-context device selection — exactly like a human's controller), `game/keyboard`
//!    (injects `KeyboardInput` messages, so `ButtonInput<KeyCode>` including `just_pressed`
//!    comes from bevy's own system), and `game/mouse` (injects `MouseButtonInput`/
//!    `MouseMotion`/`MouseWheel` messages, and drives `bevy_picking`'s own `PointerInput`
//!    pipeline for cursor position and UI clicks — see `game/mouse`'s doc comment: bevy's
//!    input systems clear or overwrite the input resources every frame, so they can't be
//!    written directly). `game/ui` is the vision aid that pairs with all of this: an
//!    accessibility-tree dump of labeled rects + text in screenshot pixel space, so the model
//!    reads rows instead of OCR-ing pixels.
//! 2. **An in-process MCP server** (`rmcp`, Streamable HTTP with sessions on
//!    `127.0.0.1:15710`, a bearer token required) whose tools send requests to those methods
//!    over an in-process channel — the MCP layer owns only the protocol surface (tool listing
//!    and schemas), never the `World` (the handlers are async and run outside Bevy's world).
//!    `read_guide` serves the agent guides bundled into the binary at compile time — an agent
//!    connected to the MCP server can read the playtesting playbook with zero setup.
//!
//! The harness adds no BRP (`bevy_remote`) listener and puts nothing on one: a host that adds
//! bevy's `RemotePlugin`/`RemoteHttpPlugin` itself gets bevy's built-ins and its own methods.
//!
//! **Never enable this in player-facing builds**: it is a debug/QA tool surface — localhost
//! bind only.
//!
//! # Extending with game-specific tools
//!
//! Two independent extension points, both available to the host app at any time (before or
//! after the plugin is added, in any plugin's `build`):
//!
//! 1. **Custom methods** — `register_game_method` adds a system to the harness's dispatch.
//!    Handlers run in the main world with `&mut World` access, so they can read game state
//!    directly:
//!
//!    ```no_run
//!    # use bevy::prelude::*;
//!    # use bevy_mcp_harness::register_game_method;
//!    # #[derive(Component)] struct Health { current: f32 }
//!    # fn my_game_state(_: In<Option<serde_json::Value>>, world: &mut World) -> bevy_mcp_harness::MethodResult {
//!    #     Ok(serde_json::json!({}).into())
//!    # }
//!    fn register_my_methods(app: &mut App) {
//!        register_game_method(app, "game/my_state", my_game_state);
//!    }
//!    ```
//!
//!    Methods can declare a **precondition** (`register_game_method_with_precondition`) — a
//!    `&World` (+ intended params) check surfaced by the `{prefix}/plan_check` pre-flight
//!    method and its MCP `plan_check` tool, so an agent can verify a multi-step sequence
//!    would pass before sending it:
//!
//!    ```no_run
//!    # use bevy::prelude::*;
//!    # use bevy_mcp_harness::{register_game_method_with_precondition, PreconditionFn};
//!    # let mut app = App::new();
//!    # fn my_game_state(_: In<Option<serde_json::Value>>, world: &mut World) -> bevy_mcp_harness::MethodResult {
//!    #     Ok(serde_json::json!({}).into())
//!    # }
//!    # fn in_lobby(world: &World, _params: Option<&serde_json::Value>) -> Result<(), String> {
//!    #     Ok(())
//!    # }
//!    register_game_method_with_precondition(
//!        &mut app,
//!        "game/my_state",
//!        Some(std::sync::Arc::new(in_lobby) as PreconditionFn),
//!        my_game_state,
//!    );
//!    ```
//!
//! 2. **Custom MCP tools** — pass [`HarnessTool`]s via [`McpHarnessConfig::extra_tools`]. The
//!    callback runs on the MCP server thread with parsed arguments and a [`HarnessClient`]; the
//!    conventional shape calls a custom method like the one above:
//!
//!    ```no_run
//!    # use bevy::prelude::*;
//!    # use bevy_mcp_harness::{BevyMcpHarnessPlugin, HarnessClient, HarnessTool, McpHarnessConfig};
//!    # #[derive(serde::Deserialize, schemars::JsonSchema)]
//!    # struct MyToolArgs { detailed: bool }
//!    # fn make_tool() -> HarnessTool {
//!    HarnessTool::new(
//!        "my_state",
//!        "Game-specific state snapshot.",
//!        |client: HarnessClient, args: MyToolArgs| async move {
//!            let mut params = serde_json::json!({});
//!            if args.detailed {
//!                params["detailed"] = serde_json::json!(true);
//!            }
//!            client.call("game/my_state", params).await
//!        },
//!    )
//!    # }
//!    # let tool = make_tool();
//!    # let _ = BevyMcpHarnessPlugin { config: McpHarnessConfig {
//!    #     extra_tools: vec![tool], ..McpHarnessConfig::default() } };
//!    ```
//!
//!    (The host crate needs `serde`, `schemars`, and `serde_json` in its
//!    `[dependencies]` for the argument struct derives — the harness re-exports
//!    [`HarnessClient`] and [`HarnessTool`] itself.)
//!
//! # Usage
//!
//! ```no_run
//! use bevy::prelude::*;
//! use bevy_mcp_harness::{BevyMcpHarnessPlugin, OffscreenMode};
//!
//! App::new()
//!     .add_plugins(BevyMcpHarnessPlugin::default()) // windowed app: tool surfaces only
//!     // Headless agent host (no window): render into a 1280×800 offscreen texture instead.
//!     // .add_plugins(BevyMcpHarnessPlugin { config: McpHarnessConfig {
//!     //     offscreen: OffscreenMode::Owned(UVec2::new(1280, 800)),
//!     //     ..McpHarnessConfig::from_env() } })
//!     .run();
//! ```

#[cfg(feature = "agent")]
mod agent;
mod annotate;
mod brp;
mod build_info;
mod compare;
mod components;
mod dispatch;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzz;
mod game_frame;
mod headless;
mod ids;
mod logs;
mod mcp;
#[cfg(feature = "overlay")]
mod overlay;
#[cfg(feature = "record")]
mod record;
mod run;
mod woff2;

pub use brp::HarnessTimeEvent;
pub use build_info::GameBuild;
pub use components::{CaptureComponents, Salient};
pub use dispatch::{MethodError, MethodResult};
pub use game_frame::GameFrame;
pub use headless::{
    HarnessCaptureCamera, HeadlessUiCameraBootstrap, NoRenderMode, OffscreenRenderTarget,
};
pub use logs::log_capture_layer;
pub use mcp::{EntityId, HarnessClient, HarnessTool, McpAuth};
#[cfg(feature = "overlay")]
pub use overlay::OverlayBindings;
#[cfg(feature = "record")]
pub use record::{RecordAppExt, RecordMode, RecordSeed};

// Re-exported for hosts: useful for `HarnessTool`-adjacent code without adding a version-matched
// dep. NOTE: `#[derive(JsonSchema)]` still needs the host's own `schemars` dependency — derive
// macros expand to `schemars::` paths (see docs/agents/api-friction.md #6).
pub use schemars;
pub use serde_json;

use std::path::PathBuf;
use std::sync::Arc;

use bevy::asset::AssetApp;
use bevy::ecs::system::{IntoSystem, SystemId};
use bevy::prelude::*;

/// This build's version as the harness reports it (`game/client_info` `harness_version`, the
/// `{{harness}}` annotation anchor): the crate version when the build is that release — a
/// published package, or a checkout at its `v<version>` tag with no local changes — and
/// `<unreleased>` otherwise, e.g. `main` ahead of the last release (`build.rs`).
pub const HARNESS_VERSION: &str = env!("BEVY_MCP_HARNESS_VERSION");

/// The offscreen capture target's default size (Steam Deck 800p) for [`McpHarnessConfig`] users
/// that want the proven headless geometry.
pub const DEFAULT_OFFSCREEN_SIZE: UVec2 = UVec2::new(1280, 800);

/// The MCP surface's default port — NOT 15703, which is `bevy_remote`'s render-subapp BRP port
/// (`DEFAULT_RENDER_PORT`): a host that adds `bevy_remote`'s HTTP plugin binds it whenever
/// `bevy_render` runs, and an MCP listener there made that bind fail.
pub const DEFAULT_MCP_PORT: u16 = 15710;

/// How many ports, from the configured one, a game tries when its MCP port is taken: 15710
/// to 15725 by default. An agent looking for games probes them in order.
pub const MCP_PORT_SEARCH: u16 = 16;

/// The host-registered `game/state` snapshot: everything an agent needs to reason about *this*
/// game (app state, the player's entity/position/health, whatever matters here). Called with
/// `&mut World` from the harness's method systems; return a JSON object. Fused into
/// every `game/screenshot/get` response (and its `.json` sidecar) so a screenshot arrives with
/// its ground-truth state attached.
pub type StateSnapshotFn = Arc<dyn Fn(&mut World) -> serde_json::Value + Send + Sync>;

/// The host's clickable-UI convention for `game/ui`: return `true` when `entity` is a
/// button/interactive node under an interaction convention the harness can't know (an
/// HTML-markup UI's click hooks, say). `bevy_ui::Interaction` holders are always reported
/// clickable; this hook adds to them.
pub type ClickableFn = Arc<dyn Fn(&World, Entity) -> bool + Send + Sync>;

/// A declared precondition for a harness method, checked by `plan_check` (pre-flight) before the
/// agent burns a call on a method that would fail. `world` is the app's world; `params` is the
/// params object the agent intends to send (`None` when the call carries none) — event-shaped
/// methods key their requirements off it. `Err(reason)` is the human-readable failure the agent
/// would hit.
///
/// Declared preconditions are **advisory**: `plan_check` reports them, but calling the method
/// still runs its own checks (the handler's own errors remain the source of truth).
pub type PreconditionFn =
    Arc<dyn Fn(&World, Option<&serde_json::Value>) -> Result<(), String> + Send + Sync>;

/// Harness configuration, inserted as a resource at plugin build. `Default` is the plain
/// windowed setup (tool surfaces on the default ports, this run's files in a new folder under
/// `<cwd>/mcp_harness/runs/`); [`McpHarnessConfig::from_env`] applies the same CLI flags
/// the prototype used (`--mcp-port N`, `--no-render`).
#[derive(Resource, Clone)]
pub struct McpHarnessConfig {
    /// The MCP surface's port (default [`DEFAULT_MCP_PORT`]; `--mcp-port N` for fleet testing —
    /// several clients on one machine, each at its own port). When it is taken, the next free
    /// one of the [`MCP_PORT_SEARCH`] ports from it is bound (never 15703), unless
    /// [`mcp_port_exact`](Self::mcp_port_exact); the token file, the run folder's name,
    /// `run.json` and `client_info` carry the port actually bound.
    pub mcp_port: u16,
    /// Bind exactly [`mcp_port`](Self::mcp_port) or fail (`--mcp-port-exact`): for a launcher
    /// that assigns ports and connects to them. Default `false`: a taken port moves the game
    /// to the next free one, so a second game started without flags still gets a listener.
    pub mcp_port_exact: bool,
    /// Whether to open the MCP listener at all (default `true`). `false` (`--no-listener`)
    /// opens no port: the tools still run in-process for the overlay and the recorder (ADR
    /// 0019), and nothing outside the process can reach them — the only acceptable way to hand
    /// an overlay build to someone outside the team.
    pub mcp_listener: bool,
    /// Who may call the MCP surface (see [`McpAuth`]; default a bearer token).
    pub auth: McpAuth,
    /// This run's folder: `run.json`, `log.txt`, `captures/`, `notes.jsonl`, `recording/`.
    /// `None` (the default) = a new folder per run, `<cwd>/mcp_harness/runs/<unix ms>-<port>/`
    /// (no `-<port>` without the listener), with `runs/latest` linking to the newest on Unix.
    /// A run is one start of the game to its exit; a folder of its own keeps concurrent
    /// games (a fleet on several ports) apart too. Set it to put the run elsewhere; a folder
    /// that exists is reused as it is.
    pub run_dir: Option<PathBuf>,
    /// Where captures land — persistent, NOT consumed on read, so a human can browse
    /// everything the agent saw. `None` (the default) = the run folder's `captures/`. A
    /// directory shared by concurrent games would cross-contaminate them — game A's
    /// `game/screenshot/get` poll would return game B's capture. Outside the run folder, the
    /// run's own readers — the overlay's Runs view, notes about captures, run packs — don't see
    /// the captures (a warning at startup says so).
    pub screenshots_dir: Option<PathBuf>,
    /// Headless rendering mode (see [`OffscreenMode`]). `Windowed` = captures come from the
    /// primary window; no camera machinery, no cursor overlay.
    pub offscreen: OffscreenMode,
    /// Marker mode for render-less headless hosts: no wgpu/Vulkan at all. Screenshots return a
    /// clean error instead of waiting on a capture that can never complete, and
    /// the harness's `shim_camera_computed` feeds each camera's `Camera.computed.target_info` by
    /// hand so UI layout, `game/ui`, hover, and clicks still work. In [`OffscreenMode::
    /// HostManaged`] the harness adds the marker but not the shim — the host owns
    /// `target_info` feeding (it owns the cameras).
    pub no_render: bool,
    /// Render offscreen cameras only while a capture is in flight (default `true`; applies to
    /// [`OffscreenMode::Owned`] and [`OffscreenMode::HostManaged`] when rendering is enabled,
    /// ignored in [`OffscreenMode::Windowed`]). Between `screenshot` calls, the harness
    /// suppresses offscreen camera extraction in the render sub-app so software drivers like
    /// lavapipe spend near-zero CPU/RAM during text-only MCP turns while keeping main-world
    /// `Camera::is_active`, UI layout, picking, `entities_on_screen` and asset extraction
    /// untouched. `from_env` reads `--render-continuous` (sets `false`) and
    /// `--render-on-demand` (sets `true`, the default).
    pub render_on_demand: bool,
    /// The host's `game/state` snapshot hook — see [`StateSnapshotFn`]. `game/state` returns
    /// an empty object without one.
    pub state_snapshot: Option<StateSnapshotFn>,
    /// Optional host extension to the `game/client_info` payload, merged under a `"host"` key
    /// — game-specific mode flags (vr, headless_render, …) that the harness's generic payload
    /// can't know.
    pub client_info_host: Option<StateSnapshotFn>,
    /// Optional host hook deciding whether a UI node is clickable, for interaction conventions
    /// the harness can't know (e.g. an HTML-markup UI whose buttons carry `data-on-click`
    /// signals instead of `bevy_ui::Interaction`). Called per UI-stack entity when serving
    /// `game/ui`; a `true` return adds the `clickable` flag and subtree-text aggregation.
    /// `None` = the bevy_ui `Interaction` convention only.
    pub clickable: Option<ClickableFn>,
    /// Game-specific MCP tools served alongside the built-ins — see [`HarnessTool`]. The
    /// usual shape: a custom method registered by the host (any plugin, any time) plus an
    /// `extra_tools` entry whose callback calls it through the provided [`HarnessClient`].
    pub extra_tools: Vec<HarnessTool>,
    /// MCP tool names to hide from `tools/list` and reject on call — for hosts where some
    /// built-ins are meaningless (a headless dedicated server hides `screenshot`, `ui_tree`,
    /// and the input mocks).
    pub disabled_tools: Vec<String>,
    /// Which built-in tools `tools/list` shows a new MCP session (default
    /// [`ToolProfile::Core`]). Unlisted tools still answer calls; an agent lists more with the
    /// `enable_tools` tool.
    pub tool_profile: ToolProfile,
    /// An MCP session must call `identify` (the model it is, the agent harness running it)
    /// before any other tool, so every call in a run's record says which agent made it
    /// (default `true`). Off: calls are recorded with the client's `initialize` name only.
    pub require_identity: bool,
    /// A playtest definition (ADR 0025): the in-process agent plays it when the game starts,
    /// writes its report, transcript and usage into the run folder, and by default ends the
    /// game (exit code 0 pass, 1 fail, 2 blocked). `--playtest <file.toml>`.
    #[cfg(feature = "agent")]
    pub playtest: Option<PathBuf>,
    /// The app's name, as the provenance stamp of every annotated image writes it:
    /// `<app_name> at <commit>` (and `game/client_info` reports it). `None` = the executable's
    /// file name without extension — a cargo example's binary is the example's name. At most
    /// 64 characters, no control characters; a stamp with an invalid one is refused, naming
    /// this field.
    pub app_name: Option<String>,
    /// What kind of process this game is, for an agent that found it by probing the ports:
    /// `"client"`, `"server"`, `"editor"`, `"tool"` — the host's word. `client_info` and
    /// `run.json` report it as `role` (`null` when unset). Every kind takes its port the same
    /// way (15710 and up), so this, not the port, tells a server from a client.
    pub role: Option<String>,
    /// The game's own ports by name (`"game_udp"`, `"token_https"`, `"brp"`), reported by
    /// `client_info` and `run.json` as `ports`: an agent reads a server's game port over MCP
    /// and starts its clients with it. The game chooses them (its own flags and defaults);
    /// the harness only reports them. Empty by default.
    pub ports: std::collections::BTreeMap<String, u16>,
    /// The game's build — crate name, version, commit — that `run.json` (`build`) and
    /// `game/client_info` (`game_build`) report: set it with [`game_build!`]. `None` (the
    /// default) reads what `cargo run` gives the process, and the commit from the crate's
    /// checkout at start; see [`GameBuild`].
    pub game_build: Option<GameBuild>,
    /// Which components every capture keeps the values of, for each entity in it (in its
    /// sidecar's `components`): by default every reflected component of the game's crates,
    /// whole — and always those marked [`Salient`]. See [`CaptureComponents`].
    pub capture_components: CaptureComponents,
    /// Accessibility: black out the window while a debug view is captured (default `true`).
    /// The ids, depth, normals, wireframe and collider views are drawn on screen for the
    /// frames a capture takes — a flash of flat colour, uncomfortable or unsafe for a person
    /// with photosensitive epilepsy. With this on, those frames render into an image and the
    /// window shows black (the overlay toggles it). Only in a window. On by default: the
    /// captures are the same either way, and the flashes are worse than a black frame.
    /// `from_env` reads `--no-capture-blackout` (and the old `--capture-blackout`, now the
    /// default).
    pub capture_blackout: bool,
    /// Record this run's session, replay one, or neither (feature `record`; default:
    /// record, into the run folder's `recording/`). `from_env` reads `--no-record` and
    /// `--replay <dir>`.
    #[cfg(feature = "record")]
    pub record: RecordMode,
    /// The playtest overlay's size (feature `overlay`; default 1): every length in its
    /// stylesheet and panel — font sizes, padding, borders, the panel's width — is multiplied
    /// by it, so text is laid out at the larger size, not stretched. 1.5 or 2 for a high-DPI
    /// monitor where it reads small (bevy already sizes UI by the window's scale factor; this
    /// is on top of that, and leaves the game's UI alone). Clamped to 0.5–4; a non-finite
    /// value is 1. `from_env` reads `--overlay-scale <factor>`.
    #[cfg(feature = "overlay")]
    pub overlay_scale: f32,
    /// What opens the overlay and takes a quick capture (feature `overlay`; default F4 and
    /// F5): keys with modifiers, mouse buttons, wheel directions, gamepad buttons. A person
    /// rebinds them in the overlay (Keys), and what they set, kept in
    /// [`OverlayBindings::file`], wins over these at the next start. `from_env` reads
    /// `--overlay-key <inputs>` and `--quick-capture-key <inputs>` (comma-separated).
    #[cfg(feature = "overlay")]
    pub overlay_bindings: OverlayBindings,
}

/// Which built-in MCP tools a session's `tools/list` starts with. Every tool definition an
/// agent is shown costs context on every turn — all of them were ~7k tokens — so a session
/// starts with the core set and lists a group when it needs one (`enable_tools`, which sends
/// `notifications/tools/list_changed`). Host `extra_tools` are always listed.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ToolProfile {
    /// The core tools: client_info, game_state, ui_tree, screenshot, click_node,
    /// keyboard_input, type_text, mouse_input, wait_until, logs, read_guide, enable_tools.
    #[default]
    Core,
    /// Core plus these groups: `scene` (cameras, entities_on_screen, click_entity, aim_at),
    /// `world` (find_entities, inspect), `time` (time_control, step_frames),
    /// `input` (gamepad_input, input_sequence), `checks` (game_assert, plan_check).
    With(Vec<String>),
    /// Every built-in — for clients that don't re-read `tools/list` when told it changed.
    All,
}

/// The headless rendering mode — see [`McpHarnessConfig::offscreen`].
#[derive(Clone, Debug, Default)]
pub enum OffscreenMode {
    /// Captures come from the primary window; no offscreen machinery, no cursor overlay.
    #[default]
    Windowed,
    /// The host owns the whole headless stack: it creates its own offscreen texture (and keeps
    /// its own resource/type for it — this mode exists for hosts whose headless machinery also
    /// runs without this crate compiled in), hands the handle here, and owns camera
    /// retargeting, the bootstrap UI camera, clear/order management, and (with `no_render`)
    /// the `target_info` shim. The harness stores the handle internally (screenshots, the
    /// `game/ui` camera filter, the mocked pointer, the cursor overlay) and inserts no public
    /// resource of its own.
    HostManaged(Handle<Image>),
    /// The harness owns the full headless stack: it creates the offscreen target at this size,
    /// spawns the bootstrap UI camera, and adds the retarget/clear-order chain. The
    /// standalone-headless case.
    Owned(UVec2),
}

impl Default for McpHarnessConfig {
    fn default() -> Self {
        Self {
            mcp_port: DEFAULT_MCP_PORT,
            mcp_port_exact: false,
            mcp_listener: true,
            auth: McpAuth::default(),
            run_dir: None,
            screenshots_dir: None,
            offscreen: OffscreenMode::Windowed,
            no_render: false,
            render_on_demand: true,
            state_snapshot: None,
            client_info_host: None,
            clickable: None,
            extra_tools: Vec::new(),
            disabled_tools: Vec::new(),
            tool_profile: ToolProfile::Core,
            require_identity: true,
            #[cfg(feature = "agent")]
            playtest: None,
            app_name: None,
            role: None,
            ports: Default::default(),
            game_build: None,
            capture_components: CaptureComponents::default(),
            capture_blackout: true,
            #[cfg(feature = "record")]
            record: RecordMode::default(),
            #[cfg(feature = "overlay")]
            overlay_scale: 1.0,
            #[cfg(feature = "overlay")]
            overlay_bindings: OverlayBindings::default(),
        }
    }
}

impl McpHarnessConfig {
    /// [`app_name`](Self::app_name), or the executable's file stem when unset (`"app"` if
    /// the platform can't say).
    pub fn resolved_app_name(&self) -> String {
        self.app_name.clone().unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.file_stem()?.to_str().map(str::to_owned))
                .unwrap_or_else(|| "app".to_owned())
        })
    }

    /// Reads the CLI flags out of the process args: `--mcp-port N`, `--no-render`,
    /// `--render-continuous`, `--render-on-demand`, `--no-listener`, `--no-capture-blackout`,
    /// `--run-dir <dir>`, `--playtest <file>` (feature `agent`), with the client-flavored
    /// default port (MCP 15710). Server binaries
    /// with their own port convention use
    /// [`from_env_with_default_port`](Self::from_env_with_default_port) instead. Each run
    /// gets its own folder (see [`run_dir`](Self::run_dir)), so games on several ports never
    /// share files.
    pub fn from_env() -> Self {
        Self::from_env_with_default_port(DEFAULT_MCP_PORT)
    }

    /// [`from_env`](Self::from_env) with a caller-chosen default port — for apps whose port
    /// convention differs from a windowed client's (a dedicated server, say).
    pub fn from_env_with_default_port(mcp_default: u16) -> Self {
        Self::from_args(&std::env::args().collect::<Vec<_>>(), mcp_default)
    }

    /// [`from_env_with_default_port`](Self::from_env_with_default_port) over a given argument
    /// list (the parsing, testable without the process's arguments).
    fn from_args(args: &[String], mcp_default: u16) -> Self {
        let mcp_port = port_flag(args, "--mcp-port").unwrap_or(mcp_default);
        let path_flag = |flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .and_then(|i| args.get(i + 1))
                .map(PathBuf::from)
        };
        Self {
            mcp_port,
            run_dir: path_flag("--run-dir"),
            #[cfg(feature = "agent")]
            playtest: path_flag("--playtest"),
            mcp_listener: !args.iter().any(|arg| arg == "--no-listener"),
            mcp_port_exact: args.iter().any(|arg| arg == "--mcp-port-exact"),
            no_render: args.iter().any(|arg| arg == "--no-render"),
            render_on_demand: !args.iter().any(|arg| arg == "--render-continuous"),
            capture_blackout: !args.iter().any(|arg| arg == "--no-capture-blackout"),
            #[cfg(feature = "record")]
            record: RecordMode::from_args(args),
            #[cfg(feature = "overlay")]
            overlay_scale: args
                .iter()
                .position(|arg| arg == "--overlay-scale")
                .and_then(|i| args.get(i + 1))
                .and_then(|value| value.parse().ok())
                .unwrap_or(1.0),
            #[cfg(feature = "overlay")]
            overlay_bindings: OverlayBindings::from_args(args),
            ..Default::default()
        }
    }
}

/// An entity id from a game method's params, read the way the harness's own tools read
/// theirs: the u64 the tools report (`Entity::to_bits`), its decimal string, or Bevy's
/// `Display` form `"612v0"` that the game's logs print. `None` for anything that names no
/// valid entity — never `Entity::from_bits` on caller input: it panics on invalid bits, and a
/// panic in a method takes the game down.
///
/// ```
/// # use serde_json::json;
/// let entity = bevy_mcp_harness::entity_from_json(&json!("612v0")).unwrap();
/// assert_eq!(entity.to_bits(), 4294966683);
/// assert_eq!(bevy_mcp_harness::entity_from_json(&json!(entity.to_bits())), Some(entity));
/// // Low 32 bits zero: the placeholder index, no entity (`Entity::from_bits` panics here).
/// assert_eq!(bevy_mcp_harness::entity_from_json(&json!(0xFFFF_FFFF_0000_0000_u64)), None);
/// ```
pub fn entity_from_json(value: &serde_json::Value) -> Option<Entity> {
    brp::entity_from_value(value)
}

/// Appends the fleet-testing isolation rule to a screenshots base directory: a non-default
/// `mcp_port` captures into a per-client `client-<port>/` subdirectory of the base (a shared
/// directory would cross-contaminate `game/screenshot/get` polls between concurrently running
/// games). For a host that sets [`McpHarnessConfig::screenshots_dir`] to its own convention;
/// the default, a run folder's `captures/`, is never shared.
pub fn isolated_screenshots_dir(base: PathBuf, mcp_port: u16) -> PathBuf {
    if mcp_port == DEFAULT_MCP_PORT {
        base
    } else {
        base.join(format!("client-{mcp_port}"))
    }
}

/// Reads `<flag> N` out of `args`. `None` when absent or malformed.
fn port_flag(args: &[String], flag: &str) -> Option<u16> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|i| args.get(i + 1))
        .and_then(|value| value.parse().ok())
}

/// Registers a custom method (the harness's own `game/*` methods are registered the same
/// way): `system` runs in the main world with `&mut World` access whenever an agent's tool (a
/// [`HarnessTool`] callback, through its [`HarnessClient`]) calls `<name>`.
///
/// This is where a game's test shortcuts go — a teleport, a level skip, god mode — named and
/// typed by the game: the harness has no tool that writes the world (ADR 0022). A call is
/// recorded, and **replay runs it again** with the same params at the frame it ran, so a run
/// that used one still replays: the method must do the same given the same world and params
/// (no wall clock, no unseeded randomness). A method that only reads is run again too,
/// harmlessly. Call it from `main`
/// or any plugin's `build`, before or after [`BevyMcpHarnessPlugin`]. Returns the registered
/// system's id. The method is reachable only through the harness — never over BRP.
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use bevy_mcp_harness::register_game_method;
/// # fn my_method(_: In<Option<serde_json::Value>>, world: &mut World) -> bevy_mcp_harness::MethodResult {
/// #     Ok(serde_json::json!({}).into())
/// # }
/// # let mut app = App::new();
/// register_game_method(&mut app, "game/my_state", my_method);
/// ```
pub fn register_game_method<S, M>(
    app: &mut App,
    name: impl Into<String>,
    system: S,
) -> SystemId<In<Option<serde_json::Value>>, MethodResult>
where
    S: IntoSystem<In<Option<serde_json::Value>>, MethodResult, M> + Send + Sync + 'static,
{
    register_game_method_with_precondition(app, name, None, system)
}

/// [`register_game_method`] with a declared [`PreconditionFn`] — surfaced by the
/// `game/plan_check` pre-flight method (and its MCP `plan_check` tool) so an agent can
/// check which calls in an intended sequence would fail, and why, **before** sending them.
/// Advisory only: the method's own checks remain the source of truth at call time.
pub fn register_game_method_with_precondition<S, M>(
    app: &mut App,
    name: impl Into<String>,
    precondition: Option<PreconditionFn>,
    system: S,
) -> SystemId<In<Option<serde_json::Value>>, MethodResult>
where
    S: IntoSystem<In<Option<serde_json::Value>>, MethodResult, M> + Send + Sync + 'static,
{
    let name = name.into();
    let id = dispatch::register(app, name.clone(), system);
    app.world_mut()
        .resource_mut::<dispatch::GameMethods>()
        .0
        .insert(name.clone());
    if let Some(precondition) = precondition {
        app.init_resource::<brp::GamePreconditions>();
        app.world_mut()
            .resource_mut::<brp::GamePreconditions>()
            .0
            .insert(name, precondition);
    }
    id
}

/// The MCP + Agent playtesting harness. Registers the `game/*` methods with its own dispatch,
/// runs the in-process MCP server on a background thread (unless
/// [`McpHarnessConfig::mcp_listener`] is off), and — configured for headless use — owns the
/// offscreen render target machinery.
#[derive(Default)]
pub struct BevyMcpHarnessPlugin {
    pub config: McpHarnessConfig,
}

/// Whether this app actually has rendering available (`!config.no_render` and a Bevy render
/// plugin / render sub-app is installed). Set in [`install`] and reconciled in
/// [`BevyMcpHarnessPlugin::finish`] so plugin ordering (`BevyMcpHarnessPlugin` before or after
/// `DefaultPlugins`) and render-less hosts without `--no-render` (dedicated servers on
/// `MinimalPlugins`, review_0005 E06) both report accurate `rendering`, `screenshots_available`
/// and `run.json` `display` values.
#[derive(Resource, Clone, Copy, Debug)]
pub(crate) struct RenderAvailable(pub(crate) bool);

impl Plugin for BevyMcpHarnessPlugin {
    /// Wiring that needs the render sub-app, which other plugins' `build` may add after this
    /// one's.
    fn finish(&self, app: &mut App) {
        let no_render = app
            .world()
            .get_resource::<McpHarnessConfig>()
            .is_some_and(|config| config.no_render);
        let rendering = !no_render
            && (app.is_plugin_added::<bevy::render::RenderPlugin>()
                || app.get_sub_app(bevy::render::RenderApp).is_some());
        if let Some(mut available) = app.world_mut().get_resource_mut::<RenderAvailable>() {
            available.0 = rendering;
        } else {
            app.insert_resource(RenderAvailable(rendering));
        }
        if let Some(config) = app.world().get_resource::<McpHarnessConfig>().cloned() {
            let display = run::kind::display(&config, rendering);
            if let Some(mut record) = app.world_mut().get_resource_mut::<run::RunRecord>() {
                record.set_display(display);
            }
        }
        brp::mirror_pending_pipelines(app);
        if rendering
            && app.world().get_resource::<McpHarnessConfig>().is_some_and(
                |config| {
                    config.render_on_demand && !matches!(config.offscreen, OffscreenMode::Windowed)
                },
            )
        {
            brp::install_on_demand_render(app);
        }
        #[cfg(any(unix, windows))]
        brp::install_exit_signals(app);
    }

    fn build(&self, app: &mut App) {
        let mut config = self.config.clone();
        // The port first: the run folder's name, `run.json`, the token file and `client_info`
        // all name the port actually bound. If no port could be bound (taken with
        // `--mcp-port-exact` or all candidate ports busy), leave the listener off so we never
        // overwrite another running game's token file or claim its port (review_0005 E04).
        let listener = if config.mcp_listener {
            match mcp::reserve_port(&mut config) {
                mcp::PortReservation::Bound(listener) => Some(listener),
                mcp::PortReservation::DeferredRelaunch => None,
                mcp::PortReservation::Unavailable => {
                    config.mcp_listener = false;
                    None
                }
            }
        } else {
            None
        };

        install(app, &config);

        if config.mcp_listener {
            let token = mcp::resolve_token(&config.auth, config.mcp_port);
            // The overlay's Tools menu is a client of this listener, as an agent is.
            #[cfg(feature = "overlay")]
            app.insert_resource(overlay::tools::ToolsEndpoint {
                port: config.mcp_port,
                token: token.clone(),
                game_tools: config
                    .extra_tools
                    .iter()
                    .map(|tool| tool.name().to_owned())
                    .collect(),
                hidden: config.disabled_tools.clone(),
            });
            mcp::start_mcp_server(mcp::McpServer {
                tools: tools_factory(app, &config),
                port: config.mcp_port,
                token,
                listener,
            });
        } else if !self.config.mcp_listener {
            info!("mcp listener off (--no-listener): the tools run in-process only");
        }
        #[cfg(feature = "agent")]
        if let Some(definition) = &config.playtest {
            agent::start(app, tools_factory(app, &config), definition);
        }
    }
}

/// What every MCP session is made of, from the installed resources.
fn tools_factory(app: &App, config: &McpHarnessConfig) -> mcp::ToolsFactory {
    mcp::ToolsFactory {
        sender: app.world().resource::<dispatch::RequestSender>().clone(),
        calls: app.world().resource::<dispatch::McpCallLog>().clone(),
        journal: app.world().get_resource::<run::CallJournal>().cloned(),
        disabled_tools: config.disabled_tools.clone(),
        extra_tools: config.extra_tools.clone(),
        profile: config.tool_profile.clone(),
        require_identity: config.require_identity,
    }
}

/// Everything [`BevyMcpHarnessPlugin`] adds except the network listener: the headless
/// machinery, the config resources, the dispatch and the methods. Split out so the `fuzzing`
/// glue can drive the real handlers through the real registry in-process — a fuzzer runs many
/// processes, which can't all bind the same port.
pub(crate) fn install(app: &mut App, config: &McpHarnessConfig) {
    // Headless rendering, per `OffscreenMode`:
    // - `HostManaged`: the host created its own offscreen texture and inserted it as an
    //   `OffscreenRenderTarget` resource, and owns camera retargeting/bootstrap/clear-order
    //   (+ the `target_info` shim under `no_render`). The harness seeds its internal
    //   capture-target view and adds only the cursor overlay.
    // - `Owned(size)`: the harness owns the full headless stack (see `headless.rs`).
    // `init_asset::<Image>` in the owned path is defensive for hosts that disabled the
    // render plugins entirely (`ImagePlugin` is what normally registers it) — guarded,
    // because `init_asset` REPLACES an existing `Assets` store with a fresh one (divorcing
    // it from handles the server already issued: index-out-of-bounds panics in
    // `handle_internal_asset_events`), it is only for genuinely missing stores.
    match config.offscreen.clone() {
        OffscreenMode::HostManaged(handle) => {
            app.insert_resource(headless::CaptureTarget(handle))
                // The agent cursor overlay (spawns only while an offscreen target
                // exists).
                .add_systems(
                    Update,
                    (
                        brp::spawn_agent_cursor_if_headless,
                        brp::update_agent_cursor,
                    ),
                );
        }
        OffscreenMode::Owned(size) => {
            if !app.world().contains_resource::<Assets<Image>>() {
                app.init_asset::<Image>();
            }
            let target = {
                let mut images = app.world_mut().resource_mut::<Assets<Image>>();
                OffscreenRenderTarget::new(size.x, size.y, &mut images)
            };
            app.insert_resource(headless::CaptureTarget::from_offscreen(&target))
                .insert_resource(target)
                // A camera for UI that exists before any content camera does — otherwise
                // bevy_ui has nothing to render onto until the app's own cameras arrive.
                // `HeadlessUiCameraBootstrap` marks it so `maintain_default_ui_camera` can hand
                // the `IsDefaultUiCamera` marker back and forth between it and later cameras
                // instead of letting both hold it at once.
                .add_systems(Startup, |mut commands: Commands| {
                    commands.spawn((Camera2d, IsDefaultUiCamera, HeadlessUiCameraBootstrap));
                })
                .add_systems(Startup, headless::ensure_primary_window(size))
                .add_systems(
                    Update,
                    (
                        headless::retarget_cameras_to_offscreen,
                        headless::maintain_default_ui_camera,
                        headless::keep_ui_camera_drawn_last,
                    )
                        .chain(),
                )
                // The agent cursor overlay (spawns only while an offscreen target exists).
                .add_systems(
                    Update,
                    (
                        brp::spawn_agent_cursor_if_headless,
                        brp::update_agent_cursor,
                    ),
                );
        }
        OffscreenMode::Windowed => {}
    }

    if config.no_render {
        app.insert_resource(NoRenderMode);
        // The `target_info` shim only when the harness owns the cameras — a HostManaged
        // host feeds its own (p19 does, because its headless machinery also runs without
        // this crate compiled in).
        if matches!(config.offscreen, OffscreenMode::Owned(_)) {
            app.add_systems(Update, headless::shim_camera_computed);
        }
    }

    // Visibility propagation normally arrives via the render app (`RenderPlugin` →
    // `CameraPlugin` → `VisibilityPlugin`); render-less hosts have to add it themselves or
    // every UI node stays `InheritedVisibility(false)` and `game/ui` (and picking) sees
    // nothing. Skipped when a full plugin group already added it. Its mesh-bounds systems
    // validate `Assets<Mesh>`/`Assets<SkinnedMeshInverseBindposes>` unconditionally — those
    // stores are normally registered render-side, so init only the missing ones (guarded:
    // `init_asset` replaces an existing store — see the offscreen branch above).
    if !app.world().contains_resource::<Assets<Mesh>>() {
        app.init_asset::<Mesh>();
    }
    if !app
        .world()
        .contains_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>()
    {
        app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
    }
    if !app.is_plugin_added::<bevy::camera::visibility::VisibilityPlugin>() {
        app.add_plugins(bevy::camera::visibility::VisibilityPlugin);
    }
    // Its frustum culling needs the frusta `CameraProjectionPlugin` computes — `CameraPlugin`
    // adds the two together. Without it every camera's `Frustum` stays all zeros, culling
    // sets `ViewVisibility` arbitrarily, and `entities_on_screen` on a render-less host kept
    // or dropped meshes at random.
    if !app.is_plugin_added::<bevy::camera::CameraProjectionPlugin>() {
        app.add_plugins(bevy::camera::CameraProjectionPlugin);
    }

    // Render-debug views (`render_debug` feature): the bevy_dev_tools overlay that F1
    // cycles in normal play — depth / normals / motion vectors / deferred buffers. Adds
    // the pipeline (render app) and the F1/F2 keybinds (main world, `Update`); only with a
    // renderer: without one (`--no-render`, a dedicated server whose workspace turns the
    // feature on for its client) Bevy 0.20 logs an error for its resource extraction. `debug_view` on
    // `game/screenshot` sets this overlay on the capture camera for one capture.
    // Guarded: `RenderDebugOverlayPlugin` is part of `DefaultPlugins` when the
    // `bevy_dev_tools` feature is on, so full-feature hosts already have it. The runner
    // is added UNCONDITIONALLY — it drives the deferred capture regardless of who added
    // the overlay plugin.
    #[cfg(feature = "render_debug")]
    {
        if app.is_plugin_added::<bevy::render::RenderPlugin>()
            && !app.is_plugin_added::<bevy_dev_tools::render_debug::RenderDebugOverlayPlugin>()
        {
            app.add_plugins(bevy_dev_tools::render_debug::RenderDebugOverlayPlugin);
        }
        // Wireframe rendering (bevy_pbr) — same render_debug feature gate; NOT part of
        // DefaultPlugins, so it's opt-in. `debug_view: "wireframe"` toggles
        // `WireframeConfig { global: true }` for the capture and restores after.
        if !app.is_plugin_added::<bevy::pbr::wireframe::WireframePlugin>() {
            app.add_plugins(bevy::pbr::wireframe::WireframePlugin::default());
        }
        app.add_systems(Last, brp::render_debug::runner);
        app.add_systems(Last, brp::render_debug::wireframe_runner);
        // The ids view's material (rendered hosts with `PbrPlugin`); its runner always, so
        // a capture's restore runs whoever added what.
        brp::ids_view::install(app);
        app.add_systems(Update, brp::ids_view::prepare)
            .add_systems(
                PostUpdate,
                brp::ids_view::follow_source
                    .after(bevy::transform::TransformSystems::Propagate)
                    .before(bevy::camera::visibility::VisibilitySystems::UpdateFrusta),
            )
            .add_systems(Last, brp::ids_view::runner);
    }

    // The `physics` debug view (`physics_debug` / `physics_debug_f64`) drives the host's own
    // `PhysicsDebugPlugin` — never added here: see `brp::physics_debug` for why.
    #[cfg(physics_view)]
    app.add_systems(Last, brp::physics_debug::runner);

    // A plain screenshot requested while render pipelines compile waits for them. The
    // capture runners are in `Last`: a capture spawned there shows this frame, after
    // `PostUpdate` propagated transforms and laid out the UI, and its frame record
    // (`brp::CaptureRecords`) is read in the same state.
    app.add_systems(Last, brp::plain_capture_runner);
    // The capture curtain (accessibility): lowered once captures stop.
    app.insert_resource(brp::curtain::CaptureBlackout(config.capture_blackout));
    app.add_systems(Last, brp::curtain::lower_when_idle);

    let rendering = !config.no_render
        && (app.is_plugin_added::<bevy::render::RenderPlugin>()
            || app.get_sub_app(bevy::render::RenderApp).is_some());
    app.insert_resource(RenderAvailable(rendering));
    app.insert_resource(config.clone());
    #[cfg_attr(not(feature = "record"), allow(unused_variables))]
    let run = run::install(app, config, rendering);
    app.init_resource::<brp::LastServedCapture>();
    app.init_resource::<brp::LastUiDump>();
    app.init_resource::<brp::GamePreconditions>();
    app.init_resource::<brp::FrameStep>();
    // Tags captured log entries with their frame (the buffer exists when the host's
    // LogPlugin took `log_capture_layer`).
    game_frame::install(app);
    app.add_systems(First, logs::update_log_frame.after(bevy::time::TimeSystems));
    // Classic `Interaction` buttons under the agent pointer (see the system's doc comment).
    app.init_resource::<headless::PointerInteraction>();
    app.add_systems(
        PreUpdate,
        headless::drive_pointer_interaction.after(bevy::ui::UiSystems::Focus),
    );
    app.add_systems(Last, brp::advance_frame_step);
    app.init_resource::<brp::PendingTaps>();

    dispatch::install(app);
    let methods: [(&str, dispatch::MethodId); 19] = [
        ("state", app.register_system(brp::game_state_method)),
        (
            "screenshot",
            app.register_system(brp::screenshot_start_method),
        ),
        (
            "screenshot/get",
            app.register_system(brp::screenshot_get_method),
        ),
        ("gamepad", app.register_system(brp::gamepad_method)),
        ("keyboard", app.register_system(brp::keyboard_method)),
        ("mouse", app.register_system(brp::mouse_method)),
        ("ui", app.register_system(brp::ui_dump_method)),
        ("client_info", app.register_system(brp::client_info_method)),
        ("cameras", app.register_system(brp::cameras_method)),
        (
            "entities_on_screen",
            app.register_system(brp::entities_on_screen_method),
        ),
        ("plan_check", app.register_system(brp::plan_check_method)),
        ("type", app.register_system(brp::type_method)),
        ("find", app.register_system(brp::find_method)),
        ("inspect", app.register_system(brp::inspect_method)),
        ("time", app.register_system(brp::time_method)),
        ("exit", app.register_system(brp::exit_method)),
        ("logs", app.register_system(brp::logs_method)),
        ("annotate", app.register_system(brp::annotate_method)),
        (
            "annotate/get",
            app.register_system(brp::annotate_get_method),
        ),
    ];
    let mut registry = app.world_mut().resource_mut::<dispatch::HarnessMethods>();
    for (name, id) in methods {
        registry.0.insert(format!("game/{name}"), id);
    }
    // The one built-in with a meaningful declared precondition — a screenshot host that
    // can't render (or has no capture target) fails before the agent burns a poll cycle.
    app.world_mut()
        .resource_mut::<brp::GamePreconditions>()
        .0
        .insert(
            "game/screenshot".to_owned(),
            Arc::new(brp::screenshot_precondition),
        );

    #[cfg(feature = "record")]
    record::install(app, &config.record, &config.resolved_app_name(), &run);
    // The overlay is a panel a person drives with keys and the pointer: an app without input
    // (a dedicated server on `MinimalPlugins`) has no use for it, and its input systems would
    // fail validation there on the first frame.
    #[cfg(feature = "overlay")]
    if app.is_plugin_added::<bevy::input::InputPlugin>() {
        overlay::install(app, config.overlay_scale, &config.overlay_bindings);
    } else {
        debug!("bevy_mcp_harness: no InputPlugin, so no overlay");
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    fn config(args: &[&str]) -> McpHarnessConfig {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        McpHarnessConfig::from_args(&args, 15710)
    }

    #[test]
    fn flags_set_the_port_and_the_modes() {
        let set = config(&[
            "game",
            "--mcp-port",
            "16010",
            "--no-render",
            "--no-listener",
            "--no-capture-blackout",
        ]);
        assert_eq!(
            (set.mcp_port, set.no_render, set.mcp_listener),
            (16010, true, false)
        );
        assert!(!set.capture_blackout, "--no-capture-blackout turns it off");
        assert!(config(&["game"]).capture_blackout, "on by default");
        assert!(config(&["game", "--capture-blackout"]).capture_blackout);
        assert!(config(&["game"]).render_on_demand, "on by default");
        assert!(config(&["game", "--render-on-demand"]).render_on_demand);
        assert!(
            !config(&["game", "--render-continuous"]).render_on_demand,
            "--render-continuous turns it off"
        );
        assert!(config(&["game", "--mcp-port-exact"]).mcp_port_exact);
        assert!(
            !config(&["game"]).mcp_port_exact,
            "a taken port moves by default"
        );
        let default = config(&["game"]);
        assert_eq!(
            (default.mcp_port, default.no_render, default.mcp_listener),
            (15710, false, true)
        );
        // The run folder is chosen at install, with the port the run really uses.
        assert_eq!((default.run_dir, default.screenshots_dir), (None, None));
    }

    #[cfg(feature = "overlay")]
    #[test]
    fn overlay_scale_flag() {
        assert_eq!(
            config(&["game", "--overlay-scale", "1.75"]).overlay_scale,
            1.75
        );
        assert_eq!(config(&["game"]).overlay_scale, 1.0);
        assert_eq!(
            config(&["game", "--overlay-scale", "big"]).overlay_scale,
            1.0
        );
    }

    #[test]
    fn the_app_name_defaults_to_the_executable() {
        let exe = std::env::current_exe().unwrap();
        let stem = exe.file_stem().unwrap().to_str().unwrap();
        assert_eq!(McpHarnessConfig::default().resolved_app_name(), stem);
        let named = McpHarnessConfig {
            app_name: Some("quest_3d".to_owned()),
            ..Default::default()
        };
        assert_eq!(named.resolved_app_name(), "quest_3d");
    }

    #[test]
    fn a_malformed_or_missing_port_keeps_the_default() {
        for args in [
            &["game", "--mcp-port"][..],
            &["game", "--mcp-port", "x"],
            &["game", "--mcp-port", "70000"],
            &["game", "--mcp-port", "-1"],
            &["game", "--mcp-port", "--no-render"],
        ] {
            assert_eq!(config(args).mcp_port, 15710, "{args:?}");
        }
    }

    #[test]
    fn isolation_is_only_for_non_default_ports() {
        let base = PathBuf::from("shots");
        assert_eq!(isolated_screenshots_dir(base.clone(), 15710), base);
        assert_eq!(
            isolated_screenshots_dir(base.clone(), 15800),
            base.join("client-15800")
        );
    }

    /// review_0005 E04: when port reservation fails (`--mcp-port-exact` on a taken port), the
    /// plugin disables the listener before `install`/`resolve_token`, so an existing game's
    /// token file is untouched and `run.json` records `mcp_port: null`.
    #[test]
    fn port_collision_does_not_clobber_token_or_claim_port() {
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let token_path = mcp::token_path(port);
        let sentinel = "existing-game-secret-token";
        if let Some(dir) = token_path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&token_path, sentinel).unwrap();

        let run_dir = crate::brp::tests::test_run_dir();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            BevyMcpHarnessPlugin {
                config: McpHarnessConfig {
                    mcp_port: port,
                    mcp_port_exact: true,
                    no_render: true,
                    run_dir: Some(run_dir.clone()),
                    #[cfg(feature = "record")]
                    record: RecordMode::Off,
                    ..Default::default()
                },
            },
        ));
        assert!(
            !app.world().resource::<McpHarnessConfig>().mcp_listener,
            "listener disabled on port collision"
        );
        assert_eq!(
            std::fs::read_to_string(&token_path).unwrap(),
            sentinel,
            "existing game's token file must not be clobbered"
        );
        let run_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(run_dir.join("run.json")).unwrap()).unwrap();
        assert_eq!(
            run_json["mcp_port"],
            serde_json::Value::Null,
            "run.json must not claim the taken port: {run_json}"
        );
        drop(app);
        drop(held);
        let _ = std::fs::remove_file(&token_path);
        let _ = std::fs::remove_dir_all(&run_dir);
    }

    /// review_0005 E06: a headless server (`MinimalPlugins`, no `RenderPlugin`, no
    /// `--no-render`) must still report `rendering: false`, `screenshots_available: false`,
    /// `display: "headless"`, and refuse `game/screenshot` in `plan_check`.
    #[test]
    fn minimal_app_without_render_plugin_reports_headless() {
        let run_dir = crate::brp::tests::test_run_dir();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            BevyMcpHarnessPlugin {
                config: McpHarnessConfig {
                    no_render: false,
                    mcp_listener: false,
                    run_dir: Some(run_dir.clone()),
                    #[cfg(feature = "record")]
                    record: RecordMode::Off,
                    ..Default::default()
                },
            },
        ));
        app.update();
        let info = crate::dispatch::run(app.world_mut(), "game/client_info", None).unwrap();
        assert_eq!(info["rendering"], serde_json::json!(false), "{info}");
        assert_eq!(
            info["screenshots_available"],
            serde_json::json!(false),
            "{info}"
        );
        let plan = crate::dispatch::run(
            app.world_mut(),
            "game/plan_check",
            Some(serde_json::json!({"calls": ["game/screenshot"]})),
        )
        .unwrap();
        assert_eq!(plan["all_ok"], serde_json::json!(false), "{plan}");
        assert!(
            plan["calls"][0]["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("RenderPlugin"),
            "{plan}"
        );
        drop(app);
        let run_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(run_dir.join("run.json")).unwrap()).unwrap();
        assert_eq!(
            run_json["display"],
            serde_json::json!("headless"),
            "{run_json}"
        );
        let _ = std::fs::remove_dir_all(&run_dir);
    }
}
