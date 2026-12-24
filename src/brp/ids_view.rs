//! The `ids` debug view (`game/screenshot {"debug_view": "ids"}`, feature `render_debug`):
//! one capture in which every mesh is drawn in a flat colour that encodes its row in the
//! capture's `ids` table, saved as a 16-bit grey PNG of those rows (`crate::ids` has the
//! encoding). The poll adds each row's pixel count and box; the overlay picks exactly what is
//! under a click with it, and outlines it.
//!
//! Bevy 0.20 has no entity-id render pass (its picking casts rays on the CPU; only meshlets
//! have a visibility buffer), so this one swaps materials for the frames it takes:
//!
//! - **The camera is a copy, not the game's.** A harness camera ([`IdsCamera`], also a
//!   `HarnessCaptureCamera`, which `keep_ui_camera_drawn_last` leaves alone) is spawned on the
//!   same target with the game camera's `Camera`, projection, render layers and pose (copied
//!   again every frame, so a moving camera is followed), cleared to black, with MSAA,
//!   tonemapping and deband dither off and none of the game camera's post passes (bloom, fog,
//!   auto exposure, anti-aliasing, a skybox): any of those would change the bytes. The other
//!   cameras on the target, the UI's included, are made inactive; a windowed game without an
//!   `IsDefaultUiCamera` gets one on the camera bevy_ui already uses, or the UI would move to
//!   the copy. The game's gizmo groups are turned off (written without change detection, as
//!   the physics view does).
//! - **Materials are swapped by reflection.** Every mesh entity's `MeshMaterial3d<M>` — the
//!   standard material and any type a game registered with `MaterialPlugin` (it registers
//!   `MeshMaterial3d<M>` for reflection) — is taken off with `ReflectComponent::take` and an
//!   [`IdsMaterial`] put on; on `ScreenshotCaptured` the copy goes and everything is put back.
//!   A standard material's alpha cut-out is kept (its base colour alpha and texture): a fence's
//!   holes show what is behind. Blended surfaces are cut at half alpha; other material types
//!   are drawn opaque. Meshes spawned during the warm-up are swapped as they appear.
//! - **The UI is painted on the CPU** from the capture's own `ui` rects, in render order:
//!   rows with text, a name or a role, smaller than 90 % of the frame.
//!
//! What it can't do: vertex shaders that move vertices (a material's own `vertex_shader`,
//! wind, skinning is fine) are drawn unmoved; sprites, `Mesh2d`, particles and custom render
//! passes are not swapped — their pixels don't check and are `unidentified`, never guessed.
//! The view matches the plain capture pixel for pixel only while the game is paused (the
//! overlay pauses it). In a window the flat colours show for the frames the capture takes.
//! The material swap is seen by the game: `Changed`/removal hooks on its material components
//! fire twice.

use std::any::TypeId;

use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::ecs::reflect::ReflectComponent;
use bevy::pbr::{Material, MeshMaterial3d, StandardMaterial};
use bevy::render::render_resource::AsBindGroup;
use bevy::render::view::Msaa;
use bevy::shader::ShaderRef;
use bevy::ui::IsDefaultUiCamera;

use super::*;
use crate::headless::HarnessCaptureCamera;

/// Where `embedded_asset!` puts the shader.
const SHADER: &str = "embedded://bevy_mcp_harness/brp/ids_view.wesl";

/// The rows kept free for the UI (meshes past `MAX_ROWS` minus this are left unswapped).
const UI_ROWS: usize = 4096;

/// The flat material a mesh is drawn with in the ids view.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub(crate) struct IdsMaterial {
    /// The row's colour (`crate::ids::colour_of`), linear.
    #[uniform(0)]
    color: Vec4,
    /// `x`: the alpha cutoff, negative for opaque; `y`: the game material's alpha.
    #[uniform(0)]
    cutout: Vec4,
    #[texture(1)]
    #[sampler(2)]
    mask: Option<Handle<Image>>,
}

impl Material for IdsMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        if self.cutout.x < 0.0 {
            AlphaMode::Opaque
        } else {
            AlphaMode::Mask(self.cutout.x)
        }
    }

    // Forward on a camera without prepasses, whatever the game's default method: the copy has
    // no deferred prepass to write into.
    fn opaque_render_method(&self) -> bevy::material::OpaqueRendererMethod {
        bevy::material::OpaqueRendererMethod::Forward
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }
}

