use crate::{
    render_asset::{AssetExtractionError, PrepareAssetError, RenderAsset},
    render_resource::{DefaultImageSampler, Sampler, SamplerId, Texture, TextureView, WeakSampler},
    renderer::{RenderDevice, RenderQueue},
};
use bevy_asset::{AssetId, RenderAssetUsages};
use bevy_ecs::system::{Local, SystemParamItem, lifetimeless::SRes};
use bevy_image::{Image, ImageSampler};
use bevy_log::warn;
use bevy_math::{AspectRatio, UVec2};
use bevy_platform::collections::HashMap;
use wgpu::{
    AddressMode, CompareFunction, Extent3d, FilterMode, MipmapFilterMode, SamplerBorderColor,
    SamplerDescriptor, TexelCopyBufferLayout, TextureFormat, TextureUsages,
};
use wgpu_types::{TextureDescriptor, TextureViewDescriptor};

/// Semantic key for deduplicating [`Sampler`] objects created by [`GpuImage::prepare_asset`].
///
/// Without deduplication, every [`Image`] with [`ImageSampler::Descriptor`] creates a distinct
/// `VkSampler` and [`SamplerId`], overflowing `SAMPLER_BINDLESS_LIMIT` and causing bindless
/// material allocators to spill into many slabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SamplerCacheKey {
    address_mode_u: AddressMode,
    address_mode_v: AddressMode,
    address_mode_w: AddressMode,
    mag_filter: FilterMode,
    min_filter: FilterMode,
    mipmap_filter: MipmapFilterMode,
    lod_min_clamp_bits: u32,
    lod_max_clamp_bits: u32,
    compare: Option<CompareFunction>,
    anisotropy_clamp: u16,
    border_color: Option<SamplerBorderColor>,
}

impl SamplerCacheKey {
    #[inline]
    fn from_wgpu(desc: &SamplerDescriptor<'_>) -> Self {
        Self {
            address_mode_u: desc.address_mode_u,
            address_mode_v: desc.address_mode_v,
            address_mode_w: desc.address_mode_w,
            mag_filter: desc.mag_filter,
            min_filter: desc.min_filter,
            mipmap_filter: desc.mipmap_filter,
            lod_min_clamp_bits: desc.lod_min_clamp.to_bits(),
            lod_max_clamp_bits: desc.lod_max_clamp.to_bits(),
            compare: desc.compare,
            anisotropy_clamp: desc.anisotropy_clamp,
            border_color: desc.border_color,
        }
    }
}

/// Weak entries are scoped to the active default sampler's device epoch. The
/// GPU sampler drops as soon as its last owner drops, even between preparations.
#[derive(Default)]
pub struct GpuImageSamplerCache {
    device_epoch: Option<SamplerId>,
    samplers: HashMap<SamplerCacheKey, WeakSampler>,
    prune_at: usize,
}

impl GpuImageSamplerCache {
    fn get_or_create(
        &mut self,
        epoch: SamplerId,
        render_device: &RenderDevice,
        wgpu_desc: &SamplerDescriptor<'_>,
    ) -> Sampler {
        if self.device_epoch != Some(epoch) {
            self.samplers.clear();
            self.device_epoch = Some(epoch);
            self.prune_at = 64;
        }
        let key = SamplerCacheKey::from_wgpu(wgpu_desc);
        if let Some(sampler) = self.samplers.get(&key).and_then(WeakSampler::upgrade) {
            return sampler;
        }
        // Bound the dead descriptor metadata without scanning all live
        // descriptors for each image unload or cache miss.
        if self.samplers.len() >= self.prune_at {
            self.samplers.retain(|_, sampler| sampler.is_live());
            self.prune_at = self.samplers.len().saturating_mul(2).max(64);
        }
        let sampler = render_device.create_sampler(wgpu_desc);
        self.samplers.insert(key, sampler.downgrade());
        sampler
    }
}

/// The GPU-representation of an [`Image`].
/// Consists of the [`Texture`], its [`TextureView`] and the corresponding [`Sampler`], and the texture's size.
#[derive(Debug, Clone)]
pub struct GpuImage {
    pub texture: Texture,
    pub texture_view: TextureView,
    pub sampler: Sampler,
    pub texture_descriptor: TextureDescriptor<Option<&'static str>, &'static [TextureFormat]>,
    pub texture_view_descriptor: Option<TextureViewDescriptor<Option<&'static str>>>,
    pub had_data: bool,
}

impl RenderAsset for GpuImage {
    type SourceAsset = Image;
    type Param = (
        SRes<RenderDevice>,
        SRes<RenderQueue>,
        SRes<DefaultImageSampler>,
        Local<'static, GpuImageSamplerCache>,
        Local<'static, NvfImageStage>,
    );

    #[inline]
    fn asset_usage(image: &Self::SourceAsset) -> RenderAssetUsages {
        image.asset_usage
    }

