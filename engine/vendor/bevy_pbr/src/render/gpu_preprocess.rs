//! GPU mesh preprocessing.
//!
//! This is an optional pass that uses a compute shader to reduce the amount of
//! data that has to be transferred from the CPU to the GPU. When enabled,
//! instead of transferring [`MeshUniform`]s to the GPU, we transfer the smaller
//! [`MeshInputUniform`]s instead and use the GPU to calculate the remaining
//! derived fields in [`MeshUniform`].

use core::num::{NonZero, NonZeroU64};

use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, Handle};
use bevy_core_pipeline::{
    deferred::node::late_deferred_prepass,
    mip_generation::experimental::depth::{early_downsample_depth, ViewDepthPyramid},
    prepass::{
        node::{early_prepass, late_prepass},
        nvf_late_draws::NvfLateDraws,
        DeferredPrepass, DepthPrepass, MotionVectorPrepass, NormalPrepass, PreviousViewData,
        PreviousViewUniformOffset, PreviousViewUniforms,
    },
    schedule::{Core3d, Core3dSystems},
};
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{
    component::Component,
    entity::Entity,
    prelude::resource_exists,
    query::{Has, Or, With, Without},
    resource::Resource,
    schedule::{common_conditions::any_match_filter, IntoScheduleConfigs as _},
    system::{Commands, Local, Query, Res, ResMut},
    world::{FromWorld, World},
};
use bevy_log::warn_once;
use bevy_math::Vec4;
use bevy_platform::collections::HashMap;
use bevy_render::{
    batching::gpu_preprocessing::{
        clear_scene_unpacking_buffers, BatchedInstanceBuffers, BuildIndirectParametersMetadata,
        GpuBinMetadata, GpuOcclusionCullingWorkItemBuffers, GpuPreprocessingMode,
        GpuPreprocessingSupport, GpuSceneUnpackingJob, IndirectBatchSet, IndirectParametersBuffers,
        IndirectParametersBuildJob, IndirectParametersBuildJobs, IndirectParametersIndexed,
        IndirectParametersMetadata, IndirectParametersNonIndexed,
        LatePreprocessWorkItemIndirectParameters, nvf_cull_stats, nvf_hidden_feedback, PreprocessWorkItem, PreprocessWorkItemBuffers,
        nvf_packed_bins, SceneUnpackingBuffers, SceneUnpackingBuffersKey, SceneUnpackingClassBuffers,
        UntypedPhaseBatchedInstanceBuffers,
        UntypedPhaseIndirectParametersBuffers,
    },
    diagnostic::RecordDiagnostics as _,
    occlusion_culling::OcclusionCulling,
    render_phase::GpuRenderBinnedMeshInstance,
    render_resource::{
        binding_types::{storage_buffer, storage_buffer_read_only, texture_2d, uniform_buffer},
        BindGroup, BindGroupEntries, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
        BindGroupLayoutEntries, BindGroupLayoutId, BindingResource, Buffer, BufferBinding,
        BufferId, BufferVec, CachedComputePipelineId, ComputePass,
        ComputePassDescriptor, ComputePipelineDescriptor, DynamicBindGroupLayoutEntries, PartialBufferVec, PipelineCache,
        RawBufferVec, ShaderStages, ShaderType, SparseBufferUpdateBindGroups,
        SparseBufferUpdateJobs, SparseBufferUpdatePipelines, SpecializedComputePipeline,
        SpecializedComputePipelines, TextureSampleType, TextureViewId, UninitBufferVec,
    },
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    settings::WgpuFeatures,
    view::{
        ExtractedView, NoIndirectDrawing, RenderVisibilityRanges, RetainedViewEntity, ViewUniform,
        ViewUniformOffset, ViewUniforms,
    },
    GpuResourceAppExt, Render, RenderApp, RenderSystems,
};
use bevy_shader::Shader;
use bevy_utils::{default, TypeIdHashMap};
use bitflags::bitflags;
use smallvec::{smallvec, SmallVec};
use tracing::warn;

use crate::{
    LightEntity, MeshCullingData, MeshCullingDataBuffer, MeshInputUniform, MeshUniform,
    PreviousMeshInputUniform,
};

use super::{ShadowView, ViewLightEntities};

/// The GPU workgroup size.
const WORKGROUP_SIZE: usize = 64;

/// A plugin that builds mesh uniforms on GPU.
///
/// This will only be added if the platform supports compute shaders (e.g. not
/// on WebGL 2).
pub struct GpuMeshPreprocessPlugin {
    /// Whether we're building [`MeshUniform`]s on GPU.
    ///
    /// This requires compute shader support and so will be forcibly disabled if
    /// the platform doesn't support those.
    pub use_gpu_instance_buffer_builder: bool,
}

/// The compute shader pipelines for the GPU mesh preprocessing and indirect
/// parameter building passes.
#[derive(Resource)]
pub struct PreprocessPipelines {
    /// The pipeline used for CPU culling. This pipeline doesn't populate
    /// indirect parameter metadata.
    pub direct_preprocess: PreprocessPipeline,
    /// The pipeline used for mesh preprocessing when GPU frustum culling is in
    /// use, but occlusion culling isn't.
    ///
    /// This pipeline populates indirect parameter metadata.
    pub gpu_frustum_culling_preprocess: PreprocessPipeline,
    /// The pipeline used for the first phase of occlusion culling.
    ///
    /// This pipeline culls, transforms meshes, and populates indirect parameter
    /// metadata.
    pub early_gpu_occlusion_culling_preprocess: PreprocessPipeline,
    /// The pipeline used for the second phase of occlusion culling.
    ///
    /// This pipeline culls, transforms meshes, and populates indirect parameter
    /// metadata.
    pub late_gpu_occlusion_culling_preprocess: PreprocessPipeline,
    /// The pipeline that builds indirect draw parameters for indexed meshes,
    /// when frustum culling is enabled but occlusion culling *isn't* enabled.
    pub gpu_frustum_culling_build_indexed_indirect_params: BuildIndirectParametersPipeline,
    /// The pipeline that builds indirect draw parameters for non-indexed
    /// meshes, when frustum culling is enabled but occlusion culling *isn't*
    /// enabled.
    pub gpu_frustum_culling_build_non_indexed_indirect_params: BuildIndirectParametersPipeline,
    /// Compute shader pipelines for the early prepass phase that draws meshes
    /// visible in the previous frame.
    pub early_phase: PreprocessPhasePipelines,
    /// Compute shader pipelines for the late prepass phase that draws meshes
    /// that weren't visible in the previous frame, but became visible this
    /// frame.
    pub late_phase: PreprocessPhasePipelines,
    /// Compute shader pipelines for the main color phase.
    pub main_phase: PreprocessPhasePipelines,
    /// Compute shader pipelines for the bin unpacking step.
    pub bin_unpacking: BinUnpackingPipeline,
    /// Compute shader pipelines for the uniform allocation step.
    pub uniform_allocation: UniformAllocationPipelines,
}

/// Compute shader pipelines for a specific phase: early, late, or main.
///
/// The distinction between these phases is relevant for occlusion culling.
#[derive(Clone)]
pub struct PreprocessPhasePipelines {
    /// The pipeline that resets the indirect draw counts used in
    /// `multi_draw_indirect_count` to 0 in preparation for a new pass.
    pub reset_indirect_batch_sets: ResetIndirectBatchSetsPipeline,
    /// The pipeline used for indexed indirect parameter building.
    ///
    /// This pipeline converts indirect parameter metadata into indexed indirect
    /// parameters.
    pub gpu_occlusion_culling_build_indexed_indirect_params: BuildIndirectParametersPipeline,
    /// The pipeline used for non-indexed indirect parameter building.
    ///
    /// This pipeline converts indirect parameter metadata into non-indexed
    /// indirect parameters.
    pub gpu_occlusion_culling_build_non_indexed_indirect_params: BuildIndirectParametersPipeline,
}

/// The pipeline for the GPU mesh preprocessing shader.
pub struct PreprocessPipeline {
    /// The bind group layout for the compute shader.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader asset handle.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the compute shader.
    ///
    /// This gets filled in `prepare_preprocess_pipelines`.
    pub pipeline_id: Option<CachedComputePipelineId>,
}

/// The pipeline for the batch set count reset shader.
///
/// This shader resets the indirect batch set count to 0 for each view. It runs
/// in between every phase (early, late, and main).
#[derive(Clone)]
pub struct ResetIndirectBatchSetsPipeline {
    /// The bind group layout for the compute shader.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader asset handle.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the compute shader.
    ///
    /// This gets filled in `prepare_preprocess_pipelines`.
    pub pipeline_id: Option<CachedComputePipelineId>,
}

/// The pipeline for the indirect parameter building shader.
#[derive(Clone)]
pub struct BuildIndirectParametersPipeline {
    /// The bind group layout for the compute shader.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader asset handle.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the compute shader.
    ///
    /// This gets filled in `prepare_preprocess_pipelines`.
    pub pipeline_id: Option<CachedComputePipelineId>,
}

/// The pipeline for the `unpack_bins` compute shader.
#[derive(Clone)]
pub struct BinUnpackingPipeline {
    /// The layout of the single bind group for that shader.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader asset handle.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the compute shader.
    ///
    /// This gets filled in in the [`prepare_preprocess_pipelines`] system.
    pub pipeline_id: Option<CachedComputePipelineId>,
}

/// Pipelines for the `allocate_uniforms` compute shader.
///
/// This shader has three steps, so we have three pipelines.
///
/// Although the `Handle<Shader>` is the same among these three pipelines, they
/// have to be separate so that the `SpecializedComputePipeline` implementation
/// on each sub-pipeline can access it.
#[derive(Clone)]
pub struct UniformAllocationPipelines {
    /// The pipeline for step 1: local scan.
    pub local_scan: UniformAllocationLocalScanPipeline,
    /// The pipeline for step 2: global scan.
    pub global_scan: UniformAllocationGlobalScanPipeline,
    /// The pipeline for step 3: fan.
    pub fan: UniformAllocationFanPipeline,
}

/// The pipeline for the first step of the `allocate_uniforms` shader.
#[derive(Clone)]
pub struct UniformAllocationLocalScanPipeline {
    /// The bind group layout, shared among all the uniform allocation
    /// pipelines.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader, also shared among all uniform allocation pipelines.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the first step of the `allocate_uniforms` shader.
    pub pipeline_id_local_scan: Option<CachedComputePipelineId>,
}

/// The pipeline for the second step of the `allocate_uniforms` shader.
///
/// This step is skipped if the number of bins in the batch set is 256 or fewer.
#[derive(Clone)]
pub struct UniformAllocationGlobalScanPipeline {
    /// The bind group layout, shared among all the uniform allocation
    /// pipelines.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader, also shared among all uniform allocation pipelines.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the second step of the `allocate_uniforms` shader.
    pub pipeline_id_global_scan: Option<CachedComputePipelineId>,
}

/// The pipeline for the third step of the `allocate_uniforms` shader.
///
/// This step is skipped if the number of bins in the batch set is 256 or fewer.
#[derive(Clone)]
pub struct UniformAllocationFanPipeline {
    /// The bind group layout, shared among all the uniform allocation
    /// pipelines.
    pub bind_group_layout: BindGroupLayoutDescriptor,
    /// The shader, also shared among all uniform allocation pipelines.
    pub shader: Handle<Shader>,
    /// The pipeline ID for the third step of the `allocate_uniforms` shader.
    pub pipeline_id_fan: Option<CachedComputePipelineId>,
}

bitflags! {
    /// Specifies variants of the mesh preprocessing shader.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub struct PreprocessPipelineKey: u8 {
        /// Whether GPU frustum culling is in use.
        ///
        /// This `#define`'s `FRUSTUM_CULLING` in the shader.
        const FRUSTUM_CULLING = 1;
        /// Whether GPU two-phase occlusion culling is in use.
        ///
        /// This `#define`'s `OCCLUSION_CULLING` in the shader.
        const OCCLUSION_CULLING = 2;
        /// Whether this is the early phase of GPU two-phase occlusion culling.
        ///
        /// This `#define`'s `EARLY_PHASE` in the shader.
        const EARLY_PHASE = 4;
    }

    /// Specifies variants of the indirect parameter building shader.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub struct BuildIndirectParametersPipelineKey: u8 {
        /// Whether the indirect parameter building shader is processing indexed
        /// meshes (those that have index buffers).
        ///
        /// This defines `INDEXED` in the shader.
        const INDEXED = 1;
        /// Whether the GPU and driver supports `multi_draw_indirect_count`.
        ///
        /// This defines `MULTI_DRAW_INDIRECT_COUNT_SUPPORTED` in the shader.
        const MULTI_DRAW_INDIRECT_COUNT_SUPPORTED = 2;
        /// Whether GPU two-phase occlusion culling is in use.
        ///
        /// This `#define`'s `OCCLUSION_CULLING` in the shader.
        const OCCLUSION_CULLING = 4;
        /// Whether this is the early phase of GPU two-phase occlusion culling.
        ///
        /// This `#define`'s `EARLY_PHASE` in the shader.
        const EARLY_PHASE = 8;
        /// Whether this is the late phase of GPU two-phase occlusion culling.
        ///
        /// This `#define`'s `LATE_PHASE` in the shader.
        const LATE_PHASE = 16;
        /// Whether this is the phase that runs after the early and late phases,
        /// and right before the main drawing logic, when GPU two-phase
        /// occlusion culling is in use.
        ///
        /// This `#define`'s `MAIN_PHASE` in the shader.
        const MAIN_PHASE = 32;
    }
}

/// The compute shader bind group for the mesh preprocessing pass for each
/// render phase.
///
/// This goes on the view. It maps the [`core::any::TypeId`] of a render phase
/// (e.g.  [`bevy_core_pipeline::core_3d::Opaque3d`]) to the
/// [`PhasePreprocessBindGroups`] for that phase.
#[derive(Component, Clone, Deref, DerefMut)]
pub struct PreprocessBindGroups(pub TypeIdHashMap<PhasePreprocessBindGroups>);

/// The compute shader bind group for the mesh preprocessing step for a single
/// render phase on a single view.
#[derive(Clone)]
pub enum PhasePreprocessBindGroups {
    /// The bind group used for the single invocation of the compute shader when
    /// indirect drawing is *not* being used.
    ///
    /// Because direct drawing doesn't require splitting the meshes into indexed
    /// and non-indexed meshes, there's only one bind group in this case.
    Direct(BindGroup),

    /// The bind groups used for the compute shader when indirect drawing is
    /// being used, but occlusion culling isn't being used.
    ///
    /// Because indirect drawing requires splitting the meshes into indexed and
    /// non-indexed meshes, there are two bind groups here.
    IndirectFrustumCulling {
        /// The bind group for indexed meshes.
        indexed: Option<BindGroup>,
        /// The bind group for non-indexed meshes.
        non_indexed: Option<BindGroup>,
    },

    /// The bind groups used for the compute shader when indirect drawing is
    /// being used, but occlusion culling isn't being used.
    ///
    /// Because indirect drawing requires splitting the meshes into indexed and
    /// non-indexed meshes, and because occlusion culling requires splitting
    /// this phase into early and late versions, there are four bind groups
    /// here.
    IndirectOcclusionCulling {
        /// The bind group for indexed meshes during the early mesh
        /// preprocessing phase.
        early_indexed: Option<BindGroup>,
        /// The bind group for non-indexed meshes during the early mesh
        /// preprocessing phase.
        early_non_indexed: Option<BindGroup>,
        /// The bind group for indexed meshes during the late mesh preprocessing
        /// phase.
        late_indexed: Option<BindGroup>,
        /// The bind group for non-indexed meshes during the late mesh
        /// preprocessing phase.
        late_non_indexed: Option<BindGroup>,
    },
}

/// The bind groups for the compute shaders that reset indirect draw counts and
/// build indirect parameters.
///
/// There's one set of bind group for each phase. Phases are keyed off their
/// [`core::any::TypeId`].
#[derive(Resource, Default, Deref, DerefMut)]
pub struct BuildIndirectParametersBindGroups(
    pub TypeIdHashMap<PhaseBuildIndirectParametersBindGroups>,
);

impl BuildIndirectParametersBindGroups {
    /// Creates a new, empty [`BuildIndirectParametersBindGroups`] table.
    pub fn new() -> BuildIndirectParametersBindGroups {
        Self::default()
    }
}

/// The per-phase set of bind groups for the compute shaders that reset indirect
/// draw counts and build indirect parameters.
pub struct PhaseBuildIndirectParametersBindGroups {
    /// The bind group for the `reset_indirect_batch_sets.wesl` shader, for
    /// indexed meshes.
    reset_indexed_indirect_batch_sets: Option<BindGroup>,
    /// The bind group for the `reset_indirect_batch_sets.wesl` shader, for
    /// non-indexed meshes.
    reset_non_indexed_indirect_batch_sets: Option<BindGroup>,
    /// The bind group for the `build_indirect_params.wesl` shader, for indexed
    /// meshes.
    build_indexed_indirect: Option<BindGroup>,
    /// The bind group for the `build_indirect_params.wesl` shader, for
    /// non-indexed meshes.
    build_non_indexed_indirect: Option<BindGroup>,
}

/// A resource, part of the render world, that stores all the bind groups for
/// the bin unpacking shader.
///
/// There will be one such bind group for each combination of view, phase, and
/// mesh indexed-ness.
#[derive(Clone, Resource, Default, Deref, DerefMut)]
pub struct BinUnpackingBindGroups(
    pub HashMap<SceneUnpackingBuffersKey, ViewPhaseBinUnpackingBindGroups>,
);

/// The bind groups for the `unpack_bins` shader for a single (view, phase)
/// combination.
#[derive(Clone, Default)]
pub struct ViewPhaseBinUnpackingBindGroups {
    /// The bind group for the indexed meshes (NVForever merged scene
    /// unpacking: one for all batch sets, or none).
    indexed: Vec<ViewPhaseBinUnpackingBindGroup>,
    /// The bind group for the non-indexed meshes (one for all batch sets, or
    /// none).
    non_indexed: Vec<ViewPhaseBinUnpackingBindGroup>,
    /// The cached bind groups for the indexed meshes, keyed by bound buffers.
    indexed_cache: SceneUnpackingBindGroupCache<7>,
    /// The cached bind groups for the non-indexed meshes, keyed by bound buffers.
    non_indexed_cache: SceneUnpackingBindGroupCache<7>,
}

/// The bind group for the `unpack_bins` shader for a single combination of
/// view, phase, and mesh indexed-ness.
#[derive(Clone)]
pub struct ViewPhaseBinUnpackingBindGroup {
    /// The actual shader bind group.
    pub bind_group: BindGroup,
    /// The number of workgroups to dispatch, for all the batch sets.
    pub workgroup_count: u32,
}

/// A resource, part of the render world, that stores all the bind groups for
/// the uniform allocation shader.
///
/// There will be one such bind group for each combination of view, phase, and
/// mesh indexed-ness.
#[derive(Clone, Resource, Default, Deref, DerefMut)]
pub struct UniformAllocationBindGroups(
    pub HashMap<SceneUnpackingBuffersKey, ViewPhaseUniformAllocationBindGroups>,
);

/// The bind groups for the `allocate_uniforms` shader for a single (view,
/// phase) combination.
#[derive(Clone, Default)]
pub struct ViewPhaseUniformAllocationBindGroups {
    /// The bind group for the indexed meshes (NVForever merged scene
    /// unpacking: one for all batch sets, or none).
    indexed: Vec<ViewPhaseUniformAllocationBindGroup>,
    /// The bind group for the non-indexed meshes (one for all batch sets, or
    /// none).
    non_indexed: Vec<ViewPhaseUniformAllocationBindGroup>,
    /// The cached bind groups for the indexed meshes, keyed by bound buffers.
    indexed_cache: SceneUnpackingBindGroupCache<5>,
    /// The cached bind groups for the non-indexed meshes, keyed by bound buffers.
    non_indexed_cache: SceneUnpackingBindGroupCache<5>,
}

/// The bind group for the `allocate_uniforms` shader for a single combination
/// of view, phase, and mesh indexed-ness.
#[derive(Clone)]
pub struct ViewPhaseUniformAllocationBindGroup {
    /// The actual shader bind group.
    pub bind_group: BindGroup,
    /// The number of workgroups each step dispatches, for all the batch sets.
    pub workgroup_count: u32,
    /// Whether some batch set has more than one 256-bin chunk, so that the
    /// global scan and fan steps run.
    pub multi_chunk: bool,
}

/// Bind groups are keyed by every bound buffer. Dispatch counts are
/// deliberately not cached: they can change without reallocating a buffer.
#[derive(Clone)]
struct SceneUnpackingBindGroupCache<const N: usize> {
    entries: HashMap<[BufferId; N], (BindGroup, u8)>,
}

impl<const N: usize> Default for SceneUnpackingBindGroupCache<N> {
    fn default() -> Self {
        Self {
            entries: HashMap::default(),
        }
    }
}

impl<const N: usize> SceneUnpackingBindGroupCache<N> {
    fn begin_frame(&mut self) {
        for (_, age) in self.entries.values_mut() {
            *age = age.saturating_add(1);
        }
    }

    fn get_or_create(
        &mut self,
        buffers: [BufferId; N],
        create: impl FnOnce() -> BindGroup,
    ) -> BindGroup {
        let (bind_group, age) = self.entries.entry(buffers).or_insert_with(|| (create(), 0));
        *age = 0;
        bind_group.clone()
    }

