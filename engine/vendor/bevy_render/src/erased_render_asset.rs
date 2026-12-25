use crate::{
    nvf_quiet::{note_start, NvfKindExtraction},
    render_resource::AsBindGroupError, ExtractSchedule, MainWorld, Render, RenderApp,
    RenderStartup, RenderSystems, Res,
};
use bevy_app::{App, Plugin, SubApp};
use bevy_asset::RenderAssetUsages;
use bevy_asset::{Asset, AssetEvent, AssetId, Assets, UntypedAssetId};
use bevy_ecs::{
    prelude::{Commands, IntoScheduleConfigs, Local, MessageReader, ResMut, Resource},
    schedule::{ScheduleConfigs, SystemSet},
    system::{ScheduleSystem, StaticSystemParam, SystemParam, SystemParamItem, SystemState},
    world::{FromWorld, Mut},
};
use bevy_image::Image;
use bevy_log::{debug, error, info};
use bevy_platform::collections::{HashMap, HashSet};
use bevy_render::render_asset::RenderAssetBytesPerFrameLimiter;
use alloc::sync::Arc;
use core::any::TypeId;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PrepareAssetError<E: Send + Sync + 'static> {
    #[error("Failed to prepare asset")]
    RetryNextUpdate(E),
    #[error("Failed to build bind group: {0}")]
    AsBindGroupError(AsBindGroupError),
}

/// The system set during which we extract modified assets to the render world.
#[derive(SystemSet, Clone, PartialEq, Eq, Debug, Hash)]
pub struct AssetExtractionSystems;

/// Describes how an asset gets extracted and prepared for rendering.
///
/// In the [`ExtractSchedule`] step the [`ErasedRenderAsset::SourceAsset`] is transferred
/// from the "main world" into the "render world".
///
/// After that in the [`RenderSystems::PrepareAssets`] step the extracted asset
/// is transformed into its GPU-representation of type [`ErasedRenderAsset`].
pub trait ErasedRenderAsset: Send + Sync + 'static {
    /// The representation of the asset in the "main world".
    type SourceAsset: Asset + Clone;
    /// The target representation of the asset in the "render world".
    type ErasedAsset: Send + Sync + 'static + Sized;

    /// Specifies all ECS data required by [`ErasedRenderAsset::prepare_asset`].
    ///
    /// For convenience use the [`lifetimeless`](bevy_ecs::system::lifetimeless) [`SystemParam`].
    type Param: SystemParam;

    /// Whether or not to unload the asset after extracting it to the render world.
    #[inline]
    fn asset_usage(_source_asset: &Self::SourceAsset) -> RenderAssetUsages {
        RenderAssetUsages::default()
    }

    /// Size of the data the asset will upload to the gpu. Specifying a return value
    /// will allow the asset to be throttled via [`RenderAssetBytesPerFrameLimiter`].
    #[inline]
    #[expect(
        unused_variables,
        reason = "The parameters here are intentionally unused by the default implementation; however, putting underscores here will result in the underscores being copied by rust-analyzer's tab completion."
    )]
    fn byte_len(erased_asset: &Self::SourceAsset) -> Option<usize> {
        None
    }

    /// Prepares the [`ErasedRenderAsset::SourceAsset`] for the GPU by transforming it into a [`ErasedRenderAsset`].
    ///
    /// ECS data may be accessed via `param`.
    fn prepare_asset(
        source_asset: Self::SourceAsset,
        asset_id: AssetId<Self::SourceAsset>,
        param: &mut SystemParamItem<Self::Param>,
    ) -> Result<Self::ErasedAsset, PrepareAssetError<Self::SourceAsset>>;

    /// Called whenever the [`ErasedRenderAsset::SourceAsset`] has been removed.
    ///
    /// You can implement this method if you need to access ECS data (via
    /// `_param`) in order to perform cleanup tasks when the asset is removed.
    ///
    /// The default implementation does nothing.
    fn unload_asset(
        _source_asset: AssetId<Self::SourceAsset>,
        _param: &mut SystemParamItem<Self::Param>,
    ) {
    }

    /// NVForever material queue: whether assets of this type that are not ready wait for
    /// their image, and new ones are capped per frame ([`prepare_queued`]). Materials say yes.
    #[inline]
    fn nvf_queued() -> bool {
        false
    }

    /// NVForever material queue: the first image `source_asset` binds that is not on the GPU
    /// yet. `None` when it is not an image that is missing, or the type cannot tell: the
    /// asset is then tried again every frame, as upstream does.
    #[inline]
    fn nvf_missing_image(
        _source_asset: &Self::SourceAsset,
        _param: &mut SystemParamItem<Self::Param>,
    ) -> Option<AssetId<Image>> {
        None
    }

    /// NVForever material queue: whether `image` is on the GPU.
    #[inline]
    fn nvf_image_ready(_image: AssetId<Image>, _param: &mut SystemParamItem<Self::Param>) -> bool {
        true
    }

    /// NVForever material queue: whether an image was put on the GPU since this type's
    /// assets were last prepared.
    #[inline]
    fn nvf_images_changed(_param: &mut SystemParamItem<Self::Param>) -> bool {
        true
    }
}