    fn take_gpu_data(
        source: &mut Self::SourceAsset,
        previous_gpu_asset: Option<&Self>,
    ) -> Result<Self::SourceAsset, AssetExtractionError> {
        let data = source.data.take();

        // check if this image originally had data and no longer does, that implies it
        // has already been extracted
        let valid_upload = data.is_some() || previous_gpu_asset.is_none_or(|prev| !prev.had_data);

        valid_upload
            .then(|| Self::SourceAsset {
                data,
                ..source.clone()
            })
            .ok_or(AssetExtractionError::AlreadyExtracted)
    }

    #[inline]
    fn byte_len(image: &Self::SourceAsset) -> Option<usize> {
        image.data.as_ref().map(Vec::len)
    }

    /// NVForever texture view swap: an image replaced in place (a texture reloaded
    /// at another size under the same handle) keeps drawing its previous texture
    /// while the upload budget defers the new one, instead of having no
    /// `GpuImage` for a frame or more, which made every material prepared in the
    /// gap wait and its meshes vanish.
    #[inline]
    fn keep_previous_while_deferred() -> bool {
        true
    }

    fn nvf_upload_phase(
        param: &mut SystemParamItem<Self::Param>,
        event: crate::render_asset::NvfUploadPhase,
    ) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let crate::render_asset::NvfUploadPhase::Begin(limit) = event {
            param.4.limited = limit.is_some();
        }
        param.4.probe.phase(event);
    }

    fn nvf_stage(
        next: &mut [(AssetId<Image>, Image)],
        prepared: &crate::render_asset::RenderAssets<Self>,
        limit: Option<usize>,
        param: &mut SystemParamItem<Self::Param>,
    ) -> Option<crate::render_asset::NvfStaged<Self>> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            ahead::plan(next, prepared, limit, param)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (next, prepared, limit, param);
            None
        }
    }

    /// Converts the extracted image into a [`GpuImage`].
    fn prepare_asset(
        image: Self::SourceAsset,
        _: AssetId<Self::SourceAsset>,
        (render_device, render_queue, default_sampler, sampler_cache, _next): &mut SystemParamItem<
            Self::Param,
        >,
        previous_asset: Option<&Self>,
    ) -> Result<Self, PrepareAssetError<Self::SourceAsset>> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let staged = _next.prepared.take();
        let upload = image.data.as_deref();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let shared = _next.shared.take();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let upload = upload.or_else(|| shared.as_deref().map(Vec::as_slice));
        let had_data = upload.is_some();
        let texture = if let Some(prev) = previous_asset
            && prev.texture_descriptor == image.texture_descriptor
            && (!had_data
                || prev
                    .texture_descriptor
                    .usage
                    .contains(TextureUsages::COPY_DST))
            && let Some(block_bytes) = image.texture_descriptor.format.block_copy_size(None)
        {
            if let Some(data) = upload {
                let (block_width, block_height) =
                    image.texture_descriptor.format.block_dimensions();

                _next.probe.write(
                    image.texture_descriptor.label,
                    data.len(),
                    upload_probe::Route::Update,
                );
                // queue copy
                render_queue.write_texture(
                    prev.texture.as_image_copy(),
                    data,
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(image.width() / block_width * block_bytes),
                        rows_per_image: Some(image.height() / block_height),
                    },
                    image.texture_descriptor.size,
                );
            }

            if !image.copy_on_resize {
                // TODO else could clear here? probably not necessary as textures without data are only useful as render
                // targets and will normally be overwritten immediately anyway
            }

            // reuse previous texture
            prev.texture.clone()
        } else if let Some(data) = upload {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let direct = if staged.is_none()
                && previous_asset.is_none()
                && _next.limited
                && shared.is_none()
                && data.len() >= 4 << 20
            {
                _next.pool.as_ref().and_then(|pool| pool.direct(default_sampler.id(), &image))
            } else {
                None
            };
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let mode = if staged.is_some() {
                upload_probe::Route::Staged
            } else if direct.is_some() {
                upload_probe::Route::Direct
            } else {
                upload_probe::Route::Create
            };
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let mode = upload_probe::Route::Create;
            _next.probe.write(image.texture_descriptor.label, data.len(), mode);
            let standard = || render_device.create_texture_with_data(
                render_queue,
                &image.texture_descriptor,
                image.data_order,
                data,
            );
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let result = staged.or(direct).map_or_else(standard, |job| {
                job.submit(render_device, render_queue, &image)
            });
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let result = standard();
            result
        } else {
            let new_texture = render_device.create_texture(&image.texture_descriptor);
            if image.copy_on_resize {
                if let Some(previous) = previous_asset {
                    let mut command_encoder =
                        render_device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("copy_image_on_resize"),
                        });
                    let copy_size = Extent3d {
                        width: image
                            .texture_descriptor
                            .size
                            .width
                            .min(previous.texture_descriptor.size.width),
                        height: image
                            .texture_descriptor
                            .size
                            .height
                            .min(previous.texture_descriptor.size.height),
                        depth_or_array_layers: image
                            .texture_descriptor
                            .size
                            .depth_or_array_layers
                            .min(previous.texture_descriptor.size.depth_or_array_layers),
                    };

                    command_encoder.copy_texture_to_texture(
                        previous.texture.as_image_copy(),
                        new_texture.as_image_copy(),
                        copy_size,
                    );
                    render_queue.submit([command_encoder.finish()]);
                } else {
                    warn!("No previous asset to copy from for image: {:?}", image);
                }
            }
            new_texture
        };

        let texture_view = if let Some(prev) = previous_asset.as_ref()
            && prev.texture_descriptor == image.texture_descriptor
            && prev
                .texture_descriptor
                .usage
                .contains(TextureUsages::COPY_DST)
            && prev.texture_view_descriptor == image.texture_view_descriptor
        {
            prev.texture_view.clone()
        } else {
            image
                .texture_view_descriptor
                .as_ref()
                .map(|desc| texture.create_view(desc))
                .unwrap_or_else(|| texture.create_view(&TextureViewDescriptor::default()))
        };
        let sampler = match image.sampler {
            ImageSampler::Default => (***default_sampler).clone(),
            ImageSampler::Descriptor(descriptor) => {
                let wgpu_desc = descriptor.as_wgpu();
                sampler_cache.get_or_create(default_sampler.id(), render_device, &wgpu_desc)
            }
        };

        Ok(GpuImage {
            texture,
            texture_view,
            sampler,
            texture_descriptor: image.texture_descriptor,
            texture_view_descriptor: image.texture_view_descriptor,
            had_data,
        })
    }
}

