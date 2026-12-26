//! World access by short names: `game/find`, `game/inspect` — reading only (ADR 0022: no tool
//! writes the world; a game exposes its own shortcuts as methods). The built-in
//! `world.*` methods need full type paths (`bevy_transform::components::transform::Transform`)
//! and an entity id up front; an agent knows "the player" and "Transform". These resolve
//! short names through the app's type registry and then reuse `bevy_remote`'s own reflection
//! handlers, so values read and write exactly as `world.get_components`/`world.mutate_*` do.
//!
//! Only reflected types are visible (`#[derive(Reflect)]` + registered — every bevy type, and
//! game types the developer registered). An unregistered game component (a plain
//! `#[derive(Component)] struct Score`) is invisible to BRP and so to these methods; the
//! `inspect` answer counts what it couldn't show so the agent knows something is there.

use super::*;
use bevy::ecs::reflect::{AppTypeRegistry, ReflectComponent, ReflectResource};
use bevy::reflect::{TypeRegistration, TypeRegistry};

/// The most entities one `game/find` answer lists.
pub(crate) const MAX_FIND: usize = 500;

/// Which reflected kind a short name is looked up among.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeKind {
    Component,
    Resource,
}

impl TypeKind {
    fn matches(self, registration: &TypeRegistration) -> bool {
        match self {
            TypeKind::Component => registration.data::<ReflectComponent>().is_some(),
            TypeKind::Resource => registration.data::<ReflectResource>().is_some(),
        }
    }

    fn noun(self) -> &'static str {
        match self {
            TypeKind::Component => "component",
            TypeKind::Resource => "resource",
        }
    }
}

/// The short name an agent reads and writes back (`Transform`, `Time<Virtual>`).
pub(crate) fn short_name(registration: &TypeRegistration) -> &'static str {
    registration.type_info().type_path_table().short_path()
}

/// Resolves a name the agent gave — a full type path, or a short name in any case — to the one
/// registered type of that kind. Ambiguous short names (two crates' `Player`) are an error
/// listing the full paths to choose from; an unknown name lists the closest candidates.
pub(crate) fn resolve_type<'r>(
    registry: &'r TypeRegistry,
    name: &str,
    kind: TypeKind,
) -> Result<&'r TypeRegistration, MethodError> {
    let candidates = || {
        registry
            .iter()
            .filter(move |registration| kind.matches(registration))
    };
    if let Some(exact) = candidates().find(|r| r.type_info().type_path() == name) {
        return Ok(exact);
    }
    let wanted = name.trim().to_lowercase();
    let matches: Vec<&TypeRegistration> = candidates()
        .filter(|r| short_name(r).to_lowercase() == wanted)
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => {
            let mut close: Vec<&str> = candidates()
                .map(short_name)
                .filter(|short| {
                    let short = short.to_lowercase();
                    !wanted.is_empty() && (short.contains(&wanted) || wanted.contains(&short))
                })
                .collect();
            close.sort_unstable();
            close.truncate(10);
            Err(invalid_params(format!(
                "no registered {} named {name:?}{} (only reflected, registered types are visible)",
                kind.noun(),
                if close.is_empty() {
                    String::new()
                } else {
                    format!("; similar: {close:?}")
                },
            )))
        }
        many => Err(invalid_params(format!(
            "{name:?} names several {}s; pass one full path: {:?}",
            kind.noun(),
            many.iter()
                .map(|r| r.type_info().type_path())
                .collect::<Vec<_>>()
        ))),
    }
}

/// Maximum number of component values requested inline per `game/find` call.
const MAX_FIND_VALUES: usize = 16;

/// `game/find` params (see [`find_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct FindParams {
    name_contains: Option<String>,
    with: Option<Vec<String>>,
    components: Option<bool>,
    values: Option<Vec<String>>,
    limit: Option<usize>,
}

