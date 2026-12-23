#[cfg(feature = "std")]
use core::panic::AssertUnwindSafe;

use alloc::vec::Vec;
use fixedbitset::FixedBitSet;

/// An immutable index into schedule metadata. No World or parameter
/// pointers are retained across runs.
#[derive(Clone, Copy)]
struct NvfStep {
    sets_end: usize,
    function_apply: Option<bool>,
}

#[cfg(feature = "trace")]
use alloc::string::ToString as _;
#[cfg(feature = "trace")]
use tracing::info_span;

#[cfg(feature = "std")]
use crate::{error::BevyError, system::BoxedSystem};
use crate::{
    error::{ErrorContext, ErrorHandler},
    schedule::{
        is_apply_deferred, BoxedCondition, ConditionWithAccess, SystemExecutor, SystemSchedule,
    },
    system::{RunSystemError, ScheduleSystem},
    world::World,
};

#[cfg(feature = "hotpatching")]
use crate::{change_detection::DetectChanges, HotPatchChanges};

use super::__rust_begin_short_backtrace;

/// Runs the schedule using a single thread.
///
/// Useful if you're dealing with a single-threaded environment, saving your threads for
/// other things, or just trying minimize overhead.
#[derive(Default)]
pub struct SingleThreadedExecutor {
    /// System sets whose conditions have been evaluated.
    evaluated_sets: FixedBitSet,
    /// Systems that have run or been skipped.
    completed_systems: FixedBitSet,
    /// Systems that have run but have not had their buffers applied.
    unapplied_systems: FixedBitSet,
    /// Setting when true applies deferred system buffers after all systems have run
    apply_final_deferred: bool,
    steps: Vec<NvfStep>,
    first_sets: Vec<usize>,
}

impl SystemExecutor for SingleThreadedExecutor {
    fn init(&mut self, schedule: &SystemSchedule) {
        // pre-allocate space
        let sys_count = schedule.system_ids.len();
        let set_count = schedule.set_ids.len();
        self.evaluated_sets = FixedBitSet::with_capacity(set_count);
        self.completed_systems = FixedBitSet::with_capacity(sys_count);
        self.unapplied_systems = FixedBitSet::with_capacity(sys_count);
        self.steps.clear();
        self.first_sets.clear();
        #[cfg(all(feature = "std", not(feature = "hotpatching")))]
        {
            // The first member always visits the set's conditions, even when
            // another set or the debugger has already skipped this system.
            // Cache that first visit in the original system/bit order.
            // Rebuilding the schedule calls init again.
            let mode = std::env::var("NVF_ECS_PLAN");
            let skip_empty = mode.as_deref() == Ok("2");
            if skip_empty || mode.as_deref() == Ok("1") {
                let mut seen = FixedBitSet::with_capacity(set_count);
                for (i, entry) in schedule.systems.iter().enumerate() {
                    for set in schedule.sets_with_conditions_of_systems[i].ones() {
                        if !seen.contains(set) {
                            self.first_sets.push(set);
                            seen.insert(set);
                        }
                    }
                    self.steps.push(NvfStep {
                        sets_end: self.first_sets.len(),
                        function_apply: entry.system.nvf_function_apply().map(|v| v || !skip_empty),
                    });
                }
            }
        }
    }

