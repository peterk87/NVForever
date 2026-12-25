//! Actors kept apart from each other [design; owner 2026-10-15: NPCs walked through each
//! other and two would take the same spot and end up inside each other].
//!
//! Where the character controller walks an actor it stops at the others' blocks
//! (`nvf_play::blocking`), but the navmesh walker ([`fnv_nav::Walker`]) meets nobody: it
//! walks the last stretch to every place, everything away from the player, and an actor
//! the controller gave up on. So after each update ([`Ai::keep_apart`]) two living actors
//! standing or walking closer than their widths ([`Body::radius`]: [`RADIUS`], or a
//! wide creature's own, [`width`]) are moved apart, at no more than
//! [`SPEED`], along the navmesh: each goes half the way, or all of it when the other may
//! not be moved (walked by physics, rooted). Actors on furniture are left out: seats
//! stand close together. An actor near the end of its path that touches another counts
//! as arrived ([`ARRIVE_BESIDE`]) and stands beside it, instead of walking on the spot
//! towards a place that is taken.
//!
//! How the original keeps actors apart is not captured [hypothesis: a character
//! controller per actor, physics.md §6.8]; nothing here depends on it.
//!
//! A creature as wide as a radscorpion is kept apart at its own width, the one its
//! block has where the character controller walks it (`nvf_play::blocking::walking_radius`,
//! the scaled skeleton BBX half-width) [design, #2535: with [`RADIUS`] for everyone, a
//! radscorpion pair that had stopped, or was walked on the navmesh, closed to 7–39 units
//! between their feet, physics.md §6.8]. The owner passes those widths to
//! [`Ai::keep_apart`]; an actor without one keeps [`RADIUS`].

use crate::carry::{Activity, Ai};
use fnv_game::game::Game;
use fnv_nav::{NavGraph, Space};
use fnv_sim::FormId;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

/// An actor's radius for keeping apart, game units [design: about the player's 22 less a
/// little, so people standing in a queue or talking may come close].
pub const RADIUS: f32 = 18.0;
/// The most an actor is moved aside, game units per second [design: about a walk].
pub const SPEED: f32 = 80.0;
/// An actor this close to the end of its path (beyond touching) that touches another
/// counts as arrived, game units [design].
pub const ARRIVE_BESIDE: f32 = 2.0 * RADIUS + 16.0;

/// One actor as the rule sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    pub id: u32,
    pub space: Space,
    pub feet: [f32; 3],
    /// May be moved here (else only others are moved away from it).
    pub movable: bool,
    /// How wide it is kept, game units ([`width`]).
    pub radius: f32,
}

/// The radius an actor is kept apart at: [`RADIUS`], or `wide` (a creature's own width,
/// see the module) when that is larger [design, #2535].
pub fn width(wide: Option<f32>) -> f32 {
    wide.filter(|r| r.is_finite()).map_or(RADIUS, |r| r.max(RADIUS))
}

/// The smallest spatial grid cell edge for [`separate`], game units (`>= 2 * RADIUS`). A
/// pass with a wider creature in it has cells as wide as two of its widest.
const CELL_SIZE: f32 = 64.0;

/// Reusable scratch storage for [`Ai::keep_apart`] so steady-state ticks allocate nothing.
#[derive(Default)]
pub(crate) struct SeparateScratch {
    bodies: Vec<Body>,
    moves: Vec<[f32; 2]>,
    touched: Vec<bool>,
    pushable: Vec<bool>,
    grid: Vec<usize>,
    next: Vec<(i32, i32, usize)>,
}

/// What [`Ai::keep_apart`] remembers of every agent between frames, so that it reads only
/// those that may have changed: the ones in the high process or on their way into it, those
/// something happened to ([`Ai::stir`]), and a [`ROUND`]th of the others in turn. The push
/// itself is worked out over everyone each time, as ever, so its answer is the same.
#[derive(Default)]
pub(crate) struct Known {
    /// Every agent in FormID order, and its body when it is one to keep apart.
    all: Vec<(FormId, Option<Body>)>,
    /// Which of them this pass has read.
    read: Vec<bool>,
    /// For each body of this pass, its place in `all`.
    from: Vec<u32>,
    turn: usize,
    /// The world, its presence count and the number of widths `all` was read with.
    seen: Option<(u64, u64, usize)>,
    /// Agents read so far, and agents there were to read.
    pub(crate) reads: u64,
    pub(crate) of: u64,
}

/// An agent nothing is known to have happened to is read again after this many passes at
/// the latest [design].
const ROUND: usize = 16;

