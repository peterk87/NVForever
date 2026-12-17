//! Specific distances from the camera in which entities are visible, also known
//! as *hierarchical levels of detail* or *HLOD*s.

use core::{
    hash::{Hash, Hasher},
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use bevy_app::{App, Plugin, PostUpdate};
use bevy_ecs::{
    component::Component,
    entity::{Entities, Entity, EntityHashMap},
    query::{Or, With, Without},
    reflect::ReflectComponent,
    resource::Resource,
    schedule::IntoScheduleConfigs as _,
    system::{Local, Query, ResMut},
};
use bevy_math::FloatOrd;
use bevy_reflect::Reflect;
use bevy_transform::components::GlobalTransform;
use bevy_utils::Parallel;

use super::{check_visibility_cpu_culling, VisibilitySystems};
use crate::{camera::Camera, primitives::Aabb, visibility::NoCpuCulling, ShadowLodOrigin};

/// A plugin that enables [`VisibilityRange`]s, which allow entities to be
/// hidden or shown based on distance to the camera.
pub struct VisibilityRangePlugin;

impl Plugin for VisibilityRangePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VisibleEntityRanges>().add_systems(
            PostUpdate,
            check_visibility_ranges
                .in_set(VisibilitySystems::CheckVisibility)
                .before(check_visibility_cpu_culling),
        );
    }
}

/// Specifies the range of distances that this entity must be from the camera in
/// order to be rendered.
///
/// This is also known as *hierarchical level of detail* or *HLOD*.
///
/// Use this component when you want to render a high-polygon mesh when the
/// camera is close and a lower-polygon mesh when the camera is far away. This
/// is a common technique for improving performance, because fine details are
/// hard to see in a mesh at a distance. To avoid an artifact known as *popping*
/// between levels, each level has a *margin*, within which the object
/// transitions gradually from invisible to visible using a dithering effect.
///
/// You can also use this feature to replace multiple meshes with a single mesh
/// when the camera is distant. This is the reason for the term "*hierarchical*
/// level of detail". Reducing the number of meshes can be useful for reducing
/// drawcall count. Note that you must place the [`VisibilityRange`] component
/// on each entity you want to be part of a LOD group, as [`VisibilityRange`]
/// isn't automatically propagated down to children.
///
/// A typical use of this feature might look like this:
///
/// | Entity                  | `start_margin` | `end_margin` |
/// |-------------------------|----------------|--------------|
/// | Root                    | N/A            | N/A          |
/// | ├─ High-poly mesh       | [0, 0)         | [20, 25)     |
/// | ├─ Low-poly mesh        | [20, 25)       | [70, 75)     |
/// | └─ Billboard *imposter* | [70, 75)       | [150, 160)   |
///
/// With this setup, the user will see a high-poly mesh when the camera is
/// closer than 20 units. As the camera zooms out, between 20 units to 25 units,
/// the high-poly mesh will gradually fade to a low-poly mesh. When the camera
/// is 70 to 75 units away, the low-poly mesh will fade to a single textured
/// quad. And between 150 and 160 units, the object fades away entirely. Note
/// that the `end_margin` of a higher LOD is always identical to the
/// `start_margin` of the next lower LOD; this is important for the crossfade
/// effect to function properly.
#[derive(Component, Clone, PartialEq, Default, Reflect)]
#[reflect(Component, PartialEq, Hash, Clone)]
pub struct VisibilityRange {
    /// The range of distances, in world units, between which this entity will
    /// smoothly fade into view as the camera zooms out.
    ///
    /// If the start and end of this range are identical, the transition will be
    /// abrupt, with no crossfading.
    ///
    /// `start_margin.end` must be less than or equal to `end_margin.start`.
    pub start_margin: Range<f32>,

    /// The range of distances, in world units, between which this entity will
    /// smoothly fade out of view as the camera zooms out.
    ///
    /// If the start and end of this range are identical, the transition will be
    /// abrupt, with no crossfading.
    ///
    /// `end_margin.start` must be greater than or equal to `start_margin.end`.
    pub end_margin: Range<f32>,

    /// If set to true, Bevy will use the center of the axis-aligned bounding
    /// box ([`Aabb`]) as the position of the mesh for the purposes of
    /// visibility range computation.
    ///
    /// Otherwise, if this field is set to false, Bevy will use the origin of
    /// the mesh as the mesh's position.
    ///
    /// Usually you will want to leave this set to false, because different LODs
    /// may have different AABBs, and smooth crossfades between LOD levels
    /// require that all LODs of a mesh be at *precisely* the same position. If
    /// you aren't using crossfading, however, and your meshes aren't centered
    /// around their origins, then this flag may be useful.
    pub use_aabb: bool,
}

impl Eq for VisibilityRange {}

impl Hash for VisibilityRange {
    fn hash<H>(&self, state: &mut H)
    where
        H: Hasher,
    {
        FloatOrd(self.start_margin.start).hash(state);
        FloatOrd(self.start_margin.end).hash(state);
        FloatOrd(self.end_margin.start).hash(state);
        FloatOrd(self.end_margin.end).hash(state);
    }
}

