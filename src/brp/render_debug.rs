//! Render-debug screenshot support — the `debug_view` parameter on `game/screenshot`: the
//! bevy_dev_tools F1 overlay (depth / normals / motion vectors / deferred buffers) applied
//! to the capture camera for one capture, then restored. Requires the `render_debug` cargo
//! feature — `bevy_dev_tools` pulls the render-pipeline crates, so it is not part of the
//! minimal-bevy default graph.
//!
//! Why deferred: the overlay and its prepass pipelines compile on first use — a capture
//! spawned in the same frame as the overlay insert races the compile and comes back as a
//! normal render (observed). So the request lands in [`PendingDebugView`], and a runner
//! system waits [`WARMUP_FRAMES`] before inserting the overlay and spawning the capture; by
//! then the pipelines are warm and the capture shows the debug view. The restore observer
//! runs on capture-complete (pipelines stay warm by then, so restoring immediately is safe).

use super::*;
use bevy_dev_tools::render_debug::{RenderDebugMode, RenderDebugOverlay};

/// Frames between applying the overlay and spawning the capture — enough for the overlay
/// and prepass pipelines to compile and produce their first pass.
pub(crate) const WARMUP_FRAMES: u32 = 5;

/// The most frames a deferred capture waits for pending pipeline compiles (5 s at 60 fps —
/// inside the MCP `screenshot` tool's 9 s poll budget). Past it the capture is taken anyway,
/// with a warning.
pub(crate) const MAX_WARMUP_FRAMES: u32 = 300;

/// Render-world pipelines still compiling (`PipelineCache::waiting_pipelines`), mirrored into
/// the main world every frame by [`mirror_pending_pipelines`]. A fixed warm-up alone was not
/// enough: the first `normals` capture of a mesh scene — a `NormalPrepass` newly added to
/// the camera, so every mesh's prepass pipeline compiles — came back black after
/// [`WARMUP_FRAMES`] (observed on the example's scene); a retry was correct.
#[derive(Resource, Clone, Default)]
pub(crate) struct PendingPipelines(std::sync::Arc<std::sync::atomic::AtomicUsize>);

/// Installs the [`PendingPipelines`] mirror when the app has a render sub-app. Call from
/// `Plugin::finish` (the render app exists by then). Without it the runners fall back to the
/// fixed warm-up.
pub(crate) fn mirror_pending_pipelines(app: &mut App) {
    use bevy::render::{Render, RenderApp, render_resource::PipelineCache};
    let pending = PendingPipelines::default();
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app.insert_resource(pending.clone()).add_systems(
        Render,
        |cache: Res<PipelineCache>, pending: Res<PendingPipelines>| {
            let waiting = cache.waiting_pipelines().count();
            pending.0.store(waiting, std::sync::atomic::Ordering::Relaxed);
        },
    );
    app.insert_resource(pending);
}

/// Whether a deferred capture `frames` frames into its warm-up should wait longer: always
/// before [`WARMUP_FRAMES`] (the render app must extract the view and queue its pipelines
/// first), then while pipelines are still compiling, up to [`MAX_WARMUP_FRAMES`].
fn keep_warming_up(world: &World, frames: u32, what: &str) -> bool {
    if frames < WARMUP_FRAMES {
        return true;
    }
    let compiling = world
        .get_resource::<PendingPipelines>()
        .map_or(0, |pending| pending.0.load(std::sync::atomic::Ordering::Relaxed));
    if compiling == 0 {
        return false;
    }
    if frames < MAX_WARMUP_FRAMES {
        return true;
    }
    warn!("{what} capture: {compiling} pipelines still compiling after {frames} frames; capturing anyway");
    false
}

