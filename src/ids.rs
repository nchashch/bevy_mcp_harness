//! The ids view's pixels, as pure functions: what `game/screenshot {"debug_view": "ids"}`
//! renders (`brp::ids_view`), how its frame becomes the file on disk, and how the file is
//! read back (the poll's table, the served false-colour view, the overlay's pixel-exact
//! picking and outlines).
//!
//! On the GPU every mesh is drawn in one flat colour that encodes its index in the capture's
//! `ids` table: red the high byte, green the low byte, blue a check byte of both
//! ([`colour_of`]); the background is cleared to black. A pixel whose blue byte doesn't check
//! was drawn by something the swap didn't reach (a custom render pass, a gizmo, a particle
//! system, a sprite) and is [`UNIDENTIFIED`], never guessed. The UI is painted afterwards on
//! the CPU, from the capture's own `ui` rects ([`paint_rects`]). The file is a 16-bit grey
//! PNG of the indices: 0 nothing drawn, `v` the table's row `v - 1`, [`UNIDENTIFIED`] drawn
//! but not identified.
//!
//! The colour round trip is exact: the shader writes `srgb_to_linear(byte / 255)` and the
//! sRGB target encodes it back to the byte (the f16 of an HDR intermediate is off by under
//! 0.06 of a step), with MSAA, tonemapping and every post pass off on the camera that draws
//! it. The check byte is there for what that doesn't cover.

use serde_json::Value;

/// A pixel drawn by something the ids view doesn't identify (its colour doesn't check).
pub(crate) const UNIDENTIFIED: u16 = u16::MAX;
/// The most rows an ids table has (0 and [`UNIDENTIFIED`] are taken).
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) const MAX_ROWS: usize = (u16::MAX - 1) as usize;

/// The check byte of an index's red and green bytes. Black (index 0) never checks, so the
/// cleared background is never an index.
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
fn check(red: u8, green: u8) -> u8 {
    red.wrapping_mul(31)
        .wrapping_add(green.wrapping_mul(17))
        .wrapping_add(0x9d)
}

/// The colour index `index` is drawn in: `[high byte, low byte, check byte]`.
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn colour_of(index: u16) -> [u8; 3] {
    let [red, green] = index.to_be_bytes();
    [red, green, check(red, green)]
}

/// The index a rendered pixel holds: 0 for the black background, [`UNIDENTIFIED`] for a
/// colour that doesn't check or names no row (`rows` rows exist).
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn index_of([red, green, blue]: [u8; 3], rows: usize) -> u16 {
    if [red, green, blue] == [0, 0, 0] {
        return 0;
    }
    let index = u16::from_be_bytes([red, green]);
    if blue != check(red, green) || index == 0 || usize::from(index) > rows {
        return UNIDENTIFIED;
    }
    index
}

/// The linear value the shader writes for an sRGB byte, so the sRGB target stores the byte.
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn srgb_to_linear(byte: u8) -> f32 {
    let v = f32::from(byte) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// The rendered frame's indices: one per pixel of `rgb` (row-major RGB bytes), `rows` rows.
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn indices_of_frame(rgb: &[u8], rows: usize) -> Vec<u16> {
    let (pixels, _) = rgb.as_chunks::<3>();
    pixels.iter().map(|&px| index_of(px, rows)).collect()
}

/// Paints `rects` (`[x, y, w, h]` in pixels, with their index) over `values`, in order — the
/// UI's render order, so a later row covers an earlier one. Clipped to the frame.
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn paint_rects(
    values: &mut [u16],
    [width, height]: [u32; 2],
    rects: &[([i64; 4], u16)],
) {
    if values.len() as u64 != u64::from(width) * u64::from(height) {
        return;
    }
    for &([x, y, w, h], index) in rects {
        let x0 = x.clamp(0, i64::from(width)) as usize;
        let y0 = y.clamp(0, i64::from(height)) as usize;
        let x1 = x.saturating_add(w).clamp(0, i64::from(width)) as usize;
        let y1 = y.saturating_add(h).clamp(0, i64::from(height)) as usize;
        for row in y0..y1 {
            let start = row * width as usize;
            values[start + x0..start + x1.max(x0)].fill(index);
        }
    }
}

/// The UI rows an ids capture paints, from a capture's `ui` table (`{entity, rect, name?,
/// text?, role?}`, render order): those with text, a name or a role — what a person sees as
/// a thing — and not covering most of the frame (a named root would cover the scene).
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn ui_rows(ui: &Value, [width, height]: [u32; 2]) -> Vec<(Value, [i64; 4])> {
    let whole = f64::from(width) * f64::from(height);
    ui.as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["text"].is_string() || row["name"].is_string() || row["role"].is_string())
        .filter_map(|row| {
            let rect: Vec<i64> = row["rect"]
                .as_array()?
                .iter()
                .map(Value::as_i64)
                .collect::<Option<_>>()?;
            let [x, y, w, h] = rect[..] else { return None };
            (w > 0 && h > 0 && (w as f64) * (h as f64) < whole * 0.9)
                .then(|| (row["entity"].clone(), [x, y, w, h]))
        })
        .collect()
}

