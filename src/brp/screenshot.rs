//! `game/screenshot` + `game/screenshot/get`: capture to disk off the main thread, then
//! serve a cropped/downscaled view with unchanged suppression. Camera-targeted captures and
//! their restore live here; the `debug_view` overlays are in [`super::render_debug`].

use super::*;

/// The built-in `screenshot` precondition: rendering must be enabled (no `NoRenderMode`) and
/// a capture target must exist (offscreen texture, or a primary window in windowed sessions).
pub(crate) fn screenshot_precondition(
    world: &World,
    _params: Option<&serde_json::Value>,
) -> Result<(), String> {
    if world.get_resource::<NoRenderMode>().is_some() {
        return Err(
            "no rendering enabled (no_render): screenshots are unavailable; use game/ui for \
             on-screen content and game/state for ground truth"
                .to_owned(),
        );
    }
    let has_window = world
        .iter_entities()
        .any(|entity| entity.get::<bevy::window::PrimaryWindow>().is_some());
    if world.get_resource::<CaptureTarget>().is_none() && !has_window {
        return Err(
            "no capture target (no offscreen target configured and no primary window)".to_owned(),
        );
    }
    Ok(())
}

/// This session's capture directory: the configured [`McpHarnessConfig::screenshots_dir`].
fn screenshots_dir(world: &World) -> Option<PathBuf> {
    world
        .get_resource::<McpHarnessConfig>()
        .map(|config| config.screenshots_dir.clone())
}

/// A new unique capture path: `<utc-millis>-<label>.png`, millisecond-resolution so names sort
/// chronologically. A same-millisecond collision (two captures in one instant) takes the next
/// free millisecond instead of a suffix — a `-1` suffix would sort *before* the original
/// (`-` < `.`), so the newer file would lose the newest-capture lookup.
///
/// The label is sanitized to `[A-Za-z0-9_-]` (anything else becomes `_`, at most 64 chars): a
/// `/` would name a subdirectory that doesn't exist, and the save would fail with the poll
/// waiting forever.
pub(crate) fn next_screenshot_path(dir: &Path, label: Option<&str>) -> PathBuf {
    let _ = std::fs::create_dir_all(dir);
    let mut millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let label = sanitize_label(label.unwrap_or("capture"));
    loop {
        let path = dir.join(format!("{millis}-{label}.png"));
        if !path.exists() && !path.with_extension("png.tmp").exists() {
            return path;
        }
        millis += 1;
    }
}

/// `[A-Za-z0-9_-]` only, at most 64 chars, never empty — see [`next_screenshot_path`].
pub(crate) fn sanitize_label(label: &str) -> String {
    let clean: String = label
        .chars()
        .take(64)
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    if clean.is_empty() { "capture".to_owned() } else { clean }
}

/// The newest capture currently on disk (what `game/screenshot/get` reports). The filenames are
/// millisecond timestamps, so lexicographic max = chronological max.
fn newest_screenshot(dir: &Path) -> Option<PathBuf> {
    let mut newest: Option<(std::ffi::OsString, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "png") {
            let name = entry.file_name();
            if newest.as_ref().is_none_or(|(best, _)| name > *best) {
                newest = Some((name, path));
            }
        }
    }
    newest.map(|(_, path)| path)
}

