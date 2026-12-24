//! NVForever: the visibility loops over every object of the world, as one pass of one thread.
//!
//! Bevy walks all objects four times a frame, each time on the compute pool: the reset of
//! [`ViewVisibility`], the distance ranges, the test against each camera, and the search for what
//! has just been hidden. On a processor with few cores the threads take longer to wake than two of
//! the loops take, and the main thread, once it waits for the pool, may be handed the render
//! thread's queued work and come back a millisecond later.
//!
//! Here the reset and the search are plain loops over bytes, and the ranges and the cameras are
//! done together, object by object ([`NvfPass::run`]). What the cameras list, what is marked
//! visible, what is marked changed and the table of ranges are the same.

use super::*;
use bevy_math::Vec3A;
use std::time::Instant;

fn env_is(name: &str, value: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == value)
}

/// NVForever: switches the visibility loops to one pass of one thread, and says what they cost.
/// Without this resource, or with `on` false, the original systems run.
#[derive(Resource, Debug, Default)]
pub struct NvfVisibilityPass {
    /// Use the single pass.
    pub on: bool,
    /// Time the loops into `stats`, whichever are used.
    pub measure: bool,
    /// What they cost since somebody last took this.
    pub stats: NvfVisibilityStats,
    /// [`check_visibility_ranges`] did the cameras' part of this frame as well.
    done: bool,
}

/// NVForever: time spent in the visibility loops on the thread that runs the systems.
#[derive(Debug, Default)]
pub struct NvfVisibilityStats {
    /// Frames counted here.
    pub frames: u32,
    /// The reset of [`ViewVisibility`], in nanoseconds.
    pub reset_ns: u64,
    /// The distance ranges and the cameras.
    pub check_ns: u64,
    /// The search for what has just been hidden.
    pub hidden_ns: u64,
    /// The most that all of them took in one frame.
    pub worst_ns: u64,
    frame_ns: u64,
}

impl NvfVisibilityPass {
    /// On, unless `NVF_VISIBILITY_PASS=0`. `NVF_LESS_CPU_STATS=1` measures.
    pub fn from_env() -> Self {
        Self {
            on: !env_is("NVF_VISIBILITY_PASS", "0"),
            measure: env_is("NVF_LESS_CPU_STATS", "1"),
            ..Default::default()
        }
    }

    /// Takes back the mark that this frame's cameras are done.
    pub(super) fn take_done(&mut self) -> bool {
        core::mem::take(&mut self.done)
    }
}

/// The time now, if somebody measures.
pub(super) fn clock(pass: Option<&NvfVisibilityPass>) -> Option<Instant> {
    pass.filter(|pass| pass.measure).map(|_| Instant::now())
}

/// Adds the time since `started` to one part of the stats.
pub(super) fn add_time(
    pass: Option<&mut NvfVisibilityPass>,
    started: Option<Instant>,
    part: impl FnOnce(&mut NvfVisibilityStats) -> &mut u64,
) {
    if let (Some(pass), Some(started)) = (pass, started) {
        let ns = started.elapsed().as_nanos() as u64;
        *part(&mut pass.stats) += ns;
        pass.stats.frame_ns += ns;
    }
}

/// The last loop of a frame is done.
pub(super) fn end_frame(pass: Option<&mut NvfVisibilityPass>) {
    if let Some(stats) = pass.filter(|pass| pass.measure).map(|pass| &mut pass.stats) {
        stats.frames += 1;
        stats.worst_ns = stats.worst_ns.max(core::mem::take(&mut stats.frame_ns));
    }
}

/// [`reset_view_visibility`] on this thread: a loop over bytes, a table at a time. False if the
/// world does not keep them in tables.
pub(super) fn reset(query: &mut Query<&mut ViewVisibility, Without<NoCpuCulling>>) -> bool {
    let Ok(tables) = query.contiguous_iter_mut() else {
        return false;
    };
    for mut table in tables {
        for view_visibility in table.bypass_change_detection() {
            view_visibility.update();
        }
    }
    true
}

