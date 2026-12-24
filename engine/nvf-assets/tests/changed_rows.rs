//! The vendored `bevy_ecs` looks at stretches of rows before it looks at each one
//! (engine/vendor/README.md, `bevy_ecs/src/query/nvf_skip.rs`): queries for changed and added
//! components must give the same entities in the same order as without.

use bevy::ecs::query::{set_skip_rows, IterQueryData, QueryFilter, ReadOnlyQueryData};
use bevy::prelude::*;
use std::sync::{Mutex, MutexGuard};

#[derive(Component, Clone, Copy)]
struct A(u32);
#[derive(Component, Clone, Copy)]
struct B(u32);
#[derive(Component, Clone, Copy)]
struct C(u32);
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
struct S(u32);

/// The switch is the whole process's.
static SWITCH: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    SWITCH.lock().unwrap_or_else(|e| e.into_inner())
}

/// A small random number generator (SplitMix64), so that a run is its seed.
struct Random(u64);

impl Random {
    fn below(&mut self, below: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % below as u64) as u32
    }

    fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
}

/// Every way through a query: one by one, folded, half and half, on several threads. (The
/// order one by one and folded can differ where the walk is over archetypes.)
fn ways<D: ReadOnlyQueryData + IterQueryData, F: QueryFilter>(world: &World, query: &mut QueryState<(Entity, D), F>) -> [Vec<Entity>; 4] {
    let mut one_by_one = Vec::new();
    for (e, _) in query.iter(world) {
        one_by_one.push(e);
    }
    let mut folded = Vec::new();
    query.iter(world).for_each(|(e, _)| folded.push(e));
    let mut both = Vec::new();
    let mut iter = query.iter(world);
    both.extend(iter.by_ref().take(folded.len() / 3).map(|(e, _)| e));
    iter.for_each(|(e, _)| both.push(e));
    let threads = Mutex::new(Vec::new());
    query.par_iter(world).for_each(|(e, _)| threads.lock().unwrap().push(e));
    let mut threads = threads.into_inner().unwrap();
    threads.sort();
    [one_by_one, folded, both, threads]
}

/// All of that with this filter, against the same with every row asked for. Returns how many
/// entities matched and how many were in reach.
fn same<F: QueryFilter + 'static>(world: &mut World, name: &str) -> (usize, usize) {
    let mut query = world.query_filtered::<(Entity, Option<&A>), F>();
    // With a sparse component among the data the walk is over archetypes.
    let mut sparse = world.query_filtered::<(Entity, Option<&S>), F>();
    let mut writes = world.query_filtered::<(Entity, &mut A), F>();
    let mut pairs = world.query_filtered::<(Entity, &mut A), F>();

    set_skip_rows(false);
    let (tables, archetypes) = (ways(world, &mut query), ways(world, &mut sparse));
    let written: Vec<Entity> = writes.iter(world).map(|(e, _)| e).collect();
    let paired = written.len() * written.len().saturating_sub(1) / 2;
    set_skip_rows(true);
    assert_eq!(tables, ways(world, &mut query), "{name}");
    assert_eq!(archetypes, ways(world, &mut sparse), "{name}, by archetype");

    // Writing what was given out changes nothing about the rest.
    let mut seen = Vec::new();
    for (e, mut a) in writes.iter_mut(world) {
        a.0 += 1;
        seen.push(e);
    }
    assert_eq!(written, seen, "{name}, writing");
    if written.len() < 200 {
        let mut count = 0;
        let mut iter = pairs.iter_combinations_mut::<2>(world);
        while let Some([(_, mut a), (_, mut b)]) = iter.fetch_next() {
            std::mem::swap(&mut a.0, &mut b.0);
            count += 1;
        }
        assert_eq!(paired, count, "{name}, in pairs");
    }
    (tables[0].len(), world.entities().count_spawned() as usize)
}