/// This plugin extracts the changed assets from the "app world" into the "render world"
/// and prepares them for the GPU. They can then be accessed from the [`ErasedRenderAssets`] resource.
///
/// Therefore it sets up the [`ExtractSchedule`] and
/// [`RenderSystems::PrepareAssets`] steps for the specified [`ErasedRenderAsset`].
///
/// The `AFTER` generic parameter can be used to specify that `A::prepare_asset` should not be run until
/// `prepare_assets::<AFTER>` has completed. This allows the `prepare_asset` function to depend on another
/// prepared [`ErasedRenderAsset`], for example `Mesh::prepare_asset` relies on `ErasedRenderAssets::<GpuImage>` for morph
/// targets, so the plugin is created as `ErasedRenderAssetPlugin::<RenderMesh, GpuImage>::default()`.
pub struct ErasedRenderAssetPlugin<
    A: ErasedRenderAsset,
    AFTER: ErasedRenderAssetDependency + 'static = (),
> {
    phantom: PhantomData<fn() -> (A, AFTER)>,
    // NVForever gated materials: see `gated`.
    gate: Option<Arc<AtomicBool>>,
}

impl<A: ErasedRenderAsset, AFTER: ErasedRenderAssetDependency + 'static> Default
    for ErasedRenderAssetPlugin<A, AFTER>
{
    fn default() -> Self {
        Self {
            phantom: Default::default(),
            gate: None,
        }
    }
}

impl<A: ErasedRenderAsset, AFTER: ErasedRenderAssetDependency + 'static>
    ErasedRenderAssetPlugin<A, AFTER>
{
    /// NVForever gated materials: the extraction and preparation systems run only while
    /// `gate` is set. The owner sets it before the first asset of `A` exists and clears it
    /// only once no asset of `A` has existed for a few frames (its removals extracted), so
    /// nothing is left half extracted. Without a gate ([`Default`]) upstream's behaviour.
    pub fn gated(gate: Arc<AtomicBool>) -> Self {
        Self {
            phantom: Default::default(),
            gate: Some(gate),
        }
    }
}

impl<A: ErasedRenderAsset, AFTER: ErasedRenderAssetDependency + 'static> Plugin
    for ErasedRenderAssetPlugin<A, AFTER>
{
    fn build(&self, app: &mut App) {
        app.init_resource::<CachedExtractErasedRenderAssetSystemState<A>>();
    }

    fn finish(&self, app: &mut App) {
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .init_resource::<ExtractedAssets<A>>()
                .init_resource::<ErasedRenderAssets<A::ErasedAsset>>()
                .allow_ambiguous_resource::<ErasedRenderAssets<A::ErasedAsset>>()
                .init_resource::<PrepareNextFrameAssets<A>>()
                .add_systems(
                    RenderStartup,
                    collect_erased_render_assets_to_reextract::<A>,
                );
            // NVForever gated materials: both systems wait for the gate.
            let extract = extract_erased_render_asset::<A>
                .in_set(AssetExtractionSystems)
                // NVForever, kinds nobody touched.
                .in_set(NvfKindExtraction(TypeId::of::<A>()));
            let prepare = prepare_erased_assets::<A>.in_set(RenderSystems::PrepareAssets);
            let (extract, prepare) = match &self.gate {
                Some(gate) => {
                    let (a, b) = (gate.clone(), gate.clone());
                    (
                        extract.run_if(move || a.load(Ordering::Acquire)),
                        prepare.run_if(move || b.load(Ordering::Acquire)),
                    )
                }
                None => (extract, prepare),
            };
            render_app.add_systems(ExtractSchedule, extract);
            AFTER::register_system(render_app, prepare);
        }
    }
}

// helper to allow specifying dependencies between render assets
pub trait ErasedRenderAssetDependency {
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>);
}

impl ErasedRenderAssetDependency for () {
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>) {
        render_app.add_systems(Render, system);
    }
}

impl<A: ErasedRenderAsset> ErasedRenderAssetDependency for A {
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>) {
        render_app.add_systems(Render, system.after(prepare_erased_assets::<A>));
    }
}

/// Temporarily stores the extracted and removed assets of the current frame.
#[derive(Resource)]
pub struct ExtractedAssets<A: ErasedRenderAsset> {
    /// The assets extracted this frame.
    ///
    /// These are assets that were either added or modified this frame.
    pub extracted: Vec<(AssetId<A::SourceAsset>, A::SourceAsset)>,

    /// IDs of the assets that were removed this frame.
    ///
    /// These assets will not be present in [`ExtractedAssets::extracted`].
    pub removed: HashSet<AssetId<A::SourceAsset>>,

    /// IDs of the assets that were modified this frame.
    pub modified: HashSet<AssetId<A::SourceAsset>>,

    /// IDs of the assets that were added this frame.
    pub added: HashSet<AssetId<A::SourceAsset>>,

    /// NVForever material values: assets whose `Modified` event the next extraction passes
    /// over, because their numbers have gone to the GPU already
    /// (`bevy_pbr`'s `nvf_material_values.rs`). Emptied by that extraction.
    pub nvf_skip: HashSet<AssetId<A::SourceAsset>>,

    /// NVForever material values: assets the next extraction takes though no event names
    /// them. Emptied by that extraction.
    pub nvf_also: HashSet<AssetId<A::SourceAsset>>,
}

impl<A: ErasedRenderAsset> Default for ExtractedAssets<A> {
    fn default() -> Self {
        Self {
            extracted: Default::default(),
            removed: Default::default(),
            modified: Default::default(),
            added: Default::default(),
            nvf_skip: Default::default(),
            nvf_also: Default::default(),
        }
    }
}

/// Stores all GPU representations ([`ErasedRenderAsset`])
/// of [`ErasedRenderAsset::SourceAsset`] as long as they exist.
#[derive(Resource)]
pub struct ErasedRenderAssets<ERA>(HashMap<UntypedAssetId, ERA>);