    fn finish_frame(&mut self) {
        // Phase instance and indirect parameter buffers alternate between two
        // allocations. Keep the other frame's bind groups for their next use.
        // The enclosing maps still remove inactive views and phases immediately.
        self.entries.retain(|_, (_, age)| *age < 2);
    }
}

#[cfg(test)]
mod scene_unpacking_cache_tests {
    use super::*;
    use bevy_platform::future::block_on;

    fn device() -> RenderDevice {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            flags: default(),
            memory_budget_thresholds: default(),
            display: None,
            backend_options: wgpu::BackendOptions {
                noop: wgpu::NoopBackendOptions {
                    enable: true,
                    ..default()
                },
                ..default()
            },
        });
        let adapter = block_on(instance.request_adapter(&default())).unwrap();
        let (device, _) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..default()
        }))
        .unwrap();
        RenderDevice::from(device)
    }

    fn exercise_cache<const N: usize>() {
        let device = device();
        let layout = device.create_bind_group_layout("cache test", &[]);
        let create = || device.create_bind_group("cache test", &layout, &[]);
        let mut cache = SceneUnpackingBindGroupCache::<N>::default();
        let first = core::array::from_fn(|_| BufferId::new());
        let second = core::array::from_fn(|_| BufferId::new());
        let a = cache.get_or_create(first, create);
        let b = cache.get_or_create(second, create);

        // Reordering jobs must preserve their bind groups, independent of metadata offsets.
        cache.begin_frame();
        assert_eq!(
            cache.get_or_create(second, || panic!("recreated unchanged group")),
            b
        );
        assert_eq!(
            cache.get_or_create(first, || panic!("recreated unchanged group")),
            a
        );
        cache.finish_frame();
        assert_eq!(cache.entries.len(), 2);

        for key in [first, second, first, second] {
            cache.begin_frame();
            cache.get_or_create(key, || panic!("recreated alternating group"));
            cache.finish_frame();
            assert_eq!(cache.entries.len(), 2);
        }

        // Reallocation of any bound buffer must invalidate the group.
        for binding in 0..N {
            let mut changed = first;
            changed[binding] = BufferId::new();
            assert_ne!(cache.get_or_create(changed, create), a);
        }

        // Allow one frame of inactivity for alternating phase buffers.
        cache.begin_frame();
        assert_eq!(
            cache.get_or_create(second, || panic!("recreated retained group")),
            b
        );
        cache.finish_frame();
        cache.begin_frame();
        cache.get_or_create(second, || panic!("recreated alternating group"));
        cache.finish_frame();
        assert_eq!(cache.entries.len(), 1);
        assert!(!cache.entries.contains_key(&first));
        cache.begin_frame();
        cache.finish_frame();
        cache.begin_frame();
        cache.finish_frame();
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn bin_unpacking_cache_reuses_invalidates_and_evicts() {
        exercise_cache::<7>();
    }

    #[test]
    fn uniform_allocation_cache_reuses_invalidates_and_evicts() {
        exercise_cache::<5>();
    }

    #[test]
    fn preprocess_cache_tracks_layout_resources_and_buffer_ranges() {
        let device = device();
        let mut cache = PreprocessBindGroupCache::default();
        let layout_entries = BindGroupLayoutEntries::single(
            ShaderStages::COMPUTE,
            storage_buffer_read_only::<u32>(false),
        );
        let layout = device.create_bind_group_layout("buffer cache test", &layout_entries);
        let other_layout = device.create_bind_group_layout("other layout", &layout_entries);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 1024,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let other_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 1024,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let get = |cache: &mut PreprocessBindGroupCache,
                   layout: &BindGroupLayout,
                   buffer: &Buffer,
                   offset,
                   size| {
            cache.get_or_create(
                &device,
                "buffer cache test",
                layout,
                &[PreprocessResourceId::Buffer(buffer.id())],
                &BindGroupEntries::single(BufferBinding {
                    buffer,
                    offset,
                    size,
                }),
            )
        };
        let first = get(&mut cache, &layout, &buffer, 0, NonZeroU64::new(16));
        let second = get(&mut cache, &layout, &other_buffer, 0, NonZeroU64::new(16));
        assert_eq!(
            first,
            get(&mut cache, &layout, &buffer.clone(), 0, NonZeroU64::new(16))
        );
        assert_ne!(
            first,
            get(&mut cache, &layout, &other_buffer, 0, NonZeroU64::new(16))
        );
        assert_ne!(
            first,
            get(&mut cache, &layout, &buffer, 256, NonZeroU64::new(16))
        );
        assert_ne!(
            first,
            get(&mut cache, &layout, &buffer, 0, NonZeroU64::new(32))
        );
        assert_ne!(first, get(&mut cache, &layout, &buffer, 0, None));
        assert_ne!(
            first,
            get(&mut cache, &other_layout, &buffer, 0, NonZeroU64::new(16))
        );

        // Simulate alternating phase allocations. Both entries must remain reusable.
        for (buffer, expected) in [
            (&buffer, &first),
            (&other_buffer, &second),
            (&buffer, &first),
            (&other_buffer, &second),
        ] {
            cache.begin_frame();
            let group = get(&mut cache, &layout, buffer, 0, NonZeroU64::new(16));
            assert_eq!(&group, expected);
            cache.finish_frame();
        }
        assert_eq!(cache.entries.len(), 2);
        cache.begin_frame();
        cache.finish_frame();
        assert_eq!(cache.entries.len(), 1);
        cache.begin_frame();
        cache.finish_frame();
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn preprocess_cache_tracks_texture_view_identity() {
        let device = device();
        let mut cache = PreprocessBindGroupCache::default();
        let layout = device.create_bind_group_layout(
            "texture cache test",
            &BindGroupLayoutEntries::single(
                ShaderStages::COMPUTE,
                texture_2d(TextureSampleType::Float { filterable: false }),
            ),
        );
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&default());
        let other_view = texture.create_view(&default());
        let get = |cache: &mut PreprocessBindGroupCache,
                   view: &bevy_render::render_resource::TextureView| {
            cache.get_or_create(
                &device,
                "texture cache test",
                &layout,
                &[PreprocessResourceId::TextureView(view.id())],
                &BindGroupEntries::single(view),
            )
        };
        let first = get(&mut cache, &view);
        assert_eq!(first, get(&mut cache, &view.clone()));
        assert_ne!(first, get(&mut cache, &other_view));
    }

    #[test]
    fn merged_scene_unpacking_bindings_have_no_dynamic_offsets() {
        // NVForever merged scene unpacking: one bind group per (view, phase,
        // mesh indexed-ness), dispatched once, so no binding is offset per batch
        // set any more.
        for entry in bin_unpacking_bind_group_layout_entries()
            .iter()
            .chain(uniform_allocation_bind_group_layout_entries().iter())
        {
            assert!(matches!(
                entry.ty,
                bevy_render::render_resource::BindingType::Buffer {
                    has_dynamic_offset: false,
                    ..
                }
            ));
        }
        assert_eq!(size_of::<GpuSceneUnpackingJob>(), 48);
    }
}

/// Stops the `GpuPreprocessNode` attempting to generate the buffer for this view
/// useful to avoid duplicating effort if the bind group is shared between views
#[derive(Component, Default)]
pub struct SkipGpuPreprocess;

type WithAnyPrepass = Or<(
    With<DepthPrepass>,
    With<NormalPrepass>,
    With<MotionVectorPrepass>,
    With<DeferredPrepass>,
)>;

impl Plugin for GpuMeshPreprocessPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "mesh_preprocess.wesl");
        embedded_asset!(app, "reset_indirect_batch_sets.wesl");
        embedded_asset!(app, "build_indirect_params.wesl");
        embedded_asset!(app, "unpack_bins.wesl");
        embedded_asset!(app, "allocate_uniforms.wesl");
    }

    fn finish(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        // This plugin does nothing if GPU instance buffer building isn't in
        // use.
        let gpu_preprocessing_support = render_app.world().resource::<GpuPreprocessingSupport>();
        if !self.use_gpu_instance_buffer_builder || !gpu_preprocessing_support.is_available() {
            return;
        }

        render_app
            .init_gpu_resource::<BinUnpackingBindGroups>()
            .init_gpu_resource::<UniformAllocationBindGroups>()
            .init_gpu_resource::<PreprocessPipelines>()
            .init_gpu_resource::<SpecializedComputePipelines<PreprocessPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<ResetIndirectBatchSetsPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<BuildIndirectParametersPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<BinUnpackingPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<UniformAllocationLocalScanPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<UniformAllocationGlobalScanPipeline>>()
            .init_gpu_resource::<SpecializedComputePipelines<UniformAllocationFanPipeline>>()
            .add_systems(
                Render,
                (
                    clear_scene_unpacking_buffers.in_set(RenderSystems::PrepareResources),
                    prepare_preprocess_pipelines.in_set(RenderSystems::Prepare),
                    prepare_preprocess_bind_groups
                        .run_if(resource_exists::<BatchedInstanceBuffers<
                            MeshUniform,
                            MeshInputUniform
                        >>)
                        .in_set(RenderSystems::PrepareBindGroups)
                        .after(prepare_preprocess_pipelines),
                    write_mesh_culling_data_buffer.in_set(RenderSystems::PrepareResourcesFlush),
                ),
            )
            .add_systems(
                Core3d,
                (
                    (
                        allocate_uniforms,
                        unpack_bins,
                        early_gpu_preprocess,
                        early_prepass_build_indirect_parameters.run_if(any_match_filter::<(
                            With<PreprocessBindGroups>,
                            Without<SkipGpuPreprocess>,
                            Without<NoIndirectDrawing>,
                            Or<(WithAnyPrepass, With<ShadowView>)>,
                        )>),
                    )
                        .chain()
                        .before(early_prepass),
                    (
                        late_gpu_preprocess,
                        late_prepass_build_indirect_parameters.run_if(any_match_filter::<(
                            With<PreprocessBindGroups>,
                            Without<SkipGpuPreprocess>,
                            Without<NoIndirectDrawing>,
                            Or<(WithAnyPrepass, With<ShadowView>)>,
                            With<OcclusionCulling>,
                        )>),
                    )
                        .chain()
                        .after(early_downsample_depth)
                        .before(late_prepass),
                    main_build_indirect_parameters
                        .run_if(any_match_filter::<(
                            With<PreprocessBindGroups>,
                            Without<SkipGpuPreprocess>,
                            Without<NoIndirectDrawing>,
                        )>)
                        .after(late_prepass_build_indirect_parameters)
                        .after(late_deferred_prepass)
                        .before(Core3dSystems::MainPass),
                ),
            );

        if nvf_cull_stats() {
            render_app.add_systems(
                Core3d,
                super::nvf_cull_stats::log_cull_stats
                    .after(main_build_indirect_parameters)
                    .before(Core3dSystems::MainPass),
            );
        }

        // NVForever: the culling's answers on the CPU, when they are asked for.
        super::nvf_hidden::build(app);
    }
}

/// A rendering system that invokes a compute shader for each batch set in order
/// to determine where `MeshUniform`s should be placed.
///
/// This shader exists because a single batch set could contain many meshes. By
/// performing this on the GPU, we avoid having to traverse every visible mesh
/// on the CPU every frame.
pub fn allocate_uniforms(
    current_view: ViewQuery<Option<&ViewLightEntities>, Without<SkipGpuPreprocess>>,
    view_query: Query<&ExtractedView, Without<SkipGpuPreprocess>>,
    light_query: Query<&LightEntity>,
    // NVForever held shadow maps (light.rs `HoldDirectionalShadowMaps`).
    hold_directional: Option<Res<crate::HoldDirectionalShadowMaps>>,
    // NVForever hosted shadow views (light.rs `NvfSharedShadowViews`).
    nvf_shared: Option<Res<crate::NvfSharedShadowViews>>,
    batched_instance_buffers: Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>,
    pipeline_cache: Res<PipelineCache>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    uniform_allocation_bind_groups: Res<UniformAllocationBindGroups>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut render_context: RenderContext,
) {
    if nvf_packed_bins() {
        return;
    }
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    let diagnostics = render_context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    // Don't run if the shaders haven't been compiled yet.

    let (
        Some(uniform_allocation_local_scan_pipeline_id),
        Some(uniform_allocation_global_scan_pipeline_id),
        Some(uniform_allocation_fan_pipeline_id),
    ) = (
        preprocess_pipelines
            .uniform_allocation
            .local_scan
            .pipeline_id_local_scan,
        preprocess_pipelines
            .uniform_allocation
            .global_scan
            .pipeline_id_global_scan,
        preprocess_pipelines.uniform_allocation.fan.pipeline_id_fan,
    )
    else {
        return;
    };

    let (
        Some(uniform_allocation_local_scan_pipeline),
        Some(uniform_allocation_global_scan_pipeline),
        Some(uniform_allocation_fan_pipeline),
    ) = (
        pipeline_cache.get_compute_pipeline(uniform_allocation_local_scan_pipeline_id),
        pipeline_cache.get_compute_pipeline(uniform_allocation_global_scan_pipeline_id),
        pipeline_cache.get_compute_pipeline(uniform_allocation_fan_pipeline_id),
    )
    else {
        return;
    };

    let command_encoder = render_context.command_encoder();
    let mut compute_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("uniform allocation"),
        timestamp_writes: None,
    });

    let pass_span = diagnostics.pass_span(&mut compute_pass, "uniform_allocation");

    // Gather up all views.
    let view_entity = current_view.entity();
    let shadow_cascade_views = current_view.into_inner();
    let all_views =
        gather_shadow_cascades_for_view(view_entity, shadow_cascade_views, &light_query, hold_directional.as_deref(), nvf_shared.as_deref());

    // Loop over each view…
    for view_entity in all_views {
        let Ok(view) = view_query.get(view_entity) else {
            continue;
        };

        // …and each phase within each view.
        for phase_type_id in batched_instance_buffers.phase_instance_buffers.keys() {
            let uniform_allocation_buffers_key = SceneUnpackingBuffersKey {
                phase: *phase_type_id,
                view: view.retained_view_entity,
            };

            // Fetch the bind groups for this (view, phase) combination.
            let Some(phase_uniform_allocation_bind_groups) =
                uniform_allocation_bind_groups.get(&uniform_allocation_buffers_key)
            else {
                continue;
            };

            // Invoke the shader for all batch sets corresponding to indexed
            // meshes and then for all batch sets corresponding to
            // non-indexed meshes.
            // NVForever merged scene unpacking: one bind group (and one
            // dispatch per step) for all the batch sets of each mesh
            // indexed-ness.
            for uniform_allocation_bind_group in phase_uniform_allocation_bind_groups
                .indexed
                .iter()
                .chain(phase_uniform_allocation_bind_groups.non_indexed.iter())
            {
                let workgroup_count = uniform_allocation_bind_group.workgroup_count;
                if workgroup_count == 0 {
                    continue;
                }

                // Invoke the local scan (step 1).
                compute_pass.set_pipeline(uniform_allocation_local_scan_pipeline);
                compute_pass.set_bind_group(0, &uniform_allocation_bind_group.bind_group, &[]);
                compute_pass.dispatch_workgroups(workgroup_count, 1, 1);

                // If every batch set has 256 or fewer draws, we're done.
                // Otherwise, perform the other two steps.
                if uniform_allocation_bind_group.multi_chunk {
                    // Invoke the global scan (step 2).
                    compute_pass.set_pipeline(uniform_allocation_global_scan_pipeline);
                    compute_pass.dispatch_workgroups(workgroup_count, 1, 1);

                    // Perform the fan operation (step 3).
                    compute_pass.set_pipeline(uniform_allocation_fan_pipeline);
                    compute_pass.dispatch_workgroups(workgroup_count, 1, 1);
                }
            }
        }
    }

    pass_span.end(&mut compute_pass);
}

/// A rendering system that invokes a compute shader for each batch set in order
/// to generate preprocessing jobs for the subsequent mesh preprocessing shader.
///
/// This shader exists because performing the unpack operation on the CPU is
/// slow when there are many entities. By caching the bins on the GPU from frame
/// to frame, we avoid having to perform a CPU-side traversal of every mesh
/// instance every frame.
pub fn unpack_bins(
    current_view: ViewQuery<Option<&ViewLightEntities>, Without<SkipGpuPreprocess>>,
    view_query: Query<&ExtractedView, Without<SkipGpuPreprocess>>,
    light_query: Query<&LightEntity>,
    // NVForever held shadow maps (light.rs `HoldDirectionalShadowMaps`).
    hold_directional: Option<Res<crate::HoldDirectionalShadowMaps>>,
    // NVForever hosted shadow views (light.rs `NvfSharedShadowViews`).
    nvf_shared: Option<Res<crate::NvfSharedShadowViews>>,
    batched_instance_buffers: Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>,
    pipeline_cache: Res<PipelineCache>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    bin_unpacking_bind_groups: Res<BinUnpackingBindGroups>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut render_context: RenderContext,
) {
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    let diagnostics = render_context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let command_encoder = render_context.command_encoder();
    let mut compute_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("bin unpacking"),
        timestamp_writes: None,
    });

    let pass_span = diagnostics.pass_span(&mut compute_pass, "bin_unpacking");

    // Gather up all views.
    let view_entity = current_view.entity();
    let shadow_cascade_views = current_view.into_inner();
    let all_views =
        gather_shadow_cascades_for_view(view_entity, shadow_cascade_views, &light_query, hold_directional.as_deref(), nvf_shared.as_deref());

    // Don't run if the shaders haven't been compiled yet.
    if let Some(bin_unpacking_pipeline_id) = preprocess_pipelines.bin_unpacking.pipeline_id
        && let Some(bin_unpacking_pipeline) =
            pipeline_cache.get_compute_pipeline(bin_unpacking_pipeline_id)
    {
        compute_pass.set_pipeline(bin_unpacking_pipeline);

        // Loop over each view…
        for view_entity in all_views {
            let Ok(view) = view_query.get(view_entity) else {
                continue;
            };

            // …and each phase within each view.
            for phase_type_id in batched_instance_buffers.phase_instance_buffers.keys() {
                let scene_unpacking_buffers_key = SceneUnpackingBuffersKey {
                    phase: *phase_type_id,
                    view: view.retained_view_entity,
                };

                // Fetch the bind groups for this (view, phase) combination.
                let Some(phase_bin_unpacking_bind_groups) =
                    bin_unpacking_bind_groups.get(&scene_unpacking_buffers_key)
                else {
                    continue;
                };

                // Invoke the shader for all batch sets corresponding to indexed
                // meshes and then for all batch sets corresponding to
                // non-indexed meshes.
                for bin_unpacking_bind_group in phase_bin_unpacking_bind_groups
                    .indexed
                    .iter()
                    .chain(phase_bin_unpacking_bind_groups.non_indexed.iter())
                {
                    // NVForever merged scene unpacking: one dispatch for all
                    // the batch sets of this mesh indexed-ness.
                    let workgroup_count = bin_unpacking_bind_group.workgroup_count;
                    if workgroup_count > 0 {
                        compute_pass.set_bind_group(0, &bin_unpacking_bind_group.bind_group, &[]);
                        compute_pass.dispatch_workgroups(workgroup_count, 1, 1);
                    }
                }
            }
        }
    }

    pass_span.end(&mut compute_pass);
}

