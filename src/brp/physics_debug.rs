//! The `physics` screenshot `debug_view` (`physics_debug` feature, or `physics_debug_f64` for an f64 avian3d game): one capture with Avian3D's
//! collider gizmos (each collider's shape, outlined) drawn over the scene, then the host's gizmo settings put back.
//!
//! **The host adds `avian3d::prelude::PhysicsDebugPlugin`; the harness never does.** Adding it
//! changes the game: the gizmo group starts enabled (players would see the collider gizmos), and the
//! plugin's `change_mesh_visibility` runs on its first frame with the config store "changed",
//! writing `Visibility::Inherited` on every rigid body — un-hiding any the game spawned hidden.
//! Without the plugin the view answers with the line to add (like `game/logs` without the log
//! layer). The plugin is matched by type, so the host's avian3d must be this crate's minor (0.8).
//!
//! **The toggle bypasses change detection.** avian re-applies mesh visibility whenever
//! `GizmoConfigStore` changes, so an ordinary `config_mut` for the capture (and again for the
//! restore) would overwrite the game's `Visibility` on every rigid body twice. bevy's gizmo
//! renderer extracts the store every frame regardless of change ticks, so a write through
//! `bypass_change_detection` is drawn all the same. (A host's `hide_meshes` is therefore not
//! applied for the capture: the colliders are drawn over the meshes, which is the point.)
//!
//! **Physics must be running.** Once enabled, avian's draw systems read `PhysicsLengthUnit`,
//! `ColliderTrees`, `SolverBodies` and `Time<Substeps>` (inserted by `PhysicsPlugins`); a
//! system whose resource is missing fails validation, which would panic the game — so a host
//! with the debug plugin but no physics gets an error naming what is missing instead.
//!
//! Deferred like the wireframe view: the gizmos are drawn from the next `PostUpdate` on and
//! the line pipelines compile on first use, so [`runner`] spawns the capture after
//! [`WARMUP_FRAMES`] and any pending compiles (see [`keep_warming_up`]).

use super::*;
use avian3d::debug_render::PhysicsGizmos;
use avian3d::dynamics::solver::solver_body::SolverBodies;
use avian3d::prelude::{PhysicsLengthUnit, Substeps};
use bevy::gizmos::config::GizmoConfigStore;

/// The collider colour when the host's `PhysicsGizmos` has none set (it then draws no
/// colliders at all): a green that stands out from most scenes.
pub(crate) const COLLIDER_COLOR: Color = Color::srgb(0.0, 1.0, 0.5);

/// The host's settings the capture changed: `GizmoConfig::enabled` and
/// `PhysicsGizmos::collider_color`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HostGizmos {
    pub enabled: bool,
    pub collider_color: Option<Color>,
}

/// A requested physics capture, waiting for the gizmos to be drawn and their pipelines to
/// compile.
#[derive(Resource)]
pub(crate) struct PendingPhysicsCapture {
    pub path: PathBuf,
    pub host: HostGizmos,
    pub frames_since_apply: u32,
}

/// What to put back when the capture completes.
#[derive(Resource)]
pub(crate) struct PhysicsRestore {
    pub host: HostGizmos,
}

/// Why this host can't draw the physics view, or `Ok`.
pub(crate) fn check_available(world: &World) -> Result<(), MethodError> {
    let has_group = world
        .get_resource::<GizmoConfigStore>()
        .is_some_and(|store| store.get_config::<PhysicsGizmos>().is_some());
    if !has_group {
        return Err(MethodError::internal(
            "debug_view \"physics\" draws the game's own avian3d debug renderer, and this game \
             doesn't add it: add `avian3d::prelude::PhysicsDebugPlugin` to the app (avian3d \
             0.8, the version bevy_mcp_harness is built with), and to keep the collider gizmos \
             hidden in normal play, disable its gizmo group at startup: \
             `store.config_mut::<PhysicsGizmos>().0.enabled = false`",
        ));
    }
    let missing: Vec<&str> = [
        (
            "PhysicsLengthUnit",
            world.contains_resource::<PhysicsLengthUnit>(),
        ),
        (
            "ColliderTrees",
            world.contains_resource::<avian3d::collider_tree::ColliderTrees>(),
        ),
        ("SolverBodies", world.contains_resource::<SolverBodies>()),
        (
            "Time<Substeps>",
            world.contains_resource::<Time<Substeps>>(),
        ),
    ]
    .into_iter()
    .filter_map(|(name, present)| (!present).then_some(name))
    .collect();
    if !missing.is_empty() {
        return Err(MethodError::internal(format!(
            "debug_view \"physics\": the game has avian3d's PhysicsDebugPlugin but no physics \
             running (missing {}; add `PhysicsPlugins`) — drawing would fail avian's own systems",
            missing.join(", ")
        )));
    }
    Ok(())
}

