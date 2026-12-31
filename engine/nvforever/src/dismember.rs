//! Dismemberment as drawn (docs/spec-notes/dismemberment.md §5–§6). The rules decide in
//! `nvf_play::dismember` and keep the gone parts in the game; here:
//!
//! - **Skins** ([`apply_skins`]): every drawn shape of an actor (`LimbShape`) is drawn
//!   from its partitions: an exploded part's partitions leave the body, its torso section
//!   (the stump) stays, a gone part's torso cap shows on the stump, a severed part's section
//!   cap shows (it leaves with the severed bones). A shape skinned to bones on both sides of
//!   a severed part's cut is cut apart ([`sever_groups`]), each side's triangles weighted
//!   to its own bones only, so none stretches from the body to the piece; the body's
//!   weights on the piece's bones move to anchors on the bone above the cut, the same in
//!   every shape ([`anchor_slots`]). A shape without partitions whose bones
//!   all lie in an exploded part's bone tree (head, hair, eyes, hat) is not drawn. Hidden
//!   shapes are given a mesh with no triangles, so the visibility other systems set
//!   (`RefVisual`) does not bring them back. Done again whenever shapes are spawned
//!   (dressing, a cell coming back, a loaded game), and when another system gave a
//!   redrawn shape a mesh again ([`CutMesh`]): the moving face (`crate::lips`) hands a
//!   dying actor's head, eyes and hair their own meshes back as it lets the face go,
//!   which put an exploded head back on the body (the owner's playtest list 7 item 26).
//!   Drawn as it was before the cut once nothing of it is gone any more.
//!   Each new mesh is watched (`crate::world::LateMeshes::replaced`): Bevy draws a shape
//!   whose mesh changed only if that mesh reached the GPU before it chose the shape's
//!   pipeline, and under the play-time upload limit it may wait behind the gore's models;
//!   unwatched, the corpse vanished until something else changed its meshes (#8177).
//!   A severed part of a corpse with no ragdoll to fall away with ([`stays_put`]) is not
//!   drawn on the body, where it stayed in its place (#10048): it falls as a body of its own.
//! - **Ragdolls** ([`cut_ragdolls`]): a severed part's ragdoll bodies are cut from the rest.
//!   An exploded part's stay, but nothing loose comes to rest on them.
//! - **Severed without a ragdoll** ([`drop_part`]): the part's shapes, on copies of its
//!   bones as they stand, are one of the gore's pieces: a box that falls and comes to rest.
//! - **Gore** ([`throw_gore`], [`move_pieces`]): at an exploded part's gore bone, its
//!   explosion and blood, and the pieces of its limb replacement model and its debris
//!   flying off as small physics bodies (`fnv_phys::gore`) owned by the corpse, so
//!   activating one searches it. The explosion's and the blood's particle emitters ride
//!   on the stump's bone from there on ([`stump_node`], `ExplosionFx::stump`,
//!   `crate::shot_fx`), so the wound keeps bleeding as the body falls (#9455); what they
//!   gave off, their models and the pieces do not. Where no physics is loaded the pieces
//!   fall by themselves ([`afar`]).

use bevy::camera::visibility::DynamicSkinnedMeshBounds;
use bevy::ecs::system::SystemParam;
use bevy::light::NotShadowCaster;
use bevy::math::Affine3A;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::prelude::*;
use fnv_combat::data::BodyPartData;
use fnv_combat::rng::SplitMix;
use fnv_phys::gore::GoreStart;
use fnv_sim::FormId;
use nvf_assets::actor::{dismember_mesh, sever_mesh, skin_weights, LimbShape, PreparedSkeleton};
use nvf_assets::model::{ModelCtx, PreparedModel};
use nvf_assets::nif_material::{HoledCopy, MaterialOverride, ProjectedCopy};
use nvf_assets::NifMaterial;
use nvf_play::combat::{Combat, ExplosionFx, ExplosionLook, ImpactFx};
use nvf_play::dismember::Dismembered;
use nvf_play::phys::{PhysState, StagedPhys};
use nvf_play::script::ScriptState;
use nvf_play::sfx::{PlaySound, Sfx};
use nvf_play::{space, RefVisual};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::limbs::{ActorRig, LimbRig};
use crate::locomotion::{Dying, Locomotion};
use crate::ragdoll::Corpse;
use crate::world::WorldRoot;

mod afar;
use afar::{no_physics_at, Afar, PieceBody};

/// Gore pieces at once, most (`iDebrisMaxCount` when the masters set it; they do not
/// [observed]) [hypothesis: 64].
pub const MAX_PIECES: usize = 64;
/// Pieces lying where no physics is loaded, most: a body torn apart there leaves nothing else
/// to be seen [design].
const MAX_AFAR: usize = 128;

/// A piece's start speed range (units per second), its spin (radians per second) and its
/// mass (kg) [design].
pub const PIECE_SPEED: (f32, f32) = (150.0, 350.0);
pub const PIECE_SPIN: f32 = 12.0;
pub const PIECE_MASS: f32 = 0.5;

/// A severed part that falls as a body of its own ([`drop_part`]) [design]: its mass where
/// the corpse has no ragdoll data to say (kg), the speed the blow gives it (units a second,
/// a knife's or a shot's: it drops beside the body), how much of it upwards, its spin
/// (radians a second), and the frames a cut waits for its corpse to be shown without a ragdoll.
const PART_MASS: f32 = 5.0;
const PART_SPEED: f32 = 60.0;
const PART_LIFT: f32 = 0.5;
const PART_SPIN: f32 = 2.0;
const CUT_FRAMES: u8 = 30;

/// Blood impacts shown for one part, most [design: the BPTD's decal counts are 4 and 6].
pub const MAX_BLOOD: u32 = 6;

/// A gore piece's box: half extents and centre in its frame.
type PieceBox = ([f32; 3], [f32; 3]);

/// A piece of a gore model: its top node, its transform in the model, its shapes with their
/// transforms relative to it.
type Piece = (Option<usize>, Affine3A, Vec<(Affine3A, usize)>);

/// On a shape [`apply_skins`] drew without a gone part.
#[derive(Component)]
struct CutMesh {
    /// The mesh it was given; one that no longer has it was given another by some other
    /// system and is drawn again.
    drawn: AssetId<Mesh>,
    /// The mesh it had before (an NPC's own face or hair, not [`LimbShape::cpu`]), to have
    /// back.
    whole: Handle<Mesh>,
    /// The bind poses it had before (a skinned shape), likewise.
    binds: Option<Handle<SkinnedMeshInverseBindposes>>,
}

impl CutMesh {
    /// For a shape drawn with `mesh` now, its own bind poses `binds`, cut before as `was`, to
    /// be drawn with `new`.
    fn over(was: Option<&CutMesh>, mesh: &Mesh3d, binds: Option<Handle<SkinnedMeshInverseBindposes>>, new: &Handle<Mesh>) -> CutMesh {
        let whole = was.filter(|w| w.drawn == mesh.0.id()).map_or_else(|| mesh.0.clone(), |w| w.whole.clone());
        CutMesh { drawn: new.id(), whole, binds }
    }
}

/// A flying piece of gore.
#[derive(Component)]
struct GorePiece {
    id: u32,
    actor: u32,
    /// It has come to rest (and been measured, [`move_pieces`]).
    settled: bool,
    /// Where it started (game units), to tell its own flight from the corpse's travel.
    start: Vec3,
    /// It goes when its actor's body is no longer drawn, nor about to be drawn again
    /// ([`move_pieces`]); false for a destroyed object's or a blown-up turret's debris, which has
    /// none ([`throw_object_debris`]).
    bound: bool,
    /// Laid by an OnLoad block ([`Dismembered::dressing`]), not thrown, or a severed part:
    /// `PhysWorld::steps`
    /// when it was, until it has come to rest ([`dressing_busy`]).
    laid: Option<u64>,
    /// A severed part ([`drop_part`]), and its location.
    part: Option<u16>,
    /// Laid by an OnLoad block: the loading screen waits for it ([`dressing_busy`]).
    dressing: bool,
    body: PieceBody,
    /// Without a body in the physics, which is not loaded where it is ([`afar`]).
    afar: Option<Afar>,
    /// Where its actor stood, if it was thrown from one.
    feet: Option<Vec3>,
}

/// Physics steps before a laid piece's stillness counts: it starts still and drops from
/// where its limb was [design, #9164].
const LAID_STEPS: u64 = 6;

/// Whether a piece laid at physics step `laid` lies `still` for good at step `now`.
fn laid_to_rest(laid: u64, now: u64, still: bool) -> bool {
    still && now.saturating_sub(laid) >= LAID_STEPS
}

/// An actor's gore on its way to rest: pieces thrown (less those lost), the distances from
/// the corpse of those at rest, and each one's flight from its start, its start's distance
/// from the corpse, and where it lies.
#[derive(Default)]
struct Landed {
    thrown: u32,
    from_corpse: Vec<f32>,
    pieces: Vec<(f32, f32, Vec3)>,
}

impl Landed {
    /// One piece fewer to be measured. Whether none is left.
    fn one_less(&mut self) -> bool {
        self.thrown = self.thrown.saturating_sub(1);
        self.thrown == 0
    }
}

#[derive(Resource)]
struct Gore {
    /// The gone parts drawn per actor reference, and whether its severed ones are left out
    /// ([`stays_put`]).
    applied: HashMap<u32, (Vec<(i32, bool)>, bool)>,
    next: u32,
    /// Pieces in the order they came.
    pieces: Vec<(u32, Entity)>,
    rng: SplitMix,
    /// Explosions waiting for their models (first asked for this frame).
    waiting: Vec<(Dismembered, u8)>,
    /// Box half extents and centre of each piece of a model, by path and node.
    boxes: HashMap<(String, Option<usize>), PieceBox>,
    shapes_redrawn: u32,
    joints_cut: u32,
    thrown: u32,
    /// Pieces removed for leaving the loaded cells or falling through the ground (#3026).
    lost: u32,
    /// Per actor, the pieces thrown and the distances from its corpse those at rest lie
    /// at, for the log line that tells where the gore ended up.
    landed: HashMap<u32, Landed>,
    /// Per actor reference, body bone above a cut and gone bone (skeleton node indices):
    /// the gone bone's pose relative to that body bone when its piece was cut off
    /// ([`anchor_slots`]), so the stump keeps it when the shapes are cut again.
    anchors: HashMap<(u32, usize, usize), Affine3A>,
    /// The severed parts that lie as bodies of their own, by actor and location.
    parts: HashMap<(u32, u16), (u32, Entity)>,
    /// Parts severed in the last [`CUT_FRAMES`], by actor and location: the blow's direction
    /// (`None`: laid, [`Dismembered::dressing`]) and the frames left.
    cuts: HashMap<(u32, u16), (Option<Vec3>, u8)>,
    /// Parts gone already when their actor was drawn first (a loaded game, a cell come back):
    /// they do not fall again.
    old: HashSet<(u32, u16)>,
    /// What [`drop_parts`] has to do: parts to fall, and lying ones to take away.
    falling: Vec<Falling>,
    leaving: Vec<(u32, Entity)>,
    /// Pieces taken away whose bodies are not in the current place's physics: in that of the
    /// place left through a seamless door ([`take_astray`]).
    astray: Vec<u32>,
    /// The pieces without a body ([`GorePiece::afar`]).
    afar: HashSet<u32>,
    parts_dropped: u32,
}

impl Gore {
    /// Take away the oldest pieces past [`MAX_PIECES`], severed parts last. Those lying about
    /// without a body cost the physics nothing and have a number of their own, [`MAX_AFAR`].
    fn make_room(&mut self, commands: &mut Commands, phys: &mut PhysState) {
        for (afar, most) in [(false, MAX_PIECES), (true, MAX_AFAR)] {
            loop {
                let of_these = || self.pieces.iter().enumerate().filter(|(_, p)| self.afar.contains(&p.0) == afar);
                if of_these().count() <= most {
                    break;
                }
                let Some((oldest, _)) = of_these().find(|(_, p)| !self.parts.values().any(|q| q.0 == p.0)).or_else(|| of_these().next()) else { break };
                let (id, e) = self.pieces[oldest];
                self.take_away(id, e, commands, phys);
            }
        }
    }

    /// Whether a severed part of `actor` lies as a body of its own, or waits to fall as one.
    fn apart(&self, actor: u32) -> bool {
        self.parts.keys().any(|k| k.0 == actor) || self.falling.iter().any(|f| f.reference == actor)
    }

    fn take_away(&mut self, id: u32, e: Entity, commands: &mut Commands, phys: &mut PhysState) {
        if !self.afar.remove(&id) && !phys.world.remove_gore(id) {
            self.astray.push(id);
        }
        commands.entity(e).try_despawn();
        self.pieces.retain(|p| p.0 != id);
        self.parts.retain(|_, p| p.0 != id);
    }
}

impl Default for Gore {
    fn default() -> Gore {
        Gore {
            applied: HashMap::new(),
            next: 1,
            pieces: Vec::new(),
            rng: SplitMix(0x60AE),
            waiting: Vec::new(),
            boxes: HashMap::new(),
            shapes_redrawn: 0,
            joints_cut: 0,
            thrown: 0,
            lost: 0,
            landed: HashMap::new(),
            anchors: HashMap::new(),
            parts: HashMap::new(),
            cuts: HashMap::new(),
            old: HashSet::new(),
            falling: Vec::new(),
            leaving: Vec::new(),
            astray: Vec::new(),
            afar: HashSet::new(),
            parts_dropped: 0,
        }
    }
}

pub struct DismemberPlugin;

impl Plugin for DismemberPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Gore>()
            .add_systems(
                Update,
                (apply_skins, cut_ragdolls, throw_gore.before(crate::shot_fx::ShotFxSet).before(nvf_play::sfx::SfxSet), throw_object_debris, move_pieces.after(nvf_play::PlaySet::Physics))
                    .after(nvf_play::PlaySet::Activation)
                    .run_if(resource_exists::<Combat>)
                    .run_if(resource_exists::<PhysState>),
            )
            .add_systems(
                Update,
                drop_parts.after(apply_skins).after(crate::world::apply_place_swap).before(move_pieces).run_if(resource_exists::<PhysState>).run_if(|g: Res<Gore>| !(g.falling.is_empty() && g.leaving.is_empty())),
            )
            .add_systems(Update, take_astray.after(move_pieces).after(throw_gore).after(throw_object_debris).run_if(resource_exists::<PhysState>).run_if(|g: Res<Gore>| !g.astray.is_empty()))
            .add_systems(
                Update,
                dressing_busy.after(throw_gore).after(move_pieces).after(nvf_play::PlaySet::Activation).run_if(resource_exists::<nvf_play::dismember::Dressing>),
            )
            .add_systems(Last, report);
    }
}

/// Take the bodies of pieces that are gone out of the place left through a seamless door (and
/// this one, if the player came back meanwhile): they would be there to search, unseen.
fn take_astray(mut gore: ResMut<Gore>, mut phys: ResMut<PhysState>, mut staged: Option<ResMut<StagedPhys>>) {
    for id in std::mem::take(&mut gore.astray) {
        phys.world.remove_gore(id);
        if let Some(staged) = staged.as_mut().and_then(|s| s.0.as_mut()) {
            staged.world.remove_gore(id);
        }
    }
}

/// Tell the loading screen's picture whether gore an OnLoad block took is still being laid
/// (`nvf_play::dismember::Dressing`, #9164).
fn dressing_busy(gore: Res<Gore>, pieces: Query<&GorePiece>, mut dressing: ResMut<nvf_play::dismember::Dressing>) {
    let busy = gore.waiting.iter().any(|(e, _)| e.dressing) || pieces.iter().any(|p| p.laid.is_some() && p.dressing);
    if dressing.busy != busy {
        dressing.busy = busy;
    }
}

/// The body part data an actor's parts come from.
fn body_parts<'a>(combat: &'a Combat, rig: &ActorRig, limb: Option<&LimbRig>) -> Option<&'a BodyPartData> {
    let id = limb.map(|l| l.data).or_else(|| combat.forms.body_parts_for(FormId(rig.body), &rig.skeleton))?;
    combat.forms.body_parts.get(&id)
}

/// The skeleton node named `name` (any case).
fn node(rig: &ActorRig, name: &str) -> Option<usize> {
    rig.skel.by_name.get(name).copied().or_else(|| rig.skel.names.iter().position(|n| n.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name))))
}

/// Node `root` and every node below it.
fn subtree(rig: &ActorRig, root: usize) -> Vec<usize> {
    let p = &rig.skel.parents;
    (0..p.len())
        .filter(|&i| {
            let mut cur = Some(i);
            let mut steps = 0;
            while let Some(c) = cur {
                if c == root {
                    return true;
                }
                cur = p[c];
                steps += 1;
                if steps > 256 {
                    break;
                }
            }
            false
        })
        .collect()
}

/// The node names (lower case) of the part at `location`.
fn part_names(rig: &ActorRig, data: &BodyPartData, location: u16) -> HashSet<String> {
    part_nodes(rig, data, location as i32).into_iter().filter_map(|n| rig.skel.names[n].as_deref().map(str::to_ascii_lowercase)).collect()
}

/// The steps from the skeleton's root to node `n`.
fn depth(rig: &ActorRig, n: usize) -> usize {
    let mut d = 0;
    let mut cur = rig.skel.parents[n];
    while let Some(c) = cur {
        d += 1;
        cur = rig.skel.parents[c];
        if d > 256 {
            break;
        }
    }
    d
}

/// The severed piece (side 1, 2, …, `sides`) a partition of body part `bp` leaves with:
/// the part itself and its section cap. Its torso section is the stump and stays on the
/// body (dismemberment.md §2.5).
pub fn piece_of(bp: u16, cap: bool, sides: &[u16]) -> Option<u8> {
    let location = match (cap, bp) {
        (true, 101..=113) => bp - 100,
        (false, 0..=13) => bp,
        _ => return None,
    };
    sides.iter().position(|&l| l == location).map(|k| k as u8 + 1)
}

/// Whether the severed parts of an actor stay where they were, for want of a ragdoll to fall
/// away with: it is dead and its corpse's ragdoll was given up ([`Corpse::given_up`]), or it
/// has no corpse though its death is `shown` (a skeleton without a ragdoll; for a frame an
/// actor killed as it got up). One whose ragdoll only waits for the ground under it is not
/// meant: the part falls when it starts (#10048).
fn stays_put(corpse: Option<&Corpse>, shown: bool, dead: bool) -> bool {
    dead && corpse.map_or(shown, Corpse::given_up)
}

