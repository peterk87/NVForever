//! Trigger volumes for scripts (layer5.md §3.4: OnTriggerEnter / OnTrigger /
//! OnTriggerLeave come from the engine, workstream 5D). A trigger is a scripted
//! reference in a loaded cell whose script has one of those blocks and which carries a
//! placed primitive (`XPRM`, box or sphere): FalloutNV's VCG01VigorTesterTrigger
//! 0x00104C16 is a 216 × 93 × 100 box (half extents) whose OnTriggerEnter sets VCG01
//! stage 60 [observed: `fnvtool esm decode`, `fnvtool script decompile`].
//!
//! A scripted reference whose *model* holds trigger volumes counts too: phantoms
//! (`bhkSimpleShapePhantom`) on the Trigger layer (12), as in the bear trap, the
//! tripwire and the pressure plate (`meshes\traps\beartrap01.nif` node "Trigger": a
//! box 32 × 32 × 8 units half extents) [observed: `fnvtool nif decode`], and phantoms on
//! the Gas Trap layer (24), the gas clouds (`meshes\traps\trapgasfire01.nif`: one
//! sphere, nothing solid [observed]; their scripts set them off when an actor walks in
//! with a flamer, an incinerator or a Shishkebab drawn, or burning; shots and blasts:
//! `crate::gas_traps`, #2687). Each phantom
//! is the box of its shape's bounds in the model, scaled, turned and moved by the
//! reference [hypothesis: the box shapes under a transform shape are what Havok tests;
//! docs/spec-notes/traps.md §1]. The model is read through the physics cell loader's
//! cache ([`crate::phys::PhysState::model_triggers_now`]), at once when the loader has not
//! read it yet, so the volumes never depend on how fast the loader is (#7900). The volumes follow the reference: when a script moves, turns
//! or rescales it (MoveTo, SetPos, SetAngle, SetScale), they are built again at its new
//! pose [design, #1091].
//!
//! Physics does not hold these volumes (`fnv_phys` loads primitives of CollisionMarker
//! references only, as solid collision); the test here is geometric, each frame:
//! - **Who**: every actor in the loaded cells, not only the player [documented: any actor
//!   fires a trigger, a block parameter such as `Begin OnTriggerEnter player` limits it to
//!   that reference; GECK tutorials, docs/spec-notes/level-design.md §11.2 T1]. The
//!   actors are the player and the placed NPCs and creatures (ACHR, ACRE) standing in the
//!   loaded cells now, wherever they were placed and with or without a script of their own
//!   (#9861: the NCR's radio ranger, who has none, walked into the trigger that takes him
//!   out of the world and was never seen by it), that are present and alive, at their physics body's feet (else the
//!   simulation's position, else their placed one). The runtime matches the
//!   block parameter against the subject, which is the actor; the action reference is
//!   the actor too. Non-actors (thrown items, projectiles) do not fire the placed
//!   volumes [hypothesis for the default; the ActorZone / Projectile flags are not read,
//!   T5]. A trap's volumes from its model (a pressure plate, a tripwire, a bear trap; not
//!   a gas cloud) are fired by loose objects too: a dynamic body overlapping the volume
//!   enters it, the object the subject and action reference ([`objects_on_traps`])
//!   [hypothesis, #9035: TTW's Jury Street grocery chains its traps through drums falling
//!   on its second plate]. One that crosses the volume or bounces out of it between two
//!   frames enters it on the next frame and leaves it on the one after
//!   ([`fnv_phys::trap_zones`]); one that was lying there before does not enter [design,
//!   #10030].
//!   A placed volume is entered by an object that one of its trigger blocks names (`Begin
//!   OnTriggerEnter <reference>`), when a moving body of it overlaps the volume
//!   ([`Named`], #10116) [observed: `fnvtool script decompile`, Fallout3.esm: the trigger
//!   under the chandelier in Tranquility Lane has such a block for the chandelier;
//!   hypothesis: that a held object does not count until it is let go]. Objects no block
//!   names are not looked at [engineering choice: the cost], so a block without a
//!   parameter, or one naming a form list, does not run for them.
//! - **How**: the actor's collision capsule against the volume ([`Capsule`],
//!   [`crate::script_events::TriggerShape::touches`]) [documented: a collision check of
//!   the object against the volume, T2; hypothesis: the capsule sizes, the player's
//!   physics capsule and `fnv_phys::CharacterParams::default()` × the reference's scale
//!   now (GetScale's, SetScale's included) for other actors].
//! - **When**: OnTriggerEnter once on the frame an actor first touches the volume, then
//!   OnTrigger every frame it touches it (a frame's OnTrigger runs are the script's
//!   per-frame run for GetSecondsPassed, `Game::trigger_frame`), **the entering frame included, after
//!   OnTriggerEnter** [documented: OnTrigger every frame inside, T3; hypothesis: the order
//!   on the entering frame, open in game, level-design.md §13 question 2]; OnTriggerLeave
//!   once on the first frame it no longer does. A trigger that is disabled is left
//!   without a Leave; an actor that is disabled, dies or leaves the loaded cells leaves
//!   its triggers with one [hypothesis]. A trigger whose cell unloads is left without a
//!   Leave by the actors still in it (they stay inside, the cell only went out of reach),
//!   **the player included**: the player who went away (a door, fast travel, a script's
//!   MoveTo) is kept inside while away and settled on coming back ([`Triggers::away`],
//!   "The player away" below, #10248). Another player's actor in co-op still leaves with
//!   a Leave as its cell unloads behind it [design, #2449, not measured; [`settle`]].
//! - **The player away** (#10248) [observed: p129a_leave_of_a_box_in_another_cell_10248,
//!   2026-12-27, two ordinary boxes of FalloutNV.esm, the player moved by `coc` and
//!   MoveTo]: while the player is in another cell, the trigger runs nothing for them.
//!   On the first frame its cell is loaded again, one back outside the volume leaves it
//!   then, with its OnTriggerLeave; one back inside it gets neither a Leave nor a new
//!   Enter, and is inside as before. A second place in between, and a save made while
//!   away, keep it so (the away pair is saved). Until #10248 the player left with a Leave
//!   as the cell unloaded [design, #2449]: going from the Temple of the Union's yard into
//!   a house turned the Temple hostile in TTW, whose MS06TempleBorderScript treats the
//!   player's leaving its box as leaving the yard. A trigger whose cell was purged from
//!   memory meanwhile is settled the same way [hypothesis: not measured]. Touching only a
//!   side with the body counts as entering, stepping back as one leave [observed:
//!   p129b_touching_the_edge_of_a_box_10248: the enter came with the player's centre 28
//!   units from the side, the leave at 32], which the capsule test already does.
//! - **Co-op**: another player's actor (`Game::coop_actors`) that is dead or disabled because
//!   that player is down, out of touch or loading stays in the triggers it was in
//!   ([`kept_by_stand_ins`]); one whose player left the game leaves them.
//! - **Away** ([`Triggers::away`], #8724, #9127): those actors are kept as inside while
//!   the trigger's cell is out of reach. When it loads again, each of them leaves it on
//!   that frame with its OnTriggerLeave, run with the package it has by then, and one
//!   still touching the volume is entered again after it, with its OnTriggerEnter
//!   ([`returning`]) [observed: o46a, 2026-12-19, a Paladin undressed in the dormitory
//!   below was dressed again while still standing in its box, once its sleep package
//!   had ended while the cell was away; o43g, the original enters an actor again after a
//!   load; hypothesis: that the Leave comes at the load rather than the unload, when the
//!   package was still on; observer check 8724-trigger-cell-unloads]. Until #9127 one
//!   still touching got neither, and such a Paladin stayed undressed.
//!   Before #8724, the pair was forgotten at the unload and the Leave never ran: Hidden
//!   Valley's HVPaladinLockersScript (trigger 0x000E297E, the Paladins' dormitory) takes
//!   a sleeping Paladin's power armour off in OnTriggerEnter and puts it back on in
//!   OnTriggerLeave once it is no longer on a sleep package, so a Paladin that woke
//!   while the player was on another floor walked the bunker in its underwear for good
//!   [observed: `fnvtool script decompile`, `fnvtool esm decode`; docs/spec-notes/
//!   trigger-occupancy.md]. A trigger disabled or deleted meanwhile is left without one.
//! - **Saves** ([`SAVE_HOOK`], #7353): who is inside which trigger (and who is away,
//!   above) is kept with the save
//!   and put back on load, so an actor saved inside a trigger is not entered into it a
//!   second time on the first frame after the load; one no longer touching it then
//!   leaves it with a Leave [design, not the original's: there a player saved inside
//!   NellisArtilleryActivatorREF before VMS15 read ActorCount 1 before the save and 2
//!   after the load, and still 2 after `SetPos` out past y 124200 (o43g, 2026-12-13,
//!   observed; docs/owner-review.md); NellisArtilleryScript counts
//!   the actors in its field in and out, and a player saved inside it before VMS15 was
//!   counted twice by the load's Enter, so one Leave left the barrage aimed at the player
//!   for good].

use crate::script::Runtime;
use crate::script_events::{trigger_changes, Capsule, TriggerKind, TriggerShape};
use crate::phys::PhysState;
use crate::PlayWorld;
use fnv_game::game::event;
use fnv_phys::CharacterParams;
use fnv_script::vm::Value;
use fnv_sim::FormId;
use fnv_world::transform::ref_rotation;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Default)]
pub struct Triggers {
    /// Actors that entered a trigger so far (each OnTriggerEnter), for the game digest test
    /// aid (nvforever game_digest.rs).
    pub entered: u64,
    /// The volumes of each candidate, once read (empty: no usable primitive or model
    /// trigger), with the pose they were built at and the script's primitive they were
    /// built from (`Game::script_primitive`): a reference a script moves, turns or
    /// rescales gets them built again at its new pose (#1091), one whose primitive a
    /// script adds or resizes (AddPrimitive, SetPrimitiveBound) with its new bounds (#7547).
    shapes: HashMap<FormId, (Pose, ScriptPrim, Vec<TriggerShape>)>,
    /// Each cell's candidates, once listed.
    candidates_by_cell: HashMap<FormId, Candidates>,
    /// Actor references (ACHR, ACRE) placed in each cell, once listed.
    actors_by_cell: HashMap<FormId, Vec<FormId>>,
    /// (trigger, actor) pairs touching after the last frame.
    pub inside: BTreeSet<(FormId, FormId)>,
    /// (trigger, actor) pairs that were inside when the trigger's cell unloaded: still
    /// inside as far as the scripts know, judged again when the cell loads (module notes,
    /// "Away" and "The player away"). Another player's actor in co-op is not kept.
    pub away: BTreeSet<(FormId, FormId)>,
    /// A save from before the away pairs were kept was loaded: once the first frame's
    /// triggers have run, actors a lost Leave left undressed are dressed
    /// (`fnv_game::Game::rewear_script_stripped`, #8724).
    pub rewear_pending: bool,
    /// Of the candidates' volumes, those from Gas Trap-layer phantoms: the gas clouds
    /// shots, blasts and guns fired inside set off (`crate::gas_traps`, #2687). Built
    /// and dropped with [`Triggers::shapes`].
    gas: HashMap<FormId, Vec<TriggerShape>>,
    /// Scripted non-actor references in loaded cells checked for a Projectile Zone primitive
    /// (`XPRM` with `XTRI 23`, `fnv_phys::layers::PROJECTILE_ZONE`) (#3662): `Zone` holds
    /// the decoded primitive kind and world-space volume at its last pose, `NotZone` records
    /// that the reference is not on layer 23 keyed by reference alone so pose changes never
    /// re-decode its record. Pruned when cells unload.
    projectile_zones: HashMap<FormId, ProjectileZoneEntry>,
    /// A co-op guest's game: its story triggers are held ([`Triggers::held_for_guest`]).
    guest: bool,
    /// This game has been a co-op guest's (`Game::coop_guest` set) since it joined.
    was_guest: bool,
    /// The other players' stand-ins inside a trigger after the last frame: one that has
    /// left the game since is still a player for the trigger it was in ([`update`]).
    stand_ins: BTreeSet<FormId>,
    /// Candidates whose volumes come from their model's trigger shapes (traps: bear
    /// traps, tripwires, pressure plates), not from a placed primitive.
    from_model: std::collections::HashSet<FormId>,
    /// The loose objects that were on a trap before the player came ([`objects_on_traps`]).
    lying: Lying,
    /// A co-op host's: (trap, object) pairs of guests' drops that came to rest on a trap
    /// where this game has no collision loaded, with where the object lies (#10933).
    far: BTreeMap<(FormId, FormId), [f32; 3]>,
    /// The placed volumes whose blocks name objects ([`Named`]).
    named: Named,
    /// A co-op guest's: the (trap, object) pairs of the objects that came into a trap's
    /// volume here since [`Triggers::take_crossed`]. The guest's game runs none of them; it
    /// tells the host of its own (#10904).
    crossed: BTreeSet<(FormId, FormId)>,
    /// When each (trap, object) pair last counted as in, for [`IN_LATELY`]: a co-op host
    /// told that a guest's item came into a trap does not let it in a second time when it
    /// saw that itself (#10904).
    in_at: BTreeMap<(FormId, FormId), std::time::Instant>,
    /// Number of `XPRM` decodes performed for `projectile_zones` (test aid).
    #[cfg(test)]
    projectile_zone_decodes: u64,
    /// OnTriggerLeave runs so far (test aid, the counterpart of [`Triggers::entered`]).
    #[cfg(test)]
    left: u64,
    /// Buffers reused by [`update`] each frame (taken out of this struct while it runs).
    scratch: TriggerScratch,
}

/// Buffers [`update`] fills each frame, kept between frames so the trigger search does
/// not allocate its candidate, shape and actor lists again.
#[derive(Default)]
struct TriggerScratch {
    candidates: Vec<FormId>,
    hit_candidates: Vec<FormId>,
    shapes: Vec<(FormId, TriggerShape)>,
    ids: BTreeSet<FormId>,
    here: Vec<FormId>,
    who: Vec<(FormId, Capsule)>,
}

/// The scripted references placed in a cell that [`update`] looks at while it is loaded.
#[derive(Debug, PartialEq)]
struct Candidates {
    /// Those whose script has a trigger block.
    triggers: Vec<FormId>,
    /// The non-actors whose script has an OnHit / OnHitWith block (#3662).
    hits: Vec<FormId>,
}

impl Candidates {
    /// `cell`'s, in `scripted_by_cell`'s order. All it reads (placements, their bases, the
    /// scripts) is the load order's and stays as it is while the game runs, so a cell is
    /// listed once; whether a reference is still there, and where, is asked each frame.
    fn of(data: &fnv_game::GameData, placed: &fnv_sim::RefTable, cell: FormId) -> Self {
        let mut listed = Self { triggers: Vec::new(), hits: Vec::new() };
        for &r in data.scripted_by_cell.get(&cell).map_or(&[][..], |v| v.as_slice()) {
            let Some(p) = placed.get(r) else { continue };
            let Some(script) = data.script_of_base(p.base).and_then(|s| data.script(s)) else { continue };
            if TRIGGER_BLOCKS.iter().any(|&b| script.has_block(b)) {
                listed.triggers.push(r);
            }
            // Only non-actor references (`REFR`) can carry `XPRM` primitives; skip
            // `ACHR`/`ACRE` up front so moving scripted actors are never probed (#3662).
            if !is_actor(&p.sig) && HIT_BLOCKS.iter().any(|&b| script.has_block(b)) {
                listed.hits.push(r);
            }
        }
        listed
    }
}

/// Cached Projectile Zone (`XTRI 23`) lookup state for a scripted non-actor reference (#3662).
enum ProjectileZoneEntry {
    /// Reference is not on layer 23 (no `XPRM`, other layer, or unsupported primitive kind);
    /// keyed by reference so pose changes never re-decode its record.
    NotZone,
    /// Reference has a layer-23 primitive; keeps the decoded record primitive kind so pose
    /// or script-bound updates rebuild the world-space volume without re-decoding `XPRM`.
    Zone {
        record_kind: TriggerKind,
        pose: Pose,
        shape: TriggerShape,
    },
}

impl ProjectileZoneEntry {
    fn shape(&self) -> Option<&TriggerShape> {
        match self {
            Self::NotZone => None,
            Self::Zone { shape, .. } => Some(shape),
        }
    }
}

