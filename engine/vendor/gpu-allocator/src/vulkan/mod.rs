#[cfg(feature = "std")]
use alloc::sync::Arc;
use alloc::{borrow::ToOwned, boxed::Box, string::ToString, vec::Vec};
use core::{fmt, marker::PhantomData};
#[cfg(feature = "std")]
use std::backtrace::Backtrace;

use ash::vk;
use log::{debug, Level};

#[cfg(feature = "visualizer")]
mod visualizer;
#[cfg(feature = "visualizer")]
pub use visualizer::AllocatorVisualizer;

use crate::{
    allocator::{
        AllocationType, AllocatorReport, DedicatedBlockAllocator, FreeListAllocator,
        MemoryBlockReport, SubAllocator,
    },
    AllocationError, AllocationSizes, AllocatorDebugSettings, MemoryLocation, Result,
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AllocationScheme {
    /// Perform a dedicated, driver-managed allocation for the given buffer, allowing
    /// it to perform optimizations on this type of allocation.
    DedicatedBuffer(vk::Buffer),
    /// Perform a dedicated, driver-managed allocation for the given image, allowing
    /// it to perform optimizations on this type of allocation.
    DedicatedImage(vk::Image),
    /// The memory for this resource will be allocated and managed by gpu-allocator.
    GpuAllocatorManaged,
}

#[derive(Clone, Debug)]
pub struct AllocationCreateDesc<'a> {
    /// Name of the allocation, for tracking and debugging purposes
    pub name: &'a str,
    /// Vulkan memory requirements for an allocation
    pub requirements: vk::MemoryRequirements,
    /// Location where the memory allocation should be stored
    pub location: MemoryLocation,
    /// If the resource is linear (buffer / linear texture) or a regular (tiled) texture.
    pub linear: bool,
    /// Determines how this allocation should be managed.
    pub allocation_scheme: AllocationScheme,
}

/// Wrapper type to only mark a raw pointer [`Send`] + [`Sync`] without having to
/// mark the entire [`Allocation`] as such, instead relying on the compiler to
/// auto-implement this or fail if fields are added that violate this constraint
#[derive(Clone, Copy, Debug)]
pub(crate) struct SendSyncPtr(core::ptr::NonNull<core::ffi::c_void>);
// Sending is fine because mapped_ptr does not change based on the thread we are in
unsafe impl Send for SendSyncPtr {}
// Sync is also okay because Sending &Allocation is safe: a mutable reference
// to the data in mapped_ptr is never exposed while `self` is immutably borrowed.
// In order to break safety guarantees, the user needs to `unsafe`ly dereference
// `mapped_ptr` themselves.
unsafe impl Sync for SendSyncPtr {}

pub struct AllocatorCreateDesc {
    pub instance: ash::Instance,
    pub device: ash::Device,
    pub physical_device: vk::PhysicalDevice,
    pub debug_settings: AllocatorDebugSettings,
    pub buffer_device_address: bool,
    pub allocation_sizes: AllocationSizes,
}

/// A piece of allocated memory.
///
/// Could be contained in its own individual underlying memory object or as a sub-region
/// of a larger allocation.
///
/// # Copying data into a CPU-mapped [`Allocation`]
///
/// You'll very likely want to copy data into CPU-mapped [`Allocation`]s in order to send that data to the GPU.
/// Doing this data transfer correctly without invoking undefined behavior can be quite fraught and non-obvious<sup>[\[1\]]</sup>.
///
/// To help you do this correctly, [`Allocation`] implements [`presser::Slab`], which means you can directly
/// pass it in to many of `presser`'s [helper functions] (for example, [`copy_from_slice_to_offset`]).
///
/// In most cases, this will work perfectly. However, note that if you try to use an [`Allocation`] as a
/// [`Slab`] and it is not valid to do so (if it is not CPU-mapped or if its `size > isize::MAX`),
/// you will cause a panic. If you aren't sure about these conditions, you may use [`Allocation::try_as_mapped_slab`].
///
/// ## Example
///
/// Say we've created an [`Allocation`] called `my_allocation`, which is CPU-mapped.
/// ```ignore
/// let mut my_allocation: Allocation = my_allocator.allocate(...)?;
/// ```
///
/// And we want to fill it with some data in the form of a `my_gpu_data: Vec<MyGpuVector>`, defined as such:
///
/// ```ignore
/// // note that this is size(12) but align(16), thus we have 4 padding bytes.
/// // this would mean a `&[MyGpuVector]` is invalid to cast as a `&[u8]`, but
/// // we can still use `presser` to copy it directly in a valid manner.
/// #[repr(C, align(16))]
/// #[derive(Clone, Copy)]
/// struct MyGpuVertex {
///     x: f32,
///     y: f32,
///     z: f32,
/// }
///
/// let my_gpu_data: Vec<MyGpuData> = make_vertex_data();
/// ```
///
/// Depending on how the data we're copying will be used, the Vulkan device may have a minimum
/// alignment requirement for that data:
///
/// ```ignore
/// let min_gpu_align = my_vulkan_device_specifications.min_alignment_thing;
/// ```
///
/// Finally, we can use [`presser::copy_from_slice_to_offset_with_align`] to perform the copy,
/// simply passing `&mut my_allocation` since [`Allocation`] implements [`Slab`].
///
/// ```ignore
/// let copy_record = presser::copy_from_slice_to_offset_with_align(
///     &my_gpu_data[..], // a slice containing all elements of my_gpu_data
///     &mut my_allocation, // our Allocation
///     0, // start as close to the beginning of the allocation as possible
///     min_gpu_align, // the minimum alignment we queried previously
/// )?;
/// ```
///
/// It's important to note that the data may not have actually been copied starting at the requested
/// `start_offset` (0 in the example above) depending on the alignment of the underlying allocation
/// as well as the alignment requirements of `MyGpuVector` and the `min_gpu_align` we passed in. Thus,
/// we can query the `copy_record` for the actual starting offset:
///
/// ```ignore
/// let actual_data_start_offset = copy_record.copy_start_offset;
/// ```
///
/// ## Safety
///
/// It is technically not fully safe to use an [`Allocation`] as a [`presser::Slab`] because we can't validate that the
/// GPU is not using the data in the buffer while `self` is borrowed. However, trying
/// to validate this statically is really hard and the community has basically decided that
/// requiring `unsafe` for functions like this creates too much "unsafe-noise", ultimately making it
/// harder to debug more insidious unsafety that is unrelated to GPU-CPU sync issues.
///
/// So, as would always be the case, you must ensure the GPU
/// is not using the data in `self` for the duration that you hold the returned [`MappedAllocationSlab`].
///
/// [`Slab`]: presser::Slab
/// [`copy_from_slice_to_offset`]: presser::copy_from_slice_to_offset
/// [helper functions]: presser#functions
/// [\[1\]]: presser#motivation
#[derive(Debug)]
pub struct Allocation {
    chunk_id: Option<core::num::NonZeroU64>,
    offset: u64,
    size: u64,
    memory_block_index: usize,
    memory_type_index: usize,
    device_memory: vk::DeviceMemory,
    mapped_ptr: Option<SendSyncPtr>,
    dedicated_allocation: bool,
    memory_properties: vk::MemoryPropertyFlags,
    name: Option<Box<str>>,
}

