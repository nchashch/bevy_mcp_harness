//! Demo game: a small third-person 3D quest — the README's showcase scene, and a 3D game an
//! agent plays end to end.
//!
//! A castle courtyard at dusk: the hero (blue) starts on the path; three goblins (green)
//! patrol the grass and chase the hero when it comes within 5 m — each touch costs a heart.
//! The Ring of Opening (gold) lies by the crates; with it, the castle gate opens when the hero
//! walks up to it; through the gate is the win. The chest by the tower opens with a click
//! (+50 gold). WASD/arrows move (4 m/s); R restarts after a game over or a win. The game registers no
//! `game/state` hook: its `Quest` resource and `Phase` state are reflected, so the default
//! snapshot shows them.
//!
//! ```sh
//! cargo run --example quest_3d                  # a window: play it yourself, or let an agent
//! cargo run --example quest_3d -- --offscreen    # no window; --no-render: no GPU either
//! ```
//!
//! What an agent does with it (MCP tools; `enable_tools {"groups":["scene","world","time","report"]}`
//! lists the ones beyond the core set):
//! - `game_state` — no hook, so the default snapshot: `{states: {Phase: "Playing"},
//!   resources: {Quest: {hearts: 3, gold: 0, has_ring: false, gate_open: false}}}`.
//! - `time_control {"action":"pause"}` — the goblins freeze; `screenshot` — the frame, with
//!   every named entity's screen box in its `entities` table.
//! - `click_entity {"name":"chest"}` — mesh picking hits the chest; it opens: `gold` 50.
//! - `step_frames {"frames":30,"hold_keys":["KeyA"]}` — exactly 2 m to the left (4 m/s).
//! - `find_entities {"name_contains":"goblin"}` + `inspect` — each `Goblin`'s patrol and
//!   whether it is `chasing`.
//! - A real run: short `step_frames` toward the ring, re-reading the hero's `Transform`
//!   between steps, then up the path to the gate — or this game's own cheat, `teleport
//!   {"to":"ring"}` / `{"to":"gate"}` (a method it registers, and the tool that calls it), to
//!   set up a test directly. The harness has no tool that writes the world; a game offers
//!   the shortcuts it wants tested with, and a replay runs them again.
//! - `logs {"level":"info","target":"quest_3d","since":0}` — the story of the run: `opened
//!   the chest`, `hero hit by goblin_1`, `picked up the Ring of Opening`, `the gate opens`, `the hero
//!   entered the castle`.
//! - `annotate` on a capture — boxes, a route and notes anchored to `{{e:hero.x}}`,
//!   `{{e:ring_of_opening.cx}}` and friends: the README's showcase image
//!   (`docs/screenshots/annotated.png`).
#[path = "shared/host.rs"]
mod host;

use bevy::prelude::*;

#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Reflect)]
enum Phase {
    #[default]
    Playing,
    Won,
    GameOver,
}

/// The quest's progress: reflected, so the default `game_state` snapshot shows it.
#[derive(Resource, Reflect, Clone)]
#[reflect(Resource)]
struct Quest {
    hearts: u32,
    gold: u32,
    has_ring: bool,
    gate_open: bool,
}

impl Default for Quest {
    fn default() -> Self {
        Quest {
            hearts: 3,
            gold: 0,
            has_ring: false,
            gate_open: false,
        }
    }
}

/// Marked salient (`@bevy_mcp_harness::Salient`): every capture keeps its value for whoever
/// annotates the capture later. (Being the game's own and reflected, it would be kept anyway
/// under the default `CaptureComponents`; the mark keeps it under `salient_only()` too.)
#[derive(Component, Reflect)]
#[reflect(Component, @bevy_mcp_harness::Salient)]
struct Hero {
    /// Seconds of invulnerability left after a hit.
    shield: f32,
}
#[derive(Component, Reflect)]
#[reflect(Component)]
struct Goblin {
    from: Vec2,
    to: Vec2,
    speed: f32,
    chasing: bool,
}
#[derive(Component)]
struct RingOfOpening;
#[derive(Component)]
struct Gate;
#[derive(Component, Reflect)]
#[reflect(Component, @bevy_mcp_harness::Salient)]
struct Chest {
    open: bool,
}
#[derive(Component)]
struct ChestLid;
#[derive(Component)]
struct FollowCamera;
#[derive(Component)]
struct Hud;

