//! Cell fades: exterior cells streamed in after the start fade in, and cells streamed out
//! fade out before they are dropped, crossfading with the distant LOD that stands in for
//! them (lod.rs draws each cell's part of its object LOD block with the complementary
//! pattern). The game fades objects in and out at its LOD transitions [observed: owner,
//! playing the game]; how it fades and for how long is not known, so this one dithers
//! (no sorting or blending needed, and the LOD's pixels fill exactly the ones the cell
//! leaves out) over `--cell-fade` seconds [hypothesis: duration chosen by eye].
//!
//! The dither is Bevy's visibility-range crossfade, driven by time instead of distance:
//! a range [`W`] wide that starts `k/16 × W` before the camera gives dither level `k`
//! (to ±0.1 of a level) at any distance the camera can see, so 17 fixed ranges per side
//! cover every step. Bevy keeps one GPU slot per distinct range for the whole run, which
//! is why the levels are quantised.
//!
//! Bevy picks a mesh's pipeline (with or without the dither) only when its mesh or
//! material changes, not when a range is added or removed: a mesh whose range went away
//! would keep the dithering pipeline with no range to read and vanish. So with fades on,
//! every mesh of a streamed cell gets a range in the frame it appears and keeps one for
//! its whole life ([`drawn`]`(16)`, fully drawn, at rest), and LOD block parts likewise.
//!
//! Terrain fades with its cell but the LOD terrain under it stays solid until the cell is
//! fully drawn (it is pushed behind the loaded terrain), so the ground never shows holes.

use crate::grass::GrassMaterial;
use crate::terrain::TerrainMaterial;
use crate::tree::{BarkMaterial, LeafMaterial};
use crate::world::Streamer;
use bevy::camera::visibility::VisibilityRange;
use bevy::prelude::*;
use nvf_assets::NifMaterial;

/// Dither steps between hidden and fully drawn (Bevy's crossfade has 16).
pub const STEPS: u8 = 16;

/// Width of the fade ranges (game units): far more than any view distance, so where the
/// mesh stands barely moves its level.
const W: f32 = 1.0e8;

/// One cell's fade.
#[derive(Debug, Clone, Copy)]
pub struct CellFade {
    /// 0 hidden … 1 fully drawn.
    pub level: f32,
    /// Fading out (dropped at 0) rather than in.
    pub leaving: bool,
    /// The step last given to the cell's meshes.
    applied: Option<u8>,
}

impl CellFade {
    pub fn new(level: f32, leaving: bool) -> CellFade {
        CellFade { level, leaving, applied: None }
    }

    /// Give the cell's meshes their step again: meshes were added to it.
    pub fn again(&mut self) {
        self.applied = None;
    }

    /// The level as a dither step (0 hidden … [`STEPS`] fully drawn).
    pub fn step(&self) -> u8 {
        step(self.level)
    }
}

pub fn step(level: f32) -> u8 {
    (level.clamp(0.0, 1.0) * STEPS as f32).round() as u8
}

/// Draws `k`/16 of a mesh's pixels (Bevy's fading-in side).
pub fn drawn(k: u8) -> VisibilityRange {
    let x = -(k.min(STEPS) as f32) * (W / STEPS as f32);
    VisibilityRange { start_margin: x..x + W, end_margin: 2.0 * W..3.0 * W, use_aabb: false }
}

/// The range of a fully drawn mesh that is culled beyond `distance` (game units from the
/// camera), dithering out over `fade` × `distance` past it (`draw_distance.rs`);
/// `None`: [`drawn`]`(STEPS)`, never culled.
pub fn drawn_within(distance: Option<f32>, fade: f32) -> VisibilityRange {
    match distance {
        None => drawn(STEPS),
        Some(d) => {
            let d = d.max(1.0);
            VisibilityRange { start_margin: drawn(STEPS).start_margin, end_margin: d..d * (1.0 + fade.max(0.01)), use_aabb: false }
        }
    }
}

/// Whether a mesh's range is a fully drawn one ([`drawn`]`(STEPS)` or a
/// [`drawn_within`]), not a fade's step.
pub fn at_rest(r: &VisibilityRange) -> bool {
    r.start_margin == drawn(STEPS).start_margin
}

