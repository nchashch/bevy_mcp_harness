//! `game/annotate` + `game/annotate/get` — an SVG overlay drawn onto a copy of a capture (see
//! `crate::annotate` for the anchors, the allowlist and why it exists).
//!
//! Two calls, like the screenshot pair: `game/annotate` checks everything that can be checked
//! cheaply on the main thread — the capture path, the anchors (against the capture's sidecar),
//! the allowlist — so a caller mistake is answered at once, then hands parsing, rasterizing
//! and the PNG encode to the `AsyncComputeTaskPool` (a 1280×800 encode in a debug build is
//! hundreds of milliseconds — never on a frame). `game/annotate/get` polls it: `ready: false`
//! while it runs, the error if parsing failed (a dash budget, an SVG usvg rejects), else the
//! annotated image, optionally cropped/downscaled for the caller to look at. The file written
//! is `<capture stem>-<label>.png` beside the capture, full resolution, with the overlay
//! document usvg rendered beside it as `<…>.svg` (provenance: what was drawn, anchors
//! resolved).

use super::*;
use bevy::tasks::{Task, futures_lite::future};

/// At most this many annotations render at once; more is "busy" (each holds a decoded capture).
pub(crate) const MAX_PENDING_ANNOTATIONS: usize = 4;
/// Finished results kept for polling (oldest dropped first).
const MAX_FINISHED_ANNOTATIONS: usize = 64;

/// The render's size and overflow warnings, or why it failed.
type AnnotationResult = Result<([u32; 2], Vec<String>), String>;

/// Annotations in flight and finished results not yet polled, by output path.
#[derive(Resource, Default)]
pub struct Annotations {
    pending: Vec<(PathBuf, Task<AnnotationResult>)>,
    finished: std::collections::VecDeque<(PathBuf, AnnotationResult)>,
}

impl Annotations {
    /// Moves finished tasks into `finished`.
    fn collect(&mut self) {
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index].1.is_finished() {
                let (path, mut task) = self.pending.swap_remove(index);
                let result = future::block_on(future::poll_once(&mut task))
                    .unwrap_or_else(|| Err("the annotation task was lost".to_owned()));
                self.finished.push_back((path, result));
                while self.finished.len() > MAX_FINISHED_ANNOTATIONS {
                    self.finished.pop_front();
                }
            } else {
                index += 1;
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnotateParams {
    /// The capture (a path `game/screenshot` returned); default: the latest.
    path: Option<PathBuf>,
    #[serde(default)]
    svg: String,
    /// The provenance plate, drawn by the harness (`crate::annotate::stamp_svg`).
    stamp: Option<crate::annotate::Stamp>,
    /// The output's suffix: `<stem>-<label>.png`; default `annotated`.
    label: Option<String>,
}

/// The capture `path` names, checked: a `.png` directly in the screenshots directory, on disk.
fn capture_path(
    world: &World,
    dir: &Path,
    requested: Option<PathBuf>,
) -> Result<PathBuf, MethodError> {
    let path = match requested {
        Some(path) => path,
        None => world
            .get_resource::<LastCaptureParams>()
            .map(|last| last.path.clone())
            .filter(|path| path.exists())
            .or_else(|| newest_screenshot(dir))
            .ok_or_else(|| invalid_params("no capture to annotate: take a screenshot first"))?,
    };
    if path.parent() != Some(dir) || path.extension().is_none_or(|ext| ext != "png") {
        return Err(invalid_params(format!(
            "path {} is not a capture (.png) in {}",
            path.display(),
            dir.display()
        )));
    }
    if !path.is_file() {
        return Err(invalid_params(format!(
            "no capture at {} (still encoding? poll it first)",
            path.display()
        )));
    }
    Ok(path)
}

/// `game/annotate` — `{"svg": "<rect x='{{e:enemy_0.x}}' …/>", "path"?: capture, "label"?,
/// "stamp"?: {"model", "commit", "corner"?}}` (`svg`, `stamp` or both; the stamp names the
/// app by [`crate::McpHarnessConfig::app_name`]) →
/// `{"path": <annotated png>, "svg_path", "anchors": n, "capture"}`; poll
/// `game/annotate/get {"path": …}`.
pub(crate) fn annotate_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: AnnotateParams = parse_params(params.0)?;
    if params.svg.len() > crate::annotate::MAX_SVG_BYTES {
        return Err(invalid_params(format!(
            "svg is {} bytes; at most {}",
            params.svg.len(),
            crate::annotate::MAX_SVG_BYTES
        )));
    }
    if params.svg.trim().is_empty() && params.stamp.is_none() {
        return Err(invalid_params("nothing to draw: give svg, stamp, or both"));
    }
    let Some(dir) = screenshots_dir(world) else {
        return Err(MethodError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };
    let app = world
        .get_resource::<crate::McpHarnessConfig>()
        .map(crate::McpHarnessConfig::resolved_app_name)
        .unwrap_or_default();
    let capture = capture_path(world, &dir, params.path)?;
    let mut header = [0u8; 24];
    let size = std::fs::File::open(&capture)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut header))
        .ok()
        .and_then(|()| png_dimensions(&header))
        .ok_or_else(|| invalid_params(format!("{} is not a PNG", capture.display())))?;