impl Triggers {
    /// Whether this frame's story triggers are held because this game is a co-op guest's
    /// (`fnv_game::Game::coop_guest`). The host's world runs the world's scripts: its
    /// stand-in for the guest is in the host's world there. Held are the placed volumes
    /// (XPRM primitives, the level designers' story triggers); a trap's trigger from its
    /// model still fires here for the guest's own player only, so a guest who steps on a
    /// bear trap is hit [design]; the guest's NPCs follow the host's and fire nothing. A
    /// guest's own copy of a trigger running for its own player locked every control at
    /// Old World Blues' slide show (`DisablePlayerControls` with no quest check, and the
    /// EnablePlayerControls that ends it only comes from the quest the guest's game never
    /// runs) and killed the guest's own Jed at Honest Hearts' ambush, which then showed
    /// "Honest Hearts can't be accessed" [observed: buckallobill, in game, NVForever
    /// co-op]. Nothing is entered, run or left while held, and what was inside is
    /// forgotten, so a game that stops being a guest enters what it stands in afresh (as
    /// after a load).
    ///
    /// `joining`: the host welcomed this game as a guest (`crate::save::KeepSolo`). The
    /// game is flagged a guest only once its own game was kept (`crate::save::SoloBase`),
    /// a moment after the host's world moved its player: before, its player entered its
    /// own copy of a story trigger on that first frame [observed: buckallobill, in game,
    /// NVForever co-op, two windows]. So it is held from the welcome until the flag first
    /// comes, and after that by the flag alone (a game that leaves the host's world runs
    /// its triggers again). Outside co-op both are false and nothing is held.
    pub fn held_for_guest(&mut self, guest: bool, joining: bool) -> bool {
        self.was_guest |= guest;
        let guest = guest || (joining && !self.was_guest);
        if guest != self.guest {
            self.guest = guest;
            if guest {
                bevy::log::info!("script: triggers held: a co-op guest's world is the host's, whose game runs them ({} inside forgotten)", self.inside.len());
            } else {
                bevy::log::info!("script: triggers run again: no longer a co-op guest");
            }
            self.crossed.clear();
            self.inside.clear();
            self.away.clear();
        }
        guest
    }

    /// Whether `object` counted as in the volume of `trap` in the last moment ([`IN_LATELY`]).
    pub fn in_lately(&self, trap: FormId, object: FormId) -> bool {
        self.in_at.get(&(trap, object)).is_some_and(|at| at.elapsed() < IN_LATELY)
    }

    /// A co-op guest's: what [`Triggers::crossed`] holds, taken.
    pub fn take_crossed(&mut self) -> BTreeSet<(FormId, FormId)> {
        std::mem::take(&mut self.crossed)
    }

    /// Every trigger volume built so far, at the pose it was built at (the collision
    /// view draws them, `crate::collision_view`).
    pub fn volumes(&self) -> impl Iterator<Item = &TriggerShape> {
        self.shapes.values().flat_map(|(_, _, v)| v.iter()).chain(self.projectile_zones.values().filter_map(ProjectileZoneEntry::shape))
    }

    /// A trigger reference's volumes, once built.
    pub fn shapes_of(&self, r: FormId) -> Option<&[TriggerShape]> {
        self.shapes.get(&r).map(|(_, _, v)| v.as_slice())
    }

    /// The gas clouds' volumes built so far, by reference (`crate::gas_traps`); a
    /// reference disabled since is still listed: the caller asks whether it is present.
    pub fn gas_volumes(&self) -> impl Iterator<Item = (FormId, &TriggerShape)> {
        self.gas.iter().flat_map(|(r, v)| v.iter().map(move |s| (*r, s)))
    }

    /// The Projectile Zone (`XTRI 23`) primitive volumes built so far, by reference
    /// (#3662); a reference disabled since is still listed: the caller checks
    /// `Game::present` and `loaded_cells`.
    pub fn projectile_zone_volumes(&self) -> impl Iterator<Item = (FormId, &TriggerShape)> {
        self.projectile_zones.iter().filter_map(|(r, e)| e.shape().map(|s| (*r, s)))
    }

    /// Drop cached Projectile Zone entries whose references are no longer in any loaded
    /// cell (when cells unload or a reference moves to an unloaded cell) (#3662).
    pub(crate) fn prune_unloaded_projectile_zones(&mut self, game: &fnv_game::Game) {
        self.projectile_zones.retain(|r, _| game.cell_of(*r).is_some_and(|c| game.loaded_cells.contains(&c)));
    }
}

const TRIGGER_BLOCKS: [u16; 3] = [event::ON_TRIGGER_ENTER, event::ON_TRIGGER, event::ON_TRIGGER_LEAVE];
const HIT_BLOCKS: [u16; 2] = [event::ON_HIT, event::ON_HIT_WITH];

fn is_actor(sig: &[u8; 4]) -> bool {
    sig == b"ACHR" || sig == b"ACRE"
}

/// A reference's pose as its trigger volumes take it: position, rotation (the reference's
/// angles) and scale.
type Pose = ([f32; 3], [f32; 3], f32);
/// A reference's primitive as the scripts left it (`Game::script_primitive`): whether a
/// sphere, and its half extents; `None` when no script gave or changed one.
type ScriptPrim = Option<(bool, [f32; 3])>;

/// `r`'s pose now: its state's position and rotation (else its placement's) and its
/// scale as GetScale reads it (SetScale's, else the placement's).
fn pose_of(rt: &Runtime, r: FormId) -> Option<Pose> {
    let placed = rt.game.world.placed.get(r)?;
    let (pos, rot) = rt.game.world.peek(r).map_or((placed.pos, placed.rot), |s| (s.pos, s.rot));
    Some((pos, rot, fnv_game::functions::scale_of(&rt.game, r) as f32))
}

/// Where a candidate's volumes come from, once looked up.
enum Lookup {
    /// Its volumes, at its pose when read.
    Shapes(Vec<TriggerShape>),
    /// Its model's trigger volumes, at this pose (position, rotation, scale), once the
    /// model has been read.
    Model(String, [f32; 3], [f32; 9], f32, Pose),
}

/// The trigger volumes of a placed reference at its current pose: its primitive (XPRM),
/// else the Trigger-layer phantoms of its model.
fn lookup(play: &PlayWorld, rt: &Runtime, r: FormId, pose: Pose) -> Lookup {
    let Some(placed) = rt.game.world.placed.get(r) else { return Lookup::Shapes(Vec::new()) };
    let (pos, rot, scale) = pose;
    let rot = ref_rotation(rot);
    // AddPrimitive's and SetPrimitiveBound's (`fnv_extender::nvse_jip14`) before the record's.
    if let Some((sphere, b)) = rt.game.script_primitive(r) {
        let kind = if sphere { TriggerKind::Sphere { radius: b[0].abs() } } else { TriggerKind::Box { half_extents: b.map(f32::abs) } };
        return Lookup::Shapes(vec![TriggerShape { pos, rot, scale, kind }]);
    }
    if let Some(p) = fnv_phys::primitive::primitive(play.lo, play.schema, r.0) {
        let kind = match p.kind {
            fnv_phys::primitive::PrimitiveKind::Box => TriggerKind::Box { half_extents: p.bounds.map(f32::abs) },
            fnv_phys::primitive::PrimitiveKind::Sphere => TriggerKind::Sphere { radius: p.bounds[0].abs() },
            _ => return Lookup::Shapes(Vec::new()),
        };
        return Lookup::Shapes(vec![TriggerShape { pos, rot, scale, kind }]);
    }
    match fnv_world::placed::base_object(play.lo, play.schema, placed.base.0).and_then(|b| b.world_model_path()) {
        Some(path) => Lookup::Model(path, pos, rot, scale, pose),
        None => Lookup::Shapes(Vec::new()),
    }
}

/// Each trigger object of a model at the reference's pose: the bounds of its shape in
/// the model, centred where they are, turned and scaled with the reference; a box, or a
/// sphere for a sphere shape (the gas clouds', #2687).
pub fn model_shapes(objects: &[fnv_collide::CollisionObject], pos: [f32; 3], rot: [f32; 9], scale: f32) -> Vec<TriggerShape> {
    objects
        .iter()
        .filter_map(|o| {
            let b = o.root_bounds();
            if !b.is_valid() {
                return None;
            }
            let c = b.center().map(|v| v * scale);
            let rc = [rot[0] * c[0] + rot[1] * c[1] + rot[2] * c[2], rot[3] * c[0] + rot[4] * c[1] + rot[5] * c[2], rot[6] * c[0] + rot[7] * c[1] + rot[8] * c[2]];
            let half = b.extent().map(|v| v / 2.0);
            let kind = match *o.shape {
                fnv_collide::Shape::Sphere { .. } => TriggerKind::Sphere { radius: half[0].min(half[1]).min(half[2]) },
                _ => TriggerKind::Box { half_extents: half },
            };
            Some(TriggerShape { pos: [pos[0] + rc[0], pos[1] + rc[1], pos[2] + rc[2]], rot, scale, kind })
        })
        .collect()
}

/// Fill `scratch.who` with the actors that can fire triggers now and their capsules: the
/// player (its physics capsule, `player`) and the present, living NPCs and creatures of
/// the loaded cells, then the other players' actors of a co-op host
/// ([`coop_players_into`]).
fn actors_into(rt: &mut Runtime, phys: &PhysState, player: Capsule, scratch: &mut TriggerScratch) {
    scratch.who.clear();
    scratch.ids.clear();
    scratch.here.clear();
    let placed = rt.game.world.placed;
    for c in &rt.game.loaded_cells {
        let list = rt.triggers.actors_by_cell.entry(*c).or_insert_with(|| {
            placed.by_cell.get(c).map_or_else(Vec::new, |v| v.iter().copied().filter(|r| placed.get(*r).is_some_and(|p| is_actor(&p.sig))).collect())
        });
        scratch.ids.extend(list.iter().copied());
    }
    let g = &rt.game;
    // Actors standing in these cells now who were placed elsewhere: walked in, or moved in
    // by a script, whether or not they have a script of their own (`Game::moved` lists only
    // those that do: #9861).
    for &c in &g.loaded_cells {
        g.world.changed_in_cell(c, &mut scratch.here);
    }
    scratch.ids.extend(scratch.here.iter().copied().filter(|r| placed.get(*r).is_some_and(|p| is_actor(&p.sig))));
    let npc = CharacterParams::default();
    scratch.who.push((FormId::PLAYER_REF, player));
    for &r in &scratch.ids {
        if !g.present(r) || g.extra.get(&r).is_some_and(|e| e.dead) || !g.cell_of(r).is_some_and(|c| g.loaded_cells.contains(&c)) {
            continue;
        }
        let Some(p) = placed.get(r) else { continue };
        // The live feet of its physics body, as the player's capsule; else its state's
        // position. Sized by its scale now, SetScale's included (#1091).
        let feet = phys.npcs.get(&r.0).map(|b| b.ch.feet).unwrap_or_else(|| g.world.peek(r).map_or(p.pos, |s| s.pos));
        let k = (fnv_game::functions::scale_of(g, r) as f32).max(0.0);
        scratch.who.push((r, Capsule { feet, radius: npc.radius * k, height: npc.height * k }));
    }
    coop_players_into(rt, &mut scratch.who);
}

/// Whether another player's actor can walk into a trigger now: present, living and in the
/// loaded cells.
fn stand_in_counts(g: &fnv_game::Game, r: FormId) -> bool {
    g.present(r) && !g.extra.get(&r).is_some_and(|e| e.dead) && g.cell_of(r).is_some_and(|c| g.loaded_cells.contains(&c))
}

