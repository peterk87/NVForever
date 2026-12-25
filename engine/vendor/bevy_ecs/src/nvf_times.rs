//! NVForever, what each system takes (engine/vendor/README.md): with
//! `NVF_SYSTEM_TIMES=FILE` the time of every run of every system, summed up in FILE each
//! [`WINDOW_SECS`] seconds. A profiler that samples shows what costs much in all; this also
//! shows what is cheap in most frames and dear in a few, which is what a player sees.
//!
//! A system's time is its own: what other systems took meanwhile on the same thread (a
//! schedule run inside a system, tasks taken from the pool while waiting) counts as theirs.
//! Times are by the clock, so a thread that has to share its core shows it. Applying what a
//! system queued counts apart from its run, on a line of its own that begins with `apply`.
//!
//! `NVF_SYNC_SYSTEMS=1` keeps, for a thread that asks for them ([`nvf_take_long_runs`]), the
//! runs of [`LONG`] and more since it last asked: what one slow frame was made of.
//!
//! Without the variables: one load and one comparison for each run.

use crate::system::ScheduleSystem;
use bevy_utils::prelude::DebugName;
use alloc::{format, string::String, string::ToString, sync::Arc, vec::Vec};
use core::{
    any::TypeId,
    cell::{Cell, OnceCell, RefCell},
    sync::atomic::{AtomicU8, Ordering::Relaxed},
    time::Duration,
};
use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock, PoisonError},
    thread_local,
    time::Instant,
};

/// Seconds between two tables in the file. [design: long enough for a hundredth of a
/// system's runs to be a few dozen]
const WINDOW_SECS: u64 = 20;

/// The shortest run kept for [`nvf_take_long_runs`]. [design: a hundredth of a frame]
pub const LONG: Duration = Duration::from_micros(100);

/// The most runs kept for a thread that has asked once and does not come again.
const MOST_LONG: usize = 1_000;

/// Steps of the histogram: four for each doubling, from 1 ns to about a minute.
const STEPS: usize = 144;

const OFF: u8 = 1;
const ON: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(0);

struct Record {
    file: PathBuf,
    /// Every thread's table.
    tables: Mutex<Vec<Arc<Mutex<Table>>>>,
    /// When the window under way began, and how many are written.
    window: Mutex<(Instant, u32)>,
}

static RECORD: OnceLock<Option<Record>> = OnceLock::new();

/// By the system's type, and whether it is what it queued that was applied.
type Table = HashMap<(TypeId, bool), Taken>;

/// One run of a system that took [`LONG`] or more of its own.
#[derive(Clone, Debug)]
pub struct LongRun {
    /// The system's name.
    pub name: DebugName,
    /// What it queued was applied, rather than the system run.
    pub applied: bool,
    /// Its own time.
    pub took: Duration,
}

/// One system's runs in a window.
#[derive(Clone)]
struct Taken {
    name: String,
    runs: u32,
    sum: Duration,
    worst: Duration,
    steps: [u32; STEPS],
}

impl Taken {
    fn new(name: String) -> Self {
        Self { name, runs: 0, sum: Duration::ZERO, worst: Duration::ZERO, steps: [0; STEPS] }
    }

    fn add(&mut self, took: Duration) {
        self.runs += 1;
        self.sum += took;
        self.worst = self.worst.max(took);
        self.steps[step(took)] += 1;
    }

    fn join(&mut self, other: &Self) {
        self.runs += other.runs;
        self.sum += other.sum;
        self.worst = self.worst.max(other.worst);
        for (a, b) in self.steps.iter_mut().zip(&other.steps) {
            *a += b;
        }
    }

    /// The time that `share` of the runs stay within, to the step (a fifth too high at most).
    fn within(&self, share: f64) -> Duration {
        let wanted = (f64::from(self.runs) * share).ceil() as u32;
        let mut seen = 0;
        for (i, n) in self.steps.iter().enumerate() {
            seen += n;
            if seen >= wanted.max(1) {
                return top_of(i).min(self.worst);
            }
        }
        self.worst
    }
}

