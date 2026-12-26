//! Properties of the annotate pipeline (`game/annotate`), through `bevy_mcp_harness::fuzz`:
//! anchors expand to what the capture's tables say, the SVG allowlist accepts exactly its
//! subset and is idempotent, and a render draws what the overlay says — checked against
//! independent oracles (plain arithmetic, the allowlist as data, pixel sets).

use bevy_mcp_harness::fuzz;
use proptest::prelude::*;
use serde_json::{Value, json};

const FIELDS: &[&str] = &["x", "y", "w", "h", "cx", "cy", "right", "bottom"];

fn field(rect: [i32; 4], name: &str) -> f64 {
    let [x, y, w, h] = rect.map(f64::from);
    match name {
        "x" => x,
        "y" => y,
        "w" => w,
        "h" => h,
        "cx" => x + w / 2.0,
        "cy" => y + h / 2.0,
        "right" => x + w,
        _ => y + h,
    }
}

fn rect() -> impl Strategy<Value = [i32; 4]> {
    (-500i32..2000, -500i32..2000, 0i32..500, 0i32..500).prop_map(|(x, y, w, h)| [x, y, w, h])
}

/// Names with dots and spaces, unique per table.
fn names() -> impl Strategy<Value = Vec<String>> {
    prop::collection::btree_set("[a-z]{1,4}(\\.[0-9]{1,2})?( [a-z]{1,3})?", 1..6)
        .prop_map(|set| set.into_iter().collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Every anchor becomes its rect's field plus the offset, by id or by name; the text
    /// between anchors is kept as it was.
    #[test]
    fn anchors_expand_to_the_capture_tables(
        names in names(),
        rects in prop::collection::vec(rect(), 6),
        picks in prop::collection::vec((0usize..6, 0usize..8, -50i32..50, any::<bool>(), any::<bool>()), 1..12),
    ) {
        let entities: Vec<Value> = names.iter().enumerate()
            .map(|(i, name)| json!({"entity": 100 + i, "name": name, "bounding_box": rects[i]}))
            .collect();
        let sidecar = json!({"entities": entities});
        let mut svg = String::new();
        let mut expected = String::new();
        for (index, (which, field_index, offset, by_id, with_offset)) in picks.iter().enumerate() {
            let which = which % names.len();
            let field_name = FIELDS[*field_index];
            let reference = if *by_id { format!("{}", 100 + which) } else { names[which].clone() };
            let suffix = if *with_offset { format!("{offset:+}") } else { String::new() };
            svg.push_str(&format!("<g{index} a='{{{{e:{reference}.{field_name}{suffix}}}}}'/>"));
            let value = field(rects[which], field_name) + if *with_offset { f64::from(*offset) } else { 0.0 };
            let value = if value == 0.0 { "0".to_owned() } else { format!("{value}") };
            expected.push_str(&format!("<g{index} a='{value}'/>"));
        }
        let (expanded, count) = fuzz::expand_anchors(&svg, [1280, 800], Some(&sidecar)).unwrap();
        prop_assert_eq!(count, picks.len());
        prop_assert_eq!(expanded, expected);
    }

    /// The allowlist as data: a document of allowed elements with allowed attribute values is
    /// accepted, accepted output sanitizes to itself, and one forbidden element or attribute
    /// anywhere rejects the whole overlay.
    #[test]
    fn the_allowlist_accepts_exactly_its_subset(
        shapes in prop::collection::vec((0usize..6, rect(), 0usize..4), 1..20),
        forbidden in prop::option::of((0usize..20, 0usize..9)),
    ) {
        const ALLOWED: &[&str] = &["rect", "circle", "line", "path", "polyline", "text"];
        const COLOURS: &[&str] = &["red", "#ff0000", "rgba(0, 128, 255, 0.5)", "none"];
        const FORBIDDEN: &[&str] = &[
            "<use href='#a'/>", "<image href='x.png'/>", "<filter id='f'/>", "<style>rect{}</style>",
            "<rect fill='url(#g)'/>", "<rect class='a'/>", "<rect transform='scale(2)'/>",
            "<rect onclick='x()'/>", "<svg/>",
        ];
        let mut elements: Vec<String> = shapes.iter().map(|(kind, [x, y, w, h], colour)| {
            let fill = COLOURS[*colour];
            match ALLOWED[*kind] {
                "rect" => format!("<rect x='{x}' y='{y}' width='{w}' height='{h}' fill='{fill}'/>"),
                "circle" => format!("<circle cx='{x}' cy='{y}' r='{w}' stroke='{fill}'/>"),
                "line" => format!("<line x1='{x}' y1='{y}' x2='{w}' y2='{h}' stroke='{fill}' marker-end='url(#arrow)'/>"),
                "path" => format!("<path d='M{x},{y} L{w} {h} a5 5 0 0110 10 Z' fill='{fill}'/>"),
                "polyline" => format!("<polyline points='{x},{y} {w},{h}' stroke='{fill}' stroke-dasharray='4 2'/>"),
                _ => format!("<text x='{x}' y='{y}' fill='{fill}' style='font-size: 12px; paint-order: stroke'>a &amp; b<tspan dy='4'>c</tspan></text>"),
            }
        }).collect();
        if let Some((position, which)) = forbidden {
            let position = position.min(elements.len());
            elements.insert(position, FORBIDDEN[which].to_owned());
        }
        let svg = format!("<g transform='translate(1, 2) rotate(5)'>{}</g>", elements.concat());
        match (forbidden, fuzz::sanitize_svg(&svg)) {
            (Some(_), result) => prop_assert!(result.is_err(), "accepted {svg}"),
            (None, Ok(body)) => prop_assert_eq!(fuzz::sanitize_svg(&body), Ok(body.clone())),
            (None, Err(err)) => prop_assert!(false, "rejected {svg}: {err}"),
        }
    }

    /// A filled rect on whole pixels changes exactly its pixels, at any capture size.
    #[test]
    fn a_render_draws_what_the_overlay_says(
        width in 1u32..80, height in 1u32..60,
        x in -10i32..90, y in -10i32..70, w in 0i32..40, h in 0i32..40,
    ) {
        let capture = fuzz::tiny_png_bytes(width, height);
        let svg = format!("<rect x='{x}' y='{y}' width='{w}' height='{h}' fill='#00ff00'/>");
        let (png, size) = fuzz::annotate_png(&capture, &svg).unwrap();
        prop_assert_eq!(size, [width, height]);
        let image = image::load_from_memory(&png).unwrap().to_rgb8();
        for (px, py, pixel) in image.enumerate_pixels() {
            let (px, py) = (px as i32, py as i32);
            let inside = px >= x && px < x + w && py >= y && py < y + h;
            prop_assert_eq!(pixel.0, if inside { [0, 255, 0] } else { [0, 0, 0] }, "({}, {})", px, py);
        }
    }
}

#[test]
fn anchors_name_what_is_wrong() {
    let sidecar = json!({
        "entities": [{"entity": 1, "name": "twin", "bounding_box": [0, 0, 1, 1]},
                     {"entity": 2, "name": "twin", "bounding_box": [0, 0, 1, 1]}],
        "ui": [{"entity": 3, "text": " Play ", "rect": [5, 6, 7, 8]}],
    });
    let expand = |svg: &str| fuzz::expand_anchors(svg, [100, 50], Some(&sidecar));
    assert_eq!(
        expand("{{image.right-10}} {{ui:Play.y}} {{ m:1.x }}").unwrap_err(),
        "anchor \"m:1\": not in this capture; this capture has no marks (take it with screenshot {\"marks\": true})"
    );
    assert_eq!(
        expand("{{image.right-10}},{{ui:Play.y}},{{e:1.cx}}").unwrap(),
        ("90,6,0.5".to_owned(), 3)
    );
    assert!(
        expand("{{e:twin.x}}")
            .unwrap_err()
            .contains("2 matches (ids [1, 2])")
    );
    assert!(expand("{{q:twin.x}}").unwrap_err().contains("unknown kind"));
    assert!(
        expand("{{image}}")
            .unwrap_err()
            .contains("expected <ref>.<field>")
    );
    assert!(expand("{{image.x").unwrap_err().contains("never closed"));
    assert_eq!(
        expand("no anchors {here}").unwrap(),
        ("no anchors {here}".to_owned(), 0)
    );
}

#[test]
fn text_overflow_is_reported_per_edge() {
    let body = fuzz::sanitize_svg(
        "<text x='-20' y='40' font-size='30'>left and down</text><text x='5' y='20'>fits</text>",
    )
    .unwrap();
    let warnings = fuzz::annotation_warnings(&body, [400, 30]).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("text \"left and down\" runs past the left edge by"),
        "{warnings:?}"
    );
    assert!(
        warnings[0].contains("and the bottom edge by"),
        "{warnings:?}"
    );
}