impl Allocation {
    /// Tries to borrow the CPU-mapped memory that backs this allocation as a [`presser::Slab`], which you can then
    /// use to safely copy data into the raw, potentially-uninitialized buffer.
    /// See [the documentation of Allocation][Allocation#example] for an example of this.
    ///
    /// Returns [`None`] if `self.mapped_ptr()` is `None`, or if `self.size()` is greater than `isize::MAX` because
    /// this could lead to undefined behavior.
    ///
    /// Note that [`Allocation`] implements [`Slab`] natively, so you can actually pass this allocation as a [`Slab`]
    /// directly. However, if `self` is not actually a valid [`Slab`] (this function would return `None` as described above),
    /// then trying to use it as a [`Slab`] will panic.
    ///
    /// # Safety
    ///
    /// See the note about safety in [the documentation of Allocation][Allocation#safety]
    ///
    /// [`Slab`]: presser::Slab
    // best to be explicit where the lifetime is coming from since we're doing unsafe things
    // and relying on an inferred lifetime type in the PhantomData below
    #[allow(clippy::needless_lifetimes)]
    pub fn try_as_mapped_slab<'a>(&'a mut self) -> Option<MappedAllocationSlab<'a>> {
        let mapped_ptr = self.mapped_ptr()?.cast().as_ptr();

        if self.size > isize::MAX as _ {
            return None;
        }

        // this will always succeed since size is <= isize::MAX which is < usize::MAX
        let size = self.size as usize;

        Some(MappedAllocationSlab {
            _borrowed_alloc: PhantomData,
            mapped_ptr,
            size,
        })
    }

    pub fn chunk_id(&self) -> Option<core::num::NonZeroU64> {
        self.chunk_id
    }

    ///Returns the [`vk::MemoryPropertyFlags`] of this allocation.
    pub fn memory_properties(&self) -> vk::MemoryPropertyFlags {
        self.memory_properties
    }

    /// Returns the [`vk::DeviceMemory`] object that is backing this allocation.
    ///
    /// This memory object can be shared with multiple other allocations and shouldn't be freed or allocated from
    /// without this library, because that will lead to undefined behavior.
    ///
    /// # Safety
    /// The result of this function can safely be passed into [`ash::Device::bind_buffer_memory()`],
    /// [`ash::Device::bind_image_memory()`] etc. It is exposed for this reason.  Keep in mind to
    /// also pass [`Self::offset()`] along to those.
    ///
    /// Also, this [`Allocation`] must not be [`Allocator::free()`]d while such a created resource
    /// on this [`vk::DeviceMemory`] is still live.
    pub unsafe fn memory(&self) -> vk::DeviceMemory {
        self.device_memory
    }

    /// Returns [`true`] if this allocation is using a dedicated underlying allocation.
    pub fn is_dedicated(&self) -> bool {
        self.dedicated_allocation
    }

    /// Returns the offset of the allocation on the [`vk::DeviceMemory`].
    /// When binding the memory to a buffer or image, this offset needs to be supplied as well.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Returns the size of the allocation
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Returns a valid mapped pointer if the memory is host visible, otherwise it will return None.
    /// The pointer already points to the exact memory region of the suballocation, so no offset needs to be applied.
    pub fn mapped_ptr(&self) -> Option<core::ptr::NonNull<core::ffi::c_void>> {
        self.mapped_ptr.map(|SendSyncPtr(p)| p)
    }

    /// Returns a valid mapped slice if the memory is host visible, otherwise it will return None.
    /// The slice already references the exact memory region of the allocation, so no offset needs to be applied.
    pub fn mapped_slice(&self) -> Option<&[u8]> {
        self.mapped_ptr().map(|ptr| unsafe {
            core::slice::from_raw_parts(ptr.cast().as_ptr(), self.size as usize)
        })
    }

    /// Returns a valid mapped mutable slice if the memory is host visible, otherwise it will return None.
    /// The slice already references the exact memory region of the allocation, so no offset needs to be applied.
    pub fn mapped_slice_mut(&mut self) -> Option<&mut [u8]> {
        self.mapped_ptr().map(|ptr| unsafe {
            core::slice::from_raw_parts_mut(ptr.cast().as_ptr(), self.size as usize)
        })
    }

    pub fn is_null(&self) -> bool {
        self.chunk_id.is_none()
    }
}

impl Default for Allocation {
    fn default() -> Self {
        Self {
            chunk_id: None,
            offset: 0,
            size: 0,
            memory_block_index: !0,
            memory_type_index: !0,
            device_memory: vk::DeviceMemory::null(),
            mapped_ptr: None,
            memory_properties: vk::MemoryPropertyFlags::empty(),
            name: None,
            dedicated_allocation: false,
        }
    }
}

/// A wrapper struct over a borrowed [`Allocation`] that infallibly implements [`presser::Slab`].
///
/// This type should be acquired by calling [`Allocation::try_as_mapped_slab`].
pub struct MappedAllocationSlab<'a> {
    _borrowed_alloc: PhantomData<&'a mut Allocation>,
    mapped_ptr: *mut u8,
    size: usize,
}

// SAFETY: See the safety comment of Allocation::as_mapped_slab above.
unsafe impl presser::Slab for MappedAllocationSlab<'_> {
    fn base_ptr(&self) -> *const u8 {
        self.mapped_ptr
    }

    fn base_ptr_mut(&mut self) -> *mut u8 {
        self.mapped_ptr
    }

    fn size(&self) -> usize {
        self.size
    }
}

// SAFETY: See the safety comment of Allocation::as_mapped_slab above.
unsafe impl presser::Slab for Allocation {
    fn base_ptr(&self) -> *const u8 {
        self.mapped_ptr
            .expect("tried to use a non-mapped Allocation as a Slab")
            .0
            .as_ptr()
            .cast()
    }

    fn base_ptr_mut(&mut self) -> *mut u8 {
        self.mapped_ptr
            .expect("tried to use a non-mapped Allocation as a Slab")
            .0
            .as_ptr()
            .cast()
    }

    fn size(&self) -> usize {
        if self.size > isize::MAX as _ {
            panic!("tried to use an Allocation with size > isize::MAX as a Slab")
        }
        // this will always work if the above passed
        self.size as usize
    }
}

