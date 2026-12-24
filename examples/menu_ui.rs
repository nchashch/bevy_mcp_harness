//! Demo game: a UI-heavy menu flow, for driving and reading UI through the harness.
//!
//! Main menu (classic `Interaction` buttons, plus an icon-only widget button) → Settings (a
//! text field, a volume slider, a checkbox, a scrolling list of 30 levels) → Playing (a HUD)
//! → Escape → Paused (Tab-navigable buttons). The game registers a `game/state` snapshot
//! (`screen`, `player_name`, `volume`, `fullscreen`, `level`) — the ground truth an agent
//! checks its UI actions against.
//!
//! ```sh
//! cargo run --example menu_ui                   # a window: play it yourself, or let an agent
//! cargo run --example menu_ui -- --offscreen     # no window; --no-render: no GPU either
//! ```
//!
//! What an agent does with it (MCP tools; the README's walkthrough has the responses):
//! - `ui_tree` — every row with its visible rect; widgets carry `name`, `role`, `value`
//!   (text field contents, slider value), `checked`, `focused`. Only the visible part of the
//!   level list is reported: rows scrolled out are absent, a half-visible one is `clipped`.
//! - `click_node {"text_contains":"New Game"}` — a classic `Interaction` button, which the
//!   harness drives on the offscreen target (upstream bevy only does that for windows).
//! - `click_node {"text_contains":"Settings"}`, then `click_node {"text_contains":"name_field"}`
//!   (it matches names too) and `type_text {"text":"\b\b\b\b\b\bBob 7!"}` — six Backspaces clear "Player".
//! - `mouse_input {"input":"move_to",...}` over the list + `{"input":"wheel","y":-1}` scrolls
//!   down; `click_node {"text_contains":"Level 7"}` once it is visible.
//! - `click_node {"text_contains":"Fullscreen"}`, then `ui_tree {"clickable_only":true}` — a
//!   re-read after a change is a `diff`: the checkbox row, not the whole menu.
//! - `screenshot {"marks":true}` (not with `--no-render`) — every clickable element numbered on the image.
//! - `game_assert [{"source":"game_state","path":"player_name","op":"eq","value":"Bob 7!"}]`.
#[path = "shared/host.rs"]
mod host;

use std::sync::Arc;

use bevy::input_focus::tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin};
use bevy::prelude::*;
use bevy::ui::Checked;
use bevy::ui_widgets::{
    Activate, Checkbox, ScrollArea, Slider, SliderRange, SliderThumb, SliderValue, TextInput,
    ValueChange, checkbox_self_update, slider_self_update,
};

#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Screen {
    #[default]
    MainMenu,
    Settings,
    Playing,
    Paused,
}

#[derive(Resource, Default)]
struct Settings {
    volume: f32,
    fullscreen: bool,
    level: u32,
}

#[derive(Component)]
enum LegacyMenuButton {
    NewGame,
    Settings,
}

#[derive(Component)]
struct NameField;
#[derive(Component)]
struct Hud;

const TITLE: &str = "menu_ui — bevy_mcp_harness demo";

#[cfg_attr(feature = "hotpath", hotpath::main)]
/// Returns the app's exit: `exit_game {"code": n}` and a playtest's verdict (ADR 0025)
/// become the process's exit code.
fn main() -> AppExit {
    let mut app = host::host_app(TITLE, |config| {
        config.state_snapshot = Some(Arc::new(|world: &mut World| {
            let settings = world.resource::<Settings>();
            let (volume, fullscreen, level) =
                (settings.volume, settings.fullscreen, settings.level);
            let name = world
                .query_filtered::<&bevy::text::EditableText, With<NameField>>()
                .iter(world)
                .next()
                .map(|text| text.value().to_string());
            serde_json::json!({
                "screen": format!("{:?}", world.resource::<State<Screen>>().get()),
                "player_name": name,
                "volume": volume,
                "fullscreen": fullscreen,
                "level": level,
            })
        }));
        // No `clickable` hook needed: `bevy_ui_widgets` give every widget an accessibility
        // role, which the harness reads; classic buttons carry `Interaction`.
    });
    // Tab / Shift+Tab move focus between `TabIndex` widgets (the pause menu, the name field).
    if !app.is_plugin_added::<TabNavigationPlugin>() {
        app.add_plugins(TabNavigationPlugin);
    }
    app.init_state::<Screen>()
        .insert_resource(Settings {
            volume: 50.0,
            ..default()
        })
        .add_systems(Startup, |mut commands: Commands| {
            commands.spawn((Camera2d, Name::new("ui_camera")));
        })
        .add_systems(OnEnter(Screen::MainMenu), spawn_main_menu)
        .add_systems(OnEnter(Screen::Settings), spawn_settings)
        .add_systems(OnEnter(Screen::Playing), spawn_hud)
        .add_systems(OnEnter(Screen::Paused), spawn_pause)
        .add_systems(
            Update,
            (
                legacy_buttons.run_if(in_state(Screen::MainMenu)),
                pause_on_escape.run_if(in_state(Screen::Playing)),
                update_hud.run_if(in_state(Screen::Playing)),
                (paint_checkboxes, place_slider_thumbs).run_if(in_state(Screen::Settings)),
            ),
        )
        .run()
}

