//! Which residents are looked at in a frame [design]. Everyone met in a session stays in the
//! residents' list (335 after one evening, 24 of them in the loaded area and 11 drawn), and
//! the list was walked several times a frame: levels, who is held, who fights, notes,
//! drawing. An actor out of the loaded area that nothing happened to gives the same answer
//! in each of them as in the frame before, so it is looked at
//!
//! - when something happened to it: its low update was due, a script moved, enabled,
//!   disabled or ordered it, it talks, another system put it somewhere ([`Watch::stir`]; the
//!   AI says for itself whom it touched, `fnv_ai::Ai::take_stirred`);
//! - when the loaded area, the staged place, the cell buffer or anybody's level changed, in
//!   a trip, after a wait or a jump of the clock: then everyone is ([`Watch::everyone_for`]);
//! - and in any case in every [`ROUND`]th frame, a [`ROUND`]th of the list at a time, so a
//!   change nobody told of is seen within a quarter of a second.
//!
//! Whoever is in the loaded area, on its way in, drawn or sat down is looked at in every
//! frame. The order is the list's, as before: what one resident's visit does the next one's
//! sees, and random draws come in the same order.
//!
//! `NVF_FAR_RESIDENTS=0`: everyone in every frame. `NVF_LESS_CPU_STATS=1`: a line every few
//! seconds (`less cpu, residents: …`), and those left out are checked now and then: one whose
//! level, presence or place is not what it was when it was last looked at counts as late.

use fnv_sim::form::FormMap;
use super::Streamer;
use fnv_sim::FormId;
use bevy::platform::collections::HashSet;

/// Everyone is looked at at least once in this many frames.
pub(super) const ROUND: usize = 16;

/// The cell buffer follows the loaded area a frame later (`cell_buffer::remember`), and its
/// carried cells one more.
pub(super) const AREA_FRAMES: u8 = 3;

/// `NVF_LESS_CPU_STATS=1`.
pub(super) fn stats_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"))
}

#[derive(Default)]
pub(super) struct Watch {
    /// For each of the list, the frames it is still looked at whatever its turn.
    left: Vec<u8>,
    /// Who is looked at in this frame: places in the list, in order.
    now: Vec<u32>,
    /// Frames in which everyone still is.
    everyone: u8,
    turn: usize,
    /// This frame has begun ([`Watch::begin`]).
    begun: bool,
    /// Where each actor is in the list.
    at: FormMap<u32>,
    /// The place staged behind a seamless door in the last frame.
    staged: (Option<u32>, HashSet<(i32, i32)>),
    /// `fnv_ai::Ai::level_changes` after the last look at the levels.
    pub(super) levels: u64,
    /// The world and its presence count when everyone's presence was last read.
    pub(super) presence: Option<(u64, u64)>,
    /// The AI's list of whom it touched, kept for its room.
    pub(super) told: Vec<FormId>,
    pub(super) stats: Stats,
}

/// What `NVF_LESS_CPU_STATS=1` counts, from one line to the next.
#[derive(Default)]
pub(super) struct Stats {
    frames: u32,
    looked: u64,
    whole: u32,
    /// Left out and found changed ([`super::Core::check_left_out`]).
    pub(super) late: u32,
    /// The last of them, in words.
    pub(super) last_late: String,
    /// Milliseconds: levels, keeping apart and talking, notes, drawing.
    pub(super) ms: [f64; 4],
    since: Option<std::time::Instant>,
    apart: (u64, u64),
}

impl Stats {
    /// Count the time since `t0` ([`clock`]) under `part`.
    pub(super) fn timed(&mut self, part: usize, t0: Option<std::time::Instant>) {
        if let Some(t0) = t0 {
            self.ms[part] += t0.elapsed().as_secs_f64() * 1e3;
        }
    }
}

/// The time now, with `NVF_LESS_CPU_STATS=1`.
pub(super) fn clock() -> Option<std::time::Instant> {
    stats_on().then(std::time::Instant::now)
}

