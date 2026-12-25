//! The capture curtain, an accessibility option (`McpHarnessConfig::capture_blackout`, the
//! overlay's toggle): in a window, the debug views (ids' flat colours, depth, normals,
//! wireframe, the collider view) are drawn on screen for the frames a capture takes, a flash
//! of saturated colour that can be uncomfortable or unsafe for a person with photosensitive
//! epilepsy. With the curtain the screen goes black instead.
//!
//! The window is the capture's surface, so it can't simply be painted black. For a capture of
//! any view but the plain one, every camera drawing to the primary window is moved to an
//! offscreen image of the window's physical size and scale factor ([`raise`]), and the
//! capture is taken from that image ([`capture_image`], which `capture_screenshot` and
//! `default_scene_camera` read); a black camera of the harness's own draws the window. On the
//! request's frame no camera targets the window yet (the black camera has no computed target
//! until the next `PostUpdate`), and bevy's `prepare_windows` then skips the window — it shows
//! its last frame, never garbage. Lowered [`GRACE_FRAMES`] frames after the last capture
//! finished ([`lower_when_idle`], `Last`), so the overlay's run of views (plain, ids, depth,
//! …) is one stretch of black, not black and game frames alternating.
//!
//! Only in a window: offscreen games already render into an image nobody watches. The plain
//! view changes nothing on screen, so it raises no curtain (it is taken from the image while
//! one is up). The agent's pointer stays on the window (`input.rs` reads `CaptureTarget`, not
//! the curtain).

use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::ui::IsDefaultUiCamera;
use bevy::window::{PrimaryWindow, WindowRef};

use super::CaptureInFlight;
use crate::headless::{CaptureTarget, HarnessCaptureCamera};

/// Frames without a capture in flight before the curtain is lowered: the overlay asks for its
/// next view a frame or two after the last one completes.
pub(crate) const GRACE_FRAMES: u32 = 8;

/// Whether captures black out the window (`McpHarnessConfig::capture_blackout`; the overlay
/// toggles it).
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct CaptureBlackout(pub bool);

/// The curtain while it is up: the image the game draws into, the black camera, and what to
/// put back.
#[derive(Resource)]
pub(crate) struct Curtain {
    /// The cameras' target, scale factor included: a screenshot takes over the output of the
    /// cameras whose target *equals* its own, and `ImageRenderTarget`'s equality compares the
    /// scale factor — captured at 1.0 while the cameras drew at the window's, the capture was
    /// its own empty texture, all black.
    target: ImageRenderTarget,
    camera: Entity,
    /// Cameras moved off the window, with their target there.
    moved: Vec<(Entity, RenderTarget)>,
    /// A camera given `IsDefaultUiCamera`, so the UI stays on the game's camera (bevy_ui would
    /// otherwise pick the black camera, the only one left on the window).
    ui_marker: Option<Entity>,
    idle: u32,
}

/// The image the curtain keeps between raises (a new one each time would be a new texture to
/// prepare), with the size it was made for.
#[derive(Resource)]
struct CurtainImage(Handle<Image>, UVec2);

/// The image captures are taken from, as the cameras target it: the offscreen target, else
/// the curtain's while it is up.
pub(crate) fn capture_image(world: &World) -> Option<ImageRenderTarget> {
    world
        .get_resource::<CaptureTarget>()
        .map(|target| target.0.clone().into())
        .or_else(|| world.get_resource::<Curtain>().map(|c| c.target.clone()))
}

fn on_window(target: &RenderTarget, primary: Option<Entity>) -> bool {
    match target {
        RenderTarget::Window(WindowRef::Primary) => true,
        RenderTarget::Window(WindowRef::Entity(window)) => Some(*window) == primary,
        _ => false,
    }
}

/// Raises the curtain for a capture of `view` when the option is on, the game is in a window
/// and `view` isn't the plain one; an up curtain is kept up.
pub(crate) fn raise_for(world: &mut World, view: &str) {
    if let Some(mut curtain) = world.get_resource_mut::<Curtain>() {
        curtain.idle = 0;
        return;
    }
    let wanted = view != "plain"
        && world.get_resource::<CaptureBlackout>().is_some_and(|b| b.0)
        && !world.contains_resource::<CaptureTarget>();
    if wanted {
        raise(world);
    }
}