#[derive(Debug)]
pub(crate) struct MemoryBlock {
    pub(crate) device_memory: vk::DeviceMemory,
    pub(crate) size: u64,
    pub(crate) mapped_ptr: Option<SendSyncPtr>,
    pub(crate) sub_allocator: Box<dyn SubAllocator>,
    #[cfg(feature = "visualizer")]
    pub(crate) dedicated_allocation: bool,
}

impl MemoryBlock {
    fn new(
        device: &ash::Device,
        size: u64,
        mem_type_index: usize,
        mapped: bool,
        buffer_device_address: bool,
        allocation_scheme: AllocationScheme,
        requires_personal_block: bool,
    ) -> Result<Self> {
        let device_memory = {
            let alloc_info = vk::MemoryAllocateInfo::default()
                .allocation_size(size)
                .memory_type_index(mem_type_index as u32);

            let allocation_flags = vk::MemoryAllocateFlags::DEVICE_ADDRESS;
            let mut flags_info = vk::MemoryAllocateFlagsInfo::default().flags(allocation_flags);
            // TODO(manon): Test this based on if the device has this feature enabled or not
            let alloc_info = if buffer_device_address {
                alloc_info.push_next(&mut flags_info)
            } else {
                alloc_info
            };

            // Flag the memory as dedicated if required.
            let mut dedicated_memory_info = vk::MemoryDedicatedAllocateInfo::default();
            let alloc_info = match allocation_scheme {
                AllocationScheme::DedicatedBuffer(buffer) => {
                    dedicated_memory_info = dedicated_memory_info.buffer(buffer);
                    alloc_info.push_next(&mut dedicated_memory_info)
                }
                AllocationScheme::DedicatedImage(image) => {
                    dedicated_memory_info = dedicated_memory_info.image(image);
                    alloc_info.push_next(&mut dedicated_memory_info)
                }
                AllocationScheme::GpuAllocatorManaged => alloc_info,
            };

            // NVForever (#1429): a slow vkAllocateMemory is logged, so a single slow
            // frame in a system that only writes a buffer can be told apart.
            let t0 = std::time::Instant::now();
            let memory = unsafe { device.allocate_memory(&alloc_info, None) }.map_err(|e| match e {
                vk::Result::ERROR_OUT_OF_DEVICE_MEMORY => AllocationError::OutOfMemory,
                e => AllocationError::Internal(format!(
                    "Unexpected error in vkAllocateMemory: {e:?}"
                )),
            })?;
            {
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if ms >= SLOW_ALLOCATE_MS {
                    log::info!(
                        "gpu memory: vkAllocateMemory of {:.1} MiB (memory type {mem_type_index}, {}{}) took {ms:.1} ms",
                        size as f64 / (1024.0 * 1024.0),
                        if mapped { "host-visible" } else { "device-local" },
                        if allocation_scheme == AllocationScheme::GpuAllocatorManaged && !requires_personal_block { ", a general block" } else { ", dedicated" },
                    );
                }
            }
            memory
        };

        let mapped_ptr = mapped
            .then(|| {
                unsafe {
                    device.map_memory(
                        device_memory,
                        0,
                        vk::WHOLE_SIZE,
                        vk::MemoryMapFlags::empty(),
                    )
                }
                .map_err(|e| {
                    unsafe { device.free_memory(device_memory, None) };
                    AllocationError::FailedToMap(e.to_string())
                })
                .and_then(|p| {
                    core::ptr::NonNull::new(p).map(SendSyncPtr).ok_or_else(|| {
                        AllocationError::FailedToMap("Returned mapped pointer is null".to_owned())
                    })
                })
            })
            .transpose()?;

        let sub_allocator: Box<dyn SubAllocator> = if allocation_scheme
            != AllocationScheme::GpuAllocatorManaged
            || requires_personal_block
        {
            Box::new(DedicatedBlockAllocator::new(size))
        } else {
            Box::new(FreeListAllocator::new(size))
        };

        Ok(Self {
            device_memory,
            size,
            mapped_ptr,
            sub_allocator,
            #[cfg(feature = "visualizer")]
            dedicated_allocation: allocation_scheme != AllocationScheme::GpuAllocatorManaged,
        })
    }

    fn destroy(self, device: &ash::Device) {
        if self.mapped_ptr.is_some() {
            unsafe { device.unmap_memory(self.device_memory) };
        }

        unsafe { device.free_memory(self.device_memory, None) };
    }
}

#[derive(Debug)]
pub(crate) struct MemoryType {
    pub(crate) memory_blocks: Vec<Option<MemoryBlock>>,
    pub(crate) memory_properties: vk::MemoryPropertyFlags,
    pub(crate) memory_type_index: usize,
    pub(crate) heap_index: usize,
    pub(crate) mappable: bool,
    pub(crate) active_general_blocks: usize,
    pub(crate) buffer_device_address: bool,
}