fn step(took: Duration) -> usize {
    let ns = took.as_nanos().max(1) as f64;
    ((ns.log2() * 4.0) as usize).min(STEPS - 1)
}

fn top_of(step: usize) -> Duration {
    Duration::from_nanos(((step + 1) as f64 / 4.0).exp2() as u64)
}

thread_local! {
    /// What systems inside the one running took so far.
    static INSIDE: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static TABLE: OnceCell<Arc<Mutex<Table>>> = const { OnceCell::new() };
    /// The long runs, on a thread that asks for them.
    static LONG_RUNS: RefCell<Option<Vec<LongRun>>> = const { RefCell::new(None) };
}

fn record() -> Option<&'static Record> {
    RECORD
        .get_or_init(|| {
            let file = PathBuf::from(std::env::var_os("NVF_SYSTEM_TIMES").filter(|v| !v.is_empty())?);
            Some(Record { file, tables: Mutex::default(), window: Mutex::new((Instant::now(), 0)) })
        })
        .as_ref()
}

fn is_on() -> bool {
    match STATE.load(Relaxed) {
        ON => true,
        OFF => false,
        _ => {
            let on = record().is_some() || std::env::var("NVF_SYNC_SYSTEMS").is_ok_and(|v| v.trim() == "1");
            STATE.store(if on { ON } else { OFF }, Relaxed);
            on
        }
    }
}

/// Runs `system` by `run`, and notes its time if times are asked for.
#[inline(always)]
pub(crate) fn timed<R>(system: &mut ScheduleSystem, run: impl FnOnce(&mut ScheduleSystem) -> R) -> R {
    if is_on() {
        noted(system, false, run)
    } else {
        run(system)
    }
}

/// [`timed`] for what `system` queued, applied by `apply`.
#[inline(always)]
pub(crate) fn applied(system: &mut ScheduleSystem, apply: impl FnOnce(&mut ScheduleSystem)) {
    if is_on() {
        noted(system, true, apply);
    } else {
        apply(system);
    }
}

/// Puts the long runs of this thread's systems since it last asked into `runs`, in the order
/// they ended. The first call only begins to keep them. Whether they are kept at all
/// (`NVF_SYNC_SYSTEMS=1`, or the times' table is written).
pub fn nvf_take_long_runs(runs: &mut Vec<LongRun>) -> bool {
    runs.clear();
    if !is_on() {
        return false;
    }
    LONG_RUNS.with_borrow_mut(|kept| core::mem::swap(kept.get_or_insert_default(), runs));
    true
}

