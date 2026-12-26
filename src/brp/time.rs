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
//!
//! A step can also carry a frame-indexed **input script** (what a TAS input file is: "W down on
//! frame 0, Space on frame 12"), **record** values every frame (a trajectory instead of a
//! screenshot per frame), and stop early **until** a condition holds. Frame `k` of a step is the
//! `k`-th frame that runs after the request: script entries for frame `k` are injected so that
//! frame's `PreUpdate` reads them (entries for frame 0 with the request, later ones in `Last` of
//! frame `k - 1`), and recording / the condition read the world in `Last` of frame `k`, after
//! the game's `Update`.

use super::*;
use bevy::time::{TimeUpdateStrategy, Virtual};

/// Triggered whenever the harness changes the game clock (`Time<Virtual>`): from the
/// `time_control` / `step_frames` MCP tools, the playtest overlay (F4 open/close, Pause,
/// Resume, Step), or a quick capture (F5).
///
/// Observe it with `app.add_observer(|event: On<HarnessTimeEvent>, ...| ...)` to mirror
/// pause/resume or speed changes outside `Time<Virtual>` — for example, sending a
/// pause/unpause message to an authoritative game server, or muting real-time audio.
///
/// Only actual state transitions fire: `Paused` and `Resumed` strictly track changes of
/// `Time<Virtual>::is_paused()`, and `SpeedChanged` fires only when the relative speed
/// changes.
#[derive(Event, Clone, Copy, Debug, PartialEq)]
pub enum HarnessTimeEvent {
    /// The harness paused `Time<Virtual>`. `stepping` is `true` when re-pausing at the end
    /// of a `step_frames` run.
    Paused { stepping: bool },
    /// The harness resumed `Time<Virtual>`. `stepping` is `true` when unpausing only for a
    /// `step_frames` run.
    Resumed { stepping: bool },
    /// The harness changed `Time<Virtual>`'s relative speed (`0.0..=100.0`).
    SpeedChanged { speed: f64 },
}

fn set_paused(world: &mut World, paused: bool, stepping: bool) {
    let mut time = world.resource_mut::<Time<Virtual>>();
    if time.is_paused() == paused {
        return;
    }
    if paused {
        time.pause();
    } else {
        time.unpause();
    }
    world.trigger(if paused {
        HarnessTimeEvent::Paused { stepping }
    } else {
        HarnessTimeEvent::Resumed { stepping }
    });
}

/// The most frames one step advances (a minute at 60 fps).
pub(crate) const MAX_STEP_FRAMES: u32 = 3600;
/// The most entries one step's input script holds.
pub(crate) const MAX_SCRIPT_ENTRIES: usize = 2000;
/// The most values one step records.
pub(crate) const MAX_RECORDED: usize = 16;

/// An in-progress `step` (see [`time_method`]), and the report of the last finished one.
#[derive(Resource, Default)]
pub(crate) struct FrameStep {
    remaining: u32,
    /// The step's length in frames.
    total: u32,
    /// Keys pressed for the step, released when it ends.
    release: Vec<KeyCode>,
    /// The `TimeUpdateStrategy` before the step, restored after it.
    previous: Option<TimeUpdateStrategy>,
    /// Input script entries still to inject, in frame order.
    script: std::collections::VecDeque<ScriptedCall>,
    /// Watched values and their readings so far (the first before frame 0).
    record: Vec<(ResolvedValue, Vec<serde_json::Value>)>,
    /// Stop early once this holds.
    until: Option<StepCondition>,
    /// Problems during the step: a scripted input the game refused, a recorded value that
    /// disappeared.
    errors: Vec<String>,
    /// What the last finished step did (see `report`).
    report: Option<serde_json::Value>,
}

impl FrameStep {
    /// A step is running: virtual time is unpaused only for it (the game is still paused
    /// for a person looking at it).
    #[cfg_attr(not(feature = "overlay"), allow(dead_code))]
    pub(crate) fn running(&self) -> bool {
        self.remaining > 0
    }
}

/// One scripted input: a device call injected for frame `frame` of the step.
#[derive(Clone)]
pub(crate) struct ScriptedCall {
    frame: u32,
    device: &'static str,
    params: serde_json::Value,
}

/// A step's stop condition.
struct StepCondition {
    value: ResolvedValue,
    op: String,
    expected: serde_json::Value,
}

