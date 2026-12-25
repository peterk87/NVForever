//! NVForever, code asked for ahead (engine/vendor/README.md): the game's schedules run some two
//! thousand systems and conditions a frame, one after another, each once. Between two runs of
//! one of them the frame goes through far more code and data than a core keeps near itself, so
//! nearly every one of them starts with a wait for its own first instructions. What comes next
//! is known, though, since the order of a schedule is fixed. So while one system runs, the start
//! of the code of the ones after it is asked for: a request that nothing waits for.
//!
//! The list is made when the schedule is built and holds addresses only. Asking for an address
//! reads nothing and can never fault, whatever has become of it. A line that was asked for a
//! moment before, for a neighbour or for the same condition of another system, is left out.
//!
//! `NVF_AHEAD=0` turns it off; `NVF_AHEAD=<systems ahead>,<bytes of code>` sets how much.
//!
//! The same list says in which order the code of a frame runs, and a linker that puts it in
//! that order spares more of the waiting still: `NVF_RUN_ORDER=<file>` writes it down, half a
//! minute after the start (README.md, "The order of the code").

use crate::schedule::SystemSchedule;
use alloc::{format, vec::Vec};
use bevy_platform::collections::HashMap;
use fixedbitset::FixedBitSet;
use std::{io::Write, path::PathBuf, sync::OnceLock, time::Instant};

/// How far ahead, and how much of each. [measured: README.md]
const FAR: usize = 2;
const CODE: usize = 1024;

/// The size of a cache line.
const LINE: usize = if cfg!(target_vendor = "apple") {
    128
} else {
    64
};

/// A line is not asked for again before so many other systems and conditions were.
const AGAIN: usize = 32;

/// The lines of code to ask for: `at`, which is the start of one, and those after it, a bit
/// for each.
#[derive(Clone, Copy)]
struct Lines {
    at: usize,
    which: u64,
}

#[derive(Default)]
pub(super) struct Ahead {
    /// Where the systems and conditions begin.
    codes: Vec<usize>,
    /// For each system of the schedule, the end of its own part of `codes`: the conditions
    /// that are asked before it, and itself.
    ends: Vec<u32>,
    lines: Vec<Lines>,
    /// The end of each system's part of `lines`.
    lines_ends: Vec<u32>,
    far: usize,
    written: bool,
}

impl Ahead {
    pub(super) const fn new() -> Self {
        Self {
            codes: Vec::new(),
            ends: Vec::new(),
            lines: Vec::new(),
            lines_ends: Vec::new(),
            far: 0,
            written: false,
        }
    }

    pub(super) fn clear(&mut self) {
        self.codes.clear();
        self.ends.clear();
        self.lines.clear();
        self.lines_ends.clear();
    }

    /// Makes the list, without the systems that `never` run. `sets` gives the sets whose
    /// conditions are asked before a system.
    pub(super) fn fill<'a>(
        &mut self,
        schedule: &SystemSchedule,
        never: &FixedBitSet,
        sets: impl Fn(usize) -> &'a [usize],
    ) {
        self.clear();
        let [far, code] = wanted();
        self.far = far;
        if far == 0 && order_file().is_none() {
            return;
        }
        for (i, entry) in schedule.systems.iter().enumerate() {
            if never.contains(i) {
                self.ends.push(self.codes.len() as u32);
                continue;
            }
            let before = sets(i)
                .iter()
                .flat_map(|&set| &schedule.set_conditions[set]);
            for c in before.chain(&schedule.system_conditions[i]) {
                self.codes.push(c.condition.nvf_code()[0] as usize);
            }
            self.codes.push(entry.system.nvf_code()[1] as usize);
            self.ends.push(self.codes.len() as u32);
        }
        if far != 0 {
            self.choose(code);
        }
    }

    /// Makes `lines` from `codes`, for `code` bytes of each.
    fn choose(&mut self, code: usize) {
        // When a line was last asked for.
        let mut last = HashMap::<usize, usize>::default();
        let mut nth = 0;
        for &end in &self.ends {
            while nth < end as usize {
                let start = self.codes[nth];
                nth += 1;
                let at = start & !(LINE - 1);
                let many = (start + code).div_ceil(LINE) - at / LINE;
                let mut which = 0;
                for bit in 0..many.min(u64::BITS as usize) {
                    let line = at + bit * LINE;
                    if last.get(&line).is_none_or(|before| nth - before > AGAIN) {
                        last.insert(line, nth);
                        which |= 1 << bit;
                    }
                }
                if which != 0 {
                    self.lines.push(Lines { at, which });
                }
            }
            self.lines_ends.push(self.lines.len() as u32);
        }
    }

    /// The addresses of the code of each system, with those of its conditions before them.
    #[cfg(test)]
    pub(super) fn codes(&self) -> Vec<Vec<usize>> {
        let mut begin = 0;
        let part = |&end: &u32| {
            let part = &self.codes[begin..end as usize];
            begin = end as usize;
            part.to_vec()
        };
        self.ends.iter().map(part).collect()
    }

    /// The schedule runs now.
    #[inline]
    pub(super) fn begin(&mut self) {
        if let Some(file) = order_file() {
            self.write(file);
        }
    }

    /// Adds the schedule to `NVF_RUN_ORDER`, once: the thread, the address of
    /// [`nvf_run_order_base`] (what the linker calls it says where the addresses are), and those
    /// of the systems and conditions in their order.
    #[cold]
    fn write(&mut self, (file, start): &(PathBuf, Instant)) {
        if self.written || self.codes.is_empty() || start.elapsed().as_secs() < 30 {
            return;
        }
        self.written = true;
        let mut line = format!(
            "{:?} {}",
            std::thread::current().id(),
            nvf_run_order_base as *const () as usize
        );
        for code in &self.codes {
            line += &format!(" {code}");
        }
        line.push('\n');
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file);
        if let Err(e) = file.and_then(|mut file| file.write_all(line.as_bytes())) {
            log::warn!("NVF_RUN_ORDER: {e}");
        }
    }

    /// System `index` is next: asks for what comes [`FAR`] systems later (before the first
    /// system also for all until there).
    #[inline]
    pub(super) fn ask(&self, index: usize) {
        if self.far == 0 {
            return;
        }
        let to = index + self.far;
        let Some(&end) = self.lines_ends.get(to) else {
            return;
        };
        let begin = if index == 0 { 0 } else { self.lines_ends[to - 1] };
        for lines in &self.lines[begin as usize..end as usize] {
            let mut which = lines.which;
            while which != 0 {
                nvf_ask_code(lines.at + which.trailing_zeros() as usize * LINE);
                which &= which - 1;
            }
        }
    }
}

