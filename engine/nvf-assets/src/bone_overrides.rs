//! Visual bone poses, recorded between actor animation and transform propagation.
//!
//! Install [`BoneOverridePlugin`], track the actor's skeleton root before recording,
//! and schedule visual scripts in [`BoneOverrideSystems::Visual`]. The previous
//! overlay is restored in `PreUpdate`, before the engine's `Update` animation writes
//! individual channels, so untouched channels and still bones keep their base pose.
//! Place `PostUpdate` pose writers and gameplay pose publishers in
//! [`BoneOverrideSystems::BeforeRecord`], or order their existing system set with
//! `.before(BoneOverrideSystems::Record)`. That includes the engine's NIF mirror,
//! which both writes pose channels and publishes the live local pose to gameplay.

use crate::actor::LiveSkeleton;
use bevy::{math::Affine3A, prelude::*, transform::TransformSystems};
use bevy::platform::collections::{HashMap, HashSet};
use std::{
    sync::Arc,
};

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoneOverrideSystems {
    /// Write base pose channels and publish gameplay poses before any visual overlays.
    BeforeRecord,
    /// Capture the completed base poses.
    Record,
    /// Read the recorded poses and queue this frame's visual overlays.
    Visual,
    /// Write the winning overlays before Bevy propagates transforms.
    Apply,
}

pub struct BoneOverridePlugin;

impl Plugin for BoneOverridePlugin {
    fn build(&self, app: &mut App) {
        use BoneOverrideSystems::*;
        app.init_resource::<BoneOverrides>()
            .add_systems(PreUpdate, restore_base_poses)
            .configure_sets(
                PostUpdate,
                (BeforeRecord, Record, Visual, Apply)
                    .chain()
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                (
                    record_base_poses.in_set(Record),
                    apply_bone_overrides.in_set(Apply),
                ),
            );
    }
}

#[derive(Resource, Default)]
pub struct BoneOverrides {
    actors: HashMap<Entity, ActorPose>,
    /// Kept until the next restoration even when the mod or actor is cleared.
    applied: Vec<(Entity, Transform)>,
}

#[derive(Default)]
struct ActorPose {
    anchor: Option<Affine3A>,
    bones: HashMap<u32, BasePose>,
    overrides: HashMap<u32, Vec<LocalOverride>>,
    conflicts: HashSet<(u32, Arc<str>, Arc<str>)>,
}

struct BasePose {
    entity: Entity,
    parent: Option<u32>,
    local: Transform,
}

struct LocalOverride {
    mod_id: Arc<str>,
    order: usize,
    local: Transform,
}

fn normalized_pose(mut pose: Transform) -> Option<Transform> {
    if !pose.translation.is_finite() || !pose.scale.is_finite() || !pose.rotation.is_finite() {
        return None;
    }
    // A finite f32 quaternion can overflow its squared length at f32 precision.
    let rotation = pose.rotation.as_dquat();
    let length_squared = rotation.length_squared();
    if length_squared <= 1e-12 {
        return None;
    }
    pose.rotation = (rotation / length_squared.sqrt()).as_quat();
    Some(pose)
}

fn pose_affine(local: Transform) -> Option<Affine3A> {
    // Reject collapsed axes before composing rotated matrices, where rounding
    // can otherwise make a mathematically singular matrix appear invertible.
    if !local.scale.cmpne(Vec3::ZERO).all() {
        return None;
    }
    Some(normalized_pose(local)?.compute_affine())
}

impl BoneOverrides {
    /// Start recording an actor's bones, including bones with no overrides. Use the
    /// entity that carries [`LiveSkeleton`] (the skeleton root) as the actor key.
    pub fn track_actor(&mut self, actor: Entity) {
        self.actors.entry(actor).or_default();
    }

    /// Set all channels for a mod. Later load order wins, with mod ID as a stable
    /// tie-break if the host supplies identical orders. Valid writes start tracking
    /// the actor. Non-finite channels and degenerate rotations leave state untouched.
    pub fn set_local_override(
        &mut self,
        mod_id: &str,
        load_order: usize,
        actor: Entity,
        bone_idx: u32,
        transform: Transform,
    ) {
        let Some(transform) = normalized_pose(transform) else {
            return;
        };
        let writes = self
            .actors
            .entry(actor)
            .or_default()
            .overrides
            .entry(bone_idx)
            .or_default();
        if let Some(write) = writes
            .iter_mut()
            .find(|write| write.mod_id.as_ref() == mod_id)
        {
            write.order = load_order;
            write.local = transform;
        } else {
            writes.push(LocalOverride {
                mod_id: Arc::from(mod_id),
                order: load_order,
                local: transform,
            });
        }
    }

    pub fn clear_override(&mut self, mod_id: &str, actor: Entity, bone_idx: u32) {
        let Some(pose) = self.actors.get_mut(&actor) else {
            return;
        };
        if let Some(writes) = pose.overrides.get_mut(&bone_idx) {
            writes.retain(|write| write.mod_id.as_ref() != mod_id);
            if writes.is_empty() {
                pose.overrides.remove(&bone_idx);
            }
        }
    }

    pub fn clear_mod(&mut self, mod_id: &str) {
        for pose in self.actors.values_mut() {
            pose.overrides.retain(|_, writes| {
                writes.retain(|write| write.mod_id.as_ref() != mod_id);
                !writes.is_empty()
            });
        }
    }

    /// Stop tracking an actor and discard its overrides. Any overlay already
    /// applied is restored before the next animation pass if the bone still exists.
    pub fn clear_actor(&mut self, actor: Entity) {
        self.actors.remove(&actor);
    }

