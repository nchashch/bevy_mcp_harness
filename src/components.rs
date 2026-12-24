//! Component values in a capture's record: what each entity in the capture held on the frame
//! it shows, for whoever reads the capture later — a person writing a note beside it in the
//! overlay, an agent reading the note or the sidecar, a run compared after a fix. "The goblin
//! shows 0 health but still attacks" is a bug only with the goblin's health beside the
//! picture, and the live world has moved on by the time anyone annotates.
//!
//! Which components ([`CaptureComponents`]): by default every reflected component from the
//! game's crates — everything but bevy's own (`brp::world::ENGINE_CRATES`, the list the default
//! `game/state` uses, so a `bevy_*` game crate counts). Third-party crates
//! (avian3d, an input crate) count as the game's. Always the components a game marked
//! [`Salient`], whatever their crate, and the types named in [`CaptureComponents::also`].
//! Unreflected components can't be read (the same limit as `inspect`).
//!
//! Values are kept whole: disk is cheap and a playtest's lost detail isn't. Only a value
//! whose JSON is over [`MAX_VALUE_BYTES`] (a pathological component — a million-element
//! `Vec`) is replaced by a note giving its size.

use bevy::ecs::reflect::ReflectComponent;
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::reflect::{TypeInfo, TypeRegistration};
use serde_json::{Map, Value, json};

/// Marks a component as salient for playtests: every capture keeps its value for each entity
/// in the capture, whatever [`CaptureComponents`] says. A custom reflect attribute, so it
/// needs no derive of its own — one line on a type that already derives `Reflect`:
///
/// ```
/// use bevy::prelude::*;
///
/// #[derive(Component, Reflect)]
/// #[reflect(Component, @bevy_mcp_harness::Salient)]
/// struct Health(u32);
///
/// let mut app = App::new();
/// app.register_type::<Health>();
/// ```
///
/// The type must be registered (`register_type`, or bevy's automatic registration).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Salient;

/// Which components a capture keeps the values of, for every entity in it
/// ([`crate::McpHarnessConfig::capture_components`]). Components marked [`Salient`] are always
/// kept.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CaptureComponents {
    /// Every reflected component of the game's crates — all but bevy's (default `true`). `false` keeps only [`Salient`] ones and [`also`](Self::also).
    pub game_crates: bool,
    /// Further components by type path (`bevy_transform::components::transform::Transform`)
    /// or short name (`Transform`): engine and third-party types a game can't mark.
    pub also: Vec<String>,
}

impl Default for CaptureComponents {
    fn default() -> Self {
        Self {
            game_crates: true,
            also: Vec::new(),
        }
    }
}

impl CaptureComponents {
    /// Only the components marked [`Salient`] (and those added with [`with`](Self::with)):
    /// for a game whose own components are too many to read.
    pub fn salient_only() -> Self {
        Self {
            game_crates: false,
            also: Vec::new(),
        }
    }

    /// Also keeps `type_name` (a type path or short name).
    pub fn with(mut self, type_name: impl Into<String>) -> Self {
        self.also.push(type_name.into());
        self
    }
}

/// A value whose JSON is longer than this is replaced by a note giving its size.
pub(crate) const MAX_VALUE_BYTES: usize = 1 << 20;
/// The most ancestors looked at above an entity (a deeper hierarchy is cut there).
const MAX_ANCESTORS: usize = 64;

/// Whether `info` carries the [`Salient`] attribute.
fn is_salient(info: &TypeInfo) -> bool {
    match info {
        TypeInfo::Struct(info) => info.custom_attributes().contains::<Salient>(),
        TypeInfo::TupleStruct(info) => info.custom_attributes().contains::<Salient>(),
        TypeInfo::Enum(info) => info.custom_attributes().contains::<Salient>(),
        _ => false,
    }
}

/// Whether the component type `registration` is kept by `config`.
fn kept(registration: &TypeRegistration, config: &CaptureComponents) -> bool {
    let info = registration.type_info();
    if is_salient(info) {
        return true;
    }
    let table = info.type_path_table();
    let path = table.path();
    if config
        .also
        .iter()
        .any(|name| name == path || name == table.short_path())
    {
        return true;
    }
    if !config.game_crates {
        return false;
    }
    let krate = table
        .crate_name()
        .unwrap_or_else(|| path.split("::").next().unwrap_or(path));
    // The harness registers no reflected components of its own: nothing to leave out.
    !crate::brp::ENGINE_CRATES.contains(&krate)
}

