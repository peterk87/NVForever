//! NVForever, systems that never run (engine/vendor/README.md): some are in a schedule only for
//! others to be ordered by, some only for a test aid that is not switched on. What would run
//! them is decided once, when the game starts, but a condition that says so is asked every
//! frame, and a system without one is called every frame to find it out.
//!
//! `system.run_if(nvf_never)` says it to the schedule: the system keeps its place in the order,
//! and the single-threaded executor neither calls it nor asks any condition of its own. A set
//! with this condition does the same for all its members. The conditions of a set are asked at
//! the first of its members that can run at all, and not if there is none.
//!
//! [`nvf_only_if`] says either that or nothing, for what is known when the schedule is made.
//!
//! The other executors, and this one with `NVF_ECS_PLAN=0`, ask it like any condition.

use crate::{
    schedule::{ConditionWithAccess, IntoScheduleConfigs, ScheduleConfigs, SystemSchedule},
    system::{IntoSystem, ScheduleSystem},
};
use alloc::vec::Vec;
use core::any::TypeId;
use fixedbitset::FixedBitSet;

/// The condition of a system that never runs.
pub fn nvf_never() -> bool {
    false
}

/// `systems` as they are if they are `on`, and otherwise as [never running](nvf_never): for a
/// condition whose answer is known when the schedule is made and stays so.
pub fn nvf_only_if<M>(
    on: bool,
    systems: impl IntoScheduleConfigs<ScheduleSystem, M>,
) -> ScheduleConfigs<ScheduleSystem> {
    let systems = systems.into_configs();
    if on {
        systems
    } else {
        systems.run_if(nvf_never)
    }
}

fn type_of<M, S: IntoSystem<(), bool, M>>(_: S) -> TypeId {
    TypeId::of::<S::System>()
}

/// The systems of the schedule that never run.
pub(super) fn never_run(schedule: &SystemSchedule) -> FixedBitSet {
    let never = type_of(nvf_never);
    let has_it = |conditions: &Vec<ConditionWithAccess>| {
        conditions.iter().any(|c| c.condition.system_type() == never)
    };
    let mut systems = FixedBitSet::with_capacity(schedule.systems.len());
    for (i, conditions) in schedule.system_conditions.iter().enumerate() {
        systems.set(i, has_it(conditions));
    }
    for (i, conditions) in schedule.set_conditions.iter().enumerate() {
        if has_it(conditions) {
            systems.union_with(&schedule.systems_in_sets_with_conditions[i]);
        }
    }
    systems
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::{prelude::*, schedule::SingleThreadedExecutor};

    #[derive(Resource, Default)]
    struct Seen(Vec<&'static str>);

    fn note(what: &'static str) -> impl FnMut(ResMut<Seen>) {
        move |mut seen| seen.0.push(what)
    }

    // A condition may write nothing in the world, so these keep count elsewhere.
    std::thread_local! {
        static COUNTS: core::cell::Cell<[usize; 3]> = const { core::cell::Cell::new([0; 3]) };
    }

    fn counted<const N: usize>() -> bool {
        COUNTS.with(|c| {
            let mut counts = c.get();
            counts[N] += 1;
            c.set(counts);
        });
        true
    }

    fn counts() -> [usize; 3] {
        COUNTS.with(core::cell::Cell::take)
    }

    #[derive(SystemSet, Debug, Hash, Eq, PartialEq, Clone)]
    enum Sets {
        Both,
        Never,
        Nobody,
    }

    /// What two runs do, which has to be the same.
    fn run(s: &mut Schedule, w: &mut World) -> Vec<&'static str> {
        w.init_resource::<Seen>();
        s.set_executor(SingleThreadedExecutor::new());
        s.run(w);
        let first = core::mem::take(&mut w.resource_mut::<Seen>().0);
        s.run(w);
        assert_eq!(first, core::mem::take(&mut w.resource_mut::<Seen>().0));
        first
    }

    #[test]
    fn it_never_runs_but_orders_the_others() {
        fn anchor(mut seen: ResMut<Seen>) {
            seen.0.push("anchor");
        }
        let (mut s, mut w) = (Schedule::default(), World::new());
        s.add_systems((
            note("last").after(anchor),
            anchor.run_if(nvf_never),
            note("first").before(anchor),
        ));
        assert_eq!(run(&mut s, &mut w), ["first", "last"]);
    }

    #[test]
    fn only_a_member_that_can_run_asks_for_its_sets() {
        let (mut s, mut w) = (Schedule::default(), World::new());
        s.configure_sets((
            Sets::Both.run_if(counted::<0>),
            Sets::Nobody.run_if(counted::<1>),
        ));
        s.add_systems(
            (
                note("never").run_if(counted::<2>).run_if(nvf_never).in_set(Sets::Both).in_set(Sets::Nobody),
                note("before"),
                note("member").in_set(Sets::Both),
                note("member too").in_set(Sets::Both),
            )
                .chain(),
        );
        assert_eq!(run(&mut s, &mut w), ["before", "member", "member too"]);
        // Two runs: once in each.
        assert_eq!(counts(), [2, 0, 0]);
        // A schedule that has grown is made again.
        s.add_systems(note("later").in_set(Sets::Nobody).after(Sets::Both));
        assert_eq!(run(&mut s, &mut w), ["before", "member", "member too", "later"]);
        assert_eq!(counts(), [2, 2, 0]);
    }

    #[test]
    fn a_set_of_them() {
        let (mut s, mut w) = (Schedule::default(), World::new());
        s.configure_sets(Sets::Never.run_if(counted::<0>).run_if(nvf_never));
        s.configure_sets(Sets::Nobody.in_set(Sets::Never));
        s.add_systems(
            (
                note("a").in_set(Sets::Never),
                note("b"),
                note("c").in_set(Sets::Nobody),
            )
                .chain(),
        );
        assert_eq!(run(&mut s, &mut w), ["b"]);
        assert_eq!(counts(), [0; 3]);
    }

    #[test]
    fn it_is_known_among_others() {
        let (mut s, mut w) = (Schedule::default(), World::new());
        s.add_systems(
            (
                note("a").run_if(|| false),
                note("b").run_if(nvf_never),
                nvf_only_if(true, note("c")),
                nvf_only_if(false, note("d")),
                nvf_only_if(false, (note("e"), note("f"))),
                nvf_only_if(true, (note("g"), note("h")).chain()),
            )
                .chain(),
        );
        w.init_resource::<Seen>();
        s.initialize(&mut w).unwrap();
        assert_eq!(never_run(s.executable()).ones().collect::<Vec<_>>(), [1, 3, 4, 5]);
        assert_eq!(run(&mut s, &mut w), ["c", "g", "h"]);
    }
}