/// `game/find` — entities by name and/or components, by short names. Params (all optional):
/// `name_contains` (case-insensitive substring of the `Name`), `with` (component names that
/// must all be present), `components: true` (list each match's reflected components by short
/// name), `values` (short component names whose reflected values are serialized inline on each
/// match under `values`, at most [`MAX_FIND_VALUES`]), `limit` (default 50, at most
/// [`MAX_FIND`]). Returns `{total, entities: [{entity, name?, components?, values?}]}`,
/// entities in id order; `total` counts every match past the limit.
/// Resource entities (Bevy keeps each resource on one) are left out. With neither filter, it
/// adds `common`: the reflected components the most entities carry,
/// with counts — what to pass as `with` (review_0004 D12: an unfiltered call was a list of
/// the first 50 ids and nothing to narrow it by).
pub(crate) fn find_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: FindParams = parse_params(params.0)?;
    if params
        .values
        .as_ref()
        .is_some_and(|values| values.len() > MAX_FIND_VALUES)
    {
        return Err(invalid_params(format!(
            "values: at most {MAX_FIND_VALUES} components per find_entities call"
        )));
    }
    let limit = params.limit.unwrap_or(50).min(MAX_FIND);
    let needle = params
        .name_contains
        .as_deref()
        .map(|n| n.trim().to_lowercase());
    let registry = world
        .get_resource::<AppTypeRegistry>()
        .ok_or_else(|| MethodError::internal("no AppTypeRegistry in this world"))?
        .clone();
    let registry = registry.read();
    let required: Vec<std::any::TypeId> = params
        .with
        .iter()
        .flatten()
        .map(|name| resolve_type(&registry, name, TypeKind::Component).map(|r| r.type_id()))
        .collect::<Result<_, _>>()?;
    let mut value_types: Vec<&bevy::reflect::TypeRegistration> = Vec::new();
    for name in params.values.iter().flatten() {
        let registration = resolve_type(&registry, name, TypeKind::Component)?;
        if value_types
            .iter()
            .all(|seen| seen.type_id() != registration.type_id())
        {
            value_types.push(registration);
        }
    }

    let mut entities: Vec<Entity> = world.query::<Entity>().iter(world).collect();
    entities.sort_unstable();
    let unfiltered = needle.is_none() && required.is_empty();
    let mut common: HashMap<&str, usize> = HashMap::new();
    let components: Vec<_> = if unfiltered {
        registry
            .iter()
            .filter(|r| TypeKind::Component.matches(r))
            .map(|r| (r.type_id(), short_name(r)))
            .collect()
    } else {
        Vec::new()
    };
    let mut total = 0usize;
    let mut found = Vec::new();
    for entity in entities {
        let Ok(entity_ref) = world.get_entity(entity) else {
            continue;
        };
        // Bevy 0.20 keeps each resource on an entity of its own: 386 of a small game's 580
        // entities, burying its own. Resources are `inspect {"resource": …}`'s.
        if entity_ref.contains::<bevy::ecs::resource::IsResource>() {
            continue;
        }
        let name = entity_ref
            .get::<Name>()
            .map(|name| name.as_str().to_owned());
        if let Some(needle) = &needle
            && !name
                .as_deref()
                .is_some_and(|name| name.to_lowercase().contains(needle))
        {
            continue;
        }
        if !required
            .iter()
            .all(|&type_id| entity_ref.contains_type_id(type_id))
        {
            continue;
        }
        total += 1;
        for (type_id, name) in &components {
            if entity_ref.contains_type_id(*type_id) {
                *common.entry(name).or_default() += 1;
            }
        }
        if found.len() >= limit {
            continue;
        }
        let mut row = serde_json::Map::new();
        row.insert("entity".into(), json!(entity));
        if let Some(name) = name {
            row.insert("name".into(), json!(name));
        }
        if params.components == Some(true) {
            let mut names: Vec<&str> = registry
                .iter()
                .filter(|r| {
                    TypeKind::Component.matches(r) && entity_ref.contains_type_id(r.type_id())
                })
                .map(short_name)
                .collect();
            names.sort_unstable();
            row.insert("components".into(), json!(names));
        }
        if !value_types.is_empty() {
            let mut values = serde_json::Map::new();
            for registration in &value_types {
                if let Some(value) = serialize_component(entity_ref, registration, &registry) {
                    values.insert(short_name(registration).to_owned(), value);
                }
            }
            row.insert("values".into(), serde_json::Value::Object(values));
        }
        found.push(serde_json::Value::Object(row));
    }
    let mut answer = json!({"total": total, "entities": found});
    if unfiltered {
        let mut common: Vec<(&str, usize)> = common.into_iter().collect();
        common.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        common.truncate(25);
        answer["common"] = json!(
            common
                .into_iter()
                .map(|(name, count)| json!({"component": name, "entities": count}))
                .collect::<Vec<_>>()
        );
    }
    Ok(answer)
}