/// Query filters that keep the hero's and the others' `Transform` borrows disjoint.
type GoblinsNotHero = (With<Goblin>, Without<Hero>);
type HeroNotCamera = (With<Hero>, Without<FollowCamera>);

const HERO_START: Vec3 = Vec3::new(-1.0, 0.0, 5.0);
const GATE_Z: f32 = -12.0;
/// The follow camera: behind and above the hero, looking ahead toward the castle.
const CAMERA_OFFSET: Vec3 = Vec3::new(0.0, 8.5, 11.0);
const CAMERA_LOOK: Vec3 = Vec3::new(0.0, 1.5, -6.0);

const TITLE: &str = "quest_3d — bevy_mcp_harness demo";

/// Where the cheat puts the hero.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Place {
    /// On the Ring of Opening (picked up the next frame).
    Ring,
    /// On the path, two metres before the gate (close enough to open it with the ring).
    Gate,
    /// Where the hero starts.
    Start,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct TeleportArgs {
    to: Place,
}

/// The cheat's tool: typed arguments, calling the game's method.
fn teleport_tool() -> bevy_mcp_harness::HarnessTool {
    bevy_mcp_harness::HarnessTool::new(
        "teleport",
        "Cheat (quest_3d's own): puts the hero on the ring, before the gate, or at the start. \
         Returns where the hero is.",
        |client: bevy_mcp_harness::HarnessClient, args: TeleportArgs| async move {
            client
                .call("game/teleport", serde_json::json!({"to": args.to}))
                .await
        },
    )
}

/// `game/teleport {"to": "ring" | "gate" | "start"}`.
fn teleport(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> bevy_mcp_harness::MethodResult {
    let TeleportArgs { to } = params
        .0
        .and_then(|params| serde_json::from_value(params).ok())
        .ok_or_else(|| {
            bevy_mcp_harness::MethodError::invalid_params("`to`: ring, gate or start")
        })?;
    let at = match to {
        Place::Ring => world
            .query_filtered::<&Transform, With<RingOfOpening>>()
            .iter(world)
            .next()
            .map(|ring| ring.translation)
            .ok_or_else(|| bevy_mcp_harness::MethodError::invalid_params("the ring is taken"))?,
        Place::Gate => Vec3::new(0.0, 0.0, GATE_Z + 2.0),
        Place::Start => HERO_START,
    };
    let mut hero = world.query_filtered::<&mut Transform, With<Hero>>();
    let mut hero = hero
        .single_mut(world)
        .map_err(|_| bevy_mcp_harness::MethodError::internal("no hero"))?;
    hero.translation.x = at.x;
    hero.translation.z = at.z;
    Ok(serde_json::json!({"x": at.x, "z": at.z}))
}

#[cfg_attr(feature = "hotpath", hotpath::main)]
/// Returns the app's exit: `exit_game {"code": n}` and a playtest's verdict (ADR 0025)
/// become the process's exit code.
fn main() -> AppExit {
    let mut app = host::host_app(TITLE, |config| config.extra_tools.push(teleport_tool()));
    bevy_mcp_harness::register_game_method(&mut app, "game/teleport", teleport);
    app.add_plugins(MeshPickingPlugin)
        .register_type::<Quest>()
        .register_type::<Goblin>()
        .register_type::<Hero>()
        .register_type::<Chest>()
        .init_state::<Phase>()
        .register_type_state::<Phase>()
        .init_resource::<Quest>()
        .insert_resource(ClearColor(Color::srgb(0.42, 0.52, 0.68)))
        .add_systems(Startup, (setup_world, setup_hud))
        .add_systems(OnEnter(Phase::Playing), spawn_actors)
        .add_systems(
            Update,
            (
                move_hero,
                move_goblins,
                take_hits,
                pick_up_ring,
                open_gate,
                enter_castle,
            )
                .chain()
                .run_if(in_state(Phase::Playing)),
        )
        .add_systems(
            Update,
            (spin_ring, animate_gate, animate_chest, follow_camera, hud),
        )
        .add_systems(Update, restart.run_if(not(in_state(Phase::Playing))))
        .run()
}

/// Materials exist only in rendered hosts; render-less hosts get the meshes (bounds, picking).
struct Paint<'a> {
    meshes: ResMut<'a, Assets<Mesh>>,
    materials: Option<ResMut<'a, Assets<StandardMaterial>>>,
}