/// `game/screenshot` — starts an async capture. The PNG is written into the configured
/// screenshots directory (encoded by `save_encoded_to_disk`, async) **at full resolution,
/// uncropped** — the file is the human-browsable record and maps 1:1 onto the coordinate
/// tables; poll `game/screenshot/get` until it reports `ready`. The request's `crop` and
/// `max_dimension` shape only the *served view* (the poll's `png_base64` — what the agent
/// looks at), applied at poll time by [`encode_served_view`]: `{"crop": [x, y, w, h]}` saves
/// that sub-rect — in the same screenshot pixel space `game/ui` dumps, so "crop to a
/// button's rect from the dump" just works — and `{"max_dimension": 640}` downscales the
/// view's long edge (aspect preserved). Both exist to cut vision tokens on the agent's read;
/// a cropped region keeps full effective resolution (crop before resize). The file PERSISTS
/// (it is the human-browsable record of what the agent saw), so this also returns the path
/// immediately. `{"camera": <entity id>}` (from `game/cameras`) temporarily raises that
/// camera's draw order so the capture is its view.
pub(crate) fn screenshot_start_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    let label = params
        .0
        .as_ref()
        .and_then(|p| p.get("label"))
        .and_then(serde_json::Value::as_str);
    if world.get_resource::<NoRenderMode>().is_some() {
        return Err(BrpError::internal(
            "no rendering enabled (McpHarnessConfig::no_render): screenshots are unavailable; use \
             game/ui for on-screen content and game/state for ground truth",
        ));
    }
    let (crop, max_dimension) = parse_view_params(params.0.as_ref())?;
    // Optional render-debug view (depth / normals / motion vectors / deferred buffers — the
    // bevy_dev_tools F1 overlay) for this capture only.
    #[cfg(feature = "render_debug")]
    let debug_mode = params
        .0
        .as_ref()
        .and_then(|p| p.get("debug_view"))
        .and_then(serde_json::Value::as_str)
        // `"wireframe"` is handled separately (global `WireframeConfig` toggle below) —
        // `parse_mode` would reject it as an unknown overlay mode.
        .filter(|name| *name != "wireframe" && *name != "physics")
        .map(render_debug::parse_mode)
        .transpose()?;
    #[cfg(not(feature = "render_debug"))]
    if params
        .0
        .as_ref()
        .and_then(|p| p.get("debug_view"))
        .is_some()
    {
        return Err(invalid_params(
            "debug_view requires the render_debug cargo feature (bevy_dev_tools render-debug \
             views)",
        ));
    }
    // Optional camera entity (as the u64 id `game/cameras` reports): temporarily retarget that
    // camera into a dedicated capture texture, render, and restore its original target. Only
    // meaningful when a render app exists.
    let capture_camera = match params.0.as_ref().and_then(|p| p.get("camera")) {
        Some(value) => {
            if world.get_resource::<NoRenderMode>().is_some() {
                return Err(invalid_params(
                    "camera captures are unavailable with no_render (nothing renders)",
                ));
            }
            let entity = parse_entity_param("camera", value)?;
            if world.get_entity(entity).is_err() {
                return Err(invalid_params(format!(
                    "camera entity {} does not exist (use game/cameras to list cameras)",
                    entity.to_bits()
                )));
            }
            Some(entity)
        }
        None => None,
    };
    // `debug_view: "physics"` (Avian3D collider gizmos) needs the `physics_debug` cargo
    // feature, which this line does not ship: the newest avian3d release requires bevy 0.19,
    // so no avian3d version can compile against bevy 0.20 — the feature returns when
    // avian3d updates. A plain capture would be a silent lie; error instead.
    if params
        .0
        .as_ref()
        .and_then(|p| p.get("debug_view"))
        .and_then(serde_json::Value::as_str)
        == Some("physics")
    {
        return Err(invalid_params(
            "debug_view \"physics\" requires the physics_debug cargo feature, which is \
             unavailable on this bevy line (avian3d has no bevy-0.20-compatible release yet)",
        ));
    }

    let Some(dir) = screenshots_dir(world) else {
        return Err(BrpError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };
    let path = next_screenshot_path(&dir, label);
    // Persist the encode geometry for the poll handler (see [`LastCaptureParams`]).
    world.insert_resource(LastCaptureParams {
        path: path.clone(),
        crop,
        max_dimension,
    });
    // Camera-targeted capture: raise the requested camera's draw order above everything else
    // for this frame, screenshot the shared offscreen texture (which every camera here renders
    // into), and restore order/clear afterwards. Reusing the offscreen texture (instead of a
    // fresh one) matters: the render app only knows textures it has already prepared — a
    // brand-new image makes `Screenshot` warn "Unknown image … skipping" forever.
    //
    // Raising the order alone is not enough: every other content camera on the shared target
    // still renders under it (and in `Owned` mode `keep_ui_camera_drawn_last` would hand the
    // clear back to the lowest-order camera), so the capture would be the requested view
    // composited over the others (review_0001 A08). The other cameras on the same target are
    // deactivated for the capture — except the UI camera (the `IsDefaultUiCamera` holder),
    // which is raised above the requested camera at once so UI and the agent cursor appear in
    // this very frame's capture, not only after the next `Update`.
    if let Some(camera_entity) = capture_camera {
        let Some(camera) = world.get::<Camera>(camera_entity) else {
            return Err(invalid_params(format!(
                "entity {camera_entity:?} is not a camera (use game/cameras to list cameras)"
            )));
        };
        let original_order = camera.order;
        let original_clear = camera.clear_color;
        let mut others = world.query::<(
            Entity,
            &Camera,
            &RenderTarget,
            Has<bevy::ui::IsDefaultUiCamera>,
        )>();
        let requested_target = world.get::<RenderTarget>(camera_entity).cloned();
        let mut deactivated = Vec::new();
        let mut ui_camera = None;
        for (entity, camera, target, is_ui) in others.iter(world) {
            if entity == camera_entity
                || !camera.is_active
                || !requested_target.as_ref().is_some_and(|wanted| same_render_target(wanted, target))
            {
                continue;
            }
            if is_ui {
                ui_camera = Some((entity, camera.order));
            } else {
                deactivated.push(entity);
            }
        }
        for &entity in &deactivated {
            if let Some(mut camera) = world.get_mut::<Camera>(entity) {
                camera.is_active = false;
            }
        }
        if let Some((entity, _)) = ui_camera
            && let Some(mut camera) = world.get_mut::<Camera>(entity)
        {
            camera.order = CAPTURE_CAMERA_ORDER + 1;
            camera.clear_color = ClearColorConfig::None;
        }
        if let Some(mut camera) = world.get_mut::<Camera>(camera_entity) {
            camera.order = CAPTURE_CAMERA_ORDER;
            camera.clear_color = ClearColorConfig::Default;
        }
        world.insert_resource(CameraCaptureRestore {
            entity: camera_entity,
            original_order,
            original_clear,
            deactivated,
            ui_camera,
        });
    }
    // Headless (offscreen target configured): the cameras render into the offscreen texture —
    // capture THAT. Windowed: capture the primary window.
    let capture_target = capture_screenshot(world);

    // `debug_view: "wireframe"` is a separate mechanism (global `WireframeConfig` toggle in
    // bevy_pbr, not the bevy_dev_tools F1 overlay) — handled before the overlay modes.
    #[cfg(feature = "render_debug")]
    if params
        .0
        .as_ref()
        .and_then(|p| p.get("debug_view"))
        .and_then(serde_json::Value::as_str)
        == Some("wireframe")
    {
        let previous_config =
            world.get_resource::<bevy::pbr::wireframe::WireframeConfig>().cloned();
        world.insert_resource(bevy::pbr::wireframe::WireframeConfig {
            global: true,
            default_color: Color::srgb(0.0, 1.0, 0.5),
            ..Default::default()
        });
        world.insert_resource(render_debug::PendingWireframeCapture {
            path: path.clone(),
            previous_config,
            frames_since_apply: 0,
        });
        return Ok(json!({
            "status": "capturing",
            "poll": "game/screenshot/get",
            "path": path.display().to_string(),
            "crop": crop,
            "max_dimension": max_dimension,
            "debug_view": "wireframe",
            "note": "wireframe applied deferred — the first game/screenshot/get poll may return ready:false for a few hundred ms while the wireframe pipeline compiles",
        }));
    }

    // A `debug_view` capture is deferred: the overlay and its prepass pipelines compile on
    // first use, so the runner applies the overlay and spawns the capture only after a few
    // warm-up frames (see the render_debug module docs). Without `debug_view`, spawn now.
    #[cfg(feature = "render_debug")]
    if let Some(mode) = debug_mode {
        let camera = render_debug::resolve_camera(world, capture_camera)?;
        let missing = render_debug::required_prepasses(&mode)
            .iter()
            .copied()
            .filter(|name| {
                !match *name {
                    "DepthPrepass" => world
                        .get::<bevy::core_pipeline::prepass::DepthPrepass>(camera)
                        .is_some(),
                    "NormalPrepass" => world
                        .get::<bevy::core_pipeline::prepass::NormalPrepass>(camera)
                        .is_some(),
                    "MotionVectorPrepass" => world
                        .get::<bevy::core_pipeline::prepass::MotionVectorPrepass>(camera)
                        .is_some(),
                    "DeferredPrepass" => world
                        .get::<bevy::core_pipeline::prepass::DeferredPrepass>(camera)
                        .is_some(),
                    _ => false,
                }
            })
            .collect();
        world.insert_resource(render_debug::PendingDebugView {
            camera,
            mode,
            previous_overlay: world
                .get::<bevy_dev_tools::render_debug::RenderDebugOverlay>(camera)
                .cloned(),
            missing_prepasses: missing,
            capture: Some(render_debug::EncodedCapture {
                path: path.clone(),
            }),
            frames_since_apply: 0,
            overlay_applied: false,
        });
        return Ok(json!({
            "status": "capturing",
            "poll": "game/screenshot/get",
            "path": path.display().to_string(),
            "crop": crop,
            "max_dimension": max_dimension,
            "debug_view": params
                .0
                .as_ref()
                .and_then(|p| p.get("debug_view"))
                .cloned()
                .unwrap_or(serde_json::Value::Null),
            "note": "debug view applied deferred — the first game/screenshot/get poll may return ready:false for a few hundred ms while the debug pipelines warm up",
        }));
    }

    world
        .spawn(capture_target)
        .observe(save_encoded_to_disk(path.clone()))
        .observe(restore_camera_order);
    Ok(json!({
        "status": "capturing",
        "poll": "game/screenshot/get",
        "path": path.display().to_string(),
        "crop": crop,
        "max_dimension": max_dimension,
    }))
}

