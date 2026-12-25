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
//!
//! The cap lets a cell be seen, not the LOD terrain under it be cut [design]. A cell let
//! go at the cap faded in, came to rest and counted as fully drawn (full_detail.rs
//! `DrawnCells::full`), so lod.rs cut the LOD terrain out under it while its own ground
//! still waited behind the upload limit: the distant ground went blank before the nearer
//! ground appeared [observed: owner, overlooking Mojave Outpost; hypothesis that this is
//! its cause, from the code and the desktop log of the instrumented (slow) build: `24 of
//! them let go at the 5 s cap, longest 5.03 s`, each with 4-10 meshes not uploaded; an
//! ordinary build stayed under the cap there, 0 of 24, longest 3.83 s. Round 15 raised the
//! cap from 3 s to 5 s and left the cut]. So a cell let go at the cap is watched on for
//! its ground alone ([`Ground`]: its drawn land meshes, terrain.rs `LandMesh`, and their
//! materials), and until that is on the GPU it is left out of the fully drawn cells
//! ([`GpuReady::ground_gate`]): its objects fade in as before, the LOD terrain keeps
//! drawing under it (pushed behind the loaded terrain, lod.rs), and is cut once, when the
//! ground is there, or after [`GROUND_CAP_SECS`]. A cell that was ready before the cap has
//! its ground by then and is never watched on.
//!
//! What this costs a frame [design: the first version of the hold cost Save 6 4.8 % in its
//! per-frame check, since reduced; this must not bring that back]: while no cell waits for
//! its ground, which is always but after a cap, one atomic read in `DrawnCells::full` and one
//! in [`watch_cells`], no lock, no allocation; in the render world one emptiness test under
//! the lock [`report`] already holds. While cells wait: one lock a frame in the LOD's update
//! and a hash lookup per fully drawn cell, the waiting cells' direct children walked every
//! [`GROUND_NAME_FRAMES`] frames into vectors kept between frames, and a lookup per ground
//! mesh (a handful a cell) in the render world.

use crate::grass::GrassMaterial;
use crate::terrain::{LandMesh, TerrainMaterial};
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
use bevy::platform::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// The longest a cell is held hidden waiting for the GPU (real seconds) [engineering choice:
/// the post-load queue drained 4-5 s after the screen in the Save 6 / Save 11 captures; a cell must never
/// stay hidden for long, so past this it fades in as before].
pub const HOLD_CAP_SECS: f32 = 5.0;

/// The longest the LOD terrain stays under a cell let go at [`HOLD_CAP_SECS`] for the cell's
/// own ground (real seconds from when it was let go) [engineering choice: a fallback should
/// the ground never be reported, not the expected path: the post-load queue drained in
/// 4-5 s in the captures above; and waiting costs nothing to look at, the LOD under ground
/// that is drawn is pushed behind it (lod.rs)]. Past it the cut goes ahead as before, with
/// a warning.
pub const GROUND_CAP_SECS: f32 = 30.0;

/// Frames between two namings of a waiting cell's ground [engineering choice: 4 x 4 near
/// swaps a quadrant's meshes for ones already on the GPU (terrain_lod.rs), so a name a few
/// frames old only keeps the LOD those frames longer].
const GROUND_NAME_FRAMES: u32 = 8;

/// The watched cells, shared by the main and render worlds; and how many cells wait for
/// their ground ([`Inner::ground`]'s length, written under the lock), read without it.
#[derive(Resource, Clone, Default)]
pub struct GpuReady(Arc<Mutex<Inner>>, Arc<AtomicUsize>);

#[derive(Default)]
struct Inner {
    cells: HashMap<Entity, Watch>,
    no_renderer: bool,
    /// Cells held at least one frame, cells that hit the cap, the longest hold (s): for the
    /// exit summary.
    held: usize,
    capped: usize,
    longest: f32,
    /// The cells let go at the cap whose ground is not known to be on the GPU (module
    /// notes), and what became of the others.
    ground: HashMap<Entity, Ground>,
    cuts: Cuts,
}

