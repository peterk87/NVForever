//! NVForever settled textures (engine/vendor/README.md): sampled-only textures whose state
//! is known, so that the bind groups holding them need no walk over them.
//!
//! A bindless material slab holds hundreds of textures. For each render pass that binds it,
//! upstream merges every one into the pass's usage scope, asks every one for uninitialised
//! memory, carries every one from the scope into the command buffer's tracker, checks every
//! one for destruction at the submission and compares every one with the device's tracker
//! there. For a texture that was uploaded once and is only sampled since, all of that finds
//! nothing to do, every frame.
//!
//! A texture *can settle* when its usage allows sampling and copies only. It is never an
//! attachment or a storage texture, so a pass can only use it in the state `RESOURCE` (no
//! conflict within a pass is possible) and its memory never goes back to uninitialised (only
//! an attachment can be discarded). It *is settled* while all of this holds:
//!
//! - the device's tracker has the whole texture in the state `RESOURCE`. That tracker sets
//!   and clears this part itself, with every state it writes, under its lock;
//! - all its memory is initialised;
//! - it is not destroyed. `Texture::destroy` clears this while it holds the snatch lock, which
//!   recording and submitting hold as well;
//! - no view of it was created since the device's tracker last saw it.
//!
//! A render pass leaves settled textures out of its scope and notes the bind group in the
//! command buffer's tracker ([`TextureTracker`]) instead. That is a guess about the moment of
//! the submission, so it is taken back wherever it may be wrong:
//!
//! - at the submission, under the lock of the device's tracker: textures that are no longer
//!   settled are put into the command buffer's tracker as the walk would have done, before the
//!   barriers are derived from it ([`TextureTracker::put_back_unsettled`]);
//! - in the command buffer itself, before a command uses such a texture in another state
//!   ([`TextureTracker::note_other_use`]).
//!
//! So that a bind group whose textures are all settled costs one comparison, [`CHANGES`]
//! counts the times any settled texture stopped being so, and the bind group remembers the
//! count at which it last found all of its textures settled.
//!
//! Debug builds check at the pass and at the submission that the walk would have found
//! nothing. `NVF_WGPU_SETTLED_TEXTURES=0`: no texture settles, which is upstream's way.
//!
//! [`TextureTracker`]: super::TextureTracker
//! [`TextureTracker::put_back_unsettled`]: super::TextureTracker::put_back_unsettled
//! [`TextureTracker::note_other_use`]: super::TextureTracker::note_other_use

use core::sync::atomic::{
    AtomicU8, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::{command::less_cpu, resource::Texture};

/// How often a settled texture stopped being settled, plus one (a bind group's zero means
/// "never").
static CHANGES: AtomicUsize = AtomicUsize::new(1);

/// The device's tracker has the whole texture in the state `RESOURCE`.
const SAMPLED: u8 = 1;
/// All memory is initialised. Never cleared: see the module's documentation.
const INITIALIZED: u8 = 2;
const DESTROYED: u8 = 4;

/// What is known about a texture; see the module's documentation.
#[derive(Debug)]
pub(crate) struct SettledMark {
    can_settle: bool,
    flags: AtomicU8,
}

impl SettledMark {
    /// For a texture with this usage. `ordered` are the usages in which the hardware keeps the
    /// order of accesses: without `RESOURCE` in it sampling twice needs a barrier.
    pub fn new(usage: wgt::TextureUsages, ordered: wgt::TextureUses) -> Self {
        let sampled = wgt::TextureUsages::TEXTURE_BINDING;
        let copies = wgt::TextureUsages::COPY_SRC | wgt::TextureUsages::COPY_DST;
        Self {
            can_settle: usage.contains(sampled)
                && (sampled | copies).contains(usage)
                && ordered.contains(wgt::TextureUses::RESOURCE)
                && less_cpu::SETTLED_TEXTURES.is_on(),
            flags: AtomicU8::new(0),
        }
    }

    /// For a texture that is never settled.
    pub fn never() -> Self {
        Self {
            can_settle: false,
            flags: AtomicU8::new(0),
        }
    }

    pub fn can_settle(&self) -> bool {
        self.can_settle
    }

    /// Whether all memory is known to be initialised, for good.
    pub fn is_initialized(&self) -> bool {
        self.flags.load(Acquire) & INITIALIZED != 0
    }

    /// Whether the texture is settled as far as is known without taking a lock.
    pub fn is_settled(&self) -> bool {
        self.flags.load(Acquire) & (SAMPLED | INITIALIZED | DESTROYED) == SAMPLED | INITIALIZED
    }

    /// The device's tracker wrote the texture's state: `sampled` when all of it is in the state
    /// `RESOURCE` now. Called under the lock of that tracker.
    pub fn set_sampled(&self, sampled: bool) {
        if !self.can_settle {
            return;
        }
        let was_sampled = self.flags.load(Relaxed) & SAMPLED != 0;
        if sampled && !was_sampled {
            self.flags.fetch_or(SAMPLED, Release);
        } else if !sampled && was_sampled {
            self.unsettle();
        }
    }

    /// Takes the mark away until the device's tracker sees the texture sampled again.
    pub fn unsettle(&self) {
        if self.can_settle && self.flags.fetch_and(!SAMPLED, Release) & SAMPLED != 0 {
            changed();
        }
    }

    /// The texture was destroyed. Called while the snatch lock is held for writing.
    pub fn set_destroyed(&self) {
        if self.can_settle && self.flags.fetch_or(DESTROYED, Release) & DESTROYED == 0 {
            changed();
        }
    }
}

/// After the flag was cleared, so that who reads the new count reads the flag as well.
fn changed() {
    CHANGES.fetch_add(1, Release);
    less_cpu::TEXTURES_UNSETTLED.add(1);
}

/// Whether `texture` is settled, looking at its memory if nobody has yet. Not to be called
/// under the lock of the device's tracker, which is taken after the lock this may take.
pub(crate) fn check_settled(texture: &Texture) -> bool {
    let mark = &texture.settled;
    if mark.is_settled() {
        return true;
    }
    if mark.flags.load(Acquire) & (SAMPLED | INITIALIZED | DESTROYED) != SAMPLED {
        return false;
    }
    let initialized = texture
        .initialization_status
        .read()
        .mips
        .iter()
        .all(|layers| layers.check(0..u32::MAX).is_none());
    if initialized {
        mark.flags.fetch_or(INITIALIZED, Release);
    }
    initialized && mark.is_settled()
}

/// The [`CHANGES`] so far. To be read before looking at the textures: when one is unsettled
/// meanwhile, the count that is kept is then an old one.
pub(crate) fn changes() -> usize {
    CHANGES.load(Acquire)
}

/// The [`changes`] at which a bind group last found all its textures that can settle settled.
#[derive(Debug)]
pub(crate) struct SettledAt(AtomicUsize);

impl SettledAt {
    pub fn never() -> Self {
        Self(AtomicUsize::new(0))
    }

    /// Whether they were at least once, so that all their memory is initialised.
    pub fn ever(&self) -> bool {
        self.0.load(Acquire) != 0
    }

    /// Whether they still are: no texture at all was unsettled since.
    pub fn is_now(&self) -> bool {
        self.0.load(Acquire) == changes()
    }

    pub fn set(&self, changes: usize) {
        self.0.store(changes, Release);
    }
}
