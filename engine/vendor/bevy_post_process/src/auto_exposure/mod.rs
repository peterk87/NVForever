use bevy_app::prelude::*;
use bevy_asset::{embedded_asset, AssetApp, Assets, Handle};
use bevy_ecs::{entity::EntityHashMap, prelude::*};
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::ExtractComponentPlugin,
    globals::GlobalsBuffer,
    render_asset::{RenderAssetPlugin, RenderAssets},
    render_resource::{
        BindGroup, BindGroupEntries, BindGroupLayoutId, Buffer, BufferBinding, BufferDescriptor,
        BufferId, BufferUsages, ComputePassDescriptor, PipelineCache, ShaderType,
        SpecializedComputePipelines, TextureViewId,
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    texture::{FallbackImage, GpuImage},
    view::{ExtractedView, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms},
    ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems,
};

mod buffers;
mod compensation_curve;
mod pipeline;
mod settings;

use buffers::{extract_buffers, prepare_buffers, AutoExposureBuffers};
pub use compensation_curve::{AutoExposureCompensationCurve, AutoExposureCompensationCurveError};
use pipeline::{AutoExposurePass, AutoExposurePipeline, ViewAutoExposurePipeline};
pub use settings::AutoExposure;

use crate::auto_exposure::{
    compensation_curve::GpuAutoExposureCompensationCurve, pipeline::init_auto_exposure_pipeline,
};
use bevy_core_pipeline::{
    schedule::{Core3d, Core3dSystems},
    tonemapping::tonemapping,
};

/// Plugin for the auto exposure feature.
///
/// See [`AutoExposure`] for more details.
pub struct AutoExposurePlugin;

#[derive(Resource)]
struct AutoExposureResources {
    histogram: Buffer,
}

// NVForever (#5873): Exact ID-keyed 2-slot ping-pong bind group cache for auto_exposure.
#[derive(Clone, Copy, PartialEq, Eq)]
struct AutoExposureBaseKey {
    layout: BindGroupLayoutId,
    globals: BufferId,
    settings: BufferId,
    mask: TextureViewId,
    compensation_curve: TextureViewId,
    extents: BufferId,
    histogram: BufferId,
    state: BufferId,
    view_uniforms: BufferId,
    target_pair: (TextureViewId, TextureViewId),
    width: u32,
    height: u32,
}

pub(super) struct CachedAutoExposureBindGroups {
    base_key: AutoExposureBaseKey,
    slots: [Option<(TextureViewId, BindGroup)>; 2],
    next_slot: usize,
}

#[derive(Resource, Default)]
pub(super) struct AutoExposureBindGroupCache {
    pub(super) views: EntityHashMap<CachedAutoExposureBindGroups>,
}

impl Plugin for AutoExposurePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "auto_exposure.wesl");

        app.add_plugins(RenderAssetPlugin::<GpuAutoExposureCompensationCurve>::default())
            .init_asset::<AutoExposureCompensationCurve>()
            .register_asset_reflect::<AutoExposureCompensationCurve>();
        app.world_mut()
            .resource_mut::<Assets<AutoExposureCompensationCurve>>()
            .insert(&Handle::default(), AutoExposureCompensationCurve::default())
            .unwrap();

        app.add_plugins(ExtractComponentPlugin::<AutoExposure>::default());

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_gpu_resource::<SpecializedComputePipelines<AutoExposurePipeline>>()
            .init_resource::<AutoExposureBuffers>()
            .init_resource::<AutoExposureBindGroupCache>()
            .add_systems(
                RenderStartup,
                (init_auto_exposure_pipeline, init_auto_exposure_resources),
            )
            .add_systems(ExtractSchedule, extract_buffers)
            .add_systems(
                Render,
                (
                    prepare_buffers.in_set(RenderSystems::Prepare),
                    queue_view_auto_exposure_pipelines.in_set(RenderSystems::Queue),
                ),
            )
            .add_systems(
                Core3d,
                auto_exposure
                    .before(tonemapping)
                    .in_set(Core3dSystems::PostProcess),
            );
    }
}

