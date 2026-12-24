# 23. Who made each call: identified sessions, every call recorded, a run's kind

Date: 2026-12-24

## Status

Accepted. Asked for by the maintainer (2026-12-24), in four messages: record the origin of
every MCP call ("which client made this particular call … so you can distinguish calls from
the overlay menu by a human, a call from AI agent 1, a call from AI agent 2") and record all
calls in the run data; record the type of run in its metadata ("the headless agent driven
run, the human run, the hybrid AI agent + human run … or AI agent driven run with the
window"); and "require AI agents to identify themselves in every call — including the model
identification and the harness identification — Claude or Codex or Antigravity or OpenCode or
OMP or something else". The same day the overlay gained a Tools menu (every tool, called from
F4 by a person) on the maintainer's request, which makes a person an MCP client too.

Related: ADR 0019 (recording), ADR 0020 (MCP only, sessions), ADR 0022 (agents act through
the same paths as people).

## Context

A run's recording listed method calls (`Entry::Tool`) with `by: "mcp"` or `"human"`: every
MCP session was the same `mcp`, polls were left out, and nothing said which agent — or which
model, under which harness — made a call. `run.json` counted calls per caller and said
nothing of who drove the run or whether a window showed it.

MCP's `initialize` gives the client's name and version (`claude-code 2.x`): the harness
running the agent, not the model, and the same for two agents in two terminals.

## Decision

1. **Every MCP tool call is recorded**, reads included, as an `Entry::Call` in the frame it
   ended: session (`mcp-<n>`), the client's `initialize` name and version, the identity the
   session gave (below), the tool, its arguments (≤ 16 KiB, else their size), whether it
   succeeded, and how long it took. The method entries (`Entry::Tool`) name the session
   (`mcp-<n>`) instead of `mcp`.
2. **A session identifies itself once, and nothing else answers until it has**: `identify
   {model, harness, label?}`, a core tool; any other call before it is an `isError` result
   saying so. *Once per session, not an argument of every call*: the record carries the
   identity on every call either way, and an argument on every tool's schema would cost an
   agent tokens on each call and give it a way to say different things on different calls.
   `McpHarnessConfig::require_identity` (default `true`) turns the requirement off; the
   fuzz harness keeps it on and identifies first.
3. **The overlay's Tools menu is a client like any other**, on its own session, named
   `bevy_mcp_harness overlay` (`mcp::OVERLAY_CLIENT`) and identifying as model `person`: its
   calls are a person's in the record and in `run.json`.
4. **`run.json` says how the run was shown and who drove it**: `display` (`windowed`,
   `offscreen`, `headless`) from the start; at the end `participants` (each agent session
   with its client, identity and call counts; the person's inputs, overlay calls and Tools
   menu calls) and `kind`: `agent, headless`, `agent, windowed`, `person, windowed`,
   `agent + person, windowed`, `idle, …`, or `replay`. A person is input from the window or
   a real gamepad — the agent's mocks never come through the window (`WindowEvent`) or a pad
   other than its virtual one, and a replay's are left out — or the overlay's controls.

## Consequences

- Every MCP client must call `identify` first: a breaking change for existing agent setups,
  which the server's instructions and the refusal's text both explain.
- Identity is what the agent says; nothing checks it. It tells honest agents apart, which is
  what a review of a run needs; it is no authentication (the bearer token is, ADR 0020).
- A recording grows by a line per call, polls included. Arguments past 16 KiB (an annotate
  SVG) keep only their size.
- The cursor merely passing over a window doesn't make a run a person's; a key, a click, the
  wheel, a touch, typed text, a dropped file or a real pad does.
