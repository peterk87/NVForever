//! One budget a frame for the loading work on the main thread, which follows the frame rate
//! (docs/design/streaming-hitches.md §3.3). Both nvf-play (physics cells) and nvforever (its
//! `stream_pace.rs`) take from it.
//!
//! [design] Each streaming job that works on the main thread has a budget a frame: 3 ms
//! of cell spawning, 2 ms of taking models in, 4 ms of actor read-ahead, 4 ms of LOD
//! rebuilds, and counts (distant water surfaces, tree LOD cells, mesh blend clones,
//! residents drawn, references despawned). They were chosen against a 60 fps frame ("about
//! a fifth of a 60 fps frame", world.rs), and each job keeps within its own, but at a cell
//! crossing several have work in the same frame and their budgets add up. At 60 fps that
//! lengthens a frame by a fraction; at 150 fps the same milliseconds are a frame of two or
//! three times the length, and it shows as a stutter.
//!
//! So a budget is read as work per second at the reference rate: at 60 fps or less it is
//! what it was, and above it a frame gets the same share of itself ([`StreamPace::time`],
//! [`StreamPace::count`]). A machine at 150 fps then does as much streaming work a second
//! as one at 60 fps, in slices 0.4 times the size, and nothing loads later than it does at
//! 60 fps. The scale never goes under [`LEAST_SCALE`], and a count never under 1, so every
//! job makes progress each frame.
//!
//! The frame's length is taken without the streaming work itself: each job reports the
//! time it spent ([`StreamPace::spent`]) and the pace follows the median of the recent
//! frames' lengths less that time. Otherwise a stretch of crossings would lengthen the
//! frames, the longer frames raise the budgets, and the budgets lengthen the frames again
//! until they are back at the 60 fps sizes.
//!
//! [design] The jobs also share the frame. A job whose one piece of work cannot be split
//! (a cell's start, a tree LOD step, a LOD rebuild) runs over its budget, and the jobs
//! after it used to take their own in full all the same. Now all of them together get
//! [`FRAME_SHARE`] of the frame's own length: a job is given what is left of that, or its
//! own budget if that is less, and never under [`LEAST_SLICE`] of its own, so one that
//! runs late in the frame still moves every frame. The allowance applies only while the
//! budgets are scaled (see [`PACED_BELOW`]): at 60 fps half the frame (8.3 ms) is less
//! than the budgets' sum (13 ms), so at 60 fps or less every job keeps its whole budget.
//!
//! Whether to follow the frame rate at all is judged by the whole frames, streaming work
//! included, with a margin ([`PACED_BELOW`], about 63 fps): a machine held to 60 fps by
//! vsync keeps every budget whole however much streaming work its frames hold.
//!
//! `NVF_STREAM_PACE=0` keeps the budgets as they were at every frame rate, to compare;
//! `NVF_STREAM_PACE=scale` follows the frame rate without the shared allowance.
//!
//! [design] **What main has done already.** A budget that only counts loading work gives a job
//! its share of a frame that scripts, physics or a fight have made long already. So each
//! job says when it is reached ([`StreamPace::reach`]); how much later that is than it
//! usually is, the loading work before it left out, is taken from the frame's allowance
//! too. And a job whose next piece cannot be split asks first ([`StreamPace::holds`]): in a
//! frame with no room for it, it waits for the next one, at most [`MOST_WAITED`] frames in a
//! row. Nothing the frame needs asks: not the cell under the player, not an actor a script
//! made close by, nothing a script reads in the same frame. `NVF_FRAME_BUDGET=0`: neither.
//!
//! [design] **A door's full black** (`crate::seamless`) hides a frame as a loading screen
//! does. While it is up every budget is [`BLACK_TIMES`] its own, and all the jobs together get
//! [`BLACK_FRAME`]: far less than behind a loading screen (200 ms a frame), as the black is
//! short and its end should come on time. Its frames say nothing of the frame rate, so they
//! are left out of the medians. `NVF_DOOR_HIDDEN=0`: budgets as in play.
//!
//! `NVF_LESS_CPU_STATS=1` logs both: `less cpu, frame budget: ...` every few seconds and
//! `less cpu, door black: ...` as each black ends.
//! This is not a behaviour of the original game.
use bevy::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// [design] The frame length the budgets were chosen against.
pub const REFERENCE_FRAME: f32 = 1.0 / 60.0;
/// [design] The least share of a budget a frame gets (reached at 240 fps), so a very fast
/// machine still streams in useful slices.
pub const LEAST_SCALE: f32 = 0.25;
/// [design] The share of a frame's own length the streaming jobs may take together.
pub const FRAME_SHARE: f32 = 0.5;
/// [design] The least a job gets of its own budget once the frame's allowance is used up.
pub const LEAST_SLICE: f32 = 0.25;
/// [design] The budgets follow the frame rate only while the frames themselves (streaming
/// work included) are shorter than this share of [`REFERENCE_FRAME`]: about 63 fps. A
/// machine held to 60 fps by vsync has 16.7 ms frames whatever its streaming work, and its
/// frames less that work are shorter than 1/60 s; without this margin they would scale its
/// budgets and turn the shared allowance on at 60 fps (#3132 review).
pub const PACED_BELOW: f32 = 0.95;
/// [design] What the loading jobs may take together of a frame at a door's full black.
pub const BLACK_FRAME: Duration = Duration::from_millis(12);
/// [design] How many times its own budget a job may take of such a frame.
pub const BLACK_TIMES: u32 = 3;
/// [design] The most frames in a row a job waits for one with room ([`StreamPace::holds`]).
pub const MOST_WAITED: u64 = 3;
/// [design] The room a job that asks must find: about what one physics cell takes to put in.
const PIECE: Duration = Duration::from_millis(1);
/// [design] A job reached this much later than usual is not late: about a physics step, which
/// some frames have and some do not.
const LATE_SLACK: Duration = Duration::from_millis(1);
/// [design] How far one frame moves the time a job is usually reached at. Small, so that one
/// long frame does not count as usual, and a fight that goes on does within a second or two.
const USUAL_STEP: Duration = Duration::from_micros(100);
/// Seconds between two lines of the frame budget's counts.
const STATS_SECS: f32 = 5.0;
/// Frames the median is taken over [design: about half a second at 120 fps].
const WINDOW: usize = 64;
/// [design] A longer frame is a stall or a load, not a frame rate: left out of the median.
const LONGEST_FRAME: f32 = 0.1;