/// Where to write the order the code runs in, and when the first schedule was made.
#[inline]
fn order_file() -> Option<&'static (PathBuf, Instant)> {
    static FILE: OnceLock<Option<(PathBuf, Instant)>> = OnceLock::new();
    FILE.get_or_init(|| {
        let file = std::env::var_os("NVF_RUN_ORDER").filter(|file| !file.is_empty())?;
        Some((file.into(), Instant::now()))
    })
    .as_ref()
}

/// Known by its name in the program's symbol table.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn nvf_run_order_base() {
    core::hint::black_box(());
}

/// Systems ahead, bytes of code.
fn wanted() -> [usize; 2] {
    static WANTED: OnceLock<[usize; 2]> = OnceLock::new();
    *WANTED.get_or_init(|| {
        let mut w = [FAR, CODE];
        if let Ok(v) = std::env::var("NVF_AHEAD") {
            for (w, v) in w.iter_mut().zip(v.split(',')) {
                if let Ok(v) = v.trim().parse() {
                    *w = v;
                }
            }
        }
        w
    })
}

/// Asks for the cache line of code at `at`. On x86 it comes as data into the second-level
/// cache, which holds both; the core's own cache for code then has it near.
#[inline(always)]
fn nvf_ask_code(at: usize) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a prefetch reads nothing and never faults.
    unsafe {
        use core::arch::x86_64::{_MM_HINT_T1, _mm_prefetch};
        _mm_prefetch::<_MM_HINT_T1>(core::ptr::without_provenance(at));
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a prefetch reads nothing and never faults.
    unsafe {
        core::arch::asm!("prfm plil1keep, [{}]", in(reg) at, options(nostack, preserves_flags, readonly));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = at;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines asked for by each call of [`Ahead::ask`].
    fn asked(ahead: &Ahead) -> Vec<Vec<usize>> {
        let mut begin = 0;
        let part = |&end: &u32| {
            let part = &ahead.lines[begin..end as usize];
            begin = end as usize;
            let bits = |l: &Lines| {
                let l = *l;
                (0..64).filter(move |bit| l.which >> bit & 1 != 0).map(move |bit| l.at / LINE + bit)
            };
            part.iter().flat_map(bits).collect()
        };
        ahead.lines_ends.iter().map(part).collect()
    }

    #[test]
    fn a_line_is_asked_for_once_in_a_while() {
        let mut ahead = Ahead::new();
        // Three systems: the second begins in the fourth line of the first and has a condition
        // that is the first system's code; the third is far off, and begins within a line.
        ahead.codes = [100 * LINE, 100 * LINE, 103 * LINE, 500 * LINE + 8].into();
        ahead.ends = [1, 3, 4].into();
        ahead.choose(8 * LINE);
        let run = |from: usize, to: usize| (from..to).collect::<Vec<_>>();
        assert_eq!(asked(&ahead), [run(100, 108), run(108, 111), run(500, 509)]);

        // The same one again and again.
        ahead.clear();
        ahead.codes = alloc::vec![7 * LINE; 100];
        ahead.ends = (1..=100).collect();
        ahead.choose(LINE);
        let asked = asked(&ahead);
        let when: Vec<_> = (0..100).filter(|&i| !asked[i].is_empty()).collect();
        assert_eq!(when, [0, AGAIN + 1, 2 * (AGAIN + 1), 3 * (AGAIN + 1)]);
    }
}