/// Adds the material (rendered hosts with bevy's `PbrPlugin` only: [`check_available`] says
/// why the view is missing otherwise).
pub(crate) fn install(app: &mut App) {
    if !app.is_plugin_added::<bevy::pbr::PbrPlugin>() {
        return;
    }
    bevy::asset::embedded_asset!(app, "ids_view.wesl");
    app.add_plugins(bevy::pbr::MaterialPlugin::<IdsMaterial>::default());
}

/// The harness's camera for an ids capture.
#[derive(Component)]
pub(crate) struct IdsCamera;

/// Why this game can't take an ids capture of `camera` (default: the scene camera), or the
/// camera it would copy.
pub(crate) fn check_available(
    world: &mut World,
    camera: Option<Entity>,
) -> Result<Entity, MethodError> {
    if !world.contains_resource::<Assets<IdsMaterial>>() {
        return Err(MethodError::internal(
            "debug_view \"ids\" needs bevy's PbrPlugin, added before bevy_mcp_harness \
             (DefaultPlugins first)",
        ));
    }
    let camera = render_debug::resolve_camera(world, camera)?;
    if world.get::<Camera3d>(camera).is_none() {
        return Err(MethodError::internal(format!(
            "debug_view \"ids\" draws 3D meshes, and camera {} is not a Camera3d (2D sprites \
             aren't drawn in the ids view yet)",
            camera.to_bits()
        )));
    }
    Ok(camera)
}

/// An ids capture between its request and its `ScreenshotCaptured`.
#[derive(Resource)]
pub(crate) struct PendingIdsCapture {
    path: PathBuf,
    frames: u32,
    swap: Swap,
}

/// A mesh entity's material components, taken off by type.
type Taken = Vec<(TypeId, Box<dyn Reflect>)>;

/// What the view changed, to put back.
#[derive(Default)]
struct Swap {
    /// The game camera copied.
    source: Option<Entity>,
    /// The harness's copy.
    camera: Option<Entity>,
    deactivated: Vec<Entity>,
    /// A camera given `IsDefaultUiCamera` for the capture.
    ui_marker: Option<Entity>,
    /// Gizmo groups turned off, with whether each was on.
    gizmos: Vec<(TypeId, bool)>,
    /// Each swapped entity's row (1-based) and its material components, taken off.
    swapped: Vec<(Entity, Taken)>,
    rows: HashMap<Entity, u16>,
}

/// The swap, kept between the capture's spawn and its `ScreenshotCaptured`.
#[derive(Resource)]
struct IdsRestore(Swap);

/// Starts an ids capture of `camera` into `path`; [`runner`] does the rest.
pub(crate) fn begin_capture(world: &mut World, camera: Entity, path: PathBuf) {
    world.insert_resource(PendingIdsCapture {
        path,
        frames: 0,
        swap: Swap {
            source: Some(camera),
            ..default()
        },
    });
}

/// `Update`: sets a requested ids view up — the copy, the inactive cameras, the swapped
/// materials. Not in `Last` with the rest: `PostUpdate` builds each camera's light cascades,
/// clusters and frusta, and bevy_pbr's render unwraps a camera's cascades — a copy spawned
/// after it panicked the render thread in its first frame.
pub(crate) fn prepare(world: &mut World) {
    let Some(mut pending) = world.remove_resource::<PendingIdsCapture>() else {
        return;
    };
    if pending.swap.camera.is_none() {
        let source = pending.swap.source.expect("set by begin_capture");
        if world.get::<Camera>(source).is_some() {
            set_up(world, &mut pending.swap);
            swap_materials(world, &mut pending.swap);
        }
    }
    world.insert_resource(pending);
}

/// `PostUpdate`, after transform propagation and before the frusta are updated: puts the copy
/// where the game camera is this frame, so culling, the render and the capture's record all
/// see the game camera's pose.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn follow_source(world: &mut World) {
    let Some(pending) = world.remove_resource::<PendingIdsCapture>() else {
        return;
    };
    follow(world, &pending.swap);
    world.insert_resource(pending);
}

