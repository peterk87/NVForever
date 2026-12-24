//! The lamp shadows' grid of shadow casters (light_shadows.rs; docs/design/graphics-enhanced.md
//! §3.17 "Performance pass"). Bevy finds a shadowed point or spot light's casters by testing
//! every shadow caster in the world against it, in parallel, for each light that draws
//! (bevy_light `check_point_light_mesh_visibility`: in Primm 0.4 ms a frame at the median
//! and 7.6 ms in the worst frames of the main session's profile, 2026-11-18). This keeps
//! every mesh in a grid by where its bounds are, and hands the patched bevy_light the
//! meshes of the cells a drawing lamp's light reaches (`NvfShadowCasterCandidates`,
//! engine/vendor/README.md "shadow caster candidates"); Bevy then tests only those.
//!
//! - A mesh is filed by its bounds' centre in a cell of [`CELL`] units; one whose bounding
//!   sphere is larger than [`MARGIN`] (a building, the landscape), or that has no bounds or
//!   [`NoFrustumCulling`], is listed for every light. A light's candidates are the cells its
//!   sphere grown by the margin overlaps, and those: every mesh whose bounds can reach it.
//! - Every mesh is filed, casters or not (a superset: Bevy skips what is not a caster), so
//!   one that becomes a caster later without moving is in the grid.
//! - Kept up to date from the meshes that moved, had their bounds or culling changed, or
//!   went this frame; built anew from every mesh when the lamp shadows are switched on.
//! - Serves the game's slotted lamps (`HoldLightShadowMaps`) and active shadowed player /
//!   co-op flashlights (`PlayerFlashlight`, `PeerFlashlight`, #6218); menu scenes' lights
//!   keep Bevy's search.
//! - Grass (`grass::GrassChunk`, a caster under Physical lighting) is not filed: it casts
//!   for the sun and the moon only. Its `NvfDirectionalShadowOnly` keeps it out of Bevy's
//!   search too (the flashlight, the grid off) [design, #6075].
//! - A mesh is filed with its bounding sphere, and a light is given only those whose sphere its
//!   own sphere touches, and its frustum for a spot light: Bevy's tests of the box itself pass
//!   none of the others, and finding out took it a look at the mesh's parts in the world for
//!   each mesh of every cell around. A light's list is kept while it stays where it is and no
//!   filed mesh changed ([`Reach`], [`CasterGrid::version`]). What Bevy finds is the same.
//!   `NVF_CASTER_LISTS=0`: whole cells, listed anew every frame; `NVF_LESS_CPU_STATS=1` logs
//!   how many meshes that saves (`less cpu, shadow casters: …`).
//! - Test aid `NVF_LIGHT_SHADOW_CASTER_GRID=0`: no grid; Bevy searches every caster, as
//!   before 2026-11-18.

use bevy::camera::primitives::{Aabb, Frustum, Sphere};
use bevy::camera::visibility::{NoFrustumCulling, VisibilitySystems};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::light::cluster::nvf_bits::nvf_less_cpu_stats;
use bevy::light::{NvfShadowCasterCandidates, SimulationLightSystems};
use bevy::pbr::HoldLightShadowMaps;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::transform::TransformSystems;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use crate::flashlight::{PeerFlashlight, PlayerFlashlight};
use crate::light_shadows::{LightShadows, LightShadowsIdle};

/// A grid cell's side, game units (about 15 m) [engineering choice: a lamp's light (300 to
/// 1,000 units) reaches a few cells each way; a cell of a town holds some hundreds of meshes].
pub const CELL: f32 = 1024.0;

/// A mesh whose bounding sphere is larger than this (game units) is listed for every light;
/// a smaller one only in the cell its centre is in, which lights reaching within this of the
/// cell look at [engineering choice: nearly every placed shape is smaller].
pub const MARGIN: f32 = 512.0;

/// Where a mesh is filed: a cell, or the list for every light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Cell(IVec3),
    Everywhere,
}

/// A filed mesh and the sphere around its bounds (infinite: no bounds, or not culled).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Filed {
    mesh: Entity,
    centre: Vec3,
    radius: f32,
}

/// The meshes by cell ([`CELL`]) and those listed for every light.
#[derive(Debug, Default)]
pub struct CasterGrid {
    cells: HashMap<IVec3, Vec<Filed>>,
    everywhere: Vec<Filed>,
    /// Where each mesh is, and its number in that list.
    at: EntityHashMap<(Place, usize)>,
    /// Another number whenever a mesh comes, goes, or its sphere changes.
    version: u64,
}

/// The cell a point lies in.
pub fn cell_of(p: Vec3) -> IVec3 {
    (p / CELL).floor().as_ivec3()
}

/// Added to a filed sphere's radius in the tests: far more than rounding moves it, game units.
const SLACK: f32 = 1.0;

/// What a light reaches: its sphere, and a spot light's frustum, as Bevy tests them.
#[derive(Clone, Copy)]
struct Reach {
    centre: Vec3,
    range: f32,
    frustum: Option<Frustum>,
}

impl PartialEq for Reach {
    fn eq(&self, other: &Self) -> bool {
        (self.centre, self.range) == (other.centre, other.range) && self.frustum.map(|f| f.half_spaces) == other.frustum.map(|f| f.half_spaces)
    }
}

