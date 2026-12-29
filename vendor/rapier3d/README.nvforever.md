# Rapier 0.36.1: collision-query refresh corrections, and the controller's queries made once, and bodies left asleep

[documented] The baseline is the published `rapier3d` 0.36.1 crate, SHA256
`033e2edc815d61ab97bd74ed5d1cbea5ebe575218774a7cfedbd3551f0033317`.
Its published VCS metadata names `475caa3ff4646fd9a796b67d14116256f4962bc7`
and records `dirty: true`; the package checksum identifies the exact published
source. All 326 published files are retained. Only the Rust files listed
below differ from that package, each with a modification notice; one file is added. The standard
Apache-2.0 LICENSE text is retained unchanged from the earlier vendored baseline.
No global Cargo registry source is modified.

[design] NVForever runs a zero-duration physics step to register body changes and
refresh collision queries without advancing simulation time. Two bounded changes
repair the lifecycle of this supported step:

- `src/pipeline/physics_pipeline/substep.rs`: join a deferred broad-phase BVH
  optimization before the zero-duration early return. Otherwise the tree can
  remain temporarily empty and scene queries miss colliders. This is the same
  production change proposed by [Rapier PR #1067](https://github.com/dimforge/rapier/pull/1067);
  it is not claimed as part of the published 0.36.1 release.
- `src/dynamics/island_manager/manager.rs`: after rebuilding persistent sleep
  components during bootstrap, call upstream `0.36.1`'s already-existing
  `IslandManager::commit_sleeping_chunks` (unchanged in upstream
  `src/dynamics/island_manager/sleep.rs`) for sleeping bodies still present in
  the awake island. Mixed components were already woken by the original bootstrap
  and remain awake. This keeps the persistent graph and active chunks coherent
  after query registration followed by an explicit sleep request. It does not
  suppress island assertions.

[design] The third change is speed alone, with the results the same to the bit:

- `src/control/character_controller.rs`: `KinematicCharacterController::move_shape` made
  some queries whose answers nothing read. The ground check at the start is made only with
  `snap_to_ground` set, which alone reads it. After a hit only the contacts with kinematic
  bodies are worked out (they carry the character along); the grounded status is found once,
  where the movement ends, not after every hit. `handle_stairs` uses its one cast down for
  both the slope and the height of the step. `crates/fnv-phys/tests/controller_reference.rs`
  holds the published controller beside it and compares movement, grounded status and every
  contact, to the bit.

[design] The fourth change adds a request and changes nothing for who does not make it:

- `src/geometry/narrow_phase/mod.rs` and `pair_management.rs`:
  `NarrowPhase::removal_leaves_asleep(collider, body)`. Removing a collider wakes every body
  in contact with it; for the pairs named so, a body that is asleep is left asleep. Putting
  it back to sleep afterwards is too late: an island that lost a contact is split before it
  may sleep, and its bodies fall for a step meanwhile [observed: fnv-phys test
  `what_lies_on_a_disabled_loose_support_does_not_move_at_all`]. NVForever uses it for a
  reference that is disabled (docs/spec-notes/physics.md §4.3.1).

[design] Contacts shared among threads, speed alone too, with the results the same to the bit:

- `src/nvf_share.rs` (new, named in `src/lib.rs`) and
  `src/geometry/narrow_phase/contacts.rs`: the contacts of the pairs that may touch are worked
  out by the stepping thread and whoever the program names with `set_share`. The `parallel`
  feature does the same with rayon, but starts threads of its own and changes how the
  constraints are solved; it stays off. Each pair writes to its own edge; what follows for the
  solver graph and the islands is noted by blocks of 16 pairs and taken up afterwards in the
  order of the pairs, as without helpers. Under 64 pairs, and with nobody named, the published
  loop runs. `src/utils/mod.rs` gives `SyncPtr` to builds without `parallel` as well.
  `crates/fnv-phys/tests/shared_contacts.rs` runs ten ragdolls and thirty boxes for 400 steps
  both ways and compares every body, to the bit.

[design] Continuous collision:

- `src/dynamics/ccd/sweeps.rs`: the sweeps of four fast bodies and more are worked out by the
  stepping thread and whoever the program names with `set_share`, as contacts are; each body's
  answer goes to its own place. They only read the bodies, and what they find is applied
  afterwards, as before. `crates/fnv-phys/tests/shared_contacts.rs` throws drums among its
  ragdolls for it.

- `src/control/character_controller.rs`: the ground check asks a triangle mesh one triangle
  at a time and stops at the first that holds the character up, the one below its middle
  first (`mesh_grounds`). The published check has parry work out the contacts with every
  triangle near the character and then asks whether any of them holds it up; each triangle's
  contacts are worked out by themselves, so the answer is the same. A character of several
  parts and a mesh that changes its form keep the published way. `NVF_WALK_GROUND=0` gives
  it to all. `crates/fnv-phys/tests/ground_first.rs` holds the two side by side
  (`KinematicCharacterController::grounded_on_mesh` is there for it).

[implementation evidence] Compared with the exact official 0.36.0 package,
0.36.1 changes only published VCS/package-version metadata, its internal lock's
package version, and adds `NarrowPhase::set_query_dispatcher`. The two lifecycle files
patched above are identical between those official versions, so both existing
lifecycle corrections are retained byte for byte. The root and engine Cargo
path patches must select this 0.36.1 package together; their workspace locks
must be resolved for the actual combined source and features.

[implementation evidence] The earlier isolated 0.36.0 candidate passed all 114
unchanged fnv-phys synthetic fixtures and ten focused query lifecycle controls.
Those earlier results do not qualify this 0.36.1 vendor update or its combination
with the newer interpolation, quarantine, ragdoll, debug-lines and rate consumers.
The combined backend must retain both query/queued-motion and new main behavior
proof sets. Query refresh must not overwrite a queued kinematic target, advance
simulation or interpolation time, lose quarantine reports, or publish an
unfinished collision tree.

[implementation evidence] The combined source at `d66eec9a7780cef13ad1f56e4ca7adbe3fe3c93e`
passes 225 host physics tests across all seven package test binaries, with one
existing diagnostic probe ignored and unexecuted. Rust optimization level 2 keeps
debug assertions and overflow checks enabled. The default island stress retains
all eight seeds and 1,200 steps per seed. The earlier unoptimized stress attempt
hit its time bound and is not counted as a pass.

[design] These checks do not qualify Android gameplay, GPU behavior, the full engine
workspace, phone crashes, or any mod/profile. Those checks remain separate. The vendor's
internal Cargo.lock is the exact published package file; it does not stand in
for normal regeneration of the two workspace locks.