/// The ground of a cell let go at the cap: its drawn land meshes (the base and the texture
/// layers over it, terrain.rs `LandMesh`) and their materials, as the main world last named
/// them ([`GpuReady::name_ground`]). Dropped once the render world finds them all on the GPU.
struct Ground {
    meshes: Vec<AssetId<Mesh>>,
    materials: Vec<UntypedAssetId>,
    /// When the cell was let go.
    since: Instant,
    /// Named since: the render world answers only then (an unnamed ground waits).
    named: bool,
    /// When the LOD cut was first put off for it ([`GroundGate::waits`]): the cell was fully
    /// drawn from then on. `None`: its ground came (so far) before the cut was due.
    gated: Option<Instant>,
}

/// How a ground wait ended.
enum GroundEnd {
    /// Its meshes and materials are on the GPU.
    In,
    /// [`GROUND_CAP_SECS`] passed with this many meshes and materials missing.
    GaveUp(usize, usize),
    /// Its cell is drawn no more.
    Gone,
}

/// The LOD cuts put off for a cell's ground, for the exit summary: how many, the longest
/// (s), and the ground waits given up at [`GROUND_CAP_SECS`].
#[derive(Default)]
struct Cuts {
    delayed: usize,
    longest: f32,
    gave_up: usize,
}

impl Cuts {
    /// Ground wait `w` is over (`end`): counted if it put a cut off; the first few logged.
    fn done(&mut self, w: &Ground, end: GroundEnd) {
        if let Some(delay) = w.gated.map(|t| t.elapsed().as_secs_f32()) {
            self.delayed += 1;
            self.longest = self.longest.max(delay);
            if self.delayed <= 5 && matches!(end, GroundEnd::In) {
                info!(
                    "gpu ready: the LOD terrain stayed {delay:.2} s longer under a cell let go at the cap, until its ground was on the GPU ({} meshes, {} materials, {:.2} s after it was let go)",
                    w.meshes.len(),
                    w.materials.len(),
                    w.since.elapsed().as_secs_f32()
                );
            }
        }
        if let GroundEnd::GaveUp(meshes, materials) = end {
            self.gave_up += 1;
            if self.gave_up <= 5 {
                warn!(
                    "gpu ready: a cell's ground was not on the GPU {GROUND_CAP_SECS:.0} s after it was let go at the cap ({meshes} of {} meshes, {materials} of {} materials missing); the LOD terrain is cut out under it as before",
                    w.meshes.len(),
                    w.materials.len()
                );
            }
        }
    }
}

impl Inner {
    /// Render world: end each named ground wait whose meshes are all in (`mesh_in`:
    /// uploaded, with its buffer slabs) and whose materials are prepared (`material_in`), or
    /// that has waited [`GROUND_CAP_SECS`]. How many still wait.
    fn check_ground(&mut self, mesh_in: impl Fn(&AssetId<Mesh>) -> bool, material_in: impl Fn(&UntypedAssetId) -> bool) -> usize {
        let Inner { ground, cuts, .. } = self;
        ground.retain(|_, w| {
            if !w.named {
                return true;
            }
            let meshes = w.meshes.iter().filter(|id| !mesh_in(id)).count();
            let materials = w.materials.iter().filter(|id| !material_in(id)).count();
            if meshes + materials == 0 {
                cuts.done(w, GroundEnd::In);
                return false;
            }
            if w.since.elapsed().as_secs_f32() < GROUND_CAP_SECS {
                return true;
            }
            cuts.done(w, GroundEnd::GaveUp(meshes, materials));
            false
        });
        ground.len()
    }
}

/// The ground waits, locked for one look by the LOD's cut ([`GpuReady::ground_gate`]).
pub struct GroundGate<'a>(MutexGuard<'a, Inner>);

