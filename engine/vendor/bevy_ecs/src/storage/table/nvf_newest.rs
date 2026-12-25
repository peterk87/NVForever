//! NVForever, tables nobody wrote (engine/vendor/README.md): the tick of the newest change in
//! each table, side by side for all tables.
//!
//! A query that only wants changed rows leaves a table when the column it asks for has been
//! still (query/nvf_skip.rs). To learn that it looks up its columns in each table that it
//! matches, which are hundreds, and a frame has hundreds of such queries. Most tables were not
//! written at all since a system last ran. With one tick for each table that is known without a
//! look at the table.
//!
//! The tick of a table is never older than that of any of its columns: a column that gets a
//! newer one hands it on ([`AtomicTick`]), which is once for each column that a system writes.
//!
//! [`AtomicTick`]: crate::change_detection::AtomicTick

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use bevy_platform::sync::Arc;

use super::TableId;
use crate::{
    change_detection::{CheckChangeTicks, Tick},
    query::DebugCheckedUnwrap,
};

/// So many tables have their ticks in one piece of memory, which stays where it is.
const TOGETHER: usize = 256;

#[repr(align(64))]
struct Ticks([AtomicU32; TOGETHER]);

/// Where the tick of one table is, for its columns.
#[derive(Clone)]
pub(crate) struct NewestTick {
    ticks: Arc<Ticks>,
    at: u8,
}

impl NewestTick {
    #[inline]
    pub(crate) fn cell(&self) -> &AtomicU32 {
        &self.ticks.0[usize::from(self.at)]
    }
}

/// The ticks of all tables, by [`TableId`].
#[derive(Default)]
pub(super) struct NewestTicks {
    ticks: Vec<Arc<Ticks>>,
    /// When the ticks were checked last. A new table begins with this one: it is older than all
    /// that will be written there, and not so old that it would seem to be ahead of them.
    checked: Tick,
}

impl NewestTicks {
    /// The place for the tick of the table with this number. They come one after another.
    pub(super) fn place(&mut self, table: usize) -> NewestTick {
        while self.ticks.len() <= table / TOGETHER {
            let ticks = Ticks([const { AtomicU32::new(0) }; TOGETHER]);
            self.ticks.push(Arc::new(ticks));
        }
        let place = NewestTick {
            ticks: self.ticks[table / TOGETHER].clone(),
            at: (table % TOGETHER) as u8,
        };
        place.cell().store(self.checked.get(), Relaxed);
        place
    }

    /// # Safety
    ///
    /// The table must have a place.
    #[inline]
    pub(super) unsafe fn get(&self, table: TableId) -> Tick {
        let table = table.as_usize();
        // SAFETY: The caller ensures that this piece is there.
        let ticks = unsafe { self.ticks.get(table / TOGETHER).debug_checked_unwrap() };
        Tick::new(ticks.0[table % TOGETHER].load(Relaxed))
    }