/// `game/inspect` params (see [`inspect_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct InspectParams {
    entity: Option<EntityParam>,
    components: Option<Vec<String>>,
    component: Option<String>,
    resource: Option<String>,
    path: Option<String>,
}

/// `game/inspect` — reflected values by short name. `{"entity": id}` answers every reflected
/// component of the entity (`{entity, name?, components: {Short: value}, unreflected: n}` —
/// `unreflected` counts components BRP can't show); `"components": ["Transform", …]` narrows
/// it. `{"resource": "Time<Virtual>"}` answers one resource's value; `{}` lists the reflected
/// resources present (`{resources: [short names]}`). With `path` (a bevy reflect path,
/// `.translation.x`) it answers just that value: `{entity, component, path, value}` (the
/// component named by `component`, or the one entry of `components`) or `{resource, path,
/// value}` — a small read for polling one number.
pub(crate) fn inspect_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: InspectParams = parse_params(params.0)?;
    if let Some(path) = params.path {
        let component = match (params.component, params.components) {
            (Some(one), None) => Some(one),
            (None, Some(list)) if list.len() == 1 => list.into_iter().next(),
            (None, None) => None,
            _ => return Err(invalid_params("with path, name exactly one component")),
        };
        let resolved = ValueRef {
            entity: params.entity,
            component,
            resource: params.resource,
            path,
        }
        .resolve(world)?;
        let value = resolved.read(world).map_err(invalid_params)?;
        let mut answer = resolved.label;
        answer["value"] = value;
        return Ok(answer);
    }
    let components = match (params.component, params.components) {
        (Some(one), None) => Some(vec![one]),
        (None, list) => list,
        (Some(_), Some(_)) => return Err(invalid_params("pass component or components, not both")),
    };
    let params = InspectParams {
        components,
        component: None,
        ..params
    };
    let registry = world
        .get_resource::<AppTypeRegistry>()
        .ok_or_else(|| MethodError::internal("no AppTypeRegistry in this world"))?
        .clone();
    let registry = registry.read();
    match (params.entity, params.resource) {
        (Some(_), Some(_)) => Err(invalid_params("pass entity or resource, not both")),
        (Some(EntityParam(entity)), None) => {
            inspect_entity(world, &registry, entity, params.components)
        }
        (None, Some(name)) => {
            let registration = resolve_type(&registry, &name, TypeKind::Resource)?;
            let path = registration.type_info().type_path().to_owned();
            drop(registry);
            let value = bevy::remote::builtin_methods::process_remote_get_resources_request(
                In(Some(json!({"resource": path}))),
                world,
            )?;
            Ok(json!({"resource": name, "value": value.get("value").cloned().unwrap_or(value)}))
        }
        (None, None) => {
            let mut present: Vec<&str> = registry
                .iter()
                .filter(|r| TypeKind::Resource.matches(r))
                .filter(|r| {
                    world
                        .components()
                        .get_id(r.type_id())
                        .is_some_and(|id| world.contains_resource_by_id(id))
                })
                .map(short_name)
                .collect();
            present.sort_unstable();
            Ok(json!({"resources": present}))
        }
    }
}