/// The warnings of `overlay` (a sanitized body) on a 1280 × 800 capture.
fn warnings_of(overlay: &str) -> Vec<String> {
    let body = fuzz::sanitize_svg(overlay).unwrap();
    fuzz::annotation_warnings(&body, [1280, 800]).unwrap()
}

const TITLE: &str = "Route: around goblin_1 to the ring, then back up the path to the gate";

/// A caption panel too narrow for its line. The default font is monospaced at 0.5 em, so the
/// 69-character title at 20 px is 690 px wide, from x = 32 to 722: a panel from x = 16 at 680
/// px (to 696) is short by 26 px, less the last glyph's right side bearing (the ink is
/// measured, not the advance).
#[test]
fn text_past_the_panel_behind_it_is_reported() {
    let panel = |width: u32, text_first: bool| {
        let rect = format!(
            "<rect x='16' y='704' width='{width}' height='80' fill='#0b0e14' opacity='0.8'/>"
        );
        let text = format!(
            "<text x='32' y='738' font-size='20' font-weight='bold' fill='#fff'>{TITLE}</text>"
        );
        if text_first {
            format!("{text}{rect}")
        } else {
            format!("{rect}{text}")
        }
    };
    let warnings = warnings_of(&panel(680, false));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("text \"Route: around goblin_1 to the ring, then…\" runs past the panel behind it on the right by ")
            && warnings[0].ends_with(" px"),
        "{warnings:?}"
    );
    let by: f64 = warnings[0]
        .rsplit("by ")
        .next()
        .unwrap()
        .trim_end_matches(" px")
        .parse()
        .unwrap();
    let right = 32.0 + TITLE.chars().count() as f64 * 20.0 / 2.0;
    assert!(
        (right - 696.0 - 3.0..=right - 696.0).contains(&by),
        "N × font-size / 2 is the width: {warnings:?}"
    );
    assert_eq!(
        warnings_of(&panel(760, false)),
        Vec::<String>::new(),
        "a wide enough panel"
    );
    // Drawn after the text, the rect is on top of it, not behind it.
    assert_eq!(warnings_of(&panel(680, true)), Vec::<String>::new());
    // An outline is not a panel; nor is a small filled shape the label only touches.
    let outline = format!(
        "<rect x='16' y='704' width='200' height='80' fill='none' stroke='red'/><text x='32' y='738' font-size='20'>{TITLE}</text>"
    );
    assert_eq!(warnings_of(&outline), Vec::<String>::new());
    let touched = format!(
        "<circle cx='40' cy='732' r='12' fill='red'/><text x='32' y='738' font-size='20'>{TITLE}</text>"
    );
    assert_eq!(warnings_of(&touched), Vec::<String>::new());
    // The panel is the last filled shape under the text's center, not a backdrop below it.
    let plate = format!(
        "<rect width='1280' height='800' fill='#000' opacity='0.2'/><rect x='16' y='704' width='400' height='80' fill='#111'/><text x='32' y='738' font-size='20'>{TITLE}</text>"
    );
    let warnings = warnings_of(&plate);
    assert!(
        warnings.len() == 1 && warnings[0].contains("on the right by"),
        "{warnings:?}"
    );
}

