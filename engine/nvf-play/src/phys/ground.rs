//! Optional experiment for approaching an exterior border. Build only the LAND
//! triangle mesh, one job at a time. Actual cell loading still reads the current
//! records, builds the surface and prepares every reference in the usual order.
use super::{PhysCell, PhysState, PlayData, Space, CELL_SIZE, cell_of};
use bevy::tasks::{Task, futures::check_ready};
use fnv_phys::{PhysParams, PreparedTerrain};
use fnv_world::land_surface::{Surface, SurfaceSpec, block_of, land_ids, load_heights};
use nvf_assets::read_pool::{ReadClass, ReadPriority, spawn_at};
use std::sync::OnceLock;

type Grid = (i32, i32);
const START: f32 = 1024.0;
const STOP: f32 = 256.0;

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("NVF_PHYS_GROUND_AHEAD").is_ok_and(|s| s.trim() == "1"))
}

/// The collision vertices use only side, spacing and the row-major heights.
/// Side determines spacing and triangle order. Compare every height bit, even
/// the sign of zero. The builder additionally uses the world units and grid.
pub(super) struct Ready {
    side: usize,
    heights: Vec<f32>,
    units: u32,
    terrain: PreparedTerrain,
}

impl Ready {
    fn build(params: &PhysParams, grid: Grid, s: &Surface) -> Self {
        Self {
            side: s.side(),
            heights: s.heights().to_vec(),
            units: params.units_per_metre.to_bits(),
            terrain: PreparedTerrain::from_surface(params, grid, s),
        }
    }

    pub(super) fn checked(self, params: &PhysParams, grid: Grid, s: &Surface) -> Option<PreparedTerrain> {
        if self.terrain.grid == grid && self.side == s.side() && self.units == params.units_per_metre.to_bits()
            && self.heights.len() == s.heights().len()
            && self.heights.iter().zip(s.heights()).all(|(a, b)| a.to_bits() == b.to_bits())
        {
            Some(self.terrain)
        } else {
            None
        }
    }
}

/// The two most recent outdoor travel centres or emergency underfoot loads.
/// Keep no reference state. Cloning the builder shares its immutable triangle
/// mesh with the live collider. Once unloaded, two 129-wide meshes plus heights
/// retain about 9 MiB per place at most. Off by default.
#[derive(Default)]
pub(super) struct Arrivals(Vec<Ready>);

impl Arrivals {
    pub(super) fn remember(&mut self, params: &PhysParams, p: &super::Prepared) {
        static KEEP: OnceLock<bool> = OnceLock::new();
        if !*KEEP.get_or_init(|| std::env::var("NVF_PLAY_TEST_KEEP_GROUND").ok().is_none_or(|s| s.trim() == "1")) {
            return;
        }
        let (PhysCell::Exterior(x, y), Some(s), Some(t)) = (p.cell, &p.surface, &p.terrain) else { return };
        if t.grid == (x, y) {
            self.save(params, s, t);
        }
    }

    fn save(&mut self, params: &PhysParams, s: &Surface, t: &PreparedTerrain) {
        if s.side() > 129 {
            return;
        }
        self.0.retain(|r| r.terrain.grid != t.grid);
        if self.0.len() == 2 {
            self.0.remove(0);
        }
        self.0.push(Ready {
            side: s.side(),
            heights: s.heights().to_vec(),
            units: params.units_per_metre.to_bits(),
            terrain: t.clone(),
        });
    }

    /// One use. The ordinary loader reconstructs the current surface and
    /// Ready::checked rejects stale heights, resolution, units or coordinates.
    pub(super) fn take(&mut self, cell: PhysCell) -> Option<Ready> {
        let PhysCell::Exterior(x, y) = cell else { return None };
        let at = self.0.iter().position(|r| r.terrain.grid == (x, y))?;
        Some(self.0.remove(at))
    }
}

