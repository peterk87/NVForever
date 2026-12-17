//! A streamed cell fades in only once its meshes and materials are on the GPU (round 15,
//! NVForever perf; owner, 2026-12-14: "the right textures pop up nearly instantly but then
//! those disappear and are missing for a few seconds then they come back").
//!
//! The cell fades (fade.rs) ran on time alone, and so did the cut of the distant LOD
//! terrain under a fully drawn cell (lod.rs). Uploads to the GPU wait behind the per-frame
//! byte limit (world.rs `upload_bytes_per_frame`, 4 MiB raised to 8/12 while frames are
//! fast), and after a load the queue holds seconds of work: a loaded or full-detail ring
//! cell faded in and cut the LOD terrain out under itself while its own ground was still
//! queued, so a band of ground went missing for 2-3 s [observed: Save 6 and Save 11 frames
//! every 0.5 s after the load, round10/shots; gone with `NVF_PLAY_TEST_UPLOAD_BYTES` at
//! 1 GiB].
//!
//! Each cell entity that starts fading in from hidden is watched here: [`watch_cells`]
//! names its descendants' meshes and materials (the cell-fade materials, fade.rs
//! `Fading`); the render world ([`report`]) marks it ready once every mesh is uploaded with
//! its buffer slab and every material is prepared (a material prepares only once its
//! textures are on the GPU). Until then the cell is held hidden at level 0 ([`GpuReady::holds`],
//! world.rs and full_detail.rs), the LOD standing in for it, for at most [`HOLD_CAP_SECS`].
//! Without a renderer (tests, tools) nothing is held; `NVF_GPU_HOLD=0` turns the hold off.

