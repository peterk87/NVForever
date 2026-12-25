//! What the visibility loops, the boxes of skinned meshes and the propagation of transforms cost
//! the main thread, and how much of it is saved: with `NVF_LESS_CPU_STATS=1`, three log lines
//! every few seconds. The work itself is in the vendored bevy_camera (`visibility/nvf_pass.rs`)
//! and bevy_transform (`systems.rs`), see engine/vendor/README.md. Each has a switch, and the
//! lines are logged with it off too, to compare:
//!
//! - `NVF_VISIBILITY_PASS=0`: Bevy's four loops over all objects, each on the compute pool.
//! - `NVF_STILL_SKINS=0`: the box of every skinned mesh is worked out every frame.
//! - `NVF_DIRTY_CHILDREN=0`: one moving child has all children of its parent visited.

use bevy::camera::visibility::{NvfStillSkins, NvfStillSkinsStats, NvfVisibilityPass, NvfVisibilityStats};
use bevy::prelude::*;
use bevy::transform::systems::{NvfDirtyChildren, NvfDirtyChildrenStats};

/// Seconds between two lines.
const EVERY: f32 = 5.0;

pub struct VisibilityCostPlugin;

impl Plugin for VisibilityCostPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1") {
            app.add_systems(Last, log);
        }
    }
}

fn log(
    time: Res<Time<Real>>,
    mut since: Local<f32>,
    pass: Option<ResMut<NvfVisibilityPass>>,
    skins: Option<ResMut<NvfStillSkins>>,
    children: Option<ResMut<NvfDirtyChildren>>,
) {
    *since += time.delta_secs();
    if *since < EVERY {
        return;
    }
    *since = 0.0;
    let lines = [
        pass.and_then(|mut p| pass_line(p.on, &std::mem::take(&mut p.stats))),
        skins.and_then(|mut s| skins_line(s.on, &std::mem::take(&mut s.stats))),
        children.and_then(|mut c| children_line(c.on, &std::mem::take(&mut c.stats))),
    ];
    for line in lines.into_iter().flatten() {
        info!("{line}");
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

fn us(ns: u64, frames: u32) -> f64 {
    ns as f64 / 1000.0 / f64::from(frames)
}

fn pass_line(on: bool, s: &NvfVisibilityStats) -> Option<String> {
    (s.frames > 0).then(|| {
        format!(
            "less cpu, visibility pass: {}, {} frames: reset {:.1} us, ranges and cameras {:.1} us, newly hidden {:.1} us, worst frame {:.0} us; of {:.0} objects a frame {:.0} tested one by one, {:.0} answered sixteen at a time",
            on_off(on),
            s.frames,
            us(s.reset_ns, s.frames),
            us(s.check_ns, s.frames),
            us(s.hidden_ns, s.frames),
            us(s.worst_ns, 1),
            s.objects as f64 / f64::from(s.frames),
            s.tested as f64 / f64::from(s.frames),
            s.spared as f64 / f64::from(s.frames),
        )
    })
}

fn skins_line(on: bool, s: &NvfStillSkinsStats) -> Option<String> {
    (s.frames > 0).then(|| {
        format!(
            "less cpu, still skins: {}, {:.1} of {:.1} boxes worked out a frame, {:.1} us, worst frame {:.0} us",
            on_off(on),
            s.worked_out as f64 / f64::from(s.frames),
            s.skins as f64 / f64::from(s.frames),
            us(s.ns, s.frames),
            us(s.worst_ns, 1),
        )
    })
}

fn children_line(on: bool, s: &NvfDirtyChildrenStats) -> Option<String> {
    use std::sync::atomic::Ordering::Relaxed;
    (s.frames > 0).then(|| {
        // Children are counted only where the lists are kept.
        let counts = on.then(|| {
            format!(
                ", {:.0} children visited and {:.0} passed by a frame, {} of {} frames without the lists",
                s.visited.load(Relaxed) as f64 / f64::from(s.frames),
                s.passed_by.load(Relaxed) as f64 / f64::from(s.frames),
                s.whole,
                s.frames,
            )
        });
        format!(
            "less cpu, dirty children: {}{}, mark {:.1} us, propagate {:.1} us, worst frame {:.0} us",
            on_off(on),
            counts.unwrap_or_default(),
            us(s.mark_ns, s.frames),
            us(s.propagate_ns, s.frames),
            us(s.worst_ns, 1),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game's own plugins: the lines count what the systems did, and there is no line before
    /// a frame was measured.
    #[test]
    fn the_lines_say_what_was_done() {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), TransformPlugin));
        app.world_mut().resource_mut::<NvfDirtyChildren>().measure = true;
        let cell = app.world_mut().spawn(Transform::default()).id();
        let children: Vec<_> = (0..100).map(|_| app.world_mut().spawn((Transform::default(), ChildOf(cell))).id()).collect();
        app.update();
        app.world_mut().resource_mut::<NvfDirtyChildren>().stats = default();
        app.world_mut().get_mut::<Transform>(children[3]).unwrap().translation.x = 1.0;
        app.update();
        let line = children_line(true, &app.world().resource::<NvfDirtyChildren>().stats).unwrap();
        let counts = "less cpu, dirty children: on, 1 children visited and 99 passed by a frame, 0 of 1 frames without the lists, mark ";
        assert!(line.starts_with(counts), "{line}");
        assert_eq!(children_line(true, &default()), None);
        assert_eq!(pass_line(true, &default()), None);
        assert_eq!(skins_line(true, &default()), None);
    }
}