fn root(state: Screen) -> impl Bundle {
    (
        DespawnOnExit(state),
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(12),
            ..default()
        },
        BackgroundColor(Color::srgb(0.1, 0.1, 0.15)),
    )
}

fn label(text: &str, size: f32) -> impl Bundle {
    (
        Text::new(text),
        TextFont {
            font_size: FontSize::Px(size),
            ..default()
        },
        TextColor(Color::WHITE),
    )
}

fn button_node(width: f32) -> Node {
    Node {
        width: px(width),
        height: px(50),
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        ..default()
    }
}

#[allow(deprecated)]
fn spawn_main_menu(mut commands: Commands) {
    commands.spawn((
        root(Screen::MainMenu),
        children![
            label("Menu Demo", 48.0),
            (
                Interaction::None,
                LegacyMenuButton::NewGame,
                button_node(240.0),
                BackgroundColor(Color::srgb(0.2, 0.5, 0.2)),
                children![label("New Game", 28.0)],
            ),
            (
                Interaction::None,
                LegacyMenuButton::Settings,
                button_node(240.0),
                BackgroundColor(Color::srgb(0.3, 0.3, 0.5)),
                children![label("Settings", 28.0)],
            ),
        ],
    ));
    // An icon-only button (no text): a gear-like square in the corner that also opens Settings.
    commands
        .spawn((
            DespawnOnExit(Screen::MainMenu),
            Name::new("settings_gear"),
            bevy::ui_widgets::Button,
            Node {
                position_type: PositionType::Absolute,
                right: px(20),
                top: px(20),
                width: px(48),
                height: px(48),
                ..default()
            },
            BackgroundColor(Color::srgb(0.6, 0.6, 0.6)),
        ))
        .observe(|_: On<Activate>, mut next: ResMut<NextState<Screen>>| next.set(Screen::Settings));
}

/// The classic (pre-0.20) bevy button pattern most existing games use.
#[allow(deprecated)]
fn legacy_buttons(
    buttons: Query<(&Interaction, &LegacyMenuButton), Changed<Interaction>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut next: ResMut<NextState<Screen>>,
) {
    if keys.just_pressed(KeyCode::Enter) {
        next.set(Screen::Playing);
    }
    for (interaction, button) in &buttons {
        if *interaction == Interaction::Pressed {
            next.set(match button {
                LegacyMenuButton::NewGame => Screen::Playing,
                LegacyMenuButton::Settings => Screen::Settings,
            });
        }
    }
}

fn spawn_settings(mut commands: Commands, settings: Res<Settings>) {
    let root = commands
        .spawn((root(Screen::Settings), TabGroup::default()))
        .id();
    commands.spawn((ChildOf(root), label("Settings", 40.0)));
    // Name field.
    commands.spawn((
        ChildOf(root),
        Node {
            column_gap: px(12),
            align_items: AlignItems::Center,
            ..default()
        },
        children![
            label("Name:", 24.0),
            (
                NameField,
                Name::new("name_field"),
                TextInput,
                TabIndex(0),
                bevy::text::EditableText::new("Player"),
                TextFont {
                    font_size: FontSize::Px(24.0),
                    ..default()
                },
                Node {
                    width: px(260),
                    height: px(36),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.25, 0.25, 0.3)),
            ),
        ],
    ));
    // Volume slider.
    let row = commands
        .spawn((
            ChildOf(root),
            Node {
                column_gap: px(12),
                align_items: AlignItems::Center,
                ..default()
            },
            children![label("Volume", 24.0)],
        ))
        .id();
    commands
        .spawn((
            ChildOf(row),
            Name::new("volume_slider"),
            Slider::default(),
            SliderValue(settings.volume),
            SliderRange::new(0.0, 100.0),
            Node {
                width: px(300),
                height: px(24),
                ..default()
            },
            BackgroundColor(Color::srgb(0.3, 0.3, 0.3)),
            children![(
                // The thumb's travel: the track minus one thumb width, so 100% lands flush.
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(0),
                    right: px(24),
                    top: px(0),
                    bottom: px(0),
                    ..default()
                },
                children![(
                    SliderThumb,
                    Node {
                        position_type: PositionType::Absolute,
                        width: px(24),
                        height: px(24),
                        ..default()
                    },
                    BackgroundColor(Color::srgb(0.9, 0.9, 0.2)),
                )],
            )],
        ))
        .observe(slider_self_update)
        .observe(
            |change: On<ValueChange<f32>>, mut settings: ResMut<Settings>| {
                settings.volume = change.value;
            },
        );
    // Fullscreen checkbox.
    let mut checkbox = commands.spawn((
        ChildOf(root),
        Name::new("fullscreen_checkbox"),
        Checkbox,
        Node {
            column_gap: px(8),
            align_items: AlignItems::Center,
            ..default()
        },
        children![
            (
                Node {
                    width: px(24),
                    height: px(24),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.8, 0.8, 0.8))
            ),
            label("Fullscreen", 24.0),
        ],
    ));
    if settings.fullscreen {
        checkbox.insert(Checked);
    }
    checkbox.observe(checkbox_self_update).observe(
        |change: On<ValueChange<bool>>, mut settings: ResMut<Settings>| {
            settings.fullscreen = change.value;
        },
    );
    // Scrolling level list (30 entries in a 160 px tall area).
    let list = commands
        .spawn((
            ChildOf(root),
            Name::new("level_list"),
            ScrollArea,
            Node {
                width: px(300),
                height: px(160),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BackgroundColor(Color::srgb(0.15, 0.15, 0.2)),
        ))
        .id();
    for level in 1..=30u32 {
        commands
            .spawn((
                ChildOf(list),
                bevy::ui_widgets::Button,
                Node {
                    height: px(32),
                    flex_shrink: 0.0,
                    padding: UiRect::left(px(8)),
                    ..default()
                },
                children![label(&format!("Level {level}"), 22.0)],
            ))
            .observe(move |_: On<Activate>, mut settings: ResMut<Settings>| settings.level = level);
    }
    commands
        .spawn((
            ChildOf(root),
            bevy::ui_widgets::Button,
            button_node(160.0),
            BackgroundColor(Color::srgb(0.4, 0.2, 0.2)),
            children![label("Back", 28.0)],
        ))
        .observe(|_: On<Activate>, mut next: ResMut<NextState<Screen>>| next.set(Screen::MainMenu));
}

