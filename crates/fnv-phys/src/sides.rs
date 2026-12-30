//! Loose things stay on their side of a surface (docs/spec-notes/physics.md §5.6).
//!
//! The mesh of a floor, a desk or a shelf is a sheet with no thickness and no inside: a
//! contact pushes a body to whichever side of it the body's middle is on. An item whose
//! middle is a hair under the sheet it lies in is therefore pushed down through it, and one
//! that crosses it in a step is let go below. Three rules keep items where they belong:
//!
//! - **Taking an item wakes only what it held up** ([`PhysWorld::lies_on`]). rapier wakes
//!   every body near one that is removed, and with each its whole pile. A neighbour that
//!   lies on something else as well stays asleep, as does one the item merely lay on or
//!   stood beside.
//! - **An item placed into a surface is put onto it before it first moves**
//!   ([`PhysWorld::first_move`]). Clutter lies exactly where the level data has it, asleep,
//!   often sunk into its desk by more than half its height. When something wakes it, it is
//!   lifted by what it was sunk. One that lies in a solid with no way up (a drawer, a shelf
//!   under a counter whose collision is one block) or over nothing at all (in a display case
//!   with a shell only, beyond a room's walls) is held where it is, as a fixed body, until
//!   somebody takes hold of it or what it lies in is gone.
//! - **No part of an item passes a fixed surface in a step** ([`PhysWorld::keep_sides`]).
//!   The way each part's middle went in the step is tested; a part that went through puts
//!   the item back where it was before the step, without the speed that took it there. One
//!   that falls with nothing under it (off a shelf into the gap beside a room's wall) is put
//!   back where the level data had it, and held there.
//!
//! [design] A loose item rests on the shells of both shapes. An item placed closer keeps
//! the room it has until it has been clear of everything ([`PhysWorld::fit_shell`]).
//!
//! Only references' loose bodies: ragdolls and gore have rapier's full continuous
//! collision, vehicles and what hangs in joints have holds of their own, and what the
//! player or a mod carries goes where it is carried. `NVF_PHYS_SIDES=0` turns all of it off,
//! `NVF_PHYS_SHELLS=0` the shells alone.

use crate::world::{Owner, PhysWorld, TERRAIN_SHELL};
use rapier3d::prelude::*;
use std::collections::HashMap;

/// A way shorter than this (game units) is added to the next step's, and tested every
/// [`TESTED_ANYWAY`] steps: a body all but at rest may sink under a surface as well.
const TESTED_WAY: f32 = 0.1;
const TESTED_ANYWAY: u64 = 16;
/// How far over a surface a body is put (game units).
const CLEAR: f32 = 0.1;
/// How far an item is lifted out of what it is sunk in at most (game units) [design]. A desk
/// whose collision is one block over its writing surface, a sink that is solid to its rim, a
/// bottle stuck in rubble: there it would stand on something nobody sees and slide off, so
/// it stays where it was put.
const MOST_UP: f32 = 6.0;
/// An item wholly under a surface by no more than this (game units), with nothing as near
/// under it, was put on it: a desk's collision may lie over the top that is drawn.
const JUST_UNDER: f32 = 2.0;
/// An overlap with a fixed thing deeper than this (game units) holds an item where it was put.
const HELD_DEEP: f32 = 2.0;
/// The share of a contact's push that points up from which it carries.
const CARRIES: f32 = 0.35;
/// How far outside what carries it a body's centre of mass may lie (game units).
const BALANCE: f32 = 0.5;
/// Put back this often within [`AGAIN_STEPS`] steps of the last time, an item is moved out
/// of the surface with all its parts, and at [`GIVE_UP`] it is held where it is.
const MOVE_OUT: u32 = 3;
const GIVE_UP: u32 = 24;
const AGAIN_STEPS: u64 = 30;
/// Falling faster than this (game units/s), an item is looked for something under it.
const FALLS: f32 = 300.0;
/// As far under it as this (game units).
const UNDER: f32 = 20_000.0;

/// On unless `NVF_PHYS_SIDES=0`.
pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PHYS_SIDES").map_or(true, |v| v.trim() != "0"))
}

/// On unless `NVF_PHYS_SHELLS=0`.
fn shells() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PHYS_SHELLS").map_or(true, |v| v.trim() != "0"))
}

