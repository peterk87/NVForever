use crate::{
    nvf_quiet::{note_start, nvf_quiet_kinds, NvfAssetNews},
    render_resource::AsBindGroupError, Extract, ExtractSchedule, MainWorld, Render, RenderApp,
    RenderStartup, RenderSystems, Res,
};
use bevy_app::{App, Plugin, SubApp};
use bevy_asset::{Asset, AssetEvent, AssetId, Assets, RenderAssetUsages, UntypedAssetId};
use bevy_ecs::{
    prelude::{Commands, IntoScheduleConfigs, Local, MessageReader, ResMut, Resource},
    schedule::{ScheduleConfigs, SystemSet},
    system::{ScheduleSystem, StaticSystemParam, SystemParam, SystemParamItem, SystemState},
    nvf_watch::NvfWatch,
    world::{FromWorld, Mut, World},
};
use bevy_log::{debug, error};
use bevy_platform::collections::{HashMap, HashSet};
use core::marker::PhantomData;
use core::sync::atomic::{AtomicUsize, Ordering};
use thiserror::Error;

/// Optional diagnostics from one execution of the render asset preparation system.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum NvfUploadPhase {
    Begin(Option<usize>),
    Fresh,
    End { pending: usize, planned: bool },
}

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

/// Error returned when an asset due for extraction has already been extracted
#[derive(Debug, Error)]
pub enum AssetExtractionError {
    #[error("The asset has already been extracted")]
    AlreadyExtracted,
    #[error("The asset type does not support extraction. To clone the asset to the renderworld, use `RenderAssetUsages::default()`")]
    NoExtractionImplementation,
}

/// Describes how an asset gets extracted and prepared for rendering.
///
/// In the [`ExtractSchedule`] step the [`RenderAsset::SourceAsset`] is transferred
/// from the "main world" into the "render world".
///
/// After that in the [`RenderSystems::PrepareAssets`] step the extracted asset
/// is transformed into its GPU-representation of type [`RenderAsset`].
pub trait RenderAsset: Send + Sync + 'static + Sized {
    /// The representation of the asset in the "main world".
    type SourceAsset: Asset + Clone;

    /// Specifies all ECS data required by [`RenderAsset::prepare_asset`].
    ///
    /// For convenience use the [`lifetimeless`](bevy_ecs::system::lifetimeless) [`SystemParam`].
    type Param: SystemParam;

    /// Whether or not to unload the asset after extracting it to the render world.
    #[inline]
    fn asset_usage(_source_asset: &Self::SourceAsset) -> RenderAssetUsages {
        RenderAssetUsages::default()
    }

    /// Size of the data the asset will upload to the gpu. Specifying a return value
    /// will allow the asset to be throttled via [`RenderAssetBytesPerFrame`].
    #[inline]
    #[expect(
        unused_variables,
        reason = "The parameters here are intentionally unused by the default implementation; however, putting underscores here will result in the underscores being copied by rust-analyzer's tab completion."
    )]
    fn byte_len(source_asset: &Self::SourceAsset) -> Option<usize> {
        None
    }

    /// Prepares the [`RenderAsset::SourceAsset`] for the GPU by transforming it into a [`RenderAsset`].
    ///
    /// ECS data may be accessed via `param`.
    fn prepare_asset(
        source_asset: Self::SourceAsset,
        asset_id: AssetId<Self::SourceAsset>,
        param: &mut SystemParamItem<Self::Param>,
        previous_asset: Option<&Self>,
    ) -> Result<Self, PrepareAssetError<Self::SourceAsset>>;

    /// Called whenever the [`RenderAsset::SourceAsset`] has been removed.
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

    /// Make a copy of the asset to be moved to the `RenderWorld` / gpu. Heavy internal data (pixels, vertex attributes)
    /// should be moved into the copy, leaving this asset with only metadata.
    /// An error may be returned to indicate that the asset has already been extracted, and should not
    /// have been modified on the CPU side (as it cannot be transferred to GPU again).
    /// The previous GPU asset is also provided, which can be used to check if the modification is valid.
    fn take_gpu_data(
        _source: &mut Self::SourceAsset,
        _previous_gpu_asset: Option<&Self>,
    ) -> Result<Self::SourceAsset, AssetExtractionError> {
        Err(AssetExtractionError::NoExtractionImplementation)
    }

    /// NVForever: whether this asset is limited by [`nvf_counted_per_frame`] a frame
    /// instead of by its bytes, as one whose data another budget already sent
    /// (a mesh's vertices and indices: the mesh allocator's).
    #[inline]
    fn nvf_counted(_source_asset: &Self::SourceAsset) -> bool {
        false
    }

    /// NVForever: observe preparation without taking ownership of any asset.
    #[doc(hidden)]
    #[inline]
    fn nvf_upload_phase(_param: &mut SystemParamItem<Self::Param>, _event: NvfUploadPhase) {}

    /// NVForever: prepare at most one deferred upload in the background.
    /// The staged item must be charged by bytes and keep its original id.
    #[doc(hidden)]
    #[inline]
    fn nvf_stage(
        _assets: &mut [(AssetId<Self::SourceAsset>, Self::SourceAsset)],
        _prepared: &RenderAssets<Self>,
        _limit: Option<usize>,
        _param: &mut SystemParamItem<Self::Param>,
    ) -> Option<NvfStaged<Self>> {
        None
    }

    /// NVForever texture view swap: whether a changed asset keeps its previous
    /// prepared form in [`RenderAssets`] until the new one is prepared.
    ///
    /// By default (upstream's behaviour) [`prepare_assets`] removes the previous
    /// form as soon as a new version is extracted, so while the per-frame byte
    /// budget or a retry defers the new one, the asset has no prepared form and
    /// whatever uses it waits. With `true` the previous form stays, is passed to
    /// [`RenderAsset::prepare_asset`] when the new one is prepared (that frame or
    /// a later one), and is replaced by it then.
    #[inline]
    fn keep_previous_while_deferred() -> bool {
        false
    }
}

