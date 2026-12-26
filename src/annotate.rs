//! Annotated screenshots (`game/annotate`): the agent writes an SVG overlay in the capture's
//! pixel space, positions it with **anchors** resolved from the capture's own tables, and the
//! harness rasterizes it on the CPU (resvg) onto a copy of the capture — for the agent to
//! check, and for a human to read in a report.
//!
//! Three stages, each a pure function (fuzzed by `fuzz::pure_target`, properties in
//! `tests/annotate.rs`):
//!
//! 1. [`expand_anchors`] — `{{e:enemy_0.cx}}`, `{{ui:Play.bottom+8}}`, `{{m:3.x}}`,
//!    `{{image.w-200}}` become numbers, from the capture's `<capture>.json` sidecar: the
//!    `entities` table (`e:` — id or exact name), `ui` (`ui:` — id, exact `name`, or exact
//!    text) and `marks` (`m:` — mark number). Positions come from the tables saved with that
//!    frame, never from the live game, which may have moved on since the capture.
//! 2. [`sanitize_svg`] — the overlay is **network input that the game process renders**, and
//!    SVG rendering is a known way to crash or stall a process: bevy_markup's ADR 0038 measured
//!    usvg's converter overflowing the stack on a few KB of nested references (a stack
//!    overflow aborts the whole app — no panic to catch), filter chains running for 30 s and
//!    more, and `href`s that read files from disk. So the harness doesn't hand the agent's text
//!    to usvg: it parses it (roxmltree, no DTD), keeps only an allowlisted subset — shapes,
//!    paths, groups, text — with every attribute value checked by kind, and writes a new
//!    document from what it kept. Nothing can reference anything (no `url()`, no `href`, no
//!    `<use>`, filters, masks, clips, patterns, images, `<style>`) except the one built-in
//!    arrowhead `marker-end="url(#arrow)"`. Element count, nesting, number magnitudes, path
//!    sizes and opacity layers are bounded; transforms are `translate`/`rotate` only, so a
//!    user unit is a capture pixel.
//! 3. [`parse_overlay`] + [`render_onto`] — usvg parses the harness-written document (with
//!    no resources dir and an image resolver that refuses everything), a dash budget is
//!    checked on the parsed geometry (a fine `stroke-dasharray` on a long path is millions of
//!    segments), and resvg draws it over the capture.
//!
//! Fonts (bundled in `assets/fonts/`, see its README): Iosevka Slab Mono Fixed, regular and
//! bold, is the one bundled font: the default and every generic family. It is strictly
//! monospaced at 0.5 em with no ligatures, so a label's width is known before drawing it
//! (N characters × font-size / 2), and ASCII-art boxes and tables line up. It ships as WOFF2
//! subsets, decoded once by `crate::woff2`. System fonts are loaded after it, as a fallback
//! for characters outside the subset (CJK, emoji) and for a family an overlay names
//! explicitly.

use std::sync::{Arc, OnceLock};

use resvg::{tiny_skia, usvg};
use serde_json::Value;

/// Largest overlay accepted, as sent (before anchors are expanded).
pub(crate) const MAX_SVG_BYTES: usize = 64 * 1024;
/// Largest overlay after anchor expansion.
pub(crate) const MAX_EXPANDED_BYTES: usize = 256 * 1024;
/// Most anchors in one overlay.
pub(crate) const MAX_ANCHORS: usize = 2000;
/// Most elements in one overlay.
pub(crate) const MAX_ELEMENTS: usize = 2000;
/// Deepest element nesting (the root's children are depth 1). usvg's converter recurses per
/// level; bevy_markup measured a stack overflow at ~689 nested `<g>` in debug.
pub(crate) const MAX_DEPTH: usize = 16;
/// Most characters of text content.
pub(crate) const MAX_TEXT_CHARS: usize = 10_000;
/// Most elements with an `opacity` below 1: each is an isolated layer resvg allocates and
/// blends (use `fill-opacity` / `stroke-opacity` instead — no layer).
pub(crate) const MAX_LAYERS: usize = 64;
/// Largest magnitude of any number in an attribute — far outside any capture.
pub(crate) const MAX_NUMBER: f64 = 100_000.0;
/// Most numbers in one list attribute (`d`, `points`, text `x`/`y`).
pub(crate) const MAX_LIST_NUMBERS: usize = 8000;
/// Most dash segments over the whole overlay, from its parsed geometry.
pub(crate) const MAX_DASH_SEGMENTS: f64 = 200_000.0;
/// Largest capture annotated (each side): the pixmap is allocated before drawing.
pub(crate) const MAX_CAPTURE_SIDE: u32 = 8192;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// The bundled default font: monospaced, 0.5 em per character.
pub(crate) const DEFAULT_FAMILY: &str = "Iosevka Slab Mono Fixed";
pub(crate) static IOSEVKA: &[u8] =
    include_bytes!("../assets/fonts/IosevkaSlabMonoFixed-Regular.woff2");
pub(crate) static IOSEVKA_BOLD: &[u8] =
    include_bytes!("../assets/fonts/IosevkaSlabMonoFixed-Bold.woff2");

// ---------------------------------------------------------------------------------------------
// 1. Anchors
// ---------------------------------------------------------------------------------------------

/// A UI row an anchor can name: `(entity, name, text, rect)`.
pub(crate) type UiAnchor = (u64, Option<String>, Option<String>, [f64; 4]);

/// The rectangles an overlay can anchor to: one capture's tables, `[x, y, w, h]` in capture
/// pixels — and `now`, the time `{{utc}}` writes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Anchors {
    /// Unix seconds, read when the annotation is requested: `{{utc}}` expands to it. An agent
    /// stamping its image (playtest guide §6a) needs the time; one without a shell can't
    /// read a clock, and a time an agent writes by hand is often wrong.
    pub(crate) now: u64,
    /// Capture frame number (`GameFrame`), from the capture's sidecar (or live world fallback):
    /// `{{frame}}` and the provenance stamp use it.
    pub(crate) frame: Option<u64>,
    /// Real elapsed seconds since app startup, from the capture's sidecar (or live world
    /// fallback): `{{uptime}}` and the provenance stamp use it.
    pub(crate) elapsed_secs: Option<f64>,
    pub(crate) image: [f64; 2],
    pub(crate) entities: Vec<(u64, Option<String>, [f64; 4])>,
    pub(crate) ui: Vec<UiAnchor>,
    pub(crate) marks: Vec<(u64, [f64; 4])>,
}

