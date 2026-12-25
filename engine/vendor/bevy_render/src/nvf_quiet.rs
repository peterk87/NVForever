//! NVForever, kinds that nobody touched (engine/vendor/README.md): whether the extraction of a
//! kind of asset has anything to do.
//!
//! [`extract_render_asset`] and [`extract_erased_render_asset`] run for every kind of texture,
//! mesh, material and the like, a few dozen in a game. In most frames nothing happened to most
//! kinds, and the systems clear lists that are empty and read messages that nobody wrote.
//!
//! `NVF_QUIET_KINDS=0`: all of them run in every frame, as upstream's do.
//!
//! [`extract_render_asset`]: crate::render_asset
//! [`extract_erased_render_asset`]: crate::erased_render_asset

use bevy_asset::{Asset, AssetEvent};
use bevy_ecs::{message::Messages, nvf_watch::NvfWatch, schedule::SystemSet, world::World};
use core::{
    any::TypeId,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};
use std::sync::OnceLock;

/// What the extraction does for one kind of erased render asset, whose type this is. Without a
/// run condition of the owner's it runs in every frame.
#[derive(SystemSet, Clone, PartialEq, Eq, Debug, Hash)]
pub struct NvfKindExtraction(pub TypeId);

/// Whether systems are left out for kinds that nobody touched.
pub fn nvf_quiet_kinds() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("NVF_QUIET_KINDS").is_ok_and(|v| v.trim() == "0"))
}

/// How often a render device was started.
static STARTS: AtomicUsize = AtomicUsize::new(0);

/// The assets on the lost device are to be extracted again, without an event for them.
pub(crate) fn note_start() {
    STARTS.fetch_add(1, Relaxed);
}

/// Whether there is news for the extraction about the assets of one kind.
pub struct NvfAssetNews {
    watch: NvfWatch,
    starts: usize,
}

impl NvfAssetNews {
    /// `main` is the main world. What `watch` watches there counts as well.
    pub fn new<A: Asset>(main: &mut World, watch: NvfWatch) -> Self {
        Self {
            watch: watch.resource(main.register_component::<Messages<AssetEvent<A>>>()),
            starts: 0,
        }
    }

    /// The next [`Self::look`] says yes.
    pub fn forget(&mut self) {
        self.watch.forget();
    }

    /// Whether there was any since the last look.
    pub fn look(&mut self, main: &World) -> bool {
        let starts = STARTS.load(Relaxed);
        self.watch.look(main) | (core::mem::replace(&mut self.starts, starts) != starts)
    }
}
