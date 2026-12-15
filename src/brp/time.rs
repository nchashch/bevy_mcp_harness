//! `game/time` — pause, resume, speed, and frame-exact stepping of the game clock. An agent
//! thinks for seconds between calls; a real-time game would play on without it. Paused, the
//! agent looks as long as it likes, then advances exactly N frames — the tool-assisted
//! speedrun loop (look, set inputs, advance, look).
//!
//! What "paused" means: `Time<Virtual>` (the `Time` systems read by default, and the source of
//! `Time<Fixed>`) stops advancing. Frames keep running — rendering, UI, picking, input, and
//! these tools all work — but every `delta` is zero and `FixedUpdate` doesn't run, so
//! time-driven gameplay freezes. Game logic that moves a fixed amount per frame without
//! reading `Time` is NOT paused; nothing outside the game can stop that.
//!
//! Stepping: the request unpauses with `TimeUpdateStrategy::ManualDuration(frame_ms)` — each
//! frame advances the clock by exactly `frame_ms`, however long the frame really took — and
//! [`advance_frame_step`] (in `Last`) re-pauses after N frames and restores the strategy. So a
//! step is deterministic: the same N frames of the same length, whether the machine renders
//! at 300 fps or 20. `Time<Real>` follows the manual durations during the step and jumps back
//! to the wall clock after it.

use super::*;
use bevy::time::{TimeUpdateStrategy, Virtual};

/// The most frames one step advances (a minute at 60 fps).
pub(crate) const MAX_STEP_FRAMES: u32 = 3600;

/// An in-progress `step` (see [`time_method`]).
#[derive(Resource, Default)]
pub(crate) struct FrameStep {
    remaining: u32,
    /// Keys pressed for the step, released when it ends.
    release: Vec<KeyCode>,
    /// The `TimeUpdateStrategy` before the step, restored after it.
    previous: Option<TimeUpdateStrategy>,
}

/// `game/time` params (see [`time_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct TimeParams {
    action: Option<String>,
    speed: Option<f64>,
    frames: Option<u32>,
    frame_ms: Option<f64>,
    hold_keys: Option<Vec<String>>,
}

/// `game/time` — `{"action": …}`:
/// - `status` (default): `{paused, speed, elapsed_secs, frame, stepping}` — `stepping` is the
///   frames still to run of a step in progress (0 = none).
/// - `pause` / `resume`: stop / restart the game clock (cancels a step in progress).
/// - `speed` + `"speed": 0.25`: clock speed relative to real time (0..=100).
/// - `step` + `"frames": N` (1..=3600, default 1), optional `"frame_ms"` (each frame's clock
///   advance, default 1000/60, 1..=1000) and `"hold_keys": ["KeyW", …]` (pressed for the step,
///   released when it ends — the press lands on the first stepped frame, so `just_pressed`
///   fires there). Returns at once; poll `status` until `stepping` is 0 (the MCP
///   `step_frames` tool does). Ends paused.
///
/// Every answer carries the status.
pub(crate) fn time_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    let params: TimeParams = parse_params(params.0)?;
    if !world.contains_resource::<Time<Virtual>>() {
        return Err(BrpError::internal("this host has no TimePlugin: there is no game clock"));
    }
    match params.action.as_deref().unwrap_or("status") {
        "status" => {}
        "pause" => {
            end_step(world);
            world.resource_mut::<Time<Virtual>>().pause();
        }
        "resume" => {
            end_step(world);
            world.resource_mut::<Time<Virtual>>().unpause();
        }
        "speed" => {
            let speed = params.speed.ok_or_else(|| invalid_params("speed: missing (0..=100)"))?;
            // `set_relative_speed_f64` panics on a negative or non-finite speed.
            if !(speed.is_finite() && (0.0..=100.0).contains(&speed)) {
                return Err(invalid_params(format!("speed: {speed} is not in 0..=100")));
            }
            world.resource_mut::<Time<Virtual>>().set_relative_speed_f64(speed);
        }
        "step" => start_step(world, &params)?,
        other => {
            return Err(invalid_params(format!(
                "action: unknown {other:?} (status | pause | resume | speed | step)"
            )));
        }
    }
    Ok(time_status(world))
}

