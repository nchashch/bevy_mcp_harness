//! Set-of-marks screenshots (`game/screenshot` `{"marks": true}`): the served view gets a
//! numbered box on every on-screen entity and clickable UI row, and the poll answers a `marks`
//! table — mark number → entity, name / text, center and rect in screenshot pixels. A vision
//! model then says "mark 7" instead of estimating where the red cube's middle is, and acts on
//! the table's exact center (`mouse_input move_to`, `click_entity`, `click_node`).
//!
//! The boxes are drawn on the **served view only** (after crop and downscale, so lines stay one
//! pixel wide and labels readable); the file on disk stays the clean capture. Marks are taken
//! when the capture is requested — the world state of the frame being captured.

use super::*;

/// The most marks one capture carries (nearest entities and front-most rows first).
pub(crate) const MAX_MARKS: usize = 60;

/// One numbered box, in capture pixels.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    pub(crate) number: u32,
    /// `[x, y, w, h]`.
    pub(crate) rect: [f32; 4],
}

/// The marks for a capture through `camera` (else the default scene camera): on-screen
/// entities by depth (nearest first), then clickable UI rows (front-most first). Returns the
/// boxes to draw and the table the poll serves.
pub(crate) fn collect_marks(
    world: &mut World,
    camera: Option<Entity>,
) -> (Vec<Mark>, Vec<serde_json::Value>) {
    let mut marks = Vec::new();
    let mut table = Vec::new();
    let mut push = |rect: [f32; 4], mut row: serde_json::Value| {
        if marks.len() >= MAX_MARKS || rect[2] < 1.0 || rect[3] < 1.0 {
            return;
        }
        let number = marks.len() as u32 + 1;
        row["mark"] = json!(number);
        row["center"] = json!([
            (rect[0] + rect[2] / 2.0).round(),
            (rect[1] + rect[3] / 2.0).round()
        ]);
        row["rect"] = json!(rect.map(f32::round));
        marks.push(Mark { number, rect });
        table.push(row);
    };
    let camera = camera.or_else(|| default_scene_camera(world));
    if let Some(camera) = camera
        && let Ok(entities) = entities_on_screen_data(world, camera)
    {
        for entity in entities {
            let Some(rect) = rect_of(&entity["bounding_box"]) else {
                continue;
            };
            let mut row = json!({"kind": "entity", "entity": entity["entity"]});
            if let Some(name) = entity.get("name") {
                row["name"] = name.clone();
            }
            push(rect, row);
        }
    }
    if world.contains_resource::<UiStack>() {
        let filter = UiFilter {
            clickable_only: true,
            text_contains: None,
        };
        let dump = ui_dump_snapshot(world, &filter);
        // `nodes` is back-to-front; the front-most rows are the ones a click reaches.
        for node in dump["nodes"].as_array().into_iter().flatten().rev() {
            let Some(rect) = rect_of(&node["rect"]) else {
                continue;
            };
            let mut row = json!({"kind": "ui", "entity": node["entity"]});
            for key in ["text", "name", "role"] {
                if let Some(value) = node.get(key) {
                    row[key] = value.clone();
                }
            }
            push(rect, row);
        }
    }
    (marks, table)
}

fn rect_of(value: &serde_json::Value) -> Option<[f32; 4]> {
    let items = value.as_array()?;
    let mut rect = [0.0; 4];
    for (slot, item) in rect.iter_mut().zip(items) {
        *slot = item.as_f64()? as f32;
    }
    (items.len() == 4 && rect.iter().all(|v| v.is_finite())).then_some(rect)
}

/// Mark colours, cycled by number: saturated and distinct from each other on most scenes.
const PALETTE: [[u8; 3]; 6] = [
    [255, 40, 200],
    [0, 220, 255],
    [255, 200, 0],
    [60, 255, 60],
    [255, 90, 30],
    [150, 110, 255],
];

/// 3×5 digit glyphs, one row per `u8` (bit 2 = left column).
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// Draws `marks` onto a served view. `origin` is the crop's top-left and `scale` the view's
/// pixels per capture pixel, mapping a mark's capture rect into the view. Boxes are 1 px
/// outlines in the mark's colour; the number sits on a filled tag just above the box's
/// top-left corner (inside the box at the top edge; always inside the image). Never panics on any geometry: every
/// pixel write is bounds-checked.
pub(crate) fn draw_marks(
    image: &mut image::RgbImage,
    marks: &[Mark],
    origin: [f32; 2],
    scale: f32,
) {
    let (width, height) = (image.width() as i64, image.height() as i64);
    if width == 0 || height == 0 || !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let put = |image: &mut image::RgbImage, x: i64, y: i64, color: [u8; 3]| {
        if (0..width).contains(&x) && (0..height).contains(&y) {
            image.put_pixel(x as u32, y as u32, image::Rgb(color));
        }
    };
    // Glyph pixel size: readable on a downscaled overview, not huge on a full frame.
    let glyph = if width.max(height) >= 1200 { 3 } else { 2 };
    for mark in marks {
        let color = PALETTE[(mark.number as usize - 1) % PALETTE.len()];
        let to_view = |v: f32, o: f32| ((v - o) * scale).round().clamp(-1e6, 1e6) as i64;
        let x0 = to_view(mark.rect[0], origin[0]);
        let y0 = to_view(mark.rect[1], origin[1]);
        let x1 = to_view(mark.rect[0] + mark.rect[2], origin[0]) - 1;
        let y1 = to_view(mark.rect[1] + mark.rect[3], origin[1]) - 1;
        if x1 < 0 || y1 < 0 || x0 >= width || y0 >= height {
            continue;
        }
        for x in x0.max(0)..=x1.min(width - 1) {
            put(image, x, y0, color);
            put(image, x, y1, color);
        }
        for y in y0.max(0)..=y1.min(height - 1) {
            put(image, x0, y, color);
            put(image, x1, y, color);
        }
        // The tag: digits in black on the mark colour, clamped into the image.
        let text = mark.number.to_string();
        let tag_w = (text.len() as i64 * 4 + 1) * glyph;
        let tag_h = 7 * glyph;
        // Above the box's top-left corner, so it never covers a small object; inside the box
        // when the box touches the top edge.
        let tx = x0.clamp(0, (width - tag_w).max(0));
        let above = y0 - tag_h;
        let ty = if above >= 0 { above } else { y0 }.clamp(0, (height - tag_h).max(0));
        for y in ty..ty + tag_h {
            for x in tx..tx + tag_w {
                put(image, x, y, color);
            }
        }
        for (index, digit) in text.bytes().enumerate() {
            let rows = DIGITS[(digit - b'0') as usize];
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..3 {
                    if bits & (0b100 >> col) != 0 {
                        let px = tx + (1 + index as i64 * 4 + col) * glyph;
                        let py = ty + (1 + row as i64) * glyph;
                        for dy in 0..glyph {
                            for dx in 0..glyph {
                                put(image, px + dx, py + dy, [0, 0, 0]);
                            }
                        }
                    }
                }
            }
        }
    }
}
