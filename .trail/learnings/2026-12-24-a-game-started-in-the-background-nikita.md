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
---

## Decided
The harness installs its signal handler over SIGINT's old disposition when ctrlc refuses. A non-interactive shell starts a background job (`game &`, an agent's launcher) with SIGINT ignored; ctrlc (Bevy's TerminalCtrlCHandlerPlugin included) then refuses with "already installed", so SIGTERM kept its default and `kill` ended the run with no end in run.json.

## Tried and ruled out
Relying on Bevy's plugin alone: it logs "Skipping installing Ctrl+C handler" and adds its flag reader anyway, so nothing looks wrong until run.json is read after a kill.

## Watch out
ctrlc's "MultipleHandlers" means either a ctrlc handler exists or the OS disposition isn't the default; set_handler (overwrite) still refuses the first case, so it replaces only non-ctrlc dispositions. Test signals with the game launched in the background, not from an interactive terminal.

In the code: src/brp/exit.rs install_exit_signals; tests/demos.rs menu_ui_walkthrough (SIGTERM → run.json exit "error 130").
