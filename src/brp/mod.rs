//! The custom BRP methods — the game tools. Handlers run in the main world with `&mut World`
//! access (registered as plain systems into `bevy::remote::RemoteMethods`); the MCP layer
//! proxies to them over loopback HTTP. Ported from PROTOTYPE_19's `dev/tool_api.rs`, minus its
//! game-specific methods (`game/input` action mocks, `game/select`, `game/trigger`,
//! `game/levels`, `game/select_level` — all bound to that prototype's own crates).
//!
//! One module per surface: `info` (state, client_info, plan_check, cameras, entities),
//! `screenshot` (+ `render_debug`), `ui` and `cursor` (the vision aids), `input`
//! (keyboard, mouse, gamepad). Their items are re-exported here, so every method stays at
//! `crate::brp::*`; this module keeps the helpers they share.

#[cfg(test)]
mod tests;

#[cfg(test)]
mod proptests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use bevy::camera::RenderTarget;
use bevy::window::WindowRef;
use bevy::ecs::query::QueryState;
use bevy::picking::Pickable;
use bevy::picking::hover::Hovered as PickHovered;
use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::text::TextSpan;
use bevy::ui::{ComputedUiTargetCamera, UiGlobalTransform, UiStack};
use serde_json::json;

use crate::headless::CaptureTarget;
use crate::{McpHarnessConfig, NoRenderMode, PreconditionFn};

mod cursor;
mod info;
mod input;
#[cfg(feature = "render_debug")]
pub(crate) mod render_debug;
mod screenshot;
mod ui;

pub(crate) use cursor::*;
pub(crate) use info::*;
pub(crate) use input::*;
pub use screenshot::LastServedCapture;
pub(crate) use screenshot::*;
pub(crate) use ui::*;

/// A JSON-RPC `invalid params` error (-32602): the caller's mistake, as opposed to
/// [`BrpError::internal`] (-32603, a server fault). `bevy_remote` has no constructor for it.
pub(crate) fn invalid_params(message: impl ToString) -> BrpError {
    BrpError {
        code: bevy::remote::error_codes::INVALID_PARAMS,
        message: message.to_string(),
        data: None,
    }
}

/// An entity id from the network: a u64 (or its decimal string) as `to_bits` produced it.
/// Uses `Entity::try_from_bits` — `Entity::from_bits` **panics** on bits that aren't a valid
/// entity (e.g. an index of `u32::MAX`), and a panic in a BRP handler takes the whole app down:
/// one request with `{"camera": 18446744069414584320}` crashed the game (found while scoping
/// the fuzz harness). Never call `from_bits` on caller input.
pub(crate) fn parse_entity_param(name: &str, value: &serde_json::Value) -> Result<Entity, BrpError> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
        .and_then(Entity::try_from_bits)
        .ok_or_else(|| {
            invalid_params(format!(
                "{name} must be an entity id as game/cameras / game/ui report it (a u64)"
            ))
        })
}

fn hash_value(value: &serde_json::Value) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&serde_json::to_string(value).unwrap_or_default(), &mut hasher);
    std::hash::Hasher::finish(&hasher)
}

/// Declared preconditions by full BRP method name (`{prefix}/name`), populated by
/// [`crate::register_game_method_with_precondition`] and the harness's own built-ins, read by
/// the `{prefix}/plan_check` pre-flight method.
#[derive(Resource, Default)]
pub(crate) struct GamePreconditions(pub HashMap<String, PreconditionFn>);
