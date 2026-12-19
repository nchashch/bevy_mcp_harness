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

/// The session's frames, decompressed.
fn frames_text(dir: &Path) -> String {
    let file = std::fs::File::open(dir.join(super::format::FRAMES_FILE)).unwrap();
    String::from_utf8(zstd::stream::decode_all(file).unwrap()).unwrap()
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
            dir: Some(dir.to_path_buf()),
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
    let lines = frames_text(&dir);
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

/// A game killed outright leaves its frames stream cut short: it reads up to the last flush
/// (once a second), every frame there whole and in order.
#[test]
fn a_cut_recording_reads_to_its_last_flush() {
    let dir = session_dir("cut");
    record(&dir);
    let path = dir.join(super::format::FRAMES_FILE);
    let whole = std::fs::read(&path).unwrap();
    std::fs::write(&path, &whole[..whole.len() * 9 / 10]).unwrap();
    let (_, frames) = super::format::read_session(&dir).unwrap();
    assert!(
        (super::recorder::FLUSH_EVERY as usize..130).contains(&frames.len()),
        "{} frames",
        frames.len()
    );
    assert!(frames.iter().enumerate().all(|(i, f)| f.frame == i as u64));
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

/// Notes outlive the game without a recording: each is a line in the run folder's notes file,
/// and the note methods name the file.
#[test]
fn notes_are_written_to_a_file_without_recording() {
    let dir = session_dir("notes_file");
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(dir.clone());
    });
    let notes = run(app.world_mut(), "game/notes", Some(json!({"from": "all"}))).unwrap();
    assert_eq!(notes["file"], json!(null), "no file before a note");
    let crate_entity = app.world_mut().spawn(Name::new("crate")).id();
    app.update();
    let first = run(
        app.world_mut(),
        "game/note",
        Some(
            json!({"text": "the crate floats", "entities": [crate_entity.to_bits()],
                    "client": "human"}),
        ),
    )
    .unwrap();
    app.update();
    let second = run(
        app.world_mut(),
        "game/note",
        Some(json!({"text": "checked: it rests on the ground"})),
    )
    .unwrap();
    let file = PathBuf::from(first["file"].as_str().expect("a file"));
    assert_eq!(second["file"], first["file"], "one file per run");
    assert_eq!(file, dir.join("notes.jsonl"), "in the run folder");

    let lines: Vec<serde_json::Value> = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["text"], json!("the crate floats"));
    assert_eq!(lines[0]["author"], json!("human"));
    assert_eq!(lines[0]["seq"], json!(1));
    assert_eq!(lines[0]["entities"][0]["name"], json!("crate"));
    assert_eq!(lines[1]["author"], json!("agent"));
    assert_eq!(lines[1]["seq"], json!(2));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A note names every view of its moment, and bad `views` are refused.
#[test]
fn a_note_names_every_view_of_its_capture() {
    let dir = session_dir("note_views");
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(dir.clone());
    });
    app.update();
    let views = json!({"plain": "/c/1-human-plain.png", "depth": "/c/2-human-depth.png"});
    run(
        app.world_mut(),
        "game/note",
        Some(json!({"text": "the gate", "capture": "/c/1-human-plain.png", "views": views})),
    )
    .unwrap();
    let notes = run(app.world_mut(), "game/notes", Some(json!({"from": "all"}))).unwrap();
    assert_eq!(notes["notes"][0]["views"], views, "{notes}");
    let file = std::fs::read_to_string(notes["file"].as_str().unwrap()).unwrap();
    let line: serde_json::Value = serde_json::from_str(file.lines().next().unwrap()).unwrap();
    assert_eq!(line["views"], views);

    for bad in [
        json!({"": "/c/x.png"}),
        json!({"x".repeat(33): "/c/x.png"}),
        json!({"depth": "x".repeat(1025)}),
    ] {
        let refused = run(
            app.world_mut(),
            "game/note",
            Some(json!({"text": "t", "views": bad})),
        )
        .unwrap_err();
        assert_eq!(refused.code, crate::MethodError::INVALID_PARAMS);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
