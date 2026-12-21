//! Actor hit volumes (docs/design/combat.md §5.2, steps C3 and C8): a kinematic body per
//! placed actor with either one vertical capsule ([`PhysWorld::set_actor_volume`]) or one
//! capsule per body part ([`PhysWorld::set_actor_parts`], posed from the skeleton by the
//! caller each frame), so shots and melee rays hit NPCs and creatures, and say which part.
//!
//! - The colliders are on the Havok BIPED layer while the actor lives and DEAD_BIP once
//!   it is dead (`crate::layers`; the layer names are documented, using them for actors
//!   is our choice). Queries can skip either with `Filter::exclude_layers`.
//! - They take part in no contacts: dynamic clutter is not pushed and the character
//!   controller ignores them [design: combat volumes are for shots, not for walking].
//!
//! Sizes and bone positions come from the caller; this module keeps the shapes where it
//! is told.
//!
//! **Cost of a write** [design: rapier3d 0.36.0 `geometry/broad_phase_bvh/update.rs:79-94,272`,
//! `geometry/collider.rs:439-444`]: placing a capsule attached to the actor's body
//! (`Collider::set_position_wrt_parent`) flags it `PARENT`, which rapier's broad phase treats
//! as a re-parent: at the next refresh the leaf is taken out of the tree and inserted again
//! as a brand-new one, and the whole tree is refitted. So
//! - a call whose volume and parts are bit-identical to the last one writes nothing and does
//!   not dirty the world (counted in `RefreshStats::hitvol_skipped`);
//! - by default ([`PhysWorld::set_standalone_hit_volumes`], on unless switched off), new
//!   actors' capsules are colliders of no body, placed at the pose rapier would give them on
//!   the body (`body pose * local pose`, worked out at the next refresh or step, where rapier
//!   works it out for an attached collider), which flags only `POSITION`: no forced
//!   re-parent. A leaf inside its margin is left alone; one that leaves it is handled as any
//!   moved collider (updated in place, re-inserted by SAH in a small batch, or covered by a
//!   full refit; rapier `update.rs:139,288`). The body is kept (same bodies, same digest).
//!   Switched off, the capsules are attached to the body as before.
//!
//! Exact ties (docs/spec-notes/physics.md §5.1): a first-hit `ray`/`sweep` whose two
//! candidates have the same time of impact (coincident or mirrored capsules) used to return
//! the first in tree-traversal order, so the two representations could pick different
//! winners [observed: `cargo test -p fnv-phys --test synthetic hitvol`, 2026-11-03]. Since
//! #1459 ties are broken by owner (form id, layer, part), then segment (the capsule's index
//! in the parts list, stored with `Owner::encode_segment`), then the hit's geometry, so
//! both representations, and any tree history, give the same answer [design, #1459].

use crate::world::{Owner, PhysWorld};
use crate::{layers, BodyState};
use rapier3d::math::{Pose, Rotation};
use rapier3d::prelude::*;

/// A capsule standing on `feet`: `height` from the bottom of the lower cap to the top of
/// the upper cap, game units. With parts, the actor's overall extent.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct HitVolume {
    pub feet: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub dead: bool,
}

impl HitVolume {
    fn layer(&self) -> u8 {
        if self.dead {
            layers::DEAD_BIP
        } else {
            layers::BIPED
        }
    }

    /// Whether every size and position is finite (a broken skeleton or record can give
    /// NaN, which must not reach rapier).
    pub fn is_finite(&self) -> bool {
        self.feet.iter().all(|v| v.is_finite()) && self.radius.is_finite() && self.height.is_finite()
    }

    /// Centre of the capsule, game units.
    pub fn center(&self) -> [f32; 3] {
        let h = self.height.max(2.0 * self.radius);
        [self.feet[0], self.feet[1], self.feet[2] + h / 2.0]
    }
}

/// One body part's capsule: the segment `a`–`b` (game space) swept by `radius`. `part`
/// is the index of the part in its body part data (BPTD).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PartCapsule {
    pub part: u8,
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub radius: f32,
}

