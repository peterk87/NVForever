use core::{
    iter,
    num::NonZero,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
};

use bevy_camera::Camera;
use bevy_ecs::{entity::EntityHashMap, prelude::*};
use bevy_light::{
    cluster::{
        nvf_bits::{nvf_less_cpu_stats, NvfClusterBits, NvfClusterKind},
        ClusterableObjectCounts, ClusterableObjects, Clusters, GlobalClusterGpuSettings,
        GlobalClusterSettings,
    },
    ClusteredDecal, EnvironmentMapLight, IrradianceVolume, PointLight, RectLight, SpotLight,
};
use bevy_math::{uvec4, UVec3, UVec4, Vec4};
use bevy_platform::time::Instant;
use bevy_render::{
    render_resource::{
        BindingResource, BufferBindingType, BufferUsages, DownlevelFlags, RawBufferVec, ShaderSize,
        ShaderType, UniformBuffer,
    },
    renderer::{RenderAdapter, RenderDevice, RenderQueue},
    sync_world::{MainEntity, RenderEntity},
    Extract,
};
use bytemuck::{Pod, Zeroable};
use tracing::{error, info, trace, warn};

use crate::{MeshPipeline, RenderViewLightProbes};

pub(crate) mod gpu;

// NOTE: this must be kept in sync with the same constants in
// `mesh_view_types.wesl`.
pub const MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS: usize = 204;
// Make sure that the clusterable object buffer doesn't overflow the maximum
// size of a UBO on WebGL 2.
const _: () =
    assert!(size_of::<GpuClusteredLight>() * MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS <= 16384);

// NOTE: Clustered-forward rendering requires 3 storage buffer bindings so check that
// at least that many are supported using this constant and SupportedBindingType::from_device()
pub const CLUSTERED_FORWARD_STORAGE_BUFFER_COUNT: u32 = 3;

// this must match CLUSTER_COUNT_SIZE in pbr.wesl
// and must be large enough to contain MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS
const CLUSTER_COUNT_SIZE: u32 = 9;

const CLUSTER_OFFSET_MASK: u32 = (1 << (32 - (CLUSTER_COUNT_SIZE * 2))) - 1;
const CLUSTER_COUNT_MASK: u32 = (1 << CLUSTER_COUNT_SIZE) - 1;

/// The initial capacity of the Z slice list.
///
/// The application can override this by setting
/// [`GlobalClusterGpuSettings::initial_z_slice_list_capacity`].
pub const GPU_CLUSTERING_INITIAL_Z_SLICE_LIST_CAPACITY: usize = 1024;

/// The initial capacity of the clustered object index list.
///
/// The application can override this by setting
/// [`GlobalClusterGpuSettings::initial_index_list_capacity`].
pub const GPU_CLUSTERING_INITIAL_INDEX_LIST_CAPACITY: usize = 65536;

/// Creates the default [`GlobalClusterSettings`] resource.
pub(crate) fn make_global_cluster_settings(world: &World) -> GlobalClusterSettings {
    let device = world.resource::<RenderDevice>();
    let adapter = world.resource::<RenderAdapter>();
    let clustered_decals_are_usable =
        crate::decal::clustered::clustered_decals_are_usable(device, adapter);
    let supports_storage_buffers = matches!(
        device.get_supported_read_only_binding_type(CLUSTERED_FORWARD_STORAGE_BUFFER_COUNT),
        BufferBindingType::Storage { .. }
    );

    // We need to support compute shaders to use GPU clustering. To deal with
    // the `WGPU_SETTINGS_PRIO="webgl2"` environment setting, we check the
    // `RenderDevice` limits in addition to the `RenderAdapter`.
    //
    // Some android devices report the capabilities and limits wrong, so we can't rely on them.
    // See <https://github.com/bevyengine/bevy/issues/23208> for Android issues
    //
    // GPU clustering doesn't work properly on iOS simulator. See https://github.com/bevyengine/bevy/issues/23428
    let gpu_clustering_supported = !(cfg!(target_os = "android") || cfg!(target_abi = "sim"))
        && adapter
            .get_downlevel_capabilities()
            .flags
            .contains(DownlevelFlags::COMPUTE_SHADERS)
        && device.limits().max_storage_buffers_per_shader_stage > 0;

    let gpu_clustering = if gpu_clustering_supported {
        info!("GPU clustering is supported on this device.");
        Some(GlobalClusterGpuSettings {
            initial_z_slice_list_capacity: GPU_CLUSTERING_INITIAL_Z_SLICE_LIST_CAPACITY,
            initial_index_list_capacity: GPU_CLUSTERING_INITIAL_INDEX_LIST_CAPACITY,
        })
    } else {
        info!("GPU clustering isn't supported on this device; falling back to CPU clustering.");
        None
    };

    GlobalClusterSettings {
        supports_storage_buffers,
        clustered_decals_are_usable,
        gpu_clustering,
        max_uniform_buffer_clusterable_objects: MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS,
        view_cluster_bindings_max_indices: ViewClusterBindings::MAX_INDICES,
    }
}

/// The GPU-side structure that stores information about a clustered light
/// (point, spot or rectangle).
///
/// This is *not* used for other clustered objects, such as light probes.
#[derive(Copy, Clone, ShaderType, Default, Pod, Zeroable, Debug)]
#[repr(C)]
pub struct GpuClusteredLight {
    // For point lights: the lower-right 2x2 values of the projection matrix [2][2] [2][3] [3][2] [3][3]
    // For spot lights: 2 components of the direction (x,z), spot_scale and spot_offset
    // For rect lights: rotation quaternion.
    pub(crate) light_custom_data: Vec4,
    // For rect lights: pack height in color_inverse_square_range.w.
    pub(crate) color_inverse_square_range: Vec4,
    // For rect lights: pack width in position_radius.w.
    pub(crate) position_radius: Vec4,
    pub(crate) flags: u32,
    pub(crate) shadow_depth_bias: f32,
    pub(crate) shadow_normal_bias: f32,
    pub(crate) spot_light_tan_angle: f32,
    pub(crate) soft_shadow_size: f32,
    pub(crate) shadow_map_near_z: f32,
    /// The decal applied to this light.
    ///
    /// Note that this is separate from clustered decals. Clustered decals have
    /// their own structures and don't use [`GpuClusteredLight`].
    pub(crate) decal_index: u32,
    /// The radius of the range that the light affects, used for clustering.
    pub(crate) range: f32,
}

