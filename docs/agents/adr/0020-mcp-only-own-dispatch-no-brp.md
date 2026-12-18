# 20. MCP only, on the harness's own dispatch; no harness methods on BRP

Date: 2026-12-18

## Status

Accepted; implemented on the `feat/interactive` branch (`src/dispatch.rs`, the MCP bearer
token, no BRP). Asked for on 2026-12-18 while working out ADR 0019 (the human
overlay), whose agent panel renders agent-written UI and so raises the cost of a stranger
reaching the tool surface. Worked out in three steps the same day: authenticate both
listeners; then MCP as the only listener, BRP over HTTP left to the host; then no BRP at
all, since the tools only borrowed its dispatch.

Related: ADR 0001 (BRP as the tool API's core, which this reverses), ADR 0005 (the
extension API), ADR 0012 (every network input is untrusted), ADR 0019 (the overlay, which
depends on this record).

## Context

The harness opens two localhost listeners:

- **BRP** (`bevy_remote`'s `RemoteHttpPlugin`, `127.0.0.1:15702`): JSON-RPC over HTTP,
  unauthenticated. It checks no `Content-Type`, `Origin` or `Host`, so a web page in the
  developer's browser can drive it with a blind `text/plain` POST, or read it through DNS
  rebinding. The README says so, and `tests/network.rs` pins the hole so it fails when
  upstream closes it. `RemoteHttpPlugin` 0.20 can't be fixed from outside: `with_headers`
  sets response headers only, and there is no request hook.
- **MCP** (rmcp Streamable HTTP on axum, `127.0.0.1:15710/mcp`): rejects foreign `Host`
  headers (rmcp `allowed_hosts`). No authentication either.

Every tool is a BRP method (`game/*`, in `src/brp/`, about 9,300 lines), registered into
bevy_remote's `RemoteMethods`. The MCP server calls them through `BrpClient`, a `reqwest`
client POSTing to the BRP port over loopback. What the harness takes from bevy_remote:

- **Dispatch:** a registry of one-shot systems (`In<Option<Value>> → BrpResult`), a
  channel, and `process_remote_requests` running them each frame in `RemoteLast` (after
  `Last`).
- **Types:** `BrpResult`, `BrpError`, `error_codes::INVALID_PARAMS`.
- **Two functions:** `game/set` calls `builtin_methods::process_remote_mutate_components_request`
  and `…_resources_request`; `game/state`'s default snapshot calls
  `process_remote_get_resources_request`.

None of the MCP tools calls bevy_remote's own `world.*` methods.

So the tools borrow BRP's dispatch, and pay for it with BRP's exposure: every `game/*`
method is on any BRP listener in the app. That holds even if the harness stopped adding
`RemoteHttpPlugin` itself: a host that adds it for its own reasons (prototype_19 does, for
Skein, the Blender ↔ Bevy link hardwired to port 15702) would publish the input mocks,
`game/set` and captures to it, unauthenticated, because bevy_remote has one registry for
every transport.

## Decision (proposed)

### The harness dispatches its own requests

A small dispatch layer replaces bevy_remote's, with the same shape:

- **`HarnessMethods`**, a resource: name → `SystemId<In<Option<Value>>, ToolResult>`. The
  harness registers its methods there; `register_game_method` registers the host's.
- **`HarnessRequests`**, a resource holding the receiving end of an `async_channel`. A
  request is a name, params, the caller's `client` key and a reply `Sender<ToolResult>`.
- **One exclusive system** drains the channel and runs each request with
  `world.run_system_with`, in a harness schedule inserted after `Last`, where `RemoteLast`
  is now. The timing invariants that name `RemoteLast` keep holding: injected input is
  read in the next frame's `PreUpdate`, captures record the frame's propagated
  transforms, and step scripts inject in `Last`. AGENTS.md's three mentions change name,
  not meaning.
- **`ToolResult = Result<Value, ToolError>`**, with `ToolError { code, message, data }`
  carrying the JSON-RPC codes the handlers use now (`invalid_params` stays -32602), so
  the MCP side's mapping to tool errors and `invalid params` is unchanged.

The handlers' bodies don't change: their signature keeps its shape, with the harness's
result type in place of `BrpResult`. Request/reply needs a reply channel and a handler that
runs at a known point, so this is one-shot systems rather than `Message`s: a message has
no reply, and its reader runs whenever its system does.

Callers of the dispatch:

- **The MCP server** holds a `Sender` and awaits replies on its own runtime, with the
  30 s timeout `BrpClient` has. "MCP handlers never touch the `World`" stays true.
- **The overlay** (ADR 0019) sends on the same channel with `client: "human"`.
- **The recorder** (ADR 0019) logs each request at dispatch.
- **Tests and fuzzing** already drive the handlers in-process (`fuzz::BrpHarness`); they
  move to the new registry.

### No BRP

The harness adds neither `RemotePlugin` nor `RemoteHttpPlugin`. BRP becomes the host's
business entirely: a host that wants it adds bevy's plugins as it would without the
harness, and its BRP API is bevy's built-ins plus whatever the host registers. No harness
method appears on it. The bevy `bevy_remote` feature stays enabled for the two
`builtin_methods` functions `game/set` and the default snapshot call (they need only the
type registry and a `World`), until those are replaced with direct reflection.

Removed with BRP (each one fewer public promise, per AGENTS.md's minimal-API rule):

- `McpHarnessConfig::brp_port`, `--brp-port`, and the BRP argument of
  `from_env_with_defaults`. Fleet isolation keys the screenshots directory on the MCP port
  (`client-<mcp_port>`; `isolated_screenshots_dir` takes it).
- `method_prefix`: it renamed the BRP methods (`server/state` on a dedicated server).
  Method names become internal; a host running two harnessed apps gives each its own
  MCP port.
- AGENTS.md's 15703 rule (the render sub-app's BRP port) stops applying to the harness.

Renamed, with the old names gone in the same release: `BrpClient` becomes
`HarnessClient` (same `call(method, params)`), and the `brp` module becomes `methods`
(private, so only for readers). A `HarnessTool` callback calls the host's methods as now;
it can no longer reach bevy's `world.*` built-ins through it, which no tool here does.

### MCP requires a bearer token

Every request carries `Authorization: Bearer <token>`. Where the token comes from:

1. `BEVY_MCP_HARNESS_TOKEN` in the environment, if set. The developer sets it once, in
   their shell and in the agent's MCP config (Claude Code's `.mcp.json` takes `headers`
   with `${VAR}` expansion), so restarts don't need reconfiguration.