/// Every `Last`: swaps meshes that appeared since [`prepare`], then spawns the capture once
/// the pipelines are warm. Also puts the game back if a capture's restore never ran (it
/// stopped blocking after `MAX_IN_FLIGHT_FRAMES`).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn runner(world: &mut World) {
    if !world.contains_resource::<CaptureInFlight>()
        && let Some(IdsRestore(swap)) = world.remove_resource::<IdsRestore>()
    {
        restore(world, swap);
    }
    let Some(mut pending) = world.remove_resource::<PendingIdsCapture>() else {
        return;
    };
    let source = pending.swap.source.expect("set by begin_capture");
    if world.get::<Camera>(source).is_none() {
        warn!("ids capture dropped: camera {source} was despawned");
        restore(world, pending.swap);
        abort_request(world);
        return;
    }
    if pending.swap.camera.is_none() {
        // Requested after this frame's `Update`: [`prepare`] sets it up next frame.
        world.insert_resource(pending);
        return;
    }
    swap_materials(world, &mut pending.swap);
    pending.frames += 1;
    if keep_warming_up(world, pending.frames, "ids") {
        world.insert_resource(pending);
        return;
    }
    let PendingIdsCapture { path, swap, .. } = pending;
    let size = world
        .get::<Camera>(source)
        .and_then(Camera::physical_target_size)
        .unwrap_or(UVec2::ONE);
    // Rows: the swapped meshes in swap order, then the UI rows painted.
    let mut entities: Vec<(u16, Entity)> = swap.rows.iter().map(|(&e, &row)| (row, e)).collect();
    entities.sort();
    let mut table: Vec<serde_json::Value> =
        entities.iter().map(|(_, e)| json!({"entity": e})).collect();
    let ui = crate::ids::ui_rows(&sidecar_ui_table(world), [size.x, size.y]);
    let mut paint = Vec::with_capacity(ui.len());
    for (entity, rect) in ui {
        if table.len() >= crate::ids::MAX_ROWS {
            break;
        }
        table.push(json!({"entity": entity, "ui": true}));
        paint.push((rect, table.len() as u16));
    }
    let meshes = entities.len();
    world.insert_resource(IdsRestore(swap));
    let rows = table.len();
    spawn_capture_with(
        world,
        path.clone(),
        save_ids_to_disk(path.clone(), rows, paint),
    )
    .observe(restore_on_capture);
    extend_capture_record(
        world,
        &path,
        "ids",
        json!({"rows": table, "meshes": meshes}),
    );
    // A mesh the entities table left out (no `Aabb` yet) still gets its components.
    let swapped: Vec<Entity> = entities.iter().map(|(_, e)| *e).collect();
    add_capture_components(world, &path, &swapped);
}

