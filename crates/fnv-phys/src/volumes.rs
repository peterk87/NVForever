//! The actors' hit volumes as the queries meet them: capsules kept beside the physics
//! world, not colliders in it (docs/design/combat.md §5.2; `crate::actors` writes them).
//!
//! They push nothing and nothing pushes them; only casts, sweeps and overlaps ask for them.
//! As colliders they cost what a moving object costs all the same: each frame every limb of
//! every actor that moves had its box taken out of the tree and put in again, and the next
//! step looked at it once more. Here a write is only the write. A query looks at the box
//! round each actor, then at the capsules of those it meets, and orders the hits by the rule
//! it has for colliders (`crate::world`, `first_hit`).

use crate::world::{Key, Owner, PhysWorld};
use crate::Filter;
use rapier3d::math::{Pose, Vector};
use rapier3d::parry::bounding_volume::{Aabb, BoundingVolume};
use rapier3d::parry::shape::Capsule;

/// A capsule is made again only when its size changes by more than this, game units.
pub(crate) const RESIZE: f32 = 0.5;

/// One capsule of an actor, in the physics world's units.
#[derive(Debug, Clone)]
pub(crate) struct Volume {
    part: u8,
    /// Half its segment and its radius as last asked for, game units (its shape may be up
    /// to [`RESIZE`] off).
    half: f32,
    radius: f32,
    pub(crate) shape: Capsule,
    pub(crate) pose: Pose,
    bounds: Aabb,
}

/// The capsules of one actor.
#[derive(Debug, Clone)]
pub(crate) struct Volumes {
    list: Vec<Volume>,
    /// Round them all.
    bounds: Aabb,
}

/// A capsule a query may meet.
pub(crate) struct Met<'a> {
    pub(crate) owner: Owner,
    /// Its place in the actor's list, which breaks ties between capsules of one part
    /// ([`Owner::encode_segment`]).
    pub(crate) segment: u16,
    pub(crate) volume: &'a Volume,
}

fn shape(half: f32, radius: f32, k: f32) -> Capsule {
    Capsule::new_z(half * k, radius.max(1.0) * k)
}

/// A little room round a box: a hit's place is worked out along other ways than the box is.
fn roomy(b: Aabb) -> Aabb {
    let margin = b.mins.abs().max(b.maxs.abs()) * (8.0 * f32::EPSILON) + Vector::splat(0.001);
    Aabb::new(b.mins - margin, b.maxs + margin)
}

impl Default for Volumes {
    fn default() -> Self {
        Volumes { list: Vec::new(), bounds: Aabb::new_invalid() }
    }
}

impl Volumes {
    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }

    /// The part each capsule is of, in order.
    pub(crate) fn parts(&self) -> impl Iterator<Item = u8> + '_ {
        self.list.iter().map(|v| v.part)
    }

    /// Put the capsules on their segments: each its part, half its segment, its radius (game
    /// units) and its pose on the actor's body, which stands at `at`. `same`: they are of the
    /// parts of the last time, in the same order ([`Volumes::parts`]).
    pub(crate) fn place(&mut self, at: &Pose, k: f32, same: bool, capsules: impl Iterator<Item = (u8, f32, f32, Pose)>) {
        if !same {
            self.list.clear();
        }
        self.bounds = Aabb::new_invalid();
        for (i, (part, half, radius, local)) in capsules.enumerate() {
            let pose = *at * local;
            match self.list.get_mut(i) {
                Some(v) => {
                    debug_assert_eq!(v.part, part);
                    if (v.half - half).abs() > RESIZE || (v.radius - radius).abs() > RESIZE {
                        v.shape = shape(half, radius, k);
                    }
                    (v.half, v.radius, v.pose) = (half, radius, pose);
                }
                None => self.list.push(Volume { part, half, radius, shape: shape(half, radius, k), pose, bounds: self.bounds }),
            }
            let v = &mut self.list[i];
            v.bounds = roomy(v.shape.aabb(&v.pose));
            self.bounds.merge(&v.bounds);
        }
    }
}

impl PhysWorld {
    /// The actors' own capsules that `filter` lets a query meet and whose boxes are `near`.
    pub(crate) fn volumes_near<'a>(&'a self, filter: &'a Filter, near: impl Fn(&Aabb) -> bool + Copy + 'a) -> impl Iterator<Item = Met<'a>> + 'a {
        // They hang on no body, so not on a dynamic one.
        let none = filter.only_dynamic || filter.skips_actor_volumes();
        let actors = (!none).then(|| self.actors.iter()).into_iter().flatten();
        actors
            .filter(move |(&id, a)| a.own.len() > 0 && near(&a.own.bounds) && !filter.exclude_layers.contains(a.layer()) && !filter.exclude.contains(&Key::Actor(id)))
            .flat_map(move |(&form_id, a)| {
                let layer = a.layer();
                a.own.list.iter().enumerate().filter(move |(_, v)| near(&v.bounds)).map(move |(i, volume)| Met { owner: Owner::Actor { form_id, layer, part: volume.part }, segment: i as u16, volume })
            })
    }

    /// They as a collider set, to be drawn.
    #[cfg(feature = "debug-lines")]
    pub(crate) fn volume_colliders(&self) -> rapier3d::prelude::ColliderSet {
        let mut set = rapier3d::prelude::ColliderSet::new();
        for m in self.volumes_near(&Filter::default(), |_| true) {
            let shape = rapier3d::prelude::SharedShape::new(m.volume.shape);
            set.insert(rapier3d::prelude::ColliderBuilder::new(shape).position(m.volume.pose).user_data(m.owner.encode_segment(m.segment)));
        }
        set
    }

    /// How many capsules the actors have of their own.
    pub(crate) fn own_volumes(&self) -> usize {
        self.actors.values().map(|a| a.own.len()).sum()
    }
}
