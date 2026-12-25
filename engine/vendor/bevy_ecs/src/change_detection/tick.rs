use bevy_ecs_macros::Event;
#[cfg(feature = "bevy_reflect")]
use bevy_reflect::Reflect;
use core::{
    cell::UnsafeCell,
    fmt::{self, Debug, Formatter},
    panic::Location,
    sync::atomic::{AtomicU32, Ordering},
};

use crate::{
    change_detection::{MaybeLocation, CHECK_TICK_THRESHOLD, MAX_CHANGE_AGE},
    storage::NewestTick,
};

/// A value that tracks when a system ran relative to other systems.
/// This is used to power change detection.
///
/// *Note* that a system that hasn't been run yet has a `Tick` of 0.
#[derive(Copy, Clone, Default, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(
    feature = "bevy_reflect",
    derive(Reflect),
    reflect(Debug, Hash, PartialEq, Clone)
)]
pub struct Tick {
    tick: u32,
}

impl Tick {
    /// The maximum relative age for a change tick.
    /// The value of this is equal to [`MAX_CHANGE_AGE`].
    ///
    /// Since change detection will not work for any ticks older than this,
    /// ticks are periodically scanned to ensure their relative values are below this.
    pub const MAX: Self = Self::new(MAX_CHANGE_AGE);

    /// Creates a new [`Tick`] wrapping the given value.
    #[inline]
    pub const fn new(tick: u32) -> Self {
        Self { tick }
    }

    /// Gets the value of this change tick.
    #[inline]
    pub const fn get(self) -> u32 {
        self.tick
    }

    /// Sets the value of this change tick.
    #[inline]
    pub fn set(&mut self, tick: u32) {
        self.tick = tick;
    }

    /// Returns `true` if this `Tick` occurred since the system's `last_run`.
    ///
    /// `this_run` is the current tick of the system, used as a reference to help deal with wraparound.
    #[inline]
    pub fn is_newer_than(self, last_run: Tick, this_run: Tick) -> bool {
        // This works even with wraparound because the world tick (`this_run`) is always "newer" than
        // `last_run` and `self.tick`, and we scan periodically to clamp `ComponentTicks` values
        // so they never get older than `u32::MAX` (the difference would overflow).
        //
        // The clamp here ensures determinism (since scans could differ between app runs).
        let ticks_since_insert = this_run.relative_to(self).tick.min(MAX_CHANGE_AGE);
        let ticks_since_system = this_run.relative_to(last_run).tick.min(MAX_CHANGE_AGE);

        ticks_since_system > ticks_since_insert
    }

    /// NVForever: [`Self::is_newer_than`] for the newest tick of a whole column or table: whether
    /// one of its rows may have been written since `last_run`.
    ///
    /// A system on another thread may write rows or components there that this one does not ask
    /// for, and it may have begun later. The tick is then ahead of `this_run`, and says nothing
    /// about the writes before it: the rows have to be asked.
    #[inline]
    pub fn may_be_newer_than(self, last_run: Tick, this_run: Tick) -> bool {
        let age = this_run.relative_to(self).tick;
        let since_system = this_run.relative_to(last_run).tick.min(MAX_CHANGE_AGE);
        // Nothing gets older than `MAX_CHANGE_AGE` and what passes between two checks
        // ([`Self::check_tick`]). What seems to be is ahead.
        since_system > age || age > u32::MAX - CHECK_TICK_THRESHOLD
    }

    /// Returns a change tick representing the relationship between `self` and `other`.
    #[inline]
    pub(crate) fn relative_to(self, other: Self) -> Self {
        let tick = self.tick.wrapping_sub(other.tick);
        Self { tick }
    }

    /// Wraps this change tick's value if it exceeds [`Tick::MAX`].
    ///
    /// Returns `true` if wrapping was performed. Otherwise, returns `false`.
    #[inline]
    pub fn check_tick(&mut self, check: CheckChangeTicks) -> bool {
        let age = check.present_tick().relative_to(*self);
        // This comparison assumes that `age` has not overflowed `u32::MAX` before, which will be true
        // so long as this check always runs before that can happen.
        if age.get() > Self::MAX.get() {
            *self = check.present_tick().relative_to(Self::MAX);
            true
        } else {
            false
        }
    }
}

/// A tick that can be updated from multiple threads.
///
/// This has exactly the same semantics as [`Tick`] but can be updated
/// atomically. It's used for summary ticks.
#[derive(Default)]
pub struct AtomicTick {
    /// The atomic tick value.
    tick: AtomicU32,
    /// NVForever: that of the table the column is in (storage/table/nvf_newest.rs).
    table: Option<NewestTick>,
}

impl AtomicTick {
    /// Returns the current value of the tick.
    pub fn get(&self) -> Tick {
        Tick {
            tick: self.tick.load(Ordering::Relaxed),
        }
    }

