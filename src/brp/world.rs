//! World access by short names: `game/find`, `game/inspect`, `game/set`. The built-in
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
) -> Result<&'r TypeRegistration, BrpError> {
    let candidates = || registry.iter().filter(move |registration| kind.matches(registration));
    if let Some(exact) = candidates().find(|r| r.type_info().type_path() == name) {
        return Ok(exact);
    }
    let wanted = name.trim().to_lowercase();
    let matches: Vec<&TypeRegistration> =
        candidates().filter(|r| short_name(r).to_lowercase() == wanted).collect();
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
                if close.is_empty() { String::new() } else { format!("; similar: {close:?}") },
            )))
        }
        many => Err(invalid_params(format!(
            "{name:?} names several {}s; pass one full path: {:?}",
            kind.noun(),
            many.iter().map(|r| r.type_info().type_path()).collect::<Vec<_>>()
        ))),
    }
}

/// `game/find` params (see [`find_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct FindParams {
    name_contains: Option<String>,
    with: Option<Vec<String>>,
    components: Option<bool>,
    limit: Option<usize>,
}

/// `game/find` — entities by name and/or components, by short names. Params (all optional):
/// `name_contains` (case-insensitive substring of the `Name`), `with` (component names that
/// must all be present), `components: true` (list each match's reflected components by short
/// name), `limit` (default 50, at most [`MAX_FIND`]). Returns `{total, entities: [{entity,
/// name?, components?}]}`, entities in id order; `total` counts every match past the limit.
pub(crate) fn find_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    let params: FindParams = parse_params(params.0)?;
    let limit = params.limit.unwrap_or(50).min(MAX_FIND);
    let needle = params.name_contains.as_deref().map(|n| n.trim().to_lowercase());
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let required: Vec<std::any::TypeId> = params
        .with
        .iter()
        .flatten()
        .map(|name| resolve_type(&registry, name, TypeKind::Component).map(|r| r.type_id()))
        .collect::<Result<_, _>>()?;

    let mut entities: Vec<Entity> = world.query::<Entity>().iter(world).collect();
    entities.sort_unstable();
    let mut total = 0usize;
    let mut found = Vec::new();
    for entity in entities {
        let Ok(entity_ref) = world.get_entity(entity) else {
            continue;
        };
        let name = entity_ref.get::<Name>().map(|name| name.as_str().to_owned());
        if let Some(needle) = &needle
            && !name.as_deref().is_some_and(|name| name.to_lowercase().contains(needle))
        {
            continue;
        }
        if !required.iter().all(|&type_id| entity_ref.contains_type_id(type_id)) {
            continue;
        }
        total += 1;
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
                .filter(|r| TypeKind::Component.matches(r) && entity_ref.contains_type_id(r.type_id()))
                .map(short_name)
                .collect();
            names.sort_unstable();
            row.insert("components".into(), json!(names));
        }
        found.push(serde_json::Value::Object(row));
    }
    Ok(json!({"total": total, "entities": found}))
}

/// `game/inspect` params (see [`inspect_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct InspectParams {
    entity: Option<EntityParam>,
    components: Option<Vec<String>>,
    resource: Option<String>,
}

/// `game/inspect` — reflected values by short name. `{"entity": id}` answers every reflected
/// component of the entity (`{entity, name?, components: {Short: value}, unreflected: n}` —
/// `unreflected` counts components BRP can't show); `"components": ["Transform", …]` narrows
/// it. `{"resource": "Time<Virtual>"}` answers one resource's value; `{}` lists the reflected
/// resources present (`{resources: [short names]}`).
pub(crate) fn inspect_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    let params: InspectParams = parse_params(params.0)?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    match (params.entity, params.resource) {
        (Some(_), Some(_)) => Err(invalid_params("pass entity or resource, not both")),
        (Some(EntityParam(entity)), None) => inspect_entity(world, &registry, entity, params.components),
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
) -> BrpResult {
    let entity_ref = world
        .get_entity(entity)
        .map_err(|_| invalid_params(format!("no entity {entity} (despawned, or never existed)")))?;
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
        if wanted.as_ref().is_some_and(|wanted| !wanted.contains(&registration.type_id())) {
            continue;
        }
        let Some(reflected) = registration
            .data::<ReflectComponent>()
            .and_then(|reflect| reflect.reflect(entity_ref))
        else {
            continue;
        };
        let serializer =
            bevy::reflect::serde::TypedReflectSerializer::new(reflected.as_partial_reflect(), registry);
        let value = serde_json::to_value(&serializer)
            .unwrap_or_else(|err| json!(format!("<not serializable: {err}>")));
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
        return Err(invalid_params(format!("entity {entity} has no {missing:?}")));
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

/// `game/set` params (see [`set_method`]).
#[derive(serde::Deserialize)]
pub(crate) struct SetParams {
    entity: Option<EntityParam>,
    component: Option<String>,
    resource: Option<String>,
    #[serde(default)]
    path: String,
    value: serde_json::Value,
}

/// `game/set` — writes one reflected field by short names: `{"entity": id, "component":
/// "Transform", "path": ".translation.x", "value": 3.0}` or `{"resource": "Time<Virtual>",
/// "path": ".context.paused", "value": true}`. `path` is a bevy reflect path (empty = the whole
/// value). Validates the entity and component first — the built-in mutate panics on a missing
/// entity — then applies through `bevy_remote`'s own mutate handlers.
pub(crate) fn set_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    use bevy::remote::builtin_methods as builtin;
    let params: SetParams = parse_params(params.0)?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    match (params.entity, params.component, params.resource) {
        (Some(EntityParam(entity)), Some(component), None) => {
            let registration = resolve_type(&registry, &component, TypeKind::Component)?;
            let entity_ref = world
                .get_entity(entity)
                .map_err(|_| invalid_params(format!("no entity {entity}")))?;
            if !entity_ref.contains_type_id(registration.type_id()) {
                return Err(invalid_params(format!("entity {entity} has no {}", short_name(registration))));
            }
            let path = registration.type_info().type_path().to_owned();
            drop(registry);
            builtin::process_remote_mutate_components_request(
                In(Some(json!({"entity": entity, "component": path, "path": params.path, "value": params.value}))),
                world,
            )?;
        }
        (None, None, Some(resource)) => {
            let registration = resolve_type(&registry, &resource, TypeKind::Resource)?;
            let path = registration.type_info().type_path().to_owned();
            drop(registry);
            builtin::process_remote_mutate_resources_request(
                In(Some(json!({"resource": path, "path": params.path, "value": params.value}))),
                world,
            )?;
        }
        _ => {
            return Err(invalid_params(
                "pass entity + component (a component field) or resource (a resource field)",
            ));
        }
    }
    Ok(json!({"set": true}))
}
