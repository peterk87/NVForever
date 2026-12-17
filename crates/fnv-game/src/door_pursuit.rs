//! A fighter follows the player through a load door (#5580;
//! docs/spec-notes/combat-door-pursuit.md).
//!
//! The original's `LvlFiendGun`, fighting the player outdoors, came into the Prospector
//! Saloon 1.7 s after the player went through its door, and fought on inside [observed:
//! capture `combat_load_door`, npc-behaviour-compare.md §17.1]. Here the player's crossing
//! notes each actor pursuing the player near the door ([`Game::note_door_pursuers`], from
//! the same place [`Game::bring_teammates`] is called); the AI runs a noted pursuer to the
//! door (`fnv_ai::Ai::door_pursuit_step`), and [`Game::door_pursuit_tick`] moves it to the
//! destination door's marker once it is due. It arrives as a brought-along teammate does
//! ([`Game::brought_along`], [`Game::leave_foes_behind`]), its fight kept.

use std::collections::BTreeMap;

use fnv_sim::FormId;

use crate::awareness::State;
use crate::detection::Band;
use crate::game::Game;
use crate::package::PackageType;

/// How long after the player's crossing a pursuer that has reached the door comes through
/// it, seconds of `Game::time` [observed: 1.7 s, one run, `combat_load_door`, §17.1].
pub const DOOR_PURSUIT_DELAY: f64 = 1.7;

/// How near the door a walking pursuer counts as there, game units, flat [our choice: a
/// little more than the AI's arrival distances, so that a door on a step is reached].
pub const DOOR_PURSUIT_REACH: f32 = 128.0;

/// The pace the latest due time assumes for a pursuer's way to the door, units/s: one
/// [`DOOR_PURSUIT_DELAY`] plus its flat distance at this pace [our choice: a little above a
/// person's walk, below most runs, so a pursuer the AI walks normally gets there first].
pub const DOOR_PURSUIT_RUN_SPEED: f32 = 300.0;

/// A pursuer that came through a load door after the player is not taken through another
/// for this long, seconds [our choice, against door thrashing (#3224)].
pub const DOOR_PURSUIT_COOLDOWN: f64 = 3.0;

/// Room kept on arrival: the marker is taken when nobody stands this near it, else the
/// pursuer is put this far apart beside it, game units [our choice: about two bodies'
/// width, as the engine's `BROUGHT_APART`].
pub const DOOR_PURSUIT_APART: f32 = 64.0;

/// `fCombatSearchCheckDoorDistance` when the load order has none [observed: the running
/// game reported 1536, §17.1]; read as how near the door a fighter must stand to follow
/// [hypothesis: the setting's name].
pub const CHECK_DOOR_DISTANCE: f32 = 1536.0;

/// A pursuit noted at the player's crossing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoorPursuit {
    /// The door the player went through, on the pursuer's side.
    pub door: FormId,
    /// Where the door puts whoever goes through: its destination cell and marker.
    pub cell: Option<FormId>,
    pub pos: [f32; 3],
    pub heading: f32,
    /// The space the player went into (`Game::space_of` reading).
    pub space: FormId,
    /// No earlier than this it comes through once at the door; no later than `latest`.
    pub earliest: f64,
    pub latest: f64,
    /// It has reached the door (`fnv_ai`'s walk said so).
    pub at_door: bool,
}

/// The pursuits: noted, and when each actor last came through. Not saved (fights are not
/// saved).
#[derive(Debug, Clone, Default)]
pub struct DoorPursuits {
    pub noted: BTreeMap<FormId, DoorPursuit>,
    pub came_through: BTreeMap<FormId, f64>,
}