/// The body `keep_apart` sees `id` as: none for one on furniture, gone or dead. Whether the
/// game lets it be moved is asked at a contact ([`first_contact`]).
fn body_of(game: &Game, id: FormId, a: &crate::Agent, widths: &HashMap<u32, f32, impl BuildHasher>) -> Option<Body> {
    (a.using.is_none() && game.present(id) && !game.extra.get(&id).is_some_and(|e| e.dead)).then(|| Body {
        id: id.0,
        space: a.walker.space,
        feet: a.walker.feet,
        movable: !a.rooted,
        radius: width(widths.get(&id.0).copied()),
    })
}

impl Known {
    /// Read whoever may have changed since the last pass, and put everyone's body into
    /// `bodies`, in FormID order.
    fn gather(&mut self, ai: &Ai, game: &Game, widths: &HashMap<u32, f32, impl BuildHasher>, stirred: &[FormId], bodies: &mut Vec<Body>) {
        let n = ai.agents.len();
        self.of += n as u64;
        self.turn = (self.turn + 1) % ROUND;
        self.read.clear();
        // Somebody new, or somebody came or went (enabled, disabled): everyone.
        let seen = Some((game.world.presence_epoch(), game.world.presence_serial(), widths.len()));
        if self.all.len() != n || self.seen != seen {
            self.seen = seen;
            self.all.clear();
            self.all.extend(ai.agents.iter().map(|(id, a)| (*id, body_of(game, *id, a, widths))));
            self.read.resize(n, true);
            self.reads += n as u64;
        } else {
            self.read.resize(n, false);
            let (mut low, mut stirred) = (ai.low.keys().peekable(), stirred.iter().peekable());
            for (i, (id, body)) in self.all.iter_mut().enumerate() {
                let id = *id;
                while low.next_if(|l| **l < id).is_some() {}
                while stirred.next_if(|s| **s < id).is_some() {}
                let quiet = low.next_if(|l| **l == id).is_some() && stirred.peek().is_none_or(|s| **s != id);
                if quiet && i % ROUND != self.turn {
                    continue;
                }
                *body = ai.agents.get(&id).and_then(|a| body_of(game, id, a, widths));
                self.read[i] = true;
                self.reads += 1;
            }
        }
        self.list(bodies);
    }

    fn list(&mut self, bodies: &mut Vec<Body>) {
        bodies.clear();
        self.from.clear();
        for (i, (_, body)) in self.all.iter().enumerate() {
            if let Some(b) = body {
                bodies.push(*b);
                self.from.push(i as u32);
            }
        }
    }

    /// Whether everybody in a contact is as remembered (one killed or seated far away by a
    /// script is not): those not read in this pass are read now. When one is not, `bodies`
    /// is made again and the push has to be worked out again.
    fn hold(&mut self, ai: &Ai, game: &Game, widths: &HashMap<u32, f32, impl BuildHasher>, touched: &[bool], bodies: &mut Vec<Body>) -> bool {
        let mut same = true;
        for (k, _) in touched.iter().enumerate().filter(|(_, t)| **t) {
            let i = self.from[k] as usize;
            if std::mem::replace(&mut self.read[i], true) {
                continue;
            }
            self.reads += 1;
            let (id, body) = &mut self.all[i];
            let now = ai.agents.get(&*id).and_then(|a| body_of(game, *id, a, widths));
            if *body != now {
                (*body, same) = (now, false);
            }
        }
        if !same {
            self.list(bodies);
        }
        same
    }
}

