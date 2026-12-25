//! NVForever: the propagation that follows the lists of dirty children against the one that visits
//! every child. Two worlds get the same edits, so the same entities, and must agree on every
//! [`GlobalTransform`] and on what is marked changed, frame after frame.

use alloc::{vec, vec::Vec};
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
use bevy_tasks::{ComputeTaskPool, TaskPool, TaskPoolBuilder};

use crate::components::TransformTreeChanged;
use crate::systems::*;

/// A small generator (xorshift64*): the tests need the same numbers on every run.
struct Dice(u64);

impl Dice {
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

    fn pick(&mut self, from: &[Entity]) -> Option<Entity> {
        (!from.is_empty()).then(|| from[self.below(from.len())])
    }

    fn unit(&mut self) -> f32 {
        self.below(2001) as f32 / 1000.0 - 1.0
    }

    fn transform(&mut self) -> Transform {
        Transform {
            translation: Vec3::new(self.unit(), self.unit(), self.unit()) * 40.0,
            rotation: Quat::from_rotation_y(self.unit() * 3.0) * Quat::from_rotation_x(self.unit()),
            scale: if self.chance(20) { Vec3::splat(1.0 + self.unit() * 0.5) } else { Vec3::ONE },
        }
    }
}

#[derive(Clone, Debug)]
enum Edit {
    Spawn(Option<Entity>, Transform),
    /// A parent without a transform: nothing is propagated through it.
    SpawnBare(Option<Entity>),
    Despawn(Entity),
    Move(Entity, Transform),
    /// Marked changed with the same value.
    Touch(Entity),
    Insert(Entity, Transform),
    Remove(Entity),
    Reparent(Entity, Entity),
    Orphan(Entity),
    /// Taken from its parent and given back to it.
    OrphanAndBack(Entity),
    /// Somebody else writes where a root is.
    WriteRoot(Entity, Transform),
    Optimize(bool),
    /// A mark pass of another schedule, with no propagation after it.
    ExtraMark,
}

/// What a frame marked changed.
#[derive(Resource, Default, PartialEq, Debug)]
struct Seen {
    moved: Vec<Entity>,
    trees: Vec<Entity>,
}

struct Side {
    world: World,
    frame: Schedule,
    mark: Schedule,
}

impl Side {
    fn new(on: bool) -> Self {
        let mut world = World::new();
        // Both sides have the resource: it may live on an entity of its own.
        world.insert_resource(NvfDirtyChildren { measure: true, ..NvfDirtyChildren::new(on) });
        world.insert_resource(StaticTransformOptimizations::Enabled);
        world.init_resource::<Seen>();
        let mut frame = Schedule::default();
        frame.add_systems(
            (
                mark_dirty_trees,
                propagate_parent_transforms,
                sync_simple_transforms,
                |mut seen: ResMut<Seen>,
                 moved: Query<Entity, Changed<GlobalTransform>>,
                 trees: Query<Entity, Changed<TransformTreeChanged>>| {
                    seen.moved = moved.iter().collect();
                    seen.trees = trees.iter().collect();
                    seen.moved.sort_unstable();
                    seen.trees.sort_unstable();
                },
            )
                .chain(),
        );
        let mut mark = Schedule::default();
        mark.add_systems(mark_dirty_trees);
        Self { world, frame, mark }
    }

