//! The overlay driven end to end in a render-less app, through the harness's own input
//! methods (the same messages a window sends): F4, clicks on its buttons, typing a note, the
//! agent's panel and what its markup can reach.

use bevy::prelude::*;
use bevy_markup::prelude::{ElementSignal, HtmlElement};
use serde_json::{Value, json};

use super::{AgentPanelUi, Overlay, check_panel_sources, runs::RunsView};
use crate::brp::HarnessUi;
use crate::dispatch::run;

fn call(app: &mut App, method: &str, params: Value) -> Value {
    run(app.world_mut(), method, Some(params))
        .unwrap_or_else(|err| panic!("{method}: {}", err.message))
}

fn frames(app: &mut App, count: usize) {
    for _ in 0..count {
        app.update();
    }
}

fn press_key(app: &mut App, key: &str) {
    call(app, "game/keyboard", json!({"key": key, "pressed": true}));
    app.update();
    call(app, "game/keyboard", json!({"key": key, "pressed": false}));
    app.update();
}

/// Waits (a frame at a time) until `ready` holds: 300 frames, and past them up to 20 s of
/// real time — thumbnails and captures decode on the async pool, which the whole suite
/// running at once kept busy for longer than 300 frames take.
fn until(app: &mut App, what: &str, mut ready: impl FnMut(&mut App) -> bool) {
    let start = std::time::Instant::now();
    for frame in 0.. {
        if ready(app) {
            return;
        }
        if frame >= 300 {
            if start.elapsed() > std::time::Duration::from_secs(20) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update();
    }
    panic!("never: {what}");
}

/// The centre of the overlay element with this `id` (physical pixels: the offscreen target's
/// scale is 1). `game/ui` doesn't list the overlay, so the test reads the layout itself.
fn element_center(app: &mut App, id: &str) -> Option<Vec2> {
    let world = app.world_mut();
    let mut query = world.query::<(&HtmlElement, &bevy::ui::UiGlobalTransform, &ComputedNode)>();
    query
        .iter(world)
        .find(|(element, _, node)| element.id.as_deref() == Some(id) && node.size() != Vec2::ZERO)
        .map(|(_, transform, _)| transform.translation)
}

fn click(app: &mut App, id: &str) {
    let at = element_center(app, id).unwrap_or_else(|| panic!("no #{id} on screen"));
    call(
        app,
        "game/mouse",
        json!({"input": "move_to", "x": at.x, "y": at.y}),
    );
    frames(app, 2);
    call(
        app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": true}),
    );
    app.update();
    call(
        app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": false}),
    );
    frames(app, 2);
}

/// Every `ElementSignal` name the game's `Update` systems read.
#[derive(Resource, Default)]
struct GameSaw(Vec<String>);

fn game_reads_signals(mut signals: MessageReader<ElementSignal>, mut saw: ResMut<GameSaw>) {
    saw.0
        .extend(signals.read().map(|signal| signal.name.to_string()));
}

fn app() -> App {
    let mut app = crate::brp::tests::no_render_app();
    app.init_resource::<GameSaw>()
        .add_systems(Update, game_reads_signals);
    app.world_mut()
        .spawn((Name::new("crate"), Transform::default()));
    frames(&mut app, 3);
    app
}

fn ui_rows(app: &mut App) -> usize {
    call(app, "game/ui", json!({"client": "test"}))["nodes"]
        .as_array()
        .map_or(0, Vec::len)
}

#[test]
fn f1_opens_the_overlay_paused_and_hidden_from_game_ui() {
    let mut app = app();
    let rows = ui_rows(&mut app);
    press_key(&mut app, "F4");
    until(&mut app, "the overlay opens", |app| {
        app.world().resource::<Overlay>().open
    });
    frames(&mut app, 3);
    assert!(
        app.world().resource::<Time<Virtual>>().is_paused(),
        "opening pauses the game"
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::F4),
        "the game never sees F4"
    );
    let overlay_nodes = app
        .world_mut()
        .query_filtered::<(), With<HarnessUi>>()
        .iter(app.world())
        .count();
    assert!(
        overlay_nodes > 10,
        "the overlay is built ({overlay_nodes} nodes)"
    );
    assert!(
        element_center(&mut app, "pause").is_none(),
        "paused: Resume, not Pause"
    );
    assert!(
        element_center(&mut app, "resume").is_some(),
        "the controls are laid out"
    );
    assert_eq!(ui_rows(&mut app), rows, "game/ui lists none of the overlay");

    // Its buttons work by the pointer, as a person's.
    click(&mut app, "resume");
    until(&mut app, "resumed", |app| {
        !app.world().resource::<Time<Virtual>>().is_paused()
    });
    click(&mut app, "pause");
    until(&mut app, "paused", |app| {
        app.world().resource::<Time<Virtual>>().is_paused()
    });
    let saw = &app.world().resource::<GameSaw>().0;
    assert!(saw.iter().any(|name| name == "harness:resume"), "{saw:?}");

    press_key(&mut app, "F4");
    until(&mut app, "closed", |app| {
        !app.world().resource::<Overlay>().open
    });
    assert!(
        app.world().resource::<Time<Virtual>>().is_paused(),
        "the person paused it: closing leaves it paused"
    );
    assert_eq!(
        app.world_mut()
            .query_filtered::<(), With<HarnessUi>>()
            .iter(app.world())
            .count(),
        0,
        "closing removes the overlay"
    );
}

#[test]
fn overlay_and_quick_capture_trigger_harness_time_events() {
    #[derive(Resource, Default)]
    struct Seen(Vec<crate::HarnessTimeEvent>);

    let mut app = app();
    app.init_resource::<Seen>().add_observer(
        |event: On<crate::HarnessTimeEvent>, mut seen: ResMut<Seen>| {
            seen.0.push(*event);
        },
    );

    // F4 opens and pauses; F4 closes and resumes.
    press_key(&mut app, "F4");
    until(&mut app, "overlay opens", |app| {
        app.world().resource::<Overlay>().open
    });
    press_key(&mut app, "F4");
    until(&mut app, "overlay closes", |app| {
        !app.world().resource::<Overlay>().open
    });

    // F5 quick capture pauses (and resumes on no-render abort).
    press_key(&mut app, "F5");
    frames(&mut app, 2);

    use crate::HarnessTimeEvent as E;
    assert_eq!(
        app.world().resource::<Seen>().0,
        vec![
            E::Paused { stepping: false },
            E::Resumed { stepping: false },
            E::Paused { stepping: false },
            E::Resumed { stepping: false },
        ]
    );
}

/// The text of every editable field.
fn fields(app: &mut App) -> Vec<(String, bool)> {
    app.world_mut()
        .query::<&bevy::text::EditableText>()
        .iter(app.world())
        .map(|text| (text.value().to_string(), text.allow_newlines))
        .collect()
}

/// Opens the overlay, the Runs view on this run and the editor for a note on it, the field
/// focused.
fn open_editor(app: &mut App) {
    press_key(app, "F4");
    until(app, "the controls", |app| {
        element_center(app, "runs").is_some()
    });
    click(app, "runs");
    until(app, "the run's Write a note…", |app| {
        element_center(app, "run-note-write").is_some()
    });
    click(app, "run-note-write");
    focus_editor(app);
}

fn focus_editor(app: &mut App) {
    until(app, "the editor's field has the focus", |app| {
        let focused = app
            .world()
            .get_resource::<bevy::input_focus::InputFocus>()
            .and_then(|focus| focus.get());
        focused
            .and_then(|entity| app.world().get::<HtmlElement>(entity))
            .is_some_and(|element| element.id.as_deref() == Some("editor-text"))
    });
}

fn editor(app: &App) -> Value {
    super::dialogs::dialog_state(app.world())["editor"].clone()
}

/// Two quick clicks in the note's field at different places are two clicks: each moves the
/// cursor, neither selects. Clicks at one place still make a double click (a word).
#[test]
fn quick_clicks_apart_move_the_cursor() {
    let mut app = app();
    open_editor(&mut app);
    // Test frames are slow (debug): a long interval stands in for quick clicks.
    app.world_mut()
        .resource_mut::<bevy::picking::PickingSettings>()
        .multi_click_interval = std::time::Duration::from_secs(10);
    call(
        &mut app,
        "game/type",
        json!({"text": "alpha beta gamma delta epsilon"}),
    );
    frames(&mut app, 3);
    let field = |app: &mut App| {
        let world = app.world_mut();
        let mut q = world.query::<(&HtmlElement, &bevy::ui::UiGlobalTransform, &ComputedNode)>();
        q.iter(world)
            .find(|(e, _, _)| e.id.as_deref() == Some("editor-text"))
            .map(|(_, t, n)| (t.translation, n.size()))
            .unwrap()
    };
    let selected = |app: &mut App| {
        let world = app.world_mut();
        let mut q = world.query::<&bevy::text::EditableText>();
        q.iter(world)
            .next()
            .and_then(|text| text.editor().selected_text().map(str::to_owned))
    };
    let press_at = |app: &mut App, at: Vec2| {
        call(
            app,
            "game/mouse",
            json!({"input": "move_to", "x": at.x, "y": at.y}),
        );
        app.update();
        call(
            app,
            "game/mouse",
            json!({"input": "button", "button": "Left", "pressed": true}),
        );
        app.update();
        call(
            app,
            "game/mouse",
            json!({"input": "button", "button": "Left", "pressed": false}),
        );
        app.update();
    };
    let (center, size) = field(&mut app);
    // The first line of the field (its text starts at the top left).
    let top = center.y - size.y / 2.0 + 14.0;
    let left = center.x - size.x / 2.0;
    let near = Vec2::new(left + 30.0, top);
    let far = Vec2::new(left + 200.0, top);
    press_at(&mut app, near);
    press_at(&mut app, far);
    frames(&mut app, 2);
    assert_eq!(
        selected(&mut app),
        None,
        "the second click only moved the cursor"
    );
    press_at(&mut app, near);
    frames(&mut app, 2);
    assert_eq!(selected(&mut app), None, "nor the third");
    // Wait out the multi-click interval, then a real double click.
    app.world_mut()
        .resource_mut::<bevy::picking::PickingSettings>()
        .multi_click_interval = std::time::Duration::from_millis(1);
    std::thread::sleep(std::time::Duration::from_millis(5));
    press_at(&mut app, far);
    app.world_mut()
        .resource_mut::<bevy::picking::PickingSettings>()
        .multi_click_interval = std::time::Duration::from_secs(10);
    press_at(&mut app, far + Vec2::new(1.0, 0.0));
    frames(&mut app, 2);
    let word = selected(&mut app).expect("a double click selects a word");
    assert!(!word.contains(' '), "{word:?}");
}

/// Write a note… on a run opens the editor on the run; what is typed shows rendered beside
/// it, and Add sends it and closes the editor.
#[test]
fn a_typed_note_reaches_the_agent() {
    let mut app = app();
    open_editor(&mut app);
    assert!(
        plain(&editor(&app)["about"]).starts_with("the run "),
        "{}",
        editor(&app)
    );
    call(
        &mut app,
        "game/type",
        json!({"text": "the **crate** floats"}),
    );
    frames(&mut app, 3);
    assert_eq!(
        fields(&mut app),
        [("the **crate** floats".to_owned(), true)]
    );
    assert!(
        editor(&app)["preview"]
            .as_str()
            .unwrap()
            .contains("<strong>crate</strong>"),
        "{}",
        editor(&app)
    );
    assert!(
        !app.world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::KeyT),
        "the game saw none of the typing"
    );
    click(&mut app, "editor-add");
    until(&mut app, "Add closes the editor", |app| {
        editor(app).is_null()
    });
    let notes = call(&mut app, "game/notes", json!({"client": "agent"}));
    assert_eq!(
        notes["notes"][0]["text"],
        json!("the **crate** floats"),
        "{notes}"
    );
    assert_eq!(notes["notes"][0]["author"], json!("human"), "{notes}");
    assert!(notes["notes"][0]["utc_ms"].as_u64().is_some(), "{notes}");
    let again = call(&mut app, "game/notes", json!({"client": "agent"}));
    assert_eq!(again["notes"], json!([]), "read once: {again}");
}

/// A button's hint shows after the pointer rests on it, below the pointer, and goes a while
/// after the pointer leaves; it doesn't cover the pointer, and a game's tooltips
/// (bevy_markup's resource) are left alone.
#[test]
fn buttons_show_their_hints_after_a_rest() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "step").is_some()
    });
    let hint = |app: &mut App| -> Option<(String, Vec2)> {
        let world = app.world_mut();
        let mut hints = world.query::<(
            &super::hints::Hint,
            &bevy_markup::prelude::TemplateContext,
            &ComputedNode,
            &bevy::ui::UiGlobalTransform,
        )>();
        hints.iter(world).next().map(|(_, context, node, at)| {
            (
                context
                    .get("text")
                    .and_then(|t| t.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                at.translation - node.size() / 2.0,
            )
        })
    };
    let step = element_center(&mut app, "step").unwrap();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": step.x, "y": step.y}),
    );
    frames(&mut app, 3);
    assert!(
        hint(&mut app).is_none(),
        "not at once: the pointer may be passing"
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    until(&mut app, "the hint", |app| {
        hint(app).is_some_and(|(_, at)| at.y > 0.0)
    });
    let (text, top_left) = hint(&mut app).unwrap();
    assert!(text.contains("one frame"), "{text}");
    assert!(
        top_left.y > step.y,
        "below the button: {top_left} vs {step}"
    );
    assert!(
        element_center(&mut app, "step").is_some(),
        "the button still under the pointer (the hint takes no hover)"
    );
    assert!(
        app.world()
            .get_resource::<bevy_markup::prelude::HtmlTooltips>()
            .is_none()
    );
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": 2.0, "y": 2000.0}),
    );
    frames(&mut app, 3);
    assert!(
        hint(&mut app).is_some(),
        "the pointer moved off: it lingers a while"
    );
    std::thread::sleep(std::time::Duration::from_secs_f64(
        super::hints::HINT_LINGER_SECS + 0.1,
    ));
    frames(&mut app, 3);
    assert!(hint(&mut app).is_none(), "then goes");
}

/// N writes a note on what the overlay shows: on the main panel, the run being played (no
/// run picked in the Runs view). The N typed in the note is text, not a second editor.
#[test]
fn n_writes_a_note_on_the_run_being_played() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "capture").is_some()
    });
    press_key(&mut app, "KeyN");
    until(&mut app, "the editor", |app| !editor(app).is_null());
    assert!(
        plain(&editor(&app)["about"]).contains("being played"),
        "{}",
        editor(&app)
    );
    frames(&mut app, 3);
    call(&mut app, "game/type", json!({"text": "no wall"}));
    frames(&mut app, 3);
    assert_eq!(fields(&mut app), [("no wall".to_owned(), true)]);
    click(&mut app, "editor-add");
    until(&mut app, "Add closes the editor", |app| {
        editor(app).is_null()
    });
    let notes = call(&mut app, "game/notes", json!({"client": "agent"}));
    assert_eq!(notes["notes"][0]["text"], json!("no wall"), "{notes}");
}

#[test]
fn the_agent_panel_shows_presses_go_to_the_agent_not_the_game() {
    let mut app = app();
    // A partial the panel can include: in the embedded source, as the panel itself is.
    app.world()
        .resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>()
        .insert_asset(
            "bevy_mcp_harness/panel/partial.html".into(),
            std::path::Path::new("bevy_mcp_harness/panel/partial.html"),
            b"<p id=\"included\">included text</p>".to_vec(),
        );
    let posted = call(
        &mut app,
        "game/panel",
        json!({"markup": "<p>Try the crate.</p>{% include \"partial.html\" %}\
                <button id=\"ok\" data-on-enter=\"look\" data-on-click=\"start-game\" data-with='{\"level\": 2}'>OK</button>"}),
    );
    assert_eq!(posted["seq"], json!(1), "{posted}");
    until(&mut app, "the panel loads", |app| {
        call(app, "game/panel", json!({}))["state"] == json!("loaded")
    });
    assert_eq!(
        call(&mut app, "game/panel", json!({}))["seen"],
        json!(false)
    );

    press_key(&mut app, "F4");
    until(&mut app, "the panel is shown", |app| {
        element_center(app, "ok").is_some()
    });
    assert!(
        element_center(&mut app, "included").is_some(),
        "the include resolved"
    );
    assert_eq!(call(&mut app, "game/panel", json!({}))["seen"], json!(true));
    // The header and the panel are two templates: let both finish building before aiming.
    frames(&mut app, 5);
    click(&mut app, "ok");
    until(&mut app, "the press is a note", |app| {
        !call(app, "game/notes", json!({"client": "peek", "from": "all"}))["notes"]
            .as_array()
            .unwrap()
            .is_empty()
    });
    frames(&mut app, 3);
    let notes = call(&mut app, "game/notes", json!({"client": "agent"}));
    assert_eq!(
        notes["notes"].as_array().map(Vec::len),
        Some(1),
        "the click is a note, the hover isn't: {notes}"
    );
    assert_eq!(notes["notes"][0]["kind"], json!("press"), "{notes}");
    assert_eq!(notes["notes"][0]["text"], json!("start-game"), "{notes}");
    assert_eq!(notes["notes"][0]["data"], json!({"level": 2}), "{notes}");
    let saw = &app.world().resource::<GameSaw>().0;
    assert!(
        saw.iter().any(|name| name == "harness:panel:start-game"),
        "{saw:?}"
    );
    // The hover too: `enter` is written in bevy_markup's `HtmlSignalSystems`, before the filter.
    assert!(
        saw.iter().any(|name| name == "harness:panel:look"),
        "{saw:?}"
    );
    assert!(
        !saw.iter()
            .any(|name| name == "start-game" || name == "look"),
        "the game never saw them: {saw:?}"
    );
    assert!(
        app.world_mut()
            .query_filtered::<(), With<AgentPanelUi>>()
            .iter(app.world())
            .count()
            > 2
    );
}

/// The question ADR 0019 left open: markup the agent sends from memory resolves its includes
/// — through the loader, so in the embedded source and under its rules. The game's own asset
/// files (the default source) are out of its reach: a path names the same source, and
/// another source is refused before loading.
#[test]
fn panel_includes_stay_in_the_embedded_source() {
    let mut app = app();
    for include in ["/fonts/README.md", "../../../fonts/README.md"] {
        let markup = format!("{{% include \"{include}\" %}}");
        call(&mut app, "game/panel", json!({"markup": markup}));
        until(&mut app, "the load settles", |app| {
            call(app, "game/panel", json!({}))["state"] != json!("loading")
        });
        let state = call(&mut app, "game/panel", json!({}));
        assert_eq!(state["state"], json!("failed"), "{include}: {state}");
    }
    let refused = run(
        app.world_mut(),
        "game/panel",
        Some(json!({"markup": "{% include \"saves://slot.html\" %}"})),
    )
    .unwrap_err();
    assert_eq!(refused.code, crate::MethodError::INVALID_PARAMS);
}

