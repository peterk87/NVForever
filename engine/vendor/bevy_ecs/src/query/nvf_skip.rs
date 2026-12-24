//! NVForever, rows skipped together (engine/vendor/README.md): a query that only wants rows
//! that changed looks at a stretch of ticks at once before it looks at each row.
//!
//! Most rows of most tables did not change since a system last ran, and dozens of systems ask
//! for the few that did. Upstream asks every filter about every row. The ticks of a component
//! lie side by side in its table, so whether any of [`ROWS`] of them is new is a few vector
//! instructions, and a stretch without one is left at once.
//!
//! The outcome is the same. [`QueryFilter::rows_may_match`] says "no" only if
//! [`QueryFilter::filter_fetch`] would say so for every row of the stretch, and nothing changes
//! that before the query has passed them: it is the only one with access to these components,
//! and it has given out none of these rows yet, nor will it. A query on several threads asks
//! each about its own rows only.
//!
//! `NVF_ECS_SKIP_ROWS=0`: every row is asked for, as upstream does.
//!
//! [`QueryFilter::rows_may_match`]: super::QueryFilter::rows_may_match
//! [`QueryFilter::filter_fetch`]: super::QueryFilter::filter_fetch

use core::{
    cell::UnsafeCell,
    ops::Range,
    sync::atomic::{AtomicU8, Ordering::Relaxed},
};

use bevy_ptr::{ThinSlicePtr, UnsafeCellDeref};

use crate::change_detection::{Tick, MAX_CHANGE_AGE};

/// A stretch: 256 bytes of ticks for each component.
pub(super) const ROWS: u32 = 64;

/// Shorter ones are not worth a look of their own.
const FEW: u32 = 8;

const OFF: u8 = 1;
const ON: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(0);

/// For tests and measurements that compare both ways in one process.
#[doc(hidden)]
pub fn set_skip_rows(on: bool) {
    STATE.store(if on { ON } else { OFF }, Relaxed);
}

#[inline]
fn is_on() -> bool {
    match STATE.load(Relaxed) {
        ON => true,
        OFF => false,
        _ => read(),
    }
}

#[cold]
fn read() -> bool {
    #[cfg(feature = "std")]
    let on = !std::env::var("NVF_ECS_SKIP_ROWS").is_ok_and(|v| v.trim() == "0");
    #[cfg(not(feature = "std"))]
    let on = true;
    set_skip_rows(on);
    on
}

/// Whether it is worth asking about these rows together.
#[inline]
pub(super) fn worth_a_look(rows: &Range<u32>) -> bool {
    rows.end - rows.start >= FEW && is_on()
}

/// Whether [`Tick::is_newer_than`] is true for any of these rows.
///
/// # Safety
///
/// `rows` must be in range of the table the ticks are from, and nobody may write their ticks
/// meanwhile.
#[inline]
pub(super) unsafe fn any_newer(
    ticks: &ThinSlicePtr<'_, UnsafeCell<Tick>>,
    rows: Range<u32>,
    last_run: Tick,
    this_run: Tick,
) -> bool {
    // SAFETY: The caller ensures that the rows are in range.
    let ticks = unsafe { ticks.slice_unchecked(rows.start as usize..rows.end as usize) };
    // The youngest of them, in a loop without a way out: this is what becomes vectors.
    let youngest = ticks.iter().fold(u32::MAX, |youngest, tick| {
        // SAFETY: The caller ensures that nobody writes it.
        let tick = *unsafe { tick.deref() };
        youngest.min(this_run.relative_to(tick).get())
    });
    let since_system = this_run.relative_to(last_run).get().min(MAX_CHANGE_AGE);
    since_system > youngest.min(MAX_CHANGE_AGE)
}