impl Reach {
    /// Whether Bevy may find the mesh's box in reach: never false when it does, as the box lies
    /// in the filed sphere.
    fn touches(&self, filed: &Filed) -> bool {
        let radius = filed.radius + SLACK;
        // Written so that a sphere of no number is in reach.
        let apart = filed.centre.distance_squared(self.centre) > (self.range + radius) * (self.range + radius);
        !apart && self.frustum.is_none_or(|f| f.intersects_sphere(&Sphere { center: filed.centre.into(), radius }, true))
    }
}

impl CasterGrid {
    /// File a mesh by its bounds' centre and bounding radius; `bounded` false (no bounds, or
    /// not culled) lists it for every light. Moving within its cell costs a lookup.
    pub fn place(&mut self, e: Entity, centre: Vec3, radius: f32, bounded: bool) {
        let place = if bounded && radius <= MARGIN { Place::Cell(cell_of(centre)) } else { Place::Everywhere };
        let filed = Filed { mesh: e, centre, radius: if bounded { radius } else { f32::INFINITY } };
        if let Some(&(_, i)) = self.at.get(&e).filter(|(was, _)| *was == place) {
            let there = match place {
                Place::Cell(c) => self.cells.get_mut(&c).and_then(|v| v.get_mut(i)),
                Place::Everywhere => self.everywhere.get_mut(i),
            };
            if let Some(there) = there.filter(|t| **t != filed) {
                *there = filed;
                self.version += 1;
            }
            return;
        }
        self.remove(e);
        let list = match place {
            Place::Cell(c) => self.cells.entry(c).or_default(),
            Place::Everywhere => &mut self.everywhere,
        };
        self.at.insert(e, (place, list.len()));
        list.push(filed);
        self.version += 1;
    }

    /// Take a mesh out.
    pub fn remove(&mut self, e: Entity) {
        let Some((place, i)) = self.at.remove(&e) else { return };
        self.version += 1;
        let list = match place {
            Place::Cell(c) => match self.cells.get_mut(&c) {
                Some(list) => list,
                None => return,
            },
            Place::Everywhere => &mut self.everywhere,
        };
        list.swap_remove(i);
        // The last one took its number.
        if let Some(moved) = list.get(i) {
            self.at.insert(moved.mesh, (place, i));
        } else if let (Place::Cell(c), true) = (place, list.is_empty()) {
            self.cells.remove(&c);
        }
    }

    /// The meshes filed in the cells around a light, and those for every light.
    fn around(&self, centre: Vec3, range: f32) -> impl Iterator<Item = &[Filed]> {
        let reach = range + MARGIN;
        let (lo, hi) = (cell_of(centre - reach), cell_of(centre + reach));
        let cells = (lo.x..=hi.x).flat_map(move |x| (lo.y..=hi.y).flat_map(move |y| (lo.z..=hi.z).map(move |z| IVec3::new(x, y, z))));
        std::iter::once(self.everywhere.as_slice()).chain(cells.filter_map(move |c| self.cells.get(&c)).map(Vec::as_slice))
    }

    /// Those of [`Self::candidates`] whose sphere the light reaches, into `out`; gives back how
    /// many were tried.
    fn reaching(&self, light: &Reach, out: &mut Vec<Entity>) -> usize {
        let mut tried = 0;
        for list in self.around(light.centre, light.range) {
            tried += list.len();
            out.extend(list.iter().filter(|f| light.touches(f)).map(|f| f.mesh));
        }
        tried
    }

    /// Every mesh whose bounds may reach a light's sphere at `centre` with `range`, into
    /// `out` (each once).
    pub fn candidates(&self, centre: Vec3, range: f32, out: &mut Vec<Entity>) {
        for list in self.around(centre, range) {
            out.extend(list.iter().map(|f| f.mesh));
        }
    }

    /// Meshes filed, and those of them listed for every light.
    pub fn counts(&self) -> (usize, usize) {
        (self.at.len(), self.everywhere.len())
    }
}

/// `NVF_LIGHT_SHADOW_CASTER_GRID=0` (a measuring aid): no grid, Bevy searches every caster
/// for each drawing lamp.
pub fn grid_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let off = std::env::var("NVF_LIGHT_SHADOW_CASTER_GRID").is_ok_and(|v| v.trim() == "0");
        if off {
            info!("light shadows: NVF_LIGHT_SHADOW_CASTER_GRID=0, Bevy searches every shadow caster");
        }
        !off
    })
}

/// Present (`NVF_CASTER_LISTS=0`): a light is given every mesh of the cells around it, listed
/// anew each frame.
#[derive(Resource)]
struct WholeCells;

/// The grid's counts since the last summary: lamps served, their candidates, and the
/// meshes filed (and listed everywhere) when last seen.
static SERVED: AtomicU64 = AtomicU64::new(0);
static CANDIDATES: AtomicU64 = AtomicU64::new(0);
static FILED: AtomicU64 = AtomicU64::new(0);
static EVERYWHERE: AtomicU64 = AtomicU64::new(0);

/// The grid's counts for the summary: (lamps served, candidates over them, meshes filed,
/// of them listed for every light); the first two start anew.
pub fn take_grid_counts() -> (u64, u64, u64, u64) {
    (SERVED.swap(0, Relaxed), CANDIDATES.swap(0, Relaxed), FILED.load(Relaxed), EVERYWHERE.load(Relaxed))
}

type FlashlightFilter = Or<(With<PlayerFlashlight>, With<PeerFlashlight>)>;

