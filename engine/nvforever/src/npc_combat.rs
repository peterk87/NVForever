//! Combat AI, step CA1 (docs/design/combat-ai.md): actors in Combat
//! (`fnv_game::awareness`) attack their target with the same rules as the player
//! (`nvf_play::combat`).
//!
//! Each drawn, living actor in Combat with a target:
//! - **What it fights with**: the weapon drawn on it (`HeldWeapon`); a gun (a weapon
//!   that fires a projectile) is a ranged attack, any other weapon a melee one; without
//!   a weapon a creature attacks with its own damage and reach (CREA DATA Damage, RNAM
//!   Attack Reach), an NPC with its fists [design].
//! - **How near it has to be** ([`engage`]), told to the AI that moves actors
//!   (`Awarenesses::engage`, `fnv_ai::alert` closes in): a gun's useful range, a melee
//!   weapon's or creature's reach [design].
//! - **A gun's reach** ([`gun_reach`], docs/design/combat-ai.md §16): its max range
//!   (WEAP DNAM) times its style's Ranged Weapon Max Range Mult, never beyond its
//!   projectile's range (PROJ: a flamer's flame goes 640 units). It does not fire at a
//!   target beyond that ("Actors outside this range will not fire their weapon until
//!   they are within distance of this value to the target" [documented: GECK wiki
//!   Weapons]), nor with an explosive projectile at one within the explosion's radius
//!   [design]; it leaves cover to close in on a target out of reach [design], and stops
//!   short of it at a distance by its weapon's reach (a shotgun or flamer close, a
//!   sniper rifle far, a launcher clear of its own blast).
//! - **When it fires**: only while it detects and sees its target (the latest
//!   detection of the pair: above 0, in sight; one it detected in the last 10 s it also
//!   sees undetected, in plain view: `Game::fighter_sees`, #9213; with a gun, not a player it
//!   has only noticed so far: `Awareness::only_notices`, #10426), after a reaction time from the moment it
//!   first saw it in this fight, with its weapon drawn, and a gun only facing it (within
//!   [`FIRE_FACING`] of straight ahead; owner's playtest list 5 item 33). A gun keeps its own cycle
//!   (`fnv_combat::attack::Cycle`: fire rate, magazine, reload) as the player's does;
//!   a semi-automatic gun's shots are spaced by its attack clip in its own rig once known
//!   (`attack_anims`, the player's rule: `fnv_combat::attack::npc_clip_timing`, #2739),
//!   by 1 ÷ Attack Shots/Sec until then;
//!   an automatic weapon's trigger is held for a burst and let go for a pause
//!   (`fnv_combat::burst`: the V.A.T.S. burst's rounds, a 0.5–1.5 s pause scaled by the
//!   style's semi-automatic delay multipliers; embedded weapons too, issue #1448), and
//!   pulled once a shot for the others [design]. As the trigger is pulled, a gun fires only with a clear line from its
//!   eyes and muzzle to the target's chest, else its head (`combat_tactics`: a wall in
//!   the way), whatever detection says; held, it steps aside or closes in [design].
//!   Test aid `NVF_PLAY_TEST_SEE_THROUGH_WALLS=1`: fighters count their targets as seen
//!   whatever detection says, standing in for detection that says "seen" while a wall
//!   stops the shot (smoke `combat-wall-hold`).
//! - **Reloading**: its gun's magazine (WEAP Clip Size) empties as it fires, and it
//!   reloads as soon as it is empty, whether it can fire then or not, playing its
//!   weapon's reload clips (`attack_anims`, [`Move::Reload`]) for as long as they run in
//!   its rig ([`AttackTimes::reloads`]; the tuning's fallback time until they are
//!   known). A weapon that loads round by round (the .357 revolver, lever-actions;
//!   docs/spec-notes/combat-rules.md §4) loads every round: it pulls no trigger while it
//!   reloads, which would close the weapon after one. The same gun keeps its magazine
//!   on a new target. Rounds come from nowhere: an NPC uses no ammunition from its
//!   inventory [design: owner 2026-10-17, "they dont use ammo"]. Reloading before the
//!   magazine is empty (in cover, out of sight) is not built. A creature's embedded gun
//!   has a magazine, and reloads so, once its rig is known to have the weapon's reload
//!   clip; without one (the sentry bot's folder has none) it fires on without a magazine
//!   (`fnv_combat::body_weapon::has_magazine` [design, #2739]; docs/spec-notes/
//!   combat-rules.md §4.1).
//! - **Where it aims**: from its eyes at the target's chest, the shot drawn from its
//!   weapon's muzzle (the model's `ProjectileNode`, `weapons::Muzzle`) closing onto that
//!   line, as the player's first-person shots (`ActorFire`; owner 2026-10-11: "the shots
//!   were coming from Violet's face, not the gun"). A creature's embedded weapon (a
//!   sentry bot's minigun, an eyebot's laser) shoots from the node of the creature's
//!   skeleton its WEAP `NNAM` names ("Node that the weapon is attached to" [documented:
//!   GECK wiki Weapons, Embedded Weapon]; `ProjectileNode_RGatling`,
//!   `ProjectileNode_HeadLaser`); a node only in a body part's model is not found
//!   [design: the skeleton's nodes are the ones spawned]. Without either, from the eyes. A
//!   creature with no weapon drawn in its hands fights with such an embedded gun when its
//!   skeleton has the gun's node (before 2026-10-24 embedded guns were never fired: the
//!   sentry bot only struck) [design: which of several,
//!   by its target's distance: [`embedded_gun`], #7143].
//!   A round gravity bends (a Securitron's grenade launcher) goes up on the low arc
//!   that lands it on that point ([`gun_shot`]; combat-rules.md "An NPC's lobbed shot").
//!   Inside its spread: the documented actor
//!   spread for its weapon skill and its gait ([`shot_gait`]: walking or running as it
//!   fires widens it, #2125), plus an aim that settles over
//!   [`SETTLE_SECONDS`] of firing at the same target [design].
//! - **Aiming down the sights** (owner's playtest list 2026-10-11: "only if the target
//!   is at a distance; anything less than 20 metres they fire from the hip"): a gun
//!   with sights (WEAP Sight FOV above 0; 0 "essentially disables iron sights"
//!   [documented: GECK wiki Weapons]) is aimed down its sights while the actor fires at
//!   a target more than [`HIP_FIRE_WITHIN`] away (20 m at 70 units per metre,
//!   docs/spec-notes/physics.md §6.3), from the hip nearer ([`aims_down_sights`]).
//!   Aimed, the spread loses the unaimed penalty (fUnaimedSpreadPenalty) [documented:
//!   GECK wiki Gun Spread Formula (New Vegas)], the actor plays its weapon's iron-sights
//!   aim and attack clips (`2hraimis.kf`, `2hrattack3is.kf`, `attack_anims.rs`), and it
//!   walks instead of running (`Awarenesses::aiming`, `fnv_ai::alert`). The record's
//!   Sight Usage ("the percentage of fCombatIronSightsDistance" beyond which an actor
//!   uses its sights [documented: GECK wiki Weapons]) is not used: the owner's 20 m
//!   rule stands in for it, and fCombatIronSightsDistance is neither in FalloutNV.esm
//!   nor on the wiki.
//! - **How it looks** (`attack_anims.rs`): each shot and blow asks for its attack clip
//!   ([`PlayAttack`]); a blow's damage is dealt at its clip's `Hit` key
//!   ([`AttackTimes`]), and lands if the target is still within reach then [design].
//!   Each fighter's pitch to its target ([`Fighters::pitch`]) bends its aim.
//! - **Melee**: it closes in until its body is [`MELEE_STOP_GAP`] from its target's
//!   (the bodies as `nvf_play::blocking` has them: a long creature reaches out in front
//!   of its feet) and its reach keeps it off ([`melee_spacing`]), and strikes while the
//!   gap is within [`MELEE_HIT_GAP`] or the target within its reach and it sees the
//!   target, a blow every [`STRIKE_SECONDS`] (divided by the weapon's attack speed)
//!   [design; owner 2026-10-11: a dog gets into range and bites, it does not push the
//!   player around]. Without bodies to measure, its reach from its feet counts. A
//!   creature keeps its own reach and body from its target's centre instead
//!   ([`creature_spacing`], [`creature_reach`]).
//! - **Creatures' power attacks** (a radscorpion's sting): a creature's blow is a power
//!   attack by its combat style's Power Attack % Chance, with the recoil/stagger and
//!   unconscious bonuses as people's [documented: GECK wiki Combat Style], or
//!   [`FALLBACK_POWER_CHANCE`] where it has no style [design: owner 2026-10-16, random
//!   power attacks where the rule is not found]; a style's 0 % is never (#7371: fire
//!   ants, Protectrons, Mister Gutsies, turrets); which one by the
//!   style's normal and forward shares, evenly where both are 0 [design], among those it
//!   has clips for ([`AttackTimes::powers`]). It lands at its own clip's `Hit` key, deals
//!   the creature's usual damage [design: no power damage rule is sourced] and carries
//!   its attack group to the hit, for an unarmed attack effect that names it
//!   (`nvf_play::combat::hit_effects::applies`). Rolled on their own sequence.
//! - **People's power attacks** (docs/spec-notes/combat-rules.md §10.1): a person's
//!   blow with a melee weapon or its fists is a power attack by its style's Power Attack
//!   % Chance plus the recoil/stagger and unconscious bonuses [documented: GECK wiki
//!   Combat Style]; which one by the style's five shares ("Choose Attack using % Chance")
//!   or by how it moves against its facing ([`local_motion`], [`POWER_MOVE_SPEED`]),
//!   standing with both legs crippled, among the clips its rig has for its weapon
//!   (`AttackTimes::people_powers`): a direction without one is an ordinary blow
//!   ([`pick_people_power`]). It lands at its clip's `Hit` key, its next decision waits
//!   for the clip's end, the blow carries its attack group (the direction's damage bonus
//!   in `nvf_play::combat`, breaking blocks) and the actor tries its PowerAttack line.
//!   Rolled on their own sequence.
//! - **Melee combos** (docs/design/combat-ai.md §15): a blow's clip with an `a:` text
//!   key (`a:L` on the `AttackRight` clips, `a:R` on the `AttackLeft` ones; `fnv_combat::
//!   melee`) times the next melee decision; a blow decided between the key and the
//!   clip's end goes on the combo with the group the key names (right, left, right…,
//!   fists alternating hands), as the player's swings do, cutting the clip short. A blow
//!   decided later, after a hold, a block or a recoil starts again from the weapon's own
//!   attack group. **A creature's** next decision waits for its clip: at the `a:` key,
//!   and without one for both the clip's end and the base [`STRIKE_SECONDS`] pace
//!   [observed: capture run15b_b2, 2026-11-15, radscorpions; #2535]. **A person's** keeps
//!   the base pace (over its attack speed), brought forward to an earlier `a:` key at
//!   the clip's own time, and a power attack's waits for its clip's length [design; owner
//!   request 2026-10-16]: the maintainer's decision of 2026-11-18 on #2971 keeps people
//!   on this until their pace is measured in the original (observer check 244). A
//!   creature's key, combo window and clip end are divided by its blow's attack speed (1
//!   today), in the manner of the guns' `a:` key (#2739) [design, #2535 review].
//! - **The recovery after a run of blows** (docs/design/combat-ai.md §15.1, #6083): after
//!   a blow, or a combo of [`MAX_COMBO_BLOWS`], its next melee decision first waits a
//!   time drawn from its style's Hold Timer, as a hold (with the maneuver decision);
//!   a blow decided in its clip's `a:` window goes on the combo without one [design: a
//!   style whose Attack % reaches 100 otherwise struck every 1.2 s while in reach].
//!
//! - **Swimming** (#7535): a melee fighter whose character swims strikes no blow, power
//!   attacks and lunges included, and blocks none, until it wades or stands again
//!   ([`fnv_combat::swim_melee`]) [observed: captures p55b_swim_*_7535]. It closes in and
//!   stays in the fight. It reads the same swimming as the No Combat in Water hold
//!   (`Motion::swimming`, its physics character's), so a fighter without a character this
//!   frame fights as on land [hypothesis: rare in deep water, as a swimmer keeps its
//!   character while it moves].
//!
//! - **Its combat style** (CSTY, `fnv_game::combat_style`; docs/design/combat-ai.md
//!   §10.4) [documented: GECK wiki Combat Style]: Weapon Restrictions "Melee Only" has
//!   it fight a gun-holder with its fists; the Ranged Weapon Max Range Mult scales the
//!   weapon's max range in the distance it fights from; a semi-automatic gun waits a
//!   random time between the weapon's Semi-Auto Fire Delay Min and Max, times the
//!   style's multipliers, between shots ("semi-auto weapon's fire rate when used by
//!   actors" [documented: GECK wiki Weapons]); in melee each time it may strike it makes
//!   the melee decision (attack chance with the hand-to-hand bonus and the attack skill
//!   modifier, under attack or not), and holds for the Hold Timer when it does not attack.
//! - **Confidence and fleeing** (`fnv_game::combat_group`, docs/design/combat-ai.md
//!   §12.2): each fighter's strength (health, damage per second) goes to the game every
//!   frame; once hurt, every random 0 to fCombatThreatRatioUpdateTime seconds it makes a
//!   flee check (its group's threat ratio, and its personal one when its style says so,
//!   against its confidence and this fight's modifier) and flees when it fails
//!   (`fnv_ai::alert` runs it to a door, cover or away). It does not attack while it
//!   flees. At its flee spot, hurt or with a target it sees within
//!   fCombatFleeBoostConfidenceTargetRadius, its confidence goes up a level and it checks
//!   again: it fights again or flees on; after fCombatFleeWaitTime there it checks again
//!   without a boost [hypothesis: what the wait time is for].
//!   A child (its race's Child flag, `Game::never_fights`) flees at once, unhurt, and
//!   never turns to fight again [owner decision 2026-11-13, #2438], unless a script's
//!   StartCombat set it on the target it fights [owner decision 2026-12-05, #6084].
//! - **Hiding at the flee spot** (docs/design/combat-ai.md §12.2.1): a person that has
//!   reached its flee spot is crouched there by the rules (`Game::sneaks`,
//!   `Game::at_flee_spot`: the crouched set, and the original's cower idle over it,
//!   `idles.rs`) while it waits.
//!   Seen by its enemy there for [`HIDE_SEEN_SECONDS`], it runs on to another spot, at
//!   most [`HIDE_MOVES`] times a flight [design: owner 2026-10-17, "fleeing enemies run
//!   and hide, crouching down when they stop, to hide from their enemies"].
//! - **Tactics** (`combat_tactics`): cover by the style's Take Cover Chance and timers,
//!   flank places for a group's gunmen, no shot while a friend stands in the line of
//!   fire, and a step back from a target nearer than [`tactics::BACK_OFF_WITHIN`]
//!   [design]; a short-reach gun's step back ends short of where it stops closing in
//!   ([`tactics::back_off_band`], #2351); a Foolhardy fighter, a robot or a slow creature
//!   stands and fires at a melee target instead ([`tactics::stands_ground`], #9221).
//! - **Moving while it fights**: it stays facing its target and strafes or backs away
//!   (nvforever `residents`, `Core::aims`), so it fires on the move.
//!
//! - **Attack lines**: each shot or blow it begins tries its Attack line, said at most
//!   once per its attack timer (`fnv_game::combat_lines`, docs/spec-notes/combat-dialogue.md).
//! - **Crouching, blocking, closing in** (people only; docs/design/combat-ai.md §14, the
//!   rules in `combat_stance`): a gunman that sees a far target now and then crouches to
//!   fire (`Awarenesses::crouching`), hides crouched behind low cover, shifts sideways
//!   after a while and stands up for a close-combat enemy coming in or to move; a melee
//!   fighter against a close-combat opponent makes the melee decision block first, also
//!   in reaction to the opponent's blow, and the attacker of a blocked blow recoils;
//!   against a gunman that sees it from afar it bounds from cover to cover, or charges
//!   when there is none, or stays by a gunman of its group until the target comes near.
//!
//! - **The combat style's other fields** (docs/design/combat-ai.md §17): a melee
//!   fighter's hold also makes the maneuver decision, a dodge left, right, back or forward
//!   or an idle (`combat_style::maneuver`); a rushing attack rolled as it closes in makes
//!   its first decision an attack; no pursuit beyond its Combat Radius from where its
//!   fight began or it was last hit; no new target outside its Max Targeting FOV; an
//!   explosive shot held while it would catch itself, a comrade or a bystander (the
//!   Ignore Damaging flags); a run out of a live grenade's blast unless Ignore Threats,
//!   where the navmesh has a way out, and for a few seconds at most ([`EVADE_LONGEST`]).
//!
//! Whom it fights is the detection states' (its combat target). Not built: throwing
//! grenades, ammunition use (module notes: reloading), weapon choice among several.

use fnv_extender::traits::*;
use crate::attack_anims::{AttackTimes, Move, PlayAttack, Power, PowerClip, SwingPick, DEFAULT_HIT};
use crate::combat_stance::{self as stance, Temperament};
use crate::combat_tactics::{self as tactics, Battle, Phase, Tactic};
use crate::nav::NavState;
use fnv_game::combat_group::{Post, PostKind};
use fnv_nav::{NavGraph, Place, Space};
use nvf_play::Location;
use crate::idles::ActorIdle;
use crate::limbs::ActorRig;
use crate::locomotion::{Dying, Flinch, Locomotion};
use crate::ragdoll::Corpse;
use crate::body_weapons::{BodyMelee, BodyWeapon, BodyWeaponsAway};
use fnv_combat::body_weapon;
use crate::weapons::{HeldWeapon, Muzzle, WeaponHold};
use crate::world::bevy_to_game;
use bevy::prelude::*;
use fnv_actor::weapon::Stage;
use fnv_combat::attack::{ClipTiming, Cycle, Event, Input, Phase as GunPhase, Timing};
use fnv_combat::damage::AttackKind;
use fnv_combat::data::WeaponStats;
use fnv_combat::spread::{self, Stance};
use fnv_combat::vec::{self, V3};
use fnv_game::awareness::State;
use fnv_game::combat_style::{melee_attack_chance, melee_block_chance, Opponent};
use fnv_sim::FormId;
use nvf_play::blocking::{ActorBlocks, Block};
use nvf_play::combat::{ActorFire, ActorStrike, BlockedBlow, Combat, CombatStats, Knockback};
use nvf_play::control::PlayerControl;
use nvf_play::phys::PhysState;
use nvf_play::player::{Player, EYE_HEIGHT};
use nvf_play::script::{with_world, ScriptState};
use nvf_play::sim::SimState;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Test aid `NVF_PLAY_TEST_SEE_THROUGH_WALLS=1` (module notes).
fn sees_through_walls() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PLAY_TEST_SEE_THROUGH_WALLS").is_ok_and(|v| v == "1"))
}

/// Seconds between first seeing the target in a fight and the first attack [design].
pub const REACTION_SECONDS: f32 = 0.6;
/// Extra spread when an actor starts firing at a target, degrees, gone after
/// [`SETTLE_SECONDS`] of firing at it [design: the first shots of a burst miss more].
pub const SETTLE_DEGREES: f32 = 4.0;
pub const SETTLE_SECONDS: f32 = 3.0;
/// Seconds between two blows at attack speed 1 [design].
pub const STRIKE_SECONDS: f32 = 1.2;
/// The most blows in one combo: a run this long ends, and the fighter recovers before
/// its next melee decision ([`owes_recovery`], #6083) [design: right, left, right; the
/// original's rule for how long an NPC chains is not documented].
pub const MAX_COMBO_BLOWS: u32 = 3;
/// The hold and the recovery of a fighter without a combat style, seconds [design].
const DEFAULT_HOLD: (f32, f32) = (0.5, 1.5);

/// Seconds a melee hold or recovery lasts: within the combat style's Hold Timer (min,
/// max) at `u` (0..1), at least 0.1 s [documented: GECK wiki Combat Style, Hold Timer;
/// the floor design].
fn hold_seconds(hold: (f32, f32), u: f32) -> f32 {
    (hold.0 + (hold.1 - hold.0).max(0.0) * u).max(0.1)
}

/// Whether the melee decision due now first waits out the fighter's recovery (#6083,
/// docs/design/combat-ai.md §15.1): it has struck since its last hold, block or recoil
/// (`recover`), and its blow does not go on a combo now (its swing's `a:` window is shut,
/// or its run has [`MAX_COMBO_BLOWS`]). The recovery lasts the style's Hold Timer
/// ([`hold_seconds`]) and is a hold: the maneuver decision is made with it, and the
/// attack chance is rolled after it [design: the attack chance alone never stops a style
/// whose roll cannot fail, as CSSupermutantMelee's and CSDeathclaw's].
fn owes_recovery(recover: bool, swing: Option<&NpcSwing>) -> bool {
    recover && !in_combo_window(swing)
}

/// Whether a blow decided now goes on its last swing's combo: the clip's `a:` window is
/// open and the run is shorter than [`MAX_COMBO_BLOWS`]. Such a blow is never a power
/// attack (#6083: a power attack cut in at the key began a new run without a recovery).
fn in_combo_window(swing: Option<&NpcSwing>) -> bool {
    swing.is_some_and(|s| !s.power && s.run < MAX_COMBO_BLOWS && s.next().is_some())
}

/// Seconds of its last swing still to play before its recovery begins (#6083): to the
/// clip's end, and at least to the base pace ([`STRIKE_SECONDS`] over its attack speed),
/// so a run cut off at a creature's early `a:` key does not recover from mid-swing. A
/// swing whose clip is not known (none reported yet, or a power attack's left unused)
/// plays to the base pace only: not to [`NpcSwing::ends_at`]'s fallback of twice it,
/// which would add a base pace of rest no clip asked for (peer review on #7297).
fn swing_rest(swing: Option<&NpcSwing>) -> f32 {
    swing.map_or(0.0, |s| {
        let base = STRIKE_SECONDS / if s.speed > 0.0 { s.speed } else { 1.0 };
        let end = s.clip.map_or(base, |c| c.end_at(s.rate()).max(base));
        (end - s.t).max(0.0)
    })
}
/// A gun's engage distance: its max range (WEAP DNAM) times this, within these bounds;
/// without a max range the upper bound [design].
pub const GUN_RANGE_SHARE: f32 = 0.8;
pub const GUN_ENGAGE_MIN: f32 = 400.0;
pub const GUN_ENGAGE_MAX: f32 = 2500.0;
/// A gun never stops farther than this share of its reach ([`GunReach`]), so the
/// lower bound above and the blast's clearance do not put it out of reach; and it sets
/// off again once its target is beyond this share, while it can still fire, so it walks
/// in aiming instead of standing until the target is out of reach [design].
pub const GUN_REACH_EDGE: f32 = 0.9;
/// A gun with an explosive projectile stands at least this much beyond the explosion's
/// radius from its target, and steps back from a target nearer than that, game units
/// [design; docs/design/combat-ai.md §16].
pub const BLAST_MARGIN: f32 = 64.0;
/// A flame weapon stops at this share of its reach, and nearer than [`GUN_ENGAGE_MIN`]
/// when that is less. In the original a trooper with a flamer (reach 640) closed to
/// 164–320 units of the player [observed 2026-10-18, AI observer campaign gun_reach, one
/// run; the share is fitted to its far end, docs/design/combat-ai.md §16].
pub const FLAME_RANGE_SHARE: f32 = 0.5;
/// An area weapon: one whose explosion's radius is at least this share of its reach (the
/// missile launcher's 1,000 of 1,536; not the Gauss rifle's 40 of 2,000). It stops just
/// clear of its blast instead of at [`GUN_RANGE_SHARE`] of its reach: in the original a
/// missile trooper fought from 450–550 units, inside its blast [observed 2026-10-18, AI
/// observer campaign gun_reach, one run]; the owner wants them clear of it [design].
pub const AREA_BLAST_SHARE: f32 = 0.25;
/// Melee: within this share of the reach the actor stops closing in [design].
pub const MELEE_ENGAGE_SHARE: f32 = 0.8;
/// Melee: the gap between the two bodies it closes to, and the gap within which its
/// blows land and beyond which it closes in again, game units [design].
pub const MELEE_STOP_GAP: f32 = 6.0;
pub const MELEE_HIT_GAP: f32 = 24.0;
/// Melee with bodies to measure: an attacker also keeps its weapon's reach between the
/// two bodies: its blows begin and land within its reach plus the two bodies' radii
/// (centre to centre), and it stops closing [`MELEE_STOP_SHORT`] inside that, never
/// nearer than the gaps above. In the original NCR troopers began their swings,
/// centre to centre, a median 95 units from the player with a knife (Reach 0.5), 120
/// with a sledgehammer (0.75), 150 a super sledge (1.0), 175 a bumper sword (1.2) and
/// 180 a lead pipe (1.25): about 45 + 107 × Reach [observed 2026-11-01, AI observer
/// campaign o14_reach, #1076]; with `fCombatDistance` 107 and two people's radii (22 +
/// 22) this gives 97.5, 124, 151, 172 and 178 [hypothesis: that the 45 is the bodies'
/// radii; docs/spec-notes/combat-rules.md §10]. Before, with half the radii and a
/// reach of 150 × Reach, a lead pipe began at 209.
/// Without bodies to measure, it stops at this share of its reach [design].
pub const MELEE_SPACING_SHARE: f32 = 0.9;
/// How far inside its strike distance a melee attacker stops closing, game units: the
/// original's knife and machete troopers began their swings a median 96 and 95 units
/// from their target and came no nearer than 92 and 91 during them [observed
/// 2026-10-17, AI observer campaign melee_spacing, docs/spec-notes/npc-behaviour-compare.md
/// §3]. With a share of the reach (0.9, before #1334) Violet's dogs began at 115 against
/// the original's 133, with this at 133-134 [observed: smoke combat-dogs, 2026-11-06].
pub const MELEE_STOP_SHORT: f32 = 6.0;
/// Two people's radii summed as `nvf_play::blocking` has them (22 each), for a melee
/// fighter's stop while the bodies are not known yet [design: a plan made then held:
/// Violet, teleported beside the player, stopped at 106 units with a lead pipe].
pub const PEOPLE_RADII: f32 = 44.0;
/// A creature without a reach of its own reaches this far, game units [design].
pub const CREATURE_REACH: f32 = 96.0;
/// A creature's blows reach this much beyond its own Attack Reach (CREA RNAM), before
/// its scale, centre to centre: its spacing is (RNAM + this) × scale ([`creature_spacing`]),
/// for a skeleton without a measured row of its own ([`creature_body_reach`]).
/// In the original the creatures began their swings a median 133 units from their
/// target (Violet's dogs, RNAM 48 × 1.2), 109 (coyotes, 48 × 1.0), 163 (giant mantises,
/// 100 × 1.0) and 84 (a giant rat, 25 × 1.1, 2 swings) [observed 2026-10-17, AI observer
/// campaigns melee_spacing and battles]; (RNAM + 59) × scale gives 128, 107, 159 and 92
/// [hypothesis: fitted to those rows, docs/spec-notes/npc-behaviour-compare.md §3; it
/// stands for the creature's body in front of its centre, which the records do not give
/// (the dogs' and coyotes' Object Bounds are 0), so a creature whose body is far longer
/// or shorter than these is not covered]. Ours, by the weapon rule, began them at 54
/// (the dogs).
pub const CREATURE_BODY_REACH: f32 = 59.0;

/// How far a creature's blows reach beyond its Attack Reach (RNAM), before its scale,
/// centre to centre, by its skeleton's folder: each fitted to the original's median
/// swing start against the standing god-mode player on the airport runway (start ÷
/// scale − RNAM, the creatures' leveled-list forms as `fnvtool esm decode` reads them)
/// [observed 2026-11-01, AI observer campaigns o14_reach and o12_reach, #1076;
/// docs/spec-notes/npc-behaviour-compare.md §3], the deathclaw, mole rat and giant rat to
/// three or more 60 s fights each there [observed 2026-12-28, campaign creature_blows,
/// #10552]; any other skeleton gets
/// [`CREATURE_BODY_REACH`] [hypothesis: that the reach beyond RNAM belongs to the
/// skeleton and grows with the creature's scale, as RNAM's does].
pub fn creature_body_reach(skeleton: Option<&str>) -> f32 {
    skeleton.and_then(measured_body_reach).unwrap_or(CREATURE_BODY_REACH)
}

/// [`creature_body_reach`] of a skeleton with a measured row of its own.
fn measured_body_reach(path: &str) -> Option<f32> {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    let folder = path.rsplit('\\').nth(1).unwrap_or("");
    Some(match folder {
        // Gecko (VCrTier2GeckoMed, RNAM 35 × 0.8): 81.
        "nvgecko" => 66.0,
        // Young cazador (VCrTier3CazadorSmall, 100 × 0.5): 80.
        "nvcazadores" => 60.0,
        // Young night stalker (VCrTier2NightStalkerSmall, 48 × 0.75): 102.
        "nightstalker" => 88.0,
        // Radscorpion (VCrTier2RadscorpionMed, 64 × 0.6): 97-129, the middle 113.
        "radscorpion" => 124.0,
        // Feral ghoul (VCrTier1FeralGhoul1A, 96 × 1.0): 135-140.
        "ghoul" => 42.0,
        // Bighorner bull (VCrTier3BigHornerLarge, 50 × 1.7): 232.
        "nvbighorner" => 86.0,
        // Coyotes (48 × 1.0) 109 (campaign melee_spacing; o12_reach 84-117) and Violet's
        // dogs (48 × 1.2) 133.
        "dog" => 62.0,
        // Deathclaw (VCrTier4DeathClawMed): 284, 109 swings.
        "deathclaw" => 92.0,
        // Mole rat (VCrTier1MoleRatMed): 111.5, 60 swings.
        "molerat" => 86.0,
        // Giant rat (VCrTier1GiantRatMed): 88.5, 62 swings.
        "nvgiantrat" => 55.0,
        _ => return None,
    })
}

/// A creature's reach with its body in, centre to centre ([`creature_spacing`]): (its
/// Attack Reach + [`creature_body_reach`]) × its scale, or [`CREATURE_REACH`] × scale
/// without an Attack Reach.
pub fn creature_reach(rnam: Option<f64>, skeleton: Option<&str>, scale: f32) -> f32 {
    rnam.filter(|r| *r > 0.0).map_or(CREATURE_REACH, |r| r as f32 + creature_body_reach(skeleton)) * scale
}
/// A fighter's hiding place from a target out of its reach (docs/design/combat-ai.md §24,
/// #5260) [design].
#[derive(Debug, Clone, PartialEq)]
pub struct ReachHide {
    /// Where it hides ([`PostKind::Hide`]) or goes with nowhere to hide
    /// ([`PostKind::Withdraw`]); none while it looks for one.
    pub post: Option<Post>,
    /// Its health last frame (hurt there, it moves on).
    pub health: f64,
    /// Whether its target had a line of fire on it at its last look, and for how long
    /// in a row it has had one there, seconds.
    pub seen: bool,
    pub seen_for: f32,
    /// Seconds to its next look ([`tactics::HIDE_LOOK_EVERY`]) and its next search.
    pub look_in: f32,
    pub search_in: f32,
    /// When it last moved on (clock).
    pub moved_at: f32,
    /// Places given up, not taken again (the latest [`REACH_GIVEN_UP`]).
    pub given_up: Vec<V3>,
}

/// Hiding places given up that a fighter keeps away from (§24) [design].
pub const REACH_GIVEN_UP: usize = 8;

/// A gunman whose target is out of its reach hides once it has had no line of fire on it
/// (it does not see it, or a wall stops its shot with no step aside) this long, seconds
/// (§24) [design: a glimpse lost is no reason to run, as [`tactics::HIDE_SEEN_FOR`]].
pub const GUN_BLIND_HIDE: f32 = 1.0;

/// Whether a gunman's weapon reaches its target from where it stands (§24): within its
/// gun's reach ([`GunReach::holds`] not `Far`) and for how long it has had no line of fire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GunShot {
    pub in_range: bool,
    pub blind_for: f32,
}

/// Whether a fighter hides from its target out of its reach (§24, #5260) [design]: one
/// whose chase found it out of reach (`marked`, `fnv_ai::alert`). A melee fighter or a
/// creature always; a gunman (`gun`) only when its weapon cannot reach the target from
/// where it stands: beyond its gun's reach, or with no line of fire on it for
/// [`GUN_BLIND_HIDE`]. A gunman in range with a line of fire stands and shoots (the issue:
/// "gunmen whose weapon cannot reach the player's spot").
pub fn hides_out_of_reach(marked: bool, gun: Option<GunShot>) -> bool {
    marked && gun.is_none_or(|g| !g.in_range || g.blind_for >= GUN_BLIND_HIDE)
}

/// Why a fighter left its hiding place from a target out of its reach (§24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveWhy {
    Hurt,
    Seen,
    NoWay,
}

impl LeaveWhy {
    pub fn text(self) -> &'static str {
        match self {
            LeaveWhy::Hurt => "hurt there",
            LeaveWhy::Seen => "its target has a line of fire on it there",
            LeaveWhy::NoWay => "no way there",
        }
    }
}

impl ReachHide {
    /// Out of reach from now (`clock`), its health `health`: it looks for a place at once.
    pub fn new(health: f64, clock: f32) -> Self {
        Self { post: None, health, seen: false, seen_for: 0.0, look_in: 0.0, search_in: 0.0, moved_at: clock - tactics::HIDE_MOVE_GAP, given_up: Vec::new() }
    }

    /// One frame (`dt` seconds, at `clock`): whether it gives its place up now, and why
    /// (§24) [design]. The AI dropped its post (`posted`, the post the AI holds for it,
    /// is not its own: no way there); or, at most every [`tactics::HIDE_MOVE_GAP`], it was
    /// hurt (`health` lower than last frame), or at its place (`at_spot`) its target has had
    /// a line of fire on it ([`ReachHide::seen`]) for [`tactics::HIDE_SEEN_FOR`]. The place
    /// given up is not taken again. Hurt or seen it looks for another at once; with no way
    /// there, after [`tactics::COVER_RETRY`].
    pub fn leave(&mut self, health: f64, posted: Option<PostKind>, at_spot: bool, clock: f32, dt: f32) -> Option<LeaveWhy> {
        let hurt = health < self.health - 0.5;
        self.health = health;
        self.seen_for = if at_spot && self.seen { self.seen_for + dt } else { 0.0 };
        let p = self.post?;
        let why = if posted != Some(p.kind) {
            LeaveWhy::NoWay
        } else if clock - self.moved_at < tactics::HIDE_MOVE_GAP {
            return None;
        } else if hurt {
            LeaveWhy::Hurt
        } else if self.seen_for >= tactics::HIDE_SEEN_FOR {
            LeaveWhy::Seen
        } else {
            return None;
        };
        self.post = None;
        self.given_up.push(p.at);
        if self.given_up.len() > REACH_GIVEN_UP {
            self.given_up.remove(0);
        }
        // Hurt or seen, it looks for another place at once; with no way there it waits
        // [`tactics::COVER_RETRY`] first, so a fighter whose places the AI keeps finding no
        // way to does not search (cover edges, sight rays, a path) every frame (#8764).
        let search_in = if why == LeaveWhy::NoWay { tactics::COVER_RETRY } else { 0.0 };
        (self.moved_at, self.seen, self.seen_for, self.search_in) = (clock, false, 0.0, search_in);
        Some(why)
    }
}

/// A fleeing person hiding at its flee spot that its enemy has seen this long runs on
/// to another spot, at most [`HIDE_MOVES`] times a flight (§12.2.1) [design].
pub const HIDE_SEEN_SECONDS: f32 = 4.0;
pub const HIDE_MOVES: u8 = 2;
/// The 20 m sights rule (hip fire within, sights beyond) is shared with the player's VATS
/// mode shots in third person: `nvf_play::combat`.
pub use nvf_play::combat::{aims_down_sights, HIP_FIRE_WITHIN};
/// Without a muzzle node, shots leave this far in front of the eyes, game units [design].
pub(crate) const MUZZLE_AHEAD: f32 = 24.0;

/// Where a gunman's shot starts and the way it leaves, before its spread: from the eyes,
/// [`MUZZLE_AHEAD`] along the line to `aim_at`. A shot gravity does not bend goes along
/// that line. One it does, `ballistics` = `(speed, gravity)` in units/s and units/s²
/// (`Combat::projectile_ballistics`: a launcher's grenade, a thrown spear), goes up on the
/// low arc that lands it on `aim_at` under the flight's own constant gravity, or at 45°
/// beyond the arc's reach (`use_weapon::aim_dir`, the scripted weapon use's rule)
/// [design; observed: player report, a Securitron's launcher grenade drops well short
/// in NVForever and lands on its target in the original; hypothesis: the low arc;
/// docs/spec-notes/combat-rules.md "An NPC's lobbed shot"].
/// The muzzle a shot is drawn from does not change it (`fnv_combat::shot::leaving`).
pub(crate) fn gun_shot(eyes: V3, aim_at: V3, ballistics: Option<(f32, f32)>) -> (V3, V3) {
    let to = vec::sub(aim_at, eyes);
    let straight = vec::scale(to, 1.0 / vec::len(to).max(1.0));
    let origin = vec::add(eyes, vec::scale(straight, MUZZLE_AHEAD));
    (origin, crate::use_weapon::aim_dir(origin, aim_at, ballistics, straight))
}

/// The chest as a fraction of the eye height (as `detection.rs` aims its sight).
pub(crate) const CHEST: f32 = 0.75;
/// A gunman fires only while its target is within this angle of straight ahead,
/// radians (3°) [design: owner's playtest list 5 item 33, "NPCs must face their target
/// before shooting"; the original's Fiends fired only once turned within about 1.5° of
/// their target, 0.2 s after a 180° turn ended (observed 2026-10-25, observer campaign
/// fiend_facing); 30° before let ours fire while turning].
pub const FIRE_FACING: f32 = 3.0 * std::f32::consts::PI / 180.0;

/// How far off its heading a gunman may have its target and fire (radians): its weapon's
/// Aim Arc (WEAP DNAM, degrees) when above 0, else [`FIRE_FACING`]
/// (docs/spec-notes/weapon-data-fields.md §4) [hypothesis: 0 is no arc of its own].
pub fn fire_facing(aim_arc: f32) -> f32 {
    if aim_arc > 0.0 {
        aim_arc.to_radians()
    } else {
        FIRE_FACING
    }
}

/// How far (radians, 0 to π) the target at `to` lies off the heading of the actor whose
/// root is at `global`, standing at `feet` (game space).
pub(crate) fn facing_off(global: &GlobalTransform, feet: V3, to: V3) -> f32 {
    let ahead = bevy_to_game(global.transform_point(Vec3::Y)) - bevy_to_game(global.translation());
    let want = Vec2::new(to[0] - feet[0], to[1] - feet[1]);
    let have = ahead.truncate();
    if want.length() < 1.0 || have.length() < 1e-6 {
        return 0.0;
    }
    have.angle_to(want).abs()
}

/// The way an actor whose root is `global` faces, horizontal, game space.
fn heading(global: &GlobalTransform) -> [f32; 2] {
    let ahead = bevy_to_game(global.transform_point(Vec3::Y)) - bevy_to_game(global.translation());
    [ahead.x, ahead.y]
}

fn flat(a: V3, b: V3) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

pub struct NpcCombatPlugin;

impl Plugin for NpcCombatPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Fighters>()
            .add_systems(Update, fight.after(nvf_play::PlaySet::Scripts).run_if(resource_exists::<Combat>))
            .add_systems(Last, report);
    }
}

/// How an actor attacks.
#[derive(Debug, Clone, PartialEq)]
enum Arm {
    Gun(FormId),
    Melee(Option<FormId>),
    /// A creature's own attack: damage and reach.
    Creature(f32, f32),
}

/// Ranged tactics do not imply firearm execution. A held grenade owns no magazine,
/// reload or queued gun shot, including while its dedicated controller waits [design].
enum RangedAttack {
    Firearm { cycle: Cycle, reload_timed: bool },
    Grenade,
}

impl RangedAttack {
    /// Keep a firearm's cycle on a new target, but never carry it into grenade
    /// execution (a queued WindUp can fire even with the trigger released).
    fn for_weapon(ws: &WeaponStats, kept: Option<Self>, make_cycle: impl FnOnce() -> Cycle) -> Self {
        if ws.anim_type.as_deref() == Some(crate::npc_grenades::GRENADE_ANIM) {
            Self::Grenade
        } else if let Some(gun @ Self::Firearm { .. }) = kept {
            gun
        } else {
            Self::Firearm { cycle: make_cycle(), reload_timed: false }
        }
    }

    fn reloading(&self) -> bool {
        matches!(self, Self::Firearm { cycle, .. } if cycle.reloading())
    }

    fn firearm_mut(&mut self) -> Option<(&mut Cycle, &mut bool)> {
        match self {
            Self::Firearm { cycle, reload_timed } => Some((cycle, reload_timed)),
            Self::Grenade => None,
        }
    }
}

/// One actor in a fight.
struct Fighter {
    target: FormId,
    arm: Arm,
    /// Seconds since it first saw its target in this fight; seconds it has fired at it.
    seen_for: f32,
    firing_for: f32,
    ranged: Option<RangedAttack>,
    /// Seconds to its next blow.
    strike_in: f32,
    /// That it holds its blows while it swims was logged (`fnv_combat::swim_melee`).
    swim_noted: bool,
    /// The trigger was pulled last frame (a semi-automatic weapon is let go between
    /// shots).
    pulled: bool,
    /// Blows on their way: seconds until each lands, and the blow.
    blows: Vec<(f32, ActorStrike)>,
    /// Aiming down its sights now; how it last fired while ready (down the sights or
    /// from the hip), for the log: it may lower its sights while not ready (going to
    /// cover) and come back ready near enough to fire from the hip.
    sights: bool,
    ready_sights: Option<bool>,
    /// Seconds before a semi-automatic gun may be fired again (its combat style's
    /// firing delay).
    pull_in: f32,
    /// An automatic gun's burst under way and the pause after it (`fnv_combat::burst`).
    burst: fnv_combat::burst::Burst,
    /// This fight's confidence modifier; seconds to the next flee check.
    confidence_mod: f64,
    flee_check_in: f32,
    /// Cover, flank, line of fire (`combat_tactics`).
    tactic: Tactic,
    /// The start (`Flinch::at`, as bits) of the last hit reaction counted as holding it
    /// back.
    stagger_seen: Option<u32>,
    /// The serial of the last "No attacking" idle counted as holding it back.
    idle_hold_seen: Option<u32>,
    /// Its temperaments (docs/design/combat-ai.md §14.1), kept across targets.
    temper: Temperament,
    /// Crouched to fire since (clock); seconds stood still; its feet last frame; seconds
    /// to its next stance decision; seconds since it last saw its target (§14.2).
    crouched_since: Option<f32>,
    still_for: f32,
    last_feet: Option<V3>,
    stance_in: f32,
    unseen_for: f32,
    /// Blocking until (clock), raised against a blow (§14.3).
    block: Option<(f32, bool)>,
    /// A reaction to its opponent's blow: due at (clock), and when the blow lands.
    react: Option<(f32, f32)>,
    /// Its opponent's blows seen begun; its own blows begun.
    seen_opp_blows: u32,
    /// Kept while the shooter had its actor ([`hold_for_use`]): the opponent's blows begun
    /// meanwhile went unseen, so on its first frame back [`Fighter::seen_opp_blows`] is
    /// brought up to date without a reaction to blows already over (#2145 review).
    opp_blows_unseen: bool,
    blows_begun: u32,
    /// It cannot strike until then (clock): its blow was blocked.
    recoil_until: f32,
    /// Closing in on a gunman (§14.4).
    approach: Approach,
    /// Hiding crouched at its flee spot (§12.2.1); seconds seen there by its enemy; the
    /// times it ran on, seen, since it began to flee.
    hiding: bool,
    hide_seen: f32,
    hide_moves: u8,
    /// Hiding from a target out of its reach (docs/design/combat-ai.md §24, #5260).
    reach_hide: Option<ReachHide>,
    /// How long a gunman has had no line of fire on its target, seconds ([`GunShot`]).
    gun_blind_for: f32,
    /// How long a melee fighter near its target has decided nothing, seconds
    /// ([`stall_due`], #9837).
    no_blow_for: f32,
    /// Its last melee blow's swing, for a combo (module notes).
    swing: Option<NpcSwing>,
    /// It has struck since its last hold, block or recoil: its next melee decision that
    /// does not go on a combo first waits out its recovery ([`owes_recovery`], #6083).
    recover: bool,
    /// When (clock) its last melee blow began, for the pace summary.
    last_blow_at: Option<f32>,
    /// Its feet last frame and its horizontal velocity (units/s, game space), for a power
    /// attack chosen by movement (docs/spec-notes/combat-rules.md §10.1).
    walk_feet: Option<V3>,
    velocity: [f32; 2],
    /// Why its gun held fire by its reach last frame (§16), for the log.
    range_held: Option<RangeHold>,
    /// Its gun waits for the first detection of a player it has only noticed, as last logged.
    gun_waits: bool,
    /// It has fired at its target in this fight (the first shot's distance is logged).
    opened_fire: bool,
    /// The maneuver decision's idle or dodge runs until then (clock); the dodge's post,
    /// and whether it was handed to the AI (§17.1).
    maneuver_until: f32,
    dodge: Option<Post>,
    /// A rush rolled for this approach: `Some(true)` rushing (§17.2).
    rush: Option<bool>,
    /// A creature's attack on the run rolled for this approach ([`lunge_band`]): rolled
    /// once as its target comes within the band, again after it has left it or
    /// [`RUN_ATTACK_AGAIN`] after the roll (`lunge_at`, clock).
    lunge_rolled: bool,
    lunge_at: f32,
    /// A creature's way up to its target, until its first blow there ([`RunUp`]).
    run_up: RunUp,
    /// Where its target's feet were last frame and how the target moves on the ground,
    /// units/s, for how fast it gains on it ([`closing_speed`]).
    target_feet: Option<(FormId, V3)>,
    target_velocity: [f32; 2],
    /// The same without a blow's push ([`Push`]): how it moves of itself.
    target_walk: [f32; 2],
    /// The push its target still takes from a blow.
    push: Option<Push>,
    /// When (clock) a creature's target last backed away from it ([`chase`]), and its step
    /// back to its usual distance once the target has stopped, until when ([`step_back`]).
    chased: Option<f32>,
    step_back: Option<(Post, f32)>,
    /// Where its fight began or it was last hit, and its health then; beyond its Combat
    /// Radius now (§17.4).
    anchor: V3,
    anchor_health: f64,
    leashed: bool,
    /// Its run from a live grenade (§17.7).
    evade: Evade,
    /// Whom its explosive shot would catch, last frame (§17.6).
    blast_held: Option<u32>,
    /// A dodge or a grenade run was handed to the AI last frame.
    urgent_posted: Option<PostKind>,
    /// Clock time when this fighter's target first became absent (e.g. stepped through a
    /// load door) or briefly Lost, so the fighter keeps its combat plan across brief
    /// transitions ([`TARGET_ABSENT_GRACE`], #3224).
    target_absent_since: Option<f32>,
}

/// A fighter's runs from live grenades (docs/design/combat-ai.md §17.7), kept across
/// targets. However the grenades come, a run lasts [`EVADE_LONGEST`] seconds at most, and
/// after every run it fights for [`EVADE_REST`] before the next (#9460).
#[derive(Debug, Clone, Copy, Default)]
struct Evade {
    /// The grenade it last looked for a way out of, and where it runs to: `None` with no
    /// way out, or once its run has ended.
    from: Option<(u64, Option<Post>)>,
    /// Seconds this run has lasted, from one grenade or from several in a row.
    ran_for: f32,
    /// It runs from no grenade until (clock).
    rest_until: f32,
    /// It looks no sooner than this (clock) for another way out of the same blast.
    look_at: f32,
}

/// What [`Evade::look`] found.
#[derive(Debug, Clone, Copy, PartialEq)]
enum EvadeStep {
    /// Nothing new.
    Same,
    /// A run begins.
    Runs,
    /// No way out of the blast: it fights on.
    Cornered,
    /// It has run long enough: it fights on, and runs from no grenade for a while.
    Enough,
}

impl Evade {
    /// Where it runs to now.
    fn post(&self) -> Option<Post> {
        self.from.and_then(|e| e.1)
    }

    /// The run it is on, if any, ends (the AI gave it up, say): it fights on.
    fn stop(&mut self, clock: f32) {
        if let Some((_, post @ Some(_))) = self.from.as_mut() {
            *post = None;
            self.ran_for = 0.0;
            self.rest_until = clock + EVADE_REST;
        }
    }

    /// One frame. `grenade`: the nearest live one that threatens it (its id, where, its
    /// blast's radius); `way_out`: where it can run to from it ([`evade_point`]), asked once
    /// a grenade, and again when the grenade has rolled so near the place it runs to that
    /// the place is in the blast.
    fn look(&mut self, clock: f32, dt: f32, grenade: Option<(u64, V3, f32)>, way_out: impl FnOnce() -> Option<V3>) -> EvadeStep {
        if self.post().is_some() {
            self.ran_for += dt;
        }
        let Some((id, at, radius)) = grenade else {
            self.stop(clock);
            self.from = None;
            return EvadeStep::Same;
        };
        if self.ran_for >= EVADE_LONGEST {
            self.stop(clock);
            self.from = Some((id, None));
            return EvadeStep::Enough;
        }
        let same = self.from.is_some_and(|e| e.0 == id);
        if same && !self.post().is_some_and(|p| flat(p.at, at) <= radius && clock >= self.look_at) {
            return EvadeStep::Same;
        }
        if clock < self.rest_until {
            // Not looked at: once it has rested it may still run from this one.
            self.from = None;
            return EvadeStep::Same;
        }
        let post = way_out().map(|at| Post { at, kind: PostKind::Evade, run: true });
        if post.is_none() {
            self.stop(clock);
        }
        self.from = Some((id, post));
        self.look_at = clock + EVADE_LOOK;
        match post {
            None => EvadeStep::Cornered,
            Some(_) if same => EvadeStep::Same,
            Some(_) => EvadeStep::Runs,
        }
    }
}

/// A fighter's last melee blow (module notes).
#[derive(Debug, Clone, Copy, Default)]
struct NpcSwing {
    /// Seconds since it began.
    t: f32,
    /// Its clip's timing, once `attack_anims` started it.
    clip: Option<crate::attack_anims::SwingClip>,
    /// Blows in this combo so far, this one included.
    run: u32,
    /// Powers publish timing but do not continue combos [design: existing combo rule].
    power: bool,
    /// The blow's attack speed (Attack Mult × the teammate rate; 1 for a creature): a
    /// creature's clip key and end are divided by it (`attack_anims::SwingClip::ready_in`,
    /// #2535 review); a person's clip keeps its own times.
    speed: f32,
    /// A creature's blow (`Arm::Creature`): the next decision waits for its clip's `a:`
    /// key or end. A person's keeps the base timing (module notes; the maintainer's
    /// decision of 2026-11-18 on #2971).
    creature: bool,
}

impl NpcSwing {
    /// The next decision's wait once the clip is known: a creature's waits for the clip
    /// (`SwingClip::ready_in`, shared with scripted melee); a person's is the base wait,
    /// brought forward by an earlier `a:` key (`SwingClip::person_ready_in`).
    fn ready_in(&self, base_left: f32) -> f32 {
        match self.clip {
            Some(c) if self.creature => c.ready_in(self.t, base_left, self.speed),
            Some(c) => c.person_ready_in(self.t, base_left),
            None => base_left,
        }
    }

    /// The clock its clip's times are divided by: the attack speed for a creature, 1 (the
    /// clip's own times) for a person.
    fn rate(&self) -> f32 {
        if self.creature { self.speed } else { 1.0 }
    }

    /// Whether the clip published for this blow is taken: always for a creature; for a
    /// person not a power attack's (its wait is its clip's length, set at the blow, and it
    /// lands at its power clip's `Hit` key).
    fn takes_clip(&self) -> bool {
        self.creature || !self.power
    }

    /// What a blow begun now goes on with: the group its `a:` key named, between that key
    /// and the clip's end, both at the blow's rate (`SwingClip::next_at`).
    fn next(&self) -> Option<fnv_combat::melee::NextAttack> {
        if self.power {
            return None;
        }
        self.clip?.next_at(self.t, self.rate())
    }

    /// Seconds into the swing after which it is over: its clip's end at its rate, or
    /// twice the base pace before its clip is known.
    fn ends_at(&self) -> f32 {
        self.clip.map_or(STRIKE_SECONDS * 2.0, |c| c.end_at(self.rate()))
    }
}

/// A melee fighter closing in (docs/design/combat-ai.md §14.4).
#[derive(Debug, Clone, Default)]
struct Approach {
    guard: Option<Guarding>,
    /// A guard ended in this fight (it does not guard again).
    guarded: bool,
    bound: Option<Bound>,
    /// Seconds to its next look for a bound.
    bound_in: f32,
    /// Charging in the open (logged once per run).
    charging: bool,
    /// The post it was given last frame.
    posted: Option<PostKind>,
}

#[derive(Debug, Clone, Copy)]
struct Guarding {
    friend: u32,
    since: f32,
    patience: f32,
    turn: f32,
    at: V3,
}

#[derive(Debug, Clone, Copy)]
struct Bound {
    at: V3,
    arrived: Option<f32>,
    pause: f32,
}

impl Approach {
    /// The post it was given last frame is gone: the AI dropped it (no way there, or its
    /// walk there ended away from it, §12.1). That ends what it was for.
    fn post_dropped(&mut self) {
        match self.posted {
            Some(PostKind::Guard) => {
                self.guard = None;
                self.guarded = true;
            }
            Some(_) => {
                self.bound = None;
                self.bound_in = stance::BOUND_RETRY;
            }
            None => {}
        }
    }
}

/// A fighter's pose this frame, for `attack_anims`.
#[derive(Debug, Clone, Copy, Default)]
struct Pose {
    /// Its pitch to its target (radians, negative looks down).
    pitch: f32,
    weapon: Option<FormId>,
    sights: bool,
    crouched: bool,
    blocking: bool,
    /// The flat distance from its feet to its target's, units.
    distance: f32,
    /// A melee fighter's: where its walk stops short of its target (feet to feet,
    /// units).
    stop: Option<f32>,
    /// A melee fighter's: feet to feet when its body touches its target's, or a long
    /// creature's drawn one does ([`lunge_end`]) (units); a lunge carries it no nearer
    /// ([`Fighters::lunge_room`]).
    contact: Option<f32>,
}

#[derive(Resource, Default)]
pub struct Fighters {
    fighters: HashMap<u32, Fighter>,
    /// Creatures taking turns with their body guns (`body_weapons`, `body_weapon::
    /// takes_turns`): each gun has a magazine, and one spent goes in `spent` for
    /// `body_weapons` to hand the turn on (#2739).
    turns: HashSet<u32>,
    spent: HashSet<u32>,
    /// Creatures that can use their own attack beside their body guns (`body_weapons`):
    /// one that goes for it first closes in on its target with a gun up ([`fire_closing_in`]).
    own_attack: HashSet<u32>,
    /// Within what distance each creature with such an attack strikes with it
    /// ([`creature_spacing`]'s), centre to centre, for `body_weapons`' choice.
    own_strike: HashMap<u32, f32>,
    /// When (clock) a creature of `melee_first` last fired its body gun in this fight, for
    /// `body_weapons`' change to its own attack (#9851).
    melee_first_shot: HashMap<u32, f32>,
    /// Creatures that go for their own attack first, by `body_weapons`' rule (#9836, #9851),
    /// and the body gun each may take up at a target out of its reach.
    melee_first: HashMap<u32, FormId>,
    /// When each gunman may next throw a grenade, and at whom that wait was rolled
    /// (`npc_grenades`): kept over a change of fighter, rolled again for a new target.
    grenade_at: HashMap<u32, (FormId, f32)>,
    /// The grenade rolls' own sequence, as `stance_rng`.
    grenade_rng: u64,
    /// Each fighter's pose this frame.
    poses: HashMap<u32, Pose>,
    /// Co-op puppets' poses (coop.rs): kept until changed, not cleared each frame.
    puppets: HashMap<u32, Pose>,
    /// The aim of actors carrying out a weapon use (`use_weapon`, #8274), set anew each
    /// frame by its shooter: `fight` leaves them alone and gives them no pose, and
    /// without one `attack_anims` neither aims them nor plays their shots.
    users: HashMap<u32, Pose>,
    /// The blows each fighter's block took, wrapping: the host sends it with the fighter's
    /// state (`net::NpcState::blocks`), and a guest's copy plays a block hit for each.
    block_hits: HashMap<u32, u8>,
    /// People locked on their target this frame: they see it and are not running from
    /// it; where its feet are drawn (`residents` turns them to it and holds them on it,
    /// [`Fighters::lock_on`]); keyed by the person, with its target.
    locks: HashMap<u32, (u32, V3)>,
    /// Last frame's [`Fighters::locks`]: where each locked person was drawn facing.
    drawn_locks: HashMap<u32, (u32, V3)>,
    stats: Stats,
    rng: u64,
    /// The crouch, block and approach rolls' own sequence (§14), so fights without them
    /// roll as before.
    stance_rng: u64,
    /// The creatures' power attack rolls' own sequence (module notes).
    power_rng: u64,
    /// People's power attack rolls' own sequence, so fights without them roll as before.
    people_power_rng: u64,
    /// The combo swings' variant rolls' own sequence, as `stance_rng`.
    swing_rng: u64,
    /// The maneuver decision's and rushes' own sequence, as `stance_rng` (§17).
    maneuver_rng: u64,
    /// The power rolls of creatures' lunges on the run (`lunge_band`), a sequence of their own
    /// so the other rolls fall as before.
    lunge_rng: u64,
    /// (fighter, target) pairs held back by the Max Targeting FOV, logged once (§17.5).
    fov_waits: std::collections::HashSet<(u32, u32)>,
    /// The player's swings seen so far (`CombatStats::swings`), and when the last began.
    player_swings: u32,
    player_swing_at: f32,
}

/// A co-op puppet's aim (coop.rs), drawn as a fighter's ([`Fighters::set_puppet`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct PuppetPose {
    pub pitch: f32,
    pub weapon: Option<FormId>,
    pub sights: bool,
    pub crouched: bool,
    /// It holds a block (a melee fighter's guard): it plays its block idle (§14.3).
    pub blocking: bool,
}

/// The aim of an actor carrying out a weapon use ([`Fighters::set_users`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct UserPose {
    /// From its eyes to what it aims at ([`aim_pitch`]).
    pub pitch: f32,
    /// The weapon drawn on it.
    pub weapon: Option<FormId>,
    pub sights: bool,
    /// The flat distance to its target, and, for a melee use, where their bodies touch.
    pub distance: f32,
    pub contact: Option<f32>,
}

/// The pitch from `eyes` to `at`, radians, negative looks down.
pub fn aim_pitch(eyes: V3, at: V3) -> f32 {
    (at[2] - eyes[2]).atan2((at[0] - eyes[0]).hypot(at[1] - eyes[1]))
}

impl Fighters {
    /// A co-op puppet aims (and may attack) as a fighter does, or (None) stands down.
    pub fn set_puppet(&mut self, actor: u32, pose: Option<PuppetPose>) {
        match pose {
            Some(p) => {
                self.puppets.insert(actor, Pose { pitch: p.pitch, weapon: p.weapon, sights: p.sights, crouched: p.crouched, blocking: p.blocking, ..Pose::default() });
            }
            None => {
                self.puppets.remove(&actor);
            }
        }
    }

    /// Who aims for a weapon use this frame (`use_weapon::shoot`), in place of last
    /// frame's; a fighter's own pose comes first ([`Fighters::pose`]).
    pub fn set_users(&mut self, aims: impl IntoIterator<Item = (u32, UserPose)>) {
        self.users.clear();
        self.users.extend(aims.into_iter().map(|(id, a)| (id, Pose { pitch: a.pitch, weapon: a.weapon, sights: a.sights, distance: a.distance, contact: a.contact, ..Pose::default() })));
    }

    fn pose(&self, actor: u32) -> Option<&Pose> {
        self.poses.get(&actor).or_else(|| self.users.get(&actor)).or_else(|| self.puppets.get(&actor))
    }

    /// The pitch from a fighting actor's eyes to its target's chest, while it fights.
    pub fn pitch(&self, actor: u32) -> Option<f32> {
        self.pose(actor).map(|p| p.pitch)
    }

    /// The weapon drawn on a fighting actor.
    pub fn weapon(&self, actor: u32) -> Option<FormId> {
        self.pose(actor).and_then(|p| p.weapon)
    }

    /// Whether a fighting actor aims down its weapon's sights.
    pub fn sights(&self, actor: u32) -> bool {
        self.pose(actor).is_some_and(|p| p.sights)
    }

    /// Whether a fighting actor is crouched to fire (docs/design/combat-ai.md §14.2).
    pub fn crouched(&self, actor: u32) -> bool {
        self.pose(actor).is_some_and(|p| p.crouched)
    }

    /// Whether a fighting actor blocks (§14.3).
    pub fn blocking(&self, actor: u32) -> bool {
        self.pose(actor).is_some_and(|p| p.blocking)
    }

    /// How many blows a fighting actor's block has taken (wrapping): co-op sends it so the
    /// guests' copies of the actor play their block hits.
    pub fn block_hits(&self, actor: u32) -> u8 {
        self.block_hits.get(&actor).copied().unwrap_or(0)
    }

    /// Drop block-hit counters for actors no longer loaded in the scene. Keeping counters while
    /// an actor stays loaded avoids resetting `NpcState::blocks` to 0 when combat ends (which
    /// would make a guest's `block_pulse` play a spurious block hit).
    fn prune_block_hits(&mut self, mut is_loaded: impl FnMut(u32) -> bool) {
        self.block_hits.retain(|&id, _| is_loaded(id));
    }

    /// The flat distance from a fighting actor's feet to its target's, units.
    pub fn distance(&self, actor: u32) -> Option<f32> {
        self.poses.get(&actor).map(|p| p.distance)
    }

    /// How much nearer a melee fighter may come to its target before its body touches
    /// the target's, or a long creature's drawn body does ([`lunge_end`]) (where its walk
    /// stops when the bodies are not known), units (0 when there already): a lunge's clip carries it no further (`attack_anims::carry`,
    /// docs/spec-notes/actors.md §8.13) [design].
    pub fn lunge_room(&self, actor: u32) -> Option<f32> {
        self.poses.get(&actor).or_else(|| self.users.get(&actor)).and_then(|p| Some((p.distance - p.contact.or(p.stop)?).max(0.0)))
    }

    /// `actor` takes turns with its body guns or not (`body_weapons`, #2739).
    pub fn set_takes_turns(&mut self, actor: u32, on: bool) {
        if on {
            self.turns.insert(actor);
        } else {
            self.turns.remove(&actor);
            self.spent.remove(&actor);
        }
    }

    /// `actor` can use its own attack beside its body guns or not (`body_weapons`, #9836).
    pub fn set_own_attack(&mut self, actor: u32, on: bool) {
        if on {
            self.own_attack.insert(actor);
        } else {
            self.own_attack.remove(&actor);
        }
    }

    /// Within what distance fighting creature `actor` strikes with its own attack, units;
    /// `None` when it has no arm beside its guns, or is not known yet (#9836).
    pub fn own_strike(&self, actor: u32) -> Option<f32> {
        self.own_strike.get(&actor).copied()
    }

    /// `actor` goes for its own attack first, with `gun` for a target out of its reach, or
    /// (`None`) does not (`body_weapons`).
    pub fn set_melee_first(&mut self, actor: u32, gun: Option<FormId>) {
        match gun {
            Some(gun) => self.melee_first.insert(actor, gun),
            None => self.melee_first.remove(&actor),
        };
    }

    /// When (clock) such a creature, `actor`, last fired its body gun in this fight.
    pub fn melee_first_shot(&self, actor: u32) -> Option<f32> {
        self.melee_first_shot.get(&actor).copied()
    }

    /// Whether `actor` hides from a target out of its reach.
    #[cfg(test)]
    pub(crate) fn hides(&self, actor: u32) -> bool {
        self.fighters.get(&actor).is_some_and(|x| x.reach_hide.is_some())
    }

    /// Whether `actor` means to use cover, by its last roll.
    #[cfg(test)]
    pub(crate) fn uses_cover(&self, actor: u32) -> bool {
        self.fighters.get(&actor).is_some_and(|x| x.tactic.use_cover)
    }

    /// Whether `actor`'s body gun has spent its magazine since last asked (#2739).
    pub fn take_spent(&mut self, actor: u32) -> bool {
        self.spent.remove(&actor)
    }

    /// Whether a fighting actor reloads (it moves slower then, limping.rs).
    pub fn reloading(&self, actor: u32) -> bool {
        self.fighters.get(&actor).and_then(|f| f.ranged.as_ref()).is_some_and(RangedAttack::reloading)
    }

    /// Whether a fighting actor reloads or has a blow on its way (it does not start using
    /// a stimpak then, `npc_stimpaks.rs`).
    pub fn busy(&self, actor: u32) -> bool {
        self.fighters.get(&actor).is_some_and(|f| !f.blows.is_empty() || f.ranged.as_ref().is_some_and(RangedAttack::reloading))
    }
}

#[derive(Default)]
struct Stats {
    fighters: BTreeMap<u32, String>,
    shots: usize,
    strikes: usize,
    reloads: usize,
    /// Reloads that loaded round by round.
    round_reloads: usize,
    /// Blows whose target had moved out of reach by the time they landed.
    missed: usize,
    /// Shots from a weapon's muzzle, and from the eyes (no muzzle node).
    from_muzzle: usize,
    from_eyes: usize,
    /// Shots aimed down the sights and from the hip; times an actor raised its sights.
    sights_shots: usize,
    hip_shots: usize,
    sights_raised: usize,
    /// Melee decisions to hold instead of attacking; flee checks made and flights begun.
    holds: usize,
    /// Blows that went on a combo, and the longest combo.
    chained: usize,
    longest_combo: u32,
    /// Recoveries waited out after a run of blows (#6083); seconds between a fighter's
    /// blows that began a new run and that went on a combo.
    recoveries: usize,
    run_gaps: Vec<f32>,
    combo_gaps: Vec<f32>,
    /// Feet-to-feet distances (2D, centre to centre) to the target when each melee blow
    /// began, and the closest a melee fighter came to its target: to compare with the AI
    /// observer's melee spacing in the original (docs/spec-notes/npc-behaviour-compare.md).
    swing_distances: Vec<f32>,
    melee_closest: Option<f32>,
    flee_checks: usize,
    flees: usize,
    /// Hiding at flee spots (§12.2.1): times a fleeing person crouched to hide, and
    /// times it ran on, seen.
    hides: usize,
    hides_seen: usize,
    /// Out of reach (§24): fighters that hid from a target out of their reach, moves to a
    /// new hiding place (hurt or seen there, or no way to it), moves away with nowhere to
    /// hide, and times a target came within reach again.
    reach_hides: usize,
    reach_moves: usize,
    reach_withdrawals: usize,
    reach_again: usize,
    /// Hit reactions (crippled staggers) that held a fighter back, and blows being
    /// swung that they cut short.
    staggers: usize,
    blows_cut: usize,
    /// Idles flagged "No attacking" that held a fighter back.
    idle_holds: usize,
    /// Frames in which a fighter that could have attacked waited to face its target.
    unfaced: usize,
    /// How far off its target a fighter faced (degrees, its drawn body): a gunman at each
    /// shot, and a person the AI runs locked on its target in each frame after its
    /// reaction time. The original holds within about
    /// 1.5° in every phase of the attack [observed 2026-10-25, observer campaign
    /// fiend_facing].
    shot_offs: Vec<f32>,
    seen_offs: Vec<f32>,
    /// How many of `seen_offs` are over 10°.
    seen_far_off: usize,
    /// Crouching (§14.2): times crouched to fire, behind low cover; stood up, for a
    /// close-combat enemy; shifts.
    crouches: usize,
    low_crouches: usize,
    stands: usize,
    stands_close: usize,
    shifts: usize,
    /// Blocking (§14.3): blocks raised by decision and in reaction; blows blocked by
    /// people; recoils.
    blocks: usize,
    reactive_blocks: usize,
    blocked: usize,
    recoils: usize,
    /// Closing in (§14.4): bounds, charges in the open, guards begun.
    bounds: usize,
    charges: usize,
    guards: usize,
    /// Power attacks by attack group, creatures' and people's.
    powers: BTreeMap<&'static str, usize>,
    /// People's power attacks rolled for but without a clip for the direction chosen
    /// (an ordinary blow instead).
    powers_unplayable: usize,
    /// Guns' reach (§16): times a fighter held fire at a target beyond its reach and
    /// within its blast; times it left cover to close in; the farthest shot as a share
    /// of the gun's reach, and shots beyond it.
    held_far: usize,
    held_blast: usize,
    left_cover_for_reach: usize,
    farthest_share: f32,
    shots_beyond: usize,
    /// The combat style's other fields (§17): dodges left, right, forward, back; idles;
    /// rushes; pursuits stopped at the combat radius; targets left outside the FOV;
    /// explosive shots held for a comrade or a bystander; runs from grenades.
    dodges: [usize; 4],
    idles: usize,
    rushes: usize,
    /// Creatures' attacks begun on the run, short of their reach, and the forward power
    /// attacks (lunges) among them ([`lunge_band`]).
    run_attacks: usize,
    lunges: usize,
    leashes: usize,
    fov_waits: usize,
    blast_holds: usize,
    evades: usize,
    /// Grenades with no way out of their blast, and runs cut off at [`EVADE_LONGEST`].
    evades_cornered: usize,
    evades_enough: usize,
    /// Grenades thrown, and throws held for a comrade or a bystander (`npc_grenades`).
    grenades: usize,
    grenade_holds: usize,
}

/// The chance (percent) of a creature's blow being a power attack where its combat style
/// gives none (module notes).
pub const FALLBACK_POWER_CHANCE: f32 = 25.0;

/// Whether a creature's blow is a power attack, and which with its hit time (module
/// notes): `have`, the power attacks it has clips for; `u` and `v`, rolls in [0, 1).
/// Also says whether the chance was the fallback.
/// The Modify Attack Speed perks a teammate of the player holds for `weapon` (Old
/// Vaquero, Causeless Rebel: `Game::held_perks`; perk-entry-points.md §12): a multiple of
/// its attack speed, 1 for anyone else. Its gun's shot cycle and its blows' timing take it.
pub(crate) fn teammate_attack_rate(g: &mut fnv_game::game::Game, me: FormId, weapon: Option<FormId>) -> f32 {
    if !g.is_teammate(me) {
        return 1.0;
    }
    let (v, applied) = g.entry_point_with(me, fnv_game::perks::MODIFY_ATTACK_SPEED, &[weapon], 1.0);
    let v = (v as f32).clamp(0.1, 10.0);
    if !applied.is_empty() {
        let by: Vec<String> = applied.iter().map(|a| g.data.name(a.perk)).collect();
        debug!("npc combat: {} {me} attacks at x{v:.2} ({})", g.data.name(me), by.join(", "));
    }
    v
}

fn pick_power(style: Option<&fnv_game::data::CombatStyleDef>, opp: Opponent, have: &[(Power, f32)], fatigue: f32, u: f32, v: f32) -> (Option<(Power, f32)>, bool) {
    let own = style.map(|s| creature_power_chance(s, opp, fatigue));
    if have.is_empty() || u * 100.0 >= own.unwrap_or(FALLBACK_POWER_CHANCE) {
        return (None, own.is_none());
    }
    let share = |p: Power| style.map_or(0.0, |s| s.power_attack_dirs[p.index()].max(0.0));
    let total: f32 = have.iter().map(|h| share(h.0)).sum();
    if total <= 0.0 {
        return (Some(have[((v * have.len() as f32) as usize).min(have.len() - 1)]), own.is_none());
    }
    let mut x = v * total;
    for &h in have {
        x -= share(h.0);
        if x < 0.0 {
            return (Some(h), own.is_none());
        }
    }
    (have.last().copied(), own.is_none())
}

/// A creature's power attack chance: its style's, as a person's
/// (`combat_style::power_attack_chance`: the recoil/stagger and unconscious bonuses for
/// `opp`, the Power Attack Fatigue Modifier at `fatigue`, docs/design/combat-ai.md §17.3;
/// #7371). A style's 0 % stays 0 %, its bonuses and modifier left out (§17.3
/// [hypothesis]): only a creature with no style takes
/// [`FALLBACK_POWER_CHANCE`].
fn creature_power_chance(s: &fnv_game::data::CombatStyleDef, opp: Opponent, fatigue: f32) -> f32 {
    fnv_game::combat_style::power_attack_chance(s, opp, fatigue)
}

/// The speed (units/s) above which a person moves for a power attack chosen by movement;
/// slower, it stands (docs/spec-notes/combat-rules.md §10.1) [design].
pub const POWER_MOVE_SPEED: f32 = 20.0;

/// A horizontal velocity against the way an actor faces (`ahead`, horizontal): (forward,
/// right) of its direction, unit length, or zeros when slower than [`POWER_MOVE_SPEED`].
fn local_motion(velocity: [f32; 2], ahead: [f32; 2]) -> (f32, f32) {
    let speed = velocity[0].hypot(velocity[1]);
    let len = ahead[0].hypot(ahead[1]);
    if speed < POWER_MOVE_SPEED || len < 1e-6 {
        return (0.0, 0.0);
    }
    let (v, a) = ([velocity[0] / speed, velocity[1] / speed], [ahead[0] / len, ahead[1] / len]);
    // Right of ahead in game space (x east, y north, z up): (a.y, −a.x).
    (v[0] * a[0] + v[1] * a[1], v[0] * a[1] - v[1] * a[0])
}

/// What a person's melee decision made of a power attack (docs/spec-notes/combat-rules.md
/// §10.1).
#[derive(Debug, Clone, Copy, PartialEq)]
struct PeoplePick {
    /// The power attack it plays, if any.
    played: Option<PowerClip>,
    /// One it chose but has no clip for (an ordinary blow instead).
    unplayable: Option<Power>,
    /// The chance it rolled against, and how the direction was chosen, for the log.
    chance: f32,
    how: &'static str,
}

/// Whether a person's blow is a power attack, and which (docs/spec-notes/combat-rules.md
/// §10.1): by its style's chance and bonuses (`opp`), the direction by the style's shares
/// ("Choose Attack using % Chance") or by `moving` ((forward, right), [`local_motion`]),
/// standing with both legs crippled; among `have`, its rig's clips. `rolls` in [0, 1):
/// whether, and which by chance. Without a style, the creatures' fallback chance with even
/// shares.
fn pick_people_power(style: Option<&fnv_game::data::CombatStyleDef>, opp: Opponent, fatigue: f32, have: &[PowerClip], moving: (f32, f32), both_lame: bool, rolls: [f32; 2]) -> PeoplePick {
    let (chance, by_chance, shares) = match style {
        Some(s) => (fnv_game::combat_style::power_attack_chance(s, opp, fatigue), s.power_by_chance, s.power_attack_dirs),
        None => (FALLBACK_POWER_CHANCE, true, [20.0; 5]),
    };
    let how = match (style.is_some(), by_chance) {
        (false, _) => "fallback: no combat style",
        (true, true) => "by chance",
        (true, false) => "by movement",
    };
    let none = PeoplePick { played: None, unplayable: None, chance, how };
    if have.is_empty() || rolls[0] * 100.0 >= chance {
        return none;
    }
    let want = if both_lame {
        Power::Normal
    } else if by_chance {
        Power::ALL[fnv_game::combat_style::power_dir_by_chance(shares, rolls[1])]
    } else {
        let dir = fnv_combat::melee::PowerDir::of(moving.0, moving.1);
        Power::ALL.into_iter().find(|p| p.dir() == dir).unwrap_or(Power::Normal)
    };
    match have.iter().find(|p| p.power == want) {
        Some(p) => PeoplePick { played: Some(*p), ..none },
        None => PeoplePick { unplayable: Some(want), ..none },
    }
}

/// The power attacks a creature can make: with a crippled leg, none forward, the leap
/// (a deathclaw's) [observed: FalloutNV.esm MESG `HelpCrippling`, "Legs: … Enemies cannot
/// perform leaping or charging attacks"; hypothesis: the forward power attack is the leap].
fn no_leaps(have: &[(Power, f32)], lame: bool) -> Vec<(Power, f32)> {
    have.iter().copied().filter(|(p, _)| !(lame && *p == Power::Forward)).collect()
}

/// A creature closing in at least this fast (units/s, towards its target) may begin a
/// blow before it is within reach ([`lunge_band`]) [design].
pub const RUN_ATTACK_SPEED: f32 = 100.0;
/// A blow on the run begins at most this far beyond the strike distance, units [design: a
/// leap of about 3 m (at 300 a Goodsprings dog lunged from 419 units); the measured closing speed is also capped at the creature's own
/// running speed, as a frame's step after a MoveTo or a physics snap is no run].
pub const RUN_ATTACK_MAX: f32 = 200.0;
/// A creature still short of its target this long after its attack on the run was rolled
/// may begin another, seconds [design: owner's playtest 2026-11-11, #2163: rolled once an
/// approach, a creature chasing a player who backed away within [`RUN_ATTACK_MAX`] of
/// its reach never began a second].
pub const RUN_ATTACK_AGAIN: f32 = 1.0;
/// A target's measured speed above this is a move by a script or a physics snap, not
/// its pace, units/s ([`closing_speed`]) [engineering choice].
pub const TARGET_SPEED_MAX: f32 = 2000.0;

/// How fast an attacker gains on its target along the line to it (`to`, attacker to
/// target), units/s: its own speed that way, at most `cap` (its running speed, as a
/// frame's step after a MoveTo is no run), less the target's speed away from it. A
/// target backing away from a faster creature is gained on at the difference, so the
/// blow begun on the run ([`lunge_band`]) lands [design, #2163: with the attacker's own
/// speed alone a cazador began its sting 100 units too far from a player backing away].
pub fn closing_speed(own: [f32; 2], target: [f32; 2], to: [f32; 2], cap: f32) -> f32 {
    let len = to[0].hypot(to[1]).max(1e-3);
    let along = |v: [f32; 2]| (v[0] * to[0] + v[1] * to[1]) / len;
    along(own).min(cap) - along(target)
}

/// A gunman that has not seen its target for this long says why in the log [engineering
/// choice].
const UNSEEN_LOG_SECONDS: f32 = 2.0;

/// A melee fighter this near its target, units beyond its strike distance, that decides
/// nothing (no blow, no hold, no block) for [`STALL_LOG_SECONDS`] says what keeps it, and
/// again every [`STALL_LOG_AGAIN`] [design, #9837: a night stalker stood 45 s in a fight
/// without a line of log].
const STALL_LOG_NEAR: f32 = 256.0;
const STALL_LOG_SECONDS: f32 = 5.0;
const STALL_LOG_AGAIN: f32 = 15.0;

/// Whether a stall that has lasted `now` seconds, `before` a frame ago, is logged.
fn stall_due(before: f32, now: f32) -> bool {
    let lines = |t: f32| if t < STALL_LOG_SECONDS { 0 } else { 1 + ((t - STALL_LOG_SECONDS) / STALL_LOG_AGAIN) as u32 };
    lines(now) > lines(before)
}

/// What keeps a fighter from a blow, for the log: the texts of the `checks` that hold.
fn stall_reasons(checks: &[(bool, String)]) -> String {
    let held: Vec<&str> = checks.iter().filter(|c| c.0).map(|c| c.1.as_str()).collect();
    if held.is_empty() { "nothing found".into() } else { held.join(", ") }
}

/// Why a gunman does not see its target (`Game::fighter_sees`), for the log: from the
/// latest measurement `d` of the pair, and whether the target is `cloaked`.
fn unseen_reason(d: Option<&fnv_game::detection::Detection>, cloaked: bool) -> String {
    match d {
        None => "is not measured".into(),
        Some(d) if !d.clear => "is behind something".into(),
        Some(d) if !d.seen => "is outside its field of view".into(),
        Some(d) => format!("is in plain view but undetected (value {:.1}{})", d.value, if cloaked { ", cloaked" } else { "" }),
    }
}

/// How far beyond its strike distance a creature closing in at `closing` units/s may begin
/// a blow whose clip reaches its `Hit` key after `hit` seconds: the ground it covers until
/// then (owner's playtest list 7 item 36: feral ghouls and radscorpions waited until they
/// stood next to the player, then swung after a pause; they should lunge and attack on the
/// move) [design: the blow still lands only if the target is within reach at the `Hit`
/// key, as every blow]. 0 below [`RUN_ATTACK_SPEED`].
pub fn lunge_band(closing: f32, hit: f32) -> f32 {
    if closing < RUN_ATTACK_SPEED {
        0.0
    } else {
        (closing * hit.max(0.0)).min(RUN_ATTACK_MAX)
    }
}

/// A creature's way up to its target: how long its first blow comes after it is within
/// reach, for the log and smoke `combat-ghoul-lunge` (owner's playtest list 7 item 36:
/// ghouls stood next to the player, then swung after a pause; #10588).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct RunUp {
    /// It was further off than any blow on the run begins, and has not struck since.
    coming: bool,
    /// When it came within reach (clock).
    reached: Option<f32>,
    /// Its melee decision there was not to strike yet (its style's attack roll, a block).
    held: bool,
}

/// The first blow after a creature ran up to its target ([`RunUp::blow`]).
#[derive(Debug, Clone, Copy, PartialEq)]
enum FirstBlow {
    /// Begun on the run, before it was within reach.
    OnTheRun,
    /// This long after it came within reach, seconds, and whether it decided to hold first.
    InReach(f32, bool),
}

impl RunUp {
    /// A frame: `beyond` where any blow on the run begins, or within `in_reach`.
    fn see(&mut self, beyond: bool, in_reach: bool, clock: f32) {
        if beyond {
            *self = RunUp { coming: true, ..Default::default() };
        } else if self.coming && in_reach && self.reached.is_none() {
            self.reached = Some(clock);
        }
    }

    /// It decided not to strike yet.
    fn hold(&mut self) {
        self.held |= self.reached.is_some();
    }

    /// It strikes: the approach is over. None when it did not come from afar.
    fn blow(&mut self, clock: f32) -> Option<FirstBlow> {
        let was = std::mem::take(self);
        was.coming.then(|| was.reached.map_or(FirstBlow::OnTheRun, |at| FirstBlow::InReach(clock - at, was.held)))
    }
}

/// Whether a lunge (a forward power attack, whose clip carries the creature) begun now
/// still finds its target within reach at its `Hit` key `hit` seconds on, against a target
/// moving away from it at `retreat` units/s (`target_away`): the clip carries the creature
/// no nearer than the target's body, or its own length ([`lunge_end`]), and its legs wait for
/// the clip, so in the worst case it stands there from the clip's first frames and
/// the target gains `retreat × hit` on it; the lunge goes only when that stays within the
/// `room` between that place and its strike distance [design, #6101: a feral ghoul lunged
/// from 223 units at a player running backwards at 273 units/s, stopped at the body in
/// the clip's first frames and missed, then needed about 3 s to catch up; a creature at a
/// target backing away keeps running and strikes with ordinary blows on the run, whose
/// clips do not stop its legs]. A standing target or one coming at it: always.
pub fn lunge_reaches(retreat: f32, hit: f32, room: f32) -> bool {
    retreat.max(0.0) * hit.max(0.0) <= room.max(0.0)
}

/// Seconds after a push's end in which what is left of it may still be moved.
const PUSH_SLACK: f32 = 0.1;

/// A blow's push on a fighter's target (`nvf_play::combat::Knockback`), kept apart from how
/// the target moves of itself: a player standing still and pushed back by a blow does not
/// back away (#10552). Taken for backing away, every blow set the creature on a chase
/// to the player's body ([`chase`]) at its run.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Push {
    knock: Knockback,
    /// Seconds of it left; below 0 it is over.
    left: f32,
    /// Units it has pushed so far that the target has not been seen to move yet: the
    /// target's steps come in the physics' time, not the frame's.
    owed: f32,
}

impl Push {
    /// `knock` begins, taking over from `before` and what that still owes along its way.
    fn begin(knock: Knockback, before: Option<Push>) -> Push {
        let owed = before.map_or(0.0, |p| p.owed * (p.knock.dir[0] * knock.dir[0] + p.knock.dir[1] * knock.dir[1]).max(0.0));
        Push { knock, left: knock.secs, owed }
    }

    /// Of the target's `step` (units, game x, y) in this frame of `dt` seconds, what it
    /// moved of itself.
    fn own_step(&mut self, step: [f32; 2], dt: f32) -> [f32; 2] {
        if self.left > 0.0 {
            self.owed += self.knock.step(self.left, dt);
        }
        self.left -= dt;
        let dir = self.knock.dir;
        // (A frame's push ahead too: who moves first, the target or this, may differ.)
        let most = (self.owed + self.knock.step(self.left, dt)).max(0.0);
        let pushed = (step[0] * dir[0] + step[1] * dir[1]).clamp(0.0, most);
        self.owed -= pushed;
        [step[0] - dir[0] * pushed, step[1] - dir[1] * pushed]
    }

    fn over(&self) -> bool {
        self.left < -PUSH_SLACK
    }
}

/// How fast a target moves away from its attacker along the line to it (`to`, attacker to
/// target), units/s; negative when it comes at it ([`closing_speed`]'s target part).
pub fn target_away(target: [f32; 2], to: [f32; 2]) -> f32 {
    let len = to[0].hypot(to[1]).max(1e-3);
    (target[0] * to[0] + target[1] * to[1]) / len
}

/// Where a creature chasing a target that backs away from it stops closing in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chase {
    /// It closes in to here, centre to centre.
    pub stop: f32,
    /// It comes no nearer than this (`Awareness::keep_off`), where its drawn body reaches
    /// farther ahead of it than the bodies' gap allows for; 0 where it does not.
    pub keep_off: f32,
}

/// How a creature that otherwise stops at `stop` ([`creature_spacing`]'s) chases a target
/// that backs away: to its body, [`MELEE_STOP_GAP`] short of it (`bodies`: the two bodies'
/// distance, centre to centre) [design, #6101: a feral ghoul that stopped at its strike
/// distance behind a player running backwards at 273 units/s began its blows from 125-141
/// units with a reach of 138 and stood while they played; the player was out of reach at
/// the blows' `Hit` key 0.5 s later, and 4 of 9 missed (smoke
/// `melee-chases-backing-player`)]. A creature drawn longer than that (`ahead`,
/// [`drawn_ahead`]) keeps its length off instead, its way there ending
/// ([`fnv_ai::alert::STOP_SHORT`]) no nearer than that [design, #10552: a dog with a reach
/// of 110 came to 52 units, its head and shoulders inside the player]. Never farther than
/// it stops otherwise; bodies not known: `stop` as it is.
pub fn chase(stop: f32, bodies: Option<f32>, ahead: f32) -> Chase {
    let Some(b) = bodies else { return Chase { stop, keep_off: 0.0 } };
    let near = b + MELEE_STOP_GAP;
    if ahead <= near {
        return Chase { stop: near.min(stop), keep_off: 0.0 };
    }
    let keep_off = ahead.min(stop * fnv_ai::alert::STOP_SHORT);
    Chase { stop: (keep_off / fnv_ai::alert::STOP_SHORT).min(stop), keep_off }
}

/// How far from its target's centre a creature's own must stay for its drawn body to stay
/// out of the target's, game units: what its skeleton reaches ahead of its centre
/// ([`creature_body_reach`], at its scale) and the target's radius [hypothesis: that the
/// reach beyond the Attack Reach is the body in front of its centre, as there; it may hold
/// a part of the target's body too, so this is rather too far than too near].
pub fn drawn_ahead(skeleton: Option<&str>, scale: f32, target_radius: f32) -> f32 {
    creature_body_reach(skeleton) * scale + target_radius
}

/// How near a creature's lunge carries it to its target, centre to centre: to where their
/// bodies touch (`bodies`), or, for one drawn longer than that (`ahead`,
/// [`drawn_ahead`], as [`chase`] tells it), to its length [design, #10552: a mole rat that
/// had stepped back to 73 units was carried on to 46 by its forward power attack, its head
/// inside the player (smoke `molerat-stands-off-after-a-chase`)]. One that stands nearer
/// already is not carried ([`Fighters::lunge_room`]).
pub fn lunge_end(bodies: f32, ahead: f32) -> f32 {
    if ahead <= bodies + MELEE_STOP_GAP { bodies } else { ahead }
}

/// Where a creature's lunge ends, centre to centre: at `end` ([`lunge_end`]'s), or, for one
/// whose reach was measured in the original (`measured`), where its walk stops (`stop`,
/// [`creature_spacing`]'s) at a target that does not back away (`backs`). Such a creature
/// strikes from there and mostly stands between its blows
/// (docs/spec-notes/npc-behaviour-compare.md §3); a lunge that took it farther in left it
/// there, as only a chase is followed by a step back ([`step_back`]) [design, #10552].
pub fn lunge_stop(stop: f32, end: f32, measured: bool, backs: bool) -> f32 {
    if measured && !backs { stop.max(end) } else { end }
}

/// Whether a target moving away at `retreat` units/s ([`target_away`]) backs away from the
/// one that fights it: at [`fnv_ai::alert::CHASE_LEAD_MIN_SPEED`] or more. Standing,
/// drifting or coming at it, it does not.
pub fn backs_away(retreat: f32) -> bool {
    retreat >= fnv_ai::alert::CHASE_LEAD_MIN_SPEED
}

/// Of the distance a creature stops at, the share its step back after a chase
/// ([`step_back`]) goes to: beyond where its own way in ends
/// ([`fnv_ai::alert::STOP_SHORT`]), within where it would set off again [design, #10552].
pub const STEP_BACK_SHARE: f32 = 0.95;
/// A chase is over once the target has not backed away for this long, seconds [design: a
/// frame without a physics step reads as a target standing still].
pub const CHASE_OVER_SECONDS: f32 = 0.3;
/// A step back lasts no longer than this, seconds [design: one that cannot get there (a
/// wall behind it) fights on from where it is].
pub const STEP_BACK_SECONDS: f32 = 1.5;

/// Where a creature at `feet`, nearer its target at `tfeet` after a chase than its way in
/// would have ended, steps back to: straight back to [`STEP_BACK_SHARE`] of `stop`, its
/// usual distance [design, #10552]. None when it stands far enough off.
pub fn step_back(feet: V3, tfeet: V3, stop: f32) -> Option<V3> {
    let away = flat(feet, tfeet);
    (away < stop * fnv_ai::alert::STOP_SHORT).then(|| tactics::back_off(feet, tfeet, stop * STEP_BACK_SHARE - away))
}

/// The alert walking speed of an actor the AI does not run, units/s (`fnv_ai::AiConfig`'s
/// default).
pub const DEFAULT_WALK: f32 = fnv_ai::NPC_WALK;
/// A dodge is no shorter than this, units; shorter, the actor idles (§17.1) [design].
pub const DODGE_MIN: f32 = 32.0;
/// How far beyond a live grenade's blast a fighter runs to, units (§17.7) [design].
pub const EVADE_MARGIN: f32 = 64.0;
/// A fighter does not run from its own grenade this soon after it left (§17.7) [design].
pub const OWN_GRENADE_GRACE: f32 = 0.5;
/// The ways out of a blast tried, degrees from straight away from the grenade, the least
/// turn first (§17.7) [design].
const EVADE_TURNS: [f32; 9] = [0.0, 30.0, -30.0, 60.0, -60.0, 90.0, -90.0, 120.0, -120.0];
/// A way out no longer than this times the blast's radius and margin (§17.7) [design: a
/// longer one does not get it out before the grenade goes off].
const EVADE_DETOUR: f32 = 1.5;
/// A way out comes no nearer the grenade than this share of the distance now (§17.7)
/// [design].
const EVADE_NEARER: f32 = 0.75;
/// The longest a run from grenades lasts, seconds, and how long a fighter then fights
/// before it runs from one again (§17.7) [design, #9460: a frag grenade's fuse, 2.5 s
/// (combat-rules.md §5), fits in one run].
pub const EVADE_LONGEST: f32 = 3.0;
pub const EVADE_REST: f32 = 4.0;
/// Seconds between two looks for a way out of the same grenade's blast (§17.7) [design].
const EVADE_LOOK: f32 = 0.25;
/// Triangles a search for a way out may look at: a way out is short (§17.7) [design].
const EVADE_EXPANDED: usize = 4096;

/// Where a dodge `dist` units long takes a fighter at `feet` fighting a target at `tfeet`
/// (§17.1): left, right, back or forward of the line to it; forward no nearer than
/// `stop` (its melee stop distance, centre to centre). `None` when shorter than
/// [`DODGE_MIN`].
pub fn dodge_point(feet: V3, tfeet: V3, dir: fnv_game::combat_style::DodgeDir, dist: f32, stop: f32) -> Option<V3> {
    use fnv_game::combat_style::DodgeDir;
    let (dx, dy) = (tfeet[0] - feet[0], tfeet[1] - feet[1]);
    let away = dx.hypot(dy);
    if away < 1e-3 {
        return None;
    }
    let ahead = [dx / away, dy / away];
    // Right of ahead in game space (x east, y north): (a.y, −a.x).
    let (way, dist) = match dir {
        DodgeDir::Forward => (ahead, dist.min(away - stop)),
        DodgeDir::Back => ([-ahead[0], -ahead[1]], dist),
        DodgeDir::Right => ([ahead[1], -ahead[0]], dist),
        DodgeDir::Left => ([-ahead[1], ahead[0]], dist),
    };
    (dist >= DODGE_MIN).then(|| [feet[0] + way[0] * dist, feet[1] + way[1] * dist, feet[2]])
}

/// Where a fighter at `feet` runs to from a grenade at `at` with blast `radius` (§17.7):
/// a place on the navmesh about [`EVADE_MARGIN`] beyond the radius that it can reach with
/// `params` (the AI's own for a post, `fnv_ai::Ai::post_params`), straight away from the
/// grenade (east when on top of it), else turned from that by the least of [`EVADE_TURNS`]
/// that has one. `None`: cornered, no way out. A place does not count when it lies in the
/// blast of another live grenade (`others`: where, radius), when the way there is longer
/// than [`EVADE_DETOUR`] times the straight run from the grenade, or when it leads past
/// the grenade (nearer to it than [`EVADE_NEARER`] of the distance now).
pub fn evade_point(nav: &NavGraph, space: Space, params: &fnv_nav::PathParams, feet: V3, at: V3, radius: f32, others: &[(V3, f32)]) -> Option<V3> {
    let (dx, dy) = (feet[0] - at[0], feet[1] - at[1]);
    let d = dx.hypot(dy);
    let base = if d < 1e-3 { 0.0 } else { dy.atan2(dx) };
    let reach = radius + EVADE_MARGIN;
    let params = fnv_nav::PathParams { max_expanded: params.max_expanded.min(EVADE_EXPANDED), ..params.clone() };
    let outside = |p: V3| flat(p, at) > radius && others.iter().all(|(o, r)| vec::len(vec::sub(p, *o)) > *r);
    EVADE_TURNS.into_iter().find_map(|turn| {
        let (sin, cos) = (base + turn.to_radians()).sin_cos();
        // From its feet along the way, to where that leaves the circle of `reach`.
        let along = dx * cos + dy * sin;
        let run = (along * along + (reach * reach - d * d).max(0.0)).sqrt() - along;
        let want = [feet[0] + cos * run, feet[1] + sin * run, feet[2]];
        let (_, p) = nav.nearest(space, want, EVADE_MARGIN)?;
        if !outside(p) {
            return None;
        }
        let path = nav.find_path(Place { space, pos: feet }, Place { space, pos: p }, &params).ok()?;
        let fits = path.length <= reach * EVADE_DETOUR && fnv_ai::alert::post_route_allowed(vec::len(vec::sub(p, feet)), path.length, path.legs.len());
        let past = path.legs.iter().flat_map(|l| l.points.windows(2)).any(|w| segment_flat(at, w[0], w[1]) < d * EVADE_NEARER);
        (fits && !past).then_some(p)
    })
}

/// The distance on the ground from `p` to the line from `a` to `b`.
fn segment_flat(p: V3, a: V3, b: V3) -> f32 {
    let (x, y) = (b[0] - a[0], b[1] - a[1]);
    let t = (((p[0] - a[0]) * x + (p[1] - a[1]) * y) / (x * x + y * y).max(1e-6)).clamp(0.0, 1.0);
    (a[0] + x * t - p[0]).hypot(a[1] + y * t - p[1])
}

/// A number in [0, 1) from the module's own sequence `rng` [design].
/// The spread of an NPC's grenade throw, degrees [design].
pub const GRENADE_CONE: f32 = 2.0;

pub(crate) fn next_unit(rng: &mut u64) -> f32 {
    *rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (*rng >> 40) as f32 / (1u64 << 24) as f32
}

/// Damage per second of an attack, for the threat ratio [design: the documentation does
/// not say how the original rates it]: a gun's damage per shot (all its projectiles)
/// times its shots per second (its fire rate for automatic weapons, else its attack
/// shots per second); a blow's damage over [`STRIKE_SECONDS`] at the weapon's attack
/// speed.
fn dps(c: &Combat, arm: &Arm) -> f32 {
    let w = |id: Option<FormId>| id.or(c.fists_id()).and_then(|id| c.forms.weapons.get(&id));
    match arm {
        Arm::Gun(id) => w(Some(*id)).map_or(0.0, |ws| {
            let per_second = if ws.automatic && ws.fire_rate > 0.0 { ws.fire_rate } else if ws.attack_shots_per_sec > 0.0 { ws.attack_shots_per_sec } else { 1.0 };
            ws.base_damage.max(0) as f32 * per_second
        }),
        Arm::Melee(id) => w(*id).map_or(0.0, |ws| ws.base_damage.max(0) as f32 * ws.attack_mult.max(0.25) / STRIKE_SECONDS),
        Arm::Creature(d, _) => *d / STRIKE_SECONDS,
    }
}

/// [`dps`] of `who` fighting with `arm`, bare hands by what they do and not by the Fists
/// weapon alone (`Game::bare_hands_dps`, #9893).
fn arm_dps(c: &Combat, g: &mut fnv_game::game::Game, who: FormId, arm: &Arm) -> f64 {
    match arm {
        Arm::Melee(w) if w.is_none() || *w == c.fists_id() => g.bare_hands_dps(who),
        _ => f64::from(dps(c, arm)),
    }
}

/// The player's attack, for the threat ratio of those fighting the player: the weapon in
/// use, a gun or a blow.
fn player_arm(c: &Combat) -> Arm {
    match c.player_weapon() {
        Some(w) if c.forms.weapons.get(&w).is_some_and(|ws| is_gun(c, ws, w)) => Arm::Gun(w),
        w => Arm::Melee(w),
    }
}

/// How near an actor fighting with a melee reach or a gun's max range wants to be, and
/// how far its target may be before it closes in again (module notes): a gun stops at
/// [`GUN_RANGE_SHARE`] of its range and goes again beyond its range; melee stops at
/// [`MELEE_ENGAGE_SHARE`] of its reach and goes again beyond its reach [design].
/// A melee attacker's (stop, strike) distances, centre to centre, from how far apart the
/// two bodies' blocks keep their centres (`bodies`: the distance less the gap, shorter
/// than `radii` when a torso leans or a long body reaches ahead), the two bodies' radii
/// summed (`radii`), and its reach ([`MELEE_STOP_SHORT`]): the reach counts beyond
/// the radii, the gaps beyond the blocks.
pub fn melee_spacing(bodies: f32, radii: f32, reach: f32) -> (f32, f32) {
    let strike = reach + radii;
    ((bodies + MELEE_STOP_GAP).max(strike - MELEE_STOP_SHORT), (bodies + MELEE_HIT_GAP).max(strike))
}

/// A creature's (stop, strike) distances, centre to centre, from its reach with its body
/// already in ([`creature_reach`]): it stops [`MELEE_STOP_SHORT`] inside it and
/// strikes within it, never nearer than the bodies' gaps when the two bodies (`bodies`,
/// their radii summed as in [`melee_spacing`]) are known.
pub fn creature_spacing(bodies: Option<f32>, reach: f32) -> (f32, f32) {
    let b = bodies.unwrap_or(0.0);
    ((b + MELEE_STOP_GAP).max(reach - MELEE_STOP_SHORT), (b + MELEE_HIT_GAP).max(reach))
}

/// Combat's snapshot of walking blocks, absent from the drawn-block list [design:
/// nvf_play::player, #2535]. An ordinary walking character supplies the other body
/// of a widened pair, even after the creature stops; ordinary pairs retain their
/// existing drawn-block lookup [design, #2535].
pub(crate) struct CombatBodies<'a> {
    walking: HashMap<u32, (Block, bool)>,
    widened: std::collections::HashSet<u32>,
    drawn: &'a [Block],
    player_radius: Option<f32>,
}

impl<'a> CombatBodies<'a> {
    pub(crate) fn new(phys: Option<&PhysState>, blocks: Option<&'a ActorBlocks>) -> Self {
        let walking = phys.map(|p| p.npcs.iter().map(|(&id, n)| {
            let radius = nvf_play::blocking::walking_radius(n.ch.params.radius, p.actor_block_radii.get(&id).copied());
            (id, (Block::character(id, n.ch.feet, radius, n.ch.params.height, false), radius > n.ch.params.radius))
        }).collect()).unwrap_or_default();
        // Eligibility outlives the walking character: standing creatures keep their
        // BBX block in the drawn list [design: hitvol::sync_volumes, #2535].
        let widened = phys.map(|p| p.actor_block_radii.iter().filter_map(|(&id, &bbx)| {
            let capsule = p.npcs.get(&id).map_or_else(
                || nvf_play::phys::npc_params(p.actor_heights.get(&id).copied()).radius,
                |n| n.ch.params.radius,
            );
            (nvf_play::blocking::walking_radius(capsule, Some(bbx)) > capsule).then_some(id)
        }).collect()).unwrap_or_default();
        Self {
            walking,
            widened,
            drawn: blocks.map_or(&[], |b| b.list.as_slice()),
            player_radius: phys.and_then(|p| p.player.as_ref()).map(|c| c.params.radius),
        }
    }

    fn body(&self, id: u32, other: u32) -> Option<Block> {
        self.walking.get(&id).filter(|(_, widened)| *widened).map(|(b, _)| *b)
            .or_else(|| self.drawn.iter().find(|b| b.actor == id).copied())
            .or_else(|| {
                if !self.widened.contains(&other) { return None; }
                self.walking.get(&id).map(|(b, _)| *b)
            })
    }

    fn pair(&self, me: u32, target: u32) -> Option<(Block, f32)> {
        let mine = self.body(me, target)?;
        let radius = if target == FormId::PLAYER_REF.0 { self.player_radius? } else { self.body(target, me)?.radius };
        Some((mine, radius))
    }

    pub(crate) fn gap(&self, me: u32, target: u32, tfeet: V3) -> Option<f32> {
        let (mine, radius) = self.pair(me, target)?;
        Some(mine.room([tfeet[0], tfeet[1]], radius))
    }

    /// [`CombatBodies::gap`] for an actor whose feet are at `feet`: none when its block
    /// is not where it stands (further from its own feet than [`STALE_BLOCK`] beyond the
    /// block's radius). The drawn blocks follow the drawn pose and can be far behind an
    /// actor on the move: a gap measured from such a block read 1,161 units for a young
    /// gecko whose feet were 51 units from the player, and up to 3,355 for a feral ghoul
    /// [observed: runs of main 069ef9bde on the Searchlight Airport runway, 2026-11-21,
    /// #3256]. Without a gap the spacing falls back to the reach alone, as it does for
    /// bodies that are not known.
    pub(crate) fn gap_at(&self, me: u32, target: u32, feet: V3, tfeet: V3) -> Option<f32> {
        let (mine, radius) = self.pair(me, target)?;
        if mine.room([feet[0], feet[1]], 0.0) > STALE_BLOCK {
            return None;
        }
        Some(mine.room([tfeet[0], tfeet[1]], radius))
    }

    fn target_radius(&self, me: u32, target: u32) -> Option<f32> {
        self.pair(me, target).map(|(_, radius)| radius)
    }

    pub(crate) fn radii(&self, me: u32, target: u32) -> Option<f32> {
        let (mine, radius) = self.pair(me, target)?;
        Some(mine.radius + radius)
    }
}

/// A block further than this from its own actor's feet (beyond its radius, units) is not
/// where the actor is ([`CombatBodies::gap_at`]) [design, #3256: a torso that leans or a
/// long body reaches ahead by less; the stale blocks seen were hundreds of units off].
pub const STALE_BLOCK: f32 = 48.0;

/// The strike-range decision shared by melee attacks and their pending blows
/// [design: fight, melee_spacing, creature_spacing].
fn in_melee_reach(arm: &Arm, away: f32, gap: Option<f32>, radii: Option<f32>, reach: f32) -> bool {
    match (arm, gap) {
        (Arm::Creature(..), gap) => away <= creature_spacing(gap.map(|gap| away - gap), reach).1,
        (_, gap) => gap.map_or(away <= reach, |gap| away <= melee_spacing(away - gap, radii.unwrap_or(away - gap), reach).1),
    }
}

/// What a gun reaches and how near it is safe to fire (docs/design/combat-ai.md §16).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GunReach {
    /// The farthest it fires, eyes to the target's chest; `None`: no limit in its data.
    pub reach: Option<f32>,
    /// Its projectile's explosion radius; 0 without one.
    pub blast: f32,
    /// Its projectile is a flame (PROJ type Flame).
    pub flame: bool,
    /// Its projectile's own range (PROJ Range); `None`: no limit in its data. An ordinary
    /// firearm fires at any target within it (owner's playtest list 7 item 40,
    /// [`GunReach::limited`]).
    pub projectile: Option<f32>,
}

/// Why a gun holds fire at a target (docs/design/combat-ai.md §16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeHold {
    /// Beyond its reach.
    Far,
    /// Within its own explosion's radius.
    Blast,
}

/// A gun's reach from its WEAP max range times its style's Ranged Weapon Max Range Mult
/// (`range_mult`) [documented: GECK wiki Weapons, Combat Style], never beyond its
/// projectile's range ("Maximum distance the projectile will fire" [documented: GECK
/// wiki Projectile]); 0 for a range means it has none. `blast`: its projectile's
/// explosion radius, 0 without one.
pub fn gun_reach(max_range: f32, range_mult: f32, projectile_range: f32, blast: f32) -> GunReach {
    let weapon = (max_range > 0.0).then_some(max_range * range_mult.max(0.0));
    let projectile = (projectile_range > 0.0).then_some(projectile_range);
    let reach = match (weapon, projectile) {
        (Some(w), Some(p)) => Some(w.min(p)),
        (w, p) => w.or(p),
    };
    GunReach { reach, blast: blast.max(0.0), flame: false, projectile }
}

impl GunReach {
    /// The distance it keeps from its target for its own explosion: the radius plus
    /// [`BLAST_MARGIN`]; 0 without one.
    pub fn clearance(&self) -> f32 {
        if self.blast > 0.0 {
            self.blast + BLAST_MARGIN
        } else {
            0.0
        }
    }

    /// Whether its reach also bars its shots: a flame or a projectile that explodes (the
    /// flamer, missiles, grenades and other explosives). An ordinary firearm keeps its
    /// reach only as the distance it fights from ([`GunReach::engage`]) and fires out to
    /// its projectile's range [design: owner's playtest list 7 item 40, "remove the
    /// minimum firing distance from all projectile based weapons except the flamer,
    /// missiles and explosives"; before, a pistol (Max Range 768) held fire beyond 768
    /// units and ran at its target without a shot].
    pub fn limited(&self) -> bool {
        self.flame || self.blast > 0.0
    }

    /// The farthest it fires, eyes to chest: its reach for a [`GunReach::limited`] gun,
    /// else its projectile's range; `None`: no limit.
    pub fn fire_limit(&self) -> Option<f32> {
        if self.limited() {
            self.reach
        } else {
            self.projectile
        }
    }

    /// Whether it holds fire at a target `distance` away (eyes to chest), and why.
    pub fn holds(&self, distance: f32) -> Option<RangeHold> {
        if self.fire_limit().is_some_and(|r| distance > r) {
            Some(RangeHold::Far)
        } else if distance < self.blast {
            Some(RangeHold::Blast)
        } else {
            None
        }
    }

    /// Where it stops closing in and beyond what it closes in again (`Awarenesses::engage`):
    /// [`GUN_RANGE_SHARE`] of its reach ([`FLAME_RANGE_SHARE`] for a flame), within
    /// [`GUN_ENGAGE_MIN`] (not for a flame) and [`GUN_ENGAGE_MAX`], clear of its blast
    /// (an area weapon, [`AREA_BLAST_SHARE`]: just clear of it), never beyond
    /// [`GUN_REACH_EDGE`] of its reach; it closes in again beyond the stop over the
    /// share, never beyond [`GUN_REACH_EDGE`] of its reach (nor nearer than the stop).
    pub fn engage(&self) -> (f32, f32) {
        let Some(r) = self.reach else { return (GUN_ENGAGE_MAX, GUN_ENGAGE_MAX / GUN_RANGE_SHARE) };
        let edge = r * GUN_REACH_EDGE;
        let (share, floor) = if self.flame { (FLAME_RANGE_SHARE, 0.0) } else { (GUN_RANGE_SHARE, GUN_ENGAGE_MIN.min(edge)) };
        let clear = self.clearance().min(edge);
        let stop = if self.blast >= r * AREA_BLAST_SHARE { clear.max(floor) } else { (r * share).max(floor).min(GUN_ENGAGE_MAX).max(clear) };
        (stop, (stop / share).min(GUN_ENGAGE_MAX / GUN_RANGE_SHARE).min(edge).max(stop))
    }
}

/// A gun's [`GunReach`] from its data: the projectile its default ammo fires (as
/// [`is_gun`] reads it) and that projectile's explosion.
pub(crate) fn gun_reach_of(c: &Combat, id: FormId, ws: &WeaponStats, range_mult: f32) -> GunReach {
    let chain = c.forms.chain(id, None);
    let projectile = chain.as_ref().and_then(|ch| ch.projectile).and_then(|p| c.forms.projectiles.get(&p));
    let blast = chain.as_ref().and_then(|ch| ch.explosion).and_then(|e| c.forms.explosions.get(&e)).map_or(0.0, |e| e.radius);
    let flame = projectile.is_some_and(|p| p.kind.as_deref() == Some("Flame"));
    GunReach { flame, ..gun_reach(ws.max_range, range_mult, projectile.map_or(0.0, |p| p.range), blast) }
}

/// Whether weapon `id` lobs the round its default ammo fires (a Securitron's grenades; not a
/// missile that only sinks a little, a hitscan shot, a beam or a flame):
/// `fnv_combat::body_weapon::Arm::lobs`.
pub(crate) fn lobs(c: &Combat, id: FormId) -> bool {
    let projectile = c.forms.chain(id, None).and_then(|ch| ch.projectile).and_then(|p| c.forms.projectiles.get(&p));
    projectile.is_some_and(lobbed)
}

/// The gravity factor from which a Missile's flight counts as lobbed ([`lobbed`]) [design:
/// the Mk I launcher's round is above it and the Mk II's missile below, observed: `fnvtool esm
/// decode`; where between the two the line runs is a hypothesis].
const LOB_GRAVITY: f32 = 1.0;

/// Whether this projectile is lobbed ([`lobs`]): a Lobber, or a Missile that falls at least as
/// fast as the world's gravity has things fall.
fn lobbed(p: &fnv_combat::data::ProjectileStats) -> bool {
    !p.has("Hitscan")
        && match p.kind.as_deref() {
            Some("Lobber") => true,
            Some("Missile") => p.gravity >= LOB_GRAVITY,
            _ => false,
        }
}

/// An attacker's (stop, close in again beyond) distances: a gun's by its [`GunReach`],
/// else by its melee reach (`arm_reach`, a creature's fallback without one).
pub fn engage(arm_reach: Option<f32>, gun: Option<GunReach>) -> (f32, f32) {
    match (gun, arm_reach) {
        (Some(g), _) => g.engage(),
        (None, reach) => {
            let reach = reach.unwrap_or(CREATURE_REACH);
            (reach * MELEE_ENGAGE_SHARE, reach)
        }
    }
}

/// (Stop, close in again beyond) distances for a creature with a gun up that goes for its
/// own attack first (`melee_first`: a Melee Only style, or short flames,
/// `fnv_combat::body_weapon::short_flame`): that attack's (`own`, [`creature_spacing`]), so
/// it closes in and strikes instead of standing at the gun's own distance [observed: the
/// original's lakelurk, centaur, suicide roboscorpion and fire gecko never stood off on open
/// ground, combat-ai.md §19, #9851, #9836]. Any other creature, or one with no such attack:
/// `None`, the gun's own [`engage`] [observed: Gojira stopped at about half its flame's
/// range and flamed on].
pub fn fire_closing_in(gun: Option<GunReach>, own: Option<(f32, f32)>, melee_first: bool) -> Option<(f32, f32)> {
    own.filter(|_| gun.is_some() && melee_first)
}

/// How an NPC moves as it fires, for its shot's spread: [`Stance::moving`] and
/// [`Stance::running`] (docs/design/combat-ai.md, aiming down the sights).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ShotGait {
    pub moving: bool,
    pub running: bool,
}

/// The shooter's most recent gait from its locomotion [design]: its velocity (the actor's
/// axes and own scale, units per second, `Locomotion::velocity`), its clips' pace
/// (`Locomotion::pace`) and the move its clips play (`Locomotion::blend`). Moving, in
/// any direction, while the velocity at the clips' pace is at least the speed a walk
/// clip starts at (`fnv_actor::locomotion::STAND_SPEED`, as `choose` judges it); running
/// while the move playing is a run clip, the walk/run choice its own clips make (so a
/// small actor running slowly in world units still runs, and a fast creature at its
/// walk still walks; no fixed speed cut-off). A velocity of nought is standing, even
/// while the last run clip still plays; no locomotion is standing too. The locomotion is
/// read as `fight` finds it, before `locomotion::drive` chooses this frame's clip and
/// unordered against the walker's velocity update: up to a frame old at a start, a stop
/// or a change between walk and run.
pub(crate) fn shot_gait(locomotion: Option<([f32; 2], f32, fnv_actor::locomotion::Move)>) -> ShotGait {
    use fnv_actor::locomotion::{Move as Clip, STAND_SPEED};
    let Some((v, pace, mv)) = locomotion else { return ShotGait::default() };
    let pace = if pace > 0.0 { pace } else { 1.0 };
    let moving = v[0].hypot(v[1]) / pace >= STAND_SPEED;
    let running = moving && matches!(mv, Clip::FastForward | Clip::FastBackward | Clip::FastLeft | Clip::FastRight);
    ShotGait { moving, running }
}

/// An NPC shot's stance for the actor spread: the player's formula (`fnv_combat::spread`)
/// with its sights, crouch (no standing term, §14.2), gait ([`shot_gait`]), weapon skill,
/// Strength and crippled left arm, right arm and head; never in the air, no spread perks
/// [design: NPCs keep the player's formula].
pub(crate) fn shot_stance(aiming: bool, crouched: bool, gait: ShotGait, skill: f32, strength: f32, [left_arm_crippled, right_arm_crippled, head_crippled]: [bool; 3]) -> Stance {
    Stance { aiming, moving: gait.moving, running: gait.running, sneaking: crouched, airborne: false, skill, strength, aiming_move_divisor: 1.0, strength_req_cut: 0.0, left_arm_crippled, right_arm_crippled, head_crippled }
}

/// An NPC shot's actor spread for its stance ([`shot_stance`]), spread units; none under
/// SetNoGunWobble (`fnv_extender::nvse_jip14`, `wobble_off`).
pub(crate) fn shot_spread(r: &fnv_combat::tuning::Rules, t: &fnv_combat::tuning::CombatTuning, ws: &WeaponStats, st: &Stance, wobble_off: bool) -> f32 {
    if wobble_off {
        0.0
    } else {
        spread::actor_spread(r, t, ws, st)
    }
}

/// The extra spread of an actor that has fired at its target for `firing` seconds.
pub fn settling(firing: f32) -> f32 {
    SETTLE_DEGREES * (1.0 - firing / SETTLE_SECONDS).clamp(0.0, 1.0)
}

fn reach_of(c: &Combat, arm: &Arm, scale: f32) -> f32 {
    match arm {
        Arm::Gun(_) => 0.0,
        Arm::Melee(w) => w.or(c.fists_id()).and_then(|w| c.forms.weapons.get(&w)).map_or(CREATURE_REACH, |w| fnv_combat::damage::melee_reach(&c.rules, w, scale)),
        Arm::Creature(_, reach) => *reach,
    }
}

pub(crate) fn is_gun(c: &Combat, w: &WeaponStats, id: FormId) -> bool {
    AttackKind::of(w) == AttackKind::Gun && c.forms.chain(id, None).is_some_and(|ch| ch.projectile.is_some())
}

/// What is drawn on whom: weapons in hand, creatures' body weapons, creatures with a melee
/// arm, and those that have put their body weapons away.
type Drawn<'w, 's> = (
    Query<'w, 's, &'static HeldWeapon>,
    Query<'w, 's, &'static BodyWeapon>,
    Query<'w, 's, (&'static ActorRig, &'static BodyMelee)>,
    Query<'w, 's, &'static ActorRig, With<BodyWeaponsAway>>,
);

/// The navmesh, the player's place, the battle's counts, and who the AI moves.
type Where<'w> = (Option<Res<'w, NavState>>, Option<Res<'w, Location>>, ResMut<'w, Battle>, Option<Res<'w, crate::residents::Residents>>);

/// Whether a hit reaction that began at `at` and lasts `length` seconds still plays at
/// `clock`: the actor staggers (`Flinch` stays on it after the clip ends).
fn staggers(at: f32, length: f32, clock: f32) -> bool {
    clock < at + length
}

/// Whether an opponent counts as recoiling for its attacker's combat style (Recoil/Stagger
/// Bonus): its blow was blocked and it still recoils, or it staggers (#7379).
fn recoils(recoil_until: f32, staggering: bool, clock: f32) -> bool {
    recoil_until > clock || staggering
}

type Fought<'w> = (Entity, &'w ActorRig, &'w GlobalTransform, &'w InheritedVisibility, Option<&'w WeaponHold>, Has<Dying>, Has<Corpse>, Option<&'w Flinch>, Option<&'w ActorIdle>, Option<&'w Locomotion>);

/// The share of its running speed a fighter keeps (`Awarenesses::pace`, read by the AI
/// that moves it): a two-handed weapon drawn costs `fMove2HBigPenalty` of it (item 61).
/// A creature's own running speed (its run clip's pace) is the AI's
/// (`fnv_ai::Ai::speeds`, set by `creature_pace.rs`); this was where creatures were held
/// below the people's running speed (the owner's playtest list 5 item 25).
fn pace(two_handed_drawn: bool, penalty: f32) -> f32 {
    if two_handed_drawn {
        (1.0 - penalty).clamp(0.1, 1.0)
    } else {
        1.0
    }
}

/// The embedded gun (WEAP Embedded Weapon, a projectile) among `me`'s items whose NNAM
/// node is in its skeleton (`names`) and which its weapon list lets it fight with
/// (`Game::may_fight_with`, #6656): the one it shoots with at a target `distance` away,
/// `current` in use (#7143). A creature with body arms (`body_weapons.rs`: every one whose
/// skeleton has its weapons' stances, the securitrons' too) has a gun drawn by the same
/// rule and does not come here.
fn embedded_gun(c: &Combat, g: &fnv_game::Game, me: FormId, names: &[Option<String>], style: Option<&fnv_game::data::CombatStyleDef>, distance: f32, current: Option<FormId>) -> Option<FormId> {
    let usable = |id: &FormId| {
        c.forms.weapons.get(id).is_some_and(|ws| ws.embedded && is_gun(c, ws, *id) && ws.embedded_node.as_deref().is_some_and(|n| embedded_node_index(names, n).is_some())) && g.may_fight_with(me, *id)
    };
    let world = &g.world;
    let equipped = world.equipment(me).unwrap_or_default();
    let carried = world.peek(me).and_then(|s| s.inventory.as_ref()).into_iter().flat_map(|inv| inv.iter().map(|(id, _)| id));
    let guns: Vec<FormId> = equipped.into_iter().chain(carried).filter(usable).collect();
    // SetPreventWeaponSwitch: the gun in use stays (`Game::prevent_weapon_switch`).
    if let Some(gun) = current.filter(|w| guns.contains(w) && g.prevent_weapon_switch(me)) {
        return Some(gun);
    }
    let arms: Vec<(FormId, body_weapon::Arm)> = guns
        .into_iter()
        .filter_map(|id| {
            let ws = c.forms.weapons.get(&id)?;
            let blast = if style.is_some_and(|s| s.ignore_damaging_self) { 0.0 } else { gun_reach_of(c, id, ws, 1.0).blast };
            Some((id, body_weapon::gun_arm(ws, blast, lobs(c, id), style.map_or(1.0, |s| s.range_mult.1))))
        })
        .collect();
    embedded_choice(arms, distance, current)
}

/// Of the embedded `guns`, equipped first, then as carried, the one for a target
/// `distance` away (`fnv_combat::body_weapon::choose`); the first of equals.
fn embedded_choice(mut guns: Vec<(FormId, body_weapon::Arm)>, distance: f32, current: Option<FormId>) -> Option<FormId> {
    // The rule takes the last of equals.
    guns.reverse();
    let arms: Vec<body_weapon::Arm> = guns.iter().map(|g| g.1).collect();
    let current = guns.iter().position(|g| Some(g.0) == current);
    body_weapon::choose(&arms, distance, current).map(|i| guns[i].0)
}

/// The index of the skeleton node named `node` (an embedded weapon's NNAM), matched
/// without regard to case.
pub fn embedded_node_index(names: &[Option<String>], node: &str) -> Option<usize> {
    names.iter().position(|n| n.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(node)))
}

/// Whether a weapon use keeps `fight` off an actor (`use_weapon`): a script's use for
/// as long as it lasts (it comes first); a melee use whose last blow is still to land
/// (`landing`, `use_weapon::Shooters::landing`), which the shooter goes on with; and a
/// use still to be carried out (`active`, `Game::active_weapon_use`). Out of a combat
/// state (`in_combat`, `State::in_combat`) that is any such use, as before #2120. In one
/// it is a package's only when the package continues during combat (#2120), and then
/// only while the shooter acts on it this frame (`use_weapon::acts_on`: in place, its
/// target having a drawn or placed aim point, `target_available`): a missing target
/// position or an actor still on its way leaves ordinary attacks in charge (#2145,
/// #2652). So the shooter and the ordinary attacks do not take turns on one actor;
/// once the use is spent and
/// landed, or let go, the fight takes the actor back. `shoot` and `fight` are not
/// ordered, so in the frame a use begins or ends one of them may still act on the state
/// the other has just left [design].
fn weapon_use_holds_fight(any: Option<&fnv_game::use_weapon::WeaponUse>, active: Option<&fnv_game::use_weapon::WeaponUse>, in_combat: bool, target_available: bool, landing: bool) -> bool {
    any.is_some_and(|w| w.source == fnv_game::use_weapon::Source::Script) || landing || active.is_some_and(|w| !in_combat || crate::use_weapon::acts_on(w, target_available))
}

/// Whether an actor a weapon use holds the fight for keeps its fight's state (its
/// `Fighter`, engage distance, aim, pace and post, which `fight` drops for an actor it no
/// longer has): a package's use still to be carried out (`active`) while the actor is in
/// Combat (`fighting`, the state `fight` acts in), which is one whose package continues
/// during combat. It hands the actor back and forth as the shooter can act on it or not
/// (`use_weapon::acts_on`), so a target flickering among the drawn people does not start
/// its fight again from nothing (its sight time, magazine) each time (#2145 review)
/// [design]. A script's use, a package's last melee blow landing (no longer active), and
/// Alert and Lost drop it, as before.
fn keeps_fight(active: Option<&fnv_game::use_weapon::WeaponUse>, fighting: bool) -> bool {
    fighting && active.is_some_and(|w| matches!(w.source, fnv_game::use_weapon::Source::Package(_)))
}

/// What `fight` does this frame with an actor and its weapon use, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UseHold {
    /// No use in the way: it fights (when in Combat).
    Free,
    /// It has a use still to be carried out that the shooter cannot act on: it fights,
    /// and the use is marked taken over (`Game::weapon_use_taken`).
    Taken,
    /// A use holds the fight and its fight's state is kept ([`keeps_fight`]), nothing of
    /// its own attack left under way ([`hold_for_use`]).
    Kept,
    /// Nothing to fight this frame (a use holds it and its state goes, or it is not in
    /// Combat): its fight's state is dropped, as before.
    Out,
}

/// [`UseHold`] from [`weapon_use_holds_fight`] and [`keeps_fight`] (#2145 review).
fn use_hold(any: Option<&fnv_game::use_weapon::WeaponUse>, active: Option<&fnv_game::use_weapon::WeaponUse>, state: State, target_available: bool, landing: bool) -> UseHold {
    if weapon_use_holds_fight(any, active, state.in_combat(), target_available, landing) {
        if keeps_fight(active, state == State::Combat) {
            UseHold::Kept
        } else {
            UseHold::Out
        }
    } else if state != State::Combat {
        UseHold::Out
    } else if active.is_some() {
        UseHold::Taken
    } else {
        UseHold::Free
    }
}

/// A kept fighter while the shooter has its actor ([`UseHold::Kept`]): nothing of its
/// own attack is left under way, since `fight` does not step it meanwhile and the
/// shooter's attacks are the ones that count. Blows begun and not landed are let go, a
/// gun's shot or reload under way is settled ([`settle_for_use`]), its melee guard is
/// lowered and a reaction to an opponent's blow dropped (other fighters read `block` as
/// it guarding, and an overdue `react` would raise a guard against an old blow on its
/// first frame back; the opponent's blows begun meanwhile are marked unseen,
/// `Fighter::opp_blows_unseen`, so none of them raises one either), and its combat crouch ends (the caller takes it out of
/// `Awareness::crouching`; the stance rolls run again once the fight has the actor back).
/// Its sight time, magazine, post and the rest stay (#2145 review) [design].
/// Seconds a fighter keeps its combat state (tactic timers, cover/flank rolls, magazine,
/// anchor) when its target briefly leaves the drawn area (e.g. steps through a load door)
/// or slips into `State::Lost`, so a returning target does not make the whole squad drop
/// its fight and re-plan from scratch [design, #3224].
const TARGET_ABSENT_GRACE: f32 = 5.0;

/// Whether a fighter whose target is temporarily not drawn or briefly Lost keeps its
/// combat state for [`TARGET_ABSENT_GRACE`] instead of being dropped and re-planned on
/// return [design, #3224].
fn keep_fighter_while_target_absent(fighter: &mut Fighter, state: State, target_tracked: bool, target_alive_and_present: bool, clock: f32) -> bool {
    if !matches!(state, State::Combat | State::Lost) || !target_tracked || !target_alive_and_present {
        return false;
    }
    let since = *fighter.target_absent_since.get_or_insert(clock);
    if clock - since < TARGET_ABSENT_GRACE {
        hold_for_use(fighter);
        true
    } else {
        false
    }
}

fn hold_for_use(x: &mut Fighter) {
    x.blows.clear();
    x.swing = None;
    x.recover = false;
    // The pause is not a gap between its blows (the pace summary's).
    x.last_blow_at = None;
    x.block = None;
    x.react = None;
    x.opp_blows_unseen = true;
    x.crouched_since = None;
    settle_for_use(x.ranged.as_mut());
}

/// A gun's cycle handed to the shooter: a pull under way (spin-up, wind-up) is let go and
/// so is a reload, back to Ready. It is settled rather than stepped with the trigger off:
/// a step would still fire a committed wind-up (`fnv_combat::attack`), and nothing plays
/// the fight's reload clip or sound while the shooter has the actor. Settled, nothing
/// reports it reloading or busy (`Fighters::reloading`, `Fighters::busy`) while the
/// shooter fires. A reload let go leaves the magazine as it was (rounds already put in
/// by a round-by-round reload stay), and the fight reloads at once on its first frame
/// back if that holds less than one shot; a gun partly loaded, or full with only its
/// close still to play, fires on without that clip [design].
fn settle_for_use(ranged: Option<&mut RangedAttack>) {
    if let Some((cycle, _)) = ranged.and_then(RangedAttack::firearm_mut) {
        if cycle.reloading() || matches!(cycle.phase, GunPhase::SpinUp { .. } | GunPhase::WindUp { .. }) {
            cycle.phase = GunPhase::Ready;
        }
    }
}

/// Whether [`fight`] leaves out what cannot change a fight: the whole table of who is where
/// while nobody fights, and going through every fighter's state again for each fighter.
/// `NVF_FIGHT_LEAN=0` works all of it out as before; the fights are the same.
fn lean_fight() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_FIGHT_LEAN").is_none_or(|v| v != "0"))
}

/// What the other fighters ask of one: its target, whether it fights with a gun, and
/// whether it has fired it ([`Fighter::opened_fire`]). A few bytes each, side by side,
/// instead of a walk through all of every [`Fighter`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seat {
    id: u32,
    target: FormId,
    gun: bool,
    opened: bool,
}

/// Everyone's [`Seat`] in the order `fighters` gives them. Written again whenever a fighter
/// is added or changes its target or arm; `opened` is the one thing that changes besides.
fn seat(fighters: &HashMap<u32, Fighter>, seats: &mut Vec<Seat>) {
    seats.clear();
    seats.extend(fighters.iter().map(|(id, x)| Seat { id: *id, target: x.target, gun: matches!(x.arm, Arm::Gun(_)), opened: x.opened_fire }));
}

/// Links into the current seats. Build backwards so ties still go to the first
/// fighter in the table. Flight and opening fire can change between two turns,
/// so those are read when following a link.
#[derive(Default)]
struct Targets {
    first: HashMap<u32, usize>,
    next: Vec<Option<usize>>,
    guns: Vec<usize>,
}

impl Targets {
    fn rebuild(&mut self, seats: &[Seat]) {
        self.first.clear();
        self.next.clear();
        self.next.resize(seats.len(), None);
        self.guns.clear();
        for (i, s) in seats.iter().enumerate().rev() {
            if s.gun {
                self.next[i] = self.first.insert(s.target.0, i);
                self.guns.push(i);
            }
        }
    }

    fn aiming<'a>(&'a self, seats: &'a [Seat], target: FormId) -> impl Iterator<Item = &'a Seat> {
        std::iter::successors(self.first.get(&target.0).copied(), move |&i| self.next[i]).map(move |i| &seats[i])
    }
}

// Only lookup tables may keep their capacity. In particular, changing the capacity
// of places could change who is first in the line of fire.
#[derive(Default)]
pub(crate) struct FightScratch {
    crouched_now: HashSet<u32>,
    weapons: HashMap<u32, FormId>,
    strikes_near: HashSet<u32>,
    own_beside_gun: std::collections::HashSet<u32>,
    guns_away: std::collections::HashSet<u32>,
    muzzle_at: HashMap<u32, V3>,
    staggering_now: HashSet<u32>,
    chests: Vec<(u32, V3)>,
    seats: Vec<Seat>,
    targets: Targets,
    flank: Vec<u32>,
    guard: Vec<(u32, V3)>,
    threats: Vec<(u32, V3)>,
    present: HashSet<u32>,
    staying: Vec<u32>,
}

fn index_fight() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_FIGHT_INDEX").is_none_or(|v| v != "0"))
}

/// One frame of every fight (module notes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn fight(
    mut scratch: Local<FightScratch>,
    time: Res<Time>,
    mut fighters: ResMut<Fighters>,
    mut combat: ResMut<Combat>,
    mut script: Option<ResMut<ScriptState>>,
    mut sim: ResMut<SimState>,
    player: Option<Res<Player>>,
    (blocks, mut phys): (Option<Res<ActorBlocks>>, Option<ResMut<PhysState>>),
    motion: Option<Res<nvf_codemods::codemod_p4a::MotionFrame>>,
    (nav, location, mut battle, residents): Where,
    actors: Query<Fought>,
    (held, body, body_melee, body_away): Drawn,
    (muzzles, nodes, staged): (Query<(&Muzzle, &GlobalTransform)>, Query<&GlobalTransform>, crate::world::StagedHold),
    (mut fire, mut strike, mut anims, mut knocks): (MessageWriter<ActorFire>, MessageWriter<ActorStrike>, MessageWriter<PlayAttack>, Option<MessageReader<Knockback>>),
    (mut times, shooters, door): (ResMut<AttackTimes>, Option<Res<crate::use_weapon::Shooters>>, Option<Res<nvf_play::seamless::Staged>>),
    (cstats, control, mut grenade_probe): (Option<Res<CombatStats>>, Option<Res<PlayerControl>>, ResMut<nvf_play::combat::held_grenade_probe::Probe>),
) {
    let dt = time.delta_secs();
    let Some(rt) = script.as_deref_mut().and_then(|s| s.rt.as_mut()) else { return };
    // A menu or a conversation holds the game; so does a loading screen (`Game::loading`) or
    // a seamless door's black from E on (`Staged::holds_world`): nobody opens fire through
    // it (#5771).
    if rt.game.time_held() || rt.game.loading || door.is_some_and(|d| d.holds_world()) {
        return;
    }
    // Blows blocked since last frame (docs/design/combat-ai.md §14.3).
    let blocked_blows: Vec<BlockedBlow> = std::mem::take(&mut combat.blocked_blows);
    let lean = lean_fight();
    // Nobody fights, and nobody's fight is left to end: only an actor in Combat gets past
    // `use_hold` below, so nothing is asked of the tables made here.
    let quiet = lean && fighters.fighters.is_empty() && fighters.block_hits.is_empty() && blocked_blows.is_empty() && !rt.game.awareness.actors.values().any(|a| a.state == State::Combat);
    let indexed = lean && index_fight();
    if !indexed {
        *scratch = FightScratch::default();
    }
    let FightScratch {
        crouched_now, weapons, strikes_near, own_beside_gun, guns_away, muzzle_at, staggering_now,
        chests, seats, targets, flank, guard, threats, present, staying: still,
    } = &mut *scratch;
    // Whom blows pushed back since last frame (`Push`).
    let knocked: HashMap<u32, Knockback> = knocks.as_mut().map(|r| r.read().map(|k| (k.form_id, *k)).collect()).unwrap_or_default();
    // Who is crouched to fire: their eyes are lower (§14.2).
    crouched_now.clear();
    crouched_now.extend(rt.game.awareness.crouching.iter().map(|a| a.0));
    let mut guarding: HashMap<FormId, [f32; 2]> = HashMap::new();
    let c = &*combat;
    // The weapon drawn on each actor: its model's, or a creature's body weapon in use
    // (`body_weapons.rs`).
    weapons.clear();
    if !quiet {
        weapons.extend(held.iter().map(|h| (h.reference, h.weapon)).chain(body.iter().map(|b| (b.reference, b.weapon))));
    }
    // Creatures with a melee body arm: they strike a target too near rather than step
    // back from it (`body_weapons.rs`).
    strikes_near.clear();
    own_beside_gun.clear();
    for (r, m) in &body_melee {
        strikes_near.insert(r.reference);
        if indexed && m.own {
            own_beside_gun.insert(r.reference);
        }
    }
    // Of those, the ones that can use a body gun and their own attack in turn.
    if indexed {
        // Reuse this set until the holstered weapons are read below.
        guns_away.clear();
        guns_away.extend(body.iter().map(|b| b.reference));
        own_beside_gun.retain(|id| guns_away.contains(id));
    } else {
        own_beside_gun.extend(body.iter().map(|b| b.reference).filter(|id| body_melee.iter().any(|(r, m)| m.own && r.reference == *id)));
    }
    // Creatures that have put their body weapons away: their own attack, no embedded gun.
    guns_away.clear();
    guns_away.extend(body_away.iter().map(|r| r.reference));
    muzzle_at.clear();
    if !quiet {
        muzzle_at.extend(muzzles.iter().map(|(m, g)| (m.reference, bevy_to_game(g.translation()).to_array())));
    }
    // A creature's embedded weapon shoots from the node its WEAP names (NNAM), where its
    // skeleton has it (module notes).
    let rigs: HashMap<u32, &ActorRig> = if quiet { HashMap::default() } else { actors.iter().map(|(_, rig, ..)| (rig.reference, rig)).collect() };
    let embedded_at = |id: u32, ws: &WeaponStats| -> Option<V3> {
        let node = ws.embedded_node.as_deref().filter(|_| ws.embedded)?;
        let rig = rigs.get(&id)?;
        let i = embedded_node_index(&rig.skel.names, node)?;
        nodes.get(*rig.nodes.get(i)?).ok().map(|g| bevy_to_game(g.translation()).to_array())
    };
    // Where everyone is: feet and chest (game space), and size. Not the staged place's
    // actors (behind a seamless door, `world::in_staged_place`): nobody there fights or is
    // fought from here, as nobody in an unloaded place is.
    let mut places: HashMap<u32, (V3, V3, f32)> = HashMap::new();
    let clock = time.elapsed_secs();
    staggering_now.clear();
    for (e, rig, g, vis, _, dying, corpse, flinch, ..) in &actors {
        if quiet {
            break;
        }
        if indexed && flinch.is_some_and(|fl| staggers(fl.at, fl.clip.clip.length(), clock)) {
            staggering_now.insert(rig.reference);
        }
        if vis.get() && !dying && !corpse && !crate::world::in_staged_place(&staged, e) {
            let feet = bevy_to_game(g.translation()).to_array();
            let scale = g.affine().transform_vector3(Vec3::Z).length().max(0.1);
            let eye = EYE_HEIGHT * scale * if crouched_now.contains(&rig.reference) { stance::CROUCH_EYE } else { 1.0 };
            places.insert(rig.reference, (feet, crate::detection::eyes_of(phys.as_deref(), rig.reference, feet, eye), scale));
        }
    }
    if let Some(p) = player.as_deref() {
        places.insert(FormId::PLAYER_REF.0, (p.feet, p.eye(), 1.0));
    }
    // Everyone's place again, chests and nothing else, for each gunman's line of fire: in
    // the same order, as the first one found in the way is the one it steps aside from.
    chests.clear();
    if lean {
        chests.extend(places.iter().map(|(k, p)| (*k, [p.0[0], p.0[1], p.0[2] + (p.1[2] - p.0[2]) * CHEST])));
    }
    // The gap between an actor's body and its target's, when both are known.
    let bodies = if quiet { CombatBodies::new(None, None) } else { CombatBodies::new(phys.as_deref(), blocks.as_deref()) };
    let gap = |me: u32, target: u32, feet: V3, tfeet: V3| bodies.gap_at(me, target, feet, tfeet);
    let bodies_near = &bodies;
    // The two bodies' radii summed, which a melee reach is counted beyond (`melee_spacing`).
    let radii = |me: u32, target: u32| bodies.radii(me, target);
    let f = &mut *fighters;
    f.poses.clear();
    f.drawn_locks = std::mem::take(&mut f.locks);
    if f.stance_rng == 0 {
        f.stance_rng = 0x2545_F491_4F6C_DD1D;
    }
    if f.power_rng == 0 {
        f.power_rng = 0xD1B5_4A32_D192_ED03;
    }
    if f.people_power_rng == 0 {
        f.people_power_rng = 0x2545_F491_4F6C_DD1D;
    }
    if f.swing_rng == 0 {
        f.swing_rng = 0x9E37_79B9_7F4A_7C15;
    }
    if f.lunge_rng == 0 {
        f.lunge_rng = 0x94D0_49BB_1331_11EB;
    }
    if f.maneuver_rng == 0 {
        f.maneuver_rng = 0xBF58_476D_1CE4_E5B9;
    }
    if f.grenade_rng == 0 {
        f.grenade_rng = 0x6A09_E667_F3BC_C909;
    }
    let gravity = phys.as_deref().map_or(686.0, |p| p.world.params.gravity);
    // Live grenades, to get away from (§17.7).
    let grenades = c.live_grenades();
    let space = location.as_deref().map(|l| l.interior.map_or(Space::World(l.world), Space::Interior));
    let nav = nav.as_deref().map(|n| n.graph.as_ref());
    still.clear();
    // The player's swings (its blows, for those fighting it in close combat).
    let swings = cstats.as_deref().map_or(0, |s| s.swings);
    if swings > f.player_swings {
        f.player_swing_at = clock;
    }
    f.player_swings = swings;
    let player_close = matches!(player_arm(c), Arm::Melee(_));
    let player_blocking = player_close && control.as_deref().is_some_and(|k| k.aiming);
    // Who staggers now (a hit reaction still playing; `Flinch` stays after its clip,
    // `locomotion.rs`): an opponent staggering counts for the combat style's Recoil/Stagger
    // Bonus as one recoiling does [documented: GECK wiki Combat Style] (#7379).
    if !indexed {
        staggering_now.extend(actors.iter().filter(|_| !quiet).filter(|(.., flinch, _, _)| flinch.is_some_and(|fl| staggers(fl.at, fl.clip.clip.length(), clock))).map(|(_, rig, ..)| rig.reference));
    }
    let player_staggering = c.player_flinching() || c.player_recoiling();
    with_world(rt, &mut sim, |rt| {
        // Each actor's factions, read by every comrade and hostility check below, are kept
        // for the frame (`Game::begin_faction_frame`). Begun on the played world: it reads
        // the clock there for crimes that expired (#2467).
        rt.game.begin_faction_frame();
        let g = &mut rt.game;
        // Blocked blows: the attacker recoils, the blocker plays its block hit (§14.3).
        for b in &blocked_blows {
            if let Some(x) = f.fighters.get_mut(&b.attacker.0) {
                x.recoil_until = clock + stance::RECOIL_SECONDS;
                x.blows.clear();
                x.swing = None;
                x.recover = false;
                x.last_blow_at = None;
                f.stats.recoils += 1;
                info!("npc combat: {} recoils: its blow was blocked by {}", tactics::who(g, b.attacker), tactics::who(g, b.blocker));
                anims.write(PlayAttack { actor: b.attacker.0, weapon: weapons.get(&b.attacker.0).copied(), melee: true, sights: false, kind: Move::Recoil, power: None, swing: None });
            } else if f.puppets.contains_key(&b.attacker.0) && !weapons.get(&b.attacker.0).is_some_and(|w| c.forms.weapons.get(w).is_some_and(|w| w.automatic)) {
                // A co-op guest's blow: its own game has it recoil, and so does its stand-in.
                info!("npc combat: a guest's stand-in {} recoils: its blow was blocked by {}", b.attacker, tactics::who(g, b.blocker));
                anims.write(PlayAttack { actor: b.attacker.0, weapon: weapons.get(&b.attacker.0).copied(), melee: true, sights: false, kind: Move::Recoil, power: None, swing: None });
            }
            // A co-op guest's stand-in blocks, too (`Fighters::puppets`): it plays its block hit.
            let stand_in = f.puppets.contains_key(&b.blocker.0);
            if f.fighters.contains_key(&b.blocker.0) || stand_in {
                if !stand_in {
                    f.stats.blocked += 1;
                    let n = f.block_hits.entry(b.blocker.0).or_insert(0);
                    *n = n.wrapping_add(1);
                }
                anims.write(PlayAttack { actor: b.blocker.0, weapon: weapons.get(&b.blocker.0).copied(), melee: true, sights: false, kind: Move::BlockHit, power: None, swing: None });
            }
        }
        // No use is taken over until the fight says so again this frame.
        g.weapon_uses_untaken();
        if lean {
            seat(&f.fighters, seats);
            if indexed {
                targets.rebuild(seats);
            }
        }
        for (_, rig, global, _, hold, _, _, flinch, idle, loco) in &actors {
            if quiet {
                break;
            }
            let id = rig.reference;
            let me = FormId(id);
            let Some(&(feet, eyes, scale)) = places.get(&id) else { continue };
            // ToggleActorsAI or SetActorsAI 0: it does not fight.
            if g.ai_off(me) {
                continue;
            }
            // SetUnconscious 1 (or knocked out): it does not fight (#7048).
            // Game::hostility treats an out_cold() actor as a non-combatant, and
            // SetUnconscious alone does not insert the Dying component (§5.1-5.2).
            if g.is_out_cold(me) {
                continue;
            }
            // A weapon use being carried out fires instead (`use_weapon`), while the
            // shooter acts on it (`weapon_use_holds_fight`).
            let landing = g.weapon_use(me).is_some_and(|w| shooters.as_deref().is_some_and(|s| s.landing(id, w.seq)));
            let target_available = g.weapon_use(me).is_some_and(|w| places.contains_key(&w.target.0) || crate::use_weapon::target_place(g, me, w.target).is_some());
            match use_hold(g.weapon_use(me), g.active_weapon_use(me), g.awareness.state(me), target_available, landing) {
                // The hand-over goes back and forth as the use's target comes and goes
                // among the available targets: its fight is kept as it is meanwhile.
                UseHold::Kept => {
                    if let Some(x) = f.fighters.get_mut(&id) {
                        hold_for_use(x);
                        g.awareness.crouching.remove(&me);
                        still.push(id);
                    }
                    continue;
                }
                UseHold::Out => continue,
                // A use the shooter cannot act on now: the fight has the actor, and it
                // turns to its enemy, not the use's target (`WeaponUse::taken`;
                // `fnv_ai::carry`, `residents::use_aim`).
                UseHold::Taken => g.weapon_use_taken(me),
                UseHold::Free => {}
            }
            let Some(aw) = g.awareness.get(me).filter(|a| matches!(a.state, State::Combat | State::Lost)) else { continue };
            // The target a script's StartCombat gave it is still to come (#10064). A coward
            // is off at once: the Silver Rush customer's fight is over before that.
            if aw.awaits_target() && !g.always_flees(me) {
                continue;
            }
            let Some(aw) = g.awareness.get(me) else { continue };
            // The target it detects; just after losing sight of it (still in Combat, not
            // yet Lost), the one detected last, so it keeps its distance to close in
            // (`fnv_ai::alert`) instead of standing where it cannot see [design: the
            // fiends at Cook-Cook's camp stood still behind a rise and went Lost and back
            // every few seconds].
            let latest = || aw.targets.iter().filter(|(_, t)| t.detected.is_some()).max_by(|x, y| x.1.detected.unwrap_or(0.0).total_cmp(&y.1.detected.unwrap_or(0.0))).map(|(id, t)| (*id, t));
            let visible_target = (aw.state == State::Combat)
                .then(|| aw.combat_target().or_else(latest))
                .flatten()
                .and_then(|(target, _)| places.get(&target.0).map(|&p| (target, p)));
            let Some((target, (tfeet, teyes, _))) = visible_target else {
                // Target briefly absent (e.g. stepped through a load door) or Lost: keep
                // the fighter's state and tactics across the grace window so the squad
                // does not drop its fight and re-plan from scratch on return (#3224).
                if let Some(x) = f.fighters.get_mut(&id) {
                    let tracked = aw.targets.contains_key(&x.target);
                    let alive_present = g.present(x.target) && !g.extra.get(&x.target).is_some_and(|e| e.dead);
                    if keep_fighter_while_target_absent(x, aw.state, tracked, alive_present, clock) {
                        g.awareness.aiming.remove(&me);
                        g.awareness.crouching.remove(&me);
                        still.push(id);
                    }
                }
                // Lost (its detection's memory over) or its foe gone from the drawn
                // area, a flight's last cornering ends: the foe coming back corners it
                // anew (`Game::threat_gone`, #7930).
                g.threat_gone(me);
                continue;
            };
            if let Some(x) = f.fighters.get_mut(&id) {
                x.target_absent_since = None;
            }
            still.push(id);
            // How fast it runs (`pace`).
            // Not for a creature's body weapon: it carries nothing in its hands (§19).
            let two = crate::attack_anims::drawn(hold) && weapons.get(&id).and_then(|w| c.forms.weapons.get(w)).is_some_and(|ws| ws.two_handed() && !ws.embedded);
            let p = pace(two, c.rules.move_2h_penalty);
            if g.awareness.pace_of(me) != p {
                info!(
                    "npc combat: {} {me} runs at {:.0}% of the running speed ({})",
                    g.data.name(me),
                    p * 100.0,
                    if two { "a two-handed weapon drawn" } else { "its own pace" }
                );
            }
            if p < 1.0 {
                g.awareness.pace.insert(me, p);
            } else {
                g.awareness.pace.remove(&me);
            }
            // What it fights with; its combat style may keep it to melee.
            let style_view = g.combat_style(me);
            let style = style_view.as_deref();
            // Its Max Targeting FOV (§17.5): a new target outside it is not taken up.
            let new_target = f.fighters.get(&id).is_none_or(|x| x.target != target);
            if new_target && style.is_some_and(|s| fnv_game::combat_style::outside_targeting_fov(s, facing_off(global, feet, tfeet))) {
                if f.fov_waits.insert((id, target.0)) {
                    f.stats.fov_waits += 1;
                    info!("npc combat: {} does not take up {}: outside its targeting field of view ({:.0}°)", tactics::who(g, me), tactics::who(g, target), style.map_or(0.0, |s| s.max_targeting_fov));
                }
                continue;
            }
            let melee_only = style.is_some_and(|s| s.weapon_restrictions == 1);
            // Melee Only is "melee/hand-to-hand as their primary weapon" [documented: GECK
            // wiki Combat Style], not their only one: a creature with a body gun and an
            // attack of its own fires the gun from afar, closing in all the time, and then
            // strikes [observed: lakelurk and centaur, combat-ai.md §19, #9851].
            // So does one whose flame reaches less far than the distance it starts shots from
            // (`body_weapons`): it only breathes fire at a target it cannot get to (#9836).
            let fires_closing_in = own_beside_gun.contains(&id) && (melee_only || f.melee_first.contains_key(&id));
            // Ranged Only: "will always use ranged weapons as their primary weapon"
            // [documented: GECK wiki Combat Style] (a creature's body arms: `body_weapons`).
            let ranged_only = style.is_some_and(|s| s.weapon_restrictions == 2);
            // A creature with nothing in its hands fights with an embedded gun whose node its
            // skeleton has (WEAP NNAM; module notes), unless it chose to put it away.
            let in_use = f.fighters.get(&id).and_then(|x| if let Arm::Gun(w) = x.arm { Some(w) } else { None });
            let held = weapons
                .get(&id)
                .copied()
                .or_else(|| rigs.get(&id).filter(|_| !guns_away.contains(&id)).and_then(|rig| embedded_gun(c, g, me, &rig.skel.names, style, flat(feet, tfeet), in_use)));
            let arm = arm_of(c, g, held, me, scale, melee_only && !fires_closing_in, rigs.get(&id).map(|r| r.skeleton.as_str()));
            // Its strength, and its target's, for the threat ratios.
            let (health, full) = g.health_now_and_full(me);
            // Its health counts its armour (`Game::combat_strength`, #5542).
            let mine = {
                let rated = arm_dps(c, g, me, &arm);
                g.combat_strength_at(me, health, rated)
            };
            g.awareness.tactics.strengths.insert(me, mine);
            // What its target fights with: close combat or a gun (§14).
            let tarm = if target == FormId::PLAYER_REF { player_arm(c) } else { f.fighters.get(&target.0).map(|x| x.arm.clone()).unwrap_or_else(|| arm_of(c, g, weapons.get(&target.0).copied(), target, 1.0, false, rigs.get(&target.0).map(|r| r.skeleton.as_str()))) };
            let target_close = !matches!(tarm, Arm::Gun(_));
            // People only crouch, block and bound (owner 2026-10-16: "only affect human
            // enemies not creatures"). By the base record, so a PlaceAtMe spawn counts as
            // well as a placed ACHR (#5541).
            let person = g.is_human_npc(me);
            if !f.fighters.contains_key(&target.0) || target == FormId::PLAYER_REF {
                let rated = arm_dps(c, g, target, &tarm);
                let theirs = g.combat_strength(target, rated);
                g.awareness.tactics.strengths.insert(target, theirs);
            }
            battle.side_of(g, id);
            battle.side_of(g, target.0);
            battle.fought(clock);
            // The other gunmen on this target; with those of its group it takes flank places
            // (`mates` below; whether two are comrades takes longer to say than the rest).
            if indexed {
                flank.clear();
                if matches!(arm, Arm::Gun(_)) {
                    flank.extend(targets.aiming(seats, target).filter(|s| s.id != id && !g.awareness.tactics.flights.contains_key(&FormId(s.id))).map(|s| s.id));
                }
            } else {
                *flank = if !lean {
                    f.fighters
                        .iter()
                        .filter(|(k, x)| **k != id && x.target == target && matches!(x.arm, Arm::Gun(_)) && !g.awareness.tactics.flights.contains_key(&FormId(**k)))
                        .map(|(k, _)| *k)
                        .collect()
                } else if matches!(arm, Arm::Gun(_)) {
                    seats.iter().filter(|s| s.gun && s.target == target && s.id != id && !g.awareness.tactics.flights.contains_key(&FormId(s.id))).map(|s| s.id).collect()
                } else {
                    // Only a gunman takes a flank place.
                    Vec::new()
                };
            }
            let gunmen = flank.as_slice();
            // Its opponent: blows begun, in a blow, blocking, recoiling, and when its blow on
            // the way lands (seconds).
            let (opp_blows, opp_attacking, opp_blocking, opp_recoiling, opp_hit_in) = if target == FormId::PLAYER_REF {
                (swings, clock - f.player_swing_at < stance::PLAYER_SWING_SECONDS, player_blocking, player_staggering, stance::PLAYER_SWING_HIT)
            } else {
                let opp_staggers = staggering_now.contains(&target.0);
                f.fighters.get(&target.0).map_or((0, false, false, opp_staggers, DEFAULT_HIT), |t| {
                    (t.blows_begun, !t.blows.is_empty(), t.block.is_some(), recoils(t.recoil_until, opp_staggers, clock), t.blows.iter().map(|b| b.0).fold(f32::MAX, f32::min).min(1.0))
                })
            };
            // Gunmen in a fight, where they are: a melee person may guard one of its group
            // (§14.4).
            if indexed {
                guard.clear();
                if person && matches!(arm, Arm::Melee(_)) {
                    guard.extend(targets.guns.iter().rev().map(|&i| &seats[i]).filter(|s| s.id != id && !g.awareness.tactics.flights.contains_key(&FormId(s.id))).filter_map(|s| places.get(&s.id).map(|p| (s.id, p.0))));
                }
            } else {
                *guard = if !person || !matches!(arm, Arm::Melee(_)) {
                    Vec::new()
                } else if lean {
                    seats
                        .iter()
                        .filter(|s| s.gun && s.id != id && !g.awareness.tactics.flights.contains_key(&FormId(s.id)))
                        .filter_map(|s| places.get(&s.id).map(|p| (s.id, p.0)))
                        .collect()
                } else {
                    f.fighters
                        .iter()
                        .filter(|(k, x)| **k != id && matches!(x.arm, Arm::Gun(_)) && !g.awareness.tactics.flights.contains_key(&FormId(**k)))
                        .filter_map(|(k, _)| places.get(k).map(|p| (*k, p.0)))
                        .collect()
                };
            }
            let gunners = guard.as_slice();
            let fresh = f.fighters.get(&id).is_none_or(|x| x.target != target || x.arm != arm);
            // Taking turns with its body guns, each has a magazine (#2739).
            let turns = f.turns.contains(&id);
            if fresh {
                // The same firearm on a new target keeps its magazine; a grenade
                // has only its own controller, whose deadlines live in grenade_at.
                let kept = f.fighters.get_mut(&id).filter(|x| x.arm == arm).and_then(|x| x.ranged.take());
                let ranged = match &arm {
                    Arm::Gun(w) => c.forms.weapons.get(w).map(|ws| {
                        RangedAttack::for_weapon(ws, kept, || {
                            let rate = teammate_attack_rate(g, me, Some(*w));
                            if rate != 1.0 {
                                info!("npc combat: {} {me} fires its {} at x{rate:.2} (the teammate perks)", g.data.name(me), g.data.name(*w));
                            }
                            let timing = Timing::of(ws, &ClipTiming::default(), &c.tuning).with_attack_rate(rate);
                            // A body weapon has no magazine until its creature's reload
                            // clip for it is known (below; `body_weapon::has_magazine`, #2739).
                            Cycle::new(ws, timing, !(turns || fnv_combat::body_weapon::has_magazine(ws.embedded, None)), ws.clip_size.max(1))
                        })
                    }),
                    _ => None,
                };
                let name = g.data.name(me);
                f.stats.fighters.insert(id, name.clone());
                info!("npc combat: {name} {me} fights {} with {}", if target == FormId::PLAYER_REF { "the player".to_string() } else { g.data.name(target) }, describe(c, &arm));
                // A new target keeps the fighter's tactics (its cover roll, its flight) and
                // its temperaments; a new fight draws them (§14.1).
                let (tactic, evade, temper, approach, anchor) = f.fighters.remove(&id).map(|x| (x.tactic, x.evade, Some(x.temper), Approach { charging: x.approach.charging, guarded: x.approach.guarded, ..Default::default() }, Some((x.anchor, x.anchor_health)))).unwrap_or_default();
                // Where the fight began (§17.4); a new target keeps it.
                let (anchor, anchor_health) = anchor.unwrap_or((feet, health));
                let temper = temper.unwrap_or_else(|| Temperament { crouch: next_unit(&mut f.stance_rng), cover: next_unit(&mut f.stance_rng), guard: next_unit(&mut f.stance_rng) });
                let stance_in = stance::between(stance::STANCE_DECIDE, next_unit(&mut f.stance_rng));
                f.fighters.insert(
                    id,
                    Fighter {
                        target,
                        arm: arm.clone(),
                        seen_for: 0.0,
                        firing_for: 0.0,
                        ranged,
                        strike_in: 0.0,
                        swim_noted: false,
                        pulled: false,
                        blows: Vec::new(),
                        sights: false,
                        ready_sights: None,
                        pull_in: 0.0,
                        burst: Default::default(),
                        confidence_mod: 0.0,
                        flee_check_in: 0.0,
                        tactic,
                        stagger_seen: None,
                        idle_hold_seen: None,
                        temper,
                        crouched_since: None,
                        still_for: 0.0,
                        last_feet: None,
                        stance_in,
                        unseen_for: 0.0,
                        block: None,
                        react: None,
                        seen_opp_blows: opp_blows,
                        opp_blows_unseen: false,
                        blows_begun: 0,
                        recoil_until: 0.0,
                        approach,
                        swing: None,
                        recover: false,
                        last_blow_at: None,
                        walk_feet: None,
                        velocity: [0.0, 0.0],
                        hiding: false,
                        hide_seen: 0.0,
                        hide_moves: 0,
                        reach_hide: None,
                        gun_blind_for: 0.0,
                        no_blow_for: 0.0,
                        range_held: None,
                        gun_waits: false,
                        opened_fire: false,
                        maneuver_until: 0.0,
                        dodge: None,
                        rush: None,
                        lunge_rolled: false,
                        lunge_at: 0.0,
                        run_up: RunUp::default(),
                        target_feet: None,
                        target_velocity: [0.0, 0.0],
                        target_walk: [0.0, 0.0],
                        push: None,
                        chased: None,
                        step_back: None,
                        anchor,
                        anchor_health,
                        leashed: false,
                        evade,
                        blast_held: None,
                        urgent_posted: None,
                        target_absent_since: None,
                    },
                );
                // This fight's confidence modifier, not for the foolhardy; the first
                // flee check within the update time [documented: GECK wiki Confidence].
                let threshold = g.confidence_threshold(me);
                let (lo, hi) = g.confidence_modifier_range();
                let update = g.threat_ratio_update_time() as f32;
                let (u1, u2) = (next_unit(&mut f.rng), next_unit(&mut f.rng));
                let x = f.fighters.get_mut(&id).expect("inserted");
                x.confidence_mod = if threshold > 0.0 { lo + (hi - lo) * u1 as f64 } else { 0.0 };
                x.flee_check_in = update * u2;
                if lean {
                    seat(&f.fighters, seats);
                    if indexed {
                        targets.rebuild(seats);
                    }
                }
            }
            // Its opponent is in the middle of a blow (the melee decision).
            let under_attack = opp_attacking;
            // Enemy gunmen firing at it, with their chests: it takes cover from them first
            // (combat_tactics, §12.6.1).
            let chest_of = |k: u32| places.get(&k).map(|p| (k, [p.0[0], p.0[1], p.0[2] + (p.1[2] - p.0[2]) * CHEST]));
            if indexed {
                threats.clear();
                if matches!(arm, Arm::Gun(_)) {
                    threats.extend(targets.aiming(seats, me).filter(|s| s.opened && s.id != id).filter_map(|s| chest_of(s.id)));
                }
            } else {
                *threats = if !lean {
                    f.fighters
                        .iter()
                        .filter(|(k, x)| **k != id && x.target == me && x.opened_fire && matches!(x.arm, Arm::Gun(_)))
                        .filter_map(|(k, _)| chest_of(*k))
                        .collect()
                } else if matches!(arm, Arm::Gun(_)) {
                    seats.iter().filter(|s| s.gun && s.opened && s.target == me && s.id != id).filter_map(|s| chest_of(s.id)).collect()
                } else {
                    // Only a gunman takes cover from them.
                    Vec::new()
                };
            }
            let shooters = threats.as_slice();
            let fighter = f.fighters.get_mut(&id).expect("inserted");
            let temper = fighter.temper;
            // A dodge or a run from a grenade the AI found no way to ends (§17.1, §17.7).
            if let Some(k) = fighter.urgent_posted {
                if g.awareness.tactics.posts.get(&me).map(|p| p.kind) != Some(k) {
                    fighter.dodge = None;
                    fighter.evade.stop(clock);
                    fighter.urgent_posted = None;
                }
            }
            // Confidence: once hurt, now and then, would it rather flee? At its flee spot,
            // attacked or cornered, does it stand and fight? (module notes)
            let away = (feet[0] - tfeet[0]).hypot(feet[1] - tfeet[1]);
            let sees_now = g.fighter_sees(me, target);
            fighter.flee_check_in -= dt;
            let gs = g.group_settings();
            match g.awareness.tactics.flights.get(&me).copied() {
                Some(fl) => {
                    // Its foe, seen, within the boost radius corners it once, not on every
                    // update it stays there: again after the flee wait, a fresh hit or the
                    // foe leaving the radius (`Game::cornered_anew`, #7053). Out of sight
                    // but still within the radius it is not cornered anew, and the last
                    // cornering stands (#7930): the radius is the foe's distance, sight
                    // only whether it corners now.
                    let in_radius = away <= gs.flee_boost_radius;
                    if let Some(arrived) = fl.arrived {
                        let at_spot = *fighter.tactic.fled_health.get_or_insert(health);
                        let hurt = health < at_spot - 0.5;
                        let cornered = g.cornered_anew(me, in_radius, sees_now, hurt);
                        let waited = g.time - arrived >= gs.flee_wait;
                        // Hurt, cornered, healed (a stimpak, #5542) or done waiting, it
                        // checks again; only hurt or cornered raise its confidence first
                        // (`fnv_game::combat_group::spot_check`).
                        if let Some(why) = fnv_game::combat_group::spot_check(health, at_spot, cornered, waited) {
                            if why.boosts() {
                                battle.boosts += 1;
                            }
                            fighter.tactic.fled_health = Some(health);
                            let check = g.recheck_at_flee_spot(me, why, fighter.confidence_mod);
                            let why_text = why.why();
                            if !check.flees {
                                battle.back_to_fight += 1;
                                info!("npc combat: {me_name} turns to fight {target_name} again ({why_text}; confidence rating now {})", check.rating, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                            } else if why.flees_on() {
                                g.start_flight(me, target, tfeet);
                                info!("npc combat: {me_name} flees on from {target_name} ({why_text})", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                            } else if why == fnv_game::combat_group::SpotCheck::Waited {
                                if let Some(fl) = g.awareness.tactics.flights.get_mut(&me) {
                                    fl.arrived = Some(g.time);
                                }
                            }
                        }
                    } else {
                        // On its way: never cornered, but the foe out of the radius ends
                        // the last cornering.
                        g.cornered_anew(me, in_radius, sees_now, false);
                    }
                }
                // A coward or a child checks at once, hurt or not (`Game::always_flees`,
                // `Game::never_fights`, #2438).
                None if fighter.flee_check_in <= 0.0 || g.always_flees(me) || g.never_fights(me) => {
                    fighter.flee_check_in = g.threat_ratio_update_time() as f32 * next_unit(&mut f.rng);
                    if health < full || g.always_flees(me) || g.never_fights(me) {
                        f.stats.flee_checks += 1;
                        let check = g.flee_check(me, fighter.confidence_mod);
                        if check.flees {
                            g.start_flight(me, target, tfeet);
                            fighter.tactic.fled_health = None;
                            fighter.tactic.cover = None;
                            fighter.hide_moves = 0;
                            f.stats.flees += 1;
                            let side = battle.side_of(g, id);
                            battle.sides[side].flights += 1;
                            // A coward the ratios alone would not send off says so: they
                            // send off only the hurt, so an unhurt one always does.
                            let by_ratio = check.personal || check.group_ratio.is_some_and(|r| fnv_game::combat_style::flees(r, check.threshold, fighter.confidence_mod));
                            if check.rating <= 0 && (!by_ratio || health >= full) {
                                info!("npc combat: {me_name} flees from {target_name}: its confidence is Cowardly (health {health:.0} of {full:.0})", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                            } else {
                                let (kind, ratio) = if check.personal { ("personal survival", check.personal_ratio) } else { ("group", check.group_ratio) };
                                info!(
                                    "npc combat: {me_name} flees from {target_name}: {kind} threat ratio {:.3} below its confidence {:.4} (rating {}, modifier {:+.2}; health {health:.0} of {full:.0})",
                                    ratio.unwrap_or(0.0),
                                    check.threshold,
                                    check.rating,
                                    fighter.confidence_mod,
                                    me_name = tactics::who(g, me),
                                    target_name = tactics::who(g, target)
                                );
                            }
                        }
                    }
                }
                None => {}
            }
            let flight = g.awareness.tactics.flights.get(&me).copied();
            // On its way to a better weapon (`fnv_ai::rearm`, combat-ai.md §22) it holds its
            // fire and takes no post, as a fleeing actor does.
            let fleeing = flight.is_some() || g.rearms.fetches.contains_key(&me);
            if let Some(fl) = flight {
                // How it fled, counted once: by its spot, or cornered.
                let key = (id, fl.since.to_bits());
                if !battle.counted_flights.contains(&key) {
                    match (fl.spot, fl.arrived) {
                        (Some((_, how)), _) => {
                            let k = match how {
                                fnv_game::combat_group::FleeBy::Door { .. } => 0,
                                fnv_game::combat_group::FleeBy::Cover => 1,
                                fnv_game::combat_group::FleeBy::Away => 2,
                            };
                            battle.flights[k] += 1;
                            battle.counted_flights.insert(key);
                        }
                        (None, Some(_)) => {
                            battle.cornered += 1;
                            battle.counted_flights.insert(key);
                        }
                        _ => {}
                    }
                }
            }
            // How near it wants to be.
            // The style's Ranged Weapon Max Range Mult scales the weapon's range, not that of
            // a weapon flagged Range - Fixed (docs/spec-notes/weapon-data-fields.md §2).
            let fixed = matches!(&arm, Arm::Gun(w) if c.forms.weapons.get(w).is_some_and(|ws| ws.has_flag("Range - Fixed")));
            let range_mult = style.filter(|_| !fixed).map_or(1.0, |s| if s.range_mult.1 > 0.0 { s.range_mult.1 } else { 1.0 });
            let gun = match &arm {
                Arm::Gun(w) => c.forms.weapons.get(w).map(|ws| gun_reach_of(c, *w, ws, range_mult)),
                _ => None,
            };
            // Its Min Range times the style's Ranged Weapon Min Range Mult, for a short-reach
            // gun's step back (`combat_tactics::back_off_band`, #2351).
            let min_mult = style.filter(|_| !fixed).map_or(1.0, |s| if s.range_mult.0 > 0.0 { s.range_mult.0 } else { 1.0 });
            let min_range = match &arm {
                Arm::Gun(w) => c.forms.weapons.get(w).map_or(0.0, |ws| ws.min_range.max(0.0) * min_mult),
                _ => 0.0,
            };
            let reach = reach_of(c, &arm, scale);
            let gap = gap(id, target.0, feet, tfeet);
            let radii = radii(id, target.0);
            // Its own attack beside its body guns: how near it wants to be for that, and
            // from where it strikes (`body_weapons` chooses by it, #9836).
            let own_spacing = (matches!(arm, Arm::Gun(_)) && strikes_near.contains(&id))
                .then(|| arm_of(c, g, None, me, scale, false, rigs.get(&id).map(|r| r.skeleton.as_str())))
                .filter(|own| matches!(own, Arm::Creature(..)))
                .map(|own| creature_spacing(gap.map(|gap| away - gap), reach_of(c, &own, scale)));
            let mut keep_off = None;
            // How far off a creature's drawn body must stay (`drawn_ahead`); 0 for a person.
            let ahead = match &arm {
                Arm::Creature(..) => drawn_ahead(rigs.get(&id).map(|r| r.skeleton.as_str()), scale, bodies_near.target_radius(id, target.0).unwrap_or(0.0)),
                _ => 0.0,
            };
            let want = match (&arm, gap) {
                // Melee with bodies to measure: from where its feet are, as far as the
                // bodies' gap allows.
                // Bodies not known yet (the frame after a teleport, say): two people's.
                // (Given its strike distance to stop at, with no band to hold in, a
                // person stopped and closed in again every frame as its body's radius
                // moved with its swing: combat-rules.md §10.)
                (Arm::Melee(_), gap) => {
                    let bodies = gap.map_or(PEOPLE_RADII, |gap| away - gap);
                    melee_spacing(bodies, radii.unwrap_or(bodies), reach)
                }
                // A creature whose target backs away chases it (`chase`).
                (Arm::Creature(..), gap) => {
                    let bodies = gap.map(|gap| away - gap);
                    let (stop, strike) = creature_spacing(bodies, reach);
                    let to = [tfeet[0] - feet[0], tfeet[1] - feet[1]];
                    let chase = chase(stop, bodies, ahead);
                    keep_off = Some(chase.keep_off);
                    let backs = backs_away(target_away(fighter.target_walk, to));
                    // The chase over, it steps back to its usual distance, once.
                    if backs || fleeing || !g.fighter_sees(me, target) {
                        fighter.step_back = None;
                        fighter.chased = (backs && !fleeing).then_some(clock);
                    } else if fighter.chased.is_some_and(|at| clock - at >= CHASE_OVER_SECONDS) {
                        fighter.chased = None;
                        if let Some(at) = step_back(feet, tfeet, stop) {
                            fighter.step_back = Some((Post { at, kind: PostKind::BackOff, run: false }, clock + STEP_BACK_SECONDS));
                            info!("npc combat: {me_name} steps back from {target_name}, {away:.0} units away after a chase (usually stops within {stop:.0})", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                        }
                    } else if fighter.step_back.is_some_and(|(_, until)| clock >= until || away >= stop * STEP_BACK_SHARE - 1.0) {
                        fighter.step_back = None;
                    }
                    (if backs { chase.stop } else { stop }, strike)
                }
                _ => fire_closing_in(gun, own_spacing.filter(|_| f.own_attack.contains(&id)), fires_closing_in)
                    .unwrap_or_else(|| engage((!matches!(arm, Arm::Gun(_))).then_some(reach), gun)),
            };
            match own_spacing.or_else(|| matches!(arm, Arm::Creature(..)).then_some(want)) {
                Some((_, strike)) => f.own_strike.insert(id, strike),
                None => f.own_strike.remove(&id),
            };
            g.awareness.engage.insert(me, want);
            match keep_off {
                Some(k) => g.awareness.keep_off.insert(me, k),
                None => g.awareness.keep_off.remove(&me),
            };
            if !matches!(arm, Arm::Creature(..)) {
                (fighter.chased, fighter.step_back) = (None, None);
            }
            // Its Combat Radius (§17.4): a hit moves where it measures from; it pursues a
            // target beyond the radius only until it has come that far itself, then holds.
            if health < fighter.anchor_health - 0.5 {
                fighter.anchor = feet;
            }
            fighter.anchor_health = health;
            let from_anchor = flat(fighter.anchor, tfeet);
            let own_from_anchor = flat(fighter.anchor, feet);
            let leashed = !fleeing
                && style.is_some_and(|s| fnv_game::combat_style::beyond_combat_radius(s, from_anchor) && own_from_anchor >= s.combat_radius);
            if leashed != fighter.leashed {
                fighter.leashed = leashed;
                if leashed {
                    f.stats.leashes += 1;
                    info!("npc combat: {me_name} stops pursuing {target_name}: {from_anchor:.0} units from where its fight began or it was last hit, {own_from_anchor:.0} come (combat radius {:.0})", style.map_or(0.0, |s| s.combat_radius), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                } else {
                    info!("npc combat: {me_name} pursues {target_name} again: {from_anchor:.0} units from where its fight began or it was last hit, {own_from_anchor:.0} come", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
            }
            if leashed {
                g.awareness.engage.remove(&me);
            }
            // Can it see its target? (Test aid: it does, whatever detection says.)
            // A gun waits until a player its owner only noticed has been detected once (#10426);
            // whether a blow does is not measured, so it does not [design].
            let waits = matches!(arm, Arm::Gun(_)) && g.awareness.get(me).is_some_and(|a| a.only_notices(target));
            let sees = sees_through_walls() || (g.fighter_sees(me, target) && !waits);
            if std::mem::replace(&mut fighter.gun_waits, waits) != waits {
                let target_name = tactics::who(g, target);
                info!("npc combat: {me_name} {} ({away:.0} units away)", if waits { format!("keeps its gun quiet: it has only noticed {target_name}") } else { format!("may fire at {target_name} now") }, me_name = tactics::who(g, me));
            }
            fighter.seen_for = if sees { fighter.seen_for + dt } else { 0.0 };
            // A wall that stopped its shot (`combat_tactics`): forgotten for a target it
            // no longer sees or no longer fights; with no step aside that clears it, it
            // closes in as on a target it does not see.
            if !sees || fighter.tactic.wall.is_some_and(|w| w.target != target.0) {
                fighter.tactic.wall = None;
            }
            if !leashed && fighter.tactic.wall.is_some_and(|w| w.step.is_none()) {
                let near = away * fnv_ai::alert::BLIND_CLOSE_SHARE;
                g.awareness.engage.insert(me, (near, near));
            }
            let tchest = [tfeet[0], tfeet[1], tfeet[2] + (teyes[2] - tfeet[2]) * CHEST];
            // Its gun's reach (§16): no shot at a target beyond it, nor within its own blast.
            let shot_distance = vec::len(vec::sub(tchest, eyes));
            let ignores_self = style.is_some_and(|s| s.ignore_damaging_self);
            let range_hold = gun.and_then(|r| r.holds(shot_distance)).filter(|h| !(ignores_self && *h == RangeHold::Blast));
            if range_hold != fighter.range_held {
                match (range_hold, gun) {
                    (Some(RangeHold::Far), Some(r)) => {
                        f.stats.held_far += 1;
                        info!("npc combat: {me_name} holds fire: {target_name} is beyond its weapon's reach ({shot_distance:.0} units, reach {:.0})", r.fire_limit().unwrap_or(0.0), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                    }
                    (Some(RangeHold::Blast), Some(r)) => {
                        f.stats.held_blast += 1;
                        info!("npc combat: {me_name} holds fire: {target_name} is within its weapon's blast ({shot_distance:.0} units, radius {:.0})", r.blast, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                    }
                    (None, Some(r)) => {
                        info!("npc combat: {me_name} has {target_name} in reach ({shot_distance:.0} units, reach {:.0})", r.fire_limit().unwrap_or(f32::INFINITY), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                    }
                    _ => {}
                }
                fighter.range_held = range_hold;
            }
            // Tactics of a gunman (`combat_tactics`): cover, flank, line of fire.
            let mut hold_fire = fleeing || range_hold.is_some();
            // Its blast would catch a comrade or a bystander (§17.6).
            let blast = gun.map_or(0.0, |r| r.blast);
            let caught = if blast > 0.0 {
                let spares = style.is_none_or(|s| g.spares_spectators(me, s));
                let ignores_group = style.is_some_and(|s| s.ignore_damaging_group);
                places
                    .iter()
                    .filter(|(k, _)| **k != id && **k != target.0)
                    .filter(|(_, p)| vec::len(vec::sub([p.0[0], p.0[1], p.0[2] + (p.1[2] - p.0[2]) * CHEST], tchest)) < blast)
                    .map(|(k, _)| FormId(*k))
                    .find(|k| !g.would_attack(me, *k) && if g.comrades(me, *k) { !ignores_group } else { spares })
            } else {
                None
            };
            if caught.map(|k| k.0) != fighter.blast_held {
                fighter.blast_held = caught.map(|k| k.0);
                if let Some(k) = caught {
                    f.stats.blast_holds += 1;
                    info!("npc combat: {me_name} holds fire: {} would be caught in its blast at {target_name} (radius {blast:.0})", tactics::who(g, k), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
            }
            hold_fire |= caught.is_some();
            // Its target out of its reach (§24, #5260; `fnv_ai::alert` finds it): every
            // fighter, gunman, melee fighter or creature, hides from it instead of
            // standing in the open, moves on when hurt or seen there, moves away with
            // nowhere to hide, and attacks again once a way reaches it.
            // A gunman's weapon reaches from where it stands: it hides only from a target
            // beyond its gun's reach or with no line of fire on it a while (§24, #5260
            // review): no path to a player on a rock in range is no reason to stop shooting.
            let marked = !fleeing && g.awareness.tactics.out_of_reach.get(&me).is_some_and(|o| o.target == target);
            // Near a target it can reach, such a creature starts no more shots with its body
            // gun, on its way to its own attack (`body_weapon::restrict_melee_first`).
            hold_fire |= fires_closing_in && !marked && f.own_attack.contains(&id) && away <= fnv_combat::body_weapon::MELEE_FIRST_WITHIN;
            let no_line = !sees || fighter.tactic.wall.is_some_and(|w| w.step.is_none());
            let blind_before = fighter.gun_blind_for;
            fighter.gun_blind_for = if no_line { fighter.gun_blind_for + dt } else { 0.0 };
            // Why a gunman does not fire, once each time it has not seen its target for a
            // while (#9213; a wall in the way has its own line).
            if !sees && matches!(arm, Arm::Gun(_)) && blind_before < UNSEEN_LOG_SECONDS && fighter.gun_blind_for >= UNSEEN_LOG_SECONDS {
                let cloaked = g.detection_pair(me, target).target_invisible;
                info!("npc combat: {me_name} holds fire: {target_name} {} ({away:.0} units away)", unseen_reason(g.detection.get(me, target), cloaked), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
            }
            // With its own attack in hand, a creature that goes for that first is judged by the
            // body gun it is about to take up at such a target (`body_weapon::
            // restrict_melee_first`): sent to hide meanwhile, it lost sight of the target and
            // never fired [observed: smoke lakelurk-fires-at-a-roof, 2026-12-24, #9851].
            let far = match (&arm, f.melee_first.get(&id)) {
                (Arm::Gun(_), _) => Some(range_hold == Some(RangeHold::Far)),
                (_, Some(w)) if marked => c.forms.weapons.get(w).map(|ws| {
                    let mult = style.filter(|s| s.range_mult.1 > 0.0 && !ws.has_flag("Range - Fixed")).map_or(1.0, |s| s.range_mult.1);
                    gun_reach_of(c, *w, ws, mult).holds(shot_distance) == Some(RangeHold::Far)
                }),
                _ => None,
            };
            let gun_reaches = far.map(|far| GunShot { in_range: !far, blind_for: fighter.gun_blind_for });
            let unreachable = hides_out_of_reach(marked, gun_reaches);
            // The AI looks for another enemy it can reach meanwhile (#10227).
            if let Some(o) = g.awareness.tactics.out_of_reach.get_mut(&me).filter(|o| o.target == target) {
                o.helpless = unreachable;
            }
            if !unreachable && fighter.reach_hide.take().is_some() {
                f.stats.reach_again += 1;
                if marked {
                    info!("npc combat: {me_name} has a line of fire on {target_name} out of its reach ({away:.0} units away): it leaves its hiding place to shoot", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                } else {
                    info!("npc combat: {me_name} can reach {target_name} again ({away:.0} units away): it leaves its hiding place to attack", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
                if g.awareness.tactics.posts.get(&me).is_some_and(|p| matches!(p.kind, PostKind::Hide | PostKind::Withdraw)) {
                    g.awareness.tactics.posts.remove(&me);
                }
            }
            if unreachable {
                let posted = g.awareness.tactics.posts.get(&me).map(|p| p.kind);
                let rh = fighter.reach_hide.get_or_insert_with(|| {
                    f.stats.reach_hides += 1;
                    info!("npc combat: {me_name} cannot reach {target_name} ({away:.0} units away): it hides from it", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                    ReachHide::new(health, clock)
                });
                // Does its target have a line of fire on it where it stands?
                let at_spot = rh.post.is_some_and(|p| flat(p.at, feet) < tactics::AT_POST);
                rh.look_in -= dt;
                if at_spot && rh.look_in <= 0.0 {
                    rh.look_in = tactics::HIDE_LOOK_EVERY;
                    let chest = (eyes[2] - feet[2]) * CHEST;
                    rh.seen = crate::detection::clear_sight(phys.as_deref_mut(), teyes, [feet[0], feet[1], feet[2] + chest]);
                }
                if let Some(why) = rh.leave(health, posted, at_spot, clock, dt) {
                    f.stats.reach_moves += 1;
                    info!("npc combat: {me_name} leaves its hiding place from {target_name}: {}", why.text(), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
                if rh.post.is_none() {
                    rh.search_in -= dt;
                    if rh.search_in <= 0.0 {
                        rh.search_in = tactics::COVER_RETRY;
                        let mut avoid: Vec<V3> = g.awareness.tactics.posts.iter().filter(|(k, _)| **k != me).map(|(_, p)| p.at).collect();
                        avoid.extend(rh.given_up.iter().copied());
                        let chest = (eyes[2] - feet[2]) * CHEST;
                        let found = match (nav, space) {
                            (Some(nav), Some(space)) => tactics::find_hide(nav, space, feet, teyes, tactics::HIDE_RADIUS, &avoid, |want, inward| {
                                let (spot, _) = tactics::spot_with_room(nav, phys.as_deref_mut(), space, want, inward)?;
                                (!crate::detection::clear_sight(phys.as_deref_mut(), teyes, [spot[0], spot[1], spot[2] + chest])).then_some(spot)
                            })
                            .map(|at| (at, PostKind::Hide))
                            .or_else(|| tactics::withdraw_point(nav, space, feet, tfeet, tactics::WITHDRAW_STEP, &avoid).map(|at| (at, PostKind::Withdraw))),
                            _ => None,
                        };
                        match found {
                            Some((at, kind)) => {
                                if kind == PostKind::Withdraw {
                                    f.stats.reach_withdrawals += 1;
                                    info!("npc combat: {me_name} has nowhere to hide from {target_name}, out of its reach: it moves away, {:.0} units", flat(at, feet), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                } else {
                                    info!("npc combat: {me_name} hides from {target_name}, out of its reach, {:.0} units away", flat(at, feet), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                }
                                rh.post = Some(Post { at, kind, run: true });
                            }
                            None => info!("npc combat: {me_name} has nowhere to hide from {target_name}, out of its reach, and nowhere to go", me_name = tactics::who(g, me), target_name = tactics::who(g, target)),
                        }
                    }
                }
                match rh.post {
                    Some(p) => {
                        g.awareness.tactics.posts.insert(me, p);
                    }
                    None => {
                        g.awareness.tactics.posts.remove(&me);
                    }
                }
            } else if matches!(arm, Arm::Gun(_)) && !fleeing {
                let t = &mut fighter.tactic;
                let mut want_post: Option<Post> = None;
                if !g.awareness.tactics.posts.contains_key(&me) {
                    t.post_dropped(clock);
                }
                let barred = |t: &Tactic, k: PostKind| t.no_post.is_some_and(|(n, until)| n == k && clock < until);
                // Cover: rolled every 10 s by the style's Take Cover Chance.
                t.cover_roll_in -= dt;
                if t.cover_roll_in <= 0.0 {
                    t.cover_roll_in = tactics::COVER_EVERY;
                    // Not on the way in to its own attack: the original's kept coming (#9851).
                    let chance = style.filter(|_| !fires_closing_in).map_or(0.0, |s| s.take_cover_chance);
                    t.use_cover = chance > 0.0 && next_unit(&mut f.rng) * 100.0 < chance;
                    // Failing that, a person's cover temperament gives it a second chance
                    // (§14.2), from the stance rolls' own sequence.
                    if !t.use_cover && person {
                        t.use_cover = next_unit(&mut f.stance_rng) * 100.0 < stance::COVER_BIAS * temper.cover;
                    }
                    if t.use_cover {
                        info!("npc combat: {name} will use cover for the next {:.0} s (Take Cover Chance {chance:.0})", tactics::COVER_EVERY, name = tactics::who(g, me));
                    }
                    if !t.use_cover && t.cover.take().is_some() {
                        info!("npc combat: {name} leaves its cover (no cover for the next {:.0} s)", tactics::COVER_EVERY, name = tactics::who(g, me));
                    }
                }
                // Its target too near (the step back below): a launcher keeps clear of its
                // own blast (§16); a short-reach gun ends its step back short of where it
                // stops closing in (#2351).
                let clearance = gun.map_or(0.0, |r| r.clearance());
                let (within, until) = tactics::back_off_band(clearance, gun.map(|_| want.0), min_range);
                let stepping = g.awareness.tactics.posts.get(&me).copied().filter(|p| p.kind == PostKind::BackOff);
                let near = away < if stepping.is_some() { until } else { within };
                // A creature with a melee arm strikes instead, unless its style is
                // Ranged Only (`body_weapons`: it takes up no melee arm then).
                let strikes = strikes_near.contains(&id) && !ranged_only;
                // Only from a target it sees (`tactics::steps_back`, #8979).
                let pressed = tactics::steps_back(near, sees) && !strikes;
                // Foolhardy, a robot or a slow creature, it stands and fires at a melee
                // target instead, and goes to no cover or flank either (#9221).
                let stands = pressed && target_close && {
                    let creature = g.creature_type(me);
                    let run = residents.as_deref().filter(|r| r.runs(id)).map(|r| r.alert_speeds(me).run);
                    let slow = creature == Some(fnv_game::companion_wheel::ROBOT) || creature.is_some() && run.is_some_and(|v| v <= tactics::SLOW_RUN);
                    tactics::stands_ground(&tactics::Pressed { melee: target_close, foolhardy: g.is_foolhardy(me), slow, away, clearance, stepping: stepping.is_some() })
                };
                if stands && !t.stands {
                    battle.stands += 1;
                    info!("npc combat: {name} stands and fires at {target_name}, in melee {away:.0} units away: no step back", name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
                t.stands = stands;
                if stands {
                    t.cover = None;
                }
                // Cover taken from a gunman that no longer fires at it follows its target.
                if let Some(cv) = t.cover.as_mut() {
                    if cv.from != target.0 && !shooters.iter().any(|(k, _)| *k == cv.from) {
                        info!("npc combat: {name} keeps its cover against {target_name}: {}, whom it hid from, no longer fires at it", tactics::who(g, FormId(cv.from)), name = tactics::who(g, me), target_name = tactics::who(g, target));
                        cv.from = target.0;
                    }
                }
                if let Some(cv) = t.cover {
                    let from_chest = shooters.iter().find(|(k, _)| *k == cv.from).map_or(tchest, |(_, p)| *p);
                    let hidden_from = || if cv.from == target.0 { tactics::who(g, target) } else { tactics::who(g, FormId(cv.from)) };
                    if let Some(end) = tactics::cover_ends(&cv, from_chest, tfeet, want.1) {
                        t.cover = None;
                        match end {
                            tactics::CoverEnd::NotBehind => info!("npc combat: {name} gives up its cover: {} is no longer behind it", hidden_from(), name = tactics::who(g, me)),
                            tactics::CoverEnd::AtCover => {
                                // The one it hides from, or its target if that is nearer.
                                let off = |p: [f32; 3]| (cv.edge.mid[0] - p[0]).hypot(cv.edge.mid[1] - p[1]);
                                let (who, d) = if off(tfeet) < off(from_chest) { (tactics::who(g, target), off(tfeet)) } else { (hidden_from(), off(from_chest)) };
                                info!("npc combat: {name} gives up its cover: {who} is at it ({d:.0} units from its edge)", name = tactics::who(g, me));
                            }
                        }
                    } else if range_hold == Some(RangeHold::Far) && !matches!(cv.phase, Phase::Going) {
                        // Out of reach from its cover: it leaves it to close in (§16).
                        t.cover = None;
                        t.bad_cover.push(cv.behind);
                        f.stats.left_cover_for_reach += 1;
                        info!("npc combat: {name} leaves its cover to close in on {target_name}: beyond its weapon's reach ({shot_distance:.0} units)", name = tactics::who(g, me), target_name = tactics::who(g, target));
                    }
                }
                if t.use_cover && t.cover.is_none() && !stands {
                    t.cover_search_in -= dt;
                    if t.cover_search_in <= 0.0 {
                        t.cover_search_in = tactics::COVER_RETRY;
                        let taken: Vec<[f32; 3]> = g.awareness.tactics.posts.iter().filter(|(k, _)| **k != me).map(|(_, p)| p.at).chain(t.bad_cover.iter().copied()).collect();
                        if let (Some(nav), Some(space)) = (nav, space) {
                            let radius = style.map_or(0.0, |s| s.cover_search_radius);
                            let radius = if radius > 0.0 { radius } else { tactics::COVER_SEARCH_DEFAULT }.min(tactics::COVER_MAX_RUN);
                            // Standing eyes: a crouched fighter looks from where it would stand.
                            let eye = (eyes[2] - feet[2]) / if crouched_now.contains(&id) { stance::CROUCH_EYE } else { 1.0 };
                            // Its peek point, past the edge, within its reach too (§16).
                            let farthest = (want.1 - tactics::PEEK_STEP).max(want.0);
                            // From the gunmen firing at it, nearest first, then from its target.
                            let found = tactics::threats(shooters, tactics::Threat { actor: target.0, chest: tchest }, feet)
                                .into_iter()
                                .find_map(|from| tactics::find_cover(nav, phys.as_deref_mut(), space, feet, from, tchest, eye, radius, farthest, &taken, person));
                            if let Some(cv) = found {
                                battle.cover_taken += 1;
                                if cv.from != target.0 {
                                    battle.cover_from_shooter += 1;
                                }
                                info!(
                                    "npc combat: {name} takes {}cover {:.0} units away, {:.0} units from {target_name} (a peek {:.0} units from it){}; room round its cover spot {:.0}, its peek {:.0}",
                                    if cv.low { "low " } else { "" },
                                    (cv.behind[0] - feet[0]).hypot(cv.behind[1] - feet[1]),
                                    (cv.behind[0] - tfeet[0]).hypot(cv.behind[1] - tfeet[1]),
                                    (cv.peek[0] - cv.behind[0]).hypot(cv.peek[1] - cv.behind[1]),
                                    if cv.from == target.0 { String::new() } else { format!(", hidden from {}, who fires at it", tactics::who(g, FormId(cv.from))) },
                                    cv.room[0],
                                    cv.room[1],
                                    name = tactics::who(g, me),
                                    target_name = tactics::who(g, target)
                                );
                                t.cover = Some(cv);
                            }
                        }
                    }
                }
                let timer = |rng: &mut u64, (lo, hi): (f32, f32)| clock + (lo + (hi - lo).max(0.0) * next_unit(rng)).max(0.5);
                if let Some(cv) = t.cover.as_mut() {
                    let near = |p: [f32; 3]| (p[0] - feet[0]).hypot(p[1] - feet[1]) < tactics::AT_POST;
                    let (wait, wait_fire, fire_t) = style.map_or(((2.0, 4.0), (1.0, 2.0), (2.0, 4.0)), |s| (s.wait_timer, s.wait_to_fire_timer, s.fire_timer));
                    match cv.phase {
                        Phase::Going => {
                            if near(cv.behind) {
                                cv.phase = Phase::Hiding { until: timer(&mut f.rng, wait) };
                                log_room(phys.as_deref_mut(), &tactics::who(g, me), "reaches", feet, cv.behind);
                            }
                        }
                        Phase::Hiding { until } => {
                            hold_fire = true;
                            if clock >= until {
                                cv.phase = Phase::WaitToFire { until: timer(&mut f.rng, wait_fire) };
                                battle.peeks += 1;
                                log_room(phys.as_deref_mut(), &tactics::who(g, me), "hid", feet, cv.behind);
                            }
                        }
                        Phase::WaitToFire { until } => {
                            if sees_now && near(cv.peek) {
                                cv.phase = Phase::Firing { until: timer(&mut f.rng, fire_t) };
                            } else if clock >= until {
                                cv.phase = Phase::Hiding { until: timer(&mut f.rng, wait) };
                            }
                        }
                        Phase::Firing { until } => {
                            if clock >= until {
                                cv.phase = Phase::Hiding { until: timer(&mut f.rng, wait) };
                            }
                        }
                    }
                    let (at, kind) = tactics::cover_post(cv);
                    if !barred(t, kind) {
                        want_post = Some(Post { at, kind, run: true });
                    }
                }
                // A step back from a target too near, before any cover or flank: it is on top of it.
                if pressed && !stands && !barred(t, PostKind::BackOff) {
                    // On to the step it is taking; reached, another one.
                    let at = match stepping.filter(|p| (p.at[0] - feet[0]).hypot(p.at[1] - feet[1]) >= tactics::AT_POST) {
                        Some(p) => p.at,
                        None => {
                            if stepping.is_none() {
                                battle.back_offs += 1;
                                info!("npc combat: {name} steps back from {target_name}, {away:.0} units away (within {within:.0})", name = tactics::who(g, me), target_name = tactics::who(g, target));
                            }
                            tactics::back_off(feet, tfeet, tactics::BACK_OFF_STEP)
                        }
                    };
                    want_post = Some(Post { at, kind: PostKind::BackOff, run: false });
                }
                // The line of fire: a comrade (or the player, when not its target) in the way;
                // for the player's teammate, anyone who would not attack the player (#6310).
                let in_the_way = |k: u32, p: V3| k != id && k != target.0 && tactics::in_line_of_fire(eyes, tchest, p, tactics::LINE_OF_FIRE_WIDTH);
                let blocker = if indexed {
                    let inside = tactics::fire_lane(eyes, tchest, tactics::LINE_OF_FIRE_WIDTH);
                    chests.iter().copied().find(|&(k, p)| k != id && k != target.0 && inside(p) && g.holds_fire_for(me, FormId(k)))
                } else if lean {
                    chests.iter().copied().find(|&(k, p)| in_the_way(k, p) && g.holds_fire_for(me, FormId(k)))
                } else {
                    places
                        .iter()
                        .map(|(k, p)| (*k, [p.0[0], p.0[1], p.0[2] + (p.1[2] - p.0[2]) * CHEST]))
                        .find(|&(k, p)| in_the_way(k, p) && g.holds_fire_for(me, FormId(k)))
                };
                match blocker {
                    Some((k, p)) => {
                        hold_fire = true;
                        if t.blocked_by != Some(k) {
                            t.blocked_by = Some(k);
                            battle.held_fire += 1;
                            debug!("npc combat: {name} holds fire: {} stands in its line of fire to {target_name}", tactics::who(g, FormId(k)), name = tactics::who(g, me), target_name = tactics::who(g, target));
                        }
                        // Out of reach it has no shot to clear: it closes in (§16).
                        if want_post.is_none() && range_hold != Some(RangeHold::Far) && !barred(t, PostKind::Sidestep) {
                            let at = tactics::sidestep(feet, tfeet, p, tactics::SIDESTEP);
                            if g.awareness.tactics.posts.get(&me).is_none_or(|q| q.kind != PostKind::Sidestep) {
                                battle.sidesteps += 1;
                            }
                            want_post = Some(Post { at, kind: PostKind::Sidestep, run: false });
                        }
                    }
                    None => t.blocked_by = None,
                }
                // A wall stops its shot (`combat_tactics` module notes): out at a peek
                // point, that cover is no good; else it steps aside to a clear line, and
                // once there (or with no way there) it closes in.
                if let Some(mut w) = t.wall {
                    if let Some(cv) = t.cover.filter(|cv| matches!(cv.phase, Phase::WaitToFire { .. } | Phase::Firing { .. })) {
                        t.cover = None;
                        t.bad_cover.push(cv.behind);
                        if want_post.is_some_and(|p| p.kind == PostKind::Peek) {
                            want_post = None;
                        }
                        info!("npc combat: {name} gives up its cover: a wall stops its shot at {target_name} from the peek point", name = tactics::who(g, me), target_name = tactics::who(g, target));
                    }
                    match w.step {
                        Some(at) if flat(at, feet) < tactics::AT_POST || barred(t, PostKind::Sidestep) => w.step = None,
                        Some(at) if want_post.is_none() => want_post = Some(Post { at, kind: PostKind::Sidestep, run: false }),
                        _ => {}
                    }
                    t.wall = Some(w);
                }
                // A shift sideways it decided on (§14.2), until it is there.
                if let Some(at) = t.shift {
                    if flat(at, feet) < tactics::AT_POST || barred(t, PostKind::Shift) || t.cover.is_some() {
                        t.shift = None;
                    } else if want_post.is_none() {
                        want_post = Some(Post { at, kind: PostKind::Shift, run: true });
                    }
                }
                // At its flank place with something between it and its target, it leaves the
                // place and closes in (#9968).
                let flank = g.awareness.tactics.posts.get(&me).copied().filter(|p| p.kind == PostKind::Flank);
                if want_post.is_none() && flank.is_some_and(|p| tactics::blind_flank(p.at, feet, sees, || crate::detection::clear_sight(phys.as_deref_mut(), eyes, tchest))) {
                    t.post_dropped(clock);
                    info!("npc combat: {name} leaves its flank place: {target_name} is behind something from there ({away:.0} units away)", name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
                // Flank places for a group's gunmen not in cover.
                // Out of reach it closes in straight, not round to a flank (§16).
                if want_post.is_none() && !stands && range_hold != Some(RangeHold::Far) && !barred(t, PostKind::Flank) && gunmen.iter().any(|&k| g.comrades(me, FormId(k))) {
                    t.flank_in -= dt;
                    let current = g.awareness.tactics.posts.get(&me).copied().filter(|p| p.kind == PostKind::Flank);
                    // Crouched to fire, it keeps the place it has (§14.2).
                    if crouched_now.contains(&id) {
                        want_post = current;
                    } else if t.flank_in <= 0.0 {
                        t.flank_in = tactics::FLANK_EVERY;
                        let mut mates: Vec<u32> = gunmen.iter().copied().filter(|&k| g.comrades(me, FormId(k))).chain([id]).collect();
                        mates.sort_unstable();
                        let index = mates.iter().position(|m| *m == id).unwrap_or(0);
                        let group: Vec<V3> = mates.iter().filter_map(|m| places.get(m)).map(|p| p.0).collect();
                        let at = tactics::flank_place(tfeet, &group, index, away.min(want.0)).unwrap_or(feet);
                        if (at[0] - feet[0]).hypot(at[1] - feet[1]) >= tactics::FLANK_MIN_MOVE {
                            if current.is_none_or(|c| (c.at[0] - at[0]).hypot(c.at[1] - at[1]) >= tactics::FLANK_MIN_MOVE) {
                                battle.flanks += 1;
                                info!("npc combat: {name} takes a flank place, {:.0}° round {target_name} from its group ({} gunmen)", tactics::flank_turn(index), mates.len(), name = tactics::who(g, me), target_name = tactics::who(g, target));
                            }
                            want_post = Some(Post { at, kind: PostKind::Flank, run: true });
                        } else if let Some(c) = current {
                            want_post = Some(c);
                        }
                    } else {
                        want_post = current;
                    }
                }
                t.last_post = want_post.map(|p| p.kind);
                match want_post {
                    Some(p) => {
                        g.awareness.tactics.posts.insert(me, p);
                    }
                    None => {
                        g.awareness.tactics.posts.remove(&me);
                    }
                }
            } else if !fleeing && person && matches!(arm, Arm::Melee(_)) {
                // Closing in on a gunman: guard, bound or charge (§14.4).
                let ap = &mut fighter.approach;
                if !g.awareness.tactics.posts.contains_key(&me) {
                    ap.post_dropped();
                }
                let mut want_post: Option<Post> = None;
                if let Some(gd) = ap.guard.as_mut() {
                    let friend = gunners.iter().find(|(k, _)| *k == gd.friend && g.comrades(me, FormId(*k))).map(|x| x.1);
                    let check = stance::GuardCheck { me: feet, friend, target: tfeet, close_threat: target_close, guarded_for: clock - gd.since, patience: gd.patience };
                    match (stance::guard_release(&check), friend) {
                        (None, Some(fp)) => {
                            let at = stance::guard_point(fp, tfeet, gd.turn);
                            if flat(at, gd.at) > stance::GUARD_MOVE {
                                gd.at = at;
                            }
                            want_post = Some(Post { at: gd.at, kind: PostKind::Guard, run: true });
                        }
                        (why, _) => {
                            info!("npc combat: {me_name} leaves {} to go for {target_name}: {}", tactics::who(g, FormId(gd.friend)), why.unwrap_or("the gunman it guards is no longer fighting"), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                            ap.guard = None;
                            ap.guarded = true;
                        }
                    }
                } else if !ap.guarded && !target_close {
                    let pick = gunners.iter().filter(|(k, fp)| stance::may_guard(&temper, feet, *fp, tfeet) && g.comrades(me, FormId(*k))).min_by(|a, b| flat(a.1, feet).total_cmp(&flat(b.1, feet))).copied();
                    if let Some((friend, fp)) = pick {
                        let turn = (next_unit(&mut f.stance_rng) * 2.0 - 1.0) * stance::GUARD_TURN;
                        let patience = stance::between(stance::GUARD_PATIENCE, next_unit(&mut f.stance_rng));
                        let at = stance::guard_point(fp, tfeet, turn);
                        ap.guard = Some(Guarding { friend, since: clock, patience, turn, at });
                        f.stats.guards += 1;
                        info!("npc combat: {me_name} guards {} against {target_name} ({away:.0} units away; for up to {patience:.0} s)", tactics::who(g, FormId(friend)), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                        want_post = Some(Post { at, kind: PostKind::Guard, run: true });
                    }
                }
                if want_post.is_none() {
                    if target_close || away <= stance::CHARGE_WITHIN {
                        ap.bound = None;
                        ap.charging = false;
                    } else if let Some(b) = ap.bound.as_mut() {
                        if b.arrived.is_none() && flat(b.at, feet) < tactics::AT_POST {
                            b.arrived = Some(clock);
                        }
                        match b.arrived {
                            Some(t0) if clock >= t0 + b.pause => {
                                ap.bound = None;
                                ap.bound_in = 0.0;
                            }
                            _ => want_post = Some(Post { at: b.at, kind: PostKind::Advance, run: true }),
                        }
                    } else {
                        ap.bound_in -= dt;
                        if ap.bound_in <= 0.0 {
                            ap.bound_in = stance::BOUND_RETRY;
                            let chest = (eyes[2] - feet[2]) * CHEST;
                            let exposed = crate::detection::clear_sight(phys.as_deref_mut(), teyes, [feet[0], feet[1], feet[2] + chest]);
                            if exposed {
                                let taken: Vec<V3> = g.awareness.tactics.posts.iter().filter(|(k, _)| **k != me).map(|(_, p)| p.at).collect();
                                let pick = usize::from(next_unit(&mut f.stance_rng) < 0.5);
                                let found = match (nav, space) {
                                    (Some(nav), Some(space)) => tactics::find_bound(nav, phys.as_deref_mut(), space, feet, tfeet, teyes, chest, &taken, pick),
                                    _ => None,
                                };
                                match found {
                                    Some((at, gain)) => {
                                        let pause = stance::between(stance::BOUND_PAUSE, next_unit(&mut f.stance_rng));
                                        ap.bound = Some(Bound { at, arrived: None, pause });
                                        ap.charging = false;
                                        f.stats.bounds += 1;
                                        info!("npc combat: {me_name} bounds to cover {:.0} units away, {gain:.0} units nearer {target_name} ({away:.0} units away)", flat(at, feet), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                        want_post = Some(Post { at, kind: PostKind::Advance, run: true });
                                    }
                                    None if !ap.charging => {
                                        ap.charging = true;
                                        f.stats.charges += 1;
                                        info!("npc combat: {me_name} charges {target_name} across open ground: no cover on the way ({away:.0} units away)", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                    }
                                    None => {}
                                }
                            }
                        }
                    }
                }
                ap.posted = want_post.map(|p| p.kind);
                match want_post {
                    Some(p) => {
                        g.awareness.tactics.posts.insert(me, p);
                    }
                    None => {
                        g.awareness.tactics.posts.remove(&me);
                    }
                }
            } else if fleeing || !matches!(arm, Arm::Gun(_)) {
                g.awareness.tactics.posts.remove(&me);
            }
            // Beyond its combat radius it takes no post that pursues (§17.4).
            if leashed && g.awareness.tactics.posts.get(&me).is_some_and(|p| matches!(p.kind, PostKind::Flank | PostKind::Advance | PostKind::Guard)) {
                g.awareness.tactics.posts.remove(&me);
            }
            // A run from a live grenade (§17.7), unless its style ignores threats.
            let grenade = (!fleeing && style.is_none_or(|s| !s.ignore_threats))
                .then(|| {
                    grenades
                        .iter()
                        .filter(|gr| !(gr.thrower == me && gr.age < OWN_GRENADE_GRACE))
                        .map(|gr| (gr, vec::len(vec::sub(gr.at, feet))))
                        .filter(|(gr, d)| *d < gr.radius + EVADE_MARGIN || fighter.evade.post().is_some() && fighter.evade.from.is_some_and(|e| e.0 == gr.id))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                })
                .flatten();
            let step = fighter.evade.look(clock, dt, grenade.map(|(gr, _)| (gr.id, gr.at, gr.radius)), || {
                let ((gr, _), nav, space) = (grenade?, nav?, space?);
                let params = residents.as_deref().filter(|r| r.runs(id)).map_or_else(Default::default, |r| r.post_params(g, me));
                let others: Vec<(V3, f32)> = grenades.iter().filter(|o| o.id != gr.id && !(o.thrower == me && o.age < OWN_GRENADE_GRACE)).map(|o| (o.at, o.radius)).collect();
                evade_point(nav, space, &params, feet, gr.at, gr.radius, &others)
            });
            if let Some((gr, d)) = grenade {
                match step {
                    EvadeStep::Same => {}
                    EvadeStep::Runs => {
                        f.stats.evades += 1;
                        let said = g.combat_line(me, None, "AvoidThreat").is_some();
                        info!("npc combat: {me_name} runs from a grenade {d:.0} units away (blast radius {:.0}){}", gr.radius, if said { ", saying its AvoidThreat line" } else { "" }, me_name = tactics::who(g, me));
                    }
                    EvadeStep::Cornered => {
                        f.stats.evades_cornered += 1;
                        info!("npc combat: {me_name} has no way out of the blast of a grenade {d:.0} units away (radius {:.0}): it fights on", gr.radius, me_name = tactics::who(g, me));
                    }
                    EvadeStep::Enough => {
                        f.stats.evades_enough += 1;
                        info!("npc combat: {me_name} has run from grenades for {EVADE_LONGEST:.0} s: it fights on for {EVADE_REST:.0} s", me_name = tactics::who(g, me));
                    }
                }
            }
            // A dodge ends with its timer (§17.1).
            if fighter.dodge.is_some() && (clock >= fighter.maneuver_until || fleeing || flinch.is_some_and(|fl| staggers(fl.at, fl.clip.clip.length(), clock))) {
                fighter.dodge = None;
            }
            let urgent = fighter.evade.post().or(fighter.dodge).or(fighter.step_back.map(|(p, _)| p));
            match urgent {
                Some(p) => {
                    g.awareness.tactics.posts.insert(me, p);
                    if matches!(arm, Arm::Gun(_)) {
                        fighter.tactic.last_post = Some(p.kind);
                    } else {
                        fighter.approach.posted = Some(p.kind);
                    }
                    fighter.urgent_posted = Some(p.kind);
                }
                None => fighter.urgent_posted = None,
            }
            // A hit reaction (the stagger of a crippled limb, `deaths.rs`) playing: no attack
            // until it has ended, and a blow being swung is cut short (owner's playtest
            // list 4 item 21) [design].
            let staggering = flinch.filter(|fl| staggers(fl.at, fl.clip.clip.length(), clock));
            if let Some(fl) = staggering {
                if fighter.stagger_seen != Some(fl.at.to_bits()) {
                    fighter.stagger_seen = Some(fl.at.to_bits());
                    let cut = std::mem::take(&mut fighter.blows).len();
                    f.stats.staggers += 1;
                    f.stats.blows_cut += cut;
                    info!("npc combat: {me_name} holds its attacks while it staggers ({:.1} s){}", fl.at + fl.clip.clip.length() - clock, if cut > 0 { format!("; {cut} blow(s) cut short") } else { String::new() }, me_name = tactics::who(g, me));
                }
            }
            // An idle flagged "No attacking" playing (a creature's growl, hiss, dodge or
            // hop; idles.md §14): no attack until it has ended [documented: GECK wiki Idle
            // Animations Window, "No Attacking"]. An attack would end the idle
            // (`attack_anims.rs`), so it is held instead.
            let idle_holds = idle.and_then(|i| i.0.cur.as_ref()).filter(|p| g.idle_def(FormId(p.idle)).is_some_and(|d| d.no_attacking));
            if let Some(p) = idle_holds {
                if fighter.idle_hold_seen != Some(p.serial) {
                    fighter.idle_hold_seen = Some(p.serial);
                    f.stats.idle_holds += 1;
                    info!("npc combat: {me_name} holds its attacks while its idle {:08X} plays (No attacking)", p.idle, me_name = tactics::who(g, me));
                }
            }
            // It attacks only facing its target (owner's playtest list 5 item 33: NPCs fired
            // while looking 90° away); the AI turns it (`fnv_ai::alert`).
            let off = facing_off(global, feet, tfeet);
            // Who the AI does not turn (no `--npc-packages`) fires as it stands; blows and
            // bites at close quarters are not held back (the item is about shooting).
            let arc = match &arm {
                Arm::Gun(w) => fire_facing(c.forms.weapons.get(w).map_or(0.0, |ws| ws.aim_arc)),
                _ => FIRE_FACING,
            };
            let facing = off <= arc || !matches!(arm, Arm::Gun(_)) || residents.as_deref().is_none_or(|r| !r.runs(id));
            // Just in combat, a fighter stands a moment on its heading before it turns
            // (`fnv_ai::alert::reacting`, #1352): not locked on its target meanwhile, and
            // the time it is given to turn to it counts from the end of that moment.
            // People only: a creature does not stand (`fnv_ai::alert::combat_began`).
            let reacting = fnv_ai::alert::reacting(g, me);
            let turning_for = fnv_ai::alert::combat_began(g, me).map_or(f64::INFINITY, |t| g.time - t - fnv_ai::alert::COMBAT_REACTION_SECONDS);
            let settled = fighter.seen_for >= REACTION_SECONDS && turning_for >= f64::from(REACTION_SECONDS);
            if !facing && sees && settled {
                f.stats.unfaced += 1;
            }
            // Locked on its target (owner 2026-10-25: "if they have a target in sight they
            // should be locked on them"; "she still breaks focus to take cover"): a person
            // that sees its target faces it whatever it does, strafing on its way to cover
            // or a post [design]. The original's gunmen held within about 1.5° of their
            // target through every phase of the attack [observed 2026-10-25, observer
            // campaign fiend_facing]. Not while it flees ([`runs_off`]).
            let running_off = runs_off(flight);
            // One of the Ghost People dodges with a sidestep (§17.1; `Residents::sidesteps`:
            // its folder has the steps left, right and back) and faces its target for the
            // dodge, its legs stepping, as a person's do [design, #8449].
            // The same for its step back from a target too near (a grenade's blast):
            // turned away to walk, it lost sight of its target and came back.
            let stepping = fighter.dodge.is_some() || g.awareness.tactics.posts.get(&me).is_some_and(|p| p.kind == PostKind::BackOff);
            if !person && stepping && sees && residents.as_deref().is_some_and(|r| r.runs(id) && r.sidesteps(me)) {
                f.locks.insert(id, (target.0, tfeet));
            }
            // Who the AI does not run stands as it was put (and fires as it stands, above).
            if person && sees && !running_off && !reacting && residents.as_deref().is_some_and(|r| r.runs(id)) {
                f.locks.insert(id, (target.0, tfeet));
                // Measured against where it was drawn facing (last frame's lock on the same
                // target, `residents`): this frame's place of a target in contact range
                // moves several degrees in a frame (a melee Fiend 21 units from a trooper
                // read 13° off for a 5-unit step) though the body is drawn facing it exactly.
                // A new target is measured against its own place: the turn to it counts.
                let off = match f.drawn_locks.get(&id) {
                    Some((t, at)) if *t == target.0 => facing_off(global, feet, *at),
                    _ => off,
                };
                if settled {
                    f.stats.seen_offs.push(off.to_degrees());
                    if off.to_degrees() > 10.0 {
                        f.stats.seen_far_off += 1;
                    }
                    // The first 40 are logged. Counted as they come: every frame of every
                    // fight since the start is in `seen_offs`.
                    let logged = |s: &Stats| if lean { s.seen_far_off } else { s.seen_offs.iter().filter(|o| **o > 10.0).count() };
                    if off.to_degrees() > 10.0 && logged(&f.stats) <= 40 {
                        info!(
                            "npc combat facing: {me_name} {:.1}° off {target_name} at {away:.0} units, seen {:.2} s{}{}{}{}{}",
                            off.to_degrees(),
                            fighter.seen_for,
                            if staggering.is_some() { ", staggering" } else { "" },
                            if idle_holds.is_some() { ", in a no-attacking idle" } else { "" },
                            if flight.is_some() { ", fleeing to cover" } else { "" },
                            if urgent.is_some() { ", dodging or running from a grenade" } else { "" },
                            fighter.tactic.cover.as_ref().map_or(String::new(), |cv| format!(", cover {:?}", cv.phase)),
                            me_name = tactics::who(g, me),
                            target_name = tactics::who(g, target),
                        );
                    }
                }
            }
            // Crouching to fire (§14.2): a person with a gun, by the rules of
            // `combat_stance`, deciding now and then.
            // Hiding at its flee spot (§12.2.1): a person is crouched there by the rules
            // (`Game::sneaks`); seen by its enemy a while, it runs on to another spot.
            let hiding = person && g.at_flee_spot(me);
            if hiding != fighter.hiding {
                fighter.hiding = hiding;
                fighter.hide_seen = 0.0;
                if hiding {
                    f.stats.hides += 1;
                    info!("npc combat: {me_name} hides crouched from {target_name} at its flee spot ({away:.0} units away, {})", if sees_now { "in its sight" } else { "out of its sight" }, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
            }
            if hiding {
                fighter.hide_seen = if sees_now { fighter.hide_seen + dt } else { 0.0 };
                if fighter.hide_seen >= HIDE_SEEN_SECONDS && fighter.hide_moves < HIDE_MOVES {
                    fighter.hide_moves += 1;
                    fighter.hide_seen = 0.0;
                    f.stats.hides_seen += 1;
                    g.start_flight(me, target, tfeet);
                    info!("npc combat: {me_name} flees on from {target_name} (seen where it hides, {away:.0} units away)", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
            }
            let mut crouched = g.awareness.crouching.contains(&me);
            let was = crouched;
            let mut stand_why: Option<&str> = None;
            if fighter.hiding {
                // Crouched while it hides, whatever it holds (`Game::sneaks`).
            } else if person && matches!(arm, Arm::Gun(_)) {
                let moved = fighter.last_feet.map_or(0.0, |l| flat(l, feet));
                fighter.last_feet = Some(feet);
                let settling = fighter.still_for < stance::CROUCH_SETTLE;
                fighter.still_for = if dt > 0.0 && moved / dt > stance::STILL_SPEED { 0.0 } else { fighter.still_for + dt };
                // Just settled somewhere (a post reached, a stop): it decides soon.
                if settling && fighter.still_for >= stance::CROUCH_SETTLE {
                    fighter.stance_in = fighter.stance_in.min(stance::between(stance::SETTLED_DECIDE, next_unit(&mut f.stance_rng)));
                }
                fighter.unseen_for = if sees { 0.0 } else { fighter.unseen_for + dt };
                let cover = fighter.tactic.cover;
                let post_pending = g.awareness.tactics.posts.get(&me).is_some_and(|p| flat(p.at, feet) > tactics::AT_POST);
                let low_hide = cover.is_some_and(|cv| cv.low && matches!(cv.phase, Phase::Hiding { .. }));
                let low_up = cover.is_some_and(|cv| cv.low && !matches!(cv.phase, Phase::Hiding { .. }));
                let s = stance::Situation { distance: away, unseen_for: fighter.unseen_for, close_threat: target_close, still_for: fighter.still_for, busy: fleeing || staggering.is_some() || post_pending };
                if low_hide && !post_pending && !fleeing {
                    if !crouched {
                        crouched = true;
                        f.stats.low_crouches += 1;
                    }
                } else if let Some(why) = stance::stand_reason(&s).or(low_up.then_some("to fire over its cover")) {
                    crouched = false;
                    stand_why = Some(why);
                } else {
                    fighter.stance_in -= dt;
                    if fighter.stance_in <= 0.0 {
                        fighter.stance_in = stance::between(stance::STANCE_DECIDE, next_unit(&mut f.stance_rng));
                        let u = next_unit(&mut f.stance_rng);
                        match fighter.crouched_since {
                            Some(since) if crouched => {
                                if u < stance::shift_chance(clock - since) {
                                    let step = stance::between(stance::SHIFT, next_unit(&mut f.stance_rng));
                                    let left = next_unit(&mut f.stance_rng) < 0.5;
                                    fighter.tactic.shift = Some(stance::shift_point(feet, tfeet, step, left));
                                    f.stats.shifts += 1;
                                    crouched = false;
                                    stand_why = Some("to shift");
                                    info!("npc combat: {me_name} shifts {step:.0} units to its {} after {:.1} s crouched", if left { "left" } else { "right" }, clock - since, me_name = tactics::who(g, me));
                                }
                            }
                            _ => {
                                if stance::may_crouch(&s) && u < stance::crouch_chance(&temper, away) {
                                    crouched = true;
                                }
                            }
                        }
                    }
                }
            } else {
                crouched = false;
            }
            if crouched != was {
                if crouched {
                    fighter.crouched_since = Some(clock);
                    f.stats.crouches += 1;
                    g.awareness.crouching.insert(me);
                    let low = fighter.tactic.cover.is_some_and(|cv| cv.low);
                    info!("npc combat: {me_name} crouches {} {target_name} ({away:.0} units away)", if low { "behind low cover from" } else { "to fire at" }, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                } else {
                    fighter.crouched_since = None;
                    f.stats.stands += 1;
                    let why = stand_why.unwrap_or("it no longer fires");
                    if why == "a close-combat enemy is coming in" {
                        f.stats.stands_close += 1;
                    }
                    g.awareness.crouching.remove(&me);
                    info!("npc combat: {me_name} stands up ({why}; {target_name} {away:.0} units away)", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
            }
            // Blocking (§14.3): a melee person against a close-combat opponent; its
            // block ends; its opponent's blow begun may raise one after a reaction time.
            let can_block = person && target_close && !fleeing && staggering.is_none() && matches!(arm, Arm::Melee(_)) && fnv_actor::player_clips::blocks(melee_prefix(c, &arm));
            if !can_block {
                fighter.block = None;
                fighter.react = None;
            }
            if fighter.block.is_some_and(|(until, _)| clock >= until) {
                fighter.block = None;
            }
            // Back from the shooter (`Fighter::opp_blows_unseen`): blows begun meanwhile
            // are counted as seen, with no reaction to them.
            if std::mem::take(&mut fighter.opp_blows_unseen) {
                fighter.seen_opp_blows = fighter.seen_opp_blows.max(opp_blows);
            }
            if opp_blows > fighter.seen_opp_blows {
                fighter.seen_opp_blows = opp_blows;
                if can_block && fighter.blows.is_empty() && fighter.block.is_none() && fighter.react.is_none() && sees && off <= stance::BLOCK_REACT_FACING {
                    fighter.react = Some((clock + stance::between(stance::BLOCK_REACT, next_unit(&mut f.stance_rng)), clock + opp_hit_in));
                }
            }
            if let Some((due, lands)) = fighter.react.filter(|(due, _)| clock >= *due) {
                fighter.react = None;
                let chance = style.map_or(0.0, |s| melee_block_chance(s, true));
                if fighter.block.is_none() && next_unit(&mut f.stance_rng) * 100.0 < chance {
                    let until = (lands.max(clock) + stance::between(stance::BLOCK_AFTER, next_unit(&mut f.stance_rng))).max(clock + stance::BLOCK_MIN);
                    fighter.block = Some((until, true));
                    f.stats.blocks += 1;
                    f.stats.reactive_blocks += 1;
                    info!("npc combat: {me_name} blocks {target_name}'s blow (reacting, {:.2} s after it began; {chance:.0} %)", due - (lands - opp_hit_in), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                }
            }
            if fighter.block.is_some() {
                guarding.insert(me, heading(global));
            }
            // It holds its fire while it uses a stimpak (`npc_stimpaks.rs`), and a creature
            // flagged No Combat in Water while it swims ("will not perform attacks in
            // water" [documented: GECK wiki Animation Tab]); so does every melee fighter
            // that swims (`fnv_combat::swim_melee`, #7535).
            let swims = g.motion(me).swimming;
            let melee_hold = fnv_combat::swim_melee::holds_blows(swims, !matches!(arm, Arm::Gun(_)));
            let in_water_hold = melee_hold || (swims && g.no_combat_in_water(me));
            if melee_hold && !fighter.swim_noted {
                fighter.swim_noted = true;
                info!("npc combat: {me_name} swims: it strikes no blow at {target_name} until it stands again (noted once a fight)", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
            }
            // Off its feet in a code mod's physical rig (`codemod_rig.rs`): no attack
            // until it stands again (code-mods-0.4-animation.md §6.5) [design].
            let rig_stunned = motion.as_deref().is_some_and(|m| m.stunned.contains(&id));
            // Its body still turned aside by the unarmed step it drew its gun in: the shot
            // waits the part of a second until the gun's own step has faded in (#10252)
            // [design: what the original does with its legs during a draw is not measured;
            // observer check 10252-side-step-while-drawing].
            let turned_aside = person && matches!(arm, Arm::Gun(_)) && hold.zip(loco).is_some_and(|(h, l)| l.unarmed_side_step_shows(&h.stance.moves));
            let ready = sees
                && !in_water_hold
                && !rig_stunned
                && facing
                && !turned_aside
                && !hold_fire
                && staggering.is_none()
                && !g.using_stimpak(me)
                && idle_holds.is_none()
                && fighter.block.is_none()
                && clock >= fighter.recoil_until
                && fighter.seen_for >= REACTION_SECONDS
                && hold.is_none_or(|h| h.anim.stage == Stage::Drawn);
            let pitch = aim_pitch(eyes, tchest);
            // Down the sights while it fires at a far target, from the hip near.
            let sight_fov = match &arm {
                Arm::Gun(w) => c.forms.weapons.get(w).map_or(0.0, |ws| ws.sight_fov),
                _ => 0.0,
            };
            let sights = ready && aims_down_sights(fighter.sights, away, sight_fov);
            if sights && !fighter.sights {
                f.stats.sights_raised += 1;
            }
            // The first time a gunman is ready in a fight is logged too (a new fight after
            // a search may begin from the hip); melee fighters and creatures have no aim.
            if Some(sights) != fighter.ready_sights && ready && matches!(arm, Arm::Gun(_)) {
                fighter.ready_sights = Some(sights);
                let name = g.data.name(me);
                if sights {
                    info!("npc combat: {name} {me} aims down the sights, its target {away:.0} units away (beyond {HIP_FIRE_WITHIN:.0}): walks while aiming");
                } else if sight_fov <= 0.0 {
                    info!("npc combat: {name} {me} fires from the hip, its target {away:.0} units away (its weapon has no sights)");
                } else {
                    info!("npc combat: {name} {me} fires from the hip, its target {away:.0} units away (within {HIP_FIRE_WITHIN:.0})");
                }
            }
            fighter.sights = sights;
            if sights {
                g.awareness.aiming.insert(me);
            } else {
                g.awareness.aiming.remove(&me);
            }
            f.poses.insert(id, Pose { pitch, weapon: weapons.get(&id).copied(), sights, crouched, blocking: fighter.block.is_some(), distance: away, stop: None, contact: None });
            if grenade_probe.actor() == Some(me) {
                grenade_probe.observe(g, &c.forms, nvf_play::combat::held_grenade_probe::Frame {
                    clock, dt, actor: me, target, selected: g.held_weapon(me).map(|(w, _)| w), held: weapons.get(&id).copied(),
                    collision_ready: phys.as_deref().is_some_and(|p| {
                        let here = match (space, p.space) {
                            (Some(Space::World(w)), nvf_play::phys::cells::Space::Exterior) => w == p.worldspace,
                            (Some(Space::Interior(c)), nvf_play::phys::cells::Space::Interior(i)) => c == i,
                            _ => false,
                        };
                        here && p.player.is_some() && p.ready_at(feet) && p.ready_at(tfeet)
                    }),
                    drawn: hold.is_some_and(|h| h.anim.stage == Stage::Drawn),
                    ready, person, fleeing, eyes, feet, target_feet: tfeet, gravity,
                    due: f.grenade_at.get(&id).filter(|(t, _)| *t == target).map(|(_, at)| *at),
                });
            }
            match &arm {
                Arm::Gun(_) if matches!(fighter.ranged, Some(RangedAttack::Grenade)) => {
                    use crate::npc_grenades::{self, Decision, ThrowInput};
                    // This branch owns the whole update: a denied or waiting throw
                    // cannot fall through to a firearm cycle or its pending shots.
                    let previous = f.grenade_at.get(&id).copied();
                    let mut deadline = previous;
                    // People, and of the creatures the Ghost People alone (#8449; owner
                    // decision 2026-12-19: `fnv_game::ghost_people`); a Ghost holds a
                    // grenade where its folder has the stance (`outfits::arm_creatures`).
                    let input = ThrowInput { target, clock, ready: ready && !fleeing && (person || g.is_ghost_people(me)), origin: eyes, target_at: tfeet, gravity };
                    let decision = npc_grenades::plan(
                        &mut deadline,
                        input,
                        g,
                        // Not a live unit planted on it (`Extra::live`, #1640).
                        |g| g.world.peek(me).and_then(|s| s.inventory.as_ref()).and_then(|inv| npc_grenades::carried(&c.forms, inv.free_iter())),
                        |g, gr| {
                            let spares = style.is_none_or(|s| g.spares_spectators(me, s));
                            let ignores_group = style.is_some_and(|s| s.ignore_damaging_group);
                            places
                                .iter()
                                .filter(|(k, _)| **k != id && **k != target.0)
                                .filter(|(_, p)| vec::len(vec::sub(p.0, tfeet)) < gr.blast)
                                .map(|(k, _)| FormId(*k))
                                .find(|k| !g.would_attack(me, *k) && if g.comrades(me, *k) { !ignores_group } else { spares })
                        },
                        || next_unit(&mut f.grenade_rng),
                    );
                    if let Some(deadline) = deadline.filter(|next| Some(*next) != previous) {
                        f.grenade_at.insert(id, deadline);
                    }
                    let away_feet = vec::len(vec::sub(tfeet, eyes));
                    match decision {
                        Decision::Waiting => {}
                        Decision::Empty => debug!("npc combat: {me_name} has no grenade to throw", me_name = tactics::who(g, me)),
                        Decision::OutOfBand(gr) => {
                            debug!("npc combat: {me_name} keeps its {}: {target_name} is {away_feet:.0} units away (throws between {:.0} and {:.0})", g.data.name(gr.weapon), npc_grenades::MIN_THROW, npc_grenades::reach(&gr, gravity), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                        }
                        Decision::Held { grenade: gr, by } => {
                            f.stats.grenade_holds += 1;
                            info!("npc combat: {me_name} keeps its grenade: {} would be caught in its blast at {target_name} (radius {:.0})", tactics::who(g, by), gr.blast, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                        }
                        Decision::Throw(throw) => {
                            if let Some(throw) = npc_grenades::commit(throw, |weapon| g.world.remove_item(me, weapon, 1)) {
                                let gr = throw.grenade;
                                fire.write(ActorFire { shooter: me, weapon: gr.weapon, origin: throw.origin, aim: throw.aim, cone: GRENADE_CONE, muzzle: None, harmless: false, sure: None });
                                anims.write(PlayAttack { actor: id, weapon: Some(gr.weapon), melee: false, sights: false, kind: Move::Attack, power: None, swing: None });
                                let left = g.world.peek(me).and_then(|s| s.inventory.as_ref()).map_or(0, |i| i.free_count(gr.weapon));
                                f.stats.grenades += 1;
                                info!("npc combat: {me_name} throws {} at {target_name} ({away_feet:.0} units, blast {:.0}); {left} left", g.data.name(gr.weapon), gr.blast, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                g.attack_line(me, Some(target), false, true);
                            } else {
                                debug!("npc combat: {me_name} keeps its grenade: its selected item could not be spent", me_name = tactics::who(g, me));
                            }
                        }
                    }
                    // A burst under way ends with the switch to a grenade: the gun's
                    // next pull starts a fresh one, its pause still running.
                    fighter.burst.let_go();
                    fighter.burst.tick(dt);
                }
                Arm::Gun(w) => {
                    let Some(ws) = c.forms.weapons.get(w) else { continue };
                    let Some((cycle, reload_timed)) = fighter.ranged.as_mut().and_then(RangedAttack::firearm_mut) else { continue };
                    // A script may change the gun during the fight (#2272).
                    if cycle.restat(ws) {
                        *reload_timed = false;
                    }
                    // Its reload takes as long as its reload clips in its rig, once known
                    // (between reloads, so one under way runs to its end); a semi-automatic
                    // gun's shots follow its attack clip there as the player's do (#2739:
                    // `fnv_combat::attack::npc_clip_timing`).
                    if !*reload_timed && matches!(cycle.phase, GunPhase::Ready | GunPhase::Cooldown { .. }) {
                        if let Some((timed, timing)) = times.gun_timing(id, *w, ws, &c.tuning, || teammate_attack_rate(g, me, Some(*w))) {
                            cycle.timing = timing;
                            *reload_timed = true;
                            // A body gun gets its magazine with its reload clip: it reloads
                            // as the people's guns do; without the clip it fires on without
                            // one (`body_weapon::has_magazine`, #2739).
                            let magazine = fnv_combat::body_weapon::has_magazine(ws.embedded, timed.reload_len);
                            if ws.embedded {
                                let pace = match timed.attack_len {
                                    Some(len) => format!(
                                        "fires every {:.2} s (its attack clip {len:.2} s{})",
                                        cycle.timing.interval,
                                        timed.next_attack.map_or(String::new(), |(t, _)| format!(", the next shot from its a: key at {t:.2} s"))
                                    ),
                                    None if ws.automatic => format!("fires every {:.2} s (its Fire Rate)", cycle.timing.interval),
                                    None => format!("fires every {:.2} s (1 / Attack Shots/Sec: no attack clip in its rig)", cycle.timing.interval),
                                };
                                let mag = match timed.reload_len.filter(|_| magazine) {
                                    Some(len) => format!("has a magazine of {} and reloads in {len:.2} s", cycle.clip_size),
                                    None if turns => format!("has no reload clip in its rig: a magazine of {} to take turns with its other body guns", cycle.clip_size),
                                    None => "has no reload clip in its rig: no magazine".to_string(),
                                };
                                info!("npc combat: {me_name}'s body gun {} {pace}; {mag}", ws.edid.as_deref().unwrap_or("?"), me_name = tactics::who(g, me));
                            }
                            cycle.no_ammo = !(magazine || turns);
                        }
                    }
                    let reloading = cycle.reloading();
                    fighter.firing_for = if ready && !reloading { fighter.firing_for + dt } else { 0.0 };
                    // Automatic weapons hold the trigger for a burst, then let it go for a
                    // pause (`fnv_combat::burst`); others pull it again each time the cycle
                    // is ready and the style's firing delay has passed. Not while it
                    // reloads: a pull would stop a round-by-round reload after a round.
                    fighter.pull_in = (fighter.pull_in - dt).max(0.0);
                    fighter.burst.tick(dt);
                    let pull = if ws.automatic { fighter.burst.may_fire() } else { !fighter.pulled && fighter.pull_in <= 0.0 };
                    let mut trigger = ready && !reloading && pull;
                    // A wall in the way holds the shot (`combat_tactics` module notes),
                    // looked at as the trigger is pulled, not every frame; the shot goes
                    // at the point the line is clear to.
                    let mut aim_at = tchest;
                    if trigger {
                        let t = &mut fighter.tactic;
                        let line = t.shot_line.filter(|(k, until, _)| *k == target.0 && clock < *until).map(|l| l.2);
                        if let Some(p) = line {
                            aim_at = p;
                        } else if t.wall.is_some_and(|w| clock < w.recheck_at) {
                            trigger = false;
                        } else {
                            match tactics::shot_clear(phys.as_deref_mut(), eyes, muzzle_at.get(&id).copied().or_else(|| embedded_at(id, ws)), tchest, teyes) {
                                Some(p) => {
                                    aim_at = p;
                                    t.shot_line = Some((target.0, clock + tactics::LINE_CLEAR_FOR, p));
                                    if let Some(w) = t.wall.take() {
                                        battle.wall_clears += 1;
                                        info!("npc combat: {me_name} has a clear shot at {target_name} again after {:.1} s (at its {})", clock - w.since, if p == tchest { "chest" } else { "head" }, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                    }
                                }
                                None => {
                                    trigger = false;
                                    t.shot_line = None;
                                    match t.wall {
                                        Some(w) => t.wall = Some(tactics::Wall { recheck_at: clock + tactics::WALL_RECHECK, ..w }),
                                        None => {
                                            // Standing eyes: a crouched fighter steps aside standing.
                                            let eye = (eyes[2] - feet[2]) / if crouched { stance::CROUCH_EYE } else { 1.0 };
                                            let step = tactics::wall_step(phys.as_deref_mut(), feet, eye, tfeet, tchest, id % 2 == 0);
                                            battle.wall_holds += 1;
                                            if step.is_some() {
                                                battle.wall_steps += 1;
                                            }
                                            info!(
                                                "npc combat: {me_name} holds fire: a wall stands between it and {target_name} ({shot_distance:.0} units); {}",
                                                match step {
                                                    Some(at) => format!("steps aside {:.0} units to a clear line", flat(at, feet)),
                                                    None => "no clear line a step aside: closes in".to_string(),
                                                }, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                            t.wall = Some(tactics::Wall { target: target.0, since: clock, recheck_at: clock + tactics::WALL_RECHECK, step });
                                        }
                                    }
                                }
                            }
                        }
                        if !trigger {
                            fighter.firing_for = 0.0;
                        }
                    }
                    fighter.pulled = trigger;
                    if !trigger {
                        // A burst cut short: the next pull starts a fresh one.
                        fighter.burst.let_go();
                    }
                    // An empty magazine is reloaded at once, whether it can fire or not;
                    // it carries what it loads (module notes).
                    let empty = cycle.magazine < cycle.ammo_use && cycle.regen.is_none();
                    // Taking turns with its body guns: a spent one hands the turn on
                    // (`body_weapons`); it reloads meanwhile, and goes on reloading when
                    // no other gun suits (#2739).
                    if empty && !reloading && turns && f.spent.insert(id) {
                        info!("npc combat: {me_name} has spent its {}'s magazine", ws.edid.as_deref().unwrap_or("?"), me_name = tactics::who(g, me));
                    }
                    let rounds = cycle.timing.rounds;
                    // Its clip moved by a script, the cycle goes with it (`clip_edits.rs`).
                    cycle.move_clip(times.beyond(id, cycle.clip_part(), dt));
                    let events = cycle.step(&c.tuning, Input { trigger, reload: empty && !reloading, dt, carried: u32::MAX / 2 });
                    let (magazine, reload_secs) = ((cycle.magazine, cycle.clip_size), cycle.timing.reload);
                    for e in events {
                        match e {
                            Event::Fired { .. } => {
                                let mult = style.map_or((1.0, 1.0), |s| s.semi_auto_delay_mult);
                                if !ws.automatic {
                                    let (lo, hi) = (ws.semi_auto_fire_delay[0] * mult.0, ws.semi_auto_fire_delay[1] * mult.1);
                                    fighter.pull_in = (lo + (hi - lo).max(0.0) * next_unit(&mut f.rng)).max(0.0);
                                } else if let Some(end) = fighter.burst.fired(ws.fire_rate, mult, next_unit(&mut f.rng)) {
                                    info!("npc combat: {me_name} fires a burst of {} rounds at {target_name}, then lets go for {:.2} s", end.rounds, end.pause, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                }
                                // Aimed from the eyes, drawn from the muzzle when the weapon
                                // has one (module notes).
                                let embedded = if muzzle_at.contains_key(&id) { None } else { embedded_at(id, ws) };
                                let muzzle = muzzle_at.get(&id).copied().or(embedded);
                                // A round gravity bends (a Securitron's grenade launcher) goes
                                // up on the low arc that lands it on the aim point; any other
                                // along the line ([`gun_shot`]).
                                let ballistics = c.projectile_ballistics(&g.world, Some(g), me, *w, gravity);
                                let (origin, aim) = gun_shot(eyes, aim_at, ballistics);
                                if !fighter.opened_fire {
                                    fighter.opened_fire = true;
                                    if let Some(s) = seats.iter_mut().find(|s| s.id == id) {
                                        s.opened = true;
                                    }
                                    let node = embedded.and(ws.embedded_node.as_deref()).map_or(String::new(), |n| format!(", shooting from its embedded weapon's node {n}"));
                                    info!("npc combat: {me_name} opens fire on {target_name} from {shot_distance:.0} units (reach {:.0}){node}", gun.and_then(|r| r.reach).unwrap_or(f32::INFINITY), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                    // What its body does in the frame of its first shot (#10252).
                                    if let (Some(l), true) = (loco, person) {
                                        info!("npc combat: {me_name} first shot: facing {:.1}° off {target_name}, {}, {}", off.to_degrees(), hold.map_or("no weapon model".to_string(), |h| format!("weapon {:?} for {:.2} s", h.anim.stage, h.anim.time)), l.pose_news(), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                    }
                                }
                                let first = f.stats.from_muzzle + f.stats.from_eyes == 0 || fighter.firing_for <= dt;
                                match muzzle {
                                    Some(_) => f.stats.from_muzzle += 1,
                                    None => f.stats.from_eyes += 1,
                                }
                                if first {
                                    if let Some((speed, fall)) = ballistics {
                                        let line = vec::normalize(vec::sub(aim_at, eyes));
                                        info!(
                                            "npc combat: {me} lobs its {} at {target_name}: {:.1} degrees above the line to it ({:.0} units, speed {speed:.0}, gravity {fall:.0})",
                                            ws.edid.as_deref().unwrap_or("?"),
                                            (aim[2].clamp(-1.0, 1.0).asin() - line[2].clamp(-1.0, 1.0).asin()).to_degrees(),
                                            vec::len(vec::sub(aim_at, origin)),
                                            target_name = tactics::who(g, target),
                                        );
                                    }
                                    match muzzle {
                                        Some(m) => {
                                            let d = vec::sub(m, eyes);
                                            info!("npc combat: {me} shots are drawn from its weapon's muzzle ({:.0} units from its eyes, {:.0} below them)", vec::len(d), -d[2]);
                                        }
                                        None => info!("npc combat: {me} shots are drawn from its eyes (its weapon has no muzzle node)"),
                                    }
                                }
                                let skill = ws.skill.as_deref().and_then(fnv_game::functions::av_by_name).map_or(50.0, |code| fnv_game::functions::actor_value_capped(g, me, code)) as f32;
                                let strength = fnv_game::functions::actor_value_capped(g, me, fnv_game::actor_values::STRENGTH) as f32;
                                if fighter.sights {
                                    f.stats.sights_shots += 1;
                                } else {
                                    f.stats.hip_shots += 1;
                                }
                                // Crouched: no standing term in the spread (§14.2). A crippled
                                // arm (Left/Right Attack Condition) or head widens it as the
                                // player's [design: the same settings, actors.md §8.12,
                                // crippled-limbs.md §3].
                                use fnv_game::combat::{HEAD, LEFT_ARM, RIGHT_ARM};
                                // Ignore Crippled Limbs (72): no crippled-limb spread [documented: GECK wiki Stats List].
                                let ignore = g.ignores_crippled_limbs(me);
                                let (left_arm_crippled, right_arm_crippled, head_crippled) = (!ignore && g.is_crippled(me, LEFT_ARM), !ignore && g.is_crippled(me, RIGHT_ARM), !ignore && g.is_crippled(me, HEAD));
                                // Walking or running widens it as the player's (#2125): its most
                                // recent gait, up to a frame old at a start, stop or walk/run change.
                                let gait = shot_gait(loco.map(|l| (l.velocity, l.pace, l.blend.cur.mv)));
                                let st = shot_stance(fighter.sights, crouched, gait, skill, strength, [left_arm_crippled, right_arm_crippled, head_crippled]);
                                let actor_spread = shot_spread(&c.rules, &c.tuning, ws, &st, g.gun_wobble_off(me));
                                let actor_spread = g.other.unlisted2.npc_spread(me, actor_spread);
                                g.other.jg9.spreads.insert(me, actor_spread);
                                let cone = spread::cone_deg(actor_spread, 0.0, ws, &[]) + settling(fighter.firing_for);
                                fire.write(ActorFire { shooter: me, weapon: *w, origin, aim, cone, muzzle, harmless: false, sure: None });
                                anims.write(PlayAttack { actor: id, weapon: Some(*w), melee: false, sights: fighter.sights, kind: Move::Attack, power: None, swing: None });
                                f.stats.shots += 1;
                                if fires_closing_in {
                                    f.melee_first_shot.insert(id, clock);
                                }
                                f.stats.shot_offs.push(off.to_degrees());
                                if let Some(r) = gun.and_then(|r| r.reach).filter(|r| *r > 0.0) {
                                    let share = shot_distance / r;
                                    f.stats.farthest_share = f.stats.farthest_share.max(share);
                                    if share > 1.0 {
                                        f.stats.shots_beyond += 1;
                                    }
                                }
                                // Its Attack line, on its own timer (fnv_game::combat_lines).
                                g.attack_line(me, Some(target), false, false);
                            }
                            Event::ReloadStarted => {
                                f.stats.reloads += 1;
                                if rounds.is_some() {
                                    f.stats.round_reloads += 1;
                                }
                                anims.write(PlayAttack { actor: id, weapon: Some(*w), melee: false, sights: false, kind: Move::Reload, power: None, swing: None });
                                let how = match rounds {
                                    Some(r) => format!("round by round (opens {:.2} s, {:.2} s a round, closes {:.2} s)", r.open, r.round, r.close),
                                    None => format!("in {:.2} s{}", reload_secs, if *reload_timed { "" } else { ", the fallback time" }),
                                };
                                info!("npc combat: {} {me} reloads {} {how}", g.data.name(me), ws.edid.as_deref().unwrap_or("?"));
                            }
                            // The opening clip played: each round the reload clip from its start.
                            Event::ReloadRound => {
                                anims.write(PlayAttack { actor: id, weapon: Some(*w), melee: false, sights: false, kind: Move::ReloadRound, power: None, swing: None });
                            }
                            Event::Reloaded { taken } => info!("npc combat: {} {me} reloaded {taken}, magazine {}/{}", g.data.name(me), magazine.0, magazine.1),
                            _ => {}
                        }
                    }
                }
                Arm::Melee(_) | Arm::Creature(..) => {
                    // How it moves, for a power attack by movement (combat-rules.md §10.1).
                    if let (Some(l), true) = (fighter.walk_feet, dt > 0.0) {
                        fighter.velocity = [(feet[0] - l[0]) / dt, (feet[1] - l[1]) / dt];
                    }
                    fighter.walk_feet = Some(feet);
                    // How its target moves: this frame's step evened with the last
                    // (a frame without a physics step reads as standing still).
                    if let Some(k) = knocked.get(&target.0) {
                        fighter.push = Some(Push::begin(*k, fighter.push));
                    }
                    fighter.target_walk = match fighter.target_feet {
                        Some((t, l)) if t == target && dt > 0.0 => {
                            let step = [tfeet[0] - l[0], tfeet[1] - l[1]];
                            let own = fighter.push.as_mut().map_or(step, |p| p.own_step(step, dt));
                            if step[0].hypot(step[1]) > TARGET_SPEED_MAX * dt {
                                [0.0, 0.0]
                            } else {
                                [0, 1].map(|i| (own[i] / dt + fighter.target_walk[i]) * 0.5)
                            }
                        }
                        Some((t, _)) if t == target => fighter.target_walk,
                        _ => {
                            fighter.push = None;
                            [0.0, 0.0]
                        }
                    };
                    if fighter.push.is_some_and(|p| p.over()) {
                        fighter.push = None;
                    }
                    fighter.target_velocity = match fighter.target_feet {
                        Some((t, l)) if t == target && dt > 0.0 => {
                            let now = [(tfeet[0] - l[0]) / dt, (tfeet[1] - l[1]) / dt];
                            if now[0].hypot(now[1]) > TARGET_SPEED_MAX {
                                [0.0, 0.0]
                            } else {
                                [(now[0] + fighter.target_velocity[0]) * 0.5, (now[1] + fighter.target_velocity[1]) * 0.5]
                            }
                        }
                        Some((t, _)) if t == target => fighter.target_velocity,
                        _ => [0.0, 0.0],
                    };
                    if fighter.target_feet.is_some_and(|(t, _)| t != target) {
                        fighter.run_up = RunUp::default();
                    }
                    fighter.target_feet = Some((target, tfeet));
                    // Where its walk stops short of the target, and where a lunge does.
                    let stop = match (&arm, gap) {
                        (Arm::Creature(..), gap) => creature_spacing(gap.map(|gap| away - gap), reach).0,
                        (_, Some(gap)) => melee_spacing(away - gap, radii.unwrap_or(away - gap), reach).0,
                        (_, None) => reach * MELEE_SPACING_SHARE,
                    };
                    let lunge_to = gap.map(|gap| {
                        let end = lunge_end(away - gap, ahead);
                        let to = [tfeet[0] - feet[0], tfeet[1] - feet[1]];
                        let measured = matches!(arm, Arm::Creature(..)) && rigs.get(&id).is_some_and(|r| measured_body_reach(&r.skeleton).is_some());
                        lunge_stop(stop, end, measured, backs_away(target_away(fighter.target_walk, to)))
                    });
                    if let Some(p) = f.poses.get_mut(&id) {
                        p.stop = Some(stop);
                        p.contact = lunge_to;
                    }
                    f.stats.melee_closest = Some(f.stats.melee_closest.map_or(away, |c| c.min(away)));
                    // The blow's own time: its clip's, which a script may have moved.
                    let blow_dt = dt + times.beyond(id, Some(fnv_combat::attack::ClipPart::Attack), dt);
                    fighter.strike_in = (fighter.strike_in - blow_dt).max(0.0);
                    let near = in_melee_reach(&arm, away, gap, radii, reach);
                    // The last blow's clip, once started: its blow lands at its own `Hit`
                    // key, and the next decision comes at its `a:` key (module notes).
                    if let Some(sw) = fighter.swing.as_mut() {
                        sw.t += blow_dt;
                        if let Some(clip) = times.swings.remove(&id).filter(|_| sw.clip.is_none() && sw.takes_clip()) {
                            sw.clip = Some(clip);
                            // (Before this frame's countdown below.)
                            if let Some(b) = fighter.blows.last_mut() {
                                b.0 = (clip.hit - sw.t + blow_dt).max(0.0);
                            }
                            fighter.strike_in = sw.ready_in(fighter.strike_in);
                        }
                        if sw.t > sw.ends_at() {
                            fighter.swing = None;
                        }
                    }
                    // Blows whose clip has reached its `Hit` key land, if the target is
                    // still within reach.
                    for b in &mut fighter.blows {
                        b.0 -= blow_dt;
                    }
                    let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut fighter.blows).into_iter().partition(|b| b.0 <= 0.0);
                    fighter.blows = wait;
                    for (_, b) in due {
                        if near {
                            strike.write(ActorStrike { point: tchest, ..b });
                        } else {
                            f.stats.missed += 1;
                        }
                    }
                    // The recovery after a run of blows (#6083, `owes_recovery`): out of
                    // reach it is waited out at once (a chase counts towards it); in reach
                    // it is the decision's hold, below. Reach alone decides which: a
                    // fighter in reach that is not ready this frame (turning to its
                    // target, staggered) keeps its recovery owed for that decision
                    // (peer review on #7297).
                    let in_reach = near && (feet[2] - tfeet[2]).abs() < 128.0;
                    let decides_near = ready && in_reach;
                    let recovering = fighter.strike_in <= 0.0 && owes_recovery(fighter.recover, fighter.swing.as_ref());
                    if recovering && !in_reach {
                        let (rest, held) = (swing_rest(fighter.swing.as_ref()), hold_seconds(style.map_or(DEFAULT_HOLD, |s| s.hold_timer), next_unit(&mut f.rng)));
                        fighter.strike_in = rest + held;
                        fighter.recover = false;
                        fighter.swing = None;
                        f.stats.recoveries += 1;
                        info!("npc combat: {me_name} recovers from its blows for {held:.2} s after its swing's last {rest:.2} s (its target out of reach)", me_name = tactics::who(g, me));
                    }
                    let recovering = recovering && decides_near;
                    // The melee decision: block (against close combat, §14.3), attack, or
                    // hold for the style's hold timer [documented: the order].
                    // A rushing attack (§17.2): rolled once as its target comes within the
                    // rush distance; beyond it, rolled again next time.
                    let bodies = gap.map_or(0.0, |gp| away - gp);
                    if let Some((rd, chance)) = style.and_then(|s| fnv_game::combat_style::rush_distance(s, reach).map(|d| (d, s.rushing_attack_chance))) {
                        if away > rd + bodies {
                            fighter.rush = None;
                        } else if fighter.rush.is_none() && !near && !fleeing {
                            let rushes = next_unit(&mut f.maneuver_rng) * 100.0 < chance;
                            fighter.rush = Some(rushes);
                            if rushes {
                                f.stats.rushes += 1;
                                info!("npc combat: {me_name} rushes {target_name} from {away:.0} units ({chance:.0} %)", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                            }
                        }
                    }
                    let rushing = fighter.rush == Some(true);
                    // A creature closing in fast may begin its blow on the run, short of its
                    // reach, by the time its clip takes to reach the `Hit` key: a forward
                    // power attack (a lunge) where it has the clip, else an ordinary blow
                    // (`lunge_band`). Rolled once a band, by its style's chances.
                    // (A person makes no such lunge: its legs are not asked about here.)
                    let lame = (!lean || matches!(arm, Arm::Creature(..))) && (g.is_crippled(me, fnv_game::combat::LEFT_MOBILITY) || g.is_crippled(me, fnv_game::combat::RIGHT_MOBILITY));
                    // (the lunges it may make, whether only a lunge goes)
                    let opponent = Opponent { attacking: under_attack, recoiling: opp_recoiling, blocking: opp_blocking, unconscious: g.is_out_cold(target) };
                    let mut early: Option<(Vec<(Power, f32)>, bool)> = None;
                    // Whether a lunge would still find the target within reach at its
                    // `Hit` key (`lunge_reaches`); within reach as on the run.
                    let mut lunge_lands = true;
                    if let Arm::Creature(..) = &arm {
                        let (stop_at, strike_at) = creature_spacing(gap.map(|gap| away - gap), reach);
                        let to = [tfeet[0] - feet[0], tfeet[1] - feet[1]];
                        // Where a lunge stops (`Fighters::lunge_room`).
                        let contact = lunge_to.unwrap_or(stop_at);
                        let retreat = target_away(fighter.target_velocity, to);
                        let run = residents.as_deref().map_or(f32::INFINITY, |r| r.alert_speeds(me).run * g.awareness.pace_of(me));
                        let closing = closing_speed(fighter.velocity, fighter.target_velocity, to, run * 1.1);
                        let hit_normal = times.hit.get(&id).copied().unwrap_or(DEFAULT_HIT);
                        // No lunge at a target that would be out of its reach by the
                        // lunge's `Hit` key (`lunge_reaches`).
                        let forward = times
                            .powers
                            .get(&id)
                            .and_then(|have| have.iter().copied().find(|p| p.0 == Power::Forward))
                            .filter(|_| !lame)
                            .filter(|p| {
                                lunge_lands = lunge_reaches(retreat, p.1, strike_at - contact);
                                lunge_lands
                            });
                        let band_normal = lunge_band(closing, hit_normal);
                        let band_forward = forward.map_or(0.0, |p| lunge_band(closing, p.1));
                        let band = band_normal.max(band_forward);
                        // Rolled again only once the target is beyond the widest band (a
                        // frame without a physics step reads as standing still), or it
                        // has been short of its target for a while since (a target that
                        // keeps backing away within the band).
                        if !near && (away > strike_at + RUN_ATTACK_MAX || clock - fighter.lunge_at >= RUN_ATTACK_AGAIN) {
                            fighter.lunge_rolled = false;
                        }
                        fighter.run_up.see(away > strike_at + RUN_ATTACK_MAX, in_reach, clock);
                        let in_band = !near && band > 0.0 && away <= strike_at + band;
                        if in_band && !fighter.lunge_rolled && ready && !fleeing && fighter.strike_in <= 0.0 && (feet[2] - tfeet[2]).abs() < 128.0 {
                            fighter.lunge_rolled = true;
                            fighter.lunge_at = clock;
                            let lunge = forward.filter(|_| away <= strike_at + band_forward).into_iter().collect::<Vec<_>>();
                            let ordinary_ok = away <= strike_at + band_normal;
                            // No attack-chance roll on the run: a creature running in
                            // means to strike (owner: creatures were not aggressive
                            // enough); only a lunge rolls, by the power attack chance.
                            let wants = true;
                            // Beyond the ordinary blow's band only a lunge goes: its power
                            // attack chance is rolled now.
                            let lunge_only = !ordinary_ok;
                            let power_ok = !lunge_only || {
                                let chance = style.map_or(FALLBACK_POWER_CHANCE, |s| creature_power_chance(s, opponent, g.fatigue_share(me)));
                                next_unit(&mut f.lunge_rng) * 100.0 < chance
                            };
                            if wants && power_ok && (ordinary_ok || !lunge.is_empty()) {
                                f.stats.run_attacks += 1;
                                info!(
                                    "npc combat: {me_name} attacks {target_name} on the run from {away:.0} units ({}closing at {closing:.0} units/s; strikes within {strike_at:.0})",
                                    if lunge_only { "a lunge, " } else { "" }, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                early = Some((lunge, lunge_only));
                            }
                        }
                    }
                    let decide = ready && (near || early.is_some()) && (feet[2] - tfeet[2]).abs() < 128.0 && fighter.strike_in <= 0.0;
                    // Near its target and nothing decided for a while: what keeps it (#9837).
                    // Not one that flees, hides or waits for its next blow.
                    let (stall_before, strike_at) = (fighter.no_blow_for, f.own_strike.get(&id).copied().unwrap_or(want.1));
                    let waits = decide || fleeing || fighter.strike_in > 0.0 || fighter.reach_hide.is_some() || away > strike_at + STALL_LOG_NEAR;
                    fighter.no_blow_for = if waits { 0.0 } else { stall_before + dt };
                    if stall_due(stall_before, fighter.no_blow_for) {
                        let up = (feet[2] - tfeet[2]).abs();
                        let cloaked = g.detection_pair(me, target).target_invisible;
                        let why = stall_reasons(&[
                            (!near, format!("out of its strike distance ({away:.0} units away, strikes within {strike_at:.0})")),
                            (up >= 128.0, format!("{up:.0} units above or below it")),
                            (!sees, format!("the target {}", unseen_reason(g.detection.get(me, target), cloaked))),
                            (sees && fighter.seen_for < REACTION_SECONDS, "the target only just seen".into()),
                            (!facing, format!("not facing it ({:.0}° off)", off.to_degrees())),
                            (hold.is_some_and(|h| h.anim.stage != Stage::Drawn), "its weapon not drawn".into()),
                            (staggering.is_some(), "staggering".into()),
                            (idle_holds.is_some(), "an idle plays".into()),
                            (hold_fire, "it holds its attacks".into()),
                            (in_water_hold, "in water".into()),
                            (rig_stunned, "off its feet".into()),
                            (fighter.block.is_some() || clock < fighter.recoil_until, "blocking or recoiling".into()),
                        ]);
                        info!(
                            "npc combat: {me_name} has begun no attack on {target_name} for {:.0} s: {why}; at ({:.0}, {:.0}, {:.0}), the target at ({:.0}, {:.0}, {:.0}), moving at {:.0} units/s, stops within {:.0}, post {}",
                            fighter.no_blow_for, feet[0], feet[1], feet[2], tfeet[0], tfeet[1], tfeet[2],
                            fighter.velocity[0].hypot(fighter.velocity[1]),
                            want.0,
                            g.awareness.tactics.posts.get(&me).map_or("none".to_string(), |p| format!("{:?}", p.kind)),
                            me_name = tactics::who(g, me),
                            target_name = tactics::who(g, target),
                        );
                    }
                    let mut blocks = false;
                    if decide && can_block && !rushing && !recovering {
                        let chance = style.map_or(0.0, |s| melee_block_chance(s, under_attack));
                        if next_unit(&mut f.stance_rng) * 100.0 < chance {
                            let held = stance::between(style.map_or((0.5, 1.5), |s| s.hold_timer), next_unit(&mut f.stance_rng)).max(stance::BLOCK_MIN);
                            fighter.block = Some((clock + held, false));
                            fighter.strike_in = held;
                            fighter.swing = None;
                            fighter.recover = false;
                            blocks = true;
                            f.stats.blocks += 1;
                            info!("npc combat: {me_name} blocks {target_name}'s blow (decided, {held:.1} s; {chance:.0} %)", me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                            guarding.insert(me, heading(global));
                        }
                    }
                    let attack = decide
                        && !blocks
                        && !recovering
                        && (early.is_some() || rushing || style.is_none_or(|s| {
                            let (skill_name, h2h) = match &arm {
                                Arm::Melee(Some(w)) => (c.forms.weapons.get(w).and_then(|ws| ws.skill.clone()).unwrap_or_else(|| "Melee Weapons".into()), false),
                                Arm::Melee(None) => ("Unarmed".to_string(), true),
                                _ => ("Melee Weapons".to_string(), true),
                            };
                            let skill = fnv_game::functions::av_by_name(&skill_name).map_or(50.0, |code| fnv_game::functions::actor_value_capped(g, me, code)) as f32;
                            next_unit(&mut f.rng) * 100.0 < melee_attack_chance(s, skill, h2h, opponent)
                        }));
                    if decide && rushing && !recovering {
                        fighter.rush = Some(false);
                    }
                    if decide && !attack {
                        fighter.run_up.hold();
                    }
                    if decide && !blocks && !attack {
                        let held = hold_seconds(style.map_or(DEFAULT_HOLD, |s| s.hold_timer), next_unit(&mut f.rng));
                        // A hold decided in the combo window (its attack roll failed) also
                        // ends the run: it too waits for the swing to play out (#6083).
                        let rest = swing_rest(fighter.swing.as_ref());
                        fighter.strike_in = rest + held;
                        if recovering {
                            f.stats.recoveries += 1;
                            info!("npc combat: {me_name} recovers from its blows for {held:.2} s after its swing's last {rest:.2} s", me_name = tactics::who(g, me));
                        } else {
                            f.stats.holds += 1;
                        }
                        fighter.recover = false;
                        fighter.swing = None;
                        // The maneuver decision (§17.1): dodge or idle, unless the last one
                        // still runs.
                        if let (Some(s), true) = (style, clock >= fighter.maneuver_until && !fleeing) {
                            let walk = residents.as_deref().map_or(DEFAULT_WALK, |r| r.alert_speeds(me).walk) * g.awareness.pace_of(me);
                            let rolls = [(); 5].map(|_| next_unit(&mut f.maneuver_rng));
                            // The speed its Encumbered Speed Modifier reads: for the
                            // Ghost People the usual 110 when nothing slows them
                            // (`Game::dodge_speed`, #8449), for everyone else its
                            // walking speed as before (owner decision 2026-12-19).
                            let encumbered = g.dodge_speed(me, walk);
                            // How spent it is (§17.1).
                            let spent = g.fatigue_share(me);
                            let chance = fnv_game::combat_style::dodge_chance(s, spent, encumbered, under_attack);
                            match fnv_game::combat_style::maneuver(s, spent, encumbered, under_attack, !fighter.blows.is_empty(), rolls) {
                                fnv_game::combat_style::Maneuver::Dodge(dir, secs) => match dodge_point(feet, tfeet, dir, walk * secs, want.0) {
                                    Some(at) => {
                                        fighter.maneuver_until = clock + secs;
                                        fighter.dodge = Some(Post { at, kind: PostKind::Dodge, run: false });
                                        f.stats.dodges[dir as usize] += 1;
                                        info!("npc combat: {me_name} dodges {} from {target_name} ({secs:.2} s, {:.0} units; {chance:.0} %)", dir.name(), flat(at, feet), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                    }
                                    None => {
                                        fighter.maneuver_until = clock + stance::between(s.idle_timer, rolls[4]);
                                        f.stats.idles += 1;
                                    }
                                },
                                fnv_game::combat_style::Maneuver::Idle(secs) => {
                                    fighter.maneuver_until = clock + secs;
                                    f.stats.idles += 1;
                                }
                            }
                        }
                    }
                    if attack {
                        let speed = match &arm {
                            Arm::Melee(w) => {
                                let id = w.or(c.fists_id());
                                let rate = teammate_attack_rate(g, me, id);
                                if rate != 1.0 {
                                    info!("npc combat: {} {me} strikes at x{rate:.2} (the teammate perks)", g.data.name(me));
                                }
                                id.and_then(|w| c.forms.weapons.get(&w)).map_or(1.0, |w| w.attack_mult.max(0.25)) * rate
                            }
                            _ => 1.0,
                        };
                        fighter.strike_in = STRIKE_SECONDS / speed;
                        let dir = vec::normalize(vec::sub(tchest, eyes));
                        let (weapon, creature_damage) = match &arm {
                            Arm::Melee(w) => (*w, None),
                            Arm::Creature(d, _) => (None, Some(*d)),
                            Arm::Gun(_) => unreachable!(),
                        };
                        // A creature's power attack (module notes).
                        // With a crippled leg it does not leap: no forward power attack
                        // (crippled-limbs.md §4).
                        let lame = g.is_crippled(me, fnv_game::combat::LEFT_MOBILITY) || g.is_crippled(me, fnv_game::combat::RIGHT_MOBILITY);
                        // A blow on a combo is never a power attack (`in_combo_window`).
                        let combo = early.is_none() && in_combo_window(fighter.swing.as_ref());
                        let power = match (&arm, times.powers.get(&id)) {
                            (Arm::Creature(..), Some(have)) if !have.is_empty() && !combo => {
                                let (u, v) = (next_unit(&mut f.power_rng), next_unit(&mut f.power_rng));
                                // On the run: a lunge or nothing of the power attacks; a lunge
                                // alone was rolled already.
                                let (p, fallback) = match &early {
                                    Some((lunge, true)) => (lunge.first().copied(), false),
                                    Some((lunge, false)) => pick_power(style, opponent, lunge, g.fatigue_share(me), u, v),
                                    None => pick_power(style, opponent, &no_leaps(have, lame || !lunge_lands), g.fatigue_share(me), u, v),
                                };
                                if p.is_some_and(|p| p.0 == Power::Forward) && early.is_some() {
                                    f.stats.lunges += 1;
                                }
                                if let Some((p, _)) = p {
                                    *f.stats.powers.entry(p.group()).or_default() += 1;
                                    let chance = style.map(|s| creature_power_chance(s, opponent, g.fatigue_share(me))).filter(|_| !fallback).unwrap_or(FALLBACK_POWER_CHANCE);
                                    info!("npc combat: {me_name} power attack {} at {target_name} ({chance:.0} %, {})", p.group(), if fallback { "fallback: its combat style gives none" } else { "from its combat style" }, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                }
                                p
                            }
                            _ => None,
                        };
                        // A person's power attack (docs/spec-notes/combat-rules.md §10.1).
                        let people = match (&arm, times.people_powers.get(&id)) {
                            (Arm::Melee(w), Some((had, have))) if had == w && !combo => {
                                let rolls = [next_unit(&mut f.people_power_rng), next_unit(&mut f.people_power_rng)];
                                let moving = local_motion(fighter.velocity, heading(global));
                                let both_lame = g.is_crippled(me, fnv_game::combat::LEFT_MOBILITY) && g.is_crippled(me, fnv_game::combat::RIGHT_MOBILITY);
                                let pick = pick_people_power(style, opponent, g.fatigue_share(me), have, moving, both_lame, rolls);
                                if let Some(p) = pick.played {
                                    *f.stats.powers.entry(p.power.group()).or_default() += 1;
                                    info!("npc combat: {me_name} power attack {} at {target_name} ({:.0} %, {})", p.power.group(), pick.chance, pick.how, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                } else if let Some(want) = pick.unplayable {
                                    f.stats.powers_unplayable += 1;
                                    info!("npc combat: {me_name} would power attack {} at {target_name} ({}), but its rig has no clip for it: an ordinary blow", want.group(), pick.how, me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                                }
                                pick.played
                            }
                            _ => None,
                        };
                        // A power attack's clip plays out before the next decision (it
                        // is not cut by a combo) [design, as the player's].
                        if let Some(p) = people {
                            fighter.strike_in = fighter.strike_in.max(p.len);
                        }
                        let power = power.or(people.map(|p| (p.power, p.hit)));
                        // The blow lands at its clip's `Hit` key (the last clip's, as the
                        // next is chosen after this; a power attack's own) [design].
                        // Until its clip's own `Hit` key is known (above).
                        let delay = power.map(|p| p.1).or(times.hit.get(&id).copied()).unwrap_or(DEFAULT_HIT);
                        let anim = power.map(|p| p.0.group());
                        fighter.blows.push((delay, ActorStrike { attacker: me, target, weapon, creature_damage, point: tchest, dir, anim }));
                        // Going on a combo, or the first swing of one (module notes); a power attack
                        // plays its own clip and starts a new run [design].
                        let next = fighter.swing.filter(|s| power.is_none() && s.run < MAX_COMBO_BLOWS).and_then(|s| s.next());
                        let run = next.map_or(1, |_| fighter.swing.map_or(0, |s| s.run) + 1);
                        if let Some(n) = next {
                            f.stats.chained += 1;
                            info!("npc combat: {me_name} goes on its combo with {n:?} (blow {run})", me_name = tactics::who(g, me));
                        }
                        f.stats.longest_combo = f.stats.longest_combo.max(run);
                        times.swings.remove(&id);
                        let creature = matches!(arm, Arm::Creature(..));
                        fighter.swing = Some(NpcSwing { t: 0.0, clip: None, run, power: power.is_some(), speed, creature });
                        fighter.recover = true;
                        let since = fighter.last_blow_at.replace(clock).map(|at| clock - at);
                        if let Some(gap) = since {
                            (if next.is_some() { &mut f.stats.combo_gaps } else { &mut f.stats.run_gaps }).push(gap);
                        }
                        let swing = SwingPick { next, rolls: [next_unit(&mut f.swing_rng), next_unit(&mut f.swing_rng)], turn: None };
                        anims.write(PlayAttack { actor: id, weapon, melee: true, sights: false, kind: Move::Attack, power: power.map(|p| p.0), swing: power.is_none().then_some(swing) });
                        f.stats.strikes += 1;
                        f.stats.swing_distances.push(away);
                        info!("npc combat: {me_name} swings at {target_name} from {away:.0} units (feet to feet, {}){}",
                              gap.map_or_else(|| format!("reach {reach:.0}"), |x| format!("bodies' gap {x:.0}, reach {reach:.0}")),
                              since.map_or(String::new(), |t| format!("; {t:.2} s after its last blow")), me_name = tactics::who(g, me), target_name = tactics::who(g, target));
                        match fighter.run_up.blow(clock) {
                            Some(FirstBlow::OnTheRun) => info!("npc combat: {me_name} ran up to {target_name}: its first blow began on the run", me_name = tactics::who(g, me), target_name = tactics::who(g, target)),
                            Some(FirstBlow::InReach(waited, held)) => info!("npc combat: {me_name} ran up to {target_name}: its first blow came {waited:.2} s after it was within reach{}", if held { " (it decided to hold first)" } else { "" }, me_name = tactics::who(g, me), target_name = tactics::who(g, target)),
                            None => {}
                        }
                        fighter.blows_begun += 1;
                        g.attack_line(me, Some(target), people.is_some(), false);
                    }
                }
            }
        }
        if let Some(actor) = grenade_probe.actor() {
            let deadline = f.grenade_at.get(&actor.0).copied();
            let fighting = g.awareness.get(actor).is_some_and(|a| a.state == State::Combat);
            grenade_probe.finish_frame(g, clock, deadline, fighting);
        }
        // Actors no longer fighting: no engage distance, no fighter, no post.
        let gone: Vec<u32> = if indexed {
            present.clear();
            present.extend(still.iter().copied());
            f.fighters.keys().copied().filter(|id| !present.contains(id)).collect()
        } else {
            f.fighters.keys().copied().filter(|id| !still.contains(id)).collect()
        };
        for id in gone {
            f.fighters.remove(&id);
            f.own_strike.remove(&id);
            f.melee_first_shot.remove(&id);
            f.melee_first.remove(&id);
            g.awareness.engage.remove(&FormId(id));
            g.awareness.keep_off.remove(&FormId(id));
            g.awareness.aiming.remove(&FormId(id));
            g.awareness.pace.remove(&FormId(id));
            g.awareness.tactics.posts.remove(&FormId(id));
            g.awareness.crouching.remove(&FormId(id));
        }
        // Drop block-hit counters once an actor is no longer loaded in the scene.
        f.prune_block_hits(|id| rigs.contains_key(&id));
    });
    rt.game.end_faction_frame();
    // Who blocks now, for the blows dealt this frame (`nvf_play::combat`).
    combat.guarding = guarding;
}

/// The stance prefix of a melee arm (`1hm`, `2hm`; fists `h2h`), for whether it blocks.
fn melee_prefix(c: &Combat, arm: &Arm) -> &'static str {
    match arm {
        Arm::Melee(Some(w)) => c.forms.weapons.get(w).and_then(|ws| ws.anim_type.as_deref()).and_then(fnv_actor::weapon::AnimType::from_name).map_or("h2h", fnv_actor::weapon::AnimType::prefix),
        Arm::Melee(None) => "h2h",
        _ => "",
    }
}

/// What an actor fights with: the weapon drawn on it (a gun, unless its style keeps it to
/// melee), else a creature's own attack, else its fists.
fn arm_of(c: &Combat, g: &fnv_game::game::Game, weapon: Option<FormId>, me: FormId, scale: f32, melee_only: bool, skeleton: Option<&str>) -> Arm {
    // Held to melee, a gun is as nothing drawn: a creature has its own attack, people fists.
    let weapon = weapon.filter(|w| !(melee_only && c.forms.weapons.get(w).is_some_and(|ws| is_gun(c, ws, *w))));
    match weapon {
        Some(w) if c.forms.weapons.get(&w).is_some_and(|ws| is_gun(c, ws, w)) => Arm::Gun(w),
        Some(w) => Arm::Melee(Some(w)),
        None => match g.creature_attack(me) {
            Some((damage, reach)) => Arm::Creature(damage as f32, creature_reach(reach, skeleton, scale)),
            None => Arm::Melee(None),
        },
    }
}

fn describe(c: &Combat, arm: &Arm) -> String {
    let name = |w: &FormId| c.forms.weapons.get(w).and_then(|w| w.edid.clone()).unwrap_or_else(|| w.to_string());
    match arm {
        Arm::Gun(w) => format!("{} (gun)", name(w)),
        Arm::Melee(Some(w)) => format!("{} (melee)", name(w)),
        Arm::Melee(None) => "its fists".into(),
        Arm::Creature(d, r) => format!("its own attack ({d:.0} damage, reach {r:.0})"),
    }
}

/// Whether a fleeing actor is on its way and so not locked on its target: it turns to its
/// way and runs forward, its body drawn at its walker's heading (`residents`: no lock and
/// no aim, so no strafe and no backward clip). A fleeing actor in the original turned to its
/// path and ran forward [observed: in the original game, by the player, 2026-12-10]; locked
/// on the attacker it chased, a Freeside thug fleeing to cover ran backwards, facing his
/// pursuer [observed in NVForever 2026-12-10, `flees from 0x4E000EC3 to cover`]. Arrived at
/// a cover flee spot it waits facing the attacker, locked on it as before (combat-ai.md
/// §12.2, "At the flee spot") [design]; a spot reached away or by a door, or none (cornered),
/// keeps no lock, as before.
pub(crate) fn runs_off(flight: Option<fnv_game::combat_group::Flight>) -> bool {
    flight.is_some_and(|fl| fl.arrived.is_none() || !matches!(fl.spot, Some((_, fnv_game::combat_group::FleeBy::Cover))))
}

impl Fighters {
    /// Whom the person `reference` is locked on this frame, and where that target's feet
    /// are drawn, while it sees that target and does not run from it.
    pub fn lock_on(&self, reference: u32) -> Option<(u32, V3)> {
        self.locks.get(&reference).copied()
    }
}

fn report(mut exit: MessageReader<AppExit>, fighters: Res<Fighters>, stats: Option<Res<CombatStats>>) {
    if exit.read().next().is_none() {
        return;
    }
    let s = &fighters.stats;
    let (hits, damage, died) = stats.map_or((0, 0.0, false), |c| (c.player_hits, c.player_damage, c.player_died));
    info!(
        "npc combat summary: {} actors fought ({}); {} shots ({} from a muzzle, {} from the eyes; {} down the sights, {} from the hip, sights raised {} times), {} blows ({} went on a combo, the longest {}; {} missed: out of reach when they landed; {} melee decisions to hold), {} reloads ({} round by round); {} flee checks, {} fled ({} hid at their flee spot, {} ran on when seen there); the player was hit {hits} times for {damage:.1}{}; {} staggers held a fighter's attacks ({} blows cut short); {} frames a fighter waited to face its target; {} hid from a target out of reach ({} moved to a new spot, {} moved away with nowhere to hide, {} reached it again)",
        s.fighters.len(),
        s.fighters.values().cloned().collect::<Vec<_>>().join(", "),
        s.shots,
        s.from_muzzle,
        s.from_eyes,
        s.sights_shots,
        s.hip_shots,
        s.sights_raised,
        s.strikes,
        s.chained,
        s.longest_combo,
        s.missed,
        s.holds,
        s.reloads,
        s.round_reloads,
        s.flee_checks,
        s.flees,
        s.hides,
        s.hides_seen,
        if died { " and died" } else { "" },
        s.staggers,
        s.blows_cut,
        s.unfaced,
        s.reach_hides,
        s.reach_moves,
        s.reach_withdrawals,
        s.reach_again,
    );
    let spread = |v: &[f32]| {
        let mut v = v.to_vec();
        v.sort_by(f32::total_cmp);
        match v.len() {
            0 => "none".to_string(),
            n => format!("median {:.1}°, 90th {:.1}°, max {:.1}°, over 10° in {}", v[n / 2], v[n * 9 / 10], v[n - 1], v.iter().filter(|o| **o > 10.0).count()),
        }
    };
    info!("npc combat facing: {} shots, off their target {}; {} frames a person was locked on its target, its body off it {}", s.shot_offs.len(), spread(&s.shot_offs), s.seen_offs.len(), spread(&s.seen_offs));
    if s.idle_holds > 0 {
        info!("npc combat: {} idles flagged No attacking held a fighter's attacks", s.idle_holds);
    }
    let mut d = s.swing_distances.clone();
    d.sort_by(f32::total_cmp);
    if !d.is_empty() {
        info!(
            "npc melee spacing: {} blows began at {:.0} to {:.0} units from the target (median {:.0}, feet to feet); the closest a melee fighter came: {:.0}",
            d.len(),
            d[0],
            d[d.len() - 1],
            d[d.len() / 2],
            s.melee_closest.unwrap_or(0.0),
        );
    }
    let pace = |v: &[f32]| {
        let mut v = v.to_vec();
        v.sort_by(f32::total_cmp);
        match v.len() {
            0 => "none".to_string(),
            n => format!("median {:.2} s, least {:.2} s", v[n / 2], v[0]),
        }
    };
    if !s.run_gaps.is_empty() || !s.combo_gaps.is_empty() || s.recoveries > 0 {
        info!(
            "npc melee pace: {} blows began a new run ({}), {} went on a combo ({}); {} recoveries after a run of blows",
            s.run_gaps.len(),
            pace(&s.run_gaps),
            s.combo_gaps.len(),
            pace(&s.combo_gaps),
            s.recoveries,
        );
    }
    info!(
        "npc stance summary: crouched {} times ({} behind low cover), stood up {} times ({} for a close-combat enemy), {} shifts; {} blocks ({} in reaction), {} blows blocked by fighters, {} recoils; {} bounds to cover, {} charges in the open, {} guards",
        s.crouches,
        s.low_crouches,
        s.stands,
        s.stands_close,
        s.shifts,
        s.blocks,
        s.reactive_blocks,
        s.blocked,
        s.recoils,
        s.bounds,
        s.charges,
        s.guards,
    );
    info!(
        "npc gun reach summary: held fire {} times at a target beyond reach, {} times within a blast; left cover {} times to close in; the farthest shot {:.0} % of its gun's reach, {} shots beyond it",
        s.held_far,
        s.held_blast,
        s.left_cover_for_reach,
        s.farthest_share * 100.0,
        s.shots_beyond,
    );
    info!(
        "npc combat style summary: {} dodges ({} left, {} right, {} forward, {} back), {} idles; {} rushes; {} creature attacks begun on the run ({} lunges); {} pursuits stopped at the combat radius; {} targets outside the targeting field of view; {} explosive shots held for a comrade or a bystander; {} runs from grenades ({} with no way out, {} cut off to fight); {} grenades thrown, {} kept for a comrade or a bystander",
        s.dodges.iter().sum::<usize>(),
        s.dodges[0],
        s.dodges[1],
        s.dodges[2],
        s.dodges[3],
        s.idles,
        s.rushes,
        s.run_attacks,
        s.lunges,
        s.leashes,
        s.fov_waits,
        s.blast_holds,
        s.evades,
        s.evades_cornered,
        s.evades_enough,
        s.grenades,
        s.grenade_holds,
    );
    if !s.powers.is_empty() || s.powers_unplayable > 0 {
        info!(
            "npc power attacks summary: {}; {} chosen without a clip (ordinary blows)",
            s.powers.iter().map(|(g, n)| format!("{g} {n}")).collect::<Vec<_>>().join(", "),
            s.powers_unplayable
        );
    }
}

/// Where a fighter in cover stands, `what` it did there (reaches its cover, hid behind
/// it): the room its body has (`combat_tactics::room`), for the log; under the capsule's
/// radius it is inside something (docs/design/combat-ai.md §12.6.2).
fn log_room(phys: Option<&mut PhysState>, name: &str, what: &str, feet: [f32; 3], spot: [f32; 3]) {
    let Some(p) = phys else { return };
    let r = tactics::room(p, feet);
    info!(
        "npc combat: {name} in cover at ({:.0}, {:.0}, {:.0}) ({what}), {:.0} units from its cover spot: room {:.0} ({})",
        feet[0],
        feet[1],
        feet[2],
        (spot[0] - feet[0]).hypot(spot[1] - feet[1]),
        r.nearest,
        if r.nearest < tactics::BODY_RADIUS { "inside geometry" } else { "clear" }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_links_keep_table_order_after_a_change_of_arm_or_target() {
        let mut seats: Vec<_> = (0u32..40).map(|id| Seat { id, gun: !id.is_multiple_of(3), target: FormId(id % 5), opened: id.is_multiple_of(2) }).collect();
        let mut index = Targets::default();
        for turn in 0..3 {
            seats[turn].gun = !seats[turn].gun;
            seats[turn].target = FormId(4);
            index.rebuild(&seats);
            seats[7].opened = !seats[7].opened;
            assert!(index.guns.iter().rev().map(|&i| &seats[i]).eq(seats.iter().filter(|s| s.gun)));
            for target in (0..6).map(FormId) {
                assert!(index.aiming(&seats, target).eq(seats.iter().filter(|s| s.gun && s.target == target)));
            }
        }
    }

    /// A co-op puppet (another player's copy, an NPC's on a guest) holds a block once its pose
    /// says so: `attack_anims` plays its block idle from `Fighters::blocking`.
    #[test]
    fn a_puppet_pose_can_block() {
        let mut f = Fighters::default();
        assert!(!f.blocking(5));
        f.set_puppet(5, Some(PuppetPose { blocking: true, ..PuppetPose::default() }));
        assert!(f.blocking(5));
        f.set_puppet(5, Some(PuppetPose::default()));
        assert!(!f.blocking(5));
        f.set_puppet(5, Some(PuppetPose { blocking: true, ..PuppetPose::default() }));
        f.set_puppet(5, None);
        assert!(!f.blocking(5));
    }

    #[test]
    fn block_hits_are_pruned_only_when_actor_unloads() {
        let mut f = Fighters::default();
        f.block_hits.insert(10, 3);
        f.block_hits.insert(20, 7);
        // Actor 10 stays loaded (even after leaving combat); actor 20 unloaded.
        f.prune_block_hits(|id| id == 10);
        assert_eq!(f.block_hits(10), 3);
        assert_eq!(f.block_hits(20), 0);
        // Once actor 10 unloads, its counter is dropped too.
        f.prune_block_hits(|_| false);
        assert_eq!(f.block_hits(10), 0);
    }

    /// A fleeing actor on its way is never locked on its attacker, whatever its flee spot
    /// (a Freeside thug fleeing to cover ran backwards facing his pursuer, 2026-12-10); at a
    /// cover spot it is locked again, facing the attacker as it waits (combat-ai.md §12.2).
    #[test]
    fn an_opponent_staggering_counts_as_recoiling_until_its_reaction_ends() {
        // A reaction 0.8 s long from 10 s: it staggers at 10.5, no longer at 10.9 though
        // its `Flinch` stays on it.
        assert!(staggers(10.0, 0.8, 10.5));
        assert!(!staggers(10.0, 0.8, 10.9));
        // Recoil/Stagger Bonus: a blocked blow's recoil, or a stagger, or neither.
        assert!(recoils(0.0, true, 10.5));
        assert!(recoils(11.0, false, 10.5));
        assert!(!recoils(10.0, false, 10.5));
    }

    #[test]
    fn a_fleeing_actor_on_its_way_is_not_locked_on_its_attacker() {
        use fnv_game::combat_group::{FleeBy, Flight};
        let flight = |spot: Option<FleeBy>, arrived: Option<f64>| Flight { from: FormId(0x4E00_0EC3), from_at: [0.0; 3], since: 1.0, spot: spot.map(|by| ([0.0, -1700.0, 0.0], by)), arrived, forced: false, cornered: None };
        // Not fleeing: the lock is free to hold.
        assert!(!runs_off(None));
        // On its way, whatever it flees to (and before its way is planned): no lock.
        for spot in [None, Some(FleeBy::Cover), Some(FleeBy::Away), Some(FleeBy::Door { door: FormId(0x10) })] {
            assert!(runs_off(Some(flight(spot, None))), "on its way, {spot:?}");
        }
        // At a cover flee spot it waits facing the attacker.
        assert!(!runs_off(Some(flight(Some(FleeBy::Cover), Some(5.0)))));
        // Away, by a door, or cornered (no spot) it keeps no lock, as before.
        for spot in [None, Some(FleeBy::Away), Some(FleeBy::Door { door: FormId(0x10) })] {
            assert!(runs_off(Some(flight(spot, Some(5.0)))), "arrived, {spot:?}");
        }
    }

    fn ranged_cycle(ws: &WeaponStats) -> Cycle {
        Cycle::new(ws, Timing { interval: 0.1, fire_delay: 0.2, reload: 1.0, spin_up: 0.0, rounds: None, attach: None }, false, 2)
    }

    /// #2120: the shooter (`use_weapon`) acts on what `Game::active_weapon_use` gives and
    /// on a melee use's last blow still to land; each keeps the ordinary attacks off, and a
    /// script's use comes first as before. In a combat state a package's use keeps them off
    /// only while the shooter acts on it (`use_weapon::acts_on`, #2145 review).
    #[test]
    fn a_weapon_use_being_carried_out_keeps_the_ordinary_attacks_off() {
        use fnv_game::use_weapon::{Source, WeaponUse};
        let script = WeaponUse::of_script(None, None, FormId(0x7), 3, true, true, false, false, None);
        let package = WeaponUse { source: Source::Package(FormId(0x9)), volleys: Some(2), shots_per_volley: [1, 1], ..script.clone() };
        let there = WeaponUse { in_place: true, ..package.clone() };
        // No weapon use: the actor fights.
        assert!(!weapon_use_holds_fight(None, None, true, false, false));
        // A script's use, walking to its place or firing, its target standing or not.
        for (in_combat, standing) in [(false, false), (true, false), (true, true)] {
            assert!(weapon_use_holds_fight(Some(&script), Some(&script), in_combat, standing, false));
            assert!(weapon_use_holds_fight(Some(&script), None, in_combat, standing, false), "a script's use comes first whatever its state");
        }
        // A package's use held in combat (no Continue During Combat): no package fire, the
        // actor fights.
        assert!(!weapon_use_holds_fight(Some(&package), None, true, true, false));
        // Out of a combat state a package's use still to be carried out keeps the attacks
        // off, as before #2120, wherever it is and whatever its target.
        assert!(weapon_use_holds_fight(Some(&package), Some(&package), false, false, false));
        assert!(weapon_use_holds_fight(Some(&there), Some(&there), false, false, false));
        // Its package continues during combat: the attacks are off only while the shooter
        // acts on it, in place with a drawn or placed aim point [design, #2652].
        assert!(weapon_use_holds_fight(Some(&there), Some(&there), true, true, false));
        // Not yet at its stand (on its way, or never got there): the actor fights.
        assert!(!weapon_use_holds_fight(Some(&package), Some(&package), true, true, false), "on its way to its stand");
        // [design, #2652] At its stand without any drawn or placed aim point,
        // nothing for the shooter: ordinary attacks take over.
        assert!(!weapon_use_holds_fight(Some(&there), Some(&there), true, false, false), "no drawn or placed target position");
        // Spent (kept, done, until the package changes) or let go: the actor fights again,
        // but not while the last blow of a melee use is still to land.
        let spent = WeaponUse { done: true, ..there.clone() };
        assert!(weapon_use_holds_fight(Some(&spent), None, true, true, true), "the shooter still lands its last blow");
        assert!(!weapon_use_holds_fight(Some(&spent), None, true, true, false));
    }

    /// #2145 review: a Continue During Combat package's use in Combat whose target comes and
    /// goes among the drawn people hands the actor between the shooter and the fight frame
    /// after frame without its fight ever being dropped (`UseHold::Out`); a script's use
    /// drops it as before, and outside Combat nothing is kept.
    #[test]
    fn a_package_use_handed_back_and_forth_keeps_the_actors_fight() {
        use fnv_game::use_weapon::{Source, WeaponUse};
        let script = WeaponUse::of_script(None, None, FormId(0x7), 3, true, true, false, false, None);
        let there = WeaponUse { source: Source::Package(FormId(0x9)), in_place: true, volleys: None, ..script.clone() };
        let mut drops = 0;
        for frame in 0..40 {
            let standing = frame % 3 != 0;
            let hold = use_hold(Some(&there), Some(&there), State::Combat, standing, false);
            assert_eq!(hold, if standing { UseHold::Kept } else { UseHold::Taken }, "frame {frame}");
            drops += usize::from(hold == UseHold::Out);
        }
        assert_eq!(drops, 0);
        // A script's use holds the fight and drops its state, as before.
        assert_eq!(use_hold(Some(&script), Some(&script), State::Combat, true, false), UseHold::Out);
        // No use, or a held one (no flag: not active in combat): the actor fights.
        assert_eq!(use_hold(None, None, State::Combat, false, false), UseHold::Free);
        assert_eq!(use_hold(Some(&there), None, State::Combat, true, false), UseHold::Free);
        // Not in Combat: nothing kept, nothing taken.
        assert_eq!(use_hold(Some(&there), Some(&there), State::Alert, true, false), UseHold::Out);
        assert_eq!(use_hold(Some(&there), Some(&there), State::Alert, false, false), UseHold::Out);
        assert_eq!(use_hold(Some(&there), Some(&there), State::Normal, false, false), UseHold::Out);
        // A package's last melee blow landing (no longer active) holds the fight and drops
        // its state, as before #2120, with the flag or without.
        let spent = WeaponUse { done: true, ..there };
        assert_eq!(use_hold(Some(&spent), None, State::Combat, true, true), UseHold::Out);
    }

    /// #2145 review: a kept fighter's gun handed to the shooter (`settle_for_use`, from
    /// `hold_for_use`) is neither reloading (so not busy) nor about to fire: a reload or
    /// a committed wind-up under way is let go; a cooldown, or a gun at rest, stays.
    #[test]
    fn a_gun_handed_to_the_shooter_is_left_neither_reloading_nor_about_to_fire() {
        let gun = WeaponStats { clip_size: 2, ..Default::default() };
        let input = Input { trigger: false, dt: 0.2, carried: 20, ..Default::default() };
        let fired = |c: &mut Cycle| (0..10).any(|_| c.step(&Default::default(), input).iter().any(|e| matches!(e, Event::Fired { .. })));
        for phase in [GunPhase::Reloading { left: 0.5 }, GunPhase::ReloadOpen { left: 0.5, stop: false }, GunPhase::ReloadRound { left: 0.5, stop: false, taken: 1 }, GunPhase::ReloadClose { left: 0.5, taken: 1 }] {
            let mut cycle = ranged_cycle(&gun);
            (cycle.magazine, cycle.phase) = (0, phase);
            let mut attack = RangedAttack::Firearm { cycle, reload_timed: true };
            assert!(attack.reloading(), "{phase:?}");
            settle_for_use(Some(&mut attack));
            assert!(!attack.reloading(), "{phase:?}: not reloading, so not busy");
            let (cycle, _) = attack.firearm_mut().unwrap();
            assert_eq!(cycle.magazine, 0, "the magazine as it was");
            assert!(!fired(cycle), "{phase:?}: no shot without a pull");
        }
        for phase in [GunPhase::WindUp { left: 0.1 }, GunPhase::SpinUp { left: 0.1 }] {
            let mut cycle = ranged_cycle(&gun);
            cycle.phase = phase;
            if matches!(phase, GunPhase::WindUp { .. }) {
                // Left as it was, the wind-up fires with the trigger off.
                assert!(fired(&mut cycle.clone()), "the shot already in flight");
            }
            let mut attack = RangedAttack::Firearm { cycle, reload_timed: true };
            settle_for_use(Some(&mut attack));
            let (cycle, _) = attack.firearm_mut().unwrap();
            assert!(matches!(cycle.phase, GunPhase::Ready), "{phase:?}");
            assert!(!fired(cycle), "{phase:?}: no shot after the hand-over without a pull");
        }
        // A cooldown is no shot or reload under way: kept.
        let mut cycle = ranged_cycle(&gun);
        cycle.phase = GunPhase::Cooldown { left: 0.3 };
        let mut attack = RangedAttack::Firearm { cycle, reload_timed: true };
        settle_for_use(Some(&mut attack));
        assert!(matches!(attack.firearm_mut().unwrap().0.phase, GunPhase::Cooldown { .. }));
        // A held grenade or no ranged attack: nothing to settle.
        settle_for_use(Some(&mut RangedAttack::Grenade));
        settle_for_use(None);
    }

    #[test]
    fn held_grenade_execution_discards_even_a_committed_firearm_windup() {
        let gun = WeaponStats { clip_size: 2, ..Default::default() };
        let mut cycle = ranged_cycle(&gun);
        cycle.phase = GunPhase::WindUp { left: 0.1 };
        // Merely denying the trigger would still emit the shot already in flight.
        let mut control = cycle.clone();
        let input = Input { trigger: false, dt: 0.2, carried: 20, ..Default::default() };
        assert!(control.step(&Default::default(), input).iter().any(|e| matches!(e, Event::Fired { .. })));
        let grenade = WeaponStats { anim_type: Some(crate::npc_grenades::GRENADE_ANIM.into()), ..Default::default() };
        let mut execution = RangedAttack::for_weapon(&grenade, Some(RangedAttack::Firearm { cycle, reload_timed: true }), || panic!("a grenade must not construct a gun cycle"));
        for _ in 0..100 {
            let events = execution.firearm_mut().map(|(c, _)| c.step(&Default::default(), input)).unwrap_or_default();
            assert!(events.is_empty(), "no wind-up, refire or reload can survive grenade dispatch");
            assert!(!execution.reloading());
        }
    }

    #[test]
    fn held_grenade_execution_has_no_firearm_for_initial_or_refire_updates() {
        let grenade = WeaponStats { anim_type: Some(crate::npc_grenades::GRENADE_ANIM.into()), automatic: true, clip_size: 2, ..Default::default() };
        let mut execution = RangedAttack::for_weapon(&grenade, None, || panic!("no gun cycle for a held grenade"));
        for trigger in [false, true, true, false, true] {
            let events = execution.firearm_mut().map(|(c, _)| c.step(&Default::default(), Input { trigger, reload: true, dt: 30.0, carried: 100 })).unwrap_or_default();
            assert!(events.is_empty());
        }
        // Returning to a firearm starts a real gun cycle, with no stale grenade state.
        let gun = WeaponStats { clip_size: 2, ..Default::default() };
        execution = RangedAttack::for_weapon(&gun, Some(execution), || ranged_cycle(&gun));
        let (cycle, _) = execution.firearm_mut().unwrap();
        assert!(cycle.step(&Default::default(), Input { trigger: true, dt: 0.3, carried: 20, ..Default::default() }).iter().any(|e| matches!(e, Event::Fired { .. })));
    }

    #[test]
    fn firearm_execution_retains_its_cycle_on_target_changes_and_other_throw_types_are_unchanged() {
        let gun = WeaponStats { clip_size: 2, ..Default::default() };
        let mut cycle = ranged_cycle(&gun);
        cycle.magazine = 1;
        cycle.phase = GunPhase::Reloading { left: 0.5 };
        let mut execution = RangedAttack::for_weapon(&gun, Some(RangedAttack::Firearm { cycle, reload_timed: true }), || panic!("same firearm keeps its cycle"));
        assert!(execution.reloading());
        let (cycle, timed) = execution.firearm_mut().unwrap();
        assert_eq!(cycle.magazine, 1);
        assert!(*timed);
        assert!(cycle.step(&Default::default(), Input { dt: 1.0, carried: 20, ..Default::default() }).iter().any(|e| matches!(e, Event::Reloaded { .. })));
        // #1498 deliberately does not redefine mines, other throws or launchers.
        for name in ["Land Mine (1 Hand)", "Mine Drop (1 Hand)", "Thrown (1 Hand)", "Launcher (2 Hand)"] {
            let ws = WeaponStats { anim_type: Some(name.into()), clip_size: 2, ..Default::default() };
            assert!(RangedAttack::for_weapon(&ws, None, || ranged_cycle(&ws)).firearm_mut().is_some());
        }
    }

    #[test]
    fn a_dropped_post_ends_the_guard_or_the_bound_it_was_for() {
        let guarding = Guarding { friend: 1, since: 0.0, patience: 1.0, turn: 0.0, at: [0.0; 3] };
        let bound = Bound { at: [0.0; 3], arrived: None, pause: 0.0 };
        let mut ap = Approach { posted: Some(PostKind::Guard), guard: Some(guarding), bound: Some(bound), ..Default::default() };
        ap.post_dropped();
        assert!(ap.guard.is_none() && ap.guarded && ap.bound.is_some());
        let mut ap = Approach { posted: Some(PostKind::Advance), guard: Some(guarding), bound: Some(bound), ..Default::default() };
        ap.post_dropped();
        assert!(ap.bound.is_none() && ap.bound_in == stance::BOUND_RETRY && ap.guard.is_some() && !ap.guarded);
        // It was given none: nothing ends.
        let mut ap = Approach { guard: Some(guarding), bound: Some(bound), ..Default::default() };
        ap.post_dropped();
        assert!(ap.guard.is_some() && ap.bound.is_some() && !ap.guarded && ap.bound_in == 0.0);
    }

    #[test]
    fn embedded_weapon_node_by_name() {
        // The sentry bot's skeleton names its gun node so (meshes\creatures\sentrybot).
        let names = vec![Some("Bip01".to_string()), None, Some("ProjectileNode_RGatling".to_string())];
        assert_eq!(embedded_node_index(&names, "ProjectileNode_RGatling"), Some(2));
        assert_eq!(embedded_node_index(&names, "projectilenode_rgatling"), Some(2));
        assert_eq!(embedded_node_index(&names, "ProjectileNode_HeadLaser"), None);
    }

    /// #7143: a grenade launcher's round and a thrown one lob; a missile that sinks slower than
    /// the world's gravity, or not at all, a bullet, a beam and a flame do not. Made-up factors.
    #[test]
    fn a_round_that_falls_as_fast_as_the_world_does_is_lobbed() {
        let round = |kind: &str, gravity: f32, flags: &[&str]| fnv_combat::data::ProjectileStats { kind: Some(kind.into()), gravity, flags: flags.iter().map(|f| f.to_string()).collect(), ..Default::default() };
        for (gravity, lobs) in [(0.0, false), (0.4, false), (0.9, false), (1.0, true), (1.6, true)] {
            assert_eq!(lobbed(&round("Missile", gravity, &[])), lobs, "a missile of {gravity}");
        }
        for gravity in [0.0, 0.4, 1.6] {
            assert!(lobbed(&round("Lobber", gravity, &[])), "a lobber of {gravity}");
        }
        assert!(!lobbed(&round("Missile", 1.6, &["Hitscan"])));
        assert!(!lobbed(&round("Beam", 1.6, &[])));
        assert!(!lobbed(&round("Flame", 1.6, &[])));
    }

    /// #7143: made-up guns; the rule itself is tested in `fnv_combat::body_weapon`.
    #[test]
    fn an_embedded_gun_is_chosen_by_distance() {
        let gun = |min_range: f32, max_range: f32, dps: f32| body_weapon::Arm { melee: false, min_range, max_range, strike: 0.0, blast: 0.0, dps, lobs: false, usable: true };
        let (launcher, short) = (FormId(1), FormId(2));
        let guns = vec![(launcher, gun(950.0, 2000.0, 20.0)), (short, gun(0.0, 1000.0, 100.0))];
        // The first equipped or carried no longer wins at every distance.
        assert_eq!(embedded_choice(guns.clone(), 200.0, None), Some(short));
        assert_eq!(embedded_choice(guns.clone(), 1300.0, None), Some(launcher));
        // The gun in use is kept at the edge of its band.
        assert_eq!(embedded_choice(guns.clone(), 1100.0, Some(short)), Some(short));
        assert_eq!(embedded_choice(guns.clone(), 900.0, Some(launcher)), Some(launcher));
        // Equal guns: the first; one gun: that one at any distance, as before.
        assert_eq!(embedded_choice(vec![(launcher, gun(0.0, 1000.0, 5.0)), (short, gun(0.0, 1000.0, 5.0))], 300.0, None), Some(launcher));
        for d in [10.0, 1300.0, 9000.0] {
            assert_eq!(embedded_choice(guns[..1].to_vec(), d, None), Some(launcher), "at {d}");
        }
        assert_eq!(embedded_choice(Vec::new(), 300.0, None), None);
    }

    #[test]
    fn melee_keeps_its_reach_from_the_target() {
        // Two people (radii 22 + 22), fCombatDistance 107: the original's troopers began
        // their swings about 45 + 107 x Reach away (o14_reach): knife (0.5) 95,
        // sledgehammer (0.75) 120, super sledge (1.0) 150, bumper sword (1.2) 175, lead
        // pipe (1.25) 180.
        for (reach, original) in [(0.5, 95.0), (0.75, 120.0), (1.0, 150.0), (1.2, 175.0), (1.25, 180.0)] {
            let (stop, strike) = melee_spacing(44.0, 44.0, 107.0 * reach);
            // A torso leaning forward (its block 20 units ahead) changes nothing.
            assert_eq!(melee_spacing(24.0, 44.0, 107.0 * reach), (stop, strike));
            assert!(stop < strike && (strike - original).abs() <= 5.0, "{reach} {strike} {original}");
        }
        // A short reach still keeps the bodies' gaps.
        assert_eq!(melee_spacing(44.0, 44.0, 0.0), (44.0 + MELEE_STOP_GAP, 44.0 + MELEE_HIT_GAP));
        // A long target's body ahead of its centre keeps the gaps from it.
        assert_eq!(melee_spacing(150.0, 44.0, 53.5), (150.0 + MELEE_STOP_GAP, 150.0 + MELEE_HIT_GAP));
    }

    #[test]
    fn combat_uses_ordinary_walking_blocks_only_in_widened_pairs() {
        use nvf_play::phys::{NpcBody, PhysState};
        let mut phys = PhysState::default();
        let id = 123;
        let feet = [10.0, 20.0, 30.0];
        let ch = phys.world.add_character(id, fnv_phys::CharacterParams::default(), feet);
        let standing_height = ch.params.height;
        phys.npcs.insert(id, NpcBody { ch, prev_feet: feet, velocity: [0.0; 2], script_vel: Default::default(), jump: false, sink: 0.0, lift: Default::default(), standing_height, sneak_crouch: false });
        assert!(CombatBodies::new(Some(&phys), None).body(id, 456).is_none());
        phys.actor_block_radii.insert(id, 10.0);
        assert!(CombatBodies::new(Some(&phys), None).body(id, 456).is_none());
        phys.actor_block_radii.insert(id, 70.0);
        let body = CombatBodies::new(Some(&phys), None).body(id, 456).unwrap();
        assert_eq!((body.a, body.b, body.radius), ([10.0, 20.0], [10.0, 20.0], 70.0));
        assert_eq!(phys.npcs[&id].ch.params.radius, 22.0);
        phys.npcs.clear();
        assert!(CombatBodies::new(Some(&phys), None).body(id, 456).is_none());
    }

    /// #3256: a drawn block that is not where its actor stands gives no gap (it read
    /// 1,161 units for a gecko 51 units from the player); one at the actor's feet does.
    #[test]
    fn a_block_left_behind_gives_no_gap() {
        use nvf_play::phys::PhysState;
        let mut phys = PhysState::default();
        let player_feet = [0.0, 0.0, 0.0];
        phys.player = Some(phys.world.add_character(FormId::PLAYER_REF.0, fnv_phys::CharacterParams::default(), player_feet));
        let player_radius = phys.player.as_ref().unwrap().params.radius;
        let me = 0xFF00_0000;
        // Its block where it stood 1,100 units back; its feet now 51 units from the player.
        let mut blocks = ActorBlocks { list: vec![Block::character(me, [1151.0, 0.0, 0.0], 30.0, 60.0, false)], ..Default::default() };
        let feet = [51.0, 0.0, 0.0];
        let bodies = CombatBodies::new(Some(&phys), Some(&blocks));
        assert_eq!(bodies.gap(me, FormId::PLAYER_REF.0, player_feet), Some(1151.0 - 30.0 - player_radius), "the old measure");
        assert_eq!(bodies.gap_at(me, FormId::PLAYER_REF.0, feet, player_feet), None);
        // The block where the actor is (a body that reaches a little ahead of its feet).
        blocks.list = vec![Block::character(me, [45.0, 0.0, 0.0], 30.0, 60.0, false)];
        let bodies = CombatBodies::new(Some(&phys), Some(&blocks));
        assert_eq!(bodies.gap_at(me, FormId::PLAYER_REF.0, feet, player_feet), Some(45.0 - 30.0 - player_radius));
        // Just within and just beyond the limit, from the block's edge.
        blocks.list = vec![Block::character(me, [51.0 + 30.0 + STALE_BLOCK - 1.0, 0.0, 0.0], 30.0, 60.0, false)];
        assert!(CombatBodies::new(Some(&phys), Some(&blocks)).gap_at(me, FormId::PLAYER_REF.0, feet, player_feet).is_some());
        blocks.list = vec![Block::character(me, [51.0 + 30.0 + STALE_BLOCK + 1.0, 0.0, 0.0], 30.0, 60.0, false)];
        assert!(CombatBodies::new(Some(&phys), Some(&blocks)).gap_at(me, FormId::PLAYER_REF.0, feet, player_feet).is_none());
    }

    #[test]
    fn walking_humanoid_can_strike_a_widened_creature_before_and_after_it_stops() {
        use nvf_play::phys::{NpcBody, PhysState};
        // Synthetic walking pair and knife-like weapon [design, #2535]. BBX width,
        // RNAM and scales supplied in #2535 [observed: FalloutNV.esm and Fallout -
        // Meshes.bsa, fnvtool esm decode / nif decode, main session 2026-11-15].
        let (person, creature) = (123, 456);
        let weapon = WeaponStats { reach: 0.5, ..Default::default() };
        let rules = fnv_combat::tuning::Rules { combat_distance: 107.0, ..fnv_combat::tuning::Rules::defaults() };
        let knife_reach = fnv_combat::damage::melee_reach(&rules, &weapon, 1.0);
        assert_eq!(knife_reach, 53.5);
        for scale in [0.6, 1.0] {
            let mut phys = PhysState::default();
            let width = 70.56 * scale;
            let combined = 22.0 + width;
            let creature_reach = creature_reach(Some(64.0), Some(r"Creatures\Radscorpion\Skeleton.nif"), scale);
            for (id, feet) in [(person, [0.0; 3]), (creature, [combined + 0.01, 0.0, 0.0])] {
                let ch = phys.world.add_character(id, fnv_phys::CharacterParams::default(), feet);
                let standing_height = ch.params.height;
                phys.npcs.insert(id, NpcBody { ch, prev_feet: feet, velocity: [25.0, 0.0], script_vel: Default::default(), jump: false, sink: 0.0, lift: Default::default(), standing_height, sneak_crouch: false });
            }
            phys.actor_block_radii.insert(creature, width);
            let height = phys.npcs[&creature].ch.params.height;
            phys.actor_heights.insert(creature, height);
            let mut blocks = ActorBlocks::default();
            // Walkers are absent from the drawn list; stopped creatures retain a
            // BBX circle there [design: blocking.rs, hitvol::sync_volumes, #2535].
            for standing in [false, true, false] {
                if standing {
                    phys.remove_npc(creature);
                    assert!(!phys.npcs.contains_key(&creature));
                } else if !phys.npcs.contains_key(&creature) {
                    let feet = [combined + 0.01, 0.0, 0.0];
                    let ch = phys.world.add_character(creature, fnv_phys::CharacterParams::default(), feet);
                    let standing_height = ch.params.height;
                    phys.npcs.insert(creature, NpcBody { ch, prev_feet: feet, velocity: [25.0, 0.0], script_vel: Default::default(), jump: false, sink: 0.0, lift: Default::default(), standing_height, sneak_crouch: false });
                    blocks.list.clear();
                }
                for offset in [0.0, 15.0] {
                    for (distance, knife_near) in [(combined + 0.01, true), (combined + knife_reach - 0.01, true), (combined + knife_reach + 0.01, false)] {
                        let person_feet = [offset, 0.0, 0.0];
                        let creature_feet = [offset + distance, 0.0, 0.0];
                        phys.npcs.get_mut(&person).unwrap().ch.feet = person_feet;
                        if standing {
                            blocks.list = vec![Block::character(creature, creature_feet, width, height, false)];
                        } else {
                            phys.npcs.get_mut(&creature).unwrap().ch.feet = creature_feet;
                        }
                        let bodies = CombatBodies::new(Some(&phys), Some(&blocks));
                        for (me, target, feet, tfeet, arm, reach, near) in [
                            (person, creature, person_feet, creature_feet, Arm::Melee(None), knife_reach, knife_near),
                            (creature, person, creature_feet, person_feet, Arm::Creature(1.0, creature_reach), creature_reach, distance <= creature_reach.max(combined + MELEE_HIT_GAP)),
                        ] {
                            let away = flat(feet, tfeet);
                            let gap = bodies.gap(me, target, tfeet);
                            let radii = bodies.radii(me, target);
                            assert!((radii.unwrap() - combined).abs() < 1e-4, "standing={standing}");
                            assert!((gap.unwrap() - (away - combined)).abs() < 1e-4);
                            assert_eq!(in_melee_reach(&arm, away, gap, radii, reach), near, "standing={standing}");
                        }
                    }
                }
                // Missing or smaller BBX must not enable the ordinary walker
                // fallback, even with a drawn target [design, #2535].
                for bbx in [None, Some(10.0)] {
                    phys.actor_block_radii.clear();
                    phys.actor_block_radii.extend(bbx.map(|r| (creature, r)));
                    let bodies = CombatBodies::new(Some(&phys), Some(&blocks));
                    assert!(bodies.radii(person, creature).is_none());
                    assert!(bodies.radii(creature, person).is_none());
                }
                phys.actor_block_radii.insert(creature, width);
                if standing {
                    // Eligibility alone must never invent a missing target block
                    // [design: CombatBodies::pair].
                    blocks.list.clear();
                    assert!(CombatBodies::new(Some(&phys), Some(&blocks)).radii(person, creature).is_none());
                }
            }
            // No widened participant: keep ordinary pairs' existing lookup
            // [design, #2535].
            phys.actor_block_radii.clear();
            let bodies = CombatBodies::new(Some(&phys), Some(&blocks));
            assert!(bodies.radii(person, creature).is_none());
            assert!(bodies.gap(person, creature, phys.npcs[&creature].ch.feet).is_none());
        }
    }

    #[test]
    fn radscorpion_reach_stays_beyond_bbx_and_player_blocks() {
        // Record and skeleton facts supplied in #2535 [observed: FalloutNV.esm and
        // Fallout - Meshes.bsa, fnvtool esm decode / nif decode, 2026-11-15].
        for scale in [0.6, 1.0] {
            let bodies = nvf_play::blocking::walking_radius(22.0, Some(70.56 * scale)) + 22.0;
            let reach = creature_reach(Some(64.0), Some(r"Creatures\Radscorpion\Skeleton.nif"), scale);
            let (stop, strike) = creature_spacing(Some(bodies), reach);
            assert!((strike - 188.0 * scale).abs() < 1e-4);
            assert!(stop > bodies && strike > stop);
        }
    }

    #[test]
    fn creatures_keep_their_reach_and_body_from_the_target() {
        // The original's median swing starts (o14_reach, o12_reach, melee_spacing), by
        // skeleton, RNAM and scale.
        let rows = [
            ("creatures/nvgecko/skeleton.nif", 35.0, 0.8, 81.0),
            ("creatures/nvcazadores/skeleton.nif", 100.0, 0.5, 80.0),
            ("creatures/nightstalker/skeleton.nif", 48.0, 0.75, 102.0),
            (r"Creatures\Radscorpion\Skeleton.nif", 64.0, 0.6, 113.0),
            ("creatures/ghoul/skeleton.nif", 96.0, 1.0, 137.5),
            ("creatures/nvbighorner/skeleton.nif", 50.0, 1.7, 232.0),
            ("creatures/dog/skeleton.nif", 48.0, 1.2, 133.0),
            ("creatures/dog/skeleton.nif", 48.0, 1.0, 109.0),
            // No row of its own: the giant mantis (100, 1.0) 163.
            ("creatures/nvmantis/skeleton.nif", 100.0, 1.0, 163.0),
        ];
        for (skel, rnam, scale, original) in rows {
            let (stop, strike) = creature_spacing(None, creature_reach(Some(rnam), Some(skel), scale));
            assert!(stop < strike && (strike - original).abs() < 0.05 * original, "{skel} {strike} {original}");
        }
        // The rows of 2026-12-28, with a made-up Attack Reach and scale.
        for (folder, body) in [("deathclaw", 92.0), ("molerat", 86.0), ("nvgiantrat", 55.0)] {
            assert_eq!(creature_reach(Some(80.0), Some(&format!("creatures/{folder}/skeleton.nif")), 1.5), (80.0 + body) * 1.5, "{folder}");
        }
        assert_eq!(creature_reach(None, Some("creatures/dog/skeleton.nif"), 2.0), CREATURE_REACH * 2.0);
        assert_eq!(creature_body_reach(None), CREATURE_BODY_REACH);
        // Big bodies still keep their gaps.
        assert_eq!(creature_spacing(Some(150.0), 100.0), (150.0 + MELEE_STOP_GAP, 150.0 + MELEE_HIT_GAP));
    }

    #[test]
    fn a_creatures_power_attack() {
        let both = [(Power::Normal, 0.4), (Power::Forward, 0.6)];
        // No style: the fallback chance, then evenly.
        assert_eq!(pick_power(None, Opponent::default(), &both, 0.0, 0.1, 0.2), (Some((Power::Normal, 0.4)), true));
        assert_eq!(pick_power(None, Opponent::default(), &both, 0.0, 0.1, 0.7), (Some((Power::Forward, 0.6)), true));
        assert_eq!(pick_power(None, Opponent::default(), &both, 0.0, FALLBACK_POWER_CHANCE / 100.0, 0.7).0, None);
        assert_eq!(pick_power(None, Opponent::default(), &[], 0.0, 0.0, 0.0).0, None);
        // The style's chance and shares.
        let s = fnv_game::data::CombatStyleDef { power_attack_chance: 50.0, power_attack_dirs: [0.0, 100.0, 0.0, 0.0, 0.0], ..Default::default() };
        assert_eq!(pick_power(Some(&s), Opponent::default(), &both, 0.0, 0.45, 0.1), (Some((Power::Forward, 0.6)), false));
        assert_eq!(pick_power(Some(&s), Opponent::default(), &both, 0.0, 0.55, 0.1).0, None);
        assert_eq!(pick_power(Some(&s), Opponent::default(), &both[..1], 0.0, 0.1, 0.9).0, Some((Power::Normal, 0.4)));
        // #7371: a style's 0 % is never, not the fallback (fire ants, Protectrons, turrets),
        // even with a fatigue modifier and bonuses (made-up values; §17.3 [hypothesis]).
        let never = fnv_game::data::CombatStyleDef { power_attack_chance: 0.0, ..Default::default() };
        assert_eq!(pick_power(Some(&never), Opponent::default(), &both, 0.0, 0.0, 0.1), (None, false));
        let recoiling = Opponent { recoiling: true, ..Opponent::default() };
        let out = Opponent { unconscious: true, ..Opponent::default() };
        let modded = fnv_game::data::CombatStyleDef { power_attack_chance: 0.0, power_attack_fatigue_mod: (7.0, -12.0), recoil_stagger_power_bonus: 40.0, unconscious_power_bonus: 60.0, ..Default::default() };
        for opp in [Opponent::default(), recoiling, out] {
            assert_eq!(pick_power(Some(&modded), opp, &both, 0.0, 0.0, 0.1), (None, false), "{opp:?}");
        }
        // A style above 0 takes the opponent's bonuses as people do.
        let bonus = fnv_game::data::CombatStyleDef { power_attack_chance: 1.0, recoil_stagger_power_bonus: 40.0, unconscious_power_bonus: 60.0, ..Default::default() };
        assert_eq!(pick_power(Some(&bonus), Opponent::default(), &both, 0.0, 0.1, 0.1).0, None);
        assert!(pick_power(Some(&bonus), recoiling, &both, 0.0, 0.35, 0.1).0.is_some());
        assert_eq!(pick_power(Some(&bonus), recoiling, &both, 0.0, 0.45, 0.1).0, None);
        assert!(pick_power(Some(&bonus), out, &both, 0.0, 0.55, 0.1).0.is_some());
    }

    /// The `_male` 1hm power clips' lengths [observed: combat-rules.md §10.1]; hit times
    /// made up for the test.
    fn one_hand_powers() -> Vec<PowerClip> {
        [(Power::Normal, 1.20), (Power::Forward, 1.60), (Power::Back, 1.27), (Power::Left, 1.37), (Power::Right, 1.23)].into_iter().map(|(power, len)| PowerClip { power, hit: 0.5, len }).collect()
    }

    #[test]
    fn a_persons_power_attack_by_its_styles_chance() {
        // DefaultCombatstyle: 25 %, +5 recoiling, 20 each way, by chance [observed].
        let s = fnv_game::data::CombatStyleDef { power_attack_chance: 25.0, recoil_stagger_power_bonus: 5.0, power_attack_dirs: [20.0; 5], power_by_chance: true, ..Default::default() };
        let have = one_hand_powers();
        let calm = Opponent::default();
        let pick = |opp, rolls| pick_people_power(Some(&s), opp, 0.0, &have, (0.0, 0.0), false, rolls);
        assert_eq!(pick(calm, [0.24, 0.1]).played.map(|p| p.power), Some(Power::Normal));
        assert_eq!(pick(calm, [0.24, 0.5]).played.map(|p| p.power), Some(Power::Back));
        assert_eq!(pick(calm, [0.24, 0.95]).played.map(|p| p.power), Some(Power::Right));
        assert_eq!(pick(calm, [0.24, 0.1]).how, "by chance");
        // 27 is past 25 but within 25 + 5 while the opponent recoils.
        assert_eq!(pick(calm, [0.27, 0.1]).played, None);
        assert_eq!(pick(Opponent { recoiling: true, ..calm }, [0.27, 0.1]).played.map(|p| p.power), Some(Power::Normal));
        // A direction without a clip: an ordinary blow, said so.
        let some: Vec<PowerClip> = have.iter().copied().filter(|p| p.power != Power::Back).collect();
        let p = pick_people_power(Some(&s), calm, 0.0, &some, (0.0, 0.0), false, [0.1, 0.5]);
        assert_eq!((p.played, p.unplayable), (None, Some(Power::Back)));
        // No clips at all (a gun's stance): nothing.
        assert_eq!(pick_people_power(Some(&s), calm, 0.0, &[], (0.0, 0.0), false, [0.0, 0.0]), PeoplePick { played: None, unplayable: None, chance: 25.0, how: "by chance" });
        // Both legs crippled: the standing one whatever the shares say.
        assert_eq!(pick_people_power(Some(&s), calm, 0.0, &have, (0.0, 0.0), true, [0.1, 0.95]).played.map(|p| p.power), Some(Power::Normal));
        // Its clip's timing goes with it.
        assert_eq!(pick(calm, [0.0, 0.3]).played, Some(PowerClip { power: Power::Forward, hit: 0.5, len: 1.60 }));
        // A style of 0 %: never.
        let never = fnv_game::data::CombatStyleDef { power_attack_chance: 0.0, ..s.clone() };
        assert_eq!(pick_people_power(Some(&never), calm, 0.0, &have, (0.0, 0.0), false, [0.0, 0.0]).played, None);
        // No style: the fallback chance, even shares.
        assert_eq!(pick_people_power(None, calm, 0.0, &have, (0.0, 0.0), false, [0.2, 0.5]).played.map(|p| p.power), Some(Power::Back));
        assert_eq!(pick_people_power(None, calm, 0.0, &have, (0.0, 0.0), false, [FALLBACK_POWER_CHANCE / 100.0, 0.5]).played, None);
    }

    #[test]
    fn a_persons_power_attack_by_how_it_moves() {
        // Legate Lanius's style: 45 %, by movement [observed].
        let s = fnv_game::data::CombatStyleDef { power_attack_chance: 45.0, power_attack_dirs: [10.0, 60.0, 10.0, 10.0, 10.0], power_by_chance: false, ..Default::default() };
        let have = one_hand_powers();
        let facing_north = [0.0, 1.0];
        let by = |velocity| pick_people_power(Some(&s), Opponent::default(), 0.0, &have, local_motion(velocity, facing_north), false, [0.1, 0.0]).played.map(|p| p.power);
        assert_eq!(by([0.0, 0.0]), Some(Power::Normal));
        assert_eq!(by([0.0, 10.0]), Some(Power::Normal), "slower than the threshold stands");
        assert_eq!(by([0.0, 200.0]), Some(Power::Forward));
        assert_eq!(by([0.0, -150.0]), Some(Power::Back));
        assert_eq!(by([150.0, 20.0]), Some(Power::Right), "east of a north-facing actor is its right");
        assert_eq!(by([-150.0, 0.0]), Some(Power::Left));
        // Forward wins a tie.
        assert_eq!(by([100.0, 100.0]), Some(Power::Forward));
        assert_eq!(pick_people_power(Some(&s), Opponent::default(), 0.0, &have, (0.0, 0.0), false, [0.1, 0.0]).how, "by movement");
        // Facing east, moving north is moving left.
        assert_eq!(local_motion([0.0, 100.0], [1.0, 0.0]), (0.0, -1.0));
    }

    #[test]
    fn a_crippled_leg_stops_the_leap() {
        let both = [(Power::Normal, 0.4), (Power::Forward, 0.6)];
        assert_eq!(no_leaps(&both, false), both.to_vec());
        assert_eq!(no_leaps(&both, true), vec![(Power::Normal, 0.4)]);
        // A creature whose only power attack is the leap makes a plain blow.
        assert_eq!(pick_power(None, Opponent::default(), &no_leaps(&both[1..], true), 0.0, 0.0, 0.0).0, None);
    }

    #[test]
    fn melee_cadence_waits_for_late_keys_and_keyless_ends() {
        use crate::attack_anims::SwingClip;
        use fnv_combat::melee::NextAttack;
        // Synthetic ordinary, power and keyless clips [design, #2535], published at their
        // own speed as `attack_anims` publishes them; the swing carries the attack speed
        // (1 for a creature in `fight`; other speeds exercise the clip's clock).
        for (key, len, earliest) in [(Some(1.3), 1.5, 1.3), (Some(1.55), 1.7, 1.55), (None, 1.3, 1.3), (None, 0.8, STRIKE_SECONDS), (Some(0.6), 1.5, 0.6)] {
            for speed in [0.5, 1.0, 2.0] {
                let clip = SwingClip { hit: 0.4, chain: key.map(|at| (at, NextAttack::Left)), len };
                // Clip timing can arrive after a frame or several [design].
                for elapsed in [0.02, 0.15, 0.35] {
                    let base_left = (STRIKE_SECONDS / speed - elapsed).max(0.0);
                    // A creature waits for the clip's key or end.
                    let sw = NpcSwing { t: elapsed, clip: Some(clip), run: 1, power: false, speed, creature: true };
                    let left = sw.ready_in(base_left);
                    assert!((left - (earliest / speed - elapsed).max(0.0)).abs() < 1e-5, "{key:?}, {len}, x{speed}, t={elapsed}: {left}");
                    // A person keeps the base, brought forward only by an earlier key at
                    // the clip's own time (#2971).
                    let person = NpcSwing { creature: false, ..sw };
                    let main = key.map_or(base_left, |at| base_left.min((at - elapsed).max(0.0)));
                    assert_eq!(person.ready_in(base_left), main, "person {key:?}, {len}, x{speed}, t={elapsed}");
                }
            }
        }
        assert_eq!(NpcSwing::default().ready_in(0.7), 0.7);
        let ended = NpcSwing { t: 2.0, clip: Some(SwingClip { hit: 0.4, chain: None, len: 1.5 }), run: 1, power: true, speed: 1.0, creature: true };
        assert_eq!(ended.ready_in(0.0), 0.0);
    }

    /// #2535 review: a creature striking at x2 is not held to its clip's unscaled `a:` key:
    /// the key and the clip's end are divided by the speed, in the manner of the guns' `a:`
    /// key (#2739). A person keeps the base timing and its clip's own times at every speed
    /// (the maintainer's decision of 2026-11-18 on #2971).
    #[test]
    fn melee_cadence_divides_a_creature_clip_by_the_attack_speed_not_a_persons() {
        use crate::attack_anims::SwingClip;
        use fnv_combat::melee::NextAttack;
        // Synthetic clip, published unscaled: Hit 0.30, a:L 0.63, end 1.43 [design].
        let keyed = SwingClip { hit: 0.30, chain: Some((0.63, NextAttack::Left)), len: 1.43 };
        let keyless = SwingClip { chain: None, ..keyed };
        let base = STRIKE_SECONDS / 2.0;
        let swing = |clip, speed, t: f32, creature| NpcSwing { t, clip: Some(clip), run: 1, power: false, speed, creature };
        let at = |clip, speed, t: f32, creature| swing(clip, speed, t, creature).ready_in((STRIKE_SECONDS / speed - t).max(0.0));
        // A creature at x2: the key comes at 0.315 s, not at 0.63 s (the 1x key).
        assert!((at(keyed, 2.0, 0.05, true) - (0.315 - 0.05)).abs() < 1e-5, "{}", at(keyed, 2.0, 0.05, true));
        assert!(at(keyed, 2.0, 0.05, true) < base, "no slower than the speed-scaled base");
        // Keyless at x2: the base (0.6 s) or the clip's end at x2 (0.715 s), the later.
        assert!((at(keyless, 2.0, 0.05, true) - (0.715 - 0.05)).abs() < 1e-5);
        // At x1 the clip's own times.
        assert!((at(keyed, 1.0, 0.05, true) - (0.63 - 0.05)).abs() < 1e-5);
        assert!((at(keyless, 1.0, 0.05, true) - (1.43 - 0.05)).abs() < 1e-5);
        // A person at x2: the base (0.6 s) comes before the 1x key (0.63 s), keyed or not.
        assert_eq!(at(keyed, 2.0, 0.05, false), base - 0.05);
        assert_eq!(at(keyless, 2.0, 0.05, false), base - 0.05);
        // At x1 the key brings the base (1.2 s) forward; keyless keeps it, not the clip's end.
        assert_eq!(at(keyed, 1.0, 0.05, false), 0.63_f32 - 0.05);
        assert_eq!(at(keyless, 1.0, 0.05, false), STRIKE_SECONDS - 0.05);
        // #2535 review r2: a creature's combo window and swing end follow the same speed, so
        // a decision made at the key goes on the combo at every speed, and the window
        // closes at the clip's end ÷ speed.
        for speed in [2.0_f32, 0.8, 1.5, 1.0] {
            let next = |t| swing(keyed, speed, t, true).next();
            // (The frame that finds the wait spent is at or just past it.)
            let decided = 0.05 + at(keyed, speed, 0.05, true) + 1e-4;
            assert_eq!(next(decided), Some(NextAttack::Left), "x{speed}: decided at {decided}");
            assert_eq!(next(0.63 / speed - 0.01), None, "x{speed}: before the key");
            assert_eq!(next(1.43 / speed - 0.01), Some(NextAttack::Left), "x{speed}: before the end");
            assert_eq!(next(1.43 / speed + 0.01), None, "x{speed}: after the end");
            assert!((swing(keyed, speed, 0.0, true).ends_at() - 1.43 / speed).abs() < 1e-6);
            // A person's window and end are the clip's own times at any speed.
            let person = |t| swing(keyed, speed, t, false).next();
            assert_eq!(person(0.62), None, "x{speed}");
            assert_eq!(person(0.63), Some(NextAttack::Left), "x{speed}");
            assert_eq!(person(1.43), Some(NextAttack::Left), "x{speed}");
            assert_eq!(person(1.44), None, "x{speed}");
            assert_eq!(swing(keyed, speed, 0.0, false).ends_at(), 1.43);
        }
        // A power attack never goes on a combo, at any speed.
        assert_eq!(NpcSwing { t: 0.4, clip: Some(keyed), run: 1, power: true, speed: 2.0, creature: true }.next(), None);
    }

    /// The maintainer's decision of 2026-11-18 on #2971: a person's next melee decision
    /// keeps the 1.2 s base however late its clip's `a:` key, and a person's power attack
    /// does not take its published clip (its wait is the clip's length, set at the blow).
    #[test]
    fn a_persons_late_key_keeps_the_base_pace() {
        use crate::attack_anims::SwingClip;
        use fnv_combat::melee::NextAttack;
        // Synthetic late-key clip: a:L at 1.3 s of 1.5 [design].
        let late = SwingClip { hit: 0.4, chain: Some((1.3, NextAttack::Left)), len: 1.5 };
        let mut sw = NpcSwing { t: 0.0, clip: None, run: 1, power: false, speed: 1.0, creature: false };
        let mut strike_in = STRIKE_SECONDS;
        // As `fight` does: count down, then apply the clip once it arrives.
        let dt = 0.05;
        strike_in = (strike_in - dt).max(0.0);
        sw.t += dt;
        assert!(sw.takes_clip());
        sw.clip = Some(late);
        strike_in = sw.ready_in(strike_in);
        assert_eq!(strike_in, STRIKE_SECONDS - dt, "the base, not the key at 1.3 s");
        // The decision falls at 1.2 s, before the key: a new run, not the combo.
        sw.t = STRIKE_SECONDS;
        assert_eq!(sw.next(), None);
        // A creature with the same clip waits for its key.
        let creature = NpcSwing { t: dt, creature: true, ..sw };
        assert!((creature.ready_in(STRIKE_SECONDS - dt) - (1.3 - dt)).abs() < 1e-6);
        // A person's power attack leaves its clip unused; a creature's takes it.
        assert!(!NpcSwing { power: true, ..sw }.takes_clip());
        assert!(NpcSwing { power: true, creature: true, ..sw }.takes_clip());
        assert_eq!(NpcSwing { power: true, clip: None, ..sw }.ends_at(), STRIKE_SECONDS * 2.0);
    }

    #[test]
    fn a_combo_goes_on_between_the_a_key_and_the_clips_end() {
        use fnv_combat::melee::NextAttack;
        // `h2hattackright_a.kf`: Hit 0.30, a:L 0.63, end 1.43 [observed, fnv_combat::melee].
        let clip = crate::attack_anims::SwingClip { hit: 0.30, chain: Some((0.63, NextAttack::Left)), len: 1.43 };
        // People and creatures alike.
        for creature in [false, true] {
            let at = |t| NpcSwing { t, clip: Some(clip), run: 1, power: false, speed: 1.0, creature }.next();
            assert_eq!(at(0.5), None);
            assert_eq!(at(0.63), Some(NextAttack::Left));
            assert_eq!(at(1.4), Some(NextAttack::Left));
            assert_eq!(at(1.5), None);
            // Before its clip started, or a clip without an `a:` key: a new run.
            assert_eq!(NpcSwing { t: 0.7, clip: None, run: 1, power: false, speed: 1.0, creature }.next(), None);
            assert_eq!(NpcSwing { t: 0.7, clip: Some(crate::attack_anims::SwingClip { chain: None, ..clip }), run: 1, power: false, speed: 1.0, creature }.next(), None);
        }
        let power = NpcSwing { t: 0.7, clip: Some(clip), run: 1, power: true, speed: 1.0, creature: true };
        assert_eq!(power.next(), None);
        assert_eq!(power.ready_in(0.5), 0.0);
    }

    /// #9836: a fire gecko stood at its flame's own distance, where its own attack was
    /// never in reach, and only breathed fire.
    #[test]
    fn a_flames_bearer_with_an_attack_of_its_own_closes_in_to_strike() {
        use fnv_combat::body_weapon::{choose, Arm as Rule};
        let flame = GunReach { flame: true, ..gun_reach(600.0, 1.0, 10_000.0, 0.0) };
        let own = creature_spacing(Some(60.0), 130.0);
        // Its own distance for the flame is outside its own attack's reach ...
        assert!(flame.engage().0 > fnv_combat::body_weapon::CLOSE);
        // ... so it goes on to where it strikes, and there it takes up its own attack.
        let (stop, strike) = fire_closing_in(Some(flame), Some(own), true).expect("it closes in");
        assert_eq!((stop, strike), own);
        assert!(stop < strike);
        let melee = Rule { melee: true, min_range: 0.0, max_range: 0.0, strike, blast: 0.0, dps: 0.0, lobs: false, usable: true };
        let breath = Rule { melee: false, min_range: 0.0, max_range: 600.0, strike: 0.0, blast: 0.0, dps: 30.0, lobs: false, usable: true };
        assert_eq!(choose(&[melee, breath], stop, Some(1)), Some(0));
        assert_eq!(choose(&[melee, breath], flame.engage().0, Some(1)), Some(1));
        // A creature with no attack of its own, and one with another gun, keep the gun's distance.
        assert_eq!(fire_closing_in(Some(flame), None, true), None);
        // Nor one that does not go for its own attack first: Gojira's flame, or any gun.
        assert_eq!(fire_closing_in(Some(flame), Some(own), false), None);
        let spit = gun_reach(600.0, 1.0, 10_000.0, 0.0);
        assert_eq!(fire_closing_in(Some(spit), Some(own), false), None);
        // With any gun when it does (Melee Only, #9851).
        assert_eq!(fire_closing_in(Some(spit), Some(own), true), Some(own));
    }

    /// #6083: a fighter that has struck recovers before a decision that does not go on a
    /// combo, and a combo ends after [`MAX_COMBO_BLOWS`].
    #[test]
    fn a_run_of_blows_ends_in_a_recovery() {
        use fnv_combat::melee::NextAttack;
        let clip = crate::attack_anims::SwingClip { hit: 0.30, chain: Some((0.63, NextAttack::Left)), len: 1.43 };
        let swing = |t, run| NpcSwing { t, clip: Some(clip), run, power: false, speed: 1.0, creature: false };
        // Nothing struck since the last hold: no recovery.
        assert!(!owes_recovery(false, None));
        assert!(!owes_recovery(false, Some(&swing(1.2, 1))));
        // Struck, the swing over (or none kept): it recovers.
        assert!(owes_recovery(true, None));
        // Struck, at 1.2 s, within the clip's `a:` window: the decision goes on the combo.
        assert!(!owes_recovery(true, Some(&swing(1.2, 1))));
        assert!(!owes_recovery(true, Some(&swing(1.2, MAX_COMBO_BLOWS - 1))));
        // The combo has its most blows: it recovers, even in the window.
        assert!(owes_recovery(true, Some(&swing(1.2, MAX_COMBO_BLOWS))));
        // Before the key (a keyless clip, a person's 1.2 s base before a late key): it recovers.
        assert!(owes_recovery(true, Some(&swing(0.5, 1))));
        let keyless = NpcSwing { clip: Some(crate::attack_anims::SwingClip { chain: None, ..clip }), ..swing(1.2, 1) };
        assert!(owes_recovery(true, Some(&keyless)));
        // A blow on a combo is never a power attack; a power swing has no combo window.
        assert!(in_combo_window(Some(&swing(1.2, 1))));
        assert!(!in_combo_window(Some(&NpcSwing { power: true, ..swing(1.2, 1) })));
        // The recovery starts once the swing has played out: a creature's run cut at its
        // `a:` key at 0.63 s waits for the clip's end (1.43) and the base 1.2 s first.
        let creature = NpcSwing { creature: true, ..swing(0.63, MAX_COMBO_BLOWS) };
        assert!((swing_rest(Some(&creature)) - 0.80).abs() < 1e-5);
        // A person deciding at the base 1.2 s, its clip ended at 1.0: nothing left.
        let short = NpcSwing { clip: Some(crate::attack_anims::SwingClip { len: 1.0, ..clip }), ..swing(1.2, 1) };
        assert_eq!(swing_rest(Some(&short)), 0.0);
        // A person at its early key (0.63), a clip of 1.43: the rest of the clip.
        assert!((swing_rest(Some(&swing(0.63, MAX_COMBO_BLOWS))) - 0.80).abs() < 1e-5);
        // At attack speed 2 a keyless person's base is 0.6 s.
        let fast = NpcSwing { speed: 2.0, clip: Some(crate::attack_anims::SwingClip { chain: None, len: 0.5, ..clip }), ..swing(0.3, 1) };
        assert!((swing_rest(Some(&fast)) - 0.3).abs() < 1e-5);
        assert_eq!(swing_rest(None), 0.0);
        // No clip known: the base pace only, never `ends_at`'s twice-the-base fallback.
        let unclipped = NpcSwing { clip: None, ..swing(STRIKE_SECONDS, 1) };
        assert_eq!(swing_rest(Some(&unclipped)), 0.0);
        assert!((swing_rest(Some(&NpcSwing { t: 0.5, ..unclipped })) - (STRIKE_SECONDS - 0.5)).abs() < 1e-5);
        assert!((swing_rest(Some(&NpcSwing { t: 0.2, speed: 2.0, creature: true, ..unclipped })) - (STRIKE_SECONDS / 2.0 - 0.2)).abs() < 1e-5);
    }

    /// #6083: the recovery and the hold last the combat style's Hold Timer, so a style
    /// whose Attack % reaches 100 still spaces its runs of blows.
    #[test]
    fn the_recovery_lasts_the_styles_hold_timer() {
        // Made-up timers, not a record's.
        let style = (0.6, 1.0);
        assert_eq!(hold_seconds(style, 0.0), 0.6);
        assert!((hold_seconds(style, 1.0) - 1.0).abs() < 1e-6);
        // Blows come 1.2 s apart at attack speed 1; the recovery comes on top.
        assert!((STRIKE_SECONDS + hold_seconds(style, 0.5) - 2.0).abs() < 1e-5);
        assert!((hold_seconds((0.15, 0.3), 1.0) - 0.3).abs() < 1e-6);
        assert!((hold_seconds((1.0, 3.0), 0.5) - 2.0).abs() < 1e-6);
        // A reversed or zero timer: its minimum, never under 0.1 s.
        assert_eq!(hold_seconds((0.8, 0.2), 0.7), 0.8);
        assert_eq!(hold_seconds((0.0, 0.0), 0.5), 0.1);
        assert_eq!(hold_seconds(DEFAULT_HOLD, 0.0), 0.5);
    }

    #[test]
    fn two_handed_weapons_slow() {
        assert_eq!(pace(false, 0.1), 1.0);
        // A rifle drawn costs fMove2HBigPenalty.
        assert!((pace(true, 0.1) - 0.9).abs() < 1e-6);
    }

    #[test]
    fn guns_engage_within_their_range_and_melee_within_reach() {
        let gun = |max: f32| Some(gun_reach(max, 1.0, 10_000.0, 0.0));
        // It sets off again at the edge of its reach, while it can still fire.
        assert_eq!(engage(None, gun(1000.0)), (800.0, 900.0));
        // A short gun stops at the lower bound when that is within its reach …
        let (stop, resume) = engage(None, gun(480.0));
        assert!((stop - GUN_ENGAGE_MIN).abs() < 1e-4 && (resume - 432.0).abs() < 1e-3);
        // … and never beyond the edge of its reach.
        let (stop, resume) = engage(None, gun(100.0));
        assert!((stop - 90.0).abs() < 1e-4 && (resume - 90.0).abs() < 1e-4);
        assert_eq!(engage(None, gun(10_000.0)), (GUN_ENGAGE_MAX, GUN_ENGAGE_MAX / GUN_RANGE_SHARE));
        assert_eq!(engage(None, Some(gun_reach(0.0, 1.0, 0.0, 0.0))).0, GUN_ENGAGE_MAX);
        let (stop, resume) = engage(Some(100.0), None);
        assert!((stop - 80.0).abs() < 1e-4 && (resume - 100.0).abs() < 1e-4);
    }

    #[test]
    fn a_gun_reaches_its_max_range_and_its_projectile_range() {
        // The flamer: max range 650, its flame goes 640 (FalloutNV.esm WeapFlamer,
        // FlameProjectile [observed]).
        let flamer = GunReach { flame: true, ..gun_reach(650.0, 1.0, 640.0, 0.0) };
        assert_eq!(flamer.reach, Some(640.0));
        assert_eq!(flamer.holds(641.0), Some(RangeHold::Far));
        assert_eq!(flamer.holds(640.0), None);
        // A flame closes in to half its reach (the original's trooper: 164–320).
        assert_eq!(flamer.engage(), (320.0, 576.0));
        // The style's Ranged Weapon Max Range Mult scales the weapon's range.
        assert_eq!(gun_reach(1000.0, 1.5, 10_000.0, 0.0).reach, Some(1500.0));
        // No range in the data: no limit; a projectile range alone limits.
        assert_eq!(gun_reach(0.0, 1.0, 0.0, 0.0).holds(1.0e6), None);
        assert_eq!(gun_reach(0.0, 1.0, 640.0, 0.0).reach, Some(640.0));
    }

    #[test]
    fn firearms_fire_beyond_their_reach_flames_and_explosives_do_not() {
        // The 10mm pistol: Max Range 768, its bullet's range 10,000 (FalloutNV.esm
        // Weap10mmPistol, 10mmBulletProjectile [observed]): it fights from 614 units but
        // fires at a target 2,000 away (playtest list 7 item 40).
        let pistol = gun_reach(768.0, 1.0, 10_000.0, 0.0);
        let (stop, resume) = pistol.engage();
        assert!((stop - 614.4).abs() < 0.01 && (resume - 691.2).abs() < 0.01);
        assert!(!pistol.limited());
        assert_eq!(pistol.holds(2000.0), None);
        assert_eq!(pistol.holds(10_001.0), Some(RangeHold::Far));
        // A missile launcher keeps its reach for its shots (blast 1,000).
        let missile = gun_reach(1536.0, 1.0, 10_000.0, 1000.0);
        assert!(missile.limited());
        assert_eq!(missile.holds(1600.0), Some(RangeHold::Far));
        assert_eq!(missile.holds(900.0), Some(RangeHold::Blast));
        assert_eq!(missile.holds(1200.0), None);
    }

    /// Out of reach (combat-ai.md §24, #5260): a fighter leaves its hiding place when hurt
    /// there or seen there a while, or when the AI found no way to it; not at every hit.
    /// Out of reach (§24, #5260 review): a melee fighter or a creature hides; a gunman
    /// only when its gun cannot reach the target from where it stands.
    #[test]
    fn a_stalled_fighter_says_what_keeps_it_after_a_while_and_now_and_then() {
        let lines = |until: f32| (0..(until * 10.0) as usize).filter(|i| stall_due(*i as f32 * 0.1, (i + 1) as f32 * 0.1)).count();
        assert_eq!([4.5, 6.0, 19.0, 21.0, 45.0].map(lines), [0, 1, 1, 2, 3]);
        assert!(!stall_due(6.0, 0.0));
        let checks = |a, b| stall_reasons(&[(a, "far".into()), (false, "in water".into()), (b, "turned".into())]);
        assert_eq!(checks(true, true), "far, turned");
        assert_eq!(checks(false, true), "turned");
        assert_eq!(checks(false, false), "nothing found");
    }

    #[test]
    fn a_gunman_hides_from_a_target_out_of_reach_only_when_its_gun_cannot_reach_it() {
        // Not marked out of reach: nobody hides.
        assert!(!hides_out_of_reach(false, None));
        assert!(!hides_out_of_reach(false, Some(GunShot { in_range: false, blind_for: 10.0 })));
        // A melee fighter or a creature out of reach hides.
        assert!(hides_out_of_reach(true, None));
        // A gunman in range with a line of fire (a player on a rock across a river, no
        // path to it) stands and shoots; a line lost a moment is no reason to run.
        assert!(!hides_out_of_reach(true, Some(GunShot { in_range: true, blind_for: 0.0 })));
        assert!(!hides_out_of_reach(true, Some(GunShot { in_range: true, blind_for: GUN_BLIND_HIDE * 0.5 })));
        // In range but no line of fire a while: it hides.
        assert!(hides_out_of_reach(true, Some(GunShot { in_range: true, blind_for: GUN_BLIND_HIDE })));
        // Beyond its gun's reach: it hides at once, line of fire or not.
        assert!(hides_out_of_reach(true, Some(GunShot { in_range: false, blind_for: 0.0 })));
    }

    #[test]
    fn a_fighter_hiding_from_a_target_out_of_reach_moves_on_when_hurt_or_seen() {
        let post = Post { at: [100.0, 0.0, 0.0], kind: PostKind::Hide, run: true };
        let hiding = |clock: f32| {
            let mut rh = ReachHide::new(100.0, clock);
            rh.post = Some(post);
            rh
        };
        let posted = Some(PostKind::Hide);
        // Unhurt and unseen, it stays.
        let mut rh = hiding(10.0);
        for i in 0..20 {
            assert_eq!(rh.leave(100.0, posted, true, 10.0 + i as f32 * 0.1, 0.1), None);
        }
        // Hurt: it moves on, and keeps away from that place.
        assert_eq!(rh.leave(80.0, posted, true, 12.0, 0.1), Some(LeaveWhy::Hurt));
        assert_eq!((rh.post, rh.given_up.clone()), (None, vec![post.at]));
        // Hurt again on its way to the next within HIDE_MOVE_GAP: it goes on there.
        rh.post = Some(post);
        assert_eq!(rh.leave(60.0, posted, false, 12.5, 0.1), None);
        assert_eq!(rh.leave(40.0, posted, false, 12.0 + tactics::HIDE_MOVE_GAP, 0.1), Some(LeaveWhy::Hurt));
        // Seen at its place: after HIDE_SEEN_FOR in a row, not before; a glimpse resets.
        let mut rh = hiding(10.0);
        rh.seen = true;
        assert_eq!(rh.leave(100.0, posted, true, 10.0, 0.5), None);
        rh.seen = false;
        assert_eq!(rh.leave(100.0, posted, true, 10.5, 0.5), None);
        rh.seen = true;
        assert_eq!(rh.leave(100.0, posted, true, 11.0, 0.5), None);
        assert_eq!(rh.leave(100.0, posted, true, 11.5, 0.5), Some(LeaveWhy::Seen));
        // Seen on its way there is no reason: it is not there yet.
        let mut rh = hiding(10.0);
        rh.seen = true;
        for i in 0..10 {
            assert_eq!(rh.leave(100.0, posted, false, 10.0 + i as f32 * 0.5, 0.5), None);
        }
        // The AI found no way there: given up at once, and the next search waits
        // COVER_RETRY, not the same frame (#8764).
        let mut rh = hiding(10.0);
        assert_eq!(rh.leave(100.0, None, false, 10.0, 0.1), Some(LeaveWhy::NoWay));
        assert_eq!(rh.given_up, vec![post.at]);
        assert_eq!(rh.search_in, tactics::COVER_RETRY);
        // Hurt or seen, it looks for another at once.
        let mut rh = hiding(10.0);
        rh.search_in = tactics::COVER_RETRY;
        assert_eq!(rh.leave(80.0, posted, true, 10.0 + tactics::HIDE_MOVE_GAP, 0.1), Some(LeaveWhy::Hurt));
        assert_eq!(rh.search_in, 0.0);
        // Without a place, nothing to leave.
        let mut rh = ReachHide::new(100.0, 10.0);
        assert_eq!(rh.leave(10.0, None, false, 20.0, 0.1), None);
        // Places given up are kept to the latest few.
        let mut rh = hiding(0.0);
        for i in 0..(REACH_GIVEN_UP + 3) {
            rh.post = Some(Post { at: [i as f32, 0.0, 0.0], ..post });
            assert_eq!(rh.leave(100.0, None, false, 0.0, 0.1), Some(LeaveWhy::NoWay));
        }
        assert_eq!(rh.given_up.len(), REACH_GIVEN_UP);
        assert_eq!(rh.given_up[0], [3.0, 0.0, 0.0]);
    }

    #[test]
    fn creatures_attack_on_the_run_within_the_ground_they_cover() {
        // Standing or walking slowly: no blow before it is within reach.
        assert_eq!(lunge_band(50.0, 0.5), 0.0);
        // A ghoul running in at 400 units/s with a hit 0.4 s into its clip begins 160
        // units out; never more than the cap.
        assert!((lunge_band(400.0, 0.4) - 160.0).abs() < 1e-3);
        assert_eq!(lunge_band(2000.0, 1.0), RUN_ATTACK_MAX);
        // Gaining on a target: its own speed towards it less the target's away from it.
        let east = [100.0, 0.0];
        assert_eq!(closing_speed([955.0, 0.0], [0.0, 0.0], east, 1050.0), 955.0);
        assert_eq!(closing_speed([955.0, 0.0], [272.8, 0.0], east, 1050.0), 955.0 - 272.8);
        // A target coming at it is gained on faster; one moving across, as if it stood.
        assert_eq!(closing_speed([300.0, 0.0], [-100.0, 0.0], east, 330.0), 400.0);
        assert_eq!(closing_speed([300.0, 0.0], [0.0, 250.0], east, 330.0), 300.0);
        // Its own speed is capped (a MoveTo's step), the target's is not added to the cap.
        assert_eq!(closing_speed([5000.0, 0.0], [200.0, 0.0], east, 1050.0), 850.0);
        // A person as fast as its target gains nothing: no blow begins short of its reach.
        assert_eq!(lunge_band(closing_speed([272.8, 0.0], [272.8, 0.0], east, 300.0), 0.4), 0.0);
    }

    /// #10588: how long after its arrival a creature strikes, once an approach.
    #[test]
    fn the_first_blow_of_an_approach_is_timed_from_when_it_is_within_reach() {
        let mut a = RunUp::default();
        // In reach from the start: no approach.
        a.see(false, true, 1.0);
        a.hold();
        assert_eq!(a.blow(1.5), None);
        // It runs up and strikes a moment after it is within reach; its next blow is none.
        a.see(true, false, 2.0);
        a.see(false, false, 3.0);
        a.see(false, true, 4.0);
        a.see(false, true, 4.25);
        assert_eq!(a.blow(4.25), Some(FirstBlow::InReach(0.25, false)));
        a.see(false, true, 5.0);
        assert_eq!(a.blow(5.0), None);
        // It waits there; its decision to hold is told apart.
        a.see(true, false, 6.0);
        a.hold();
        a.see(false, true, 7.0);
        a.hold();
        assert_eq!(a.blow(8.0), Some(FirstBlow::InReach(1.0, true)));
        // Begun before it is within reach.
        a.see(true, false, 9.0);
        a.see(false, false, 10.0);
        assert_eq!(a.blow(10.0), Some(FirstBlow::OnTheRun));
        // Put far off again before it struck: a new approach.
        a.see(true, false, 11.0);
        a.see(false, true, 12.0);
        a.hold();
        a.see(true, false, 13.0);
        a.see(false, true, 14.0);
        assert_eq!(a.blow(14.0), Some(FirstBlow::InReach(0.0, false)));
    }

    /// #6101: a lunge's clip stops at its target's body and the creature's legs wait for
    /// the clip, so a target backing away gets out of reach before the `Hit` key; the
    /// creature then keeps running and strikes with ordinary blows on the run.
    #[test]
    fn no_lunge_at_a_target_that_backs_out_of_reach_before_the_hit() {
        let east = [223.0, 0.0];
        // melee-chases-backing-player: a feral ghoul (strikes within 24 units of the
        // player's body, `MELEE_HIT_GAP`) at a player running backwards at 272.8 units/s.
        let retreat = target_away([272.8, 0.0], east);
        assert!((retreat - 272.8).abs() < 1e-3);
        let room = MELEE_HIT_GAP;
        assert!(!lunge_reaches(retreat, 0.4, room));
        // Even a short clip is too slow for it: 0.1 s gives it 27 units.
        assert!(!lunge_reaches(retreat, 0.1, room));
        // A standing target or one coming at it is lunged at as before.
        assert!(lunge_reaches(target_away([0.0, 0.0], east), 0.6, room));
        assert!(lunge_reaches(target_away([-200.0, 0.0], east), 0.6, room));
        // Moving across the line, it gets no further away.
        assert!(target_away([0.0, 250.0], east).abs() < 1e-3);
        assert!(lunge_reaches(target_away([0.0, 250.0], east), 0.6, room));
        // A slow drift within the room still allows it: 30 units/s for 0.5 s is 15 units.
        assert!(lunge_reaches(30.0, 0.5, room));
        // With no room (the strike distance at the body) only a target holding still.
        assert!(lunge_reaches(0.0, 0.5, 0.0) && !lunge_reaches(1.0, 0.5, 0.0));
        // The band then falls back to the ordinary blow's: the ghoul's run closes at
        // 384 - 272.8 units/s, and its ordinary blow (0.4 s) begins 44 units out, where
        // its legs keep running.
        let closing = closing_speed([384.0, 0.0], [272.8, 0.0], east, 384.0 * 1.1);
        assert!((lunge_band(closing, 0.4) - 44.48).abs() < 1e-2);
    }

    /// #6101: a creature chases a target backing away to its body, so its blows begun
    /// within reach still find it there at their `Hit` key.
    #[test]
    fn a_creature_chases_a_target_backing_away_to_its_body() {
        // melee-chases-backing-player: the feral ghoul (reach 138) and the player, bodies
        // 63 apart centre to centre; it is drawn no longer than that.
        let (stop, strike) = creature_spacing(Some(63.0), 138.0);
        assert_eq!((stop, strike), (132.0, 138.0));
        let ghoul = drawn_ahead(Some("creatures\\ghoul\\skeleton.nif"), 1.0, 22.0);
        assert_eq!(chase(stop, Some(63.0), ghoul), Chase { stop: 63.0 + MELEE_STOP_GAP, keep_off: 0.0 });
        // Running backwards and walking backwards (melee-chases-walking-player, 69 units/s)
        // alike; not standing, drifting or coming at it.
        assert!(backs_away(272.8) && backs_away(69.0));
        assert!(!backs_away(0.0) && !backs_away(30.0) && !backs_away(-250.0));
        // Bodies unknown: as before. Never farther than its stop.
        assert_eq!(chase(stop, None, ghoul), Chase { stop, keep_off: 0.0 });
        assert_eq!(chase(50.0, Some(63.0), ghoul), Chase { stop: 50.0, keep_off: 0.0 });
    }

    /// #10552: a dog that chased a player stepping back stopped at 52 units, its head
    /// inside the player.
    #[test]
    fn a_long_creature_keeps_its_length_off_the_target_it_chases() {
        let (stop, strike) = creature_spacing(Some(46.0), 110.0);
        assert_eq!((stop, strike), (104.0, 110.0));
        let ahead = drawn_ahead(Some("creatures\\dog\\skeleton.nif"), 1.0, 22.0);
        assert_eq!(ahead, 84.0);
        let c = chase(stop, Some(46.0), ahead);
        assert_eq!(c.keep_off, 84.0, "not the 52 units of its body and the gap");
        // Its way in ends no nearer than that, and it still comes nearer than its usual stop.
        assert!(c.stop * fnv_ai::alert::STOP_SHORT >= 84.0 - 1e-3 && c.stop < stop, "{c:?}");
        // One whose usual way in ends nearer than its length keeps that.
        let short = chase(75.0, Some(40.0), 80.0);
        assert!((short.stop - 75.0).abs() < 1e-3 && (short.keep_off - 67.5).abs() < 1e-3, "{short:?}");
    }

    /// #10552: a mole rat 73 units off was carried on to 46 by its lunge.
    #[test]
    fn a_long_creatures_lunge_ends_at_its_length_not_at_the_bodies() {
        let room = |distance: f32, bodies: f32, ahead: f32| {
            let mut f = Fighters::default();
            f.poses.insert(7, Pose { distance, stop: Some(100.0), contact: Some(lunge_end(bodies, ahead)), ..Pose::default() });
            f.lunge_room(7).unwrap()
        };
        assert_eq!(room(73.0, 45.0, 72.0), 1.0);
        assert_eq!(room(60.0, 45.0, 72.0), 0.0, "nearer already: carried no further, nor back");
        assert_eq!(room(400.0, 45.0, 72.0), 328.0, "a long lunge still closes the distance");
        // The feral ghoul of melee-chases-backing-player, no longer than its body: as before.
        assert_eq!(lunge_end(63.0, 64.0), 63.0);
        // A person: always the bodies.
        assert_eq!(lunge_end(44.0, 0.0), 44.0);
    }

    /// #10552: a player who stands still and is pushed back by a blow does not back
    /// away, whatever frames the push's steps fall in; one who runs while pushed does.
    #[test]
    fn a_pushed_target_does_not_back_away() {
        let knock = Knockback::of(7, [1.0, 0.0, 0.0], 210.0, 1.0).unwrap();
        let retreat = |own: f32, every: usize| {
            let (dt, mut p, mut left, mut debt, mut v, mut most) = (1.0 / 60.0, Push::begin(knock, None), knock.secs, 0.0, own, 0.0f32);
            for i in 0..90 {
                debt += knock.step(left.max(0.0), dt) + own * dt;
                left -= dt;
                // The target moves only every so many frames, by all of it.
                let step = if i % every == 0 { std::mem::take(&mut debt) } else { 0.0 };
                v = (p.own_step([step, 0.0], dt)[0] / dt + v) * 0.5;
                most = most.max(v);
            }
            assert!(p.over());
            (v, most)
        };
        for every in [1, 2, 3] {
            assert!(!backs_away(retreat(0.0, every).1), "a push alone, every {every}: {:?}", retreat(0.0, every));
        }
        assert!(backs_away(retreat(272.8, 1).0));
        // A wall that stops the push: nothing owed outlasts it.
        let mut p = Push::begin(knock, None);
        (0..70).for_each(|_| assert_eq!(p.own_step([0.0, 0.0], 1.0 / 60.0), [0.0, 0.0]));
        assert!(p.over());
        // A second push takes over what the first still owes along its own way.
        let first = Push { owed: 10.0, ..Push::begin(knock, None) };
        assert_eq!(Push::begin(knock, Some(first)).owed, 10.0);
        assert_eq!(Push::begin(Knockback { dir: [-1.0, 0.0], ..knock }, Some(first)).owed, 0.0);
    }

    /// #10552: a lunge at a standing target does not carry a creature nearer than it strikes
    /// from in the original, where it then stayed.
    #[test]
    fn a_measured_creatures_lunge_ends_where_it_strikes_from() {
        // Made up: a creature that reaches 160 units, blocks 72 apart.
        let (stop, _) = creature_spacing(Some(72.0), 160.0);
        assert_eq!(stop, 154.0);
        assert_eq!(lunge_stop(stop, 82.0, true, false), stop, "it stays where its reach takes it");
        assert_eq!(lunge_stop(stop, 82.0, true, true), 82.0, "a target backing away is followed");
        assert_eq!(lunge_stop(stop, 82.0, false, false), 82.0, "a guessed reach does not hold it off");
        assert_eq!(lunge_stop(70.0, 82.0, true, false), 82.0, "never nearer than its length");
        for (path, measured) in [("nvgecko", true), ("deathclaw", true), ("nvmantis", false)] {
            assert_eq!(measured_body_reach(&format!("creatures/{path}/skeleton.nif")).is_some(), measured, "{path}");
        }
    }

    /// #10552: once the target has stopped, it goes back to its usual distance.
    #[test]
    fn after_a_chase_a_creature_steps_back_to_its_usual_distance() {
        let player = [100.0, 0.0, 5.0];
        let at = step_back([180.0, 0.0, 5.0], player, 104.0).expect("80 units away, usually 104");
        let away = flat(at, player);
        assert!(at[0] > 180.0 && at[1].abs() < 1e-3 && (away - 104.0 * STEP_BACK_SHARE).abs() < 1e-3, "{at:?}");
        // There it neither steps back again nor closes in.
        assert_eq!(step_back(at, player, 104.0), None);
        assert!(away < 104.0);
        assert_eq!(step_back([200.0, 0.0, 5.0], player, 104.0), None, "far enough off already");
    }

    #[test]
    fn shotguns_close_in_rifles_hang_back() {
        // Max ranges of FalloutNV.esm [observed]: hunting shotgun 600, sniper rifle 3548.
        let shotgun = gun_reach(600.0, 1.0, 10_000.0, 0.0).engage();
        let sniper = gun_reach(3548.0, 1.0, 53_000.0, 0.0).engage();
        assert_eq!(shotgun, (480.0, 540.0));
        assert_eq!(sniper, (GUN_ENGAGE_MAX, GUN_ENGAGE_MAX / GUN_RANGE_SHARE));
        assert!(sniper.1 <= 3548.0);
    }

    #[test]
    fn an_aim_arc_sets_the_firing_angle() {
        assert_eq!(fire_facing(0.0), FIRE_FACING);
        assert!((fire_facing(90.0) - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }

    #[test]
    fn dodges_by_the_line_to_the_target() {
        use fnv_game::combat_style::DodgeDir;
        // Facing north to a target 200 units away: right is east, left west, back south.
        let (feet, tfeet) = ([0.0, 0.0, 10.0], [0.0, 200.0, 10.0]);
        let near = |a: Option<V3>, b: V3| a.is_some_and(|a| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3));
        assert!(near(dodge_point(feet, tfeet, DodgeDir::Right, 60.0, 100.0), [60.0, 0.0, 10.0]));
        assert!(near(dodge_point(feet, tfeet, DodgeDir::Left, 60.0, 100.0), [-60.0, 0.0, 10.0]));
        assert!(near(dodge_point(feet, tfeet, DodgeDir::Back, 60.0, 100.0), [0.0, -60.0, 10.0]));
        // Forward stops at the stop distance: 200 − 150 = 50; nearer than 32, no dodge.
        assert!(near(dodge_point(feet, tfeet, DodgeDir::Forward, 90.0, 150.0), [0.0, 50.0, 10.0]));
        assert_eq!(dodge_point(feet, tfeet, DodgeDir::Forward, 90.0, 180.0), None);
        assert_eq!(dodge_point(feet, tfeet, DodgeDir::Back, 20.0, 100.0), None);
    }

    const FLOOR: Space = Space::World(0x3C);

    /// A flat navmesh of the 100-unit squares (i, j), 0 to 19 each way, that `walk` lets in,
    /// two triangles a square.
    fn floor(walk: impl Fn(i32, i32) -> bool) -> NavGraph {
        use fnv_nav::record::{NavMeshRecord, Triangle};
        const N: i32 = 20;
        let squares: Vec<(i32, i32)> = (0..N).flat_map(|j| (0..N).map(move |i| (i, j))).filter(|&(i, j)| walk(i, j)).collect();
        let tri = |i: i32, j: i32, half: i16| squares.iter().position(|s| *s == (i, j)).map_or(-1, |k| k as i16 * 2 + half);
        let v = |i: i32, j: i32| (j * (N + 1) + i) as u16;
        let vertices = (0..=N).flat_map(|j| (0..=N).map(move |i| [i as f32 * 100.0, j as f32 * 100.0, 0.0])).collect();
        let triangles = squares
            .iter()
            .flat_map(|&(i, j)| {
                let (a, b, c, d) = (v(i, j), v(i + 1, j), v(i + 1, j + 1), v(i, j + 1));
                [
                    Triangle { v: [a, b, c], edges: [tri(i, j - 1, 1), tri(i + 1, j, 1), tri(i, j, 1)], flags: 0, cover: 0 },
                    Triangle { v: [a, c, d], edges: [tri(i, j, 0), tri(i, j + 1, 0), tri(i - 1, j, 0)], flags: 0, cover: 0 },
                ]
            })
            .collect();
        let m = NavMeshRecord { form_id: 0x10, vertices, triangles, ..Default::default() };
        NavGraph::assemble(&[(&m, Some(0), Some(FLOOR))])
    }

    /// [`evade_point`] on `nav` with the default limits and no other grenade.
    fn way_out(nav: &NavGraph, feet: V3, at: V3, radius: f32) -> Option<V3> {
        evade_point(nav, FLOOR, &Default::default(), feet, at, radius, &[])
    }

    /// In the open: straight away from the grenade, [`EVADE_MARGIN`] beyond its blast, and
    /// not into another's.
    #[test]
    fn a_fighter_in_the_open_runs_straight_from_a_grenade() {
        let nav = floor(|_, _| true);
        let (feet, at, radius) = ([1000.0, 1000.0, 0.0], [940.0, 920.0, 0.0], 256.0);
        let p = way_out(&nav, feet, at, radius).expect("a way out");
        assert!((flat(p, at) - 320.0).abs() < 1.0 && flat(p, [1132.0, 1176.0, 0.0]) < 1.0, "{p:?}");
        // On top of it: east.
        let p = way_out(&nav, feet, feet, 100.0).expect("a way out");
        assert!(flat(p, [1164.0, 1000.0, 0.0]) < 1.0, "{p:?}");
        // Another live grenade where it would run to: turned from it.
        let other = ([1132.0, 1176.0, 0.0], 150.0);
        let p = evade_point(&nav, FLOOR, &Default::default(), feet, at, radius, &[other]).expect("another way");
        assert!(flat(p, at) > radius && flat(p, other.0) > other.1, "{p:?}");
    }

    /// #9460: against a wall it runs along the wall to a place it can reach; in a dead end,
    /// or a corner whose ways out lead past the grenade, there is none.
    #[test]
    fn an_escape_from_a_grenade_is_reachable_or_none() {
        let open = floor(|_, _| true);
        // Its back to the west edge, the grenade east of it.
        let (feet, at, radius) = ([30.0, 1000.0, 0.0], [130.0, 1000.0, 0.0], 256.0);
        let p = way_out(&open, feet, at, radius).expect("along the wall");
        assert!(open.locate(FLOOR, p, 1.0).is_some(), "on the navmesh: {p:?}");
        assert!(flat(p, at) > radius && (p[1] - 1000.0).abs() > 200.0, "{p:?}");
        assert!(open.find_path(Place { space: FLOOR, pos: feet }, Place { space: FLOOR, pos: p }, &Default::default()).is_ok());
        // A dead end one square wide, the grenade between it and the way out.
        let dead_end = floor(|i, j| i == 0 || (j == 10 && i < 12));
        assert_eq!(way_out(&dead_end, [1150.0, 1050.0, 0.0], [1000.0, 1050.0, 0.0], radius), None);
        // The grenade at the closed end instead: out along it.
        let p = way_out(&dead_end, [900.0, 1050.0, 0.0], [1100.0, 1050.0, 0.0], radius).expect("the way out");
        assert!(p[0] < 1100.0 - radius, "{p:?}");
        // Beyond a wall, ground it can reach only by a long way round, or not at all.
        let behind = floor(|i, j| (i <= 10 && j == 10) || i >= 12);
        assert_eq!(way_out(&behind, [1050.0, 1050.0, 0.0], [900.0, 1050.0, 0.0], radius), None);
        let round = floor(|i, j| (j == 10 && i != 11) || j == 0 || i == 0 || i == 19);
        assert_eq!(way_out(&round, [1080.0, 1050.0, 0.0], [930.0, 1050.0, 0.0], radius), None);
    }

    /// A melee fighter at `feet` against a target standing at `target`, a grenade landing at
    /// its feet every 2 s with a fuse of 2.5 s, for 40 s: it runs where [`Evade`] has it
    /// run, else closes in and strikes every [`STRIKE_SECONDS`]. The seconds it struck at
    /// and the grenades it ran from.
    fn under_grenades(nav: &NavGraph, mut feet: V3, target: V3, radius: f32) -> (Vec<f32>, usize) {
        let (mut x, dt, reach, speed) = (Evade::default(), 1.0 / 30.0, 100.0, 300.0);
        let mut grenades: Vec<(u64, V3, f32)> = Vec::new();
        let (mut blows, mut runs, mut strike_at) = (Vec::new(), 0, 0.0);
        for frame in 0..(40 * 30u32) {
            let clock = frame as f32 * dt;
            if frame % 60 == 0 {
                grenades.push((u64::from(frame), feet, clock + 2.5));
            }
            grenades.retain(|g| clock < g.2);
            let near = grenades.iter().filter(|g| flat(g.1, feet) < radius + EVADE_MARGIN).min_by(|a, b| flat(a.1, feet).total_cmp(&flat(b.1, feet))).copied();
            let others: Vec<(V3, f32)> = grenades.iter().filter(|g| near.is_some_and(|n| n.0 != g.0)).map(|g| (g.1, radius)).collect();
            let step = x.look(clock, dt, near.map(|g| (g.0, g.1, radius)), || evade_point(nav, FLOOR, &Default::default(), feet, near?.1, radius, &others));
            runs += usize::from(step == EvadeStep::Runs);
            let goal = x.post().map_or(target, |p| p.at);
            let left = flat(goal, feet);
            if x.post().is_none() && left <= reach {
                if clock >= strike_at {
                    blows.push(clock);
                    strike_at = clock + STRIKE_SECONDS;
                }
            } else if left > 1.0 {
                let go = (speed * dt).min(left) / left;
                feet = [feet[0] + (goal[0] - feet[0]) * go, feet[1] + (goal[1] - feet[1]) * go, 0.0];
            }
        }
        (blows, runs)
    }

    /// #9460: grenades landing at its feet every 2 s. In a dead end it runs from none and
    /// strikes as if there were none; in the open it still runs, and is never kept from
    /// striking for longer than a run of [`EVADE_LONGEST`] and the way back.
    #[test]
    fn grenade_after_grenade_does_not_keep_a_fighter_from_attacking() {
        let dead_end = floor(|i, j| j == 10 && (9..12).contains(&i));
        let (blows, runs) = under_grenades(&dead_end, [1150.0, 1050.0, 0.0], [1060.0, 1050.0, 0.0], 256.0);
        assert_eq!(runs, 0);
        assert!(blows.len() >= 32, "one every {STRIKE_SECONDS} s: {blows:?}");
        let open = floor(|_, _| true);
        let (blows, runs) = under_grenades(&open, [1000.0, 1000.0, 0.0], [1000.0, 1090.0, 0.0], 256.0);
        assert!(runs >= 4, "it still runs: {runs}");
        let longest = blows.windows(2).map(|w| w[1] - w[0]).fold(blows.first().copied().unwrap_or(f32::MAX), f32::max);
        assert!(longest <= EVADE_LONGEST + 3.0, "{longest} s without a blow: {blows:?}");
    }

    /// The rules of [`Evade::look`] one by one.
    #[test]
    fn a_run_from_a_grenade_ends_and_begins_by_its_rules() {
        let (at, to) = ([0.0; 3], [320.0, 0.0, 0.0]);
        let g = |id: u64| Some((id, at, 256.0));
        // One look a grenade; the run lasts until it is gone.
        let mut x = Evade::default();
        assert_eq!(x.look(0.0, 0.1, g(1), || Some(to)), EvadeStep::Runs);
        assert_eq!(x.look(1.0, 0.1, g(1), || panic!("looked again")), EvadeStep::Same);
        assert_eq!(x.post().map(|p| (p.at, p.kind, p.run)), Some((to, PostKind::Evade, true)));
        x.look(2.5, 0.1, None, || None);
        assert_eq!(x.post(), None);
        // That run over, it fights for EVADE_REST, then runs again.
        assert_eq!(x.look(3.0, 0.1, g(2), || panic!("it rests")), EvadeStep::Same);
        assert_eq!(x.look(2.6 + EVADE_REST, 0.1, g(2), || Some(to)), EvadeStep::Runs);
        // It has rolled up to the place it runs to: another place, or none.
        let mut x = Evade::default();
        let rolled = Some((2, [200.0, 0.0, 0.0], 256.0));
        assert_eq!(x.look(3.0, 0.1, g(2), || Some(to)), EvadeStep::Runs);
        assert_eq!(x.look(3.1, 0.1, rolled, || panic!("too soon")), EvadeStep::Same);
        assert_eq!(x.look(3.5, 0.1, rolled, || Some([520.0, 0.0, 0.0])), EvadeStep::Same);
        assert_eq!(x.post().map(|p| p.at), Some([520.0, 0.0, 0.0]));
        assert_eq!(x.look(4.0, 0.1, Some((2, [500.0, 0.0, 0.0], 256.0)), || None), EvadeStep::Cornered);
        assert_eq!(x.post(), None);
        // The AI gave the run up: no other for EVADE_REST, then again.
        let mut x = Evade::default();
        x.look(0.0, 0.1, g(1), || Some(to));
        x.stop(0.1);
        assert_eq!(x.post(), None);
        assert_eq!(x.look(1.0, 0.1, g(2), || panic!("it rests")), EvadeStep::Same);
        assert_eq!(x.look(0.2 + EVADE_REST, 0.1, g(3), || Some(to)), EvadeStep::Runs);
        // Grenades overlapping, a new one every 2 s: one run, cut off at EVADE_LONGEST.
        let mut x = Evade::default();
        let cut = (0..200).find(|i| x.look(*i as f32 * 0.1, 0.1, g(i / 20), || Some(to)) == EvadeStep::Enough).expect("cut off");
        assert!((cut as f32 * 0.1 - EVADE_LONGEST).abs() < 0.25, "{cut}");
        assert_eq!(x.post(), None);
    }

    #[test]
    fn launchers_keep_clear_of_their_blast() {
        // Missile launcher: max range 1536, explosion radius 1000; Fat Man 2000 and 1700
        // (FalloutNV.esm [observed]).
        let missile = gun_reach(1536.0, 1.0, 10_000.0, 1000.0);
        assert_eq!(missile.holds(900.0), Some(RangeHold::Blast));
        assert_eq!(missile.holds(1100.0), None);
        // An area weapon stops just clear of its blast, not at 80 % of its reach.
        let (stop, resume) = missile.engage();
        assert_eq!(stop, 1000.0 + BLAST_MARGIN);
        assert!(resume <= 1536.0 * GUN_REACH_EDGE && resume > stop);
        // A small blast (the Gauss rifle's 40 of 2,000) changes nothing.
        assert_eq!(gun_reach(2000.0, 1.0, 60_000.0, 40.0).engage(), (1600.0, 1800.0));
        let fatman = gun_reach(2000.0, 1.0, 10_000.0, 1700.0);
        let (stop, resume) = fatman.engage();
        assert_eq!(stop, 1700.0 + BLAST_MARGIN);
        assert_eq!(resume, 1800.0);
        // A blast wider than the reach: it stops at the edge of its reach.
        assert_eq!(gun_reach(1000.0, 1.0, 10_000.0, 1500.0).engage().0, 900.0);
    }

    /// #9213: the log says why a gunman holds its fire at a target it does not see.
    #[test]
    fn a_gunman_that_does_not_see_its_target_says_why() {
        use fnv_game::detection::Detection;
        let d = Detection { value: -9.6, seen: true, clear: true, ..Default::default() };
        assert_eq!(unseen_reason(Some(&d), true), "is in plain view but undetected (value -9.6, cloaked)");
        assert_eq!(unseen_reason(Some(&d), false), "is in plain view but undetected (value -9.6)");
        assert_eq!(unseen_reason(Some(&Detection { seen: false, ..d }), true), "is outside its field of view");
        assert_eq!(unseen_reason(Some(&Detection { seen: false, clear: false, ..d }), true), "is behind something");
        assert_eq!(unseen_reason(None, false), "is not measured");
    }

    /// #2351: a gun's step back (`combat_tactics::back_off_band`) ends no farther than where
    /// it stops closing in (`GunReach::engage`), so it does not go back and forth between
    /// the two; short-reach guns step back from nearer, by their Min Range.
    #[test]
    fn short_reach_guns_step_back_short_of_their_stop() {
        let band = |r: &GunReach, min_range: f32| tactics::back_off_band(r.clearance(), Some(r.engage().0), min_range);
        // The bloatfly's dart gun: Max Range 250, Min Range 100, BloatflyDart range 10,000,
        // no explosion; CSBloatfly's range mults 1.0 (FalloutNV.esm Bloatfly1HP 0x00046BDD,
        // 0x0004741A, 0x0004713F [documented: fnvtool esm decode]). It stops at 225 and
        // steps back only from a target within its Min Range, to 164.
        let dart = gun_reach(250.0, 1.0, 10_000.0, 0.0);
        assert!((dart.engage().0 - 225.0).abs() < 1e-3);
        let (within, until) = band(&dart, 100.0);
        assert!((within - 100.0).abs() < 1e-3 && (until - 164.0).abs() < 1e-3);
        // Without a Min Range: the stop less the slack, on to the stop.
        let (within, until) = band(&dart, 0.0);
        assert!((within - (225.0 - tactics::BACK_OFF_SLACK)).abs() < 1e-3 && (until - 225.0).abs() < 1e-3);
        // A Min Range beyond the room left is held to it.
        let (within, until) = band(&dart, 500.0);
        assert!((within - (225.0 - tactics::BACK_OFF_SLACK)).abs() < 1e-3 && (until - 225.0).abs() < 1e-3);
        // Guns whose stop leaves room keep the 256 / 320 band whatever their Min Range: the
        // 10mm pistol (Max Range 768) and a rifle with Min Range 768 (§12.6).
        let pistol = gun_reach(768.0, 1.0, 10_000.0, 0.0);
        let keep = (tactics::BACK_OFF_WITHIN, tactics::BACK_OFF_WITHIN + tactics::BACK_OFF_SLACK);
        assert_eq!(band(&pistol, 0.0), keep);
        assert_eq!(band(&gun_reach(3000.0, 1.0, 10_000.0, 0.0), 768.0), keep);
        // No reach in its data: the band, whatever its stop.
        assert_eq!(tactics::back_off_band(0.0, None, 100.0), keep);
        // Every reach, Min Range and blast: it steps back from nearer than it goes on to,
        // never past its stop, and never nearer than its blast's clearance.
        for reach in (20..4000).step_by(10) {
            for min_range in [0.0, 50.0, 100.0, 300.0, 768.0] {
                for blast in [0.0, 40.0, 200.0, 1000.0] {
                    let g = gun_reach(reach as f32, 1.0, 10_000.0, blast);
                    let (stop, _) = g.engage();
                    let (within, until) = band(&g, min_range);
                    assert!(within <= until, "reach {reach} min {min_range} blast {blast}: {within} > {until}");
                    assert!(within >= g.clearance().min(stop) - 1e-3, "reach {reach} blast {blast}: within {within}");
                    if g.clearance() <= stop {
                        assert!(until <= stop + 1e-3, "reach {reach} min {min_range} blast {blast}: until {until} beyond stop {stop}");
                    }
                }
            }
        }
    }

    #[test]
    fn sights_beyond_twenty_metres_hip_within() {
        assert!(!aims_down_sights(false, 1300.0, 55.0));
        assert!(aims_down_sights(false, 1500.0, 55.0));
        // Up, they stay up a little nearer; down, they come up only beyond 20 m.
        assert!(aims_down_sights(true, 1380.0, 55.0));
        assert!(!aims_down_sights(false, 1380.0, 55.0));
        assert!(!aims_down_sights(true, 1300.0, 55.0));
        // A weapon without sights never.
        assert!(!aims_down_sights(false, 3000.0, 0.0));
    }

    #[test]
    fn the_aim_settles() {
        assert_eq!(settling(0.0), SETTLE_DEGREES);
        assert!((settling(SETTLE_SECONDS / 2.0) - SETTLE_DEGREES / 2.0).abs() < 1e-5);
        assert_eq!(settling(10.0), 0.0);
    }

    /// The actor spread of an NPC shot moving so (#2125), the weapon, skill, Strength,
    /// sights and limbs held.
    fn moving_spread(locomotion: Option<([f32; 2], f32, fnv_actor::locomotion::Move)>, aiming: bool, limbs: [bool; 3], wobble_off: bool) -> f32 {
        let (r, t) = (fnv_combat::tuning::Rules::defaults(), fnv_combat::tuning::CombatTuning::default());
        let ws = WeaponStats::default();
        let st = shot_stance(aiming, false, shot_gait(locomotion), 50.0, 5.0, limbs);
        shot_spread(&r, &t, &ws, &st, wobble_off)
    }

    #[test]
    fn an_npc_shot_spread_takes_its_most_recent_walk_or_run() {
        use fnv_actor::locomotion::Move as Clip;
        let r = fnv_combat::tuning::Rules::defaults();
        // The skill's share of the sum (skill 50).
        let share = 1.0 - r.wobble_to_skill * 0.5;
        let (walk, run) = (share * r.spread_walking, share * r.spread_running);
        assert!(walk > 0.0 && run > walk);
        for aiming in [false, true] {
            for limbs in [[false; 3], [true, false, true]] {
                let spread = |lo| moving_spread(lo, aiming, limbs, false);
                let standing = spread(Some(([0.0; 2], 1.0, Clip::Idle)));
                let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
                // No locomotion, a creep below a step, or a velocity of nought while the
                // run clip still plays: standing.
                assert!(near(spread(None), standing));
                assert!(near(spread(Some(([0.0, 3.0], 1.0, Clip::Forward))), standing));
                assert!(near(spread(Some(([0.0, 8.0], 2.0, Clip::Forward))), standing), "a step judged at the clips' pace");
                assert!(near(spread(Some(([0.0; 2], 1.0, Clip::FastForward))), standing), "no velocity, the run clip still playing");
                // Walking, forward, backward and sideways.
                for (v, mv) in [([0.0, 120.0], Clip::Forward), ([0.0, -110.0], Clip::Backward), ([150.0, 0.0], Clip::Right), ([-90.0, 40.0], Clip::Left)] {
                    assert!(near(spread(Some((v, 1.0, mv))) - standing, walk), "walking {v:?} {mv:?}");
                }
                // Running, forward, backward and sideways.
                for (v, mv) in [([0.0, 380.0], Clip::FastForward), ([0.0, -300.0], Clip::FastBackward), ([360.0, 0.0], Clip::FastRight), ([-340.0, -20.0], Clip::FastLeft)] {
                    assert!(near(spread(Some((v, 1.0, mv))) - standing, run), "running {v:?} {mv:?}");
                }
                // A slow runner (a creature whose clips play at 0.4, slower in world units
                // than any fixed running cut-off) runs; a fast creature at its walk walks.
                assert!(near(spread(Some(([0.0, 100.0], 0.4, Clip::FastForward))) - standing, run));
                assert!(near(spread(Some(([0.0, 600.0], 2.5, Clip::Forward))) - standing, walk));
                // The run clip playing while it is still is no run; a walk clip at speed
                // (a set with no run clip) is a walk.
                assert!(near(spread(Some(([0.0, 500.0], 1.0, Clip::Idle))) - standing, walk));
                assert!(near(spread(Some(([0.0, 2.0], 1.0, Clip::FastForward))), standing));
                // SetNoGunWobble: no actor spread whatever the gait.
                assert_eq!(moving_spread(Some(([0.0, 380.0], 1.0, Clip::FastForward)), aiming, limbs, true), 0.0);
            }
        }
    }

    #[test]
    fn an_npc_shot_stance_keeps_its_sights_crouch_and_limbs() {
        let gait = shot_gait(Some(([0.0, 120.0], 1.0, fnv_actor::locomotion::Move::Forward)));
        assert_eq!(gait, ShotGait { moving: true, running: false });
        let st = shot_stance(true, true, gait, 62.0, 7.0, [true, false, true]);
        assert!(st.aiming && st.sneaking && st.moving && !st.running && !st.airborne);
        assert!(st.left_arm_crippled && !st.right_arm_crippled && st.head_crippled);
        assert_eq!((st.skill, st.strength, st.aiming_move_divisor, st.strength_req_cut), (62.0, 7.0, 1.0, 0.0));
        assert_eq!(shot_gait(None), ShotGait::default());
    }

    /// A fighter in the middle of its fight.
    fn a_fighter(target: FormId, arm: Arm, tactic: Tactic) -> Fighter {
        Fighter {
            target,
            arm,
            seen_for: 3.0,
            firing_for: 1.0,
            ranged: None,
            strike_in: 0.0,
            swim_noted: false,
            pulled: false,
            blows: Vec::new(),
            sights: false,
            ready_sights: None,
            pull_in: 0.0,
            burst: Default::default(),
            confidence_mod: 0.0,
            flee_check_in: 2.0,
            tactic,
            stagger_seen: None,
            idle_hold_seen: None,
            temper: Temperament { crouch: 0.3, cover: 0.7, guard: 0.2 },
            crouched_since: Some(9.0),
            still_for: 0.0,
            last_feet: None,
            stance_in: 1.0,
            unseen_for: 0.0,
            block: None,
            react: None,
            seen_opp_blows: 0,
            opp_blows_unseen: false,
            blows_begun: 0,
            recoil_until: 0.0,
            approach: Default::default(),
            swing: None,
            recover: false,
            last_blow_at: None,
            walk_feet: None,
            velocity: [0.0, 0.0],
            hiding: false,
            hide_seen: 0.0,
            hide_moves: 0,
            reach_hide: None,
            gun_blind_for: 0.0,
            no_blow_for: 0.0,
            range_held: None,
            gun_waits: false,
            opened_fire: true,
            maneuver_until: 0.0,
            dodge: None,
            rush: None,
            lunge_rolled: false,
            lunge_at: 0.0,
            run_up: RunUp::default(),
            target_feet: None,
            target_velocity: [0.0, 0.0],
            target_walk: [0.0, 0.0],
            push: None,
            chased: None,
            step_back: None,
            anchor: [100.0, 200.0, 0.0],
            anchor_health: 100.0,
            leashed: false,
            evade: Evade::default(),
            blast_held: None,
            urgent_posted: None,
            target_absent_since: None,
        }
    }

    /// What each fighter asks of the others (who else is a gunman on its target, who fires at
    /// it) comes out the same from the seats as from the fighters themselves, in the same
    /// order, and still so after one takes a new target and opens fire.
    #[test]
    fn the_seats_say_what_the_fighters_do() {
        fn asked(f: &HashMap<u32, Fighter>, me: u32, target: FormId) -> [Vec<u32>; 3] {
            let gun = |x: &Fighter| matches!(x.arm, Arm::Gun(_));
            [
                f.iter().filter(|(k, x)| **k != me && x.target == target && gun(x)).map(|(k, _)| *k).collect(),
                f.iter().filter(|(k, x)| **k != me && gun(x)).map(|(k, _)| *k).collect(),
                f.iter().filter(|(k, x)| **k != me && x.target == FormId(me) && x.opened_fire && gun(x)).map(|(k, _)| *k).collect(),
            ]
        }
        fn read(seats: &[Seat], me: u32, target: FormId) -> [Vec<u32>; 3] {
            [
                seats.iter().filter(|s| s.gun && s.target == target && s.id != me).map(|s| s.id).collect(),
                seats.iter().filter(|s| s.gun && s.id != me).map(|s| s.id).collect(),
                seats.iter().filter(|s| s.gun && s.opened && s.target == FormId(me) && s.id != me).map(|s| s.id).collect(),
            ]
        }
        let ids: Vec<u32> = (0..40).map(|i| 0x100 + i * 7).collect();
        let mut f: HashMap<u32, Fighter> = HashMap::default();
        for (i, &id) in ids.iter().enumerate() {
            let arm = match i % 3 {
                0 => Arm::Melee(None),
                1 => Arm::Gun(FormId(0x900)),
                _ => Arm::Gun(FormId(0x901)),
            };
            let mut x = a_fighter(FormId(ids[(i * 5 + 1) % 8]), arm, Tactic::default());
            x.opened_fire = i % 4 != 0;
            f.insert(id, x);
        }
        let mut seats = Vec::new();
        seat(&f, &mut seats);
        let same = |f: &HashMap<u32, Fighter>, seats: &[Seat]| {
            for &me in &ids {
                assert_eq!(read(seats, me, f[&me].target), asked(f, me, f[&me].target), "asked by {me:#x}");
            }
        };
        same(&f, &seats);
        assert!(ids.iter().any(|&me| !read(&seats, me, f[&me].target)[2].is_empty()), "somebody is fired at");
        // A fight begun anew, as `fight` does it: taken out and put in again.
        let mut x = f.remove(&ids[4]).expect("a gunman");
        x.target = FormId(ids[0]);
        x.opened_fire = false;
        f.insert(ids[4], x);
        seat(&f, &mut seats);
        same(&f, &seats);
        // Its first shot.
        f.get_mut(&ids[4]).expect("still in it").opened_fire = true;
        seats.iter_mut().find(|s| s.id == ids[4]).expect("it has a seat").opened = true;
        same(&f, &seats);
    }

    /// #3224: a fighter whose target briefly leaves the drawn area (e.g. through a load
    /// door) or slips into `State::Lost` keeps its `Fighter` state and tactical timers
    /// within [`TARGET_ABSENT_GRACE`] instead of dropping and re-planning from scratch;
    /// past the grace window, on target death/removal, or back in `State::Normal` it drops.
    #[test]
    fn fighter_keeps_combat_plan_across_brief_target_absence_and_drops_past_grace() {
        let tactic = Tactic { cover_roll_in: 7.5, flank_in: 4.25, use_cover: true, ..Tactic::default() };
        let mut x = a_fighter(FormId(0xD6F51), Arm::Gun(FormId(0x100)), tactic);
        // Guard steps through door at t = 10.0s (still Combat, then Lost at t = 11.5s):
        // fighter stays alive in `f.fighters` and preserves its tactic timers & temper.
        assert!(keep_fighter_while_target_absent(&mut x, State::Combat, true, true, 10.0));
        assert_eq!(x.target_absent_since, Some(10.0));
        assert_eq!(x.crouched_since, None, "active crouch cleared while target is absent");
        assert!(keep_fighter_while_target_absent(&mut x, State::Lost, true, true, 12.5));
        assert_eq!((x.tactic.cover_roll_in, x.tactic.flank_in, x.tactic.use_cover), (7.5, 4.25, true));
        // Past TARGET_ABSENT_GRACE (10.0 + 5.0 = 15.0): dropped.
        assert!(!keep_fighter_while_target_absent(&mut x, State::Lost, true, true, 10.0 + TARGET_ABSENT_GRACE));
        // Reset grace: target dead/unpresent, untracked, or Normal all drop immediately.
        x.target_absent_since = None;
        assert!(!keep_fighter_while_target_absent(&mut x, State::Combat, true, false, 20.0));
        assert!(!keep_fighter_while_target_absent(&mut x, State::Combat, false, true, 20.0));
        assert!(!keep_fighter_while_target_absent(&mut x, State::Normal, true, true, 20.0));
    }

    /// A Securitron's launcher grenade (FalloutNV.esm `SecuritronGrenadeProjectile`:
    /// Missile, speed 2,000, gravity 1.5, range 10,000 [observed: PROJ DATA]) fired by a
    /// gunman goes up on the low arc and, flown by the engine's own step, comes down on
    /// the aim point; aimed along the line it dropped hundreds of units short. A shot
    /// gravity does not bend keeps the line exactly.
    #[test]
    fn gunman_lobs_a_gravity_round_onto_its_aim_point_and_fires_others_straight() {
        use fnv_combat::data::ProjectileStats;
        use fnv_combat::projectile::{ActorId, CombatWorld, Projectile, WorldHit};
        use fnv_combat::tuning::CombatTuning;

        /// Open air: nothing to hit, so the flight is the integrator's alone.
        struct Open;
        impl CombatWorld for Open {
            fn ray(&self, _from: V3, _to: V3, _ignore: &[ActorId]) -> Option<WorldHit> {
                None
            }
            fn actors_near(&self, _point: V3, _radius: f32) -> Vec<(ActorId, V3)> {
                Vec::new()
            }
        }
        const WORLD_GRAVITY: f32 = 686.7;
        let round = ProjectileStats { kind: Some("Missile".into()), speed: 2000.0, gravity: 1.5, range: 10_000.0, ..Default::default() };
        let ballistics = Some((round.speed, round.fall() * WORLD_GRAVITY));
        // The height of the flight where it has come `flat` units out from `from`.
        let height_at = |from: V3, dir: V3, flat: f32| -> f32 {
            let mut p = Projectile::spawn(&round, None, from, dir, Some(1), WORLD_GRAVITY, &CombatTuning::default());
            let out = |q: V3| ((q[0] - from[0]).powi(2) + (q[1] - from[1]).powi(2)).sqrt();
            for _ in 0..2000 {
                let before = p.pos;
                p.step(&Open, 1.0 / 60.0);
                let (a, b) = (out(before), out(p.pos));
                if b >= flat {
                    let t = ((flat - a) / (b - a).max(1e-6)).clamp(0.0, 1.0);
                    return before[2] + (p.pos[2] - before[2]) * t;
                }
            }
            panic!("the round never came {flat} units out");
        };
        let eyes = [0.0, 0.0, 150.0];
        // Level, down to a target's chest, up a slope, and near the launcher's 2,000 reach.
        for aim_at in [[0.0, 600.0, 150.0], [800.0, 900.0, 60.0], [0.0, 1500.0, 400.0], [-1400.0, 1400.0, 90.0]] {
            let (origin, aim) = gun_shot(eyes, aim_at, ballistics);
            let (straight_origin, straight) = gun_shot(eyes, aim_at, None);
            assert_eq!(origin, straight_origin, "the shot starts where it did");
            assert!(aim[2] > straight[2], "the arc goes above the line to {aim_at:?}");
            assert!((vec::len(aim) - 1.0).abs() < 1e-4);
            let flat = ((aim_at[0] - origin[0]).powi(2) + (aim_at[1] - origin[1]).powi(2)).sqrt();
            let lobbed = height_at(origin, aim, flat);
            assert!((lobbed - aim_at[2]).abs() < 2.0, "lobbed onto {aim_at:?}: comes down at height {lobbed:.1}");
            // Same heading, only pitched up.
            let (h_aim, h_line) = ([aim[0], aim[1]], [straight[0], straight[1]]);
            let cross = h_aim[0] * h_line[1] - h_aim[1] * h_line[0];
            assert!(cross.abs() < 1e-4 && h_aim[0] * h_line[0] + h_aim[1] * h_line[1] > 0.0);
            // The bug: along the line it falls well short of the aim point.
            let dropped = height_at(origin, straight, flat);
            assert!(aim_at[2] - dropped > 30.0, "straight at {aim_at:?} drops {:.0} units", aim_at[2] - dropped);
        }
        // Beyond the arc's reach (2,000² / 1,030 ≈ 3,883 units): thrown at 45°.
        let far = [0.0, 6000.0, 150.0];
        let (_, aim) = gun_shot(eyes, far, ballistics);
        assert!((aim[2] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
        // A shot gravity does not bend: exactly the old line from the eyes.
        let aim_at = [300.0, 900.0, 80.0];
        let to = vec::sub(aim_at, eyes);
        let line = vec::scale(to, 1.0 / vec::len(to).max(1.0));
        assert_eq!(gun_shot(eyes, aim_at, None), (vec::add(eyes, vec::scale(line, MUZZLE_AHEAD)), line));
    }
}
