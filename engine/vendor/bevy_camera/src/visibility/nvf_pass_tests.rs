//! NVForever: the single visibility pass and the still skins against the original systems. Two apps
//! get the same edits, so the same entities, and are compared after every frame.

use super::{nvf_pass::View, *};
use crate::{CameraProjection, PerspectiveProjection, ShadowLodOrigin};
use bevy_app::{
    App, Last, PostUpdate, TaskPoolOptions, TaskPoolPlugin, TaskPoolThreadAssignmentPolicy,
};
use bevy_asset::{AssetPlugin, Handle, RenderAssetUsages};
use bevy_math::{Mat4, Quat, Vec3, Vec3A};
use bevy_mesh::{
    skinning::{JointAabb, JointIndex, SkinnedMeshBounds},
    MeshPlugin,
};
use bevy_shape::ViewFrustum;
use bevy_transform::{components::Transform, TransformPlugin};

/// A small generator (xorshift64*): the tests need the same numbers on every run, and both apps
/// the same ones.
#[derive(Clone, Debug, PartialEq)]
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }

    fn unit(&mut self) -> f32 {
        self.below(2001) as f32 / 1000.0 - 1.0
    }

    fn vec(&mut self, size: f32) -> Vec3 {
        Vec3::new(self.unit(), self.unit(), self.unit()) * size
    }

    fn transform(&mut self, size: f32) -> Transform {
        Transform {
            translation: self.vec(size),
            rotation: Quat::from_rotation_y(self.unit() * 3.1) * Quat::from_rotation_x(self.unit()),
            scale: if self.chance(20) { Vec3::splat(1.0 + self.unit() * 0.5) } else { Vec3::ONE },
        }
    }

    fn range(&mut self) -> VisibilityRange {
        let start = self.below(30) as f32;
        let end = start + self.below(60) as f32;
        VisibilityRange {
            start_margin: start..start + self.below(4) as f32,
            end_margin: end..end + self.below(4) as f32,
            use_aabb: self.chance(50),
        }
    }

    fn layers(&mut self) -> RenderLayers {
        [
            RenderLayers::layer(0),
            RenderLayers::layer(1),
            RenderLayers::from_layers(&[0, 1]),
            RenderLayers::from_layers(&[1, 70]),
            RenderLayers::none(),
        ][self.below(5)]
        .clone()
    }

    fn visibility(&mut self) -> Visibility {
        [Visibility::Inherited, Visibility::Inherited, Visibility::Hidden, Visibility::Visible]
            [self.below(4)]
    }
}

/// Only there to make more tables.
#[derive(Component)]
struct Kind<const N: usize>;

/// Seen by a light, and so marked visible after the cameras are done.
#[derive(Component)]
struct Lit;

/// What a frame marked changed.
#[derive(Resource, Default, PartialEq, Debug)]
struct Seen {
    view: Vec<Entity>,
    inherited: Vec<Entity>,
    lists: Vec<Entity>,
    boxes: Vec<Entity>,
}

struct Side {
    app: App,
    objects: Vec<Entity>,
    eyes: Vec<Entity>,
    meshes: Vec<Handle<Mesh>>,
}

fn sorted(entities: impl IntoIterator<Item = Entity>) -> Vec<Entity> {
    let mut entities: Vec<_> = entities.into_iter().collect();
    entities.sort_unstable();
    entities
}

impl Side {
    fn new(on: bool, pools: TaskPoolPlugin) -> Self {
        let mut app = App::new();
        app.add_plugins((
            pools,
            AssetPlugin::default(),
            MeshPlugin,
            TransformPlugin,
            VisibilityPlugin,
            VisibilityRangePlugin,
        ))
        // Both sides have the resources: they may live on entities of their own.
        .insert_resource({
            let mut pass = NvfVisibilityPass::default();
            (pass.on, pass.measure) = (on, true);
            pass
        })
        .insert_resource(NvfStillSkins { on, measure: true, ..Default::default() })
        .init_resource::<Seen>()
        .add_systems(
            PostUpdate,
            (
                update_frusta.in_set(VisibilitySystems::UpdateFrusta),
                (|mut lit: Query<(&InheritedVisibility, &mut ViewVisibility), With<Lit>>| {
                    for (inherited, mut view) in &mut lit {
                        if inherited.get() {
                            view.set_visible();
                        }
                    }
                })
                .after(VisibilitySystems::CheckVisibility)
                .before(VisibilitySystems::MarkNewlyHiddenEntitiesInvisible),
            ),
        )
        .add_systems(
            Last,
            |mut seen: ResMut<Seen>,
             view: Query<Entity, Changed<ViewVisibility>>,
             inherited: Query<Entity, Changed<InheritedVisibility>>,
             lists: Query<Entity, Changed<VisibleEntities>>,
             boxes: Query<Entity, Changed<Aabb>>| {
                seen.view = sorted(&view);
                seen.inherited = sorted(&inherited);
                seen.lists = sorted(&lists);
                seen.boxes = sorted(&boxes);
            },
        );
        Self { app, objects: Vec::new(), eyes: Vec::new(), meshes: Vec::new() }
    }

