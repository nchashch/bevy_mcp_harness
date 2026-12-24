//! The in-process playtest agent (feature `agent`, ADR 0025): `--playtest <file.toml>` plays
//! a declarative playtest inside the game's process. It speaks MCP to the game over an
//! in-memory pipe, as an external agent does over HTTP, and writes into the run folder:
//! - `agent/report.json`;
//! - `agent/transcript.jsonl`;
//! - `agent/agent.json`;
//! - the run's `usage` and `playtest` in `run.json`.
//!
//! The loop runs on a thread and tokio runtime of its own, never on Bevy's.

mod definition;
mod model;
mod runner;

use std::path::Path;

use bevy::prelude::*;

/// Loads the definition and starts the agent. A definition that can't be read ends the game
/// with exit code 2: a headless playtest game left running would wait forever.
pub(crate) fn start(app: &mut App, tools: crate::mcp::ToolsFactory, path: &Path) {
    let loaded = match definition::load(path) {
        Ok(loaded) => loaded,
        Err(error) => {
            error!("{error}");
            app.add_systems(Startup, |mut exit: MessageWriter<AppExit>| {
                exit.write(AppExit::from_code(2));
            });
            return;
        }
    };
    let outputs = runner::Outputs {
        run_dir: app.world().resource::<crate::run::RunPaths>().dir.clone(),
        usage: app.world().resource::<crate::run::AgentUsage>().clone(),
        sections: app.world().resource::<crate::run::RunSections>().clone(),
    };
    info!(
        "playtest {} ({}, model {} via {})",
        loaded.definition.playtest.name,
        loaded.path.display(),
        loaded.definition.model.model,
        loaded.definition.model.provider
    );
    let started = std::thread::Builder::new()
        .name("playtest-agent".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    error!("playtest agent: no tokio runtime: {error}");
                    return;
                }
            };
            runtime.block_on(runner::run(tools, loaded, outputs));
        });
    if let Err(error) = started {
        error!("playtest agent: the thread didn't start: {error}");
    }
}