/// This plugin extracts the changed assets from the "app world" into the "render world"
/// and prepares them for the GPU. They can then be accessed from the [`RenderAssets`] resource.
///
/// Therefore it sets up the [`ExtractSchedule`] and
/// [`RenderSystems::PrepareAssets`] steps for the specified [`RenderAsset`].
///
/// The `AFTER` generic parameter can be used to specify that `A::prepare_asset` should not be run until
/// `prepare_assets::<AFTER>` has completed. This allows the `prepare_asset` function to depend on another
/// prepared [`RenderAsset`], for example `Mesh::prepare_asset` relies on `RenderAssets::<GpuImage>` for morph
/// targets, so the plugin is created as `RenderAssetPlugin::<RenderMesh, GpuImage>::default()`.
pub struct RenderAssetPlugin<A: RenderAsset, AFTER: RenderAssetDependency + 'static = ()> {
    phantom: PhantomData<fn() -> (A, AFTER)>,
}

impl<A: RenderAsset, AFTER: RenderAssetDependency + 'static> Default
    for RenderAssetPlugin<A, AFTER>
{
    fn default() -> Self {
        Self {
            phantom: Default::default(),
        }
    }
}

impl<A: RenderAsset, AFTER: RenderAssetDependency + 'static> Plugin
    for RenderAssetPlugin<A, AFTER>
{
    fn build(&self, app: &mut App) {
        app.init_resource::<CachedExtractRenderAssetSystemState<A>>();
        // NVForever, kinds nobody touched.
        let to_extract = anything_to_extract::<A>(app.world_mut());
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .init_resource::<ExtractedAssets<A>>()
                .init_resource::<RenderAssets<A>>()
                .allow_ambiguous_resource::<RenderAssets<A>>()
                .init_resource::<PrepareNextFrameAssets<A>>()
                .add_systems(RenderStartup, collect_render_assets_to_reextract::<A>)
                .add_systems(
                    ExtractSchedule,
                    extract_render_asset::<A>
                        .in_set(AssetExtractionSystems)
                        .run_if(to_extract),
                );
            AFTER::register_system(
                render_app,
                prepare_assets::<A>.in_set(RenderSystems::PrepareAssets),
            );
        }
    }
}

