# Playtesting prototype_19 with the bevy_mcp_harness

Moved out of the playtest guide (`playtest.md`, which agents read through `read_guide`): what
follows applies only to prototype_19, the app the harness was extracted from, and it names
that app's own methods. It is kept for whoever tests that app; nothing here is generic.

## prototype_19 specifics

The harness was extracted from prototype_19 (`p19`, a Bevy 0.19 multiplayer
game: client/server over lightyear, Avian physics, bevy_enhanced_input,
bevy_markup UI, Steam Deck as min-spec target). The learnings below only apply
when testing *that* app (or one sharing its architecture); they are kept here so
the generic sections above stay clean and nothing learned is lost.

### Launch flags and modes (p19's own CLI, read pre-sync by `p19-client`)

| Configuration | Launch flags | Renders? | Screenshots? | World visuals? | Typical use |
|---|---|---|---|---|---|
| Headless agent host (default) | `--mcp` | yes, offscreen 1280×800 (Steam Deck 800p) | ✓ (crop, unchanged-suppression) | ✓ load + replicate | Full playtesting, visual checks included |
| GPU-less agent host | `--mcp --no-render` | **no** (no Vulkan needed at all) | ✗ clean error | ✗ never load (implies `--no-common-assets`) | Gameplay/UI/logic fleets on small boxes; ~0.7 core + ~0.3 GB vs ~1.3 cores + ~1.1 GB |
| `--no-common-assets` | alone or implied | yes | ✓ | none via manifest — content only via `ClientWorldAsset`s by path; fonts/sounds/icons fall back to embedded/`None` | Plaintext-asset-root playtesting |
| Windowed dev client | none, but built with `--features dev-tools` (not a default feature) | real window | ✓ | ✓ | Human-visible sessions |
| Fleet member | `--mcp --brp-port N --mcp-port N` | per above | ✓ (isolated dir) | per above | Many clients, one server |
| **Observer** | `--mcp --headless-render` | yes, at **2 fps** (logic still 60 Hz via catch-up) | ✓ on demand | ✓ load + replicate | The fleet's *eye*: joins with **no player character** |

Observer particularities: join with `game/trigger {"event":"observe"}` (sends
`ObserveRequest` — joins the game room without spawning a player; `game/state`
never shows a `position`, that's correct); aim the `ObserverCamera` via
`world.mutate_components` on its `Transform`, then
`game/screenshot {"camera": <id>}`. The 2 fps loop means logic runs in batched
catch-up ticks — don't use the observer for timing-sensitive measurement.
Only `bevy_mod_outline`/`bevy_hanabi`/FPS-overlay plugins are skipped under
`--no-render` — "particle effect fired" / "outline appeared" cannot be tested
there. `--no-render` implies `--mcp` + `--no-common-assets`; `game/client_info`
reports the effective flags.

### The three processes (p19)

| Process | Binary | Ports |
|---|---|---|
| Game server | `target/release/p19-server` | UDP :6000 (game) · HTTPS :6001 (connect-token endpoint) · server QA: BRP :15701 + MCP on 15710 or the next free port (`role: "server"`) |
| Client (headless agent host) | `target/debug/p19-client --mcp` | BRP :15702 · MCP on 15710 or the next free port (`role: "client"`) |
| You (the agent) | shell + curl/python | talks to :15702 |

The server exposes `server/state`: authoritative app state, every connected
client, every live player's server-side transform/HP/owning connection.
Compare it against a client's `game/state` when debugging desync (the client's
view is predicted and room-filtered).

### p19-only harness methods (lived in `dev/tool_api.rs`; not ported to this crate)

