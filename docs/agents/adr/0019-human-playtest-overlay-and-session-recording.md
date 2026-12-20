# 19. A human playtest overlay and session recording ("centaur" mode)

Date: 2026-12-18

## Status

Accepted; a first version is implemented on the `feat/interactive` branch (features `record`
and `overlay`; see "First version" at the end). The user asked for this direction on
2026-12-18; this record works out what the overlay is, how it uses the existing tools, and
what has to be settled before the first slice.

Related:

- **Here:**
  - ADR 0009/0010 (debug views on captures);
  - ADR 0011 (full-resolution captures and their sidecars);
  - ADR 0013 (time control and world access);
  - ADR 0014 (tool groups and per-session state);
  - ADR 0018 (the shared SVG sanitizer, the precedent for treating agent-written
    documents as hostile);
  - ADR 0020 (MCP only, on the harness's own dispatch; no BRP), which this record depends
    on: the agent panel renders agent-written UI, so who can reach the tool surface matters.
- **bevy_playtest_recorder:** ADR 0001 (hybrid playtesting: record, classify,
  investigate) and its prototype, commit `256f636`. This record supersedes that crate's
  plan to stay separate. Its findings carry over (below).
- **bevy_markup:** `src/md.rs` and the template engine (`src/template.rs`), which the
  overlay would render with; the `text-input` feature.

## Context

The harness gives an agent a set of tools: captures with every debug view, pause and exact
frame steps, the entity and UI tables, `find`/`inspect`/`set`, input mocks, logs. A human
playtester needs most of the same: stop the game, look at the entity that misbehaves,
capture the frame with everything an investigator would want, and say what was wrong.

bevy_playtest_recorder was started to serve the human side as its own crate. Its
prototype answered the questions that decided whether it could work:

- **The recorder's keys can be hidden from the game.** `MessageMutator` rewrites
  `KeyboardInput`, `MouseButtonInput`, `MouseMotion` and their `WindowEvent` mirrors in
  `First`, before `PreUpdate` reads them. The game never saw F9, live or on replay.
- **A session replays exactly** when gameplay runs in `FixedUpdate` from a seeded RNG:
  inputs and frame times recorded per frame, a game-supplied digest compared every 60
  frames. 1078 windowed frames replayed with 18/18 digests matching.
- **serde_json needs `float_roundtrip`.** Without it a digest read back from the file was
  one ulp off the live value in about one run in five.

Building it there meant writing a second capture pipeline, a second time controller and a
second entity table, which the harness already has, tested and fuzzed. Every finding a
human made would also be in a format an agent could not reproduce with its own tools.

The user added bevy_markup as a path dependency of the harness on 2026-12-18
(bevy_markup's harness dependency became a dev-dependency in its commit `db515dc`, so
there is no cycle).

## Decision (proposed)

Move recording and a human overlay into the harness, behind features, as a "centaur"
mode: a person operating the agent's tool surface by hand, and talking to an agent
through it.

### Two features, both off by default

- **`record`**: the session log, input recording, replay, digests. No bevy_markup. It is
  useful without a human: an agent-only headless run becomes a file that replays.
- **`overlay`**: the in-game interface. It implies `record` and turns on
  `dep:bevy_markup` with bevy_markup's `text-input`.

A headless, agent-only build enables neither and compiles exactly what it compiles today.
`bevy_markup` becomes `optional = true` (it is a plain dependency in the working tree now).

Runtime configuration goes in `McpHarnessConfig`, in fields that exist only under their
feature: `overlay: OverlayConfig` (the key, default F4; the other keys) and
`record: RecordConfig` (`Off`, `Record { dir }`, `Replay { dir }`, read by `from_env` from
`--record` / `--replay <dir>` as in the prototype). Every new field is a semver promise
(AGENTS.md); the CHANGELOG entry marks them **Breaking** like the last ones.

### The overlay operates the tools; it never reimplements them

Each overlay action is a request on the harness's own dispatch channel (ADR 0020: a
method name, params, a client key and a reply channel), the one the MCP server sends on.
The request runs the same handler an agent's call runs, in the same schedule. So:

- **Capture** is `game/screenshot` with `debug_views` (every view the build has:
  `depth`/`normals`/`wireframe` with `render_debug`, `physics` with `physics_debug`). The
  person's capture has the same sidecar, entity table and UI rects as an agent's.
- **Pause, step and resume** are `game/time`.
- **The selected entity's panel** is `game/inspect`.
- **A note** is a new method, `game/note` (below), which an agent can also call.

The overlay has no capture, time or inspection logic of its own. A tool added to the
harness becomes available to the overlay by adding a button, and a finding made by hand
is in the agent's terms from the start. Each request carries `client: "human"`, so the
per-client state (ADR 0014) keeps the person's reads apart from every MCP session's.

