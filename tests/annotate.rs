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

/// The README's caption panel: 760 px of panel for a 20 px bold line that needs more.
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
    let warnings = warnings_of(&panel(760, false));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("text \"Route: around goblin_1 to the ring, then…\" runs past the panel behind it on the right by ")
            && warnings[0].ends_with(" px"),
        "{warnings:?}"
    );
    assert_eq!(
        warnings_of(&panel(900, false)),
        Vec::<String>::new(),
        "a wide enough panel"
    );
    // Drawn after the text, the rect is on top of it, not behind it.
    assert_eq!(warnings_of(&panel(760, true)), Vec::<String>::new());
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