impl GpuImage {
    /// Returns the aspect ratio (width / height) of a 2D image.
    #[inline]
    pub fn aspect_ratio(&self) -> AspectRatio {
        AspectRatio::try_from_pixels(
            self.texture_descriptor.size.width,
            self.texture_descriptor.size.height,
        )
        .expect(
            "Failed to calculate aspect ratio: Image dimensions must be positive, non-zero values",
        )
    }

    /// Returns the size of a 2D image.
    #[inline]
    pub fn size_2d(&self) -> UVec2 {
        UVec2::new(
            self.texture_descriptor.size.width,
            self.texture_descriptor.size.height,
        )
    }

    /// Gets the view format of this image.
    /// If the view format is not explicitly provided, falls back to the base image format
    #[inline]
    pub fn view_format(&self) -> TextureFormat {
        self.texture_view_descriptor
            .as_ref()
            .and_then(|view_desc| view_desc.format)
            .unwrap_or(self.texture_descriptor.format)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_cache_key_ignores_label_and_tracks_all_fields() {
        let base = SamplerDescriptor {
            label: Some("tex_a"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
            compare: None,
            anisotropy_clamp: 16,
            border_color: None,
        };
        let same_other_label = SamplerDescriptor {
            label: Some("tex_b"),
            ..base
        };
        assert_eq!(
            SamplerCacheKey::from_wgpu(&base),
            SamplerCacheKey::from_wgpu(&same_other_label)
        );

        let variants = [
            SamplerDescriptor {
                address_mode_u: AddressMode::MirrorRepeat,
                ..base
            },
            SamplerDescriptor {
                address_mode_v: AddressMode::Repeat,
                ..base
            },
            SamplerDescriptor {
                address_mode_w: AddressMode::Repeat,
                ..base
            },
            SamplerDescriptor {
                mag_filter: FilterMode::Nearest,
                ..base
            },
            SamplerDescriptor {
                min_filter: FilterMode::Nearest,
                ..base
            },
            SamplerDescriptor {
                mipmap_filter: MipmapFilterMode::Nearest,
                ..base
            },
            SamplerDescriptor {
                lod_min_clamp: 1.0,
                ..base
            },
            SamplerDescriptor {
                lod_max_clamp: 16.0,
                ..base
            },
            SamplerDescriptor {
                compare: Some(CompareFunction::LessEqual),
                ..base
            },
            SamplerDescriptor {
                anisotropy_clamp: 4,
                ..base
            },
            SamplerDescriptor {
                border_color: Some(SamplerBorderColor::OpaqueBlack),
                ..base
            },
        ];
        let base_key = SamplerCacheKey::from_wgpu(&base);
        for variant in variants {
            assert_ne!(base_key, SamplerCacheKey::from_wgpu(&variant));
        }
    }

    #[test]
    fn sampler_cache_releases_unloaded_images_and_keeps_shared_samplers() {
        use crate::render_asset::RenderAssets;
        use bevy_ecs::{system::SystemState, world::World};
        use bevy_image::ImageSamplerDescriptor;

        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = RenderDevice::from(device);
        let default_sampler =
            DefaultImageSampler(device.create_sampler(&SamplerDescriptor::default()));
        let mut world = World::new();
        world.insert_resource(device);
        world.insert_resource(RenderQueue::new(queue));
        world.insert_resource(default_sampler);
        let mut state = SystemState::<<GpuImage as RenderAsset>::Param>::new(&mut world);
        let mut render_assets = RenderAssets::<GpuImage>::default();
        let images = bevy_asset::Assets::<Image>::default();
        let first = images.reserve_handle();
        let second = images.reserve_handle();
        let descriptor = ImageSamplerDescriptor::linear();
        let image = || Image {
            sampler: ImageSampler::Descriptor(descriptor.clone()),
            ..Image::default()
        };

        for id in [first.id(), second.id()] {
            let prepared =
                GpuImage::prepare_asset(image(), id, &mut state.get_mut(&mut world).unwrap(), None)
                    .expect("the noop renderer prepares the image");
            render_assets.insert(id, prepared);
        }
        let sampler = &render_assets.get(first.id()).unwrap().sampler;
        let first_id = sampler.id();
        let weak = sampler.downgrade();
        assert_eq!(
            first_id,
            render_assets.get(second.id()).unwrap().sampler.id()
        );

        // Match prepare_assets' unload order: the render asset drops first.
        drop(render_assets.remove(first.id()));
        GpuImage::unload_asset(first.id(), &mut state.get_mut(&mut world).unwrap());
        assert_eq!(weak.upgrade().unwrap().id(), first_id);
        drop(render_assets.remove(second.id()));
        GpuImage::unload_asset(second.id(), &mut state.get_mut(&mut world).unwrap());
        assert!(weak.upgrade().is_none());

        let prepared = GpuImage::prepare_asset(
            image(),
            first.id(),
            &mut state.get_mut(&mut world).unwrap(),
            None,
        )
        .expect("a later image can recreate the sampler");
        assert_ne!(prepared.sampler.id(), first_id);
    }

    /// NVForever texture view swap: an image replaced at another size keeps its
    /// previous `GpuImage` while the upload budget defers the new one, and the
    /// queued upload replaces it.
    #[test]
    fn a_deferred_image_keeps_its_previous_gpu_image_until_the_new_one_is_prepared() {
        use crate::render_asset::{
            prepare_assets, ExtractedAssets, PrepareNextFrameAssets,
            RenderAssetBytesPerFrameLimiter, RenderAssets,
        };
        use bevy_ecs::{system::RunSystemOnce, world::World};
        use wgpu::TextureDimension;

        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = RenderDevice::from(device);
        let default_sampler =
            DefaultImageSampler(device.create_sampler(&SamplerDescriptor::default()));
        let mut world = World::new();
        world.insert_resource(device);
        world.insert_resource(RenderQueue::new(queue));
        world.insert_resource(default_sampler);
        world.init_resource::<ExtractedAssets<GpuImage>>();
        world.init_resource::<RenderAssets<GpuImage>>();
        world.init_resource::<PrepareNextFrameAssets<GpuImage>>();
        world.insert_resource(RenderAssetBytesPerFrameLimiter {
            max_bytes: Some(1),
            bytes_written: Default::default(),
        });
        let images = bevy_asset::Assets::<Image>::default();
        let id = images.reserve_handle().id();
        let image = |side: u32| {
            Image::new_fill(
                Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                &[255, 255, 255, 255],
                TextureFormat::Rgba8Unorm,
                RenderAssetUsages::RENDER_WORLD,
            )
        };
        // One frame: the budget starts at `spent` bytes, the extraction brings
        // `extracted` (as `extract_render_asset` fills the lists).
        let frame = |world: &mut World, spent: usize, extracted: Option<Image>| {
            world
                .resource::<RenderAssetBytesPerFrameLimiter>()
                .bytes_written
                .store(spent, core::sync::atomic::Ordering::Relaxed);
            {
                let mut assets = world.resource_mut::<ExtractedAssets<GpuImage>>();
                assets.added.clear();
                if let Some(image) = extracted {
                    assets.extracted.push((id, image));
                    assets.added.insert(id);
                }
            }
            world
                .run_system_once(prepare_assets::<GpuImage>)
                .expect("prepare_assets runs");
        };
        let side = |world: &World| {
            world
                .resource::<RenderAssets<GpuImage>>()
                .get(id)
                .map(|gpu| gpu.texture_descriptor.size.width)
        };

        frame(&mut world, 0, Some(image(1)));
        assert_eq!(side(&world), Some(1));
        // The budget is spent: the 2 x 2 version waits, the 1 x 1 one stays.
        frame(&mut world, 1, Some(image(2)));
        assert_eq!(side(&world), Some(1));
        frame(&mut world, 1, None);
        assert_eq!(side(&world), Some(1));
        // Budget again: the queued version replaces it.
        frame(&mut world, 0, None);
        assert_eq!(side(&world), Some(2));
    }

    #[test]
    fn sampler_cache_prunes_dead_descriptors_and_flushes_on_device_recovery() {
        let (device, _) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = RenderDevice::from(device);
        let epoch = SamplerId::new();
        let mut cache = GpuImageSamplerCache::default();
        let descriptor = SamplerDescriptor::default();
        let shared = cache.get_or_create(epoch, &device, &descriptor);
        for i in 1..200 {
            let unique = SamplerDescriptor {
                lod_max_clamp: f32::from(i as u16) / 16.0,
                ..descriptor
            };
            drop(cache.get_or_create(epoch, &device, &unique));
        }
        assert!(cache.samplers.len() <= 64);
        assert_eq!(
            cache.get_or_create(epoch, &device, &descriptor).id(),
            shared.id()
        );
        let fresh = cache.get_or_create(SamplerId::new(), &device, &descriptor);
        assert_ne!(fresh.id(), shared.id());
        assert_eq!(cache.samplers.len(), 1);
    }
}

#[path = "upload_probe.rs"]
mod upload_probe;
#[doc(hidden)]
pub use upload_probe::nvf_tag_uploads;

/// Render-system local state. No device allocation or worker unless requested.
#[doc(hidden)]
#[derive(Default)]
pub struct NvfImageStage {
    probe: upload_probe::Probe,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pool: Option<ahead::Pool>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    limited: bool,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    prepared: Option<ahead::Ticket>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    shared: Option<std::sync::Arc<Vec<u8>>>,
}

/// Optional pre-staging for *already deferred* large BC images. No extra
/// upload budget. The worker never submits to the shared queue, never needs
/// the ECS, and never waits on the render thread. One mapped buffer per device,
/// or up to three with `NVF_STAGE_BUFFERS`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod ahead {
    use super::*;
    use crate::render_asset::{NvfStaged, RenderAssets};
    use std::{
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
    };
    use wgpu::{Buffer, BufferUsages, CommandEncoderDescriptor, MapMode, TexelCopyBufferInfo};

    const CAPACITY: usize = 24 << 20;
    const MINIMUM: usize = 4 << 20;

    fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("NVF_STAGE_AHEAD").ok().is_none_or(|v| v.trim() == "1"))
    }

    /// Mapped buffers the worker rotates through. `plan` runs at the end of the pass
    /// that submitted the last ticket, so with one buffer it is always still in use
    /// there, and the next large image in a run is copied by the renderer. One ticket
    /// is still outstanding at most. `NVF_STAGE_BUFFERS=1..=3`, [`CAPACITY`] each.
    fn buffer_count(value: Option<&str>) -> usize {
        value.and_then(|v| v.trim().parse().ok()).filter(|n| (1..=3).contains(n)).unwrap_or(1)
    }

    #[derive(Debug)]
    struct Level {
        mip: u32,
        size: Extent3d,
        start: usize,
        offset: usize,
        width: usize,
        rows: usize,
        stride: usize,
    }

    // Only one tightly packed, flat BC chain. Views, arrays, cubes, odd-size
    // levels, replacements, unrecognised formats and mismatched lengths use
    // Bevy's path. Physical compressed tails include at least one full block.
    fn layout(image: &Image) -> Option<Vec<Level>> {
        let desc = &image.texture_descriptor;
        let label = desc.label?;
        let len = image.data.as_ref()?.len();
        if !label.starts_with("textures\\")
            || matches!(
                label,
                "textures\\interface" | "textures\\menus" | "textures\\pipboy3000"
            )
            || !(MINIMUM..=CAPACITY).contains(&len)
            || image.copy_on_resize
            || image.texture_view_descriptor.is_some()
            || desc.dimension != wgpu::TextureDimension::D2
            || desc.size.depth_or_array_layers != 1
            || desc.sample_count != 1
            || !(1..=13).contains(&desc.mip_level_count)
            || ![desc.size.width, desc.size.height]
                .iter()
                .all(|v| v.is_power_of_two() && (4..=4096).contains(v))
        {
            return None;
        }
        let block = match desc.format {
            TextureFormat::Bc1RgbaUnorm | TextureFormat::Bc1RgbaUnormSrgb => 8,
            TextureFormat::Bc3RgbaUnorm
            | TextureFormat::Bc3RgbaUnormSrgb
            | TextureFormat::Bc7RgbaUnorm
            | TextureFormat::Bc7RgbaUnormSrgb => 16,
            _ => return None,
        };
        if desc.mip_level_count > desc.size.width.max(desc.size.height).ilog2() + 1 {
            return None;
        }
        let (mut start, mut offset) = (0, 0);
        let mut levels = Vec::with_capacity(desc.mip_level_count as usize);
        for mip in 0..desc.mip_level_count {
            let size = Extent3d {
                width: (desc.size.width >> mip).max(4),
                height: (desc.size.height >> mip).max(4),
                depth_or_array_layers: 1,
            };
            let width = size.width as usize / 4 * block;
            let rows = size.height as usize / 4;
            let stride = width.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
            levels.push(Level {
                mip,
                size,
                start,
                offset,
                width,
                rows,
                stride,
            });
            start += width * rows;
            offset += stride * rows;
        }
        (start == len && offset <= CAPACITY).then_some(levels)
    }

    // Split only the host copy. The renderer may claim the unfinished suffix
    // at its normal turn, without queueing any partial GPU operation. Progress
    // is in whole, tightly packed input rows (padding is never uploaded).
    fn write(
        buffer: &Buffer,
        levels: &[Level],
        bytes: &[u8],
        mut filled: usize,
        stop: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        const CHUNK: usize = 512 << 10;
        let mut mapped = buffer.slice(..).get_mapped_range_mut().ok()?;
        for level in levels {
            let Level {
                start,
                offset,
                width,
                rows,
                stride,
                ..
            } = *level;
            let end = start + rows * width;
            if end <= filled {
                continue;
            }
            debug_assert!(filled >= start && (filled - start).is_multiple_of(width));
            while filled < end {
                if stop(filled) {
                    return Some(filled);
                }
                let row = (filled - start) / width;
                let to = offset + row * stride;
                let n = if width == stride {
                    (end - filled).min(CHUNK)
                } else {
                    width
                };
                debug_assert!(n.is_multiple_of(width));
                mapped
                    .slice(to..to + n)
                    .copy_from_slice(&bytes[filled..filled + n]);
                filled += n;
            }
        }
        debug_assert_eq!(filled, bytes.len());
        Some(filled)
    }

    // On cancellation, the successful write still owns a mapped buffer.
    // Recycle it immediately. Once submitted, only a completed remap can
    // publish it again. The callback holds no device or buffer reference.
    pub(super) struct Ticket {
        buffer: Option<Buffer>,
        levels: Vec<Level>,
        filled: usize,
        idle: Arc<AtomicBool>,
    }

    impl Drop for Ticket {
        fn drop(&mut self) {
            if self.buffer.is_some() {
                self.idle.store(true, Ordering::Release);
            }
        }
    }

    impl Ticket {
        fn complete(mut self, bytes: &[u8]) -> Option<Self> {
            if self.filled < bytes.len() {
                let result = write(
                    self.buffer.as_ref()?,
                    &self.levels,
                    bytes,
                    self.filled,
                    |_| false,
                );
                if result != Some(bytes.len()) {
                    // Do not return a broken mapping to the worker.
                    self.buffer = None;
                    return None;
                }
            }
            Some(self)
        }

        pub(super) fn submit(
            mut self,
            device: &RenderDevice,
            queue: &RenderQueue,
            image: &Image,
        ) -> Texture {
            let buffer = self.buffer.take().expect("one upload");
            buffer.unmap();
            let mut desc = image.texture_descriptor.clone();
            desc.usage |= TextureUsages::COPY_DST;
            let texture = device.create_texture(&desc);
            let mut cmd = device
                .wgpu_device()
                .create_command_encoder(&CommandEncoderDescriptor::default());
            for level in &self.levels {
                let mut dest = texture.as_image_copy();
                dest.mip_level = level.mip;
                cmd.copy_buffer_to_texture(
                    TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: TexelCopyBufferLayout {
                            offset: level.offset as u64,
                            bytes_per_row: Some(level.stride as u32),
                            rows_per_image: Some(level.rows as u32),
                        },
                    },
                    dest,
                    level.size,
                );
            }
            queue.submit([cmd.finish()]);
            let idle = self.idle.clone();
            buffer.slice(..).map_async(MapMode::Write, move |r| {
                if r.is_ok() {
                    idle.store(true, Ordering::Release);
                }
            });
            texture
        }
    }

    struct Work {
        bytes: Arc<Vec<u8>>,
        levels: Vec<Level>,
        slot: usize,
        reclaim: Arc<AtomicBool>,
        reply: mpsc::Sender<Option<Ticket>>,
    }

    pub(super) struct Pool {
        epoch: SamplerId,
        idle: Vec<Arc<AtomicBool>>,
        direct: Option<Arc<OnceLock<Vec<Buffer>>>>,
        send: mpsc::Sender<Work>,
    }

    impl Pool {
        fn new(device: &RenderDevice, epoch: SamplerId) -> Option<Self> {
            if device.wgpu_device().limits().max_buffer_size < CAPACITY as u64
                || !device
                    .wgpu_device()
                    .features()
                    .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
            {
                return None;
            }
            let device = device.wgpu_device().clone();
            let (send, input) = mpsc::channel::<Work>();
            let count = buffer_count(std::env::var("NVF_STAGE_BUFFERS").ok().as_deref());
            let idle: Vec<_> = (0..count).map(|_| Arc::new(AtomicBool::new(false))).collect();
            let free = idle.clone();
            let direct = std::env::var("NVF_STAGE_DIRECT")
                .is_ok_and(|v| v.trim() == "1")
                .then(|| Arc::new(OnceLock::new()));
            let publish = direct.clone();
            // Initialise off the render thread. Dropping the sole sender on
            // device recovery or shutdown terminates this worker.
            thread::Builder::new()
                .name("NVF texture staging".into())
                .spawn(move || {
                    let buffers: Vec<_> = free
                        .iter()
                        .map(|free| {
                            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("NVF deferred BC upload"),
                                size: CAPACITY as u64,
                                usage: BufferUsages::COPY_SRC | BufferUsages::MAP_WRITE,
                                mapped_at_creation: true,
                            });
                            free.store(true, Ordering::Release);
                            buffer
                        })
                        .collect();
                    if let Some(publish) = publish {
                        // References only. Both paths use the same mapped buffers and flags.
                        let _ = publish.set(buffers.clone());
                    }
                    drop(device);
                    for Work {
                        bytes,
                        levels,
                        slot,
                        reclaim,
                        reply,
                    } in input
                    {
                        let buffer = &buffers[slot];
                        let ticket = write(buffer, &levels, &bytes, 0, |_| {
                            reclaim.load(Ordering::Acquire)
                        })
                        .map(|filled| Ticket {
                            buffer: Some(buffer.clone()),
                            levels,
                            filled,
                            idle: free[slot].clone(),
                        });
                        drop(bytes);
                        // A cancelled receiver drops this ticket without unmapping.
                        let _ = reply.send(ticket);
                    }
                })
                .ok()?;
            Some(Self { epoch, idle, direct, send })
        }

        /// NVF_STAGE_DIRECT=1. The renderer may use an idle mapped buffer for a
        /// new image already admitted this pass. No waiting, no extra GPU storage,
        /// no change to the FIFO, the budget or the worker's outstanding ticket.
        /// On a device change or any miss use the standard upload immediately.
        pub(super) fn direct(&self, epoch: SamplerId, image: &Image) -> Option<Ticket> {
            let buffers = self.direct.as_ref()?.get()?;
            if epoch != self.epoch {
                return None;
            }
            let levels = layout(image)?;
            let bytes = image.data.as_deref()?;
            // Both claimants run serially in prepare_assets. A completion
            // callback only publishes a slot after a successful remap.
            let i = self.idle.iter().rposition(|flag| {
                flag.compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire).is_ok()
            })?;
            Ticket {
                buffer: Some(buffers[i].clone()),
                levels,
                filled: 0,
                idle: self.idle[i].clone(),
            }
            .complete(bytes)
        }
    }

    pub(super) fn plan(
        next: &mut [(AssetId<Image>, Image)],
        prepared: &RenderAssets<GpuImage>,
        limit: Option<usize>,
        param: &mut SystemParamItem<<GpuImage as RenderAsset>::Param>,
    ) -> Option<NvfStaged<GpuImage>> {
        if !enabled() {
            return None;
        }
        let epoch = param.2.id();
        let state = &mut *param.4;
        if state.pool.as_ref().is_none_or(|p| p.epoch != epoch) {
            state.pool = Pool::new(&param.0, epoch);
        }
        let pool = state.pool.as_ref()?;
        let limit = limit?;
        // The flag of a buffer is set only once the GPU has finished with it and it is mapped.
        let slot = pool.idle.iter().position(|idle| idle.load(Ordering::Acquire));
        let Some(slot) = slot.filter(|_| !next.is_empty()) else {
            if let Some(f) = &mut state.probe.line {
                f.busy = !next.is_empty();
            }
            return None;
        };
        let mut prefix: usize = 0;
        for (key, image) in next {
            if prefix >= limit {
                break;
            }
            let len = image.data.as_ref().map_or(0, Vec::len);
            prefix = prefix.saturating_add(len);
            let id = *key;
            if len < MINIMUM || prepared.get(id).is_some() {
                continue;
            }
            let Some(levels) = layout(image) else {
                continue;
            };
            let (reply, response) = mpsc::channel();
            let bytes = Arc::new(image.data.take()?);
            let reclaim = Arc::new(AtomicBool::new(false));
            pool.idle[slot].store(false, Ordering::Release);
            if pool
                .send
                .send(Work {
                    bytes: bytes.clone(),
                    levels,
                    slot,
                    reclaim: reclaim.clone(),
                    reply,
                })
                .is_err()
            {
                // Worker exited. The failed send has already dropped the other Arc.
                if let Some(f) = &mut state.probe.line {
                    f.failed = true;
                }
                image.data = Some(Arc::unwrap_or_clone(bytes));
                return None;
            }
            if let Some(f) = &mut state.probe.line {
                f.sent = len;
            }
            let receiver = Mutex::new(response);
            return Some(NvfStaged {
                id,
                bytes: len,
                finish: Box::new(move |source, args| {
                    // A late worker yields at a row/chunk boundary. A stalled or
                    // disconnected worker cannot hold up the renderer indefinitely.
                    // On timeout the shared source is still available, even if
                    // the worker has its own reference to it.
                    reclaim.store(true, Ordering::Release);
                    let response = receiver.into_inner().unwrap_or_else(|e| e.into_inner());
                    if args.2.id() == epoch {
                        let start = args.4.probe.line.as_ref().map(|_| std::time::Instant::now());
                        let answer = response.recv_timeout(std::time::Duration::from_micros(750));
                        if let (Some(f), Some(t)) = (&mut args.4.probe.line, start) {
                            f.wait_us = t.elapsed().as_micros();
                        }
                        match answer {
                            Ok(Some(ticket)) => {
                                let filled = ticket.filled;
                                let copy = start.map(|_| std::time::Instant::now());
                                args.4.prepared = ticket.complete(&bytes);
                                let complete = args.4.prepared.is_some();
                                if let (Some(f), Some(t)) = (&mut args.4.probe.line, copy) {
                                    f.suffix_us = t.elapsed().as_micros();
                                    if complete {
                                        f.worker = filled;
                                        f.suffix = bytes.len() - filled;
                                    } else {
                                        f.failed = true;
                                    }
                                }
                            }
                            other => {
                                if let Some(f) = &mut args.4.probe.line {
                                    f.timeout = matches!(other, Err(mpsc::RecvTimeoutError::Timeout));
                                    f.failed = !f.timeout;
                                }
                            }
                        }
                    } else if let Some(f) = &mut args.4.probe.line {
                        f.failed = true;
                    }
                    match Arc::try_unwrap(bytes) {
                        Ok(data) => source.data = Some(data),
                        Err(shared) => args.4.shared = Some(shared),
                    }
                }),
            });
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn flat() -> Image {
            let mut image = Image::default();
            let desc = &mut image.texture_descriptor;
            desc.label = Some(r"textures\architecture");
            desc.format = TextureFormat::Bc7RgbaUnorm;
            desc.size = Extent3d {
                width: 2048,
                height: 2048,
                depth_or_array_layers: 1,
            };
            desc.mip_level_count = 12;
            image.data = Some(vec![0; 5_592_432]);
            image
        }

        #[test]
        fn staging_preserves_packed_offsets_and_aligns_physical_tails() {
            let levels = layout(&flat()).unwrap();
            assert_eq!(levels.len(), 12);
            let mut packed = 0;
            let mut aligned = 0;
            for l in levels {
                assert_eq!((l.start, l.offset), (packed, aligned));
                assert_eq!(l.stride % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize, 0);
                assert!(l.stride >= l.width);
                assert_eq!(l.size.width, (2048 >> l.mip).max(4));
                assert_eq!(l.rows, l.size.height as usize / 4);
                packed += l.width * l.rows;
                aligned += l.stride * l.rows;
            }
            assert_eq!(packed, 5_592_432);
            assert!(aligned > packed && aligned <= CAPACITY);
        }

        #[test]
        fn staging_buffer_count_defaults_to_one_and_is_bounded() {
            for (value, count) in [(None, 1), (Some("2"), 2), (Some(" 3 "), 3), (Some("0"), 1), (Some("4"), 1), (Some("x"), 1)] {
                assert_eq!(buffer_count(value), count);
            }
        }

        #[test]
        fn staging_excludes_unsafe_or_unsupported_images() {
            let mut im = flat();
            for label in [
                r"textures\interface",
                r"textures\menus",
                r"textures\pipboy3000",
                "rt",
            ] {
                im.texture_descriptor.label = Some(label);
                assert!(layout(&im).is_none());
            }
            im.texture_descriptor.label = Some(r"textures\pbr");
            assert!(layout(&im).is_some());
            im.texture_descriptor.size.depth_or_array_layers = 6;
            assert!(layout(&im).is_none());
            im.texture_descriptor.size.depth_or_array_layers = 1;
            im.copy_on_resize = true;
            assert!(layout(&im).is_none());
            im.copy_on_resize = false;
            im.texture_descriptor.mip_level_count = u32::MAX;
            assert!(layout(&im).is_none());
            im.texture_descriptor.mip_level_count = 12;
            im.texture_descriptor.size.width = 2047;
            assert!(layout(&im).is_none());
            im.texture_descriptor.size.width = 2048;
            im.texture_descriptor.format = TextureFormat::Bc5RgUnorm;
            assert!(layout(&im).is_none());
            im.texture_descriptor.format = TextureFormat::Bc3RgbaUnormSrgb;
            assert!(layout(&im).is_some());
            im.data.as_mut().unwrap().pop();
            assert!(layout(&im).is_none());
            im.data = None;
            assert!(layout(&im).is_none());
        }
    }
}