pub fn init_auto_exposure_resources(mut commands: Commands, render_device: Res<RenderDevice>) {
    commands.insert_resource(AutoExposureResources {
        histogram: render_device.create_buffer(&BufferDescriptor {
            label: Some("histogram buffer"),
            size: pipeline::HISTOGRAM_BIN_COUNT * 4,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        }),
    });
}

fn queue_view_auto_exposure_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut compute_pipelines: ResMut<SpecializedComputePipelines<AutoExposurePipeline>>,
    pipeline: Res<AutoExposurePipeline>,
    view_targets: Query<
        (Entity, Option<&AutoExposure>),
        Or<(With<AutoExposure>, With<ViewAutoExposurePipeline>)>,
    >,
) {
    for (entity, auto_exposure) in view_targets.iter() {
        // NVForever (#3917): remove stale pipeline component when AutoExposure is removed.
        let Some(auto_exposure) = auto_exposure else {
            commands.entity(entity).remove::<ViewAutoExposurePipeline>();
            continue;
        };
        let histogram_pipeline =
            compute_pipelines.specialize(&pipeline_cache, &pipeline, AutoExposurePass::Histogram);
        let average_pipeline =
            compute_pipelines.specialize(&pipeline_cache, &pipeline, AutoExposurePass::Average);

        commands.entity(entity).insert(ViewAutoExposurePipeline {
            histogram_pipeline,
            mean_luminance_pipeline: average_pipeline,
            compensation_curve: auto_exposure.compensation_curve.clone(),
            metering_mask: auto_exposure.metering_mask.clone(),
        });
    }
}

