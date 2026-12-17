# NVForever Code Mods 0.4 — Architecture & Gameplay / World Extensions

Status: **unstable (`api = "0.4"`, ZeroVer 0.x line) [design].** Code Mods `0.4`
extends the API `0.3.1` superset alongside the character motion tier
([code-mods-0.4-animation.md](code-mods-0.4-animation.md)).

Tags follow the charter: **[documented]** and **[observed]** cite their source;
**[design]** marks NVForever's own engineering choices, limits, and fallbacks.

## 1. Overview, Versioning & Runtime Policy [design]

- **ZeroVer 0.4 Superset of 0.3.1:** `schemas/codemod/wit-v04/world.wit`
  (`nvforever:api@0.4.0`, mirrored byte-for-byte in
  `crates/nvforever-codemod/wit-v04/world.wit`) includes
  `nvforever:api/code-mod-host-v031@0.3.1` and `code-mod-v031@0.3.1` via checked
  copies under `wit-v04/deps/api-0.3.1` (and `deps/api-0.3.0`, including
  `coop-net` / `net.sync`). `api = "0.1"` remains frozen; `0.2`, `0.3`,
  `0.3.1`, and `0.4` remain unstable until frozen by a named release.
- **Language Support (Luau + Wasm):** All gameplay-tier `0.4` interfaces are
  available to both Rust/WebAssembly components and Luau (`runtime = "luau"`)
  mods. Motion-tier tokens (`anim.pose`, `anim.movement`, `physics.rig`,
  `debug.draw`, `anim.assets`) remain WebAssembly-only per
  [code-mods-0.4-animation.md](code-mods-0.4-animation.md). No JS host exists.
- **Strict §6 Load-Fail & Runtime Gating:** Every `0.4` capability token is
  registered in `crates/fnv-codemod/src/capabilities.rs` with
  `min_api: ApiVersion::V04`. Older manifests (`0.1`–`0.3.1`) requesting a `0.4`
  token fail validation at load time, missing manifest permissions reject
  component imports at preflight, and every host call re-checks API version,
  capability approval, gameplay tier, and `!in_hook && !in_shutdown`.
