//! `game/screenshot` + `game/screenshot/get`: capture to disk off the main thread, then
//! serve a cropped/downscaled view with unchanged suppression. Camera-targeted captures and
//! their restore live here; the `debug_view` overlays are in [`super::render_debug`].

use super::*;

/// The most frames a deferred capture (plain or `debug_view`) waits for pending pipeline compiles (5 s at 60 fps —
/// inside the MCP `screenshot` tool's 9 s poll budget). Past it the capture is taken anyway,
/// with a warning.
pub(crate) const MAX_WARMUP_FRAMES: u32 = 300;

/// Frames between applying a debug view (overlay, wireframe, physics gizmos) and spawning
/// the capture — enough for its pipelines to compile and produce their first pass.
#[cfg(any(feature = "render_debug", physics_view))]
pub(crate) const WARMUP_FRAMES: u32 = 5;

/// Whether a deferred capture `frames` frames into its warm-up should wait longer: always
/// before [`WARMUP_FRAMES`] (the render app must extract the view and queue its pipelines
/// first), then while pipelines are still compiling, up to [`MAX_WARMUP_FRAMES`].
#[cfg(any(feature = "render_debug", physics_view))]
pub(crate) fn keep_warming_up(world: &World, frames: u32, what: &str) -> bool {
    if frames < WARMUP_FRAMES || (!render_started(world) && frames < MAX_WARMUP_FRAMES) {
        return true;
    }
    let compiling = pipelines_compiling(world);
    if compiling == 0 {
        return false;
    }
    if frames < MAX_WARMUP_FRAMES {
        return true;
    }
    warn!(
        "{what} capture: {compiling} pipelines still compiling after {frames} frames; capturing anyway"
    );
    false
}

/// Render-world pipelines still compiling (`PipelineCache::waiting_pipelines`), mirrored into
/// the main world every frame by [`mirror_pending_pipelines`]. Captures wait on it: the first
/// plain capture of a 3D scene taken while its material pipelines compiled showed the UI over
/// an empty clear colour (observed on `examples/lab_fps.rs`, ~1 s after start), and the first
/// `normals` capture of a mesh scene — a `NormalPrepass` newly added to the camera — came back
/// black after a fixed warm-up (observed on the example's scene). A retry was correct both
/// times.
///
/// It also counts the render frames run: before the render app's first frames no pipeline
/// has been *queued* yet, so "none compiling" means nothing. A capture asked for at frame 1
/// (an agent connecting as the game starts) came back all black, not even the clear colour —
/// on lavapipe, where the first frames take seconds; a fast GPU only narrows the window.
#[derive(Resource, Clone, Default)]
pub(crate) struct PendingPipelines {
    pub(crate) waiting: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) rendered: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// Total render passes executed with at least one active `ExtractedCamera`. Stays constant
    /// while on-demand offscreen rendering is sleeping between captures.
    pub(crate) frames_drawn: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Consecutive `Render` passes (with `waiting_pipelines() == 0`) each main-world camera
    /// entity (`Entity::to_bits`) has completed without interruption. A camera absent from a
    /// pass (e.g. while on-demand rendering sleeps, or while `ids`/camera capture deactivates
    /// it) drops out and restarts from 0 on wake. Requiring [`CAMERA_READY_FRAMES`] ensures
    /// both pipeline compilation and Bevy 0.20's GPU light-clustering readback have settled
    /// before capturing (1 frame after wake missed point lights in `the_ids_view_names_every_pixel`).
    pub(crate) ready_cameras: std::sync::Arc<std::sync::Mutex<HashMap<u64, u32>>>,
}

/// Consecutive `waiting == 0` render passes a camera must complete after spawn or wake before
/// a plain/`view` capture reads back its output: frame 1 extracts the camera and runs initial
/// GPU light clustering (`ExtractedClusterConfig`), frame 2 populates cluster index lists.
pub(crate) const CAMERA_READY_FRAMES: u32 = 2;

/// Marker inserted when on-demand offscreen rendering is installed on `RenderApp` (see
/// [`install_on_demand_render`]).
#[derive(Resource, Clone, Copy, Debug)]
pub(crate) struct OnDemandRenderActive;

/// Frames after a capture finishes before on-demand offscreen rendering puts cameras back to
/// sleep: covers back-to-back captures (e.g. plain + `physics`) and restore-frame cleanup
/// without re-sleeping in between.
pub(crate) const ON_DEMAND_GRACE_FRAMES: u32 = 4;

/// Render frames a capture waits for after start-up, before "no pipelines compiling" is
/// believed: the first frame queues the scene's pipelines, the next ones report them.
pub(crate) const RENDER_STARTUP_FRAMES: u32 = 3;

