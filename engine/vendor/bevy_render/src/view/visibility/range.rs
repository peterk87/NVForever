//! Specific distances from the camera in which entities are visible, also known
//! as *hierarchical levels of detail* or *HLOD*s.

use super::VisibilityRange;
use bevy_app::{App, Plugin};
use bevy_ecs::{
    entity::{Entity, EntityGeneration},
    lifecycle::RemovedComponents,
    query::Changed,
    resource::Resource,
    schedule::IntoScheduleConfigs as _,
    system::{Query, Res, ResMut},
};
use bevy_log::warn_once;
use bevy_math::{vec4, Vec4};
use bevy_platform::collections::HashMap;
use bevy_utils::prelude::default;
use nonmax::NonMaxU16;
use wgpu::{BufferBindingType, BufferUsages};

use crate::{
    render_resource::BufferVec,
    renderer::{RenderDevice, RenderQueue},
    sync_world::{MainEntity, MainEntityHashMap},
    Extract, ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderSystems,
};

/// We need at least 4 storage buffer bindings available to enable the
/// visibility range buffer.
///
/// Even though we only use one storage buffer, the first 3 available storage
/// buffers will go to various light-related buffers. We will grab the fourth
/// buffer slot.
pub const VISIBILITY_RANGES_STORAGE_BUFFER_COUNT: u32 = 4;

/// The size of the visibility ranges buffer in elements (not bytes) when fewer
/// than 6 storage buffers are available and we're forced to use a uniform
/// buffer instead (most notably, on WebGL 2).
const VISIBILITY_RANGE_UNIFORM_BUFFER_SIZE: usize = 64;

/// A plugin that enables [`RenderVisibilityRanges`]s, which allow entities to be
/// hidden or shown based on distance to the camera.
pub struct RenderVisibilityRangePlugin;

impl Plugin for RenderVisibilityRangePlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_gpu_resource::<RenderVisibilityRanges>()
            .add_systems(ExtractSchedule, extract_visibility_ranges)
            .add_systems(
                Render,
                write_render_visibility_ranges.in_set(RenderSystems::PrepareResourcesFlush),
            );
    }
}

/// Stores information related to [`VisibilityRange`]s in the render world.
#[derive(Resource)]
pub struct RenderVisibilityRanges {
    /// Information corresponding to each entity.
    entities: MeshRanges,

    /// Maps a [`VisibilityRange`] to its index within the `buffer`.
    ///
    /// This map allows us to deduplicate identical visibility ranges, which
    /// saves GPU memory.
    range_to_index: HashMap<VisibilityRange, NonMaxU16>,

    /// The GPU buffer that stores [`VisibilityRange`]s.
    ///
    /// Each [`Vec4`] contains the start margin start, start margin end, end
    /// margin start, and end margin end distances, in that order.
    buffer: BufferVec<Vec4>,

    /// True if the buffer has been changed since the last frame and needs to be
    /// reuploaded to the GPU.
    buffer_dirty: bool,
}

/// Per-entity information related to [`VisibilityRange`]s.
struct RenderVisibilityEntityInfo {
    /// The index of the range within the GPU buffer.
    buffer_index: NonMaxU16,
    /// True if the range is abrupt: i.e. has no crossfade.
    is_abrupt: bool,
}

/// NVForever uses the same index range as the camera's view masks. Store the
/// generation as well as the index. Higher IDs use the original hash table.
#[derive(Default)]
struct MeshRanges {
    rows: Vec<Option<(EntityGeneration, RenderVisibilityEntityInfo)>>,
    live: usize,
    high: MainEntityHashMap<RenderVisibilityEntityInfo>,
    reused: bool,
}

impl MeshRanges {
    // Eight bytes per slot on the supported targets, capped at 1 MiB.
    const LIMIT: usize = 1 << 17;

    fn clear(&mut self) {
        self.rows.clear();
        self.live = 0;
        self.high.clear();
        self.reused = false;
    }