/// Whether trigger `t` and `actor` are in one worldspace or one interior. A co-op host has
/// the cells round every player loaded at once, and two places can share coordinates.
fn same_space(g: &fnv_game::Game, t: FormId, actor: FormId) -> bool {
    let space = |r| g.cell_of(r).map(|c| g.world.placed.world_of(c).unwrap_or(c));
    match (space(t), space(actor)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// The pairs of `before` that a player still in the game keeps though its actor does not
/// count now ([`stand_in_counts`]): it is down, its link is lost for a moment, or it is
/// behind a loading screen, and the host's world has its actor dead or disabled for that.
/// It walked nowhere, so it has left no trigger; without this it would leave and, up or
/// back again, enter once more, and a script with no variable of its own for it would bring
/// everything in twice [design, #6200]. The host's own player stays inside while down too.
/// Where it is once it counts again decides as ever, and one whose actor is in another
/// place by now has left.
fn kept_by_stand_ins(g: &fnv_game::Game, before: &BTreeSet<(FormId, FormId)>) -> Vec<(FormId, FormId)> {
    before.iter().copied().filter(|&(t, a)| g.is_coop_actor(a) && !stand_in_counts(g, a) && g.present(t) && same_space(g, t, a)).collect()
}

/// Push the other players' actors of a co-op host's world with their capsules, those that
/// count ([`stand_in_counts`]). They set off only the triggers
/// `fnv_game::Game::trigger_admits` lets them.
fn coop_players_into(rt: &Runtime, out: &mut Vec<(FormId, Capsule)>) {
    let g = &rt.game;
    let npc = CharacterParams::default();
    for &r in g.coop_actors.keys() {
        if !stand_in_counts(g, r) {
            continue;
        }
        let Some(p) = g.world.peek(r) else { continue };
        out.push((r, Capsule { feet: p.pos, radius: npc.radius, height: npc.height }));
    }
}

/// Decode a reference's Projectile Zone primitive (`XPRM` with `XTRI == PROJECTILE_ZONE`
/// (23)) from the load order (#3662) [documented: xEdit names layer 23 Projectile Zone;
/// GECK wiki Creating Primitives: the Projectile flag is "Used for triggers which can be
/// activated by a projectile"; hypothesis: XTRI 23 stores that flag]. Non-layer-23 or
/// unsupported primitives return `None`.
fn projectile_zone_record_kind(play: &PlayWorld, r: FormId) -> Option<TriggerKind> {
    let p = fnv_phys::primitive::primitive(play.lo, play.schema, r.0)?;
    if p.layer != Some(u32::from(fnv_phys::layers::PROJECTILE_ZONE)) {
        return None;
    }
    match p.kind {
        fnv_phys::primitive::PrimitiveKind::Box => Some(TriggerKind::Box { half_extents: p.bounds.map(f32::abs) }),
        fnv_phys::primitive::PrimitiveKind::Sphere => Some(TriggerKind::Sphere { radius: p.bounds[0].abs() }),
        _ => None,
    }
}

/// Script-overridden primitive bounds (`AddPrimitive` / `SetPrimitiveBound`), if any.
fn script_primitive_kind(game: &fnv_game::Game, r: FormId) -> Option<TriggerKind> {
    game.script_primitive(r).map(|(sphere, b)| {
        if sphere {
            TriggerKind::Sphere { radius: b[0].abs() }
        } else {
            TriggerKind::Box { half_extents: b.map(f32::abs) }
        }
    })
}

/// The Projectile Zone (`XTRI 23`) volumes that shots can cross now: present and in a
/// loaded cell (#3662). Call with the world in the runtime (`crate::script::with_world`).
pub fn projectile_zones(rt: &Runtime) -> Vec<(FormId, TriggerShape)> {
    let g = &rt.game;
    rt.triggers
        .projectile_zone_volumes()
        .filter(|(r, _)| g.present(*r) && g.cell_of(*r).is_some_and(|c| g.loaded_cells.contains(&c)))
        .map(|(r, s)| (r, *s))
        .collect()
}

/// The Projectile Zone volumes crossed by shot segment `from`–`to`, ordered nearest to
/// `from` along the shot direction (ties broken by `FormId`), each at most once (#3662).
pub fn crossed_projectile_zones(vols: &[(FormId, TriggerShape)], from: [f32; 3], to: [f32; 3]) -> Vec<FormId> {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let mut hits: Vec<(FormId, f32)> = vols
        .iter()
        .filter(|(_, s)| s.crossed_by(from, to))
        .map(|(r, s)| {
            let v = [s.pos[0] - from[0], s.pos[1] - from[1], s.pos[2] - from[2]];
            (*r, v[0] * d[0] + v[1] * d[1] + v[2] * d[2])
        })
        .collect();
    hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.0.cmp(&b.0.0)));
    let mut out = Vec::with_capacity(hits.len());
    for (r, _) in hits {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// Loose objects (dynamic bodies of references) in a trap's trigger volumes from its model
/// (pressure plates, tripwires, bear traps; not the gas clouds, nor the placed primitives,
/// the level designers' story triggers): (trigger, object) pairs, from the volumes built
/// by the last [`update`] [hypothesis, #9035: a trap's plate is pressed by what falls on
/// it. TTW's Jury Street grocery sets its second plate (0x0A0CC323,
/// `TrapGenericPressurePlateSCRIPT`, whose OnTriggerEnter turns away only creatures with
/// base flag 5, a Light Step perk and the owner) beside drums its swing trap knocks over;
/// drums carried there and dropped did not set it off].
///
/// An object that came into a volume and out of it again since the last look is one of
/// them for this frame ([`fnv_phys::trap_zones`], #10030). One whose model's body is on
/// collision layer 10 sets off none ([`fnv_phys::trap_zones::layer_sets_off_traps`]). One already lying in a volume
/// when the trap or the object came into the world is not, until it has been out of it
/// ([`Lying`]).
///
/// In co-op, a guest's drop far from the host has no body here: it is on the traps its
/// shapes reach from where it lies ([`PhysState::fell_far`], #10933), as long as it lies
/// there. Once the host comes near, its body is what counts, and it is inside already.
///
/// With them come the objects in the placed volumes whose blocks name them ([`Named`]). A
/// volume is one or the other, so no object enters one twice.
pub fn objects_on_traps(t: &mut Triggers, game: &fnv_game::Game, phys: &mut PhysState) -> Vec<(FormId, FormId)> {
    let mut on = on_plates(t, game, phys);
    on.extend(in_named(t, game, phys));
    on
}

/// The placed volumes whose OnTriggerEnter, OnTrigger or OnTriggerLeave blocks name
/// objects, and what was seen of those objects (#10116). Only these volumes and objects
/// are tested, so a cell without one costs nothing.
#[derive(Default)]
struct Named {
    /// Per trigger, the placed references its blocks name, actors left out.
    names: HashMap<FormId, Vec<FormId>>,
    /// The named objects that had collision on the last frame.
    seen: BTreeSet<FormId>,
    /// Those that came into the world inside a volume: they do not enter it, as on a
    /// trap's plate [design, #10030]. So one in a volume whose cell unloads leaves it
    /// without a Leave and does not enter again when the cell is back: the chandelier's
    /// block kills by script, and would do it once more [design].
    lying: Lying,
}

/// The placed references, actors left out, that the trigger blocks of script `u` name.
fn named_objects(g: &fnv_game::Game, u: &fnv_game::data::Compiled) -> Vec<FormId> {
    let mut out: Vec<FormId> = u
        .program
        .blocks
        .iter()
        .filter(|b| TRIGGER_BLOCKS.contains(&b.event))
        .filter_map(|b| match b.params.as_ref()?.first()? {
            fnv_script::ir::Arg::Ref(i) => match u.unit.slot(*i)? {
                fnv_script::unit::RefSlot::Form(f) => Some(FormId(f)),
                _ => None,
            },
            _ => None,
        })
        .filter(|&r| r != FormId::PLAYER_REF && g.world.placed.get(r).is_some_and(|p| !is_actor(&p.sig)))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The (trigger, object) pairs of [`Named`]: a moving body of the object overlaps the
/// volume. An object held where it was placed has none until it is let go, and enters a
/// volume it hangs in then; one let go again after it had fallen
/// ([`PhysState::let_go_again`]) does not.
fn in_named(t: &mut Triggers, game: &fnv_game::Game, phys: &mut PhysState) -> Vec<(FormId, FormId)> {
    if t.guest || t.named.names.is_empty() {
        return Vec::new();
    }
    let (mut watched, mut there, mut on) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let filter = fnv_phys::world::Filter { no_actors: true, only_dynamic: true, ..Default::default() };
    for (&trap, names) in &t.named.names {
        if !game.present(trap) || !trigger_cell_loaded(game, trap) {
            continue;
        }
        watched.insert(trap);
        let near: Vec<FormId> = names.iter().copied().filter(|&o| game.present(o) && phys.world.ref_has_body(o.0)).collect();
        if near.is_empty() {
            continue;
        }
        there.extend(near.iter().copied());
        let Some((_, _, shapes)) = t.shapes.get(&trap) else { continue };
        let q = phys.world.queries();
        for s in shapes {
            let (shape, at) = solid(s);
            for o in q.overlap(&shape, &at, &filter).unwrap_or_default() {
                if let fnv_phys::world::Owner::Ref { form_id, .. } = o {
                    if near.contains(&FormId(form_id)) {
                        on.insert((trap, FormId(form_id)));
                    }
                }
            }
        }
    }
    let seen = std::mem::replace(&mut t.named.seen, there);
    let again = &phys.let_go_again;
    t.named.lying.entering(&watched, &t.inside, on, BTreeSet::new(), |o| !seen.contains(&o) || again.contains(&o.0))
}

/// A trigger volume as a shape and its place, for the physics queries.
fn solid(s: &TriggerShape) -> (fnv_collide::Shape, fnv_collide::Iso) {
    let k = s.scale_or_one();
    let shape = match s.kind {
        TriggerKind::Box { half_extents: h } => fnv_collide::Shape::Box { half_extents: h.map(|v| v * k) },
        TriggerKind::Sphere { radius } => fnv_collide::Shape::Sphere { radius: radius * k },
    };
    (shape, fnv_collide::Iso { translation: s.pos, rotation: s.rot })
}

/// How long an object that was in a trap's volume counts as seen there ([`Triggers::in_lately`])
/// [design: longer than a message between two players takes].
const IN_LATELY: std::time::Duration = std::time::Duration::from_secs(1);

/// How far a guest's drop on a trap far from the host may have moved and still lie on it,
/// game units [design: more than the drift of a body at rest, less than a push].
const FAR_STILL: f32 = 2.0;

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// The loose objects on the traps' plates ([`objects_on_traps`]).
fn on_plates(t: &mut Triggers, game: &fnv_game::Game, phys: &mut PhysState) -> Vec<(FormId, FormId)> {
    let traps: Vec<(FormId, TriggerShape)> = t
        .shapes
        .iter()
        .filter(|(r, _)| t.from_model.contains(r) && !t.gas.contains_key(r) && game.present(**r) && trigger_cell_loaded(game, **r))
        .flat_map(|(r, (_, _, v))| v.iter().map(move |s| (*r, *s)))
        .collect();
    let mut zones: Vec<(u32, fnv_collide::Shape, fnv_collide::Iso)> = traps
        .into_iter()
        .map(|(trap, s)| {
            let (shape, at) = solid(&s);
            (trap.0, shape, at)
        })
        .collect();
    // In one order from frame to frame, so the same volumes read as the same.
    zones.sort_by_key(|z| z.0);
    let events = phys.world.take_zone_events();
    let fell_far = std::mem::take(&mut phys.fell_far);
    phys.world.set_zones(zones.clone());
    let traps: BTreeSet<FormId> = zones.iter().map(|z| FormId(z.0)).collect();
    if traps.is_empty() {
        t.lying = Lying::default();
        t.far.clear();
        return Vec::new();
    }
    let crossed: BTreeSet<(FormId, FormId)> = events.crossed.iter().map(|&(t, o)| (FormId(t), FormId(o))).filter(|(t, _)| traps.contains(t)).collect();
    if t.guest {
        t.lying = Lying::default();
        t.crossed.extend(crossed);
        return Vec::new();
    }
    let filter = fnv_phys::world::Filter { no_actors: true, only_dynamic: true, ..Default::default() };
    let q = phys.world.queries();
    let found: Vec<(u32, fnv_phys::world::Owner)> =
        zones.iter().flat_map(|(trap, shape, at)| q.overlap(shape, at, &filter).unwrap_or_default().into_iter().map(|o| (*trap, o))).collect();
    let mut on = BTreeSet::new();
    for (trap, o) in found {
        if let fnv_phys::world::Owner::Ref { form_id, object, .. } = o {
            if form_id != trap && phys.world.sets_off_traps(form_id, object) {
                on.insert((FormId(trap), FormId(form_id)));
            }
        }
    }
    let mut entering = t.lying.entering(&traps, &t.inside, on, crossed, |o| events.arrived.contains(&o.0));
    t.far.retain(|&(trap, o), at| {
        let there = game.world.peek(o).is_some_and(|s| dist(s.pos, *at) <= FAR_STILL);
        traps.contains(&trap) && game.present(o) && there && same_space(game, trap, o) && !phys.world.ref_has_body(o.0)
    });
    for f in fell_far {
        let o = FormId(f.pose.form_id);
        for trap in fnv_phys::trap_zones::zones_around(phys.world.params, &f.pose, &f.objects, &zones) {
            if !same_space(game, FormId(trap), o) {
                continue; // two places can share coordinates
            }
            bevy::log::info!("script: {} came to rest on trigger {} far from this game's player", game.data.name(o), game.data.name(FormId(trap)));
            t.far.insert((FormId(trap), o), f.pose.position);
        }
    }
    // Before `in_at`: a pair that enters by the far test and leaves at once must not be let in
    // again by its `Crossed` message.
    let far: Vec<_> = t.far.keys().filter(|p| !entering.contains(p)).copied().collect();
    entering.extend(far);
    // The host has the cells round every player loaded, and two places can share coordinates.
    entering.retain(|&(trap, o)| same_space(game, trap, o));
    t.in_at.retain(|_, at| at.elapsed() < IN_LATELY);
    if !entering.is_empty() {
        let now = std::time::Instant::now();
        t.in_at.extend(entering.iter().map(|p| (*p, now)));
    }
    entering
}

/// The objects lying on a trap that did not come onto it while the player was there: they
/// were there when its cell loaded, or were made there. They do not set it off [design,
/// #10030: every trap with clutter beside it would go off as its cell loads].
#[derive(Default)]
struct Lying {
    /// The traps looked at on the last frame.
    traps: BTreeSet<FormId>,
    /// (trap, object) pairs.
    pairs: BTreeSet<(FormId, FormId)>,
}

impl Lying {
    /// The (trap, object) pairs that count as in the traps' volumes this frame: of those
    /// overlapping now (`on`) and those that came in and may be out again (`crossed`),
    /// all but the ones that were lying there. `inside`: the pairs that counted before
    /// (a loaded save's too), which go on counting. `arrived`: the object came into the
    /// world since the last look.
    fn entering(
        &mut self,
        traps: &BTreeSet<FormId>,
        inside: &BTreeSet<(FormId, FormId)>,
        on: BTreeSet<(FormId, FormId)>,
        crossed: BTreeSet<(FormId, FormId)>,
        arrived: impl Fn(FormId) -> bool,
    ) -> Vec<(FormId, FormId)> {
        let was = std::mem::take(&mut self.pairs);
        for p in &on {
            let there = was.contains(p) || arrived(p.1) || !self.traps.contains(&p.0);
            if there && !inside.contains(p) && !crossed.contains(p) {
                if !was.contains(p) {
                    bevy::log::info!("script: {} was already lying in trigger {}: it does not enter it", p.1, p.0);
                }
                self.pairs.insert(*p);
            }
        }
        self.traps.clone_from(traps);
        on.union(&crossed).filter(|p| !self.pairs.contains(p)).copied().collect()
    }
}

/// Test the actors against the triggers of the loaded cells and run the blocks. `player`
/// is the player's capsule; `None` when the player has no position yet: the volumes are
/// looked up but nobody enters or leaves. `assets`: the archives a model not read yet
/// is read from (none: such a model has no volumes).
pub fn update(rt: &mut Runtime, play: &PlayWorld, phys: &PhysState, assets: Option<&nvf_assets::GameData>, player: Option<Capsule>, joining: bool, objects: &[(FormId, FormId)]) {
    rt.game.player.live_capsule = player.map(|c| [c.radius, c.height]);
    let guest = rt.triggers.held_for_guest(rt.game.coop_guest, joining);
    let data = rt.game.data;
    let mut scratch = std::mem::take(&mut rt.triggers.scratch);
    scratch.candidates.clear();
    scratch.hit_candidates.clear();
    scratch.shapes.clear();
    scratch.who.clear();
    let placed = rt.game.world.placed;
    for &c in &rt.game.loaded_cells {
        let listed = rt.triggers.candidates_by_cell.entry(c).or_insert_with(|| Candidates::of(data, placed, c));
        scratch.candidates.extend_from_slice(&listed.triggers);
        scratch.hit_candidates.extend_from_slice(&listed.hits);
    }
    for &r in &scratch.candidates {
        if !rt.game.present(r) {
            continue;
        }
        let Some(pose) = pose_of(rt, r) else { continue };
        let prim = rt.game.script_primitive(r);
        // Moved, turned or rescaled since its volumes were built: build them again.
        if rt.triggers.shapes.get(&r).is_some_and(|(at, _, _)| *at != pose) {
            rt.triggers.shapes.remove(&r);
            rt.triggers.gas.remove(&r);
            bevy::log::info!("script: trigger {} moved: its volumes follow", rt.game.data.name(r));
        }
        // A script added or resized its primitive (AddPrimitive, SetPrimitiveBound) while
        // it stood still: the new volume from this frame on [documented: SetPrimitiveBound
        // changes the bound, AddPrimitive gives a trigger volume (docs/spec-notes/
        // jip-last-14.md §2); design: the next update after the call, #7547].
        if rt.triggers.shapes.get(&r).is_some_and(|(_, was, _)| *was != prim) {
            rt.triggers.shapes.remove(&r);
            rt.triggers.gas.remove(&r);
            bevy::log::info!("script: trigger {} changed its primitive: its volume follows", rt.game.data.name(r));
        }
        if guest && !rt.triggers.from_model.contains(&r) && rt.triggers.shapes.contains_key(&r) {
            continue;
        }
        if !rt.triggers.shapes.contains_key(&r) {
            match lookup(play, rt, r, pose) {
                Lookup::Shapes(s) => {
                    rt.triggers.from_model.remove(&r);
                    rt.triggers.shapes.insert(r, (pose, prim, s));
                    let script = rt.game.world.placed.get(r).and_then(|p| data.script_of_base(p.base)).and_then(|s| data.script(s));
                    let names = script.map_or_else(Vec::new, |u| named_objects(&rt.game, u));
                    if !names.is_empty() {
                        bevy::log::info!("script: trigger {} waits for {} object(s) its blocks name", rt.game.data.name(r), names.len());
                        rt.triggers.named.names.insert(r, names);
                    }
                    if guest {
                        continue;
                    }
                }
                // The model's trigger volumes, read now when the cell loader has not read
                // the model yet: a trigger's volumes are known the first frame it is
                // looked at, before its script's GameMode runs, however slow the loader
                // (#2571, #7900). It used to wait for the loader, its script held for up
                // to two seconds, and then ran with no volumes: an actor standing in it
                // got no OnTriggerEnter.
                Lookup::Model(path, pos, rot, scale, at) => {
                    let objects = phys.model_triggers_now(assets, &path);
                    let s = model_shapes(&objects, pos, rot, scale);
                    if !s.is_empty() {
                        bevy::log::info!("script: trigger {} has {} trigger volume(s) in its model", rt.game.data.name(r), s.len());
                    }
                    rt.triggers.from_model.insert(r);
                    let gas: Vec<_> = objects.iter().filter(|o| o.layer == fnv_phys::layers::GAS_TRAP).cloned().collect();
                    let gas = model_shapes(&gas, pos, rot, scale);
                    if !gas.is_empty() {
                        bevy::log::info!("script: {} has {} gas volume(s) in its model", rt.game.data.name(r), gas.len());
                        rt.triggers.gas.insert(r, gas);
                    }
                    rt.triggers.shapes.insert(r, (at, prim, s));
                }
            }
        }
        scratch.shapes.extend(rt.triggers.shapes[&r].2.iter().map(|s| (r, *s)));
    }
    rt.triggers.prune_unloaded_projectile_zones(&rt.game);
    for &r in &scratch.hit_candidates {
        if !rt.game.present(r) {
            continue;
        }
        let Some(pose) = pose_of(rt, r) else { continue };
        match rt.triggers.projectile_zones.get_mut(&r) {
            Some(ProjectileZoneEntry::NotZone) => {}
            Some(ProjectileZoneEntry::Zone { record_kind, pose: at, shape }) => {
                let kind = script_primitive_kind(&rt.game, r).unwrap_or(*record_kind);
                if *at != pose || shape.kind != kind {
                    *at = pose;
                    *shape = TriggerShape { pos: pose.0, rot: ref_rotation(pose.1), scale: pose.2, kind };
                }
            }
            None => {
                #[cfg(test)]
                {
                    rt.triggers.projectile_zone_decodes += 1;
                }
                let entry = match projectile_zone_record_kind(play, r) {
                    Some(record_kind) => {
                        bevy::log::info!("script: {} has a Projectile Zone primitive (XTRI 23)", rt.game.data.name(r));
                        let kind = script_primitive_kind(&rt.game, r).unwrap_or(record_kind);
                        let shape = TriggerShape { pos: pose.0, rot: ref_rotation(pose.1), scale: pose.2, kind };
                        ProjectileZoneEntry::Zone { record_kind, pose, shape }
                    }
                    None => ProjectileZoneEntry::NotZone,
                };
                rt.triggers.projectile_zones.insert(r, entry);
            }
        }
    }
    let Some(player) = player else {
        rt.triggers.scratch = scratch;
        return;
    };
    let mut now = BTreeSet::new();
    if !scratch.shapes.is_empty() {
        // A co-op guest's game: only its own player, in the traps' volumes (above).
        if guest {
            scratch.who.push((FormId::PLAYER_REF, player));
        } else {
            actors_into(rt, phys, player, &mut scratch);
        }
        for &(a, cap) in &scratch.who {
            for &(t, s) in &scratch.shapes {
                if s.touches(&cap) && rt.game.trigger_admits(t, a, rt.triggers.from_model.contains(&t)) && (!rt.game.is_coop_actor(a) || same_space(&rt.game, t, a)) {
                    now.insert((t, a));
                }
            }
        }
        // Loose objects on the traps' plates, and those that placed volumes' blocks name
        // ([`objects_on_traps`]).
        if !guest {
            now.extend(objects.iter().copied().filter(|(t, o)| (rt.triggers.from_model.contains(t) || rt.triggers.named.names.contains_key(t)) && rt.game.present(*o)));
        }
    }
    // The pairs kept while their trigger's cell was out of reach: an NPC's whose cell is
    // loaded again come back now (below: a Leave, then an Enter for one still touching);
    // the player's stay in `before` and are judged as any pair inside (a Leave if not
    // touching, nothing if touching, #10248); the rest still count as inside, so their
    // trigger's cell staying away keeps them.
    let back = returning(&mut rt.triggers.away, |t| trigger_cell_loaded(&rt.game, t));
    let mut before: BTreeSet<(FormId, FormId)> = rt.triggers.inside.union(&rt.triggers.away).copied().collect();
    // [design] Losing permission is not a physical exit. Neither a held
    // overlap nor a Leave may run a script against its new target.
    before.retain(|&(t, a)| {
        if rt.game.is_coop_actor(a) {
            rt.game.trigger_admits(t, a, rt.triggers.from_model.contains(&t))
        } else {
            !rt.triggers.stand_ins.contains(&a) || rt.game.coop_shared_triggers().contains(&t) || rt.game.coop_perk_trigger(t)
        }
    });
    now.extend(kept_by_stand_ins(&rt.game, &before));
    let ch = trigger_changes(&before, &now);
    let g = &mut rt.game;
    let who = |g: &fnv_game::Game, a: FormId| if a == FormId::PLAYER_REF { "player".to_string() } else { g.data.name(a) };
    // Each one back gets its OnTriggerLeave first, run with the package it has now, then
    // OnTriggerEnter with the others entering (in `ch.entered`: it was not in `before`)
    // if it still touches the volume [observed: o46a, a Paladin of Hidden Valley dressed
    // again still standing in the dormitory's box once its sleep package ended while the
    // cell was away; o43g, the original enters again after a load; module notes, "Away"].
    // A trigger disabled or deleted meanwhile is left without one.
    for &(t, a) in &back {
        if !g.present(t) {
            continue;
        }
        #[cfg(test)]
        {
            rt.triggers.left += 1;
        }
        bevy::log::info!("script: {} left trigger {}: its cell is loaded again", who(g, a), g.data.name(t));
        g.ref_event(t, event::ON_TRIGGER_LEAVE, Some(Value::Ref(a.0)), Some(a));
    }
    // The players are one side in a trigger that only sets the world up
    // (`Game::another_player_in`, #6200): it runs for the first one in.
    let mut held = before.clone();
    for &(t, a) in &ch.entered {
        // A departed stand-in still occupied the volume at the start of this frame.
        let again = g.is_coop_player(a)
            && (g.another_player_in(t, a, &held)
                || (before.iter().any(|&(x, old)| x == t && old != a && rt.triggers.stand_ins.contains(&old))
                    && g.coop_shared_triggers().contains(&t)));
        held.insert((t, a));
        if again {
            bevy::log::info!("script: {} entered trigger {} where another player is: not run again", who(g, a), g.data.name(t));
            continue;
        }
        rt.triggers.entered += 1;
        bevy::log::info!("script: {} entered trigger {}", who(g, a), g.data.name(t));
        g.ref_event(t, event::ON_TRIGGER_ENTER, Some(Value::Ref(a.0)), Some(a));
    }
    // Each trigger's OnTrigger is its script's run for this frame, once however many
    // actors are inside (`Game::trigger_frame`: GetSecondsPassed counts from it).
    // Co-op: the player's runs wait while a conversation is open that the world runs on
    // behind (`Game::trigger_waits_for_talk`, #6807).
    // Nor does a trigger run for a player it only keeps (`kept_by_stand_ins`) while its own
    // cell is not loaded.
    let runs = |t: FormId, a: FormId| if a == FormId::PLAYER_REF { !g.trigger_waits_for_talk(t) } else { !g.is_coop_actor(a) || trigger_cell_loaded(g, t) };
    let inside: Vec<(FormId, FormId)> = ch.inside.iter().copied().filter(|&(t, a)| runs(t, a)).collect();
    // One run a frame for the players in a trigger they set off as one side.
    let mut first: Vec<(FormId, FormId)> = Vec::with_capacity(inside.len());
    for (t, a) in inside {
        if !g.is_coop_player(a) || !g.another_player_in(t, a, &first) {
            first.push((t, a));
        }
    }
    let inside = first;
    let running: BTreeSet<FormId> = inside.iter().map(|&(t, _)| t).collect();
    for &t in &running {
        g.trigger_frame(t);
    }
    // The runs for the second and later actors inside one trigger come 0 s after its
    // first (`Game::trigger_again`, issue #2455).
    let mut ran = BTreeSet::new();
    for &(t, a) in &inside {
        if !ran.insert(t) {
            g.trigger_again(t);
        }
        g.ref_event(t, event::ON_TRIGGER, Some(Value::Ref(a.0)), Some(a));
    }
    let mut away = BTreeSet::new();
    // The players whose Leave has run this frame, so that two leaving together leave once.
    let mut went: Vec<(FormId, FormId)> = Vec::new();
    for &(t, a) in &ch.left {
        let loaded = trigger_cell_loaded(g, t);
        let present = g.present(t);
        // Another player's actor goes away as the host's own did before #10248
        // (`as_player`): it leaves with a Leave though the cell unloads behind it.
        let side = g.as_player(a);
        let end = settle(a, side, present, loaded);
        // The player went where the trigger's cell is not loaded: kept inside, settled on
        // coming back (module notes, "The player away", #10248). Before the players'
        // rules below: it has not left, so it takes no other player's Leave.
        if a == FormId::PLAYER_REF && end == Gone::KeepAway {
            if !rt.triggers.away.contains(&(t, a)) {
                bevy::log::info!("script: player kept inside trigger {} while its cell is not loaded", g.data.name(t));
            }
            away.insert((t, a));
            continue;
        }
        // One that left the game inside a trigger the players set off as one side leaves
        // it as the player: its actor is no player's any more.
        let gone = rt.triggers.stand_ins.contains(&a) && !g.is_coop_actor(a) && g.coop_shared_triggers().contains(&t);
        // The last player out leaves such a trigger, not one with another still in it.
        if gone || side == FormId::PLAYER_REF {
            if g.another_player_in(t, a, now.iter().chain(&went)) {
                bevy::log::info!("script: {} left trigger {} as one of several players: not run for it", who(g, a), g.data.name(t));
                continue;
            }
            went.push((t, if gone { FormId::PLAYER_REF } else { a }));
        }
        if gone {
            if present {
                #[cfg(test)]
                {
                    rt.triggers.left += 1;
                }
                bevy::log::info!("script: {a}, a player who left the game, left trigger {}", g.data.name(t));
                g.ref_event(t, event::ON_TRIGGER_LEAVE, Some(Value::Ref(FormId::PLAYER_REF.0)), Some(FormId::PLAYER_REF));
            }
            continue;
        }
        if end == Gone::Leave {
            #[cfg(test)]
            {
                rt.triggers.left += 1;
            }
            bevy::log::info!("script: {} left trigger {}", who(g, a), g.data.name(t));
            g.ref_event(t, event::ON_TRIGGER_LEAVE, Some(Value::Ref(a.0)), Some(a));
        } else if rt.triggers.named.names.get(&t).is_some_and(|n| n.contains(&a)) {
            // An object is not kept: back with the cell it would enter a second time.
            continue;
        } else if end == Gone::KeepAway {
            if !rt.triggers.away.contains(&(t, a)) {
                bevy::log::info!("script: {} kept inside trigger {} while its cell is not loaded", who(g, a), g.data.name(t));
            }
            away.insert((t, a));
        }
    }
    rt.triggers.stand_ins = now.iter().map(|&(_, a)| a).filter(|&a| rt.game.is_coop_actor(a)).collect();
    rt.triggers.inside = now;
    rt.triggers.away = away;
    if std::mem::take(&mut rt.triggers.rewear_pending) {
        let inside: BTreeSet<FormId> = rt.triggers.inside.iter().chain(&rt.triggers.away).map(|&(_, a)| a).collect();
        for (actor, item) in rt.game.rewear_script_stripped(&inside) {
            bevy::log::info!(
                "script: {} wears {} again: a save from before triggers kept who was inside left it taken off (#8724)",
                rt.game.data.name(actor),
                rt.game.data.name(item)
            );
        }
    }
    rt.triggers.scratch = scratch;
}

/// The (trigger, actor) pairs inside, kept with the save (module notes, #7353).
pub const SAVE_HOOK: crate::save::SaveHook = crate::save::SaveHook {
    key: "triggers_inside",
    save: |w| {
        let rt = w.get_resource::<crate::script::ScriptState>()?.rt.as_ref()?;
        Some(occupancy_to_save(&rt.triggers.inside, &rt.triggers.away))
    },
    load: |w, v| {
        let (inside, away) = occupancy_from_save(v);
        if let Some(rt) = w.get_resource_mut::<crate::script::ScriptState>().and_then(|s| s.into_inner().rt.as_mut()) {
            // The away pairs came with #8724: a save without them may hold an actor whose
            // Leave was lost ([`loading`] asked for the repair; a save with them needs none).
            rt.triggers.rewear_pending = away.is_none();
            rt.triggers.inside = inside;
            rt.triggers.away = away.unwrap_or_default();
            bevy::log::info!(
                "script: {} actor(s) inside triggers put back from the save, {} more in triggers of cells not loaded",
                rt.triggers.inside.len(),
                rt.triggers.away.len()
            );
        }
    },
    // Trigger and actor references by FormID: moved to the current load order, a pair
    // with either one's plugin gone dropped.
    remap: Some(|v, r| {
        let pairs = |a: &mut Vec<serde_json::Value>| {
            *a = a
                .iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    let t = r.map(p.first()?.as_u64()? as u32)?;
                    let x = r.map(p.get(1)?.as_u64()? as u32)?;
                    Some(serde_json::json!([t, x]))
                })
                .collect();
        };
        match v {
            serde_json::Value::Array(a) => pairs(a),
            serde_json::Value::Object(o) => {
                for k in ["inside", "away"] {
                    if let Some(a) = o.get_mut(k).and_then(|a| a.as_array_mut()) {
                        pairs(a);
                    }
                }
            }
            _ => {}
        }
    }),
};

/// A save is about to be put back (before its [`SAVE_HOOK`] part, if it has one): nobody
/// is inside or away yet, and a save with no part at all (older than #7353) is repaired
/// as one without the away pairs is ([`Triggers::rewear_pending`]).
pub fn loading(w: &mut bevy::prelude::World) {
    if let Some(rt) = w.get_resource_mut::<crate::script::ScriptState>().and_then(|s| s.into_inner().rt.as_mut()) {
        rt.triggers.inside.clear();
        rt.triggers.away.clear();
        rt.triggers.lying = Lying::default();
        rt.triggers.rewear_pending = true;
    }
}

/// The save's part: `{"inside": [[trigger, actor], …], "away": […]}`. Before #8724 it
/// was the inside pairs alone, as an array, which [`occupancy_from_save`] still reads.
fn occupancy_to_save(inside: &BTreeSet<(FormId, FormId)>, away: &BTreeSet<(FormId, FormId)>) -> serde_json::Value {
    serde_json::json!({ "inside": inside_to_save(inside), "away": inside_to_save(away) })
}

/// The inside pairs of a save's part and its away pairs; `None` for the away pairs of a
/// save made before they were kept (the part is an array).
#[allow(clippy::type_complexity)]
fn occupancy_from_save(v: &serde_json::Value) -> (BTreeSet<(FormId, FormId)>, Option<BTreeSet<(FormId, FormId)>>) {
    let pairs = |v: Option<&serde_json::Value>| -> Option<BTreeSet<(FormId, FormId)>> {
        let p: Vec<[u32; 2]> = serde_json::from_value(v?.clone()).ok()?;
        Some(inside_from_save(&p))
    };
    match v {
        serde_json::Value::Object(o) => (pairs(o.get("inside")).unwrap_or_default(), Some(pairs(o.get("away")).unwrap_or_default())),
        _ => (pairs(Some(v)).unwrap_or_default(), None),
    }
}

fn inside_to_save(inside: &BTreeSet<(FormId, FormId)>) -> Vec<[u32; 2]> {
    inside.iter().map(|&(t, a)| [t.0, a.0]).collect()
}

fn inside_from_save(pairs: &[[u32; 2]]) -> BTreeSet<(FormId, FormId)> {
    pairs.iter().map(|&[t, a]| (FormId(t), FormId(a))).collect()
}

/// Whether trigger `t`'s cell is one of the loaded cells.
fn trigger_cell_loaded(g: &fnv_game::Game, t: FormId) -> bool {
    g.cell_of(t).is_some_and(|c| g.loaded_cells.contains(&c))
}

/// Takes out of `away` the pairs of NPCs whose trigger's cell `loaded` says is back, and
/// returns them: each is left with an OnTriggerLeave and, if still touching, entered
/// again on this frame (module notes, "Away"); the pairs still away stay kept. The
/// player's pairs stay too: they count as inside on this frame, so one touching the
/// volume again gets neither a Leave nor an Enter, and one that is not leaves it with
/// its Leave (module notes, "The player away", #10248).
fn returning(away: &mut BTreeSet<(FormId, FormId)>, loaded: impl Fn(FormId) -> bool) -> Vec<(FormId, FormId)> {
    let back: Vec<_> = away.iter().copied().filter(|&(t, a)| a != FormId::PLAYER_REF && loaded(t)).collect();
    for p in &back {
        away.remove(p);
    }
    back
}

/// How a pair that no longer touches its trigger ends this frame ([`settle`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// It leaves, with the trigger's OnTriggerLeave.
    Leave,
    /// It is kept as inside while the trigger's cell is not loaded ([`Triggers::away`]).
    KeepAway,
    /// It is forgotten without a Leave: the trigger was disabled or deleted.
    Drop,
}