impl PartCapsule {
    /// Whether its segment and radius are finite.
    pub fn is_finite(&self) -> bool {
        self.a.iter().chain(&self.b).all(|v| v.is_finite()) && self.radius.is_finite()
    }

    /// Centre of the part capsule segment, game units.
    pub fn center(&self) -> [f32; 3] {
        [(self.a[0] + self.b[0]) * 0.5, (self.a[1] + self.b[1]) * 0.5, (self.a[2] + self.b[2]) * 0.5]
    }
}

/// The part index of a whole-actor capsule.
pub const WHOLE: u8 = u8::MAX;

/// An actor's body and its colliders.
#[derive(Debug, Clone)]
pub(crate) struct ActorBody {
    body: RigidBodyHandle,
    volume: HitVolume,
    /// (collider, part, half segment length, radius); one with [`WHOLE`] for the single
    /// capsule.
    colliders: Vec<(ColliderHandle, u8, f32, f32)>,
    /// The part capsules of the last [`PhysWorld::set_actor_parts`] that wrote them (empty
    /// after [`PhysWorld::set_actor_volume`]): a call with bit-identical ones writes nothing.
    parts: Vec<PartCapsule>,
    /// Its colliders belong to no body ([`PhysWorld::set_standalone_hit_volumes`] when the
    /// actor's body was made).
    standalone: bool,
    /// Only the rejection box. A possible hit still runs the ordinary query.
    ray_box: Option<Aabb>,
}

/// Whether two volumes are the same to the bit (`PartialEq` would take -0.0 for 0.0).
fn same_volume(a: &HitVolume, b: &HitVolume) -> bool {
    a.feet.map(f32::to_bits) == b.feet.map(f32::to_bits) && a.radius.to_bits() == b.radius.to_bits() && a.height.to_bits() == b.height.to_bits() && a.dead == b.dead
}

/// Whether two lists of part capsules are the same to the bit.
fn same_parts(a: &[PartCapsule], b: &[PartCapsule]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| x.part == y.part && x.a.map(f32::to_bits) == y.a.map(f32::to_bits) && x.b.map(f32::to_bits) == y.b.map(f32::to_bits) && x.radius.to_bits() == y.radius.to_bits())
}

/// In no group and colliding with none: queries (whose filter has no groups) still see it.
pub(crate) const NO_CONTACTS: InteractionGroups = InteractionGroups::new(Group::NONE, Group::NONE, InteractionTestMode::And);

/// Shapes are rebuilt only when their size changes by more than this, game units.
const RESIZE: f32 = 0.5;

impl PhysWorld {
    fn actor_body(&mut self, form_id: u32, v: HitVolume) -> RigidBodyHandle {
        let k = self.k;
        let f = Vector::new(v.feet[0], v.feet[1], v.feet[2]) * k;
        if let Some(a) = self.actors.get(&form_id) {
            let b = a.body;
            if let Some(body) = self.w.bodies.get_mut(b) {
                body.set_translation(f, true);
            }
            return b;
        }
        let owner = Owner::Actor { form_id, layer: v.layer(), part: WHOLE };
        let body = self.insert_body(RigidBodyBuilder::kinematic_position_based().translation(f).user_data(owner.encode()));
        let standalone = self.standalone_hit_volumes;
        self.actors.insert(form_id, ActorBody { body, volume: v, colliders: Vec::new(), parts: Vec::new(), standalone, ray_box: None });
        body
    }