    fn run(
        &mut self,
        schedule: &mut SystemSchedule,
        world: &mut World,
        _skip_systems: Option<&FixedBitSet>,
        error_handler: ErrorHandler,
    ) {
        // If stepping is enabled, make sure we skip those systems that should
        // not be run.
        #[cfg(feature = "bevy_debug_stepping")]
        if let Some(skipped_systems) = _skip_systems {
            // mark skipped systems as completed
            self.completed_systems |= skipped_systems;
        }

        #[cfg(feature = "hotpatching")]
        let hotpatch_tick = world
            .get_resource_ref::<HotPatchChanges>()
            .map(|r| r.last_changed())
            .unwrap_or_default();

        let mut sets_start = 0;
        for system_index in 0..schedule.systems.len() {
            let step = self.steps.get(system_index).copied();
            let system = &mut schedule.systems[system_index].system;

            #[cfg(feature = "trace")]
            let name = system.name();
            #[cfg(feature = "trace")]
            let should_run_span = info_span!("check_conditions", name = name.to_string()).entered();

            let mut should_run = !self.completed_systems.contains(system_index);
            let mut evaluate_set = |set_idx: usize| {
                // evaluate system set's conditions
                let set_conditions_met = evaluate_and_fold_conditions(
                    &mut schedule.set_conditions[set_idx],
                    world,
                    error_handler,
                    system,
                    true,
                );

                if !set_conditions_met {
                    self.completed_systems
                        .union_with(&schedule.systems_in_sets_with_conditions[set_idx]);
                }

                should_run &= set_conditions_met;
            };
            if let Some(step) = step {
                for &set_idx in &self.first_sets[sets_start..step.sets_end] {
                    evaluate_set(set_idx);
                }
                sets_start = step.sets_end;
            } else {
                for set_idx in schedule.sets_with_conditions_of_systems[system_index].ones() {
                    if !self.evaluated_sets.contains(set_idx) {
                        evaluate_set(set_idx);
                        self.evaluated_sets.insert(set_idx);
                    }
                }
            }

            // evaluate system's conditions
            let system_conditions_met = evaluate_and_fold_conditions(
                &mut schedule.system_conditions[system_index],
                world,
                error_handler,
                system,
                false,
            );

            should_run &= system_conditions_met;

            #[cfg(feature = "trace")]
            should_run_span.exit();

            #[cfg(feature = "hotpatching")]
            if hotpatch_tick.is_newer_than(system.get_last_run(), world.change_tick()) {
                system.refresh_hotpatch();
            }

            // system has either been skipped or will run
            self.completed_systems.insert(system_index);

            if !should_run {
                continue;
            }

            let function_apply = step.and_then(|s| s.function_apply);
            if function_apply.is_none() && is_apply_deferred(&**system) {
                self.apply_deferred(schedule, world, error_handler);
                continue;
            }

            let f = |system: &mut _| {
                if let Err(RunSystemError::Failed(err)) =
                    __rust_begin_short_backtrace::run_without_applying_deferred(system, world)
                {
                    error_handler(
                        err,
                        ErrorContext::System {
                            name: system.name(),
                            last_run: system.get_last_run(),
                        },
                    );
                }
            };

            #[cfg(feature = "std")]
            {
                handle_unwind(f, system, error_handler, "System panicked");
            }

            #[cfg(not(feature = "std"))]
            {
                let mut f = f;
                (f)(system);
            }

            if function_apply != Some(false) {
                self.unapplied_systems.insert(system_index);
            }
        }

        if self.apply_final_deferred {
            self.apply_deferred(schedule, world, error_handler);
        }
        self.evaluated_sets.clear();
        self.completed_systems.clear();
    }

    fn set_apply_final_deferred(&mut self, apply_final_deferred: bool) {
        self.apply_final_deferred = apply_final_deferred;
    }
}

impl SingleThreadedExecutor {
    /// Creates a new single-threaded executor for use in a [`Schedule`].
    ///
    /// [`Schedule`]: crate::schedule::Schedule
    pub const fn new() -> Self {
        Self {
            evaluated_sets: FixedBitSet::new(),
            completed_systems: FixedBitSet::new(),
            unapplied_systems: FixedBitSet::new(),
            apply_final_deferred: true,
            steps: Vec::new(),
            first_sets: Vec::new(),
        }
    }

    fn apply_deferred(
        &mut self,
        schedule: &mut SystemSchedule,
        world: &mut World,
        error_handler: ErrorHandler,
    ) {
        for system_index in self.unapplied_systems.ones() {
            let system = &mut schedule.systems[system_index].system;
            #[cfg(not(feature = "std"))]
            {
                system.apply_deferred(world);
                let _ = error_handler;
            }

            #[cfg(feature = "std")]
            {
                handle_unwind(
                    |system| system.apply_deferred(world),
                    system,
                    error_handler,
                    "Encountered a panic while applying system buffers",
                );
            }
        }

        self.unapplied_systems.clear();
    }
}

fn evaluate_and_fold_conditions(
    conditions: &mut [ConditionWithAccess],
    world: &mut World,
    error_handler: ErrorHandler,
    for_system: &ScheduleSystem,
    on_set: bool,
) -> bool {
    #[cfg(feature = "hotpatching")]
    let hotpatch_tick = world
        .get_resource_ref::<HotPatchChanges>()
        .map(|r| r.last_changed())
        .unwrap_or_default();

    #[expect(
        clippy::unnecessary_fold,
        reason = "Short-circuiting here would prevent conditions from mutating their own state as needed."
    )]
    conditions
        .iter_mut()
        .map(|ConditionWithAccess { condition, .. }| {
            #[cfg(feature = "hotpatching")]
            if hotpatch_tick.is_newer_than(condition.get_last_run(), world.change_tick()) {
                condition.refresh_hotpatch();
            }
            let f = |condition: &mut BoxedCondition| {
                __rust_begin_short_backtrace::readonly_run(&mut **condition, world).unwrap_or_else(
                    |err| {
                        if let RunSystemError::Failed(err) = err {
                            error_handler(
                                err,
                                ErrorContext::RunCondition {
                                    name: condition.name(),
                                    last_run: condition.get_last_run(),
                                    system: for_system.name(),
                                    on_set,
                                },
                            );
                        };
                        false
                    },
                )
            };
            #[cfg(not(feature = "std"))]
            let result = {
                let mut f = f;
                f(condition)
            };
            #[cfg(feature = "std")]
            let result =
                handle_unwind_in_run_condition(f, condition, for_system, on_set, error_handler);
            result
        })
        .fold(true, |acc, res| acc && res)
}

