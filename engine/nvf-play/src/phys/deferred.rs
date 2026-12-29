//! The frame's last physics step off the frame's chain (experimental, #2081; the design in
//! docs/design/frame-rate-audit.md, "Lead 3").
//!
//! - **What**: with the Debug row `phys-step-off-chain` on ([`PhysStepOffChain`]), the
//!   frame's last fixed step (`PhysWorld::step` at the end of `crate::player`'s `step`)
//!   starts on a thread of its own ([`DeferredWorld::step_off_chain`]) instead of in place,
//!   and the frame goes on. The earlier steps of a frame stay in place: each one's character
//!   moves read the world the step before left.
//! - **Results stay bit-identical** [design]: the same steps, in the same order, on the same
//!   world. Only *when* the last one is waited for changes. Every way to the world goes
//!   through [`DeferredWorld`]: reading (`Deref`), changing (`DerefMut`) and dropping it all
//!   wait for a step under way first, so nothing can see a world half stepped, and nothing
//!   reads it before the step ends. No system has to be ordered for this to hold.
//! - **What it buys** depends on the first reader. In today's schedule
//!   `crate::phys::settle_created`, the next system in `crate::player`'s chain, reads the
//!   world at once, so the step is waited for almost straight away. The step leaves the
//!   player system (its timer and its locks on the movement resources) and its wait shows
//!   in the first reader. A frame-time gain needs those readers to run later or read the
//!   last step's world (the design's point 2), which changes when they see the step: that
//!   is not done here.
//! - **Measured**: the wrapper records, for every step it hands off, how long the step took
//!   on its thread, how long the frame went on beside it before the first wait (`overlap`),
//!   how long that wait was, and *where* the first reader is (`#[track_caller]` through the
//!   deref). Every [`REPORT_EVERY`] seconds of steps it logs one line:
//!   `physics: step off the chain: …` with the most frequent first reader, the system to
//!   move next. Tracy shows `phys::step_off_chain` on the step thread and
//!   `phys::step_join` where a reader waits.
//! - **Off** (the default): the step runs in place as before. The wrapper's cost is one
//!   atomic load on each way into the world.
//!
//! A panic in the step on its thread is caught there and raised again by the first reader,
//! so it ends the game as a panic in place would; every later way in panics too, so no
//! reader gets the half-stepped world.
//!
//! # The last step beside the frame's end (`NVF_STEP_BESIDE`, docs/design/frame-rate-audit.md, "Lead 3", point 5)
//!
//! - **Why the row above gains nothing**: a step handed off inside the player's step is
//!   waited for by the next system. Everything that reads or changes the world this frame
//!   comes between the player's step and the end of `Update`; what comes after `Update`
//!   (scenes, transforms, visibility, the frame's last systems, extraction, the next
//!   frame's input) does not touch it.
//! - **What**: so the player's step leaves the frame's last world step **owed**
//!   ([`DeferredWorld::owe_step`]) and [`begin_owed_step`], the first thing after `Update`,
//!   begins it on the step thread. It runs beside the rest of the frame; the first way into
//!   the world in the next frame waits for what is left of it.
//! - **What changes** [design]: the systems of `Update` after the player's step see the
//!   world before the frame's last step, and what they change in it enters that step (today:
//!   the next frame's first). The characters (player and actors: feet, view, body) are moved
//!   before the world step and are as today. Loose bodies (ragdolls, clutter, gore, wrecks,
//!   a grabbed object) are drawn one step later than today. The steps are the same steps in
//!   the same order on the same world, each begun where the step in place would be taken at
//!   that point (`NVF_STEP_BESIDE=0` takes it in the player's step, as before).
//! - **When** ([`engage`]): only while a step is dear and every frame steps. A cheap step
//!   has nothing to gain from the hand-over, and a frame without a step draws the loose
//!   bodies at their newest poses, so mixing the two ways would make them jump back and
//!   forth by a step; they move one step less, once, when this begins and one more when it
//!   ends. A frame in which the player's step does not ask (a menu) ends it as well
//!   ([`DeferredWorld::frame_begins`]). `NVF_STEP_BESIDE=2` asks for it in every stepped
//!   frame (to time it).
//! - **A step thread that is late** costs nothing but the hand-over: a reader that finds
//!   the step not begun takes it over and runs it itself, as the step in place would have
//!   run, and the step thread finds it taken ([`Phase`]).

use bevy::prelude::*;
use fnv_phys::{HitVolume, PhysWorld, PlacedWater, WaterArea};
use std::any::Any;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

/// The settings row's key, INI key too.
pub const KEY: &str = "phys-step-off-chain";

/// The settings row's note, NVForever's own words [design].
pub const NOTE: &str = "Experimental, for testing: the frame's last physics step runs on its own thread. Results stay the same; logs what waits for it. Changes immediately.";

/// Seconds of handed-off steps between two report lines [design: the length of
/// `crate::phys_load`'s report window].
pub const REPORT_EVERY: f64 = 10.0;

/// Whether the frame's last physics step runs off the frame's chain (the Debug row
/// [`KEY`]). Off by default.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PhysStepOffChain(pub bool);

/// The switch for the last step beside the frame's end: `0` is the step in the player's
/// step as before, `2` beside the frame's end in every frame that steps, anything else (and
/// unset) only while steps are dear ([`engage`]).
pub const ENV: &str = "NVF_STEP_BESIDE";

