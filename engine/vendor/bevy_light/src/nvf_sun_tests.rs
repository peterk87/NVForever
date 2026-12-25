//! [`check_dir_light_mesh_visibility`] with what the visibility pass knows of the objects, against
//! the walk that asks each of them: the same lists, the same visible, the same changes.

use super::{cascade::Cascade, *};
use bevy_camera::visibility::{check_visibility_ranges, VisibilityClass};
use bevy_ecs::change_detection::Tick;
use bevy_shape::ViewFrustum;
use bevy_math::{Affine3A, Mat4, Quat, Vec2, Vec3, Vec4};
use std::time::Instant;

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn unit(&mut self) -> f32 {
        self.below(2001) as f32 / 1000.0 - 1.0
    }

    fn vec(&mut self, size: f32) -> Vec3 {
        Vec3::new(self.unit(), self.unit(), self.unit()) * size
    }

    fn place(&mut self, around: Vec3, size: f32) -> GlobalTransform {
        let turn = Quat::from_rotation_y(self.unit() * 3.1) * Quat::from_rotation_x(self.unit());
        let scale = if self.chance(20) { self.vec(1.5) } else { Vec3::ONE };
        Affine3A::from_scale_rotation_translation(scale, turn, around + self.vec(size)).into()
    }
}

/// The sun's cascades as the game makes them: squares of growing size around the camera, and the
/// outline of what it sees on some of them.
struct Sun {
    cascades: Vec<Cascade>,
    hulls: Vec<Option<NvfDirLightSliceHull>>,
}

impl Sun {
    fn new(dice: &mut Dice, eye: Vec3, size: f32) -> Self {
        let turn = Quat::from_rotation_y(dice.unit() * 3.1) * Quat::from_rotation_x(-0.3 - dice.unit().abs());
        let (mut cascades, mut hulls) = (Vec::new(), Vec::new());
        for nth in 0..3 {
            let half = size * [0.05, 0.2, 0.7][nth] * (1.0 + 0.1 * dice.unit());
            let world_from_cascade = Mat4::from_rotation_translation(turn, eye);
            let clip_from_cascade = Mat4::from_cols(
                Vec4::X / half,
                Vec4::Y / half,
                Vec4::Z / (8.0 * size),
                Vec4::new(0.0, 0.0, 0.5, 1.0),
            );
            cascades.push(Cascade {
                world_from_cascade,
                clip_from_cascade,
                clip_from_world: clip_from_cascade * world_from_cascade.inverse(),
                texel_size: half / 1024.0,
            });
            let (lx, ly) = (Vec3A::from(turn * Vec3::X), Vec3A::from(turn * Vec3::Y));
            let middle = Vec2::new(lx.dot(eye.into()), ly.dot(eye.into()));
            let corners = 3 + dice.below(4);
            let edges = (0..corners).map(|i| {
                let n = Vec2::from_angle(i as f32 * core::f32::consts::TAU / corners as f32 + 0.3);
                (n, n.abs(), n.dot(middle) + half * 0.6)
            });
            let hull = NvfDirLightSliceHull { lx, ly, margin: half * 0.02, edges: edges.collect() };
            hulls.push(dice.chance(70).then_some(hull));
        }
        Self { cascades, hulls }
    }

    fn frusta(&self) -> Vec<Frustum> {
        let frustum = |c: &Cascade| Frustum(ViewFrustum::from_clip_from_world(&c.clip_from_world));
        self.cascades.iter().map(frustum).collect()
    }
}

struct Side {
    world: World,
    schedule: Schedule,
    camera: Entity,
    sun: Entity,
}