/// Whether any player or co-op flashlight currently has shadow maps enabled (#6218).
fn has_shadowed_flashlight(flashlights: &Query<(Option<&PointLight>, Option<&SpotLight>), FlashlightFilter>) -> bool {
    flashlights.iter().any(|(p, s)| p.is_some_and(|l| l.shadow_maps_enabled) || s.is_some_and(|l| l.shadow_maps_enabled))
}

/// Run the caster grid whenever lamp shadows are live, a shadowed player/co-op flashlight
/// exists, or stale candidates remain to clear (#6218). Unshadowed flashlights never wake
/// or build the grid.
fn casters_needed(
    settings: Res<LightShadows>,
    idle: Res<LightShadowsIdle>,
    flashlights: Query<(Option<&PointLight>, Option<&SpotLight>), FlashlightFilter>,
    out: Res<NvfShadowCasterCandidates>,
) -> bool {
    crate::light_shadows::live(settings, idle) || has_shadowed_flashlight(&flashlights) || !out.lights.is_empty()
}

pub struct LightShadowCastersPlugin;

impl Plugin for LightShadowCastersPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var("NVF_CASTER_LISTS").is_ok_and(|v| v.trim() == "0") {
            info!("light shadows: NVF_CASTER_LISTS=0, a lamp's casters are looked for in whole cells");
            app.insert_resource(WholeCells);
        }
        app.init_resource::<NvfShadowCasterCandidates>().add_systems(
            PostUpdate,
            caster_candidates
                .after(crate::light_shadows::ChooseLamps)
                .after(TransformSystems::Propagate)
                .after(VisibilitySystems::CalculateBounds)
                // A spot light's list is made for the frustum Bevy tests it with.
                .after(SimulationLightSystems::UpdateLightFrusta)
                .before(SimulationLightSystems::CheckLightVisibility)
                // Runs while lamp shadows are active or a flashlight is spawned (and once
                // after both turn off to clear candidates so bevy_light culls as upstream).
                .run_if(casters_needed),
        );
    }
}

type Meshes<'a> = (Entity, &'a GlobalTransform, Option<&'a Aabb>, Has<NoFrustumCulling>);

type ChangedMeshes = (
    With<Mesh3d>,
    Without<crate::grass::GrassChunk>,
    Or<(Changed<GlobalTransform>, Changed<Aabb>, Added<NoFrustumCulling>)>,
);

type FlashlightLights<'a> = (Entity, &'a GlobalTransform, Option<&'a PointLight>, Option<&'a SpotLight>);

/// A mesh's bounds' centre and bounding radius in the world, and whether it is bounded
/// (culled by its bounds).
fn bounds(t: &GlobalTransform, aabb: Option<&Aabb>, no_culling: bool) -> (Vec3, f32, bool) {
    match aabb {
        Some(a) if !no_culling => {
            // The farthest corner, also of a box that its parents' scales made oblique.
            let (m, h) = (t.affine().matrix3, a.half_extents);
            let (x, y, z) = (m.x_axis * h.x, m.y_axis * h.y, m.z_axis * h.z);
            let radius = [x + y + z, x + y - z, x - y + z, y + z - x].into_iter().fold(0.0, |r: f32, c| r.max(c.length()));
            (t.transform_point(Vec3::from(a.center)), radius, true)
        }
        _ => (t.translation(), 0.0, false),
    }
}

/// The lists given to the lights, and what they were made for.
#[derive(Default)]
struct Lists {
    /// As [`WholeCells`].
    whole: bool,
    kept: EntityHashMap<List>,
    since: Option<Instant>,
    frames: u32,
    nanoseconds: u128,
    /// Lights served, lists kept, meshes listed and meshes in the cells around.
    counts: [usize; 4],
}

struct List {
    reach: Reach,
    version: u64,
    around: usize,
    /// Its light draws this frame.
    used: bool,
}

impl Lists {
    fn has(&self, light: Entity) -> bool {
        self.kept.get(&light).is_some_and(|l| l.used)
    }

    /// Give `light` its meshes: those it had when it reaches as far as it did and no mesh changed.
    fn give(&mut self, grid: &CasterGrid, light: Entity, reach: Reach, out: &mut EntityHashMap<Vec<Entity>>) {
        let list = out.entry(light).or_default();
        let kept = self.kept.entry(light).or_insert(List { reach, version: u64::MAX, around: 0, used: true });
        kept.used = true;
        let same = !self.whole && kept.version == grid.version && kept.reach == reach;
        if !same {
            list.clear();
            kept.around = if self.whole {
                grid.candidates(reach.centre, reach.range, list);
                list.len()
            } else {
                grid.reaching(&reach, list)
            };
            (kept.reach, kept.version) = (reach, grid.version);
        }
        SERVED.fetch_add(1, Relaxed);
        CANDIDATES.fetch_add(list.len() as u64, Relaxed);
        for (count, n) in self.counts.iter_mut().zip([1, usize::from(same), list.len(), kept.around]) {
            *count += n;
        }
    }

    /// Take the lists of the lights that did not draw this frame.
    fn finish(&mut self, out: &mut EntityHashMap<Vec<Entity>>) {
        self.kept.retain(|light, list| {
            if !list.used {
                out.remove(light);
            }
            std::mem::take(&mut list.used)
        });
    }