fn switched_on(name: &str) -> bool {
    !std::env::var(name).is_ok_and(|v| v.trim() == "0")
}

/// Whether a door's full black counts as hidden time (`NVF_DOOR_HIDDEN=0`: no).
pub fn door_hidden() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| switched_on("NVF_DOOR_HIDDEN"))
}

/// Whether the loading jobs see what main has done already and wait for a frame with room
/// (`NVF_FRAME_BUDGET=0`: no).
fn frame_budget() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| switched_on("NVF_FRAME_BUDGET"))
}

/// `NVF_LESS_CPU_STATS=1`: the `less cpu, ...` lines, what each saving did.
pub fn less_cpu_stats() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"))
}

/// The loading jobs that can wait a frame, in [`JOB_NAMES`]' order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Job {
    /// Prepared cells put into the physics world, the place's the player is in.
    PhysicsCells,
    /// The same for the place staged behind a seamless door.
    StagedPhysics,
    /// Cells drawn.
    Cells,
    StagedCells,
    /// Residents of the staged place put at their package's place.
    Arrivals,
    FullDetail,
    DistantObjects,
}

const JOBS: usize = 7;
const JOB_NAMES: [&str; JOBS] = ["physics cells", "staged physics cells", "cells", "staged cells", "arrivals", "full detail", "distant objects"];

/// The scale for a frame of `own` seconds without its streaming work.
pub fn scale_for(own: f32) -> f32 {
    (own / REFERENCE_FRAME).clamp(LEAST_SCALE, 1.0)
}

/// What follows the frame rate: nothing, each budget, or each budget and the frame's
/// shared allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Off, Scale, Shared }

impl Mode {
    /// `NVF_STREAM_PACE`: `0` off, `scale` without the shared allowance, else both.
    fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("0") => Self::Off,
            Some("scale") => Self::Scale,
            _ => Self::Shared,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off (NVF_STREAM_PACE=0)",
            Self::Scale => "on, each budget alone (NVF_STREAM_PACE=scale)",
            Self::Shared => "on",
        }
    }
}

#[derive(Resource)]
pub struct StreamPace {
    mode: Mode,
    scale: f32,
    /// What the jobs may take together this frame; `None`: no shared allowance.
    allowance: Option<Duration>,
    /// A job was given less than its own budget this frame.
    held_back: AtomicBool,
    capped: u64,
    /// The share of a frame's own length the jobs get together ([`FRAME_SHARE`]).
    share: f32,
    /// The recent frames' lengths less their streaming work, seconds (a ring).
    own: [f32; WINDOW],
    /// The same frames' whole lengths, seconds (the same ring).
    raw: [f32; WINDOW],
    next: usize,
    filled: usize,
    /// Nanoseconds of streaming work reported since the last [`StreamPace::frame`].
    spent: AtomicU64,
    /// The same of the frame before, behind a loading screen too.
    last_spent: Duration,
    frames: u64,
    scaled: u64,
    scale_sum: f64,
    least: f32,
    /// The switches ([`door_hidden`], [`frame_budget`]).
    hides: bool,
    waits: bool,
    /// This frame is drawn at a door's full black; behind a loading screen.
    black: bool,
    held: bool,
    /// When main began this frame, and the frame's number.
    began: Option<Instant>,
    number: u64,
    /// The jobs' share of a frame's own length whether or not they are held to it (60 fps or
    /// less); `None` until the frame rate is known.
    limit: Option<Duration>,
    /// Nanoseconds into the frame each job is usually reached at, the loading work before it
    /// left out (0: not known).
    usual: [AtomicU64; JOBS],
    /// How much later than usual, past [`LATE_SLACK`], this frame's jobs were reached at most.
    late: AtomicU64,
    /// Each job's last frame asked in and how many frames it had waited by then
    /// (`frame << 8 | waited`).
    asked: [AtomicU64; JOBS],
    counts: Counts,
}

/// What the `less cpu` lines say.
#[derive(Default)]
struct Counts {
    since: Option<Instant>,
    frames: u32,
    late: u32,
    most_late: Duration,
    waited: [AtomicU32; JOBS],
    forced: AtomicU32,
    /// The door's black now: when it began, its frames, the loading work done in them.
    black: Option<(Instant, u32, Duration)>,
}