impl Paint<'_> {
    fn spawn(
        &mut self,
        commands: &mut Commands,
        name: Option<&str>,
        mesh: impl Into<Mesh>,
        material: StandardMaterial,
        transform: Transform,
    ) -> Entity {
        let mut entity = commands.spawn((Mesh3d(self.meshes.add(mesh.into())), transform));
        if let Some(name) = name {
            entity.insert(Name::new(name.to_owned()));
        }
        if let Some(materials) = self.materials.as_mut() {
            entity.insert(MeshMaterial3d(materials.add(material)));
        }
        entity.id()
    }
}

fn matte(color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        perceptual_roughness: 0.9,
        ..default()
    }
}

fn setup_world(
    mut commands: Commands,
    meshes: ResMut<Assets<Mesh>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
) {
    let mut paint = Paint { meshes, materials };
    let p = &mut paint;
    let c = &mut commands;

    // Ground, path, moat and bridge.
    p.spawn(
        c,
        Some("grass"),
        Plane3d::default().mesh().size(160.0, 160.0),
        matte(Color::srgb(0.30, 0.46, 0.22)),
        Transform::IDENTITY,
    );
    p.spawn(
        c,
        None,
        Cuboid::new(3.0, 0.04, 16.0),
        matte(Color::srgb(0.62, 0.52, 0.36)),
        Transform::from_xyz(0.0, 0.02, 2.0),
    );
    let water = StandardMaterial {
        base_color: Color::srgb(0.14, 0.32, 0.52),
        perceptual_roughness: 0.08,
        reflectance: 0.6,
        ..default()
    };
    p.spawn(
        c,
        Some("moat"),
        Cuboid::new(120.0, 0.06, 3.4),
        water,
        Transform::from_xyz(0.0, 0.01, -8.0),
    );
    p.spawn(
        c,
        Some("bridge"),
        Cuboid::new(3.4, 0.3, 4.2),
        matte(Color::srgb(0.45, 0.30, 0.17)),
        Transform::from_xyz(0.0, 0.15, -8.0),
    );
    for side in [-1.0, 1.0] {
        p.spawn(
            c,
            None,
            Cuboid::new(0.15, 0.5, 4.2),
            matte(Color::srgb(0.36, 0.23, 0.12)),
            Transform::from_xyz(side * 1.6, 0.5, -8.0),
        );
    }

    // The castle wall, crenellated, with a 4 m gateway between two towers; long enough to
    // fade into the fog at either side of the widest window.
    let stone = Color::srgb(0.58, 0.55, 0.50);
    for side in [-1.0f32, 1.0] {
        p.spawn(
            c,
            None,
            Cuboid::new(48.0, 5.0, 1.4),
            matte(stone),
            Transform::from_xyz(side * 26.0, 2.5, GATE_Z),
        );
        for i in 0..24 {
            let x = side * (2.8 + i as f32 * 2.0);
            p.spawn(
                c,
                None,
                Cuboid::new(0.9, 0.8, 1.4),
                matte(stone),
                Transform::from_xyz(x, 5.4, GATE_Z),
            );
        }
        let tower = p.spawn(
            c,
            Some(if side < 0.0 {
                "tower_left"
            } else {
                "tower_right"
            }),
            Cylinder::new(1.7, 8.0),
            matte(Color::srgb(0.52, 0.50, 0.46)),
            Transform::from_xyz(side * 3.6, 4.0, GATE_Z),
        );
        let roof = p.spawn(
            c,
            None,
            Cone {
                radius: 2.1,
                height: 2.8,
            },
            matte(Color::srgb(0.55, 0.16, 0.12)),
            Transform::from_xyz(0.0, 5.4, 0.0),
        );
        c.entity(tower).add_child(roof);
    }
    p.spawn(
        c,
        None,
        Cuboid::new(4.2, 1.2, 1.6),
        matte(stone),
        Transform::from_xyz(0.0, 5.4, GATE_Z),
    );
    // A portcullis: a dark backing with iron bars in front, raised as one when it opens.
    let iron = StandardMaterial {
        base_color: Color::srgb(0.22, 0.21, 0.2),
        metallic: 0.9,
        perceptual_roughness: 0.4,
        ..default()
    };
    let gate = p.spawn(
        c,
        Some("gate"),
        Cuboid::new(3.6, 4.8, 0.1),
        matte(Color::srgb(0.05, 0.05, 0.06)),
        Transform::from_xyz(0.0, 2.4, GATE_Z),
    );
    let mut bars = Vec::new();
    for i in 0..7 {
        bars.push(p.spawn(
            c,
            None,
            Cuboid::new(0.12, 4.8, 0.12),
            iron.clone(),
            Transform::from_xyz(-1.5 + i as f32 * 0.5, 0.0, 0.12),
        ));
    }
    for y in [-1.6, 0.0, 1.6] {
        bars.push(p.spawn(
            c,
            None,
            Cuboid::new(3.6, 0.12, 0.12),
            iron.clone(),
            Transform::from_xyz(0.0, y, 0.12),
        ));
    }
    c.entity(gate).insert(Gate).add_children(&bars);

    // Torches by the bridge: posts, flames and warm lights.
    for (i, side) in [-1.0f32, 1.0].into_iter().enumerate() {
        let x = side * 2.4;
        p.spawn(
            c,
            None,
            Cylinder::new(0.08, 1.8),
            matte(Color::srgb(0.25, 0.17, 0.10)),
            Transform::from_xyz(x, 0.9, -5.6),
        );
        let flame = StandardMaterial {
            base_color: Color::srgb(1.0, 0.45, 0.1),
            emissive: LinearRgba::rgb(1.4, 0.45, 0.05),
            ..default()
        };
        p.spawn(
            c,
            Some(&format!("torch_{i}")),
            Sphere::new(0.17),
            flame,
            Transform::from_xyz(x, 1.9, -5.6),
        );
        c.spawn((
            PointLight {
                color: Color::srgb(1.0, 0.62, 0.3),
                intensity: 120_000.0,
                range: 12.0,
                shadow_maps_enabled: true,
                ..default()
            },
            Transform::from_xyz(x, 2.1, -5.4),
        ));
    }

    // Pines, crates and barrels.
    for (i, (x, z, s)) in [
        (-9.0, 1.0, 1.2),
        (-12.5, -3.5, 1.5),
        (-7.0, 9.0, 1.0),
        (10.0, 6.0, 1.3),
        (13.5, -2.5, 1.6),
        (-15.0, 5.5, 1.1),
        (16.0, 9.0, 1.2),
    ]
    .into_iter()
    .enumerate()
    {
        let trunk = p.spawn(
            c,
            Some(&format!("tree_{i}")),
            Cylinder::new(0.18 * s, 1.4 * s),
            matte(Color::srgb(0.33, 0.22, 0.13)),
            Transform::from_xyz(x, 0.7 * s, z),
        );
        for (layer, (radius, height, y)) in [(1.3, 2.0, 1.4), (1.0, 1.7, 2.3), (0.65, 1.4, 3.1)]
            .into_iter()
            .enumerate()
        {
            let shade = 0.24 + layer as f32 * 0.04;
            let cone = p.spawn(
                c,
                None,
                Cone {
                    radius: radius * s,
                    height: height * s,
                },
                matte(Color::srgb(0.10, shade, 0.14)),
                Transform::from_xyz(0.0, (y - 0.7) * s, 0.0),
            );
            c.entity(trunk).add_child(cone);
        }
    }
    let wood = Color::srgb(0.55, 0.38, 0.20);
    for (i, (x, y, z, angle)) in [
        (6.4, 0.45, -3.2, 0.2),
        (7.4, 0.45, -3.6, -0.3),
        (6.9, 1.35, -3.4, 0.6),
    ]
    .into_iter()
    .enumerate()
    {
        p.spawn(
            c,
            Some(&format!("crate_{i}")),
            Cuboid::new(0.9, 0.9, 0.9),
            matte(wood),
            Transform::from_xyz(x, y, z).with_rotation(Quat::from_rotation_y(angle)),
        );
    }
    for (i, (x, z)) in [(8.6, -2.6), (8.9, -1.6)].into_iter().enumerate() {
        p.spawn(
            c,
            Some(&format!("barrel_{i}")),
            Cylinder::new(0.38, 1.0),
            matte(Color::srgb(0.42, 0.27, 0.14)),
            Transform::from_xyz(x, 0.5, z),
        );
    }

    // The chest, opened by a click.
    let chest = p.spawn(
        c,
        Some("chest"),
        Cuboid::new(1.1, 0.6, 0.7),
        matte(Color::srgb(0.48, 0.28, 0.12)),
        Transform::from_xyz(-6.2, 0.3, -5.0).with_rotation(Quat::from_rotation_y(0.35)),
    );
    let gold = StandardMaterial {
        base_color: Color::srgb(0.95, 0.75, 0.2),
        metallic: 0.9,
        perceptual_roughness: 0.3,
        ..default()
    };
    let lid = p.spawn(
        c,
        None,
        Cuboid::new(1.14, 0.22, 0.74),
        gold,
        Transform::from_xyz(0.0, 0.41, 0.0),
    );
    c.entity(lid).insert(ChestLid);
    c.entity(chest)
        .insert(Chest { open: false })
        .add_child(lid)
        .observe(
            |click: On<bevy::picking::events::PointerClick>,
             mut chests: Query<&mut Chest>,
             mut quest: ResMut<Quest>| {
                if let Ok(mut chest) = chests.get_mut(click.entity)
                    && !chest.open
                {
                    chest.open = true;
                    quest.gold += 50;
                    info!("opened the chest: +50 gold");
                }
            },
        );

    // Light: a low evening sun, sky ambient, and the camera with distance fog.
    c.spawn((
        DirectionalLight {
            color: Color::srgb(1.0, 0.86, 0.68),
            illuminance: 9000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(-12.0, 9.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    c.insert_resource(GlobalAmbientLight {
        color: Color::srgb(0.6, 0.7, 1.0),
        brightness: 350.0,
        ..default()
    });
    c.spawn((
        Name::new("camera"),
        FollowCamera,
        Camera3d::default(),
        DistanceFog {
            color: Color::srgb(0.42, 0.52, 0.68),
            falloff: FogFalloff::Linear {
                start: 22.0,
                end: 60.0,
            },
            ..default()
        },
        Transform::from_translation(HERO_START + CAMERA_OFFSET)
            .looking_at(HERO_START + CAMERA_LOOK, Vec3::Y),
    ));
}

fn spawn_actors(
    mut commands: Commands,
    meshes: ResMut<Assets<Mesh>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut quest: ResMut<Quest>,
    mut chests: Query<&mut Chest>,
) {
    *quest = Quest::default();
    for mut chest in &mut chests {
        chest.open = false;
    }
    let mut paint = Paint { meshes, materials };
    let p = &mut paint;
    let c = &mut commands;
    let scoped = DespawnOnExit(Phase::Playing);

    // The hero: tunic, head, sword. `hero` is the body; the parts are its children.
    let hero = p.spawn(
        c,
        Some("hero"),
        Capsule3d::new(0.34, 0.8),
        matte(Color::srgb(0.16, 0.36, 0.85)),
        Transform::from_translation(HERO_START + Vec3::Y * 0.75),
    );
    let head = p.spawn(
        c,
        None,
        Sphere::new(0.27),
        matte(Color::srgb(0.95, 0.78, 0.62)),
        Transform::from_xyz(0.0, 0.82, 0.0),
    );
    let steel = StandardMaterial {
        base_color: Color::srgb(0.85, 0.87, 0.9),
        metallic: 1.0,
        perceptual_roughness: 0.25,
        ..default()
    };
    let sword = p.spawn(
        c,
        None,
        Cuboid::new(0.08, 1.0, 0.04),
        steel,
        Transform::from_xyz(0.45, 0.1, -0.1).with_rotation(Quat::from_rotation_x(-0.5)),
    );
    c.entity(hero)
        .insert((Hero { shield: 0.0 }, scoped.clone()))
        .add_children(&[head, sword]);

    // Goblins on their patrols.
    for (i, (from, to, speed)) in [
        (Vec2::new(-5.0, -1.0), Vec2::new(-1.5, -4.5), 1.6),
        (Vec2::new(3.0, 0.5), Vec2::new(5.5, -5.0), 1.4),
        (Vec2::new(-14.0, 7.0), Vec2::new(-8.5, 10.0), 1.2),
    ]
    .into_iter()
    .enumerate()
    {
        let goblin = p.spawn(
            c,
            Some(&format!("goblin_{i}")),
            Capsule3d::new(0.3, 0.5),
            matte(Color::srgb(0.33, 0.55, 0.2)),
            Transform::from_xyz(from.x, 0.55, from.y),
        );
        let head = p.spawn(
            c,
            None,
            Sphere::new(0.25),
            matte(Color::srgb(0.42, 0.64, 0.26)),
            Transform::from_xyz(0.0, 0.6, 0.0),
        );
        let ear = |side: f32| {
            Transform::from_xyz(side * 0.26, 0.68, 0.0)
                .with_rotation(Quat::from_rotation_z(-side * 1.1))
        };
        let left = p.spawn(
            c,
            None,
            Cone {
                radius: 0.07,
                height: 0.3,
            },
            matte(Color::srgb(0.42, 0.64, 0.26)),
            ear(-1.0),
        );
        let right = p.spawn(
            c,
            None,
            Cone {
                radius: 0.07,
                height: 0.3,
            },
            matte(Color::srgb(0.42, 0.64, 0.26)),
            ear(1.0),
        );
        c.entity(goblin)
            .insert((
                Goblin {
                    from,
                    to,
                    speed,
                    chasing: false,
                },
                scoped.clone(),
            ))
            .add_children(&[head, left, right]);
    }

    // The Ring of Opening.
    let gold = StandardMaterial {
        base_color: Color::srgb(1.0, 0.8, 0.25),
        metallic: 1.0,
        perceptual_roughness: 0.2,
        emissive: LinearRgba::rgb(0.6, 0.4, 0.05),
        ..default()
    };
    let ring = p.spawn(
        c,
        Some("ring_of_opening"),
        Torus::new(0.12, 0.3),
        gold,
        Transform::from_xyz(5.2, 0.7, -1.4),
    );
    c.entity(ring).insert((RingOfOpening, scoped));
}

fn setup_hud(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(16),
                top: px(16),
                padding: UiRect::axes(px(14), px(10)),
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.06, 0.1, 0.72)),
        ))
        .with_children(|panel| {
            panel.spawn((
                Hud,
                Text::new(""),
                TextFont {
                    font_size: FontSize::Px(22.0),
                    ..default()
                },
            ));
            panel.spawn((
                Text::new(
                    "Find the Ring of Opening, open the castle gate  |  WASD: move  |  click: open chests",
                ),
                TextFont {
                    font_size: FontSize::Px(16.0),
                    ..default()
                },
                TextColor(Color::srgb(0.75, 0.8, 0.9)),
            ));
        });
}

