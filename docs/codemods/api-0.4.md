# Code Mods API 0.4 authoring guide

Code Mods `0.4` (`api = "0.4"`) is a superset of API `0.3.1` (including `0.1`,
`0.2`, `0.3`, and `0.3.1` interfaces) that adds the character motion tier
(WebAssembly-only, see
[code-mods-0.4-animation.md](../design/code-mods-0.4-animation.md)) and new
gameplay/world extensions usable from both Rust/WebAssembly and Luau mods
([code-mods-0.4.md](../design/code-mods-0.4.md)) [design].

API `0.1` is frozen; APIs `0.2`, `0.3`, `0.3.1`, and `0.4` are unstable until a
named release freezes them and may still change between releases. The canonical
WIT contract lives in
[`schemas/codemod/wit-v04/world.wit`](../../schemas/codemod/wit-v04/world.wit)
(mirrored byte-for-byte in
[`crates/nvforever-codemod/wit-v04/world.wit`](../../crates/nvforever-codemod/wit-v04/world.wit)).

## Manifest (`codemod.toml`) & capabilities

Set `api = "0.4"` in `codemod.toml` and request only the permissions your mod
uses. Requesting any `0.4` token in an older manifest (`0.1`–`0.3.1`) fails
load validation; missing a required token fails component preflight and runtime
checks.

### Gameplay & world capabilities (`api = "0.4"`, Wasm & Luau)

| Capability token | WIT interface (`nvforever:api@0.4.0`) | Purpose |
| --- | --- | --- |
| `audio.radio` | `radio-audio` | Zero-ESP Pip-Boy radio stations, DJ queues, and adaptive multi-stem music |
| `combat.vats` | `combat-vats` | Custom VATS weak points on actors, vehicles, and skinned rigs |
| `camera.cinematic` | `camera-cinematic` | Declarative multi-track cutscene sequencer with `Esc` skip and state restore |
| `world.destruct` | `world-destruct` | Destructible props, glTF fracture stages, Rapier debris, collision/navmesh breach |
| `events` *(0.1+)* | `events-v04` | Subscribe to `0.4` events (`on-event-v04`) |

### Character motion tier capabilities (`api = "0.4"`, Wasm-only)

See [code-mods-0.4-animation.md](../design/code-mods-0.4-animation.md) for the
motion tier design and budgets.

| Capability token | WIT interface (`nvforever:api@0.4.0`) | Purpose |
| --- | --- | --- |
| `anim.pose` | `pose-control` | Claim actor bone poses for the motion tier |
| `anim.movement` | `movement-control` | Claim actor root motion / capsule displacement |
| `physics.rig` | `physical-rig` | Powered physical rigs on living actors |
| `debug.draw` | `motion-debug` | Motion-tier debug shapes (development only) |
| `anim.assets` | `anim-assets` | Read package animation assets and engine clip data |

All API `0.1`–`0.3.1` tokens (including `net.sync` and consent-gated
`render.shader`) remain available under `api = "0.4"`.

```toml
id = "example-v04-radio"
name = "Example 0.4 Radio"
version = "0.1.0"
api = "0.4"
component = "example_v04_radio.wasm"
authors = ["Author Name"]
license = "MIT OR Apache-2.0"
description = "Minimal API 0.4 code mod"
function-prefix = "ExampleV04_"
permissions = ["events", "audio.radio"]
```

## Extensions overview

### 1. Zero-ESP radio & adaptive music (`radio-audio`, `audio.radio`)
- Register up to `8` Pip-Boy radio stations per mod (`register-radio-station`,
  `1..=128` `.ogg`/`.wav` tracks per station, optional worldspace transmitter
  position, radius, and static falloff), unregister with
  `unregister-radio-station`, and queue up to `32` DJ lines per station with
  `queue-radio-dj-line`.
- Drive phase-locked adaptive music with `set-music-stems` (up to `8` stem
  sets per mod, `1..=8` stems per set), smooth `update-music-stem-weights`
  (`crossfade-ms <= 30_000`), and `clear-music-stems`.
- Zero-ESP stations use isolated UI-only Pip-Boy IDs (`0xFE7F_FE00..0xFE80_0000`)
  and never write synthetic FormIDs into vanilla saves.

### 2. Custom VATS weak points (`combat-vats`, `combat.vats`)
- Attach up to `64` custom weak points per mod to an `actor-ref`, owned
  `vehicle`, or owned `rig` via `register-vats-part` (`hit-radius`
  `0.5..=2000`, `hit-chance-mod` `-100..=100`, `damage-mult` `0..=10`,
  `max-hp` `1..=1_000_000`, optional `destructible`).
- Inspect HP with `get-vats-part-hp` and remove with `unregister-vats-part`.
- Subscribe to `events-v04::vats-part-hit` and `vats-part-destroyed`.

### 3. Cutscene sequencer (`camera-cinematic`, `camera.cinematic`)
- Start declarative cutscenes with `play-cutscene` (up to `8` per mod; up to
  `256` camera keyframes, `256` actor cues, `256` subtitle cues; optional
  letterbox, body visibility, movement lock, priority, and `Esc` skip).
- Query with `cutscene-status`, cancel with `stop-cutscene`, and listen for
  `events-v04::cutscene-finished`. Engine camera, movement locks, and letterbox
  state always restore cleanly on completion, skip, stop, or mod unload.

### 4. Destructible props & debris (`world-destruct`, `world.destruct`)
- Register up to `256` destructibles per mod on a `world-ref` or owned
  `prop-handle` (`MeshInstance`) via `register-destructible`, with up to `8`
  descending HP fracture stages (optional `.glb`/`.gltf` replacement mesh,
  `.ogg`/`.wav` sound, and VFX ID) and optional Rapier debris (`1..=24` chunks
  per prop, `128` active globally).
- Apply impact damage with `fracture-prop`, query HP with
  `get-destructible-hp`, and clean up with `unregister-destructible`.
- On breach (`hp <= 0`), optional `disable-collision-on-breach` removes the
  prop's Rapier collider and `invalidate-navmesh` removes matching runtime
  navmesh regions, emitting `events-v04::prop-stage-changed` and
  `prop-fractured`.
