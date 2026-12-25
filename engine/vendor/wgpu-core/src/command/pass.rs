//! Generic pass functions that both compute and render passes need.

use crate::binding_model::{BindError, BindGroup, ImmediateUploadError};
use crate::command::encoder::EncodingState;
use crate::command::{
    bind::Binder, less_cpu, memory_init::SurfacesInDiscardState, query::QueryResetMap,
    DebugGroupError, QueryUseError,
};
use crate::device::{Device, DeviceError, MissingFeatures};
use crate::pipeline::LateSizedBufferGroup;
use crate::resource::{DestroyedResourceError, Labeled, ParentDevice, QuerySet, Trackable};
use crate::track::{ResourceUsageCompatibilityError, TrackerIndex, UsageScope};
use crate::{api_log, binding_model, FastHashMap};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::{mem, str};
use hashbrown::hash_map::Entry;
use thiserror::Error;
use wgt::error::{ErrorType, WebGpuError};
use wgt::DynamicOffset;

#[derive(Clone, Debug, Error)]
#[error(
    "Bind group index {index} is greater than the device's configured `max_bind_groups` limit {max}"
)]
pub struct BindGroupIndexOutOfRange {
    pub index: u32,
    pub max: u32,
}

#[derive(Clone, Debug, Error)]
#[error("Pipeline must be set")]
pub struct MissingPipeline;

#[derive(Clone, Debug, Error)]
#[error("Setting `values_offset` to be `None` is only for internal use in render bundles")]
pub struct InvalidValuesOffset;

impl WebGpuError for InvalidValuesOffset {
    fn webgpu_error_type(&self) -> ErrorType {
        ErrorType::Validation
    }
}

pub(crate) struct PassState<'scope, 'snatch_guard, 'cmd_enc> {
    pub(crate) base: EncodingState<'snatch_guard, 'cmd_enc>,

    /// Immediate texture inits required because of prior discards. Need to
    /// be inserted before texture reads.
    pub(crate) pending_discard_init_fixups: SurfacesInDiscardState,

    pub(crate) scope: UsageScope<'scope>,

    pub(crate) binder: Binder,

    pub(crate) temp_offsets: Vec<u32>,

    pub(crate) dynamic_offset_count: usize,

    pub(crate) string_offset: usize,

    /// NVForever bind group dedupe: the bind groups this render pass has already merged into
    /// `scope` and registered the memory init actions of (see [`SeenBindGroups`]). `None` in
    /// compute passes, which do as upstream.
    pub(crate) seen_bind_groups: Option<SeenBindGroups>,
}

/// NVForever bind group dedupe (engine/vendor/README.md): what a render pass has already done
/// for a bind group, by its tracker index, which no other live bind group shares while the
/// pass holds it (`tracker.bind_groups`).
///
/// Upstream merges a bind group's every texture view and buffer into the pass's usage scope
/// on each `set_bind_group`, and re-registers its every texture and buffer init action
/// (a lock and a walk over the texture's mips each) each time the binder flushes it, which
/// is every draw after any lower group changed. A bindless material slab holds hundreds of
/// textures, so a pass paid that for every draw or batch set that changed the mesh or
/// material group. Within one pass both are idempotent: merging the same usages into a scope
/// again leaves it as it is, an init action already registered for this command buffer
/// registers nothing new (its uninitialised ranges are already pending, and the discarded
/// surfaces it would clear are only added when a render pass ends), so each is done once per
/// bind group per pass. The HAL `set_bind_group` calls are unchanged.
///
/// The same holds for two more things (`NVF_WGPU_BIND_ONCE=0` does them each time, as
/// upstream): storing the bind group in the command buffer's tracker, which only keeps it
/// alive and lists it for the check at the submission, and looking through its resources for
/// a destroyed one when it is flushed. Destroying takes the snatch lock for writing, which
/// recording holds for reading from its first command to its last, so what the first look
/// found holds for the whole pass.
#[derive(Debug)]
pub(crate) struct SeenBindGroups {
    groups: FastHashMap<TrackerIndex, SeenBindGroup>,
    /// `NVF_WGPU_BIND_ONCE`.
    bind_once: bool,
}

#[derive(Debug)]
struct SeenBindGroup {
    /// The init actions are registered and the resources checked.
    flushed: bool,
}