    fn len(&self) -> usize {
        self.live + self.high.len()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    fn get(&self, entity: &MainEntity) -> Option<&RenderVisibilityEntityInfo> {
        let i = entity.id().index_u32() as usize;
        if i >= Self::LIMIT {
            return self.high.get(entity);
        }
        let (generation, info) = self.rows.get(i)?.as_ref()?;
        (*generation == entity.id().generation()).then_some(info)
    }

    fn insert(&mut self, entity: MainEntity, info: RenderVisibilityEntityInfo) {
        let i = entity.id().index_u32() as usize;
        if i >= Self::LIMIT {
            self.high.insert(entity, info);
            return;
        }
        if i >= self.rows.len() {
            self.rows.resize_with((i + 1).next_power_of_two(), || None);
        }
        let generation = entity.id().generation();
        let slot = &mut self.rows[i];
        if let Some((previous, _)) = slot {
            // A missed removal can collide with a new generation at the
            // same index. The count alone would no longer detect the loss.
            self.reused |= *previous != generation;
        } else {
            self.live += 1;
        }
        *slot = Some((generation, info));
    }

    fn remove(&mut self, entity: &MainEntity) {
        let i = entity.id().index_u32() as usize;
        if i >= Self::LIMIT {
            self.high.remove(entity);
        } else if let Some(slot) = self.rows.get_mut(i) {
            if matches!(slot, Some((g, _)) if *g == entity.id().generation()) {
                *slot = None;
                self.live -= 1;
            }
        }
    }

    #[cfg(test)]
    fn get_mut(&mut self, entity: &MainEntity) -> Option<&mut RenderVisibilityEntityInfo> {
        let i = entity.id().index_u32() as usize;
        if i >= Self::LIMIT {
            return self.high.get_mut(entity);
        }
        let (generation, info) = self.rows.get_mut(i)?.as_mut()?;
        (*generation == entity.id().generation()).then_some(info)
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = (MainEntity, &RenderVisibilityEntityInfo)> {
        let rows = self.rows.iter().enumerate().filter_map(|(i, row)| {
            let (generation, info) = row.as_ref()?;
            let e = Entity::from_index_and_generation(
                bevy_ecs::entity::EntityIndex::from_raw_u32(i as u32)?,
                *generation,
            );
            Some((MainEntity::from(e), info))
        });
        rows.chain(self.high.iter().map(|(e, info)| (*e, info)))
    }
}

impl Default for RenderVisibilityRanges {
    fn default() -> Self {
        Self {
            entities: default(),
            range_to_index: default(),
            buffer: BufferVec::new(
                BufferUsages::STORAGE | BufferUsages::UNIFORM | BufferUsages::VERTEX,
            ),
            buffer_dirty: true,
        }
    }
}

impl RenderVisibilityRanges {
    /// Clears the entity table, to fill it again from every entity.
    ///
    /// `range_to_index` and `buffer` are deliberately *not* cleared: the
    /// GPU-driven path bakes a range's buffer index into the mesh's
    /// `MeshInputUniform` at extraction and only refreshes it on re-extraction,
    /// so a range must keep the same index for the lifetime of the app or
    /// still-visible meshes would end up pointing at the wrong slot.
    fn clear(&mut self) {
        self.entities.clear();
    }

    /// NVForever kept ranges: takes out an entity whose [`VisibilityRange`] is gone.
    fn remove(&mut self, entity: MainEntity) {
        self.entities.remove(&entity);
    }

    /// Inserts a new entity into the [`RenderVisibilityRanges`].
    fn insert(&mut self, entity: MainEntity, visibility_range: &VisibilityRange) {
        // Reuse this range's slot, or append a new one. Indices are never
        // reused, so any index already baked into a mesh stays valid.
        let buffer_index = match self.range_to_index.get(visibility_range) {
            Some(index) => *index,
            None => {
                // `try_from` errors instead of wrapping past `NonMaxU16`'s
                // range, so overflow warns rather than silently aliasing onto
                // slot 0.
                let index = u16::try_from(self.range_to_index.len())
                    .ok()
                    .and_then(|next| NonMaxU16::try_from(next).ok())
                    .unwrap_or_else(|| {
                        warn_once!(
                            "More than {} distinct `VisibilityRange`s are in use; \
                             additional ranges will share GPU slot 0 and may be \
                             culled or crossfaded incorrectly.",
                            u16::MAX
                        );
                        NonMaxU16::default()
                    });
                self.range_to_index.insert(visibility_range.clone(), index);
                self.buffer_dirty = true;
                index
            }
        };

        self.entities.insert(
            entity,
            RenderVisibilityEntityInfo {
                buffer_index,
                is_abrupt: visibility_range.is_abrupt(),
            },
        );
    }

    /// Rebuilds the GPU buffer from `range_to_index` in index order. Only runs
    /// when a new range was added this frame, and leaves `buffer_dirty` set for
    /// [`write_render_visibility_ranges`] to consume.
    fn rebuild_buffer_if_dirty(&mut self) {
        if !self.buffer_dirty {
            return;
        }
        let mut ordered = vec![Vec4::ZERO; self.range_to_index.len()];
        for (range, index) in &self.range_to_index {
            ordered[index.get() as usize] = vec4(
                range.start_margin.start,
                range.start_margin.end,
                range.end_margin.start,
                range.end_margin.end,
            );
        }
        self.buffer.clear();
        for value in ordered {
            self.buffer.push(value);
        }
    }

    /// Returns the index in the GPU buffer corresponding to the visible range
    /// for the given entity.
    ///
    /// If the entity has no visible range, returns `None`.
    #[inline]
    pub fn lod_index_for_entity(&self, entity: MainEntity) -> Option<NonMaxU16> {
        self.entities.get(&entity).map(|info| info.buffer_index)
    }

    /// Returns true if the entity has a visibility range and it isn't abrupt:
    /// i.e. if it has a crossfade.
    #[inline]
    pub fn entity_has_crossfading_visibility_ranges(&self, entity: MainEntity) -> bool {
        self.entities
            .get(&entity)
            .is_some_and(|info| !info.is_abrupt)
    }

    /// Returns a reference to the GPU buffer that stores visibility ranges.
    #[inline]
    pub fn buffer(&self) -> &BufferVec<Vec4> {
        &self.buffer
    }
}

/// Extract the latest visibility data while preserving the renderer's permanent
/// slot assignment. A typical fade changes a single cell among thousands of
/// meshes, so keep unchanged entries as well as the slots between frames.
pub fn extract_visibility_ranges(
    mut ranges: ResMut<RenderVisibilityRanges>,
    main: Res<crate::MainWorld>,
    all: Extract<Query<(Entity, &VisibilityRange)>>,
    changed: Extract<Query<(Entity, &VisibilityRange), Changed<VisibilityRange>>>,
    mut gate: Extract<RemovedComponents<VisibilityRange>>,
    mut removed: Extract<RemovedComponents<VisibilityRange>>,
) {
    // Keep upstream's wake condition and cursor, including its short circuit
    // and one removal per quiet frame. Drain all removals on a separate cursor.
    let unchanged = changed.is_empty();
    if unchanged && gate.read().next().is_none() {
        return;
    }

    // Moving into or out of a disabled archetype need not touch a range. Two
    // opposite moves can even cancel in the count. Keep upstream's full path
    // in worlds with such layouts, including custom disabling components.
    let layouts = main.archetypes();
    let range_id = main.component_id::<VisibilityRange>();
    let filtered = main
        .get_resource::<bevy_ecs::entity_disabling::DefaultQueryFilters>()
        .is_some_and(|filters| {
            filters.disabling_ids().any(|id| {
                layouts.component_index().get(&id).is_some_and(|matching| {
                    matching.keys().any(|&a| {
                        range_id.is_some_and(|range| layouts[a].contains(range))
                    })
                })
            })
        });

    if !filtered && !ranges.entities.is_empty() {
        for entity in removed.read() {
            if !all.contains(entity) {
                ranges.remove(entity.into());
            }
        }
        // Both queries iterate the same storage in the same order. Keeping
        // that order on new ranges preserves the slot numbers baked into meshes.
        if !unchanged {
            changed.iter().for_each(|(entity, range)| {
                ranges.insert(entity.into(), range);
            });
        }
    }
    // Count is cheap for the unfiltered query. A missed removal (e.g. skipped
    // extraction for two world updates) leaves an extra row. Rebuild then and
    // whenever the table is empty, including a new GPU resource.
    if filtered
        || ranges.entities.reused
        || ranges.entities.is_empty()
        || ranges.entities.len() != all.iter().len()
    {
        ranges.clear();
        for (entity, range) in all.iter() {
            ranges.insert(entity.into(), range);
        }
    }
    ranges.rebuild_buffer_if_dirty();
}

/// Writes the [`RenderVisibilityRanges`] table to the GPU.
pub fn write_render_visibility_ranges(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut render_visibility_ranges: ResMut<RenderVisibilityRanges>,
) {
    // If there haven't been any changes, early out.
    if !render_visibility_ranges.buffer_dirty {
        return;
    }

    // Mess with the length of the buffer to meet API requirements if necessary.
    match render_device.get_supported_read_only_binding_type(VISIBILITY_RANGES_STORAGE_BUFFER_COUNT)
    {
        // If we're using a uniform buffer, we must have *exactly*
        // `VISIBILITY_RANGE_UNIFORM_BUFFER_SIZE` elements.
        BufferBindingType::Uniform
            if render_visibility_ranges.buffer.len() > VISIBILITY_RANGE_UNIFORM_BUFFER_SIZE =>
        {
            render_visibility_ranges
                .buffer
                .truncate(VISIBILITY_RANGE_UNIFORM_BUFFER_SIZE);
        }
        BufferBindingType::Uniform
            if render_visibility_ranges.buffer.len() < VISIBILITY_RANGE_UNIFORM_BUFFER_SIZE =>
        {
            while render_visibility_ranges.buffer.len() < VISIBILITY_RANGE_UNIFORM_BUFFER_SIZE {
                render_visibility_ranges.buffer.push(default());
            }
        }

        // Otherwise, if we're using a storage buffer, just ensure there's
        // something in the buffer, or else it won't get allocated.
        BufferBindingType::Storage { .. } if render_visibility_ranges.buffer.is_empty() => {
            render_visibility_ranges.buffer.push(default());
        }

        _ => {}
    }

    // Schedule the write.
    render_visibility_ranges
        .buffer
        .write_buffer(&render_device, &render_queue);
    render_visibility_ranges.buffer_dirty = false;
}

/// NVForever kept ranges: the kept table is the one upstream built by reading every range.
#[cfg(test)]
mod nvf_kept_ranges_tests {
    use super::*;
    use crate::MainWorld;
    use bevy_ecs::{component::Component, world::World};

    #[derive(Component)]
    struct Other;

    /// A main world and a render world with the table, extracted as a frame does it.
    struct Frames {
        main: World,
        render: World,
    }

    impl Frames {
        fn new() -> Self {
            let mut render = World::new();
            render.init_resource::<MainWorld>();
            render.insert_resource(RenderVisibilityRanges::default());
            Frames { main: World::new(), render }
        }

        /// The end of a frame: the main world is the render world's `MainWorld` while the
        /// system runs (as `bevy_extract`'s `extract`), then its trackers are cleared.
        fn extract(&mut self) {
            core::mem::swap(&mut self.main, &mut **self.render.resource_mut::<MainWorld>());
            self.render.run_system_cached(extract_visibility_ranges).unwrap();
            core::mem::swap(&mut self.main, &mut **self.render.resource_mut::<MainWorld>());
            self.main.clear_trackers();
        }

        fn table(&mut self) -> bevy_ecs::world::Mut<'_, RenderVisibilityRanges> {
            self.render.resource_mut::<RenderVisibilityRanges>()
        }
    }

    /// Upstream's extraction on a frame when a range had changed: every range read again.
    /// On a frame when none had, that leaves the table as it was, which is what upstream
    /// did then by returning early; so run every frame it is what upstream's table held.
    fn read_every_range(main: &mut World, ranges: &mut RenderVisibilityRanges) {
        ranges.clear();
        let mut query = main.query::<(Entity, &VisibilityRange)>();
        for (entity, visibility_range) in query.iter(main) {
            ranges.insert(entity.into(), visibility_range);
        }
        ranges.rebuild_buffer_if_dirty();
    }

    /// The whole of a table, in an order that does not depend on the hash maps': each
    /// entity's slot and kind, each slot's range, how long the GPU buffer is (it is written
    /// from the slots) and whether it is to be written.
    fn contents(ranges: &RenderVisibilityRanges) -> (Vec<(Entity, u16, bool)>, Vec<(u16, [u32; 4], bool)>, usize, bool) {
        let mut entities: Vec<_> = ranges.entities.iter().map(|(e, info)| (e.id(), info.buffer_index.get(), info.is_abrupt)).collect();
        entities.sort();
        let bits = |r: &VisibilityRange| [r.start_margin.start, r.start_margin.end, r.end_margin.start, r.end_margin.end].map(f32::to_bits);
        let mut slots: Vec<_> = ranges.range_to_index.iter().map(|(r, i)| (i.get(), bits(r), r.use_aabb)).collect();
        slots.sort();
        (entities, slots, ranges.buffer.len(), ranges.buffer_dirty)
    }

    /// The ranges a test gives out: a few of the game's dither steps, a culling range and
    /// an abrupt one, so slots are shared and new ones turn up late.
    fn range(k: usize) -> VisibilityRange {
        match k % 7 {
            6 => VisibilityRange::abrupt(0.0, 100.0 + k as f32),
            5 => VisibilityRange { start_margin: 0.0..0.0, end_margin: 4096.0..4500.0, use_aabb: true },
            step => {
                let x = -(step as f32) * 1.0e7;
                VisibilityRange { start_margin: x..x + 1.0e8, end_margin: 2.0e8..3.0e8, use_aabb: false }
            }
        }
    }

    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    #[test]
    fn the_kept_table_is_the_one_made_by_reading_every_range() {
        for seed in 1..=12u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut frames = Frames::new();
            let mut upstream = RenderVisibilityRanges::default();
            let mut all: Vec<Entity> = Vec::new();
            for frame in 0..160 {
                // Some frames change nothing; most change a few; some a whole cell's worth.
                let changes = match rng.below(8) {
                    0 => 0,
                    7 => 60,
                    n => n,
                };
                for _ in 0..changes {
                    let pick = rng.below(all.len().max(1));
                    let k = rng.below(40);
                    match rng.below(9) {
                        0 | 1 => all.push(frames.main.spawn((range(k), Other)).id()),
                        2 => all.push(frames.main.spawn(range(k)).id()),
                        3 => all.push(frames.main.spawn(Other).id()),
                        _ if all.is_empty() => {}
                        4 => {
                            frames.main.despawn(all.swap_remove(pick));
                        }
                        5 => {
                            frames.main.entity_mut(all[pick]).remove::<VisibilityRange>();
                        }
                        6 => {
                            // Taken off and put back in one frame (with another range).
                            frames.main.entity_mut(all[pick]).remove::<VisibilityRange>().insert(range(k));
                        }
                        7 => {
                            // Written in place, as a fade's next step.
                            if let Some(mut r) = frames.main.get_mut::<VisibilityRange>(all[pick]) {
                                *r = range(k);
                            }
                        }
                        _ => {
                            // Moved to another archetype; the range is not touched.
                            frames.main.entity_mut(all[pick]).insert(Other);
                        }
                    }
                }
                read_every_range(&mut frames.main, &mut upstream);
                frames.extract();
                assert_eq!(contents(&frames.table()), contents(&upstream), "seed {seed}, frame {frame}");
                // As `write_render_visibility_ranges` leaves them once the buffer is written.
                frames.table().buffer_dirty = false;
                upstream.buffer_dirty = false;
            }
            let (entities, slots) = (frames.table().entities.len(), frames.table().range_to_index.len());
            assert!(entities > 20 && slots >= 10, "seed {seed}: {entities} entities in {slots} slots is too few to have tested much");
        }
    }

