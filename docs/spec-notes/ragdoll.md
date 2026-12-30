# Spec notes: ragdolls

Clean-room description in plain language. Tags: **[documented]** cites a public source,
**[observed]** was measured on the owner's install (FNV 1.4.0.525) with
`fnvtool collide ragdoll` over the eleven archives that hold meshes (collision.md lists
them), **[hypothesis]** needs verification, **[design]** is our own choice (ragdoll
behaviour is presentation of a death, like the rest of combat: docs/design/combat.md §1).

Block layouts are in `schemas/nif/havok.json` (re-expressed from niftools nif.xml, read as
documentation). Reader: `fnv_collide::ragdoll`. Physics: `fnv_phys::ragdoll`. In the game:
`engine/nvforever/src/ragdoll.rs`, `deaths.rs`.

## 1. Where a ragdoll lives

- A skeleton (`skeleton.nif`) carries a Havok **body** on some of its bones: the bone's
  node names a `bhkBlendCollisionObject` whose `body` is a `bhkRigidBody` with a shape
  (collision.md §1) [observed]. `characters\_male\skeleton.nif` has 18, all capsules, on
  the layer BIPED (8), stored with the motion system KEYFRAMED (6): `Bip01 NonAccum`
  (the pelvis), `Spine`, `Spine1`, `Spine2`, `Neck1`, `Head`, and per side `Thigh`,
  `Calf`, `Foot`, `UpperArm`, `Forearm`, `Hand`. Their masses add up to 81 [observed].
- A body lists **constraints** (`constraints`, block references) [documented: nif.xml
  bhkRigidBody]. A constraint names two bodies, `entity_a` and `entity_b`
  [documented: nif.xml bhkConstraintCInfo]. The constraint is listed by its `entity_a`,
  the body being attached; `entity_b` is the body it is attached to (towards the
  pelvis) [observed in the human skeleton; documented for the order: the GECK wiki page
  BhkRagdollConstraint, "the first is the rigid body you wish to attach and the second
  is the rigid body you wish to attach to"]. The human skeleton's 17 constraints make a
  tree rooted at the pelvis.
- 224 meshes have constraints: 1,823 bodies and 1,456 constraints. 73 are skeletons
  (51 named `skeleton.nif`, 957 bodies). The rest are ground models of armour, traps,
  hanging lights, gore, clutter skeletons [observed].
- Constraint blocks met: ragdoll 771 (63 wrapped in a malleable constraint), limited
  hinge 677 (80 wrapped), hinge 4, prismatic 3, stiff spring 1 [observed]. A
  `bhkMalleableConstraint` holds one constraint of another type and a `strength`
  (0.9 wherever skeletons have one) [documented: nif.xml; observed]. Two turret skeletons
  list a `bhkOrientHingedBodyAction` among their constraints; it is not a constraint and
  is left out [observed].
- Ragdoll Template files (`.rdt`), which override bodies and constraints per armour
  piece, are in §6. Not read: the RGDL record a body part data's `RAGA` names
  (combat-data.md).

## 2. Frames and units

- A body's frame is its **bone's frame** (for a bhkRigidBodyT, composed with the body
  transform, as for shapes, collision.md §4). Constraint pivots are points in the two
  bodies' frames in Havok units (× 7 × the node's scale for game units, collision.md §2).
  Placed by the bind pose, the two pivots of a constraint meet: the distance between
  them has a median of 0.004 game units over all 1,456 constraints, 0.010 over the 239
  on bodies with a body transform, and is under 2.6 units for 95 % [observed]. The larger
  gaps are bones whose bind pose differs from the pose the constraints were made in
  (the human arms: 1.1 to 2.2 units).
- The body's stored translation and rotation are its pose in the mesh root's frame when
  the file was made: in the human skeleton, translation × 7 is the bone's bind position
  to 0.01 units [observed]. They are not used to place anything.
- The rigid body info's `inertia_tensor` [documented: nif.xml bhkRigidBodyCInfo, three
  rows of four floats, the fourth column unused] is in kg·(Havok unit)², in the body's
  frame [observed: with 1 Havok unit = 7 game units = 0.1 m the human skeleton's head,
  hands and feet carry the moments of their shapes at their stored masses, as rapier
  works them out, and the thighs and calves the same about their short sides]. Elsewhere
  the stored moments are larger than the shape's: the pelvis 0.25 kg·m² about every axis
  (its shape 0.007), the lowest spine bodies 0.25 (0.04-0.06), the neck that of the head
  (0.018; its shape 0.0003-0.001), the thighs and upper arms 5-15 times their shapes'
  about their length [observed, `_male\skeleton.nif`, 2026-11-13].
- Constraint axes are unit vectors in the body's frame.

## 3. Constraint limits

### Ragdoll constraint (bhkRagdollConstraint)

Fields [documented: nif.xml bhkRagdollConstraintCInfo]: per body a `twist`, a `plane`
and a `motor` axis and a `pivot`; `cone_max_angle`, `plane_min_angle`, `plane_max_angle`,
`twist_min_angle`, `twist_max_angle` (radians), `max_friction`.

- In the bind pose body a's twist axis lies along body b's, and the plane axes likewise
  (dot products 0.94 to 1.00 in the human skeleton) [observed]. `motor` is
  twist × plane in both bodies [observed].
