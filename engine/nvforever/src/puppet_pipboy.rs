//! The other players' Pip-Boy on their stand-ins.
//!
//! A player's game says in its state whether its Pip-Boy is up (`PlayerState::pipboy`,
//! sent from `coop.rs`); the others' games raise the stand-in's arm with the game's own
//! third-person idle of a character looking at its Pip-Boy, the clip the player's own
//! third-person body plays for the glance (`pipboy_check.rs`): it plays from its start to
//! where the arm is up (its first "PipBoyStatic" key) and is held there while the Pip-Boy
//! stays up; when it closes, the clip goes on from its "AccessDown" key, the arm lowered.
//! Upper body only (`pipboy_check::upper_clip`): the stand-in's legs are what its
//! movement shows (an idle layered over the locomotion, as the stand-ins' emotes are,
//! `emote_play.rs`). [design: the original has no other players to show a Pip-Boy on.]
//!
//! Log lines: `pipboy: puppet … raises` / `lowers`.

use crate::idles::ActorIdle;
use crate::limbs::ActorRig;
use bevy::prelude::*;
use fnv_actor::idle_play::{IdleKeys, IdlePlay};
use fnv_game::idles::IdleSource;
use nvf_assets::actor::{bind_clip, ActorCtx, ActorParts};
use nvf_assets::model::ModelCtx;
use crate::pipboy_check::{upper_clip, CheckKeys};
use bevy::platform::collections::HashMap;
use std::sync::Arc;

/// The third-person idle of a character looking at its Pip-Boy [observed: FalloutNV.esm
/// IDLE `PipboyExamine` 0x022C11, as `pipboy_check.rs` cites it].
const CLIP: &str = "meshes\\characters\\_male\\idleanims\\pipboyexamine.kf";

/// The references of the stand-ins whose players have their Pip-Boy up (written by
/// `coop.rs`).
#[derive(Resource, Default, Debug, Clone, PartialEq)]
pub struct PeerPipboys(pub Vec<u32>);

/// The stand-ins whose arm is raised here, with the serial of the idle that holds it.
#[derive(Resource, Default)]
struct Raised(HashMap<u32, u32>);

pub struct PuppetPipboyPlugin;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct PuppetPipboySet;

impl Plugin for PuppetPipboyPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PeerPipboys>().init_resource::<Raised>().add_systems(Update, play.after(nvf_play::player::BodySet).in_set(PuppetPipboySet));
        nvf_assets::gate_set(app, Update, PuppetPipboySet, |peers: Res<PeerPipboys>, raised: Res<Raised>| !peers.0.is_empty() || !raised.0.is_empty());
    }
}

/// Where the clip (ending at `stop`) is held while the Pip-Boy is up, and where it goes on
/// from when the Pip-Boy closes: its raised part's start and its "AccessDown" key.
fn hold_and_down(stop: f32, keys: &[(f32, String)]) -> (f32, f32) {
    let k = CheckKeys::read(stop, keys);
    (k.up, k.down)
}

/// The clip's two stretches, upper body only: the arm coming up (to be held), and going down.
fn stretches(clip: &nvf_assets::anim_play::Clip) -> (nvf_assets::anim_play::Clip, nvf_assets::anim_play::Clip) {
    let clip = upper_clip(clip);
    let (hold, lower) = hold_and_down(clip.stop, &clip.text_keys);
    let mut up = clip.clone();
    up.stop = hold.max(up.start);
    let mut down = clip;
    down.start = lower.min(down.stop);
    (up, down)
}

/// Whether `idle` still shows the raise started as `serial`.
fn holds(idle: Option<&ActorIdle>, serial: u32) -> bool {
    idle.is_some_and(|i| i.0.cur.as_ref().is_some_and(|c| c.serial == serial))
}

