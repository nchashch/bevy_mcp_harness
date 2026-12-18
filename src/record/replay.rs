//! Replay: run the session's frames again, in the same build, and stop at the first frame
//! whose state digest differs.
//!
//! Each frame, before bevy's time update, [`drive`] sets `Time<Real>`'s delta to the recorded
//! one (`TimeUpdateStrategy::ManualDuration`) and `Time<Virtual>`'s pause and speed to the
//! recorded ones, so `Time<Virtual>` and the `FixedUpdate` accumulator advance exactly as they
//! did, and injects the frame's recorded input. Live input is dropped first: the replay is the
//! only player. Tool calls are not run again: their input and time effects are what was
//! recorded (a `game/set` writes the world directly and is not reproduced — ADR 0019, open
//! question 1). In `Last`, [`check`] compares the digest.
//!
//! When the session ends, or a digest differs, replay detaches: time and input are live again
//! and the game plays on from there.

use std::path::Path;
use std::time::Duration;

use bevy::input::keyboard::{KeyboardFocusLost, KeyboardInput};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::prelude::*;
use bevy::time::{TimeSystems, TimeUpdateStrategy};
use bevy::window::PrimaryWindow;
use serde_json::Value;

use super::format::{self, Entry, FrameRecord, RecordedInput};
use super::{FrameLog, Phase, RecordSeed, RecordSystems, exit_with, replaying};

#[derive(Resource)]
struct Replay {
    frames: Vec<FrameRecord>,
    digests_matched: u64,
}

pub(super) fn install(app: &mut App, dir: &Path) {
    let (header, frames) = format::read_session(dir).unwrap_or_else(|err| exit_with(&err));
    let build = format::build_id()
        .unwrap_or_else(|err| exit_with(&format!("hashing the executable: {err}")));
    if header.build != build {
        exit_with(&format!(
            "{} was recorded by build {} of {}; this is build {build}. A session replays only \
             in the build that recorded it.",
            dir.display(),
            header.build,
            header.game
        ));
    }
    info!("replaying {} frames from {}", frames.len(), dir.display());
    app.insert_resource(RecordSeed(header.seed))
        .insert_resource(Phase::Replaying)
        .insert_resource(Replay {
            frames,
            digests_matched: 0,
        })
        .add_systems(First, drive.before(TimeSystems).run_if(replaying))
        .add_systems(Last, check.in_set(RecordSystems::Digest).run_if(replaying));
}

fn drive(world: &mut World) {
    let index = world.resource::<FrameLog>().index as usize;
    let Some(frame) = world.resource::<Replay>().frames.get(index) else {
        detach(world, index as u64, false);
        return;
    };
    let dt = Duration::from_nanos(frame.dt_ns);
    let (paused, speed) = (frame.paused, frame.speed.unwrap_or(1.0));
    let inputs = frame.inputs.clone();

    world.insert_resource(TimeUpdateStrategy::ManualDuration(dt));
    let mut time = world.resource_mut::<Time<Virtual>>();
    if paused {
        time.pause();
    } else {
        time.unpause();
    }
    if time.relative_speed_f64() != speed {
        time.set_relative_speed_f64(speed);
    }
    drop_live_input(world);
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .unwrap_or(Entity::PLACEHOLDER);
    for input in inputs {
        inject(world, input, window);
    }
}

fn check(world: &mut World) {
    let index = world.resource::<FrameLog>().index;
    let Some(frame) = world.resource::<Replay>().frames.get(index as usize) else {
        return;
    };
    let recorded_digest = frame.digest.clone();
    for entry in &frame.entries {
        match entry {
            Entry::Note(note) => {
                let names: Vec<_> = note
                    .entities
                    .iter()
                    .filter_map(|e| e.name.as_deref())
                    .collect();
                info!(
                    "frame {index}: {} noted {:?} about {names:?}",
                    note.author, note.text
                );
            }
            Entry::Tool { method, ok, .. } => {
                debug!("frame {index}: tool {method} (ok: {ok}) — not run again");
            }
            _ => {}
        }
    }

    if let Some(recorded) = recorded_digest {
        let Some(live) = super::digest(world) else {
            warn!(
                "the session has digests but the game registered none: replay can't check itself"
            );
            world.resource_mut::<FrameLog>().index += 1;
            return;
        };
        if live != recorded {
            for difference in differences(&recorded, &live) {
                error!("frame {index}: {difference}");
            }
            detach(world, index, true);
            return;
        }
        world.resource_mut::<Replay>().digests_matched += 1;
    }
    world.resource_mut::<FrameLog>().index += 1;
}

/// The result of a replay, for whoever ran it (a test, a tool).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReplayEnded {
    pub frame: u64,
    pub diverged: bool,
    pub digests_matched: u64,
}

/// Stops replaying: live time and live input from here on.
fn detach(world: &mut World, frame: u64, diverged: bool) {
    let matched = world.resource::<Replay>().digests_matched;
    world.resource_mut::<Time<Virtual>>().unpause();
    world.insert_resource(TimeUpdateStrategy::Automatic);
    world.insert_resource(Phase::Detached);
    world.insert_resource(ReplayEnded {
        frame,
        diverged,
        digests_matched: matched,
    });
    let what = if diverged { "diverged" } else { "finished" };
    info!(
        "replay {what} at frame {frame}, {matched} digests matched. The game is on live input now."
    );
}

/// Input from the window or an agent during replay. The replayed frames are the only input.
fn drop_live_input(world: &mut World) {
    world.resource_mut::<Messages<KeyboardInput>>().clear();
    world.resource_mut::<Messages<MouseButtonInput>>().clear();
    world.resource_mut::<Messages<MouseMotion>>().clear();
    world.resource_mut::<Messages<MouseWheel>>().clear();
    world.resource_mut::<Messages<KeyboardFocusLost>>().clear();
}

fn inject(world: &mut World, input: RecordedInput, window: Entity) {
    match input {
        RecordedInput::Key {
            code,
            logical,
            state,
            text,
            repeat,
        } => {
            world.write_message(KeyboardInput {
                key_code: code,
                logical_key: logical,
                state,
                text: text.map(Into::into),
                repeat,
                window,
            });
        }
        RecordedInput::MouseButton { button, state } => {
            world.write_message(MouseButtonInput {
                button,
                state,
                window,
            });
        }
        RecordedInput::MouseMotion { delta } => {
            world.write_message(MouseMotion { delta });
        }
        RecordedInput::MouseWheel { unit, x, y, phase } => {
            world.write_message(MouseWheel {
                unit,
                x,
                y,
                window,
                phase,
            });
        }
        RecordedInput::KeyboardFocusLost => {
            world.write_message(KeyboardFocusLost);
        }
    }
}

/// The digest's top-level values that differ, as "name: recorded …, replay …".
fn differences(recorded: &Value, live: &Value) -> Vec<String> {
    let (Value::Object(recorded), Value::Object(live)) = (recorded, live) else {
        return vec![format!("digest: recorded {recorded}, replay {live}")];
    };
    let mut names: Vec<&String> = recorded.keys().chain(live.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter(|name| recorded.get(*name) != live.get(*name))
        .map(|name| {
            let show = |value: Option<&Value>| value.map_or("absent".to_owned(), Value::to_string);
            format!(
                "{name}: recorded {}, replay {}",
                show(recorded.get(name)),
                show(live.get(name))
            )
        })
        .collect()
}