fn move_hero(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut hero: Single<&mut Transform, With<Hero>>,
    quest: Res<Quest>,
) {
    let mut direction = Vec3::ZERO;
    for (key, alt, delta) in [
        (KeyCode::KeyW, KeyCode::ArrowUp, Vec3::NEG_Z),
        (KeyCode::KeyS, KeyCode::ArrowDown, Vec3::Z),
        (KeyCode::KeyA, KeyCode::ArrowLeft, Vec3::NEG_X),
        (KeyCode::KeyD, KeyCode::ArrowRight, Vec3::X),
    ] {
        if keys.pressed(key) || keys.pressed(alt) {
            direction += delta;
        }
    }
    let direction = direction.normalize_or_zero();
    if direction == Vec3::ZERO {
        return;
    }
    let mut next = hero.translation + direction * 4.0 * time.delta_secs();
    // The wall stops the hero, except through an open gate.
    let through_gate = quest.gate_open && next.x.abs() < 1.6;
    if next.z < GATE_Z + 1.0 && hero.translation.z >= GATE_Z + 1.0 && !through_gate {
        next.z = GATE_Z + 1.0;
    }
    next.x = next.x.clamp(-25.0, 25.0);
    hero.translation = next;
    hero.rotation = Quat::from_rotation_y(f32::atan2(-direction.x, -direction.z));
}