/// Draws exactly the pixels [`drawn`]`(k)` leaves out (Bevy's fading-out side); `k` =
/// [`STEPS`] culls the mesh.
pub fn complement(k: u8) -> VisibilityRange {
    let z = -(k.min(STEPS) as f32) * (W / STEPS as f32);
    VisibilityRange { start_margin: z..z, end_margin: z..z + W, use_aabb: false }
}

/// Meshes whose materials dither (nif_material.wesl, Bevy's PBR fragment for trees and
/// grass, terrain.wesl for ground whose layers are folded into its base); water keeps its
/// own shader and does not fade.
pub(crate) type Fading = Or<(
    With<MeshMaterial3d<NifMaterial>>,
    With<MeshMaterial3d<nvf_assets::nif_surface_blend::NifBlendMaterial>>,
    With<MeshMaterial3d<LeafMaterial>>,
    With<MeshMaterial3d<BarkMaterial>>,
    With<MeshMaterial3d<GrassMaterial>>,
    With<MeshMaterial3d<crate::grass::GrassInstancedMaterial>>,
    With<MeshMaterial3d<TerrainMaterial>>,
)>;

/// Do any insertions or replacements of the range need individual callbacks?
/// This is checked at command application time, including observer changes
/// queued earlier in the frame.
fn watched(world: &World) -> bool {
    use bevy::ecs::lifecycle::{ADD, DISCARD, INSERT};
    let Some(id) = world.component_id::<VisibilityRange>() else { return true };
    let Some(info) = world.components().get_info(id) else { return true };
    // ComponentHooks has no public getters. Probe a private copy only.
    let mut hooks = info.hooks().clone();
    hooks.try_on_add(|_, _| {}).is_none()
        || hooks.try_on_discard(|_, _| {}).is_none()
        || hooks.try_on_insert(|_, _| {}).is_none()
        || [ADD, DISCARD, INSERT].into_iter().any(|event| {
            world.observers().try_get_observers(event).is_some_and(|list| {
                !list.global_observers().is_empty()
                    || !list.entity_observers().is_empty()
                    || list.component_observers().contains_key(&id)
            })
        })
}

/// Apply each cell's dither step at the same deferred point. Existing
/// ranges only need their value and change tick updated. Add new ranges in
/// the original descendant order so that the first slot assignment is stable.
pub(crate) fn queue_range(
    commands: &mut Commands,
    children: &Query<&Children>,
    meshes: &Query<(), Fading>,
    root: Entity,
    range: VisibilityRange,
) {
    let mut ids: Vec<_> = children.iter_descendants(root).filter(|&e| meshes.contains(e)).collect();
    if ids.is_empty() {
        return;
    }
    commands.queue(move |world: &mut World| -> bevy::ecs::error::Result {
        if watched(world) {
            let mut commands = world.commands();
            for e in ids {
                commands.entity(e).insert(range.clone());
            }
            return Ok(());
        }
        ids.retain(|&e| {
            if let Some(mut current) = world.get_mut::<VisibilityRange>(e) {
                *current = range.clone();
                false
            } else {
                true
            }
        });
        if !ids.is_empty() {
            world.try_insert_batch(ids.into_iter().map(|e| (e, range.clone())))?;
        }
        Ok(())
    });
}