fn rect_of(value: &Value) -> Option<[f64; 4]> {
    let array = value.as_array()?;
    if array.len() != 4 {
        return None;
    }
    let mut rect = [0.0; 4];
    for (slot, value) in rect.iter_mut().zip(array) {
        *slot = value.as_f64().filter(|v| v.is_finite())?;
    }
    Some(rect)
}

fn string_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

impl Anchors {
    /// The anchors of a capture of `size`, from its sidecar (`None`: only `image`). Rows
    /// without an id or a well-formed rect are skipped.
    pub(crate) fn from_sidecar(size: [u32; 2], sidecar: Option<&Value>) -> Self {
        let mut anchors = Anchors {
            now: unix_now(),
            image: [size[0] as f64, size[1] as f64],
            ..Default::default()
        };
        let Some(sidecar) = sidecar else {
            return anchors;
        };
        anchors.frame = sidecar.get("frame").and_then(Value::as_u64);
        anchors.elapsed_secs = sidecar
            .get("elapsed_secs")
            .and_then(Value::as_f64)
            .filter(|secs| secs.is_finite() && *secs >= 0.0);
        let rows = |key: &str| {
            sidecar
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        for row in rows("entities") {
            if let (Some(id), Some(rect)) = (row["entity"].as_u64(), rect_of(&row["bounding_box"]))
            {
                anchors.entities.push((id, string_of(&row["name"]), rect));
            }
        }
        for row in rows("ui") {
            if let (Some(id), Some(rect)) = (row["entity"].as_u64(), rect_of(&row["rect"])) {
                anchors
                    .ui
                    .push((id, string_of(&row["name"]), string_of(&row["text"]), rect));
            }
        }
        for row in rows("marks") {
            if let (Some(mark), Some(rect)) = (row["mark"].as_u64(), rect_of(&row["rect"])) {
                anchors.marks.push((mark, rect));
            }
        }
        anchors
    }

    fn rect(&self, reference: &str) -> Result<[f64; 4], String> {
        if reference == "image" {
            return Ok([0.0, 0.0, self.image[0], self.image[1]]);
        }
        let (kind, key) = reference.split_once(':').ok_or_else(|| {
            format!("anchor {reference:?}: expected e:<entity id or name>, ui:<id, name or text>, m:<mark> or image")
        })?;
        // Entity anchors accept both raw `to_bits` decimals and Bevy's `612v0` logs form
        // (review_0005 E11); mark numbers stay plain u64.
        let entity_id = crate::brp::entity_bits_from_text(key);
        let mark_id = key.parse::<u64>().ok();
        match kind {
            "e" => {
                let found: Vec<&(u64, Option<String>, [f64; 4])> = self
                    .entities
                    .iter()
                    .filter(|(entity, name, _)| {
                        Some(*entity) == entity_id || name.as_deref() == Some(key)
                    })
                    .collect();
                pick(
                    reference,
                    &found,
                    |(entity, _, _)| *entity,
                    |(_, _, rect)| *rect,
                    || {
                        let names: Vec<&str> = self
                            .entities
                            .iter()
                            .filter_map(|(_, name, _)| name.as_deref())
                            .take(30)
                            .collect();
                        format!("this capture's entities: {names:?}")
                    },
                )
            }
            "ui" => {
                let by_id_or_name: Vec<_> = self
                    .ui
                    .iter()
                    .filter(|(entity, name, _, _)| {
                        Some(*entity) == entity_id || name.as_deref() == Some(key)
                    })
                    .collect();
                let found = if by_id_or_name.is_empty() {
                    self.ui
                        .iter()
                        .filter(|(_, _, text, _)| text.as_deref().map(str::trim) == Some(key))
                        .collect()
                } else {
                    by_id_or_name
                };
                pick(
                    reference,
                    &found,
                    |(entity, ..)| *entity,
                    |(.., rect)| *rect,
                    || {
                        let labels: Vec<&str> = self
                            .ui
                            .iter()
                            .filter_map(|(_, name, text, _)| name.as_deref().or(text.as_deref()))
                            .take(30)
                            .collect();
                        format!("this capture's UI names/texts: {labels:?}")
                    },
                )
            }
            "m" => {
                let found: Vec<_> = self
                    .marks
                    .iter()
                    .filter(|(mark, _)| Some(*mark) == mark_id)
                    .collect();
                pick(
                    reference,
                    &found,
                    |(mark, _)| *mark,
                    |(_, rect)| *rect,
                    || {
                        if self.marks.is_empty() {
                            "this capture has no marks (take it with screenshot {\"marks\": true})"
                                .to_owned()
                        } else {
                            format!("marks 1..={}", self.marks.len())
                        }
                    },
                )
            }
            _ => Err(format!(
                "anchor {reference:?}: unknown kind {kind:?} (e, ui, m or image)"
            )),
        }
    }
}

fn pick<T>(
    reference: &str,
    found: &[&T],
    id: impl Fn(&T) -> u64,
    rect: impl Fn(&T) -> [f64; 4],
    available: impl Fn() -> String,
) -> Result<[f64; 4], String> {
    match found {
        [] => Err(format!(
            "anchor {reference:?}: not in this capture; {}",
            available()
        )),
        [one] => Ok(rect(one)),
        many => {
            let ids: Vec<u64> = many.iter().map(|row| id(row)).take(10).collect();
            Err(format!(
                "anchor {reference:?}: {} matches (ids {ids:?}); anchor by id instead",
                many.len()
            ))
        }
    }
}

/// The anchor fields: `x y w h cx cy right bottom`.
fn field_value(field: &str, [x, y, w, h]: [f64; 4]) -> Option<f64> {
    Some(match field {
        "x" => x,
        "y" => y,
        "w" => w,
        "h" => h,
        "cx" => x + w / 2.0,
        "cy" => y + h / 2.0,
        "right" => x + w,
        "bottom" => y + h,
        _ => return None,
    })
}

/// `field` or `field+12.5` / `field-3`.
fn parse_field(text: &str) -> Option<(&str, f64)> {
    let split = text.find(['+', '-']).unwrap_or(text.len());
    let (field, offset) = text.split_at(split);
    field_value(field, [0.0; 4])?;
    let offset = if offset.is_empty() {
        0.0
    } else {
        offset
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && v.abs() <= MAX_NUMBER)?
    };
    Some((field, offset))
}

