# 15. Annotated screenshots: a checked SVG subset, rendered on the CPU

Date: 2026-12-16

## Status

Accepted — implemented: `src/annotate.rs` (anchors, allowlist, parse, render),
`src/brp/annotate.rs` (`game/annotate` + `game/annotate/get`), the MCP `annotate` tool
(group `report`), the `ui`/`marks` tables in the screenshot sidecar, and `tests/annotate.rs`.
Step 2 — an HTML/CSS route through bevy_markup — is not built; see Consequences.

## Context

An agent that finds a problem has to show it to a person, and a picture with a box and an
arrow says it fastest. Until now that meant the agent running Python with PIL on its own
machine (playtest guide §6a), which an MCP-only agent can't do, and placing every shape by
hand-computed pixel coordinates.

Two things matter for a good annotation tool:

- **Positions from data.** The capture's sidecar already records where every entity, UI
  element and mark was in that frame. Shapes should be anchored to those records, not to the
  live game (which has moved on since the capture) and not to numbers the agent estimates.
- **An expressive, familiar language.** Agents write SVG well: boxes, arrows, paths, text.

But the overlay is network input that the game process renders, and any web page can reach
BRP (ADR 0012). bevy_markup's ADR 0038 measured what arbitrary SVG does to usvg 0.49/0.50:

- the converter overflows the stack on a few KB of nested references (`<use>`, patterns,
  `feImage`) or ~689 nested groups in debug — a stack overflow aborts the process;
- filter chains under 45 KB ran for 2–30+ s and up to 4.7 GB;
- the default `href` resolver reads any file path from disk.

## Decision

1. **Anchors** `{{<ref>.<field>[±offset]}}` are expanded to numbers before anything else:
   `e:` (entities table, id or exact name), `ui:` (UI rows, id, exact name or exact text),
   `m:` (marks), `image`; fields `x y w h cx cy right bottom`. They resolve against the
   capture's sidecar; an unknown or ambiguous reference is an error listing what exists.
   The screenshot sidecar gains the `ui` and `marks` tables for this. Two anchors are text,
   for the provenance stamp every annotated image carries (playtest guide §6a):
   `{{utc}}`, the time of the annotation in UTC, which an agent can't know and, without a
   shell, can't read (`utc_now` serves the same clock as a tool); and `{{harness}}`,
   `bevy_mcp_harness <version>`, where the version is `<unreleased>` for code ahead of the
   last release (`build.rs`).
2. **A checked subset, re-written by the harness.** The expanded SVG is parsed with roxmltree
   (no DTD) and walked against an allowlist: `g rect circle ellipse line polyline polygon path
   text tspan`, attributes checked by value kind (numbers within ±100 000, path data and
   point lists bounded, colours without `url()`, `translate`/`rotate` transforms only,
   keywords from fixed lists). `style` declarations are checked the same way. The harness
   then writes a **new** document from what it accepted. No reference of any kind survives,
   except the built-in `#arrow` marker it defines itself. Element count, nesting depth, text
   size and opacity layers are bounded.
3. **usvg sees only the harness's document**, with no resources directory and an image
   resolver that refuses everything. A dash budget is checked on the parsed geometry before
   rendering.
4. **Rendering happens off the frame and off the capture**: parse, render and encode run on
   `AsyncComputeTaskPool`. The result is a new file beside the capture, with the drawn SVG
   next to it for provenance; the capture itself is never modified. The call returns at once,
   and the caller polls, like screenshots.
5. **Fonts**: DejaVu Sans regular and bold are bundled and are every generic family, so
   ordinary text renders the same everywhere; system fonts are a fallback for scripts DejaVu
   lacks. The font files are not in LFS, since `include_bytes!` would compile an LFS pointer.

   > **Amended:** the default is now Iosevka Slab Mono Fixed (regular and bold), a WOFF2 subset
   > of 0.28 MB for both weights (`assets/fonts/README.md`). An agent can't measure text, and
   > with a proportional font its panels came out too small, so the skills had to budget a
   > width per character. A strictly monospaced font with no ligatures makes the width exact
   > (characters × font-size / 2), and lets box drawing and blocks form tables and charts.
   > DejaVu Sans is no longer bundled (1.47 MB): Iosevka is every generic family, and the
   > system's fonts are the fallback. The WOFF2 files use the null
   > transform, so the in-crate decoder (`src/woff2.rs`) is Brotli plus table reassembly, with
   > no glyph reconstruction or extra crate. That costs 48 KB over the transformed encoding.
6. **Text overflow is reported.** An agent can't measure text before drawing it, so the
   render returns `warnings` for text that runs past an edge, with the edge and by how much,
   and for text that runs past the panel behind it (the last filled shape drawn under the
   text's center) — the first README showcase shipped with a caption past its box.

## Consequences

- An MCP-only agent can produce report-ready annotated images, positioned exactly, and check
  them before using them.
- Gradients, filters, masks, images, `<use>`, stylesheets, custom markers and scale
  transforms are unavailable. Each would need its own cost and recursion analysis (ADR 0038
  and its probe) before being allowed.
- `resvg` 0.50 is a dependency, on the same version line as bevy_markup's `svg` feature.
- **Step 2, HTML/CSS through bevy_markup**, would render text-heavy panels: wrapped captions,
  legends, layout. It would render into its own offscreen image with its own camera (never
  into the game's UI tree) and composite like this step, using the same anchors. It needs the
  dependency cycle resolved first: bevy_markup depends on this crate for its examples, which
  should become a `[dev-dependency]`.