/// Give the meshes of every fading cell its current step (runs after `world::stream`,
/// so a cell loaded this frame has its range before it is first drawn; cells loaded
/// fully drawn come through here once too). A cell that has faded in fully drops its
/// fade; its meshes keep the fully drawn range (module docs).
pub fn fade_cells(mut commands: Commands, mut streamer: ResMut<Streamer>, children: Query<&Children>, meshes: Query<(), Fading>) {
    let Streamer { fades, loaded, .. } = &mut *streamer;
    fades.retain(|c, f| {
        let Some(&cell) = loaded.get(c) else { return false };
        let k = f.step();
        if f.applied != Some(k) {
            f.applied = Some(k);
            queue_range(&mut commands, &children, &meshes, cell, drawn(k));
        }
        f.leaving || k < STEPS
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CPU mirror of Bevy's `get_visibility_range_dither_level` (mesh_functions.wgsl).
    fn level(r: &VisibilityRange, d: f32) -> i32 {
        let (x, y, z, w) = (r.start_margin.start, r.start_margin.end, r.end_margin.start, r.end_margin.end);
        let (offset, a, b) = if d >= z { (0, z, w) } else { (-16, x, y) };
        offset + (((d - a) / (b - a) * 16.0).round() as i32).clamp(0, 16)
    }

    /// Bevy's `visibility_range_dither`: whether a pixel with this threshold is drawn.
    fn kept(level: i32, threshold: i32) -> bool {
        if level == 0 {
            return true;
        }
        if level <= -16 || level >= 16 {
            return false;
        }
        !((level >= 0 && level + threshold >= 16) || (level < 0 && 1 + level + threshold <= 0))
    }

    /// Every material that dithers by its range is given a cell's fade steps: the ground
    /// with its layers folded in (terrain.rs `TerrainMaterial`) as much as the blended
    /// layers and the objects (#2181 review: the folded ground appeared at once).
    #[test]
    fn the_fading_materials_include_folded_terrain() {
        let mut world = World::new();
        let ground = world.spawn(MeshMaterial3d::<TerrainMaterial>(Handle::default())).id();
        let layer = world.spawn(MeshMaterial3d::<NifMaterial>(Handle::default())).id();
        let blend = world.spawn(MeshMaterial3d::<nvf_assets::nif_surface_blend::NifBlendMaterial>(Handle::default())).id();
        let other = world.spawn(Transform::default()).id();
        let mut q = world.query_filtered::<Entity, Fading>();
        let fading: Vec<Entity> = q.iter(&world).collect();
        assert!(fading.contains(&ground) && fading.contains(&layer));
        assert!(fading.contains(&blend));
        assert!(!fading.contains(&other));
    }

    #[test]
    fn steps_are_complementary_at_any_distance() {
        for d in [0.0, 5.0, 4096.0, 60_000.0, 400_000.0] {
            for k in 0..=STEPS {
                let (a, b) = (drawn(k), complement(k));
                assert_eq!(level(&a, d), k as i32 - 16, "drawn({k}) at {d}");
                assert_eq!(level(&b, d), k as i32, "complement({k}) at {d}");
                // CPU culling: only complement(16) is culled.
                assert!(a.is_visible_at_all(d));
                assert_eq!(b.is_visible_at_all(d), k < STEPS);
                assert!(!a.is_abrupt() && !b.is_abrupt());
                let shown = (0..16).filter(|&t| kept(level(&a, d), t)).count();
                assert_eq!(shown, k as usize);
                for t in 0..16 {
                    assert_ne!(kept(level(&a, d), t), kept(level(&b, d), t), "k {k} t {t}");
                }
            }
        }
    }

    #[test]
    fn step_rounds_and_clamps() {
        assert_eq!(step(-1.0), 0);
        assert_eq!(step(0.5), 8);
        assert_eq!(step(2.0), STEPS);
    }

    /// A cell's fade steps reach the render world. The vendored bevy_render's
    /// `extract_visibility_ranges` keeps its table between frames and reads only the
    /// ranges that changed (engine/vendor/README.md, kept visibility ranges), so: each
    /// step gives the cell's meshes that step's buffer slot, a mesh at rest keeps its
    /// own through all of it, fading out again makes no new slots, and a mesh that is
    /// dropped or loses its range is extracted no longer.
    #[test]
    fn a_cells_fade_steps_reach_the_render_world() {
        use bevy::render::view::{extract_visibility_ranges, RenderVisibilityRanges};
        use bevy::render::MainWorld;

        // A frame's extract: the main world is the render world's `MainWorld` meanwhile.
        fn extract(main: &mut World, render: &mut World) {
            std::mem::swap(main, &mut **render.resource_mut::<MainWorld>());
            render.run_system_cached(extract_visibility_ranges).unwrap();
            std::mem::swap(main, &mut **render.resource_mut::<MainWorld>());
            main.clear_trackers();
        }
        fn slot(render: &World, e: Entity) -> Option<u16> {
            render.resource::<RenderVisibilityRanges>().lod_index_for_entity(e.into()).map(|i| i.get())
        }
        fn fade(main: &mut World, cell: &[Entity], k: u8) {
            for &e in cell {
                main.entity_mut(e).insert(drawn(k));
            }
        }

        let (mut main, mut render) = (World::new(), World::new());
        render.init_resource::<MainWorld>();
        render.init_resource::<RenderVisibilityRanges>();
        let rest = main.spawn(drawn(STEPS)).id();
        let cell: Vec<Entity> = (0..3).map(|_| main.spawn(drawn(0)).id()).collect();
        extract(&mut main, &mut render);
        let at_rest = slot(&render, rest);
        assert!(at_rest.is_some());

        let mut slots = vec![slot(&render, cell[0]).unwrap()];
        for k in 1..=STEPS {
            fade(&mut main, &cell, k);
            extract(&mut main, &mut render);
            let s = slot(&render, cell[0]).unwrap();
            assert!(cell.iter().all(|&e| slot(&render, e) == Some(s)), "step {k}: the cell's meshes share a slot");
            assert_eq!(slots.contains(&s) || Some(s) == at_rest, k == STEPS, "step {k} has a slot of its own");
            assert_eq!(slot(&render, rest), at_rest, "step {k}: the mesh at rest keeps its slot");
            assert!(render.resource::<RenderVisibilityRanges>().entity_has_crossfading_visibility_ranges(cell[0].into()));
            slots.push(s);
        }
        assert_eq!(slots.last().copied(), at_rest, "fully drawn, the cell has the slot of the meshes at rest");

        // Out again: every step's slot is the one it had on the way in.
        for k in (0..STEPS).rev() {
            fade(&mut main, &cell, k);
            extract(&mut main, &mut render);
            assert_eq!(slot(&render, cell[2]), Some(slots[k as usize]), "step {k} on the way out");
        }
        // A frame with no change leaves everything as it was.
        extract(&mut main, &mut render);
        assert_eq!((slot(&render, cell[2]), slot(&render, rest)), (Some(slots[0]), at_rest));

        main.despawn(cell[0]);
        main.entity_mut(cell[1]).remove::<VisibilityRange>();
        extract(&mut main, &mut render);
        assert_eq!((slot(&render, cell[0]), slot(&render, cell[1])), (None, None));
        assert_eq!((slot(&render, cell[2]), slot(&render, rest)), (Some(slots[0]), at_rest));
    }

    #[test]
    fn a_queued_range_preserves_change_ticks_and_observers() {
        use bevy::ecs::system::RunSystemOnce;
        #[derive(Resource, Default, PartialEq, Debug)]
        struct Log(Vec<Entity>);

        for observed in [false, true] {
            let mut world = World::new();
            world.init_resource::<Log>();
            if observed {
                world.add_observer(|on: On<Insert<VisibilityRange>>, mut log: ResMut<Log>| {
                    log.0.push(on.entity);
                });
            }
            let cell = world.spawn_empty().id();
            let first = world.spawn((
                ChildOf(cell), MeshMaterial3d::<TerrainMaterial>(Handle::default()), drawn(1),
            )).id();
            let other = world.spawn(ChildOf(cell)).id();
            let second = world.spawn((
                ChildOf(other), MeshMaterial3d::<NifMaterial>(Handle::default()),
            )).id();
            world.clear_trackers();
            world.resource_mut::<Log>().0.clear();
            assert_eq!(watched(&world), observed);
            let start = world.entity(first).get_ref::<VisibilityRange>().unwrap().added();
            let system = move |mut commands: Commands, children: Query<&Children>, meshes: Query<(), Fading>| {
                queue_range(&mut commands, &children, &meshes, cell, complement(7));
                commands.queue(|w: &mut World| w.resource_mut::<Log>().0.push(Entity::PLACEHOLDER));
            };
            world.run_system_once(system).unwrap();
            assert!(world.get::<VisibilityRange>(other).is_none());
            for e in [first, second] {
                let r = world.entity(e).get_ref::<VisibilityRange>().unwrap();
                assert!(*r == complement(7));
                assert!(r.is_changed());
                assert_eq!(r.is_added(), e == second);
            }
            assert_eq!(world.entity(first).get_ref::<VisibilityRange>().unwrap().added(), start);
            let expected = if observed {
                vec![first, second, Entity::PLACEHOLDER]
            } else {
                vec![Entity::PLACEHOLDER]
            };
            assert_eq!(world.resource::<Log>().0, expected);
        }
    }

    #[test]
    fn replacement_hook_disables_direct_range_writes() {
        let mut world = World::new();
        world.register_component_hooks::<VisibilityRange>().on_discard(|_, _| {});
        assert!(watched(&world));
    }
}