impl Watch {
    /// The drive's frame starts: nobody was chosen for it yet.
    pub(super) fn new_frame(&mut self) {
        self.begun = false;
    }

    /// Everyone is looked at in this frame if nobody was chosen for it: a co-op guest may
    /// follow its host without looking at the levels, and the choice of the frame before
    /// knows nobody who has come since.
    pub(super) fn begin_late(&mut self, actors: impl ExactSizeIterator<Item = FormId>) {
        if !self.begun {
            self.begin(false, actors);
        }
    }

    /// A frame begins with `actors` in the list (it only grows). `on`: not everyone in every
    /// frame.
    pub(super) fn begin(&mut self, on: bool, actors: impl ExactSizeIterator<Item = FormId>) {
        self.begun = true;
        let n = actors.len();
        let had = self.at.len();
        if had != n {
            for (i, a) in actors.enumerate().skip(had) {
                self.at.insert(a, i as u32);
            }
            // Whoever is new is looked at in the next frame too, once it has joined the AI.
            self.left.resize(n, 2);
        }
        self.turn = (self.turn + 1) % ROUND;
        self.now.clear();
        let whole = !on || self.everyone > 0;
        self.everyone = self.everyone.saturating_sub(1);
        if whole {
            self.now.extend(0..n as u32);
        } else {
            self.now.extend(self.left.iter().enumerate().filter(|(i, left)| **left > 0 || i % ROUND == self.turn).map(|(i, _)| i as u32));
        }
        self.stats.frames += 1;
        self.stats.whole += u32::from(whole);
    }

    /// Everyone is looked at in the next `frames` frames.
    pub(super) fn everyone_for(&mut self, frames: u8) {
        self.everyone = self.everyone.max(frames);
    }

    /// Whether everyone is looked at in the next frame.
    pub(super) fn everyone_next(&self) -> bool {
        self.everyone > 0
    }

    /// The rest of this frame, from the `k`th of [`Watch::now`] on, looks at everyone, and
    /// the next frame too: somebody before them changed what they go by.
    pub(super) fn rest(&mut self, k: usize) {
        let from = if k == 0 { 0 } else { self.now[k - 1] + 1 };
        self.now.truncate(k);
        self.now.extend(from..self.left.len() as u32);
        self.everyone_for(1);
    }

    /// The `k`th to look at in this frame.
    pub(super) fn get(&self, k: usize) -> Option<usize> {
        self.now.get(k).map(|i| *i as usize)
    }

