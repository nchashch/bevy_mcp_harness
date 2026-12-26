//! The harness's methods — the game tools. Handlers run in the main world with `&mut World`
//! access (registered as one-shot systems into the harness's own dispatch, `crate::dispatch`,
//! ADR 0020); the MCP layer sends them requests over an in-process channel. The module keeps
//! its old name: until ADR 0020 these were BRP methods. Ported from PROTOTYPE_19's `dev/tool_api.rs`, minus its
//! game-specific methods (`game/input` action mocks, `game/select`, `game/trigger`,
//! `game/levels`, `game/select_level` — all bound to that prototype's own crates).
//!
//! One module per surface: `info` (state, client_info, plan_check, cameras, entities),
//! `screenshot` (+ `render_debug`), `ui` and `cursor` (the vision aids), `input`
//! (keyboard, mouse, gamepad, type), `world` (find, inspect, set by short names), `time`
//! (pause, speed, frame stepping), `logs` (the captured game log). Their items are re-exported here, so every method stays at
//! `crate::brp::*`; this module keeps the helpers they share.

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod proptests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::dispatch::{MethodError, MethodResult};
use bevy::camera::RenderTarget;
use bevy::ecs::query::QueryState;
use bevy::picking::Pickable;
use bevy::picking::hover::Hovered as PickHovered;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::text::TextSpan;
use bevy::ui::{ComputedUiTargetCamera, UiGlobalTransform, UiStack};
use bevy::window::WindowRef;
use serde_json::json;

use crate::headless::CaptureTarget;
use crate::{McpHarnessConfig, NoRenderMode, PreconditionFn};

mod annotate;
mod cursor;
pub(crate) mod curtain;
mod exit;
#[cfg(feature = "render_debug")]
pub(crate) mod ids_view;
mod info;
pub(crate) mod input;
mod logs;
mod marks;
#[cfg(physics_view)]
pub(crate) mod physics_debug;
#[cfg(feature = "render_debug")]
pub(crate) mod render_debug;
mod screenshot;
mod time;
mod ui;
mod world;

pub(crate) use annotate::*;
pub(crate) use cursor::*;
pub(crate) use exit::*;
pub(crate) use info::*;
pub(crate) use input::*;
pub(crate) use logs::*;
pub(crate) use marks::*;
pub use screenshot::LastServedCapture;
pub(crate) use screenshot::*;
pub use time::HarnessTimeEvent;
pub(crate) use time::*;
pub(crate) use ui::*;
pub(crate) use world::*;

/// A JSON-RPC `invalid params` error (-32602): the caller's mistake, as opposed to
/// [`MethodError::internal`] (-32603, a server fault).
pub(crate) fn invalid_params(message: impl ToString) -> MethodError {
    MethodError::invalid_params(message)
}

const ENTITY_ID: &str = "an entity id: the u64 ui_tree, cameras or find_entities report, or \
     Bevy's `index v generation` form the game's logs print (\"612v0\")";

/// An entity as an error names it: the id an agent passes (`to_bits`), then Bevy's
/// `index v generation` form that the game's own logs use (review_0004 D09).
pub(crate) fn entity_label(entity: Entity) -> String {
    format!("{} ({entity})", entity.to_bits())
}

/// An entity id from the network: a u64 (or its decimal string) as `to_bits` produced it.
/// Uses `Entity::try_from_bits` — `Entity::from_bits` **panics** on bits that aren't a valid
/// entity (e.g. an index of `u32::MAX`), and a panic in a BRP handler takes the whole app down:
/// one request with `{"camera": 18446744069414584320}` crashed the game (found while scoping
/// the fuzz harness). Never call `from_bits` on caller input.
pub(crate) fn entity_from_value(value: &serde_json::Value) -> Option<Entity> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(entity_bits_from_text))
        .and_then(Entity::try_from_bits)
}

/// An entity id written as text: the decimal `to_bits` value, or Bevy's `Display` form
/// `<index>v<generation>` (`612v0`), which the game's logs print. No information is lost in
/// the latter: `to_bits` is the generation in the high 32 bits and the index *inverted* in
/// the low 32 (`EntityIndex` is a `NonMaxU32`, stored as `!index` in a `NonZeroU32`), so
/// `612v0` is `0xFFFF_FFFF - 612` = 4294966683. Index `u32::MAX` (the placeholder) gives
/// low bits 0, which `try_from_bits` refuses.
pub(crate) fn entity_bits_from_text(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Ok(bits) = text.parse() {
        return Some(bits);
    }
    let (index, generation) = text.split_once('v')?;
    let index: u32 = index.parse().ok()?;
    let generation: u32 = generation.parse().ok()?;
    Some(u64::from(generation) << 32 | u64::from(!index))
}