    #[test]
    fn a_changed_range_is_read_and_the_unchanged_are_left_alone() {
        let mut frames = Frames::new();
        let still = frames.main.spawn(range(1)).id();
        let fading = frames.main.spawn(range(2)).id();
        frames.extract();
        let slot = |frames: &mut Frames, e: Entity| frames.table().lod_index_for_entity(e.into()).map(|i| i.get());
        assert_eq!((slot(&mut frames, still), slot(&mut frames, fading)), (Some(0), Some(1)));

        // Mark the unchanged entity's entry: reading every range again would write it over.
        frames.table().entities.get_mut(&MainEntity::from(still)).unwrap().is_abrupt = true;
        *frames.main.get_mut::<VisibilityRange>(fading).unwrap() = range(3);
        frames.extract();
        assert_eq!(slot(&mut frames, fading), Some(2), "the changed range has its new slot");
        assert!(frames.table().buffer_dirty, "and the new slot is to be written to the GPU");
        assert_eq!(frames.table().buffer.len(), 3);
        assert!(!frames.table().entity_has_crossfading_visibility_ranges(still.into()), "the unchanged entity was not read again");

        // A frame with no change at all reads nothing.
        frames.table().buffer_dirty = false;
        frames.extract();
        assert!(!frames.table().buffer_dirty);
        assert!(!frames.table().entity_has_crossfading_visibility_ranges(still.into()));
    }