/// The `Screenshot` for this session's capture surface: the offscreen target when one exists
/// (headless — every camera renders into it), else the primary window. Shared by plain,
/// `debug_view` and wireframe captures (the deferred runners once `expect`ed an offscreen
/// target and panicked in windowed hosts).
pub(crate) fn capture_screenshot(world: &World) -> Screenshot {
    world
        .get_resource::<CaptureTarget>()
        .map(|target| Screenshot(bevy::camera::RenderTarget::Image(target.0.clone().into())))
        .unwrap_or_else(Screenshot::primary_window)
}

/// The camera whose draw order was raised for a camera-targeted capture, and what to put back.
/// Written by `screenshot_start_method`, consumed by [`restore_camera_order`].
#[derive(Resource)]
pub(crate) struct CameraCaptureRestore {
    entity: Entity,
    original_order: isize,
    original_clear: ClearColorConfig,
    /// Cameras on the same target switched off for the capture, switched back on afterwards.
    deactivated: Vec<Entity>,
    /// The UI camera raised above the capture camera, with its original order.
    ui_camera: Option<(Entity, isize)>,
}

/// The draw order a camera-targeted capture raises its camera to (the UI camera goes one
/// above).
const CAPTURE_CAMERA_ORDER: isize = 900_000;

/// Whether two render targets are the same surface (`RenderTarget` has no `PartialEq`).
pub(crate) fn same_render_target(a: &RenderTarget, b: &RenderTarget) -> bool {
    match (a, b) {
        (RenderTarget::Image(a), RenderTarget::Image(b)) => a.handle.id() == b.handle.id(),
        (RenderTarget::Window(a), RenderTarget::Window(b)) => match (a, b) {
            (WindowRef::Primary, WindowRef::Primary) => true,
            (WindowRef::Entity(a), WindowRef::Entity(b)) => a == b,
            // `Primary` vs an explicit entity: equal only if that entity is the primary
            // window, which this pure check can't see — treat as different.
            _ => false,
        },
        _ => false,
    }
}

