//! Optional I-15 diagnostic. NVF_SYNC_LOG and NVF_SKY_GATE=1 only.
//! For the atmosphere dome and each cloud layer, in the player camera's view only: which
//! CPU-side condition for drawing it stopped holding, and on which frame. Read right after the
//! frame's passes were encoded, so every value is what that frame's draw calls saw.
//! Frame numbers are sync_log's, the same as in `sync slow frame` and `sky pixels`.
//! It only reads: hash lookups for at most nine entities a frame, and it logs on a change.
use super::Stamp;
use bevy::{
    asset::UntypedAssetId,
    core_pipeline::core_3d::{Opaque3d, Transparent3d},
    ecs::system::SystemParam,
    pbr::{PreparedMaterial, RenderMaterialInstances, RenderMeshInstances, SpecializedMaterialPipelineCache},
    prelude::*,
    render::{
        erased_render_asset::ErasedRenderAssets,
        material_bind_groups::MaterialBindGroupAllocators,
        mesh::{allocator::MeshAllocator, RenderMesh},
        render_asset::RenderAssets,
        render_phase::{ViewBinnedRenderPhases, ViewSortedRenderPhases},
        render_resource::{CachedRenderPipelineId, PipelineCache},
        renderer::render_system,
        sync_world::MainEntity,
        view::{ExtractedView, RenderVisibleEntities},
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
    },
};
use std::fmt;

#[derive(Clone, Copy)]
struct Part {
    entity: MainEntity,
    /// The game means to show it: inherited visibility and a scale that is not zero.
    shown: bool,
    /// The main world's `ViewVisibility`: some view's culling kept it.
    seen: bool,
    /// What the main world names. The render world's own instance is asked first.
    mesh: AssetId<Mesh>,
    material: Option<UntypedAssetId>,
}

#[derive(Resource, Default)]
struct Input {
    frame: u32,
    camera: Option<MainEntity>,
    parts: [Option<Part>; SLOTS],
}

pub(super) fn install(app: &mut App) {
    if std::env::var("NVF_SKY_GATE").as_deref() != Ok("1") {
        return;
    }
    app.init_resource::<Stamp>();
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    render
        .init_resource::<Input>()
        .add_systems(ExtractSchedule, extract)
        .add_systems(Render, observe.in_set(RenderSystems::Render).after(render_system));
    info!("sky gate: on, frame numbers from sync_log, parts dome and cloud<2*layer+set>, heartbeat bits {}", legend());
}

