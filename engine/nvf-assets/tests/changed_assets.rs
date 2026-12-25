//! The vendored `bevy_asset`'s `AssetChanged` answers for a stretch of rows at once while no
//! asset of the kind has changed (engine/vendor/README.md): the same entities as without, in
//! the same order, and as many as there should be.

use bevy::asset::{AsAssetId, AssetEventSystems, AssetPlugin};
use bevy::ecs::query::set_skip_rows;
use bevy::prelude::*;

#[derive(Asset, TypePath)]
struct Thing(u32);

#[derive(Component)]
struct Holds(Handle<Thing>);

impl AsAssetId for Holds {
    type Asset = Thing;
    fn as_asset_id(&self) -> AssetId<Thing> {
        self.0.id()
    }
}

#[derive(Component)]
struct Other(u32);

#[derive(Resource, Default)]
struct Found {
    /// What the last frame's queries found: the asset, or the handle or the asset.
    asset: Vec<Entity>,
    either: Vec<Entity>,
    /// Or the asset, or something that has nothing to do with it.
    or_other: Vec<Entity>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn look(
    asset: Query<Entity, AssetChanged<Holds>>,
    either: Query<Entity, Or<(Changed<Holds>, AssetChanged<Holds>)>>,
    or_other: Query<Entity, Or<(AssetChanged<Holds>, Changed<Other>)>>,
    mut found: ResMut<Found>,
) {
    let [without, with] = [false, true].map(|skip| {
        set_skip_rows(skip);
        let mut folded = Vec::new();
        either.iter().for_each(|e| folded.push(e));
        assert_eq!(folded, either.iter().collect::<Vec<_>>());
        (asset.iter().collect::<Vec<_>>(), folded, or_other.iter().collect::<Vec<_>>())
    });
    assert_eq!(without, with);
    (found.asset, found.either, found.or_other) = with;
}

#[test]
fn changed_assets_are_found_in_stretches_too() {
    let mut app = App::new();
    app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()));
    app.init_asset::<Thing>().init_resource::<Found>();
    app.add_systems(PostUpdate, look.after(AssetEventSystems));
    let things: Vec<Handle<Thing>> =
        (0..25).map(|i| app.world_mut().resource_mut::<Assets<Thing>>().add(Thing(i))).collect();
    let mut holds: Vec<(Entity, usize)> = (0..500)
        .map(|i| {
            let mut e = app.world_mut().spawn(Holds(things[i % 20].clone()));
            if i % 3 == 0 {
                e.insert(Other(0));
            }
            (e.id(), i % 20)
        })
        .collect();
    app.update();
    assert_eq!(app.world().resource::<Found>().either.len(), 500, "all of them are new");

    for step in 0..60_usize {
        // Most frames nothing changes; in the others an asset, a handle, something else, or all.
        let thing = (step % 4 == 1).then_some(step % 25);
        let swapped = (step % 6 == 1).then_some(step * 7 % 500);
        let other = (step % 5 == 1).then_some(step * 3 % 500 / 3 * 3);
        if let Some(t) = thing {
            app.world_mut().resource_mut::<Assets<Thing>>().get_mut(&things[t]).unwrap().0 += 1;
        }
        if let Some(i) = swapped {
            let to = step % 20;
            app.world_mut().entity_mut(holds[i].0).get_mut::<Holds>().unwrap().0 = things[to].clone();
            holds[i].1 = to;
        }
        if let Some(i) = other {
            app.world_mut().entity_mut(holds[i].0).get_mut::<Other>().unwrap().0 += 1;
        }
        app.update();
        let sorted = |mut all: Vec<Entity>| {
            all.sort();
            all
        };
        let expected = |also: Option<usize>| {
            let of_thing = |(i, &(e, t)): (usize, &(Entity, usize))| (Some(t) == thing || Some(i) == also).then_some(e);
            sorted(holds.iter().enumerate().filter_map(of_thing).collect())
        };
        let found = std::mem::take(&mut *app.world_mut().resource_mut::<Found>());
        assert_eq!(sorted(found.asset), expected(None), "step {step}, the asset");
        assert_eq!(sorted(found.either), expected(swapped), "step {step}, the handle or the asset");
        assert_eq!(sorted(found.or_other), expected(other), "step {step}, the asset or the other");
    }
}