/// The encode-time geometry of the most recent `game/screenshot` request, written by
/// [`screenshot_start_method`] and consumed by [`screenshot_get_method`]. The poll handler
/// can't otherwise know a capture's `crop`/`max_dimension` (they were request params, echoed
/// only in the `capturing` response) — and without them the poll can't report how the PNG on
/// disk relates to the full-resolution capture space every coordinate table (`entities`,
/// `game/ui` rects) is measured in. Matched against the polled file's path, so a stale entry
/// from a newer capture is ignored rather than misapplied.
#[derive(Resource)]
pub(crate) struct LastCaptureParams {
    pub(crate) path: PathBuf,
    pub(crate) crop: Option<[u32; 4]>,
    pub(crate) max_dimension: Option<u32>,
}

/// Runs on the capture entity when it completes: puts the borrowed camera's original draw
/// order/clear config back. Runs after `save_encoded_to_disk` (which only reads the
/// already-transferred image), so the restore never races the encode.
pub(crate) fn restore_camera_order(
    _captured: On<ScreenshotCaptured>,
    restore: Option<Res<CameraCaptureRestore>>,
    mut cameras: Query<&mut Camera>,
    mut commands: Commands,
) {
    if let Some(restore) = restore {
        if let Ok(mut camera) = cameras.get_mut(restore.entity) {
            camera.order = restore.original_order;
            camera.clear_color = restore.original_clear;
        }
        for &entity in &restore.deactivated {
            if let Ok(mut camera) = cameras.get_mut(entity) {
                camera.is_active = true;
            }
        }
        if let Some((entity, order)) = restore.ui_camera
            && let Ok(mut camera) = cameras.get_mut(entity)
        {
            camera.order = order;
        }
        commands.remove_resource::<CameraCaptureRestore>();
    }
}

