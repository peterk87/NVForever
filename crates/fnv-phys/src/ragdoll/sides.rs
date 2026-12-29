//! A corpse's limbs stay on the side of walls and floors its body is on
//! (docs/spec-notes/ragdoll.md §4).
//!
//! An actor that dies beside a wall has an arm or its weapon hand through it, one that
//! dies on a thin floor its feet a little under it, and a limb flung hard is through a board
//! before the next look. A mesh has no inside: from the moment a limb's middle is beyond
//! the sheet, contacts hold it there, pulling at the joint, until the corpse is fixed at
//! rest with an arm in the wall.
//!
//! So while a corpse moves, the way from each body over the joint to the next is looked at
//! for a fixed surface. The bodies beyond one, seen from the heaviest part of the corpse,
//! are drawn back over it ([`BACK_SPEED`]), and no contact with a fixed thing pushes them
//! the other way meanwhile.

use super::RagdollBodies;
use crate::convert::vec3;
use crate::sides::Met;
use crate::world::{Owner, PhysWorld};
use rapier3d::prelude::*;

/// Seconds between two looks at a corpse with every limb on its side.
const LOOK_EVERY: f64 = 1.0 / 15.0;
/// How fast a limb is drawn back, game units a second.
const BACK_SPEED: f32 = 150.0;
/// For how long at most, seconds: one that something holds there is let be, or the corpse
/// never comes to rest.
const LONGEST: f32 = 1.5;

/// How squarely a push has to be against the way back to be left out: the cosine between the
/// two. The floor pushes across the way back over a wall, and stays solid.
const AGAINST: f32 = 0.2;

/// A body beyond a surface.
#[derive(Debug, Clone, Copy)]
struct Astray {
    /// The surface's normal, to the side of the rest.
    back: Vector,
    of: ColliderHandle,
    /// It has an inside, and is no mesh.
    solid: bool,
}

/// Which of a ragdoll's bodies are beyond a fixed surface.
#[derive(Debug, Clone, Default)]
pub(crate) struct LimbSides {
    /// Per body; empty when none is.
    astray: Vec<Option<Astray>>,
    /// The world's seconds when it was last looked for.
    looked: Option<f64>,
    /// Seconds limbs have been drawn back.
    drawn: f32,
}

impl LimbSides {
    /// Whether a limb is on its way back over a surface.
    pub(super) fn is_drawn_back(&self) -> bool {
        !self.astray.is_empty()
    }

    /// Whether a push of collider `by` along `push` keeps body `i` from coming back.
    pub(super) fn is_wrong_way(&self, i: u16, by: ColliderHandle, push: Vector) -> bool {
        self.astray.get(i as usize).copied().flatten().is_some_and(|a| {
            let along = push.dot(a.back);
            // Out of a solid by the nearest way: down into the floor, for an arm low in a wall.
            along < if a.solid && by == a.of { AGAINST } else { -AGAINST }
        })
    }
}

impl PhysWorld {
    /// The bodies (by index) of an actor's ragdoll that a fixed surface parts from the
    /// rest of it now, and whose that is. Of what was added since the last step or query it
    /// knows after [`PhysWorld::update_queries`].
    pub fn ragdoll_astray(&self, form_id: u32) -> Vec<(usize, Option<Owner>)> {
        let Some(r) = self.ragdolls.get(&form_id) else { return Vec::new() };
        let on = |a: Astray| self.w.colliders.get(a.of).and_then(|c| Owner::decode(c.user_data));
        self.limbs_astray(form_id, r, false).iter().enumerate().filter_map(|(i, a)| a.map(|a| (i, on(a)))).collect()
    }

    /// Before a step: find the limbs of the moving corpses that are beyond a surface and
    /// draw them back (see the module notes).
    pub(crate) fn draw_limbs_back(&mut self) {
        if self.ragdolls.is_empty() || self.sides.is_off() {
            return;
        }
        let now = self.stepped_secs();
        let moves = |r: &RagdollBodies| !r.at_rest && !r.object && !r.living && r.bodies.iter().flatten().any(|&h| self.w.bodies.get(h).is_some_and(|b| !b.is_sleeping()));
        let due = |s: &LimbSides| s.drawn < LONGEST && (!s.astray.is_empty() || s.looked.is_none_or(|t| now - t >= LOOK_EVERY));
        let look: Vec<u32> = self.ragdolls.iter().filter(|(_, r)| moves(r) && (due(&r.sides) || !r.sides.astray.is_empty())).map(|(&id, _)| id).collect();
        for id in look {
            let r = &self.ragdolls[&id];
            let mut sides = LimbSides { astray: Vec::new(), looked: Some(now), drawn: r.sides.drawn };
            if due(&r.sides) {
                sides.astray = self.limbs_astray(id, r, r.sides.looked.is_some());
            }
            let was = !r.sides.astray.is_empty();
            let is = !sides.astray.is_empty();
            if is {
                sides.drawn += self.params.dt;
            }
            for (i, h) in r.bodies.iter().enumerate() {
                let Some(b) = h.and_then(|h| self.w.bodies.get_mut(h)) else { continue };
                if was != is {
                    for &c in b.colliders() {
                        if let Some(c) = self.w.colliders.get_mut(c) {
                            c.set_active_hooks(if is { ActiveHooks::FILTER_CONTACT_PAIRS | ActiveHooks::MODIFY_SOLVER_CONTACTS } else { ActiveHooks::FILTER_CONTACT_PAIRS });
                        }
                    }
                }
                if let Some(a) = sides.astray.get(i).copied().flatten() {
                    let v = b.linvel();
                    let more = BACK_SPEED * self.k - v.dot(a.back);
                    if more > 0.0 {
                        b.set_linvel(v + a.back * more, true);
                    }
                }
            }
            if let Some(r) = self.ragdolls.get_mut(&id) {
                r.sides = sides;
            }
        }
    }

