//! NVF_SYNC_PARTS=1 with NVF_SYNC_LOG on. Read the hot main-world systems on
//! slow frames in a plain single-threaded-schedule build. Run and apply use
//! separate counters. No render-thread attribution or span instrumentation.
//! Nothing is installed in a normal game.

use super::{thread_cpu_nanos, Span};
use bevy::{
    ecs::{
        change_detection::{CheckChangeTicks, Tick},
        schedule::{InternedSystemSet, ScheduleLabel, Schedules, SystemWithAccess},
        system::{RunSystemError, System, SystemAccess, SystemStateFlags},
        world::{unsafe_world_cell::UnsafeWorldCell, DeferredWorld},
    },
    prelude::*,
    utils::prelude::DebugName,
};
use std::{
    any::TypeId,
    cell::RefCell,
    fmt::Write as _,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

mod sweep;

// Use exact system names, available with the engine's existing bevy/debug.
// Restrict to schedules between First and Last. Do not time the logger itself.
const TARGETS: &[(&str, &str)] = &[
    ("nvforever::residents::drive", "residents"),
    ("nvforever::detection::measure", "sense"),
    ("nvf_play::phys::stream", "physics"),
    ("nvf_play::script::run_scripts", "scripts"),
    ("nvf_play::player::step", "player"),
    ("nvforever::world::stream", "world"),
    ("nvforever::full_detail::stream", "ring"),
    ("nvforever::distant_objects::stream", "distant"),
    ("nvforever::distant_objects::fade_distant", "fade"),
    ("nvforever::terrain_lod::update_terrain_lod", "terrain"),
    ("nvforever::lod::update_lod", "lod"),
    ("nvforever::readahead::read_ahead", "ahead"),
    ("nvforever::dismember::apply_skins", "skins"),
    ("nvforever::solid_cores::follow", "cores"),
    ("nvforever::mesh_terrain_blend::apply_variants", "blend"),
    ("nvforever::shot_fx::preload", "fx"),
    ("nvforever::locomotion::drive", "locomotion"),
    ("nvforever::idles::drive", "idles"),
    ("nvf_play::hitvol::sync_volumes", "volumes"),
    ("nvforever::player_body::drive_body", "body"),
    ("nvforever::creature_stance::attach", "stance"),
    ("nvforever::ragdoll::start", "rag"),
    ("nvforever::ragdoll::pose", "pose"),
    ("nvforever::draw_distance::apply_ranges", "draw"),
    ("nvforever::nif_mirror::mirror", "mirror"),
    ("nvforever::texture_swap::apply", "swaps"),
    ("bevy_transform::systems::parallel::propagate_parent_transforms", "tree"),
    ("bevy_transform::systems::mark_dirty_trees", "dirty"),
    ("bevy_camera::visibility::range::check_visibility_ranges", "range"),
    ("bevy_light::check_dir_light_mesh_visibility", "sun"),
    ("bevy_camera::visibility::check_visibility_cpu_culling", "camera"),
    ("bevy_camera::visibility::update_skinned_mesh_bounds", "bounds"),
    ("nvforever::terrain_surface::update_cache", "surface"),
];

#[derive(Clone, Copy, Default)]
struct Cost {
    cpu: u64,
    wall: u64,
    calls: u32,
}
impl Cost {
    fn record(&mut self, start: Span) {
        let end = thread_cpu_nanos();
        self.wall += start.at.elapsed().as_nanos() as u64;
        self.cpu += end.saturating_sub(start.cpu);
        self.calls += 1;
    }
}
type Table = [[Cost; 2]; TARGETS.len()];
fn empty() -> Table {
    [[Cost::default(); 2]; TARGETS.len()]
}
thread_local! {
    static PARTS: RefCell<Option<Table>> = const { RefCell::new(None) };
}
static ENABLED: AtomicBool = AtomicBool::new(false);

pub(super) fn begin() {
    sweep::start();
    if ENABLED.load(Relaxed) {
        PARTS.with(|q| *q.borrow_mut() = Some(empty()));
    }
}

fn add(id: usize, kind: usize, start: Span) {
    if id >= TARGETS.len() {
        sweep::add(id, kind, start);
        return;
    }
    PARTS.with(|q| {
        if let Some(table) = q.borrow_mut().as_mut() {
            table[id][kind].record(start);
        }
    });
}

fn line(table: &Table) -> String {
    let mut text = String::with_capacity(1200);
    for ((_, key), [run, apply]) in TARGETS.iter().zip(table) {
        if run.calls + apply.calls > 0 {
            // Counts include cheap and skipped runs. CPU is zero off Linux.
            let _ = write!(
                text,
                " {key}={}/{}/{}/{}/{}/{}",
                run.cpu / 1000,
                run.wall / 1000,
                apply.cpu / 1000,
                apply.wall / 1000,
                run.calls,
                apply.calls
            );
        }
    }
    text
}

pub(super) fn report(frame: u32) {
    sweep::report(frame);
    if ENABLED.load(Relaxed) {
        PARTS.with(|q| {
            if let Some(a) = q.borrow().as_ref() {
                info!("sync parts: frame {frame}{}", line(a));
            }
        });
    }
}

fn wrap(world: &mut World, targets: &[(&str, &str)]) -> Vec<usize> {
    let mut found = vec![0; targets.len()];
    let Some(mut schedules) = world.get_resource_mut::<Schedules>() else {
        return found;
    };
    for (_, schedule) in schedules.iter_mut() {
        if ![PreUpdate.intern(), Update.intern(), PostUpdate.intern()].contains(&schedule.label()) {
            continue;
        }
        let systems = &mut schedule.graph_mut().systems;
        if systems.is_initialized() {
            continue;
        }
        let keys: Vec<_> = systems
            .iter()
            .filter_map(|(key, s, _)| {
                let name: &str = &s.name();
                targets.iter().position(|(n, _)| *n == name).map(|id| (key, id))
            })
            .collect();
        for (key, id) in keys {
            let Some(old) = systems.get_mut(key) else { continue };
            let placeholder = SystemWithAccess::new(Box::new(IntoSystem::into_system(|| {})));
            let inner = std::mem::replace(old, placeholder);
            let deferred = inner.has_deferred();
            *old = SystemWithAccess::new(Box::new(Timed { inner, id, deferred }));
            found[id] += 1;
        }
    }
    found
}
pub(super) fn install(world: &mut World) {
    let sweep = std::env::var("NVF_SYNC_SWEEP").is_ok_and(|v| v.trim() == "1");
    if !sweep && !std::env::var("NVF_SYNC_PARTS").is_ok_and(|v| v.trim() == "1") {
        return;
    }
    if std::env::var("NVF_PLAY_TEST_UPDATE_EXECUTOR").is_ok_and(|v| v.trim() != "all") {
        warn!("sync parts disabled for a non-default executor");
        return;
    }
    if sweep {
        if *super::SLOW_MS > 0.01 {
            warn!("sync sweep needs NVF_SYNC_LOG_SLOW_MS=0.01 to count sampled frames");
            return;
        }
        sweep::install(world);
        return;
    }
    let n = wrap(world, TARGETS);
    for ((name, key), &count) in TARGETS.iter().zip(&n) {
        info!("sync parts key {key} x{count} {name}");
    }
    info!("sync parts format in us per frame, run cpu/wall/apply cpu/wall/run calls/apply calls");
    ENABLED.store(n.iter().any(|&x| x > 0), Relaxed);
}

struct Timed {
    inner: SystemWithAccess,
    id: usize,
    deferred: bool,
}
impl System for Timed {
    type In = ();
    type Out = ();
    fn name(&self) -> DebugName {
        self.inner.name()
    }
    fn system_type(&self) -> TypeId {
        self.inner.system_type()
    }
    fn flags(&self) -> SystemStateFlags {
        self.inner.flags()
    }
    unsafe fn run_unsafe(&mut self, input: SystemIn<'_, Self>, world: UnsafeWorldCell) -> Result<(), RunSystemError> {
        if !sweep::selected(self.id) {
            // SAFETY: same world and access as for the timed path.
            return unsafe { self.inner.run_unsafe(input, world) };
        }
        let start = Span::now();
        // SAFETY: the original system initialized these exact accesses. Its flags,
        // sets and type are forwarded, and timing itself never reads the World.
        let value = unsafe { self.inner.run_unsafe(input, world) };
        add(self.id, 0, start);
        value
    }
    fn apply_deferred(&mut self, world: &mut World) {
        if !self.deferred || !sweep::selected(self.id) {
            self.inner.apply_deferred(world);
            return;
        }
        let start = Span::now();
        self.inner.apply_deferred(world);
        add(self.id, 1, start);
    }
    fn queue_deferred(&mut self, world: DeferredWorld) {
        self.inner.queue_deferred(world);
    }
    fn initialize(&mut self, w: &mut World) -> SystemAccess {
        let result = self.inner.initialize(w);
        self.deferred = self.inner.has_deferred();
        result
    }
    fn check_change_tick(&mut self, c: CheckChangeTicks) {
        self.inner.check_change_tick(c);
    }
    fn default_system_sets(&self) -> Vec<InternedSystemSet> {
        self.inner.default_system_sets()
    }
    fn get_last_run(&self) -> Tick {
        self.inner.get_last_run()
    }
    fn set_last_run(&mut self, t: Tick) {
        self.inner.set_last_run(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Component)]
    struct Flag;
    #[derive(Resource, Default)]
    struct Seen(usize);
    fn make(mut cmd: Commands) {
        cmd.spawn(Flag);
    }
    fn see(q: Query<&Flag>, mut n: ResMut<Seen>) {
        n.0 = q.iter().count();
    }
    fn unused() {
        panic!("a run condition was lost");
    }
    #[test]
    fn sync_parts_preserve_order_deferred_work_and_conditions() {
        let mut app = App::new();
        app.init_resource::<Seen>()
            .add_systems(Update, (see.after(make), make, unused.run_if(|| false)));
        app.edit_schedule(Update, |s| {
            s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        });
        let names = [
            (std::any::type_name_of_val(&make), "a"),
            (std::any::type_name_of_val(&see), "b"),
            (std::any::type_name_of_val(&unused), "skip"),
        ];
        assert_eq!(wrap(app.world_mut(), &names), [1, 1, 1]);
        for i in 1..=2 {
            PARTS.with(|q| *q.borrow_mut() = Some(empty()));
            app.world_mut().run_schedule(Update);
            assert_eq!(app.world().resource::<Seen>().0, i);
            let table = PARTS.with(|q| q.take()).unwrap();
            assert_eq!(table[0][0].calls, 1);
            assert!(table[0][1].calls >= 1);
            assert_eq!(table[1][0].calls, 1);
            assert_eq!(table[2][0].calls, 0);
        }
    }
    #[test]
    fn sync_parts_format_keeps_run_and_apply_separate() {
        let mut row = empty();
        assert!(line(&row).is_empty());
        row[0] = [
            Cost {
                cpu: 22000,
                wall: 75000,
                calls: 2,
            },
            Cost {
                cpu: 5000,
                wall: 5900,
                calls: 1,
            },
        ];
        assert_eq!(line(&row), format!(" {}=22/75/5/5/2/1", TARGETS[0].1));
    }
}
