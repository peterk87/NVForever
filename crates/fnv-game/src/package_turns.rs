//! What the periodic package scan ([`Game::tick_packages`], four times a second) knows of an
//! actor without reading it [design]. Most of the scan's list has nothing to do in it: every
//! actor met in a session stays on the list with its package, a third of them dead, and an
//! actor's turn comes once in forty scans. The scan read each one's extras, a large record in
//! a map of thousands, and walked its enable parents, to find that it waits. The four fields
//! that say so are kept here beside the other indices of the extras.
//!
//! The scan still goes through its whole list in FormID order, and asks at each actor's
//! place in it, so a package script that an earlier actor's choice ran is seen as before: an
//! actor written since the index was brought up to date ([`crate::game::ExtraState`] notes
//! every write) is read as ever. An actor is passed by only when the scan would have done
//! nothing for it but wait: dead, its AI off, or its turn to come no sooner than the next
//! scan as known so far, and no outfit or weapon modification due.
//!
//! `NVF_PACKAGE_TURNS=0`: every actor is read. `NVF_LESS_CPU_STATS=1`: a line every few
//! seconds (`less cpu, package turns: …`).

use crate::game::{Game, RefExtra};
use fnv_sim::FormId;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// What the scan asks of an actor's extras.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Turn {
    dead: bool,
    ai_off: bool,
    rolled: bool,
    due: Option<f64>,
}

impl Turn {
    pub(crate) fn of(e: &RefExtra) -> Turn {
        Turn { dead: e.dead, ai_off: e.ai_off, rolled: e.npc_weapon_mods_rolled, due: e.package_due }
    }
}

/// Of the scans since the last line of the log.
#[derive(Default)]
pub(crate) struct Turns {
    /// Set by a test; else `NVF_PACKAGE_TURNS` decides.
    pub(crate) on: Option<bool>,
    /// Actors passed by unread.
    pub(crate) passed: u64,
    actors: u64,
    scans: u32,
    time: Duration,
    longest: Duration,
    since: Option<Instant>,
}

impl Turns {
    fn on(&self) -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        self.on.unwrap_or_else(|| *ON.get_or_init(|| std::env::var("NVF_PACKAGE_TURNS").ok().as_deref().map(str::trim) != Some("0")))
    }

    /// A scan begins (`NVF_LESS_CPU_STATS=1`).
    pub(crate) fn clock() -> Option<Instant> {
        static ON: OnceLock<bool> = OnceLock::new();
        ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1")).then(Instant::now)
    }

    /// The scan begun at `start` is over; it went through `actors`.
    pub(crate) fn scanned(&mut self, start: Option<Instant>, actors: usize) {
        let Some(start) = start else { return };
        let time = start.elapsed();
        self.scans += 1;
        self.actors += actors as u64;
        self.time += time;
        self.longest = self.longest.max(time);
        let since = *self.since.get_or_insert(start);
        if since.elapsed() < Duration::from_secs(5) {
            return;
        }
        let per = f64::from(self.scans);
        tracing::info!(
            "less cpu, package turns: {} scans of {:.0} actors, {:.0} passed by unread; {:.3} ms a scan, longest {:.3}",
            self.scans,
            self.actors as f64 / per,
            self.passed as f64 / per,
            self.time.as_secs_f64() * 1e3 / per,
            self.longest.as_secs_f64() * 1e3
        );
        *self = Turns { on: self.on, since: Some(Instant::now()), ..Turns::default() };
    }
}

impl Game<'_> {
    /// Whether the scan at `now`, whose next one is to be at `next` as far as it has got, has
    /// nothing to do for `a` but leave it alone (see the module).
    pub(crate) fn package_turn_waits(&mut self, a: FormId, now: f64, next: f64) -> bool {
        if !self.package_turns.on() {
            return false;
        }
        let Some(turn) = self.extra.turn(a) else { return false };
        if !(turn.dead || turn.ai_off || self.toggles.actors_ai_off) {
            // A turn sooner than the next scan brings that scan forward, if the actor is
            // there: that is asked of it as ever.
            if !turn.due.is_some_and(|d| now < d && next <= d) || self.needs_package_outfit(a, turn.rolled) {
                return false;
            }
            self.extra.touch_waiting_package();
        }
        self.package_turns.passed += 1;
        true
    }
}

#[cfg(test)]
#[path = "package_turns_tests.rs"]
mod tests;