    fn pair() -> [Self; 2] {
        [true, false].map(|on| Self::new(on, TaskPoolPlugin::default()))
    }

    fn world(&mut self) -> &mut World {
        self.app.world_mut()
    }

    fn add_meshes(&mut self) {
        for size in [0.5, 2.0, 9.0] {
            let mesh = triangle(size);
            let mesh = self.world().resource_mut::<Assets<Mesh>>().add(mesh);
            self.meshes.push(mesh);
        }
    }

    fn add_eye(&mut self, dice: &mut Dice, camera: bool) {
        let at = dice.transform(25.0);
        let eye = if camera {
            let is_active = dice.chance(75);
            self.world()
                .spawn((Camera { is_active, ..Default::default() }, Projection::default(), at))
                .id()
        } else {
            self.world().spawn((ShadowLodOrigin, at)).id()
        };
        if dice.chance(40) {
            let layers = dice.layers();
            self.world().entity_mut(eye).insert(layers);
        }
        if camera && dice.chance(20) {
            self.world().entity_mut(eye).insert(NoCpuCulling);
        }
        self.eyes.push(eye);
    }

    fn add_object(&mut self, dice: &mut Dice) {
        let at = dice.transform(50.0);
        let id = match dice.below(20) {
            // A range on something that is never seen: only the table knows it.
            0 => self.world().spawn((at, dice.range())).id(),
            1 => self.world().spawn((at, Visibility::default())).id(),
            2..=4 => {
                // The other class, bounded by a sphere in the world.
                let sphere = Sphere { center: at.translation.into(), radius: 3.0 };
                self.world().spawn((at, Mesh2d::default(), sphere)).id()
            }
            5 => {
                let mesh = dice.pick(&self.meshes);
                self.world().spawn((at, Mesh3d(mesh), Mesh2d::default())).id()
            }
            _ => {
                let mesh = dice.pick(&self.meshes);
                self.world().spawn((at, Mesh3d(mesh))).id()
            }
        };
        if dice.chance(45) {
            let range = dice.range();
            self.world().entity_mut(id).insert(range);
        }
        if dice.chance(15) {
            let layers = dice.layers();
            self.world().entity_mut(id).insert(layers);
        }
        if dice.chance(5) {
            self.world().entity_mut(id).insert(NoFrustumCulling);
        }
        if dice.chance(5) {
            self.world().entity_mut(id).insert(NoCpuCulling);
        }
        if dice.chance(5) {
            self.world().entity_mut(id).insert(Lit);
        }
        if !self.objects.is_empty() && dice.chance(60) {
            let parent = dice.pick(&self.objects);
            self.world().entity_mut(id).insert(ChildOf(parent));
        }
        self.objects.push(id);
    }

    /// Neighbours of one kind that stay where they are: a table keeps them together, and one
    /// answer does for sixteen of them.
    fn add_place(&mut self, dice: &mut Dice) {
        let (middle, mesh) = (dice.vec(60.0), dice.pick(&self.meshes));
        let range = dice.chance(50).then(|| dice.range());
        let layers = dice.chance(20).then(|| dice.layers());
        for _ in 0..20 + dice.below(60) {
            let mut at = dice.transform(3.0);
            at.translation += middle;
            let id = self.world().spawn((at, Mesh3d(mesh.clone()))).id();
            if let Some(range) = range.clone() {
                self.world().entity_mut(id).insert(range);
            }
            if let Some(layers) = layers.clone() {
                self.world().entity_mut(id).insert(layers);
            }
            self.objects.push(id);
        }
    }

