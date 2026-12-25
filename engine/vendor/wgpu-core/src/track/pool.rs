//! NVForever kept trackers (engine/vendor/README.md): the tables of a pass's usage scope and of
//! a command buffer's tracker are used again as they are.
//!
//! Both are as long as the device has buffers and textures, tens of thousands of entries, while
//! a pass uses a few dozen. Upstream allocates and fills them for every command buffer and
//! every compute pass, looks through all of them for references when they are dropped, and
//! fills a pass's states again whenever its scope comes out of its pool.
//!
//! The rule that makes that needless is upstream's own: a state counts only while the resource
//! is a member, that is while its bit in [`ResourceMetadata`] is set, and the first use writes
//! it before anything reads it. A compute pass already leaves states behind, when it takes
//! resources out of its scope. So emptying a table is dropping the references of its members,
//! which the bits find, and clearing the bits. The states stay as they are.
//!
//! Debug builds put a state that no use has in place of those left behind, so that reading one
//! fails. `NVF_WGPU_KEEP_TRACKERS=0`: upstream's way.
//!
//! [`ResourceMetadata`]: super::ResourceMetadata

use alloc::vec::Vec;

use super::{BufferTracker, TextureTracker};
use crate::lock::{rank, Mutex};

/// More than the command buffers and compute passes of the frames in flight. What a burst of
/// uploads needs beyond that is not kept.
const MOST: usize = 64;

/// The empty trackers of a device, the one emptied last on top.
pub(crate) struct TrackerPool(Mutex<Vec<(BufferTracker, TextureTracker)>>);

impl TrackerPool {
    pub fn new() -> Self {
        Self(Mutex::new(rank::DEVICE_TRACKER_POOL, Vec::new()))
    }

    pub(super) fn take(&self) -> Option<(BufferTracker, TextureTracker)> {
        self.0.lock().pop()
    }

    /// Both must be empty.
    pub(super) fn put(&self, buffers: BufferTracker, textures: TextureTracker) {
        let mut kept = self.0.lock();
        if kept.len() < MOST {
            kept.push((buffers, textures));
        }
        // Otherwise the lock goes first, then the tracker: arguments are dropped last.
    }
}