/// The kept components of every entity in `entities` and of their ancestors, keyed by entity
/// id: `{"<id>": {"name"?, "ancestors": [ids, nearest first], "values": {Type: value}}}`.
/// An entity of `entities` always has an entry (its `ancestors` say where to look for the
/// game's components on a parent — a glTF mesh is a child of the entity the game knows); an
/// ancestor only when it holds a kept component. A type's key is its short name, or its full
/// path when two kept types share one.
pub(crate) fn capture_components(world: &World, entities: &[Entity]) -> Value {
    let Some(registry) = world.get_resource::<AppTypeRegistry>() else {
        return json!({});
    };
    let config = world
        .get_resource::<crate::McpHarnessConfig>()
        .map(|config| config.capture_components.clone())
        .unwrap_or_default();
    let registry = registry.read();
    let types: Vec<(&TypeRegistration, &ReflectComponent)> = registry
        .iter()
        .filter(|registration| kept(registration, &config))
        .filter_map(|registration| Some((registration, registration.data::<ReflectComponent>()?)))
        .collect();
    let mut short_names: std::collections::HashMap<&str, usize> = Default::default();
    for (registration, _) in &types {
        *short_names
            .entry(registration.type_info().type_path_table().short_path())
            .or_default() += 1;
    }
    let key = |registration: &TypeRegistration| {
        let table = registration.type_info().type_path_table();
        if short_names.get(table.short_path()).copied().unwrap_or(0) > 1 {
            table.path().to_owned()
        } else {
            table.short_path().to_owned()
        }
    };
    let values_of = |entity: Entity| -> Map<String, Value> {
        let mut values = Map::new();
        let Ok(entity_ref) = world.get_entity(entity) else {
            return values;
        };
        for (registration, reflect) in &types {
            if !entity_ref.contains_type_id(registration.type_id()) {
                continue;
            }
            let Some(reflected) = reflect.reflect(entity_ref) else {
                continue;
            };
            let serializer = TypedReflectSerializer::new(reflected.as_partial_reflect(), &registry);
            let value = match serde_json::to_value(&serializer) {
                Ok(value) => {
                    let bytes = serde_json::to_string(&value).map_or(0, |text| text.len());
                    if bytes > MAX_VALUE_BYTES {
                        json!({"omitted": format!(
                            "{bytes} bytes of JSON, over the {} a capture keeps of one value",
                            MAX_VALUE_BYTES
                        )})
                    } else {
                        value
                    }
                }
                Err(error) => json!({"not_serializable": error.to_string()}),
            };
            values.insert(key(registration), value);
        }
        values
    };
    let name_of = |entity: Entity| world.get::<Name>(entity).map(|name| name.to_string());
    let mut out = Map::new();
    let mut ancestors_seen: Vec<Entity> = Vec::new();
    for &entity in entities {
        let id = entity.to_bits().to_string();
        if out
            .get(&id)
            .is_some_and(|entry| entry.get("ancestors").is_some())
        {
            continue;
        }
        let mut ancestors = Vec::new();
        let mut next = world.get::<ChildOf>(entity).map(ChildOf::parent);
        while let Some(parent) = next {
            if ancestors.len() >= MAX_ANCESTORS || ancestors.contains(&parent) {
                break;
            }
            ancestors.push(parent);
            next = world.get::<ChildOf>(parent).map(ChildOf::parent);
        }
        let mut entry = json!({
            "ancestors": ancestors.iter().map(|a| a.to_bits()).collect::<Vec<_>>(),
            "values": values_of(entity),
        });
        if let Some(name) = name_of(entity) {
            entry["name"] = json!(name);
        }
        out.insert(id, entry);
        ancestors_seen.extend(ancestors);
    }
    for ancestor in ancestors_seen {
        let id = ancestor.to_bits().to_string();
        if out.contains_key(&id) {
            continue;
        }
        let values = values_of(ancestor);
        if values.is_empty() {
            continue;
        }
        let mut entry = json!({"values": values});
        if let Some(name) = name_of(ancestor) {
            entry["name"] = json!(name);
        }
        out.insert(id, entry);
    }
    Value::Object(out)
}

/// The most entities a capture's `hierarchy` table holds, and the most children it lists of
/// one (the rest are counted in its `more`).
pub(crate) const MAX_HIERARCHY: usize = 4096;
const MAX_CHILDREN_LISTED: usize = 256;
/// The most component type names an entry lists, and the longest kept (in chars): what the
/// capture modal's search finds an entity by (`Camera3d`, `Goblin`).
const MAX_COMPONENT_NAMES: usize = 64;
const MAX_COMPONENT_NAME_CHARS: usize = 96;

