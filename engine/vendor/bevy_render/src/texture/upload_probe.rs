// Render-system-local diagnostics. The private measurement build never changes
// image eligibility or the byte limit. A pass is one prepare_assets<GpuImage>.
use crate::render_asset::NvfUploadPhase;
use core::sync::atomic::{AtomicU64, Ordering};
use std::{fmt::Write as _, sync::OnceLock};

static SOURCE: AtomicU64 = AtomicU64::new(u64::MAX);

/// The sync logger calls this during extract, after the previous render completed.
/// Record the main frame supplying these assets, not the eventual presentation.
#[doc(hidden)]
pub fn nvf_tag_uploads(frame: u32) {
    SOURCE.store(u64::from(frame), Ordering::Relaxed);
}

#[derive(Default)]
pub(super) struct Probe {
    pub(super) line: Option<Box<Line>>,
    pass: u64,
}

#[derive(Default)]
pub(super) struct Line {
    limit: Option<usize>,
    fresh: bool,
    queued_bytes: usize,
    new_bytes: usize,
    creates: usize,
    update_calls: usize,
    updated: usize,
    ordinary: usize,
    staged: usize,
    oversize: usize,
    excess: usize,
    pub(super) worker: usize,
    pub(super) suffix: usize,
    pub(super) busy: bool,
    pub(super) sent: usize,
    pub(super) timeout: bool,
    pub(super) failed: bool,
    pub(super) wait_us: u128,
    pub(super) suffix_us: u128,
    details: String,
}

#[derive(Clone, Copy)]
pub(super) enum Route {
    Create,
    Update,
    Staged,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Direct,
}

impl Probe {
    pub(super) fn phase(&mut self, event: NvfUploadPhase) {
        match event {
            NvfUploadPhase::Begin(limit) => {
                static ON: OnceLock<bool> = OnceLock::new();
                if !*ON.get_or_init(|| {
                    std::env::var("NVF_IMAGE_COPY_TRACE").is_ok_and(|x| x.trim() == "1")
                }) {
                    return;
                }
                self.pass += 1;
                let f = self.line.get_or_insert_with(Default::default).as_mut();
                let mut details = core::mem::take(&mut f.details);
                details.clear();
                *f = Line {
                    limit,
                    details,
                    ..Line::default()
                };
            }
            NvfUploadPhase::Fresh => {
                if let Some(f) = &mut self.line {
                    f.fresh = true;
                }
            }
            NvfUploadPhase::End { pending, planned } => {
                let Some(f) = &self.line else { return };
                if f.creates + f.update_calls == 0 && pending == 0 && !f.failed && !f.timeout {
                    return;
                }
                bevy_log::info!(
                    target: "nvforever::image_upload",
                    "image copies: pass {} source {} limit {} fresh {} queued {} creates {} ordinary {} updates {} updated {} staged {} worker {} suffix {} wait_us {} suffix_us {} oversize {} excess {} pending {} planned {} sent {} busy {} timeout {} failed {} large [{}]",
                    self.pass, SOURCE.load(Ordering::Relaxed), f.limit.unwrap_or(usize::MAX),
                    f.new_bytes, f.queued_bytes, f.creates, f.ordinary, f.update_calls, f.updated,
                    f.staged, f.worker, f.suffix, f.wait_us, f.suffix_us, f.oversize, f.excess,
                    pending, u8::from(planned), f.sent, u8::from(f.busy), u8::from(f.timeout),
                    u8::from(f.failed), f.details
                );
            }
        }
    }

    pub(super) fn write(&mut self, label: Option<&str>, bytes: usize, route: Route) {
        let Some(f) = &mut self.line else { return };
        if f.fresh {
            f.new_bytes += bytes;
        } else {
            f.queued_bytes += bytes;
        }
        let path = match route {
            Route::Create => {
                f.creates += 1;
                f.ordinary += bytes;
                'c'
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Route::Direct => {
                // Render-thread bytes. Keep the existing payload and worker totals valid.
                f.creates += 1;
                f.ordinary += bytes;
                'd'
            }
            Route::Update => {
                f.update_calls += 1;
                f.updated += bytes;
                'u'
            }
            Route::Staged => {
                f.creates += 1;
                f.staged += bytes;
                's'
            }
        };
        let over = bytes.saturating_sub(f.limit.unwrap_or(usize::MAX));
        if over > 0 {
            f.oversize += 1;
            f.excess += over;
        }
        if over > 0 || bytes >= 4 << 20 {
            let age = if f.fresh { 'f' } else { 'q' };
            let _ = write!(f.details, "{age}{path} {bytes} {:?};", label.unwrap_or("-"));
        }
    }
}