    /// Replace an actor's colliders when their number or parts differ from `want`.
    fn ensure_colliders(&mut self, form_id: u32, want: &[(u8, f32, f32)]) {
        let Some(a) = self.actors.get(&form_id) else { return };
        let same = a.colliders.len() == want.len() && a.colliders.iter().zip(want).all(|(c, w)| c.1 == w.0);
        if same {
            return;
        }
        let (body, standalone) = (a.body, a.standalone);
        let old: Vec<ColliderHandle> = a.colliders.iter().map(|c| c.0).collect();
        for c in old {
            self.w.remove_collider(c);
        }
        let k = self.k;
        // A standalone collider starts where an attached one would: rapier places a new
        // attached collider at `body pose * local pose`, the local pose being the identity
        // here [design: rapier3d 0.36.0 `dynamics/rigid_body_components.rs:1242`].
        let start = self.w.bodies.get(body).map(|b| *b.position() * Pose::IDENTITY);
        let mut cols = Vec::new();
        for &(part, half, radius) in want {
            let co = ColliderBuilder::capsule_z(half * k, radius.max(1.0) * k).collision_groups(NO_CONTACTS).solver_groups(NO_CONTACTS);
            let h = match (standalone, start) {
                (true, Some(pose)) => self.w.insert_collider(co.position(pose), None),
                _ => self.w.insert_collider(co, Some(body)),
            };
            cols.push((h, part, half, radius));
        }
        if let Some(a) = self.actors.get_mut(&form_id) {
            a.colliders = cols;
        }
        // New or replaced hit-volume colliders must go through a full broad-phase
        // registration pass on the next cast/step without altering `DirtyBy::HitVolume`
        // skip semantics for character controllers and no-hitvol queries [design].
        self.hitvol_colliders_changed = true;
    }

    /// Add the single hit capsule of actor reference `form_id`, or move and resize it
    /// (nothing changes when `v` is what it already is).
    pub fn set_actor_volume(&mut self, form_id: u32, v: HitVolume) {
        // A non-finite volume is ignored: the actor keeps the one it had (or none).
        if !v.is_finite() {
            return;
        }
        if self.actors.get(&form_id).is_some_and(|a| a.volume == v && a.colliders.len() == 1 && a.colliders[0].1 == WHOLE) {
            self.count_hitvol_writes(0, 1);
            return;
        }
        let k = self.k;
        let radius = v.radius.max(1.0);
        let half = (v.height.max(2.0 * radius) / 2.0 - radius).max(0.0);
        self.actor_body(form_id, v);
        self.ensure_colliders(form_id, &[(WHOLE, half, radius)]);
        let owner = Owner::Actor { form_id, layer: v.layer(), part: WHOLE }.encode();
        let c = v.center();
        let local = Pose::from_translation((Vector::new(c[0], c[1], c[2]) - Vector::new(v.feet[0], v.feet[1], v.feet[2])) * k);
        let a = self.actors.get_mut(&form_id).expect("added");
        a.volume = v;
        a.parts.clear();
        a.ray_box = None;
        let (body, standalone) = (a.body, a.standalone);
        let (h, _, old_half, old_r) = a.colliders[0];
        a.colliders[0].2 = half;
        a.colliders[0].3 = radius;
        if let Some(co) = self.w.colliders.get_mut(h) {
            co.user_data = owner;
            self.hitvol_pending.push((h, body, local));
            if !standalone {
                co.set_position_wrt_parent(local);
            }
            if (old_half - half).abs() > RESIZE || (old_r - radius).abs() > RESIZE {
                co.set_shape(SharedShape::capsule_z(half * k, radius * k));
            }
        }
        self.count_hitvol_colliders(1);
        self.count_hitvol_writes(1, 0);
        self.mark_dirty(crate::world::DirtyBy::HitVolume);
    }