#[test]
fn skipping_rows_gives_the_same_entities() {
    let _alone = alone();
    bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
    let (mut matched, mut reached, mut nothing) = (0, 0, 0);
    for seed in 0..40 {
        let r = &mut Random(seed);
        let mut world = World::new();
        let mut entities = Vec::new();
        // A few entities of many kinds, or many of a few.
        let kinds = if r.one_in(2) { 16 } else { 3 };
        for i in 0..200 + r.below(1500) {
            let kind = r.below(kinds);
            let mut e = world.spawn_empty();
            if kind & 1 == 0 {
                e.insert(A(i));
            }
            if kind & 2 != 0 {
                e.insert(B(i));
            }
            if kind & 4 != 0 {
                e.insert(C(i));
            }
            if kind & 8 != 0 {
                e.insert(S(i));
            }
            entities.push(e.id());
        }
        for _ in 0..12 {
            if !r.one_in(4) {
                // From here on nothing has changed.
                world.clear_trackers();
            }
            let changes = [0, 1, 3, 40, 700][r.below(5) as usize];
            for _ in 0..changes {
                let at = r.below(entities.len() as u32) as usize;
                let value = r.below(1000);
                let mut e = world.entity_mut(entities[at]);
                match r.below(12) {
                    0 => drop(e.insert(A(value))),
                    1 => drop(e.remove::<B>()),
                    2 => drop(e.insert(B(value))),
                    3 => drop(e.insert(S(value))),
                    4 => drop(e.remove::<S>()),
                    5 => {
                        e.despawn();
                        entities[at] = world.spawn((A(value), C(value))).id();
                    }
                    6 => {
                        if let Some(mut c) = e.get_mut::<C>() {
                            c.0 = value;
                        }
                    }
                    7 => {
                        if let Some(mut s) = e.get_mut::<S>() {
                            s.0 = value;
                        }
                    }
                    8 => {
                        if let Some(mut b) = e.get_mut::<B>() {
                            b.0 = value;
                        }
                    }
                    _ => {
                        if let Some(mut a) = e.get_mut::<A>() {
                            a.0 = value;
                        }
                    }
                }
            }
            // `same` writes some `A`s, for the filters after it to find.
            for (some, all) in [
                same::<Changed<B>>(&mut world, "changed B"),
                same::<Added<B>>(&mut world, "added B"),
                same::<Changed<S>>(&mut world, "changed S"),
                same::<Or<(Changed<S>, Added<C>)>>(&mut world, "changed S or added C"),
                same::<Or<(With<C>, Changed<B>)>>(&mut world, "with C or changed B"),
                same::<(Changed<C>, Without<B>)>(&mut world, "changed C without B"),
                same::<(Or<(Changed<B>, Changed<C>)>, With<A>)>(&mut world, "changed B or C, with A"),
                same::<(Changed<C>, Added<A>)>(&mut world, "changed C and added A"),
                same::<Or<(Changed<A>, Added<B>, (Changed<C>, With<B>))>>(&mut world, "changed A, added B, or changed C with B"),
                same::<Changed<A>>(&mut world, "changed A"),
                same::<With<A>>(&mut world, "with A"),
            ] {
                matched += some;
                reached += all;
                nothing += usize::from(some == 0);
            }
        }
    }
    println!("{matched} matched of {reached}; {nothing} queries found nothing");
    assert!(matched > 100_000 && nothing > 1000, "{matched}, {nothing}");
}

/// A change is found the once, however long ago the rows beside it changed.
#[test]
fn a_single_change_is_found_once() {
    let _alone = alone();
    let mut world = World::new();
    let entities: Vec<Entity> = (0..300).map(|i| world.spawn(A(i)).id()).collect();
    for step in 0..20_u32 {
        world.clear_trackers();
        if step % 3 == 0 {
            world.entity_mut(entities[(step * 13 % 300) as usize]).get_mut::<A>().unwrap().0 = step;
        }
        let mut query = world.query_filtered::<Entity, Changed<A>>();
        let found = [false, true].map(|skip| {
            set_skip_rows(skip);
            query.iter(&world).collect::<Vec<_>>()
        });
        assert_eq!(found[0], found[1]);
        assert_eq!(found[0].len(), usize::from(step % 3 == 0));
    }
}

/// `cargo test --release -p nvf-assets --test changed_rows -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn time_a_look_for_changes() {
    let _alone = alone();
    let mut world = World::new();
    for i in 0..7000 {
        // As many kinds as a town's meshes have.
        let mut e = world.spawn((A(i), B(i)));
        if i % 3 == 0 {
            e.insert(C(i));
        }
        if i % 50 == 0 {
            e.insert(S(i));
        }
    }
    world.clear_trackers();
    let mut one = world.query_filtered::<Entity, Changed<A>>();
    let mut three = world.query_filtered::<Entity, Or<(Changed<A>, Changed<B>, Changed<C>)>>();
    for changed in [0, 7, 700] {
        world.clear_trackers();
        for mut a in world.query::<&mut A>().iter_mut(&mut world).step_by(7000 / changed.max(1)).take(changed) {
            a.0 += 1;
        }
        for skip in [false, true, false, true] {
            set_skip_rows(skip);
            let start = std::time::Instant::now();
            let mut n = 0;
            for _ in 0..1000 {
                n += one.iter(&world).count();
            }
            let a = start.elapsed() / 1000;
            let start = std::time::Instant::now();
            for _ in 0..1000 {
                for e in three.iter(&world) {
                    n += usize::from(e != Entity::PLACEHOLDER);
                }
            }
            println!("{changed} of 7000 changed, skipping {skip}: one filter {a:?}, three {:?} ({n})", start.elapsed() / 1000);
        }
    }
}
