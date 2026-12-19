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

/// A game killed while writing a line leaves it cut: the frames before it read, whole and in
/// order.
#[test]
fn a_cut_recording_reads_to_its_last_whole_line() {
    let dir = session_dir("cut");
    record(&dir);
    let path = dir.join("frames.jsonl");
    let whole = std::fs::read(&path).unwrap();
    let cut = whole.len() * 9 / 10;
    assert_ne!(whole[cut - 1], b'\n', "the cut is inside a line");
    std::fs::write(&path, &whole[..cut]).unwrap();
    let (_, frames) = super::format::read_session(&dir).unwrap();
    let whole_lines = whole[..cut].iter().filter(|&&b| b == b'\n').count();
    assert_eq!(
        frames.len(),
        whole_lines,
        "every whole line, not the cut one"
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

/// A run folder beside the test app's, with a finished `run.json` and one capture whose
/// sidecar has a 3D entity and a UI node.
fn past_run(runs: &Path, name: &str) -> PathBuf {
    let dir = runs.join(name);
    std::fs::create_dir_all(dir.join("captures")).unwrap();
    std::fs::write(
        dir.join("run.json"),
        json!({"started_unix_ms": 1, "ended_unix_ms": 2, "exit": "success"}).to_string(),
    )
    .unwrap();
    std::fs::write(dir.join("captures/1500-human-plain.png"), b"png").unwrap();
    std::fs::write(
        dir.join("captures/1500-human-plain.json"),
        json!({
            "frame": 77,
            "entities": [{"entity": 42, "name": "barrel", "bounding_box": [10, 20, 30, 40],
                          "depth": 5.0}],
            "ui": [{"entity": 7, "rect": [0, 0, 100, 20], "text": "Gold 3"}],
        })
        .to_string(),
    )
    .unwrap();
    dir
}

fn read_lines(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Every note is attached to a run, a capture or entities in a capture: the default is this
/// run; a capture in another run folder sends the note to that run's file, with the picked
/// entities' sidecar rows; mistakes are refused by name.
#[test]
fn notes_are_attached_to_a_run_a_capture_or_its_entities() {
    let base = crate::brp::tests::test_run_dir();
    let runs = base.join("runs");
    let this = runs.join("9999-1");
    let past = past_run(&runs, "1000-15710");
    let mut app =
        crate::brp::tests::no_render_app_with(|config| config.run_dir = Some(this.clone()));
    app.update();
    let world = app.world_mut();

    // This run.
    run(world, "game/note", Some(json!({"text": "slow start"}))).unwrap();
    // Another run: the whole run, then a capture of it, then two entities picked in it.
    run(
        world,
        "game/note",
        Some(json!({"text": "the good one", "run": "1000-15710"})),
    )
    .unwrap();
    let capture = past.join("captures/1500-human-plain.png");
    let capture = capture.display().to_string();
    run(
        world,
        "game/note",
        Some(json!({"text": "too dark", "capture": capture})),
    )
    .unwrap();
    let answer = run(
        world,
        "game/note",
        Some(json!({"text": "floats", "capture": capture, "picked": [42, 7], "at": [25.0, 30.0]})),
    )
    .unwrap();
    assert_eq!(
        answer["file"],
        json!(past.join("notes.jsonl").display().to_string())
    );

    let mine = read_lines(&this.join("notes.jsonl"));
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0]["about"], json!({"run": "9999-1"}));
    let theirs = read_lines(&past.join("notes.jsonl"));
    assert_eq!(theirs.len(), 3, "{theirs:?}");
    assert_eq!(theirs[0]["about"], json!({"run": "1000-15710"}));
    assert_eq!(
        theirs[1]["about"],
        json!({"run": "1000-15710", "capture": "1500-human-plain.png", "frame": 77})
    );
    assert_eq!(theirs[1]["from_run"], json!("9999-1"));
    let about = &theirs[2]["about"];
    assert_eq!(about["at"], json!([25.0, 30.0]));
    assert_eq!(about["entities"][0]["name"], json!("barrel"));
    assert_eq!(about["entities"][0]["table"], json!("entities"));
    assert_eq!(about["entities"][1]["text"], json!("Gold 3"));
    assert_eq!(about["entities"][1]["table"], json!("ui"));
    // The agent reads them all, each with what it is about.
    let read = run(world, "game/notes", Some(json!({"from": "agent"}))).unwrap();
    assert_eq!(read["notes"].as_array().unwrap().len(), 4, "{read}");
    assert_eq!(
        read["notes"][3]["about"]["entities"][0]["entity"],
        json!(42)
    );

    for (params, needle) in [
        (json!({"text": "x", "run": "../9999-1"}), "run:"),
        (json!({"text": "x", "run": "nope"}), "run:"),
        (json!({"text": "x", "picked": [42]}), "capture"),
        (json!({"text": "x", "at": [1.0, 2.0]}), "capture"),
        (
            json!({"text": "x", "capture": capture, "picked": [99]}),
            "isn't in the capture's sidecar",
        ),
        (
            json!({"text": "x", "capture": capture, "run": "9999-1"}),
            "the capture is 1000-15710's",
        ),
        (
            json!({"text": "x", "capture": capture, "at": [f64::MAX, 0.0]}),
            "at:",
        ),
        (
            json!({"text": "x", "capture": "/etc/passwd", "picked": [1]}),
            "no sidecar",
        ),
    ] {
        let error = run(world, "game/note", Some(params.clone())).unwrap_err();
        assert_eq!(error.code, crate::dispatch::MethodError::INVALID_PARAMS);
        assert!(
            error.message.contains(needle),
            "{params}: {}",
            error.message
        );
    }
    // Live entities are this run's: not for another run's capture.
    let live = world.spawn(Name::new("crate")).id().to_bits();
    let error = run(
        world,
        "game/note",
        Some(json!({"text": "x", "capture": capture, "entities": [live]})),
    )
    .unwrap_err();
    assert!(error.message.contains("live entities"), "{}", error.message);
    assert_eq!(
        read_lines(&past.join("notes.jsonl")).len(),
        3,
        "nothing refused was written"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(base);
}

/// A person names runs: this one (kept in its final `run.json`) and one beside it; an empty
/// name removes it; a name too long, on two lines or for a folder outside the runs is refused.
#[test]
fn runs_get_names_that_last() {
    let base = crate::brp::tests::test_run_dir();
    let runs = base.join("runs");
    let this = runs.join("9999-1");
    let past = past_run(&runs, "1000-15710");
    let mut app =
        crate::brp::tests::no_render_app_with(|config| config.run_dir = Some(this.clone()));
    app.update();
    let world = app.world_mut();
    let named = run(
        world,
        "game/run_name",
        Some(json!({"name": "  boss fight  "})),
    )
    .unwrap();
    assert_eq!(named, json!({"run": "9999-1", "name": "boss fight"}));
    run(
        world,
        "game/run_name",
        Some(json!({"run": "1000-15710", "name": "gate bug, report this"})),
    )
    .unwrap();
    let record = |dir: &Path| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.join("run.json")).unwrap()).unwrap()
    };
    assert_eq!(record(&this)["name"], json!("boss fight"));
    assert_eq!(record(&past)["name"], json!("gate bug, report this"));
    assert_eq!(record(&past)["exit"], json!("success"), "the rest is kept");
    for params in [
        json!({"name": "x".repeat(81)}),
        json!({"name": "two\nlines"}),
        json!({"run": "..", "name": "x"}),
        json!({"run": "../../etc", "name": "x"}),
    ] {
        let error = run(world, "game/run_name", Some(params.clone())).unwrap_err();
        assert_eq!(
            error.code,
            crate::dispatch::MethodError::INVALID_PARAMS,
            "{params}"
        );
    }
    run(
        world,
        "game/run_name",
        Some(json!({"run": "1000-15710", "name": ""})),
    )
    .unwrap();
    assert_eq!(record(&past)["name"], json!(null));
    world.write_message(AppExit::Success);
    app.update();
    drop(app);
    assert_eq!(
        record(&this)["name"],
        json!("boss fight"),
        "the final run.json keeps it"
    );
    assert_eq!(record(&this)["exit"], json!("success"));
    let _ = std::fs::remove_dir_all(base);
}

