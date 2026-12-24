//! The joint matrices the vertex shader is given, relative to the skinned mesh
//! (`NVF_ROOT_POSES`, vendored bevy_pbr `render/skin.rs`), held to Bevy's world-space ones
//! and to what a joint matrix is, over the ways this crate and the game hang and move
//! skins: a walking actor, a mesh beside its skeleton, a shape skinned to itself, a ragdoll,
//! a creature, first-person arms, a joint placed by hand, a cut shape, a bone that is gone.
//! The pictures of both ways are in `tests/skin_poses.rs`.

use bevy::app::TaskPoolPlugin;
use bevy::ecs::system::SystemId;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::pbr::{NvfSkinProbe, NvfSkinWorld};
use bevy::prelude::*;
use bevy::transform::StaticTransformOptimizations;

/// Bevy's world-space table and the mesh-relative one, given the same frames.
#[derive(Resource)]
struct Both {
    world: NvfSkinProbe,
    relative: NvfSkinProbe,
}

fn extract_both(mut both: ResMut<Both>, mut world: NvfSkinWorld) {
    let Both { world: w, relative: r } = &mut *both;
    world.extract([w, r]);
}

struct Scene {
    app: App,
    extract: SystemId,
}

/// A skeleton as nvf-assets spawns an actor's: the root, its bones, and a skinned shape
/// that is the root's child with no transform of its own.
struct Actor {
    root: Entity,
    bones: Vec<Entity>,
    mesh: Entity,
}

impl Scene {
    fn new() -> Self {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), TransformPlugin));
        app.insert_resource(Assets::<SkinnedMeshInverseBindposes>::default());
        app.insert_resource(Both { world: NvfSkinProbe::new(false), relative: NvfSkinProbe::new(true) });
        let extract = app.world_mut().register_system(extract_both);
        Scene { app, extract }
    }

    fn frame(&mut self) {
        self.app.update();
        self.app.world_mut().run_system(self.extract).unwrap();
    }

    fn spawn(&mut self, parent: Option<Entity>, at: Transform) -> Entity {
        let mut e = self.app.world_mut().spawn(at);
        if let Some(parent) = parent {
            e.insert(ChildOf(parent));
        }
        e.id()
    }

    fn local(&mut self, e: Entity) -> Mut<'_, Transform> {
        self.app.world_mut().get_mut::<Transform>(e).unwrap()
    }

    /// A skin of `joints` on `mesh` whose bind poses are arbitrary but not the identity.
    fn skin(&mut self, mesh: Entity, joints: Vec<Entity>) {
        let binds: Vec<Mat4> = (0..joints.len())
            .map(|i| {
                let i = i as f32;
                Mat4::from_rotation_translation(Quat::from_rotation_y(0.2 * i), Vec3::new(0.3 * i, -1.0, -6.0 * i))
            })
            .collect();
        let binds = self
            .app
            .world_mut()
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(binds));
        self.app.world_mut().entity_mut(mesh).insert(SkinnedMesh { inverse_bindposes: binds, joints });
    }

    fn actor(&mut self, parent: Option<Entity>, at: Transform, bones: usize) -> Actor {
        let root = self.spawn(parent, at);
        let mut list = Vec::new();
        for i in 0..bones {
            // A spine, with the last bone as a second branch from the first.
            let under = match i {
                0 => root,
                i if i + 1 == bones && bones > 2 => list[0],
                i => list[i - 1],
            };
            let local = Transform::from_xyz(1.0 + i as f32, 0.5, 7.0).with_rotation(Quat::from_rotation_x(0.1 * i as f32));
            list.push(self.spawn(Some(under), local));
        }
        let mesh = self.spawn(Some(root), Transform::IDENTITY);
        self.skin(mesh, list.clone());
        Actor { root, bones: list, mesh }
    }

    /// A pose: every bone turned by its own amount of `t`.
    fn pose(&mut self, bones: &[Entity], t: f32) {
        for (i, &bone) in bones.iter().enumerate() {
            self.local(bone).rotation = Quat::from_euler(EulerRot::XYZ, t * (i + 1) as f32, 0.3 * t, -0.2 * t * i as f32);
        }
    }

    fn table(&self, relative: bool) -> &NvfSkinProbe {
        let both = self.app.world().resource::<Both>();
        if relative { &both.relative } else { &both.world }
    }

    /// The matrices of `mesh` in a table, as stored.
    fn stored(&self, mesh: Entity, relative: bool) -> Vec<Mat4> {
        self.table(relative).matrices(mesh).expect("the skin is in the table").to_vec()
    }

    /// Whether the last frame wrote a matrix of any skin.
    fn wrote(&self, relative: bool) -> bool {
        self.table(relative).wrote()
    }

    /// Holds both tables to what a joint matrix is: the joint's world transform times its
    /// bind pose. The world-space table stores that; the relative one stores what the
    /// shader multiplies by the mesh's place.
    #[track_caller]
    fn check(&self, mesh: Entity, what: &str) {
        let world = self.app.world();
        let skin = world.get::<SkinnedMesh>(mesh).unwrap();
        let binds = world.resource::<Assets<SkinnedMeshInverseBindposes>>().get(&skin.inverse_bindposes).unwrap();
        let place = Mat4::from(world.get::<GlobalTransform>(mesh).unwrap().affine());
        let (old, new) = (self.stored(mesh, false), self.stored(mesh, true));
        for (i, joint) in skin.joints.iter().enumerate() {
            let Some(joint) = world.get::<GlobalTransform>(*joint) else { continue };
            let want = joint.affine() * binds[i];
            for (which, got) in [("world-space", old[i]), ("relative", place * new[i])] {
                let size = want.to_cols_array().iter().fold(1.0f32, |m, v| m.max(v.abs()));
                let off = (got - want).to_cols_array().iter().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!(off <= 1e-6 * size + 1e-5, "{what}: {which} matrix {i} is off by {off} (size {size})\n{got:?}\n{want:?}");
            }
        }
    }
}