/// Apply one pair's overlap push, if `bodies[i]` and `bodies[j]` overlap.
#[inline]
fn separate_pair(
    bodies: &[Body],
    i: usize,
    j: usize,
    most: f32,
    moves: &mut [[f32; 2]],
    touched: &mut [bool],
    movable: &mut impl FnMut(usize, bool) -> bool,
) {
    let a = &bodies[i];
    let b = &bodies[j];
    // The two widths together: twice [`RADIUS`] for two people.
    let diameter = a.radius + b.radius;
    // Different floors of one space are not in each other's way.
    if a.space != b.space || (a.feet[2] - b.feet[2]).abs() > 100.0 {
        return;
    }
    let d = [a.feet[0] - b.feet[0], a.feet[1] - b.feet[1]];
    if d[0].abs() >= diameter || d[1].abs() >= diameter {
        return;
    }
    let dist_sq = d[0] * d[0] + d[1] * d[1];
    if dist_sq >= diameter * diameter {
        return;
    }
    let dist = dist_sq.sqrt();
    let overlap = diameter - dist;
    let movement = (movable(i, touched[i]), movable(j, touched[j]));
    touched[i] = true;
    touched[j] = true;
    let (share_a, share_b) = match movement {
        (true, true) => (0.5, 0.5),
        (true, false) => (1.0, 0.0),
        (false, true) => (0.0, 1.0),
        (false, false) => return,
    };
    // Standing on the same point: a way apart that depends on who they are only.
    let n = if dist > 1e-3 {
        [d[0] / dist, d[1] / dist]
    } else {
        let angle = ((a.id ^ b.id) % 360) as f32 * std::f32::consts::PI / 180.0;
        [angle.cos(), angle.sin()]
    };
    let (ga, gb) = ((overlap * share_a).min(most), (overlap * share_b).min(most));
    moves[i] = [moves[i][0] + n[0] * ga, moves[i][1] + n[1] * ga];
    moves[j] = [moves[j][0] - n[0] * gb, moves[j][1] - n[1] * gb];
}

fn clamp_moves(moves: &mut [[f32; 2]], most: f32) {
    // Several pushes on one body add up to no more than a step.
    for m in moves {
        let len = m[0].hypot(m[1]);
        if len > most {
            *m = [m[0] / len * most, m[1] / len * most];
        }
    }
}

fn separate_brute_into(bodies: &[Body], dt: f32, moves: &mut Vec<[f32; 2]>, touched: &mut Vec<bool>) -> u64 {
    moves.clear();
    moves.resize(bodies.len(), [0.0f32; 2]);
    touched.clear();
    touched.resize(bodies.len(), false);
    let most = SPEED * dt;
    for i in 0..bodies.len() {
        for j in i + 1..bodies.len() {
            separate_pair(bodies, i, j, most, moves, touched, &mut |k, _| bodies[k].movable);
        }
    }
    clamp_moves(moves, most);
    let n = bodies.len() as u64;
    n * n.saturating_sub(1) / 2
}

fn separate_spatial_into(
    bodies: &[Body],
    dt: f32,
    moves: &mut Vec<[f32; 2]>,
    touched: &mut Vec<bool>,
    grid: &mut Vec<usize>,
    next: &mut Vec<(i32, i32, usize)>,
) -> u64 {
    separate_spatial_with(bodies, dt, moves, touched, grid, next, |k, _| bodies[k].movable)
}

fn separate_spatial_with(
    bodies: &[Body],
    dt: f32,
    moves: &mut Vec<[f32; 2]>,
    touched: &mut Vec<bool>,
    grid: &mut Vec<usize>,
    next: &mut Vec<(i32, i32, usize)>,
    mut movable: impl FnMut(usize, bool) -> bool,
) -> u64 {
    moves.clear();
    moves.resize(bodies.len(), [0.0f32; 2]);
    touched.clear();
    touched.resize(bodies.len(), false);
    if bodies.len() < 2 {
        return 0;
    }
    let most = SPEED * dt;
    // Two bodies that touch are at most one cell apart.
    let widest = bodies.iter().map(|b| b.radius).fold(0.0f32, f32::max);
    let per_unit = 1.0 / CELL_SIZE.max(2.0 * widest);
    // The table only selects chains to scan. Each candidate is checked
    // against the full cell key. A chain runs in decreasing body order,
    // just like the linked list for that cell in the old map.
    grid.clear();
    grid.resize(4 * bodies.len().next_power_of_two(), 0);
    let mask = grid.len() - 1;
    let bucket = |space: Space, x: i32, y: i32| {
        let world = match space { Space::World(v) | Space::Interior(v) => v };
        let h = (x as u32).wrapping_mul(0x9e37_79b1)
            ^ (y as u32).wrapping_mul(0x85eb_ca77)
            ^ world.wrapping_mul(0xc2b2_ae3d);
        h.rotate_right(16) as usize & mask
    };
    // Links are one-based, 0 ends the chain. Each call rebuilds all links
    // from today's positions and the width of the widest body.
    next.clear();
    for (i, b) in bodies.iter().enumerate() {
        if !b.feet[0].is_finite() || !b.feet[1].is_finite() {
            next.push((0, 0, 0));
            continue;
        }
        let x = (b.feet[0] * per_unit).floor() as i32;
        let y = (b.feet[1] * per_unit).floor() as i32;
        let link = &mut grid[bucket(b.space, x, y)];
        next.push((x, y, *link));
        *link = i + 1;
    }
    let mut pairs = 0u64;
    for (i, a) in bodies.iter().enumerate() {
        if !a.feet[0].is_finite() || !a.feet[1].is_finite() {
            continue;
        }
        let (cx, cy, _) = next[i];
        for dx in -1..=1 {
            for dy in -1..=1 {
                let (x, y) = (cx.wrapping_add(dx), cy.wrapping_add(dy));
                let mut link = grid[bucket(a.space, x, y)];
                while link > i + 1 {
                    let j = link - 1;
                    let (bx, by, prev) = next[j];
                    if bx == x && by == y && bodies[j].space == a.space {
                        pairs += 1;
                        separate_pair(bodies, i, j, most, moves, touched, &mut movable);
                    }
                    link = prev;
                }
            }
        }
    }
    clamp_moves(moves, most);
    pairs
}