/// The entity trees `entities` belong to, for the capture modal's outliner and its tree
/// outline (review_0003 F01): each listed entity's topmost ancestor and everything under it,
/// breadth first, at most [`MAX_HIERARCHY`] entities in all. `{"<id>": {"parent"?: id,
/// "children": [ids], "more"?: n, "name"?: text, "kind"?: "camera"|"light"|"mesh"|"ui"|"text",
/// "components": [short type names]}}` — what a person needs to tell the rows apart and find
/// them by (each entity's component types, Bevy's included, at most [`MAX_COMPONENT_NAMES`]),
/// not the values (`components` has the kept ones).
pub(crate) fn capture_hierarchy(world: &World, entities: &[Entity]) -> Value {
    let mut roots: Vec<Entity> = Vec::new();
    for &entity in entities {
        let mut top = entity;
        for _ in 0..MAX_ANCESTORS {
            match world.get::<ChildOf>(top) {
                Some(child_of) if world.get_entity(child_of.parent()).is_ok() => {
                    top = child_of.parent();
                }
                _ => break,
            }
        }
        if !roots.contains(&top) {
            roots.push(top);
        }
    }
    let mut out = Map::new();
    let mut queue: std::collections::VecDeque<Entity> = roots.into_iter().collect();
    while let Some(entity) = queue.pop_front() {
        if out.len() >= MAX_HIERARCHY {
            break;
        }
        let id = entity.to_bits().to_string();
        if out.contains_key(&id) {
            continue;
        }
        let children: Vec<Entity> = world
            .get::<Children>(entity)
            .map(|children| children.iter().collect())
            .unwrap_or_default();
        let listed = &children[..children.len().min(MAX_CHILDREN_LISTED)];
        let mut entry = json!({
            "children": listed.iter().map(|child| child.to_bits()).collect::<Vec<_>>(),
        });
        if children.len() > listed.len() {
            entry["more"] = json!(children.len() - listed.len());
        }
        if let Some(parent) = world.get::<ChildOf>(entity) {
            entry["parent"] = json!(parent.parent().to_bits());
        }
        if let Some(name) = world.get::<Name>(entity) {
            entry["name"] = json!(name.as_str());
        }
        let names = component_names(world, entity);
        if let Some(kind) = kind_of(&names) {
            entry["kind"] = json!(kind);
        }
        if !names.is_empty() {
            entry["components"] = json!(
                names
                    .iter()
                    .take(MAX_COMPONENT_NAMES)
                    .map(|name| name
                        .chars()
                        .take(MAX_COMPONENT_NAME_CHARS)
                        .collect::<String>())
                    .collect::<Vec<_>>()
            );
        }
        out.insert(id, entry);
        queue.extend(listed.iter().copied());
    }
    Value::Object(out)
}

/// The short type names of an entity's components, sorted.
fn component_names(world: &World, entity: Entity) -> Vec<String> {
    let mut names: Vec<String> = world
        .inspect_entity(entity)
        .map(|components| {
            components
                .map(|(_, info)| info.name().shortname().to_string())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// What an entity is, by the components it holds (`names`), for a row without a name.
fn kind_of(names: &[String]) -> Option<&'static str> {
    let has = |name: &str| names.iter().any(|have| have == name);
    [
        ("Camera", "camera"),
        ("PointLight", "light"),
        ("DirectionalLight", "light"),
        ("SpotLight", "light"),
        ("Mesh3d", "mesh"),
        ("Mesh2d", "mesh"),
        ("Sprite", "sprite"),
        ("Text", "text"),
        ("TextSpan", "text"),
        ("Node", "ui"),
    ]
    .into_iter()
    .find(|(component, _)| has(component))
    .map(|(_, kind)| kind)
}

/// The entity ids of a capture table's rows (`entity` of each).
pub(crate) fn row_entities(rows: &Value) -> Vec<Entity> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["entity"].as_u64())
        .filter_map(Entity::try_from_bits)
        .collect()
}