    /// A random edit. What it does depends on the dice and on what is in the world alone.
    fn edit(&mut self, dice: &mut Dice) {
        if dice.chance(1) {
            return self.add_place(dice);
        }
        if self.objects.is_empty() || dice.chance(20) {
            return self.add_object(dice);
        }
        let id = dice.pick(&self.objects);
        let eye = dice.pick(&self.eyes);
        match dice.below(100) {
            0..=9 => {
                self.world().despawn(id);
            }
            10..=34 => {
                let to = dice.transform(50.0);
                self.world().entity_mut(id).insert(to);
            }
            35..=54 => {
                let to = dice.transform(25.0);
                self.world().entity_mut(eye).insert(to);
            }
            55..=64 => {
                let to = dice.visibility();
                self.world().entity_mut(id).insert(to);
            }
            65..=71 => {
                let parent = dice.pick(&self.objects);
                if !below(self.world(), parent, id) {
                    self.world().entity_mut(id).insert(ChildOf(parent));
                }
            }
            72..=74 => {
                self.world().entity_mut(id).remove::<ChildOf>();
            }
            75..=79 => {
                let range = dice.range();
                self.world().entity_mut(id).insert(range);
            }
            80 => {
                self.world().entity_mut(id).remove::<VisibilityRange>();
            }
            81..=83 => {
                let layers = dice.layers();
                let id = if dice.chance(30) { eye } else { id };
                self.world().entity_mut(id).insert(layers);
            }
            84..=86 => {
                let id = if dice.chance(20) { eye } else { id };
                self.toggle(id, NoCpuCulling);
            }
            87..=88 => self.toggle(id, NoFrustumCulling),
            89..=91 => self.toggle(id, Lit),
            92..=93 => {
                let half_extents = Vec3A::from(dice.vec(3.0));
                if let Some(mut aabb) = self.world().get_mut::<Aabb>(id) {
                    *aabb = Aabb { center: Vec3A::ZERO, half_extents };
                }
            }
            94 => {
                self.world().entity_mut(id).remove::<(Aabb, Visibility)>();
            }
            95..=98 => {
                if let Some(mut camera) = self.world().get_mut::<Camera>(eye) {
                    camera.is_active = !camera.is_active;
                }
            }
            _ => {
                let mesh = dice.pick(&self.meshes);
                let size = 1.0 + dice.unit() * 0.9;
                let mut meshes = self.world().resource_mut::<Assets<Mesh>>();
                *meshes.get_mut(&mesh).unwrap() = triangle(size);
            }
        }
        let world = self.app.world();
        self.objects.retain(|&id| world.get_entity(id).is_ok());
    }

    fn toggle(&mut self, id: Entity, what: impl Component) {
        fn flip<C: Component>(mut entity: EntityWorldMut, what: C) {
            if entity.contains::<C>() {
                entity.remove::<C>();
            } else {
                entity.insert(what);
            }
        }
        flip(self.world().entity_mut(id), what);
    }

    fn seen(&self) -> &Seen {
        self.app.world().resource::<Seen>()
    }
}

fn below(world: &World, mut entity: Entity, ancestor: Entity) -> bool {
    loop {
        if entity == ancestor {
            return true;
        }
        let Some(parent) = world.get::<ChildOf>(entity) else { return false };
        entity = parent.parent();
    }
}

fn triangle(size: f32) -> Mesh {
    Mesh::new(wgpu_types::PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[-size, 0.0, 0.0], [size, 0.0, size], [0.0, size, -size]],
        )
}

/// Everything the visibility systems write, for every entity and every view.
fn assert_same([new, old]: &mut [Side; 2], what: &str) {
    type Row = (
        Entity,
        Option<ViewVisibility>,
        Option<InheritedVisibility>,
        Option<GlobalTransform>,
        Option<Aabb>,
    );
    let rows = |side: &mut Side| {
        let world = side.world();
        let mut rows: Vec<Row> = world
            .query::<(
                Entity,
                Option<&ViewVisibility>,
                Option<&InheritedVisibility>,
                Option<&GlobalTransform>,
                Option<&Aabb>,
            )>()
            .iter(world)
            .map(|(e, a, b, c, d)| (e, a.copied(), b.copied(), c.copied(), d.copied()))
            .collect();
        rows.sort_unstable_by_key(|row| row.0);
        rows
    };
    let (a, b) = (rows(new), rows(old));
    assert_eq!(a.len(), b.len(), "{what}");
    for (a, b) in a.iter().zip(&b) {
        assert_eq!(a, b, "{what}");
    }
    let (a, b) = (new.seen(), old.seen());
    assert_eq!(a.view, b.view, "{what}: visibility marked changed");
    assert_eq!(a.inherited, b.inherited, "{what}");
    assert_eq!(a.lists, b.lists, "{what}: lists marked changed");

    let (new_ranges, old_ranges) = (
        new.app.world().resource::<VisibleEntityRanges>(),
        old.app.world().resource::<VisibleEntityRanges>(),
    );
    for &eye in &new.eyes {
        let lists = |side: &Side| {
            side.app.world().get::<VisibleEntities>(eye).map(|lists| {
                let mut lists: Vec<_> = lists
                    .entities
                    .iter()
                    .filter(|(_, list)| !list.is_empty())
                    .map(|(class, list)| (*class, list.clone()))
                    .collect();
                lists.sort_unstable_by_key(|(class, _)| *class);
                lists
            })
        };
        assert_eq!(lists(new), lists(old), "{what}: the list of {eye}");
        for &entity in &new.objects {
            assert_eq!(
                new_ranges.entity_is_in_range_of_view(entity, eye),
                old_ranges.entity_is_in_range_of_view(entity, eye),
                "{what}: {entity} in range of {eye}"
            );
        }
    }
}

