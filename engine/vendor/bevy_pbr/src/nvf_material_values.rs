//! NVForever material values: a change that touches only a material's numbers goes straight
//! to that material's row on the GPU.
//!
//! Upstream has one way for every change of a material. `AssetEvent::Modified` marks each
//! mesh that wears it as changed; the material is cloned at extraction and prepared again;
//! the meshes are extracted, taken out of their bins, specialized and queued again. A
//! flickering lamp needs none of it: its pipeline, textures, bind group and bins are what
//! they were, and a few hundred bytes of its slab differ.
//!
//! So a `Modified` material is compared with what it was ([`NvfMaterialShape`]: pipeline key,
//! alpha mode, depth bias, render method, transmission, images). The first change to a
//! material, and every change to one of those, goes upstream's way. A change to nothing else
//! marks no mesh, and `nvf_extract_material_values` writes the row from the asset itself,
//! without a clone. It checks again, against what the GPU has: the prepared pipeline
//! properties, and every texture, sampler and buffer the material binds, one by one. If any
//! differs nothing is written, and the next frame takes the material upstream's way.
//!
//! A material type that makes a buffer of its own each time it is bound (`#[uniform]`
//! instead of `#[data]`) cannot be changed in place; the first change of the type finds that
//! out ([`Support`]) and all of them keep upstream's way.
//!
//! One thing upstream's way does besides: queued again, a changed blended mesh is drawn after
//! others at its very distance (a glow laid over a pane of the same size).
//! [`nvf_draw_changed_blends_last`] keeps that.
//!
//! `NVF_MATERIAL_VALUES=0` turns it off (bevy_render `nvf_material_values`).

use super::{nvf_quiet_kinds::Left, MaterialMeshIndex, PreparedMaterial};
use crate::{DefaultOpaqueRendererMethod, Material, MeshMaterial3d, Transmissive3d};
use bevy_asset::{AssetEvent, AssetId, Assets};
use bevy_core_pipeline::core_3d::Transparent3d;
use bevy_ecs::{
    prelude::*,
    system::{StaticSystemParam, SystemParam},
};
use bevy_image::Image;
use bevy_material::{AlphaMode, MaterialProperties, OpaqueRendererMethod, RenderPhaseType};
use bevy_platform::{
    collections::{HashMap, HashSet},
    hash::FixedHasher,
};
use bevy_render::{
    erased_render_asset::{nvf_less_cpu_stats, ErasedRenderAssets, ExtractedAssets},
    material_bind_groups::{
        nvf_material_values, nvf_take_material_uploads, MaterialBindGroupAllocators,
        NvfValuesUpdate, RenderMaterialBindings,
    },
    render_asset,
    render_phase::{SortedPhaseItem, SortedRenderPhase, ViewSortedRenderPhases},
    render_resource::{AsBindGroup, BindGroupLayout, PipelineCache},
    renderer::RenderDevice,
    sync_world::{MainEntity, MainEntityHashSet},
    texture::GpuImage,
    Extract,
};
use core::{
    hash::{BuildHasher, Hash, Hasher},
    sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed},
};
use std::{
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};
use tracing::info;

/// What decides how a material is drawn, apart from its numbers: two states of a material
/// with the same shape differ only in what its row on the GPU holds.
pub struct NvfMaterialShape<M: Material> {
    key: M::Data,
    alpha_mode: AlphaMode,
    depth_bias: u32,
    method: OpaqueRendererMethod,
    phase: u8,
    reads_transmission: bool,
    /// A hash of the images it binds, in order.
    images: u64,
}

impl<M: Material> NvfMaterialShape<M> {
    /// The shape of `material` as it is now.
    pub fn of(material: &M) -> Self {
        let mut images = FixedHasher.build_hasher();
        material.nvf_visit_images(&mut |id| id.hash(&mut images));
        Self {
            key: material.bind_group_data(),
            alpha_mode: material.alpha_mode(),
            depth_bias: material.depth_bias().to_bits(),
            method: material.opaque_render_method(),
            phase: nvf_render_phase_type(material) as u8,
            reads_transmission: material.reads_view_transmission_texture(),
            images: images.finish(),
        }
    }
}