proptest! {
    /// The reported amount is the fix: widening the panel by it (plus a pixel of rounding)
    /// silences the warning; a panel 2 px narrower than that still warns. (The line is
    /// ≈ 690 px wide from x = 32: a panel under 360 px doesn't reach its center, so isn't
    /// behind it, and one over ≈ 700 px holds it.)
    #[test]
    fn the_reported_overflow_is_what_the_panel_lacks(width in 380u32..680) {
        let overlay = |width: u32| format!(
            "<rect x='16' y='704' width='{width}' height='80' fill='#111'/>\
             <text x='32' y='738' font-size='20'>{TITLE}</text>"
        );
        let warnings = warnings_of(&overlay(width));
        prop_assert_eq!(warnings.len(), 1, "{:?}", warnings);
        let by: u32 = warnings[0]
            .split("on the right by ")
            .nth(1)
            .and_then(|rest| rest.split(" px").next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{warnings:?}"));
        prop_assert_eq!(warnings_of(&overlay(width + by + 1)), Vec::<String>::new());
        prop_assert_eq!(warnings_of(&overlay(width + by - 2)).len(), 1);
    }
}

/// `{{utc}}` writes the time the annotation was requested — what an agent stamps its image
/// with (playtest guide §6a) instead of a time it would have to guess.
#[test]
fn utc_expands_to_the_annotation_time() {
    // From `date -u -d @<secs> +"%Y-%m-%d %H:%M UTC"`.
    for (secs, expected) in [
        (0, "1970-01-01 00:00 UTC"),
        (951_782_400, "2000-02-29 00:00 UTC"),
        (951_868_799, "2000-02-29 23:59 UTC"),
        (1_709_164_800, "2024-02-29 00:00 UTC"),
        (4_107_542_340, "2100-02-28 23:59 UTC"),
        (253_402_300_799, "9999-12-31 23:59 UTC"),
        (1_797_370_000, "2026-12-15 21:26 UTC"),
    ] {
        assert_eq!(fuzz::format_utc(secs), expected, "{secs}");
    }
    let stamp = "<text x='8' y='20'>annotated by Model at abcd1234, {{utc}}</text>";
    let (expanded, count) = fuzz::expand_anchors_at(stamp, [64, 32], None, 1_797_370_000).unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        expanded,
        "<text x='8' y='20'>annotated by Model at abcd1234, 2026-12-15 21:26 UTC</text>"
    );
    assert!(
        fuzz::sanitize_svg(&expanded).is_ok(),
        "the stamp passes the allowlist"
    );
    // It is text: as a coordinate, the allowlist refuses it.
    let (misused, _) = fuzz::expand_anchors_at(
        "<rect x='{{utc}}' width='4' height='4'/>",
        [64, 32],
        None,
        0,
    )
    .unwrap();
    assert!(fuzz::sanitize_svg(&misused).is_err(), "{misused}");
}