/// A movement towards the nearest border. Ignore a teleport and leave the
/// last part of the approach to urgent loading. Ties choose the x edge.
fn direction(c: Grid, last: [f32; 3], feet: [f32; 3]) -> Option<Grid> {
    let dx = feet[0] - last[0];
    let dy = feet[1] - last[1];
    if dx.abs().max(dy.abs()) > 128.0 {
        return None;
    }
    let x = feet[0] - c.0 as f32 * CELL_SIZE;
    let y = feet[1] - c.1 as f32 * CELL_SIZE;
    [(x, -dx, (-1, 0)), (CELL_SIZE - x, dx, (1, 0)), (y, -dy, (0, -1)), (CELL_SIZE - y, dy, (0, 1))]
        .into_iter()
        .filter(|&(distance, speed, _)| speed > 0.1 && (STOP..=START).contains(&distance))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, _, d)| d)
}

/// The new strip on the far side of the next 3x3 physics square.
fn strip(c: Grid, dir: Grid) -> [Grid; 3] {
    let n = super::cells::RADIUS + 1;
    [0, -1, 1].map(|i| (c.0 + n * dir.0 + i * dir.1, c.1 + n * dir.1 + i * dir.0))
}

#[derive(Default)]
pub(super) struct Ahead {
    last: Option<[f32; 3]>,
    centre: Option<Grid>,
    direction: Option<Grid>,
    next: usize,
    work: Vec<(Grid, Task<Option<Ready>>)>,
}

impl Ahead {
    pub(super) fn take(&mut self, cell: PhysCell) -> Option<Ready> {
        let PhysCell::Exterior(x, y) = cell else { return None };
        let at = self.work.iter().position(|(g, _)| *g == (x, y))?;
        // No blocking, even for the cell under the player.
        let (_, mut task) = self.work.swap_remove(at);
        check_ready(&mut task)?
    }

    fn candidate(&mut self, feet: [f32; 3]) -> Option<Grid> {
        let c = cell_of(feet[0], feet[1]);
        let last = self.last.replace(feet)?;
        if self.centre != Some(c) {
            self.work.clear();
            self.centre = Some(c);
            self.direction = None;
            self.next = 0;
        }
        let dir = direction(c, last, feet)?;
        if self.direction != Some(dir) {
            // A turn near a corner must not repeatedly cancel and restart the
            // same jobs. Stick to this edge until the player moves away.
            if let Some((x, y)) = self.direction {
                let mx = feet[0] - (c.0 as f32 + 0.5) * CELL_SIZE;
                let my = feet[1] - (c.1 as f32 + 0.5) * CELL_SIZE;
                if mx * x as f32 + my * y as f32 > CELL_SIZE * 0.5 - 1.5 * START {
                    return None;
                }
            }
            self.work.clear();
            self.direction = Some(dir);
            self.next = 0;
        }
        if self.next >= 3 || self.work.iter().any(|(_, job)| !job.is_finished()) {
            return None;
        }
        let grid = strip(c, dir)[self.next];
        self.next += 1;
        Some(grid)
    }
}