/// `until` params: a value (as [`ValueRef`]), an op, and the value to compare with.
#[derive(serde::Deserialize)]
pub(crate) struct UntilParams {
    #[serde(flatten)]
    target: ValueRef,
    op: Option<String>,
    value: serde_json::Value,
}

/// `game/time` params (see [`time_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct TimeParams {
    action: Option<String>,
    speed: Option<f64>,
    frames: Option<u32>,
    frame_ms: Option<f64>,
    hold_keys: Option<Vec<String>>,
    inputs: Option<Vec<serde_json::Value>>,
    record: Option<Vec<ValueRef>>,
    until: Option<UntilParams>,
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
///   `step_frames` tool does). Ends paused. Optional:
///   - `"inputs": [{"frame": 12, "keyboard": {"key": "Space"}}, {"frame": 15, "mouse":
///     {"input": "motion", "dx": 40}}, …]` — a frame-indexed script; each entry is one
///     `keyboard` / `mouse` / `gamepad` call with that method's params, injected so that frame
///     reads it. Keys pressed by the script stay pressed until the script releases them.
///   - `"record": [{"entity": id, "component": "Transform", "path": ".translation.x"}, {"resource":
///     "Score"}]` — read each value before the first frame and after every frame.
///   - `"until": {"entity": id, "component": "Transform", "path": ".translation.y", "op": "lt",
///     "value": 0}` — stop after the first frame on which it holds (`op`: eq | ne | gt | gte |
///     lt | lte, default eq).
/// - `report`: what the last finished step did: `{frames_run, stopped_by: "frames" | "until" |
///   "cancelled", recorded: [{entity|resource, component, path, values}], errors}`.
///
/// Every answer carries the status.
pub(crate) fn time_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: TimeParams = parse_params(params.0)?;
    if !world.contains_resource::<Time<Virtual>>() {
        return Err(MethodError::internal(
            "this host has no TimePlugin: there is no game clock",
        ));
    }
    match params.action.as_deref().unwrap_or("status") {
        "status" => {}
        "pause" => {
            end_step(world, "cancelled", false);
            set_paused(world, true, false);
        }
        "resume" => {
            end_step(world, "cancelled", false);
            set_paused(world, false, false);
        }
        "speed" => {
            let speed = params
                .speed
                .ok_or_else(|| invalid_params("speed: missing (0..=100)"))?;
            // `set_relative_speed_f64` panics on a negative or non-finite speed.
            if !(speed.is_finite() && (0.0..=100.0).contains(&speed)) {
                return Err(invalid_params(format!("speed: {speed} is not in 0..=100")));
            }
            let mut time = world.resource_mut::<Time<Virtual>>();
            if time.relative_speed_f64() != speed {
                time.set_relative_speed_f64(speed);
                world.trigger(HarnessTimeEvent::SpeedChanged { speed });
            }
        }
        "step" => start_step(world, params)?,
        "report" => {
            let report = world
                .get_resource::<FrameStep>()
                .and_then(|step| step.report.clone());
            return Ok(json!({"report": report, "status": time_status(world)}));
        }
        other => {
            return Err(invalid_params(format!(
                "action: unknown {other:?} (status | pause | resume | speed | step | report)"
            )));
        }
    }
    Ok(time_status(world))
}