/// Installs the [`PendingPipelines`] mirror when the app has a render sub-app. Call from
/// `Plugin::finish` (the render app exists by then). Runs in `RenderSystems::Cleanup` (after
/// `QueueSweep` and `Render`), so `waiting_pipelines()` reflects every pipeline queued by
/// newly extracted cameras on that very pass.
pub(crate) fn mirror_pending_pipelines(app: &mut App) {
    use bevy::render::{
        Render, RenderApp, RenderSystems, camera::ExtractedCamera, render_resource::PipelineCache,
        sync_world::MainEntity,
    };
    let pending = PendingPipelines::default();
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app.insert_resource(pending.clone()).add_systems(
        Render,
        (
            |cache: Res<PipelineCache>,
             cameras: Query<&MainEntity, With<ExtractedCamera>>,
             pending: Res<PendingPipelines>| {
                let waiting = cache.waiting_pipelines().count();
                pending
                    .waiting
                    .store(waiting, std::sync::atomic::Ordering::Relaxed);
                let has_cameras = !cameras.is_empty();
                if has_cameras {
                    pending
                        .frames_drawn
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let rendered = &pending.rendered;
                    if rendered.load(std::sync::atomic::Ordering::Relaxed) < RENDER_STARTUP_FRAMES {
                        rendered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                let mut ready = pending
                    .ready_cameras
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if waiting == 0 && has_cameras {
                    let present: HashSet<u64> =
                        cameras.iter().map(|main| main.id().to_bits()).collect();
                    ready.retain(|bits, _| present.contains(bits));
                    for bits in present {
                        let streak = ready.entry(bits).or_insert(0);
                        *streak = streak.saturating_add(1);
                    }
                } else {
                    ready.clear();
                }
            },
        )
            .in_set(RenderSystems::Cleanup),
    );
    app.insert_resource(pending);
}

/// Total render frames executed with at least one active extracted camera (0 without a render
/// sub-app). Reported by `game/client_info` (`render_frames_drawn`).
pub(crate) fn render_frames_drawn(world: &World) -> u64 {
    world
        .get_resource::<PendingPipelines>()
        .map_or(0, |pending| {
            pending
                .frames_drawn
                .load(std::sync::atomic::Ordering::Relaxed)
        })
}

/// Installs the on-demand offscreen rendering gate on `RenderApp` (called from
/// `Plugin::finish` when rendering is enabled in an offscreen mode and
/// `McpHarnessConfig::render_on_demand` is true).
///
/// Wraps `RenderApp`'s `extract` callback so that whenever no capture is in flight (and the
/// post-capture [`ON_DEMAND_GRACE_FRAMES`] window has elapsed), cameras targeting
/// [`CaptureTarget`] are temporarily marked `is_active = false` *without* triggering change
/// detection for the duration of `ExtractSchedule`, then immediately restored to `true` before
/// `extract` returns.
///
/// Why this works cleanly:
/// - Main-world systems (`camera_system`, `bevy_ui` layout, `bevy_picking`,
///   `entities_on_screen`, `cameras`, host camera controllers) always observe the real
///   `Camera::is_active == true`.
/// - `ExtractSchedule` still runs for `AssetEvent`s (`Mesh`, `Image`, `Shader`, `Material`), so
///   levels loaded while sleeping never drop asset events.
/// - With zero `ExtractedCamera`s in the render world, `RenderGraph` executes zero 3D/2D/shadow
///   passes (near-zero lavapipe CPU), `TextureCache` frees unused `ViewTarget`/depth/MSAA
///   textures after 3 idle frames, and shader pipelines stay uncompiled until the first
///   `screenshot` call.
pub(crate) fn install_on_demand_render(app: &mut App) {
    use bevy::render::RenderApp;
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    let mut inner_extract = render_app.take_extract();
    let mut grace_remaining: u32 = 0;
    render_app.set_extract(move |main_world, render_world| {
        let capture_active = main_world.contains_resource::<CaptureInFlight>()
            || main_world
                .query_filtered::<(), With<Screenshot>>()
                .iter(main_world)
                .next()
                .is_some();
        let should_render = if capture_active {
            grace_remaining = ON_DEMAND_GRACE_FRAMES;
            true
        } else if grace_remaining > 0 {
            grace_remaining -= 1;
            true
        } else {
            false
        };

        if should_render {
            if let Some(extract) = inner_extract.as_mut() {
                extract(main_world, render_world);
            }
            return;
        }

        let target_id = main_world
            .get_resource::<CaptureTarget>()
            .map(|target| target.0.id());
        let mut suppressed: Vec<Entity> = Vec::new();
        if let Some(target_id) = target_id {
            let mut cameras = main_world.query::<(Entity, &mut Camera, &RenderTarget)>();
            for (entity, mut camera, target) in cameras.iter_mut(main_world) {
                if camera.is_active
                    && matches!(target, RenderTarget::Image(image) if image.handle.id() == target_id)
                {
                    camera.bypass_change_detection().is_active = false;
                    suppressed.push(entity);
                }
            }
        }

        if let Some(extract) = inner_extract.as_mut() {
            extract(main_world, render_world);
        }

        for entity in suppressed {
            if let Some(mut camera) = main_world.get_mut::<Camera>(entity) {
                camera.bypass_change_detection().is_active = true;
            }
        }
    });
    app.insert_resource(OnDemandRenderActive);
    info!(
        "on-demand offscreen rendering enabled: cameras render only during captures \
         (--render-continuous to disable)"
    );
}

/// Whether all active cameras on the capture surface are ready for an immediate plain capture.
/// Always true without a render app (unit tests). When [`OnDemandRenderActive`] is present,
/// requires every active camera on the capture target to have resolved `target_info` AND
/// completed a `Render` pass with zero waiting pipelines (`ready_cameras`), so waking from
/// sleep always draws a fresh, fully-compiled frame before spawning `Screenshot`.
pub(crate) fn active_capture_cameras_ready(world: &World) -> bool {
    let Some(pending) = world.get_resource::<PendingPipelines>() else {
        return true;
    };
    if !render_warm(world) {
        return false;
    }
    if !world.contains_resource::<OnDemandRenderActive>() {
        return true;
    }
    let capture_id = super::curtain::capture_image(world).map(|img| img.handle.id());
    let ready = pending
        .ready_cameras
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for entity in world.iter_entities() {
        let Some(camera) = entity.get::<Camera>() else {
            continue;
        };
        if !camera.is_active {
            continue;
        }
        let Some(target) = entity.get::<RenderTarget>() else {
            continue;
        };
        let on_target = match (capture_id, target) {
            (Some(id), RenderTarget::Image(image)) => image.handle.id() == id,
            (None, RenderTarget::Window(WindowRef::Primary)) => true,
            _ => false,
        };
        if !on_target {
            continue;
        }
        if camera.computed.target_info.is_none()
            || ready
                .get(&entity.id().to_bits())
                .copied()
                .unwrap_or(0)
                < CAMERA_READY_FRAMES
        {
            return false;
        }
    }
    true
}

/// Whether `camera` has resolved its render target on the main world AND completed a
/// `Render` pass (extracted as an `ExtractedCamera`, pipelines queued) with zero pipelines
/// still compiling. Without a render app (`PendingPipelines` absent, e.g. bare unit tests),
/// returns `true`.
fn view_camera_ready(world: &World, camera: Entity) -> bool {
    let Some(pending) = world.get_resource::<PendingPipelines>() else {
        return true;
    };
    if world
        .get::<Camera>(camera)
        .is_none_or(|cam| cam.computed.target_info.is_none())
    {
        return false;
    }
    if !render_warm(world) {
        return false;
    }
    let bits = camera.to_bits();
    pending
        .ready_cameras
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&bits)
        .copied()
        .unwrap_or(0)
        >= CAMERA_READY_FRAMES
}

/// Render pipelines still compiling as of the last render frame (0 without a render app).
pub(crate) fn pipelines_compiling(world: &World) -> usize {
    world
        .get_resource::<PendingPipelines>()
        .map_or(0, |pending| {
            pending.waiting.load(std::sync::atomic::Ordering::Relaxed)
        })
}

/// Whether the render app has run its first [`RENDER_STARTUP_FRAMES`] frames (true without
/// the mirror: nothing to wait for).
pub(crate) fn render_started(world: &World) -> bool {
    world
        .get_resource::<PendingPipelines>()
        .is_none_or(|pending| {
            pending.rendered.load(std::sync::atomic::Ordering::Relaxed) >= RENDER_STARTUP_FRAMES
        })
}

/// Whether a plain capture can be taken now: the render app has started and no pipeline is
/// compiling.
fn render_warm(world: &World) -> bool {
    render_started(world) && pipelines_compiling(world) == 0
}

/// A plain capture waiting for pipelines to compile or a freshly spawned `view` camera to
/// finish extraction and pipeline compilation: spawned by [`plain_capture_runner`] once ready
/// (or after [`MAX_WARMUP_FRAMES`]).
#[derive(Resource)]
pub(crate) struct PendingPlainCapture {
    path: PathBuf,
    frames: u32,
    /// When `Some`, wait until this freshly spawned `view` camera has resolved `target_info`
    /// and completed a render-world `Extract` + `QueueSweep` + `Render` pass with zero
    /// waiting pipelines ([`view_camera_ready`]).
    wait_camera: Option<Entity>,
}

/// Present while harness UI is on screen (the playtest overlay, feature `overlay`): a plain
/// capture then waits a frame like a warming one ([`PendingPlainCapture`]), so the overlay,
/// which hides while [`CaptureInFlight`] holds a capture, is gone from the frame captured.
/// A capture spawned at once would show the frame the request came in.
#[cfg_attr(not(feature = "overlay"), allow(dead_code))]
#[derive(Resource)]
pub(crate) struct DeferPlainCaptures;

/// Spawns the plain capture entity with its encode and restore observers.
fn spawn_plain_capture(world: &mut World, path: PathBuf) {
    spawn_capture(world, path);
}

/// The most captures whose frame record ([`CaptureRecords`]) is kept for their polls.
const MAX_CAPTURE_RECORDS: usize = 32;

/// What each recent capture showed, recorded in the frame it was taken — the `frame` number,
/// the `game/state` payload, the `entities` projection and the `ui` rects — by capture path.
/// `game/screenshot/get` serves these (and writes them to the sidecar that `game/annotate`'s
/// anchors read), never the live world: the poll that finds the PNG runs frames after the
/// capture, and on a running game everything has moved by then (review_0002 B01: a box 34 px
/// off a player moving at 220 px/s).
#[derive(Resource, Default)]
pub(crate) struct CaptureRecords(std::collections::VecDeque<(PathBuf, serde_json::Value)>);

impl CaptureRecords {
    fn get(&self, path: &Path) -> Option<&serde_json::Value> {
        self.0
            .iter()
            .rev()
            .find(|(recorded, _)| recorded == path)
            .map(|(_, record)| record)
    }
}

/// Real elapsed seconds since app startup (`Time<Real>`, falling back to `Time`), rounded to
/// 10 ms. Recorded in every capture's sidecar and used by the annotation provenance stamp.
pub(crate) fn elapsed_secs_since_startup(world: &World) -> Option<f64> {
    world
        .get_resource::<Time<Real>>()
        .map(Time::elapsed_secs_f64)
        .or_else(|| world.get_resource::<Time>().map(Time::elapsed_secs_f64))
        .filter(|secs| secs.is_finite() && *secs >= 0.0)
        .map(|secs| (secs * 100.0).round() / 100.0)
}

/// Records the frame a capture shows (see [`CaptureRecords`]), and its view (`debug_view`:
/// `plain`, `depth`, …) — the files of one overlay Capture were otherwise told apart only by
/// their order and size.
fn record_capture(world: &mut World, path: &Path) {
    // The game's frame, as notes and logs have it (`GameFrame`).
    let frame = Some(crate::game_frame::now(world));
    let elapsed_secs = elapsed_secs_since_startup(world);
    let view = world
        .get_resource::<CaptureInFlight>()
        .filter(|in_flight| in_flight.path == path)
        .map(|in_flight| in_flight.view.clone());
    let entities = screenshot_get_entities(world);
    let ui = sidecar_ui_table(world);
    // What each entity in the capture held on this frame (`crate::components`).
    let mut listed = crate::components::row_entities(&entities);
    listed.extend(crate::components::row_entities(&ui));
    let components = crate::components::capture_components(world, &listed);
    let hierarchy = crate::components::capture_hierarchy(world, &listed);
    // When it was taken, in its metadata: a person's name for it replaces the file's name as
    // its label, and the time in the file name (`<unix ms>-<label>`) is no record to rely on.
    let utc_ms = crate::run::unix_ms();
    let record = json!({
        "frame": frame,
        "elapsed_secs": elapsed_secs,
        "utc_ms": utc_ms,
        "utc": crate::run::iso_utc(utc_ms),
        "debug_view": view,
        "state": game_state_snapshot(world),
        "entities": entities,
        "ui": ui,
        "components": components,
        "hierarchy": hierarchy,
    });
    // Collect set-of-marks on the capture frame itself (not at request time), so deferred
    // captures' marks match the frame the GPU actually drew (review_0005 E12).
    let marks_camera = world
        .get_resource::<LastCaptureParams>()
        .filter(|last| last.path == path && last.wants_marks)
        .map(|last| last.marks_camera);
    if let Some(camera) = marks_camera {
        let (marks, table) = collect_marks(world, camera);
        if let Some(mut last) = world.get_resource_mut::<LastCaptureParams>()
            && last.path == path
        {
            last.marks = marks;
            last.marks_table = Some(json!(table));
            last.wants_marks = false;
        }
    }
    let mut records = world.get_resource_or_init::<CaptureRecords>();
    records.0.retain(|(recorded, _)| recorded != path);
    records.0.push_back((path.to_owned(), record));
    while records.0.len() > MAX_CAPTURE_RECORDS {
        records.0.pop_front();
    }
}

/// Spawns the `Screenshot` entity for `path` — every capture kind goes through here — with the
/// encode, camera-restore and in-flight observers, and records the frame it shows
/// ([`record_capture`]). Called after `PostUpdate` (the runners are in `Last`, requests in
/// `HarnessDispatch`), so the record and the render both see this frame's propagated transforms
/// and UI layout: the render app extracts this frame right after. The caller adds its own
/// restore observer.
pub(crate) fn spawn_capture(world: &mut World, path: PathBuf) -> EntityWorldMut<'_> {
    let encode = save_encoded_to_disk(path.clone());
    spawn_capture_with(world, path, encode)
}