/// The indices as a 16-bit grey PNG.
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn encode_png(values: Vec<u16>, [width, height]: [u32; 2]) -> Result<Vec<u8>, String> {
    let image = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_raw(width, height, values)
        .ok_or("the indices don't fill the frame")?;
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma16(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok(out.into_inner())
}

/// An ids capture's indices and `[width, height]`; `None` for anything but a 16-bit grey PNG
/// (a plain capture, a truncated file) or one over 64 megapixels.
pub(crate) fn decode_png(bytes: &[u8]) -> Option<(Vec<u16>, [u32; 2])> {
    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    if u64::from(width) * u64::from(height) > 64 << 20
        || image::ImageDecoder::color_type(&decoder) != image::ColorType::L16
    {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 << 20);
    image::ImageDecoder::set_limits(&mut decoder, limits).ok()?;
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    let image::DynamicImage::ImageLuma16(grey) = image else {
        return None;
    };
    Some((grey.into_raw(), [width, height]))
}

/// What one row of the table covers in the frame: its pixel count and the box around them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Coverage {
    pub pixels: u64,
    /// `[x, y, w, h]`; meaningless while `pixels` is 0.
    pub rect: [u32; 4],
}

/// Each row's [`Coverage`] (`rows` rows; index `v` is entry `v - 1`) and the count of
/// [`UNIDENTIFIED`] pixels. Indices past the table are counted as unidentified.
pub(crate) fn coverage(values: &[u16], width: u32, rows: usize) -> (Vec<Coverage>, u64) {
    let width = width.max(1) as usize;
    let mut bounds: Vec<(u64, [u32; 4])> = vec![(0, [u32::MAX, u32::MAX, 0, 0]); rows];
    let mut unidentified = 0;
    for (i, &v) in values.iter().enumerate() {
        if v == 0 {
            continue;
        }
        let Some((count, [x0, y0, x1, y1])) = bounds.get_mut(usize::from(v) - 1) else {
            unidentified += 1;
            continue;
        };
        let (x, y) = ((i % width) as u32, (i / width) as u32);
        *count += 1;
        *x0 = (*x0).min(x);
        *y0 = (*y0).min(y);
        *x1 = (*x1).max(x + 1);
        *y1 = (*y1).max(y + 1);
    }
    let rows = bounds
        .into_iter()
        .map(|(pixels, [x0, y0, x1, y1])| Coverage {
            pixels,
            rect: if pixels == 0 {
                [0; 4]
            } else {
                [x0, y0, x1 - x0, y1 - y0]
            },
        })
        .collect();
    (rows, unidentified)
}

/// The false colour a person or an agent sees for index `v`: black for nothing, white for
/// [`UNIDENTIFIED`], else a hue that neighbouring indices don't share (golden-ratio steps).
pub(crate) fn palette(v: u16) -> [u8; 3] {
    match v {
        0 => [0, 0, 0],
        UNIDENTIFIED => [255, 255, 255],
        v => {
            let hue = (f32::from(v) * 0.618_034).fract() * 6.0;
            let light = if v % 2 == 0 { 0.95 } else { 0.75 };
            let (s, l) = (0.8 * light, light);
            let x = 1.0 - ((hue % 2.0) - 1.0).abs();
            let (r, g, b) = match hue as u32 {
                0 => (1.0, x, 0.0),
                1 => (x, 1.0, 0.0),
                2 => (0.0, 1.0, x),
                3 => (0.0, x, 1.0),
                4 => (x, 0.0, 1.0),
                _ => (1.0, 0.0, x),
            };
            let mix = |c: f32| ((l - s + s * c) * 255.0).round() as u8;
            [mix(r), mix(g), mix(b)]
        }
    }
}

