//! Rotating per-system coverage in the plain single-threaded main schedules.
//! Enable with NVF_SYNC_SWEEP=1, NVF_SYNC_LOG=1, NVF_SYNC_LOG_SLOW_MS=0.01.
//! Optional NVF_SWEEP_FOCUS=::tiles::,::menu:: selects systems by substring.
//! Only these systems are wrapped and they are sampled on every frame. A single
//! short event can be investigated this way. Otherwise, one disjoint group per frame. Denominator = sampled frames, including gated
//! frames where a system did no work. System conditions themselves are outside
//! the wrapper. Preserve their cost and the scheduling overhead as a residual.
use super::*;
use std::sync::atomic::AtomicUsize;

const WIDTH: usize = 32;
// Rotating group IDs are in 0..WIDTH. usize::MAX means no selection yet.
const EVERY_FRAME: usize = WIDTH;
static PICK: AtomicUsize = AtomicUsize::new(usize::MAX);
static ENABLED: AtomicBool = AtomicBool::new(false);

struct Sweep {
    seed: u32,
    turn: usize,
    order: [usize; WIDTH],
    pick: usize,
    costs: Vec<[Cost; 2]>,
    timer: Cost,
}

impl Sweep {
    fn new(count: usize, seed: u32) -> Self {
        Self {
            seed: seed.max(1),
            turn: WIDTH,
            order: std::array::from_fn(|i| i),
            pick: usize::MAX,
            costs: vec![[Cost::default(); 2]; count.div_ceil(WIDTH)],
            timer: Cost::default(),
        }
    }

    fn focused(count: usize, seed: u32) -> Self {
        Self {
            pick: EVERY_FRAME,
            costs: vec![[Cost::default(); 2]; count],
            ..Self::new(0, seed)
        }
    }

    fn rotate(&mut self) {
        if self.turn == WIDTH {
            // Shuffle every epoch. A system gated at 2/4/8-frame intervals
            // must not be measured exclusively in one phase forever.
            for i in (1..WIDTH).rev() {
                self.seed ^= self.seed << 13;
                self.seed ^= self.seed >> 17;
                self.seed ^= self.seed << 5;
                let j = ((self.seed as u64 * (i + 1) as u64) >> 32) as usize;
                self.order.swap(i, j);
            }
            self.turn = 0;
        }
        self.pick = self.order[self.turn];
        self.turn += 1;
    }

    fn start(&mut self) {
        if self.pick != EVERY_FRAME {
            self.rotate();
        }
        self.costs.fill([Cost::default(); 2]);
        self.timer = Cost::default();
        let start = Span::now();
        self.timer.record(start);
    }

    fn line(&self, frame: u32) -> String {
        let (stride, group) = if self.pick == EVERY_FRAME { (1, 0) } else { (WIDTH, self.pick) };
        let mut text = format!(
            "sync sweep: frame {frame} group {} timer {}/{}",
            group, self.timer.cpu, self.timer.wall
        );
        for (i, [run, apply]) in self.costs.iter().enumerate() {
            if run.calls + apply.calls != 0 {
                let key = i * stride + group;
                let _ = write!(
                    text,
                    " {key}={}/{}/{}/{}/{}/{}",
                    run.cpu, run.wall, apply.cpu, apply.wall, run.calls, apply.calls
                );
            }
        }
        text
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Sweep>> = const { RefCell::new(None) };
}

pub(super) fn start() {
    if ENABLED.load(Relaxed) {
        CURRENT.with(|s| {
            if let Some(q) = s.borrow_mut().as_mut() {
                q.start();
                PICK.store(q.pick, Relaxed);
            }
        });
    }
}

#[inline]
pub(super) fn selected(id: usize) -> bool {
    let pick = PICK.load(Relaxed);
    id < TARGETS.len() || pick == EVERY_FRAME || (id - TARGETS.len()) % WIDTH == pick
}

pub(super) fn add(id: usize, kind: usize, start: Span) {
    CURRENT.with(|s| {
        if let Some(q) = s.borrow_mut().as_mut() {
            let raw = id - TARGETS.len();
            if q.pick == EVERY_FRAME {
                q.costs[raw][kind].record(start);
            } else if raw % WIDTH == q.pick {
                q.costs[raw / WIDTH][kind].record(start);
            }
        }
    });
}

pub(super) fn report(frame: u32) {
    if ENABLED.load(Relaxed) {
        CURRENT.with(|s| {
            if let Some(q) = s.borrow().as_ref() {
                info!("{}", q.line(frame));
            }
        });
    }
}

fn seed() -> u32 {
    std::env::var("NVF_SWEEP_SEED")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0x48e2_e493)
}

fn wrap_matching(world: &mut World, focus: &[&str]) -> Vec<(&'static str, String)> {
    let mut names = Vec::new();
    let Some(mut schedules) = world.get_resource_mut::<Schedules>() else {
        return names;
    };
    for (label, tag) in [
        (PreUpdate.intern(), "pre"),
        (Update.intern(), "update"),
        (PostUpdate.intern(), "post"),
    ] {
        let Some(schedule) = schedules.get_mut(label) else {
            continue;
        };
        let systems = &mut schedule.graph_mut().systems;
        if systems.is_initialized() {
            warn!("sync sweep: {tag} already initialized, skipping");
            continue;
        }
        let keys: Vec<_> = systems
            .iter()
            .filter_map(|(key, s, _)| {
                (s.system_type() != TypeId::of::<bevy::ecs::schedule::ApplyDeferred>())
                    .then_some(key)
            })
            .collect();
        for key in keys {
            let Some(old) = systems.get_mut(key) else {
                continue;
            };
            let name = old.name().to_string();
            if !focus.is_empty() && !focus.iter().any(|needle| name.contains(*needle)) {
                continue;
            }
            let id = TARGETS.len() + names.len();
            names.push((tag, name));
            let placeholder = SystemWithAccess::new(Box::new(IntoSystem::into_system(|| {})));
            let inner = std::mem::replace(old, placeholder);
            let deferred = inner.has_deferred();
            *old = SystemWithAccess::new(Box::new(Timed {
                inner,
                id,
                deferred,
            }));
        }
    }
    names
}