// helper to allow specifying dependencies between render assets
pub trait RenderAssetDependency {
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>);
}

impl RenderAssetDependency for () {
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>) {
        render_app.add_systems(Render, system);
    }
}

impl<A: RenderAsset> RenderAssetDependency for A {
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>) {
        render_app.add_systems(Render, system.after(prepare_assets::<A>));
    }
}

impl<A, B> RenderAssetDependency for (A, B)
where
    A: RenderAsset,
    B: RenderAsset,
{
    fn register_system(render_app: &mut SubApp, system: ScheduleConfigs<ScheduleSystem>) {
        render_app.add_systems(
            Render,
            system.after(prepare_assets::<A>).after(prepare_assets::<B>),
        );
    }
}

/// Temporarily stores the extracted and removed assets of the current frame.
#[derive(Resource)]
pub struct ExtractedAssets<A: RenderAsset> {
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
}

impl<A: RenderAsset> Default for ExtractedAssets<A> {
    fn default() -> Self {
        Self {
            extracted: Default::default(),
            removed: Default::default(),
            modified: Default::default(),
            added: Default::default(),
        }
    }
}

/// Stores all GPU representations ([`RenderAsset`])
/// of [`RenderAsset::SourceAsset`] as long as they exist.
#[derive(Resource)]
pub struct RenderAssets<A: RenderAsset>(HashMap<AssetId<A::SourceAsset>, A>);

impl<A: RenderAsset> Default for RenderAssets<A> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<A: RenderAsset> RenderAssets<A> {
    pub fn get(&self, id: impl Into<AssetId<A::SourceAsset>>) -> Option<&A> {
        self.0.get(&id.into())
    }

    pub fn get_mut(&mut self, id: impl Into<AssetId<A::SourceAsset>>) -> Option<&mut A> {
        self.0.get_mut(&id.into())
    }

    pub fn insert(&mut self, id: impl Into<AssetId<A::SourceAsset>>, value: A) -> Option<A> {
        self.0.insert(id.into(), value)
    }

