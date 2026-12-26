//! The read-only game tools: `game/state`, `game/client_info`, `game/plan_check`,
//! `game/cameras`, `game/entities_on_screen`, and the default-scene-camera rule.

use super::*;

/// `game/state` — the host-registered snapshot (see [`crate::StateSnapshotFn`]); without a
/// hook, the harness's default one ([`default_state_snapshot`]: `State<T>` values and the
/// game's reflected resources). Params are ignored.
pub(crate) fn game_state_method(
    _params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    Ok(game_state_snapshot(world))
}

/// The `game/state` payload as a plain JSON value. Shared by the `game/state` method and
/// [`screenshot_get_method`], which fuses it into every capture response (and writes it to a
/// `.json` sidecar next to the PNG, together with the capture's `entities` projection table)
/// — a screenshot arrives with its ground-truth state
/// attached, so the agent never has to OCR the HUD or correlate "which call came after which
/// action". Snapshot is taken at *poll* time, i.e. a few hundred ms after the capture started;
/// that is the state the agent wants anyway (the world as it is right after its action), and
/// the capture→poll gap is bounded by the poll loop (~100ms granularity).
pub(crate) fn game_state_snapshot(world: &mut World) -> serde_json::Value {
    let hook = world
        .get_resource::<McpHarnessConfig>()
        .and_then(|config| config.state_snapshot.clone());
    match hook {
        Some(hook) => hook(world),
        None => default_state_snapshot(world),
    }
}

/// `game/client_info` — reports this harness's launch configuration (mode flags + surface
/// ports). Call first on a fresh session: it tells you whether screenshots exist at all,
/// where captures land, and which port each surface is on.
pub(crate) fn client_info_method(
    _params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let Some(config) = world.get_resource::<McpHarnessConfig>() else {
        return Err(MethodError::internal(
            "McpHarnessConfig resource missing (was BevyMcpHarnessPlugin built?)",
        ));
    };
    let rendering = !config.no_render
        && world
            .get_resource::<crate::RenderAvailable>()
            .is_none_or(|available| available.0);
    let mut payload = json!({
        "harness": "bevy_mcp_harness",
        "harness_version": crate::HARNESS_VERSION,
        "app_name": config.resolved_app_name(),
        "role": config.role,
        "ports": config.ports,
        // The game's crate, version and commit, as this run's `run.json` records them.
        "game_build": world
            .get_resource::<crate::run::RunRecord>()
            .map_or(serde_json::Value::Null, |run| run.build().clone()),
        "no_render": config.no_render,
        "mcp_port": config.mcp_port,
        "mcp_listener": config.mcp_listener,
        "run_dir": world
            .get_resource::<crate::run::RunPaths>()
            .map(|paths| paths.dir.display().to_string()),
        "screenshots_dir": crate::brp::screenshots_dir(world).map(|dir| dir.display().to_string()),
        "screenshots_available": rendering,
        "rendering": rendering,
        "render_on_demand": world.contains_resource::<OnDemandRenderActive>(),
        "render_frames_drawn": render_frames_drawn(world),
        "target_size": world
            .get_resource::<CaptureTarget>()
            .and_then(|target| {
                world
                    .get_resource::<Assets<Image>>()
                    .and_then(|images| images.get(&target.0))
                    .map(|image| vec![image.size().x, image.size().y])
            }),
    });
    // The host's game-specific mode flags (vr, headless_render, …), merged under one key so
    // they can't collide with the generic fields.
    if let Some(host) = config.client_info_host.clone() {
        payload["host"] = host(world);
    }
    Ok(payload)
}

/// `{prefix}/plan_check` — pre-flight check for a sequence of intended calls. Params:
/// `{"calls": ["{prefix}/trigger", {"method": "{prefix}/input", "params": {...}}, …]}` — each
/// entry is a bare method name or an object with `method` + optional `params`. For every call
/// the response reports `ok: true`, or `ok: false` with the `reason` the call would fail with
/// (unknown method; declared precondition unmet). Methods without a declared precondition
/// report `ok: true` with `"precondition": "none"` — `plan_check` can only vouch for what the
/// host declared; the method's own checks remain the source of truth.
pub(crate) fn plan_check_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let PlanCheckParams { calls } = parse_params(params.0)?;

    let methods = world.resource::<crate::dispatch::HarnessMethods>();
    let preconditions = world.resource::<GamePreconditions>();

    let mut results = Vec::new();
    let mut all_ok = true;
    for call in calls {
        let (name, intended_params) = match call {
            serde_json::Value::String(name) => (name, None),
            obj @ serde_json::Value::Object(_) => (
                obj.get("method")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                obj.get("params").cloned(),
            ),
            other => {
                all_ok = false;
                results.push(json!({
                    "call": other, "ok": false,
                    "reason": "call entries must be strings or {method, params} objects",
                }));
                continue;
            }
        };

        let mut entry = json!({ "call": name });
        if !methods.0.contains_key(&name) {
            all_ok = false;
            entry["ok"] = json!(false);
            entry["reason"] = json!(format!(
                "unknown method (registered: {:?})",
                methods.names()
            ));
        } else if let Some(precondition) = preconditions.0.get(&name).cloned() {
            match precondition(world, intended_params.as_ref()) {
                Ok(()) => {
                    entry["ok"] = json!(true);
                }
                Err(reason) => {
                    all_ok = false;
                    entry["ok"] = json!(false);
                    entry["reason"] = json!(reason);
                }
            }
        } else {
            entry["ok"] = json!(true);
            entry["precondition"] = json!("none");
        }
        results.push(entry);
    }

    Ok(json!({ "all_ok": all_ok, "calls": results }))
}