    /// One capsule per body part (step C8): `v` is the actor's overall extent (its body
    /// stands at `v.feet`); each part's capsule is placed on its segment.
    /// Parts whose segment or radius is not finite are left out.
    pub fn set_actor_parts(&mut self, form_id: u32, v: HitVolume, parts: &[PartCapsule]) {
        let finite: Vec<PartCapsule>;
        let parts = if parts.iter().all(PartCapsule::is_finite) {
            parts
        } else {
            finite = parts.iter().filter(|p| p.is_finite()).copied().collect();
            &finite[..]
        };
        if parts.is_empty() || !v.is_finite() {
            return self.set_actor_volume(form_id, v);
        }
        // Counted as before the skip below existed: every capsule handed in.
        self.count_hitvol_colliders(parts.len());
        // The layout comparison is the same one ensure_colliders uses. If the
        // ordered part IDs still match, the handles already exist and we can
        // size each shape as we place it, without building a temporary Vec.
        let same_layout = if let Some(a) = self.actors.get(&form_id) {
            if same_volume(&a.volume, &v) && same_parts(&a.parts, parts) && a.colliders.len() == parts.len() {
                self.count_hitvol_writes(0, parts.len() as u64);
                return;
            }
            a.colliders.len() == parts.len() && a.colliders.iter().zip(parts).all(|(c, p)| c.1 == p.part)
        } else {
            false
        };
        let k = self.k;
        let feet = Vector::new(v.feet[0], v.feet[1], v.feet[2]);
        self.actor_body(form_id, v);
        if !same_layout {
            let want: Vec<_> = parts.iter().map(|p| {
                let len = (Vector::from(p.b) - Vector::from(p.a)).length();
                (p.part, (len / 2.0).max(0.0), p.radius)
            }).collect();
            self.ensure_colliders(form_id, &want);
        }
        let layer = v.layer();
        let a = self.actors.get_mut(&form_id).expect("added");
        let write_owner = !same_layout || a.volume.layer() != layer;
        a.volume = v;
        a.parts.clear();
        a.ray_box = None;
        a.parts.extend_from_slice(parts);
        let (body, standalone) = (a.body, a.standalone);
        for (i, p) in parts.iter().enumerate() {
            let (h, _, old_half, old_r) = a.colliders[i];
            let (pa, pb) = (Vector::from(p.a), Vector::from(p.b));
            let mid = (pa + pb) * 0.5;
            let delta = pb - pa;
            // A replacement already stored the requested length in this slot.
            let half = if same_layout { (delta.length() / 2.0).max(0.0) } else { old_half };
            let dir = delta.try_normalize().unwrap_or(Vector::Z);
            let local = Pose::from_parts((mid - feet) * k, Rotation::from_rotation_arc(Vector::Z, dir));
            a.colliders[i].2 = half;
            a.colliders[i].3 = p.radius;
            if let Some(co) = self.w.colliders.get_mut(h) {
                // Keep this get_mut even on a pure pose update. It registers the
                // modified collider in submission order before the deferred flush.
                if write_owner {
                    co.user_data = Owner::Actor { form_id, layer, part: p.part }.encode_segment(i as u16);
                } else {
                    debug_assert_eq!(co.user_data, Owner::Actor { form_id, layer, part: p.part }.encode_segment(i as u16));
                }
                self.hitvol_pending.push((h, body, local));
                if !standalone {
                    co.set_position_wrt_parent(local);
                }
                if (old_half - half).abs() > RESIZE || (old_r - p.radius).abs() > RESIZE {
                    co.set_shape(SharedShape::capsule_z(half * k, p.radius.max(1.0) * k));
                }
            }
        }
        self.count_hitvol_writes(parts.len() as u64, 0);
        self.mark_dirty(crate::world::DirtyBy::HitVolume);
    }

    /// Whether this ray (in Rapier world units) can intersect any current query-only actor
    /// hit volume, evaluated directly from the latest submitted actor bounds even before
    /// pending hit-volume poses are flushed into the Rapier query tree [design].
    pub(crate) fn ray_may_hit_volume(&mut self, ray: &Ray, reach: f32, filter: &crate::Filter) -> bool {
        static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let use_cache = *CACHE.get_or_init(|| std::env::var("NVF_ACTOR_RAY_BOX").ok().is_none_or(|v| v == "1"));
        self.ray_may_hit_volume_in(ray, reach, filter, use_cache)
    }