    pub fn remove(&mut self, id: impl Into<AssetId<A::SourceAsset>>) -> Option<A> {
        self.0.remove(&id.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = (AssetId<A::SourceAsset>, &A)> {
        self.0.iter().map(|(k, v)| (*k, v))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (AssetId<A::SourceAsset>, &mut A)> {
        self.0.iter_mut().map(|(k, v)| (*k, v))
    }
}

#[derive(Resource)]
struct CachedExtractRenderAssetSystemState<A: RenderAsset> {
    state: SystemState<(
        MessageReader<'static, 'static, AssetEvent<A::SourceAsset>>,
        ResMut<'static, Assets<A::SourceAsset>>,
        Option<Res<'static, RenderAssets<A>>>,
    )>,
}

impl<A: RenderAsset> FromWorld for CachedExtractRenderAssetSystemState<A> {
    fn from_world(world: &mut World) -> Self {
        Self {
            state: SystemState::new(world),
        }
    }
}

/// Resource inserted during [`RenderStartup`] containing asset IDs that need
/// re-extraction from the main world after device recovery.
#[derive(Resource)]
pub(crate) struct RenderAssetsToReExtract<A: RenderAsset> {
    ids: Vec<AssetId<A::SourceAsset>>,
}

/// NVForever, kinds nobody touched (nvf_quiet.rs): whether [`extract_render_asset`] would do
/// anything. The lists that it clears are asked too, for the preparation puts assets that it
/// held back into them again (`MeshAllocator`).
fn anything_to_extract<A: RenderAsset>(
    main: &mut World,
) -> impl FnMut(Res<MainWorld>, Res<ExtractedAssets<A>>) -> bool + use<A> {
    let mut news = NvfAssetNews::new::<A::SourceAsset>(main, NvfWatch::default());
    let always = !nvf_quiet_kinds();
    move |main, lists| {
        news.look(&main)
            || always
            || !(lists.extracted.is_empty()
                && lists.removed.is_empty()
                && lists.modified.is_empty()
                && lists.added.is_empty())
    }
}

/// Drains all asset IDs from [`RenderAssets<A>`] to mark for re-extraction.
fn collect_render_assets_to_reextract<A: RenderAsset>(
    mut commands: Commands,
    mut render_assets: ResMut<RenderAssets<A>>,
    mut prepare_next_frame: ResMut<PrepareNextFrameAssets<A>>,
) {
    note_start();
    let ids: Vec<_> = render_assets.0.drain().map(|(id, _)| id).collect();
    prepare_next_frame.assets.clear();
    prepare_next_frame.staged = None;
    if !ids.is_empty() {
        commands.insert_resource(RenderAssetsToReExtract::<A> { ids });
    }
}

/// Extracts all created or modified assets of the corresponding [`RenderAsset::SourceAsset`] type
/// into the "render world", including any assets invalidated by device recovery.
pub(crate) fn extract_render_asset<A: RenderAsset>(
    mut to_reextract: Option<ResMut<RenderAssetsToReExtract<A>>>,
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
        |world, mut cached_state: Mut<CachedExtractRenderAssetSystemState<A>>| {
            let (mut events, mut assets, maybe_render_assets) = cached_state.state.get_mut(world).unwrap();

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
                    AssetEvent::Modified { id } => {
                        needs_extracting.insert(*id);
                        extracted_assets.modified.insert(*id);
                    }
                    AssetEvent::Removed { .. } => {
                        // We don't care that the asset was removed from Assets<T> in the main world.
                        // An asset is only removed from RenderAssets<T> when its last handle is dropped (AssetEvent::Unused).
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

            for id in needs_extracting.drain() {
                if let Some(asset) = assets.get(id) {
                    let asset_usage = A::asset_usage(asset);
                    if asset_usage.contains(RenderAssetUsages::RENDER_WORLD) {
                        if asset_usage == RenderAssetUsages::RENDER_WORLD {
                            if let Some(asset) = assets.get_mut_untracked(id) {
                                let previous_asset = maybe_render_assets.as_ref().and_then(|render_assets| render_assets.get(id));
                                match A::take_gpu_data(asset, previous_asset) {
                                    Ok(gpu_data_asset) => {
                                        extracted_assets.extracted.push((id, gpu_data_asset));
                                        extracted_assets.added.insert(id);
                                    }
                                    Err(e) => {
                                        error!("{} with RenderAssetUsages == RENDER_WORLD cannot be extracted: {e}", core::any::type_name::<A>());
                                    }
                                };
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

/// NVForever: assets that replace something already drawn (a face's own mesh, swapped
/// in for the head it shapes) are prepared the frame they are extracted, outside the
/// per-frame upload budget, so the thing they replace never goes missing while a
/// streaming backlog drains. Marked by the main world with [`nvf_prepare_at_once`].
static NVF_AT_ONCE: std::sync::Mutex<Option<std::collections::HashSet<UntypedAssetId>>> = std::sync::Mutex::new(None);
static NVF_AT_ONCE_ANY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// NVForever: an update of an asset already on the GPU at most this big is prepared at
/// once, outside the budget: Bevy drops the old GPU copy when the new one is extracted,
/// so a deferred update leaves the asset undrawn (a blinking face vanishing for seconds
/// behind a post-load upload backlog). `NVF_UPDATE_AT_ONCE_BYTES` overrides, 0 = off.
fn nvf_update_at_once_bytes() -> usize {
    static BYTES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| {
        std::env::var("NVF_UPDATE_AT_ONCE_BYTES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1024 * 1024)
    })
}

/// NVForever: prepare (and, for a mesh, allocate) this asset the frame it is extracted,
/// outside the upload budgets.
pub fn nvf_prepare_at_once(id: impl Into<UntypedAssetId>) {
    let mut set = NVF_AT_ONCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set.get_or_insert_with(Default::default).insert(id.into());
    NVF_AT_ONCE_ANY.store(true, Ordering::Release);
}

/// NVForever: whether [`nvf_prepare_at_once`] marked the asset (still waiting to prepare).
pub fn nvf_is_at_once(id: impl Into<UntypedAssetId>) -> bool {
    if !NVF_AT_ONCE_ANY.load(Ordering::Acquire) {
        return false;
    }
    let set = NVF_AT_ONCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set.as_ref().is_some_and(|s| s.contains(&id.into()))
}

fn nvf_at_once_done(id: UntypedAssetId) {
    if !NVF_AT_ONCE_ANY.load(Ordering::Acquire) {
        return;
    }
    let mut set = NVF_AT_ONCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(s) = set.as_mut() {
        s.remove(&id);
        if s.is_empty() {
            NVF_AT_ONCE_ANY.store(false, Ordering::Release);
        }
    }
}

/// NVForever: CPU preparation of a single deferred asset. The queue entry owns
/// the token until its normal turn. Invalidating the entry also cancels the
/// result. Preparation, admission, charging and visibility still happen in FIFO
/// order on the render thread.
#[doc(hidden)]
pub struct NvfStaged<A: RenderAsset> {
    pub(crate) id: AssetId<A::SourceAsset>,
    pub(crate) bytes: usize,
    pub(crate) finish: NvfFinish<A>,
}

type NvfFinish<A> = Box<dyn FnOnce(
    &mut <A as RenderAsset>::SourceAsset,
    &mut SystemParamItem<<A as RenderAsset>::Param>,
) + Send + Sync>;

// TODO: consider storing inside system?
/// All assets that should be prepared next frame.
#[derive(Resource)]
pub struct PrepareNextFrameAssets<A: RenderAsset> {
    assets: Vec<(AssetId<A::SourceAsset>, A::SourceAsset)>,
    staged: Option<NvfStaged<A>>,
}

impl<A: RenderAsset> Default for PrepareNextFrameAssets<A> {
    fn default() -> Self {
        Self {
            assets: Default::default(),
            staged: None,
        }
    }
}

/// NVForever: the assets [`RenderAsset::nvf_counted`] names prepared a frame at most while
/// the byte limit is on: the mesh allocator's own count for new meshes. `NVF_MESH_META_COUNT=<n>`
/// sets another, 0 holds them to the byte limit with the textures as before: meshes whose
/// buffers were filled stood undrawn for seconds behind a town's textures.
fn nvf_counted_per_frame() -> usize {
    static COUNT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *COUNT.get_or_init(|| {
        std::env::var("NVF_MESH_META_COUNT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(64)
    })
}

impl<A: RenderAsset> PrepareNextFrameAssets<A> {
    /// NVForever loading drain (#8433): number of extracted assets deferred to future render frames.
    pub fn len(&self) -> usize {
        self.assets.len()
    }

    /// NVForever loading drain (#8433): whether no extracted assets are deferred to future frames.
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }
}

/// This system prepares all assets of the corresponding [`RenderAsset::SourceAsset`] type
/// which where extracted this frame for the GPU.
pub fn prepare_assets<A: RenderAsset>(
    mut extracted_assets: ResMut<ExtractedAssets<A>>,
    mut render_assets: ResMut<RenderAssets<A>>,
    mut prepare_next_frame: ResMut<PrepareNextFrameAssets<A>>,
    param: StaticSystemParam<<A as RenderAsset>::Param>,
    bpf: Res<RenderAssetBytesPerFrameLimiter>,
) {
    let mut wrote_asset_count = 0;
    // NVForever: the bytes an asset counts for (none when it is counted by number), and
    // whether the frame has no room left for it.
    let per_frame = nvf_counted_per_frame();
    let mut counted = 0;
    let charge = |asset: &A::SourceAsset| match A::byte_len(asset) {
        Some(_) if per_frame > 0 && A::nvf_counted(asset) => (0, true),
        size => (size.unwrap_or(0), false),
    };
    let full = |by_count: bool, counted: usize| {
        if by_count {
            bpf.max_bytes.is_some() && counted >= per_frame
        } else {
            bpf.exhausted()
        }
    };

    let mut param = param.into_inner();
    A::nvf_upload_phase(&mut param, NvfUploadPhase::Begin(bpf.max_bytes));
    let queued_assets = core::mem::take(&mut prepare_next_frame.assets);
    let mut stage = prepare_next_frame.staged.take();
    for (id, mut extracted_asset) in queued_assets {
        if extracted_assets.removed.contains(&id) || extracted_assets.added.contains(&id) {
            // skip previous frame's assets that have been removed or updated
            continue;
        }

        let staged = stage.as_ref().is_some_and(|job| job.id == id);
        let (size, by_count) = if let Some(job) = stage.as_ref().filter(|_| staged) {
            (job.bytes, false)
        } else {
            charge(&extracted_asset)
        };
        let write_bytes = if staged || A::byte_len(&extracted_asset).is_some() {
            // Admit whole assets to guarantee forward progress even if one
            // asset alone exceeds the budget.
            if full(by_count, counted) {
                if staged {
                    prepare_next_frame.staged = stage.take();
                }
                prepare_next_frame.assets.push((id, extracted_asset));
                continue;
            }
            size
        } else {
            0
        };

        if staged {
            let job = stage.take().expect("staged queue entry");
            (job.finish)(&mut extracted_asset, &mut param);
        }
        let previous_asset = render_assets.get(id);
        match A::prepare_asset(extracted_asset, id, &mut param, previous_asset) {
            Ok(prepared_asset) => {
                render_assets.insert(id, prepared_asset);
                bpf.write_bytes(write_bytes);
                counted += usize::from(by_count);
                wrote_asset_count += 1;
            }
            Err(PrepareAssetError::RetryNextUpdate(extracted_asset)) => {
                prepare_next_frame.assets.push((id, extracted_asset));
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
        nvf_at_once_done(removed.untyped());
        render_assets.remove(removed);
        A::unload_asset(removed, &mut param);
    }

    // NVForever texture view swap: an asset type that keeps its previous form
    // while the new one is deferred leaves it in `render_assets` here; the queued
    // path above then finds it with `get` and `insert` replaces it.
    A::nvf_upload_phase(&mut param, NvfUploadPhase::Fresh);
    let keep_previous = A::keep_previous_while_deferred();
    for (id, extracted_asset) in extracted_assets.extracted.drain(..) {
        // we remove previous here to ensure that if we are updating the asset then
        // any users will not see the old asset after a new asset is extracted,
        // even if the new asset is not yet ready or we are out of bytes to write.
        let removed_previous = if keep_previous {
            None
        } else {
            render_assets.remove(id)
        };
        let previous_asset = if keep_previous {
            render_assets.get(id)
        } else {
            removed_previous.as_ref()
        };
        // NVForever: small updates of drawn assets and marked replacements skip the budget.
        // Not the updates of a type that stays drawn in its old form meanwhile.
        let size = A::byte_len(&extracted_asset);
        let at_once = nvf_is_at_once(id.untyped())
            || (removed_previous.is_some() && size.is_some_and(|s| s <= nvf_update_at_once_bytes()));

        let (charged, by_count) = charge(&extracted_asset);
        let write_bytes = if size.is_some() {
            if full(by_count, counted) && !at_once {
                prepare_next_frame.assets.push((id, extracted_asset));
                continue;
            }
            charged
        } else {
            0
        };

        match A::prepare_asset(extracted_asset, id, &mut param, previous_asset) {
            Ok(prepared_asset) => {
                render_assets.insert(id, prepared_asset);
                if at_once {
                    nvf_at_once_done(id.untyped());
                }
                bpf.write_bytes(write_bytes);
                counted += usize::from(by_count && !at_once);
                wrote_asset_count += 1;
            }
            Err(PrepareAssetError::RetryNextUpdate(extracted_asset)) => {
                prepare_next_frame.assets.push((id, extracted_asset));
            }
            Err(PrepareAssetError::AsBindGroupError(e)) => {
                error!(
                    "{} Bind group construction failed: {e}",
                    core::any::type_name::<A>()
                );
            }
        }
    }

    // The previous head can be superseded or removed. Never pass its staging
    // data to a newly extracted version, even if the asset id was reused.
    drop(stage);
    if prepare_next_frame.staged.is_none() {
        prepare_next_frame.staged = A::nvf_stage(
            &mut prepare_next_frame.assets, &render_assets, bpf.max_bytes, &mut param,
        );
    }

    A::nvf_upload_phase(
        &mut param,
        NvfUploadPhase::End {
            pending: prepare_next_frame.assets.len(),
            planned: prepare_next_frame.staged.is_some(),
        },
    );

    if bpf.exhausted() && !prepare_next_frame.assets.is_empty() {
        debug!(
            "{} write budget exhausted with {} assets remaining (wrote {})",
            core::any::type_name::<A>(),
            prepare_next_frame.assets.len(),
            wrote_asset_count
        );
    }
}

pub fn reset_render_asset_bytes_per_frame(
    mut bpf_limiter: ResMut<RenderAssetBytesPerFrameLimiter>,
) {
    bpf_limiter.reset();
}

pub fn extract_render_asset_bytes_per_frame(
    bpf: Extract<Res<RenderAssetBytesPerFrame>>,
    mut bpf_limiter: ResMut<RenderAssetBytesPerFrameLimiter>,
) {
    bpf_limiter.max_bytes = bpf.max_bytes;
}

/// A resource that defines the amount of data allowed to be transferred from CPU to GPU
/// each frame, preventing choppy frames at the cost of waiting longer for GPU assets
/// to become available.
#[derive(Resource, Default)]
pub struct RenderAssetBytesPerFrame {
    pub max_bytes: Option<usize>,
}

impl RenderAssetBytesPerFrame {
    /// `max_bytes`: the number of bytes to write per frame.
    ///
    /// This is a soft limit: only full assets are written currently, uploading stops
    /// after the first asset that exceeds the limit.
    ///
    /// To participate, assets should implement [`RenderAsset::byte_len`]. If the default
    /// is not overridden, the assets are assumed to be small enough to upload without restriction.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes: Some(max_bytes),
        }
    }
}

/// A render-world resource that facilitates limiting the data transferred from CPU to GPU
/// each frame, preventing choppy frames at the cost of waiting longer for GPU assets
/// to become available.
#[derive(Resource, Default)]
pub struct RenderAssetBytesPerFrameLimiter {
    /// Populated by [`RenderAssetBytesPerFrame`] during extraction.
    pub max_bytes: Option<usize>,
    /// Bytes written this frame.
    pub bytes_written: AtomicUsize,
}

impl RenderAssetBytesPerFrameLimiter {
    /// Reset the available bytes. Called once per frame during extraction by [`crate::RenderPlugin`].
    pub fn reset(&mut self) {
        if self.max_bytes.is_none() {
            return;
        }
        self.bytes_written.store(0, Ordering::Relaxed);
    }

    /// Check how many bytes are available for writing.
    pub fn available_bytes(&self, required_bytes: usize) -> usize {
        if let Some(max_bytes) = self.max_bytes {
            let total_bytes = self
                .bytes_written
                .fetch_add(required_bytes, Ordering::Relaxed);

            // The bytes available is the inverse of the amount we overshot max_bytes
            if total_bytes >= max_bytes {
                required_bytes.saturating_sub(total_bytes - max_bytes)
            } else {
                required_bytes
            }
        } else {
            required_bytes
        }
    }

    /// Decreases the available bytes for the current frame.
    pub(crate) fn write_bytes(&self, bytes: usize) {
        if self.max_bytes.is_some() && bytes > 0 {
            self.bytes_written.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    /// Returns `true` if there are no remaining bytes available for writing this frame.
    pub(crate) fn exhausted(&self) -> bool {
        if let Some(max_bytes) = self.max_bytes {
            let bytes_written = self.bytes_written.load(Ordering::Relaxed);
            bytes_written >= max_bytes
        } else {
            false
        }
    }
}
