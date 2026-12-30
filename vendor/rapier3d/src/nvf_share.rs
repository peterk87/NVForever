//! NVForever, contacts found on several threads (README.nvforever.md): the contacts of the pairs
//! that may touch are worked out pair by pair, each into its own place, and what comes of them
//! for the others (islands, colors, events) is done afterwards in the order of the pairs. Upstream
//! hands the pairs to `rayon` with its `parallel` feature, which starts threads of its own and
//! changes how the constraints are solved. Here the program says who helps ([`set_share`]), and
//! nothing else is different: the results are the same to the bit, with helpers and without.

use std::sync::{PoisonError, RwLock};

/// Calls the piece once with each number below the count, on this thread and on any others, in
/// no particular order; every call is over when it returns.
pub type Share = fn(usize, &(dyn Fn(usize) + Sync));

static SHARE: RwLock<Option<Share>> = RwLock::new(None);

/// Who the contacts are shared with from the next step on, in every world; `None`: nobody.
pub fn set_share(share: Option<Share>) {
    *SHARE.write().unwrap_or_else(PoisonError::into_inner) = share;
}

/// Who they are shared with now.
pub(crate) fn wanted() -> Option<Share> {
    *SHARE.read().unwrap_or_else(PoisonError::into_inner)
}

/// Assign indices here: a safe callback cannot be trusted to supply disjoint,
/// in-range indices to the raw pointer writes in the contacts and CCD loops.
#[cfg(not(any(feature = "parallel", feature = "unsync-callbacks")))]
pub(crate) fn run(share: Share, count: usize, piece: &(dyn Fn(usize) + Sync)) {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let next = AtomicUsize::new(0);
    share(count, &|_| {
        if let Ok(i) = next.fetch_update(Relaxed, Relaxed, |n| (n < count).then(|| n + 1)) {
            piece(i);
        }
    });
    for i in next.into_inner()..count {
        piece(i);
    }
}