/// How a skinned shape carried by bones both of the body and of a gone (severed or
/// exploded) part is cut apart (nvf_assets `sever_mesh`): its drawn triangles by side, the
/// side of each of its joints, the joint carrying a vertex left with no weight on its side
/// (for a piece, its bone nearest the cut; for the body, the nearest bone above the first
/// cut), and per piece the body's joint above its cut. A shape with partitions goes by them
/// (`piece_of`, else `partition_drawn`); one without, triangle by triangle, with the side
/// most of its corners' weight lies on. Last, per side, the triangles of it left
/// undrawn (a piece the shape has no partitions of). With `unseen` ([`stays_put`]) a piece's
/// partition no bone of the shape holds is left undrawn too, not drawn with the body. None
/// for a shape all on one side.
type Sever = (Vec<(u8, Vec<u32>)>, Vec<u8>, Vec<Option<u16>>, Vec<Option<u16>>, Vec<usize>);
fn sever_groups(rig: &ActorRig, shape: &LimbShape, sides: &[(u16, HashSet<String>)], exploded: &BTreeSet<u16>, severed: &BTreeSet<u16>, unseen: bool) -> Option<Sever> {
    let (joints, weights) = skin_weights(&shape.cpu)?;
    let side: Vec<u8> = shape
        .bones
        .iter()
        .map(|b| {
            let b = b.to_ascii_lowercase();
            sides.iter().position(|(_, names)| names.contains(&b)).map_or(0, |k| k as u8 + 1)
        })
        .collect();
    // (With `unseen` one across two severed parts too, gloves over both arms: each has its
    // side of it, though the body has none.)
    if side.iter().all(|&s| s == 0) || !side.contains(&0) && (!unseen || side.iter().all(|&s| s == side[0])) {
        return None;
    }
    let n = sides.len() + 1;
    let joint_depth = |j: usize| node(rig, &shape.bones[j]).map(|i| depth(rig, i));
    let mut fallback = vec![None; n];
    for (k, f) in fallback.iter_mut().enumerate().skip(1) {
        *f = (0..side.len()).filter(|&j| side[j] as usize == k).filter_map(|j| Some((joint_depth(j)?, j))).min().map(|(_, j)| j as u16);
    }
    // The body's joint above a cut: the bone above the piece's top, or the one above
    // that, … ; for the body's fallback, above the first piece's top.
    let above_top = |top: Option<usize>| {
        let mut cur = top.and_then(|t| rig.skel.parents[t]);
        while let Some(c) = cur {
            if let Some(j) = shape.bones.iter().position(|b| rig.skel.names[c].as_deref().is_some_and(|n| n.eq_ignore_ascii_case(b))) {
                return Some(j as u16);
            }
            cur = rig.skel.parents[c];
        }
        None
    };
    let top_of = |names: &HashSet<String>| names.iter().filter_map(|b| node(rig, b)).min_by_key(|&i| depth(rig, i));
    fallback[0] = above_top(sides.iter().filter_map(|(_, names)| top_of(names)).min_by_key(|&i| depth(rig, i)));
    let above: Vec<Option<u16>> = std::iter::once(None).chain(sides.iter().map(|(_, names)| above_top(top_of(names)))).collect();
    let mut groups: Vec<(u8, Vec<u32>)> = (0..n as u8).map(|k| (k, Vec::new())).collect();
    let mut dropped = vec![0; n];
    // The side most of a triangle's corners' weight lies on.
    let heaviest = |t: &[u32; 3]| {
        let mut on = vec![0.0f32; n];
        for &v in t {
            let (Some(j), Some(w)) = (joints.get(v as usize), weights.get(v as usize)) else { continue };
            for c in 0..4 {
                on[side.get(j[c] as usize).copied().unwrap_or(0) as usize] += w[c];
            }
        }
        (0..n).max_by(|&a, &b| on[a].total_cmp(&on[b])).unwrap_or(0)
    };
    if shape.partitions.is_empty() {
        let tris: Vec<u32> = match shape.cpu.indices() {
            Some(i) => i.iter().map(|i| i as u32).collect(),
            None => (0..shape.cpu.count_vertices() as u32).collect(),
        };
        for t in tris.as_chunks::<3>().0 {
            groups[heaviest(t)].1.extend_from_slice(t);
        }
    } else {
        let locations: Vec<u16> = sides.iter().map(|s| s.0).collect();
        // A piece this shape has no partition of (part, torso section or cap) though
        // its bones carry some of it: the feral ghoul's pants, all BP_TORSO over both
        // thighs, left an empty trouser leg on the body (#2677, the owner's playtest of
        // 2026-11-15). Its drawn triangles carried mostly by that piece are not drawn:
        // sent with the piece they hung off the leg's cut or lay apart from it, since
        // nothing in the shape below the thigh holds them to the leg (the owner's
        // playtest of 2026-11-16) [design].
        let unparted: Vec<bool> = std::iter::once(false)
            .chain(locations.iter().enumerate().map(|(i, &l)| {
                fallback[i + 1].is_some() && !shape.partitions.iter().any(|p| [l, l * 1000, 100 + l, 200 + l].contains(&p.body_part))
            }))
            .collect();
        for p in shape.partitions.iter() {
            match piece_of(p.body_part, p.cap, &locations) {
                // (With `unseen` what another part within this one carries, that the shape has no
                // partition of, goes with neither: an arm of one partition, the forearm gone.)
                Some(k) if fallback[k as usize].is_some() => {
                    for t in p.indices.as_chunks::<3>().0 {
                        let on = if unseen && !p.cap { heaviest(t) } else { usize::from(k) };
                        if on != usize::from(k) && unparted[on] {
                            dropped[on] += 1;
                        } else {
                            groups[usize::from(k)].1.extend_from_slice(t);
                        }
                    }
                }
                Some(k) if unseen => dropped[k as usize] += p.indices.len() / 3,
                _ if partition_drawn(p.body_part, p.cap, exploded, severed) => {
                    if p.cap || !unparted.contains(&true) {
                        groups[0].1.extend_from_slice(&p.indices);
                        continue;
                    }
                    for t in p.indices.as_chunks::<3>().0 {
                        let k = heaviest(t);
                        if unparted[k] {
                            dropped[k] += 1;
                        } else {
                            groups[0].1.extend_from_slice(t);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // Nothing leaves or goes and no body triangle reaches into a piece: drawn as before.
    let reaches = |v: &u32| joints[*v as usize].iter().zip(weights[*v as usize]).any(|(&j, w)| w > 0.0 && side.get(j as usize) != Some(&0));
    if dropped.iter().all(|&d| d == 0) && groups.iter().skip(1).all(|g| g.1.is_empty()) && !groups[0].1.iter().any(reaches) {
        return None;
    }
    Some((groups, side, fallback, above, dropped))
}

/// An anchor slot: the shape's joint it stands for, the skeleton node carrying it, the
/// joint's pose relative to that node.
type AnchorSlot = (usize, usize, Affine3A);

/// The anchors of a cut shape's piece joints (`sever_mesh`'s `anchors`): for each joint j
/// on a piece (`side[j] > 0`), a slot past the shape's own joints, carried by the
/// skeleton's first node above that piece's top that lies on the body, with j's pose
/// relative to it. Returned with each slot's (joint, node, pose relative to the node).
///
/// Every shape of the actor takes the same node and pose for a gone bone, so the stump
/// (torso section), its torso cap in another shape and the rest of the body stay together
/// whatever bones each shape happens to be skinned to (#2677: the radscorpion's torso cap
/// shape has no bone above its tail, and its cap left with the tail). The pose is the one
/// at the cut, kept per actor (`Gore::anchors`) for cutting the shapes again later; a part
/// severed before this run (a loaded game) takes the skeleton's bind pose [design].
fn anchor_slots(
    rig: &ActorRig,
    shape: &LimbShape,
    side: &[u8],
    sides: &[(u16, HashSet<String>)],
    fresh: &BTreeSet<u16>,
    globals: &Query<&GlobalTransform>,
    cache: &mut HashMap<(u32, usize, usize), Affine3A>,
) -> (Vec<Option<u16>>, Vec<AnchorSlot>) {
    let on_piece = |n: usize| rig.skel.names[n].as_deref().is_some_and(|name| sides.iter().any(|(_, names)| names.contains(&name.to_ascii_lowercase())));
    // Per side, the body node above the piece's top.
    let above: Vec<Option<usize>> = sides
        .iter()
        .map(|(_, names)| {
            let top = names.iter().filter_map(|b| node(rig, b)).min_by_key(|&i| depth(rig, i))?;
            let mut cur = rig.skel.parents[top];
            while let Some(c) = cur {
                if !on_piece(c) {
                    return Some(c);
                }
                cur = rig.skel.parents[c];
            }
            None
        })
        .collect();
    let mut anchors = vec![None; shape.bones.len()];
    let mut slots = Vec::new();
    for (j, &s) in side.iter().enumerate() {
        if s == 0 {
            continue;
        }
        let (Some(bone), Some(Some(at))) = (node(rig, &shape.bones[j]), above.get(s as usize - 1)) else { continue };
        let at = *at;
        let key = (rig.reference, at, bone);
        let rel = match cache.get(&key) {
            Some(r) => *r,
            None => {
                let now = fresh
                    .contains(&sides[s as usize - 1].0)
                    .then(|| Some(globals.get(rig.nodes[at]).ok()?.affine().inverse() * globals.get(rig.nodes[bone]).ok()?.affine()))
                    .flatten();
                let r = now.unwrap_or_else(|| rig.skel.bind_world[at].inverse() * rig.skel.bind_world[bone]);
                cache.insert(key, r);
                r
            }
        };
        anchors[j] = Some((shape.bones.len() + slots.len()) as u16);
        slots.push((j, at, rel));
    }
    (anchors, slots)
}

/// The nodes of the part at `location`.
fn part_nodes(rig: &ActorRig, data: &BodyPartData, location: i32) -> Vec<usize> {
    data.parts.iter().filter(|p| p.location() == location).filter_map(|p| node(rig, p.node.as_deref()?)).flat_map(|n| subtree(rig, n)).collect()
}

/// Whether the part at `inner` is one of the bones of that at `outer`, a forearm of its arm.
fn lies_within(rig: &ActorRig, data: &BodyPartData, inner: u16, outer: u16) -> bool {
    let nodes = |l: u16| part_nodes(rig, data, i32::from(l)).into_iter().collect::<HashSet<_>>();
    let (inner, outer) = (nodes(inner), nodes(outer));
    !inner.is_empty() && inner.len() < outer.len() && inner.is_subset(&outer)
}

/// The node the blood of the part gone at `location` keeps coming from: its gore bone
/// `at`; of a severed part, whose own bones leave with it, the body's first bone above the
/// cut (`None`: the part is the whole skeleton).
fn stump_node(at: usize, exploded: bool, part: &[usize], parents: &[Option<usize>]) -> Option<usize> {
    if exploded {
        return Some(at);
    }
    let mut n = at;
    while part.contains(&n) {
        n = (*parents.get(n)?)?;
    }
    Some(n)
}

/// Whether a partition of body part `bp` is drawn, given the exploded and severed
/// locations: see the module notes.
pub fn partition_drawn(bp: u16, cap: bool, exploded: &BTreeSet<u16>, severed: &BTreeSet<u16>) -> bool {
    let torso_gone = exploded.contains(&0);
    if torso_gone {
        return false;
    }
    if cap {
        return match bp {
            201..=213 => exploded.contains(&(bp - 200)) || severed.contains(&(bp - 200)),
            101..=113 => severed.contains(&(bp - 100)),
            _ => false,
        };
    }
    // A torso section (X000) is the stump the gone part leaves on the body: drawn.
    match bp {
        0..=13 => !exploded.contains(&bp),
        _ => true,
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn apply_skins(
    mut commands: Commands,
    script: Option<Res<ScriptState>>,
    combat: Res<Combat>,
    rigs: Query<(Ref<ActorRig>, Option<&LimbRig>, Option<&Corpse>, Has<Dying>, Has<Locomotion>, Option<&InheritedVisibility>, Entity)>,
    added: Query<&RefVisual, Added<LimbShape>>,
    mut shapes: Query<(Entity, &RefVisual, &LimbShape, &mut Mesh3d, Option<&CutMesh>, Option<&mut SkinnedMesh>)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut gore: ResMut<Gore>,
    globals: Query<&GlobalTransform>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    mut late: Option<ResMut<crate::world::LateMeshes>>,
    mut events: MessageReader<Dismembered>,
    worn: Query<Worn>,
    parents: Query<&ChildOf>,
    visibility: Query<&Visibility>,
) {
    let Some(game) = script.as_deref().and_then(|s| s.rt.as_ref()).map(|rt| &rt.game) else { return };
    gore.cuts.retain(|_, c| {
        c.1 -= 1;
        c.1 > 0
    });
    for e in events.read().filter(|e| !e.exploded) {
        gore.cuts.insert((e.form_id, e.location as u16), ((!e.dressing).then_some(Vec3::from(e.dir)), CUT_FRAMES));
    }
    let mut respawned: HashSet<u32> = added.iter().map(|r| r.0).collect();
    // A redrawn shape given another mesh since (`CutMesh`): its actor is drawn again.
    for (_, r, _, mesh, cut, _) in &shapes {
        if cut.is_some_and(|c| c.drawn != mesh.0.id()) && !game.limbs_gone(FormId(r.0)).is_empty() && respawned.insert(r.0) {
            info!("dismember: {:08X}'s shape was given its whole mesh back: drawn without its gone parts again", r.0);
        }
    }
    let mut todo = Vec::new();
    for (rig, limb, corpse, dying, animated, vis, holder) in &rigs {
        let actor = FormId(rig.reference);
        let gone = game.limbs_gone(actor);
        // One with neither clips nor a ragdoll has no death to show (`deaths.rs`): known a few
        // frames after the cut, when a ragdoll would be there.
        let cut_now = |l: i32| gore.cuts.get(&(rig.reference, l as u16)).is_some_and(|c| c.1 > CUT_FRAMES - 3);
        let shown = dying || !animated && (gore.applied.get(&rig.reference).is_some_and(|a| a.1) || !gone.iter().any(|g| cut_now(g.0)));
        // Drawn again while its parts lie apart from it, or wait to fall: they stay apart until
        // its new ragdoll starts, and takes them along, or is given up as well.
        let still_apart = || game.is_dead(actor) && corpse.is_none_or(|c| !c.live) && gore.apart(rig.reference);
        let unseen = gone.iter().any(|g| !g.1) && !gone.contains(&(0, true)) && (stays_put(corpse, shown, game.is_dead(actor)) || still_apart());
        if rig.is_added() && !gone.is_empty() {
            // (A cut of an earlier frame was the rig's before this one.)
            let old: Vec<(u32, u16)> = gone.iter().map(|g| (rig.reference, g.0 as u16)).filter(|k| gore.cuts.get(k).is_none_or(|c| c.1 < CUT_FRAMES)).collect();
            gore.old.retain(|k| rigs.iter().any(|r| r.0.reference == k.0));
            gore.old.extend(old);
        }
        let changed = gore.applied.get(&rig.reference).map_or(!gone.is_empty(), |a| a.0 != gone || a.1 != unseen);
        if changed || (respawned.contains(&rig.reference) && !gone.is_empty()) {
            todo.push((rig, limb, corpse, gone, unseen, vis.is_none_or(|v| v.get()), holder));
        }
    }
    for (rig, limb, corpse, gone, unseen, there, holder) in todo {
        let just_drawn = rig.is_added();
        let rig = rig.into_inner();
        let Some(data) = body_parts(&combat, rig, limb) else { continue };
        let exploded: BTreeSet<u16> = gone.iter().filter(|g| g.1).map(|g| g.0 as u16).collect();
        let severed: BTreeSet<u16> = gone.iter().filter(|g| !g.1).map(|g| g.0 as u16).collect();
        // The bones of the parts not drawn at all.
        let blown: HashSet<String> = exploded.iter().chain(severed.iter().filter(|_| unseen)).flat_map(|&l| part_names(rig, data, l)).collect();
        // The severed pieces, side 1, 2, … (0 is the body), and the bones each carries.
        // An exploded part is not cut: its ragdoll bodies stay jointed and undrawn, and its
        // stump (torso section) and torso cap, both weighted mostly to its bones, follow them
        // together.
        // With `unseen`, a part severed within another (a forearm of an arm) has its bones to
        // itself: it falls apart from that. (With a ragdoll the one's bodies carry the other's.)
        let within: Vec<(u16, u16)> = severed.iter().flat_map(|&o| gone.iter().map(move |g| (g.0 as u16, o))).filter(|&(l, o)| lies_within(rig, data, l, o)).collect();
        let sides: Vec<(u16, HashSet<String>)> = severed
            .iter()
            .map(|&l| {
                let mut names = part_names(rig, data, l);
                for (inner, _) in within.iter().filter(|w| unseen && w.1 == l && severed.contains(&w.0)) {
                    let inner = part_names(rig, data, *inner);
                    names.retain(|n| !inner.contains(n));
                }
                (l, names)
            })
            .collect();
        // The bones of what blew apart within a severed part: nothing of those falls with it.
        let burst: Vec<(u16, HashSet<String>)> = within.iter().filter(|w| exploded.contains(&w.0)).map(|w| (w.1, part_names(rig, data, w.0))).collect();
        // Severed since the shapes were last drawn: their bones are still where the cut
        // left them.
        let before: HashSet<u16> = gore.applied.get(&rig.reference).map(|a| a.0.iter().filter(|g| !g.1).map(|g| g.0 as u16).collect()).unwrap_or_default();
        let fresh: BTreeSet<u16> = severed.iter().copied().filter(|l| !before.contains(l)).collect();
        if gone.is_empty() {
            gore.anchors.retain(|k, _| k.0 != rig.reference);
        }
        gore.old.retain(|k| k.0 != rig.reference || gone.contains(&(i32::from(k.1), false)));
        // The parts that fall now: severed since the actor was drawn first, or its ragdoll was
        // given up since they were. None of an actor a script disabled, nor one within a part that
        // fell before: it went with that (the innermost: a foot with its calf, not the thigh the
        // calf came off). One that still waits is made anew when a part within it goes too, or is
        // back, and from its actor's new body when that was drawn again.
        let was = gore.applied.get(&rig.reference);
        let waits = |l: u16| gore.falling.iter().any(|f| f.reference == rig.reference && f.location == l);
        let went = |l: u16| {
            let gone_before = |o: u16| was.is_some_and(|(gone, unseen)| *unseen && gone.contains(&(i32::from(o), false)));
            let around = within.iter().filter(|w| w.0 == l && gone_before(w.1)).map(|w| w.1);
            around.min_by_key(|&o| part_names(rig, data, o).len()).is_some_and(|o| !waits(o))
        };
        let anew = |l: u16| {
            let now = |g: &(i32, bool)| gone.contains(g);
            waits(l) && was.is_some_and(|(was, _)| gone.iter().filter(|g| !was.contains(g)).chain(was.iter().filter(|g| !now(g))).any(|g| lies_within(rig, data, g.0 as u16, l)))
        };
        let first = |l: u16| !gore.old.contains(&(rig.reference, l)) && was.is_none_or(|(gone, unseen)| !unseen || !gone.contains(&(i32::from(l), false)));
        let new_body = |l: u16| gore.falling.iter().any(|f| f.reference == rig.reference && f.location == l && f.holder != holder);
        let falls = |l: u16| unseen && (new_body(l) || there && (anew(l) || !went(l) && first(l)));
        let falls: Vec<bool> = std::iter::once(false).chain(severed.iter().map(|&l| falls(l))).collect();
        let mut loose: Vec<Vec<Loose>> = falls.iter().map(|_| Vec::new()).collect();
        // One that lies there from before goes: the part is back, falls away with a ragdoll
        // now, or falls again.
        let stays = |l: u16| unseen && severed.iter().zip(&falls[1..]).any(|(of, f)| *of == l && !f);
        let leaving: Vec<(u32, Entity)> = gore.parts.iter().filter(|(k, _)| k.0 == rig.reference && !stays(k.1)).map(|(_, p)| *p).collect();
        gore.leaving.extend(leaving);
        gore.falling.retain(|f| f.reference != rig.reference || stays(f.location));
        let torso_gone = exploded.contains(&0);
        let mut redrawn = 0;
        let mut watched = 0;
        // Shapes cut apart, the triangles that leave, and per side those not drawn.
        let mut cut = (0, 0, vec![0; sides.len() + 1]);
        let locations: Vec<u16> = severed.iter().copied().collect();
        for (e, r, shape, mut mesh, was_cut, skin) in &mut shapes {
            if r.0 != rig.reference {
                continue;
            }
            let binds = was_cut.map_or_else(|| skin.as_ref().map(|s| s.inverse_bindposes.clone()), |w| w.binds.clone());
            // How the shape is worn, to fall so: beneath a fade, a cloak or an effect's copy.
            let look = worn.get(e).ok().and_then(|(material, over, fading, holed, projected, no_shadow)| {
                // Detached meshes no longer inherit the live model's hidden ancestors.
                if std::iter::once(e).chain(parents.iter_ancestors(e)).any(|node| matches!(visibility.get(node), Ok(Visibility::Hidden))) {
                    return None;
                }
                let material = nvf_play::fade::persistent_material(&material?.0, over, fading, holed, projected).clone();
                Some((material, no_shadow))
            });
            let node_of = |b: &String| node(rig, b);
            if let Some((mut groups, side, fallback, above, dropped)) = sever_groups(rig, shape, &sides, &exploded, &severed, unseen).filter(|_| !torso_gone) {
                let whole = shape.mesh();
                if unseen {
                    // Nothing is left on the body of a shape on gone parts alone: gloves, one arm
                    // severed and the other blown apart.
                    if shape.partitions.is_empty() && shape.bones.iter().all(|b| blown.contains(&b.to_ascii_lowercase())) {
                        groups[0].1.clear();
                    }
                    // The pieces' triangles go: with a part that falls, or undrawn.
                    for (k, tris) in groups.iter_mut().skip(1) {
                        let tris = std::mem::take(tris);
                        cut.2[*k as usize] += tris.len() / 3;
                        let Some((material, no_shadow)) = look.clone().filter(|_| falls[*k as usize] && !tris.is_empty()) else { continue };
                        let Some(binds) = shape.binds.clone() else { continue };
                        let mesh = sever_mesh(&whole, &[(*k, tris)], &side, &fallback, &above, &[]);
                        loose[*k as usize].push(Loose { mesh, skin: Some((shape.bones.iter().map(node_of).collect(), binds)), shape: e, at: Affine3A::IDENTITY, material, no_shadow });
                    }
                }
                cut.0 += 1;
                cut.2.iter_mut().zip(&dropped).for_each(|(all, d)| *all += d);
                cut.1 += groups.iter().filter(|g| g.0 > 0).map(|g| g.1.len() / 3).sum::<usize>();
                // The shape's own joints, then the anchors of its gone ones.
                let mut anchors = Vec::new();
                if let (Some(mut skin), Some(base)) = (skin, shape.binds.as_ref().and_then(|b| bindposes.get(b)).map(|b| b.to_vec())) {
                    let own = shape.bones.len();
                    if skin.joints.len() >= own && base.len() == own {
                        let slots;
                        (anchors, slots) = anchor_slots(rig, shape, &side, &sides, &fresh, &globals, &mut gore.anchors);
                        let mut joints = skin.joints[..own].to_vec();
                        let mut inverse = base.clone();
                        for (j, at, rel) in slots {
                            joints.push(rig.nodes[at]);
                            inverse.push(Mat4::from(rel) * base[j]);
                        }
                        skin.inverse_bindposes = bindposes.add(SkinnedMeshInverseBindposes::from(inverse));
                        skin.joints = joints;
                    }
                }
                let new = meshes.add(sever_mesh(&whole, &groups, &side, &fallback, &above, &anchors));
                commands.entity(e).try_insert(CutMesh::over(was_cut, &mesh, binds, &new));
                mesh.0 = new;
                watched += u32::from(late.as_deref_mut().is_some_and(|l| l.replaced(e)));
                redrawn += 1;
                continue;
            }
            // Not cut apart (any more): on its own bones, without the anchors of a cut.
            if let (Some(mut skin), Some(own)) = (skin.filter(|s| was_cut.is_some() && s.joints.len() > shape.bones.len()), binds.clone()) {
                skin.joints.truncate(shape.bones.len());
                skin.inverse_bindposes = own;
            }
            // A shape wholly on a part that falls: its own mesh (hair, eyes, a hat), with the
            // section caps of that part, without the stump and its cap.
            let on = sides.iter().position(|(_, names)| !shape.bones.is_empty() && shape.bones.iter().all(|b| names.contains(&b.to_ascii_lowercase()))).map_or(0, |k| k + 1);
            let burst = |l: u16| burst.iter().any(|(of, names)| *of == l && shape.bones.iter().all(|b| names.contains(&b.to_ascii_lowercase())));
            if let Some((material, no_shadow)) = look.filter(|_| falls[on] && !burst(sides[on - 1].0)) {
                let of = [sides[on - 1].0];
                let mesh = dismember_mesh(&shape.mesh(), &shape.partitions, |p| piece_of(p.body_part, p.cap, &of).is_some() || !p.cap && p.body_part <= 13 && !exploded.contains(&p.body_part));
                let skin = shape.binds.clone().map(|b| (shape.bones.iter().map(node_of).collect(), b));
                // (A skinned shape without binds is drawn in place at the actor's root.)
                let at = globals.get(e).map_or(Affine3A::IDENTITY, GlobalTransform::affine);
                if mesh.indices().is_none_or(|i| !i.is_empty()) && (skin.is_some() || skin_weights(&mesh).is_none()) {
                    loose[on].push(Loose { mesh, skin, shape: e, at, material, no_shadow });
                }
            }
            let all_blown = !shape.bones.is_empty() && shape.bones.iter().all(|b| blown.contains(&b.to_ascii_lowercase()));
            let new = if gone.is_empty() {
                None
            } else if shape.partitions.is_empty() {
                (torso_gone || all_blown).then(|| dismember_mesh(&shape.cpu, &[], |_| false))
            } else {
                // By each partition's own flag: a cap partition may share a shape with
                // drawn ones (dismemberment.md §2.5). With `unseen`, what would leave with a
                // severed part goes, and so does skin of any part on its bones alone (a hat
                // whose partition says torso); the stump and its cap stay whatever holds them.
                let left = |p: &nvf_assets::actor::Partition| unseen && (piece_of(p.body_part, p.cap, &locations).is_some() || all_blown && !p.cap && p.body_part <= 13);
                let keep = |p: &nvf_assets::actor::Partition| partition_drawn(p.body_part, p.cap, &exploded, &severed) && !left(p);
                (shape.partitions.iter().any(|p| p.cap) || !shape.partitions.iter().all(keep)).then(|| dismember_mesh(&shape.mesh(), &shape.partitions, keep))
            };
            if let Some(new) = new {
                let new = meshes.add(new);
                commands.entity(e).try_insert(CutMesh::over(was_cut, &mesh, binds, &new));
                mesh.0 = new;
            } else if let Some(was) = was_cut {
                // Nothing of it is gone any more: as before the cut, unless another system
                // gave it a mesh meanwhile.
                commands.entity(e).try_remove::<CutMesh>();
                if was.drawn != mesh.0.id() {
                    continue;
                }
                mesh.0 = was.whole.clone();
            } else {
                continue;
            }
            watched += u32::from(late.as_deref_mut().is_some_and(|l| l.replaced(e)));
            redrawn += 1;
        }
        if watched > 0 {
            // #8177: the new meshes wait for the GPU behind the frame's other uploads (the
            // gore's models and textures); marked again over the next frames so that the
            // body is drawn once they are there.
            info!("dismember: {:08X}: {watched} shapes given new meshes under the GPU upload limit: watched until they are drawn", rig.reference);
        }
        if unseen {
            let parts: Vec<String> = severed.iter().zip(&cut.2[1..]).map(|(l, n)| format!("{l} ({n} triangles)")).collect();
            info!("dismember: {:08X} has no ragdoll for its severed parts to fall away with: not drawn on the body: {}", rig.reference, parts.join(", "));
        } else if cut.0 > 0 {
            let undrawn: usize = cut.2.iter().sum();
            let undrawn = if undrawn > 0 { format!(", {undrawn} triangles of shapes without partitions of a severed part not drawn") } else { String::new() };
            info!("dismember: {:08X} cut apart for severed {:?}: {} shapes, {} triangles leave with the pieces{undrawn}", rig.reference, severed.iter().collect::<Vec<_>>(), cut.0, cut.1);
        }
        for ((&location, loose), _) in severed.iter().zip(loose.into_iter().skip(1)).zip(&falls[1..]).filter(|(_, f)| **f) {
            let inner = |severed_only: bool| within.iter().filter(|w| w.1 == location && (!severed_only || severed.contains(&w.0))).flat_map(|w| part_nodes(rig, data, i32::from(w.0))).collect::<HashSet<_>>();
            let (apart, lighter) = (inner(true), inner(false));
            let nodes: Vec<usize> = part_nodes(rig, data, i32::from(location)).into_iter().filter(|n| !apart.contains(n)).collect();
            let mass = corpse.map_or(0.0, |c| c.body_bones().iter().zip(&c.data.bodies).filter(|(b, _)| nodes.contains(b) && !lighter.contains(b)).map(|(_, b)| b.object.mass).sum::<f32>());
            let mass = if mass > 0.0 && mass.is_finite() { mass } else { PART_MASS };
            gore.falling.push(Falling { reference: rig.reference, holder, just_drawn, location, nodes, skel: rig.skel.clone(), mass, loose });
        }
        gore.shapes_redrawn += redrawn;
        debug!("dismember: {:08X} drawn without {:?}, with stumps for {:?}: {redrawn} shapes", rig.reference, exploded, severed);
        gore.applied.insert(rig.reference, (gone, unseen));
    }
}

/// How a shape is drawn: its material and what may lie over it
/// (`nvf_play::fade::persistent_material`), and whether it casts no shadow.
type Worn = (
    Option<&'static MeshMaterial3d<NifMaterial>>,
    Option<&'static MaterialOverride>,
    Option<&'static nvf_play::fade::Fading>,
    Option<&'static HoledCopy>,
    Option<&'static ProjectedCopy>,
    Has<NotShadowCaster>,
);

/// A shape of a severed part, to fall with it ([`drop_part`]).
struct Loose {
    mesh: Mesh,
    /// Per joint the skeleton's node, and the bind poses; `None` for a shape hung from a bone.
    skin: Option<(Vec<Option<usize>>, Handle<SkinnedMeshInverseBindposes>)>,
    /// The shape on the body, and where it was at the cut (of use hung from a bone).
    shape: Entity,
    at: Affine3A,
    material: Handle<NifMaterial>,
    no_shadow: bool,
}

/// A severed part to fall ([`drop_parts`]): its actor, location and bones, its mass (kg) and
/// its shapes.
struct Falling {
    reference: u32,
    /// The body it was cut from, and whether that was drawn in the same frame: its bones stand
    /// nowhere until the next.
    holder: Entity,
    just_drawn: bool,
    location: u16,
    /// Of the skeleton it had at the cut.
    nodes: Vec<usize>,
    skel: Arc<PreparedSkeleton>,
    mass: f32,
    loose: Vec<Loose>,
}

/// Take away the severed parts that are back, and let those just severed (or left by their
/// ragdoll) fall: apart from [`apply_skins`], so that it needs no physics. One over ground
/// that is not loaded yet waits for it; so does one in a place only drawn ahead or just left
/// (a seamless door's), whose ground physics does not have, and one whose actor is only drawn
/// again ([`DrawnAgain`]).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn drop_parts(
    mut commands: Commands,
    rigs: Query<(Entity, &ActorRig, Option<&Corpse>, Option<&InheritedVisibility>)>,
    again: DrawnAgain,
    parents: Query<&ChildOf>,
    roots: Query<(Entity, Has<WorldRoot>), Or<(With<WorldRoot>, With<crate::world::StagedRoot>)>>,
    globals: Query<&GlobalTransform>,
    mut meshes: ResMut<Assets<Mesh>>,
    bindposes: Res<Assets<SkinnedMeshInverseBindposes>>,
    mut phys: ResMut<PhysState>,
    mut gore: ResMut<Gore>,
) {
    for (id, e) in std::mem::take(&mut gore.leaving) {
        gore.take_away(id, e, &mut commands, &mut phys);
    }
    for mut part in std::mem::take(&mut gore.falling) {
        // Gone with its actor, or with one a script disabled since, as a part that lies there.
        let body = rigs.iter().find(|r| r.1.reference == part.reference);
        if !body.is_some_and(|(.., vis)| vis.is_none_or(|v| v.get())) && !again.waits(part.reference) {
            continue;
        }
        // Its actor is drawn again: it waits for the new body, to be cut from that one
        // ([`apply_skins`]), for the new body's bones to stand where they lie, and for its
        // ragdoll, which takes the part along if it starts.
        let Some((_, rig, corpse, _)) = body.filter(|b| b.0 == part.holder) else {
            gore.falling.push(part);
            continue;
        };
        if std::mem::take(&mut part.just_drawn) || corpse.is_some_and(|c| !c.live && !c.given_up()) {
            gore.falling.push(part);
            continue;
        }
        // Gone with its bones, when the actor was given another skeleton.
        if !Arc::ptr_eq(&rig.skel, &part.skel) {
            continue;
        }
        let at = top_of(rig, &part.nodes).and_then(|n| globals.get(rig.nodes[n]).ok()).map(|g| game_pose(g).0.to_array());
        let ready = at.is_none_or(|at| phys.ready_at(at));
        // The root of the place the actor is in now.
        let root = parents.iter_ancestors(rig.nodes[0]).find_map(|a| roots.get(a).ok()).or_else(|| roots.iter().find(|r| r.1));
        match root {
            Some((root, true)) if ready => drop_part(&mut commands, &mut meshes, &bindposes, &globals, &mut phys, &mut gore, rig, part, root),
            _ => gore.falling.push(part),
        }
    }
}

/// The bone of a part's (`nodes`) that the others hang from.
fn top_of(rig: &ActorRig, nodes: &[usize]) -> Option<usize> {
    nodes.iter().copied().min_by_key(|&n| depth(rig, n))
}

/// Let `part` of `rig`'s fall as a body of its own: its shapes hang from copies of its bones,
/// as these stand now, under one box of the gore's (`fnv_phys::gore`) around them, so it falls,
/// is searched as its corpse, and goes with it as the gore does. It does not bend: a head has
/// nothing to, and a limb falls in the pose the corpse had [design, #10048].
#[allow(clippy::too_many_arguments)]
fn drop_part(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
    globals: &Query<&GlobalTransform>,
    phys: &mut PhysState,
    gore: &mut Gore,
    rig: &ActorRig,
    Falling { location, nodes, mass, mut loose, .. }: Falling,
    root: Entity,
) {
    // The bones may have moved since the cut, if the part waited.
    for l in &mut loose {
        l.at = globals.get(l.shape).map_or(l.at, GlobalTransform::affine);
    }
    let global = |n: usize| globals.get(rig.nodes[n]).ok();
    let Some(top) = top_of(rig, &nodes) else { return };
    let (Some(at), Ok(root_at)) = (global(top), globals.get(root)) else { return };
    let (mut p, m) = game_pose(at);
    let m = if m.determinant() > 0.5 { m } else { Mat3::IDENTITY };
    let turn = Quat::from_mat3(&m);
    // From the world to the piece's frame.
    let into = (root_at.affine() * Affine3A::from_rotation_translation(turn, p)).inverse();
    let bone = |n: Option<usize>| n.filter(|n| nodes.contains(n)).unwrap_or(top);
    let place = |n: usize| global(n).map_or(Affine3A::IDENTITY, |g| into * g.affine());
    // The box around the vertices as they are posed.
    let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let (mut triangles, mut finite) = (0, p.is_finite() && into.is_finite());
    for l in &loose {
        let Some(at) = l.mesh.attribute(Mesh::ATTRIBUTE_POSITION).and_then(|a| a.as_float3()) else { continue };
        let posed: Vec<Affine3A> = match &l.skin {
            Some((joints, binds)) => {
                let Some(binds) = bindposes.get(binds) else { continue };
                joints.iter().zip(binds.iter()).map(|(j, b)| place(bone(*j)) * Affine3A::from_mat4(*b)).collect()
            }
            None => vec![into * l.at],
        };
        let weights = l.skin.as_ref().and_then(|_| skin_weights(&l.mesh));
        let used: Vec<usize> = l.mesh.indices().map_or_else(|| (0..at.len()).collect(), |i| i.iter().collect());
        triangles += used.len() / 3;
        for v in used {
            let q = Vec3::from(at[v]);
            let q = match weights {
                Some((j, w)) => (0..4).filter(|&c| w[v][c] > 0.0).filter_map(|c| Some(posed.get(j[v][c] as usize)?.transform_point3(q) * w[v][c])).sum(),
                None => posed[0].transform_point3(q),
            };
            finite &= q.is_finite();
            (min, max) = (min.min(q), max.max(q));
        }
    }
    if triangles == 0 || !finite {
        info!("dismember: {:08X} part at location {location} has nothing to fall", rig.reference);
        return;
    }
    let (half, center) = (((max - min) * 0.5).max(Vec3::ONE), (min + max) * 0.5);
    // Not from under the terrain, where a corpse that fell through it had the part: its middle
    // and the corners of its box go over what stands there, as a ragdoll's bodies do.
    let corner = |k: usize| center + half * Vec3::new([-1.0, 1.0][k & 1], [-1.0, 1.0][k >> 1 & 1], [-1.0, 1.0][k >> 2]);
    let points: Vec<(usize, [f32; 3])> = std::iter::once(center).chain((0..8).map(corner)).map(|q| (p + m * q).to_array()).enumerate().collect();
    if let Some(lift) = phys.lift_from_under(&points, 0.0) {
        p.z += lift.up;
    }
    let id = gore.next;
    gore.next = gore.next.wrapping_add(1).max(1);
    let blow = gore.cuts.get(&(rig.reference, location)).copied();
    let (push, spin) = match blow {
        Some((Some(dir), _)) => (dir.normalize_or_zero() * PART_SPEED + Vec3::Z * PART_SPEED * PART_LIFT, random_dir(&mut gore.rng) * PART_SPIN),
        _ => (Vec3::ZERO, Vec3::ZERO),
    };
    phys.world.add_gore(&GoreStart {
        id,
        actor: rig.reference,
        translation: p.to_array(),
        rotation: rows(m),
        half_extents: half.to_array(),
        center: center.to_array(),
        linvel: push.to_array(),
        angvel: spin.to_array(),
        mass,
    });
    // It starts still or nearly: it lies only once it has had the steps to fall.
    let laid = Some(phys.world.steps());
    let holder = commands.spawn((Transform::from_translation(p).with_rotation(turn), Visibility::Inherited, ChildOf(root), GorePiece { id, actor: rig.reference, settled: false, start: p, bound: true, laid, part: Some(location), dressing: matches!(blow, Some((None, _))), body: PieceBody { half, center, mass }, afar: None, feet: None })).id();
    let shapes = loose.len();
    let mut bones: HashMap<usize, Entity> = HashMap::new();
    for l in loose {
        let mut mesh = l.mesh;
        let _ = l.skin.is_some().then(|| mesh.generate_skinned_mesh_bounds());
        let drawn = (Mesh3d(meshes.add(mesh)), MeshMaterial3d(l.material), Visibility::Inherited, ChildOf(holder));
        let e = match l.skin {
            Some((joints, inverse_bindposes)) => {
                let joints = joints.into_iter().map(bone).map(|n| *bones.entry(n).or_insert_with(|| commands.spawn((Transform::from_matrix(Mat4::from(place(n))), Visibility::Inherited, ChildOf(holder))).id())).collect();
                commands.spawn((drawn, Transform::IDENTITY, SkinnedMesh { inverse_bindposes, joints }, DynamicSkinnedMeshBounds)).id()
            }
            None => commands.spawn((drawn, Transform::from_matrix(Mat4::from(into * l.at)))).id(),
        };
        if l.no_shadow {
            commands.entity(e).insert(NotShadowCaster);
        }
    }
    gore.pieces.push((id, holder));
    gore.parts.insert((rig.reference, location), (id, holder));
    gore.parts_dropped += 1;
    gore.make_room(commands, phys);
    info!(
        "dismember: {:08X} part at location {location} falls as a body of its own from ({:.0}, {:.0}, {:.0}): {shapes} shapes, {triangles} triangles, {:.0} x {:.0} x {:.0} units, {mass:.1} kg",
        rig.reference,
        p.x,
        p.y,
        p.z,
        half.x * 2.0,
        half.y * 2.0,
        half.z * 2.0
    );
}

/// The ragdoll bodies of the part at `location`.
fn bodies_of_part(rig: &ActorRig, data: &BodyPartData, corpse: &Corpse, location: i32) -> Vec<usize> {
    let nodes = part_nodes(rig, data, location);
    corpse.body_bones().iter().enumerate().filter(|(_, b)| nodes.contains(b)).map(|(i, _)| i).collect()
}

/// The ragdoll bodies of each part the game's record has severed (not exploded) from the
/// actor, by location: part by part, as one can lie within another (a forearm of its arm).
pub(crate) fn severed_bodies(game: &fnv_game::Game, combat: &Combat, rig: &ActorRig, corpse: &Corpse, limb: Option<&LimbRig>) -> Vec<(i32, Vec<usize>)> {
    let gone = game.limbs_gone(FormId(rig.reference));
    if !gone.iter().any(|g| !g.1) {
        return Vec::new();
    }
    let Some(data) = body_parts(combat, rig, limb) else { return Vec::new() };
    gone.iter().filter(|g| !g.1).map(|&(l, _)| (l, bodies_of_part(rig, data, corpse, l))).filter(|(_, b)| !b.is_empty()).collect()
}

/// Cut each severed part's ragdoll bodies from the rest, and let what is loose pass those of
/// an exploded one, of which nothing is drawn (when another part goes, and again after the
/// ragdoll is built anew).
fn cut_ragdolls(script: Option<Res<ScriptState>>, combat: Res<Combat>, corpses: Query<(&ActorRig, &Corpse, Option<&LimbRig>)>, mut phys: ResMut<PhysState>, mut gore: ResMut<Gore>) {
    let Some(game) = script.as_deref().and_then(|s| s.rt.as_ref()).map(|rt| &rt.game) else { return };
    for (rig, corpse, limb) in &corpses {
        if !corpse.live {
            continue;
        }
        let gone = game.limbs_gone(FormId(rig.reference));
        if gone.is_empty() {
            continue;
        }
        let Some(data) = body_parts(&combat, rig, limb) else { continue };
        let blown = gone.iter().filter(|g| g.1).count();
        if !phys.world.ragdoll_parts_changed(rig.reference, [gone.len() - blown, blown]) {
            continue;
        }
        for &(location, _) in gone.iter().filter(|g| g.1) {
            // An exploded torso takes everything ([`partition_drawn`]).
            let bodies: Vec<usize> = if location == 0 { (0..corpse.body_bones().len()).collect() } else { bodies_of_part(rig, data, corpse, location) };
            phys.world.set_ragdoll_undrawn(rig.reference, &bodies);
        }
        for (location, bodies) in severed_bodies(game, &combat, rig, corpse, limb) {
            let n = phys.world.cut_ragdoll(rig.reference, &bodies);
            if n > 0 {
                gore.joints_cut += n as u32;
                info!("dismember: {:08X} part at location {location} cut from its ragdoll ({n} joint(s))", rig.reference);
            }
        }
    }
}

/// A unit vector in a random direction.
fn random_dir(rng: &mut SplitMix) -> Vec3 {
    let z = rng.next_f32() * 2.0 - 1.0;
    let a = rng.next_f32() * std::f32::consts::TAU;
    let r = (1.0 - z * z).max(0.0).sqrt();
    Vec3::new(r * a.cos(), r * a.sin(), z)
}

/// A game-space pose of a node's world transform (Bevy space).
fn game_pose(g: &GlobalTransform) -> (Vec3, Mat3) {
    let a = g.affine();
    let col = |c: bevy::math::Vec3A| Vec3::from(space::to_game(Vec3::from(c))).normalize_or_zero();
    (Vec3::from(space::to_game(Vec3::from(a.translation))), Mat3::from_cols(col(a.matrix3.x_axis), col(a.matrix3.y_axis), col(a.matrix3.z_axis)))
}

/// Row-major 3×3 of a rotation.
fn rows(m: Mat3) -> [f32; 9] {
    m.transpose().to_cols_array()
}

/// The parts whose gore is thrown, of those gone this frame. An exploded torso takes the
/// whole body (`fnv_combat::dismember::parts_gone`, #7231): the head and limbs recorded gone
/// with it throw nothing of their own, so the picture stays one explosion, the torso's, as
/// before they were recorded [design]. Co-op guests receive the host's parts in one frame
/// too (`coop::replication::dismember_in`).
fn gore_thrown(events: Vec<Dismembered>) -> Vec<Dismembered> {
    let whole: HashSet<u32> = events.iter().filter(|e| e.exploded && e.location == 0).map(|e| e.form_id).collect();
    events.into_iter().filter(|e| e.location == 0 || !whole.contains(&e.form_id)).collect()
}

#[allow(clippy::too_many_arguments)]
fn throw_gore(
    mut commands: Commands,
    mut events: MessageReader<Dismembered>,
    combat: Res<Combat>,
    sim: Res<nvf_play::sim::SimState>,
    sfx: Option<Res<Sfx>>,
    rigs: Query<(Entity, &ActorRig)>,
    globals: Query<&GlobalTransform>,
    root: Query<Entity, With<WorldRoot>>,
    mut models: ModelCtx,
    mut phys: ResMut<PhysState>,
    (mut explosions, mut impacts, mut sounds): (MessageWriter<ExplosionFx>, MessageWriter<ImpactFx>, MessageWriter<PlaySound>),
    mut gore: ResMut<Gore>,
    script: Option<Res<ScriptState>>,
) {
    let mut due: Vec<(Dismembered, u8)> = std::mem::take(&mut gore.waiting);
    due.extend(gore_thrown(events.read().copied().collect()).into_iter().map(|e| (e, 0)));
    let Ok(world_root) = root.single() else { return };
    for (e, tries) in due {
        let Some(data) = combat.forms.body_parts.get(&e.data) else { continue };
        let Some(part) = data.parts.get(e.part) else { continue };
        let (actor, rig) = rigs.iter().find(|(_, r)| r.reference == e.form_id).unzip();
        // The gore bone (`NAM4`, else the part's node), else the hit's point. The blood
        // spout and the explosion go at the bone's gore offset, in the bone's axes
        // [documented: GECK wiki Body Part, "translation of the blood spurt relative to the
        // Target Bone"]. The replacement model goes at the bone itself, in the actor's own
        // axes as they stand in the bind pose: its pieces are modelled that way, the leg's
        // hanging 15, 41 and 59 units below its origin, the head's just above it
        // [observed: `fnvtool nif decode` of GoreLegGore01.NIF and HeadBits01.NIF]. Turned
        // as the bone has turned from its bind pose, so a lying corpse's leg bits lie along
        // its leg, not down into the floor [design]. A gore bone the skeleton lacks falls
        // back to the part's node: NVGecko's forelegs name a file there,
        // `BASE Meshes\creatures\NVgiantrat\skeleton.nif` [observed: FalloutNV.esm BPTD].
        let bone = rig.and_then(|r| {
            let n = part.gore_target_bone.as_deref().and_then(|b| node(r, b)).or_else(|| node(r, part.node.as_deref()?))?;
            Some((globals.get(r.nodes[n]).ok()?, Mat3::from(r.skel.bind_world.get(n)?.matrix3), n))
        });
        // The blood keeps coming from the stump as the body falls (#9455); not from a body
        // that has lain there since its place loaded (#9164): only the stains are its own.
        let stump = rig.zip(bone).filter(|_| !e.dressing).and_then(|(r, (.., n))| {
            let part = if e.exploded { Vec::new() } else { part_nodes(r, data, e.location) };
            r.nodes.get(stump_node(n, e.exploded, &part, &r.skel.parents)?).copied()
        });
        let upright = rig.and_then(|r| globals.get(r.nodes[0]).ok()).map_or(Mat3::IDENTITY, |g| game_pose(g).1);
        let (origin, at, frame) = match bone {
            Some((g, bind, _)) => {
                let (p, m) = game_pose(g);
                let bind = Mat3::from_cols(bind.x_axis.normalize_or_zero(), bind.y_axis.normalize_or_zero(), bind.z_axis.normalize_or_zero());
                let frame = if bind.determinant().abs() > 0.5 { m * bind.inverse() } else { upright };
                (p, p + m * Vec3::from(part.gore_translate), frame)
            }
            None => (Vec3::from(e.point), Vec3::from(e.point), upright),
        };
        let at_a = at.to_array();
        let (explosion, debris, count, scale, set, decals) = if e.exploded {
            (part.explodable_explosion, part.explodable_debris, part.explodable_debris_count, part.explodable_debris_scale, part.explodable_impact_dataset, part.explodable_decal_count)
        } else {
            (part.severable_explosion, part.severable_debris, part.severable_debris_count, part.severable_debris_scale, part.severable_impact_dataset, part.severable_decal_count)
        };
        // The pieces' models first: wait (a few frames at most) for one not loaded yet.
        let replacement = part.limb_replacement_model.as_deref().filter(|_| e.exploded);
        let debris_models: Vec<(u8, String)> = debris.and_then(|d| combat.forms.debris.get(&d)).map(|m| m.iter().map(|m| (m.percent, m.model.clone())).collect()).unwrap_or_default();
        let mut wanted: Vec<(String, f32)> = Vec::new();
        if let Some(m) = replacement {
            wanted.push((m.to_string(), if part.limb_replacement_scale > 0.0 { part.limb_replacement_scale } else { 1.0 }));
        }
        let total: u32 = debris_models.iter().map(|m| m.0 as u32).sum();
        for _ in 0..count.min(16) {
            let mut pick = gore.rng.next_f32() * total as f32;
            if let Some((_, m)) = debris_models.iter().find(|m| {
                pick -= m.0 as f32;
                pick < 0.0
            }) {
                wanted.push((m.clone(), if scale > 0.0 { scale } else { 1.0 }));
            }
        }
        let loaded: Vec<Option<Arc<PreparedModel>>> = wanted.iter().map(|(m, _)| models.model_with_cpu(&fnv_actor::resolve::mesh_path(m))).collect();
        if loaded.iter().any(Option::is_none) && tries < 3 {
            gore.waiting.push((e, tries + 1));
            continue;
        }
        // The explosion (visual and sound) and the blood. A part an OnLoad block took as its
        // place loaded went before anyone looked: no blast, no sound, its blood only the
        // stains under it (dismemberment.md §5 "Dressing a room", #9164).
        if let Some(x) = explosion.filter(|_| !e.dressing) {
            explosions.write(ExplosionFx { explosion: x, point: at_a, cause: None, normal: None, turn: None, look: ExplosionLook::Own, gore: true, shared: false, emitter: None, own: false, remote: false, stump });
            if let Some(ex) = sfx.as_deref().and_then(|s| s.forms.explosions.get(&x)) {
                for sound in ex.sound_1.into_iter().chain(ex.sound_2) {
                    sounds.write(PlaySound { sound, at: Some(at_a) });
                }
            }
        }
        if let (Some(set), Some(s)) = (set, sfx.as_deref()) {
            // The impact material of the actor's Model/Animation source, not the placed
            // base's (docs/spec-notes/actors.md §1.3).
            let r = FormId(e.form_id);
            let base = sim.base_of(e.form_id).map(|b| script.as_deref().and_then(|s| s.rt.as_ref()).map_or(b, |rt| { let (seed, at) = sim.pick(&rt.game, r); rt.game.runtime_template_source_id(b, seed, at, |d| d.template_model).unwrap_or(b) }));
            let material = base.and_then(|b| s.forms.actor_material(b)).unwrap_or("organic");
            if let Some(impact) = s.forms.impact_id(set, material) {
                for k in 0..decals.min(MAX_BLOOD) {
                    let along = if e.dressing { Vec3::NEG_Z * 2.0 } else { Vec3::from(e.dir) * 0.5 };
                    let d = (random_dir(&mut gore.rng) + along).normalize_or_zero();
                    let shooter = if e.dressing { FormId(0) } else { FormId(e.form_id) };
                    impacts.write(ImpactFx { impact, shooter, point: (at + d * 4.0).to_array(), normal: (-d).to_array(), dir: d.to_array(), actor: None, no_spray: false, no_decal: false, splatter: e.dressing, shot: None, stump });
                    if k == 0 && !e.dressing {
                        if let Some(i) = s.forms.impacts.get(&impact) {
                            for sound in i.sound_1.into_iter().chain(i.sound_2) {
                                sounds.write(PlaySound { sound, at: Some(at_a) });
                            }
                        }
                    }
                }
            }
        }
        // The pieces, at the size the actor is drawn: the reference's scale times a
        // creature's base scale (#1587: giant ants threw pieces at a full ant's size).
        let actor_scale = sim.ref_scale(e.form_id) * rig.map_or(1.0, |r| r.base_scale);
        let (thrown, farthest, lowest) = throw_pieces(&mut commands, world_root, &models.meshes, &mut phys, &mut gore, e.form_id, origin, frame, actor_scale, &wanted, &loaded, (!e.dressing).then_some(Vec3::from(e.dir)), true, actor.and_then(|a| globals.get(a).ok()).map(|g| game_pose(g).0));
        gore.thrown += thrown;
        gore.landed.entry(e.form_id).or_default().thrown += thrown;
        gore.make_room(&mut commands, &mut phys);
        let what = if e.exploded { "exploded" } else { "severed" };
        info!(
            "dismember: gore for {:08X} {} {what}: {thrown} pieces{}{}{}{} at ({:.0}, {:.0}, {:.0}); the pieces start within {farthest:.0} units of {} at ({:.0}, {:.0}, {:.0}){}",
            e.form_id,
            part.name.as_deref().unwrap_or("part"),
            replacement.map_or(String::new(), |m| format!(" ({m} and {} debris)", wanted.len() - 1)),
            if explosion.is_some() && !e.dressing { ", explosion" } else { "" },
            if e.dressing { ", laid down as its place loaded" } else { "" },
            if thrown > 0 && no_physics_at(&phys, origin.to_array()) { ", falling by themselves (no physics there)" } else { "" },
            at.x,
            at.y,
            at.z,
            part.gore_target_bone.as_deref().or(part.node.as_deref()).unwrap_or("the hit"),
            origin.x,
            origin.y,
            origin.z,
            if thrown > 0 { format!(", the lowest at z {lowest:.0}") } else { String::new() }
        );
    }
}

/// Throw the pieces of `wanted` (model path and scale, `loaded` their models) as physics
/// bodies of `owner`'s: placed at `origin` in `frame` times `scale`, flying out along
/// `dir` and up, spinning; with no `dir` laid down still, to drop where they are
/// ([`Dismembered::dressing`]). `feet`: where the actor stands. The pieces thrown, the farthest one's start from `origin` and
/// the lowest one's height.
#[allow(clippy::too_many_arguments)]
fn throw_pieces(
    commands: &mut Commands,
    world_root: Entity,
    meshes: &Assets<Mesh>,
    phys: &mut PhysState,
    gore: &mut Gore,
    owner: u32,
    origin: Vec3,
    frame: Mat3,
    scale: f32,
    wanted: &[(String, f32)],
    loaded: &[Option<Arc<PreparedModel>>],
    dir: Option<Vec3>,
    bound: bool,
    feet: Option<Vec3>,
) -> (u32, f32, f32) {
    let mut thrown = 0;
    let mut farthest = 0.0f32;
    let mut lowest = f32::MAX;
    for ((path, s), pm) in wanted.iter().zip(loaded) {
        let Some(pm) = pm else { continue };
        let place = Affine3A::from_mat3_translation(frame * scale * *s, origin);
        for (piece, local, shapes) in pieces(pm) {
            let key = (path.to_ascii_lowercase(), piece);
            let (half, center) = *gore.boxes.entry(key).or_insert_with(|| piece_box(meshes, pm, &shapes));
            let world = place * local;
            let (sc, q, t) = world.to_scale_rotation_translation();
            let k = sc.x.max(0.01);
            let id = gore.next;
            gore.next = gore.next.wrapping_add(1).max(1);
            let d = (random_dir(&mut gore.rng) + dir.unwrap_or_default() * 0.6 + Vec3::Z * 0.6).normalize_or_zero();
            let speed = PIECE_SPEED.0 + (PIECE_SPEED.1 - PIECE_SPEED.0) * gore.rng.next_f32();
            let spin = random_dir(&mut gore.rng) * PIECE_SPIN * gore.rng.next_f32();
            let (speed, spin) = if dir.is_some() { (speed, spin) } else { (0.0, Vec3::ZERO) };
            let body = PieceBody { half: Vec3::from(half) * k, center: Vec3::from(center) * k, mass: PIECE_MASS };
            let flight = Afar { linvel: d * speed, angvel: spin, lying: false };
            let afar = no_physics_at(phys, t.to_array()).then_some(flight);
            if afar.is_some() {
                gore.afar.insert(id);
            } else {
                phys.world.add_gore(&gore_start(id, owner, (t, q), &body, &flight));
            }
            let holder = commands.spawn((Transform::from_translation(t).with_rotation(q).with_scale(Vec3::splat(k)), Visibility::Inherited, ChildOf(world_root), GorePiece { id, actor: owner, settled: false, start: t, bound, laid: dir.is_none().then(|| phys.world.steps()), part: None, dressing: dir.is_none(), body, afar, feet })).id();
            farthest = farthest.max(t.distance(origin));
            lowest = lowest.min(t.z);
            for (rel, si) in shapes {
                let sh = &pm.shapes[si];
                commands.spawn((Mesh3d(sh.mesh.clone()), MeshMaterial3d(sh.material.clone()), Transform::from_matrix(Mat4::from(rel)), Visibility::Inherited, NotShadowCaster, ChildOf(holder)));
            }
            gore.pieces.push((id, holder));
            thrown += 1;
        }
    }
    (thrown, farthest, lowest)
}

/// A destroyed object's debris (a destruction stage's DEBR, `nvf_play::combat::
/// ObjectDebris`): `count` pieces, each model picked by its DEBR percentage, thrown from
/// the object's middle as the gore of a dismembered body is [design: the gore's speeds
/// and spin; docs/spec-notes/destruction-stages.md §4]. A debris model not loaded yet
/// waits a few frames.
#[allow(clippy::too_many_arguments)]
fn throw_object_debris(
    mut commands: Commands,
    mut combat: ResMut<Combat>,
    root: Query<Entity, With<WorldRoot>>,
    mut models: ModelCtx,
    mut phys: ResMut<PhysState>,
    mut gore: ResMut<Gore>,
    mut waiting: Local<Vec<(nvf_play::combat::ObjectDebris, u8)>>,
) {
    let mut due: Vec<(nvf_play::combat::ObjectDebris, u8)> = std::mem::take(&mut *waiting);
    due.extend(std::mem::take(&mut combat.debris).into_iter().map(|d| (d, 0)));
    let Ok(world_root) = root.single() else { return };
    for (d, tries) in due {
        let list: Vec<(u8, String)> = combat.forms.debris.get(&d.debris).map(|m| m.iter().map(|m| (m.percent, m.model.clone())).collect()).unwrap_or_default();
        let total: u32 = list.iter().map(|m| m.0 as u32).sum();
        let mut wanted: Vec<(String, f32)> = Vec::new();
        for _ in 0..d.count.clamp(0, 16) {
            let mut pick = gore.rng.next_f32() * total as f32;
            if let Some((_, m)) = list.iter().find(|m| {
                pick -= m.0 as f32;
                pick < 0.0
            }) {
                wanted.push((m.clone(), 1.0));
            }
        }
        let loaded: Vec<Option<Arc<PreparedModel>>> = wanted.iter().map(|(m, _)| models.model_with_cpu(&fnv_actor::resolve::mesh_path(m))).collect();
        if loaded.iter().any(Option::is_none) && tries < 3 {
            waiting.push((d, tries + 1));
            continue;
        }
        let at = Vec3::from(d.at);
        // It belongs to nobody: the crosshair names no piece of it and it opens no inventory
        // [design]. Nor does it go with a body ([`GorePiece::bound`]): an object never has one,
        // a turret that blew up has none left.
        let owner = 0;
        let (thrown, farthest, _) = throw_pieces(&mut commands, world_root, &models.meshes, &mut phys, &mut gore, owner, at, Mat3::IDENTITY, 1.0, &wanted, &loaded, Some(Vec3::ZERO), false, None);
        gore.thrown += thrown;
        gore.make_room(&mut commands, &mut phys);
        let who = if d.turret { "turret death" } else { "destroyed" };
        info!("{who}: {} throws {thrown} debris pieces of {} (within {farthest:.0} units of ({:.0}, {:.0}, {:.0}))", d.reference, d.debris, at.x, at.y, at.z);
    }
}

/// A piece's body for the physics, at `at` and turned so, moving as `flight` says.
fn gore_start(id: u32, actor: u32, (at, turn): (Vec3, Quat), body: &PieceBody, flight: &Afar) -> GoreStart {
    GoreStart {
        id,
        actor,
        translation: at.to_array(),
        rotation: rows(Mat3::from_quat(turn)),
        half_extents: body.half.to_array(),
        center: body.center.to_array(),
        linvel: flight.linvel.to_array(),
        angvel: flight.angvel.to_array(),
        mass: body.mass,
    }
}

/// The pieces of a gore model: each node right below the root that has shapes under it
/// (`HeadBits01.NIF`'s Eyeball, JawBoneBloody01, …), else the whole model as one. Each
/// piece: its node, its transform in the model (root included), and its shapes with
/// their transforms relative to it.
fn pieces(pm: &PreparedModel) -> Vec<Piece> {
    let n = pm.nodes.len();
    let mut model: Vec<Affine3A> = Vec::with_capacity(n);
    for nd in &pm.nodes {
        let parent = nd.parent.map_or(pm.root, |p| model[p]);
        model.push(parent * nd.local);
    }
    let top = |mut i: usize| {
        while let Some(p) = pm.nodes[i].parent {
            i = p;
        }
        i
    };
    let mut out: Vec<Piece> = Vec::new();
    let mut loose: Vec<(Affine3A, usize)> = Vec::new();
    for (si, s) in pm.shapes.iter().enumerate() {
        match s.node {
            Some(nd) => {
                let t = top(nd);
                let rel = model[t].inverse() * model[nd] * s.own;
                match out.iter_mut().find(|p| p.0 == Some(t)) {
                    Some(p) => p.2.push((rel, si)),
                    None => out.push((Some(t), model[t], vec![(rel, si)])),
                }
            }
            None => loose.push((pm.root * s.own, si)),
        }
    }
    if !loose.is_empty() {
        out.push((None, Affine3A::IDENTITY, loose));
    }
    out
}

/// A piece's box: the bounds of its shapes' vertices in the piece's frame (half extents
/// and centre), at least half a unit; 2 units when no vertex is at hand.
/// The vertices come from the shape's CPU copy (gore models are loaded with one): a drawn
/// mesh is render-world only once uploaded, and reading it then panics (#2202). Without a
/// CPU copy the drawn mesh is read only while its data is still in the main world.
fn piece_box(meshes: &Assets<Mesh>, pm: &PreparedModel, shapes: &[(Affine3A, usize)]) -> PieceBox {
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for (rel, si) in shapes {
        let shape = &pm.shapes[*si];
        let Some(m) = shape.cpu.as_deref().or_else(|| meshes.get(&shape.mesh)) else { continue };
        let Ok(Some(bevy::mesh::VertexAttributeValues::Float32x3(ps))) = m.try_attribute_option(Mesh::ATTRIBUTE_POSITION) else { continue };
        for p in ps {
            let v = rel.transform_point3(Vec3::from(*p));
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if lo.x > hi.x {
        return ([2.0; 3], [0.0; 3]);
    }
    (((hi - lo) * 0.5).max(Vec3::splat(0.5)).to_array(), ((hi + lo) * 0.5).to_array())
}

/// Asks about an actor with no body to see whether it is only being drawn again: a travel takes
/// every body away, also of those lying near its arrival (`Residents::to_be_drawn`).
#[derive(SystemParam)]
struct DrawnAgain<'w> {
    residents: Option<Res<'w, crate::residents::Residents>>,
    script: Option<Res<'w, ScriptState>>,
    streamer: Option<Res<'w, crate::world::Streamer>>,
    world: Option<Res<'w, crate::world::WorldData>>,
}

impl DrawnAgain<'_> {
    /// Whether what came off `actor` waits for it: it is drawn again, still without its gone
    /// parts, not one that is whole again (raised, its cell reset).
    fn waits(&self, actor: u32) -> bool {
        let (Some(residents), Some(world), Some(streamer)) = (self.residents.as_deref(), self.world.as_deref(), self.streamer.as_deref()) else { return false };
        let torn = self.script.as_deref().and_then(|s| s.rt.as_ref()).is_some_and(|rt| !rt.game.limbs_gone(FormId(actor)).is_empty());
        torn && residents.to_be_drawn(actor, world, streamer)
    }
}

/// Pieces follow their bodies; a piece whose actor is no longer loaded goes. One whose actor
/// has no body only until it is drawn again waits for it ([`DrawnAgain`]).
/// When all of an actor's pieces have come to rest, one log line tells how far from its
/// corpse (the mass centre of its ragdoll's trunk) they lie.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn move_pieces(
    mut commands: Commands,
    mut pieces: Query<(Entity, &mut GorePiece, &mut Transform, Option<&ChildOf>)>,
    rigs: Query<(&ActorRig, Option<&InheritedVisibility>)>,
    mut phys: ResMut<PhysState>,
    mut gore: ResMut<Gore>,
    mut despawned: RemovedComponents<GorePiece>,
    roots: Query<(), With<WorldRoot>>,
    (time, streamer, world): (Option<Res<Time>>, Option<Res<crate::world::Streamer>>, Option<Res<crate::world::WorldData>>),
    again: DrawnAgain,
    heights: Local<fnv_world::land::HeightCache>,
) {
    // Gone with the root of its place: its body too.
    for e in despawned.read() {
        if let Some(&(id, _)) = gore.pieces.iter().find(|p| p.1 == e) {
            gore.take_away(id, e, &mut commands, &mut phys);
        }
    }
    if gore.pieces.is_empty() {
        return;
    }
    // Per actor, whether it is there to see (not disabled by a script).
    let loaded: HashMap<u32, bool> = rigs.iter().map(|(r, vis)| (r.reference, vis.is_none_or(|v| v.get()))).collect();
    let land = |x: f32, y: f32| world.as_deref().and_then(|w| crate::actor_feet::land_height_in(&heights, w, w.world, x, y));
    let drawn = |at: Vec3| streamer.as_deref().is_some_and(|s| s.draws(fnv_world::cell_of(at.x, at.y)));
    let mut gone = Vec::new();
    // Pieces given a body, and pieces whose body went.
    let (mut given, mut let_go) = (0, 0);
    for (e, mut p, mut t, parent) in &mut pieces {
        // (A body drawn again is not to be seen yet in its first frame.)
        if p.bound && !loaded.get(&p.actor).is_some_and(|seen| *seen || p.part.is_none()) && !again.waits(p.actor) {
            gone.push((p.id, e));
            continue;
        }
        if let Some(mut flight) = p.afar {
            // (Not in the place left through a seamless door: the physics is another's.)
            if phys.space != nvf_play::phys::cells::Space::Exterior || !parent.is_some_and(|c| roots.contains(c.parent())) {
                continue;
            }
            if phys.ready_at(t.translation.to_array()) {
                // The physics has come to where it is: a body from here on, not under the
                // physics' own ground.
                let at = t.translation;
                let low = phys.terrain_z(at.x, at.y).map_or(at.z, |g| p.body.height_on(g, t.rotation));
                let start = gore_start(p.id, p.actor, (at.with_z(at.z.max(low)), t.rotation), &p.body, &flight);
                phys.world.add_gore(&start);
                gore.afar.remove(&p.id);
                p.afar = None;
                given += 1;
            } else if !drawn(t.translation) {
                gore.lost += 1;
                gone.push((p.id, e));
            } else if !flight.lying {
                let dt = time.as_ref().map_or(0.0, |t| t.delta_secs()).min(0.1);
                let (feet, start) = (p.feet, p.start);
                flight.fall(&mut t, &p.body, (phys.world.params.gravity, dt), p.dressing, |at| afar::ground(land, at, feet, start));
                p.afar = Some(flight);
                if flight.lying {
                    if !p.settled && p.part.is_none() && gore.landed.get_mut(&p.actor).is_some_and(Landed::one_less) {
                        let at = t.translation;
                        info!("dismember: gore of {:08X} is down where no physics is loaded, the last piece at ({:.0}, {:.0}, {:.0})", p.actor, at.x, at.y, at.z);
                        gore.landed.remove(&p.actor);
                    }
                    (p.settled, p.laid) = (true, None);
                }
            }
            continue;
        }
        // (Its body may be in the world of the place left through a seamless door.)
        let Some(s) = phys.world.gore_state(p.id) else { continue };
        // A piece out of the loaded cells or fallen through the ground is gone: it is not
        // seen, and its body would stay until its actor unloads (#3026: a player's log had
        // pieces at rest 7,000 to 700,000 units from the corpse).
        let at = s.translation;
        let still = s.sleeping || Vec3::from(s.linvel).length() < 1.0;
        // The physics has let go of the square it is in, which is still drawn: it goes on
        // without, and stays lying if it did.
        if no_physics_at(&phys, at) && drawn(Vec3::from(at)) && lost_piece(true, land(at[0], at[1]), at[2]).is_none() {
            phys.world.remove_gore(p.id);
            gore.afar.insert(p.id);
            p.afar = Some(Afar { linvel: Vec3::from(s.linvel), angvel: Vec3::ZERO, lying: p.settled || (still && p.laid.is_none()) });
            let_go += 1;
            continue;
        }
        if let Some(why) = lost_piece(phys.ready_at(at), phys.terrain_z(at[0], at[1]), at[2]) {
            info!("dismember: gore piece {} of {:08X} {why} at ({:.0}, {:.0}, {:.0}): removed", p.id, p.actor, at[0], at[1], at[2]);
            gore.lost += 1;
            if !p.settled && p.part.is_none() {
                if let Some(entry) = gore.landed.get_mut(&p.actor) {
                    entry.one_less();
                }
            }
            gone.push((p.id, e));
            continue;
        }
        // Drawn between the last two physics steps (`fnv_phys::drawn`); measured where the
        // step put it.
        let d = phys.world.drawn_gore_state(p.id, phys.draw_alpha()).unwrap_or(s);
        t.translation = Vec3::from(d.translation);
        t.rotation = Quat::from_mat3(&Mat3::from_cols_array(&d.rotation).transpose());
        if let Some(laid) = p.laid {
            if !laid_to_rest(laid, phys.world.steps(), still) {
                continue;
            }
            p.laid = None;
        }
        if p.settled || !still {
            continue;
        }
        p.settled = true;
        if let Some(location) = p.part {
            let at = Vec3::from(s.translation);
            info!("dismember: {:08X} part at location {location} came to rest at ({:.0}, {:.0}, {:.0}), {:.0} units under and {:.0} beside where it came off", p.actor, at.x, at.y, at.z, p.start.z - at.z, (at - p.start).truncate().length());
            continue;
        }
        let Some(corpse) = phys.world.ragdoll_center(p.actor) else { continue };
        let entry = gore.landed.entry(p.actor).or_default();
        entry.from_corpse.push(Vec3::from(s.translation).distance(Vec3::from(corpse)));
        entry.pieces.push((Vec3::from(s.translation).distance(p.start), p.start.distance(Vec3::from(corpse)), Vec3::from(s.translation)));
        if entry.from_corpse.len() as u32 >= entry.thrown {
            let mut d = std::mem::take(&mut entry.from_corpse);
            d.sort_by(f32::total_cmp);
            // How far each piece went from its own start, and how far its start lies from the
            // corpse at rest (the corpse's own travel, #3026); the lowest piece's height.
            let own = std::mem::take(&mut entry.pieces);
            let flown = own.iter().map(|o| o.0).fold(0.0f32, f32::max);
            let travel = own.iter().map(|o| o.1).fold(0.0f32, f32::max);
            let lowest = own.iter().map(|o| o.2.z).fold(f32::INFINITY, f32::min);
            info!("dismember: gore of {:08X}: pieces flew up to {flown:.0} units from their start; the corpse lies up to {travel:.0} units from where they started; lowest piece at z {lowest:.0}", p.actor);
            info!(
                "dismember: gore of {:08X} at rest: {} pieces lie {:.0} to {:.0} units from the corpse's trunk (median {:.0}) at ({:.0}, {:.0}, {:.0})",
                p.actor,
                d.len(),
                d[0],
                d[d.len() - 1],
                d[d.len() / 2],
                corpse[0],
                corpse[1],
                corpse[2]
            );
            gore.landed.remove(&p.actor);
        }
    }
    for (id, e) in gone {
        gore.take_away(id, e, &mut commands, &mut phys);
    }
    if given + let_go > 0 {
        info!("dismember: {given} gore pieces have a body as physics loads where they are, {let_go} lie on without one");
        gore.make_room(&mut commands, &mut phys);
    }
}

/// Why a gore piece at height `z` is lost, if it is: its cell is not loaded (`loaded`
/// false), or it lies more than [`crate::ragdoll::FELL_THROUGH`] under the terrain there
/// (`terrain`, an exterior's height) [design, as a corpse is put back from there].
fn lost_piece(loaded: bool, terrain: Option<f32>, z: f32) -> Option<&'static str> {
    if !loaded {
        Some("left the loaded cells")
    } else if terrain.is_some_and(|t| z < t - crate::ragdoll::FELL_THROUGH) {
        Some("fell through the ground")
    } else {
        None
    }
}

fn report(mut exit: MessageReader<AppExit>, gore: Res<Gore>) {
    if exit.read().next().is_some() && (gore.thrown > 0 || gore.shapes_redrawn > 0) {
        info!("dismember summary: {} shapes redrawn, {} ragdoll joints cut, {} gore pieces thrown, {} lost (out of the loaded cells or through the ground), {} still out; {} severed parts fell as bodies of their own", gore.shapes_redrawn, gore.joints_cut, gore.thrown, gore.lost, gore.pieces.len(), gore.parts_dropped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #3026: a piece out of the loaded cells or more than 150 units under the terrain is
    /// lost; one on the ground, a little under it, or in an interior (no terrain) is not.
    #[test]
    fn a_piece_out_of_the_cells_or_through_the_ground_is_lost() {
        assert_eq!(lost_piece(false, Some(5400.0), 5400.0), Some("left the loaded cells"));
        assert_eq!(lost_piece(true, Some(5400.0), 5200.0), Some("fell through the ground"));
        assert_eq!(lost_piece(true, Some(5400.0), 5300.0), None, "100 under: not yet");
        assert_eq!(lost_piece(true, Some(5400.0), 5410.0), None);
        assert_eq!(lost_piece(true, None, -100_000.0), None, "an interior has no terrain to fall through");
    }

    /// #9164: a piece an OnLoad block laid starts still, so its first frames say nothing;
    /// after them it counts as down once it lies still.
    #[test]
    fn a_laid_piece_is_down_only_after_it_has_dropped() {
        assert!(!laid_to_rest(100, 100, true), "just laid");
        assert!(!laid_to_rest(100, 100 + LAID_STEPS - 1, true));
        assert!(!laid_to_rest(100, 100 + LAID_STEPS, false), "still dropping");
        assert!(laid_to_rest(100, 100 + LAID_STEPS, true));
    }

    /// #7231: the head and limbs an exploded torso takes with it throw no gore of their
    /// own; another actor's parts, and a part gone alone, still do.
    #[test]
    fn only_the_torso_throws_gore_when_the_whole_body_goes() {
        let gone = |form_id: u32, location: i32, exploded: bool| Dismembered { form_id, data: FormId(0x900), part: location as usize, location, exploded, point: [0.0; 3], dir: [0.0; 3], dressing: false };
        let thrown = gore_thrown(vec![gone(1, 0, true), gone(1, 1, true), gone(1, 3, true), gone(2, 1, true), gone(3, 7, false)]);
        assert_eq!(thrown.iter().map(|e| (e.form_id, e.location)).collect::<Vec<_>>(), vec![(1, 0), (2, 1), (3, 7)]);
        let alone = gore_thrown(vec![gone(1, 1, true), gone(1, 13, false)]);
        assert_eq!(alone.len(), 2, "a head and its brain, without the torso, throw their gore");
    }

    /// #9455: an exploded part's blood stays with its gore bone; a severed part's with the
    /// body's bone above the cut, not with the limb that leaves.
    #[test]
    fn the_blood_of_a_severed_part_stays_with_the_body() {
        // Pelvis 0, spine 1, upper arm 2, forearm 3, neck 4, head 5.
        let parents = [None, Some(0), Some(1), Some(2), Some(1), Some(4)];
        assert_eq!(stump_node(2, true, &[], &parents), Some(2), "exploded: the gore bone");
        assert_eq!(stump_node(2, false, &[2, 3], &parents), Some(1), "a severed arm's: the spine");
        assert_eq!(stump_node(3, false, &[2, 3], &parents), Some(1));
        assert_eq!(stump_node(4, false, &[5], &parents), Some(4), "a severed head's gore bone is the neck, the body's");
        assert_eq!(stump_node(2, false, &[0, 1, 2, 3, 4, 5], &parents), None, "nothing left of the body");
    }

    #[test]
    fn partitions_follow_gone_parts() {
        let none = BTreeSet::new();
        let left_arm: BTreeSet<u16> = [3].into();
        // An exploded left arm leaves the body; its torso section (the shoulder stump) stays
        // and its torso cap shows on it.
        assert!(!partition_drawn(3, false, &left_arm, &none));
        assert!(partition_drawn(3000, false, &left_arm, &none));
        assert!(partition_drawn(0, false, &left_arm, &none));
        assert!(partition_drawn(5000, false, &left_arm, &none));
        assert!(partition_drawn(203, true, &left_arm, &none));
        assert!(!partition_drawn(103, true, &left_arm, &none));
        assert!(!partition_drawn(205, true, &left_arm, &none));
        // A severed one keeps its skin (it leaves with its bones) and shows both caps.
        assert!(partition_drawn(3, false, &none, &left_arm));
        assert!(partition_drawn(203, true, &none, &left_arm));
        assert!(partition_drawn(103, true, &none, &left_arm));
        // What leaves with a severed head (side 1) and left arm (side 2).
        assert_eq!(piece_of(1, false, &[1, 3]), Some(1));
        assert_eq!(piece_of(3, false, &[1, 3]), Some(2));
        assert_eq!(piece_of(103, true, &[1, 3]), Some(2));
        // The stump stays on the body.
        assert_eq!(piece_of(3000, false, &[1, 3]), None);
        assert!(partition_drawn(3000, false, &none, &left_arm));
        assert_eq!(piece_of(101, true, &[1, 3]), Some(1));
        assert_eq!(piece_of(201, true, &[1, 3]), None);
        assert_eq!(piece_of(0, false, &[1, 3]), None);
        // An intact actor: no caps.
        assert!(!partition_drawn(201, true, &none, &none));
        // An exploded torso takes everything.
        let torso: BTreeSet<u16> = [0].into();
        assert!(!partition_drawn(5, false, &torso, &none) && !partition_drawn(203, true, &torso, &left_arm));
    }

    #[test]
    fn a_severed_part_stays_put_only_without_a_ragdoll_for_good() {
        let mut corpse = Corpse::in_the_world();
        assert!(!stays_put(Some(&corpse), true, true), "in the world: it falls away");
        corpse.live = false;
        assert!(!stays_put(Some(&corpse), true, true), "waiting for the ground, or set aside: it falls when it starts");
        corpse.give_up();
        assert!(stays_put(Some(&corpse), true, true));
        assert!(!stays_put(Some(&corpse), true, false), "knocked out");
        assert!(stays_put(None, true, true), "dead on a skeleton without a ragdoll");
        assert!(!stays_put(None, false, true), "its death not shown yet: a ragdoll may come");
        assert!(!stays_put(None, true, false));
    }

    const CHET: u32 = 0x2000;
    const PARTS: FormId = FormId(0x900);
    const FACE: f32 = 7.0;

    /// A head that falls away with its ragdoll is cut from the face the actor had, not from its
    /// model's (Chet's jaw changed as his head came off).
    #[test]
    fn a_severed_head_keeps_its_own_face() {
        let (mut app, _, shapes) = beheadable();
        assert_eq!(drawn(&mut app, shapes), FALLS_AWAY);
        let mesh = app.world().resource::<Assets<Mesh>>().get(&mesh_of(&app, shapes[0])).unwrap();
        assert!(mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap().iter().all(|p| p[2] == FACE));
    }

    /// A dead actor of the bones root, neck and head, whose head can be severed, with its
    /// shapes: a body skinned to neck and head (one triangle each of the torso, the head, the
    /// head's section cap and its torso cap), hair of the head's bone, a head that is a shape of
    /// its own, a shirt, a hat whose partition says torso, and a torso cap held by the head's
    /// bone. Each is drawn with a mesh of its own, its caps left out, and has a face of its own:
    /// its vertices stand 7 units over its model's.
    fn beheadable() -> (App, Entity, [Entity; 6]) {
        use bevy::asset::RenderAssetUsages;
        use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
        use nvf_assets::actor::Partition;
        let tes4 = [b"TES4".as_slice(), &18u32.to_le_bytes(), &1u32.to_le_bytes(), &[0; 12], b"HEDR", &12u16.to_le_bytes(), &1.34f32.to_le_bytes(), &[0; 4], &0x800u32.to_le_bytes()].concat();
        let plugin = fnv_esm::Plugin::parse(&tes4, "Beheaded.esm".into()).unwrap();
        let mut combat = Combat::for_test_sighted_gun(FormId(0x99), 0.0);
        let head = fnv_combat::data::BodyPart { node: Some("Bip01 Head".into()), part_type: Some("Head 1".into()), ..Default::default() };
        // The neck, with the head on it, as an arm has a forearm.
        let neck = fnv_combat::data::BodyPart { node: Some("Bip01 Neck".into()), part_type: Some("Left Arm 1".into()), ..Default::default() };
        combat.forms.body_parts.insert(PARTS, BodyPartData { edid: None, model: None, parts: vec![head, neck], ragdoll: None });
        let mut app = App::new();
        app.insert_resource(nvf_play::script::fixtures::over_plugins(&[plugin]))
            .insert_resource(combat)
            .init_resource::<Gore>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<SkinnedMeshInverseBindposes>>()
            .insert_resource(on_loaded_ground(true))
            .add_message::<Dismembered>()
            .init_resource::<StagedPhys>()
            .add_systems(Update, (apply_skins, drop_parts, take_astray).chain());
        // `n` triangles, triangle k carried whole by joint `joints[k]`.
        let mesh = |joints: &[u16]| {
            let n = joints.len() as u32 * 3;
            Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, (0..n).map(|v| [v as f32, 0.0, 0.0]).collect::<Vec<_>>())
                .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(joints.iter().flat_map(|&j| [[j, 0, 0, 0]; 3]).collect()))
                .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0f32, 0.0, 0.0, 0.0]; n as usize])
                .with_inserted_indices(Indices::U32((0..n).collect()))
        };
        let parts = |of: &[(u16, bool)]| of.iter().enumerate().map(|(k, &(body_part, cap))| Partition { body_part, cap, indices: (0..3).map(|v| k as u32 * 3 + v).collect() }).collect::<Vec<_>>();
        let world = app.world_mut();
        let place = crate::world::game_to_bevy();
        let root = world.spawn((WorldRoot, place, GlobalTransform::from(place))).id();
        // Root, neck and head 50 units over each other in the game's space.
        let nodes: Vec<Entity> = (0..3).map(|k| world.spawn((GlobalTransform::from(place) * Transform::from_xyz(0.0, 0.0, 50.0 * k as f32), ChildOf(root))).id()).collect();
        let names = ["Bip01", "Bip01 Neck", "Bip01 Head"];
        let skel = PreparedSkeleton {
            names: names.map(|n| Some(n.to_string())).to_vec(),
            parents: vec![None, Some(0), Some(1)],
            bind_world: vec![Affine3A::IDENTITY; 3],
            by_name: names.iter().enumerate().map(|(i, n)| (n.to_string(), i)).collect(),
            ..Default::default()
        };
        let mut shape = |cpu: Mesh, partitions: Vec<Partition>, joints: &[usize]| {
            let binds = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>().add(vec![Mat4::IDENTITY; joints.len()]);
            let drawn = world.resource_mut::<Assets<Mesh>>().add(dismember_mesh(&cpu, &partitions, |p| !p.cap));
            let Some(VertexAttributeValues::Float32x3(at)) = cpu.attribute(Mesh::ATTRIBUTE_POSITION) else { unreachable!() };
            let shaped = Some(Arc::new(at.iter().map(|p| [p[0], p[1], p[2] + FACE]).collect::<Vec<_>>()));
            let limb = LimbShape { cap: false, partitions: Arc::new(partitions), cpu: Arc::new(cpu), shaped, bones: joints.iter().map(|&j| names[j].to_string()).collect(), binds: Some(binds.clone()) };
            world.spawn((RefVisual(CHET), limb, Mesh3d(drawn), MeshMaterial3d(Handle::<NifMaterial>::default()), SkinnedMesh { inverse_bindposes: binds, joints: joints.iter().map(|&j| nodes[j]).collect() })).id()
        };
        let shapes = [
            shape(mesh(&[0, 1, 1, 0]), parts(&[(0, false), (1, false), (101, true), (201, true)]), &[1, 2]),
            shape(mesh(&[0]), vec![], &[2]),
            shape(mesh(&[0]), parts(&[(1, false)]), &[2]),
            shape(mesh(&[0]), vec![], &[1]),
            shape(mesh(&[0]), parts(&[(0, false)]), &[2]),
            shape(mesh(&[0]), parts(&[(201, true)]), &[2]),
        ];
        let rig = ActorRig { reference: CHET, base: 1, body: 1, skeleton: "skeleton.nif".into(), skel: Arc::new(skel), nodes, base_scale: 1.0 };
        let limb = LimbRig { data: PARTS, chains: vec![], radii: vec![], models: vec![] };
        let actor = world.spawn((rig, limb, Corpse::in_the_world(), Dying { clip: None, t: 0.0 })).id();
        // Drawn whole, then severed.
        app.update();
        sever(&mut app, true);
        (app, actor, shapes)
    }

    /// Physics with the cells around the actor loaded, or not yet.
    fn on_loaded_ground(loaded: bool) -> PhysState {
        let mut phys = PhysState::default();
        if loaded {
            load_cells(&mut phys, 0.0);
        }
        phys
    }

    /// Load the cells that meet near (`x`, 0): the actor lies on their border, where rounding
    /// takes a bone to either side.
    fn load_cells(phys: &mut PhysState, x: f32) {
        for (dx, y) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
            let cell = phys.cell_at([x + dx, y, 0.0]);
            phys.cells.insert(cell, nvf_play::phys::LoadedCell::default());
        }
    }

    /// A part severed before the ground under it has loaded falls once it has; not one whose
    /// actor has it back by then.
    #[test]
    fn a_part_waits_for_the_ground_to_fall_on() {
        for back in [false, true] {
            let (mut app, actor, shapes) = beheadable();
            app.insert_resource(on_loaded_ground(false));
            app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
            assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
            app.update();
            assert!(lying(&mut app).is_empty());
            if back {
                sever(&mut app, false);
                app.update();
            }
            app.insert_resource(on_loaded_ground(true));
            app.update();
            assert_eq!(lying(&mut app).len(), usize::from(!back));
        }
    }

    /// Its own ground, not its actor's: the head lies over the border of a cell from the body.
    /// Moved while it waits, it falls from where it is by then, a shape hung from its bone too.
    #[test]
    fn a_part_waits_for_the_ground_under_itself() {
        let (mut app, actor, shapes) = beheadable();
        let head = app.world().get::<ActorRig>(actor).unwrap().nodes[2];
        let place = GlobalTransform::from(crate::world::game_to_bevy());
        // The hair a rigid shape.
        let mut hair = app.world_mut().get_mut::<LimbShape>(shapes[1]).unwrap();
        hair.binds = None;
        let cpu = Arc::make_mut(&mut hair.cpu);
        cpu.remove_attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
        cpu.remove_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
        app.world_mut().entity_mut(shapes[1]).remove::<SkinnedMesh>();
        let lies_at = |app: &mut App, z| {
            for e in [head, shapes[1]] {
                app.world_mut().entity_mut(e).insert(place * Transform::from_xyz(5000.0, 0.0, z));
            }
        };
        lies_at(&mut app, 100.0);
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert!(lying(&mut app).is_empty(), "only the body's cell is loaded");
        load_cells(&mut app.world_mut().resource_mut::<PhysState>(), 5000.0);
        lies_at(&mut app, 60.0);
        app.update();
        assert_eq!(lying(&mut app).len(), 1);
        let world = app.world_mut();
        let (holder, piece) = world.query_filtered::<(Entity, &Transform), With<GorePiece>>().single(world).unwrap();
        assert!((piece.translation - Vec3::new(5000.0, 0.0, 60.0)).length() < 0.1, "{piece:?}");
        let hung: Vec<Vec3> = world.query_filtered::<(&Transform, &ChildOf), (With<Mesh3d>, Without<SkinnedMesh>)>().iter(world).filter(|(_, p)| p.parent() == holder).map(|(t, _)| t.translation).collect();
        assert!(hung.len() == 1 && hung[0].length() < 0.1, "on its bone: {hung:?}");
    }

    /// Cut in a place only drawn ahead, or its place left through a seamless door while the
    /// part waits: it does not fall in the place the player is in, but once they are in its own.
    #[test]
    fn a_waiting_part_does_not_fall_in_another_place() {
        use crate::world::StagedRoot;
        for cut_there in [false, true] {
            let (mut app, actor, shapes) = beheadable();
            let root = app.world_mut().query_filtered::<Entity, With<WorldRoot>>().single(app.world()).unwrap();
            let place = crate::world::game_to_bevy();
            let other = app.world_mut().spawn((StagedRoot, place, GlobalTransform::from(place))).id();
            app.insert_resource(on_loaded_ground(false));
            app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
            if !cut_there {
                assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
            }
            app.world_mut().entity_mut(root).remove::<WorldRoot>().insert(StagedRoot);
            app.world_mut().entity_mut(other).remove::<StagedRoot>().insert(WorldRoot);
            app.insert_resource(on_loaded_ground(true));
            assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
            assert!(lying(&mut app).is_empty());
            app.world_mut().entity_mut(other).remove::<WorldRoot>().insert(StagedRoot);
            app.world_mut().entity_mut(root).remove::<StagedRoot>().insert(WorldRoot);
            app.update();
            assert_eq!(lying(&mut app).len(), 1);
        }
    }

    /// The neck and the head on it both go, in any order, as an arm (3) and its forearm (4): each
    /// thing falls once, with the part it is on; nothing of a head that blew apart.
    #[test]
    fn a_part_within_another_falls_once() {
        const NECK: u16 = 3;
        const ON_IT: u16 = 4;
        let whole = || {
            let (mut app, actor, shapes) = beheadable();
            sever(&mut app, false);
            for e in shapes {
                let mut shape = app.world_mut().get_mut::<LimbShape>(e).unwrap();
                for p in Arc::make_mut(&mut shape.partitions).iter_mut().filter(|p| p.body_part % 100 == 1) {
                    p.body_part += ON_IT - 1;
                }
            }
            let mut combat = app.world_mut().resource_mut::<Combat>();
            let parts = &mut combat.forms.body_parts.get_mut(&PARTS).unwrap().parts;
            parts[0].part_type = Some("Left Arm 2".into());
            assert_eq!(parts.iter().map(|p| p.location()).collect::<Vec<_>>(), [i32::from(ON_IT), i32::from(NECK)]);
            (app, actor, shapes)
        };
        let gone = |app: &mut App, l: u16, exploded: bool| {
            app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.extra.entry(FormId(CHET)).or_default().limbs_gone.insert(i32::from(l), exploded);
        };
        let fallen = |app: &mut App, actor: Entity| {
            app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
            app.update();
            let mut n: Vec<usize> = lying(app).iter().map(|p| p.0).collect();
            n.sort();
            n
        };
        // The head first; then the neck, with the shirt.
        let (mut app, actor, _) = whole();
        gone(&mut app, ON_IT, false);
        assert_eq!(fallen(&mut app, actor), [HEAD]);
        gone(&mut app, NECK, false);
        assert_eq!(fallen(&mut app, actor), [1, HEAD]);
        // Both, their ragdoll given up after.
        let (mut app, actor, _) = whole();
        gone(&mut app, ON_IT, false);
        gone(&mut app, NECK, false);
        app.update();
        assert_eq!(fallen(&mut app, actor), [1, HEAD]);
        // The neck first, the head on it; then the head, which has fallen.
        let (mut app, actor, _) = whole();
        gone(&mut app, NECK, false);
        let all = fallen(&mut app, actor);
        assert!(all.len() == 1 && all[0] > HEAD, "{all:?}");
        gone(&mut app, ON_IT, false);
        assert_eq!(fallen(&mut app, actor), all);
        let whole_neck = all;
        // The head blown apart, then the neck: the shirt and the skin on the neck.
        let (mut app, actor, _) = whole();
        gone(&mut app, ON_IT, true);
        gone(&mut app, NECK, false);
        assert_eq!(fallen(&mut app, actor), [2]);
        // The neck blown apart, the head severed; of a shape on both, without partitions, nothing
        // is left on the body.
        let (mut app, actor, shapes) = whole();
        app.world_mut().get_mut::<LimbShape>(shapes[0]).unwrap().partitions = Arc::default();
        gone(&mut app, ON_IT, false);
        gone(&mut app, NECK, true);
        assert_eq!(fallen(&mut app, actor), [HEAD]);
        assert_eq!(drawn(&mut app, shapes)[0], 0);
        // The head goes while the neck waits for its ground: as above, not with the neck; the
        // actor's rig made anew in between; and the head back on it.
        for (exploded, all) in [(true, vec![2]), (false, vec![1, HEAD])] {
            let (mut app, actor, _) = whole();
            app.insert_resource(on_loaded_ground(false));
            gone(&mut app, NECK, false);
            assert!(fallen(&mut app, actor).is_empty());
            gone(&mut app, ON_IT, exploded);
            assert!(fallen(&mut app, actor).is_empty());
            app.insert_resource(on_loaded_ground(true));
            assert_eq!(fallen(&mut app, actor), all);
        }
        let (mut app, actor, _) = whole();
        app.insert_resource(on_loaded_ground(false));
        gone(&mut app, NECK, false);
        assert!(fallen(&mut app, actor).is_empty());
        let rig = app.world_mut().entity_mut(actor).take::<ActorRig>().unwrap();
        app.world_mut().entity_mut(actor).insert(rig);
        gone(&mut app, ON_IT, false);
        app.world_mut().write_message(Dismembered { form_id: CHET, data: PARTS, part: 0, location: i32::from(ON_IT), exploded: false, point: [0.0; 3], dir: [1.0, 0.0, 0.0], dressing: false });
        assert!(fallen(&mut app, actor).is_empty());
        app.insert_resource(on_loaded_ground(true));
        assert_eq!(fallen(&mut app, actor), [1, HEAD]);
        let (mut app, actor, _) = whole();
        app.insert_resource(on_loaded_ground(false));
        gone(&mut app, NECK, false);
        gone(&mut app, ON_IT, false);
        assert!(fallen(&mut app, actor).is_empty());
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.extra.get_mut(&FormId(CHET)).unwrap().limbs_gone.remove(&i32::from(ON_IT));
        app.insert_resource(on_loaded_ground(true));
        assert_eq!(fallen(&mut app, actor), whole_neck);
        // Three, as a thigh, its calf and foot: the outermost has fallen, the next waits over
        // other ground when the head goes.
        let (mut app, actor, _) = whole();
        let all = fnv_combat::data::BodyPart { node: Some("Bip01".into()), part_type: Some("Head 2".into()), ..Default::default() };
        app.world_mut().resource_mut::<Combat>().forms.body_parts.get_mut(&PARTS).unwrap().parts.push(all);
        let nodes = app.world().get::<ActorRig>(actor).unwrap().nodes.clone();
        for (e, z) in [(nodes[1], 50.0), (nodes[2], 100.0)] {
            app.world_mut().entity_mut(e).insert(GlobalTransform::from(crate::world::game_to_bevy()) * Transform::from_xyz(5000.0, 0.0, z));
        }
        gone(&mut app, 2, false);
        gone(&mut app, NECK, false);
        assert!(fallen(&mut app, actor).is_empty(), "nothing hangs from the root alone");
        assert_eq!(app.world().resource::<Gore>().falling.len(), 1);
        gone(&mut app, ON_IT, false);
        assert!(fallen(&mut app, actor).is_empty());
        load_cells(&mut app.world_mut().resource_mut::<PhysState>(), 5000.0);
        assert_eq!(fallen(&mut app, actor), [1, HEAD]);
    }

    /// An arm of one partition, its forearm gone before: the arm's skin falls without the
    /// forearm's; with a ragdoll both stay in the arm's piece, as they were.
    #[test]
    fn a_partition_across_a_part_and_one_within_it_is_split() {
        let (app, actor, shapes) = beheadable();
        let rig = app.world().get::<ActorRig>(actor).unwrap();
        let mut shape = app.world().get::<LimbShape>(shapes[0]).unwrap().clone();
        let indices = shape.partitions[..2].iter().flat_map(|p| p.indices.clone()).collect();
        shape.partitions = Arc::new(vec![nvf_assets::actor::Partition { body_part: 3, cap: false, indices }]);
        // Held by the body too.
        shape.bones.push("Bip01".into());
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        let severed = BTreeSet::from([3, 4]);
        let sides = [(3, names(&["bip01 neck"])), (4, names(&["bip01 head"]))];
        let (groups, .., dropped) = sever_groups(rig, &shape, &sides, &BTreeSet::new(), &severed, true).unwrap();
        assert_eq!((groups.iter().map(|g| g.1.len() / 3).collect::<Vec<_>>(), dropped), (vec![0, 1, 0], vec![0, 0, 1]));
        let sides = [(3, names(&["bip01 neck", "bip01 head"])), (4, names(&["bip01 head"]))];
        let (groups, .., dropped) = sever_groups(rig, &shape, &sides, &BTreeSet::new(), &severed, false).unwrap();
        assert_eq!((groups.iter().map(|g| g.1.len() / 3).collect::<Vec<_>>(), dropped), (vec![0, 2, 0], vec![0, 0, 0]));
    }

    /// The actor drawn anew with another skeleton while its part waits: the part's bones are not
    /// looked for there.
    #[test]
    fn a_waiting_part_goes_with_its_skeleton() {
        let (mut app, actor, _) = beheadable();
        app.insert_resource(on_loaded_ground(false));
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        app.update();
        assert_eq!(app.world().resource::<Gore>().falling.len(), 1);
        let mut rig = app.world_mut().entity_mut(actor).take::<ActorRig>().unwrap();
        rig.nodes.truncate(1);
        rig.skel = Arc::new(PreparedSkeleton { names: vec![Some("Bip01".into())], parents: vec![None], bind_world: vec![Affine3A::IDENTITY], ..Default::default() });
        app.world_mut().entity_mut(actor).insert(rig);
        app.insert_resource(on_loaded_ground(true));
        app.update();
        assert!(lying(&mut app).is_empty());
        assert!(app.world().resource::<Gore>().falling.is_empty());
    }

    /// A part taken away while its place is the one left through a seamless door leaves no body
    /// there.
    #[test]
    fn a_part_taken_away_in_the_place_left_leaves_no_body() {
        let (mut app, actor, _) = beheadable();
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        app.update();
        let id = app.world().resource::<Gore>().parts[&(CHET, 1)].0;
        let left = app.world_mut().remove_resource::<PhysState>().unwrap();
        assert!(left.world.gore_state(id).is_some());
        app.insert_resource(StagedPhys(Some(Box::new(left)))).insert_resource(on_loaded_ground(true));
        sever(&mut app, false);
        app.update();
        assert!(app.world().resource::<StagedPhys>().0.as_ref().unwrap().world.gore_state(id).is_none());
        assert!(app.world().resource::<Gore>().astray.is_empty());
        // The player back before it was taken away.
        let (mut app, actor, _) = beheadable();
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        app.update();
        let id = app.world().resource::<Gore>().parts[&(CHET, 1)].0;
        app.world_mut().resource_mut::<Gore>().astray.push(id);
        app.update();
        assert!(app.world().resource::<PhysState>().world.gore_state(id).is_none());
    }

    /// An actor disabled while its part waits has none to fall.
    #[test]
    fn a_waiting_part_of_a_disabled_actor_does_not_fall() {
        let (mut app, actor, _) = beheadable();
        app.insert_resource(on_loaded_ground(false));
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        app.update();
        app.world_mut().entity_mut(actor).insert(InheritedVisibility::HIDDEN);
        app.insert_resource(on_loaded_ground(true));
        app.update();
        assert!(lying(&mut app).is_empty());
        app.world_mut().entity_mut(actor).insert(InheritedVisibility::VISIBLE);
        app.update();
        assert!(lying(&mut app).is_empty());
    }

    /// What an exploded part had of a shape is gone, on a part that falls too.
    #[test]
    fn a_falling_part_carries_nothing_of_an_exploded_one() {
        let (mut app, actor, shapes) = beheadable();
        // The hat's one triangle belongs to a part that blew apart.
        Arc::make_mut(&mut app.world_mut().get_mut::<LimbShape>(shapes[4]).unwrap().partitions)[0].body_part = 5;
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.extra.get_mut(&FormId(CHET)).unwrap().limbs_gone.insert(5, true);
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert_eq!(lying(&mut app), [(HEAD - 1, FACE, FACE)]);
    }

    /// The game's record of the actor: dead, its head severed or whole.
    fn sever(app: &mut App, severed: bool) {
        let mut state = app.world_mut().resource_mut::<ScriptState>();
        let x = state.rt.as_mut().unwrap().game.extra.entry(FormId(CHET)).or_default();
        x.dead = true;
        x.limbs_gone = severed.then_some((1, false)).into_iter().collect();
    }

    fn mesh_of(app: &App, e: Entity) -> Handle<Mesh> {
        app.world().get::<Mesh3d>(e).unwrap().0.clone()
    }

    /// The triangles each shape is drawn with, after a frame.
    fn drawn(app: &mut App, shapes: [Entity; 6]) -> [usize; 6] {
        app.update();
        shapes.map(|e| {
            let mesh = app.world().resource::<Assets<Mesh>>().get(&mesh_of(app, e)).unwrap();
            mesh.indices().map_or_else(|| mesh.count_vertices(), |i| i.len()) / 3
        })
    }

    /// The severed parts lying as bodies of their own: each one's triangles and lowest and
    /// highest vertex of its meshes (their own height, the face's 7 units).
    fn lying(app: &mut App) -> Vec<(usize, f32, f32)> {
        let world = app.world_mut();
        let holders: Vec<Entity> = world.query_filtered::<Entity, With<GorePiece>>().iter(world).collect();
        let mut out = Vec::new();
        for h in holders {
            let shapes: Vec<Handle<Mesh>> = world.query::<(&ChildOf, &Mesh3d)>().iter(world).filter(|(p, _)| p.parent() == h).map(|(_, m)| m.0.clone()).collect();
            let (mut n, mut lo, mut hi) = (0, f32::MAX, f32::MIN);
            for m in shapes {
                let mesh = world.resource::<Assets<Mesh>>().get(&m).unwrap();
                let at = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap();
                let used: Vec<usize> = mesh.indices().map_or_else(|| (0..at.len()).collect(), |i| i.iter().collect());
                n += used.len() / 3;
                (lo, hi) = used.iter().fold((lo, hi), |(lo, hi), &v| (lo.min(at[v][2]), hi.max(at[v][2])));
            }
            out.push((n, lo, hi));
        }
        out
    }

    /// The severed head's triangles: its skin and section cap of the body's shape, the hair, the
    /// head's own shape and the hat; not the stump's cap.
    const HEAD: usize = 5;

    const FALLS_AWAY: [usize; 6] = [4, 1, 1, 1, 1, 1];
    const LEFT_OUT: [usize; 6] = [2, 0, 0, 1, 0, 1];

    /// #10048: with a ragdoll the head leaves with its bones and is drawn, its cap with it;
    /// once the ragdoll is given up it would stay on the neck, and is not. The stump and its
    /// cap stay. Severed before or after makes no difference.
    #[test]
    fn a_severed_head_is_not_drawn_on_a_corpse_without_a_ragdoll() {
        let (mut app, actor, shapes) = beheadable();
        assert_eq!(drawn(&mut app, shapes), FALLS_AWAY, "all of it, both caps too");
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert!(lying(&mut app).is_empty());
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT, "the torso, its cap and the shirt; no head, hair or hat");
        assert_eq!(lying(&mut app), [(HEAD, FACE, FACE)], "it falls, with the face the actor had");
        let cut = shapes.map(|e| mesh_of(&app, e));
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert_eq!(shapes.map(|e| mesh_of(&app, e)), cut, "drawn once, not each frame");
        assert_eq!(lying(&mut app).len(), 1);
        // Severed after its ragdoll was given up.
        let (mut app, actor, shapes) = beheadable();
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert_eq!(lying(&mut app), [(HEAD, FACE, FACE)]);
        // Its torso blown apart later: nothing is left, as with a ragdoll.
        app.world_mut().resource_mut::<ScriptState>().rt.as_mut().unwrap().game.extra.get_mut(&FormId(CHET)).unwrap().limbs_gone.insert(0, true);
        assert_eq!(drawn(&mut app, shapes), [0; 6]);
        assert!(lying(&mut app).is_empty(), "nor the head");
        // And on a skeleton that has no ragdoll.
        let (mut app, actor, shapes) = beheadable();
        app.world_mut().entity_mut(actor).remove::<Corpse>();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert_eq!(lying(&mut app), [(HEAD, FACE, FACE)]);
    }

    /// A creature with neither clips nor a ragdoll has no death to show: its part falls a few
    /// frames after the cut, once, and a cut after that does not bring it back.
    #[test]
    fn a_part_of_a_creature_that_shows_no_death_falls_once() {
        let (mut app, actor, shapes) = beheadable();
        app.world_mut().entity_mut(actor).remove::<(Corpse, Dying)>();
        let cut = |app: &mut App| app.world_mut().write_message(Dismembered { form_id: CHET, data: PARTS, part: 0, location: 1, exploded: false, point: [0.0; 3], dir: [1.0, 0.0, 0.0], dressing: false });
        cut(&mut app);
        assert_eq!(drawn(&mut app, shapes), FALLS_AWAY, "a ragdoll may come");
        app.update();
        app.update();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        let head = app.world().resource::<Gore>().parts[&(CHET, 1)];
        cut(&mut app);
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert_eq!(app.world().resource::<Gore>().parts[&(CHET, 1)], head);
    }

    /// Met without its head (a loaded game, a cell come back), its ragdoll given up a frame
    /// later: the head is left out and none falls again. A part severed after that does.
    #[test]
    fn a_part_gone_before_the_actor_was_met_does_not_fall_again() {
        let (mut app, actor, shapes) = beheadable();
        let world = app.world_mut();
        *world.resource_mut::<Gore>() = Gore::default();
        // The rig spawned anew.
        let rig = world.entity_mut(actor).take::<ActorRig>().unwrap();
        world.entity_mut(actor).insert(rig);
        assert_eq!(drawn(&mut app, shapes), FALLS_AWAY, "waiting for its ragdoll");
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert!(lying(&mut app).is_empty());
        // Its head back, and off once more.
        sever(&mut app, false);
        app.update();
        sever(&mut app, true);
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert_eq!(lying(&mut app).len(), 1);
    }

    /// Gloves over both arms, the second arm severed with the first gone already: each has its
    /// glove, though nothing of the shape is on the body.
    #[test]
    fn a_shape_across_two_severed_parts_falls_with_each() {
        let (app, actor, shapes) = beheadable();
        let rig = app.world().get::<ActorRig>(actor).unwrap();
        // Neck and head as two parts of their own, the shape's skin on the neck its part.
        let mut shape = app.world().get::<LimbShape>(shapes[0]).unwrap().clone();
        Arc::make_mut(&mut shape.partitions)[0].body_part = 3;
        let shape = &shape;
        let sides = [(1, HashSet::from(["bip01 head".to_string()])), (3, HashSet::from(["bip01 neck".to_string()]))];
        let severed = BTreeSet::from([1, 3]);
        assert!(sever_groups(rig, shape, &sides, &BTreeSet::new(), &severed, false).is_none(), "with a ragdoll each bone carries its own");
        let (groups, ..) = sever_groups(rig, shape, &sides, &BTreeSet::new(), &severed, true).unwrap();
        assert_eq!(groups.iter().map(|g| g.1.len() / 3).collect::<Vec<_>>(), [1, 2, 1], "the stump's cap; the head and its section cap; the other part");
    }

    #[test]
    fn a_severed_part_excludes_a_skin_below_a_hidden_wrapper() {
        let (mut app, actor, shapes) = beheadable();
        let wrapper = app.world_mut().spawn((Visibility::Hidden, nvf_assets::NifHidden)).id();
        let inner = app.world_mut().spawn((Visibility::Inherited, ChildOf(wrapper))).id();
        app.world_mut().entity_mut(shapes[1]).insert((Visibility::Inherited, ChildOf(inner)));
        drawn(&mut app, shapes);
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        app.update();
        let world = app.world_mut();
        let holder = world.resource::<Gore>().parts[&(CHET, 1)].1;
        let count = world.query_filtered::<&ChildOf, With<SkinnedMesh>>().iter(world).filter(|p| p.parent() == holder).count();
        assert_eq!(count, 3, "only the three uncovered skins fall");
    }

    /// The head falls from where it was, as one box around it, in the corpse's name; it comes to
    /// rest on the ground, is taken away with its corpse or its place, and makes room last.
    #[test]
    fn a_severed_part_falls_from_its_place_and_goes_with_its_corpse() {
        falls_and_goes(false);
        falls_and_goes(true);
    }

    fn falls_and_goes(with_root: bool) {
        let (mut app, actor, shapes) = beheadable();
        drawn(&mut app, shapes);
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        app.update();
        let world = app.world_mut();
        let (id, holder) = *world.resource::<Gore>().parts.get(&(CHET, 1)).unwrap();
        let at = |w: &World| w.resource::<PhysState>().world.gore_state(id).unwrap().translation;
        assert!((Vec3::from(at(world)) - Vec3::new(0.0, 0.0, 100.0)).length() < 0.1, "the head bone's place: {:?}", at(world));
        // Each shape is skinned to the piece's own bone, which stands where the head's does.
        let skins: Vec<(Vec<Entity>, Entity)> = world.query::<(&SkinnedMesh, &ChildOf)>().iter(world).filter(|(_, p)| p.parent() == holder).map(|(s, p)| (s.joints.clone(), p.parent())).collect();
        assert_eq!(skins.len(), 4);
        for j in skins.iter().flat_map(|s| &s.0) {
            assert_eq!(world.get::<ChildOf>(*j).unwrap().parent(), holder);
            assert!(world.get::<Transform>(*j).unwrap().translation.length() < 0.1);
        }
        for _ in 0..30 {
            world.resource_mut::<PhysState>().world.step();
        }
        assert!(at(world)[2] < 80.0, "it falls: {:?}", at(world));
        // Debris past the most there may be at once does not take it.
        let mut state = bevy::ecs::system::SystemState::<(Commands, ResMut<Gore>, ResMut<PhysState>)>::new(world);
        let (mut commands, mut gore, mut phys) = state.get_mut(world).unwrap();
        for k in 0..MAX_PIECES as u32 {
            let e = commands.spawn_empty().id();
            gore.pieces.push((1000 + k, e));
        }
        gore.make_room(&mut commands, &mut phys);
        assert!(gore.pieces.len() == MAX_PIECES && gore.parts.contains_key(&(CHET, 1)) && !gore.pieces.iter().any(|p| p.0 == 1000));
        gore.pieces.retain(|p| p.0 == id);
        state.apply(world);
        // The corpse gone, so is its head.
        if with_root {
            let root = world.get::<ChildOf>(holder).unwrap().parent();
            world.run_system_cached(move_pieces).unwrap();
            world.entity_mut(root).despawn();
        } else {
            world.entity_mut(actor).despawn();
        }
        world.run_system_cached(move_pieces).unwrap();
        assert!(world.get_entity(holder).is_err() && world.resource::<Gore>().parts.is_empty() && !world.resource::<PhysState>().world.gore_pieces().any(|p| p == id));
    }

    /// A piece thrown where no physics is loaded, as the game steps it (#9144's distance): drawn
    /// on its way down and lying there, with a body once physics has its square, without one
    /// again when physics lets go of it, and gone with the square itself.
    #[test]
    fn a_piece_without_physics_stays_as_long_as_its_square_is_drawn() {
        let mut world = World::new();
        world.insert_resource(PhysState::default());
        world.init_resource::<Gore>();
        world.init_resource::<Time>();
        let root = world.spawn(WorldRoot).id();
        let mut streamer = crate::sky::cartographer_live_tests::test_streamer(None);
        for square in [(0, 0), (0, -1), (-1, 0), (-1, -1)] {
            streamer.loaded.insert(square, Entity::PLACEHOLDER);
        }
        world.insert_resource(streamer);
        let body = PieceBody { half: Vec3::splat(2.0), center: Vec3::ZERO, mass: 0.5 };
        let flight = Afar { linvel: Vec3::new(50.0, 0.0, 200.0), angvel: Vec3::X, lying: false };
        let start = Vec3::new(10.0, 10.0, 100.0);
        let piece = |id| GorePiece { id, actor: CHET, settled: false, start, bound: false, laid: None, part: None, dressing: false, body, afar: Some(flight), feet: None };
        let e = world.spawn((Transform::from_translation(start), piece(7), ChildOf(root))).id();
        let mut gore = world.resource_mut::<Gore>();
        gore.pieces.push((7, e));
        gore.afar.insert(7);
        let step = |world: &mut World| {
            world.resource_mut::<Time>().advance_by(std::time::Duration::from_millis(50));
            world.run_system_cached(move_pieces).unwrap();
        };
        let state = |world: &World| (world.get::<GorePiece>(e).unwrap().afar.map(|a| a.lying), world.resource::<PhysState>().world.gore_state(7).is_some());
        step(&mut world);
        assert!(world.get::<Transform>(e).unwrap().translation.z > start.z);
        assert_eq!(state(&world), (Some(false), false));
        for _ in 0..40 {
            step(&mut world);
        }
        assert_eq!(state(&world), (Some(true), false));
        let lies = world.get::<Transform>(e).unwrap().translation;
        assert!(lies.x > start.x && (lies.z - start.z).abs() < 4.0, "{lies}");
        // The player comes near, and goes again.
        load_cells(&mut world.resource_mut::<PhysState>(), 0.0);
        step(&mut world);
        assert_eq!(state(&world), (None, true));
        assert!(Vec3::from(world.resource::<PhysState>().world.gore_state(7).unwrap().translation).distance(lies) < 1.0);
        world.resource_mut::<PhysState>().cells.clear();
        step(&mut world);
        assert_eq!(state(&world), (Some(true), false));
        world.resource_mut::<crate::world::Streamer>().loaded.clear();
        step(&mut world);
        let gore = world.resource::<Gore>();
        assert!(world.get_entity(e).is_err() && gore.pieces.is_empty() && gore.afar.is_empty() && gore.astray.is_empty());
    }

    /// A travel takes the body of a corpse away that lies near its arrival, and draws it anew once
    /// its square is back: the gore waits for it. It goes with a corpse that is not drawn again.
    #[test]
    fn gore_waits_for_a_corpse_that_is_drawn_again() {
        use crate::world::Streamer;
        // What becomes of the corpse without a body: the square a travel arrives in, whether it is
        // in the world and enabled, whether its torso is still gone; and whether its gore waits.
        for (arrival, present, torn, waits) in [
            (Some((2, 1)), true, true, true),
            (Some((3, 0)), true, true, false),
            (None, true, true, false),
            (Some((2, 1)), false, true, false),
            (Some((2, 1)), true, false, false),
        ] {
            let what = format!("arrival {arrival:?}, present {present}, torn {torn}");
            let start = Vec3::new(10.0, 10.0, 100.0);
            let mut world = World::new();
            world.insert_resource(nvf_play::script::fixtures::over_plugins(&[]));
            a_resident(&mut world, start, present);
            let mut script = world.resource_mut::<ScriptState>();
            let extra = script.rt.as_mut().unwrap().game.extra.entry(FormId(CHET)).or_default();
            extra.dead = true;
            extra.limbs_gone = torn.then_some((0, true)).into_iter().collect();
            world.insert_resource(PhysState::default());
            world.init_resource::<Gore>();
            world.init_resource::<Time>();
            let root = world.spawn(WorldRoot).id();
            let rig = || ActorRig { reference: CHET, base: 1, body: 1, skeleton: "skeleton.nif".into(), skel: Arc::default(), nodes: vec![], base_scale: 1.0 };
            let actor = world.spawn(rig()).id();
            let body = PieceBody { half: Vec3::splat(2.0), center: Vec3::ZERO, mass: 0.5 };
            let lying = Afar { linvel: Vec3::ZERO, angvel: Vec3::ZERO, lying: true };
            let piece = GorePiece { id: 7, actor: CHET, settled: true, start, bound: true, laid: None, part: None, dressing: false, body, afar: Some(lying), feet: None };
            let e = world.spawn((Transform::from_translation(start), piece, ChildOf(root))).id();
            let mut gore = world.resource_mut::<Gore>();
            gore.pieces.push((7, e));
            gore.afar.insert(7);
            let there = |world: &mut World| {
                world.run_system_cached(move_pieces).unwrap();
                world.get_entity(e).is_ok()
            };
            assert!(there(&mut world), "{what}: with its body");
            // The travel (`world::travel`), or the player walking away.
            world.entity_mut(actor).despawn();
            let mut streamer = world.resource_mut::<Streamer>();
            streamer.loaded.clear();
            (streamer.settled, streamer.arrival) = (arrival.is_none(), arrival);
            for _ in 0..3 {
                assert_eq!(there(&mut world), waits, "{what}: without a body");
            }
            assert_eq!(world.resource::<Gore>().pieces.len(), usize::from(waits), "{what}");
            if !waits {
                continue;
            }
            // Its square is back, then its body.
            let mut streamer = world.resource_mut::<Streamer>();
            streamer.loaded.insert((0, 0), Entity::PLACEHOLDER);
            (streamer.settled, streamer.arrival) = (true, None);
            assert!(there(&mut world), "{what}: its square is back");
            world.spawn(rig());
            assert!(there(&mut world) && world.resource::<Gore>().lost == 0, "{what}: drawn again");
        }
    }

    /// In a new game the actor is a resident whose `feet` are in the square (0, 0), the one drawn;
    /// `present`: in the world and enabled.
    fn a_resident(world: &mut World, feet: Vec3, present: bool) {
        use crate::outfits::tests::{empty_world_data, game, placed_ref};
        let mut table = fnv_sim::RefTable::default();
        let mut placed = placed_ref(CHET, *b"ACHR");
        placed.cell = Some(FormId(0x720));
        table.refs.insert(FormId(CHET), placed);
        let refs: &'static fnv_sim::RefTable = Box::leak(Box::new(table));
        let forms: &'static fnv_sim::FormStore = Box::leak(Box::default());
        let data = empty_world_data();
        let mut script = world.resource_mut::<ScriptState>();
        let played = &mut script.rt.as_mut().unwrap().game;
        *played = game(fnv_sim::World::new(forms, refs, default()));
        let residents = crate::residents::tests::undrawn_outdoors(&data, played, FormId(CHET), feet.to_array(), present);
        world.insert_resource(residents);
        world.insert_resource(data);
        let mut streamer = crate::sky::cartographer_live_tests::test_streamer(None);
        streamer.loaded.insert((0, 0), Entity::PLACEHOLDER);
        world.insert_resource(streamer);
    }

    /// [`beheadable`]'s corpse, its ragdoll given up, as [`a_resident`]; pieces go as in the game.
    fn beheaded_resident(ground: bool, present: bool) -> (App, Entity, [Entity; 6]) {
        let (mut app, actor, shapes) = beheadable();
        a_resident(app.world_mut(), Vec3::new(10.0, 10.0, 0.0), present);
        sever(&mut app, true);
        app.insert_resource(on_loaded_ground(ground)).add_systems(Update, move_pieces.after(take_astray));
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        (app, actor, shapes)
    }

    /// The corpse's body goes, as its cell does on a travel, and three frames later another is
    /// drawn: whole, on a skeleton read again, its ragdoll to start yet, its bones nowhere and
    /// nothing of it in view before the frame ends ([`in_view`]).
    fn drawn_again(app: &mut App, actor: Entity, shapes: [Entity; 6]) -> (Entity, [Entity; 6]) {
        let world = app.world_mut();
        let mut rig = world.entity_mut(actor).take::<ActorRig>().unwrap();
        let limb = world.entity_mut(actor).take::<LimbRig>().unwrap();
        let root = world.query_filtered::<Entity, With<WorldRoot>>().single(world).unwrap();
        let looks = shapes.map(|e| {
            let whole = world.get::<CutMesh>(e).map_or_else(|| world.get::<Mesh3d>(e).unwrap().0.clone(), |c| c.whole.clone());
            (world.get::<LimbShape>(e).unwrap().clone(), whole)
        });
        for e in shapes.into_iter().chain(rig.nodes.drain(..)).chain([actor]) {
            world.despawn(e);
        }
        for _ in 0..3 {
            app.update();
        }
        let world = app.world_mut();
        rig.nodes = (0..3).map(|_| world.spawn((GlobalTransform::IDENTITY, ChildOf(root))).id()).collect();
        rig.skel = Arc::new(PreparedSkeleton::clone(&rig.skel));
        let shapes = looks.map(|(shape, whole)| {
            let skin = SkinnedMesh { inverse_bindposes: shape.binds.clone().unwrap(), joints: shape.bones.iter().map(|b| rig.nodes[rig.skel.by_name[b]]).collect() };
            world.spawn((RefVisual(CHET), shape, Mesh3d(whole), MeshMaterial3d(Handle::<NifMaterial>::default()), skin)).id()
        });
        (world.spawn((rig, limb, Corpse::with_bones(0), Dying { clip: None, t: 0.0 }, InheritedVisibility::HIDDEN)).id(), shapes)
    }

    /// The end of the frame a body was drawn in: its bones stand where [`beheadable`]'s do.
    fn in_view(app: &mut App, actor: Entity) {
        let world = app.world_mut();
        let nodes = world.get::<ActorRig>(actor).unwrap().nodes.clone();
        for (k, n) in nodes.into_iter().enumerate() {
            world.entity_mut(n).insert(GlobalTransform::from(crate::world::game_to_bevy()) * Transform::from_xyz(0.0, 0.0, 50.0 * k as f32));
        }
        world.entity_mut(actor).insert(InheritedVisibility::VISIBLE);
    }

    /// A travel draws a corpse again whose head lies on the ground: the head lies on, and none is
    /// drawn on the neck, until the new body's ragdoll starts, and takes it, or is given up too.
    #[test]
    fn a_part_lies_on_while_its_corpse_is_drawn_again() {
        for starts in [false, true] {
            let (mut app, actor, shapes) = beheaded_resident(true, true);
            let head = app.world().resource::<Gore>().parts[&(CHET, 1)];
            let lies = |app: &App| app.world().get_entity(head.1).is_ok() && app.world().resource::<Gore>().parts.get(&(CHET, 1)) == Some(&head);
            let (actor, shapes) = drawn_again(&mut app, actor, shapes);
            assert!(lies(&app), "without a body");
            assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
            assert!(lies(&app), "drawn, not in view yet");
            in_view(&mut app, actor);
            assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
            assert!(lies(&app), "its ragdoll may start yet");
            let mut corpse = app.world_mut().get_mut::<Corpse>(actor).unwrap();
            if starts {
                corpse.live = true;
            } else {
                corpse.give_up();
            }
            assert_eq!(drawn(&mut app, shapes), if starts { FALLS_AWAY } else { LEFT_OUT });
            assert_eq!(lies(&app), !starts);
            assert_eq!(lying(&mut app).len(), usize::from(!starts), "one head");
        }
    }

    /// A part that waits for its ground waits for its corpse too while that is only drawn again,
    /// and falls from the new body, where that has it. Not when the new ragdoll takes it, nor when
    /// the corpse was not to be drawn again.
    #[test]
    fn a_waiting_part_falls_from_the_corpse_that_is_drawn_again() {
        for (present, starts) in [(true, false), (true, true), (false, false)] {
            let what = format!("present {present}, its ragdoll starts {starts}");
            let (mut app, actor, shapes) = beheaded_resident(false, present);
            assert_eq!(app.world().resource::<Gore>().falling.len(), 1, "{what}");
            let (actor, _) = drawn_again(&mut app, actor, shapes);
            assert_eq!(app.world().resource::<Gore>().falling.len(), usize::from(present), "{what}");
            app.insert_resource(on_loaded_ground(true));
            app.update();
            assert!(lying(&mut app).is_empty(), "{what}: its bones are nowhere yet");
            in_view(&mut app, actor);
            app.update();
            assert!(lying(&mut app).is_empty(), "{what}: its ragdoll may start yet");
            let mut corpse = app.world_mut().get_mut::<Corpse>(actor).unwrap();
            if starts {
                corpse.live = true;
            } else {
                corpse.give_up();
            }
            app.update();
            let falls = present && !starts;
            assert_eq!(lying(&mut app), if falls { vec![(HEAD, FACE, FACE)] } else { vec![] }, "{what}");
            assert!(app.world().resource::<Gore>().falling.is_empty(), "{what}");
            if falls {
                let id = app.world().resource::<Gore>().parts[&(CHET, 1)].0;
                let at = app.world().resource::<PhysState>().world.gore_state(id).unwrap().translation;
                assert!((Vec3::from(at) - Vec3::new(0.0, 0.0, 100.0)).length() < 0.1, "from the new head bone's place: {at:?}");
            }
        }
    }

    /// Those lying about far off do not take the room of the pieces near by.
    #[test]
    fn pieces_without_physics_have_a_number_of_their_own() {
        let mut world = World::new();
        world.insert_resource(PhysState::default());
        world.init_resource::<Gore>();
        let mut state = bevy::ecs::system::SystemState::<(Commands, ResMut<Gore>, ResMut<PhysState>)>::new(&mut world);
        let (mut commands, mut gore, mut phys) = state.get_mut(&mut world).unwrap();
        let (near, far) = (MAX_PIECES as u32, MAX_AFAR as u32 + 3);
        for id in 0..near + far {
            let e = commands.spawn_empty().id();
            gore.pieces.push((id, e));
            if id >= near {
                gore.afar.insert(id);
            }
        }
        gore.make_room(&mut commands, &mut phys);
        let left: Vec<u32> = gore.pieces.iter().map(|p| p.0).collect();
        assert_eq!(left, (0..near).chain(near + 3..near + far).collect::<Vec<_>>());
        assert!(gore.afar.len() == MAX_AFAR && gore.astray.is_empty());
    }

    /// A destroyed object's debris lies where it fell, though no body carries the object's
    /// reference, as a blown-up turret's does. It goes with its cells.
    #[test]
    fn debris_of_a_destroyed_object_lies_on() {
        for turret in [false, true] {
            let (mut app, _files) = crate::outfits::tests::asset_fixture();
            let (reference, debris) = (FormId(0x3000), FormId(0x950));
            let mut combat = Combat::for_test_sighted_gun(FormId(0x99), 0.0);
            combat.forms.debris.insert(debris, vec![fnv_combat::data::DebrisModel { percent: 100, model: "pack.nif".into(), collision: true }]);
            combat.debris.push(nvf_play::combat::ObjectDebris { reference, at: [0.0, 0.0, 100.0], debris, count: 3, turret });
            app.insert_resource(combat).insert_resource(on_loaded_ground(true)).init_resource::<Gore>().add_systems(Update, (throw_object_debris, move_pieces).chain());
            app.world_mut().spawn(WorldRoot);
            let after_a_few_frames = |app: &mut App| {
                for _ in 0..5 {
                    app.update();
                }
                let world = app.world_mut();
                let owners: Vec<u32> = world.query::<&GorePiece>().iter(world).map(|p| p.actor).collect();
                assert_eq!(world.resource::<Gore>().pieces.len(), owners.len());
                owners
            };
            assert_eq!(after_a_few_frames(&mut app), [0; 3], "turret {turret}");
            app.world_mut().resource_mut::<PhysState>().cells.clear();
            assert!(after_a_few_frames(&mut app).is_empty(), "turret {turret}");
        }
    }

    /// What was left out is drawn again: with a new ragdoll to fall away with, and when the
    /// actor's parts are back. Each shape has the mesh (an NPC's own face) and the bones it had.
    #[test]
    fn a_part_left_out_is_drawn_again() {
        let (mut app, actor, shapes) = beheadable();
        let own = shapes.map(|e| mesh_of(&app, e));
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        assert!(app.world().get::<SkinnedMesh>(shapes[0]).unwrap().joints.len() > 2, "the stump's anchor");
        app.world_mut().entity_mut(actor).insert(Corpse::in_the_world());
        assert_eq!(drawn(&mut app, shapes), FALLS_AWAY);
        assert!(lying(&mut app).is_empty(), "not twice");
        assert_eq!(mesh_of(&app, shapes[1]), own[1], "its own hair");
        app.world_mut().get_mut::<Corpse>(actor).unwrap().give_up();
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        // The hair is given another mesh: left out again, and that one is its own now.
        let mut own = own;
        let mut give = |app: &mut App, k: usize| {
            own[k] = app.world_mut().resource_mut::<Assets<Mesh>>().add(Mesh::from(Cuboid::default()));
            app.world_mut().get_mut::<Mesh3d>(shapes[k]).unwrap().0 = own[k].clone();
        };
        give(&mut app, 1);
        assert_eq!(drawn(&mut app, shapes), LEFT_OUT);
        // The head is given one in the frame the actor's parts come back: it keeps it.
        give(&mut app, 2);
        sever(&mut app, false);
        app.update();
        for (k, e) in shapes.into_iter().enumerate() {
            assert_eq!(mesh_of(&app, e), own[k], "shape {k}");
            assert!(app.world().get::<CutMesh>(e).is_none(), "shape {k}");
            let skin = app.world().get::<SkinnedMesh>(e).unwrap();
            assert_eq!(skin.joints.len(), if k == 0 { 2 } else { 1 }, "shape {k}");
            assert_eq!(Some(&skin.inverse_bindposes), app.world().get::<LimbShape>(e).unwrap().binds.as_ref(), "shape {k}");
        }
    }
}
