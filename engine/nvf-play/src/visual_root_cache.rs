//! Shared reference-to-visual index for activation and drawn NIF roots [design].

use crate::RefVisual;
use bevy::ecs::{entity::EntityHashMap, lifecycle::HookContext, world::DeferredWorld};
use bevy::prelude::*;
use bevy::platform::collections::HashMap;

/// Every entity marked with a reference, including draw-only copies, lights and
/// children. NIF consumers select roots from the live hierarchy and filters.
#[derive(Resource, Default)]
pub struct VisualRootCache {
    by_ref: HashMap<u32, Vec<Entity>>,
    by_entity: EntityHashMap<u32>,
    /// Counts the references gaining their first entity or losing their last.
    refs_revision: u64,
}

impl VisualRootCache {
    pub fn entities(&self, reference: u32) -> &[Entity] {
        self.by_ref.get(&reference).map_or(&[], Vec::as_slice)
    }

    /// The references with an entity, in no order.
    pub fn references(&self) -> impl Iterator<Item = u32> + '_ {
        self.by_ref.keys().copied()
    }

    /// Changes whenever [Self::references] would give other references.
    pub fn refs_revision(&self) -> u64 {
        self.refs_revision
    }

    fn record(&mut self, entity: Entity, reference: u32) {
        if self.by_entity.get(&entity) == Some(&reference) {
            return;
        }
        self.remove(entity);
        self.by_entity.insert(entity, reference);
        let entities = self.by_ref.entry(reference).or_default();
        if entities.is_empty() {
            self.refs_revision += 1;
        }
        entities.push(entity);
    }

    fn remove(&mut self, entity: Entity) {
        if let Some(reference) = self.by_entity.remove(&entity) {
            let entities = self.by_ref.get_mut(&reference).expect("indexed reference");
            entities.retain(|&candidate| candidate != entity);
            if entities.is_empty() {
                self.refs_revision += 1;
                self.by_ref.remove(&reference);
            }
        }
    }
}

/// The insert hook borrows the cache mutably for *every* RefVisual, even
/// when the same entity regains the same reference. The resource change
/// tick and Added<RefVisual> use the calling system's last run. Removals
/// can cause an extra scan. Standalone users without a cache always scan.
pub(crate) fn may_have_additions(cache: Option<&Res<VisualRootCache>>) -> bool {
    cache.is_none_or(|cache| cache.is_changed())
}

/// Activation and the NIF mirror can install this independently. Seed entities
/// that already exist once, then track immutable `RefVisual` inserts and removals.
pub fn install(app: &mut App) {
    if app.world().contains_resource::<VisualRootCache>() {
        return;
    }
    let world = app.world_mut();
    let mut cache = VisualRootCache::default();
    for (entity, visual) in world.query::<(Entity, &RefVisual)>().iter(world) {
        cache.record(entity, visual.0);
    }
    app.insert_resource(cache).add_systems(Last, prune_removed);
}

pub(crate) fn ref_visual_inserted(mut world: DeferredWorld, ctx: HookContext) {
    let reference = world.get::<RefVisual>(ctx.entity).expect("inserted reference").0;
    if let Some(mut cache) = world.get_resource_mut::<VisualRootCache>() {
        cache.record(ctx.entity, reference);
    }
    crate::hitvol::ref_visual_inserted(world, ctx);
}

fn prune_removed(
    mut removed: RemovedComponents<RefVisual>,
    live: Query<(), With<RefVisual>>,
    mut cache: ResMut<VisualRootCache>,
) {
    for entity in removed.read() {
        // Removing and reinserting in one frame already recorded the new reference.
        if !live.contains(entity) {
            cache.remove(entity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_skip_added_scans_when_the_insert_hook_was_quiet() {
        #[derive(Resource, Default)]
        struct Checks(Vec<(bool, usize)>);
        fn check(cache: Option<Res<VisualRootCache>>, added: Query<(), Added<RefVisual>>, mut out: ResMut<Checks>) {
            let scan = may_have_additions(cache.as_ref());
            let count = added.iter().count();
            assert!(scan || count == 0);
            out.0.push((scan, count));
        }

        let mut app = App::new();
        app.init_resource::<Checks>().add_systems(Update, check);
        app.update(); // no cache
        let root = app.world_mut().spawn(RefVisual(7)).id();
        install(&mut app);
        app.update();
        app.update();
        app.world_mut().spawn(RefVisual(7));
        app.update(); // another visual for the same reference
        app.world_mut().entity_mut(root).remove::<RefVisual>().insert(RefVisual(7));
        app.update(); // same entity and reference, before pruning
        app.world_mut().entity_mut(root).insert(RefVisual(8));
        app.update(); // replacement is not an addition
        app.update();
        assert_eq!(app.world().resource::<Checks>().0,
            [(true, 0), (true, 1), (false, 0), (true, 1), (true, 1), (true, 0), (false, 0)]);
    }

    #[test]
    fn despawn_prunes_both_directions_in_the_same_update_without_a_ref_change() {
        let mut app = App::new();
        let world = app.world_mut();
        let root = world.spawn(RefVisual(1)).id();
        let keep = world.spawn(RefVisual(1)).id();
        install(&mut app);

        let world = app.world_mut();
        let last = world.spawn(RefVisual(2)).id();
        let replaced = world.spawn(RefVisual(3)).id();
        assert_eq!(world.resource::<VisualRootCache>().entities(1), &[root, keep]);
        world.despawn(root);
        world.despawn(last);
        world.entity_mut(replaced).remove::<RefVisual>().insert(RefVisual(4));
        app.update();

        let cache = app.world().resource::<VisualRootCache>();
        assert_eq!(cache.entities(1), &[keep]);
        assert!(!cache.by_ref.contains_key(&2));
        assert!(!cache.by_entity.contains_key(&root));
        assert!(!cache.by_entity.contains_key(&last));
        assert!(cache.entities(3).is_empty());
        assert_eq!(cache.entities(4), &[replaced]);
        let mut refs: Vec<u32> = cache.references().collect();
        refs.sort_unstable();
        assert_eq!(refs, [1, 4]);
        // 1, 2, 3 and 4 came; 2 and 3 went.
        assert_eq!(cache.refs_revision(), 6);
    }
}