#[test]
fn panel_markup_names_no_other_source() {
    assert!(check_panel_sources("<p>see https://example.com</p>").is_ok());
    assert!(check_panel_sources(r#"{% include "embedded://bevy_mcp_harness/x.html" %}"#).is_ok());
    assert!(check_panel_sources(r#"{% include "part.html" %}"#).is_ok());
    assert!(check_panel_sources(r#"{% include "saves://slot1.html" %}"#).is_err());
    assert!(check_panel_sources(r#"<img src="mods://x.png">"#).is_err());
    assert!(check_panel_sources(r#"<img SRC='https://x/y.png'>"#).is_err());
    assert!(check_panel_sources(r#"<div style="background: url(saves://a.png)">"#).is_err());
    assert!(check_panel_sources(r#"<img src="ui/icon.png">"#).is_ok());
}

/// In Markdown a button goes in a `<div>` (block HTML): alone on a line it is inline HTML, so
/// CommonMark puts it in a paragraph, and bevy_markup builds a paragraph's content as text —
/// the button was lost without a word.
#[test]
fn a_markdown_panel_button_is_a_press() {
    let mut app = app();
    call(
        &mut app,
        "game/panel",
        json!({"format": "markdown", "markup": "# Check\n\nText.\n\n<div><button id=\"good\" data-on-click=\"slider-ok\">Feels right</button></div>"}),
    );
    press_key(&mut app, "F4");
    until(&mut app, "the panel is shown", |app| {
        element_center(app, "good").is_some()
    });
    frames(&mut app, 5);
    click(&mut app, "good");
    frames(&mut app, 3);
    let notes = call(&mut app, "game/notes", json!({"client": "agent"}));
    assert_eq!(notes["notes"][0]["text"], json!("slider-ok"), "{notes}");
}

/// A note after a Capture links all of its views: the plain file as `capture`, every view's in
/// `views` (they were told apart only by order and size). A later note, with no new Capture,
/// links none.
/// The editor's field is a `<textarea>`: Enter is a newline, its cursor is drawn, and
/// Ctrl+Enter adds the note.
#[test]
fn the_editor_is_multiline_and_ctrl_enter_adds() {
    let mut app = app();
    open_editor(&mut app);
    call(
        &mut app,
        "game/type",
        json!({"text": "the gate\nstays shut"}),
    );
    frames(&mut app, 3);
    assert_eq!(
        fields(&mut app),
        [("the gate\nstays shut".to_owned(), true)]
    );
    // The cursor is drawn (Bevy draws it only with a `TextCursorStyle`), in `caret-color`.
    let carets: Vec<Color> = app
        .world_mut()
        .query_filtered::<&bevy::text::TextCursorStyle, With<bevy::text::EditableText>>()
        .iter(app.world())
        .map(|style| style.color)
        .collect();
    assert_eq!(carets, [Color::srgb_u8(0x7f, 0xdb, 0xff)]);
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ControlLeft", "pressed": true}),
    );
    app.update();
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "Enter", "pressed": true}),
    );
    app.update();
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "Enter", "pressed": false}),
    );
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ControlLeft", "pressed": false}),
    );
    until(&mut app, "the note is sent", |app| editor(app).is_null());
    let notes = call(&mut app, "game/notes", json!({"client": "agent"}));
    assert_eq!(
        notes["notes"][0]["text"],
        json!("the gate\nstays shut"),
        "{notes}"
    );
    frames(&mut app, 2);
    assert!(fields(&mut app).is_empty(), "the editor is gone");
}

/// Esc puts the editor away and keeps what was typed: Note… again opens it with that
/// draft. Typing while it is away goes nowhere.
#[test]
fn escape_puts_the_editor_away_keeping_the_draft() {
    let mut app = app();
    open_editor(&mut app);
    call(&mut app, "game/type", json!({"text": "half a"}));
    frames(&mut app, 2);
    press_key(&mut app, "Escape");
    frames(&mut app, 3);
    assert!(editor(&app).is_null(), "Esc closed it");
    call(&mut app, "game/type", json!({"text": "zz"}));
    frames(&mut app, 3);
    assert!(fields(&mut app).is_empty(), "no field took the typing");
    click(&mut app, "run-note-write");
    until(&mut app, "the editor again", |app| !fields(app).is_empty());
    assert_eq!(fields(&mut app), [("half a".to_owned(), true)], "the draft");
}

/// F5 is the overlay's, never the game's: a quick capture with the overlay closed. A run that
/// doesn't render says so and plays on; a finished quick capture resumes the game it paused
/// and says what it took — unless the overlay opened meanwhile, which then resumes on close.
#[test]
fn f5_is_a_quick_capture() {
    let mut app = app();
    press_key(&mut app, "F5");
    frames(&mut app, 2);
    assert!(
        !app.world()
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::F5),
        "the game never sees F5"
    );
    let toast = app.world().resource::<Overlay>().toast.clone();
    assert!(
        toast
            .as_ref()
            .is_some_and(|(line, until)| line.contains("doesn't render") && until.is_some()),
        "{toast:?}"
    );
    let paused = |app: &App| app.world().resource::<Time<Virtual>>().is_paused();
    assert!(!paused(&app), "plays on");
    let notice = |app: &mut App| {
        let world = app.world_mut();
        world
            .query_filtered::<&Text, With<super::Notice>>()
            .iter(world)
            .next()
            .map(|text| text.0.clone())
    };
    frames(&mut app, 2);
    assert!(
        notice(&mut app).is_some_and(|text| text.starts_with("Quick capture: ")),
        "shown while the overlay is closed"
    );

    // A quick capture that paused the game and took two views.
    let finish = |app: &mut App, open: bool| {
        call(app, "game/time", json!({"action": "pause"}));
        {
            let mut overlay = app.world_mut().resource_mut::<Overlay>();
            overlay.open = open;
            overlay.capture.taken = vec![
                ("plain", "/c/1797713144423-human-plain.png".to_owned()),
                ("ids", "/c/1797713144500-human-ids.png".to_owned()),
            ];
            overlay.capture.resume_after = true;
            overlay.capture.quick = true;
        }
        super::finish_capture(app.world_mut());
        frames(app, 1);
    };
    finish(&mut app, false);
    assert!(!paused(&app), "resumed");
    let toast = app.world().resource::<Overlay>().toast.clone().unwrap().0;
    assert!(
        toast.contains("plain, ids") && toast.contains("1797713144423-human-plain.png"),
        "{toast}"
    );
    finish(&mut app, true);
    assert!(paused(&app), "the open overlay keeps it paused");
    assert!(
        app.world().resource::<Overlay>().paused_it,
        "and resumes it on close"
    );
}

/// Every key is the person's: the Keys menu (a modal) rebinds Step from `.` to E, kept in the
/// settings file; the hints follow; Esc closes the menu; then E steps the paused game and `.`
/// does nothing.
#[test]
fn every_key_is_rebound_in_the_keys_menu() {
    let dir = crate::brp::tests::test_run_dir();
    let file = dir.join("settings.toml");
    let kept = file.clone();
    let mut app = crate::brp::tests::no_render_app_with(move |config| {
        config.overlay_bindings.file = Some(kept);
    });
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "keys").is_some()
    });
    let virtual_time = |app: &mut App| app.world().resource::<Time<Virtual>>().elapsed();
    let still = virtual_time(&mut app);
    press_key(&mut app, "Period");
    frames(&mut app, 3);
    assert!(virtual_time(&mut app) > still, ". steps by default");

    click(&mut app, "keys");
    until(&mut app, "the Keys menu", |app| {
        element_center(app, "key-step-0").is_some() && element_center(app, "keys-close").is_some()
    });
    click(&mut app, "key-step-0");
    until(&mut app, "waiting for a key", |app| {
        element_center(app, "keys-cancel").is_some()
    });
    press_key(&mut app, "KeyE");
    until(&mut app, "bound", |app| {
        element_center(app, "keys-cancel").is_none()
    });
    let labels = app
        .world()
        .resource::<super::bindings::Bindings>()
        .labels()
        .clone();
    assert_eq!(labels["step"], "E");
    let saved: toml::Table = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    assert_eq!(
        saved["keys"]["step"].as_array().map(|list| list.len()),
        Some(1)
    );
    assert_eq!(saved["keys"]["step"][0].as_str(), Some("KeyE"));
    // The controls' hints read the labels (`key.step`).
    let controls_key = |app: &mut App| {
        let world = app.world_mut();
        let mut q =
            world.query_filtered::<&bevy_markup::prelude::TemplateContext, With<super::Controls>>();
        q.iter(world)
            .next()
            .and_then(|context| context.get("key"))
            .and_then(|key| key.get("step").and_then(|s| s.as_str().map(str::to_owned)))
    };
    until(&mut app, "the hint's key", |app| {
        controls_key(app).as_deref() == Some("E")
    });

    press_key(&mut app, "Escape");
    until(&mut app, "the menu closed", |app| {
        element_center(app, "keys-close").is_none()
    });
    assert!(
        app.world().resource::<Overlay>().open,
        "Esc closed only the menu"
    );
    frames(&mut app, 3);
    let still = virtual_time(&mut app);
    press_key(&mut app, "Period");
    frames(&mut app, 3);
    assert_eq!(virtual_time(&mut app), still, ". no longer steps");
    press_key(&mut app, "KeyE");
    frames(&mut app, 3);
    assert!(virtual_time(&mut app) > still, "E steps");
    drop(app);

    // The next start reads it back.
    let kept = file.clone();
    let app = crate::brp::tests::no_render_app_with(move |config| {
        config.overlay_bindings.file = Some(kept);
    });
    assert_eq!(
        app.world().resource::<super::bindings::Bindings>().labels()["step"],
        "E"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A person rebinds in the overlay: Keys, a slot, then the input — here a gamepad button,
/// from the agent's virtual pad (the same raw events bevy_gilrs writes). Bound, it takes a
/// quick capture with the overlay closed, and the game never sees the button.
#[test]
fn a_gamepad_button_bound_in_the_overlay_takes_a_quick_capture() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "keys").is_some()
    });
    click(&mut app, "keys");
    until(&mut app, "the Keys menu", |app| {
        element_center(app, "key-quick_capture-1").is_some()
    });
    click(&mut app, "key-quick_capture-1");
    until(&mut app, "waiting for an input", |app| {
        element_center(app, "keys-cancel").is_some()
    });
    let pad = |app: &mut App, pressed: bool| {
        call(
            app,
            "game/gamepad",
            json!({"input": "button", "button": "Select", "pressed": pressed}),
        );
        frames(app, 2);
    };
    pad(&mut app, true);
    pad(&mut app, false);
    until(&mut app, "the slot bound", |app| {
        element_center(app, "keys-cancel").is_none()
    });
    let label = app
        .world()
        .resource::<super::bindings::Bindings>()
        .label(super::bindings::Bound::QuickCapture);
    assert_eq!(label.as_deref(), Some("F5"), "slot 1 keeps F5");
    assert!(
        app.world().resource::<Overlay>().open,
        "binding doesn't act"
    );
    press_key(&mut app, "F4");
    until(&mut app, "closed", |app| {
        !app.world().resource::<Overlay>().open
    });

    pad(&mut app, true);
    let pressed = |app: &mut App| {
        let world = app.world_mut();
        world.query::<&Gamepad>().iter(world).any(|pad| {
            pad.pressed(GamepadButton::Select)
                || pad.get(GamepadButton::Select).unwrap_or(0.0) > 0.0
        })
    };
    assert!(!pressed(&mut app), "the game never sees the bound button");
    let toast = app.world().resource::<Overlay>().toast.clone();
    assert!(
        toast
            .as_ref()
            .is_some_and(|(line, _)| line.starts_with("Quick capture: ")),
        "{toast:?}"
    );
    pad(&mut app, false);
    // An unbound button is the game's.
    call(
        &mut app,
        "game/gamepad",
        json!({"input": "button", "button": "South", "pressed": true}),
    );
    frames(&mut app, 2);
    let world = app.world_mut();
    assert!(
        world
            .query::<&Gamepad>()
            .iter(world)
            .any(|pad| pad.pressed(GamepadButton::South))
    );
}

/// Step runs the paused game a frame without the panel flipping to "running": Resume stays,
/// Pause never shows, so the button row doesn't jump (a step unpauses virtual time for its
/// frames).
#[test]
fn step_keeps_the_panel_paused() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls, paused", |app| {
        element_center(app, "resume").is_some()
    });
    let resume = element_center(&mut app, "resume").unwrap();
    let step = element_center(&mut app, "step").unwrap();
    let frame = |app: &mut App| app.world().resource::<bevy::diagnostic::FrameCount>().0;
    let game = |app: &mut App| app.world().resource::<crate::GameFrame>().0;
    let before = frame(&mut app);
    // Paused, the app's updates go on, the game's frames don't: the number a note, a capture,
    // the log and the panel show stands still.
    let paused_at = game(&mut app);
    frames(&mut app, 10);
    assert_eq!(game(&mut app), paused_at, "no game frames while paused");
    assert!(frame(&mut app) >= before + 10);
    assert_eq!(
        call(&mut app, "game/time", json!({"action": "status"}))["frame"],
        json!(paused_at)
    );
    // Three frames' step, called as the button does, so every frame of it is checked.
    call(
        &mut app,
        "game/time",
        json!({"action": "step", "frames": 3}),
    );
    for _ in 0..8 {
        app.update();
        assert!(
            element_center(&mut app, "pause").is_none(),
            "Pause never shows during a step"
        );
        assert_eq!(
            element_center(&mut app, "resume"),
            Some(resume),
            "Resume stays put"
        );
        assert_eq!(
            element_center(&mut app, "step"),
            Some(step),
            "Step stays put"
        );
    }
    assert!(frame(&mut app) > before);
    assert!(
        app.world().resource::<Time<Virtual>>().is_paused(),
        "paused after"
    );
    assert_eq!(
        game(&mut app),
        paused_at + 3,
        "a step of three: three game frames"
    );
    let shown = |app: &mut App| {
        let world = app.world_mut();
        let mut controls =
            world.query_filtered::<&bevy_markup::prelude::TemplateContext, With<super::Controls>>();
        controls
            .single(world)
            .unwrap()
            .get("frame")
            .and_then(|v| v.as_i64())
    };
    assert_eq!(
        shown(&mut app),
        Some(i64::from(paused_at + 3)),
        "the panel shows it"
    );
    // A step of one: one.
    call(
        &mut app,
        "game/time",
        json!({"action": "step", "frames": 1}),
    );
    frames(&mut app, 4);
    assert_eq!(game(&mut app), paused_at + 4);
}

/// The black-screen toggle is a window's: an offscreen game (this app) doesn't show it. The
/// action flips the option the capture curtain reads.
#[test]
fn the_blackout_toggle_flips_the_option() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "capture").is_some()
    });
    assert!(
        element_center(&mut app, "blackout").is_none(),
        "offscreen: no toggle"
    );
    let on = |app: &App| {
        app.world()
            .resource::<crate::brp::curtain::CaptureBlackout>()
            .0
    };
    assert!(on(&app), "on by default");
    // As in a window: the toggle shows, and says the option's state.
    let target = app
        .world_mut()
        .remove_resource::<crate::headless::CaptureTarget>()
        .unwrap();
    let label = |app: &mut App| {
        until(app, "the toggle", |app| {
            element_center(app, "blackout").is_some()
        });
        let world = app.world_mut();
        let mut buttons = world.query::<(Entity, &HtmlElement)>();
        let button = buttons
            .iter(world)
            .find(|(_, element)| element.id.as_deref() == Some("blackout"))
            .map(|(entity, _)| entity)
            .unwrap();
        // Every text under the button, however bevy_markup nests it.
        let mut texts = world.query::<(Entity, Option<&Text>, Option<&TextSpan>)>();
        let under = |world: &World, mut entity: Entity| loop {
            if entity == button {
                return true;
            }
            match world.get::<ChildOf>(entity) {
                Some(parent) => entity = parent.parent(),
                None => return false,
            }
        };
        let found: Vec<(Entity, String)> = texts
            .iter(world)
            .filter_map(|(entity, text, span)| {
                let text = text.map(|t| t.0.clone()).or(span.map(|s| s.0.clone()))?;
                Some((entity, text))
            })
            .collect();
        found
            .into_iter()
            .filter(|(entity, _)| under(world, *entity))
            .map(|(_, text)| text)
            .collect::<String>()
    };
    assert!(label(&mut app).ends_with("on"), "{}", label(&mut app));
    app.world_mut()
        .resource_mut::<Overlay>()
        .actions
        .push(super::Action::ToggleBlackout);
    frames(&mut app, 2);
    assert!(!on(&app), "the toggle turns it off");
    frames(&mut app, 4);
    assert!(label(&mut app).ends_with("off"), "{}", label(&mut app));
    app.world_mut().insert_resource(target);
}

#[test]
fn scale_css_scales_every_px_length_and_nothing_else() {
    let css = "html { font-size: 14px; padding: 8px 10px; border: 2px solid #3a4a5a }\n\
               .a { width: 340px; color: #1c232b; gap: 0.5px; opacity: 0.5; z: 12 }";
    assert_eq!(
        super::scale_css(css, 1.5, 1.0),
        "html { font-size: 21px; padding: 12px 15px; border: 3px solid #3a4a5a }\n\
         .a { width: 510px; color: #1c232b; gap: 0.75px; opacity: 0.5; z: 12 }"
    );
    assert_eq!(super::scale_css(css, 1.0, 1.0), css);
    // The text size multiplies font sizes only, on top of the UI size.
    assert_eq!(
        super::scale_css(css, 1.5, 2.0),
        "html { font-size: 42px; padding: 12px 15px; border: 3px solid #3a4a5a }\n\
         .a { width: 510px; color: #1c232b; gap: 0.75px; opacity: 0.5; z: 12 }"
    );
    assert_eq!(
        super::scale_css("/* font-size: 2px */ .b { font-size: 10px }", 1.0, 1.5),
        "/* font-size: 2px */ .b { font-size: 15px }",
        "a comment"
    );
}