/// [`restore_camera_order`]'s work from `&mut World`, for a capture that will never complete.
#[cfg(feature = "render_debug")]
pub(crate) fn undo_camera_capture(world: &mut World) {
    let Some(restore) = world.remove_resource::<CameraCaptureRestore>() else {
        return;
    };
    if let Some(mut camera) = world.get_mut::<Camera>(restore.entity) {
        camera.order = restore.original_order;
        camera.clear_color = restore.original_clear;
    }
    for entity in restore.deactivated {
        if let Some(mut camera) = world.get_mut::<Camera>(entity) {
            camera.is_active = true;
        }
    }
    if let Some((entity, order)) = restore.ui_camera
        && let Some(mut camera) = world.get_mut::<Camera>(entity)
    {
        camera.order = order;
    }
}

/// `game/screenshot`'s served-view params: `crop` (see [`parse_crop`]) and `max_dimension`, an
/// overview downscale — the encoded PNG fits within this many pixels on its long edge (aspect
/// preserved; clamped 64..=4096). The capture itself stays full-resolution; the crop is
/// applied first, then the resize, so a cropped region keeps full effective resolution.
pub(crate) fn parse_view_params(
    params: Option<&serde_json::Value>,
) -> Result<(Option<[u32; 4]>, Option<u32>), BrpError> {
    let crop = match params.and_then(|p| p.get("crop")) {
        Some(value) => Some(parse_crop(value).ok_or_else(|| {
            invalid_params("crop must be [x, y, w, h] — four pixel numbers")
        })?),
        None => None,
    };
    let max_dimension = match params.and_then(|p| p.get("max_dimension")) {
        Some(value) => {
            let requested = value
                .as_u64()
                .ok_or_else(|| invalid_params("max_dimension must be a positive pixel count"))?;
            Some(requested.clamp(64, 4096) as u32)
        }
        None => None,
    };
    Ok((crop, max_dimension))
}

/// Parses `game/screenshot`'s `crop` param: `[x, y, w, h]`, four finite pixel numbers
/// (floats rounded), all non-negative, with a width and height of at least one pixel after
/// rounding. `None` on anything else — a zero-size crop used to be served as a 1×1 image with a
/// meaningless `coordinate_scale`. (A rect hanging off the frame is not an error: it is served
/// as its intersection with the frame, see [`encode_served_view`].)
pub(crate) fn parse_crop(value: &serde_json::Value) -> Option<[u32; 4]> {
    let array = value.as_array()?;
    if array.len() != 4 {
        return None;
    }
    array
        .iter()
        .map(|v| {
            let n = v.as_f64()?;
            if !n.is_finite() || n < 0.0 {
                return None;
            }
            Some(n.round() as u32)
        })
        .collect::<Option<Vec<_>>>()
        .map(|parts| [parts[0], parts[1], parts[2], parts[3]])
        .filter(|[_, _, w, h]| *w > 0 && *h > 0)
}