/// One anchor's value: `<ref>.<field>[±offset]`. The field is the part after the rightmost
/// `.` that parses as one, so names containing dots (`Mesh.Material.001`) and fractional
/// offsets (`x-4.5`) both work.
fn resolve_anchor(inner: &str, anchors: &Anchors) -> Result<f64, String> {
    let inner = inner.trim();
    for (index, _) in inner
        .match_indices('.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if let Some((field, offset)) = parse_field(&inner[index + 1..]) {
            let rect = anchors.rect(&inner[..index])?;
            return Ok(field_value(field, rect).unwrap_or_default() + offset);
        }
    }
    Err(format!(
        "anchor {{{{{inner}}}}}: expected <ref>.<field>[+-offset], field one of x y w h cx cy right bottom"
    ))
}

/// `secs` after the Unix epoch as UTC calendar parts `[year, month, day, hour, minute,
/// second]` (the proleptic Gregorian calendar, Howard Hinnant's `civil_from_days`).
pub(crate) fn utc_parts(secs: u64) -> [i64; 6] {
    let days = (secs / 86_400) as i64;
    let second_of_day = (secs % 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    [
        year,
        month,
        day,
        second_of_day / 3600,
        second_of_day % 3600 / 60,
        second_of_day % 60,
    ]
}

/// `secs` after the Unix epoch as `2026-12-16 14:05 UTC` (to the minute: what `{{utc}}`
/// writes on an image).
pub(crate) fn format_utc(secs: u64) -> String {
    let [year, month, day, hour, minute, _] = utc_parts(secs);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// The current time, Unix seconds (0 if the clock reads before 1970).
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// `secs` since startup as `+MM:SS.t` (or `+H:MM:SS.t` at 1 hour and above), rounded to the
/// nearest tenth of a second. Non-finite or negative inputs clamp to `+00:00.0`.
pub(crate) fn format_uptime(secs: f64) -> String {
    let clamped = if secs.is_finite() && secs > 0.0 {
        // Cap below 100_000 hours so integer conversion can never saturate/overflow.
        secs.min(360_000_000.0)
    } else {
        0.0
    };
    let total_tenths = (clamped * 10.0).round() as u64;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let whole_secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    if hours > 0 {
        format!("+{hours}:{mins:02}:{whole_secs:02}.{tenths}")
    } else {
        format!("+{mins:02}:{whole_secs:02}.{tenths}")
    }
}

/// Frame number and time since startup written into the provenance stamp's first line.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StampTiming {
    pub(crate) frame: Option<u64>,
    pub(crate) elapsed_secs: Option<f64>,
}

/// `game/annotate`'s `stamp`: the provenance plate every annotated image carries (playtest
/// guide §6a), drawn by the harness so it is the same everywhere — three bold lines in a
/// corner, `<app> at <commit> · frame <n> · +<MM:SS.t>`, `<UTC time> · bevy_mcp_harness
/// <version>` and `annotated by <model>` (authorship last, like a signature), on a plate sized
/// to them. The agent supplies what only it knows (its model, the commit); the host the app's
/// name ([`crate::McpHarnessConfig::app_name`]); the harness the rest.
#[derive(serde::Deserialize, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stamp {
    /// The annotating model's name (`Claude Opus 5.5`).
    pub(crate) model: String,
    /// The game's git commit, 8 characters, `+dirty` for uncommitted changes, or `no commit`.
    pub(crate) commit: String,
    /// `top-right` (default), `top-left`, `bottom-right` or `bottom-left`.
    pub(crate) corner: Option<String>,
}

/// The most characters a stamp's `model` or `commit` may have.
pub(crate) const MAX_STAMP_FIELD: usize = 64;

/// The stamp's text size, and the plate's padding and distance from the image's edges.
const STAMP_FONT_SIZE: u32 = 14;
const STAMP_PADDING: u32 = 14;
const STAMP_MARGIN: u32 = 16;
const STAMP_HEIGHT: u32 = 72;

/// The SVG for `stamp` of the app named `app` on an image of `[width, height]` at Unix time
/// `now` with capture `timing` (frame + uptime since startup): a `<rect>` plate and three bold
/// `<text>` lines, its text XML-escaped. Appended to the overlay after its anchors are expanded
/// (so `{{` in a model name is text, not an anchor), and checked by [`sanitize_svg`] with the
/// rest. The plate is `characters × 7 + 2 × 14` px wide: the bundled font is exactly 0.5 em,
/// bold too. An empty or over-long field, a control character, or an unknown corner is an error
/// naming it (`app` is checked like the fields, and named as the config's).
pub(crate) fn stamp_svg(
    app: &str,
    stamp: &Stamp,
    [width, height]: [u32; 2],
    now: u64,
    timing: StampTiming,
) -> Result<String, String> {
    let field = |name: &str, value: &str| -> Result<String, String> {
        let name = if name == "app_name" {
            "McpHarnessConfig::app_name".to_owned()
        } else {
            format!("stamp.{name}")
        };
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("{name} is empty"));
        }
        if value.chars().count() > MAX_STAMP_FIELD {
            return Err(format!("{name} is over {MAX_STAMP_FIELD} characters"));
        }
        if value.chars().any(char::is_control) {
            return Err(format!("{name} contains a control character"));
        }
        // U+FFFE and U+FFFF are valid in a `str` but not XML characters: escaping can't
        // write them, and the stamped overlay failed sanitizing as "not well-formed XML" —
        // an error about the agent's overlay, for a field (found by honggfuzz).
        if value.chars().any(|c| matches!(c, '\u{fffe}' | '\u{ffff}')) {
            return Err(format!(
                "{name} contains a noncharacter (U+FFFE or U+FFFF), which XML can't hold"
            ));
        }
        Ok(value.to_owned())
    };
    let app = field("app_name", app)?;
    let model = field("model", &stamp.model)?;
    let commit = field("commit", &stamp.commit)?;
    let (left, top) = match stamp.corner.as_deref().map(str::trim) {
        None | Some("top-right") => (false, true),
        Some("top-left") => (true, true),
        Some("bottom-right") => (false, false),
        Some("bottom-left") => (true, false),
        Some(other) => {
            return Err(format!(
                "stamp.corner {other:?}: use top-right, top-left, bottom-right or bottom-left"
            ));
        }
    };
    let mut line_one = format!("{app} at {commit}");
    if let Some(frame) = timing.frame {
        line_one.push_str(&format!(" · frame {frame}"));
    }
    if let Some(secs) = timing.elapsed_secs.filter(|s| s.is_finite() && *s >= 0.0) {
        line_one.push_str(&format!(" · {}", format_uptime(secs)));
    }
    let lines = [
        line_one,
        format!(
            "{} · bevy_mcp_harness {}",
            format_utc(now),
            crate::HARNESS_VERSION
        ),
        // Authorship last, like a signature.
        format!("annotated by {model}"),
    ];
    let chars = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0) as u32;
    let plate_width = chars * STAMP_FONT_SIZE / 2 + 2 * STAMP_PADDING;
    let x = if left {
        i64::from(STAMP_MARGIN)
    } else {
        i64::from(width) - i64::from(STAMP_MARGIN + plate_width)
    };
    let y = if top {
        i64::from(STAMP_MARGIN)
    } else {
        i64::from(height) - i64::from(STAMP_MARGIN + STAMP_HEIGHT)
    };
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let text_x = x + i64::from(STAMP_PADDING);
    Ok(format!(
        "<rect x=\"{x}\" y=\"{y}\" width=\"{plate_width}\" height=\"{STAMP_HEIGHT}\" rx=\"6\" \
         fill=\"#0b0e14\" opacity=\"0.8\"/>\
         <text x=\"{text_x}\" y=\"{}\" font-size=\"{STAMP_FONT_SIZE}\" font-weight=\"bold\" \
         fill=\"#e2e8f0\" xml:space=\"preserve\">{}</text>\
         <text x=\"{text_x}\" y=\"{}\" font-size=\"{STAMP_FONT_SIZE}\" font-weight=\"bold\" \
         fill=\"#e2e8f0\" xml:space=\"preserve\">{}</text>\
         <text x=\"{text_x}\" y=\"{}\" font-size=\"{STAMP_FONT_SIZE}\" font-weight=\"bold\" \
         fill=\"#e2e8f0\" xml:space=\"preserve\">{}</text>",
        y + 21,
        escape(&lines[0]),
        y + 41,
        escape(&lines[1]),
        y + 61,
        escape(&lines[2]),
    ))
}