/// The Display section sizes the overlay while it runs: UI size scales the buttons and the
/// text, Text size only the text; both are kept beside the bindings file, win over the config
/// at the next start, and Reset goes back to the config and removes the file.
#[test]
fn the_display_section_sizes_the_overlay_live_and_keeps_it() {
    let dir = crate::brp::tests::test_run_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let saved = dir.join("settings.toml");
    let bindings = saved.clone();
    let app_with_files = || {
        let bindings = bindings.clone();
        crate::brp::tests::no_render_app_with(move |config| {
            config.overlay_bindings.file = Some(bindings);
        })
    };
    // The Capture button's width and its text's size.
    let measure = |app: &mut App| -> (f32, f32) {
        let world = app.world_mut();
        let (button, width) = world
            .query::<(Entity, &HtmlElement, &ComputedNode)>()
            .iter(world)
            .find(|(_, element, _)| element.id.as_deref() == Some("capture"))
            .map(|(entity, _, node)| (entity, node.size().x))
            .expect("Capture");
        let mut fonts = world.query::<&bevy::text::TextFont>();
        let mut children = world.query::<&Children>();
        let mut stack = vec![button];
        let mut size = None;
        while let Some(entity) = stack.pop() {
            if let Ok(font) = fonts.get(world, entity)
                && let bevy::text::FontSize::Px(px) = font.font_size
            {
                size = Some(px);
                break;
            }
            if let Ok(kids) = children.get(world, entity) {
                stack.extend(kids.iter());
            }
        }
        (width, size.expect("the button's text"))
    };
    let open_display = |app: &mut App| {
        frames(app, 3);
        press_key(app, "F4");
        until(app, "the controls", |app| {
            element_center(app, "display").is_some()
        });
        click(app, "display");
        until(app, "the Display section", |app| {
            element_center(app, "display-ui-more").is_some()
        });
        frames(app, 3);
    };
    let press = |app: &mut App, id: &str, times: usize| {
        for _ in 0..times {
            click(app, id);
            frames(app, 6);
        }
    };

    let mut app = app_with_files();
    open_display(&mut app);
    let (width_1, font_1) = measure(&mut app);
    assert_eq!(font_1, 14.0);
    press(&mut app, "display-ui-more", 5);
    until(&mut app, "the stylesheet at 150 %", |app| {
        measure(app).1 == 21.0
    });
    frames(&mut app, 3);
    let (width_2, _) = measure(&mut app);
    assert!(
        (width_2 / width_1 - 1.5).abs() < 0.05,
        "{width_1} → {width_2}"
    );
    press(&mut app, "display-text-more", 5);
    until(&mut app, "the text at 150 % of that", |app| {
        measure(app).1 == 31.5
    });
    let file: toml::Table = std::fs::read_to_string(&saved)
        .expect("kept")
        .parse()
        .unwrap();
    assert_eq!(file["display"]["ui_scale"].as_float(), Some(1.5));
    assert_eq!(file["display"]["text_scale"].as_float(), Some(1.5));
    drop(app);

    // The next start: the kept sizes, over the config's 100 %.
    let mut app = app_with_files();
    open_display(&mut app);
    until(&mut app, "the kept sizes", |app| measure(app).1 == 31.5);
    press(&mut app, "display-reset", 1);
    until(&mut app, "back to 100 %", |app| measure(app).1 == 14.0);
    let file: toml::Table = std::fs::read_to_string(&saved)
        .unwrap_or_default()
        .parse()
        .unwrap();
    assert!(file.get("display").is_none(), "Reset removes the sizes");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `overlay_scale` sizes the overlay: at 2 its buttons are twice as wide and its text twice
/// as large, laid out at that size; out-of-range factors are clamped.
#[test]
fn overlay_scale_sizes_the_overlay() {
    let size = |scale: f32| {
        let mut app = crate::brp::tests::no_render_app_with(|config| config.overlay_scale = scale);
        frames(&mut app, 3);
        press_key(&mut app, "F4");
        until(&mut app, "the controls", |app| {
            element_center(app, "capture").is_some()
        });
        frames(&mut app, 3);
        let world = app.world_mut();
        let width = world
            .query::<(&HtmlElement, &ComputedNode)>()
            .iter(world)
            .find(|(element, _)| element.id.as_deref() == Some("capture"))
            .map(|(_, node)| node.size().x)
            .expect("Capture");
        let font = world
            .query_filtered::<&bevy::text::TextFont, With<HarnessUi>>()
            .iter(world)
            .map(|font| font.font_size)
            .next()
            .expect("the overlay's text");
        (width, font)
    };
    let (width_1, font_1) = size(1.0);
    let (width_2, font_2) = size(2.0);
    assert!(
        (width_2 / width_1 - 2.0).abs() < 0.05,
        "{width_1} → {width_2}"
    );
    assert_eq!(font_1, bevy::text::FontSize::Px(14.0));
    assert_eq!(font_2, bevy::text::FontSize::Px(28.0));
    assert_eq!(super::OverlayScale::new(100.0).0, 4.0);
    assert_eq!(super::OverlayScale::new(f32::NAN).0, 1.0);
}

/// The Runs view lists this run and the finished one beside it, shows the finished run's
/// notes and capture thumbnails (written into the embedded source), enlarges a capture, and
/// packs the run into a `.tar.zst` beside it; this run can't be packed.
#[test]
fn the_runs_view_shows_notes_and_captures_and_packs_a_run() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    let old = runs.join("1000-15710");
    std::fs::create_dir_all(old.join("captures")).unwrap();
    std::fs::write(
        old.join("run.json"),
        json!({"app_name": "quest", "started_unix_ms": 1000, "ended_unix_ms": 61_000,
               "frames": 3600, "exit": "success"})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        old.join("notes.jsonl"),
        format!(
            "{}\n",
            json!({"frame": 40, "author": "human", "kind": "note", "text": "the gate opens early"})
        ),
    )
    .unwrap();
    image::RgbaImage::from_pixel(640, 360, image::Rgba([10, 200, 10, 255]))
        .save(old.join("captures/1500-human-plain.png"))
        .unwrap();
    // The capture's frame: a barrel inside a wall's box, and the gold counter.
    std::fs::write(
        old.join("captures/1500-human-plain.json"),
        json!({
            "frame": 1500,
            "alignment": {"capture_size": [640, 360]},
            "entities": [
                {"entity": 42, "name": "barrel", "bounding_box": [100, 100, 80, 60]},
                {"entity": 43, "name": "wall", "bounding_box": [50, 50, 300, 200]},
            ],
            "ui": [{"entity": 7, "rect": [400, 10, 100, 20], "text": "Gold 3"}],
        })
        .to_string(),
    )
    .unwrap();
    image::RgbaImage::from_pixel(640, 360, image::Rgba([10, 10, 200, 255]))
        .save(old.join("captures/1501-human-depth.png"))
        .unwrap();
    std::fs::write(old.join("captures/1501-human-depth.json"), "{}").unwrap();

    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    // A game's `ImagePlugin` registers the PNG loader the thumbnails load through; the
    // render-less test app has none (the plugin itself would replace `Assets<Image>`).
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    until(&mut app, "the finished run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    let context = app.world().resource::<RunsView>().context();
    // With what the folders hold on disk.
    assert!(
        context["count"]
            .as_str()
            .is_some_and(|count| count.starts_with("2 runs, ") && count.ends_with(" KB")),
        "{context}"
    );
    assert_eq!(context["runs"][0]["end"], json!("running (this run)"));
    assert_eq!(context["runs"][1]["end"], json!("ended"));
    assert_eq!(context["runs"][1]["duration"], json!("1 min 00 s"));

    click(&mut app, "run-1");
    until(&mut app, "the thumbnail", |app| {
        app.world().resource::<RunsView>().context()["detail"]["captures"][0]["thumb"].is_string()
            && element_center(app, "thumb-0").is_some()
    });
    // bevy_markup draws an `<img>` inline in its text: an `InlineImage`, loaded from the
    // embedded file the view wrote.
    until(
        &mut app,
        "the thumbnail loaded into an inline image",
        |app| {
            let world = app.world_mut();
            let images: Vec<Handle<Image>> = world
                .query::<&bevy::ui::widget::InlineImage>()
                .iter(world)
                .map(|node| node.image.clone())
                .collect();
            let assets = world.resource::<Assets<Image>>();
            images
                .iter()
                .filter_map(|handle| assets.get(handle))
                .any(|image| image.width() == 154 && image.height() == 86)
        },
    );
    let context = app.world().resource::<RunsView>().context();
    let detail = &context["detail"];
    assert_eq!(
        detail["notes"][0]["text"],
        json!("the gate opens early"),
        "{detail}"
    );
    assert_eq!(detail["notes"][0]["frame"], json!(40));
    assert_eq!(plain(&detail["captures"][0]["label"]), "1500-human-plain");
    assert_eq!(detail["frames"], json!("3600"));
    assert!(
        detail["replay_hint"]
            .as_str()
            .unwrap()
            .starts_with("Not recorded"),
        "{detail}"
    );

    // A thumbnail opens the capture in the modal, fitted to the room its area has (the
    // window less the modal's padding, bar and note box), at the capture's aspect.
    click(&mut app, "thumb-0");
    let image_rect = |app: &mut App| -> Option<(Rect, Vec2)> {
        let world = app.world_mut();
        let mut images = world.query_filtered::<
            (&ComputedNode, &bevy::ui::UiGlobalTransform, &ChildOf),
            With<super::runs::CaptureImage>,
        >();
        let (node, transform, parent) = images.iter(world).next()?;
        let area = world.get::<ComputedNode>(parent.parent())?.size();
        (node.size().x > 0.0).then(|| {
            (
                Rect::from_center_size(transform.translation, node.size()),
                area,
            )
        })
    };
    until(&mut app, "the capture in the modal", |app| {
        image_rect(app).is_some() && element_center(app, "capture-close").is_some()
    });
    frames(&mut app, 3);
    let modal = super::runs::modal_state(app.world_mut()).unwrap();
    assert_eq!(plain(&modal["bar"]["label"]), "1500-human-plain", "{modal}");
    assert_eq!(
        (
            modal["bar"]["position"].clone(),
            modal["bar"]["count"].clone()
        ),
        (json!(1), json!(1)),
        "one Capture, of two views: {modal}"
    );
    let (image, area) = image_rect(&mut app).unwrap();
    let (width, height) = (image.width(), image.height());
    assert!(
        (width / height - 640.0 / 360.0).abs() < 0.01,
        "{width} × {height}"
    );
    assert!(
        width <= area.x + 0.5 && height <= area.y + 0.5,
        "{width} × {height} in {area}"
    );
    assert!(
        width >= area.x - 1.5 || height >= area.y - 1.5,
        "fills the area one way: {width} × {height} in {area}"
    );
    assert!(
        width > 800.0,
        "near the window's size less the side panel, not a panel's: {width}"
    );
    {
        let world = app.world_mut();
        let handle = world
            .query_filtered::<&ImageNode, With<super::runs::CaptureImage>>()
            .iter(world)
            .next()
            .unwrap()
            .image
            .clone();
        let decoded = world.resource::<Assets<Image>>().get(&handle).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (640, 360),
            "decoded at its own size (never up)"
        );
    }

    // A click on the barrel picks it — the smallest box there; again, the wall behind it;
    // Shift+click adds the gold counter. Each is outlined on the image.
    let on_capture = |x: f32, y: f32| image.min + Vec2::new(x / 640.0, y / 360.0) * image.size();
    let barrel = on_capture(140.0, 130.0);
    press_at(&mut app, barrel.x, barrel.y);
    let picked =
        |app: &mut App| super::runs::modal_state(app.world_mut()).unwrap()["picked"].clone();
    assert_eq!(picked(&mut app), json!(["barrel"]));
    let state = super::runs::modal_state(app.world_mut()).unwrap();
    assert!(
        state["note"]["here"]
            .as_str()
            .unwrap()
            .starts_with("1 of 2"),
        "{state}"
    );
    press_at(&mut app, barrel.x, barrel.y);
    assert_eq!(picked(&mut app), json!(["wall"]), "again: the one behind");
    press_at(&mut app, barrel.x, barrel.y);
    assert_eq!(picked(&mut app), json!(["barrel"]), "and round again");
    let gold = on_capture(450.0, 20.0);
    // Held across frames, as a person holds it: the overlay keeps its own key state
    // (`OverlayKeys`), since the game's is emptied every frame it is open.
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ShiftLeft", "pressed": true}),
    );
    frames(&mut app, 2);
    press_at(&mut app, gold.x, gold.y);
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ShiftLeft", "pressed": false}),
    );
    frames(&mut app, 1);
    assert_eq!(picked(&mut app), json!(["barrel", "“Gold 3”"]));
    frames(&mut app, 2);
    let marks = {
        let world = app.world_mut();
        let mut images = world.query_filtered::<&Children, With<super::runs::CaptureImage>>();
        images
            .iter(world)
            .next()
            .map_or(0, |children| children.len())
    };
    assert_eq!(marks, 2, "one outline per pick");

    // The note: written in the editor (Write a note…), on the two picks in this capture,
    // with a link to the wall picked in link mode; written to the old run's notes and
    // listed in the modal, not in the run's own notes.
    click(&mut app, "capture-write");
    until(&mut app, "the editor on the picks", |app| {
        element_center(app, "editor-text").is_some()
    });
    assert_eq!(
        plain(&editor(&app)["about"]),
        "barrel and “Gold 3” in the capture 1500-human-plain"
    );
    frames(&mut app, 2);
    call(
        &mut app,
        "game/type",
        json!({"text": "the barrel floats over "}),
    );
    frames(&mut app, 3);
    // Ctrl+R: Link… (the left hand's; the right picks).
    let ctrl = |app: &mut App, held: bool| {
        call(
            app,
            "game/keyboard",
            json!({"key": "ControlLeft", "pressed": held}),
        );
        frames(app, 1);
    };
    ctrl(&mut app, true);
    press_key(&mut app, "KeyR");
    ctrl(&mut app, false);
    until(&mut app, "link mode", |app| {
        element_center(app, "link-insert").is_some()
    });
    assert!(
        element_center(&mut app, "editor-text").is_none(),
        "the editor stepped aside"
    );
    // Picked as anything is: the wall on the capture, then Shift+click on the barrel's row
    // in the outliner adds it; both are marked there.
    let wall = on_capture(60.0, 60.0);
    press_at(&mut app, wall.x, wall.y);
    frames(&mut app, 2);
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ShiftLeft", "pressed": true}),
    );
    frames(&mut app, 1);
    click(&mut app, "outline-42");
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ShiftLeft", "pressed": false}),
    );
    frames(&mut app, 2);
    let marked: Vec<u64> =
        super::runs::modal_state(app.world_mut()).unwrap()["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["selected"] == json!(true))
            .filter_map(|row| row["entity"].as_u64())
            .collect();
    assert_eq!(marked.len(), 2, "both links marked in the outliner");
    // Shift+click again takes it off, as in picking, and once more puts it back.
    let links = |app: &mut App| {
        super::runs::modal_state(app.world_mut()).unwrap()["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["selected"] == json!(true))
            .count()
    };
    for expected in [1, 2] {
        call(
            &mut app,
            "game/keyboard",
            json!({"key": "ShiftLeft", "pressed": true}),
        );
        frames(&mut app, 1);
        click(&mut app, "outline-42");
        call(
            &mut app,
            "game/keyboard",
            json!({"key": "ShiftLeft", "pressed": false}),
        );
        frames(&mut app, 2);
        assert_eq!(links(&mut app), expected);
    }
    // The search works while linking: / focuses it, Esc leaves it and stays linking.
    press_key(&mut app, "Slash");
    frames(&mut app, 2);
    let focused = |app: &mut App| {
        app.world()
            .resource::<bevy::input_focus::InputFocus>()
            .get()
            .and_then(|entity| app.world().get::<HtmlElement>(entity))
            .and_then(|element| element.id.clone())
    };
    assert_eq!(focused(&mut app).as_deref(), Some("outline-filter"));
    press_key(&mut app, "Escape");
    frames(&mut app, 2);
    assert_ne!(focused(&mut app).as_deref(), Some("outline-filter"));
    assert!(
        element_center(&mut app, "link-insert").is_some(),
        "still linking"
    );
    // Ctrl+R again inserts a link for each, in order.
    ctrl(&mut app, true);
    press_key(&mut app, "KeyR");
    ctrl(&mut app, false);
    // The editor is the multi-line field (the search, one line, is a field too; their order
    // in a query is no promise).
    until(&mut app, "the links in the note", |app| {
        fields(app).iter().any(|(text, multiline)| {
            *multiline && text.ends_with("[wall](entity:43) [barrel](entity:42)")
        })
    });
    frames(&mut app, 2);
    assert!(
        editor(&app)["preview"]
            .as_str()
            .unwrap()
            .contains("<a href=\"entity:43\">wall</a>"),
        "{}",
        editor(&app)
    );
    click(&mut app, "editor-add");
    until(&mut app, "the note on the capture", |app| {
        app.world().resource::<RunsView>().context()["detail"]["capture_notes"] == json!(1)
    });
    let lines: Vec<Value> = std::fs::read_to_string(old.join("notes.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let about = &lines[1]["about"];
    assert_eq!(
        lines[1]["text"],
        json!("the barrel floats over [wall](entity:43) [barrel](entity:42)"),
        "{lines:?}"
    );
    assert_eq!(about["capture"], json!("1500-human-plain.png"));
    assert_eq!(about["frame"], json!(1500));
    assert_eq!(about["entities"][0]["name"], json!("barrel"));
    assert_eq!(about["entities"][1]["text"], json!("Gold 3"));
    assert_eq!(lines[1]["links"][0]["name"], json!("wall"), "{lines:?}");
    assert_eq!(lines[1]["links"][0]["label"], json!("wall"));
    assert_eq!(
        lines[1]["links"][0]["bounding_box"],
        json!([50, 50, 300, 200])
    );
    assert!(lines[1]["from_run"].is_string(), "{lines:?}");
    assert!(editor(&app).is_null(), "the editor closed");
    let state = super::runs::modal_state(app.world_mut()).unwrap();
    assert_eq!(state["picked"], json!([]), "picks cleared once noted");
    let listed = &state["note"]["notes"][0];
    assert_eq!(
        plain(&listed["on"]),
        "barrel, “Gold 3” in 1500-human-plain",
        "{state}"
    );
    assert_eq!(listed["later"], json!(true));
    assert!(
        plain(&listed["html"]).contains("<a href=\"entity:43\">wall</a>"),
        "{state}"
    );
    // The line over the note names what it is about as links that pick it, like a note's
    // own (the label's quotes escaped, the capture plain text).
    assert_eq!(
        plain(&listed["on_html"]),
        "<a href=\"entity:42\">barrel</a>, <a href=\"entity:7\">“Gold 3”</a> in \
         1500-human-plain",
        "{state}"
    );
    let detail = app.world().resource::<RunsView>().context()["detail"].clone();
    assert_eq!(
        detail["notes_count"],
        json!(1),
        "the run's own notes: {detail}"
    );
    assert_eq!(plain(&detail["notes"][0]["on"]), "the run");
    assert_eq!(
        detail["captures"][0]["notes"],
        json!(1),
        "the thumbnail's count"
    );
    // A click on the link (bevy_markup's `open` signal) picks the wall, as a click on it
    // would; Clear picks drops it again.
    let marks = |app: &mut App| {
        let world = app.world_mut();
        let mut images = world.query_filtered::<&Children, With<super::runs::CaptureImage>>();
        images
            .iter(world)
            .next()
            .map_or(0, |children| children.len())
    };
    let before = marks(&mut app);
    app.world_mut()
        .resource_mut::<Overlay>()
        .actions
        .push(super::Action::Runs(super::runs::RunsAction::ShowEntity(43)));
    frames(&mut app, 3);
    assert_eq!(
        picked(&mut app),
        json!(["wall"]),
        "the link picks what it names"
    );
    assert_eq!(marks(&mut app), before + 1, "outlined like a pick");
    click(&mut app, "capture-unpick");
    frames(&mut app, 2);
    assert_eq!(picked(&mut app), json!([]), "and can be unpicked");
    assert_eq!(marks(&mut app), before);

    // The capture gets a name in the rename box (Enter saves), kept in its sidecar. Caption…
    // sits at the side panel's foot, left of ?, away from Close; C opens it too.
    {
        let rename = element_center(&mut app, "capture-rename").unwrap();
        let help = element_center(&mut app, "capture-help").unwrap();
        let close = element_center(&mut app, "capture-close").unwrap();
        assert!(
            (rename.y - help.y).abs() < 2.0 && rename.x < help.x,
            "Caption… level with ?, to its left: {rename} {help}"
        );
        assert!(
            rename.y > close.y + 100.0,
            "away from Close: {rename} {close}"
        );
    }
    press_key(&mut app, "KeyC");
    until(&mut app, "the rename box", |app| {
        element_center(app, "rename-field").is_some()
    });
    frames(&mut app, 2);
    call(&mut app, "game/type", json!({"text": "floating barrel"}));
    frames(&mut app, 2);
    press_key(&mut app, "Enter");
    until(&mut app, "the capture named", |app| {
        super::runs::modal_state(app.world_mut())
            .is_some_and(|state| plain(&state["bar"]["label"]) == "floating barrel")
    });
    let sidecar: Value =
        serde_json::from_slice(&std::fs::read(old.join("captures/1500-human-plain.json")).unwrap())
            .unwrap();
    assert_eq!(sidecar["name"], json!("floating barrel"));
    assert_eq!(
        sidecar["frame"],
        json!(1500),
        "the rest of the sidecar is kept"
    );

    // Its other view, by its tab.
    click(&mut app, "view-depth");
    until(&mut app, "the depth view", |app| {
        super::runs::modal_state(app.world_mut())
            .is_some_and(|state| plain(&state["bar"]["label"]) == "1501-human-depth")
    });
    press_key(&mut app, "Escape");
    until(&mut app, "Esc closes the modal", |app| {
        super::runs::modal_state(app.world_mut()).is_none()
    });
    assert!(
        app.world().resource::<Overlay>().open,
        "only the modal closed"
    );
    click(&mut app, "thumb-0");
    until(&mut app, "the modal again", |app| {
        element_center(app, "capture-close").is_some()
    });
    click(&mut app, "capture-close");
    until(&mut app, "the detail again", |app| {
        super::runs::modal_state(app.world_mut()).is_none()
            && element_center(app, "run-pack").is_some()
    });
    let detail = app.world().resource::<RunsView>().context()["detail"].clone();
    assert_eq!(plain(&detail["captures"][0]["label"]), "floating barrel");
    assert_eq!(detail["captures"][0]["named"], json!(true));

    // A note on the run itself, and a name for it, both from its detail.
    click(&mut app, "run-note-write");
    until(&mut app, "the editor on the run", |app| {
        element_center(app, "editor-text").is_some()
    });
    assert_eq!(plain(&editor(&app)["about"]), "the run 1000-15710");
    frames(&mut app, 2);
    call(&mut app, "game/type", json!({"text": "report this one"}));
    frames(&mut app, 3);
    click(&mut app, "editor-add");
    until(&mut app, "the note on the run", |app| {
        app.world().resource::<RunsView>().context()["detail"]["notes_count"] == json!(2)
    });
    let last: Value = serde_json::from_str(
        std::fs::read_to_string(old.join("notes.jsonl"))
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(last["about"], json!({"run": "1000-15710"}), "{last}");
    let detail = app.world().resource::<RunsView>().context()["detail"].clone();
    assert!(
        detail["notes"][1]["when"]
            .as_str()
            .is_some_and(|when| when.ends_with("UTC")),
        "{detail}"
    );
    click(&mut app, "run-rename");
    until(&mut app, "the rename box", |app| {
        element_center(app, "rename-field").is_some()
    });
    frames(&mut app, 2);
    call(&mut app, "game/type", json!({"text": "gate bug"}));
    frames(&mut app, 2);
    click(&mut app, "rename-save");
    until(&mut app, "the run named", |app| {
        app.world().resource::<RunsView>().context()["runs"][1]["title"] == json!("gate bug")
    });
    let record: Value =
        serde_json::from_slice(&std::fs::read(old.join("run.json")).unwrap()).unwrap();
    assert_eq!(record["name"], json!("gate bug"));
    // Opened again, the box shows the name it has (it is built fresh each time).
    click(&mut app, "run-rename");
    until(&mut app, "the rename box with the name", |app| {
        fields(app) == [("gate bug".to_owned(), false)]
    });
    click(&mut app, "rename-cancel");
    until(&mut app, "the rename box closed", |app| {
        fields(app).is_empty()
    });

    click(&mut app, "run-pack");
    until(&mut app, "the run is packed", |app| {
        app.world().resource::<RunsView>().context()["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Packed: "))
    });
    assert!(runs.join("1000-15710.tar.zst").exists());
    let context = app.world().resource::<RunsView>().context();
    assert_eq!(
        context["detail"]["pack_label"],
        json!("Pack again"),
        "{context}"
    );

    click(&mut app, "run-0");
    until(&mut app, "this run selected", |app| {
        app.world().resource::<RunsView>().context()["runs"][0]["selected"] == json!(true)
    });
    click(&mut app, "run-pack");
    let context = app.world().resource::<RunsView>().context();
    assert!(
        context["message"]
            .as_str()
            .unwrap()
            .contains("still being written"),
        "{context}"
    );
    assert!(!runs.join("9999999999999-1.tar.zst").exists());

    press_key(&mut app, "F4");
    frames(&mut app, 2);
    assert!(
        !app.world().resource::<RunsView>().open,
        "closing the overlay closes the view"
    );
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// The scroll position of the overlay element with this `id`.
fn scrolled(app: &mut App, id: &str) -> f32 {
    let world = app.world_mut();
    let mut query = world.query::<(&HtmlElement, &ScrollPosition)>();
    query
        .iter(world)
        .find(|(element, _)| element.id.as_deref() == Some(id))
        .map_or(f32::NAN, |(_, position)| position.y)
}

/// A list of runs taller than the view scrolls by the wheel, its scrollbar shows and follows,
/// and pressing the track below the thumb pages down. The detail fits: no scrollbar.
#[test]
fn the_runs_list_scrolls_with_a_scrollbar() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    for n in 0..40u64 {
        let dir = runs.join(format!("{}-15710", 1000 + n));
        std::fs::create_dir_all(&dir).unwrap();
        // The newest finished run has the longest card line: errors, recorded, packed.
        let summary = (n == 39).then(|| {
            json!({"notes": 12, "note_lines": [], "captures": 30, "annotations": 0,
                   "recorded": true, "log": {"warnings": 4, "errors": 17}})
        });
        std::fs::write(
            dir.join("run.json"),
            json!({"started_unix_ms": 1000 + n, "ended_unix_ms": 2000 + n, "exit": "success",
                   "summary": summary})
            .to_string(),
        )
        .unwrap();
    }
    std::fs::write(runs.join("1039-15710.tar.zst"), "").unwrap();
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    let scrollbar = |app: &App, id: &str| {
        app.world()
            .resource::<super::scroll::Scrollbars>()
            .states
            .get(id)
            .copied()
    };
    until(&mut app, "the list's scrollbar", |app| {
        scrollbar(app, "runs-list").is_some_and(|bar| bar.show)
    });
    let bar = scrollbar(&app, "runs-list").unwrap();
    assert_eq!(bar.top, 0.0);
    assert!(bar.height < 50.0, "41 runs don't fit: {bar:?}");
    assert!(
        !scrollbar(&app, "runs-detail").unwrap().show,
        "the detail fits"
    );

    // The list stays left of its scrollbar, and the scrollbar left of the detail: a long
    // card line once widened the list over its track (a flex item's automatic minimum width).
    let rect = |app: &mut App, find: &dyn Fn(&HtmlElement) -> bool| {
        let world = app.world_mut();
        let mut query =
            world.query::<(&HtmlElement, &bevy::ui::UiGlobalTransform, &ComputedNode)>();
        query
            .iter(world)
            .find(|(element, _, node)| find(element) && node.size() != Vec2::ZERO)
            .map(|(_, transform, node)| Rect::from_center_size(transform.translation, node.size()))
            .unwrap()
    };
    let list = rect(&mut app, &|e| e.id.as_deref() == Some("runs-list"));
    let track = rect(&mut app, &|e| e.classes.iter().any(|c| c == "scrollbar"));
    let detail = rect(&mut app, &|e| e.id.as_deref() == Some("runs-detail"));
    assert!(
        list.max.x <= track.min.x,
        "list {list:?} over its track {track:?}"
    );
    assert!(
        track.max.x <= detail.min.x,
        "track {track:?} under the detail {detail:?}"
    );

    let list = element_center(&mut app, "run-2").unwrap();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": list.x, "y": list.y}),
    );
    frames(&mut app, 2);
    call(
        &mut app,
        "game/mouse",
        json!({"input": "wheel", "x": 0, "y": -3}),
    );
    frames(&mut app, 3);
    let after_wheel = scrolled(&mut app, "runs-list");
    assert!(
        after_wheel > 0.0,
        "the wheel scrolls the list: {after_wheel}"
    );
    until(&mut app, "the thumb follows", |app| {
        scrollbar(app, "runs-list").is_some_and(|bar| bar.top > 0.0)
    });

    // The track, near its bottom: below the thumb, so it pages down.
    let track = {
        let world = app.world_mut();
        let mut query =
            world.query::<(&HtmlElement, &bevy::ui::UiGlobalTransform, &ComputedNode)>();
        query
            .iter(world)
            .find(|(element, _, node)| {
                element.classes.iter().any(|class| class == "scrollbar")
                    && node.size() != Vec2::ZERO
            })
            .map(|(_, transform, node)| {
                transform.translation + Vec2::new(0.0, node.size().y * 0.45)
            })
            .unwrap()
    };
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": track.x, "y": track.y}),
    );
    frames(&mut app, 2);
    call(
        &mut app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": true}),
    );
    app.update();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": false}),
    );
    frames(&mut app, 2);
    let after_page = scrolled(&mut app, "runs-list");
    assert!(
        after_page > after_wheel,
        "the track pages down: {after_wheel} → {after_page}"
    );

    // Dragging the thumb up scrolls back toward the top.
    frames(&mut app, 2);
    let thumb = {
        let world = app.world_mut();
        let mut query =
            world.query::<(&HtmlElement, &bevy::ui::UiGlobalTransform, &ComputedNode)>();
        // The list's: the detail's track is hidden (no size).
        query
            .iter(world)
            .find(|(element, _, node)| {
                element.classes.iter().any(|class| class == "scroll-thumb")
                    && node.size() != Vec2::ZERO
            })
            .map(|(_, transform, _)| transform.translation)
            .unwrap()
    };
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": thumb.x, "y": thumb.y}),
    );
    frames(&mut app, 2);
    call(
        &mut app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": true}),
    );
    frames(&mut app, 2);
    for step in 1..=4 {
        call(
            &mut app,
            "game/mouse",
            json!({"input": "move_to", "x": thumb.x, "y": thumb.y - 10.0 * step as f32}),
        );
        frames(&mut app, 1);
    }
    call(
        &mut app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": false}),
    );
    frames(&mut app, 2);
    let after_drag = scrolled(&mut app, "runs-list");
    assert!(
        after_drag < after_page,
        "dragging the thumb up: {after_page} → {after_drag}"
    );
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// A capture taken with an ids view picks what is drawn under the click, not the smallest
/// box there: the barrel's box covers a spot where the ids file says the wall shows, a click
/// there picks the wall (again: the barrel, behind), a click on nothing drawn picks nothing,
/// and the pick is outlined along its shape, with its pixel count.
#[test]
fn an_ids_view_makes_picking_pixel_exact() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    let old = runs.join("1000-15710");
    std::fs::create_dir_all(old.join("captures")).unwrap();
    std::fs::write(
        old.join("run.json"),
        json!({"app_name": "quest", "started_unix_ms": 1000, "ended_unix_ms": 61_000,
               "frames": 3600, "exit": "success"})
        .to_string(),
    )
    .unwrap();
    let (width, height) = (640u32, 360u32);
    image::RgbaImage::from_pixel(width, height, image::Rgba([10, 200, 10, 255]))
        .save(old.join("captures/1500-human-plain.png"))
        .unwrap();
    let frame = json!({
        "alignment": {"capture_size": [width, height]},
        "entities": [
            {"entity": 42, "name": "barrel", "bounding_box": [100, 100, 80, 60]},
            {"entity": 43, "name": "wall", "bounding_box": [50, 50, 300, 200]},
        ],
        "ui": [],
        // The barrel is a mesh under the entity the game knows, which holds its components.
        "components": {
            "42": {"name": "barrel", "ancestors": [50], "values": {}},
            "43": {"name": "wall", "ancestors": [], "values": {}},
            "50": {"name": "goblin", "values": {"Health": 0, "Enemy": {"speed": 2.5}}},
        },
    });
    let mut plain_sidecar = frame.clone();
    plain_sidecar["debug_view"] = json!("plain");
    std::fs::write(
        old.join("captures/1500-human-plain.json"),
        plain_sidecar.to_string(),
    )
    .unwrap();
    // The ids frame: the wall is the top of its box (its box is a bound, not its shape), the
    // barrel the left half of its own.
    let mut values = vec![0u16; (width * height) as usize];
    crate::ids::paint_rects(
        &mut values,
        [width, height],
        &[([50, 50, 300, 150], 1), ([100, 100, 40, 60], 2)],
    );
    let png = crate::ids::encode_png(values.clone(), [width, height]).unwrap();
    std::fs::write(old.join("captures/1501-human-ids.png"), png).unwrap();
    let (coverage, _) = crate::ids::coverage(&values, width, 2);
    let mut ids_sidecar = frame;
    ids_sidecar["debug_view"] = json!("ids");
    ids_sidecar["ids"] = json!({"rows": [
        {"entity": 43, "pixels": coverage[0].pixels},
        {"entity": 42, "pixels": coverage[1].pixels},
    ]});
    std::fs::write(
        old.join("captures/1501-human-ids.json"),
        ids_sidecar.to_string(),
    )
    .unwrap();

    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    until(&mut app, "the finished run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    click(&mut app, "run-1");
    // One thumbnail for the Capture's two views (review_0003 U1).
    until(&mut app, "the thumbnail", |app| {
        element_center(app, "thumb-0").is_some()
    });
    assert!(
        element_center(&mut app, "thumb-1").is_none(),
        "the ids view has no thumbnail"
    );
    click(&mut app, "thumb-0");
    let image_rect = |app: &mut App| -> Option<Rect> {
        let world = app.world_mut();
        let mut images = world.query_filtered::<
            (&ComputedNode, &bevy::ui::UiGlobalTransform),
            With<super::runs::CaptureImage>,
        >();
        let (node, transform) = images.iter(world).next()?;
        (node.size().x > 0.0).then(|| Rect::from_center_size(transform.translation, node.size()))
    };
    until(&mut app, "the capture in the modal", |app| {
        image_rect(app).is_some()
    });
    frames(&mut app, 3);
    let image = image_rect(&mut app).unwrap();
    let on_capture =
        |x: f32, y: f32| image.min + Vec2::new(x / width as f32, y / height as f32) * image.size();
    let state = |app: &mut App| super::runs::modal_state(app.world_mut()).unwrap();
    // The gesture help is behind the bar's ?: a popup over the capture, Esc puts it away
    // (and only it: the modal stays).
    assert!(element_center(&mut app, "capture-help-pop").is_none());
    click(&mut app, "capture-help");
    until(&mut app, "the help", |app| {
        element_center(app, "capture-help-pop").is_some()
    });
    assert!(
        state(&mut app)["bar"]["help_lines"][0]
            .as_str()
            .unwrap()
            .contains("exactly what is drawn"),
        "{}",
        state(&mut app)
    );
    press_key(&mut app, "Escape");
    until(&mut app, "the help put away", |app| {
        element_center(app, "capture-help-pop").is_none()
    });
    assert!(
        super::runs::modal_state(app.world_mut()).is_some(),
        "the modal stays"
    );

    // With nothing picked the outliner lists every tree of the capture, folded, to pick from
    // there; ↑ ↓ walk a cursor over its rows (the way to it opened), which Enter picks.
    let rows = |app: &mut App| -> Vec<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| plain(&row["label"]))
            .collect()
    };
    let cursor = |app: &mut App| -> Option<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["cursor"] == json!(true))
            .map(|row| plain(&row["label"]))
    };
    assert_eq!(rows(&mut app), ["goblin", "wall"]);
    press_key(&mut app, "ArrowDown");
    frames(&mut app, 2);
    assert_eq!(cursor(&mut app).as_deref(), Some("goblin"));
    assert_eq!(
        state(&mut app)["picked"],
        json!([]),
        "walking picks nothing"
    );
    assert_eq!(rows(&mut app), ["goblin", "barrel", "wall"]);
    press_key(&mut app, "ArrowDown");
    frames(&mut app, 2);
    assert_eq!(cursor(&mut app).as_deref(), Some("barrel"));
    press_key(&mut app, "ArrowDown");
    frames(&mut app, 2);
    assert_eq!(cursor(&mut app).as_deref(), Some("wall"));
    press_key(&mut app, "ArrowUp");
    frames(&mut app, 2);
    assert_eq!(cursor(&mut app).as_deref(), Some("barrel"));
    press_key(&mut app, "Enter");
    frames(&mut app, 2);
    assert_eq!(
        state(&mut app)["picked"],
        json!(["barrel"]),
        "Enter picks it"
    );
    click(&mut app, "capture-unpick");
    frames(&mut app, 2);
    assert_eq!(state(&mut app)["picked"], json!([]));
    assert_eq!(cursor(&mut app), None, "the cursor goes with the picks");

    // A right click on the capture deselects; a right drag pans and keeps the picks.
    press_key(&mut app, "ArrowDown");
    press_key(&mut app, "Enter");
    frames(&mut app, 2);
    assert_eq!(state(&mut app)["picked"], json!(["goblin"]));
    let spot = on_capture(60.0, 60.0);
    right_drag(&mut app, spot, spot + Vec2::new(40.0, 0.0));
    assert_eq!(
        state(&mut app)["picked"],
        json!(["goblin"]),
        "a drag keeps them"
    );
    right_drag(&mut app, spot, spot);
    assert_eq!(
        state(&mut app)["picked"],
        json!([]),
        "a right click clears them"
    );

    // Inside the barrel's box, where the wall shows.
    let spot = on_capture(170.0, 130.0);
    press_at(&mut app, spot.x, spot.y);
    assert_eq!(state(&mut app)["picked"], json!(["wall"]));
    press_at(&mut app, spot.x, spot.y);
    assert_eq!(
        state(&mut app)["picked"],
        json!(["barrel"]),
        "again: the one behind"
    );
    // On the barrel itself: the barrel, with its pixels.
    let barrel = on_capture(110.0, 130.0);
    press_at(&mut app, barrel.x, barrel.y);
    let now = state(&mut app);
    assert_eq!(now["picked"], json!(["barrel"]));
    assert_eq!(
        plain(&now["note"]["about"]),
        format!("Picked: barrel ({} px in view)", 40 * 60),
        "{now}"
    );
    // Outlined along its shape: an image over the capture, its border yellow.
    frames(&mut app, 2);
    {
        let world = app.world_mut();
        let mut outlines =
            world.query_filtered::<(&ImageNode, &ChildOf), Without<super::runs::CaptureImage>>();
        let capture = world
            .query_filtered::<Entity, With<super::runs::CaptureImage>>()
            .single(world)
            .unwrap();
        let handle = outlines
            .iter(world)
            .find(|(_, parent)| parent.parent() == capture)
            .map(|(node, _)| node.image.clone())
            .expect("an outline image over the capture");
        let outline = world.resource::<Assets<Image>>().get(&handle).unwrap();
        let shown = (outline.width(), outline.height());
        let at = |x: u32, y: u32| {
            let i = ((y * shown.0 + x) * 4) as usize;
            outline.data.as_ref().unwrap()[i..i + 4].to_vec()
        };
        // The first output pixel at or past capture pixel x (the outline is drawn at the
        // image's size on screen, no multiple of the capture's).
        let sx = |x: u32| (x * shown.0).div_ceil(width);
        let sy = |y: u32| (y * shown.1).div_ceil(height);
        assert_eq!(
            at(sx(100), sy(130)),
            [255, 217, 26, 255],
            "the barrel's left edge"
        );
        assert_eq!(at(sx(120), sy(130)), [0, 0, 0, 0], "not its inside");
        assert_eq!(at(sx(60), sy(60)), [0, 0, 0, 0], "not the wall");
    }
    // What the capture kept for it: its parent's components, listed under it.
    let groups = &state(&mut app)["note"]["values"];
    assert_eq!(groups.as_array().map(Vec::len), Some(1), "{groups}");
    assert_eq!(plain(&groups[0]["title"]), "barrel — from goblin");
    assert_eq!(
        groups[0]["markdown"],
        json!("**Enemy**\n\n- speed: `2.5`\n\n**Health**: `0`\n"),
        "{groups}"
    );
    assert!(
        groups[0]["html"]
            .as_str()
            .is_some_and(|html| html.contains("<strong>Enemy</strong>")),
        "{groups}"
    );
    // A click anywhere on the printout copies it whole, as Markdown under its title.
    until(&mut app, "the printout", |app| {
        let world = app.world_mut();
        let mut values = world.query::<(&HtmlElement, &ComputedNode)>();
        values.iter(world).any(|(element, node)| {
            element.dataset.contains_key("copy") && node.size() != Vec2::ZERO
        })
    });
    frames(&mut app, 3);
    let on_value = label(&mut app, "speed").expect("a value line").1;
    click_at(&mut app, on_value);
    assert_eq!(
        copies(&app),
        ["barrel — from goblin\n\n**Enemy**\n\n- speed: `2.5`\n\n**Health**: `0`"]
    );
    assert_eq!(copy_notices(&mut app), ["Copied to clipboard"]);
    // The outliner (review_0003 F01): the barrel's place in its tree, the way to it opened.
    let outliner = |app: &mut App| -> Vec<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| plain(&row["label"]))
            .collect()
    };
    assert_eq!(outliner(&mut app), ["goblin", "barrel", "wall"]);
    // The outline image's pixel at the barrel's left edge (capture pixels 100, 130).
    let edge_colour = |app: &mut App| -> Vec<u8> {
        let world = app.world_mut();
        let capture = world
            .query_filtered::<Entity, With<super::runs::CaptureImage>>()
            .single(world)
            .unwrap();
        let mut outlines =
            world.query_filtered::<(&ImageNode, &ChildOf), Without<super::runs::CaptureImage>>();
        let handle = outlines
            .iter(world)
            .find(|(_, parent)| parent.parent() == capture)
            .map(|(node, _)| node.image.clone())
            .expect("an outline image");
        let outline = world.resource::<Assets<Image>>().get(&handle).unwrap();
        let (w, h) = (outline.width(), outline.height());
        let (x, y) = ((100 * w).div_ceil(width), (130 * h).div_ceil(height));
        let i = ((y * w + x) * 4) as usize;
        outline.data.as_ref().unwrap()[i..i + 4].to_vec()
    };
    // Its row for the goblin picks the goblin (no box of its own); the barrel, a part of it, is
    // outlined in the desaturated tree colour.
    click(&mut app, "outline-50");
    frames(&mut app, 3);
    assert_eq!(state(&mut app)["picked"], json!(["goblin"]));
    assert_eq!(
        edge_colour(&mut app),
        [196, 182, 128, 235],
        "the tree's colour"
    );
    // The pointer over the barrel's row outlines it in the hover colour.
    let row = element_center(&mut app, "outline-42").expect("the barrel's row");
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": row.x, "y": row.y}),
    );
    frames(&mut app, 4);
    assert_eq!(edge_colour(&mut app), [64, 232, 255, 255], "hovered");
    // Folding the goblin's row hides the barrel's.
    click(&mut app, "fold-50");
    frames(&mut app, 2);
    assert_eq!(outliner(&mut app), ["goblin", "wall"]);
    click(&mut app, "fold-50");
    frames(&mut app, 2);
    click(&mut app, "outline-42");
    frames(&mut app, 3);
    assert_eq!(state(&mut app)["picked"], json!(["barrel"]));
    // A note on it carries those values and names every view of the Capture.
    click(&mut app, "capture-write");
    focus_editor(&mut app);
    call(
        &mut app,
        "game/type",
        json!({"text": "hp 0, still attacks"}),
    );
    frames(&mut app, 3);
    click(&mut app, "editor-add");
    until(&mut app, "the note added", |app| editor(app).is_null());
    let notes = call(&mut app, "game/notes", json!({"client": "agent"}));
    let note = &notes["notes"][0];
    assert_eq!(
        note["about"]["entities"][0]["components"][0]["values"]["Health"],
        json!(0),
        "{notes}"
    );
    let views = note["views"].as_object().expect("views");
    assert!(
        views["plain"]
            .as_str()
            .unwrap()
            .ends_with("1500-human-plain.png")
            && views["ids"]
                .as_str()
                .unwrap()
                .ends_with("1501-human-ids.png"),
        "{notes}"
    );
    // The views are tabs (review_0003 F02): the ids view keeps the pick, and back. (The note
    // dropped the picks it was about; elsewhere on the barrel, not to cycle behind it.)
    let barrel_again = on_capture(120.0, 150.0);
    press_at(&mut app, barrel_again.x, barrel_again.y);
    assert_eq!(state(&mut app)["picked"], json!(["barrel"]));
    assert!(element_center(&mut app, "view-plain").is_some());
    click(&mut app, "view-ids");
    until(&mut app, "the ids view in the modal", |app| {
        image_rect(app).is_some()
            && state(app)["bar"]["label"]
                .as_str()
                .is_some_and(|label| label.contains("ids"))
    });
    assert_eq!(
        state(&mut app)["picked"],
        json!(["barrel"]),
        "the pick stays"
    );
    assert_eq!(
        state(&mut app)["bar"]["position"],
        json!(1),
        "{}",
        state(&mut app)
    );
    assert_eq!(state(&mut app)["bar"]["count"], json!(1));
    click(&mut app, "view-plain");
    until(&mut app, "the plain view again", |app| {
        image_rect(app).is_some()
            && state(app)["bar"]["label"]
                .as_str()
                .is_some_and(|label| label.contains("plain"))
    });
    // The views are under the capture; ? is in the side panel's lower half, right of the
    // capture.
    {
        let image = image_rect(&mut app).unwrap();
        let tab = element_center(&mut app, "view-plain").unwrap();
        assert!(
            tab.y > image.max.y,
            "the views under the capture: {tab} vs {image:?}"
        );
        let help = element_center(&mut app, "capture-help").unwrap();
        assert!(
            help.x > image.max.x,
            "? beside the capture: {help} vs {image:?}"
        );
        // ? is a square, its character in the middle: no empty room beside it.
        let world = app.world_mut();
        let mut nodes = world.query::<(&HtmlElement, &ComputedNode)>();
        let size = nodes
            .iter(world)
            .find(|(element, _)| element.id.as_deref() == Some("capture-help"))
            .map(|(_, node)| node.size())
            .unwrap();
        assert!((size.x - size.y).abs() <= 1.0, "? is square: {size}");
    }
    // Tab / Shift+Tab step through the views (round), the pick kept.
    let shown = |app: &mut App| state(app)["bar"]["label"].as_str().unwrap_or("").to_owned();
    press_key(&mut app, "Tab");
    until(&mut app, "Tab: the ids view", |app| {
        image_rect(app).is_some() && shown(app).contains("ids")
    });
    assert_eq!(state(&mut app)["picked"], json!(["barrel"]));
    press_key(&mut app, "Tab");
    until(&mut app, "Tab again: round to plain", |app| {
        image_rect(app).is_some() && shown(app).contains("plain")
    });
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ShiftLeft", "pressed": true}),
    );
    frames(&mut app, 1);
    press_key(&mut app, "Tab");
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ShiftLeft", "pressed": false}),
    );
    until(&mut app, "Shift+Tab: back round to ids", |app| {
        image_rect(app).is_some() && shown(app).contains("ids")
    });
    click(&mut app, "view-plain");
    // Decoded too: a press on a capture still loading picks nothing (a frame count raced the
    // decode once the controls stopped rebuilding every frame and frames got faster).
    until(&mut app, "the plain view, by its tab, decoded", |app| {
        image_rect(app).is_some()
            && shown(app).contains("plain")
            && state(app)["bar"]["loading"] == json!(false)
    });
    frames(&mut app, 3);
    assert!(
        element_center(&mut app, "zoom-in").is_none(),
        "no zoom buttons: Ctrl+wheel zooms"
    );
    // Inside the wall's box, where nothing is drawn: nothing, where the boxes picked the wall.
    let empty = on_capture(300.0, 230.0);
    press_at(&mut app, empty.x, empty.y);
    assert_eq!(state(&mut app)["picked"], json!([]));

    // Ctrl+wheel zooms at the pointer: the capture's point under it stays, and a click there
    // still picks what is drawn there.
    let ctrl = |app: &mut App, held: bool| {
        call(
            app,
            "game/keyboard",
            json!({"key": "ControlLeft", "pressed": held}),
        );
        frames(app, 2);
    };
    let wheel = |app: &mut App, y: f32| {
        call(app, "game/mouse", json!({"input": "wheel", "x": 0, "y": y}));
        frames(app, 4);
    };
    // Measured again: the layout may have moved since (the hint's length changed).
    let image = image_rect(&mut app).unwrap();
    let barrel = image.min + Vec2::new(110.0 / width as f32, 130.0 / height as f32) * image.size();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": barrel.x, "y": barrel.y}),
    );
    frames(&mut app, 2);
    ctrl(&mut app, true);
    // Four notches: far enough in that the image can move to keep the point (at a shallow
    // zoom the image's edge stops it — it never shows past its edge).
    wheel(&mut app, 4.0);
    ctrl(&mut app, false);
    frames(&mut app, 2);
    let zoomed = image_rect(&mut app).unwrap();
    assert!(
        (zoomed.width() / image.width() - 1.25f32.powi(4)).abs() < 0.01,
        "four notches of 1.25: {image:?} → {zoomed:?}"
    );
    let under = (barrel - zoomed.min) / zoomed.size() * Vec2::new(width as f32, height as f32);
    assert!(
        under.distance(Vec2::new(110.0, 130.0)) < 1.5,
        "the point under the pointer stays: {under}"
    );
    assert_eq!(
        state(&mut app)["bar"]["zoom"],
        json!("244"),
        "the zoom shows in the bar"
    );
    press_at(&mut app, barrel.x, barrel.y);
    assert_eq!(state(&mut app)["picked"], json!(["barrel"]));
    frames(&mut app, 3);
    // Zoomed, the outline is drawn at the image's size on screen, so it keeps its width
    // (review_0003 C04), and the capture's pixels are sampled nearest past 2× (F03).
    {
        let world = app.world_mut();
        let (capture, node, shown) = world
            .query_filtered::<(Entity, &ImageNode, &ComputedNode), With<super::runs::CaptureImage>>(
            )
            .single(world)
            .map(|(entity, node, computed)| (entity, node.image.clone(), computed.size()))
            .unwrap();
        let mut outlines =
            world.query_filtered::<(&ImageNode, &ChildOf), Without<super::runs::CaptureImage>>();
        let outline = outlines
            .iter(world)
            .find(|(_, parent)| parent.parent() == capture)
            .map(|(node, _)| node.image.clone())
            .unwrap();
        let assets = world.resource::<Assets<Image>>();
        let outline_width = assets.get(&outline).unwrap().width() as f32;
        assert!(
            (outline_width - shown.x).abs() <= 2.0,
            "{outline_width} for {shown}"
        );
        let image = assets.get(&node).unwrap();
        assert!(
            shown.x >= 2.0 * image.width() as f32,
            "{shown} for {}",
            image.width()
        );
        assert!(
            matches!(image.sampler, bevy::image::ImageSampler::Descriptor(_)),
            "nearest past 2×"
        );
    }
    // Zoomed, the wheel alone moves it.
    wheel(&mut app, -1.0);
    let moved = image_rect(&mut app).unwrap();
    assert!(moved.min.y < zoomed.min.y, "{zoomed:?} → {moved:?}");
    assert_eq!(moved.width(), zoomed.width());
    // Ctrl+0 fits it again.
    ctrl(&mut app, true);
    press_key(&mut app, "Digit0");
    ctrl(&mut app, false);
    frames(&mut app, 2);
    let fitted = image_rect(&mut app).unwrap();
    assert!(
        (fitted.width() - image.width()).abs() < 0.5
            && fitted.center().distance(image.center()) < 0.5,
        "{image:?} → {fitted:?}"
    );
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// A build with the physics view, in a game without avian3d: Capture takes the other views
/// and says why there is no physics one.
#[cfg(physics_view)]
#[test]
fn capture_says_why_there_is_no_physics_view() {
    let mut world = World::new();
    let (views, skipped) = super::capture_views(&mut world);
    assert!(!views.contains(&"physics"), "{views:?}");
    // Nor an ids one: no PbrPlugin, no 3D camera.
    #[cfg(feature = "render_debug")]
    assert!(
        !views.contains(&"ids")
            && skipped
                .as_deref()
                .is_some_and(|why| why.contains("no ids view")),
        "{views:?} {skipped:?}"
    );
    assert!(
        skipped
            .as_deref()
            .is_some_and(|why| why.contains("PhysicsDebugPlugin")),
        "{skipped:?}"
    );
}