fn inspect_entity(
    world: &World,
    registry: &TypeRegistry,
    entity: Entity,
    only: Option<Vec<String>>,
) -> MethodResult {
    let entity_ref = world.get_entity(entity).map_err(|_| {
        invalid_params(format!(
            "no entity {} (despawned, or never existed)",
            super::entity_label(entity)
        ))
    })?;
    let wanted: Option<Vec<std::any::TypeId>> = only
        .map(|names| {
            names
                .iter()
                .map(|name| resolve_type(registry, name, TypeKind::Component).map(|r| r.type_id()))
                .collect::<Result<_, _>>()
        })
        .transpose()?;
    let mut components = serde_json::Map::new();
    let mut shown = 0usize;
    for registration in registry.iter().filter(|r| TypeKind::Component.matches(r)) {
        if !entity_ref.contains_type_id(registration.type_id()) {
            continue;
        }
        if wanted
            .as_ref()
            .is_some_and(|wanted| !wanted.contains(&registration.type_id()))
        {
            continue;
        }
        let Some(value) = serialize_component(entity_ref, registration, registry) else {
            continue;
        };
        components.insert(short_name(registration).to_owned(), value);
        shown += 1;
    }
    if let Some(wanted) = &wanted
        && shown < wanted.len()
    {
        let missing: Vec<&str> = wanted
            .iter()
            .filter_map(|id| registry.get(*id))
            .filter(|r| !entity_ref.contains_type_id(r.type_id()))
            .map(short_name)
            .collect();
        return Err(invalid_params(format!(
            "entity {} has no {missing:?}",
            super::entity_label(entity)
        )));
    }
    let total = entity_ref.archetype().component_count();
    let mut answer = json!({"entity": entity, "components": components});
    if let Some(name) = entity_ref.get::<Name>() {
        answer["name"] = json!(name.as_str());
    }
    if wanted.is_none() {
        answer["unreflected"] = json!(total.saturating_sub(shown));
    }
    Ok(answer)
}

/// Serializes one reflected component on `entity_ref` to JSON; `None` if absent or unreflected.
fn serialize_component(
    entity_ref: bevy::ecs::world::EntityRef<'_>,
    registration: &bevy::reflect::TypeRegistration,
    registry: &TypeRegistry,
) -> Option<serde_json::Value> {
    if !entity_ref.contains_type_id(registration.type_id()) {
        return None;
    }
    let reflected = registration
        .data::<ReflectComponent>()
        .and_then(|reflect| reflect.reflect(entity_ref))?;
    let serializer =
        bevy::reflect::serde::TypedReflectSerializer::new(reflected.as_partial_reflect(), registry);
    Some(
        serde_json::to_value(&serializer)
            .unwrap_or_else(|err| json!(format!("<not serializable: {}>", short_error(&err)))),
    )
}

/// One watched value, as callers name it: a component field (`entity` + `component`) or a
/// resource field (`resource`), at a bevy reflect `path` (`.translation.x`; empty = the whole
/// value). Read by `game/inspect`'s `path`, and per frame by `game/time` `step`'s `record`
/// and `until`.
#[derive(serde::Deserialize, Clone, Default)]
pub(crate) struct ValueRef {
    pub(crate) entity: Option<EntityParam>,
    pub(crate) component: Option<String>,
    pub(crate) resource: Option<String>,
    #[serde(default)]
    pub(crate) path: String,
}

/// A [`ValueRef`] resolved against the type registry once, so a per-frame read is a lookup,
/// not a name search.
#[derive(Clone)]
pub(crate) struct ResolvedValue {
    /// The component holder (`None`: a resource — its entity is looked up at read time).
    entity: Option<Entity>,
    type_id: std::any::TypeId,
    path: String,
    /// How the answer names it: `{entity, component, path}` or `{resource, path}`.
    pub(crate) label: serde_json::Value,
}

