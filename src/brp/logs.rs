//! `game/logs` — what the game logged, from the [`crate::LogBuffer`] the host's `LogPlugin`
//! feeds (see `crate::logs`). Each client reads on from where it last stopped, so a poll
//! after an action answers "what did the game say since then".

use super::*;
use crate::logs::{LogBuffer, LogEntry};
use bevy::log::tracing::Level;

/// The most entries one `game/logs` answer carries.
pub(crate) const MAX_LOG_ENTRIES: usize = 500;

/// Where each client stopped reading (the last `seq` it was served).
#[derive(Resource, Default)]
pub(crate) struct LogCursors(pub(crate) PerClient<u64>);

/// `game/logs` params (see [`logs_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct LogsParams {
    since: Option<u64>,
    level: Option<String>,
    contains: Option<String>,
    target: Option<String>,
    limit: Option<usize>,
    client: Option<String>,
}

/// `game/logs` — captured log entries newer than the client's last read (or `since`, a `seq`),
/// at `level` or more severe (`error` | `warn` — the default — | `info` | `debug` | `trace`),
/// optionally filtered by `contains` (message substring) and `target` (module path substring),
/// at most `limit` (default 50, ≤ 500) — the most recent ones when more match. Answers
/// `{entries: [{seq, frame, level, target, message}], next, omitted, missed}`: `next` is the
/// cursor (the newest `seq` seen), `omitted` the matches past `limit`, `missed` how many
/// entries scrolled out of the buffer unread. The client's cursor moves to `next`.
pub(crate) fn logs_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: LogsParams = parse_params(params.0)?;
    let client = client_key(params.client)?;
    let min_level = match params
        .level
        .as_deref()
        .unwrap_or("warn")
        .to_lowercase()
        .as_str()
    {
        "error" => Level::ERROR,
        "warn" | "warning" => Level::WARN,
        "info" => Level::INFO,
        "debug" => Level::DEBUG,
        "trace" => Level::TRACE,
        other => {
            return Err(invalid_params(format!(
                "level: unknown {other:?} (error | warn | info | debug | trace)"
            )));
        }
    };
    let limit = params.limit.unwrap_or(50).clamp(1, MAX_LOG_ENTRIES);
    let Some(buffer) = world.get_resource::<LogBuffer>().cloned() else {
        return Err(MethodError::internal(
            "log capture is off: the host passes the harness's layer to LogPlugin — \
             `LogPlugin { custom_layer: bevy_mcp_harness::log_capture_layer, .. }`",
        ));
    };
    let mut cursors = world.get_resource_or_init::<LogCursors>();
    let since = params.since.unwrap_or_else(|| *cursors.0.slot(&client));
    let contains = params.contains.map(|needle| needle.to_lowercase());
    let target = params.target.map(|needle| needle.to_lowercase());
    let ring = buffer
        .ring
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let oldest = ring
        .entries
        .front()
        .map_or(ring.last_seq + 1, |entry| entry.seq);
    let missed = oldest.saturating_sub(since + 1);
    // `Level` orders by verbosity: ERROR < WARN < … < TRACE.
    let matching: Vec<&LogEntry> = ring
        .entries
        .iter()
        .filter(|entry| entry.seq > since && entry.level <= min_level)
        .filter(|entry| {
            contains
                .as_ref()
                .is_none_or(|needle| entry.message.to_lowercase().contains(needle))
        })
        .filter(|entry| {
            target
                .as_ref()
                .is_none_or(|needle| entry.target.to_lowercase().contains(needle))
        })
        .collect();
    let omitted = matching.len().saturating_sub(limit);
    let entries: Vec<serde_json::Value> = matching[omitted..]
        .iter()
        .map(|entry| {
            json!({
                "seq": entry.seq,
                "frame": entry.frame,
                "level": entry.level.as_str().to_lowercase(),
                "target": entry.target,
                "message": entry.message,
            })
        })
        .collect();
    let next = ring.last_seq;
    drop(ring);
    *cursors.0.slot(&client) = next;
    Ok(json!({"entries": entries, "next": next, "omitted": omitted, "missed": missed}))
}
