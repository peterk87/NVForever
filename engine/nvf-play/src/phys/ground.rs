//! [design] Keep recently built collision meshes for return visits.
use fnv_phys::{PhysParams, PreparedTerrain};
use fnv_world::land_surface::Surface;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

type Grid = (i32, i32);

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
    #[cfg(test)]
    fn build(params: &PhysParams, grid: Grid, s: &Surface) -> Self {
        Self::of(params, s, PreparedTerrain::from_surface(params, grid, s))
    }

    /// `terrain` with what it was built from.
    fn of(params: &PhysParams, s: &Surface, terrain: PreparedTerrain) -> Self {
        Self { side: s.side(), heights: s.heights().to_vec(), units: params.units_per_metre.to_bits(), terrain }
    }

    /// Whether building the ground of `s` at `grid` now would give this one again.
    fn fits(&self, params: &PhysParams, grid: Grid, s: &Surface) -> bool {
        self.terrain.grid == grid && self.side == s.side() && self.units == params.units_per_metre.to_bits()
            && self.heights.len() == s.heights().len()
            && self.heights.iter().zip(s.heights()).all(|(a, b)| a.to_bits() == b.to_bits())
    }

    #[cfg(test)]
    fn checked(self, params: &PhysParams, grid: Grid, s: &Surface) -> Option<PreparedTerrain> {
        if self.fits(params, grid, s) { Some(self.terrain) } else { None }
    }
}

/// The squares kept while the machine is short of RAM, and until the game has said how many it has
/// room for ([`keep_ground`]): only those the player arrives on or stands on.
pub const FEW_SQUARES: usize = 2;
/// The most `NVF_GROUND_KEEP` may ask for, about 4.8 GB of ground.
const MOST_ASKED: usize = 1024;

/// Where a square's ground is wanted: its worldspace, and whether the player arrives on it or
/// stands on it already ([`FEW_SQUARES`]).
#[derive(Clone, Copy)]
pub(super) struct Wanted {
    pub(super) world: u32,
    pub(super) own: bool,
}

/// The ground of the squares prepared last, by worldspace and square, the longest unused first.
/// Only the finished ground is kept, no placed reference and nothing of a save. The records are
/// read again for every load and every height is compared before the ground is used
/// ([`Ready::fits`]), so a script or a mod that changes a square, another save or another
/// smoothing gets a new ground, which takes the old one's place here. A copy shares the triangles
/// with the live collider: one square costs its heights while it is loaded, and about 4.7 MB (129
/// a side) once it is not. Bounded by [`ROOM`], so by about 300 MB at 64 squares.
#[derive(Default)]
struct Kept(Vec<(u32, Arc<Ready>)>);

static KEPT: Mutex<Kept> = Mutex::new(Kept(Vec::new()));
/// How many squares may be kept now ([`keep_ground`]).
static ROOM: AtomicUsize = AtomicUsize::new(FEW_SQUARES);
/// Squares whose ground was used again, and those whose ground had to be built, for the log.
static USED_AGAIN: AtomicU32 = AtomicU32::new(0);
static BUILT: AtomicU32 = AtomicU32::new(0);

impl Kept {
    /// The ground kept for a square, which is now the one used last. It is not taken out: the way
    /// back may be walked any number of times.
    fn find(&mut self, world: u32, grid: Grid) -> Option<Arc<Ready>> {
        let at = self.0.iter().position(|(w, r)| *w == world && r.terrain.grid == grid)?;
        let hit = self.0.remove(at);
        let ready = hit.1.clone();
        self.0.push(hit);
        Some(ready)
    }

    /// Keep a square's ground instead of what was kept for it, `room` squares at most. What goes
    /// is given back, to be freed when the lock is not held.
    #[must_use]
    fn put(&mut self, world: u32, ready: Ready, room: usize) -> Vec<(u32, Arc<Ready>)> {
        let old = self.0.iter().position(|(w, r)| *w == world && r.terrain.grid == ready.terrain.grid);
        let mut gone: Vec<_> = old.map(|at| self.0.remove(at)).into_iter().collect();
        self.0.push((world, Arc::new(ready)));
        gone.extend(self.over(room));
        gone
    }

    /// Take out the longest unused over `room`.
    fn over(&mut self, room: usize) -> Vec<(u32, Arc<Ready>)> {
        let n = self.0.len().saturating_sub(room);
        self.0.drain(..n).collect()
    }
}

fn kept() -> std::sync::MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(|e| e.into_inner())
}

/// `NVF_PLAY_TEST_KEEP_GROUND=0` keeps none, to compare.
fn keeping() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    *KEEP.get_or_init(|| std::env::var("NVF_PLAY_TEST_KEEP_GROUND").ok().is_none_or(|s| s.trim() == "1"))
}

/// `NVF_GROUND_KEEP=<n>`: how many squares' ground is kept instead of what the machine has room
/// for (0: none).
fn asked() -> Option<usize> {
    static ASKED: OnceLock<Option<usize>> = OnceLock::new();
    *ASKED.get_or_init(|| squares_asked(std::env::var("NVF_GROUND_KEEP").ok().as_deref()))
}

fn squares_asked(text: Option<&str>) -> Option<usize> {
    text?.trim().parse::<usize>().ok().map(|n| n.min(MOST_ASKED))
}

/// The squares to keep: `most` or what was `asked` for, and no more than [`FEW_SQUARES`] while the
/// machine is `short` of RAM.
fn room_for(asked: Option<usize>, most: usize, short: bool) -> usize {
    let n = asked.unwrap_or(most);
    if short { n.min(FEW_SQUARES) } else { n }
}