/// The host's current settings (`None` without the group).
fn host_gizmos(world: &World) -> Option<HostGizmos> {
    let (config, physics) = world
        .get_resource::<GizmoConfigStore>()?
        .get_config::<PhysicsGizmos>()?;
    Some(HostGizmos {
        enabled: config.enabled,
        collider_color: physics.collider_color,
    })
}

/// Writes `settings` into the store without marking it changed (module docs).
fn write_gizmos(world: &mut World, settings: HostGizmos) {
    let Some(mut store) = world.get_resource_mut::<GizmoConfigStore>() else {
        return;
    };
    if let Some((config, physics)) = store
        .bypass_change_detection()
        .get_config_mut::<PhysicsGizmos>()
    {
        config.enabled = settings.enabled;
        physics.collider_color = settings.collider_color;
    }
}

/// Starts a physics capture into `path`: checks the host can draw it, turns the gizmos on
/// (a collider colour only if the host set none) and leaves the capture to [`runner`].
pub(crate) fn begin_capture(world: &mut World, path: PathBuf) -> Result<(), MethodError> {
    check_available(world)?;
    // A capture still pending or not yet restored has already changed the settings: what to
    // put back is what it saved, not what is in the store now.
    let host = world
        .get_resource::<PendingPhysicsCapture>()
        .map(|pending| pending.host)
        .or_else(|| world.get_resource::<PhysicsRestore>().map(|r| r.host))
        .or_else(|| host_gizmos(world))
        .ok_or_else(|| MethodError::internal("the PhysicsGizmos group disappeared"))?;
    write_gizmos(
        world,
        HostGizmos {
            enabled: true,
            collider_color: host.collider_color.or(Some(COLLIDER_COLOR)),
        },
    );
    world.insert_resource(PendingPhysicsCapture {
        path,
        host,
        frames_since_apply: 0,
    });
    Ok(())
}

/// Runs every `Last`: spawns the capture once the gizmos have been drawn and their pipelines
/// compiled.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn runner(world: &mut World) {
    let Some(mut pending) = world.get_resource_mut::<PendingPhysicsCapture>() else {
        return;
    };
    pending.frames_since_apply += 1;
    let frames = pending.frames_since_apply;
    if keep_warming_up(world, frames, "physics") {
        return;
    }
    let Some(pending) = world.remove_resource::<PendingPhysicsCapture>() else {
        return;
    };
    world.insert_resource(PhysicsRestore { host: pending.host });
    spawn_capture(world, pending.path).observe(restore);
}

/// Puts the host's gizmo settings back once the capture is taken — unless another physics
/// capture was requested meanwhile (it carries the same saved settings and restores them).
pub(crate) fn restore(_captured: On<ScreenshotCaptured>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let Some(saved) = world.remove_resource::<PhysicsRestore>() else {
            return;
        };
        if !world.contains_resource::<PendingPhysicsCapture>() {
            write_gizmos(world, saved.host);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::gizmos::AppGizmoBuilder;

    fn world_with_group(enabled: bool) -> World {
        let mut app = App::new();
        app.init_resource::<GizmoConfigStore>();
        app.init_gizmo_group::<PhysicsGizmos>();
        let mut world = std::mem::take(app.world_mut());
        let mut store = world.resource_mut::<GizmoConfigStore>();
        let (config, physics) = store.config_mut::<PhysicsGizmos>();
        config.enabled = enabled;
        physics.collider_color = None;
        world
    }

    #[test]
    fn without_the_plugin_the_error_names_the_line_to_add() {
        let error = check_available(&World::new()).unwrap_err();
        assert!(
            error.message.contains("PhysicsDebugPlugin"),
            "{}",
            error.message
        );
        let error = check_available(&world_with_group(false)).unwrap_err();
        assert!(
            error.message.contains("PhysicsPlugins"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("PhysicsLengthUnit"),
            "{}",
            error.message
        );
    }

    #[test]
    fn the_toggle_writes_the_settings_without_marking_the_store_changed() {
        let mut world = world_with_group(false);
        world.clear_trackers();
        let before = world.resource_ref::<GizmoConfigStore>().last_changed();
        let mut on = host_gizmos(&world).unwrap();
        assert_eq!(
            on,
            HostGizmos {
                enabled: false,
                collider_color: None
            }
        );
        on = HostGizmos {
            enabled: true,
            collider_color: Some(COLLIDER_COLOR),
        };
        write_gizmos(&mut world, on);
        assert_eq!(host_gizmos(&world), Some(on));
        assert_eq!(
            world.resource_ref::<GizmoConfigStore>().last_changed(),
            before,
            "avian's change_mesh_visibility must not see the toggle"
        );
    }
}