/// A step's mean cost, seconds, from which the frame's last step goes beside the frame's
/// end, and under which it comes back [design: the hand-over wakes a thread (tens of
/// microseconds when a core is free) and moves the world's memory to another core and
/// back, so a step of a few tenths of a millisecond, as in ordinary play, gains nothing;
/// a battle's steps take 4 to 9 ms. Two thresholds, so a cost near one does not flip it].
pub const DEAR_ON_SECS: f32 = 0.0015;
/// The mean cost under which the last step comes back into the player's step ([`DEAR_ON_SECS`]).
pub const DEAR_OFF_SECS: f32 = 0.001;

/// Frames in a row that each stepped, at a dear mean cost, before the last step goes beside
/// the frame's end [design: about a second of a battle's frames. One slow step (a thread
/// that lost its core) lifts the mean for a few steps only and so begins nothing, in the
/// game or in a test; a frame rate that hovers at the physics rate changes the way at most
/// about once a second, and each change shifts the loose bodies by one step once].
pub const STEPPED_FRAMES: u32 = 60;

/// How much of each new step's cost enters the running mean ([`Gate::note_cost`]).
const MEAN_SHARE: f32 = 0.125;

/// When the frame's last step runs beside the frame's end ([`ENV`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BesideMode {
    /// Never: every step in the player's step (`NVF_STEP_BESIDE=0`).
    Never,
    /// While steps are dear and every frame steps (the default).
    WhenDear,
    /// In every frame that steps (`NVF_STEP_BESIDE=2`, to time it).
    Always,
}

impl BesideMode {
    fn of(val: Option<&str>) -> BesideMode {
        match val.map(str::trim) {
            Some("0") => BesideMode::Never,
            Some("2") => BesideMode::Always,
            _ => BesideMode::WhenDear,
        }
    }

    /// What [`ENV`] asks for, read once.
    pub fn from_env() -> BesideMode {
        static MODE: OnceLock<BesideMode> = OnceLock::new();
        *MODE.get_or_init(|| {
            let val = std::env::var(ENV).ok();
            let mode = BesideMode::of(val.as_deref());
            if let Some(v) = val {
                info!("{ENV}={v}: the frame's last physics step beside the frame's end: {mode:?}");
            }
            mode
        })
    }
}

/// Whether the frame's last step runs beside the frame's end: the frames in a row that
/// stepped at a dear cost so far (this one counted) and the answer, from those before
/// (`run`), the answer of the frame before (`engaged`), this frame's `steps` and a step's
/// mean cost.
fn engage(mode: BesideMode, run: u32, engaged: bool, steps: u32, mean_secs: f32) -> (u32, bool) {
    if steps == 0 {
        // Nothing to hand over, and this frame draws the loose bodies at their newest
        // poses: the frames after it go on in that way until it pays again.
        return (0, false);
    }
    let dear = mean_secs >= if engaged { DEAR_OFF_SECS } else { DEAR_ON_SECS };
    match mode {
        BesideMode::Never => (0, false),
        BesideMode::Always => (run.saturating_add(1), true),
        BesideMode::WhenDear if !dear => (0, false),
        BesideMode::WhenDear => {
            let run = run.saturating_add(1);
            (run, engaged || run >= STEPPED_FRAMES)
        }
    }
}

/// Where a handed-off step is.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// None handed off, or the last one is over.
    #[default]
    Idle,
    /// Handed off and not begun: the step thread begins it when it wakes, or the first
    /// reader takes it over and runs it itself, whoever finds it so first.
    Queued,
    /// The step thread, or the reader that took it over, is in the world.
    Running,
}

/// What the step thread and the readers share about one step under way.
#[derive(Default)]
struct State {
    /// Where the handed-off step is; while it is `Running` its runner holds the world.
    phase: Phase,
    /// A panic in the step, for the first reader to raise again.
    panic: Option<Box<dyn Any + Send>>,
    /// The step panicked: the world may be half stepped, so it is never handed out again
    /// (every later way in panics too, `pending` stays set to send them here).
    poisoned: bool,
    /// When the step was handed off, and what it took on its thread.
    handed: Option<Instant>,
    step_secs: f64,
}

/// The step thread's and the readers' meeting point, one per [`DeferredWorld`].
#[derive(Default)]
struct Gate {
    /// A step was handed off and nobody has waited for it yet: the readers' fast path.
    /// Set before the step is handed over; cleared only once the step thread let go of the
    /// world (under `state`'s lock), so a reader that finds it clear sees the whole step.
    pending: AtomicBool,
    state: Mutex<State>,
    done: Condvar,
    stats: Mutex<Stats>,
    /// The last step waited for: its time on the step thread, until taken
    /// ([`DeferredWorld::take_step_secs`]).
    last_step: Mutex<Option<f64>>,
    /// The step's length (`PhysParams::dt`, `f32` bits) as of the hand-off, which the step
    /// does not change: told without waiting ([`DeferredWorld::step_len`]).
    dt_bits: AtomicU32,
    /// A running mean of a step's cost, seconds (`f32` bits; 0 before the first step).
    mean_bits: AtomicU32,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One more step's cost into the running mean.
    fn note_cost(&self, secs: f64) {
        let (old, new) = (f32::from_bits(self.mean_bits.load(Ordering::Relaxed)), secs as f32);
        let mean = if old > 0.0 { old + (new - old) * MEAN_SHARE } else { new };
        self.mean_bits.store(mean.to_bits(), Ordering::Relaxed);
    }