/// A number as it goes into the SVG: two decimals at most, never `-0`.
fn format_number(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 {
        "0".to_owned()
    } else {
        format!("{rounded}")
    }
}

/// Replaces every `{{…}}` anchor in `svg` with its number (`{{utc}}`: the time, and
/// `{{harness}}`: `bevy_mcp_harness <version>`, as text). Returns the expanded text and the
/// number of anchors. An unclosed `{{`, an unknown or ambiguous reference, more than
/// [`MAX_ANCHORS`] anchors, or an expansion over [`MAX_EXPANDED_BYTES`] is an error naming it.
pub(crate) fn expand_anchors(svg: &str, anchors: &Anchors) -> Result<(String, usize), String> {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    let mut count = 0;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find("}}")
            .ok_or("an anchor `{{` is never closed with `}}`")?;
        let inner = &after[..end];
        if inner.len() > 300 {
            return Err("an anchor is longer than 300 characters (an unclosed `{{`?)".to_owned());
        }
        count += 1;
        if count > MAX_ANCHORS {
            return Err(format!("more than {MAX_ANCHORS} anchors"));
        }
        if inner.trim() == "utc" {
            out.push_str(&format_utc(anchors.now));
        } else if inner.trim() == "harness" {
            // Text content: `<unreleased>` must not parse as a tag.
            let version = crate::HARNESS_VERSION
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            out.push_str(&format!("bevy_mcp_harness {version}"));
        } else if inner.trim() == "frame" {
            let frame = anchors
                .frame
                .ok_or("anchor {{frame}}: capture sidecar has no frame number")?;
            out.push_str(&frame.to_string());
        } else if inner.trim() == "uptime" {
            let secs = anchors
                .elapsed_secs
                .ok_or("anchor {{uptime}}: capture sidecar has no elapsed_secs")?;
            out.push_str(&format_uptime(secs));
        } else {
            out.push_str(&format_number(resolve_anchor(inner, anchors)?));
        }
        if out.len() > MAX_EXPANDED_BYTES {
            return Err(format!(
                "the overlay is over {MAX_EXPANDED_BYTES} bytes with its anchors expanded"
            ));
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    if out.len() > MAX_EXPANDED_BYTES {
        return Err(format!(
            "the overlay is over {MAX_EXPANDED_BYTES} bytes with its anchors expanded"
        ));
    }
    Ok((out, count))
}

// ---------------------------------------------------------------------------------------------
// 2. The allowlist
// ---------------------------------------------------------------------------------------------

/// The elements an overlay may contain (`title`/`desc` are accepted and dropped).
pub(crate) const ELEMENTS: &[&str] = &[
    "g", "rect", "circle", "ellipse", "line", "polyline", "polygon", "path", "text", "tspan",
    "title", "desc",
];

#[derive(Clone, Copy)]
enum Kind {
    /// A list of numbers (one or more), optional `px`/`%` unit, each within ±`MAX_NUMBER`.
    Numbers,
    /// One number in `[min, max]`, optional `px`/`%`.
    Number(f64, f64),
    Path,
    Points,
    Transform,
    Paint,
    Keyword(&'static [&'static str]),
    PaintOrder,
    FontFamily,
    FontWeight,
    Dasharray,
    Marker,
}

const BASELINES: &[&str] = &[
    "auto",
    "baseline",
    "middle",
    "central",
    "hanging",
    "alphabetic",
    "ideographic",
    "mathematical",
    "text-before-edge",
    "text-after-edge",
    "text-top",
    "text-bottom",
    "before-edge",
    "after-edge",
];

/// The attributes (and `style` properties) an overlay may set, by value kind.
fn attribute_kind(name: &str) -> Option<Kind> {
    use Kind::*;
    Some(match name {
        "x" | "y" | "dx" | "dy" | "cx" | "cy" | "x1" | "y1" | "x2" | "y2" => Numbers,
        "width" | "height" | "r" | "rx" | "ry" => Number(0.0, MAX_NUMBER),
        "stroke-width" | "font-size" => Number(0.0, 1000.0),
        "opacity" | "fill-opacity" | "stroke-opacity" => Number(0.0, 1.0),
        "stroke-dashoffset" | "letter-spacing" | "word-spacing" => Number(-1000.0, 1000.0),
        "stroke-miterlimit" => Number(1.0, 100.0),
        "d" => Path,
        "points" => Points,
        "transform" => Transform,
        "fill" | "stroke" | "color" => Paint,
        "fill-rule" => Keyword(&["nonzero", "evenodd"]),
        "stroke-linecap" => Keyword(&["butt", "round", "square"]),
        "stroke-linejoin" => Keyword(&["miter", "miter-clip", "round", "bevel", "arcs"]),
        "text-anchor" => Keyword(&["start", "middle", "end"]),
        "dominant-baseline" | "alignment-baseline" => Keyword(BASELINES),
        "font-style" => Keyword(&["normal", "italic", "oblique"]),
        "text-decoration" => Keyword(&["none", "underline", "overline", "line-through"]),
        "visibility" => Keyword(&["visible", "hidden", "collapse"]),
        "display" => Keyword(&["inline", "none"]),
        "paint-order" => PaintOrder,
        "font-family" => FontFamily,
        "font-weight" => FontWeight,
        "stroke-dasharray" => Dasharray,
        "marker-start" | "marker-end" => Marker,
        _ => return None,
    })
}