impl Default for StreamPace {
    fn default() -> Self {
        let mut pace = Self::new(Mode::parse(std::env::var("NVF_STREAM_PACE").ok().as_deref()));
        // `NVF_STREAM_FRAME_SHARE=<0.1 to 1>`: another share than [`FRAME_SHARE`], to compare.
        if let Some(share) = std::env::var("NVF_STREAM_FRAME_SHARE").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|s| (0.1..=1.0).contains(s)) {
            pace.share = share;
        }
        pace
    }
}

impl StreamPace {
    pub fn new(mode: Mode) -> Self {
        Self { mode, scale: 1.0, share: FRAME_SHARE, allowance: None, held_back: AtomicBool::new(false), capped: 0, own: [0.0; WINDOW], raw: [0.0; WINDOW], next: 0, filled: 0, spent: AtomicU64::new(0), last_spent: Duration::ZERO, frames: 0, scaled: 0, scale_sum: 0.0, least: 1.0, hides: door_hidden(), waits: frame_budget(), black: false, held: false, began: None, number: 0, limit: None, usual: Default::default(), late: AtomicU64::new(0), asked: Default::default(), counts: Counts::default() }
    }

    /// What the frame's jobs have reported so far.
    fn so_far(&self) -> Duration {
        Duration::from_nanos(self.spent.load(Ordering::Relaxed))
    }

    /// How late main is this frame, as far as the jobs reached so far tell.
    fn lateness(&self) -> Duration {
        Duration::from_nanos(self.late.load(Ordering::Relaxed))
    }

    /// What is left of the frame's shared allowance (`None`: there is none).
    fn left(&self) -> Option<Duration> {
        self.allowance.map(|a| a.saturating_sub(self.so_far() + self.lateness()))
    }

    /// Whether this frame is drawn at a door's full black, the same all through the frame.
    pub fn black(&self) -> bool { self.black }

    /// `job` is reached in this frame, whether it has work or not: how much later than usual
    /// says what main has done already.
    pub fn reach(&self, job: Job) {
        if let Some(began) = self.began {
            self.reach_at(job, began.elapsed());
        }
    }

    fn reach_at(&self, job: Job, elapsed: Duration) {
        if !self.waits || self.mode != Mode::Shared || self.black || self.held {
            return;
        }
        let at = (elapsed.saturating_sub(self.so_far()).as_nanos() as u64).max(1);
        let slot = &self.usual[job as usize];
        let usual = slot.load(Ordering::Relaxed);
        if usual == 0 {
            slot.store(at, Ordering::Relaxed);
            return;
        }
        slot.store(at.clamp(usual.saturating_sub(USUAL_STEP.as_nanos() as u64).max(1), usual + USUAL_STEP.as_nanos() as u64), Ordering::Relaxed);
        self.late.fetch_max(at.saturating_sub(usual + LATE_SLACK.as_nanos() as u64), Ordering::Relaxed);
    }

    /// Whether `job` waits for the next frame: this one has no room for its next piece, it has
    /// not waited [`MOST_WAITED`] frames in a row yet, and `can_wait` says so (asked only when
    /// there is no room). Asked again in the same frame it answers the same.
    pub fn holds(&self, job: Job, can_wait: impl FnOnce() -> bool) -> bool {
        self.no_room() && can_wait() && self.put_off(job)
    }

    /// Whether the frame has no room for one more piece ([`PIECE`]). At 60 fps or less, where
    /// the jobs keep their whole budgets whatever they add up to, only main being late counts.
    fn no_room(&self) -> bool {
        let Some(limit) = self.limit.filter(|_| self.waits && !self.black && !self.held) else { return false };
        if self.allowance.is_none() {
            return self.lateness() > limit;
        }
        self.so_far() + self.lateness() + PIECE.min(limit / 2) > limit
    }

    fn put_off(&self, job: Job) -> bool {
        let slot = &self.asked[job as usize];
        let last = slot.load(Ordering::Relaxed);
        let (at, waited) = (last >> 8, last & 0xFF);
        if at == self.number {
            return waited > 0;
        }
        // Not asked in the frame before: it ran then, or had nothing to do.
        let waited = if at + 1 == self.number { waited } else { 0 };
        let wait = waited < MOST_WAITED;
        slot.store(self.number << 8 | if wait { waited + 1 } else { 0 }, Ordering::Relaxed);
        let count = if wait { &self.counts.waited[job as usize] } else { &self.counts.forced };
        count.fetch_add(1, Ordering::Relaxed);
        wait
    }

    /// The share of a budget this frame gets: 1 at 60 fps or less, down to [`LEAST_SCALE`].
    #[cfg(test)]
    fn scale(&self) -> f32 { self.scale }

    /// A time budget for this frame: the job's own at this frame rate, or what the jobs
    /// before it left of the frame's allowance, at least [`LEAST_SLICE`] of its own. At a
    /// door's full black [`BLACK_TIMES`] the budget, or what is left of [`BLACK_FRAME`].
    pub fn time(&self, budget: Duration) -> Duration {
        let own = if self.scale >= 1.0 { budget } else { budget.mul_f32(self.scale) };
        if self.black {
            // Never less than the job gets in play.
            return (budget * BLACK_TIMES).min(BLACK_FRAME.saturating_sub(self.so_far())).max(own);
        }
        match self.left() {
            Some(left) if left < own => {
                self.held_back.store(true, Ordering::Relaxed);
                left.max(own.mul_f32(LEAST_SLICE))
            }
            _ => own,
        }
    }