pub(super) fn install(world: &mut World) {
    let seed = seed();
    let value = std::env::var("NVF_SWEEP_FOCUS").unwrap_or_default();
    let focus: Vec<_> = value.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    let names = wrap_matching(world, &focus);
    let (groups, sweep) = if focus.is_empty() {
        (WIDTH, Sweep::new(names.len(), seed))
    } else {
        (1, Sweep::focused(names.len(), seed))
    };
    info!("sync sweep: {} systems, {groups} groups, seed {seed}, nanoseconds run_cpu/run_wall/apply_cpu/apply_wall/runs/applies", names.len());
    for (id, (stage, name)) in names.iter().enumerate() {
        info!("sync sweep key {id} {stage} {name}");
    }
    CURRENT.with(|q| *q.borrow_mut() = Some(sweep));
    ENABLED.store(!names.is_empty(), Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_costs_are_reported_every_frame_without_rotating_keys() {
        let mut q = Sweep::focused(WIDTH + 2, 5);
        for i in 0..70 {
            q.start();
            assert_eq!(q.pick, EVERY_FRAME);
            assert!(!q.line(i).contains('='));
            q.costs[WIDTH + 1][1].calls = 1;
            let line = q.line(i);
            assert!(line.contains("group 0 timer "));
            assert!(line.ends_with(" 33=0/0/0/0/0/1"));
        }
    }

    #[test]
    fn only_the_named_system_is_wrapped_by_a_focus() {
        fn focused_marker() {}
        fn bypassed() {}
        let mut app = App::new();
        app.add_systems(Update, (bypassed, focused_marker));
        let found = wrap_matching(app.world_mut(), &["::focused_marker", "never_matches"]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "update");
        assert!(found[0].1.ends_with("::focused_marker"));
    }

    #[test]
    fn one_measurement_opportunity_per_group_per_epoch() {
        let mut sweep = Sweep::new(START, 0);
        const START: usize = 3 * WIDTH + 11;
        let mut phases = [0; WIDTH];
        for _ in 0..64 {
            let mut set = 0u64;
            for i in 0..WIDTH {
                sweep.start();
                assert_eq!(set & (1 << sweep.pick), 0);
                set |= 1 << sweep.pick;
                phases[sweep.pick] |= 1u8 << (i % 4);
            }
            assert_eq!(set, (1u64 << WIDTH) - 1);
        }
        assert!(phases.iter().all(|x| *x == 15));
    }

    #[test]
    fn no_cost_for_a_skipped_call_and_exact_keys_when_the_group_is_short() {
        let mut q = Sweep::new(WIDTH + 1, 124);
        q.start();
        q.pick = 0;
        q.costs[1][1] = Cost {
            cpu: 12,
            wall: 34,
            calls: 1,
        };
        assert!(q.line(3).ends_with(" 32=0/0/12/34/0/1"));
        q.start();
        assert!(!q.line(4).contains('='));
    }

    #[derive(Resource, Default)]
    struct Seen(usize, usize);
    #[derive(Component)]
    struct Marker;
    fn make(mut commands: Commands) {
        commands.spawn(Marker);
    }
    fn read(added: Query<(), Added<Marker>>, mut n: ResMut<Seen>) {
        n.0 += added.iter().count();
    }
    fn exclusive(world: &mut World) {
        let mut n = world.resource_mut::<Seen>();
        n.1 += 1;
        assert_eq!(n.0, n.1);
    }
    fn skip() {
        panic!("lost run_if");
    }

    #[test]
    fn unchanged_commands_order_ticks_and_gates_both_inside_and_outside_the_sample() {
        let mut app = App::new();
        app.init_resource::<Seen>().add_systems(
            Update,
            (make, read, exclusive, skip.run_if(|| false)).chain(),
        );
        app.edit_schedule(Update, |s| {
            s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        });
        let names = wrap_matching(app.world_mut(), &[]);
        let keys = ["make", "read", "exclusive", "skip"].map(|tail| {
            names
                .iter()
                .position(|(stage, name)| *stage == "update" && name.ends_with(tail))
                .unwrap()
        });
        CURRENT.with(|q| *q.borrow_mut() = Some(Sweep::new(names.len(), 101)));
        ENABLED.store(true, Relaxed);
        let mut runs = [0; 4];
        let mut applies = [0; 4];
        for _ in 0..WIDTH * 2 {
            start();
            app.world_mut().run_schedule(Update);
            CURRENT.with(|x| {
                let q = x.borrow();
                let q = q.as_ref().unwrap();
                for (i, k) in keys.iter().enumerate() {
                    if k % WIDTH == q.pick {
                        let [run, apply] = q.costs[k / WIDTH];
                        runs[i] += run.calls;
                        applies[i] += apply.calls;
                    }
                }
            });
        }
        CURRENT.with(|x| {
            x.take();
        });
        ENABLED.store(false, Relaxed);
        PICK.store(usize::MAX, Relaxed);
        let n = app.world().resource::<Seen>();
        assert_eq!((n.0, n.1), (2 * WIDTH, 2 * WIDTH));
        assert_eq!(runs, [2, 2, 2, 0]);
        assert!(applies[0] >= 2);
    }
}