/// Contains information about clusterable objects in the scene that's global:
/// i.e. not specific to any view.
#[derive(Resource)]
pub struct GlobalClusterableObjectMeta {
    /// GPU buffers that hold data about the clustered lights.
    ///
    /// This is only for lights. Data about other clusterable objects are stored
    /// in other buffers.
    pub gpu_clustered_lights: GpuClusteredLights,

    /// Maps a *render-world* entity to the index in the appropriate list.
    ///
    /// Only clusterable objects that have render-world entities are in this
    /// list! In particular, light probes (reflection probes and irradiance
    /// volumes) are not.
    pub entity_to_index: EntityHashMap<usize>,
}

/// GPU buffers that hold data about the clustered lights.
///
/// This is only for lights. Data about other clusterable objects are stored in
/// other buffers.
///
/// This has two variants in order to handle platforms in which storage buffers
/// aren't available.
pub struct GpuClusteredLights {
    data: RawBufferVec<GpuClusteredLight>,
    is_storage_buffer: bool,
}

#[derive(Component)]
pub struct ExtractedClusterConfig {
    /// Special near value for cluster calculations
    pub(crate) near: f32,
    pub(crate) far: f32,
    /// Number of clusters in `X` / `Y` / `Z` in the view frustum
    pub(crate) dimensions: UVec3,
}

impl<'a> From<&'a Clusters> for ExtractedClusterConfig {
    fn from(clusters: &'a Clusters) -> Self {
        Self {
            near: clusters.near,
            far: clusters.far,
            dimensions: clusters.dimensions,
        }
    }
}

/// A single command in the stream that [`extract_clusters_for_cpu_clustering`]
/// produces.
enum ExtractedClusterableObjectElement {
    /// Marks the beginning of a new cluster.
    ClusterHeader(ClusterableObjectCounts),
    /// Additional copies of the previous cluster (CPU clustering with SSBOs).
    Repeat(usize),
    /// Represents a light.
    ///
    /// The given entity is the render-world entity.
    Light(Entity),
    /// Represents a reflection probe.
    ///
    /// The given entity is the main-world entity of the light probe, as light
    /// probes don't have render world entities.
    ReflectionProbe(MainEntity),
    /// Represents an irradiance volume.
    ///
    /// The given entity is the main-world entity of the light probe, as light
    /// probes don't have render world entities.
    IrradianceVolume(MainEntity),
    /// Represents a clustered decal.
    ///
    /// The given entity is the render-world entity.
    Decal(Entity),
}

#[derive(Component)]
pub struct ExtractedClusterableObjects {
    data: Vec<ExtractedClusterableObjectElement>,
    /// NVForever: the clusters as bits, and `data` empty (bevy_light `nvf_bits.rs`).
    nvf: Option<NvfExtractedBits>,
}

/// NVForever: a view's cluster bits in the render world, copied only when they are others.
#[derive(Default)]
struct NvfExtractedBits {
    bits: NvfClusterBits,
    /// What each of the bits' objects is here; `None`: not in the render world.
    objects: Vec<Option<ExtractedClusterableObjectElement>>,
}

#[derive(ShaderType)]
struct GpuClusterOffsetsAndCountsUniform {
    data: Box<[UVec4; ViewClusterBindings::MAX_UNIFORM_ITEMS]>,
}

#[derive(ShaderType, Default)]
struct GpuClusterableObjectIndexListsStorage {
    #[shader(size(runtime))]
    data: Vec<u32>,
}

#[derive(ShaderType, Default)]
struct GpuClusterOffsetsAndCountsStorage {
    /// The starting offset, followed by the number of point lights, spot
    /// lights, rect lights, reflection probes, and irradiance volumes in each cluster,
    /// in that order. The remaining fields are filled with zeroes.
    #[shader(size(runtime))]
    data: Vec<GpuClusterOffsetAndCounts>,
}

/// The type we use for the offset and counts for each cluster.
type GpuClusterOffsetAndCounts = [UVec4; 2];

enum ViewClusterBuffers {
    Uniform {
        // NOTE: UVec4 is because all arrays in Std140 layout have 16-byte alignment
        clusterable_object_index_lists: UniformBuffer<GpuClusterableObjectIndexListsUniform>,
        // NOTE: UVec4 is because all arrays in Std140 layout have 16-byte alignment
        cluster_offsets_and_counts: UniformBuffer<GpuClusterOffsetsAndCountsUniform>,
    },
    Storage {
        clusterable_object_index_lists: RawBufferVec<u32>,
        cluster_offsets_and_counts: RawBufferVec<GpuClusterOffsetAndCounts>,
    },
}

#[derive(Component)]
pub struct ViewClusterBindings {
    n_indices: usize,
    n_offsets: usize,
    buffers: ViewClusterBuffers,
    /// NVForever: the cluster bits these buffers were written from, and each object's index
    /// then; `None` when something else wrote them.
    nvf_written: Option<u64>,
    nvf_index: Vec<u32>,
}

pub fn init_global_clusterable_object_meta(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
) {
    commands.insert_resource(GlobalClusterableObjectMeta::new(
        render_device.get_supported_read_only_binding_type(CLUSTERED_FORWARD_STORAGE_BUFFER_COUNT),
    ));
}

impl GlobalClusterableObjectMeta {
    pub fn new(buffer_binding_type: BufferBindingType) -> Self {
        Self {
            gpu_clustered_lights: GpuClusteredLights::new(buffer_binding_type),
            entity_to_index: EntityHashMap::default(),
        }
    }
}

impl GpuClusteredLights {
    fn new(buffer_binding_type: BufferBindingType) -> Self {
        match buffer_binding_type {
            BufferBindingType::Storage { .. } => Self::storage(),
            BufferBindingType::Uniform => Self::uniform(),
        }
    }

    fn uniform() -> Self {
        GpuClusteredLights {
            data: RawBufferVec::new(BufferUsages::UNIFORM),
            is_storage_buffer: false,
        }
    }