impl<ERA> Default for ErasedRenderAssets<ERA> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<ERA> ErasedRenderAssets<ERA> {
    pub fn get(&self, id: impl Into<UntypedAssetId>) -> Option<&ERA> {
        self.0.get(&id.into())
    }

    pub fn get_mut(&mut self, id: impl Into<UntypedAssetId>) -> Option<&mut ERA> {
        self.0.get_mut(&id.into())
    }

    pub fn insert(&mut self, id: impl Into<UntypedAssetId>, value: ERA) -> Option<ERA> {
        self.0.insert(id.into(), value)
    }

    pub fn remove(&mut self, id: impl Into<UntypedAssetId>) -> Option<ERA> {
        self.0.remove(&id.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = (UntypedAssetId, &ERA)> {
        self.0.iter().map(|(k, v)| (*k, v))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (UntypedAssetId, &mut ERA)> {
        self.0.iter_mut().map(|(k, v)| (*k, v))
    }
}

#[derive(Resource)]
struct CachedExtractErasedRenderAssetSystemState<A: ErasedRenderAsset> {
    state: SystemState<(
        MessageReader<'static, 'static, AssetEvent<A::SourceAsset>>,
        ResMut<'static, Assets<A::SourceAsset>>,
    )>,
}

impl<A: ErasedRenderAsset> FromWorld for CachedExtractErasedRenderAssetSystemState<A> {
    fn from_world(world: &mut bevy_ecs::world::World) -> Self {
        Self {
            state: SystemState::new(world),
        }
    }
}

/// Resource inserted during [`RenderStartup`] containing asset IDs that need
/// re-extraction from the main world after device recovery.
#[derive(Resource)]
pub(crate) struct ErasedRenderAssetsToReExtract<A: ErasedRenderAsset> {
    ids: Vec<AssetId<A::SourceAsset>>,
}

/// Drains all asset IDs from [`ErasedRenderAssets<A>`] to mark for re-extraction.
fn collect_erased_render_assets_to_reextract<A: ErasedRenderAsset>(
    mut commands: Commands,
    mut render_assets: ResMut<ErasedRenderAssets<A::ErasedAsset>>,
    mut prepare_next_frame: ResMut<PrepareNextFrameAssets<A>>,
) {
    note_start();
    let source_type_id = TypeId::of::<A::SourceAsset>();
    // ErasedRenderAssets is shared across all material types that produce
    // the same ErasedAsset type. Drain only the entries matching our SourceAsset.
    let mut ids = Vec::new();
    render_assets.0.retain(|untyped_id, _| {
        if untyped_id.type_id() == source_type_id {
            ids.push(untyped_id.typed());
            false
        } else {
            true
        }
    });
    prepare_next_frame.assets.clear();
    prepare_next_frame.superseded.clear();
    if !ids.is_empty() {
        commands.insert_resource(ErasedRenderAssetsToReExtract::<A> { ids });
    }
}

/// Extracts all created or modified assets of the corresponding [`ErasedRenderAsset::SourceAsset`] type
/// into the "render world", including any assets invalidated by device recovery.
pub(crate) fn extract_erased_render_asset<A: ErasedRenderAsset>(
    mut to_reextract: Option<ResMut<ErasedRenderAssetsToReExtract<A>>>,
    mut extracted_assets: ResMut<ExtractedAssets<A>>,
    mut main_world: ResMut<MainWorld>,
    mut needs_extracting: Local<HashSet<AssetId<A::SourceAsset>>>,
) {
    extracted_assets.extracted.clear();
    extracted_assets.removed.clear();
    extracted_assets.modified.clear();
    extracted_assets.added.clear();
    needs_extracting.clear();

    let reextract_ids = to_reextract
        .as_mut()
        .map(|r| core::mem::take(&mut r.ids))
        .filter(|ids| !ids.is_empty());

    main_world.resource_scope(
        |world, mut cached_state: Mut<CachedExtractErasedRenderAssetSystemState<A>>| {
            let (mut events, mut assets) = cached_state.state.get_mut(world).unwrap();

            if let Some(reextract_ids) = reextract_ids {
                needs_extracting.extend(reextract_ids);
            }

            for event in events.read() {
                #[expect(
                    clippy::match_same_arms,
                    reason = "LoadedWithDependencies is marked as a TODO, so it's likely this will no longer lint soon."
                )]
                match event {
                    AssetEvent::Added { id } => {
                        needs_extracting.insert(*id);
                    }
                    // NVForever material values: its row is up to date already.
                    AssetEvent::Modified { id } if extracted_assets.nvf_skip.contains(id) => {}
                    AssetEvent::Modified { id } => {
                        needs_extracting.insert(*id);
                        extracted_assets.modified.insert(*id);
                    }
                    AssetEvent::Removed { .. } => {
                        // We don't care that the asset was removed from Assets<T> in the main world.
                        // An asset is only removed from ErasedRenderAssets<T> when its last handle is dropped (AssetEvent::Unused).
                    }
                    AssetEvent::Unused { id } => {
                        needs_extracting.remove(id);
                        extracted_assets.modified.remove(id);
                        extracted_assets.removed.insert(*id);
                    }
                    AssetEvent::LoadedWithDependencies { .. } => {
                        // TODO: handle this
                    }
                }
            }

            // NVForever material values: see `ExtractedAssets::nvf_also`.
            extracted_assets.nvf_skip.clear();
            for id in extracted_assets.nvf_also.drain() {
                needs_extracting.insert(id);
            }

            for id in needs_extracting.drain() {
                if let Some(asset) = assets.get(id) {
                    let asset_usage = A::asset_usage(asset);
                    if asset_usage.contains(RenderAssetUsages::RENDER_WORLD) {
                        if asset_usage == RenderAssetUsages::RENDER_WORLD {
                            if let Some(asset) = assets.remove(id) {
                                extracted_assets.extracted.push((id, asset));
                                extracted_assets.added.insert(id);
                            }
                        } else {
                            extracted_assets.extracted.push((id, asset.clone()));
                            extracted_assets.added.insert(id);
                        }
                    }
                }
            }

            cached_state.state.apply(world);
        },
    );
}

// TODO: consider storing inside system?
/// All assets that should be prepared next frame.
#[derive(Resource)]
pub struct PrepareNextFrameAssets<A: ErasedRenderAsset> {
    assets: Vec<QueuedAsset<A::SourceAsset>>,
    /// NVForever material queue: the ones tried this frame (kept for its allocation).
    trying: Vec<QueuedAsset<A::SourceAsset>>,
    /// NVForever material queue: queued ones whose asset was extracted again this frame.
    superseded: Vec<AssetId<A::SourceAsset>>,
    /// NVForever material queue: frames since every waiting asset was last tried.
    since_all: u32,
}

/// An asset that could not be prepared yet.
struct QueuedAsset<S: Asset> {
    id: AssetId<S>,
    asset: S,
    /// NVForever material queue: it replaces one that was drawn or queued, so the cap does
    /// not hold it.
    change: bool,
    /// NVForever material queue: the image it waits for; `None`: it is tried every frame.
    waits_for: Option<AssetId<Image>>,
}

impl<S: Asset> QueuedAsset<S> {
    fn new(id: AssetId<S>, asset: S) -> Self {
        Self {
            id,
            asset,
            change: false,
            waits_for: None,
        }
    }
}

impl<A: ErasedRenderAsset> Default for PrepareNextFrameAssets<A> {
    fn default() -> Self {
        Self {
            assets: Default::default(),
            trying: Default::default(),
            superseded: Default::default(),
            since_all: 0,
        }
    }
}

/// This system prepares all assets of the corresponding [`ErasedRenderAsset::SourceAsset`] type
/// which where extracted this frame for the GPU.
pub fn prepare_erased_assets<A: ErasedRenderAsset>(
    mut extracted_assets: ResMut<ExtractedAssets<A>>,
    mut render_assets: ResMut<ErasedRenderAssets<A::ErasedAsset>>,
    mut prepare_next_frame: ResMut<PrepareNextFrameAssets<A>>,
    param: StaticSystemParam<<A as ErasedRenderAsset>::Param>,
    bpf: Res<RenderAssetBytesPerFrameLimiter>,
) {
    let mut wrote_asset_count = 0;

    let mut param = param.into_inner();
    let stats = A::nvf_queued().then(queue_stats).flatten();
    let cap = nvf_materials_per_frame();
    if A::nvf_queued() && cap > 0 {
        // NVForever material queue. The byte limiter has a limit while playing and none
        // behind a loading screen or a cover: the cap follows it.
        let cap = bpf.max_bytes.map_or(usize::MAX, |_| cap as usize);
        prepare_queued::<A>(
            &mut extracted_assets,
            &mut render_assets,
            &mut prepare_next_frame,
            &mut param,
            cap,
            stats,
        );
        return;
    }
    let started = stats.map(|_| std::time::Instant::now());
    let (retried, fresh) = (prepare_next_frame.assets.len(), extracted_assets.extracted.len());

    let queued_assets = core::mem::take(&mut prepare_next_frame.assets);
    for QueuedAsset {
        id,
        asset: extracted_asset,
        ..
    } in queued_assets
    {
        if extracted_assets.removed.contains(&id) || extracted_assets.added.contains(&id) {
            // skip previous frame's assets that have been removed or updated
            continue;
        }

        let write_bytes = if let Some(size) = A::byte_len(&extracted_asset) {
            // we could check if available bytes > byte_len here, but we want to make some
            // forward progress even if the asset is larger than the max bytes per frame.
            // this way we always write at least one (sized) asset per frame.
            // in future we could also consider partial asset uploads.
            if bpf.exhausted() {
                prepare_next_frame
                    .assets
                    .push(QueuedAsset::new(id, extracted_asset));
                continue;
            }
            size
        } else {
            0
        };

        match A::prepare_asset(extracted_asset, id, &mut param) {
            Ok(prepared_asset) => {
                render_assets.insert(id, prepared_asset);
                bpf.write_bytes(write_bytes);
                wrote_asset_count += 1;
            }
            Err(PrepareAssetError::RetryNextUpdate(extracted_asset)) => {
                prepare_next_frame
                    .assets
                    .push(QueuedAsset::new(id, extracted_asset));
            }
            Err(PrepareAssetError::AsBindGroupError(e)) => {
                error!(
                    "{} Bind group construction failed: {e}",
                    core::any::type_name::<A>()
                );
            }
        }
    }

    for removed in extracted_assets.removed.drain() {
        render_assets.remove(removed);
        A::unload_asset(removed, &mut param);
    }

    for (id, extracted_asset) in extracted_assets.extracted.drain(..) {
        // we remove previous here to ensure that if we are updating the asset then
        // any users will not see the old asset after a new asset is extracted,
        // even if the new asset is not yet ready or we are out of bytes to write.
        render_assets.remove(id);

        let write_bytes = if let Some(size) = A::byte_len(&extracted_asset) {
            if bpf.exhausted() {
                prepare_next_frame
                    .assets
                    .push(QueuedAsset::new(id, extracted_asset));
                continue;
            }
            size
        } else {
            0
        };

        match A::prepare_asset(extracted_asset, id, &mut param) {
            Ok(prepared_asset) => {
                render_assets.insert(id, prepared_asset);
                bpf.write_bytes(write_bytes);
                wrote_asset_count += 1;
            }
            Err(PrepareAssetError::RetryNextUpdate(extracted_asset)) => {
                prepare_next_frame
                    .assets
                    .push(QueuedAsset::new(id, extracted_asset));
            }
            Err(PrepareAssetError::AsBindGroupError(e)) => {
                error!(
                    "{} Bind group construction failed: {e}",
                    core::any::type_name::<A>()
                );
            }
        }
    }

    if bpf.exhausted() && !prepare_next_frame.assets.is_empty() {
        debug!(
            "{} write budget exhausted with {} assets remaining (wrote {})",
            core::any::type_name::<A>(),
            prepare_next_frame.assets.len(),
            wrote_asset_count
        );
    }
    if let (Some(stats), Some(started)) = (stats, started) {
        let frame = QueueFrame {
            tried: retried + fresh,
            retried,
            prepared: wrote_asset_count,
            ..Default::default()
        };
        stats.add(&frame, started.elapsed());
    }
}

/// NVForever material queue: how many new materials of one type are prepared in one frame
/// of play, [`NVF_MATERIALS_PER_FRAME`] unless `NVF_MATERIALS_PER_FRAME=n` says otherwise;
/// 0 is upstream's way (no cap, and what waits for an image is tried every frame).
fn nvf_materials_per_frame() -> u32 {
    let n = MATERIALS_PER_FRAME.load(Ordering::Relaxed);
    if n != u32::MAX {
        return n;
    }
    let n = std::env::var("NVF_MATERIALS_PER_FRAME")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(NVF_MATERIALS_PER_FRAME, |n| n.min(u32::MAX - 1));
    MATERIALS_PER_FRAME.store(n, Ordering::Relaxed);
    n
}

/// NVForever material queue: the cap [design]. A new cell's materials, some hundreds, are
/// spread over a few frames; the cell is held hidden until all are there (nvforever
/// `gpu_ready.rs`).
pub const NVF_MATERIALS_PER_FRAME: u32 = 64;

/// NVForever material queue: a frame that brings no more new materials than this prepares
/// them all, whatever is queued before them: a shot's flash or a dropped item never waits
/// behind a cell [design].
const NVF_ALWAYS_PREPARED: usize = 8;

/// NVForever material queue: every so many frames each waiting asset is tried even if its
/// image has not come, in case it was waiting for something else after all [design].
const NVF_TRY_ALL_FRAMES: u32 = 30;

/// `u32::MAX`: the environment has not been read yet.
static MATERIALS_PER_FRAME: AtomicU32 = AtomicU32::new(u32::MAX);

/// NVForever material queue, for tests: the cap from now on (0: upstream's way).
pub fn nvf_set_materials_per_frame(n: u32) {
    MATERIALS_PER_FRAME.store(n.min(u32::MAX - 1), Ordering::Relaxed);
}

/// NVForever material queue: [`prepare_erased_assets`] for materials.
///
/// - A change to an asset that is drawn is prepared first and never held back: its old form
///   is gone by then, as upstream has it.
/// - At most `cap` new ones are tried in a frame, oldest first; the rest wait their turn. A
///   frame that brings only a few prepares them at once ([`NVF_ALWAYS_PREPARED`]).
/// - One that lacks an image is not tried again until that image is on the GPU. Upstream
///   builds each waiting material up to its missing image, and clones it, every frame.
///
/// What is prepared, and from which values, is upstream's; only the frame can differ.
fn prepare_queued<A: ErasedRenderAsset>(
    extracted: &mut ExtractedAssets<A>,
    render_assets: &mut ErasedRenderAssets<A::ErasedAsset>,
    next: &mut PrepareNextFrameAssets<A>,
    param: &mut SystemParamItem<A::Param>,
    cap: usize,
    stats: Option<&'static QueueStats>,
) {
    if next.assets.is_empty() && extracted.extracted.is_empty() && extracted.removed.is_empty() {
        return;
    }
    let started = stats.map(|_| std::time::Instant::now());
    let mut frame = QueueFrame::default();
    let PrepareNextFrameAssets {
        assets: queue,
        trying,
        superseded,
        since_all,
    } = next;

    // Queued ones that were removed or extracted again are out of date. One extracted again
    // counts as a change from now on: its clip would send it to the end of the queue in
    // every frame.
    if !queue.is_empty() && !(extracted.removed.is_empty() && extracted.added.is_empty()) {
        let old = queue.extract_if(.., |q| {
            extracted.removed.contains(&q.id) || extracted.added.contains(&q.id)
        });
        superseded.extend(old.map(|q| q.id));
    }

    for removed in extracted.removed.drain() {
        render_assets.remove(removed);
        A::unload_asset(removed, param);
    }

    // The queued ones to try: changes, and new ones up to the cap, once their image is there.
    let mut new = 0;
    if !queue.is_empty() {
        *since_all += 1;
        let try_all = *since_all >= NVF_TRY_ALL_FRAMES;
        if try_all {
            *since_all = 0;
        }
        let images_changed = A::nvf_images_changed(param);
        trying.extend(queue.extract_if(.., |q| {
            if let Some(image) = q.waits_for {
                if images_changed && A::nvf_image_ready(image, param) {
                    q.waits_for = None;
                    frame.woken += 1;
                } else if !try_all {
                    frame.not_tried += 1;
                    return false;
                }
            }
            if !q.change {
                if new >= cap {
                    frame.held += 1;
                    return false;
                }
                new += 1;
            }
            true
        }));
        frame.retried = trying.len();
        for queued in trying.drain(..) {
            try_queued::<A>(queued, queue, render_assets, param, &mut frame);
        }
    }

    // This frame's: what replaces an asset that was drawn at once (its old form goes, ready
    // or not, as upstream has it), the new ones as the cap allows.
    let is_change = |render_assets: &ErasedRenderAssets<A::ErasedAsset>, id: AssetId<A::SourceAsset>| {
        render_assets.get(id).is_some() || superseded.contains(&id)
    };
    let few = extracted.extracted.len() <= NVF_ALWAYS_PREPARED
        || extracted
            .extracted
            .iter()
            .filter(|(id, _)| !is_change(render_assets, *id))
            .count()
            <= NVF_ALWAYS_PREPARED;
    for (id, asset) in extracted.extracted.drain(..) {
        let queued = QueuedAsset {
            change: is_change(render_assets, id),
            ..QueuedAsset::new(id, asset)
        };
        if queued.change {
            render_assets.remove(id);
        } else if !few && new >= cap {
            frame.held += 1;
            queue.push(queued);
            continue;
        } else {
            new += 1;
        }
        try_queued::<A>(queued, queue, render_assets, param, &mut frame);
    }
    superseded.clear();

    if let (Some(stats), Some(started)) = (stats, started) {
        stats.add(&frame, started.elapsed());
    }
}

/// Prepares one asset; it goes to the end of the queue when it is not ready.
fn try_queued<A: ErasedRenderAsset>(
    queued: QueuedAsset<A::SourceAsset>,
    queue: &mut Vec<QueuedAsset<A::SourceAsset>>,
    render_assets: &mut ErasedRenderAssets<A::ErasedAsset>,
    param: &mut SystemParamItem<A::Param>,
    frame: &mut QueueFrame,
) {
    let (id, change) = (queued.id, queued.change);
    frame.tried += 1;
    match A::prepare_asset(queued.asset, id, param) {
        Ok(prepared_asset) => {
            render_assets.insert(id, prepared_asset);
            frame.prepared += 1;
            // Its image has not come and it was ready all the same.
            frame.found += usize::from(queued.waits_for.is_some());
        }
        Err(PrepareAssetError::RetryNextUpdate(asset)) => {
            let waits_for = A::nvf_missing_image(&asset, param);
            queue.push(QueuedAsset {
                id,
                asset,
                change,
                waits_for,
            });
        }
        Err(PrepareAssetError::AsBindGroupError(e)) => {
            error!(
                "{} Bind group construction failed: {e}",
                core::any::type_name::<A>()
            );
        }
    }
}

/// NVForever: whether the "less cpu" counters are logged (`NVF_LESS_CPU_STATS=1`).
pub fn nvf_less_cpu_stats() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_LESS_CPU_STATS").is_some_and(|v| v == "1"))
}

