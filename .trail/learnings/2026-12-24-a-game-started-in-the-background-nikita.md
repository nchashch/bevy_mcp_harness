---
title: A game started in the background must still end gracefully on kill
author: Nikita
date: 2026-12-24
branch: main
id: l-06155e35
scope: repo
status: active
src: agent
touches:
  - src/brp/exit.rs
  - tests/demos.rs
  - AGENTS.md
  - CHANGELOG.md
  - README.md
  - docs/agents/skills/playtest.md
  - src/lib.rs
  - src/mcp/mod.rs
---

## Decided
The harness installs its signal handler over SIGINT's old disposition when ctrlc refuses. A non-interactive shell starts a background job (`game &`, an agent's launcher) with SIGINT ignored; ctrlc (Bevy's TerminalCtrlCHandlerPlugin included) then refuses with "already installed", so SIGTERM kept its default and `kill` ended the run with no end in run.json.
A game's own listeners (a server's game port, a client's BRP port) are the game's flags and
defaults. The harness only reports them (`McpHarnessConfig::ports` → `client_info`,
`run.json`). Only the MCP port is searched (the configured one, then the next free ones).

## Tried and ruled out
Relying on Bevy's plugin alone: it logs "Skipping installing Ctrl+C handler" and adds its flag reader anyway, so nothing looks wrong until run.json is read after a kill.
A cross-process port allocator in the harness (a `ports` module that probed free ports and held
a lock file per port so simultaneous launches didn't collide). It worked, but the user dropped
it on 2026-12-25: run one server per machine and give a second one its port by hand; a fleet
of headless clients for an agent needs no BRP, since everything goes through MCP; humans
(Blender + Skein) keep a configurable BRP port with a sensible default.

## Watch out
ctrlc's "MultipleHandlers" means either a ctrlc handler exists or the OS disposition isn't the default; set_handler (overwrite) still refuses the first case, so it replaces only non-ctrlc dispositions. Test signals with the game launched in the background, not from an interactive terminal.

In the code: src/brp/exit.rs install_exit_signals; tests/demos.rs menu_ui_walkthrough (SIGTERM → run.json exit "error 130").
Probing a port and releasing it before the game binds races between processes: five p19
clients started together all chose BRP 15702 and four failed to bind it silently. Don't
reintroduce probe-then-bind for game ports.
