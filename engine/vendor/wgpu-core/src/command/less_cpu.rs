//! NVForever, less CPU work per pass and submission (engine/vendor/README.md): the off
//! switches and the counters of the four changes, in one place.
//!
//! - [`BIND_ONCE`]: a render pass stores and checks a bind group once (`command/pass.rs`).
//! - [`SKIP_EMPTY`]: no internal command buffer for transitions that turn out to be none
//!   (`device/queue.rs`, `command/render.rs`).
//! - [`SETTLED_TEXTURES`]: textures known to be ready for sampling are not walked
//!   (`track/settled.rs`).
//! - [`KEEP_TRACKERS`]: the tables that say what a pass or a command buffer uses are emptied
//!   and used again, not filled anew each time (`track/pool.rs`).
//!
//! `NVF_LESS_CPU_STATS=1` logs what each saved, every five seconds, from the thread that
//! submits. Without it nothing is counted.

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering::Relaxed};

/// An environment variable that turns something off with `0` or on with `1`, read once per
/// process.
#[derive(Debug)]
pub struct Switch {
    name: &'static str,
    default: bool,
    /// Not read yet, off or on.
    state: AtomicU8,
}

const OFF: u8 = 1;
const ON: u8 = 2;

impl Switch {
    const fn new(name: &'static str, default: bool) -> Self {
        Self {
            name,
            default,
            state: AtomicU8::new(0),
        }
    }

    pub fn is_on(&self) -> bool {
        match self.state.load(Relaxed) {
            OFF => false,
            ON => true,
            _ => {
                let on = match env_var(self.name).as_deref().map(str::trim) {
                    Some("0") => false,
                    Some("1") => true,
                    _ => self.default,
                };
                self.set(on);
                on
            }
        }
    }

    /// For tests and measurements that compare both ways in one process.
    #[doc(hidden)]
    pub fn set(&self, on: bool) {
        self.state.store(if on { ON } else { OFF }, Relaxed);
    }
}

fn env_var(_name: &str) -> Option<alloc::string::String> {
    #[cfg(feature = "std")]
    {
        std::env::var(_name).ok()
    }
    #[cfg(not(feature = "std"))]
    {
        None
    }
}

pub static BIND_ONCE: Switch = Switch::new("NVF_WGPU_BIND_ONCE", true);
/// Also read by the vendored bevy_render (`renderer/nvf_skip_empty.rs`).
pub static SKIP_EMPTY: Switch = Switch::new("NVF_SKIP_EMPTY", true);
/// Read when a texture is created: a texture made while this is off never settles.
pub static SETTLED_TEXTURES: Switch = Switch::new("NVF_WGPU_SETTLED_TEXTURES", true);
pub static KEEP_TRACKERS: Switch = Switch::new("NVF_WGPU_KEEP_TRACKERS", true);

/// Debug builds walk the settled textures all the same and assert that there was nothing to
/// find. A measurement in such a build turns that off.
#[cfg(debug_assertions)]
pub static CHECK: Switch = Switch::new("NVF_WGPU_SETTLED_CHECK", true);

/// Whether the counters below are kept and logged.
pub static STATS: Switch = Switch::new("NVF_LESS_CPU_STATS", false);

/// A sum since the last log line.
#[derive(Debug)]
pub struct Counter(AtomicUsize);

impl Counter {
    const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    /// Adds to the sum if the counters are logged.
    pub(crate) fn add(&self, count: usize) {
        if STATS.is_on() {
            self.0.fetch_add(count, Relaxed);
        }
    }

    /// The sum, which starts again.
    pub fn take(&self) -> usize {
        self.0.swap(0, Relaxed)
    }
}

pub static PASSES: Counter = Counter::new();
pub static BINDS: Counter = Counter::new();
pub static FLUSHES: Counter = Counter::new();
/// Binds that did not store the bind group again.
pub static BINDS_SAVED: Counter = Counter::new();
/// Flushes that did not walk the bind group's resources again.
pub static WALKS_SAVED: Counter = Counter::new();

/// Internal command buffers that were recorded, and those that would have been empty.
pub static TRANSITS: Counter = Counter::new();
pub static TRANSITS_SAVED: Counter = Counter::new();

