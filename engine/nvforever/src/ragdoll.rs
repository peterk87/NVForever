//! Ragdolls of dead actors (docs/spec-notes/ragdoll.md §4): when an actor dies, the
//! Havok bodies and constraints of its skeleton (`fnv_collide::ragdoll`) become jointed
//! rigid bodies in the physics world (`fnv_phys::ragdoll`) at the pose the skeleton is
//! in, and from then on the bodies move the bones: the corpse drops and comes to rest.
//!
//! - `deaths.rs` marks a dead actor whose skeleton has a ragdoll with [`Corpse`].
//! - [`start`] puts the ragdoll in the world once the physics cell under the actor is
//!   loaded (until then the actor shows its death pose as before), and passes on the
//!   shoves of hits (`nvf_play::combat::ActorPush`), the killing one included. A fresh
//!   corpse left to its ragdoll that finds no physics under it is laid down meanwhile
//!   ([`waits_unloaded`], #9144): its death pose from its first frame, or on its back.
//! - [`pose`] writes the bodies' poses to the bones every frame, drawn between the last
//!   two physics steps while they move (`fnv_phys::drawn`, `PhysState::draw_alpha`). Bones
//!   without a body (fingers, clavicles, twist bones) keep the pose they died in under
//!   their parent.
//! - Where a corpse came to rest is remembered by reference ([`Ragdolls::rest`]): a
//!   corpse whose ground unloads, or that is drawn again later, is put back there at rest
//!   instead of falling again [design: the original keeps corpse poses in its saves], and
//!   is drawn in that pose from its first frame ([`lie_still`], #10151). Saves keep the
//!   poses too ([`saved`]).
//! - A corpse a script moves (MoveTo, SetPos) goes there in the pose it lies in and falls
//!   to rest there ([`move_bodies`], #6119), its severed parts with it (#10272).
//! - A corpse that is hidden (a script disabled or deleted its reference) leaves the
//!   physics world.
//! - A corpse that gets under the terrain is lifted back above it (a guard, as for the
//!   player), each body measured at its own x, y; a part dismemberment cut off is put back
//!   alone (#9270).
//! - A corpse whose ragdoll will not be built (bad data that breaks or empties the build)
//!   or that fell through the terrain once too often is shown dead as an actor without a
//!   ragdoll is ([`unbuilt`], #2347): its death pose, or laid on its back.
//! - A corpse in water rises and floats at the surface (`fnv_phys::buoyancy`); it is
//!   left moving for up to [`MAX_AWAKE_IN_WATER`] instead of [`MAX_AWAKE`] so that it
//!   gets there. A corpse put back at rest (or in the pose its reference stores) stays
//!   where it lay until a hit or a blast rouses it.
//! - The player's own body drops the same way when the player dies (`death_cam.rs`): its
//!   third-person rig carries a [`PlayerRig`] in place of an [`ActorRig`], so that the
//!   systems of placed actors (head tracking, hit volumes, outfits) leave it alone.

use crate::actors::ActorWorld;
use crate::limbs::{ActorRig, LimbRig};
use crate::locomotion::Dying;
use bevy::math::Affine3A;
use bevy::prelude::*;
use fnv_collide::ragdoll::{Ragdoll, RagdollTemplate};
use fnv_collide::Iso;
use fnv_combat::data::Limb;
use fnv_nif::scene::Decoded;
use fnv_nif::NifFile;
use fnv_phys::ragdoll::{cut_joints, cut_parts};
use fnv_phys::{BodyState, RagdollStart};
use fnv_sim::FormId;
use nvf_assets::data::GameData;
use nvf_assets::guard::guarded;
use nvf_play::combat::ActorPush;
use nvf_play::phys::sinking::{fallen_parts, under_terrain, Fallen, Ground};
use nvf_play::phys::PhysState;
use nvf_play::space;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

mod saved;

/// A corpse with a body of its trunk this far under the terrain at that body's own x, y has
/// fallen through it, game units; it is put back this far above it, at most [`MAX_LIFTS`]
/// times.
/// A ragdoll whose bones are all calm (`fnv_phys::ragdoll::calm`: slower than
/// [`CALM_SPEED`] and [`CALM_SPIN`], net over windows of [`CALM_WINDOW`] seconds; a short
/// bone may turn faster) for [`CALM_TIME`] seconds, or going nowhere for as long,
/// settles for [`MIN_SETTLE`] (unless it is all but still, [`CALM_QUIET`]) and is then set
/// at rest (`PhysWorld::set_ragdoll_at_rest`:
/// held where it lies until a hit or a blast): joints resting against their limits can
/// keep a corpse creeping below what the eye sees but above what the physics engine calls
/// rest (docs/spec-notes/ragdoll.md §4 "Rest").
pub(crate) use fnv_phys::ragdoll::calm::{net_motion, CALM_SPEED, CALM_SPIN, CALM_TIME, CALM_WINDOW};
use fnv_phys::ragdoll::calm;

/// A calm ragdoll whose bones all stayed under this share of the calm rule's limits
/// (`calm::all_under`) over the last window is held at rest at once; one
/// still moving more settles for [`MIN_SETTLE`] first [design, 2026-11-11: 3 units and
/// 0.15 radians a second do not show stopping].
pub const CALM_QUIET: f32 = 0.25;

/// The most seconds a ragdoll moves after it started (or a blast roused it) before it is
/// held at rest where it is; it spends the end of that time settling ([`settle_time`]), so
/// that its motion dies out instead of stopping dead [design, owner 2026-11-11: "increase
/// the duration of NPC ragdolls as now when you kill somebody, their head can roll and
/// suddenly stop because the physics calculation stopped". It was 3 s with no settle, an
/// engineering choice after two dozen mantis nymphs that died at the player's feet lay in
/// a heap that never calmed and the contact solver took 300 ms a frame
/// (docs/design/frame-rate-audit.md §2); [`MAX_AWAKE_CROWDED`] keeps that guard].
pub const MAX_AWAKE: f32 = 8.0;

/// [`MAX_AWAKE`] for a fresh ragdoll that is not among the [`FULL_TIME`] youngest moving
/// ones: a cost guard for heaps and battles, the old limit [engineering choice: in the
/// 50-a-side battle 6-7 ragdolls moved at once at its peak, each fresh skeleton about 18
/// bodies and 17 joints in the solver (frame-rate-audit.md §5)].
pub const MAX_AWAKE_CROWDED: f32 = 3.0;

/// How many moving fresh ragdolls at most get [`MAX_AWAKE`], the most recently started
/// (or roused) first; the others get [`MAX_AWAKE_CROWDED`] [engineering choice].
pub const FULL_TIME: usize = 4;

/// [`CALM_TIME`] for a ragdoll under [`MAX_AWAKE_CROWDED`]: calm for this long it settles
/// (or is held at once when all but still, [`CALM_QUIET`]), not only after 1.5 s. A cost
/// guard for battles like that limit [design]: a fall can leave less than 1.5 s before the settle
/// that ends those 3 s begins at 2.25 s. What the eye gets is the same settle, sooner: a
/// corpse whose bones all stayed under [`CALM_SPEED`] and [`CALM_SPIN`] for three windows
/// slows to a stop over [`MIN_SETTLE`]. The [`FULL_TIME`] youngest, a corpse in water and
/// slow motion keep [`CALM_TIME`]. `NVF_RAGDOLL_CROWDED_CALM=0` is the old way.
pub const CALM_TIME_CROWDED: f32 = 0.75;

/// How long a ragdoll has to have been calm before it settles or is held: [`CALM_TIME`], or
/// [`CALM_TIME_CROWDED`] for one of a crowd (`crowded`: under [`MAX_AWAKE_CROWDED`] and not
/// in water) while that rule is on (`sooner`, [`crowded_calm_sooner`]).
pub(crate) fn calm_time(crowded: bool, sooner: bool) -> f32 {
    if crowded && sooner {
        CALM_TIME_CROWDED
    } else {
        CALM_TIME
    }
}

/// `NVF_RAGDOLL_CROWDED_CALM` (on unless `=0`): [`CALM_TIME_CROWDED`].
fn crowded_calm_sooner() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_RAGDOLL_CROWDED_CALM").map_or(true, |v| v.trim() != "0"))
}

/// [`MAX_AWAKE`] for a ragdoll in water (`fnv_phys::buoyancy`): long enough for a corpse
/// on a deep bed to rise to the surface and settle there [design: from 400 units down it
/// takes about 10 s].
pub const MAX_AWAKE_IN_WATER: f32 = 30.0;

/// [`MAX_AWAKE`] for a corpse at rest that a hit's shove roused (`ActorPush`): a shot's or
/// blow's shove moves one body 140-350 units a second, and it has fallen back within half
/// a second [design: owner-review item 51, decided 2026-11-08; in the 50-a-side battle
/// such re-wakes were a third of the seconds corpses moved, and with 3 s they cost the
/// solver as long as a fresh death]. A blast's rouse, a fresh death and a body in water
/// keep their own limits. Its last half second is its settle ([`settle_time`]).
pub const MAX_AWAKE_SHOVED: f32 = 1.0;

/// How long a ragdoll settles (`fnv_phys::PhysWorld::settle_ragdoll`: damping raised
/// from its own to `fnv_phys::ragdoll::SETTLE_DAMPING` more) before it is held at rest:
/// after [`CALM_TIME`] calm, and for the last quarter of its time limit, at least this and
/// at most [`MAX_SETTLE`] seconds [design, 2026-11-11].
pub const MIN_SETTLE: f32 = 0.5;
pub const MAX_SETTLE: f32 = 2.0;

/// The settle at the end of a time limit of `limit` seconds: its last quarter, within
/// [`MIN_SETTLE`] and [`MAX_SETTLE`] (2 s of [`MAX_AWAKE`], 0.75 s of
/// [`MAX_AWAKE_CROWDED`], 0.5 s of [`MAX_AWAKE_SHOVED`]).
pub fn settle_time(limit: f32) -> f32 {
    (limit / 4.0).clamp(MIN_SETTLE, MAX_SETTLE)
}

pub const FELL_THROUGH: f32 = 150.0;
pub const LIFT_ABOVE: f32 = 20.0;
pub const MAX_LIFTS: u8 = 3;

/// A ragdoll about to start whose pose has a joint (one dismemberment did not cut) with
/// its two pivots further apart than this, game units times its scale (at least 1), is
/// torn: shown dead without it ([`show_unbuilt`]) instead of built and yanked together.
/// A whole pose holds them within a few units [observed: `a_figure_falls_and_comes_to_rest
/// _on_the_ground`, fnv-phys tests]; the radscorpion of #6140 lay at rest with its trunk
/// 3,097 units over its lowest bone.
pub const TORN_GAP: f32 = 100.0;

/// A corpse whose ragdoll was taken out of the world still falling (its ground unloaded)
/// is set down when it starts again with every bone more than this over what stands at its
/// own x, y, game units: the one nearest its ground [`LIFT_ABOVE`] over it (#6140: one flung
/// into the sky was laid at rest there when its ground loaded again).
pub const DROP_GAP: f32 = 100.0;

/// For this long after a ragdoll starts again lifted out of the terrain, set down or, one in
/// parts, moved by a script, seconds, its bodies move at most [`LIFTED_SPEED`] units a second and turn at most
/// [`LIFTED_SPIN`] radians a second: it starts still, so anything faster is the physics
/// pushing it out of the ground or pulling a torn pose together (#6140: a dismembered
/// radscorpion lifted out of a slope jumped 1,400 and 3,700 units in 0.22 s) [design].
pub const LIFTED_TIME: f32 = 1.0;
pub const LIFTED_SPEED: f32 = 1200.0;
pub const LIFTED_SPIN: f32 = 20.0;

/// The ragdoll data of skeletons, where corpses rest, and counts for the exit report.
#[derive(Resource, Default)]
pub struct Ragdolls {
    /// By skeleton path; `None` for a skeleton without a usable ragdoll.
    cache: HashMap<String, Option<Arc<Ragdoll>>>,
    /// Ragdoll Templates by path under `meshes\`; `None` for a path the data lacks.
    templates: HashMap<String, Option<Arc<RagdollTemplate>>>,
    /// Bone poses (game space, in the ragdoll's body order) of corpses by reference.
    pub rest: HashMap<u32, Vec<Option<Iso>>>,
    /// A guest's placements, until the body moves again. The host already
    /// chose the ground under these poses [design].
    pub(crate) from_host: HashSet<u32>,
    /// The [`Self::rest`] poses that are no resting ones: those taken from a ragdoll still
    /// falling (its body taken away, or the ground under it gone, before it came to rest),
    /// and still so once it is built again, until it rests. It goes on falling from
    /// there when it is drawn again, not laid at rest in that pose (bodies drawn again
    /// just after they died were set at rest knelt upright, "after 0.0 s of physics",
    /// otherwise) [observed: buckallobill, in game, FNV 1.4.0.525]. And those of a corpse a
    /// script moved, which falls where it was put.
    pub falling: HashMap<u32, Falling>,
    /// The dead a script moved, and where to, until [`move_bodies`] has taken them there.
    pub(crate) moved: Vec<(u32, [f32; 3])>,
    /// Those [`move_bodies`] took along this frame: [`start`] leaves them until the next,
    /// when one put in a place that is not drawn is known to be hidden. Built here for that
    /// one frame, it would lie at the other place's coordinates in this one, and lose its
    /// pose when found hidden ([`pose`]).
    just_moved: HashSet<u32>,
    pub started: usize,
    pub restored: usize,
    pub rested: usize,
    pub lifted: usize,
    pub pushes: usize,
    /// Corpses given the pose their reference stores (`XRGD`, `deaths.rs`), and those
    /// whose stored pose did not fit their skeleton.
    pub authored: usize,
    pub authored_skipped: usize,
    /// Corpses whose stored pose (`XRGD`) is on a skeleton other than the one its reading
    /// was checked on ([`authored_pose::CHECKED_ROOT`](crate::authored_pose::CHECKED_ROOT)):
    /// they start awake from that pose and settle, not held in it (#3408).
    /// Until they have settled once: from then on their own resting pose is kept (#10151).
    pub settle_from_stored: HashSet<u32>,
    /// The [`Self::rest`] poses a designer left (`XRGD`, `deaths.rs`), until the body is
    /// roused and comes to rest by itself: held whatever is under them (one may hang), and
    /// not saved, the reference's record having them.
    pub(crate) designed: HashSet<u32>,
    /// Ragdolls held at rest at the end of their time limit ([`MAX_AWAKE`] and the others)
    /// while still moving, after their settle; and how many of them had
    /// [`MAX_AWAKE_CROWDED`].
    pub held: usize,
    pub held_crowded: usize,
    /// Ragdolls held at their time limit that had calmed down by then (their last calm
    /// window under [`CALM_SPEED`] and [`CALM_SPIN`]): not counted in `held` (#2083).
    pub held_calm: usize,
    /// Corpses at rest roused by a hit's shove ([`MAX_AWAKE_SHOVED`]).
    pub shoved_awake: usize,
    /// Corpses at rest that a hit shoved since [`pose`] last ran: they get
    /// [`MAX_AWAKE_SHOVED`] when it finds them roused.
    shoved_at_rest: HashSet<u32>,
    /// Every corpse a hit shoved since [`pose`] last ran: a settling one shoved stops
    /// settling and gets [`MAX_AWAKE_SHOVED`].
    shoved: HashSet<u32>,
    /// Ragdolls that came to rest in water (floating).
    pub floated: usize,
    /// Corpses shown dead without their ragdoll ([`unbuilt`]).
    pub unbuilt: usize,
    /// Fresh corpses laid down while they wait for physics under them ([`waits_unloaded`]).
    pub waited: usize,
    /// References whose ragdoll build is refused, as if it had failed: the test aid
    /// `NVF_PLAY_TEST_RAGDOLL_FAIL=<hex FormIDs>` ([`forced_failures`]).
    pub(crate) fail: HashSet<u32>,
    /// Corpses whose sinking under the terrain was logged ([`note_sinking`], #2753), until
    /// they are lifted.
    sank: HashSet<u32>,
    /// `PhysWorld::steps` when [`pose`] last ran: the calm and awake timers count the
    /// physics time stepped since, not the frame's time (#1049).
    last_steps: Option<u64>,
    /// Per live ragdoll: its fastest bone's speed and spin over the last calm window, and the
    /// longest it has been calm ([`CALM_TIME`] sets it at rest), for the exit report of
    /// ragdolls that never came to rest.
    calm: HashMap<u32, Calm>,
    /// #2083's probe: rests by how they came about and what woke the ragdoll.
    probe: std::collections::BTreeMap<(&'static str, &'static str), ProbeRow>,
    /// The test aid `NVF_PLAY_TEST_RAGDOLL_PROBE=1` turns #2083's probe on ([`probe`], its
    /// contact queries and its exit summary); off, none of it runs.
    pub(crate) probe_on: bool,
}

#[derive(Clone, Default)]
struct Calm {
    speed: f32,
    spin: f32,
    /// Over the last window a bone was not calm (`calm::all_calm`); all were under
    /// [`CALM_QUIET`] of its limits.
    moving: bool,
    quiet: bool,
    /// The body (by bone name) that turned fastest over the last calm window.
    spinner: String,
    longest: f32,
    /// The bodies (by bone name) that ended a calm spell by moving or turning faster than
    /// the limits: how often, and the fastest speed and spin they had then.
    breakers: HashMap<String, (u32, f32, f32)>,
    /// #2083's probe: the body (index) that turned fastest over the last calm window, the
    /// body (name) that moved fastest then, and since it last started or was roused the
    /// bodies that ended its calm spells (how often) and its longest calm spell.
    spinner_index: Option<usize>,
    mover: String,
    wake_breakers: HashMap<String, u32>,
    wake_longest: f32,
}

/// #2083's probe: rests counted at exit by how the ragdoll came to rest and what woke it
/// (`ragdoll probe summary`), with how many were hit again while awake (more than one
/// hit: the first is taken for the killing or rousing shove, so a corpse killed without one,
/// by `killall`, a blast or a script, hit once later is not counted: it undercounts) and how
/// many touched
/// another actor's ragdoll, or a loose object, when their settle began.
#[derive(Default)]
struct ProbeRow {
    rests: usize,
    hit_again: usize,
    on_ragdoll: usize,
    on_loose: usize,
}

/// Why a corpse whose ragdoll is out of the world falls when it is built again
/// ([`Ragdolls::falling`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Falling {
    /// It was falling when it was taken out.
    On,
    /// A script moved it here ([`move_bodies`]); [`start`] places it by its parts
    /// ([`moved_pose`]).
    To([f32; 3]),
}

impl Ragdolls {
    /// Forget where the body of `id` lay: it is alive again, or gone for good.
    pub(crate) fn forget(&mut self, id: u32) {
        self.rest.remove(&id);
        self.falling.remove(&id);
        self.designed.remove(&id);
        self.settle_from_stored.remove(&id);
        self.from_host.remove(&id);
    }

    /// Keep where the body of `id` is as its ragdoll leaves the world, at rest (`asleep`) or
    /// falling. Not of one a script moved meanwhile: its ragdoll had stayed behind a seamless
    /// door, and is where it was before.
    fn keep(&mut self, id: u32, pose: Vec<Option<Iso>>, asleep: bool) {
        if self.moved_to(id).is_some() {
            return;
        }
        self.rest.insert(id, pose);
        if asleep {
            self.falling.remove(&id);
        } else {
            self.falling.insert(id, Falling::On);
        }
    }

    /// Where a script moved the body of `id`, until its ragdoll starts there.
    pub(crate) fn moved_to(&self, id: u32) -> Option<[f32; 3]> {
        match self.falling.get(&id) {
            Some(&Falling::To(to)) => Some(to),
            _ => None,
        }
    }

    /// Where the corpse `id` of `bodies` bodies lies still: its resting pose, unless it was
    /// taken away still falling, or is to settle from a designer's pose first.
    pub(crate) fn lies_at(&self, id: u32, bodies: usize) -> Option<&[Option<Iso>]> {
        let pose = self.rest.get(&id).filter(|p| p.len() == bodies && p.iter().any(Option::is_some))?;
        (!self.falling.contains_key(&id) && !self.settle_from_stored.contains(&id)).then_some(pose)
    }

    /// The ragdoll of the skeleton at `skeleton` (read once): at least two bodies and a
    /// joint. A file that breaks the reader (a panic, caught) has no ragdoll.
    fn data(&mut self, data: &GameData, skeleton: &str) -> Option<Arc<Ragdoll>> {
        let key = fnv_vfs::normalize(skeleton);
        self.cache
            .entry(key.clone())
            .or_insert_with(|| {
                let bytes = data.read(&key)?;
                let read = guarded(|| {
                    let file = NifFile::parse(&bytes, Some(&data.schema)).map_err(|e| e.to_string())?;
                    let dec = Decoded::new(&file, &bytes, &data.schema);
                    Ok(fnv_collide::ragdoll::ragdoll(&file, &dec))
                });
                let r = match read {
                    Ok(r) => r,
                    Err(e) => {
                        warn!("ragdoll: {key}: not read ({e}); no ragdoll for this skeleton");
                        return None;
                    }
                };
                let mass: f32 = r.bodies.iter().map(|b| b.object.mass).sum();
                info!("ragdoll: {key}: {} bodies ({mass:.0} mass), {} joints{}", r.bodies.len(), r.joints.len(), if r.problems.is_empty() { String::new() } else { format!(", problems: {}", r.problems.join("; ")) });
                (r.bodies.len() >= 2 && !r.joints.is_empty()).then(|| Arc::new(r))
            })
            .clone()
    }