/// The horizontal move of each body (same order) that takes overlapping bodies apart in
/// a step of `dt` seconds, and for each body whether it touched another.
pub fn separate(bodies: &[Body], dt: f32) -> (Vec<[f32; 2]>, Vec<bool>) {
    let mut moves = Vec::new();
    let mut touched = Vec::new();
    if crate::nvf_ai_optimize() && bodies.len() > 8 {
        let mut grid = Vec::new();
        let mut next = Vec::new();
        separate_spatial_into(bodies, dt, &mut moves, &mut touched, &mut grid, &mut next);
    } else {
        separate_brute_into(bodies, dt, &mut moves, &mut touched);
    }
    (moves, touched)
}

/// Separation passes ([`Ai::keep_apart`]) since [`probe::enable`], for attributing their
/// cost (diagnostics only: never read by the AI; a reader takes differences between two
/// reads). Nothing is counted until it is enabled.
pub mod probe {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    static ON: AtomicBool = AtomicBool::new(false);
    static PASSES: AtomicU64 = AtomicU64::new(0);
    static BODIES: AtomicU64 = AtomicU64::new(0);
    static PAIRS: AtomicU64 = AtomicU64::new(0);

    /// A pass over `n` bodies that tested `pairs` pairs.
    pub(crate) fn separated_pairs(n: usize, pairs: u64) {
        if !ON.load(Relaxed) {
            return;
        }
        PASSES.fetch_add(1, Relaxed);
        BODIES.fetch_add(n as u64, Relaxed);
        PAIRS.fetch_add(pairs, Relaxed);
    }

    /// Count from now on (the engine's `NVF_PLAY_TEST_PROFILE_COUNTS`).
    pub fn enable() {
        ON.store(true, Relaxed);
    }

    /// (passes, bodies, pairs) so far.
    pub fn separations() -> (u64, u64, u64) {
        (PASSES.load(Relaxed), BODIES.load(Relaxed), PAIRS.load(Relaxed))
    }
}

/// A body can affect a push only after all the geometric checks pass.
/// Resolve the live game flags at that point. The solver marks both bodies
/// touched even if neither moves, so each answer is read at most once and
/// is never reused between frames.
fn first_contact<'a>(
    bodies: &'a [Body],
    answers: &'a mut Vec<bool>,
    mut can_move: impl FnMut(u32) -> bool + 'a,
) -> impl FnMut(usize, bool) -> bool + 'a {
    answers.resize(bodies.len(), false);
    move |index, touched| {
        if !touched {
            let body = &bodies[index];
            answers[index] = body.movable && can_move(body.id);
        }
        answers[index]
    }
}

impl Ai {
    /// Agents read by [`Ai::keep_apart`] so far, and how many it would have read looking at
    /// everyone each time.
    pub fn apart_reads(&self) -> (u64, u64) {
        (self.quiet.apart.reads, self.quiet.apart.of)
    }