pub fn early_gpu_preprocess(
    current_view: ViewQuery<Option<&ViewLightEntities>, Without<SkipGpuPreprocess>>,
    view_query: Query<
        (
            &ExtractedView,
            Option<&PreprocessBindGroups>,
            Option<&ViewUniformOffset>,
            Has<NoIndirectDrawing>,
            Has<OcclusionCulling>,
        ),
        Without<SkipGpuPreprocess>,
    >,
    light_query: Query<&LightEntity>,
    // NVForever held shadow maps (light.rs `HoldDirectionalShadowMaps`).
    hold_directional: Option<Res<crate::HoldDirectionalShadowMaps>>,
    // NVForever hosted shadow views (light.rs `NvfSharedShadowViews`).
    nvf_shared: Option<Res<crate::NvfSharedShadowViews>>,
    batched_instance_buffers: Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>,
    pipeline_cache: Res<PipelineCache>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut ctx: RenderContext,
) {
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let command_encoder = ctx.command_encoder();

    let mut compute_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("early_mesh_preprocessing"),
        timestamp_writes: None,
    });

    let pass_span = diagnostics.pass_span(&mut compute_pass, "early_mesh_preprocessing");

    let view_entity = current_view.entity();
    let shadow_cascade_views = current_view.into_inner();
    let all_views =
        gather_shadow_cascades_for_view(view_entity, shadow_cascade_views, &light_query, hold_directional.as_deref(), nvf_shared.as_deref());

    // Run the compute passes.
    for view_entity in all_views {
        let Ok((view, bind_groups, view_uniform_offset, no_indirect_drawing, occlusion_culling)) =
            view_query.get(view_entity)
        else {
            continue;
        };

        let Some(bind_groups) = bind_groups else {
            continue;
        };
        let Some(view_uniform_offset) = view_uniform_offset else {
            continue;
        };

        // Select the right pipeline, depending on whether GPU culling is in
        // use.
        let maybe_pipeline_id = if no_indirect_drawing {
            preprocess_pipelines.direct_preprocess.pipeline_id
        } else if occlusion_culling {
            preprocess_pipelines
                .early_gpu_occlusion_culling_preprocess
                .pipeline_id
        } else {
            preprocess_pipelines
                .gpu_frustum_culling_preprocess
                .pipeline_id
        };

        // Fetch the pipeline.
        let Some(preprocess_pipeline_id) = maybe_pipeline_id else {
            warn!("The build mesh uniforms pipeline wasn't ready");
            continue;
        };

        let Some(preprocess_pipeline) = pipeline_cache.get_compute_pipeline(preprocess_pipeline_id)
        else {
            // This will happen while the pipeline is being compiled and is fine.
            continue;
        };

        compute_pass.set_pipeline(preprocess_pipeline);

        // Loop over each render phase.
        for (phase_type_id, batched_phase_instance_buffers) in
            &batched_instance_buffers.phase_instance_buffers
        {
            // Grab the work item buffers for this view.
            let Some(work_item_buffers) = batched_phase_instance_buffers
                .work_item_buffers
                .get(&view.retained_view_entity)
            else {
                continue;
            };

            // Fetch the bind group for the render phase.
            let Some(phase_bind_groups) = bind_groups.get(phase_type_id) else {
                continue;
            };

            // Make sure the mesh preprocessing shader has access to the
            // view info it needs to do culling and motion vector
            // computation.
            let dynamic_offsets = [view_uniform_offset.offset];

            // Are we drawing directly or indirectly?
            match *phase_bind_groups {
                PhasePreprocessBindGroups::Direct(ref bind_group) => {
                    // Invoke the mesh preprocessing shader to transform
                    // meshes only, but not cull.
                    let PreprocessWorkItemBuffers::Direct(work_item_buffer) = work_item_buffers
                    else {
                        continue;
                    };
                    compute_pass.set_bind_group(0, bind_group, &dynamic_offsets);
                    let workgroup_count = work_item_buffer.len().div_ceil(WORKGROUP_SIZE);
                    if workgroup_count > 0 {
                        compute_pass.dispatch_workgroups(workgroup_count as u32, 1, 1);
                    }
                }

                PhasePreprocessBindGroups::IndirectFrustumCulling {
                    indexed: ref maybe_indexed_bind_group,
                    non_indexed: ref maybe_non_indexed_bind_group,
                }
                | PhasePreprocessBindGroups::IndirectOcclusionCulling {
                    early_indexed: ref maybe_indexed_bind_group,
                    early_non_indexed: ref maybe_non_indexed_bind_group,
                    ..
                } => {
                    // Invoke the mesh preprocessing shader to transform and
                    // cull the meshes.
                    let PreprocessWorkItemBuffers::Indirect {
                        indexed: indexed_buffer,
                        non_indexed: non_indexed_buffer,
                        ..
                    } = work_item_buffers
                    else {
                        continue;
                    };

                    // Transform and cull indexed meshes if there are any.
                    if let Some(indexed_bind_group) = maybe_indexed_bind_group {
                        if let PreprocessWorkItemBuffers::Indirect {
                            gpu_occlusion_culling:
                                Some(GpuOcclusionCullingWorkItemBuffers {
                                    late_indirect_parameters_indexed_offset,
                                    ..
                                }),
                            ..
                        } = *work_item_buffers
                        {
                            compute_pass.set_immediates(
                                0,
                                bytemuck::bytes_of(&late_indirect_parameters_indexed_offset),
                            );
                        }

                        compute_pass.set_bind_group(0, indexed_bind_group, &dynamic_offsets);
                        let workgroup_count = indexed_buffer.len().div_ceil(WORKGROUP_SIZE);
                        if workgroup_count > 0 {
                            compute_pass.dispatch_workgroups(workgroup_count as u32, 1, 1);
                        }
                    }

                    // Transform and cull non-indexed meshes if there are any.
                    if let Some(non_indexed_bind_group) = maybe_non_indexed_bind_group {
                        if let PreprocessWorkItemBuffers::Indirect {
                            gpu_occlusion_culling:
                                Some(GpuOcclusionCullingWorkItemBuffers {
                                    late_indirect_parameters_non_indexed_offset,
                                    ..
                                }),
                            ..
                        } = *work_item_buffers
                        {
                            compute_pass.set_immediates(
                                0,
                                bytemuck::bytes_of(&late_indirect_parameters_non_indexed_offset),
                            );
                        }

                        compute_pass.set_bind_group(0, non_indexed_bind_group, &dynamic_offsets);
                        let workgroup_count = non_indexed_buffer.len().div_ceil(WORKGROUP_SIZE);
                        if workgroup_count > 0 {
                            compute_pass.dispatch_workgroups(workgroup_count as u32, 1, 1);
                        }
                    }
                }
            }
        }
    }

    pass_span.end(&mut compute_pass);
}

/// A helper function that returns all the shadow cascades that need to be
/// rendered for the given view, as well as the view itself.
fn gather_shadow_cascades_for_view(
    view_entity: Entity,
    shadow_cascade_views: Option<&ViewLightEntities>,
    light_query: &Query<&LightEntity>,
    hold_directional: Option<&crate::HoldDirectionalShadowMaps>,
    nvf_shared: Option<&crate::NvfSharedShadowViews>,
) -> SmallVec<[Entity; 8]> {
    let mut all_views: SmallVec<[_; 8]> = SmallVec::new();
    all_views.push(view_entity);
    // NVForever held shadow maps: nothing is prepared for the cascades not drawn this frame.
    let hold = hold_directional.copied().unwrap_or_default();
    if let Some(shadow_cascade_views) = shadow_cascade_views {
        all_views.extend(
            shadow_cascade_views
                .lights
                .iter()
                .filter(|light_entity| {
                    light_query.get(**light_entity).is_ok_and(|light_entity| {
                        matches!(*light_entity, LightEntity::Directional { cascade_index, .. } if !hold.holds(cascade_index))
                    })
                })
                .copied(),
        );
    }
    // NVForever hosted shadow views: the point and spot lights' views this camera draws.
    if let Some(shared) = nvf_shared.filter(|shared| shared.host == Some(view_entity)) {
        all_views.extend(shared.views.iter().copied());
    }
    all_views
}

pub fn late_gpu_preprocess(
    current_view: ViewQuery<
        (
            &ExtractedView,
            &PreprocessBindGroups,
            &ViewUniformOffset,
            NvfLateDraws,
        ),
        (
            Without<SkipGpuPreprocess>,
            Without<NoIndirectDrawing>,
            With<OcclusionCulling>,
            With<DepthPrepass>,
        ),
    >,
    batched_instance_buffers: Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>,
    pipeline_cache: Res<PipelineCache>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    // NVForever: what this phase finds hidden, for the CPU (nvf_hidden.rs).
    mut nvf_hidden: Option<ResMut<super::nvf_hidden::NvfHiddenReadback>>,
    nvf_frame: Res<bevy_diagnostic::FrameCount>,
    mut ctx: RenderContext,
) {
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    let (view, bind_groups, view_uniform_offset, late_draws) = current_view.into_inner();

    // NVForever: no late prepass, so nothing draws what this finds for the prepass's phases.
    let main_pass_only = late_draws.in_main_pass(view);

    // Fetch the pipeline BEFORE starting diagnostic spans to avoid panic on early return
    let maybe_pipeline_id = preprocess_pipelines
        .late_gpu_occlusion_culling_preprocess
        .pipeline_id;

    let Some(preprocess_pipeline_id) = maybe_pipeline_id else {
        warn_once!("The build mesh uniforms pipeline wasn't ready");
        return;
    };

    let Some(preprocess_pipeline) = pipeline_cache.get_compute_pipeline(preprocess_pipeline_id)
    else {
        // This will happen while the pipeline is being compiled and is fine.
        return;
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let nvf_device = ctx.render_device().clone();
    let command_encoder = ctx.command_encoder();

    // NVForever: the bits this phase sets, all clear.
    let nvf_slots = batched_instance_buffers.current_input_buffer.len();
    let nvf_bits = nvf_hidden.as_deref_mut().map(|hidden| {
        super::nvf_hidden::begin(
            hidden,
            command_encoder,
            &nvf_device,
            &pipeline_cache,
            nvf_slots,
            nvf_frame.0,
        )
    });
    let nvf_margin = nvf_hidden.as_ref().map(|hidden| hidden.margin.to_bits());
    let nvf_set_immediates = |compute_pass: &mut ComputePass<'_>, offset: u32| {
        match nvf_margin {
            Some(margin) => compute_pass.set_immediates(0, bytemuck::bytes_of(&[offset, margin])),
            None => compute_pass.set_immediates(0, bytemuck::bytes_of(&offset)),
        }
    };

    let mut compute_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("late_mesh_preprocessing"),
        timestamp_writes: None,
    });

    let pass_span = diagnostics.pass_span(&mut compute_pass, "late_mesh_preprocessing");

    compute_pass.set_pipeline(preprocess_pipeline);
    if let Some(bits) = &nvf_bits {
        compute_pass.set_bind_group(1, bits, &[]);
    }

    // Loop over each phase. Because we built the phases in parallel,
    // each phase has a separate set of instance buffers.
    for (phase_type_id, batched_phase_instance_buffers) in
        &batched_instance_buffers.phase_instance_buffers
    {
        if main_pass_only && !nvf_needs_indirect(NvfIndirectPass::Main, *phase_type_id) {
            continue;
        }
        let UntypedPhaseBatchedInstanceBuffers {
            ref work_item_buffers,
            ref late_indexed_indirect_parameters_buffer,
            ref late_non_indexed_indirect_parameters_buffer,
            ..
        } = *batched_phase_instance_buffers;

        // Grab the work item buffers for this view.
        let Some(phase_work_item_buffers) = work_item_buffers.get(&view.retained_view_entity)
        else {
            continue;
        };

        let (
            PreprocessWorkItemBuffers::Indirect {
                gpu_occlusion_culling:
                    Some(GpuOcclusionCullingWorkItemBuffers {
                        late_indirect_parameters_indexed_offset,
                        late_indirect_parameters_non_indexed_offset,
                        ..
                    }),
                ..
            },
            Some(PhasePreprocessBindGroups::IndirectOcclusionCulling {
                late_indexed: maybe_late_indexed_bind_group,
                late_non_indexed: maybe_late_non_indexed_bind_group,
                ..
            }),
            Some(late_indexed_indirect_parameters_buffer),
            Some(late_non_indexed_indirect_parameters_buffer),
        ) = (
            phase_work_item_buffers,
            bind_groups.get(phase_type_id),
            late_indexed_indirect_parameters_buffer.buffer(),
            late_non_indexed_indirect_parameters_buffer.buffer(),
        )
        else {
            continue;
        };

        let mut dynamic_offsets: SmallVec<[u32; 1]> = smallvec![];
        dynamic_offsets.push(view_uniform_offset.offset);

        // If there's no space reserved for work items, then don't
        // bother doing the dispatch, as there can't possibly be any
        // meshes of the given class (indexed or non-indexed) in this
        // phase.

        // Transform and cull indexed meshes if there are any.
        if let Some(late_indexed_bind_group) = maybe_late_indexed_bind_group {
            nvf_set_immediates(&mut compute_pass, *late_indirect_parameters_indexed_offset);

            compute_pass.set_bind_group(0, late_indexed_bind_group, &dynamic_offsets);
            compute_pass.dispatch_workgroups_indirect(
                late_indexed_indirect_parameters_buffer,
                (*late_indirect_parameters_indexed_offset as u64)
                    * (size_of::<LatePreprocessWorkItemIndirectParameters>() as u64),
            );
        }

        // Transform and cull non-indexed meshes if there are any.
        if let Some(late_non_indexed_bind_group) = maybe_late_non_indexed_bind_group {
            nvf_set_immediates(&mut compute_pass, *late_indirect_parameters_non_indexed_offset);

            compute_pass.set_bind_group(0, late_non_indexed_bind_group, &dynamic_offsets);
            compute_pass.dispatch_workgroups_indirect(
                late_non_indexed_indirect_parameters_buffer,
                (*late_indirect_parameters_non_indexed_offset as u64)
                    * (size_of::<LatePreprocessWorkItemIndirectParameters>() as u64),
            );
        }
    }

    pass_span.end(&mut compute_pass);
    drop(compute_pass);

    // NVForever: and on their way back.
    if let Some(hidden) = nvf_hidden.as_deref_mut() {
        super::nvf_hidden::end(hidden, command_encoder, &nvf_device, view, nvf_slots, nvf_frame.0);
    }
}

/// A render graph system, run for each view, that builds the indirect
/// parameters for multi-draw indirect calls for the early prepass.
///
/// The early prepass is the prepass that draws objects that were visible in the
/// previous frame.
pub fn early_prepass_build_indirect_parameters(
    current_view: ViewQuery<&ExtractedView>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    build_indirect_params_bind_groups: Option<Res<BuildIndirectParametersBindGroups>>,
    pipeline_cache: Res<PipelineCache>,
    indirect_parameters_buffers: Option<Res<IndirectParametersBuffers>>,
    build_indirect_parameters_uniform_indices: Res<BuildIndirectParametersMetadata>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut ctx: RenderContext,
) {
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    run_build_indirect_parameters(
        &mut ctx,
        current_view.into_inner().retained_view_entity,
        build_indirect_params_bind_groups.as_deref(),
        &pipeline_cache,
        indirect_parameters_buffers.as_deref(),
        &build_indirect_parameters_uniform_indices,
        &preprocess_pipelines.early_phase,
        NvfIndirectPass::Prepass,
        "early_prepass_indirect_parameters_building",
    );
}

/// A render graph system, run for each view, that builds the indirect
/// parameters for multi-draw indirect calls for the late prepass.
///
/// The late prepass is the prepass that draws objects that weren't visible in
/// the previous frame but became visible this frame (disocclusions). It'll be
/// skipped if occlusion culling is disabled.
pub fn late_prepass_build_indirect_parameters(
    current_view: ViewQuery<(&ExtractedView, NvfLateDraws, Has<OcclusionCulling>)>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    build_indirect_params_bind_groups: Option<Res<BuildIndirectParametersBindGroups>>,
    pipeline_cache: Res<PipelineCache>,
    indirect_parameters_buffers: Option<Res<IndirectParametersBuffers>>,
    build_indirect_parameters_uniform_indices: Res<BuildIndirectParametersMetadata>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut ctx: RenderContext,
) {
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    let (view, late_draws, occlusion_culling) = current_view.into_inner();
    // NVForever: no late prepass to build for; `main_build_indirect_parameters` follows.
    if occlusion_culling && late_draws.in_main_pass(view) {
        return;
    }
    run_build_indirect_parameters(
        &mut ctx,
        view.retained_view_entity,
        build_indirect_params_bind_groups.as_deref(),
        &pipeline_cache,
        indirect_parameters_buffers.as_deref(),
        &build_indirect_parameters_uniform_indices,
        &preprocess_pipelines.late_phase,
        NvfIndirectPass::Prepass,
        "late_prepass_indirect_parameters_building",
    );
}

/// A render graph system, run for each view, that builds the indirect
/// parameters for multi-draw indirect calls for the main opaque and transparent
/// passes.
pub fn main_build_indirect_parameters(
    current_view: ViewQuery<&ExtractedView, Without<ShadowView>>,
    preprocess_pipelines: Res<PreprocessPipelines>,
    build_indirect_params_bind_groups: Option<Res<BuildIndirectParametersBindGroups>>,
    pipeline_cache: Res<PipelineCache>,
    indirect_parameters_buffers: Option<Res<IndirectParametersBuffers>>,
    build_indirect_parameters_uniform_indices: Res<BuildIndirectParametersMetadata>,
    nvf_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut ctx: RenderContext,
) {
    // NVForever: run only once the whole preprocessing chain exists (`pipelines_are_loaded`).
    if !preprocess_pipelines.pipelines_are_loaded(&pipeline_cache, &nvf_preprocessing_support) {
        return;
    }
    run_build_indirect_parameters(
        &mut ctx,
        current_view.into_inner().retained_view_entity,
        build_indirect_params_bind_groups.as_deref(),
        &pipeline_cache,
        indirect_parameters_buffers.as_deref(),
        &build_indirect_parameters_uniform_indices,
        &preprocess_pipelines.main_phase,
        NvfIndirectPass::Main,
        "main_indirect_parameters_building",
    );
}

// NVForever: 3D opaque and alpha-mask draws and their depth/deferred passes
// use separate phase buffers (DrawMesh looks them up by TypeId). Build each
// only for its consumers. Preserve every build for other and custom phases.
#[derive(Clone, Copy)]
pub(crate) enum NvfIndirectPass {
    Prepass,
    Main,
    Shadow,
}

fn nvf_draw_phases() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PLAY_TEST_DRAW_PHASES").ok().is_none_or(|v| v.trim() == "1"))
}

fn nvf_needs_indirect(pass: NvfIndirectPass, phase: core::any::TypeId) -> bool {
    use bevy_core_pipeline::{
        core_3d::{AlphaMask3d, Opaque3d},
        deferred::{AlphaMask3dDeferred, Opaque3dDeferred},
        prepass::{AlphaMask3dPrepass, Opaque3dPrepass},
    };
    use core::any::TypeId;
    match pass {
        NvfIndirectPass::Prepass => {
            phase != TypeId::of::<Opaque3d>() && phase != TypeId::of::<AlphaMask3d>()
        }
        NvfIndirectPass::Main => {
            phase != TypeId::of::<Opaque3dPrepass>()
                && phase != TypeId::of::<AlphaMask3dPrepass>()
                && phase != TypeId::of::<Opaque3dDeferred>()
                && phase != TypeId::of::<AlphaMask3dDeferred>()
        }
        NvfIndirectPass::Shadow => true,
    }
}

/// Shared logic common to all render graph systems that build indirect
/// parameters for multi-draw indirect calls.
pub(crate) fn run_build_indirect_parameters(
    ctx: &mut RenderContext,
    retained_view_entity: RetainedViewEntity,
    build_indirect_params_bind_groups: Option<&BuildIndirectParametersBindGroups>,
    pipeline_cache: &PipelineCache,
    indirect_parameters_buffers: Option<&IndirectParametersBuffers>,
    build_indirect_parameters_uniform_indices: &BuildIndirectParametersMetadata,
    preprocess_phase_pipelines: &PreprocessPhasePipelines,
    nvf_pass: NvfIndirectPass,
    label: &'static str,
) {
    let Some(build_indirect_params_bind_groups) = build_indirect_params_bind_groups else {
        return;
    };
    let Some(indirect_parameters_buffers) = indirect_parameters_buffers else {
        return;
    };
    let Some(view_build_indirect_parameters_uniform_indices) =
        build_indirect_parameters_uniform_indices.get(&retained_view_entity)
    else {
        return;
    };

    let command_encoder = ctx.command_encoder();

    let mut compute_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some(label),
        timestamp_writes: None,
    });

    // Fetch the pipeline.
    let (
        Some(reset_indirect_batch_sets_pipeline_id),
        Some(build_indexed_indirect_params_pipeline_id),
        Some(build_non_indexed_indirect_params_pipeline_id),
    ) = (
        preprocess_phase_pipelines
            .reset_indirect_batch_sets
            .pipeline_id,
        preprocess_phase_pipelines
            .gpu_occlusion_culling_build_indexed_indirect_params
            .pipeline_id,
        preprocess_phase_pipelines
            .gpu_occlusion_culling_build_non_indexed_indirect_params
            .pipeline_id,
    )
    else {
        warn!("The build indirect parameters pipelines weren't ready");
        return;
    };

    let (
        Some(reset_indirect_batch_sets_pipeline),
        Some(build_indexed_indirect_params_pipeline),
        Some(build_non_indexed_indirect_params_pipeline),
    ) = (
        pipeline_cache.get_compute_pipeline(reset_indirect_batch_sets_pipeline_id),
        pipeline_cache.get_compute_pipeline(build_indexed_indirect_params_pipeline_id),
        pipeline_cache.get_compute_pipeline(build_non_indexed_indirect_params_pipeline_id),
    )
    else {
        // This will happen while the pipeline is being compiled and is fine.
        return;
    };

    let filter = !matches!(nvf_pass, NvfIndirectPass::Shadow) && nvf_draw_phases();
    // Loop over each phase. As each has as separate set of buffers, we need to
    // build indirect parameters individually for each phase.
    for (phase_type_id, phase_build_indirect_params_bind_groups) in
        build_indirect_params_bind_groups.iter()
    {
        let Some(phase_indirect_parameters_buffers) =
            indirect_parameters_buffers.get(phase_type_id)
        else {
            continue;
        };
        let Some(build_indirect_parameters_uniform_index) =
            view_build_indirect_parameters_uniform_indices.get(phase_type_id)
        else {
            continue;
        };
        if filter && !nvf_needs_indirect(nvf_pass, *phase_type_id) {
            continue;
        }

        // Build indexed indirect parameters.
        if let (
            Some(reset_indexed_indirect_batch_sets_bind_group),
            Some(build_indirect_indexed_params_bind_group),
        ) = (
            &phase_build_indirect_params_bind_groups.reset_indexed_indirect_batch_sets,
            &phase_build_indirect_params_bind_groups.build_indexed_indirect,
        ) {
            compute_pass.set_pipeline(reset_indirect_batch_sets_pipeline);
            compute_pass.set_bind_group(0, reset_indexed_indirect_batch_sets_bind_group, &[]);
            let workgroup_count = phase_indirect_parameters_buffers
                .batch_set_count(true)
                .div_ceil(WORKGROUP_SIZE);
            if workgroup_count > 0 {
                compute_pass.dispatch_workgroups(workgroup_count as u32, 1, 1);
            }

            compute_pass.set_pipeline(build_indexed_indirect_params_pipeline);

            for indexed_build_indirect_parameters_metadata in
                &build_indirect_parameters_uniform_index.indexed
            {
                compute_pass.set_bind_group(
                    0,
                    build_indirect_indexed_params_bind_group,
                    &[indexed_build_indirect_parameters_metadata.uniform_offset],
                );
                let workgroup_count = indexed_build_indirect_parameters_metadata
                    .batch_count
                    .div_ceil(WORKGROUP_SIZE as u32);
                if workgroup_count > 0 {
                    compute_pass.dispatch_workgroups(workgroup_count, 1, 1);
                }
            }
        }

        // Build non-indexed indirect parameters.
        if let (
            Some(reset_non_indexed_indirect_batch_sets_bind_group),
            Some(build_indirect_non_indexed_params_bind_group),
        ) = (
            &phase_build_indirect_params_bind_groups.reset_non_indexed_indirect_batch_sets,
            &phase_build_indirect_params_bind_groups.build_non_indexed_indirect,
        ) {
            compute_pass.set_pipeline(reset_indirect_batch_sets_pipeline);
            compute_pass.set_bind_group(0, reset_non_indexed_indirect_batch_sets_bind_group, &[]);
            let workgroup_count = phase_indirect_parameters_buffers
                .batch_set_count(false)
                .div_ceil(WORKGROUP_SIZE);
            if workgroup_count > 0 {
                compute_pass.dispatch_workgroups(workgroup_count as u32, 1, 1);
            }

            compute_pass.set_pipeline(build_non_indexed_indirect_params_pipeline);

            for non_indexed_build_indirect_parameters_metadata in
                &build_indirect_parameters_uniform_index.non_indexed
            {
                compute_pass.set_bind_group(
                    0,
                    build_indirect_non_indexed_params_bind_group,
                    &[non_indexed_build_indirect_parameters_metadata.uniform_offset],
                );
                let workgroup_count = non_indexed_build_indirect_parameters_metadata
                    .batch_count
                    .div_ceil(WORKGROUP_SIZE as u32);
                if workgroup_count > 0 {
                    compute_pass.dispatch_workgroups(workgroup_count, 1, 1);
                }
            }
        }
    }
}