/// A cell far from the world's origin, where an f32 has steps of 1/128 of a unit.
fn far() -> Transform {
    Transform::from_xyz(40_000.0, -70_000.0, 300.0)
}

#[test]
fn a_walking_actor_rewrites_no_matrix_and_is_drawn_where_it_is() {
    let mut scene = Scene::new();
    let cell = scene.spawn(None, far());
    let actor = scene.actor(Some(cell), Transform::from_xyz(100.0, 50.0, 0.0).with_rotation(Quat::from_rotation_z(0.7)), 6);
    scene.frame();
    scene.check(actor.mesh, "spawned");
    scene.pose(&actor.bones, 0.3);
    scene.frame();
    scene.check(actor.mesh, "posed");
    assert!(scene.wrote(true) && scene.wrote(false));

    // It walks and turns with its pose skipped (animation detail): every world-space
    // matrix is written again, no relative one.
    let pose = scene.stored(actor.mesh, true);
    for step in 0..5 {
        let mut at = scene.local(actor.root);
        at.translation += Vec3::new(3.0, 1.5, 0.0);
        at.rotate_z(0.1);
        scene.frame();
        scene.check(actor.mesh, &format!("step {step}"));
        assert!(scene.wrote(false), "world-space matrices follow the walk");
        assert!(!scene.wrote(true), "relative matrices stand");
        assert_eq!(scene.stored(actor.mesh, true), pose, "to the bit");
    }
    // Five frames of six matrices that world-space matrices write: none written, none amiss.
    assert_eq!(scene.table(true).counts(), (5, 30, 0));

    // The cell it stands in is moved (a cell change): the same.
    scene.local(cell).translation.x += 4096.0;
    scene.frame();
    scene.check(actor.mesh, "cell moved");
    assert!(!scene.wrote(true));

    // Walking and posed in one frame.
    scene.local(actor.root).translation.y -= 2.0;
    scene.pose(&actor.bones, 0.5);
    scene.frame();
    scene.check(actor.mesh, "walked and posed");
    assert!(scene.wrote(true));

    // Nothing happens: nothing is written either way.
    scene.frame();
    scene.check(actor.mesh, "still");
    assert!(!scene.wrote(true) && !scene.wrote(false));

    // One bone turned after the pose (head look, foot placement) while it stands, then
    // while it walks.
    scene.local(actor.bones[2]).rotate_y(0.4);
    scene.frame();
    scene.check(actor.mesh, "one bone, standing");
    assert!(scene.wrote(true));
    scene.local(actor.bones[4]).rotate_y(-0.2);
    scene.local(actor.root).translation.x += 1.0;
    scene.frame();
    scene.check(actor.mesh, "one bone, walking");
}