    /// The Ragdoll Template at `path` (an ARMO's BMCT, relative to `meshes\`; read once):
    /// `None` when the data has no such file or it holds no template (ragdoll.md §6).
    fn template(&mut self, data: &GameData, path: &str) -> Option<Arc<RagdollTemplate>> {
        let rel = fnv_vfs::normalize(path);
        let key = if rel.starts_with("meshes\\") { rel } else { format!("meshes\\{rel}") };
        self.templates
            .entry(key.clone())
            .or_insert_with(|| {
                let Some(bytes) = data.read(&key) else {
                    info!("ragdoll template: {key}: not in the data; the skeleton's own bodies and joints");
                    return None;
                };
                let t = guarded(|| {
                    let file = NifFile::parse(&bytes, Some(&data.schema)).ok();
                    Ok(file.as_ref().and_then(|f| fnv_collide::ragdoll::template(f, &Decoded::new(f, &bytes, &data.schema))))
                })
                .unwrap_or_else(|e| {
                    warn!("ragdoll template: {key}: not read ({e})");
                    None
                });
                match &t {
                    Some(t) => info!("ragdoll template: {key}: {} bones{}", t.bones.len(), if t.problems.is_empty() { String::new() } else { format!(", problems: {}", t.problems.join("; ")) }),
                    None => warn!("ragdoll template: {key}: not a template file (no bhkRagdollTemplate); not used"),
                }
                t.map(Arc::new)
            })
            .clone()
    }

    /// The skeleton's ragdoll with the worn armour's Ragdoll Templates laid over it, in
    /// the order given (ragdoll.md §6; read once per skeleton and list of templates).
    fn data_with(&mut self, data: &GameData, skeleton: &str, templates: &[String]) -> Option<Arc<Ragdoll>> {
        let base = self.data(data, skeleton)?;
        let found: Vec<(String, Arc<RagdollTemplate>)> = templates.iter().filter_map(|p| Some((p.clone(), self.template(data, p)?))).collect();
        if found.is_empty() {
            return Some(base);
        }
        let key = format!("{}|{}", fnv_vfs::normalize(skeleton), found.iter().map(|(p, _)| fnv_vfs::normalize(p)).collect::<Vec<_>>().join("|"));
        self.cache
            .entry(key.clone())
            .or_insert_with(|| {
                let mut r = (*base).clone();
                for (path, t) in &found {
                    // A template that breaks the merge (a panic, caught) is left out; the
                    // ragdoll is taken back to what it was before it.
                    let before = r.clone();
                    let a = match guarded(|| Ok(r.apply_template(t))) {
                        Ok(a) => a,
                        Err(e) => {
                            warn!("ragdoll template: {path} on {}: not applied ({e})", fnv_vfs::normalize(skeleton));
                            r = before;
                            continue;
                        }
                    };
                    info!(
                        "ragdoll template: {path} on {}: {} bones, {} joints replaced, {} added{}",
                        fnv_vfs::normalize(skeleton),
                        a.bones,
                        a.joints_replaced,
                        a.joints_added,
                        if a.skipped.is_empty() { String::new() } else { format!("; not applied: {}", a.skipped.join("; ")) }
                    );
                }
                Some(Arc::new(r))
            })
            .clone()
    }

    /// `skeleton`'s ragdoll, given instead of read from its file.
    #[cfg(test)]
    pub(crate) fn give(&mut self, skeleton: &str, data: Ragdoll) {
        self.cache.insert(fnv_vfs::normalize(skeleton), Some(Arc::new(data)));
    }

    /// The [`Corpse`] of an actor, when its skeleton has a ragdoll and a bone for each
    /// of its bodies; `templates` are the Ragdoll Templates of the armour it wears
    /// ([`worn_templates`]).
    pub fn corpse(&mut self, data: &GameData, rig: &ActorRig, templates: &[String]) -> Option<Corpse> {
        let rag = self.data_with(data, &rig.skeleton, templates)?;
        let bones: Option<Vec<usize>> = rag.bodies.iter().map(|b| b.object.node.as_ref().and_then(|n| rig.skel.by_name.get(n)).copied().filter(|&i| i > 0)).collect();
        let bones = bones?;
        let mut body_of = vec![None; rig.skel.parents.len()];
        for (b, &n) in bones.iter().enumerate() {
            body_of[n] = Some(b);
        }
        static SHORT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let short = *SHORT.get_or_init(|| std::env::var_os("NVF_RAGDOLL_PATHS").is_none_or(|v| v != "0"));
        let paths = short.then(|| BonePaths {
            skeleton: Arc::downgrade(&rig.skel),
            steps: bone_paths(&rig.skel.parents, &body_of),
        });
        Some(Corpse { data: rag, bones, body_of, paths, live: false, velocity: [0.0; 3], settled: false, measured: false, lifts: 0, part_lifts: 0, laid_out: false, ragdolled: false, calm: 0.0, since: Vec::new(), window: 0.0, past: calm::Past::default(), awake: 0.0, woken: Woken::Fresh, settle: None, hits: 0, settle_contacts: None, fell_here: false, capped: 0.0, place: None, put_back: false, laid_at: None })
    }
}

/// The Ragdoll Templates (ARMO BMCT) of the armour in `worn`, in that order, each once.
pub fn worn_templates(world: Option<&ActorWorld>, worn: &[FormId]) -> Vec<String> {
    let Some(world) = world else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for t in worn.iter().filter_map(|a| world.actors.armors.get(a)?.ragdoll_template.clone()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    out
}

/// The player's third-person rig while it lies as a ragdoll (`death_cam.rs`): the rig of
/// reference [`fnv_sim::FormId::PLAYER_REF`], on the rig's root.
#[derive(Component, Clone)]
pub struct PlayerRig(pub ActorRig);

/// The rig of a corpse: a placed actor's or the player's.
type AnyRig = AnyOf<(&'static ActorRig, &'static PlayerRig)>;

fn rig_of<'a>((actor, player): (Option<&'a ActorRig>, Option<&'a PlayerRig>)) -> &'a ActorRig {
    actor.or(player.map(|p| &p.0)).expect("AnyOf holds one of them")
}

/// A dead actor with a ragdoll (on the actor's root, next to its [`ActorRig`]).
#[derive(Component)]
#[cfg_attr(test, derive(Default))]
pub struct Corpse {
    pub data: Arc<Ragdoll>,
    /// Per ragdoll body, its bone's index in the skeleton.
    bones: Vec<usize>,
    /// Per skeleton node, the ragdoll body on it.
    pub(crate) body_of: Vec<Option<usize>>,
    paths: Option<BonePaths>,
    /// The ragdoll is in the physics world.
    pub live: bool,
    /// It died in sight here (`deaths.rs`): a co-op guest moves it to where the host's lies
    /// only while nobody here sees it (`coop::replication::corpses_in`).
    pub fell_here: bool,
    /// The velocity its bodies start with (game units a second, game space): a knockdown's
    /// shove (`knockouts.rs`); used once.
    pub velocity: [f32; 3],
    /// The bones hold the pose the ragdoll went to sleep in.
    settled: bool,
    /// Lying asleep, each of its bones was measured against the ground, their cells all loaded.
    measured: bool,
    lifts: u8,
    /// How often severed parts of it that fell through the ground were put back over it
    /// ([`raise_severed`]), at most [`MAX_LIFTS`] times.
    part_lifts: u8,
    /// Seconds left of the speed cap after it started again lifted or set down
    /// ([`LIFTED_TIME`]).
    capped: f32,
    /// Shown dead without its ragdoll: by the death handling (`deaths.rs`, `knockouts.rs`,
    /// when it did not fall: its death pose, or laid on its back), or by [`show_unbuilt`].
    /// Cleared when its ragdoll starts (the ragdoll has the pose from then on).
    pub laid_out: bool,
    /// Its ragdoll has been in the world and posed its bones.
    ragdolled: bool,
    /// Seconds it has been nearly still.
    calm: f32,
    /// The bones' poses at the start of the current calm window ([`CALM_WINDOW`]), and
    /// the seconds since.
    since: Vec<Option<Iso>>,
    window: f32,
    /// Its last windows' poses, for whether it is going nowhere (`calm::Past`).
    past: calm::Past,
    /// Seconds awake since it started or was roused, and what woke it (which time limit
    /// it has).
    awake: f32,
    woken: Woken,
    /// Its settle before it is held at rest, while it settles.
    settle: Option<Settle>,
    /// #2083's probe: the frames a hit's shove struck it since it started or was roused
    /// (the killing hit's included), and what it touched when its settle began (whole
    /// ragdoll, then its fastest-turning body: `RagdollContacts::summary`).
    hits: u32,
    settle_contacts: Option<(fnv_phys::RagdollContacts, String)>,
    /// Where the player was when its ragdoll was put in the world: the physics space and
    /// worldspace (`PhysState::space`, `PhysState::worldspace`). Its bodies stay in the
    /// world for a moment after the player travels, and are measured against the new
    /// place's ground at the same x and y until it is set aside; it is not built again
    /// until the player is back there ([`same_place`], #2753).
    place: Option<(nvf_play::phys::cells::Space, u32)>,
    /// Its ragdoll was put back at rest in its stored pose and has not been roused since.
    put_back: bool,
    /// Lying still: where its skeleton's root stood when its bones were last written from
    /// its resting pose ([`lie_still`]). `None` while it moves.
    laid_at: Option<Affine3A>,
}

/// Whether a ragdoll put in the world at `built` (space, worldspace) is in the place the
/// player is in now (`here`). One built in another place (an interior's corpse while the
/// player has just stepped outside) is set aside, its resting pose kept for its return,
/// and is not checked against this place's terrain: the Silver Rush's corpses, 290 units
/// below Freeside's land at their x and y, were read as fallen through and lifted 318
/// units, and lay at the ceiling when the player came back in [observed: player report
/// ed1c6222, build 0.9.2, #2753]. One with no place recorded counts as here.
pub(crate) fn same_place(built: Option<(nvf_play::phys::cells::Space, u32)>, here: (nvf_play::phys::cells::Space, u32)) -> bool {
    built.is_none_or(|b| b == here)
}

/// What set a ragdoll moving, for its time limit.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Woken {
    /// A death, a knockdown, a blast, a drop from the grab: [`MAX_AWAKE`] (or
    /// [`MAX_AWAKE_CROWDED`]).
    #[default]
    Fresh,
    /// A hit's shove on a corpse at rest: [`MAX_AWAKE_SHOVED`].
    Shoved,
}

/// A ragdoll settling before it is held at rest ([`settle_time`]).
#[derive(Clone, Copy, Debug)]
struct Settle {
    /// Seconds settled, and how long the settle is.
    elapsed: f32,
    length: f32,
    /// It began because the ragdoll was calm ([`CALM_TIME`]), not at its time limit.
    calm: bool,
    /// It began at [`MAX_AWAKE_CROWDED`].
    crowded: bool,
    /// The fastest bone's net speed and spin (game units and radians per second) over the
    /// last calm window when it began.
    from: (f32, f32),
}

/// The bones as they are drawn this frame: each body between where it was before the last
/// physics step and where it is after it, by the share of a step the clock has gone since
/// (`PhysState::draw_alpha`), as the characters are drawn (`PhysState::npc_drawn_feet`).
/// The pose before the step is the one the physics world kept at its start
/// (`fnv_phys::drawn`), exact however many steps the frame ran; a body built again (set at
/// rest, roused, lifted) or one that went further than `fnv_phys::DRAWN_JUMP` in the step
/// is drawn where it is.
///
/// The physics steps 60 times a second of the game's clock. With that clock slowed (VATS
/// mode's shots, a kill camera at an eighth) a step comes every few frames, and a corpse
/// drawn at its bodies' own poses fell in jerks [observed: the fork owner's playtest
/// 2026-11-10, "ragdolls skip frames/jitter when falling after being killed"]. The bodies
/// still fall at the world's slowed speed.
fn drawn_bones(phys: &PhysState, id: u32) -> Option<Vec<Option<BodyState>>> {
    phys.world.drawn_ragdoll_nodes(id, phys.draw_alpha())
}

impl Corpse {
    /// Per ragdoll body, its bone's index in the skeleton (`crate::dismember` cuts by it).
    pub fn body_bones(&self) -> &[usize] {
        &self.bones
    }

    /// One of `n` ragdoll bodies, not in the physics world.
    #[cfg(test)]
    pub(crate) fn with_bones(n: usize) -> Corpse {
        Corpse { bones: vec![0; n], ..Default::default() }
    }

    /// Its ragdoll is not built again, and it is shown dead without it: it fell through the
    /// ground too often, its pose was torn apart, or it could not be built. Not one waiting
    /// for the ground under it, or set aside while the player is in another place.
    pub fn given_up(&self) -> bool {
        !self.live && self.laid_out && self.lifts > MAX_LIFTS
    }

    /// Drawn dead with a resting pose to lie in ([`Ragdolls::lies_at`]): [`lie_still`]
    /// shows it there until its ragdoll is put back.
    pub(crate) fn lies_as_it_lay(&mut self) {
        self.ragdolled = true;
        self.laid_out = false;
    }

    /// A new pose can arrive without the actor's root moving. Write the bones
    /// again even then, and discard the launch of the fall that just ended.
    pub(crate) fn placed_by_host(&mut self) {
        self.live = false;
        self.laid_at = None;
        self.velocity = [0.0; 3];
    }

    /// One whose ragdoll (of no bodies) is in the world.
    #[cfg(test)]
    pub(crate) fn in_the_world() -> Corpse {
        Corpse { live: true, ..Default::default() }
    }

    /// Drop its ragdoll for good, as a build that fails does.
    #[cfg(test)]
    pub(crate) fn give_up(&mut self) {
        self.live = false;
        self.laid_out = true;
        self.lifts = MAX_LIFTS + 1;
    }
}

pub struct RagdollPlugin;

impl Plugin for RagdollPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Ragdolls>()
            .add_systems(Update, (move_bodies, pose).chain().after(nvf_play::PlaySet::Physics).run_if(resource_exists::<PhysState>))
            .add_systems(Update, lie_still.after(crate::residents::drive).after(crate::locomotion::drive).after(pose))
            .add_systems(PostUpdate, start.after(bevy::transform::TransformSystems::Propagate).run_if(resource_exists::<PhysState>))
            .add_systems(Last, report);
        nvf_play::save::add_save_hook(app, saved::SAVE_HOOK);
        app.world_mut().resource_mut::<Ragdolls>().fail = forced_failures(std::env::var("NVF_PLAY_TEST_RAGDOLL_FAIL").ok().as_deref());
        app.world_mut().resource_mut::<Ragdolls>().probe_on = std::env::var("NVF_PLAY_TEST_RAGDOLL_PROBE").is_ok_and(|v| v == "1");
    }
}

/// The references named by the test aid `NVF_PLAY_TEST_RAGDOLL_FAIL` (FormIDs in hex,
/// `0x` optional, separated by commas): their ragdoll builds are refused, so a smoke run
/// can show a corpse whose ragdoll failed (#2347). Unreadable entries are left out.
pub(crate) fn forced_failures(aid: Option<&str>) -> HashSet<u32> {
    aid.into_iter()
        .flat_map(|v| v.split(','))
        .filter_map(|s| {
            let s = s.trim();
            u32::from_str_radix(s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s), 16).ok()
        })
        .collect()
}

/// How a corpse whose ragdoll will not be built is shown dead (#2347).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unbuilt {
    /// The death handling already shows it dead without one (`deaths.rs`, `knockouts.rs`:
    /// dead when drawn, or its ground not loaded): left as it is.
    AsShown,
    /// Its death pose: from its first frame (a fresh death: it falls), or at its end.
    DeathPose { from_start: bool },
    /// Laid on its back about its feet.
    OnItsBack,
    /// Its bones keep the pose its ragdoll last gave them (where it last lay, lifted above
    /// the ground by [`pose`]).
    AsItLay,
}

/// A corpse whose ragdoll will not be built (its build panicked or made no body, or it fell
/// through the terrain more than [`MAX_LIFTS`] times) is shown dead as an actor without a
/// ragdoll is in `deaths.rs` [design, #2347]: its death pose, else laid on its back. Before,
/// a fresh death kept the last frame of the clip it was playing, standing (a legionary
/// killed running stood in his run, issue #2347). A corpse whose bones its ragdoll already
/// posed is lying: its death pose at its end, else the pose it lay in. `laid_out`: the
/// death handling already shows it dead without one; `ragdolled`: its ragdoll posed it.
pub(crate) fn unbuilt(laid_out: bool, ragdolled: bool, has_death_pose: bool) -> Unbuilt {
    match (laid_out, ragdolled, has_death_pose) {
        (true, ..) => Unbuilt::AsShown,
        (false, false, true) => Unbuilt::DeathPose { from_start: true },
        (false, false, false) => Unbuilt::OnItsBack,
        (false, true, true) => Unbuilt::DeathPose { from_start: false },
        (false, true, false) => Unbuilt::AsItLay,
    }
}

/// Show corpse `c` of actor `id` dead without its ragdoll ([`unbuilt`]), once: its
/// [`Dying`] gets its death clip (`deaths.rs`' choice), or its root `t` is laid on its back.
/// Returns what was done, for the log; `None` when it was already shown so.
pub(crate) fn show_unbuilt(c: &mut Corpse, dying: Option<&mut Dying>, lo: Option<&crate::locomotion::Locomotion>, t: &mut Transform, id: u32) -> Option<Unbuilt> {
    let clip = crate::deaths::death_clip(lo, id);
    let how = unbuilt(c.laid_out, c.ragdolled, clip.is_some());
    c.laid_out = true;
    match how {
        Unbuilt::AsShown => return None,
        Unbuilt::DeathPose { from_start } => {
            if let Some(d) = dying {
                d.clip = clip;
                d.t = if from_start { 0.0 } else { crate::deaths::END };
            }
        }
        Unbuilt::OnItsBack => crate::deaths::lay_on_back(t),
        Unbuilt::AsItLay => {}
    }
    Some(how)
}

/// A bone's world transform (Bevy space, any uniform scale) as a game-space pose.
pub(crate) fn game_iso(a: &Affine3A) -> Iso {
    let col = |c: bevy::math::Vec3A| Vec3::from(space::to_game(Vec3::from(c))).normalize_or_zero();
    let (x, y, z) = (col(a.matrix3.x_axis), col(a.matrix3.y_axis), col(a.matrix3.z_axis));
    Iso { translation: space::to_game(Vec3::from(a.translation)), rotation: [x.x, y.x, z.x, x.y, y.y, z.y, x.z, y.z, z.z] }
}

/// A game-space pose with a uniform scale as a world transform (Bevy space).
pub(crate) fn bevy_affine(translation: [f32; 3], r: &[f32; 9], scale: f32) -> Affine3A {
    let col = |j: usize| space::to_bevy([r[j], r[3 + j], r[6 + j]]) * scale;
    Affine3A::from_cols(col(0).into(), col(1).into(), col(2).into(), space::to_bevy(translation).into())
}

fn iso_of(b: &BodyState) -> Iso {
    Iso { translation: b.translation, rotation: b.rotation }
}

/// The body part each ragdoll body reports when hit: the part whose bone chain holds the
/// body's bone or the nearest bone above it, else the torso's, else none.
pub(crate) fn body_parts(rig: &ActorRig, corpse: &Corpse, limbs: Option<&LimbRig>) -> Vec<u8> {
    let Some(limbs) = limbs else { return Vec::new() };
    let part_of = |node: usize| limbs.chains.iter().find(|(_, _, chain, _)| chain.contains(&rig.nodes[node])).map(|c| c.0);
    let torso = limbs.chains.iter().find(|c| c.1 == Limb::Torso).map(|c| c.0);
    corpse
        .bones
        .iter()
        .map(|&b| {
            let mut i = Some(b);
            while let Some(n) = i {
                if let Some(p) = part_of(n) {
                    return p;
                }
                i = rig.skel.parents.get(n).copied().flatten();
            }
            torso.unwrap_or(fnv_phys::actors::WHOLE)
        })
        .collect()
}

/// What [`start`] reads of a corpse.
type Waiting = (
    Entity,
    AnyRig,
    &'static mut Corpse,
    Option<&'static mut Dying>,
    Option<&'static LimbRig>,
    &'static InheritedVisibility,
    Option<&'static crate::locomotion::Locomotion>,
    &'static mut Transform,
);