/// Handle a potential panic by invoking the error handler
#[cfg(feature = "std")]
fn handle_unwind(
    f: impl FnOnce(&mut BoxedSystem),
    system: &mut BoxedSystem,
    error_handler: ErrorHandler,
    error_message: &str,
) {
    let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(|| f(system)));
    if let Err(payload) = potential_unwind {
        __rust_begin_short_backtrace::error_handler(
            error_handler,
            BevyError::panic(error_message, payload),
            ErrorContext::System {
                name: system.name(),
                last_run: system.get_last_run(),
            },
        );
    }
}

/// Handle a potential panic by invoking the error handler
#[cfg(feature = "std")]
fn handle_unwind_in_run_condition(
    f: impl FnOnce(&mut BoxedCondition) -> bool,
    condition: &mut BoxedCondition,
    for_system: &ScheduleSystem,
    on_set: bool,
    error_handler: ErrorHandler,
) -> bool {
    let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(|| f(condition)));
    match potential_unwind {
        Ok(r) => r,
        Err(payload) => {
            let err = BevyError::panic("Encountered panic", payload);
            __rust_begin_short_backtrace::error_handler(
                error_handler,
                err,
                ErrorContext::RunCondition {
                    name: condition.name(),
                    last_run: condition.get_last_run(),
                    system: for_system.name(),
                    on_set,
                },
            );
            false
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod nvf_plan_tests {
    use super::SingleThreadedExecutor;
    use crate::{
        change_detection::Tick,
        prelude::*,
        system::{SystemAccess, SystemMeta, SystemParam, SystemParamValidationError},
        world::unsafe_world_cell::UnsafeWorldCell,
    };
    #[derive(Resource, Default)]
    struct Counts(usize, usize);
    struct WithApply;

    // SAFETY: fetching this parameter borrows no World data. Its apply
    // hook has exclusive access like any other SystemParam apply hook.
    unsafe impl SystemParam for WithApply {
        type State = ();
        type Item<'w, 's> = Self;
        fn init_state(_: &mut World) {}
        fn init_access(_: &(), _: &mut SystemMeta, _: &mut SystemAccess, _: &mut World) {}
        unsafe fn get_param<'w, 's>(
            _: &'s mut (),
            _: &SystemMeta,
            _: UnsafeWorldCell<'w>,
            _: Tick,
        ) -> core::result::Result<Self, SystemParamValidationError> {
            Ok(Self)
        }
        fn apply(_: &mut (), _: &SystemMeta, w: &mut World) {
            w.resource_mut::<Counts>().0 += 1;
        }
    }

    #[test]
    fn nvf_unknown_param_keeps_apply_even_without_deferred_flag() {
        let mut w = World::new();
        w.init_resource::<Counts>();
        let mut s = Schedule::default();
        s.set_executor(SingleThreadedExecutor::new());
        s.add_systems((
            |_: Option<WithApply>, _: Res<Counts>| {},
            |mut v: ResMut<Counts>| v.1 += 1,
        ));
        for i in 1..=10 {
            s.run(&mut w);
            let counts = w.resource::<Counts>();
            assert_eq!((counts.0, counts.1), (i, i));
        }
        let mut hints = s
            .systems()
            .unwrap()
            .map(|(_, s)| s.nvf_function_apply())
            .collect::<alloc::vec::Vec<_>>();
        hints.sort();
        assert_eq!(hints, [Some(false), Some(true)]);
    }

    #[derive(SystemSet, Debug, Hash, Eq, PartialEq, Clone)]
    enum GuardSet {
        Outer,
        Inner,
    }
    #[test]
    fn nvf_first_member_skipped_but_inner_conditions_still_executed() {
        let mut w = World::new();
        w.init_resource::<Counts>();
        let mut s = Schedule::default();
        s.set_executor(SingleThreadedExecutor::new());
        s.configure_sets(GuardSet::Outer.run_if(|| false));
        s.configure_sets(
            GuardSet::Inner.run_if(|v: Res<Counts>, mut seen: Local<usize>| {
                *seen += 1;
                assert_eq!(*seen, v.0);
                *seen % 2 != 0
            }),
        );
        s.add_systems(
            (
                (|| {
                    panic!("outer gates off");
                })
                .in_set(GuardSet::Outer)
                .in_set(GuardSet::Inner),
                (|mut c: Commands| c.queue(|w: &mut World| w.resource_mut::<Counts>().1 += 1))
                    .in_set(GuardSet::Inner),
                ApplyDeferred,
                |v: Res<Counts>| assert_eq!(v.1, v.0.div_ceil(2)),
            )
                .chain(),
        );
        for i in 1..=64 {
            if i == 33 {
                s.add_systems((|| {}).in_set(GuardSet::Inner));
            }
            w.resource_mut::<Counts>().0 = i;
            s.run(&mut w);
            assert_eq!(w.resource::<Counts>().1, i.div_ceil(2));
        }
    }
}