#[test]
fn a_skinned_mesh_that_does_not_hang_under_its_skeleton_root() {
    let mut scene = Scene::new();
    let cell = scene.spawn(None, far());
    let actor = scene.actor(Some(cell), Transform::from_xyz(-20.0, 5.0, 1.0), 5);
    // One beside the skeleton, with a place, turn and size of its own; one with no parent.
    let beside = scene.spawn(Some(cell), Transform::from_xyz(3.0, -2.0, 9.0).with_rotation(Quat::from_rotation_x(1.1)).with_scale(Vec3::splat(1.3)));
    scene.skin(beside, actor.bones.clone());
    let alone = scene.spawn(None, Transform::from_xyz(39_000.0, -69_000.0, 0.0).with_rotation(Quat::from_rotation_y(0.4)));
    scene.skin(alone, actor.bones[1..4].to_vec());
    let all = [actor.mesh, beside, alone];
    scene.frame();
    // What each hangs on: the skeleton root and its two children on the ways down; the cell
    // that holds both the mesh and the skeleton; nothing.
    let table = scene.table(true);
    let sorted = |mut tops: Vec<Entity>| {
        tops.sort_unstable();
        tops
    };
    assert_eq!(table.path(actor.mesh), Some((Some(actor.root), sorted(vec![actor.mesh, actor.bones[0]]))));
    assert_eq!(table.path(beside), Some((Some(cell), sorted(vec![beside, actor.root]))));
    assert_eq!(table.path(alone), Some((None, Vec::new())));
    assert_eq!(table.loose(), [alone]);

    for (step, mesh) in all.into_iter().enumerate() {
        scene.check(mesh, "spawned");
        // The actor walks, a bone turns, each mesh is moved on its own, all of it at once.
        scene.local(actor.root).translation += Vec3::new(5.0, 0.0, 2.0);
        scene.frame();
        all.iter().for_each(|m| scene.check(*m, "walked"));
        scene.pose(&actor.bones, 0.2 + step as f32);
        scene.frame();
        all.iter().for_each(|m| scene.check(*m, "posed"));
        scene.local(mesh).translation.z += 11.0;
        scene.local(mesh).rotate_x(0.3);
        scene.frame();
        all.iter().for_each(|m| scene.check(*m, "mesh moved"));
        scene.local(mesh).translation.x -= 4.0;
        scene.local(actor.root).rotate_z(0.5);
        scene.pose(&actor.bones, -0.4);
        scene.frame();
        all.iter().for_each(|m| scene.check(*m, "all at once"));
    }
}

#[test]
fn a_shape_skinned_to_itself_is_the_identity_wherever_its_bone_goes() {
    let mut scene = Scene::new();
    let cell = scene.spawn(None, far());
    let actor = scene.actor(Some(cell), Transform::from_xyz(7.0, 7.0, 7.0), 4);
    // nvf-assets `skin_in_place`: a held weapon's skinned shape under the hand.
    let held = scene.spawn(Some(actor.bones[3]), Transform::from_xyz(0.0, 2.0, 1.0).with_rotation(Quat::from_rotation_y(0.9)));
    let binds = scene.app.world_mut().resource_mut::<Assets<SkinnedMeshInverseBindposes>>().add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY; 3]));
    scene.app.world_mut().entity_mut(held).insert(SkinnedMesh { inverse_bindposes: binds, joints: vec![held; 3] });
    scene.frame();
    for step in 0..4 {
        scene.check(held, "held");
        assert_eq!(scene.stored(held, true), [Mat4::IDENTITY; 3]);
        scene.local(actor.root).translation.x += 9.0;
        scene.pose(&actor.bones, 0.1 * step as f32);
        scene.local(held).translation.y += 0.5;
        scene.frame();
    }
    let table = scene.table(true);
    assert!(table.self_only(held) && table.path(held) == Some((None, Vec::new())) && table.loose().is_empty());
}

