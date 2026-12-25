//! Which steps' moves are planned on the calling thread and which are handed out
//! ([`super::move_npcs`]).
//!
//! Handing moves out pays when there is much to plan. A few short ones cost a wake-up for
//! each worker, and the main thread waits for the last of them: on a PC with four threads
//! the worker may have lost its core to something else, and that wait is as long as the
//! system pleases. So moves expected to take less than [`FEW_MOVES`] together are planned
//! where they are [design]. A plan only reads the world, and the plans are applied in the
//! same order either way, so nothing in the game depends on the choice.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Shared out among all threads, moves of this length would be over about 0.2 ms sooner at
/// the best, which is less than one late worker costs [design].
const FEW_MOVES: u64 = 300_000;
/// What one plan is taken to cost before any was measured, ns: a Steam Deck's in Novac
/// ([`super::PARALLEL_MOVES`]), so a town's first steps are handed out.
const FIRST_GUESS: u64 = 440_000;
/// A plan whose thread lost its core for a while counts as this much at most, ns.
const MOST_COUNTED: u64 = 1_000_000;

/// What planning one actor's move has cost lately, ns: a mean over the last steps.
static EACH: AtomicU64 = AtomicU64::new(FIRST_GUESS);

/// `NVF_MOVES_ON_MAIN=0`: moves are handed out from [`super::PARALLEL_MOVES`] on, as before.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_MOVES_ON_MAIN").is_none_or(|v| v != "0"))
}

fn stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_LESS_CPU_STATS").is_some_and(|v| v == "1"))
}

/// Whether `n` moves are few enough to plan on the calling thread.
pub(super) fn here(n: usize) -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.get() {
        return forced;
    }
    n < super::PARALLEL_MOVES || (on() && few(n, EACH.load(Relaxed)))
}

fn few(n: usize, each: u64) -> bool {
    n as u64 * each <= FEW_MOVES
}

/// `n` moves were planned, in `busy` ns of all threads together.
fn learn(each: u64, n: usize, busy: u64) -> u64 {
    let mean = (busy / n.max(1) as u64).min(MOST_COUNTED);
    (each * 7 + mean) / 8
}

/// A step's planning, timed.
pub(super) struct Planned {
    /// Time spent planning by all threads together and by the calling one, ns.
    pub busy: u64,
    pub own: u64,
    /// From handing out to having all plans back.
    pub wall: Duration,
}

pub(super) fn note(n: usize, here: bool, p: Planned) {
    EACH.store(learn(EACH.load(Relaxed), n, p.busy), Relaxed);
    if stats() {
        if let Some(line) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).add(n, here, &p, Instant::now()) {
            bevy::log::info!("{line}");
        }
    }
}

static SEEN: Mutex<Seen> = Mutex::new(Seen::new());
const EVERY: Duration = Duration::from_secs(5);

struct Seen {
    since: Option<Instant>,
    /// Steps with two or more moves planned on the calling thread, and those handed out:
    /// how many, their time together and the longest, ns.
    kept: [u64; 3],
    shared: [u64; 3],
    /// What the calling thread did not plan itself of the time handed-out moves took.
    waited: [u64; 2],
}

impl Seen {
    const fn new() -> Self {
        Seen { since: None, kept: [0; 3], shared: [0; 3], waited: [0; 2] }
    }

    fn add(&mut self, n: usize, here: bool, p: &Planned, now: Instant) -> Option<String> {
        let since = *self.since.get_or_insert(now);
        let wall = p.wall.as_nanos() as u64;
        if n >= super::PARALLEL_MOVES {
            let to = if here { &mut self.kept } else { &mut self.shared };
            *to = [to[0] + 1, to[1] + wall, to[2].max(wall)];
            if !here {
                let waited = wall.saturating_sub(p.own);
                self.waited = [self.waited[0] + waited, self.waited[1].max(waited)];
            }
        }
        if now - since < EVERY {
            return None;
        }
        let ms = |ns: u64| ns as f64 / 1e6;
        let mean = |s: [u64; 3]| ms(s[1] / s[0].max(1));
        let line = format!(
            "less cpu, moves: {} steps' moves planned on the calling thread (mean {:.2} ms, longest {:.2}), {} handed out (mean {:.2} ms, longest {:.2}), {:.1} ms waited for them, longest {:.2}; a move costs {:.3} ms",
            self.kept[0], mean(self.kept), ms(self.kept[2]), self.shared[0], mean(self.shared), ms(self.shared[2]), ms(self.waited[0]), ms(self.waited[1]), ms(EACH.load(Relaxed))
        );
        *self = Seen { since: Some(now), ..Seen::new() };
        Some(line)
    }
}

#[cfg(test)]
thread_local! {
    /// A test plans every step's moves here, or hands all of them out.
    pub(super) static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_short_moves_stay_and_many_or_long_ones_are_handed_out() {
        assert!(few(3, 100_000) && !few(4, 100_000));
        assert!(!few(2, FIRST_GUESS), "the first steps are handed out until a plan was measured");
        // Measured at 0.05 ms, moves soon stay here; one late worker does not change that
        // for long, and a town's costly ones do.
        let mut each = FIRST_GUESS;
        for _ in 0..30 {
            each = learn(each, 3, 150_000);
        }
        assert!(few(4, each), "{each}");
        each = learn(each, 1, 50_000_000);
        assert!(each < 200_000, "{each}");
        for _ in 0..30 {
            each = learn(each, 6, 6 * 440_000);
        }
        assert!(!few(2, each), "{each}");
    }

    #[test]
    fn the_log_line_tells_the_waiting_from_the_planning() {
        let mut s = Seen::new();
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert!(s.add(1, true, &Planned { busy: 9, own: 9, wall: ms(9) }, t).is_none());
        assert!(s.add(3, true, &Planned { busy: 2_000_000, own: 2_000_000, wall: ms(2) }, t).is_none());
        let line = s.add(4, false, &Planned { busy: 4_000_000, own: 1_000_000, wall: ms(6) }, t + EVERY).unwrap();
        assert!(line.starts_with("less cpu, moves: 1 steps' moves planned on the calling thread (mean 2.00 ms, longest 2.00), 1 handed out (mean 6.00 ms, longest 6.00), 5.0 ms waited for them, longest 5.00"), "{line}");
        assert!(s.add(3, true, &Planned { busy: 1, own: 1, wall: ms(1) }, t + EVERY).is_none(), "counted anew");
    }
}