/// The checkbox's box (its first child) shows its state.
fn paint_checkboxes(
    boxes: Query<(Has<Checked>, &Children), With<Checkbox>>,
    mut colors: Query<&mut BackgroundColor>,
) {
    for (checked, children) in &boxes {
        if let Some(&first) = children.first()
            && let Ok(mut color) = colors.get_mut(first)
        {
            color.0 = if checked {
                Color::srgb(0.2, 0.8, 0.3)
            } else {
                Color::srgb(0.8, 0.8, 0.8)
            };
        }
    }
}

/// The slider widget tracks its value; drawing the thumb at it is the game's job.
fn place_slider_thumbs(
    sliders: Query<(&SliderValue, &SliderRange), With<Slider>>,
    mut thumbs: Query<&mut Node, With<SliderThumb>>,
) {
    // One slider in this game: every thumb belongs to it.
    let Some((value, range)) = sliders.iter().next() else {
        return;
    };
    for mut node in &mut thumbs {
        node.left = percent(range.thumb_position(value.0) * 100.0);
    }
}

fn spawn_hud(mut commands: Commands) {
    commands.spawn((
        DespawnOnExit(Screen::Playing),
        Hud,
        label("", 24.0),
        Node {
            position_type: PositionType::Absolute,
            left: px(10),
            top: px(10),
            ..default()
        },
    ));
}

fn update_hud(mut hud: Query<&mut Text, With<Hud>>, settings: Res<Settings>, time: Res<Time>) {
    for mut text in &mut hud {
        text.0 = format!(
            "Playing | volume {:.0} | fullscreen {} | level {} | t={:.1}",
            settings.volume,
            settings.fullscreen,
            settings.level,
            time.elapsed_secs()
        );
    }
}

fn pause_on_escape(keys: Res<ButtonInput<KeyCode>>, mut next: ResMut<NextState<Screen>>) {
    if keys.just_pressed(KeyCode::Escape) {
        next.set(Screen::Paused);
    }
}

fn spawn_pause(mut commands: Commands) {
    let root = commands
        .spawn((root(Screen::Paused), TabGroup::default()))
        .id();
    commands.spawn((ChildOf(root), label("Paused", 40.0)));
    commands
        .spawn((
            ChildOf(root),
            bevy::ui_widgets::Button,
            TabIndex(0),
            button_node(240.0),
            BackgroundColor(Color::srgb(0.2, 0.5, 0.2)),
            children![label("Resume", 28.0)],
        ))
        .observe(|_: On<Activate>, mut next: ResMut<NextState<Screen>>| next.set(Screen::Playing));
    commands
        .spawn((
            ChildOf(root),
            bevy::ui_widgets::Button,
            TabIndex(1),
            button_node(240.0),
            BackgroundColor(Color::srgb(0.5, 0.2, 0.2)),
            children![label("Main Menu", 28.0)],
        ))
        .observe(|_: On<Activate>, mut next: ResMut<NextState<Screen>>| next.set(Screen::MainMenu));
}