fn move_goblins(
    time: Res<Time>,
    hero: Single<&Transform, (With<Hero>, Without<Goblin>)>,
    mut goblins: Query<(&mut Goblin, &mut Transform)>,
) {
    let target = hero.translation.xz();
    for (mut goblin, mut transform) in &mut goblins {
        let at = transform.translation.xz();
        goblin.chasing = at.distance(target) < 5.0;
        let goal = if goblin.chasing {
            target
        } else {
            // Ping-pong along the patrol line.
            let length = goblin.from.distance(goblin.to).max(0.01);
            let phase = (time.elapsed_secs() * goblin.speed / length) % 2.0;
            goblin
                .from
                .lerp(goblin.to, if phase < 1.0 { phase } else { 2.0 - phase })
        };
        let speed = if goblin.chasing {
            2.6
        } else {
            goblin.speed * 2.0
        };
        let step = (goal - at).clamp_length_max(speed * time.delta_secs());
        transform.translation += Vec3::new(step.x, 0.0, step.y);
        if step.length_squared() > 1e-6 {
            transform.rotation = Quat::from_rotation_y(f32::atan2(-step.x, -step.y));
        }
    }
}

fn take_hits(
    time: Res<Time>,
    mut hero: Single<(&mut Hero, &mut Transform)>,
    goblins: Query<(&Name, &Transform), GoblinsNotHero>,
    mut quest: ResMut<Quest>,
    mut next: ResMut<NextState<Phase>>,
) {
    let (hero, transform) = &mut *hero;
    hero.shield = (hero.shield - time.delta_secs()).max(0.0);
    if hero.shield > 0.0 {
        return;
    }
    let at = transform.translation.xz();
    let Some((name, goblin)) = goblins
        .iter()
        .find(|(_, goblin)| goblin.translation.xz().distance(at) < 0.8)
    else {
        return;
    };
    quest.hearts = quest.hearts.saturating_sub(1);
    hero.shield = 1.5;
    let away = (at - goblin.translation.xz()).normalize_or(Vec2::Y) * 1.5;
    transform.translation += Vec3::new(away.x, 0.0, away.y);
    warn!("hero hit by {name}: {} hearts left", quest.hearts);
    if quest.hearts == 0 {
        warn!("game over: the goblins got the hero");
        next.set(Phase::GameOver);
    }
}