fn start_step(world: &mut World, params: TimeParams) -> Result<(), MethodError> {
    use bevy::input::keyboard::KeyboardInput;
    if world
        .get_resource::<FrameStep>()
        .is_some_and(|step| step.remaining > 0)
    {
        return Err(invalid_params(
            "a step is already running; poll status until stepping is 0",
        ));
    }
    let frames = params.frames.unwrap_or(1);
    if !(1..=MAX_STEP_FRAMES).contains(&frames) {
        return Err(invalid_params(format!(
            "frames: {frames} is not in 1..={MAX_STEP_FRAMES}"
        )));
    }
    let frame_ms = params.frame_ms.unwrap_or(1000.0 / 60.0);
    if !(frame_ms.is_finite() && (1.0..=1000.0).contains(&frame_ms)) {
        return Err(invalid_params(format!(
            "frame_ms: {frame_ms} is not in 1..=1000"
        )));
    }
    let keys: Vec<(KeyCode, String)> = params
        .hold_keys
        .iter()
        .flatten()
        .map(|name| {
            super::input::parse_key(name)
                .map(|key| (key, name.clone()))
                .map_err(|err| invalid_params(format!("hold_keys: {}", err.message)))
        })
        .collect::<Result<_, _>>()?;
    if !keys.is_empty() {
        require_messages::<KeyboardInput>(world, "InputPlugin")?;
    }
    let mut script = parse_script(params.inputs.unwrap_or_default(), frames)?;
    let record = params.record.unwrap_or_default();
    if record.len() > MAX_RECORDED {
        return Err(invalid_params(format!(
            "record: at most {MAX_RECORDED} values"
        )));
    }
    let record = record
        .iter()
        .map(|value| {
            let resolved = value.resolve(world)?;
            let first = resolved.read(world).map_err(invalid_params)?;
            Ok((resolved, vec![first]))
        })
        .collect::<Result<Vec<_>, MethodError>>()?;
    let until = params
        .until
        .map(|until| {
            let op = until.op.unwrap_or_else(|| "eq".to_owned());
            let value = until.target.resolve(world)?;
            // Checks the op and the operand types now, on the current value.
            let current = value.read(world).map_err(invalid_params)?;
            crate::compare::compare_op(&op, &current, &until.value).map_err(invalid_params)?;
            Ok::<_, MethodError>(StepCondition {
                value,
                op,
                expected: until.value,
            })
        })
        .transpose()?;
    let window = input_window(world);
    let shift = shift_held(world)
        || keys
            .iter()
            .any(|(key, _)| matches!(key, KeyCode::ShiftLeft | KeyCode::ShiftRight));
    for (key, name) in &keys {
        world.write_message(keyboard_message(*key, name, true, shift, window));
    }
    let mut errors = Vec::new();
    while script.front().is_some_and(|call| call.frame == 0) {
        let call = script.pop_front().expect("checked");
        if let Err(err) = run_device_call(world, call.device, call.params) {
            errors.push(format!("frame 0 {}: {}", call.device, err.message));
        }
    }
    // `TimeUpdateStrategy` isn't `Clone`: take it out, put it back in `end_step`.
    let previous = world.remove_resource::<TimeUpdateStrategy>();
    world.insert_resource(TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_secs_f64(frame_ms / 1000.0),
    ));
    world.insert_resource(FrameStep {
        remaining: frames,
        total: frames,
        release: keys.into_iter().map(|(key, _)| key).collect(),
        previous,
        script,
        record,
        until,
        errors,
        report: None,
    });
    set_paused(world, false, true);
    Ok(())
}

/// Parses and validates a step's input script: `{"frame": n, "<device>": {params}}` entries,
/// `n < frames`, one device each, every call checked like the method would. Sorted by frame
/// (stable: entries for one frame keep their order).
fn parse_script(
    entries: Vec<serde_json::Value>,
    frames: u32,
) -> Result<std::collections::VecDeque<ScriptedCall>, MethodError> {
    if entries.len() > MAX_SCRIPT_ENTRIES {
        return Err(invalid_params(format!(
            "inputs: at most {MAX_SCRIPT_ENTRIES} entries"
        )));
    }
    let mut script = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let serde_json::Value::Object(mut entry) = entry else {
            return Err(invalid_params(format!("inputs[{index}]: not an object")));
        };
        let frame = entry
            .remove("frame")
            .and_then(|frame| frame.as_u64())
            .ok_or_else(|| invalid_params(format!("inputs[{index}]: missing frame (0-based)")))?;
        if frame >= u64::from(frames) {
            return Err(invalid_params(format!(
                "inputs[{index}]: frame {frame} is past the step's {frames} frames"
            )));
        }
        let mut devices = ["keyboard", "mouse", "gamepad"]
            .into_iter()
            .filter_map(|device| entry.remove(device).map(|params| (device, params)));
        let (Some((device, params)), None) = (devices.next(), devices.next()) else {
            return Err(invalid_params(format!(
                "inputs[{index}]: exactly one of keyboard | mouse | gamepad"
            )));
        };
        if let Some(extra) = entry.keys().next() {
            return Err(invalid_params(format!(
                "inputs[{index}]: unknown field {extra:?}"
            )));
        }
        validate_device_call(device, &params)
            .map_err(|err| invalid_params(format!("inputs[{index}].{device}: {}", err.message)))?;
        script.push(ScriptedCall {
            frame: frame as u32,
            device,
            params,
        });
    }
    script.sort_by_key(|call| call.frame);
    Ok(script.into())
}