    #[test]
    fn removed_and_despawned_entities_leave_the_table() {
        let mut frames = Frames::new();
        let entities: Vec<Entity> = (0..5).map(|k| frames.main.spawn(range(k)).id()).collect();
        frames.extract();
        assert_eq!(frames.table().entities.len(), 5);

        frames.main.entity_mut(entities[0]).remove::<VisibilityRange>();
        frames.main.despawn(entities[1]);
        // Off and on again in one frame: still there, with the range it has now.
        frames.main.entity_mut(entities[2]).remove::<VisibilityRange>().insert(range(4));
        frames.extract();
        let slot = |frames: &mut Frames, e: Entity| frames.table().lod_index_for_entity(e.into()).map(|i| i.get());
        assert_eq!(entities.iter().map(|&e| slot(&mut frames, e)).collect::<Vec<_>>(), [None, None, Some(4), Some(3), Some(4)]);
    }

    #[test]
    fn a_removal_no_frame_saw_is_taken_out_with_the_next_change() {
        let mut frames = Frames::new();
        let gone = frames.main.spawn(range(1)).id();
        let kept = frames.main.spawn(range(2)).id();
        frames.extract();

        // Two updates of the main world with no extraction: the removal's message is dropped.
        frames.main.entity_mut(gone).remove::<VisibilityRange>();
        frames.main.clear_trackers();
        frames.main.clear_trackers();
        // Upstream read every range again on the next frame one changed, and so found out.
        *frames.main.get_mut::<VisibilityRange>(kept).unwrap() = range(3);
        frames.extract();
        assert!(frames.table().lod_index_for_entity(gone.into()).is_none());
        assert_eq!(frames.table().lod_index_for_entity(kept.into()).map(|i| i.get()), Some(2));
        assert_eq!(frames.table().entities.len(), 1);
    }
    #[test]
    fn disabled_membership_can_change_without_changing_the_count() {
        use bevy_ecs::entity_disabling::Disabled;

        let mut f = Frames::new();
        let a = f.main.spawn(range(0)).id();
        let b = f.main.spawn((Disabled, range(1))).id();
        let c = f.main.spawn(range(2)).id();
        let mut expected = RenderVisibilityRanges::default();
        for k in 0..5 {
            if k > 0 {
                let (out, incoming) = if k % 2 == 1 { (a, b) } else { (b, a) };
                f.main.entity_mut(out).insert(Disabled);
                f.main.entity_mut(incoming).remove::<Disabled>();
                f.main.entity_mut(c).insert(range(2 + k));
            }
            f.extract();
            read_every_range(&mut f.main, &mut expected);
            assert_eq!(contents(&f.table()), contents(&expected));
        }
    }