impl MemoryType {
    fn allocate(
        &mut self,
        device: &ash::Device,
        desc: &AllocationCreateDesc<'_>,
        granularity: u64,
        #[cfg(feature = "std")] backtrace: Arc<Backtrace>,
        allocation_sizes: &AllocationSizes,
    ) -> Result<Allocation> {
        let allocation_type = if desc.linear {
            AllocationType::Linear
        } else {
            AllocationType::NonLinear
        };

        let is_host = self
            .memory_properties
            .contains(vk::MemoryPropertyFlags::HOST_VISIBLE);

        let memblock_size = allocation_sizes.get_memblock_size(is_host, self.active_general_blocks);

        let size = desc.requirements.size;
        let alignment = desc.requirements.alignment;

        let dedicated_allocation = desc.allocation_scheme != AllocationScheme::GpuAllocatorManaged;
        let requires_personal_block = size > memblock_size;

        // Create a dedicated block for large memory allocations or allocations that require dedicated memory allocations.
        if dedicated_allocation || requires_personal_block {
            let mem_block = MemoryBlock::new(
                device,
                size,
                self.memory_type_index,
                self.mappable,
                self.buffer_device_address,
                desc.allocation_scheme,
                requires_personal_block,
            )?;

            let mut block_index = None;
            for (i, block) in self.memory_blocks.iter().enumerate() {
                if block.is_none() {
                    block_index = Some(i);
                    break;
                }
            }

            let block_index = match block_index {
                Some(i) => {
                    self.memory_blocks[i].replace(mem_block);
                    i
                }
                None => {
                    self.memory_blocks.push(Some(mem_block));
                    self.memory_blocks.len() - 1
                }
            };

            let mem_block = self.memory_blocks[block_index]
                .as_mut()
                .ok_or_else(|| AllocationError::Internal("Memory block must be Some".into()))?;

            let (offset, chunk_id) = mem_block.sub_allocator.allocate(
                size,
                alignment,
                allocation_type,
                granularity,
                desc.name,
                #[cfg(feature = "std")]
                backtrace,
            )?;

            return Ok(Allocation {
                chunk_id: Some(chunk_id),
                offset,
                size,
                memory_block_index: block_index,
                memory_type_index: self.memory_type_index,
                device_memory: mem_block.device_memory,
                mapped_ptr: mem_block.mapped_ptr,
                memory_properties: self.memory_properties,
                name: Some(desc.name.into()),
                dedicated_allocation,
            });
        }

        let mut empty_block_index = None;
        for (mem_block_i, mem_block) in self.memory_blocks.iter_mut().enumerate().rev() {
            if let Some(mem_block) = mem_block {
                let allocation = mem_block.sub_allocator.allocate(
                    size,
                    alignment,
                    allocation_type,
                    granularity,
                    desc.name,
                    #[cfg(feature = "std")]
                    backtrace.clone(),
                );

                match allocation {
                    Ok((offset, chunk_id)) => {
                        let mapped_ptr = if let Some(SendSyncPtr(mapped_ptr)) = mem_block.mapped_ptr
                        {
                            let offset_ptr = unsafe { mapped_ptr.as_ptr().add(offset as usize) };
                            core::ptr::NonNull::new(offset_ptr).map(SendSyncPtr)
                        } else {
                            None
                        };
                        return Ok(Allocation {
                            chunk_id: Some(chunk_id),
                            offset,
                            size,
                            memory_block_index: mem_block_i,
                            memory_type_index: self.memory_type_index,
                            device_memory: mem_block.device_memory,
                            memory_properties: self.memory_properties,
                            mapped_ptr,
                            dedicated_allocation: false,
                            name: Some(desc.name.into()),
                        });
                    }
                    Err(err) => match err {
                        AllocationError::OutOfMemory => {} // Block is full, continue search.
                        _ => return Err(err),              // Unhandled error, return.
                    },
                }
            } else if empty_block_index.is_none() {
                empty_block_index = Some(mem_block_i);
            }
        }

        let new_memory_block = MemoryBlock::new(
            device,
            memblock_size,
            self.memory_type_index,
            self.mappable,
            self.buffer_device_address,
            desc.allocation_scheme,
            false,
        )?;

        let new_block_index = if let Some(block_index) = empty_block_index {
            self.memory_blocks[block_index] = Some(new_memory_block);
            block_index
        } else {
            self.memory_blocks.push(Some(new_memory_block));
            self.memory_blocks.len() - 1
        };

        self.active_general_blocks += 1;

        let mem_block = self.memory_blocks[new_block_index]
            .as_mut()
            .ok_or_else(|| AllocationError::Internal("Memory block must be Some".into()))?;
        let allocation = mem_block.sub_allocator.allocate(
            size,
            alignment,
            allocation_type,
            granularity,
            desc.name,
            #[cfg(feature = "std")]
            backtrace,
        );
        let (offset, chunk_id) = match allocation {
            Ok(value) => value,
            Err(err) => match err {
                AllocationError::OutOfMemory => {
                    return Err(AllocationError::Internal(
                        "Allocation that must succeed failed. This is a bug in the allocator."
                            .into(),
                    ))
                }
                _ => return Err(err),
            },
        };

        let mapped_ptr = if let Some(SendSyncPtr(mapped_ptr)) = mem_block.mapped_ptr {
            let offset_ptr = unsafe { mapped_ptr.as_ptr().add(offset as usize) };
            core::ptr::NonNull::new(offset_ptr).map(SendSyncPtr)
        } else {
            None
        };

        Ok(Allocation {
            chunk_id: Some(chunk_id),
            offset,
            size,
            memory_block_index: new_block_index,
            memory_type_index: self.memory_type_index,
            device_memory: mem_block.device_memory,
            mapped_ptr,
            memory_properties: self.memory_properties,
            name: Some(desc.name.into()),
            dedicated_allocation: false,
        })
    }

    #[allow(clippy::needless_pass_by_value)]
    fn free(&mut self, allocation: Allocation, device: &ash::Device) -> Result<()> {
        let block_idx = allocation.memory_block_index;

        // NVForever patch (engine/vendor/README.md): an emptied general block is also kept
        // while fewer than KEEP_EMPTY_GENERAL_BLOCKS other empty general blocks of this
        // memory type exist. Upstream destroys it at once, so a frame whose short-lived
        // staging spilled out of the kept block made and freed a fresh 128 MiB block every
        // frame (about 285 a second in a capture), each zeroed and paged in by Windows,
        // stalling frames by 100-800 ms late in long sessions.
        let empty_general_others = self
            .memory_blocks
            .iter()
            .enumerate()
            .filter(|(i, b)| *i != block_idx && b.as_ref().is_some_and(|b| b.sub_allocator.supports_general_allocations() && b.sub_allocator.is_empty()))
            .count();

        let mem_block = self.memory_blocks[block_idx]
            .as_mut()
            .ok_or_else(|| AllocationError::Internal("Memory block must be Some.".into()))?;

        mem_block.sub_allocator.free(allocation.chunk_id)?;

        // We only want to destroy this now-empty block if it is either a dedicated/personal
        // allocation, or a block supporting sub-allocations that is not the last one (ensuring
        // there's always at least one block/allocator readily available).
        let is_dedicated_or_not_last_general_block = !mem_block.sub_allocator.supports_general_allocations()
            || (self.active_general_blocks > 1 && empty_general_others >= KEEP_EMPTY_GENERAL_BLOCKS);
        if mem_block.sub_allocator.is_empty() && is_dedicated_or_not_last_general_block {
            let block = self.memory_blocks[block_idx]
                .take()
                .ok_or_else(|| AllocationError::Internal("Memory block must be Some.".into()))?;

            if block.sub_allocator.supports_general_allocations() {
                self.active_general_blocks -= 1;
            }

            block.destroy(device);
        }

        Ok(())
    }
}

/// Empty general blocks kept per memory type for reuse besides the one upstream keeps
/// (NVForever patch, see `MemoryType::free`).
const KEEP_EMPTY_GENERAL_BLOCKS: usize = 2;

/// NVForever (#1429): a vkAllocateMemory at least this long (milliseconds) is logged.
const SLOW_ALLOCATE_MS: f64 = 1.0;