/// The copy, the inactive cameras, the UI marker and the gizmos (module docs).
fn set_up(world: &mut World, swap: &mut Swap) {
    let source = swap.source.expect("set by begin_capture");
    let Some(mut camera) = world.get::<Camera>(source).cloned() else {
        return;
    };
    let target = world
        .get::<RenderTarget>(source)
        .cloned()
        .unwrap_or_default();
    // The camera bevy_ui draws on now, if nothing is marked: it keeps the UI (inactive).
    let marked = world
        .query_filtered::<(), (With<Camera>, With<IsDefaultUiCamera>)>()
        .iter(world)
        .next()
        .is_some();
    if !marked {
        let primary = world
            .query_filtered::<Entity, With<bevy::window::PrimaryWindow>>()
            .iter(world)
            .next();
        let ui_camera = world
            .query::<(Entity, &Camera, &RenderTarget)>()
            .iter(world)
            .filter(|(_, _, target)| match target {
                RenderTarget::Window(WindowRef::Primary) => true,
                RenderTarget::Window(WindowRef::Entity(window)) => Some(*window) == primary,
                _ => false,
            })
            .max_by_key(|(entity, camera, _)| (camera.order, *entity))
            .map(|(entity, ..)| entity);
        if let Some(ui_camera) = ui_camera {
            world.entity_mut(ui_camera).insert(IsDefaultUiCamera);
            swap.ui_marker = Some(ui_camera);
        }
    }
    let mut cameras = world.query::<(Entity, &Camera, &RenderTarget)>();
    swap.deactivated = cameras
        .iter(world)
        .filter(|(_, camera, other)| camera.is_active && same_render_target(&target, other))
        .map(|(entity, ..)| entity)
        .collect();
    for &entity in &swap.deactivated {
        if let Some(mut camera) = world.get_mut::<Camera>(entity) {
            camera.is_active = false;
        }
    }
    camera.is_active = true;
    camera.order = CAPTURE_CAMERA_ORDER + 10;
    camera.clear_color = ClearColorConfig::Custom(Color::BLACK);
    let projection = world.get::<Projection>(source).cloned().unwrap_or_default();
    let layers = world
        .get::<RenderLayers>(source)
        .cloned()
        .unwrap_or_default();
    let copy = world
        .spawn((
            IdsCamera,
            HarnessCaptureCamera,
            Name::new("bevy_mcp_harness ids camera"),
            Camera3d::default(),
            camera,
            target,
            projection,
            layers,
            Msaa::Off,
            Tonemapping::None,
            DebandDither::Disabled,
        ))
        .id();
    swap.camera = Some(copy);
    if let Some(mut store) = world.get_resource_mut::<bevy::gizmos::config::GizmoConfigStore>() {
        for (type_id, config, _) in store.bypass_change_detection().iter_mut() {
            swap.gizmos.push((*type_id, config.enabled));
            config.enabled = false;
        }
    }
}

/// Puts the copy where the game camera is (its pose, projection and viewport), written to
/// both transforms: the copy has no parent, and propagation has run ([`follow_source`]).
fn follow(world: &mut World, swap: &Swap) {
    let (Some(source), Some(copy)) = (swap.source, swap.camera) else {
        return;
    };
    let pose = world.get::<GlobalTransform>(source).copied();
    let projection = world.get::<Projection>(source).cloned();
    let viewport = world.get::<Camera>(source).map(|c| c.viewport.clone());
    let Ok(mut entity) = world.get_entity_mut(copy) else {
        return;
    };
    if let Some(pose) = pose {
        entity.insert((pose.compute_transform(), pose));
    }
    if let Some(projection) = projection {
        entity.insert(projection);
    }
    if let (Some(viewport), Some(mut camera)) = (viewport, entity.get_mut::<Camera>()) {
        camera.viewport = viewport;
    }
}

/// Every reflected `MeshMaterial3d<M>` component type but the view's own.
fn material_types(world: &World) -> Vec<(TypeId, ReflectComponent)> {
    let ours = TypeId::of::<MeshMaterial3d<IdsMaterial>>();
    let registry = world.resource::<AppTypeRegistry>().read();
    registry
        .iter()
        .filter(|registration| registration.type_id() != ours)
        .filter(|registration| {
            let path = registration.type_info().type_path_table();
            path.ident() == Some("MeshMaterial3d") && path.crate_name() == Some("bevy_pbr")
        })
        .filter_map(|registration| {
            Some((
                registration.type_id(),
                registration.data::<ReflectComponent>()?.clone(),
            ))
        })
        .collect()
}

/// A standard material's cut-out, as the view keeps it: `(cutoff, alpha, texture)`; cutoff
/// negative for opaque.
fn cutout_of(material: &StandardMaterial) -> (f32, f32, Option<Handle<Image>>) {
    let alpha = material.base_color.alpha();
    let cutoff = match material.alpha_mode {
        AlphaMode::Opaque => -1.0,
        AlphaMode::Mask(cutoff) => cutoff,
        // Blended and coverage-tested surfaces: half transparent or more doesn't hide.
        _ => 0.5,
    };
    (cutoff, alpha, material.base_color_texture.clone())
}

