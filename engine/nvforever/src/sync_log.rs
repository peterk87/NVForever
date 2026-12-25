//! `NVF_SYNC_LOG=<seconds>`: a measuring aid for what holds a frame up when neither the CPU nor
//! the GPU is saturated (round 3 of the perf work, the Save 6 open world: 18.3 ms frames with the
//! main thread ~75% busy, the render thread ~25% and the GPU ~50%). Every that many real seconds
//! one line:
//!
//! `sync: <s> s, <n> frames (<ms> ms a frame); main schedule <wall> ms (cpu <c>); hand-off <wall>
//! ms (cpu <c>), of it the render world's extract <wall> ms (cpu <c>); render schedule <wall> ms
//! (cpu <c>), the window's image taken in <a> ms, presented in <p> ms; GPU done <g> ms after the
//! frame's submission (<k> frames)`
//!
//! - **main schedule**: `First` to `Last` on the main thread (before the frame cap's wait), as the
//!   frame split's `main`.
//! - **hand-off**: pipelined rendering's extract (`renderer_extract`, wrapped by `anti_lag.rs`):
//!   the wait for the render thread to hand its world back, then the render world's extract. Its
//!   wall time less the extract's is the main thread waiting for the render thread.
//! - **render schedule**: the render world's `Render` schedule on the render thread. Its wall time
//!   less its CPU time is time the render thread was blocked inside it (the window's image, the
//!   present, encoders finishing on the compute threads, locks).
//! - **taken / presented**: `get_current_texture` and `present` (vendored bevy_render
//!   `SWAPCHAIN_WAITS`): blocking in the window's swapchain.
//! - **GPU done**: from just after the frame's submission and present to wgpu reporting the
//!   submission done (`Queue::on_submitted_work_done`, run by the `gpu poll` thread, which polls
//!   every millisecond, so about a millisecond late at most).
//!
//! - **render encoders on the main thread**: what the main thread spent finishing the render
//!   thread's command encoders, or blocked on one, because a scope of its own ticked the compute
//!   pool's shared executor (vendored bevy_render `MAIN_THREAD_ENCODER_FINISH`/`_WAIT`; 0 with
//!   the encoder threads on, `NVF_ENCODER_THREADS`).
//!
//! `NVF_SYNC_SYSTEMS=1` adds a line to every slow frame's (`NVF_SYNC_LOG_SLOW_MS`): the systems
//! that took longest in it, on the main and on the render thread (times by the clock, each
//! system's own; `apply`: what it queued).
//!
//! CPU times are the thread's own (`CLOCK_THREAD_CPUTIME_ID`, Linux only; elsewhere they read 0).
//! Without the variable nothing is added to the app.

mod parts;

use bevy::ecs::nvf_times::{nvf_take_long_runs, LongRun};
use bevy::prelude::*;
use bevy::render::renderer::{render_system, RenderQueue};
use bevy::render::{Render, RenderApp, RenderSystems};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::LazyLock;
use std::time::Instant;

/// The window in seconds; `None`: off.
static EVERY: LazyLock<Option<f64>> = LazyLock::new(|| std::env::var("NVF_SYNC_LOG").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|s| *s > 0.0));

/// Whether the aid is on.
pub(crate) fn on() -> bool {
    EVERY.is_some()
}

/// Wall and CPU nanoseconds and the spans summed.
#[derive(Default)]
struct Acc {
    wall: AtomicU64,
    cpu: AtomicU64,
    n: AtomicU64,
    /// The latest span's wall and CPU nanoseconds (the slow-frame lines).
    last: [AtomicU64; 2],
}

impl Acc {
    fn add(&self, began: Span) {
        let wall = began.at.elapsed().as_nanos() as u64;
        let cpu = thread_cpu_nanos().saturating_sub(began.cpu);
        self.wall.fetch_add(wall, Relaxed);
        self.cpu.fetch_add(cpu, Relaxed);
        self.n.fetch_add(1, Relaxed);
        self.last[0].store(wall, Relaxed);
        self.last[1].store(cpu, Relaxed);
    }

    /// The latest span: (wall ms, cpu ms).
    fn latest(&self) -> (f64, f64) {
        (self.last[0].load(Relaxed) as f64 / 1e6, self.last[1].load(Relaxed) as f64 / 1e6)
    }

