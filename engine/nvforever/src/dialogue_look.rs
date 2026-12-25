//! The actor's side of a conversation's facing (dialogue step D7,
//! docs/design/dialogue-play.md §8): while the dialogue screen is open, the actor the
//! player talks to turns its head to the player's eyes and, standing, its body too. The
//! player's side (the view turning to the actor's face) is
//! `nvf_play::dialogue_look`, which this file tells where the face is
//! ([`SpeakerFace`]).
//!
//! Only conversations (`Game::dialogue`). A line an actor says to someone outside one
//! (SayTo, a hello, a conversation between actors) is `speech_look.rs`'s
//! (dialogue-play.md §9).
//!
//! - **Head.** The head bone is turned on top of the frame's animation (after
//!   `locomotion::drive` has posed the skeleton and `foot_ik.rs` has lowered the body
//!   onto the ground under its feet, so the face point given to the view is where the
//!   face is drawn: #7007), towards the player's eye, eased in over
//!   [`HEAD_IN_SECONDS`] and out over [`HEAD_OUT_SECONDS`] when the conversation ends.
//!   Only the animation's slow average head direction is aimed at the eye
//!   ([`KEEP_SECONDS`]): the talk clips' nods and glances stay on the turned head.
//!   Which bone and how far come from the game's data where it has them: the body part
//!   with the "IK Data - Headtracking" flag in the actor's body part data names the bone
//!   (its IK start node, `Bip01 Head`) and the largest angle (its Tracking Max Angle, 60
//!   for `DefaultBodyPartData`) [documented: GECK wiki "Body Part", owner export;
//!   observed: FalloutNV.esm BPTD 0x1D]. That angle limits the turn to either side
//!   [hypothesis: degrees, and that it bounds the yaw], measured from where the bone
//!   above the neck faces (the chest), not the actor's root: a pose that twists the upper
//!   body away (a fleeing actor's cower idle) would otherwise let the head end up facing
//!   backwards [observed: owner report 2026-11-07, #1814]; up and down the head goes at most
//!   [`HEAD_PITCH_LIMIT`] [design]. The neck bones above the head are turned by up to
//!   [`NECK_SHARE`] of the turn ([`shares`]), so the neck does not twist at one joint
//!   [design; whether the original turns anything but the IK start node is not known].
//!   Everything that hangs from the head bone or is skinned to it follows: the face and
//!   its lip sync (`lips.rs` moves vertices, not bones), hair, eyes, hats.
//! - **Body.** An actor standing in its idle whose body faces more than
//!   [`BODY_TURN_FROM`] away from the player turns on the spot to face them, eased, at
//!   about [`BODY_TURN_SPEED`], asking for the skeleton's turn clips through
//!   `Locomotion::turn` [design; the original can turn the whole body to a head-track
//!   target: documented for the `Look` function, GECK wiki "Look", owner export]. The
//!   body keeps its new heading afterwards [design: AI packages will take over].
//! - **Head only** for an actor whose body something else places or holds: an actor the
//!   AI runs (`--play`, `--npc-packages`: `fnv_ai::Ai::update_held` turns its body on the
//!   spot and keeps it facing the player for the whole conversation, in the walker's
//!   heading, which the engine draws; turning the drawn body here would be undone by the
//!   next frame's drawing), a `--npc-travel` traveller (its heading is the walker's), an
//!   actor under the walk test,
//!   and one marked [`BodyHeld`] (in furniture or lying down: `furniture.rs` marks the
//!   actors it seats).
//! - **Posture** ([`posture`], read from the chest as posed, each frame) [design,
//!   #6134]. Standing: as above. Seated (marked [`BodyHeld`], the chest
//!   upright: a chair, a stool, a counter): the body stays, and the head turns in the
//!   chest's own frame at most [`SEATED_YAW_LIMIT`] to a side and [`SEATED_PITCH_LIMIT`]
//!   up or down from the level ([`limited_seated`]). Lying down (the chest past
//!   [`LYING_TILT`] from upright: a bed, a bedroll, the ground): neither head nor body
//!   turns, the head stays where it rests and only lip sync moves the face; the view
//!   still aims at the face. The head used to be turned in the actor's upright space
//!   whatever the posture, which twisted a sleeping actor's neck off its collar
//!   [observed: v0.8.1 player screenshots, 2026-11-30, #6134, Chet in bed].
//! - **Nobody turns** when the actor is dead or a ragdoll (never touched), is not a
//!   human-style NPC (a creature, a robot, a talking activator), has no such bone, or its
//!   body part data does not allow head tracking. The view still turns to it.
//! - **Pausing** (docs/design/dialogue.md §8). The eases run on the virtual clock: the
//!   Esc pause menu holds them. With `--menu-pause original` the picture stands still
//!   during the conversation, so the turns are completed at once and the frozen picture
//!   shows the two facing each other; the head eases back when the clock runs again.
//!
//! The angles and timings are NVForever's design choices unless tagged otherwise.
//!
//! Log, one line each, starting `dialogue look:`: an actor starts facing the player
//! (head and body, head only and why, lying down, or nobody and why; the angles, and how
//! far its chest as posed is off the player), its posture changing during the
//! conversation, and stops.
//!
//! Test aid `NVF_PLAY_TEST_TALK_HEAD_ONLY=1`: no body turns (as if every actor were
//! [`BodyHeld`]), to see the head at its limit. Not a game behaviour.

use crate::head_look::{HeadLook, LookAt};
use crate::limbs::ActorRig;
use crate::locomotion::{Dying, Locomotion, WalkTest};
use crate::nav::NavState;
use crate::ragdoll::Corpse;
use bevy::math::Affine3A;
use bevy::prelude::*;
use fnv_actor::head_look::{NECK_DOWN_MAX, NECK_UP_MAX};
use fnv_actor::locomotion::Move;
use fnv_sim::FormId;
use nvf_play::combat::{is_dead, Combat};
use nvf_play::dialogue_look::{smooth, wrap, LookSettings, SpeakerFace};
use nvf_play::pause::{MenuPause, Paused};
use nvf_play::player::Player;
use nvf_play::script::ScriptState;
use nvf_play::sim::SimState;
use nvf_play::{space, PlaySet};
use bevy::platform::collections::HashMap;
use std::f32::consts::PI;

/// Seconds the head takes to turn to the player, and back to its animation [design].
pub const HEAD_IN_SECONDS: f32 = 0.45;
pub const HEAD_OUT_SECONDS: f32 = 0.6;
/// The largest turn of the head to either side when the body part data gives none,
/// radians [design; `DefaultBodyPartData` gives 60°].
pub const HEAD_YAW_LIMIT: f32 = 60.0 * PI / 180.0;
/// The largest turn the data may ask for [design: no neck goes further].
pub const HEAD_YAW_LIMIT_MAX: f32 = 80.0 * PI / 180.0;
/// The largest tilt of the head up or down, radians [design].
pub const HEAD_PITCH_LIMIT: f32 = 30.0 * PI / 180.0;
/// A seated actor's head ([`Posture::Seated`]) turns at most this far to either side of
/// its chest, and [`SEATED_PITCH_LIMIT`] up or down from the level, both measured in the
/// chest's own frame ([`limited_seated`]) [design, #6134: the body stays seated, a
/// gentle turn of the head only].
pub const SEATED_YAW_LIMIT: f32 = 45.0 * PI / 180.0;
pub const SEATED_PITCH_LIMIT: f32 = 20.0 * PI / 180.0;
/// A chest that leans further than this from upright lies down ([`Posture::Lying`]): in
/// bed, on a bedroll, on the ground. Its head is not turned at all [design, #6134:
/// the head stays on the pillow; a head turned in the actor's upright space twisted a
/// sleeping Chet's neck off his collar, observed: v0.8.1 player screenshots in #6134].
/// A seated actor hunched over a table or one standing bent over its work leans less
/// [hypothesis: no idle of the data was measured for it].
pub const LYING_TILT: f32 = 60.0 * PI / 180.0;
/// The share of the turn the neck bone next to the head is turned by; the neck bones
/// take evenly growing shares up to it ([`shares`]) [design].
pub const NECK_SHARE: f32 = 0.4;
/// A player further behind the actor than this keeps the side the head turned to
/// (straight behind, left and right are equally far), radians [design].
pub const BEHIND: f32 = 135.0 * PI / 180.0;
/// A standing actor's body turns when it faces further than this from the player,
/// radians [design].
pub const BODY_TURN_FROM: f32 = 30.0 * PI / 180.0;
/// Its average turning speed, radians per second, and the shortest and longest turn,
/// seconds [design].
pub const BODY_TURN_SPEED: f32 = 150.0 * PI / 180.0;
pub const BODY_TURN_MIN_SECONDS: f32 = 0.5;
pub const BODY_TURN_MAX_SECONDS: f32 = 1.4;
/// The point of the face the player looks at, from the head bone: forward and up, in the
/// skeleton's units [design; the eyes are about 9 forward and 7 up, `player_body.rs`].
/// Human-style heads only ([`face_point`]).
pub const FACE_FORWARD: f32 = 5.0;
pub const FACE_UP: f32 = 6.0;
/// The animation's head movement kept under the turn: the turn aims the head's slow
/// average direction at the player, the average following the animation over this many
/// seconds, so a talk clip's nods and glances (0.3 to 1 s) still show [design; the
/// original's Sunny Smiles nods and sways on her body while she faces the player,
/// lipsync.md §5.1].
pub const KEEP_SECONDS: f32 = 0.8;
/// At most this much of the animation's own head movement is kept, each way, radians
/// [design].
pub const KEEP_LIMIT: f32 = 20.0 * PI / 180.0;

