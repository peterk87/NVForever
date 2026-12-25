//! NVForever, kinds that nobody touched (engine/vendor/README.md): whether anything was written
//! that a group of systems looks for, asked once for all of them.
//!
//! A game has the same systems over and over, once for each kind of material and asset. Every
//! one of them asks its queries and readers in each frame, and for most kinds the answer is "no"
//! in most frames. That is a run of a system each time, with code of its own that no cache holds.
//! A [`NvfWatch`] in a run condition of the group's set asks once. Its code is the same for every
//! kind, and which component or resource it is for is only a number.
//!
//! It says "yes" too often rather than too seldom: also for a change that the systems made
//! themselves, once more in the frame after it.

use alloc::vec::Vec;

use crate::{
    archetype::ArchetypeGeneration, change_detection::Tick, component::ComponentId,
    message::Messages, lifecycle::RemovedComponentEntity, storage::TableId,
    world::{World, WorldId},
};

/// Notices writes to a world between two looks at it.
pub struct NvfWatch {
    /// Entities with this component are the ones that matter.
    with: Option<ComponentId>,
    /// Those of their components that do.
    written: Vec<ComponentId>,
    /// Components whose removal matters, from any entity, and how many removals there were.
    removed: Vec<(ComponentId, usize)>,
    /// Resources whose change matters. The messages of a kind are one.
    resources: Vec<ComponentId>,
    /// The tables that have `with`, up to this archetype.
    tables: Vec<TableId>,
    archetypes: ArchetypeGeneration,
    /// One of them has a component of `written` whose changes no tick tells: not in a table, or
    /// without a summary tick. The answer is always yes then.
    unknown: bool,
    last: Option<Tick>,
    world: Option<WorldId>,
}

impl Default for NvfWatch {
    fn default() -> Self {
        Self {
            with: None,
            written: Vec::new(),
            removed: Vec::new(),
            resources: Vec::new(),
            tables: Vec::new(),
            archetypes: ArchetypeGeneration::initial(),
            unknown: false,
            last: None,
            world: None,
        }
    }
}