    /// (wall ms, cpu ms) a span since the last take, zeroed.
    fn take(&self) -> (f64, f64) {
        let n = self.n.swap(0, Relaxed).max(1) as f64;
        (self.wall.swap(0, Relaxed) as f64 / 1e6 / n, self.cpu.swap(0, Relaxed) as f64 / 1e6 / n)
    }
}

static MAIN: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0), last: [AtomicU64::new(0), AtomicU64::new(0)] };
static HAND_OFF: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0), last: [AtomicU64::new(0), AtomicU64::new(0)] };
static EXTRACT: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0), last: [AtomicU64::new(0), AtomicU64::new(0)] };
static RENDER: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0), last: [AtomicU64::new(0), AtomicU64::new(0)] };
/// Nanoseconds from submission to done, and the submissions measured.
static GPU: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
/// The latest submission's nanoseconds to done.
static GPU_LAST: AtomicU64 = AtomicU64::new(0);

/// `NVF_SYNC_LOG_SLOW_MS=<ms>` (default 25): a frame at least that long (real time from one
/// frame's end to the next) also logs `sync slow frame:` with that frame's own main schedule,
/// hand-off, extract and the render thread's latest schedule (wall and the thread's CPU time:
/// wall well above CPU is a thread that waited or was preempted), the swapchain waits in it
/// and the latest GPU time (round 10: what the 25-40 ms frames in play are).
static SLOW_MS: LazyLock<f64> = LazyLock::new(|| std::env::var("NVF_SYNC_LOG_SLOW_MS").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|s| *s > 0.0).unwrap_or(25.0));

/// The long runs of the render thread's systems in its latest frame (`NVF_SYNC_SYSTEMS=1`).
static RENDER_RUNS: std::sync::Mutex<Vec<LongRun>> = std::sync::Mutex::new(Vec::new());

/// The longest of `runs`, those of one system together: "name ms, …", at most `n`.
fn longest(runs: &[LongRun], n: usize) -> String {
    let mut sums: Vec<(String, f64)> = Vec::new();
    for run in runs {
        let name = format!("{}{}", if run.applied { "apply " } else { "" }, short(&run.name.to_string()));
        let ms = run.took.as_secs_f64() * 1e3;
        match sums.iter_mut().find(|(known, _)| *known == name) {
            Some((_, sum)) => *sum += ms,
            None => sums.push((name, ms)),
        }
    }
    sums.sort_by(|a, b| b.1.total_cmp(&a.1));
    sums.iter().take(n).map(|(name, ms)| format!("{name} {ms:.1}")).collect::<Vec<_>>().join(", ")
}

/// A system's name without its crate's folders and its type parameters.
fn short(name: &str) -> &str {
    let name = name.split('<').next().unwrap_or(name);
    let parts = name.rmatch_indices("::").nth(1).map_or(0, |(at, _)| at + 2);
    &name[parts..]
}

/// When a span began, on the wall clock and on its thread's CPU clock.
#[derive(Clone, Copy)]
pub(crate) struct Span {
    at: Instant,
    cpu: u64,
}

impl Span {
    pub(crate) fn now() -> Self {
        Span { at: Instant::now(), cpu: thread_cpu_nanos() }
    }
}

/// This thread's CPU time in nanoseconds (0 where it is not read).
fn thread_cpu_nanos() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: a valid clock id and a pointer to a live timespec.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
            return ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64;
        }
    }
    0
}

/// The hand-off (`anti_lag.rs`'s wrap of pipelined rendering's extract) began at `began`.
pub(crate) fn hand_off_done(began: Option<Span>) {
    if let Some(b) = began {
        HAND_OFF.add(b);
    }
}

/// A span begins, if the aid is on.
pub(crate) fn begin() -> Option<Span> {
    on().then(Span::now)
}

mod sky_probe;

pub struct SyncLogPlugin;