/// What [`PhysWorld::sides_counts`] tells (diagnostics).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct SidesCounts {
    /// Items lifted out of what they were placed in when they first moved.
    pub lifted: u64,
    /// Items held where they were placed.
    pub held: u64,
    /// Items put back on their side of a surface.
    pub put_back: u64,
    /// Sleeping neighbours of a removed body left asleep, and those woken.
    pub left_asleep: u64,
    pub woken: u64,
}

/// One convex part of a watched body.
#[derive(Debug, Clone, Copy)]
struct Part {
    collider: ColliderHandle,
    /// Its middle, on the body.
    middle: Vector,
    /// Where that was when its way was last tested.
    last: Vector,
}

#[derive(Debug, Clone, Default)]
struct Watched {
    parts: Vec<Part>,
    /// How often it was put back lately, and in which step last.
    back: u32,
    back_at: u64,
    /// The step it was last seen awake in.
    seen: u64,
    /// Where the level data had it, when it has not slept since.
    home: Option<Pose>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sides {
    off: bool,
    /// References' colliders have their contact shells.
    shells: bool,
    /// Added asleep and not moved since: where the level data has them.
    placed: HashMap<RigidBodyHandle, Pose>,
    /// Those of them placed since the contacts were last looked for.
    to_fit: Vec<RigidBodyHandle>,
    /// The loose bodies awake.
    watched: HashMap<RigidBodyHandle, Watched>,
    /// Held as fixed bodies.
    held: Vec<RigidBodyHandle>,
    /// Those of them that become fixed at the start of the next step: rapier's islands take
    /// a changed type up within a step (`crate::islands`).
    to_fix: Vec<RigidBodyHandle>,
    /// Left asleep beside something taken, until rapier takes the removal up.
    pub(crate) left: Vec<RigidBodyHandle>,
    counts: SidesCounts,
    /// The storage of a step's list.
    awake: Vec<RigidBodyHandle>,
}

impl Sides {
    pub(crate) fn new() -> Sides {
        Sides { off: !enabled(), shells: enabled() && shells(), ..Default::default() }
    }

    /// `b` was added asleep at `at`.
    pub(crate) fn placed(&mut self, b: RigidBodyHandle, at: Pose) {
        if !self.off {
            self.placed.insert(b, at);
            self.to_fit.push(b);
        }
    }

    /// `b` is gone, or was put somewhere: nothing known of it holds.
    pub(crate) fn forget(&mut self, b: RigidBodyHandle) {
        self.placed.remove(&b);
        self.watched.remove(&b);
    }

    pub(crate) fn has_shells(&self) -> bool {
        self.shells
    }

    pub(crate) fn is_off(&self) -> bool {
        self.off
    }

    pub(crate) fn holds(&self, b: RigidBodyHandle) -> bool {
        self.held.contains(&b)
    }
}

/// The sleeping loose bodies near bodies that are being removed.
#[derive(Debug, Default)]
pub(crate) struct Near {
    /// Those that lie as well without them, and those that do not.
    lie: Vec<RigidBodyHandle>,
    fall: Vec<RigidBodyHandle>,
    /// Which collider of the removed ones each is near.
    pairs: Vec<(ColliderHandle, RigidBodyHandle)>,
}

/// What to do with an item about to move from where it was placed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum First {
    /// It lies on what is under it.
    Free,
    /// It is sunk by this much.
    Lift(Real),
    Hold,
}

/// A fixed surface on a way.
pub(crate) struct Met {
    pub(crate) collider: ColliderHandle,
    pub(crate) at: Vector,
    /// Towards where the way came from.
    pub(crate) normal: Vector,
}

/// Whether `com` lies over the points `on`, seen from above: inside the area they span or
/// within `slack` of it.
fn balanced(on: &[[Real; 2]], com: [Real; 2], slack: Real) -> bool {
    let d: Vec<[Real; 2]> = on.iter().map(|p| [p[0] - com[0], p[1] - com[1]]).collect();
    let mut turn: Vec<Real> = d.iter().map(|p| p[1].atan2(p[0])).collect();
    turn.sort_by(Real::total_cmp);
    if turn.len() >= 3 {
        let round = std::f32::consts::TAU;
        let widest = (0..turn.len()).map(|i| if i + 1 < turn.len() { turn[i + 1] - turn[i] } else { turn[0] + round - turn[i] }).fold(0.0, Real::max);
        if widest <= std::f32::consts::PI {
            return true;
        }
    }
    // Outside: how far from the nearest line between two of them.
    let near = |a: [Real; 2], b: [Real; 2]| {
        let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
        let l = vx * vx + vy * vy;
        let t = if l > 0.0 { (-(a[0] * vx + a[1] * vy) / l).clamp(0.0, 1.0) } else { 0.0 };
        (a[0] + t * vx).hypot(a[1] + t * vy)
    };
    (0..d.len()).any(|i| (i..d.len()).any(|j| near(d[i], d[j]) <= slack))
}