fn pick_up_ring(
    mut commands: Commands,
    hero: Single<&Transform, With<Hero>>,
    ring: Query<(Entity, &Transform), With<RingOfOpening>>,
    mut quest: ResMut<Quest>,
) {
    for (entity, transform) in &ring {
        if transform.translation.xz().distance(hero.translation.xz()) < 1.2 {
            commands.entity(entity).despawn();
            quest.has_ring = true;
            info!("picked up the Ring of Opening");
        }
    }
}

fn open_gate(hero: Single<&Transform, With<Hero>>, mut quest: ResMut<Quest>) {
    if quest.has_ring
        && !quest.gate_open
        && hero.translation.z < GATE_Z + 3.0
        && hero.translation.x.abs() < 2.5
    {
        quest.gate_open = true;
        info!("the gate opens");
    }
}

fn enter_castle(hero: Single<&Transform, With<Hero>>, mut next: ResMut<NextState<Phase>>) {
    if hero.translation.z < GATE_Z - 1.5 {
        info!("the hero entered the castle");
        next.set(Phase::Won);
    }
}

fn spin_ring(time: Res<Time>, mut ring: Query<&mut Transform, With<RingOfOpening>>) {
    for mut transform in &mut ring {
        transform.rotation =
            Quat::from_rotation_y(time.elapsed_secs() * 1.5) * Quat::from_rotation_x(1.2);
        transform.translation.y = 0.7 + (time.elapsed_secs() * 2.0).sin() * 0.08;
    }
}