fn play(
    mut commands: Commands,
    peers: Res<PeerPipboys>,
    mut raised: ResMut<Raised>,
    mut rigs: Query<(Entity, &ActorRig, Option<&mut ActorIdle>)>,
    (mut parts, mut models): (ResMut<ActorParts>, ModelCtx),
    emotes: Option<Res<crate::emote_play::PeerEmotes>>,
    mut told: Local<bool>,
) {
    if peers.0.is_empty() && raised.0.is_empty() {
        return;
    }
    let mut ctx = ActorCtx { cache: &mut parts, models: &mut models };
    for &reference in &peers.0 {
        let Some((ent, rig, idle)) = rigs.iter_mut().find(|(_, r, _)| r.reference == reference) else { continue };
        // Raised already, and its idle still holds the arm. Not so on a stand-in drawn
        // anew (its gear changed in the Pip-Boy: a new body with no idle), or once
        // another idle took the slot: the arm is raised again.
        if raised.0.get(&reference).is_some_and(|&serial| holds(idle.as_deref(), serial)) {
            continue;
        }
        // An emote has the body (`emote_play.rs` plays it on the same slot): it stays.
        if emotes.as_ref().is_some_and(|e| e.0.iter().any(|(r, e)| *r == reference && e.id != 0)) {
            continue;
        }
        let Some(clip) = ctx.clip(CLIP) else {
            if !*told {
                *told = true;
                warn!("pipboy: puppet {reference:08X}: {CLIP} cannot be read: its arm stays down");
            }
            continue;
        };
        let (up, _) = stretches(&clip);
        let keys = IdleKeys::read(up.start, up.stop, &up.text_keys);
        // Held at its last pose until the Pip-Boy closes.
        let play = IdlePlay::new(keys, Some(1)).clamped();
        let bound = Arc::new(bind_clip(&rig.skel, Arc::new(up)));
        let serial = match idle {
            Some(mut i) => i.0.start_clip(IdleSource::Script, bound, play),
            None => {
                let mut i = ActorIdle::default();
                let s = i.0.start_clip(IdleSource::Script, bound, play);
                commands.entity(ent).insert(i);
                s
            }
        };
        info!("pipboy: puppet {reference:08X} raises its Pip-Boy");
        raised.0.insert(reference, serial);
    }
    // Those whose Pip-Boy closed (or who left): the arm goes down.
    let down: Vec<u32> = raised.0.keys().copied().filter(|r| !peers.0.contains(r)).collect();
    for reference in down {
        let Some(serial) = raised.0.remove(&reference) else { continue };
        let Some((_, rig, Some(mut idle))) = rigs.iter_mut().find(|(_, r, _)| r.reference == reference) else { continue };
        // Only when the raised arm is still what the idle shows (another idle took the slot).
        if !holds(Some(&*idle), serial) {
            continue;
        }
        let Some(clip) = ctx.clip(CLIP) else { continue };
        let (_, lower) = stretches(&clip);
        let play = IdlePlay::new(IdleKeys::read(lower.start, lower.stop, &lower.text_keys), Some(1));
        idle.0.start_clip(IdleSource::Script, Arc::new(bind_clip(&rig.skel, Arc::new(lower))), play);
        info!("pipboy: puppet {reference:08X} lowers its Pip-Boy");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arm is held where the clip's raised part starts and goes down from its
    /// "AccessDown" key; a clip without the keys is split by its length.
    #[test]
    fn the_arm_is_held_at_the_raised_part_and_goes_down_from_access_down() {
        let key = |t: f32, k: &str| (t, k.to_string());
        let keys = [key(0.03, "Sound: AccessUp"), key(0.6, "Sound: PipBoyStatic"), key(2.0, "Sound: PipBoyStatic"), key(6.73, "Sound: AccessDown")];
        assert_eq!(hold_and_down(7.37, &keys), (0.6, 6.73));
        let (hold, down) = hold_and_down(4.0, &[]);
        assert!(hold > 0.0 && hold < down && down < 4.0, "no keys: {hold} {down}");
    }
}