    fn storage() -> Self {
        GpuClusteredLights {
            data: RawBufferVec::new(BufferUsages::STORAGE),
            is_storage_buffer: true,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.data.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.data.len()
    }

    pub(crate) fn is_storage_buffer(&self) -> bool {
        self.is_storage_buffer
    }

    pub(crate) fn add(&mut self, light: GpuClusteredLight) {
        if self.is_storage_buffer || self.data.len() < MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS {
            self.data.push(light);
        }
    }

    pub(crate) fn write_buffer(
        &mut self,
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
    ) {
        if self.is_storage_buffer {
            if self.data.is_empty() {
                self.data.push(GpuClusteredLight::default());
            }
        } else {
            while self.data.len() < MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS {
                self.data.push(GpuClusteredLight::default());
            }
        }

        self.data.write_buffer(render_device, render_queue);
    }

    pub fn binding(&self) -> Option<BindingResource<'_>> {
        self.data.binding()
    }

    pub fn min_size(buffer_binding_type: BufferBindingType) -> NonZero<u64> {
        match buffer_binding_type {
            BufferBindingType::Storage { .. } => GpuClusteredLight::min_size(),
            BufferBindingType::Uniform => NonZero::try_from(
                u64::from(GpuClusteredLight::min_size())
                    * MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS as u64,
            )
            .unwrap(),
        }
    }

    pub fn max_clustered_lights(&self) -> Option<usize> {
        if self.is_storage_buffer {
            None
        } else {
            Some(MAX_UNIFORM_BUFFER_CLUSTERABLE_OBJECTS)
        }
    }
}

/// A shortcut for testing the type of a clusterable object.
type ClusterExtractionMapperQueryFlags = (
    Has<PointLight>,
    Has<SpotLight>,
    Has<RectLight>,
    Has<EnvironmentMapLight>,
    Has<IrradianceVolume>,
    Has<ClusteredDecal>,
);
/// A shortcut for testing whether an entity is any type of clusterable object.
type ClusterExtractionMapperQueryFilter = Or<(
    With<PointLight>,
    With<SpotLight>,
    With<RectLight>,
    With<EnvironmentMapLight>,
    With<IrradianceVolume>,
    With<ClusteredDecal>,
)>;

/// A run condition that tests whether GPU clustering is enabled.
///
/// This is the version for use in extraction systems.
pub fn gpu_clustering_is_enabled_during_extraction(
    global_cluster_settings: Extract<Res<GlobalClusterSettings>>,
) -> bool {
    global_cluster_settings.gpu_clustering.is_some()
}

/// A run condition that tests whether GPU clustering is enabled.
///
/// This is the version for use in non-extraction systems.
pub fn gpu_clustering_is_enabled(global_cluster_settings: Res<GlobalClusterSettings>) -> bool {
    global_cluster_settings.gpu_clustering.is_some()
}

/// Extracts the clusters that the CPU produced into the render world.
pub fn extract_clusters_for_cpu_clustering(
    mut commands: Commands,
    views: Extract<Query<(RenderEntity, &Clusters, &Camera)>>,
    mapper: Extract<
        Query<
            (Option<&RenderEntity>, ClusterExtractionMapperQueryFlags),
            ClusterExtractionMapperQueryFilter,
        >,
    >,
    global_cluster_settings: Extract<Res<GlobalClusterSettings>>,
    mut extracted: Query<&mut ExtractedClusterableObjects>,
) {
    let started = Instant::now();
    for (entity, clusters, camera) in &views {
        let mut entity_commands = commands
            .get_entity(entity)
            .expect("Clusters entity wasn't synced.");
        if !camera.is_active {
            entity_commands.remove::<(ExtractedClusterableObjects, ExtractedClusterConfig)>();
            continue;
        }

        // NVForever: the bits as they are; each object is looked up once for all its clusters.
        if clusters.nvf_bits.live {
            let copy = |to: &mut NvfExtractedBits| {
                if to.bits.live && to.bits.version == clusters.nvf_bits.version {
                    return;
                }
                to.bits.copy_from(&clusters.nvf_bits);
                to.objects.clear();
                to.objects.extend(to.bits.objects.iter().map(|&(object, kind)| {
                    use ExtractedClusterableObjectElement::*;
                    let in_render_world = || {
                        let (render_entity, _) = mapper.get(object).ok()?;
                        render_entity.map(|e| **e)
                    };
                    match kind {
                        NvfClusterKind::PointLight
                        | NvfClusterKind::SpotLight
                        | NvfClusterKind::RectLight => in_render_world().map(Light),
                        NvfClusterKind::Decal => in_render_world().map(Decal),
                        NvfClusterKind::ReflectionProbe => {
                            Some(ReflectionProbe(MainEntity::from(object)))
                        }
                        NvfClusterKind::IrradianceVolume => {
                            Some(IrradianceVolume(MainEntity::from(object)))
                        }
                    }
                }));
            };
            if let Ok(mut objects) = extracted.get_mut(entity) {
                objects.data.clear();
                copy(objects.nvf.get_or_insert_default());
            } else {
                let mut nvf = NvfExtractedBits::default();
                copy(&mut nvf);
                entity_commands.insert(ExtractedClusterableObjects {
                    data: Vec::new(),
                    nvf: Some(nvf),
                });
            }
            entity_commands.insert(ExtractedClusterConfig::from(clusters));
            continue;
        }

        let clusterable_objects = match clusters.clusterable_objects {
            ClusterableObjects::Cpu(ref cpu_clusterable_objects) => cpu_clusterable_objects,
            ClusterableObjects::Gpu => {
                error!("Clusterable objects must have been in CPU mode if doing CPU clustering");
                continue;
            }
        };

        // Adjacent clusters frequently list the same lights in the same order.
        // Resolve each such run once in this read-only query. The uniform path
        // still processes individual records for its per-index capacity limit.
        // This is the same device capability that selects the storage layout
        // in MeshPipeline. No view is reused as a source across frames.
        let storage = global_cluster_settings.supports_storage_buffers;
        // Sample a few independent pairs before spending comparisons on a
        // highly irregular grid. This never decides equality for the encoder.
        let group = storage && clusterable_objects.windows(2)
            .step_by((clusterable_objects.len() / 24).max(1))
            .filter(|pair| pair[0] == pair[1])
            .nth(2).is_some();
        let mut data = Vec::with_capacity(if group { 64 } else { clusterable_objects.len() });
        let mut rest = clusterable_objects.as_slice();
        while let Some((cluster_objects, tail)) = rest.split_first() {
            let copies = if group {
                tail.iter().take_while(|&other| other == cluster_objects).count()
            } else {
                0
            };
            rest = &tail[copies..];
            data.push(ExtractedClusterableObjectElement::ClusterHeader(
                cluster_objects.counts,
            ));
            for clusterable_entity in cluster_objects.iter() {
                let Ok((
                    maybe_render_entity,
                    (
                        is_point_light,
                        is_spot_light,
                        is_rect_light,
                        is_reflection_probe,
                        is_irradiance_volume,
                        is_clustered_decal,
                    ),
                )) = mapper.get(*clusterable_entity)
                else {
                    error!(
                        "Couldn't find clustered object {:?} in the main world",
                        clusterable_entity
                    );
                    continue;
                };

                if let Some(render_entity) = maybe_render_entity {
                    if is_clustered_decal {
                        data.push(ExtractedClusterableObjectElement::Decal(**render_entity));
                    } else if is_point_light || is_spot_light || is_rect_light {
                        data.push(ExtractedClusterableObjectElement::Light(**render_entity));
                    }
                }
                if is_reflection_probe {
                    data.push(ExtractedClusterableObjectElement::ReflectionProbe(
                        MainEntity::from(*clusterable_entity),
                    ));
                }
                if is_irradiance_volume {
                    data.push(ExtractedClusterableObjectElement::IrradianceVolume(
                        MainEntity::from(*clusterable_entity),
                    ));
                }
            }
            if copies != 0 {
                data.push(ExtractedClusterableObjectElement::Repeat(copies));
            }
        }

        entity_commands.insert((
            ExtractedClusterableObjects { data, nvf: None },
            ExtractedClusterConfig::from(clusters),
        ));
    }

    commands.insert_resource(global_cluster_settings.clone());
    NVF_EXTRACTING.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
}

