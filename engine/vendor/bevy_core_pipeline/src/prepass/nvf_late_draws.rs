//! NVForever: with occlusion culling, the meshes that came into view this frame are drawn by
//! the main pass alone, without the late prepass.
//!
//! Upstream's culling has two phases. The early prepass draws what last frame's depth did not
//! hide; the GPU tests the rest again with that prepass's depth; the *late* prepass draws what
//! the second test let through. The CPU cannot know what that will be, so it records every
//! batch set of the prepass a second time, mostly for draws of no instances, and that is
//! nearly all the culling costs the CPU. The main pass draws the early and the late meshes
//! together (`build_indirect_params.wesl`), so with the usual depth test and depth writes it
//! needs no prepass of the late ones: they are only not in the prepass's depth, which is
//! copied for the effects that read it, for the one frame.
//!
//! A main pass that tests for the prepass's very depth would lose them, so the materials ask
//! [`nvf_main_pass_draws_late`] before they do. The late prepass stays
//! ([`NvfLateDrawsItem::in_main_pass`]) in multisampled views (there the prepass writes the
//! soft edges of cut-outs, which the main pass then only tests for), in views that also want
//! normals, motion vectors or the deferred buffer from the prepass, and in the frame of a cut
//! ([`nvf_is_cut`]), when much of the view can be late.

use super::{DeferredPrepass, DepthPrepass, MotionVectorPrepass, NormalPrepass, PreviousViewData};
use bevy_ecs::prelude::*;
use bevy_ecs::query::QueryData;
use bevy_math::Mat4;
use bevy_render::view::{ExtractedView, Msaa};
use core::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

/// Lets the main pass draw the late meshes in the views that allow it. Call before the first
/// pipeline is made: [`nvf_main_pass_draws_late`] is part of the materials' depth test.
pub fn nvf_set_main_pass_draws_late(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Whether the main pass of a view with `samples` samples may meet meshes its prepass did not
/// draw; `depth_only`: the view's prepass writes depth and nothing else.
pub fn nvf_main_pass_draws_late(samples: u32, depth_only: bool) -> bool {
    ON.load(Ordering::Relaxed) && samples == 1 && depth_only
}

/// What decides about a view's late prepass.
#[derive(QueryData)]
pub struct NvfLateDraws {
    msaa: Option<&'static Msaa>,
    depth: Has<DepthPrepass>,
    normal: Has<NormalPrepass>,
    motion: Has<MotionVectorPrepass>,
    deferred: Has<DeferredPrepass>,
    previous: Option<&'static PreviousViewData>,
}

impl NvfLateDrawsItem<'_, '_> {
    /// Whether this frame's late meshes are left to the main pass of `view`.
    pub fn in_main_pass(&self, view: &ExtractedView) -> bool {
        let samples = self.msaa.map_or(1, Msaa::samples);
        let depth_only = self.depth && !self.normal && !self.motion && !self.deferred;
        nvf_main_pass_draws_late(samples, depth_only)
            && self.previous.is_some_and(|previous| {
                let view_from_world = view.world_from_view.to_matrix().inverse();
                !nvf_is_cut(&previous.view_from_world, &view_from_world)
            })
    }
}

/// How far a view moves in a frame before it counts as another view, in world units.
const CUT_DISTANCE: f32 = 256.0;

/// The cosine of how far it turns (15 degrees).
const CUT_TURN: f32 = 0.965_925_8;

/// Whether the view jumped between two frames (a door, a teleport, a cut to another speaker),
/// so that last frame's depth says little about what it sees now.
pub fn nvf_is_cut(before: &Mat4, now: &Mat4) -> bool {
    // The translation of world-from-view is the eye, the rows of view-from-world its axes.
    let eye = |m: &Mat4| m.inverse().w_axis.truncate();
    let moved = eye(before).distance_squared(eye(now)) > CUT_DISTANCE * CUT_DISTANCE;
    let turned = |row: usize| {
        before.row(row).truncate().normalize_or_zero().dot(now.row(row).truncate().normalize_or_zero())
            < CUT_TURN
    };
    moved || turned(1) || turned(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::{Quat, Vec3};

    fn view(at: Vec3, yaw: f32, pitch: f32) -> Mat4 {
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(yaw.to_radians()) * Quat::from_rotation_x(pitch.to_radians()),
            at,
        )
        .inverse()
    }

    #[test]
    fn a_step_or_a_look_round_is_no_cut_a_door_is() {
        let far = Vec3::new(-73_000.0, 8_200.0, 1_900.0);
        let was = view(far, 40.0, -10.0);
        assert!(!nvf_is_cut(&was, &was));
        assert!(!nvf_is_cut(&was, &view(far + Vec3::X * 40.0, 46.0, -14.0)));
        assert!(nvf_is_cut(&was, &view(far + Vec3::Z * 300.0, 40.0, -10.0)), "moved");
        assert!(nvf_is_cut(&was, &view(far, 60.0, -10.0)), "turned");
        assert!(nvf_is_cut(&was, &view(far, 40.0, 10.0)), "looked up");
        assert!(nvf_is_cut(&was, &view(far, 220.0, -10.0)), "turned round");
    }
}