/// [`mark_newly_hidden_entities_invisible`] on this thread. Most frames hide a handful of
/// objects, so 64 of them at a time are asked whether there is one among them.
pub(super) fn hide(query: &mut Query<&mut ViewVisibility, Without<NoCpuCulling>>) -> bool {
    const TOGETHER: usize = 64;
    let Ok(tables) = query.contiguous_iter_mut() else {
        return false;
    };
    for mut table in tables {
        let this_run = table.this_run_tick();
        let rows = table.as_ref().len();
        for start in (0..rows).step_by(TOGETHER) {
            let end = (start + TOGETHER).min(rows);
            let any = table.as_ref()[start..end]
                .iter()
                .fold(false, |any, v| any | v.was_visible_now_hidden());
            if !any {
                continue;
            }
            for row in start..end {
                if table.as_ref()[row].was_visible_now_hidden() {
                    // What a write through `Mut` does, for this row alone.
                    table.bypass_change_detection()[row] = ViewVisibility::HIDDEN;
                    table.changed_ticks_slice_mut()[row] = this_run;
                    let _ = table
                        .changed_by_ticks_slice_mut()
                        .map(|by| by[row] = core::panic::Location::caller());
                }
            }
        }
    }
    true
}

/// What the single pass needs beside the parameters of [`check_visibility_ranges`].
#[derive(bevy_ecs::system::SystemParam)]
pub struct NvfPass<'w, 's> {
    pub(super) state: Option<ResMut<'w, NvfVisibilityPass>>,
    views: Query<
        'w,
        's,
        (
            Entity,
            &'static mut VisibleEntities,
            &'static Frustum,
            Option<&'static RenderLayers>,
            &'static Camera,
            Has<NoCpuCulling>,
        ),
    >,
    objects: Query<
        'w,
        's,
        (
            Entity,
            &'static InheritedVisibility,
            &'static mut ViewVisibility,
            Option<&'static VisibilityClass>,
            Option<&'static RenderLayers>,
            Option<&'static Aabb>,
            Option<&'static Sphere>,
            &'static GlobalTransform,
            Has<NoFrustumCulling>,
            Option<&'static VisibilityRange>,
        ),
        Without<NoCpuCulling>,
    >,
    /// Objects with a range that `objects` leaves out.
    others: Query<
        'w,
        's,
        (Entity, &'static GlobalTransform, Option<&'static Aabb>, &'static VisibilityRange),
        (Without<NoCpuCulling>, Or<(Without<ViewVisibility>, Without<InheritedVisibility>)>),
    >,
    /// Every class but `Mesh3d` that was ever visible: each view keeps a list of it.
    classes: Local<'s, Vec<TypeId>>,
    scratch: Local<'s, Vec<Entity>>,
}

/// An active camera, resolved once for all objects.
struct View<'a> {
    frustum: &'a Frustum,
    layers: &'a RenderLayers,
    range_mask: u32,
    no_culling: bool,
    entities: Mut<'a, VisibleEntities>,
    /// The list of `Mesh3d` out of `entities`: nearly everything goes there.
    meshes: Vec<Entity>,
}