/// Valid `debug_view` names → modes. `depth_pyramid` additionally needs
/// `OcclusionCulling` on the camera to produce meaningful data.
pub(crate) fn parse_mode(name: &str) -> Result<RenderDebugMode, BrpError> {
    Ok(match name {
        "depth" => RenderDebugMode::Depth,
        "normals" => RenderDebugMode::Normal,
        "motion_vectors" => RenderDebugMode::MotionVectors,
        "deferred" => RenderDebugMode::Deferred,
        "deferred_base_color" => RenderDebugMode::DeferredBaseColor,
        "deferred_emissive" => RenderDebugMode::DeferredEmissive,
        "deferred_metallic_roughness" => RenderDebugMode::DeferredMetallicRoughness,
        "depth_pyramid" => RenderDebugMode::DepthPyramid { mip_level: 0 },
        other => {
            return Err(invalid_params(format!(
                "unknown debug_view {other:?} (expected depth | normals | motion_vectors | \
                 deferred | deferred_base_color | deferred_emissive | \
                 deferred_metallic_roughness | depth_pyramid)"
            )));
        }
    })
}

/// The prepass markers the overlay's data source needs for `mode` (matching
/// bevy_dev_tools' own F1 support rules: `Depth` reads the depth prepass or the deferred
/// gbuffer, `Normal` the normal prepass or the gbuffer, `MotionVectors` the motion-vector
/// prepass, the deferred modes the deferred prepass).
pub(crate) fn required_prepasses(mode: &RenderDebugMode) -> &'static [&'static str] {
    match mode {
        RenderDebugMode::Depth => &["DepthPrepass"],
        RenderDebugMode::Normal => &["NormalPrepass"],
        RenderDebugMode::MotionVectors => &["MotionVectorPrepass"],
        RenderDebugMode::Deferred
        | RenderDebugMode::DeferredBaseColor
        | RenderDebugMode::DeferredEmissive
        | RenderDebugMode::DeferredMetallicRoughness => &["DeferredPrepass"],
        RenderDebugMode::DepthPyramid { .. } => &["DepthPrepass"],
    }
}

/// The capture camera for a debug view: the explicitly requested camera, else
/// [`default_scene_camera`] — the same camera the `entities` table projects through.
pub(crate) fn resolve_camera(
    world: &mut World,
    explicit: Option<Entity>,
) -> Result<Entity, BrpError> {
    if let Some(camera) = explicit {
        return Ok(camera);
    }
    default_scene_camera(world).ok_or_else(|| {
        BrpError::internal(
            "no active scene camera renders to the capture target (use game/cameras to \
             list cameras and pass `camera`)",
        )
    })
}

/// Starts a deferred overlay capture of `camera` (default: [`default_scene_camera`]) into
/// `path`: [`runner`] applies the overlay, waits [`WARMUP_FRAMES`] and spawns the capture.
pub(crate) fn begin_overlay_capture(
    world: &mut World,
    mode: RenderDebugMode,
    camera: Option<Entity>,
    path: PathBuf,
) -> Result<(), BrpError> {
    use bevy::core_pipeline::prepass::{
        DeferredPrepass, DepthPrepass, MotionVectorPrepass, NormalPrepass,
    };
    let camera = resolve_camera(world, camera)?;
    let has = |name: &str| match name {
        "DepthPrepass" => world.get::<DepthPrepass>(camera).is_some(),
        "NormalPrepass" => world.get::<NormalPrepass>(camera).is_some(),
        "MotionVectorPrepass" => world.get::<MotionVectorPrepass>(camera).is_some(),
        "DeferredPrepass" => world.get::<DeferredPrepass>(camera).is_some(),
        _ => false,
    };
    let missing_prepasses =
        required_prepasses(&mode).iter().copied().filter(|name| !has(name)).collect();
    let previous_overlay = world.get::<RenderDebugOverlay>(camera).cloned();
    world.insert_resource(PendingDebugView {
        camera,
        mode,
        previous_overlay,
        missing_prepasses,
        capture: Some(EncodedCapture { path }),
        frames_since_apply: 0,
        overlay_applied: false,
    });
    Ok(())
}

/// Starts a deferred wireframe capture into `path`: turns on the global `WireframeConfig` now
/// (remembering the host's), and [`wireframe_runner`] spawns the capture after warm-up.
pub(crate) fn begin_wireframe_capture(world: &mut World, path: PathBuf) {
    use bevy::pbr::wireframe::WireframeConfig;
    let previous_config = world.get_resource::<WireframeConfig>().cloned();
    world.insert_resource(WireframeConfig {
        global: true,
        default_color: Color::srgb(0.0, 1.0, 0.5),
        ..Default::default()
    });
    world.insert_resource(PendingWireframeCapture { path, previous_config, frames_since_apply: 0 });
}