impl NvfWatch {
    /// Watches these components of all entities that have `with`: whether one was added or
    /// changed.
    pub fn written(with: ComponentId, components: impl IntoIterator<Item = ComponentId>) -> Self {
        Self {
            with: Some(with),
            written: components.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Whether an entity lost this component, despawned ones included.
    pub fn removed(mut self, component: ComponentId) -> Self {
        self.removed.push((component, 0));
        self
    }

    /// Whether this resource was inserted or changed.
    pub fn resource(mut self, resource: ComponentId) -> Self {
        self.resources.push(resource);
        self
    }

    /// The next look says yes. For one that is not made for a while.
    pub fn forget(&mut self) {
        self.last = None;
    }

    /// Whether anything that is watched was written since the last look. The first one at a
    /// world says yes.
    pub fn look(&mut self, world: &World) -> bool {
        if self.world != Some(world.id()) {
            // What is known is about the tables of another.
            self.world = Some(world.id());
            self.tables.clear();
            self.archetypes = ArchetypeGeneration::initial();
            self.unknown = false;
            self.last = None;
        }
        // As a system that starts now: what is written from here on is newer.
        let now = world.as_unsafe_world_cell_readonly().increment_change_tick();
        let last = self.last.replace(now);

        let mut any = last.is_none();
        for (component, seen) in &mut self.removed {
            let messages = world.removed_components().get(*component);
            let count = messages.map_or(0, |m: &Messages<RemovedComponentEntity>| m.message_count);
            any |= core::mem::replace(seen, count) != count;
        }
        let Some(last) = last.filter(|_| !any) else {
            return true;
        };
        self.resources.iter().any(|&resource| {
            world
                .get_resource_change_ticks_by_id(resource)
                .is_some_and(|ticks| ticks.is_changed(last, now))
        }) || self.any_written(world, last, now)
    }

    fn any_written(&mut self, world: &World, last: Tick, now: Tick) -> bool {
        let Some(with) = self.with else {
            return false;
        };
        let archetypes = world.archetypes();
        if self.archetypes != archetypes.generation() {
            let before = core::mem::replace(&mut self.archetypes, archetypes.generation());
            for archetype in &archetypes[before..] {
                let table = archetype.table_id();
                if !archetype.contains(with) {
                    continue;
                }
                self.unknown |= self.written.iter().any(|&component| {
                    let table = &world.storages().tables[table];
                    archetype.contains(component) && table.get_summary_tick(component).is_none()
                });
                if !self.tables.contains(&table) {
                    self.tables.push(table);
                }
            }
        }
        if self.unknown {
            return true;
        }
        let tables = &world.storages().tables;
        self.tables.iter().any(|&id| {
            // SAFETY: The table is one of an archetype of this world.
            let newest = unsafe { tables.newest_tick(id) };
            if !newest.may_be_newer_than(last, now) {
                return false;
            }
            let table = &tables[id];
            table.entity_count() != 0
                && self.written.iter().any(|&component| {
                    table
                        .get_summary_tick(component)
                        .is_some_and(|tick| tick.get().may_be_newer_than(last, now))
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        change_detection::{DetectChangesMut, CHECK_TICK_THRESHOLD, MAX_CHANGE_AGE},
        prelude::*,
    };
    use alloc::vec;

    #[derive(Component)]
    struct Kind;
    #[derive(Component)]
    struct Mesh(u32);
    #[derive(Component)]
    struct Other(u32);
    #[derive(Message)]
    struct News;

    fn world() -> (World, NvfWatch) {
        let mut world = World::new();
        world.init_resource::<Messages<News>>();
        let kind = world.register_component::<Kind>();
        let mesh = world.register_component::<Mesh>();
        let news = world.register_component::<Messages<News>>();
        let watch = NvfWatch::written(kind, [kind, mesh]).removed(kind).resource(news);
        (world, watch)
    }

    #[test]
    fn it_sees_what_it_is_for_and_only_once() {
        let (mut world, mut watch) = world();
        assert!(watch.look(&world), "the first look");
        assert!(!watch.look(&world));

        let mine = world.spawn((Kind, Mesh(1), Other(1))).id();
        assert!(watch.look(&world));
        assert!(!watch.look(&world));
        let theirs = world.spawn((Mesh(1), Other(1))).id();
        assert!(!watch.look(&world), "not one of the kind");

        world.get_mut::<Mesh>(theirs).unwrap().0 = 2;
        world.get_mut::<Other>(mine).unwrap().0 = 2;
        assert!(!watch.look(&world), "not a component that matters");
        world.get_mut::<Mesh>(mine).unwrap().0 = 2;
        assert!(watch.look(&world));
        assert!(!watch.look(&world));

        // Into a table that is new, with ticks that are old: nothing was written for it.
        world.entity_mut(mine).remove::<Other>();
        assert!(!watch.look(&world));
        world.entity_mut(mine).remove::<Mesh>();
        assert!(!watch.look(&world));
        world.entity_mut(mine).insert(Mesh(3));
        assert!(watch.look(&world));
        world.entity_mut(mine).remove::<Kind>();
        assert!(watch.look(&world));
        assert!(!watch.look(&world));
        world.entity_mut(theirs).insert(Kind);
        assert!(watch.look(&world));
        world.despawn(theirs);
        assert!(watch.look(&world));
        assert!(!watch.look(&world));

        world.write_message(News);
        assert!(watch.look(&world));
        assert!(!watch.look(&world));
    }

    /// Every write that a system could see is seen by the look before it, whenever the look is.
    #[test]
    fn it_never_misses_what_a_system_sees() {
        let (mut world, mut watch) = world();
        let some: Vec<Entity> = (0..20)
            .map(|i| match i % 3 {
                0 => world.spawn((Kind, Mesh(i))).id(),
                1 => world.spawn((Kind, Mesh(i), Other(i))).id(),
                _ => world.spawn((Mesh(i), Other(i))).id(),
            })
            .collect();
        #[derive(Resource, Default)]
        struct Seen(usize);
        world.init_resource::<Seen>();
        let mut schedule = Schedule::default();
        schedule.add_systems(
            |changed: Query<(), (With<Kind>, Or<(Changed<Mesh>, Changed<Kind>)>)>,
             mut gone: RemovedComponents<Kind>,
             mut news: MessageReader<News>,
             mut seen: ResMut<Seen>| {
                seen.0 = changed.iter().count() + gone.read().count() + news.read().count();
            },
        );
        let (mut yes, mut no) = (0, 0);
        // A small generator of its own; the numbers only have to jump around.
        let mut state = 7u32;
        let mut next = |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % below
        };
        for _ in 0..3000 {
            let e = some[next(20) as usize];
            match next(12) {
                0 => world.get_mut::<Mesh>(e).into_iter().for_each(|mut m| m.0 += 1),
                1 => world.get_mut::<Other>(e).into_iter().for_each(|mut m| m.0 += 1),
                2 => drop(world.entity_mut(e).remove::<Kind>()),
                3 => drop(world.entity_mut(e).insert(Kind)),
                4 => drop(world.entity_mut(e).remove::<Other>()),
                5 => drop(world.entity_mut(e).insert(Other(1))),
                6 => drop(world.write_message(News)),
                7 => {
                    let tick = world.change_tick.get_mut();
                    *tick = tick.wrapping_add(next(3) * CHECK_TICK_THRESHOLD / 2);
                    world.check_change_ticks();
                }
                _ => {}
            }
            let look = watch.look(&world);
            schedule.run(&mut world);
            let seen = world.resource::<Seen>().0;
            assert!(look || seen == 0, "missed {seen}");
            *if look { &mut yes } else { &mut no } += 1;
        }
        assert!(yes > 500 && no > 500, "{yes} {no}");
    }

    /// A pause of any length.
    #[test]
    fn it_can_be_told_to_forget() {
        let (mut world, mut watch) = world();
        let e = world.spawn((Kind, Mesh(1))).id();
        assert!(watch.look(&world));
        world.get_mut::<Mesh>(e).unwrap().set_changed();
        watch.forget();
        *world.change_tick.get_mut() = world.change_tick.get_mut().wrapping_add(MAX_CHANGE_AGE);
        assert!(watch.look(&world));
        assert_eq!(watch.tables, vec![]);
        assert!(!watch.look(&world));
        assert_eq!(watch.tables.len(), 1);
    }

    /// What it knows of one world is nothing in another.
    #[test]
    fn every_world_is_a_new_one() {
        #[derive(Component)]
        #[component(storage = "SparseSet")]
        struct Extra<const N: usize>;
        let (mut world, mut watch) = world();
        world.spawn(Kind);
        assert!(watch.look(&world));
        assert!(!watch.look(&world));
        assert_eq!(watch.tables.len(), 1);
        // As many archetypes, and hardly a table. The numbers of the components are for
        // something else here.
        let mut other = World::new();
        other.spawn(Extra::<1>);
        other.spawn(Extra::<2>);
        other.spawn((Extra::<1>, Extra::<2>));
        assert!(watch.look(&other));
        watch.look(&other);
        assert!(watch.look(&world));
        assert!(!watch.look(&world));
        assert_eq!(watch.tables.len(), 1);
    }

    /// Of a component without a tick for its column nobody knows when it was written.
    #[test]
    fn it_says_yes_when_it_cannot_know() {
        #[derive(Component)]
        #[component(storage = "SparseSet")]
        struct Sparse;
        let mut world = World::new();
        let kind = world.register_component::<Kind>();
        let sparse = world.register_component::<Sparse>();
        let mut watch = NvfWatch::written(kind, [sparse]);
        world.spawn(Kind);
        assert!(watch.look(&world));
        assert!(!watch.look(&world));
        world.spawn((Kind, Sparse));
        assert!(watch.look(&world));
        assert!(watch.look(&world));
    }
}