/// How `actor` (`side`: `Game::as_player`'s answer for it), no longer touching a trigger
/// that is `present` and whose cell is `loaded` or not, ends (module notes): without a
/// Leave when the trigger was disabled or deleted; with one when its cell is loaded; kept
/// as inside when it is not, the player included (#10248), except another player's actor
/// in co-op, which goes away as the player did before #10248 and leaves (#2449) [design:
/// the other players were not measured].
fn settle(actor: FormId, side: FormId, present: bool, loaded: bool) -> Gone {
    if !present {
        Gone::Drop
    } else if loaded || (side == FormId::PLAYER_REF && actor != FormId::PLAYER_REF) {
        Gone::Leave
    } else {
        Gone::KeepAway
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #10030: an object that crosses a trap's volume between two frames enters it, one
    /// that was lying there as the trap or the object came does not until it has been out.
    #[test]
    fn objects_lying_on_a_trap_before_do_not_enter_it() {
        let (trap, item, other) = (FormId(0x10), FormId(0x20), FormId(0x21));
        let traps = BTreeSet::from([trap]);
        let none = BTreeSet::new;
        let one = |o| BTreeSet::from([(trap, o)]);
        let mut l = Lying::default();
        assert!(l.entering(&traps, &none(), one(item), none(), |_| false).is_empty(), "on it on the trap's first frame");
        assert!(l.entering(&traps, &none(), one(item), none(), |_| false).is_empty(), "and it stays so");
        assert_eq!(l.entering(&traps, &none(), BTreeSet::from([(trap, item), (trap, other)]), none(), |_| false), [(trap, other)], "another comes onto it");
        assert!(l.entering(&traps, &none(), none(), none(), |_| false).is_empty(), "taken off");
        assert_eq!(l.entering(&traps, &none(), one(item), none(), |_| false), [(trap, item)], "and dropped on it again");
        // The object's body comes a while after the trap's, as the cell loads.
        let mut l = Lying { traps: traps.clone(), ..Default::default() };
        assert!(l.entering(&traps, &none(), one(item), none(), |o| o == item).is_empty());
        // Lifted off and back between two looks, or fallen in from above since it came.
        assert_eq!(l.entering(&traps, &none(), one(item), one(item), |o| o == item), [(trap, item)]);
        // Through it and out again.
        assert_eq!(l.entering(&traps, &none(), none(), one(other), |_| false), [(trap, other)]);
        // In it already when the game was saved: still inside, no Leave.
        let mut l = Lying::default();
        assert_eq!(l.entering(&traps, &one(item), one(item), none(), |_| true), [(trap, item)]);
    }

    /// A co-op guest's game runs no trigger blocks: held while a guest, with
    /// what was inside forgotten, and run again once it is not.
    #[test]
    fn a_guests_triggers_are_held() {
        let mut t = Triggers::default();
        t.inside.insert((FormId(0x0300_326F), FormId::PLAYER_REF));
        assert!(!t.held_for_guest(false, false));
        assert_eq!(t.inside.len(), 1, "solo: as before");
        // Welcomed, not flagged a guest yet: held already.
        assert!(t.held_for_guest(false, true));
        assert!(t.inside.is_empty(), "forgotten: no Leave runs for them");
        t.inside.insert((FormId(0x0200_A7CC), FormId::PLAYER_REF));
        assert!(t.held_for_guest(true, true));
        // Left the host's world: the welcome stays, the flag goes, triggers run again.
        assert!(!t.held_for_guest(false, true));
        assert!(t.inside.is_empty(), "entered afresh after");
    }

    /// #7353: who was inside is put back from a save, so the first frame after a load
    /// enters no one already inside and lets out one that moved off.
    #[test]
    fn occupancy_put_back_from_a_save_enters_no_one_twice() {
        let (field, player, npc) = (FormId(0x0015_A378), FormId::PLAYER_REF, FormId(0x0010_0001));
        let saved = BTreeSet::from([(field, player), (field, npc)]);
        let back = inside_from_save(&inside_to_save(&saved));
        assert_eq!(back, saved);
        let now = BTreeSet::from([(field, player)]);
        let ch = trigger_changes(&back, &now);
        assert!(ch.entered.is_empty(), "no second Enter: {:?}", ch.entered);
        assert_eq!(ch.left, vec![(field, npc)]);
        // Without the save's pairs, the load entered the player again (the bug).
        assert_eq!(trigger_changes(&BTreeSet::new(), &now).entered, vec![(field, player)]);
    }

    /// #10248 (p129a): the player no longer touching a trigger whose cell is not loaded
    /// is kept inside, as an NPC is (#8724); with the cell loaded both leave with a
    /// Leave; a disabled trigger gives none. Another player's actor in co-op still leaves
    /// as its cell unloads behind it (#2449, not measured, left as it was).
    #[test]
    fn who_leaves_who_is_kept_and_who_is_dropped() {
        let (p, npc, guest) = (FormId::PLAYER_REF, FormId(0x0010_0000), FormId(0xFF00_0801));
        // (actor, its side, present, loaded) -> the end.
        let rows = [
            ((p, p, true, true), Gone::Leave),
            ((p, p, true, false), Gone::KeepAway),
            ((p, p, false, true), Gone::Drop),
            ((p, p, false, false), Gone::Drop),
            ((npc, npc, true, true), Gone::Leave),
            ((npc, npc, true, false), Gone::KeepAway),
            ((npc, npc, false, false), Gone::Drop),
            ((guest, p, true, true), Gone::Leave),
            ((guest, p, true, false), Gone::Leave),
            ((guest, p, false, false), Gone::Drop),
        ];
        for ((a, side, present, loaded), end) in rows {
            assert_eq!(settle(a, side, present, loaded), end, "{a} present {present} loaded {loaded}");
        }
    }

    /// #8724, #9127: an NPC inside a trigger whose cell unloads is kept as inside; when
    /// the cell is loaded again every kept one leaves it (its OnTriggerLeave, run with
    /// the package it has by then) and one still touching is entered again after it
    /// (o46a, o43g). Nobody in a trigger that was disabled is kept. (The player is kept
    /// too, but settled otherwise when back: [`returning`] leaves its pairs out, #10248.)
    #[test]
    fn an_npc_in_a_trigger_whose_cell_unloads_leaves_and_reenters_when_the_cell_is_back() {
        let (dorm, gone, stays) = (FormId(0x000E_297E), FormId(0x000E_2975), FormId(0x000E_2979));
        let (elsewhere, far) = (FormId(0x0001_0000), FormId(0x0001_0001));
        let kept_away = |a: FormId, present: bool, loaded: bool| settle(a, a, present, loaded) == Gone::KeepAway;
        assert!(kept_away(gone, true, false));
        assert!(!kept_away(gone, true, true), "its cell loaded: it left, with a Leave");
        assert!(!kept_away(gone, false, false), "a disabled trigger keeps no one");
        // The cell unloads with both inside: nobody touches anything, both are kept.
        let inside = BTreeSet::from([(dorm, gone), (dorm, stays)]);
        let ch = trigger_changes(&inside, &BTreeSet::new());
        let mut away: BTreeSet<_> = ch.left.iter().copied().filter(|&(_, a)| kept_away(a, true, false)).collect();
        assert_eq!(away, inside);
        // Another trigger's cell stays away: its pair is kept as it is.
        away.insert((elsewhere, far));
        // The dormitory's cell is back; one walked out meanwhile, the other still stands in it.
        let back = returning(&mut away, |t| t == dorm);
        assert_eq!(back, vec![(dorm, gone), (dorm, stays)], "both are back: both leave, with their Leave");
        assert_eq!(away, BTreeSet::from([(elsewhere, far)]), "the pair of the cell still away is kept");
        let now = BTreeSet::from([(dorm, stays)]);
        let ch = trigger_changes(&away, &now);
        assert_eq!(ch.entered, vec![(dorm, stays)], "the one still touching is entered again after its Leave");
        assert_eq!(ch.left, vec![(elsewhere, far)], "the one still away is judged as before");
        assert!(kept_away(far, true, false), "and stays kept");
        // The player's pair in a trigger whose cell is back is not one of them.
        let mut away = BTreeSet::from([(dorm, FormId::PLAYER_REF), (dorm, gone)]);
        assert_eq!(returning(&mut away, |t| t == dorm), vec![(dorm, gone)]);
        assert_eq!(away, BTreeSet::from([(dorm, FormId::PLAYER_REF)]), "judged as one inside (#10248)");
        // Until #9127: the pairs counted as inside, so the one still there got neither.
        let ch = trigger_changes(&inside, &now);
        assert!(ch.entered.is_empty());
        assert_eq!(ch.left, vec![(dorm, gone)]);
    }

    /// The save's part holds both sets; the part of a save from before #8724 (the inside
    /// pairs as an array) still reads, with no away pairs: the sign to repair it.
    #[test]
    fn the_saves_part_keeps_the_away_pairs_and_reads_the_old_form() {
        let (dorm, a, b) = (FormId(0x000E_297E), FormId(0x000E_2975), FormId(0x000E_2979));
        let inside = BTreeSet::from([(dorm, a)]);
        let away = BTreeSet::from([(dorm, b)]);
        let v = occupancy_to_save(&inside, &away);
        assert_eq!(occupancy_from_save(&v), (inside.clone(), Some(away)));
        let old = serde_json::json!(inside_to_save(&inside));
        assert_eq!(occupancy_from_save(&old), (inside, None));
        assert_eq!(occupancy_from_save(&serde_json::json!({})), (BTreeSet::new(), Some(BTreeSet::new())));
        // Moved to another load order: both sets' FormIDs go through the remap.
        // Moved to another load order (a plugin now loads first): both sets' FormIDs go
        // through the remap, in the new form and the old.
        let entry = |name: &str| fnv_save::PluginEntry { name: name.into(), size: 0 };
        let order = fnv_save::PluginRemap::new(&[entry("Game.esm")], &[entry("First.esm"), entry("Game.esm")]);
        let up = |f: FormId| FormId(f.0 | 0x0100_0000);
        let remap = SAVE_HOOK.remap.unwrap();
        let mut v = occupancy_to_save(&BTreeSet::from([(dorm, a)]), &BTreeSet::from([(dorm, b)]));
        remap(&mut v, &order);
        assert_eq!(occupancy_from_save(&v), (BTreeSet::from([(up(dorm), up(a))]), Some(BTreeSet::from([(up(dorm), up(b))]))));
        let mut old = serde_json::json!([[dorm.0, a.0]]);
        remap(&mut old, &order);
        assert_eq!(occupancy_from_save(&old), (BTreeSet::from([(up(dorm), up(a))]), None));
    }

    mod projectile_zone_cache_tests {
        use super::*;
        use crate::script::{with_world, ScriptState};
        use crate::sim::SimState;
        use fnv_esm::raw::{write_subrecords, Subrecord};
        use fnv_sim::{SimConfig, World};

        const CELL_A: FormId = FormId(0xA00);
        const CELL_B: FormId = FormId(0xA01);
        /// A second place for the player to go on to while away (#10248).
        const CELL_C: FormId = FormId(0xA02);
        const SCPT_HIT: FormId = FormId(0xA10);
        const SCPT_HIT_WITH: FormId = FormId(0xA11);
        const ACTI_BASE: FormId = FormId(0xA20);
        const NPC_BASE: FormId = FormId(0xA21);
        const CREA_BASE: FormId = FormId(0xA22);
        const ZONE_REF: FormId = FormId(0xA30);
        const OTHER_LAYER_REF: FormId = FormId(0xA31);
        const PLAIN_REFR: FormId = FormId(0xA32);
        const NPC_REF: FormId = FormId(0xA33);
        const CREA_REF: FormId = FormId(0xA34);
        const SCPT_TRIG: FormId = FormId(0xA12);
        const ACTI_TRIG_BASE: FormId = FormId(0xA23);
        /// A plain scripted trigger (OnTriggerEnter, an `XPRM` box of half extents 50,
        /// no `XTRI`) far from the other references, for #7547.
        const TRIG_REF: FormId = FormId(0xA35);
        const TRIG_AT: [f32; 3] = [1000.0, -1000.0, 0.0];
        /// A placed trigger whose OnTriggerEnter block names [`PLAIN_REFR`] (#10116).
        const NAMED_REF: FormId = FormId(0xA37);
        const NAMED_AT: [f32; 3] = [1000.0, 3000.0, 0.0];
        const SCPT_NAMED: FormId = FormId(0xA13);
        const ACTI_NAMED_BASE: FormId = FormId(0xA25);
        const NO_SCRIPT_BASE: FormId = FormId(0xA24);
        /// An NPC without a script, placed in [`CELL_B`], which is not loaded (#9861).
        const NO_SCRIPT_REF: FormId = FormId(0xA36);

        fn sub(sig: &[u8; 4], data: Vec<u8>) -> Subrecord {
            Subrecord { sig: *sig, data, extended: false }
        }
        fn z(s: &str) -> Vec<u8> {
            [s.as_bytes(), &[0]].concat()
        }
        fn record(sig: &[u8; 4], flags: u32, fid: u32, subs: &[Subrecord]) -> Vec<u8> {
            let payload = write_subrecords(subs);
            [&sig[..], &(payload.len() as u32).to_le_bytes(), &flags.to_le_bytes(), &fid.to_le_bytes(), &[0; 4], &15u16.to_le_bytes(), &[0; 2], &payload].concat()
        }
        fn grup(label: [u8; 4], gtype: i32, body: &[u8]) -> Vec<u8> {
            [&b"GRUP"[..], &((24 + body.len()) as u32).to_le_bytes(), &label, &gtype.to_le_bytes(), &[0; 8], body].concat()
        }
        /// A script with one empty `ev` block, for `named` alone when there is one.
        fn scpt_event(id: FormId, edid: &str, ev: u16, named: Option<FormId>) -> Vec<u8> {
            let st = |op: u16, body: &[u8]| [op.to_le_bytes().to_vec(), (body.len() as u16).to_le_bytes().to_vec(), body.to_vec()].concat();
            let end = st(0x11, &[]);
            let mut scda = st(0x1D, &[]);
            // One parameter, the first entry of the reference list.
            let param = named.map_or_else(Vec::new, |_| vec![1, 0, b'r', 1, 0]);
            scda.extend(st(0x10, &[ev.to_le_bytes().to_vec(), (end.len() as u32).to_le_bytes().to_vec(), param].concat()));
            scda.extend(end);
            let mut schr = vec![0u8; 4];
            schr.extend((named.is_some() as u32).to_le_bytes());
            schr.extend((scda.len() as u32).to_le_bytes());
            schr.extend(0u32.to_le_bytes());
            schr.extend(0u16.to_le_bytes());
            schr.extend(1u16.to_le_bytes());
            let mut subs = vec![sub(b"EDID", z(edid)), sub(b"SCHR", schr), sub(b"SCDA", scda)];
            subs.extend(named.map(|r| sub(b"SCRO", r.0.to_le_bytes().to_vec())));
            record(b"SCPT", 0, id.0, &subs)
        }
        fn xprm_box(half: [f32; 3]) -> Subrecord {
            let mut d: Vec<u8> = half.into_iter().flat_map(f32::to_le_bytes).collect();
            d.extend([0.0f32, 1.0, 0.0, 0.35].into_iter().flat_map(f32::to_le_bytes));
            d.extend(1u32.to_le_bytes());
            sub(b"XPRM", d)
        }
        fn placed_rec(sig: &[u8; 4], id: FormId, edid: &str, base: FormId, pos: [f32; 3], half: Option<[f32; 3]>, xtri: Option<u32>) -> Vec<u8> {
            let mut subs = vec![sub(b"EDID", z(edid)), sub(b"NAME", base.0.to_le_bytes().to_vec())];
            if let Some(h) = half {
                subs.push(xprm_box(h));
            }
            if let Some(layer) = xtri {
                subs.push(sub(b"XTRI", layer.to_le_bytes().to_vec()));
            }
            let data: Vec<u8> = pos.into_iter().chain([0.0; 3]).flat_map(f32::to_le_bytes).collect();
            subs.push(sub(b"DATA", data));
            record(sig, 0, id.0, &subs)
        }
        fn cell_entry(id: FormId, edid: &str, refs: &[u8]) -> Vec<u8> {
            let rec = record(b"CELL", 0, id.0, &[sub(b"EDID", z(edid)), sub(b"DATA", vec![1])]);
            if refs.is_empty() {
                return rec;
            }
            let temp = grup(id.0.to_le_bytes(), 9, refs);
            let children = grup(id.0.to_le_bytes(), 6, &temp);
            [rec, children].concat()
        }

        fn build_harness() -> (ScriptState, SimState, PlayWorld, PhysState) {
            let header = record(b"TES4", 1, 0, &[sub(b"HEDR", [1.34f32.to_le_bytes(), 0u32.to_le_bytes(), 0x1000u32.to_le_bytes()].concat())]);
            let player = record(b"NPC_", 0, FormId::PLAYER_BASE.0, &[sub(b"EDID", z("Player")), sub(b"DATA", [100i32.to_le_bytes().to_vec(), vec![5; 7]].concat())]);
            let npc = record(
                b"NPC_",
                0,
                NPC_BASE.0,
                &[sub(b"EDID", z("ScriptedNpc")), sub(b"SCRI", SCPT_HIT.0.to_le_bytes().to_vec()), sub(b"DATA", [100i32.to_le_bytes().to_vec(), vec![5; 7]].concat())],
            );
            let no_script = record(b"NPC_", 0, NO_SCRIPT_BASE.0, &[sub(b"EDID", z("NoScriptNpc")), sub(b"DATA", [100i32.to_le_bytes().to_vec(), vec![5; 7]].concat())]);
            let cell_b_refs = placed_rec(b"ACHR", NO_SCRIPT_REF, "NoScriptRef", NO_SCRIPT_BASE, [0.0; 3], None, None);
            let crea = record(b"CREA", 0, CREA_BASE.0, &[sub(b"EDID", z("ScriptedCrea")), sub(b"SCRI", SCPT_HIT_WITH.0.to_le_bytes().to_vec())]);
            let acti = [
                record(b"ACTI", 0, ACTI_BASE.0, &[sub(b"EDID", z("ScriptedActi")), sub(b"SCRI", SCPT_HIT.0.to_le_bytes().to_vec())]),
                record(b"ACTI", 0, ACTI_TRIG_BASE.0, &[sub(b"EDID", z("TriggerActi")), sub(b"SCRI", SCPT_TRIG.0.to_le_bytes().to_vec())]),
                record(b"ACTI", 0, ACTI_NAMED_BASE.0, &[sub(b"EDID", z("NamedActi")), sub(b"SCRI", SCPT_NAMED.0.to_le_bytes().to_vec())]),
            ]
            .concat();
            let scpts = [
                scpt_event(SCPT_HIT, "HitScript", event::ON_HIT, None),
                scpt_event(SCPT_HIT_WITH, "HitWithScript", event::ON_HIT_WITH, None),
                scpt_event(SCPT_TRIG, "TriggerScript", event::ON_TRIGGER_ENTER, None),
                scpt_event(SCPT_NAMED, "NamedScript", event::ON_TRIGGER_ENTER, Some(PLAIN_REFR)),
            ]
            .concat();
            let cell_a_refs = [
                placed_rec(b"REFR", ZONE_REF, "ZoneRef", ACTI_BASE, [0.0, 200.0, 64.0], Some([50.0, 50.0, 50.0]), Some(23)),
                placed_rec(b"REFR", OTHER_LAYER_REF, "OtherLayerRef", ACTI_BASE, [100.0, 200.0, 64.0], Some([50.0, 50.0, 50.0]), Some(22)),
                placed_rec(b"REFR", PLAIN_REFR, "PlainRefr", ACTI_BASE, [200.0, 200.0, 64.0], None, None),
                placed_rec(b"ACHR", NPC_REF, "NpcRef", NPC_BASE, [300.0, 200.0, 64.0], None, None),
                placed_rec(b"ACRE", CREA_REF, "CreaRef", CREA_BASE, [400.0, 200.0, 64.0], None, None),
                placed_rec(b"REFR", TRIG_REF, "TriggerRef", ACTI_TRIG_BASE, TRIG_AT, Some([50.0, 50.0, 50.0]), None),
                placed_rec(b"REFR", NAMED_REF, "NamedRef", ACTI_NAMED_BASE, NAMED_AT, Some([50.0, 50.0, 50.0]), None),
            ]
            .concat();
            let cells_inner = [cell_entry(CELL_A, "CacheCellA", &cell_a_refs), cell_entry(CELL_B, "CacheCellB", &cell_b_refs), cell_entry(CELL_C, "CacheCellC", &[])].concat();
            let cell_top = grup(*b"CELL", 0, &grup(0i32.to_le_bytes(), 2, &grup(0i32.to_le_bytes(), 3, &cells_inner)));
            let raw = [
                header,
                grup(*b"NPC_", 0, &[player, npc, no_script].concat()),
                grup(*b"CREA", 0, &crea),
                grup(*b"SCPT", 0, &scpts),
                grup(*b"ACTI", 0, &acti),
                cell_top,
            ]
            .concat();
            let plugin = fnv_esm::Plugin::parse(&raw, "ProjZoneCacheTest.esm".into()).unwrap();
            let plugins = Box::leak(vec![plugin].into_boxed_slice());
            let mut state = ScriptState::over_plugins(plugins);
            let (forms, refs) = {
                let game = &state.rt.as_ref().unwrap().game;
                (game.world.forms, game.world.placed)
            };
            let lo = Box::leak(Box::new(fnv_esm::LoadOrder::new(plugins).unwrap()));
            let schema = Box::leak(Box::new(fnv_esm::Schema::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/fnv")).unwrap()));
            let mut sim = SimState { forms, refs, world: World::new(forms, refs, SimConfig::default()) };
            let play = PlayWorld(crate::PlayData {
                lo,
                schema,
                index: Box::leak(Box::default()),
                world: 0,
                interior: Some(CELL_A.0),
                eye: [0.0, 0.0, 64.0],
                heading_deg: 0.0,
                pitch_deg: 0.0,
                auto_walk: 0.0,
                start_at_cell_spot: false,
                packages: false,
            });
            let phys = PhysState::default();
            with_world(state.rt.as_mut().unwrap(), &mut sim, |rt| {
                rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(CELL_A);
                rt.game.player_entered(Some(CELL_A));
            });
            (state, sim, play, phys)
        }

        /// #3662 / PR #4101: moving scripted actors (`ACHR`/`ACRE`) and moving non-layer-23
        /// `REFR`s must not re-decode `XPRM` on pose change.
        #[test]
        fn moving_actors_and_non_layer23_refs_do_not_redecode_projectile_zones() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            // Control: `scripted_by_cell` genuinely includes both actors and non-actor REFRs.
            let cell_scripted = &rt.game.data.scripted_by_cell[&CELL_A];
            assert!(cell_scripted.contains(&NPC_REF), "control: scripted ACHR is in scripted_by_cell");
            assert!(cell_scripted.contains(&CREA_REF), "control: scripted ACRE is in scripted_by_cell");
            assert!(cell_scripted.contains(&OTHER_LAYER_REF));
            assert!(cell_scripted.contains(&PLAIN_REFR));

            with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, None, false, &[]));
            assert_eq!(rt.triggers.projectile_zone_decodes, 3, "only the 3 non-actor REFRs decode XPRM once; ACHR/ACRE are skipped");
            assert!(!rt.triggers.projectile_zones.contains_key(&NPC_REF), "ACHR is skipped");
            assert!(!rt.triggers.projectile_zones.contains_key(&CREA_REF), "ACRE is skipped");
            assert!(matches!(rt.triggers.projectile_zones.get(&OTHER_LAYER_REF), Some(ProjectileZoneEntry::NotZone)));
            assert!(matches!(rt.triggers.projectile_zones.get(&PLAIN_REFR), Some(ProjectileZoneEntry::NotZone)));

            // Move every actor and non-layer-23 REFR across several frames: zero extra decodes.
            for step in 1..=4 {
                let dx = step as f32 * 25.0;
                for (r, base_x) in [(NPC_REF, 300.0), (CREA_REF, 400.0), (OTHER_LAYER_REF, 100.0), (PLAIN_REFR, 200.0)] {
                    let s = sim.world.get(r).unwrap();
                    s.pos = [base_x + dx, 200.0 + dx, 64.0];
                    s.rot = [0.0, 0.0, step as f32 * 0.25];
                }
                with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, None, false, &[]));
            }
            assert_eq!(rt.triggers.projectile_zone_decodes, 3, "pose changes on actors and non-layer-23 REFRs must not re-decode XPRM");
        }

        /// A cell's candidates are listed the first time it is loaded, by their scripts'
        /// blocks (a scripted actor with a hit block is none), and stay listed: back in the
        /// cell, its trigger works on.
        #[test]
        fn a_cells_candidates_are_listed_once_and_serve_its_return() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let go = |rt: &mut Runtime, sim: &mut SimState, cell: FormId| {
                with_world(rt, sim, |rt| {
                    rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(cell);
                    rt.game.player_entered(Some(cell));
                });
            };
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            let in_a = Candidates { triggers: vec![TRIG_REF, NAMED_REF], hits: vec![ZONE_REF, OTHER_LAYER_REF, PLAIN_REFR] };
            assert_eq!(rt.triggers.candidates_by_cell.get(&CELL_A), Some(&in_a));
            assert!(!rt.triggers.candidates_by_cell.contains_key(&CELL_B), "not loaded yet");
            go(rt, &mut sim, CELL_B);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            assert_eq!(rt.triggers.candidates_by_cell.get(&CELL_B), Some(&Candidates { triggers: Vec::new(), hits: Vec::new() }));
            assert_eq!(rt.triggers.candidates_by_cell.get(&CELL_A), Some(&in_a), "kept while its cell is away");
            sim.world.get(TRIG_REF).unwrap().pos = still_player().feet;
            go(rt, &mut sim, CELL_A);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "the player enters the trigger, moved meanwhile");
        }

        /// #9861: an NPC without a script, placed in a cell that is not loaded, enters a
        /// trigger where it stands now, once, and leaves it when it is gone from there.
        #[test]
        fn an_npc_without_a_script_that_came_from_another_cell_enters_a_trigger() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let far = Capsule { feet: [0.0, 5000.0, 0.0], radius: 22.0, height: 128.0 };
            let pair = (TRIG_REF, NO_SCRIPT_REF);
            with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, Some(far), false, &[]));
            assert!(!rt.triggers.inside.contains(&pair), "still in its own cell");
            with_world(rt, &mut sim, |rt| rt.game.set_actor_place(NO_SCRIPT_REF, Some(CELL_A), TRIG_AT, 0.0).unwrap());
            assert!(!rt.game.moved.contains(&NO_SCRIPT_REF), "control: only scripted references are listed as moved");
            let before = rt.triggers.entered;
            for _ in 0..3 {
                with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, Some(far), false, &[]));
                assert!(rt.triggers.inside.contains(&pair));
            }
            assert_eq!(rt.triggers.entered, before + 1, "entered once");
            with_world(rt, &mut sim, |rt| rt.game.set_actor_place(NO_SCRIPT_REF, Some(CELL_B), [0.0; 3], 0.0).unwrap());
            with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, Some(far), false, &[]));
            assert!(!rt.triggers.inside.contains(&pair));
            assert_eq!(rt.triggers.left, 1);
        }

        /// #9861: one already standing in a trigger as its cell loads (a save of the radio
        /// ranger at the gate) enters it on the first frame, once; a disabled one does not,
        /// and an actor both placed in the cell and with a state there is listed once.
        #[test]
        fn an_npc_without_a_script_standing_in_a_trigger_as_its_cell_loads_enters_it() {
            let far = Capsule { feet: [0.0, 5000.0, 0.0], radius: 22.0, height: 128.0 };
            let pair = (TRIG_REF, NO_SCRIPT_REF);
            for disabled in [false, true] {
                let (mut state, mut sim, play, phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                with_world(rt, &mut sim, |rt| {
                    rt.game.set_actor_place(NO_SCRIPT_REF, Some(CELL_A), TRIG_AT, 0.0).unwrap();
                    rt.game.set_actor_place(NPC_REF, Some(CELL_A), TRIG_AT, 0.0).unwrap();
                    if disabled {
                        rt.game.world.set_enabled(NO_SCRIPT_REF, false).unwrap();
                    }
                    let mut scratch = TriggerScratch::default();
                    actors_into(rt, &phys, far, &mut scratch);
                    assert_eq!(scratch.who.iter().filter(|(a, _)| *a == NPC_REF).count(), 1, "placed there and with a state there: once");
                });
                let before = rt.triggers.entered;
                for _ in 0..3 {
                    with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, Some(far), false, &[]));
                    assert_eq!(rt.triggers.inside.contains(&pair), !disabled);
                }
                assert_eq!(rt.triggers.entered, before + if disabled { 1 } else { 2 }, "each present one entered once");
            }
        }

        /// A co-op guest's stand-in counts for a trigger only while living: a downed one
        /// (`extra.dead`) lying inside a perk trigger does not set it off on the host, as
        /// `actors_into` skips any dead actor.
        #[test]
        fn a_downed_coop_stand_in_does_not_set_off_triggers() {
            let (mut state, mut sim, _play, _phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            with_world(rt, &mut sim, |rt| {
                rt.game.coop_actors.insert(NPC_REF, "Guest".into());
                let ids = |rt: &Runtime| {
                    let mut scratch = TriggerScratch::default();
                    coop_players_into(rt, &mut scratch.who);
                    scratch.who.into_iter().map(|(r, _)| r).collect::<Vec<_>>()
                };
                assert_eq!(ids(rt), vec![NPC_REF], "a living stand-in in a loaded cell counts");
                rt.game.extra.entry(NPC_REF).or_default().dead = true;
                assert!(ids(rt).is_empty(), "a downed stand-in does not");
                rt.game.extra.entry(NPC_REF).or_default().dead = false;
                assert_eq!(ids(rt), vec![NPC_REF], "up again: counts again");
            });
        }

        /// A co-op guest's stand-in is admitted to a trigger that only sets the world up,
        /// unless its volume is its model's (a trap), and to nothing else here; the host's
        /// player and the world's actors are admitted everywhere.
        #[test]
        fn a_coop_stand_in_is_admitted_only_where_any_player_may_set_it_off() {
            let (mut state, mut sim, _play, _phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            with_world(rt, &mut sim, |rt| {
                rt.game.coop_actors.insert(NPC_REF, "Guest".into());
                assert!(!rt.game.trigger_admits(PLAIN_REFR, NPC_REF, false), "a script with no trigger block is no trigger to share");
                assert!(rt.game.trigger_admits(TRIG_REF, NPC_REF, false), "an empty trigger block names no story");
                assert!(!rt.game.trigger_admits(TRIG_REF, NPC_REF, true), "a trap's volume is sprung in the guest's own game");
                for a in [FormId::PLAYER_REF, CREA_REF] {
                    assert!(rt.game.trigger_admits(PLAIN_REFR, a, false) && rt.game.trigger_admits(TRIG_REF, a, true), "{a} is admitted as ever");
                }
            });
        }

        /// #3662 / PR #4101: moving a layer-23 Projectile Zone updates its world-space
        /// volume without re-decoding `XPRM`.
        #[test]
        fn moving_layer23_projectile_zone_updates_pose_without_redecoding() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, None, false, &[]));
            assert_eq!(rt.triggers.projectile_zone_decodes, 3);

            let vols = with_world(rt, &mut sim, |rt| projectile_zones(rt));
            assert_eq!(crossed_projectile_zones(&vols, [0.0, 0.0, 64.0], [0.0, 400.0, 64.0]), vec![ZONE_REF]);
            assert!(crossed_projectile_zones(&vols, [600.0, 0.0, 64.0], [600.0, 400.0, 64.0]).is_empty());

            // Move the layer-23 zone to X = 600 and run update again.
            sim.world.get(ZONE_REF).unwrap().pos = [600.0, 200.0, 64.0];
            with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, None, false, &[]));
            assert_eq!(rt.triggers.projectile_zone_decodes, 3, "moving a cached layer-23 zone updates pose in place without re-decoding XPRM");

            let vols = with_world(rt, &mut sim, |rt| projectile_zones(rt));
            assert!(crossed_projectile_zones(&vols, [0.0, 0.0, 64.0], [0.0, 400.0, 64.0]).is_empty(), "old position no longer crossed");
            assert_eq!(crossed_projectile_zones(&vols, [600.0, 0.0, 64.0], [600.0, 400.0, 64.0]), vec![ZONE_REF], "new position is crossed");
        }

        /// #3662 / PR #4101: unloading a cell prunes its `Triggers::projectile_zones`
        /// entries (both `Zone` and `NotZone`), and re-entering re-discovers them cleanly.
        #[test]
        fn unloading_cell_prunes_projectile_zones_cache() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            with_world(rt, &mut sim, |rt| update(rt, &play, &phys, None, None, false, &[]));
            assert_eq!(rt.triggers.projectile_zones.len(), 3, "Zone + 2 NotZone entries cached for loaded CELL_A");

            // Unload CELL_A by moving the player into CELL_B; pruning removes all CELL_A entries.
            with_world(rt, &mut sim, |rt| {
                rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(CELL_B);
                rt.game.player_entered(Some(CELL_B));
                rt.triggers.prune_unloaded_projectile_zones(&rt.game);
            });
            assert!(rt.triggers.projectile_zones.is_empty(), "unloading CELL_A must prune all cached projectile_zones entries");

            // Also verify `update()` prunes if `loaded_cells` changed without a direct prune call.
            with_world(rt, &mut sim, |rt| {
                rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(CELL_A);
                rt.game.player_entered(Some(CELL_A));
                update(rt, &play, &phys, None, None, false, &[]);
            });
            assert_eq!(rt.triggers.projectile_zones.len(), 3, "re-entering CELL_A re-populates cache");

            with_world(rt, &mut sim, |rt| {
                rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(CELL_B);
                rt.game.player_entered(Some(CELL_B));
                update(rt, &play, &phys, None, None, false, &[]);
            });
            assert!(rt.triggers.projectile_zones.is_empty(), "update() prunes unloaded cell entries");
        }

        /// The player standing still, its feet 120 units east of the trigger's centre:
        /// outside its 50-unit box, inside once the box reaches 200 on X.
        fn still_player() -> Capsule {
            Capsule { feet: [TRIG_AT[0] + 120.0, TRIG_AT[1], TRIG_AT[2]], radius: 20.0, height: 128.0 }
        }

        /// One update with the player still: the frame's (entered, left) counts.
        fn frame(rt: &mut Runtime, sim: &mut SimState, play: &PlayWorld, phys: &PhysState) -> (u64, u64) {
            let (e, l) = (rt.triggers.entered, rt.triggers.left);
            with_world(rt, sim, |rt| update(rt, play, phys, None, Some(still_player()), false, &[]));
            (rt.triggers.entered - e, rt.triggers.left - l)
        }

        /// The trigger's script calls `name` (`SetPrimitiveBound X 200`, …) through the
        /// script engine, as a script on it would: the value it returns.
        fn on_trigger(rt: &mut Runtime, sim: &mut SimState, call: &str) -> f64 {
            let ctx = fnv_game::game::RunCtx { self_ref: Some(TRIG_REF), ..Default::default() };
            let v = with_world(rt, sim, |rt| rt.game.run_query(&format!("Begin Function {{ }}\nSetFunctionValue ({call})\nEnd\n"), ctx)).unwrap_or_else(|e| panic!("{call}: {e}"));
            match v {
                fnv_script::vm::XVal::Num(x) => x,
                v => panic!("{call}: {v:?}"),
            }
        }

        fn half_x(rt: &Runtime) -> f32 {
            match rt.triggers.shapes_of(TRIG_REF).expect("the trigger's volumes are built") {
                [TriggerShape { kind: TriggerKind::Box { half_extents }, .. }] => half_extents[0],
                v => panic!("one box expected: {v:?}"),
            }
        }

        /// #10030: a small item thrown through a trap's volume between two frames, so that
        /// neither finds it inside, enters the trap and leaves it a frame later, once; the
        /// same volume as a placed primitive (a story trigger) sees nothing, nor does the trap
        /// see an item whose model is on layer 10, lying in it or thrown through it.
        #[test]
        fn a_fast_item_through_a_traps_volume_enters_and_leaves_it() {
            for (trap, layer) in [(true, 4), (true, 5), (true, 10), (false, 4)] {
                let seen = trap && layer != 10;
                let (mut state, mut sim, play, mut phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "the volumes are built");
                if trap {
                    rt.triggers.from_model.insert(TRIG_REF);
                }
                let mut look = |rt: &mut Runtime, phys: &mut PhysState| {
                    let (e, l) = (rt.triggers.entered, rt.triggers.left);
                    let away = Capsule { feet: [TRIG_AT[0] + 900.0, TRIG_AT[1], TRIG_AT[2]], ..still_player() };
                    with_world(rt, &mut sim, |rt| {
                        let objects = objects_on_traps(&mut rt.triggers, &rt.game, phys);
                        update(rt, &play, phys, None, Some(away), false, &objects);
                    });
                    (rt.triggers.entered - e, rt.triggers.left - l)
                };
                assert_eq!(look(rt, &mut phys), (0, 0));
                let item = fnv_collide::CollisionObject {
                    node: None,
                    node_block: 0,
                    node_transform: fnv_collide::Iso::IDENTITY,
                    body_transform: fnv_collide::Iso::IDENTITY,
                    motion: fnv_collide::Motion::Dynamic,
                    layer,
                    mass: 1.0,
                    friction: 0.5,
                    restitution: 0.0,
                    shape: fnv_collide::Shape::Box { half_extents: [2.0; 3] }.into(),
                    shell: 0.0,
                    material: None,
                    wind: false,
                };
                let at = fnv_phys::RefPose { form_id: PLAIN_REFR.0, position: [TRIG_AT[0] - 70.0, TRIG_AT[1], TRIG_AT[2]], rotation: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], scale: 1.0 };
                phys.world.add_ref(&at, std::slice::from_ref(&item));
                assert_eq!(look(rt, &mut phys), (0, 0), "beside it");
                phys.world.set_ref_velocity_vec(PLAIN_REFR.0, [1500.0, 0.0, 0.0]);
                for _ in 0..6 {
                    phys.world.step();
                }
                assert!(phys.world.ref_center(PLAIN_REFR.0).unwrap()[0] > TRIG_AT[0] + 55.0, "past it on the next frame");
                assert_eq!(look(rt, &mut phys), if seen { (1, 0) } else { (0, 0) }, "trap: {trap}, layer {layer}");
                phys.world.step();
                assert_eq!(look(rt, &mut phys), if seen { (0, 1) } else { (0, 0) });
                phys.world.step();
                assert_eq!(look(rt, &mut phys), (0, 0));
                // Put into the volume, still there at the look.
                phys.world.add_ref(&fnv_phys::RefPose { position: TRIG_AT, ..at }, &[item]);
                phys.world.not_arrived(PLAIN_REFR.0);
                assert_eq!(look(rt, &mut phys), if seen { (1, 0) } else { (0, 0) }, "inside it, trap: {trap}, layer {layer}");
            }
        }

        fn far_item() -> fnv_collide::CollisionObject {
            fnv_collide::CollisionObject {
                node: None,
                node_block: 0,
                node_transform: fnv_collide::Iso::IDENTITY,
                body_transform: fnv_collide::Iso::IDENTITY,
                motion: fnv_collide::Motion::Dynamic,
                layer: 4,
                mass: 1.0,
                friction: 0.5,
                restitution: 0.0,
                shape: fnv_collide::Shape::Box { half_extents: [2.0; 3] }.into(),
                shell: 0.0,
                material: None,
                wind: false,
            }
        }

        /// #10933: a co-op guest's drop on a trap where the host has no collision enters it
        /// once, stays in it when its body comes as the host does, and leaves it when it is
        /// taken away. One beside the trap, a prop of layer 10, and one at the same
        /// coordinates in another interior enter nothing.
        #[test]
        fn a_guests_drop_far_from_the_host_enters_the_trap_it_lies_on() {
            for (off, layer, cell, on) in [(0.0, 4, CELL_A, true), (400.0, 4, CELL_A, false), (0.0, 10, CELL_A, false), (0.0, 4, CELL_B, false)] {
                let (mut state, mut sim, play, mut phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "the volumes are built");
                with_world(rt, &mut sim, |rt| rt.game.set_coop_cells(BTreeSet::from([CELL_B])));
                rt.triggers.from_model.insert(TRIG_REF);
                let mut look = |rt: &mut Runtime, phys: &mut PhysState, at: Option<[f32; 3]>| {
                    let (e, l) = (rt.triggers.entered, rt.triggers.left);
                    let away = Capsule { feet: [TRIG_AT[0] + 900.0, TRIG_AT[1], TRIG_AT[2]], ..still_player() };
                    with_world(rt, &mut sim, |rt| {
                        if let Some(at) = at {
                            let item = rt.game.world.get(PLAIN_REFR).unwrap();
                            (item.pos, item.cell) = (at, Some(cell));
                        }
                        let objects = objects_on_traps(&mut rt.triggers, &rt.game, phys);
                        update(rt, &play, phys, None, Some(away), false, &objects);
                    });
                    (rt.triggers.entered - e, rt.triggers.left - l)
                };
                let at = [TRIG_AT[0] + off, TRIG_AT[1], TRIG_AT[2]];
                assert_eq!(look(rt, &mut phys, Some(at)), (0, 0));
                let item = fnv_collide::CollisionObject { layer, ..far_item() };
                let pose = fnv_phys::RefPose { form_id: PLAIN_REFR.0, position: at, rotation: fnv_collide::Iso::IDENTITY.rotation, scale: 1.0 };
                phys.fell_far.push(crate::phys::FellFar { pose, objects: std::sync::Arc::new(vec![item.clone()]) });
                assert_eq!(look(rt, &mut phys, None), (on as u64, 0), "off {off}, layer {layer}, cell {cell}");
                assert_eq!(look(rt, &mut phys, None), (0, 0), "once");
                if !on {
                    continue;
                }
                // The host comes near: the item gets its body where it lies.
                phys.world.add_ref(&pose, &[item]);
                assert_eq!(look(rt, &mut phys, None), (0, 0), "inside already");
                assert_eq!(look(rt, &mut phys, None), (0, 0));
                assert!(rt.triggers.far.is_empty(), "its body counts now");
                // Gone again as the host leaves, then dropped once more and moved off.
                phys.world.remove_ref(PLAIN_REFR.0);
                assert_eq!(look(rt, &mut phys, None), (0, 1));
                phys.fell_far.push(crate::phys::FellFar { pose, objects: std::sync::Arc::new(vec![far_item()]) });
                assert_eq!(look(rt, &mut phys, None), (1, 0));
                assert_eq!(look(rt, &mut phys, Some([at[0] + 300.0, at[1], at[2]])), (0, 1), "carried off");
            }
        }

        /// The host has the cells round every player loaded: a body in another interior at the
        /// same coordinates is not on this one's trap (#10933).
        #[test]
        fn an_item_in_another_interior_is_not_on_this_ones_trap() {
            let (mut state, mut sim, play, mut phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "the volumes are built");
            with_world(rt, &mut sim, |rt| rt.game.set_coop_cells(BTreeSet::from([CELL_B])));
            rt.triggers.from_model.insert(TRIG_REF);
            let mut look = |rt: &mut Runtime, phys: &mut PhysState, cell: FormId| {
                let (e, l) = (rt.triggers.entered, rt.triggers.left);
                let away = Capsule { feet: [TRIG_AT[0] + 900.0, TRIG_AT[1], TRIG_AT[2]], ..still_player() };
                with_world(rt, &mut sim, |rt| {
                    let item = rt.game.world.get(PLAIN_REFR).unwrap();
                    (item.pos, item.cell) = (TRIG_AT, Some(cell));
                    let objects = objects_on_traps(&mut rt.triggers, &rt.game, phys);
                    update(rt, &play, phys, None, Some(away), false, &objects);
                });
                (rt.triggers.entered - e, rt.triggers.left - l)
            };
            assert_eq!(look(rt, &mut phys, CELL_B), (0, 0));
            let at = fnv_phys::RefPose { form_id: PLAIN_REFR.0, position: TRIG_AT, rotation: fnv_collide::Iso::IDENTITY.rotation, scale: 1.0 };
            phys.world.add_ref(&at, &[far_item()]);
            phys.world.not_arrived(PLAIN_REFR.0);
            assert_eq!(look(rt, &mut phys, CELL_B), (0, 0), "in the other interior");
            assert_eq!(look(rt, &mut phys, CELL_A), (1, 0), "control: in this one it is");
        }

        /// #10116: an object that a placed trigger's block names enters the volume once a
        /// moving body of it is inside, and leaves it. Not while it is held there, nor
        /// another object, nor one that came into the world inside the volume or was let go
        /// again; and the cell going out of reach and coming back enters nothing twice.
        #[test]
        fn an_object_the_triggers_block_names_enters_a_placed_volume() {
            use fnv_collide::{CollisionObject, Iso, Motion, Shape};
            let (mut state, mut sim, play, mut phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let far = Capsule { feet: [0.0, 9000.0, 0.0], ..still_player() };
            let mut look = |rt: &mut Runtime, phys: &mut PhysState, cell: FormId| {
                let (e, l) = (rt.triggers.entered, rt.triggers.left);
                with_world(rt, &mut sim, |rt| {
                    if rt.game.world.get(FormId::PLAYER_REF).unwrap().cell != Some(cell) {
                        rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(cell);
                        rt.game.player_entered(Some(cell));
                    }
                    let objects = objects_on_traps(&mut rt.triggers, &rt.game, phys);
                    update(rt, &play, phys, None, Some(far), false, &objects);
                });
                (rt.triggers.entered - e, rt.triggers.left - l)
            };
            let put = |phys: &mut PhysState, r: FormId, at: [f32; 3], motion: Motion| {
                let item = CollisionObject {
                    node: None,
                    node_block: 0,
                    node_transform: Iso::IDENTITY,
                    body_transform: Iso::IDENTITY,
                    motion,
                    layer: 10,
                    mass: 1.0,
                    friction: 0.5,
                    restitution: 0.0,
                    shape: Shape::Box { half_extents: [2.0; 3] }.into(),
                    shell: 0.0,
                    material: None,
                    wind: false,
                };
                phys.world.remove_ref(r.0);
                phys.world.add_ref(&fnv_phys::RefPose { form_id: r.0, position: at, rotation: Iso::IDENTITY.rotation, scale: 1.0 }, &[item]);
            };
            let out = [NAMED_AT[0] + 200.0, NAMED_AT[1], NAMED_AT[2]];
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "the volumes are built");
            assert_eq!(rt.triggers.named.names, HashMap::from([(NAMED_REF, vec![PLAIN_REFR])]));

            // Hanging in the volume, held; then let go there.
            put(&mut phys, PLAIN_REFR, NAMED_AT, Motion::Keyframed);
            put(&mut phys, OTHER_LAYER_REF, NAMED_AT, Motion::Dynamic);
            for _ in 0..2 {
                assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "held, and an object no block names");
            }
            put(&mut phys, PLAIN_REFR, NAMED_AT, Motion::Dynamic);
            assert_eq!(look(rt, &mut phys, CELL_A), (1, 0), "let go");
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "once");

            // The cell goes out of reach and comes back, the object still in the volume.
            assert_eq!(look(rt, &mut phys, CELL_B), (0, 0));
            assert!(rt.triggers.away.is_empty());
            for _ in 0..2 {
                assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "not entered a second time");
            }
            // Out of it, and in again.
            put(&mut phys, PLAIN_REFR, out, Motion::Dynamic);
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "outside");
            put(&mut phys, PLAIN_REFR, NAMED_AT, Motion::Dynamic);
            assert_eq!(look(rt, &mut phys, CELL_A), (1, 0));
            put(&mut phys, PLAIN_REFR, out, Motion::Dynamic);
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 1), "left with a Leave");

            // Let go again after it had fallen, and made inside the volume.
            phys.let_go_again.insert(PLAIN_REFR.0);
            put(&mut phys, PLAIN_REFR, NAMED_AT, Motion::Dynamic);
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "let go again");
            phys.let_go_again.clear();
            phys.world.remove_ref(PLAIN_REFR.0);
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "gone");
            put(&mut phys, PLAIN_REFR, NAMED_AT, Motion::Dynamic);
            assert_eq!(look(rt, &mut phys, CELL_A), (0, 0), "made in the volume");
        }

        /// #7547: SetPrimitiveBound on a trigger that does not move, with a player who does
        /// not move either, changes the volume the next update tests (the spec note:
        /// "the setter changes a trigger's volume from the next frame",
        /// docs/spec-notes/jip-last-14.md §2): one enter after it grows over the player,
        /// one leave after it shrinks back, none on the frames between.
        #[test]
        fn set_primitive_bound_on_a_still_trigger_enters_and_leaves_without_movement() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            // Warm the cache: the player stands outside the record's box, frame after frame.
            for _ in 0..3 {
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "outside the 50-unit box");
            }
            assert_eq!(rt.game.player.live_capsule, Some([20.0, 128.0]));
            assert!(!rt.triggers.inside.contains(&(TRIG_REF, FormId::PLAYER_REF)));
            assert_eq!(half_x(rt), 50.0, "the cached volume is the record's");
            assert_eq!(on_trigger(rt, &mut sim, "GetPrimitiveBound X"), 50.0, "the getter reads the record's bound");

            // Grow X over the player; nobody moves.
            assert_eq!(on_trigger(rt, &mut sim, "SetPrimitiveBound X 200"), 200.0);
            assert_eq!(on_trigger(rt, &mut sim, "GetPrimitiveBound X"), 200.0, "the getter reads the new bound at once");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "the next update enters the grown volume");
            assert!(rt.triggers.inside.contains(&(TRIG_REF, FormId::PLAYER_REF)));
            assert_eq!(half_x(rt), 200.0, "the cached volume follows the bound");
            // The cached volume is the one a fresh lookup builds.
            let fresh = with_world(rt, &mut sim, |rt| {
                let pose = pose_of(rt, TRIG_REF).unwrap();
                match lookup(&play, rt, TRIG_REF, pose) {
                    Lookup::Shapes(s) => s,
                    Lookup::Model(..) => panic!("a primitive, not a model"),
                }
            });
            assert_eq!(rt.triggers.shapes_of(TRIG_REF).unwrap(), fresh.as_slice(), "cache = fresh lookup");
            for _ in 0..3 {
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "no repeated enter on unchanged frames");
            }

            // Shrink it back; nobody moves.
            assert_eq!(on_trigger(rt, &mut sim, "SetPrimitiveBound X 50"), 50.0);
            assert_eq!(on_trigger(rt, &mut sim, "GetPrimitiveBound X"), 50.0);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1), "the next update leaves the shrunk volume");
            assert!(!rt.triggers.inside.contains(&(TRIG_REF, FormId::PLAYER_REF)));
            assert_eq!(half_x(rt), 50.0);
            for _ in 0..3 {
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "no repeated leave on unchanged frames");
            }
        }

        /// #9127 (o46): an NPC inside the trigger is kept when the trigger's cell unloads
        /// (no Leave, no Enter); when the cell is back it leaves with its Leave, and is
        /// entered again on the same frame when it still stands in the volume, or not
        /// when it was moved out while the cell was away.
        #[test]
        fn a_kept_npc_leaves_and_enters_again_when_the_triggers_cell_is_back() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let go = |rt: &mut Runtime, sim: &mut SimState, cell: FormId| {
                with_world(rt, sim, |rt| {
                    rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(cell);
                    rt.game.player_entered(Some(cell));
                });
            };
            sim.world.get(NPC_REF).unwrap().pos = TRIG_AT;
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "the NPC enters");
            assert!(rt.triggers.inside.contains(&(TRIG_REF, NPC_REF)));
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));

            // The player goes to the other cell: the NPC is kept, no Leave.
            go(rt, &mut sim, CELL_B);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "kept as inside, no Leave");
            assert!(rt.triggers.away.contains(&(TRIG_REF, NPC_REF)));
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "and kept while the cell is away");

            // Back, the NPC still in the box: a Leave, then an Enter, both on this frame.
            go(rt, &mut sim, CELL_A);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 1), "left and entered again");
            assert!(rt.triggers.away.is_empty());
            assert!(rt.triggers.inside.contains(&(TRIG_REF, NPC_REF)));
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "once");

            // Away again; the NPC is moved out meanwhile: back, a Leave and no Enter.
            go(rt, &mut sim, CELL_B);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            sim.world.get(NPC_REF).unwrap().pos = [300.0, 200.0, 64.0];
            go(rt, &mut sim, CELL_A);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1), "left, not entered");
            assert!(rt.triggers.away.is_empty() && !rt.triggers.inside.contains(&(TRIG_REF, NPC_REF)));
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
        }

        /// The player goes to `cell`: its cells load, the others unload.
        fn player_goes(rt: &mut Runtime, sim: &mut SimState, cell: FormId) {
            with_world(rt, sim, |rt| {
                rt.game.world.get(FormId::PLAYER_REF).unwrap().cell = Some(cell);
                rt.game.player_entered(Some(cell));
            });
        }

        /// One update with the player's feet at `feet`: the frame's (entered, left) counts.
        fn frame_at(rt: &mut Runtime, sim: &mut SimState, play: &PlayWorld, phys: &PhysState, feet: [f32; 3]) -> (u64, u64) {
            let (e, l) = (rt.triggers.entered, rt.triggers.left);
            let cap = Capsule { feet, radius: 20.0, height: 128.0 };
            with_world(rt, sim, |rt| update(rt, play, phys, None, Some(cap), false, &[]));
            (rt.triggers.entered - e, rt.triggers.left - l)
        }

        const IN_BOX: [f32; 3] = TRIG_AT;
        /// Beside the trigger's 50-unit box, clear of it (the capsule's radius is 20).
        const BESIDE: [f32; 3] = [TRIG_AT[0] + 120.0, TRIG_AT[1], TRIG_AT[2]];
        const PLAYER_IN: (FormId, FormId) = (TRIG_REF, FormId::PLAYER_REF);

        /// The player enters the box and goes to another cell from inside it: no Leave as
        /// the box's cell unloads, nothing while away, kept as inside.
        fn in_and_away(rt: &mut Runtime, sim: &mut SimState, play: &PlayWorld, phys: &PhysState) {
            assert_eq!(frame_at(rt, sim, play, phys, IN_BOX), (1, 0), "the player enters the box");
            assert_eq!(frame_at(rt, sim, play, phys, IN_BOX), (0, 0));
            player_goes(rt, sim, CELL_B);
            // The player's feet in the other place happen to share the box's coordinates
            // (two interiors): the box is not loaded, so they touch nothing.
            assert_eq!(frame_at(rt, sim, play, phys, IN_BOX), (0, 0), "no Leave as the box's cell unloads (p129a)");
            assert!(rt.triggers.away.contains(&PLAYER_IN) && !rt.triggers.inside.contains(&PLAYER_IN));
            for _ in 0..3 {
                assert_eq!(frame_at(rt, sim, play, phys, [0.0; 3]), (0, 0), "nothing while away (p129a)");
            }
        }

        /// #10248 (p129a, row "back into the box"): back in the box, the player gets
        /// neither a Leave nor a new Enter, and is inside as before.
        #[test]
        fn the_player_back_into_a_box_after_another_cell_gets_neither_leave_nor_enter() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            in_and_away(rt, &mut sim, &play, &phys);
            player_goes(rt, &mut sim, CELL_A);
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, IN_BOX), (0, 0), "no Leave, no Enter on coming back into the box");
            assert!(rt.triggers.inside.contains(&PLAYER_IN) && rt.triggers.away.is_empty());
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, IN_BOX), (0, 0));
            // Inside as before: walking out is one Leave.
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, BESIDE), (0, 1), "walking out afterwards leaves once");
        }

        /// #10248 (p129a, rows "back beside the box", both ways between outdoors and a
        /// house): back beside the box, the player leaves it then, once, with no Enter.
        #[test]
        fn the_player_back_beside_a_box_after_another_cell_leaves_it_then() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            in_and_away(rt, &mut sim, &play, &phys);
            player_goes(rt, &mut sim, CELL_A);
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, BESIDE), (0, 1), "the Leave comes on the first frame back");
            assert!(!rt.triggers.inside.contains(&PLAYER_IN) && rt.triggers.away.is_empty());
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, BESIDE), (0, 0), "once");
        }

        /// #10248 (p129a, row "out of the box, same cell"): leaving the box in its own
        /// cell is a Leave at once, and coming back an Enter at once, as ever.
        #[test]
        fn the_player_out_of_a_box_and_back_in_its_cell_leaves_and_enters_at_once() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, IN_BOX), (1, 0));
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, BESIDE), (0, 1), "a Leave at once");
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, IN_BOX), (1, 0), "an Enter at once");
            assert!(rt.triggers.away.is_empty());
        }

        /// #10248: a second place in between (a house, then another) keeps the player
        /// inside the box all along; the return settles it as from one place.
        #[test]
        fn a_second_place_in_between_keeps_the_player_inside() {
            for back_in in [true, false] {
                let (mut state, mut sim, play, phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                in_and_away(rt, &mut sim, &play, &phys);
                player_goes(rt, &mut sim, CELL_C);
                assert_eq!(frame_at(rt, &mut sim, &play, &phys, [0.0; 3]), (0, 0), "on to a second place: still nothing");
                assert!(rt.triggers.away.contains(&PLAYER_IN));
                player_goes(rt, &mut sim, CELL_A);
                let (feet, ends) = if back_in { (IN_BOX, (0, 0)) } else { (BESIDE, (0, 1)) };
                assert_eq!(frame_at(rt, &mut sim, &play, &phys, feet), ends, "back in the box: {back_in}");
            }
        }

        /// #10248: a save made while away keeps the player inside the box (the away pair
        /// is saved), so the return after the load settles it as without the load; a save
        /// from before #8724 (the inside pairs alone) loads as before: the player, in no
        /// pair, is entered when back in the box.
        #[test]
        fn a_save_made_while_away_keeps_the_player_inside() {
            for back_in in [true, false] {
                let (mut state, mut sim, play, phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                in_and_away(rt, &mut sim, &play, &phys);
                let saved = serde_json::from_str::<serde_json::Value>(&occupancy_to_save(&rt.triggers.inside, &rt.triggers.away).to_string()).unwrap();
                // The load, as `loading` and the save hook put it back.
                rt.triggers.inside.clear();
                rt.triggers.away.clear();
                let (inside, away) = occupancy_from_save(&saved);
                (rt.triggers.inside, rt.triggers.away) = (inside, away.unwrap());
                assert!(rt.triggers.away.contains(&PLAYER_IN), "the away pair came back with the save");
                assert_eq!(frame_at(rt, &mut sim, &play, &phys, [0.0; 3]), (0, 0), "nothing after the load while away");
                player_goes(rt, &mut sim, CELL_A);
                let (feet, ends) = if back_in { (IN_BOX, (0, 0)) } else { (BESIDE, (0, 1)) };
                assert_eq!(frame_at(rt, &mut sim, &play, &phys, feet), ends, "back in the box: {back_in}");
            }
            // An old save, made while away under the old rule: the player had left already.
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            player_goes(rt, &mut sim, CELL_B);
            let (inside, away) = occupancy_from_save(&serde_json::json!([]));
            assert_eq!(away, None, "the old form has no away pairs");
            rt.triggers.inside = inside;
            player_goes(rt, &mut sim, CELL_A);
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, IN_BOX), (1, 0), "back in the box: entered, as before");
        }

        /// #10248: a trigger disabled while the player is away keeps nobody: back in its
        /// place, the player gets no Leave (as for an NPC, #8724).
        #[test]
        fn a_trigger_disabled_while_the_player_is_away_gives_no_leave() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            in_and_away(rt, &mut sim, &play, &phys);
            with_world(rt, &mut sim, |rt| rt.game.world.set_enabled(TRIG_REF, false).unwrap());
            player_goes(rt, &mut sim, CELL_A);
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, BESIDE), (0, 0), "no Leave from a disabled trigger");
            assert!(rt.triggers.away.is_empty() && !rt.triggers.inside.contains(&PLAYER_IN));
        }

        /// #10248 (p129b): touching only a side of the box with the body enters it, and
        /// stepping back is one Leave, the player's centre never in the box. The capsule
        /// (radius 20) against the 50-unit box: its side 15 units into the box, then 5
        /// units clear of it.
        #[test]
        fn touching_a_side_of_a_box_enters_it_and_stepping_back_leaves_it() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let at = |dx: f32| [TRIG_AT[0] + dx, TRIG_AT[1], TRIG_AT[2]];
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, at(80.0)), (0, 0), "clear of the side");
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, at(65.0)), (1, 0), "the body touches the side: an Enter");
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, at(65.0)), (0, 0), "once, nothing more while there");
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, at(75.0)), (0, 1), "a step back: one Leave");
            assert_eq!(frame_at(rt, &mut sim, &play, &phys, at(75.0)), (0, 0));
        }

        /// A guest's stand-in made in the host's world, as the network makes one: a created
        /// reference, in no cell's placed list.
        fn stand_in(rt: &mut Runtime, sim: &mut SimState, at: [f32; 3]) -> FormId {
            with_world(rt, sim, |rt| {
                let r = rt.game.world.place(FormId::PLAYER_BASE, Some(CELL_A), at, [0.0; 3], 1).unwrap();
                rt.game.coop_actors.insert(r, "Guest".into());
                r
            })
        }

        /// #6200: a guest who comes first sets the trigger off; the host who comes after
        /// does not again, and it is left once, by the last one out.
        #[test]
        fn a_guest_first_sets_a_trigger_off_and_the_players_are_one_side_in_it() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "nobody in it");
            let guest = stand_in(rt, &mut sim, TRIG_AT);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "the guest sets it off, the host outside");
            assert!(rt.triggers.inside.contains(&(TRIG_REF, guest)));
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));

            // The box grows over the host's player too: no second run.
            on_trigger(rt, &mut sim, "SetPrimitiveBound X 200");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "the host after the guest: not again");
            assert!(rt.triggers.inside.contains(&(TRIG_REF, FormId::PLAYER_REF)));
            // The guest walks out: the host is still in it. Then the host: left.
            sim.world.get(guest).unwrap().pos = [-9000.0, 0.0, 0.0];
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "one of two out");
            on_trigger(rt, &mut sim, "SetPrimitiveBound X 50");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1), "the last one out");

            // Both in and both out on one frame: once each.
            sim.world.get(guest).unwrap().pos = TRIG_AT;
            on_trigger(rt, &mut sim, "SetPrimitiveBound X 200");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0));
            sim.world.get(TRIG_REF).unwrap().pos = [TRIG_AT[0], TRIG_AT[1] - 5000.0, TRIG_AT[2]];
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1));
        }

        #[test]
        fn a_revoked_overlap_neither_runs_nor_fires_a_leave() {
            for down in [false, true] {
                let (mut state, mut sim, play, phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                let guest = stand_in(rt, &mut sim, TRIG_AT);
                // Model the previous frame's pair after admission has changed.
                rt.triggers.inside.insert((PLAIN_REFR, guest));
                rt.triggers.stand_ins.insert(guest);
                rt.game.extra.entry(guest).or_default().dead = down;
                let expected = if down { (0, 0) } else { (1, 0) };
                assert_eq!(frame(rt, &mut sim, &play, &phys), expected);
                assert!(!rt.triggers.inside.contains(&(PLAIN_REFR, guest)));
            }
        }

        #[test]
        fn a_departure_and_replacement_in_one_frame_keep_the_volume_occupied() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let old = stand_in(rt, &mut sim, TRIG_AT);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0));
            sim.world.set_deleted(old, true).unwrap();
            rt.game.coop_actors.remove(&old);
            let next = stand_in(rt, &mut sim, TRIG_AT);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            sim.world.get(next).unwrap().pos = [-9000.0, 0.0, 0.0];
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1));
            sim.world.get(next).unwrap().pos = TRIG_AT;
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0));
        }

        /// A guest whose game ends while it stands in the trigger leaves it as a player.
        #[test]
        fn a_guest_who_leaves_the_game_leaves_the_trigger_it_stood_in() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let guest = stand_in(rt, &mut sim, TRIG_AT);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0));
            sim.world.set_deleted(guest, true).unwrap();
            rt.game.coop_actors.remove(&guest);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1));
            assert!(rt.triggers.inside.is_empty() && rt.triggers.stand_ins.is_empty());
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "once");
        }

        /// A guest who goes down in the trigger and is revived there never left it: no Leave,
        /// and above all no second Enter, which would bring everything in again. The same for
        /// one whose link is lost for a moment or who is behind a loading screen, whose actor
        /// is disabled meanwhile (nvforever's `stand_in_presence`).
        #[test]
        fn a_guest_down_lost_or_loading_stays_in_the_trigger() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let guest = stand_in(rt, &mut sim, TRIG_AT);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0));

            rt.game.extra.entry(guest).or_default().dead = true;
            for _ in 0..3 {
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "down");
            }
            // The host walks in and out beside it: the guest had set the trigger off, and is in it.
            on_trigger(rt, &mut sim, "SetPrimitiveBound X 200");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "the host after the downed guest: not again");
            on_trigger(rt, &mut sim, "SetPrimitiveBound X 50");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "and it is not left while the guest lies there");
            rt.game.extra.entry(guest).or_default().dead = false;
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "revived where it lay: not entered again");

            sim.world.set_enabled(guest, false).unwrap();
            for _ in 0..3 {
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "lost or loading");
            }
            sim.world.set_enabled(guest, true).unwrap();
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "back where it was: not entered again");

            // Up and out: left, once. Down outside, it enters nothing by being carried in.
            sim.world.get(guest).unwrap().pos = [-9000.0, 0.0, 0.0];
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1));
            rt.game.extra.entry(guest).or_default().dead = true;
            sim.world.get(guest).unwrap().pos = TRIG_AT;
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
        }

        /// A guest who is down or lost and then leaves the game, or whose actor turns up in
        /// another place (a door), has left the trigger.
        #[test]
        fn a_guest_down_or_lost_who_goes_for_good_leaves_the_trigger() {
            for lost in [false, true] {
                let (mut state, mut sim, play, phys) = build_harness();
                let rt = state.rt.as_mut().unwrap();
                let guest = stand_in(rt, &mut sim, TRIG_AT);
                assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0));
                let away = |rt: &mut Runtime, sim: &mut SimState, on: bool| {
                    if lost {
                        sim.world.set_enabled(guest, !on).unwrap();
                    } else {
                        rt.game.extra.entry(guest).or_default().dead = on;
                    }
                };
                away(rt, &mut sim, true);
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
                // Through a door behind the loading screen.
                sim.world.get(guest).unwrap().cell = Some(CELL_B);
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1), "in another place: left");
                sim.world.get(guest).unwrap().cell = Some(CELL_A);
                away(rt, &mut sim, false);
                assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "come back: entered");

                away(rt, &mut sim, true);
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
                sim.world.set_deleted(guest, true).unwrap();
                rt.game.coop_actors.remove(&guest);
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1), "out of the game: left");
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0), "once");
            }
        }

        /// The host has the cells round every player loaded: a guest in another interior at
        /// the same coordinates is not in this one's trigger.
        #[test]
        fn a_guest_in_another_interior_does_not_touch_this_ones_trigger() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            let guest = stand_in(rt, &mut sim, TRIG_AT);
            sim.world.get(guest).unwrap().cell = Some(CELL_B);
            with_world(rt, &mut sim, |rt| rt.game.set_coop_cells(BTreeSet::from([CELL_B])));
            assert!(rt.game.loaded_cells.contains(&CELL_A) && rt.game.loaded_cells.contains(&CELL_B));
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            sim.world.get(guest).unwrap().cell = Some(CELL_A);
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "control: in this one it is");
        }

        /// #7547 control: the same enter and leave when the box keeps its bounds and the
        /// trigger moves over the still player and back (#1091's path).
        #[test]
        fn moving_a_still_sized_trigger_over_the_player_enters_and_leaves() {
            let (mut state, mut sim, play, phys) = build_harness();
            let rt = state.rt.as_mut().unwrap();
            for _ in 0..3 {
                assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            }
            sim.world.get(TRIG_REF).unwrap().pos = [TRIG_AT[0] + 120.0, TRIG_AT[1], TRIG_AT[2]];
            assert_eq!(frame(rt, &mut sim, &play, &phys), (1, 0), "moved over the player: one enter");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            sim.world.get(TRIG_REF).unwrap().pos = TRIG_AT;
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 1), "moved back: one leave");
            assert_eq!(frame(rt, &mut sim, &play, &phys), (0, 0));
            assert_eq!(half_x(rt), 50.0, "the bounds never changed");
        }
    }
}
