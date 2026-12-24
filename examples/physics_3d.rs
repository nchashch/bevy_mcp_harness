//! Demo game: an Avian3D physics yard, for the `physics` screenshot `debug_view` (collider
//! gizmos). Needs the `physics_debug` feature.
//!
//! Crates and a barrel slide down a ramp onto the yard. Space drops another crate from above
//! the ramp; R resets the yard; C toggles the collider gizmos for a person watching. One
//! bug is planted, visible only in the physics view: the barrel's collider is a box, so it
//! slides down the ramp like a crate and stops just past its foot, where a barrel would roll
//! on across the yard. `game/state`: `crates`, `barrel` (its position and its speed of
//! rotation).
//!
//! ```sh
//! cargo run --example physics_3d --features physics_debug                  # a window
//! cargo run --example physics_3d --features physics_debug -- --offscreen   # no window
//! ```
//!
//! What an agent does with it:
//! - `screenshot {"debug_views":["physics"]}` — the same frame with every collider drawn over
//!   its mesh, in the game's collider colour (cyan, chosen to stand out from the crates). The
//!   barrel's collider outline is a box around the cylinder. The gizmos are on for this one
//!   capture only; the next plain `screenshot` is the game as the player sees it.
//! - `game_state` while it slides, and once the yard settles: `spin` stays near 0 (a rolling
//!   barrel's would be several rad/s), and it comes to rest about 1.5 m past the foot of
//!   the ramp instead of rolling on across the yard.
//! - `key` Space — drops a crate; `game_state` `crates` counts it.
#[path = "shared/host.rs"]
mod host;

use std::sync::Arc;

use avian3d::prelude::*;
use bevy::gizmos::config::GizmoConfigStore;
use bevy::prelude::*;

#[derive(Component)]
struct Crate;
#[derive(Component)]
struct Barrel;
#[derive(Resource, Default)]
struct DropCount(u32);
/// The bodies a reset replaces.
type Bodies = Or<(With<Crate>, With<Barrel>)>;

const TITLE: &str = "physics_3d — bevy_mcp_harness demo";

#[cfg_attr(feature = "hotpath", hotpath::main)]
/// Returns the app's exit: `exit_game {"code": n}` and a playtest's verdict (ADR 0025)
/// become the process's exit code.
fn main() -> AppExit {
    let mut app = host::host_app(TITLE, |config| {
        config.state_snapshot = Some(Arc::new(|world: &mut World| {
            let crates = world
                .query_filtered::<(), With<Crate>>()
                .iter(world)
                .count();
            let barrel = world
                .query_filtered::<(&Transform, &AngularVelocity), With<Barrel>>()
                .iter(world)
                .next()
                .map(|(transform, spin)| {
                    let p = transform.translation;
                    serde_json::json!({
                        "position": [p.x, p.y, p.z],
                        "spin": spin.0.length(),
                    })
                });
            serde_json::json!({ "crates": crates, "barrel": barrel })
        }));
    });
    if host::mode() == host::Mode::NoRender {
        // The render-less host has no mesh or material stores; the scene spawns both.
        app.init_asset::<Mesh>().init_asset::<StandardMaterial>();
    }
    app.add_plugins((PhysicsPlugins::default(), PhysicsDebugPlugin))
        .init_resource::<DropCount>()
        .add_systems(Startup, (hide_colliders, setup))
        .add_systems(Update, (drop_crate, reset, toggle_colliders, hud))
        .run()
}

/// The debug plugin's gizmos start enabled; a player shouldn't see them. The harness's
/// `physics` view turns them on for one capture and back off, in the colour set here (avian's
/// default orange disappears against the crates).
fn hide_colliders(mut store: ResMut<GizmoConfigStore>) {
    let (config, physics) = store.config_mut::<PhysicsGizmos>();
    config.enabled = false;
    config.line.width = 2.5;
    physics.collider_color = Some(Color::srgb(0.2, 0.95, 1.0));
}