    #[test]
    fn a_replaced_render_resource_assigns_slots_in_full_query_order() {
        let mut f = Frames::new();
        f.main.spawn(range(0));
        let b = f.main.spawn(range(1)).id();
        f.extract();
        f.render.insert_resource(RenderVisibilityRanges::default());
        f.main.entity_mut(b).insert(range(3));
        f.extract();
        let mut expected = RenderVisibilityRanges::default();
        read_every_range(&mut f.main, &mut expected);
        assert_eq!(contents(&f.table()), contents(&expected));
    }

    #[test]
    fn released_and_reused_mesh_indices_never_alias() {
        assert_eq!(
            core::mem::size_of::<Option<(EntityGeneration, RenderVisibilityEntityInfo)>>(),
            8
        );
        let mut table = MeshRanges::default();
        let info = |i| RenderVisibilityEntityInfo {
            buffer_index: NonMaxU16::try_from(i).unwrap(),
            is_abrupt: false,
        };
        let id = |i: usize, age: u32| MainEntity::from(Entity::from_index_and_generation(
            bevy_ecs::entity::EntityIndex::from_raw_u32(i as u32).unwrap(),
            EntityGeneration::FIRST.after_versions(age),
        ));
        for i in [0, MeshRanges::LIMIT - 1, MeshRanges::LIMIT, 10_000_000] {
            let old = id(i, 7);
            let new = id(i, 8);
            table.insert(old, info(1u16));
            assert!(table.get(&new).is_none());
            table.remove(&old);
            table.insert(new, info(2u16));
            table.remove(&old);
            assert_eq!(table.get(&new).unwrap().buffer_index.get(), 2);
            assert!(table.get(&old).is_none());
            assert_eq!(table.len(), 1);
            assert!(table.rows.len() <= MeshRanges::LIMIT);
            assert!(!table.reused);
            table.remove(&new);
            assert!(table.is_empty());
        }
        table.insert(id(0, 3), info(3u16));
        table.insert(id(0, 4), info(4u16));
        assert!(table.reused);
        assert!(table.get(&id(0, 3)).is_none());
        assert_eq!(table.get(&id(0, 4)).unwrap().buffer_index.get(), 4);
        table.clear();
        assert!(!table.reused);
        assert!(table.is_empty());
    }
}