#[test]
fn the_same_lists_and_changes_as_four_loops() {
    let (mut shown, mut hidden, mut out_of_range) = (0, 0, 0);
    let (mut tested, mut spared, mut pieces) = (0, 0, 0);
    for seed in 1..=10 {
        let mut dice = Dice::new(seed);
        let mut sides = Side::pair();
        for side in &mut sides {
            let mut dice = dice.clone();
            side.add_meshes();
            // Every second world is dealt out to threads.
            side.world().resource_mut::<NvfVisibilityPass>().piece = if seed % 2 == 0 { 64 } else { 0 };
            // Every fourth world has more places to measure from than the table has bits: the
            // cameras that come last are in range of nothing.
            for _ in 0..if seed % 4 == 0 { 30 } else { 1 } {
                side.add_eye(&mut dice, false);
            }
            for _ in 0..5 {
                side.add_eye(&mut dice, true);
            }
        }
        for frame in 0..250 {
            // Some frames nothing happens, some a lot (a cell is streamed in).
            let edits = [0, 1, 3, 8, 8, 60][dice.below(6)];
            dice.next();
            let after = sides.each_mut().map(|side| {
                let mut dice = dice.clone();
                for _ in 0..edits {
                    side.edit(&mut dice);
                }
                side.app.update();
                dice
            });
            assert_eq!(after[0], after[1], "the two apps got different edits");
            assert_eq!(sides[0].objects, sides[1].objects);
            assert_same(&mut sides, &format!("seed {seed}, frame {frame}"));

            let world = sides[0].app.world();
            for &id in &sides[0].seen().view {
                if world.get::<ViewVisibility>(id).is_some_and(|v| v.get()) {
                    shown += 1;
                } else {
                    hidden += 1;
                }
            }
            let ranges = world.resource::<VisibleEntityRanges>();
            let eye = sides[0].eyes[1];
            out_of_range += sides[0]
                .objects
                .iter()
                .filter(|&&id| world.get::<VisibilityRange>(id).is_some())
                .filter(|&&id| !ranges.entity_is_in_range_of_view(id, eye))
                .count();
        }
        let stats = &sides[0].world().resource::<NvfVisibilityPass>().stats;
        tested += stats.tested;
        spared += stats.spared;
        pieces += stats.pieces;
    }
    // The worlds go through what they are for.
    assert!(shown > 1000 && hidden > 1000 && out_of_range > 1000, "{shown} {hidden} {out_of_range}");
    assert!(tested > 10_000 && spared > 10_000, "{tested} {spared}");
    assert!(pieces > 5_000, "{pieces}");
}

/// The ranges have nothing to do when no object has one. The cameras do.
#[test]
fn cameras_are_done_without_any_range() {
    let mut sides = Side::pair();
    let dice = Dice::new(3);
    for side in &mut sides {
        side.add_meshes();
        let mesh = side.meshes[1].clone();
        let mut dice = dice.clone();
        side.eyes.push(side.app.world_mut().spawn((Camera::default(), Projection::default())).id());
        for _ in 0..200 {
            let at = dice.transform(30.0);
            let id = side.world().spawn((Mesh3d(mesh.clone()), at)).id();
            side.objects.push(id);
        }
        side.app.update();
        side.app.update();
    }
    assert_same(&mut sides, "no ranges");
    let [new, _] = &sides;
    let seen = new.app.world().get::<VisibleEntities>(new.eyes[0]).unwrap();
    let seen = seen.len(TypeId::of::<Mesh3d>());
    assert!(seen > 2 && seen < 190, "{seen}");
}

/// The bones, skins and assets of the test of still skins.
struct Skins {
    side: Side,
    roots: Vec<Entity>,
    bones: Vec<Entity>,
    skins: Vec<Entity>,
    poses: Vec<Handle<SkinnedMeshInverseBindposes>>,
    /// Handles whose assets come later.
    late: Vec<Handle<Mesh>>,
}

const JOINTS: usize = 6;