2. Otherwise a random 256-bit token is generated at start, written to
   `<screenshots_dir>/../mcp_token` with mode 0600 (owner-only), and its path logged
   (never the token).

A missing or wrong token is HTTP 401 before rmcp sees the body; the comparison is
constant-time. `McpHarnessConfig::auth: Auth` (`Token` by default, `None` for a test
fixture that wants it) is the switch; `None` logs a warning at start.

**What the token covers:** a web page in the developer's browser (it can't read the token
file or the environment), and other users on a shared machine. What it doesn't: a process
running as the developer, which can read the file anyway, and a prompt-injected agent,
which holds the token legitimately. ADR 0019's panel limits address the latter.

What MCP already resists: a cross-origin page can POST `initialize`, but can't read the
`Mcp-Session-Id` response header without CORS, so it can't continue a session. This is
reasoning, not yet a test; `tests/network.rs` gets one either way.

## Consequences

- **One listener, authenticated, and nothing of the harness on BRP.** The README's
  security section loses the bevy_remote hole (it becomes bevy's, for hosts that add
  BRP); `tests/network.rs`'s test that pins it goes, replaced by tests that a default host
  binds only the MCP port and that MCP answers 401 without the token or with a wrong one.
- **Simpler layering.** One process, one channel, no loopback HTTP; `reqwest` stops being
  a normal dependency, and a tool call loses an HTTP round trip.
- **Breaking, for config and for direct callers.** `brp_port`, `--brp-port`,
  `method_prefix` and the BRP argument of `from_env_with_defaults` go; `BrpClient` is
  renamed; the handler result type of `register_game_method` changes; `McpHarnessConfig`
  gains `auth`. People and scripts that `curl` `game/*` use MCP instead: AGENTS.md's
  recipes and bevy_markup's README screenshot workflow move to MCP. The CHANGELOG entry
  is **Breaking**; `cargo semver-checks` will list each.
- **Robustness suites:** `brp_robustness` enumerates `HarnessMethods` instead of
  `RemoteMethods`; the `brp` fuzz target drives the same registry; the `mcp` target's raw
  BRP branch is replaced by unauthenticated MCP requests that must all be 401.
- **prototype_19** keeps `RemoteHttpPlugin` for Skein, now carrying only bevy's built-ins
  and Skein's own endpoint; its agents use MCP for the harness tools.

## Open questions

1. MCP clients other than Claude Code: does every one the playtest guide names support a
   custom header? If not, the guide documents the `auth: None` fixture for local-only use.
2. Should a host's own methods also be reachable outside MCP, for its scripts? Not by
   default: `register_game_method` puts them in the harness's registry only. A host that
   wants them on BRP registers them there itself.