impl Side {
    fn new(no_groups: bool) -> Self {
        let mut world = World::new();
        world.init_resource::<VisibleEntityRanges>();
        world.init_resource::<NvfDirLightSliceHulls>();
        world.init_resource::<NvfSkipDirLightShadowView>();
        let mut pass = NvfVisibilityPass::default();
        (pass.on, pass.no_groups) = (true, no_groups);
        world.insert_resource(pass);
        let camera = world
            .spawn((
                Camera::default(),
                GlobalTransform::IDENTITY,
                VisibleEntities::default(),
                Frustum::default(),
            ))
            .id();
        let sun = world
            .spawn((
                DirectionalLight { shadow_maps_enabled: true, ..Default::default() },
                GlobalTransform::IDENTITY,
                CascadesFrusta::default(),
                CascadesVisibleEntities::default(),
                Cascades::default(),
                ViewVisibility::VISIBLE,
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems((check_visibility_ranges, check_dir_light_mesh_visibility).chain());
        Self { world, schedule, camera, sun }
    }

    fn turn(&mut self, sun: &Sun, held: u32) {
        let (camera, light) = (self.camera, self.sun);
        let frusta = CascadesFrusta { frusta: [(camera, sun.frusta())].into_iter().collect() };
        let cascades = Cascades { cascades: [(camera, sun.cascades.clone())].into_iter().collect() };
        self.world.entity_mut(light).insert((frusta, cascades));
        self.world.resource_mut::<NvfDirLightSliceHulls>().entries = vec![(light, camera, sun.hulls.clone())];
        self.world.resource_mut::<NvfSkipDirLightShadowView>().held_mask = held;
        let mut seen = self.world.query_filtered::<&mut ViewVisibility, Without<DirectionalLight>>();
        for mut seen in seen.iter_mut(&mut self.world) {
            *seen.bypass_change_detection() = ViewVisibility::HIDDEN;
        }
    }

    fn lists(&self) -> Vec<Vec<Entity>> {
        let lists = self.world.get::<CascadesVisibleEntities>(self.sun).unwrap();
        lists.entities[&self.camera].iter().map(|list| list.entities.to_vec()).collect()
    }

    fn seen(&mut self) -> Vec<(Entity, bool, Tick)> {
        let mut seen = self.world.query::<(Entity, Ref<ViewVisibility>)>();
        seen.iter(&self.world).map(|(entity, seen)| (entity, seen.get(), seen.last_changed())).collect()
    }
}

fn spawn(world: &mut World, dice: &mut Dice, size: f32, around: Vec3) -> Entity {
    let aabb = Aabb { center: dice.vec(1.0).into(), half_extents: (dice.vec(2.0).abs() * 0.3).into() };
    let place = dice.place(around, size);
    let visible = if dice.chance(90) { InheritedVisibility::VISIBLE } else { InheritedVisibility::HIDDEN };
    let id = world.spawn((Mesh3d::default(), VisibilityClass::default(), aabb, place, visible, ViewVisibility::HIDDEN)).id();
    let mut object = world.entity_mut(id);
    match dice.below(20) {
        0 => drop(object.insert(NoFrustumCulling)),
        1 => drop(object.insert(NotShadowCaster)),
        2 => drop(object.remove::<Aabb>()),
        3 => drop(object.insert(RenderLayers::layer(dice.below(2)))),
        4..8 => drop(object.insert(VisibilityRange::abrupt(0.0, size * dice.unit().abs()))),
        _ => {}
    }
    id
}

#[test]
fn the_same_shadows_as_asking_each_object() {
    App::new().add_plugins(bevy_app::TaskPoolPlugin::default());
    let (mut listed, mut left_out) = (0, 0);
    for seed in 1..=60_u64 {
        let mut sides = [Side::new(false), Side::new(true)];
        // Every second world is dealt out to threads.
        sides[0].world.resource_mut::<NvfVisibilityPass>().piece = if seed % 2 == 0 { 64 } else { 0 };
        let mut dice = [(); 2].map(|()| Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1));
        let size = [20.0, 100.0, 3000.0][seed as usize % 3];
        let mut objects: Vec<Entity> = Vec::new();
        let mut held = 0;
        for frame in 0..40 {
            let mut now = [Vec::new(), Vec::new()];
            for (nth, (side, dice)) in sides.iter_mut().zip(&mut dice).enumerate() {
                let mut all = objects.clone();
                for _ in 0..if frame == 0 { 12 } else { usize::from(dice.chance(10)) } {
                    let around = dice.vec(size);
                    let many = 1 + dice.below(50);
                    all.extend((0..many).map(|_| spawn(&mut side.world, dice, size * 0.05, around)));
                }
                for _ in 0..if dice.chance(50) { 0 } else { dice.below(20) } {
                    let at = dice.below(all.len());
                    let id = all[at];
                    let moved = dice.place(Vec3::ZERO, size);
                    let half = dice.vec(1.0).abs();
                    let mut object = side.world.entity_mut(id);
                    match dice.below(6) {
                        0 => object.despawn(),
                        1 => drop(object.insert(NoFrustumCulling)),
                        2 => drop(object.insert(Aabb { center: Vec3A::ZERO, half_extents: half.into() })),
                        3 => drop(object.insert(InheritedVisibility::HIDDEN)),
                        _ => drop(object.insert(moved)),
                    }
                    if side.world.get_entity(id).is_err() {
                        all.swap_remove(at);
                    }
                }
                // Three frames of the same light, as with maps that are held.
                let mut sun_dice = Dice((seed * 1000 + frame / 3) | 1);
                let eye = sun_dice.vec(size * 0.5);
                let sun = Sun::new(&mut sun_dice, eye, size);
                held = if frame % 3 == 0 { 0 } else { 1 << sun_dice.below(3) };
                side.turn(&sun, held);
                side.schedule.run(&mut side.world);
                now[nth] = all;
            }
            assert_eq!(now[0], now[1]);
            objects = now[0].clone();
            let [a, b] = &mut sides;
            assert_eq!(a.lists(), b.lists(), "seed {seed}, frame {frame}, held {held}");
            assert_eq!(a.seen(), b.seen(), "seed {seed}, frame {frame}");
            listed += a.lists().iter().map(Vec::len).sum::<usize>();
            left_out += objects.len() * 3 - a.lists().iter().map(Vec::len).sum::<usize>();
        }
    }
    assert!(listed > 50_000 && left_out > 50_000, "{listed} {left_out}");
}

#[test]
#[ignore = "a measurement"]
fn cost_of_the_suns_objects() {
    // Two workers, as in the game on a processor with four cores.
    let two = bevy_app::TaskPoolThreadAssignmentPolicy {
        min_threads: 2,
        max_threads: 2,
        percent: 0.0,
        on_thread_spawn: None,
        on_thread_destroy: None,
    };
    let task_pool_options = bevy_app::TaskPoolOptions { compute: two, ..Default::default() };
    App::new().add_plugins(bevy_app::TaskPoolPlugin { task_pool_options });
    for objects in [5_000, 15_000] {
        for (no_groups, piece) in [(false, 0), (false, usize::MAX), (true, usize::MAX)] {
            let mut side = Side::new(no_groups);
            side.world.resource_mut::<NvfVisibilityPass>().piece = piece;
            let mut dice = Dice(77);
            for _ in 0..objects / 50 {
                let around = dice.vec(3000.0) * Vec3::new(1.0, 0.05, 1.0);
                for _ in 0..50 {
                    spawn(&mut side.world, &mut dice, 100.0, around);
                }
            }
            let mut system = IntoSystem::into_system(check_dir_light_mesh_visibility);
            system.initialize(&mut side.world);
            let mut ranges = Schedule::default();
            ranges.add_systems(check_visibility_ranges);
            let mut times = Vec::new();
            for frame in 0..600 {
                let mut sun_dice = Dice(4243);
                let sun = Sun::new(&mut sun_dice, Vec3::X * frame as f32, 1500.0);
                side.turn(&sun, 0b110 & !(1 << (1 + frame % 2)));
                ranges.run(&mut side.world);
                let start = Instant::now();
                system.run((), &mut side.world).unwrap();
                times.push(start.elapsed().as_nanos() as f64 / 1000.0);
            }
            times.sort_by(f64::total_cmp);
            std::println!("{objects} objects, groups {}, shared {}: median {:.1} us, 90% {:.1}, listed {:?}", !no_groups, piece == 0, times[300], times[540], side.lists().iter().map(Vec::len).collect::<Vec<_>>());
        }
    }
}