/// A left click on the game at `(x, y)` (physical pixels).
/// The right button pressed at `from`, moved to `to` in steps, released there.
fn right_drag(app: &mut App, from: Vec2, to: Vec2) {
    call(
        app,
        "game/mouse",
        json!({"input": "move_to", "x": from.x, "y": from.y}),
    );
    frames(app, 2);
    let button = |app: &mut App, pressed: bool| {
        call(
            app,
            "game/mouse",
            json!({"input": "button", "button": "Right", "pressed": pressed}),
        );
        frames(app, 2);
    };
    button(app, true);
    for step in 1..=4 {
        let at = from.lerp(to, step as f32 / 4.0);
        call(
            app,
            "game/mouse",
            json!({"input": "move_to", "x": at.x, "y": at.y}),
        );
        frames(app, 2);
    }
    button(app, false);
}

fn press_at(app: &mut App, x: f32, y: f32) {
    call(
        app,
        "game/mouse",
        json!({"input": "move_to", "x": x, "y": y}),
    );
    frames(app, 2);
    for pressed in [true, false] {
        call(
            app,
            "game/mouse",
            json!({"input": "button", "button": "Left", "pressed": pressed}),
        );
        frames(app, 2);
    }
}

/// The panels fit any window: the Runs view beside the controls when 480 px (× scale) fit
/// there, up to 720; over them, the whole width, when not; the controls never wider than the
/// window less its margins.
#[test]
fn the_panels_fit_the_window() {
    use super::{PanelLayout, panel_layout};
    let layout = |w: f32, h: f32, scale: f32| panel_layout(Vec2::new(w, h), scale);
    // Wide: 720 beside the 400 controls.
    assert_eq!(
        layout(1920.0, 1080.0, 1.0),
        PanelLayout {
            controls_width: 400.0,
            controls_max_height: 1056.0,
            runs_right: 424.0,
            runs_max_width: 720.0
        }
    );
    // 1024: 576 fit beside — the view narrows rather than covering the controls.
    assert_eq!(
        layout(1024.0, 768.0, 1.0),
        PanelLayout {
            controls_width: 400.0,
            controls_max_height: 744.0,
            runs_right: 424.0,
            runs_max_width: 588.0
        }
    );
    // 800: not enough beside, so the whole width.
    assert_eq!(
        layout(800.0, 600.0, 1.0),
        PanelLayout {
            controls_width: 400.0,
            controls_max_height: 576.0,
            runs_right: 12.0,
            runs_max_width: 776.0
        }
    );
    // Scale 2 in 640: the controls shrink to the window.
    assert_eq!(
        layout(640.0, 480.0, 2.0),
        PanelLayout {
            controls_width: 592.0,
            controls_max_height: 432.0,
            runs_right: 24.0,
            runs_max_width: 592.0
        }
    );
    // 1920 at scale 2: 800 controls, 1048 beside, the view at 1440 at most.
    let wide2 = layout(1920.0, 1080.0, 2.0);
    assert_eq!(
        (wide2.controls_width, wide2.runs_max_width),
        (800.0, 1048.0)
    );
    // Degenerate: nothing negative.
    let tiny = layout(10.0, 10.0, 4.0);
    assert!(
        tiny.controls_width >= 0.0 && tiny.runs_max_width >= 0.0,
        "{tiny:?}"
    );
}