The channel is in-process, so this works with every network listener off (below).

### What the overlay does (first slice)

- **F4** pauses `Time<Virtual>` (only if it was running, as in the prototype) and opens
  the overlay; F4 again closes it and resumes. Frame-step buttons sit in its toolbar.
- **Select mode:** the entity under the pointer is outlined (the nearest non-UI picking
  hit, climbed to its nearest named ancestor, as in the prototype); a click selects or
  deselects it. Selected entities get a second colour.
- **Capture** takes the debug-view capture above and lists the written files.
- **Note:** a text box. Sending it calls `game/note` with the text, the selected entities
  and the latest capture's path.
- **Messages from the agent:** a panel showing the agent's instructions (below).

The overlay's markup and style are bundled into the binary (`include_str!`, like the
guides), so a host ships no assets for it.

### The overlay is invisible to the game and to the tools

The harness's own cursor overlay already polluted host queries (AGENTS.md's
`register_game_method` gotcha); a full interface would be worse. Rules:

- **A marker, `HarnessOverlay`, on the overlay's root.** `game/ui`, `entities_on_screen`,
  `click_node`, `click_entity` and the capture tables skip it and its descendants.
  `tests/network.rs`'s `mcp_tools_do_what_they_say` checks a tool with the overlay open.
- **Captures don't show it.** The overlay is hidden for the capture frame and shown again
  on `ScreenshotCaptured`, the restore pattern the camera and physics captures already
  use.
- **Its keys never reach the game**, by the prototype's `MessageMutator` rewrite: F4 and
  the other keys become `KeyCode::Unidentified`, and in select mode a left click becomes
  `MouseButton::Other(u16::MAX)` (bevy_picking skips it) with motion zeroed.
- **Typing in the note box** is the hard case. bevy_ui_widgets' text input reads
  `KeyboardInput` through `bevy_input_focus`'s `FocusedInput` dispatch, so the messages
  must not be rewritten while the box has focus. The game reads `ButtonInput<KeyCode>`,
  which `keyboard_input_system` fills from the same messages. The proposal: while an
  overlay field has `InputFocus`, clear `ButtonInput<KeyCode>` after `InputSystems`. The
  game is paused, so `FixedUpdate` doesn't run, but `Update` systems that read keys do.
  A game that reads `KeyboardInput` messages directly still sees the typing; that is a
  documented limit until the first slice shows whether it matters.

### The session log (`record`)

The prototype's format moves over: a `session.json` header (format version, game, build
hash, seed, digest interval) and one JSON line per frame (`dt_ns`, inputs, entries,
digest every N frames). The game hooks stay as they were: `record_message::<M>()`, a
digest hook, a describe hook, and the seed resource. Additions:

- **Tool calls are entries.** Every request on the dispatch channel is logged with its
  method, params, client (`human` or `mcp-<n>`) and the frame it ran in. An agent's
  run is then as reviewable as a person's.
- **Injected input is recorded like real input.** The mocks write `KeyboardInput` and
  friends in the dispatch schedule after `Last`; the recorder reads them in the next `First`. Replaying an
  agent's session needs no knowledge of the tools.
