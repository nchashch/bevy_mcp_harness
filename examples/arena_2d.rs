//! Demo game: a 2D top-down arena, for real-time play — pausing, frame stepping, and reading
//! the world without any help from the game.
//!
//! WASD/arrows move the player (blue square, 220 px/s); collect the five coins (yellow) and
//! avoid the two patrolling enemies (red). Touching an enemy is Game Over (R restarts). The
//! game registers **no** `game/state` snapshot: it only derives `Reflect` on its types, and
//! that is enough for an agent to read the score and every entity.
//!
//! ```sh
//! cargo run --example arena_2d                  # a window: play it yourself, or let an agent
//! cargo run --example arena_2d -- --offscreen    # no window; --no-render: no GPU either
//! ```
//!
//! What an agent does with it (MCP tools; `enable_tools {"groups":["world","time","scene"]}`
//! lists the ones beyond the core set):
//! - `game_state` — no hook registered, so the harness's default snapshot: the `Phase` state
//!   and the `Score` resource.
//! - `time_control {"action":"pause"}` — the enemies freeze; UI and rendering go on.
//! - `find_entities {"name_contains":"enemy"}`, then `inspect {"entity":<id>}` — `Enemy`'s
//!   patrol parameters and `Transform`; `inspect {"resource":"Score"}` — the score.
//! - `step_frames {"frames":30,"hold_keys":["KeyD"],"screenshot":true}` — exactly half a
//!   second of game time holding D (30 × 1/60 s), then paused again, with the frame to look
//!   at. Step by step, an agent can thread the player between the enemies like a TAS run.
//! - `step_frames {"frames":20,"inputs":[{"frame":0,"keyboard":{"key":"KeyD"}},{"frame":10,
//!   "keyboard":{"key":"KeyD","pressed":false}}],"record":[{"entity":<player>,"component":
//!   "Transform","path":".translation.x"}]}` — a frame-indexed input script; the recorded x
//!   climbs 220/60 px a frame for ten frames, then holds.
//! - `wait_until {"source":"world","entity":<player>,"component":"Transform","path":
//!   ".translation.x","op":"gt","equals":100,"max_frames":120}` with D held — the exact frame
//!   the player passes x = 100.
//! - `logs` — after walking into an enemy: the game's own `game over: the player was hit by
//!   enemy_0 …` warning.
//! - `entities_on_screen` — every sprite's screen box, front-most (highest z) first.
//! - `teleport {"to":"coin_4"}` — this game's own cheat (a method it registers, and the tool
//!   that calls it): the player onto a named thing, to set up a test situation directly. The
//!   harness has no tool that writes the world; a game offers the shortcuts it wants tested
//!   with, and a replay runs them again.
#[path = "shared/host.rs"]
mod host;

use bevy::prelude::*;

/// `Reflect` + `register_type_state` put it in the default `game_state` snapshot.
#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Reflect)]
enum Phase {
    #[default]
    Playing,
    GameOver,
}

#[derive(Component)]
struct Player;
#[derive(Component)]
struct Coin;
#[derive(Component, Reflect)]
#[reflect(Component)]
struct Enemy {
    origin: Vec2,
    axis: Vec2,
    range: f32,
    speed: f32,
}
#[derive(Component)]
struct ScoreText;
/// `Reflect` + `#[reflect(Resource)]` (and the `register_type` below) is all it takes for
/// `inspect {"resource":"Score"}` to reach it.
#[derive(Resource, Default, Reflect)]
#[reflect(Resource)]
struct Score(u32);

const TITLE: &str = "arena_2d — bevy_mcp_harness demo";