/// NVForever: one read per live block. Byte counts include alignment padding exactly
/// as in `generate_report`. Local includes mapped local heaps, including ReBAR.
/// Only an empty block can be returned without moving live resources.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct NvfBlockTotals {
    pub blocks: u64,
    pub filled: u64,
    pub held: u64,
    pub local_blocks: u64,
    pub local_filled: u64,
    pub local_held: u64,
    pub mapped_local_filled: u64,
    pub mapped_local_held: u64,
    pub empty_local: u64,
    pub empty_local_bytes: u64,
    pub sparse_local: u64,
    pub sparse_local_filled: u64,
    pub sparse_local_held: u64,
}

impl NvfBlockTotals {
    fn read(types: &[MemoryType], heaps: &[vk::MemoryHeap]) -> Self {
        let mut s = Self::default();
        for t in types {
            let local = heaps[t.heap_index]
                .flags
                .contains(vk::MemoryHeapFlags::DEVICE_LOCAL);
            for b in t.memory_blocks.iter().flatten() {
                let filled = b.sub_allocator.allocated();
                s.blocks += 1;
                s.filled += filled;
                s.held += b.size;
                if !local {
                    continue;
                }
                s.local_blocks += 1;
                s.local_filled += filled;
                s.local_held += b.size;
                if t.mappable {
                    s.mapped_local_filled += filled;
                    s.mapped_local_held += b.size;
                }
                if filled == 0 {
                    s.empty_local += 1;
                    s.empty_local_bytes += b.size;
                } else if filled <= b.size / 10 {
                    s.sparse_local += 1;
                    s.sparse_local_filled += filled;
                    s.sparse_local_held += b.size;
                }
            }
        }
        s
    }
}

#[cfg(all(test, not(feature = "visualizer")))]
mod nvf_block_tests {
    use super::*;

    fn block(size: u64, parts: &[u64]) -> Option<MemoryBlock> {
        let mut a = FreeListAllocator::new(size);
        for &part in parts {
            a.allocate(
                part,
                64,
                AllocationType::NonLinear,
                64,
                "w",
                #[cfg(feature = "std")]
                Arc::new(Backtrace::disabled()),
            )
            .expect("test block fits");
        }
        Some(MemoryBlock {
            size,
            device_memory: vk::DeviceMemory::null(),
            mapped_ptr: None,
            sub_allocator: Box::new(a),
        })
    }

    fn kind(heap_index: usize, mappable: bool, blocks: Vec<Option<MemoryBlock>>) -> MemoryType {
        MemoryType {
            memory_blocks: blocks,
            heap_index,
            mappable,
            memory_properties: vk::MemoryPropertyFlags::empty(),
            memory_type_index: 0,
            buffer_device_address: false,
            active_general_blocks: 0,
        }
    }

    #[test]
    fn block_totals_include_padding_and_split_host_empty_and_sparse() {
        let heaps = [
            vk::MemoryHeap::default(),
            vk::MemoryHeap::default().flags(vk::MemoryHeapFlags::DEVICE_LOCAL),
        ];
        let types = [
            kind(
                1,
                false,
                vec![None, block(1024, &[1, 16]), block(1024, &[])],
            ),
            kind(1, true, vec![block(512, &[90])]),
            kind(0, true, vec![block(4096, &[1, 1]), block(512, &[])]),
        ];
        let s = NvfBlockTotals::read(&types, &heaps);
        let reported: u64 = types
            .iter()
            .flat_map(|t| t.memory_blocks.iter().flatten())
            .flat_map(|b| b.sub_allocator.report_allocations())
            .map(|a| a.size)
            .sum();
        assert_eq!(s.filled, reported);
        assert_eq!((s.blocks, s.held, s.filled), (5, 7168, 235));
        assert_eq!(
            (s.local_blocks, s.local_held, s.local_filled),
            (3, 2560, 170)
        );
        assert_eq!((s.mapped_local_held, s.mapped_local_filled), (512, 90));
        assert_eq!((s.empty_local, s.empty_local_bytes), (1, 1024));
        assert_eq!(
            (s.sparse_local, s.sparse_local_held, s.sparse_local_filled),
            (1, 1024, 80)
        );
    }
}

// NVForever. Optional capture for allocator replay. A binary record contains byte counts,
// suballocation offsets and a resource class. No handles, pointers, names or asset data.
// Only the worker receiving the totals writes the batches, after unlocking the allocator.
mod nvf_events {
    use super::*;
    use alloc::sync::Arc;
    use std::{
        fs::File,
        io::Write,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };
    const ROW: usize = 56;
    const PER_BATCH: usize = 65_536;
    const LIMIT: u32 = 1_048_576;
    const CAPACITY: usize = ROW * PER_BATCH;

    pub(super) struct Recorder {
        file: Arc<File>,
        start: Instant,
        base_us: u64,
        seq: u32,
        bytes: Vec<u8>,
    }
    pub struct Packet {
        file: Arc<File>,
        bytes: Vec<u8>,
    }
    impl Packet {
        pub fn save(self) {
            if let Err(e) = (&*self.file).write_all(&self.bytes) {
                log::warn!("NVF_BLOCK_TRACE write: {e}");
            }
        }
    }
    impl Recorder {
        pub(super) fn from_environment() -> Option<Self> {
            let path = std::env::var_os("NVF_BLOCK_TRACE").filter(|p| !p.is_empty())?;
            let file = match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(f) => f,
                Err(e) => {
                    log::warn!("NVF_BLOCK_TRACE disabled: {e}");
                    return None;
                }
            };
            Self::new(file)
        }
        pub(super) fn new(file: File) -> Option<Self> {
            Some(Self {
                file: Arc::new(file),
                start: Instant::now(),
                base_us: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()?
                    .as_micros() as u64,
                seq: 0,
                bytes: Vec::with_capacity(CAPACITY),
            })
        }
        pub(super) fn take(&mut self) -> Option<Packet> {
            if self.bytes.is_empty() {
                return None;
            }
            Some(Packet {
                file: self.file.clone(),
                bytes: core::mem::replace(&mut self.bytes, Vec::with_capacity(CAPACITY)),
            })
        }
        pub(super) fn record(
            &mut self,
            t: &MemoryType,
            local: bool,
            page: u64,
            key: (usize, u64, u64),
            desc: Option<&AllocationCreateDesc<'_>>,
        ) {
            if self.seq >= LIMIT {
                return;
            }
            self.seq += 1;
            if self.bytes.len() >= CAPACITY {
                return;
            } // nonconsecutive seq invalidates a replay
            let (index, offset, size) = key;
            let (held, filled, general) =
                t.memory_blocks[index].as_ref().map_or((0, 0, false), |b| {
                    (
                        b.size,
                        b.sub_allocator.allocated(),
                        b.sub_allocator.supports_general_allocations(),
                    )
                });
            let (kind, align, linear) = desc.map_or((0, 0, false), |a| {
                let name = a.name;
                let kind = if name.starts_with("textures\\") || name.starts_with("textures/") {
                    1
                } else if name.contains("Staging") || name.contains("staging") {
                    2
                } else if name.starts_with("general mesh slab") {
                    3
                } else if name.starts_with("dds texture") {
                    4
                } else if a.linear {
                    5
                } else {
                    6
                };
                (
                    kind,
                    a.requirements.alignment.trailing_zeros() as u8,
                    a.linear,
                )
            });
            let flags = u8::from(local)
                | u8::from(t.mappable) << 1
                | u8::from(linear) << 2
                | u8::from(general) << 3;
            let now = self.base_us + self.start.elapsed().as_micros() as u64;
            let buf = &mut self.bytes;
            for v in [now, offset, size, held, filled] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            buf.extend_from_slice(&self.seq.to_le_bytes());
            buf.extend_from_slice(&(index as u32).to_le_bytes());
            buf.extend_from_slice(&[
                t.memory_type_index as u8,
                t.heap_index as u8,
                flags,
                align,
                page.trailing_zeros() as u8,
                kind,
                b'N',
                1,
            ]);
        }
    }
}
pub use nvf_events::Packet as NvfBlockPacket;

