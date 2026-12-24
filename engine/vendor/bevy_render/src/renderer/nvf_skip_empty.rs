//! NVForever, nothing recorded or submitted for nothing (engine/vendor/README.md): the off
//! switch and the counters of the render world's part. wgpu-core has its own part under the
//! same switch (`command/less_cpu.rs` there).
//!
//! - `render_system` submits its second command buffer only when a screenshot or a readback
//!   has something to put in it.
//! - The shadow passes (bevy_pbr `light.rs`) open a command encoder for the first view that
//!   has work, and leave out a view without casters once its layer is known to be clear.
//!
//! `NVF_SKIP_EMPTY=0` turns all of it off. `NVF_LESS_CPU_STATS=1` logs what was left out,
//! every five seconds; without it nothing is counted.

use core::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::{
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

const OFF: u8 = 1;
const ON: u8 = 2;

/// An environment variable read once: `0` turns it off, `1` on.
struct Switch {
    name: &'static str,
    default: bool,
    /// Not read yet, off or on.
    state: AtomicU8,
}

impl Switch {
    const fn new(name: &'static str, default: bool) -> Self {
        Self {
            name,
            default,
            state: AtomicU8::new(0),
        }
    }

    fn is_on(&self) -> bool {
        match self.state.load(Relaxed) {
            OFF => false,
            ON => true,
            _ => {
                let on = match std::env::var(self.name).as_deref().map(str::trim) {
                    Ok("0") => false,
                    Ok("1") => true,
                    _ => self.default,
                };
                self.set(on);
                on
            }
        }
    }

    fn set(&self, on: bool) {
        self.state.store(if on { ON } else { OFF }, Relaxed);
    }
}

static SKIP_EMPTY: Switch = Switch::new("NVF_SKIP_EMPTY", true);
static STATS: Switch = Switch::new("NVF_LESS_CPU_STATS", false);

/// Whether empty work is left out.
pub fn is_on() -> bool {
    SKIP_EMPTY.is_on()
}

/// For tests that compare both ways in one process, and look at the counters.
#[doc(hidden)]
pub fn set(on: bool, stats: bool) {
    SKIP_EMPTY.set(on);
    STATS.set(stats);
}

/// A sum since the last log line.
#[derive(Debug)]
pub struct Counter(AtomicU64);

impl Counter {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// Adds one if the counters are logged.
    pub fn count(&self) {
        if STATS.is_on() {
            self.0.fetch_add(1, Relaxed);
        }
    }

    /// The sum, which starts again.
    pub fn take(&self) -> u64 {
        self.0.swap(0, Relaxed)
    }
}

/// Frames whose second submission was left out, and those that had one.
pub static SUBMITS_SAVED: Counter = Counter::new();
pub static SUBMITS: Counter = Counter::new();
/// Shadow passes left out: no casters, and the layer already clear (or the late pass).
pub static SHADOWS_SAVED: Counter = Counter::new();
/// Shadow passes that only cleared their layer.
pub static SHADOWS_CLEARED: Counter = Counter::new();
/// Shadow passes with something to draw.
pub static SHADOWS_DRAWN: Counter = Counter::new();
/// Runs of the cascades' shadow pass that opened no command encoder at all.
pub static SHADOW_ENCODERS_SAVED: Counter = Counter::new();

/// Called once a frame.
pub(super) fn log_stats() {
    if !STATS.is_on() {
        return;
    }
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        let since = *last.get_or_insert(now);
        if now - since < Duration::from_secs(5) {
            return;
        }
        *last = Some(now);
    }
    bevy_log::info!(
        target: "nvforever::less_cpu",
        "less cpu, empty passes: second submits {} left out, {} made; shadow passes {} left out, {} only cleared, {} drawn; {} shadow encoders not opened",
        SUBMITS_SAVED.take(),
        SUBMITS.take(),
        SHADOWS_SAVED.take(),
        SHADOWS_CLEARED.take(),
        SHADOWS_DRAWN.take(),
        SHADOW_ENCODERS_SAVED.take(),
    );
}