/// Swaps every mesh entity's material for its row's [`IdsMaterial`] — at set-up, and again
/// for meshes that appeared or got their material back since.
fn swap_materials(world: &mut World, swap: &mut Swap) {
    let types = material_types(world);
    let meshes: Vec<Entity> = world
        .query_filtered::<Entity, With<Mesh3d>>()
        .iter(world)
        .collect();
    for entity in meshes {
        let Ok(entity_ref) = world.get_entity(entity) else {
            continue;
        };
        let present: Vec<&(TypeId, ReflectComponent)> = types
            .iter()
            .filter(|(type_id, _)| entity_ref.contains_type_id(*type_id))
            .collect();
        if present.is_empty() {
            continue;
        }
        let row = match swap.rows.get(&entity) {
            Some(&row) => row,
            None if swap.rows.len() < crate::ids::MAX_ROWS - UI_ROWS => {
                let row = swap.rows.len() as u16 + 1;
                swap.rows.insert(entity, row);
                row
            }
            None => continue,
        };
        let cutout = entity_ref
            .get::<MeshMaterial3d<StandardMaterial>>()
            .and_then(|material| {
                world
                    .resource::<Assets<StandardMaterial>>()
                    .get(&material.0)
            })
            .map(cutout_of)
            .unwrap_or((-1.0, 1.0, None));
        let mut entity_mut = world.entity_mut(entity);
        let mut taken = Vec::new();
        for (type_id, reflect) in present {
            if let Some(component) = reflect.take(&mut entity_mut) {
                taken.push((*type_id, component));
            }
        }
        // A material the game put back replaces the one saved for its type.
        match swap.swapped.iter_mut().find(|(e, _)| *e == entity) {
            Some((_, saved)) => {
                for (type_id, component) in taken {
                    saved.retain(|(t, _)| *t != type_id);
                    saved.push((type_id, component));
                }
            }
            None => swap.swapped.push((entity, taken)),
        }
        if world.get::<MeshMaterial3d<IdsMaterial>>(entity).is_some() {
            continue;
        }
        let [r, g, b] = crate::ids::colour_of(row);
        let (cutoff, alpha, mask) = cutout;
        let material = world
            .resource_mut::<Assets<IdsMaterial>>()
            .add(IdsMaterial {
                color: Vec4::new(
                    crate::ids::srgb_to_linear(r),
                    crate::ids::srgb_to_linear(g),
                    crate::ids::srgb_to_linear(b),
                    1.0,
                ),
                cutout: Vec4::new(cutoff, alpha, 0.0, 0.0),
                mask,
            });
        world.entity_mut(entity).insert(MeshMaterial3d(material));
    }
}

/// Puts back everything [`set_up`] and [`swap_materials`] changed.
fn restore(world: &mut World, swap: Swap) {
    if let Some(copy) = swap.camera
        && let Ok(entity) = world.get_entity_mut(copy)
    {
        entity.despawn();
    }
    for entity in swap.deactivated {
        if let Some(mut camera) = world.get_mut::<Camera>(entity) {
            camera.is_active = true;
        }
    }
    if let Some(entity) = swap.ui_marker
        && let Ok(mut entity) = world.get_entity_mut(entity)
    {
        entity.remove::<IsDefaultUiCamera>();
    }
    if let Some(mut store) = world.get_resource_mut::<bevy::gizmos::config::GizmoConfigStore>() {
        let store = store.bypass_change_detection();
        for (type_id, enabled) in swap.gizmos {
            if let Some((config, _)) = store.get_config_mut_dyn(&type_id) {
                config.enabled = enabled;
            }
        }
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    for (entity, saved) in swap.swapped {
        let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
            continue;
        };
        entity_mut.remove::<MeshMaterial3d<IdsMaterial>>();
        for (type_id, component) in saved {
            if let Some(reflect) = registry.get_type_data::<ReflectComponent>(type_id) {
                reflect.insert(&mut entity_mut, component.as_partial_reflect(), &registry);
            }
        }
    }
}

/// The game back as it was, once the frame is captured (the image is in the event by then).
fn restore_on_capture(_captured: On<ScreenshotCaptured>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        if let Some(IdsRestore(swap)) = world.remove_resource::<IdsRestore>() {
            restore(world, swap);
        }
    });
}