/// A number token with an optional `px`/`%` unit; `None` if malformed, non-finite or out of
/// `[min, max]`.
fn number(token: &str, min: f64, max: f64) -> Option<f64> {
    let digits = token
        .strip_suffix("px")
        .or_else(|| token.strip_suffix('%'))
        .unwrap_or(token);
    if digits.is_empty()
        || !digits
            .bytes()
            .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
    {
        return None;
    }
    digits
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && (min..=max).contains(v))
}

fn number_list(value: &str) -> Vec<&str> {
    value
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|token| !token.is_empty())
        .collect()
}

/// Path data: only path commands, numbers and separators; every number within ±`MAX_NUMBER`,
/// at most `MAX_LIST_NUMBERS` of them. (usvg parses the geometry; this bounds its size.)
fn check_path(value: &str) -> Result<(), String> {
    let mut numbers = 0;
    let mut token = String::new();
    let mut flush = |token: &mut String| -> Result<(), String> {
        if token.is_empty() {
            return Ok(());
        }
        numbers += 1;
        if numbers > MAX_LIST_NUMBERS {
            return Err(format!("more than {MAX_LIST_NUMBERS} numbers"));
        }
        // Arc flags may run together with the next number (`a5 5 0 0110 10`): a token is
        // checked for magnitude only, the way it reads.
        let parsed = token
            .parse::<f64>()
            .map_err(|_| format!("bad number {token:?}"))?;
        if !parsed.is_finite() || parsed.abs() > MAX_NUMBER {
            return Err(format!("number {token} out of range (±{MAX_NUMBER})"));
        }
        token.clear();
        Ok(())
    };
    let mut previous = ' ';
    for c in value.chars() {
        match c {
            '0'..='9' | '.' => token.push(c),
            'e' | 'E' if !token.is_empty() => token.push(c),
            '+' | '-' if token.is_empty() || matches!(previous, 'e' | 'E') => token.push(c),
            '+' | '-' => {
                flush(&mut token)?;
                token.push(c);
            }
            c if "MmLlHhVvCcSsQqTtAaZz".contains(c) || c == ',' || c.is_ascii_whitespace() => {
                flush(&mut token)?
            }
            other => return Err(format!("unexpected {other:?}")),
        }
        previous = c;
    }
    flush(&mut token)
}

/// `translate(x[,y])` and `rotate(a[,cx,cy])` only: no scale, skew or matrix, so one user
/// unit stays one capture pixel (and dash and stroke sizes mean what they say).
fn check_transform(value: &str) -> Result<(), String> {
    let mut rest = value.trim();
    while !rest.is_empty() {
        let open = rest.find('(').ok_or("expected translate(…) or rotate(…)")?;
        let close = rest.find(')').ok_or("unclosed (")?;
        if close < open {
            return Err("unbalanced )".to_owned());
        }
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let args = number_list(&rest[open + 1..close]);
        let counts: &[usize] = match name {
            "translate" => &[1, 2],
            "rotate" => &[1, 3],
            other => {
                return Err(format!(
                    "{other:?}: only translate and rotate (no scale, skew or matrix)"
                ));
            }
        };
        if !counts.contains(&args.len())
            || args
                .iter()
                .any(|arg| number(arg, -MAX_NUMBER, MAX_NUMBER).is_none())
        {
            return Err(format!("{name}: bad arguments"));
        }
        rest = rest[close + 1..].trim();
    }
    Ok(())
}