- The twist axis runs along the bone (the thigh's points down the leg) [observed].
- Reading of the limits [documented in outline: GECK wiki BhkRagdollConstraint: a twist
  range about the twist axis, "a cone of allowed movement, and a second set of cones
  (referred to as planes) to inhibit said movement"]:
  - **cone**: the angle between a's twist axis and b's is at most `cone_max_angle`.
  - **plane**: the angle by which a's twist axis leaves the plane square to b's plane
    axis, positive towards that axis, stays in [`plane_min_angle`, `plane_max_angle`]
    [hypothesis for the sign and for which body's axes]. Under this reading the human
    upper arms (b's plane axis points backwards; limits −1.31 to 0.09) swing 75° forward
    and 5° back, and the left thigh (plane axis to the right; −0.88 to 0.52) 50° outwards
    and 30° inwards; the opposite sign would give arms that swing backwards [observed
    values; the anatomy is the argument]. The bind poses do not settle it: 603 of 771
    are inside their limits with this sign, 601 with the other [observed].
  - **twist**: the turn of a against b about the twist axis stays in
    [`twist_min_angle`, `twist_max_angle`] [hypothesis for the sign].
- The right thigh's plane limits are symmetric (−0.52 to 0.52) where the left's are not
  [observed; an authoring slip by the look of it, used as stored].

### Limited hinge (bhkLimitedHingeConstraint), hinge

Fields [documented: nif.xml]: per body an `axis`, `perp_axis_in_*1`, `perp_axis_in_*2`
and a `pivot`; `min_angle`, `max_angle`, `max_friction`. `perp2` is axis × `perp1` in a
[observed].

- The hinge angle is the angle of a's `perp1` from b's `perp1`, positive about b's axis
  (towards b's `perp2`) [documented in outline: GECK wiki BhkLimitedHingeConstraint,
  perp 1 "defines the zero angle", perp 2 "the positive direction of rotation";
  observed: with this sign 635 of the 677 limited hinges have their bind pose inside
  their limits (2 % slack), with the opposite sign 579; all eight of the human
  skeleton's (knees 1.22 in −0.87..1.52, elbows −0.07 in −2.27..0) only with this one].
- A plain hinge has no limits.

### Prismatic (bhkPrismaticConstraint)

Fields [documented: nif.xml bhkPrismaticConstraintCInfo]: per body a `sliding`, `rotation`
and `plane` axis and a `pivot`; `min_distance`, `max_distance` (stored Havok units, scaled
to game units like pivots and spring lengths), and `friction` (read into `max_friction`
when `max_friction` is absent). The three axes form a right-handed basis `(sliding,
rotation, plane)` [documented: Havok prismatic constraint convention]; when `rotation` is
missing or collinear with `sliding`, `plane × sliding` supplies it [design].

- Body `a` slides along body `b`'s `sliding` axis without rotating relative to body `b`,
  with `(pivot_a − pivot_b) · sliding_b` kept within `[min_distance, max_distance]`
  [documented: nif.xml field names; design for sign convention].

### Others

- Ball and socket: two pivots. Stiff spring: two pivots and a length.
- `max_friction` on skeleton constraints is 100 (590), 20 (164), 40, 2, 5, … [observed].
  Its unit is not known [hypothesis: a torque in kg·(Havok unit)²/s², so 100 on the human
  skeleton is 1 N·m; §4 holds it as joint friction, #2083].
- Bodies: `linear_damping` 0.1 (most) and `angular_damping` 0.05; friction 0.3 (847 of
  957), up to 10 on a few (the human pelvis); restitution 0.8 [observed]. The GECK wiki
  says of restitution "near nonfunctional in New Vegas" [documented: Ragdoll Template].

## 4. What NVForever does [design unless tagged]

[design] When writing the pose from physics, work out intermediate world
transforms only for body bones and their ancestors, in skeleton order.
A missing shape still takes its animated local transform. The usual scene
walk then places every child, including attachments and fingers.
`NVF_RAGDOLL_PATHS=0` restores the full intermediate walk.

**When.** An actor that dies becomes a ragdoll at once when its skeleton has at least
two bodies and a joint and the physics cell under it is loaded: its animation stops and
the bodies start at the bones' current poses. A dead actor whose ground is not loaded, or
that is already dead when it is drawn, shows the death pose as before (combat-rules.md)
until the ground is there, then its ragdoll starts from that pose. Skeletons without a
ragdoll keep the earlier presentation. [hypothesis: the original also drops placed
corpses when their cell loads.]

**Killed out where physics does not reach** (#9144). Outdoors physics is loaded in the
player's square and one ring around it (`nvf_play::phys::cells::RADIUS`, an engineering
choice), while actors are drawn and shot in the wider loaded grid. A corpse the death
handling left to its ragdoll (its ground read as loaded) that `ragdoll::start` then finds
with no physics under its first body is laid down while it waits
(`ragdoll::waits_unloaded`) [design, #9144]: its death pose from its first frame, or on its
back about its feet, as a corpse without a ragdoll is shown (below). Once physics loads
there its ragdoll is built from that pose, as for any corpse the death handling laid out.
One its ragdoll already posed (set aside where it lay) or that has a resting pose to be put
back in is left as it is. Logged once as `ragdoll: actor <id>: no physics under it at (x, y,
z) yet; shown dead without its ragdoll until it loads: <how>`, counted at exit (`ragdolls:
<n> fresh corpse(s) laid down while they waited for physics under them`). Before, such a
corpse kept the pose it died in, standing, until the player came within a square of it
[observed: player report R-GUZKVBD6, 0.10.0: a sentry bot killed 6,942 units off had no
`ragdoll:` line and stood]. Why the death handling read that corpse's ground as loaded is
not confirmed [hypothesis: `deaths.rs` asks about the cell under the actor's root, `start`
about the cell under the ragdoll's first body, a few units apart, and a square kept loaded
by the hysteresis can drop in between]. What the original does with a corpse killed this
far off: observer check 9144-far-kill-falls.

**Bodies** (`PhysWorld::add_ragdoll`). One dynamic body per ragdoll body with the stored
shape (scaled by the actor's scale), mass, inertia tensor (§2; actors' ragdolls, since
2026-11-13, below; a Ragdoll Template's mass scales it; without a usable one rapier's from
the shape) and damping; friction capped at 1; no bounce;
continuous collision detection. Colliders carry `Owner::Actor` on DEAD_BIP with the body
part (BPTD index) of their bone, so shots, the crosshair and **Search** find the corpse
on its ragdoll; the actor's kinematic hit volume is removed while the ragdoll is in the
world. Blasts reach the corpse by its ragdoll's bounds and bodies instead
(`PhysWorld::ragdoll_bounds`, `ragdoll_body_centers`; combat-rules.md §11, #2346) [design].

**Joints.** Body 1 is the constraint's b, body 2 its a; the joint frames are
(twist, plane, twist × plane), (axis, perp1, axis × perp1) or (sliding, rotation,
sliding × rotation) at the pivots.

- Ragdoll → a ball joint limited about x to the twist range, and two more joints between
  the same bodies, no axis locked, each limiting one angle between two axes with rapier's
  coupled angular limit (a single row along the axis that turns one onto the other): the
  **cone** (a's twist axis from b's, at most `cone_max`) and the **plane cones** (a's
  twist axis from b's plane axis, π/2 − `plane_max` to π/2 − `plane_min`), §3's readings
  in every direction (`fnv_phys::ragdoll::cone_joints`, since 2026-11-13).
- Limited hinge → a revolute joint with the angle range; hinge → without.
- Prismatic → a prismatic joint along x (`LOCKED_PRISMATIC_AXES`: all three rotations and
  both transverse translations locked) limited on `LinX` to `[min_distance, max_distance]`
  with velocity damping (`JOINT_DAMPING`) on the free sliding axis; the stored `friction`
  is decoded but not applied: its unit is not known, and read as a force the way the
  angular friction below is read as a torque it holds a light slider still [design]; the
  limits are scaled by body `b`'s unit, the frame they are
  measured in [hypothesis: the unit of a pair of unequal scales is not documented]; when
  `max_distance − min_distance < 1e-4` (zero-width or inverted limits), all six axes are
  locked (`LOCKED_FIXED_AXES`) at the midpoint offset along body `b`'s sliding axis;
  degenerate axes fall back to a ball joint [design].
- A range of zero width locks the axis (the human neck's twist). Twist and hinge limits
  are kept within ±3 radians (none of the human skeleton's comes near).
- **Why the stored inertia and the cone joints** [observed 2026-11-13; the owner's hand
  test of 2026-11-11 saw ragdoll limbs twisted into impossible poses]. A scratch program
  on `fnv_phys` (not kept) dropped the human skeleton 50 times from random tilts,
  headings, heights and shoves onto flat ground, shoved it again 1.5 s later as a
  critical hit would (600-1200 units/s on the head, 400-800 on another body), settled it
  from 6 s and held it at rest at 8 s, measuring every joint against its stored limits
  (§3's angles). Before, with rapier's inertia from the shapes and the cone and plane
  limited about the twist frame's y and z axes apart (a box), the worst joint per drop
  at rest was on average 51° (60 steps a second), 46° (120), 45° (160) and 39° (240),
  with one joint more than 20° out in 44, 39, 42 and 34 drops of 50; the head on the
  neck (turned round about its twist axis or bent back), the pelvis's joints to the
  thighs and the spine and the shoulders went furthest (up to 147°). With the head cut
  off before the shove: 30° and 14° (60, 160). The stored inertia alone: 5.4° and 4.6°
  (cone joints alone: 64° and 46°); both: 2.3° (60), 0.1° or less (120, 160, 240), cut 0.8° and
  0.0°, no drop more than 20° out above 60 steps a second. At 60 two drops of 50 still
  lay with a joint over 20° out (an elbow bent back 50°, held so for 6 s [hypothesis:
  the forearm pinned under the body]). Just after the hard shove a joint still opens
  past its limit for a moment (mean worst 9° at 60, 3° at 160) and comes back. Test:
  `joints_hold_their_limits_through_hard_shoves` (a made-up figure of a person's
  proportions with stored moments), `a_ragdoll_joint_holds_its_cone_in_every_direction`.
- **Friction** (an actor's ragdoll, since 2026-12-13, #2083). Every free angular axis of
  a joint holds the constraint's `max_friction` as a friction torque
  (`fnv_phys::ragdoll::joint_friction`: `max_friction` × (0.1 m × actor scale)², so the
  human skeleton's 100 is 1 N·m [hypothesis for the unit, §3]): a stiff motor towards no
  relative turn (`JOINT_FRICTION_STIFFNESS`) whose force is capped at that torque. A limb
  whose weight turns its joint harder (an arm held out, a falling body's limbs) still
  turns, slowed by the friction; a small steady push (a contact, the ground under a round
  body) is held. A joint without stored friction, and every joint of a placed object (a
  swinging trap), is damped instead (`JOINT_DAMPING`, 6 per second) so limbs do not
  swing like chains. `strength` is not used.
- **Why friction** [observed 2026-12-13, a scratch program on `fnv_phys` with the shipped
  `_male\skeleton.nif`, not kept: 50 drops on flat ground from random headings, tilts up
  to 0.6 rad, heights up to 20 units and sideways speeds up to 100 units/s, counted by the
  calm rule below]. With the damping alone only 7 of 50 (60 steps a second; 9 at 120)
  were calm by 3 s, the crowded time limit; the last body moving was the head in 22, at
  0.7-1.2 rad/s with the trunk still, and 37 heads lay turned to their twist limit (±0.70).
  The head is an almost round capsule (radius 7.7, 1.1 long): it rolled on the ground about
  its own axis (with no twist limit it turned 3 rad, half a turn) and then rocked along its
  cone's rim. Not the cause: the neck's limits (its bind pose lies 0.23 rad outside its
  cone; with actors' joints that start outside their limits built free, 12 of 50 were calm
  by 3 s and the last body moving was the neck in 15), the
  damping's strength (2, 6 or 20), the bodies' own damping, twice the solver iterations;
  without the damping motors at all the heads still rolled (42 of 50 at the twist limit).
  With the friction: 24 of 50 calm by 3 s (25 at 120), the head last in 4, 15 at the twist
  limit; the corpses' spread (median 102 units across), the hands' and feet's reach from the
  pelvis (median 38 → 39 units) and the worst joint at rest (90th percentile 0.8° → 1.0°)
  are as before. Tests: `joint_friction_holds_a_light_limb_and_lets_a_heavy_one_fall`,
  `a_dropped_person_comes_to_rest_by_itself` (a made-up person: 7 of 16 calm by 3 s
  before, 11 after).
- Tests (`crates/fnv-phys/tests/ragdoll.rs`) hold an arm on a hinge and on a ragdoll
  joint under gravity and check it stops at the stored limit on the side §3 says.

**Contacts.** With terrain, references and other ragdolls. Not with characters: the
player walks through corpses as through hit volumes. Two bodies of one ragdoll collide
only when no constraint joins them and their shapes are more than 1 unit apart in the
bind pose (an arm lies on the chest, not in it; neighbours that overlap by construction
do not fight their joints). Explosions push ragdoll bodies like other loose bodies.

**Contacts kept between steps** [design, 2026-12-26]. A pair of a ragdoll collider and
anything else that has barely moved since its contacts were last worked out keeps those
contacts for the step, as rapier lets every pair of other loose bodies (contact recycling,
`vendor/rapier3d/README.nvforever.md`). Before, no such pair ever did: rapier works out a
pair with a hook anew in every step, and every ragdoll collider has the contact filter
above. So each limb of each moving corpse was tested against the terrain, the meshes and
the corpses it lay on 60 times a second, also in the second or two it lies nearly still
before it is held at rest.

- What stays: the filter is asked for every pair in every step, and a pair it refuses
  loses its contacts in that step (a reference set to pass through its corpse, a limb let
  through furniture). A limb beyond a wall or a floor (below) is worked out in full in
  every step, and so is every pair while the world holds a living actor's rig for a code
  mod (its contacts are read as they are). A limb in free fall or thrown moves farther in
  one step than a pair may be kept for, and is worked out as before.
- What differs: a slow limb's contacts are worked out anew once any point of it has moved
  3.5 units against the other shape outdoors (1.4 units indoors: the smaller of rapier's
  0.05 m and the contact prediction distance) or the limb has turned 11.5°, not in every
  step. In between, the contact points ride with the bodies and the solver corrects their
  distances from the bodies' poses, as for a crate or a can lying on a mesh. Against the
  terrain and other fixed things the way the limb may go in the coming step is counted
  in, so it reaches nothing its last full test did not see. What reads a pair's contact
  points between two full tests (the ragdoll probe's depths, `free_parted_limbs`) reads
  them as old as that.
- `NVF_PHYS_RAGDOLL_PAIR_REUSE=0` is the old way (`fnv_phys::ragdoll::reuses_pairs`;
  tests `crates/fnv-phys/tests/filtered_pairs.rs`).

**Corpse against corpse** (#910). Two *small* ragdolls of different actors pass
through each other [design; hypothesis: whether the original lets corpses pass through
each other is not known]. Small means the bind-pose shapes, actor scale included, fit
in a 64-unit box (`fnv_phys::ragdoll::SMALL_RAGDOLL_SPAN`): rats, geckos, radroaches,
bloatflies, mantis nymphs [hypothesis: sizes not measured creature by creature]. A small
corpse still meets the terrain, references, loose objects and every bigger corpse, and
two big corpses (people, dogs and up) still pile up, so no visible sinking where the eye
would notice it. Why: a heap of 20+ small corpses in one spot made the solver work on
their contacts for the 3 s before they are held at rest. Measured (test
`small_corpses_pass_through_each_other_big_ones_pile_up`, 25 three-ball chains dropped
on one spot, 3 s): 61 touching pairs between corpses at the peak and 0.38 ms a step
before, 0 pairs and 0.09 ms a step after; the same chains at 3× size (84 units) keep
colliding (57 pairs at the peak).

**Hits.** A shot or melee blow on an actor sends a shove (`nvf_play::combat::ActorPush`):
the ragdoll body nearest the hit point gets an impulse there along the shot (140 units
per second for a shot, 220 for a blow, × 1.6 for a power attack). The killing hit's shove
is the ragdoll's first.

**Bones.** Every frame the bodies' poses are written to their bones: while the ragdoll
moves, each body drawn between its poses before and after the last physics step, by the
share of a step the clock has gone since (physics.md §5.2; the pose before the step is
the one the physics world kept, so a frame that ran several steps draws it exactly).
Bones without a body (fingers, clavicles, twist bones, the weapon node) keep the pose they
died in under their parent. The actor's own transform stays where it died.

**Rest.** A ragdoll is at rest when the physics engine puts its bodies to sleep, or when
its bones all stay under 12 units per second and 0.6 radians per second for 1.5 seconds
(joints resting on their limits can keep a corpse creeping below what the eye sees). The
speeds are each bone's net motion over windows of 0.25 s (how far it moved and how far it
turned from the window's start to its end, over the window's length), not the bodies'
velocities [design, 2026-10-21]:

- [observed 2026-10-21] Dropping the human skeleton's ragdoll (`_male\skeleton.nif`, 18
  bodies) 100 times on flat ground from random heights, tilts, headings and starting
  velocities (a scratch program on `fnv_phys` with the shipped skeleton, not kept), the
  velocity rule set 77 of them at rest within 20 s; the other 23 had a body (most often
  a forearm, hand, upper arm or the neck) whose velocity flipped from step to step at up
  to 8 radians per second, while over the next whole second no bone moved more than
  1.4 units or turned more than 0.14 radians. Read as net motion over 0.25 s windows all
  100 came to rest, in 3.2 s on average and 8.5 s at most. Neither turning off the
  self-collision pairs nor doubling the solver's iterations nor changing the joint
  damping stopped the shiver [observed, the same program].
  [hypothesis] The shiver is the solver alternating between a ground contact and a
  joint limit (or the damping motor) on a light body; the hold at rest ends it.
- The dead player's ragdoll (smoke `death-cam-first`, `death-cam-third`) was one of
  these: on main it failed to rest in 2 of 2 runs, its left forearm and upper arm
  breaking each calm spell at up to 9.7 rad/s while the trunk lay still; with the window
  rule it rested 4.4 to 7.7 s of game time after the death in 6 of 6 runs (3 of each
  scenario) [observed 2026-10-21].
- **A short bone may turn faster** [design, #9261]. A bone that turns faster than 0.6
  radians per second is still calm while no point of its shape moves 12 units per second:
  its speed plus its spin times its reach, the distance from the bone to its shapes'
  farthest point (`PhysWorld::ragdoll_reach`). 0.6 radians per second is 12 units per
  second at the end of a bone reaching 20 units and 3 at one reaching 5, so the flat limit
  held a small creature to a quarter of the motion a person is allowed. [observed: smoke
  `mantis-egg-spawn`, #9261] mantis nymphs' calm spells were ended by antennae and arms
  turning at 0.7-1.5 radians per second while they moved a unit per second. `CALM_QUIET`
  below scales with the reach in the same way.
- **Going nowhere** [design, #9261, #8921]. A corpse is calm at once when for 1.5 s no
  point of it has been 8 units (`NOWHERE`) or more from where it is now, at the ends of the
  windows, however fast it shivered there and back. The calm rule lets a bone drift 18
  units in that time.
- Measured on a made-up insect of 18 small bodies (`crates/fnv-phys/tests/ragdoll.rs`,
  `a_small_insects_corpse_comes_to_rest_whatever_its_antennae_do`): of 96 drops 8 were
  never calm within 8 s by the flat limits; with both rules all were, 95 within 4 s and one
  after 6.25 s.
- The rule is code of its own (`crates/fnv-phys/src/ragdoll/calm.rs`), so the tests on
  made-up corpses are judged by what the game runs. A car wreck keeps the flat limits.
- A ragdoll still moving at exit logs its fastest bone's speed and spin over the last
  window, the longest it stayed calm, and the bones that ended its calm spells (how
  often, and how fast).

At rest it is **held** (`PhysWorld::set_ragdoll_at_rest`): its bodies become fixed, so it
lies still, costs nothing, and still stops rays and loose objects. A hit's shove or a
blast within reach makes it a ragdoll again. Roused by a hit's shove alone it moves for
at most 1 s before it is held again (`MAX_AWAKE_SHOVED`), not 3 s: a shot's shove has
fallen back within half a second [design: owner-review item 51, 2026-11-08; a cost guard
for battles, where corpses are shot again often]. Walking into it or rolling a barrel onto it
does not.

**Time limits and the settle** [design, 2026-11-11]. A ragdoll still moving is held at
rest at the end of a time limit (`engine/nvforever/src/ragdoll.rs`), counted in game
seconds of physics since it started or was roused, so it lasts as long at every physics
rate. Under a slowed clock (VATS, a kill camera) the limit does not count, no settle
starts and one settling moves on freely; only the physics engine's own sleep and the calm
rule (held at once, no settle) set it at rest, so a corpse moves on, slowed, through the
whole slow motion and settles once the clock is back [design: the owner, 2026-11-11]:

| What set it moving | Limit | Settle (its last part) |
|---|---|---|
| A death, a knockdown, a blast, a drop from the grab, among the 4 youngest moving (`FULL_TIME`) | 8 s (`MAX_AWAKE`) | 2 s |
| The same, beyond those 4 (`MAX_AWAKE_CROWDED`) | 3 s | 0.75 s |
| A hit's shove on a corpse at rest (`MAX_AWAKE_SHOVED`) | 1 s | 0.5 s |
| In water (`MAX_AWAKE_IN_WATER`) | 30 s | 2 s |
| Calm for 1.5 s (above) | then | 0.5 s; none when its bones all stayed under a quarter of the calm limits, 3 units/s and 0.15 rad/s, over the last window (`CALM_QUIET`) |
| Calm for 0.75 s under the 3 s limit (`CALM_TIME_CROWDED`) | then | the same |

A corpse under the 3 s limit of a crowd settles after 0.75 s of calm, three windows, not
1.5 s [design, 2026-12-26; `NVF_RAGDOLL_CROWDED_CALM=0` is the old way]. Its fall takes
about a second, and 1.5 s of calm after it did not fit before the settle that ends the
3 s begins at 2.25 s. What differs: such a corpse, its bones
all under 12 units/s and 0.6 rad/s for 0.75 s, begins the same 0.5 s settle up to 0.75 s
sooner (or is held at once when under 3 units/s and 0.15 rad/s). The 4 youngest moving
corpses, a corpse in water, one roused by a shove and slow motion are as before.

While it **settles** (`PhysWorld::settle_ragdoll`) its bodies' damping rises from their
own to 15 a second more (`SETTLE_DAMPING`), on linear and angular velocity, along the
settle; free motion left at its end is about `exp(-15·T/2)` of what it was (2 % after a
0.5 s settle), and only then are its bodies fixed. [observed 2026-11-11, smoke] Chet's
ragdoll still rolling at 22 units/s and 2.6 rad/s when its settle began was down to
0.7 units/s and 0.09 rad/s when held (`sever-chet`). A turn the joints and contacts drive
anew every step keeps most of its speed (rapier damps once a step, after the solve):
mantis nymphs' antennae and legs were held turning at 0.3-3 rad/s, a hand at 0.15 rad/s;
raising the joints' damping motors during the settle did not change that. That shiver is
#2083's; since 2026-12-13 an actor's joints hold their stored friction (§4 Joints), which
holds such a creep instead of slowing it. A hit's shove or a blast that strikes
it ends the settle and it moves again (a shove: 1 s). Before 2026-11-11 a ragdoll was held
3 s after it started with no settle, and one still moving stopped dead: in the 50-a-side
battle 53 of 58 fresh corpses were held while still moving, most with a neck or head
turning at 0.7-3 rad/s [observed, frame-rate-audit.md §5]. The owner saw it: "when you
kill somebody, their head can roll and suddenly stop because the physics calculation
stopped" [observed, 2026-11-11]. A severed head is the cut-off body of its corpse's
ragdoll (`PhysWorld::cut_ragdoll`), so the same limit held it. Gore pieces
(`fnv_phys::gore`) have no limit: they stop only by the physics engine's own sleep, once
their farthest point moves under 0.05 m/s (3.5 units/s) for 0.5 s [documented: rapier3d
0.36.1 `RigidBodyActivation`].

Why 4 and 3 s: a heap of corpses that never calms costs the solver for as long as it
moves (mantis nymphs at the player's feet, frame-rate-audit.md §2), and at the battle's
peak 6-7 ragdolls moved at once; the youngest 4 are most likely the ones just killed in
view [engineering choice].

**Limbs beyond a wall or a floor (2026-12-25).** An actor that dies beside a wall has a hand
through it, one on a thin floor its feet a little under it, and a limb flung hard is through a
board before the next look. Rooms and rocks are sheets of triangles without an inside: from the
moment a limb's middle is beyond the sheet, contacts hold it there, and the corpse comes to rest
with an arm in the wall. So, while a corpse moves (`crates/fnv-phys/src/ragdoll/sides.rs`)
[design; what the original does about it is not known]:

- 15 times a second the way from each body's middle over the joint's pivot to the next one's is
  looked at for a fixed surface that lies between them, from either end. Corpses at rest, and a
  reference the corpse passes through anyway, do not count.
- The bodies parted from the heaviest part of the corpse are its **astray** limbs
  (`PhysWorld::ragdoll_astray`). Until none is left, looked at every step, each is drawn back over
  the surface at 150 units/s at least (`BACK_SPEED`), and no fixed thing's contact pushes it the
  other way, nor the solid it is in any way but back: a wall's box pushes a low arm down into
  the floor. The floor stays solid to an arm in a wall.
- After 1.5 s in all (`LONGEST`) the corpse is let be: something holds the limb there. One laid at rest
  so is logged: `ragdoll: actor <id> is held at rest with N bodies beyond <whose surface>`.

It goes by the same switch as the loose items' rules, `NVF_PHYS_SIDES=0` (physics.md §5.6).
See `hands_in_a_wall_and_feet_in_a_floor_come_back_into_the_room`.

**Limbs held off their joints (#8921).** A person killed against a shelf can have an arm
or the head on the other side of a thin board from the body it is jointed to: the pose it
died in is partly in the furniture, or the fall drives it there. The joint draws the two
together, the board pushes them apart, and the corpse shakes for as long as it moves.
Reproduced on a made-up person and shelf, both on a floor that is a reference as the shelf
is (`a_corpse_against_a_shelf_comes_to_rest`, 200 deaths against or partly in it): with the
game's calm rule 176 were calm within 8 s. In some of the others joints stood parted by up
to 25 units and the head turned by up to a few tenths of a radian from frame to frame
[synthetic measurement; that this is what the player's report shows is a hypothesis: no
raider at a shelf has been run].

So, each calm window, a joint parted by more than 4 units (`PARTED`) at two windows' ends in
a row frees bodies of the fixed references that touch either of its two
(`PhysWorld::free_parted_limbs`) [design]: the one farther from the trunk, and the one
touched, pass through that reference from then on. A reference that only holds a body up
(it pushes within 60 degrees of straight up, `SQUARELY`) stays solid, so a limb does not
sink into the floor it lies on, unless the target pivot lies at least 3 units behind it [design] and it pushes against the pull or lies
between the joint's two pivots (a shelf's board). The trunk (the ragdoll's first body) never
passes through anything, so a corpse cannot fall through a floor; terrain and loose objects
stop a freed limb as before. With it 193 of the 200 were calm, none was freed of the floor,
and 2 ended under its 2 units thick box, as 2 did with no limb freed (the fall drives them
through). An arm behind a wall, on the floor like the rest of the body, comes back through
the wall and stays on the floor
(`an_arm_behind_a_wall_comes_back_and_stays_on_the_floor`). Since 2026-12-25 a limb is drawn
back over the board first (above), and nothing is freed meanwhile. The log line is
`ragdoll: actor <id>: N bodies held off their joints by fixed references pass through them
now`; N counts each body once per reference.

[design] The gap was measured wrongly: the pivots, which are in the bodies' frames,
were taken to be in the bones'. For people the two are the same. Of a creature or a robot whose
bodies are turned against their bones (Securitrons, turrets, giant ants, many others) every
joint looked parted, and the corpse was let through whatever it touched
(`a_creature_whose_bodies_are_turned_against_their_bones_is_freed_of_nothing`).

Not covered: a trunk that itself starts inside a thin board (a living actor's capsule keeps
it out of furniture), or a corpse that starts half through a floor, which shake to their
time limit as before; and one reference that is wall and floor in one: a limb freed of its
wall is freed of its floor too.

**Corpses in a crowd (#2083).** A lone figure dropped in a test comes to rest by
about 1.2 s, but in the 50-a-side battle (upstream main 1790ab94a, 180 s) 65 of 101 rests
were held still moving: 32 at 1 s (shoved corpses, by design) and 9 at the 3 s crowded
limit, the fastest bone more often a hand (22) than the head (14) [observed: a battle-50
run of 2026-11-16, logs private]. [hypothesis] What differs in a crowd is contacts (a
corpse on a corpse, on a loose object, on uneven ground) or hits on corpses still moving
(stray shots keep pushing one without restarting its clock).

**The probe.** With the test aid `NVF_PLAY_TEST_RAGDOLL_PROBE=1` each ragdoll set at rest
logs a `ragdoll probe:` line (`engine/nvforever/src/ragdoll.rs` `probe`); without it none
of this runs. The line gives how it came to rest (`slept`, `held still`, `held calm after
settling`, `held moving at its time limit`, `held calm at its time limit`, `held calm in
slow motion`), what woke it (`fresh`, `fresh crowded`, `shoved`, `in water`), seconds
awake against its limit, its calm and longest calm, the frames a hit struck it while
awake (the killing or rousing shove counts), its fastest-moving and fastest-turning bones
over the last calm window, the bones that broke its calm spells, and what the whole
ragdoll and its fastest-turning body touched as its settle began and when it was held
(`PhysWorld::ragdoll_contacts`: active contact pairs by kind, terrain, fixed references,
loose references, moving and resting ragdolls, its own bodies, other, each with its
deepest overlap, the other corpses and the references touched). The exit's `ragdoll probe
summary` counts rests by how and wake, with how many were hit again while awake (more than
one hit; a corpse killed without a shove, by `killall`, a blast or a script, and hit once
later is not counted, so it undercounts) and how many touched another corpse or a loose
object as their settle began. Smoke `ragdoll-probe-battle-50` (the battle) and
`ragdoll-probe-block` (nine corpses falling together with no shooter left, the town's
residents falling alone) run it.

What the probe found [observed: both scenarios, one run each, 2026-11-17, logs private]:

- **Holds at the time limit split into still moving and calm by then.** A ragdoll whose
  settle began at its time limit was counted as held still moving whatever it did during
  the settle. In the battle 56 of the 90 such holds had a last calm window under 12
  units/s and 0.6 rad/s (`CALM_SPEED`, `CALM_SPIN`): 33 were already that calm when the
  settle began (calm for less than 1.5 s, so no calm settle), and 23 calmed during it, under
  the settle's own damping (`SETTLE_DAMPING`), not by themselves; 5 of the other 34 went the
  other way during the settle. In the block 6 of 12 were calm by then. They are now logged
  as `ragdoll: actor <id> held at rest calm at its time limit …` and the exit report gives
  the holds at the time limit as a sum, `N held at their time limit after settling: M still
  moving, K of them crowded to 3 s, and J calm by then` [design, #2083]. When ragdolls are
  held is unchanged, so `held at rest still moving` fell from 90 to 34 in the same run with
  nothing behaving differently: a before/after against an older build compares N (M + J),
  not M.
- **Hits are a small part.** Of the 34 still moving in the battle, 26 were shoved corpses at
  their 1 s limit (`MAX_AWAKE_SHOVED`), 23 of them hit no more than the once that roused
  them; 5 of the 8 fresh ones had been hit again. In the block nothing was hit and 6 of 12
  were still moving at the 3 s crowded limit.
- **What keeps them moving** is a light end bone turning 0.7-4 rad/s with the trunk all
  but still (head 11 of 34, a hand 10, a foot 8), the shiver described above; another
  corpse (moving or at rest) was touched by 7 of the 8 fresh ones. In the block the fast
  ones (60-90 units/s when held) lay draped over fixed references (trunk 40-63 units over
  their lowest bone, no terrain contact) overlapping them 2-4 units deep (6 under a calm
  one), while their terrain contacts showed no overlap [hypothesis: limbs that started
  inside the object, or a shape whose Havok shell is not a contact skin as the terrain's
  is (`TERRAIN_SHELL`); the probe now names the references touched, `refs [...]`].
- [hypothesis] The 3 s crowded limit is shorter than a fresh corpse in a crowd needs to calm
  by itself (a lone figure ~1.2 s, plus its settle). The 1 s shoved limit is the owner's
  (owner-review item 51: a shot's shove has fallen back within half a second), a different
  case from a fresh drop; 26 shoved corpses were still turning a head or hand at it. The 3 s
  crowded limit and `FULL_TIME` are an engineering choice (a cost guard, frame-rate-audit.md
  §5). Neither changed; whether to raise one is in owner-review.md (#2083).

**Joint friction in the crowd** [observed 2026-12-13: `ragdoll-probe-battle-50` and
`ragdoll-probe-block`, three runs on a build of upstream main 6f0181f67 and two with the
joints' friction (§4 Joints), logs private]. The battle's fresh corpses (the wake `fresh`
or `fresh crowded`) that came to rest by themselves (slept, held still or held calm after
settling) went from 37 of 64, 47 of 62 and 45 of 63 (68 %) to 55 of 60 and 57 of 68
(88 %); those held at their time limit from 32 % to 12.5 %; their mean time awake (with
their settle) from 4.0-4.7 s to 3.7 s, and those awake under 3 s from 6, 4 and 1 a run to
18 and 20. In the block (nine troopers falling together, the town alone) 17 of 48 came to
rest by themselves before, 18 of 32 after. On main the head or neck was already rarely the
bone still turning at a hold (3 of the 60 battle holds of fresh corpses turned it at 0.6
rad/s or more: 0.67, 1.06 and 4.32), so most of the gain is in corpses calming before their
limit at all. The battle scenario now holds it: at least 12 fresh corpses awake under 3 s.

**Memory.** The bone poses of a ragdoll at rest are remembered by reference. A ragdoll
whose ground unloads, or whose actor is no longer drawn, leaves the world and is
remembered the same way; put back later it is held in that pose. Saves keep it for
the dead (the engine's part `corpses`, [save-load.md](../design/save-load.md)): the pose, and
whether the body was still falling, which then goes on after the load. A corpse whose reference a script disables or deletes
(ravens do) leaves the world and is forgotten.

**Lying still on the return** (#10151, 2026-12-27) [design; which of the causes the reported
jump had is a hypothesis]. A corpse with a resting pose is drawn in it from its first frame
(`ragdoll::lie_still`), whether or not the physics there has loaded; before, it lay in its
death pose or on its back till its ragdoll was put back, and jumped. A loaded save, which had
no poses, ran every ragdoll again. A creature that settles from its record's pose (`XRGD`)
does so once and then keeps the pose it came to rest in. Behind a seamless door drawn ahead
the ragdoll waits until the player is through. These still move: a body taken away while it
fell, one a script moves, one struck, blasted or grabbed, and one with nothing within 100
units under any body of its trunk (no terrain, collision or water; asked as it is put back, once
the cells within that distance are loaded; not of a pose from the records, which may hang).

**Guard.** A corpse more than 150 units under the terrain is put back 20 above it, at
most three times. Each body is measured against the terrain at its own x, y, and the lift is
the most any one body needs to be 20 over what stands there (`fallen_parts`, `rise_over` in
`engine/nvf-play/src/phys/sinking.rs`) [design, #9270]:
- Only the trunk's bodies make the corpse fallen: those the joints dismemberment did not cut
  still hold to the heaviest body (`fnv_phys::ragdoll::cut_parts`). A severed head is still a
  body of the ragdoll, and it can roll far down a slope.
- A severed part that itself went more than 150 under its terrain is put back alone, 20 over
  its ground and stopped (`PhysWorld::raise_ragdoll_bodies`; `ragdoll: actor … a severed part
  of it under the ground at …`), at most three times a corpse. The corpse is not built again,
  no lift of it is counted and its time limit runs on: a part that still falls after that is
  left alone, and the limit holds it with the rest. Not while the player holds the corpse.
- A severed part under the ground of a corpse at rest stays there, also when the corpse is
  put back at rest (its ground loaded again, a save loaded): lifted, it would start the whole
  corpse awake. It comes up only when the corpse starts awake for its trunk's sake (lifted, or
  nothing left under it; a severed part carries nothing).
- A corpse at rest is measured once, in the pose it came to rest in or was put back in, when the
  cells all its bodies lie in are loaded; and again when something moves it.
- What stands on the terrain is the ground for every body, also one over the terrain but
  under that surface: the pose a corpse is put back in may be one stuck in a road deck
  (#6651), and it comes out on top.
- A fixed floor under a body deep under the terrain (a tunnel) does not stop the guard, though
  it stops the lift at the start (physics.md §4.3). The check there
  (`PhysState::supported_below`) finds any fixed collision within 100 units below, and the
  buried part of a rock or a foundation is one: a corpse that did fall and came down on it
  would stay under the ground, and this guard is the last to catch it.
- The set-down of a falling pose (below) and the lift of a pose that would start under the
  terrain (physics.md §4.3) work the same way, part by part. An uncut corpse is one part.
- Without terrain (indoors) there is no guard.

Before, the lowest body of all was compared with the terrain under the first one. Barton
Thorn (0x00157C8F), beheaded on a ridge south of Goodsprings, was read as fallen four
times in 2.1 s at the same place, `fell through at (-68547, -20138, 8072), terrain z 8223`,
and left in his death pose in the air [observed: player log, issue #9270]. The land falls
there by about 0.4 units a unit south-east: it is 8,225 high at that x, y and first as low as
the logged 8,072 about 460 units further down [observed: `fnvtool phys cell --ray`]. No corpse
is that long, so the lowest body was most likely his head lying down the slope [hypothesis:
the log does not name the body].

**Flung, torn, left in the sky** (#6140, 2026-12-07). A player's report: a Giant
Radscorpion killed by a grenade on a steep slope, started 75 units inside it with four
limbs cut off in the same frame, jumped about 1,400 then 3,700 units between three
"fell through" lifts, left its loaded ground and, when that loaded again, was laid at rest
in the air in a torn pose (trunk 3,097 units over its lowest bone) [observed: report
log]. What changed, from reading the code [hypothesis for the cause of the jumps]:
- A ragdoll taken out to be built again (its ground unloaded, a lift, its actor no longer
  drawn: `PhysWorld::set_ragdoll_aside`) keeps its cut joints; before, it was built whole
  and its limbs lying apart were pulled back onto it until dismemberment cut them again a
  frame later. A plain removal (a cell reset, a revival, getting up) forgets them.
- A pose a ragdoll was taken out of while still moving (`Ragdolls::falling`) starts
  awake, not held at rest. With every bone more than 100 units over what stands at its
  own x, y, it is first set down until the nearest is 20 over it.
- A falling pose, a lifted one or a death pose with a joint not cut whose two pivots are
  more than 100 units (times its scale) apart is torn: shown dead without its ragdoll as
  a fresh death is (its death pose, or on its back, where its actor stands), never in the
  torn pose. A pose stored at rest is not checked.
- For 1 s after it starts again lifted, set down or, dismembered, moved by a script, its bodies move at most 1,200
  units/s and turn at most 20 rad/s.
Tests: fnv-phys `a_severed_part_is_told_from_the_trunk`,
`a_severed_part_is_raised_without_the_corpse`,
`a_ragdoll_set_aside_is_built_again_with_its_cuts`,
`a_torn_pose_shows_in_its_widest_joint_gap`, `a_ragdolls_speed_is_capped`; nvforever
`a_falling_pose_high_over_the_ground_is_set_down_onto_it`,
`a_head_or_limb_down_the_slope_does_not_lift_the_corpse`,
`a_trunk_under_its_own_ground_is_lifted_and_its_severed_head_left`,
`a_corpse_at_rest_is_looked_at_once_and_again_when_it_moves`,
`a_corpse_at_rest_over_a_cell_not_loaded_is_measured_when_it_is`,
`a_corpse_put_back_where_it_lay_stuck_in_a_deck_comes_out_on_top`,
`a_severed_head_that_keeps_falling_is_given_up_and_the_corpse_comes_to_rest`,
`a_severed_head_is_not_raised_while_the_corpse_is_held_or_at_rest`,
`a_corpse_put_back_at_rest_is_not_woken_by_its_severed_head_under_the_ground`.

**Without its ragdoll** (#2347). A corpse whose ragdoll will not be built (bad data that
breaks the build or makes no body) or that falls through the terrain a fourth time is never
tried again, and is shown dead as a skeleton without a ragdoll is (`ragdoll::unbuilt`): a
fresh death plays its death pose from its first frame, or is laid on its back about its feet;
one its ragdoll already posed (the fourth fall) takes its death pose at its end, or keeps the
pose it last lay in, lifted above the ground. One the death handling already showed dead
without a ragdoll (dead when drawn, ground not loaded) stays as it is. Before, a fresh death
kept the last frame of the clip it was playing: a legionary killed running stood in his run
(issue #2347). Placed actors only; the player's body is left out. Logged once as `ragdoll:
actor <id>: <why>; shown dead without it: <how>`. Test aid: `NVF_PLAY_TEST_RAGDOLL_FAIL=<hex
FormIDs, comma-separated>` refuses those actors' builds as if they had failed (smoke scenario
`ragdoll-fail-laid-out`).

**Checked** [observed 2026-10-10, `nvforever --cell Goodsprings --play` driven by the
test aids (`NVF_PLAY_TEST_FACE`, `aimnpc`, `fire`, `aimcorpse`), exit 0, "run finished";
screenshots kept privately]:

- The Goodsprings Settler (18 bodies, 17 joints), killed by the eighth 9mm hit at 110
  units: its knees buckle, it is on its back within a second and at rest a few seconds
  later, limbs inside their joints' ranges, the rifle still on its back. The crosshair
  offers **Search** on the body.
- Walking 13,500 units away (its physics cell unloads) and back: the body is put back at
  rest in the same pose.
- Three shots into the resting body: each shoves it a little; it comes to rest again.
- A Raven (3 bodies, 2 joints) shot on its perch drops to the ground and lies there;
  its script deletes it some seconds later and the ragdoll leaves the world.
- Exit report of the longest run: "ragdolls: 1 started, 1 put back at rest, 3 came to
  rest, 4 shoved by hits, 0 lifted back above the terrain; 1 in the world at exit (1 at
  rest)".
- Found on the way: changing a body's type in place (dynamic to fixed and back) loses
  the change when a scene query runs before the next step (rapier's collision-only
  update takes the change flags; the same trap as physics.md describes for new bodies),
  and a shot's impulse off the centre of a small body spun it through the terrain. Hence
  held bodies are built anew, and a shove sets velocities with a bounded spin
  (`MAX_PUSH_SPIN`).

**A body a script moves** (MoveTo, SetPos on a dead actor, #6119) goes to the place given
in the pose it lies in, its trunk's first body over the point and its lowest 20 units above it,
and falls to rest there. The original does the same after MoveTo: a gecko's and a person's corpse
stood at the new place in the first reading, 20 units up, settled within half a second and
lay still [observed 2026-12-26: `p62a_moveto_corpse_6119`]. After SetPos Z + 200 its GetPos
read 200 higher at once and stayed so for the 6 s watched, for both [observed: the same], so
there ours, which falls, differs. Seen in the air only on bodies killed with their AI off, which
had never fallen over: they hung for 8.5 s and after a PushActorAway [observed:
`p62c_setpos_corpse_6119`]; an ordinary corpse's picture after SetPos is still to be taken. Until 2026-12-25 only
the reference moved: the ragdoll went on lying where the actor had died, and
`player.GetLineOfSight` looked for the body there [observed: smoke `getlos-dead-body`, runs
in which the gecko beside it killed the roach before the move].

A dismembered body's severed parts go along [design, #10272; what the original does with them
is not known]: each keeps its shape, its lowest body 20 units above the point too, as far off
the trunk as it lay, at most 100 units (`PART_REACH`). Before, the lowest body of all was put
there, and a part lying far below put the trunk as far up in the air. The ragdoll starts there
once the place is loaded, also after a save and a load on the way (`Falling::To`, the part
`corpses`' `to`).

Which joints are cut is taken from the game's record of the limbs gone when a kept pose is built
again, besides what the physics world remembers (#10272). That forgot them when a corpse was
moved with its ragdoll out of the world, and does not know them after a load or in a world made
anew: the ragdoll was built whole, or its pose read as torn apart, and the corpse had none any
more. Whether the ground is there, and whether anything carries the corpse, is asked of the
trunk, not of a part cut from it. Tests: fnv-phys
`a_ragdoll_set_aside_is_built_again_with_its_cuts`; nvforever
`a_moved_corpses_severed_parts_do_not_decide_its_height`,
`a_dismembered_corpse_a_script_moves_while_it_is_set_aside_falls_there`,
`what_the_game_has_severed_is_cut_when_the_physics_does_not_know`,
`a_corpse_is_in_the_world_where_its_trunk_is_not_its_first_body`,
`a_severed_head_on_the_ground_does_not_hold_the_corpse_up`,
`a_save_keeps_where_a_script_moved_a_body`; smoke `severed-corpse-moved-away`.

Ragdoll Templates of worn armour are laid over the skeleton's data when the ragdoll is
built (§6). Not built: joint motors and `strength`, weapons dropping from dead
hands, pushing corpses by walking into them.

## 5. `fnvtool collide ragdoll <sources>... --schema <schemas/nif> [--filter text] [--summary]` → `fnv.collide.ragdoll/1`

Observational (not a lab scenario), like `collide survey`.

- `summary`: `meshes_with_joints`, `bodies`, `joints` (count by kind, " (malleable)"
  when wrapped), `bind_within_limits` and `bind_within_limits_opposite_sign` (by kind:
  joints whose bind pose is inside the limits, 0.02 radians slack, as read in §3 and
  with plane and twist negated), `joints_on_transformed_bodies`, `pivot_gap` and
  `pivot_gap_on_transformed_bodies` (quantiles of the distance between a joint's two
  pivots in the bind pose, game units), `stored_translation_to_bind` (quantiles of the
  distance from a body's stored translation × 7 to its node's bind position),
  `problems`.
- `files` (left out with `--summary`): per mesh with at least one joint, its `bodies`
  (node, layer, mass, friction, restitution, dampings) and `joints` (constraint block,
  the nodes of a and b, the limits as read, `max_friction`, `strength`, `pivot_gap`,
  the bind pose's `cone`/`plane`/`twist` and whether it is inside the limits).

## 6. Ragdoll Templates (armour)

### What the data says

- An armour record's `BMCT` subrecord, "Ragdoll Constraint Template", is a zero-ended
  string [documented: xEdit wbDefinitionsFNV.pas ARMO; `schemas/fnv/objects.json`]: the
  path of a `.rdt` file [documented: GECK wiki Armor, "Ragdoll Constraint Template ...
  These files have the ".rdt" extension"] relative to `Data\Meshes\` [documented: GECK
  wiki SetArmorRCT notes]. "Each armor piece and each character will be able to select a
  single Ragdoll template file" [documented: GECK wiki Armor].
- A Ragdoll Template is a NIF: a root NiNode with no children whose extra data is a
  `bhkRagdollTemplate` named `RDT`, which lists `bhkRagdollTemplateData` blocks named
  after bones of the base skeleton [documented: GECK wiki Ragdoll Template]. Layouts
  [documented: nif.xml]: bhkRagdollTemplate is an NiExtraData with `num_bones` and
  `bones` (refs); bhkRagdollTemplateData has `name`, `mass`, `restitution`, `friction`,
  `radius` (floats), `material` (HavokMaterial), `num_constraints` and that many
  `bhkWrappedConstraintData` (a constraint type, the constraint info with its two
  entities, and the fields of that type, as in §3; type 13 holds a malleable
  constraint). nif.xml places the files in `meshes\ragdollconstraint\*.rdt` and
  calls them "Found in Fallout 3".
- Meaning of the fields [documented: GECK wiki Ragdoll Template]: the data "contains
  overrides for bhkRigidBody/bhkRigidBodyT and constraint blocks attached to bones on the
  base skeleton with the same name"; mass, restitution ("near nonfunctional in New
  Vegas"), friction; material "overrides the collision material of the shape attached to
  the RigidBody"; `radius` has no description. Templates "can affect either all or a
  handful of bones, and they can be layered using different equipment" (a body piece
  and a helmet each changing their own bones).
- Behaviour notes [documented: GECK wiki Ragdoll Template and Armor]: the Armor page says
  templates "do *not* work correctly" in Fallout 3 and New Vegas; the Ragdoll Template
  page says they work but do not reset when the armour is taken off (the reference needs
  `Update3D`), and that a template's collision material affects every loaded NPC, not
  only the wearers.
- **In this install** [observed 2026-10-20, FNV 1.4.0.525 with all DLC]: 17 ARMO records
  have a BMCT, all 30 bytes and all naming `RagdollConstraint\default.rdt`: the power
  armours (T-45d, T-51b, the Brotherhood's T-51b, Remnants, NCR Salvaged, Enclave,
  Tesla and its FX copy, the Gannons' Tesla, the Prototype Medic, the broken one, the
  unplayable one, Lonesome Road's Scorched Sierra), the Enclave Shocktrooper armour, the
  Raven Rock corpse's Enclave armour and the Dam war Enclave scientist's and officer's
  outfits. No `.rdt` file is in any of the 21 archives or loose under `Data`, so the
  path names a file the game does not have, and no format fact here has been checked
  against a real template.
- Not found: how the original matches a template's constraints to the skeleton's, what
  a template constraint's `entity_a`/`entity_b` point at in a file with no bodies, and
  what happens with a missing file [the last presumably nothing: hypothesis, since every
  power armour corpse names one].

### What NVForever does [design unless tagged]

- `fnv_collide::ragdoll::template` reads the bhkRagdollTemplate of a decoded `.rdt` and
  its bones (`schemas/nif/havok.json` has the two blocks); `Ragdoll::apply_template`
  lays one over a skeleton's ragdoll. Tests on a synthetic file:
  `crates/fnv-collide/tests/ragdoll_template.rs`.
- Per template bone, the body on the bone of that name (case ignored) takes its mass,
  friction, restitution and material. A mass that is not above 0 or a negative friction
  is not taken (a body without mass would not fall).
- Its constraints replace the joints by which that body is attached (those it is
  body a of, §1): one whose `entity_b` points at another bone of the template replaces
  the joint to that bone (or is added when the skeleton has none to it); the others
  replace the body's joints in order, the k-th the k-th [hypothesis: the template keeps
  the skeleton's constraint order]. Each joint is replaced once at most; constraints left
  over are logged and not used. Pivots are scaled as the skeleton's (§2).
- `radius` is read and not used (its meaning is not documented).
- When an actor's ragdoll is built (death, knock-out, knockdown, the player's too), the
  templates of the armour it wears are laid over in worn order, each path once
  (`engine/nvforever/src/ragdoll.rs`, `worn_templates`); a later one overrides an earlier
  one's bones. The template follows what is worn when the body falls, so taking armour
  off leaves no trace (the original's not resetting is not copied), and a material only
  changes the wearer's bodies.
- A path the data lacks is logged once and the skeleton's own data is used:
  `ragdoll template: meshes\ragdollconstraint\default.rdt: not in the data; the skeleton's own
  bodies and joints`. With the shipped game this is the only outcome; the code matters for
  mods that ship templates. Smoke scenario `ragdoll-armour-template` (Ringo killed in
  T-45d power armour) checks the line.

## 7. Open questions

1. The sign of the plane and twist limits (§3) rests on anatomy. A capture could settle
   it: kill an NPC on flat ground and read limb bone angles (`GetNifBlockRotation`-style
   xNVSE functions on the ragdolled skeleton), or simply compare how corpses lie.
2. `max_friction`'s unit (§4 reads it as kg·(Havok unit)²/s²) and whether `strength`
   softens the limits.
3. Whether the original starts a ragdoll with the body's velocity at death, and how
   hard hits push (`fPushForce`-like settings were not looked for).
4. Which layers DEAD_BIP collides with in the original.
5. Templates (§6): how the original pairs a template's constraints with the skeleton's,
   and what their entities point at. A mod's `.rdt` made in NifSkope, opened next to the
   skeleton, would show it.
6. Whether an ordinary corpse is drawn hanging in the air after SetPos, as its position reads
   (§4, "A body a script moves"): observer check 6119-moveto-on-a-corpse.
7. Bodies in water (§8): how high the original's items ride (their reference origin
   read 0-2 units under the surface; their tops were not read), the materials not yet
   captured (organic, grass, heavy wood, barrel, rubber ball and the others), why the hot
   plate sank much slower than the toaster, and whether the original's corpse lies on
   the bed or only its reference position is read there.

## 8. Bodies in water

The owner asked (2026-10-25) that anything ragdolled float to the surface in water, so
that a drowned or killed swimmer comes up, and then that loose items do the same.
Captures of the original were run first for the items (`tools/capture/jobs/make_float_jobs.py`,
jobs `fl_items_lake` and `fl_heavy_lake`, save nvfstrip, 2026-10-25): fifteen items
dropped by the player and moved by `SetPos` 150 units under Lake Mead's surface (2600)
over a bed 350-660 units down, and an NCR trooper placed there and killed, their
heights read for 30 s.

### What the original does [observed]

| Floated to the surface (reference origin 2597-2600) | Sank to the bed |
|---|---|
| pencil, sledgehammer (wood, 9) | sensor module, toaster (metal, 5) |
| teddy bear, Pre-War book, Wonderglue (cloth, 1) | hot plate (glass, 3) |
| cigarette carton (dirt, 2) | the killed NCR trooper (three runs) |
| empty and full whiskey bottles, Nuka-Cola (bottle, 24) | |
| tin can (soda can, 25) | |

- The numbers are the Havok material of the item's collision shape (nif.xml's
  `Fallout3HavokMaterial`). Neither the stored Havok mass over the shape's volume (the
  toaster, 3 over a large hull, sank; the pencil, 2 over a tiny box, floated) nor the
  record's Weight (bat 3 floated, sensor module 2 sank) separates the two columns; the
  material does.
- Rising took 1-5 s from 150 under (about 20-60 units a second). The sensor module and
  toaster sank at about 170 units a second; the hot plate at about 45.
- The trooper's reference position was on the bed (2160-2200) 1 s after the kill and
  stayed there: the original does not float corpses. Whether its bones lay there too
  was not read (§7 item 6).
- The first run's lead pipe and sledgehammer readings, and the second run's bat and
  lead pipe, were references the save already held or lost from the scan; they are not
  used. The bat read at the surface in the first run (likely ours, not certain).
- Trap for later jobs: scans for created items must keep to the player's surroundings
  (`GetDistance player`); the save holds dropped weapons of the same bases kilometres away.

### What NVForever does

- **What floats** (`crates/fnv-phys/src/buoyancy.rs`): ragdoll bodies and gore pieces,
  the owner's choice, unlike the original; a loose item (a dynamic placed or dropped
  reference) whose first collision shape's Havok material is in `FLOATING_MATERIALS`:
  cloth, dirt, wood, bottle and soda can [observed], organic, grass, baby rattle and
  rubber ball [hypothesis: light by their names]. Every other item sinks.
- **Where.** In the water the character swims in (`crates/fnv-phys/src/water.rs`): an
  exterior cell's surface, or a placed water volume. A body is in water when the water
  surface above its centre of mass is above the bottom of its colliders.
- **How much.** Before each physics step, each awake dynamic body in water gets an upward
  change of velocity of `lift` × gravity × the share of its height under the surface, and
  its velocity and spin die out at `WATER_DRAG` and `WATER_SPIN_DRAG` (2 per second) times
  that share. `lift` is `FLOAT_RATIO` (1.2) for a body that floats: all under water it
  rises at 0.2 g, at most about 70 units a second, and floats with about a sixth of its
  height above the surface [design]. For one that sinks it is `SINK_LIFT` (0.5): it sinks
  at about 170 units a second [fitted to the sensor module and toaster].
- **Rest.** A ragdoll that is still moving 3 s after it started is held at rest where it
  is (§4); one in water gets 30 s (`MAX_AWAKE_IN_WATER`, engine/nvforever/src/ragdoll.rs)
  so that it reaches the surface first. Once it is calm there it is held at rest at the
  surface as on land. A corpse put back at rest, or laid in the pose its reference stores
  (`XRGD`), stays where it lies, under water too, until a hit or a blast rouses it: the
  designers placed those bodies there. Items asleep on a lake bed when their cell loads
  stay there until something wakes them.
- **Script-made items.** An item a script drops or places (`Drop`, `DropMe`,
  `PlaceAtMe`) now gets its collision as one dropped from the inventory menu does
  (`engine/nvf-play/src/script_events.rs`, the `Placed` event); before, it hung where it
  appeared.
- Logs: `ragdoll: actor X floats at (x, y, z), its trunk N units under the surface at S`
  when a ragdoll in water comes to rest; at exit `physics: N loose item bodies in water at
  exit: <ref> (floats|sinks, its top N units from the surface), ...`. Smoke
  `ragdoll-floats`, `loose-items-float`.