/// Every node of a panel (its root and everything under it), in physical pixels.
fn panel_rects(app: &mut App, root: Entity) -> (Rect, Vec<(Entity, Rect)>) {
    let world = app.world_mut();
    let rect = |world: &World, entity: Entity| {
        let node = world.get::<ComputedNode>(entity)?;
        let transform = world.get::<bevy::ui::UiGlobalTransform>(entity)?;
        (node.size() != Vec2::ZERO)
            .then(|| Rect::from_center_size(transform.translation, node.size()))
    };
    let root_rect = rect(world, root).expect("the panel is laid out");
    let mut inside = Vec::new();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter());
        }
        if entity != root
            && let Some(rect) = rect(world, entity)
        {
            inside.push((entity, rect));
        }
    }
    (root_rect, inside)
}

/// At sizes from 640 × 480 to 3840 × 2160, portrait too, and overlay scales 1 to 3: every
/// panel is inside the window, nothing in a panel is wider than the panel (a long card line
/// once widened the runs list over its scrollbar), and the Runs view is beside the controls
/// or over them — never half over them (it was, in every window under ~1150 px).
#[test]
fn the_overlay_fits_every_window() {
    let base = crate::brp::tests::test_run_dir();
    // Twelve finished runs, each with a capture, in a folder of the case's own (a case's run
    // would be the next case's newest finished one).
    let fake_runs = |runs_dir: &std::path::Path| {
        for n in 0..12u64 {
            let dir = runs_dir.join(format!("{}-15710", 1000 + n));
            std::fs::create_dir_all(dir.join("captures")).unwrap();
            let summary = json!({"notes": 12, "note_lines": [], "captures": 30, "annotations": 0,
                             "recorded": true, "log": {"warnings": 4, "errors": 17}});
            std::fs::write(
                dir.join("run.json"),
                json!({"started_unix_ms": 1000 + n, "ended_unix_ms": 99_000 + n, "exit": "error 3",
                   "app_name": "a_game_with_a_rather_long_name", "summary": summary})
                .to_string(),
            )
            .unwrap();
            std::fs::write(runs_dir.join(format!("{}-15710.tar.zst", 1000 + n)), "").unwrap();
            // Two, so the modal has its Previous and Next.
            for stem in [
                "1500-a_capture_label_long_enough_to_wrap",
                "1501-human-plain",
            ] {
                image::RgbaImage::from_pixel(640, 360, image::Rgba([10, 200, 10, 255]))
                    .save(dir.join(format!("captures/{stem}.png")))
                    .unwrap();
                std::fs::write(dir.join(format!("captures/{stem}.json")), "{}").unwrap();
            }
        }
    };

    for (size, scale) in [
        (UVec2::new(640, 480), 1.0),
        (UVec2::new(640, 480), 2.0),
        (UVec2::new(800, 600), 1.0),
        (UVec2::new(1024, 768), 1.0),
        (UVec2::new(1024, 768), 2.0),
        (UVec2::new(1366, 768), 1.0),
        (UVec2::new(1920, 1080), 1.0),
        (UVec2::new(1920, 1080), 2.0),
        (UVec2::new(3840, 2160), 3.0),
        (UVec2::new(720, 1280), 1.0),
        (UVec2::new(720, 1280), 2.0),
    ] {
        let case = format!("{}x{}@{scale}", size.x, size.y);
        let runs_dir = base.join(&case).join("runs");
        fake_runs(&runs_dir);
        let mut app = crate::brp::tests::no_render_app_with(|config| {
            config.offscreen = crate::OffscreenMode::Owned(size);
            config.run_dir = Some(runs_dir.join("9999999999999-1"));
            config.overlay_scale = scale;
        });
        app.register_asset_loader(bevy::image::ImageLoader::new(
            bevy::image::CompressedImageFormats::NONE,
        ));
        frames(&mut app, 3);
        press_key(&mut app, "F4");
        until(&mut app, "the Runs button", |app| {
            element_center(app, "runs").is_some()
        });
        click(&mut app, "runs");
        until(&mut app, "the runs listed", |app| {
            element_center(app, "run-1").is_some()
        });
        // Selected by its action: in the smallest windows the second card is half out of
        // the list.
        super::runs::act(app.world_mut(), super::runs::RunsAction::Select(1));
        frames(&mut app, 5);

        let window = Rect::from_corners(Vec2::ZERO, size.as_vec2());
        let roots = |app: &mut App, find: fn(EntityRef) -> bool| -> Vec<Entity> {
            let world = app.world_mut();
            world
                .query::<EntityRef>()
                .iter(world)
                .filter(|entity| find(*entity))
                .map(|entity| entity.id())
                .collect()
        };
        let controls = roots(&mut app, |e| e.contains::<super::ControlsColumn>())[0];
        let runs = roots(&mut app, |e| e.contains::<super::runs::RunsRoot>())[0];
        // The modal, opened and laid out (its context is rendered once the capture's size
        // is known).
        super::runs::act(app.world_mut(), super::runs::RunsAction::Open(0));
        until(
            &mut app,
            &format!("{case}: the modal close button"),
            |app| element_center(app, "capture-close").is_some(),
        );
        frames(&mut app, 3);
        let modal = roots(&mut app, |e| e.contains::<super::runs::CaptureModal>())[0];
        for (name, root) in [("controls", controls), ("runs", runs), ("modal", modal)] {
            let (panel, inside) = panel_rects(&mut app, root);
            assert!(
                window.contains(panel.min) && window.contains(panel.max),
                "{case}: the {name} panel {panel:?} leaves the window"
            );
            for (entity, rect) in inside {
                assert!(
                    rect.min.x >= panel.min.x - 1.0 && rect.max.x <= panel.max.x + 1.0,
                    "{case}: {entity} {rect:?} sticks out of the {name} panel {panel:?}"
                );
            }
            // No text squeezed away (a zero-size node isn't in `inside`). A `min-width: 0`
            // bar state shrank to nothing in a live 640 × 480 window; this app's text
            // measures differently and kept it, so that case is checked live only.
            let world = app.world_mut();
            let mut texts = world.query::<(Entity, &Text, &ComputedNode)>();
            let squeezed: Vec<_> = texts
                .iter(world)
                .filter(|(entity, text, node)| {
                    !text.0.trim().is_empty()
                        && node.size().x < 8.0
                        && is_under(world, *entity, root)
                })
                .map(|(entity, text, node)| (entity, text.0.clone(), node.size()))
                .collect();
            assert!(
                squeezed.is_empty(),
                "{case}: text squeezed in {name}: {squeezed:?}"
            );
        }
        let (controls_rect, _) = panel_rects(&mut app, controls);
        let (runs_rect, _) = panel_rects(&mut app, runs);
        let beside = runs_rect.max.x <= controls_rect.min.x;
        let over = runs_rect.min.x <= controls_rect.min.x && runs_rect.max.x >= controls_rect.max.x;
        assert!(
            beside || over,
            "{case}: the Runs view {runs_rect:?} half over the controls {controls_rect:?}"
        );
    }
    let _ = std::fs::remove_dir_all(base);
}