impl PhysWorld {
    /// Whether loose items and corpses' limbs are kept on their side of what they meet (the
    /// default without `NVF_PHYS_SIDES=0`), for tests. The shells stay as they are.
    pub fn set_keep_sides(&mut self, on: bool) {
        self.sides.off = !on;
    }

    /// How often each rule of `crate::sides` was needed so far (diagnostics).
    pub fn sides_counts(&self) -> SidesCounts {
        self.sides.counts
    }

    /// Whether reference `form_id` is held where it was placed (see the module notes).
    pub fn ref_held_in_place(&self, form_id: u32) -> bool {
        self.refs.get(&form_id).is_some_and(|bs| bs.iter().any(|&b| self.sides.holds(b)))
    }

    /// A loose body of a reference that these rules are for: dynamic, not a vehicle's.
    fn is_loose(&self, h: RigidBodyHandle) -> bool {
        self.w.bodies.get(h).is_some_and(|b| b.is_dynamic() && b.is_enabled() && matches!(Owner::decode(b.user_data), Some(Owner::Ref { .. }))) && !self.vehicle_bodies.contains_key(&h)
    }

    /// Whether the fixed thing `c` stops loose body `h`: all do, but a corpse at rest only what
    /// its bodies have contacts with, so not the ash pile it left
    /// ([`PhysWorld::set_ref_passes_ragdoll`]), and nothing with a part that blew apart
    /// ([`PhysWorld::set_ragdoll_undrawn`]).
    fn stops(&self, h: RigidBodyHandle, c: &Collider) -> bool {
        let Some(&part) = c.parent().and_then(|b| self.ragdoll_of.get(&b)) else { return true };
        self.ragdoll_body_meets(part, self.w.bodies.get(h).and_then(|b| Owner::decode(b.user_data)))
    }

    fn is_jointed(&self, h: RigidBodyHandle) -> bool {
        self.w.impulse_joints.attached_joints(h).next().is_some() || self.w.multibody_joints.rigid_body_link(h).is_some()
    }

    /// The first fixed surface that collider `mine` would touch on the straight way from `a`
    /// to `b`. Solids `a` lies in are passed over, and listed in `within`.
    pub(crate) fn met(&self, mine: &Collider, a: Vector, b: Vector, within: &mut Vec<ColliderHandle>, solid: &dyn Fn(&Collider) -> bool) -> Option<Met> {
        let way = b - a;
        let len = way.length();
        if !(len > 0.0 && len.is_finite()) {
            return None;
        }
        let ray = Ray::new(a, way / len);
        let (groups, solver) = (mine.collision_groups(), mine.solver_groups());
        for _ in 0..8 {
            let meets = |h: ColliderHandle, c: &Collider| !within.contains(&h) && solid(c) && groups.test(c.collision_groups()) && solver.test(c.solver_groups());
            let filter = QueryFilter::only_fixed().exclude_sensors().predicate(&meets);
            let (collider, hit) = self.w.query_pipeline_with_filter(filter).cast_ray_and_get_normal(&ray, len, true)?;
            if hit.time_of_impact <= 1.0e-6 {
                within.push(collider);
                continue;
            }
            let normal = if hit.normal.dot(ray.dir) > 0.0 { -hit.normal } else { hit.normal };
            return Some(Met { collider, at: ray.point_at(hit.time_of_impact), normal });
        }
        None
    }