/// NVForever: nanoseconds in [`extract_clusters_for_cpu_clustering`] since the last line of the
/// log, which [`NvfGridStats`] writes.
static NVF_EXTRACTING: AtomicU64 = AtomicU64::new(0);

/// NVForever: how many times a view's cluster buffers were written, for tests.
static NVF_WRITTEN: AtomicU32 = AtomicU32::new(0);

/// NVForever: how many times the cluster buffers of a view were written from bits so far.
pub fn nvf_cluster_writes() -> u32 {
    NVF_WRITTEN.load(Ordering::Relaxed)
}

/// NVForever: what the clusters cost in the render world (`NVF_LESS_CPU_STATS=1`).
#[derive(Default)]
pub struct NvfGridStats {
    since: Option<Instant>,
    frames: u32,
    nanoseconds: u128,
    views: u32,
    kept: u32,
    bits: bool,
}

impl NvfGridStats {
    fn frame(&mut self, started: Instant) {
        self.frames += 1;
        self.nanoseconds += started.elapsed().as_nanos();
        if self.since.get_or_insert(started).elapsed().as_secs_f32() < 5.0 {
            return;
        }
        let each = |ns: f64| ns / 1000.0 / f64::from(self.frames);
        info!(
            "less cpu, light grid: {} {:.1} us a frame to extract, {:.1} us to prepare, {} of {} views not written again",
            if self.bits { "bits" } else { "lists" },
            each(NVF_EXTRACTING.swap(0, Ordering::Relaxed) as f64),
            each(self.nanoseconds as f64),
            self.kept,
            self.views,
        );
        *self = Self { since: Some(Instant::now()), ..Self::default() };
    }
}

/// Only cache compact CPU storage grids. Compare exactly what affects the
/// packed bytes, including the current GPU index for each light and decal.
/// A probe resolving late, a missing index, or a long record stream goes
/// through the regular writer. Empty keys never authorize an upload skip.
#[derive(Clone, Copy, PartialEq)]
enum CpuClusterRecord {
    Header(ClusterableObjectCounts),
    Copies(usize),
    Index(usize),
}

#[inline(never)]
fn same_cpu_cluster_grid(
    previous: &mut Vec<CpuClusterRecord>,
    data: &[ExtractedClusterableObjectElement],
    indices: &EntityHashMap<usize>,
) -> bool {
    use ExtractedClusterableObjectElement::*;
    let mut same = previous.len() == data.len();
    if !same {
        previous.clear();
        previous.reserve(data.len());
    }
    for (i, entry) in data.iter().enumerate() {
        let current = match entry {
            Repeat(n) => CpuClusterRecord::Copies(*n),
            ClusterHeader(c) => CpuClusterRecord::Header(*c),
            Light(e) | Decal(e) => match indices.get(e) {
                Some(&index) => CpuClusterRecord::Index(index),
                None => {
                    previous.clear();
                    return false;
                }
            },
            ReflectionProbe(_) | IrradianceVolume(_) => {
                previous.clear();
                return false;
            }
        };
        if same && previous[i] == current {
            continue;
        }
        if same {
            same = false;
            previous.truncate(i);
        }
        previous.push(current);
    }
    same
}

/// Last frame's compact CPU inputs, held by the preparation system. Only
/// successive views with the same unchanged bindings can skip an upload.
#[derive(Default)]
pub struct CpuClusterHistory {
    previous: EntityHashMap<Vec<CpuClusterRecord>>,
    current: EntityHashMap<Vec<CpuClusterRecord>>,
}

impl CpuClusterHistory {
    fn unchanged(
        &mut self,
        view: Entity,
        bindings_unchanged: bool,
        data: &[ExtractedClusterableObjectElement],
        indices: &EntityHashMap<usize>,
    ) -> bool {
        if data.is_empty() || data.len() > 1024 {
            return false;
        }
        let mut key = self.previous.remove(&view).unwrap_or_default();
        let matched = same_cpu_cluster_grid(&mut key, data, indices);
        if !key.is_empty() {
            self.current.insert(view, key);
        }
        matched && bindings_unchanged
    }

    fn finish_frame(&mut self) {
        // Drop a key immediately if its view disappears, goes through a
        // different clustering mode, or no longer has compact inputs.
        self.previous.clear();
        core::mem::swap(&mut self.previous, &mut self.current);
    }
}