/// `game/plan_check` params: the intended calls. Entries stay raw JSON — a malformed entry is
/// reported in its own result row, not as a failed request.
#[derive(serde::Deserialize)]
struct PlanCheckParams {
    calls: Vec<serde_json::Value>,
}

/// `game/cameras` — lists every camera: entity id (usable as `game/screenshot`'s `camera`
/// param), world position, look angles, name, order, and whether it's active. In headless
/// mode this is how an agent finds a named camera to aim and render from.
///
/// Position and angles come from the `GlobalTransform`: a first-person camera is usually a
/// child of the player body, and its local `Transform` (eye height, no yaw) put it at the
/// origin looking down -Z whatever the player did (observed on `examples/lab_fps.rs`).
/// `parent` names that case: its `Transform` is the local value.
pub(crate) fn cameras_method(
    _params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    let mut cameras = world.query::<(
        Entity,
        &bevy::camera::Camera,
        Option<&GlobalTransform>,
        Option<&Name>,
        Option<&ChildOf>,
    )>();
    let mut rows = Vec::new();
    for (entity, camera, transform, name, parent) in cameras.iter(world) {
        let transform = transform.copied().unwrap_or_default();
        let (forward, position) = (*transform.forward(), transform.translation());
        let yaw = forward.z.atan2(forward.x);
        let pitch = forward.y.clamp(-1.0, 1.0).asin();
        let mut row = json!({
            "entity": entity,
            "position": [position.x, position.y, position.z],
            "forward": [forward.x, forward.y, forward.z],
            "yaw": yaw, "pitch": pitch,
            "order": camera.order,
            "active": camera.is_active,
        });
        if let Some(name) = name {
            row["name"] = json!(name.as_str());
        }
        if let Some(parent) = parent {
            row["parent"] = json!(parent.parent());
        }
        rows.push(row);
    }
    Ok(json!({ "cameras": rows }))
}

/// Computes screenspace projections for all visible `Aabb` entities, relative to the given
/// camera. Returns a list of `{entity, name, center, bounding_box, depth}` entries sorted by
/// view depth (distance along the camera's forward axis; nearest first), suitable for embedding in a screenshot response or a standalone
/// `entities_on_screen` method.
///
/// The 2D bounding box is computed by projecting all 8 corners of the world-space AABB
/// through the camera and taking the min/max. Entities behind the camera or with
/// `InheritedVisibility = false` are excluded.
pub(crate) fn entities_on_screen_data(
    world: &mut World,
    camera_entity: Entity,
) -> MethodResult<Vec<serde_json::Value>> {
    let camera = world
        .get::<Camera>(camera_entity)
        .ok_or_else(|| MethodError::internal("camera entity has no Camera component"))?
        .clone();
    let camera_transform = *world
        .get::<GlobalTransform>(camera_entity)
        .ok_or_else(|| MethodError::internal("camera entity has no GlobalTransform"))?;
    // `world_to_viewport` answers in *logical* pixels; the screenshot, `game/ui` rects and
    // `game/mouse move_to` are physical. Scale so the tables share one space (they differ on
    // a HiDPI window; offscreen image targets have scale factor 1).
    let scale = camera.target_scaling_factor().unwrap_or(1.0);
    let to_physical = |position: Vec2| position * scale;

    let mut query = world.query_filtered::<(
        Entity,
        &bevy::camera::primitives::Aabb,
        &GlobalTransform,
        Option<&Name>,
        Option<&InheritedVisibility>,
        Option<&ViewVisibility>,
    ), ()>();

    let mut entries: Vec<(f32, serde_json::Value)> = Vec::new();
    for (entity, aabb, global_transform, name, inherited_vis, view_vis) in query.iter(world) {
        if inherited_vis.is_some_and(|vis| !vis.get()) {
            continue;
        }
        if view_vis.is_some_and(|vis| !vis.get()) {
            continue;
        }

        // Project the AABB center to screenspace. The `Aabb` is in the entity's LOCAL
        // space — transform it to world space via the entity's GlobalTransform first.
        let world_center = global_transform.transform_point(Vec3::from(aabb.center));
        let Ok(center_2d) = camera
            .world_to_viewport(&camera_transform, world_center)
            .map(to_physical)
        else {
            continue;
        };

        // Project all 8 AABB corners to compute the 2D bounding box. Each corner is
        // transformed from local space to world space via the entity's GlobalTransform
        // (so rotated entities get correctly-projected corners).
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        let mut any_in_front = false;
        for sx in [0.0, 1.0] {
            for sy in [0.0, 1.0] {
                for sz in [0.0, 1.0] {
                    let local_corner = Vec3::new(
                        aabb.center.x + aabb.half_extents.x * (sx * 2.0 - 1.0),
                        aabb.center.y + aabb.half_extents.y * (sy * 2.0 - 1.0),
                        aabb.center.z + aabb.half_extents.z * (sz * 2.0 - 1.0),
                    );
                    let world_corner = global_transform.transform_point(local_corner);
                    if let Ok(pos) = camera
                        .world_to_viewport(&camera_transform, world_corner)
                        .map(to_physical)
                    {
                        any_in_front = true;
                        min_x = min_x.min(pos.x);
                        min_y = min_y.min(pos.y);
                        max_x = max_x.max(pos.x);
                        max_y = max_y.max(pos.y);
                    }
                }
            }
        }
        if !any_in_front {
            continue;
        }

        // Depth: the AABB's WORLD-space center along the camera's view axis — what the depth
        // buffer orders by. (The local `aabb.center` would report the origin's depth for any
        // entity whose mesh is centered on it.) Euclidean distance ordered a 2D scene by how
        // far each sprite sat from the screen center, which says nothing about what draws on
        // top; view depth orders sprites by z, nearest (drawn on top) first.
        let distance =
            (world_center - camera_transform.translation()).dot(*camera_transform.forward());

        let mut entry = json!({
            "entity": entity,
            "center": [
                center_2d.x.round() as i32,
                center_2d.y.round() as i32,
            ],
            "bounding_box": [
                min_x.round() as i32,
                min_y.round() as i32,
                (max_x - min_x).round() as i32,
                (max_y - min_y).round() as i32,
            ],
            // `+ 0.0` turns a rounded `-0.0` into `0.0`.
            "depth": (distance * 100.0).round() / 100.0 + 0.0,
        });
        if let Some(name) = name {
            entry["name"] = json!(name.to_string());
        }
        entries.push((distance, entry));
    }

    entries.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    Ok(entries.into_iter().map(|(_, entry)| entry).collect())
}