    /// The step that began at `began` is over: its runner lets go of the world and wakes
    /// whoever waits for it.
    fn finish(&self, began: Instant, result: std::thread::Result<()>) {
        let mut s = self.lock();
        s.phase = Phase::Idle;
        s.step_secs = began.elapsed().as_secs_f64();
        if let Err(p) = result {
            s.panic = Some(p);
            s.poisoned = true;
        }
        drop(s);
        self.done.notify_all();
    }
}

/// Sums over one report window.
#[derive(Default)]
struct Stats {
    steps: u32,
    step_secs: f64,
    overlap_secs: f64,
    wait_secs: f64,
    /// Steps already over when first read (no wait at all).
    unwaited: u32,
    /// Steps the first reader took over and ran itself: the step thread had not begun.
    here: u32,
    first_readers: HashMap<&'static Location<'static>, u32>,
}

impl Stats {
    /// The report line, once the window holds [`REPORT_EVERY`] seconds of steps.
    fn report(&mut self, dt: f32) -> Option<String> {
        if self.steps == 0 || f64::from(self.steps) * f64::from(dt) < REPORT_EVERY {
            return None;
        }
        let n = f64::from(self.steps);
        // The places read first, the most frequent first: the next ones to move.
        let mut readers: Vec<(&'static Location<'static>, u32)> = self.first_readers.iter().map(|(at, n)| (*at, *n)).collect();
        readers.sort_unstable_by_key(|&(at, n)| (std::cmp::Reverse(n), at.file(), at.line()));
        let (top, count) = readers.first().map(|&(at, n)| (format!("{}:{}", at.file(), at.line()), n)).unwrap_or_default();
        let mut then = String::new();
        for &(at, n) in readers.iter().skip(1).take(2) {
            use std::fmt::Write as _;
            let _ = write!(then, ", then {}:{} ({n})", at.file(), at.line());
        }
        let line = format!(
            "physics: step off the chain: {} steps, {:.3} ms a step on its thread, the frame went on {:.3} ms beside it, then waited {:.3} ms ({} not waited for, {} run by the reader itself); first reader most often {top} ({count} of {}){then}, {} places in all",
            self.steps,
            self.step_secs / n * 1e3,
            self.overlap_secs / n * 1e3,
            self.wait_secs / n * 1e3,
            self.unwaited,
            self.here,
            self.steps,
            self.first_readers.len(),
        );
        *self = Stats::default();
        Some(line)
    }
}

/// A step handed to the step thread: the world (owned by a [`DeferredWorld`], which waits
/// for the step before it lets anyone near the world or frees it) and its gate.
struct Job {
    world: WorldPtr,
    gate: Arc<Gate>,
}

struct WorldPtr(NonNull<PhysWorld>);

// SAFETY: the pointer is the `DeferredWorld`'s heap world; while the job runs nothing else
// touches it (every access waits on the gate) and `PhysWorld` is `Send`.
unsafe impl Send for WorldPtr {}

/// The step thread, started with the first handed-off step; `None` if it could not start
/// (the steps then run in place).
fn step_thread() -> Option<&'static Mutex<Sender<Job>>> {
    static THREAD: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();
    THREAD
        .get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            let spawned = std::thread::Builder::new().name("nvf-phys-step".into()).spawn(move || {
                while let Ok(job) = rx.recv() {
                    {
                        // Not begun by anyone yet, or it is not this thread's: a reader got
                        // there first and ran it, or its world was dropped (the pointer is
                        // then not used). A job only says "a step may wait": the step this
                        // thread begins is the one queued now.
                        let mut s = job.gate.lock();
                        if s.phase != Phase::Queued {
                            continue;
                        }
                        s.phase = Phase::Running;
                    }
                    let began = Instant::now();
                    let result = {
                        let _span = info_span!("phys::step_off_chain").entered();
                        // SAFETY: see `WorldPtr`; the world outlives the step because its owner
                        // waits for a `Running` step to end before it frees it.
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { (*job.world.0.as_ptr()).step() }))
                    };
                    job.gate.finish(began, result);
                }
            });
            match spawned {
                Ok(_) => Some(Mutex::new(tx)),
                Err(e) => {
                    warn!("physics: the step thread did not start ({e}): steps stay on the frame's chain");
                    None
                }
            }
        })
        .as_ref()
}

/// The physics world, which a step may be running on another thread
/// ([`DeferredWorld::step_off_chain`]): every way in waits for it first.
pub struct DeferredWorld {
    /// The world, on the heap so its address holds while the wrapper moves (`PhysState`s
    /// are swapped whole at a seamless crossing); owned (`Box::into_raw`), freed in `Drop`.
    world: NonNull<PhysWorld>,
    gate: Arc<Gate>,
    /// The frame's last step is owed: left out by the player's step, to be begun after the
    /// frame's last system that touches the world ([`DeferredWorld::owe_step`]).
    owed: bool,
    /// When the last step is left owed ([`ENV`]), the frames in a row that stepped and
    /// whether the frame before left its last step owed ([`engage`]).
    beside: BesideMode,
    stepped_run: u32,
    engaged: bool,
    /// The player's step asked this frame whether its last step is to be left owed
    /// ([`DeferredWorld::beside_this_frame`]); see [`DeferredWorld::frame_begins`].
    asked: bool,
    /// The water's surfaces and placed volumes as of the last hand-off, which a step does
    /// not change: told without waiting while it runs ([`DeferredWorld::water_surface_for_now`])
    /// to nvforever's under-water check, which asks in every frame after `Update`.
    water_cells: Vec<(WaterArea, f32)>,
    water_placed: Vec<PlacedWater>,
    /// The actors' hit volumes as of the last hand-off, which a step does not move either
    /// ([`DeferredWorld::hit_volumes_now`]), for nvforever's large actors' shadows.
    hit_volumes: Vec<HitVolume>,
}