| Method | Params | Effect |
|---|---|---|
| `game/input` | §5 of the p19 playbook | Action-level `ActionMock` on the replicated BEI action entities (`Movement`/`Jump`), plus `rotate` (radians total, spread across `ticks`, mocking the client-local camera action — ADR 0017). Rides the exact replicated-BEI/prediction pipeline. Bypasses binding modifiers. **Blocked while the dev console or pause modal is open** (`gate_replicated_input_context` deactivates the whole `PlayerInputContext`) |
| `game/trigger` | `{"event":"connect"\|"play"\|"observe"\|"disconnect"\|"spawn_cube"\|"spawn_npc"\|"attack"\|"kill"}` | Fires the app's own client-local events — the same ones the menu buttons / hotkeys fire |
| `game/select` | `{"entity":..}` / `{"nearest":true}` / `{"name":".."}` | Injects crosshair targeting headlessly (`Selected`); `nearest` excludes the local player by entity (a `Without<LocalPlayer>` filter on a resource excludes nothing). Pair with `game/trigger attack\|kill` — the crosshair raycast needs a real window |
| `game/levels` | — | Server-replicated `Levels` singleton (lobby only) |
| `game/select_level` | `{"asset_path":"levels/minimal.level.ron"}` | Sends `LoadLevelRequest` (the lobby picker's exact message) |

### Get-in-game sequence (p19)

```sh
# 1. connect → poll game/state until game_state == "Lobby" (~2s)
curl … "game/trigger" '{"event":"connect"}'
# 2. game/levels → pick asset_path (only level: levels/minimal.level.ron)
# 3. select_level — ONLY on a fresh server; skip if already in-game
curl … "game/select_level" '{"asset_path":"levels/minimal.level.ron"}'; sleep 3
# 4. play → poll until "position" appears (player spawns at (0, 0.92, 0), grounded, 100 HP)
curl … "game/trigger" '{"event":"play"}'
```

State-machine facts: `InGameRequest` is handled only while the server is in
`ServerState::InGame` and **silently dropped otherwise** (e.g. while `Loading`).
`select_level` while a level is `Loading`/`LevelLoaded` is **rejected** by the
server's `LevelState` guard — restart the server to switch levels. `position`
appears only once the client has `Controlled` on its player;
`game_state:"InGame"` *without* `position` means you inherited a zombie player's
`ClientInGame` on reconnect — restart the server. `connected:false` in
`game/state` can lag reality; trust the client log's `connected to server` line.
Connect requires the token endpoint (:6001); the server's self-signed cert is
pinned trust-on-first-use (`assets/client/network/token-tls-fingerprint.txt`;
delete to re-trust a rotated cert).

### p19 input specifics

- **Default input method: gamepad** — the Steam Deck is the primary/min-spec
  target, so a playtesting agent emulates a Deck player: drive UI with
  `game/gamepad` (DPad navigation + South to confirm) and gameplay with
  `game/input`/`game/gamepad`.
- `game/input` examples (ticks ≈ 16.7 ms each; `{"action":"movement","x":0,"y":1,"ticks":120}`
  ≈ 24.7 units at full deflection; jump is a 2-tick press, airtime shorter than a
  capture round-trip; rotate's `yaw_delta` is radians total, positive = turn
  right / `pitch_delta` positive = look down — measured: yaw 0.5/pitch 0.2 →
  camera and server both (−0.5, −0.2); yaw 0 faces −Z per ahoy's `CharacterLook`).
- UI navigation specifics: the pause modal opens on `Start` (bound in
  `PlayerControls`); "Resume" auto-focuses; `DPadUp` moves focus to "Main Menu";
  South **and Enter** are `UiConfirm`'s bindings (both emit the focused
  element's `data-on-click` signal, same as a mouse click). The focused element
  draws an `Outline` while `InputFocusVisible` is set — find it via
  `world.query` for `bevy_markup::html::HtmlElement` with
  `"filter":{"with":["bevy_ui::ui_node::Outline"]}`. Every clickable element has
  a stable `id`; focus survives rebuilds by id. Wheel/edge paging in a selector
  re-renders its 5 rows (`slot-0`..`slot-4`) — re-read `game/ui` after each step.
- Known cosmetic limitation: `game/gamepad` doesn't flip `InputDeviceState` to
  `Gamepad` (control-tip icons stay keyboard-styled) — that state tracks real
  input *events*, the mock writes persistent component state. Every actual
  gameplay/UI effect is real.
- Enter works headlessly only since the bevy_markup migration (ADR 0015) —
  before it, `bevy_input_focus::dispatch_focused_input` needed a `PrimaryWindow`.
  Every button is now confirmed by `MenuControls`' `UiConfirm` action (gamepad
  South *and* Enter), which needs no window (playtest 0022).
- Real-window windowed-client note: `game/mouse`'s `move_to`/`button` in the
  p19 version required the `OffscreenRenderTarget` (only in `--mcp` mode) —
  in a real window `move_to` errored cleanly and `button` set the raw
  `ButtonInput` but never generated a real click. The harness generalization
  (pointer target = offscreen **or** primary window) supersedes this; the p19
  code predates it.

### p19 failure modes & recovery (not generic)

| Symptom | Cause | Recovery |
|---|---|---|
| `game/state` says InGame but no `position`, forever | Zombie-player inheritance: a previous client's `Lifetime::Persistent` player replicated its `ClientInGame` to your fresh connection without `Controlled` | Restart the server |
| `select_level` appears to do nothing | A level is already `Loading`/`LevelLoaded`; the server's `LevelState` guard rejects further requests (logged server-side) | Just `play`; restart the server to switch levels |
| Server floods `server_late_input_mismatch` when a second client joins | Join-burst replication hitch blows the 2-tick input-delay headroom; self-heals in ~10 ticks | Benign — don't fix |

### Multi-client with a human (p19)

The user's windowed client and your headless client can share a server: user
gets in-game normally; you launch `--mcp`, `connect`, **skip `select_level`**
(the server is already in-game; a second request is rejected anyway) and `play`
directly. All players share one spawn point — if the user stands there you
spawn stacked on their head (playtest 0018); have them step away first.
Expect the benign `server_late_input_mismatch` burst during your join.
Capacity: each rendered `--mcp` client is a software-Vulkan (lavapipe) Bevy
instance; measured ~10 clients ≈ 13 cores + ~1 GB each — budget accordingly.
Each instance generates a fresh nanosecond netcode client-id — no collision.

### p19 visual divergences in `--mcp` (mechanics in `AGENTS.md`'s headless camera section; investigations: playtests 0003/0004)

- Menu/lobby: UI and the real `.glb` background both render, UI composited on
  top. The in-game HUD (including the crosshair) renders too.
- In-game: the starfield HDRI skybox and level geometry render correctly.
  `levels/minimal.level.ron`'s floor renders black specifically because that
  level's content has zero light entities anywhere — not a `--mcp` bug,
  confirmed via BRP, would be black on a windowed client too.

### p19 reporting/documentation system (the conventions §9 generalizes)

- `docs/humans/` is human-only: never create, edit, move or delete anything
  there (see p19's `AGENTS.md` "Rules"). Reports go in `docs/agents/` only.
- Playtest reports: `docs/agents/playtests/playtest_NNNN.md` + index
  (`index.md`, newest first) + curated screenshots under
  `docs/agents/playtests/screenshots/playtest_NNNN/` (Git LFS via
  `.gitattributes`; confirm `git lfs status` shows them as LFS objects before
  committing). Raw capture staging: `docs/agents/playtests/dist/screenshots/`
  (gitignored, never committed).
- Bug reports: `docs/agents/bug_reports/bug_XXXX.md` + ledger in its
  `README.md` (see `docs/agents/skills/bugreport.md`).
- Skills: `docs/agents/skills/{playtest,bugreport}.md`; decisions:
  `docs/agents/adr/` (0009 tool API, 0011 vision/fleet, 0012 no-render,
  0015 bevy_markup, 0017 client-owned look).
- Isolated playtest assets: `docs/agents/playtests/playtest_assets/
  playtest_NNNN/{server,client}/assets/` — fully plaintext (hand-written JSON
  `.glb` with Skein components, a per-run `common_assets.assets.ron` remap,
  `.level.ron`, `config.toml`, one locale), launched via `BEVY_ASSET_ROOT`.
  Fully optional engine furniture via `#[asset(key = "...", optional)]`
  Option handles (playtest 0010), or skip the manifest entirely with
  `--no-common-assets` (placeholder collection, immediate MainMenu). The
  recommended mode is still the trimmed-manifest one (keeps `MeshPrimitive`
  world visuals). Template: `playtest_assets/playtest_0009/` + its report.
- Build check for the harness gate: `cargo build -p p19-client --features
  dev-tools` (the tool API is behind the `dev-tools` cargo feature — works in
  dev *and* release; the gate is the feature, never the profile).
- Asset roots resolve via `p19_shared::paths::asset_dir`; `BEVY_ASSET_ROOT=<dir>`
  points a binary at an isolated asset set (`<dir>/assets/` is used). Don't set
  `CARGO_MANIFEST_DIR` — it no longer affects asset loading.