/// The body part flag that allows head tracking, and the head bone's name when the data
/// names none.
const HEADTRACKING_FLAG: &str = "IK Data - Headtracking";
const HEAD_BONE: &str = "Bip01 Head";

/// On an actor's root: its body must not be turned to face anyone (it sits or lies in
/// furniture; inserted and removed by `furniture.rs`).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct BodyHeld;

// ---- the turn (pure) ------------------------------------------------------------------

/// Yaw (clockwise seen from above, 0 = the actor's forward, +y) and pitch (up positive)
/// of a direction in the actor's own space (x right, y forward, z up).
pub fn yaw_pitch(d: Vec3) -> (f32, f32) {
    (d.x.atan2(d.y), d.z.atan2(d.x.hypot(d.y)))
}

/// The yaw and pitch of a head whose forward and up axes, in the actor's space, are
/// `forward` and `up`, such that [`look_quat`] of them faces the same way with the same
/// side up (whatever roll the head has besides, under a quarter turn). For a head the
/// right way up that is [`yaw_pitch`] of its forward. A head hanging past straight down
/// (or thrown back past straight up) is upside down in that reading: its forward points
/// a little behind its face's way, so the yaw is the opposite one. It gets its face's
/// yaw and a pitch beyond ±90° instead (the same forward, the other side up): a turn
/// built from the reading of the forward alone turned it over (the crucified Anders,
/// whose cross clips hang the head chin on chest: #2471).
pub fn head_yaw_pitch(forward: Vec3, up: Vec3) -> (f32, f32) {
    let (yaw, pitch) = yaw_pitch(forward);
    if up.dot(look_quat(yaw, pitch) * Vec3::Z) >= 0.0 {
        (yaw, pitch)
    } else {
        (wrap(yaw + PI), if pitch < 0.0 { -PI - pitch } else { PI - pitch })
    }
}

/// Whether a head turned fully onto someone is drawn upside down: its up axis (the
/// actor's space) points below the level. A head on its target looks at most
/// [`HEAD_PITCH_LIMIT`] and [`KEEP_LIMIT`] up or down, so its up axis points above the
/// level unless it rolled over.
pub fn upside_down(up: Vec3) -> bool {
    up.z < 0.0
}

/// The rotation, in the actor's space, that takes its forward to that yaw and pitch
/// without rolling.
pub fn look_quat(yaw: f32, pitch: f32) -> Quat {
    Quat::from_rotation_z(-yaw) * Quat::from_rotation_x(pitch)
}

/// The yaw towards a target, on the side it was on before (`before`: this function's
/// result last frame) while the target is behind the actor ([`BEHIND`]), so the head does
/// not flip from one shoulder to the other.
pub fn sided(yaw: f32, before: Option<f32>) -> f32 {
    let yaw = wrap(yaw);
    match before {
        Some(b) if yaw.abs() > BEHIND && b.abs() > 1e-3 && b.signum() != yaw.signum() => b.signum() * yaw.abs(),
        _ => yaw,
    }
}

/// Where the bone above the neck faces, as a yaw in the actor's space: `frame` is how
/// that bone is turned from its bind pose (in which it faces the actor's +y). Root
/// forward (0) when the bone points nearly straight up or down and has no heading
/// [design].
pub fn torso_yaw(frame: Quat) -> f32 {
    let f = frame * Vec3::Y;
    if f.x.hypot(f.y) < 0.25 {
        0.0
    } else {
        yaw_pitch(f).0
    }
}

/// [`limited`] with the yaw measured from `torso` (the actor's space, [`torso_yaw`]):
/// `want`'s yaw is given against the torso and the result is back in the actor's space.
pub fn limited_from(want: (f32, f32), torso: f32, yaw_limit: f32) -> (f32, f32) {
    let (yaw, pitch) = limited(want, yaw_limit);
    (wrap(torso + yaw), pitch)
}

/// The yaw and pitch the head may take towards a target at `want`: within `yaw_limit` to
/// either side and [`HEAD_PITCH_LIMIT`] up and down.
pub fn limited(want: (f32, f32), yaw_limit: f32) -> (f32, f32) {
    (want.0.clamp(-yaw_limit, yaw_limit), want.1.clamp(-HEAD_PITCH_LIMIT, HEAD_PITCH_LIMIT))
}

/// How an actor's upper body is posed: which rule turns its head ([`posture`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posture {
    /// The yaw measured from the chest, the pitch from the level, the body part data's
    /// limit ([`limited_from`]).
    Standing,
    /// Marked [`BodyHeld`] (a chair, a stool, a counter) with the chest upright: the turn
    /// measured in the chest's frame, within [`SEATED_YAW_LIMIT`] and
    /// [`SEATED_PITCH_LIMIT`] ([`limited_seated`]).
    Seated,
    /// The chest leans past [`LYING_TILT`]: no turn at all.
    Lying,
}

impl Posture {
    /// For the log.
    pub fn word(self) -> &'static str {
        match self {
            Posture::Standing => "standing",
            Posture::Seated => "seated",
            Posture::Lying => "lying down",
        }
    }
}

/// How far a chest leans from upright, radians: `frame` is how the bone above the neck is
/// turned from its bind pose (in which it stands upright).
pub fn chest_tilt(frame: Quat) -> f32 {
    (frame * Vec3::Z).z.clamp(-1.0, 1.0).acos()
}

/// The posture of an actor whose bone above the neck is turned `frame` from its bind pose,
/// `held` when it is marked [`BodyHeld`]. Read from the pose itself, so an actor lying
/// down is found whatever put it there (a bed, a bedroll, a script's idle), and one sitting
/// up in a bed is seated.
pub fn posture(frame: Quat, held: bool) -> Posture {
    if chest_tilt(frame) > LYING_TILT {
        Posture::Lying
    } else if held {
        Posture::Seated
    } else {
        Posture::Standing
    }
}

/// The yaw and pitch a seated head may take towards `want`, both given in the chest's own
/// frame: within `yaw_limit` to either side, and [`SEATED_PITCH_LIMIT`] up and down from
/// the level. Against a chest whose forward leans `lean` radians (its elevation, negative
/// hunched forward) the pitch limits in the frame move by the lean, as head tracking's
/// `fnv_actor::head_look::leaning_limits` do: never narrower than [`SEATED_PITCH_LIMIT`]
/// against the chest, never past what a neck bends (`NECK_UP_MAX`, `NECK_DOWN_MAX`). So a
/// hunched actor at a table still lifts its head to a standing player.
pub fn limited_seated(want: (f32, f32), yaw_limit: f32, lean: f32) -> (f32, f32) {
    let lean = if lean.is_finite() { lean } else { 0.0 };
    let down = (SEATED_PITCH_LIMIT + lean).clamp(SEATED_PITCH_LIMIT, NECK_DOWN_MAX);
    let up = (SEATED_PITCH_LIMIT - lean).clamp(SEATED_PITCH_LIMIT, NECK_UP_MAX);
    (want.0.clamp(-yaw_limit, yaw_limit), want.1.clamp(-down, up))
}

/// The head's weight (0: the animation's pose, 1: on the player) after `dt` seconds,
/// `turning` towards the player (the conversation is open and the actor does not lie
/// down) or easing back. `instant` (a frozen picture) completes either at once.
pub fn next_weight(weight: f32, turning: bool, dt: f32, instant: bool) -> f32 {
    let step = match (instant, turning) {
        (true, true) => 1.0,
        (true, false) => -1.0,
        (false, true) => dt / HEAD_IN_SECONDS,
        (false, false) => -dt / HEAD_OUT_SECONDS,
    };
    (weight + step).clamp(0.0, 1.0)
}

/// The animation's head direction averaged over [`KEEP_SECONDS`]: `rest` (last frame's
/// average, none at the start) moved towards `cur` (this frame's) for `dt` seconds.
pub fn follow_rest(rest: Option<(f32, f32)>, cur: (f32, f32), dt: f32) -> (f32, f32) {
    match rest {
        Some(r) => {
            let k = 1.0 - (-dt.max(0.0) / KEEP_SECONDS).exp();
            (wrap(r.0 + wrap(cur.0 - r.0) * k), r.1 + (cur.1 - r.1) * k)
        }
        None => cur,
    }
}

/// Where the head is aimed: `target` (on the player, limited) moved by the animation's
/// head movement away from its average `rest` ([`KEEP_LIMIT`] at most), so that movement
/// stays under the turn.
pub fn keep_motion(target: (f32, f32), cur: (f32, f32), rest: (f32, f32)) -> (f32, f32) {
    let keep = |d: f32| d.clamp(-KEEP_LIMIT, KEEP_LIMIT);
    (target.0 + keep(wrap(cur.0 - rest.0)), target.1 + keep(cur.1 - rest.1))
}