/// Creates and populates the GPU buffers that store clusters when CPU
/// clustering is being used.
pub fn prepare_clusters_for_cpu_clustering(
    mut commands: Commands,
    mut history: Local<CpuClusterHistory>,
    (mut nvf_index, mut nvf_stats): (Local<Vec<u32>>, Local<NvfGridStats>),
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mesh_pipeline: Res<MeshPipeline>,
    global_clusterable_object_meta: Res<GlobalClusterableObjectMeta>,
    mut views: Query<(
        Entity,
        &ExtractedClusterableObjects,
        Option<&RenderViewLightProbes<EnvironmentMapLight>>,
        Option<&RenderViewLightProbes<IrradianceVolume>>,
        Option<&mut ViewClusterBindings>,
    )>,
) {
    let started = Instant::now();
    let render_device = render_device.into_inner();
    let supports_storage_buffers = matches!(
        mesh_pipeline.clustered_forward_buffer_binding_type,
        BufferBindingType::Storage { .. }
    );
    for (
        entity,
        extracted_clusters,
        maybe_environment_maps,
        maybe_irradiance_volumes,
        existing_bindings,
    ) in &mut views
    {
        nvf_stats.views += 1;
        nvf_stats.bits = extracted_clusters.nvf.is_some();
        // NVForever: number each object once, and write the buffers only when the bits or a
        // number are others than those they were written from.
        if let Some(NvfExtractedBits { bits, objects }) = &extracted_clusters.nvf {
            use ExtractedClusterableObjectElement::*;
            nvf_index.clear();
            nvf_index.extend(objects.iter().map(|object| {
                let index = match object {
                    Some(Light(e) | Decal(e)) => global_clusterable_object_meta
                        .entity_to_index
                        .get(e)
                        .map(|&index| index as u32),
                    Some(ReflectionProbe(e)) => maybe_environment_maps
                        .and_then(|maps| maps.main_entity_to_render_light_probe_index.get(e))
                        .copied(),
                    Some(IrradianceVolume(e)) => maybe_irradiance_volumes
                        .and_then(|maps| maps.main_entity_to_render_light_probe_index.get(e))
                        .copied(),
                    _ => None,
                };
                if index.is_none() && !matches!(object, Some(ReflectionProbe(_) | IrradianceVolume(_))) {
                    error!("Clustered light or decal had no assigned index!");
                }
                // As `push_dummy_index`: a probe that is still loading.
                index.unwrap_or(!0)
            }));
            if let Some(mut bindings) = existing_bindings {
                if bindings.nvf_written == Some(bits.version) && bindings.nvf_index == *nvf_index {
                    nvf_stats.kept += 1;
                } else {
                    bindings.nvf_write(bits, &nvf_index);
                    bindings.write_buffers(render_device, &render_queue);
                }
            } else {
                let mut bindings =
                    ViewClusterBindings::new(mesh_pipeline.clustered_forward_buffer_binding_type);
                bindings.nvf_write(bits, &nvf_index);
                bindings.write_buffers(render_device, &render_queue);
                commands.entity(entity).insert(bindings);
            }
            continue;
        }

        // NVForever (#5873): Reuse existing ViewClusterBindings in place to avoid per-frame reallocation.
        let bindings_unchanged = existing_bindings
            .as_ref()
            .is_some_and(|bindings| !bindings.is_changed());
        let mut new_bindings = None;
        let view_clusters_bindings = match existing_bindings {
            Some(bindings) => bindings.into_inner(),
            None => new_bindings.insert(ViewClusterBindings::new(
                mesh_pipeline.clustered_forward_buffer_binding_type,
            )),
        };
        if supports_storage_buffers && history.unchanged(
            entity,
            bindings_unchanged,
            &extracted_clusters.data,
            &global_clusterable_object_meta.entity_to_index,
        ) {
            nvf_stats.kept += 1;
            continue;
        }
        view_clusters_bindings.clear();

        for record in &extracted_clusters.data {
            match record {
                ExtractedClusterableObjectElement::Repeat(copies) => {
                    view_clusters_bindings.repeat_cluster(*copies);
                }
                ExtractedClusterableObjectElement::ClusterHeader(counts) => {
                    let offset = view_clusters_bindings.n_indices();
                    view_clusters_bindings.push_offset_and_counts(offset, counts);
                }

                ExtractedClusterableObjectElement::Light(entity)
                | ExtractedClusterableObjectElement::Decal(entity) => {
                    if let Some(clusterable_object_index) =
                        global_clusterable_object_meta.entity_to_index.get(entity)
                    {
                        if view_clusters_bindings.n_indices() >= ViewClusterBindings::MAX_INDICES
                            && !supports_storage_buffers
                        {
                            warn!(
                                "Clusterable object index lists are full! The clusterable \
                                 objects in the view are present in too many clusters."
                            );
                            break;
                        }
                        view_clusters_bindings.push_index(*clusterable_object_index);
                    } else {
                        // This should never happen. The appropriate systems
                        // should have populated
                        // `global_clusterable_object_meta` by now.
                        error!(
                            "Clustered light or decal {:?} had no assigned index!",
                            entity
                        );
                        // Things that should never happen won't happen in debug mode.
                        debug_assert!(false);
                        view_clusters_bindings.push_dummy_index();
                    }
                }

                ExtractedClusterableObjectElement::ReflectionProbe(main_entity) => {
                    match maybe_environment_maps.and_then(|environment_maps| {
                        environment_maps
                            .main_entity_to_render_light_probe_index
                            .get(main_entity)
                    }) {
                        Some(render_light_probe_index) => {
                            view_clusters_bindings.push_index(*render_light_probe_index as usize);
                        }
                        None => {
                            // This can happen while the reflection probe is loading.
                            trace!(
                                "Clustered reflection probe {:?} had no assigned index",
                                main_entity,
                            );
                            view_clusters_bindings.push_dummy_index();
                        }
                    }
                }

                ExtractedClusterableObjectElement::IrradianceVolume(main_entity) => {
                    match maybe_irradiance_volumes.and_then(|irradiance_volumes| {
                        irradiance_volumes
                            .main_entity_to_render_light_probe_index
                            .get(main_entity)
                    }) {
                        Some(render_light_probe_index) => {
                            view_clusters_bindings.push_index(*render_light_probe_index as usize);
                        }
                        None => {
                            trace!(
                                "Clustered irradiance volume {:?} had no assigned index",
                                main_entity
                            );
                            view_clusters_bindings.push_dummy_index();
                        }
                    }
                }
            }
        }

        view_clusters_bindings.write_buffers(render_device, &render_queue);

        if let Some(view_clusters_bindings) = new_bindings {
            commands.entity(entity).insert(view_clusters_bindings);
        }
    }
    history.finish_frame();
    if nvf_less_cpu_stats() {
        nvf_stats.frame(started);
    }
}

