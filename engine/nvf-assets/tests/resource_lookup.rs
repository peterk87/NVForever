//! The vendored `bevy_ecs` finds a resource that is the only one of its kind without a look at
//! the entity table (engine/vendor/README.md, `ComponentSparseSet::only`): the same value and
//! the same ticks as the way through its entity gives.

use bevy::ecs::component::ComponentId;
use bevy::prelude::*;

#[derive(Resource)]
struct R(u32);
/// Read by address: a resource that owns memory shows a stale row.
#[derive(Resource)]
struct Text(String);
#[derive(Component, Clone)]
#[component(storage = "SparseSet")]
struct Sparse;

/// A resource read directly and through its entity.
fn same<T: Resource>(world: &World, id: ComponentId, what: &str) -> bool {
    let direct = world.get_resource_ref::<T>().map(|r| {
        (std::ptr::from_ref(&*r) as usize, r.added(), r.last_changed(), r.is_changed())
    });
    let through = world.resource_entities().get(id).and_then(|e| world.get_entity(e).ok()).and_then(|e| {
        let r = e.get_ref::<T>()?;
        Some((std::ptr::from_ref(&*r) as usize, r.added(), r.last_changed(), r.is_changed()))
    });
    assert_eq!(direct, through, "{what}");
    assert_eq!(world.contains_resource::<T>(), direct.is_some(), "{what}");
    direct.is_some()
}

#[test]
fn a_resource_is_the_one_its_entity_has() {
    for seed in 0..60_u64 {
        let mut state = seed;
        // SplitMix64.
        let mut below = |n: u64| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) % n
        };
        let mut world = World::new();
        // Case 8 is an error, and goes on.
        world.insert_resource(bevy::ecs::error::FallbackErrorHandler(bevy::ecs::error::ignore));
        let (r, text) = (world.register_component::<R>(), world.register_component::<Text>());
        let mut expected: Option<u32> = None;
        let mut expected_text: Option<String> = None;
        let mut others: Vec<Entity> = Vec::new();
        let (mut there, mut gone) = (0, 0);
        for step in 0..400 {
            let value = below(1000) as u32;
            let what = below(12);
            match what {
                0 | 1 => {
                    world.insert_resource(R(value));
                    expected = Some(value);
                }
                2 => {
                    world.insert_resource(Text(format!("text {value}")));
                    expected_text = Some(format!("text {value}"));
                }
                3 => assert_eq!(world.remove_resource::<R>().map(|r| r.0), expected.take()),
                4 => assert_eq!(world.remove_resource::<Text>().map(|t| t.0), expected_text.take()),
                5 => {
                    if let Some(mut r) = world.get_resource_mut::<R>() {
                        r.0 = value;
                        expected = Some(value);
                    }
                }
                // Out and back in, as `World::resource_scope` does it.
                6 if expected.is_some() => world.resource_scope(|world, mut r: Mut<R>| {
                    assert!(world.get_resource::<R>().is_none());
                    r.0 += 1;
                    expected = Some(r.0);
                }),
                // A second one: the hooks take it away again. Between its insert and that, two
                // are in the set.
                7 => {
                    let had = expected.is_some() || world.resource_entities().get(r).is_some();
                    let e = world.spawn(R(value)).id();
                    if !had {
                        expected = Some(value);
                    }
                    if world.resource_entities().get(r) != Some(e) {
                        assert!(world.get::<R>(e).is_none());
                        others.push(e);
                    }
                }
                // Its entity goes, which nobody should do, and its index is used again.
                8 => {
                    if let Some(e) = world.resource_entities().get(r) {
                        world.despawn(e);
                        expected = None;
                        others.extend((0..3).map(|_| world.spawn(Sparse).id()));
                    }
                }
                9 => world.clear_trackers(),
                10 => {
                    if let Some(e) = others.pop() {
                        world.despawn(e);
                    }
                }
                _ => {}
            }
            let what = format!("seed {seed}, step {step}, after {what}");
            for found in [same::<R>(&world, r, &what), same::<Text>(&world, text, &what)] {
                there += usize::from(found);
                gone += usize::from(!found);
            }
            assert_eq!(world.get_resource::<R>().map(|r| r.0), expected, "{what}");
            assert_eq!(world.get_resource::<Text>().map(|t| t.0.clone()), expected_text, "{what}");
        }
        assert!(there > 100 && gone > 100, "{there}, {gone}");
        world.clear_entities();
        assert!(!same::<R>(&world, r, "cleared") && !same::<Text>(&world, text, "cleared"));
    }
}