/// A deferred debug-view capture: the overlay is applied and the screenshot entity
/// spawned [`WARMUP_FRAMES`] frames after the request (see the module docs).
#[derive(Resource)]
pub(crate) struct PendingDebugView {
    pub camera: Entity,
    pub mode: RenderDebugMode,
    pub previous_overlay: Option<RenderDebugOverlay>,
    pub missing_prepasses: Vec<&'static str>,
    pub capture: Option<EncodedCapture>,
    pub frames_since_apply: u32,
    /// Set to `true` once the runner has applied the overlay + prepasses; the counter
    /// then counts frames until the capture spawns (giving the render app time to
    /// extract and run the overlay pass).
    pub overlay_applied: bool,
}

/// The saved capture request, taken out of [`PendingDebugView`] when the warm-up is done.
#[derive(Clone)]
pub(crate) struct EncodedCapture {
    pub path: PathBuf,
}

/// The camera state to restore after a debug-view capture: prepass markers the harness
/// inserted, and the camera's previous overlay (if any).
#[derive(Resource)]
pub(crate) struct RenderDebugRestore {
    pub entity: Entity,
    pub previous_overlay: Option<RenderDebugOverlay>,
    pub depth: bool,
    pub normal: bool,
    pub motion: bool,
    pub deferred: bool,
}

/// Runs every `Update`: applies the pending overlay on the first call, then spawns the
/// capture a few frames later (once the overlay has been extracted and rendered); with
/// no pending capture, nothing happens.
// `drop(pending)` releases the `Mut` borrow early (the field clones above end the
// resource-guard lifetime so later `world` calls compile) — `PendingDebugView` itself
// doesn't implement `Drop`, which clippy flags; the drop is deliberate borrow scoping.
#[allow(clippy::drop_non_drop)]
pub(crate) fn runner(world: &mut World) {
    let Some(mut pending) = world.get_resource_mut::<PendingDebugView>() else {
        return;
    };
    if !pending.overlay_applied {
        // Phase 1: apply the overlay + prepasses. The render app extracts them on the
        // NEXT frame's render pass — so the capture can't spawn yet.
        pending.overlay_applied = true;
        pending.frames_since_apply = 0;
        let camera = pending.camera;
        let mode = pending.mode;
        let missing = pending.missing_prepasses.clone();
        drop(pending);
        {
            // The camera can be despawned between the request and this frame: drop the
            // capture (the poll times out with ready:false) instead of panicking the app.
            let Ok(mut entity) = world.get_entity_mut(camera) else {
                warn!("debug_view capture dropped: camera {camera} was despawned");
                world.remove_resource::<PendingDebugView>();
                undo_camera_capture(world);
                return;
            };
            entity.insert(RenderDebugOverlay {
                enabled: true,
                mode,
                opacity: 1.0,
            });
            use bevy::core_pipeline::prepass::{
                DepthPrepass, DeferredPrepass, MotionVectorPrepass, NormalPrepass,
            };
            for name in missing.iter().copied() {
                match name {
                    "DepthPrepass" => {
                        entity.insert(DepthPrepass);
                    }
                    "NormalPrepass" => {
                        entity.insert(NormalPrepass);
                    }
                    "MotionVectorPrepass" => {
                        entity.insert(MotionVectorPrepass);
                    }
                    "DeferredPrepass" => {
                        entity.insert(DeferredPrepass);
                    }
                    _ => {}
                }
            }
        }
        return;
    }
    // Phase 2: the overlay has been active for a few frames — the render app has
    // extracted it and the overlay/prepass pipelines are warm. Spawn the capture.
    pending.frames_since_apply += 1;
    let frames = pending.frames_since_apply;
    drop(pending);
    if keep_warming_up(world, frames, "debug_view") {
        return;
    }
    let mut pending = world.resource_mut::<PendingDebugView>();
    let Some(capture) = pending.capture.take() else {
        return;
    };
    let camera = pending.camera;
    let previous_overlay = pending.previous_overlay.clone();
    let missing = pending.missing_prepasses.clone();
    drop(pending);
    world.insert_resource(RenderDebugRestore {
        entity: camera,
        previous_overlay,
        depth: missing.contains(&"DepthPrepass"),
        normal: missing.contains(&"NormalPrepass"),
        motion: missing.contains(&"MotionVectorPrepass"),
        deferred: missing.contains(&"DeferredPrepass"),
    });
    world
        .spawn(capture_screenshot(world))
        .observe(save_encoded_to_disk(capture.path))
        .observe(restore_render_debug)
        .observe(restore_camera_order);
    world.remove_resource::<PendingDebugView>();
}

