//! Log lines written off the thread that logs them (#5398).
//!
//! Every `info!` used to reach the run log and the console as a write of its own on the
//! logging thread, the main thread most of the time. On Windows that cost 0.35-0.5 ms a
//! line and 24 s of a 100 s fifty-actor battle's main thread, and bursts of a few hundred
//! lines in one frame made 170-182 ms hitches on the Strip [observed, #5398's profile].
//!
//! A [`Lines`] queues the bytes instead, and a thread of its own writes everything queued
//! in one write and flushes it. The home folder is hidden ([`crate::crash::redact`]) on that
//! thread, a batch at a time. Lines still go out in order and at once (the thread wakes for
//! each), so a run killed from outside loses at most the batch being written.
//!
//! Whatever writes to the same file or console directly (a crash, a run ended from outside,
//! the run's end) first writes out what is queued ([`Lines::with_out`], [`Lines::drain`]),
//! so its lines stay after the ones logged before them. When the thread falls more than
//! [`BEHIND`] bytes behind (a stalled disk), the logging thread writes the queue itself, so
//! the queue cannot grow without end.

use std::io::Write;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

/// How far behind the writer thread may fall before a logging thread writes the queue
/// itself [our choice: some seconds of a battle's heaviest logging].
pub const BEHIND: usize = 4 << 20;

/// Lines for one output (`W`), written by a thread of their own. Lock order: `out`, then
/// `pending`; a logging thread takes only `pending`.
pub struct Lines<W: Write + Send + 'static> {
    out: Mutex<W>,
    pending: Mutex<Vec<u8>>,
    ready: Condvar,
    /// Whether the writer thread runs: `false` when it could not be started, and every
    /// push is then written at once.
    thread: OnceLock<bool>,
    name: &'static str,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while a lock was held must not stop the log.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<W: Write + Send + 'static> Lines<W> {
    /// `name` names the writer thread.
    pub fn new(out: W, name: &'static str) -> Self {
        Self { out: Mutex::new(out), pending: Mutex::new(Vec::new()), ready: Condvar::new(), thread: OnceLock::new(), name }
    }

    /// Queue `bytes` for the writer thread.
    pub fn push(&'static self, bytes: &[u8]) {
        let threaded = *self.thread.get_or_init(|| std::thread::Builder::new().name(self.name.into()).spawn(move || {
            nvf_assets::give_way();
            self.run()
        }).is_ok());
        let behind = {
            let mut pending = lock(&self.pending);
            pending.extend_from_slice(bytes);
            pending.len() > BEHIND
        };
        if threaded && !behind {
            self.ready.notify_one();
        } else {
            self.drain();
        }
    }

    /// Write out everything queued, here and now.
    pub fn drain(&self) {
        let mut out = lock(&self.out);
        Self::write_pending(&self.pending, &mut out);
    }

    /// `f` with the output, after what is queued has been written to it.
    pub fn with_out<R>(&self, f: impl FnOnce(&mut W) -> R) -> R {
        let mut out = lock(&self.out);
        Self::write_pending(&self.pending, &mut out);
        f(&mut out)
    }

    /// As [`Self::with_out`], but never waits on a lock: `None` when one was held.
    pub fn try_with_out<R>(&self, f: impl FnOnce(&mut W) -> R) -> Option<R> {
        let mut out = match self.out.try_lock() {
            Ok(o) => o,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let batch = match self.pending.try_lock() {
            Ok(mut p) => std::mem::take(&mut *p),
            Err(std::sync::TryLockError::Poisoned(e)) => std::mem::take(&mut *e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        Self::write(&mut out, &batch);
        Some(f(&mut out))
    }

    /// `f` with the output alone, the queue left as it is, never waiting on the lock: for a
    /// line that must not allocate (an allocation failed), which writing the queue would.
    pub fn try_out_only<R>(&self, f: impl FnOnce(&mut W) -> R) -> Option<R> {
        let mut out = match self.out.try_lock() {
            Ok(o) => o,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        Some(f(&mut out))
    }

    fn write_pending(pending: &Mutex<Vec<u8>>, out: &mut W) {
        let batch = std::mem::take(&mut *lock(pending));
        Self::write(out, &batch);
    }

    fn write(out: &mut W, batch: &[u8]) {
        if batch.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(batch);
        let _ = out.write_all(crate::crash::redact(&text).as_bytes());
        let _ = out.flush();
    }

    fn run(&'static self) {
        loop {
            {
                let mut pending = lock(&self.pending);
                while pending.is_empty() {
                    pending = self.ready.wait(pending).unwrap_or_else(|e| e.into_inner());
                }
            }
            self.drain();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaked() -> &'static Lines<Vec<u8>> {
        Box::leak(Box::new(Lines::new(Vec::new(), "nvf-log-test")))
    }

    fn written(lines: &Lines<Vec<u8>>) -> String {
        lines.with_out(|out| String::from_utf8(out.clone()).unwrap())
    }

    #[test]
    fn lines_come_out_whole_and_in_order() {
        let lines = leaked();
        for i in 0..2000 {
            lines.push(format!("line {i}\n").as_bytes());
        }
        let text = written(lines);
        let want: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        assert_eq!(text, want);
    }

    #[test]
    fn a_direct_write_comes_after_the_queued_lines() {
        let lines = leaked();
        lines.push(b"queued\n");
        lines.with_out(|out| out.extend_from_slice(b"direct\n"));
        assert_eq!(written(lines), "queued\ndirect\n");
        lines.push(b"later\n");
        assert!(lines.try_with_out(|_| ()).is_some());
        assert_eq!(written(lines), "queued\ndirect\nlater\n");
    }

    #[test]
    fn a_queue_far_behind_is_written_by_the_logging_thread() {
        let lines = leaked();
        // Hold the output so the writer thread cannot take the queue.
        let held = lines.out.lock().unwrap();
        lines.push(b"first\n");
        assert!(lines.try_with_out(|_| ()).is_none(), "the output is held");
        drop(held);
        let big = vec![b'x'; BEHIND + 1];
        lines.push(&big);
        // Written before push returned: nothing is left queued.
        assert!(lock(&lines.pending).is_empty());
        assert!(written(lines).starts_with("first\nxxx"));
    }

    #[test]
    fn lines_from_many_threads_are_never_split() {
        let lines = leaked();
        let threads: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    for i in 0..500 {
                        lines.push(format!("thread {t} line {i}\n").as_bytes());
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let text = written(lines);
        assert_eq!(text.lines().count(), 2000);
        for t in 0..4 {
            let mine: Vec<_> = text.lines().filter(|l| l.starts_with(&format!("thread {t} "))).collect();
            assert_eq!(mine.len(), 500);
            assert!(mine.iter().enumerate().all(|(i, l)| *l == format!("thread {t} line {i}")));
        }
    }
}