use crate::grass::GrassMaterial;
use crate::terrain::TerrainMaterial;
use crate::tree::{BarkMaterial, LeafMaterial};
use crate::world::Streamer;
use bevy::asset::UntypedAssetId;
use bevy::pbr::PreparedMaterial;
use bevy::prelude::*;
use bevy::render::erased_render_asset::ErasedRenderAssets;
use bevy::render::mesh::{allocator::MeshAllocator, RenderMesh};
use bevy::render::render_asset::RenderAssets;
use bevy::render::{Render, RenderApp, RenderSystems};
use nvf_assets::NifMaterial;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The longest a cell is held hidden waiting for the GPU (real seconds) [engineering choice:
/// the post-load queue drained 4-5 s after the screen in the Save 6 / Save 11 captures; a cell must never
/// stay hidden for long, so past this it fades in as before].
pub const HOLD_CAP_SECS: f32 = 5.0;

/// The watched cells, shared by the main and render worlds.
#[derive(Resource, Clone, Default)]
pub struct GpuReady(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    cells: HashMap<Entity, Watch>,
    no_renderer: bool,
    /// Cells held at least one frame, cells that hit the cap, the longest hold (s): for the
    /// exit summary.
    held: usize,
    capped: usize,
    longest: f32,
}

struct Watch {
    meshes: Vec<AssetId<Mesh>>,
    materials: Vec<UntypedAssetId>,
    since: Instant,
    ready: bool,
    counted: bool,
    /// What the render world last found missing: meshes not uploaded, meshes without their
    /// buffer slabs, materials not prepared (for the log when the cap lets a cell go).
    missing: [usize; 3],
    /// The missing meshes' ids (render world) and each mesh's entity name (main world), for
    /// that log line.
    missing_ids: Vec<AssetId<Mesh>>,
    names: Vec<(AssetId<Mesh>, String)>,
    /// Modified events seen for its meshes while watched (diagnostic).
    modified: usize,
}

impl GpuReady {
    /// Whether cell entity `e`, at level 0 and fading in, stays hidden this frame: not yet
    /// watched (named next frame), or watched and not on the GPU, within the cap.
    pub fn holds(&self, e: Entity) -> bool {
        let mut g = self.0.lock().expect("gpu ready");
        if g.no_renderer {
            return false;
        }
        let Some(w) = g.cells.get_mut(&e) else { return true };
        if w.ready {
            return false;
        }
        let waited = w.since.elapsed().as_secs_f32();
        let first = !w.counted;
        w.counted = true;
        if waited >= HOLD_CAP_SECS {
            w.ready = true;
            let (m, n, miss, modified) = (w.meshes.len(), w.materials.len(), w.missing, w.modified);
            let named: Vec<String> = w.missing_ids.iter().take(6).map(|id| w.names.iter().find(|(m, _)| m == id).map_or_else(|| format!("{id:?}"), |(_, n)| n.clone())).collect();
            g.capped += 1;
            if g.capped <= 5 {
                info!("gpu ready: a cell let go at the {HOLD_CAP_SECS:.0} s cap: of {m} meshes {} not uploaded ({}), {} without slabs; of {n} materials {} not prepared; {} mesh modifications while held", miss[0], named.join(", "), miss[1], miss[2], modified);
            }
            g.longest = g.longest.max(waited);
            return false;
        }
        if first {
            g.held += 1;
        }
        g.longest = g.longest.max(waited);
        true
    }

    /// Whether cell `e` is watched and not yet ready (its parts are named again each frame:
    /// the 4 x 4 near terrain and the mesh blend swap meshes and materials after the spawn).
    fn needs_names(&self, e: Entity) -> bool {
        self.0.lock().expect("gpu ready").cells.get(&e).is_none_or(|w| !w.ready)
    }

    /// Whether the cap's log line may soon need cell `e`'s part names: only the first
    /// cells to reach the cap are logged, and only in the last second before it (naming
    /// allocates a string per part, too dear to do every frame for every held cell).
    fn names_due(&self, e: Entity) -> bool {
        let g = self.0.lock().expect("gpu ready");
        g.capped < 5 && g.cells.get(&e).is_some_and(|w| w.since.elapsed().as_secs_f32() >= HOLD_CAP_SECS - 1.0)
    }

    /// Name cell `e`'s parts (from now, or again keeping when it was first watched).
    fn watch(&self, e: Entity, meshes: Vec<AssetId<Mesh>>, materials: Vec<UntypedAssetId>, names: Vec<(AssetId<Mesh>, String)>) {
        let mut g = self.0.lock().expect("gpu ready");
        match g.cells.get_mut(&e) {
            Some(w) => {
                if w.meshes != meshes || w.materials != materials {
                    w.meshes = meshes;
                    w.materials = materials;
                }
                if !names.is_empty() {
                    w.names = names;
                }
            }
            None => {
                let ready = meshes.is_empty() && materials.is_empty();
                g.cells.insert(e, Watch { meshes, materials, since: Instant::now(), ready, counted: false, missing: [0; 3], missing_ids: Vec::new(), names, modified: 0 });
            }
        }
    }

    /// Stop watching every cell not in `keep`.
    fn retain(&self, keep: impl Fn(Entity) -> bool) {
        self.0.lock().expect("gpu ready").cells.retain(|e, _| keep(*e));
    }

    /// The exit summary's line.
    pub fn summary(&self) -> String {
        let g = self.0.lock().expect("gpu ready");
        format!(
            "cells held hidden until their meshes and materials were on the GPU: {}, {} of them let go at the {HOLD_CAP_SECS:.0} s cap, longest {:.2} s",
            g.held, g.capped, g.longest
        )
    }
}

pub struct GpuReadyPlugin;

impl Plugin for GpuReadyPlugin {
    fn build(&self, app: &mut App) {
        let ready = GpuReady::default();
        app.insert_resource(ready.clone())
            .add_systems(Update, watch_cells.after(crate::world::stream).after(crate::full_detail::stream).after(crate::fade::fade_cells))
            .add_systems(Last, report_exit.in_set(nvf_assets::ExitReportSet));
        match app.get_sub_app_mut(RenderApp) {
            Some(render) => {
                render.insert_resource(ready.clone()).add_systems(Render, report.in_set(RenderSystems::Cleanup));
            }
            None => ready.0.lock().expect("gpu ready").no_renderer = true,
        }
        if std::env::var("NVF_GPU_HOLD").is_ok_and(|v| v.trim() == "0") {
            info!("NVF_GPU_HOLD=0: cells fade in on time alone, not held for the GPU");
            ready.0.lock().expect("gpu ready").no_renderer = true;
        }
    }
}

/// The meshes and materials of one entity, as `(mesh, material)` ids.
type Parts<'a> = (
    Option<&'a Mesh3d>,
    Option<&'a MeshMaterial3d<NifMaterial>>,
    Option<&'a MeshMaterial3d<nvf_assets::nif_surface_blend::NifBlendMaterial>>,
    Option<&'a MeshMaterial3d<LeafMaterial>>,
    Option<&'a MeshMaterial3d<BarkMaterial>>,
    Option<&'a MeshMaterial3d<GrassMaterial>>,
    Option<&'a MeshMaterial3d<TerrainMaterial>>,
);