/// `none`, a named colour, `#rgb[a]` / `#rrggbb[aa]`, or `rgb()/rgba()/hsl()/hsla()`.
fn check_paint(value: &str) -> bool {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some((function, args)) = value.split_once('(') {
        return ["rgb", "rgba", "hsl", "hsla"].contains(&function.trim())
            && args.ends_with(')')
            && args[..args.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit() || " ,.%/+-deg".contains(c));
    }
    !value.is_empty() && value.len() <= 30 && value.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Checks one attribute (or `style` property) value; the error names what is wrong.
fn check_value(name: &str, kind: Kind, value: &str) -> Result<(), String> {
    let value = value.trim();
    let bad = |why: &str| Err(format!("{name}={value:?}: {why}"));
    match kind {
        Kind::Numbers => {
            let list = number_list(value);
            if list.is_empty() || list.len() > MAX_LIST_NUMBERS {
                return bad("expected 1 to 8000 numbers");
            }
            if list
                .iter()
                .all(|token| number(token, -MAX_NUMBER, MAX_NUMBER).is_some())
            {
                Ok(())
            } else {
                bad(&format!(
                    "expected numbers within ±{MAX_NUMBER} (px or % unit allowed)"
                ))
            }
        }
        Kind::Number(min, max) => match number(value, min, max) {
            Some(_) => Ok(()),
            None => bad(&format!("expected a number in [{min}, {max}]")),
        },
        Kind::Path => check_path(value).or_else(|why| bad(&why)),
        Kind::Points => {
            let list = number_list(value);
            if list.len() > MAX_LIST_NUMBERS || !list.len().is_multiple_of(2) {
                return bad("expected an even number of coordinates, at most 8000");
            }
            if list
                .iter()
                .all(|token| number(token, -MAX_NUMBER, MAX_NUMBER).is_some())
            {
                Ok(())
            } else {
                bad("expected numbers")
            }
        }
        Kind::Transform => check_transform(value).or_else(|why| bad(&why)),
        Kind::Paint => {
            if check_paint(value) {
                Ok(())
            } else {
                bad("expected none, a colour name, #hex, rgb(), rgba(), hsl() or hsla() (no url())")
            }
        }
        Kind::Keyword(allowed) => {
            if allowed.contains(&value) {
                Ok(())
            } else {
                bad(&format!("expected one of {allowed:?}"))
            }
        }
        Kind::PaintOrder => {
            let words: Vec<&str> = value.split_ascii_whitespace().collect();
            if (1..=3).contains(&words.len())
                && words
                    .iter()
                    .all(|w| ["normal", "fill", "stroke", "markers"].contains(w))
            {
                Ok(())
            } else {
                bad("expected normal, or fill/stroke/markers in order")
            }
        }
        Kind::FontFamily => {
            if !value.is_empty()
                && value.len() <= 200
                && value
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ,'\"_-".contains(c))
            {
                Ok(())
            } else {
                bad("expected family names (letters, digits, spaces, quotes, commas)")
            }
        }
        Kind::FontWeight => {
            let keyword = ["normal", "bold", "bolder", "lighter"].contains(&value);
            if keyword
                || number(value, 1.0, 1000.0).is_some()
                    && !value.ends_with('%')
                    && !value.ends_with("px")
            {
                Ok(())
            } else {
                bad("expected normal, bold, bolder, lighter or 1..1000")
            }
        }
        Kind::Dasharray => {
            if value == "none" {
                return Ok(());
            }
            let list = number_list(value);
            if !list.is_empty()
                && list.len() <= 64
                && list
                    .iter()
                    .all(|token| number(token, 0.0, MAX_NUMBER).is_some())
            {
                Ok(())
            } else {
                bad("expected none or up to 64 non-negative numbers")
            }
        }
        Kind::Marker => {
            let compact: String = value.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            if compact == "none" || compact == "url(#arrow)" {
                Ok(())
            } else {
                bad(
                    "the one marker is url(#arrow) (a built-in arrowhead in the stroke's colour), or none",
                )
            }
        }
    }
}

fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

struct Sanitizer {
    out: String,
    text_chars: usize,
    layers: usize,
}

impl Sanitizer {
    fn element(&mut self, node: usvg::roxmltree::Node, depth: usize) -> Result<(), String> {
        let tag = node.tag_name();
        let name = tag.name();
        if tag.namespace() != Some(SVG_NS) {
            return Err(format!(
                "<{name}>: not an SVG element (missing or foreign namespace)"
            ));
        }
        if !ELEMENTS.contains(&name) {
            return Err(format!(
                "<{name}> is not allowed; an overlay uses {ELEMENTS:?} (no references: no use, image, filter, mask, clipPath, pattern, marker, style or nested svg)"
            ));
        }
        if depth > MAX_DEPTH {
            return Err(format!("elements nest deeper than {MAX_DEPTH} levels"));
        }
        if name == "title" || name == "desc" {
            return Ok(());
        }
        // (name, value, from `style`). One entry per name: a `style` declaration wins over
        // the presentation attribute in either order, and a later declaration over an
        // earlier one — CSS precedence. Writing both made the output a duplicate attribute,
        // which is not well-formed XML (a fuzzcheck finding: `stroke-width="3"` with
        // `style="stroke-width:0"`).
        let mut attributes: Vec<(String, String, bool)> = Vec::new();
        fn set(
            attributes: &mut Vec<(String, String, bool)>,
            name: &str,
            value: String,
            style: bool,
        ) {
            match attributes
                .iter_mut()
                .find(|(existing, ..)| existing == name)
            {
                Some(entry) if style || !entry.2 => *entry = (name.to_owned(), value, style),
                Some(_) => {}
                None => attributes.push((name.to_owned(), value, style)),
            }
        }
        for attribute in node.attributes() {
            let (attr_name, value) = (attribute.name(), attribute.value());
            match attribute.namespace() {
                Some(XML_NS)
                    if attr_name == "space" && ["preserve", "default"].contains(&value) =>
                {
                    set(&mut attributes, "xml:space", value.to_owned(), false);
                    continue;
                }
                Some(_) => {
                    return Err(format!(
                        "<{name}> attribute {attr_name:?}: namespaced attributes (xlink:href, …) are not allowed"
                    ));
                }
                None => {}
            }
            match attr_name {
                "id" => continue,
                "class" => {
                    return Err(format!(
                        "<{name}> class: an overlay has no stylesheet; use attributes or style=\"…\""
                    ));
                }
                "style" => {
                    for declaration in value.split(';') {
                        let declaration = declaration.trim();
                        if declaration.is_empty() {
                            continue;
                        }
                        let (property, property_value) =
                            declaration.split_once(':').ok_or_else(|| {
                                format!("<{name}> style: {declaration:?} is not property: value")
                            })?;
                        let property = property.trim().to_ascii_lowercase();
                        let kind = attribute_kind(&property).ok_or_else(|| {
                            format!("<{name}> style property {property:?} is not allowed")
                        })?;
                        check_value(&property, kind, property_value)?;
                        set(
                            &mut attributes,
                            &property,
                            property_value.trim().to_owned(),
                            true,
                        );
                    }
                }
                other => {
                    let kind = attribute_kind(other).ok_or_else(|| {
                        format!("<{name}> attribute {other:?} is not allowed (see the annotate tool's description for the list)")
                    })?;
                    check_value(other, kind, value)?;
                    set(&mut attributes, other, value.trim().to_owned(), false);
                }
            }
        }
        if attributes.iter().any(|(attr, value, _)| {
            attr == "opacity" && number(value, 0.0, 1.0).is_some_and(|v| v < 1.0)
        }) {
            self.layers += 1;
            if self.layers > MAX_LAYERS {
                return Err(format!(
                    "more than {MAX_LAYERS} elements with opacity < 1 (each is a layer); use fill-opacity / stroke-opacity"
                ));
            }
        }
        self.out.push('<');
        self.out.push_str(name);
        for (attr, value, _) in &attributes {
            self.out.push(' ');
            self.out.push_str(attr);
            self.out.push_str("=\"");
            escape_into(&mut self.out, value);
            self.out.push('"');
        }
        self.out.push('>');
        let holds_text = name == "text" || name == "tspan";
        for child in node.children() {
            if child.is_element() {
                if holds_text && child.tag_name().name() != "tspan" {
                    return Err(format!("<{name}> may contain only text and <tspan>"));
                }
                self.element(child, depth + 1)?;
            } else if let Some(text) = child.text().filter(|_| child.is_text()) {
                if holds_text {
                    self.text_chars += text.chars().count();
                    if self.text_chars > MAX_TEXT_CHARS {
                        return Err(format!("more than {MAX_TEXT_CHARS} characters of text"));
                    }
                    escape_into(&mut self.out, text);
                } else if !text.trim().is_empty() {
                    return Err(format!(
                        "<{name}> contains text {:?}; text goes in <text>",
                        text.trim()
                    ));
                }
            }
        }
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push('>');
        Ok(())
    }
}

/// Checks an overlay against the allowlist and writes it anew from what was checked: the
/// returned body is the overlay's elements only (no root), and sanitizing it again returns it
/// unchanged. The overlay is either bare elements or one `<svg>` root without attributes
/// (coordinates are always capture pixels); an `<?xml …?>` declaration is skipped. Every
/// rejection names the element or attribute and why.
pub(crate) fn sanitize_svg(svg: &str) -> Result<String, String> {
    let mut text = svg.trim_start_matches('\u{feff}').trim();
    if text.starts_with("<?xml") {
        let end = text.find("?>").ok_or("unterminated <?xml declaration")?;
        text = text[end + 2..].trim_start();
    }
    let document_text = if text.starts_with("<svg") {
        text.to_owned()
    } else {
        format!("<svg xmlns=\"{SVG_NS}\">{text}</svg>")
    };
    let options = usvg::roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: 50_000,
        ..Default::default()
    };
    let document = usvg::roxmltree::Document::parse_with_options(&document_text, options)
        .map_err(|err| format!("not well-formed XML: {err}"))?;
    let root = document.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace() != Some(SVG_NS) {
        return Err(
            "the root must be <svg xmlns=\"http://www.w3.org/2000/svg\"> (or send bare elements)"
                .to_owned(),
        );
    }
    if let Some(attribute) = root.attributes().next() {
        return Err(format!(
            "<svg {}=…>: the root takes no attributes — coordinates are the capture's pixels",
            attribute.name()
        ));
    }
    let elements = root.descendants().filter(|node| node.is_element()).count() - 1;
    if elements > MAX_ELEMENTS {
        return Err(format!("{elements} elements; at most {MAX_ELEMENTS}"));
    }
    let mut sanitizer = Sanitizer {
        out: String::with_capacity(document_text.len()),
        text_chars: 0,
        layers: 0,
    };
    for child in root.children() {
        if child.is_element() {
            sanitizer.element(child, 1)?;
        } else if child.is_text() && child.text().is_some_and(|text| !text.trim().is_empty()) {
            return Err("text outside <text>".to_owned());
        }
    }
    Ok(sanitizer.out)
}