#[cfg_attr(feature = "hotpath", hotpath::main)]
/// Returns the app's exit: `exit_game {"code": n}` and a playtest's verdict (ADR 0025)
/// become the process's exit code.
fn main() -> AppExit {
    let mut app = host::host_app(TITLE, |config| config.extra_tools.push(teleport_tool()));
    bevy_mcp_harness::register_game_method(&mut app, "game/teleport", teleport);
    if host::mode() == host::Mode::NoRender {
        // A render-less host has no SpritePlugin: sprites get no `Aabb`.
        app.add_plugins(bevy::sprite::SpritePlugin);
    }
    app.insert_resource(ClearColor(Color::srgb(0.07, 0.07, 0.09)))
        .register_type::<Score>()
        .register_type::<Enemy>()
        .init_state::<Phase>()
        .register_type_state::<Phase>()
        .init_resource::<Score>()
        .add_systems(Startup, setup)
        .add_systems(OnEnter(Phase::Playing), spawn_level)
        .add_systems(OnEnter(Phase::GameOver), game_over_banner)
        .add_systems(
            Update,
            (move_player, move_enemies, collect, hit)
                .chain()
                .run_if(in_state(Phase::Playing)),
        )
        .add_systems(Update, (hud, restart.run_if(in_state(Phase::GameOver))))
        .run()
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct TeleportArgs {
    /// The name of the coin or enemy to put the player on (`coin_4`, `enemy_0`).
    to: String,
}

/// The cheat's tool: typed arguments, calling the game's method.
fn teleport_tool() -> bevy_mcp_harness::HarnessTool {
    bevy_mcp_harness::HarnessTool::new(
        "teleport",
        "Cheat (arena_2d's own): puts the player on the named coin or enemy; the next frame \
         collects the coin or ends the game. Returns where the player is.",
        |client: bevy_mcp_harness::HarnessClient, args: TeleportArgs| async move {
            client
                .call("game/teleport", serde_json::json!({"to": args.to}))
                .await
        },
    )
}

/// `game/teleport {"to": name}` — the player onto a named thing.
fn teleport(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> bevy_mcp_harness::MethodResult {
    let to = params
        .0
        .as_ref()
        .and_then(|params| params["to"].as_str())
        .ok_or_else(|| bevy_mcp_harness::MethodError::invalid_params("missing `to`"))?
        .to_owned();
    let target = world
        .query::<(&Name, &Transform)>()
        .iter(world)
        .find(|(name, _)| name.as_str() == to)
        .map(|(_, transform)| transform.translation)
        .ok_or_else(|| {
            bevy_mcp_harness::MethodError::invalid_params(format!("nothing named {to}"))
        })?;
    let mut player = world.query_filtered::<&mut Transform, With<Player>>();
    let mut player = player
        .single_mut(world)
        .map_err(|_| bevy_mcp_harness::MethodError::internal("no player (game over?)"))?;
    player.translation.x = target.x;
    player.translation.y = target.y;
    Ok(serde_json::json!({"x": target.x, "y": target.y}))
}

fn setup(mut commands: Commands) {
    // The whole 1280 × 800 arena stays in view in a window of any shape (1 unit = 1 px at
    // 1280 × 800, the offscreen size).
    commands.spawn((
        Camera2d,
        Name::new("camera"),
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: bevy::camera::ScalingMode::AutoMin {
                min_width: 1280.0,
                min_height: 800.0,
            },
            ..OrthographicProjection::default_2d()
        }),
    ));
    // The arena floor: the player's reach (±620 × ±380, plus its half-size) made visible.
    commands.spawn((
        Name::new("arena_floor"),
        Sprite::from_color(Color::srgb(0.2, 0.21, 0.25), Vec2::new(1280.0, 800.0)),
        Transform::from_xyz(0.0, 0.0, -1.0),
    ));
    commands.spawn((
        ScoreText,
        Text::new(""),
        Node {
            position_type: PositionType::Absolute,
            left: px(10),
            top: px(10),
            ..default()
        },
    ));
}