pub struct Allocator {
    nvf_record: Option<nvf_events::Recorder>,
    pub(crate) memory_types: Vec<MemoryType>,
    pub(crate) memory_heaps: Vec<vk::MemoryHeap>,
    device: ash::Device,
    pub(crate) buffer_image_granularity: u64,
    pub(crate) debug_settings: AllocatorDebugSettings,
    allocation_sizes: AllocationSizes,
}

impl fmt::Debug for Allocator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.generate_report().fmt(f)
    }
}

impl Allocator {
    pub fn new(desc: &AllocatorCreateDesc) -> Result<Self> {
        if desc.physical_device == vk::PhysicalDevice::null() {
            return Err(AllocationError::InvalidAllocatorCreateDesc(
                "AllocatorCreateDesc field `physical_device` is null.".into(),
            ));
        }

        let mem_props = unsafe {
            desc.instance
                .get_physical_device_memory_properties(desc.physical_device)
        };

        let memory_types = &mem_props.memory_types_as_slice();
        let memory_heaps = mem_props.memory_heaps_as_slice().to_vec();

        if desc.debug_settings.log_memory_information {
            debug!("memory type count: {}", mem_props.memory_type_count);
            debug!("memory heap count: {}", mem_props.memory_heap_count);

            for (i, mem_type) in memory_types.iter().enumerate() {
                let flags = mem_type.property_flags;
                debug!(
                    "memory type[{}]: prop flags: 0x{:x}, heap[{}]",
                    i,
                    flags.as_raw(),
                    mem_type.heap_index,
                );
            }
            for (i, heap) in memory_heaps.iter().enumerate() {
                debug!(
                    "heap[{}] flags: 0x{:x}, size: {} MiB",
                    i,
                    heap.flags.as_raw(),
                    heap.size / (1024 * 1024)
                );
            }
        }

        let memory_types = memory_types
            .iter()
            .enumerate()
            .map(|(i, mem_type)| MemoryType {
                memory_blocks: Vec::default(),
                memory_properties: mem_type.property_flags,
                memory_type_index: i,
                heap_index: mem_type.heap_index as usize,
                mappable: mem_type
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::HOST_VISIBLE),
                active_general_blocks: 0,
                buffer_device_address: desc.buffer_device_address,
            })
            .collect::<Vec<_>>();

        let physical_device_properties = unsafe {
            desc.instance
                .get_physical_device_properties(desc.physical_device)
        };

        let granularity = physical_device_properties.limits.buffer_image_granularity;