/// Encodes the captured frame to `<path>` as PNG, unmodified — the persistent,
/// human-browsable record is always the full-resolution, uncropped capture. The agent's
/// token-efficient view (crop/downscale from the request params) is applied at poll time by
/// [`encode_served_view`], never to this file: a report annotator works on the file and the
/// coordinate tables (`entities`, `game/ui` rects) map onto it 1:1. Mirrors `Screenshot`'s
/// built-in `save_to_disk`'s HDR-safety (`to_rgb8` drops the alpha channel).
///
/// The encode runs on the `AsyncComputeTaskPool` (synchronously only when the host has no task
/// pools), so a full-resolution PNG encode never blocks a frame. It writes `<path>.tmp` and
/// renames it into place: a poll sees either no file (`ready: false`) or the whole file, never
/// a half-written one.
pub(crate) fn save_encoded_to_disk(path: impl AsRef<Path>) -> impl FnMut(On<ScreenshotCaptured>) {
    let path = path.as_ref().to_owned();
    move |captured: On<ScreenshotCaptured>| {
        let image = captured.image.clone();
        let path = path.clone();
        let encode = move || {
            let Ok(dyn_img) = image.try_into_dynamic() else {
                error!(
                    "screenshot save: unsupported capture format at {}",
                    path.display()
                );
                return;
            };
            let encoded = dyn_img.to_rgb8();
            let (width, height) = (encoded.width(), encoded.height());
            let tmp = path.with_extension("png.tmp");
            let result = image::DynamicImage::ImageRgb8(encoded)
                .save_with_format(&tmp, image::ImageFormat::Png)
                .map_err(|err| err.to_string())
                .and_then(|()| std::fs::rename(&tmp, &path).map_err(|err| err.to_string()));
            match result {
                Ok(()) => info!(
                    "Screenshot saved to {} (full frame, {width}×{height})",
                    path.display()
                ),
                Err(err) => error!("Cannot save screenshot {}: {err}", path.display()),
            }
        };
        match bevy::tasks::AsyncComputeTaskPool::try_get() {
            Some(pool) => pool.spawn(async move { encode() }).detach(),
            None => encode(),
        }
    }
}

/// The agent's view of a capture, built at poll time from the full-resolution file on disk:
/// the request's `crop` sub-rect (clamped to the frame's bounds — an out-of-range crop
/// degrades to the intersection instead of panicking), then a `max_dimension` downscale to
/// fit the long edge (aspect preserved, Lanczos3). The crop is applied before the resize so a
/// cropped region keeps full effective resolution. Returns `(png_bytes, [w, h])`; `None` when
/// the file isn't decodable PNG (served as-is by the caller in that case).
pub(crate) fn encode_served_view(
    bytes: &[u8],
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
) -> Option<(Vec<u8>, [u32; 2])> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let rgb = decoded.to_rgb8();
    let cropped = match crop {
        None => image::DynamicImage::ImageRgb8(rgb),
        Some([x, y, w, h]) => {
            let x = x.min(rgb.width().saturating_sub(1));
            let y = y.min(rgb.height().saturating_sub(1));
            let w = w.min(rgb.width() - x).max(1);
            let h = h.min(rgb.height() - y).max(1);
            image::DynamicImage::ImageRgb8(image::imageops::crop_imm(&rgb, x, y, w, h).to_image())
        }
    };
    let resized = match max_dimension {
        Some(max) => {
            let long = cropped.width().max(cropped.height());
            (long > max).then(|| {
                let scale = max as f64 / long as f64;
                (
                    (cropped.width() as f64 * scale).round().max(1.0) as u32,
                    (cropped.height() as f64 * scale).round().max(1.0) as u32,
                )
            })
        }
        None => None,
    }
    .map(|(w, h)| cropped.resize_exact(w, h, image::imageops::FilterType::Lanczos3))
    .unwrap_or(cropped);
    let size = [resized.width(), resized.height()];
    let mut out = std::io::Cursor::new(Vec::new());
    resized
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()
        .map(|_| (out.into_inner(), size))
}

/// The last view `game/screenshot/get` served in full (hash of the served PNG bytes — the
/// cropped/downscaled view, not the file). If the next poll's view hashes identically, it
/// answers `unchanged: true` without re-sending the image — agents poll while waiting on state
/// transitions and routinely re-read pixel-identical frames (e.g. a static view while
/// `game/state` changes underneath). Resource rather than `Local` because the handlers are
/// registered as plain systems. One per process: the suppression assumes a single agent per
/// harness instance — a second client's first read may come back `unchanged` for a view only
/// the other client saw; `{"refresh": true}` on the poll forces the image.
#[derive(Resource, Default)]
pub struct LastServedCapture {
    hash: Option<u64>,
}

/// The screenshot `entities` table: [`entities_on_screen_data`] through
/// [`default_scene_camera`]. An empty array when there is no such camera.
pub(crate) fn screenshot_get_entities(world: &mut World) -> serde_json::Value {
    let Some(camera_entity) = default_scene_camera(world) else {
        return json!([]);
    };
    match entities_on_screen_data(world, camera_entity) {
        Ok(entries) => json!(entries),
        Err(_) => json!([]),
    }
}

