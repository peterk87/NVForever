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
//! Most tables have no such row at all. Each column keeps the tick of its youngest change
//! (upstream's summary tick, which every table component has here), so
//! [`QueryFilter::table_may_match`] leaves a table that has been still since the system last ran
//! after one comparison, without a look at its ticks.
//!
//! For those tables in which nothing at all was written, the most of them, that comparison is
//! made before the query looks up its columns in the table ([`Quiet`],
//! storage/table/nvf_newest.rs).
//!
//! `NVF_ECS_SKIP_ROWS=0`: every row is asked for, as upstream does.
//!
//! [`QueryFilter::rows_may_match`]: super::QueryFilter::rows_may_match
//! [`QueryFilter::filter_fetch`]: super::QueryFilter::filter_fetch
//! [`QueryFilter::table_may_match`]: super::QueryFilter::table_may_match

use core::{
    cell::UnsafeCell,
    ops::Range,
    sync::atomic::{AtomicU8, Ordering::Relaxed},
};

use bevy_ptr::{ThinSlicePtr, UnsafeCellDeref};

use crate::{
    archetype::Archetypes,
    change_detection::{Tick, MAX_CHANGE_AGE},
    query::{DebugCheckedUnwrap, QueryFilter},
    storage::Tables,
};

use super::StorageId;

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
pub(super) fn is_on() -> bool {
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

/// The question whether a table was written at all since the last run.
#[derive(Clone, Copy)]
pub(super) struct Quiet {
    /// Whether that says anything about the query.
    ask: bool,
    last_run: Tick,
    this_run: Tick,
}

impl Quiet {
    /// `only_changes`: that of the query's state.
    #[inline]
    pub(super) fn new<F: QueryFilter>(only_changes: bool, last_run: Tick, this_run: Tick) -> Self {
        Self {
            ask: F::ONLY_CHANGES && only_changes && is_on(),
            last_run,
            this_run,
        }
    }

    /// Whether the filter would refuse every row of this table or archetype.
    ///
    /// # Safety
    ///
    /// It must be one of those that the query matched, a table if `is_dense` and an archetype
    /// otherwise.
    #[inline(always)]
    pub(super) unsafe fn skips<F: QueryFilter>(
        &self,
        tables: &Tables,
        archetypes: &Archetypes,
        storage: StorageId,
        is_dense: bool,
    ) -> bool {
        if !(F::ONLY_CHANGES && self.ask) {
            return false;
        }
        // SAFETY: The caller ensures that it is a table or an archetype, and matched ones are
        // there.
        let table = unsafe {
            if is_dense {
                storage.table_id
            } else {
                archetypes.get(storage.archetype_id).debug_checked_unwrap().table_id()
            }
        };
        // SAFETY: As above.
        let newest = unsafe { tables.newest_tick(table) };
        !newest.may_be_newer_than(self.last_run, self.this_run)
    }
}