/// The rotations (in the actor's space) of the chain's bones for a head whose forward is
/// at `cur` and should be `share` of the way to `target`: `shares[i]` of that for bone
/// `i` (the head, last, has 1).
pub fn chain_turns(cur: (f32, f32), target: (f32, f32), share: f32, shares: &[f32]) -> Vec<Quat> {
    let d = (wrap(target.0 - cur.0), target.1 - cur.1);
    let back = look_quat(cur.0, cur.1).inverse();
    shares.iter().map(|k| look_quat(cur.0 + d.0 * share * k, cur.1 + d.1 * share * k) * back).collect()
}

/// A bone's new local rotation for a turn `turn` of the bone in the actor's space, when
/// its parent (rotated `parent` in the actor's space by the animation) was itself turned
/// by `parent_turn`.
pub fn local_turn(local: Quat, parent: Quat, parent_turn: Quat, turn: Quat) -> Quat {
    (parent.inverse() * parent_turn.inverse() * turn * parent * local).normalize()
}

/// How much of the turn each bone is turned by, for `necks` neck bones and the head: the
/// neck bones by evenly growing shares up to [`NECK_SHARE`], the head by all of it.
pub fn shares(necks: usize) -> Vec<f32> {
    let mut s: Vec<f32> = (1..=necks).map(|i| NECK_SHARE * i as f32 / necks as f32).collect();
    s.push(1.0);
    s
}

/// The point of a head the view aims at ([`SpeakerFace`]), in the space `head` (the head
/// bone's transform) maps into: for a human-style head, whose own forward and up axes are
/// `axes`, [`FACE_FORWARD`] in front of the bone and [`FACE_UP`] above it; for a creature
/// or a robot (`None`) the bone itself [design: `nvf_play::dialogue_zoom::creature_framing`
/// was fitted to the bone, and their heads' axes are not looked at]. One rule for every
/// path that says where the face is (turned or not, the turning switched off), so the
/// view aims at the same point whatever the settings.
pub fn face_point(head: Affine3A, axes: Option<(Vec3, Vec3)>) -> Vec3 {
    match axes {
        Some((forward, up)) => head.transform_point3(forward * FACE_FORWARD + up * FACE_UP),
        None => head.translation.into(),
    }
}

/// A body turning on the spot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyTurn {
    /// The root's rotation when the turn started.
    pub start: Quat,
    /// The whole turn, radians, clockwise seen from above.
    pub total: f32,
    pub t: f32,
    pub seconds: f32,
}

impl BodyTurn {
    /// The turn for a body `off` radians (clockwise) away from facing the player, when
    /// that is far enough to turn at all.
    pub fn plan(start: Quat, off: f32) -> Option<BodyTurn> {
        let off = wrap(off);
        (off.abs() > BODY_TURN_FROM).then(|| BodyTurn { start, total: off, t: 0.0, seconds: (off.abs() / BODY_TURN_SPEED).clamp(BODY_TURN_MIN_SECONDS, BODY_TURN_MAX_SECONDS) })
    }

    pub fn done(&self) -> bool {
        self.t >= self.seconds
    }

    /// How far it has turned, radians.
    pub fn turned(&self) -> f32 {
        self.total * smooth(self.t / self.seconds.max(1e-6))
    }

    /// Advance by `dt` (or to the end): the root's rotation, and the turn rate for the
    /// frame as `Locomotion::turn` wants it (radians per second, positive = left).
    pub fn step(&mut self, dt: f32, instant: bool) -> (Quat, f32) {
        let before = self.turned();
        self.t = if instant { self.seconds } else { (self.t + dt.max(0.0)).min(self.seconds) };
        let now = self.turned();
        let rate = if dt > 0.0 && !instant { -(now - before) / dt } else { 0.0 };
        (self.start * Quat::from_rotation_z(-now), rate)
    }
}

// ---- the actors -------------------------------------------------------------------------

/// The bones turned on an actor.
#[derive(Debug, Clone)]
struct HeadRig {
    /// Skeleton node indices from the topmost neck bone down to the head, and each one's
    /// share of the turn.
    chain: Vec<(usize, f32)>,
    /// The head's forward and up axes in its own space.
    forward: Vec3,
    up: Vec3,
    /// The bind rotation (actor space) of the bone above the chain, the one the yaw limit
    /// is measured from.
    frame_bind: Quat,
    yaw_limit: f32,
    /// For the log: the bones' names, and whether the limit is the body part data's.
    bones: String,
    limit_from_data: bool,
}

/// What turns on an actor, for the log.
#[derive(Debug, Clone, PartialEq)]
enum Turns {
    HeadAndBody,
    HeadOnly(&'static str),
    /// It lies down ([`Posture::Lying`]; its chest's tilt, radians): nothing turns, but
    /// its head is kept (its rig), so it turns if the actor sits or stands up.
    Lying(f32),
    Nobody(String),
}

/// One actor facing the player, or easing back.
struct Look {
    entity: Entity,
    name: String,
    head: Option<HeadRig>,
    /// A human-style NPC: the view aims at its face, not its head bone ([`face_point`]).
    human: bool,
    /// The conversation is open.
    active: bool,
    /// 0 (the animation's own pose) to 1 (on the player), before [`smooth`].
    weight: f32,
    /// The yaw wanted last frame against the torso, before the limit ([`sided`]).
    wanted_yaw: Option<f32>,
    /// The yaw and pitch the head had last frame (the actor's space).
    shown: (f32, f32),
    /// The chest's yaw last frame (the actor's space, [`torso_yaw`]), for the log.
    torso: f32,
    /// The posture the head was turned for last frame ([`posture`]): `wanted_yaw` and
    /// `rest` are measured in its space, and start again when it changes.
    posture: Option<Posture>,
    /// Frames in which the turned head was drawn upside down (its up axis pointing down
    /// against the look's level up), for the log (#2471).
    upside_down: u32,
    /// The animation's head direction averaged over [`KEEP_SECONDS`] ([`follow_rest`]).
    rest: Option<(f32, f32)>,
    /// Per bone of the chain: the local rotation the animation gave it and the one written
    /// over it last frame. A bone still holding what was written was not posed again
    /// since (its clips have no track for it, or the actor is not animated): its
    /// animation pose is still the remembered one.
    written: Vec<Option<(Quat, Quat)>>,
    body: Option<BodyTurn>,
}

impl Look {
    fn new(entity: Entity, name: String, head: Option<HeadRig>, human: bool, weight: f32, body: Option<BodyTurn>) -> Look {
        let written = vec![None; head.as_ref().map_or(0, |h| h.chain.len())];
        Look { entity, name, head, human, active: true, weight, wanted_yaw: None, shown: (0.0, 0.0), torso: 0.0, posture: None, upside_down: 0, rest: None, written, body }
    }
}

/// The local rotation the animation gave a bone that now has `now`: `now` itself, unless
/// the bone still holds what was written over it last frame (`written`: the animation's
/// rotation then, and what was written).
pub fn animated_rotation(now: Quat, written: Option<(Quat, Quat)>) -> Quat {
    match written {
        Some((base, w)) if now.abs_diff_eq(w, 1e-6) => base,
        _ => now,
    }
}

/// The actors facing the player or easing back, by reference.
#[derive(Resource, Default)]
pub struct Looks {
    by_ref: HashMap<u32, Look>,
    /// The conversation's actor that is not drawn (said once).
    missing: Option<u32>,
    /// `NVF_PLAY_TEST_TALK_HEAD_ONLY`: no body turns.
    head_only: bool,
}

impl Looks {
    /// Whether a conversation turns this reference's head now (facing the player, or
    /// easing back): head tracking (`head_look.rs`) keeps off the head meanwhile.
    pub fn turns_head(&self, reference: u32) -> bool {
        self.by_ref.get(&reference).is_some_and(|l| l.head.is_some())
    }
}

pub struct DialogueLookPlugin;

impl Plugin for DialogueLookPlugin {
    fn build(&self, app: &mut App) {
        // After the frame's animation has posed the skeletons, after the play systems
        // (the conversation's state is this frame's), and after the feet are put on the
        // ground: that lowers the body (`foot_ik.rs`), and the face point published
        // from the skeleton as posed here must be the one drawn (#7007).
        let head_only = nvf_play::dialogue::debug_switch(std::env::var("NVF_PLAY_TEST_TALK_HEAD_ONLY").ok().as_deref());
        if head_only {
            info!("test aid NVF_PLAY_TEST_TALK_HEAD_ONLY: no actor turns its body to the player");
        }
        app.insert_resource(Looks { head_only, ..default() })
            .add_systems(Update, turn_speaker.after(crate::locomotion::drive).after(PlaySet::Ui).after(crate::foot_ik::place))
            .add_systems(PostUpdate, measure_face.after(bevy::transform::TransformSystems::Propagate));
    }
}

/// A conversation's face point against the face as drawn ([`measure_face`]).
#[derive(Debug, Default)]
pub struct FaceGap {
    reference: Option<u32>,
    name: String,
    worst: f32,
    frames: u32,
}

/// Whether the face point given to the view (`SpeakerFace`, worked out in Update from the
/// skeleton as posed then) is where the face is drawn: after the frame's transforms are
/// propagated, the same rule ([`face_point`]) on the head bone as drawn, for a human-style
/// speaker (a creature's turned head is published with its axes, its drawn one without).
/// One line per conversation at its end: `dialogue look: the face point given to the view
/// for … was at most N units from the face as drawn` (#7007: 16 units, the body lowered
/// onto the floor by the feet after the point was taken).
fn measure_face(face: Res<SpeakerFace>, sim: Res<SimState>, script: Option<Res<ScriptState>>, actors: Query<&ActorRig>, globals: Query<&GlobalTransform>, mut gap: Local<FaceGap>) {
    let now = face.0.filter(|(r, _)| sim.refs.get(FormId(*r)).is_some_and(|p| &p.sig == b"ACHR"));
    if gap.reference.is_some() && gap.reference != now.map(|n| n.0) {
        if gap.frames > 0 {
            info!("dialogue look: the face point given to the view for {} was at most {:.1} units from the face as drawn ({} frames)", gap.name, gap.worst, gap.frames);
        }
        *gap = FaceGap::default();
    }
    let Some((r, point)) = now else { return };
    if gap.reference.is_none() {
        let game = script.as_ref().and_then(|s| s.rt.as_ref()).map(|rt| &rt.game);
        *gap = FaceGap { reference: Some(r), name: game.map_or_else(|| format!("{r:08X}"), |g| g.data.name(FormId(r))), ..default() };
    }
    let Some(drawn) = actors.iter().find(|a| a.reference == r).and_then(|rig| drawn_face(rig, true, &globals)) else { return };
    gap.worst = gap.worst.max(Vec3::from(drawn).distance(Vec3::from(point)));
    gap.frames += 1;
}

/// What [`turn_speaker`] reads of an actor.
type Actor = (Entity, &'static ActorRig, &'static ChildOf, Has<Dying>, Has<Corpse>, Has<WalkTest>, Has<BodyHeld>);

/// A bone's transform in the actor's space as its entities have it (the root's own
/// transform, the actor's placement, left out).
fn in_actor_space(rig: &ActorRig, i: usize, transforms: &Query<&mut Transform>) -> Option<Affine3A> {
    let mut path = Vec::new();
    let mut n = i;
    while n != 0 {
        path.push(n);
        n = rig.skel.parents.get(n).copied()?.unwrap_or(0);
        if path.len() > rig.skel.parents.len() {
            return None;
        }
    }
    let mut m = Affine3A::IDENTITY;
    for &n in path.iter().rev() {
        m *= transforms.get(*rig.nodes.get(n)?).ok()?.compute_affine();
    }
    Some(m)
}

fn rotation(m: &Affine3A) -> Quat {
    m.to_scale_rotation_translation().1
}

/// A bone of the skeleton by name, whatever its case (NIF node names vary in case).
fn find_bone(rig: &ActorRig, name: &str) -> Option<usize> {
    rig.skel.names.iter().position(|x| x.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(name)))
}

