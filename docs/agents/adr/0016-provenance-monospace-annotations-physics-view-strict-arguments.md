# 16. Annotation provenance and a monospace font; the physics view's return; strict tool arguments

Date: 2026-12-16

## Status

Accepted — implemented:

- **Provenance:** `build.rs` → `HARNESS_VERSION`, `{{utc}}`/`{{harness}}` in
  `src/annotate.rs`, the MCP `utc_now` tool, and `client_info`'s `harness_version`.
- **Font:** `assets/fonts/` (Iosevka Slab Mono Fixed) and the `src/woff2.rs` decoder.
- **Physics view:** `src/brp/physics_debug.rs`, the `physics_debug` feature, and
  `examples/physics_3d.rs`.
- **Arguments:** `mcp::unknown_arguments` in `call_tool`.
- **Repository:** DejaVu Sans removed from the git history.

Amends ADR 0009 (the physics view is one capture, not a persistent toggle) and ADR 0015
(fonts).

## Context

Four problems surfaced while making the README's showcase images and re-adding the physics
view.

1. **An annotated image doesn't say where it came from.** Pasted into a chat or an issue, a
   frame with boxes and arrows doesn't say who drew them, against which code, or when. An
   agent can name itself and read the git commit. It can't know the time, and an agent
   without a shell can't read a clock either. It also can't tell which harness version is
   running: `Cargo.toml` keeps the last release's number while `main` moves ahead, so
   reporting that number labelled unreleased code as the release.

2. **Agents can't measure text.** With DejaVu Sans, a proportional font, the README's
   caption ran 42 px past its panel, and the skills had to budget "0.55–0.6 × font-size per
   character, 0.7 for capitals". It was still a guess, corrected afterwards from the
   overflow warnings. Proportional text also can't form ASCII-art tables, and the bundled
   DejaVu weighed 1.47 MB.

3. **avian3d 0.8 supports Bevy 0.20**, so the `physics` debug view could return. The old
   version (0.3 line) added `PhysicsDebugPlugin` itself and left the gizmos on after the
   capture.

4. **A misspelt MCP argument did nothing, silently.** serde ignores unknown fields:
   `screenshot {"debug_view": "physics"}` took a plain capture, because the tool's argument
   is `debug_views`, and the agent read the result as the physics view.

## Decision

### Provenance stamp

Every annotated image carries a two-line plate (playtest guide §6a, required):

```text
annotated by <model> at <8-char commit>[+dirty]
<UTC time> · bevy_mcp_harness <version>
```

The harness writes the parts an agent can't know:

- `{{utc}}` expands to the time of the annotation (`2026-12-16 14:05 UTC`). It uses a
  hand-rolled `civil_from_days`, with no date crate.
- `{{harness}}` expands to `bevy_mcp_harness <version>`, XML-escaped.
- `utc_now` (group `report`) returns the same clock as a tool, for report dates. It runs in
  the MCP handler: it reads no `World`, so it needs no BRP round trip.

The version is decided by `build.rs` at build time. It is the crate version only when the
build is that release: a published package (cargo writes `.cargo_vcs_info.json` into every
package), or a checkout at the `v<version>` tag with clean tracked files. Anything else is
`<unreleased>`. Reading crates.io at run time was rejected: the game may be offline, and a
network call is the wrong cost for a label.

> **Amended 2026-12-16 (review_0002 F01):** `annotate` takes `stamp: {model, commit,
> corner?}` and draws the plate itself (bold, sized to the text, 16 px from a corner), so
> the agent supplies only what it knows. Drawing it by hand with `{{utc}}`/`{{harness}}`
> still works for placements the argument doesn't offer.

Every date in a report or bug report is UTC and read from a clock (`utc_now` or `date -u`),
never written by hand.

### Iosevka Slab Mono Fixed as the one bundled font

The default and every generic family is Iosevka 34.8.1, built with `spacing = "fixed"`
(monospaced, all ligatures removed, every glyph one cell) and slab serifs, Regular and Bold
upright. Every advance is exactly 0.5 em, so:

- **Panels are sized by arithmetic:** `characters × font-size / 2` plus padding. This
  replaces a per-character budget.