impl PreprocessPipelines {
    /// Returns true if the preprocessing and indirect parameters pipelines have
    /// been loaded or false otherwise.
    ///
    /// NVForever: this also gates every GPU preprocessing pass, not only the draws. With culling
    /// it includes bin unpacking and the three uniform allocation steps, which feed the draws too.
    /// When pipelines become ready in different frames (macOS paces creates under a loading
    /// screen; elsewhere they compile on pools), running part of the chain left the passes that
    /// did run indexing with offsets and counts nobody had written. Bevy's shaders are created
    /// without runtime bounds checks, so on Metal that faulted the GPU [observed 2026-12-05:
    /// 5 of 16 paced cold runs faulted or hung with the partial chain, 0 of 16 with this gate].
    /// Bin unpacking and uniform allocation are only prepared when culling is supported
    /// (`prepare_preprocess_pipelines` returns before them otherwise), so `PreprocessingOnly`
    /// must not wait for them, or nothing would ever draw there.
    pub(crate) fn pipelines_are_loaded(
        &self,
        pipeline_cache: &PipelineCache,
        preprocessing_support: &GpuPreprocessingSupport,
    ) -> bool {
        self.nvf_chain_loaded(preprocessing_support.max_supported_mode, &|id| {
            id.is_some_and(|id| pipeline_cache.get_compute_pipeline(id).is_some())
        })
    }

    /// NVForever: `pipelines_are_loaded` with the pipeline cache lookup passed in, so the
    /// gate can be unit tested without creating pipelines.
    fn nvf_chain_loaded(
        &self,
        mode: GpuPreprocessingMode,
        loaded: &dyn Fn(Option<CachedComputePipelineId>) -> bool,
    ) -> bool {
        match mode {
            GpuPreprocessingMode::None => false,
            GpuPreprocessingMode::PreprocessingOnly => {
                loaded(self.direct_preprocess.pipeline_id)
                    && loaded(self.gpu_frustum_culling_preprocess.pipeline_id)
            }
            GpuPreprocessingMode::Culling => {
                loaded(self.direct_preprocess.pipeline_id)
                    && loaded(self.gpu_frustum_culling_preprocess.pipeline_id)
                    && loaded(self.early_gpu_occlusion_culling_preprocess.pipeline_id)
                    && loaded(self.late_gpu_occlusion_culling_preprocess.pipeline_id)
                    && loaded(
                        self.gpu_frustum_culling_build_indexed_indirect_params
                            .pipeline_id,
                    )
                    && loaded(
                        self.gpu_frustum_culling_build_non_indexed_indirect_params
                            .pipeline_id,
                    )
                    && self.early_phase.nvf_loaded(loaded)
                    && self.late_phase.nvf_loaded(loaded)
                    && self.main_phase.nvf_loaded(loaded)
                    && self.nvf_unpack_and_allocation_loaded(loaded)
            }
        }
    }

    /// NVForever: bin unpacking and the three uniform allocation steps (see `pipelines_are_loaded`).
    fn nvf_unpack_and_allocation_loaded(
        &self,
        loaded: &dyn Fn(Option<CachedComputePipelineId>) -> bool,
    ) -> bool {
        loaded(self.bin_unpacking.pipeline_id)
            && loaded(self.uniform_allocation.local_scan.pipeline_id_local_scan)
            && loaded(self.uniform_allocation.global_scan.pipeline_id_global_scan)
            && loaded(self.uniform_allocation.fan.pipeline_id_fan)
    }
}

impl PreprocessPhasePipelines {
    fn nvf_loaded(&self, loaded: &dyn Fn(Option<CachedComputePipelineId>) -> bool) -> bool {
        loaded(self.reset_indirect_batch_sets.pipeline_id)
            && loaded(
                self.gpu_occlusion_culling_build_indexed_indirect_params
                    .pipeline_id,
            )
            && loaded(
                self.gpu_occlusion_culling_build_non_indexed_indirect_params
                    .pipeline_id,
            )
    }
}

#[cfg(test)]
mod nvf_chain_gate_tests {
    use super::*;

    fn pipeline_id(n: usize) -> Option<CachedComputePipelineId> {
        Some(CachedComputePipelineId::new(n))
    }

    fn preprocess(id: Option<CachedComputePipelineId>) -> PreprocessPipeline {
        PreprocessPipeline {
            bind_group_layout: default(),
            shader: default(),
            pipeline_id: id,
        }
    }

    fn build_params() -> BuildIndirectParametersPipeline {
        BuildIndirectParametersPipeline {
            bind_group_layout: default(),
            shader: default(),
            pipeline_id: None,
        }
    }

    fn phase() -> PreprocessPhasePipelines {
        PreprocessPhasePipelines {
            reset_indirect_batch_sets: ResetIndirectBatchSetsPipeline {
                bind_group_layout: default(),
                shader: default(),
                pipeline_id: None,
            },
            gpu_occlusion_culling_build_indexed_indirect_params: build_params(),
            gpu_occlusion_culling_build_non_indexed_indirect_params: build_params(),
        }
    }

    /// The pipelines as `prepare_preprocess_pipelines` leaves them when culling isn't
    /// supported: the two base preprocessing pipelines exist; the culling, phase, bin
    /// unpacking and uniform allocation pipelines were never prepared.
    fn preprocessing_only_pipelines() -> PreprocessPipelines {
        PreprocessPipelines {
            direct_preprocess: preprocess(pipeline_id(0)),
            gpu_frustum_culling_preprocess: preprocess(pipeline_id(1)),
            early_gpu_occlusion_culling_preprocess: preprocess(None),
            late_gpu_occlusion_culling_preprocess: preprocess(None),
            gpu_frustum_culling_build_indexed_indirect_params: build_params(),
            gpu_frustum_culling_build_non_indexed_indirect_params: build_params(),
            early_phase: phase(),
            late_phase: phase(),
            main_phase: phase(),
            bin_unpacking: BinUnpackingPipeline {
                bind_group_layout: default(),
                shader: default(),
                pipeline_id: None,
            },
            uniform_allocation: UniformAllocationPipelines {
                local_scan: UniformAllocationLocalScanPipeline {
                    bind_group_layout: default(),
                    shader: default(),
                    pipeline_id_local_scan: None,
                },
                global_scan: UniformAllocationGlobalScanPipeline {
                    bind_group_layout: default(),
                    shader: default(),
                    pipeline_id_global_scan: None,
                },
                fan: UniformAllocationFanPipeline {
                    bind_group_layout: default(),
                    shader: default(),
                    pipeline_id_fan: None,
                },
            },
        }
    }

    /// Stands in for the pipeline cache: every pipeline that was prepared has been created.
    fn created(id: Option<CachedComputePipelineId>) -> bool {
        id.is_some()
    }

    #[test]
    fn preprocessing_only_opens_with_the_two_base_pipelines() {
        let pipelines = preprocessing_only_pipelines();
        assert!(pipelines.nvf_chain_loaded(GpuPreprocessingMode::PreprocessingOnly, &created));
    }

    #[test]
    fn preprocessing_only_waits_for_both_base_pipelines() {
        let mut pipelines = preprocessing_only_pipelines();
        pipelines.gpu_frustum_culling_preprocess.pipeline_id = None;
        assert!(!pipelines.nvf_chain_loaded(GpuPreprocessingMode::PreprocessingOnly, &created));
    }

    #[test]
    fn culling_still_waits_for_bin_unpacking_and_uniform_allocation() {
        let mut pipelines = preprocessing_only_pipelines();
        pipelines.early_gpu_occlusion_culling_preprocess.pipeline_id = pipeline_id(2);
        pipelines.late_gpu_occlusion_culling_preprocess.pipeline_id = pipeline_id(3);
        pipelines
            .gpu_frustum_culling_build_indexed_indirect_params
            .pipeline_id = pipeline_id(4);
        pipelines
            .gpu_frustum_culling_build_non_indexed_indirect_params
            .pipeline_id = pipeline_id(5);
        let mut next = 6;
        for phase in [
            &mut pipelines.early_phase,
            &mut pipelines.late_phase,
            &mut pipelines.main_phase,
        ] {
            phase.reset_indirect_batch_sets.pipeline_id = pipeline_id(next);
            phase
                .gpu_occlusion_culling_build_indexed_indirect_params
                .pipeline_id = pipeline_id(next + 1);
            phase
                .gpu_occlusion_culling_build_non_indexed_indirect_params
                .pipeline_id = pipeline_id(next + 2);
            next += 3;
        }
        assert!(!pipelines.nvf_chain_loaded(GpuPreprocessingMode::Culling, &created));

        pipelines.bin_unpacking.pipeline_id = pipeline_id(next);
        pipelines.uniform_allocation.local_scan.pipeline_id_local_scan = pipeline_id(next + 1);
        pipelines.uniform_allocation.global_scan.pipeline_id_global_scan = pipeline_id(next + 2);
        pipelines.uniform_allocation.fan.pipeline_id_fan = pipeline_id(next + 3);
        assert!(pipelines.nvf_chain_loaded(GpuPreprocessingMode::Culling, &created));
    }
}

/// NVForever: whether the occlusion culling reads every texel of the depth pyramid under a
/// box (occlusion_culling.wesl `nvf_occluder_depth`); `NVF_OCCLUSION_FINE=0` for upstream's
/// two by two, to compare.
fn nvf_fine_occlusion() -> bool {
    std::env::var("NVF_OCCLUSION_FINE").map_or(true, |v| v.trim() != "0")
}

impl SpecializedComputePipeline for PreprocessPipeline {
    type Key = PreprocessPipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let mut shader_defs = vec!["WRITE_INDIRECT_PARAMETERS_METADATA".into()];
        if key.contains(PreprocessPipelineKey::FRUSTUM_CULLING) {
            shader_defs.push("INDIRECT".into());
            shader_defs.push("FRUSTUM_CULLING".into());
        }
        if key.contains(PreprocessPipelineKey::OCCLUSION_CULLING) {
            shader_defs.push("OCCLUSION_CULLING".into());
            if nvf_fine_occlusion() {
                shader_defs.push("NVF_FINE_OCCLUSION".into());
            }
            if key.contains(PreprocessPipelineKey::EARLY_PHASE) {
                shader_defs.push("EARLY_PHASE".into());
            } else {
                shader_defs.push("LATE_PHASE".into());
            }
        }

        // NVForever: the late phase also notes what it finds hidden, for the CPU
        // (nvf_hidden.rs): a second group with the bits, and the margin of the test.
        let nvf_hidden = nvf_hidden_feedback()
            && key.contains(PreprocessPipelineKey::OCCLUSION_CULLING)
            && !key.contains(PreprocessPipelineKey::EARLY_PHASE);
        let mut layout = vec![self.bind_group_layout.clone()];
        if nvf_hidden {
            shader_defs.push("NVF_HIDDEN".into());
            layout.push(super::nvf_hidden::hidden_bind_group_layout());
        }

        ComputePipelineDescriptor {
            label: Some(
                format!(
                    "mesh preprocessing ({})",
                    if key.contains(
                        PreprocessPipelineKey::OCCLUSION_CULLING
                            | PreprocessPipelineKey::EARLY_PHASE
                    ) {
                        "early GPU occlusion culling"
                    } else if key.contains(PreprocessPipelineKey::OCCLUSION_CULLING) {
                        "late GPU occlusion culling"
                    } else if key.contains(PreprocessPipelineKey::FRUSTUM_CULLING) {
                        "GPU frustum culling"
                    } else {
                        "direct"
                    }
                )
                .into(),
            ),
            layout,
            immediate_size: if nvf_hidden {
                8
            } else if key.contains(PreprocessPipelineKey::OCCLUSION_CULLING) {
                4
            } else {
                0
            },
            shader: self.shader.clone(),
            shader_defs,
            ..default()
        }
    }
}

impl FromWorld for PreprocessPipelines {
    fn from_world(world: &mut World) -> Self {
        // GPU culling bind group parameters are a superset of those in the CPU
        // culling (direct) shader.
        let direct_bind_group_layout_entries = preprocess_direct_bind_group_layout_entries();
        let gpu_frustum_culling_bind_group_layout_entries = gpu_culling_bind_group_layout_entries();
        let gpu_early_occlusion_culling_bind_group_layout_entries =
            gpu_occlusion_culling_bind_group_layout_entries().extend_with_indices((
                (
                    12,
                    storage_buffer::<PreprocessWorkItem>(/*has_dynamic_offset=*/ false),
                ),
                (
                    13,
                    storage_buffer::<LatePreprocessWorkItemIndirectParameters>(
                        /*has_dynamic_offset=*/ false,
                    ),
                ),
            ));
        let gpu_late_occlusion_culling_bind_group_layout_entries =
            gpu_occlusion_culling_bind_group_layout_entries().extend_with_indices(((
                13,
                storage_buffer_read_only::<LatePreprocessWorkItemIndirectParameters>(
                    /*has_dynamic_offset=*/ false,
                ),
            ),));

        let reset_indirect_batch_sets_bind_group_layout_entries =
            DynamicBindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (storage_buffer::<IndirectBatchSet>(false),),
            );

        // Indexed and non-indexed bind group parameters share all the bind
        // group layout entries except the final one.
        let build_indexed_indirect_params_bind_group_layout_entries =
            build_indirect_params_bind_group_layout_entries()
                .extend_sequential((storage_buffer::<IndirectParametersIndexed>(false),));
        let build_non_indexed_indirect_params_bind_group_layout_entries =
            build_indirect_params_bind_group_layout_entries()
                .extend_sequential((storage_buffer::<IndirectParametersNonIndexed>(false),));

        let bin_unpacking_bind_group_layout_entries = bin_unpacking_bind_group_layout_entries();
        let uniform_allocation_bind_group_layout_entries =
            uniform_allocation_bind_group_layout_entries();

        // Create the bind group layouts.
        let direct_bind_group_layout = BindGroupLayoutDescriptor::new(
            "build mesh uniforms direct bind group layout",
            &direct_bind_group_layout_entries,
        );
        let gpu_frustum_culling_bind_group_layout = BindGroupLayoutDescriptor::new(
            "build mesh uniforms GPU frustum culling bind group layout",
            &gpu_frustum_culling_bind_group_layout_entries,
        );
        let gpu_early_occlusion_culling_bind_group_layout = BindGroupLayoutDescriptor::new(
            "build mesh uniforms GPU early occlusion culling bind group layout",
            &gpu_early_occlusion_culling_bind_group_layout_entries,
        );
        let gpu_late_occlusion_culling_bind_group_layout = BindGroupLayoutDescriptor::new(
            "build mesh uniforms GPU late occlusion culling bind group layout",
            &gpu_late_occlusion_culling_bind_group_layout_entries,
        );
        let reset_indirect_batch_sets_bind_group_layout = BindGroupLayoutDescriptor::new(
            "reset indirect batch sets bind group layout",
            &reset_indirect_batch_sets_bind_group_layout_entries,
        );
        let build_indexed_indirect_params_bind_group_layout = BindGroupLayoutDescriptor::new(
            "build indexed indirect parameters bind group layout",
            &build_indexed_indirect_params_bind_group_layout_entries,
        );
        let build_non_indexed_indirect_params_bind_group_layout = BindGroupLayoutDescriptor::new(
            "build non-indexed indirect parameters bind group layout",
            &build_non_indexed_indirect_params_bind_group_layout_entries,
        );
        let bin_unpacking_bind_group_layout = BindGroupLayoutDescriptor::new(
            "bin unpacking bind group layout",
            &bin_unpacking_bind_group_layout_entries[..if nvf_packed_bins() { 7 } else { 6 }],
        );
        let uniform_allocation_bind_group_layout = BindGroupLayoutDescriptor::new(
            "uniform allocation bind group layout",
            &uniform_allocation_bind_group_layout_entries,
        );

        let preprocess_shader = load_embedded_asset!(world, "mesh_preprocess.wesl");
        let reset_indirect_batch_sets_shader =
            load_embedded_asset!(world, "reset_indirect_batch_sets.wesl");
        let build_indirect_params_shader =
            load_embedded_asset!(world, "build_indirect_params.wesl");
        let bin_unpacking_shader = load_embedded_asset!(world, "unpack_bins.wesl");
        let uniform_allocation_shader = load_embedded_asset!(world, "allocate_uniforms.wesl");

        let preprocess_phase_pipelines = PreprocessPhasePipelines {
            reset_indirect_batch_sets: ResetIndirectBatchSetsPipeline {
                bind_group_layout: reset_indirect_batch_sets_bind_group_layout.clone(),
                shader: reset_indirect_batch_sets_shader,
                pipeline_id: None,
            },
            gpu_occlusion_culling_build_indexed_indirect_params: BuildIndirectParametersPipeline {
                bind_group_layout: build_indexed_indirect_params_bind_group_layout.clone(),
                shader: build_indirect_params_shader.clone(),
                pipeline_id: None,
            },
            gpu_occlusion_culling_build_non_indexed_indirect_params:
                BuildIndirectParametersPipeline {
                    bind_group_layout: build_non_indexed_indirect_params_bind_group_layout.clone(),
                    shader: build_indirect_params_shader.clone(),
                    pipeline_id: None,
                },
        };

        PreprocessPipelines {
            direct_preprocess: PreprocessPipeline {
                bind_group_layout: direct_bind_group_layout,
                shader: preprocess_shader.clone(),
                pipeline_id: None,
            },
            gpu_frustum_culling_preprocess: PreprocessPipeline {
                bind_group_layout: gpu_frustum_culling_bind_group_layout,
                shader: preprocess_shader.clone(),
                pipeline_id: None,
            },
            early_gpu_occlusion_culling_preprocess: PreprocessPipeline {
                bind_group_layout: gpu_early_occlusion_culling_bind_group_layout,
                shader: preprocess_shader.clone(),
                pipeline_id: None,
            },
            late_gpu_occlusion_culling_preprocess: PreprocessPipeline {
                bind_group_layout: gpu_late_occlusion_culling_bind_group_layout,
                shader: preprocess_shader,
                pipeline_id: None,
            },
            gpu_frustum_culling_build_indexed_indirect_params: BuildIndirectParametersPipeline {
                bind_group_layout: build_indexed_indirect_params_bind_group_layout.clone(),
                shader: build_indirect_params_shader.clone(),
                pipeline_id: None,
            },
            gpu_frustum_culling_build_non_indexed_indirect_params:
                BuildIndirectParametersPipeline {
                    bind_group_layout: build_non_indexed_indirect_params_bind_group_layout.clone(),
                    shader: build_indirect_params_shader,
                    pipeline_id: None,
                },
            early_phase: preprocess_phase_pipelines.clone(),
            late_phase: preprocess_phase_pipelines.clone(),
            main_phase: preprocess_phase_pipelines.clone(),
            bin_unpacking: BinUnpackingPipeline {
                bind_group_layout: bin_unpacking_bind_group_layout,
                shader: bin_unpacking_shader,
                pipeline_id: None,
            },
            uniform_allocation: UniformAllocationPipelines {
                local_scan: UniformAllocationLocalScanPipeline {
                    bind_group_layout: uniform_allocation_bind_group_layout.clone(),
                    shader: uniform_allocation_shader.clone(),
                    pipeline_id_local_scan: None,
                },
                global_scan: UniformAllocationGlobalScanPipeline {
                    bind_group_layout: uniform_allocation_bind_group_layout.clone(),
                    shader: uniform_allocation_shader.clone(),
                    pipeline_id_global_scan: None,
                },
                fan: UniformAllocationFanPipeline {
                    bind_group_layout: uniform_allocation_bind_group_layout.clone(),
                    shader: uniform_allocation_shader.clone(),
                    pipeline_id_fan: None,
                },
            },
        }
    }
}