impl SeenBindGroups {
    /// A new render pass's set, or `None` (upstream's behaviour) when
    /// `NVF_WGPU_BIND_GROUP_DEDUPE=0`: a measuring aid for comparing both in one build, read
    /// once per process. Drop the switch once measured.
    pub(crate) fn for_render_pass() -> Option<Self> {
        #[cfg(feature = "std")]
        {
            static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let on = *ON.get_or_init(|| {
                std::env::var_os("NVF_WGPU_BIND_GROUP_DEDUPE").is_none_or(|v| v != "0")
            });
            if !on {
                return None;
            }
        }
        less_cpu::PASSES.add(1);
        Some(Self {
            groups: FastHashMap::default(),
            bind_once: less_cpu::BIND_ONCE.is_on(),
        })
    }

    /// Whether this is the first bind of the bind group in this pass.
    fn first_bind(&mut self, bind_group: &BindGroup) -> bool {
        match self.groups.entry(bind_group.tracker_index()) {
            Entry::Occupied(_) => false,
            Entry::Vacant(entry) => {
                entry.insert(SeenBindGroup { flushed: false });
                true
            }
        }
    }

    /// Whether this is the first flush of the bind group in this pass.
    fn first_flush(&mut self, bind_group: &BindGroup) -> bool {
        let seen = self
            .groups
            .entry(bind_group.tracker_index())
            .or_insert(SeenBindGroup { flushed: false });
        !mem::replace(&mut seen.flushed, true)
    }
}

pub(crate) fn set_bind_group<E>(
    state: &mut PassState,
    device: &Arc<Device>,
    dynamic_offsets: &[DynamicOffset],
    index: u32,
    num_dynamic_offsets: usize,
    bind_group: Option<Arc<BindGroup>>,
    merge_bind_groups: bool,
) -> Result<(), E>
where
    E: From<DeviceError>
        + From<BindGroupIndexOutOfRange>
        + From<ResourceUsageCompatibilityError>
        + From<DestroyedResourceError>
        + From<BindError>,
{
    if let Some(ref bind_group) = bind_group {
        api_log!("Pass::set_bind_group {index} {}", bind_group.error_ident());
    } else {
        api_log!("Pass::set_bind_group {index} None");
    }

    let max_bind_groups = state.base.device.limits.max_bind_groups;
    if index >= max_bind_groups {
        return Err(BindGroupIndexOutOfRange {
            index,
            max: max_bind_groups,
        }
        .into());
    }

    state.temp_offsets.clear();
    state.temp_offsets.extend_from_slice(
        &dynamic_offsets
            [state.dynamic_offset_count..state.dynamic_offset_count + num_dynamic_offsets],
    );
    state.dynamic_offset_count += num_dynamic_offsets;

    if let Some(bind_group) = bind_group {
        // Add the bind group to the tracker. This is done for both compute and
        // render passes, and is used to fail submission of the command buffer if
        // any resource in any of the bind groups has been destroyed, whether or
        // not the bind group is actually used by the pipeline.
        //
        // NVForever bind group dedupe: once per bind group per render pass, and the binder
        // takes the reference that came with the command.
        let (first_bind, bind_once) = match state.seen_bind_groups.as_mut() {
            Some(seen) => (seen.first_bind(&bind_group), seen.bind_once),
            None => (true, false),
        };
        less_cpu::BINDS.add(1);
        if first_bind || !bind_once {
            state
                .base
                .tracker
                .bind_groups
                .insert_single(bind_group.clone());
        } else {
            less_cpu::BINDS_SAVED.add(1);
        }

        bind_group.same_device(device)?;

        bind_group.validate_dynamic_bindings(index, &state.temp_offsets)?;

        if merge_bind_groups && first_bind {
            // Merge the bind group's resources into the tracker. We only do this
            // for render passes. For compute passes it is done per dispatch in
            // [`flush_bindings`].
            //
            // NVForever settled textures (track/settled.rs): without those that are settled.
            unsafe {
                state
                    .scope
                    .merge_bind_group_unsettled(&bind_group, state.base.tracker)?;
            }
        }
        //Note: stateless trackers are not merged: the lifetime reference
        // is held to the bind group itself.

        state
            .binder
            .assign_owned_group(index as usize, bind_group, &state.temp_offsets);
    } else {
        if !state.temp_offsets.is_empty() {
            return Err(BindError::DynamicOffsetCountNotZero {
                group: index,
                actual: state.temp_offsets.len(),
            }
            .into());
        }

        state.binder.clear_group(index as usize);
    };

    Ok(())
}

