//! The streaming jobs' budgets: nvf-play's [`nvf_play::frame_budget`], which its physics cells
//! take from too, under the name they had here (docs/design/streaming-hitches.md §3.3).
pub use nvf_play::frame_budget::{follow, report, Job, StreamPace};
#[cfg(test)]
pub use nvf_play::frame_budget::Mode;

/// Whether the streaming work that only reads records runs on read threads: a cell's
/// grass (placing, merged meshes), the distant trees' lists, the body weapons' folder list
/// (docs/design/streaming-hitches.md §3.5). `NVF_STREAM_ON_READ_THREADS=0`: on the frame's
/// thread as before, to compare.
pub fn on_read_threads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("NVF_STREAM_ON_READ_THREADS").is_ok_and(|v| v.trim() == "0"))
}