fn flat(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Game<'_> {
    /// The player went through the load door `door`, from `from` (cell and position before
    /// the crossing): each actor pursuing the player near it is noted (module notes;
    /// combat-door-pursuit.md §2). Returns how many.
    pub fn note_door_pursuers(&mut self, door: FormId, from: Option<(Option<FormId>, [f32; 3])>) -> usize {
        let Some((Some(from_cell), _)) = from else { return 0 };
        let Some(placed) = self.world.placed.get(door) else { return 0 };
        let Some(tp) = placed.teleport else { return 0 };
        let door_at = self.world.peek(door).map_or(placed.pos, |s| s.pos);
        let left = self.world.placed.world_of(from_cell).unwrap_or(from_cell);
        let dest_cell = self.world.placed.get(tp.door).and_then(|d| d.cell);
        let dest_cell = dest_cell.map(|c| self.world.placed.exterior_cell_at(c, tp.pos).unwrap_or(c));
        let Some(space) = self.space_of(FormId::PLAYER_REF) else { return 0 };
        if space == left {
            return 0;
        }
        let reach = crate::combat::setting(self, "fCombatSearchCheckDoorDistance", CHECK_DOOR_DISTANCE as f64) as f32;
        let now = self.time;
        let candidates: Vec<FormId> = self.awareness.actors.keys().copied().collect();
        let mut noted = 0;
        for actor in candidates {
            if actor == FormId::PLAYER_REF || self.door_pursuits.noted.contains_key(&actor) {
                continue;
            }
            if self.door_pursuits.came_through.get(&actor).is_some_and(|t| now - t < DOOR_PURSUIT_COOLDOWN) {
                continue;
            }
            if !self.pursues_player(actor) {
                continue;
            }
            let Some(at) = self.world.peek(actor).map(|s| s.pos).or_else(|| self.world.placed.get(actor).map(|p| p.pos)) else { continue };
            if self.space_of(actor) != Some(left) {
                continue;
            }
            let away = flat(at, door_at);
            if away > reach || !self.may_pursue_through_doors(actor) {
                continue;
            }
            let earliest = now + DOOR_PURSUIT_DELAY;
            let latest = earliest + f64::from(away / DOOR_PURSUIT_RUN_SPEED);
            self.door_pursuits.noted.insert(actor, DoorPursuit { door, cell: dest_cell, pos: tp.pos, heading: tp.rot[2], space, earliest, latest, at_door: false });
            tracing::info!("door pursuit: {actor}, {away:.0} units from {door}, follows the player through it in {:.1} to {:.1} s", earliest - now, latest - now);
            noted += 1;
        }
        noted
    }

    /// Whether `actor` fights the player and had them detected at the last measurement:
    /// Combat state, the player its combat target (combat-door-pursuit.md §2 item 1).
    fn pursues_player(&self, actor: FormId) -> bool {
        let Some(aw) = self.awareness.get(actor) else { return false };
        aw.state == State::Combat && aw.combat_target().is_some_and(|(t, tgt)| t == FormId::PLAYER_REF && tgt.band == Band::Detected)
    }

    /// Items 3 and 4 of combat-door-pursuit.md §2: alive, enabled, free, not fleeing, not
    /// with the player, opens doors, not held by a Guard that continues during combat.
    fn may_pursue_through_doors(&mut self, actor: FormId) -> bool {
        if !self.present(actor) || self.is_dead(actor) || self.extra.get(&actor).is_some_and(|e| e.dead || e.restrained) {
            return false;
        }
        if self.with_player(actor) || self.cant_open_doors(actor) || self.awareness.tactics.flights.contains_key(&actor) {
            return false;
        }
        let guards = self.current_package(actor).and_then(|p| self.package_def(&p)).is_some_and(|d| d.ty == PackageType::Guard);
        !(guards && self.continues_during_combat(actor))
    }

    /// The door `actor` is to follow the player through, while noted
    /// ([`Game::note_door_pursuers`]).
    pub fn door_pursuit(&self, actor: FormId) -> Option<FormId> {
        self.door_pursuits.noted.get(&actor).map(|p| p.door)
    }

    /// `actor`'s walk has reached the door it follows the player through: it comes
    /// through once [`DOOR_PURSUIT_DELAY`] has passed.
    pub fn door_pursuit_reached(&mut self, actor: FormId) {
        if let Some(p) = self.door_pursuits.noted.get_mut(&actor) {
            p.at_door = true;
        }
    }

    /// Each frame ([`Game::tick`]): the pursuers due come through their door (module
    /// notes), or are let go when the pursuit no longer holds. Returns those moved.
    pub fn door_pursuit_tick(&mut self) -> Vec<FormId> {
        if self.door_pursuits.noted.is_empty() {
            return Vec::new();
        }
        let now = self.time;
        let due: Vec<(FormId, DoorPursuit)> = self.door_pursuits.noted.iter().filter(|(_, p)| now >= p.latest || (p.at_door && now >= p.earliest)).map(|(a, p)| (*a, *p)).collect();
        let mut moved = Vec::new();
        for (actor, p) in due {
            self.door_pursuits.noted.remove(&actor);
            let fights = self.awareness.get(actor).is_some_and(|a| a.state.in_combat() && a.targets.contains_key(&FormId::PLAYER_REF));
            let alive = self.present(actor) && !self.is_dead(actor) && !self.extra.get(&actor).is_some_and(|e| e.dead || e.restrained);
            if !fights || !alive || self.space_of(FormId::PLAYER_REF) != Some(p.space) || self.space_of(actor) == Some(p.space) {
                tracing::info!("door pursuit: {actor} does not follow through {} (the fight or the player's place changed)", p.door);
                continue;
            }
            let at = self.door_pursuit_place(&p, &moved);
            let cell = p.cell.map(|c| self.world.placed.exterior_cell_at(c, at).unwrap_or(c));
            let Ok(s) = self.world.get(actor) else { continue };
            (s.cell, s.pos, s.rot) = (cell, at, [0.0, 0.0, p.heading]);
            self.note_relocated(actor, cell, at);
            self.leave_foes_behind(actor);
            self.brought_along.insert(actor);
            self.door_pursuits.came_through.insert(actor, now);
            tracing::info!("door pursuit: {actor} follows the player through {} to ({:.0}, {:.0}, {:.0})", p.door, at[0], at[1], at[2]);
            moved.push(actor);
        }
        self.door_pursuits.came_through.retain(|_, t| now - *t < DOOR_PURSUIT_COOLDOWN);
        moved
    }

    /// Where a pursuer comes out: on the marker when nobody (the player, a pursuer that came
    /// through lately) stands within [`DOOR_PURSUIT_APART`] of it, else beside it, left then right,
    /// a step further for each (as `followers::BESIDE` puts teammates).
    fn door_pursuit_place(&self, p: &DoorPursuit, others: &[FormId]) -> [f32; 3] {
        let taken: Vec<[f32; 3]> = std::iter::once(FormId::PLAYER_REF).chain(others.iter().copied()).chain(self.door_pursuits.came_through.keys().copied()).filter(|&r| self.space_of(r) == Some(p.space)).filter_map(|r| self.world.peek(r).map(|s| s.pos).or_else(|| self.world.placed.get(r).map(|p| p.pos))).collect();
        // A unit's slack, so a place exactly a step from another counts as free.
        let free = |q: [f32; 3]| !taken.iter().any(|t| flat(*t, q) < DOOR_PURSUIT_APART - 1.0);
        let h = p.heading;
        (0..16u32)
            .map(|n| {
                if n == 0 {
                    return p.pos;
                }
                let k = n - 1;
                let side = if k % 2 == 0 { -1.0 } else { 1.0 } * DOOR_PURSUIT_APART * (1 + k / 2) as f32;
                [p.pos[0] + h.cos() * side, p.pos[1] - h.sin() * side, p.pos[2]]
            })
            .find(|q| free(*q))
            .unwrap_or(p.pos)
    }
}