#[cold]
#[inline(never)]
fn noted<R>(system: &mut ScheduleSystem, applied: bool, run: impl FnOnce(&mut ScheduleSystem) -> R) -> R {
    let around = INSIDE.replace(Duration::ZERO);
    let began = Instant::now();
    let result = run(system);
    let whole = began.elapsed();
    let own = whole.saturating_sub(INSIDE.replace(around + whole));
    if own >= LONG {
        LONG_RUNS.with_borrow_mut(|kept| {
            if let Some(kept) = kept.as_mut().filter(|kept| kept.len() < MOST_LONG) {
                kept.push(LongRun { name: system.name(), applied, took: own });
            }
        });
    }
    let Some(record) = record() else { return result };
    TABLE.with(|table| {
        let table = table.get_or_init(|| {
            let table = Arc::<Mutex<Table>>::default();
            lock(&record.tables).push(table.clone());
            table
        });
        let named = || Taken::new(if applied { format!("apply {}", system.name()) } else { system.name().to_string() });
        lock(table).entry((system.system_type(), applied)).or_insert_with(named).add(own);
    });
    if let Ok(mut window) = record.window.try_lock()
        && window.0.elapsed().as_secs() >= WINDOW_SECS
    {
        record.write(window.1);
        *window = (Instant::now(), window.1 + 1);
    }
    result
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Record {
    /// Adds the window's table to the file, the dearest system first, and starts empty.
    fn write(&self, window: u32) {
        let mut all = Table::new();
        for table in &*lock(&self.tables) {
            for (id, t) in core::mem::take(&mut *lock(table)) {
                all.entry(id).and_modify(|a| a.join(&t)).or_insert(t);
            }
        }
        let mut out = String::new();
        for (_, line) in lines(all.into_values()) {
            out.push_str(&format!("{window}\t{line}\n"));
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&self.file);
        if let Err(e) = file.and_then(|mut f| f.write_all(out.as_bytes())) {
            log::warn!("the systems' times could not be written to {}: {e}", self.file.display());
        }
    }
}

/// The systems' lines: the sum in ms, the runs, then in µs the mean, the median, what 99 in a
/// hundred stay within and the longest; the name.
fn lines(all: impl Iterator<Item = Taken>) -> Vec<(Duration, String)> {
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let mut lines: Vec<(Duration, String)> = all
        .map(|t| {
            let line = format!(
                "{:.2}\t{}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}",
                us(t.sum) / 1e3,
                t.runs,
                us(t.sum) / f64::from(t.runs.max(1)),
                us(t.within(0.5)),
                us(t.within(0.99)),
                us(t.worst),
                t.name,
            );
            (t.sum, line)
        })
        .collect();
    lines.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;

    #[test]
    fn a_thread_that_asks_gets_its_long_runs() {
        fn sleep(mut commands: Commands) {
            std::thread::sleep(LONG * 2);
            commands.queue(|_: &mut World| std::thread::sleep(LONG * 3));
        }
        fn quick() {}
        let mut world = World::new();
        let mut systems: Vec<ScheduleSystem> = alloc::vec![
            alloc::boxed::Box::new(IntoSystem::into_system(sleep)),
            alloc::boxed::Box::new(IntoSystem::into_system(quick)),
        ];
        let mut run = |world: &mut World| {
            for system in &mut systems {
                system.initialize(world);
                noted(system, false, |s| s.run_without_applying_deferred((), world)).unwrap();
                noted(system, true, |s| s.apply_deferred(world));
            }
        };
        let kept = || LONG_RUNS.with_borrow(|k| k.as_ref().map(Vec::len));
        run(&mut world);
        assert_eq!(kept(), None, "nobody asks");
        LONG_RUNS.with_borrow_mut(|k| *k = Some(Vec::new()));
        run(&mut world);
        let runs = LONG_RUNS.take().unwrap();
        // (Names are there only with the `debug` feature.)
        let of_sleep: Vec<_> = runs.iter().filter(|r| r.took >= LONG * 2).collect();
        assert_eq!(of_sleep.len(), 2, "{runs:?}");
        assert!(!of_sleep[0].applied);
        assert!(of_sleep[1].applied && of_sleep[1].took >= LONG * 3);
    }

    #[test]
    fn the_steps_hold_their_times() {
        for ns in [1u64, 2, 3, 5, 99, 1_000, 12_345, 1_000_000, 16_666_667, 3_000_000_000] {
            let took = Duration::from_nanos(ns);
            let top = top_of(step(took));
            assert!(top >= took.mul_f64(0.99) && top <= took.mul_f64(1.2) + Duration::from_nanos(1), "{ns}: {top:?}");
        }
        assert_eq!(step(Duration::from_secs(1_000_000)), STEPS - 1);
    }

    #[test]
    fn a_rare_long_run_shows_beside_the_usual_ones() {
        let mut t = Taken::new("a".to_string());
        for i in 0..1_000 {
            t.add(Duration::from_micros(if i % 50 == 0 { 900 } else { 10 }));
        }
        assert!(t.within(0.5) < Duration::from_micros(13));
        assert_eq!(t.within(0.99), Duration::from_micros(900));
        let mut both = Taken::new("a".to_string());
        both.join(&t);
        both.join(&t);
        assert_eq!((both.runs, both.sum, both.worst), (2_000, t.sum * 2, t.worst));
        let mut b = Taken::new("b".to_string());
        b.add(Duration::from_micros(1));
        let l = lines([b, both].into_iter());
        assert!(l[0].1.ends_with("\ta") && l[1].1.ends_with("\tb"), "the dearest first");
    }
}