fn auto_exposure(
    view: ViewQuery<
        (
            &ExtractedCamera,
            &ViewUniformOffset,
            &ViewTarget,
            &ViewAutoExposurePipeline,
            &ExtractedView,
        ),
        With<AutoExposure>,
    >,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<AutoExposurePipeline>,
    resources: Res<AutoExposureResources>,
    view_uniforms: Res<ViewUniforms>,
    globals_buffer: Res<GlobalsBuffer>,
    auto_exposure_buffers: Res<AutoExposureBuffers>,
    fallback: Res<FallbackImage>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    compensation_curves: Res<RenderAssets<GpuAutoExposureCompensationCurve>>,
    mut bind_group_cache: ResMut<AutoExposureBindGroupCache>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, view_uniform_offset, view_target, auto_exposure_pipeline, extracted_view) =
        view.into_inner();

    // NVForever (#3917): skip auto exposure on non-HDR views (matches bloom & tonemapping).
    if !camera.hdr {
        bind_group_cache.views.remove(&view_entity);
        return;
    }

    let Some(auto_exposure_buffer) = auto_exposure_buffers.buffers.get(&view_entity) else {
        bind_group_cache.views.remove(&view_entity);
        return;
    };

    let (Some(histogram_pipeline), Some(average_pipeline)) = (
        pipeline_cache.get_compute_pipeline(auto_exposure_pipeline.histogram_pipeline),
        pipeline_cache.get_compute_pipeline(auto_exposure_pipeline.mean_luminance_pipeline),
    ) else {
        return;
    };

    let Some(view_uniforms_buffer) = view_uniforms.uniforms.buffer() else {
        bind_group_cache.views.remove(&view_entity);
        return;
    };
    let source = view_target.main_texture_view();
    let other_source = view_target.main_texture_other_view();
    let target_pair = if source.id() <= other_source.id() {
        (source.id(), other_source.id())
    } else {
        (other_source.id(), source.id())
    };

    let mask = gpu_images
        .get(&auto_exposure_pipeline.metering_mask)
        .map(|i| &i.texture_view)
        .unwrap_or(&fallback.d2.texture_view);

    let Some(compensation_curve) =
        compensation_curves.get(&auto_exposure_pipeline.compensation_curve)
    else {
        bind_group_cache.views.remove(&view_entity);
        return;
    };

    let (
        Some(globals_buf),
        Some(settings_buf),
        Some(extents_buf),
        Some(state_buf),
    ) = (
        globals_buffer.buffer.buffer(),
        auto_exposure_buffer.settings.buffer(),
        compensation_curve.extents.buffer(),
        auto_exposure_buffer.state.buffer(),
    ) else {
        bind_group_cache.views.remove(&view_entity);
        return;
    };

    bind_group_cache
        .views
        .retain(|entity, _| auto_exposure_buffers.buffers.contains_key(entity));

    // NVForever (#5873): Reuse cached auto_exposure bind group across ping-pong ViewTarget views.
    let layout = pipeline_cache.get_bind_group_layout(&pipeline.histogram_layout);
    let base_key = AutoExposureBaseKey {
        layout: layout.id(),
        globals: globals_buf.id(),
        settings: settings_buf.id(),
        mask: mask.id(),
        compensation_curve: compensation_curve.texture_view.id(),
        extents: extents_buf.id(),
        histogram: resources.histogram.id(),
        state: state_buf.id(),
        view_uniforms: view_uniforms_buffer.id(),
        target_pair,
        width: extracted_view.viewport.z,
        height: extracted_view.viewport.w,
    };
    let source_id = source.id();
    let cached = bind_group_cache
        .views
        .entry(view_entity)
        .or_insert_with(|| CachedAutoExposureBindGroups {
            base_key,
            slots: [None, None],
            next_slot: 0,
        });
    if cached.base_key != base_key {
        cached.base_key = base_key;
        cached.slots = [None, None];
        cached.next_slot = 0;
    }
    let compute_bind_group = if let Some(slot_idx) = cached
        .slots
        .iter()
        .position(|slot| slot.as_ref().is_some_and(|(id, _)| *id == source_id))
    {
        &cached.slots[slot_idx].as_ref().unwrap().1
    } else {
        let slot_idx = cached
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                let idx = cached.next_slot;
                cached.next_slot = (idx + 1) & 1;
                idx
            });
        let bg = ctx.render_device().create_bind_group(
            None,
            &layout,
            &BindGroupEntries::sequential((
                &globals_buffer.buffer,
                &auto_exposure_buffer.settings,
                source,
                mask,
                &compensation_curve.texture_view,
                &compensation_curve.extents,
                resources.histogram.as_entire_buffer_binding(),
                &auto_exposure_buffer.state,
                BufferBinding {
                    buffer: view_uniforms_buffer,
                    size: Some(ViewUniform::min_size()),
                    offset: 0,
                },
            )),
        );
        cached.slots[slot_idx] = Some((source_id, bg));
        &cached.slots[slot_idx].as_ref().unwrap().1
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "auto_exposure");

    {
        let mut compute_pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("auto_exposure"),
                timestamp_writes: None,
            });

        let stride = pipeline::histogram_stride();
        compute_pass.set_bind_group(0, compute_bind_group, &[view_uniform_offset.offset]);
        compute_pass.set_pipeline(histogram_pipeline);
        compute_pass.dispatch_workgroups(
            extracted_view.viewport.z.div_ceil(stride).div_ceil(16),
            extracted_view.viewport.w.div_ceil(stride).div_ceil(16),
            1,
        );
        compute_pass.set_pipeline(average_pipeline);
        compute_pass.dispatch_workgroups(1, 1, 1);
    }

    time_span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    /// NVForever (#3917): verify the vendored shader uses the bounded exponential step
    /// instead of unclamped forward Euler.
    #[test]
    fn shader_clamps_adaptation_step_to_delta() {
        let src = include_str!("auto_exposure.wesl");
        assert!(src.contains("1.0 - exp(-exp_down)"), "missing bounded brighten step");
        assert!(src.contains("1.0 - exp(-exp_up)"), "missing bounded darken step");
        assert!(src.contains("min(delta,"), "missing brighten delta clamp");
        assert!(src.contains("max(delta,"), "missing darken delta clamp");
    }
}
