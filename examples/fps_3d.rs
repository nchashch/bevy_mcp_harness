//! Demo game: a 3D first-person room, for camera control, aiming and mesh picking.
//!
//! Mouse motion looks around (yaw on the player body, pitch on its child camera); WASD walks
//! relative to the view. Left click fires a ray from the screen center: a hit target cube
//! despawns. One more target (the blue orb) also reacts to cursor picking (`PointerClick`),
//! like a point-and-click object. In the window, a click grabs the mouse and Esc releases it. E within 3 m of the door opens it;
//! standing on the exit pad behind it wins. `game/state`: `targets_hit`, `won`,
//! `player_position`.
//!
//! ```sh
//! cargo run --example fps_3d                    # a window: play it yourself, or let an agent
//! cargo run --example fps_3d -- --offscreen      # no window; --no-render: no GPU either
//! ```
//!
//! What an agent does with it (MCP tools; `enable_tools {"groups":["scene","time"]}` lists
//! the ones beyond the core set):
//! - `cameras` — `eye_camera` with its world position and yaw/pitch, and `parent` (the
//!   player body: move that, not the camera).
//! - `aim_at {"name":"blue_orb"}` — turns the view until the orb is centered, learning the
//!   mouse gain (this game: 0.003 rad per count at ≈ 966 px/rad → 0.345 counts per px).
//! - `click_entity {"name":"blue_orb"}` — the orb reacts to cursor picking. Its center is
//!   under the crosshair (a UI node, which takes the hover), so the tool clicks another point
//!   of it — the check that the entity is really under the pointer is bevy_picking's.
//! - `time_control {"action":"pause"}` + `step_frames {"frames":30,"hold_keys":["KeyW"]}` —
//!   exactly 2 m forward (4 m/s × 0.5 s), deterministic.
//! - `aim_at {"name":"target_1"}`, then `input_sequence` with a Left press + release —
//!   shoots; `game_state` counts the hit.
#[path = "shared/host.rs"]
mod host;

use std::sync::Arc;

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings};
use bevy::prelude::*;

#[derive(Component)]
struct PlayerBody;
#[derive(Component)]
struct PlayerEye;
#[derive(Component)]
struct Target;
#[derive(Component)]
struct Door {
    open: bool,
}
#[derive(Component)]
struct ExitPad;
#[derive(Component)]
struct Hud;
#[derive(Resource, Default)]
struct Progress {
    targets_hit: u32,
    won: bool,
}

const TITLE: &str = "fps_3d — bevy_mcp_harness demo";

