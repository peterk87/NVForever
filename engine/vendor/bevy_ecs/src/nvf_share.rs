//! NVForever, shared loops (engine/vendor/README.md): work in pieces, done by the thread that
//! asks and by the pool threads that have time.
//!
//! `TaskPool::scope` hands every piece to the pool. The thread that asked then takes tasks
//! from the pool's one queue until its own are done, and the next one there may be anybody's:
//! the main thread, waiting for a few microseconds of skinned mesh bounds, encoded a whole
//! render pass in more than half of the frames [observed: sampled call stacks, a crowded
//! place, 8.6 % of the main thread's time]. Without taking tasks it would wait for a pool
//! thread to finish such a pass before that thread began with the piece.
//!
//! Here the thread that asks begins at once and takes piece after piece. Tasks in the pool do
//! the same, as many as could be of use. One that gets its turn late finds the loop closed and
//! ends; nobody waits for it. So a loop takes no longer than its pieces one after another, plus
//! at most the rest of one piece a helper is in.
//!
//! `NVF_SHARED_LOOPS=0`: the pool's `scope`, as upstream has it.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use bevy_tasks::ComputeTaskPool;
use core::{
    any::Any,
    panic::AssertUnwindSafe,
    sync::atomic::{
        AtomicU8, AtomicUsize,
        Ordering::{AcqRel, Acquire, Relaxed},
    },
};
use std::{
    panic::{catch_unwind, resume_unwind},
    sync::Mutex,
    thread::Thread,
};

const OFF: u8 = 1;
const ON: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(0);

/// For tests and measurements that compare both ways in one process.
#[doc(hidden)]
pub fn set_shared_loops(on: bool) {
    STATE.store(if on { ON } else { OFF }, Relaxed);
}

fn is_on() -> bool {
    match STATE.load(Relaxed) {
        ON => true,
        OFF => false,
        _ => {
            let on = !std::env::var("NVF_SHARED_LOOPS").is_ok_and(|v| v.trim() == "0");
            set_shared_loops(on);
            on
        }
    }
}

/// Calls `piece` once with each number below `count`, on this thread and on threads of the
/// [`ComputeTaskPool`], in no particular order. Every call is over when this returns.
///
/// A panic in a piece comes out here, after the pieces that had begun; the rest are left out.
///
/// # Panics
/// The [`ComputeTaskPool`] is not initialized.
pub fn share(count: usize, piece: impl Fn(usize) + Sync) {
    let pool = ComputeTaskPool::get();
    match count {
        0 => return,
        1 => return piece(0),
        _ => {}
    }
    if !is_on() {
        pool.scope(|scope| {
            for n in 0..count {
                let piece = &piece;
                scope.spawn(async move { piece(n) });
            }
        });
        return;
    }
    let piece: &(dyn Fn(usize) + Sync) = &piece;
    // SAFETY: Only the lifetime changes. Whoever calls it is counted in `Loop::inside`, and
    // this function does not return, nor unwind, before it has closed the loop and nobody is
    // inside any more.
    let piece: &'static (dyn Fn(usize) + Sync) = unsafe { core::mem::transmute(piece) };
    let shared = Arc::new(Loop {
        piece,
        count,
        next: AtomicUsize::new(0),
        inside: AtomicUsize::new(0),
        panic: Mutex::new(None),
        asker: std::thread::current(),
    });
    for _ in 0..pool.thread_num().min(count - 1) {
        let shared = shared.clone();
        pool.spawn(async move { shared.help() }).detach();
    }
    shared.pieces();
    shared.close();
    let panic = shared.panic.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(payload) = panic {
        resume_unwind(payload);
    }
}

/// [`share`] with an answer from every piece, in their order.
pub fn share_map<R: Send>(count: usize, piece: impl Fn(usize) -> R + Sync) -> Vec<R> {
    if count == 1 {
        return alloc::vec![piece(0)];
    }
    let answers: Vec<Mutex<Option<R>>> = (0..count).map(|_| Mutex::new(None)).collect();
    share(count, |n| {
        let answer = piece(n);
        *answers[n].lock().unwrap() = Some(answer);
    });
    answers.into_iter().map(|a| a.into_inner().unwrap().expect("every piece was called")).collect()
}