/// A template string without the break opportunities `runs::breakable` adds.
fn plain(value: &Value) -> String {
    value.as_str().unwrap_or_default().replace('\u{200B}', "")
}

/// Paths and long words get break opportunities, and a short one is left alone.
#[test]
fn long_words_get_break_opportunities() {
    use super::runs::breakable;
    assert_eq!(breakable("2 notes"), "2 notes");
    assert_eq!(breakable("Packed: x."), "Packed: x.");
    assert_eq!(breakable("/tmp/a"), "/\u{200B}tmp/\u{200B}a");
    let long =
        breakable("https://example.com/a_very_long_unbroken_segment_xxxxxxxxxxxxxxxxxxxxxxxxxx");
    for word in long.split(['\u{200B}', ' ']) {
        assert!(word.chars().count() <= 16, "{word:?} in {long:?}");
    }
    assert_eq!(
        long.replace('\u{200B}', ""),
        "https://example.com/a_very_long_unbroken_segment_xxxxxxxxxxxxxxxxxxxxxxxxxx"
    );
}

/// Whether `entity` is `root` or under it.
fn is_under(world: &World, entity: Entity, root: Entity) -> bool {
    let mut at = Some(entity);
    while let Some(e) = at {
        if e == root {
            return true;
        }
        at = world.get::<ChildOf>(e).map(ChildOf::parent);
    }
    false
}

/// What the game's `Update` systems read of the keyboard and the gamepads.
#[derive(Resource, Default)]
struct GameInput {
    keys: Vec<String>,
    pads: usize,
}

fn game_reads_input(
    keys: Res<ButtonInput<bevy::input::keyboard::Key>>,
    pads: Query<&Gamepad>,
    mut saw: ResMut<GameInput>,
) {
    saw.keys
        .extend(keys.get_just_pressed().map(|key| format!("{key:?}")));
    saw.pads += pads
        .iter()
        .map(|pad| pad.get_just_pressed().count())
        .sum::<usize>();
}

/// review_0003 C01 and C02: the overlay leaves the game's `RemSize` as the game set it, and
/// while it is open the game reads no logical key and no gamepad button.
#[test]
fn the_overlay_leaves_the_games_rem_size_and_input_alone() {
    let mut app = app();
    app.init_resource::<GameInput>()
        .add_systems(Update, game_reads_input);
    app.insert_resource(bevy::text::RemSize(20.0));
    frames(&mut app, 2);
    let typed = |app: &mut App| {
        call(
            app,
            "game/keyboard",
            json!({"key": "KeyQ", "pressed": true}),
        );
        frames(app, 2);
        call(
            app,
            "game/keyboard",
            json!({"key": "KeyQ", "pressed": false}),
        );
        call(
            app,
            "game/gamepad",
            json!({"input": "button", "button": "Start", "pressed": true}),
        );
        frames(app, 2);
        call(
            app,
            "game/gamepad",
            json!({"input": "button", "button": "Start", "pressed": false}),
        );
        frames(app, 2);
    };
    // Closed: the game reads both.
    typed(&mut app);
    {
        let saw = app.world().resource::<GameInput>();
        assert!(
            saw.keys.iter().any(|key| key.contains('q')),
            "{:?}",
            saw.keys
        );
        assert!(saw.pads > 0, "the pad's press");
    }
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "capture").is_some()
    });
    *app.world_mut().resource_mut::<GameInput>() = GameInput::default();
    typed(&mut app);
    // A Display change rebuilds the overlay at another root size.
    click(&mut app, "display");
    until(&mut app, "the Display section", |app| {
        element_center(app, "display-text-more").is_some()
    });
    click(&mut app, "display-text-more");
    frames(&mut app, 10);
    let saw = app.world().resource::<GameInput>();
    assert_eq!(saw.keys, Vec::<String>::new(), "no logical key while open");
    assert_eq!(saw.pads, 0, "no gamepad button while open");
    assert_eq!(
        app.world().resource::<bevy::text::RemSize>().0,
        20.0,
        "the game's RemSize, with the overlay open and resized"
    );
    press_key(&mut app, "F4");
    frames(&mut app, 5);
    assert_eq!(app.world().resource::<bevy::text::RemSize>().0, 20.0);
}

/// review_0003 C05/F03: a capture wider than the window is decoded at the window's width, and
/// again at its own once zoomed past that.
#[test]
fn a_zoomed_capture_is_decoded_at_its_own_size() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    let old = runs.join("1000-15710");
    std::fs::create_dir_all(old.join("captures")).unwrap();
    std::fs::write(
        old.join("run.json"),
        json!({"app_name": "quest", "started_unix_ms": 1000, "ended_unix_ms": 61_000,
               "frames": 3600, "exit": "success"})
        .to_string(),
    )
    .unwrap();
    let (width, height) = (3000u32, 1000u32);
    image::RgbaImage::from_pixel(width, height, image::Rgba([10, 200, 10, 255]))
        .save(old.join("captures/1500-gate.png"))
        .unwrap();
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    until(&mut app, "the run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    click(&mut app, "run-1");
    until(&mut app, "the thumbnail", |app| {
        element_center(app, "thumb-0").is_some()
    });
    click(&mut app, "thumb-0");
    let decoded = |app: &mut App| -> Option<u32> {
        let world = app.world_mut();
        let handle = world
            .query_filtered::<&ImageNode, With<super::runs::CaptureImage>>()
            .iter(world)
            .next()?
            .image
            .clone();
        world
            .resource::<Assets<Image>>()
            .get(&handle)
            .map(Image::width)
    };
    until(&mut app, "the capture in the modal", |app| {
        decoded(app).is_some() && element_center(app, "capture-close").is_some()
    });
    let first = decoded(&mut app).unwrap();
    assert!(first < width, "decoded at the window's width: {first}");
    // Ctrl+wheel over the capture, six notches in.
    let middle = {
        let world = app.world_mut();
        let mut images =
            world.query_filtered::<&bevy::ui::UiGlobalTransform, With<super::runs::CaptureImage>>();
        images.single(world).unwrap().translation
    };
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": middle.x, "y": middle.y}),
    );
    frames(&mut app, 2);
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ControlLeft", "pressed": true}),
    );
    frames(&mut app, 2);
    call(
        &mut app,
        "game/mouse",
        json!({"input": "wheel", "x": 0, "y": 6.0}),
    );
    frames(&mut app, 4);
    call(
        &mut app,
        "game/keyboard",
        json!({"key": "ControlLeft", "pressed": false}),
    );
    until(&mut app, "decoded at its own size", |app| {
        decoded(app) == Some(width)
    });
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// A / D go from Capture to Capture and keep the view shown (a depth view's step goes to the
/// next depth view), and the image shown stays until the next is decoded: no empty frame.
/// R shows a depth view raw (and back), keeping where it is.
#[test]
fn a_and_d_step_through_captures_keeping_the_view() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    let old = runs.join("1000-15710");
    std::fs::create_dir_all(old.join("captures")).unwrap();
    std::fs::write(
        old.join("run.json"),
        json!({"app_name": "quest", "started_unix_ms": 1000, "ended_unix_ms": 61_000,
               "frames": 3600, "exit": "success"})
        .to_string(),
    )
    .unwrap();
    for stem in [
        "1797685578561-human-plain",
        "1797685578579-human-depth",
        "1797685580719-human-plain",
        "1797685580737-human-depth",
        "1797685758296-human-plain",
        "1797685758308-human-depth",
    ] {
        image::RgbaImage::from_pixel(64, 36, image::Rgba([10, 200, 10, 255]))
            .save(old.join(format!("captures/{stem}.png")))
            .unwrap();
    }
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    until(&mut app, "the run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    click(&mut app, "run-1");
    until(&mut app, "the thumbnail", |app| {
        element_center(app, "thumb-0").is_some()
    });
    click(&mut app, "thumb-0");
    let bar = |app: &mut App| super::runs::modal_state(app.world_mut()).unwrap()["bar"].clone();
    until(&mut app, "the first capture decoded", |app| {
        element_center(app, "capture-close").is_some()
            && super::runs::modal_state(app.world_mut())
                .is_some_and(|state| state["bar"]["loading"] == json!(false))
    });
    let step = |app: &mut App, key: &str| -> String {
        press_key(app, key);
        // The previous image stays on screen until the next one replaces it.
        let world = app.world_mut();
        let images = world
            .query_filtered::<(), With<super::runs::CaptureImage>>()
            .iter(world)
            .count();
        assert_eq!(images, 1, "an image is always shown");
        until(app, "the next capture decoded", |app| {
            super::runs::modal_state(app.world_mut())
                .is_some_and(|state| state["bar"]["loading"] == json!(false))
        });
        let b = bar(app);
        format!("{} {}", plain(&b["label"]), b["position"])
    };
    assert_eq!(step(&mut app, "KeyD"), "13:06:20 · plain 2");
    assert_eq!(step(&mut app, "KeyD"), "13:09:18 · plain 3");
    assert_eq!(
        step(&mut app, "KeyD"),
        "13:06:18 · plain 1",
        "round to the first"
    );
    click(&mut app, "view-depth");
    until(&mut app, "the depth view", |app| {
        plain(&bar(app)["label"]).ends_with("depth")
    });
    assert_eq!(
        step(&mut app, "KeyA"),
        "13:09:18 · depth 3",
        "the depth view kept"
    );
    assert_eq!(step(&mut app, "KeyD"), "13:06:18 · depth 1");
    // The arrows don't step any more (A / D do: the left hand's).
    press_key(&mut app, "ArrowRight");
    frames(&mut app, 3);
    assert_eq!(bar(&mut app)["position"], json!(1));
    // A depth view is contrast-stretched for showing; R (or its button) shows it raw.
    assert!(element_center(&mut app, "depth-raw").is_some());
    assert_eq!(bar(&mut app)["raw_depth"], json!(false));
    press_key(&mut app, "KeyR");
    until(&mut app, "raw depth", |app| {
        bar(app)["raw_depth"] == json!(true) && bar(app)["loading"] == json!(false)
    });
    assert_eq!(plain(&bar(&mut app)["label"]), "13:06:18 · depth");
    click(&mut app, "depth-raw");
    until(&mut app, "stretched again", |app| {
        bar(app)["raw_depth"] == json!(false)
    });
    // While the next capture decodes, the bar shows the last one — no "loading" text, no label
    // changing ahead of the image — and changes with it (the layout jumped on every step).
    let before = super::runs::shown_label(app.world_mut()).unwrap();
    super::runs::pretend_decoding(app.world_mut(), 2);
    frames(&mut app, 3);
    assert_eq!(super::runs::shown_label(app.world_mut()).unwrap(), before);
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// The outliner scrolls in a pane of its own, 30% of the side panel at most, so the
/// notes below stay in reach; a new selection's row scrolls into view.
#[test]
fn a_long_hierarchy_scrolls_in_its_own_pane() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    let old = runs.join("1000-15710");
    std::fs::create_dir_all(old.join("captures")).unwrap();
    std::fs::write(
        old.join("run.json"),
        json!({"app_name": "quest", "started_unix_ms": 1000, "ended_unix_ms": 61_000,
               "frames": 3600, "exit": "success"})
        .to_string(),
    )
    .unwrap();
    image::RgbaImage::from_pixel(640, 360, image::Rgba([10, 200, 10, 255]))
        .save(old.join("captures/1500-gate.png"))
        .unwrap();
    let bits = |index: u32| Entity::from_raw_u32(index).unwrap().to_bits();
    let hierarchy: serde_json::Map<String, Value> = (1..=80)
        .map(|i| {
            (
                bits(i).to_string(),
                json!({"children": [], "name": format!("crate_{i:02}")}),
            )
        })
        .collect();
    std::fs::write(
        old.join("captures/1500-gate.json"),
        json!({"hierarchy": hierarchy, "components": {}}).to_string(),
    )
    .unwrap();
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    until(&mut app, "the run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    click(&mut app, "run-1");
    until(&mut app, "the thumbnail", |app| {
        element_center(app, "thumb-0").is_some()
    });
    click(&mut app, "thumb-0");
    let rect = |app: &mut App, id: &str| -> Option<Rect> {
        let world = app.world_mut();
        let mut query =
            world.query::<(&HtmlElement, &bevy::ui::UiGlobalTransform, &ComputedNode)>();
        query
            .iter(world)
            .find(|(element, _, node)| {
                element.id.as_deref() == Some(id) && node.size() != Vec2::ZERO
            })
            .map(|(_, transform, node)| Rect::from_center_size(transform.translation, node.size()))
    };
    until(&mut app, "the outliner and the notes", |app| {
        rect(app, "capture-outline").is_some() && rect(app, "capture-notes").is_some()
    });
    frames(&mut app, 5);
    let outline = rect(&mut app, "capture-outline").unwrap();
    let notes = rect(&mut app, "capture-notes").unwrap();
    let rows = 80.0
        * rect(&mut app, &format!("outline-{}", bits(1)))
            .unwrap()
            .height();
    assert!(
        outline.height() < rows / 2.0,
        "the outliner scrolls rather than taking every row's height: {outline:?}"
    );
    assert!(
        notes.height() >= outline.height(),
        "the notes keep the larger share: {notes:?} vs {outline:?}"
    );
    assert!(notes.min.y >= outline.max.y, "the notes below the outliner");
    // Nothing picked: ↑ walks to the last row, which scrolls into view (and Enter picks it).
    let last = format!("outline-{}", bits(80));
    assert!(
        rect(&mut app, &last).unwrap().min.y > outline.max.y,
        "the last row starts out of view"
    );
    press_key(&mut app, "ArrowUp");
    until(&mut app, "the last row scrolled into view", |app| {
        let (Some(row), Some(outline)) = (rect(app, &last), rect(app, "capture-outline")) else {
            return false;
        };
        row.min.y >= outline.min.y - 0.5 && row.max.y <= outline.max.y + 0.5
    });
    press_key(&mut app, "Enter");
    frames(&mut app, 2);
    // The "nothing kept" hint for that pick wraps inside the notes at a large text scale: the
    // attribute it quotes, unbroken, ran under the scrollbar and off the panel.
    for _ in 0..6 {
        crate::overlay::display::run(
            app.world_mut(),
            crate::overlay::display::DisplayAction::Text(1),
        );
    }
    until(&mut app, "the hint at the large text scale", |app| {
        rect(app, "values-none").is_some()
    });
    frames(&mut app, 5);
    // The text as laid out, against its block's box (the box is the panel's width either way).
    let world = app.world_mut();
    let mut hints = world.query::<(&HtmlElement, &bevy::text::TextLayoutInfo, &ComputedNode)>();
    let (_, layout, node) = hints
        .iter(world)
        .find(|(element, ..)| element.id.as_deref() == Some("values-none"))
        .expect("the hint's text block");
    assert!(
        layout.size.x <= node.size().x + 1.0,
        "the hint's text fits its box: {} vs {}",
        layout.size.x,
        node.size().x
    );
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// The outliner's search: typed loosely, it finds by name, component type and value; the
/// matches list best first in their trees; ↑ ↓ walk only the matches, Enter picks the best,
/// ← → stay in the field, Esc leaves the field (a second Esc closes the modal).
#[test]
fn the_outliner_searches_names_components_and_values() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    let old = runs.join("1000-15710");
    std::fs::create_dir_all(old.join("captures")).unwrap();
    std::fs::write(
        old.join("run.json"),
        json!({"app_name": "quest", "started_unix_ms": 1000, "ended_unix_ms": 61_000,
               "frames": 3600, "exit": "success"})
        .to_string(),
    )
    .unwrap();
    image::RgbaImage::from_pixel(640, 360, image::Rgba([10, 200, 10, 255]))
        .save(old.join("captures/1500-gate.png"))
        .unwrap();
    let bits = |index: u32| Entity::from_raw_u32(index).unwrap().to_bits();
    let (camera, goblin, mesh, goblin2, chest) = (bits(1), bits(2), bits(3), bits(4), bits(5));
    std::fs::write(
        old.join("captures/1500-gate.json"),
        json!({
            "hierarchy": {
                camera.to_string(): {"children": [], "kind": "camera",
                    "components": ["Camera", "Camera3d", "Transform"]},
                goblin.to_string(): {"children": [mesh], "name": "goblin_1",
                    "components": ["Goblin", "Name"]},
                mesh.to_string(): {"parent": goblin, "children": [], "kind": "mesh",
                    "components": ["Mesh3d"]},
                goblin2.to_string(): {"children": [], "name": "goblin_2",
                    "components": ["Goblin", "Name"]},
                chest.to_string(): {"children": [], "name": "chest",
                    "components": ["Chest", "Name"]},
            },
            "components": {
                goblin.to_string(): {"ancestors": [], "values": {"Goblin":
                    {"chasing": false, "speed": 1.2000000476837158}}},
                goblin2.to_string(): {"ancestors": [], "values": {"Goblin":
                    {"chasing": true, "speed": 2.5}}},
            },
        })
        .to_string(),
    )
    .unwrap();
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the Runs button", |app| {
        element_center(app, "runs").is_some()
    });
    click(&mut app, "runs");
    until(&mut app, "the run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    click(&mut app, "run-1");
    until(&mut app, "the thumbnail", |app| {
        element_center(app, "thumb-0").is_some()
    });
    click(&mut app, "thumb-0");
    let state = |app: &mut App| super::runs::modal_state(app.world_mut()).unwrap();
    let rows = |app: &mut App| -> Vec<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| plain(&row["label"]))
            .collect()
    };
    until(&mut app, "the filter field", |app| {
        element_center(app, "outline-filter").is_some()
    });
    assert_eq!(rows(&mut app).len(), 4, "every tree: {:?}", rows(&mut app));
    // Several picks show in the outliner, and Shift+click on a row adds (or removes) one.
    let selected = |app: &mut App| -> Vec<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["selected"] == json!(true))
            .map(|row| plain(&row["label"]))
            .collect()
    };
    let row_ids = |app: &mut App| -> Vec<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| format!("outline-{}", row["id"].as_str().unwrap_or("")))
            .collect()
    };
    let ids = row_ids(&mut app);
    let labels = rows(&mut app);
    click(&mut app, &ids[0]);
    frames(&mut app, 2);
    assert_eq!(selected(&mut app), [labels[0].clone()]);
    let shift = |app: &mut App, held: bool| {
        call(
            app,
            "game/keyboard",
            json!({"key": "ShiftLeft", "pressed": held}),
        );
        frames(app, 1);
    };
    // The rows may have moved (the pick's tree opened): found again by label.
    let id_of = |app: &mut App, label: &str| {
        let at = rows(app).iter().position(|l| l == label).unwrap();
        row_ids(app)[at].clone()
    };
    let second = id_of(&mut app, &labels[3]);
    shift(&mut app, true);
    click(&mut app, &second);
    shift(&mut app, false);
    frames(&mut app, 2);
    assert_eq!(
        selected(&mut app),
        [labels[0].clone(), labels[3].clone()],
        "Shift+click adds"
    );
    assert_eq!(state(&mut app)["picked"].as_array().unwrap().len(), 2);
    let first = id_of(&mut app, &labels[0]);
    shift(&mut app, true);
    click(&mut app, &first);
    shift(&mut app, false);
    frames(&mut app, 2);
    assert_eq!(selected(&mut app), [labels[3].clone()], "and removes");
    // / focuses the search field.
    press_key(&mut app, "Slash");
    frames(&mut app, 2);
    assert_eq!(
        app.world()
            .resource::<bevy::input_focus::InputFocus>()
            .get()
            .and_then(|entity| app.world().get::<HtmlElement>(entity))
            .and_then(|element| element.id.clone())
            .as_deref(),
        Some("outline-filter"),
        "/ focuses the search"
    );
    let search = |app: &mut App, text: &str| {
        for _ in 0..12 {
            press_key(app, "Backspace");
        }
        call(app, "game/type", json!({"text": text}));
        frames(app, 3);
    };
    // Loosely spelled: goblin_2 first.
    search(&mut app, "gob2");
    assert_eq!(rows(&mut app).first().map(String::as_str), Some("goblin_2"));
    assert_eq!(
        state(&mut app)["note"]["outliner"]["filtering"],
        json!(true)
    );
    // By component type, case ignored.
    search(&mut app, "Camera3D");
    assert_eq!(rows(&mut app), ["camera 1v0"]);
    let focused = |app: &mut App| {
        app.world()
            .resource::<bevy::input_focus::InputFocus>()
            .get()
            .and_then(|entity| app.world().get::<HtmlElement>(entity))
            .and_then(|element| element.id.clone())
    };
    // Enter, no row walked to: the best match, alone, and the field lets go.
    press_key(&mut app, "Enter");
    frames(&mut app, 2);
    assert_eq!(
        state(&mut app)["picked"],
        json!(["camera 1v0"]),
        "Enter picks it"
    );
    assert_eq!(focused(&mut app), None, "Enter leaves the search");
    // By value; ↑ ↓ walk the matches only, not the ancestors around them: a cursor, which
    // Enter picks alone.
    press_key(&mut app, "Slash");
    frames(&mut app, 2);
    search(&mut app, "chasing=true");
    assert_eq!(rows(&mut app), ["goblin_2"]);
    search(&mut app, "goblin");
    assert_eq!(rows(&mut app).len(), 3, "{:?}", rows(&mut app));
    let cursor = |app: &mut App| -> Option<String> {
        state(app)["note"]["outliner"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["cursor"] == json!(true))
            .map(|row| plain(&row["label"]))
    };
    press_key(&mut app, "ArrowDown");
    frames(&mut app, 2);
    let first = cursor(&mut app).expect("↓ walks to a row");
    press_key(&mut app, "ArrowDown");
    frames(&mut app, 2);
    let second = cursor(&mut app).expect("and on");
    assert_ne!(second, first, "↓ to the next match");
    assert_eq!(
        state(&mut app)["picked"],
        json!(["camera 1v0"]),
        "walking picks nothing"
    );
    press_key(&mut app, "Enter");
    frames(&mut app, 2);
    assert_eq!(
        state(&mut app)["picked"],
        json!([second.clone()]),
        "Enter: alone"
    );
    assert_eq!(focused(&mut app), None, "and the field lets go");
    // Shift+Enter adds the row walked to, and removes it again.
    press_key(&mut app, "ArrowUp");
    frames(&mut app, 2);
    assert_eq!(cursor(&mut app).as_deref(), Some(first.as_str()));
    shift(&mut app, true);
    press_key(&mut app, "Enter");
    frames(&mut app, 2);
    assert_eq!(
        state(&mut app)["picked"],
        json!([second.clone(), first.clone()]),
        "Shift+Enter adds"
    );
    press_key(&mut app, "Enter");
    shift(&mut app, false);
    frames(&mut app, 2);
    assert_eq!(state(&mut app)["picked"], json!([second]), "and removes");
    press_key(&mut app, "Slash");
    frames(&mut app, 2);
    // ← → and the letters (A / D, C, R) stay in the field: the capture shown doesn't change,
    // no caption box opens, the modal stays.
    press_key(&mut app, "ArrowLeft");
    for key in ["KeyA", "KeyD", "KeyC", "KeyR"] {
        press_key(&mut app, key);
    }
    frames(&mut app, 2);
    assert!(element_center(&mut app, "rename-field").is_none());
    frames(&mut app, 2);
    assert_eq!(
        state(&mut app)["note"]["outliner"]["filtering"],
        json!(true)
    );
    // Nothing found: the field stays to edit.
    search(&mut app, "zzqx");
    assert!(rows(&mut app).is_empty());
    assert!(element_center(&mut app, "outline-filter").is_some());
    // Esc leaves the field and keeps the modal; a second one closes it.
    press_key(&mut app, "Escape");
    frames(&mut app, 3);
    assert!(
        super::runs::modal_state(app.world_mut()).is_some(),
        "Esc left the field only"
    );
    press_key(&mut app, "Escape");
    frames(&mut app, 3);
    assert!(
        super::runs::modal_state(app.world_mut()).is_none(),
        "the second Esc closes"
    );
    let _ = std::fs::remove_dir_all(runs.parent().unwrap());
}