/// An entity id param in a typed params struct (see [`parse_params`]): only valid ids
/// deserialize (see `entity_from_value`), so `from_bits` is never reached with caller input.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EntityParam(pub(crate) Entity);

impl<'de> serde::Deserialize<'de> for EntityParam {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
        entity_from_value(&value)
            .map(EntityParam)
            .ok_or_else(|| serde::de::Error::custom(format!("expected {ENTITY_ID}, got {value}")))
    }
}

/// A method's params as its typed struct (one per method, next to its handler). Absent or
/// `null` params read as `{}`, so a method whose fields are all optional takes none. A mismatch
/// is `invalid params` naming the field — `refresh: invalid type: string "yes", expected a
/// boolean` — where the hand-rolled `params.get(..)` chains this replaced silently ignored a
/// wrongly typed optional field. Unknown fields are ignored (hosts and older agents may send
/// extras). Optional fields are `Option`s, so an explicit `null` means "not given".
pub(crate) fn parse_params<T: serde::de::DeserializeOwned>(
    params: Option<serde_json::Value>,
) -> Result<T, MethodError> {
    let value = match params {
        None | Some(serde_json::Value::Null) => json!({}),
        Some(value) => value,
    };
    serde_path_to_error::deserialize(value).map_err(|err| {
        let path = err.path().to_string();
        let err = err.into_inner();
        invalid_params(if path == "." {
            err.to_string()
        } else {
            format!("{path}: {err}")
        })
    })
}

fn hash_value(value: &serde_json::Value) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(
        &serde_json::to_string(value).unwrap_or_default(),
        &mut hasher,
    );
    std::hash::Hasher::finish(&hasher)
}

/// Declared preconditions by full BRP method name (`{prefix}/name`), populated by
/// [`crate::register_game_method_with_precondition`] and the harness's own built-ins, read by
/// the `{prefix}/plan_check` pre-flight method.
#[derive(Resource, Default)]
pub(crate) struct GamePreconditions(pub HashMap<String, PreconditionFn>);

/// How many clients' read state (unchanged suppression, log cursors) is kept; the least
/// recently seen one is forgotten past this.
pub(crate) const MAX_CLIENTS: usize = 64;
/// The longest `client` key accepted.
const MAX_CLIENT_KEY: usize = 64;

/// Per-client read state: what one agent has already been shown. Keyed by the `client` param
/// (the MCP server sends its session's key; plain BRP callers that send none share the `""`
/// slot). One slot per process made a second agent's first `ui_tree` come back `unchanged`
/// for a view only the other agent had seen. Bounded: least recently used first out.
#[derive(Default)]
pub(crate) struct PerClient<T> {
    slots: Vec<(String, T)>,
}

impl<T: Default> PerClient<T> {
    /// The client's slot, created on first use (and moved to most recently used).
    pub(crate) fn slot(&mut self, client: &str) -> &mut T {
        let index = match self.slots.iter().position(|(key, _)| key == client) {
            Some(index) => index,
            None => {
                if self.slots.len() >= MAX_CLIENTS {
                    self.slots.remove(0);
                }
                self.slots.push((client.to_owned(), T::default()));
                self.slots.len() - 1
            }
        };
        let entry = self.slots.remove(index);
        self.slots.push(entry);
        &mut self.slots.last_mut().expect("just pushed").1
    }

    /// The client's slot, if it has one (no allocation, no reordering).
    pub(crate) fn get(&self, client: &str) -> Option<&T> {
        self.slots
            .iter()
            .find(|(key, _)| key == client)
            .map(|(_, slot)| slot)
    }
}

/// Validates a `client` param: a short opaque key (the MCP session's), or none.
pub(crate) fn client_key(client: Option<String>) -> Result<String, MethodError> {
    let client = client.unwrap_or_default();
    if client.len() > MAX_CLIENT_KEY {
        return Err(invalid_params(format!(
            "client: at most {MAX_CLIENT_KEY} bytes"
        )));
    }
    Ok(client)
}