#[cfg_attr(feature = "hotpath", hotpath::main)]
/// Returns the app's exit: `exit_game {"code": n}` and a playtest's verdict (ADR 0025)
/// become the process's exit code.
fn main() -> AppExit {
    let mut app = host::host_app(TITLE, |config| {
        config.state_snapshot = Some(Arc::new(|world: &mut World| {
            let progress = world.resource::<Progress>();
            let (hit, won) = (progress.targets_hit, progress.won);
            let position = world
                .query_filtered::<&Transform, With<PlayerBody>>()
                .iter(world)
                .next()
                .map(|t| [t.translation.x, t.translation.y, t.translation.z]);
            serde_json::json!({ "targets_hit": hit, "won": won, "player_position": position })
        }));
    });
    app.add_plugins(MeshPickingPlugin)
        .init_resource::<Progress>()
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (look, walk, shoot, use_door, animate_door, win, hud).chain(),
        )
        .add_systems(Update, grab_mouse)
        .run()
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: Option<ResMut<Assets<StandardMaterial>>>,
) {
    let mut mat = |c: Color| {
        materials
            .as_mut()
            .map(|m| MeshMaterial3d(m.add(StandardMaterial::from(c))))
    };
    let mut spawn = |commands: &mut Commands,
                     name: &str,
                     mesh: Handle<Mesh>,
                     color: Color,
                     transform: Transform| {
        let mut e = commands.spawn((Name::new(name.to_string()), Mesh3d(mesh), transform));
        if let Some(m) = mat(color) {
            e.insert(m);
        }
        e.id()
    };
    spawn(
        &mut commands,
        "floor",
        meshes.add(Plane3d::default().mesh().size(30.0, 30.0)),
        Color::srgb(0.3, 0.3, 0.3),
        Transform::IDENTITY,
    );
    let wall = meshes.add(Cuboid::new(30.0, 4.0, 0.5));
    // Back wall with a 2 m gap for the door at x = 0.
    spawn(
        &mut commands,
        "wall_left",
        meshes.add(Cuboid::new(14.0, 4.0, 0.5)),
        Color::srgb(0.5, 0.45, 0.4),
        Transform::from_xyz(-8.0, 2.0, -10.0),
    );
    spawn(
        &mut commands,
        "wall_right",
        meshes.add(Cuboid::new(14.0, 4.0, 0.5)),
        Color::srgb(0.5, 0.45, 0.4),
        Transform::from_xyz(8.0, 2.0, -10.0),
    );
    spawn(
        &mut commands,
        "wall_front",
        wall,
        Color::srgb(0.5, 0.45, 0.4),
        Transform::from_xyz(0.0, 2.0, 10.0),
    );
    let door = spawn(
        &mut commands,
        "door",
        meshes.add(Cuboid::new(2.0, 3.0, 0.3)),
        Color::srgb(0.45, 0.25, 0.1),
        Transform::from_xyz(0.0, 1.5, -10.0),
    );
    commands.entity(door).insert(Door { open: false });
    let pad = spawn(
        &mut commands,
        "exit_pad",
        meshes.add(Cylinder::new(1.0, 0.1)),
        Color::srgb(0.1, 0.9, 0.4),
        Transform::from_xyz(0.0, 0.05, -14.0),
    );
    commands.entity(pad).insert(ExitPad);
    let cube = meshes.add(Cuboid::new(0.8, 0.8, 0.8));
    for (i, (pos, color)) in [
        (Vec3::new(-6.0, 1.5, -6.0), Color::srgb(0.9, 0.2, 0.2)),
        (Vec3::new(6.0, 1.0, -4.0), Color::srgb(0.9, 0.6, 0.1)),
        (Vec3::new(9.0, 2.5, 4.0), Color::srgb(0.8, 0.2, 0.8)),
    ]
    .into_iter()
    .enumerate()
    {
        let target = spawn(
            &mut commands,
            &format!("target_{i}"),
            cube.clone(),
            color,
            Transform::from_translation(pos),
        );
        commands.entity(target).insert(Target);
    }
    // Cursor-picked target. It is a `Target` too, so a person with the mouse grabbed (the
    // cursor pinned) can shoot it; the observer is the point-and-click path agents test.
    let blue = spawn(
        &mut commands,
        "blue_orb",
        meshes.add(Sphere::new(0.5)),
        Color::srgb(0.2, 0.3, 1.0),
        Transform::from_xyz(-3.0, 0.5, 2.0),
    );
    commands.entity(blue).insert(Target).observe(
        |click: On<bevy::picking::events::PointerClick>,
         mut commands: Commands,
         mut progress: ResMut<Progress>| {
            commands.entity(click.entity).despawn();
            progress.targets_hit += 1;
        },
    );
    commands.spawn((
        DirectionalLight {
            illuminance: 8000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(3.0, 10.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight {
        brightness: 300.0,
        ..default()
    });
    commands
        .spawn((
            Name::new("player"),
            PlayerBody,
            Transform::from_xyz(0.0, 0.0, 6.0),
            Visibility::default(),
        ))
        .with_children(|body| {
            body.spawn((
                Name::new("eye_camera"),
                PlayerEye,
                Camera3d::default(),
                Transform::from_xyz(0.0, 1.7, 0.0),
            ));
        });
    // HUD: crosshair + counter.
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: percent(50),
            top: percent(50),
            margin: UiRect::new(px(-3), px(0), px(-3), px(0)),
            width: px(6),
            height: px(6),
            ..default()
        },
        BackgroundColor(Color::WHITE),
    ));
    commands.spawn((
        Hud,
        Text::new(""),
        Node {
            position_type: PositionType::Absolute,
            left: px(10),
            top: px(10),
            ..default()
        },
    ));
}

fn look(
    motion: Res<AccumulatedMouseMotion>,
    mut body: Single<&mut Transform, (With<PlayerBody>, Without<PlayerEye>)>,
    mut eye: Single<&mut Transform, (With<PlayerEye>, Without<PlayerBody>)>,
) {
    const SENSITIVITY: f32 = 0.003;
    body.rotate_y(-motion.delta.x * SENSITIVITY);
    let (_, pitch, _) = eye.rotation.to_euler(EulerRot::YXZ);
    let pitch = (pitch - motion.delta.y * SENSITIVITY).clamp(-1.4, 1.4);
    eye.rotation = Quat::from_rotation_x(pitch);
}