/// A line the overlay shows while closed is hidden from the start when it appears during a
/// capture (it showed in the quick capture's plain view), and back once the capture is done.
#[test]
fn the_notice_stays_out_of_captures() {
    let mut app = app();
    app.world_mut()
        .insert_resource(super::CaptureInFlight::for_test());
    app.world_mut().resource_mut::<Overlay>().toast = Some(("a line".to_owned(), None));
    let visibility = |app: &mut App| {
        let world = app.world_mut();
        world
            .query_filtered::<&Visibility, With<super::Notice>>()
            .iter(world)
            .next()
            .copied()
    };
    for _ in 0..3 {
        app.update();
        assert_ne!(
            visibility(&mut app),
            Some(Visibility::Inherited),
            "never shown while the capture is in flight"
        );
    }
    assert_eq!(visibility(&mut app), Some(Visibility::Hidden));
    app.world_mut().remove_resource::<super::CaptureInFlight>();
    frames(&mut app, 2);
    assert_eq!(visibility(&mut app), Some(Visibility::Inherited));
}

/// Profiles the overlay in each of its states, over a runs folder the size of a person's
/// (120 runs of 6 captures): every harness system and bevy_markup's pipeline under hotpath,
/// and each state's mean frame time. A measurement, not a check:
/// `cargo test --release --lib --features playtest,hotpath -- --ignored --nocapture
/// profile_the_overlay` (add `hotpath-alloc` for allocations).
#[cfg(feature = "hotpath")]
#[test]
#[ignore = "a profile: run it by name"]
fn profile_the_overlay() {
    let runs = crate::brp::tests::test_run_dir().join("runs");
    for run in 0..120u64 {
        let dir = runs.join(format!("{}-1", 1_000_000 + run * 1000));
        std::fs::create_dir_all(dir.join("captures")).unwrap();
        std::fs::write(
            dir.join("run.json"),
            json!({"app_name": "quest", "started_unix_ms": 1_000_000 + run * 1000,
                   "ended_unix_ms": 1_060_000 + run * 1000, "frames": 3600, "exit": "success"})
            .to_string(),
        )
        .unwrap();
        for capture in 0..3u64 {
            for view in ["plain", "depth"] {
                image::RgbaImage::from_pixel(320, 180, image::Rgba([10, 200, 10, 255]))
                    .save(dir.join(format!(
                        "captures/{}-human-{view}.png",
                        1_797_685_578_561 + run * 10_000 + capture * 100
                    )))
                    .unwrap();
            }
        }
    }
    let guard = hotpath::HotpathGuardBuilder::new("profile_the_overlay")
        .functions_limit(40)
        .build();
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.run_dir = Some(runs.join("9999999999999-1"));
    });
    app.register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    // Frames in which the Runs view's state changed: each rebuilds its template's value.
    #[derive(Resource, Default)]
    struct ViewChanges(u32);
    app.init_resource::<ViewChanges>().add_systems(
        Last,
        |view: Option<Res<super::runs::RunsView>>, mut changes: ResMut<ViewChanges>| {
            // `--features bevy/track_location` and `view.changed_by()` name the writer.
            if view.is_some_and(|view| view.is_changed()) {
                changes.0 += 1;
            }
        },
    );
    let measure = |app: &mut App, what: &str| {
        app.world_mut().resource_mut::<ViewChanges>().0 = 0;
        let started = std::time::Instant::now();
        for _ in 0..120 {
            app.update();
        }
        eprintln!(
            "{what}: {:?} a frame, the Runs view changed in {} of 120",
            started.elapsed() / 120,
            app.world().resource::<ViewChanges>().0
        );
    };
    frames(&mut app, 3);
    measure(&mut app, "closed");
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "runs").is_some()
    });
    measure(&mut app, "controls");
    click(&mut app, "runs");
    until(&mut app, "a run's row", |app| {
        element_center(app, "run-1").is_some()
    });
    click(&mut app, "run-1");
    until(&mut app, "its thumbnails", |app| {
        element_center(app, "thumb-0").is_some()
    });
    measure(&mut app, "runs view");
    click(&mut app, "thumb-0");
    until(&mut app, "the capture", |app| {
        element_center(app, "capture-close").is_some()
            && super::runs::modal_state(app.world_mut())
                .is_some_and(|state| state["bar"]["loading"] == json!(false))
    });
    measure(&mut app, "capture");
    click(&mut app, "capture-write");
    focus_editor(&mut app);
    measure(&mut app, "editor");
    drop(app);
    drop(guard);
    let _ = std::fs::remove_dir_all(runs);
}

/// A stick held and a finger down when the overlay opens are let go — by real events, so the
/// recording has them and a replay sees the game let go too, frame for frame.
#[test]
fn opening_lets_go_of_pads_and_fingers_in_the_recording() {
    use crate::record::{RecordAppExt, RecordMode};
    use bevy::input::touch::{TouchInput, TouchPhase};
    fn held(world: &mut World) -> (f32, usize) {
        let stick = world
            .query::<&Gamepad>()
            .iter(world)
            .map(|pad| pad.get(GamepadAxis::LeftStickX).unwrap_or(0.0))
            .sum();
        (stick, world.resource::<Touches>().iter().count())
    }
    fn game(mode: RecordMode) -> App {
        let mut app = crate::brp::tests::no_render_app_with(|config| config.record = mode);
        app.record_digest(|world| json!(format!("{:?}", held(world))));
        app
    }
    let dir = crate::brp::tests::test_run_dir().join("lets_go_session");
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = game(RecordMode::Record {
        dir: Some(dir.clone()),
    });
    frames(&mut app, 3);
    call(
        &mut app,
        "game/gamepad",
        json!({"input": "axis", "axis": "LeftStickX", "value": 0.8}),
    );
    app.world_mut().write_message(TouchInput {
        phase: TouchPhase::Started,
        position: Vec2::new(40.0, 30.0),
        window: Entity::PLACEHOLDER,
        force: None,
        id: 7,
    });
    frames(&mut app, 3);
    let before = held(app.world_mut());
    assert!(before.0 > 0.0 && before.1 == 1, "held: {before:?}");
    press_key(&mut app, "F4");
    until(&mut app, "the overlay opens", |app| {
        app.world().resource::<Overlay>().open
    });
    frames(&mut app, 3);
    assert_eq!(held(app.world_mut()), (0.0, 0), "the game holds nothing");
    press_key(&mut app, "F4");
    until(&mut app, "the overlay closes", |app| {
        !app.world().resource::<Overlay>().open
    });
    // Past the digest at frame 60, with the stick and the finger still where the person left
    // them: the game holds nothing until they move.
    frames(&mut app, 70);
    let after = held(app.world_mut());
    assert_eq!(after, (0.0, 0));
    drop(app);
    let lines = std::fs::read_to_string(dir.join("frames.jsonl")).unwrap();
    assert!(
        lines.contains(r#""input":"gamepad_axis","gamepad":"#)
            && lines.contains(r#""axis":"LeftStickX","value":0.0"#),
        "the stick's release is recorded"
    );
    assert!(
        lines.contains(r#""input":"touch","phase":"Canceled""#),
        "the finger's cancel is recorded"
    );

    let mut app = game(RecordMode::Replay { dir: dir.clone() });
    let ended = (0..400)
        .find_map(|_| {
            app.update();
            app.world()
                .get_resource::<crate::record::replay::ReplayEnded>()
                .copied()
        })
        .expect("the replay ended");
    assert!(!ended.diverged, "{ended:?}");
    assert!(ended.digests_matched >= 2, "{ended:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Tools menu is an MCP client of the game's own listener: it lists what the server
/// serves (grouped as an agent finds them, `set_value` long gone), calls a tool the way an
/// agent does, and the run records the call as a person's, by the menu's client name.
#[test]
fn the_tools_menu_calls_what_an_agent_calls_and_the_run_says_a_person_did() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let run_dir = crate::brp::tests::test_run_dir();
    let recording = run_dir.join("recording");
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.mcp_listener = true;
        config.mcp_port = port;
        config.auth = crate::McpAuth::Fixed("tools-menu-test".into());
        config.run_dir = Some(run_dir.clone());
        config.record = crate::RecordMode::Record {
            dir: Some(recording.clone()),
        };
    });
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the overlay opens", |app| {
        app.world().resource::<Overlay>().open
    });
    frames(&mut app, 3);
    click(&mut app, "tools");
    until(&mut app, "the tools are listed", |app| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        element_center(app, "tool-identify").is_some()
    });
    let listed = |app: &mut App, name: &str| {
        let world = app.world_mut();
        let mut elements = world.query::<&HtmlElement>();
        elements
            .iter(world)
            .any(|element| element.id.as_deref() == Some(&format!("tool-{name}")))
    };
    for tool in [
        "identify",
        "client_info",
        "find_entities",
        "time_control",
        "annotate",
    ] {
        assert!(listed(&mut app, tool), "{tool} is listed");
    }
    assert!(!listed(&mut app, "set_value"), "no tool writes the world");

    super::tools::act(
        app.world_mut(),
        super::tools::ToolsAction::Pick("time_control".into()),
    );
    frames(&mut app, 3);
    let field = {
        let world = app.world_mut();
        let mut fields = world.query::<(Entity, &HtmlElement)>();
        fields
            .iter(world)
            .find(|(_, element)| {
                element
                    .id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("tools-args-"))
            })
            .map(|(entity, _)| entity)
            .expect("the arguments field")
    };
    {
        let mut text = app
            .world_mut()
            .get_mut::<bevy::text::EditableText>(field)
            .expect("an editable field");
        for _ in 0..64 {
            text.queue_edit(bevy::text::TextEdit::Backspace);
        }
        text.queue_edit(bevy::text::TextEdit::Insert(
            r#"{"action": "speed", "speed": 0.25}"#.into(),
        ));
    }
    frames(&mut app, 3);
    click(&mut app, "tools-call");
    until(&mut app, "the call slowed the game", |app| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        app.world().resource::<Time<Virtual>>().relative_speed() == 0.25
    });
    frames(&mut app, 3);
    drop(app);

    let record: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(record["kind"], json!("person, headless"), "{record}");
    assert_eq!(record["participants"]["agents"], json!([]), "{record}");
    assert!(
        record["participants"]["person"]["tools_menu_calls"]
            .as_u64()
            .is_some_and(|calls| calls >= 4),
        "identify, enable_tools ×2, time_control: {record}"
    );
    let (_, frames) = crate::record::format::read_session(&recording).unwrap();
    let calls: Vec<&crate::dispatch::McpCallMade> = frames
        .iter()
        .flat_map(|frame| &frame.entries)
        .filter_map(|entry| match entry {
            crate::record::format::Entry::Call(call) => Some(call),
            _ => None,
        })
        .collect();
    let slowed = calls
        .iter()
        .find(|call| call.tool == "time_control")
        .expect("the call is recorded");
    assert_eq!(slowed.client, crate::mcp::OVERLAY_CLIENT);
    assert_eq!(slowed.model.as_deref(), Some("person"));
    assert_eq!(slowed.arguments["speed"], json!(0.25));
    assert!(slowed.ok);
    let _ = std::fs::remove_dir_all(&run_dir);
}

fn hint_text(app: &mut App) -> Option<Value> {
    let world = app.world_mut();
    let mut hints =
        world.query_filtered::<&bevy_markup::prelude::TemplateContext, With<super::hints::Hint>>();
    hints
        .iter(world)
        .next()
        .map(|context| serde_json::to_value(&context.0).unwrap_or_default())
}