fn toggle_colliders(keys: Res<ButtonInput<KeyCode>>, mut store: ResMut<GizmoConfigStore>) {
    if keys.just_pressed(KeyCode::KeyC) {
        let config = store.config_mut::<PhysicsGizmos>().0;
        config.enabled = !config.enabled;
    }
}

#[derive(Component)]
struct Hud;

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Name::new("main_camera"),
        Camera3d::default(),
        Transform::from_xyz(-7.5, 4.5, 6.0).looking_at(Vec3::new(0.0, 1.4, -2.2), Vec3::Y),
    ));
    commands.spawn((
        Name::new("sun"),
        DirectionalLight {
            illuminance: 9000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(4.0, 10.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Name::new("yard"),
        RigidBody::Static,
        Collider::cuboid(30.0, 0.2, 30.0),
        Mesh3d(meshes.add(Cuboid::new(30.0, 0.2, 30.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.32, 0.36, 0.3))),
        Transform::from_xyz(0.0, -0.1, 0.0),
    ));
    commands.spawn((
        Name::new("ramp"),
        RigidBody::Static,
        Collider::cuboid(4.0, 0.3, 8.0),
        Mesh3d(meshes.add(Cuboid::new(4.0, 0.3, 8.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.55, 0.45, 0.33))),
        Transform::from_xyz(0.0, 2.0, -4.0).with_rotation(Quat::from_rotation_x(0.45)),
    ));
    spawn_bodies(&mut commands, &mut meshes, &mut materials);
    commands.spawn((
        Hud,
        Text::new(""),
        TextFont::from_font_size(18.0),
        Node {
            position_type: PositionType::Absolute,
            left: px(16),
            top: px(12),
            ..default()
        },
    ));
}

/// The crates and the barrel at the top of the ramp.
fn spawn_bodies(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) {
    let crate_mesh = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let crate_material = materials.add(Color::srgb(0.7, 0.5, 0.25));
    for (i, x) in [-1.2, 0.0, 1.2].into_iter().enumerate() {
        commands.spawn((
            Name::new(format!("crate_{i}")),
            Crate,
            RigidBody::Dynamic,
            Collider::cuboid(1.0, 1.0, 1.0),
            Mesh3d(crate_mesh.clone()),
            MeshMaterial3d(crate_material.clone()),
            Transform::from_xyz(x, 5.5, -6.5),
        ));
    }
    // The planted bug: a cylinder mesh with a box collider. It slides like a crate.
    commands.spawn((
        Name::new("barrel"),
        Barrel,
        RigidBody::Dynamic,
        Collider::cuboid(1.2, 1.4, 1.2),
        Mesh3d(meshes.add(Cylinder::new(0.6, 1.4))),
        MeshMaterial3d(materials.add(Color::srgb(0.35, 0.22, 0.12))),
        Transform::from_xyz(0.0, 5.0, -5.0)
            .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)),
    ));
}

fn drop_crate(
    keys: Res<ButtonInput<KeyCode>>,
    mut count: ResMut<DropCount>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !keys.just_pressed(KeyCode::Space) {
        return;
    }
    count.0 += 1;
    let n = count.0;
    commands.spawn((
        Name::new(format!("dropped_{n}")),
        Crate,
        RigidBody::Dynamic,
        Collider::cuboid(1.0, 1.0, 1.0),
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.75, 0.6, 0.3))),
        Transform::from_xyz((n % 3) as f32 - 1.0, 8.0, -6.5),
    ));
    info!("dropped crate {n}");
}

fn reset(
    keys: Res<ButtonInput<KeyCode>>,
    bodies: Query<Entity, Bodies>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !keys.just_pressed(KeyCode::KeyR) {
        return;
    }
    for entity in &bodies {
        commands.entity(entity).despawn();
    }
    spawn_bodies(&mut commands, &mut meshes, &mut materials);
    info!("yard reset");
}

fn hud(crates: Query<(), With<Crate>>, mut text: Single<&mut Text, With<Hud>>) {
    text.0 = format!(
        "Crates {}  |  Space: drop a crate  |  R: reset  |  C: show colliders",
        crates.iter().count()
    );
}