/// A head bone's own forward and up axes: in the bind pose the actor faces +y with z up.
fn head_axes(rig: &ActorRig, head: usize) -> Option<(Vec3, Vec3)> {
    let bind = rotation(rig.skel.bind_world.get(head)?).inverse();
    Some((bind * Vec3::Y, bind * Vec3::Z))
}

/// Where the face of an actor whose head is not turned is drawn, game space
/// ([`face_point`]; `human`: a human-style NPC). From the head bone as last drawn.
fn drawn_face(rig: &ActorRig, human: bool, globals: &Query<&GlobalTransform>) -> Option<[f32; 3]> {
    let head = find_bone(rig, HEAD_BONE)?;
    let at = globals.get(*rig.nodes.get(head)?).ok()?;
    let axes = if human { head_axes(rig, head) } else { None };
    Some(space::to_game(face_point(at.affine(), axes)))
}

/// The bones to turn on a human-style skeleton, or why none.
fn head_rig(rig: &ActorRig, combat: Option<&Combat>) -> Result<HeadRig, String> {
    // The body part that head tracking is set up on, when the actor has body part data.
    let data = combat.and_then(|c| c.forms.body_parts_for(FormId(rig.body), &rig.skeleton).and_then(|d| c.forms.body_parts.get(&d)));
    let part = data.and_then(|d| d.parts.iter().find(|p| p.flags.iter().any(|f| f == HEADTRACKING_FLAG)));
    if data.is_some() && part.is_none() {
        return Err("its body part data allows no head tracking".into());
    }
    let bone = part.and_then(|p| p.ik_start_node.as_deref()).unwrap_or(HEAD_BONE);
    let head = find_bone(rig, bone).or_else(|| find_bone(rig, HEAD_BONE)).filter(|&i| i > 0).ok_or_else(|| format!("its skeleton has no {bone}"))?;
    // The neck bones right above the head.
    let mut necks = Vec::new();
    let mut n = head;
    while let Some(p) = rig.skel.parents.get(n).copied().flatten().filter(|&p| p > 0) {
        if necks.len() == 2 || !rig.skel.names[p].as_deref().is_some_and(|s| s.to_ascii_lowercase().contains("neck")) {
            break;
        }
        necks.push(p);
        n = p;
    }
    necks.reverse();
    let chain: Vec<(usize, f32)> = necks.iter().copied().chain([head]).zip(shares(necks.len())).collect();
    let (forward, up) = head_axes(rig, head).ok_or("no bind pose")?;
    let top = rig.skel.parents.get(chain[0].0).copied().flatten().unwrap_or(0);
    let frame_bind = if top == 0 { Quat::IDENTITY } else { rotation(rig.skel.bind_world.get(top).ok_or("no bind pose")?) };
    let asked = part.map(|p| p.tracking_max_angle.to_radians()).filter(|a| a.is_finite() && *a > 1e-3);
    let bones = chain.iter().map(|c| rig.skel.names[c.0].as_deref().unwrap_or("?")).collect::<Vec<_>>().join(", ");
    Ok(HeadRig {
        chain,
        forward,
        up,
        frame_bind,
        yaw_limit: asked.unwrap_or(HEAD_YAW_LIMIT).min(HEAD_YAW_LIMIT_MAX),
        bones,
        limit_from_data: asked.is_some(),
    })
}

/// How far (degrees, clockwise) the chest as posed faces from the player, who is `off`
/// radians off the actor's front: where the bone above the turned neck faces
/// ([`torso_yaw`]), against the player.
fn chest_off(rig: &ActorRig, h: &HeadRig, off: f32, transforms: &Query<&mut Transform>) -> Option<f32> {
    Some(wrap(torso_yaw(chest_frame(rig, h, transforms)?) - off).to_degrees())
}

/// How the bone above the turned neck is turned from its bind pose as posed this frame
/// (the actor's space): what [`torso_yaw`] and [`posture`] read.
fn chest_frame(rig: &ActorRig, h: &HeadRig, transforms: &Query<&mut Transform>) -> Option<Quat> {
    let top = rig.skel.parents.get(h.chain[0].0).copied().flatten().unwrap_or(0);
    let m = in_actor_space(rig, top, transforms)?;
    Some((rotation(&m) * h.frame_bind.inverse()).normalize())
}

/// The compass heading (degrees) a root's rotation faces.
pub(crate) fn heading_deg(rotation: Quat) -> f32 {
    let f = rotation * Vec3::Y;
    f.x.atan2(f.y).to_degrees().rem_euclid(360.0)
}