/// Put waiting corpses' ragdolls in the world where the ground is loaded, and pass on
/// the frame's shoves.
fn start(
    mut phys: ResMut<PhysState>,
    mut ragdolls: ResMut<Ragdolls>,
    mut pushes: MessageReader<ActorPush>,
    mut corpses: Query<Waiting>,
    globals: Query<&GlobalTransform>,
    visual_base: Option<Res<crate::codemod_visual::BaseGlobals>>,
    (staged, script, combat): (crate::world::StagedHold, Option<Res<nvf_play::script::ScriptState>>, Option<Res<nvf_play::combat::Combat>>),
) {
    let game = script.as_deref().and_then(|s| s.rt.as_ref()).map(|rt| &rt.game);
    let global = |entity| visual_base.as_deref().and_then(|poses| poses.get(entity))
        .or_else(|| globals.get(entity).ok());
    let just_moved = std::mem::take(&mut ragdolls.just_moved);
    let mut placed = HashSet::new();
    for (entity, any, mut c, mut dying, limbs, vis, lo, mut t) in &mut corpses {
        // Placed actors only: the player's body (`death_cam.rs`) has no death pose here.
        let actor = any.0.is_some();
        let rig = rig_of(any);
        if c.live || !vis.get() || just_moved.contains(&rig.reference) {
            continue;
        }
        // Set aside in another place (`pose`): built again only once the player is back
        // there, not against this place's ground at the same x and y (#2753).
        if !same_place(c.place, (phys.space, phys.worldspace)) {
            continue;
        }
        // Drawn ahead behind a seamless door: this physics world is not its place's, and has
        // no ground there. It waits until the player is through the door (#10151).
        if crate::world::in_staged_place(&staged, entity) {
            continue;
        }
        if c.lifts > MAX_LIFTS {
            // Fallen through the terrain once too often (`pose`): shown dead without it.
            if actor && !c.laid_out {
                let why = format!("fell through the ground more than {MAX_LIFTS} times");
                unbuilt_now(&mut ragdolls, &mut c, dying.as_deref_mut(), lo, &mut t, rig.reference, &why);
            }
            continue;
        }
        let Some(root) = global(rig.nodes[0]) else { continue };
        let scale = root.affine().matrix3.x_axis.length();
        let stored = ragdolls.rest.get(&rig.reference).filter(|s| s.len() == c.bones.len());
        let nodes: Option<Vec<Iso>> = match stored {
            Some(s) => s.iter().copied().collect(),
            None => c.bones.iter().map(|&b| global(rig.nodes[b]).map(|g| game_iso(&g.affine()))).collect(),
        };
        // A body is drawn its rest gap below its character's feet (`drawn_sink`), in the
        // ground's contact shell: its ragdoll starts at the character's height, clear of
        // that shell, or it never settles.
        let lift = if stored.is_some() { 0.0 } else { phys.ragdoll_raise_of(rig.reference) };
        let nodes = nodes.map(|n| n.into_iter().map(|mut i| { i.translation[2] += lift; i }).collect::<Vec<_>>());
        let Some(mut nodes) = nodes.filter(|n| !n.is_empty()) else { continue };
        // The joints dismemberment cut: those this physics world knows of, and for a pose
        // kept those of the parts the game's record has severed. The world does not know
        // them for a corpse from a save or one left in another world (#10272).
        let mut cut = phys.world.ragdoll_cut(rig.reference);
        if let (true, Some(actor), Some(game), Some(combat)) = (stored.is_some(), any.0, game, combat.as_deref()) {
            for (_, bodies) in crate::dismember::severed_bodies(game, combat, actor, &c, limbs) {
                cut.extend(cut_joints(&c.data, &bodies));
            }
            cut.sort_unstable();
            cut.dedup();
        }
        let apart = cut_parts(&c.data, &cut);
        // Moved by a script: placed there part by part, now that its parts are known.
        let to = stored.and_then(|_| ragdolls.moved_to(rig.reference));
        if let Some(to) = to {
            let whole: Vec<Option<Iso>> = nodes.iter().copied().map(Some).collect();
            nodes = moved_pose(&whole, &apart, to).into_iter().flatten().flatten().collect();
        }
        let trunk: Vec<Iso> = bodies_of(&apart, 0).into_iter().filter_map(|i| nodes.get(i).copied()).collect();
        let first = trunk.first().unwrap_or(&nodes[0]).translation;
        if !phys.ready_at(first) {
            // No physics under it yet: a fresh corpse left to its ragdoll is laid down
            // until it loads, not held standing (#9144); it is built from that pose then.
            if actor && waits_unloaded(c.laid_out, c.ragdolled, stored.is_some()) {
                if let Some(how) = show_unbuilt(&mut c, dying.as_deref_mut(), lo, &mut t, rig.reference) {
                    ragdolls.waited += 1;
                    let p = first;
                    info!("ragdoll: actor {:08X}: no physics under it at ({:.0}, {:.0}, {:.0}) yet; shown dead without its ragdoll until it loads: {}", rig.reference, p[0], p[1], p[2], unbuilt_label(how));
                }
            }
            continue;
        }
        // Taken out of the world still falling: it goes on falling, and is not laid at
        // rest in a pose in the air (#6140).
        let falling = stored.is_some() && ragdolls.falling.contains_key(&rig.reference);
        // A pose its ragdoll gave it (falling, a save's too, or lifted out of the ground) or
        // its death pose: torn apart, it is not built.
        if actor && (stored.is_none() || falling) {
            let poses: Vec<Option<Iso>> = nodes.iter().copied().map(Some).collect();
            if let Some((j, gap)) = fnv_phys::ragdoll::widest_joint_gap(&c.data, scale, &cut, &poses).filter(|g| g.1 > TORN_GAP * scale.max(1.0)) {
                ragdolls.forget(rig.reference);
                phys.world.remove_ragdoll(rig.reference);
                c.lifts = MAX_LIFTS + 1;
                // Not the pose it last lay in (torn, maybe in the air): its death pose, or
                // on its back, where its actor stands.
                c.ragdolled = false;
                let why = format!("its pose is torn apart (joint {j}'s pivots {gap:.0} units apart)");
                unbuilt_now(&mut ragdolls, &mut c, dying.as_deref_mut(), lo, &mut t, rig.reference, &why);
                continue;
            }
        }
        // A pose from the host is the host's to judge: it is taken as it is.
        let from_host = stored.is_some() && ragdolls.from_host.contains(&rig.reference);
        // Its severed parts lie where they lie: each is measured and moved by itself.
        // One a script put somewhere falls from there, and did not lie on the ground there yet.
        let (nodes, dropped) = if falling && to.is_none() && !from_host { set_down(&mut phys, rig.reference, nodes, &apart) } else { (nodes, false) };
        // A saved pose lifted out of the ground starts awake, to come down onto it: held at
        // rest it would hover where it was lifted to. So does a designer's pose on a
        // skeleton its reading was not checked on (`settle_from_stored`, #3408): held, the
        // Capital Wasteland's dead brahmin at Arefu hung in the air upside down.
        let settle = stored.is_some() && ragdolls.settle_from_stored.contains(&rig.reference);
        let at_rest = stored.is_some() && !settle && !falling;
        // What it lay on is gone (a save loaded without it, a floor taken away meanwhile):
        // it falls. Not one a designer hung there. Its severed parts carry nothing.
        let hangs = at_rest && !from_host && !ragdolls.designed.contains(&rig.reference) && nothing_under(&mut phys, &trunk);
        let at_rest = at_rest && !hangs;
        let (nodes, lifted) = if from_host { (nodes, false) } else { out_of_terrain(&mut phys, rig.reference, &c, nodes, &apart, stored.is_some() && !dropped && to.is_none(), at_rest) };
        let parts = body_parts(rig, &c, limbs);
        if hangs {
            info!("ragdoll: actor {:08X}: nothing within {GONE_UNDER:.0} units under where it lay: it falls", rig.reference);
        }
        let asleep = at_rest && !lifted;
        if settle && !lifted {
            info!("ragdoll: actor {:08X} starts awake from the pose its reference stores, to settle: a skeleton the stored poses' reading was not checked on", rig.reference);
        }
        let velocity = std::mem::take(&mut c.velocity);
        // The pose can precede the visual and its initial throw.
        let velocity = if from_host { [0.0; 3] } else { velocity };
        let start = RagdollStart { form_id: rig.reference, ragdoll: &c.data, scale, nodes: &nodes, velocity, parts: &parts, asleep };
        phys.world.keep_ragdoll_cuts(rig.reference, &cut);
        // Bad ragdoll data that breaks the physics build (a panic, caught), or the test aid
        // refusing it: this corpse is shown dead without it, logged once (`lifts` past the
        // limit stops the retries: a panicking build is not tried again every frame).
        let built = if ragdolls.fail.contains(&rig.reference) {
            Err("refused by the test aid NVF_PLAY_TEST_RAGDOLL_FAIL".to_string())
        } else {
            guarded(|| Ok(phys.world.add_ragdoll(&start))).map_err(|e| e.to_string())
        };
        let r = match built {
            Ok(r) => r,
            Err(e) => {
                warn!("ragdoll: actor {:08X}: not built ({e})", rig.reference);
                phys.world.remove_ragdoll(rig.reference);
                c.lifts = MAX_LIFTS + 1;
                if to.is_some() {
                    ragdolls.forget(rig.reference);
                }
                if actor {
                    unbuilt_now(&mut ragdolls, &mut c, dying.as_deref_mut(), lo, &mut t, rig.reference, "not built");
                }
                continue;
            }
        };
        debug!("ragdoll: actor {:08X}: {} bodies, {} joints, {} self-collision pairs{}{}", rig.reference, r.bodies, r.joints, r.self_pairs, if asleep { ", put back at rest" } else { "" }, if r.errors.is_empty() { String::new() } else { format!(", {} shape errors", r.errors.len()) });
        if r.bodies == 0 {
            phys.world.remove_ragdoll(rig.reference);
            c.lifts = MAX_LIFTS + 1;
            if to.is_some() {
                ragdolls.forget(rig.reference);
            }
            if actor {
                let why = format!("no body built ({} shape errors)", r.errors.len());
                unbuilt_now(&mut ragdolls, &mut c, dying.as_deref_mut(), lo, &mut t, rig.reference, &why);
            }
            continue;
        }
        c.live = true;
        c.put_back = asleep;
        if from_host {
            placed.insert(rig.reference);
        }
        c.place = Some((phys.space, phys.worldspace));
        // Its sinking is logged again for this start (`note_sinking`).
        ragdolls.sank.remove(&rig.reference);
        c.ragdolled = true;
        c.laid_out = false;
        c.settled = false;
        c.calm = 0.0;
        c.since.clear();
        c.past.clear();
        c.window = 0.0;
        c.awake = 0.0;
        c.woken = Woken::Fresh;
        c.settle = None;
        c.hits = 0;
        c.settle_contacts = None;
        // (Parts drawn together by a script's move can touch, too.)
        c.capped = if lifted || dropped || c.lifts > 0 || to.is_some() && part_count(&apart) > 1 { LIFTED_TIME } else { 0.0 };
        if falling {
            // Until it comes to rest (`pose`): where it starts is no pose it rests in, and one a
            // script moved was kept whole, not as it was placed.
            ragdolls.falling.insert(rig.reference, Falling::On);
            ragdolls.rest.insert(rig.reference, nodes.iter().copied().map(Some).collect());
        } else {
            ragdolls.falling.remove(&rig.reference);
        }
        if let Some(m) = ragdolls.calm.get_mut(&rig.reference) {
            m.wake_breakers.clear();
            m.wake_longest = 0.0;
        }
        if asleep {
            ragdolls.restored += 1;
        } else {
            ragdolls.started += 1;
        }
        // The ragdoll has the pose from here on.
        if let Some(mut d) = dying {
            d.clip = None;
        }
    }
    for p in pushes.read() {
        // A hit already accounted for in this placement must not launch it
        // again. Later hits still wake it normally.
        if placed.contains(&p.form_id) {
            continue;
        }
        let at_rest = phys.world.ragdoll_asleep(p.form_id);
        if phys.world.push_ragdoll(p.form_id, p.point, p.dv) {
            ragdolls.pushes += 1;
            ragdolls.shoved.insert(p.form_id);
            if at_rest {
                ragdolls.shoved_at_rest.insert(p.form_id);
            }
        }
    }
}

/// Whether a corpse whose ragdoll waits for physics under it is laid down meanwhile
/// ([`show_unbuilt`]) [design, #9144]: one the death handling left to its ragdoll
/// (`deaths.rs` found its ground loaded, `laid_out` false) that its ragdoll never posed and
/// that has no resting pose to be put back in. Killed out where physics is not loaded
/// (outdoors the player's square and one ring, `nvf_play::phys::cells::RADIUS`, while
/// actors are drawn and shot further out), such a corpse kept the pose it died in,
/// standing, until the player came near (player report R-GUZKVBD6). It is laid down in
/// its death pose from its first frame, or on its back; once physics loads [`start`]
/// builds its ragdoll from that pose, as for any corpse `deaths.rs` laid out. A corpse
/// already shown dead, or that its ragdoll posed (set aside where it lay), is left as it is.
pub(crate) fn waits_unloaded(laid_out: bool, ragdolled: bool, stored: bool) -> bool {
    !laid_out && !ragdolled && !stored
}

/// How [`show_unbuilt`] showed a corpse, for the log.
fn unbuilt_label(how: Unbuilt) -> &'static str {
    match how {
        Unbuilt::DeathPose { from_start: true } => "its death pose, from its first frame",
        Unbuilt::DeathPose { from_start: false } => "its death pose, at its end",
        Unbuilt::OnItsBack => "laid on its back",
        Unbuilt::AsItLay | Unbuilt::AsShown => "the pose it last lay in",
    }
}

/// [`show_unbuilt`] with its log line and count.
fn unbuilt_now(ragdolls: &mut Ragdolls, c: &mut Corpse, dying: Option<&mut Dying>, lo: Option<&crate::locomotion::Locomotion>, t: &mut Transform, id: u32, why: &str) {
    let Some(how) = show_unbuilt(c, dying, lo, t, id) else { return };
    ragdolls.unbuilt += 1;
    info!("ragdoll: actor {id:08X}: {why}; shown dead without it: {}", unbuilt_label(how));
}

/// How far under a resting body something must be to carry it, game units: past the height
/// of a heap of corpses, whose lower ones may not be back yet [design, #10151].
const GONE_UNDER: f32 = 100.0;

/// Whether a corpse about to be put back at rest in the pose `nodes` has nothing within
/// [`GONE_UNDER`] under any of its bodies: no terrain, no collision, no water. `false`
/// while a cell that near it is not loaded, whose collision may be what carries it.
fn nothing_under(phys: &mut PhysState, nodes: &[Iso]) -> bool {
    nodes.iter().all(|n| {
        let p = n.translation;
        if !phys.ready_near(p, GONE_UNDER) || phys.world.water_surface_for(p).is_some_and(|z| z > p[2] - GONE_UNDER) {
            return false;
        }
        // The terrain by its height: a bone a little under its mesh is over nothing for a ray.
        if phys.terrain_z(p[0], p[1]).is_some_and(|z| z > p[2] - GONE_UNDER) {
            return false;
        }
        let filter = fnv_phys::world::Filter { exclude_layers: fnv_phys::layers::object_ignores(), ..Default::default() };
        phys.ray([p[0], p[1], p[2] + LIFT_ABOVE], [0.0, 0.0, -1.0], LIFT_ABOVE + GONE_UNDER, filter).is_none()
    })
}

/// The bodies of part `part` of a ragdoll (`parts`: `fnv_phys::ragdoll::cut_parts`).
fn bodies_of(parts: &[usize], part: usize) -> Vec<usize> {
    parts.iter().enumerate().filter(|(_, &p)| p == part).map(|(i, _)| i).collect()
}

/// How many parts a ragdoll is in: 1 for an uncut one.
fn part_count(parts: &[usize]) -> usize {
    parts.iter().max().map_or(0, |&p| p + 1)
}

/// How far part `part` of a ragdoll in the pose `pose` rises until each of its bodies is
/// [`LIFT_ABOVE`] over the ground at its own x, y (`nvf_play::phys::sinking::rise_over`).
fn rise(phys: &mut PhysState, pose: &[Option<Iso>], parts: &[usize], part: usize) -> f32 {
    let points: Vec<[f32; 3]> = bodies_of(parts, part).into_iter().filter_map(|i| pose.get(i).copied().flatten()).map(|n| n.translation).collect();
    nvf_play::phys::sinking::rise_over(&phys.grounds(&points), LIFT_ABOVE)
}

/// Put the severed parts in `fallen` of a corpse whose trunk is over the ground (its bones at
/// `nodes`, `parts` their parts) back over their own ground, stopped; the corpse is left as it
/// is, no lift of it counted and nothing built again (#9270). At most [`MAX_LIFTS`] times a
/// corpse: after that a part that keeps falling is left alone, and the corpse's time limit
/// holds it with the rest. Not while the player holds the corpse (its time limit does not run
/// then) nor once it is at rest, when nothing falls any more. Whether any part was moved.
fn raise_severed(phys: &mut PhysState, c: &mut Corpse, id: u32, nodes: &[Option<BodyState>], parts: &[usize], fallen: &[Fallen]) -> bool {
    if c.part_lifts >= MAX_LIFTS || phys.world.ragdoll_held(id) || phys.world.ragdoll_asleep(id) {
        return false;
    }
    let pose: Vec<Option<Iso>> = nodes.iter().map(|b| b.as_ref().map(iso_of)).collect();
    let mut raised = false;
    for f in fallen {
        let up = rise(phys, &pose, parts, f.part);
        if phys.world.raise_ragdoll_bodies(id, &bodies_of(parts, f.part), up) > 0 {
            raised = true;
            info!("ragdoll: actor {id:08X}: a severed part of it under the ground at ({:.0}, {:.0}, {:.0}), terrain z {:.0}: put back above it", f.at[0], f.at[1], f.at[2], f.terrain);
        }
    }
    c.part_lifts += u8::from(raised);
    raised
}

/// A falling corpse's pose ([`Ragdolls::falling`]) whose every bone is more than
/// [`DROP_GAP`] over what stands at its own x, y (the terrain, or a rock or foundation on
/// it: `PhysState::surface_over`), moved straight down until the one nearest its ground is
/// [`LIFT_ABOVE`] over it; each part dismemberment cut apart (`parts`) by itself. Outdoors
/// only (no terrain indoors). Returns the pose and whether any of it moved.
fn set_down(phys: &mut PhysState, id: u32, mut nodes: Vec<Iso>, parts: &[usize]) -> (Vec<Iso>, bool) {
    let mut moved = false;
    for part in 0..part_count(parts) {
        let bodies = bodies_of(parts, part);
        let points: Vec<[f32; 3]> = bodies.iter().filter_map(|&i| nodes.get(i)).map(|n| n.translation).collect();
        let grounds = phys.grounds(&points);
        let Some((down, onto)) = drop_onto(&grounds) else { continue };
        let what = if part == 0 { "" } else { " (a severed part)" };
        info!("ragdoll: actor {id:08X} was falling when its ground unloaded: set down {down:.0} units onto {onto}{what}");
        for i in bodies {
            if let Some(n) = nodes.get_mut(i) {
                n.translation[2] -= down;
            }
        }
        moved = true;
    }
    (nodes, moved)
}

/// How far a pose whose every bone is more than [`DROP_GAP`] over its own ground comes down
/// to have the nearest one [`LIFT_ABOVE`] over it, and onto what; `None` for one lower.
fn drop_onto(grounds: &[Ground]) -> Option<(f32, &str)> {
    let nearest = grounds.iter().min_by(|a, b| (a.z - a.top).total_cmp(&(b.z - b.top)))?;
    let over = nearest.z - nearest.top;
    (over.is_finite() && over > DROP_GAP).then_some((over - LIFT_ABOVE, nearest.onto.as_str()))
}

/// A ragdoll about to start with a body's centre under the terrain at its own x, y, and
/// nothing other than the terrain under that body or its lowest body (a floor built below
/// the surface), is lifted whole until every such centre is `START_CLEARANCE` over what
/// stands there (`PhysState::lift_from_under`): started under it, the two-sided terrain
/// mesh pushed it down and it fell through. Corpses a new game lays out
/// (`Game::starts_dead`) are drawn at their reference's position, which can lie under the
/// ground: the leveled spawns' invisible `nvvoid` placeholders (Health 0, scale 0.1) at
/// the spots players' logs named started 3 and 360 units under it [observed: smoke
/// sinking-corpse-bighorner-spot, sinking-corpse-radscorpion-spot, 2026-11-18, issue
/// #2753] [design, #2753: lifted before the start rather than caught after the fall]. A
/// saved pose (`stored`: one a designer left, `XRGD`, or where it lay before) is lifted only
/// when a centre is more than `SANK_NOTE` under: authored against the stored ground, a
/// joint a few units under the smoothed terrain (#2149) is not a body under the ground.
/// A pose not under the terrain whose lowest body stands on nothing under a fixed surface
/// just over it (a road deck the navmesh runs under: Grub n' Gulp's HighwayEndCap01, #6651)
/// is lifted the same way onto that surface (`PhysState::lift_onto_deck`), with the same
/// depth for a saved pose.
/// Each part dismemberment cut apart (`parts`) is lifted by itself: a severed head in the
/// ground does not lift the corpse (#9270). Nor does it wake one about to be put back at
/// rest (`at_rest`): its severed parts stay where they came to rest, in the ground too, as
/// they do while it lies there ([`raise_severed`]), unless its trunk is lifted.
/// Returns the pose and whether any of it was lifted.
fn out_of_terrain(phys: &mut PhysState, id: u32, c: &Corpse, mut nodes: Vec<Iso>, parts: &[usize], stored: bool, at_rest: bool) -> (Vec<Iso>, bool) {
    use nvf_play::phys::sinking::SANK_NOTE;
    let min_depth = if stored { SANK_NOTE } else { 0.0 };
    let mut lifted = false;
    for part in 0..part_count(parts) {
        // The trunk is part 0.
        if at_rest && part > 0 && !lifted {
            break;
        }
        let points: Vec<(usize, [f32; 3])> = bodies_of(parts, part).into_iter().filter_map(|i| nodes.get(i).map(|n| (i, n.translation))).collect();
        let (lift, under) = match phys.lift_from_under(&points, min_depth) {
            Some(lift) => (lift, "the terrain"),
            // Or straddling a road deck the navmesh runs under (#6651, `nvf_play::phys::deck`).
            None => match phys.lift_onto_deck(&points, min_depth) {
                Some(lift) => (lift, "a deck over it"),
                None => continue,
            },
        };
        let i = lift.index;
        let name = c.data.bodies.get(i).and_then(|b| b.object.node.clone()).unwrap_or_else(|| format!("body {i}"));
        info!("ragdoll: actor {id:08X} starts with bone {name} {:.0} under {under}: lifted {:.0} units onto {}", lift.under, lift.up, lift.onto);
        for (i, _) in points {
            nodes[i].translation[2] += lift.up;
        }
        lifted = true;
    }
    (nodes, lifted)
}