fn animate_gate(time: Res<Time>, quest: Res<Quest>, mut gate: Single<&mut Transform, With<Gate>>) {
    let target = if quest.gate_open { 6.8 } else { 2.4 };
    gate.translation.y +=
        (target - gate.translation.y).clamp(-3.0 * time.delta_secs(), 3.0 * time.delta_secs());
}

fn animate_chest(
    chests: Query<(&Chest, &Children)>,
    mut lids: Query<&mut Transform, With<ChestLid>>,
) {
    for (chest, children) in &chests {
        for child in children {
            if let Ok(mut lid) = lids.get_mut(*child) {
                lid.rotation = if chest.open {
                    Quat::from_rotation_x(-1.1)
                } else {
                    Quat::IDENTITY
                };
                lid.translation = if chest.open {
                    Vec3::new(0.0, 0.55, -0.3)
                } else {
                    Vec3::new(0.0, 0.41, 0.0)
                };
            }
        }
    }
}

fn follow_camera(
    hero: Option<Single<&Transform, HeroNotCamera>>,
    mut camera: Single<&mut Transform, With<FollowCamera>>,
) {
    if let Some(hero) = hero {
        let focus = Vec3::new(hero.translation.x, 0.0, hero.translation.z);
        **camera = Transform::from_translation(focus + CAMERA_OFFSET)
            .looking_at(focus + CAMERA_LOOK, Vec3::Y);
    }
}

fn hud(quest: Res<Quest>, phase: Res<State<Phase>>, mut text: Single<&mut Text, With<Hud>>) {
    let hearts = format!(
        "{}{}",
        "(+)".repeat(quest.hearts as usize),
        "( )".repeat(3 - quest.hearts.min(3) as usize)
    );
    let status = match phase.get() {
        Phase::Playing => "",
        Phase::Won => "   YOU WIN - press R",
        Phase::GameOver => "   GAME OVER - press R",
    };
    text.0 = format!(
        "Hearts {hearts}   Gold {}   Ring of Opening {}{status}",
        quest.gold,
        if quest.has_ring { "yes" } else { "no" }
    );
}

fn restart(keys: Res<ButtonInput<KeyCode>>, mut next: ResMut<NextState<Phase>>) {
    if keys.just_pressed(KeyCode::KeyR) {
        next.set(Phase::Playing);
    }
}