impl<M: Material> PartialEq for NvfMaterialShape<M>
where
    M::Data: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.alpha_mode == other.alpha_mode
            && self.depth_bias == other.depth_bias
            && self.method == other.method
            && self.phase == other.phase
            && self.reads_transmission == other.reads_transmission
            && self.images == other.images
    }
}

/// The phase a material is drawn in (upstream's rule, moved here from `prepare_asset`).
pub(super) fn nvf_render_phase_type<M: Material>(material: &M) -> RenderPhaseType {
    match material.alpha_mode() {
        _ if material.reads_view_transmission_texture()
            || material.render_before_transmission() =>
        {
            RenderPhaseType::Transmissive
        }
        AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply => {
            RenderPhaseType::Transparent
        }
        AlphaMode::Opaque | AlphaMode::AlphaToCoverage => RenderPhaseType::Opaque,
        AlphaMode::Mask(_) => RenderPhaseType::AlphaMask,
    }
}

/// Whether materials of a type can be changed in place ([`NvfMaterialChanges::support`]).
enum Support {
    /// None has been changed yet: the first change goes upstream's way and is tried in
    /// place too, to find out.
    Unknown = 0,
    Yes = 1,
    No = 2,
}

/// How this frame's changes of the materials of one type reach the GPU. Filled in the main
/// world where the changes are seen, read by the extraction.
#[derive(Resource)]
pub struct NvfMaterialChanges<M: Material> {
    /// Which meshes wear which material.
    pub(super) index: MaterialMeshIndex<M>,
    /// The shape of each material that changed at least once, as the GPU has it.
    known: HashMap<AssetId<M>, NvfMaterialShape<M>>,
    /// Changed in their numbers alone since the last extraction.
    values: HashSet<AssetId<M>>,
    /// Added or changed in another way since the last extraction: upstream's way.
    full: HashSet<AssetId<M>>,
    /// Of those, the ones no event names any more ([`Self::refused`]).
    again: HashSet<AssetId<M>>,
    /// Changed without an event while nothing drew them, and drawn from this frame on
    /// ([`Self::show_now`]).
    late: HashSet<AssetId<M>>,
    /// The change to try in place while [`Self::support`] is not known.
    probe: Option<AssetId<M>>,
    /// The extraction has taken the lists above.
    taken: AtomicBool,
    /// Those the extraction could not change in place.
    refused: Mutex<Vec<AssetId<M>>>,
    support: AtomicU8,
    /// For the run conditions of the systems that read all this (`nvf_quiet_kinds.rs`).
    pub(super) left: Left,
}

impl<M: Material> Default for NvfMaterialChanges<M> {
    fn default() -> Self {
        Self {
            index: Default::default(),
            known: Default::default(),
            values: Default::default(),
            full: Default::default(),
            again: Default::default(),
            late: Default::default(),
            probe: None,
            taken: AtomicBool::new(false),
            refused: Default::default(),
            support: AtomicU8::new(Support::Unknown as u8),
            left: Left::default(),
        }
    }
}

impl<M: Material> NvfMaterialChanges<M> {
    /// Whether a change of numbers goes straight to the row now, so that one put off
    /// ([`Self::show_now`]) is on the screen in the frame it is asked for.
    pub fn ready(&self) -> bool {
        nvf_material_values() && self.support.load(Relaxed) == Support::Yes as u8
    }

    /// The meshes that wear `material`, as of this frame's `PostUpdate`
    /// ([`NvfMaterialChangesSystems`]).
    pub fn wearers(&self, material: AssetId<M>) -> &[Entity] {
        self.index.by_mat.get(&material).map_or(&[], |e| &e[..])
    }

    /// `material` was changed in its numbers without an event
    /// ([`Assets::get_mut_untracked`]) and is seen from this frame on: its row is written
    /// at this frame's extraction. Call it after [`NvfMaterialChangesSystems`].
    pub fn show_now(&mut self, material: AssetId<M>) {
        self.late.insert(material);
        self.left.set(true);
    }