#[derive(Resource, Default)]
struct MainBegan(Option<Span>, #[cfg(target_os = "linux")] run_queue::Optional);

#[cfg(target_os = "linux")]
mod run_queue;

#[derive(Resource, Default)]
struct RenderBegan(Option<Span>);

/// The window's start and the swapchain totals then.
#[derive(Resource)]
struct Window {
    upload_frame: u32,
    since: Instant,
    frames: u64,
    swapchain: (u64, u64, u64, u64),
    /// The previous frame's end and the swapchain totals then (the slow-frame lines).
    frame_end: Option<Instant>,
    frame_swapchain: (u64, u64, u64, u64),
    slow: u64,
}

impl Plugin for SyncLogPlugin {
    fn build(&self, app: &mut App) {
        if !on() {
            return;
        }
        sky_probe::install(app);
        app.init_resource::<MainBegan>()
            .insert_resource(Window { upload_frame: 0, since: Instant::now(), frames: 0, swapchain: bevy::render::view::SWAPCHAIN_WAITS.totals(), frame_end: None, frame_swapchain: bevy::render::view::SWAPCHAIN_WAITS.totals(), slow: 0 })
            .add_systems(First, main_begin.before(bevy::time::TimeSystems))
            .add_systems(Last, (main_end.before(crate::frame_pace::cap_rate), report.after(crate::frame_pace::cap_rate)));
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render
                .init_resource::<RenderBegan>()
                .add_systems(Render, render_begin.before(RenderSystems::ExtractCommands))
                .add_systems(Render, gpu_done.in_set(RenderSystems::Render).after(render_system))
                .add_systems(Render, render_end.after(RenderSystems::PostCleanup));
        }
    }

    fn finish(&self, app: &mut App) {
        if !on() {
            return;
        }
        parts::install(app.world_mut());
        // The render world's extract, on the main thread inside the hand-off: wrapped here,
        // before pipelined rendering's `cleanup` moves the render app to its thread.
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        let Some(mut extract) = render.take_extract() else { return };
        render.set_extract(move |main_world, render_world| {
            // The render world has returned to the main thread. Stamp exactly the
            // main frame being extracted for the next preparation pass.
            bevy::render::texture::nvf_tag_uploads(main_world.resource::<Window>().upload_frame);
            let began = Span::now();
            extract(main_world, render_world);
            EXTRACT.add(began);
        });
    }
}

fn main_begin(mut began: ResMut<MainBegan>) {
    parts::begin();
    #[cfg(target_os = "linux")]
    if let Some(q) = &mut began.1.0 {
        q.begin();
    }
    began.0 = Some(Span::now());
}

fn main_end(mut began: ResMut<MainBegan>) {
    if let Some(b) = began.0.take() {
        MAIN.add(b);
        #[cfg(target_os = "linux")]
        if let Some(q) = &mut began.1.0 {
            q.finish();
        }
    }
}

fn render_begin(mut began: ResMut<RenderBegan>) {
    began.0 = Some(Span::now());
}