/// Log, once, a moving corpse's bone sunk under the terrain at its own x, y
/// (`nvf_play::phys::sinking`, #2753): which bone, how deep, how fast, whether the corpse
/// settles, and what the physics world has under it. The fell-through guard in [`pose`]
/// measures the same way since #9270; in a log from before, a `fell through` line with no
/// `sank` line before it is its former reading on a slope, against the terrain under the first
/// bone, not a body under the ground.
fn note_sinking(phys: &mut PhysState, ragdolls: &mut Ragdolls, id: u32, c: &Corpse, nodes: &[Option<BodyState>], first: [f32; 3]) {
    use nvf_play::phys::sinking::{deepest_under, GROUND_RAY_DOWN, GROUND_RAY_UP};
    let bones = nodes.iter().enumerate().filter_map(|(i, b)| b.map(|b| (i, b.translation)));
    let Some((i, depth, t)) = deepest_under(bones, |x, y| phys.terrain_z(x, y)) else { return };
    let Some(b) = nodes[i] else { return };
    ragdolls.sank.insert(id);
    let name = c.data.bodies.get(i).and_then(|b| b.object.node.clone()).unwrap_or_else(|| format!("body {i}"));
    let p = b.translation;
    let speed = b.linvel.iter().map(|v| v * v).sum::<f32>().sqrt();
    let state = if c.settle.is_some() { "settling" } else { "moving" };
    let under_first = phys.terrain_z(first[0], first[1]).map_or_else(|| "-".to_string(), |z| format!("{z:.0}"));
    let ground = phys.ground_hits([p[0], p[1], t.max(p[2]) + GROUND_RAY_UP], GROUND_RAY_DOWN, None);
    info!(
        "ragdoll: actor {id:08X} sank: bone {name} at ({:.0}, {:.0}, {:.0}), {depth:.0} under the terrain there (z {t:.0}), speed {speed:.0} units/s (vertical {:.0}), {state}, {:.1} s awake, {} lifts; terrain under its first bone z {under_first}; ground there: {ground}",
        p[0],
        p[1],
        p[2],
        b.linvel[2],
        c.awake,
        c.lifts
    );
}

/// Take the bodies of the dead a script moved to where it put them [design, #6119: the
/// ragdoll stayed where the actor had died, so a body moved out of sight was still drawn
/// there and `player.GetLineOfSight` on it looked there]. The original's body goes along with
/// MoveTo and settles too; after SetPos its position stays where it was put [observed:
/// docs/spec-notes/ragdoll.md §4, observer check 6119-moveto-on-a-corpse]. The
/// pose goes whole and starts again awake, to fall to rest, its severed parts placed by
/// themselves then ([`moved_pose`]; the actor may not be drawn now, and its skeleton not
/// known). A body whose ragdoll has not started yet starts from its bones, where its actor
/// now stands.
pub(crate) fn move_bodies(residents: Option<ResMut<crate::residents::Residents>>, mut phys: ResMut<PhysState>, mut ragdolls: ResMut<Ragdolls>, mut corpses: Query<(AnyRig, &mut Corpse)>) {
    if let Some(mut r) = residents {
        ragdolls.moved.extend(r.bypass_change_detection().take_bodies_moved());
    }
    for (id, to) in std::mem::take(&mut ragdolls.moved) {
        let live = phys.world.ragdoll_nodes(id).filter(|_| !phys.world.has_living_ragdoll(id));
        let pose = live.map(|n| n.iter().map(|b| b.as_ref().map(iso_of)).collect::<Vec<_>>()).or_else(|| ragdolls.rest.get(&id).cloned());
        let Some(pose) = pose.and_then(|p| moved_pose(&p, &[], to)) else { continue };
        phys.world.set_ragdoll_aside(id);
        ragdolls.rest.insert(id, pose);
        ragdolls.from_host.remove(&id);
        // Awake, not held in the pose it lay in somewhere else.
        ragdolls.falling.insert(id, Falling::To(to));
        // Where a designer laid it no more.
        ragdolls.designed.remove(&id);
        ragdolls.just_moved.insert(id);
        for (rig, mut c) in &mut corpses {
            if rig_of(rig).reference == id {
                (c.live, c.settled, c.lifts, c.part_lifts, c.place) = (false, false, 0, 0, None);
            }
        }
        info!("ragdoll: actor {id:08X}: a script moved it: its body goes to ({:.0}, {:.0}, {:.0})", to[0], to[1], to[2]);
    }
}

/// How far from its corpse's trunk a severed part is put at most when a script moves the
/// corpse, game units, their first bodies measured in x and y [design, #10272: the part goes
/// along, as it is a body of the same ragdoll; one that lay far off would else land outside
/// the room the corpse is put in].
const PART_REACH: f32 = 100.0;

/// A body's pose moved to `to`, its parts (`parts`: `fnv_phys::ragdoll::cut_parts`; one
/// when empty) each keeping its shape: the trunk's first body over that point, a severed
/// part as far off it as it lay, at most [`PART_REACH`], and the lowest body of each
/// [`LIFT_ABOVE`] over it. A part far below the trunk so does not raise it (#10272). A pose
/// moved there before comes out the same. `None` for a pose of no bodies.
fn moved_pose(pose: &[Option<Iso>], parts: &[usize], to: [f32; 3]) -> Option<Vec<Option<Iso>>> {
    let of = |part: usize| pose.iter().enumerate().filter(move |(i, _)| parts.get(*i).copied().unwrap_or(0) == part).filter_map(|(_, b)| b.as_ref()).map(|b| b.translation);
    let trunk = of(0).next().or_else(|| pose.iter().flatten().next().map(|b| b.translation))?;
    let by: Vec<[f32; 3]> = (0..part_count(parts).max(1))
        .map(|part| {
            let first = of(part).next().unwrap_or(trunk);
            let low = of(part).map(|t| t[2]).fold(f32::INFINITY, f32::min);
            let off = Vec2::new(first[0] - trunk[0], first[1] - trunk[1]).clamp_length_max(PART_REACH);
            [to[0] + off.x - first[0], to[1] + off.y - first[1], to[2] + LIFT_ABOVE - low]
        })
        .collect();
    let shift = |(i, b): (usize, &Option<Iso>)| {
        let by = by[parts.get(i).copied().unwrap_or(0)];
        b.map(|mut b| {
            b.translation = std::array::from_fn(|k| b.translation[k] + by[k]);
            b
        })
    };
    Some(pose.iter().enumerate().map(shift).collect())
}

/// `NVF_CORPSE_POSE_REST` (on unless `=0`): [`pose`] leaves a corpse at rest alone
/// ([`lies_still`]); `=0`: it reads and judges its bodies in every frame, as before.
fn rest_untouched() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_CORPSE_POSE_REST").is_none_or(|v| v != "0"))
}

/// Whether corpse `c` of actor `id` lies at rest with its bones in that pose already, on
/// ground that is there, and nothing has happened to it since: [`pose`] has nothing to do.
///
/// Held at rest its bodies are fixed and stay where they were when it settled, and every
/// question [`pose`] asks of them got its answer then. What changes one is asked here:
/// a hit or a blast sets it moving and ends its rest (`PhysWorld::is_ragdoll_at_rest`, false
/// too once its bodies are out of the world), the player's grab holds it, the frame after its settle still has that to end (`settle`),
/// a lifted one still has its speed capped, one whose bones lay over cells not loaded yet is
/// still to be measured against the ground (`measured`; `from_host`: not one that lies as the
/// host's game has it), and its place or its trunk's cell can be gone. (The terrain under it
/// comes and goes with the cell.)
fn lies_still(phys: &PhysState, c: &Corpse, id: u32, from_host: bool) -> bool {
    c.settled
        && (c.measured || from_host)
        && c.settle.is_none()
        && c.capped <= 0.0
        && phys.world.is_ragdoll_at_rest(id)
        && !phys.world.ragdoll_held(id)
        && same_place(c.place, (phys.space, phys.worldspace))
        && phys.world.ragdoll_trunk_bone(id).is_some_and(|first| phys.ready_at(first))
}

/// Write the ragdolls' bodies to their bones, and take out of the world the ragdolls
/// whose ground or whose actor is gone.
pub(crate) fn pose(
    time: Res<Time>,
    virt: Res<Time<Virtual>>,
    mut phys: ResMut<PhysState>,
    mut ragdolls: ResMut<Ragdolls>,
    mut corpses: Query<(AnyRig, &mut Corpse, &InheritedVisibility)>,
    globals: Query<&GlobalTransform>,
    (mut transforms, living): (Query<&mut Transform>, Option<Res<crate::codemod_rig::PoweredRigs>>),
) {
    // The physics time stepped since the last frame: none while a menu or a message box
    // holds the world. Counting the frame's time instead, a body killed just before a
    // box opened stood still under it, read as calm and was set at rest standing (#1049).
    let steps = phys.world.steps();
    let last = ragdolls.last_steps.replace(steps);
    let stepped = last.map_or(0, |last| steps.saturating_sub(last));
    let dt = last.map_or(time.delta_secs(), |_| stepped as f32 * phys.world.params.dt);
    // The awake guard counts full-speed time only: under a slowed clock (VATS, a kill
    // camera) a corpse moves on, slowed, until the clock is back, and is not held at rest
    // in the middle of the slow motion [design: the owner, 2026-11-11, make sure it works
    // with the VATS slow motion cutscenes/kill cams and correctly slows down the
    // ragdoll/gore effects until it exits; a kill camera of 8 real seconds at half speed
    // held its corpse at rest 3 game seconds in, observed: smoke vats-kill-cam-slowed-display].
    // Nor does one settle then: none starts, and one settling when the clock slows moves
    // on freely; it settles again once the clock is back.
    let slowed = !virt.is_paused() && virt.relative_speed() < 1.0;
    let probe_on = ragdolls.probe_on;
    let awake_dt = if slowed { 0.0 } else { dt };
    // The fresh ragdolls moving now, youngest first: the first [`FULL_TIME`] of them get
    // [`MAX_AWAKE`], the rest [`MAX_AWAKE_CROWDED`]. By their reference among equals, so
    // the same corpses are picked whatever order the query gives.
    let mut moving: Vec<(f32, u32)> = corpses.iter().filter(|(_, c, _)| c.live && !c.settled && c.woken == Woken::Fresh).map(|(rig, c, _)| (c.awake, rig_of(rig).reference)).collect();
    moving.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let full_time: HashSet<u32> = moving.iter().take(FULL_TIME).map(|m| m.1).collect();
    let mut seen = HashSet::new();
    let untouched = rest_untouched();
    for (rig, mut c, vis) in &mut corpses {
        let rig = rig_of(rig);
        if !c.live {
            continue;
        }
        let id = rig.reference;
        if !vis.get() {
            // Disabled or deleted by a script (a raven cleans itself up): no body is left.
            phys.world.remove_ragdoll(id);
            ragdolls.forget(id);
            c.live = false;
            continue;
        }
        if untouched && lies_still(&phys, &c, id, ragdolls.from_host.contains(&id)) {
            seen.insert(id);
            continue;
        }
        let Some(nodes) = phys.world.ragdoll_nodes(id) else {
            c.live = false;
            continue;
        };
        // Where its trunk is, not a part cut from it: that may lie in another cell.
        let cut = phys.world.ragdoll_cut(id);
        let apart = if cut.is_empty() { vec![0; nodes.len()] } else { cut_parts(&c.data, &cut) };
        let built = || nodes.iter().enumerate().filter_map(|(i, b)| b.map(|b| (i, b.translation)));
        let trunk = built().find(|(i, _)| apart.get(*i) == Some(&0));
        let Some((_, first)) = trunk.or_else(|| built().next()) else { continue };
        if ragdolls.from_host.contains(&id) && !phys.world.ragdoll_asleep(id) {
            ragdolls.from_host.remove(&id);
        }
        let rest = || nodes.iter().map(|b| b.as_ref().map(iso_of)).collect::<Vec<_>>();
        let moved_away = !same_place(c.place, (phys.space, phys.worldspace));
        if moved_away || !phys.ready_at(first) {
            if moved_away {
                info!("ragdoll: actor {id:08X} set aside: the player left the place it lies in (its pose kept)");
            }
            // The ground under it is gone: keep the pose for when it is back.
            ragdolls.keep(id, rest(), phys.world.ragdoll_asleep(id));
            phys.world.set_ragdoll_aside(id);
            c.live = false;
            continue;
        }
        if !ragdolls.sank.contains(&id) && !phys.world.ragdoll_asleep(id) {
            note_sinking(&mut phys, &mut ragdolls, id, &c, &nodes, first);
        }
        // Each bone against the terrain at its own x, y: down a slope the ground lies lower
        // than under the first bone, and a severed head can roll far down it (#9270). A floor
        // under the bone (`PhysState::supported_below`) is no reason to leave it: a corpse
        // that did fall can lie on the buried part of a rock or a foundation. One at rest was
        // measured as it came to rest, or once the cells its bones lie in had loaded, and is
        // again when it moves. One that lies as the host's game has it is the host's to raise.
        let from_host = ragdolls.from_host.contains(&id);
        let asleep = phys.world.ragdoll_asleep(id);
        let rests = asleep && c.settled && c.measured;
        c.measured = rests || asleep && !from_host && nodes.iter().flatten().all(|b| phys.ready_at(b.translation));
        let bones = nodes.iter().enumerate().filter(|_| !rests && !from_host).filter_map(|(i, b)| b.map(|b| (i, b.translation)));
        let under = under_terrain(bones, |x, y| phys.terrain_z(x, y), FELL_THROUGH);
        let fallen = fallen_parts(&under, &apart);
        if let Some(trunk) = fallen.iter().find(|f| f.part == 0) {
            let (at, t) = (trunk.at, trunk.terrain);
            warn!("ragdoll: actor {id:08X} fell through at ({:.0}, {:.0}, {:.0}), terrain z {t:.0}: back above the ground", at[0], at[1], at[2]);
            // From where it last lay when that is known (its pose now may be torn), else
            // from its pose now; its severed parts from where they are now.
            let mut lifted = ragdolls.rest.remove(&id).filter(|r| r.len() == nodes.len()).unwrap_or_else(rest);
            ragdolls.falling.remove(&id);
            for (i, l) in lifted.iter_mut().enumerate().filter(|(i, _)| apart.get(*i).is_some_and(|&p| p != 0)) {
                *l = nodes[i].as_ref().map(iso_of);
            }
            // Lifted so that each bone is above the ground at its own x, y, onto what stands
            // on the terrain there (a rock, a road deck: #6651), not into it; a severed part
            // only when it fell too, and by itself.
            for f in &fallen {
                let up = rise(&mut phys, &lifted, &apart, f.part);
                for i in bodies_of(&apart, f.part) {
                    if let Some(l) = lifted.get_mut(i).and_then(Option::as_mut) {
                        l.translation[2] += up;
                    }
                }
            }
            phys.world.set_ragdoll_aside(id);
            ragdolls.lifted += 1;
            // A sinking after the lift is logged again (`note_sinking`).
            ragdolls.sank.remove(&id);
            c.lifts += 1;
            c.live = false;
            // Start again from the lifted pose (awake): `start` reads the bones. Past the
            // last lift it stays in that pose, above the ground, unless `start` gives it its
            // death pose ([`unbuilt`], #2347).
            let states: Vec<Option<BodyState>> = nodes.iter().zip(&lifted).map(|(b, l)| b.zip(*l).map(|(b, l)| BodyState { translation: l.translation, rotation: l.rotation, ..b })).collect();
            write_bones(rig, &c, &states, &globals, &mut transforms);
            continue;
        }
        seen.insert(id);
        // Only severed parts fell: put back alone, and the bones read again where they are now.
        let raised = !fallen.is_empty() && raise_severed(&mut phys, &mut c, id, &nodes, &apart, &fallen);
        let nodes = if raised { phys.world.ragdoll_nodes(id).unwrap_or(nodes) } else { nodes };
        let rest = || nodes.iter().map(|b| b.as_ref().map(iso_of)).collect::<Vec<_>>();
        let lowest = nodes.iter().flatten().map(|b| b.translation[2]).fold(f32::INFINITY, f32::min);
        if c.capped > 0.0 {
            c.capped -= dt;
            let slowed = phys.world.cap_ragdoll_speed(id, LIFTED_SPEED, LIFTED_SPIN);
            if slowed > 0 {
                debug!("ragdoll: actor {id:08X}: {slowed} bodies slowed to {LIFTED_SPEED} units/s after it started again");
            }
        }
        let now = rest();
        if phys.world.ragdoll_held(id) {
            // Carried by the player's grab: never held at rest (its held body would stop
            // following the crosshair), nor settling; calm and the time limit count again
            // from the drop.
            if c.settle.take().is_some() {
                phys.world.unsettle_ragdoll(id);
            }
            c.settle_contacts = None;
            (c.calm, c.awake, c.window, c.settled, c.woken) = (0.0, 0.0, 0.0, false, Woken::Fresh);
            c.since.clear();
            c.past.clear();
            // Drawn between its steps, as the camera carrying it is.
            let drawn = drawn_bones(&phys, id).unwrap_or_else(|| nodes.clone());
            write_bones(rig, &c, &drawn, &globals, &mut transforms);
            continue;
        }
        let roused = c.settled && !phys.world.ragdoll_asleep(id);
        // A hit or a blast that strikes a settling ragdoll ends its settle
        // (`PhysWorld::push_ragdoll`, `push_dynamic`): it moves again as if roused.
        let struck = c.settle.is_some() && !phys.world.ragdoll_settling(id);
        if roused || struck {
            // Calm from scratch; a hit's shove alone moves it for less long.
            c.put_back = false;
            c.calm = 0.0;
            c.since.clear();
            c.past.clear();
            c.awake = 0.0;
            c.settle = None;
            let shoved = if roused { ragdolls.shoved_at_rest.contains(&id) } else { ragdolls.shoved.contains(&id) };
            c.woken = if shoved { Woken::Shoved } else { Woken::Fresh };
            if roused && shoved {
                ragdolls.shoved_awake += 1;
            }
            c.hits = 0;
            c.settle_contacts = None;
            if let Some(m) = ragdolls.calm.get_mut(&id) {
                m.wake_breakers.clear();
                m.wake_longest = 0.0;
            }
        }
        if ragdolls.shoved.contains(&id) && (roused || !c.settled) {
            c.hits += 1;
        }
        // Put back at rest and not roused: no time of its own passes, however long the frame.
        c.put_back &= phys.world.ragdoll_asleep(id);
        if !c.put_back {
            c.awake += awake_dt;
        }
        c.window += dt;
        if c.since.len() != now.len() {
            (c.since, c.window) = (now, 0.0);
        } else if c.window >= CALM_WINDOW {
            let moved = net_motion(&c.since, &now, c.window);
            let (v, w) = moved.iter().fold((0.0f32, 0.0f32), |m, &(v, w)| (m.0.max(v), m.1.max(w)));
            let reach = phys.world.ragdoll_reach(id);
            let still = calm::all_calm(&moved, &reach);
            let window = c.window;
            let nowhere = c.past.going_nowhere(&now, window, &reach);
            // Before it is judged again: a limb furniture holds off its joint shakes on.
            let freed = phys.world.free_parted_limbs(id);
            if freed > 0 {
                info!("ragdoll: actor {id:08X}: {freed} bodies held off their joints by fixed references pass through them now");
            }
            let seen_calm = ragdolls.calm.entry(id).or_default();
            if !still && c.calm > 0.0 {
                // Which bodies ended the calm spell, for the exit report.
                for (i, &(v, w)) in moved.iter().enumerate().filter(|&(i, &m)| !calm::bone_calm(m, reach.get(i).copied().unwrap_or(f32::INFINITY))) {
                    let name = c.data.bodies.get(i).and_then(|b| b.object.node.clone()).unwrap_or_else(|| format!("body {i}"));
                    *seen_calm.wake_breakers.entry(name.clone()).or_default() += 1;
                    let e = seen_calm.breakers.entry(name).or_default();
                    *e = (e.0 + 1, e.1.max(v), e.2.max(w));
                }
            }
            c.calm = calm::calm_for(c.calm, c.window, still, nowhere);
            (seen_calm.speed, seen_calm.spin) = (v, w);
            (seen_calm.moving, seen_calm.quiet) = (!still, calm::all_under(CALM_QUIET, &moved, &reach));
            let spinner = moved.iter().enumerate().max_by(|a, b| a.1 .1.total_cmp(&b.1 .1)).map(|(i, _)| i);
            seen_calm.spinner = spinner.and_then(|i| c.data.bodies.get(i)).and_then(|b| b.object.node.clone()).unwrap_or_default();
            seen_calm.spinner_index = spinner;
            if probe_on {
                let mover = moved.iter().enumerate().max_by(|a, b| a.1 .0.total_cmp(&b.1 .0)).map(|(i, _)| i);
                seen_calm.mover = mover.and_then(|i| c.data.bodies.get(i)).and_then(|b| b.object.node.clone()).unwrap_or_default();
            }
            seen_calm.longest = seen_calm.longest.max(c.calm);
            seen_calm.wake_longest = seen_calm.wake_longest.max(c.calm);
            (c.since, c.window) = (now, 0.0);
        }
        // Its time limit: a fresh one's depends on how many others move.
        let crowded = c.woken == Woken::Fresh && !full_time.contains(&id);
        let limit = match c.woken {
            Woken::Shoved => MAX_AWAKE_SHOVED,
            Woken::Fresh if crowded => MAX_AWAKE_CROWDED,
            Woken::Fresh => MAX_AWAKE,
        };
        let asleep = phys.world.ragdoll_asleep(id);
        // One asleep needs no limit (the probe tells it): whether each body lies in water was
        // most of what a corpse at rest cost in every frame.
        let limit = if (!asleep || probe_on) && phys.world.ragdoll_in_water(id) { limit.max(MAX_AWAKE_IN_WATER) } else { limit };
        let (last_window, moving, quiet) = ragdolls.calm.get(&id).map_or(((0.0, 0.0), false, true), |m| ((m.speed, m.spin), m.moving, m.quiet));
        let (awake, calm_for) = (c.awake, c.calm);
        // How long calm sets it at rest: sooner for one of a crowd, as its time limit is.
        let calm_needed = calm_time(crowded && limit < MAX_AWAKE_IN_WATER, crowded_calm_sooner());
        // How it is set at rest this frame, if it is (#2083's probe logs it first).
        let mut rest_how: Option<&'static str> = None;
        if asleep {
            // The physics engine put every body to sleep: nothing moves.
            rest_how = Some("slept");
        } else if slowed {
            // Slow motion: it moves on freely, not settling (above); calm long enough it is
            // held as it lies, as before the settle (under 12 units and 0.6 radians a game
            // second is a twentieth to a quarter of that on screen).
            if c.settle.take().is_some() {
                phys.world.unsettle_ragdoll(id);
            }
            c.settle_contacts = None;
            if calm_for >= CALM_TIME {
                rest_how = Some("held calm in slow motion");
            }
        } else if let Some(s) = c.settle.as_mut() {
            s.elapsed += dt;
            if s.elapsed < s.length {
                phys.world.settle_ragdoll(id, s.elapsed / s.length);
            } else {
                // Held at its time limit: still moving only if its last calm window was not
                // calm (`calm::all_calm`). One that calmed down while it settled
                // is held as still as a calm one, and is counted apart (#2083: in the
                // 50-a-side battle 56 of the 90 counted as still moving were calm by then).
                rest_how = Some(settle_end(s.calm, moving));
                if !s.calm && !moving {
                    ragdolls.held_calm += 1;
                    info!(
                        "ragdoll: actor {id:08X} held at rest calm at its time limit after {:.1} s{} (calm for {:.2} s), settled over {:.2} s from {:.1} units/s and {:.2} rad/s to {:.1} units/s and {:.2} rad/s",
                        awake,
                        if s.crowded { ", crowded" } else { "" },
                        calm_for,
                        s.length,
                        s.from.0,
                        s.from.1,
                        last_window.0,
                        last_window.1
                    );
                }
                if !s.calm && moving {
                    ragdolls.held += 1;
                    ragdolls.held_crowded += usize::from(s.crowded);
                    let spinner = ragdolls.calm.get(&id).map_or("", |m| m.spinner.as_str());
                    info!(
                        "ragdoll: actor {id:08X} held at rest still moving after {:.1} s{} (calm for {:.2} s), settled over {:.2} s from {:.1} units/s and {:.2} rad/s to {:.1} units/s and {:.2} rad/s ({} turning fastest)",
                        awake,
                        if s.crowded { ", crowded" } else { "" },
                        calm_for,
                        s.length,
                        s.from.0,
                        s.from.1,
                        last_window.0,
                        last_window.1,
                        if spinner.is_empty() { "no body" } else { spinner }
                    );
                }
            }
        } else if calm_for >= calm_needed && quiet {
            // Calm and all but still: held at once, nothing left to see stop.
            rest_how = Some("held still");
        } else if calm_for >= calm_needed || awake >= limit - settle_time(limit) {
            // Calm long enough, or near its time limit: it settles, then is held at rest.
            let calm = calm_for >= calm_needed;
            let length = if calm { MIN_SETTLE } else { settle_time(limit) };
            c.settle = Some(Settle { elapsed: 0.0, length, calm, crowded: !calm && crowded && limit < MAX_AWAKE_IN_WATER, from: last_window });
            // #2083's probe: what it touches as its settle begins.
            if probe_on {
                let one = ragdolls.calm.get(&id).and_then(|m| m.spinner_index).map_or_else(|| "no body".to_string(), |i| phys.world.ragdoll_contacts(id, Some(i)).summary());
                c.settle_contacts = Some((phys.world.ragdoll_contacts(id, None), one));
            }
            phys.world.settle_ragdoll(id, 0.0);
        }
        if let Some(how) = rest_how {
            if probe_on && !phys.world.is_ragdoll_at_rest(id) {
                let wake = if limit >= MAX_AWAKE_IN_WATER {
                    "in water"
                } else {
                    match c.woken {
                        Woken::Shoved => "shoved",
                        Woken::Fresh if crowded => "fresh crowded",
                        Woken::Fresh => "fresh",
                    }
                };
                probe(&phys, &mut ragdolls, &c, id, how, wake, limit);
            }
            // Once, as it comes to rest: this is asked of the resting ones each frame.
            if !phys.world.is_ragdoll_at_rest(id) {
                let beyond = phys.world.ragdoll_astray(id);
                if let Some((_, of)) = beyond.first() {
                    info!("ragdoll: actor {id:08X} is held at rest with {} bodies beyond {of:?}", beyond.len());
                }
            }
            phys.world.set_ragdoll_at_rest(id);
            c.settle_contacts = None;
        }
        let asleep = phys.world.ragdoll_asleep(id);
        if asleep && c.settled {
            continue;
        }
        // Moving: drawn between its last two steps. At rest: where it lies.
        let drawn = if asleep { None } else { drawn_bones(&phys, id) };
        write_bones(rig, &c, drawn.as_deref().unwrap_or(&nodes), &globals, &mut transforms);
        if asleep {
            ragdolls.rested += 1;
            ragdolls.rest.insert(id, rest());
            ragdolls.falling.remove(&id);
            if !c.put_back {
                // It came to rest by itself: this pose is its own, held as it is when it is
                // drawn again, not settled from once more (#10151).
                ragdolls.settle_from_stored.remove(&id);
                ragdolls.designed.remove(&id);
            }
            // How high its trunk lies over its lowest bone: a corpse lying down is low, one
            // set at rest standing (#1049) about a body's height.
            let trunk = phys.world.ragdoll_center(id).unwrap_or(first);
            info!("ragdoll: actor {id:08X} at rest at ({:.0}, {:.0}, {:.0}), trunk {:.0} units over its lowest bone, after {:.1} s of physics", first[0], first[1], first[2], trunk[2] - lowest, c.awake);
            if phys.world.ragdoll_in_water(id) {
                ragdolls.floated += 1;
                let at = phys.world.ragdoll_center(id).unwrap_or(first);
                let surface = phys.world.water_surface_for(at).unwrap_or(f32::NAN);
                info!("ragdoll: actor {id:08X} floats at ({:.0}, {:.0}, {:.0}), its trunk {:.0} units under the surface at {surface:.0}, {:.1} s after it started moving", at[0], at[1], at[2], surface - at[2], c.awake);
            }
        }
        c.settled = asleep;
    }
    // Ragdolls whose actor is no longer drawn: remember where they lie. A living actor's
    // rig (a code mod's, `codemod_rig`) is no corpse's and is left to its own system.
    let living = |id: u32| living.as_deref().is_some_and(|r| r.holds(id));
    let gone: Vec<u32> = phys.world.ragdolls().filter(|&id| !seen.contains(&id) && !phys.world.is_object_ragdoll(id) && !living(id)).collect();
    for id in gone {
        if let Some(nodes) = phys.world.ragdoll_nodes(id) {
            ragdolls.keep(id, nodes.iter().map(|b| b.as_ref().map(iso_of)).collect(), phys.world.ragdoll_asleep(id));
        }
        phys.world.set_ragdoll_aside(id);
    }
    let Ragdolls { rest, from_host, .. } = &mut *ragdolls;
    from_host.retain(|id| rest.contains_key(id));
    ragdolls.shoved_at_rest.clear();
    ragdolls.shoved.clear();
}

