//! Linux-only, opt-in main-thread scheduler diagnostic. The second field in
//! /proc/thread-self/schedstat is cumulative runnable delay in nanoseconds.
//! Keep the file open on the measured thread. Never subtract counters across
//! threads. Account for unavailable counters separately from a measured zero.
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::thread::{self, ThreadId};

pub(super) struct Optional(pub(super) Option<Probe>);

impl Default for Optional {
    fn default() -> Self {
        Self(Probe::enabled())
    }
}

#[derive(Default)]
pub(super) struct Probe {
    handle: Option<(ThreadId, Option<File>)>,
    start: Option<u64>,
    pub(super) elapsed: Option<u64>,
}

fn delay(line: &[u8]) -> Option<u64> {
    let mut fields = std::str::from_utf8(line).ok()?.split_ascii_whitespace();
    fields.next()?.parse::<u64>().ok()?;
    let ns = fields.next()?.parse().ok()?;
    fields.next()?.parse::<u64>().ok()?;
    Some(ns)
}

fn read(file: &File) -> Option<u64> {
    let mut buf = [0; 128];
    let n = file.read_at(&mut buf, 0).ok()?;
    (n < buf.len()).then(|| delay(&buf[..n])).flatten()
}

impl Probe {
    pub(super) fn enabled() -> Option<Self> {
        (std::env::var("NVF_SYNC_RUNQ").as_deref() == Ok("1")).then(Self::default)
    }

    pub(super) fn begin(&mut self) {
        let id = thread::current().id();
        self.elapsed = None;
        if self.handle.as_ref().is_none_or(|(tid, _)| *tid != id) {
            self.handle = Some((id, File::open("/proc/thread-self/schedstat").ok()));
        }
        self.start = self.handle.as_ref().and_then(|(_, f)| f.as_ref()).and_then(read);
    }

    pub(super) fn finish(&mut self) {
        self.elapsed = self.start.take().and_then(|start| {
            let (tid, handle) = self.handle.as_ref()?;
            if *tid != thread::current().id() {
                return None;
            }
            read(handle.as_ref()?)?.checked_sub(start)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedstat_is_a_cumulative_triple() {
        assert_eq!(delay(b"  14700  19923456789  308\n"), Some(19_923_456_789));
        assert_eq!(delay(b"1 0 1\n"), Some(0));
        for row in [b"".as_slice(), b"9 6", b"1 x 5", b"1 -2 3", b"\xff"] {
            assert_eq!(delay(row), None);
        }
    }

    #[test]
    fn reject_unpaired_measurements() {
        let mut p = Probe { handle: None, start: Some(20), elapsed: Some(11) };
        p.finish();
        assert!(p.elapsed.is_none());
        assert!(p.start.is_none());
        p.begin();
        assert!(p.elapsed.is_none());
        let mut p = thread::spawn(move || { p.finish(); p }).join().unwrap();
        assert!(p.elapsed.is_none());
        p.finish();
        assert!(p.elapsed.is_none());
    }
}
