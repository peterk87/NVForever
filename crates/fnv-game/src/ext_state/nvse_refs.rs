//! What `nvse_refs` and the rules share, apart from the functions that work on it (#9648).

use crate::game::Game;
use fnv_sim::FormId;

impl Game<'_> {
    /// The cells GetFirstRef scans: the cell, and in an exterior the cells within
    /// `depth` grid squares of it (depth 1: 9 cells, 2: 25) [documented].
    pub fn scan_cells(&self, cell: FormId, depth: i64) -> Vec<FormId> {
        let Some(world) = self.world.placed.world_of(cell) else { return vec![cell] };
        let Some(grid) = self.world.placed.world_grid.get(&world) else { return vec![cell] };
        let Some(&(x, y)) = grid.iter().find(|(_, &c)| c == cell).map(|(g, _)| g) else { return vec![cell] };
        let d = depth.clamp(0, 8) as i32;
        let mut out = vec![cell];
        for gx in x - d..=x + d {
            for gy in y - d..=y + d {
                if let Some(&c) = grid.get(&(gx, gy)) {
                    if c != cell {
                        out.push(c);
                    }
                }
            }
        }
        out
    }

    pub fn persistent(&self, r: FormId) -> bool {
        if let Some(&on) = self.other.persistent_overrides.get(&r) {
            return on;
        }
        if r == FormId::PLAYER_REF {
            return true;
        }
        self.world.placed.get(r).is_some_and(|p| p.flags & fnv_sim::refs::FLAG_PERSISTENT != 0 || p.in_persistent_group)
    }
}

impl Game<'_> {
    /// The references now in `cell`, in FormID order: placed there or moved there. One
    /// picked up (deleted) only with `taken` [documented: GetFirstRef, IncludeTakenRefs].
    pub fn refs_in_cell(&self, cell: FormId, taken: bool) -> Vec<FormId> {
        let mut out: Vec<FormId> = self.world.placed.by_cell.get(&cell).into_iter().flatten().copied().collect();
        self.world.changed_in_cell(cell, &mut out);
        out.sort();
        out.dedup();
        out.retain(|&r| self.cell_of(r) == Some(cell) && (taken || !self.world.peek(r).is_some_and(|s| s.deleted())));
        out
    }
}