/// How a ragdoll whose settle has run its length is held: after a settle that its calm
/// began (`calm`), or at its time limit, still `moving` or calm by then: whether a bone was
/// not calm over its last window. One calm by then is held as still as a calm one and
/// counted apart (`held_calm`) [design, #2083].
pub(crate) fn settle_end(calm: bool, moving: bool) -> &'static str {
    if calm {
        "held calm after settling"
    } else if moving {
        "held moving at its time limit"
    } else {
        "held calm at its time limit"
    }
}

/// #2083's probe: one line as a moving ragdoll is set at rest, saying what decides whether a
/// corpse in a crowd comes to rest by itself: what woke it and when, the hits it took while
/// awake, which bones were still moving and broke its calm spells, and what it touched as
/// its settle began and now (another corpse, a loose object, the ground). Counted by `how`
/// and `wake` for the exit's `ragdoll probe summary`. Diagnostics only: nothing it reads
/// changes what happens.
fn probe(phys: &PhysState, ragdolls: &mut Ragdolls, c: &Corpse, id: u32, how: &'static str, wake: &'static str, limit: f32) {
    let m = ragdolls.calm.get(&id).cloned().unwrap_or_default();
    let name = |s: &str| if s.is_empty() { "no body".to_string() } else { s.to_string() };
    let mut breakers: Vec<_> = m.wake_breakers.iter().collect();
    breakers.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let breakers: Vec<String> = breakers.iter().take(4).map(|(n, k)| format!("{n} {k}x")).collect();
    let now = phys.world.ragdoll_contacts(id, None);
    let one_now = m.spinner_index.map_or_else(|| "no body".to_string(), |i| phys.world.ragdoll_contacts(id, Some(i)).summary());
    let (began, one_began) = match &c.settle_contacts {
        Some((all, one)) => (all.summary(), one.clone()),
        None => ("no settle".to_string(), "no settle".to_string()),
    };
    info!(
        "ragdoll probe: actor {id:08X} {how} ({wake}, {:.1} s awake of {limit:.1}, calm for {:.2} s, longest calm {:.2} s, hit in {} frames); fastest bone {} at {:.1} units/s, fastest turning {} at {:.2} rad/s; calm spells ended by {}; at its settle: {began}; {} at its settle: {one_began}; now: {}; {} now: {one_now}",
        c.awake,
        c.calm,
        m.wake_longest,
        c.hits,
        name(&m.mover),
        m.speed,
        name(&m.spinner),
        m.spin,
        if breakers.is_empty() { "nothing".to_string() } else { breakers.join(", ") },
        name(&m.spinner),
        now.summary(),
        name(&m.spinner),
    );
    let row = ragdolls.probe.entry((how, wake)).or_default();
    row.rests += 1;
    row.hit_again += usize::from(c.hits > 1);
    if let Some((all, _)) = &c.settle_contacts {
        row.on_ragdoll += usize::from(!all.ragdolls.is_empty());
        row.on_loose += usize::from(all.loose.pairs > 0);
    }
}

struct BonePaths {
    skeleton: std::sync::Weak<nvf_assets::actor::PreparedSkeleton>,
    /// Skeleton node and its parent's slot in the compact list of globals.
    steps: Vec<(usize, usize)>,
}

// Only body nodes write a local transform. The other globals matter here
// only on the way to such a node. Keep every ancestor, even a body whose
// physics shape may be missing from a particular pose.
fn bone_paths(parents: &[Option<usize>], body_of: &[Option<usize>]) -> Vec<(usize, usize)> {
    let parent = |i: usize| parents[i].filter(|&p| p < i).unwrap_or(0);
    let mut slots = vec![0; parents.len()];
    for i in (1..parents.len()).rev() {
        if body_of[i].is_some() || slots[i] != 0 {
            slots[i] = 1;
            slots[parent(i)] = 1;
        }
    }
    let mut steps = Vec::new();
    if let Some(root) = slots.first_mut() {
        *root = 0;
    }
    for i in 1..parents.len() {
        if slots[i] != 0 {
            steps.push((i, slots[parent(i)]));
            slots[i] = steps.len();
        }
    }
    steps
}

/// Set the local transforms of the bones that have a body so that they stand where their
/// bodies are. Nodes are in parent-first order; a node without a body keeps its local
/// transform under its parent.
pub(crate) fn write_bones(rig: &ActorRig, c: &Corpse, bodies: &[Option<BodyState>], globals: &Query<&GlobalTransform>, transforms: &mut Query<&mut Transform>) {
    let Ok(root) = globals.get(rig.nodes[0]).map(|g| g.affine()) else { return };
    write_bones_under(root, rig, c, |b| bodies.get(b).copied().flatten().map(|b| iso_of(&b)), transforms);
}

/// [`write_bones`] for a skeleton whose root stands at `root` (Bevy space), each body's pose
/// from `body`.
fn write_bones_under(root: Affine3A, rig: &ActorRig, c: &Corpse, body: impl Fn(usize) -> Option<Iso>, transforms: &mut Query<&mut Transform>) {
    let scale = root.matrix3.x_axis.length();
    let n = rig.nodes.len().min(rig.skel.parents.len());
    let paths = c.paths.as_ref().filter(|p| p.skeleton.as_ptr() == Arc::as_ptr(&rig.skel));
    let mut global: Vec<Affine3A> = Vec::with_capacity(paths.map_or(n, |p| p.steps.len() + 1));
    global.push(root);
    let mut place = |i: usize, parent_slot: usize| {
        let parent = global[parent_slot];
        let body = c.body_of[i].and_then(&body);
        let g = match body {
            Some(b) => {
                // The bone's own scale in the bind pose stays on it.
                let own = rig.skel.bind_world.get(i).map_or(1.0, |w| w.matrix3.x_axis.length());
                let g = bevy_affine(b.translation, &b.rotation, scale * own);
                if let Ok(mut t) = transforms.get_mut(rig.nodes[i]) {
                    let (_, rotation, translation) = (parent.inverse() * g).to_scale_rotation_translation();
                    if rotation.is_finite() && translation.is_finite() {
                        t.translation = translation;
                        t.rotation = rotation.normalize();
                    }
                }
                g
            }
            None => parent * transforms.get(rig.nodes[i]).map_or(Affine3A::IDENTITY, |t| t.compute_affine()),
        };
        global.push(g);
    };
    if let Some(paths) = paths {
        for &(i, slot) in &paths.steps {
            if i >= n {
                break;
            }
            place(i, slot);
        }
    } else {
        for (i, parent) in rig.skel.parents.iter().enumerate().take(n).skip(1) {
            place(i, parent.filter(|&p| p < i).unwrap_or(0));
        }
    }
}

/// Where `e` stands in the world as the transforms have it now, whether or not this frame's
/// have been propagated.
fn stands_at(e: Entity, transforms: &Query<&mut Transform>, parents: &Query<&ChildOf>) -> Option<Affine3A> {
    let mut at = transforms.get(e).ok()?.compute_affine();
    for p in parents.iter_ancestors(e) {
        at = transforms.get(p).map_or(Affine3A::IDENTITY, |t| t.compute_affine()) * at;
    }
    Some(at)
}

/// Keep the bones of the dead who lie still in their resting pose ([`Ragdolls::lies_at`])
/// [design, #10151: a corpse the player comes back to lies in its pose from its first
/// frame]: one drawn dead again, until its ragdoll is put back (outdoors its cell can be
/// drawn well before the physics under it loads; it lay in its death pose, or on its back
/// about its feet, till then, and jumped into its own), and one held at rest whose actor's
/// root moves under it afterwards (put on the drawn ground as its cell's collision comes
/// in). Written when the root has moved since, not every frame. After whoever moves the
/// root and samples clips in the frame.
pub(crate) fn lie_still(ragdolls: Res<Ragdolls>, mut corpses: Query<(&ActorRig, &mut Corpse, Option<&mut Dying>)>, parents: Query<&ChildOf>, mut transforms: Query<&mut Transform>) {
    for (rig, mut c, dying) in &mut corpses {
        let pose = ragdolls.lies_at(rig.reference, c.bones.len()).filter(|_| c.lifts <= MAX_LIFTS);
        // Shown in its death pose before its resting pose was known (a save's engine part
        // comes in after the actors, a co-op host's body after the guest drew it).
        if pose.is_some() && !c.live && (c.laid_out || (!c.ragdolled && ragdolls.from_host.contains(&rig.reference))) {
            c.lies_as_it_lay();
            if let Some(mut d) = dying {
                d.clip = None;
            }
        }
        // Drawn again and waiting for its ragdoll, or its ragdoll at rest.
        let still = if c.live { c.settled } else { c.ragdolled };
        let pose = pose.filter(|_| still);
        let at = pose.and_then(|_| stands_at(*rig.nodes.first()?, &transforms, &parents));
        if c.laid_at == at {
            continue;
        }
        c.laid_at = at;
        if let (Some(at), Some(pose)) = (at, pose) {
            write_bones_under(at, rig, &c, |b| pose.get(b).copied().flatten(), &mut transforms);
        }
    }
}