/// `{prefix}/entities_on_screen` — projects all visible `Aabb` entities through the capture
/// camera into screenspace rects, sorted by depth (nearest first), plus the camera's
/// `viewport`. Lets the agent correlate pixels on a screenshot to entity ids without OCR.
pub(crate) fn entities_on_screen_method(
    params: In<Option<serde_json::Value>>,
    world: &mut World,
) -> MethodResult {
    #[derive(serde::Deserialize)]
    struct EntitiesOnScreenParams {
        camera: Option<EntityParam>,
    }
    let params: EntitiesOnScreenParams = parse_params(params.0)?;
    let camera_entity = match params.camera {
        Some(EntityParam(entity)) => entity,
        None => default_scene_camera(world).ok_or_else(|| {
            MethodError::internal(
                "no active scene camera renders to the capture target (pass `camera`; \
                 cameras lists them)",
            )
        })?,
    };

    let entities = entities_on_screen_data(world, camera_entity)?;
    // The camera's physical viewport `[x, y, w, h]`: its center is where a first-person view
    // aims (`aim_at` steers the target there).
    let viewport = world
        .get::<Camera>(camera_entity)
        .and_then(Camera::physical_viewport_rect)
        .map(|rect| json!([rect.min.x, rect.min.y, rect.width(), rect.height()]));
    Ok(json!({
        "camera_entity": camera_entity,
        "viewport": viewport,
        "entities": entities,
    }))
}

/// The camera the agent "sees the scene through", used wherever a request names no camera
/// (`entities_on_screen`, the screenshot `entities` table, `debug_view` captures) — one rule,
/// so the tables of one frame can't disagree (review_0001 A04):
///
/// - only active cameras rendering to the capture surface (the offscreen target when one
///   exists, else the primary window);
/// - never the harness's own `HeadlessUiCameraBootstrap` (it draws UI last, so "highest
///   order" alone picks it, and projecting the scene through it is meaningless);
/// - a `Camera3d` beats a 2D camera (a 3D game's UI overlay is usually a 2D camera drawn on
///   top), then the highest order wins (the camera drawn last is the one on top).
pub(crate) fn default_scene_camera(world: &mut World) -> Option<Entity> {
    // The capture curtain's image is the capture surface while it is up.
    let capture = super::curtain::capture_image(world).map(|image| image.handle.id());
    let mut query = world.query_filtered::<(
        Entity,
        &Camera,
        &RenderTarget,
        Has<Camera3d>,
    ), Without<crate::HeadlessUiCameraBootstrap>>();
    query
        .iter(world)
        .filter(|(_, camera, target, _)| {
            camera.is_active
                && match (capture, target) {
                    (Some(id), RenderTarget::Image(image)) => image.handle.id() == id,
                    (None, RenderTarget::Window(WindowRef::Primary)) => true,
                    _ => false,
                }
        })
        .max_by_key(|(_, camera, _, is_3d)| (*is_3d, camera.order))
        .map(|(entity, ..)| entity)
}