    /// A count budget for this frame, at least 1: the job's own at this frame rate, or
    /// [`LEAST_SLICE`] of it once the frame's allowance is used up.
    pub fn count(&self, budget: usize) -> usize {
        let own = if self.scale >= 1.0 || budget == 0 { budget } else { ((budget as f32 * self.scale).round() as usize).clamp(1, budget) };
        if self.black {
            return if self.so_far() < BLACK_FRAME { budget * BLACK_TIMES as usize } else { own };
        }
        if own > 1 && self.left().is_some_and(|left| left.is_zero()) {
            self.held_back.store(true, Ordering::Relaxed);
            return ((own as f32 * LEAST_SLICE).round() as usize).clamp(1, own);
        }
        own
    }

    /// A streaming job reports the main-thread time it took this frame.
    pub fn spent(&self, time: Duration) {
        self.spent.fetch_add(time.as_nanos().min(u128::from(u64::MAX)) as u64, Ordering::Relaxed);
    }

    /// [`StreamPace::time`] for a job that had a fixed budget before the jobs shared the frame
    /// with main: with `NVF_FRAME_BUDGET=0` it has that again, but at a door's full black.
    pub fn time_sharing(&self, budget: Duration) -> Duration {
        if self.waits || self.black { self.time(budget) } else { budget }
    }

    /// [`StreamPace::spent`] for such a job, which reported nothing before.
    pub fn spent_sharing(&self, time: Duration) {
        if self.waits || self.black {
            self.spent(time);
        }
    }

    /// The streaming work the jobs reported in the frame before.
    pub fn last_spent(&self) -> Duration {
        self.last_spent
    }

    /// Reports the time from now until the returned value is dropped.
    pub fn spending(&self) -> Spending<'_> {
        Spending { pace: self, since: Instant::now() }
    }

    /// The frame before took `frame` seconds; `held` while a loading screen is up (budgets
    /// do not apply there, and its frames say nothing of the frame rate).
    pub fn frame(&mut self, frame: f32, held: bool) {
        self.held = held;
        self.last_spent = Duration::from_nanos(self.spent.swap(0, Ordering::Relaxed));
        let spent = self.last_spent.as_secs_f32();
        if held {
            // Behind a loading screen the jobs get their whole budgets, not the gameplay
            // frames' scale and allowance from before it; the median is kept for after.
            self.held_back.store(false, Ordering::Relaxed);
            self.scale = 1.0;
            (self.allowance, self.limit) = (None, None);
            return;
        }
        if !(frame > 0.0 && frame <= LONGEST_FRAME) {
            self.held_back.store(false, Ordering::Relaxed);
            return;
        }
        self.own[self.next] = (frame - spent).max(0.0);
        self.raw[self.next] = frame;
        self.next = (self.next + 1) % WINDOW;
        self.filled = (self.filled + 1).min(WINDOW);
        self.capped += u64::from(self.held_back.swap(false, Ordering::Relaxed));
        self.follow_medians();
        self.frames += 1;
        self.scaled += u64::from(self.scale < 1.0);
        self.scale_sum += f64::from(self.scale);
        self.least = self.least.min(self.scale);
    }

    /// The scale and the allowance from the medians.
    fn follow_medians(&mut self) {
        if self.filled == 0 {
            return;
        }
        // Until half the window is in, the budgets are what they were; and at about 60 fps
        // or less, judged by the whole frames ([`PACED_BELOW`]).
        let known = self.mode != Mode::Off && self.filled >= WINDOW / 2;
        let paced = known && median(&self.raw[..self.filled]) < REFERENCE_FRAME * PACED_BELOW;
        let own = median(&self.own[..self.filled]);
        self.scale = if paced { scale_for(own) } else { 1.0 };
        // Only while paced: at 60 fps half the frame (8.3 ms) is less than the budgets' sum
        // (13 ms) and would hold jobs back that were whole before.
        self.allowance = (self.mode == Mode::Shared && paced && self.scale < 1.0).then(|| Duration::from_secs_f32(own * self.share));
        self.limit = (self.mode == Mode::Shared && known).then(|| Duration::from_secs_f32(own * self.share));
    }

    /// A frame begins at `now`, drawn at a door's full `black` or not; the one before took
    /// `frame` seconds, `held` as for [`StreamPace::frame`].
    pub fn begin(&mut self, frame: f32, held: bool, black: bool, now: Instant) {
        if less_cpu_stats() {
            self.log_counts(now);
        }
        let was_black = std::mem::replace(&mut self.black, black && !held && self.hides);
        if was_black && !held {
            // The black's own length and loading work, not play's: nothing to learn from it.
            self.held = false;
            self.last_spent = Duration::from_nanos(self.spent.swap(0, Ordering::Relaxed));
            self.held_back.store(false, Ordering::Relaxed);
            self.follow_medians();
        } else {
            self.frame(frame, held);
        }
        self.late.store(0, Ordering::Relaxed);
        self.began = Some(now);
        self.number += 1;
    }

    /// `NVF_LESS_CPU_STATS`: the frame just over is counted, and the lines due are logged.
    fn log_counts(&mut self, now: Instant) {
        let (spent, late) = (self.so_far(), self.lateness());
        let c = &mut self.counts;
        if self.black {
            let (_, frames, work) = c.black.get_or_insert((self.began.unwrap_or(now), 0, Duration::ZERO));
            *frames += 1;
            *work += spent;
        } else if let Some((began, frames, work)) = c.black.take() {
            let ms = |d: Duration| d.as_secs_f32() * 1000.0;
            info!("less cpu, door black: {:.0} ms of black, {:.1} ms of loading work done in its {frames} frames ({:.1} a frame)", ms(now.saturating_duration_since(began)), ms(work), ms(work) / frames.max(1) as f32);
        }
        c.frames += 1;
        c.late += u32::from(!late.is_zero());
        c.most_late = c.most_late.max(late);
        if now.saturating_duration_since(*c.since.get_or_insert(now)).as_secs_f32() >= STATS_SECS {
            info!("{}", c.line());
            *c = Counts { since: Some(now), black: c.black.take(), ..default() };
        }
    }

    fn summary(&self) -> String {
        let mean = if self.frames > 0 { self.scale_sum / self.frames as f64 } else { 1.0 };
        format!(
            "stream pace summary: {} ({} fps reference, least share {LEAST_SCALE}); {} frames, budgets scaled in {} (mean share {mean:.2}, least {:.2}), a job held to the frame's allowance in {}",
            self.mode.name(), (1.0 / REFERENCE_FRAME).round(), self.frames, self.scaled, self.least, self.capped,
        )
    }
}