/// Implementation of `flush_bindings` for both compute and render passes.
///
/// See the compute pass version of `State::flush_bindings` for an explanation
/// of some differences in handling the two types of passes.
pub(super) fn flush_bindings_helper(state: &mut PassState) -> Result<(), DestroyedResourceError> {
    let start = state.binder.take_rebind_start_index();
    let entries = state.binder.list_valid_with_start(start);
    let pipeline_layout = state.binder.pipeline_layout.as_ref().unwrap();

    for (i, bind_group, dynamic_offsets) in entries {
        // NVForever bind group dedupe: the init and acceleration structure actions once per
        // bind group per render pass; the HAL call below every time, as upstream.
        let (first_flush, bind_once) = match state.seen_bind_groups.as_mut() {
            Some(seen) => (seen.first_flush(bind_group), seen.bind_once),
            None => (true, false),
        };
        less_cpu::FLUSHES.add(1);
        if first_flush {
            state.base.buffer_memory_init_actions.extend(
                bind_group.buffer_init_actions.iter().filter_map(|action| {
                    action
                        .buffer
                        .initialization_status
                        .read()
                        .check_action(action)
                }),
            );
            // NVForever settled textures: a texture that can settle and is initialised stays so,
            // and is never among the discarded surfaces.
            let texture_init_actions = bind_group
                .used
                .views
                .needed_init_actions(&bind_group.texture_init_actions);
            for action in texture_init_actions {
                state.pending_discard_init_fixups.extend(
                    state
                        .base
                        .texture_memory_actions
                        .register_init_action(action),
                );
            }

            let used_resource = bind_group
                .used
                .acceleration_structures
                .into_iter()
                .map(|tlas| crate::ray_tracing::AsAction::UseTlas(tlas.clone()));

            state.base.as_actions.extend(used_resource);
        }

        let raw_bg = if first_flush || !bind_once {
            bind_group.try_raw(state.base.snatch_guard)?
        } else {
            less_cpu::WALKS_SAVED.add(1);
            bind_group.raw_checked_before(state.base.snatch_guard)?
        };
        unsafe {
            state.base.raw_encoder.set_bind_group(
                pipeline_layout
                    .raw()
                    .expect("Pipeline layout should be valid at this point"),
                i as u32,
                raw_bg,
                dynamic_offsets,
            );
        }
    }

    Ok(())
}

pub(super) fn change_pipeline_layout<E, F: FnOnce()>(
    state: &mut PassState,
    pipeline_layout: &Arc<binding_model::PipelineLayout>,
    late_sized_buffer_groups: &[LateSizedBufferGroup],
    f: F,
) -> Result<(), E>
where
    E: From<DestroyedResourceError>,
{
    if state
        .binder
        .change_pipeline_layout(pipeline_layout, late_sized_buffer_groups)
    {
        f();

        super::immediates_clear(
            0,
            pipeline_layout.immediate_size,
            |clear_offset, clear_data| unsafe {
                state.base.raw_encoder.set_immediates(
                    pipeline_layout
                        .raw()
                        .expect("Pipeline layout should be valid at this point"),
                    clear_offset,
                    clear_data,
                );
            },
        );
    }
    Ok(())
}

pub(crate) fn validate_immediates_alignment(
    offset: u32,
    size_bytes: u32,
) -> Result<(), ImmediateUploadError> {
    if !offset.is_multiple_of(wgt::IMMEDIATE_DATA_ALIGNMENT) {
        return Err(ImmediateUploadError::StartOffsetUnaligned(offset));
    }

    if !size_bytes.is_multiple_of(wgt::IMMEDIATE_DATA_ALIGNMENT) {
        return Err(ImmediateUploadError::SizeUnaligned(size_bytes));
    }

    Ok(())
}