/// Finishes a step: optionally pauses the clock, restores the time strategy, releases the
/// held keys, and files the report. A no-op when no step is running.
fn end_step(world: &mut World, stopped_by: &str, pause: bool) {
    let Some(mut step) = world.get_resource_mut::<FrameStep>() else {
        return;
    };
    if step.remaining == 0 && step.previous.is_none() && step.release.is_empty() {
        return;
    }
    let frames_run = step.total - step.remaining;
    let recorded: Vec<serde_json::Value> = std::mem::take(&mut step.record)
        .into_iter()
        .map(|(value, values)| {
            let mut entry = value.label;
            entry["values"] = json!(values);
            entry
        })
        .collect();
    let mut errors = std::mem::take(&mut step.errors);
    if errors.len() > 20 {
        let more = errors.len() - 20;
        errors.truncate(20);
        errors.push(format!("… and {more} more"));
    }
    let mut report = json!({"frames_run": frames_run, "stopped_by": stopped_by});
    if !recorded.is_empty() {
        report["recorded"] = json!(recorded);
    }
    if !errors.is_empty() {
        report["errors"] = json!(errors);
    }
    step.report = Some(report);
    step.script.clear();
    step.until = None;
    step.remaining = 0;
    let previous = step.previous.take();
    let release = std::mem::take(&mut step.release);
    // `time_system` reads the strategy every frame: never leave it missing.
    world.insert_resource(previous.unwrap_or_default());
    let window = input_window(world);
    for key in release {
        let name = serde_json::to_value(key)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        world.write_message(keyboard_message(key, &name, false, false, window));
    }
    if pause {
        set_paused(world, true, true);
    }
}

/// Runs a step's per-frame work in `Last`: records the watched values, checks the stop
/// condition, counts down (re-pausing after the last frame), and injects the script entries
/// for the next frame.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn advance_frame_step(world: &mut World) {
    let Some(step) = world.get_resource::<FrameStep>() else {
        return;
    };
    if step.remaining == 0 {
        return;
    }
    let frame = step.total - step.remaining;
    // Read before mutating: the reads borrow the world immutably.
    let readings: Vec<Result<serde_json::Value, String>> = step
        .record
        .iter()
        .map(|(value, _)| value.read(world))
        .collect();
    let until_met = step.until.as_ref().map(|condition| {
        condition.value.read(world).and_then(|current| {
            crate::compare::compare_op(&condition.op, &current, &condition.expected)
        })
    });
    let mut step = world.resource_mut::<FrameStep>();
    let step = &mut *step;
    for ((value, values), reading) in step.record.iter_mut().zip(readings) {
        match reading {
            Ok(reading) => values.push(reading),
            Err(err) => {
                values.push(serde_json::Value::Null);
                step.errors
                    .push(format!("frame {frame}: {}: {err}", value.label));
            }
        }
    }
    step.remaining -= 1;
    match until_met {
        Some(Ok(true)) => return end_step(world, "until", true),
        Some(Err(err)) => step.errors.push(format!("frame {frame}: until: {err}")),
        _ => {}
    }
    if step.remaining == 0 {
        return end_step(world, "frames", true);
    }
    let next = frame + 1;
    let mut due = Vec::new();
    while step.script.front().is_some_and(|call| call.frame == next) {
        due.push(step.script.pop_front().expect("checked"));
    }
    for call in due {
        if let Err(err) = run_device_call(world, call.device, call.params) {
            world
                .resource_mut::<FrameStep>()
                .errors
                .push(format!("frame {next} {}: {}", call.device, err.message));
        }
    }
}

fn time_status(world: &World) -> serde_json::Value {
    let time = world.resource::<Time<Virtual>>();
    json!({
        "paused": time.is_paused(),
        "speed": time.relative_speed_f64(),
        "elapsed_secs": time.elapsed_secs_f64(),
        // The game's frame (`GameFrame`: updates with the clock running), and every update.
        "frame": world.get_resource::<crate::GameFrame>().map(|frame| frame.0),
        "updates": world.get_resource::<bevy::diagnostic::FrameCount>().map(|frame| frame.0),
        "stepping": world.get_resource::<FrameStep>().map_or(0, |step| step.remaining),
    })
}