/// What one type's materials did in one frame.
#[derive(Default)]
struct QueueFrame {
    tried: usize,
    /// Of those, ones that had failed or been held back before.
    retried: usize,
    prepared: usize,
    held: usize,
    not_tried: usize,
    woken: usize,
    found: usize,
}

/// NVForever material queue: the counters behind `NVF_LESS_CPU_STATS=1`, of all material
/// types together.
struct QueueStats {
    since: std::sync::Mutex<Option<std::time::Instant>>,
    sums: [AtomicU64; 8],
    most: AtomicU64,
    longest_ns: AtomicU64,
}

fn queue_stats() -> Option<&'static QueueStats> {
    static STATS: QueueStats = QueueStats {
        since: std::sync::Mutex::new(None),
        sums: [const { AtomicU64::new(0) }; 8],
        most: AtomicU64::new(0),
        longest_ns: AtomicU64::new(0),
    };
    nvf_less_cpu_stats().then_some(&STATS)
}

impl QueueStats {
    fn add(&self, f: &QueueFrame, took: core::time::Duration) {
        let ns = took.as_nanos() as u64;
        let counts = [f.tried, f.retried, f.prepared, f.held, f.not_tried, f.woken, f.found];
        for (sum, n) in self.sums.iter().zip(counts.map(|n| n as u64).into_iter().chain([ns])) {
            sum.fetch_add(n, Ordering::Relaxed);
        }
        self.most.fetch_max(f.tried as u64, Ordering::Relaxed);
        self.longest_ns.fetch_max(ns, Ordering::Relaxed);
        let mut since = self.since.lock().unwrap();
        let start = *since.get_or_insert_with(std::time::Instant::now);
        if start.elapsed().as_secs() < 5 {
            return;
        }
        *since = None;
        let [tried, retried, prepared, held, not_tried, woken, found, ns] =
            [0, 1, 2, 3, 4, 5, 6, 7].map(|i: usize| self.sums[i].swap(0, Ordering::Relaxed));
        info!(
            "less cpu, material queue: {prepared} materials prepared in {tried} tries ({retried} of them again; most in one frame {}, longest {:.2} ms, all {:.2} ms); {held} times one was held by the cap, {not_tried} tries saved while waiting for an image, {woken} woken by theirs, {found} found ready without it",
            self.most.swap(0, Ordering::Relaxed),
            self.longest_ns.swap(0, Ordering::Relaxed) as f64 / 1e6,
            ns as f64 / 1e6,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;
    use bevy_asset::{uuid::Uuid, AssetApp, AssetPlugin};
    use bevy_ecs::{
        prelude::*,
        system::lifetimeless::{SRes, SResMut},
    };
    use bevy_reflect::TypePath;

    /// A material that binds one image.
    #[derive(Asset, TypePath, Clone, Debug, PartialEq)]
    struct Fake {
        image: AssetId<Image>,
        value: u32,
        /// Whether it can name its image.
        named: bool,
    }

    /// The images on the GPU, and the ids tried in the frame in order.
    #[derive(Resource, Default)]
    struct Images(HashSet<AssetId<Image>>);
    #[derive(Resource, Default)]
    struct Tried(Vec<u32>);

    struct Made;
    impl ErasedRenderAsset for Made {
        type SourceAsset = Fake;
        type ErasedAsset = u32;
        type Param = (SRes<Images>, SResMut<Tried>);

        fn prepare_asset(
            asset: Fake,
            _: AssetId<Fake>,
            (images, tried): &mut SystemParamItem<Self::Param>,
        ) -> Result<u32, PrepareAssetError<Fake>> {
            tried.0.push(asset.value);
            if images.0.contains(&asset.image) {
                Ok(asset.value)
            } else {
                Err(PrepareAssetError::RetryNextUpdate(asset))
            }
        }
        fn nvf_queued() -> bool {
            true
        }
        fn nvf_missing_image(
            asset: &Fake,
            (images, _): &mut SystemParamItem<Self::Param>,
        ) -> Option<AssetId<Image>> {
            (asset.named && !images.0.contains(&asset.image)).then_some(asset.image)
        }
        fn nvf_image_ready(
            image: AssetId<Image>,
            (images, _): &mut SystemParamItem<Self::Param>,
        ) -> bool {
            images.0.contains(&image)
        }
        fn nvf_images_changed((images, _): &mut SystemParamItem<Self::Param>) -> bool {
            images.is_changed()
        }
    }

    fn image(n: u128) -> AssetId<Image> {
        AssetId::Uuid {
            uuid: Uuid::from_u128(n),
        }
    }

    /// The queue alone, in a world of its own; `cap`: `None` behind a loading screen.
    struct Bench {
        world: World,
        state: bevy_ecs::system::SystemId,
    }

    impl Bench {
        fn new(cap: Option<usize>) -> Self {
            let mut world = World::new();
            world.init_resource::<Images>();
            world.init_resource::<Tried>();
            world.init_resource::<ExtractedAssets<Made>>();
            world.init_resource::<ErasedRenderAssets<u32>>();
            world.init_resource::<PrepareNextFrameAssets<Made>>();
            let state = world.register_system(
                move |mut extracted: ResMut<ExtractedAssets<Made>>,
                      mut assets: ResMut<ErasedRenderAssets<u32>>,
                      mut next: ResMut<PrepareNextFrameAssets<Made>>,
                      param: StaticSystemParam<<Made as ErasedRenderAsset>::Param>| {
                    prepare_queued::<Made>(
                        &mut extracted,
                        &mut assets,
                        &mut next,
                        &mut param.into_inner(),
                        cap.unwrap_or(usize::MAX),
                        None,
                    );
                    extracted.added.clear();
                },
            );
            Bench { world, state }
        }

        fn id(n: u32) -> AssetId<Fake> {
            AssetId::Uuid {
                uuid: Uuid::from_u128(1000 + n as u128),
            }
        }

        /// `(which, value, image, names its image)`
        fn frame(&mut self, assets: &[(u32, u32, u128, bool)]) -> Vec<u32> {
            let mut extracted = self.world.resource_mut::<ExtractedAssets<Made>>();
            for &(n, value, on, named) in assets {
                extracted.added.insert(Self::id(n));
                extracted.extracted.push((
                    Self::id(n),
                    Fake {
                        image: image(on),
                        value,
                        named,
                    },
                ));
            }
            self.world.run_system(self.state).unwrap();
            core::mem::take(&mut self.world.resource_mut::<Tried>().0)
        }

        fn upload(&mut self, n: u128) {
            self.world.resource_mut::<Images>().0.insert(image(n));
        }

        fn drawn(&self, n: u32) -> Option<u32> {
            self.world
                .resource::<ErasedRenderAssets<u32>>()
                .get(Self::id(n))
                .copied()
        }
    }

    #[test]
    fn a_waiting_material_is_tried_when_its_image_comes_and_not_before() {
        let mut b = Bench::new(Some(64));
        assert_eq!(b.frame(&[(1, 10, 1, true), (2, 20, 2, true)]), [10, 20]);
        for _ in 0..3 {
            assert!(b.frame(&[]).is_empty(), "nothing came: nothing is tried");
        }
        b.upload(2);
        assert_eq!(b.frame(&[]), [20]);
        assert_eq!((b.drawn(1), b.drawn(2)), (None, Some(20)));
        b.upload(1);
        assert_eq!(b.frame(&[]), [10]);
        assert_eq!(b.drawn(1), Some(10));
    }

    #[test]
    fn a_material_that_cannot_name_its_image_is_tried_every_frame() {
        let mut b = Bench::new(Some(64));
        assert_eq!(b.frame(&[(1, 10, 1, false)]), [10]);
        assert_eq!(b.frame(&[]), [10]);
        b.upload(1);
        assert_eq!(b.frame(&[]), [10]);
        assert_eq!(b.drawn(1), Some(10));
    }

    #[test]
    fn a_waiting_material_is_tried_now_and_then_all_the_same() {
        let mut b = Bench::new(Some(64));
        b.frame(&[(1, 10, 1, true)]);
        let tries: usize = (0..NVF_TRY_ALL_FRAMES).map(|_| b.frame(&[]).len()).sum();
        assert_eq!(tries, 1);
    }

    #[test]
    fn new_materials_are_capped_and_changes_are_not() {
        let mut b = Bench::new(Some(10));
        b.upload(1);
        // Drawn already: 1..=30.
        for first in [1, 9, 17, 25] {
            let few: Vec<_> = (first..first + 8).map(|n| (n, n, 1, true)).collect();
            assert_eq!(b.frame(&few).len(), 8, "a handful is never held back");
        }
        // 25 new ones and changes to all 30 at once.
        let mut all: Vec<_> = (100..125).map(|n| (n, n, 1, true)).collect();
        all.extend((1..=30).map(|n| (n, 1000 + n, 1, true)));
        let tried = b.frame(&all);
        assert_eq!(tried.iter().filter(|v| **v > 1000).count(), 30);
        assert_eq!(tried.iter().filter(|v| **v < 1000).count(), 10);
        assert!((1..=30).all(|n| b.drawn(n) == Some(1000 + n)));
        // The rest in turn, and a newcomer is not made to wait behind them.
        let tried = b.frame(&[(200, 200, 1, true)]);
        assert_eq!(tried.len(), 11);
        assert_eq!(b.drawn(200), Some(200));
        assert_eq!(b.frame(&[]).len(), 5);
        assert!((100..125).all(|n| b.drawn(n) == Some(n)));
        assert!(b.frame(&[]).is_empty());
    }

    #[test]
    fn no_cap_behind_a_loading_screen() {
        let mut b = Bench::new(None);
        b.upload(1);
        let all: Vec<_> = (0..500).map(|n| (n, n, 1, true)).collect();
        assert_eq!(b.frame(&all).len(), 500);
    }

    #[test]
    fn a_change_that_waits_keeps_its_place_and_its_newest_values() {
        let mut b = Bench::new(Some(2));
        b.upload(1);
        b.frame(&[(1, 10, 1, true)]);
        // Changed to an image that is not there: the old form goes, as upstream has it.
        b.frame(&[(1, 11, 2, true)]);
        assert_eq!(b.drawn(1), None);
        // Changed again while it waits, in a frame full of new ones.
        let mut all: Vec<_> = (100..120).map(|n| (n, n, 1, true)).collect();
        all.push((1, 12, 2, true));
        assert_eq!(b.frame(&all).iter().filter(|v| **v == 12).count(), 1);
        b.upload(2);
        b.frame(&[]);
        assert_eq!(b.drawn(1), Some(12), "not behind the capped ones, and never 11");
        // One held by the cap that a clip changes in every frame is not held for ever.
        let first = b.drawn(119);
        assert_eq!(first, None);
        b.frame(&[(119, 1119, 1, true)]);
        assert_eq!(b.drawn(119), Some(1119));
    }

    #[test]
    fn a_removed_material_leaves_the_queue() {
        let mut b = Bench::new(Some(64));
        b.frame(&[(1, 10, 1, true)]);
        b.world
            .resource_mut::<ExtractedAssets<Made>>()
            .removed
            .insert(Bench::id(1));
        b.frame(&[]);
        b.upload(1);
        assert!(b.frame(&[]).is_empty());
        assert_eq!(b.drawn(1), None);
    }

    /// NVForever material values: the extraction passes over a `Modified` event for an
    /// asset in `nvf_skip`, takes one in `nvf_also` without an event, and forgets both.
    #[test]
    fn the_extraction_honours_the_skip_and_also_lists() {
        let mut app = App::new();
        app.add_plugins(AssetPlugin::default())
            .init_asset::<Fake>()
            .init_resource::<CachedExtractErasedRenderAssetSystemState<Made>>();
        let fake = |value| Fake {
            image: image(1),
            value,
            named: true,
        };
        let ids: Vec<bevy_asset::Handle<Fake>> = (0..3)
            .map(|n| app.world_mut().resource_mut::<Assets<Fake>>().add(fake(n)))
            .collect();
        app.update();
        let mut render = World::new();
        render.init_resource::<ExtractedAssets<Made>>();
        let mut extract = IntoSystem::into_system(extract_erased_render_asset::<Made>);
        extract.initialize(&mut render);
        let mut frame = |app: &mut App, render: &mut World, skip: &[usize], also: &[usize]| {
            {
                let mut lists = render.resource_mut::<ExtractedAssets<Made>>();
                lists.nvf_skip.extend(skip.iter().map(|i| ids[*i].id()));
                lists.nvf_also.extend(also.iter().map(|i| ids[*i].id()));
            }
            let mut main = MainWorld::default();
            core::mem::swap(&mut *main, app.world_mut());
            render.insert_resource(main);
            extract.run((), render).unwrap();
            let mut main = render.remove_resource::<MainWorld>().unwrap();
            core::mem::swap(&mut *main, app.world_mut());
            let lists = render.resource::<ExtractedAssets<Made>>();
            assert!(lists.nvf_skip.is_empty() && lists.nvf_also.is_empty());
            let mut taken: Vec<u32> = lists.extracted.iter().map(|(_, a)| a.value).collect();
            taken.sort_unstable();
            taken
        };
        assert_eq!(frame(&mut app, &mut render, &[], &[]), [0, 1, 2]);
        for h in &ids[..2] {
            app.world_mut()
                .resource_mut::<Assets<Fake>>()
                .get_mut(h)
                .unwrap()
                .value += 10;
        }
        app.update();
        assert_eq!(frame(&mut app, &mut render, &[0], &[2]), [2, 11]);
        assert!(frame(&mut app, &mut render, &[], &[]).is_empty());
    }
}
