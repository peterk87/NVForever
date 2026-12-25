//! Optional I-15 diagnostic. NVF_SYNC_LOG and NVF_SYNC_SKY=1 only (gate.rs: NVF_SKY_GATE=1).
//! Copies three rows of the player camera after postprocessing, before UI.
//! A callback reports RGB averages. There is no image file or synchronous GPU wait.
use bevy::{
    core_pipeline::{Core3d, Core3dSystems},
    prelude::*,
    render::{
        mesh::RenderMesh,
        render_asset::RenderAssets,
        renderer::{RenderContext, RenderDevice, ViewQuery},
        sync_world::MainEntity,
        view::{ExtractedView, ViewTarget},
        Extract, ExtractSchedule, RenderApp,
    },
    ui_render::ui_pass,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

mod gate;

#[derive(Resource, Default)]
pub(super) struct Stamp(pub u32);

#[derive(Resource, Default)]
struct Input {
    frame: u32,
    camera: Option<MainEntity>,
    mesh: Option<AssetId<Mesh>>,
    visible: bool,
    upper: [f32; 3],
    flash: [f32; 3],
}

pub(super) fn install(app: &mut App) {
    gate::install(app);
    if std::env::var("NVF_SYNC_SKY").as_deref() != Ok("1") {
        return;
    }
    app.init_resource::<Stamp>();
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render
            .init_resource::<Input>()
            .add_systems(ExtractSchedule, extract)
            .add_systems(Core3d, sample.after(Core3dSystems::PostProcess).before(ui_pass));
        info!("sky probe: frame numbers from sync_log, upper/flash and three rows of RGB x1024 before UI");
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn extract(
    mut input: ResMut<Input>,
    stamp: Extract<Res<Stamp>>,
    camera: Extract<Query<Entity, With<crate::fly::FlyCam>>>,
    dome: Extract<Query<(&Mesh3d, &Transform, &ViewVisibility), With<crate::sky::SkyDome>>>,
    sky: Extract<Option<Res<crate::sky::SkyState>>>,
) {
    let shape = dome.single().ok();
    input.frame = stamp.0;
    input.camera = camera.single().ok().map(MainEntity::from);
    input.mesh = shape.map(|(m, _, _)| m.0.id());
    input.visible = shape.is_some_and(|(_, t, v)| v.get() && t.scale != Vec3::ZERO);
    input.upper = sky.as_ref().map_or([0.; 3], |s| s.color(fnv_world::sky::ColorType::SkyUpper));
    input.flash = sky.as_ref().map_or([0.; 3], |s| s.flash);
}

fn sample(
    view: ViewQuery<(&ViewTarget, &ExtractedView)>,
    mut ctx: RenderContext,
    input: Res<Input>,
    meshes: Res<RenderAssets<RenderMesh>>,
    device: Res<RenderDevice>,
    mut ring: Local<Ring>,
) {
    let (target, camera) = view.into_inner();
    if Some(camera.retained_view_entity.main_entity) != input.camera {
        return;
    }
    let ready = input.mesh.is_some_and(|id| meshes.get(id).is_some());
    let (frame, visible, upper, flash) = (input.frame, input.visible, scale(input.upper), scale(input.flash));
    let texture = target.main_texture();
    let result = ring.record(device.wgpu_device(), ctx.command_encoder(), texture, move |sample| match sample {
        Some(rgb) => info!("sky pixels: {frame} {} {} {upper:?} {flash:?} {rgb:?}", visible as u8, ready as u8),
        None => warn!("sky pixels skipped: {frame} map failed"),
    });
    if let Err(reason) = result {
        warn!("sky pixels skipped: {frame} {reason}");
    }
}

// Standalone start
const ROWS: [u32; 3] = [8, 20, 78];
const COLUMNS: [u32; 5] = [10, 30, 50, 70, 90];
type Samples = [[i32; 3]; ROWS.len() * COLUMNS.len()];

fn scale(rgb: [f32; 3]) -> [i32; 3] {
    rgb.map(|v| if v.is_finite() { (1024. * v).round() as i32 } else { i32::MIN })
}

fn decode(data: &[u8], width: u32, pitch: u32, format: wgpu::TextureFormat) -> Samples {
    use wgpu::TextureFormat as F;
    std::array::from_fn(|i| {
        let offset = i / COLUMNS.len() * pitch as usize;
        let x = (width * COLUMNS[i % COLUMNS.len()] / 100) as usize;
        let mut rgb = [0.; 3];
        for col in x - 4..x + 4 {
            let pixel: [f32; 3] = if format == F::Rgba16Float {
                let px = &data[offset + col * 8..];
                std::array::from_fn(|k| half::f16::from_le_bytes([px[k * 2], px[k * 2 + 1]]).to_f32())
            } else {
                let px = &data[offset + col * 4..];
                let bgra = matches!(format, F::Bgra8Unorm | F::Bgra8UnormSrgb);
                std::array::from_fn(|k| px[if bgra { 2 - k } else { k }] as f32 / 255.)
            };
            for (v, value) in rgb.iter_mut().zip(pixel) {
                *v += value * 0.125
            }
        }
        scale(rgb)
    })
}

struct Slot {
    buffer: wgpu::Buffer,
    busy: Arc<AtomicBool>,
}

#[derive(Default)]
struct Ring {
    slots: Vec<Slot>,
    layout: Option<(u32, u32, wgpu::TextureFormat)>,
}

impl Ring {
    fn record(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        done: impl FnOnce(Option<Samples>) + Send + 'static,
    ) -> Result<(), &'static str> {
        use wgpu::TextureFormat as F;
        let (w, h, fmt) = (texture.width(), texture.height(), texture.format());
        let bpp = match fmt {
            F::Rgba16Float => 8,
            F::Bgra8Unorm | F::Bgra8UnormSrgb | F::Rgba8Unorm | F::Rgba8UnormSrgb => 4,
            _ => return Err("unsupported format"),
        };
        if w < 64 || h < 16 || texture.sample_count() != 1 || !texture.usage().contains(wgpu::TextureUsages::COPY_SRC) {
            return Err("no readable target");
        }
        let pitch = (w * bpp).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let length = u64::from(pitch) * ROWS.len() as u64;
        if self.layout != Some((w, h, fmt)) {
            self.layout = Some((w, h, fmt));
            info!("sky probe target: {w}x{h} {fmt:?}");
        }
        let slot = if let Some(index) = self.slots.iter().position(|s| !s.busy.load(Ordering::Acquire)) {
            &mut self.slots[index]
        } else if self.slots.len() < 8 {
            self.slots.push(Slot::new(device, length));
            self.slots.last_mut().unwrap()
        } else {
            return Err("ring full");
        };
        if slot.buffer.size() < length {
            *slot = Slot::new(device, length)
        }
        slot.busy.store(true, Ordering::Relaxed);
        for (j, row) in ROWS.into_iter().enumerate() {
            let mut from = texture.as_image_copy();
            from.origin.y = h * row / 100;
            let layout =
                wgpu::TexelCopyBufferLayout { offset: u64::from(pitch) * j as u64, bytes_per_row: Some(pitch), rows_per_image: None };
            encoder.copy_texture_to_buffer(
                from,
                wgpu::TexelCopyBufferInfo { buffer: &slot.buffer, layout },
                wgpu::Extent3d { width: w, height: 1, depth_or_array_layers: 1 },
            );
        }
        let busy = slot.busy.clone();
        let buffer = slot.buffer.clone();
        encoder.map_buffer_on_submit(&slot.buffer, wgpu::MapMode::Read, ..length, move |result| {
            let sample = result.ok().and_then(|()| {
                let values = buffer.slice(..length).get_mapped_range().ok().map(|data| decode(&data, w, pitch, fmt));
                buffer.unmap();
                values
            });
            busy.store(false, Ordering::Release);
            done(sample);
        });
        Ok(())
    }
}

impl Slot {
    fn new(device: &wgpu::Device, size: u64) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky pixels"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self { buffer, busy: Arc::new(AtomicBool::new(false)) }
    }
}
