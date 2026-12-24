//! NVForever: how much the occlusion culling hides, read back from the GPU now and then and
//! logged (`NVF_OCCLUSION_STATS=1`). Off, nothing here is added.
//!
//! For each phase of the main pass: the meshes given to the culling, the ones last frame's
//! depth hid, and of those the ones this frame's depth let through again. The rest of the
//! hidden ones were not drawn.

use bevy_core_pipeline::core_3d::{AlphaMask3d, Opaque3d, Transparent3d};
use bevy_ecs::prelude::*;
use bevy_log::info;
use bevy_render::{
    batching::gpu_preprocessing::{
        BatchedInstanceBuffers, GpuOcclusionCullingWorkItemBuffers, IndirectParametersBuffers,
        IndirectParametersMetadata, LatePreprocessWorkItemIndirectParameters,
        PreprocessWorkItemBuffers,
    },
    occlusion_culling::OcclusionCulling,
    render_resource::{Buffer, BufferDescriptor, BufferUsages, MapMode},
    renderer::{RenderContext, RenderDevice, ViewQuery},
    view::ExtractedView,
};
use core::any::TypeId;

use super::{MeshInputUniform, MeshUniform};

/// Frames of a view between two readings.
const EVERY: u32 = 120;

/// A reading: the counts copied, mapped the next time round (its commands are sent by then).
pub(super) struct Reading {
    phase: &'static str,
    tested: usize,
    /// The records of late work items, `hidden` bytes, then the batches' metadata.
    copy: Buffer,
    hidden: u64,
}

pub(super) fn log_cull_stats(
    view: ViewQuery<&ExtractedView, With<OcclusionCulling>>,
    instances: Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>,
    indirect: Option<Res<IndirectParametersBuffers>>,
    device: Res<RenderDevice>,
    mut frame: Local<u32>,
    mut readings: Local<Vec<Reading>>,
    mut ctx: RenderContext,
) {
    for reading in readings.drain(..) {
        report(reading);
    }
    *frame += 1;
    if *frame % EVERY != 0 {
        return;
    }
    let (view, Some(indirect)) = (view.into_inner(), indirect) else {
        return;
    };
    const RECORD: u64 = size_of::<LatePreprocessWorkItemIndirectParameters>() as u64;
    // The transparent ones cost the CPU a batch and often a draw each, unlike the others; the
    // count has those in it that nvf_hidden.rs already leaves out of the draws.
    for (phase, name) in [
        (TypeId::of::<Opaque3d>(), "opaque"),
        (TypeId::of::<AlphaMask3d>(), "cut-out"),
        (TypeId::of::<Transparent3d>(), "transparent"),
    ] {
        let (Some(buffers), Some(parameters)) =
            (instances.phase_instance_buffers.get(&phase), indirect.get(&phase))
        else {
            continue;
        };
        let Some(PreprocessWorkItemBuffers::Indirect {
            indexed,
            non_indexed,
            gpu_occlusion_culling:
                Some(GpuOcclusionCullingWorkItemBuffers {
                    late_indirect_parameters_indexed_offset: at,
                    late_indirect_parameters_non_indexed_offset: at_non_indexed,
                    ..
                }),
        }) = buffers.work_item_buffers.get(&view.retained_view_entity)
        else {
            continue;
        };
        let mut parts: Vec<(&Buffer, u64, u64)> = Vec::new();
        for (buffer, at) in [
            (buffers.late_indexed_indirect_parameters_buffer.buffer(), at),
            (buffers.late_non_indexed_indirect_parameters_buffer.buffer(), at_non_indexed),
        ] {
            if let Some(buffer) = buffer {
                parts.push((buffer, u64::from(*at) * RECORD, RECORD));
            }
        }
        let hidden = parts.len() as u64 * RECORD;
        for metadata in
            [parameters.indexed.metadata_buffer(), parameters.non_indexed.metadata_buffer()]
        {
            if let Some(metadata) = metadata {
                let whole = size_of::<IndirectParametersMetadata>() as u64;
                parts.push((metadata, 0, metadata.size() / whole * whole));
            }
        }
        let copy = device.create_buffer(&BufferDescriptor {
            label: Some("nvf occlusion culling counts"),
            size: parts.iter().map(|part| part.2).sum(),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut to = 0;
        for (buffer, from, size) in parts {
            ctx.command_encoder().copy_buffer_to_buffer(buffer, from, &copy, to, size);
            to += size;
        }
        readings.push(Reading { phase: name, tested: indexed.len() + non_indexed.len(), copy, hidden });
    }
}

/// Logs a reading once the GPU has written it.
fn report(reading: Reading) {
    let Reading { phase, tested, copy, hidden } = reading;
    let mapped = copy.clone();
    copy.slice(..).map_async(MapMode::Read, move |result| {
        if result.is_err() {
            return;
        }
        let Ok(bytes) = mapped.slice(..).get_mapped_range() else {
            return;
        };
        let (records, batches) = bytes.split_at(hidden as usize);
        let words = |bytes: &[u8], record: usize, word: usize| -> u64 {
            bytes
                .chunks_exact(record)
                .map(|r| u64::from(u32::from_ne_bytes(r[word * 4..][..4].try_into().unwrap())))
                .sum()
        };
        // `work_item_count`, then `late_instance_count`.
        let hidden = words(records, size_of::<LatePreprocessWorkItemIndirectParameters>(), 3);
        let again = words(batches, size_of::<IndirectParametersMetadata>(), 4);
        info!("occlusion culling, {phase}: {tested} meshes, {hidden} hidden last frame, {again} of them in view again, {} not drawn", hidden.saturating_sub(again));
        drop(bytes);
        mapped.unmap();
    });
}