    #[expect(
        clippy::doc_markdown,
        reason = "The word 'ARMv6' does not require backticks"
    )]
    /// Sets a new value for the tick, unless the one it has is newer.
    ///
    /// NVForever: upstream sets it whatever it has. Two systems that write different rows of one
    /// column at the same time would leave the tick of the one that wrote last, which may be the
    /// older, and a filter that relies on this tick would miss the other's rows.
    ///
    /// Note that this method takes `&self` and can therefore be called from
    /// multiple threads. The tick is updated using relaxed ordering and is
    /// therefore cheap to update on common architectures (x86-64, ARMv6 and
    /// newer). However, be warned that, because it uses relaxed ordering, a
    /// full mutex lock or similar barrier is required if you need to coordinate
    /// the synchronization of this value with other memory locations.
    #[inline(always)]
    pub fn set(&self, new_tick: Tick) {
        // Do an unsynchronized read first.
        //
        // This is important on x86-64 (both Intel and AMD) to avoid a
        // performance cliff. It has much smaller effects on AArch64, but it's
        // still worth doing on e.g. Apple M2 in parallel mode, so I'm leaving
        // it in.
        //
        // See benchmarks:
        // https://github.com/bevyengine/bevy/pull/25157#issuecomment-5242287382
        let tick = self.tick.load(Ordering::Relaxed);
        if tick != new_tick.get() {
            self.advance(tick, new_tick.get());
        }
    }

    /// The first write of a run.
    #[cold]
    #[inline(never)]
    fn advance(&self, tick: u32, new: u32) {
        if let Some(table) = &self.table {
            forward(&self.tick, tick, new);
            let table = table.cell();
            forward(table, table.load(Ordering::Relaxed), new);
        } else if tick != 0 || self.tick.compare_exchange(0, new, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            // One without a table begins at 0, whatever time it is then.
            forward(&self.tick, self.tick.load(Ordering::Relaxed), new);
        }
    }

    /// NVForever: as [`Self::set`], for a tick that may be from any time before `this_run`: a
    /// row that comes from another table brings its own. Nobody else may be writing the table.
    pub(crate) fn set_older(&mut self, tick: Tick, this_run: Tick) {
        let table = self.table.as_ref().map(NewestTick::cell);
        for cell in [Some(&self.tick), table].into_iter().flatten() {
            let now = Tick::new(cell.load(Ordering::Relaxed));
            if tick.is_newer_than(now, this_run) {
                cell.store(tick.get(), Ordering::Relaxed);
            }
        }
    }

    /// NVForever: as [`Tick::check_tick`]. The table's own is seen to with the other tables'.
    pub(crate) fn check_tick(&mut self, check: CheckChangeTicks) {
        let mut tick = self.get();
        if tick.check_tick(check) {
            *self.tick.get_mut() = tick.get();
        }
    }

    /// NVForever: hands newer ticks on to the table from now on, and begins as old as that.
    pub(crate) fn hand_on_to(&mut self, table: NewestTick) {
        *self.tick.get_mut() = table.cell().load(Ordering::Relaxed);
        self.table = Some(table);
    }
}

/// Makes `new` the tick, unless the one it has is newer.
fn forward(cell: &AtomicU32, mut tick: u32, new: u32) {
    // Ticks wrap around. Nothing that has a tick is older than `u32::MAX` less this
    // threshold (`Tick::check_tick` sees to it, and `NewestTicks::place` for a new table), so a
    // lead of less than that is one.
    while tick.wrapping_sub(new) >= CHECK_TICK_THRESHOLD {
        match cell.compare_exchange_weak(tick, new, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => tick = now,
        }
    }
}

impl Debug for AtomicTick {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomicTick")
            .field("tick", &self.get().get())
            .finish()
    }
}

/// An [`Event`] that can be used to maintain [`Tick`]s in custom data structures, enabling to make
/// use of bevy's periodic checks that clamps ticks to a certain range, preventing overflows and thus
/// keeping methods like [`Tick::is_newer_than`] reliably return `false` for ticks that got too old.
///
/// # Example
///
/// Here a schedule is stored in a custom resource. This way the systems in it would not have their change
/// ticks automatically updated via [`World::check_change_ticks`](crate::world::World::check_change_ticks),
/// possibly causing `Tick`-related bugs on long-running apps.
///
/// To fix that, add an observer for this event that calls the schedule's
/// [`Schedule::check_change_ticks`](bevy_ecs::schedule::Schedule::check_change_ticks).
///
/// ```
/// use bevy_ecs::prelude::*;
/// use bevy_ecs::change_detection::CheckChangeTicks;
///
/// #[derive(Resource)]
/// struct CustomSchedule(Schedule);
///
/// # let mut world = World::new();
/// world.add_observer(|check: On<CheckChangeTicks>, mut schedule: ResMut<CustomSchedule>| {
///     schedule.0.check_change_ticks(*check);
/// });
/// ```
#[derive(Debug, Clone, Copy, Event)]
pub struct CheckChangeTicks(pub(crate) Tick);

impl CheckChangeTicks {
    /// Get the present `Tick` that other ticks get compared to.
    pub fn present_tick(self) -> Tick {
        self.0
    }
}