- **Post-Process Shaders Unchanged:** `render.shader` stays identical to
  `0.3.1` (#7469) with separate consent and Naga-validated WGSL limits; `0.4`
  adds no new WGSL or `Shader::from_wgsl` path.
- **Vanilla-Unchanged Default:** When no `0.4` code mod registers stations,
  weak points, cutscenes, or destructibles, vanilla radio, VATS, camera, and
  prop physics run unchanged.

## 2. Pillar 1 (`audio.radio`): Zero-ESP Radio Stations & Adaptive Music [design]

### Capability, Handles & Limits
- **Permission token:** `audio.radio` (`api = "0.4"`).
  - Approval label: `"Adds Pip-Boy radio stations and adaptive music"`.
  - Unlocks `nvforever:api/radio-audio@0.4.0`.
- **Owned handle kinds (`OwnedHandleRegistry`, `CleanupDomain::Audio`):**
  - `HandleKind::RadioStation` (`MAX_RADIO_STATIONS_PER_MOD = 8`)
  - `HandleKind::MusicStems` (`MAX_MUSIC_STEMS_PER_MOD = 8`)
- **Validation & resource caps (`crates/fnv-codemod/src/phase4b.rs`,
  `engine/nvf-play/src/codemod_p4b.rs`):**
  - Tracks per station: `1..=MAX_RADIO_TRACKS` (`128`); track duration in
    `(0, 7200]` s when specified.
  - Transmitter: finite `position`, `radius` in `(0, 1_000_000]`,
    `static_falloff` in `0..=1`.
  - DJ commentary queue: `MAX_DJ_QUEUE_PER_STATION = 32` pending lines per
    station (oldest dropped if full; `interrupt: true` preempts active playback).
  - Adaptive music stems: `1..=MAX_MUSIC_STEMS` (`8`) uniquely named stems per
    set, stem weight in `0..=1`, volume in `0..=2`, `crossfade_ms <= 30_000`,
    `fade_ms <= 30_000`.
  - Labels: `<= MAX_LABEL_BYTES` (`128` B); subtitles: `<= MAX_SUBTITLE_BYTES`
    (`512` B); asset paths: `<= MAX_ASSET_PATH_BYTES` (`256` B), confined via
    `AnchoredDir` to the mod package (`.ogg` / `.wav`, max
    `MAX_PHASE4B_ASSET_BYTES = 16 MiB`).

### Synthetic Pip-Boy Station ID Isolation (`engine/nvf-play/src/radio.rs`)
- Zero-ESP code-mod stations have no plugin record and no placed reference in
  `SimState::world`. To display them cleanly in Pip-Boy `DATA -> Radio`,
  `Radio::allocate_codemod_station_id` maps each live 64-bit `HandleToken`
  bijectively into a dedicated engine-local UI-only window:
  **`CODEMOD_RADIO_SYNTH_START..CODEMOD_RADIO_SYNTH_END`
  (`0xFE7F_FE00..0xFE80_0000`, 512 slots)**, enforced at compile time to sit
  strictly below `LAMBDA_BASE` (`0xFE80_0000`) and `FormId::FIRST_DYNAMIC`
  (`0xFF00_0000`, created `PlaceAtMe` / co-op stand-in references), above
  `0xFE7F_F000` (`CODEMOD_SCULPT_COLLIDER_FORM_END`) and the `0.4` collider
  sub-windows, and disjoint from plugin indices `0x00..=0xFD` and internal
  receiver keys (`PIPBOY` / `PIPBOY_STATIC` / `TABLE`).
- **Hard isolation invariants:**
  1. `radio::enabled` checks `is_codemod_radio_synth_id(station_ref)` first and
     immediately returns `false` without querying `sim.world.is_enabled`.
  2. Tuning a code-mod station in Pip-Boy `DATA -> Radio` updates only
     `Radio::tuned_codemod_station` and sets `Game::radio.pipboy.on = false`,
     leaving `PipBoyRadio.station` untouched; `radio::play` also rejects or
     clears any synthetic ID in `pip.tune` / `pip.station`.
  3. `RECEIVED_SAVE_HOOK` filters out `is_codemod_radio_synth_id` on save,
     load, and FormID remap so synthetic IDs never leak into vanilla save data.
  4. Retiring or unregistering a station prunes its bijective mapping and
     despawns its live Bevy audio entity automatically.

### WIT Surface (`radio-audio`)
- `register-radio-station(spec) -> result<u64, error>`
- `unregister-radio-station(handle) -> result<bool, error>`
- `queue-radio-dj-line(station, asset, subtitle, interrupt) -> result<_, error>`
- `set-music-stems(spec) -> result<u64, error>`
- `update-music-stem-weights(handle, weights, crossfade-ms) -> result<_, error>`
- `clear-music-stems(handle, fade-ms) -> result<bool, error>`

## 3. Pillar 2A (`combat.vats`): Custom VATS Weak Points [design]

### Capability, Handles & Limits
- **Permission token:** `combat.vats` (`api = "0.4"`).
  - Approval label: `"Adds custom VATS weakpoints"`.
  - Unlocks `nvforever:api/combat-vats@0.4.0`.
- **Owned handle kind:** `HandleKind::VatsPart` (`CleanupDomain::Combat`,
  `MAX_VATS_PARTS_PER_MOD = 64`).
- **Validation bounds:**
  - `target`: `actor-ref(ref-id)`, `vehicle(u64)` (owned `HandleKind::Vehicle`),
    or `rig(u64)` (owned `HandleKind::SkinnedRig`).
  - `hit_radius`: `0.5..=2000.0`; `hit_chance_mod`: `-100.0..=100.0`;
    `damage_mult`: `0.0..=10.0`; `max_hp`: `1.0..=1_000_000.0`; finite
    `local_offset`.

### VATS Plumbing & Weak-Point Rules (`vats_mode.rs`, `combat.rs`)
- Every custom weak point carries its exact handle token in
  `custom_weakpoint: Option<u64>` across `ClassicPart`, `PreviewPart`, queued
  `Spot`, and `Combat::active_vats_weakpoint`. Vanilla body parts always have
  `custom_weakpoint: None`.
- **No name hijacking:** Hit resolution looks up custom weak points strictly by
  their handle token (`resolve_codemod_vats_hit_by_token`), so a custom weak
  point named `"Head"` can never intercept a vanilla `"Head"` VATS shot.
- **Hit chance & condition:** Custom weak-point hit chance starts from the
  target's base VATS chance plus `hit_chance_mod`, clamped to `0.0..=95.0`.
  Condition displays `hp / max_hp.max(1.0)` clamped to `0.0..=1.0`.
- **Damage & destruction:** Hits scale incoming damage by `damage_mult`,
  subtract from weak-point HP, emit `events-v04::vats-part-hit`, and (when
  `destructible` and HP reaches `0`) mark the part destroyed and emit
  `events-v04::vats-part-destroyed`.
- **WIT surface (`combat-vats`):** `register-vats-part`,
  `unregister-vats-part`, `get-vats-part-hp`.

## 4. Pillar 2B (`camera.cinematic`): Cutscene Sequencer [design]

### Capability, Handles & Limits
- **Permission token:** `camera.cinematic` (`api = "0.4"`).
  - Approval label: `"Plays scripted camera cutscenes"`.
  - Unlocks `nvforever:api/camera-cinematic@0.4.0`.
- **Owned handle kind:** `HandleKind::Cutscene` (`CleanupDomain::Input`,
  `MAX_CUTSCENES_PER_MOD = 8`).
- **Validation bounds:**
  - `duration_secs` in `0.05..=3600.0`.
  - `camera_track`: `1..=MAX_CAMERA_KEYFRAMES` (`256`) keyframes with
    monotonically non-decreasing `time_secs` in `0..=duration_secs`,
    `fov_deg` in `15.0..=140.0`, `roll_deg` in `-180.0..=180.0`, finite
    `position` and `look_at`.
  - `actor_cues`: `<= MAX_ACTOR_CUES` (`256`); `subtitles`:
    `<= MAX_SUBTITLE_CUES` (`256`), each with `duration_secs` in `(0, 120]`
    and optional `AnchoredDir`-confined `.ogg`/`.wav` `voice_asset`.
- **State restoration & priority:** Higher `priority` cutscenes win when
  multiple are active. Pressing `Esc` skips a `skippable` cutscene (transition
  to `CutsceneState::Skipped`). Completion, `Esc` skip, `stop-cutscene`, or
  owner retirement (`OwnerRetired`) all release movement locks, letterbox,
  camera override, and body-visibility override cleanly and emit
  `events-v04::cutscene-finished`.
- **WIT surface (`camera-cinematic`):** `play-cutscene`, `stop-cutscene`,
  `cutscene-status`.

## 5. Pillar 3 (`world.destruct`): Destructible Props & Debris [design]

### Capability, Handles & Limits
- **Permission token:** `world.destruct` (`api = "0.4"`).
  - Approval label: `"Makes props destructible with physics debris"`.
  - Unlocks `nvforever:api/world-destruct@0.4.0`.
- **Owned handle kind:** `HandleKind::Destructible` (`CleanupDomain::Physics`,
  `MAX_DESTRUCTIBLES_PER_MOD = 256`).
- **Targets & quotas:**
  - `target`: `world-ref(ref-id)` or `prop-handle(u64)` (owned
    `HandleKind::MeshInstance`).
  - `max_hp` in `1.0..=1_000_000.0`; `fracture-prop` damage in
    `0.0..=1_000_000.0`.
  - `stages`: `<= MAX_FRACTURE_STAGES` (`8`) stages with strictly descending
    `hp_threshold` in `[0, max_hp)`, optional `.glb`/`.gltf`
    `replacement_asset`, optional `.ogg`/`.wav` `sound_asset`, and optional
    `vfx_id`.
  - Debris quotas: `1..=MAX_DEBRIS_CHUNKS_PER_PROP` (`24`) chunks per prop,
    `MAX_ACTIVE_DEBRIS_GLOBAL = 128` active chunks globally, `impulse_scale` in
    `0.0..=100.0`, `lifetime_secs` in `0.25..=60.0`.
- **Visual, physics & navmesh consumer (`engine/nvforever/src/codemod_destruct.rs`):**
  - Stage replacement spawns an `AnchoredDir`-confined glTF mesh at the
    target's live Bevy `Transform` and hides original target visuals, restoring
    them cleanly on unregister or `OwnerRetired`.
  - Debris chunks spawn real dynamic Rapier bodies in `PhysState` and despawn
    on lifetime expiry or owner retirement.
  - Unbreached `prop-handle` targets allocate distinct static Rapier collider
    IDs starting at `DESTRUCT_PROP_COLLIDER_BASE = 0x7E80_0000`. On breach
    (`hp <= 0`), `disable-collision-on-breach` removes the target's Rapier
    collider (`PhysWorld::remove_ref`) and `invalidate-navmesh` removes
    matching runtime navmesh regions (`NavGraph::remove_runtime_region`, match
    margin `64.0` units), emitting `events-v04::prop-stage-changed` /
    `prop-fractured`.
- **WIT surface (`world-destruct`):** `register-destructible`,
  `unregister-destructible`, `fracture-prop`, `get-destructible-hp`.

## 6. `0.4` Gameplay Events (`events-v04`) [design]

Gated by `events` (`api = "0.4"`). Mods subscribe/unsubscribe via
`subscribe-v04` / `unsubscribe-v04` and receive deliveries on `on-event-v04`:
- `radio-track-finished`, `radio-quest-news`
- `vats-part-hit`, `vats-part-destroyed`
- `cutscene-finished`
- `prop-stage-changed`, `prop-fractured`