impl ValueRef {
    /// Checks the names and the path now (a typo fails the request, not frame 40 of a step).
    pub(crate) fn resolve(&self, world: &World) -> Result<ResolvedValue, MethodError> {
        let registry = world
            .get_resource::<AppTypeRegistry>()
            .ok_or_else(|| MethodError::internal("no AppTypeRegistry in this world"))?
            .clone();
        let registry = registry.read();
        let (entity, registration, label) = match (self.entity, &self.component, &self.resource) {
            (Some(EntityParam(entity)), Some(component), None) => {
                let registration = resolve_type(&registry, component, TypeKind::Component)?;
                let label = json!({"entity": entity, "component": short_name(registration), "path": self.path});
                (Some(entity), registration, label)
            }
            (None, None, Some(resource)) => {
                let registration = resolve_type(&registry, resource, TypeKind::Resource)?;
                (
                    None,
                    registration,
                    json!({"resource": short_name(registration), "path": self.path}),
                )
            }
            _ => {
                return Err(invalid_params(
                    "name a value as entity + component, or resource (each with an optional path)",
                ));
            }
        };
        let resolved = ResolvedValue {
            entity,
            type_id: registration.type_id(),
            path: self.path.clone(),
            label,
        };
        drop(registry);
        resolved.read(world).map_err(invalid_params)?;
        Ok(resolved)
    }
}

impl ResolvedValue {
    /// The value now, as JSON. `Err` when the entity, the component or the path is gone.
    pub(crate) fn read(&self, world: &World) -> Result<serde_json::Value, String> {
        let registry = world
            .get_resource::<AppTypeRegistry>()
            .ok_or("no type registry")?
            .read();
        self.read_with(world, &registry)
    }

    /// [`Self::read`] with the registry already locked.
    fn read_with(
        &self,
        world: &World,
        registry: &TypeRegistry,
    ) -> Result<serde_json::Value, String> {
        let registration = registry
            .get(self.type_id)
            .ok_or("type no longer registered")?;
        let name = short_name(registration);
        let holder = match self.entity {
            Some(entity) => entity,
            None => world
                .components()
                .get_id(self.type_id)
                .and_then(|id| world.resource_entities().get(id))
                .ok_or_else(|| format!("resource {name} is not present"))?,
        };
        let entity_ref = world
            .get_entity(holder)
            .map_err(|_| format!("no entity {} (despawned?)", super::entity_label(holder)))?;
        let reflected = registration
            .data::<ReflectComponent>()
            .and_then(|reflect| reflect.reflect(entity_ref))
            .ok_or_else(|| format!("entity {} has no {name}", super::entity_label(holder)))?;
        let value: &dyn bevy::reflect::PartialReflect = if self.path.is_empty() {
            reflected.as_partial_reflect()
        } else {
            use bevy::reflect::GetPath;
            reflected
                .reflect_path(self.path.as_str())
                .map_err(|err| format!("{name} has no path {:?}: {err}", self.path))?
        };
        let serializer = bevy::reflect::serde::TypedReflectSerializer::new(value, registry);
        serde_json::to_value(&serializer).map_err(|err| {
            format!(
                "{name}{} is not serializable: {}",
                self.path,
                short_error(&err)
            )
        })
    }
}

/// Crates whose resources are the engine's, not the game's: left out of the default
/// `game/state` snapshot (a `bevy_*` game crate is not on this list, so it is not a prefix
/// test). A crate bevy adds later shows up in the snapshot until it is listed here —
/// harmless, the snapshot is capped.
pub(crate) const ENGINE_CRATES: &[&str] = &[
    "bevy",
    "bevy_a11y",
    "bevy_animation",
    "bevy_anti_alias",
    "bevy_app",
    "bevy_asset",
    "bevy_audio",
    "bevy_camera",
    "bevy_clipboard",
    "bevy_color",
    "bevy_core_pipeline",
    "bevy_dev_tools",
    "bevy_diagnostic",
    "bevy_ecs",
    "bevy_feathers",
    "bevy_gilrs",
    "bevy_gizmos",
    "bevy_gizmos_render",
    "bevy_gltf",
    "bevy_image",
    "bevy_input",
    "bevy_input_focus",
    "bevy_light",
    "bevy_log",
    "bevy_material",
    "bevy_math",
    "bevy_mesh",
    "bevy_pbr",
    "bevy_picking",
    "bevy_post_process",
    "bevy_reflect",
    "bevy_remote",
    "bevy_render",
    "bevy_scene",
    "bevy_shader",
    "bevy_sprite",
    "bevy_sprite_render",
    "bevy_state",
    "bevy_text",
    "bevy_time",
    "bevy_transform",
    "bevy_ui",
    "bevy_ui_render",
    "bevy_ui_widgets",
    "bevy_window",
    "bevy_winit",
    "core",
    "alloc",
    "std",
];