impl NvfPass<'_, '_> {
    pub(super) fn on(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.on)
    }

    /// The ranges and [`check_visibility_cpu_culling`] in one walk over the objects. `eyes` are
    /// the places the ranges are measured from, with the bits of the views there.
    pub(super) fn run(&mut self, ranges: &mut VisibleEntityRanges, eyes: &[(Vec3A, u32)]) {
        let mut views: SmallVec<[View; 4]> = SmallVec::new();
        for (view, mut entities, frustum, layers, camera, no_culling) in &mut self.views {
            if !camera.is_active {
                continue;
            }
            entities.clear_all();
            let meshes = core::mem::take(entities.get_mut(TypeId::of::<Mesh3d>()));
            views.push(View {
                frustum,
                layers: layers.unwrap_or_default(),
                range_mask: ranges.view_mask(view),
                no_culling,
                entities,
                meshes,
            });
        }

        for (entity, transform, aabb, range) in &self.others {
            let near = range_bits(eyes, transform, aabb, range);
            if near != 0 {
                ranges.set(entity, near);
            }
        }
        for (
            entity,
            inherited_visibility,
            mut view_visibility,
            class,
            layers,
            aabb,
            sphere,
            transform,
            no_frustum_culling,
            range,
        ) in &mut self.objects
        {
            // The table of ranges covers hidden objects too, and views that are not active.
            let near = range.map(|range| range_bits(eyes, transform, aabb, range));
            if let Some(near) = near
                && near != 0
            {
                ranges.set(entity, near);
            }
            if !inherited_visibility.get() || near == Some(0) {
                continue;
            }

            let layers = layers.unwrap_or_default();
            let mut visible = false;
            for view in &mut views {
                if near.is_some_and(|near| near & view.range_mask == 0)
                    || !view.layers.intersects(layers)
                {
                    continue;
                }
                if !no_frustum_culling && !view.no_culling {
                    if let Some(aabb) = aabb {
                        if !camera_accepts_box(view.frustum, aabb, transform) {
                            continue;
                        }
                    } else if let Some(sphere) = sphere
                        && !view.frustum.intersects_sphere(sphere, false)
                    {
                        continue;
                    }
                }
                visible = true;
                for &class in class.into_iter().flat_map(|class| class.iter()) {
                    if class == TypeId::of::<Mesh3d>() {
                        view.meshes.push(entity);
                    } else {
                        view.entities.push(entity, class);
                        if !self.classes.contains(&class) {
                            self.classes.push(class);
                        }
                    }
                }
            }
            if visible {
                view_visibility.set_visible();
            }
        }

        for mut view in views {
            *view.entities.get_mut(TypeId::of::<Mesh3d>()) = view.meshes;
            for &class in self.classes.iter() {
                view.entities.get_mut(class);
            }
            // The renderer compares each list with the last frame's, in order.
            for list in view.entities.entities.values_mut() {
                order_visible(list, &mut self.scratch);
            }
        }
        if let Some(state) = &mut self.state {
            state.done = true;
        }
    }
}

/// NVForever: skinned meshes whose joints stayed where they were keep their box
/// ([`update_skinned_mesh_bounds`]). Without this resource, or with `on` false, every box is
/// worked out and written every frame.
#[derive(Resource, Debug, Default)]
pub struct NvfStillSkins {
    /// Leave the still ones alone.
    pub on: bool,
    /// Time the system into `stats`, whichever way it works.
    pub measure: bool,
    /// What it did since somebody last took this.
    pub stats: NvfStillSkinsStats,
    /// Boxes worked out in the last frame.
    pub(super) last: u32,
}

/// NVForever: what [`NvfStillSkins`] saved.
#[derive(Debug, Default)]
pub struct NvfStillSkinsStats {
    /// Frames counted here.
    pub frames: u32,
    /// Skinned meshes, summed over the frames.
    pub skins: u64,
    /// Boxes worked out.
    pub worked_out: u64,
    /// Time of the whole system, in nanoseconds.
    pub ns: u64,
    /// The most it took in one frame.
    pub worst_ns: u64,
}

/// With more boxes than this to work out (as many as in the last frame, that is), the pool is
/// asked to help.
pub(super) const FEW_SKINS: u32 = 64;

impl NvfStillSkins {
    /// On, unless `NVF_STILL_SKINS=0`. `NVF_LESS_CPU_STATS=1` measures.
    pub fn from_env() -> Self {
        Self {
            on: !env_is("NVF_STILL_SKINS", "0"),
            measure: env_is("NVF_LESS_CPU_STATS", "1"),
            ..Default::default()
        }
    }
}

/// Whether a joint that has vertices moved since the last run. A joint that is missing counts, so
/// that the box is worked out, and left as it is, as before.
pub(super) fn joints_changed(
    mesh: &Mesh,
    skinned_mesh: &SkinnedMesh,
    joints: &Query<Ref<GlobalTransform>>,
) -> bool {
    mesh.skinned_mesh_bounds().is_some_and(|bounds| {
        bounds
            .aabb_index_to_joint_index
            .iter()
            .filter_map(|joint| skinned_mesh.joints.get(joint.0 as usize))
            .any(|&joint| joints.get(joint).map_or(true, |at| at.is_changed()))
    })
}