fn preprocess_direct_bind_group_layout_entries() -> DynamicBindGroupLayoutEntries {
    DynamicBindGroupLayoutEntries::new_with_indices(
        ShaderStages::COMPUTE,
        (
            // `view`
            (
                0,
                uniform_buffer::<ViewUniform>(/* has_dynamic_offset= */ true),
            ),
            // `current_input`
            (3, storage_buffer_read_only::<MeshInputUniform>(false)),
            // `previous_input`
            (
                4,
                storage_buffer_read_only::<PreviousMeshInputUniform>(false),
            ),
            // `indices`
            (5, storage_buffer_read_only::<PreprocessWorkItem>(false)),
            // `output`
            (6, storage_buffer::<MeshUniform>(false)),
        ),
    )
}

// Returns the first 5 bind group layout entries shared between all invocations
// of the indirect parameters building shader.
fn build_indirect_params_bind_group_layout_entries() -> DynamicBindGroupLayoutEntries {
    DynamicBindGroupLayoutEntries::new_with_indices(
        ShaderStages::COMPUTE,
        (
            // @group(0) @binding(0) var<storage> current_input:
            // array<MeshInput>;
            (0, storage_buffer_read_only::<MeshInputUniform>(false)),
            // @group(0) @binding(1) var<storage> indirect_parameters_metadata:
            // array<IndirectParametersMetadata>;
            (
                1,
                storage_buffer_read_only::<IndirectParametersMetadata>(false),
            ),
            // @group(0) @binding(3) var<storage, read_write>
            // indirect_batch_sets: array<IndirectBatchSet>;
            (3, storage_buffer::<IndirectBatchSet>(false)),
            // @group(0) @binding(4) var<uniform> indirect_parameters_build_job:
            // IndirectParametersBuildJob;
            (4, uniform_buffer::<IndirectParametersBuildJob>(true)),
        ),
    )
}

/// A system that specializes the `mesh_preprocess.wesl` and
/// `build_indirect_params.wesl` pipelines if necessary.
fn gpu_culling_bind_group_layout_entries() -> DynamicBindGroupLayoutEntries {
    // GPU culling bind group parameters are a superset of those in the CPU
    // culling (direct) shader.
    preprocess_direct_bind_group_layout_entries().extend_with_indices((
        // @group(0) @binding(7) var<storage> indirect_parameters_metadata:
        // array<IndirectParametersMetadata>;
        (
            7,
            storage_buffer::<IndirectParametersMetadata>(/* has_dynamic_offset= */ false),
        ),
        // `mesh_culling_data`
        (
            9,
            storage_buffer_read_only::<MeshCullingData>(/* has_dynamic_offset= */ false),
        ),
        // `visibility_ranges`
        (
            10,
            storage_buffer_read_only::<Vec4>(/* has_dynamic_offset= */ false),
        ),
    ))
}

fn gpu_occlusion_culling_bind_group_layout_entries() -> DynamicBindGroupLayoutEntries {
    gpu_culling_bind_group_layout_entries().extend_with_indices((
        (
            2,
            uniform_buffer::<PreviousViewData>(/*has_dynamic_offset=*/ false),
        ),
        (
            11,
            texture_2d(TextureSampleType::Float { filterable: true }),
        ),
    ))
}

/// Creates and returns bind group layout entries for the GPU bin unpacking
/// shader (`unpack_bins`).
fn bin_unpacking_bind_group_layout_entries() -> BindGroupLayoutEntries<7> {
    // NVForever merged scene unpacking: the batch sets are read from a storage
    // array of jobs and a workgroup-to-job table instead of a uniform with a
    // dynamic offset per batch set.
    BindGroupLayoutEntries::sequential(
        ShaderStages::COMPUTE,
        (
            // @group(0) @binding(0) var<storage> jobs:
            // array<SceneUnpackingJob>;
            storage_buffer_read_only::<GpuSceneUnpackingJob>(false),
            // @group(0) @binding(1) var<storage> workgroup_jobs: array<u32>;
            storage_buffer_read_only::<u32>(false),
            // @group(0) @binding(2) var<storage> binned_mesh_instances:
            // array<BinnedMeshInstance>;
            storage_buffer_read_only::<GpuRenderBinnedMeshInstance>(false),
            // @group(0) @binding(3) var<storage, read_write>
            // preprocess_work_items: array<PreprocessWorkItem>;
            storage_buffer::<PreprocessWorkItem>(false),
            // @group(0) @binding(4) var<storage> bin_metadata:
            // array<GpuBinMetadata>;
            storage_buffer_read_only::<GpuBinMetadata>(false),
            // @group(0) @binding(5) var<storage>
            // bin_index_to_bin_metadata_index: array<u32>;
            storage_buffer_read_only::<u32>(false),
            // @binding(6) is included only for packed offsets.
            storage_buffer::<IndirectParametersMetadata>(false),
        ),
    )
}

/// Creates and returns bind group layout entries for the GPU uniform allocation
/// shader (`allocate_uniforms`).
fn uniform_allocation_bind_group_layout_entries() -> BindGroupLayoutEntries<5> {
    BindGroupLayoutEntries::sequential(
        ShaderStages::COMPUTE,
        (
            // @group(0) @binding(0) var<storage> jobs:
            // array<SceneUnpackingJob>;
            storage_buffer_read_only::<GpuSceneUnpackingJob>(false),
            // @group(0) @binding(1) var<storage> workgroup_jobs: array<u32>;
            storage_buffer_read_only::<u32>(false),
            // @group(0) @binding(2) var<storage> bin_metadata: array<BinMetadata>;
            storage_buffer_read_only::<GpuBinMetadata>(false),
            // @group(0) @binding(3) var<storage, read_write>
            // indirect_parameters_metadata: array<IndirectParametersMetadata>;
            storage_buffer::<IndirectParametersMetadata>(false),
            // @group(0) @binding(4) var<storage, read_write> fan_buffer:
            // array<u32>;
            storage_buffer::<u32>(false),
        ),
    )
}

/// A system that specializes the pipelines relating to mesh preprocessing if
/// necessary.
///
/// These pipelines include those corresponding to the mesh preprocessing shader
/// itself, in addition to those corresponding to the indirect batch set
/// resetting shader, the indirect parameters building shader, and the bin
/// unpacking shader.
pub fn prepare_preprocess_pipelines(
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
    mut specialized_preprocess_pipelines: ResMut<SpecializedComputePipelines<PreprocessPipeline>>,
    mut specialized_reset_indirect_batch_sets_pipelines: ResMut<
        SpecializedComputePipelines<ResetIndirectBatchSetsPipeline>,
    >,
    mut specialized_build_indirect_parameters_pipelines: ResMut<
        SpecializedComputePipelines<BuildIndirectParametersPipeline>,
    >,
    mut specialized_bin_unpacking_pipelines: ResMut<
        SpecializedComputePipelines<BinUnpackingPipeline>,
    >,
    mut specialized_uniform_allocation_local_scan_pipelines: ResMut<
        SpecializedComputePipelines<UniformAllocationLocalScanPipeline>,
    >,
    mut specialized_uniform_allocation_global_scan_pipelines: ResMut<
        SpecializedComputePipelines<UniformAllocationGlobalScanPipeline>,
    >,
    mut specialized_uniform_allocation_fan_pipelines: ResMut<
        SpecializedComputePipelines<UniformAllocationFanPipeline>,
    >,
    preprocess_pipelines: ResMut<PreprocessPipelines>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
) {
    let preprocess_pipelines = preprocess_pipelines.into_inner();

    preprocess_pipelines.direct_preprocess.prepare(
        &pipeline_cache,
        &mut specialized_preprocess_pipelines,
        PreprocessPipelineKey::empty(),
    );
    preprocess_pipelines.gpu_frustum_culling_preprocess.prepare(
        &pipeline_cache,
        &mut specialized_preprocess_pipelines,
        PreprocessPipelineKey::FRUSTUM_CULLING,
    );

    if gpu_preprocessing_support.is_culling_supported() {
        preprocess_pipelines
            .early_gpu_occlusion_culling_preprocess
            .prepare(
                &pipeline_cache,
                &mut specialized_preprocess_pipelines,
                PreprocessPipelineKey::FRUSTUM_CULLING
                    | PreprocessPipelineKey::OCCLUSION_CULLING
                    | PreprocessPipelineKey::EARLY_PHASE,
            );
        preprocess_pipelines
            .late_gpu_occlusion_culling_preprocess
            .prepare(
                &pipeline_cache,
                &mut specialized_preprocess_pipelines,
                PreprocessPipelineKey::FRUSTUM_CULLING | PreprocessPipelineKey::OCCLUSION_CULLING,
            );
    }

    let mut build_indirect_parameters_pipeline_key = BuildIndirectParametersPipelineKey::empty();

    // If the GPU and driver support `multi_draw_indirect_count`, tell the
    // shader that.
    if render_device
        .wgpu_device()
        .features()
        .contains(WgpuFeatures::MULTI_DRAW_INDIRECT_COUNT)
    {
        build_indirect_parameters_pipeline_key
            .insert(BuildIndirectParametersPipelineKey::MULTI_DRAW_INDIRECT_COUNT_SUPPORTED);
    }

    preprocess_pipelines
        .gpu_frustum_culling_build_indexed_indirect_params
        .prepare(
            &pipeline_cache,
            &mut specialized_build_indirect_parameters_pipelines,
            build_indirect_parameters_pipeline_key | BuildIndirectParametersPipelineKey::INDEXED,
        );
    preprocess_pipelines
        .gpu_frustum_culling_build_non_indexed_indirect_params
        .prepare(
            &pipeline_cache,
            &mut specialized_build_indirect_parameters_pipelines,
            build_indirect_parameters_pipeline_key,
        );

    if !gpu_preprocessing_support.is_culling_supported() {
        return;
    }

    for (preprocess_phase_pipelines, build_indirect_parameters_phase_pipeline_key) in [
        (
            &mut preprocess_pipelines.early_phase,
            BuildIndirectParametersPipelineKey::EARLY_PHASE,
        ),
        (
            &mut preprocess_pipelines.late_phase,
            BuildIndirectParametersPipelineKey::LATE_PHASE,
        ),
        (
            &mut preprocess_pipelines.main_phase,
            BuildIndirectParametersPipelineKey::MAIN_PHASE,
        ),
    ] {
        preprocess_phase_pipelines
            .reset_indirect_batch_sets
            .prepare(
                &pipeline_cache,
                &mut specialized_reset_indirect_batch_sets_pipelines,
            );
        preprocess_phase_pipelines
            .gpu_occlusion_culling_build_indexed_indirect_params
            .prepare(
                &pipeline_cache,
                &mut specialized_build_indirect_parameters_pipelines,
                build_indirect_parameters_pipeline_key
                    | build_indirect_parameters_phase_pipeline_key
                    | BuildIndirectParametersPipelineKey::INDEXED
                    | BuildIndirectParametersPipelineKey::OCCLUSION_CULLING,
            );
        preprocess_phase_pipelines
            .gpu_occlusion_culling_build_non_indexed_indirect_params
            .prepare(
                &pipeline_cache,
                &mut specialized_build_indirect_parameters_pipelines,
                build_indirect_parameters_pipeline_key
                    | build_indirect_parameters_phase_pipeline_key
                    | BuildIndirectParametersPipelineKey::OCCLUSION_CULLING,
            );
    }

    // Prepare the bin unpacking compute pipeline.
    preprocess_pipelines
        .bin_unpacking
        .prepare(&pipeline_cache, &mut specialized_bin_unpacking_pipelines);

    // Prepare the uniform allocation compute pipeline.
    preprocess_pipelines.uniform_allocation.prepare(
        &pipeline_cache,
        &mut specialized_uniform_allocation_local_scan_pipelines,
        &mut specialized_uniform_allocation_global_scan_pipelines,
        &mut specialized_uniform_allocation_fan_pipelines,
    );
}

impl PreprocessPipeline {
    fn prepare(
        &mut self,
        pipeline_cache: &PipelineCache,
        pipelines: &mut SpecializedComputePipelines<PreprocessPipeline>,
        key: PreprocessPipelineKey,
    ) {
        if self.pipeline_id.is_some() {
            return;
        }

        let preprocess_pipeline_id = pipelines.specialize(pipeline_cache, self, key);
        self.pipeline_id = Some(preprocess_pipeline_id);
    }
}

impl SpecializedComputePipeline for ResetIndirectBatchSetsPipeline {
    type Key = ();

    fn specialize(&self, _: Self::Key) -> ComputePipelineDescriptor {
        ComputePipelineDescriptor {
            label: Some("reset indirect batch sets".into()),
            layout: vec![self.bind_group_layout.clone()],
            shader: self.shader.clone(),
            ..default()
        }
    }
}

impl SpecializedComputePipeline for BuildIndirectParametersPipeline {
    type Key = BuildIndirectParametersPipelineKey;

    fn specialize(&self, key: Self::Key) -> ComputePipelineDescriptor {
        let mut shader_defs = vec![];
        if key.contains(BuildIndirectParametersPipelineKey::INDEXED) {
            shader_defs.push("INDEXED".into());
        }
        if key.contains(BuildIndirectParametersPipelineKey::MULTI_DRAW_INDIRECT_COUNT_SUPPORTED) {
            shader_defs.push("MULTI_DRAW_INDIRECT_COUNT_SUPPORTED".into());
        }
        if key.contains(BuildIndirectParametersPipelineKey::OCCLUSION_CULLING) {
            shader_defs.push("OCCLUSION_CULLING".into());
        }
        if key.contains(BuildIndirectParametersPipelineKey::EARLY_PHASE) {
            shader_defs.push("EARLY_PHASE".into());
        }
        if key.contains(BuildIndirectParametersPipelineKey::LATE_PHASE) {
            shader_defs.push("LATE_PHASE".into());
        }
        if key.contains(BuildIndirectParametersPipelineKey::MAIN_PHASE) {
            shader_defs.push("MAIN_PHASE".into());
        }

        let label = format!(
            "{} build {}indexed indirect parameters",
            if !key.contains(BuildIndirectParametersPipelineKey::OCCLUSION_CULLING) {
                "frustum culling"
            } else if key.contains(BuildIndirectParametersPipelineKey::EARLY_PHASE) {
                "early occlusion culling"
            } else if key.contains(BuildIndirectParametersPipelineKey::LATE_PHASE) {
                "late occlusion culling"
            } else {
                "main occlusion culling"
            },
            if key.contains(BuildIndirectParametersPipelineKey::INDEXED) {
                ""
            } else {
                "non-"
            }
        );

        ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![self.bind_group_layout.clone()],
            shader: self.shader.clone(),
            shader_defs,
            ..default()
        }
    }
}

impl SpecializedComputePipeline for BinUnpackingPipeline {
    type Key = ();

    fn specialize(&self, _: Self::Key) -> ComputePipelineDescriptor {
        ComputePipelineDescriptor {
            label: Some("bin unpacking".into()),
            layout: vec![self.bind_group_layout.clone()],
            shader: self.shader.clone(),
            shader_defs: if nvf_packed_bins() {
                vec!["NVF_PACKED_BINS".into()]
            } else {
                vec![]
            },
            ..default()
        }
    }
}

impl SpecializedComputePipeline for UniformAllocationLocalScanPipeline {
    type Key = ();

    fn specialize(&self, _: Self::Key) -> ComputePipelineDescriptor {
        ComputePipelineDescriptor {
            label: Some("uniform allocation, local scan".into()),
            layout: vec![self.bind_group_layout.clone()],
            shader: self.shader.clone(),
            shader_defs: vec![],
            entry_point: Some("allocate_local_scan".into()),
            ..Default::default()
        }
    }
}

impl SpecializedComputePipeline for UniformAllocationGlobalScanPipeline {
    type Key = ();

    fn specialize(&self, _: Self::Key) -> ComputePipelineDescriptor {
        ComputePipelineDescriptor {
            label: Some("uniform allocation, global scan".into()),
            layout: vec![self.bind_group_layout.clone()],
            shader: self.shader.clone(),
            shader_defs: vec![],
            entry_point: Some("allocate_global_scan".into()),
            ..Default::default()
        }
    }
}

impl SpecializedComputePipeline for UniformAllocationFanPipeline {
    type Key = ();

    fn specialize(&self, _: Self::Key) -> ComputePipelineDescriptor {
        ComputePipelineDescriptor {
            label: Some("uniform allocation, fan".into()),
            layout: vec![self.bind_group_layout.clone()],
            shader: self.shader.clone(),
            shader_defs: vec![],
            entry_point: Some("allocate_fan".into()),
            ..Default::default()
        }
    }
}

impl ResetIndirectBatchSetsPipeline {
    fn prepare(
        &mut self,
        pipeline_cache: &PipelineCache,
        pipelines: &mut SpecializedComputePipelines<ResetIndirectBatchSetsPipeline>,
    ) {
        if self.pipeline_id.is_some() {
            return;
        }

        let reset_indirect_batch_sets_pipeline_id = pipelines.specialize(pipeline_cache, self, ());
        self.pipeline_id = Some(reset_indirect_batch_sets_pipeline_id);
    }
}

impl BuildIndirectParametersPipeline {
    fn prepare(
        &mut self,
        pipeline_cache: &PipelineCache,
        pipelines: &mut SpecializedComputePipelines<BuildIndirectParametersPipeline>,
        key: BuildIndirectParametersPipelineKey,
    ) {
        if self.pipeline_id.is_some() {
            return;
        }

        let build_indirect_parameters_pipeline_id = pipelines.specialize(pipeline_cache, self, key);
        self.pipeline_id = Some(build_indirect_parameters_pipeline_id);
    }
}

impl BinUnpackingPipeline {
    /// Specializes a single pipeline for the bin unpacking shader.
    fn prepare(
        &mut self,
        pipeline_cache: &PipelineCache,
        pipelines: &mut SpecializedComputePipelines<BinUnpackingPipeline>,
    ) {
        if self.pipeline_id.is_some() {
            return;
        }

        let bin_unpacking_pipeline_id = pipelines.specialize(pipeline_cache, self, ());
        self.pipeline_id = Some(bin_unpacking_pipeline_id);
    }
}

impl UniformAllocationPipelines {
    /// Specializes all three pipelines that use the uniform allocation shader.
    fn prepare(
        &mut self,
        pipeline_cache: &PipelineCache,
        uniform_allocation_local_scan_pipelines: &mut SpecializedComputePipelines<
            UniformAllocationLocalScanPipeline,
        >,
        uniform_allocation_global_scan_pipelines: &mut SpecializedComputePipelines<
            UniformAllocationGlobalScanPipeline,
        >,
        uniform_allocation_fan_pipelines: &mut SpecializedComputePipelines<
            UniformAllocationFanPipeline,
        >,
    ) {
        if self.local_scan.pipeline_id_local_scan.is_none() {
            self.local_scan.pipeline_id_local_scan =
                Some(uniform_allocation_local_scan_pipelines.specialize(
                    pipeline_cache,
                    &self.local_scan,
                    (),
                ));
        }

        if self.global_scan.pipeline_id_global_scan.is_none() {
            self.global_scan.pipeline_id_global_scan =
                Some(uniform_allocation_global_scan_pipelines.specialize(
                    pipeline_cache,
                    &self.global_scan,
                    (),
                ));
        }

        if self.fan.pipeline_id_fan.is_none() {
            self.fan.pipeline_id_fan =
                Some(uniform_allocation_fan_pipelines.specialize(pipeline_cache, &self.fan, ()));
        }
    }
}

/// Bevy resource IDs are globally unique and do not require owning raw GPU handles.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PreprocessResourceId {
    Buffer(BufferId),
    TextureView(TextureViewId),
}

#[derive(PartialEq, Eq, Hash)]
struct PreprocessBindGroupKey {
    layout: BindGroupLayoutId,
    entries: SmallVec<[(u32, PreprocessResourceId, u64, Option<NonZeroU64>); 16]>,
}

/// Caches mesh preprocessing and indirect-parameter bind groups between frames.
///
/// Cached groups keep their bound GPU resources alive. Replaced resources can
/// therefore remain alive until eviction after two unused frames.
#[derive(Default)]
pub struct PreprocessBindGroupCache {
    entries: HashMap<PreprocessBindGroupKey, (BindGroup, u8)>,
}

impl PreprocessBindGroupCache {
    fn begin_frame(&mut self) {
        for (_, age) in self.entries.values_mut() {
            *age = age.saturating_add(1);
        }
    }

    fn finish_frame(&mut self) {
        // Phase buffers alternate, so retain groups through one unused frame.
        self.entries.retain(|_, (_, age)| *age < 2);
    }

