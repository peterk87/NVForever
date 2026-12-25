//! Several KF clips at once on one actor skeleton, combined bone by bone by track
//! priority (docs/spec-notes/animation.md §9.4). Used for an actor under direct control
//! (the player): an idle under everything, movement clips over it, a weapon stance over
//! the arms, draw and holster clips over all of them.
//!
//! Rule [hypothesis: nif.xml names the blend interpolator's fields "High Priority",
//! "Next High Priority", "High Weights Sum" and "Next High Weights Sum", which reads as
//! priority-first blending; the details are not documented]: for each bone, the tracks of
//! the playing clips are taken from the highest priority down. Tracks of equal priority
//! share by their clips' weights, whatever those add up to: a weight says how a clip
//! shares a bone with the others at its priority, not how much of the bone the priority
//! takes. How much it takes is the clips' fade (their ease, 0 to 1): a priority group
//! takes its clips' eases added up, at most what is still free (starting at 1); lower
//! groups get what is left and the bind pose fills any rest. So a clip that is alone at
//! its priority on a bone has all of that bone once faded in, even at a small weight
//! [observed: the rifles' `aimup` and `aimdown` clips have no arm tracks, so the arms
//! must stay with `aim` while its weight drops; animation.md §9.6]. Clips fade in and out
//! by their ease, so a change of clip at the same priority cross-fades.
//!
//! The actor's root node is its placement and is never posed; the clips' accumulation
//! root is held at the identity: its motion is the actor's movement, which the
//! character controller provides (actors.md §7.2 for idles).
//!
//! No allocation per frame once the clips are bound: bindings are made when a clip
//! starts, and the per-frame work reuses the animator's buffers.

use crate::actor::{clip_target, PreparedSkeleton};
use crate::anim_play::{cycle_time, Clip};
use bevy::math::Affine3A;
use bevy::prelude::*;
use std::cmp::Reverse;
use std::sync::Arc;

/// Fade-out time and fade-in time for clips without a `Blend` key, seconds
/// [engineering choice].
pub const DEFAULT_FADE: f32 = 0.2;

type EmitterSelection = ((i32, i32), (bool, Option<f32>));

/// How a layer's time runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// By the clip's own cycle type, at `rate`.
    Loop,
    /// Once from the start, holding the last pose.
    Once,
    /// On the animator's shared phase (movement clips of different lengths stay in step).
    Synced,
}

/// Additive pose configuration for a layer (`SetAnimAdditive`, docs/design/knvse-anim.md):
/// delta transforms relative to `reference` sampled at `ref_time` (or each bone's rest/bind
/// pose when `reference` is `None`) are added on top of the blended base pose
/// [documented: GECK wiki SetAnimAdditive; design].
#[derive(Debug, Clone)]
pub struct AdditivePose {
    pub reference: Option<Arc<Clip>>,
    pub ref_time: f32,
}

/// One clip playing on the skeleton.
#[derive(Debug, Clone)]
pub struct Layer {
    pub clip: Arc<Clip>,
    /// Script sequence priority, above the KF's per-bone priority. Normal body
    /// layers use zero; a higher sequence tier wins before comparing bone tracks.
    pub sequence_priority: i32,
    /// Explicit deactivation easing; ordinary body clips keep DEFAULT_FADE.
    pub fade_out: f32,
    /// When true (script-requested kNVSE sequences), `weight` also scales how much of a
    /// bone this priority group claims over lower tiers so `SetAnimWeight` blends a solo
    /// sequence against underlying clips (0.0 yields 100% to lower layers) [design].
    pub weight_as_blend: bool,
    /// Optional additive pose applied on top of the non-additive blend (`SetAnimAdditive`).
    pub additive: Option<AdditivePose>,
    /// The caller's name for the role the clip plays (two roles may play one clip).
    pub tag: u32,
    pub mode: Mode,
    /// (node, track index, priority) for every track that drives a node: a skeleton node,
    /// or an extra node counted on from the skeleton's last ([`Animator::set_extra`]).
    bound: Vec<(u16, u16, i32)>,
    /// Clip time since the clip's start (Loop and Once): seconds × rate × frequency.
    pub time: f32,
    /// The clip's share among the tracks of its priority on a bone; follows `target`
    /// while the layer is asked for and stays as it was while the layer fades out.
    pub weight: f32,
    pub target: f32,
    /// The fade, 0 to 1: how much of a bone the layer's priority takes from those below.
    pub ease: f32,
    /// Seconds to fade in (ease 0 to 1); fading out takes [`Self::fade_out`].
    pub fade_in: f32,
    /// The fade is taken through [`settle`] instead of straight ([`Self::shown_ease`]): the
    /// first-person arms' clips with movement inertia (nvforever `player_body.rs`).
    pub smooth: bool,
    /// Playback speed multiplier (Loop and Once).
    pub rate: f32,
    seen: bool,
    /// Not asked for at the last [`Animator::end`]: fading out.
    leaving: bool,
    /// Each bound track's rotation as the last [`Animator::pose`] blended it (on its side of
    /// the sphere), so the next frame's stays on the same side: kept continuous, a clip's
    /// rotation never flips sign against the others it is blended with.
    aligned: Vec<Option<Vec4>>,
}

/// How sharp [`settle`]'s start is: the curve is a critically damped spring's step
/// response over `SETTLE_SHARPNESS` of its time constants.
const SETTLE_SHARPNESS: f32 = 6.0;

/// The settling curve of 0–1 [design: the owner's seventh playtest, 2026-11-14: "we
/// should not have any linear curves - everything should be a smooth spring with a slow
/// finish"]: the step response of a critically damped spring, scaled to arrive at 1. It
/// leaves 0 without a jolt, is quick early (over half the way in the first third of the
/// time) and very slow at the end (the last quarter of the time covers a twentieth). It
/// arrives at rest: the spring's last bit of speed (about a tenth of the average) is taken
/// out over the end by `x²(x − 1)`, which leaves the start and the middle as they were and
/// keeps the curve rising; a fade or a move that stopped at the spring's own end lost that
/// speed in one frame, a visible stop (the trace `movement-inertia-trace-weapons`: the
/// 10mm pistol's hold coming in at the draw's end, 9 units/s to 1 in a frame) [design: the
/// owner, 2026-11-15, "pistol drawing animation is not smooth at all", "make the aiming
/// down sights animation smoother at the end - same time length"].
pub fn settle(x: f32) -> f32 {
    let k = SETTLE_SHARPNESS;
    let x = x.clamp(0.0, 1.0);
    let norm = 1.0 - (1.0 + k) * (-k).exp();
    let spring = (1.0 - (1.0 + k * x) * (-k * x).exp()) / norm;
    let end_speed = k * k * (-k).exp() / norm;
    spring - end_speed * x * x * (x - 1.0)
}

/// [`settle`] at `x` with its first and second derivatives (its speed and its pull).
pub fn settle_slopes(x: f32) -> (f32, f32, f32) {
    let k = SETTLE_SHARPNESS;
    let x = x.clamp(0.0, 1.0);
    let norm = 1.0 - (1.0 + k) * (-k).exp();
    let end_speed = k * k * (-k).exp() / norm;
    let e = (-k * x).exp();
    let speed = k * k * x * e / norm - end_speed * (3.0 * x * x - 2.0 * x);
    let pull = k * k * e * (1.0 - k * x) / norm - end_speed * (6.0 * x - 2.0);
    (settle(x), speed, pull)
}