/// [`spawn_capture`] with its own encoder in place of the RGB PNG one (the ids view writes
/// 16-bit rows).
pub(crate) fn spawn_capture_with<M>(
    world: &mut World,
    path: PathBuf,
    encode: impl bevy::ecs::observer::IntoEntityObserver<M>,
) -> EntityWorldMut<'_> {
    record_capture(world, &path);
    let capture = capture_screenshot(world);
    let mut entity = world.spawn(capture);
    entity
        .observe(encode)
        .observe(restore_camera_order)
        .observe(finish_in_flight(path));
    entity
}

/// Adds `key` to the frame record of the capture at `path` (what only its view knows, such
/// as the ids view's table), for its polls and sidecar.
pub(crate) fn extend_capture_record(
    world: &mut World,
    path: &Path,
    key: &str,
    value: serde_json::Value,
) {
    let mut records = world.get_resource_or_init::<CaptureRecords>();
    if let Some((_, record)) = records
        .0
        .iter_mut()
        .rev()
        .find(|(recorded, _)| recorded == path)
    {
        record[key] = value;
    }
}

/// Adds the components of `entities` (and their ancestors) that the capture at `path`'s
/// frame record doesn't hold yet ([`crate::components`]).
#[cfg_attr(not(feature = "render_debug"), allow(dead_code))]
pub(crate) fn add_capture_components(world: &mut World, path: &Path, entities: &[Entity]) {
    let more = crate::components::capture_components(world, entities);
    let mut records = world.get_resource_or_init::<CaptureRecords>();
    if let Some((_, record)) = records
        .0
        .iter_mut()
        .rev()
        .find(|(recorded, _)| recorded == path)
        && let (Some(have), Some(more)) = (record["components"].as_object_mut(), more.as_object())
    {
        for (id, entry) in more {
            have.entry(id.clone()).or_insert_with(|| entry.clone());
        }
    }
}

/// Text every "a capture is already in flight" error starts with; the MCP tool waits and
/// retries on it.
pub(crate) const CAPTURE_IN_PROGRESS: &str = "another capture is in progress";

/// Frames after which an in-flight capture that never completed (a window that stopped
/// rendering) no longer blocks new ones — longer than a deferred capture's longest warm-up.
pub(crate) const MAX_IN_FLIGHT_FRAMES: u32 = 2 * MAX_WARMUP_FRAMES;

/// The capture between its request and its `ScreenshotCaptured`. One at a time: every
/// deferred kind is a single resource (a second request replaced the first's path, and that
/// capture was never taken — review_0002 B03), a debug view changes render settings for its
/// frames (a second wireframe request saved the harness's own config as the host's), and a
/// camera capture's restore is one resource too.
#[derive(Resource)]
pub(crate) struct CaptureInFlight {
    path: PathBuf,
    since_frame: u32,
    /// The view requested (`plain`, `depth`, …), for the capture's frame record: the deferred
    /// runners spawn the capture frames later, without the request.
    view: String,
}

#[cfg(test)]
impl CaptureInFlight {
    /// A capture in flight started on `since_frame`, for unit tests.
    pub(crate) fn for_test_at(path: PathBuf, since_frame: u32) -> Self {
        Self {
            path,
            since_frame,
            view: "plain".to_owned(),
        }
    }
}

#[cfg(all(test, feature = "overlay"))]
impl CaptureInFlight {
    /// A plain capture in flight, for tests of what hides during one.
    pub(crate) fn for_test() -> Self {
        Self {
            path: PathBuf::from("/c/1-human-plain.png"),
            since_frame: 0,
            view: "plain".to_owned(),
        }
    }
}

/// App updates (`FrameCount`), not the game's frame: how long a capture has waited.
fn frame_now(world: &World) -> u32 {
    world
        .get_resource::<bevy::diagnostic::FrameCount>()
        .map_or(0, |frame| frame.0)
}

/// Clears [`CaptureInFlight`] when its capture completes.
fn finish_in_flight(path: PathBuf) -> impl FnMut(On<ScreenshotCaptured>, Commands) {
    move |_captured: On<ScreenshotCaptured>, mut commands: Commands| {
        let path = path.clone();
        commands.queue(move |world: &mut World| {
            if world
                .get_resource::<CaptureInFlight>()
                .is_some_and(|in_flight| in_flight.path == path)
            {
                world.remove_resource::<CaptureInFlight>();
            }
        });
    }
}