/// The ids capture's encoder: the frame's colours to rows, the UI painted over them, a 16-bit
/// grey PNG written off the main thread (`.tmp`, then renamed, like every capture).
fn save_ids_to_disk(
    path: PathBuf,
    rows: usize,
    paint: Vec<([i64; 4], u16)>,
) -> impl FnMut(On<ScreenshotCaptured>) {
    move |captured: On<ScreenshotCaptured>| {
        let image = captured.image.clone();
        let path = path.clone();
        let paint = paint.clone();
        let encode = move || {
            let Ok(dynamic) = image.try_into_dynamic() else {
                error!(
                    "ids capture: unsupported capture format at {}",
                    path.display()
                );
                return;
            };
            let rgb = dynamic.to_rgb8();
            let size = [rgb.width(), rgb.height()];
            let mut values = crate::ids::indices_of_frame(rgb.as_raw(), rows);
            crate::ids::paint_rects(&mut values, size, &paint);
            let tmp = path.with_extension("png.tmp");
            let result = crate::ids::encode_png(values, size)
                .and_then(|png| std::fs::write(&tmp, png).map_err(|err| err.to_string()))
                .and_then(|()| std::fs::rename(&tmp, &path).map_err(|err| err.to_string()));
            match result {
                Ok(()) => info!(
                    "ids capture saved to {} ({}×{})",
                    path.display(),
                    size[0],
                    size[1]
                ),
                Err(err) => error!("Cannot save ids capture {}: {err}", path.display()),
            }
        };
        match bevy::tasks::AsyncComputeTaskPool::try_get() {
            Some(pool) => pool.spawn(async move { encode() }).detach(),
            None => encode(),
        }
    }
}