    /// The parts of body `h`: each collider's middle, on the body and at pose `at`.
    fn parts(&self, h: RigidBodyHandle, at: &Pose) -> Vec<Part> {
        let Some(b) = self.w.bodies.get(h) else { return Vec::new() };
        let part = |&collider: &ColliderHandle| {
            let c = self.w.colliders.get(collider)?;
            let com = c.mass_properties().local_com;
            let middle = if com.is_finite() && c.shape().is_convex() { com } else { c.shape().compute_local_aabb().center() };
            let middle = c.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY) * middle;
            middle.is_finite().then(|| Part { collider, middle, last: *at * middle })
        };
        b.colliders().iter().filter_map(part).collect()
    }

    /// Whether the item placed at `at` is sunk into something (see the module notes).
    fn first_place(&self, h: RigidBodyHandle, at: &Pose) -> First {
        let Some(b) = self.w.bodies.get(h) else { return First::Free };
        let u = self.k;
        let stops = |c: &Collider| self.stops(h, c);
        let (mut lift, mut over_something) = (0.0, false);
        for p in self.parts(h, at) {
            let c = &self.w.colliders[p.collider];
            if !c.is_enabled() {
                continue;
            }
            let m = p.last;
            let box_ = c.shape().compute_aabb(&(*at * c.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY)));
            let (top, bottom) = (box_.maxs.z, box_.mins.z);
            let over = |z: Real| Vector::new(m.x, m.y, z);
            // Down from its top to its middle: a surface it is sunk into by more than half.
            let mut within = Vec::new();
            let surface = self.met(c, over(top + 0.02 * u), m, &mut within, &stops).map(|s| s.at.z);
            // Or it lies in a solid: that one's top.
            let solid = (!within.is_empty()).then(|| {
                let ray = Ray::new(over(top + MOST_UP * u), -Vector::Z);
                within.iter().filter_map(|&s| self.w.colliders.get(s)).map(|s| s.shape().cast_ray(s.position(), &ray, top + MOST_UP * u - m.z, true).filter(|&t| t > 0.0).map(|t| ray.origin.z - t)).try_fold(Real::NEG_INFINITY, |z, t| t.map(|t| z.max(t)))
            });
            let on = match (solid, surface) {
                (Some(None), _) => return First::Hold,
                (Some(Some(z)), s) => Some(s.map_or(z, |s| s.max(z))),
                (None, Some(z)) => Some(z),
                (None, None) => self.met(c, over(top + JUST_UNDER * u), over(top), &mut Vec::new(), &stops).filter(|_| self.met(c, m, over(bottom - JUST_UNDER * u), &mut Vec::new(), &stops).is_none()).map(|s| s.at.z),
            };
            if let Some(z) = on {
                let up = z - bottom + CLEAR * u;
                if up > MOST_UP * u {
                    return First::Hold;
                }
                // Room for it there?
                if self.met(c, over(z + 0.5 * CLEAR * u), over(top + up), &mut Vec::new(), &stops).is_some() {
                    return First::Hold;
                }
                lift = lift.max(up);
                over_something = true;
            }
            over_something |= !self.has_ground(m) || self.met(c, m, over(m.z - UNDER * u), &mut within, &stops).is_some() || !within.is_empty();
        }
        if !over_something && !b.colliders().is_empty() {
            First::Hold
        } else if lift > 0.0 {
            First::Lift(lift)
        } else {
            First::Free
        }
    }

    /// Whether what is under `at` is loaded: always indoors, outdoors with the square's ground.
    fn has_ground(&self, at: Vector) -> bool {
        self.terrain.is_empty() || self.terrain.contains_key(&fnv_world::cell_of(at.x / self.k, at.y / self.k))
    }

    /// The contacts of the bodies added and placed since the last look are known: the shells of
    /// the placed ones among them and round them are as thick as they have room for.
    pub(crate) fn fit_new_shells(&mut self) {
        let mut fit = std::mem::take(&mut self.sides.to_fit);
        if !self.sides.shells || self.sides.placed.is_empty() {
            return;
        }
        for &h in &self.new_bodies {
            for &c in self.w.bodies.get(h).map_or(&[][..], |b| b.colliders()) {
                for pair in self.w.contact_pairs_with(c) {
                    let other = if pair.collider1 == c { pair.collider2 } else { pair.collider1 };
                    fit.extend(self.w.colliders.get(other).and_then(|o| o.parent()));
                }
            }
        }
        fit.retain(|h| self.sides.placed.contains_key(h));
        fit.sort_unstable_by_key(|h| h.into_raw_parts());
        fit.dedup();
        for h in fit {
            self.fit_shell(h, true);
        }
    }

    /// The shells of item `h`: whole ones, but as thick as it was placed with room for (`placed`:
    /// it lies there as placed) until it has been clear of everything. With less room than the other
    /// thing's shell its own is negative, and takes from that one.
    fn fit_shell(&mut self, h: RigidBodyHandle, placed: bool) {
        if !self.sides.shells {
            return;
        }
        for i in 0..self.w.bodies.get(h).map_or(0, |b| b.colliders().len()) {
            let c = self.w.bodies[h].colliders()[i];
            let whole = self.shell_of(c) * self.k;
            let Some(mine) = self.w.colliders.get(c) else { continue };
            let has = mine.contact_skin();
            if whole <= 0.0 || (!placed && has >= whole) {
                continue;
            }
            let mut room = whole;
            for pair in self.w.contact_pairs_with(c) {
                let other = if pair.collider1 == c { pair.collider2 } else { pair.collider1 };
                let Some(other) = self.w.colliders.get(other) else { continue };
                room = pair.manifolds().iter().flat_map(|m| &m.points).fold(room, |r, p| r.min(p.dist - other.contact_skin()));
            }
            let to = if placed {
                room.max(-TERRAIN_SHELL * self.k)
            } else if room >= whole {
                whole
            } else {
                continue;
            };
            if to != has {
                self.w.colliders[c].set_contact_skin(to);
            }
        }
    }

    /// Body `h` is somewhere else: its shells are whole until its room there is known.
    pub(crate) fn whole_shell(&mut self, h: RigidBodyHandle) {
        if !self.sides.shells {
            return;
        }
        for c in self.w.bodies.get(h).map_or(Vec::new(), |b| b.colliders().to_vec()) {
            let whole = self.shell_of(c) * self.k;
            self.w.colliders[c].set_contact_skin(whole);
        }
    }

    /// The item at `at` since the level was loaded has been woken: see the module notes.
    /// Whether it was put somewhere.
    fn first_move(&mut self, h: RigidBodyHandle, at: Pose) -> bool {
        match self.first_place(h, &at) {
            First::Free => return false,
            First::Lift(up) => {
                let mut to = at;
                to.translation.z += up;
                let b = &mut self.w.bodies[h];
                // What struck it moves it on; what pushed it down or turned it was the overlap.
                let v = b.linvel();
                b.set_position(to, true);
                b.set_linvel(Vector::new(v.x, v.y, v.z.max(0.0)), true);
                b.set_angvel(Vector::ZERO, true);
                self.body_placed(h);
                self.sides.counts.lifted += 1;
            }
            First::Hold => self.hold_in_place(h, at),
        }
        true
    }

    /// Body `h` stays at `at`, as a fixed body.
    fn hold_in_place(&mut self, h: RigidBodyHandle, at: Pose) {
        let b = &mut self.w.bodies[h];
        b.set_linvel(Vector::ZERO, false);
        b.set_angvel(Vector::ZERO, false);
        b.set_position(at, false);
        self.body_placed(h);
        self.sides.held.push(h);
        self.sides.to_fix.push(h);
        self.sides.counts.held += 1;
        tracing::debug!("physics: {:?} is held where it lies: in a solid, or over nothing", Owner::decode(self.w.bodies[h].user_data));
    }

    /// Before a step: what was held in the last one is a fixed body from now on.
    pub(crate) fn fix_held(&mut self) {
        for h in std::mem::take(&mut self.sides.to_fix) {
            if let Some(b) = self.w.bodies.get_mut(h).filter(|_| self.sides.held.contains(&h)) {
                b.set_body_type(RigidBodyType::Fixed, false);
            }
        }
    }

    /// Reference `form_id` is loose again, when it was held where it was placed: somebody
    /// takes hold of it.
    pub(crate) fn let_loose(&mut self, form_id: u32) {
        let bodies = self.refs.get(&form_id).cloned().unwrap_or_default();
        self.loosen(true, |h, _| bodies.contains(&h));
    }

    /// The held bodies that `which` picks are loose again, awake or asleep.
    fn loosen(&mut self, awake: bool, which: impl Fn(RigidBodyHandle, &PhysWorld) -> bool) {
        let loose: Vec<RigidBodyHandle> = self.sides.held.iter().copied().filter(|&h| which(h, self)).collect();
        for h in loose {
            self.sides.held.retain(|&x| x != h);
            if let Some(b) = self.w.bodies.get_mut(h) {
                b.set_body_type(RigidBodyType::Dynamic, awake);
                if awake {
                    self.struck.push(h);
                } else {
                    // As clutter added asleep (`PhysWorld::update_queries`).
                    b.sleep();
                    self.pending_sleep.push(h);
                }
                self.mark_dirty_bodies();
            }
        }
    }

    /// After a step: every awake loose body is on the side of the fixed surfaces it was on
    /// before (see the module notes).
    pub(crate) fn keep_sides(&mut self) {
        if self.sides.off {
            return;
        }
        let mut awake = std::mem::take(&mut self.sides.awake);
        awake.clear();
        awake.extend(self.w.islands.active_bodies().filter(|&h| self.is_loose(h)));
        let step = self.steps;
        let carried = self.carried();
        for &h in &awake {
            if carried.contains(&Some(h)) {
                // Carried: it goes where it is taken, and starts from there when let go.
                self.sides.forget(h);
                continue;
            }
            let placed = self.sides.placed.remove(&h);
            self.fit_shell(h, false);
            if let Some(at) = placed.filter(|_| !self.is_jointed(h)) {
                if self.first_move(h, at) {
                    // Its way counts from there on.
                    continue;
                }
            }
            let before = self.before.pose(h).or(placed);
            let mut watched = match self.sides.watched.remove(&h) {
                Some(w) => w,
                None => {
                    let at = before.unwrap_or(*self.w.bodies[h].position());
                    Watched { parts: if self.is_jointed(h) { Vec::new() } else { self.parts(h, &at) }, home: placed, ..Default::default() }
                }
            };
            watched.seen = step;
            self.keep_side(h, before, &mut watched);
            if !self.sides.holds(h) {
                self.sides.watched.insert(h, watched);
            }
        }
        self.sides.watched.retain(|_, w| w.seen == step);
        self.sides.awake = awake;
    }

    /// The parts of body `h` that went their [`TESTED_WAY`]: through nothing, or the body is
    /// put back where it was `before` the step.
    fn keep_side(&mut self, h: RigidBodyHandle, before: Option<Pose>, watched: &mut Watched) {
        let u = self.k;
        let now = *self.w.bodies[h].position();
        let stops = |c: &Collider| self.stops(h, c);
        let mut through = None;
        let anyway = self.steps.is_multiple_of(TESTED_ANYWAY);
        for p in &mut watched.parts {
            let to = now * p.middle;
            if !anyway && (to - p.last).length_squared() < (TESTED_WAY * u).powi(2) {
                continue;
            }
            let Some(c) = self.w.colliders.get(p.collider) else { continue };
            if let Some(met) = self.met(c, p.last, to, &mut Vec::new(), &stops) {
                through = Some((*p, met));
                break;
            }
            p.last = to;
        }
        let Some((part, met)) = through else {
            if self.falls_out(h, watched) {
                self.hold_in_place(h, watched.home.unwrap_or(now));
            }
            return;
        };
        if self.steps > watched.back_at + AGAIN_STEPS {
            watched.back = 0;
        }
        watched.back += 1;
        watched.back_at = self.steps;
        self.sides.counts.put_back += 1;
        let n = met.normal;
        if watched.back >= GIVE_UP {
            self.hold_in_place(h, before.unwrap_or(now));
            return;
        }
        let mut to = before.unwrap_or(now);
        let b = &self.w.bodies[h];
        // How far the parts reach under the surface, at `to`.
        let under = |to: &Pose| {
            let reach = |&c: &ColliderHandle| {
                let c = self.w.colliders.get(c)?;
                let a = c.shape().compute_aabb(&(*to * c.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY)));
                Some((met.at - a.center()).dot(n) + n.abs().dot(a.half_extents()))
            };
            b.colliders().iter().filter_map(reach).fold(0.0, Real::max)
        };
        let out = if watched.back >= MOVE_OUT { under(&to) + CLEAR * u } else { (met.at - to * part.middle).dot(n) + CLEAR * u };
        if out > 0.0 {
            to.translation += n * out;
            // Not through the next surface: between the two there is no room for it.
            let stops = |c: &Collider| self.stops(h, c);
            let blocked = |p: &Part| self.w.colliders.get(p.collider).is_some_and(|c| self.met(c, p.last, to * p.middle, &mut Vec::new(), &stops).is_some());
            if watched.back >= MOVE_OUT && watched.parts.iter().any(blocked) {
                self.hold_in_place(h, before.unwrap_or(now));
                return;
            }
        }
        let v = b.linvel();
        let b = &mut self.w.bodies[h];
        b.set_position(to, true);
        b.set_linvel(v - n * v.dot(n).min(0.0), true);
        b.set_angvel(Vector::ZERO, true);
        self.body_placed(h);
        for p in &mut watched.parts {
            p.last = to * p.middle;
        }
        tracing::debug!("physics: {:?} went through {:?} at {:?}: put back ({} times)", Owner::decode(self.w.bodies[h].user_data), self.w.colliders.get(met.collider).and_then(|c| Owner::decode(c.user_data)), crate::convert::arr3(met.at / u), watched.back);
    }

    /// Whether item `h`, awake since it left where the level data had it, falls with nothing
    /// under it. Outdoors that can be ground not loaded yet.
    fn falls_out(&self, h: RigidBodyHandle, watched: &Watched) -> bool {
        let u = self.k;
        if watched.home.is_none() || self.w.bodies[h].linvel().z > -FALLS * u {
            return false;
        }
        let stops = |c: &Collider| self.stops(h, c);
        let nothing_under = |p: &Part| self.has_ground(p.last) && self.w.colliders.get(p.collider).is_none_or(|c| self.met(c, p.last, p.last - Vector::Z * (UNDER * u), &mut Vec::new(), &stops).is_none());
        !watched.parts.is_empty() && watched.parts.iter().all(nothing_under)
    }

    /// The bodies carried by the player's grab and by mods' ones.
    fn carried(&self) -> Vec<Option<RigidBodyHandle>> {
        let grip = self.grip.as_ref().and_then(|g| self.grip_handle(g.on, g.body));
        std::iter::once(grip).filter(Option::is_some).chain(self.mod_grab_bodies().map(Some)).collect()
    }

    /// Before the bodies `gone` are removed: the sleeping loose bodies near them. When what
    /// is `leaving_rest` goes (a disabled reference, [`PhysWorld::remove_ref_leaving_rest`])
    /// they all stay as they are, but for one that something taken in the same moment held
    /// up together with it.
    pub(crate) fn lies_on(&self, gone: &[RigidBodyHandle], leaving_rest: bool) -> Near {
        let mut near = Near::default();
        if self.sides.off {
            return near;
        }
        for &g in gone {
            let Some(b) = self.w.bodies.get(g) else { continue };
            for &c in b.colliders() {
                for pair in self.w.contact_pairs_with(c) {
                    let other = if pair.collider1 == c { pair.collider2 } else { pair.collider1 };
                    let Some(n) = self.w.colliders.get(other).and_then(|o| o.parent()) else { continue };
                    if gone.contains(&n) || !self.is_loose(n) || !self.w.bodies[n].is_sleeping() || self.is_jointed(n) || (leaving_rest && !self.sides.left.contains(&n)) {
                        continue;
                    }
                    near.pairs.push((c, n));
                    if near.lie.contains(&n) || near.fall.contains(&n) {
                        continue;
                    }
                    if self.falls_without(n, gone) { near.fall.push(n) } else { near.lie.push(n) }
                }
            }
        }
        near
    }

    /// Whether body `n` lies on one of `gone`, or stands on something and leans on one, and
    /// is not balanced without. One that hangs in the air beside it was not held up by it.
    fn falls_without(&self, n: RigidBodyHandle, gone: &[RigidBodyHandle]) -> bool {
        let body = &self.w.bodies[n];
        let u = self.k;
        let (mut lies, mut leans, mut carried) = (false, false, Vec::new());
        for &c in body.colliders() {
            for pair in self.w.contact_pairs_with(c) {
                let first = pair.collider1 == c;
                let other = if first { pair.collider2 } else { pair.collider1 };
                let (Some(mine), Some(o)) = (self.w.colliders.get(c), self.w.colliders.get(other)) else { continue };
                let on = o.parent();
                let of_gone = on.is_some_and(|b| gone.contains(&b));
                let fixed = on.and_then(|b| self.w.bodies.get(b)).is_none_or(|b| b.is_fixed());
                let reach = self.w.integration_parameters.prediction_distance() + mine.contact_skin() + o.contact_skin();
                for m in pair.manifolds() {
                    let push = if first { -m.data.normal } else { m.data.normal };
                    for p in m.points.iter().filter(|p| p.dist <= reach) {
                        if of_gone {
                            lies |= push.z > CARRIES;
                            leans |= push.z > -CARRIES;
                        } else if push.z > CARRIES {
                            let (sub, local) = if first { (m.subshape_pos1(), p.local_p1) } else { (m.subshape_pos2(), p.local_p2) };
                            let at = *mine.position() * sub.map_or(local, |s| *s * local);
                            carried.push([at.x, at.y]);
                        } else if fixed && (p.dist < -HELD_DEEP * u || (push.z < -CARRIES && p.dist < -CLEAR * u)) {
                            // Sunk into something: it lies there because it was put there.
                            return false;
                        }
                    }
                }
            }
        }
        let com = body.center_of_mass();
        (lies || leans && !carried.is_empty()) && !balanced(&carried, [com.x, com.y], BALANCE * u)
    }

    /// The bodies `gone` are being removed, fixed ones among them: what was held in or over
    /// one of those is loose again. It falls, or sleeps on in the air when they are only
    /// disabled (`leaving_rest`).
    pub(crate) fn loosen_near(&mut self, gone: &[RigidBodyHandle], leaving_rest: bool) {
        if self.sides.held.is_empty() {
            return;
        }
        let boxes = |b: &RigidBodyHandle| -> Vec<Aabb> { self.w.bodies.get(*b).into_iter().flat_map(|b| b.colliders()).filter_map(|&c| self.w.colliders.get(c)).map(|c| c.compute_aabb().loosened(self.k)).collect() };
        let near: Vec<Aabb> = gone.iter().filter(|&&b| self.w.bodies.get(b).is_some_and(|b| b.is_fixed()) && !self.sides.holds(b)).flat_map(boxes).collect();
        if !near.is_empty() {
            self.loosen(!leaving_rest, |h, w| !gone.contains(&h) && w.w.bodies.get(h).is_some_and(|b| b.colliders().iter().filter_map(|&c| w.w.colliders.get(c)).any(|c| near.iter().any(|a| a.intersects(&c.compute_aabb())))));
        }
    }

    /// Once the bodies that those `near` were near are gone. rapier wakes every body near a
    /// removed one, but for those it is asked to leave asleep, and with a body its whole
    /// island: what the removed ones alone held together is split first.
    pub(crate) fn settle_neighbours(&mut self, near: Near, leaving_rest: bool) {
        let Near { lie, fall, pairs } = near;
        if !leaving_rest {
            self.sides.counts.left_asleep += lie.len() as u64;
            for (c, n) in pairs.into_iter().filter(|(_, n)| lie.contains(n)) {
                self.w.narrow_phase.removal_leaves_asleep(c, n);
                self.w.islands.split_sleeping_island_of(&mut self.w.bodies, n);
            }
            self.sides.left.extend(lie);
        }
        self.sides.counts.woken += fall.len() as u64;
        for h in fall {
            if let Some(b) = self.w.bodies.get_mut(h) {
                b.wake_up(true);
                self.struck.push(h);
            }
        }
    }

    /// Body `h` is gone.
    pub(crate) fn sides_forget(&mut self, h: RigidBodyHandle) {
        self.sides.forget(h);
        self.sides.held.retain(|&x| x != h);
    }
}

#[cfg(test)]
mod tests {
    use super::balanced;

    #[test]
    fn a_body_balances_over_what_carries_it() {
        let square = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        assert!(balanced(&square, [0.0, 0.0], 0.1));
        assert!(balanced(&square, [0.9, 0.9], 0.1));
        assert!(balanced(&square, [1.05, 0.0], 0.1), "just outside");
        assert!(!balanced(&square, [1.5, 0.0], 0.1));
        assert!(!balanced(&square[..2], [0.0, 0.0], 0.1), "beside an edge");
        assert!(balanced(&square[..2], [0.0, -1.0], 0.1), "on it");
        assert!(balanced(&square[..1], [-1.0, -1.05], 0.1), "on a point");
        assert!(!balanced(&[], [0.0, 0.0], 0.1));
    }
}