    /// Whether the extraction has something to take, or the next frame's [`Self::begin`]
    /// something to clear.
    pub(super) fn any(&self) -> bool {
        // `again` is part of `full`. What the extraction refuses is from `values` and `late`,
        // which are cleared together with the taking of it.
        !(self.values.is_empty()
            && self.full.is_empty()
            && self.late.is_empty()
            && self.probe.is_none())
    }

    #[cfg(test)]
    pub(super) fn lengths(&self) -> (usize, usize) {
        (self.values.len(), self.full.len())
    }

    /// Whether the mesh specialization can pass over a `Modified` event of `material`.
    pub(super) fn only_values(&self, material: AssetId<M>) -> bool {
        self.values.contains(&material)
    }

    /// Starts a frame's changes: what the last extraction took goes. Gives the materials it
    /// could not change in place, which go upstream's way in this frame.
    pub(super) fn begin(&mut self, materials: &Assets<M>) -> Vec<AssetId<M>> {
        if *self.taken.get_mut() {
            *self.taken.get_mut() = false;
            self.values.clear();
            self.full.clear();
            self.again.clear();
            self.late.clear();
            self.probe = None;
        }
        let refused = self
            .refused
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if refused.is_empty() {
            return Vec::new();
        }
        let refused = core::mem::take(refused);
        for &id in &refused {
            self.values.remove(&id);
            match materials.get(id) {
                Some(material) => {
                    self.known.insert(id, NvfMaterialShape::of(material));
                    self.full.insert(id);
                    self.again.insert(id);
                }
                None => {
                    self.known.remove(&id);
                }
            }
        }
        refused
    }

    /// Takes one event. `true`: only the numbers of the material changed, and no mesh has to
    /// know.
    pub(super) fn event(&mut self, event: &AssetEvent<M>, materials: &Assets<M>) -> bool
    where
        M::Data: PartialEq,
    {
        match *event {
            AssetEvent::Modified { id } => self.modified(id, materials),
            AssetEvent::Added { id } => {
                self.known.remove(&id);
                self.values.remove(&id);
                self.full.insert(id);
                false
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                self.known.remove(&id);
                self.values.remove(&id);
                self.late.remove(&id);
                false
            }
            AssetEvent::LoadedWithDependencies { .. } => false,
        }
    }

    fn modified(&mut self, id: AssetId<M>, materials: &Assets<M>) -> bool
    where
        M::Data: PartialEq,
    {
        let support = self.support.load(Relaxed);
        if support == Support::No as u8 {
            return false;
        }
        let Some(material) = materials.get(id) else {
            return false;
        };
        let now = NvfMaterialShape::of(material);
        let same = self.known.get(&id) == Some(&now);
        if same && support == Support::Yes as u8 && !self.full.contains(&id) {
            self.values.insert(id);
            return true;
        }
        if support == Support::Unknown as u8 && self.probe.is_none() {
            self.probe = Some(id);
        }
        if !same {
            self.known.insert(id, now);
        }
        self.values.remove(&id);
        self.full.insert(id);
        false
    }
}

/// The systems that look through a frame's changes of materials, in `PostUpdate`.
#[derive(SystemSet, Clone, PartialEq, Eq, Debug, Hash)]
pub struct NvfMaterialChangesSystems;

/// Whether the extraction has something to do for `M`. Reads the lists as taken either way.
pub(super) fn nvf_material_changes_waiting<M: Material>(
    changes: Extract<Res<NvfMaterialChanges<M>>>,
) -> bool {
    changes.taken.store(true, Relaxed);
    !(changes.values.is_empty()
        && changes.late.is_empty()
        && changes.again.is_empty()
        && changes.probe.is_none())
        // For the count of them.
        || (nvf_less_cpu_stats() && !changes.full.is_empty())
}

/// The render world's side of the materials of one type.
#[derive(SystemParam)]
pub(super) struct Rows<'w, 's, M: Material> {
    prepared: Res<'w, ErasedRenderAssets<PreparedMaterial>>,
    bindings: ResMut<'w, RenderMaterialBindings>,
    allocators: ResMut<'w, MaterialBindGroupAllocators>,
    images: Option<Res<'w, render_asset::ExtractedAssets<GpuImage>>>,
    default_method: Res<'w, DefaultOpaqueRendererMethod>,
    blends: ResMut<'w, NvfChangedBlends>,
    device: Res<'w, RenderDevice>,
    pipeline_cache: Res<'w, PipelineCache>,
    param: StaticSystemParam<'w, 's, <M as AsBindGroup>::Param>,
    /// Made once: upstream makes it for every material it prepares.
    layout: Local<'s, Option<BindGroupLayout>>,
}

