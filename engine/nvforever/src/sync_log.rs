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
//! CPU times are the thread's own (`CLOCK_THREAD_CPUTIME_ID`, Linux only; elsewhere they read 0).
//! Without the variable nothing is added to the app.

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
}

impl Acc {
    fn add(&self, began: Span) {
        self.wall.fetch_add(began.at.elapsed().as_nanos() as u64, Relaxed);
        self.cpu.fetch_add(thread_cpu_nanos().saturating_sub(began.cpu), Relaxed);
        self.n.fetch_add(1, Relaxed);
    }

    /// (wall ms, cpu ms) a span since the last take, zeroed.
    fn take(&self) -> (f64, f64) {
        let n = self.n.swap(0, Relaxed).max(1) as f64;
        (self.wall.swap(0, Relaxed) as f64 / 1e6 / n, self.cpu.swap(0, Relaxed) as f64 / 1e6 / n)
    }
}

static MAIN: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0) };
static HAND_OFF: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0) };
static EXTRACT: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0) };
static RENDER: Acc = Acc { wall: AtomicU64::new(0), cpu: AtomicU64::new(0), n: AtomicU64::new(0) };
/// Nanoseconds from submission to done, and the submissions measured.
static GPU: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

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

pub struct SyncLogPlugin;

#[derive(Resource, Default)]
struct MainBegan(Option<Span>);

#[derive(Resource, Default)]
struct RenderBegan(Option<Span>);

/// The window's start and the swapchain totals then.
#[derive(Resource)]
struct Window {
    since: Instant,
    frames: u64,
    swapchain: (u64, u64, u64, u64),
}

impl Plugin for SyncLogPlugin {
    fn build(&self, app: &mut App) {
        if !on() {
            return;
        }
        app.init_resource::<MainBegan>()
            .insert_resource(Window { since: Instant::now(), frames: 0, swapchain: bevy::render::view::SWAPCHAIN_WAITS.totals() })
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
        // The render world's extract, on the main thread inside the hand-off: wrapped here,
        // before pipelined rendering's `cleanup` moves the render app to its thread.
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        let Some(mut extract) = render.take_extract() else { return };
        render.set_extract(move |main_world, render_world| {
            let began = Span::now();
            extract(main_world, render_world);
            EXTRACT.add(began);
        });
    }
}

fn main_begin(mut began: ResMut<MainBegan>) {
    began.0 = Some(Span::now());
}

fn main_end(mut began: ResMut<MainBegan>) {
    if let Some(b) = began.0.take() {
        MAIN.add(b);
    }
}

fn render_begin(mut began: ResMut<RenderBegan>) {
    began.0 = Some(Span::now());
}

fn render_end(mut began: ResMut<RenderBegan>) {
    if let Some(b) = began.0.take() {
        RENDER.add(b);
    }
}

/// After the frame's submission and present: note when the GPU finishes it.
fn gpu_done(queue: Res<RenderQueue>) {
    let submitted = Instant::now();
    queue.on_submitted_work_done(move || {
        GPU[0].fetch_add(submitted.elapsed().as_nanos() as u64, Relaxed);
        GPU[1].fetch_add(1, Relaxed);
    });
}

fn report(mut window: ResMut<Window>) {
    window.frames += 1;
    let Some(every) = *EVERY else { return };
    let now = Instant::now();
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
    let enc = |c: &bevy::render::renderer::MainThreadEncoders| (c.nanos.swap(0, Relaxed) as f64 / 1e6 / frames, c.count.swap(0, Relaxed) as f64 / frames);
    let (finished, finished_n) = enc(&bevy::render::renderer::MAIN_THREAD_ENCODER_FINISH);
    let (blocked, blocked_n) = enc(&bevy::render::renderer::MAIN_THREAD_ENCODER_WAIT);
    info!(
        "sync: {secs:.1} s, {} frames ({:.2} ms a frame); main schedule {main:.2} ms (cpu {main_cpu:.2}); hand-off {hand:.2} ms (cpu {hand_cpu:.2}), of it the render world's extract {ext:.2} ms (cpu {ext_cpu:.2}); render schedule {render:.2} ms (cpu {render_cpu:.2}), the window's image taken in {acquire:.2} ms, presented in {present:.2} ms; GPU done {gpu:.2} ms after the frame's submission ({gpu_n} frames); the main thread finished render encoders {finished:.2} ms a frame ({finished_n:.1}) and waited on them {blocked:.2} ms ({blocked_n:.1})",
        window.frames,
        secs * 1e3 / frames,
    );
    *window = Window { since: now, frames: 0, swapchain: sc };
}