/// Textures of bind groups met by render passes: walked, or left out because settled.
pub static TEXTURES_WALKED: Counter = Counter::new();
pub static TEXTURES_LEFT_OUT: Counter = Counter::new();
/// Left out while recording, and put back when the command buffer was submitted.
pub static TEXTURES_PUT_BACK: Counter = Counter::new();
/// Times a settled texture stopped being settled.
pub static TEXTURES_UNSETTLED: Counter = Counter::new();

/// Trackers of command buffers and compute passes, and those of them used again.
pub static TRACKERS: Counter = Counter::new();
pub static TRACKERS_KEPT: Counter = Counter::new();

/// Called at every submission; logs and restarts the sums every five seconds.
pub(crate) fn log_stats() {
    #[cfg(feature = "std")]
    if STATS.is_on() {
        use std::{
            sync::Mutex,
            time::{Duration, Instant},
        };
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let now = Instant::now();
        {
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            match *last {
                Some(at) if now - at < Duration::from_secs(5) => return,
                Some(_) => *last = Some(now),
                None => {
                    *last = Some(now);
                    return;
                }
            }
        }
        // A target of its own: Bevy's default filter shows only errors of targets that
        // start with "wgpu".
        const TARGET: &str = "nvforever::less_cpu";
        log::info!(
            target: TARGET,
            "less cpu, bind groups once per pass: {} binds and {} flushes in {} render passes; {} stores and {} walks over a group's resources saved",
            BINDS.take(),
            FLUSHES.take(),
            PASSES.take(),
            BINDS_SAVED.take(),
            WALKS_SAVED.take(),
        );
        log::info!(
            target: TARGET,
            "less cpu, empty command buffers: {} internal ones recorded, {} left out",
            TRANSITS.take(),
            TRANSITS_SAVED.take(),
        );
        log::info!(
            target: TARGET,
            "less cpu, settled textures: {} left out, {} walked, {} put back at the submission; {} times one was unsettled",
            TEXTURES_LEFT_OUT.take(),
            TEXTURES_WALKED.take(),
            TEXTURES_PUT_BACK.take(),
            TEXTURES_UNSETTLED.take(),
        );
        log::info!(
            target: TARGET,
            "less cpu, kept trackers: {} for command buffers and compute passes, {} of them used again",
            TRACKERS.take(),
            TRACKERS_KEPT.take(),
        );
    }
}

/// For the tests that compare what both ways tell the GPU (nvf-rtgi-live/tests/wgpu_less_cpu.rs):
/// what the current thread's calls did to textures and buffers, by their indices in the
/// trackers. Debug builds only.
#[cfg(all(debug_assertions, feature = "std"))]
pub mod record {
    use alloc::vec::Vec;
    use core::{cell::RefCell, mem, ops::Range};

    #[derive(Clone, Debug, PartialEq)]
    pub enum Event {
        /// A transition, in the command buffer being finished, or, from a submission or a
        /// write of the queue, in the device's order.
        Transition {
            texture: u32,
            mips: Range<u32>,
            layers: Range<u32>,
            from: wgt::TextureUses,
            to: wgt::TextureUses,
        },
        /// A transition of a buffer, in the same places.
        Buffer {
            buffer: u32,
            from: wgt::BufferUses,
            to: wgt::BufferUses,
        },
        /// Uninitialised memory was cleared before a command buffer that reads it.
        Clear {
            texture: u32,
            mips: Range<u32>,
            layers: Range<u32>,
        },
        /// A submission starts with its next command buffer.
        CommandBuffer,
        /// `Texture::destroy`, and whether it left the memory to a submission in flight.
        Destroy { texture: u32, waits: bool },
    }

    std::thread_local! {
        static EVENTS: RefCell<Option<Vec<Event>>> = const { RefCell::new(None) };
    }

    /// Starts recording on this thread.
    pub fn start() {
        EVENTS.with_borrow_mut(|events| *events = Some(Vec::new()));
    }

    /// What was recorded since the last call.
    pub fn take() -> Vec<Event> {
        EVENTS.with_borrow_mut(|events| events.as_mut().map(mem::take).unwrap_or_default())
    }

    pub(crate) fn add(event: impl FnOnce() -> Event) {
        EVENTS.with_borrow_mut(|events| {
            if let Some(events) = events {
                events.push(event());
            }
        });
    }
}