    /// Per body of `r` the surface it is beyond; empty when none is. `near`: only joints
    /// whose bodies are near something fixed are looked at, as of the last step.
    fn limbs_astray(&self, form_id: u32, r: &RagdollBodies, near: bool) -> Vec<Option<Astray>> {
        let n = r.bodies.len();
        let body = |i: usize| r.bodies.get(i).copied().flatten().and_then(|h| self.w.bodies.get(h));
        let near_fixed: Vec<bool> = (0..n).map(|i| !near || body(i).is_some_and(|b| self.near_fixed(b))).collect();
        // The bodies that hang together with nothing between them, by the lowest of them.
        let mut part: Vec<usize> = (0..n).collect();
        fn first(part: &[usize], mut i: usize) -> usize {
            while part[i] != i {
                i = part[i];
            }
            i
        }
        let mut parted = Vec::new();
        for (ji, j) in r.data.joints.iter().enumerate() {
            if r.cut.contains(&ji) {
                continue;
            }
            let (Some(a), Some(b)) = (body(j.a), body(j.b)) else { continue };
            let pivot = *a.position() * (vec3(j.pivot_a) * r.scale * self.k);
            let way = [a.center_of_mass(), pivot, b.center_of_mass()];
            let parts = |way| self.between(form_id, a, way);
            // From either end: a body with its middle in a solid leaves that one unseen.
            if (near_fixed[j.a] || near_fixed[j.b]) && parts(way).or_else(|| parts([way[2], way[1], way[0]])).is_some() {
                parted.push((j.a, j.b, way));
            } else {
                let (x, y) = (first(&part, j.a), first(&part, j.b));
                part[x.max(y)] = x.min(y);
            }
        }
        if parted.is_empty() {
            return Vec::new();
        }
        let part: Vec<usize> = (0..n).map(|i| first(&part, i)).collect();
        let mut mass = vec![0.0; n];
        for i in 0..n {
            mass[part[i]] += body(i).map_or(0.0, |b| b.mass());
        }
        let mut astray: Vec<Option<Astray>> = vec![None; n];
        // From the heaviest part outwards, over the joints with something between. What is
        // left then hangs on none of those (cut off): from its own heaviest.
        let mut done = vec![false; n];
        while let Some(root) = (0..n).filter(|&i| !done[i] && mass[i] > 0.0).max_by(|&a, &b| mass[a].total_cmp(&mass[b])) {
            done[root] = true;
            let mut next = vec![root];
            while let Some(p) = next.pop() {
                for &(a, b, way) in &parted {
                    let (out, way) = if part[a] == p && !done[part[b]] {
                        (part[b], way)
                    } else if part[b] == p && !done[part[a]] {
                        (part[a], [way[2], way[1], way[0]])
                    } else {
                        continue;
                    };
                    done[out] = true;
                    next.push(out);
                    // One with its middle in a solid does not see its far side: what hangs on it
                    // goes back with it.
                    let met = body(a).and_then(|b| self.between(form_id, b, way)).map(|m| self.beyond(&m)).or(astray[p]);
                    for i in (0..n).filter(|&i| part[i] == out) {
                        astray[i] = met;
                    }
                }
            }
        }
        astray
    }

    fn beyond(&self, m: &Met) -> Astray {
        let solid = self.w.colliders.get(m.collider).is_some_and(|c| c.shape().as_trimesh().is_none() && c.shape().as_heightfield().is_none());
        Astray { back: m.normal, of: m.collider, solid }
    }

    /// The fixed surface that parts the end of `way` from its start, a way over a joint.
    fn between(&self, form_id: u32, of: &RigidBody, way: [Vector; 3]) -> Option<Met> {
        let mine = of.colliders().first().and_then(|&c| self.w.colliders.get(c))?;
        // Not another corpse at rest, nor what passes through this one.
        let solid = |c: &Collider| match Owner::decode(c.user_data) {
            Some(Owner::Actor { .. } | Owner::Character { .. }) => false,
            Some(Owner::Ref { form_id: f, .. }) => self.passes_ragdoll.get(&f) != Some(&form_id),
            _ => true,
        };
        let mut within = Vec::new();
        match self.met(mine, way[0], way[1], &mut within, &solid) {
            // Through it and back again over the joint.
            Some(m) => ((way[2] - m.at).dot(m.normal) < 0.0).then_some(m),
            None => self.met(mine, way[1], way[2], &mut within, &solid),
        }
    }

    /// Whether anything fixed is near enough to `b` to be a contact pair with it.
    fn near_fixed(&self, b: &RigidBody) -> bool {
        b.colliders().iter().any(|&c| {
            self.w.contact_pairs_with(c).any(|p| {
                let other = if p.collider1 == c { p.collider2 } else { p.collider1 };
                self.w.colliders.get(other).is_some_and(|o| o.parent().and_then(|h| self.w.bodies.get(h)).is_none_or(|b| b.is_fixed()))
            })
        })
    }
}