fn render_end(mut began: ResMut<RenderBegan>) {
    if let Some(b) = began.0.take() {
        RENDER.add(b);
    }
    nvf_take_long_runs(&mut RENDER_RUNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
}

/// After the frame's submission and present: note when the GPU finishes it.
fn gpu_done(queue: Res<RenderQueue>) {
    let submitted = Instant::now();
    queue.on_submitted_work_done(move || {
        let ns = submitted.elapsed().as_nanos() as u64;
        GPU_LAST.store(ns, Relaxed);
        GPU[0].fetch_add(ns, Relaxed);
        GPU[1].fetch_add(1, Relaxed);
    });
}

fn report(
    mut window: ResMut<Window>,
    frame: Res<bevy::diagnostic::FrameCount>,
    stamp: Option<ResMut<sky_probe::Stamp>>,
    mut runs: Local<Vec<LongRun>>,
    #[cfg(target_os = "linux")] began: Res<MainBegan>,
) {
    // FrameCount also changes in Last. Keep exactly the ID reported below.
    window.upload_frame = frame.0;
    if let Some(mut stamp) = stamp { stamp.0 = frame.0; }
    window.frames += 1;
    let Some(every) = *EVERY else { return };
    let named = nvf_take_long_runs(&mut runs);
    let now = Instant::now();
    let sc_now = bevy::render::view::SWAPCHAIN_WAITS.totals();
    if let Some(prev) = window.frame_end {
        let ms = (now - prev).as_secs_f64() * 1e3;
        if ms >= *SLOW_MS {
            window.slow += 1;
            let (main, main_cpu) = MAIN.latest();
            let (hand, hand_cpu) = HAND_OFF.latest();
            let (ext, ext_cpu) = EXTRACT.latest();
            let (render, render_cpu) = RENDER.latest();
            let (p0, _, a0, _) = window.frame_swapchain;
            let present = (sc_now.0 - p0) as f64 / 1e6;
            let acquire = (sc_now.2 - a0) as f64 / 1e6;
            let gpu = GPU_LAST.load(Relaxed) as f64 / 1e6;
            info!(
                "sync slow frame: {ms:.1} ms (frame {}); main {main:.1} (cpu {main_cpu:.1}); hand-off {hand:.1} (cpu {hand_cpu:.1}), extract {ext:.1} (cpu {ext_cpu:.1}); render {render:.1} (cpu {render_cpu:.1}); image taken {acquire:.1}, presented {present:.1}; GPU {gpu:.1}",
                frame.0
            );
            if named {
                let render = RENDER_RUNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                info!("sync slow systems: frame {}: main: {}; render: {}", frame.0, longest(&runs, 10), longest(&render, 5));
            }
            parts::report(frame.0);
            #[cfg(target_os = "linux")]
            if let Some(q) = &began.1.0 {
                if let Some(ns) = q.elapsed {
                    let runq = ns as f64 / 1e6;
                    let residual = main - main_cpu - runq;
                    info!("sync runq: frame {} main runnable {runq:.3} ms, residual {residual:.3} ms", frame.0);
                } else {
                    info!("sync runq: frame {} unavailable", frame.0);
                }
            }
        }
    }
    window.frame_end = Some(now);
    window.frame_swapchain = sc_now;
    let secs = (now - window.since).as_secs_f64();
    if secs < every {
        return;
    }
    let frames = window.frames as f64;
    let (main, main_cpu) = MAIN.take();
    let (hand, hand_cpu) = HAND_OFF.take();
    let (ext, ext_cpu) = EXTRACT.take();
    let (render, render_cpu) = RENDER.take();
    let gpu_n = GPU[1].swap(0, Relaxed);
    let gpu = GPU[0].swap(0, Relaxed) as f64 / 1e6 / gpu_n.max(1) as f64;
    let sc = bevy::render::view::SWAPCHAIN_WAITS.totals();
    let (p0, pn0, a0, an0) = window.swapchain;
    let per = |nanos: u64, n: u64| nanos as f64 / 1e6 / n.max(1) as f64;
    let present = per(sc.0 - p0, sc.1 - pn0);
    let acquire = per(sc.2 - a0, sc.3 - an0);
    info!(
        "sync: {secs:.1} s, {} frames ({:.2} ms a frame); main schedule {main:.2} ms (cpu {main_cpu:.2}); hand-off {hand:.2} ms (cpu {hand_cpu:.2}), of it the render world's extract {ext:.2} ms (cpu {ext_cpu:.2}); render schedule {render:.2} ms (cpu {render_cpu:.2}), the window's image taken in {acquire:.2} ms, presented in {present:.2} ms; GPU done {gpu:.2} ms after the frame's submission ({gpu_n} frames)",
        window.frames,
        secs * 1e3 / frames,
    );
    info!("sync slow frames: {} at least {} ms in the window", window.slow, *SLOW_MS);
    *window = Window { upload_frame: frame.0, since: now, frames: 0, swapchain: sc, frame_end: Some(now), frame_swapchain: sc, slow: 0 };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_systems_of_a_frame_are_named() {
        let run = |name: &'static str, applied, us| LongRun { name: bevy::utils::prelude::DebugName::borrowed(name), applied, took: std::time::Duration::from_micros(us) };
        let runs = [run("nvforever::world::stream", false, 1200), run("nvforever::world::stream", true, 900), run("nvforever::world::stream", true, 200), run("bevy_x::a::b<c::d>", false, 5000)];
        assert_eq!(longest(&runs, 2), "a::b 5.0, world::stream 1.2");
        assert_eq!(longest(&runs, 9), "a::b 5.0, world::stream 1.2, apply world::stream 1.1");
        assert_eq!(longest(&[], 3), "");
    }
}