impl ViewClusterBindings {
    pub const MAX_OFFSETS: usize = 16384 / 4;
    const MAX_UNIFORM_ITEMS: usize = Self::MAX_OFFSETS / 4;
    pub const MAX_INDICES: usize = 16384;

    pub fn new(buffer_binding_type: BufferBindingType) -> Self {
        Self {
            n_indices: 0,
            n_offsets: 0,
            buffers: ViewClusterBuffers::new(buffer_binding_type),
            nvf_written: None,
            nvf_index: Vec::new(),
        }
    }

    /// NVForever: fill the lists from cluster bits, `index` being each object's index on the GPU.
    fn nvf_write(&mut self, bits: &NvfClusterBits, index: &[u32]) {
        self.clear();
        let ViewClusterBuffers::Storage {
            clusterable_object_index_lists: lists,
            cluster_offsets_and_counts: headers,
        } = &mut self.buffers
        else {
            unreachable!("clusters in uniform buffers are never bits");
        };
        bits.encode(index, lists.values_mut(), headers.values_mut());
        (self.n_indices, self.n_offsets) = (lists.len(), headers.len());
        self.nvf_index.clear();
        self.nvf_index.extend_from_slice(index);
        self.nvf_written = Some(bits.version);
        NVF_WRITTEN.fetch_add(1, Ordering::Relaxed);
    }

    pub fn clear(&mut self) {
        self.n_indices = 0;
        self.n_offsets = 0;
        self.nvf_written = None;
        match &mut self.buffers {
            ViewClusterBuffers::Uniform {
                clusterable_object_index_lists,
                cluster_offsets_and_counts,
            } => {
                *clusterable_object_index_lists.get_mut().data =
                    [UVec4::ZERO; Self::MAX_UNIFORM_ITEMS];
                *cluster_offsets_and_counts.get_mut().data = [UVec4::ZERO; Self::MAX_UNIFORM_ITEMS];
            }
            ViewClusterBuffers::Storage {
                clusterable_object_index_lists,
                cluster_offsets_and_counts,
                ..
            } => {
                clusterable_object_index_lists.clear();
                cluster_offsets_and_counts.clear();
            }
        }
    }

    /// Append copies of the preceding cluster. The offsets advance by the number
    /// of indices actually emitted, including any placeholders for probes.
    fn repeat_cluster(&mut self, copies: usize) {
        let ViewClusterBuffers::Storage {
            clusterable_object_index_lists: indices,
            cluster_offsets_and_counts: offsets,
        } = &mut self.buffers else {
            unreachable!("Uniform clusters are never grouped");
        };
        let offsets = offsets.values_mut();
        let mut header = *offsets.last().expect("a repeated cluster has a header");
        let start = header[0].x as usize;
        let count = self.n_indices - start;
        if count == 0 {
            offsets.extend(iter::repeat_n(header, copies));
        } else {
            let indices = indices.values_mut();
            if count == 1 {
                indices.extend(iter::repeat_n(indices[start], copies));
            } else {
                indices.reserve(count * copies);
                let end = indices.len() + count * copies;
                // Double from the populated prefix of this run on each copy.
                while indices.len() < end {
                    let n = (indices.len() - start).min(end - indices.len());
                    indices.extend_from_within(start..start + n);
                }
            }
            self.n_indices = indices.len();
            offsets.extend((0..copies).map(|_| {
                header[0].x = header[0].x.wrapping_add(count as u32);
                header
            }));
        }
        self.n_offsets += copies;
    }

    fn push_offset_and_counts(&mut self, offset: usize, counts: &ClusterableObjectCounts) {
        match &mut self.buffers {
            ViewClusterBuffers::Uniform {
                cluster_offsets_and_counts,
                ..
            } => {
                let array_index = self.n_offsets >> 2; // >> 2 is equivalent to / 4
                if array_index >= Self::MAX_UNIFORM_ITEMS {
                    warn!("cluster offset and count out of bounds!");
                    return;
                }
                let component = self.n_offsets & ((1 << 2) - 1);
                let packed =
                    pack_offset_and_counts(offset, counts.point_lights, counts.spot_lights);

                cluster_offsets_and_counts.get_mut().data[array_index][component] = packed;
            }
            ViewClusterBuffers::Storage {
                cluster_offsets_and_counts,
                ..
            } => {
                cluster_offsets_and_counts.push([
                    uvec4(
                        offset as u32,
                        counts.point_lights,
                        counts.spot_lights,
                        counts.rect_lights,
                    ),
                    uvec4(
                        counts.reflection_probes,
                        counts.irradiance_volumes,
                        counts.decals,
                        0,
                    ),
                ]);
            }
        }

        self.n_offsets += 1;
    }

    pub fn n_indices(&self) -> usize {
        self.n_indices
    }

    // An internal helper method that pushes a raw clustered object index to the
    // GPU buffer.
    fn push_raw_index(&mut self, index: u32) {
        match &mut self.buffers {
            ViewClusterBuffers::Uniform {
                clusterable_object_index_lists,
                ..
            } => {
                let array_index = self.n_indices >> 4; // >> 4 is equivalent to / 16
                let component = (self.n_indices >> 2) & ((1 << 2) - 1);
                let sub_index = self.n_indices & ((1 << 2) - 1);

                clusterable_object_index_lists.get_mut().data[array_index][component] |=
                    index << (8 * sub_index);
            }
            ViewClusterBuffers::Storage {
                clusterable_object_index_lists,
                ..
            } => {
                clusterable_object_index_lists.push(index);
            }
        }

        self.n_indices += 1;
    }

    /// Pushes the index of a clustered object to the GPU buffer.
    pub fn push_index(&mut self, index: usize) {
        self.push_raw_index(index as u32);
    }

    /// Pushes a placeholder -1 index to the GPU buffer.
    ///
    /// This is used when processing reflection probes and irradiance volumes
    /// that haven't loaded yet.
    pub fn push_dummy_index(&mut self) {
        self.push_raw_index(!0);
    }

