//! The furniture and idle markers of each cell, found once [design]. A sandbox that chooses
//! ([`super::Sandbox::next`]) looks at everything in its area: up to thousands of references
//! of an interior or of nine exterior cells, and every reference ever created, to keep the
//! few with a base form it can use. What a cell was given by the plugins and what a base form
//! is do not change in a run, so the walk over them is made once a cell. Whether a piece is
//! free, there and near enough is asked at every choice, as before, and in the same order, so
//! every choice and every random number is the one a walk over everything gives.
//!
//! A reference created at run time was never a choice: only placed ones have a place to go to
//! here (`RefTable::get`).
//!
//! `NVF_SANDBOX_INDEX=0`: the walk over everything at every choice. `NVF_LESS_CPU_STATS=1`:
//! counted for the engine's line `less cpu, sandbox: …` ([`Usable::take_counts`]).

use fnv_game::game::Game;
use fnv_sim::FormId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Usable {
    /// Set by a test; else `NVF_SANDBOX_INDEX` decides.
    pub(super) on: Option<bool>,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// The world `cells` was read in (`World::instance_id`): it borrows its placed references
    /// for as long as it lives, and no other world has its number.
    world: u64,
    /// A cell's usable pieces, and how many references it had when they were picked.
    cells: HashMap<FormId, (usize, Arc<[FormId]>)>,
    counts: Counts,
}

/// What `NVF_LESS_CPU_STATS=1` counts.
#[derive(Debug, Clone, Copy, Default)]
pub struct Counts {
    pub choices: u32,
    /// References looked at, and those of the cells round the choices.
    pub looked: u64,
    pub of: u64,
    pub time: Duration,
    pub longest: Duration,
}

/// The time now, with `NVF_LESS_CPU_STATS=1`.
pub(super) fn clock() -> Option<Instant> {
    static ON: OnceLock<bool> = OnceLock::new();
    ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1")).then(Instant::now)
}

impl Usable {
    pub(super) fn on(&self) -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        self.on.unwrap_or_else(|| *ON.get_or_init(|| std::env::var("NVF_SANDBOX_INDEX").ok().as_deref().map(str::trim) != Some("0")))
    }

    /// The furniture and idle markers placed in `cell`, in the order of its references.
    pub(super) fn of(&self, game: &Game, cell: FormId) -> Arc<[FormId]> {
        let (refs, data) = (game.world.placed, game.data);
        let Some(all) = refs.by_cell.get(&cell) else { return Arc::default() };
        let world = game.world.instance_id();
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.world != world {
            seen.world = world;
            seen.cells.clear();
        }
        if let Some((_, usable)) = seen.cells.get(&cell).filter(|(n, _)| *n == all.len()) {
            return usable.clone();
        }
        let of_use = |r: &FormId| refs.get(*r).is_some_and(|p| data.furniture.contains_key(&p.base) || data.idle_markers.contains_key(&p.base));
        let usable: Arc<[FormId]> = all.iter().copied().filter(of_use).collect();
        seen.cells.insert(cell, (all.len(), usable.clone()));
        usable
    }

    /// How many pieces each cell looked at so far has.
    #[cfg(test)]
    pub(super) fn cells_known(&self) -> Vec<usize> {
        self.seen.lock().unwrap().cells.values().map(|(_, pieces)| pieces.len()).collect()
    }

    /// A choice looked at `looked` references of the `of` there are, since `start`.
    pub(super) fn count(&self, start: Option<Instant>, looked: usize, of: usize) {
        let Some(start) = start else { return };
        let time = start.elapsed();
        let c = &mut self.seen.lock().unwrap_or_else(|e| e.into_inner()).counts;
        *c = Counts { choices: c.choices + 1, looked: c.looked + looked as u64, of: c.of + of as u64, time: c.time + time, longest: c.longest.max(time) };
    }

    /// The counts since the last call.
    pub fn take_counts(&self) -> Counts {
        std::mem::take(&mut self.seen.lock().unwrap_or_else(|e| e.into_inner()).counts)
    }
}