/// The indices in false colour ([`palette`]).
pub(crate) fn false_colour(values: &[u16], [width, height]: [u32; 2]) -> Option<image::RgbImage> {
    let rgb: Vec<u8> = values.iter().flat_map(|&v| palette(v)).collect();
    image::RgbImage::from_raw(width, height, rgb)
}

/// A 16-bit ids capture's bytes as a false-colour PNG; `None` if they aren't one.
pub(crate) fn false_colour_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let (values, size) = decode_png(bytes)?;
    let image = false_colour(&values, size)?;
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// A capture file as a person sees it: an ids capture in false colour, a depth capture with
/// its contrast stretched ([`depth_contrast`]) unless `raw_depth`, any other image as it is.
/// Only what is shown: the file keeps its values. `None` if it can't be read.
#[cfg_attr(not(feature = "overlay"), allow(dead_code))]
pub(crate) fn open_for_display(
    path: &std::path::Path,
    raw_depth: bool,
) -> Option<image::DynamicImage> {
    let bytes = std::fs::read(path).ok()?;
    if let Some((values, size)) = decode_png(&bytes) {
        return false_colour(&values, size).map(image::DynamicImage::ImageRgb8);
    }
    let image = image::load_from_memory(&bytes).ok()?;
    if raw_depth || !is_depth_capture(path) {
        return Some(image);
    }
    let mut rgb = image.into_rgb8();
    depth_contrast(&mut rgb);
    Some(image::DynamicImage::ImageRgb8(rgb))
}

/// A depth view's capture: by its name (the overlay's `<ms>-human-depth`), else by its
/// sidecar's `debug_view` (an agent's capture has a label of its own). The sidecar is only
/// searched, never parsed, and only up to [`MAX_SIDECAR_SEARCH`]: this runs per thumbnail.
pub(crate) fn is_depth_capture(path: &std::path::Path) -> bool {
    if path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.ends_with("-depth"))
    {
        return true;
    }
    let sidecar = path.with_extension("json");
    std::fs::metadata(&sidecar).is_ok_and(|meta| meta.len() <= MAX_SIDECAR_SEARCH)
        && std::fs::read(&sidecar).is_ok_and(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            text.contains("\"debug_view\": \"depth\"") || text.contains("\"debug_view\":\"depth\"")
        })
}

/// The largest sidecar [`is_depth_capture`] reads.
const MAX_SIDECAR_SEARCH: u64 = 64 << 20;

/// The darkest grey a depth surface is shown as: the background (depth 0, nothing drawn)
/// stays black, apart from the farthest surface.
const DEPTH_FLOOR: f32 = 48.0;

/// The depth view made readable, keeping what it means. Bevy's depth is reverse-Z (nearer is
/// brighter, nothing drawn is 0) and falls off as 1/distance, so most of a scene sits in a
/// few dark greys. Each grey level of the image is mapped through one lookup table: 0 stays
/// black, and the levels present go to [`DEPTH_FLOOR`]..255 by their share of the drawn
/// pixels (histogram equalization, 80 %) blended with a linear stretch of their range (20 %).
/// The map is increasing, so nearer is still brighter and equal depths stay equal; only
/// distances between levels change. Pixels that aren't grey (the game's UI over the view) are
/// left as they are.
pub(crate) fn depth_contrast(image: &mut image::RgbImage) {
    let grey = |p: &image::Rgb<u8>| p[0] == p[1] && p[1] == p[2];
    let mut histogram = [0u64; 256];
    for pixel in image.pixels().filter(|p| grey(p) && p[0] > 0) {
        histogram[pixel[0] as usize] += 1;
    }
    let total: u64 = histogram.iter().sum();
    let present = |level: &usize| histogram[*level] > 0;
    let (Some(low), Some(high)) = ((1..256).find(present), (1..256).rev().find(present)) else {
        return;
    };
    let mut table = [0u8; 256];
    let mut below = 0u64;
    for level in 1..256 {
        // The level's middle in the distribution, so a level holding every pixel isn't
        // pushed to white.
        let share = (below as f64 + histogram[level] as f64 / 2.0) / total as f64;
        below += histogram[level];
        let linear = if high > low {
            (level.clamp(low, high) - low) as f64 / (high - low) as f64
        } else {
            1.0
        };
        let t = 0.8 * share + 0.2 * linear;
        table[level] = (DEPTH_FLOOR as f64 + (255.0 - DEPTH_FLOOR as f64) * t).round() as u8;
    }
    for pixel in image.pixels_mut().filter(|p| grey(p)) {
        let v = table[pixel[0] as usize];
        *pixel = image::Rgb([v, v, v]);
    }
}