fn spawn_level(mut commands: Commands, mut score: ResMut<Score>) {
    score.0 = 0;
    let scoped = DespawnOnExit(Phase::Playing);
    commands.spawn((
        scoped.clone(),
        Name::new("player"),
        Player,
        Sprite::from_color(Color::srgb(0.2, 0.4, 1.0), Vec2::splat(40.0)),
        Transform::from_xyz(0.0, 0.0, 1.0),
    ));
    for (i, position) in [
        (-400.0, 250.0),
        (380.0, 260.0),
        (-350.0, -250.0),
        (420.0, -220.0),
        (0.0, 300.0),
    ]
    .into_iter()
    .enumerate()
    {
        commands.spawn((
            scoped.clone(),
            Name::new(format!("coin_{i}")),
            Coin,
            Sprite::from_color(Color::srgb(1.0, 0.85, 0.1), Vec2::splat(24.0)),
            Transform::from_xyz(position.0, position.1, 0.0),
        ));
    }
    for (i, (origin, axis, range, speed)) in [
        (Vec2::new(0.0, 150.0), Vec2::X, 350.0, 160.0),
        (Vec2::new(-200.0, -120.0), Vec2::Y, 200.0, 120.0),
    ]
    .into_iter()
    .enumerate()
    {
        commands.spawn((
            scoped.clone(),
            Name::new(format!("enemy_{i}")),
            Enemy {
                origin,
                axis,
                range,
                speed,
            },
            Sprite::from_color(Color::srgb(0.9, 0.15, 0.15), Vec2::splat(36.0)),
            Transform::from_translation(origin.extend(0.5)),
        ));
    }
}

fn move_player(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut player: Single<&mut Transform, With<Player>>,
) {
    let mut direction = Vec2::ZERO;
    for (key, alt, delta) in [
        (KeyCode::KeyW, KeyCode::ArrowUp, Vec2::Y),
        (KeyCode::KeyS, KeyCode::ArrowDown, -Vec2::Y),
        (KeyCode::KeyA, KeyCode::ArrowLeft, -Vec2::X),
        (KeyCode::KeyD, KeyCode::ArrowRight, Vec2::X),
    ] {
        if keys.pressed(key) || keys.pressed(alt) {
            direction += delta;
        }
    }
    let step = direction.normalize_or_zero() * 220.0 * time.delta_secs();
    player.translation += step.extend(0.0);
    player.translation.x = player.translation.x.clamp(-620.0, 620.0);
    player.translation.y = player.translation.y.clamp(-380.0, 380.0);
}

fn move_enemies(time: Res<Time>, mut enemies: Query<(&Enemy, &mut Transform)>) {
    for (enemy, mut transform) in &mut enemies {
        let phase = (time.elapsed_secs() * enemy.speed / enemy.range).sin();
        let position = enemy.origin + enemy.axis * phase * enemy.range;
        transform.translation = position.extend(0.5);
    }
}

fn collect(
    mut commands: Commands,
    player: Single<&Transform, With<Player>>,
    coins: Query<(Entity, &Transform), With<Coin>>,
    mut score: ResMut<Score>,
) {
    for (coin, transform) in &coins {
        if player
            .translation
            .truncate()
            .distance(transform.translation.truncate())
            < 32.0
        {
            commands.entity(coin).despawn();
            score.0 += 1;
        }
    }
}

fn hit(
    player: Single<&Transform, With<Player>>,
    enemies: Query<(&Name, &Transform), With<Enemy>>,
    mut next: ResMut<NextState<Phase>>,
) {
    let at = player.translation.truncate();
    if let Some((name, _)) = enemies
        .iter()
        .find(|(_, enemy)| at.distance(enemy.translation.truncate()) < 38.0)
    {
        warn!(
            "game over: the player was hit by {name} at ({:.0}, {:.0})",
            at.x, at.y
        );
        next.set(Phase::GameOver);
    }
}

fn hud(
    score: Res<Score>,
    time: Res<Time>,
    phase: Res<State<Phase>>,
    mut text: Single<&mut Text, With<ScoreText>>,
) {
    text.0 = format!(
        "Score: {}/5   Time: {:.1}   {:?}",
        score.0,
        time.elapsed_secs(),
        phase.get()
    );
}

fn game_over_banner(mut commands: Commands) {
    commands
        .spawn((
            DespawnOnExit(Phase::GameOver),
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
        ))
        .with_child((
            Text::new("GAME OVER - press R"),
            TextFont {
                font_size: FontSize::Px(48.0),
                ..default()
            },
            TextColor(Color::srgb(1.0, 0.3, 0.3)),
        ));
}

fn restart(keys: Res<ButtonInput<KeyCode>>, mut next: ResMut<NextState<Phase>>) {
    if keys.just_pressed(KeyCode::KeyR) {
        next.set(Phase::Playing);
    }
}
