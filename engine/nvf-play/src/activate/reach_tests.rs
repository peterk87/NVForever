//! [`boxes_in_reach`] with what the visibility pass knows, against the walk that asks each
//! object: the same parts in the same order.

use super::*;
use bevy::camera::primitives::Frustum;
use bevy::camera::visibility::{check_visibility_ranges, VisibilityClass, VisibleEntities, VisibleEntityRanges};
use bevy::ecs::system::RunSystemOnce;

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16) % n as u64) as usize
    }

    fn vec(&mut self, size: f32) -> Vec3 {
        Vec3::from_array([(); 3].map(|()| self.below(2001) as f32 / 1000.0 - 1.0)) * size
    }

    fn place(&mut self, around: Vec3) -> GlobalTransform {
        let turn = Quat::from_rotation_y(self.vec(3.1).x) * Quat::from_rotation_x(self.vec(1.0).x);
        let scale = if self.below(5) == 0 { self.vec(2.0) } else { Vec3::ONE };
        Affine3A::from_scale_rotation_translation(scale, turn, around + self.vec(120.0)).into()
    }

    fn aabb(&mut self) -> Aabb {
        Aabb { center: self.vec(20.0).into(), half_extents: self.vec(60.0).abs().into() }
    }
}

fn spawn(world: &mut World, dice: &mut Dice, around: Vec3) -> Entity {
    let shown = if dice.below(10) > 0 { InheritedVisibility::VISIBLE } else { InheritedVisibility::HIDDEN };
    let part = (RefVisual(dice.below(1000) as u32), Mesh3d::default(), VisibilityClass::default(), dice.aabb(), dice.place(around), shown, ViewVisibility::HIDDEN);
    let id = world.spawn(part).id();
    match dice.below(12) {
        0 => drop(world.entity_mut(id).insert(crate::DrawOnly)),
        1 => drop(world.entity_mut(id).insert(Name::new("in another table"))),
        _ => {}
    }
    id
}

type Found = Vec<(u32, Aabb, Affine3A)>;

#[test]
fn the_same_parts_in_reach_as_asking_each() {
    let (mut found, mut known_groups) = (0, 0);
    for seed in 1..=30_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut world = World::new();
        world.init_resource::<VisibleEntityRanges>();
        let mut pass = NvfVisibilityPass::default();
        pass.on = true;
        world.insert_resource(pass);
        world.spawn((Camera::default(), GlobalTransform::IDENTITY, VisibleEntities::default(), Frustum::default()));
        let mut objects = Vec::new();
        for _ in 0..30 {
            let around = dice.vec(1200.0);
            objects.extend((0..dice.below(60)).map(|_| spawn(&mut world, &mut dice, around)));
        }
        for _ in 0..30 {
            world.run_system_once(check_visibility_ranges).unwrap();
            // What has changed since the pass, as between two frames.
            for _ in 0..[0, 0, 3, 40][dice.below(4)] {
                let nth = dice.below(objects.len());
                let id = objects[nth];
                match dice.below(5) {
                    0 => {
                        world.despawn(id);
                        let around = dice.vec(1200.0);
                        objects[nth] = spawn(&mut world, &mut dice, around);
                    }
                    1 => *world.get_mut::<InheritedVisibility>(id).unwrap() = InheritedVisibility::HIDDEN,
                    2 => *world.get_mut::<Aabb>(id).unwrap() = dice.aabb(),
                    3 => drop(world.entity_mut(id).insert(crate::DrawOnly)),
                    _ => *world.get_mut::<GlobalTransform>(id).unwrap() = dice.place(Vec3::ZERO),
                }
            }
            for _ in 0..4 {
                let eye = Vec3A::from(dice.vec(1300.0));
                let look = |use_pass: bool| {
                    move |visuals: Boxes, pass: Res<NvfVisibilityPass>| {
                        let mut found: Found = Vec::new();
                        boxes_in_reach(&visuals, use_pass.then_some(&*pass), eye, |r, aabb, t| found.push((r.0, *aabb, *t)));
                        let tables = visuals.contiguous_iter().unwrap();
                        let known = tables.filter(|(entities, ..)| pass.still(entities).is_some()).count();
                        (found, known)
                    }
                };
                let (with, known) = world.run_system_once(look(true)).unwrap();
                let (without, _) = world.run_system_once(look(false)).unwrap();
                assert_eq!(with, without, "seed {seed}");
                found += with.len();
                known_groups += known;
            }
        }
    }
    assert!(found > 1000 && known_groups > 1000, "{found} {known_groups}");
}