impl Counts {
    fn line(&self) -> String {
        let waited: Vec<String> = JOB_NAMES.iter().zip(&self.waited).map(|(name, n)| (name, n.load(Ordering::Relaxed))).filter(|(_, n)| *n > 0).map(|(name, n)| format!("{name} {n}")).collect();
        format!(
            "less cpu, frame budget: main late in {} of {} frames (at most {:.1} ms); frames waited: {}; {} let through after {MOST_WAITED}",
            self.late,
            self.frames,
            self.most_late.as_secs_f32() * 1000.0,
            if waited.is_empty() { "none".to_string() } else { waited.join(", ") },
            self.forced.load(Ordering::Relaxed),
        )
    }
}

/// The median of recent frames' lengths (not empty).
fn median(frames: &[f32]) -> f32 {
    let mut recent = [0.0; WINDOW];
    let recent = &mut recent[..frames.len()];
    recent.copy_from_slice(frames);
    let middle = recent.len() / 2;
    *recent.select_nth_unstable_by(middle, f32::total_cmp).1
}

/// A streaming job's time on the main thread, reported when it goes out of scope
/// ([`StreamPace::spending`]).
pub struct Spending<'a> {
    pace: &'a StreamPace,
    since: Instant,
}

impl Drop for Spending<'_> {
    fn drop(&mut self) {
        self.pace.spent(self.since.elapsed());
    }
}

/// `First`: the pace for this frame, from the frame before, and whether a loading screen or a
/// door's full black hides it.
pub fn follow(time: Res<Time<Real>>, mut pace: ResMut<StreamPace>, loading: Option<Res<crate::loading::Loading>>, doors: Option<Res<crate::seamless::Staged>>) {
    let held = loading.is_some_and(|l| l.unseen_frames());
    let black = doors.is_some_and(|d| d.full_black(time.elapsed_secs()));
    pace.begin(time.delta_secs(), held, black, Instant::now());
}