- **Notes are entries**: `game/note` writes the text, the selected entities' snapshots
  (reflected components, name path, the describe hook's text) and the capture path.

Replay drives `ManualDuration` from the recorded frame times, refuses another build, and
ends at the first digest mismatch, as in the prototype. Tool calls are not re-executed on
replay: their effects are in the recorded inputs, except `game/set` and `game/time`, which
change state directly (open question 1).

### The agent ↔ human channel

New MCP tools in a `human` group (ADR 0014):

- **`post_instructions {markup}`** shows a panel in the overlay: Markdown, or bevy_markup
  HTML for richer content.
- **`read_notes {}`** returns the person's notes and panel button presses since this
  session's last read (the `game/logs` cursor pattern, per session).
- **`wait_for_human {timeout_s}`** blocks until a note or a press arrives, or the timeout
  (capped, as `wait_until` is). MCP has no way to wake an agent; this is the long poll.

**The panel is rich, and limited to what it needs.** Escaping everything would throw away
what makes the panel useful: showing the person a capture, an annotated screenshot, a
camera view, or one of the game's own assets (a sprite, a level template, a UI piece) to
explain something, and giving them ad-hoc buttons ("is this the goblin you meant? yes /
no"). Rendering agent markup with everything the app allows is not safe either, even
behind ADR 0020's token: the agent holds the token legitimately and can be
prompt-injected by game text, logs or a web page it read.

What bevy_markup already enforces for any content (`src/template.rs`):

- `{% include %}`, `extends`, `import` and `from` resolve inside the asset root: a path
  that escapes it is refused (bug_0087; Bevy's `read_asset_bytes` would otherwise read
  it). The exception is an app that sets `AssetPlugin::unapproved_path_mode` to `Allow`.
- `http://` and `https://` sources are refused (review_0003 G19); `<img>` refuses any
  `://`.
- Other named asset sources stay usable: `embedded://`, and any source the app registers
  (a save-game or user-data source, for instance).

What that leaves open for agent markup:

- an app's `Allow` setting extends to the agent: with it, an include reads any file on
  disk, and a capture hands it back;
- named sources the app registers for its own data are reachable;
- `data-on-click` elements fire the game's own signals or the overlay's, including those
  in a game template the agent includes;
- markup can draw controls that pass for the harness's.

So the panel renders with these limits:

- **The asset root, always.** Panel markup is resolved as if `unapproved_path_mode` were
  `Deny`, whatever the app sets: that setting is the game's choice for its own content,
  and it doesn't extend to text an agent writes.
- **Three sources and no others:**
  - the default asset source, so the panel can include the game's templates and show its
    images;
  - the harness's embedded partials (`embedded://bevy_mcp_harness/panel/`), such as a
    button macro that answers the agent and a frame for a capture;
  - the screenshots directory, as a named source the harness registers (it sits outside
    `assets/`), for captures and annotated captures.
  
  Every other named source is refused, and network sources already are.
- **Bounded work:** bevy_markup's template limits (`HtmlTemplateLimits`) and a size
  bound on the markup.
- **A camera view** is a harness-defined element naming a camera, drawn from a render
  target the harness owns, like the capture path's.
- **Signals in a harness namespace only, across the whole rendered panel**, included
  content too. A press goes to the agent as an event (`read_notes` /
  `wait_for_human`), never straight into the game; a game template's own hooks do
  nothing in the panel. The agent then acts with its normal tools, which are logged and
  recorded, so ad-hoc buttons are "ask the person to choose", not a second way into the
  game.
- **The panel is framed as the agent's** (a fixed header the markup can't style or
  cover), so its content can't pass for the overlay's own controls.

These need support in bevy_markup, per document rather than per app:

- an allowlist of asset sources for includes and images;
- `Deny` for unapproved paths regardless of the app's `AssetPlugin` setting;
- a signal namespace filter that applies to included content.

They also need a way to render the agent's markup, which is a string in memory: includes
are resolved today when a template is loaded from a file, and whether that path serves an
in-memory document is the first thing to check in slice 3. The harness's `pure` fuzz
target gets a branch for the panel's markup checks.

### Network exposure, and outside testers

ADR 0020 makes MCP the harness's only listener, with a bearer token, and takes the
harness off BRP. On top of that, `McpHarnessConfig` gains a switch to open no listener at
all. The overlay and the recorder still work (the dispatch is in-process), and the
session goes to disk.

That is the only acceptable way to give the overlay to someone outside the team. A token
keeps a web page out, but a tester's build would still be serving the game's internals
to anything holding it, and an outside tester has no agent to connect. The rule "never in
a player-facing build" stays; the README states the listener-free mode as the exception
for test builds.

### Out of scope

- The classifier (a Nimble-type model reading sessions) and the escalation pipeline: they
  consume the session files and live outside the harness.
- Voice notes and transcription.
- Gamepad, touch and cursor-position recording (the prototype's gaps remain).

## Consequences

- One tool surface for people and agents; a person's finding comes with an agent-grade
  capture and a replayable session.
- The prototype's code moves here and bevy_playtest_recorder is retired (or kept as the
  experiment's record).
- **The harness and bevy_markup move together.** Every Bevy upgrade needs both;
  publishing the harness needs a released bevy_markup version next to the `path`.
- **Build weight and test matrix:** `overlay` adds bevy_markup and its text stack. CI
  checks the crate with no features, with `record`, and with `overlay` (and with the
  render features, for the capture button).
- **New network-facing surface:** `post_instructions` renders agent markup in the game
  process, `game/note` takes free text. Both get hostile-input coverage by the existing
  suites (ADR 0012), and the panel's markup checks a fuzz branch.
- `AGENTS.md`, the README and the playtest guide gain the centaur mode once the first
  slice lands.

## Implementation order

1. **`record` without the overlay:** port the prototype's format, recorder, replay and
   hooks; log tool calls as entries. Verify with the prototype's test, re-hosted, and an
   agent's `tests/demos.rs` run replayed with matching digests.
2. **`overlay`, first slice:** F4 pause, select mode with outlines, capture with all
   views, the note box, `game/note`. Verify on `arena_2d` in a window, and over MCP that
   the overlay is absent from `ui_tree`, `entities_on_screen` and captures.
3. **The agent channel:** the `human` group, the per-document panel limits in bevy_markup,
   the panel.
   Needs ADR 0020's authentication first.
4. **No listeners**, with a test that no port is bound.

## Open questions

1. **Replaying agent time control and `game/set`.** Recorded frame times capture a step
   (it is `ManualDuration`), but `game/set` writes the world directly. Replay could
   re-issue it at its frame, or a session with a `set` could be marked not replayable.
2. **Keyboard isolation while typing** (above): is clearing `ButtonInput<KeyCode>`
   enough for real games?
3. **The windowed pointer is shared** (a known limit): with the overlay open, the agent
   and the person move the same `PointerId::Mouse`. Should agent pointer tools refuse
   while the overlay is open?
4. **Where the overlay is drawn in offscreen mode:** nowhere a person sees. Is the overlay
   windowed-only, or is it also useful as a capture of what the person would see?

## First version

Implemented as `src/record/` (feature `record`) and `src/overlay/` (feature `overlay`); the
current behaviour is in AGENTS.md, "Recording and the playtest overlay". What building it
settled:

- **Markup the agent sends from memory does get its includes resolved — through the
  loader only.** bevy_markup has no public way to build an `HtmlTemplate` from a string, so
  `game/panel` writes the markup into the embedded asset source
  (`embedded://bevy_mcp_harness/panel/<seq>.html`) and loads it. `{% include %}` then
  resolves under the loader's rules, *within the embedded source*: an embedded partial
  includes (tested), the game's files in the default source don't (`/x` and `../../x` both
  stay in `embedded://` and fail to load — tested), and the harness refuses any other
  `scheme://` before loading. So "the asset root, always" holds by construction, but the
  panel can't yet show a template from the game's own assets; that needs a way to name the
  default source from an embedded template, or a bevy_markup API taking a string and a base
  path.
- **The overlay is one more caller of the methods.** Its buttons call `game/time`,
  `game/screenshot` (once per available view, then a poll so the sidecar exists),
  `game/note`, through the same dispatch as MCP, named `human` in the session — no second
  implementation of pause or capture.
- **Input isolation works by rewriting, plus emptying `ButtonInput` while open**, as
  bevy_playtest_recorder found; opening releases held keys with real messages so a replay
  agrees. Only releases are recorded while the overlay is open.
- **Hiding it from captures needs a frame**: a plain capture waits one frame whenever the
  overlay is installed, and the overlay hides while a capture is in flight. Checked live: a
  capture with the overlay open is byte-identical to one without.
- **Found on the way**: a Markdown `<button>` alone on a line is lost (CommonMark makes it
  paragraph text, which bevy_markup builds as text); the schema compactor dropped any
  argument named `format`; the overlay uses the bundled Iosevka (bevy's default font lacks
  `·`).
- **The key is F4**, not F1: bevy_dev_tools' render-debug overlay cycles views on F1 and
  opacity on F2, and its picking-debug example uses F3. F4 is free in Bevy's own tools (Alt+F4
  is the window manager's).
- **Signal ordering** needed a public set in bevy_markup: `HtmlSignalSystems` (`PreUpdate`,
  after picking), where `enter`/`leave` are now written and by whose end the picking
  observers' click/press/release/submit are too. The filter runs after it, so every pointer
  signal is renamed before a game's `Update` reader. Only clicks and submits on the panel
  become notes.
- **Open**: an activation (`HtmlFocus::activate`) is emitted where the game calls it, so one
  the game triggers itself on a focused panel element can be read before the rename.
- **Pointing at things moved from the live game to captures** (2026-12-20, by the person
  using it). Select mode — click the game to select, then Note… — was dropped with the
  controls' Note…: it took four steps while playing, hid the scene behind the editor, and
  picked by the game's picking or a ray cast. A capture is one key (F5: pause, every view,
  resume) and is annotated later, beside the frozen frame: the ids view picks exactly what
  is drawn, and the capture keeps what each entity held (`components` in its sidecar, by
  default the game's reflected components, whole; types a game marks with the reflect
  attribute `@bevy_mcp_harness::Salient` always), so the values survive into notes and
  other runs. Captures can be captioned; the file keeps its time and view in its name, and
  the sidecar keeps the time too.
- **The overlay's inputs are bindings** (asked for by the person using it, "like in WoW"):
  F4 and F5 collided with games that use them, and a person playing with a gamepad or a
  mouse with side buttons wants those. Two slots per action, set in the overlay by pressing
  the input, kept in a file beside the runs that wins over the host's config; the host's
  config is what Reset to defaults returns to.
- **A black screen during captures, as an accessibility option** (asked for by the person
  using it). In a window the debug views flash on screen for the frames a capture takes.
  With `capture_blackout` (the overlay's toggle) the window's cameras draw into an image for
  those captures and a black camera draws the window; off by default, since the agent's
  captures are the same either way and the curtain costs a texture the window's size.