impl<M: Material> Rows<'_, '_, M>
where
    M::Data: PartialEq + Clone,
{
    /// Writes the numbers of `material` into its row, `phase` being the one it is prepared
    /// for.
    fn write(&mut self, id: AssetId<M>, material: &M, phase: RenderPhaseType) -> NvfValuesUpdate {
        if self.device.is_changed() {
            *self.layout = None;
        }
        let layout = self.layout.get_or_insert_with(|| {
            let descriptor = M::bind_group_layout_descriptor(&self.device);
            self.pipeline_cache.get_bind_group_layout(&descriptor)
        });
        self.bindings.nvf_update_values(
            material,
            id,
            &mut self.param,
            layout,
            &mut self.allocators,
            &self.device,
            super::nvf_slab_pool(phase),
        )
    }

    /// Whether `material` can be drawn with what is prepared for it, its row aside.
    fn fits(&self, material: &M, properties: &MaterialProperties) -> bool {
        let method = match material.opaque_render_method() {
            OpaqueRendererMethod::Auto => self.default_method.0,
            method => method,
        };
        // An image that changes in this very frame has not got its new texture yet, and a
        // material that changes with it is bound to that one.
        let mut images_settled = true;
        if let Some(images) = self.images.as_ref().filter(|i| !i.modified.is_empty()) {
            material.nvf_visit_images(&mut |id| {
                images_settled &= !id
                    .try_typed::<Image>()
                    .is_ok_and(|id| images.modified.contains(&id));
            });
        }
        images_settled
            && properties.alpha_mode == material.alpha_mode()
            && properties.depth_bias.to_bits() == material.depth_bias().to_bits()
            && properties.reads_view_transmission_texture
                == material.reads_view_transmission_texture()
            && properties.render_phase_type as u8 == nvf_render_phase_type(material) as u8
            && properties.render_method == method
            && properties.material_key.to_key::<M::Data>() == material.bind_group_data()
    }
}

/// Writes the rows of the materials whose numbers changed, straight from the main world's
/// assets, and tells the extraction of materials which ones it need not take.
pub(super) fn nvf_extract_material_values<M: Material>(
    materials: Extract<Res<Assets<M>>>,
    changes: Extract<Res<NvfMaterialChanges<M>>>,
    mut rows: Rows<M>,
    mut extracted: ResMut<ExtractedAssets<MeshMaterial3d<M>>>,
) where
    M::Data: PartialEq + Eq + Hash + Clone,
{
    let started = nvf_less_cpu_stats().then(Instant::now);
    // `ExtractedAssets::nvf_also` passes over those that are gone.
    extracted.nvf_also.extend(changes.again.iter().copied());

    // The first change of the type: is a row written in place the right one? It goes
    // upstream's way in this frame too, so nothing depends on the answer yet.
    if let Some(id) = changes.probe {
        let phase = rows
            .prepared
            .get(id)
            .map(|prepared| prepared.properties.render_phase_type);
        if let (Some(material), Some(phase)) = (materials.get(id), phase) {
            let support = match rows.write(id, material, phase) {
                NvfValuesUpdate::Done => Support::Yes,
                NvfValuesUpdate::Unsupported => Support::No,
                // It binds something new: the next change tells.
                NvfValuesUpdate::Refused => Support::Unknown,
            };
            changes.support.store(support as u8, Relaxed);
        }
    }

    let late = changes
        .late
        .iter()
        .filter(|id| !changes.values.contains(*id) && !changes.full.contains(*id));
    let (mut written, mut refused) = (0, 0);
    for &id in changes.values.iter().chain(late) {
        let Some(material) = materials.get(id) else {
            continue;
        };
        let Some(properties) = rows.prepared.get(id).map(|p| p.properties.clone()) else {
            // Not on the GPU yet, and its meshes wait for it: what waits gets the new numbers.
            extracted.nvf_also.insert(id);
            continue;
        };
        extracted.nvf_skip.insert(id);
        let phase = properties.render_phase_type;
        if rows.fits(material, &properties)
            && rows.write(id, material, phase) == NvfValuesUpdate::Done
        {
            written += 1;
            if matches!(phase, RenderPhaseType::Transparent | RenderPhaseType::Transmissive) {
                let wearers = changes.wearers(id).iter().copied();
                rows.blends.0.extend(wearers.map(MainEntity::from));
            }
        } else {
            refused += 1;
            changes
                .refused
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(id);
        }
    }
    if let Some(started) = started {
        count(written, changes.full.len() as u64, refused, started.elapsed());
    }
}