/// Whether a square's ground is worth one of `room` places. With room for a travel's nine squares
/// and more, every square's; with [`FEW_SQUARES`] only the one under the player, or the eight
/// beside it would push it out.
fn worth(own: bool, room: usize) -> bool {
    room > 0 && (own || room > FEW_SQUARES)
}

/// How many squares' ground may be kept (nvforever `memory_budget.rs`: `most` by the machine's
/// RAM, `short` while little of it is free). Said at every check of the memory: nearly always no
/// change and one atomic write. What is over the room goes at once, on another thread: a square is
/// several MB in many pieces.
pub fn keep_ground(most: usize, short: bool) {
    let room = room_for(asked(), most, short);
    if ROOM.swap(room, Relaxed) <= room {
        return;
    }
    let gone = kept().over(room);
    if gone.is_empty() {
        return;
    }
    if let Some(pool) = bevy::tasks::AsyncComputeTaskPool::try_get() {
        pool.spawn(async move { drop(gone) }).detach();
    }
}

/// The ground kept for the square at `grid`, if it is the ground of the surface as it is now. On
/// the thread that prepares the cell, never under the lock: 16,641 heights are compared.
pub(super) fn find(at: Wanted, params: &PhysParams, grid: Grid, s: &Surface) -> Option<PreparedTerrain> {
    let found = if keeping() { kept().find(at.world, grid) } else { None };
    let found = found.filter(|r| r.fits(params, grid, s)).map(|r| r.terrain.clone());
    let count = if found.is_some() { &USED_AGAIN } else { &BUILT };
    count.fetch_add(1, Relaxed);
    found
}

/// Keep a square's ground just built, on the thread that built it.
pub(super) fn remember(at: Wanted, params: &PhysParams, s: &Surface, t: &PreparedTerrain) {
    if !keeping() || s.side() > 129 || !worth(at.own, ROOM.load(Relaxed)) {
        return;
    }
    let ready = Ready::of(params, s, t.clone());
    let gone = {
        let mut kept = kept();
        // Read under the lock: one that shrinks it at this moment trims after this or is seen here.
        kept.put(at.world, ready, ROOM.load(Relaxed))
    };
    drop(gone);
}

/// For the log: how often a square's ground was used again.
pub(super) fn said() -> String {
    format!("the ground of {} cells used again, of {} built; {} squares kept, room for {}", USED_AGAIN.load(Relaxed), BUILT.load(Relaxed), kept().0.len(), ROOM.load(Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: u32 = 71;

    fn ready(grid: Grid, s: &Surface) -> Ready {
        Ready::build(&PhysParams::default(), grid, s)
    }

    #[test]
    fn kept_land_is_bounded_and_checked_again() {
        let params = PhysParams::default();
        let mut kept = Kept::default();
        let mut heights = vec![0.; fnv_world::land::SIDE.pow(2)];
        let s = Surface::stored(&heights);
        let gone = [5, 6, 5, 7].map(|x| kept.put(WORLD, ready((x, -8), &s), 2).len());
        assert_eq!(gone, [0, 0, 1, 1], "a square is kept once, and the longest unused goes");
        assert_eq!(kept.0.len(), 2);
        assert!(kept.find(WORLD, (6, -8)).is_none());
        for _ in 0..2 {
            assert!(kept.find(WORLD, (5, -8)).unwrap().fits(&params, (5, -8), &s), "as often as it is wanted");
        }
        assert!(kept.find(WORLD + 1, (5, -8)).is_none(), "another worldspace has its own (5, -8)");
        heights[25] = -0.0;
        assert!(!kept.find(WORLD, (7, -8)).unwrap().fits(&params, (7, -8), &Surface::stored(&heights)));
        assert_eq!(kept.over(1).len(), 1);
        assert!(kept.find(WORLD, (5, -8)).is_none() && kept.find(WORLD, (7, -8)).is_some(), "the one looked up last stays");
        assert_eq!(kept.put(WORLD, ready((9, 9), &s), 0).len(), 2, "no room: nothing");
        assert!(kept.0.is_empty());
    }

    /// Nine squares at one place, nine at another and back: all nine are there with room for them,
    /// and with little room the one the player lands on.
    #[test]
    fn the_way_back_finds_the_squares_left() {
        let flat = vec![0.; fnv_world::land::SIDE.pow(2)];
        let s = Surface::stored(&flat);
        let found = |room: usize| {
            let mut kept = Kept::default();
            for c in [(0, 0), (40, 0), (0, 0)] {
                for g in super::super::cells::wanted(c) {
                    if worth(g == c, room) && kept.find(WORLD, g).is_none() {
                        drop(kept.put(WORLD, ready(g, &s), room));
                    }
                }
                assert!(kept.0.len() <= room);
            }
            super::super::cells::wanted((40, 0)).into_iter().filter(|&g| kept.find(WORLD, g).is_some()).count()
        };
        assert_eq!((found(64), found(FEW_SQUARES), found(0)), (9, 1, 0));
    }

    #[test]
    fn little_ram_keeps_two_squares_whatever_was_asked_for() {
        assert_eq!((room_for(None, 64, false), room_for(None, 64, true)), (64, 2));
        assert_eq!((room_for(Some(9), 64, false), room_for(Some(9), 64, true)), (9, 2));
        assert_eq!((room_for(Some(0), 64, false), room_for(Some(0), 64, true)), (0, 0));
        assert_eq!(squares_asked(Some(" 24 ")), Some(24));
        assert_eq!(squares_asked(Some("999999999")), Some(MOST_ASKED));
        for text in [None, Some(""), Some("-1"), Some("all")] {
            assert_eq!(squares_asked(text), None);
        }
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