    /// Who is looked at in this frame, in the list's order.
    pub(super) fn now(&self) -> impl Iterator<Item = usize> + '_ {
        self.now.iter().map(|i| *i as usize)
    }

    /// Something happened to the `i`th of the list: it is looked at in the rest of this
    /// frame and in the next.
    pub(super) fn stir(&mut self, i: usize) {
        if let Some(left) = self.left.get_mut(i) {
            *left = 2;
            if let Err(at) = self.now.binary_search(&(i as u32)) {
                self.now.insert(at, i as u32);
            }
        }
    }

    /// Something happened to `actor` ([`Watch::stir`]).
    pub(super) fn stir_actor(&mut self, actor: FormId) {
        if let Some(i) = self.at.get(&actor) {
            self.stir(*i as usize);
        }
    }

    /// The last look of a frame at the `i`th begins. It is looked at in the next one as well,
    /// unless [`Watch::rests`] says otherwise at its end. Returns what that is to be given.
    pub(super) fn visit(&mut self, i: usize) -> u8 {
        std::mem::replace(&mut self.left[i], 2)
    }

    /// The `i`th, visited with `was` frames left, is out of the way with nothing under way.
    pub(super) fn rests(&mut self, i: usize, was: u8) {
        self.left[i] = was.saturating_sub(1);
    }

    /// Whether the place staged behind a seamless door is another than in the last frame, or
    /// has other cells.
    pub(super) fn staged_changed(&mut self, staged: Option<&Streamer>) -> bool {
        self.other_staged(staged.and_then(|s| s.interior), staged.into_iter().flat_map(|s| s.loaded.keys().copied()))
    }

    fn other_staged(&mut self, interior: Option<u32>, cells: impl Iterator<Item = (i32, i32)> + Clone) -> bool {
        if self.staged.0 == interior && cells.clone().count() == self.staged.1.len() && cells.clone().all(|c| self.staged.1.contains(&c)) {
            return false;
        }
        self.staged.0 = interior;
        self.staged.1.clear();
        self.staged.1.extend(cells);
        true
    }

    /// The frame is over: count it, and say every few seconds what was looked at.
    pub(super) fn tell(&mut self, ai: &fnv_ai::Ai) {
        if !stats_on() {
            return;
        }
        let s = &mut self.stats;
        s.looked += self.now.len() as u64;
        let since = *s.since.get_or_insert_with(std::time::Instant::now);
        if since.elapsed().as_secs_f32() < 5.0 || s.frames == 0 {
            return;
        }
        let (per, apart, high) = (f64::from(s.frames), ai.apart_reads(), ai.process_counts().0);
        bevy::log::info!(
            "less cpu, residents: {} known, {high} in the loaded area; {:.0} looked at a frame (all in {} of {} frames), {:.0} of {:.0} read to keep apart; levels {:.3} ms, apart and talk {:.3} ms, notes {:.3} ms, drawing {:.3} ms a frame; {} seen late",
            self.left.len(),
            s.looked as f64 / per,
            s.whole,
            s.frames,
            (apart.0 - s.apart.0) as f64 / per,
            (apart.1 - s.apart.1) as f64 / per,
            s.ms[0] / per,
            s.ms[1] / per,
            s.ms[2] / per,
            s.ms[3] / per,
            s.late
        );
        let c = ai.take_sandbox_counts();
        if c.choices > 0 {
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
            bevy::log::info!(
                "less cpu, sandbox: {} choices, {:.0} of {:.0} references in reach looked at; {:.3} ms a choice, longest {:.3}",
                c.choices,
                c.looked as f64 / f64::from(c.choices),
                c.of as f64 / f64::from(c.choices),
                ms(c.time) / f64::from(c.choices),
                ms(c.longest)
            );
        }
        *s = Stats { since: Some(std::time::Instant::now()), apart, ..Stats::default() };
    }

    /// Whether this is a frame to check those left out ([`super::Core::check_left_out`]).
    pub(super) fn checks(&self) -> bool {
        stats_on() && self.turn == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actors(n: u32) -> impl ExactSizeIterator<Item = FormId> {
        (0..n).map(|i| FormId(0x100 + i))
    }

    fn frame(w: &mut Watch, n: u32) -> Vec<usize> {
        w.begin(true, actors(n));
        w.now().collect()
    }

    /// Visit whoever this frame looks at; those of `busy` stay under way.
    fn draw(w: &mut Watch, busy: &[usize]) {
        for i in w.now().collect::<Vec<_>>() {
            let was = w.visit(i);
            if !busy.contains(&i) {
                w.rests(i, was);
            }
        }
    }

    #[test]
    fn whoever_is_out_of_the_way_is_looked_at_once_a_round_and_the_busy_ones_always() {
        let mut w = Watch::default();
        for _ in 0..3 {
            frame(&mut w, 100);
            draw(&mut w, &[7, 40]);
        }
        let mut seen = vec![0; 100];
        for _ in 0..ROUND {
            let now = frame(&mut w, 100);
            assert!(now.is_sorted() && now.len() <= 100usize.div_ceil(ROUND) + 2, "{now:?}");
            now.iter().for_each(|i| seen[*i] += 1);
            draw(&mut w, &[7, 40]);
        }
        for (i, n) in seen.into_iter().enumerate() {
            assert_eq!(n, if [7, 40].contains(&i) { ROUND } else { 1 }, "resident {i}");
        }
    }

    #[test]
    fn a_stirred_one_joins_this_frame_in_its_place_and_stays_for_the_next() {
        let mut w = Watch::default();
        for _ in 0..3 {
            frame(&mut w, 64);
            draw(&mut w, &[]);
        }
        let before = frame(&mut w, 64);
        let i = (0..64).find(|i| !before.contains(i) && (1..=3).all(|t| i % ROUND != (w.turn + t) % ROUND)).unwrap();
        w.stir_actor(FormId(0x100 + i as u32));
        w.stir(i);
        let now: Vec<usize> = w.now().collect();
        assert!(now.is_sorted() && now.len() == before.len() + 1 && now.contains(&i));
        draw(&mut w, &[]);
        assert!(frame(&mut w, 64).contains(&i));
        draw(&mut w, &[]);
        assert!(!frame(&mut w, 64).contains(&i));
        // An actor that is no resident is nobody's.
        w.stir_actor(FormId(0x99));
    }

    #[test]
    fn a_change_of_level_has_the_rest_looked_at_now_and_everyone_in_the_next_frame() {
        let mut w = Watch::default();
        for _ in 0..3 {
            frame(&mut w, 50);
            draw(&mut w, &[3, 20]);
        }
        let now = frame(&mut w, 50);
        let k = now.iter().position(|i| *i == 20).unwrap() + 1;
        w.rest(k);
        let mut want: Vec<usize> = now[..k].to_vec();
        want.extend(21..50);
        assert_eq!(w.now().collect::<Vec<_>>(), want);
        assert_eq!(frame(&mut w, 50).len(), 50);
        draw(&mut w, &[3, 20]);
        assert!(frame(&mut w, 50).len() < 10);
        w.rest(0);
        assert_eq!(w.now().count(), 50);
    }

    #[test]
    fn new_ones_are_looked_at_twice_and_switched_off_everyone_always_is() {
        let mut w = Watch::default();
        for _ in 0..4 {
            frame(&mut w, 40);
            draw(&mut w, &[]);
        }
        for _ in 0..2 {
            let now = frame(&mut w, 45);
            assert!((40..45).all(|i| now.contains(&i)), "{now:?}");
            draw(&mut w, &[]);
        }
        assert!(frame(&mut w, 45).len() < 10);
        draw(&mut w, &[]);
        w.begin(false, actors(45));
        assert_eq!(w.now().count(), 45);
        draw(&mut w, &[]);
        w.everyone_for(2);
        assert_eq!(frame(&mut w, 45).len(), 45);
        assert_eq!(frame(&mut w, 45).len(), 45);
        assert!(frame(&mut w, 45).len() < 10);
    }

    #[test]
    fn a_frame_that_chose_nobody_looks_at_everyone_the_new_ones_too() {
        let mut w = Watch::default();
        for _ in 0..4 {
            w.new_frame();
            frame(&mut w, 40);
            draw(&mut w, &[]);
        }
        // Chosen already: the choice stands.
        w.begin_late(actors(40));
        assert!(w.now().count() < 10);
        w.new_frame();
        w.begin_late(actors(42));
        assert_eq!(w.now().collect::<Vec<_>>(), (0..42).collect::<Vec<_>>());
        draw(&mut w, &[]);
    }

    #[test]
    fn another_staged_place_or_another_cell_of_it_is_noticed_once() {
        let mut w = Watch::default();
        let mut other = |i, c: &[(i32, i32)]| w.other_staged(i, c.iter().copied());
        assert!(!other(None, &[]));
        assert!(other(None, &[(0, 1), (0, 2)]));
        assert!(!other(None, &[(0, 2), (0, 1)]));
        assert!(other(None, &[(0, 1), (0, 3)]));
        assert!(other(Some(5), &[]));
        assert!(!other(Some(5), &[]));
        assert!(other(None, &[]));
    }
}