/// The calendar by counting: whole years, then whole months, from 1970.
fn naive_utc(secs: u64) -> String {
    let leap = |y: u64| (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let (mut days, minutes) = (secs / 86_400, secs % 86_400 / 60);
    let mut year = 1970;
    while days >= if leap(year) { 366 } else { 365 } {
        days -= if leap(year) { 366 } else { 365 };
        year += 1;
    }
    let lengths = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    while days >= lengths[month] {
        days -= lengths[month];
        month += 1;
    }
    format!(
        "{year:04}-{:02}-{:02} {:02}:{:02} UTC",
        month + 1,
        days + 1,
        minutes / 60,
        minutes % 60
    )
}

proptest! {
    #[test]
    fn utc_matches_a_day_count(secs in 0u64..253_402_300_800) {
        prop_assert_eq!(fuzz::format_utc(secs), naive_utc(secs));
    }
}

/// `{{harness}}` writes `bevy_mcp_harness <version>` into the stamp — escaped, since an
/// unreleased build's version is `<unreleased>`, which would otherwise parse as a tag.
#[test]
fn harness_expands_to_the_name_and_version() {
    let version = bevy_mcp_harness::HARNESS_VERSION;
    assert!(
        version == "<unreleased>" || version == env!("CARGO_PKG_VERSION"),
        "{version}"
    );
    let stamp = "<text x='8' y='20'>{{harness}}</text>";
    let (expanded, _) = fuzz::expand_anchors_at(stamp, [64, 32], None, 0).unwrap();
    let escaped = version.replace('<', "&lt;").replace('>', "&gt;");
    assert_eq!(
        expanded,
        format!("<text x='8' y='20'>bevy_mcp_harness {escaped}</text>")
    );
    let body = fuzz::sanitize_svg(&expanded).expect("the stamp passes the allowlist");
    assert!(
        body.contains(&format!("bevy_mcp_harness {escaped}")),
        "{body}"
    );
    let png = fuzz::annotate_png(&fuzz::tiny_png_bytes(64, 32), &expanded);
    assert!(png.is_ok(), "it renders: {png:?}");
}

proptest! {
    /// The font decoder on any bytes, and on the bundled font cut or flipped anywhere: an
    /// sfnt or an error, never a panic.
    #[test]
    fn woff2_decoding_never_panics(
        bytes in prop::collection::vec(any::<u8>(), 0..512),
        cut in 0usize..141_104,
        flip in 0usize..141_104,
    ) {
        let _ = fuzz::woff2_decode(&bytes);
        let bundled = include_bytes!("../assets/fonts/IosevkaSlabMonoFixed-Regular.woff2");
        let _ = fuzz::woff2_decode(&bundled[..cut.min(bundled.len())]);
        let mut flipped = bundled.to_vec();
        let at = flip % flipped.len();
        flipped[at] ^= 0x5a;
        let _ = fuzz::woff2_decode(&flipped);
    }
}

/// The `x`, `y`, `width`, `height` of the stamp's plate (its first element).
fn plate(svg: &str) -> [i64; 4] {
    let rect = &svg[..svg.find("/>").unwrap()];
    ["x", "y", "width", "height"].map(|name| {
        let start = rect.find(&format!(" {name}=\"")).unwrap() + name.len() + 3;
        rect[start..start + rect[start..].find('"').unwrap()]
            .parse()
            .unwrap()
    })
}

const CORNERS: [&str; 4] = ["top-right", "top-left", "bottom-right", "bottom-left"];

proptest! {
    /// Any model and commit (markup characters included) on an image with room for the
    /// plate: the plate is `characters × 7 + 28` px wide, 16 px from the chosen corner's two
    /// edges, the text is escaped, and the result passes the allowlist.
    #[test]
    fn the_stamp_sits_in_its_corner_sized_to_its_text(
        app in "[^\\p{Cc}]{1,64}",
        model in "[^\\p{Cc}]{1,64}",
        commit in "[^\\p{Cc}]{1,64}",
        corner in 0usize..4,
        width in 1200u32..4000,
        height in 120u32..3000,
        now in 0u64..4_102_444_800,
    ) {
        prop_assume!([&app, &model, &commit].iter().all(|field| !field.trim().is_empty()));
        prop_assume!(![&app, &model, &commit].iter().any(|field| field.contains(['\u{fffe}', '\u{ffff}'])));
        let svg = fuzz::annotation_stamp(&app, &model, &commit, Some(CORNERS[corner]), [width, height], now)
            .unwrap();
        let [x, y, w, h] = plate(&svg);
        let line_one = format!("{} at {}", app.trim(), commit.trim()).chars().count();
        let line_two = format!("annotated by {}", model.trim()).chars().count();
        let line_three = format!(
            "{} · bevy_mcp_harness {}",
            fuzz::format_utc(now),
            bevy_mcp_harness::HARNESS_VERSION
        )
        .chars()
        .count();
        prop_assert_eq!(w, line_one.max(line_two).max(line_three) as i64 * 7 + 28);
        prop_assert_eq!(h, 72);
        let (left, top) = (corner % 2 == 1, corner < 2);
        prop_assert_eq!(x, if left { 16 } else { i64::from(width) - 16 - w });
        prop_assert_eq!(y, if top { 16 } else { i64::from(height) - 16 - 72 });
        // No markup from the fields: exactly the plate and three text lines survive.
        let body = fuzz::sanitize_svg(&svg).unwrap();
        prop_assert_eq!(body.matches("<rect").count(), 1);
        prop_assert_eq!(body.matches("<text").count(), 3);
    }
}

/// A plausible stamp's text stays on its plate and on the image (the renderer's own overflow
/// check, so the width arithmetic is checked against the real font), in every corner.
#[test]
fn the_stamp_text_fits_its_plate() {
    for corner in CORNERS {
        let svg = fuzz::annotation_stamp(
            "physics_3d",
            "Claude Opus 5.5",
            "052b7cd8+dirty",
            Some(corner),
            [1280, 800],
            1_797_380_000,
        )
        .unwrap();
        assert_eq!(warnings_of(&svg), Vec::<String>::new(), "{corner}: {svg}");
    }
}

#[test]
fn stamp_mistakes_name_the_field() {
    let stamp = |model: &str, commit: &str, corner: Option<&str>| {
        fuzz::annotation_stamp("menu_ui", model, commit, corner, [1280, 800], 0).unwrap_err()
    };
    assert!(
        fuzz::annotation_stamp("", "m", "abc", None, [1280, 800], 0)
            .unwrap_err()
            .contains("McpHarnessConfig::app_name is empty")
    );
    assert!(
        fuzz::annotation_stamp("a\u{1b}", "m", "abc", None, [1280, 800], 0)
            .unwrap_err()
            .contains("McpHarnessConfig::app_name contains a control character")
    );
    assert!(stamp(" ", "abc", None).contains("stamp.model is empty"));
    assert!(stamp("m", &"c".repeat(65), None).contains("stamp.commit is over 64"));
    assert!(stamp("m\u{7}", "abc", None).contains("control character"));
    assert!(stamp("m", "a\u{ffff}", None).contains("stamp.commit contains a noncharacter"));
    assert!(stamp("\u{fffe}", "abc", None).contains("stamp.model contains a noncharacter"));
    assert!(stamp("m", "abc", Some("middle")).contains("top-right, top-left"));
}

/// A `style` declaration and the presentation attribute it overrides are written once, with
/// the declaration's value (CSS precedence), in either order; a later declaration wins.
/// Writing both made a duplicate attribute — not well-formed XML, so sanitizing its own
/// output failed (a fuzzcheck finding, `seeds/pure/style_overrides_attribute`).
#[test]
fn a_style_declaration_overrides_its_attribute_once() {
    for svg in [
        r#"<line stroke-width="3" style="stroke-width:0"/>"#,
        r#"<line style="stroke-width:0" stroke-width="3"/>"#,
        r#"<line style="stroke-width:5; stroke-width:0"/>"#,
    ] {
        let clean = fuzz::sanitize_svg(svg).expect(svg);
        assert_eq!(clean.matches("stroke-width").count(), 1, "{svg} → {clean}");
        assert!(clean.contains(r#"stroke-width="0""#), "{svg} → {clean}");
        assert_eq!(
            fuzz::sanitize_svg(&clean).as_ref(),
            Ok(&clean),
            "idempotent: {svg}"
        );
    }
}

/// review_0005 E11: `e:` and `ui:` anchors accept Bevy's `NvG` display entity-id form in
/// addition to raw `u64` bits.
#[test]
fn anchors_accept_display_entity_ids() {
    let e_bits = 4_294_966_683_u64; // 612v0
    let ui_bits = 8_589_933_367_u64; // 1224v1
    let sidecar = json!({
        "entities": [{"entity": e_bits, "name": "crate", "bounding_box": [10, 20, 30, 40]}],
        "ui": [{"entity": ui_bits, "text": "Play", "rect": [100, 200, 80, 40]}],
    });
    assert_eq!(
        fuzz::expand_anchors("{{e:612v0.cx}},{{ui:1224v1.right}}", [1280, 800], Some(&sidecar))
            .unwrap(),
        ("25,180".to_owned(), 2)
    );
}

#[test]
fn uptime_formatting_handles_edges_and_rounding() {
    for (secs, expected) in [
        (0.0, "+00:00.0"),
        (-5.0, "+00:00.0"),
        (f64::NAN, "+00:00.0"),
        (f64::INFINITY, "+00:00.0"),
        (0.04, "+00:00.0"),
        (0.05, "+00:00.1"),
        (12.34, "+00:12.3"),
        (59.96, "+01:00.0"),
        (84.52, "+01:24.5"),
        (3599.96, "+1:00:00.0"),
        (3661.24, "+1:01:01.2"),
    ] {
        assert_eq!(fuzz::format_uptime(secs), expected, "{secs}");
    }
}

#[test]
fn stamp_includes_frame_and_uptime_and_anchors_expand_them() {
    let sidecar = json!({
        "frame": 1969,
        "elapsed_secs": 84.52,
    });
    let (expanded, count) =
        fuzz::expand_anchors("<text x='8' y='20'>f={{frame}} t={{uptime}}</text>", [1280, 800], Some(&sidecar))
            .unwrap();
    assert_eq!(count, 2);
    assert_eq!(expanded, "<text x='8' y='20'>f=1969 t=+01:24.5</text>");
    assert!(fuzz::sanitize_svg(&expanded).is_ok());

    let svg = fuzz::annotation_stamp_with_timing(
        "p19-client",
        "Antigravity",
        "10e3f2a7",
        Some("top-right"),
        [1280, 800],
        1_797_370_000,
        Some(1969),
        Some(84.52),
    )
    .unwrap();
    assert!(
        svg.contains("p19-client at 10e3f2a7 · frame 1969 · +01:24.5"),
        "{svg}"
    );
    let [_, _, w, h] = plate(&svg);
    let line_one = "p19-client at 10e3f2a7 · frame 1969 · +01:24.5"
        .chars()
        .count();
    let line_two = format!(
        "{} · bevy_mcp_harness {}",
        fuzz::format_utc(1_797_370_000),
        bevy_mcp_harness::HARNESS_VERSION
    )
    .chars()
    .count();
    let line_three = "annotated by Antigravity".chars().count();
    assert_eq!(w, line_one.max(line_two).max(line_three) as i64 * 7 + 28);
    assert_eq!(h, 72);
    let body = fuzz::sanitize_svg(&svg).unwrap();
    assert_eq!(body.matches("<text").count(), 3);
}