    fn volume_bounds(a: &ActorBody, k: f32) -> Aabb {
        let f = a.volume.feet;
        let r = a.volume.radius.max(1.0);
        let h = a.volume.height.max(2.0 * r);
        let mut mins = Vector::new(f[0] - r, f[1] - r, f[2]) * k;
        let mut maxs = Vector::new(f[0] + r, f[1] + r, f[2] + h) * k;
        for p in &a.parts {
            let pr = p.radius.max(1.0);
            let pa = Vector::new(p.a[0], p.a[1], p.a[2]);
            let pb = Vector::new(p.b[0], p.b[1], p.b[2]);
            let lo = (pa.min(pb) - Vector::splat(pr)) * k;
            let hi = (pa.max(pb) + Vector::splat(pr)) * k;
            mins = mins.min(lo);
            maxs = maxs.max(hi);
        }
        let margin = mins.abs().max(maxs.abs()) * (8.0 * f32::EPSILON) + Vector::splat(0.001);
        Aabb::new(mins - margin, maxs + margin)
    }

    fn ray_may_hit_volume_in(&mut self, ray: &Ray, reach: f32, filter: &crate::Filter, use_cache: bool) -> bool {
        let k = self.k;
        self.actors.iter_mut().any(|(&id, a)| {
            if filter.exclude_layers.contains(a.volume.layer())
                || filter.exclude.contains(&Owner::Actor { form_id: id, layer: a.volume.layer(), part: WHOLE }.key())
            {
                return false;
            }
            let bounds = match a.ray_box.filter(|_| use_cache) {
                Some(bounds) => bounds,
                None => {
                    let bounds = Self::volume_bounds(a, k);
                    if use_cache {
                        a.ray_box = Some(bounds);
                    }
                    bounds
                }
            };
            bounds.intersects_local_ray(ray, reach)
        })
    }

    /// Remove an actor's hit volume (it left the loaded area or was disabled).
    pub fn remove_actor_volume(&mut self, form_id: u32) -> bool {
        let Some(a) = self.actors.remove(&form_id) else { return false };
        // Standalone colliders go with it (attached ones go with the body).
        if a.standalone {
            for c in &a.colliders {
                self.w.remove_collider(c.0);
            }
        }
        self.remove_body(a.body);
        true
    }

    /// Whether actors whose hit volume is made from now on get colliders of no body (on, the
    /// default; see the module notes) or colliders attached to the actor's body (off, the
    /// representation before 2026-11-03). Actors that already have one keep theirs.
    pub fn set_standalone_hit_volumes(&mut self, on: bool) {
        self.standalone_hit_volumes = on;
    }

    /// Whether new actors' hit volumes get colliders of no body
    /// ([`PhysWorld::set_standalone_hit_volumes`]).
    pub fn standalone_hit_volumes(&self) -> bool {
        self.standalone_hit_volumes
    }

    /// Place the standalone capsules written since the last refresh or step where rapier
    /// would place them attached: `body pose * local pose`, with the body's pose now, the
    /// product rapier forms for an attached collider at that point
    /// [design: rapier3d 0.36.0 `pipeline/user_changes.rs:24`,
    /// `dynamics/rigid_body_components.rs:1274`].
    pub(crate) fn flush_hit_volumes(&mut self) {
        if self.hitvol_pending.is_empty() {
            return;
        }
        let _span = tracing::info_span!("phys::hitvol_flush").entered();
        let mut pending = std::mem::take(&mut self.hitvol_pending);
        for (c, b, local) in pending.drain(..) {
            let Some(body) = self.w.bodies.get(b) else { continue };
            let pose = *body.position() * local;
            if let Some(co) = self.w.colliders.get_mut(c) {
                // Attached colliders are positioned by rapier's `handle_user_changes_to_colliders`
                // from their `PARENT` flag; only standalone ones need an explicit `set_position`.
                if co.parent().is_none() {
                    co.set_position(pose);
                }
            }
        }
        self.hitvol_pending = pending;
    }