/// `game/screenshot/get` — polls a capture: `{"ready": true, "png_base64": …, "path": …,
/// "state": …, "entities": …, "alignment": …}` once its PNG is on disk, `{"ready": false}`
/// while it is still rendering/encoding. Params: optional `path` — the capture to poll, as
/// `game/screenshot` returned it; default: the most recent request's capture (or, with no
/// request in this process, the newest file on disk). Optional `refresh: true` disables the
/// unchanged suppression for this poll. If the served view (after crop/downscale)
/// is byte-identical to the last view served in full, responds `{"ready": true, "unchanged":
/// true, …}` WITHOUT `png_base64` — the agent already has this exact image; the fresh `state`
/// is still included since the world can change under a static view. The `game/state` ground
/// truth and the per-frame `entities` projection table are also written once to a `.json`
/// sidecar beside the PNG (`<capture>.json`) so the human-browsable record is a self-contained
/// annotation source (the entity table can't be re-derived post-hoc — `entities_on_screen`
/// projects the current frame, not the captured one). The file is NOT consumed — captures
/// persist for human review.
pub(crate) fn screenshot_get_method(params: In<Option<serde_json::Value>>, world: &mut World) -> BrpResult {
    let Some(dir) = screenshots_dir(world) else {
        return Err(BrpError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };
    // Which capture to serve: an explicit `path` (the one `game/screenshot` returned — the MCP
    // tool always passes it, so a poll can never be answered with the previous capture while
    // the new one is still encoding), else the most recent request's path, else (no request in
    // this process — e.g. a client polling after a restart) the newest file on disk. A
    // requested path that isn't on disk yet is `ready: false`.
    let requested = params
        .0
        .as_ref()
        .and_then(|p| p.get("path"))
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .or_else(|| world.get_resource::<LastCaptureParams>().map(|last| last.path.clone()));
    let path = match requested {
        Some(path) => {
            if path.parent() != Some(dir.as_path()) {
                return Err(invalid_params(format!(
                    "path {} is not a capture in {}",
                    path.display(),
                    dir.display()
                )));
            }
            path
        }
        None => match newest_screenshot(&dir) {
            Some(path) => path,
            None => return Ok(json!({"ready": false})),
        },
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(json!({"ready": false, "path": path.display().to_string()}));
    };
    let state = game_state_snapshot(world);
    let entities = screenshot_get_entities(world);

    // The agent's view: the request's crop/downscale applied at poll time to the
    // full-resolution file (which `save_encoded_to_disk` wrote unmodified). Params come from
    // [`LastCaptureParams`], matched by path so a stale entry can't shape the wrong capture.
    // With neither set, the file is served as-is — no decode/re-encode.
    let request = world
        .get_resource::<LastCaptureParams>()
        .filter(|params| params.path == path)
        .map(|params| (params.crop, params.max_dimension));
    let (crop, max_dimension) = request.unwrap_or((None, None));
    let (view_bytes, view_size) = if crop.is_none() && max_dimension.is_none() {
        let size = png_dimensions(&bytes);
        (bytes.clone(), size)
    } else {
        encode_served_view(&bytes, crop, max_dimension)
            .map(|(bytes, size)| (bytes, Some(size)))
            .unwrap_or_else(|| (bytes.clone(), None))
    };

    // Coordinate alignment (see [`screenshot_get_alignment`]): the file on disk is always the
    // full-resolution capture (tables map onto it 1:1); the served view may be a
    // cropped/downscaled rendering of it. Without this block a post-hoc annotator silently
    // draws at the wrong scale.
    let alignment =
        screenshot_get_alignment(world, &bytes, view_size, crop, max_dimension);

    // Unchanged-view suppression: hash the bytes actually *served* (the view), not the file —
    // a crop or downscale of an unchanged frame is a different image the agent has not seen
    // (review_0001 A02). PNG bytes are a deterministic function of the pixels (same encoder,
    // same pixels → same bytes), so this hashes what the agent would look at.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&view_bytes, &mut hasher);
    let hash = std::hash::Hasher::finish(&hasher);
    let refresh = params
        .0
        .as_ref()
        .and_then(|p| p.get("refresh"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let unchanged = !refresh
        && world
            .get_resource::<LastServedCapture>()
            .is_some_and(|last| last.hash == Some(hash));

    // The sidecar is written on the first poll that finds the capture, whether or not the view
    // is suppressed: `entities` and `alignment` are included so it is a self-contained
    // annotation source — the per-frame entity table and the encode geometry live only in the
    // poll response otherwise, and a post-hoc annotator (a later session, a human, the report
    // flow) can't re-derive either: `entities_on_screen` projects the *current* frame, not the
    // captured one.
    let sidecar = path.with_extension("json");
    if !sidecar.exists() {
        let record = json!({
            "screenshot": path.display().to_string(),
            "state": state,
            "entities": entities,
            "alignment": alignment,
        });
        if let Ok(text) = serde_json::to_string_pretty(&record) {
            let _ = std::fs::write(&sidecar, text);
        }
    }

    let mut response = json!({
        "ready": true,
        "path": path.display().to_string(),
        "state": state,
        "entities": entities,
        "alignment": alignment,
    });
    if unchanged {
        response["unchanged"] = json!(true);
        return Ok(response);
    }
    if let Some(mut last) = world.get_resource_mut::<LastServedCapture>() {
        last.hash = Some(hash);
    }
    use base64::Engine as _;
    response["png_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(&view_bytes));
    Ok(response)
}

/// A PNG's `[width, height]` from its IHDR header (8-byte signature + 4-byte length + "IHDR";
/// width/height are big-endian u32 at offsets 16 and 20). `None` for anything that isn't a PNG.
pub(crate) fn png_dimensions(bytes: &[u8]) -> Option<[u32; 2]> {
    (bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n")).then(|| {
        let be = |chunk: &[u8]| u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        [be(&bytes[16..20]), be(&bytes[20..24])]
    })
}

/// The coordinate-alignment block for a capture (`screenshot/get` responses and sidecars):
/// how the coordinate tables (`entities`, `game/ui` rects, `game/mouse move_to`) relate to
/// the two renderings of a capture.
///
/// - `png_size` — the file on disk's dimensions (parsed from its IHDR header, exact). The
///   file is ALWAYS the full-resolution, uncropped capture, so the tables map onto it 1:1 —
///   annotators draw directly on the file with no scaling.
/// - `capture_size` — the render target's resolution (headless: the offscreen texture;
///   `null` in windowed sessions, where the harness never reads window state). Same space as
///   `png_size`.
/// - `view` — the geometry of the *served* base64 image (`png_base64`), which may be a
///   cropped/downscaled rendering of the file (the agent's token-efficient look):
///   `size` `[w,h]` (null when the file wasn't decodable and the raw bytes were served
///   instead), the request's `crop`/`max_dimension` (from [`LastCaptureParams`]; null when
///   the polled file isn't the most recent request's path), and `coordinate_scale` —
///   multiply table coordinates by it to land on the view: `(crop.w or capture.w) / view.w`.
///   Coordinates also shift by the crop origin first (crop is applied before any resize).
///   `null` only when the scale is genuinely unknowable: a windowed, uncropped, downscaled
///   view (the harness doesn't know the window's pixel size).
#[allow(clippy::too_many_arguments)]
pub(crate) fn screenshot_get_alignment(
    world: &mut World,
    bytes: &[u8],
    view_size: Option<[u32; 2]>,
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
) -> serde_json::Value {
    // Every capture is PNG (`save_encoded_to_disk`).
    let png_size = png_dimensions(bytes);
    let capture_size = world
        .get_resource::<CaptureTarget>()
        .and_then(|target| {
            world
                .get_resource::<Assets<Image>>()
                .and_then(|images| images.get(&target.0))
                .map(|image| [image.size().x, image.size().y])
        });
    let full_width = crop
        .map(|crop| crop[2])
        .filter(|&w| w > 0)
        .or_else(|| capture_size.map(|size| size[0]).filter(|&w| w > 0));
    let view_scale = match (view_size, full_width) {
        (Some(view), Some(full)) if view[0] > 0 => Some(full as f64 / view[0] as f64),
        _ => None,
    };
    json!({
        "png_size": png_size,
        "capture_size": capture_size,
        "view": {
            "size": view_size,
            "crop": crop,
            "max_dimension": max_dimension,
            "coordinate_scale": view_scale,
        },
    })
}