/// Name the meshes and materials of each cell starting to fade in from hidden (loaded or
/// ring); forget the cells that are not fading in any more.
pub fn watch_cells(
    ready: Res<GpuReady>,
    streamer: Res<Streamer>,
    ring: Option<Res<crate::full_detail::FullDetailRing>>,
    children: Query<&Children>,
    parts: Query<Parts>,
    names: Query<(Option<&Name>, Option<&ChildOf>)>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
) {
    {
        let mut g = ready.0.lock().expect("gpu ready");
        for ev in mesh_events.read() {
            if let AssetEvent::Modified { id } = ev {
                for w in g.cells.values_mut().filter(|w| !w.ready) {
                    if w.meshes.binary_search(id).is_ok() {
                        w.modified += 1;
                    }
                }
            }
        }
    }
    let mut fresh: Vec<Entity> = Vec::new();
    let mut live: Vec<Entity> = Vec::new();
    for (c, f) in &streamer.fades {
        if f.leaving || f.level > 0.0 {
            continue;
        }
        if let Some(&e) = streamer.loaded.get(c) {
            live.push(e);
        }
    }
    if let Some(ring) = ring.as_deref() {
        for s in ring.cells.values() {
            if !s.leaving && s.level <= 0.0 {
                live.push(s.entity);
            }
        }
    }
    let keep: bevy::platform::collections::HashSet<Entity> = live.iter().copied().collect();
    ready.retain(|e| keep.contains(&e));
    for e in live {
        if ready.needs_names(e) {
            fresh.push(e);
        }
    }
    for e in fresh {
        let named = ready.names_due(e);
        let mut meshes = Vec::new();
        let mut materials = Vec::new();
        let mut labels = Vec::new();
        for d in children.iter_descendants(e) {
            let Ok((mesh, nif, blend, leaf, bark, grass, ground)) = parts.get(d) else { continue };
            let Some(mesh) = mesh else { continue };
            meshes.push(mesh.id());
            if named {
            // The entity's name, or its parent's (shapes under a named model root).
            let label = names.get(d).ok().and_then(|(n, p)| n.map(|n| n.to_string()).or_else(|| p.and_then(|p| names.get(p.parent()).ok()).and_then(|(n, _)| n.map(|n| format!("under {n}")))));
            labels.push((mesh.id(), label.unwrap_or_else(|| "unnamed".into())));
            }
            let m: Option<UntypedAssetId> = nif
                .map(|m| m.id().untyped())
                .or_else(|| blend.map(|m| m.id().untyped()))
                .or_else(|| leaf.map(|m| m.id().untyped()))
                .or_else(|| bark.map(|m| m.id().untyped()))
                .or_else(|| grass.map(|m| m.id().untyped()))
                .or_else(|| ground.map(|m| m.id().untyped()));
            if let Some(m) = m {
                materials.push(m);
            }
        }
        meshes.sort_unstable();
        meshes.dedup();
        materials.sort_unstable();
        materials.dedup();
        ready.watch(e, meshes, materials, labels);
    }
}

fn report_exit(mut exit: MessageReader<AppExit>, ready: Res<GpuReady>) {
    if exit.read().last().is_some() {
        info!("gpu ready: {}", ready.summary());
    }
}

/// Render world: mark each watched cell ready once every mesh is uploaded with its slab and
/// every material is prepared.
fn report(shared: Res<GpuReady>, meshes: Res<RenderAssets<RenderMesh>>, allocator: Res<MeshAllocator>, materials: Res<ErasedRenderAssets<PreparedMaterial>>) {
    let mut g = shared.0.lock().expect("gpu ready");
    for w in g.cells.values_mut().filter(|w| !w.ready) {
        // [local perf r19] One look at each mesh, under the lock the main thread waits for.
        let mut slab = 0;
        w.missing_ids.clear();
        for id in &w.meshes {
            if meshes.get(*id).is_none() {
                w.missing_ids.push(*id);
            } else if allocator.mesh_slabs(id).is_none() {
                slab += 1;
            }
        }
        let up = w.missing_ids.len();
        let mat = w.materials.iter().filter(|id| materials.get(**id).is_none()).count();
        w.missing = [up, slab, mat];
        w.ready = up + slab + mat == 0;
    }
}