/// The document usvg parses: the sanitized `body` in a root of the capture's `size` (one user
/// unit = one capture pixel), the built-in `#arrow` marker (an arrowhead in the referencing
/// stroke's colour, scaled with its width), and Iosevka Slab Mono Fixed 16 px as the default
/// text.
pub(crate) fn overlay_document(body: &str, [width, height]: [u32; 2]) -> String {
    format!(
        "<svg xmlns=\"{SVG_NS}\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\" \
font-family=\"{DEFAULT_FAMILY}\" font-size=\"16\">\
<defs><marker id=\"arrow\" viewBox=\"0 0 10 10\" refX=\"8\" refY=\"5\" markerWidth=\"4\" markerHeight=\"4\" \
orient=\"auto-start-reverse\"><path d=\"M0,0 L10,5 L0,10 z\" fill=\"context-stroke\"/></marker></defs>\
{body}</svg>"
    )
}

// ---------------------------------------------------------------------------------------------
// 3. Parse and render
// ---------------------------------------------------------------------------------------------

/// The bundled fonts (module docs), then the system's (loaded once, on the first annotation —
/// off the main thread).
pub(crate) fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut database = usvg::fontdb::Database::new();
            for woff2 in [IOSEVKA, IOSEVKA_BOLD] {
                match crate::woff2::decode(woff2) {
                    Ok(font) => database.load_font_data(font),
                    // The bundled files are checked by the tests; text falls back to the
                    // system's fonts.
                    Err(error) => bevy::log::error!("bundled annotation font: {error}"),
                }
            }
            database.load_system_fonts();
            database.set_sans_serif_family(DEFAULT_FAMILY);
            database.set_serif_family(DEFAULT_FAMILY);
            database.set_monospace_family(DEFAULT_FAMILY);
            database.set_cursive_family(DEFAULT_FAMILY);
            database.set_fantasy_family(DEFAULT_FAMILY);
            Arc::new(database)
        })
        .clone()
}

/// The dash segments the tree would stroke: per dashed path, its length (control-polygon
/// length — an upper bound for curves) times the transform's scale, over the dash period,
/// times the entries per period.
fn dash_segments(group: &usvg::Group) -> f64 {
    let mut total = 0.0;
    for node in group.children() {
        match node {
            usvg::Node::Group(group) => total += dash_segments(group),
            usvg::Node::Text(text) => total += dash_segments(text.flattened()),
            usvg::Node::Path(path) => {
                let Some(dashes) = path.stroke().and_then(|stroke| stroke.dasharray()) else {
                    continue;
                };
                let period: f64 = dashes.iter().map(|d| *d as f64).sum();
                if period <= 0.0 {
                    continue;
                }
                let (sx, sy) = path.abs_transform().get_scale();
                let scale = (sx.max(sy) as f64).max(1.0);
                total += path_length(path.data()) * scale / period * dashes.len() as f64;
            }
            usvg::Node::Image(_) => {}
        }
    }
    total
}

fn path_length(path: &tiny_skia::Path) -> f64 {
    let distance = |a: tiny_skia::Point, b: tiny_skia::Point| {
        (((a.x - b.x) as f64).powi(2) + ((a.y - b.y) as f64).powi(2)).sqrt()
    };
    let mut length = 0.0;
    let mut current = tiny_skia::Point::zero();
    let mut start = current;
    for segment in path.segments() {
        match segment {
            tiny_skia::PathSegment::MoveTo(p) => {
                current = p;
                start = p;
            }
            tiny_skia::PathSegment::LineTo(p) => {
                length += distance(current, p);
                current = p;
            }
            tiny_skia::PathSegment::QuadTo(p1, p) => {
                length += distance(current, p1) + distance(p1, p);
                current = p;
            }
            tiny_skia::PathSegment::CubicTo(p1, p2, p) => {
                length += distance(current, p1) + distance(p1, p2) + distance(p2, p);
                current = p;
            }
            tiny_skia::PathSegment::Close => {
                length += distance(current, start);
                current = start;
            }
        }
    }
    length
}

/// Most overflow warnings reported.
const MAX_WARNINGS: usize = 20;