// SAFETY: `PhysWorld` is `Send` and `Sync` (it lives in a Bevy resource); the gate keeps the
// step thread's use of the world apart from everyone else's.
unsafe impl Send for DeferredWorld {}
unsafe impl Sync for DeferredWorld {}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<PhysWorld>();
};

impl DeferredWorld {
    pub fn new(world: PhysWorld) -> DeferredWorld {
        DeferredWorld { world: NonNull::from(Box::leak(Box::new(world))), gate: Arc::default(), owed: false, beside: BesideMode::from_env(), stepped_run: 0, engaged: false, asked: false, water_cells: Vec::new(), water_placed: Vec::new(), hit_volumes: Vec::new() }
    }

    /// Another way than [`ENV`]'s for this world (tests).
    pub fn set_beside(&mut self, mode: BesideMode) {
        self.beside = mode;
    }

    /// A step's mean cost so far, seconds: the steps taken here ([`DeferredWorld::step_here`])
    /// and those waited for; 0 before the first.
    pub fn mean_step_secs(&self) -> f32 {
        f32::from_bits(self.gate.mean_bits.load(Ordering::Relaxed))
    }

    /// The step's length, seconds (`PhysParams::dt`), without waiting for a step under way:
    /// the step does not change it, and what is drawn between the steps asks for it in
    /// every frame (`PhysState::draw_alpha`).
    pub fn step_len(&self) -> f32 {
        if self.gate.pending.load(Ordering::Acquire) {
            f32::from_bits(self.gate.dt_bits.load(Ordering::Relaxed))
        } else {
            // SAFETY: no step is under way (`pending` is clear), and a new one needs `&mut self`.
            unsafe { self.world.as_ref() }.params.dt
        }
    }

    /// [`PhysWorld::placed_water`] without waiting for a step under way: the step does not
    /// change the water, so while one runs the volumes as of its hand-off are told.
    pub fn placed_water_now(&self) -> Vec<PlacedWater> {
        if self.gate.pending.load(Ordering::Acquire) {
            self.water_placed.clone()
        } else {
            // SAFETY: as in `step_len`.
            unsafe { self.world.as_ref() }.placed_water().copied().collect()
        }
    }

    /// [`PhysWorld::water_surface_for`] without waiting for a step under way, by its rule:
    /// an interior's water, else the highest placed volume the point is over or in, else
    /// the exterior square's.
    pub fn water_surface_for_now(&self, p: [f32; 3]) -> Option<f32> {
        if !self.gate.pending.load(Ordering::Acquire) {
            // SAFETY: as in `step_len`.
            return unsafe { self.world.as_ref() }.water_surface_for(p);
        }
        if let Some(&(_, surface)) = self.water_cells.iter().find(|(area, _)| *area == WaterArea::Interior) {
            return Some(surface);
        }
        let placed = self.water_placed.iter().filter(|w| w.holds_below(p)).map(|w| w.surface).reduce(|a, b| if b > a { b } else { a });
        placed.or_else(|| self.water_cells.iter().find(|(area, _)| area.contains(p[0], p[1])).map(|&(_, surface)| surface))
    }