        Ok(Self {
            memory_types,
            memory_heaps,
            device: desc.device.clone(),
            buffer_image_granularity: granularity,
            debug_settings: desc.debug_settings,
            allocation_sizes: desc.allocation_sizes,
            nvf_record: nvf_events::Recorder::from_environment(),
        })
    }

    /// NVForever: take a bounded trace batch for writing after unlocking.
    pub fn nvf_take_blocks(&mut self) -> Option<NvfBlockPacket> {
        self.nvf_record.as_mut().and_then(nvf_events::Recorder::take)
    }

    pub fn allocate(&mut self, desc: &AllocationCreateDesc<'_>) -> Result<Allocation> {
        let a = self.nvf_allocate(desc)?;
        if let Some(events) = &mut self.nvf_record {
            let t = &self.memory_types[a.memory_type_index];
            let local = self.memory_heaps[t.heap_index].flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL);
            events.record(t, local, self.buffer_image_granularity,
                (a.memory_block_index, a.offset, a.size), Some(desc));
        }
        Ok(a)
    }

    fn nvf_allocate(&mut self, desc: &AllocationCreateDesc<'_>) -> Result<Allocation> {
        let size = desc.requirements.size;
        let alignment = desc.requirements.alignment;

        #[cfg(feature = "std")]
        let backtrace = Arc::new(if self.debug_settings.store_stack_traces {
            Backtrace::force_capture()
        } else {
            Backtrace::disabled()
        });

        if self.debug_settings.log_allocations {
            debug!(
                "Allocating `{}` of {} bytes with an alignment of {}.",
                &desc.name, size, alignment
            );
            #[cfg(feature = "std")]
            if self.debug_settings.log_stack_traces {
                let backtrace = Backtrace::force_capture();
                debug!("Allocation stack trace: {backtrace}");
            }
        }

        if size == 0 || !alignment.is_power_of_two() {
            return Err(AllocationError::InvalidAllocationCreateDesc);
        }

        if desc.location == MemoryLocation::CpuToGpu {
            let candidates = cpu_to_gpu_memory_type_candidates(
                self.memory_types
                    .iter()
                    .map(|mt| (mt.memory_type_index, mt.memory_properties)),
                desc.requirements.memory_type_bits,
            );
            let mut heap_sizes = [0u64; 32];
            for &idx in candidates.as_slice() {
                heap_sizes[idx] = self.memory_heaps[self.memory_types[idx].heap_index].size;
            }
            let memory_types = &mut self.memory_types;
            let device = &self.device;
            let buffer_image_granularity = self.buffer_image_granularity;
            let allocation_sizes = &self.allocation_sizes;
            return try_allocate_in_order(
                candidates.as_slice(),
                size,
                |idx| heap_sizes[idx],
                |idx| {
                    memory_types[idx].allocate(
                        device,
                        desc,
                        buffer_image_granularity,
                        #[cfg(feature = "std")]
                        backtrace.clone(),
                        allocation_sizes,
                    )
                },
            );
        }

        let mem_loc_preferred_bits = match desc.location {
            MemoryLocation::GpuOnly => vk::MemoryPropertyFlags::DEVICE_LOCAL,
            MemoryLocation::GpuToCpu => {
                vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT
                    | vk::MemoryPropertyFlags::HOST_CACHED
            }
            MemoryLocation::CpuToGpu | MemoryLocation::Unknown => vk::MemoryPropertyFlags::empty(),
        };
        let mut memory_type_index_opt =
            self.find_memorytype_index(&desc.requirements, mem_loc_preferred_bits);

        if memory_type_index_opt.is_none() {
            let mem_loc_required_bits = match desc.location {
                MemoryLocation::GpuOnly => vk::MemoryPropertyFlags::DEVICE_LOCAL,
                MemoryLocation::CpuToGpu | MemoryLocation::GpuToCpu => {
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
                }
                MemoryLocation::Unknown => vk::MemoryPropertyFlags::empty(),
            };

            memory_type_index_opt =
                self.find_memorytype_index(&desc.requirements, mem_loc_required_bits);
        }

        let memory_type_index = match memory_type_index_opt {
            Some(x) => x as usize,
            None => return Err(AllocationError::NoCompatibleMemoryTypeFound),
        };

        //Do not try to create a block if the heap is smaller than the required size (avoids validation warnings).
        let memory_type = &mut self.memory_types[memory_type_index];
        if size > self.memory_heaps[memory_type.heap_index].size {
            Err(AllocationError::OutOfMemory)
        } else {
            memory_type.allocate(
                &self.device,
                desc,
                self.buffer_image_granularity,
                #[cfg(feature = "std")]
                backtrace,
                &self.allocation_sizes,
            )
        }
    }

    pub fn free(&mut self, allocation: Allocation) -> Result<()> {
        if self.debug_settings.log_frees {
            let name = allocation.name.as_deref().unwrap_or("<null>");
            debug!("Freeing `{name}`.");
            #[cfg(feature = "std")]
            if self.debug_settings.log_stack_traces {
                let backtrace = Backtrace::force_capture();
                debug!("Free stack trace: {backtrace}");
            }
        }

        if allocation.is_null() {
            return Ok(());
        }

        let t = &mut self.memory_types[allocation.memory_type_index];
        let key = (allocation.memory_block_index, allocation.offset, allocation.size);
        t.free(allocation, &self.device)?;
        if let Some(events) = &mut self.nvf_record {
            let local = self.memory_heaps[t.heap_index].flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL);
            events.record(t, local, self.buffer_image_granularity, key, None);
        }

        Ok(())
    }

    pub fn rename_allocation(&mut self, allocation: &mut Allocation, name: &str) -> Result<()> {
        allocation.name = Some(name.into());

        if allocation.is_null() {
            return Ok(());
        }

        let mem_type = &mut self.memory_types[allocation.memory_type_index];
        let mem_block = mem_type.memory_blocks[allocation.memory_block_index]
            .as_mut()
            .ok_or_else(|| AllocationError::Internal("Memory block must be Some.".into()))?;

        mem_block
            .sub_allocator
            .rename_allocation(allocation.chunk_id, name)?;

        Ok(())
    }

    pub fn report_memory_leaks(&self, log_level: Level) {
        for (mem_type_i, mem_type) in self.memory_types.iter().enumerate() {
            for (block_i, mem_block) in mem_type.memory_blocks.iter().enumerate() {
                if let Some(mem_block) = mem_block {
                    mem_block
                        .sub_allocator
                        .report_memory_leaks(log_level, mem_type_i, block_i);
                }
            }
        }
    }

    fn find_memorytype_index(
        &self,
        memory_req: &vk::MemoryRequirements,
        flags: vk::MemoryPropertyFlags,
    ) -> Option<u32> {
        self.memory_types
            .iter()
            .find(|memory_type| {
                (1 << memory_type.memory_type_index) & memory_req.memory_type_bits != 0
                    && memory_type.memory_properties.contains(flags)
            })
            .map(|memory_type| memory_type.memory_type_index as _)
    }

    /// NVForever: totals under the same lock, without cloning names or sorting allocations.
    #[must_use]
    pub fn nvf_block_totals(&self) -> NvfBlockTotals {
        NvfBlockTotals::read(&self.memory_types, &self.memory_heaps)
    }

    pub fn generate_report(&self) -> AllocatorReport {
        let mut allocations = vec![];
        let mut blocks = vec![];
        let mut total_capacity_bytes = 0;

        for memory_type in &self.memory_types {
            for block in memory_type.memory_blocks.iter().flatten() {
                total_capacity_bytes += block.size;
                let first_allocation = allocations.len();
                allocations.extend(block.sub_allocator.report_allocations());
                blocks.push(MemoryBlockReport {
                    size: block.size,
                    allocations: first_allocation..allocations.len(),
                });
            }
        }

        let total_allocated_bytes = allocations.iter().map(|report| report.size).sum();

        AllocatorReport {
            allocations,
            blocks,
            total_allocated_bytes,
            total_capacity_bytes,
        }
    }

    /// Current total capacity of memory blocks allocated on the device, in bytes
    pub fn capacity(&self) -> u64 {
        let mut total_capacity_bytes = 0;

        for memory_type in &self.memory_types {
            for block in memory_type.memory_blocks.iter().flatten() {
                total_capacity_bytes += block.size;
            }
        }

        total_capacity_bytes
    }
}

impl Drop for Allocator {
    fn drop(&mut self) {
        if self.debug_settings.log_leaks_on_shutdown {
            self.report_memory_leaks(Level::Warn);
        }

        // Free all remaining memory blocks
        for mem_type in self.memory_types.iter_mut() {
            for mem_block in mem_type.memory_blocks.iter_mut() {
                let block = mem_block.take();
                if let Some(block) = block {
                    block.destroy(&self.device);
                }
            }
        }
    }
}

/// Priority-ordered Vulkan memory type indices eligible for `MemoryLocation::CpuToGpu`.
///
/// Vulkan limits `memoryTypeCount` to `VK_MAX_MEMORY_TYPES` (32), so storing candidates
/// inline avoids any heap allocation on the allocation hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuToGpuCandidates {
    indices: [usize; 32],
    len: usize,
}

