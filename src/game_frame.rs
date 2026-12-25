//! The game's frame number: the frames in which the game ran, its virtual clock not paused.
//! `FrameCount` counts every app update — with the playtest overlay open (it pauses the game)
//! or the game paused by an agent, those go on at the window's rate and show nothing new, so
//! notes, captures, logs and `run.json` read numbers no frame of the game had. A step's frames
//! count (it runs the clock for them): Step advances the number by one.
//!
//! What still counts updates: the recording's timeline (replay goes by update), a capture's
//! wait for its file, and an agent's waits measured in frames.

use bevy::prelude::*;

/// The frame of the game this update is: how many updates have run with the game's clock
/// unpaused, this one included; while paused, the last such (what the screen shows). Counted
/// in `First`, after bevy's time update: a pause asked for in frame N takes effect in N+1.
///
/// A game that pauses its own virtual clock (a pause menu) stops it too.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GameFrame(pub u32);

pub(crate) fn install(app: &mut App) {
    // Ensure `FrameCount` advances on every app update even in minimal apps without
    // `DefaultPlugins`, so `game/time`'s `updates` counter (used by `wait_frames`,
    // `run.json`, and captures) is always present.
    if !app.is_plugin_added::<bevy::diagnostic::FrameCountPlugin>() {
        app.add_plugins(bevy::diagnostic::FrameCountPlugin);
    }
    app.init_resource::<GameFrame>()
        .add_systems(First, count_game_frames.after(bevy::time::TimeSystems));
}

/// One more for an update the game's clock runs in (each update, without a virtual clock).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn count_game_frames(time: Option<Res<Time<Virtual>>>, mut frame: ResMut<GameFrame>) {
    if time.is_none_or(|time| !time.is_paused()) {
        frame.0 = frame.0.wrapping_add(1);
    }
}

/// The game's frame now (0 before the first).
pub(crate) fn now(world: &World) -> u32 {
    world.get_resource::<GameFrame>().map_or(0, |frame| frame.0)
}