/// Removes a [`CaptureInFlight`] that never completed after [`MAX_IN_FLIGHT_FRAMES`] (and
/// undoes its camera capture, if any), so the capture curtain cannot stay blacked out forever
/// when no subsequent capture request arrives (review_0005 E12).
pub(crate) fn expire_stale_in_flight(world: &mut World) -> bool {
    let stale = world.get_resource::<CaptureInFlight>().and_then(|in_flight| {
        let age = frame_now(world).wrapping_sub(in_flight.since_frame);
        (age >= MAX_IN_FLIGHT_FRAMES).then(|| (in_flight.path.clone(), age))
    });
    let Some((path, age)) = stale else {
        return false;
    };
    warn!(
        "screenshot: {} never completed after {age} frames; clearing in-flight state",
        path.display()
    );
    undo_camera_capture(world);
    world.remove_resource::<CaptureInFlight>();
    true
}

/// The error for a request made while [`CaptureInFlight`] holds a capture (`None`: free, or
/// the held one is older than [`MAX_IN_FLIGHT_FRAMES`] and is given up on).
fn capture_in_flight_error(world: &World) -> Option<MethodError> {
    let in_flight = world.get_resource::<CaptureInFlight>()?;
    let age = frame_now(world).wrapping_sub(in_flight.since_frame);
    if age >= MAX_IN_FLIGHT_FRAMES {
        warn!(
            "screenshot: {} never completed after {age} frames; taking the next capture anyway",
            in_flight.path.display()
        );
        return None;
    }
    Some(MethodError::internal(format!(
        "{CAPTURE_IN_PROGRESS} ({}): ask again in a moment",
        in_flight.path.display()
    )))
}

/// Spawns a [`PendingPlainCapture`] when the pipelines are warm (or the wait ran out).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn plain_capture_runner(world: &mut World) {
    let Some((frames, wait_camera)) = world.get_resource_mut::<PendingPlainCapture>().map(|mut p| {
        p.frames += 1;
        (p.frames, p.wait_camera)
    }) else {
        return;
    };
    let ready = match wait_camera {
        Some(camera) => view_camera_ready(world, camera),
        None => active_capture_cameras_ready(world),
    };
    if !ready && frames < MAX_WARMUP_FRAMES {
        return;
    }
    if !ready {
        warn!(
            "screenshot: the renderer is not ready after {frames} frames ({} pipelines \
             compiling); capturing anyway",
            pipelines_compiling(world)
        );
    }
    let Some(pending) = world.remove_resource::<PendingPlainCapture>() else {
        return;
    };
    spawn_plain_capture(world, pending.path);
}