    fn apply(&mut self, edit: &Edit) -> Option<Entity> {
        let world = &mut self.world;
        match *edit {
            Edit::Spawn(parent, at) => {
                let id = world.spawn(at).id();
                if let Some(parent) = parent {
                    world.entity_mut(id).insert(ChildOf(parent));
                }
                return Some(id);
            }
            Edit::SpawnBare(parent) => {
                let id = world.spawn_empty().id();
                if let Some(parent) = parent {
                    world.entity_mut(id).insert(ChildOf(parent));
                }
                return Some(id);
            }
            Edit::Despawn(entity) => {
                world.despawn(entity);
            }
            Edit::Move(entity, to) => {
                if let Some(mut at) = world.get_mut::<Transform>(entity) {
                    *at = to;
                }
            }
            Edit::Touch(entity) => {
                if let Some(mut at) = world.get_mut::<Transform>(entity) {
                    at.set_changed();
                }
            }
            Edit::Insert(entity, at) => {
                world.entity_mut(entity).insert(at);
            }
            Edit::Remove(entity) => {
                world.entity_mut(entity).remove::<(Transform, GlobalTransform, TransformTreeChanged)>();
            }
            Edit::Reparent(child, parent) => {
                world.entity_mut(child).insert(ChildOf(parent));
            }
            Edit::Orphan(entity) => {
                world.entity_mut(entity).remove::<ChildOf>();
            }
            Edit::OrphanAndBack(entity) => {
                if let Some(parent) = world.get::<ChildOf>(entity).map(ChildOf::parent) {
                    world.entity_mut(entity).remove::<ChildOf>().insert(ChildOf(parent));
                }
            }
            Edit::WriteRoot(entity, to) => {
                if let Some(mut at) = world.get_mut::<GlobalTransform>(entity) {
                    *at = to.into();
                }
            }
            Edit::Optimize(on) => {
                *world.resource_mut::<StaticTransformOptimizations>() = if on {
                    StaticTransformOptimizations::Enabled
                } else {
                    StaticTransformOptimizations::Disabled
                };
            }
            Edit::ExtraMark => self.mark.run(world),
        }
        None
    }

    fn places(&mut self) -> Vec<(Entity, GlobalTransform)> {
        let mut all: Vec<_> = self
            .world
            .query::<(Entity, &GlobalTransform)>()
            .iter(&self.world)
            .map(|(entity, at)| (entity, *at))
            .collect();
        all.sort_unstable_by_key(|(entity, _)| *entity);
        all
    }
}