/// Turn the conversation's actor to the player, and ease back the ones whose
/// conversation is over (the module notes).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn turn_speaker(
    time: Res<Time>,
    settings: Res<LookSettings>,
    mode: Res<MenuPause>,
    paused: Res<Paused>,
    script: Option<Res<ScriptState>>,
    sim: Res<SimState>,
    player: Option<Res<Player>>,
    (combat, nav, residents, staged): (Option<Res<Combat>>, Option<Res<NavState>>, Option<Res<crate::residents::Residents>>, crate::world::StagedHold),
    mut looks: ResMut<Looks>,
    mut face: ResMut<SpeakerFace>,
    actors: Query<Actor>,
    heads: Query<&HeadLook>,
    mut locos: Query<&mut Locomotion>,
    globals: Query<&GlobalTransform>,
    mut transforms: Query<&mut Transform>,
) {
    let game = script.as_ref().and_then(|s| s.rt.as_ref()).map(|rt| &rt.game);
    // An actor talking through an activator is not there to turn (`fnv_game::talking_activators`).
    let talking = game.and_then(|g| g.dialogue.as_ref()).filter(|c| c.through.is_none()).map(|c| c.actor.0).filter(|_| settings.enabled);
    let Some(player) = player else { return };
    let dt = time.delta_secs();
    // With `--menu-pause original` the picture stands still during a conversation, so a
    // turn could not be seen: it is completed at once. The pause menu holds everything
    // (no virtual time passes).
    let instant = talking.is_some() && *mode == MenuPause::Original && !paused.0;
    let looks = &mut *looks;

    // A conversation's actor starts facing the player. One drawn behind a seamless door, in the
    // staged place, is not drawn here: the view does not turn or zoom across places, as with
    // the door's far side not loaded [owner 2026-12-06, #5771].
    let here = |e: Entity| !crate::world::in_staged_place(&staged, e);
    if let Some(r) = talking.filter(|r| !looks.by_ref.get(r).is_some_and(|l| l.active)) {
        let name = game.map_or_else(|| format!("{r:08X}"), |g| g.data.name(FormId(r)));
        match actors.iter().find(|a| a.1.reference == r && here(a.0)) {
            None => {
                // Not drawn (or no actor at all): the view finds it by other means.
                looks.by_ref.remove(&r);
                if looks.missing.replace(r) != Some(r) {
                    info!("dialogue look: {name} is not drawn as an actor: nobody turns to the player");
                }
            }
            Some((entity, rig, child_of, dying, corpse, walk_test, held)) => {
                let npc = sim.refs.get(FormId(r)).is_some_and(|p| &p.sig == b"ACHR");
                let dead = dying || corpse || is_dead(script.as_deref(), r);
                let head = if dead {
                    Err("it is dead".to_string())
                } else if !npc {
                    Err("it is not a human-style NPC (a creature, a robot or an activator)".to_string())
                } else {
                    head_rig(rig, combat.as_deref())
                };
                let lo = locos.get(entity).ok();
                let traveller = nav.as_ref().is_some_and(|n| n.travellers.iter().any(|t| t.reference == r));
                // Without locomotion (the bind pose, `--actor-pose bind`) nothing moves it.
                let standing = lo.is_none_or(|lo| lo.blend.cur.mv == Move::Idle && lo.velocity == [0.0; 2]);
                // How its chest is posed now: lying down, nothing turns; seated, the head
                // turns less (the module notes).
                let pose = head.as_ref().ok().and_then(|h| chest_frame(rig, h, &transforms)).map(|f| (posture(f, held), chest_tilt(f)));
                let turns = match &head {
                    Err(why) => Turns::Nobody(why.clone()),
                    Ok(_) if pose.is_some_and(|p| p.0 == Posture::Lying) => Turns::Lying(pose.map_or(0.0, |p| p.1)),
                    Ok(_) if held => Turns::HeadOnly("it is in furniture"),
                    Ok(_) if looks.head_only => Turns::HeadOnly("test aid NVF_PLAY_TEST_TALK_HEAD_ONLY"),
                    Ok(_) if traveller => Turns::HeadOnly("its heading is its route's (--npc-travel)"),
                    Ok(_) if residents.as_ref().is_some_and(|res| res.runs(r)) => Turns::HeadOnly("the AI turns its body to the player (fnv_ai)"),
                    Ok(_) if walk_test => Turns::HeadOnly("the walk test moves it"),
                    Ok(_) if !standing => Turns::HeadOnly("it is not standing in its idle"),
                    Ok(_) => Turns::HeadAndBody,
                };
                // How far the body is from facing the player.
                let root = transforms.get(entity).ok().copied();
                let parent = globals.get(child_of.parent()).ok().map(|g| g.affine());
                let off = root.zip(parent).map(|(root, parent)| {
                    let to_actor = (parent * root.compute_affine()).inverse();
                    yaw_pitch(to_actor.transform_point3(space::to_bevy(player.feet))).0
                });
                let body = match (&turns, root, off) {
                    (Turns::HeadAndBody, Some(root), Some(off)) => BodyTurn::plan(root.rotation, off),
                    _ => None,
                };
                // The head's reach and bones, for the log.
                let reach = head.as_ref().map_or_else(
                    |_| String::new(),
                    |h| match pose.map(|p| p.0) {
                        Some(Posture::Seated) => format!(
                            "seated: the head turns up to {:.0}° to a side of its chest and {:.0}° up or down from the level, in its chest's frame, on {}",
                            SEATED_YAW_LIMIT.min(h.yaw_limit).to_degrees(),
                            SEATED_PITCH_LIMIT.to_degrees(),
                            h.bones
                        ),
                        _ => format!(
                            "the head turns up to {:.0}° to a side ({}) and {:.0}° up or down, on {}",
                            h.yaw_limit.to_degrees(),
                            if h.limit_from_data { "the Tracking Max Angle of its body part data" } else { "NVForever's own limit: no body part data" },
                            HEAD_PITCH_LIMIT.to_degrees(),
                            h.bones
                        ),
                    },
                );
                // Where the chest faces, against the player: a pose that turns the body
                // away from the actor's heading shows here (#2246).
                let chest = head.as_ref().ok().zip(off).and_then(|(h, off)| chest_off(rig, h, off, &transforms));
                let reach = match chest {
                    Some(c) => format!("{reach}; its chest is {c:+.0}° off the player"),
                    None => reach,
                };
                let off_deg = off.map_or(f32::NAN, f32::to_degrees);
                match (&turns, &body) {
                    (Turns::Nobody(why), _) => info!("dialogue look: {name} does not turn to the player: {why}"),
                    (Turns::Lying(tilt), _) => info!(
                        "dialogue look: {name} lies down (its chest {:.0}° from upright): it does not turn to the player, its head stays where it rests and only its lips and eyes move; the player is {off_deg:+.0}° off its front",
                        tilt.to_degrees()
                    ),
                    (Turns::HeadOnly(why), _) => {
                        info!("dialogue look: {name} faces the player with its head only ({why}): the player is {off_deg:+.0}° off its front; {reach}")
                    }
                    (Turns::HeadAndBody, Some(b)) => info!(
                        "dialogue look: {name} faces the player with head and body (standing in its idle): the player is {off_deg:+.0}° off its front, the body turns {:+.0}° in {:.2} s from heading {:.0}°; {reach}",
                        b.total.to_degrees(),
                        b.seconds,
                        root.map_or(f32::NAN, |t| heading_deg(t.rotation)),
                    ),
                    (Turns::HeadAndBody, None) => info!(
                        "dialogue look: {name} faces the player with its head (standing in its idle; the body stays: the player is {off_deg:+.0}° off its front, within {:.0}°); {reach}",
                        BODY_TURN_FROM.to_degrees()
                    ),
                }
                // An actor still easing back from an earlier conversation goes on from where
                // its head is (a bone it still holds keeps its remembered animation pose).
                let before = looks.by_ref.remove(&r).filter(|l| l.entity == entity && l.head.is_some() && head.is_ok());
                // Without a head to turn the entry only says where the view may look.
                // A head that head tracking (`head_look.rs`) already had on the player goes
                // on from there: it hands the head over for the conversation.
                let on_player = heads.get(entity).is_ok_and(|h| h.target() == Some(LookAt::Player));
                let weight = before.as_ref().map_or(if on_player { 1.0 } else { 0.0 }, |l| l.weight);
                let mut look = Look::new(entity, name, head.ok(), npc, weight, body);
                if let Some(b) = before.filter(|b| b.written.len() == look.written.len()) {
                    look.written = b.written;
                }
                looks.by_ref.insert(r, look);
            }
        }
    }
    if talking.is_none() {
        looks.missing = None;
    }

    let mut said = None;
    let mut over = Vec::new();
    for (&r, look) in looks.by_ref.iter_mut() {
        let Ok((_, rig, child_of, dying, corpse, _, held)) = actors.get(look.entity) else {
            // No longer drawn (its cell went).
            over.push(r);
            continue;
        };
        if look.active && talking != Some(r) {
            look.active = false;
            if let Some(h) = look.head.as_ref() {
                let root = transforms.get(look.entity).ok().copied();
                let heading = root.map_or(f32::NAN, |t| heading_deg(t.rotation));
                // The player against the actor's front, and the chest against the player.
                let off = root.zip(globals.get(child_of.parent()).ok()).map(|(root, parent)| {
                    let to_actor = (parent.affine() * root.compute_affine()).inverse();
                    yaw_pitch(to_actor.transform_point3(space::to_bevy(player.feet))).0
                });
                let chest = off.and_then(|off| chest_off(rig, h, off, &transforms)).map_or_else(String::new, |c| format!("; its chest is {c:+.0}° off the player"));
                info!(
                    "dialogue look: {} stops facing the player: the head (yaw {:+.0}°, pitch {:+.0}°; {:+.0}° from its chest) eases back over {HEAD_OUT_SECONDS:.2} s, the body keeps its heading {heading:.0}°{chest}; the head was upside down in {} frames",
                    look.name,
                    look.shown.0.to_degrees(),
                    look.shown.1.to_degrees(),
                    wrap(look.shown.0 - look.torso).to_degrees(),
                    look.upside_down
                );
            }
        }
        // A dead actor is its death pose's or its ragdoll's: never touched.
        if dying || corpse || is_dead(script.as_deref(), r) {
            if look.body.take().is_some() {
                if let Ok(mut lo) = locos.get_mut(look.entity) {
                    lo.turn = 0.0;
                }
            }
            look.head = None;
            if !look.active {
                over.push(r);
            }
            continue;
        }
        let Some(root_local) = transforms.get(look.entity).ok().copied() else { continue };
        let Ok(parent) = globals.get(child_of.parent()).map(|g| g.affine()) else { continue };

        // The body.
        let mut root_local = root_local;
        if let Some(b) = look.body.as_mut() {
            let (rot, rate) = b.step(dt, instant);
            root_local.rotation = rot;
            if let Ok(mut t) = transforms.get_mut(look.entity) {
                t.rotation = rot;
            }
            let done = b.done();
            if let Ok(mut lo) = locos.get_mut(look.entity) {
                lo.turn = if done { 0.0 } else { rate };
            }
            if done {
                debug!("dialogue look: {} has turned its body to heading {:.0}°", look.name, heading_deg(rot));
                look.body = None;
            }
        }
        let root = parent * root_local.compute_affine();

        // The head.
        let Some(head) = look.head.as_ref() else {
            // Nobody turns: only say where the head is, if there is one.
            if look.active {
                said = drawn_face(rig, look.human, &globals).map(|p| (r, p));
            } else {
                over.push(r);
            }
            continue;
        };
        // The chain as the animation has it this frame: above it the bones are untouched;
        // along it, a bone this system wrote last frame and nothing posed since still has
        // its remembered animation rotation.
        let top = rig.skel.parents.get(head.chain[0].0).copied().flatten().unwrap_or(0);
        let Some(above_m) = in_actor_space(rig, top, &transforms) else { continue };
        // The chest as posed this frame, and so the posture: an actor lying down is not
        // turned (its head eases back to its animation, if it was turned), whether it lay
        // down before the conversation or during it.
        let frame = (rotation(&above_m) * head.frame_bind.inverse()).normalize();
        let posture = posture(frame, held);
        if look.posture != Some(posture) {
            if look.posture.is_some() {
                info!("dialogue look: {} is {} now: its head turns by that rule", look.name, posture.word());
            }
            (look.posture, look.wanted_yaw, look.rest) = (Some(posture), None, None);
        }
        look.weight = next_weight(look.weight, look.active && posture != Posture::Lying, dt, instant);
        // (A bone head tracking wrote last frame and nothing posed since has the animation
        // rotation head tracking remembers.)
        let tracked = heads.get(look.entity).ok();
        let locals: Option<Vec<Transform>> = head
            .chain
            .iter()
            .zip(&look.written)
            .map(|(&(i, _), w)| {
                let t = transforms.get(*rig.nodes.get(i)?).ok().copied()?;
                let now = tracked.map_or(t.rotation, |h| h.animated(i, t.rotation));
                Some(Transform { rotation: animated_rotation(now, *w), ..t })
            })
            .collect();
        let Some(locals) = locals else { continue };
        // Each bone's parent in the actor's space, and the head itself.
        let mut parents = Vec::with_capacity(locals.len());
        let mut head_m = above_m;
        for l in &locals {
            parents.push(rotation(&head_m));
            head_m *= l.compute_affine();
        }
        let head_rot = rotation(&head_m);
        let eye = root.inverse().transform_point3(space::to_bevy(player.eye()));
        let to_eye = eye - Vec3::from(head_m.translation);
        let torso = torso_yaw(frame);
        look.torso = torso;
        let share = smooth(look.weight);
        let shares: Vec<f32> = head.chain.iter().map(|c| c.1).collect();
        // The turn is worked out in a space (the actor's when standing, the chest's frame
        // otherwise) and given back in the actor's: `space` takes the one to the other.
        let space = if posture == Posture::Standing { Quat::IDENTITY } else { frame };
        let unspace = space.inverse();
        let axes = unspace * head_rot;
        let cur = head_yaw_pitch(axes * head.forward, axes * head.up);
        let want = yaw_pitch(unspace * to_eye);
        let target = match posture {
            // The limit is the neck's: measured from where the chest faces, whatever the
            // animation does with the body below it; up and down from the level.
            Posture::Standing => {
                let yaw = sided(wrap(want.0 - torso), look.wanted_yaw);
                look.wanted_yaw = Some(yaw);
                limited_from((yaw, want.1), torso, head.yaw_limit)
            }
            // Measured in the chest's frame, with the seated limits. Lying down, the
            // same, only the weight eases to none: a head that was turned (head
            // tracking's, handed over) comes back to its rest along a natural path.
            Posture::Seated | Posture::Lying => {
                let yaw = sided(want.0, look.wanted_yaw);
                look.wanted_yaw = Some(yaw);
                let lean = yaw_pitch(frame * Vec3::Y).1;
                limited_seated((yaw, want.1), SEATED_YAW_LIMIT.min(head.yaw_limit), lean)
            }
        };
        // The animation's own nods and glances stay under the turn (a frozen picture has
        // none to keep).
        let rest = if instant { cur } else { follow_rest(look.rest, cur, dt) };
        look.rest = Some(rest);
        let target = keep_motion(target, cur, rest);
        let turns: Vec<Quat> = chain_turns(cur, target, share, &shares).into_iter().map(|t| space * t * unspace).collect();
        let mut above = Quat::IDENTITY;
        for (k, &(i, _)) in head.chain.iter().enumerate() {
            if let Some(Ok(mut t)) = rig.nodes.get(i).map(|e| transforms.get_mut(*e)) {
                let turned = local_turn(locals[k].rotation, parents[k], above, turns[k]);
                t.rotation = turned;
                look.written[k] = Some((locals[k].rotation, turned));
            }
            above = turns[k];
        }
        let turned = above * head_rot;
        look.shown = head_yaw_pitch(turned * head.forward, turned * head.up);
        if look.active && look.weight >= 1.0 && upside_down(turned * head.up) {
            look.upside_down += 1;
        }
        if look.active {
            let point = face_point(root * Affine3A::from_rotation_translation(turned, head_m.translation.into()), Some((head.forward, head.up)));
            said = Some((r, space::to_game(point)));
        } else if look.weight <= 0.0 && look.body.is_none() {
            over.push(r);
        }
    }
    for r in over {
        looks.by_ref.remove(&r);
    }
    // With the turning switched off nothing above says where the face is, and the
    // conversation's zoom (`nvf_play::dialogue_zoom`) still wants its distance.
    if !settings.enabled {
        let speaker = game.and_then(|g| g.dialogue.as_ref()).filter(|c| c.through.is_none()).map(|c| c.actor.0);
        said = speaker.and_then(|r| {
            let rig = actors.iter().find(|a| a.1.reference == r && here(a.0))?.1;
            let human = sim.refs.get(FormId(r)).is_some_and(|p| &p.sig == b"ACHR");
            Some((r, drawn_face(rig, human, &globals)?))
        });
    }
    face.set_if_neq(SpeakerFace(said));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    /// The face point is worked out from the skeleton after the feet were put on the
    /// ground, which lowers the body: before #7007 the two had no order, and an actor
    /// whose root stood 16 units over the floor (Chris Haversam in the REPCONN basement)
    /// had its face drawn that much under the point the view aimed at.
    #[test]
    fn the_face_point_is_taken_after_the_feet_lower_the_body() {
        use bevy::ecs::schedule::{NodeId, Schedules, SystemSet};
        let mut app = App::new();
        app.add_plugins((DialogueLookPlugin, crate::foot_ik::FootIkPlugin { enabled: true }));
        let mut update = app.world_mut().resource_mut::<Schedules>().remove(Update).unwrap();
        update.initialize(app.world_mut()).unwrap();
        let systems: Vec<_> = update.systems().unwrap().map(|(key, s)| (key, s.name().to_string())).collect();
        let at = |suffix: &str| systems.iter().position(|(_, n)| n.ends_with(suffix)).unwrap_or_else(|| panic!("no {suffix} in {systems:?}"));
        let (feet, face) = (at("foot_ik::place"), at("dialogue_look::turn_speaker"));
        assert!(feet < face, "{systems:?}");
        // A real dependency, not a coincidental order.
        let graph = update.graph();
        let place = graph.system_sets.get_key(crate::foot_ik::place.into_system_set().intern()).unwrap();
        assert!(graph.dependency().graph().contains_edge(NodeId::Set(place), NodeId::System(systems[face].0)));
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn yaw_is_clockwise_from_the_front_and_pitch_is_up() {
        let (y, p) = yaw_pitch(Vec3::new(0.0, 5.0, 0.0));
        assert!(y.abs() < 1e-6 && p.abs() < 1e-6);
        // To the actor's right; behind; up.
        assert!((yaw_pitch(Vec3::X).0 - FRAC_PI_2).abs() < 1e-6);
        assert!((yaw_pitch(Vec3::NEG_Y).0.abs() - PI).abs() < 1e-6);
        assert!((yaw_pitch(Vec3::new(0.0, 1.0, 1.0)).1 - PI / 4.0).abs() < 1e-6);
        // The rotation built from them takes the front there, and keeps the head level.
        for (yaw, pitch) in [(0.7f32, 0.3f32), (-2.0, -0.4), (3.0, 0.0)] {
            let q = look_quat(yaw, pitch);
            let (y, p) = yaw_pitch(q * Vec3::Y);
            assert!((wrap(y - yaw)).abs() < 1e-5 && (p - pitch).abs() < 1e-5, "{yaw} {pitch}: {y} {p}");
            assert!((q * Vec3::X).z.abs() < 1e-6, "no roll: the ear-to-ear axis stays level");
        }
    }

    #[test]
    fn a_head_hanging_past_straight_down_is_turned_up_not_over() {
        // Issue #2471: on the cross the chest faces the actor's back (yaw 180°) and the
        // clip hangs the head chin on chest, its face 100° below the level, so its forward
        // points down and a little backwards from the chest. Read from the forward alone
        // the head faces the root's front (yaw 0) upside down.
        let chest = PI;
        let hanging = look_quat(chest, -100f32.to_radians());
        let (fwd, up) = (hanging * Vec3::Y, hanging * Vec3::Z);
        assert!(wrap(yaw_pitch(fwd).0).abs() < 1e-3, "the forward alone points to the root's front");
        let (yaw, pitch) = head_yaw_pitch(fwd, up);
        assert!(wrap(yaw - chest).abs() < 1e-3 && (pitch + 100f32.to_radians()).abs() < 1e-3, "{yaw} {pitch}");
        // Turned onto a player in front of the chest, 30° to its side: the head ends on
        // the player, right side up, within the limit from the chest.
        let limit = 60f32.to_radians();
        let want = (wrap(chest + 0.5), 0.0);
        let target = limited_from((wrap(want.0 - chest), want.1), chest, limit);
        let turns = chain_turns((yaw, pitch), target, 1.0, &shares(2));
        let head = *turns.last().unwrap() * hanging;
        let (y, p) = head_yaw_pitch(head * Vec3::Y, head * Vec3::Z);
        assert!(wrap(y - target.0).abs() < 1e-3 && (p - target.1).abs() < 1e-3, "{y} {p}");
        assert!(wrap(y - chest).abs() <= limit + 1e-3);
        assert!(!upside_down(head * Vec3::Z), "right side up: {:?}", head * Vec3::Z);
        // The old reading turned it over.
        let old = chain_turns(yaw_pitch(fwd), target, 1.0, &shares(2));
        assert!(upside_down(*old.last().unwrap() * hanging * Vec3::Z));
        // A head the right way up reads as before, rolled or not.
        for (y0, p0) in [(0.3f32, 0.2f32), (-2.0, -0.5), (3.0, 1.2)] {
            let q = look_quat(y0, p0) * Quat::from_rotation_y(0.6);
            let (y, p) = head_yaw_pitch(q * Vec3::Y, q * Vec3::Z);
            assert!(wrap(y - y0).abs() < 1e-4 && (p - p0).abs() < 1e-4, "{y0} {p0}: {y} {p}");
        }
    }

    #[test]
    fn the_neck_never_twists_past_its_limit() {
        let limit = 60f32.to_radians();
        // Within reach: looked at exactly.
        assert_eq!(limited((0.5, -0.2), limit), (0.5, -0.2));
        // To the side and behind: as far as the limit, on the player's side.
        assert_eq!(limited((2.0, 0.0), limit).0, limit);
        assert_eq!(limited((-2.0, 0.0), limit).0, -limit);
        // Up and down have their own limit.
        assert_eq!(limited((0.0, 1.2), limit).1, HEAD_PITCH_LIMIT);
        assert_eq!(limited((0.0, -1.2), limit).1, -HEAD_PITCH_LIMIT);
        // Straight behind: the head stays on the shoulder it was on, frame after frame.
        let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
        let first = sided(3.1, None);
        let second = sided(-3.1, Some(first));
        let third = sided(-3.1, Some(second));
        assert!(near(first, 3.1) && near(second, 3.1) && near(third, 3.1), "{first} {second} {third}");
        assert_eq!(limited((third, 0.0), limit).0, limit);
        assert!(near(sided(3.1, Some(-3.0)), -3.1));
        // But a player who is merely to the other side is followed there.
        assert!(near(sided(-1.0, Some(1.0)), -1.0));
        assert!(near(sided(4.0, None), wrap(4.0)));
    }

    #[test]
    fn the_limit_is_measured_from_the_chest_not_the_root() {
        let limit = 60f32.to_radians();
        // Upright, untwisted: the root's limit.
        assert!(torso_yaw(Quat::IDENTITY).abs() < 1e-6);
        // A cowering pose twists the chest 120° to the right of the root; the player
        // stands straight ahead of the root, 120° to the chest's left. The head stops 60°
        // to the chest's left (60° right of the root), not 60° to the root's side
        // (which is 180° from the chest: facing backwards).
        let chest = Quat::from_rotation_z(-120f32.to_radians());
        let torso = torso_yaw(chest);
        assert!((torso - 120f32.to_radians()).abs() < 1e-5, "{torso}");
        let (yaw, _) = limited_from((wrap(0.0 - torso), 0.0), torso, limit);
        assert!((yaw - 60f32.to_radians()).abs() < 1e-5, "{}", yaw.to_degrees());
        assert!(wrap(yaw - torso).abs() <= limit + 1e-5);
        // A chest bent straight down has no heading: the root's.
        assert_eq!(torso_yaw(Quat::from_rotation_x(FRAC_PI_2)), 0.0);
    }

    #[test]
    fn a_quick_nod_stays_under_the_turn_and_a_held_pose_does_not() {
        let target = (0.3, -0.1);
        let mut rest = follow_rest(None, (0.0, 0.0), 1.0 / 60.0);
        // 0.2 s of a nod 0.1 down: most of it still shows on the turned head.
        for _ in 0..12 {
            rest = follow_rest(Some(rest), (0.0, -0.1), 1.0 / 60.0);
        }
        let aim = keep_motion(target, (0.0, -0.1), rest);
        assert!(aim.1 < target.1 - 0.07 && (aim.0 - target.0).abs() < 1e-6, "{aim:?}");
        // Held for 5 s, the pose is the average again: the head is back on the target.
        for _ in 0..300 {
            rest = follow_rest(Some(rest), (0.0, -0.1), 1.0 / 60.0);
        }
        let aim = keep_motion(target, (0.0, -0.1), rest);
        assert!((aim.1 - target.1).abs() < 0.001, "{aim:?}");
        // A large swing is kept only up to the limit.
        assert_eq!(keep_motion(target, (1.0, 0.0), (0.0, 0.0)).0, target.0 + KEEP_LIMIT);
        // Across the back the yaw difference wraps.
        assert!((follow_rest(Some((3.1, 0.0)), (-3.1, 0.0), 10.0).0.abs() - 3.1).abs() < 0.01);
    }

    #[test]
    fn the_chain_shares_the_turn_and_the_head_ends_on_the_target() {
        assert_eq!(shares(0), vec![1.0]);
        assert_eq!(shares(1), vec![NECK_SHARE, 1.0]);
        assert_eq!(shares(2), vec![NECK_SHARE / 2.0, NECK_SHARE, 1.0]);
        // A head the animation holds a little left and down, a target up to the right.
        let (cur, target) = ((-0.1f32, -0.05f32), (0.9f32, 0.3f32));
        let sh = shares(2);
        let turns = chain_turns(cur, target, 1.0, &sh);
        let front = look_quat(cur.0, cur.1) * Vec3::Y;
        let (y, p) = yaw_pitch(turns[2] * front);
        assert!((y - target.0).abs() < 1e-5 && (p - target.1).abs() < 1e-5, "the head is on the target: {y} {p}");
        let (yn, _) = yaw_pitch(turns[1] * front);
        assert!((yn - (cur.0 + (target.0 - cur.0) * NECK_SHARE)).abs() < 1e-5, "the neck took its share: {yn}");
        // At no weight nothing turns.
        for q in chain_turns(cur, target, 0.0, &sh) {
            assert!(q.angle_between(Quat::IDENTITY) < 1e-5);
        }
        // Half way in, half the turn.
        let (y, _) = yaw_pitch(chain_turns(cur, target, 0.5, &sh)[2] * front);
        assert!((y - 0.4).abs() < 1e-5, "{y}");
    }

    #[test]
    fn bones_written_down_the_chain_end_where_they_should() {
        // A neck and a head with arbitrary animated poses under an arbitrary spine.
        let spine = Quat::from_euler(EulerRot::XYZ, 0.3, -0.2, 0.5);
        let neck_local = Quat::from_euler(EulerRot::XYZ, -0.1, 0.4, 0.2);
        let head_local = Quat::from_euler(EulerRot::XYZ, 0.2, 0.1, -0.3);
        let (neck, head) = (spine * neck_local, spine * neck_local * head_local);
        let turn_neck = look_quat(0.3, 0.1);
        let turn_head = look_quat(0.8, 0.2);
        let new_neck_local = local_turn(neck_local, spine, Quat::IDENTITY, turn_neck);
        let new_head_local = local_turn(head_local, neck, turn_neck, turn_head);
        // In the actor's space each bone is its animated pose turned by its own turn.
        let got_neck = spine * new_neck_local;
        let got_head = got_neck * new_head_local;
        for v in [Vec3::X, Vec3::Y, Vec3::Z] {
            assert!(close(got_neck * v, turn_neck * neck * v));
            assert!(close(got_head * v, turn_head * head * v));
        }
        // No turn leaves the animation's pose.
        assert!(local_turn(head_local, neck, Quat::IDENTITY, Quat::IDENTITY).angle_between(head_local) < 1e-5);
    }

    #[test]
    fn a_bone_nothing_posed_again_keeps_its_remembered_animation_pose() {
        let (anim, wrote) = (Quat::from_rotation_x(0.2), Quat::from_rotation_z(0.7));
        // Posed again by the animation since: its new rotation is the animation's.
        let posed = Quat::from_rotation_x(0.25);
        assert_eq!(animated_rotation(posed, Some((anim, wrote))), posed);
        // Still what was written: the turn is not applied on top of itself.
        assert_eq!(animated_rotation(wrote, Some((anim, wrote))), anim);
        assert_eq!(animated_rotation(posed, None), posed);
    }

    #[test]
    fn a_lying_actor_turns_nothing() {
        // On its back: the chest's forward points at the ceiling, its up along the bed.
        let back = Quat::from_rotation_x(FRAC_PI_2);
        // On its side, a little curled.
        let side = Quat::from_rotation_y(FRAC_PI_2) * Quat::from_rotation_x(-0.3);
        for frame in [back, side] {
            assert!(chest_tilt(frame) > LYING_TILT, "{}", chest_tilt(frame).to_degrees());
            // In furniture (a bed) or not (on the ground): lying down either way.
            assert_eq!(posture(frame, true), Posture::Lying);
            assert_eq!(posture(frame, false), Posture::Lying);
        }
        // The conversation is open but the head is not turning: from none it stays none,
        // and a head head tracking had on the player (weight 1) eases back to its rest.
        let mut w = 0.0;
        for _ in 0..60 {
            w = next_weight(w, false, 1.0 / 60.0, false);
            assert_eq!(w, 0.0);
        }
        let mut w = 1.0;
        let mut frames = 0;
        while w > 0.0 {
            w = next_weight(w, false, 1.0 / 60.0, false);
            frames += 1;
        }
        assert!((frames as f32 / 60.0 - HEAD_OUT_SECONDS).abs() < 0.05, "{frames}");
        // With the picture frozen: at rest at once.
        assert_eq!(next_weight(1.0, false, 0.0, true), 0.0);
        // At no weight the chain is left as the animation has it, whatever the target.
        for q in chain_turns((0.3, -0.4), (1.2, 0.5), smooth(w), &shares(2)) {
            assert!(q.angle_between(Quat::IDENTITY) < 1e-5);
        }
    }

    #[test]
    fn a_seated_head_turns_within_its_chest() {
        let limit = SEATED_YAW_LIMIT.min(HEAD_YAW_LIMIT);
        assert!(limit < HEAD_YAW_LIMIT, "seated turns less than standing");
        // Upright on a chair: seated, not lying.
        assert_eq!(posture(Quat::IDENTITY, true), Posture::Seated);
        // Leaning back in it, or hunched over a table: still seated.
        for lean in [-40f32, 25.0] {
            assert_eq!(posture(Quat::from_rotation_x(lean.to_radians()), true), Posture::Seated, "{lean}");
        }
        // The chest turned 30° to the right of the seat, the player 80° right of the seat at
        // the head's height: 50° right of the chest, so the head stops 45° right of the
        // chest (75° of the seat), not at the standing 60°.
        let frame = Quat::from_rotation_z(-30f32.to_radians());
        let to_eye = look_quat(80f32.to_radians(), 0.0) * Vec3::Y;
        let want = yaw_pitch(frame.inverse() * to_eye);
        let target = limited_seated(want, limit, yaw_pitch(frame * Vec3::Y).1);
        assert!((target.0 - limit).abs() < 1e-5 && target.1.abs() < 1e-5, "{target:?}");
        // Turned in the chest's frame and given back in the actor's, the head ends there.
        let cur = (0.0, 0.0);
        let turns: Vec<Quat> = chain_turns(cur, target, 1.0, &shares(2)).into_iter().map(|t| frame * t * frame.inverse()).collect();
        let head = *turns.last().unwrap() * frame * look_quat(cur.0, cur.1);
        let (yaw, pitch) = yaw_pitch(head * Vec3::Y);
        assert!((yaw.to_degrees() - 75.0).abs() < 1e-3 && pitch.abs() < 1e-4, "{} {}", yaw.to_degrees(), pitch.to_degrees());
        assert!(wrap(yaw - torso_yaw(frame)) <= limit + 1e-5);
        assert!(!upside_down(head * Vec3::Z));
        // Hunched 20° forward over a table, a standing player's eyes 35° above the level in
        // front: 55° up against the chest. The head lifts to 20° above the level (40°
        // against the chest), not merely 20° against the chest (the level: the table).
        let lean = -20f32.to_radians();
        let frame = Quat::from_rotation_x(lean);
        let want = yaw_pitch(frame.inverse() * (look_quat(0.0, 35f32.to_radians()) * Vec3::Y));
        assert!((want.1.to_degrees() - 55.0).abs() < 1e-3, "{want:?}");
        let target = limited_seated(want, limit, yaw_pitch(frame * Vec3::Y).1);
        let (_, level) = yaw_pitch(frame * look_quat(target.0, target.1) * Vec3::Y);
        assert!((level - SEATED_PITCH_LIMIT).abs() < 1e-4, "{}", level.to_degrees());
        // And no further down than 20° under the level either; never past a neck's bend.
        let below = limited_seated((0.0, -1.5), limit, 0.0);
        assert_eq!(below.1, -SEATED_PITCH_LIMIT);
        assert!(limited_seated((0.0, 1.5), limit, -1.4).1 <= NECK_UP_MAX);
    }

    #[test]
    fn a_standing_head_keeps_the_data_limits() {
        // Standing actors keep the game's data (#6134): 60° to a side
        // (`DefaultBodyPartData`), at most 80° if the data asks more, 30° up and down.
        let deg = |a: f32| (a.to_degrees() * 1000.0).round() / 1000.0;
        assert_eq!((deg(HEAD_YAW_LIMIT), deg(HEAD_YAW_LIMIT_MAX), deg(HEAD_PITCH_LIMIT)), (60.0, 80.0, 30.0));
        // Upright, or bent over its work, not in furniture: standing.
        assert_eq!(posture(Quat::IDENTITY, false), Posture::Standing);
        assert_eq!(posture(Quat::from_rotation_x(-50f32.to_radians()), false), Posture::Standing);
        // Measured from the chest, the pitch from the level, as before.
        let torso = 20f32.to_radians();
        let (yaw, pitch) = limited_from((2.0, 1.0), torso, HEAD_YAW_LIMIT);
        assert!((yaw - (torso + HEAD_YAW_LIMIT)).abs() < 1e-6 && pitch == HEAD_PITCH_LIMIT);
        // Turning in and out takes its times.
        let mut w = 0.0;
        let mut frames = 0;
        while w < 1.0 {
            w = next_weight(w, true, 1.0 / 60.0, false);
            frames += 1;
        }
        assert!((frames as f32 / 60.0 - HEAD_IN_SECONDS).abs() < 0.05, "{frames}");
        assert_eq!(next_weight(0.0, true, 0.0, true), 1.0);
    }

    #[test]
    fn the_face_is_the_same_point_turned_or_not() {
        // A head bone in a skeleton whose bind pose has the head's own axes turned (as NIF
        // heads are), drawn under an actor placed and turned in the world.
        let bind = Quat::from_euler(EulerRot::XYZ, 0.4, -1.2, 0.3);
        let (forward, up) = (bind.inverse() * Vec3::Y, bind.inverse() * Vec3::Z);
        let root = Affine3A::from_scale_rotation_translation(Vec3::splat(1.0), Quat::from_rotation_z(0.8), Vec3::new(100.0, -40.0, 7.0));
        // The animation holds the head in its bind pose, nodded 0.2 down.
        let head_rot = Quat::from_rotation_x(-0.2) * bind;
        let head_at = Vec3::new(0.0, 2.0, 120.0);
        let head = Affine3A::from_rotation_translation(head_rot, head_at);
        // As the bone is drawn (the turning off, no head rig: its whole transform) and as the
        // turning path builds it (the head's position and rotation, a turn of none): the
        // same point.
        let drawn = face_point(root * head, Some((forward, up)));
        let turned = face_point(root * Affine3A::from_rotation_translation(head_rot, head_at), Some((forward, up)));
        assert!(close(drawn, turned), "{drawn} {turned}");
        // Forward and up of the face as the actor holds it, not of the bone's own axes.
        let expect = root.transform_point3(head_at + Quat::from_rotation_x(-0.2) * Vec3::new(0.0, FACE_FORWARD, FACE_UP));
        assert!(close(drawn, expect), "{drawn} {expect}");
        // A creature or a robot: the bone itself.
        assert!(close(face_point(root * head, None), root.transform_point3(head_at)));
    }

    #[test]
    fn a_body_turns_on_the_spot_only_when_it_faces_far_from_the_player() {
        let start = Quat::from_rotation_z(-1.0); // heading 1 rad
        assert!(BodyTurn::plan(start, 20f32.to_radians()).is_none(), "the head alone reaches");
        let mut b = BodyTurn::plan(start, 150f32.to_radians()).expect("turns");
        assert!((b.seconds - 1.0).abs() < 1e-5, "150° at 150°/s");
        assert!((BodyTurn::plan(start, -40f32.to_radians()).unwrap().seconds - BODY_TURN_MIN_SECONDS).abs() < 1e-6);
        assert!((BodyTurn::plan(start, 3.5).unwrap().total - wrap(3.5)).abs() < 1e-6, "the short way round");
        // Clockwise: `Locomotion::turn` is negative (right), the heading grows, eased.
        let mut rates = Vec::new();
        let mut rot = start;
        while !b.done() {
            let (r, rate) = b.step(0.05, false);
            rot = r;
            rates.push(rate);
        }
        assert!(rates.iter().all(|r| *r <= 1e-6));
        assert!(rates[0].abs() < rates[rates.len() / 2].abs() / 3.0, "it starts gently: {rates:?}");
        let f = rot * Vec3::Y;
        assert!((wrap(f.x.atan2(f.y) - (1.0 + 150f32.to_radians()))).abs() < 1e-4, "it ends facing the player");
        // A frozen picture gets the end at once, with no turn clip.
        let mut b = BodyTurn::plan(start, -2.0).unwrap();
        let (r, rate) = b.step(0.0, true);
        assert!(b.done() && rate == 0.0);
        let f = r * Vec3::Y;
        assert!((wrap(f.x.atan2(f.y) - (1.0 - 2.0))).abs() < 1e-4);
        // Under the pause menu (no time passes) it holds.
        let mut b = BodyTurn::plan(start, -2.0).unwrap();
        b.step(0.3, false);
        let before = b.turned();
        b.step(0.0, false);
        assert_eq!(b.turned(), before);
    }
}