/// Entity links in a note's text (`[label](entity:<id>)`) are resolved like `picked`: in a
/// capture, to its sidecar rows; in this run with no capture, to live entities. A link that
/// resolves to nothing is refused; a link in a code span is text. Every note has its time.
#[test]
fn entity_links_in_notes_resolve_to_what_they_name() {
    let base = crate::brp::tests::test_run_dir();
    let runs = base.join("runs");
    let this = runs.join("9999-1");
    let past = past_run(&runs, "1000-15710");
    let mut app =
        crate::brp::tests::no_render_app_with(|config| config.run_dir = Some(this.clone()));
    app.update();
    let world = app.world_mut();
    let capture = past
        .join("captures/1500-human-plain.png")
        .display()
        .to_string();
    run(
        world,
        "game/note",
        Some(
            json!({"text": "[the barrel](entity:42) under [gold](entity:7), not `[x](entity:1)`",
                    "capture": capture}),
        ),
    )
    .unwrap();
    let notes = read_lines(&past.join("notes.jsonl"));
    let links = notes[0]["links"].as_array().unwrap();
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(links[0]["label"], json!("the barrel"));
    assert_eq!(links[0]["name"], json!("barrel"));
    assert_eq!(links[0]["table"], json!("entities"));
    assert_eq!(links[1]["text"], json!("Gold 3"));
    assert!(notes[0]["utc_ms"].as_u64().unwrap() > 1_700_000_000_000);

    let live = world.spawn(Name::new("crate")).id().to_bits();
    run(
        world,
        "game/note",
        Some(json!({"text": format!("look at [it](entity:{live})")})),
    )
    .unwrap();
    let mine = read_lines(&this.join("notes.jsonl"));
    assert_eq!(
        mine[0]["links"],
        json!([{"entity": live, "name": "crate", "label": "it"}])
    );
    // Without links, no `links` key.
    run(world, "game/note", Some(json!({"text": "plain"}))).unwrap();
    assert!(
        read_lines(&this.join("notes.jsonl"))[1]
            .get("links")
            .is_none()
    );

    let gone = world.spawn_empty().id();
    world.despawn(gone);
    let gone = gone.to_bits();
    for (params, needle) in [
        (
            json!({"text": "[x](entity:99)", "capture": capture}),
            "entity:99".to_owned(),
        ),
        (
            json!({"text": format!("[x](entity:{gone})")}),
            format!("entity:{gone}"),
        ),
        (
            json!({"text": "[x](entity:1)", "run": "1000-15710"}),
            "entity:1".to_owned(),
        ),
    ] {
        let error = run(world, "game/note", Some(params.clone())).unwrap_err();
        assert_eq!(error.code, crate::dispatch::MethodError::INVALID_PARAMS);
        assert!(
            error.message.contains(&needle),
            "{params}: {}",
            error.message
        );
    }
    drop(app);
    let _ = std::fs::remove_dir_all(base);
}