fn raise(world: &mut World) {
    let Some((primary, window)) = world
        .query_filtered::<(Entity, &Window), With<PrimaryWindow>>()
        .iter(world)
        .next()
        .map(|(entity, window)| (entity, window.clone()))
    else {
        return;
    };
    let size = UVec2::new(
        window.resolution.physical_width().max(1),
        window.resolution.physical_height().max(1),
    );
    let image = match world.get_resource::<CurtainImage>() {
        Some(kept) if kept.1 == size => kept.0.clone(),
        _ => {
            let Some(mut images) = world.get_resource_mut::<Assets<Image>>() else {
                return;
            };
            // The window surface's format (bevy's on every desktop backend): the game's
            // pipelines are already specialized for it.
            let mut image =
                Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
            // The screenshot readback copies from it.
            image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
            let handle = images.add(image);
            world.insert_resource(CurtainImage(handle.clone(), size));
            handle
        }
    };
    // The UI stays where bevy_ui draws it now.
    let marked = world
        .query_filtered::<(), (With<Camera>, With<IsDefaultUiCamera>)>()
        .iter(world)
        .next()
        .is_some();
    let ui_marker = if marked {
        None
    } else {
        world
            .query::<(Entity, &Camera, &RenderTarget)>()
            .iter(world)
            .filter(|(_, _, target)| on_window(target, Some(primary)))
            .max_by_key(|(entity, camera, _)| (camera.order, *entity))
            .map(|(entity, ..)| entity)
    };
    if let Some(entity) = ui_marker {
        world.entity_mut(entity).insert(IsDefaultUiCamera);
    }
    let moved: Vec<(Entity, RenderTarget)> = world
        .query_filtered::<(Entity, &RenderTarget), (With<Camera>, Without<HarnessCaptureCamera>)>()
        .iter(world)
        .filter(|(_, target)| on_window(target, Some(primary)))
        .map(|(entity, target)| (entity, target.clone()))
        .collect();
    let to_image_target = ImageRenderTarget {
        handle: image,
        scale_factor: window.scale_factor(),
    };
    let to_image = RenderTarget::Image(to_image_target.clone());
    for (entity, _) in &moved {
        let mut camera = world.entity_mut(*entity);
        camera.insert(to_image.clone());
        // `camera_system` recomputes `target_info` for a changed projection (as
        // `headless::retarget_cameras_to_offscreen` does).
        if let Some(mut projection) = camera.get_mut::<Projection>() {
            projection.set_changed();
        }
    }
    let camera = world
        .spawn((
            Name::new("harness capture curtain"),
            Camera2d,
            Camera {
                order: isize::MIN / 2,
                clear_color: ClearColorConfig::Custom(Color::BLACK),
                ..default()
            },
            RenderTarget::Window(WindowRef::Entity(primary)),
            // Nothing is drawn on this layer: no sprite, no gizmo.
            bevy::camera::visibility::RenderLayers::layer(31),
            HarnessCaptureCamera,
        ))
        .id();
    world.insert_resource(Curtain {
        target: to_image_target,
        camera,
        moved,
        ui_marker,
        idle: 0,
    });
}

/// Puts the cameras back on the window and takes the black camera away.
fn lower(world: &mut World) {
    let Some(curtain) = world.remove_resource::<Curtain>() else {
        return;
    };
    for (entity, target) in curtain.moved {
        if let Ok(mut camera) = world.get_entity_mut(entity) {
            camera.insert(target);
            if let Some(mut projection) = camera.get_mut::<Projection>() {
                projection.set_changed();
            }
        }
    }
    if let Some(entity) = curtain.ui_marker
        && let Ok(mut camera) = world.get_entity_mut(entity)
    {
        camera.remove::<IsDefaultUiCamera>();
    }
    if let Ok(camera) = world.get_entity_mut(curtain.camera) {
        camera.despawn();
    }
}

/// `Last`: lowers the curtain once no capture has been in flight for [`GRACE_FRAMES`]. Also
/// expires a stalled [`CaptureInFlight`] past [`super::MAX_IN_FLIGHT_FRAMES`] so the window
/// cannot stay blacked out forever if a capture never completes (review_0005 E12).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn lower_when_idle(world: &mut World) {
    if super::expire_stale_in_flight(world) {
        // Stale capture cleared; let the grace countdown run and restore the window.
    }
    let busy = world.contains_resource::<CaptureInFlight>();
    let Some(mut curtain) = world.get_resource_mut::<Curtain>() else {
        return;
    };
    if busy {
        curtain.idle = 0;
        return;
    }
    curtain.idle += 1;
    if curtain.idle >= GRACE_FRAMES {
        lower(world);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the option on, a debug-view capture in a window moves the window's cameras to the
    /// curtain's image (at the window's size and scale), puts a black camera on the window and
    /// keeps the UI on the game's camera; it is all put back once captures stop.
    #[test]
    fn the_curtain_moves_the_cameras_off_the_window_and_back() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let mut window = Window::default();
        window.resolution.set_physical_resolution(800, 600);
        window.resolution.set_scale_factor_override(Some(2.0));
        world.spawn((window, PrimaryWindow));
        let game = world
            .spawn((Camera::default(), RenderTarget::Window(WindowRef::Primary)))
            .id();
        raise_for(&mut world, "ids");
        assert!(world.get_resource::<Curtain>().is_none(), "off by default");
        world.insert_resource(CaptureBlackout(true));
        raise_for(&mut world, "plain");
        assert!(
            world.get_resource::<Curtain>().is_none(),
            "the plain view changes nothing"
        );
        raise_for(&mut world, "depth");
        let image = capture_image(&world).expect("captured from the curtain's image");
        // The capture's target equals the cameras', scale factor included, or the screenshot
        // reads a texture of its own that no camera draws into.
        assert!(matches!(
            world.get::<RenderTarget>(game).unwrap(),
            RenderTarget::Image(target) if *target == image
        ));
        assert_eq!(image.scale_factor, 2.0);
        assert_eq!(
            world
                .resource::<Assets<Image>>()
                .get(&image.handle)
                .unwrap()
                .size(),
            UVec2::new(800, 600)
        );
        assert!(
            world.get::<IsDefaultUiCamera>(game).is_some(),
            "the UI stays"
        );
        let black = world.resource::<Curtain>().camera;
        assert!(matches!(
            world.get::<Camera>(black).unwrap().clear_color,
            ClearColorConfig::Custom(color) if color == Color::BLACK
        ));
        for _ in 0..GRACE_FRAMES {
            lower_when_idle(&mut world);
        }
        assert!(world.get_resource::<Curtain>().is_none());
        assert!(matches!(
            world.get::<RenderTarget>(game).unwrap(),
            RenderTarget::Window(WindowRef::Primary)
        ));
        assert!(world.get::<IsDefaultUiCamera>(game).is_none());
        assert!(world.get_entity(black).is_err(), "the black camera is gone");
        assert!(capture_image(&world).is_none(), "the window again");
    }
}