/// Interior-mutable access to the [`Tick`]s of a single component or resource.
#[derive(Copy, Clone, Debug)]
pub struct ComponentTickCells<'a> {
    /// The tick indicating when the value was added to the world.
    pub added: &'a UnsafeCell<Tick>,
    /// The tick indicating the last time the value was modified.
    pub changed: &'a UnsafeCell<Tick>,
    /// The calling location that last modified the value.
    pub changed_by: MaybeLocation<&'a UnsafeCell<&'static Location<'static>>>,
    /// The summary tick for the column, if the component is dense and has a
    /// summary tick.
    pub summary_tick: Option<&'a AtomicTick>,
}

/// Records when a component or resource was added and when it was last mutably dereferenced (or added).
#[derive(Copy, Clone, Debug)]
#[cfg_attr(feature = "bevy_reflect", derive(Reflect), reflect(Debug, Clone))]
pub struct ComponentTicks {
    /// Tick recording the time this component or resource was added.
    pub added: Tick,

    /// Tick recording the time this component or resource was most recently changed.
    pub changed: Tick,
}

impl ComponentTicks {
    /// Returns `true` if the component or resource was added after the system last ran
    /// (or the system is running for the first time).
    #[inline]
    pub fn is_added(&self, last_run: Tick, this_run: Tick) -> bool {
        self.added.is_newer_than(last_run, this_run)
    }

    /// Returns `true` if the component or resource was added or mutably dereferenced after the system last ran
    /// (or the system is running for the first time).
    #[inline]
    pub fn is_changed(&self, last_run: Tick, this_run: Tick) -> bool {
        self.changed.is_newer_than(last_run, this_run)
    }

    /// Creates a new instance with the same change tick for `added` and `changed`.
    pub fn new(change_tick: Tick) -> Self {
        Self {
            added: change_tick,
            changed: change_tick,
        }
    }

    /// Manually sets the change tick.
    ///
    /// This is normally done automatically via the [`DerefMut`](core::ops::DerefMut) implementation
    /// on [`Mut<T>`](crate::change_detection::Mut), [`ResMut<T>`](crate::change_detection::ResMut), etc.
    /// However, components and resources that make use of interior mutability might require manual updates.
    ///
    /// # Example
    /// ```no_run
    /// # use bevy_ecs::{world::World, change_detection::ComponentTicks};
    /// let world: World = unimplemented!();
    /// let component_ticks: ComponentTicks = unimplemented!();
    ///
    /// component_ticks.set_changed(world.read_change_tick());
    /// ```
    #[inline]
    pub fn set_changed(&mut self, change_tick: Tick) {
        self.changed = change_tick;
    }
}

#[cfg(test)]
mod nvf_tests {
    use super::*;

    #[test]
    fn a_summary_tick_only_goes_forward() {
        let summary = AtomicTick::default();
        let set = |tick: u32| {
            summary.set(Tick::new(tick));
            summary.get().get()
        };
        // From 0 anywhere, even to where 0 would be a little ahead.
        assert_eq!(set(u32::MAX - 5), u32::MAX - 5);
        // Back, forward, past the end.
        assert_eq!(set(u32::MAX - 9), u32::MAX - 5);
        assert_eq!(set(u32::MAX), u32::MAX);
        assert_eq!(set(7), 7);
        assert_eq!(set(u32::MAX - 100), 7);
        // From the oldest tick there can be.
        assert_eq!(set(7 + (u32::MAX - CHECK_TICK_THRESHOLD)), 7u32.wrapping_add(u32::MAX - CHECK_TICK_THRESHOLD));
    }

    #[test]
    fn the_newest_of_many_rows_may_be_ahead() {
        let day = CHECK_TICK_THRESHOLD;
        for now in [0, 1, 50, day, u32::MAX - 3, u32::MAX / 2] {
            let tick = |age: u32| Tick::new(now.wrapping_sub(age));
            for since in [1, 2, 100, day, MAX_CHANGE_AGE, u32::MAX - day] {
                // Any age there can be: the same answer.
                for age in [0, 1, 2, 3, 99, 100, 101, day - 1, day, 1 << 31, MAX_CHANGE_AGE - 1, MAX_CHANGE_AGE, u32::MAX - day] {
                    let (row, last, this) = (tick(age), tick(since), Tick::new(now));
                    assert_eq!(row.may_be_newer_than(last, this), row.is_newer_than(last, this), "{now} {since} {age}");
                }
                // Written by one that began after this one.
                for lead in [1, 2, 4000, day - 1] {
                    let row = Tick::new(now.wrapping_add(lead));
                    assert!(row.may_be_newer_than(tick(since), Tick::new(now)), "{now} {since} {lead}");
                }
            }
        }
    }

    #[test]
    fn the_youngest_of_many_threads_stays() {
        let summary = AtomicTick::default();
        std::thread::scope(|scope| {
            for thread in 0..4u32 {
                let summary = &summary;
                scope.spawn(move || {
                    for i in 0..20_000u32 {
                        summary.set(Tick::new((i * 4 + thread).wrapping_sub(40_000).max(1)));
                        assert!(summary.get().get() != 0);
                    }
                });
            }
        });
        assert_eq!(summary.get().get(), 79_999 - 40_000);
    }
}