/// The `x` at which [`settle`] is `y` (by halving; `settle` only rises).
pub fn settle_inv(y: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if settle(mid) < y {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

impl Layer {
    fn advance_fade(&mut self, dt: f32) {
        if self.leaving {
            let down = if self.fade_out <= 0.0 { 1.0 } else { dt / self.fade_out };
            self.ease = (self.ease - down).max(0.0);
        } else {
            let up = if self.fade_in <= 0.0 { f32::INFINITY } else { dt / self.fade_in };
            self.ease = (self.ease + up).min(1.0);
            self.weight = if self.target > self.weight { (self.weight + up).min(self.target) } else { (self.weight - dt / DEFAULT_FADE).max(self.target) };
        }
    }

    /// The fade as the blend takes it: straight, or ([`Self::smooth`]) through [`settle`]:
    /// coming in it follows the curve; going out it follows the curve's mirror, so two
    /// layers of a priority crossing over the same time share the bones by the curve
    /// itself, quick at first and slow at the end.
    /// Fading out (no longer wanted).
    pub fn is_leaving(&self) -> bool {
        self.leaving
    }

    pub fn shown_ease(&self) -> f32 {
        match (self.smooth, self.leaving) {
            (false, _) => self.ease,
            (true, false) => settle(self.ease),
            (true, true) => 1.0 - settle(1.0 - self.ease),
        }
    }

    /// Take the fade straight again (no longer [`Self::smooth`]), keeping the shown fade
    /// where it is: a layer that stays (an idle, a weapon's hold) after the settling curve
    /// is switched off fades the clips' own way from then on, with no step.
    pub fn straighten(&mut self) {
        if self.smooth {
            self.ease = self.shown_ease();
            self.smooth = false;
        }
    }

    /// Start to leave or to come back (`leaving`), keeping a smooth layer's shown fade
    /// where it is: the coming-in and going-out curves differ, so the fade's place on
    /// the other curve is found.
    fn set_leaving(&mut self, leaving: bool) {
        if self.smooth && leaving != self.leaving {
            let shown = self.shown_ease();
            self.ease = if leaving { 1.0 - settle_inv(1.0 - shown) } else { settle_inv(shown) };
        }
        self.leaving = leaving;
    }

    /// The time within the clip the layer samples, given the animator's phase.
    pub fn sample_time(&self, phase: f32) -> f32 {
        let c = &self.clip;
        match self.mode {
            Mode::Synced => c.start + phase.rem_euclid(1.0) * c.length(),
            Mode::Once => cycle_time(c.start + self.time, c.start, c.stop, 2),
            Mode::Loop => cycle_time(c.start + self.time, c.start, c.stop, c.cycle_type),
        }
    }

    /// Whole cycles a looping Loop layer has played, for the tracks whose rotation adds
    /// up from cycle to cycle (`TransformTrack::rotation_after`, docs/spec-notes/animation.md
    /// §9.12); 0 for every other layer.
    pub fn cycles(&self) -> i64 {
        let c = &self.clip;
        let len = c.length();
        match self.mode {
            // From the same wrap `sample_time` makes, so the count and the time sampled
            // agree at the loop (a quotient rounded on its own can count a cycle early).
            Mode::Loop if c.cycle_type == 0 && len > 0.0 && self.time.is_finite() => {
                let within = cycle_time(c.start + self.time, c.start, c.stop, 0) - c.start;
                ((self.time - within) / len).round() as i64
            }
            _ => 0,
        }
    }

    /// Whether a Once layer has reached the clip's end.
    pub fn finished(&self) -> bool {
        self.time >= self.clip.length()
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct LayerMix {
    weight: f32,
    ease: f32,
    time: f32,
    cycles: i64,
}

#[derive(Debug, Clone, Copy)]
struct Contribution {
    bone: u16,
    priority: (i32, i32),
    /// The layer's weight × ease: its share within its priority group.
    weight: f32,
    ease: f32,
    layer: u16,
    track: u16,
    /// Its place in the layer's `bound` (and `aligned`).
    slot: u16,
}

/// A node outside the skeleton that clips drive by name: a part of the weapon model
/// the actor holds (`##Slide`, `##Clip`; docs/spec-notes/animation.md §9.8).
#[derive(Debug, Clone)]
pub struct ExtraNode {
    pub name: String,
    pub entity: Entity,
    /// Its transform in the model: what it takes where no clip drives it.
    pub bind: Transform,
}

/// Layered clips on a spawned actor's skeleton ([`crate::actor::spawn_actor`]).
#[derive(Component)]
pub struct Animator {
    pub skel: Arc<PreparedSkeleton>,
    /// The skeleton's node entities (`nodes[0]` is the actor's root).
    pub nodes: Vec<Entity>,
    pub layers: Vec<Layer>,
    /// Shared phase (0–1) of the [`Mode::Synced`] layers.
    pub phase: f32,
    /// The pose of the last [`Animator::pose`]: local transforms in NIF space, the
    /// skeleton's nodes first, then the extra nodes.
    pub locals: Vec<Transform>,
    /// Nodes outside the skeleton ([`Self::set_extra`]).
    extra: Vec<ExtraNode>,
    /// Runtime nodes outside the skeleton and weapon model (`InsertNode` / `AttachModel`,
    /// [`Self::set_runtime_extra`]): only written when a playing clip drives them (plus
    /// one reset to `bind` when a clip stops driving them), so script-driven nodes such
    /// as B42 True Leaning's `^LeanCam` are never overwritten by bind poses [design].
    runtime_extra: Vec<ExtraNode>,
    runtime_prev_driven: Vec<bool>,
    runtime_write: Vec<bool>,
    /// Nodes held at the identity (the accumulation root).
    held: Vec<usize>,
    /// Nodes with a rest pose of their own in place of the bind pose ([`Self::set_rest`]).
    rest: Vec<(usize, Transform)>,
    /// The clip whose end gives the extra nodes their rest poses ([`Self::set_extra_rest`]).
    extra_rest: Option<Arc<Clip>>,
    scratch: Vec<Contribution>,
    /// One entry per layer for this pose. Noncontributors have zero ease.
    mix: Vec<LayerMix>,
    /// The last sort's layer and slot numbers fit in Contribution.
    order_valid: bool,
    /// Loop seams smoothed ([`Self::smooth_seams`]); `None`: the pose as the clips give it.
    seams: Option<Seams>,
    /// A looped clip, or the synced phase, wrapped round in the last [`Self::advance`].
    wrapped: bool,
    /// The pose jumps at the next [`Self::advance`] for another reason ([`Self::smooth_jump`]).
    jumped: bool,
    /// The last [`Self::advance`]'s seam was such a jump (`wrapped` is set too).
    jump_seam: bool,
    /// The last [`Self::advance`]'s seconds.
    last_dt: f32,
    /// The last [`Self::pose`] eased across a loop's seam or a jump (for a motion trace).
    pub seamed: bool,
    /// Each node's rotation in the last [`Self::pose`], the side of the sphere this frame's
    /// rotations are blended on (`pose`).
    last_rotations: Vec<Quat>,
}

/// Inertialization of loop seams [design: the owner's sixth playtest, 2026-11-14: "the
/// idle gun holding animation does not look smooth, small hitching in it"; the trace showed
/// the first-person hand's motion turning back in one frame each time the idle clip looped
/// (its last keys do not run on into its first): Daniel Holden's inertialization,
/// theorangeduck.com]. When a loop wraps, the pose carries on from where it was going for
/// that frame; the difference to the clips' pose (an offset, and its rate) then dies away on
/// a critically damped spring, so the seam's jump and its turn of direction become one
/// smooth curve. Translation and rotation; scale is the clips'.
#[derive(Debug, Clone, Default)]
struct Seams {
    omega: f32,
    /// The pose shown last frame and its rates (translation, rotation as scaled axis per s).
    shown: Vec<Transform>,
    vel_t: Vec<Vec3>,
    vel_r: Vec<Vec3>,
    /// The clips' pose last frame.
    raw: Vec<Transform>,
    /// The offsets dying away (translation, rotation as scaled axis) and their rates.
    off_t: Vec<(Vec3, Vec3)>,
    off_r: Vec<(Vec3, Vec3)>,
    /// An offset was set at a wrap last frame; its rate is set this frame, once the clips'
    /// rate after the seam is known.
    pending: bool,
    active: bool,
    /// The pending seam is a jump ([`Animator::smooth_jump`]), not a loop's wrap.
    jump: bool,
}

/// `dt` seconds of a critically damped spring at rest `0` (value, rate), exact.
fn decay(v: Vec3, r: Vec3, omega: f32, dt: f32) -> (Vec3, Vec3) {
    let b = r + omega * v;
    let k = (-omega * dt).exp();
    ((v + b * dt) * k, (b - omega * (v + b * dt)) * k)
}

/// How much of each node's offset is left `t` seconds after a jump: one curve for every
/// node, a critically damped spring at `omega` let go from rest, `(1 + ωt)·e^(−ωt)`.
///
/// At a jump ([`Animator::smooth_jump`]) the offsets take no rate: the pose eases from where
/// it was onto the new clip as one blend of the two, every node by the same share, as a
/// cross-fade does. Nodes that hang from each other then keep their places on each other:
/// the hands stay on the gun. Each offset keeping a part of its own rate (until
/// 2026-11-19: only as far as it took the offset back towards zero) gave each node its own
/// curve, and the arms and the `Weapon` node eased apart: down the sights, a lever or bolt
/// worked between quick shots took the right hand 16.7 units off the Cowboy Repeater's
/// grip against the clip's own 10.5, and the left hand 4.7 units off the fore-end against
/// 0.6 (the smoke trace `sights-fire-hands-rapid`, its `rgrip`/`lgrip` columns, against
/// `sights-fire-hands-rapid-original`) [observed: the owner's video, 2026-11-19, "Right
/// hand flies off the handle while firing"]. Keeping the whole rate was worse still: a
/// clip that starts with a sharp move (`2hrattack5is.kf`) handed its speed to an offset
/// of almost nothing and the spring flung the arm out and back (the left hand left the
/// Trail Carbine at each shot, the trace `movement-inertia-trace-lever-sights`).
#[cfg(test)]
fn jump_share(t: f32, omega: f32) -> f32 {
    (1.0 + omega * t) * (-omega * t).exp()
}

/// The rotation taking `b` to `a`, as a scaled axis (the shorter way).
fn rot_diff(a: Quat, b: Quat) -> Vec3 {
    let mut d = a * b.inverse();
    if d.w < 0.0 {
        d = -d;
    }
    d.to_scaled_axis()
}

impl Seams {
    /// Take the clips' pose `raw` after `dt` seconds (`wrapped`: a loop wrapped round in
    /// them) and give the pose to show in its place.
    // The loops walk the node index through several arrays of the same length at once.
    #[allow(clippy::needless_range_loop)]
    fn smooth(&mut self, raw: &mut [Transform], wrapped: bool, jump: bool, dt: f32) {
        let n = raw.len();
        if self.shown.len() != n {
            // The first pose, or the skeleton changed: start from the clips'.
            *self = Seams { omega: self.omega, shown: raw.to_vec(), vel_t: vec![Vec3::ZERO; n], vel_r: vec![Vec3::ZERO; n], raw: raw.to_vec(), off_t: vec![(Vec3::ZERO, Vec3::ZERO); n], off_r: vec![(Vec3::ZERO, Vec3::ZERO); n], ..Seams::default() };
            return;
        }
        if dt <= 0.0 {
            raw.copy_from_slice(&self.shown);
            return;
        }
        if wrapped {
            // Carry on from where the pose was going; the clips' pose jumped: offset it.
            for i in 0..n {
                let s = self.shown[i];
                let t = s.translation + self.vel_t[i] * dt;
                let q = (Quat::from_scaled_axis(self.vel_r[i] * dt) * s.rotation).normalize();
                self.off_t[i] = (t - raw[i].translation, Vec3::ZERO);
                self.off_r[i] = (rot_diff(q, raw[i].rotation), Vec3::ZERO);
            }
            (self.pending, self.active, self.jump) = (true, true, jump);
        } else if self.active {
            for i in 0..n {
                if self.pending {
                    // The offsets' rates: the pose's own rate less the clips' after the seam.
                    let rt = (raw[i].translation - self.raw[i].translation) / dt;
                    let rr = rot_diff(raw[i].rotation, self.raw[i].rotation) / dt;
                    self.off_t[i].1 = self.vel_t[i] - rt;
                    self.off_r[i].1 = self.vel_r[i] - rr;
                    // A jump (a clip started again): the clip's own motion from its start
                    // shows whole; every offset dies away on the one curve (`jump_share`).
                    if self.jump {
                        self.off_t[i].1 = Vec3::ZERO;
                        self.off_r[i].1 = Vec3::ZERO;
                    }
                }
                self.off_t[i] = decay(self.off_t[i].0, self.off_t[i].1, self.omega, dt);
                self.off_r[i] = decay(self.off_r[i].0, self.off_r[i].1, self.omega, dt);
            }
            self.pending = false;
        }
        let clips = raw.to_vec();
        if self.active {
            let mut most = 0.0f32;
            for i in 0..n {
                raw[i].translation += self.off_t[i].0;
                raw[i].rotation = (Quat::from_scaled_axis(self.off_r[i].0) * raw[i].rotation).normalize();
                most = most.max(self.off_t[i].0.length()).max(self.off_r[i].0.length() * 10.0);
            }
            if !self.pending && most < 1e-5 {
                self.active = false;
            }
        }
        for i in 0..n {
            self.vel_t[i] = (raw[i].translation - self.shown[i].translation) / dt;
            self.vel_r[i] = rot_diff(raw[i].rotation, self.shown[i].rotation) / dt;
        }
        self.shown.copy_from_slice(raw);
        self.raw = clips;
    }
}

/// Where `clip` leaves the node named `name` at its end (`bind` fills what the track
/// leaves out); `None` when the clip has no transform track for it.
pub fn track_end(clip: &Clip, name: &str, bind: Transform) -> Option<Transform> {
    let (_, t) = clip.tracks.iter().find(|(n, _)| n == name)?;
    let time = clip.stop;
    Some(Transform {
        translation: t.translation.sample(time).map_or(bind.translation, Vec3::from_array),
        rotation: t.rotation_at(time).map_or(bind.rotation, |[w, x, y, z]| Quat::from_xyzw(x, y, z, w).normalize()),
        scale: Vec3::splat(t.scale.sample(time).map_or(bind.scale.x, |[s]| s)),
    })
}

impl Animator {
    /// An animator on a spawned skeleton; `accum_root` (normally `Bip01`) is held at the
    /// identity.
    pub fn new(skel: Arc<PreparedSkeleton>, nodes: Vec<Entity>, accum_root: Option<&str>) -> Animator {
        let held = accum_root.and_then(|r| clip_target(&skel, r)).into_iter().collect();
        let locals = skel.locals.clone();
        Animator { skel, nodes, layers: Vec::new(), phase: 0.0, locals, extra: Vec::new(), runtime_extra: Vec::new(), runtime_prev_driven: Vec::new(), runtime_write: Vec::new(), held, rest: Vec::new(), extra_rest: None, scratch: Vec::new(), mix: Vec::new(), order_valid: false, seams: None, wrapped: false, jumped: false, jump_seam: false, last_dt: 0.0, seamed: false, last_rotations: Vec::new() }
    }

    /// Smooth the seams of looping clips: at a wrap the pose carries on and eases onto the
    /// clips' over about `seconds` (95%); `None` leaves the pose as the clips give it.
    pub fn smooth_seams(&mut self, seconds: Option<f32>) {
        match (seconds, self.seams.as_mut()) {
            (Some(s), Some(seams)) => seams.omega = 4.743_864_6 / s.max(1e-3),
            (Some(s), None) => self.seams = Some(Seams { omega: 4.743_864_6 / s.max(1e-3), ..Seams::default() }),
            (None, _) => self.seams = None,
        }
    }

    /// The pose jumps at the next [`Self::advance`] (a clip started again from its start, a
    /// fire clip at each shot): with [`Self::smooth_seams`] on it eases across the jump as
    /// across a loop's seam, the new clip's own motion on top; otherwise nothing.
    pub fn smooth_jump(&mut self) {
        self.jumped = self.seams.is_some();
    }

    /// Replace the nodes outside the skeleton that clips drive by name (none: an empty
    /// list). A name the skeleton has stays the skeleton's; a track drives every extra
    /// node of its name (the 9mm pistol's model has two nodes `##nmClip`, the first
    /// empty and the second holding the magazine; animation.md §9.8). The clips playing
    /// are bound again, so a weapon that arrives half way through a clip moves with it.
    pub fn set_extra(&mut self, extra: Vec<ExtraNode>) {
        self.extra = extra;
        // The last pose's extra nodes, and their rest poses, were the old list's.
        let n = self.skel.locals.len();
        self.locals.truncate(n);
        self.rest.retain(|(i, _)| *i < n);
        self.extra_rest = None;
        for i in 0..self.layers.len() {
            let bound = self.bind(&self.layers[i].clip);
            self.layers[i].bound = bound;
        }
    }

    /// Replace runtime-inserted and script-attached nodes (`InsertNode` / `AttachModel`,
    /// e.g. B42 Inject's `B42AttachPointL`, `##Needle_B42`, `##Stim_B42`) that clips may
    /// drive by name without disturbing weapon `extra` nodes or script-posed nodes that
    /// no clip drives. No-op when the entity/name list is unchanged [design].
    pub fn set_runtime_extra(&mut self, runtime: Vec<ExtraNode>) {
        if self.runtime_extra.len() == runtime.len()
            && self.runtime_extra.iter().zip(&runtime).all(|(a, b)| a.entity == b.entity && a.name == b.name)
        {
            return;
        }
        let mut prev_driven = vec![false; runtime.len()];
        for (k, node) in runtime.iter().enumerate() {
            if let Some(old) = self.runtime_extra.iter().position(|o| o.entity == node.entity) {
                prev_driven[k] = self.runtime_prev_driven.get(old).copied().unwrap_or(false);
            }
        }
        self.runtime_extra = runtime;
        self.runtime_prev_driven = prev_driven;
        self.runtime_write = vec![false; self.runtime_extra.len()];
        let keep = self.skel.locals.len() + self.extra.len();
        self.locals.truncate(keep);
        for i in 0..self.layers.len() {
            let bound = self.bind(&self.layers[i].clip);
            self.layers[i].bound = bound;
        }
    }

    /// The current runtime extra nodes bound to this animator.
    pub fn runtime_extra(&self) -> &[ExtraNode] {
        &self.runtime_extra
    }

    /// Go on from where `old` is, for a model rebuilt in its place (another outfit, a new
    /// look): its clips with their times, weights and fades, its phase, and its last pose
    /// on the nodes of the same name. Without this the new model's clips fade in from
    /// nothing and the bind pose (a T-pose) shows for their first fifth of a second
    /// [owner 2026-10-17]. The clips are bound to this animator's nodes by name, so a
    /// different skeleton takes what it shares.
    pub fn continue_from(&mut self, old: &Animator) {
        self.phase = old.phase;
        self.layers = old.layers.clone();
        for i in 0..self.layers.len() {
            let bound = self.bind(&self.layers[i].clip);
            self.layers[i].bound = bound;
        }
        for (name, &i) in &self.skel.by_name {
            if let (Some(&j), Some(l)) = (old.skel.by_name.get(name), self.locals.get_mut(i)) {
                if let Some(&t) = old.locals.get(j) {
                    *l = t;
                }
            }
        }
    }

    /// The nodes a track named `name` drives: its skeleton node (not the root), else
    /// every weapon extra node or runtime-attached/inserted node of that name.
    fn targets(&self, name: &str) -> Vec<usize> {
        if self.skel.by_name.contains_key(name) {
            return clip_target(&self.skel, name).into_iter().collect();
        }
        let n = self.skel.locals.len();
        let mut out: Vec<usize> = self.extra.iter().enumerate().filter(|(_, x)| x.name == name).map(|(k, _)| n + k).collect();
        let r_base = n + self.extra.len();
        let mut exact = false;
        for (k, x) in self.runtime_extra.iter().enumerate() {
            if x.name == name {
                out.push(r_base + k);
                exact = true;
            }
        }
        if !exact {
            for (k, x) in self.runtime_extra.iter().enumerate() {
                if x.name.eq_ignore_ascii_case(name) {
                    out.push(r_base + k);
                }
            }
        }
        out
    }

    /// `clip`'s tracks bound to nodes: (node, track index, priority).
    fn bind(&self, clip: &Clip) -> Vec<(u16, u16, i32)> {
        clip.tracks
            .iter()
            .zip(&clip.priorities)
            .enumerate()
            .flat_map(|(ti, ((name, _), &p))| self.targets(name).into_iter().filter(|b| !self.held.contains(b)).map(move |b| (b as u16, ti as u16, p)))
            .collect()
    }

    /// The names of the extra nodes `clip` has a transform track for, a name once for
    /// each node of it (for reports).
    pub fn extra_driven<'a>(&'a self, clip: &Clip) -> Vec<&'a str> {
        let n = self.skel.locals.len();
        let e_len = self.extra.len();
        let mut nodes: Vec<usize> = clip.tracks.iter().flat_map(|(name, _)| self.targets(name)).filter_map(|i| i.checked_sub(n)).collect();
        nodes.sort_unstable();
        nodes.dedup();
        let mut out: Vec<&str> = nodes
            .into_iter()
            .filter_map(|k| {
                if k < e_len {
                    self.extra.get(k).map(|x| x.name.as_str())
                } else {
                    self.runtime_extra.get(k - e_len).map(|x| x.name.as_str())
                }
            })
            .collect();
        out.sort_unstable();
        out
    }

    /// Give `node` a rest pose in place of its bind pose (`None`: the bind pose again):
    /// what it takes where no clip drives it, and what fills the part of it that the
    /// clips leave free.
    pub fn set_rest(&mut self, node: usize, pose: Option<Transform>) {
        self.rest.retain(|(n, _)| *n != node);
        if let Some(p) = pose {
            self.rest.push((node, p));
        }
    }

    /// The rest pose [`Self::set_rest`] gave `node` (`None`: its bind pose).
    pub fn rest_pose(&self, node: usize) -> Option<Transform> {
        self.rest.iter().find(|(n, _)| *n == node).map(|(_, p)| *p)
    }

    /// Give the extra nodes (the weapon's parts) that `clip` drives the pose it leaves
    /// them in at its end as their rest pose, the others their place in their model
    /// (`None`: every extra node its place). For the draw clip while the weapon is in the
    /// hand: the 9mm pistol's draw clip cocks the hammer, which its aim clip does not
    /// key, and its attack and reload clips leave it cocked [observed: animation.md
    /// §9.8; hypothesis: the game leaves a part where the last clip put it, as §9.7
    /// reads the `Weapon` node]. Cheap to call every frame with the same clip.
    pub fn set_extra_rest(&mut self, clip: Option<&Arc<Clip>>) {
        if match (&self.extra_rest, clip) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        } {
            return;
        }
        let n = self.skel.locals.len();
        self.rest.retain(|(i, _)| *i < n);
        if let Some(c) = clip {
            for (k, x) in self.extra.iter().enumerate() {
                if let Some(p) = track_end(c, &x.name, x.bind) {
                    self.rest.push((n + k, p));
                }
            }
        }
        self.extra_rest = clip.cloned();
    }

    /// The rest pose of the extra node at `k` ([`Self::set_extra_rest`]): where it is
    /// when no clip drives it.
    pub fn extra_rest(&self, k: usize) -> Option<Transform> {
        let i = self.skel.locals.len() + k;
        self.rest.iter().find(|(n, _)| *n == i).map(|(_, p)| *p).or_else(|| self.extra.get(k).map(|x| x.bind))
    }

    /// Start of a frame's requests: every layer not asked for again by [`Self::end`] fades
    /// out.
    pub fn begin(&mut self) {
        for l in &mut self.layers {
            l.seen = false;
        }
    }

    /// Keep `clip` playing in role `tag` at `weight` (starting it, faded in, if it is not
    /// playing in that role). A weight of 0 keeps the clip on the bones it has alone at
    /// its priority. Returns the layer's index.
    pub fn want(&mut self, clip: &Arc<Clip>, tag: u32, weight: f32, mode: Mode, fade_in: f32) -> usize {
        if let Some(i) = self.find(clip, tag) {
            let l = &mut self.layers[i];
            (l.target, l.seen, l.mode, l.fade_in) = (weight, true, mode, fade_in);
            return i;
        }
        self.push(clip, tag, weight, mode, fade_in)
    }

    /// Play `clip` in role `tag` from its start, replacing any layer of that role.
    pub fn restart(&mut self, clip: &Arc<Clip>, tag: u32, weight: f32, mode: Mode, fade_in: f32) -> usize {
        self.layers.retain(|l| l.tag != tag);
        self.push(clip, tag, weight, mode, fade_in)
    }

    /// Raise the priority of layer `i`'s tracks by `by`: a clip played over another whose
    /// tracks share its priority (an emote over the standing idle) takes the bones it drives
    /// instead of sharing them.
    pub fn lift(&mut self, i: usize, by: i32) {
        if let Some(l) = self.layers.get_mut(i) {
            for b in &mut l.bound {
                b.2 += by;
            }
        }
    }

    /// Drop every layer of role `tag` at once (no fade).
    pub fn cut(&mut self, tag: u32) {
        self.layers.retain(|l| l.tag != tag);
    }

    fn find(&self, clip: &Arc<Clip>, tag: u32) -> Option<usize> {
        self.layers.iter().position(|l| l.tag == tag && Arc::ptr_eq(&l.clip, clip))
    }

    fn push(&mut self, clip: &Arc<Clip>, tag: u32, weight: f32, mode: Mode, fade_in: f32) -> usize {
        let bound = self.bind(clip);
        let ease = if fade_in <= 0.0 { 1.0 } else { 0.0 };
        self.layers.push(Layer {
            clip: clip.clone(),
            sequence_priority: 0,
            fade_out: DEFAULT_FADE,
            weight_as_blend: false,
            additive: None,
            tag,
            mode,
            bound,
            time: 0.0,
            weight,
            target: weight,
            ease,
            fade_in,
            smooth: false,
            rate: 1.0,
            seen: true,
            leaving: false,
            aligned: Vec::new(),
        });
        self.layers.len() - 1
    }

    /// End of a frame's requests (see [`Self::begin`]): the layers not asked for fade out
    /// from here on, keeping their weights.
    pub fn end(&mut self) {
        for l in &mut self.layers {
            l.set_leaving(!l.seen);
        }
    }

    /// The layer playing `clip` in role `tag`.
    pub fn layer(&self, clip: &Arc<Clip>, tag: u32) -> Option<&Layer> {
        self.find(clip, tag).map(|i| &self.layers[i])
    }

    /// Whether the playing clips show or hide the node named `name` (a part of a weapon
    /// model, animation.md §9.7): the visibility track of the highest priority among
    /// them, the latest started of equals; `None` when no playing clip has one for it.
    pub fn visible(&self, name: &str) -> Option<bool> {
        let mut best: Option<((i32, i32), bool)> = None;
        for l in self.layers.iter().filter(|l| l.ease > 0.0) {
            for (n, priority, track) in &l.clip.visibility {
                if n != name {
                    continue;
                }
                if let Some(v) = track.at(l.sample_time(self.phase)) {
                    let priority = (l.sequence_priority, *priority);
                    if best.is_none_or(|(p, _)| priority >= p) {
                        best = Some((priority, v));
                    }
                }
            }
        }
        best.map(|(_, v)| v)
    }

    /// What the playing clips say of the particle system named `system` (a weapon
    /// model's, the dynamite's fuse sparks): whether its emitter is on and its birth rate
    /// where keyed, from the emitter track of the highest priority among them, the latest
    /// started of equals; `None` when no playing clip has one for it.
    pub fn emitter(&self, system: &str) -> Option<(bool, Option<f32>)> {
        let mut best: Option<EmitterSelection> = None;
        for l in self.layers.iter().filter(|l| l.ease > 0.0) {
            for e in l.clip.emitters.iter().filter(|e| e.system == system && (e.rate.is_some() || e.active.is_some())) {
                let priority = (l.sequence_priority, e.priority);
                if best.is_none_or(|(p, _)| priority >= p) {
                    best = Some((priority, e.at(l.sample_time(self.phase))));
                }
            }
        }
        best.map(|(_, v)| v)
    }

    /// Where the last [`Self::pose`] put the extra node at `k` in the list given to
    /// [`Self::set_extra`] (its local transform); `None` before the first pose with it.
    pub fn extra_local(&self, k: usize) -> Option<Transform> {
        self.locals.get(self.skel.locals.len() + k).copied()
    }

    /// The extra nodes the last [`Self::pose`] left away from their place in their
    /// model, with how far: units moved and degrees turned (for reports).
    pub fn extra_moved(&self) -> impl Iterator<Item = (&str, f32, f32)> {
        let n = self.skel.locals.len();
        self.extra.iter().zip(self.locals.iter().skip(n)).filter(|(x, l)| x.bind != **l).map(|(x, l)| {
            (x.name.as_str(), x.bind.translation.distance(l.translation), x.bind.rotation.angle_between(l.rotation).to_degrees())
        })
    }

    /// Advance fades, weights and times by `dt` seconds; synced layers move their shared
    /// phase at `sync_rate` times their own speed (weighted by their shares). Layers
    /// faded out are dropped.
    pub fn advance(&mut self, dt: f32, sync_rate: f32) {
        let (mut len_sum, mut w_sum) = (0.0, 0.0);
        self.last_dt = dt;
        self.wrapped = std::mem::take(&mut self.jumped);
        self.jump_seam = self.wrapped;
        for l in &mut self.layers {
            // A shown looping clip about to wrap round (for `smooth_seams`).
            let len = l.clip.length();
            if matches!(l.mode, Mode::Loop) && l.ease > 0.0 && len > 0.0 && l.clip.cycle_type == 0 {
                let next = l.time + dt * l.rate * l.clip.frequency;
                self.wrapped |= (next / len).floor() != (l.time / len).floor();
            }
            l.advance_fade(dt);
            match l.mode {
                Mode::Synced => {
                    let w = l.weight * l.ease;
                    len_sum += w * l.clip.length() / l.clip.frequency;
                    w_sum += w;
                }
                _ => l.time += dt * l.rate * l.clip.frequency,
            }
        }
        self.layers.retain(|l| l.ease > 0.0 || !l.leaving);
        if w_sum > 1e-6 && len_sum > 1e-6 {
            let next = self.phase + dt * sync_rate * w_sum / len_sum;
            self.wrapped |= next >= 1.0;
            self.phase = next.rem_euclid(1.0);
        }
    }

    /// Advance the selected layers' blends and the final pose's smoothing clock,
    /// without moving clip time or the locomotion phase. A menu can animate a
    /// first-person script pose while the world stays held (pipboy.md §2).
    pub fn advance_pose_blends(&mut self, dt: f32, select: impl Fn(&Layer) -> bool) {
        if !dt.is_finite() || dt <= 0.0 { return; }
        self.last_dt += dt;
        for layer in &mut self.layers {
            if select(layer) { layer.advance_fade(dt); }
        }
        self.layers.retain(|layer| layer.ease > 0.0 || !layer.leaving);
    }

    /// Advance only the final pose's seam-smoothing clock by `dt` seconds, without
    /// ticking clip time, layer fades or the locomotion phase. Used when a device
    /// animation (such as the Pip-Boy raise/lower clip on menu real time) drives its
    /// layer directly while the virtual world clock is held [design: pipboy.md §2].
    pub fn advance_seam_clock(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0.0 {
            self.last_dt += dt;
        }
    }

    /// Blend the layers into [`Self::locals`].
    pub fn pose(&mut self) {
        self.blend_layers();
        self.seamed = self.wrapped && self.seams.is_some();
        if let Some(s) = self.seams.as_mut() {
            s.smooth(&mut self.locals, self.wrapped, self.jump_seam, self.last_dt);
            // A pose asked for again without time passing is not a second seam.
            (self.wrapped, self.jump_seam) = (false, false);
        }
    }

    /// Blend the layers into [`Self::locals`] without running seam smoothing or
    /// updating rotation-alignment history. Used for temporary hidden poses (such as
    /// Pip-Boy warm-up) so they neither freeze on `last_dt == 0` nor disturb the
    /// live animator's smoothing history [design: pipboy.md §2].
    pub fn pose_unsmoothed(&mut self) {
        let saved_rotations = self.last_rotations.clone();
        let saved_prev = self.runtime_prev_driven.clone();
        let saved_write = self.runtime_write.clone();
        self.blend_layers();
        self.last_rotations = saved_rotations;
        self.runtime_prev_driven = saved_prev;
        self.runtime_write = saved_write;
    }

    // Reusing the unstable sort also needs the same order BEFORE sorting
    // (layer, then binding slot) so equal priorities are blended identically.
    // The previous sort has distinct (layer, slot) pairs. Matching each one
    // and the total count proves the same set of inputs, including ties.
    fn refresh_contributions(&mut self, count: usize) {
        let addressable = self.layers.len() <= u16::MAX as usize && count <= u16::MAX as usize;
        let cached = self.order_valid && addressable && self.scratch.len() == count;
        self.order_valid = addressable;
        if cached && self.scratch.iter_mut().all(|c| {
            let layer = c.layer as usize;
            let Some(l) = self.layers.get(layer) else { return false };
            let m = self.mix[layer];
            if m.ease <= 0.0 || l.sequence_priority != c.priority.0 || l.bound.get(c.slot as usize) != Some(&(c.bone, c.track, c.priority.1)) {
                return false;
            }
            c.weight = m.weight;
            c.ease = m.ease;
            true
        }) {
            return;
        }
        // Rebuild all entries on any mismatch, including partially refreshed ones.
        self.scratch.clear();
        for (li, (l, m)) in self.layers.iter().zip(&self.mix).enumerate() {
            if m.ease <= 0.0 {
                continue;
            }
            for (slot, &(bone, track, priority)) in l.bound.iter().enumerate() {
                self.scratch.push(Contribution { bone, priority: (l.sequence_priority, priority), weight: m.weight, ease: m.ease, layer: li as u16, track, slot: slot as u16 });
            }
        }
        self.scratch.sort_unstable_by_key(|c| (c.bone, Reverse(c.priority)));
    }

    fn blend_layers(&mut self) {
        let phase = self.phase;
        let mut count = 0;
        self.mix.clear();
        self.mix.extend(self.layers.iter().map(|l| LayerMix {
            time: l.sample_time(phase), cycles: l.cycles(), ..LayerMix::default()
        }));
        for (l, m) in self.layers.iter_mut().zip(&mut self.mix) {
            if l.ease <= 0.0 {
                l.aligned.clear();
                continue;
            }
            l.aligned.resize(l.bound.len(), None);
            let ease = l.shown_ease();
            // A fade that shows as nothing adds nothing. A leaving smooth layer's last frame
            // (its fade a hair over 0, the settling curve rounding it to none) alone in its
            // priority group shared 0 ÷ 0 below, and the bones it drives took their bind pose
            // for that frame: the left arm flung out for one frame of the grenade's put-away
            // [observed: the trace `movement-inertia-trace-weapons`, 2026-11-16].
            if ease <= 0.0 || ease.is_nan() {
                continue;
            }
            if l.additive.is_some() {
                continue;
            }
            let take_ease = if l.weight_as_blend { ease * l.weight.clamp(0.0, 1.0) } else { ease };
            if take_ease <= 0.0 || !take_ease.is_finite() {
                continue;
            }
            m.weight = l.weight * ease;
            m.ease = take_ease;
            count += l.bound.len();
        }
        self.refresh_contributions(count);
        let skel = &self.skel;
        // Each clip's rotation of a bone is blended on the side of the sphere it was on last
        // frame (`Layer::aligned`); one just come in, on the side of the bone's last pose.
        // Taken by the first clip's side each frame, two clips whose rotations of a bone
        // passed half a turn apart while they crossed over flipped the blend to the other way
        // round in one frame (the straight razor's put-away over the idle: the upper arm, a
        // jump of the hand of 34 units) [observed: the trace `movement-inertia-trace-weapons`,
        // 2026-11-15].
        self.last_rotations.clear();
        self.last_rotations.extend(self.locals.iter().map(|l| l.rotation));
        // Bones without tracks: the bind pose, or their own rest pose; held nodes: the
        // identity; extra nodes: their place in their model.
        self.locals.clone_from(&skel.locals);
        self.locals.extend(self.extra.iter().map(|x| x.bind));
        let runtime_base = self.locals.len();
        self.locals.extend(self.runtime_extra.iter().map(|x| x.bind));
        self.runtime_write.resize(self.runtime_extra.len(), false);
        self.runtime_write.fill(false);
        for &h in &self.held {
            self.locals[h] = Transform::IDENTITY;
        }
        for &(n, pose) in &self.rest {
            self.locals[n] = pose;
        }
        let mut i = 0;
        while i < self.scratch.len() {
            let bone = self.scratch[i].bone as usize;
            if bone >= runtime_base {
                self.runtime_write[bone - runtime_base] = true;
            }
            // The bone's rest pose (set above).
            let bind = self.locals[bone];
            let (mut t, mut q, mut s) = (Vec3::ZERO, Vec4::ZERO, 0.0f32);
            let first: Option<Vec4> = self.last_rotations.get(bone).map(|r| Vec4::from(*r));
            let mut free = 1.0f32;
            while i < self.scratch.len() && self.scratch[i].bone as usize == bone {
                // One priority group.
                let p = self.scratch[i].priority;
                let g0 = i;
                let (mut sum, mut ease) = (0.0, 0.0);
                while i < self.scratch.len() && self.scratch[i].bone as usize == bone && self.scratch[i].priority == p {
                    sum += self.scratch[i].weight;
                    ease += self.scratch[i].ease;
                    i += 1;
                }
                if free <= 1e-6 {
                    continue;
                }
                let take = ease.min(free);
                free -= take;
                for c in &self.scratch[g0..i] {
                    // Clips all at weight 0 share by their fades.
                    let f = if sum > 1e-6 { c.weight / sum * take } else { c.ease / ease * take };
                    let l = &self.layers[c.layer as usize];
                    let track = &l.clip.tracks[c.track as usize].1;
                    let LayerMix { time, cycles, .. } = self.mix[c.layer as usize];
                    t += f * track.translation.sample(time).map_or(bind.translation, Vec3::from_array);
                    let r = track.rotation_after(time, cycles).map_or(bind.rotation, |[w, x, y, z]| Quat::from_xyzw(x, y, z, w));
                    let mut v = Vec4::from(r);
                    let reference = l.aligned.get(c.slot as usize).copied().flatten().or(first).unwrap_or(v);
                    if v.dot(reference) < 0.0 {
                        v = -v;
                    }
                    q += f * v;
                    s += f * track.scale.sample(time).map_or(bind.scale.x, |[x]| x);
                    if let Some(a) = self.layers[c.layer as usize].aligned.get_mut(c.slot as usize) {
                        *a = Some(v);
                    }
                }
            }
            if free > 1e-6 {
                t += free * bind.translation;
                let mut v = Vec4::from(bind.rotation);
                if first.is_some_and(|r| v.dot(r) < 0.0) {
                    v = -v;
                }
                q += free * v;
                s += free * bind.scale.x;
            }
            let rotation = if q.length_squared() > 1e-12 { Quat::from_vec4(q).normalize() } else { bind.rotation };
            let posed = Transform { translation: t, rotation, scale: Vec3::splat(s) };
            // Finite samples far enough apart can still overflow the sum: the rest pose then.
            if posed.translation.is_finite() && posed.rotation.is_finite() && posed.scale.is_finite() {
                self.locals[bone] = posed;
            }
        }
        // Apply additive layers (`SetAnimAdditive`) on top of the non-additive blend
        // [documented: GECK wiki SetAnimAdditive; design].
        let n_skel = self.skel.locals.len();
        for l in &self.layers {
            let Some(add) = &l.additive else { continue };
            if l.ease <= 0.0 {
                continue;
            }
            let eff = (l.weight * l.shown_ease()).clamp(0.0, 1.0);
            if eff <= 0.0 || !eff.is_finite() {
                continue;
            }
            let time = l.sample_time(phase);
            let cycles = l.cycles();
            let ref_time = add.reference.as_ref().map(|rc| cycle_time(add.ref_time, rc.start, rc.stop, rc.cycle_type));
            for &(bone, track_idx, _) in &l.bound {
                let bone = bone as usize;
                let bind = self
                    .rest
                    .iter()
                    .find(|(n, _)| *n == bone)
                    .map(|(_, p)| *p)
                    .unwrap_or_else(|| {
                        if self.held.contains(&bone) {
                            Transform::IDENTITY
                        } else if bone < n_skel {
                            self.skel.locals[bone]
                        } else if bone < runtime_base {
                            self.extra.get(bone - n_skel).map_or(Transform::IDENTITY, |x| x.bind)
                        } else {
                            self.runtime_extra.get(bone - runtime_base).map_or(Transform::IDENTITY, |x| x.bind)
                        }
                    });
                if bone >= runtime_base {
                    self.runtime_write[bone - runtime_base] = true;
                }
                let (track_name, track) = &l.clip.tracks[track_idx as usize];
                let (ref_t, ref_r, ref_s) = match (&add.reference, ref_time) {
                    (Some(rc), Some(rt)) => match rc.tracks.iter().find(|(n, _)| n == track_name) {
                        Some((_, rtrack)) => (
                            rtrack.translation.sample(rt).map_or(bind.translation, Vec3::from_array),
                            rtrack.rotation_at(rt).map_or(bind.rotation, |[w, x, y, z]| Quat::from_xyzw(x, y, z, w).normalize()),
                            rtrack.scale.sample(rt).map_or(bind.scale.x, |[x]| x),
                        ),
                        None => (bind.translation, bind.rotation, bind.scale.x),
                    },
                    _ => (bind.translation, bind.rotation, bind.scale.x),
                };
                let sample_t = track.translation.sample(time).map_or(ref_t, Vec3::from_array);
                let sample_r = track.rotation_after(time, cycles).map_or(ref_r, |[w, x, y, z]| Quat::from_xyzw(x, y, z, w).normalize());
                let sample_s = track.scale.sample(time).map_or(ref_s, |[x]| x);
                let dt = sample_t - ref_t;
                let mut dr = sample_r * ref_r.inverse();
                if dr.w < 0.0 {
                    dr = -dr;
                }
                let dr = dr.normalize();
                let ds = if ref_s.abs() > 1e-6 { sample_s / ref_s } else { 1.0 };
                let cur = self.locals[bone];
                let posed = Transform {
                    translation: cur.translation + dt * eff,
                    rotation: (Quat::IDENTITY.slerp(dr, eff) * cur.rotation).normalize(),
                    scale: cur.scale * Vec3::splat(1.0 + (ds - 1.0) * eff),
                };
                if posed.translation.is_finite() && posed.rotation.is_finite() && posed.scale.is_finite() {
                    self.locals[bone] = posed;
                }
            }
        }
        self.runtime_prev_driven.resize(self.runtime_extra.len(), false);
        for k in 0..self.runtime_extra.len() {
            let active = self.runtime_write[k];
            let prev = self.runtime_prev_driven[k];
            self.runtime_write[k] = active || prev;
            self.runtime_prev_driven[k] = active;
        }
    }

    /// Node `i`'s local transform from the layers `pick` accepts alone, at their times,
    /// shared by weight × fade whatever their priorities (what those clips would give the
    /// node by themselves); `None` when none of them has a track for it.
    pub fn local_from(&self, i: usize, pick: impl Fn(&Layer) -> bool) -> Option<Transform> {
        let bind = self.skel.locals.get(i).copied()?;
        let (mut t, mut q, mut s, mut sum) = (Vec3::ZERO, Vec4::ZERO, 0.0f32, 0.0f32);
        let mut first: Option<Vec4> = None;
        for l in self.layers.iter().filter(|l| l.ease > 0.0 && pick(l)) {
            let w = (l.weight * l.shown_ease()).max(1e-4);
            for &(_, track, _) in l.bound.iter().filter(|b| b.0 as usize == i) {
                let track = &l.clip.tracks[track as usize].1;
                let time = l.sample_time(self.phase);
                t += w * track.translation.sample(time).map_or(bind.translation, Vec3::from_array);
                let mut v = Vec4::from(track.rotation_after(time, l.cycles()).map_or(bind.rotation, |[w, x, y, z]| Quat::from_xyzw(x, y, z, w)));
                if v.dot(*first.get_or_insert(v)) < 0.0 {
                    v = -v;
                }
                q += w * v;
                s += w * track.scale.sample(time).map_or(bind.scale.x, |[x]| x);
                sum += w;
            }
        }
        (sum > 0.0 && q.length_squared() > 1e-12).then(|| Transform { translation: t / sum, rotation: Quat::from_vec4(q).normalize(), scale: Vec3::splat(s / sum) })
    }

    /// Write the pose to the skeleton's node entities (the root excluded), the weapon
    /// extra nodes, and any runtime extra nodes driven by a clip (plus one reset to bind
    /// when a clip stops driving them).
    pub fn apply(&self, transforms: &mut Query<&mut Transform>) {
        let n = self.skel.locals.len();
        let e_len = self.extra.len();
        let extra = self.extra.iter().map(|x| &x.entity).zip(self.locals.iter().skip(n).take(e_len));
        for (e, local) in self.nodes.iter().zip(&self.locals).skip(1).chain(extra) {
            if let Ok(mut tr) = transforms.get_mut(*e) {
                if *tr != *local {
                    *tr = *local;
                }
            }
        }
        for (k, (x, local)) in self.runtime_extra.iter().zip(self.locals.iter().skip(n + e_len)).enumerate() {
            if self.runtime_write.get(k).copied().unwrap_or(false) {
                if let Ok(mut tr) = transforms.get_mut(x.entity) {
                    if *tr != *local {
                        *tr = *local;
                    }
                }
            }
        }
    }

    /// Node `i`'s transform relative to the actor's root in the current pose (along the
    /// skeleton's own hierarchy).
    pub fn model_space(&self, i: usize) -> Affine3A {
        let mut m = Affine3A::IDENTITY;
        let mut cur = Some(i);
        let mut depth = 0;
        while let Some(n) = cur.filter(|&n| n > 0) {
            let l = self.locals[n];
            m = Affine3A::from_scale_rotation_translation(l.scale, l.rotation, l.translation) * m;
            cur = self.skel.parents[n];
            depth += 1;
            if depth > 256 {
                break;
            }
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnv_nif::anim::{Channel, TransformTrack};
    use bevy::platform::collections::HashMap;

    /// Root, Bip01 (accumulation root), Bone A, Bone B.
    fn skeleton() -> Arc<PreparedSkeleton> {
        let names = ["Scene Root", "Bip01", "A", "B"];
        let locals = vec![Transform::IDENTITY, Transform::from_xyz(0.0, 0.0, 60.0), Transform::from_xyz(1.0, 0.0, 0.0), Transform::from_xyz(0.0, 2.0, 0.0)];
        Arc::new(PreparedSkeleton {
            names: names.iter().map(|n| Some(n.to_string())).collect(),
            parents: vec![None, Some(0), Some(1), Some(2)],
            locals,
            bind_world: vec![Affine3A::IDENTITY; 4],
            by_name: names.iter().enumerate().map(|(i, n)| (n.to_string(), i)).collect::<HashMap<_, _>>(),
            ..Default::default()
        })
    }

    /// A clip moving each named node to a fixed translation, at a priority.
    fn clip(tracks: &[(&str, [f32; 3], i32)], len: f32) -> Arc<Clip> {
        Arc::new(Clip {
            name: "c".into(),
            start: 0.0,
            stop: len,
            frequency: 1.0,
            cycle_type: 0,
            tracks: tracks
                .iter()
                .map(|(n, t, _)| {
                    let tt = TransformTrack { translation: Channel::Static(Some(*t)), rotation: Channel::Static(None), euler: None, scale: Channel::Static(None), per_cycle: None };
                    (n.to_string(), Arc::new(tt))
                })
                .collect(),
            priorities: tracks.iter().map(|t| t.2).collect(),
            skipped: 0,
            accum_root: Some("Bip01".into()),
            text_keys: Vec::new(),
            visibility: Vec::new(),
            emitters: Vec::new(),
            materials: Vec::new(),
            free: Vec::new(),
            free_visibility: Vec::new(),
            lights: Vec::new(),
        })
    }

    fn animator() -> Animator {
        let nodes = (1..=4).map(|i| Entity::from_raw_u32(i).unwrap()).collect();
        Animator::new(skeleton(), nodes, Some("Bip01"))
    }

    #[test]
    fn higher_priority_wins_and_lower_fills_the_rest() {
        let mut a = animator();
        let base = clip(&[("A", [10.0, 0.0, 0.0], 10), ("B", [0.0, 10.0, 0.0], 10), ("Bip01", [5.0, 5.0, 5.0], 10)], 1.0);
        let top = clip(&[("A", [20.0, 0.0, 0.0], 30)], 1.0);
        a.want(&base, 0, 1.0, Mode::Loop, 0.0);
        a.want(&top, 1, 1.0, Mode::Loop, 0.0);
        a.pose();
        assert_eq!(a.locals[2].translation, Vec3::new(20.0, 0.0, 0.0), "the higher priority takes the bone");
        assert_eq!(a.locals[3].translation, Vec3::new(0.0, 10.0, 0.0), "bones it does not drive keep the base");
        assert_eq!(a.locals[1], Transform::IDENTITY, "the accumulation root is held");
        // Half faded in on top: the base fills the other half.
        a.layers[1].ease = 0.5;
        a.pose();
        assert!((a.locals[2].translation.x - 15.0).abs() < 1e-5);
        // Nothing on a bone at all: its bind pose.
        a.layers.clear();
        a.pose();
        assert_eq!(a.locals[2].translation, Vec3::new(1.0, 0.0, 0.0));
    }

    #[test]
    fn a_leaving_layer_shown_as_nothing_leaves_the_pose_to_the_others() {
        let mut a = animator();
        let base = clip(&[("A", [10.0, 0.0, 0.0], 10)], 1.0);
        let top = clip(&[("A", [20.0, 0.0, 0.0], 30)], 1.0);
        a.want(&base, 0, 1.0, Mode::Loop, 0.0);
        a.want(&top, 1, 1.0, Mode::Loop, 0.0);
        // Its fade a hair over nothing, on the way out along the settling curve: shown as 0.
        let l = &mut a.layers[1];
        l.smooth = true;
        l.set_leaving(true);
        l.ease = 1e-9;
        assert_eq!(l.shown_ease(), 0.0, "the fade shows as nothing");
        a.pose();
        assert_eq!(a.locals[2].translation, Vec3::new(10.0, 0.0, 0.0), "the base takes the bone, not its bind pose");
    }

    /// A clip turning node `name` about z by `angle` (radians), at a priority.
    fn turning(name: &str, angle: f32, priority: i32) -> Arc<Clip> {
        let c = clip(&[(name, [0.0; 3], priority)], 1.0);
        let mut c = Arc::into_inner(c).expect("a new clip");
        let q = Quat::from_rotation_z(angle);
        c.tracks[0].1 = Arc::new(TransformTrack { translation: Channel::Static(None), rotation: Channel::Static(Some([q.w, q.x, q.y, q.z])), euler: None, scale: Channel::Static(None), per_cycle: None });
        Arc::new(c)
    }

    #[test]
    fn two_clips_crossing_half_a_turn_apart_blend_without_a_flip() {
        // A holds the bone still; B turns it on from 120° to 240°, both at one priority: the
        // blend follows B's turn by its share and never flips round. B a new layer each frame (no history: the side of the bone's last pose), then one
        // layer whose clip turns on (its own last side), down to a quarter share.
        for (kept, share) in [(false, 1.0), (true, 1.0), (true, 0.27)] {
            let mut a = animator();
            a.want(&turning("A", 0.0, 10), 0, 1.0, Mode::Loop, 0.0);
            let mut last: Option<Quat> = None;
            for k in 0..=60 {
                let b = turning("A", (120.0 + 2.0 * k as f32).to_radians(), 10);
                if kept && k > 0 {
                    a.layers[1].clip = b;
                } else {
                    a.restart(&b, 1, 1.0, Mode::Loop, 0.0);
                }
                a.layers[1].weight = share;
                a.layers[0].weight = 1.0 - share * 0.5;
                a.pose();
                let now = a.locals[2].rotation;
                if let Some(l) = last {
                    assert!(l.angle_between(now).to_degrees() < 3.0, "kept {kept}, share {share}: the blend jumped {}° at {}°", l.angle_between(now).to_degrees(), 120 + 2 * k);
                }
                last = Some(now);
            }
        }
    }

    #[test]
    fn script_sequence_priority_is_independent_of_bone_priority_and_fades_out() {
        let mut a = animator();
        let base = clip(&[("A", [10.0,0.0,0.0], 200)],1.0);
        let overlay = clip(&[("A", [30.0,0.0,0.0], 1)],1.0);
        a.begin();
        a.want(&base,0,1.0,Mode::Loop,0.0);
        let slot = a.want(&overlay,1,1.0,Mode::Once,0.0);
        a.layers[slot].sequence_priority = 1;
        a.layers[slot].fade_out = 0.4;
        a.end();
        a.pose();
        assert_eq!(a.locals[2].translation.x,30.0,"sequence priority wins over the KF bone priority");
        a.begin();
        a.want(&base,0,1.0,Mode::Loop,0.0);
        a.end();
        a.advance(0.2,1.0);
        a.pose();
        assert!((a.locals[2].translation.x-20.0).abs()<1e-4,"the explicit 0.4-second fade is halfway out");
        a.advance(0.21,1.0);
        a.pose();
        assert_eq!(a.locals[2].translation.x,10.0);
    }

    #[test]
    fn admitted_pose_time_moves_a_smoothed_overlay_without_ticking_ordinary_layers() {
        use fnv_nif::anim::{Key, KeyKind, Keys};
        let mut a = animator();
        a.smooth_seams(Some(0.1));
        let base = clip(&[("A", [10.0, 0.0, 0.0], 200), ("B", [0.0, 10.0, 0.0], 200)], 1.0);
        let mut overlay = (*clip(&[("A", [30.0, 0.0, 0.0], 1)], 1.0)).clone();
        overlay.tracks[0].1 = Arc::new(TransformTrack {
            translation: Channel::Keys(Keys { kind: KeyKind::Linear, keys: [(0.0, 30.0), (1.0, 50.0)].into_iter().map(|(time, x)| Key { time, value: [x, 0.0, 0.0], forward: [0.0; 3], backward: [0.0; 3], tbc: [0.0; 3] }).collect() }),
            rotation: Channel::Static(None), euler: None, scale: Channel::Static(None), per_cycle: None,
        });
        let overlay = Arc::new(overlay);
        let base_slot = a.want(&base, 0, 1.0, Mode::Loop, 0.5);
        a.layers[base_slot].ease = 0.5;
        a.layers[base_slot].time = 0.125;
        a.pose();
        let ordinary_pose = a.locals[3];
        a.begin();
        a.want(&base, 0, 1.0, Mode::Loop, 0.5);
        let slot = a.want(&overlay, 1, 1.0, Mode::Once, 0.25);
        a.layers[slot].sequence_priority = 1;
        a.end();
        let phase = a.phase;
        a.advance(0.0, 1.0);
        a.advance_pose_blends(0.25, |layer| layer.tag == 1);
        a.pose();
        assert_eq!(a.locals[2].translation.x, 30.0, "the smoothed pose must accept the admitted menu sample");
        assert_eq!(a.locals[3], ordinary_pose, "the uncovered ordinary pose stays held");
        assert_eq!((a.layers[base_slot].ease, a.layers[base_slot].time), (0.5, 0.125));
        assert_eq!(a.layers[slot].time, 0.0, "selected blends do not advance sample time");
        assert_eq!(a.phase, phase, "locomotion phase stays held");
        a.layers[slot].time = 0.5;
        a.advance(0.0, 1.0);
        a.advance_pose_blends(0.0, |_| true);
        a.pose();
        assert_eq!(a.locals[2].translation.x, 30.0, "a frame without admitted time keeps its shown pose");
    }

    #[test]
    fn a_rebuilt_model_goes_on_in_the_old_ones_pose() {
        let idle = clip(&[("A", [10.0, 0.0, 0.0], 10), ("B", [0.0, 10.0, 0.0], 10)], 2.0);
        let mut old = animator();
        old.begin();
        old.want(&idle, 0, 1.0, Mode::Loop, DEFAULT_FADE);
        old.end();
        for _ in 0..10 {
            old.advance(0.05, 1.0);
        }
        old.pose();
        // A fresh animator asking for the same clip starts faded out: the bind pose shows.
        let mut fresh = animator();
        fresh.begin();
        fresh.want(&idle, 0, 1.0, Mode::Loop, DEFAULT_FADE);
        fresh.end();
        fresh.pose();
        assert_eq!(fresh.locals[2].translation, Vec3::new(1.0, 0.0, 0.0), "the bind pose (the T-pose)");
        // Going on from the old one: the same pose on its first frame, the clip at its time.
        let mut new = animator();
        new.continue_from(&old);
        assert_eq!(new.locals[2], old.locals[2]);
        new.begin();
        new.want(&idle, 0, 1.0, Mode::Loop, DEFAULT_FADE);
        new.end();
        new.pose();
        assert_eq!(new.locals[2].translation, Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(new.layers[0].time, old.layers[0].time);
    }

    #[test]
    fn a_clip_started_again_eases_across_its_jump_when_asked() {
        // A fire clip that kicks from 0 to 1 over its 0.2 seconds, started again from its
        // start every 0.15 seconds, as by rapid fire.
        let fire = |smooth: bool| {
            let mut a = animator();
            a.smooth_seams(smooth.then_some(0.1));
            use fnv_nif::anim::{Key, KeyKind, Keys};
            let key = |time: f32, x: f32| Key { time, value: [x, 0.0, 0.0], forward: [0.0; 3], backward: [0.0; 3], tbc: [0.0; 3] };
            let base = clip(&[("A", [0.0, 0.0, 0.0], 30)], 0.2);
            let kick = TransformTrack { translation: Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key(0.0, 0.0), key(0.2, 1.0)] }), rotation: Channel::Static(None), euler: None, scale: Channel::Static(None), per_cycle: None };
            let x = Arc::new(Clip { tracks: vec![("A".to_string(), Arc::new(kick))], ..(*base).clone() });
            let mut xs = Vec::new();
            for frame in 0..60 {
                if frame % 9 == 0 {
                    a.restart(&x, 70, 1.0, Mode::Once, 0.0);
                    a.smooth_jump();
                }
                a.advance(1.0 / 60.0, 1.0);
                a.pose();
                xs.push(a.locals[2].translation.x);
            }
            xs.windows(2).skip(1).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max)
        };
        assert!(fire(false) > 0.6, "each start snaps back: {}", fire(false));
        assert!(fire(true) < 0.15, "eased across: {}", fire(true));
    }

    #[test]
    fn a_clip_started_with_a_sharp_move_is_never_flung_past_it() {
        // A lever-action shot: from the held pose at 0 the clip kicks to 1 in 0.03 s and
        // comes back over the rest of its 0.3 s, started again from a still pose. Easing
        // across the start must not push the pose outside the clip's own way (the left
        // hand left the Trail Carbine at each shot, `toward_rest`).
        use fnv_nif::anim::{Key, KeyKind, Keys};
        let key = |time: f32, x: f32| Key { time, value: [x, 0.0, 0.0], forward: [0.0; 3], backward: [0.0; 3], tbc: [0.0; 3] };
        let base = clip(&[("A", [0.0, 0.0, 0.0], 30)], 0.3);
        let kick = TransformTrack { translation: Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key(0.0, 0.0), key(0.03, 1.0), key(0.3, 0.0)] }), rotation: Channel::Static(None), euler: None, scale: Channel::Static(None), per_cycle: None };
        let shot = Arc::new(Clip { tracks: vec![("A".to_string(), Arc::new(kick))], ..(*base).clone() });
        let mut a = animator();
        a.smooth_seams(Some(0.3));
        for _ in 0..30 {
            a.begin();
            a.want(&base, 0, 1.0, Mode::Loop, 0.0);
            a.end();
            a.advance(1.0 / 60.0, 1.0);
            a.pose();
        }
        let mut lowest = f32::MAX;
        for frame in 0..40 {
            a.begin();
            a.want(&base, 0, 1.0, Mode::Loop, 0.0);
            if frame == 0 {
                a.restart(&shot, 70, 1.0, Mode::Once, 0.0);
                a.smooth_jump();
            } else {
                a.want(&shot, 70, 1.0, Mode::Once, 0.0);
            }
            a.end();
            a.advance(1.0 / 60.0, 1.0);
            a.pose();
            lowest = lowest.min(a.locals[2].translation.x);
        }
        assert!(lowest > -0.02, "flung below the held pose to {lowest}");
    }

    #[test]
    fn a_jump_eases_every_node_by_the_same_share() {
        // Two nodes moving their own ways when the clips' pose jumps: A coming back towards
        // the new pose, B going away from it. Eased across the jump, both must be the same
        // share of the way onto the clips' pose at every frame, so nodes that hang from each
        // other (the arms and the gun in the hand) keep their places on each other.
        let omega = 10.0;
        let dt = 1.0 / 60.0;
        let at = |a: f32, b: f32| [Transform::from_xyz(a, 0.0, 0.0), Transform::from_xyz(b, 0.0, 0.0)];
        let mut s = Seams { omega, ..Seams::default() };
        let (mut a, mut b) = (1.3, -0.7);
        for _ in 0..10 {
            (a, b) = (a - 2.0 * dt, b - 1.0 * dt);
            s.smooth(&mut at(a, b), false, false, dt);
        }
        // The jump: the clips' pose goes to 0, then A moves on at +0.5/s and B stands still.
        let mut raw = at(0.0, 0.0);
        s.smooth(&mut raw, true, true, dt);
        let (a0, b0) = (raw[0].translation.x, raw[1].translation.x);
        assert!(a0 > 0.5 && b0 < -0.5, "offsets at the jump: {a0}, {b0}");
        for frame in 1..40 {
            let t = frame as f32 * dt;
            let clip_a = 0.5 * t;
            let mut raw = at(clip_a, 0.0);
            s.smooth(&mut raw, false, false, dt);
            let (share_a, share_b) = ((raw[0].translation.x - clip_a) / a0, raw[1].translation.x / b0);
            assert!((share_a - share_b).abs() < 1e-4, "frame {frame}: A {share_a} of its offset left, B {share_b}");
            // The shared curve of a spring let go from rest.
            let expected = jump_share(t, omega);
            assert!((share_a - expected).abs() < 1e-3, "frame {frame}: {share_a} against {expected}");
        }
    }

    #[test]
    fn a_smoothed_loop_seam_carries_on_and_eases_onto_the_clip() {
        // A loop that runs from 0 up to 1 over a second and starts again at 0: a jump and a
        // turn of direction at every wrap.
        let saw = |smooth: Option<f32>| {
            let mut a = animator();
            a.smooth_seams(smooth);
            use fnv_nif::anim::{Key, KeyKind, Keys};
            let key = |time: f32, x: f32| Key { time, value: [x, 0.0, 0.0], forward: [0.0; 3], backward: [0.0; 3], tbc: [0.0; 3] };
            let base = clip(&[("A", [0.0, 0.0, 0.0], 30)], 1.0);
            let ramp = TransformTrack { translation: Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key(0.0, 0.0), key(1.0, 1.0)] }), rotation: Channel::Static(None), euler: None, scale: Channel::Static(None), per_cycle: None };
            let x = Arc::new(Clip { tracks: vec![("A".to_string(), Arc::new(ramp))], ..(*base).clone() });
            let mut xs = Vec::new();
            for _ in 0..180 {
                a.begin();
                a.want(&x, 0, 1.0, Mode::Loop, 0.0);
                a.end();
                a.advance(1.0 / 60.0, 1.0);
                a.pose();
                xs.push(a.locals[2].translation.x);
            }
            xs
        };
        let raw = saw(None);
        let biggest_raw = raw.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(biggest_raw > 0.9, "the clip itself jumps back at the seam: {biggest_raw}");
        let smooth = saw(Some(0.25));
        let biggest = smooth.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(biggest < 0.1, "no jump when smoothed: {biggest}");
        // Half a second after each seam the pose is the clip's again.
        for (k, (s, r)) in smooth.iter().zip(&raw).enumerate() {
            if k % 60 >= 45 && k > 60 {
                assert!((s - r).abs() < 0.02, "frame {k}: {s} against {r}");
            }
        }
    }

    #[test]
    fn a_smooth_crossover_shares_the_bones_by_one_eased_curve() {
        let mut a = animator();
        let x = clip(&[("A", [0.0, 0.0, 0.0], 30)], 1.0);
        let y = clip(&[("A", [1.0, 0.0, 0.0], 30)], 1.0);
        a.begin();
        a.want(&x, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.advance(0.1, 1.0);
        // Cross over to y over 0.4 s, both smooth, the leaving one over the same time.
        a.begin();
        a.want(&y, 0, 1.0, Mode::Loop, 0.4);
        a.end();
        for l in &mut a.layers {
            (l.smooth, l.fade_out) = (true, 0.4);
        }
        let mut shares = Vec::new();
        for _ in 0..8 {
            a.advance(0.05, 1.0);
            a.pose();
            shares.push(a.locals[2].translation.x);
            a.begin();
            a.want(&y, 0, 1.0, Mode::Loop, 0.4);
            a.end();
        }
        // y's share follows the settling curve of the time: quick first, slow at the end.
        for (k, s) in shares.iter().enumerate() {
            let t = (k + 1) as f32 * 0.05 / 0.4;
            assert!((s - settle(t)).abs() < 1e-3, "{k}: {s} against {}", settle(t));
        }
        assert!(shares[2] > 0.6 && shares[5] > 0.95 && shares[5] < 1.0, "{shares:?}");
    }

    #[test]
    fn a_layer_straightened_mid_fade_keeps_its_place_and_fades_straight() {
        let mut a = animator();
        let x = clip(&[("A", [0.0, 0.0, 0.0], 30)], 1.0);
        // y over x: its fade is how much of the bone it takes.
        let y = clip(&[("A", [1.0, 0.0, 0.0], 40)], 1.0);
        a.begin();
        a.want(&x, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.begin();
        a.want(&x, 0, 1.0, Mode::Loop, 0.0);
        a.want(&y, 1, 1.0, Mode::Loop, 0.4);
        a.end();
        a.layers[1].smooth = true;
        a.advance(0.1, 1.0);
        a.pose();
        let before = a.locals[2].translation.x;
        assert!((before - settle(0.25)).abs() < 1e-4, "{before}");
        // The settling curve switched off part-way (Animation Smoothing off): no step.
        a.layers[1].straighten();
        assert!(!a.layers[1].smooth);
        a.pose();
        assert!((a.locals[2].translation.x - before).abs() < 1e-5, "{} against {before}", a.locals[2].translation.x);
        // From there straight at its own rate: 0.05 s of a 0.4 s fade is an eighth more.
        a.advance(0.05, 1.0);
        a.pose();
        assert!((a.locals[2].translation.x - (before + 0.125)).abs() < 1e-4, "{}", a.locals[2].translation.x);
        // A straight layer stays as it is.
        let ease = a.layers[0].ease;
        a.layers[0].straighten();
        assert_eq!(a.layers[0].ease, ease);
    }

    #[test]
    fn the_settling_curve_is_quick_first_and_slow_last_and_inverts() {
        assert_eq!(settle(0.0), 0.0);
        assert!((settle(1.0) - 1.0).abs() < 1e-6);
        assert!(settle(0.02) < 0.01, "no jolt at the start");
        assert!(settle(0.33) > 0.5 && 1.0 - settle(0.75) < 0.06);
        for y in [0.0, 0.1, 0.5, 0.9, 0.99, 1.0] {
            assert!((settle(settle_inv(y)) - y).abs() < 1e-4, "{y}");
        }
    }

    #[test]
    fn a_smooth_layer_turning_back_mid_fade_keeps_its_place() {
        let mut a = animator();
        let x = clip(&[("A", [0.0, 0.0, 0.0], 30)], 1.0);
        let y = clip(&[("A", [1.0, 0.0, 0.0], 30)], 1.0);
        a.begin();
        a.want(&x, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.advance(0.1, 1.0);
        let ask = |a: &mut Animator, c: &Arc<Clip>| {
            a.begin();
            a.want(c, 0, 1.0, Mode::Loop, 0.4);
            a.end();
            for l in &mut a.layers {
                (l.smooth, l.fade_out) = (true, 0.4);
            }
        };
        // Towards y for a while, then back to x: the pose carries on from where it is.
        ask(&mut a, &y);
        for _ in 0..4 {
            a.advance(0.05, 1.0);
            ask(&mut a, &y);
        }
        a.pose();
        let before = a.locals[2].translation.x;
        ask(&mut a, &x);
        a.advance(1e-4, 1.0);
        a.pose();
        let after = a.locals[2].translation.x;
        assert!(before > 0.5 && (after - before).abs() < 0.01, "{before} then {after}");
    }

    #[test]
    fn equal_priorities_share_by_weight_and_fade() {
        let mut a = animator();
        let x = clip(&[("A", [10.0, 0.0, 0.0], 30)], 1.0);
        let y = clip(&[("A", [0.0, 10.0, 0.0], 30)], 1.0);
        a.begin();
        a.want(&x, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.advance(0.1, 1.0);
        // Switch to y with a 0.2 s fade in; x fades out over DEFAULT_FADE.
        a.begin();
        a.want(&y, 0, 1.0, Mode::Loop, 0.2);
        a.end();
        a.advance(0.1, 1.0);
        a.pose();
        let t = a.locals[2].translation;
        assert!((t.x - 5.0).abs() < 1e-4 && (t.y - 5.0).abs() < 1e-4, "{t}");
        a.begin();
        a.want(&y, 0, 1.0, Mode::Loop, 0.2);
        a.end();
        a.advance(0.2, 1.0);
        assert_eq!(a.layers.len(), 1, "a faded-out layer is dropped");
        a.pose();
        assert_eq!(a.locals[2].translation, Vec3::new(0.0, 10.0, 0.0));
    }

    /// A rifle's aim: `level` has the spine (A) and the arms (B), `up` the spine only,
    /// both over an idle that has both bones.
    #[test]
    fn a_bone_one_clip_has_alone_stays_with_it_at_any_weight() {
        let mut a = animator();
        let idle = clip(&[("A", [1.0, 1.0, 1.0], 10), ("B", [2.0, 2.0, 2.0], 10)], 1.0);
        let level = clip(&[("A", [10.0, 0.0, 0.0], 30), ("B", [0.0, 10.0, 0.0], 35)], 1.0);
        let up = clip(&[("A", [30.0, 0.0, 0.0], 30)], 1.0);
        for (wl, wu) in [(1.0, 0.0), (0.75, 0.25), (0.25, 0.75), (0.0, 1.0)] {
            a.begin();
            a.want(&idle, 0, 1.0, Mode::Loop, 0.0);
            a.want(&level, 1, wl, Mode::Loop, 0.0);
            a.want(&up, 2, wu, Mode::Loop, 0.0);
            a.end();
            // Long enough for the weights to reach their targets.
            a.advance(1.0, 1.0);
            a.pose();
            assert!((a.locals[2].translation.x - (10.0 * wl + 30.0 * wu)).abs() < 1e-4, "the spine shares by weight at {wl}/{wu}: {}", a.locals[2].translation);
            assert_eq!(a.locals[3].translation, Vec3::new(0.0, 10.0, 0.0), "the arms stay with the level clip at {wl}/{wu}");
        }
        // Let go of both: they fade out together and the idle comes through on both bones.
        a.begin();
        a.want(&idle, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.advance(DEFAULT_FADE * 0.75, 1.0);
        a.pose();
        assert!((a.locals[3].translation - Vec3::new(1.5, 4.0, 1.5)).length() < 1e-4, "{}", a.locals[3].translation);
        a.advance(DEFAULT_FADE, 1.0);
        a.pose();
        assert_eq!(a.layers.len(), 1);
        assert_eq!((a.locals[2].translation, a.locals[3].translation), (Vec3::splat(1.0), Vec3::splat(2.0)));
    }

    #[test]
    fn a_weight_change_moves_the_share_without_a_jump() {
        let mut a = animator();
        let x = clip(&[("A", [10.0, 0.0, 0.0], 30)], 1.0);
        let y = clip(&[("A", [0.0, 10.0, 0.0], 30)], 1.0);
        let step = |a: &mut Animator, wx: f32, wy: Option<f32>, dt: f32| {
            a.begin();
            a.want(&x, 0, wx, Mode::Loop, DEFAULT_FADE);
            if let Some(wy) = wy {
                a.want(&y, 1, wy, Mode::Loop, DEFAULT_FADE);
            }
            a.end();
            a.advance(dt, 1.0);
            a.pose();
            a.locals[2].translation
        };
        assert_eq!(step(&mut a, 0.5, Some(0.5), 1.0), Vec3::new(5.0, 5.0, 0.0));
        // y is let go and x asked for in full: the next frame is still close to half and half.
        let t = step(&mut a, 1.0, None, 0.01);
        assert!((t.x - 5.0).abs() < 0.5 && (t.y - 5.0).abs() < 0.5, "{t}");
        let t = step(&mut a, 1.0, None, 1.0);
        assert_eq!(t, Vec3::new(10.0, 0.0, 0.0));
    }

    #[test]
    fn the_highest_priority_visibility_track_decides() {
        use fnv_nif::anim::BoolTrack;
        let with = |priority: i32, track: BoolTrack| {
            let mut c = (*clip(&[("A", [0.0; 3], 30)], 1.0)).clone();
            c.visibility = vec![("##Gun".to_string(), priority, track)];
            Arc::new(c)
        };
        let mut a = animator();
        assert_eq!(a.visible("##Gun"), None);
        // The holster clip hides the part; the draw clip, above it, shows it half way.
        let holster = with(0, BoolTrack { value: Some(false), keys: Vec::new() });
        let draw = with(55, BoolTrack { value: None, keys: vec![(0.0, false), (0.5, true)] });
        a.want(&holster, 0, 1.0, Mode::Once, 0.0);
        assert_eq!(a.visible("##Gun"), Some(false));
        a.want(&draw, 1, 1.0, Mode::Once, 0.0);
        a.advance(0.25, 1.0);
        assert_eq!(a.visible("##Gun"), Some(false));
        a.advance(0.5, 1.0);
        assert_eq!(a.visible("##Gun"), Some(true));
        assert_eq!(a.visible("##Other"), None);
    }

    #[test]
    fn a_clip_lights_and_puts_out_a_weapon_emitter() {
        use crate::anim_play::EmitterTrack;
        use fnv_nif::anim::BoolTrack;
        // The dynamite's throw: the fuse on at 1.0 s, off at the release (1.833 s), at
        // 21.6 a second; no rate keys, so the rate is the interpolator's lone value.
        let mut c = (*clip(&[("A", [0.0; 3], 30)], 2.6)).clone();
        let active = BoolTrack { value: None, keys: vec![(0.0, false), (1.0, true), (1.833, false)] };
        c.emitters = vec![EmitterTrack { system: "##PCloud01".into(), priority: 55, rate: None, active: Some(active), modifiers: Vec::new() }];
        let throw = Arc::new(c);
        let mut a = animator();
        assert_eq!(a.emitter("##PCloud01"), None);
        a.want(&throw, 0, 1.0, Mode::Once, 0.0);
        a.advance(0.5, 1.0);
        assert_eq!(a.emitter("##PCloud01"), Some((false, None)));
        a.advance(0.75, 1.0);
        assert_eq!(a.emitter("##PCloud01"), Some((true, None)));
        a.advance(0.75, 1.0);
        assert_eq!(a.emitter("##PCloud01"), Some((false, None)));
        assert_eq!(a.emitter("##Other"), None);
    }

    #[test]
    fn a_rest_pose_stands_in_for_the_bind_pose() {
        let mut a = animator();
        let rest = Transform::from_xyz(0.0, 0.0, 7.0);
        a.set_rest(3, Some(rest));
        a.pose();
        assert_eq!(a.locals[3], rest, "no clip drives the node");
        // A clip on it, half faded in: the rest pose fills the other half.
        let c = clip(&[("B", [0.0, 0.0, 1.0], 30)], 1.0);
        a.want(&c, 0, 1.0, Mode::Loop, 0.0);
        a.layers[0].ease = 0.5;
        a.pose();
        assert!((a.locals[3].translation.z - 4.0).abs() < 1e-5, "{}", a.locals[3].translation);
        a.layers.clear();
        a.set_rest(3, None);
        a.pose();
        assert_eq!(a.locals[3].translation, Vec3::new(0.0, 2.0, 0.0), "the bind pose again");
    }

    /// A pistol's slide: a node of the weapon model, not of the skeleton.
    #[test]
    fn clips_drive_extra_nodes_by_name() {
        let mut a = animator();
        let bind = Transform::from_xyz(5.0, 0.0, 0.0);
        let part = |name: &str| ExtraNode { name: name.to_string(), entity: Entity::from_raw_u32(9).unwrap(), bind };
        let fire = clip(&[("A", [1.0, 0.0, 0.0], 30), ("##Slide", [2.0, 0.0, 0.0], 55), ("##Other", [7.0, 0.0, 0.0], 55)], 1.0);
        // Started before the weapon is there: nothing of it to drive yet.
        a.want(&fire, 0, 1.0, Mode::Once, 0.0);
        a.pose();
        assert_eq!(a.locals.len(), 4);
        // The weapon arrives: the playing clip takes its slide; a name the skeleton has
        // stays the skeleton's.
        a.set_extra(vec![part("##Slide"), part("A"), part("##Idle")]);
        assert_eq!(a.extra_driven(&fire), ["##Slide"]);
        a.pose();
        assert_eq!(a.locals.len(), 7);
        assert_eq!(a.locals[4].translation, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(a.locals[5], bind, "the skeleton's A is driven, not the weapon's");
        assert_eq!(a.locals[2].translation, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(a.locals[6], bind, "a part no clip drives keeps its place in the model");
        assert_eq!(a.extra_moved().collect::<Vec<_>>(), [("##Slide", 3.0, 0.0)]);
        // Half faded in: the rest is the part's place in the model.
        a.layers[0].ease = 0.5;
        a.pose();
        assert!((a.locals[4].translation.x - 3.5).abs() < 1e-5);
        // The weapon goes: the clip plays on without it.
        a.set_extra(Vec::new());
        a.pose();
        assert_eq!(a.locals.len(), 4);
        assert_eq!(a.locals[2].translation, Vec3::new(1.0, 0.0, 0.0));
    }

    /// The 9mm pistol: its draw clip cocks the hammer, the aim clip does not key it, and
    /// two nodes share the magazine's name.
    #[test]
    fn parts_rest_where_the_draw_clip_leaves_them() {
        let mut a = animator();
        let bind = Transform::from_xyz(5.0, 0.0, 0.0);
        let part = |name: &str| ExtraNode { name: name.to_string(), entity: Entity::from_raw_u32(9).unwrap(), bind };
        a.set_extra(vec![part("##Hammer"), part("##Clip"), part("##Clip"), part("##Bar")]);
        let draw = clip(&[("##Hammer", [8.0, 0.0, 0.0], 0)], 1.0);
        let reload = clip(&[("##Clip", [3.0, 0.0, 0.0], 0)], 1.0);
        // In the hand: the hammer rests where the draw clip leaves it, the others at their
        // place in the model.
        a.set_extra_rest(Some(&draw));
        a.pose();
        assert_eq!(a.locals[4].translation.x, 8.0);
        assert_eq!(a.extra_rest(0).map(|t| t.translation.x), Some(8.0));
        assert_eq!(a.locals[7], bind);
        // A clip driving it fades out back to that rest pose, not to the model's.
        let fire = clip(&[("##Hammer", [0.0, 0.0, 0.0], 0)], 1.0);
        a.want(&fire, 0, 1.0, Mode::Once, 0.0);
        a.layers[0].ease = 0.5;
        a.pose();
        assert!((a.locals[4].translation.x - 4.0).abs() < 1e-5);
        a.cut(0);
        // Every node of the magazine's name moves with its track.
        a.want(&reload, 1, 1.0, Mode::Once, 0.0);
        a.pose();
        assert_eq!((a.locals[5].translation.x, a.locals[6].translation.x), (3.0, 3.0));
        assert_eq!(a.extra_driven(&reload), ["##Clip", "##Clip"]);
        // Holstered: back to the model's place.
        a.cut(1);
        a.set_extra_rest(None);
        a.pose();
        assert_eq!(a.locals[4], bind);
        // A new weapon drops the old one's rest poses.
        a.set_extra_rest(Some(&draw));
        a.set_extra(vec![part("##Hammer")]);
        a.pose();
        assert_eq!(a.locals[4], bind);
    }

    #[test]
    fn synced_layers_share_a_phase() {
        let mut a = animator();
        let long = clip(&[("A", [1.0, 0.0, 0.0], 30)], 2.0);
        let short = clip(&[("B", [1.0, 0.0, 0.0], 30)], 1.0);
        a.want(&long, 0, 0.5, Mode::Synced, 0.0);
        a.want(&short, 1, 0.5, Mode::Synced, 0.0);
        // Weighted length 1.5 s: a quarter of it moves the phase by a quarter.
        a.advance(0.375, 1.0);
        assert!((a.phase - 0.25).abs() < 1e-5, "{}", a.phase);
        assert!((a.layers[0].sample_time(a.phase) - 0.5).abs() < 1e-5);
        assert!((a.layers[1].sample_time(a.phase) - 0.25).abs() < 1e-5);
        // Twice the rate, twice the phase step.
        a.advance(0.375, 2.0);
        assert!((a.phase - 0.75).abs() < 1e-5, "{}", a.phase);
    }

    #[test]
    fn a_loop_counts_the_cycles_its_sampled_time_has_wrapped() {
        let mut a = animator();
        let c = clip(&[("A", [1.0, 0.0, 0.0], 55)], 2.67);
        let i = a.want(&c, 0, 1.0, Mode::Loop, 0.0);
        // Near a loop, where a quotient rounded on its own can count a cycle early: the
        // count and the time sampled always add back up to the layer's time.
        for t in [0.0, 1.0, 2.669, 2.67, 45.39, 45.4, 1000.0, -0.5, -2.67] {
            a.layers[i].time = t;
            let (n, within) = (a.layers[i].cycles(), a.layers[i].sample_time(0.0));
            assert!((n as f32 * 2.67 + within - t).abs() < 1e-3, "time {t}: {n} cycles and {within}");
        }
        // Once and Synced layers count none.
        let j = a.restart(&c, 1, 1.0, Mode::Once, 0.0);
        a.layers[j].time = 10.0;
        assert_eq!(a.layers[j].cycles(), 0);
    }

    #[test]
    fn same_number_of_bindings_can_have_a_different_order() {
        let mut a = animator();
        let both = clip(&[("A", [4., 0., 0.], 1), ("B", [0., 4., 0.], 1)], 1.);
        let right = clip(&[("B", [0., 20., 0.], 1)], 1.);
        let left = clip(&[("A", [40., 0., 0.], 1)], 1.);
        a.want(&both, 0, 1., Mode::Loop, 0.);
        a.want(&right, 1, 1., Mode::Loop, 0.);
        a.pose();
        assert_eq!(a.locals[3].translation.y, 12.);
        // Only the weight changes. The two equally ranked clips now share 1:3.
        a.layers[1].weight = 3.;
        a.pose();
        assert_eq!(a.locals[3].translation.y, 16.);
        a.layers[0].sequence_priority = 1;
        a.pose();
        assert_eq!(a.locals[3].translation.y, 4.);
        a.layers[0].sequence_priority = 0;
        a.lift(1, 2);
        a.pose();
        assert_eq!(a.locals[3].translation.y, 20.);
        a.restart(&left, 1, 1., Mode::Loop, 0.);
        a.pose();
        assert_eq!(a.locals[2].translation.x, 22.);
        assert_eq!(a.locals[3].translation.y, 4.);
        // Switch which of two same-size layers is active, then remove one.
        a.want(&right, 2, 1., Mode::Loop, 0.);
        a.layers[1].ease = 0.;
        a.pose();
        assert_eq!(a.locals[2].translation.x, 4.);
        assert_eq!(a.locals[3].translation.y, 12.);
        a.layers[1].ease = 1.;
        a.layers[2].ease = 0.;
        a.pose();
        assert_eq!(a.locals[2].translation.x, 22.);
        assert_eq!(a.locals[3].translation.y, 4.);
        a.cut(0);
        a.pose();
        assert_eq!(a.locals[2].translation.x, 40.);
        assert_eq!(a.locals[3].translation.y, 2.);
    }

    fn sliding(node: &str, axis: usize, len: f32, turn: Option<[f32; 4]>) -> Arc<Clip> {
        use fnv_nif::anim::{Key, KeyKind, Keys};
        let mut end = [0.0; 3];
        end[axis] = 10.0 * len;
        let key3 = |time: f32, value: [f32; 3]| Key { time, value, forward: [0.0; 3], backward: [0.0; 3], tbc: [0.0; 3] };
        let key4 = |time: f32| Key { time, value: [1.0, 0.0, 0.0, 0.0], forward: [0.0; 4], backward: [0.0; 4], tbc: [0.0; 3] };
        let rotation = if turn.is_some() { Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key4(0.0), key4(len)] }) } else { Channel::Static(None) };
        let tt = TransformTrack { translation: Channel::Keys(Keys { kind: KeyKind::Linear, keys: vec![key3(0.0, [0.0; 3]), key3(len, end)] }), rotation, euler: None, scale: Channel::Static(None), per_cycle: turn };
        Arc::new(Clip {
            name: "slide".into(),
            start: 0.0,
            stop: len,
            frequency: 1.0,
            cycle_type: 0,
            tracks: vec![(node.to_string(), Arc::new(tt))],
            priorities: vec![10],
            skipped: 0,
            accum_root: Some("Bip01".into()),
            text_keys: Vec::new(),
            visibility: Vec::new(),
            emitters: Vec::new(),
            materials: Vec::new(),
            free: Vec::new(),
            free_visibility: Vec::new(),
            lights: Vec::new(),
        })
    }

    /// The blend works out each layer's time and cycles once and samples all of the
    /// layer's tracks there: each bone is where its own layer's clip has it, whatever the
    /// other layers' times are, in each way a layer's time runs.
    #[test]
    fn each_layers_tracks_are_sampled_at_that_layers_own_time_and_cycles() {
        let mut a = animator();
        // A loop two cycles and a second in, its rotation adding 30° about z a cycle.
        let (sin, cos) = 15.0f32.to_radians().sin_cos();
        let looped = sliding("A", 0, 2.0, Some([cos, 0.0, 0.0, sin]));
        // Played once, a second and a half into four.
        let once = sliding("B", 1, 4.0, None);
        let (i, j) = (a.want(&looped, 0, 1.0, Mode::Loop, 0.0), a.want(&once, 1, 1.0, Mode::Once, 0.0));
        a.layers[i].time = 5.0;
        a.layers[j].time = 1.5;
        assert_eq!((a.layers[i].sample_time(a.phase), a.layers[i].cycles()), (1.0, 2));
        assert_eq!((a.layers[j].sample_time(a.phase), a.layers[j].cycles()), (1.5, 0));
        a.pose();
        assert!(a.locals[2].translation.abs_diff_eq(Vec3::new(10.0, 0.0, 0.0), 1e-4), "the loop's second second: {}", a.locals[2].translation);
        assert!(a.locals[2].rotation.abs_diff_eq(Quat::from_rotation_z(60.0f32.to_radians()), 1e-4), "two cycles' turn: {}", a.locals[2].rotation);
        assert!(a.locals[3].translation.abs_diff_eq(Vec3::new(0.0, 15.0, 0.0), 1e-4), "the other layer's own time: {}", a.locals[3].translation);
        // The same pose asked for again is the same pose.
        let first = a.locals.clone();
        a.pose();
        assert_eq!(a.locals, first);
        // On the shared phase: a quarter of the way through a two-second clip.
        a.layers.clear();
        let synced = sliding("A", 0, 2.0, None);
        let k = a.want(&synced, 0, 1.0, Mode::Synced, 0.0);
        a.phase = 0.25;
        assert_eq!((a.layers[k].sample_time(a.phase), a.layers[k].cycles()), (0.5, 0));
        a.pose();
        assert!(a.locals[2].translation.abs_diff_eq(Vec3::new(5.0, 0.0, 0.0), 1e-4), "{}", a.locals[2].translation);
        assert_eq!(a.locals[3].translation, Vec3::new(0.0, 2.0, 0.0), "no clip on it any more: its bind pose");
    }

    #[test]
    fn once_holds_its_last_pose_and_restart_rewinds() {
        let mut a = animator();
        let c = clip(&[("A", [1.0, 0.0, 0.0], 55)], 0.4);
        let i = a.restart(&c, 7, 1.0, Mode::Once, 0.0);
        a.advance(0.5, 1.0);
        assert!(a.layers[i].finished());
        assert_eq!(a.layers[i].sample_time(0.0), 0.4);
        let i = a.restart(&c, 7, 1.0, Mode::Once, 0.0);
        assert_eq!((a.layers.len(), a.layers[i].time), (1, 0.0));
        a.cut(7);
        assert!(a.layers.is_empty());
    }

    #[test]
    fn model_space_follows_the_pose() {
        let mut a = animator();
        a.pose();
        // Bip01 held at the identity: B is at A (1, 0, 0) + (0, 2, 0).
        let m = a.model_space(3);
        assert!((m.translation - Vec3A::new(1.0, 2.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn advance_seam_clock_moves_smoothed_pipboy_pose_without_ticking_ordinary_layers() {
        let mut a = animator();
        a.smooth_seams(Some(0.3));
        let idle = clip(&[("A", [1.0, 0.0, 0.0], 10)], 2.0);
        let pipboy = clip(&[("A", [9.0, 0.0, 0.0], 98)], 1.0);
        a.begin();
        a.want(&idle, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.advance(0.1, 1.0);
        a.pose();
        assert!((a.locals[2].translation.x - 1.0).abs() < 1e-5);

        // World clock held (dt = 0): without seam clock, smoothing freezes at shown (1.0).
        a.begin();
        a.want(&idle, 0, 1.0, Mode::Loop, 0.0);
        let p = a.want(&pipboy, 90, 1.0, Mode::Once, 0.0);
        a.layers[p].rate = 0.0;
        a.layers[p].ease = 1.0;
        a.end();
        a.advance(0.0, 1.0);
        a.pose();
        assert!((a.locals[2].translation.x - 1.0).abs() < 1e-5, "zero dt holds shown pose");

        // Advancing only the seam clock admits the raised pose without ticking idle time.
        a.advance(0.0, 1.0);
        a.advance_seam_clock(0.016);
        a.pose();
        assert!((a.locals[2].translation.x - 9.0).abs() < 1e-5, "smoothed pose reaches raised layer");
        assert!((a.layers[0].time - 0.1).abs() < 1e-6, "ordinary idle clip stays held");
    }

    #[test]
    fn pose_unsmoothed_ignores_zero_dt_and_preserves_seam_history() {
        let mut a = animator();
        a.smooth_seams(Some(0.3));
        let idle = clip(&[("A", [1.0, 0.0, 0.0], 10)], 2.0);
        let warm = clip(&[("A", [9.0, 0.0, 0.0], 98)], 1.0);
        a.begin();
        a.want(&idle, 0, 1.0, Mode::Loop, 0.0);
        a.end();
        a.advance(0.1, 1.0);
        a.pose();
        assert!((a.locals[2].translation.x - 1.0).abs() < 1e-5);

        // Borrowed warm pose with last_dt == 0.0 must still evaluate the warm clip
        // and leave seam history intact for the real frame.
        a.advance(0.0, 1.0);
        let saved_layers = a.layers.clone();
        let saved_locals = a.locals.clone();
        a.begin();
        let p = a.want(&warm, 90, 1.0, Mode::Once, 0.0);
        a.layers[p].ease = 1.0;
        a.end();
        a.pose_unsmoothed();
        assert!((a.locals[2].translation.x - 9.0).abs() < 1e-5, "warm pose evaluates raw clip despite zero dt");
        a.layers = saved_layers;
        a.locals = saved_locals;

        // Real frame on zero dt still shows the untouched pre-warm pose (1.0).
        a.pose();
        assert!((a.locals[2].translation.x - 1.0).abs() < 1e-5, "seam history was not overwritten by warm pose");
    }

    #[test]
    fn script_weight_as_blend_and_additive_pose_compose_over_base_layers() {
        let mut a = animator();
        let base = clip(&[("A", [10.0, 0.0, 0.0], 50)], 1.0);
        let overlay = clip(&[("A", [30.0, 0.0, 0.0], 1)], 1.0);
        a.begin();
        a.want(&base, 0, 1.0, Mode::Loop, 0.0);
        let slot = a.want(&overlay, 0x4000_0001, 0.25, Mode::Once, 0.0);
        a.layers[slot].sequence_priority = 2;
        a.layers[slot].weight_as_blend = true;
        a.end();
        a.pose();
        assert!((a.locals[2].translation.x - 15.0).abs() < 1e-5, "25% blend over base: {:?}", a.locals[2].translation);

        // Weight 0.0 yields 100% to the base clip.
        a.layers[slot].weight = 0.0;
        a.pose();
        assert!((a.locals[2].translation.x - 10.0).abs() < 1e-5, "0% blend restores base: {:?}", a.locals[2].translation);

        // Vanilla layer (weight_as_blend = false) still owns its priority tier even at small weight.
        a.layers[slot].weight_as_blend = false;
        a.layers[slot].weight = 0.25;
        a.pose();
        assert!((a.locals[2].translation.x - 30.0).abs() < 1e-5, "vanilla layer keeps full priority share");

        // Additive with bind-pose reference (A bind is x=1.0; add clip at x=5.0 -> delta +4.0).
        a.cut(0x4000_0001);
        let add_clip = clip(&[("A", [5.0, 0.0, 0.0], 1)], 1.0);
        a.begin();
        a.want(&base, 0, 1.0, Mode::Loop, 0.0);
        let add_slot = a.want(&add_clip, 0x4000_0002, 0.5, Mode::Once, 0.0);
        a.layers[add_slot].additive = Some(AdditivePose { reference: None, ref_time: 0.0 });
        a.end();
        a.pose();
        assert!((a.locals[2].translation.x - 12.0).abs() < 1e-5, "bind-delta +4 * 0.5 over 10 = 12, got {:?}", a.locals[2].translation);

        // Additive with explicit reference clip (ref at x=3.0; add clip at x=5.0 -> delta +2.0 * 1.0 over 10 = 12).
        let ref_clip = clip(&[("A", [3.0, 0.0, 0.0], 1)], 1.0);
        a.layers[add_slot].weight = 1.0;
        a.layers[add_slot].additive = Some(AdditivePose { reference: Some(ref_clip), ref_time: 0.0 });
        a.pose();
        assert!((a.locals[2].translation.x - 12.0).abs() < 1e-5, "ref-delta +2 * 1.0 over 10 = 12, got {:?}", a.locals[2].translation);

        // Additive rotation delta over a turned base clip.
        let base_rot = turning("A", 30.0f32.to_radians(), 50);
        let add_rot = turning("A", 40.0f32.to_radians(), 1);
        let ref_rot = turning("A", 10.0f32.to_radians(), 1);
        a.layers.clear();
        a.begin();
        a.want(&base_rot, 0, 1.0, Mode::Loop, 0.0);
        let rslot = a.want(&add_rot, 0x4000_0003, 0.5, Mode::Once, 0.0);
        a.layers[rslot].additive = Some(AdditivePose { reference: Some(ref_rot), ref_time: 0.0 });
        a.end();
        a.pose();
        let expected = Quat::from_rotation_z(45.0f32.to_radians());
        assert!(a.locals[2].rotation.angle_between(expected).to_degrees() < 0.1, "expected 45 deg, diff {} deg", a.locals[2].rotation.angle_between(expected).to_degrees());
    }

    #[test]
    fn runtime_extra_drives_b42_nodes_without_clobbering_script_posed_nodes() {
        let mut world = World::new();
        let skel = skeleton();
        let skel_nodes: Vec<_> = (0..4).map(|_| world.spawn(Transform::IDENTITY).id()).collect();
        let weapon_slide = world.spawn(Transform::from_xyz(1.0, 0.0, 0.0)).id();
        let attach_point = world.spawn(Transform::IDENTITY).id();
        let needle = world.spawn(Transform::from_xyz(0.0, 2.0, 0.0)).id();
        let lean_cam = world.spawn(Transform::from_xyz(9.0, 8.0, 7.0)).id();

        let mut a = Animator::new(skel, skel_nodes, Some("Bip01"));
        a.set_extra(vec![ExtraNode { name: "##Slide".into(), entity: weapon_slide, bind: Transform::from_xyz(1.0, 0.0, 0.0) }]);
        a.set_runtime_extra(vec![
            ExtraNode { name: "B42AttachPointL".into(), entity: attach_point, bind: Transform::IDENTITY },
            ExtraNode { name: "##Needle_B42".into(), entity: needle, bind: Transform::from_xyz(0.0, 2.0, 0.0) },
            ExtraNode { name: "LeanCam".into(), entity: lean_cam, bind: Transform::IDENTITY },
        ]);

        // Frame 1: B42 clip drives B42AttachPointL and ##needle_b42 (case-insensitive),
        // while LeanCam is untouched by any clip.
        let inject = clip(&[("B42AttachPointL", [3.0, 4.0, 5.0], 50), ("##needle_b42", [0.0, 6.0, 0.0], 50)], 1.0);
        a.begin();
        a.want(&inject, 1000, 1.0, Mode::Once, 0.0);
        a.end();
        a.pose();
        {
            let mut q = world.query::<&mut Transform>();
            a.apply(&mut q.query_mut(&mut world));
        }
        assert_eq!(world.get::<Transform>(attach_point).unwrap().translation, Vec3::new(3.0, 4.0, 5.0));
        assert_eq!(world.get::<Transform>(needle).unwrap().translation, Vec3::new(0.0, 6.0, 0.0));
        assert_eq!(world.get::<Transform>(lean_cam).unwrap().translation, Vec3::new(9.0, 8.0, 7.0), "undriven runtime node must not be overwritten");
        assert_eq!(world.get::<Transform>(weapon_slide).unwrap().translation, Vec3::new(1.0, 0.0, 0.0), "weapon extra stays at its bind");

        // Frame 2: clip stops -> previously driven runtime nodes reset once to bind.
        a.cut(1000);
        a.pose();
        {
            let mut q = world.query::<&mut Transform>();
            a.apply(&mut q.query_mut(&mut world));
        }
        assert_eq!(world.get::<Transform>(attach_point).unwrap().translation, Vec3::ZERO);
        assert_eq!(world.get::<Transform>(needle).unwrap().translation, Vec3::new(0.0, 2.0, 0.0));
        assert_eq!(world.get::<Transform>(lean_cam).unwrap().translation, Vec3::new(9.0, 8.0, 7.0));

        // Frame 3: script moves attach_point after clip ended -> Animator leaves it untouched.
        world.get_mut::<Transform>(attach_point).unwrap().translation = Vec3::new(11.0, 12.0, 13.0);
        a.pose();
        {
            let mut q = world.query::<&mut Transform>();
            a.apply(&mut q.query_mut(&mut world));
        }
        assert_eq!(world.get::<Transform>(attach_point).unwrap().translation, Vec3::new(11.0, 12.0, 13.0));
    }
}
