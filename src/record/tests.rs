//! Record a session in a render-less app driven through the harness's own methods, then
//! replay it in a fresh app: the same digests, frame for frame — and a changed game diverges
//! at the first digest that differs.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde_json::json;

use super::replay::ReplayEnded;
use super::{RecordAppExt, RecordMode};
use crate::dispatch::run;

/// The game: walks right while D is held, at `speed` units a second of game time.
#[derive(Resource, Default, Clone, Copy, PartialEq, Debug)]
struct Walker {
    x: f32,
    speed: f32,
}

fn walk(keys: Res<ButtonInput<KeyCode>>, time: Res<Time>, mut walker: ResMut<Walker>) {
    if keys.pressed(KeyCode::KeyD) {
        walker.x += walker.speed * time.delta_secs();
    }
}

fn game(mode: RecordMode, speed: f32) -> App {
    let mut app = crate::brp::tests::no_render_app_with(|config| config.record = mode);
    app.insert_resource(Walker { x: 0.0, speed })
        .add_systems(Update, walk)
        .record_digest(|world| json!({"x": world.resource::<Walker>().x}));
    app
}

fn call(app: &mut App, method: &str, params: serde_json::Value) {
    run(app.world_mut(), method, Some(params))
        .unwrap_or_else(|err| panic!("{method}: {}", err.message));
}

fn session_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bevy_mcp_harness_session_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Plays 130 frames: D held over frames 10..70, the game paused over 80..90, a note at 50.
/// Returns where the walker ended.
fn record(dir: &Path) -> f32 {
    let mut app = game(
        RecordMode::Record {
            dir: dir.to_path_buf(),
        },
        3.0,
    );
    for frame in 0..130 {
        match frame {
            10 => call(
                &mut app,
                "game/keyboard",
                json!({"key": "KeyD", "pressed": true}),
            ),
            70 => call(
                &mut app,
                "game/keyboard",
                json!({"key": "KeyD", "pressed": false}),
            ),
            80 => call(&mut app, "game/time", json!({"action": "pause"})),
            90 => call(&mut app, "game/time", json!({"action": "resume"})),
            50 => call(
                &mut app,
                "game/note",
                json!({"text": "walking", "client": "human"}),
            ),
            _ => {}
        }
        app.update();
        // Real frame times, so the replay has something to reproduce.
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let x = app.world().resource::<Walker>().x;
    // Dropping the app joins the writer thread: every line is on disk.
    drop(app);
    x
}

fn replay(dir: &Path, speed: f32) -> (ReplayEnded, f32) {
    let mut app = game(
        RecordMode::Replay {
            dir: dir.to_path_buf(),
        },
        speed,
    );
    for _ in 0..400 {
        app.update();
        if let Some(ended) = app.world().get_resource::<ReplayEnded>() {
            return (*ended, app.world().resource::<Walker>().x);
        }
    }
    panic!("the replay never ended");
}

#[test]
fn a_recorded_session_replays_to_the_same_state() {
    let dir = session_dir("same");
    let recorded = record(&dir);
    assert!(recorded > 0.0, "the walker walked: {recorded}");
    let lines = std::fs::read_to_string(dir.join("frames.jsonl")).unwrap();
    assert_eq!(lines.lines().count(), 130, "a line per frame");
    assert!(
        lines.contains(r#""text":"walking""#),
        "the note is in the session"
    );
    assert!(
        lines.contains(r#""method":"game/keyboard""#),
        "tool calls are in the session"
    );
    assert!(
        lines.contains(r#""paused":true"#),
        "the pause is in the session"
    );

    let (ended, x) = replay(&dir, 3.0);
    assert!(!ended.diverged, "{ended:?}");
    assert_eq!(ended.frame, 130, "{ended:?}");
    assert_eq!(ended.digests_matched, 3, "frames 0, 60, 120: {ended:?}");
    assert_eq!(x, recorded, "the replay ends where the recording did");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_changed_game_diverges_at_the_first_differing_digest() {
    let dir = session_dir("changed");
    record(&dir);
    let (ended, _) = replay(&dir, 4.0);
    assert!(ended.diverged, "{ended:?}");
    assert_eq!(ended.frame, 60, "{ended:?}");
    assert_eq!(ended.digests_matched, 1, "{ended:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