/// The quick look at a box leaves everything doubtful to the exact test, so both say the same,
/// for boxes that just touch a plane too, far from the origin, and for strange ones.
#[test]
fn a_quick_look_at_a_box_is_right() {
    let mut dice = Dice::new(7);
    let (mut answers, mut close) = ([0_u32; 2], 0);
    for round in 0..400 {
        let far = [1.0, 100.0, 1.0e4, 1.0e6][round % 4];
        let eye = GlobalTransform::from(dice.transform(far));
        let projection = PerspectiveProjection::default();
        let clip_from_world = projection.get_clip_from_view() * eye.to_matrix().inverse();
        let frustum = Frustum(ViewFrustum::from_clip_from_world(&clip_from_world));
        let layers = RenderLayers::default();
        let mut world = World::new();
        let list = world.spawn(VisibleEntities::default()).id();
        let view = View::new(&frustum, &layers, 0, false, world.get_mut(list).unwrap());
        for _ in 0..2_000 {
            let mut at = dice.transform(10.0);
            at.translation += eye.translation();
            let half = Vec3A::from(dice.vec(3.0));
            let mut aabb = Aabb { center: dice.vec(2.0).into(), half_extents: half.abs() };
            match dice.below(20) {
                0 => aabb.half_extents = half,
                1 => aabb.half_extents = Vec3A::ZERO,
                2 => aabb.half_extents = Vec3A::INFINITY,
                3 => aabb.center.x = f32::NAN,
                4 => at.scale = Vec3::new(3.0, -1.0, 0.01),
                _ => {}
            }
            if dice.chance(70) {
                // Move it along a normal, to where the box or its sphere touches the plane, and
                // from there by next to nothing or a few steps of the last digit.
                let plane = frustum.half_spaces[dice.below(5)];
                let transform = GlobalTransform::from(at);
                let affine = transform.affine();
                let distance =
                    plane.normal_d().dot(affine.transform_point3a(aabb.center).extend(1.0));
                let radius = if dice.chance(50) {
                    transform.radius_vec3a(aabb.half_extents)
                } else {
                    aabb.relative_radius(&plane.normal(), &affine.matrix3)
                };
                let step = dice.unit() * [0.0, 1.0e-7, 1.0e-5, 1.0e-3][dice.below(4)] * far;
                let to = Vec3::from(plane.normal()) * (step - distance - radius);
                if to.is_finite() {
                    at.translation += to;
                    close += 1;
                }
            }
            let transform = GlobalTransform::from(at);
            let exact = camera_accepts_box(&frustum, &aabb, &transform);
            assert_eq!(view.sees_box(&aabb, &transform), exact, "{aabb:?}, {transform:?}");
            answers[usize::from(exact)] += 1;
        }
    }
    assert!(answers.iter().all(|&n| n > 50_000) && close > 100_000, "{answers:?}, {close}");
}

fn skinned_triangle(dice: &mut Dice) -> Mesh {
    let mut mesh = triangle(1.0);
    // Not every joint has vertices.
    let joints: Vec<_> = (0..JOINTS as u16).filter(|_| dice.chance(70)).collect();
    let aabbs = joints
        .iter()
        .map(|_| JointAabb { center: dice.vec(1.0), half_size: dice.vec(1.0).abs() })
        .collect();
    mesh.set_skinned_mesh_bounds(Some(SkinnedMeshBounds {
        aabbs,
        aabb_index_to_joint_index: joints.into_iter().map(JointIndex).collect(),
    }));
    mesh
}

fn poses(dice: &mut Dice) -> SkinnedMeshInverseBindposes {
    (0..JOINTS).map(|_| Mat4::from_translation(dice.vec(2.0))).collect::<Vec<_>>().into()
}

impl Skins {
    fn new(on: bool, dice: &mut Dice) -> Self {
        let mut skins = Self {
            side: Side::new(on, TaskPoolPlugin::default()),
            roots: Vec::new(),
            bones: Vec::new(),
            skins: Vec::new(),
            poses: Vec::new(),
            late: Vec::new(),
        };
        for _ in 0..4 {
            let mesh = skinned_triangle(dice);
            let mesh = skins.side.world().resource_mut::<Assets<Mesh>>().add(mesh);
            skins.side.meshes.push(mesh);
            let late = skins.side.world().resource::<Assets<Mesh>>().reserve_handle();
            skins.late.push(late);
            let pose = poses(dice);
            let pose =
                skins.side.world().resource_mut::<Assets<SkinnedMeshInverseBindposes>>().add(pose);
            skins.poses.push(pose);
        }
        for _ in 0..12 {
            skins.add_rig(dice);
        }
        skins
    }

    fn add_rig(&mut self, dice: &mut Dice) {
        let at = dice.transform(20.0);
        let root = self.side.world().spawn((at, Visibility::default())).id();
        let mut joints = Vec::new();
        for _ in 0..JOINTS {
            let parent = if joints.is_empty() { root } else { dice.pick(&joints) };
            let at = dice.transform(1.0);
            joints.push(self.side.world().spawn((at, ChildOf(parent))).id());
        }
        self.roots.push(root);
        self.bones.extend(&joints);
        for _ in 0..2 {
            let skin = self.skin(dice, joints.clone());
            let mesh = if dice.chance(15) { &self.late } else { &self.side.meshes };
            let mesh = dice.pick(mesh);
            let id = self
                .side
                .world()
                .spawn((Mesh3d(mesh), skin, DynamicSkinnedMeshBounds, ChildOf(root)))
                .id();
            self.skins.push(id);
        }
    }

