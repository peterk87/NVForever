//! Loose bodies with no ground under them: over a square that is not loaded, and those a save
//! has far under the ground.
//!
//! A placed reference loads with the square its data place it in
//! ([`PhysState::job`](super::PhysState)), wherever physics has moved it since. Wind can carry a tumbleweed beyond its loaded square. Without support it can fall indefinitely [design].
//!
//! - **Over a square that is not loaded**, with nothing else under it, a body sleeps where it is
//!   until the square comes in ([`PhysState::hold_adrift`], [`PhysState::release_adrift`])
//!   [design].
//! - **Far under the ground** nobody can reach it, and it would stay there for the rest of the
//!   game: a placed one that a save has there goes back to where the data place it, asleep,
//!   when its cell loads ([`PhysState::bring_back`]) [design]. Not one a script sent to another
//!   cell.

use super::cells::{PhysCell, Space};
use super::{dropped, LoadCtx, LoadedCell, PhysState, CREATED_FELL_THROUGH};
use bevy::prelude::*;
use fnv_sim::FormId;
use fnv_world::transform::ref_rotation;
use std::collections::BTreeMap;

/// A body this far under the land, and as far under its place in the data, did not get there by
/// rolling [engineering choice: what fell through the land came to rest on the water every square
/// of the Mojave has far below it, some 8,000 units down].
const UNDER_LAND: f32 = 1_000.0;

/// Whether the cell a body with its centre at `at` lies in is loaded.
pub(super) fn over_loaded(space: Space, cells: &BTreeMap<PhysCell, LoadedCell>, at: [f32; 3]) -> bool {
    cells.contains_key(&space.cell_at(at))
}

impl PhysState {
    /// Put the loose bodies of `ids` to sleep where they are, until the square they lie in is
    /// loaded. Not one with something solid under it all the same (a floor or a bridge that
    /// reaches over from a loaded square): that one lands there.
    pub(super) fn hold_adrift(&mut self, ids: Vec<u32>) {
        for id in ids {
            if self.world.ref_gap_below(id, CREATED_FELL_THROUGH).is_none() && self.world.rest_ref(id) > 0 {
                self.adrift.insert(id);
            }
        }
    }

    /// Wake the bodies held over `cell`, which is in now.
    pub(super) fn release_adrift(&mut self, cell: PhysCell) {
        if self.adrift.is_empty() {
            return;
        }
        for id in std::mem::take(&mut self.adrift) {
            let Some(b) = self.world.ref_bodies(id).first().copied() else { continue };
            if self.space.cell_at(b.translation) == cell {
                self.world.wake_ref(id);
            } else {
                self.adrift.insert(id);
            }
        }
    }

    /// Put placed clutter of `ids`, just loaded, back where the data place it when the
    /// simulation has it far under the ground; [`PhysState::settle_placed`] tells the simulation.
    pub(super) fn bring_back(&mut self, ctx: &LoadCtx, ids: &[u32]) {
        for &id in ids {
            let Some(p) = self.placed_dynamic.get(&id) else { continue };
            let Some(home) = ctx.sim.refs.get(FormId(id)) else { continue };
            let at = p.added.0;
            let fell = home.pos[2] - at[2];
            if fell < UNDER_LAND || self.follow_only.contains(&id) {
                continue;
            }
            let under = self.terrain_z(at[0], at[1]).is_some_and(|z| at[2] < z - UNDER_LAND);
            if !under && fell < CREATED_FELL_THROUGH {
                continue;
            }
            // Physics leaves a placed reference's cell as it is, so another one is a script's
            // doing (MoveTo), and the two heights have nothing to do with each other.
            let world_of = |c: Option<FormId>| c.and_then(|c| ctx.d.index.cells.get(&c.0)).and_then(|c| c.world);
            let cell = ctx.sim.world.peek(FormId(id)).and_then(|s| s.cell);
            if cell != home.cell && (world_of(cell).is_none() || world_of(cell) != world_of(home.cell)) {
                continue;
            }
            let rot = ref_rotation(home.rot);
            let (t, r) = dropped::body_pose_from_ref(home.pos, &rot, &p.local, p.scale);
            if !self.world.place_ref_body(id, t, &r) {
                continue;
            }
            if let Some(p) = self.placed_dynamic.get_mut(&id) {
                p.added = (home.pos, rot);
            }
            self.built_at.insert(id, (home.pos, home.rot));
            self.brought_back.push((id, home.pos, home.rot));
            info!("placed {id:08X} lay {fell:.0} units under its place in the data, below the ground: put back there");
        }
    }
}