    fn log(&mut self, started: Instant) {
        self.frames += 1;
        self.nanoseconds += started.elapsed().as_nanos();
        if self.since.get_or_insert(started).elapsed().as_secs_f32() < 5.0 {
            return;
        }
        let [lights, kept, listed, around] = self.counts;
        info!(
            "less cpu, shadow casters: {} {:.1} us a frame to list, {:.1} lights a frame, {kept} of {lights} lists kept, {:.0} of {:.0} meshes around a light to test",
            if self.whole { "cells" } else { "spheres" },
            self.nanoseconds as f64 / 1000.0 / f64::from(self.frames),
            lights as f64 / f64::from(self.frames),
            listed as f64 / lights.max(1) as f64,
            around as f64 / lights.max(1) as f64,
        );
        *self = Self { whole: self.whole, kept: std::mem::take(&mut self.kept), since: Some(Instant::now()), ..default() };
    }
}

/// Keep the grid up to date and give each drawing lamp its candidates.
#[allow(clippy::too_many_arguments)]
fn caster_candidates(
    settings: Res<LightShadows>,
    hold: Res<HoldLightShadowMaps>,
    mut out: ResMut<NvfShadowCasterCandidates>,
    (mut grid, mut lists, whole): (Local<Option<CasterGrid>>, Local<Lists>, Option<Res<WholeCells>>),
    all: Query<Meshes, (With<Mesh3d>, Without<crate::grass::GrassChunk>)>,
    changed: Query<Meshes, ChangedMeshes>,
    (mut gone, mut unbounded, mut culled): (RemovedComponents<Mesh3d>, RemovedComponents<Aabb>, RemovedComponents<NoFrustumCulling>),
    lights: Query<(&GlobalTransform, Option<&PointLight>, Option<&SpotLight>)>,
    frusta: Query<&Frustum, With<SpotLight>>,
    flashlights: Query<FlashlightLights, FlashlightFilter>,
) {
    let started = Instant::now();
    lists.whole = whole.is_some();
    let shadowed_flashlight = flashlights
        .iter()
        .any(|(_, _, p, s)| p.is_some_and(|l| l.shadow_maps_enabled) || s.is_some_and(|l| l.shadow_maps_enabled));
    let want_grid = (settings.choice != 0 || shadowed_flashlight) && grid_on();
    if !want_grid {
        // Off: no grid; switched on again it is built anew.
        *grid = None;
        lists.kept.clear();
        if !out.lights.is_empty() {
            out.lights.clear();
        }
        gone.clear();
        unbounded.clear();
        culled.clear();
        return;
    }
    if let Some(g) = grid.as_mut() {
        for e in gone.read() {
            g.remove(e);
        }
        for (e, t, aabb, no_culling) in &changed {
            let (c, r, b) = bounds(t, aabb, no_culling);
            g.place(e, c, r, b);
        }
        // Bounds or culling taken away: filed again by what is left.
        for e in unbounded.read().chain(culled.read()) {
            if let Ok((e, t, aabb, no_culling)) = all.get(e) {
                let (c, r, b) = bounds(t, aabb, no_culling);
                g.place(e, c, r, b);
            }
        }
    } else {
        gone.clear();
        unbounded.clear();
        culled.clear();
        let mut g = CasterGrid::default();
        for (e, t, aabb, no_culling) in &all {
            let (c, r, b) = bounds(t, aabb, no_culling);
            g.place(e, c, r, b);
        }
        *grid = Some(g);
        lists.kept.clear();
        out.lights.clear();
    }
    let Some(grid) = grid.as_ref() else { return };
    let (filed, everywhere) = grid.counts();
    FILED.store(filed as u64, Relaxed);
    EVERYWHERE.store(everywhere as u64, Relaxed);
    // The lamps drawing this frame (shadows switched on, a slot of the game's): looked up by
    // the slots (a few dozen), not by going over every entity with a place.
    let out = &mut *out;
    let reach = |e: Entity, t: &GlobalTransform, range: f32, spot: bool| Reach { centre: t.translation(), range, frustum: frusta.get(e).ok().filter(|_| spot).copied() };
    if settings.choice != 0 {
        // (The far texture's lamps too: left out until 2026-11-25, they fell back to the search
        // of every caster on each draw.)
        for &e in hold.slots.keys().chain(hold.far_slots.keys()).chain(hold.spot_slots.keys()) {
            let Ok((t, point, spot)) = lights.get(e) else { continue };
            let (on, range) = match (point, spot) {
                (Some(p), _) if hold.slots.contains_key(&e) || hold.far_slots.contains_key(&e) => (p.shadow_maps_enabled, p.range),
                (None, Some(s)) if hold.spot_slots.contains_key(&e) => (s.shadow_maps_enabled, s.range),
                _ => continue,
            };
            if !on {
                continue;
            }
            lists.give(grid, e, reach(e, t, range, point.is_none()), &mut out.lights);
        }
    }
    // #6218: player and co-op flashlights also use the spatial caster grid so Bevy does not
    // scan every loaded world caster against the flashlight frustum(s) every frame.
    for (e, t, point, spot) in &flashlights {
        if lists.has(e) {
            continue;
        }
        let (on, range) = match (point, spot) {
            (Some(p), _) => (p.shadow_maps_enabled, p.range),
            (None, Some(s)) => (s.shadow_maps_enabled, s.range),
            _ => continue,
        };
        if !on {
            continue;
        }
        lists.give(grid, e, reach(e, t, range, point.is_none()), &mut out.lights);
    }
    lists.finish(&mut out.lights);
    if nvf_less_cpu_stats() {
        lists.log(started);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(n: u32) -> Entity {
        Entity::from_raw_u32(n).unwrap()
    }

    #[test]
    fn a_lamp_gets_every_mesh_whose_bounds_can_reach_its_light() {
        let mut g = CasterGrid::default();
        // A lattice of small meshes, a building and an unbounded mesh.
        let mut meshes = Vec::new();
        let mut n = 1;
        for x in (-6000..=6000).step_by(300) {
            for z in (-3000..=3000).step_by(300) {
                let c = Vec3::new(x as f32, 50.0, z as f32);
                let r = if n % 7 == 0 { MARGIN } else { 20.0 };
                g.place(e(n), c, r, true);
                meshes.push((e(n), c, r));
                n += 1;
            }
        }
        g.place(e(90_000), Vec3::new(9000.0, 0.0, 0.0), 2000.0, true);
        g.place(e(90_001), Vec3::ZERO, 0.0, false);
        assert_eq!(g.counts(), (meshes.len() + 2, 2));
        for (light, range) in [(Vec3::new(100.0, 200.0, -50.0), 600.0), (Vec3::new(-5100.0, 0.0, 2900.0), 1000.0), (Vec3::new(3000.0, 900.0, 0.0), 300.0)] {
            let mut list = Vec::new();
            g.candidates(light, range, &mut list);
            let sphere = Sphere { center: light.into(), radius: range };
            for (m, c, r) in &meshes {
                if Vec3::from(sphere.center).distance(*c) <= range + r {
                    assert!(list.contains(m), "{m} at {c} missed by the light at {light}");
                }
            }
            assert!(list.contains(&e(90_000)) && list.contains(&e(90_001)), "the large and the unbounded for every light");
            let mut unique = list.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), list.len(), "each once");
            assert!(list.len() < meshes.len() / 4, "only the cells around: {} of {}", list.len(), meshes.len());
        }
    }

    #[test]
    fn a_mesh_moved_removed_or_grown_is_filed_again() {
        let mut g = CasterGrid::default();
        g.place(e(1), Vec3::new(10.0, 0.0, 10.0), 5.0, true);
        g.place(e(1), Vec3::new(20.0, 0.0, 10.0), 5.0, true);
        assert_eq!(g.counts(), (1, 0), "moved within its cell: still one");
        g.place(e(1), Vec3::new(5000.0, 0.0, 10.0), 5.0, true);
        let mut near = Vec::new();
        g.candidates(Vec3::ZERO, 500.0, &mut near);
        assert!(near.is_empty(), "moved away");
        g.place(e(1), Vec3::new(5000.0, 0.0, 10.0), MARGIN + 1.0, true);
        g.candidates(Vec3::ZERO, 500.0, &mut near);
        assert_eq!(near, vec![e(1)], "grown past the margin: everywhere");
        g.remove(e(1));
        assert_eq!(g.counts(), (0, 0));
        g.remove(e(1));
        assert_eq!(g.counts(), (0, 0), "removing twice is harmless");
        assert_eq!(cell_of(Vec3::new(-1.0, 0.0, CELL)), IVec3::new(-1, 0, 1));
    }

    #[test]
    fn bounds_follow_the_mesh_and_unculled_meshes_are_unbounded() {
        let t = GlobalTransform::from(Transform::from_xyz(100.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)));
        let aabb = Aabb::from_min_max(Vec3::new(-1.0, -1.0, -1.0), Vec3::new(3.0, 1.0, 1.0));
        let (c, r, b) = bounds(&t, Some(&aabb), false);
        assert!((c - Vec3::new(102.0, 0.0, 0.0)).length() < 1e-4 && (r - 2.0 * 6f32.sqrt()).abs() < 1e-4 && b);
        assert!(!bounds(&t, Some(&aabb), true).2, "NoFrustumCulling");
        assert!(!bounds(&t, None, false).2, "no bounds");
    }

    #[test]
    fn flashlight_gets_grid_candidates_even_with_lamp_shadows_off() {
        let mut app = App::new();
        app.insert_resource(LightShadows { choice: 0 });
        app.init_resource::<LightShadowsIdle>();
        app.init_resource::<HoldLightShadowMaps>();
        app.init_resource::<NvfShadowCasterCandidates>();
        app.add_systems(Update, caster_candidates.run_if(casters_needed));

        let near_mesh = app
            .world_mut()
            .spawn((Mesh3d::default(), GlobalTransform::from_xyz(100.0, 0.0, 0.0), Aabb::from_min_max(Vec3::splat(-10.0), Vec3::splat(10.0))))
            .id();
        let far_mesh = app
            .world_mut()
            .spawn((Mesh3d::default(), GlobalTransform::from_xyz(9000.0, 0.0, 0.0), Aabb::from_min_max(Vec3::splat(-10.0), Vec3::splat(10.0))))
            .id();
        let flashlight = app
            .world_mut()
            .spawn((PlayerFlashlight, SpotLight { range: 1200.0, shadow_maps_enabled: true, ..default() }, GlobalTransform::from_xyz(0.0, 0.0, 0.0)))
            .id();

        app.update();
        let out = app.world().resource::<NvfShadowCasterCandidates>();
        let list = out.lights.get(&flashlight).expect("flashlight receives candidates");
        assert!(list.contains(&near_mesh), "near caster included");
        assert!(!list.contains(&far_mesh), "far caster excluded");

        // Despawning the flashlight with ALCS off runs one wind-down pass to clear candidates.
        app.world_mut().despawn(flashlight);
        app.update();
        assert!(app.world().resource::<NvfShadowCasterCandidates>().lights.is_empty());

        // An unshadowed Pip-Boy light never wakes the grid when ALCS is off.
        let unshadowed = app
            .world_mut()
            .spawn((PlayerFlashlight, PointLight { range: 1200.0, shadow_maps_enabled: false, ..default() }, GlobalTransform::from_xyz(0.0, 0.0, 0.0)))
            .id();
        app.update();
        assert!(app.world().resource::<NvfShadowCasterCandidates>().lights.is_empty());
        app.world_mut().despawn(unshadowed);
    }

    #[test]
    fn grass_chunks_are_excluded_from_local_lamp_caster_candidates() {
        let mut app = App::new();
        app.insert_resource(LightShadows { choice: 1 });
        let mut hold = HoldLightShadowMaps::default();
        let lamp = app
            .world_mut()
            .spawn((
                GlobalTransform::from(Transform::from_xyz(0.0, 100.0, 0.0)),
                PointLight { shadow_maps_enabled: true, range: 600.0, ..default() },
            ))
            .id();
        hold.slots.insert(lamp, 0);
        app.insert_resource(hold);
        app.init_resource::<NvfShadowCasterCandidates>();
        app.add_systems(Update, caster_candidates);

        let prop = app
            .world_mut()
            .spawn((
                Mesh3d::default(),
                GlobalTransform::from(Transform::from_xyz(50.0, 0.0, 0.0)),
                Aabb::from_min_max(Vec3::splat(-20.0), Vec3::splat(20.0)),
            ))
            .id();
        let grass = app
            .world_mut()
            .spawn((
                Mesh3d::default(),
                crate::grass::GrassChunk::test_stub(),
                GlobalTransform::from(Transform::from_xyz(0.0, 0.0, 0.0)),
                Aabb::from_min_max(Vec3::splat(-1024.0), Vec3::splat(1024.0)),
            ))
            .id();

        // Initial grid build (`all` query).
        app.update();
        let out = app.world().resource::<NvfShadowCasterCandidates>();
        let list = out.lights.get(&lamp).expect("lamp candidates populated");
        assert!(list.contains(&prop), "normal mesh within lamp range is included");
        assert!(!list.contains(&grass), "GrassChunk must stay out of local lamp shadow cubemaps");

        // Incremental update (`changed` query) after spawning another GrassChunk.
        let grass2 = app
            .world_mut()
            .spawn((
                Mesh3d::default(),
                crate::grass::GrassChunk::test_stub(),
                GlobalTransform::from(Transform::from_xyz(20.0, 0.0, 20.0)),
                Aabb::from_min_max(Vec3::splat(-1024.0), Vec3::splat(1024.0)),
            ))
            .id();
        app.update();
        let list = app.world().resource::<NvfShadowCasterCandidates>().lights.get(&lamp).unwrap();
        assert!(list.contains(&prop));
        assert!(!list.contains(&grass) && !list.contains(&grass2), "incremental GrassChunk updates stay excluded");
    }

    /// A prop and a grass chunk beside a light, both casters bevy_light's
    /// `check_point_light_mesh_visibility` takes without its frustum tests
    /// (`NoFrustumCulling`), so only which casters it may consider decides.
    fn prop_and_grass(world: &mut World) -> (Entity, Entity) {
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let caster = |x: f32| {
            (
                Mesh3d::default(),
                InheritedVisibility::VISIBLE,
                ViewVisibility::default(),
                GlobalTransform::from(Transform::from_xyz(x, 0.0, 0.0)),
                Aabb::from_min_max(Vec3::splat(-20.0), Vec3::splat(20.0)),
                NoFrustumCulling,
            )
        };
        let prop = world.spawn(caster(50.0)).id();
        let grass = world.spawn((caster(0.0), crate::grass::GrassChunk::test_stub())).id();
        (prop, grass)
    }

    #[test]
    fn grass_stays_out_of_the_flashlights_shadow_map() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::light::{check_point_light_mesh_visibility, NvfShadowLightsShown};
        // The flashlight: a shadowed spot light with no lamp slot, so no candidates; bevy_light
        // searches every caster for it (`NvfShadowLightsShown` stands in for a camera seeing it).
        let mut world = World::new();
        let (prop, grass) = prop_and_grass(&mut world);
        let flashlight = world
            .spawn((GlobalTransform::from(Transform::from_xyz(0.0, 100.0, 0.0)), SpotLight { shadow_maps_enabled: true, range: 1400.0, ..default() }))
            .id();
        world.init_resource::<NvfShadowCasterCandidates>();
        world.insert_resource(NvfShadowLightsShown { lights: [flashlight].into_iter().collect() });
        world.run_system_once(check_point_light_mesh_visibility).unwrap();
        let seen = &world.get::<bevy::camera::visibility::VisibleMeshEntities>(flashlight).unwrap().entities;
        assert!(seen.contains(&prop), "a prop by the flashlight casts into its map: {seen:?}");
        assert!(!seen.contains(&grass), "grass casts for the sun and the moon only (#6075): {seen:?}");
    }

    #[test]
    fn grass_stays_out_of_lamp_maps_with_the_grid_off_or_listed() {
        use bevy::camera::visibility::CubemapVisibleEntities;
        use bevy::ecs::system::RunSystemOnce;
        use bevy::light::{check_point_light_mesh_visibility, NvfShadowLightsShown};
        for listed in [false, true] {
            let mut world = World::new();
            let (prop, grass) = prop_and_grass(&mut world);
            let lamp = world
                .spawn((GlobalTransform::from(Transform::from_xyz(0.0, 100.0, 0.0)), PointLight { shadow_maps_enabled: true, range: 600.0, ..default() }))
                .id();
            // `NVF_LIGHT_SHADOW_CASTER_GRID=0` leaves the candidates empty (bevy_light's search
            // of every caster); a list naming the grass anyway must not bring it in either.
            let mut candidates = NvfShadowCasterCandidates::default();
            if listed {
                candidates.lights.insert(lamp, vec![prop, grass]);
            }
            world.insert_resource(candidates);
            world.insert_resource(NvfShadowLightsShown { lights: [lamp].into_iter().collect() });
            world.run_system_once(check_point_light_mesh_visibility).unwrap();
            let faces = world.get::<CubemapVisibleEntities>(lamp).unwrap();
            assert!(faces.iter().all(|f| f.entities.contains(&prop)), "listed={listed}: the prop casts on every face");
            assert!(faces.iter().all(|f| !f.entities.contains(&grass)), "listed={listed}: grass casts into no lamp map (#6075)");
        }
    }

    /// Numbers that repeat from run to run.
    struct Dice(u64);
    impl Dice {
        fn between(&mut self, a: f32, b: f32) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            a + (b - a) * ((self.0 >> 40) as f32 / (1u64 << 24) as f32)
        }
        fn below(&mut self, n: usize) -> usize {
            self.between(0.0, n as f32) as usize % n
        }
        /// A place in the hall, turned and stretched any way, sometimes oblique.
        fn place(&mut self) -> GlobalTransform {
            let one = |d: &mut Self| {
                Transform::from_xyz(d.between(-2500.0, 2500.0), d.between(-400.0, 400.0), d.between(-2500.0, 2500.0))
                    .with_rotation(Quat::from_euler(EulerRot::YXZ, d.between(-3.0, 3.0), d.between(-1.5, 1.5), d.between(-3.0, 3.0)))
                    .with_scale(Vec3::new(d.between(0.3, 2.0), d.between(0.3, 2.0), d.between(0.3, 2.0)))
            };
            let first = one(self);
            GlobalTransform::from(first) * Transform::from_rotation(one(self).rotation)
        }
    }

    /// Lamps and a flashlight among many meshes, and Bevy's search for their casters.
    fn hall(meshes: usize) -> (World, Schedule, Dice, Vec<Entity>, Vec<Entity>) {
        use bevy::light::{check_point_light_mesh_visibility, update_point_light_frusta, update_spot_light_frusta, NvfShadowLightsShown};
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let (mut world, mut dice) = (World::new(), Dice(9));
        let shapes: Vec<Entity> = (0..meshes)
            .map(|i| {
                let half = if i % 50 == 0 { 700.0 } else { 60.0 };
                let half = Vec3::new(dice.between(1.0, half), dice.between(1.0, half), dice.between(1.0, half));
                let mut e = world.spawn((Mesh3d::default(), InheritedVisibility::VISIBLE, ViewVisibility::default(), dice.place(), Aabb::from_min_max(-half, half)));
                if i % 97 == 0 {
                    e.insert(NoFrustumCulling);
                }
                e.id()
            })
            .collect();
        let mut hold = HoldLightShadowMaps::default();
        let mut lights = Vec::new();
        for i in 0..4 {
            let e = world.spawn((PointLight { shadow_maps_enabled: true, range: 300.0 + 150.0 * i as f32, ..default() }, dice.place())).id();
            hold.slots.insert(e, i);
            lights.push(e);
        }
        let place = GlobalTransform::from(Transform::from_translation(dice.place().translation()));
        lights.push(world.spawn((PlayerFlashlight, SpotLight { shadow_maps_enabled: true, range: 1400.0, outer_angle: 0.5, ..default() }, place)).id());
        world.insert_resource(LightShadows { choice: 1 });
        world.insert_resource(hold);
        world.init_resource::<NvfShadowCasterCandidates>();
        world.insert_resource(NvfShadowLightsShown { lights: lights.iter().copied().collect() });
        let mut schedule = Schedule::default();
        schedule.add_systems((update_point_light_frusta, update_spot_light_frusta, caster_candidates, check_point_light_mesh_visibility).chain());
        (world, schedule, dice, shapes, lights)
    }

    /// The meshes Bevy found for each light, by face.
    fn found(world: &World, lights: &[Entity]) -> Vec<Vec<Entity>> {
        use bevy::camera::visibility::{CubemapVisibleEntities, VisibleMeshEntities};
        let of = |e: &Entity| match world.get::<PointLight>(*e) {
            Some(_) => world.get::<CubemapVisibleEntities>(*e).unwrap().iter().map(|f| f.entities.clone()).collect(),
            None => vec![world.get::<VisibleMeshEntities>(*e).unwrap().entities.clone()],
        };
        lights.iter().flat_map(of).collect()
    }

    /// With meshes and lights that move, come and go, or rest: Bevy finds the very casters it
    /// finds by searching every mesh, and a list that was kept is the one made anew.
    #[test]
    fn the_lists_lose_no_caster_and_a_kept_one_is_as_new() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, mut schedule, mut dice, mut shapes, lights) = hall(1500);
        let (mut kept, mut casters, mut before) = (0, 0, Vec::new());
        for frame in 0..160 {
            // Every other frame rests.
            for _ in 0..if frame % 2 == 0 { 1 + dice.below(4) } else { 0 } {
                let which = dice.below(shapes.len());
                let e = shapes[which];
                match dice.below(8) {
                    0 | 1 => _ = world.entity_mut(e).insert(dice.place()),
                    // A step within its cell.
                    2 => {
                        let t = world.get::<GlobalTransform>(e).unwrap().compute_transform();
                        world.entity_mut(e).insert(GlobalTransform::from(t.with_translation(t.translation + Vec3::X * 30.0)));
                    }
                    3 => {
                        world.despawn(e);
                        shapes.swap_remove(which);
                    }
                    4 => _ = world.entity_mut(e).insert(Aabb::from_min_max(Vec3::splat(-90.0), Vec3::splat(200.0))),
                    5 => _ = world.entity_mut(e).insert(NoFrustumCulling),
                    6 => _ = world.entity_mut(e).remove::<NoFrustumCulling>(),
                    _ => {
                        let light = lights[dice.below(lights.len())];
                        world.entity_mut(light).insert(GlobalTransform::from(dice.place().compute_transform().with_scale(Vec3::ONE)));
                    }
                }
            }
            schedule.run(&mut world);
            let ours = found(&world, &lights);
            let given = world.remove_resource::<NvfShadowCasterCandidates>().unwrap();
            world.run_system_once(bevy::light::check_point_light_mesh_visibility).unwrap();
            assert!(ours == found(&world, &lights), "frame {frame}: other casters than the search of every mesh finds");
            casters += ours.iter().map(Vec::len).sum::<usize>();
            // Made anew, with a grid of its own.
            world.init_resource::<NvfShadowCasterCandidates>();
            world.run_system_once(caster_candidates).unwrap();
            let anew = world.remove_resource::<NvfShadowCasterCandidates>().unwrap();
            assert_eq!((given.lights.len(), anew.lights.len()), (lights.len(), lights.len()));
            let sorted = |c: &NvfShadowCasterCandidates| lights.iter().map(|e| c.lights[e].iter().copied().collect::<std::collections::BTreeSet<_>>()).collect::<Vec<_>>();
            let now = sorted(&given);
            assert!(now == sorted(&anew), "frame {frame}: a kept list is not the one made anew");
            assert!(given.lights.values().all(|l| l.len() < shapes.len() / 2), "not every mesh");
            kept += usize::from(now == before);
            before = now;
            world.insert_resource(given);
        }
        assert!(casters > 10_000 && kept >= 80, "{casters} casters, {kept} frames at rest");
    }

    #[test]
    fn a_list_is_made_again_only_when_its_light_or_a_mesh_changed() {
        let mut g = CasterGrid::default();
        (1..40).for_each(|n| g.place(e(n), Vec3::new(n as f32 * 20.0, 0.0, 0.0), 5.0, true));
        let (mut lists, mut out) = (Lists::default(), EntityHashMap::default());
        let lamp = e(1000);
        let at = |x: f32| Reach { centre: Vec3::new(x, 0.0, 0.0), range: 100.0, frustum: None };
        let mut give = |g: &CasterGrid, reach: Reach| {
            let kept = lists.counts[1];
            lists.give(g, lamp, reach, &mut out);
            lists.finish(&mut out);
            (lists.counts[1] > kept, out[&lamp].len())
        };
        assert_eq!(give(&g, at(0.0)), (false, 5));
        assert_eq!(give(&g, at(0.0)), (true, 5));
        assert_eq!(give(&g, at(20.0)), (false, 6), "the light moved");
        g.place(e(1), Vec3::new(20.0, 0.0, 0.0), 5.0, true);
        assert_eq!(give(&g, at(20.0)), (true, 6), "filed as it was");
        g.place(e(1), Vec3::new(20.0, 500.0, 0.0), 5.0, true);
        assert_eq!(give(&g, at(20.0)), (false, 5), "a mesh moved within its cell");
        g.remove(e(2));
        assert_eq!(give(&g, at(20.0)), (false, 4), "a mesh went");
        // A light that stops drawing loses its list.
        lists.finish(&mut out);
        assert!(out.is_empty() && lists.kept.is_empty());
    }

    /// What the flashlight and four lamps cost, Bevy's search included.
    #[test]
    #[ignore = "a measurement"]
    fn cost_of_the_caster_lists() {
        for (whole, moving) in [(true, false), (false, false), (true, true), (false, true), (true, false), (false, false), (true, true), (false, true)] {
            let (mut world, mut schedule, mut dice, shapes, lights) = hall(4000);
            if whole {
                world.insert_resource(WholeCells);
            }
            (0..20).for_each(|_| schedule.run(&mut world));
            let start = Instant::now();
            for _ in 0..500 {
                if moving {
                    // A few actors' worth of shapes, and the flashlight.
                    for &e in &shapes[..40] {
                        let t = *world.get::<GlobalTransform>(e).unwrap();
                        world.entity_mut(e).insert(GlobalTransform::from_translation(Vec3::Y * dice.between(-0.5, 0.5)) * t);
                    }
                    let t = Transform::from_rotation(Quat::from_rotation_y(dice.between(-3.0, 3.0)));
                    world.entity_mut(lights[4]).insert(GlobalTransform::from(t));
                }
                schedule.run(&mut world);
            }
            let us = start.elapsed().as_secs_f64() * 1e6 / 500.0;
            let listed: usize = world.resource::<NvfShadowCasterCandidates>().lights.values().map(Vec::len).sum();
            println!("{}, {}: {us:.1} us a frame, {listed} meshes to test", if whole { "whole cells" } else { "spheres" }, if moving { "moving" } else { "resting" });
        }
    }
}