fn start_step(world: &mut World, params: &TimeParams) -> Result<(), BrpError> {
    use bevy::input::keyboard::KeyboardInput;
    if world.get_resource::<FrameStep>().is_some_and(|step| step.remaining > 0) {
        return Err(invalid_params("a step is already running; poll status until stepping is 0"));
    }
    let frames = params.frames.unwrap_or(1);
    if !(1..=MAX_STEP_FRAMES).contains(&frames) {
        return Err(invalid_params(format!("frames: {frames} is not in 1..={MAX_STEP_FRAMES}")));
    }
    let frame_ms = params.frame_ms.unwrap_or(1000.0 / 60.0);
    if !(frame_ms.is_finite() && (1.0..=1000.0).contains(&frame_ms)) {
        return Err(invalid_params(format!("frame_ms: {frame_ms} is not in 1..=1000")));
    }
    let keys: Vec<(KeyCode, String)> = params
        .hold_keys
        .iter()
        .flatten()
        .map(|name| {
            serde_json::from_value::<KeyCode>(json!(name))
                .map(|key| (key, name.clone()))
                .map_err(|_| invalid_params(format!("hold_keys: unknown key {name:?}")))
        })
        .collect::<Result<_, _>>()?;
    if !keys.is_empty() {
        require_messages::<KeyboardInput>(world, "InputPlugin")?;
    }
    let window = input_window(world);
    let shift = shift_held(world) || keys.iter().any(|(key, _)| matches!(key, KeyCode::ShiftLeft | KeyCode::ShiftRight));
    for (key, name) in &keys {
        world.write_message(keyboard_message(*key, name, true, shift, window));
    }
    // `TimeUpdateStrategy` isn't `Clone`: take it out, put it back in `end_step`.
    let previous = world.remove_resource::<TimeUpdateStrategy>();
    world.insert_resource(TimeUpdateStrategy::ManualDuration(std::time::Duration::from_secs_f64(
        frame_ms / 1000.0,
    )));
    world.resource_mut::<Time<Virtual>>().unpause();
    world.insert_resource(FrameStep {
        remaining: frames,
        release: keys.into_iter().map(|(key, _)| key).collect(),
        previous,
    });
    Ok(())
}

/// Finishes a step: pauses the clock, restores the time strategy, releases the held keys. A
/// no-op when no step is running.
fn end_step(world: &mut World) {
    let Some(mut step) = world.get_resource_mut::<FrameStep>() else {
        return;
    };
    if step.remaining == 0 && step.previous.is_none() && step.release.is_empty() {
        return;
    }
    step.remaining = 0;
    let previous = step.previous.take();
    let release = std::mem::take(&mut step.release);
    // `time_system` reads the strategy every frame: never leave it missing.
    world.insert_resource(previous.unwrap_or_default());
    world.resource_mut::<Time<Virtual>>().pause();
    let window = input_window(world);
    for key in release {
        let name = serde_json::to_value(key)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        world.write_message(keyboard_message(key, &name, false, false, window));
    }
}

/// Counts a running step down, once per frame in `Last`; re-pauses after its last frame.
pub(crate) fn advance_frame_step(world: &mut World) {
    let Some(mut step) = world.get_resource_mut::<FrameStep>() else {
        return;
    };
    if step.remaining == 0 {
        return;
    }
    step.remaining -= 1;
    if step.remaining == 0 {
        end_step(world);
    }
}

fn time_status(world: &World) -> serde_json::Value {
    let time = world.resource::<Time<Virtual>>();
    json!({
        "paused": time.is_paused(),
        "speed": time.relative_speed_f64(),
        "elapsed_secs": time.elapsed_secs_f64(),
        "frame": world.get_resource::<bevy::diagnostic::FrameCount>().map(|frame| frame.0),
        "stepping": world.get_resource::<FrameStep>().map_or(0, |step| step.remaining),
    })
}