    fn skin(&self, dice: &mut Dice, joints: Vec<Entity>) -> SkinnedMesh {
        SkinnedMesh { inverse_bindposes: dice.pick(&self.poses), joints }
    }

    fn edit(&mut self, dice: &mut Dice) {
        let bone = dice.pick(&self.bones);
        let root = dice.pick(&self.roots);
        let skin = dice.pick(&self.skins);
        match dice.below(100) {
            0..=39 => {
                let to = dice.transform(1.0);
                self.side.world().entity_mut(bone).insert(to);
            }
            40..=49 => {
                let to = dice.transform(20.0);
                self.side.world().entity_mut(root).insert(to);
            }
            50..=56 => {
                // Hung on another bone, of another rig perhaps.
                let parent = dice.pick(&self.bones);
                if !below(self.side.world(), parent, bone) {
                    self.side.world().entity_mut(bone).insert(ChildOf(parent));
                }
            }
            57..=62 => {
                let joints = (0..JOINTS).map(|_| dice.pick(&self.bones)).collect();
                let new = self.skin(dice, joints);
                self.side.world().entity_mut(skin).insert(new);
            }
            63..=66 => {
                if self.bones.len() > 40 {
                    self.side.world().despawn(bone);
                }
            }
            67..=72 => {
                let half_extents = Vec3A::from(dice.vec(3.0));
                if let Some(mut aabb) = self.side.world().get_mut::<Aabb>(skin) {
                    *aabb = Aabb { center: Vec3A::ZERO, half_extents };
                }
            }
            73..=77 => {
                let mesh = dice.pick(&self.side.meshes);
                self.side.world().entity_mut(skin).insert(Mesh3d(mesh));
            }
            78..=80 => {
                let id = dice.pick(&self.side.meshes);
                let mesh = skinned_triangle(dice);
                let mut meshes = self.side.world().resource_mut::<Assets<Mesh>>();
                *meshes.get_mut(&id).unwrap() = mesh;
            }
            81..=83 => {
                let id = dice.pick(&self.poses);
                let new = poses(dice);
                let mut poses =
                    self.side.world().resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
                *poses.get_mut(&id).unwrap() = new;
            }
            84..=85 => {
                // The asset arrives, or arrives again.
                let id = dice.pick(&self.late);
                let mesh = skinned_triangle(dice);
                self.side.world().resource_mut::<Assets<Mesh>>().insert(&id, mesh).unwrap();
            }
            86..=88 => self.side.toggle(skin, DynamicSkinnedMeshBounds),
            89..=91 => {
                self.side.world().entity_mut(root).insert(Visibility::Hidden);
            }
            92..=93 => {
                self.side.world().entity_mut(skin).remove::<ChildOf>();
            }
            _ => {
                if self.roots.len() < 40 {
                    self.add_rig(dice);
                }
            }
        }
        let world = self.side.app.world();
        self.bones.retain(|&id| world.get_entity(id).is_ok());
    }

    fn boxes(&mut self) -> Vec<(Entity, Option<Aabb>)> {
        let world = self.side.app.world();
        self.skins.iter().map(|&id| (id, world.get::<Aabb>(id).copied())).collect()
    }
}

#[test]
fn the_same_boxes_as_working_out_every_skin() {
    let mut worked_out = [0, 0];
    let mut marked = [0, 0];
    for seed in 1..=10 {
        let mut dice = Dice::new(seed + 100);
        let mut sides = [true, false].map(|on| Skins::new(on, &mut dice.clone()));
        let mut before = Vec::new();
        for frame in 0..300 {
            let edits = [0, 0, 1, 2, 5, 12][dice.below(6)];
            dice.next();
            let after = sides.each_mut().map(|side| {
                let mut dice = dice.clone();
                for _ in 0..edits {
                    side.edit(&mut dice);
                }
                side.side.app.update();
                dice
            });
            assert_eq!(after[0], after[1]);
            let what = format!("seed {seed}, frame {frame}");
            let boxes = sides[0].boxes();
            assert_eq!(boxes, sides[1].boxes(), "{what}");
            // A box that is different now is marked changed, so that the renderer hears of it.
            let changed = &sides[0].side.seen().boxes;
            for (now, before) in boxes.iter().zip(&before) {
                if now != before {
                    assert!(changed.contains(&now.0), "{what}: {now:?} was {before:?}");
                }
            }
            marked[0] += changed.len();
            marked[1] += sides[1].side.seen().boxes.len();
            before = boxes;
        }
        for (side, sum) in sides.iter().zip(&mut worked_out) {
            let stats = &side.side.app.world().resource::<NvfStillSkins>().stats;
            *sum += stats.worked_out;
        }
    }
    // Far fewer boxes are worked out, and fewer again go to the renderer.
    println!("boxes worked out {worked_out:?}, marked changed {marked:?}");
    assert!(worked_out[0] * 3 < worked_out[1] * 2, "{worked_out:?}");
    assert!(marked[0] * 3 < marked[1] * 2, "{marked:?}");
}