    /// Fast O(k log N) broad-phase-only refresh for `NO_CONTACTS` actor hit volumes (both
    /// standalone and attached): updates each pending collider's world pose and propagates
    /// its AABB directly in `broad_phase` via `BroadPhaseBvh::set_aabb`, avoiding a full
    /// zero-dt narrow-phase and island pass when only existing hit volumes moved [design].
    /// Applying the same path to both representations also avoids a zero-dt `detect()`
    /// narrow-phase pass refreshing `contact_recycling` state for dynamic bodies on only
    /// one side. Returns `false` if colliders were added/replaced, the BVH is not built
    /// yet, or a non-finite AABB requires the normal `detect()` / quarantine path.
    pub(crate) fn flush_hit_volumes_fast(&mut self) -> bool {
        if self.hitvol_colliders_changed
            || self.hitvol_pending.is_empty()
            || self.w.query_pipeline_with_filter(QueryFilter::default()).bvh.is_empty()
        {
            return false;
        }
        let _span = tracing::info_span!("phys::hitvol_flush_fast").entered();
        let mut pending = std::mem::take(&mut self.hitvol_pending);
        let mut ok = true;
        for &(c, b, local) in &pending {
            let Some(body) = self.w.bodies.get(b) else { continue };
            let pose = *body.position() * local;
            if let Some(co) = self.w.colliders.get_mut(c) {
                co.set_position(pose);
                let aabb = co.compute_broad_phase_aabb(&self.w.integration_parameters, &self.w.bodies);
                if !(aabb.mins.is_finite() && aabb.maxs.is_finite()) {
                    ok = false;
                    break;
                }
                self.w.broad_phase.set_aabb(&self.w.integration_parameters, c, aabb);
            }
        }
        if ok {
            pending.clear();
            self.hitvol_pending = pending;
            true
        } else {
            self.hitvol_pending = pending;
            false
        }
    }