    /// The recorded post-animation local base, independent of any mod's overlay.
    pub fn local_transform(&self, actor: Entity, bone_idx: u32) -> Option<Transform> {
        Some(self.actors.get(&actor)?.bones.get(&bone_idx)?.local)
    }

    /// The recorded base in world space, including scene placement above the actor.
    /// Ancestors are read from the same snapshot, even if they also have overrides.
    /// Returns `None` when the recorded chain cannot yield a finite, non-singular pose.
    pub fn world_transform(&self, actor: Entity, bone_idx: u32) -> Option<Transform> {
        let pose = self.actors.get(&actor)?;
        let mut bone = pose.bones.get(&bone_idx)?;
        let mut matrix = pose_affine(bone.local)?;
        while let Some(parent) = bone.parent {
            bone = pose.bones.get(&parent)?;
            matrix = pose_affine(bone.local)? * matrix;
        }
        let matrix = pose.anchor? * matrix;
        let det = matrix.matrix3.determinant();
        if !matrix.is_finite() || !det.is_finite() || det == 0.0 {
            return None;
        }
        let scale = Vec3::new(
            matrix.matrix3.x_axis.length() * det.signum(),
            matrix.matrix3.y_axis.length(),
            matrix.matrix3.z_axis.length(),
        );
        let inverse = scale.recip();
        if !scale.is_finite() || !inverse.is_finite() {
            return None;
        }
        let x = matrix.matrix3.x_axis * inverse.x;
        let y = matrix.matrix3.y_axis * inverse.y;
        let z = matrix.matrix3.z_axis * inverse.z;
        if !x.is_normalized() || !y.is_normalized() || !z.is_normalized() {
            return None;
        }
        normalized_pose(Transform {
            translation: matrix.translation.into(),
            rotation: Quat::from_rotation_axes(x.into(), y.into(), z.into()),
            scale,
        })
    }

    /// The mod pairs already reported for this bone in this actor's 3D lifetime.
    pub fn conflicts(&self, actor: Entity, bone_idx: u32) -> impl Iterator<Item = (&str, &str)> {
        self.actors
            .get(&actor)
            .into_iter()
            .flat_map(|pose| &pose.conflicts)
            .filter_map(move |(i, a, b)| (*i == bone_idx).then_some((a.as_ref(), b.as_ref())))
    }
}

/// Remove the last visual overlay before animation reads or changes any channels.
pub fn restore_base_poses(mut state: ResMut<BoneOverrides>, mut transforms: Query<&mut Transform>) {
    for (entity, base) in state.applied.drain(..) {
        if let Ok(mut current) = transforms.get_mut(entity) {
            current.set_if_neq(base);
        }
    }
}

/// Capture the post-animation pose before visual scripts run or write overrides.
pub fn record_base_poses(
    mut state: ResMut<BoneOverrides>,
    skeletons: Query<&LiveSkeleton>,
    transforms: Query<&Transform>,
    parents: Query<&ChildOf>,
) {
    state.actors.retain(|&actor, pose| {
        let Ok(skeleton) = skeletons.get(actor) else {
            return false;
        };
        pose.anchor = scene_anchor(actor, &transforms, &parents);
        pose.bones.clear();
        for (index, bone) in skeleton.bones() {
            if let Ok(&local) = transforms.get(bone.entity) {
                pose.bones.insert(
                    index,
                    BasePose {
                        entity: bone.entity,
                        parent: bone.parent,
                        local,
                    },
                );
            }
        }
        pose.overrides
            .retain(|bone, _| pose.bones.contains_key(bone));
        pose.conflicts
            .retain(|(bone, _, _)| pose.bones.contains_key(bone));
        true
    });
}

fn scene_anchor(
    actor: Entity,
    transforms: &Query<&Transform>,
    parents: &Query<&ChildOf>,
) -> Option<Affine3A> {
    let mut anchor = Affine3A::IDENTITY;
    for ancestor in parents.iter_ancestors(actor) {
        let Ok(&local) = transforms.get(ancestor) else {
            // A hierarchy without a transform-bearing anchor uses actor space.
            return Some(Affine3A::IDENTITY);
        };
        anchor = pose_affine(local)? * anchor;
    }
    Some(anchor)
}

/// Apply the winning overlays. Recording and applying are separate so all visual
/// mods read the same animation result regardless of which mod writes first.
pub fn apply_bone_overrides(
    mut state: ResMut<BoneOverrides>,
    mut transforms: Query<&mut Transform>,
) {
    let BoneOverrides { actors, applied } = &mut *state;
    for (&actor, pose) in actors {
        for (&index, writes) in &pose.overrides {
            let Some(base) = pose.bones.get(&index) else {
                continue;
            };
            let Ok(mut transform) = transforms.get_mut(base.entity) else {
                continue;
            };
            let Some(winner) = writes.iter().max_by_key(|w| (w.order, &w.mod_id)) else {
                continue;
            };
            for (i, left) in writes.iter().enumerate() {
                for right in &writes[i + 1..] {
                    let (a, b) = if left.mod_id < right.mod_id {
                        (&left.mod_id, &right.mod_id)
                    } else {
                        (&right.mod_id, &left.mod_id)
                    };
                    if pose.conflicts.insert((index, a.clone(), b.clone())) {
                        warn!(?actor, bone = index, first = %a, second = %b, winner = %winner.mod_id, "visual bone override conflict");
                    }
                }
            }
            *transform = winner.local;
            applied.push((base.entity, base.local));
        }
    }
}