#[test]
fn a_ragdoll_a_creature_and_an_arm_under_a_camera() {
    let mut scene = Scene::new();
    let cell = scene.spawn(None, far());
    // Dead: the body is carried along while physics writes every bone, each frame.
    let dead = scene.actor(Some(cell), Transform::from_xyz(0.0, 0.0, 0.0), 7);
    // A creature drawn at its base scale.
    let creature = scene.actor(Some(cell), Transform::from_xyz(60.0, 0.0, 0.0).with_scale(Vec3::splat(2.5)), 5);
    // First-person arms: the skeleton under a camera that moves and turns every frame.
    let camera = scene.spawn(None, Transform::from_xyz(40_100.0, -70_050.0, 364.0));
    let arms = scene.actor(Some(camera), Transform::from_xyz(0.0, -4.0, -10.0), 6);
    scene.frame();
    for step in 0..6 {
        let t = step as f32;
        scene.local(dead.root).translation += Vec3::new(1.0, -2.0, 0.5);
        scene.local(dead.root).rotate_x(0.2);
        for (i, &bone) in dead.bones.iter().enumerate() {
            *scene.local(bone) = Transform::from_xyz(t + i as f32, 2.0 * t, 5.0).with_rotation(Quat::from_rotation_z(0.3 * t + i as f32));
        }
        scene.local(creature.root).translation.x += 2.0;
        if step % 2 == 0 {
            scene.pose(&creature.bones, 0.1 * t);
        }
        scene.local(camera).translation += Vec3::new(0.5, 0.25, 0.0);
        scene.local(camera).rotate_y(0.05);
        scene.pose(&arms.bones, 0.2 * t);
        scene.frame();
        for mesh in [dead.mesh, creature.mesh, arms.mesh] {
            scene.check(mesh, &format!("step {step}"));
        }
    }
}

#[test]
fn a_joint_placed_by_hand_is_written_like_a_moved_one() {
    let mut scene = Scene::new();
    let cell = scene.spawn(None, Transform::from_xyz(900.0, 300.0, 0.0));
    let actor = scene.actor(Some(cell), Transform::from_xyz(10.0, 0.0, 0.0), 5);
    scene.frame();
    scene.frame();
    let by_hand = |scene: &mut Scene, bone: Entity, by: f32| {
        let mut global = scene.app.world_mut().get_mut::<GlobalTransform>(bone).unwrap();
        let moved = Transform::from(*global).with_translation(global.translation() + Vec3::new(by, 0.0, 2.0));
        *global = GlobalTransform::from(moved);
    };
    // Its `GlobalTransform` written with no `Transform` behind it, while the actor stands.
    by_hand(&mut scene, actor.bones[2], 3.0);
    scene.frame();
    scene.check(actor.mesh, "placed by hand, standing");
    assert!(scene.wrote(true));
    // The actor walks on: the propagation puts the bone back where its `Transform` has
    // it, and its matrix follows.
    scene.local(actor.root).translation.y += 6.0;
    scene.frame();
    scene.check(actor.mesh, "walking on, the bone back in its place");
    assert_eq!(scene.table(true).counts().2, 0);
    // Placed by hand in a frame in which the actor walks: the first and last joints are
    // looked at.
    scene.local(actor.root).translation.y += 6.0;
    scene.app.update();
    by_hand(&mut scene, actor.bones[4], -5.0);
    scene.app.world_mut().run_system(scene.extract).unwrap();
    scene.check(actor.mesh, "placed by hand, walking");
    assert_eq!(scene.table(true).counts().2, 1);
    // Afterwards it is an actor like any other.
    scene.local(actor.root).translation.y += 6.0;
    scene.frame();
    scene.check(actor.mesh, "walking on again");
    scene.local(actor.root).translation.y += 6.0;
    scene.pose(&actor.bones, 0.3);
    scene.frame();
    scene.check(actor.mesh, "posed again");
    scene.local(actor.root).translation.y += 6.0;
    scene.frame();
    scene.check(actor.mesh, "and walking");
    assert!(!scene.wrote(true));
}

