//! Whether the fine profiling spans are made: the per-actor and per-call spans inside the
//! AI's update and its physics mover (`fnv-ai`, the engine's residents and physics state).
//! Off unless the engine's span profile turns them on (`NVF_PLAY_TEST_PROFILE`), so a
//! normal run does not make several hundred spans a frame for a log layer that only
//! records them; a caller writes `detail_spans::on().then(|| info_span!(..).entered())`.

use std::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

/// Whether the fine spans are made.
#[inline]
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Make the fine spans from now on (the engine's span profile does at its start).
pub fn enable() {
    ON.store(true, Ordering::Relaxed);
}