/// Where text didn't fit. An agent can't measure text before drawing it, so the render says:
/// - text that runs past the capture's edges: `text "Click to start…" runs past the right
///   edge by 175 px`;
/// - text that runs past the panel behind it: `text "Route: …" runs past the panel behind
///   it on the right by 42 px` — the amount is what the panel lacks. The panel is the last filled shape drawn before the text
///   whose box holds the text's center — a caption box, a label plate. (The center rule keeps
///   an arrowhead or a marker the label merely touches from counting.)
///
/// Shapes are not reported (a box cut by the frame is usually deliberate). The image edges are
/// checked against the text's outline including its stroke (a halo cut off shows); the panel
/// against its glyphs only (a halo spilling onto the panel's edge is the usual look).
pub(crate) fn overflow_warnings(tree: &usvg::Tree, [width, height]: [u32; 2]) -> Vec<String> {
    fn label(text: &usvg::Text) -> String {
        let content: String = text.chunks().iter().map(|chunk| chunk.text()).collect();
        let mut shown: String = content.chars().take(40).collect();
        if content.chars().count() > 40 {
            shown.push('…');
        }
        shown
    }
    fn sides(inner: usvg::Rect, outer: [f32; 4], names: [&str; 4]) -> Vec<String> {
        let by = [
            outer[0] - inner.left(),
            outer[1] - inner.top(),
            inner.right() - outer[2],
            inner.bottom() - outer[3],
        ];
        names
            .iter()
            .zip(by)
            .filter(|(_, by)| *by >= 1.0)
            .map(|(name, by)| format!("{name} by {by:.0} px"))
            .collect()
    }
    fn walk(
        group: &usvg::Group,
        size: [f32; 2],
        panels: &mut Vec<usvg::Rect>,
        out: &mut Vec<String>,
    ) {
        for node in group.children() {
            match node {
                usvg::Node::Group(group) => walk(group, size, panels, out),
                usvg::Node::Path(path) => {
                    let filled = path.fill().is_some_and(|fill| fill.opacity().get() > 0.0);
                    if filled
                        && path.is_visible()
                        && let Some(bounds) = path.abs_bounding_box()
                    {
                        panels.push(bounds);
                    }
                }
                usvg::Node::Text(text) => {
                    let edges = sides(
                        text.abs_stroke_bounding_box(),
                        [0.0, 0.0, size[0], size[1]],
                        [
                            "the left edge",
                            "the top edge",
                            "the right edge",
                            "the bottom edge",
                        ],
                    );
                    if !edges.is_empty() && out.len() < MAX_WARNINGS {
                        out.push(format!(
                            "text {:?} runs past {}",
                            label(text),
                            edges.join(" and ")
                        ));
                    }
                    let glyphs = text.abs_bounding_box();
                    let center = (
                        (glyphs.left() + glyphs.right()) / 2.0,
                        (glyphs.top() + glyphs.bottom()) / 2.0,
                    );
                    let panel = panels.iter().rev().find(|panel| {
                        (panel.left()..=panel.right()).contains(&center.0)
                            && (panel.top()..=panel.bottom()).contains(&center.1)
                    });
                    if let Some(panel) = panel {
                        let sides = sides(
                            glyphs,
                            [panel.left(), panel.top(), panel.right(), panel.bottom()],
                            ["the left", "the top", "the right", "the bottom"],
                        );
                        if !sides.is_empty() && out.len() < MAX_WARNINGS {
                            out.push(format!(
                                "text {:?} runs past the panel behind it on {}",
                                label(text),
                                sides.join(" and ")
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(
        tree.root(),
        [width as f32, height as f32],
        &mut Vec::new(),
        &mut out,
    );
    out
}

/// Parses an [`overlay_document`] with usvg — no resources directory and an image resolver
/// that refuses everything, so nothing is ever read from disk — and checks the dash budget.
pub(crate) fn parse_overlay(document: &str) -> Result<usvg::Tree, String> {
    let options = usvg::Options {
        resources_dir: None,
        font_family: DEFAULT_FAMILY.to_owned(),
        font_size: 16.0,
        fontdb: fonts(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(document, &options).map_err(|err| format!("SVG: {err}"))?;
    let dashes = dash_segments(tree.root());
    if dashes > MAX_DASH_SEGMENTS {
        return Err(format!(
            "stroke-dasharray too fine for the paths it dashes (~{dashes:.0} dash segments; at most {MAX_DASH_SEGMENTS})"
        ));
    }
    Ok(tree)
}

/// Draws `tree` over the PNG `capture` and encodes the result: `(png, [w, h])`. The capture's
/// pixels are premultiplied into a pixmap, the overlay is drawn source-over, and the result
/// goes back out as opaque RGB (captures are opaque).
pub(crate) fn render_onto(
    capture: &[u8],
    tree: &usvg::Tree,
) -> Result<(Vec<u8>, [u32; 2]), String> {
    let [width, height] = crate::brp::png_dimensions(capture).ok_or("the capture is not a PNG")?;
    if width > MAX_CAPTURE_SIDE || height > MAX_CAPTURE_SIDE {
        return Err(format!(
            "the capture is {width}×{height}; at most {MAX_CAPTURE_SIDE} a side"
        ));
    }
    let image = image::load_from_memory(capture)
        .map_err(|err| format!("the capture: {err}"))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    let mut data = image.into_raw();
    for pixel in data.as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as u16;
        for channel in &mut pixel[..3] {
            *channel = ((*channel as u16 * alpha + 127) / 255) as u8;
        }
    }
    let size = tiny_skia::IntSize::from_wh(width, height).ok_or("an empty capture")?;
    let mut pixmap = tiny_skia::Pixmap::from_vec(data, size).ok_or("the capture's pixels")?;
    resvg::render(tree, tiny_skia::Transform::identity(), &mut pixmap.as_mut());
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for pixel in pixmap.pixels() {
        let color = pixel.demultiply();
        rgb.extend_from_slice(&[color.red(), color.green(), color.blue()]);
    }
    let image = image::RgbImage::from_raw(width, height, rgb).ok_or("the annotated pixels")?;
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|err| format!("encoding: {err}"))?;
    Ok((out.into_inner(), [width, height]))
}

/// The whole pipeline after the anchors: sanitize, wrap, parse, render. What the
/// `game/annotate` task runs; the fuzz target's oracle.
#[cfg(feature = "fuzzing")]
pub(crate) fn annotate(
    capture: &[u8],
    expanded_svg: &str,
) -> Result<(Vec<u8>, [u32; 2], String), String> {
    let size = crate::brp::png_dimensions(capture).ok_or("the capture is not a PNG")?;
    let body = sanitize_svg(expanded_svg)?;
    let document = overlay_document(&body, size);
    let tree = parse_overlay(&document)?;
    let (png, size) = render_onto(capture, &tree)?;
    Ok((png, size, document))
}