    /// Move apart the actors that stand or walk inside each other (see the module).
    /// `fixed`: actors whose position another system decides this frame (the character
    /// controller's, those on or getting off furniture); they are kept clear of but not
    /// moved. Actors with ACBS Not Pushable are kept clear of but not moved either
    /// [documented: GECK wiki, Animation Tab]. A moved actor's new place is the game's too
    /// (`Game::set_actor_place`): one standing still is not walked, so nothing else would
    /// tell GetPos, trigger volumes or a save where it was pushed to (#7377). Returns how
    /// many actors were moved. `widths`: the actors wider than [`RADIUS`] and how wide
    /// ([`width`]); the others keep [`RADIUS`].
    pub fn keep_apart(&mut self, game: &mut Game, nav: &NavGraph, dt: f32, fixed: &HashSet<u32, impl BuildHasher>, widths: &HashMap<u32, f32, impl BuildHasher>) -> usize {
        if !self.cfg.keep_apart || dt <= 0.0 {
            return 0;
        }
        let optimize = crate::nvf_ai_optimize();
        let mut scratch = std::mem::take(&mut self.apart_scratch);
        scratch.bodies.clear();
        let defer = optimize && self.agents.len() > 8;
        let can_move = |id: u32| !fixed.contains(&id) && !game.in_player_conversation(FormId(id)) && !game.not_pushable(FormId(id));
        // The few agents of a small place are read each time.
        let mut known = (defer && self.far_rounds_on()).then(|| std::mem::take(&mut self.quiet.apart));
        if let Some(known) = &mut known {
            known.gather(self, game, widths, &self.quiet.stirred, &mut scratch.bodies);
        } else {
            for (id, a) in &self.agents {
                if let Some(mut b) = body_of(game, *id, a, widths) {
                    b.movable = b.movable && (defer || can_move(id.0));
                    scratch.bodies.push(b);
                }
            }
        }
        self.quiet.stirred.clear();
        let pairs = loop {
            let pairs = if optimize && scratch.bodies.len() > 8 {
                separate_spatial_with(
                    &scratch.bodies,
                    dt,
                    &mut scratch.moves,
                    &mut scratch.touched,
                    &mut scratch.grid,
                    &mut scratch.next,
                    first_contact(&scratch.bodies, &mut scratch.pushable, can_move),
                )
            } else {
                if defer {
                    for b in &mut scratch.bodies {
                        b.movable = b.movable && can_move(b.id);
                    }
                }
                separate_brute_into(&scratch.bodies, dt, &mut scratch.moves, &mut scratch.touched)
            };
            // Each round of this reads somebody not read before, so it ends.
            if known.as_mut().is_none_or(|k| k.hold(self, game, widths, &scratch.touched, &mut scratch.bodies)) {
                break pairs;
            }
        };
        if let Some(known) = known {
            self.quiet.apart = known;
        }
        probe::separated_pairs(scratch.bodies.len(), pairs);
        let mut moved = 0;
        for ((b, &m), &t) in scratch.bodies.iter().zip(&scratch.moves).zip(&scratch.touched) {
            if !t && m == [0.0, 0.0] { continue; }
            let a = self.agents.get_mut(&FormId(b.id)).expect("listed");
            if t && a.activity == Activity::Travelling {
                // Near the end of its path and touching someone: arrived, beside them. A
                // wide creature touches further out: the reach grows by its own extra
                // width on both sides, as two of a kind touch [design, #2535].
                if let Some(f) = a.walker.follower.as_mut() {
                    let last = f.path.legs.len().checked_sub(1);
                    if let Some(leg) = last.filter(|&l| f.leg == l && f.path.legs[l].door.is_none()).map(|l| &f.path.legs[l]) {
                        let end = leg.points.last().copied().unwrap_or(b.feet);
                        if (end[0] - b.feet[0]).hypot(end[1] - b.feet[1]) < ARRIVE_BESIDE + 2.0 * (b.radius - RADIUS) {
                            f.next = leg.points.len();
                        }
                    }
                }
            }
            if m == [0.0, 0.0] {
                continue;
            }
            let to = [b.feet[0] + m[0], b.feet[1] + m[1], b.feet[2]];
            // Only onto the navmesh: a wall or a ledge keeps the actor where it is.
            if let Some(tri) = nav.locate(b.space, to, 64.0) {
                a.walker.feet = [to[0], to[1], nav.height_on(tri, to[0], to[1])];
                a.walker.tri = tri;
                let place = fnv_nav::Place { space: b.space, pos: a.walker.feet };
                let cell = crate::goal::cell_of_place(game.world.placed, &place);
                let _ = game.set_actor_place(FormId(b.id), cell, a.walker.feet, a.walker.heading);
                self.stir(FormId(b.id));
                moved += 1;
            }
        }
        self.apart_scratch = scratch;
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    const HERE: Space = Space::Interior(1);

    fn body(id: u32, x: f32, y: f32, movable: bool) -> Body {
        Body { id, space: HERE, feet: [x, y, 0.0], movable, radius: RADIUS }
    }

    /// Run the rule for `steps` steps; the bodies' positions after.
    fn run(mut bodies: Vec<Body>, steps: usize) -> Vec<Body> {
        for _ in 0..steps {
            let (moves, _) = separate(&bodies, DT);
            for (b, m) in bodies.iter_mut().zip(moves) {
                b.feet = [b.feet[0] + m[0], b.feet[1] + m[1], b.feet[2]];
            }
        }
        bodies
    }

    fn gap(a: &Body, b: &Body) -> f32 {
        (a.feet[0] - b.feet[0]).hypot(a.feet[1] - b.feet[1])
    }

    #[test]
    fn two_on_one_spot_end_up_touching_side_by_side() {
        let b = run(vec![body(0x10, 0.0, 0.0, true), body(0x11, 0.0, 0.0, true)], 60);
        assert!((gap(&b[0], &b[1]) - 2.0 * RADIUS).abs() < 0.5, "{}", gap(&b[0], &b[1]));
        // Each went half the way.
        assert!((b[0].feet[0].hypot(b[0].feet[1]) - RADIUS).abs() < 0.5);
    }

    #[test]
    fn apart_already_nothing_moves() {
        let (moves, touched) = separate(&[body(1, 0.0, 0.0, true), body(2, 2.0 * RADIUS + 1.0, 0.0, true)], DT);
        assert_eq!(moves, vec![[0.0, 0.0]; 2]);
        assert_eq!(touched, vec![false; 2]);
    }

    #[test]
    fn one_that_may_not_move_pushes_the_other_all_the_way() {
        let b = run(vec![body(1, 0.0, 0.0, false), body(2, 10.0, 0.0, true)], 60);
        assert_eq!(b[0].feet, [0.0, 0.0, 0.0]);
        assert!((b[1].feet[0] - 2.0 * RADIUS).abs() < 0.5 && b[1].feet[1].abs() < 1e-4);
    }

    #[test]
    fn moved_aside_at_a_walk_not_at_once() {
        let (moves, _) = separate(&[body(1, 0.0, 0.0, true), body(2, 0.0, 0.0, true)], DT);
        for m in moves {
            assert!(m[0].hypot(m[1]) <= SPEED * DT + 1e-4);
        }
    }

    #[test]
    fn other_floors_and_spaces_are_not_in_the_way() {
        let mut up = body(2, 0.0, 0.0, true);
        up.feet[2] = 200.0;
        let mut other = body(3, 0.0, 0.0, true);
        other.space = Space::Interior(2);
        let (moves, touched) = separate(&[body(1, 0.0, 0.0, true), up, other], DT);
        assert_eq!(moves, vec![[0.0, 0.0]; 3]);
        assert_eq!(touched, vec![false; 3]);
    }

    /// The Radscorpion (BBX half-width 70.56 × scale 0.6) and the Giant Radscorpion (× 1.0),
    /// as `nvf_play::hitvol` gives their widths (physics.md §6.8).
    const RADSCORPION: f32 = 42.336;
    const GIANT: f32 = 70.56;

    fn wide(id: u32, x: f32, radius: f32) -> Body {
        Body { radius, ..body(id, x, 0.0, true) }
    }

    #[test]
    fn a_creature_is_as_wide_as_its_own_width_or_the_ordinary_radius() {
        assert_eq!(width(None), RADIUS);
        assert_eq!(width(Some(GIANT)), GIANT);
        // A narrower width or a broken one keeps the ordinary radius.
        assert_eq!(width(Some(5.0)), RADIUS);
        assert_eq!(width(Some(f32::NAN)), RADIUS);
    }

    #[test]
    fn two_radscorpions_on_one_spot_end_up_their_widths_apart() {
        // #2535: with the ordinary radius they stopped 36 units apart, inside each other.
        let b = run(vec![wide(0x10, 0.0, RADSCORPION), wide(0x11, 7.0, GIANT)], 240);
        assert!((gap(&b[0], &b[1]) - (RADSCORPION + GIANT)).abs() < 0.5, "{}", gap(&b[0], &b[1]));
    }

    #[test]
    fn a_wide_creature_overlaps_a_person_by_its_width_alone() {
        // 60 units apart: clear of two people (36), inside a giant radscorpion and a
        // person (70.56 + 18).
        let (moves, touched) = separate(&[body(1, 0.0, 0.0, true), body(2, 60.0, 0.0, true)], DT);
        assert_eq!((moves, touched), (vec![[0.0, 0.0]; 2], vec![false; 2]));
        let b = run(vec![wide(1, 0.0, GIANT), body(2, 60.0, 0.0, true)], 120);
        assert!((gap(&b[0], &b[1]) - (GIANT + RADIUS)).abs() < 0.5, "{}", gap(&b[0], &b[1]));
    }

    #[test]
    fn a_fixed_creature_moves_a_wide_one_clear_of_its_width() {
        // One the character controller walks stays; the standing one is moved all the way.
        let fixed = Body { movable: false, ..wide(1, 0.0, GIANT) };
        let b = run(vec![fixed, wide(2, 30.0, RADSCORPION)], 240);
        assert_eq!(b[0].feet, [0.0, 0.0, 0.0]);
        assert!((b[1].feet[0] - (GIANT + RADSCORPION)).abs() < 0.5, "{:?}", b[1].feet);
    }

    #[test]
    fn a_crowd_spreads_out() {
        let crowd: Vec<Body> = (0..5).map(|i| body(0x20 + i, i as f32, 0.5 * i as f32, true)).collect();
        let b = run(crowd, 600);
        for i in 0..b.len() {
            for j in i + 1..b.len() {
                assert!(gap(&b[i], &b[j]) > 2.0 * RADIUS - 1.0, "{i} {j}: {}", gap(&b[i], &b[j]));
            }
        }
    }

    #[test]
    fn only_contacts_request_push_flags_and_never_carry_them_over() {
        let mut bodies: Vec<_> = (0..10).map(|id| body(id, (id as f32) * 30.0, 0.0, true)).collect();
        bodies[5].movable = false;
        // Same cell or a neighbouring cell, but not in contact.
        bodies.push(body(10, 0.0, 45.0, true));
        bodies.push(body(11, 0.0, 0.0, true));
        bodies[11].feet[2] = 150.0;
        let mut answers = Vec::new();
        for fixed in [3, 1, 7] {
            let mut read = [0; 12];
            let mut live = |id: u32| {
                read[id as usize] += 1;
                id != fixed
            };
            let (mut moves, mut touched) = (Vec::new(), Vec::new());
            let count = separate_spatial_with(
                &bodies, DT, &mut moves, &mut touched, &mut Vec::new(), &mut Vec::new(),
                first_contact(&bodies, &mut answers, &mut live),
            );
            assert_eq!(read, [1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 0, 0]);
            let mut control = bodies.clone();
            control[fixed as usize].movable = false;
            let (mut expected, mut hit) = (Vec::new(), Vec::new());
            let checks = separate_spatial_into(&control, DT, &mut expected, &mut hit, &mut Vec::new(), &mut Vec::new());
            assert_eq!(count, checks);
            assert_eq!(moves, expected);
            assert_eq!(touched, hit);
        }
    }

    #[test]
    fn sparse_movability_keeps_diagonals_wraparound_and_wide_pairs() {
        let mut bodies = Vec::new();
        for &(x, y) in &[(-1., -1.), (1., 1.), (4095., 16385.), (4097., 16383.), (123., 300.), (222., 300.)] {
            let mut a = body(bodies.len() as u32, x, y, true);
            a.radius = 60.0;
            bodies.push(a);
        }
        let eligible = |id: u32| id != 2;
        let mut expected = bodies.clone();
        for b in &mut expected { b.movable = eligible(b.id); }
        let (mut m, mut t) = (Vec::new(), Vec::new());
        separate_spatial_with(
            &bodies, DT, &mut m, &mut t, &mut Vec::new(), &mut Vec::new(),
            first_contact(&bodies, &mut Vec::new(), eligible),
        );
        let mut all = Vec::new();
        let mut touched = Vec::new();
        separate_spatial_into(&expected, DT, &mut all, &mut touched, &mut Vec::new(), &mut Vec::new());
        assert_eq!((m, t), (all, touched));
    }

    #[test]
    fn sparse_flags_match_all_reads_for_random_neighbourhoods() {
        let mut seed = 7123u32;
        let mut next = || { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); seed };
        for round in 1..=500 {
            let count = 9 + next() % 300;
            let scale = [300, 7000, 120000, 200000][round % 4];
            let bodies: Vec<_> = (0..count).map(|id| {
                let x = (next() % scale) as f32 - (scale / 2) as f32;
                let y = (next() % scale) as f32 - (scale / 2) as f32;
                let mut b = body(id, x, y, next() % 4 != 0);
                b.radius = 18.0 + (next() % 63) as f32;
                if id % 7 == 2 { b.space = Space::Interior(33); }
                b
            }).collect();
            let allow = |id: u32| !id.is_multiple_of(3);
            let mut expected = bodies.clone();
            for b in &mut expected { b.movable &= allow(b.id); }
            let (mut m, mut t) = (Vec::new(), Vec::new());
            let n = separate_spatial_with(
                &bodies, DT, &mut m, &mut t, &mut Vec::new(), &mut Vec::new(),
                first_contact(&bodies, &mut Vec::new(), allow),
            );
            let (mut all, mut touched) = (Vec::new(), Vec::new());
            let count = separate_spatial_into(&expected, DT, &mut all, &mut touched, &mut Vec::new(), &mut Vec::new());
            assert_eq!((t, n), (touched, count));
            let bits = |row: [f32; 2]| row.map(f32::to_bits);
            assert!(m.into_iter().map(bits).eq(all.into_iter().map(bits)));
        }
    }