    /// The actors that have a hit volume, by FormID.
    pub fn actor_volumes(&self) -> impl Iterator<Item = u32> + '_ {
        self.actors.keys().copied()
    }

    /// An actor's hit volume (its overall extent) as last set.
    pub fn actor_volume(&self, form_id: u32) -> Option<HitVolume> {
        self.actors.get(&form_id).map(|a| a.volume)
    }

    /// How many part capsules an actor has (0 with the single capsule).
    pub fn actor_part_count(&self, form_id: u32) -> usize {
        self.actors.get(&form_id).map_or(0, |a| a.colliders.iter().filter(|c| c.1 != WHOLE).count())
    }

    /// Whether `form_id` currently has an actor hit volume registered in the physics world.
    #[inline]
    pub fn has_actor_volume(&self, form_id: u32) -> bool {
        self.actors.contains_key(&form_id)
    }

    /// A point to aim at on an actor: with parts, the centre of its widest part capsule
    /// (the torso of a person), the first of equally wide ones (a part's own chain comes
    /// before its side branches, which share its radius: a creature's legs), else the
    /// middle of its capsule. Game units.
    ///
    /// Reads directly from the submitted `parts` rather than Rapier collider positions so
    /// standalone hit volumes stay accurate before the next `flush_hit_volumes()` pass.
    pub fn actor_aim_point(&self, form_id: u32) -> Option<[f32; 3]> {
        let a = self.actors.get(&form_id)?;
        let widest = a.parts.iter().filter(|p| p.part != WHOLE).reduce(|best, p| if p.radius > best.radius { p } else { best });
        Some(widest.map_or_else(|| a.volume.center(), PartCapsule::center))
    }

    /// The centres of an actor's body part capsules, widest first (none without parts),
    /// game units.
    pub fn actor_part_centers(&self, form_id: u32) -> Vec<[f32; 3]> {
        let Some(a) = self.actors.get(&form_id) else { return Vec::new() };
        let mut caps: Vec<(f32, [f32; 3])> = a.parts.iter().filter(|p| p.part != WHOLE).map(|p| (p.radius, p.center())).collect();
        caps.sort_by(|x, y| y.0.total_cmp(&x.0));
        caps.into_iter().map(|c| c.1).collect()
    }

    /// The centre of an actor's first capsule for body part `part`, game units.
    pub fn actor_part_center(&self, form_id: u32, part: u8) -> Option<[f32; 3]> {
        let p = self.actors.get(&form_id)?.parts.iter().find(|p| p.part == part && part != WHOLE)?;
        Some(p.center())
    }

    /// The body state of an actor's hit volume.
    pub fn actor_volume_state(&self, form_id: u32) -> Option<BodyState> {
        let a = self.actors.get(&form_id)?;
        Some(crate::world::body_state(&self.w.bodies[a.body], self.k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PhysParams;

    #[test]
    fn candidate_ray_bounds_follow_every_part_and_return_to_a_single_body() {
        let mut w = PhysWorld::new(PhysParams::default());
        let v = HitVolume { feet: [200.0, 0.0, 0.0], radius: 10.0, height: 80.0, dead: false };
        let mut p = PartCapsule { part: 1, a: [200.0, 0.0, 40.0], b: [200.0, 0.0, 50.0], radius: 5.0 };
        let sees = |w: &mut PhysWorld, y: f32| {
            let ray = Ray::new(Vector::new(0.0, y, 45.0) * w.k, Vector::X);
            let reach = 450.0 * w.k;
            let filter = crate::Filter::default();
            let a = w.ray_may_hit_volume_in(&ray, reach, &filter, false);
            assert_eq!(w.ray_may_hit_volume_in(&ray, reach, &filter, true), a);
            assert_eq!(w.ray_may_hit_volume_in(&ray, reach, &filter, true), a);
            a
        };
        for i in 0..4 {
            let y = 60.0 + 50.0 * i as f32;
            w.set_actor_volume(31, v);
            assert!(sees(&mut w, 0.0));
            assert!(!sees(&mut w, y));
            p.a[1] = y;
            p.b[1] = y;
            w.set_actor_parts(31, v, &[p]);
            assert!(sees(&mut w, y));
            p.a[1] = 0.0;
            p.b[1] = 0.0;
            w.set_actor_parts(31, v, &[p]);
            assert!(!sees(&mut w, y));
        }
        assert!(w.remove_actor_volume(31));
        assert!(!sees(&mut w, 0.0));
    }

    #[test]
    fn stable_layout_keeps_resize_history_segment_order_and_layer_changes() {
        for standalone in [true, false] {
            let mut w = PhysWorld::new(PhysParams::default());
            w.set_standalone_hit_volumes(standalone);
            let id = 0x10;
            let mut v = HitVolume { feet: [200.0, 0.0, 0.0], radius: 18.0, height: 130.0, dead: false };
            let p = PartCapsule { part: 1, a: [200.0, 0.0, 80.0], b: [200.0, 0.0, 100.0], radius: 5.0 };
            let mut parts = [p, p];
            w.set_actor_parts(id, v, &parts);
            w.update_queries();
            let handles = [w.actors[&id].colliders[0].0, w.actors[&id].colliders[1].0];
            let shape = |w: &PhysWorld| w.w.colliders[handles[0]].shape().compute_local_aabb();
            let initial = shape(&w);
            let before = w.refresh_stats();
            // The comparison is against the last submitted size, even if the
            // shape wasn't rebuilt. Two half-unit changes must leave it alone.
            for r in [5.5, 6.0] {
                parts[0].radius = r;
                v.feet[0] += 0.25;
                w.set_actor_parts(id, v, &parts);
                assert_eq!(shape(&w), initial);
                assert_eq!(w.actors[&id].colliders[0].3, r);
            }
            parts[0].radius = 6.75;
            parts[1].b[2] = 103.0;
            w.set_actor_parts(id, v, &parts);
            assert_ne!(shape(&w), initial);
            assert_eq!(w.actors[&id].colliders[1].2, 11.5);
            v.dead = true;
            w.set_actor_parts(id, v, &parts);
            for (i, &h) in handles.iter().enumerate() {
                let owner = Owner::Actor { form_id: id, layer: layers::DEAD_BIP, part: 1 };
                assert_eq!(w.w.colliders[h].user_data, owner.encode_segment(i as u16));
            }
            assert_eq!(w.refresh_stats().hitvol_written - before.hitvol_written, 8);
            w.update_queries_no_hitvol();
            assert_eq!(w.refresh_stats().refreshes, before.refreshes);
            let hits = w.queries().ray_all([0.0, 0.0, 90.0], [1.0, 0.0, 0.0], 300.0, &crate::Filter::default());
            assert_eq!(hits.len(), 2);
            assert!(hits.iter().all(|h| h.owner == (Owner::Actor { form_id: id, layer: layers::DEAD_BIP, part: 1 })));
            assert_eq!(w.refresh_stats().refreshes, before.refreshes + 1);
            // Same number, different part sequence: all slots must be registered again.
            parts[1].part = 7;
            w.set_actor_parts(id, v, &parts);
            w.step();
            assert!(handles.iter().all(|h| !w.w.colliders.contains(*h)));
            let hits = w.queries().ray_all([0.0, 0.0, 90.0], [1.0, 0.0, 0.0], 300.0, &crate::Filter::default());
            assert!(hits.iter().any(|h| h.owner == (Owner::Actor { form_id: id, layer: layers::DEAD_BIP, part: 7 })));
        }
    }

    #[test]
    fn part_centers_reflect_submitted_parts_before_flush() {
        for standalone in [true, false] {
            let mut w = PhysWorld::new(PhysParams::default());
            w.set_standalone_hit_volumes(standalone);
            let vol = HitVolume { feet: [150.0, 0.0, 30.0], radius: 30.0, height: 160.0, dead: false };
            let head = PartCapsule { part: 0, a: [148.0, 4.0, 117.0], b: [148.0, 4.0, 123.0], radius: 6.0 };
            let torso = PartCapsule { part: 1, a: [150.0, -2.0, 95.0], b: [150.0, -2.0, 105.0], radius: 10.0 };
            let arm = PartCapsule { part: 2, a: [150.0, 12.0, 97.0], b: [150.0, 12.0, 103.0], radius: 10.0 };

            // Without calling `update_queries()` or `step()`, part queries must already return
            // the submitted capsule midpoints rather than the unflushed `feet` origin.
            w.set_actor_parts(0x10, vol, &[head, torso, arm]);
            assert_eq!(w.actor_aim_point(0x10), Some([150.0, -2.0, 100.0]), "standalone={standalone}: widest (tie -> first)");
            assert_eq!(
                w.actor_part_centers(0x10),
                vec![[150.0, -2.0, 100.0], [150.0, 12.0, 100.0], [148.0, 4.0, 120.0]],
                "standalone={standalone}: widest first, stable on ties"
            );
            assert_eq!(w.actor_part_center(0x10, 0), Some([148.0, 4.0, 120.0]));
            assert_eq!(w.actor_part_center(0x10, 1), Some([150.0, -2.0, 100.0]));
            assert_eq!(w.actor_part_center(0x10, WHOLE), None);

            // Moving parts in place updates queries immediately without flushing.
            let moved_head = PartCapsule { part: 0, a: [160.0, 0.0, 127.0], b: [160.0, 0.0, 133.0], radius: 12.0 };
            w.set_actor_parts(0x10, vol, &[moved_head, torso]);
            assert_eq!(w.actor_aim_point(0x10), Some([160.0, 0.0, 130.0]), "standalone={standalone}: moved widest part");
            assert_eq!(w.actor_part_center(0x10, 0), Some([160.0, 0.0, 130.0]));

            // Reverting to a whole-actor volume clears parts and falls back to volume center.
            w.set_actor_volume(0x10, vol);
            assert_eq!(w.actor_aim_point(0x10), Some(vol.center()));
            assert!(w.actor_part_centers(0x10).is_empty());
            assert_eq!(w.actor_part_center(0x10, 0), None);
        }
    }
}
