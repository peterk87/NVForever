//! The game's own task pool for reading files and turning them into something usable:
//! cell lists and terrain (`nvforever::world`), models with their textures
//! ([`crate::model`]), actor parts and animation clips ([`crate::actor`]) and the actor
//! read-ahead (`nvforever::readahead`).
//!
//! These used to run on Bevy's async compute pool, which is where render pipelines compile
//! [documented: bevy_render 0.20.1 `render_resource/pipeline_cache.rs`], and the first
//! render frame waits on such a compile [documented: bevy_core_pipeline upscaling, see
//! `nvforever::blit_warm`; that it queued behind the reads is a hypothesis from the pipeline
//! logs, #1732]. Forcing that pool's size changed the start's loading screen from 7.4 s at
//! 1 thread to 3.0 s at 4 [observed: #1732].
//!
//! Why not Bevy's I/O pool, which has the same size: the asset server loads the embedded
//! shaders on it [documented: bevy_asset 0.20.1 `server/mod.rs`], at the same moment the
//! start's reads begin, so compiles would wait behind the reads there instead; and sound
//! decodes went there to stay clear of these reads (`nvf_play::sfx`, `prefetch`) [design].
//!
//! The work is more parsing and decoding than waiting on a disk, so a thread here keeps a
//! core busy and the pool is no larger than the one the reads had: 25 % of the logical
//! threads, 1 to 4, Bevy's rule for the async compute pool [documented: bevy_app 0.20.1
//! `task_pool_plugin.rs`] [design]. Nothing limits how much is queued here beyond what its
//! callers ask for; the tasks are the same `Task`s as on any pool, polled and dropped the
//! same way.
//!
//! Test aid `NVF_PLAY_TEST_READ_THREADS=<n>` (more than 0) sets the size, next to
//! `NVF_PLAY_TEST_ASYNC_THREADS` for the async compute pool (`nvforever` `task_pools`), to
//! compare with a smaller machine's: set both, as a smaller machine would have both smaller.

use bevy::tasks::{available_parallelism, Task, TaskPool, TaskPoolBuilder};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// The pool, made on first use (a viewer or a test needs no plugin for it).
pub fn read_pool() -> &'static TaskPool {
    static POOL: OnceLock<TaskPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let aid = std::env::var("NVF_PLAY_TEST_READ_THREADS").ok();
        let threads = thread_count(aid.as_deref(), available_parallelism());
        bevy::log::info!("read pool threads: {threads}");
        TaskPoolBuilder::new().num_threads(threads).thread_name("NVF Read Pool".to_string()).build()
    })
}

/// Actor work queued with [`spawn_urgent`] and not started yet.
static URGENT: AtomicUsize = AtomicUsize::new(0);

/// The longest a bulk job ([`spawn_bulk`]) lets queued actor work go first, from its
/// first poll [engineering choice: well under the cells' 1.5 s wait before a cell is
/// loaded on the main thread (`nvforever::world` `MAX_WAIT_SECS`), so priority cannot turn
/// into a forced cell load].
const BULK_YIELD_LIMIT: Duration = Duration::from_millis(100);

/// Whether actor work goes ahead of bulk cell work on this pool (perf round 4, A4):
/// `NVF_READ_PRIO=0` turns it off, and both kinds are queued first come, first served,
/// as before. Read once.
pub fn read_prio_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("NVF_READ_PRIO").map_or(true, |v| v.trim() != "0");
        if !on {
            bevy::log::info!("NVF_READ_PRIO=0: actor reads queue behind cell reads on the read pool");
        }
        on
    })
}

/// One urgent job not started yet: counted in [`URGENT`] until it starts or is dropped
/// unstarted (a cancelled task drops its future).
struct UrgentTicket;

impl UrgentTicket {
    fn new() -> Self {
        URGENT.fetch_add(1, Ordering::AcqRel);
        UrgentTicket
    }
}