/// Only offered during ordinary movement, after real requests have taken any
/// ready meshes. No change to the loader queue, insertion budget or 3x3 plan.
pub(super) fn offer(phys: &mut PhysState, d: PlayData, feet: [f32; 3]) {
    if !enabled() || phys.space != Space::Exterior || phys.loader.pending().next().is_some() {
        return;
    }
    let Some(grid) = phys.ground.candidate(feet) else { return };
    if phys.cells.contains_key(&PhysCell::Exterior(grid.0, grid.1)) {
        return;
    }
    let Some(ws) = d.index.worldspaces.get(&phys.worldspace) else { return };
    let ids = land_ids(grid, |g| ws.grid.get(&g).and_then(|id| d.index.cells.get(id)).and_then(|cell| cell.land));
    if ids[1][1].is_none() {
        return;
    }
    let spec: SurfaceSpec = crate::smooth_terrain::spec();
    let params = phys.world.params;
    let (task, _) = spawn_at(ReadPriority::new(ReadClass::Far, u32::MAX), async move {
        // A failed prediction must never prevent the loader's normal
        // terrain_guarded fallback when the player reaches the cell.
        nvf_assets::guard::guarded(|| {
            let heights = load_heights(d.lo, d.schema, &ids, spec.is_smoothed());
            let Some(surface) = Surface::new(&block_of(&heights), spec) else { return Ok(None) };
            Ok(Some(Ready::build(&params, grid, &surface)))
        }).ok().flatten()
    });
    phys.ground.work.push((grid, task));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approaching_a_border_predicts_the_new_strip_only() {
        for c in [(0, 0), (-4, 19), (6, -8)] {
            let mut a = Ahead::default();
            let point = |distance: f32| [(c.0 + 1) as f32 * CELL_SIZE - distance, (c.1 as f32 + 0.5) * CELL_SIZE, 0.0];
            assert_eq!(a.candidate(point(1030.0)), None);
            assert_eq!(a.candidate(point(1030.0)), None);
            assert_eq!(a.candidate(point(1020.0)), Some((c.0 + 2, c.1)));
            assert_eq!(a.candidate(point(1018.0)), Some((c.0 + 2, c.1 - 1)));
            assert_eq!(a.candidate(point(1016.0)), Some((c.0 + 2, c.1 + 1)));
            assert_eq!(a.candidate(point(1014.0)), None);
            for dir in [(1,0),(-1,0),(0,1),(0,-1)] {
                let next = super::super::cells::wanted((c.0+dir.0, c.1+dir.1));
                let old = super::super::cells::wanted(c);
                let strip = strip(c,dir);
                assert_eq!(strip.len(), next.iter().filter(|p| !old.contains(p)).count());
                assert!(strip.iter().all(|p| next.contains(p) && !old.contains(p)));
            }
        }
    }

    #[test]
    fn no_standing_still_jumping_across_the_map_or_last_moment_jobs() {
        let c = (-1,-2);
        let point = |x| [x,-6028.,0.];
        assert_eq!(direction(c,point(-800.),point(-800.)),None);
        assert_eq!(direction(c,point(-10000.),point(-700.)),None);
        assert_eq!(direction(c,point(-256.),point(-239.)),None);
        assert_eq!(direction(c,point(-700.),point(-704.)),None);
        assert_eq!(direction(c,point(-700.),point(-698.)),Some((1,0)));
    }

    #[test]
    fn arrival_land_is_bounded_consumed_and_checked_again() {
        let params = PhysParams::default();
        let mut cache = Arrivals::default();
        let mut heights = vec![0.; fnv_world::land::SIDE.pow(2)];
        let s = Surface::stored(&heights);
        for x in [5, 6, 5, 7] {
            let t = PreparedTerrain::from_surface(&params, (x, -8), &s);
            cache.save(&params, &s, &t);
        }
        assert_eq!(cache.0.len(), 2);
        assert!(cache.take(PhysCell::Interior(5)).is_none());
        assert!(cache.take(PhysCell::Exterior(6, -8)).is_none());
        let hit = cache.take(PhysCell::Exterior(5, -8)).unwrap();
        assert!(hit.checked(&params, (5, -8), &s).is_some());
        assert!(cache.take(PhysCell::Exterior(5, -8)).is_none());
        heights[25] = -0.0;
        let last = cache.take(PhysCell::Exterior(7, -8)).unwrap();
        assert!(last.checked(&params, (7, -8), &Surface::stored(&heights)).is_none());
        assert!(cache.0.is_empty());
    }

    #[test]
    fn the_real_surface_and_world_units_must_match() {
        let params = PhysParams::default();
        let grid = (2,-5);
        let flat = vec![0.; fnv_world::land::SIDE.pow(2)];
        let source = Surface::stored(&flat);
        let first = || Ready::build(&params,grid,&source);
        assert!(first().checked(&params,grid,&source).is_some());
        assert!(first().checked(&params,(3,-5),&source).is_none());
        let mut changed = flat;
        changed[22] = -0.0;
        assert!(first().checked(&params,grid,&Surface::stored(&changed)).is_none());
        changed[22] = 0.1;
        assert!(first().checked(&params,grid,&Surface::stored(&changed)).is_none());
        let other = PhysParams { units_per_metre: 2. * params.units_per_metre, ..params };
        assert!(first().checked(&other,grid,&source).is_none());
    }
}