impl VisibilityRange {
    /// Creates a new *abrupt* visibility range, with no crossfade.
    ///
    /// There will be no crossfade; the object will immediately vanish if the
    /// camera is closer than `start` units or farther than `end` units from the
    /// model.
    ///
    /// The `start` value must be less than or equal to the `end` value.
    #[inline]
    pub fn abrupt(start: f32, end: f32) -> Self {
        Self {
            start_margin: start..start,
            end_margin: end..end,
            use_aabb: false,
        }
    }

    /// Returns true if both the start and end transitions for this range are
    /// abrupt: that is, there is no crossfading.
    #[inline]
    pub fn is_abrupt(&self) -> bool {
        self.start_margin.start == self.start_margin.end
            && self.end_margin.start == self.end_margin.end
    }

    /// Returns true if the object will be visible at all, given a camera
    /// `camera_distance` units away.
    ///
    /// Any amount of visibility, even with the heaviest dithering applied, is
    /// considered visible according to this check.
    #[inline]
    pub fn is_visible_at_all(&self, camera_distance: f32) -> bool {
        camera_distance >= self.start_margin.start && camera_distance < self.end_margin.end
    }

    /// Returns true if the object is completely invisible, given a camera
    /// `camera_distance` units away.
    ///
    /// This is equivalent to `!VisibilityRange::is_visible_at_all()`.
    #[inline]
    pub fn is_culled(&self, camera_distance: f32) -> bool {
        !self.is_visible_at_all(camera_distance)
    }
}

// NVForever keeps generation and visibility mask together in one 8-byte slot.
// Cap the dense allocation at 1 MiB. Unusually high indices use the original map.
const DENSE_LIMIT: usize = 1 << 17;

/// Stores which entities are in within the [`VisibilityRange`]s of views.
///
/// This doesn't store the results of frustum or occlusion culling; use
/// [`ViewVisibility`](`super::ViewVisibility`) for that. Thus entities in this list may not
/// actually be visible.
///
/// For efficiency, these tables only store entities that have
/// [`VisibilityRange`] components. Entities without such a component won't be
/// in these tables at all.
///
/// The table is indexed by entity and stores a 32-bit bitmask with one bit for
/// each camera, where a 0 bit corresponds to "out of range" and a 1 bit
/// corresponds to "in range". Hence it's limited to storing information for 32
/// views.
#[derive(Resource, Default)]
pub struct VisibleEntityRanges {
    /// Stores which bit index each view corresponds to.
    views: EntityHashMap<u8>,

    /// Indexed by entity index. High 32 bits are generation, low 32 bits are visibility.
    dense: Vec<AtomicU64>,

    /// Stores a bitmask in which each view has a single bit.
    ///
    /// A 0 bit for a view corresponds to "out of range"; a 1 bit corresponds to
    /// "in range".
    entities: EntityHashMap<u32>,
}

impl VisibleEntityRanges {
    /// Clears out the [`VisibleEntityRanges`] in preparation for a new frame.
    fn clear(&mut self) {
        self.views.clear();
        self.dense.clear();
        self.entities.clear();
    }

    /// Returns true if the entity is in range of the given camera.
    ///
    /// This only checks [`VisibilityRange`]s and doesn't perform any frustum or
    /// occlusion culling. Thus the entity might not *actually* be visible.
    ///
    /// The entity is assumed to have a [`VisibilityRange`] component. If the
    /// entity doesn't have that component, this method will return false.
    #[inline]
    pub fn entity_is_in_range_of_view(&self, entity: Entity, view: Entity) -> bool {
        self.entity_in_mask(entity, self.view_mask(view))
    }

    #[inline]
    pub(super) fn view_mask(&self, view: Entity) -> u32 {
        self.views.get(&view).map_or(0, |index| 1 << index)
    }

    #[inline]
    pub(super) fn entity_in_mask(&self, entity: Entity, mask: u32) -> bool {
        if let Some(slot) = self.dense.get(entity.index_u32() as usize) {
            let bits = slot.load(Ordering::Relaxed);
            (bits as u32 & mask) != 0 && (bits >> 32) as u32 == entity.generation().to_bits()
        } else {
            self.entities
                .get(&entity)
                .is_some_and(|bits| bits & mask != 0)
        }
    }
}