/// A person names a capture: the name goes into its sidecar (the rest kept) and an empty
/// name removes it; a capture with no sidecar, or outside the runs, is refused.
#[test]
fn captures_get_names_in_their_sidecars() {
    let base = crate::brp::tests::test_run_dir();
    let runs = base.join("runs");
    let this = runs.join("9999-1");
    let past = past_run(&runs, "1000-15710");
    let mut app =
        crate::brp::tests::no_render_app_with(|config| config.run_dir = Some(this.clone()));
    app.update();
    let world = app.world_mut();
    let capture = past.join("captures/1500-human-plain.png");
    let answer = run(
        world,
        "game/capture_name",
        Some(json!({"capture": capture.display().to_string(), "name": " the dark gate "})),
    )
    .unwrap();
    assert_eq!(answer["name"], json!("the dark gate"));
    assert_eq!(answer["run"], json!("1000-15710"));
    let sidecar = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(past.join("captures/1500-human-plain.json")).unwrap())
            .unwrap()
    };
    assert_eq!(sidecar()["name"], json!("the dark gate"));
    assert_eq!(sidecar()["frame"], json!(77), "the rest is kept");
    run(
        world,
        "game/capture_name",
        Some(json!({"capture": capture.display().to_string(), "name": ""})),
    )
    .unwrap();
    assert!(sidecar().get("name").is_none());
    std::fs::write(past.join("captures/2-bare.png"), b"png").unwrap();
    for params in [
        json!({"capture": past.join("captures/2-bare.png").display().to_string(), "name": "x"}),
        json!({"capture": "/etc/passwd", "name": "x"}),
        json!({"capture": capture.display().to_string(), "name": "two\nlines"}),
    ] {
        let error = run(world, "game/capture_name", Some(params.clone())).unwrap_err();
        assert_eq!(
            error.code,
            crate::dispatch::MethodError::INVALID_PARAMS,
            "{params}"
        );
    }
    drop(app);
    let _ = std::fs::remove_dir_all(base);
}