    /// Reserves space in the cluster offsets-and-counts list for `clusters`
    /// clusters.
    pub fn reserve_clusters(&mut self, clusters: usize) {
        match &mut self.buffers {
            ViewClusterBuffers::Uniform { .. } => {
                error!("`reserve_clusters` should only be called in GPU clustering, which requires a storage buffer");
            }
            ViewClusterBuffers::Storage {
                cluster_offsets_and_counts,
                ..
            } => {
                cluster_offsets_and_counts
                    .values_mut()
                    .extend(iter::repeat_n(
                        GpuClusterOffsetAndCounts::default(),
                        clusters,
                    ));
                self.n_offsets += clusters;
            }
        }
    }

    /// Reserves space in the index lists for `elements` indices.
    pub fn reserve_indices(&mut self, elements: usize) {
        match &mut self.buffers {
            ViewClusterBuffers::Uniform { .. } => {
                error!("`reserve_indices` should only be called in GPU clustering, which requires a storage buffer");
            }
            ViewClusterBuffers::Storage {
                clusterable_object_index_lists,
                ..
            } => {
                clusterable_object_index_lists
                    .values_mut()
                    .extend(iter::repeat_n(0, elements));
                self.n_indices += elements;
            }
        }
    }

    pub fn write_buffers(&mut self, render_device: &RenderDevice, render_queue: &RenderQueue) {
        match &mut self.buffers {
            ViewClusterBuffers::Uniform {
                clusterable_object_index_lists,
                cluster_offsets_and_counts,
            } => {
                clusterable_object_index_lists.write_buffer(render_device, render_queue);
                cluster_offsets_and_counts.write_buffer(render_device, render_queue);
            }
            ViewClusterBuffers::Storage {
                clusterable_object_index_lists,
                cluster_offsets_and_counts,
            } => {
                // NVForever (#5873): Grow storage cluster buffers by power-of-two capacity and write in place.
                let index_cap = storage_buffer_capacity(clusterable_object_index_lists.len());
                clusterable_object_index_lists.reserve(index_cap, render_device);
                if !clusterable_object_index_lists.is_empty()
                    && let Some(buffer) = clusterable_object_index_lists.buffer()
                {
                    render_queue.write_buffer(
                        buffer,
                        0,
                        bytemuck::cast_slice(clusterable_object_index_lists.values()),
                    );
                }

                let offset_cap = storage_buffer_capacity(cluster_offsets_and_counts.len());
                cluster_offsets_and_counts.reserve(offset_cap, render_device);
                if !cluster_offsets_and_counts.is_empty()
                    && let Some(buffer) = cluster_offsets_and_counts.buffer()
                {
                    render_queue.write_buffer(
                        buffer,
                        0,
                        bytemuck::cast_slice(cluster_offsets_and_counts.values()),
                    );
                }
            }
        }
    }

    pub fn clusterable_object_index_lists_binding(&self) -> Option<BindingResource<'_>> {
        match &self.buffers {
            ViewClusterBuffers::Uniform {
                clusterable_object_index_lists,
                ..
            } => clusterable_object_index_lists.binding(),
            ViewClusterBuffers::Storage {
                clusterable_object_index_lists,
                ..
            } => clusterable_object_index_lists.binding(),
        }
    }

    pub fn offsets_and_counts_binding(&self) -> Option<BindingResource<'_>> {
        match &self.buffers {
            ViewClusterBuffers::Uniform {
                cluster_offsets_and_counts,
                ..
            } => cluster_offsets_and_counts.binding(),
            ViewClusterBuffers::Storage {
                cluster_offsets_and_counts,
                ..
            } => cluster_offsets_and_counts.binding(),
        }
    }

    pub fn min_size_clusterable_object_index_lists(
        buffer_binding_type: BufferBindingType,
    ) -> NonZero<u64> {
        match buffer_binding_type {
            BufferBindingType::Storage { .. } => GpuClusterableObjectIndexListsStorage::min_size(),
            BufferBindingType::Uniform => GpuClusterableObjectIndexListsUniform::min_size(),
        }
    }

    pub fn min_size_cluster_offsets_and_counts(
        buffer_binding_type: BufferBindingType,
    ) -> NonZero<u64> {
        match buffer_binding_type {
            BufferBindingType::Storage { .. } => GpuClusterOffsetsAndCountsStorage::min_size(),
            BufferBindingType::Uniform => GpuClusterOffsetsAndCountsUniform::min_size(),
        }
    }
}

impl ViewClusterBuffers {
    fn new(buffer_binding_type: BufferBindingType) -> Self {
        match buffer_binding_type {
            BufferBindingType::Storage { .. } => Self::storage(),
            BufferBindingType::Uniform => Self::uniform(),
        }
    }

    fn uniform() -> Self {
        ViewClusterBuffers::Uniform {
            clusterable_object_index_lists: UniformBuffer::default(),
            cluster_offsets_and_counts: UniformBuffer::default(),
        }
    }

    fn storage() -> Self {
        ViewClusterBuffers::Storage {
            clusterable_object_index_lists: RawBufferVec::new(BufferUsages::STORAGE),
            cluster_offsets_and_counts: RawBufferVec::new(BufferUsages::STORAGE),
        }
    }
}

// NVForever (#5873): Power-of-two capacity rounding for cluster storage buffers.
#[inline]
fn storage_buffer_capacity(len: usize) -> usize {
    let min_len = len.max(1);
    min_len.checked_next_power_of_two().unwrap_or(min_len)
}

// Compresses the offset and counts of point and spot lights so that they fit in
// a UBO.
//
// This function is only used if storage buffers are unavailable on this
// platform: typically, on WebGL 2.
//
// NOTE: With uniform buffer max binding size as 16384 bytes
// that means we can fit 204 clusterable objects in one uniform
// buffer, which means the count can be at most 204 so it
// needs 9 bits.
// The array of indices can also use u8 and that means the
// offset in to the array of indices needs to be able to address
// 16384 values. log2(16384) = 14 bits.
// We use 32 bits to store the offset and counts so
// we pack the offset into the upper 14 bits of a u32,
// the point light count into bits 9-17, and the spot light count into bits 0-8.
//  [ 31     ..     18 | 17      ..      9 | 8       ..     0 ]
//  [      offset      | point light count | spot light count ]
//
// NOTE: This assumes CPU and GPU endianness are the same which is true
// for all common and tested x86/ARM CPUs and AMD/NVIDIA/Intel/Apple/etc GPUs
//
// NOTE: On platforms that use this function, we don't cluster light probes, so
// the number of light probes is irrelevant.
fn pack_offset_and_counts(offset: usize, point_count: u32, spot_count: u32) -> u32 {
    ((offset as u32 & CLUSTER_OFFSET_MASK) << (CLUSTER_COUNT_SIZE * 2))
        | ((point_count & CLUSTER_COUNT_MASK) << CLUSTER_COUNT_SIZE)
        | (spot_count & CLUSTER_COUNT_MASK)
}