fn root_of(world: &World, mut entity: Entity) -> Entity {
    while let Some(parent) = world.get::<ChildOf>(entity) {
        entity = parent.parent();
    }
    entity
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

/// One random edit of a world whose entities are `alive`, the first `cells` of them the parents
/// that get most of the children.
fn edit(dice: &mut Dice, world: &World, alive: &[Entity]) -> Option<Edit> {
    let any = dice.pick(alive)?;
    let parent = if dice.chance(70) { alive[dice.below(alive.len().min(5))] } else { any };
    Some(match dice.below(100) {
        0..=2 => Edit::Spawn(None, dice.transform()),
        3..=19 => Edit::Spawn(Some(parent), dice.transform()),
        20 => Edit::SpawnBare(Some(parent)),
        // The cells stay, or the world would soon be empty.
        21..=29 => {
            let doomed = alive[dice.below(alive.len())];
            if alive.iter().take(5).any(|&cell| below(world, cell, doomed)) {
                return None;
            }
            Edit::Despawn(doomed)
        }
        30..=64 => Edit::Move(any, dice.transform()),
        65..=71 => Edit::Touch(any),
        72..=74 => Edit::Insert(any, dice.transform()),
        75 => Edit::Remove(any),
        76..=84 => {
            if below(world, parent, any) {
                return None;
            }
            Edit::Reparent(any, parent)
        }
        85..=88 => Edit::Orphan(any),
        89..=91 => Edit::OrphanAndBack(any),
        92..=95 => Edit::WriteRoot(root_of(world, any), dice.transform()),
        96 => Edit::Optimize(false),
        97..=98 => Edit::Optimize(true),
        _ => Edit::ExtraMark,
    })
}

fn same_frame(new: &mut Side, old: &mut Side, what: &str) {
    new.frame.run(&mut new.world);
    old.frame.run(&mut old.world);
    let (a, b) = (new.places(), old.places());
    assert_eq!(a.len(), b.len(), "{what}");
    for (a, b) in a.iter().zip(&b) {
        assert_eq!(a, b, "{what}");
    }
    assert_eq!(new.world.resource::<Seen>(), old.world.resource::<Seen>(), "{what}");
}

fn stats(side: &Side) -> (u32, u32, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    let stats = &side.world.resource::<NvfDirtyChildren>().stats;
    (stats.frames, stats.whole, stats.visited.load(Relaxed), stats.passed_by.load(Relaxed))
}

#[test]
fn the_same_places_and_changes_as_visiting_every_child() {
    ComputeTaskPool::get_or_init(TaskPool::default);
    for seed in 1..=12 {
        let mut dice = Dice(seed * 0x9E37_79B9_7F4A_7C15);
        let (mut new, mut old) = (Side::new(true), Side::new(false));
        let mut alive = Vec::new();
        for _ in 0..5 {
            let edit = Edit::Spawn(None, dice.transform());
            let id = new.apply(&edit);
            assert_eq!(id, old.apply(&edit));
            alive.extend(id);
        }
        for frame in 0..400 {
            // Some frames nothing happens, some a lot (a cell is streamed in).
            let edits = [0, 1, 1, 2, 4, 8, 60][dice.below(7)];
            let mut done = Vec::new();
            for _ in 0..edits {
                let Some(edit) = edit(&mut dice, &new.world, &alive) else { continue };
                let id = new.apply(&edit);
                assert_eq!(id, old.apply(&edit), "the two worlds have to name entities alike");
                alive.extend(id);
                alive.retain(|&entity| new.world.get_entity(entity).is_ok());
                done.push(edit);
            }
            same_frame(&mut new, &mut old, &alloc::format!("seed {seed}, frame {frame}: {done:?}"));
        }
        let (frames, whole, _, passed_by) = stats(&new);
        assert_eq!(frames, 400);
        assert!(whole < 300, "the lists were hardly used: {whole} of {frames} frames without");
        assert!(passed_by > 1000, "too few children were passed by to have tested anything");
        assert_eq!(stats(&old).3, 0);
    }
}

#[test]
fn one_moving_child_is_the_only_one_visited() {
    ComputeTaskPool::get_or_init(TaskPool::default);
    let mut side = Side::new(true);
    let cell = side.world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();
    let children: Vec<_> = (0..500)
        .map(|i| side.world.spawn((Transform::from_xyz(i as f32, 0.0, 0.0), ChildOf(cell))).id())
        .collect();
    side.frame.run(&mut side.world);
    let before = stats(&side);

    side.world.get_mut::<Transform>(children[7]).unwrap().translation.y = 5.0;
    side.frame.run(&mut side.world);
    let after = stats(&side);
    assert_eq!((after.2 - before.2, after.3 - before.3), (1, 499));
    assert_eq!(
        side.world.get::<GlobalTransform>(children[7]).unwrap().translation(),
        Vec3::new(8.0, 7.0, 3.0)
    );
    // The cell is marked changed as before: some systems wait for that.
    assert_eq!(side.world.resource::<Seen>().moved, {
        let mut both = vec![cell, children[7]];
        both.sort_unstable();
        both
    });

    // The cell itself moves: all of them follow.
    side.world.get_mut::<Transform>(cell).unwrap().translation.y = 0.0;
    side.frame.run(&mut side.world);
    assert_eq!(stats(&side).2 - after.2, 500);
    assert_eq!(
        side.world.get::<GlobalTransform>(children[9]).unwrap().translation(),
        Vec3::new(10.0, 0.0, 3.0)
    );
}

/// More rows than the small mark pass takes: the lists are not kept, and nothing is missed on the
/// way there and back.
#[test]
fn a_very_large_world_visits_every_child() {
    ComputeTaskPool::get_or_init(TaskPool::default);
    let mut dice = Dice(77);
    let (mut new, mut old) = (Side::new(true), Side::new(false));
    let mut cells = Vec::new();
    let mut children = Vec::new();
    for _ in 0..40 {
        let edit = Edit::Spawn(None, dice.transform());
        cells.extend(new.apply(&edit));
        old.apply(&edit);
    }
    let mut grow = |new: &mut Side, old: &mut Side, dice: &mut Dice, n: usize| {
        for _ in 0..n {
            let edit = Edit::Spawn(dice.pick(&cells), dice.transform());
            children.extend(new.apply(&edit));
            old.apply(&edit);
        }
        children.clone()
    };
    let few = grow(&mut new, &mut old, &mut dice, 2_000);
    let nudge = |new: &mut Side, old: &mut Side, dice: &mut Dice, what: &str| {
        for _ in 0..3 {
            for _ in 0..20 {
                let edit = Edit::Move(dice.pick(&few).unwrap(), dice.transform());
                new.apply(&edit);
                old.apply(&edit);
            }
            same_frame(new, old, what);
        }
    };
    nudge(&mut new, &mut old, &mut dice, "small");
    assert_eq!(stats(&new).1, 0);
    let all = grow(&mut new, &mut old, &mut dice, NVF_SMALL_WORLD);
    nudge(&mut new, &mut old, &mut dice, "large");
    assert_eq!(stats(&new).1, 3);
    for &child in &all[2_000..] {
        new.apply(&Edit::Despawn(child));
        old.apply(&Edit::Despawn(child));
    }
    nudge(&mut new, &mut old, &mut dice, "small again");
    assert_eq!(stats(&new).1, 3);
}

/// `cargo test --release ... nvf_dirty_children_tests::cost -- --ignored --nocapture`
///
/// Cells of still objects, a few of which have something that turns, and actors with skeletons.
/// Two compute workers, as on the four-core PC this is meant for.
#[test]
#[ignore = "a measurement"]
fn cost() {
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(2).build());
    for objects in [5_000, 10_000, 15_000] {
        for actors in [0, 20] {
            let mut sides = [true, false].map(|on| {
                let mut side = Side::new(on);
                side.world.resource_mut::<NvfDirtyChildren>().measure = false;
                let mut dice = Dice(5);
                let world = &mut side.world;
                let cells: Vec<_> = (0..60).map(|_| world.spawn(dice.transform()).id()).collect();
                let mut turning = Vec::new();
                for i in 0..objects {
                    let cell = cells[dice.below(60)];
                    let id = world.spawn((dice.transform(), ChildOf(cell))).id();
                    if i % 6 == 0 {
                        world.spawn((dice.transform(), ChildOf(id)));
                    }
                    if i < 40 {
                        turning.push(id);
                    }
                }
                for _ in 0..actors {
                    let mut chain = world.spawn(dice.transform()).id();
                    let top = chain;
                    for bone in 0..80 {
                        let parent = if bone % 8 == 0 { top } else { chain };
                        chain = world.spawn((dice.transform(), ChildOf(parent))).id();
                        turning.push(chain);
                    }
                }
                let mut frame = Schedule::default();
                frame.add_systems(
                    (mark_dirty_trees, propagate_parent_transforms, sync_simple_transforms).chain(),
                );
                side.frame = frame;
                (side, turning, Vec::new())
            });
            for frame in 0..3_000 {
                for (side, turning, times) in &mut sides {
                    let turn = Quat::from_rotation_y(0.01);
                    for &entity in turning.iter() {
                        side.world.get_mut::<Transform>(entity).unwrap().rotation *= turn;
                    }
                    let start = std::time::Instant::now();
                    side.frame.run(&mut side.world);
                    if frame >= 200 {
                        times.push(start.elapsed().as_nanos() as f64 / 1000.0);
                    }
                }
            }
            for ((_, _, times), name) in sides.iter_mut().zip(["dirty children", "every child"]) {
                times.sort_unstable_by(f64::total_cmp);
                let mean = times.iter().sum::<f64>() / times.len() as f64;
                std::println!(
                    "{objects} objects, {actors} actors, {name}: median {:.1} us, mean {mean:.1}, 99% {:.1}, worst {:.1}",
                    times[times.len() / 2],
                    times[times.len() * 99 / 100],
                    times[times.len() - 1],
                );
            }
        }
    }
}