/// A new bind pose puts the skin somewhere else in the renderer's buffer. The mesh learns that
/// from its box being marked changed, whether or not the box is different.
#[test]
fn a_new_bind_pose_marks_the_box() {
    let mut dice = Dice::new(9);
    let mut skins = Skins::new(true, &mut dice);
    for _ in 0..3 {
        skins.side.app.update();
    }
    assert!(skins.side.seen().boxes.is_empty(), "nothing moves");
    let pose = skins.poses[0].clone();
    let world = skins.side.world();
    let mut poses = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
    let same: Vec<Mat4> = poses.get(&pose).unwrap().to_vec();
    *poses.get_mut(&pose).unwrap() = same.into();
    let before = skins.boxes();
    skins.side.app.update();
    assert_eq!(before, skins.boxes());
    let users: Vec<_> = skins
        .skins
        .iter()
        .copied()
        .filter(|&id| {
            let world = skins.side.app.world();
            // The meshes that are not there yet have no box.
            world.get::<SkinnedMesh>(id).unwrap().inverse_bindposes == pose
                && world.get::<Aabb>(id).is_some()
        })
        .collect();
    assert!(!users.is_empty());
    assert_eq!(skins.side.seen().boxes, sorted(users));
}

/// Two compute workers and one thread for the systems, as in the game on the four-core PC.
fn like_the_pc(on: bool) -> Side {
    let two = TaskPoolThreadAssignmentPolicy {
        min_threads: 2,
        max_threads: 2,
        percent: 0.0,
        on_thread_spawn: None,
        on_thread_destroy: None,
    };
    let task_pool_options = TaskPoolOptions { compute: two, ..Default::default() };
    let mut side = Side::new(on, TaskPoolPlugin { task_pool_options });
    side.app.edit_schedule(PostUpdate, |schedule| {
        schedule.set_executor(bevy_ecs::schedule::SingleThreadedExecutor::new());
    });
    side
}

fn report(name: &str, mut times: Vec<f64>) {
    times.sort_unstable_by(f64::total_cmp);
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    println!(
        "{name}: median {:.1} us, mean {mean:.1}, 99% {:.1}, worst {:.1}",
        times[times.len() / 2],
        times[times.len() * 99 / 100],
        times[times.len() - 1],
    );
}