    /// Every actor's hit volume ([`PhysWorld::actor_volume`]) without waiting for a step under
    /// way: they follow the drawn bones, which a step does not move, so while one runs the
    /// volumes as of its hand-off are told.
    pub fn hit_volumes_now(&self) -> impl Iterator<Item = HitVolume> + '_ {
        let under_way = self.gate.pending.load(Ordering::Acquire);
        let kept = if under_way { self.hit_volumes.as_slice() } else { &[] };
        // SAFETY: as in `step_len`; the borrow of `self` keeps a new step off while it is read.
        let world = if under_way { None } else { Some(unsafe { self.world.as_ref() }) };
        kept.iter().copied().chain(world.into_iter().flat_map(|w| w.actor_volumes().filter_map(|id| w.actor_volume(id))))
    }

    /// Advance one fixed step here, timed for the mean cost of a step.
    pub fn step_here(&mut self) {
        let began = Instant::now();
        self.step();
        self.gate.note_cost(began.elapsed().as_secs_f64());
    }

    /// Whether the last of this frame's `steps` is to be left owed to the frame's end
    /// ([`engage`]); asked once a frame, by the player's step.
    pub fn beside_this_frame(&mut self, steps: u32) -> bool {
        self.asked = true;
        let (run, engaged) = engage(self.beside, self.stepped_run, self.engaged, steps, self.mean_step_secs());
        self.engaged_now(run, engaged);
        self.engaged
    }

    /// The player's step begins a frame. A frame before in which it never asked
    /// ([`DeferredWorld::beside_this_frame`]: a menu, no ground loaded underfoot, the player
    /// held by furniture or moved through everything) left no step owed, so it drew the
    /// loose bodies at their newest poses as a frame without a step does: it ends the mode
    /// in the same way, and the frames after it do not go back a step.
    pub fn frame_begins(&mut self) {
        if !std::mem::take(&mut self.asked) {
            self.engaged_now(0, false);
        }
    }

    fn engaged_now(&mut self, run: u32, engaged: bool) {
        let was = std::mem::replace(&mut self.engaged, engaged);
        self.stepped_run = run;
        if engaged != was && self.beside == BesideMode::WhenDear {
            info!("physics: the frame's last step {} (a step takes {:.2} ms)", if engaged { "now runs beside the frame's end" } else { "is taken in the player's step again" }, self.mean_step_secs() * 1e3);
        }
    }

    /// Whether a step is owed ([`DeferredWorld::owe_step`]) and not begun.
    pub fn owes(&self) -> bool {
        self.owed
    }

    /// Leave one step owed: the world stays as it is, for the rest of the frame to read and
    /// change, until [`DeferredWorld::begin_owed`] or [`DeferredWorld::settle_owed`]. One at
    /// a time: a step still owed is taken first, in its turn.
    pub fn owe_step(&mut self) {
        self.settle_owed();
        self.owed = true;
    }

    /// Take a step owed here and now; whether there was one. For whoever must not leave it
    /// behind: the next frame's steps when nothing began it, a world that leaves the game's
    /// hands (`PhysState::swap_place`).
    pub fn settle_owed(&mut self) -> bool {
        if !std::mem::take(&mut self.owed) {
            return false;
        }
        self.step_here();
        true
    }

    /// Begin a step owed on the step thread ([`DeferredWorld::step_off_chain`]); whether
    /// there was one.
    #[track_caller]
    pub fn begin_owed(&mut self) -> bool {
        if !std::mem::take(&mut self.owed) {
            return false;
        }
        self.step_off_chain();
        true
    }

    /// A step is handed off: nobody has begun it, and the next way in waits for it or
    /// takes it over.
    fn queue(&mut self) {
        let dt = self.params.dt;
        self.gate.dt_bits.store(dt.to_bits(), Ordering::Relaxed);
        // The water for those who ask while the step runs, in the storage kept for it.
        let (mut cells, mut placed) = (std::mem::take(&mut self.water_cells), std::mem::take(&mut self.water_placed));
        cells.clear();
        placed.clear();
        cells.extend(self.water());
        placed.extend(self.placed_water().copied());
        (self.water_cells, self.water_placed) = (cells, placed);
        let mut volumes = std::mem::take(&mut self.hit_volumes);
        volumes.clear();
        volumes.extend(self.actor_volumes().filter_map(|id| self.actor_volume(id)));
        self.hit_volumes = volumes;
        {
            let mut s = self.gate.lock();
            s.phase = Phase::Queued;
            s.panic = None;
            s.handed = Some(Instant::now());
        }
        self.gate.pending.store(true, Ordering::Release);
    }

    /// Whether a handed-off step has not been waited for yet.
    pub fn pending(&self) -> bool {
        self.gate.pending.load(Ordering::Acquire)
    }

    /// Wait for a step under way, if any. `at`: where the reader is, for the report.
    #[inline]
    fn settle(&self, at: &'static Location<'static>) {
        if self.gate.pending.load(Ordering::Acquire) {
            self.join(at);
        }
    }

    #[cold]
    #[inline(never)]
    fn join(&self, at: &'static Location<'static>) {
        let began = Instant::now();
        let mut s = self.gate.lock();
        let (mut waited, mut here) = (false, false);
        if s.phase == Phase::Queued {
            // The step thread has not begun (not woken yet: every core is busy): this
            // reader runs the step itself, as the step in place would have run, instead
            // of sleeping until a thread woken late has done it. The step thread finds it
            // taken. Other readers wait for this one as they would for the thread.
            s.phase = Phase::Running;
            drop(s);
            here = true;
            let result = {
                let _span = info_span!("phys::step_here").entered();
                // SAFETY: the step is this reader's alone (`Running`, taken under the lock):
                // the step thread leaves it, every other way in waits for it to end, and no
                // borrow of the world from before the hand-off is left (it took `&mut self`).
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { (*self.world.as_ptr()).step() }))
            };
            self.gate.finish(began, result);
            s = self.gate.lock();
        }
        if s.phase == Phase::Running {
            waited = true;
            let _span = info_span!("phys::step_join").entered();
            while s.phase == Phase::Running {
                s = self.gate.done.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
        }
        if s.poisoned {
            // The step panicked: the first reader raises its panic, every later one panics
            // as well; `pending` stays set, so nobody gets the half-stepped world.
            let panic = s.panic.take();
            drop(s);
            match panic {
                Some(p) => std::panic::resume_unwind(p),
                None => panic!("physics: the step off the chain panicked; the world is not used after it"),
            }
        }
        // Another reader may have waited for this step while this one took the lock.
        if !self.gate.pending.load(Ordering::Acquire) {
            return;
        }
        let (handed, step_secs) = (s.handed.take(), s.step_secs);
        self.gate.pending.store(false, Ordering::Release);
        drop(s);
        self.gate.note_cost(step_secs);
        *self.gate.last_step.lock().unwrap_or_else(PoisonError::into_inner) = Some(step_secs);
        let mut st = self.gate.stats.lock().unwrap_or_else(PoisonError::into_inner);
        st.steps += 1;
        st.step_secs += step_secs;
        st.overlap_secs += handed.map_or(0.0, |h| began.saturating_duration_since(h).as_secs_f64());
        st.wait_secs += began.elapsed().as_secs_f64();
        st.unwaited += u32::from(!waited && !here);
        st.here += u32::from(here);
        *st.first_readers.entry(at).or_default() += 1;
    }

    /// The time on the step thread of the last step off the chain, once (waiting for a step
    /// under way first). The player's step does not time that step, so the physics rate's
    /// guard (`crate::phys_rate::PhysRate::frame_secs`) gets it from here.
    #[track_caller]
    pub fn take_step_secs(&self) -> Option<f64> {
        self.settle(Location::caller());
        self.gate.last_step.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Advance one fixed step on the step thread and return at once. The next way into the
    /// world waits for it, or runs it itself if the step thread has not begun it by then.
    /// With no step thread, the step runs here.
    #[track_caller]
    pub fn step_off_chain(&mut self) {
        let at = Location::caller();
        self.settle(at);
        // The window's report, from the steps waited for so far.
        let dt = self.params.dt;
        if let Some(line) = self.gate.stats.lock().unwrap_or_else(PoisonError::into_inner).report(dt) {
            info!("{line}");
        }
        let Some(thread) = step_thread() else {
            self.step_here();
            return;
        };
        self.queue();
        let job = Job { world: WorldPtr(self.world), gate: self.gate.clone() };
        let sent = thread.lock().unwrap_or_else(PoisonError::into_inner).send(job);
        if sent.is_err() {
            // The step thread is gone: the step stays queued, and the first reader runs it.
            warn!("physics: the step thread stopped: this step runs where the world is next read");
        }
    }
}