/// The built-in `screenshot` precondition: rendering must be enabled (no `NoRenderMode`) and
/// a capture target must exist (offscreen texture, or a primary window in windowed sessions).
pub(crate) fn screenshot_precondition(
    world: &World,
    _params: Option<&serde_json::Value>,
) -> Result<(), String> {
    if world.get_resource::<NoRenderMode>().is_some() {
        return Err(
            "no rendering enabled (no_render): screenshots are unavailable; use ui_tree for \
             on-screen content and game_state for ground truth"
                .to_owned(),
        );
    }
    if world
        .get_resource::<crate::RenderAvailable>()
        .is_some_and(|available| !available.0)
    {
        return Err(
            "no rendering enabled (RenderPlugin not installed): screenshots are unavailable; \
             use ui_tree for on-screen content and game_state for ground truth"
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

/// This run's capture directory: [`McpHarnessConfig::screenshots_dir`], else the run
/// folder's `captures/` (`crate::run`).
pub(crate) fn screenshots_dir(world: &World) -> Option<PathBuf> {
    world
        .get_resource::<crate::run::RunPaths>()
        .map(|paths| paths.captures.clone())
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
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "capture".to_owned()
    } else {
        clean
    }
}

/// The newest capture currently on disk (what `game/screenshot/get` reports). The filenames are
/// millisecond timestamps, so lexicographic max = chronological max.
pub(crate) fn newest_screenshot(dir: &Path) -> Option<PathBuf> {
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
/// camera's draw order so the capture is its view. `{"marks": true}` numbers every on-screen
/// entity and clickable UI row on the served view and adds a `marks` table to the poll (see
/// [`super::marks`]).
pub(crate) fn screenshot_start_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    if world.get_resource::<NoRenderMode>().is_some() {
        return Err(MethodError::internal(
            "no rendering enabled (McpHarnessConfig::no_render): screenshots are unavailable; use \
             ui_tree for on-screen content and game_state for ground truth",
        ));
    }
    if world
        .get_resource::<crate::RenderAvailable>()
        .is_some_and(|available| !available.0)
    {
        return Err(MethodError::internal(
            "no rendering enabled (RenderPlugin not installed): screenshots are unavailable; use \
             ui_tree for on-screen content and game_state for ground truth",
        ));
    }
    // Everything is validated before the world is touched: a rejected request changes nothing.
    let params: ScreenshotParams = parse_params(params.0)?;
    if params.camera.is_some() && params.view.is_some() {
        return Err(invalid_params("pass camera or view, not both"));
    }
    let (crop, max_dimension) = params.view();
    let debug_view = DebugView::parse(params.debug_view.as_deref())?;
    let validated_view = params
        .view
        .as_ref()
        .map(ValidatedView::parse)
        .transpose()?;
    let explicit_camera = params
        .camera
        .map(|EntityParam(entity)| require_camera(world, entity))
        .transpose()?;
    if let Some(error) = capture_in_flight_error(world) {
        return Err(error);
    }
    // The debug views' own checks, here and not in their `begin_*` (review_0002 B02: the
    // physics view's ran after the camera capture was set up, and left it set up).
    match &debug_view {
        #[cfg(physics_view)]
        DebugView::Physics => physics_debug::check_available(world)?,
        #[cfg(feature = "render_debug")]
        DebugView::Overlay { .. } if validated_view.is_none() => {
            render_debug::resolve_camera(world, explicit_camera)?;
        }
        #[cfg(feature = "render_debug")]
        DebugView::Ids => {
            if validated_view.is_some() {
                // `spawn_view_camera` spawns a `Camera3d`, so check only the material store.
                if !world.contains_resource::<Assets<ids_view::IdsMaterial>>() {
                    return Err(MethodError::internal(
                        "debug_view \"ids\" needs bevy's PbrPlugin, added before \
                         bevy_mcp_harness (DefaultPlugins first)",
                    ));
                }
            } else {
                ids_view::check_available(world, explicit_camera)?;
            }
        }
        _ => {}
    }
    let Some(dir) = screenshots_dir(world) else {
        return Err(MethodError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };

    let path = next_screenshot_path(&dir, params.label.as_deref());
    // The accessibility option: a debug view's (or temporary third-person `view`'s) frames go
    // to an image, and the window goes black. Raise BEFORE spawning the temp view camera so it
    // targets the curtain image when windowed.
    let debug_view_name = debug_view.name();
    super::curtain::raise_for(
        world,
        if validated_view.is_some() {
            "view"
        } else {
            &debug_view_name
        },
    );
    let (capture_camera, is_temp_view, hide_ui) = match &validated_view {
        Some(view) => (Some(spawn_view_camera(world, view)), true, view.hide_ui),
        None => (explicit_camera, false, false),
    };
    // Persist the encode geometry for the poll handler (see [`LastCaptureParams`]). Marks are
    // collected in `record_capture` on the frame the capture actually spawns so deferred
    // captures stay aligned with moving entities (review_0005 E12).
    world.insert_resource(LastCaptureParams {
        path: path.clone(),
        crop,
        max_dimension,
        wants_marks: params.marks == Some(true),
        marks_camera: capture_camera,
        marks: Vec::new(),
        marks_table: None,
    });
    if let Some(camera) = capture_camera {
        begin_camera_capture(world, camera, is_temp_view, hide_ui);
    }
    world.insert_resource(CaptureInFlight {
        path: path.clone(),
        since_frame: frame_now(world),
        view: debug_view.name(),
    });
    let mut response = json!({
        "status": "capturing",
        "poll": "game/screenshot/get",
        "path": path.display().to_string(),
        "crop": crop,
        "max_dimension": max_dimension,
    });
    // `(debug_view, note)` for a deferred capture.
    let deferred: Option<(String, &str)> = match debug_view {
        // Taken now unless a freshly spawned `view` camera needs frames to propagate
        // transforms/frusta/avatar visibility, harness UI is hiding, or pipelines are still
        // compiling (see [`PendingPipelines`]).
        DebugView::Plain
            if !is_temp_view
                && active_capture_cameras_ready(world)
                && !world.contains_resource::<DeferPlainCaptures>() =>
        {
            spawn_plain_capture(world, path);
            None
        }
        DebugView::Plain if is_temp_view => {
            // Wait for the temporary camera to resolve `target_info`, extract into the render
            // world, and complete a `QueueSweep`/`Render` pass with zero waiting pipelines
            // (`view_camera_ready`), rather than guessing a fixed frame count.
            world.insert_resource(PendingPlainCapture {
                path,
                frames: 0,
                wait_camera: capture_camera,
            });
            None
        }
        DebugView::Plain if render_warm(world) => {
            // Either harness UI is hiding (one frame), or on-demand rendering just woke from
            // sleep and needs one render pass to draw a fresh frame and verify zero waiting
            // pipelines.
            world.insert_resource(PendingPlainCapture {
                path,
                frames: 0,
                wait_camera: None,
            });
            None
        }
        DebugView::Plain => {
            world.insert_resource(PendingPlainCapture {
                path,
                frames: 0,
                wait_camera: None,
            });
            response["note"] = json!(
                "the renderer is still starting or compiling pipelines — the capture waits for \
                 it; the first \
                 game/screenshot/get poll may return ready:false for a moment"
            );
            None
        }
        // A `debug_view` capture is deferred: the overlay/wireframe pipelines compile on first
        // use, so a runner applies the view and spawns the capture only after a few warm-up
        // frames (see the render_debug module docs).
        #[cfg(feature = "render_debug")]
        DebugView::Wireframe => {
            render_debug::begin_wireframe_capture(world, path);
            Some((
                "wireframe".to_owned(),
                "wireframe applied deferred — the first game/screenshot/get poll may return \
                 ready:false for a few hundred ms while the wireframe pipeline compiles",
            ))
        }
        #[cfg(physics_view)]
        DebugView::Physics => {
            physics_debug::begin_capture(world, path).inspect_err(|_| abort_request(world))?;
            Some((
                "physics".to_owned(),
                "collider gizmos from the game's avian3d debug renderer, in its colours \
                 (green when it sets none), for this capture only — the first \
                 game/screenshot/get poll may return ready:false while the gizmo pipeline \
                 compiles",
            ))
        }
        #[cfg(feature = "render_debug")]
        DebugView::Ids => {
            match ids_view::check_available(world, capture_camera) {
                Ok(camera) => ids_view::begin_capture(world, camera, path),
                Err(error) => {
                    abort_request(world);
                    return Err(error);
                }
            }
            Some((
                "ids".to_owned(),
                "every mesh in the flat colour of its row in the poll's `ids` table, saved as a \
                 16-bit grey PNG of the rows (0 nothing, 65535 drawn but not identified) and \
                 served in false colour — the first game/screenshot/get poll may return \
                 ready:false while its pipelines compile",
            ))
        }
        #[cfg(feature = "render_debug")]
        DebugView::Overlay { name, mode } => {
            render_debug::begin_overlay_capture(world, mode, capture_camera, path)
                .inspect_err(|_| abort_request(world))?;
            Some((
                name,
                "debug view applied deferred — the first game/screenshot/get poll may return \
                 ready:false for a few hundred ms while the debug pipelines warm up",
            ))
        }
    };
    if let Some((name, note)) = deferred {
        response["debug_view"] = json!(name);
        response["note"] = json!(note);
    }
    Ok(response)
}

/// `game/screenshot` params (see [`screenshot_start_method`]).
#[derive(serde::Deserialize, Default)]
pub(crate) struct ScreenshotParams {
    label: Option<String>,
    camera: Option<EntityParam>,
    view: Option<ScreenshotView>,
    #[serde(default, deserialize_with = "deserialize_crop")]
    crop: Option<[u32; 4]>,
    max_dimension: Option<u64>,
    debug_view: Option<String>,
    marks: Option<bool>,
}

/// Arbitrary-transform 3D camera specification for `game/screenshot` (`view`).
#[derive(serde::Deserialize, Clone, Debug)]
pub(crate) struct ScreenshotView {
    position: [f64; 3],
    look_at: [f64; 3],
    up: Option<[f64; 3]>,
    fov_deg: Option<f64>,
    hide_ui: Option<bool>,
}

struct ValidatedView {
    position: Vec3,
    look_at: Vec3,
    up: Vec3,
    fov_deg: Option<f32>,
    hide_ui: bool,
}

impl ValidatedView {
    fn parse(raw: &ScreenshotView) -> Result<Self, MethodError> {
        let vec3 = |parts: [f64; 3], field: &str| -> Result<Vec3, MethodError> {
            let v = Vec3::new(parts[0] as f32, parts[1] as f32, parts[2] as f32);
            if parts.iter().any(|n| !n.is_finite()) || !v.is_finite() {
                return Err(invalid_params(format!(
                    "{field}: expected three finite numbers [x, y, z]"
                )));
            }
            Ok(v)
        };
        let position = vec3(raw.position, "view.position")?;
        let look_at = vec3(raw.look_at, "view.look_at")?;
        if position.distance_squared(look_at) < 1e-6 {
            return Err(invalid_params(
                "view: position and look_at must not be the same point",
            ));
        }
        let up = match raw.up {
            Some(up) => vec3(up, "view.up")?,
            None => Vec3::Y,
        };
        if up.length_squared() < 1e-6 {
            return Err(invalid_params("view.up: must be a non-zero vector"));
        }
        let forward = (look_at - position).normalize();
        if forward.cross(up.normalize()).length_squared() < 1e-6 {
            return Err(invalid_params(
                "view.up: must not be parallel to look_at - position",
            ));
        }
        let fov_deg = match raw.fov_deg {
            Some(deg) if deg.is_finite() && (1.0..=179.0).contains(&deg) => Some(deg as f32),
            Some(_) => {
                return Err(invalid_params(
                    "view.fov_deg: expected a finite angle in 1..=179",
                ));
            }
            None => None,
        };
        Ok(Self {
            position,
            look_at,
            up,
            fov_deg,
            hide_ui: raw.hide_ui.unwrap_or(true),
        })
    }
}

/// Spawns a temporary `Camera3d` at `view`'s transform for a single capture, copying key
/// rendering components (`Msaa`, `Projection`, `Exposure`, and under `render_debug`
/// `Tonemapping`/`DistanceFog`/`Skybox`) from the active scene camera so it matches the game's
/// look without recompiling unnecessary pipeline variants.
fn spawn_view_camera(world: &mut World, view: &ValidatedView) -> Entity {
    let template = default_scene_camera(world);
    let render_target = super::curtain::capture_image(world)
        .map(RenderTarget::Image)
        .unwrap_or(RenderTarget::Window(WindowRef::Primary));
    let msaa = template.and_then(|cam| world.get::<Msaa>(cam).copied());
    let exposure = template.and_then(|cam| world.get::<bevy::camera::Exposure>(cam).copied());
    let projection = match view.fov_deg {
        Some(deg) => Projection::Perspective(PerspectiveProjection {
            fov: deg.to_radians(),
            ..default()
        }),
        None => template
            .and_then(|cam| world.get::<Projection>(cam).cloned())
            .unwrap_or_default(),
    };
    #[cfg(feature = "render_debug")]
    let (tonemapping, fog, skybox) = (
        template.and_then(|cam| {
            world
                .get::<bevy::core_pipeline::tonemapping::Tonemapping>(cam)
                .copied()
        }),
        template.and_then(|cam| world.get::<bevy::pbr::DistanceFog>(cam).cloned()),
        template.and_then(|cam| world.get::<bevy::light::Skybox>(cam).cloned()),
    );
    let transform = Transform::from_translation(view.position).looking_at(view.look_at, view.up);
    let mut entity = world.spawn((
        Camera3d::default(),
        Camera {
            order: CAPTURE_CAMERA_ORDER,
            clear_color: ClearColorConfig::Default,
            ..default()
        },
        render_target,
        projection,
        transform,
        GlobalTransform::from(transform),
        crate::headless::HarnessCaptureCamera,
        Name::new("HarnessViewCamera"),
    ));
    if let Some(msaa) = msaa {
        entity.insert(msaa);
    }
    if let Some(exposure) = exposure {
        entity.insert(exposure);
    }
    #[cfg(feature = "render_debug")]
    {
        if let Some(tonemapping) = tonemapping {
            entity.insert(tonemapping);
        }
        if let Some(fog) = fog {
            entity.insert(fog);
        }
        if let Some(skybox) = skybox {
            entity.insert(skybox);
        }
    }
    entity.id()
}

impl ScreenshotParams {
    /// The served-view geometry: `crop` (see [`parse_crop`]) and `max_dimension`, an overview
    /// downscale — the encoded PNG fits within this many pixels on its long edge (aspect
    /// preserved; clamped 64..=4096). The capture itself stays full-resolution; the crop is
    /// applied first, then the resize, so a cropped region keeps full effective resolution.
    pub(crate) fn view(&self) -> (Option<[u32; 4]>, Option<u32>) {
        (
            self.crop,
            self.max_dimension.map(|max| max.clamp(64, 4096) as u32),
        )
    }
}

/// `crop` through [`parse_crop`] (an explicit `null` is an error, as any other non-rect).
pub(crate) fn deserialize_crop<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<[u32; 4]>, D::Error> {
    let value = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
    parse_crop(&value).map(Some).ok_or_else(|| {
        serde::de::Error::custom(
            "expected [x, y, w, h]: four non-negative pixel numbers, width and height at least \
             1 after rounding",
        )
    })
}

/// The `debug_view` a capture asked for.
enum DebugView {
    Plain,
    /// bevy_pbr's global `WireframeConfig` toggle (not a bevy_dev_tools overlay mode).
    #[cfg(feature = "render_debug")]
    Wireframe,
    /// Avian3D's collider gizmos, drawn by the host's `PhysicsDebugPlugin`.
    #[cfg(physics_view)]
    Physics,
    /// Every mesh in the flat colour of its row, saved as 16-bit rows ([`super::ids_view`]).
    #[cfg(feature = "render_debug")]
    Ids,
    /// A bevy_dev_tools F1 overlay (depth / normals / motion vectors / deferred buffers).
    #[cfg(feature = "render_debug")]
    Overlay {
        name: String,
        mode: bevy_dev_tools::render_debug::RenderDebugMode,
    },
}

impl DebugView {
    /// The name a capture's record and sidecar give the view: `plain`, or the `debug_view`.
    fn name(&self) -> String {
        match self {
            Self::Plain => "plain".to_owned(),
            #[cfg(feature = "render_debug")]
            Self::Wireframe => "wireframe".to_owned(),
            #[cfg(feature = "render_debug")]
            Self::Ids => "ids".to_owned(),
            #[cfg(physics_view)]
            Self::Physics => "physics".to_owned(),
            #[cfg(feature = "render_debug")]
            Self::Overlay { name, .. } => name.clone(),
        }
    }

    fn parse(name: Option<&str>) -> Result<Self, MethodError> {
        match name {
            None => Ok(Self::Plain),
            #[cfg(physics_view)]
            Some("physics") => Ok(Self::Physics),
            // Without the feature a plain capture would be a silent lie: error instead.
            #[cfg(not(physics_view))]
            Some("physics") => Err(invalid_params(
                "debug_view \"physics\" requires bevy_mcp_harness's physics_debug cargo \
                 feature (physics_debug_f64 for an f64 game; Avian3D collider gizmos — the \
                 game needs avian3d 0.8 and its PhysicsDebugPlugin)",
            )),
            Some(name) => Self::parse_render_debug(name),
        }
    }

    #[cfg(feature = "render_debug")]
    fn parse_render_debug(name: &str) -> Result<Self, MethodError> {
        Ok(match name {
            "wireframe" => Self::Wireframe,
            "ids" => Self::Ids,
            other => Self::Overlay {
                name: other.to_owned(),
                mode: render_debug::parse_mode(other)?,
            },
        })
    }

    #[cfg(not(feature = "render_debug"))]
    fn parse_render_debug(_name: &str) -> Result<Self, MethodError> {
        Err(invalid_params(
            "debug_view requires the render_debug cargo feature (bevy_dev_tools render-debug views)",
        ))
    }
}

/// `entity` (a `camera` param), checked: it exists and is a camera.
fn require_camera(world: &World, entity: Entity) -> Result<Entity, MethodError> {
    let Ok(found) = world.get_entity(entity) else {
        return Err(invalid_params(format!(
            "camera entity {} does not exist (cameras lists them)",
            super::entity_label(entity)
        )));
    };
    if !found.contains::<Camera>() {
        return Err(invalid_params(format!(
            "entity {} is not a camera (cameras lists them)",
            super::entity_label(entity)
        )));
    }
    Ok(entity)
}

/// Makes `camera_entity` the view of this frame's capture, recording what to put back in
/// [`CameraCaptureRestore`] (undone by [`restore_camera_order`] when the capture completes).
///
/// Raises the camera's draw order above everything else and captures the shared offscreen
/// texture (which every camera here renders into). Reusing the offscreen texture (instead of a
/// fresh one) matters: the render app only knows textures it has already prepared — a
/// brand-new image makes `Screenshot` warn "Unknown image … skipping" forever.
///
/// Raising the order alone is not enough: every other content camera on the shared target
/// still renders under it (and in `Owned` mode `keep_ui_camera_drawn_last` would hand the
/// clear back to the lowest-order camera), so the capture would be the requested view
/// composited over the others (review_0001 A08). The other cameras on the same target are
/// deactivated for the capture — except the UI camera (the `IsDefaultUiCamera` holder),
/// which is raised above the requested camera at once so UI and the agent cursor appear in
/// this very frame's capture, not only after the next `Update`.
fn begin_camera_capture(
    world: &mut World,
    camera_entity: Entity,
    despawn_on_restore: bool,
    hide_ui: bool,
) {
    let Some(camera) = world.get::<Camera>(camera_entity) else {
        return;
    };
    let original_order = camera.order;
    let original_clear = camera.clear_color;
    let requested_target = world.get::<RenderTarget>(camera_entity).cloned();
    let mut others = world.query::<(
        Entity,
        &Camera,
        &RenderTarget,
        Has<bevy::ui::IsDefaultUiCamera>,
        Has<Camera3d>,
    )>();
    let mut deactivated = Vec::new();
    let mut ui_camera = None;
    for (entity, camera, target, is_ui, is_3d) in others.iter(world) {
        if entity == camera_entity
            || !camera.is_active
            || !requested_target
                .as_ref()
                .is_some_and(|wanted| same_render_target(wanted, target))
        {
            continue;
        }
        // Only keep a pure 2D UI camera active on top when `!hide_ui`: a 3D camera carrying
        // `IsDefaultUiCamera` (e.g. a first-person `Camera3d` that also draws the HUD) would
        // draw the entire first-person 3D scene over the requested capture camera.
        if is_ui && !is_3d && !hide_ui {
            ui_camera = Some((entity, camera.order, camera.clear_color));
        } else {
            deactivated.push(entity);
        }
    }
    for &entity in &deactivated {
        if let Some(mut camera) = world.get_mut::<Camera>(entity) {
            camera.is_active = false;
        }
    }
    if let Some((entity, _, _)) = ui_camera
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
        despawn_on_restore,
        deactivated,
        ui_camera,
    });
}

/// The `Screenshot` for this session's capture surface: the offscreen target when one exists
/// (headless — every camera renders into it), else the primary window. Shared by plain,
/// `debug_view` and wireframe captures (the deferred runners once `expect`ed an offscreen
/// target and panicked in windowed hosts).
pub(crate) fn capture_screenshot(world: &World) -> Screenshot {
    // The offscreen target, or the capture curtain's image while it is up (`curtain`).
    super::curtain::capture_image(world)
        .map(|image| Screenshot(bevy::camera::RenderTarget::Image(image)))
        .unwrap_or_else(Screenshot::primary_window)
}

/// The camera whose draw order was raised for a camera-targeted capture, and what to put back.
/// Written by `screenshot_start_method`, consumed by [`restore_camera_order`].
#[derive(Resource)]
pub(crate) struct CameraCaptureRestore {
    entity: Entity,
    original_order: isize,
    original_clear: ClearColorConfig,
    /// Temporary `view` camera spawned by `screenshot`: despawn instead of restoring.
    despawn_on_restore: bool,
    /// Cameras on the same target switched off for the capture, switched back on afterwards.
    deactivated: Vec<Entity>,
    /// The UI camera raised above the capture camera, with its original order and clear config.
    ui_camera: Option<(Entity, isize, ClearColorConfig)>,
}

/// The draw order a camera-targeted capture raises its camera to (the UI camera goes one
/// above).
pub(crate) const CAPTURE_CAMERA_ORDER: isize = 900_000;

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
#[derive(Resource, Default)]
pub(crate) struct LastCaptureParams {
    pub(crate) path: PathBuf,
    pub(crate) crop: Option<[u32; 4]>,
    pub(crate) max_dimension: Option<u32>,
    /// Collect marks in `record_capture` when this capture actually spawns (review_0005 E12).
    pub(crate) wants_marks: bool,
    pub(crate) marks_camera: Option<Entity>,
    /// Boxes to draw on the served view (`marks: true`), in capture pixels.
    pub(crate) marks: Vec<Mark>,
    /// The poll's `marks` table.
    pub(crate) marks_table: Option<serde_json::Value>,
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
        if restore.despawn_on_restore {
            commands.entity(restore.entity).despawn();
        } else if let Ok(mut camera) = cameras.get_mut(restore.entity) {
            camera.order = restore.original_order;
            camera.clear_color = restore.original_clear;
        }
        for &entity in &restore.deactivated {
            if let Ok(mut camera) = cameras.get_mut(entity) {
                camera.is_active = true;
            }
        }
        if let Some((entity, order, clear)) = restore.ui_camera
            && let Ok(mut camera) = cameras.get_mut(entity)
        {
            camera.order = order;
            camera.clear_color = clear;
        }
        commands.remove_resource::<CameraCaptureRestore>();
    }
}

