//! Support for the A* in [`crate::path`] (perf round 5): how searches are tuned, a reused
//! dense node store, the per-search expansion cap and a short-lived cache of searches that
//! ran into a limit.
//!
//! None of this changes which path a search finds: the dense store and the hashed one
//! answer the same questions in the same order, so the search pops and relaxes exactly
//! the same triangles. Only a search that reaches the cap behaves differently: it stops
//! there with [`crate::PathError::TooFar`], the error a search cut by
//! [`crate::PathParams::max_expanded`] has always returned, and the same search asked again
//! within the cache's lifetime returns that error at once [engine choice].

use crate::path::{PathError, PathParams};
use crate::graph::Space;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// Default for `NVF_NAV_EXPAND_CAP`: above the 10,000-expansion backwards check (so an
/// enclosed goal is still called unreachable, not cut) and twice the 4,000 to 6,000
/// triangles long reachable paths expand in the battle scenes (path.rs
/// `REVERSE_CHECK_AFTER`) [engine choice: a few ms on the main thread].
pub const DEFAULT_EXPAND_CAP: usize = 12_000;

/// Default lifetime of a cached failed search (`NVF_NAV_FAIL_CACHE`) [engine choice].
pub const DEFAULT_FAIL_TTL: Duration = Duration::from_secs(3);

/// The most failed searches remembered at once; the oldest goes first [engine choice].
const FAIL_CACHE_MAX: usize = 256;

/// How path searches run. Read once from the environment ([`SearchTuning::from_env`]);
/// [`SearchTuning::OLD`] is the search before round 5.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchTuning {
    /// `NVF_NAV_FAST_ASTAR` (default on): a dense, generation-stamped node store and open
    /// heap reused across searches, instead of a fresh SipHash map and heap per search.
    pub fast: bool,
    /// `NVF_NAV_EXPAND_CAP` (default [`DEFAULT_EXPAND_CAP`], `0` = none): the most
    /// triangles one [`crate::NavGraph::find_path`] expands over all its legs, on top of
    /// [`PathParams::max_expanded`]; a leg searched a second time may spend half of it again
    /// ([`cap_second_try`]).
    pub expand_cap: usize,
    /// `NVF_NAV_FAIL_CACHE` (default on, [`DEFAULT_FAIL_TTL`]; `0` = off; a number above 1
    /// is the lifetime in ms): how long a search that ran into a limit is remembered.
    pub fail_ttl: Option<Duration>,
}

impl SearchTuning {
    /// The search as it was before round 5.
    pub const OLD: SearchTuning = SearchTuning { fast: false, expand_cap: 0, fail_ttl: None };
    /// Round 5's defaults, whatever the environment says.
    pub const NEW: SearchTuning = SearchTuning { fast: true, expand_cap: DEFAULT_EXPAND_CAP, fail_ttl: Some(DEFAULT_FAIL_TTL) };

    /// The tuning the environment asks for (read once per process).
    pub fn from_env() -> SearchTuning {
        static TUNING: std::sync::OnceLock<SearchTuning> = std::sync::OnceLock::new();
        *TUNING.get_or_init(|| {
            let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string());
            let fast = var("NVF_NAV_FAST_ASTAR").is_none_or(|v| v != "0");
            let expand_cap = var("NVF_NAV_EXPAND_CAP").and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_EXPAND_CAP);
            let fail_ttl = match var("NVF_NAV_FAIL_CACHE").as_deref() {
                Some("0") => None,
                Some(v) => match v.parse::<u64>() {
                    Ok(ms) if ms > 1 => Some(Duration::from_millis(ms)),
                    _ => Some(DEFAULT_FAIL_TTL),
                },
                None => Some(DEFAULT_FAIL_TTL),
            };
            let t = SearchTuning { fast, expand_cap, fail_ttl };
            if t != SearchTuning::NEW {
                tracing::info!("nav: path search tuning from the environment: {t:?}");
            }
            t
        })
    }
}

impl Default for SearchTuning {
    fn default() -> Self {
        SearchTuning::from_env()
    }
}

// ---------------------------------------------------------------------------------------
// Expansion cap over one find_path

thread_local! {
    /// Expansions the running [`crate::NavGraph::find_path`] may still spend, and whether a
    /// search stopped because they ran out.
    static CAP: Cell<(usize, bool)> = const { Cell::new((usize::MAX, false)) };
}

/// Start a find_path's expansion allowance (0 = unlimited); returns the one it replaces,
/// for [`cap_restore`].
pub(crate) fn cap_begin(cap: usize) -> (usize, bool) {
    CAP.with(|c| c.replace((if cap == 0 { usize::MAX } else { cap }, false)))
}

pub(crate) fn cap_restore(prev: (usize, bool)) {
    CAP.with(|c| c.set(prev));
}

/// Expansions left for this find_path.
pub(crate) fn cap_left() -> usize {
    CAP.with(|c| c.get().0)
}

/// A search expanded `n` triangles; `hit` when it stopped at the cap.
pub(crate) fn cap_spend(n: usize, hit: bool) {
    CAP.with(|c| {
        let (left, was) = c.get();
        c.set((left.saturating_sub(n), was || hit));
    });
}