#[derive(ShaderType)]
struct GpuClusterableObjectIndexListsUniform {
    data: Box<[UVec4; ViewClusterBindings::MAX_UNIFORM_ITEMS]>,
}

// NOTE: Assert at compile time that GpuClusterableObjectIndexListsUniform
// fits within the maximum uniform buffer binding size
const _: () = assert!(GpuClusterableObjectIndexListsUniform::SHADER_SIZE.get() <= 16384);

impl Default for GpuClusterableObjectIndexListsUniform {
    fn default() -> Self {
        Self {
            data: Box::new([UVec4::ZERO; ViewClusterBindings::MAX_UNIFORM_ITEMS]),
        }
    }
}

impl Default for GpuClusterOffsetsAndCountsUniform {
    fn default() -> Self {
        Self {
            data: Box::new([UVec4::ZERO; ViewClusterBindings::MAX_UNIFORM_ITEMS]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_clusters_advance_offsets_and_preserve_missing_probes() {
        let mut bindings = ViewClusterBindings::new(BufferBindingType::Storage { read_only: true });
        let point = ClusterableObjectCounts { point_lights: 1, ..Default::default() };
        bindings.push_offset_and_counts(0, &point);
        bindings.push_index(9);
        bindings.repeat_cluster(2);
        bindings.push_offset_and_counts(3, &ClusterableObjectCounts::default());
        bindings.repeat_cluster(3);
        let pair = ClusterableObjectCounts { reflection_probes: 2, ..Default::default() };
        bindings.push_offset_and_counts(3, &pair);
        bindings.push_dummy_index();
        bindings.push_index(5);
        bindings.repeat_cluster(3);
        assert_eq!((bindings.n_offsets, bindings.n_indices()), (11, 11));
        let ViewClusterBuffers::Storage { clusterable_object_index_lists, cluster_offsets_and_counts } = &bindings.buffers else {
            unreachable!();
        };
        assert_eq!(clusterable_object_index_lists.values(), &[9, 9, 9, !0, 5, !0, 5, !0, 5, !0, 5]);
        let headers = cluster_offsets_and_counts.values();
        let offsets: Vec<_> = headers.iter().map(|entry| entry[0].x).collect();
        assert_eq!(offsets, [0, 1, 2, 3, 3, 3, 3, 3, 5, 7, 9]);
        assert_eq!(headers[2][0].y, 1);
        assert_eq!(headers[6][0].y, 0);
        assert_eq!(headers[10][1].x, 2);
    }

    #[test]
    fn compact_grid_tracks_all_live_indices_and_counts() {
        use ExtractedClusterableObjectElement::{ClusterHeader, Light, ReflectionProbe, Repeat};
        let mut history = CpuClusterHistory::default();
        let light = Entity::PLACEHOLDER;
        let object = MainEntity::from(light);
        let mut indices = EntityHashMap::default();
        indices.insert(light, 41);
        let point = ClusterableObjectCounts { point_lights: 1, ..Default::default() };
        let rows = [ClusterHeader(point), Light(light), Repeat(6)];
        let step = |cache: &mut CpuClusterHistory, valid, rows: &[_], indices: &_| {
            let previous = cache.unchanged(light, valid, rows, indices);
            cache.finish_frame();
            previous
        };
        assert!(!step(&mut history, true, &rows, &indices));
        assert!(step(&mut history, true, &rows, &indices));
        indices.insert(light, 42);
        assert!(!step(&mut history, true, &rows, &indices));
        assert!(step(&mut history, true, &rows, &indices));
        assert!(!step(&mut history, false, &rows, &indices));
        assert!(step(&mut history, true, &rows, &indices));
        let shifted = [ClusterHeader(point), Light(light), Repeat(7)];
        assert!(!step(&mut history, true, &shifted, &indices));
        let empty = [ClusterHeader(ClusterableObjectCounts::default()), Repeat(7)];
        assert!(!step(&mut history, true, &empty, &indices));
        assert!(step(&mut history, true, &empty, &indices));
        history.finish_frame();
        assert!(!step(&mut history, true, &empty, &indices));
        let probe = [ReflectionProbe(object)];
        assert!(!step(&mut history, true, &probe, &indices));
        assert!(!step(&mut history, true, &probe, &indices));
        assert!(!step(&mut history, true, &rows, &indices));
        indices.clear();
        assert!(!step(&mut history, true, &rows, &indices));
        assert!(!step(&mut history, true, &rows, &indices));
    }

    #[test]
    fn storage_cluster_capacity_is_nonzero_power_of_two() {
        assert_eq!(storage_buffer_capacity(0), 1);
        assert_eq!(storage_buffer_capacity(1), 1);
        assert_eq!(storage_buffer_capacity(2), 2);
        assert_eq!(storage_buffer_capacity(3), 4);
        assert_eq!(storage_buffer_capacity(4), 4);
        assert_eq!(storage_buffer_capacity(5), 8);
        assert_eq!(storage_buffer_capacity(1025), 2048);

        let mut bindings = ViewClusterBindings::new(BufferBindingType::Storage { read_only: true });
        bindings.push_index(7);
        bindings.push_dummy_index();
        bindings.push_offset_and_counts(0, &ClusterableObjectCounts::default());
        assert_eq!(bindings.n_indices(), 2);
        assert_eq!(bindings.n_offsets, 1);
        bindings.clear();
        assert_eq!(bindings.n_indices(), 0);
        assert_eq!(bindings.n_offsets, 0);
        bindings.reserve_clusters(4);
        bindings.reserve_indices(8);
        assert_eq!(bindings.n_offsets, 4);
        assert_eq!(bindings.n_indices(), 8);
    }
}