/// The most resources the default `game/state` snapshot reports.
pub(crate) const DEFAULT_STATE_RESOURCES: usize = 24;
/// A resource whose JSON is longer than this is listed by name only in the default snapshot.
pub(crate) const DEFAULT_STATE_VALUE_BYTES: usize = 1024;

/// The `game/state` payload when the host registered no snapshot hook: what the harness can
/// read without knowing the game — every `State<T>` (the screen / mode a game is in) and the
/// game's own reflected resources (score, wave, settings), skipping bevy's and the harness's.
/// `{states: {Screen: "Menu"}, resources: {Score: {...}}, large: [names], note}`: a value
/// over [`DEFAULT_STATE_VALUE_BYTES`] goes under `large` (read it with `inspect`), and at most
/// [`DEFAULT_STATE_RESOURCES`] resources are included. An empty `{}` used to tell an agent
/// nothing; this is the state it would have looked for first.
pub(crate) fn default_state_snapshot(world: &World) -> serde_json::Value {
    let Some(registry) = world.get_resource::<AppTypeRegistry>() else {
        return json!({});
    };
    let registry = registry.read();
    let mut states = serde_json::Map::new();
    let mut resources = serde_json::Map::new();
    let mut large = Vec::new();
    let mut skipped = 0usize;
    let mut found: Vec<&TypeRegistration> = registry
        .iter()
        .filter(|registration| TypeKind::Resource.matches(registration))
        .filter(|registration| {
            let path = registration.type_info().type_path();
            let is_state = path.starts_with("bevy_state::state::resources::State<");
            let krate = path.split("::").next().unwrap_or_default();
            is_state || !ENGINE_CRATES.contains(&krate)
        })
        .collect();
    found.sort_by_key(|registration| short_name(registration));
    for registration in found {
        let resolved = ResolvedValue {
            entity: None,
            type_id: registration.type_id(),
            path: String::new(),
            label: serde_json::Value::Null,
        };
        // Absent (not inserted) or unserializable: nothing to report.
        let Ok(value) = resolved.read_with(world, &registry) else {
            continue;
        };
        let name = short_name(registration);
        if let Some(inner) = name
            .strip_prefix("State<")
            .and_then(|rest| rest.strip_suffix('>'))
        {
            states.insert(inner.to_owned(), value);
            continue;
        }
        if resources.len() + large.len() >= DEFAULT_STATE_RESOURCES {
            skipped += 1;
        } else if serde_json::to_string(&value).map_or(usize::MAX, |text| text.len())
            > DEFAULT_STATE_VALUE_BYTES
        {
            large.push(name);
        } else {
            resources.insert(name.to_owned(), value);
        }
    }
    let mut snapshot = json!({
        "states": states,
        "resources": resources,
        "note": "default snapshot (the host registered no state_snapshot hook): State<T> values and \
                 the game's reflected resources",
    });
    if !large.is_empty() {
        snapshot["large"] = json!(large);
    }
    if skipped > 0 {
        snapshot["more_resources"] = json!(skipped);
    }
    snapshot
}

/// A reflect serializer's error cut to its first sentence (at most 160 characters): bevy's
/// explain how to register the missing type data at paragraph length, once per component
/// (review_0004 D12).
pub(crate) fn short_error(error: &dyn std::fmt::Display) -> String {
    let text = error.to_string();
    let first = text.lines().next().unwrap_or_default();
    let sentence = first
        .split_inclusive(". ")
        .next()
        .unwrap_or(first)
        .trim_end();
    if sentence.chars().count() > 160 {
        format!("{}…", sentence.chars().take(159).collect::<String>())
    } else {
        sentence.to_owned()
    }
}