/// The swap and its restore on a world, without a render app (the tests).
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Sets the view up for `camera` and swaps the materials.
    pub(crate) fn swap(world: &mut World, camera: Entity) -> SwapHandle {
        let mut swap = Swap {
            source: Some(camera),
            ..default()
        };
        set_up(world, &mut swap);
        follow(world, &swap);
        swap_materials(world, &mut swap);
        SwapHandle(swap)
    }

    /// Swaps meshes that appeared since.
    pub(crate) fn again(world: &mut World, handle: &mut SwapHandle) {
        swap_materials(world, &mut handle.0);
    }

    /// Puts everything back.
    pub(crate) fn put_back(world: &mut World, handle: SwapHandle) {
        restore(world, handle.0);
    }

    pub(crate) struct SwapHandle(Swap);

    impl SwapHandle {
        pub(crate) fn row(&self, entity: Entity) -> Option<u16> {
            self.0.rows.get(&entity).copied()
        }

        pub(crate) fn camera(&self) -> Option<Entity> {
            self.0.camera
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    /// A game's own material type, as `MaterialPlugin` registers it.
    #[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
    struct GameMaterial {
        #[uniform(0)]
        tint: Vec4,
    }

    impl Material for GameMaterial {}

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::transform::TransformPlugin,
        ))
        .init_asset::<StandardMaterial>()
        .init_asset::<GameMaterial>()
        .init_asset::<IdsMaterial>()
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .register_type::<MeshMaterial3d<StandardMaterial>>()
        .register_type::<MeshMaterial3d<GameMaterial>>();
        app.update();
        app
    }

    /// The swap takes every reflected material off the mesh entities (the standard one and a
    /// game's own), gives each its row's flat material — a cut-out kept — swaps meshes that
    /// appear later and a material the game puts back, sets up the camera copy, and puts
    /// everything back: the same handles, the cameras active again, no copy, no marker.
    #[test]
    fn materials_and_cameras_are_swapped_and_put_back() {
        let mut app = app();
        let world = app.world_mut();
        let mesh = Mesh3d(world.resource_mut::<Assets<Mesh>>().add(Cuboid::default()));
        let standard = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgba(1.0, 0.0, 0.0, 0.8),
                alpha_mode: AlphaMode::Mask(0.3),
                ..default()
            });
        let custom = world
            .resource_mut::<Assets<GameMaterial>>()
            .add(GameMaterial { tint: Vec4::ONE });
        let camera = world
            .spawn((Camera3d::default(), Transform::from_xyz(1.0, 2.0, 3.0)))
            .id();
        let hud = world
            .spawn((
                Camera2d,
                Camera {
                    order: 5,
                    ..default()
                },
            ))
            .id();
        let elsewhere = world
            .spawn((
                Camera3d::default(),
                RenderTarget::Image(Handle::<Image>::default().into()),
            ))
            .id();
        let a = world
            .spawn((mesh.clone(), MeshMaterial3d(standard.clone())))
            .id();
        let b = world
            .spawn((mesh.clone(), MeshMaterial3d(custom.clone())))
            .id();
        let bare = world.spawn(mesh.clone()).id();
        app.update();
        let world = app.world_mut();

        let mut swap = swap(world, camera);
        let (row_a, row_b) = (swap.row(a).unwrap(), swap.row(b).unwrap());
        assert_eq!((row_a.min(row_b), row_a.max(row_b)), (1, 2));
        assert_eq!(
            swap.row(bare),
            None,
            "a mesh without a material isn't drawn: not swapped"
        );
        assert!(world.get::<MeshMaterial3d<StandardMaterial>>(a).is_none());
        assert!(world.get::<MeshMaterial3d<GameMaterial>>(b).is_none());
        let flat = |world: &World, entity| {
            let handle = &world.get::<MeshMaterial3d<IdsMaterial>>(entity).unwrap().0;
            world
                .resource::<Assets<IdsMaterial>>()
                .get(handle)
                .unwrap()
                .clone()
        };
        let material = flat(world, a);
        let [r, g, bl] = crate::ids::colour_of(row_a);
        assert_eq!(
            material.color,
            Vec4::new(
                crate::ids::srgb_to_linear(r),
                crate::ids::srgb_to_linear(g),
                crate::ids::srgb_to_linear(bl),
                1.0
            )
        );
        assert_eq!((material.cutout.x, material.cutout.y), (0.3, 0.8));
        assert_eq!(
            flat(world, b).cutout.x,
            -1.0,
            "another material type: opaque"
        );

        // The copy: on the same target, no MSAA or tonemapping, cleared black, the camera's
        // pose; the game cameras on that target off, the one elsewhere on.
        let copy = swap.camera().unwrap();
        assert_eq!(world.get::<Msaa>(copy), Some(&Msaa::Off));
        assert_eq!(world.get::<Tonemapping>(copy), Some(&Tonemapping::None));
        let copy_camera = world.get::<Camera>(copy).unwrap();
        assert!(copy_camera.is_active);
        assert!(
            matches!(copy_camera.clear_color, ClearColorConfig::Custom(c) if c == Color::BLACK)
        );
        assert_eq!(
            world.get::<Transform>(copy).unwrap().translation,
            Vec3::new(1.0, 2.0, 3.0)
        );
        let active = |world: &World, entity| world.get::<Camera>(entity).unwrap().is_active;
        assert!(!active(world, camera) && !active(world, hud));
        assert!(active(world, elsewhere));
        // The UI stays on the camera bevy_ui chose (the highest window camera), now inactive.
        assert!(world.get::<IsDefaultUiCamera>(hud).is_some());

        // A mesh spawned during the warm-up, and a material the game put back.
        let late = world
            .spawn((mesh.clone(), MeshMaterial3d(standard.clone())))
            .id();
        let other = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        world.entity_mut(a).insert(MeshMaterial3d(other.clone()));
        again(world, &mut swap);
        assert_eq!(swap.row(late), Some(3));
        assert_eq!(swap.row(a), Some(row_a), "a row is kept");
        assert!(world.get::<MeshMaterial3d<StandardMaterial>>(a).is_none());

        put_back(world, swap);
        assert_eq!(
            world.get::<MeshMaterial3d<StandardMaterial>>(a).unwrap().0,
            other
        );
        assert_eq!(
            world.get::<MeshMaterial3d<GameMaterial>>(b).unwrap().0,
            custom
        );
        assert_eq!(
            world
                .get::<MeshMaterial3d<StandardMaterial>>(late)
                .unwrap()
                .0,
            standard
        );
        for entity in [a, b, late] {
            assert!(world.get::<MeshMaterial3d<IdsMaterial>>(entity).is_none());
        }
        assert!(world.get_entity(copy).is_err());
        assert!(active(world, camera) && active(world, hud) && active(world, elsewhere));
        assert!(world.get::<IsDefaultUiCamera>(hud).is_none());
    }
}
