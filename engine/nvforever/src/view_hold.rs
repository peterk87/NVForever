//! Photo mode's held view in co-op (docs/design/photo-mode.md, "Solo and co-op"): the
//! shaders' clock stands still for this player while the world's clock goes on.
//!
//! In co-op nothing pauses (the virtual clock drives the simulation and the network), so
//! the drawn picture is held instead: `nvf_play::photo_mode` holds the drawn places and
//! poses, the systems that only move the picture wait (`nvf_play::photo_mode::view_live`),
//! and here the time the shaders read (`globals.time`: water, grass and tree wind, fire)
//! is the time photo mode opened at, with no time passing, until it closes [design, #5226: a frozen snapshot you fly around in].
//!
//! Stacked on #5296 (the co-op pause, which adds `IN_MENU` and protocol version 156): merge after it.

use crate::extract_on_change;
use bevy::prelude::*;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use nvf_play::photo_mode::PhotoMode;
use std::time::Duration;

pub struct ViewHoldPlugin;

impl Plugin for ViewHoldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HeldShaderTime>().add_systems(Last, track);
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(Render, apply_held.in_set(RenderSystems::PrepareAssets));
            if extract_on_change::is_on() {
                render.add_systems(ExtractSchedule, extract_held::<true>);
            } else {
                render.add_systems(ExtractSchedule, extract_held::<false>);
            }
        }
    }
}

/// The clock the shaders are shown while the view is held: the time photo mode opened at,
/// no time passing.
#[derive(Resource, Default, Clone, Copy)]
struct HeldShaderTime(Option<Time>);

/// The held time, in the render world.
#[derive(Resource, Default, Clone, Copy)]
struct RenderHeldTime(Option<Time>);

/// The time to hold, from the frame the view is held to the frame it goes live.
fn track(photo: Option<Res<PhotoMode>>, time: Res<Time>, mut held: ResMut<HeldShaderTime>) {
    let on = photo.is_some_and(|p| p.holds_view());
    if on == held.0.is_some() {
        return;
    }
    held.0 = on.then(|| still(*time));
    if on {
        info!("view hold: the shaders' clock stands at {:.2} s", time.elapsed_secs());
    } else {
        info!("view hold: the shaders' clock runs again");
    }
}

/// `time` with no time passing: the same moment, a zero step.
fn still(mut time: Time) -> Time {
    time.advance_by(Duration::ZERO);
    time
}

/// `ON_CHANGE`: only when [`track`] wrote it (or never sent before), see extract_on_change.rs,
/// whose line for the stats is written here, once a frame.
fn extract_held<const ON_CHANGE: bool>(mut commands: Commands, held: Extract<Res<HeldShaderTime>>, sent: Option<Res<RenderHeldTime>>, mut stats: Local<Option<(std::time::Instant, u32)>>) {
    if ON_CHANGE && sent.is_some() && !held.is_changed() {
        extract_on_change::left_out();
    } else {
        commands.insert_resource(RenderHeldTime(held.0));
        extract_on_change::made();
    }
    extract_on_change::log_stats(&mut stats);
}

/// Before the globals buffer is written (`RenderSystems::PrepareResources`): the extracted
/// clock is replaced by the held one.
fn apply_held(held: Option<Res<RenderHeldTime>>, mut time: ResMut<Time>) {
    if let Some(t) = held.and_then(|h| h.0) {
        *time = t;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_clock_keeps_its_moment_and_passes_no_time() {
        let mut t = Time::<()>::default();
        t.advance_by(Duration::from_millis(1500));
        t.advance_by(Duration::from_millis(16));
        let s = still(t);
        assert_eq!(s.elapsed(), t.elapsed());
        assert_eq!(s.delta(), Duration::ZERO);
    }

    /// The held clock is in the render world in the frame it changes, and is not sent again.
    #[test]
    fn the_held_clock_is_sent_when_it_changes() {
        use crate::extract_on_change::test_worlds::{app, render_world};
        let mut app = app();
        app.init_resource::<HeldShaderTime>();
        app.sub_app_mut(RenderApp).add_systems(ExtractSchedule, extract_held::<true>);
        let sent = |app: &mut App| {
            let world = render_world(app);
            let held = world.resource::<RenderHeldTime>().0.map(|t| t.elapsed());
            (held, world.get_resource_change_ticks::<RenderHeldTime>().expect("sent").changed.get())
        };
        app.update();
        let (held, first) = sent(&mut app);
        assert_eq!(held, None, "sent in the first frame though nothing is held");
        app.update();
        assert_eq!(sent(&mut app), (None, first), "nothing changed: not sent again");
        let mut t = Time::<()>::default();
        t.advance_by(Duration::from_millis(1500));
        app.world_mut().resource_mut::<HeldShaderTime>().0 = Some(t);
        app.update();
        let (held, second) = sent(&mut app);
        assert_eq!(held, Some(t.elapsed()), "the frame it is held in");
        app.update();
        assert_eq!(sent(&mut app), (held, second));
        app.world_mut().resource_mut::<HeldShaderTime>().0 = None;
        app.update();
        assert_eq!(sent(&mut app).0, None, "the frame it is let go in");
    }
}