type Material = MeshMaterial3d<crate::sky::SkyMaterial>;
type Shape =
    (Entity, &'static Transform, &'static InheritedVisibility, &'static ViewVisibility, &'static Mesh3d, Option<&'static Material>);

fn part(
    entity: Entity,
    at: &Transform,
    shown: &InheritedVisibility,
    seen: &ViewVisibility,
    mesh: &Mesh3d,
    material: Option<&Material>,
) -> Part {
    Part {
        entity: MainEntity::from(entity),
        shown: shown.get() && at.scale != Vec3::ZERO,
        seen: seen.get(),
        mesh: mesh.0.id(),
        material: material.map(|m| m.0.id().untyped()),
    }
}

fn extract(
    mut input: ResMut<Input>,
    stamp: Extract<Res<Stamp>>,
    camera: Extract<Query<Entity, With<crate::fly::FlyCam>>>,
    dome: Extract<Query<Shape, With<crate::sky::SkyDome>>>,
    clouds: Extract<Query<(Shape, &crate::sky::CloudLayer, Option<&Name>)>>,
) {
    input.frame = stamp.0;
    input.camera = camera.single().ok().map(MainEntity::from);
    input.parts = [None; SLOTS];
    input.parts[0] = dome.iter().next().map(|(e, at, shown, seen, mesh, material)| part(e, at, shown, seen, mesh, material));
    for ((e, at, shown, seen, mesh, material), layer, name) in clouds.iter() {
        // sky.rs names the two sets of a layer "Cloud layer <layer>.<set>". The set is not readable otherwise.
        let set = usize::from(name.is_some_and(|n| n.as_str().ends_with(".1")));
        let first = 1 + 2 * layer.layer().min(3);
        let slot = if input.parts[first + set].is_none() { first + set } else { first + 1 - set };
        if input.parts[slot].is_none() {
            input.parts[slot] = Some(part(e, at, shown, seen, mesh, material));
        }
    }
}

#[derive(SystemParam)]
struct Gates<'w, 's> {
    views: Query<'w, 's, (&'static ExtractedView, Option<&'static RenderVisibleEntities>)>,
    mesh_instances: Res<'w, RenderMeshInstances>,
    material_instances: Res<'w, RenderMaterialInstances>,
    materials: Res<'w, ErasedRenderAssets<PreparedMaterial>>,
    allocators: Res<'w, MaterialBindGroupAllocators>,
    meshes: Res<'w, RenderAssets<RenderMesh>>,
    allocator: Res<'w, MeshAllocator>,
    specialized: Res<'w, SpecializedMaterialPipelineCache>,
    cache: Res<'w, PipelineCache>,
    opaque: Res<'w, ViewBinnedRenderPhases<Opaque3d>>,
    transparent: Res<'w, ViewSortedRenderPhases<Transparent3d>>,
}

#[derive(Default)]
struct State {
    tracker: Tracker,
    entities: [Option<MainEntity>; SLOTS],
    pipelines: [Option<CachedRenderPipelineId>; SLOTS],
    view: Option<bool>,
    views: Option<usize>,
    beat: Option<u32>,
}

fn observe(g: Gates, input: Res<Input>, mut state: Local<State>) {
    let frame = input.frame;
    // The camera's own view: shadow cascades carry the camera as their auxiliary entity instead.
    let view = input.camera.and_then(|camera| {
        g.views.iter().find(|(view, _)| {
            let id = view.retained_view_entity;
            id.main_entity == camera && id.auxiliary_entity.is_none() && id.subview_index == 0
        })
    });
    let key = view.map(|(view, _)| view.retained_view_entity);
    let opaque = key.and_then(|key| g.opaque.get(&key));
    let transparent = key.and_then(|key| g.transparent.get(&key));
    // Every active 3D camera has an Opaque3d phase, and a stopped one loses it.
    let views = g.opaque.len();
    if state.views != Some(views) {
        state.views = Some(views);
        // The phase's own batch set list is private to bevy_render. Count what it is built from.
        let sets = opaque.map_or(0, |p| p.multidrawable_meshes.len() + p.batchable_meshes.len() + p.unbatchable_meshes.len());
        let binned = opaque.map_or(0, |p| p.nvf_binned_len());
        let items = transparent.map_or(0, |p| p.items.len());
        info!("sky gate: frame {frame} phase opaque_batch_sets={sets} opaque_binned={binned} transparent_items={items} views={views}");
    }
    if state.view != Some(view.is_some()) {
        state.view = Some(view.is_some());
        info!("sky gate: frame {frame} view={}", view.is_some() as u8);
    }
    let mut now = [None; SLOTS];
    if let Some((_, visible)) = view {
        let class = visible.and_then(|v| v.get::<Mesh3d>());
        let pipelines = key.and_then(|key| g.specialized.get(&key));
        for (slot, part) in input.parts.iter().enumerate() {
            let Some(part) = part else { continue };
            let e = part.entity;
            let instance = g.mesh_instances.render_mesh_queue_data(e).map(|m| m.mesh_asset_id());
            let material = g.material_instances.instances.get(&e).map(|i| i.asset_id);
            // The assets the queue looks up. Without the render world's instance, the ones the main
            // world names, so that a missing instance does not take the asset gates down with it.
            let mesh = instance.unwrap_or(part.mesh);
            let asset = material.or(part.material);
            let prepared = asset.and_then(|id| g.materials.get(id));
            let bound = asset.zip(prepared).is_some_and(|(id, m)| {
                g.allocators.get(&id.type_id()).and_then(|a| a.get(m.binding.group)).is_some_and(|slab| slab.bind_group().is_some())
            });
            let pipeline = pipelines.and_then(|p| p.get(&e)).copied();
            // Order as in GATES.
            now[slot] = Some(pack([
                part.shown,
                part.seen,
                class.is_some_and(|c| {
                    c.entities_cpu_culling.binary_search_by_key(&e, |(_, main)| *main).is_ok() || c.entities_gpu_culling.contains_key(&e)
                }),
                instance.is_some(),
                material.is_some(),
                prepared.is_some(),
                bound,
                g.meshes.get(mesh).is_some(),
                g.allocator.mesh_slabs(&mesh).is_some(),
                pipeline.is_some(),
                pipeline.is_some_and(|id| g.cache.get_render_pipeline(id).is_some()),
                // The dome is opaque and the clouds blend. Either retained phase counts.
                opaque.is_some_and(|p| p.nvf_is_binned(e)) || transparent.is_some_and(|p| p.items.contains_key(&(Entity::PLACEHOLDER, e))),
            ]));
            if state.entities[slot] != Some(e) {
                state.entities[slot] = Some(e);
                info!("sky gate: frame {frame} {} entity={}", Label(slot), e.id());
            }
            if let (Some(old), Some(new)) = (state.pipelines[slot], pipeline) {
                if old != new {
                    info!("sky gate: frame {frame} {} pipeline-id {}->{}", Label(slot), old.id(), new.id());
                }
            }
            if pipeline.is_some() {
                state.pipelines[slot] = pipeline;
            }
        }
        // Without the view nothing can be read, so the parts keep their last state.
        state.tracker.step(&now, &mut |line| info!("sky gate: frame {frame} {line}"));
    }
    if state.beat.is_none_or(|last| frame.wrapping_sub(last) >= HEARTBEAT) {
        state.beat = Some(frame);
        info!("sky gate: frame {frame} heartbeat {}", heartbeat(&now, view.is_some()));
    }
}

// Standalone start
/// What must hold for a part to be drawn, in the order it is decided. Bit `i` of a mask is `GATES[i]`.
const GATES: [&str; 12] =
    ["shown", "viewvis", "visible", "instance", "mat-inst", "material", "bindgroup", "mesh", "slabs", "pipeline", "compiled", "queued"];
const ALL: u16 = (1 << GATES.len()) - 1;
const SHOWN: u16 = 1;
/// The dome and four cloud layers in two sets.
const SLOTS: usize = 9;
const HEARTBEAT: u32 = 300;

/// `dome`, or `cloud<2*layer+set>`.
struct Label(usize);

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.0 {
            0 => f.write_str("dome"),
            n => write!(f, "cloud{}", n - 1),
        }
    }
}

