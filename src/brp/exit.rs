//! `game/exit` — ends the game the way closing it does (`AppExit`), so the run's `run.json`
//! records its end, kind, participants and summary (review_0004 D03: a killed game left
//! them null), and the termination signals that do the same.

use super::*;

/// How long after `game/exit` answers the app exits: the answer has to leave the listener
/// first, and the process ends soon after `AppExit`.
pub(crate) const EXIT_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// An exit `game/exit` asked for: when, and with what code.
#[derive(Resource)]
pub(crate) struct PendingExit {
    at: std::time::Instant,
    code: u8,
}

/// `game/exit` params.
#[derive(serde::Deserialize, Default)]
struct ExitParams {
    code: Option<u8>,
}

/// `game/exit` — `{"code": n}` (0 = success, the default). Answers `{exiting: true, code,
/// run_dir}`; the app writes `AppExit` [`EXIT_DELAY`] later, in real time (a paused or
/// stepped game exits too).
pub(crate) fn exit_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: ExitParams = parse_params(params.0)?;
    let code = params.code.unwrap_or(0);
    world.insert_resource(PendingExit {
        at: std::time::Instant::now() + EXIT_DELAY,
        code,
    });
    Ok(json!({
        "exiting": true,
        "code": code,
        "in_ms": EXIT_DELAY.as_millis() as u64,
        "run_dir": world
            .get_resource::<crate::run::RunPaths>()
            .map(|paths| paths.dir.display().to_string()),
    }))
}

/// Writes the `AppExit` a [`PendingExit`] asked for once it is due.
pub(crate) fn exit_when_due(pending: Option<Res<PendingExit>>, mut exits: MessageWriter<AppExit>) {
    let Some(pending) = pending else {
        return;
    };
    if std::time::Instant::now() >= pending.at {
        exits.write(match std::num::NonZero::new(pending.code) {
            None => AppExit::Success,
            Some(code) => AppExit::Error(code),
        });
    }
}

/// SIGINT, SIGTERM and SIGHUP (Ctrl+C and Ctrl+Break on Windows) end the game through
/// `AppExit`, as a closed window does: the run records its end. A second signal exits at
/// once (bevy's [`bevy::app::TerminalCtrlCHandlerPlugin`], exit code 130). That plugin is in
/// `DefaultPlugins`; a game without it (`MinimalPlugins`) gets the same handler here. The
/// harness enables `ctrlc`'s `termination` feature, so the handler hears SIGTERM and SIGHUP
/// too — what `kill` and a closed terminal send.
///
/// `ctrlc` (Bevy's plugin included) refuses when SIGINT isn't at its default disposition —
/// and a non-interactive shell starts a background job (`game &` in a script, an agent's
/// launcher) with SIGINT ignored. Nothing then heard SIGTERM either, and `kill` ended the
/// run with no record of its end. So after a refusal the harness installs the handler over
/// the old disposition: `ctrlc` still refuses when a `ctrlc` handler exists (the game's, or
/// Bevy's that worked), so only a non-`ctrlc` disposition — an ignored SIGINT, mostly — is
/// replaced.
#[cfg(any(unix, windows))]
pub(crate) fn install_exit_signals(app: &mut App) {
    use bevy::app::TerminalCtrlCHandlerPlugin;
    use bevy::app::ctrlc::{Error, set_handler, try_set_handler};
    let installed = match try_set_handler(TerminalCtrlCHandlerPlugin::gracefully_exit) {
        Ok(()) => true,
        Err(Error::MultipleHandlers) => {
            match set_handler(TerminalCtrlCHandlerPlugin::gracefully_exit) {
                Ok(()) => {
                    info!(
                        "signal handler set over SIGINT's old disposition (a background job starts \
                     with SIGINT ignored): SIGINT, SIGTERM and SIGHUP end the game gracefully"
                    );
                    true
                }
                Err(Error::MultipleHandlers) => {
                    debug!("a ctrlc signal handler is already set (bevy's or the game's)");
                    false
                }
                Err(error) => {
                    warn!("couldn't set a signal handler: {error}");
                    false
                }
            }
        }
        Err(error) => {
            warn!("couldn't set a signal handler: {error}");
            false
        }
    };
    // Bevy's plugin adds the flag's reader whether its own handler took or not.
    if installed && !app.is_plugin_added::<TerminalCtrlCHandlerPlugin>() {
        app.add_systems(Update, TerminalCtrlCHandlerPlugin::exit_on_flag);
    }
}