impl GroundGate<'_> {
    /// Whether the LOD terrain stays under cell entity `e`, which is fully drawn: it was let
    /// go at the cap and its ground is not known to be on the GPU. Notes when the cut was
    /// first put off, for the summary.
    pub fn waits(&mut self, e: Entity) -> bool {
        let Some(w) = self.0.ground.get_mut(&e) else { return false };
        if w.gated.is_none() {
            w.gated = Some(Instant::now());
        }
        true
    }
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
            // [design] Seen from now on, but the LOD terrain stays under it until its own
            // ground is on the GPU (module notes): named by `watch_cells` later this frame.
            g.ground.entry(e).or_insert_with(|| Ground { meshes: Vec::new(), materials: Vec::new(), since: Instant::now(), named: false, gated: None });
            self.1.store(g.ground.len(), Ordering::Relaxed);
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

    /// Whether any cell let go at the cap waits for its ground: one atomic read, no lock
    /// (false without a renderer and with `NVF_GPU_HOLD=0`, where no cell is ever held).
    pub fn ground_waiting(&self) -> bool {
        self.1.load(Ordering::Relaxed) != 0
    }

    /// The cells whose LOD terrain cut waits for their ground, for full_detail.rs
    /// `DrawnCells::full`; `None` (and no lock taken) while there is none.
    pub fn ground_gate(&self) -> Option<GroundGate<'_>> {
        self.ground_waiting().then(|| GroundGate(self.0.lock().expect("gpu ready")))
    }

    /// Main world: name the ground of each waiting cell that is not named yet, or of all of
    /// them (`again`: the 4 x 4 near may have swapped meshes since), with `parts`, which
    /// adds a cell's drawn land meshes and their materials to the vectors given (kept
    /// between frames). A cell not `alive` (drawn no more) or without ground of its own
    /// stops waiting.
    fn name_ground(&self, again: bool, alive: impl Fn(Entity) -> bool, mut parts: impl FnMut(Entity, &mut Vec<AssetId<Mesh>>, &mut Vec<UntypedAssetId>)) {
        let mut g = self.0.lock().expect("gpu ready");
        let Inner { ground, cuts, .. } = &mut *g;
        ground.retain(|e, w| {
            if !alive(*e) {
                cuts.done(w, GroundEnd::Gone);
                return false;
            }
            if again || !w.named {
                w.meshes.clear();
                w.materials.clear();
                parts(*e, &mut w.meshes, &mut w.materials);
                w.named = true;
            }
            // No landscape here: nothing to wait for (never counted as a cut put off for
            // long: at most the frames since it was let go).
            if w.meshes.is_empty() {
                cuts.done(w, GroundEnd::In);
                return false;
            }
            true
        });
        self.1.store(g.ground.len(), Ordering::Relaxed);
    }

    /// The exit summary's line: the holds, then the LOD cuts put off for a let-go cell's
    /// ground (those still waiting at the exit counted in).
    pub fn summary(&self) -> String {
        let g = self.0.lock().expect("gpu ready");
        let waiting = g.ground.values().filter_map(|w| w.gated.map(|t| t.elapsed().as_secs_f32()));
        let (delayed, longest) = waiting.fold((g.cuts.delayed, g.cuts.longest), |(n, most), d| (n + 1, most.max(d)));
        format!(
            "cells held hidden until their meshes and materials were on the GPU: {}, {} of them let go at the {HOLD_CAP_SECS:.0} s cap, longest {:.2} s; the LOD terrain cut put off under {delayed} of those until their ground was on the GPU, longest {longest:.2} s, {} given up at the {GROUND_CAP_SECS:.0} s cap",
            g.held, g.capped, g.longest, g.cuts.gave_up
        )
    }

    /// Cell `e` let go at the cap with its ground (one mesh) not on the GPU, for other
    /// modules' tests.
    #[cfg(test)]
    pub(crate) fn let_go_for_test(&self, e: Entity) {
        let mut g = self.0.lock().expect("gpu ready");
        let mesh = AssetId::<Mesh>::from(bevy::asset::uuid::Uuid::from_u128(u128::from(e.to_bits())));
        g.ground.insert(e, Ground { meshes: vec![mesh], materials: Vec::new(), since: Instant::now(), named: true, gated: None });
        self.1.store(g.ground.len(), Ordering::Relaxed);
    }

    /// The render world's answer that every waiting cell's ground is on the GPU, for other
    /// modules' tests.
    #[cfg(test)]
    pub(crate) fn ground_in_for_test(&self) {
        let left = self.0.lock().expect("gpu ready").check_ground(|_| true, |_| true);
        self.1.store(left, Ordering::Relaxed);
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

/// A land mesh's mesh, whether it is drawn, and its material (folded or not, terrain.rs).
type LandParts<'a> = (&'a Mesh3d, &'a Visibility, Option<&'a MeshMaterial3d<TerrainMaterial>>, Option<&'a MeshMaterial3d<NifMaterial>>);

/// Name the meshes and materials of each cell starting to fade in from hidden (loaded or
/// ring); forget the cells that are not fading in any more. Then, while cells let go at the
/// cap wait for it, name their ground (module notes).
#[allow(clippy::too_many_arguments)]
pub fn watch_cells(
    ready: Res<GpuReady>,
    streamer: Res<Streamer>,
    ring: Option<Res<crate::full_detail::FullDetailRing>>,
    children: Query<&Children>,
    parts: Query<Parts>,
    names: Query<(Option<&Name>, Option<&ChildOf>)>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    land: Query<LandParts, With<LandMesh>>,
    mut frame: Local<u32>,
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
    // [design] The ground of the cells let go at the cap, for the LOD's cut (module notes).
    // Nearly always none waits: one atomic read and out.
    if !ready.ground_waiting() {
        return;
    }
    // Frames since every waiting cell's ground was last named.
    *frame += 1;
    let again = *frame >= GROUND_NAME_FRAMES;
    if again {
        *frame = 0;
    }
    let ring = ring.as_deref();
    ready.name_ground(
        again,
        |e| streamer.loaded.values().any(|&cell| cell == e) || ring.is_some_and(|r| r.cells.values().any(|s| s.entity == e)),
        |e, meshes, materials| {
            // A cell's land meshes are its own children (terrain.rs `NearDraw::spawn`); a
            // hidden one is a 4 x 4 near redraw waiting for its swap (terrain_lod.rs), not
            // drawn yet and watched there.
            for &k in children.get(e).map_or(&[][..], |c| &c[..]) {
                let Ok((mesh, visibility, folded, nif)) = land.get(k) else { continue };
                if *visibility == Visibility::Hidden {
                    continue;
                }
                meshes.push(mesh.id());
                if let Some(m) = folded.map(|m| m.id().untyped()).or_else(|| nif.map(|m| m.id().untyped())) {
                    materials.push(m);
                }
            }
        },
    );
}

fn report_exit(mut exit: MessageReader<AppExit>, ready: Res<GpuReady>) {
    if exit.read().last().is_some() {
        info!("gpu ready: {}", ready.summary());
    }
}

/// Render world: mark each watched cell ready once every mesh is uploaded with its slab and
/// every material is prepared; then the same for the ground of the cells let go at the cap
/// ([`Inner::check_ground`]), only while any waits.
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
    if !g.ground.is_empty() {
        let left = g.check_ground(|id| meshes.get(*id).is_some() && allocator.mesh_slabs(id).is_some(), |id| materials.get(*id).is_some());
        shared.1.store(left, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn mesh(k: u128) -> AssetId<Mesh> {
        AssetId::<Mesh>::from(bevy::asset::uuid::Uuid::from_u128(k))
    }

    fn cell(k: u32) -> Entity {
        Entity::from_raw_u32(k).unwrap()
    }

    impl GpuReady {
        /// Cell `e` has been watched, and its ground waited for, `secs` longer.
        fn age(&self, e: Entity, secs: f32) {
            let mut g = self.0.lock().unwrap();
            let earlier = |t: Instant| t.checked_sub(Duration::from_secs_f32(secs)).expect("the clock reaches back");
            if let Some(w) = g.cells.get_mut(&e) {
                w.since = earlier(w.since);
            }
            if let Some(w) = g.ground.get_mut(&e) {
                w.since = earlier(w.since);
            }
        }

        /// The render world's answer for the ground: the meshes in `on_gpu` are in, every
        /// material is.
        fn answer(&self, on_gpu: &[AssetId<Mesh>]) {
            let left = self.0.lock().unwrap().check_ground(|id| on_gpu.contains(id), |_| true);
            self.1.store(left, Ordering::Relaxed);
        }

        /// Name every waiting cell's ground as `ground` (all alive).
        fn name(&self, again: bool, ground: &[AssetId<Mesh>]) {
            self.name_ground(again, |_| true, |_, meshes, _| meshes.extend_from_slice(ground));
        }

        fn waits(&self, e: Entity) -> bool {
            self.ground_gate().is_some_and(|mut g| g.waits(e))
        }
    }

    /// A cell let go at the cap is seen, but the LOD's cut waits for its ground: not while
    /// the ground is unnamed or partly uploaded, over once all of it is in, and counted in
    /// the summary only because the cut was put off.
    #[test]
    fn a_cell_let_go_at_the_cap_waits_for_its_ground() {
        let r = GpuReady::default();
        let e = cell(1);
        assert!(r.holds(e), "not watched yet: held");
        r.watch(e, vec![mesh(1), mesh(2), mesh(3)], Vec::new(), Vec::new());
        assert!(r.holds(e), "watched, not on the GPU");
        assert!(!r.ground_waiting() && r.ground_gate().is_none(), "held, not let go: no ground wait, no lock");
        r.age(e, HOLD_CAP_SECS);
        assert!(!r.holds(e), "let go at the cap");
        assert!(!r.holds(e), "and stays let go");
        assert!(r.ground_waiting());
        // The render world answers only for a named ground.
        r.answer(&[mesh(1), mesh(2), mesh(3)]);
        assert!(r.ground_waiting(), "unnamed: still waiting");
        // Its ground: meshes 1 and 2 (3 is an object's).
        r.name(false, &[mesh(1), mesh(2)]);
        r.answer(&[mesh(1)]);
        assert!(r.waits(e), "one ground mesh still queued: the LOD stays");
        assert!(!r.waits(cell(2)), "another cell is not gated");
        r.answer(&[mesh(1), mesh(2)]);
        assert!(!r.ground_waiting() && r.ground_gate().is_none(), "its ground is in, whatever the objects: the cut goes ahead");
        assert!(!r.waits(e));
        let s = r.summary();
        assert!(s.starts_with("cells held hidden until their meshes and materials were on the GPU: 1, 1 of them let go at the 5 s cap, longest 5."), "{s}");
        assert!(s.contains("; the LOD terrain cut put off under 1 of those until their ground was on the GPU, longest 0.") && s.ends_with(", 0 given up at the 30 s cap"), "{s}");
    }

    /// A cell whose parts all came before the cap is never watched on: its ground is among
    /// them. Nor is a cut counted that was never due while the ground was out.
    #[test]
    fn a_ready_cell_and_an_ungated_wait_put_no_cut_off() {
        let r = GpuReady::default();
        let (a, b) = (cell(1), cell(2));
        r.watch(a, vec![mesh(1)], Vec::new(), Vec::new());
        r.0.lock().unwrap().cells.get_mut(&a).unwrap().ready = true;
        r.age(a, HOLD_CAP_SECS + 1.0);
        assert!(!r.holds(a));
        assert!(!r.ground_waiting(), "ready before the cap: no ground wait");
        // B is let go, and its ground comes while it still fades in (the gate never asked).
        r.watch(b, vec![mesh(2)], Vec::new(), Vec::new());
        r.age(b, HOLD_CAP_SECS);
        assert!(!r.holds(b));
        r.name(false, &[mesh(2)]);
        r.answer(&[mesh(2)]);
        assert!(!r.ground_waiting());
        assert!(r.summary().contains("put off under 0 of those"), "{}", r.summary());
    }

    /// Without a renderer (tests, tools; `NVF_GPU_HOLD=0` sets the same flag) nothing is
    /// held and no cell ever waits for its ground: the LOD's cut is as it was.
    #[test]
    fn without_a_renderer_nothing_is_held_or_gated() {
        let r = GpuReady::default();
        r.0.lock().unwrap().no_renderer = true;
        let e = cell(1);
        assert!(!r.holds(e));
        r.watch(e, vec![mesh(1)], Vec::new(), Vec::new());
        r.age(e, HOLD_CAP_SECS + 1.0);
        assert!(!r.holds(e));
        assert!(!r.ground_waiting() && r.ground_gate().is_none());
        assert!(r.summary().contains(": 0, 0 of them let go") && r.summary().contains("put off under 0 of those"), "{}", r.summary());
    }

    /// The ground is named again every few frames: after 4 x 4 near swapped a quadrant's
    /// meshes, the old ids never come and the new ones are what counts. A cell without
    /// landscape, or drawn no more, stops waiting.
    #[test]
    fn the_ground_follows_swapped_meshes_and_gone_cells() {
        let r = GpuReady::default();
        let (a, b, c) = (cell(1), cell(2), cell(3));
        for e in [a, b, c] {
            r.watch(e, vec![mesh(9)], Vec::new(), Vec::new());
            r.age(e, HOLD_CAP_SECS);
            assert!(!r.holds(e));
        }
        // A has ground (mesh 1), B none of its own, C is unloaded.
        r.name_ground(false, |e| e != c, |e, meshes, _| meshes.extend((e == a).then(|| mesh(1))));
        assert!(r.waits(a) && !r.waits(b) && !r.waits(c));
        // Not named again: the old name stays (no walk of the cell's children).
        r.name_ground(false, |_| true, |_, _, _| panic!("named already"));
        // Swapped: mesh 1 is gone for good, mesh 2 is drawn and on the GPU.
        r.answer(&[mesh(2)]);
        assert!(r.waits(a), "the old name still waits");
        r.name(true, &[mesh(2)]);
        r.answer(&[mesh(2)]);
        assert!(!r.ground_waiting());
    }

    /// The fallback: a ground never reported is given up after [`GROUND_CAP_SECS`], counted
    /// in the summary, and the cut goes ahead as before.
    #[test]
    fn a_ground_never_reported_is_given_up() {
        let r = GpuReady::default();
        let e = cell(1);
        r.watch(e, vec![mesh(1)], Vec::new(), Vec::new());
        r.age(e, HOLD_CAP_SECS);
        assert!(!r.holds(e));
        r.name(false, &[mesh(1)]);
        r.answer(&[]);
        assert!(r.waits(e));
        r.age(e, GROUND_CAP_SECS - 1.0);
        r.answer(&[]);
        assert!(r.waits(e), "within the cap");
        r.age(e, 1.0);
        r.answer(&[]);
        assert!(!r.ground_waiting() && !r.waits(e));
        let s = r.summary();
        assert!(s.contains("put off under 1 of those") && s.ends_with(", 1 given up at the 30 s cap"), "{s}");
    }
}

/// The renderer's per-frame limit on new assets (vendor/bevy_render `render_asset.rs`,
/// `RenderAsset::nvf_counted`), tested here: the vendored crate has no tests of its own.
#[cfg(test)]
mod upload_limit_tests {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;
    use bevy::render::render_asset::{prepare_assets, ExtractedAssets, PrepareAssetError, PrepareNextFrameAssets, RenderAsset, RenderAssetBytesPerFrameLimiter, RenderAssets};

    #[derive(Asset, bevy::reflect::TypePath, Clone)]
    struct Source {
        bytes: usize,
        counted: bool,
    }
    struct Prepared;

    impl RenderAsset for Prepared {
        type SourceAsset = Source;
        type Param = ();

        fn byte_len(source: &Source) -> Option<usize> {
            Some(source.bytes)
        }

        fn nvf_counted(source: &Source) -> bool {
            source.counted
        }

        fn prepare_asset(
            _: Source,
            _: AssetId<Source>,
            _: &mut bevy::ecs::system::SystemParamItem<()>,
            _: Option<&Self>,
        ) -> Result<Self, PrepareAssetError<Source>> {
            Ok(Prepared)
        }
    }

    /// How many of `n` assets a frame prepares, frame after frame, with a byte limit that
    /// textures have used up already.
    fn frames(n: u128, counted: bool, limit: Option<usize>) -> Vec<usize> {
        let mut world = World::new();
        world.insert_resource(ExtractedAssets::<Prepared> {
            extracted: (0..n)
                .map(|i| (AssetId::Uuid { uuid: bevy::asset::uuid::Uuid::from_u128(i + 1) }, Source { bytes: 1000, counted }))
                .collect(),
            removed: Default::default(),
            modified: Default::default(),
            added: Default::default(),
        });
        world.init_resource::<RenderAssets<Prepared>>();
        world.init_resource::<PrepareNextFrameAssets<Prepared>>();
        let mut out = Vec::new();
        let mut before = 0;
        for _ in 0..4 {
            world.insert_resource(RenderAssetBytesPerFrameLimiter {
                max_bytes: limit,
                bytes_written: std::sync::atomic::AtomicUsize::new(limit.unwrap_or(0)),
            });
            world.run_system_once(prepare_assets::<Prepared>).unwrap();
            assert!(!counted || world.resource::<RenderAssetBytesPerFrameLimiter>().bytes_written.load(std::sync::atomic::Ordering::Relaxed) == limit.unwrap_or(0));
            let now = world.resource::<RenderAssets<Prepared>>().iter().count();
            out.push(now - before);
            before = now;
        }
        out
    }

    #[test]
    fn counted_assets_do_not_wait_behind_others_bytes() {
        assert_eq!(frames(150, true, Some(4096)), [64, 64, 22, 0]);
        assert_eq!(frames(150, false, Some(4096)), [0, 0, 0, 0]);
        assert_eq!(frames(150, true, None), [150, 0, 0, 0], "no limit behind a loading screen");
    }
}