/// Restores the capture camera after a debug-view capture. Runs on `ScreenshotCaptured`
/// — the image is already transferred to the event, so removing the overlay here cannot
/// affect the saved file. The overlay/prepass pipelines are warm by capture time (the
/// capture was deferred past their warm-up), so restoring immediately is safe.
pub(crate) fn restore_render_debug(
    _captured: On<ScreenshotCaptured>,
    restore: Option<Res<RenderDebugRestore>>,
    mut commands: Commands,
) {
    let Some(restore) = restore else {
        return;
    };
    let mut entity = commands.entity(restore.entity);
    if restore.depth {
        entity.remove::<bevy::core_pipeline::prepass::DepthPrepass>();
    }
    if restore.normal {
        entity.remove::<bevy::core_pipeline::prepass::NormalPrepass>();
    }
    if restore.motion {
        entity.remove::<bevy::core_pipeline::prepass::MotionVectorPrepass>();
    }
    if restore.deferred {
        entity.remove::<bevy::core_pipeline::prepass::DeferredPrepass>();
    }
    match &restore.previous_overlay {
        Some(previous) => entity.insert(previous.clone()),
        None => entity.remove::<RenderDebugOverlay>(),
    };
    commands.remove_resource::<RenderDebugRestore>();
}

/// A deferred wireframe capture: `WireframeConfig { global: true }` is inserted at
/// request time (extracted to the render world on the next frame), and the screenshot
/// entity spawns [`WARMUP_FRAMES`] frames later (the wireframe pipeline compiles on
/// first use — same warm-up race as the overlay).
#[derive(Resource)]
pub(crate) struct PendingWireframeCapture {
    pub path: PathBuf,
    pub previous_config: Option<bevy::pbr::wireframe::WireframeConfig>,
    pub frames_since_apply: u32,
}

/// The wireframe config state to restore after a wireframe capture.
#[derive(Resource)]
pub(crate) struct WireframeRestore {
    pub previous_config: Option<bevy::pbr::wireframe::WireframeConfig>,
}

/// Runs every `Update`: spawns the capture after the wireframe pipeline has warmed up,
/// then restores the previous config.
// Same deliberate `Mut`-borrow release as `runner` (see its comment).
#[allow(clippy::drop_non_drop)]
pub(crate) fn wireframe_runner(world: &mut World) {
    let Some(mut pending) = world.get_resource_mut::<PendingWireframeCapture>() else {
        return;
    };
    pending.frames_since_apply += 1;
    let frames = pending.frames_since_apply;
    drop(pending);
    if keep_warming_up(world, frames, "wireframe") {
        return;
    }
    let pending = world.resource::<PendingWireframeCapture>();
    let (path, previous_config) = (pending.path.clone(), pending.previous_config.clone());

    world.insert_resource(WireframeRestore { previous_config });
    world
        .spawn(capture_screenshot(world))
        .observe(save_encoded_to_disk(path))
        .observe(wireframe_restore)
        .observe(restore_camera_order);
    world.remove_resource::<PendingWireframeCapture>();
}

/// Restores the previous `WireframeConfig` after a wireframe capture. The pipelines are
/// warm by capture time (the capture was deferred past their warm-up).
pub(crate) fn wireframe_restore(
    _captured: On<ScreenshotCaptured>,
    restore: Option<Res<WireframeRestore>>,
    mut commands: Commands,
) {
    let Some(restore) = restore else {
        return;
    };
    match &restore.previous_config {
        Some(previous) => {
            commands.insert_resource(previous.clone());
        }
        None => {
            commands.remove_resource::<bevy::pbr::wireframe::WireframeConfig>();
        }
    }
    commands.remove_resource::<WireframeRestore>();
}