fn pack(gates: [bool; GATES.len()]) -> u16 {
    gates.iter().enumerate().fold(0, |bits, (i, on)| bits | u16::from(*on) << i)
}

fn legend() -> String {
    GATES.iter().enumerate().map(|(i, gate)| format!("{gate}={:03x}", 1 << i)).collect::<Vec<_>>().join(" ")
}

fn heartbeat(now: &[Option<u16>; SLOTS], view: bool) -> String {
    let mut line = format!("parts={} view={}", now.iter().flatten().count(), view as u8);
    for (slot, bits) in now.iter().enumerate() {
        if let Some(bits) = bits {
            line += &format!(" {}={bits:03x}", Label(slot));
        }
    }
    line
}

/// The gates of each part as last compared. `None`: there was no such part.
#[derive(Default)]
struct Tracker {
    last: [Option<u16>; SLOTS],
    bad: bool,
}

impl Tracker {
    /// One line for every gate that changed since the last call, then `all-ok` when the last
    /// shown part with a gate down has them all again.
    fn step(&mut self, now: &[Option<u16>; SLOTS], out: &mut dyn FnMut(fmt::Arguments)) {
        let mut bad = false;
        for (slot, bits) in now.iter().enumerate() {
            // A part the game hides is not expected to pass anything else: only `shown` is reported
            // for it, and it comes back as a new part does.
            let now = bits.map(|bits| if bits & SHOWN == 0 { ALL & !SHOWN } else { bits });
            match (self.last[slot], now) {
                (Some(_), None) => out(format_args!("{} gone", Label(slot))),
                // A new part starts from every gate passing, so only what it lacks is reported.
                (last, Some(now)) => {
                    let changed = (last.unwrap_or(ALL) ^ now) & if now & SHOWN == 0 { SHOWN } else { ALL };
                    for (i, gate) in GATES.iter().enumerate() {
                        if changed >> i & 1 == 1 {
                            out(format_args!("{} {gate}={}", Label(slot), now >> i & 1));
                        }
                    }
                    bad |= now & SHOWN != 0 && now != ALL;
                }
                (None, None) => {}
            }
            self.last[slot] = now;
        }
        if self.bad && !bad {
            out(format_args!("all-ok"));
        }
        self.bad = bad;
    }
}