/// The values a capture's `components` map holds for `entity`: its own, then each ancestor's
/// that has an entry, as `[(entity, name, values)]`, nearest first.
#[cfg_attr(not(feature = "record"), allow(dead_code))]
pub(crate) fn values_for(components: &Value, entity: u64) -> Vec<(u64, Option<String>, Value)> {
    let Some(entry) = components.get(entity.to_string()) else {
        return Vec::new();
    };
    let mut out = vec![(
        entity,
        entry["name"].as_str().map(str::to_owned),
        entry["values"].clone(),
    )];
    for ancestor in entry["ancestors"].as_array().into_iter().flatten() {
        let Some(id) = ancestor.as_u64() else {
            continue;
        };
        if let Some(entry) = components.get(id.to_string()) {
            out.push((
                id,
                entry["name"].as_str().map(str::to_owned),
                entry["values"].clone(),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A capture's `hierarchy`: each listed entity's whole tree from its root, named, with
    /// what unnamed entities are; and `sidecar_row` finds an entity that only it holds.
    #[test]
    fn captures_keep_the_trees_of_what_they_show() {
        let mut world = World::new();
        let goblin = world.spawn(Name::new("goblin_1")).id();
        let body = world.spawn(ChildOf(goblin)).id();
        let mesh = world.spawn((ChildOf(body), Camera::default())).id();
        let sword = world.spawn((ChildOf(goblin), Name::new("sword"))).id();
        let other = world.spawn(Name::new("unrelated")).id();
        let table = capture_hierarchy(&world, &[mesh]);
        let entry = |entity: Entity| &table[entity.to_bits().to_string()];
        assert_eq!(table.as_object().unwrap().len(), 4, "{table}");
        assert!(entry(other).is_null());
        assert_eq!(entry(goblin)["name"], json!("goblin_1"));
        assert_eq!(
            entry(goblin)["children"],
            json!([body.to_bits(), sword.to_bits()])
        );
        assert_eq!(entry(mesh)["parent"], json!(body.to_bits()));
        assert_eq!(entry(mesh)["kind"], json!("camera"));
        let names = entry(mesh)["components"].clone();
        assert!(
            names.as_array().unwrap().contains(&json!("Camera")),
            "every component's type name, Bevy's too: {names}"
        );
        assert!(entry(body)["name"].is_null());
        #[cfg(feature = "record")]
        {
            let sidecar = json!({"entities": [], "ui": [], "hierarchy": table});
            let row = crate::record::sidecar_row(&sidecar, goblin.to_bits()).unwrap();
            assert_eq!(row["table"], json!("hierarchy"));
            assert_eq!(row["name"], json!("goblin_1"));
            assert!(crate::record::sidecar_row(&sidecar, other.to_bits()).is_none());
        }
    }

    #[derive(Component, Reflect)]
    #[reflect(Component, @crate::Salient)]
    struct Marked(u32);

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct Plain {
        speed: f32,
    }

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct Huge(Vec<u32>);

    fn test_world(config: CaptureComponents) -> World {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        {
            let mut registry = registry.write();
            registry.register::<Marked>();
            registry.register::<Plain>();
            registry.register::<Huge>();
            registry.register::<Name>();
            registry.register::<Transform>();
        }
        world.insert_resource(registry);
        world.insert_resource(crate::McpHarnessConfig {
            capture_components: config,
            ..Default::default()
        });
        world
    }

    /// The game's components and a marked one are kept, bevy's aren't unless named; a child's
    /// entry points at the parent holding the game's components; a huge value is a size note.
    #[test]
    fn captures_keep_the_games_components() {
        let mut world = test_world(CaptureComponents::default());
        let goblin = world
            .spawn((
                Name::new("goblin"),
                Marked(0),
                Plain { speed: 2.5 },
                Transform::default(),
            ))
            .id();
        let mesh = world.spawn((Transform::default(), ChildOf(goblin))).id();
        let blob = world.spawn(Huge(vec![7; 600_000])).id();
        let table = capture_components(&world, &[mesh, blob]);
        let mesh_entry = &table[mesh.to_bits().to_string()];
        assert_eq!(mesh_entry["values"], json!({}), "{table}");
        assert_eq!(mesh_entry["ancestors"], json!([goblin.to_bits()]));
        let goblin_entry = &table[goblin.to_bits().to_string()];
        assert_eq!(goblin_entry["name"], json!("goblin"));
        assert_eq!(goblin_entry["values"]["Marked"], json!(0));
        assert_eq!(goblin_entry["values"]["Plain"], json!({"speed": 2.5}));
        assert!(
            goblin_entry["values"]["Transform"].is_null(),
            "bevy's: {table}"
        );
        assert!(
            table[blob.to_bits().to_string()]["values"]["Huge"]["omitted"].is_string(),
            "over the limit"
        );
        let values = values_for(&table, mesh.to_bits());
        assert_eq!(values.len(), 2);
        assert_eq!(values[1].1.as_deref(), Some("goblin"));

        let mut world = test_world(CaptureComponents::salient_only().with("Transform"));
        let goblin = world
            .spawn((Marked(3), Plain { speed: 1.0 }, Transform::default()))
            .id();
        let table = capture_components(&world, &[goblin]);
        let values = &table[goblin.to_bits().to_string()]["values"];
        assert_eq!(values["Marked"], json!(3), "{table}");
        assert!(values["Plain"].is_null(), "not marked: {table}");
        assert!(values["Transform"].is_object(), "named: {table}");
    }
}