fn walk(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    doors: Query<(&Transform, &Door), Without<PlayerBody>>,
    mut body: Single<&mut Transform, With<PlayerBody>>,
) {
    let forward = body.forward().as_vec3().with_y(0.0).normalize_or_zero();
    let right = body.right().as_vec3().with_y(0.0).normalize_or_zero();
    let mut direction = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        direction += forward;
    }
    if keys.pressed(KeyCode::KeyS) {
        direction -= forward;
    }
    if keys.pressed(KeyCode::KeyD) {
        direction += right;
    }
    if keys.pressed(KeyCode::KeyA) {
        direction -= right;
    }
    let mut next = body.translation + direction.normalize_or_zero() * 4.0 * time.delta_secs();
    next.x = next.x.clamp(-14.0, 14.0);
    next.z = next.z.clamp(-14.5, 9.5);
    // The back wall blocks except through an open door.
    let crossing =
        (body.translation.z > -9.6) != (next.z > -9.6) || (next.z < -9.6 && next.z > -10.4);
    let door_open = doors.iter().any(|(_, door)| door.open);
    if crossing && !(door_open && next.x.abs() < 0.8) {
        next.z = body.translation.z;
    }
    body.translation = next;
}

fn shoot(
    mouse: Res<ButtonInput<MouseButton>>,
    eye: Single<&GlobalTransform, With<PlayerEye>>,
    targets: Query<(), With<Target>>,
    mut ray_cast: MeshRayCast,
    mut commands: Commands,
    mut progress: ResMut<Progress>,
) {
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let ray = Ray3d::new(eye.translation(), eye.forward());
    if let Some((entity, _)) = ray_cast
        .cast_ray(ray, &MeshRayCastSettings::default())
        .first()
        && targets.contains(*entity)
    {
        commands.entity(*entity).despawn();
        progress.targets_hit += 1;
    }
}

/// A person plays with the mouse grabbed: a click into the focused window grabs it (hidden,
/// locked in place, so motion turns the view instead of leaving the window), Esc releases it.
/// Only a focused window grabs: an agent clicking over MCP into a window in the background
/// never takes the person's mouse.
fn grab_mouse(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut window: Query<
        (&Window, &mut bevy::window::CursorOptions),
        With<bevy::window::PrimaryWindow>,
    >,
) {
    let Ok((window, mut cursor)) = window.single_mut() else {
        return;
    };
    if mouse.just_pressed(MouseButton::Left) && window.focused {
        cursor.grab_mode = bevy::window::CursorGrabMode::Locked;
        cursor.visible = false;
    }
    if keys.just_pressed(KeyCode::Escape) {
        cursor.grab_mode = bevy::window::CursorGrabMode::None;
        cursor.visible = true;
    }
}

fn use_door(
    keys: Res<ButtonInput<KeyCode>>,
    body: Single<&Transform, With<PlayerBody>>,
    mut doors: Query<(&Transform, &mut Door), Without<PlayerBody>>,
) {
    if !keys.just_pressed(KeyCode::KeyE) {
        return;
    }
    for (transform, mut door) in &mut doors {
        if transform
            .translation
            .with_y(0.0)
            .distance(body.translation.with_y(0.0))
            < 3.0
        {
            door.open = true;
        }
    }
}

fn animate_door(time: Res<Time>, mut doors: Query<(&mut Transform, &Door)>) {
    for (mut transform, door) in &mut doors {
        let target = if door.open { 4.6 } else { 1.5 };
        transform.translation.y += (target - transform.translation.y)
            .clamp(-2.0 * time.delta_secs(), 2.0 * time.delta_secs());
    }
}

fn win(
    body: Single<&Transform, With<PlayerBody>>,
    pads: Query<&Transform, With<ExitPad>>,
    mut progress: ResMut<Progress>,
) {
    if pads.iter().any(|pad| {
        pad.translation
            .with_y(0.0)
            .distance(body.translation.with_y(0.0))
            < 1.0
    }) {
        progress.won = true;
    }
}

fn hud(progress: Res<Progress>, mut text: Single<&mut Text, With<Hud>>) {
    text.0 = if progress.won {
        "YOU WIN".into()
    } else {
        format!("Targets: {}/4   [E] open door", progress.targets_hit)
    };
}