pub(crate) fn set_immediates<E, F: FnOnce(&[u32])>(
    state: &mut PassState,
    immediates_data: &[u32],
    offset: u32,
    size_bytes: u32,
    values_offset: Option<u32>,
    f: F,
) -> Result<(), E>
where
    E: From<ImmediateUploadError> + From<InvalidValuesOffset> + From<MissingPipeline>,
{
    api_log!("Pass::set_immediates");

    // Alignment has been validated by `validate_immediates_alignment` when pushing `SetImmediate` commands.

    let values_offset = values_offset.ok_or(InvalidValuesOffset)?;

    let pipeline_layout = state
        .binder
        .pipeline_layout
        .as_ref()
        .ok_or(MissingPipeline)?;

    pipeline_layout.validate_immediates_ranges(offset, size_bytes)?;

    let values_offset_usize = usize::try_from(values_offset)
        .expect("`values_offset` is outside the bounds of `usize` (!?)");
    if values_offset_usize > immediates_data.len() {
        panic!(
            "Internal error: `set_immediates` values offset ({}) \
            overruns the immediates data length ({})",
            values_offset,
            immediates_data.len()
        );
    }

    let size_immediate_elements = size_bytes / wgt::IMMEDIATE_DATA_ALIGNMENT;
    let size_immediate_elements_usize = usize::try_from(size_immediate_elements)
        .expect("`size_immediate_elements` is outside the bounds of `usize` (!?)");
    if size_immediate_elements_usize > immediates_data.len() - values_offset_usize {
        panic!(
            "Internal error: `set_immediates` values offset + count ({} + {}) \
            overruns the immediates data length ({})",
            values_offset,
            size_immediate_elements,
            immediates_data.len()
        );
    }

    // NOTE: These additions are will not overflow, because we've validated the range above.
    let values_end_offset = values_offset_usize + size_immediate_elements_usize;
    let data_slice = &immediates_data[(values_offset_usize)..values_end_offset];

    f(data_slice);

    unsafe {
        state.base.raw_encoder.set_immediates(
            pipeline_layout
                .raw()
                .expect("Pipeline layout should be valid at this point"),
            offset,
            data_slice,
        )
    }
    Ok(())
}

pub(crate) fn write_timestamp<E>(
    state: &mut PassState,
    device: &Arc<Device>,
    pending_query_resets: Option<&mut QueryResetMap>,
    query_set: Arc<QuerySet>,
    query_index: u32,
) -> Result<(), E>
where
    E: From<MissingFeatures> + From<QueryUseError> + From<DeviceError>,
{
    api_log!(
        "Pass::write_timestamps {query_index} {}",
        query_set.error_ident()
    );

    query_set.same_device(device)?;

    state
        .base
        .device
        .require_features(wgt::Features::TIMESTAMP_QUERY_INSIDE_PASSES)?;

    let query_set = state.base.tracker.query_sets.insert_single(query_set);

    query_set.validate_and_write_timestamp(
        state.base.raw_encoder,
        query_index,
        pending_query_resets,
        state.base.snatch_guard,
        state.base.query_set_writes,
    )?;
    Ok(())
}

pub(crate) fn push_debug_group(state: &mut PassState, string_data: &[u8], len: usize) {
    *state.base.debug_scope_depth += 1;
    if !state
        .base
        .device
        .instance_flags
        .contains(wgt::InstanceFlags::DISCARD_HAL_LABELS)
    {
        let label =
            str::from_utf8(&string_data[state.string_offset..state.string_offset + len]).unwrap();

        api_log!("Pass::push_debug_group {label:?}");
        unsafe {
            state.base.raw_encoder.begin_debug_marker(label);
        }
    }
    state.string_offset += len;
}

pub(crate) fn pop_debug_group<E>(state: &mut PassState) -> Result<(), E>
where
    E: From<DebugGroupError>,
{
    api_log!("Pass::pop_debug_group");

    if *state.base.debug_scope_depth == 0 {
        return Err(DebugGroupError::InvalidPop.into());
    }
    *state.base.debug_scope_depth -= 1;
    if !state
        .base
        .device
        .instance_flags
        .contains(wgt::InstanceFlags::DISCARD_HAL_LABELS)
    {
        unsafe {
            state.base.raw_encoder.end_debug_marker();
        }
    }
    Ok(())
}

pub(crate) fn insert_debug_marker(state: &mut PassState, string_data: &[u8], len: usize) {
    if !state
        .base
        .device
        .instance_flags
        .contains(wgt::InstanceFlags::DISCARD_HAL_LABELS)
    {
        let label =
            str::from_utf8(&string_data[state.string_offset..state.string_offset + len]).unwrap();
        api_log!("Pass::insert_debug_marker {label:?}");
        unsafe {
            state.base.raw_encoder.insert_debug_marker(label);
        }
    }
    state.string_offset += len;
}