/// `cargo test --release ... nvf_pass_tests::cost -- --ignored --nocapture --test-threads 1`
///
/// Half the objects are drawn from afar (a range that starts at some distance), a turning camera
/// and a second active view that sees none of them. First each object is anywhere, then each is
/// in the place it was streamed in with, as in the game.
#[test]
#[ignore = "a measurement"]
fn cost_of_the_visibility_pass() {
    for (objects, places) in [(5_000, false), (10_000, false), (15_000, false), (10_000, true)] {
        let mut sides = [(true, 0), (true, usize::MAX), (false, 0)].map(|(on, piece)| {
            let mut side = like_the_pc(on);
            side.world().resource_mut::<NvfVisibilityPass>().piece = piece;
            let mut dice = Dice::new(1);
            side.add_meshes();
            let camera = side.world().spawn((Camera::default(), Projection::default())).id();
            side.eyes.push(camera);
            side.world().spawn((Camera::default(), Projection::default(), RenderLayers::layer(1)));
            side.world().spawn(ShadowLodOrigin);
            let cells: Vec<_> = (0..60)
                .map(|_| side.world().spawn((dice.transform(300.0), Visibility::default())).id())
                .collect();
            for i in 0..objects {
                let mesh = dice.pick(&side.meshes);
                let (mut at, mut cell) = (dice.transform(300.0), dice.pick(&cells));
                if places {
                    at.translation *= 0.1;
                    cell = cells[i * cells.len() / objects];
                }
                let id = side.world().spawn((at, Mesh3d(mesh), ChildOf(cell))).id();
                if i % 2 == 0 {
                    let range = VisibilityRange::abrupt(200.0 + dice.below(200) as f32, 1.0e6);
                    side.world().entity_mut(id).insert(range);
                }
                if dice.chance(10) {
                    side.world().entity_mut(id).insert(Visibility::Hidden);
                }
                // As many kinds of objects as a town has: about a hundred tables.
                let kind = dice.below(64) & dice.below(64);
                let mut object = side.world().entity_mut(id);
                if kind & 1 != 0 {
                    object.insert(Kind::<0>);
                }
                if kind & 2 != 0 {
                    object.insert(Kind::<1>);
                }
                if kind & 4 != 0 {
                    object.insert(Kind::<2>);
                }
                if kind & 8 != 0 {
                    object.insert(Kind::<3>);
                }
                if kind & 16 != 0 {
                    object.insert(Kind::<4>);
                }
                if kind & 32 != 0 {
                    object.insert(Kind::<5>);
                }
            }
            (side, <[Vec<f64>; 4]>::default())
        });
        let (mut asked, mut spared) = (0, 0);
        for frame in 0..3_000 {
            for (side, times) in &mut sides {
                let camera = side.eyes[0];
                let turned = Transform::from_rotation(Quat::from_rotation_y(frame as f32 * 0.004));
                *side.world().get_mut::<Transform>(camera).unwrap() = turned;
                side.app.update();
                let mut pass = side.world().resource_mut::<NvfVisibilityPass>();
                let stats = core::mem::take(&mut pass.stats);
                assert_eq!(stats.frames, 1);
                asked += stats.tested;
                spared += stats.spared;
                if frame >= 200 {
                    let parts = [stats.worst_ns, stats.reset_ns, stats.check_ns, stats.hidden_ns];
                    for (times, ns) in times.iter_mut().zip(parts) {
                        times.push(ns as f64 / 1000.0);
                    }
                }
            }
        }
        let seen = sides.each_ref().map(|(side, _)| {
            side.app.world().get::<VisibleEntities>(side.eyes[0]).unwrap().len(TypeId::of::<Mesh3d>())
        });
        assert_eq!([seen[0]; 2], [seen[1], seen[2]]);
        println!(
            "{objects} objects, {} seen by the camera; in a frame {} tested, {} spared it",
            seen[0],
            asked / 6_000,
            spared / 6_000,
        );
        for ((_, times), name) in sides.into_iter().zip(["one pass, shared", "one pass", "four loops"]) {
            for (times, part) in times.into_iter().zip(["all", "reset", "check", "hidden"]) {
                report(&format!("  {name}, {part}"), times);
            }
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn cost_of_still_skins() {
    for (rigs, moving) in [(50, 0), (50, 5), (50, 15), (50, 50), (120, 120)] {
        let mut sides = [true, false].map(|on| {
            let mut side = like_the_pc(on);
            let mut dice = Dice::new(1);
            let mut bones = Vec::new();
            let mut mesh = triangle(1.0);
            let joints = 0..24;
            mesh.set_skinned_mesh_bounds(Some(SkinnedMeshBounds {
                aabbs: joints
                    .clone()
                    .map(|_| JointAabb { center: dice.vec(1.0), half_size: Vec3::ONE })
                    .collect(),
                aabb_index_to_joint_index: joints.map(JointIndex).collect(),
            }));
            let mesh = side.world().resource_mut::<Assets<Mesh>>().add(mesh);
            let poses: Vec<_> = (0..60).map(|_| Mat4::from_translation(dice.vec(1.0))).collect();
            let inverse_bindposes = side
                .world()
                .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
                .add(SkinnedMeshInverseBindposes::from(poses));
            for rig in 0..rigs {
                let root = side.world().spawn((dice.transform(50.0), Visibility::default())).id();
                let mut joints = vec![root];
                for _ in 0..60 {
                    let parent = joints[joints.len().saturating_sub(1 + dice.below(3))];
                    let bone = side.world().spawn((dice.transform(0.3), ChildOf(parent))).id();
                    joints.push(bone);
                    if rig < moving {
                        bones.push(bone);
                    }
                }
                joints.remove(0);
                for _ in 0..5 {
                    let joints = (0..60).map(|_| dice.pick(&joints)).collect();
                    let skin =
                        SkinnedMesh { inverse_bindposes: inverse_bindposes.clone(), joints };
                    side.world().spawn((
                        Mesh3d(mesh.clone()),
                        skin,
                        DynamicSkinnedMeshBounds,
                        ChildOf(root),
                    ));
                }
            }
            (side, bones, Vec::new())
        });
        for frame in 0..2_000 {
            for (side, bones, times) in &mut sides {
                for &bone in bones.iter() {
                    let mut at = side.app.world_mut().get_mut::<Transform>(bone).unwrap();
                    at.rotation *= Quat::from_rotation_y(0.01);
                }
                side.app.update();
                let mut still = side.world().resource_mut::<NvfStillSkins>();
                let stats = core::mem::take(&mut still.stats);
                if frame >= 200 {
                    times.push(stats.ns as f64 / 1000.0);
                }
            }
        }
        println!("{} skins, those of {moving} of {rigs} rigs move", rigs * 5);
        for ((.., times), name) in sides.into_iter().zip(["  still skins", "  every skin"]) {
            report(name, times);
        }
    }
}