    fn get_or_create(
        &mut self,
        device: &RenderDevice,
        label: &str,
        layout: &BindGroupLayout,
        resource_ids: &[PreprocessResourceId],
        entries: &[BindGroupEntry<'_>],
    ) -> BindGroup {
        // IDs are gathered alongside the entries, before Bevy handles are
        // converted to wgpu bindings. Ranges still come from the actual entries.
        assert_eq!(resource_ids.len(), entries.len());
        let bindings = entries
            .iter()
            .zip(resource_ids)
            .map(|(entry, &id)| {
                let (offset, size) = match (&entry.resource, id) {
                    (BindingResource::Buffer(binding), PreprocessResourceId::Buffer(_)) => {
                        (binding.offset, binding.size)
                    }
                    (BindingResource::TextureView(_), PreprocessResourceId::TextureView(_)) => {
                        (0, None)
                    }
                    // Other resource types are not used by these pipelines.
                    _ => return None,
                };
                Some((entry.binding, id, offset, size))
            })
            .collect::<Option<SmallVec<[_; 16]>>>();
        let Some(entries_key) = bindings else {
            return device.create_bind_group(label, layout, entries);
        };
        let key = PreprocessBindGroupKey {
            layout: layout.id(),
            entries: entries_key,
        };
        let (group, age) = self
            .entries
            .entry(key)
            .or_insert_with(|| (device.create_bind_group(label, layout, entries), 0));
        *age = 0;
        group.clone()
    }
}

/// A system that attaches buffers to bind groups for the variants of the
/// compute shaders relating to mesh preprocessing.
#[expect(
    clippy::too_many_arguments,
    reason = "it's a system that needs a lot of arguments"
)]
pub fn prepare_preprocess_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView)>,
    // NVForever stale unpacking bind groups: the light views not drawn this frame.
    nvf_held_views: Query<
        &LightEntity,
        Without<bevy_core_pipeline::schedule::RootNonCameraView>,
    >,
    view_depth_pyramids: Query<(&ViewDepthPyramid, &PreviousViewUniformOffset)>,
    (render_device, mut cache): (Res<RenderDevice>, Local<PreprocessBindGroupCache>),
    pipeline_cache: Res<PipelineCache>,
    batched_instance_buffers: Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>,
    indirect_parameters_buffers: Res<IndirectParametersBuffers>,
    indirect_parameters_build_jobs: Res<IndirectParametersBuildJobs>,
    scene_unpacking_buffers: Res<SceneUnpackingBuffers>,
    mesh_culling_data_buffer: Res<MeshCullingDataBuffer>,
    visibility_ranges: Res<RenderVisibilityRanges>,
    view_uniforms: Res<ViewUniforms>,
    previous_view_uniforms: Res<PreviousViewUniforms>,
    pipelines: Res<PreprocessPipelines>,
    // NVForever: the two in one parameter (a system takes sixteen at most).
    (mut bin_unpacking_bind_groups, mut uniform_allocation_bind_groups): (
        ResMut<BinUnpackingBindGroups>,
        ResMut<UniformAllocationBindGroups>,
    ),
) {
    cache.begin_frame();
    for groups in bin_unpacking_bind_groups.values_mut() {
        groups.indexed.clear();
        groups.non_indexed.clear();
        groups.indexed_cache.begin_frame();
        groups.non_indexed_cache.begin_frame();
    }
    for groups in uniform_allocation_bind_groups.values_mut() {
        groups.indexed.clear();
        groups.non_indexed.clear();
        groups.indexed_cache.begin_frame();
        groups.non_indexed_cache.begin_frame();
    }

    // Grab the `BatchedInstanceBuffers`.
    let BatchedInstanceBuffers {
        current_input_buffer: current_input_buffer_vec,
        previous_input_buffer: previous_input_buffer_vec,
        phase_instance_buffers,
    } = batched_instance_buffers.into_inner();

    let (Some(current_input_buffer), Some(previous_input_buffer)) = (
        current_input_buffer_vec.buffer().buffer(),
        previous_input_buffer_vec.buffer(),
    ) else {
        cache.entries.clear();
        bin_unpacking_bind_groups.clear();
        uniform_allocation_bind_groups.clear();
        return;
    };

    // Record whether we have any meshes that are to be drawn indirectly. If we
    // don't, then we can skip building indirect parameters.
    let mut any_indirect = false;

    // NVForever stale unpacking bind groups (2026-11-25, engine/vendor/README.md): a point
    // or spot light's shadow view that is not a root view is one the game holds this frame
    // (light.rs `HoldLightShadowMaps`: the view is kept, its map is not drawn). Nothing is
    // dispatched or drawn for it, so no bind groups are made for it either; upstream has no
    // such views.
    let nvf_held = |view_entity: Entity| {
        nvf_held_views.get(view_entity).is_ok_and(|light| {
            matches!(light, LightEntity::Point { .. } | LightEntity::Spot { .. })
        })
    };

    // Loop over each view.
    for (view_entity, view) in &views {
        if nvf_held(view_entity) {
            continue;
        }
        let mut bind_groups = TypeIdHashMap::default();

        // Loop over each phase.
        for (phase_type_id, phase_instance_buffers) in phase_instance_buffers {
            let UntypedPhaseBatchedInstanceBuffers {
                data_buffer: ref data_buffer_vec,
                ref work_item_buffers,
                ref late_indexed_indirect_parameters_buffer,
                ref late_non_indexed_indirect_parameters_buffer,
            } = *phase_instance_buffers;

            let Some(data_buffer) = data_buffer_vec.buffer() else {
                continue;
            };

            // Grab the indirect parameters buffers for this phase.
            let Some(phase_indirect_parameters_buffers) =
                indirect_parameters_buffers.get(phase_type_id)
            else {
                continue;
            };

            let Some(work_item_buffers) = work_item_buffers.get(&view.retained_view_entity) else {
                continue;
            };

            // Create the `PreprocessBindGroupBuilder`.
            let mut preprocess_bind_group_builder = PreprocessBindGroupBuilder {
                view: view_entity,
                cache: &mut cache,
                late_indexed_indirect_parameters_buffer,
                late_non_indexed_indirect_parameters_buffer,
                render_device: &render_device,
                pipeline_cache: &pipeline_cache,
                phase_indirect_parameters_buffers,
                mesh_culling_data_buffer: &mesh_culling_data_buffer,
                visibility_range_data_buffer: visibility_ranges.buffer(),
                view_uniforms: &view_uniforms,
                previous_view_uniforms: &previous_view_uniforms,
                pipelines: &pipelines,
                current_input_buffer,
                previous_input_buffer,
                data_buffer,
            };

            // Depending on the type of work items we have, construct the
            // appropriate bind groups.
            let (was_indirect, bind_group) = match *work_item_buffers {
                PreprocessWorkItemBuffers::Direct(ref work_item_buffer) => (
                    false,
                    preprocess_bind_group_builder
                        .create_direct_preprocess_bind_groups(work_item_buffer),
                ),

                PreprocessWorkItemBuffers::Indirect {
                    indexed: ref indexed_work_item_buffer,
                    non_indexed: ref non_indexed_work_item_buffer,
                    gpu_occlusion_culling: Some(ref gpu_occlusion_culling_work_item_buffers),
                } => (
                    true,
                    preprocess_bind_group_builder
                        .create_indirect_occlusion_culling_preprocess_bind_groups(
                            &view_depth_pyramids,
                            indexed_work_item_buffer,
                            non_indexed_work_item_buffer,
                            gpu_occlusion_culling_work_item_buffers,
                        ),
                ),

                PreprocessWorkItemBuffers::Indirect {
                    indexed: ref indexed_work_item_buffer,
                    non_indexed: ref non_indexed_work_item_buffer,
                    gpu_occlusion_culling: None,
                } => (
                    true,
                    preprocess_bind_group_builder
                        .create_indirect_frustum_culling_preprocess_bind_groups(
                            indexed_work_item_buffer,
                            non_indexed_work_item_buffer,
                        ),
                ),
            };

            // Write that bind group in.
            if let Some(bind_group) = bind_group {
                any_indirect = any_indirect || was_indirect;
                bind_groups.insert(*phase_type_id, bind_group);
            }
        }

        // Save the bind groups.
        commands
            .entity(view_entity)
            .insert(PreprocessBindGroups(bind_groups));
    }

    // Now, if there were any indirect draw commands, create the bind groups for
    // the indirect parameters building shader.
    if any_indirect {
        create_build_indirect_parameters_bind_groups(
            &mut commands,
            &mut cache,
            &render_device,
            &pipeline_cache,
            &pipelines,
            current_input_buffer,
            &indirect_parameters_buffers,
            &indirect_parameters_build_jobs,
        );
    }

    // (NVForever stale unpacking bind groups: the entries of views no longer there, and of
    // the held light views skipped below, go with the tables' own sweep at the end, which
    // drops every entry no bind group was made for this frame.)

    // Create the bind groups we'll need for each dispatch of the bin unpacking
    // (`unpack_bins`) and uniform allocation (`allocate_uniforms`) shaders.
    for (view_entity, view) in &views {
        if nvf_held(view_entity) {
            continue;
        }
        create_bin_unpacking_bind_groups(
            &mut bin_unpacking_bind_groups,
            &render_device,
            &pipeline_cache,
            &pipelines,
            &indirect_parameters_buffers,
            phase_instance_buffers,
            &scene_unpacking_buffers,
            &view.retained_view_entity,
        );
        create_uniform_allocation_bind_groups(
            &mut uniform_allocation_bind_groups,
            &render_device,
            &pipeline_cache,
            &pipelines,
            &indirect_parameters_buffers,
            &scene_unpacking_buffers,
            &view.retained_view_entity,
        );
    }
    bin_unpacking_bind_groups.retain(|_, groups| {
        groups.indexed_cache.finish_frame();
        groups.non_indexed_cache.finish_frame();
        !groups.indexed.is_empty() || !groups.non_indexed.is_empty()
    });
    uniform_allocation_bind_groups.retain(|_, groups| {
        groups.indexed_cache.finish_frame();
        groups.non_indexed_cache.finish_frame();
        !groups.indexed.is_empty() || !groups.non_indexed.is_empty()
    });
    cache.finish_frame();
}

/// A temporary structure that stores all the information needed to construct
/// bind groups for the mesh preprocessing shader.
struct PreprocessBindGroupBuilder<'a> {
    cache: &'a mut PreprocessBindGroupCache,
    /// The render-world entity corresponding to the current view.
    view: Entity,
    /// The indirect compute dispatch parameters buffer for indexed meshes in
    /// the late prepass.
    late_indexed_indirect_parameters_buffer:
        &'a RawBufferVec<LatePreprocessWorkItemIndirectParameters>,
    /// The indirect compute dispatch parameters buffer for non-indexed meshes
    /// in the late prepass.
    late_non_indexed_indirect_parameters_buffer:
        &'a RawBufferVec<LatePreprocessWorkItemIndirectParameters>,
    /// The device.
    render_device: &'a RenderDevice,
    /// The pipeline cache
    pipeline_cache: &'a PipelineCache,
    /// The buffers that store indirect draw parameters.
    phase_indirect_parameters_buffers: &'a UntypedPhaseIndirectParametersBuffers,
    /// The GPU buffer that stores the information needed to cull each mesh.
    mesh_culling_data_buffer: &'a MeshCullingDataBuffer,
    /// The device buffer that stores the information needed to process
    /// visibility ranges on the GPU.
    visibility_range_data_buffer: &'a BufferVec<Vec4>,
    /// The GPU buffer that stores information about the view.
    view_uniforms: &'a ViewUniforms,
    /// The GPU buffer that stores information about the view from last frame.
    previous_view_uniforms: &'a PreviousViewUniforms,
    /// The pipelines for the mesh preprocessing shader.
    pipelines: &'a PreprocessPipelines,
    /// The GPU buffer containing the list of [`MeshInputUniform`]s for the
    /// current frame.
    current_input_buffer: &'a Buffer,
    /// The GPU buffer containing the list of [`MeshInputUniform`]s for the
    /// previous frame.
    previous_input_buffer: &'a Buffer,
    /// The GPU buffer containing the list of [`MeshUniform`]s for the current
    /// frame.
    ///
    /// This is the buffer containing the mesh's final transforms that the
    /// shaders will write to.
    data_buffer: &'a Buffer,
}

impl<'a> PreprocessBindGroupBuilder<'a> {
    /// Creates the bind groups for mesh preprocessing when GPU frustum culling
    /// and GPU occlusion culling are both disabled.
    fn create_direct_preprocess_bind_groups(
        &mut self,
        work_item_buffer: &RawBufferVec<PreprocessWorkItem>,
    ) -> Option<PhasePreprocessBindGroups> {
        // Don't use `as_entire_binding()` here; the shader reads the array
        // length and the underlying buffer may be longer than the actual size
        // of the vector.
        let work_item_buffer_size = NonZero::<u64>::try_from(
            work_item_buffer.len() as u64 * u64::from(PreprocessWorkItem::min_size()),
        )
        .ok();

        Some(PhasePreprocessBindGroups::Direct(
            self.cache.get_or_create(
                self.render_device,
                "preprocess_direct_bind_group",
                &self
                    .pipeline_cache
                    .get_bind_group_layout(&self.pipelines.direct_preprocess.bind_group_layout),
                &[
                    PreprocessResourceId::Buffer(self.view_uniforms.uniforms.buffer()?.id()),
                    PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                    PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                    PreprocessResourceId::Buffer(work_item_buffer.buffer()?.id()),
                    PreprocessResourceId::Buffer(self.data_buffer.id()),
                ],
                &BindGroupEntries::with_indices((
                    (0, self.view_uniforms.uniforms.binding()?),
                    (3, self.current_input_buffer.as_entire_binding()),
                    (4, self.previous_input_buffer.as_entire_binding()),
                    (
                        5,
                        BindingResource::Buffer(BufferBinding {
                            buffer: work_item_buffer.buffer()?,
                            offset: 0,
                            size: work_item_buffer_size,
                        }),
                    ),
                    (6, self.data_buffer.as_entire_binding()),
                )),
            ),
        ))
    }

    /// Creates the bind groups for mesh preprocessing when GPU occlusion
    /// culling is enabled.
    fn create_indirect_occlusion_culling_preprocess_bind_groups(
        &mut self,
        view_depth_pyramids: &Query<(&ViewDepthPyramid, &PreviousViewUniformOffset)>,
        indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
        non_indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
        gpu_occlusion_culling_work_item_buffers: &GpuOcclusionCullingWorkItemBuffers,
    ) -> Option<PhasePreprocessBindGroups> {
        let GpuOcclusionCullingWorkItemBuffers {
            late_indexed: ref late_indexed_work_item_buffer,
            late_non_indexed: ref late_non_indexed_work_item_buffer,
            ..
        } = *gpu_occlusion_culling_work_item_buffers;

        let (view_depth_pyramid, previous_view_uniform_offset) =
            view_depth_pyramids.get(self.view).ok()?;

        Some(PhasePreprocessBindGroups::IndirectOcclusionCulling {
            early_indexed: self.create_indirect_occlusion_culling_early_indexed_bind_group(
                view_depth_pyramid,
                previous_view_uniform_offset,
                indexed_work_item_buffer,
                late_indexed_work_item_buffer,
            ),

            early_non_indexed: self.create_indirect_occlusion_culling_early_non_indexed_bind_group(
                view_depth_pyramid,
                previous_view_uniform_offset,
                non_indexed_work_item_buffer,
                late_non_indexed_work_item_buffer,
            ),

            late_indexed: self.create_indirect_occlusion_culling_late_indexed_bind_group(
                view_depth_pyramid,
                previous_view_uniform_offset,
                late_indexed_work_item_buffer,
            ),

            late_non_indexed: self.create_indirect_occlusion_culling_late_non_indexed_bind_group(
                view_depth_pyramid,
                previous_view_uniform_offset,
                late_non_indexed_work_item_buffer,
            ),
        })
    }