pub fn report(mut exit: MessageReader<AppExit>, pace: Res<StreamPace>) {
    if exit.read().next().is_some() {
        info!("{}", pace.summary());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(pace: &mut StreamPace, frame: f32) {
        for _ in 0..WINDOW { pace.frame(frame, false); }
    }

    #[test]
    fn budgets_are_whole_at_the_reference_rate_and_below() {
        for fps in [60.0, 59.0, 30.0, 12.0] {
            let mut pace = StreamPace::new(Mode::Scale);
            settled(&mut pace, 1.0 / fps);
            assert_eq!(pace.scale(), 1.0, "{fps} fps");
            assert_eq!(pace.time(Duration::from_millis(3)), Duration::from_millis(3));
            assert_eq!(pace.count(12), 12);
        }
    }

    #[test]
    fn a_faster_frame_gets_the_same_share_of_itself() {
        let mut pace = StreamPace::new(Mode::Scale);
        settled(&mut pace, 1.0 / 150.0);
        assert!((pace.scale() - 0.4).abs() < 1e-3, "{}", pace.scale());
        let spawn = pace.time(Duration::from_millis(3)).as_secs_f32();
        assert!((spawn - 0.0012).abs() < 1e-5, "{spawn}");
        // The same work a second as at 60 fps.
        assert!((spawn * 150.0 - 0.003 * 60.0).abs() < 1e-4);
        assert_eq!(pace.count(12), 5);
        assert_eq!(pace.count(64), 26);
        assert_eq!(pace.count(3), 1);
        assert_eq!(pace.count(400), 160);
    }

    #[test]
    fn the_share_has_a_floor_and_a_count_is_at_least_one() {
        let mut pace = StreamPace::new(Mode::Scale);
        settled(&mut pace, 1.0 / 1000.0);
        assert_eq!(pace.scale(), LEAST_SCALE);
        assert_eq!(pace.count(1), 1);
        assert_eq!(pace.count(2), 1);
        assert_eq!(pace.count(0), 0);
        assert!((pace.time(Duration::from_millis(4)).as_secs_f32() - 0.001).abs() < 1e-6);
    }

    #[test]
    fn the_budgets_are_whole_until_the_frame_rate_is_known() {
        let mut pace = StreamPace::new(Mode::Scale);
        for _ in 0..WINDOW / 2 - 1 { pace.frame(1.0 / 150.0, false); }
        assert_eq!(pace.scale(), 1.0);
        pace.frame(1.0 / 150.0, false);
        assert!(pace.scale() < 1.0);
    }

    #[test]
    fn streaming_work_does_not_raise_its_own_budget() {
        let mut pace = StreamPace::new(Mode::Scale);
        settled(&mut pace, 1.0 / 150.0);
        let before = pace.scale();
        // A long stretch of crossings: every frame 5 ms longer, all of it reported.
        for _ in 0..4 * WINDOW {
            pace.spent(Duration::from_millis(3));
            pace.spent(Duration::from_millis(2));
            pace.frame(1.0 / 150.0 + 0.005, false);
        }
        assert!((pace.scale() - before).abs() < 1e-3, "{} against {before}", pace.scale());
        // Unreported, the same frames would have raised it.
        for _ in 0..WINDOW { pace.frame(1.0 / 150.0 + 0.005, false); }
        assert!(pace.scale() > before + 0.2);
    }

    #[test]
    fn stalls_and_loading_screens_are_left_out() {
        let mut pace = StreamPace::new(Mode::Scale);
        settled(&mut pace, 1.0 / 150.0);
        let before = pace.scale();
        for _ in 0..WINDOW {
            pace.frame(0.3, false);
            pace.frame(0.0, false);
        }
        assert_eq!(pace.scale(), before);
        // Behind a loading screen the budgets are whole; the median is kept for after it.
        for _ in 0..WINDOW {
            pace.frame(0.02, true);
            assert_eq!(pace.scale(), 1.0);
        }
        pace.frame(1.0 / 150.0, false);
        assert_eq!(pace.scale(), before);
        // One slow frame among fast ones does not move the median either.
        pace.frame(0.05, false);
        assert_eq!(pace.scale(), before);
    }

    #[test]
    fn jobs_share_half_the_frame() {
        let mut pace = StreamPace::new(Mode::Shared);
        settled(&mut pace, 1.0 / 150.0);
        let ms = |d: Duration| d.as_secs_f32() * 1000.0;
        // 150 fps: each budget at 0.4, and 3.33 ms for all the jobs together.
        assert!((ms(pace.time(Duration::from_millis(3))) - 1.2).abs() < 1e-3);
        assert_eq!(pace.count(24), 10);
        // A cell's start ran to 2.5 ms: the read-ahead gets what is left, not its 1.6 ms.
        pace.spent(Duration::from_micros(2500));
        assert!((ms(pace.time(Duration::from_millis(4))) - 0.833).abs() < 2e-3, "{}", ms(pace.time(Duration::from_millis(4))));
        assert_eq!(pace.count(24), 10, "counts are whole while any of the allowance is left");
        // Used up: a quarter of each job's own, and at least one of a count.
        pace.spent(Duration::from_millis(1));
        assert!((ms(pace.time(Duration::from_millis(4))) - 0.4).abs() < 1e-3);
        assert_eq!(pace.count(24), 3);
        assert_eq!(pace.count(12), 1);
        assert_eq!(pace.count(1), 1);
        assert_eq!(pace.count(0), 0);
        // The next frame starts whole again, and the frame is counted as held back.
        pace.frame(1.0 / 150.0 + 0.0035, false);
        assert!((ms(pace.time(Duration::from_millis(4))) - 1.6).abs() < 1e-3);
        assert!(pace.summary().ends_with("a job held to the frame's allowance in 1"), "{}", pace.summary());
    }

    #[test]
    fn at_sixty_frames_a_second_or_less_the_share_changes_nothing() {
        for fps in [60.0, 45.0, 30.0] {
            let mut pace = StreamPace::new(Mode::Shared);
            settled(&mut pace, 1.0 / fps);
            // Every time budget spent in full (13 ms, more than half a 60 fps frame), and a
            // job that ran over its own, still leave the next jobs theirs whole.
            for budget in [2, 3, 4, 4] {
                assert_eq!(pace.time(Duration::from_millis(budget)), Duration::from_millis(budget), "{fps} fps");
                pace.spent(Duration::from_millis(budget));
            }
            pace.spent(Duration::from_millis(10));
            assert_eq!(pace.time(Duration::from_millis(4)), Duration::from_millis(4), "{fps} fps");
            assert_eq!(pace.count(24), 24, "{fps} fps");
            pace.frame(1.0 / fps, false);
            assert!(pace.summary().ends_with("a job held to the frame's allowance in 0"), "{fps} fps: {}", pace.summary());
        }
    }

    #[test]
    fn held_to_sixty_by_vsync_streaming_work_changes_nothing() {
        // Every frame 16.67 ms (or a little under: the display's clock) with 2 to 9 ms of
        // streaming reported in it: the frames less that work are well under 1/60 s.
        for (frame, work) in [(1.0 / 60.0, 2), (1.0 / 60.0, 9), (0.0166, 5), (1.0 / 62.0, 4)] {
            let mut pace = StreamPace::new(Mode::Shared);
            for _ in 0..WINDOW {
                pace.spent(Duration::from_millis(work));
                pace.frame(frame, false);
            }
            assert_eq!(pace.scale(), 1.0, "{frame} s, {work} ms");
            pace.spent(Duration::from_millis(10));
            assert_eq!(pace.time(Duration::from_millis(4)), Duration::from_millis(4), "{frame} s, {work} ms");
            assert_eq!(pace.count(24), 24);
        }
        // Clearly faster than the margin (66 fps), it follows the frame rate again.
        let mut pace = StreamPace::new(Mode::Shared);
        settled(&mut pace, 1.0 / 66.0);
        assert!(pace.scale() < 1.0);
    }

    #[test]
    fn the_aid_picks_what_follows_the_frame_rate() {
        assert_eq!(Mode::parse(None), Mode::Shared);
        assert_eq!(Mode::parse(Some("1")), Mode::Shared);
        assert_eq!(Mode::parse(Some(" 0 ")), Mode::Off);
        assert_eq!(Mode::parse(Some("scale")), Mode::Scale);
        let mut alone = StreamPace::new(Mode::Scale);
        settled(&mut alone, 1.0 / 150.0);
        alone.spent(Duration::from_millis(50));
        assert!((alone.time(Duration::from_millis(3)).as_secs_f32() - 0.0012).abs() < 1e-5);
    }

    #[test]
    fn switched_off_the_budgets_stay_whole() {
        let mut pace = StreamPace::new(Mode::Off);
        settled(&mut pace, 1.0 / 240.0);
        assert_eq!(pace.scale(), 1.0);
        assert_eq!(pace.count(24), 24);
        assert!(pace.summary().starts_with("stream pace summary: off"));
    }

    const MS: Duration = Duration::from_millis(1);

    /// A pace at `fps`, the frame before it over.
    fn at_fps(fps: f32) -> (StreamPace, Instant) {
        let (mut pace, now) = (StreamPace::new(Mode::Shared), Instant::now());
        for _ in 0..WINDOW {
            pace.begin(1.0 / fps, false, false, now);
        }
        (pace, now)
    }

    /// At a door's full black every job gets three times its budget and all of them together
    /// 12 ms; past that, what they get in play. The next frame in view has play's budgets again.
    #[test]
    fn a_doors_full_black_gives_the_jobs_twelve_milliseconds() {
        let (mut pace, now) = at_fps(100.0);
        let play = pace.time(3 * MS);
        assert!(play < 2 * MS && pace.count(12) < 12, "{play:?}");
        pace.begin(0.01, false, true, now);
        assert!(pace.black());
        assert_eq!((pace.time(3 * MS), pace.count(12)), (9 * MS, 36));
        pace.spent(9 * MS);
        assert_eq!(pace.time(4 * MS), 3 * MS, "what is left of the 12");
        pace.spent(5 * MS);
        assert_eq!((pace.time(3 * MS), pace.count(12)), (play, 7), "never less than in play");
        assert!(!pace.holds(Job::Cells, || true), "nothing waits in the black");
        pace.begin(0.03, false, false, now);
        assert!(!pace.black());
        assert_eq!(pace.time(3 * MS), play);
    }

    /// However long the black's frames are, the budgets after it are the ones from before the
    /// door: they were three times as many milliseconds as soon as half the frames remembered
    /// were the black's.
    #[test]
    fn the_blacks_frames_do_not_raise_the_budgets_after_it() {
        let (mut pace, now) = at_fps(100.0);
        let play = pace.time(3 * MS);
        for _ in 0..WINDOW {
            pace.begin(0.04, false, true, now);
            pace.spent(12 * MS);
        }
        pace.begin(0.04, false, false, now);
        assert_eq!(pace.time(3 * MS), play);
        // Switched off, a black is a frame like any other.
        let (mut off, now) = at_fps(100.0);
        off.hides = false;
        off.begin(0.01, false, true, now);
        assert!(!off.black());
        assert_eq!(off.time(3 * MS), play);
    }

    /// A loading screen stays what it was: whole budgets, no limit together, nothing waits.
    #[test]
    fn a_loading_screen_is_no_doors_black() {
        let (mut pace, now) = at_fps(100.0);
        pace.begin(0.01, true, true, now);
        assert!(!pace.black());
        pace.spent(100 * MS);
        assert_eq!((pace.time(3 * MS), pace.count(12)), (3 * MS, 12));
        assert!(!pace.holds(Job::Cells, || true));
    }

    /// A frame main has made long already leaves the jobs less, and one that cannot be split
    /// waits: at most three frames in a row, then it is let through.
    #[test]
    fn a_job_waits_for_a_frame_with_room_at_most_three_frames() {
        let (mut pace, now) = at_fps(100.0);
        for _ in 0..10 {
            pace.begin(0.01, false, false, now);
            pace.reach_at(Job::PhysicsCells, 2 * MS);
            assert!(!pace.holds(Job::PhysicsCells, || panic!("not asked while there is room")));
        }
        let usual = pace.time(3 * MS);
        let mut waited = Vec::new();
        for _ in 0..8 {
            pace.begin(0.01, false, false, now);
            // Scripts took 6 ms more before it.
            pace.reach_at(Job::PhysicsCells, 8 * MS);
            assert!(pace.time(3 * MS) < usual, "less is left for the others too");
            assert!(!pace.holds(Job::PhysicsCells, || false), "what cannot wait does not");
            let wait = pace.holds(Job::PhysicsCells, || true);
            assert_eq!(pace.holds(Job::PhysicsCells, || true), wait, "the same answer all frame");
            waited.push(wait);
        }
        assert_eq!(waited, [true, true, true, false, true, true, true, false]);
        // Back to the usual: nothing waits.
        pace.begin(0.01, false, false, now);
        pace.reach_at(Job::PhysicsCells, 2 * MS);
        assert!(!pace.holds(Job::PhysicsCells, || true));
        assert_eq!(pace.time(3 * MS), usual);
        assert!(pace.counts.line().contains("physics cells 6; 2 let through"), "{}", pace.counts.line());
    }

    /// The other jobs' work counts as theirs, not as main being late, and it leaves no room
    /// just the same.
    #[test]
    fn loading_work_before_a_job_is_not_lateness() {
        let (mut pace, now) = at_fps(100.0);
        for _ in 0..10 {
            pace.begin(0.01, false, false, now);
            pace.reach_at(Job::DistantObjects, 3 * MS);
        }
        pace.begin(0.01, false, false, now);
        pace.spent(4 * MS + MS / 2);
        pace.reach_at(Job::DistantObjects, 7 * MS + MS / 2);
        assert_eq!(pace.lateness(), Duration::ZERO);
        assert!(pace.holds(Job::DistantObjects, || true), "4.5 of 5 ms are gone");
    }

    /// Work that goes on counts as usual before long, and a step's worth never counts as late.
    #[test]
    fn what_goes_on_becomes_usual() {
        let (mut pace, now) = at_fps(100.0);
        pace.reach_at(Job::Cells, 2 * MS);
        pace.begin(0.01, false, false, now);
        pace.reach_at(Job::Cells, 3 * MS);
        assert_eq!(pace.lateness(), Duration::ZERO, "a physics step");
        let mut frames = 0;
        loop {
            pace.begin(0.01, false, false, now);
            pace.reach_at(Job::Cells, 8 * MS);
            if pace.lateness().is_zero() { break }
            frames += 1;
        }
        assert!((30..70).contains(&frames), "{frames} frames");
    }

    /// At 60 fps or less the jobs keep whole budgets whatever they add up to; they wait only in
    /// a frame main itself has made very long. Switched off nothing waits and nothing is late.
    #[test]
    fn at_sixty_only_a_very_late_main_makes_a_job_wait() {
        let (mut pace, now) = at_fps(60.0);
        pace.reach_at(Job::Cells, 2 * MS);
        pace.begin(1.0 / 60.0, false, false, now);
        pace.spent(13 * MS);
        pace.reach_at(Job::Cells, 20 * MS);
        assert!(!pace.holds(Job::Cells, || true));
        assert_eq!(pace.time(3 * MS), 3 * MS);
        pace.begin(1.0 / 60.0, false, false, now);
        pace.reach_at(Job::Cells, 14 * MS);
        assert!(pace.holds(Job::Cells, || true));
        let (mut off, now) = at_fps(100.0);
        off.waits = false;
        let usual = off.time(3 * MS);
        off.reach_at(Job::Cells, 2 * MS);
        off.begin(0.01, false, false, now);
        off.reach_at(Job::Cells, 20 * MS);
        assert_eq!(off.time(3 * MS), usual);
        // Nor do the jobs that took nothing of the shared time before take any now.
        off.spent_sharing(20 * MS);
        assert_eq!((off.so_far(), off.time_sharing(2 * MS)), (Duration::ZERO, 2 * MS));
        off.spent(20 * MS);
        assert!(!off.holds(Job::Cells, || true));
    }

    /// `follow` reads the door: a held crossing's black counts from the moment it is full, and
    /// not once the place entered is drawn.
    #[test]
    fn follow_sees_a_doors_black() {
        use crate::seamless::{fade::FADE_OUT, Staged};
        let mut app = App::new();
        app.insert_resource(Time::<Real>::default()).insert_resource(StreamPace::new(Mode::Shared)).init_resource::<Staged>().add_systems(Update, follow);
        let step = |app: &mut App, secs: f32| {
            app.world_mut().resource_mut::<Time<Real>>().advance_by(Duration::from_secs_f32(secs));
            app.update();
            app.world().resource::<StreamPace>().black()
        };
        assert!(!step(&mut app, 1.0));
        let link = crate::seamless::tests::link(0x10, crate::Location { world: 0xA, interior: Some(0x11) });
        app.world_mut().resource_mut::<Staged>().cross(link, 1.0);
        assert!(!step(&mut app, FADE_OUT / 2.0), "still fading");
        assert!(step(&mut app, FADE_OUT));
        app.world_mut().resource_mut::<Staged>().crossing.as_mut().unwrap().swapped = Some(1.3);
        assert!(step(&mut app, 0.01));
        app.world_mut().resource_mut::<Staged>().crossing.as_mut().unwrap().drawn = Some(1.4);
        assert!(!step(&mut app, 0.01), "clearing");
    }
}
