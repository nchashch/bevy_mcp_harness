//! An entity as it is on this frame, for a note about it: its name, where it sits in the
//! hierarchy, the game's description, and every reflected component.

use bevy::ecs::reflect::ReflectComponent;
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use serde_json::{Map, Value};

use super::DescribeHook;
use super::format::EntitySnapshot;

pub(super) fn entity(world: &World, entity: Entity) -> Option<EntitySnapshot> {
    let entity_ref = world.get_entity(entity).ok()?;
    let name = |entity: Entity| {
        world
            .get::<Name>(entity)
            .map(|name| name.as_str().to_owned())
    };

    let mut path = Vec::new();
    let mut ancestor = world.get::<ChildOf>(entity).map(ChildOf::parent);
    while let Some(parent) = ancestor {
        path.push(name(parent).unwrap_or_else(|| parent.to_string()));
        ancestor = world.get::<ChildOf>(parent).map(ChildOf::parent);
    }
    if !path.is_empty() {
        path.reverse();
        path.push(name(entity).unwrap_or_else(|| entity.to_string()));
    }

    let registry = world.resource::<AppTypeRegistry>().read();
    let mut components = Map::new();
    for registration in registry.iter() {
        if !entity_ref.contains_type_id(registration.type_id()) {
            continue;
        }
        let Some(reflected) = registration
            .data::<ReflectComponent>()
            .and_then(|reflect| reflect.reflect(entity_ref))
        else {
            continue;
        };
        let serializer = TypedReflectSerializer::new(reflected.as_partial_reflect(), &registry);
        let value = serde_json::to_value(&serializer)
            .unwrap_or_else(|err| Value::String(format!("<not serializable: {err}>")));
        components.insert(
            registration
                .type_info()
                .type_path_table()
                .short_path()
                .to_owned(),
            value,
        );
    }

    Some(EntitySnapshot {
        id: entity.to_bits(),
        name: name(entity),
        path,
        description: world
            .get_resource::<DescribeHook>()
            .and_then(|describe| (describe.0)(world, entity)),
        translation: world
            .get::<GlobalTransform>(entity)
            .map(GlobalTransform::translation),
        components,
    })
}
