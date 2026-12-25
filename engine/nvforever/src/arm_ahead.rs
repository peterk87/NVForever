//! Arming without reading on the main thread (local perf patch, round 4 A2; switch
//! `NVF_ASYNC_ARM`, on unless `=0`).
//!
//! An NPC that changes weapons (`outfits::follow_inventory`) loaded the new weapon's stance
//! (4–8 KF files) and prepared its model on the main thread: 31–36 ms frames in a streaming
//! tour when a freshly drawn NPC re-armed in a fight. Its first attack, reload or power
//! attack read and bound those clips there too (`attack_anims::start`, 6–8 ms frames).
//!
//! With the switch on:
//! - A weapon change waits until the stance is loaded (a task of its own on the I/O pool,
//!   [`ArmAhead::stance_ready`]), the model prepared (`ActorCtx::parts_ready`) and the
//!   texture swaps' files read (`ActorCtx::textures_ready`); the old weapon stays in the
//!   hand meanwhile and the swap is made a few frames late.
//! - An attack waits until every clip its actor's step binds is read on a worker thread
//!   (`attack_anims::clips_ready`), its attack kept for the next frame.
//! - An actor drawn with a weapon (or a creature) has its attack, reload, aim and power
//!   clips read ahead at once (`attack_anims::prefetch`), so in practice nothing waits.
//!
//! Nothing waits on a worker (no `block_on`). A wait longer than [`MAX_WAIT`] (a task that
//! never ended) goes the old way, reading on this thread.

use crate::actors::Anims;
use bevy::prelude::*;
use bevy::tasks::Task;
use nvf_assets::actor::PreparedSkeleton;
use nvf_assets::data::GameData;
use bevy::platform::collections::HashMap;
use std::sync::Arc;

/// `NVF_ASYNC_ARM` (on unless `=0`): the module notes.
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_ASYNC_ARM").map_or(true, |v| v.trim() != "0"))
}

/// Seconds a weapon change or an attack waits for its files before they are read on the
/// main thread as before [design: a KF file reads in well under a frame on the I/O pool;
/// a wait this long means its task ended without them].
pub const MAX_WAIT: f32 = 2.0;

/// Stances being loaded off the main thread, by (skeleton, prefix), and what the waits
/// came to.
#[derive(Resource, Default)]
pub struct ArmAhead {
    stances: HashMap<(String, String), Task<()>>,
    /// Stance loads started here, frames a weapon change waited, and weapon changes that
    /// waited past [`MAX_WAIT`].
    pub stances_started: usize,
    pub waited: usize,
    pub waited_out: usize,
}

impl ArmAhead {
    /// Whether the stance `prefix` of the skeleton at `skeleton` is loaded (or known not
    /// to load). When not, it is loaded on the I/O pool (once): `Anims::stance` with a
    /// clip reader of its own, as the read-ahead warms an actor's stances.
    pub fn stance_ready(&mut self, anims: &Anims, data: &GameData, skeleton: &str, skel: &Arc<PreparedSkeleton>, prefix: &str) -> bool {
        if anims.stance_loaded(skeleton, prefix) {
            return true;
        }
        let key = (fnv_vfs::normalize(skeleton), prefix.to_string());
        if let Some(task) = self.stances.get(&key) {
            if !task.is_finished() {
                return false;
            }
            // Ended: loaded by now (or it ended without, and is asked again).
            self.stances.remove(&key);
            if anims.stance_loaded(skeleton, prefix) {
                return true;
            }
        }
        let (anims, data, skel, skeleton, prefix) = (anims.clone(), data.clone(), skel.clone(), skeleton.to_string(), prefix.to_string());
        let pool: &bevy::tasks::TaskPool = match bevy::tasks::IoTaskPool::try_get() {
            Some(io) => io,
            None => nvf_assets::read_pool::read_pool(),
        };
        let task = pool.spawn(async move {
            anims.stance(&mut nvf_assets::actor::ClipReader::new(data), &skeleton, &skel, &prefix);
        });
        self.stances.insert(key, task);
        self.stances_started += 1;
        false
    }
}

/// The summary at exit.
pub fn report(mut exit: MessageReader<AppExit>, ahead: Res<ArmAhead>) {
    if exit.read().next().is_none() || !on() {
        return;
    }
    info!(
        "arm ahead: {} stances loaded off the main thread for weapon changes, {} frames a weapon change waited for its files, {} waited past {MAX_WAIT} s and read them on the main thread",
        ahead.stances_started, ahead.waited, ahead.waited_out
    );
}

pub struct ArmAheadPlugin;

impl Plugin for ArmAheadPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ArmAhead>().add_systems(Last, report.in_set(nvf_assets::ExitReportSet));
    }
}