    /// Creates the bind group for the first phase of mesh preprocessing of
    /// indexed meshes when GPU occlusion culling is enabled.
    fn create_indirect_occlusion_culling_early_indexed_bind_group(
        &mut self,
        view_depth_pyramid: &ViewDepthPyramid,
        previous_view_uniform_offset: &PreviousViewUniformOffset,
        indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
        late_indexed_work_item_buffer: &UninitBufferVec<PreprocessWorkItem>,
    ) -> Option<BindGroup> {
        let mesh_culling_data_buffer = self.mesh_culling_data_buffer.buffer()?;
        let visibility_range_binding = self.visibility_range_data_buffer.binding()?;
        let view_uniforms_binding = self.view_uniforms.uniforms.binding()?;
        let previous_view_buffer = self.previous_view_uniforms.uniforms.buffer()?;

        match (
            self.phase_indirect_parameters_buffers
                .indexed
                .metadata_buffer(),
            indexed_work_item_buffer.buffer(),
            late_indexed_work_item_buffer.buffer(),
            self.late_indexed_indirect_parameters_buffer.buffer(),
        ) {
            (
                Some(indexed_metadata_buffer),
                Some(indexed_work_item_gpu_buffer),
                Some(late_indexed_work_item_gpu_buffer),
                Some(late_indexed_indirect_parameters_buffer),
            ) => {
                // Don't use `as_entire_binding()` here; the shader reads the array
                // length and the underlying buffer may be longer than the actual size
                // of the vector.
                let indexed_work_item_buffer_size = NonZero::<u64>::try_from(
                    indexed_work_item_buffer.len() as u64
                        * u64::from(PreprocessWorkItem::min_size()),
                )
                .ok();

                Some(
                    self.cache.get_or_create(
                        self.render_device,
                        "preprocess_early_indexed_gpu_occlusion_culling_bind_group",
                        &self.pipeline_cache.get_bind_group_layout(
                            &self
                                .pipelines
                                .early_gpu_occlusion_culling_preprocess
                                .bind_group_layout,
                        ),
                        &[
                            PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                            PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                            PreprocessResourceId::Buffer(indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(self.data_buffer.id()),
                            PreprocessResourceId::Buffer(indexed_metadata_buffer.id()),
                            PreprocessResourceId::Buffer(mesh_culling_data_buffer.id()),
                            PreprocessResourceId::Buffer(
                                self.visibility_range_data_buffer.buffer()?.id(),
                            ),
                            PreprocessResourceId::Buffer(
                                self.view_uniforms.uniforms.buffer()?.id(),
                            ),
                            PreprocessResourceId::TextureView(view_depth_pyramid.all_mips.id()),
                            PreprocessResourceId::Buffer(previous_view_buffer.id()),
                            PreprocessResourceId::Buffer(late_indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(
                                late_indexed_indirect_parameters_buffer.id(),
                            ),
                        ],
                        &BindGroupEntries::with_indices((
                            // @group(0) @binding(3) var<storage> current_input:
                            // array<MeshInput>;
                            (3, self.current_input_buffer.as_entire_binding()),
                            // @group(0) @binding(4) var<storage>
                            // previous_input: array<MeshInput>;
                            (4, self.previous_input_buffer.as_entire_binding()),
                            // @group(0) @binding(5) var<storage> work_items:
                            // array<PreprocessWorkItem>;
                            (
                                5,
                                BindingResource::Buffer(BufferBinding {
                                    buffer: indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: indexed_work_item_buffer_size,
                                }),
                            ),
                            // @group(0) @binding(6) var<storage, read_write>
                            // output: array<Mesh>;
                            (6, self.data_buffer.as_entire_binding()),
                            // @group(0) @binding(7) var<storage>
                            // indirect_parameters_metadata:
                            // array<IndirectParametersMetadata>;
                            (7, indexed_metadata_buffer.as_entire_binding()),
                            // @group(0) @binding(9) var<storage>
                            // mesh_culling_data: array<MeshCullingData>;
                            (9, mesh_culling_data_buffer.as_entire_binding()),
                            // @group(0) @binding(10) var<storage>
                            // visibility_ranges: array<vec4<f32>>;
                            (10, visibility_range_binding.clone()),
                            // @group(0) @binding(0) var<uniform> view: View;
                            (0, view_uniforms_binding.clone()),
                            // @group(0) @binding(11) var depth_pyramid:
                            // texture_2d<f32>;
                            (11, &view_depth_pyramid.all_mips),
                            // @group(0) @binding(2) var<uniform>
                            // previous_view_uniforms: PreviousViewUniforms;
                            (
                                2,
                                BufferBinding {
                                    buffer: previous_view_buffer,
                                    offset: previous_view_uniform_offset.offset as u64,
                                    size: NonZeroU64::new(size_of::<PreviousViewData>() as u64),
                                },
                            ),
                            // @group(0) @binding(12) var<storage, read_write>
                            // late_preprocess_work_items:
                            // array<PreprocessWorkItem>;
                            (
                                12,
                                BufferBinding {
                                    buffer: late_indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: indexed_work_item_buffer_size,
                                },
                            ),
                            // @group(0) @binding(13) var<storage, read_write>
                            // late_preprocess_work_item_indirect_parameters:
                            // array<LatePreprocessWorkItemIndirectParameters>;
                            (
                                13,
                                BufferBinding {
                                    buffer: late_indexed_indirect_parameters_buffer,
                                    offset: 0,
                                    size: NonZeroU64::new(
                                        late_indexed_indirect_parameters_buffer.size(),
                                    ),
                                },
                            ),
                        )),
                    ),
                )
            }
            _ => None,
        }
    }

    /// Creates the bind group for the first phase of mesh preprocessing of
    /// non-indexed meshes when GPU occlusion culling is enabled.
    fn create_indirect_occlusion_culling_early_non_indexed_bind_group(
        &mut self,
        view_depth_pyramid: &ViewDepthPyramid,
        previous_view_uniform_offset: &PreviousViewUniformOffset,
        non_indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
        late_non_indexed_work_item_buffer: &UninitBufferVec<PreprocessWorkItem>,
    ) -> Option<BindGroup> {
        let mesh_culling_data_buffer = self.mesh_culling_data_buffer.buffer()?;
        let visibility_range_binding = self.visibility_range_data_buffer.binding()?;
        let view_uniforms_binding = self.view_uniforms.uniforms.binding()?;
        let previous_view_buffer = self.previous_view_uniforms.uniforms.buffer()?;

        match (
            self.phase_indirect_parameters_buffers
                .non_indexed
                .metadata_buffer(),
            non_indexed_work_item_buffer.buffer(),
            late_non_indexed_work_item_buffer.buffer(),
            self.late_non_indexed_indirect_parameters_buffer.buffer(),
        ) {
            (
                Some(non_indexed_metadata_buffer),
                Some(non_indexed_work_item_gpu_buffer),
                Some(late_non_indexed_work_item_buffer),
                Some(late_non_indexed_indirect_parameters_buffer),
            ) => {
                // Don't use `as_entire_binding()` here; the shader reads the array
                // length and the underlying buffer may be longer than the actual size
                // of the vector.
                let non_indexed_work_item_buffer_size = NonZero::<u64>::try_from(
                    non_indexed_work_item_buffer.len() as u64
                        * u64::from(PreprocessWorkItem::min_size()),
                )
                .ok();

                Some(
                    self.cache.get_or_create(
                        self.render_device,
                        "preprocess_early_non_indexed_gpu_occlusion_culling_bind_group",
                        &self.pipeline_cache.get_bind_group_layout(
                            &self
                                .pipelines
                                .early_gpu_occlusion_culling_preprocess
                                .bind_group_layout,
                        ),
                        &[
                            PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                            PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                            PreprocessResourceId::Buffer(non_indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(self.data_buffer.id()),
                            PreprocessResourceId::Buffer(non_indexed_metadata_buffer.id()),
                            PreprocessResourceId::Buffer(mesh_culling_data_buffer.id()),
                            PreprocessResourceId::Buffer(
                                self.visibility_range_data_buffer.buffer()?.id(),
                            ),
                            PreprocessResourceId::Buffer(
                                self.view_uniforms.uniforms.buffer()?.id(),
                            ),
                            PreprocessResourceId::TextureView(view_depth_pyramid.all_mips.id()),
                            PreprocessResourceId::Buffer(previous_view_buffer.id()),
                            PreprocessResourceId::Buffer(late_non_indexed_work_item_buffer.id()),
                            PreprocessResourceId::Buffer(
                                late_non_indexed_indirect_parameters_buffer.id(),
                            ),
                        ],
                        &BindGroupEntries::with_indices((
                            // @group(0) @binding(3) var<storage> current_input:
                            // array<MeshInput>;
                            (3, self.current_input_buffer.as_entire_binding()),
                            // @group(0) @binding(4) var<storage>
                            // previous_input: array<MeshInput>;
                            (4, self.previous_input_buffer.as_entire_binding()),
                            // @group(0) @binding(5) var<storage> work_items:
                            // array<PreprocessWorkItem>;
                            (
                                5,
                                BindingResource::Buffer(BufferBinding {
                                    buffer: non_indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: non_indexed_work_item_buffer_size,
                                }),
                            ),
                            (6, self.data_buffer.as_entire_binding()),
                            // @group(0) @binding(7) var<storage>
                            // indirect_parameters_metadata:
                            // array<IndirectParametersMetadata>;
                            (7, non_indexed_metadata_buffer.as_entire_binding()),
                            // @group(0) @binding(9) var<storage>
                            // mesh_culling_data: array<MeshCullingData>;
                            (9, mesh_culling_data_buffer.as_entire_binding()),
                            // @group(0) @binding(10) var<storage>
                            // visibility_ranges: array<vec4<f32>>;
                            (10, visibility_range_binding.clone()),
                            // @group(0) @binding(0) var<uniform> view: View;
                            (0, view_uniforms_binding.clone()),
                            // @group(0) @binding(11) var depth_pyramid:
                            // texture_2d<f32>;
                            (11, &view_depth_pyramid.all_mips),
                            // @group(0) @binding(2) var<uniform>
                            // previous_view_uniforms: PreviousViewUniforms;
                            (
                                2,
                                BufferBinding {
                                    buffer: previous_view_buffer,
                                    offset: previous_view_uniform_offset.offset as u64,
                                    size: NonZeroU64::new(size_of::<PreviousViewData>() as u64),
                                },
                            ),
                            // @group(0) @binding(12) var<storage, read_write>
                            // late_preprocess_work_items:
                            // array<PreprocessWorkItem>;
                            (
                                12,
                                BufferBinding {
                                    buffer: late_non_indexed_work_item_buffer,
                                    offset: 0,
                                    size: non_indexed_work_item_buffer_size,
                                },
                            ),
                            // @group(0) @binding(13) var<storage, read_write>
                            // late_preprocess_work_item_indirect_parameters:
                            // array<LatePreprocessWorkItemIndirectParameters>;
                            (
                                13,
                                BufferBinding {
                                    buffer: late_non_indexed_indirect_parameters_buffer,
                                    offset: 0,
                                    size: NonZeroU64::new(
                                        late_non_indexed_indirect_parameters_buffer.size(),
                                    ),
                                },
                            ),
                        )),
                    ),
                )
            }
            _ => None,
        }
    }

    /// Creates the bind group for the second phase of mesh preprocessing of
    /// indexed meshes when GPU occlusion culling is enabled.
    fn create_indirect_occlusion_culling_late_indexed_bind_group(
        &mut self,
        view_depth_pyramid: &ViewDepthPyramid,
        previous_view_uniform_offset: &PreviousViewUniformOffset,
        late_indexed_work_item_buffer: &UninitBufferVec<PreprocessWorkItem>,
    ) -> Option<BindGroup> {
        let mesh_culling_data_buffer = self.mesh_culling_data_buffer.buffer()?;
        let visibility_range_binding = self.visibility_range_data_buffer.binding()?;
        let view_uniforms_binding = self.view_uniforms.uniforms.binding()?;
        let previous_view_buffer = self.previous_view_uniforms.uniforms.buffer()?;

        match (
            self.phase_indirect_parameters_buffers
                .indexed
                .metadata_buffer(),
            late_indexed_work_item_buffer.buffer(),
            self.late_indexed_indirect_parameters_buffer.buffer(),
        ) {
            (
                Some(indexed_metadata_buffer),
                Some(late_indexed_work_item_gpu_buffer),
                Some(late_indexed_indirect_parameters_buffer),
            ) => {
                // Don't use `as_entire_binding()` here; the shader reads the array
                // length and the underlying buffer may be longer than the actual size
                // of the vector.
                let late_indexed_work_item_buffer_size = NonZero::<u64>::try_from(
                    late_indexed_work_item_buffer.len() as u64
                        * u64::from(PreprocessWorkItem::min_size()),
                )
                .ok();

                Some(
                    self.cache.get_or_create(
                        self.render_device,
                        "preprocess_late_indexed_gpu_occlusion_culling_bind_group",
                        &self.pipeline_cache.get_bind_group_layout(
                            &self
                                .pipelines
                                .late_gpu_occlusion_culling_preprocess
                                .bind_group_layout,
                        ),
                        &[
                            PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                            PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                            PreprocessResourceId::Buffer(late_indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(self.data_buffer.id()),
                            PreprocessResourceId::Buffer(indexed_metadata_buffer.id()),
                            PreprocessResourceId::Buffer(mesh_culling_data_buffer.id()),
                            PreprocessResourceId::Buffer(
                                self.visibility_range_data_buffer.buffer()?.id(),
                            ),
                            PreprocessResourceId::Buffer(
                                self.view_uniforms.uniforms.buffer()?.id(),
                            ),
                            PreprocessResourceId::TextureView(view_depth_pyramid.all_mips.id()),
                            PreprocessResourceId::Buffer(previous_view_buffer.id()),
                            PreprocessResourceId::Buffer(
                                late_indexed_indirect_parameters_buffer.id(),
                            ),
                        ],
                        &BindGroupEntries::with_indices((
                            // @group(0) @binding(3) var<storage> current_input:
                            // array<MeshInput>;
                            (3, self.current_input_buffer.as_entire_binding()),
                            // @group(0) @binding(4) var<storage>
                            // previous_input: array<MeshInput>;
                            (4, self.previous_input_buffer.as_entire_binding()),
                            // @group(0) @binding(5) var<storage> work_items:
                            // array<PreprocessWorkItem>;
                            (
                                5,
                                BindingResource::Buffer(BufferBinding {
                                    buffer: late_indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: late_indexed_work_item_buffer_size,
                                }),
                            ),
                            // @group(0) @binding(6) var<storage, read_write>
                            // output: array<Mesh>;
                            (6, self.data_buffer.as_entire_binding()),
                            // @group(0) @binding(7) var<storage>
                            // indirect_parameters_metadata:
                            // array<IndirectParametersMetadata>;
                            (7, indexed_metadata_buffer.as_entire_binding()),
                            // @group(0) @binding(9) var<storage>
                            // mesh_culling_data: array<MeshCullingData>;
                            (9, mesh_culling_data_buffer.as_entire_binding()),
                            // @group(0) @binding(10) var<storage>
                            // visibility_ranges: array<vec4<f32>>;
                            (10, visibility_range_binding.clone()),
                            // @group(0) @binding(0) var<uniform> view: View;
                            (0, view_uniforms_binding.clone()),
                            // @group(0) @binding(11) var depth_pyramid:
                            // texture_2d<f32>;
                            (11, &view_depth_pyramid.all_mips),
                            // @group(0) @binding(2) var<uniform>
                            // previous_view_uniforms: PreviousViewUniforms;
                            (
                                2,
                                BufferBinding {
                                    buffer: previous_view_buffer,
                                    offset: previous_view_uniform_offset.offset as u64,
                                    size: NonZeroU64::new(size_of::<PreviousViewData>() as u64),
                                },
                            ),
                            // @group(0) @binding(13) var<storage, read_write>
                            // late_preprocess_work_item_indirect_parameters:
                            // array<LatePreprocessWorkItemIndirectParameters>;
                            (
                                13,
                                BufferBinding {
                                    buffer: late_indexed_indirect_parameters_buffer,
                                    offset: 0,
                                    size: NonZeroU64::new(
                                        late_indexed_indirect_parameters_buffer.size(),
                                    ),
                                },
                            ),
                        )),
                    ),
                )
            }
            _ => None,
        }
    }

    /// Creates the bind group for the second phase of mesh preprocessing of
    /// non-indexed meshes when GPU occlusion culling is enabled.
    fn create_indirect_occlusion_culling_late_non_indexed_bind_group(
        &mut self,
        view_depth_pyramid: &ViewDepthPyramid,
        previous_view_uniform_offset: &PreviousViewUniformOffset,
        late_non_indexed_work_item_buffer: &UninitBufferVec<PreprocessWorkItem>,
    ) -> Option<BindGroup> {
        let mesh_culling_data_buffer = self.mesh_culling_data_buffer.buffer()?;
        let visibility_range_binding = self.visibility_range_data_buffer.binding()?;
        let view_uniforms_binding = self.view_uniforms.uniforms.binding()?;
        let previous_view_buffer = self.previous_view_uniforms.uniforms.buffer()?;

        match (
            self.phase_indirect_parameters_buffers
                .non_indexed
                .metadata_buffer(),
            late_non_indexed_work_item_buffer.buffer(),
            self.late_non_indexed_indirect_parameters_buffer.buffer(),
        ) {
            (
                Some(non_indexed_metadata_buffer),
                Some(non_indexed_work_item_gpu_buffer),
                Some(late_non_indexed_indirect_parameters_buffer),
            ) => {
                // Don't use `as_entire_binding()` here; the shader reads the array
                // length and the underlying buffer may be longer than the actual size
                // of the vector.
                let non_indexed_work_item_buffer_size = NonZero::<u64>::try_from(
                    late_non_indexed_work_item_buffer.len() as u64
                        * u64::from(PreprocessWorkItem::min_size()),
                )
                .ok();

                Some(
                    self.cache.get_or_create(
                        self.render_device,
                        "preprocess_late_non_indexed_gpu_occlusion_culling_bind_group",
                        &self.pipeline_cache.get_bind_group_layout(
                            &self
                                .pipelines
                                .late_gpu_occlusion_culling_preprocess
                                .bind_group_layout,
                        ),
                        &[
                            PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                            PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                            PreprocessResourceId::Buffer(non_indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(self.data_buffer.id()),
                            PreprocessResourceId::Buffer(non_indexed_metadata_buffer.id()),
                            PreprocessResourceId::Buffer(mesh_culling_data_buffer.id()),
                            PreprocessResourceId::Buffer(
                                self.visibility_range_data_buffer.buffer()?.id(),
                            ),
                            PreprocessResourceId::Buffer(
                                self.view_uniforms.uniforms.buffer()?.id(),
                            ),
                            PreprocessResourceId::TextureView(view_depth_pyramid.all_mips.id()),
                            PreprocessResourceId::Buffer(previous_view_buffer.id()),
                            PreprocessResourceId::Buffer(
                                late_non_indexed_indirect_parameters_buffer.id(),
                            ),
                        ],
                        &BindGroupEntries::with_indices((
                            // @group(0) @binding(3) var<storage> current_input:
                            // array<MeshInput>;
                            (3, self.current_input_buffer.as_entire_binding()),
                            // @group(0) @binding(4) var<storage>
                            // previous_input: array<MeshInput>;
                            (4, self.previous_input_buffer.as_entire_binding()),
                            // @group(0) @binding(5) var<storage> work_items:
                            // array<PreprocessWorkItem>;
                            (
                                5,
                                BindingResource::Buffer(BufferBinding {
                                    buffer: non_indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: non_indexed_work_item_buffer_size,
                                }),
                            ),
                            // @group(0) @binding(6) var<storage, read_write>
                            // output: array<Mesh>;
                            (6, self.data_buffer.as_entire_binding()),
                            // @group(0) @binding(7) var<storage>
                            // indirect_parameters_metadata:
                            // array<IndirectParametersMetadata>;
                            (7, non_indexed_metadata_buffer.as_entire_binding()),
                            // @group(0) @binding(9) var<storage>
                            // mesh_culling_data: array<MeshCullingData>;
                            (9, mesh_culling_data_buffer.as_entire_binding()),
                            // @group(0) @binding(10) var<storage>
                            // visibility_ranges: array<vec4<f32>>;
                            (10, visibility_range_binding.clone()),
                            // @group(0) @binding(0) var<uniform> view: View;
                            (0, view_uniforms_binding.clone()),
                            // @group(0) @binding(11) var depth_pyramid:
                            // texture_2d<f32>;
                            (11, &view_depth_pyramid.all_mips),
                            // @group(0) @binding(2) var<uniform>
                            // previous_view_uniforms: PreviousViewUniforms;
                            (
                                2,
                                BufferBinding {
                                    buffer: previous_view_buffer,
                                    offset: previous_view_uniform_offset.offset as u64,
                                    size: NonZeroU64::new(size_of::<PreviousViewData>() as u64),
                                },
                            ),
                            // @group(0) @binding(13) var<storage, read>
                            // late_preprocess_work_item_indirect_parameters:
                            // array<LatePreprocessWorkItemIndirectParameters>;
                            (
                                13,
                                BufferBinding {
                                    buffer: late_non_indexed_indirect_parameters_buffer,
                                    offset: 0,
                                    size: NonZeroU64::new(
                                        late_non_indexed_indirect_parameters_buffer.size(),
                                    ),
                                },
                            ),
                        )),
                    ),
                )
            }
            _ => None,
        }
    }

    /// Creates the bind groups for mesh preprocessing when GPU frustum culling
    /// is enabled, but GPU occlusion culling is disabled.
    fn create_indirect_frustum_culling_preprocess_bind_groups(
        &mut self,
        indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
        non_indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
    ) -> Option<PhasePreprocessBindGroups> {
        Some(PhasePreprocessBindGroups::IndirectFrustumCulling {
            indexed: self
                .create_indirect_frustum_culling_indexed_bind_group(indexed_work_item_buffer),
            non_indexed: self.create_indirect_frustum_culling_non_indexed_bind_group(
                non_indexed_work_item_buffer,
            ),
        })
    }

    /// Creates the bind group for mesh preprocessing of indexed meshes when GPU
    /// frustum culling is enabled, but GPU occlusion culling is disabled.
    fn create_indirect_frustum_culling_indexed_bind_group(
        &mut self,
        indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
    ) -> Option<BindGroup> {
        let mesh_culling_data_buffer = self.mesh_culling_data_buffer.buffer()?;
        let visibility_range_binding = self.visibility_range_data_buffer.binding()?;
        let view_uniforms_binding = self.view_uniforms.uniforms.binding()?;

        match (
            self.phase_indirect_parameters_buffers
                .indexed
                .metadata_buffer(),
            indexed_work_item_buffer.buffer(),
        ) {
            (Some(indexed_metadata_buffer), Some(indexed_work_item_gpu_buffer)) => {
                // Don't use `as_entire_binding()` here; the shader reads the array
                // length and the underlying buffer may be longer than the actual size
                // of the vector.
                let indexed_work_item_buffer_size = NonZero::<u64>::try_from(
                    indexed_work_item_buffer.len() as u64
                        * u64::from(PreprocessWorkItem::min_size()),
                )
                .ok();

                Some(
                    self.cache.get_or_create(
                        self.render_device,
                        "preprocess_gpu_indexed_frustum_culling_bind_group",
                        &self.pipeline_cache.get_bind_group_layout(
                            &self
                                .pipelines
                                .gpu_frustum_culling_preprocess
                                .bind_group_layout,
                        ),
                        &[
                            PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                            PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                            PreprocessResourceId::Buffer(indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(self.data_buffer.id()),
                            PreprocessResourceId::Buffer(indexed_metadata_buffer.id()),
                            PreprocessResourceId::Buffer(mesh_culling_data_buffer.id()),
                            PreprocessResourceId::Buffer(
                                self.visibility_range_data_buffer.buffer()?.id(),
                            ),
                            PreprocessResourceId::Buffer(
                                self.view_uniforms.uniforms.buffer()?.id(),
                            ),
                        ],
                        &BindGroupEntries::with_indices((
                            (3, self.current_input_buffer.as_entire_binding()),
                            (4, self.previous_input_buffer.as_entire_binding()),
                            (
                                5,
                                BindingResource::Buffer(BufferBinding {
                                    buffer: indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: indexed_work_item_buffer_size,
                                }),
                            ),
                            (6, self.data_buffer.as_entire_binding()),
                            (7, indexed_metadata_buffer.as_entire_binding()),
                            (9, mesh_culling_data_buffer.as_entire_binding()),
                            (10, visibility_range_binding.clone()),
                            (0, view_uniforms_binding.clone()),
                        )),
                    ),
                )
            }
            _ => None,
        }
    }

    /// Creates the bind group for mesh preprocessing of non-indexed meshes when
    /// GPU frustum culling is enabled, but GPU occlusion culling is disabled.
    fn create_indirect_frustum_culling_non_indexed_bind_group(
        &mut self,
        non_indexed_work_item_buffer: &PartialBufferVec<PreprocessWorkItem>,
    ) -> Option<BindGroup> {
        let mesh_culling_data_buffer = self.mesh_culling_data_buffer.buffer()?;
        let visibility_range_binding = self.visibility_range_data_buffer.binding()?;
        let view_uniforms_binding = self.view_uniforms.uniforms.binding()?;

        match (
            self.phase_indirect_parameters_buffers
                .non_indexed
                .metadata_buffer(),
            non_indexed_work_item_buffer.buffer(),
        ) {
            (Some(non_indexed_metadata_buffer), Some(non_indexed_work_item_gpu_buffer)) => {
                // Don't use `as_entire_binding()` here; the shader reads the array
                // length and the underlying buffer may be longer than the actual size
                // of the vector.
                let non_indexed_work_item_buffer_size = NonZero::<u64>::try_from(
                    non_indexed_work_item_buffer.len() as u64
                        * u64::from(PreprocessWorkItem::min_size()),
                )
                .ok();

                Some(
                    self.cache.get_or_create(
                        self.render_device,
                        "preprocess_gpu_non_indexed_frustum_culling_bind_group",
                        &self.pipeline_cache.get_bind_group_layout(
                            &self
                                .pipelines
                                .gpu_frustum_culling_preprocess
                                .bind_group_layout,
                        ),
                        &[
                            PreprocessResourceId::Buffer(self.current_input_buffer.id()),
                            PreprocessResourceId::Buffer(self.previous_input_buffer.id()),
                            PreprocessResourceId::Buffer(non_indexed_work_item_gpu_buffer.id()),
                            PreprocessResourceId::Buffer(self.data_buffer.id()),
                            PreprocessResourceId::Buffer(non_indexed_metadata_buffer.id()),
                            PreprocessResourceId::Buffer(mesh_culling_data_buffer.id()),
                            PreprocessResourceId::Buffer(
                                self.visibility_range_data_buffer.buffer()?.id(),
                            ),
                            PreprocessResourceId::Buffer(
                                self.view_uniforms.uniforms.buffer()?.id(),
                            ),
                        ],
                        &BindGroupEntries::with_indices((
                            // @group(0) @binding(3) var<storage> current_input:
                            // array<MeshInput>;
                            (3, self.current_input_buffer.as_entire_binding()),
                            // @group(0) @binding(4) var<storage>
                            // previous_input: array<MeshInput>;
                            (4, self.previous_input_buffer.as_entire_binding()),
                            // @group(0) @binding(5) var<storage> work_items:
                            // array<PreprocessWorkItem>;
                            (
                                5,
                                BindingResource::Buffer(BufferBinding {
                                    buffer: non_indexed_work_item_gpu_buffer,
                                    offset: 0,
                                    size: non_indexed_work_item_buffer_size,
                                }),
                            ),
                            // @group(0) @binding(6) var<storage, read_write>
                            // output: array<Mesh>;
                            (6, self.data_buffer.as_entire_binding()),
                            // @group(0) @binding(7) var<storage>
                            // indirect_parameters_metadata:
                            // array<IndirectParametersMetadata>;
                            (7, non_indexed_metadata_buffer.as_entire_binding()),
                            // @group(0) @binding(9) var<storage>
                            // mesh_culling_data: array<MeshCullingData>;
                            (9, mesh_culling_data_buffer.as_entire_binding()),
                            // @group(0) @binding(10) var<storage>
                            // visibility_ranges: array<vec4<f32>>;
                            (10, visibility_range_binding.clone()),
                            // @group(0) @binding(0) var<uniform> view: View;
                            (0, view_uniforms_binding.clone()),
                        )),
                    ),
                )
            }
            _ => None,
        }
    }
}

/// A system that creates bind groups from the indirect parameters metadata and
/// data buffers for the indirect batch set reset shader and the indirect
/// parameter building shader.
fn create_build_indirect_parameters_bind_groups(
    commands: &mut Commands,
    cache: &mut PreprocessBindGroupCache,
    render_device: &RenderDevice,
    pipeline_cache: &PipelineCache,
    pipelines: &PreprocessPipelines,
    current_input_buffer: &Buffer,
    indirect_parameters_buffers: &IndirectParametersBuffers,
    indirect_parameters_build_jobs: &IndirectParametersBuildJobs,
) {
    let mut build_indirect_parameters_bind_groups = BuildIndirectParametersBindGroups::new();

    for (phase_type_id, phase_indirect_parameters_buffer) in indirect_parameters_buffers.iter() {
        build_indirect_parameters_bind_groups.insert(
            *phase_type_id,
            PhaseBuildIndirectParametersBindGroups {
                reset_indexed_indirect_batch_sets: phase_indirect_parameters_buffer
                    .indexed
                    .batch_sets_buffer()
                    .map(|indexed_batch_sets_buffer| {
                        cache.get_or_create(
                            render_device,
                            "reset_indexed_indirect_batch_sets_bind_group",
                            // The early bind group is good for the main phase and late
                            // phase too. They bind the same buffers.
                            &pipeline_cache.get_bind_group_layout(
                                &pipelines
                                    .early_phase
                                    .reset_indirect_batch_sets
                                    .bind_group_layout,
                            ),
                            &[PreprocessResourceId::Buffer(indexed_batch_sets_buffer.id())],
                            &BindGroupEntries::sequential((
                                indexed_batch_sets_buffer.as_entire_binding(),
                            )),
                        )
                    }),

                reset_non_indexed_indirect_batch_sets: phase_indirect_parameters_buffer
                    .non_indexed
                    .batch_sets_buffer()
                    .map(|non_indexed_batch_sets_buffer| {
                        cache.get_or_create(
                            render_device,
                            "reset_non_indexed_indirect_batch_sets_bind_group",
                            // The early bind group is good for the main phase and late
                            // phase too. They bind the same buffers.
                            &pipeline_cache.get_bind_group_layout(
                                &pipelines
                                    .early_phase
                                    .reset_indirect_batch_sets
                                    .bind_group_layout,
                            ),
                            &[PreprocessResourceId::Buffer(
                                non_indexed_batch_sets_buffer.id(),
                            )],
                            &BindGroupEntries::sequential((
                                non_indexed_batch_sets_buffer.as_entire_binding(),
                            )),
                        )
                    }),

                build_indexed_indirect: match (
                    phase_indirect_parameters_buffer.indexed.metadata_buffer(),
                    phase_indirect_parameters_buffer.indexed.data_buffer(),
                    phase_indirect_parameters_buffer.indexed.batch_sets_buffer(),
                    indirect_parameters_build_jobs.buffer(),
                ) {
                    (
                        Some(indexed_indirect_parameters_metadata_buffer),
                        Some(indexed_indirect_parameters_data_buffer),
                        Some(indexed_batch_sets_buffer),
                        Some(indirect_parameters_build_job_buffer),
                    ) => Some(
                        cache.get_or_create(
                            render_device,
                            "build_indexed_indirect_parameters_bind_group",
                            // The frustum culling bind group is good for occlusion culling
                            // too. They bind the same buffers.
                            &pipeline_cache.get_bind_group_layout(
                                &pipelines
                                    .gpu_frustum_culling_build_indexed_indirect_params
                                    .bind_group_layout,
                            ),
                            &[
                                PreprocessResourceId::Buffer(current_input_buffer.id()),
                                PreprocessResourceId::Buffer(
                                    indexed_indirect_parameters_metadata_buffer.id(),
                                ),
                                PreprocessResourceId::Buffer(indexed_batch_sets_buffer.id()),
                                PreprocessResourceId::Buffer(
                                    indirect_parameters_build_job_buffer.id(),
                                ),
                                PreprocessResourceId::Buffer(
                                    indexed_indirect_parameters_data_buffer.id(),
                                ),
                            ],
                            &BindGroupEntries::with_indices((
                                // @group(0) @binding(0) var<storage>
                                // current_input: array<MeshInput>;
                                (0, current_input_buffer.as_entire_binding()),
                                // @group(0) @binding(1) var<storage>
                                // indirect_parameters_metadata:
                                // array<IndirectParametersMetadata>;
                                (
                                    1,
                                    indexed_indirect_parameters_metadata_buffer.as_entire_binding(),
                                ),
                                // @group(0) @binding(3) var<storage,
                                // read_write> indirect_batch_sets:
                                // array<IndirectBatchSet>;
                                (3, indexed_batch_sets_buffer.as_entire_binding()),
                                // @group(0) @binding(4) var<uniform>
                                // indirect_parameters_build_job:
                                // IndirectParametersBuildJob;
                                (
                                    4,
                                    BindingResource::Buffer(BufferBinding {
                                        buffer: indirect_parameters_build_job_buffer,
                                        offset: 0,
                                        size: NonZeroU64::new(
                                            size_of::<IndirectParametersBuildJob>() as u64,
                                        ),
                                    }),
                                ),
                                // @group(0) @binding(5) var<storage,
                                // read_write> indirect_parameters:
                                // array<IndirectParametersIndexed>;
                                (
                                    5,
                                    indexed_indirect_parameters_data_buffer.as_entire_binding(),
                                ),
                            )),
                        ),
                    ),
                    _ => None,
                },

                build_non_indexed_indirect: match (
                    phase_indirect_parameters_buffer
                        .non_indexed
                        .metadata_buffer(),
                    phase_indirect_parameters_buffer.non_indexed.data_buffer(),
                    phase_indirect_parameters_buffer
                        .non_indexed
                        .batch_sets_buffer(),
                    indirect_parameters_build_jobs.buffer(),
                ) {
                    (
                        Some(non_indexed_indirect_parameters_metadata_buffer),
                        Some(non_indexed_indirect_parameters_data_buffer),
                        Some(non_indexed_batch_sets_buffer),
                        Some(indirect_parameters_build_job_buffer),
                    ) => Some(
                        cache.get_or_create(
                            render_device,
                            "build_non_indexed_indirect_parameters_bind_group",
                            // The frustum culling bind group is good for occlusion culling
                            // too. They bind the same buffers.
                            &pipeline_cache.get_bind_group_layout(
                                &pipelines
                                    .gpu_frustum_culling_build_non_indexed_indirect_params
                                    .bind_group_layout,
                            ),
                            &[
                                PreprocessResourceId::Buffer(current_input_buffer.id()),
                                PreprocessResourceId::Buffer(
                                    non_indexed_indirect_parameters_metadata_buffer.id(),
                                ),
                                PreprocessResourceId::Buffer(non_indexed_batch_sets_buffer.id()),
                                PreprocessResourceId::Buffer(
                                    indirect_parameters_build_job_buffer.id(),
                                ),
                                PreprocessResourceId::Buffer(
                                    non_indexed_indirect_parameters_data_buffer.id(),
                                ),
                            ],
                            &BindGroupEntries::with_indices((
                                // @group(0) @binding(0) var<storage>
                                // current_input: array<MeshInput>;
                                (0, current_input_buffer.as_entire_binding()),
                                // @group(0) @binding(1) var<storage>
                                // indirect_parameters_metadata:
                                // array<IndirectParametersMetadata>;
                                //
                                // Don't use `as_entire_binding` here; the shader reads
                                // the length and `RawBufferVec` overallocates.
                                (
                                    1,
                                    BufferBinding {
                                        buffer: non_indexed_indirect_parameters_metadata_buffer,
                                        offset: 0,
                                        size: NonZeroU64::new(
                                            phase_indirect_parameters_buffer
                                                .non_indexed
                                                .batch_count()
                                                as u64
                                                * size_of::<IndirectParametersMetadata>() as u64,
                                        ),
                                    },
                                ),
                                // @group(0) @binding(3) var<storage,
                                // read_write> indirect_batch_sets:
                                // array<IndirectBatchSet>;
                                (3, non_indexed_batch_sets_buffer.as_entire_binding()),
                                // @group(0) @binding(4) var<uniform>
                                // indirect_parameters_build_job:
                                // IndirectParametersBuildJob;
                                (
                                    4,
                                    BindingResource::Buffer(BufferBinding {
                                        buffer: indirect_parameters_build_job_buffer,
                                        offset: 0,
                                        size: NonZeroU64::new(
                                            size_of::<IndirectParametersBuildJob>() as u64,
                                        ),
                                    }),
                                ),
                                // @group(0) @binding(5) var<storage,
                                // read_write> indirect_parameters:
                                // array<IndirectParametersNonIndexed>;
                                (
                                    5,
                                    non_indexed_indirect_parameters_data_buffer.as_entire_binding(),
                                ),
                            )),
                        ),
                    ),
                    _ => None,
                },
            },
        );
    }

    commands.insert_resource(build_indirect_parameters_bind_groups);
}

/// Creates all bind groups needed to run the `unpack_bins` shader for all the
/// phases for a single view.
///
/// NVForever merged scene unpacking: one bind group per (view, phase, mesh
/// indexed-ness), over the packed buffers of all its batch sets.
fn create_bin_unpacking_bind_groups(
    bin_unpacking_bind_groups: &mut BinUnpackingBindGroups,
    render_device: &RenderDevice,
    pipeline_cache: &PipelineCache,
    preprocess_pipelines: &PreprocessPipelines,
    indirect_parameters_buffers: &IndirectParametersBuffers,
    phase_instance_buffers: &TypeIdHashMap<UntypedPhaseBatchedInstanceBuffers<MeshUniform>>,
    scene_unpacking_buffers: &SceneUnpackingBuffers,
    view_entity: &RetainedViewEntity,
) {
    // We run the bin unpacking shader once per phase, so loop over all phases.
    for (phase_type_id, phase) in indirect_parameters_buffers.iter() {
        // Fetch the buffers we need.
        let Some(phase_batched_instance_buffers) = phase_instance_buffers.get(phase_type_id) else {
            continue;
        };
        let Some(work_item_buffers) = phase_batched_instance_buffers
            .work_item_buffers
            .get(view_entity)
        else {
            continue;
        };
        let Some(view_phase_bin_unpacking_buffers) = scene_unpacking_buffers
            .view_phase_buffers
            .get(&SceneUnpackingBuffersKey {
                phase: *phase_type_id,
                view: *view_entity,
            })
        else {
            continue;
        };

        // Fetch the work item buffers.
        let maybe_indexed_work_item_buffer = match *work_item_buffers {
            PreprocessWorkItemBuffers::Direct(ref raw_buffer_vec) => raw_buffer_vec.buffer(),
            PreprocessWorkItemBuffers::Indirect { ref indexed, .. } => indexed.buffer(),
        };
        let maybe_non_indexed_work_item_buffer = match *work_item_buffers {
            PreprocessWorkItemBuffers::Direct(ref raw_buffer_vec) => raw_buffer_vec.buffer(),
            PreprocessWorkItemBuffers::Indirect {
                ref non_indexed, ..
            } => non_indexed.buffer(),
        };

        let groups = bin_unpacking_bind_groups
            .entry(SceneUnpackingBuffersKey {
                phase: *phase_type_id,
                view: *view_entity,
            })
            .or_default();
        for (work_items, class, output, cache, indexed) in [
            (
                maybe_indexed_work_item_buffer,
                &view_phase_bin_unpacking_buffers.indexed,
                &mut groups.indexed,
                &mut groups.indexed_cache,
                true,
            ),
            (
                maybe_non_indexed_work_item_buffer,
                &view_phase_bin_unpacking_buffers.non_indexed,
                &mut groups.non_indexed,
                &mut groups.non_indexed_cache,
                false,
            ),
        ] {
            let metadata = if nvf_packed_bins() {
                let Some(buffer) = (if indexed {
                    phase.indexed.metadata_buffer()
                } else {
                    phase.non_indexed.metadata_buffer()
                }) else {
                    continue;
                };
                Some(buffer)
            } else {
                None
            };
            if let Some(work_items) = work_items
                && let Some(bind_group) = create_bin_unpacking_bind_group(
                    render_device,
                    preprocess_pipelines,
                    pipeline_cache,
                    class,
                    work_items,
                    metadata,
                    indexed,
                    cache,
                )
            {
                output.push(bind_group);
            }
        }
    }
}

/// Creates a bind group for the bin unpacking shader for a single (view,
/// phase, mesh indexed-ness) combination, or none when it has no batch sets.
fn create_bin_unpacking_bind_group(
    render_device: &RenderDevice,
    preprocess_pipelines: &PreprocessPipelines,
    pipeline_cache: &PipelineCache,
    class: &SceneUnpackingClassBuffers,
    work_item_buffer: &Buffer,
    metadata: Option<&Buffer>,
    indexed: bool,
    cache: &mut SceneUnpackingBindGroupCache<7>,
) -> Option<ViewPhaseBinUnpackingBindGroup> {
    if class.is_empty() {
        return None;
    }
    let (
        Some(jobs),
        Some(workgroup_jobs),
        Some(instances),
        Some(bin_metadata),
        Some(bin_indices),
    ) = (
        class.jobs.buffer(),
        class.unpacking_workgroup_jobs.buffer(),
        class.instances.buffer(),
        class.bin_metadata.buffer(),
        class.bin_indices.buffer(),
    )
    else {
        return None;
    };
    let buffers = [
        jobs.id(),
        workgroup_jobs.id(),
        instances.id(),
        work_item_buffer.id(),
        bin_metadata.id(),
        bin_indices.id(),
        // The disabled variant has six bindings for the whole process.
        metadata.unwrap_or(work_item_buffer).id(),
    ];
    let bind_group = cache.get_or_create(buffers, || {
        render_device.create_bind_group(
            if indexed {
                "bin unpacking indexed bind group"
            } else {
                "bin unpacking non-indexed bind group"
            },
            &pipeline_cache
                .get_bind_group_layout(&preprocess_pipelines.bin_unpacking.bind_group_layout),
            &BindGroupEntries::sequential((
                // @group(0) @binding(0) var<storage> jobs: array<SceneUnpackingJob>;
                jobs.as_entire_binding(),
                // @group(0) @binding(1) var<storage> workgroup_jobs: array<u32>;
                workgroup_jobs.as_entire_binding(),
                // @group(0) @binding(2) var<storage>
                // binned_mesh_instances:
                // array<BinnedMeshInstance>;
                instances.as_entire_binding(),
                // @group(0) @binding(3) var<storage,
                // read_write> preprocess_work_items:
                // array<PreprocessWorkItem>;
                work_item_buffer.as_entire_binding(),
                // @group(0) @binding(4) var<storage> bin_metadata:
                // array<BinMetadata>;
                bin_metadata.as_entire_binding(),
                // @group(0) @binding(5) var<storage>
                // bin_index_to_bin_metadata_index: array<u32>;
                bin_indices.as_entire_binding(),
                // @binding(6) is only present in the packed pipeline.
                metadata.unwrap_or(work_item_buffer).as_entire_binding(),
            ))[..if metadata.is_some() { 7 } else { 6 }],
        )
    });
    Some(ViewPhaseBinUnpackingBindGroup {
        bind_group,
        workgroup_count: class.unpacking_workgroup_count(),
    })
}

/// Creates all bind groups needed to run the `allocate_uniforms` shader for all
/// the phases for a single view.
fn create_uniform_allocation_bind_groups(
    uniform_allocation_bind_groups: &mut UniformAllocationBindGroups,
    render_device: &RenderDevice,
    pipeline_cache: &PipelineCache,
    preprocess_pipelines: &PreprocessPipelines,
    indirect_parameters_buffers: &IndirectParametersBuffers,
    scene_unpacking_buffers: &SceneUnpackingBuffers,
    view_entity: &RetainedViewEntity,
) {
    if nvf_packed_bins() {
        return;
    }
    for (phase_type_id, phase_indirect_parameters_buffers) in indirect_parameters_buffers.iter() {
        let Some(view_phase_bin_unpacking_buffers) = scene_unpacking_buffers
            .view_phase_buffers
            .get(&SceneUnpackingBuffersKey {
                phase: *phase_type_id,
                view: *view_entity,
            })
        else {
            continue;
        };

        let groups = uniform_allocation_bind_groups
            .entry(SceneUnpackingBuffersKey {
                phase: *phase_type_id,
                view: *view_entity,
            })
            .or_default();
        for (metadata, class, output, cache, indexed) in [
            (
                phase_indirect_parameters_buffers.indexed.metadata_buffer(),
                &view_phase_bin_unpacking_buffers.indexed,
                &mut groups.indexed,
                &mut groups.indexed_cache,
                true,
            ),
            (
                phase_indirect_parameters_buffers
                    .non_indexed
                    .metadata_buffer(),
                &view_phase_bin_unpacking_buffers.non_indexed,
                &mut groups.non_indexed,
                &mut groups.non_indexed_cache,
                false,
            ),
        ] {
            if let Some(metadata) = metadata
                && let Some(bind_group) = create_uniform_allocation_bind_group(
                    render_device,
                    preprocess_pipelines,
                    pipeline_cache,
                    class,
                    metadata,
                    indexed,
                    cache,
                )
            {
                output.push(bind_group);
            }
        }
    }
}

/// Creates a bind group for the uniform allocation shader for a single (view,
/// phase, mesh indexed-ness) combination, or none when it has no batch sets.
fn create_uniform_allocation_bind_group(
    render_device: &RenderDevice,
    preprocess_pipelines: &PreprocessPipelines,
    pipeline_cache: &PipelineCache,
    class: &SceneUnpackingClassBuffers,
    indirect_parameters_metadata_buffer: &Buffer,
    indexed: bool,
    cache: &mut SceneUnpackingBindGroupCache<5>,
) -> Option<ViewPhaseUniformAllocationBindGroup> {
    if class.is_empty() {
        return None;
    }
    let (Some(jobs), Some(workgroup_jobs), Some(bin_metadata), Some(fan)) = (
        class.jobs.buffer(),
        class.allocation_workgroup_jobs.buffer(),
        class.bin_metadata.buffer(),
        class.fan.buffer(),
    ) else {
        return None;
    };
    let buffers = [
        jobs.id(),
        workgroup_jobs.id(),
        bin_metadata.id(),
        indirect_parameters_metadata_buffer.id(),
        fan.id(),
    ];
    let bind_group = cache.get_or_create(buffers, || {
        render_device.create_bind_group(
            if indexed {
                "uniform allocation indexed bind group"
            } else {
                "uniform allocation non-indexed bind group"
            },
            &pipeline_cache.get_bind_group_layout(
                // All the pipelines' bind group layouts should be identical.
                &preprocess_pipelines
                    .uniform_allocation
                    .local_scan
                    .bind_group_layout,
            ),
            &BindGroupEntries::sequential((
                // @group(0) @binding(0) var<storage> jobs: array<SceneUnpackingJob>;
                jobs.as_entire_binding(),
                // @group(0) @binding(1) var<storage> workgroup_jobs: array<u32>;
                workgroup_jobs.as_entire_binding(),
                // @group(0) @binding(2) var<storage> bin_metadata:
                // array<BinMetadata>;
                bin_metadata.as_entire_binding(),
                // @group(0) @binding(3) var<storage, read_write>
                // indirect_parameters_metadata: array<IndirectParametersMetadata>;
                indirect_parameters_metadata_buffer.as_entire_binding(),
                // @group(0) @binding(4) var<storage, read_write> fan_buffer:
                // array<u32>;
                fan.as_entire_binding(),
            )),
        )
    });
    Some(ViewPhaseUniformAllocationBindGroup {
        bind_group,
        workgroup_count: class.allocation_workgroup_count(),
        multi_chunk: class.multi_chunk,
    })
}

/// Writes the information needed to do GPU mesh culling to the GPU.
pub fn write_mesh_culling_data_buffer(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut mesh_culling_data_buffer: ResMut<MeshCullingDataBuffer>,
    pipeline_cache: Res<PipelineCache>,
    mut sparse_buffer_update_jobs: ResMut<SparseBufferUpdateJobs>,
    mut sparse_buffer_update_bind_groups: ResMut<SparseBufferUpdateBindGroups>,
    sparse_buffer_update_pipelines: Res<SparseBufferUpdatePipelines>,
) {
    mesh_culling_data_buffer.write_buffers(&render_device, &render_queue);
    mesh_culling_data_buffer.prepare_to_populate_buffers(
        &render_device,
        &pipeline_cache,
        &mut sparse_buffer_update_jobs,
        &mut sparse_buffer_update_bind_groups,
        &sparse_buffer_update_pipelines,
    );
}