/// The dark halo on both sides of an outline: it keeps the outline visible on any view,
/// light or dark, flat or busy (the normals and wireframe views blended a plain yellow line in).
pub(crate) const OUTLINE_HALO: [u8; 4] = [10, 10, 14, 235];

/// The outlines of the indices in `marked` (each with its RGBA colour) at `out` size, as RGBA
/// bytes. A marked shape's outline is its colour on its border, `thickness` pixels (in the
/// output) inward from the edge, with an [`OUTLINE_HALO`] band `halo` pixels wide on each side
/// of it: inside the shape past the colour, and outside it. Distances are Chebyshev (square)
/// to the nearest edge pixel of a marked shape, where an edge pixel is a marked one whose
/// 4-neighbour isn't the same index (or is off the image). The indices are sampled
/// nearest-neighbour, so the outline keeps its width however the capture is scaled. Only the
/// marked indices' boxes, grown by the outline's reach, are scanned.
#[cfg_attr(not(feature = "overlay"), allow(dead_code))]
pub(crate) fn outlines(
    values: &[u16],
    [width, height]: [u32; 2],
    out: [u32; 2],
    marked: &[(u16, [u8; 4])],
    thickness: u32,
    halo: u32,
) -> Vec<u8> {
    let [ow, oh] = [out[0].max(1), out[1].max(1)];
    let mut rgba = vec![0u8; ow as usize * oh as usize * 4];
    if values.len() as u64 != u64::from(width) * u64::from(height)
        || width == 0
        || height == 0
        || marked.is_empty()
    {
        return rgba;
    }
    let colour_of = |v: u16| {
        (v != 0)
            .then(|| marked.iter().find(|(m, _)| *m == v).map(|&(_, c)| c))
            .flatten()
    };
    let t = i64::from(thickness.max(1));
    let h = i64::from(halo);
    let reach = t + h;
    // The marked indices' box in the source, then in the output, grown by the reach.
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (i, v) in values.iter().enumerate() {
        if colour_of(*v).is_some() {
            let (x, y) = ((i % width as usize) as u32, (i / width as usize) as u32);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    if x1 == 0 {
        return rgba;
    }
    let to_out =
        |v: u32, from: u32, to: u32| (u64::from(v) * u64::from(to) / u64::from(from)) as i64;
    let rx0 = (to_out(x0, width, ow) - 1 - reach).max(0);
    let ry0 = (to_out(y0, height, oh) - 1 - reach).max(0);
    let rx1 = (to_out(x1, width, ow) + 1 + reach).min(i64::from(ow));
    let ry1 = (to_out(y1, height, oh) + 1 + reach).min(i64::from(oh));
    let (rw, rh) = ((rx1 - rx0) as usize, (ry1 - ry0) as usize);
    if rw == 0 || rh == 0 {
        return rgba;
    }
    let sample = |x: i64, y: i64| -> Option<u16> {
        if x < 0 || y < 0 || x >= i64::from(ow) || y >= i64::from(oh) {
            return None;
        }
        let sx = (x as u64 * u64::from(width) / u64::from(ow)) as usize;
        let sy = (y as u64 * u64::from(height) / u64::from(oh)) as usize;
        values.get(sy * width as usize + sx).copied()
    };
    // The region's indices, and its edge pixels (by their index; 0 = not an edge).
    let mut label = vec![0u16; rw * rh];
    let mut edge = vec![0u16; rw * rh];
    for ry in 0..rh {
        for rx in 0..rw {
            let (x, y) = (rx0 + rx as i64, ry0 + ry as i64);
            let v = sample(x, y).unwrap_or(0);
            label[ry * rw + rx] = v;
            if colour_of(v).is_some()
                && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|&(dx, dy)| sample(x + dx, y + dy) != Some(v))
            {
                edge[ry * rw + rx] = v;
            }
        }
    }
    // Chebyshev distance to the nearest edge pixel, capped past the reach, and its index:
    // along each row first (two scans), then over a window of rows.
    let far = reach + 1;
    let mut row_near = vec![(far, 0u16); rw * rh];
    for ry in 0..rh {
        let row = &edge[ry * rw..(ry + 1) * rw];
        let near = &mut row_near[ry * rw..(ry + 1) * rw];
        let mut last: Option<(usize, u16)> = None;
        for rx in 0..rw {
            if row[rx] != 0 {
                last = Some((rx, row[rx]));
            }
            if let Some((at, v)) = last {
                near[rx] = (((rx - at) as i64).min(far), v);
            }
        }
        last = None;
        for rx in (0..rw).rev() {
            if row[rx] != 0 {
                last = Some((rx, row[rx]));
            }
            if let Some((at, v)) = last {
                let d = ((at - rx) as i64).min(far);
                if d < near[rx].0 {
                    near[rx] = (d, v);
                }
            }
        }
    }
    for ry in 0..rh {
        for rx in 0..rw {
            let mut best = (far, 0u16);
            let lo = ry.saturating_sub(reach as usize);
            let hi = (ry + reach as usize).min(rh - 1);
            for ny in lo..=hi {
                let (dh, v) = row_near[ny * rw + rx];
                if v == 0 {
                    continue;
                }
                let d = dh.max((ny as i64 - ry as i64).abs());
                if d < best.0 {
                    best = (d, v);
                }
            }
            let (d, v) = best;
            let Some(colour) = colour_of(v) else {
                continue;
            };
            let paint = if label[ry * rw + rx] == v {
                if d < t {
                    Some(colour)
                } else if d < reach {
                    Some(OUTLINE_HALO)
                } else {
                    None
                }
            } else if d <= h {
                Some(OUTLINE_HALO)
            } else {
                None
            };
            if let Some(paint) = paint {
                let (x, y) = (rx0 as usize + rx, ry0 as usize + ry);
                let i = (y * ow as usize + x) * 4;
                rgba[i..i + 4].copy_from_slice(&paint);
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The depth filter keeps what the view means: nothing drawn stays black, nearer stays
    /// brighter (the map is increasing, distinct levels stay distinct here), coloured pixels
    /// (UI over the view) are untouched, and a scene in a few dark greys spreads over the range.
    #[test]
    fn depth_contrast_keeps_the_order_and_spreads_it() {
        let levels = [0u8, 11, 12, 16, 23, 29, 200];
        let mut image = image::RgbImage::new(levels.len() as u32 + 1, 10);
        for (x, &level) in levels.iter().enumerate() {
            for y in 0..10 {
                image.put_pixel(x as u32, y, image::Rgb([level; 3]));
            }
        }
        let ui = image::Rgb([200, 40, 40]);
        for y in 0..10 {
            image.put_pixel(levels.len() as u32, y, ui);
        }
        depth_contrast(&mut image);
        let shown: Vec<u8> = (0..levels.len() as u32)
            .map(|x| image.get_pixel(x, 0)[0])
            .collect();
        assert_eq!(shown[0], 0, "nothing drawn stays black");
        assert!(
            shown.windows(2).all(|pair| pair[0] < pair[1]),
            "nearer stays brighter: {shown:?}"
        );
        assert!(
            shown[1] >= DEPTH_FLOOR as u8,
            "the farthest surface isn't the background"
        );
        assert!(
            shown[5] - shown[1] > 4 * (29 - 11),
            "the dark band spreads: {shown:?}"
        );
        assert_eq!(*image.get_pixel(levels.len() as u32, 0), ui, "UI untouched");
        assert!(
            image
                .pixels()
                .all(|p| p == &ui || (p[0] == p[1] && p[1] == p[2]))
        );
    }

    /// Every index survives the colour round trip, black is the background, and a colour
    /// with a wrong check byte or past the table is unidentified.
    #[test]
    fn indices_round_trip_through_their_colours() {
        for index in 1..=MAX_ROWS as u16 {
            assert_eq!(index_of(colour_of(index), MAX_ROWS), index);
        }
        assert_eq!(index_of([0, 0, 0], 10), 0);
        let [r, g, b] = colour_of(7);
        assert_eq!(index_of([r, g, b.wrapping_add(1)], 10), UNIDENTIFIED);
        assert_eq!(index_of(colour_of(11), 10), UNIDENTIFIED);
        // A lit grey from an unswapped material is not an index.
        assert_eq!(index_of([128, 128, 128], MAX_ROWS), UNIDENTIFIED);
    }

    /// The linear value encodes back to the same sRGB byte.
    #[test]
    fn linear_values_encode_back_to_their_bytes() {
        let encode = |linear: f32| {
            let v = if linear <= 0.003_130_8 {
                linear * 12.92
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            (v * 255.0).round() as u8
        };
        for byte in 0..=255u8 {
            assert_eq!(encode(srgb_to_linear(byte)), byte);
        }
    }

    /// UI rects paint in order, clipped to the frame; the PNG round-trips; coverage counts
    /// pixels and boxes them.
    #[test]
    fn a_frame_paints_encodes_and_counts() {
        let size = [8, 4];
        let mut values = vec![0u16; 32];
        values[0] = 1;
        values[9] = 1;
        values[31] = UNIDENTIFIED;
        paint_rects(&mut values, size, &[([6, 2, 5, 5], 2), ([-3, -3, 4, 4], 3)]);
        assert_eq!(values[0], 3, "the later rect covers the mesh");
        assert_eq!(values[9], 1);
        assert_eq!(values[31], 2, "the UI covers what is under it");
        let png = encode_png(values.clone(), size).unwrap();
        assert_eq!(decode_png(&png), Some((values.clone(), size)));
        let (rows, unidentified) = coverage(&values, 8, 3);
        assert_eq!(unidentified, 0);
        assert_eq!(
            rows[0],
            Coverage {
                pixels: 1,
                rect: [1, 1, 1, 1]
            }
        );
        assert_eq!(
            rows[1],
            Coverage {
                pixels: 4,
                rect: [6, 2, 2, 2]
            }
        );
        assert_eq!(rows[2].pixels, 1);
        // Indices past the table count as unidentified.
        assert_eq!(coverage(&values, 8, 1).1, 5);
        // A plain RGB PNG, garbage and an empty file are not ids captures.
        let rgb = image::RgbImage::new(2, 2);
        let mut plain = std::io::Cursor::new(Vec::new());
        rgb.write_to(&mut plain, image::ImageFormat::Png).unwrap();
        assert_eq!(decode_png(plain.get_ref()), None);
        assert_eq!(decode_png(b"not a png"), None);
        assert_eq!(decode_png(&png[..png.len() / 2]), None);
    }

    /// The UI rows painted: things a person sees, not layout containers or a root.
    #[test]
    fn ui_rows_are_the_things_on_screen() {
        let ui = json!([
            {"entity": 1, "rect": [0, 0, 100, 100], "name": "root"},
            {"entity": 2, "rect": [10, 10, 20, 20]},
            {"entity": 3, "rect": [10, 10, 20, 20], "text": "Gold"},
            {"entity": 4, "rect": [10, 10, 0, 20], "text": "empty"},
            {"entity": 5, "rect": "nope", "role": "Button"},
            {"entity": 6, "rect": [50, 50, 10, 10], "role": "Button"},
        ]);
        let rows: Vec<Value> = ui_rows(&ui, [100, 100])
            .into_iter()
            .map(|(e, _)| e)
            .collect();
        assert_eq!(rows, [json!(3), json!(6)]);
        assert!(ui_rows(&json!(7), [100, 100]).is_empty());
    }

    /// An outline is drawn on the marked index's border, not inside it or elsewhere, keeps
    /// its width when the frame is scaled up, and is framed by a dark halo on both sides —
    /// inside the shape past the colour and outside it — so it shows on any background.
    #[test]
    fn outlines_trace_the_marked_shape() {
        let mut values = vec![0u16; 100];
        paint_rects(
            &mut values,
            [10, 10],
            &[([2, 2, 6, 6], 1), ([0, 0, 2, 2], 2)],
        );
        let yellow = [255, 217, 26, 255];
        let clear = [0, 0, 0, 0];
        // Without a halo: the border only, one output pixel wide.
        let rgba = outlines(&values, [10, 10], [20, 20], &[(1, yellow)], 1, 0);
        let at = |x: usize, y: usize| rgba[(y * 20 + x) * 4..(y * 20 + x) * 4 + 4].to_vec();
        assert_eq!(at(4, 4), yellow, "the shape's corner");
        assert_eq!(at(4, 10), yellow, "its left edge");
        assert_eq!(at(10, 10), clear, "not its inside");
        assert_eq!(at(1, 1), clear, "not another shape");
        assert_eq!(at(5, 10), clear, "one output pixel wide");
        assert_eq!(at(3, 10), clear, "nothing outside");
        // Two pixels of colour, a halo of two on each side. The shape spans 4..16 in the output.
        let rgba = outlines(&values, [10, 10], [20, 20], &[(1, yellow)], 2, 2);
        let at = |x: usize, y: usize| rgba[(y * 20 + x) * 4..(y * 20 + x) * 4 + 4].to_vec();
        assert_eq!(at(4, 10), yellow, "the edge");
        assert_eq!(at(5, 10), yellow, "two pixels of colour");
        assert_eq!(at(6, 10), OUTLINE_HALO, "the halo inside");
        assert_eq!(at(7, 10), OUTLINE_HALO);
        assert_eq!(at(8, 10), clear, "then the shape itself");
        assert_eq!(at(3, 10), OUTLINE_HALO, "the halo outside");
        assert_eq!(at(2, 10), OUTLINE_HALO);
        assert_eq!(at(1, 10), clear, "and no further");
        assert_eq!(
            at(2, 2),
            OUTLINE_HALO,
            "around the corner (square distance)"
        );
        assert_eq!(at(10, 10), clear, "not the inside");
        assert!(
            outlines(&values, [10, 10], [20, 20], &[], 1, 2)
                .iter()
                .all(|&b| b == 0)
        );
        assert!(
            outlines(&values[..5], [10, 10], [4, 4], &[(1, yellow)], 1, 2)
                .iter()
                .all(|&b| b == 0)
        );
    }

    proptest::proptest! {
        /// Any rows survive the PNG, and coverage agrees with counting each pixel.
        #[test]
        fn rows_round_trip_and_coverage_counts_them(
            width in 1u32..24,
            seed in proptest::collection::vec(0u16..6, 1..600),
            rows in 0usize..6,
        ) {
            let height = (seed.len() as u32).div_ceil(width);
            let mut values: Vec<u16> = seed.iter().copied().cycle().take((width * height) as usize).collect();
            if let Some(last) = values.last_mut() { *last = UNIDENTIFIED; }
            let png = encode_png(values.clone(), [width, height]).unwrap();
            proptest::prop_assert_eq!(decode_png(&png), Some((values.clone(), [width, height])));
            let (coverage, unidentified) = coverage(&values, width, rows);
            for (i, row) in coverage.iter().enumerate() {
                let mine: Vec<usize> = (0..values.len()).filter(|&p| usize::from(values[p]) == i + 1).collect();
                proptest::prop_assert_eq!(row.pixels, mine.len() as u64);
                for p in mine {
                    let (x, y) = ((p as u32) % width, (p as u32) / width);
                    let [bx, by, bw, bh] = row.rect;
                    proptest::prop_assert!(x >= bx && x < bx + bw && y >= by && y < by + bh);
                }
            }
            let outside = values.iter().filter(|&&v| v != 0 && usize::from(v) > rows).count();
            proptest::prop_assert_eq!(unidentified, outside as u64);
        }
    }

    /// The palette tells neighbours apart and keeps the two special values.
    #[test]
    fn the_palette_tells_neighbours_apart() {
        assert_eq!(palette(0), [0, 0, 0]);
        assert_eq!(palette(UNIDENTIFIED), [255, 255, 255]);
        for v in 1..200u16 {
            assert_ne!(palette(v), palette(v + 1));
            assert_ne!(palette(v), [0, 0, 0]);
        }
    }
}