impl Drop for UrgentTicket {
    fn drop(&mut self) {
        URGENT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Spawn actor work (an actor's parts, skeleton, textures, FaceGen files and offsets, clip
/// sets) on the read pool, ahead of bulk work queued with [`spawn_bulk`] [design, perf round
/// 4 A4: the pool has one thread on a 4-core machine, and a crossing's cell jobs held an
/// actor's reads behind them; a second thread measured worse].
pub fn spawn_urgent<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> Task<T> {
    urgent_on(read_pool(), read_prio_enabled(), future)
}

fn urgent_on<T: Send + 'static>(pool: &TaskPool, prio: bool, future: impl Future<Output = T> + Send + 'static) -> Task<T> {
    if !prio {
        return pool.spawn(future);
    }
    let ticket = UrgentTicket::new();
    pool.spawn(async move {
        drop(ticket);
        future.await
    })
}

/// Spawn bulk work (a cell's models, textures, terrain) on the read pool. Before it starts
/// it lets actor work queued meanwhile ([`spawn_urgent`]) go first: while any is waiting
/// it goes to the back of the pool's queue again, for at most [`BULK_YIELD_LIMIT`]. Once
/// started it runs to its end, as before.
pub fn spawn_bulk<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> Task<T> {
    bulk_on(read_pool(), read_prio_enabled(), future)
}

fn bulk_on<T: Send + 'static>(pool: &TaskPool, prio: bool, future: impl Future<Output = T> + Send + 'static) -> Task<T> {
    if !prio {
        return pool.spawn(future);
    }
    pool.spawn(async move {
        YieldToUrgent { since: None }.await;
        future.await
    })
}

/// Pending (rescheduled at once) while urgent work waits, up to [`BULK_YIELD_LIMIT`].
struct YieldToUrgent {
    since: Option<Instant>,
}

impl Future for YieldToUrgent {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let since = *self.since.get_or_insert_with(Instant::now);
        if URGENT.load(Ordering::Acquire) == 0 || since.elapsed() >= BULK_YIELD_LIMIT {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// The pool's size: the test aid's value if it is a number above 0, otherwise a quarter of
/// the `logical` threads, rounded as Bevy rounds, from 1 to 4.
fn thread_count(aid: Option<&str>, logical: usize) -> usize {
    aid.and_then(|v| v.trim().parse().ok()).filter(|&n| n > 0).unwrap_or(((logical + 2) / 4).clamp(1, 4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::tasks::block_on;

    #[test]
    fn a_quarter_of_the_threads_from_one_to_four() {
        for (logical, threads) in [(1, 1), (2, 1), (4, 1), (5, 1), (6, 2), (8, 2), (10, 3), (12, 3), (14, 4), (16, 4), (32, 4), (128, 4)] {
            assert_eq!(thread_count(None, logical), threads, "{logical} logical threads");
        }
    }

    #[test]
    fn the_test_aid_sets_the_size_unless_it_would_leave_no_thread() {
        assert_eq!(thread_count(Some("1"), 32), 1);
        assert_eq!(thread_count(Some("16"), 4), 16);
        assert_eq!(thread_count(Some("0"), 32), 4);
        assert_eq!(thread_count(Some("many"), 8), 2);
    }

    /// On a one-thread pool busy with a job, bulk work queued first and actor work queued
    /// after: the actor work runs first; without priority, first come, first served.
    #[test]
    fn urgent_work_goes_ahead_of_bulk_work_queued_before_it() {
        use std::sync::{mpsc, Arc, Mutex};
        for prio in [true, false] {
            let pool = TaskPoolBuilder::new().num_threads(1).build();
            let order = Arc::new(Mutex::new(Vec::new()));
            let (go, wait) = mpsc::channel::<()>();
            let (started, is_started) = mpsc::channel::<()>();
            let busy = pool.spawn(async move {
                started.send(()).unwrap();
                wait.recv().unwrap();
            });
            is_started.recv().unwrap();
            let mut tasks = Vec::new();
            for i in 0..3 {
                let o = order.clone();
                tasks.push(bulk_on(&pool, prio, async move { o.lock().unwrap().push(format!("bulk{i}")) }));
            }
            let o = order.clone();
            tasks.push(urgent_on(&pool, prio, async move { o.lock().unwrap().push("urgent".to_string()) }));
            go.send(()).unwrap();
            block_on(busy);
            for t in tasks {
                block_on(t);
            }
            let order = order.lock().unwrap().clone();
            if prio {
                assert_eq!(order[0], "urgent", "{order:?}");
            } else {
                assert_eq!(order.last().map(String::as_str), Some("urgent"), "{order:?}");
            }
        }
    }

    #[test]
    fn a_dropped_urgent_task_does_not_hold_bulk_work_back() {
        let pool = TaskPoolBuilder::new().num_threads(1).build();
        let task = urgent_on(&pool, true, async { std::future::pending::<()>().await });
        drop(task);
        let t0 = Instant::now();
        block_on(bulk_on(&pool, true, async {}));
        assert!(t0.elapsed() < BULK_YIELD_LIMIT * 5);
    }

    #[test]
    fn tasks_run_on_the_pools_own_threads() {
        let name = block_on(read_pool().spawn(async { std::thread::current().name().map(str::to_string) }));
        assert!(name.is_some_and(|n| n.starts_with("NVF Read Pool")));
    }
}