    let sidecar = std::fs::read(capture.with_extension("json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let mut anchors = crate::annotate::Anchors::from_sidecar(size, sidecar.as_ref());
    if anchors.frame.is_none() {
        anchors.frame = Some(u64::from(crate::game_frame::now(world)));
    }
    if anchors.elapsed_secs.is_none() {
        anchors.elapsed_secs = elapsed_secs_since_startup(world);
    }
    let (mut expanded, anchor_count) =
        crate::annotate::expand_anchors(&params.svg, &anchors).map_err(invalid_params)?;
    // After the anchors: the stamp's text is the agent's, and `{{` in it stays text.
    if let Some(stamp) = &params.stamp {
        let timing = crate::annotate::StampTiming {
            frame: anchors.frame,
            elapsed_secs: anchors.elapsed_secs,
        };
        expanded.push_str(
            &crate::annotate::stamp_svg(&app, stamp, size, anchors.now, timing)
                .map_err(invalid_params)?,
        );
    }
    let body = crate::annotate::sanitize_svg(&expanded).map_err(invalid_params)?;

    let stem = capture
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("capture")
        .to_owned();
    let label = sanitize_label(params.label.as_deref().unwrap_or("annotated"));
    let output = dir.join(format!("{stem}-{label}.png"));
    let svg_output = output.with_extension("svg");

    world.init_resource::<Annotations>();
    let mut annotations = world.resource_mut::<Annotations>();
    annotations.collect();
    if annotations.pending.len() >= MAX_PENDING_ANNOTATIONS {
        return Err(MethodError::internal(format!(
            "{MAX_PENDING_ANNOTATIONS} annotations are already rendering; poll them first"
        )));
    }
    if annotations.pending.iter().any(|(path, _)| *path == output) {
        return Err(invalid_params(format!(
            "{} is still rendering; poll it or use another label",
            output.display()
        )));
    }
    annotations.finished.retain(|(path, _)| *path != output);

    let task_output = output.clone();
    let task_svg = svg_output.clone();
    let task_capture = capture.clone();
    let render = move || -> AnnotationResult {
        let bytes =
            std::fs::read(&task_capture).map_err(|err| format!("reading the capture: {err}"))?;
        let document = crate::annotate::overlay_document(&body, size);
        let tree = crate::annotate::parse_overlay(&document)?;
        let warnings = crate::annotate::overflow_warnings(&tree, size);
        let (png, size) = crate::annotate::render_onto(&bytes, &tree)?;
        let tmp = task_output.with_extension("png.tmp");
        std::fs::write(&tmp, png)
            .and_then(|()| std::fs::write(&task_svg, &document))
            .and_then(|()| std::fs::rename(&tmp, &task_output))
            .map_err(|err| format!("writing {}: {err}", task_output.display()))?;
        Ok((size, warnings))
    };
    match bevy::tasks::AsyncComputeTaskPool::try_get() {
        Some(pool) => annotations
            .pending
            .push((output.clone(), pool.spawn(async move { render() }))),
        // No task pools (a bare test world): render in place.
        None => annotations.finished.push_back((output.clone(), render())),
    }
    Ok(json!({
        "path": output.display().to_string(),
        "svg_path": svg_output.display().to_string(),
        "capture": capture.display().to_string(),
        "anchors": anchor_count,
    }))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnotateGetParams {
    path: PathBuf,
    #[serde(default, deserialize_with = "deserialize_crop")]
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
}

/// `game/annotate/get` — `{"path": <from game/annotate>, "crop"?, "max_dimension"?}` →
/// `{"ready": false}` while rendering; the render's error (invalid params) if it failed; else
/// `{"ready": true, "path", "size": [w, h], "view_size", "png_base64"}` — the view cropped and
/// downscaled like a screenshot view, the file untouched. An annotation from an earlier run
/// (on disk, not in flight) is served too.
pub(crate) fn annotate_get_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let params: AnnotateGetParams = parse_params(params.0)?;
    if params.crop.is_some_and(|[_, _, w, h]| w == 0 || h == 0) {
        return Err(invalid_params("crop width and height must be at least 1"));
    }
    let Some(dir) = screenshots_dir(world) else {
        return Err(MethodError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };
    if params.path.parent() != Some(dir.as_path())
        || params.path.extension().is_none_or(|ext| ext != "png")
    {
        return Err(invalid_params(format!(
            "path {} is not an annotation in {}",
            params.path.display(),
            dir.display()
        )));
    }
    world.init_resource::<Annotations>();
    let mut annotations = world.resource_mut::<Annotations>();
    annotations.collect();
    if annotations
        .pending
        .iter()
        .any(|(path, _)| *path == params.path)
    {
        return Ok(json!({"ready": false, "path": params.path.display().to_string()}));
    }
    let mut warnings = Vec::new();
    if let Some(index) = annotations
        .finished
        .iter()
        .position(|(path, _)| *path == params.path)
    {
        match annotations.finished.remove(index).map(|(_, result)| result) {
            Some(Err(err)) => {
                return Err(invalid_params(format!(
                    "the overlay could not be drawn: {err}"
                )));
            }
            Some(Ok((_, found))) => warnings = found,
            None => {}
        }
    }
    let bytes = std::fs::read(&params.path)
        .map_err(|_| invalid_params(format!("no annotation at {}", params.path.display())))?;
    let size = png_dimensions(&bytes);
    let (view, view_size) = if params.crop.is_some() || params.max_dimension.is_some() {
        encode_served_view(&bytes, params.crop, params.max_dimension)
            .map(|(view, size)| (view, Some(size)))
            .unwrap_or((bytes, size))
    } else {
        (bytes, size)
    };
    use base64::Engine as _;
    let mut answer = json!({
        "ready": true,
        "path": params.path.display().to_string(),
        "svg_path": params.path.with_extension("svg").display().to_string(),
        "size": size,
        "view_size": view_size,
        "png_base64": base64::engine::general_purpose::STANDARD.encode(&view),
    });
    if !warnings.is_empty() {
        answer["warnings"] = json!(warnings);
    }
    Ok(answer)
}
