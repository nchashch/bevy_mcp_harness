# 18. A shared SVG sanitizer crate for bevy_markup and bevy_mcp_harness

Date: 2026-12-16

## Status

Proposed (not implemented). The user asked for this direction on 2026-12-16; this record
works out what the shared crate would hold and what each consumer would keep.

Related:

- **Here:** ADR 0015 (annotated screenshots: a checked SVG subset) and ADR 0017 (the four
  fuzz drivers).
- **bevy_markup:**
  - ADR 0038 (rasterize with usvg + resvg; untrusted input);
  - ADR 0040 (bound usvg's conversion work before it runs);
  - ADR 0051 (the icon subset);
  - bug_0188–bug_0273 (the SVG reports).

## Context

Two crates in this workspace render untrusted SVG with the same upstream stack: resvg 0.50
(usvg, tiny-skia) over roxmltree. Each has hardened that stack on its own.

**bevy_markup** draws `.svg` assets and inline `<svg>` from mods and users (ADR 0038). Its
nightly fuzzing found many SVG bugs: 43 reports by 2026-11-25, 21 of high severity, and
about 28 upstream entries against usvg, resvg, tiny-skia, simplecss, svgtypes and
roxmltree. Its answer has three parts:

- **An icon subset** (ADR 0051): 20 elements, covering all 31,833 documents of seven
  public icon sets. Text, filters, masks, patterns, markers and `<style>` are refused.
- **Checks before usvg runs:**
  - `entity_expansion_bound`, a linear bound on DTD expansion (bug_0273 made an earlier
    one quadratic);
  - an XML node limit and a recursion-depth check;
  - `svg_bounds`, a reference-graph walk that bounds conversion work (`<use>` fan-out,
    ADR 0040).
- **Checks after:** a render-cost and extent model on the converted tree, checked before
  resvg draws.

It validates the document in place, and usvg parses the original text.

**bevy_mcp_harness** draws an agent's annotation overlay onto a capture (ADR 0015). Its
answer is different:

- **It rewrites.** `sanitize_svg` parses with roxmltree, keeps an allowlist (`ELEMENTS`:
  shapes, paths, groups, **text**, one built-in arrowhead marker), checks every attribute
  and `style` declaration by kind, and writes a **new** document. usvg only ever sees the
  harness's output: no `url()`, no `href`, no `<use>`, and `translate`/`rotate` transforms
  only.
- **Bounds:** element count, nesting (16), number magnitude, list size, text length and
  opacity layers; after parsing, a dash budget on the geometry.
- **Its own design points:** anchors (`{{e:…}}`) are expanded before sanitizing, and the
  provenance stamp is appended after.

The two hold overlapping knowledge, written twice:

- **Hostile XML in front of usvg:** no DTD, node limits, nesting depth. The harness cites
  bevy_markup's measurement (a stack overflow at about 689 nested `<g>`) for its own
  `MAX_DEPTH`.
- **What usvg must never be given:** `href`s that read files, image resolvers, resource
  directories.
- **Work that grows faster than the input:** `<use>` fan-out, filter regions, dashes,
  opacity layers, text layout.
- **Version locking:** bevy_markup requires roxmltree, simplecss and svgtypes to resolve
  to usvg's own copies, and a test fails if Cargo.lock holds two.
- **Fuzzing:** both now run the same four drivers (ADR 0017 here), each with its own SVG
  seeds. On its first run here, fuzzcheck found an `annotate` bug within six seconds: a
  `style` declaration written back beside the presentation attribute it overrides made a
  duplicate attribute, so the "sanitized" output was not well-formed XML. Fixed in the
  same change. A bug of that class, in either crate, is found and fixed in one of them
  only.

Every upstream bump (resvg 0.49 → 0.50 already happened) means re-deriving each crate's
bounds against the new converter, twice.

## Decision (proposed)

Extract the shared part into one crate in the workspace; `svg_guard` is a working name.
Both crates depend on it, and each keeps only what is specific to it.

### What the crate holds

1. **A hostile-XML front end:**
   - roxmltree parsing with a node limit;
   - bevy_markup's linear DTD entity-expansion bound;
   - a nesting-depth limit;
   - an error type that names the limit and the element.
2. **Subset policies as data.** A policy lists the allowed elements and, for each
   attribute and `style` property, its value kind. That is the harness's `attribute_kind`
   table generalized; bevy_markup's subset is an element list today. Two built-in
   policies:
   - **`icon`**: bevy_markup's ADR 0051 subset, with `use`, `symbol`, gradients and
     `clipPath`; no text.
   - **`overlay`**: the harness's: text, the arrowhead marker, `translate`/`rotate`
     transforms only, no references.
   
   A consumer can pass its own.
3. **Two modes over one walk:**
   - **check**, which validates the document and leaves it to usvg as written
     (bevy_markup's mode: it keeps `<use>`, gradients and authored structure);
   - **rewrite**, which writes a new document from what was kept (the harness's mode:
     usvg never sees caller text). Rewrite carries the fix to the duplicate-attribute
     bug above, once, for both.
4. **Safe usvg options:** no resources directory, an image resolver that refuses every
   source, and a font database supplied by the caller (`overlay` needs text; `icon` does
   not).
5. **Work bounds:**
   - bevy_markup's conversion-work bound (`svg_bounds`: the reference graph and `<use>`
     fan-out);
   - its render-cost and extent model;
   - the harness's dash budget and opacity-layer count.
   
   Each applies where its policy allows the feature: no `use` in `overlay`, so no
   fan-out bound is needed there.
6. **Fuzzing, once:**
   - `check` and `rewrite` targets per policy;
   - the merged seed corpora of both crates (bevy_markup's filter, pattern and text bombs,
     and the harness's annotation seeds);
   - the four drivers and sealed findings, as in both repositories;
   - one property for every policy: rewriting is idempotent, and a rewritten document
     passes check.
7. **Version locking in one place:** roxmltree and svgtypes re-exported from usvg's
   resolution, and the one-copy test.

### What stays in each consumer

- **bevy_markup:**
  - the Bevy asset loaders (`SvgLoader`, `SvgDocumentLoader`);
  - inline `<svg>` in HTML and `currentColor`;
  - rasterizing at the displayed size, and the raster budget (`MAX_SVG_RASTER_BYTES`);
  - CSS images.
- **bevy_mcp_harness:**
  - anchors (`expand_anchors`) and the provenance stamp;
  - capture compositing (`render_onto`) and the text warnings;
  - the Iosevka font and its WOFF2 decoder (`src/woff2.rs`), passed to the crate as the
    `overlay` font database.

### Migration, if accepted

1. Create the crate. Move bevy_markup's front end, `svg_bounds` and cost model into it
   behind the `icon` policy, with no behavior change. Its existing tests and seeds move
   with it. bevy_markup's 31,833-icon pixel-hash probe (ADR 0051) must come out identical.
2. Port the harness's `sanitize_svg` as the `overlay` policy in rewrite mode. This
   repository's `tests/annotate.rs` properties and the `pure` target's annotation
   branches must pass unchanged.
3. Point both crates at it and delete their copies. The fuzz targets that exercised the
   copies call the crate, and each repository keeps a smoke target for its integration.

## Consequences

- **Benefits:**
  - One place to re-derive bounds on an upstream bump, and to fix a sanitizer bug.
  - The fuzz budget spent on SVG goes to one corpus that holds both crates' history.
  - The harness gains bevy_markup's well-tested front end: entity bound, node limit,
    many fixed upstream cases.
  - bevy_markup gains a rewrite mode if it ever needs to hand SVG on to someone else.
- **Costs:**
  - A third crate to release. Both consumers pin it, and a policy change is a semver
    question: tightening a policy can refuse documents that loaded before.
  - Each consumer's ADRs point into the crate for the bounds they rely on.
- **Not settled here:**
  - the crate's name;
  - whether it is published to crates.io (both consumers are, so it must be);
  - whether `svg_bounds`'s cost model generalizes beyond the icon policy;
  - which repository hosts it.