    /// As [`Tick::check_tick`]. The columns see to theirs themselves.
    pub(super) fn check_change_ticks(&mut self, check: CheckChangeTicks) {
        self.checked = check.present_tick();
        for cell in self.ticks.iter().flat_map(|ticks| &ticks.0) {
            let mut tick = Tick::new(cell.load(Relaxed));
            if tick.check_tick(check) {
                cell.store(tick.get(), Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        change_detection::{DetectChangesMut, Tick, CHECK_TICK_THRESHOLD},
        prelude::*,
    };
    use alloc::vec::Vec;

    #[derive(Component)]
    struct A(u32);
    #[derive(Component)]
    struct B(u32);
    #[derive(Component)]
    struct C;

    /// No component of any table has a newer tick than its table.
    fn holds(world: &World) {
        let now = world.read_change_tick();
        let age = |tick: Tick| now.relative_to(tick).get();
        let tables = &world.storages().tables;
        let mut rows = 0;
        for (n, table) in tables.iter().enumerate() {
            // SAFETY: There is a table with this number.
            let newest = unsafe { tables.newest_tick(super::TableId::from_usize(n)) };
            for column in table.iter_columns() {
                let len = table.entity_count() as usize;
                // SAFETY: That is the length of every column.
                let ticks = unsafe { [column.get_added_ticks_slice(len), column.get_changed_ticks_slice(len)] };
                for tick in ticks.into_iter().flatten() {
                    // SAFETY: Nobody writes the world.
                    let tick = unsafe { *tick.get() };
                    assert!(age(newest) <= age(tick), "table {n}: {newest:?}, a row {tick:?}, now {now:?}");
                    rows += 1;
                }
                let summary = column.get_summary_tick().unwrap().get();
                assert!(len == 0 || age(newest) <= age(summary), "table {n}: {newest:?}, a column {summary:?}");
            }
        }
        assert!(rows > 0);
    }

    /// Lets this many ticks go by, as a long game does.
    fn wait(world: &mut World, ticks: u32) {
        let tick = world.change_tick.get_mut();
        *tick = tick.wrapping_add(ticks);
        world.check_change_ticks();
        world.clear_trackers();
    }

    #[test]
    fn a_table_is_as_new_as_its_newest_row() {
        for step in [1, 1000, CHECK_TICK_THRESHOLD / 3, CHECK_TICK_THRESHOLD + 7] {
            let mut world = World::new();
            let some: Vec<Entity> = (0..40).map(|i| world.spawn((A(i), B(i))).id()).collect();
            wait(&mut world, 1);
            let more: Vec<Entity> = (0..10).map(|i| world.spawn((B(i), C)).id()).collect();
            for (round, pair) in some.chunks(2).enumerate() {
                wait(&mut world, step);
                holds(&world);
                world.get_mut::<A>(pair[0]).unwrap().0 += 1;
                holds(&world);
                // A row whose ticks are old goes to a table that was written just now, and one
                // that was written just now to a table of old ones.
                world.entity_mut(more[round % 10]).insert(A(1));
                world.entity_mut(pair[1]).insert(C);
                holds(&world);
                world.entity_mut(more[round % 10]).remove::<C>();
                holds(&world);
                world.entity_mut(more[round % 10]).remove::<A>().insert(C);
                holds(&world);
                let long_ago = Tick::new(world.read_change_tick().get().wrapping_sub(step));
                world.get_mut::<B>(pair[0]).unwrap().set_last_changed(long_ago);
                holds(&world);
                world.entity_mut(pair[1]).despawn();
                holds(&world);
            }
        }
    }

    /// The change that a table is looked at for is not forgotten when a row with older ticks
    /// comes in.
    #[test]
    fn an_old_row_does_not_hide_a_change() {
        let mut world = World::new();
        let changed = world.spawn((A(1), B(1))).id();
        // Its `B` is newer than the other's.
        wait(&mut world, 1);
        let old = world.spawn((A(0), B(0), C)).id();
        wait(&mut world, CHECK_TICK_THRESHOLD + 7);
        world.get_mut::<A>(changed).unwrap().0 = 5;
        world.entity_mut(old).remove::<C>();
        let mut query = world.query_filtered::<Entity, Changed<A>>();
        assert_eq!(query.iter(&world).collect::<Vec<_>>(), [changed]);
        world.clear_trackers();
        assert_eq!(query.iter(&world).count(), 0);
    }

    /// More tables than there is room for in one piece.
    #[test]
    fn many_tables() {
        #[derive(Component)]
        struct Kind<const N: usize>;
        fn give<const N: usize>(world: &mut World, kind: usize, e: Entity) {
            if kind & (1 << N) != 0 {
                world.entity_mut(e).insert(Kind::<N>);
            }
        }
        let mut world = World::new();
        let entities: Vec<Entity> = (0..1024)
            .map(|kind| {
                let e = world.spawn(A(0)).id();
                give::<0>(&mut world, kind, e);
                give::<1>(&mut world, kind, e);
                give::<2>(&mut world, kind, e);
                give::<3>(&mut world, kind, e);
                give::<4>(&mut world, kind, e);
                give::<5>(&mut world, kind, e);
                give::<6>(&mut world, kind, e);
                give::<7>(&mut world, kind, e);
                give::<8>(&mut world, kind, e);
                give::<9>(&mut world, kind, e);
                e
            })
            .collect();
        assert!(world.storages().tables.len() >= 1024);
        let mut query = world.query_filtered::<Entity, Or<(Changed<A>, Added<Kind<3>>)>>();
        for e in entities.into_iter().step_by(37) {
            world.clear_trackers();
            holds(&world);
            assert_eq!(query.iter(&world).count(), 0);
            world.get_mut::<A>(e).unwrap().0 = 1;
            assert_eq!(query.iter(&world).collect::<Vec<_>>(), [e]);
            holds(&world);
        }
    }

    /// Another system may begin later and write something else in the same table before this one
    /// gets to it.
    #[test]
    fn a_later_write_beside_it_does_not_hide_a_change() {
        let mut world = World::new();
        let e = world.spawn((A(1), B(1))).id();
        let mut changed = world.query_filtered::<Entity, Changed<A>>();
        let mut added = world.query_filtered::<Entity, Or<(Added<C>, Changed<A>)>>();
        wait(&mut world, 10);
        let last_run = world.read_change_tick();
        wait(&mut world, 1);
        world.get_mut::<A>(e).unwrap().0 = 2;
        wait(&mut world, 1);
        let this_run = world.read_change_tick();
        wait(&mut world, 1);
        world.get_mut::<B>(e).unwrap().0 = 2;
        let cell = world.as_unsafe_world_cell_readonly();
        // SAFETY: Both only read.
        unsafe {
            let found = changed.query_unchecked_with_ticks(cell, last_run, this_run);
            assert_eq!(found.iter().collect::<Vec<_>>(), [e]);
            let found = added.query_unchecked_with_ticks(cell, last_run, this_run);
            assert_eq!(found.iter().collect::<Vec<_>>(), [e]);
            let found = changed.query_unchecked_with_ticks(cell, this_run, this_run);
            assert_eq!(found.iter().count(), 0);
        }
    }

    /// Ticks that are given out as a slice can be written by hand.
    #[test]
    fn ticks_written_by_hand_are_seen() {
        for which in 0..2 {
            let mut world = World::new();
            let e = world.spawn(A(1)).id();
            let mut all = world.query::<&mut A>();
            let mut changed = world.query_filtered::<Entity, Changed<A>>();
            let mut added = world.query_filtered::<Entity, Added<A>>();
            world.clear_trackers();
            for mut table in all.contiguous_iter_mut(&mut world).unwrap() {
                let now = table.this_run_tick();
                if which == 0 {
                    table.changed_ticks_slice_mut()[0] = now;
                } else {
                    table.added_ticks_slice_mut()[0] = now;
                }
            }
            holds(&world);
            assert_eq!(changed.iter(&world).collect::<Vec<_>>(), if which == 0 { [e].to_vec() } else { [].to_vec() });
            assert_eq!(added.iter(&world).collect::<Vec<_>>(), if which == 1 { [e].to_vec() } else { [].to_vec() });
        }
    }

    /// Ticks wrap around, and one of them is 0.
    #[test]
    fn a_table_that_begins_at_any_tick() {
        let day = CHECK_TICK_THRESHOLD;
        for at in [0, 1, u32::MAX, u32::MAX - 1, u32::MAX - day + 1, u32::MAX - day, day] {
            let mut world = World::new();
            let mut added = world.query_filtered::<Entity, Added<A>>();
            // There by steps, as a game gets there.
            while world.read_change_tick().get() != at {
                let tick = world.change_tick.get_mut();
                *tick = tick.wrapping_add(at.wrapping_sub(*tick).min(day));
                world.check_change_ticks();
            }
            let last_run = Tick::new(at.wrapping_sub(1));
            // A table of its own.
            let e = world.spawn(A(1)).id();
            holds(&world);
            wait(&mut world, 1);
            let this_run = world.read_change_tick();
            let cell = world.as_unsafe_world_cell_readonly();
            // SAFETY: It only reads.
            let found = unsafe { added.query_unchecked_with_ticks(cell, last_run, this_run) };
            assert_eq!(found.iter().collect::<Vec<_>>(), [e], "{at}");
        }
    }
}