/// [`share_map`] over the chunks of a slice, `len` long but for the last.
pub fn share_chunks<T: Sync, R: Send>(all: &[T], len: usize, piece: impl Fn(&[T]) -> R + Sync) -> Vec<R> {
    share_map(all.len().div_ceil(len), |n| piece(&all[n * len..all.len().min((n + 1) * len)]))
}

/// [`share_chunks`] with chunks to write to.
pub fn share_chunks_mut<T: Send, R: Send>(all: &mut [T], len: usize, piece: impl Fn(&mut [T]) -> R + Sync) -> Vec<R> {
    let chunks: Vec<Mutex<&mut [T]>> = all.chunks_mut(len).map(Mutex::new).collect();
    share_map(chunks.len(), |n| piece(&mut chunks[n].lock().unwrap()))
}

/// In [`Loop::inside`]: the thread that asked is done handing out pieces.
const CLOSED: usize = 1;
/// In [`Loop::inside`]: one helper.
const ONE: usize = 2;

struct Loop {
    /// Only for the asker, and for a helper between `enter` and `leave`.
    piece: &'static (dyn Fn(usize) + Sync),
    count: usize,
    next: AtomicUsize,
    /// The helpers at work, times [`ONE`], and [`CLOSED`].
    inside: AtomicUsize,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
    asker: Thread,
}

impl Loop {
    /// Takes pieces until there are none.
    fn pieces(&self) {
        let done = catch_unwind(AssertUnwindSafe(|| loop {
            let n = self.next.fetch_add(1, Relaxed);
            if n >= self.count {
                break;
            }
            (self.piece)(n);
        }));
        if let Err(payload) = done {
            // Nobody begins another.
            self.next.store(self.count, Relaxed);
            let mut first = self.panic.lock().unwrap_or_else(|e| e.into_inner());
            if first.is_none() {
                *first = Some(payload);
            } else {
                // Kept for good: to drop it may panic as well, and then a helper would not be
                // counted out, or the asker would leave while helpers are at work.
                core::mem::forget(payload);
            }
        }
    }

    fn help(&self) {
        // Once closed, `piece` may be gone.
        let enter = |inside: usize| (inside & CLOSED == 0).then_some(inside + ONE);
        if self.inside.fetch_update(Acquire, Relaxed, enter).is_err() {
            return;
        }
        self.pieces();
        if self.inside.fetch_sub(ONE, AcqRel) == ONE | CLOSED {
            self.asker.unpark();
        }
    }

    /// Lets nobody in any more, and waits for those inside.
    fn close(&self) {
        let mut inside = self.inside.fetch_or(CLOSED, AcqRel) | CLOSED;
        let mut spins = 0;
        while inside != CLOSED {
            // Most often a helper is in the last piece, and pieces are short.
            if spins < 200 {
                spins += 1;
                core::hint::spin_loop();
            } else {
                std::thread::park();
            }
            inside = self.inside.load(Acquire);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_tasks::TaskPool;
    use std::{
        panic::panic_any,
        time::{Duration, Instant},
    };

    /// What a piece may panic with, whatever it is.
    struct Bomb;
    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!("dropped");
        }
    }

    #[test]
    fn a_second_panic_is_nothing_to_wait_for() {
        ComputeTaskPool::get_or_init(TaskPool::default);
        set_shared_loops(true);
        for _ in 0..50 {
            let begun = AtomicUsize::new(0);
            let done = catch_unwind(AssertUnwindSafe(|| {
                share(3, |_| {
                    begun.fetch_add(1, AcqRel);
                    // Together, if the pool has a thread for it.
                    let start = Instant::now();
                    while begun.load(Acquire) < 2 && start.elapsed() < Duration::from_millis(200) {
                        core::hint::spin_loop();
                    }
                    panic_any(Bomb);
                });
            }));
            let payload = done.unwrap_err();
            assert!(payload.is::<Bomb>());
            core::mem::forget(payload);
        }
    }
}