/// A leg's second search, straight for its end (`NavGraph::search_leg`), may spend half of
/// `cap` again: it finds its way in far fewer expansions than the first one ran out in, and
/// with nothing left it would end before it began [engine choice].
pub(crate) fn cap_second_try(cap: usize) {
    CAP.with(|c| {
        let (left, hit) = c.get();
        c.set((left.max(cap / 2), hit));
    });
}

/// Whether a search of this find_path stopped at the cap (tests; diagnostics).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cap_hit() -> bool {
    CAP.with(|c| c.get().1)
}

// ---------------------------------------------------------------------------------------
// Node stores

/// What A* keeps per triangle it has reached ([`crate::path`]'s node type).
pub(crate) trait NodeStore<N: Copy> {
    fn get(&self, t: u32) -> Option<&N>;
    fn get_mut(&mut self, t: u32) -> Option<&mut N>;
    fn insert(&mut self, t: u32, n: N);
}

impl<N: Copy> NodeStore<N> for std::collections::HashMap<u32, N> {
    fn get(&self, t: u32) -> Option<&N> {
        std::collections::HashMap::get(self, &t)
    }
    fn get_mut(&mut self, t: u32) -> Option<&mut N> {
        std::collections::HashMap::get_mut(self, &t)
    }
    fn insert(&mut self, t: u32, n: N) {
        std::collections::HashMap::insert(self, t, n);
    }
}

/// A node store indexed by triangle: per triangle a generation stamp and an index into a
/// pool of nodes, so a new search costs one counter increment and a pool clear (8 bytes
/// per triangle of the largest graph searched, per thread that searches).
#[derive(Debug)]
pub(crate) struct Dense<N> {
    gen: u32,
    /// (generation, pool index) per triangle.
    slot: Vec<(u32, u32)>,
    pool: Vec<N>,
}

impl<N> Default for Dense<N> {
    fn default() -> Self {
        Dense { gen: 0, slot: Vec::new(), pool: Vec::new() }
    }
}

impl<N: Copy> Dense<N> {
    /// Start a search over a graph of `tris` triangles.
    pub(crate) fn begin(&mut self, tris: usize) {
        if self.slot.len() < tris {
            self.slot.resize(tris, (0, 0));
        }
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.slot.iter_mut().for_each(|s| s.0 = 0);
            self.gen = 1;
        }
        self.pool.clear();
    }
}

impl<N: Copy> NodeStore<N> for Dense<N> {
    #[inline]
    fn get(&self, t: u32) -> Option<&N> {
        match self.slot.get(t as usize) {
            Some(&(g, i)) if g == self.gen => Some(&self.pool[i as usize]),
            _ => None,
        }
    }
    #[inline]
    fn get_mut(&mut self, t: u32) -> Option<&mut N> {
        match self.slot.get(t as usize) {
            Some(&(g, i)) if g == self.gen => Some(&mut self.pool[i as usize]),
            _ => None,
        }
    }
    #[inline]
    fn insert(&mut self, t: u32, n: N) {
        let t = t as usize;
        if t >= self.slot.len() {
            self.slot.resize(t + 1, (0, 0));
        }
        let (g, i) = self.slot[t];
        if g == self.gen {
            self.pool[i as usize] = n;
        } else {
            self.slot[t] = (self.gen, self.pool.len() as u32);
            self.pool.push(n);
        }
    }
}

/// Run `f` with this thread's reused scratch of type `S`; `None` when it is in use
/// already (a search inside a search), and the caller falls back to a fresh one.
pub(crate) fn with_scratch<S: Default + 'static, R>(key: &'static std::thread::LocalKey<RefCell<S>>, f: impl FnOnce(&mut S) -> R) -> Option<R> {
    key.with(|cell| cell.try_borrow_mut().ok().map(|mut s| f(&mut s)))
}

// ---------------------------------------------------------------------------------------
// Failed-search cache

/// Searches that ran into a limit ([`PathError::TooFar`]), by the start's walkable area,
/// the goal triangle and the whole of the parameters, each kept until its time is up.
#[derive(Debug, Default)]
pub(crate) struct FailCache {
    entries: Vec<FailEntry>,
}

#[derive(Debug)]
struct FailEntry {
    start_area: u32,
    start_space: Option<Space>,
    goal: u32,
    params: PathParams,
    until: Instant,
    err: PathError,
}

impl FailCache {
    /// The remembered failure for this search, if one is still live at `now`.
    pub(crate) fn get(&mut self, start_area: u32, start_space: Option<Space>, goal: u32, p: &PathParams, now: Instant) -> Option<PathError> {
        self.entries.retain(|e| e.until > now);
        self.entries
            .iter()
            .find(|e| e.start_area == start_area && e.start_space == start_space && e.goal == goal && e.params == *p)
            .map(|e| e.err.clone())
    }

    /// Remember a failure until `now + ttl`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn put(&mut self, start_area: u32, start_space: Option<Space>, goal: u32, p: &PathParams, err: PathError, now: Instant, ttl: Duration) {
        self.entries.retain(|e| e.until > now && !(e.start_area == start_area && e.start_space == start_space && e.goal == goal && e.params == *p));
        if self.entries.len() >= FAIL_CACHE_MAX {
            self.entries.remove(0);
        }
        self.entries.push(FailEntry { start_area, start_space, goal, params: p.clone(), until: now + ttl, err });
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}