/// The blended meshes whose material was changed in place since they were last sorted.
#[derive(Resource, Default)]
pub(super) struct NvfChangedBlends(MainEntityHashSet);

/// Of blended meshes at one distance from the eye, draws those last whose material changed.
/// That is upstream's order: it queues them again behind the others, and the sort leaves
/// equals as they are. Runs after the sort.
pub(super) fn nvf_draw_changed_blends_last(
    mut changed: ResMut<NvfChangedBlends>,
    mut transparent: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    mut transmissive: ResMut<ViewSortedRenderPhases<Transmissive3d>>,
) {
    if changed.0.is_empty() {
        return;
    }
    for phase in transparent.values_mut() {
        changed_last(phase, &changed.0, |item| item.distance);
    }
    for phase in transmissive.values_mut() {
        changed_last(phase, &changed.0, |item| item.distance);
    }
    changed.0.clear();
}

/// See [`nvf_draw_changed_blends_last`]. Apart from that, the order stays.
fn changed_last<I: SortedPhaseItem>(
    phase: &mut SortedRenderPhase<I>,
    changed: &MainEntityHashSet,
    distance: impl Fn(&I) -> f32,
) {
    let items = &mut phase.items;
    for &mesh in changed {
        let Some(at) = items.get_index_of(&(Entity::PLACEHOLDER, mesh)) else {
            continue;
        };
        let here = distance(&items[at]);
        let level = |i: usize| items.get_index(i).is_some_and(|(_, item)| distance(item) == here);
        // Nearly always nothing else is at its distance.
        if !level(at + 1) {
            continue;
        }
        let start = (0..at).rev().take_while(|&i| level(i)).last().unwrap_or(at);
        let end = (at + 1..).take_while(|&i| level(i)).last().unwrap_or(at) + 1;
        let mut to = end;
        for from in (start..end).rev() {
            if items.get_index(from).is_some_and(|((_, mesh), _)| changed.contains(mesh)) {
                to -= 1;
                items.move_index(from, to);
            }
        }
    }
}

/// The counters behind `NVF_LESS_CPU_STATS=1`, of all material types together.
fn count(written: u64, whole_way: u64, refused: u64, took: Duration) {
    static SUMS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    static SINCE: OnceLock<Mutex<Instant>> = OnceLock::new();
    for (sum, n) in SUMS
        .iter()
        .zip([written, whole_way, refused, took.as_nanos() as u64])
    {
        sum.fetch_add(n, Relaxed);
    }
    let mut since = SINCE
        .get_or_init(|| Mutex::new(Instant::now()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let secs = since.elapsed().as_secs_f64();
    if secs < 5.0 {
        return;
    }
    *since = Instant::now();
    let [written, whole_way, refused, ns] = [0, 1, 2, 3].map(|i: usize| SUMS[i].swap(0, Relaxed));
    let (sent, slabs) = nvf_take_material_uploads();
    info!(
        "less cpu, material values: {written} rows written in place in {secs:.1} s ({:.2} ms in the extraction), {whole_way} materials added or changed the whole way, {refused} taken the whole way a frame late; {} KiB of material data sent, {} KiB with whole slabs",
        ns as f64 / 1e6,
        sent >> 10,
        slabs >> 10,
    );
}

#[cfg(test)]
#[path = "nvf_material_values_tests.rs"]
mod tests;