impl From<PhysWorld> for DeferredWorld {
    fn from(world: PhysWorld) -> Self {
        DeferredWorld::new(world)
    }
}

impl Deref for DeferredWorld {
    type Target = PhysWorld;

    #[inline]
    #[track_caller]
    fn deref(&self) -> &PhysWorld {
        self.settle(Location::caller());
        // SAFETY: no step is under way (just waited for), and a new one needs `&mut self`.
        unsafe { self.world.as_ref() }
    }
}

impl DerefMut for DeferredWorld {
    #[inline]
    #[track_caller]
    fn deref_mut(&mut self) -> &mut PhysWorld {
        self.settle(Location::caller());
        // SAFETY: as in `deref`, and `&mut self` is exclusive.
        unsafe { self.world.as_mut() }
    }
}

impl Drop for DeferredWorld {
    fn drop(&mut self) {
        // A step handed off and not begun never will be: the step thread finds it taken,
        // and nobody is left to read the world it would have made. (A step owed and not
        // handed off is dropped with the world in the same way.)
        let mut s = self.gate.lock();
        if s.phase == Phase::Queued {
            s.phase = Phase::Idle;
        }
        // Wait for a step under way: its runner holds the world until then.
        while s.phase == Phase::Running {
            s = self.gate.done.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
        let panic = s.panic.take();
        drop(s);
        // SAFETY: made by `Box::leak` in `new`, freed once, nobody else holds it now.
        drop(unsafe { Box::from_raw(self.world.as_ptr()) });
        if let Some(p) = panic.filter(|_| !std::thread::panicking()) {
            std::panic::resume_unwind(p);
        }
    }
}

/// Begins the step the player's step left owed (`crate::player`'s `step`,
/// [`DeferredWorld::owe_step`]): in `SpawnScene`, the first schedule after `Update`, so every
/// system of `Update` has read and changed the world before it and none of them waits. The
/// step then runs beside the scenes, the transforms, the frame's last systems and the
/// extraction; the next frame's first way into the world waits for the rest of it.
pub(crate) fn begin_owed_step(phys: Option<ResMut<super::PhysState>>) {
    let Some(mut phys) = phys else { return };
    // Asked without changing: a frame that owes nothing does not mark the state changed.
    if !phys.world.owes() {
        return;
    }
    let _span = info_span!("phys::world_step_begin").entered();
    phys.world.begin_owed();
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnv_phys::gore::GoreStart;
    use fnv_phys::PhysParams;

    fn world() -> PhysWorld {
        PhysWorld::new(PhysParams { dt: 1.0 / 60.0, ..Default::default() })
    }

    /// Steps off the chain count and time exactly as steps in place, whatever reads first.
    #[test]
    fn a_step_off_the_chain_is_the_step_in_place() {
        let mut here = world();
        let mut off = DeferredWorld::new(world());
        for _ in 0..5 {
            here.step();
            off.step_off_chain();
        }
        assert_eq!((off.steps(), off.stepped_secs()), (here.steps(), here.stepped_secs()));
        assert!(!off.pending(), "the read waited for the step");
    }

    /// The first reader is recorded where it reads, once per step.
    #[test]
    fn the_first_reader_is_recorded_once_per_step() {
        let mut off = DeferredWorld::new(world());
        off.step_off_chain();
        let _ = off.steps();
        let _ = off.steps();
        let st = off.gate.stats.lock().unwrap();
        assert_eq!(st.steps, 1);
        assert_eq!(st.first_readers.values().sum::<u32>(), 1);
        assert!(st.first_readers.keys().all(|at| at.file().ends_with("deferred.rs")));
    }

    /// Dropping (or moving) the wrapper with a step under way waits for it.
    #[test]
    fn a_world_moved_or_dropped_mid_step_waits_for_it() {
        let mut a = DeferredWorld::new(world());
        let mut b = DeferredWorld::new(world());
        a.step_off_chain();
        std::mem::swap(&mut a, &mut b);
        assert_eq!((a.steps(), b.steps()), (0, 1));
        b.step_off_chain();
        drop(b);
    }

    /// The report waits for its window and names the place read first most often.
    #[test]
    fn the_report_names_the_most_frequent_first_reader() {
        let mut st = Stats::default();
        assert_eq!(st.report(1.0 / 60.0), None);
        let here = Location::caller();
        st.steps = 600;
        st.first_readers.insert(here, 600);
        let line = st.report(1.0 / 60.0).expect("ten seconds of steps");
        assert!(line.contains(&format!("{}:{} (600 of 600)", here.file(), here.line())), "{line}");
        assert_eq!(st.steps, 0, "a new window");
    }

    /// A floor and three pieces that fall on it and on each other (made-up values).
    fn pile() -> PhysWorld {
        let mut w = world();
        w.add_static_box(1, [0.0, 0.0, -10.0], [500.0, 500.0, 10.0]);
        for (id, up) in [(0u32, 0.0f32), (1, 1.0), (2, 2.0)] {
            w.add_gore(&GoreStart {
                id,
                actor: 0x14,
                translation: [up * 3.0, 0.0, 40.0 + up * 25.0],
                rotation: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                half_extents: [6.0, 5.0, 4.0],
                center: [0.0; 3],
                linvel: [10.0 - up * 10.0, 0.0, 0.0],
                angvel: [0.0, 1.0, 0.5],
                mass: 2.0,
            });
        }
        w
    }

    fn pieces(w: &PhysWorld) -> Vec<Option<fnv_phys::world::BodyState>> {
        (0..3).map(|id| w.gore_state(id)).collect()
    }

    /// Frames of one and two steps with a shove now and then: with each frame's last step
    /// owed and begun after the frame's own changes, the world goes through the very states
    /// it goes through with that step taken in place at the same point, whether the step
    /// thread runs it or the first reader takes it over. The frame's readers see the world
    /// before the owed step.
    #[test]
    fn steps_beside_the_frames_end_leave_the_world_as_steps_in_place() {
        let mut here = pile();
        let mut beside = DeferredWorld::new(pile());
        let mut taken = DeferredWorld::new(pile());
        for frame in 0..90u32 {
            let steps = 1 + frame % 2;
            for i in 0..steps {
                if i + 1 < steps {
                    here.step();
                    beside.step_here();
                    taken.step_here();
                } else {
                    beside.owe_step();
                    taken.owe_step();
                }
            }
            // The rest of the frame: it reads the world before the owed step and changes it.
            assert!(beside.owes() && !beside.pending());
            assert_eq!(pieces(&beside), pieces(&here), "frame {frame}: before the owed step");
            if frame % 7 == 3 {
                let dv = [30.0, -20.0, 120.0];
                assert!(here.push_gore(1, dv) && beside.push_gore(1, dv) && taken.push_gore(1, dv));
            }
            // The frame's end: the owed step, in place for the comparison.
            here.step();
            assert!(beside.begin_owed());
            // Handed off and never begun by the step thread: the first reader takes it.
            taken.owed = false;
            taken.queue();
            // The next frame's first readers.
            assert_eq!(pieces(&beside), pieces(&here), "frame {frame}");
            assert_eq!(pieces(&taken), pieces(&here), "frame {frame}: taken over");
            assert_eq!(beside.drawn_gore_state(0, 0.5), here.drawn_gore_state(0, 0.5), "frame {frame}: as drawn");
        }
        assert_eq!((beside.steps(), beside.stepped_secs()), (here.steps(), here.stepped_secs()));
        assert_eq!((taken.steps(), taken.stepped_secs()), (here.steps(), here.stepped_secs()));
        assert_eq!(here.steps(), 135, "45 frames of one step and 45 of two");
        assert_ne!(pieces(&here), pieces(&pile()), "the pieces moved");
        assert_eq!(taken.gate.stats.lock().unwrap().here, 90, "every last step was the reader's");
    }

    /// A reader that finds the step not begun runs it itself and does not wait for the
    /// step thread; a job that reaches the thread afterwards steps nothing.
    #[test]
    fn a_reader_takes_over_a_step_the_thread_has_not_begun() {
        let mut off = DeferredWorld::new(world());
        off.queue();
        assert!(off.pending());
        assert_eq!(off.steps(), 1, "the reader stepped it");
        assert!(!off.pending());
        {
            let st = off.gate.stats.lock().unwrap();
            assert_eq!((st.steps, st.here, st.unwaited), (1, 1, 0));
        }
        // The job for that step, late: the thread finds nothing queued. Then a step of its own.
        let late = Job { world: WorldPtr(off.world), gate: off.gate.clone() };
        step_thread().expect("the step thread").lock().unwrap().send(late).expect("sent");
        off.step_off_chain();
        assert_eq!(off.steps(), 2, "one step for each hand-off, whoever ran it");
    }

    /// A step owed is taken once: where it is begun, where it is settled, or before the
    /// next one is owed; dropped with its world, it is not taken at all.
    #[test]
    fn an_owed_step_is_taken_once() {
        let mut w = DeferredWorld::new(world());
        w.owe_step();
        assert!(w.owes());
        assert_eq!(w.steps(), 0, "the world before the owed step");
        assert!(w.settle_owed());
        assert_eq!(w.steps(), 1);
        assert!(!w.owes() && !w.settle_owed() && !w.begin_owed(), "nothing owed twice");
        assert_eq!(w.steps(), 1);
        w.owe_step();
        w.owe_step();
        assert_eq!(w.steps(), 2, "the second takes the first in its turn");
        assert!(w.begin_owed());
        assert_eq!(w.steps(), 3);
        w.owe_step();
        drop(w);
    }

    /// The last step goes beside the frame's end only while steps are dear and every frame
    /// steps, and `NVF_STEP_BESIDE=0` keeps it in the player's step.
    #[test]
    fn the_last_step_goes_beside_only_while_steps_are_dear() {
        use BesideMode::{Always, Never, WhenDear};
        assert_eq!(engage(Never, 500, true, 2, 0.01), (0, false));
        assert_eq!(engage(Always, 0, false, 1, 0.0), (1, true));
        assert_eq!(engage(Always, 9, true, 0, 0.01), (0, false), "a frame without a step owes none");
        // A dear step is not enough: every frame must have stepped at that cost for a while.
        assert_eq!(engage(WhenDear, 5, false, 1, 0.005), (6, false));
        assert_eq!(engage(WhenDear, STEPPED_FRAMES - 1, false, 1, 0.005), (STEPPED_FRAMES, true));
        // Cheap steps: never, and the count starts again (one slow step begins nothing).
        assert_eq!(engage(WhenDear, STEPPED_FRAMES - 1, false, 1, 0.0005), (0, false));
        assert_eq!(engage(WhenDear, 1000, true, 1, 0.0005), (0, false));
        // Between the two thresholds it stays as it was.
        let between = (DEAR_ON_SECS + DEAR_OFF_SECS) / 2.0;
        assert!(engage(WhenDear, 1000, true, 1, between).1);
        assert!(!engage(WhenDear, 1000, false, 1, between).1);
        // A frame without a step ends it, and the count starts again.
        assert_eq!(engage(WhenDear, 1000, true, 0, 0.005), (0, false));

        assert_eq!(BesideMode::of(Some("0")), Never);
        assert_eq!(BesideMode::of(Some(" 0 ")), Never);
        assert_eq!(BesideMode::of(Some("2")), Always);
        assert_eq!(BesideMode::of(Some("1")), WhenDear);
        assert_eq!(BesideMode::of(None), WhenDear);

        // The world's own answer, from the cost of its steps.
        let mut w = DeferredWorld::new(world());
        w.set_beside(WhenDear);
        w.gate.note_cost(0.006);
        assert_eq!(w.mean_step_secs(), 0.006f64 as f32);
        for frame in 1..STEPPED_FRAMES {
            assert!(!w.beside_this_frame(1), "frame {frame}");
        }
        assert!(w.beside_this_frame(2));
        assert!(!w.beside_this_frame(0) && !w.beside_this_frame(1), "after a frame without a step");
        w.set_beside(Never);
        w.stepped_run = 1000;
        assert!(!w.beside_this_frame(1));
        // A frame in which the player's step never asked (a menu) ends it too, when the
        // next frame begins.
        w.set_beside(Always);
        assert!(w.beside_this_frame(1));
        w.frame_begins();
        assert!(w.engaged, "the frame before asked");
        w.frame_begins();
        assert!(!w.engaged && w.stepped_run == 0, "the frame before did not");
    }

    /// The water is told while a step is under way as the world tells it, without waiting.
    #[test]
    fn the_water_does_not_wait_for_the_step() {
        let (over, beside) = ([10.0, 10.0, 0.0], [-10.0, 10.0, 0.0]);
        let mut off = DeferredWorld::new(world());
        off.set_water(WaterArea::Exterior(0, 0), Some(50.0));
        let told = (off.water_surface_for_now(over), off.water_surface_for_now(beside), off.placed_water_now());
        assert_eq!((told.0, told.1), (Some(50.0), None));
        assert_eq!((off.water_surface_for(over), off.water_surface_for(beside)), (told.0, told.1));
        off.queue();
        assert_eq!((off.water_surface_for_now(over), off.water_surface_for_now(beside), off.placed_water_now()), told);
        assert!(off.pending(), "asking for the water did not take the step");
        // An interior's water holds everywhere.
        let mut inside = DeferredWorld::new(world());
        inside.set_water(WaterArea::Interior, Some(7.0));
        inside.queue();
        assert_eq!(inside.water_surface_for_now([90_000.0, -5.0, -300.0]), Some(7.0));
        assert!(inside.pending());
        assert_eq!(inside.water_surface_for([90_000.0, -5.0, -300.0]), Some(7.0));
    }

    /// The actors' hit volumes are told while a step is under way, as they were handed off,
    /// without waiting for it.
    #[test]
    fn the_hit_volumes_do_not_wait_for_the_step() {
        let mut off = DeferredWorld::new(world());
        let body = |x: f32| HitVolume { feet: [x, 0.0, 0.0], radius: 20.0, height: 700.0, dead: false };
        let told = |off: &DeferredWorld| {
            let mut told: Vec<HitVolume> = off.hit_volumes_now().collect();
            told.sort_by(|a, b| a.feet[0].total_cmp(&b.feet[0]));
            told
        };
        off.set_actor_volume(7, body(1.0));
        off.set_actor_volume(8, body(2.0));
        assert_eq!(told(&off), [body(1.0), body(2.0)]);
        off.queue();
        assert_eq!(told(&off), [body(1.0), body(2.0)]);
        assert!(off.pending(), "asking for the volumes did not take the step");
        assert_eq!((off.actor_volume(7), off.actor_volume(8)), (Some(body(1.0)), Some(body(2.0))), "as after the step");
        // One less at the next hand-off.
        off.remove_actor_volume(7);
        off.queue();
        assert_eq!(told(&off), [body(2.0)]);
        assert!(off.pending());
    }

    /// The step's length is told while a step is under way, without waiting for it.
    #[test]
    fn the_step_length_does_not_wait_for_the_step() {
        let mut off = DeferredWorld::new(world());
        assert_eq!(off.step_len(), 1.0 / 60.0);
        off.queue();
        assert_eq!(off.step_len(), 1.0 / 60.0);
        assert!(off.pending(), "asking for the length did not take the step");
        assert_eq!(off.steps(), 1);
        assert_eq!(off.step_len(), off.params.dt);
    }
}