fn report(mut exit: MessageReader<AppExit>, ragdolls: Res<Ragdolls>, phys: Option<Res<PhysState>>) {
    if exit.read().last().is_none() || ragdolls.started + ragdolls.restored + ragdolls.unbuilt + ragdolls.waited == 0 {
        return;
    }
    if ragdolls.waited > 0 {
        info!("ragdolls: {} fresh corpse(s) laid down while they waited for physics under them", ragdolls.waited);
    }
    if ragdolls.unbuilt > 0 {
        info!("ragdolls: {} corpse(s) shown dead without their ragdoll (not built, or fallen through the ground too often)", ragdolls.unbuilt);
    }
    let (live, asleep) = phys.as_deref().map_or((0, 0), |p| (p.world.ragdolls().count(), p.world.ragdolls().filter(|&id| p.world.ragdoll_asleep(id)).count()));
    info!(
        "ragdolls: {} started, {} put back at rest, {} came to rest ({} held at their time limit after settling: {} still moving, {} of them crowded to {MAX_AWAKE_CROWDED} s, and {} calm by then; {} floating in water), {} shoved by hits ({} roused from rest), {} lifted back above the terrain; {live} in the world at exit ({asleep} at rest); {} laid in the pose their reference stores ({} stored poses did not fit)",
        ragdolls.started,
        ragdolls.restored,
        ragdolls.rested,
        ragdolls.held + ragdolls.held_calm,
        ragdolls.held,
        ragdolls.held_crowded,
        ragdolls.held_calm,
        ragdolls.floated,
        ragdolls.pushes,
        ragdolls.shoved_awake,
        ragdolls.lifted,
        ragdolls.authored,
        ragdolls.authored_skipped
    );
    // #2083's probe: rests by how and what woke them.
    if !ragdolls.probe.is_empty() {
        let rows: Vec<String> = ragdolls
            .probe
            .iter()
            .map(|((how, wake), r)| format!("{how}, {wake}: {} ({} hit again while awake, {} on another corpse and {} on a loose object as they began to settle)", r.rests, r.hit_again, r.on_ragdoll, r.on_loose))
            .collect();
        info!("ragdoll probe summary: {}", rows.join("; "));
    }
    // Those still moving: how fast, and how near they came to resting.
    if let Some(p) = phys.as_deref() {
        for id in p.world.ragdolls().filter(|&id| !p.world.ragdoll_asleep(id)) {
            let c = ragdolls.calm.get(&id).cloned().unwrap_or_default();
            let at = p.world.ragdoll_center(id).map_or_else(|| "unknown".to_string(), |a| format!("({:.0}, {:.0}, {:.0})", a[0], a[1], a[2]));
            info!(
                "ragdoll: actor {id:08X} not at rest at exit: its fastest bone moved {:.1} units/s (calm below {CALM_SPEED}) and turned {:.2} rad/s (below {CALM_SPIN}, more for a short bone) over the last {CALM_WINDOW} s; calm for {:.2} s at most ({CALM_TIME} s sets it at rest); trunk at {at}",
                c.speed, c.spin, c.longest
            );
            let mut breakers: Vec<_> = c.breakers.iter().collect();
            breakers.sort_by_key(|b| std::cmp::Reverse(b.1 .0));
            let list: Vec<String> = breakers.iter().take(6).map(|(n, (k, v, w))| format!("{n} {k}x (up to {v:.1} units/s, {w:.2} rad/s)")).collect();
            info!("ragdoll: actor {id:08X}: calm spells ended by {}", if list.is_empty() { "nothing (never calm)".to_string() } else { list.join(", ") });
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_falling_body_needs_its_parents_but_not_a_finger_or_sibling() {
        // Root, unused sibling, spine, arm, finger, hand, another body
        // with an invalid forward parent (falls back to the root).
        let parents = [None, Some(0), Some(0), Some(2), Some(3), Some(3), Some(7)];
        let bodies = [None, None, Some(0), None, None, Some(1), Some(2)];
        assert_eq!(bone_paths(&parents, &bodies), [(2, 0), (3, 1), (5, 2), (6, 0)]);
    }

    #[test]
    fn a_ragdoll_built_in_another_place_is_not_here() {
        use nvf_play::phys::cells::Space;
        const FREESIDE: u32 = 0x0010_BEEA;
        let silver_rush = Some((Space::Interior(0x0010_E029), FREESIDE));
        // The player stepped out of the Silver Rush into Freeside: its corpses are not here.
        assert!(!super::same_place(silver_rush, (Space::Exterior, FREESIDE)));
        // Back inside, they are.
        assert!(super::same_place(silver_rush, (Space::Interior(0x0010_E029), FREESIDE)));
        // From one worldspace to another, both outdoors.
        assert!(!super::same_place(Some((Space::Exterior, FREESIDE)), (Space::Exterior, 0x000D_A726)));
        // No place recorded: counts as here.
        assert!(super::same_place(None, (Space::Exterior, FREESIDE)));
    }

    /// A corpse of a crowd settles after half the calm of another, while that rule is on;
    /// the youngest few, and every corpse with the rule off, wait the full time.
    #[test]
    fn a_calm_corpse_of_a_crowd_settles_sooner() {
        assert_eq!(calm_time(true, true), CALM_TIME_CROWDED);
        assert_eq!([calm_time(false, true), calm_time(true, false), calm_time(false, false)], [CALM_TIME; 3]);
        // Whole calm windows, and fewer of them; before the settle that ends the crowded
        // limit begins, or the rule would never be the one to set a corpse at rest.
        assert_eq!(calm_time(true, true), 3.0 * CALM_WINDOW);
        assert!(calm_time(true, true) < calm_time(false, true));
        assert!(calm_time(true, true) < MAX_AWAKE_CROWDED - settle_time(MAX_AWAKE_CROWDED));
    }

    /// #2083: a ragdoll held at its time limit counts as still moving only when its last
    /// calm window was not calm; one calm by then (or whose settle its calm began) is held
    /// the same and logged apart.
    #[test]
    fn a_ragdoll_held_at_its_limit_is_still_moving_only_when_its_last_window_was_not_calm() {
        assert_eq!(settle_end(false, true), "held moving at its time limit");
        assert_eq!(settle_end(false, false), "held calm at its time limit");
        assert_eq!(settle_end(true, true), "held calm after settling", "a settle its calm began stays calm");
    }

    /// #6140: a falling corpse taken out of the world high over the ground comes down
    /// onto it when it starts again, the bone nearest its own ground [`LIFT_ABOVE`] over it;
    /// one just over the ground, or under it, is left as it is.
    #[test]
    fn a_falling_pose_high_over_the_ground_is_set_down_onto_it() {
        let on = |z: f32, top: f32| Ground { z, top, onto: "the terrain".into() };
        let pose = |zs: &[f32]| zs.iter().map(|&z| on(z, 8300.0)).collect::<Vec<_>>();
        // The radscorpion of the report: trunk at 13,804 over ground at about 8,300.
        let sky = pose(&[13804.0, 13790.0, 10707.0]);
        let (down, onto) = drop_onto(&sky).unwrap();
        let lowest = sky.iter().map(|n| n.z - down).fold(f32::INFINITY, f32::min);
        assert!((lowest - (8300.0 + LIFT_ABOVE)).abs() < 1e-2, "{lowest}");
        assert_eq!(onto, "the terrain");
        assert_eq!(drop_onto(&pose(&[8360.0, 8340.0])), None, "just over the ground");
        assert_eq!(drop_onto(&pose(&[8200.0])), None, "under it: lifted elsewhere");
        assert_eq!(drop_onto(&[]), None);
        // Each bone over its own ground (#9270): one downhill, 150 lower than the ground
        // under the first, lies on the slope; and in the sky over a slope the bone nearest
        // its ground decides, not the lowest.
        assert_eq!(drop_onto(&[on(8450.0, 8300.0), on(8155.0, 8150.0)]), None);
        let (down, _) = drop_onto(&[on(9000.0, 8800.0), on(8900.0, 8300.0)]).unwrap();
        assert!((down - (200.0 - LIFT_ABOVE)).abs() < 1e-2, "{down}");
    }

    /// #9270: an uncut corpse is one part and moves whole; a severed one's parts are told
    /// apart by their bodies.
    #[test]
    fn a_corpse_is_moved_part_by_part() {
        assert_eq!((part_count(&[0, 0, 0]), part_count(&[0, 0, 1, 2, 2]), part_count(&[])), (1, 3, 0));
        assert_eq!(bodies_of(&[0, 0, 1, 2, 2], 0), vec![0, 1]);
        assert_eq!(bodies_of(&[0, 0, 1, 2, 2], 2), vec![3, 4]);
    }

    #[test]
    fn poses_survive_the_trip_to_bevy_space_and_back() {
        // 90° about z and 30° about x, at a point, on an actor scaled 1.1.
        let (s, c) = 30f32.to_radians().sin_cos();
        let r = [0.0, -c, s, 1.0, 0.0, 0.0, 0.0, s, c];
        let t = [120.0, -40.0, 66.0];
        let a = bevy_affine(t, &r, 1.1);
        // Game z is Bevy y; the scale is on the axes.
        assert!((a.translation.y - 66.0).abs() < 1e-4 && (a.matrix3.x_axis.length() - 1.1).abs() < 1e-5);
        let back = game_iso(&a);
        assert!(back.translation.iter().zip(&t).all(|(a, b)| (a - b).abs() < 1e-3), "{:?}", back.translation);
        assert!(back.rotation.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-5), "{:?}", back.rotation);
    }

    #[test]
    fn a_corpse_without_its_ragdoll_is_shown_as_one_without_a_ragdoll() {
        // #2347: a fresh death falls in its death pose, or is laid on its back; one its
        // ragdoll already posed lies (the death pose's end, or as it lay); one the death
        // handling already shows dead without a ragdoll is left alone.
        use Unbuilt::*;
        assert_eq!(unbuilt(false, false, true), DeathPose { from_start: true });
        assert_eq!(unbuilt(false, false, false), OnItsBack);
        assert_eq!(unbuilt(false, true, true), DeathPose { from_start: false });
        assert_eq!(unbuilt(false, true, false), AsItLay);
        for ragdolled in [false, true] {
            for death in [false, true] {
                assert_eq!(unbuilt(true, ragdolled, death), AsShown);
            }
        }
    }

    #[test]
    fn the_failing_build_aid_names_references_in_hex() {
        assert_eq!(forced_failures(Some("00104C79, 0xFF000001,invalid,")), HashSet::from([0x0010_4C79, 0xFF00_0001]));
        assert!(forced_failures(None).is_empty());
        assert!(forced_failures(Some("")).is_empty());
    }

    /// A clip of no tracks, one second long.
    pub(crate) fn clip() -> Arc<nvf_assets::anim_play::BoundClip> {
        Arc::new(nvf_assets::anim_play::BoundClip {
            clip: Arc::new(nvf_assets::anim_play::Clip {
                name: String::new(), start: 0.0, stop: 1.0, frequency: 1.0, cycle_type: 0, tracks: Vec::new(), priorities: Vec::new(), skipped: 0, accum_root: None, text_keys: Vec::new(), visibility: Vec::new(), emitters: Vec::new(), materials: Vec::new(), free: Vec::new(), head_track: None, free_visibility: Vec::new(), lights: Vec::new(),
            }),
            tracks: Vec::new(),
            root: None,
            root_track: None,
            carried: None,
            hold_xy: None, drifts: None,
            unbound: Default::default(),
        })
    }

    pub(crate) const KILLED: u32 = 0x2347;

    /// An actor just killed running (`Dying` with no clip: its ragdoll is to take the pose;
    /// its root upright at the origin) on a loaded cell. Its ragdoll is one sphere on its
    /// pelvis: of radius -1 when `empty` (it converts to no body: a build of no bodies),
    /// else 8. `death`: its clips have a death pose; `refused`: the failing-build aid names it.
    fn killed(empty: bool, death: bool, refused: bool) -> (World, Entity) {
        use fnv_collide::ragdoll::RagdollBody;
        use fnv_collide::{CollisionObject, Motion, Shape};
        let mut world = World::new();
        let mut phys = PhysState::default();
        let cell = phys.cell_at([0.0; 3]);
        phys.cells.insert(cell, nvf_play::phys::LoadedCell::default());
        world.insert_resource(phys);
        let mut ragdolls = Ragdolls::default();
        if refused {
            ragdolls.fail.insert(KILLED);
        }
        world.insert_resource(ragdolls);
        world.init_resource::<Messages<ActorPush>>();
        let root = world.spawn(GlobalTransform::IDENTITY).id();
        let pelvis = world.spawn(GlobalTransform::from_translation(Vec3::new(0.0, 90.0, 0.0))).id();
        let skel = nvf_assets::actor::PreparedSkeleton { parents: vec![None, Some(0)], by_name: HashMap::from([("Bip01".to_string(), 0), ("Bip01 Pelvis".to_string(), 1)]), ..Default::default() };
        let rig = ActorRig { reference: KILLED, base: 1, body: 1, skeleton: String::new(), skel: Arc::new(skel), nodes: vec![root, pelvis], base_scale: 1.0 };
        let object = CollisionObject {
            node: Some("Bip01 Pelvis".into()),
            node_block: 0,
            node_transform: Iso::IDENTITY,
            body_transform: Iso::IDENTITY,
            motion: Motion::Dynamic,
            layer: fnv_phys::layers::BIPED,
            mass: 10.0,
            friction: 0.3,
            restitution: 0.0,
            shape: Shape::Sphere { radius: if empty { -1.0 } else { 8.0 } }.into(),
            shell: 0.0,
            material: None,
            wind: false,
        };
        let body = RagdollBody { object, linear_damping: 0.1, angular_damping: 0.05, stored: Iso::IDENTITY, unit: 7.0, inertia: None };
        let data = Arc::new(Ragdoll { bodies: vec![body], joints: vec![], problems: vec![] });
        let corpse = Corpse { data, bones: vec![1], body_of: vec![None, Some(0)], ..Default::default() };
        let mut set = crate::locomotion::ClipSet::default();
        if death {
            set.death = vec![clip()];
        }
        let lo = crate::locomotion::Locomotion::new(Arc::new(set), 0.0);
        let e = world.spawn((rig, corpse, Dying { clip: None, t: 0.0 }, InheritedVisibility::VISIBLE, Transform::IDENTITY, lo)).id();
        (world, e)
    }

    /// A physics world with actor `id`'s ragdoll moving in it.
    pub(crate) fn fallen(id: u32) -> PhysState {
        let (mut world, e) = killed(false, false, false);
        let data = world.get::<Corpse>(e).unwrap().data.clone();
        let mut phys = world.remove_resource::<PhysState>().unwrap();
        phys.world.add_ragdoll(&RagdollStart { form_id: id, ragdoll: &data, scale: 1.0, nodes: &[Iso::IDENTITY], velocity: [0.0; 3], parts: &[], asleep: false });
        phys
    }

    pub(crate) fn run_start(world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.run_system_once(start).expect("start runs");
    }

    /// Its root's up axis (game z: the actor's root is in game space) after `start`.
    fn up(world: &World, e: Entity) -> Vec3 {
        world.get::<Transform>(e).unwrap().rotation * Vec3::Z
    }

    #[test]
    fn a_fresh_corpse_whose_ragdoll_builds_no_body_ends_lying_once() {
        // #2347: it stood in the last frame of its run for good.
        let (mut world, e) = killed(true, false, false);
        run_start(&mut world);
        assert!(up(&world, e).z.abs() < 1e-5, "laid on its back: up {:?}", up(&world, e));
        let c = world.get::<Corpse>(e).unwrap();
        assert!(c.laid_out && c.given_up(), "never built again");
        assert!(!world.resource::<PhysState>().world.has_ragdoll(KILLED));
        assert_eq!(world.resource::<Ragdolls>().unbuilt, 1);
        // Not turned again, nor counted, on the frames after.
        let before = world.get::<Transform>(e).unwrap().rotation;
        run_start(&mut world);
        run_start(&mut world);
        assert!(world.get::<Transform>(e).unwrap().rotation.abs_diff_eq(before, 1e-6));
        assert_eq!(world.resource::<Ragdolls>().unbuilt, 1);
    }

    #[test]
    fn with_a_death_pose_it_falls_in_it_from_its_first_frame() {
        let (mut world, e) = killed(true, true, false);
        run_start(&mut world);
        let d = world.get::<Dying>(e).unwrap();
        assert!(d.clip.is_some() && d.t == 0.0, "its death pose plays from the start");
        assert!((up(&world, e) - Vec3::Z).length() < 1e-6, "the clip lays it down, not the root");
        assert!(world.get::<Corpse>(e).unwrap().laid_out);
    }

    #[test]
    fn a_refused_build_is_shown_the_same_and_a_laid_out_corpse_is_left_alone() {
        // The test aid refuses a ragdoll that would build.
        let (mut world, e) = killed(false, false, true);
        run_start(&mut world);
        assert!(up(&world, e).z.abs() < 1e-5);
        assert!(!world.resource::<PhysState>().world.has_ragdoll(KILLED));
        // Without the aid the same corpse's ragdoll is built (the control).
        let (mut world, e) = killed(false, false, false);
        run_start(&mut world);
        assert!(world.get::<Corpse>(e).unwrap().live && world.resource::<PhysState>().world.has_ragdoll(KILLED));
        assert!((up(&world, e) - Vec3::Z).length() < 1e-6);
        // Already shown dead without a ragdoll by `deaths.rs` (laid on its back there): left so.
        let (mut world, e) = killed(true, false, false);
        world.get_mut::<Corpse>(e).unwrap().laid_out = true;
        run_start(&mut world);
        assert!((up(&world, e) - Vec3::Z).length() < 1e-6, "not turned a second time");
        assert_eq!(world.resource::<Ragdolls>().unbuilt, 0);
    }

    #[test]
    fn a_body_a_script_moves_goes_there_and_falls_again() {
        use bevy::ecs::system::RunSystemOnce;
        // #6119: the roach the gecko had killed stayed where it died when moved.
        let to = [300.0, 200.0, 50.0];
        let at = |w: &World| w.resource::<PhysState>().world.ragdoll_center(KILLED).unwrap();
        let (mut world, e) = killed(false, false, false);
        run_start(&mut world);
        world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED);
        world.resource_mut::<Ragdolls>().moved.push((KILLED, to));
        // What was lifted where it lay does not count there.
        let mut c = world.get_mut::<Corpse>(e).unwrap();
        (c.lifts, c.part_lifts) = (MAX_LIFTS, MAX_LIFTS);
        world.run_system_once(move_bodies).unwrap();
        let c = world.get::<Corpse>(e).unwrap();
        assert_eq!((c.lifts, c.part_lifts), (0, 0));
        run_start(&mut world);
        assert!(!world.get::<Corpse>(e).unwrap().live, "not before it is known whether it is drawn there");
        // Hidden at the new place (one not drawn): not built, its pose kept.
        world.entity_mut(e).insert(InheritedVisibility::HIDDEN);
        run_start(&mut world);
        assert!(!world.get::<Corpse>(e).unwrap().live && world.resource::<Ragdolls>().rest.contains_key(&KILLED));
        world.entity_mut(e).insert(InheritedVisibility::VISIBLE);
        run_start(&mut world);
        assert!(world.get::<Corpse>(e).unwrap().live);
        let p = at(&world);
        assert!((p[0] - to[0]).hypot(p[1] - to[1]) < 1.0 && (p[2] - to[2] - LIFT_ABOVE).abs() < 1.0, "{p:?}");
        assert!(!world.resource::<PhysState>().world.ragdoll_asleep(KILLED), "it falls to rest there");
        // Moved while its ragdoll is out of the world: its kept pose goes there.
        let (mut world, _) = killed(false, false, false);
        world.resource_mut::<Ragdolls>().rest.insert(KILLED, vec![Some(Iso { translation: [9.0, 9.0, 9.0], ..Iso::IDENTITY })]);
        world.resource_mut::<Ragdolls>().moved.push((KILLED, to));
        world.run_system_once(move_bodies).unwrap();
        let kept = world.resource::<Ragdolls>().rest[&KILLED][0].unwrap().translation;
        assert_eq!(kept, [to[0], to[1], to[2] + LIFT_ABOVE]);
        // Its ragdoll not started yet: nothing kept, it starts from its bones.
        let (mut world, _) = killed(false, false, false);
        world.resource_mut::<Ragdolls>().moved.push((KILLED, to));
        world.run_system_once(move_bodies).unwrap();
        assert!(world.resource::<Ragdolls>().rest.is_empty());
    }

    #[test]
    fn a_moved_pose_keeps_its_shape() {
        let iso = |t| Some(Iso { translation: t, ..Iso::IDENTITY });
        let moved = moved_pose(&[None, iso([10.0, 20.0, 30.0]), iso([15.0, 20.0, 5.0])], &[], [100.0, 200.0, 300.0]).unwrap();
        assert_eq!(moved[0], None);
        assert_eq!(moved[1].unwrap().translation, [100.0, 200.0, 325.0 + LIFT_ABOVE]);
        assert_eq!(moved[2].unwrap().translation, [105.0, 200.0, 300.0 + LIFT_ABOVE]);
        assert_eq!(moved_pose(&[None], &[], [0.0; 3]), None);
    }

    #[test]
    fn a_moved_corpses_severed_parts_do_not_decide_its_height() {
        // #10272: the head lies 1,000 units under the trunk and 500 off it, a leg (two
        // bodies) beside it.
        let iso = |t| Some(Iso { translation: t, ..Iso::IDENTITY });
        let pose = [iso([10.0, 20.0, 30.0]), iso([15.0, 20.0, 5.0]), iso([310.0, 420.0, -995.0]), iso([40.0, 20.0, 12.0]), iso([60.0, 20.0, 2.0])];
        let (parts, to) = ([0, 0, 1, 2, 2], [100.0, 200.0, 300.0]);
        let low = to[2] + LIFT_ABOVE;
        let moved = moved_pose(&pose, &parts, to).unwrap();
        let at = |i: usize| moved[i].unwrap().translation;
        assert_eq!((at(0), at(1)), ([100.0, 200.0, low + 25.0], [105.0, 200.0, low]), "the trunk as if whole");
        let off = |i: usize| [at(i)[0] - to[0], at(i)[1] - to[1]];
        assert!((off(2)[0] - 0.6 * PART_REACH).abs() < 1e-3 && (off(2)[1] - 0.8 * PART_REACH).abs() < 1e-3, "{:?}", off(2));
        assert_eq!(at(2)[2], low);
        assert_eq!((at(3), at(4)), ([130.0, 200.0, low + 10.0], [150.0, 200.0, low]), "the leg keeps its shape and place");
        // Moved whole first, as `move_bodies` does without the skeleton: the same place.
        let whole = moved_pose(&pose, &[], to).unwrap();
        assert!(whole[0].unwrap().translation[2] > to[2] + 1000.0, "what it looked like before");
        for (a, b) in moved_pose(&whole, &parts, to).unwrap().iter().zip(&moved) {
            let (a, b) = (a.unwrap().translation, b.unwrap().translation);
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 1e-2), "{a:?} {b:?}");
        }
        // A trunk no body of which was built: by the first body there is.
        assert_eq!(moved_pose(&[None, iso([5.0, 6.0, 7.0])], &[0, 1], to).unwrap()[1].unwrap().translation, [100.0, 200.0, low]);
    }

    /// [`on_a_slope`] with what [`start`] reads too, its ragdoll out of the world.
    pub(crate) fn set_aside_on_a_slope(trunk: [f32; 3], head: [f32; 3], falling: bool) -> (World, Entity) {
        let (mut world, e) = on_a_slope(trunk, head, true);
        world.init_resource::<Messages<ActorPush>>();
        world.entity_mut(e).insert(Transform::IDENTITY);
        world.get_mut::<Corpse>(e).unwrap().live = false;
        assert!(world.resource_mut::<PhysState>().world.set_ragdoll_aside(KILLED));
        let mut r = world.resource_mut::<Ragdolls>();
        r.rest.insert(KILLED, [trunk, head].map(|translation| Some(Iso { translation, ..Iso::IDENTITY })).to_vec());
        if falling {
            r.falling.insert(KILLED, Falling::On);
        }
        (world, e)
    }

    /// The game with KILLED's head severed, or nothing gone.
    pub(crate) fn game_record(world: &mut World, severed: bool) {
        use fnv_combat::data::{BodyPart, BodyPartData};
        const PARTS: FormId = FormId(0x900);
        let tes4 = [b"TES4".as_slice(), &18u32.to_le_bytes(), &1u32.to_le_bytes(), &[0; 12], b"HEDR", &12u16.to_le_bytes(), &1.34f32.to_le_bytes(), &[0; 4], &0x800u32.to_le_bytes()].concat();
        let plugin = fnv_esm::Plugin::parse(&tes4, "Beheaded.esm".into()).unwrap();
        let mut combat = nvf_play::combat::Combat::for_test_sighted_gun(FormId(0x99), 0.0);
        let head = BodyPart { node: Some("Bip01 Head".into()), part_type: Some("Head 1".into()), ..Default::default() };
        combat.forms.body_parts.insert(PARTS, BodyPartData { edid: None, model: None, parts: vec![head], ragdoll: None });
        let mut script = nvf_play::script::fixtures::over_plugins(&[plugin]);
        if severed {
            script.rt.as_mut().unwrap().game.extra.entry(FormId(KILLED)).or_default().limbs_gone.insert(1, false);
        }
        world.insert_resource(combat);
        world.insert_resource(script);
        let e = world.query_filtered::<Entity, With<Corpse>>().single(world).unwrap();
        world.entity_mut(e).insert(LimbRig { data: PARTS, chains: vec![], radii: vec![], models: vec![] });
    }

    #[test]
    fn a_dismembered_corpse_a_script_moves_while_it_is_set_aside_falls_there() {
        use bevy::ecs::system::RunSystemOnce;
        // #10272: its cuts were forgotten, its pose read as torn apart, and no ragdoll was
        // built again; its head, 500 units lower, put the trunk that far over the place.
        let to = [2000.0, 3000.0, 800.0];
        let (mut world, e) = set_aside_on_a_slope([2000.0, 2000.0, 808.0], [1500.0, 2000.0, 308.0], false);
        for _ in 0..2 {
            world.resource_mut::<Ragdolls>().moved.push((KILLED, to));
            world.run_system_once(move_bodies).unwrap();
            assert_eq!(world.resource::<Ragdolls>().moved_to(KILLED), Some(to));
        }
        world.resource_mut::<Ragdolls>().just_moved.clear();
        run_start(&mut world);
        let c = world.get::<Corpse>(e).unwrap();
        assert!(c.live && !c.given_up() && c.capped > 0.0);
        let phys = world.resource::<PhysState>();
        assert_eq!(phys.world.ragdoll_cut(KILLED), vec![0]);
        assert!(!phys.world.ragdoll_asleep(KILLED));
        let at = |i: usize| phys.world.ragdoll_nodes(KILLED).unwrap()[i].unwrap().translation;
        assert!((at(0)[2] - (to[2] + LIFT_ABOVE)).abs() < 0.1 && (at(0)[1] - to[1]).abs() < 0.1, "{:?}", at(0));
        assert!((at(1)[0] - (to[0] - PART_REACH)).abs() < 0.1 && (at(1)[2] - (to[2] + LIFT_ABOVE)).abs() < 0.1, "{:?}", at(1));
        let r = world.resource::<Ragdolls>();
        assert_eq!(r.falling.get(&KILLED), Some(&Falling::On), "there, and not at rest yet");
        let kept = r.rest[&KILLED][0].unwrap().translation;
        assert!((kept[2] - (to[2] + LIFT_ABOVE)).abs() < 0.1, "as it was placed, not whole: {kept:?}");
        assert!(r.lies_at(KILLED, 2).is_none());
    }

    #[test]
    fn a_corpse_is_in_the_world_where_its_trunk_is_not_its_first_body() {
        // The first body is the lighter one, cut off, and lies in a cell that is not loaded.
        let (trunk, part) = ([2000.0, 2000.0, 808.0], [-600.0, 2000.0, 8.0]);
        let (mut world, e) = set_aside_on_a_slope(part, trunk, false);
        let mut c = world.get_mut::<Corpse>(e).unwrap();
        let mut data = (*c.data).clone();
        (data.bodies[0].object.mass, data.bodies[1].object.mass) = (5.0, 20.0);
        c.data = Arc::new(data);
        for _ in 0..2 {
            run_start(&mut world);
            assert!(world.get::<Corpse>(e).unwrap().live);
            run_pose(&mut world);
            assert!(world.get::<Corpse>(e).unwrap().live, "not taken out again for the part");
        }
        assert_eq!(world.resource::<Ragdolls>().restored, 1);
    }

    #[test]
    fn a_moved_corpse_that_is_not_built_keeps_no_place() {
        let (mut world, e) = set_aside_on_a_slope([2000.0, 2000.0, 808.0], [1500.0, 2000.0, 608.0], false);
        let mut r = world.resource_mut::<Ragdolls>();
        r.falling.insert(KILLED, Falling::To([2000.0, 3000.0, 800.0]));
        r.fail.insert(KILLED);
        run_start(&mut world);
        assert!(world.get::<Corpse>(e).unwrap().given_up());
        assert!(world.resource::<Ragdolls>().falling.is_empty() && world.resource::<Ragdolls>().rest.is_empty());
    }

    #[test]
    fn what_the_game_has_severed_is_cut_when_the_physics_does_not_know() {
        // #10272: from a save, or left in a world since let go of. Its head lies 500 units off.
        for severed in [true, false] {
            let (mut world, e) = set_aside_on_a_slope([2000.0, 2000.0, 808.0], [1500.0, 2000.0, 608.0], true);
            world.resource_mut::<PhysState>().world.remove_ragdoll(KILLED);
            assert!(world.resource::<PhysState>().world.ragdoll_cut(KILLED).is_empty());
            game_record(&mut world, severed);
            run_start(&mut world);
            let c = world.get::<Corpse>(e).unwrap();
            // Whole by the record, it is torn apart: not built.
            assert_eq!((c.live, c.given_up()), (severed, !severed));
            let r = world.resource::<Ragdolls>();
            assert_eq!(r.rest.contains_key(&KILLED), severed);
            assert_eq!(r.falling.get(&KILLED), severed.then_some(&Falling::On), "it does not rest in the air");
            let cut = world.resource::<PhysState>().world.ragdoll_cut(KILLED);
            assert_eq!(cut, if severed { vec![0] } else { vec![] });
        }
    }

    #[test]
    fn a_severed_head_on_the_ground_does_not_hold_the_corpse_up() {
        // The trunk lay on something 200 units over the ground that is gone.
        for (z, asleep) in [(1000.0, false), (808.0, true)] {
            let (mut world, _) = set_aside_on_a_slope([2000.0, 2000.0, z], [1500.0, 2000.0, 608.0], false);
            run_start(&mut world);
            let phys = world.resource::<PhysState>();
            assert!(phys.world.has_ragdoll(KILLED));
            assert_eq!(phys.world.ragdoll_asleep(KILLED), asleep, "trunk at {z}");
        }
    }

    #[test]
    fn a_corpse_forgotten_leaves_nothing_for_its_next_death() {
        let mut r = Ragdolls::default();
        r.rest.insert(KILLED, vec![Some(Iso::IDENTITY)]);
        r.falling.insert(KILLED, Falling::To([1.0, 2.0, 3.0]));
        r.designed.insert(KILLED);
        r.settle_from_stored.insert(KILLED);
        r.from_host.insert(KILLED);
        r.forget(KILLED);
        assert!(r.rest.is_empty() && r.falling.is_empty() && r.designed.is_empty());
        assert!(r.settle_from_stored.is_empty() && r.from_host.is_empty());
    }

    /// Its physics cell unloaded: killed out where physics does not reach (#9144).
    fn unload(world: &mut World) {
        let mut phys = world.resource_mut::<PhysState>();
        let cell = phys.cell_at([0.0; 3]);
        phys.cells.remove(&cell);
    }

    /// Its physics cell loaded again: the player came near.
    fn reload(world: &mut World) {
        let mut phys = world.resource_mut::<PhysState>();
        let cell = phys.cell_at([0.0; 3]);
        phys.cells.insert(cell, nvf_play::phys::LoadedCell::default());
    }

    /// A corpse at rest is left alone by [`pose`] until something happens to it: a hit, its
    /// ground gone, or another place round the player.
    #[test]
    fn a_corpse_at_rest_is_left_alone_until_something_happens_to_it() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, e) = killed(false, false, false);
        world.init_resource::<Time>();
        world.init_resource::<Time<Virtual>>();
        run_start(&mut world);
        let still = |world: &World| lies_still(world.resource::<PhysState>(), world.get::<Corpse>(e).unwrap(), KILLED, false);
        let settle = |world: &mut World| {
            assert!(world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED));
            world.run_system_once(pose).expect("pose runs");
        };
        assert!(!still(&world), "falling");
        settle(&mut world);
        assert!(world.get::<Corpse>(e).unwrap().settled && still(&world));
        // Whole, its trunk's bone is the first of all its bones, to the bit.
        {
            let phys = world.resource::<PhysState>();
            let nodes = phys.world.ragdoll_nodes(KILLED).unwrap();
            assert_eq!(phys.world.ragdoll_trunk_bone(KILLED), nodes.iter().flatten().next().map(|b| b.translation));
        }
        let rest = world.resource::<Ragdolls>().rest.get(&KILLED).cloned();
        world.clear_trackers();
        for _ in 0..100 {
            world.run_system_once(pose).expect("pose runs");
        }
        // Even with zero elapsed time the old loop writes the calm timers. Check
        // the actual system took the shortcut, not just its eligibility predicate.
        assert_eq!(world.entity(e).get_ref::<Corpse>().unwrap().is_changed(), !rest_untouched());
        let c = world.get::<Corpse>(e).unwrap();
        assert!(c.live && c.settled && world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED), "still there, still at rest");
        assert!(world.resource::<Ragdolls>().rest.get(&KILLED).cloned() == rest && world.resource::<Ragdolls>().rested == 1);
        // A hit: it moves, and is looked at again.
        assert!(world.resource_mut::<PhysState>().world.push_ragdoll(KILLED, [0.0; 3], [100.0, 0.0, 0.0]));
        assert!(!still(&world));
        world.run_system_once(pose).expect("pose runs");
        assert!(!world.get::<Corpse>(e).unwrap().settled);
        // One lifted before is slowed until its time is over, at rest or not.
        settle(&mut world);
        world.get_mut::<Corpse>(e).unwrap().capped = 0.5;
        assert!(!still(&world));
        world.get_mut::<Corpse>(e).unwrap().capped = 0.0;
        assert!(still(&world));
        // Not measured against all of its ground yet: looked at until it is.
        world.get_mut::<Corpse>(e).unwrap().measured = false;
        assert!(!still(&world));
        world.run_system_once(pose).expect("pose runs");
        assert!(world.get::<Corpse>(e).unwrap().measured && still(&world));
        // Another place round the player.
        let place = world.get::<Corpse>(e).unwrap().place;
        world.get_mut::<Corpse>(e).unwrap().place = place.map(|(s, w)| (s, w ^ 1));
        assert!(!still(&world));
        world.get_mut::<Corpse>(e).unwrap().place = place;
        // Its ground gone: set aside, its pose kept.
        unload(&mut world);
        assert!(!still(&world));
        world.run_system_once(pose).expect("pose runs");
        assert!(!world.get::<Corpse>(e).unwrap().live && world.resource::<Ragdolls>().rest.contains_key(&KILLED));
    }

    #[test]
    fn only_a_fresh_corpse_left_to_its_ragdoll_is_laid_down_while_it_waits() {
        // #9144: left to its ragdoll, never posed by it, no resting pose to be put back in.
        assert!(waits_unloaded(false, false, false));
        assert!(!waits_unloaded(true, false, false), "already shown dead by deaths.rs");
        assert!(!waits_unloaded(false, true, false), "set aside where its ragdoll laid it");
        assert!(!waits_unloaded(false, false, true), "put back at rest from its stored pose");
    }

    #[test]
    fn killed_where_physics_is_not_loaded_it_falls_in_its_death_pose_and_its_ragdoll_takes_over_later() {
        // #9144: killed two squares off, it stood in the pose it died in until the player
        // came near.
        let (mut world, e) = killed(false, true, false);
        unload(&mut world);
        run_start(&mut world);
        let d = world.get::<Dying>(e).unwrap();
        assert!(d.clip.is_some() && d.t == 0.0, "its death pose plays from its first frame");
        let c = world.get::<Corpse>(e).unwrap();
        assert!(!c.live && c.laid_out && c.lifts == 0 && !c.given_up(), "waiting, not given up on");
        assert!(!world.resource::<PhysState>().world.has_ragdoll(KILLED));
        assert_eq!((world.resource::<Ragdolls>().waited, world.resource::<Ragdolls>().unbuilt), (1, 0));
        // Not shown again, nor counted, on the frames after.
        world.get_mut::<Dying>(e).unwrap().t = 0.5;
        run_start(&mut world);
        assert_eq!(world.get::<Dying>(e).unwrap().t, 0.5, "the clip is not restarted");
        assert_eq!(world.resource::<Ragdolls>().waited, 1);
        // Physics reaches it: its ragdoll is built and has the pose from there on.
        reload(&mut world);
        run_start(&mut world);
        let c = world.get::<Corpse>(e).unwrap();
        assert!(c.live && !c.laid_out && c.ragdolled);
        assert!(world.resource::<PhysState>().world.has_ragdoll(KILLED));
        assert!(world.get::<Dying>(e).unwrap().clip.is_none(), "the ragdoll poses the bones now");
        assert_eq!(world.resource::<Ragdolls>().started, 1);
    }

    #[test]
    fn killed_where_physics_is_not_loaded_without_a_death_pose_it_is_laid_on_its_back_until_it_loads() {
        let (mut world, e) = killed(false, false, false);
        unload(&mut world);
        run_start(&mut world);
        assert!(up(&world, e).z.abs() < 1e-5, "laid on its back: up {:?}", up(&world, e));
        let before = world.get::<Transform>(e).unwrap().rotation;
        run_start(&mut world);
        assert!(world.get::<Transform>(e).unwrap().rotation.abs_diff_eq(before, 1e-6), "turned once");
        reload(&mut world);
        run_start(&mut world);
        assert!(world.get::<Corpse>(e).unwrap().live && world.resource::<PhysState>().world.has_ragdoll(KILLED));
    }

    #[test]
    fn a_corpse_set_aside_or_already_shown_dead_is_left_as_it_is_while_physics_is_away() {
        // Its ragdoll laid it down and was set aside when its ground unloaded (`pose`).
        let (mut world, e) = killed(false, true, false);
        world.get_mut::<Corpse>(e).unwrap().ragdolled = true;
        unload(&mut world);
        run_start(&mut world);
        assert!(world.get::<Dying>(e).unwrap().clip.is_none(), "it keeps the pose it lay in");
        assert!(!world.get::<Corpse>(e).unwrap().laid_out);
        // Shown dead by `deaths.rs` (its ground was not loaded when it died): left so.
        let (mut world, e) = killed(false, false, false);
        world.get_mut::<Corpse>(e).unwrap().laid_out = true;
        unload(&mut world);
        run_start(&mut world);
        assert!((up(&world, e) - Vec3::Z).length() < 1e-6, "not turned");
        assert_eq!(world.resource::<Ragdolls>().waited, 0);
    }

    #[test]
    fn a_corpse_out_of_terrain_lifts_lies_in_its_death_pose_at_its_end() {
        // Its ragdoll posed it, then it fell through the ground more than MAX_LIFTS times.
        let (mut world, e) = killed(false, true, false);
        {
            let mut c = world.get_mut::<Corpse>(e).unwrap();
            c.ragdolled = true;
            c.lifts = MAX_LIFTS + 1;
        }
        run_start(&mut world);
        let d = world.get::<Dying>(e).unwrap();
        assert!(d.clip.is_some() && d.t == crate::deaths::END, "straight at its end");
        assert!(!world.resource::<PhysState>().world.has_ragdoll(KILLED), "not built again");
        // Without a death pose: as it lay (`pose` wrote the lifted pose), the root not turned.
        let (mut world, e) = killed(false, false, false);
        {
            let mut c = world.get_mut::<Corpse>(e).unwrap();
            c.ragdolled = true;
            c.lifts = MAX_LIFTS + 1;
        }
        run_start(&mut world);
        assert!((up(&world, e) - Vec3::Z).length() < 1e-6);
        assert!(world.get::<Corpse>(e).unwrap().laid_out && world.get::<Dying>(e).unwrap().clip.is_none());
    }

    /// A corpse of two bodies, a trunk at `trunk` and a head at `head` (game space), its
    /// ragdoll in the world and its neck cut when `cut`, over land rising 0.4 units a unit
    /// eastwards from z 0 at x 0. The land has a height and no collision: what no box holds
    /// falls through it.
    fn on_a_slope(trunk: [f32; 3], head: [f32; 3], cut: bool) -> (World, Entity) {
        use fnv_collide::ragdoll::{JointKind, RagdollBody, RagdollJoint};
        use fnv_collide::{CollisionObject, Motion, Shape};
        use fnv_world::land::{SIDE, SPACING};
        let mut world = World::new();
        let mut phys = PhysState::default();
        let heights: Vec<f32> = (0..SIDE * SIDE).map(|i| 0.4 * (i % SIDE) as f32 * SPACING).collect();
        let cell = phys.cell_at([2000.0, 2000.0, 0.0]);
        phys.cells.insert(cell, nvf_play::phys::LoadedCell { surface: Some(fnv_world::land_surface::Surface::stored(&heights)), ..Default::default() });
        let body = |name: &str, mass: f32| RagdollBody {
            object: CollisionObject {
                node: Some(name.into()),
                node_block: 0,
                node_transform: Iso::IDENTITY,
                body_transform: Iso::IDENTITY,
                motion: Motion::Dynamic,
                layer: fnv_phys::layers::BIPED,
                mass,
                friction: 0.3,
                restitution: 0.0,
                shape: Shape::Sphere { radius: 8.0 }.into(),
                shell: 0.0,
                material: None,
                wind: false,
            },
            linear_damping: 0.1,
            angular_damping: 0.05,
            stored: Iso::IDENTITY,
            unit: 7.0,
            inertia: None,
        };
        let neck = RagdollJoint { block: 0, a: 1, b: 0, pivot_a: [0.0, 0.0, -15.0], pivot_b: [0.0, 0.0, 15.0], kind: JointKind::Ball, max_friction: 0.0, strength: None };
        let data = Arc::new(Ragdoll { bodies: vec![body("Bip01 Pelvis", 20.0), body("Bip01 Head", 5.0)], joints: vec![neck], problems: vec![] });
        let nodes = [trunk, head].map(|translation| Iso { translation, rotation: Iso::IDENTITY.rotation });
        phys.world.add_ragdoll(&RagdollStart { form_id: KILLED, ragdoll: &data, scale: 1.0, nodes: &nodes, velocity: [0.0; 3], parts: &[], asleep: false });
        if cut {
            assert_eq!(phys.world.cut_ragdoll(KILLED, &[1]), 1);
        }
        world.insert_resource(phys);
        world.init_resource::<Ragdolls>();
        world.init_resource::<Time>();
        world.init_resource::<Time<Virtual>>();
        let bones: Vec<Entity> = (0..3).map(|_| world.spawn((GlobalTransform::IDENTITY, Transform::IDENTITY)).id()).collect();
        let by_name = HashMap::from([("Bip01".to_string(), 0), ("Bip01 Pelvis".to_string(), 1), ("Bip01 Head".to_string(), 2)]);
        let skel = nvf_assets::actor::PreparedSkeleton { parents: vec![None, Some(0), Some(0)], by_name, ..Default::default() };
        let rig = ActorRig { reference: KILLED, base: 1, body: 1, skeleton: String::new(), skel: Arc::new(skel), nodes: bones, base_scale: 1.0 };
        let corpse = Corpse { data, bones: vec![1, 2], body_of: vec![None, Some(0), Some(1)], live: true, ragdolled: true, ..Default::default() };
        let e = world.spawn((rig, corpse, InheritedVisibility::VISIBLE)).id();
        (world, e)
    }

    fn run_pose(world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.run_system_once(pose).expect("pose runs");
    }

    /// The height `pose` wrote to the bone of body `i` (0 the trunk, 1 the head).
    fn drawn_z(world: &World, e: Entity, i: usize) -> f32 {
        let bone = world.get::<ActorRig>(e).unwrap().nodes[i + 1];
        space::to_game(world.get::<Transform>(bone).unwrap().translation)[2]
    }

    /// The height of body `i` in the physics world.
    fn body_z(world: &World, i: usize) -> f32 {
        world.resource::<PhysState>().world.ragdoll_nodes(KILLED).expect("in the world")[i].expect("built").translation[2]
    }

    #[test]
    fn a_head_or_limb_down_the_slope_does_not_lift_the_corpse() {
        // #9270: the ground is 800 high under the trunk and 600 under the head, which lies on
        // it, more than FELL_THROUGH under the ground at the trunk.
        for cut in [true, false] {
            let (mut world, e) = on_a_slope([2000.0, 2000.0, 808.0], [1500.0, 2000.0, 608.0], cut);
            run_pose(&mut world);
            let c = world.get::<Corpse>(e).unwrap();
            assert_eq!((c.live, c.lifts, c.part_lifts), (true, 0, 0), "cut {cut}");
            assert_eq!(world.resource::<Ragdolls>().lifted, 0);
            assert!((body_z(&world, 0) - 808.0).abs() < 0.1 && (body_z(&world, 1) - 608.0).abs() < 0.1, "left where they lie");
        }
    }

    #[test]
    fn a_trunk_under_its_own_ground_is_lifted_and_its_severed_head_left() {
        // A whole corpse's head comes up with it.
        for (cut, head) in [(true, 608.0), (false, 608.0 + 160.0 + LIFT_ABOVE)] {
            let (mut world, e) = on_a_slope([2000.0, 2000.0, 640.0], [1500.0, 2000.0, 608.0], cut);
            world.resource_mut::<Ragdolls>().falling.insert(KILLED, Falling::On);
            run_pose(&mut world);
            assert!(world.resource::<Ragdolls>().falling.is_empty(), "no mark without a pose");
            let c = world.get::<Corpse>(e).unwrap();
            assert_eq!((c.live, c.lifts, c.part_lifts), (false, 1, 0), "taken out to start again");
            assert_eq!(world.resource::<Ragdolls>().lifted, 1);
            assert!((drawn_z(&world, e, 0) - (800.0 + LIFT_ABOVE)).abs() < 0.1, "cut {cut}: {}", drawn_z(&world, e, 0));
            assert!((drawn_z(&world, e, 1) - head).abs() < 0.1, "cut {cut}: {}", drawn_z(&world, e, 1));
        }
    }

    #[test]
    fn a_corpse_whose_ragdoll_leaves_the_world_is_kept_as_it_was_then() {
        // Asleep by the physics before `pose` saw it so: it lies there, it falls no more.
        for asleep in [true, false] {
            let (mut world, _) = on_a_slope([50.0, 2000.0, 28.0], [60.0, 2000.0, 32.0], false);
            world.resource_mut::<Ragdolls>().falling.insert(KILLED, Falling::On);
            if asleep {
                assert!(world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED));
            }
            unload(&mut world);
            run_pose(&mut world);
            let r = world.resource::<Ragdolls>();
            assert!(r.rest.contains_key(&KILLED));
            assert_eq!(r.lies_at(KILLED, 2).is_some(), asleep);
        }
        // Moved by a script while its ragdoll was left behind a seamless door: it stays moved.
        let (mut world, e) = on_a_slope([2000.0, 2000.0, 808.0], [1500.0, 2000.0, 608.0], true);
        world.get_mut::<Corpse>(e).unwrap().live = false;
        let to = [2000.0, 3000.0, 800.0];
        let mut r = world.resource_mut::<Ragdolls>();
        r.falling.insert(KILLED, Falling::To(to));
        r.rest.insert(KILLED, vec![Some(Iso::IDENTITY); 2]);
        run_pose(&mut world);
        let r = world.resource::<Ragdolls>();
        assert_eq!((r.moved_to(KILLED), r.rest[&KILLED][0].unwrap().translation), (Some(to), [0.0; 3]));
        assert!(!world.resource::<PhysState>().world.has_ragdoll(KILLED));
    }

    #[test]
    fn a_corpse_at_rest_is_looked_at_once_and_again_when_it_moves() {
        // At rest under its ground since before `pose` saw it so: lifted.
        let trunk = [2000.0, 2000.0, 640.0];
        let at_rest = || {
            let (mut world, e) = on_a_slope(trunk, [1500.0, 2000.0, 608.0], true);
            assert!(world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED));
            (world, e)
        };
        let (mut world, e) = at_rest();
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().lifts, 1);
        // Measured at rest before: its ground is not asked for again, until a hit moves it.
        let (mut world, e) = at_rest();
        let mut c = world.get_mut::<Corpse>(e).unwrap();
        (c.settled, c.measured) = (true, true);
        run_pose(&mut world);
        assert_eq!((world.get::<Corpse>(e).unwrap().live, world.get::<Corpse>(e).unwrap().lifts), (true, 0));
        assert!(world.resource_mut::<PhysState>().world.push_ragdoll(KILLED, trunk, [0.0, 0.0, 10.0]));
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().lifts, 1);
    }

    #[test]
    fn a_corpse_at_rest_over_a_cell_not_loaded_is_measured_when_it_is() {
        // Its trunk lies on its ground (20 there), its head deep in the cell west of it.
        let (mut world, e) = on_a_slope([50.0, 2000.0, 28.0], [-450.0, 2000.0, -300.0], false);
        assert!(world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED));
        for _ in 0..2 {
            run_pose(&mut world);
            let c = world.get::<Corpse>(e).unwrap();
            assert_eq!((c.live, c.settled, c.measured, c.lifts), (true, true, false, 0));
        }
        let mut phys = world.resource_mut::<PhysState>();
        let west = phys.cell_at([-450.0, 2000.0, 0.0]);
        let flat = [0.0; fnv_world::land::SIDE * fnv_world::land::SIDE];
        phys.cells.insert(west, nvf_play::phys::LoadedCell { surface: Some(fnv_world::land_surface::Surface::stored(&flat)), ..Default::default() });
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().lifts, 1);
    }

    #[test]
    fn a_corpse_put_back_where_it_lay_stuck_in_a_deck_comes_out_on_top() {
        // #6651: a road slab from 35 to 55 over the ground, the pose it last lay in inside it.
        let (mut world, e) = on_a_slope([2000.0, 2000.0, 640.0], [1500.0, 2000.0, 608.0], true);
        assert!(world.resource_mut::<PhysState>().world.add_static_box(0x0900_0001, [2000.0, 2000.0, 845.0], [50.0, 50.0, 10.0]));
        let lay = [[2000.0, 2000.0, 845.0], [2000.0, 2000.0, 875.0]].map(|translation| Some(Iso { translation, rotation: Iso::IDENTITY.rotation }));
        world.resource_mut::<Ragdolls>().rest.insert(KILLED, lay.to_vec());
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().lifts, 1);
        assert!((drawn_z(&world, e, 0) - (855.0 + LIFT_ABOVE)).abs() < 0.5, "{}", drawn_z(&world, e, 0));
        // Its head, cut off since, stays where it is now.
        assert!((drawn_z(&world, e, 1) - 608.0).abs() < 0.1, "{}", drawn_z(&world, e, 1));
    }

    #[test]
    fn a_severed_head_that_keeps_falling_is_given_up_and_the_corpse_comes_to_rest() {
        let (mut world, e) = on_a_slope([2000.0, 2000.0, 810.0], [1500.0, 2000.0, 608.0], true);
        // A floor under the trunk, its top at 800; nothing under the head.
        assert!(world.resource_mut::<PhysState>().world.add_static_box(0x0900_0001, [2000.0, 2000.0, 750.0], [200.0, 200.0, 50.0]));
        let mut frames = 0;
        while !world.get::<Corpse>(e).unwrap().settled {
            frames += 1;
            assert!(frames <= 60 * (MAX_AWAKE as usize + 1), "at rest within its time limit: {:.2} s awake, {} raises", world.get::<Corpse>(e).unwrap().awake, world.get::<Corpse>(e).unwrap().part_lifts);
            world.resource_mut::<PhysState>().world.step();
            run_pose(&mut world);
        }
        let c = world.get::<Corpse>(e).unwrap();
        assert_eq!((c.live, c.lifts, c.part_lifts), (true, 0, MAX_LIFTS), "its head raised to the cap, the corpse never");
        assert_eq!(world.resource::<Ragdolls>().lifted, 0);
        assert!(world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED));
        assert!((body_z(&world, 0) - 810.0).abs() < 10.0, "the trunk lies on its floor: {}", body_z(&world, 0));
        assert!(body_z(&world, 1) < 600.0 - FELL_THROUGH, "given up: {}", body_z(&world, 1));
        // At rest it is left there.
        let head = body_z(&world, 1);
        run_pose(&mut world);
        assert_eq!(body_z(&world, 1), head);
    }

    #[test]
    fn a_severed_head_is_not_raised_while_the_corpse_is_held_or_at_rest() {
        // The player holds the trunk: its time limit does not run, so nothing is raised.
        let (mut world, e) = on_a_slope([2000.0, 2000.0, 810.0], [1500.0, 2000.0, 400.0], true);
        let held = world.resource_mut::<PhysState>().world.grab(fnv_phys::GripOn::Ragdoll(KILLED), [2000.0, 2000.0, 810.0], fnv_phys::HoldParams::default());
        assert!(held.is_some());
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().part_lifts, 0);
        assert!((body_z(&world, 1) - 400.0).abs() < 0.1);
        // Let go, it is.
        world.resource_mut::<PhysState>().world.release_grip(None);
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().part_lifts, 1);
        assert!((body_z(&world, 1) - (600.0 + LIFT_ABOVE)).abs() < 0.1, "{}", body_z(&world, 1));
        // The bones of that frame are the raised ones.
        assert!((drawn_z(&world, e, 1) - (600.0 + LIFT_ABOVE)).abs() < 0.1, "{}", drawn_z(&world, e, 1));
        // One already at rest under the ground is left.
        let (mut world, e) = on_a_slope([2000.0, 2000.0, 810.0], [1500.0, 2000.0, 400.0], true);
        assert!(world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED));
        run_pose(&mut world);
        assert_eq!(world.get::<Corpse>(e).unwrap().part_lifts, 0);
        assert!((body_z(&world, 1) - 400.0).abs() < 0.1);
    }

    #[test]
    fn a_corpse_put_back_at_rest_is_not_woken_by_its_severed_head_under_the_ground() {
        // Its head lies 200 under the ground there, given up, or its corpse drawn anew since
        // or `loaded` from a save, its cut known from the game's record; its trunk lies on
        // its own.
        let (trunk, head) = ([2000.0, 2000.0, 808.0], [1500.0, 2000.0, 400.0]);
        for (raises, loaded) in [(0, false), (MAX_LIFTS, false), (0, true)] {
            let (mut world, e) = set_aside_on_a_slope(trunk, head, false);
            if loaded {
                world.resource_mut::<PhysState>().world.remove_ragdoll(KILLED);
                game_record(&mut world, true);
            }
            world.get_mut::<Corpse>(e).unwrap().part_lifts = raises;
            run_start(&mut world);
            run_pose(&mut world);
            let c = world.get::<Corpse>(e).unwrap();
            assert_eq!((c.live, c.put_back, c.lifts, c.part_lifts, c.capped), (true, true, 0, raises, 0.0));
            assert_eq!((world.resource::<Ragdolls>().restored, world.resource::<Ragdolls>().started), (1, 0));
            assert!(world.resource::<PhysState>().world.ragdoll_asleep(KILLED));
            assert!((body_z(&world, 0) - 808.0).abs() < 0.1 && (body_z(&world, 1) - 400.0).abs() < 0.1, "left where they lay");
        }
        // Still falling, its trunk under the ground too, or nothing left under its trunk (its
        // head in the ground carries nothing): it starts awake, both above the ground.
        for (trunk_z, falling) in [(808.0, true), (700.0, false), (1000.0, false)] {
            let (mut world, e) = set_aside_on_a_slope([2000.0, 2000.0, trunk_z], head, falling);
            run_start(&mut world);
            assert!(!world.get::<Corpse>(e).unwrap().put_back && !world.resource::<PhysState>().world.ragdoll_asleep(KILLED), "trunk at {trunk_z}");
            assert!(body_z(&world, 0) > 800.0 && body_z(&world, 1) > 600.0, "{} {}", body_z(&world, 0), body_z(&world, 1));
        }
    }

    /// Where the killed actor of [`killed`] lay, on its side 40 units from its feet.
    fn lay() -> Iso {
        Iso { translation: [40.0, 10.0, 12.0], rotation: [1.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0] }
    }

    /// The actor of [`killed`] drawn dead again where its body lay (`deaths.rs`): its
    /// skeleton in a parent-child tree under a root in game space, as actors are drawn.
    fn drawn_again(physics: bool) -> (World, Entity, Entity) {
        let (mut world, e) = killed(false, true, false);
        let nodes = world.get::<ActorRig>(e).unwrap().nodes.clone();
        // Game space is z up: the world root turns it to Bevy's.
        let game = Transform::from_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2));
        let place = world.spawn((game, GlobalTransform::from(game))).id();
        world.entity_mut(e).insert(ChildOf(place));
        world.entity_mut(nodes[0]).insert((Transform::IDENTITY, ChildOf(e)));
        world.entity_mut(nodes[1]).insert((Transform::from_xyz(0.0, 0.0, 90.0), ChildOf(nodes[0])));
        world.resource_mut::<Ragdolls>().rest.insert(KILLED, vec![Some(lay())]);
        world.get_mut::<Corpse>(e).unwrap().lies_as_it_lay();
        if !physics {
            unload(&mut world);
        }
        (world, e, nodes[1])
    }

    /// One frame of the ragdolls' systems in the game's order: the physics steps, the bones
    /// written, the transforms propagated, the ragdolls started.
    fn frame(world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world.init_resource::<Time>();
        world.init_resource::<Time<Virtual>>();
        world.resource_mut::<PhysState>().world.step();
        world.run_system_once(pose).unwrap();
        world.run_system_once(lie_still).unwrap();
        let all: Vec<Entity> = world.query_filtered::<Entity, With<Transform>>().iter(world).collect();
        for e in all {
            let g = drawn(world, e);
            world.entity_mut(e).insert(GlobalTransform::from(g));
        }
        run_start(world);
    }

    /// Where `e` is drawn, from the transforms.
    fn drawn(world: &World, e: Entity) -> Affine3A {
        let own = world.get::<Transform>(e).unwrap().compute_affine();
        world.get::<ChildOf>(e).map_or(own, |p| drawn(world, p.parent()) * own)
    }

    /// The pelvis is drawn as it lay.
    #[track_caller]
    fn lies(world: &World, pelvis: Entity, when: &str) {
        let i = game_iso(&drawn(world, pelvis));
        let off = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off(&i.translation, &lay().translation) < 0.02 && off(&i.rotation, &lay().rotation) < 1e-3, "{when}: {i:?}");
    }

    /// #10151: a corpse at rest whose cell loads again lies in its pose from the first frame,
    /// and no bone moves as its ragdoll is put back.
    #[test]
    fn a_resting_corpse_lies_still_in_its_pose_from_the_first_frame() {
        let (mut world, e, pelvis) = drawn_again(true);
        for n in 0..90 {
            frame(&mut world);
            lies(&world, pelvis, &format!("frame {n}"));
        }
        assert!(world.get::<Corpse>(e).unwrap().live);
        assert!(world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED));
        let r = world.resource::<Ragdolls>();
        assert_eq!((r.started, r.restored), (0, 1), "put back at rest, not run again");
    }

    /// The first frame of a cell that comes in can be a long one: a corpse put back at rest
    /// has had no physics time for it. One roused counts from there.
    #[test]
    fn a_long_first_frame_gives_a_corpse_at_rest_no_physics_time() {
        let long = std::time::Duration::from_millis(400);
        for falling in [false, true] {
            let (mut world, e, pelvis) = drawn_again(true);
            if falling {
                world.resource_mut::<Ragdolls>().falling.insert(KILLED, Falling::On);
            }
            frame(&mut world);
            assert!(world.get::<Corpse>(e).unwrap().live);
            world.resource_mut::<Time>().advance_by(long);
            world.resource_mut::<Time<Virtual>>().advance_by(long);
            for _ in 0..24 {
                world.resource_mut::<PhysState>().world.step();
            }
            frame(&mut world);
            let awake = world.get::<Corpse>(e).unwrap().awake;
            if falling {
                assert!(awake > 0.3, "{awake}: it moved all that time");
            } else {
                assert_eq!(awake, 0.0);
                lies(&world, pelvis, "after the long frame");
            }
        }
    }

    /// Drawn in a cell whose physics is not loaded yet, it lies there too, and does not move
    /// when it loads; nor when its actor's root is put on the drawn ground afterwards.
    #[test]
    fn it_lies_there_before_its_physics_loads_and_when_its_root_moves() {
        let (mut world, e, pelvis) = drawn_again(false);
        for n in 0..3 {
            frame(&mut world);
            lies(&world, pelvis, &format!("no physics, frame {n}"));
        }
        assert!(!world.get::<Corpse>(e).unwrap().live && world.get::<Dying>(e).unwrap().clip.is_none());
        reload(&mut world);
        for n in 0..5 {
            frame(&mut world);
            lies(&world, pelvis, &format!("physics in, frame {n}"));
        }
        assert!(world.get::<Corpse>(e).unwrap().live);
        world.get_mut::<Transform>(e).unwrap().translation.z -= 7.0;
        frame(&mut world);
        lies(&world, pelvis, "its root lowered");
    }

    /// Its resting pose comes in after it was shown dead (a save's engine part, a co-op
    /// host's body): it lies in it from then on, its death pose over.
    #[test]
    fn a_pose_that_comes_in_late_takes_over_from_the_death_pose() {
        let (mut world, e, pelvis) = drawn_again(false);
        let mut c = world.get_mut::<Corpse>(e).unwrap();
        (c.laid_out, c.ragdolled) = (true, false);
        frame(&mut world);
        lies(&world, pelvis, "shown in its pose");
        assert!(!world.get::<Corpse>(e).unwrap().laid_out && world.get::<Dying>(e).unwrap().clip.is_none());
    }

    /// Those that must still move after the return do: one that was falling, one a hit or a
    /// blast strikes, one a script moves.
    #[test]
    fn a_returned_corpse_still_falls_and_is_still_thrown() {
        let height = |w: &World| w.resource::<PhysState>().world.ragdoll_center(KILLED).unwrap()[2];
        let (mut world, e, _) = drawn_again(true);
        world.resource_mut::<Ragdolls>().falling.insert(KILLED, Falling::On);
        for _ in 0..10 {
            frame(&mut world);
        }
        assert!(world.get::<Corpse>(e).unwrap().live && height(&world) < lay().translation[2] - 1.0, "it was falling: it falls on");
        type Strike = fn(&mut World);
        let strikes: [(&str, Strike); 3] = [
            ("a hit", |w| {
                w.write_message(ActorPush { form_id: KILLED, point: lay().translation, dv: [0.0, 0.0, 200.0] });
            }),
            ("a blast", |w| {
                w.resource_mut::<PhysState>().world.push_dynamic([40.0, 10.0, 0.0], 100.0, 300.0);
            }),
            ("a script", |w| {
                use bevy::ecs::system::RunSystemOnce;
                w.resource_mut::<Ragdolls>().moved.push((KILLED, [300.0, 200.0, 50.0]));
                w.run_system_once(move_bodies).unwrap();
            }),
        ];
        for (what, strike) in strikes {
            let (mut world, _, pelvis) = drawn_again(true);
            for _ in 0..3 {
                frame(&mut world);
            }
            lies(&world, pelvis, what);
            strike(&mut world);
            for _ in 0..5 {
                frame(&mut world);
            }
            let at = game_iso(&drawn(&world, pelvis)).translation;
            let gone = (0..3).map(|k| (at[k] - lay().translation[k]).powi(2)).sum::<f32>().sqrt();
            assert!(gone > 5.0, "{what}: at {at:?}");
            assert!(!world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED), "{what}");
        }
    }

    /// Every cell a resting body's support is looked for in, loaded.
    fn all_around(world: &mut World) {
        let mut phys = world.resource_mut::<PhysState>();
        for (x, y) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
            let cell = phys.cell_at([x, y, 0.0]);
            phys.cells.insert(cell, nvf_play::phys::LoadedCell::default());
        }
    }

    /// With nothing left under it, it falls; on a floor, or hung there by a designer, it
    /// stays; as it does while a cell beside it, which may hold its floor, is not in.
    #[test]
    fn a_returned_corpse_falls_only_when_nothing_is_left_under_it() {
        for (around, floor, designed, rests) in [(true, false, false, false), (true, true, false, true), (true, false, true, true), (false, false, false, true)] {
            let (mut world, _, _) = drawn_again(true);
            if around {
                all_around(&mut world);
            }
            if floor {
                world.resource_mut::<PhysState>().world.add_static_box(9, [0.0, 0.0, -10.0], [200.0, 200.0, 10.0]);
            }
            if designed {
                world.resource_mut::<Ragdolls>().designed.insert(KILLED);
            }
            frame(&mut world);
            assert_eq!(world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED), rests, "around {around}, floor {floor}, designed {designed}");
        }
    }

    /// A creature that settles from the pose its record stores does so once: come to rest, it
    /// is held in its own pose the next time.
    #[test]
    fn a_designers_pose_is_settled_from_once() {
        let (mut world, e, _) = drawn_again(true);
        world.resource_mut::<Ragdolls>().settle_from_stored.insert(KILLED);
        world.resource_mut::<Ragdolls>().designed.insert(KILLED);
        frame(&mut world);
        assert!(!world.resource::<PhysState>().world.ragdoll_asleep(KILLED), "it settles first");
        world.resource_mut::<PhysState>().world.set_ragdoll_at_rest(KILLED);
        frame(&mut world);
        let r = world.resource::<Ragdolls>();
        assert!(r.settle_from_stored.is_empty() && r.designed.is_empty() && r.rest.contains_key(&KILLED));
        // Taken away and drawn again.
        world.resource_mut::<PhysState>().world.set_ragdoll_aside(KILLED);
        world.get_mut::<Corpse>(e).unwrap().live = false;
        frame(&mut world);
        assert!(world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED));
        // One held in its designer's pose keeps being its designer's.
        let (mut world, _, _) = drawn_again(true);
        world.resource_mut::<Ragdolls>().designed.insert(KILLED);
        for _ in 0..3 {
            frame(&mut world);
        }
        assert!(world.resource::<Ragdolls>().designed.contains(&KILLED));
    }

    #[test]
    fn a_new_host_pose_rewrites_the_bones_under_the_same_root() {
        let (mut world, e, pelvis) = drawn_again(false);
        frame(&mut world);
        lies(&world, pelvis, "first pose");
        let mut moved = lay();
        moved.translation[0] += 100.0;
        world.resource_mut::<Ragdolls>().rest.insert(KILLED, vec![Some(moved)]);
        world.get_mut::<Corpse>(e).unwrap().placed_by_host();
        frame(&mut world);
        assert!((game_iso(&drawn(&world, pelvis)).translation[0] - moved.translation[0]).abs() < 0.02);
    }

    #[test]
    fn a_host_placement_survives_missing_support_and_the_original_hit() {
        let (mut world, e, pelvis) = drawn_again(true);
        all_around(&mut world);
        world.resource_mut::<Ragdolls>().from_host.insert(KILLED);
        world.get_mut::<Corpse>(e).unwrap().velocity = [100.0; 3];
        let hit = || ActorPush { form_id: KILLED, point: lay().translation, dv: [0.0, 0.0, 200.0] };
        world.write_message(hit());
        frame(&mut world);
        lies(&world, pelvis, "the host already saw the hit");
        assert!(world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED));
        assert_eq!(world.get::<Corpse>(e).unwrap().velocity, [0.0; 3]);
        world.resource_mut::<Messages<ActorPush>>().clear();
        world.write_message(hit());
        frame(&mut world);
        assert!(!world.resource::<PhysState>().world.is_ragdoll_at_rest(KILLED), "another hit");
    }

    /// Behind a seamless door drawn ahead, a corpse's ragdoll is not built in the physics
    /// world of the place the player is still in; through the door, it is.
    #[test]
    fn a_corpse_drawn_ahead_behind_a_door_waits_for_the_player() {
        let (mut world, e, pelvis) = drawn_again(true);
        let place = world.get::<ChildOf>(e).unwrap().parent();
        world.entity_mut(place).insert(crate::world::StagedRoot);
        for _ in 0..3 {
            frame(&mut world);
            lies(&world, pelvis, "seen through the door");
        }
        assert!(!world.get::<Corpse>(e).unwrap().live && !world.resource::<PhysState>().world.has_ragdoll(KILLED));
        world.entity_mut(place).remove::<crate::world::StagedRoot>();
        for _ in 0..3 {
            frame(&mut world);
            lies(&world, pelvis, "through the door");
        }
        assert!(world.get::<Corpse>(e).unwrap().live);
    }
}