/// Undoes what `screenshot_start_method` set up before a deferred start that failed (its
/// checks ran first, so this is defensive): the camera capture and the in-flight marker.
#[cfg(any(feature = "render_debug", physics_view))]
pub(crate) fn abort_request(world: &mut World) {
    undo_camera_capture(world);
    world.remove_resource::<CaptureInFlight>();
}

/// [`restore_camera_order`]'s work from `&mut World`, for a capture that will never complete.
pub(crate) fn undo_camera_capture(world: &mut World) {
    let Some(restore) = world.remove_resource::<CameraCaptureRestore>() else {
        return;
    };
    if restore.despawn_on_restore {
        if let Ok(entity) = world.get_entity_mut(restore.entity) {
            entity.despawn();
        }
    } else if let Some(mut camera) = world.get_mut::<Camera>(restore.entity) {
        camera.order = restore.original_order;
        camera.clear_color = restore.original_clear;
    }
    for entity in restore.deactivated {
        if let Some(mut camera) = world.get_mut::<Camera>(entity) {
            camera.is_active = true;
        }
    }
    if let Some((entity, order, clear)) = restore.ui_camera
        && let Some(mut camera) = world.get_mut::<Camera>(entity)
    {
        camera.order = order;
        camera.clear_color = clear;
    }
}