    #[test]
    fn chains_count_only_the_matching_cell_and_space_and_clear_all_links() {
        let mut same = body(1, -17.0, 13.0, true);
        same.space = Space::World(42);
        let mut other = same;
        other.space = Space::Interior(42);
        let b: Vec<Body> = (0..40).map(|id| Body { id, ..if id % 2 == 0 { same } else { other } }).collect();
        let (mut m, mut t, mut grid, mut next) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for &n in &[40, 10, 17, 40] {
            let got = separate_spatial_into(&b[..n], DT, &mut m, &mut t, &mut grid, &mut next);
            let pairs = |k: usize| (k * (k - 1) / 2) as u64;
            assert_eq!(got, pairs(n / 2) + pairs(n - n / 2));
            assert!(t.iter().all(|x| *x));
        }
        let mut far = same;
        far.feet[0] = f32::NAN;
        assert_eq!(separate_spatial_into(&[same, other, far], DT, &mut m, &mut t, &mut grid, &mut next), 0);
        assert_eq!(t, [false; 3]);
    }

    #[test]
    fn spatial_separation_matches_brute_force_and_cuts_pairs() {
        let mut bodies = Vec::new();
        // Scattered bodies across positive and negative cells, plus overlapping clusters
        // straddling cell boundaries (64.0 multiples) and a second space / upper floor.
        for i in 0..120u32 {
            let x = (i as f32 - 60.0) * 80.0;
            let y = ((i * 7) % 30) as f32 * 90.0 - 1200.0;
            bodies.push(body(100 + i, x, y, i % 3 != 0));
        }
        // Cluster straddling (64.0, 64.0) boundary.
        bodies.push(body(500, 63.0, 63.0, true));
        bodies.push(body(501, 65.0, 65.0, true));
        bodies.push(body(502, 64.0, 48.0, false));
        bodies.push(body(503, 64.0, 64.0, true));
        // Coincident pair in negative coordinates.
        bodies.push(body(504, -128.0, -64.0, true));
        bodies.push(body(505, -128.0, -64.0, true));
        // Upper floor and other space at same x, y: must not interact.
        bodies.push(Body { id: 506, space: HERE, feet: [64.0, 64.0, 150.0], movable: true, radius: RADIUS });
        bodies.push(Body { id: 507, space: Space::Interior(2), feet: [64.0, 64.0, 0.0], movable: true, radius: RADIUS });
        spatial_matches_brute(&bodies);
        // A wide creature reaches past a person's cell: its neighbours are still all found.
        bodies.push(wide(600, 400.0, GIANT));
        bodies.push(wide(601, 400.0 + 1.9 * GIANT, GIANT));
        bodies.push(body(602, 400.0 - GIANT - 0.9 * RADIUS, 0.0, true));
        spatial_matches_brute(&bodies);
    }

    /// The grid finds the same touching bodies as testing every pair, with far fewer tests.
    fn spatial_matches_brute(bodies: &[Body]) {
        let (mut m_brute, mut t_brute) = (Vec::new(), Vec::new());
        let brute_pairs = separate_brute_into(bodies, DT, &mut m_brute, &mut t_brute);

        let (mut m_spatial, mut t_spatial) = (Vec::new(), Vec::new());
        let (mut grid, mut next) = (Vec::new(), Vec::new());
        let spatial_pairs = separate_spatial_into(bodies, DT, &mut m_spatial, &mut t_spatial, &mut grid, &mut next);

        assert_eq!(t_spatial, t_brute);
        for (i, (a, b)) in m_spatial.iter().zip(&m_brute).enumerate() {
            assert!((a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4, "body {i}: spatial={a:?} brute={b:?}");
        }
        assert!(spatial_pairs * 10 < brute_pairs, "expected >=10x fewer pairs: spatial={spatial_pairs}, brute={brute_pairs}");
    }
}