/// Checks all entities against all views in order to determine which entities
/// with [`VisibilityRange`]s are potentially visible.
///
/// This only checks distance from the camera and doesn't frustum or occlusion
/// cull.
pub fn check_visibility_ranges(
    mut visible_entity_ranges: ResMut<VisibleEntityRanges>,
    entities: &Entities,
    view_query: Query<(Entity, &GlobalTransform), Or<(With<Camera>, With<ShadowLodOrigin>)>>,
    mut par_local: Local<Parallel<Vec<(Entity, u32)>>>,
    entity_query: Query<
        (Entity, &GlobalTransform, Option<&Aabb>, &VisibilityRange),
        Without<NoCpuCulling>,
    >,
) {
    visible_entity_ranges.clear();

    // Early out if the visibility range feature isn't in use.
    if entity_query.is_empty() {
        return;
    }

    // Keep every original camera and shadow-origin bit, including inactive cameras.
    let mut views = vec![];
    for (view, view_transform) in view_query.iter().take(32) {
        let view_index = views.len() as u8;
        visible_entity_ranges.views.insert(view, view_index);
        views.push(view_transform.translation_vec3a());
    }
    if views.is_empty() {
        return;
    }

    // The query visits each live index once. Workers write disjoint slots and finish
    // before readers can borrow this resource. Relaxed stores suffice. Zeroed slots
    // cover removed ranges, culled entities and stale generations.
    let ranges = &mut *visible_entity_ranges;
    let len = (entities.len() as usize).min(DENSE_LIMIT);
    if ranges.dense.capacity() < len {
        // The vector is empty after clear(). Bound capacity growth as well as length.
        ranges.dense.reserve_exact(len.next_power_of_two());
    }
    ranges.dense.resize_with(len, || AtomicU64::new(0));
    let dense = &ranges.dense;
    entity_query.par_iter().for_each(
        |(entity, entity_transform, maybe_model_aabb, visibility_range)| {
            let model_position = match (visibility_range.use_aabb, maybe_model_aabb) {
                (true, Some(model_aabb)) => entity_transform
                    .affine()
                    .transform_point3a(model_aabb.center),
                _ => entity_transform.translation_vec3a(),
            };
            let mut visibility = 0;
            for (view_index, &view_position) in views.iter().enumerate() {
                if visibility_range.is_visible_at_all((view_position - model_position).length()) {
                    visibility |= 1 << view_index;
                }
            }
            if visibility != 0 {
                if let Some(slot) = dense.get(entity.index_u32() as usize) {
                    let generation = u64::from(entity.generation().to_bits());
                    slot.store((generation << 32) | u64::from(visibility), Ordering::Relaxed);
                } else {
                    par_local.borrow_local_mut().push((entity, visibility));
                }
            }
        },
    );
    for batch in par_local.iter_mut() {
        ranges.entities.extend(batch.drain(..));
    }
}

#[cfg(test)]
mod nvf_range_tests {
    use super::*;
    use bevy_app::TaskPoolPlugin;
    use bevy_ecs::system::{IntoSystem, System};

    #[test]
    fn range_masks_cover_live_generations_and_high_indices() {
        let mut app = App::new();
        app.add_plugins(TaskPoolPlugin::default());
        let world = app.world_mut();
        world.init_resource::<VisibleEntityRanges>();
        let view = world
            .spawn((
                Camera {
                    is_active: false,
                    ..Default::default()
                },
                GlobalTransform::default(),
            ))
            .id();
        let origin = world
            .spawn((ShadowLodOrigin, GlobalTransform::from_xyz(10., 0., 0.)))
            .id();
        let mut system = IntoSystem::into_system(check_visibility_ranges);
        system.initialize(world);
        let at = |x| {
            (
                VisibilityRange::abrupt(1., 2.),
                GlobalTransform::from_xyz(x, 0., 0.),
            )
        };
        let first = world.spawn(at(1.)).id();
        let excluded = world.spawn((at(1.), NoCpuCulling)).id();
        let edge = world.spawn(at(2.)).id();
        let far = world.spawn(at(11.)).id();
        system.run((), world).unwrap();
        let ranges = world.resource::<VisibleEntityRanges>();
        assert!(ranges.entity_is_in_range_of_view(first, view));
        assert!(!ranges.entity_is_in_range_of_view(first, origin));
        assert!(!ranges.entity_is_in_range_of_view(excluded, view));
        assert!(!ranges.entity_is_in_range_of_view(edge, view));
        assert!(ranges.entity_is_in_range_of_view(far, origin));

        world.despawn(first);
        let next = world.spawn(at(1.5)).id();
        world.entity_mut(far).remove::<VisibilityRange>();
        world
            .spawn_batch(core::iter::repeat_n((), DENSE_LIMIT))
            .for_each(drop);
        let high = world.spawn(at(1.5)).id();
        assert!(high.index_u32() as usize >= DENSE_LIMIT);
        system.run((), world).unwrap();
        let ranges = world.resource::<VisibleEntityRanges>();
        assert!(!ranges.entity_is_in_range_of_view(first, view));
        assert!(ranges.entity_is_in_range_of_view(next, view));
        assert!(ranges.entity_is_in_range_of_view(high, view));
        assert!(!ranges.entity_is_in_range_of_view(far, origin));

        world.despawn(view);
        world.despawn(origin);
        system.run((), world).unwrap();
        let ranges = world.resource::<VisibleEntityRanges>();
        assert!(!ranges.entity_is_in_range_of_view(next, view));
        assert!(!ranges.entity_is_in_range_of_view(high, view));
    }
}