impl CpuToGpuCandidates {
    #[inline]
    pub fn as_slice(&self) -> &[usize] {
        &self.indices[..self.len]
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// NVForever ReBAR staging eviction [design]: returns `CpuToGpu`-compatible memory type
/// indices ordered by preference:
/// 1. Write-combined system RAM (`HOST_VISIBLE | HOST_COHERENT`, without `DEVICE_LOCAL`
///    or `HOST_CACHED`).
/// 2. Any other non-`DEVICE_LOCAL` `HOST_VISIBLE | HOST_COHERENT` system RAM.
/// 3. `DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT` (ReBAR/BAR fallback or UMA/iGPU).
///
/// Shared by `Allocator::allocate` and `wgpu-hal`'s resource-budget precheck so both
/// inspect the exact same candidate order and fallback set.
pub fn cpu_to_gpu_memory_type_candidates(
    memory_types: impl IntoIterator<Item = (usize, vk::MemoryPropertyFlags)>,
    memory_type_bits: u32,
) -> CpuToGpuCandidates {
    let required = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    let invalid = vk::MemoryPropertyFlags::LAZILY_ALLOCATED | vk::MemoryPropertyFlags::PROTECTED;
    let mut tier0 = [0usize; 32];
    let mut tier0_len = 0usize;
    let mut tier1 = [0usize; 32];
    let mut tier1_len = 0usize;
    let mut tier2 = [0usize; 32];
    let mut tier2_len = 0usize;

    for (index, props) in memory_types {
        let Some(bit) = 1u32.checked_shl(index as u32) else {
            continue;
        };
        if bit & memory_type_bits == 0
            || !props.contains(required)
            || props.intersects(invalid)
        {
            continue;
        }
        if !props.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) {
            if !props.contains(vk::MemoryPropertyFlags::HOST_CACHED) {
                if tier0_len < tier0.len() {
                    tier0[tier0_len] = index;
                    tier0_len += 1;
                }
            } else if tier1_len < tier1.len() {
                tier1[tier1_len] = index;
                tier1_len += 1;
            }
        } else if tier2_len < tier2.len() {
            tier2[tier2_len] = index;
            tier2_len += 1;
        }
    }

    let mut indices = [0usize; 32];
    let mut len = 0usize;
    for slice in [&tier0[..tier0_len], &tier1[..tier1_len], &tier2[..tier2_len]] {
        for &idx in slice {
            if len < indices.len() {
                indices[len] = idx;
                len += 1;
            }
        }
    }
    CpuToGpuCandidates { indices, len }
}

/// Walks `candidates` in priority order, applying the heap-size guard uniformly to every
/// candidate before attempting allocation and falling through on allocation errors.
#[doc(hidden)]
pub fn try_allocate_in_order<T, F>(
    candidates: &[usize],
    size: u64,
    heap_size: impl Fn(usize) -> u64,
    mut try_alloc: F,
) -> Result<T>
where
    F: FnMut(usize) -> Result<T>,
{
    if candidates.is_empty() {
        return Err(AllocationError::NoCompatibleMemoryTypeFound);
    }
    let mut last_err = AllocationError::OutOfMemory;
    for &memory_type_index in candidates {
        // Do not try to create a block if the heap is smaller than the required size (avoids validation warnings).
        if size > heap_size(memory_type_index) {
            last_err = AllocationError::OutOfMemory;
            continue;
        }
        match try_alloc(memory_type_index) {
            Ok(allocation) => return Ok(allocation),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod cpu_to_gpu_tests {
    use super::*;

    const HV_HC: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
        vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw()
            | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw(),
    );
    const HV_HC_CACHED: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
        HV_HC.as_raw() | vk::MemoryPropertyFlags::HOST_CACHED.as_raw(),
    );
    const HV_HC_DEV: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
        HV_HC.as_raw() | vk::MemoryPropertyFlags::DEVICE_LOCAL.as_raw(),
    );

    #[test]
    fn prefers_wc_then_cached_then_device_local_and_filters_bits() {
        let types = [
            (0, vk::MemoryPropertyFlags::DEVICE_LOCAL),
            (1, HV_HC_DEV),
            (2, HV_HC_CACHED),
            (3, HV_HC),
            (4, HV_HC | vk::MemoryPropertyFlags::PROTECTED),
        ];
        let cands = cpu_to_gpu_memory_type_candidates(types, 0b1_1111);
        assert_eq!(cands.as_slice(), &[3, 2, 1]);

        // Restricting memory_type_bits to exclude type 3 falls directly to 2 then 1.
        let masked = cpu_to_gpu_memory_type_candidates(types, 0b0_0111);
        assert_eq!(masked.as_slice(), &[2, 1]);
    }

    #[test]
    fn exhausted_shared_host_heap_falls_back_past_wc_and_cached_to_device_local() {
        // Types 3 (WC) and 2 (cached) share host heap 0 (exhausted); type 1 is DEVICE_LOCAL heap 1.
        let types = [(0, vk::MemoryPropertyFlags::DEVICE_LOCAL), (1, HV_HC_DEV), (2, HV_HC_CACHED), (3, HV_HC)];
        let heaps = [/*type0*/ 8_000, /*type1*/ 4_000, /*type2*/ 2_000, /*type3*/ 2_000];
        let cands = cpu_to_gpu_memory_type_candidates(types, 0b1111);
        assert_eq!(cands.as_slice(), &[3, 2, 1]);

        // Case 1: both host types fail OOM on exhausted host heap -> must reach type 1 (DEVICE_LOCAL).
        let mut attempted = Vec::new();
        let chosen = try_allocate_in_order(
            cands.as_slice(),
            1_024,
            |i| heaps[i],
            |i| {
                attempted.push(i);
                if i == 1 { Ok(i) } else { Err(AllocationError::OutOfMemory) }
            },
        )
        .expect("should fall back to DEVICE_LOCAL type 1");
        assert_eq!(chosen, 1);
        assert_eq!(attempted, vec![3, 2, 1]);

        // Case 2: heap-size guard skips types 3 and 2 without calling allocate() when size > host heap size.
        let mut attempted_oversize = Vec::new();
        let chosen_oversize = try_allocate_in_order(
            cands.as_slice(),
            3_000,
            |i| heaps[i],
            |i| {
                attempted_oversize.push(i);
                Ok(i)
            },
        )
        .expect("should skip undersized host heap and allocate from type 1");
        assert_eq!(chosen_oversize, 1);
        assert_eq!(attempted_oversize, vec![1]);
    }

    #[test]
    fn uma_all_device_local_selects_device_local_candidate() {
        // UMA / iGPU where every host-coherent memory type is DEVICE_LOCAL.
        let types = [
            (0, vk::MemoryPropertyFlags::DEVICE_LOCAL),
            (1, HV_HC_DEV),
            (2, HV_HC_DEV | vk::MemoryPropertyFlags::HOST_CACHED),
        ];
        let cands = cpu_to_gpu_memory_type_candidates(types, 0b111);
        assert_eq!(cands.as_slice(), &[1, 2]);
        let chosen = try_allocate_in_order(cands.as_slice(), 512, |_| 16_000, Ok)
            .expect("UMA should allocate on first DEVICE_LOCAL host-coherent type");
        assert_eq!(chosen, 1);
    }
}