#[test]
fn a_cut_shape_another_parent_and_a_bone_that_is_gone() {
    let mut scene = Scene::new();
    let cell = scene.spawn(None, far());
    let actor = scene.actor(Some(cell), Transform::from_xyz(10.0, 0.0, 0.0), 6);
    scene.frame();
    // Dismemberment gives the shape its joints and their anchors on the body.
    let mut joints = actor.bones.clone();
    joints.extend([actor.bones[1], actor.bones[1], actor.root]);
    scene.skin(actor.mesh, joints);
    scene.local(actor.root).translation.x += 2.0;
    scene.frame();
    scene.check(actor.mesh, "more joints");
    assert_eq!(scene.stored(actor.mesh, true).len(), 9);
    scene.pose(&actor.bones, 0.6);
    scene.frame();
    scene.check(actor.mesh, "more joints, posed");

    // The mesh is hung under a bone, with a place of its own there.
    scene.app.world_mut().entity_mut(actor.mesh).insert((ChildOf(actor.bones[1]), Transform::from_xyz(1.0, 2.0, 3.0)));
    scene.frame();
    scene.check(actor.mesh, "under a bone");
    for step in 0..3 {
        scene.local(actor.root).translation.x += 2.0;
        if step == 1 {
            scene.pose(&actor.bones, 0.1);
        }
        scene.frame();
        scene.check(actor.mesh, &format!("under a bone, step {step}"));
    }

    // A bone is despawned under the skin (an outfit's own bones go with it).
    scene.app.world_mut().entity_mut(actor.bones[5]).despawn();
    scene.local(actor.root).translation.x += 2.0;
    scene.pose(&actor.bones[..5], 0.2);
    scene.frame();
    scene.check(actor.mesh, "a bone gone");

    // The shape goes: nothing is left of it in either table.
    scene.app.world_mut().entity_mut(actor.mesh).despawn();
    scene.frame();
    for relative in [false, true] {
        assert!(scene.table(relative).is_empty());
    }
}

#[test]
fn without_tree_flags_whatever_moved_is_written() {
    let mut scene = Scene::new();
    scene.app.insert_resource(StaticTransformOptimizations::Disabled);
    let cell = scene.spawn(None, far());
    let actor = scene.actor(Some(cell), Transform::from_xyz(10.0, 0.0, 0.0), 5);
    scene.frame();
    for step in 0..4 {
        scene.local(actor.root).translation.x += 2.0;
        if step % 2 == 1 {
            scene.pose(&actor.bones, 0.3 * step as f32);
        }
        scene.frame();
        scene.check(actor.mesh, &format!("step {step}"));
        assert!(scene.wrote(true));
    }
    scene.frame();
    assert!(!scene.wrote(true));
}

#[test]
fn a_mesh_scaled_to_nothing_has_matrices_that_are_numbers() {
    let mut scene = Scene::new();
    let actor = scene.actor(None, Transform::from_xyz(10.0, 0.0, 0.0).with_scale(Vec3::ZERO), 3);
    scene.frame();
    scene.pose(&actor.bones, 0.3);
    scene.frame();
    assert!(scene.stored(actor.mesh, true).iter().all(Mat4::is_finite));
    // Back at its size it is drawn as it should be.
    scene.local(actor.root).scale = Vec3::ONE;
    scene.frame();
    scene.check(actor.mesh, "its size again");
}
