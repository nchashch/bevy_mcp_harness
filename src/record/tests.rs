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
    // The logs' form, typed by hand, resolves to the same entity.
    let shown = Entity::try_from_bits(live).unwrap().to_string();
    run(
        world,
        "game/note",
        Some(json!({"text": format!("and [again](entity:{shown})")})),
    )
    .unwrap();
    let mine = read_lines(&this.join("notes.jsonl"));
    assert_eq!(
        mine[0]["links"],
        json!([{"entity": live, "name": "crate", "label": "it"}])
    );
    assert_eq!(
        mine[1]["links"],
        json!([{"entity": live, "name": "crate", "label": "again"}])
    );
    // Without links, no `links` key.
    run(world, "game/note", Some(json!({"text": "plain"}))).unwrap();
    assert!(
        read_lines(&this.join("notes.jsonl"))[2]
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
        // A hand-typed `v` form: the error names it as written, too.
        (
            json!({"text": format!("[x](entity:{})", Entity::try_from_bits(gone).unwrap())}),
            format!("entity:{gone} ({})", Entity::try_from_bits(gone).unwrap()),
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

/// What the game made of every kind of input: pads, touches, the cursor, gestures, IME and
/// file drops, as games read them.
#[derive(Resource, Default, Clone, PartialEq, Debug)]
struct Senses {
    stick: f32,
    right_stick: f32,
    south_presses: u32,
    pads: usize,
    touch_starts: u32,
    touch_sum: f32,
    cursor: Option<Vec2>,
    cursor_moves: u32,
    ime: String,
    gestures: Vec2,
    double_taps: u32,
    dropped: Vec<PathBuf>,
}

#[allow(clippy::too_many_arguments)]
fn sense(
    pads: Query<&Gamepad>,
    touches: Res<Touches>,
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut moved: MessageReader<bevy::window::CursorMoved>,
    mut ime: MessageReader<bevy::window::Ime>,
    mut pinch: MessageReader<bevy::input::gestures::PinchGesture>,
    mut pan: MessageReader<bevy::input::gestures::PanGesture>,
    mut taps: MessageReader<bevy::input::gestures::DoubleTapGesture>,
    mut files: MessageReader<bevy::window::FileDragAndDrop>,
    mut senses: ResMut<Senses>,
) {
    senses.pads = pads.iter().count();
    for pad in &pads {
        senses.stick += pad.get(GamepadAxis::LeftStickX).unwrap_or(0.0);
        senses.right_stick += pad.get(GamepadAxis::RightStickY).unwrap_or(0.0);
        senses.south_presses += u32::from(pad.just_pressed(GamepadButton::South));
    }
    senses.touch_starts += touches.iter_just_pressed().count() as u32;
    senses.touch_sum += touches
        .iter()
        .map(|touch| touch.position().x + touch.position().y)
        .sum::<f32>();
    senses.cursor = window.single().ok().and_then(Window::cursor_position);
    senses.cursor_moves += moved.read().count() as u32;
    for event in ime.read() {
        if let bevy::window::Ime::Commit { value, .. } = event {
            senses.ime.push_str(value);
        }
    }
    senses.gestures.x += pinch.read().map(|pinch| pinch.0).sum::<f32>();
    senses.gestures += pan.read().map(|pan| pan.0).sum::<Vec2>();
    senses.double_taps += taps.read().count() as u32;
    for file in files.read() {
        if let bevy::window::FileDragAndDrop::DroppedFile { path_buf, .. } = file {
            senses.dropped.push(path_buf.clone());
        }
    }
}

fn sensing_game(mode: RecordMode) -> App {
    let mut app = crate::brp::tests::no_render_app_with(|config| config.record = mode);
    app.world_mut()
        .spawn((Window::default(), bevy::window::PrimaryWindow));
    app.init_resource::<Senses>()
        .add_systems(Update, sense)
        .record_digest(|world| json!(format!("{:?}", world.resource::<Senses>())));
    app
}

/// Writes what a backend would before frame `frame`: winit's window messages, bevy_gilrs's
/// raw pad events.
fn play_every_input(app: &mut App, frame: u32, pad: &mut Option<Entity>) {
    use bevy::input::gamepad::{
        GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent,
        RawGamepadButtonChangedEvent, RawGamepadEvent,
    };
    use bevy::input::touch::{TouchInput, TouchPhase};
    let world = app.world_mut();
    let window = world
        .query_filtered::<Entity, With<bevy::window::PrimaryWindow>>()
        .single(world)
        .unwrap();
    let touch = |phase, x, y| TouchInput {
        phase,
        position: Vec2::new(x, y),
        window,
        force: None,
        id: 1,
    };
    let button = |pad, value| {
        let event = RawGamepadButtonChangedEvent::new(pad, GamepadButton::South, value);
        (RawGamepadEvent::Button(event), event)
    };
    match frame {
        5 => {
            let entity = world.spawn_empty().id();
            *pad = Some(entity);
            let event = GamepadConnectionEvent::new(
                entity,
                GamepadConnection::Connected {
                    name: "Steam Deck".to_owned(),
                    vendor_id: Some(0x28de),
                    product_id: Some(0x1205),
                },
            );
            world.write_message(RawGamepadEvent::Connection(event.clone()));
            world.write_message(event);
        }
        10 => {
            let (raw, own) = button(pad.unwrap(), 1.0);
            world.write_message(raw);
            world.write_message(own);
            let axis = RawGamepadAxisChangedEvent::new(pad.unwrap(), GamepadAxis::LeftStickX, 0.8);
            world.write_message(RawGamepadEvent::Axis(axis));
            world.write_message(axis);
        }
        20 => {
            let (raw, own) = button(pad.unwrap(), 0.0);
            world.write_message(raw);
            world.write_message(own);
        }
        12 => {
            world.write_message(touch(TouchPhase::Started, 10.0, 20.0));
        }
        14 => {
            world.write_message(touch(TouchPhase::Moved, 30.0, 40.0));
        }
        22 => {
            world.write_message(touch(TouchPhase::Ended, 30.0, 40.0));
        }
        15 => {
            // winit sets the window's cursor, then sends the message.
            let position = Vec2::new(100.0, 50.0);
            world
                .get_mut::<Window>(window)
                .unwrap()
                .set_cursor_position(Some(position));
            world.write_message(bevy::window::CursorMoved {
                window,
                position,
                delta: None,
            });
        }
        16 => {
            world.write_message(bevy::window::Ime::Commit {
                window,
                value: "日本".to_owned(),
            });
            world.write_message(bevy::input::gestures::PinchGesture(0.5));
            world.write_message(bevy::input::gestures::PanGesture(Vec2::new(3.0, 4.0)));
            world.write_message(bevy::input::gestures::DoubleTapGesture);
            world.write_message(bevy::window::FileDragAndDrop::DroppedFile {
                window,
                path_buf: PathBuf::from("/tmp/level.ron"),
            });
        }
        25 => call(
            app,
            "game/gamepad",
            json!({"input": "axis", "axis": "RightStickY", "value": 0.5}),
        ),
        _ => {}
    }
}

#[test]
fn every_kind_of_input_replays() {
    let dir = session_dir("every_input");
    let mut app = sensing_game(RecordMode::Record {
        dir: Some(dir.clone()),
    });
    let mut pad = None;
    for frame in 0..130 {
        play_every_input(&mut app, frame, &mut pad);
        app.update();
    }
    let recorded = app.world().resource::<Senses>().clone();
    drop(app);
    assert_eq!(
        recorded.pads, 2,
        "the Deck and game/gamepad's: {recorded:?}"
    );
    assert_eq!(recorded.south_presses, 1, "{recorded:?}");
    assert!(
        recorded.stick > 0.0 && recorded.right_stick > 0.0,
        "{recorded:?}"
    );
    assert_eq!(recorded.touch_starts, 1, "{recorded:?}");
    assert!(recorded.touch_sum > 0.0, "{recorded:?}");
    assert_eq!(
        recorded.cursor,
        Some(Vec2::new(100.0, 50.0)),
        "{recorded:?}"
    );
    assert_eq!(recorded.ime, "日本");
    assert_eq!(recorded.gestures, Vec2::new(3.5, 4.0));
    assert_eq!(recorded.double_taps, 1);
    assert_eq!(recorded.dropped, [PathBuf::from("/tmp/level.ron")]);

    let mut app = sensing_game(RecordMode::Replay { dir: dir.clone() });
    // The update that finds the session over runs on live input: compare the one before.
    let (ended, replayed) = (0..400)
        .find_map(|_| {
            let before = app.world().resource::<Senses>().clone();
            app.update();
            app.world()
                .get_resource::<ReplayEnded>()
                .map(|ended| (*ended, before))
        })
        .expect("the replay ended");
    assert!(!ended.diverged, "{ended:?}");
    assert_eq!(ended.digests_matched, 3, "{ended:?}");
    assert_eq!(replayed, recorded);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runs_record_unless_told_not_to() {
    let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
    assert!(matches!(
        RecordMode::from_args(&args(&["game"])),
        RecordMode::Record { dir: None }
    ));
    assert!(matches!(
        RecordMode::from_args(&args(&["game", "--record"])),
        RecordMode::Record { dir: None }
    ));
    assert!(matches!(
        RecordMode::from_args(&args(&["game", "--no-record"])),
        RecordMode::Off
    ));
    assert!(matches!(
        RecordMode::from_args(&args(&["game", "--no-record", "--replay", "x"])),
        RecordMode::Replay { .. }
    ));
    assert!(matches!(
        crate::McpHarnessConfig::default().record,
        RecordMode::Record { dir: None }
    ));
}

/// A game's own method (its cheat) changes the world outside input: replay runs it again at
/// its frame, so the run still replays.
#[test]
fn a_games_own_method_runs_again_on_replay() {
    fn push(params: In<Option<serde_json::Value>>, world: &mut World) -> crate::MethodResult {
        let by = params.0.and_then(|p| p["by"].as_f64()).unwrap_or(0.0) as f32;
        world.resource_mut::<Walker>().x += by;
        Ok(json!({"x": world.resource::<Walker>().x}))
    }
    let pushing_game = |mode| {
        let mut app = game(mode, 3.0);
        crate::register_game_method(&mut app, "game/push", push);
        app
    };
    let dir = session_dir("game_method");
    let mut app = pushing_game(RecordMode::Record {
        dir: Some(dir.clone()),
    });
    for frame in 0..70 {
        if frame == 30 {
            call(&mut app, "game/push", json!({"by": 10.0}));
        }
        app.update();
    }
    let recorded = app.world().resource::<Walker>().x;
    drop(app);
    assert_eq!(recorded, 10.0);

    let mut app = pushing_game(RecordMode::Replay { dir: dir.clone() });
    let ended = (0..200)
        .find_map(|_| {
            app.update();
            app.world().get_resource::<ReplayEnded>().copied()
        })
        .expect("the replay ended");
    assert!(!ended.diverged, "{ended:?}");
    assert_eq!(ended.digests_matched, 2, "frames 0 and 60: {ended:?}");
    assert_eq!(app.world().resource::<Walker>().x, recorded);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dedicated server's app: `MinimalPlugins`, assets and the harness, no `InputPlugin` or
/// `WindowPlugin`, so none of the window's input messages exist. Recording it must run its
/// frames (it panicked on the first: reading an unregistered message fails validation) and
/// still write them.
#[test]
fn an_app_without_window_input_records_its_frames() {
    let dir = session_dir("no_window_input");
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::asset::AssetPlugin::default(),
        crate::BevyMcpHarnessPlugin {
            config: crate::McpHarnessConfig {
                no_render: true,
                mcp_listener: false,
                run_dir: Some(crate::brp::tests::test_run_dir().join("run")),
                record: RecordMode::Record {
                    dir: Some(dir.clone()),
                },
                ..Default::default()
            },
        },
    ));
    for _ in 0..5 {
        app.update();
    }
    drop(app);
    let frames = std::fs::read_to_string(dir.join("frames.jsonl")).unwrap();
    assert!(frames.lines().count() >= 5, "{frames}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// review_0005 E07: read-only inspection/poll methods (`game/state`, `game/ui`, `game/time`
/// status/report, `game/find`, `game/inspect`, `game/cameras`, `game/entities_on_screen`) are
/// excluded from `frames.jsonl` `Entry::Tool` records and `run.json` `summary.tool_calls`.
#[test]
fn read_only_methods_and_time_status_are_not_recorded_or_counted() {
    for (method, params) in [
        ("game/state", None),
        ("game/ui", Some(json!({}))),
        ("game/cameras", None),
        ("game/entities_on_screen", None),
        ("game/find", Some(json!({}))),
        ("game/inspect", Some(json!({"resource": "Time<Virtual>"}))),
        ("game/time", None),
        ("game/time", Some(json!({}))),
        ("game/time", Some(json!({"action": "status"}))),
        ("game/time", Some(json!({"action": "report"}))),
    ] {
        assert!(
            super::recorder::is_read_only(method, params.as_ref()),
            "{method} ({params:?}) should be read-only"
        );
    }
    for (method, params) in [
        ("game/time", Some(json!({"action": "pause"}))),
        ("game/time", Some(json!({"action": "resume"}))),
        ("game/time", Some(json!({"action": "speed", "speed": 2.0}))),
        ("game/time", Some(json!({"action": "step", "frames": 1}))),
        ("game/keyboard", Some(json!({"key": "KeyW"}))),
        ("game/screenshot", Some(json!({}))),
    ] {
        assert!(
            !super::recorder::is_read_only(method, params.as_ref()),
            "{method} ({params:?}) mutates state and must be recorded"
        );
    }

    let run_dir = crate::brp::tests::test_run_dir();
    let rec_dir = run_dir.join("recording");
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(run_dir.clone());
        config.record = RecordMode::Record {
            dir: Some(rec_dir.clone()),
        };
    });
    app.update();
    // Run several read-only polls and one mutating call.
    for (method, params) in [
        ("game/state", json!({})),
        ("game/ui", json!({})),
        ("game/time", json!({"action": "status"})),
        ("game/find", json!({})),
        ("game/time", json!({"action": "pause"})),
    ] {
        crate::dispatch::run_as(app.world_mut(), method, Some(params), Some("mcp-1")).unwrap();
    }
    app.update();
    drop(app);

    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(
        record["summary"]["tool_calls"],
        json!({"mcp-1": 1}),
        "only the mutating pause call should be counted: {record}"
    );
    let frames = std::fs::read_to_string(rec_dir.join("frames.jsonl")).unwrap();
    let tool_methods: Vec<String> = frames
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .flat_map(|frame| {
            frame["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
        })
        .filter(|entry| entry["entry"] == json!("tool"))
        .filter_map(|entry| entry["method"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(tool_methods, vec!["game/time"], "{frames}");
    let _ = std::fs::remove_dir_all(&run_dir);
}

/// review_0005 E09: an unwritable recording directory degrades default recording to `Phase::Off`
/// instead of calling `std::process::exit(2)`.
#[test]
fn unwritable_recording_dir_degrades_to_off_instead_of_exiting() {
    let base = crate::brp::tests::test_run_dir();
    std::fs::create_dir_all(&base).unwrap();
    // A regular file where a directory is expected forces `create_dir_all` to fail.
    let blocker = base.join("not-a-dir");
    std::fs::write(&blocker, b"file").unwrap();
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(base.join("run"));
        config.record = RecordMode::Record {
            dir: Some(blocker.join("recording")),
        };
    });
    assert_eq!(*app.world().resource::<super::Phase>(), super::Phase::Off);
    assert!(app.world().contains_resource::<super::RecordSeed>());
    app.update();
    drop(app);
    let _ = std::fs::remove_dir_all(&base);
}

/// review_0005 E12: while `OverlayHasInput(true)` is active, releases are recorded only for
/// keys/buttons that were held in the game before the overlay opened — keys typed into the
/// overlay do not leak stray `Released` events into `frames.jsonl`.
#[test]
fn typing_in_overlay_does_not_leak_stray_key_releases() {
    use bevy::input::ButtonState;
    use bevy::input::keyboard::{Key, KeyboardInput};

    let dir = session_dir("overlay_releases");
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.record = RecordMode::Record {
            dir: Some(dir.clone()),
        };
    });
    let window = app
        .world_mut()
        .spawn((Window::default(), bevy::window::PrimaryWindow))
        .id();
    let key_msg = |code: KeyCode, state: ButtonState| KeyboardInput {
        key_code: code,
        logical_key: Key::Character("w".into()),
        state,
        text: None,
        repeat: false,
        window,
    };

    // Frame 0: hold KeyW in normal gameplay.
    app.world_mut()
        .write_message(key_msg(KeyCode::KeyW, ButtonState::Pressed));
    app.update();

    // Frame 1: overlay opens (releases held KeyW) and user types KeyA inside the overlay.
    app.world_mut().resource_mut::<super::OverlayHasInput>().0 = true;
    app.world_mut()
        .write_message(key_msg(KeyCode::KeyW, ButtonState::Released));
    app.world_mut()
        .write_message(key_msg(KeyCode::KeyA, ButtonState::Pressed));
    app.world_mut()
        .write_message(key_msg(KeyCode::KeyA, ButtonState::Released));
    app.update();
    drop(app);

    let frames = std::fs::read_to_string(dir.join("frames.jsonl")).unwrap();
    let key_events: Vec<(String, String)> = frames
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .flat_map(|frame| {
            frame["inputs"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
        })
        .filter(|input| input["input"] == json!("key"))
        .map(|input| {
            (
                input["code"].as_str().unwrap_or_default().to_owned(),
                input["state"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        key_events,
        vec![
            ("KeyW".to_owned(), "Pressed".to_owned()),
            ("KeyW".to_owned(), "Released".to_owned()),
        ],
        "KeyA typed in overlay must not leak a Released event: {frames}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