/// `game/screenshot`'s served-view params, `(crop, max_dimension)` — see
/// [`ScreenshotParams::view`]. For the fuzz glue's staged captures.
#[cfg(feature = "fuzzing")]
pub(crate) fn parse_view_params(
    params: Option<&serde_json::Value>,
) -> Result<(Option<[u32; 4]>, Option<u32>), MethodError> {
    parse_params::<ScreenshotParams>(params.cloned()).map(|params| params.view())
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
    encode_marked_view(bytes, crop, max_dimension, &[])
}

/// [`encode_served_view`] plus set-of-marks boxes ([`draw_marks`]), drawn after the crop and
/// downscale so they stay crisp.
pub(crate) fn encode_marked_view(
    bytes: &[u8],
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
    marks: &[Mark],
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
    let cropped_width = cropped.width();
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
    let resized = if marks.is_empty() {
        resized
    } else {
        // The crop origin as actually applied (clamped like above).
        let origin = match crop {
            Some([x, y, _, _]) => [
                x.min(decoded.width().saturating_sub(1)) as f32,
                y.min(decoded.height().saturating_sub(1)) as f32,
            ],
            None => [0.0, 0.0],
        };
        let scale = resized.width() as f32 / cropped_width.max(1) as f32;
        let mut rgb = resized.to_rgb8();
        draw_marks(&mut rgb, marks, origin, scale);
        image::DynamicImage::ImageRgb8(rgb)
    };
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
/// registered as plain systems. Kept per `client` (see `PerClient`): the MCP server sends its
/// session's key, so one agent's poll never comes back `unchanged` for a view only another
/// agent saw; `{"refresh": true}` on the poll forces the image.
#[derive(Resource, Default)]
pub struct LastServedCapture(pub(crate) PerClient<Option<u64>>);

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
pub(crate) fn screenshot_get_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    #[derive(serde::Deserialize)]
    struct ScreenshotGetParams {
        path: Option<PathBuf>,
        refresh: Option<bool>,
        client: Option<String>,
    }
    let params: ScreenshotGetParams = parse_params(params.0)?;
    let client = client_key(params.client.clone())?;
    let Some(dir) = screenshots_dir(world) else {
        return Err(MethodError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };
    let Some(path) = capture_to_serve(world, &dir, params.path)? else {
        return Ok(json!({"ready": false}));
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(json!({"ready": false, "path": path.display().to_string()}));
    };
    // The frame the capture shows ([`CaptureRecords`]); else the sidecar an earlier poll (or
    // process) wrote; else — a capture this process never took and nobody polled — the live
    // world, with `frame: null` to say so.
    let record = world
        .get_resource::<CaptureRecords>()
        .and_then(|records| records.get(&path))
        .cloned()
        .or_else(|| {
            std::fs::read(path.with_extension("json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        })
        .unwrap_or_else(|| {
            json!({
                "frame": null,
                "state": game_state_snapshot(world),
                "entities": screenshot_get_entities(world),
                "ui": sidecar_ui_table(world),
            })
        });
    // An ids capture: each row's pixels, counted once from the file (the encoder writes
    // the rows off the main thread; the record has the table), and a false-colour view.
    let ids_view = record["debug_view"] == "ids";
    let mut record = record;
    if ids_view
        && record["ids"]["unidentified_pixels"].is_null()
        && record["ids"].is_object()
        && let Some(ids) = ids_table_with_coverage(&record["ids"], &bytes)
    {
        record["ids"] = ids.clone();
        extend_capture_record(world, &path, "ids", ids);
    }
    let shown;
    let bytes: &[u8] = if ids_view {
        shown = crate::ids::false_colour_png(&bytes);
        shown.as_deref().unwrap_or(&bytes)
    } else {
        &bytes
    };
    let state = record["state"].clone();
    let entities = record["entities"].clone();

    // The request's crop/downscale, from [`LastCaptureParams`] — matched by path, so a stale
    // entry can't shape the wrong capture.
    let view: (
        Option<[u32; 4]>,
        Option<u32>,
        Vec<Mark>,
        Option<serde_json::Value>,
    ) = world
        .get_resource::<LastCaptureParams>()
        .filter(|last| last.path == path)
        .map(|last| {
            (
                last.crop,
                last.max_dimension,
                last.marks.clone(),
                last.marks_table.clone(),
            )
        })
        .unwrap_or_default();
    let (crop, max_dimension, marks, marks_table) = view;
    let (view_bytes, view_size) = served_view(bytes, crop, max_dimension, &marks);
    // Coordinate alignment (see [`screenshot_get_alignment`]): the file on disk is always the
    // full-resolution capture (tables map onto it 1:1); the served view may be a
    // cropped/downscaled rendering of it. Without this block a post-hoc annotator silently
    // draws at the wrong scale.
    let alignment = screenshot_get_alignment(world, bytes, view_size, crop, max_dimension);
    if !path.with_extension("json").exists() {
        write_sidecar(&path, &record, &alignment, marks_table.as_ref());
    }

    // Unchanged-view suppression: hash the bytes actually *served* (the view), not the file —
    // a crop or downscale of an unchanged frame is a different image the agent has not seen
    // (review_0001 A02). PNG bytes are a deterministic function of the pixels (same encoder,
    // same pixels → same bytes), so this hashes what the agent would look at.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&view_bytes, &mut hasher);
    let hash = std::hash::Hasher::finish(&hasher);
    let unchanged = params.refresh != Some(true)
        && world
            .get_resource::<LastServedCapture>()
            .and_then(|last| last.0.get(&client))
            .is_some_and(|last| *last == Some(hash));

    let mut response = json!({
        "ready": true,
        "path": path.display().to_string(),
        "frame": record["frame"],
        "debug_view": record["debug_view"],
        "state": state,
        "entities": entities,
        "alignment": alignment,
    });
    if ids_view {
        response["ids"] = record["ids"].clone();
    }
    if let Some(table) = marks_table {
        response["marks"] = table;
    }
    if unchanged {
        response["unchanged"] = json!(true);
        return Ok(response);
    }
    if let Some(mut last) = world.get_resource_mut::<LastServedCapture>() {
        *last.0.slot(&client) = Some(hash);
    }
    use base64::Engine as _;
    response["png_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(&view_bytes));
    Ok(response)
}

/// Which capture a poll serves: an explicit `path` (the one `game/screenshot` returned — the
/// MCP tool always passes it, so a poll can never be answered with the previous capture while
/// the new one is still encoding), else the most recent request's path, else (no request in
/// this process — e.g. a client polling after a restart) the newest file on disk. `None` when
/// there is nothing at all; a path that isn't on disk yet is the caller's `ready: false`.
fn capture_to_serve(
    world: &World,
    dir: &Path,
    requested: Option<PathBuf>,
) -> Result<Option<PathBuf>, MethodError> {
    let requested = requested.or_else(|| {
        world
            .get_resource::<LastCaptureParams>()
            .map(|last| last.path.clone())
    });
    match requested {
        Some(path) if path.parent() != Some(dir) => Err(invalid_params(format!(
            "path {} is not a capture in {}",
            path.display(),
            dir.display()
        ))),
        Some(path) => Ok(Some(path)),
        None => Ok(newest_screenshot(dir)),
    }
}

/// The agent's view of the capture file and its `[w, h]`: the crop/downscale applied at poll
/// time to the full-resolution file (which `save_encoded_to_disk` wrote unmodified). With
/// neither set, the file is served as-is — no decode/re-encode; an undecodable file is served
/// raw with an unknown size.
fn served_view(
    bytes: &[u8],
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
    marks: &[Mark],
) -> (Vec<u8>, Option<[u32; 2]>) {
    if crop.is_none() && max_dimension.is_none() && marks.is_empty() {
        return (bytes.to_vec(), png_dimensions(bytes));
    }
    let encoded = if marks.is_empty() {
        encode_served_view(bytes, crop, max_dimension)
    } else {
        encode_marked_view(bytes, crop, max_dimension, marks)
    };
    encoded
        .map(|(bytes, size)| (bytes, Some(size)))
        .unwrap_or_else(|| (bytes.to_vec(), None))
}

/// The sidecar's `ui` table: every visible UI row with a rect, compacted to what an anchor
/// needs (`game/annotate`'s `ui:` anchors resolve against it) — `{entity, rect, name?, text?,
/// role?}`. Read with the same snapshot `game/ui` uses, without its suppression bookkeeping.
pub(crate) fn sidecar_ui_table(world: &mut World) -> serde_json::Value {
    let dump = ui_dump_snapshot(world, &UiFilter::default());
    let rows: Vec<serde_json::Value> = dump["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["rect"].is_array())
        .map(|row| {
            let mut compact = json!({"entity": row["entity"], "rect": row["rect"]});
            for key in ["name", "text", "role"] {
                if !row[key].is_null() {
                    compact[key] = row[key].clone();
                }
            }
            compact
        })
        .collect();
    json!(rows)
}

/// Writes `<capture>.json` on the first poll that finds the capture, whether or not the view is
/// suppressed: the capture's frame record (`frame`, `debug_view`, `state`, `entities`, `ui` — see
/// [`CaptureRecords`]), `marks` and `alignment`, so it is a self-contained annotation source —
/// the per-frame tables and the encode geometry live only in the poll response otherwise, and
/// a post-hoc annotator (`game/annotate`'s anchors, a later session, a human) can't re-derive
/// them: `entities_on_screen` projects the *current* frame, not the captured one.
fn write_sidecar(
    path: &Path,
    frame_record: &serde_json::Value,
    alignment: &serde_json::Value,
    marks: Option<&serde_json::Value>,
) {
    let sidecar = path.with_extension("json");
    if sidecar.exists() {
        return;
    }
    let mut record = json!({
        "screenshot": path.display().to_string(),
        "frame": frame_record["frame"],
        "utc_ms": frame_record["utc_ms"],
        "utc": frame_record["utc"],
        "debug_view": frame_record["debug_view"],
        "state": frame_record["state"],
        "entities": frame_record["entities"],
        "ui": frame_record["ui"],
        "alignment": alignment,
    });
    if let Some(marks) = marks {
        record["marks"] = marks.clone();
    }
    if frame_record["ids"].is_object() {
        record["ids"] = frame_record["ids"].clone();
    }
    if frame_record["components"].is_object() {
        record["components"] = frame_record["components"].clone();
    }
    if frame_record["hierarchy"].is_object() {
        record["hierarchy"] = frame_record["hierarchy"].clone();
    }
    if let Ok(text) = serde_json::to_string_pretty(&record) {
        let _ = std::fs::write(&sidecar, text);
    }
}

/// An ids capture's table (`{rows, meshes}` from its frame record) with what each row covers in
/// the file `png` — `pixels` and `box`, a row nothing of shows as `null` (its index is kept by
/// its place) — and the `unidentified_pixels` count. `None` when `png` isn't a 16-bit ids file.
pub(crate) fn ids_table_with_coverage(
    ids: &serde_json::Value,
    png: &[u8],
) -> Option<serde_json::Value> {
    let rows = ids["rows"].as_array()?;
    let (values, [width, _]) = crate::ids::decode_png(png)?;
    let (coverage, unidentified) = crate::ids::coverage(&values, width, rows.len());
    let rows: Vec<serde_json::Value> = rows
        .iter()
        .zip(coverage)
        .map(|(row, covered)| {
            if covered.pixels == 0 {
                return serde_json::Value::Null;
            }
            let mut row = row.clone();
            row["pixels"] = json!(covered.pixels);
            row["box"] = json!(covered.rect);
            row
        })
        .collect();
    Some(json!({
        "encoding": "16-bit grey PNG: pixel value v is rows[v - 1]; 0 nothing drawn, 65535 \
                     drawn but not identified (a sprite, a gizmo, a custom pass)",
        "rows": rows,
        "meshes": ids["meshes"],
        "unidentified_pixels": unidentified,
    }))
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
pub(crate) fn screenshot_get_alignment(
    world: &mut World,
    bytes: &[u8],
    view_size: Option<[u32; 2]>,
    crop: Option<[u32; 4]>,
    max_dimension: Option<u32>,
) -> serde_json::Value {
    // Every capture is PNG (`save_encoded_to_disk`).
    let png_size = png_dimensions(bytes);
    let capture_size = world.get_resource::<CaptureTarget>().and_then(|target| {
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