- **ASCII art lines up:** box drawing, block elements and Braille form tables, bar charts
  and sparklines. Rows go 1.25 × font-size apart, where the box-drawing verticals join, and
  `xml:space="preserve"` keeps the column padding. `fixed` matters: the default spacing's
  ligatures would merge `->`, `==` and `|-`.

The bundled file is a subset: Latin, Greek and Cyrillic, punctuation, arrows, math,
technical symbols, circled numbers, geometric shapes, dingbats, box drawing, blocks, Braille
and sextants. That is 3930 characters in 0.28 MB for both weights, against 1.47 MB for
DejaVu. `assets/fonts/README.md` records the plan and the subset command. CJK and emoji fall
back to the system's fonts, as before.

fontdb reads only TTF/OTF, so the WOFF2 files are decoded once, when the fonts are first
loaded. They use the **null transform**, which makes the decoder (`src/woff2.rs`, about 150
lines plus `brotli-decompressor`) just Brotli and sfnt reassembly. The default glyf
transform is 48 KB smaller over both weights, but it needs the spec's glyph reconstruction
or a third-party fork with six dependencies. The decoder refuses transformed tables with an
error rather than produce garbage.

DejaVu was removed from the tree and **purged from the git history** (`git filter-repo`). It
had been public for a day, on an unreleased line with one or two users. The owner judged a
smaller checkout worth a force-push. As a result, the commits between the annotate feature
and this change no longer build: their code includes font files those commits no longer
contain.

### The physics view drives the host's debug plugin

`debug_view: "physics"` (feature `physics_debug`, avian3d 0.8 with `parry-f32`, which its
debug renderer needs to compile) captures one frame with the collider gizmos: every collider's shape outlined over its
mesh.

- **The host adds `PhysicsDebugPlugin`; the harness never does.** Added by the harness, the
  plugin started enabled, so players saw the collider gizmos. Its `change_mesh_visibility` also
  ran on the first frame with the config store marked changed, and wrote
  `Visibility::Inherited` on every rigid body, un-hiding what the game had hidden. Without
  the plugin, the view answers with the line to add.
- **One capture, written without change detection.** The capture turns on the host's
  `PhysicsGizmos`, waits for its pipelines, captures, and restores `enabled` and
  `collider_color`. Both writes go through `bypass_change_detection`: avian rewrites
  rigid-body visibility whenever `GizmoConfigStore` changes, and bevy's gizmo extraction
  reads the store every frame either way.
- **No panics from missing physics.** Before turning anything on, the capture checks for
  the resources avian's draw systems read. A missing one would fail system validation,
  which panics the game.

`examples/physics_3d.rs` is the live fixture. Its barrel has a box collider, a bug only this
view shows.

### Tool arguments are checked against the schema

`call_tool` compares every call's argument names with the tool's input schema, for
built-ins and host `extra_tools` alike. An undeclared name is `invalid params`, naming the
nearest declared argument (`did you mean debug_views?`) and listing them all. Schemas that
use combinators or allow additional properties are not checked. Doing it once, in the
dispatcher, covers tools whose argument structs the harness doesn't own.

## Consequences

- **Images explain themselves.** The README's two annotated images carry the stamp, and a
  reader can tell a released harness from `<unreleased>` code.
- **Narrower text.** Existing overlays render about 15 % narrower in the new font, and
  panels sized under the old rule are wider than they need to be. Overflow warnings still
  report any text that doesn't fit.
- **Fewer fonts.** An overlay that names a family explicitly (`font-family="Arial"`) gets
  whatever the system has. Only the bundled family renders the same everywhere.
- **Re-subsetting has a rule.** It must keep `transform_tables=set()`, or the font fails to
  load (with an error in the log, and text falls back to the system's fonts). The
  decoder's tests pin the subset's family, weights, coverage and advances.
- **Physics hosts need two lines.** A `physics_debug` host must use avian3d 0.8 in f32 and
  add `PhysicsDebugPlugin`, disabling its gizmo group at startup if players shouldn't see
  it. An f64 avian host can't enable the feature.
- **Stricter clients.** A client that sent extra fields on purpose now gets an error. That
  is a change to the MCP contract, listed in the changelog.