/// The hint's panel and its text, as laid out: the panel's rect, the text block's rect and
/// the laid-out text's size.
fn hint_layout(app: &mut App) -> Option<(Rect, Rect, Vec2)> {
    let world = app.world_mut();
    let mut hints = world.query_filtered::<(
        Entity,
        &ComputedNode,
        &bevy::ui::UiGlobalTransform,
        &InheritedVisibility,
    ), With<super::hints::Hint>>();
    let (root, node, at, visible) = hints.iter(world).next()?;
    if !visible.get() || node.size() == Vec2::ZERO {
        return None;
    }
    let scale = node.inverse_scale_factor();
    let panel = Rect::from_center_size(at.translation * scale, node.size() * scale);
    let mut texts = world.query::<(
        &bevy::text::TextLayoutInfo,
        &ComputedNode,
        &bevy::ui::UiGlobalTransform,
    )>();
    let mut descendants = world.query::<&Children>();
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Ok((layout, node, at)) = texts.get(world, entity) {
            let rect = Rect::from_center_size(at.translation * scale, node.size() * scale);
            // The glyphs' extent: what is drawn (the layout's own size counts a wrapped
            // line's trailing space, which draws nothing).
            let ink = layout
                .glyphs
                .iter()
                .map(|glyph| glyph.position + glyph.atlas_info.rect.size() / 2.0)
                .fold(Vec2::ZERO, Vec2::max);
            return Some((panel, rect, ink * scale));
        }
        if let Ok(children) = descendants.get(world, entity) {
            stack.extend(children.iter());
        }
    }
    None
}

/// A hint is readable wherever its button is: in a narrow window, on a button near the right
/// edge, the panel stays on screen (left of the pointer, above it near the foot), its long
/// text wraps, and the text stays on the panel.
#[test]
fn hints_stay_on_screen_and_their_text_on_the_panel() {
    let size = UVec2::new(420, 300);
    let mut app = crate::brp::tests::no_render_app_with(|config| {
        config.offscreen = crate::OffscreenMode::Owned(size);
    });
    frames(&mut app, 3);
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "close").is_some()
    });
    let viewport = Rect::new(0.0, 0.0, size.x as f32, size.y as f32);
    for sizes in [
        &[][..],
        // Larger UI and text: more lines, still on the panel and the screen.
        &[
            crate::overlay::display::DisplayAction::Ui(2),
            crate::overlay::display::DisplayAction::Text(4),
        ][..],
    ] {
        for action in sizes {
            crate::overlay::display::run(app.world_mut(), action.clone());
        }
        frames(&mut app, 10);
        check_hints(&mut app, viewport);
    }
}

fn check_hints(app: &mut App, viewport: Rect) {
    // The buttons farthest right and lowest: each one's hint is long.
    let mut buttons = ["close", "display", "keys", "tools", "blackout", "capture"]
        .into_iter()
        .filter_map(|id| element_center(app, id).map(|at| (id, at)))
        .collect::<Vec<_>>();
    buttons.sort_by(|a, b| (b.1.x + b.1.y).total_cmp(&(a.1.x + a.1.y)));
    assert!(!buttons.is_empty());
    for (id, at) in buttons.into_iter().take(3) {
        call(
            app,
            "game/mouse",
            json!({"input": "move_to", "x": 2.0, "y": 2.0}),
        );
        // The last button's hint would linger over this one (it stays while the pointer is
        // on it): this test is about each one's layout.
        let world = app.world_mut();
        let open: Vec<Entity> = world
            .query_filtered::<Entity, With<super::hints::Hint>>()
            .iter(world)
            .collect();
        for hint in open {
            world.entity_mut(hint).despawn();
        }
        frames(app, 3);
        call(
            app,
            "game/mouse",
            json!({"input": "move_to", "x": at.x, "y": at.y}),
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
        until(app, "the hint", |app| hint_layout(app).is_some());
        frames(app, 3);
        let (panel, text, laid_out) = hint_layout(app).unwrap();
        let inside = |outer: Rect, inner: Rect| {
            inner.min.x >= outer.min.x - 1.0
                && inner.min.y >= outer.min.y - 1.0
                && inner.max.x <= outer.max.x + 1.0
                && inner.max.y <= outer.max.y + 1.0
        };
        assert!(
            inside(viewport, panel),
            "#{id}: the panel {panel:?} on screen"
        );
        assert!(
            inside(panel, text),
            "#{id}: the text {text:?} on the panel {panel:?}"
        );
        assert!(
            laid_out.x <= text.width() + 1.0 && laid_out.y <= text.height() + 1.0,
            "#{id}: the text {laid_out} fits its block {text:?}: {:?}",
            hint_text(app)
        );
        assert!(
            !panel.contains(at + Vec2::new(1.0, 1.0)),
            "#{id}: the panel {panel:?} leaves the pointer {at} free"
        );
    }
}

fn click_at(app: &mut App, at: Vec2) {
    call(
        app,
        "game/mouse",
        json!({"input": "move_to", "x": at.x, "y": at.y}),
    );
    frames(app, 2);
    call(
        app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": true}),
    );
    app.update();
    call(
        app,
        "game/mouse",
        json!({"input": "button", "button": "Left", "pressed": false}),
    );
    frames(app, 2);
}

fn copies(app: &App) -> Vec<String> {
    app.world()
        .resource::<super::copy::CopyTarget>()
        .memory
        .clone()
        .expect("tests copy to memory")
}

fn notice_rect(app: &mut App) -> Option<Rect> {
    let world = app.world_mut();
    let mut notices = world.query_filtered::<
        (&ComputedNode, &bevy::ui::UiGlobalTransform),
        With<super::copy::CopyNotice>,
    >();
    let (node, at) = notices.single(world).ok()?;
    let scale = node.inverse_scale_factor();
    let rect = Rect::from_center_size(at.translation * scale, node.size() * scale);
    (rect.size() != Vec2::ZERO && rect.min.x > -1000.0).then_some(rect)
}

fn hovered_entities(app: &mut App) -> Vec<Entity> {
    app.world()
        .get_resource::<bevy::picking::hover::HoverMap>()
        .map(|map| map.values().flat_map(|hits| hits.keys().copied()).collect())
        .unwrap_or_default()
}

fn ancestors(app: &App, entity: Entity) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut at = entity;
    while let Some(parent) = app.world().get::<ChildOf>(at) {
        at = parent.parent();
        out.push(at);
    }
    out
}

fn notice_entities(app: &mut App) -> Vec<Entity> {
    let world = app.world_mut();
    let mut notices = world.query_filtered::<Entity, With<super::copy::CopyNotice>>();
    notices.iter(world).collect()
}

fn copy_notices(app: &mut App) -> Vec<String> {
    let world = app.world_mut();
    let mut notices = world
        .query_filtered::<&bevy_markup::prelude::TemplateContext, With<super::copy::CopyNotice>>();
    notices
        .iter(world)
        .map(|context| {
            context
                .get("text")
                .and_then(|t| t.as_str().map(str::to_owned))
                .unwrap_or_default()
        })
        .collect()
}

/// The center of the first overlay text block whose text contains `needle`, and its color.
fn label(app: &mut App, needle: &str) -> Option<(Entity, Vec2, Color)> {
    let world = app.world_mut();
    let mut blocks = world.query::<(
        Entity,
        &bevy::ui::widget::Text,
        &bevy::text::TextColor,
        &ComputedNode,
        &bevy::ui::UiGlobalTransform,
    )>();
    let mut spans = world.query::<(&bevy::text::TextSpan, &ChildOf)>();
    let found = blocks
        .iter(world)
        .filter(|(.., node, _)| node.size() != Vec2::ZERO)
        .map(|(entity, text, color, _, at)| (entity, text.0.clone(), color.0, at.translation))
        .collect::<Vec<_>>();
    found.into_iter().find_map(|(entity, text, color, at)| {
        let all = std::iter::once(text)
            .chain(
                spans
                    .iter(world)
                    .filter(|(_, parent)| parent.parent() == entity)
                    .map(|(span, _)| span.0.clone()),
            )
            .collect::<String>();
        all.contains(needle).then_some((entity, at, color))
    })
}

/// A click on a label copies its text; the label flashes and one notice says so; spamming
/// the click keeps that one notice and flashes again; a button's click copies nothing.
#[test]
fn clicking_a_label_copies_it_with_one_notice() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "step").is_some()
    });
    frames(&mut app, 5);
    // A label: the panel's title.
    let (block, at, before) = label(&mut app, "Playtest").expect("the overlay's title");
    let title = "Playtest";
    click_at(&mut app, at);
    assert_eq!(copies(&app), [title]);
    assert_eq!(copy_notices(&mut app), ["Copied to clipboard"]);
    let shown = app
        .world()
        .get::<bevy::text::TextColor>(block)
        .map(|color| color.0);
    assert!(
        shown.is_some_and(|color| color != before),
        "the label flashes: {shown:?} vs {before:?}"
    );
    // Spam: one notice still, the same one (a press on the label keeps it), one copy per
    // click.
    let first = notice_entities(&mut app);
    for _ in 0..6 {
        click_at(&mut app, at);
    }
    assert_eq!(copies(&app).len(), 7);
    assert_eq!(copy_notices(&mut app).len(), 1, "one notice, re-armed");
    assert_eq!(notice_entities(&mut app), first, "the same notice");
    // A click on empty space: the notice goes at once.
    let corner = element_center(&mut app, "step").unwrap() + Vec2::new(0.0, 160.0);
    click_at(&mut app, corner);
    assert_eq!(copies(&app).len(), 7);
    assert!(
        copy_notices(&mut app).is_empty(),
        "a click off it dismisses it"
    );
    // A click on the notice itself: it goes, and the click reaches nothing behind it (it
    // blocks the pointer: hovering it hovers nothing hidden, so no tooltip either).
    click_at(&mut app, at);
    frames(&mut app, 3);
    let notice = notice_rect(&mut app).expect("the notice, laid out");
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": notice.center().x, "y": notice.center().y}),
    );
    frames(&mut app, 3);
    let hovered = hovered_entities(&mut app);
    let ours = notice_entities(&mut app)[0];
    assert!(
        !hovered.is_empty()
            && hovered.iter().all(|&hit| hit == ours
                || app.world().get::<ChildOf>(hit).is_some()
                    && ancestors(&app, hit).contains(&ours)),
        "only the notice is hovered: {hovered:?}"
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    frames(&mut app, 3);
    assert!(hint_layout(&mut app).is_none(), "no tooltip from behind it");
    let copied = copies(&app).len();
    click_at(&mut app, notice.center());
    assert!(
        copy_notices(&mut app).is_empty(),
        "a click on it dismisses it"
    );
    assert_eq!(copies(&app).len(), copied, "and copies nothing");
    // Up again; a button does what it does, copies nothing, and the notice goes.
    click_at(&mut app, at);
    assert_eq!(copy_notices(&mut app).len(), 1);
    click(&mut app, "display");
    assert_eq!(copies(&app).len(), 9, "{:?}", copies(&app));
    assert!(
        copy_notices(&mut app).is_empty(),
        "a click on a button dismisses it"
    );
    // The flash and the notice end.
    std::thread::sleep(std::time::Duration::from_secs_f64(
        super::copy::NOTICE_SECS + 0.1,
    ));
    frames(&mut app, 3);
    assert!(copy_notices(&mut app).is_empty());
    assert_eq!(
        app.world()
            .get::<bevy::text::TextColor>(block)
            .map(|color| color.0),
        Some(before),
        "the label's own color back"
    );
}

/// A hint stays where it opened: the pointer can go onto it and it stays, and a click there
/// copies its text; off it, it goes after a while.
#[test]
fn a_hint_holds_still_under_the_pointer_and_copies_on_click() {
    let mut app = app();
    press_key(&mut app, "F4");
    until(&mut app, "the controls", |app| {
        element_center(app, "step").is_some()
    });
    let step = element_center(&mut app, "step").unwrap();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": step.x, "y": step.y}),
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    until(&mut app, "the hint", |app| hint_layout(app).is_some());
    frames(&mut app, 3);
    let (panel, ..) = hint_layout(&mut app).unwrap();
    let text = hint_text(&mut app).unwrap()["text"]
        .as_str()
        .unwrap()
        .to_owned();
    // Onto the panel, by a path off the button.
    let on = panel.center();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": on.x, "y": on.y}),
    );
    frames(&mut app, 3);
    std::thread::sleep(std::time::Duration::from_secs_f64(
        super::hints::HINT_LINGER_SECS + 0.2,
    ));
    frames(&mut app, 3);
    let (still, ..) = hint_layout(&mut app).expect("stays while the pointer is on it");
    assert_eq!(still, panel, "where it opened");
    click_at(&mut app, on);
    assert_eq!(copies(&app), [text]);
    assert_eq!(copy_notices(&mut app), ["Copied to clipboard"]);
    assert!(hint_layout(&mut app).is_some(), "a click keeps it");
    // A click anywhere off it, empty space too: gone at once, and the rest on its button
    // doesn't bring it back until the pointer has left the button.
    click_at(&mut app, Vec2::new(panel.max.x + 40.0, panel.max.y + 120.0));
    assert!(
        hint_layout(&mut app).is_none(),
        "a click off it dismisses it"
    );
    let copied = copies(&app).len();
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": step.x, "y": step.y}),
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    until(&mut app, "the hint again", |app| hint_layout(app).is_some());
    assert_eq!(copies(&app).len(), copied);
    // Off it and off the button: gone after the linger.
    call(
        &mut app,
        "game/mouse",
        json!({"input": "move_to", "x": 2.0, "y": 2000.0}),
    );
    frames(&mut app, 3);
    assert!(hint_layout(&mut app).is_some());
    std::thread::sleep(std::time::Duration::from_secs_f64(
        super::hints::HINT_LINGER_SECS + 0.1,
    ));
    frames(&mut app, 3);
    assert!(hint_layout(&mut app).is_none());
}

/// Whether a game system ordered only after bevy's `InputSystems` (bevy_enhanced_input's sets
/// are) saw Escape pressed.
#[derive(Resource, Default)]
struct EarlyReader {
    escape: bool,
}

fn early_reader(keys: Res<ButtonInput<KeyCode>>, mut saw: ResMut<EarlyReader>) {
    saw.escape |= keys.pressed(KeyCode::Escape);
}

/// Escape under the open overlay never reaches a game reader ordered after `InputSystems`,
/// whatever order the scheduler picks against the overlay's own systems: the overlay empties
/// the input inside that set. Only `.after(InputSystems)`, it lost the race to
/// bevy_enhanced_input in prototype_19, whose pause menu opened under the overlay.
#[test]
fn escape_under_the_overlay_never_reaches_the_games_input() {
    let mut app = app();
    app.init_resource::<EarlyReader>()
        .add_systems(PreUpdate, early_reader.after(bevy::input::InputSystems));
    press_key(&mut app, "Escape");
    assert!(
        app.world().resource::<EarlyReader>().escape,
        "the reader sees Escape while the overlay is closed"
    );
    press_key(&mut app, "F4");
    until(&mut app, "the overlay opens", |app| {
        app.world().resource::<Overlay>().open
    });
    *app.world_mut().resource_mut::<EarlyReader>() = EarlyReader::default();
    press_key(&mut app, "Escape");
    frames(&mut app, 3);
    assert!(
        !app.world().resource::<EarlyReader>().escape,
        "Escape under the overlay reached the game"
    );
}

/// A first-person game's locked, hidden cursor is freed and shown while the overlay is open —
/// even when the game locks it again every frame — and given back as it was when it closes.
#[test]
fn the_overlay_frees_a_locked_cursor_and_gives_it_back() {
    use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
    let mut app = app();
    let locked = CursorOptions {
        grab_mode: CursorGrabMode::Locked,
        visible: false,
        ..default()
    };
    // The app's primary window if it has one (a second would be a second primary window).
    let existing = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(app.world())
        .next();
    let window = match existing {
        Some(window) => {
            app.world_mut().entity_mut(window).insert(locked.clone());
            window
        }
        None => app
            .world_mut()
            .spawn((Window::default(), locked.clone(), PrimaryWindow))
            .id(),
    };
    // The game re-locks it every frame, as a mouse-look camera may; switched off before the
    // overlay closes, so only the overlay's restore can lock it again.
    #[derive(Resource)]
    struct Relock(bool);
    app.insert_resource(Relock(true)).add_systems(
        Update,
        |relock: Res<Relock>, mut cursors: Query<&mut CursorOptions>| {
            for mut cursor in &mut cursors {
                if relock.0 {
                    cursor.grab_mode = CursorGrabMode::Locked;
                    cursor.visible = false;
                }
            }
        },
    );
    let cursor = |app: &App| {
        let cursor = app.world().get::<CursorOptions>(window).unwrap();
        (cursor.grab_mode, cursor.visible)
    };
    press_key(&mut app, "F4");
    until(&mut app, "the overlay opens", |app| {
        app.world().resource::<Overlay>().open
    });
    frames(&mut app, 3);
    assert_eq!(cursor(&app), (CursorGrabMode::None, true));
    app.world_mut().resource_mut::<Relock>().0 = false;
    press_key(&mut app, "F4");
    until(&mut app, "the overlay closes", |app| {
        !app.world().resource::<Overlay>().open
    });
    assert_eq!(cursor(&app), (CursorGrabMode::Locked, false));
}

/// A note can be typed over a game menu that is an `HtmlModal` (prototype_19's pause menu and
/// option screens): the overlay unmarks the game's modal while it is open, or bevy_markup's
/// focus repair takes the focus back into the modal every frame, and closing marks it again.
#[test]
fn a_note_is_typed_over_a_modal_game_menu() {
    use bevy::asset::io::embedded::EmbeddedAssetRegistry;
    use bevy_markup::prelude::{HtmlModal, HtmlUi};
    let mut app = app();
    let path = std::path::PathBuf::from("bevy_mcp_harness/test/menu.html");
    app.world()
        .resource::<EmbeddedAssetRegistry>()
        .insert_asset(
            path.clone(),
            &path,
            b"<div id=\"game-resume\" tabindex=\"0\" data-on-click=\"resume\">Resume</div>"
                .to_vec(),
        );
    let template = app
        .world()
        .resource::<AssetServer>()
        .load("embedded://bevy_mcp_harness/test/menu.html");
    let menu = app
        .world_mut()
        .spawn((HtmlUi::new(template), HtmlModal, Node::default()))
        .id();
    let game_focused = |app: &mut App| {
        app.world()
            .get_resource::<bevy::input_focus::InputFocus>()
            .and_then(|focus| focus.get())
            .and_then(|entity| app.world().get::<HtmlElement>(entity))
            .is_some_and(|element| element.id.as_deref() == Some("game-resume"))
    };
    until(
        &mut app,
        "the game's modal menu takes the focus",
        game_focused,
    );
    open_editor(&mut app);
    call(&mut app, "game/type", json!({"text": "over the menu"}));
    frames(&mut app, 3);
    assert_eq!(fields(&mut app), [("over the menu".to_owned(), true)]);
    press_key(&mut app, "Escape");
    press_key(&mut app, "F4");
    until(&mut app, "the overlay closes", |app| {
        !app.world().resource::<Overlay>().open
    });
    assert!(
        app.world().get::<HtmlModal>(menu).is_some(),
        "closing gives the game its modal back"
    );
    until(
        &mut app,
        "the focus goes back to the game's menu",
        game_focused,
    );
}
