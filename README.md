# bevy_mcp_harness

Let an AI agent play your [Bevy](https://bevyengine.org) game.

`bevy_mcp_harness` is a Bevy plugin that opens your running game to AI agents such as Claude
Code. Through a set of [MCP](https://modelcontextprotocol.io) tools, an agent can read
your UI as structured data, click buttons, type into text fields, press keys, move the mouse,
take screenshots, inspect the game world, and pause the game to step through it one
frame at a time or in offline turns. It works on a normal windowed game, and also on a headless one with no window
or GPU at all.

> **For development and QA builds only.** The plugin gives anything on your machine control of
> the game. Never ship it in a build players get. See [Security](#security).

![A frame of the quest_3d demo annotated by an AI agent: the hero, two goblins, the Ring of Opening and the castle gate boxed and labelled, a dashed route from the hero to the ring and on to the gate, a caption with the plan, and a stamp naming the game and its commit, the time in UTC, the harness version and the annotating model](./docs/screenshots/quest_3d-annotated.png)

Above: a frame of the `quest_3d` demo game, annotated by an LLM agent (Claude Code) while it
played the game through this plugin's MCP tools. The agent paused the game, opened the chest
with a click, took the screenshot, and drew the boxes, labels, route and caption with the
`annotate` tool. The stamp in the top-right corner records which game and commit the frame
is from, when it was annotated and with which version of the harness, and who annotated it. Each shape is anchored to an entity's screen position, which the harness
recorded with that frame, so nothing was placed by hand. Then the agent played its plan: it
walked to the Ring of Opening in short steps, reading the hero's position between them, and went
up the path and through the gate without losing a heart. The game's own log of that run, as the
agent read it with the `logs` tool:

```jsonc
// logs {"level": "info", "target": "quest_3d", "since": 0}
{"entries": [
  {"frame": 51,  "level": "info", "message": "opened the chest: +50 gold",    "seq": 9,  "target": "quest_3d"},
  {"frame": 549, "level": "info", "message": "picked up the Ring of Opening", "seq": 11, "target": "quest_3d"},
  {"frame": 780, "level": "info", "message": "the gate opens",                "seq": 12, "target": "quest_3d"},
  {"frame": 894, "level": "info", "message": "the hero entered the castle",   "seq": 13, "target": "quest_3d"}
], "missed": 0, "next": 13, "omitted": 0}
```

## Why this exists

Coding agents are good at changing a game's code. They're bad at checking whether the change
actually works, because they can't play the game. Out of the box, an agent can either:

- read the code and guess, or
- look at screenshots and guess. That's slow and expensive, and it's unreliable: "is this
  button at about (640, 400)?", "did the score go up?", "is that text field empty?".

This crate gives the agent the same view of the game that the engine has. It can ask what's on
screen and get back each button's text, its exact rectangle, and whether it's clickable. It can
read the score from the game's own state instead of reading it off a picture. It can
click a button and get back whether the click actually landed. Screenshots are still there for
the things only pixels can show: layout bugs, missing textures, lighting.

## What you'd use it for

- **Agent playtesting.** Ask "start a new game, change the volume to 30, and check that it's
  saved", and the agent does it in the real game. When something breaks, it reports what it
  saw, with screenshots.
- **Verifying changes while you work.** After a coding agent edits a menu or a mechanic, it can
  run the game and confirm that the change does what it was meant to.
- **Reproducing bugs.** Pause, step frame by frame, inspect any entity, set up exact
  situations (via custom host tools like a teleport or level skip), and repeat a run with
  the same result each time.
- **Automated checks without a GPU.** In render-less mode, the game runs on a CI machine with
  no graphics. UI layout, clicks, input and game logic all still work.
- **Exploring a game you don't know.** List the entities, read their components, see what each
  screen offers.

## Quickstart

Add the crate, as a dev/QA-only dependency of your game:

```sh
cargo add bevy_mcp_harness
```

Add the plugin. For a normal windowed game, that's all it takes:

```rust
use bevy::prelude::*;
use bevy_mcp_harness::BevyMcpHarnessPlugin;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, BevyMcpHarnessPlugin::default()))
        .run();
}
```

To let the agent read what your game logs (warnings, errors), hand the harness's log layer to
Bevy's `LogPlugin`. It installs the global logger, so it can't be added afterwards:

```rust
App::new().add_plugins((
    DefaultPlugins.set(bevy::log::LogPlugin {
        custom_layer: bevy_mcp_harness::log_capture_layer,
        ..default()
    }),
    BevyMcpHarnessPlugin::default(),
));
```

Run the game, then connect your agent to the MCP server it starts at
`http://127.0.0.1:15710/mcp`. It requires a bearer token: set one yourself in
`BEVY_MCP_HARNESS_TOKEN` when you start the game, or read the random one the game writes to
`mcp_harness/mcp_token`. With Claude Code:

```sh
export BEVY_MCP_HARNESS_TOKEN=$(openssl rand -hex 32)   # the same value for the game
claude mcp add --transport http bevy http://127.0.0.1:15710/mcp \
  --header "Authorization: Bearer $BEVY_MCP_HARNESS_TOKEN"
```

Then ask the agent to play. It can call `read_guide` to load the playtesting playbook from the
game itself, so it needs no other setup.

To try it without your own game, run one of the [demo games](#demo-games):

```sh
cargo run --example menu_ui
```

The game opens in a normal window. You can play it with your own keyboard and mouse while the
agent plays it too.

## What an agent can do

| | Tools | What they do |
|---|---|---|
| **See** | `ui_tree` | Every UI element on screen: its text, its exact visible rectangle, whether it's clickable, and widget state. Widget state means a text field's contents, a slider's value, whether a checkbox is checked, and what has focus. Rows scrolled out of view are left out unless asked for (`include_hidden`, with the side they went out on). Reading again after a change returns only what changed. |
| | `screenshot` | A capture of the frame, optionally cropped or downscaled to save tokens, or taken from an arbitrary 3D viewpoint (`view`) without a second observer client. Every capture comes with the game state and the positions of objects on screen. With `marks`, every object and clickable element is numbered on the image, with a table of where each number is. |
| | `game_state` | Your game's own summary of its state, if you register one. Otherwise, every `State<T>` and your game's reflected resources (score, wave, settings). |
| | `logs` | What the game logged since the agent last asked: warnings and errors by default. |
| | `entities_on_screen`, `cameras` | Where each named 3D or 2D object is on screen, and where the cameras are. |
| **Act** | `click_node` | Click a UI element by its text, name or id, at its center or any point of it, or drag from there (a slider). Before pressing, it checks that nothing covers the element. It can scroll a list until the element shows, and wait for the state the click should cause, all in one call. |
| | `click_entity` | Click a 3D or 2D object by name or id, after checking with Bevy's picking that the pointer is really over it. |
| | `aim_at` | Turn a mouse-look camera onto an object, correcting until it is centered. |
| | `type_text` | Type a string, including capitals, punctuation, Enter and Backspace, optionally clearing the field first. |
| | `keyboard_input`, `mouse_input`, `gamepad_input` | Real input events: keys, mouse buttons and movement, the scroll wheel, a virtual gamepad. The game can't tell them apart from a person's input. A `tap` presses and releases after an exact number of frames. |
| | `input_sequence` | A timed series of inputs in one call (a combo, a held key). With `pause_after: true` and `observe`, runs as one atomic offline turn (resumes, executes inputs in real time, pauses again, and returns post-turn state and entity values). |
| **Check** | `wait_until`, `game_assert` | Wait for a condition, then check expectations against the game state, the UI or any reflected value, server-side, in one call. A wait can count frames instead of milliseconds. |
| | `plan_check` | Check a planned series of tool calls ahead of time: each tool exists, its arguments fit its schema, and the game would accept it now. |
| **Control time** | `time_control` | Pause, resume, or slow the game down. Menus, input and rendering keep working while the game is paused. |
| | `step_frames` | Run exactly N frames, then pause again, like a tool-assisted speedrun. Inputs can be scripted for exact frames, values recorded on every frame, and the step can stop on the frame a condition comes true. Returns the new state and, optionally, a screenshot. |
| **The world** | `find_entities`, `inspect` | Find entities by name or component (and batch-read up to 16 component values inline with `values`), or read any component or resource (or one field of it). Covers any type that derives `Reflect`. Reading only: an agent changes the game by playing it, or with shortcuts the game offers as its own tools. |
| **Report** | `annotate`, `utc_now` | Draw boxes, arrows and text on a copy of a screenshot to show a person what the agent found, positioned on the objects and UI elements the capture recorded; read the current time in UTC for dates in reports. |
| **Help** | `identify`, `client_info`, `read_guide`, `enable_tools` | What this game instance supports, the agent guides compiled into the plugin, and more tools. |
| **End** | `exit_game` | End the game, so the run records its end as a closed window does. So do Ctrl+C and `kill`. |

Every tool description the agent is shown costs it context on every turn, so a session starts
with the core tools: `identify`, `client_info`, `game_state`, `ui_tree`, `screenshot`, `click_node`,
`keyboard_input`, `type_text`, `mouse_input`, `wait_until`, `logs`, `read_guide`,
`enable_tools` and `exit_game`. The first call is `identify {"model", "harness"}` (the model the agent is,
the agent harness running it: Claude Code, Codex, OpenCode, …); the other tools refuse until
then, and every call in the run's record names who made it. The agent lists the rest by group when it needs them: `scene` (cameras,
entities on screen, clicking and aiming at them), `world`, `time`, `input`, `checks` and
`report`.
`McpHarnessConfig::tool_profile` changes what a session starts with, for example
`ToolProfile::All` for an MCP client that doesn't refresh its tool list when told to.

Your game can add its own tools next to these. See
[Adding your own tools](#adding-your-own-tools).

### Annotated screenshots

An agent that finds a problem can show it to you. It writes a few lines of SVG, and instead
of guessing coordinates it anchors each shape to something the capture recorded:
`{{e:enemy_0.cx}}` is the centre of the entity named `enemy_0` in that frame,
`{{ui:volume_slider.right+10}}` is 10 pixels right of a UI element, `{{m:3.y}}` is the top of
numbered mark 3. The harness draws it onto a copy of the capture and shows the result back to
the agent, so it can check the picture says what it meant before putting it in a report.

![An annotated capture of the menu_ui settings screen: the volume slider boxed in orange with an arrow and the note "Volume: no value label", and the level list outlined in blue with "5 of 30 levels visible, scroll to reach the rest", and a stamp naming the game and its commit, the time in UTC, the harness version and the annotating model](./docs/screenshots/annotated.png)

```xml
<rect x="{{ui:volume_slider.x-6}}" y="{{ui:volume_slider.y-6}}"
      width="{{ui:volume_slider.w+12}}" height="{{ui:volume_slider.h+12}}"
      rx="6" fill="none" stroke="#ff9f0a" stroke-width="3"/>
<line x1="{{ui:volume_slider.right+150}}" y1="{{ui:volume_slider.cy-70}}"
      x2="{{ui:volume_slider.right+10}}" y2="{{ui:volume_slider.cy}}"
      stroke="#ff9f0a" stroke-width="3" marker-end="url(#arrow)"/>
<text x="{{ui:volume_slider.right+40}}" y="{{ui:volume_slider.cy-80}}" font-size="22"
      font-weight="bold" fill="#ff9f0a" stroke="#1c1c1e" stroke-width="5"
      paint-order="stroke">Volume: no value label</text>
```

The bundled playtesting guide has the agent stamp every image it annotates with the game's
name and git commit, the time in UTC, the harness version and its own model name, so an image
still says where it came from when it's seen on its own. The agent passes
`"stamp": {"model": …, "commit": …}` and the harness draws the plate in a corner, writing the
game's name (`McpHarnessConfig::app_name`, by default the executable's name), the time and the
version itself, so the agent never guesses them. The version is the crate's
release, or `<unreleased>` for code ahead of it.

Anchors and the screenshot's tables describe the frame the image shows. They're recorded
when the capture is taken, so a box lands on a moving object even if the game kept running.

The overlay is drawn inside the game process, so the harness accepts only a checked subset of
SVG: shapes, paths, groups and text, with no references to files or other elements. Text uses
a bundled monospace font, Iosevka Slab Mono Fixed, a 0.28 MB subset covering Latin, Greek,
Cyrillic, arrows, math and box drawing. Every character is half the font size wide and nothing
turns into a ligature, so an agent can size a label exactly and draw tables and charts in
ASCII art. The system's fonts are a fallback for other scripts. The
annotated image is saved next to the original capture, which is never changed.

## Demo games

Four small games in `examples/` show the tools on different kinds of game. Each file starts
with a walkthrough of what an agent can do with it. `tests/demos.rs` follows those
walkthroughs in CI, so they stay true.

| Example | The game | What it shows |
|---|---|---|
| `menu_ui` | Main menu → settings (text field, slider, checkbox, a scrolling list of 30 levels) → HUD → pause menu | Reading widget state, clicking classic and widget buttons, scrolling, typing, UI diffs, checking results |
| `arena_2d` | Top-down 2D: collect coins and dodge patrolling enemies | Pausing, frame stepping with scripted input, recording values per frame, stopping on a condition, the game's log, and reading a game that exposes nothing on purpose: it only derives `Reflect` |
| `fps_3d` | First-person room: shoot targets, open a door, reach the exit | Cameras, `aim_at`, clicking 3D objects with `click_entity`, stepping a walk |
| `quest_3d` | Third-person castle courtyard: dodge goblins, find the Ring of Opening, open the gate (the screenshot at the top) | The default state snapshot of a reflected game, mesh picking, setting up a test with the game's own `teleport` cheat, the log as a record of a run, annotated captures |

Each opens a window you can play with a keyboard and mouse, and an agent can play the same
window over MCP at the same time. Two flags run them without a window, the way an agent runs
a game in CI:

```sh
cargo run --example quest_3d --release                    # a window: play it yourself, or let an agent
cargo run --example quest_3d --release -- --offscreen     # no window: GPU rendering into an image, screenshots work
cargo run --example arena_2d --release -- --no-render     # no window, no GPU, no screenshots
cargo run --example headless --release                    # the minimal reference host, heavily commented
```

Controls: `menu_ui` is played with the mouse (Esc pauses during play). `arena_2d` and
`quest_3d` move with WASD or the arrow keys, and R restarts after the game ends; in `quest_3d`,
click the chest. In `fps_3d`, click into the window to capture the mouse, look with the mouse,
walk with WASD, shoot with the left button, open the door with E, and release the mouse with
Esc.

A fifth example, `physics_3d`, needs the `physics_debug` feature: crates and a barrel slide
down a ramp, and the physics debug view shows the colliders. The barrel's collider is a box,
a bug you can only see that way. Space drops a crate, R resets, C shows the colliders.

```sh
cargo run --example physics_3d --release --features physics_debug
```

![A frame of the physics_3d demo taken with the physics debug view and annotated by an AI agent: every collider is drawn in cyan over its mesh, the barrel's collider is a box around the cylinder, a dashed red box and the label "cylinder mesh, box collider, spin stays ≈ 0 rad/s" point at it, a caption reads "Bug: the barrel slides down the ramp instead of rolling", a box-drawn table lists the barrel's spin and position measured with step_frames, and a stamp names the game and its commit, the time in UTC, the harness version and the annotating model](./docs/screenshots/physics_3d-annotated.png)

Above: an agent's find in `physics_3d`. Played normally, the barrel looks fine. It slides
down the ramp with the crates, and it's easy to miss that it never rolls. The agent paused
the game, reset the yard and stepped it frame by frame (`step_frames`). Then it took one
capture with `debug_views: ["physics"]`, which draws every collider over its mesh: the
barrel's collider is a box, not a cylinder. `game_state` confirms it. The barrel's `spin`
stays near 0 while it slides, and it comes to rest just past the foot of the ramp. The
table is ASCII art in the annotation font: monospaced, so the box-drawing lines join. The
physics collider gizmos are on for that one capture only, and the game's own view is unchanged.

## Running without a window (headless)

For automated runs you usually don't want a window. The harness supports two headless setups:

- **Rendered headless.** The game renders into an offscreen image instead of a window. All
  the tools work, screenshots included, and the agent's mouse cursor is drawn into captures.
  This needs a GPU.
- **Render-less.** No graphics at all: no GPU, no Vulkan. UI layout, clicks, input, time
  control and the world tools all work; only screenshots don't.

```rust
use bevy_mcp_harness::{BevyMcpHarnessPlugin, McpHarnessConfig, OffscreenMode, DEFAULT_OFFSCREEN_SIZE};

app.add_plugins(BevyMcpHarnessPlugin {
    config: McpHarnessConfig {
        offscreen: OffscreenMode::Owned(DEFAULT_OFFSCREEN_SIZE), // render into a 1280×800 image
        no_render: false,                                        // true: no GPU at all
        ..McpHarnessConfig::from_env() // reads --mcp-port N, --no-render, --no-listener, …
    },
});
```

You choose Bevy's plugins for a headless app yourself: no winit, and no render plugins in
render-less mode. [`examples/headless.rs`](examples/headless.rs) shows both setups, with a
comment on every line that matters, and
[`examples/shared/host.rs`](examples/shared/host.rs) is the same setup in a compact form.

## Playtests from a file

With the `agent` feature, a playtest is a TOML file, and the game plays it itself
([ADR 0025](docs/agents/adr/0025-in-process-playtest-agent.md)). The file holds the goal, the
model and its parameters, the budget and the tools:

```toml
[playtest]
name = "settings-volume"
goal = "Open Settings, set the volume to about 80%, and report whether it took."

[model]
provider = "scripted"   # the model providers (Ollama, OpenAI-compatible, …) come next
model = "script"
temperature = 0.0
seed = 1

[[model.script]]
calls = [{ tool = "click_node", arguments = { text_contains = "Settings" } }]

[budget]
max_turns = 20
max_seconds = 300
```

```sh
cargo run --example menu_ui --features agent -- --no-render --no-listener \
    --playtest tests/playtests/menu_settings.toml
```

The agent runs in the game's process and speaks MCP to it over an in-memory pipe, exactly as an
external agent does over HTTP, so no port is opened. Its run folder gets:
- `agent/report.json`: the verdict (`pass`, `fail`, `blocked`), a summary, the steps and the
  findings;
- `agent/transcript.jsonl`: every turn;
- `agent/agent.json`: the model, turns, tokens per turn and in total, wall time, why it
  stopped;
- `run.json`'s `playtest` section, and the agent's `usage`.

The game exits with the verdict: 0 pass, 1 fail, 2 blocked. The same file can be run again on
the next build, or many times at once. `provider = "scripted"` plays the calls written in the
file, which tests a playtest's plumbing in CI without a model.

Every run, with or without this feature, also writes `calls.jsonl`: each MCP call from any
client, with its arguments and what it answered. Large text and every image are kept in
`calls/`.

## Making your game easy for an agent

The harness works with any Bevy game. A few habits make agents noticeably better at yours:

- **Register a state snapshot.** `McpHarnessConfig::state_snapshot` is a function that
  returns a JSON summary of the game: current screen, score, health, player position. This is
  what `game_state` serves. With it, the agent checks results against facts, not pixels.
  Without one, `game_state` shows your `States` (derive `Reflect` and call
  `app.register_type_state::<S>()`) and your reflected resources.
- **Pass the log layer to `LogPlugin`** (see [Quickstart](#quickstart)), and log what goes
  wrong. When something looks off, an agent reads `logs`, and a `warn!` that names the
  problem saves it a lot of guessing.
- **Derive `Reflect` on the types an agent should see** (`#[derive(Reflect)]`,
  `#[reflect(Component)]` or `#[reflect(Resource)]`, then `app.register_type::<T>()`).
  `inspect` can't read types that skip this.
- **Offer test shortcuts as your own tools.** The harness has no tool that rewrites the world:
  an agent plays your game the way a person does. A teleport, a level skip or god mode is a
  method you register (`register_game_method`) with a tool that calls it (`HarnessTool`),
  typed and named by you; replay runs it again at the frame it ran.
- **Observe clock transitions when networked.** `HarnessTimeEvent` (`Paused`, `Resumed`,
  `SpeedChanged`) fires whenever MCP `time_control`/`step_frames`, turn-based
  `input_sequence`, F4 overlay, or F5 quick capture changes `Time<Virtual>` — attach an
  observer to mirror pause/resume to a game server or real-time audio.
- **Name things.** A `Name` component on a widget or an entity gives the agent a stable handle
  to use: `click_node {"text_contains": "name_field"}`.
- **Use real widgets.** Classic `Button` + `Interaction` buttons and the `bevy_ui_widgets`
  widgets are recognized automatically. For a UI built some other way, tell the harness
  what is clickable with `McpHarnessConfig::clickable`.

## Adding your own tools

Your game can add its own actions and queries, for example "start level 3" or "give the
player 100 gold", without forking the crate. There are two halves: a method that runs
inside the game with full `World` access, and optionally an MCP tool that calls it.

```rust
use bevy::prelude::*;
use bevy_mcp_harness::{
    register_game_method, HarnessClient, HarnessTool, McpHarnessConfig, MethodResult,
};

// 1. A method that runs inside the game, with `&mut World`.
fn give_gold(In(params): In<Option<serde_json::Value>>, world: &mut World) -> MethodResult {
    let amount = params.and_then(|p| p["amount"].as_u64()).unwrap_or(0);
    world.resource_mut::<Gold>().0 += amount;
    Ok(serde_json::json!({ "gold": world.resource::<Gold>().0 }))
}
register_game_method(&mut app, "game/give_gold", give_gold);

// 2. An MCP tool for it. Arguments are typed; their schema is generated for the agent.
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct GiveGoldArgs {
    /// How much gold to add.
    amount: u64,
}

let config = McpHarnessConfig {
    extra_tools: vec![HarnessTool::new(
        "give_gold",
        "Add gold to the player's purse. Returns the new total.",
        |client: HarnessClient, args: GiveGoldArgs| async move {
            client.call("game/give_gold", serde_json::json!({ "amount": args.amount })).await
        },
    )],
    ..McpHarnessConfig::from_env()
};
```

`examples/headless.rs` has a complete, working example: the `game/demo_button` method and the
`demo_button` tool. A method can also declare a precondition
(`register_game_method_with_precondition`), which `plan_check` reports to the agent before it
tries the call.

### Saving and loading

A save state lets an agent set up a situation once and retry from it. The harness can't save
your game for you, since only your game knows what its state is. It can expose your own save
and load, though: register `game/save` and `game/load` methods that call your game's
serialization, and add `save_state` / `load_state` tools for them as above. The agent can then
save before a risky step, try it, and load to try again.

Other options on `McpHarnessConfig`:
- `tool_profile`: which built-in tools a session lists at first (see
  [What an agent can do](#what-an-agent-can-do)).
- `client_info_host`: extra mode flags shown by `client_info`.
- `auth`: the MCP token (`McpAuth::Token`, the default; `Fixed`; `None`).
- `mcp_listener: false` (`--no-listener`): no port at all; the tools still run in-process
  for the playtest overlay and the recorder.
- `disabled_tools`: hides built-in tools that make no sense for your app.

See [AGENTS.md](AGENTS.md) and the crate docs for the rest.

## How it works

```text
 AI agent ──MCP──▶ MCP server (127.0.0.1:15710/mcp) ──channel──▶ the harness's methods ──▶ your Bevy World
                   tools: ui_tree, click_node, …                game/ui, game/mouse, …
                   runs on its own thread, token required       run inside the game's frame, after Last
```

- **The harness's methods** (`game/ui`, `game/mouse`, `game/screenshot`, `game/time`, …) are
  Bevy systems with `&mut World`, run once per frame right after `Last`. Every read and write
  of the game world happens in them, inside the game's normal frame.
- **The MCP server** is what agents connect to, and the harness's only listener. Each tool is
  a thin wrapper that sends a request to a method over an in-process channel. Each call times
  out after 30 seconds, so a frozen game gives the agent an error instead of a hang.
- **No BRP.** The harness doesn't add the Bevy Remote Protocol or put anything on it
  ([ADR 0020](docs/agents/adr/0020-mcp-only-own-dispatch-no-brp.md)). If your game adds
  `bevy_remote`'s HTTP plugin itself, that is its own, unauthenticated, server.
- **Input is real.** Keys, mouse buttons, mouse movement and gamepad state are sent as the
  same events the operating system or a controller would produce. Your game's input code,
  bindings, dead zones and `just_pressed` all behave exactly as they would for a person.

The full method reference, the playtesting playbook and the design records live in
[docs/agents/skills/playtest.md](docs/agents/skills/playtest.md),
[AGENTS.md](AGENTS.md) and [docs/agents/adr/](docs/agents/adr/README.md).

## Installation details

### Cargo features

Only `record` is enabled by default (`default-features = false` turns it off).

| Feature | What it enables |
|---|---|
| `render_debug` | Debug views in screenshots: depth, normals, motion vectors, wireframe, the deferred buffers, and `ids` — every 3D mesh in a flat colour that names its entity, with each one's pixels in view, saved as a 16-bit PNG (`debug_view` / `debug_views`). Pulls in `bevy_dev_tools`, `bevy_pbr` and `bevy_gizmos`. |
| `physics_debug` | The `physics` debug view: a screenshot with Avian3D's collider gizmos (the outline of every collider's shape) drawn over the scene. Your game needs avian3d 0.8 on f32 (the default; `physics_debug_f64` for f64) and adds avian's `PhysicsDebugPlugin` itself; the harness turns its gizmos on for the one capture and back off. Without the plugin the view says what to add. |
| `physics_debug_f64` | The same `physics` view for a game on avian3d's `f64` precision (`parry-f64`). Use it instead of `physics_debug`, never with it. |
| `record` | Session recording and replay, **on by default** (a run that wasn't recorded can't be played again; `--no-record`, or `default-features = false`, turns it off): every run writes every frame's input (keyboard, mouse, gamepads, touch, gestures, IME, file drops), frame time, pause, every tool call (with the session, client and identity that made it) and notes to the run folder's `recording/`; `--replay <dir>` plays it back in the same build and stops at the first frame where your game's digest (`record_digest`) differs. Notes from a person or an agent (`game/note`, the `read_notes` tool). `run.json` says what kind of run it was (`kind`: `agent, headless`, `agent, windowed`, `person, windowed`, `agent + person, windowed`, `replay`) and who took part. Each run's folder (`mcp_harness/runs/<ms>-<port>/`: `run.json`, `log.txt`, captures, notes, the recording) is written uncompressed; `scripts/pack-run.sh <run folder>` packs a finished one into a single `.tar.zst` to keep or send. |
| `overlay` | The playtest overlay, for a person playing alongside an agent (or alone): **F5** captures every debug view at once while you play (the game pauses for it and resumes); **F4** pauses the game and opens a panel to step, capture, and write notes for the agent on runs and captures (in an editor beside its Markdown preview, with links to things in the capture; Ctrl+Enter adds it, Esc puts it away); F4 and F5 are defaults: its Keys… menu rebinds them to any key (with Ctrl/Shift/Alt), mouse button, wheel direction or gamepad button, and every key in the overlay to taste, kept for the next start in `assets/bevy_mcp_harness.toml` with the UI and text sizes (or `--overlay-key`, `--quick-capture-key`, `overlay_bindings` in the config); every button has a tooltip with its key, which stays put while you move onto it (a click anywhere else dismisses it); a click on any label, tooltip or component printout copies it to the clipboard (a printout as Markdown; a click anywhere else, or on the "Copied" notice itself, dismisses that notice, which hides and blocks what's under it); `--overlay-scale 1.5` (or `overlay_scale` in the config) makes it larger on a high-DPI monitor, and its Display section changes the UI size and the text size while you play, kept for the next start; for visual comfort and photosensitive players, the window goes black while the debug views are captured instead of flashing their colours (on by default; its toggle, `--no-capture-blackout` or `capture_blackout: false` turns that off); its **Tools…** menu lists every MCP tool the game serves (as an agent finds them, with descriptions, arguments, schemas and the server's instructions) and calls any of them with JSON arguments — a person can do what an agent does, and see what an agent is given; the agent can post a panel of its own (HTML or Markdown, with buttons) with `post_instructions` and wait for the answer with `wait_for_human`. Built with [bevy_markup](https://github.com/nchashch/bevy_markup); implies `record`. Every note is also kept in the run folder's `notes.jsonl`. Its **Runs** view lists every run with how it ended, its name and notes and capture thumbnails, and packs one into a `.tar.zst` or replays it (the game restarts with `--replay`); a capture opens full-window (Ctrl+wheel zooms in on it, the wheel or a right-drag moves it, Ctrl+0 fits), beside its notes, where a person picks what it shows (with the values its components held on that frame), notes it after the fact and captions it. Every note is attached to the run, a capture, or entities in a capture. Capture takes the plain view, plus ids (which makes picking in the capture pixel-exact, with outlines along each thing's shape), depth, normals and wireframe with `render_debug` and the collider view with `physics_debug`: try `cargo run --release --example quest_3d --features playtest`. Experimental. |
| `playtest` | Everything for a person's playtest in one flag: `overlay` (with `record`) and `render_debug`. An avian3d game adds the physics view too: `--features playtest,physics_debug` (or `physics_debug_f64`). |
| `agent` | The in-process playtest agent: `--playtest <file.toml>` plays a declarative playtest inside the game (see [Playtests from a file](#playtests-from-a-file)). |
| `fuzzing` | The crate's own test and fuzzing helpers. Games don't need this. |
| `hotpath`, `hotpath-alloc` | Profiling with [hotpath](https://hotpath.rs): every system the harness schedules, and bevy_markup's pipeline, measured by time (or allocations); each example prints the report on exit. Without them hotpath isn't a dependency. |

The crate depends on Bevy with `default-features = false` and only the features it uses, so
it doesn't pull winit or Wayland into a headless server. Your app picks the rest of Bevy's
features itself.

On Linux, every Bevy 0.20 app that uses `bevy_remote` (the harness still uses its
reflection helpers) needs the ALSA headers
(`libasound2-dev` on Debian/Ubuntu) to compile, this crate included. That comes from inside
Bevy; no audio is ever started.

### Bevy compatibility

| bevy_mcp_harness | Bevy |
|---|---|
| 0.5 | 0.20 |
| 0.4 | 0.20 |
| 0.1 – 0.3 | 0.19.1 or later 0.19.x (not 0.19.0) |

### Ports

- **MCP:** 15710, the harness's only port. Change it with `--mcp-port N`. It must never be
  15703, which Bevy's render sub-app uses for BRP in a game that adds `bevy_remote`.
- **Several game instances on one machine:** a game whose port is taken listens on the next
  free one (up to 16 ports from the configured one: 15710-15725), and its log, `client_info`
  and run folder name say which. An agent finds the games by probing from 15710 up. A
  non-default port gets its own token file (`mcp_token-<port>`); every run has its own folder
  anyway. A launcher that assigns ports passes `--mcp-port N --mcp-port-exact`: a taken port
  then fails instead of moving.
- **The game's own ports** (a server's game port, BRP) are the game's to choose; put them in
  `McpHarnessConfig::ports` and `client_info` reports them.

## Security

Use the harness only in development and QA builds, and only while you need it.

- **The MCP server listens only on `127.0.0.1`.** Other machines can't reach it.
- **It requires a bearer token.** Any web page open in your browser can send requests to
  localhost ports; without the token they get 401. The token comes from
  `BEVY_MCP_HARNESS_TOKEN`, or is generated at start and written to `mcp_harness/mcp_token`,
  readable only by you. It also rejects requests with a foreign `Host` header (403), which
  stops DNS-rebinding pages.
- **The harness adds no BRP.** Bevy's `bevy_remote` HTTP server has no authentication and
  checks none of the `Content-Type`, `Origin` or `Host` headers, so any web page can drive a
  game that adds it. If your game adds it, that is a decision about your game, separate from
  the harness.
- **The playtest overlay's agent panel** (feature `overlay`) is markup an agent sends,
  rendered in your game: it loads only from the embedded asset source (no network, no other
  sources, no paths out of it), and its buttons reach the agent as notes, never your game's
  own handlers.

Every request is treated as untrusted input. Malformed parameters get an error, never a crash.
The test suites send hostile input to every method and tool. Fuzzers run nightly, and mutation
testing runs weekly ([ADR 0012](docs/agents/adr/0012-robustness-testing-property-fuzz-mutation.md)).

## Status

The crate is young: `0.x`, and breaking changes are possible between minor versions. Check
[CHANGELOG.md](CHANGELOG.md) before upgrading. Screenshots are tested on NVIDIA/Vulkan and in render-less mode. For an example
of the harness in use, see [this repo](https://github.com/nchashch/p19).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

The bundled Iosevka font (`assets/fonts/`, compiled in for annotation text) is under the SIL
Open Font License 1.1: [assets/fonts/LICENSE-Iosevka.md](assets/fonts/LICENSE-Iosevka.md).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
