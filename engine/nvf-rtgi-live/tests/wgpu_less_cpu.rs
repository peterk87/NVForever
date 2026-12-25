//! The render passes and submissions of the vendored `wgpu-core` that do less work on the CPU
//! (engine/vendor/README.md): a bind group stored and checked once per pass, no internal
//! command buffer with nothing in it, settled textures left out of the walks, and the tables
//! of what a pass or a command buffer uses kept for the next one.
//!
//! Both ways run the same random command streams here, on wgpu's no-op backend, and every
//! texture and buffer transition, every clear of uninitialised memory and every error must be the same.
//! With only the new way a model of the GPU's texture states follows the transitions, so that
//! one that both ways lost would show as well. On a GPU both ways must draw the same picture.
#![cfg(debug_assertions)]

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::{Arc, Mutex, MutexGuard},
};

use wgpu::wgc::command::less_cpu::{
    self,
    record::{self, Event},
};
use wgpu::TextureUses;

/// The switches and counters are the whole process's.
static SWITCHES: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq)]
struct Ways {
    bind_once: bool,
    skip_empty: bool,
    settled: bool,
    kept: bool,
}

const OLD: Ways = Ways { bind_once: false, skip_empty: false, settled: false, kept: false };
const NEW: Ways = Ways { bind_once: true, skip_empty: true, settled: true, kept: true };

impl Ways {
    fn set(self) {
        less_cpu::BIND_ONCE.set(self.bind_once);
        less_cpu::SKIP_EMPTY.set(self.skip_empty);
        less_cpu::SETTLED_TEXTURES.set(self.settled);
        less_cpu::KEEP_TRACKERS.set(self.kept);
    }
}

/// Holds the switches for one test; the counters start at nothing.
fn alone() -> MutexGuard<'static, ()> {
    let guard = SWITCHES.lock().unwrap_or_else(|e| e.into_inner());
    less_cpu::STATS.set(true);
    counts();
    guard
}

#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    binds: usize,
    binds_saved: usize,
    walks_saved: usize,
    transits: usize,
    transits_saved: usize,
    walked: usize,
    left_out: usize,
    put_back: usize,
    unsettled: usize,
    trackers: usize,
    trackers_kept: usize,
}

/// The counts since the last call.
fn counts() -> Counts {
    Counts {
        binds: less_cpu::BINDS.take(),
        binds_saved: less_cpu::BINDS_SAVED.take(),
        walks_saved: less_cpu::WALKS_SAVED.take(),
        transits: less_cpu::TRANSITS.take(),
        transits_saved: less_cpu::TRANSITS_SAVED.take(),
        walked: less_cpu::TEXTURES_WALKED.take(),
        left_out: less_cpu::TEXTURES_LEFT_OUT.take(),
        put_back: less_cpu::TEXTURES_PUT_BACK.take(),
        unsettled: less_cpu::TEXTURES_UNSETTLED.take(),
        trackers: less_cpu::TRACKERS.take(),
        trackers_kept: less_cpu::TRACKERS_KEPT.take(),
    }
}

/// A small random number generator (SplitMix64), so that a stream is its seed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

// ---- the streams, as data ------------------------------------------------------------------

const SIZE: u32 = 16;
/// Textures that are only sampled and copied, then those that are drawn into as well.
const SAMPLED: usize = 48;
const TARGETS: usize = 4;
const GROUPS: usize = 20;
/// Bindings of a group: single layers, then whole arrays.
const SINGLE: usize = 6;
const ARRAYS: usize = 2;
const TARGET_SIZE: u32 = 64;

#[derive(Clone, Copy, Debug)]
struct Shape {
    mips: u32,
    layers: u32,
}

#[derive(Clone, Debug)]
struct ViewOf {
    texture: usize,
    mips: Range<u32>,
    layers: Range<u32>,
}

#[derive(Clone, Debug)]
enum Command {
    /// Binds (slot, group) and draws after some of them; or draws a bundle with the group.
    RenderPass { target: usize, clear: bool, binds: Vec<(u32, usize, bool)>, bundle: Option<usize> },
    ComputePass { groups: [usize; 2] },
    /// The same mip and layer of two textures.
    Copy { from: usize, to: usize, mip: u32, layers: [u32; 2] },
    /// From and to a buffer.
    CopyIn { to: usize, mip: u32, layer: u32, part: bool },
    CopyOut { from: usize, mip: u32, layer: u32 },
    Clear { texture: usize, mip: u32 },
    /// To a state of the caller's choice.
    Transition { texture: usize, mips: Option<Range<u32>>, state: TextureUses },
}

#[derive(Clone, Debug)]
enum Op {
    Write { texture: usize, mip: u32, layer: u32, part: bool, value: u8 },
    NewView { texture: usize },
    NewGroup { group: usize, views: Vec<ViewOf> },
    /// And another texture takes its place, which no group has yet.
    Destroy { texture: usize },
    /// Finishes a command buffer.
    Encode { commands: Vec<Command> },
    /// Submits these of the finished command buffers, in this order.
    Submit { which: Vec<usize> },
}

struct Stream {
    shapes: Vec<Shape>,
    ops: Vec<Op>,
}

fn stream(seed: u64, ops: usize, destroys: bool) -> Stream {
    let mut random = Random(seed);
    let r = &mut random;
    let shapes: Vec<Shape> = (0..SAMPLED + TARGETS)
        .map(|i| if i >= SAMPLED { Shape { mips: 1, layers: 1 } } else { Shape { mips: 1 + r.below(4) as u32, layers: if r.chance(70) { 1 } else { 3 } } })
        .collect();
    let mut members: Vec<Vec<usize>> = Vec::new();
    let mut out = Vec::new();
    // Most textures are uploaded before their first use; a few are read uninitialised.
    for (texture, shape) in shapes.iter().enumerate().take(SAMPLED) {
        if r.chance(10) {
            continue;
        }
        for mip in 0..shape.mips {
            for layer in 0..shape.layers {
                if r.chance(97) {
                    out.push(Op::Write { texture, mip, layer, part: false, value: r.next() as u8 });
                }
            }
        }
    }
    let new_group = |r: &mut Random| -> Vec<ViewOf> {
        let views: Vec<ViewOf> = (0..SINGLE + ARRAYS)
            .map(|binding| {
                let texture = if binding == 0 && r.chance(15) { SAMPLED + r.below(TARGETS) } else { r.below(SAMPLED) };
                let shape = shapes[texture];
                let base = if r.chance(75) { 0 } else { r.below(shape.mips as usize) as u32 };
                let count = if r.chance(75) { shape.mips - base } else { 1 + r.below((shape.mips - base) as usize) as u32 };
                let layers = if binding < SINGLE {
                    let layer = r.below(shape.layers as usize) as u32;
                    layer..layer + 1
                } else {
                    0..shape.layers
                };
                ViewOf { texture, mips: base..base + count, layers }
            })
            .collect();
        views
    };
    for group in 0..GROUPS {
        let views = new_group(r);
        members.push(views.iter().map(|v| v.texture).collect());
        out.push(Op::NewGroup { group, views });
    }

    let mut finished = 0;
    let mut dead: BTreeSet<usize> = BTreeSet::new();
    for _ in 0..ops {
        let pick_shape = |r: &mut Random, texture: usize| {
            let shape = shapes[texture];
            (r.below(shape.mips as usize) as u32, r.below(shape.layers as usize) as u32)
        };
        // A group with a destroyed texture is used now and then, to see the error.
        let live_group = |r: &mut Random, dead: &BTreeSet<usize>, without: Option<usize>, members: &Vec<Vec<usize>>| -> usize {
            loop {
                let group = r.below(GROUPS);
                let drawn_into = without.is_some_and(|t| members[group].contains(&t));
                if (!dead.contains(&group) || r.chance(5)) && !drawn_into {
                    return group;
                }
            }
        };
        match r.below(100) {
            0..12 => {
                let texture = r.below(SAMPLED);
                let (mip, layer) = pick_shape(r, texture);
                out.push(Op::Write { texture, mip, layer, part: r.chance(30), value: r.next() as u8 });
            }
            12..16 => out.push(Op::NewView { texture: r.below(SAMPLED) }),
            16..22 => {
                let group = dead.pop_first().unwrap_or_else(|| r.below(GROUPS));
                let views = new_group(r);
                members[group] = views.iter().map(|v| v.texture).collect();
                out.push(Op::NewGroup { group, views });
            }
            22..24 if destroys => {
                let texture = r.below(SAMPLED);
                dead.extend((0..GROUPS).filter(|&g| members[g].contains(&texture)));
                out.push(Op::Destroy { texture });
            }
            22..65 => {
                let commands = (0..1 + r.below(5))
                    .map(|_| match r.below(100) {
                        0..60 => {
                            let target = SAMPLED + r.below(TARGETS);
                            let binds = (0..1 + r.below(12)).map(|_| (r.below(2) as u32, live_group(r, &dead, Some(target), &members), r.chance(80))).collect();
                            let bundle = r.chance(15).then(|| live_group(r, &dead, Some(target), &members));
                            Command::RenderPass { target, clear: r.chance(20), binds, bundle }
                        }
                        60..70 => Command::ComputePass { groups: [live_group(r, &dead, None, &members), live_group(r, &dead, None, &members)] },
                        70..78 => {
                            let from = r.below(SAMPLED);
                            let to = loop {
                                let to = r.below(SAMPLED);
                                if to != from {
                                    break to;
                                }
                            };
                            let mip = r.below(shapes[from].mips.min(shapes[to].mips) as usize) as u32;
                            Command::Copy { from, to, mip, layers: [r.below(shapes[from].layers as usize) as u32, r.below(shapes[to].layers as usize) as u32] }
                        }
                        78..84 => {
                            let to = r.below(SAMPLED);
                            let (mip, layer) = pick_shape(r, to);
                            Command::CopyIn { to, mip, layer, part: r.chance(30) }
                        }
                        84..90 => {
                            let from = r.below(SAMPLED);
                            let (mip, layer) = pick_shape(r, from);
                            Command::CopyOut { from, mip, layer }
                        }
                        90..94 => {
                            let texture = r.below(SAMPLED);
                            Command::Clear { texture, mip: pick_shape(r, texture).0 }
                        }
                        _ => {
                            let texture = r.below(SAMPLED);
                            let mip = pick_shape(r, texture).0;
                            let state = [TextureUses::RESOURCE, TextureUses::COPY_SRC, TextureUses::COPY_DST][r.below(3)];
                            Command::Transition { texture, mips: r.chance(50).then_some(mip..mip + 1), state }
                        }
                    })
                    .collect();
                out.push(Op::Encode { commands });
                finished += 1;
            }
            _ => {
                // One or a few, often not in the order they were finished in; some are never
                // submitted.
                let which: BTreeMap<u64, usize> = (0..finished).filter(|_| r.chance(60)).map(|i| (i as u64, i)).collect::<Vec<_>>().into_iter().map(|(_, i)| (r.next(), i)).collect();
                finished = 0;
                out.push(Op::Submit { which: which.into_values().collect() });
            }
        }
    }
    // What state every subresource ends in: the transition for a last write shows it.
    out.push(Op::Submit { which: (0..finished).collect() });
    for (texture, shape) in shapes.iter().enumerate().take(SAMPLED) {
        for mip in 0..shape.mips {
            for layer in 0..shape.layers {
                out.push(Op::Write { texture, mip, layer, part: true, value: 0 });
            }
        }
    }
    Stream { shapes, ops: out }
}

// ---- running a stream ----------------------------------------------------------------------

const SHADER: &str = r#"
@group(0) @binding(0) var a0: texture_2d<f32>;
@group(0) @binding(1) var a1: texture_2d<f32>;
@group(0) @binding(2) var a2: texture_2d<f32>;
@group(0) @binding(3) var a3: texture_2d<f32>;
@group(0) @binding(4) var a4: texture_2d<f32>;
@group(0) @binding(5) var a5: texture_2d<f32>;
@group(0) @binding(6) var a6: texture_2d_array<f32>;
@group(0) @binding(7) var a7: texture_2d_array<f32>;
@group(1) @binding(0) var b0: texture_2d<f32>;
@group(1) @binding(1) var b1: texture_2d<f32>;
@group(1) @binding(2) var b2: texture_2d<f32>;
@group(1) @binding(3) var b3: texture_2d<f32>;
@group(1) @binding(4) var b4: texture_2d<f32>;
@group(1) @binding(5) var b5: texture_2d<f32>;
@group(1) @binding(6) var b6: texture_2d_array<f32>;
@group(1) @binding(7) var b7: texture_2d_array<f32>;

fn all() -> vec4<f32> {
    let o = vec2<i32>(0, 0);
    let a = textureLoad(a0, o, 0) + textureLoad(a1, o, 0) * 2.0 + textureLoad(a2, o, 0) * 3.0
        + textureLoad(a3, o, 0) * 5.0 + textureLoad(a4, o, 0) * 7.0 + textureLoad(a5, o, 0) * 11.0
        + textureLoad(a6, o, 0, 0) * 13.0 + textureLoad(a7, o, 0, 0) * 17.0;
    let b = textureLoad(b0, o, 0) * 19.0 + textureLoad(b1, o, 0) * 23.0 + textureLoad(b2, o, 0) * 29.0
        + textureLoad(b3, o, 0) * 31.0 + textureLoad(b4, o, 0) * 37.0 + textureLoad(b5, o, 0) * 41.0
        + textureLoad(b6, o, 0, 0) * 43.0 + textureLoad(b7, o, 0, 0) * 47.0;
    return fract((a + b) * 0.37);
}

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return all();
}

@group(2) @binding(0) var<storage, read_write> sum: vec4<f32>;

@compute @workgroup_size(1)
fn compute() {
    sum = all();
}
"#;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    errors: Arc<Mutex<Vec<String>>>,
    layout: wgpu::BindGroupLayout,
    render: wgpu::RenderPipeline,
    compute: wgpu::ComputePipeline,
    sum: wgpu::BindGroup,
    buffer: wgpu::Buffer,
}

impl Gpu {
    /// Without a GPU, or on one if there is one. `None`: there is none.
    fn new(real: bool) -> Option<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: if real { wgpu::Backends::PRIMARY } else { wgpu::Backends::NOOP },
            // As in the game: without the validation of indirect draws, which needs a command
            // buffer before every pass.
            flags: wgpu::InstanceFlags::empty(),
            backend_options: wgpu::BackendOptions { noop: wgpu::NoopBackendOptions::enabled(), ..Default::default() },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        let (device, queue) = pollster(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::CLEAR_TEXTURE,
            required_limits: wgpu::Limits { max_sampled_textures_per_shader_stage: 16, ..Default::default() },
            ..Default::default()
        }))
        .ok()?;
        let errors: Arc<Mutex<Vec<String>>> = Default::default();
        let to = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| to.lock().unwrap().push(error.to_string())));

        let stages = wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE;
        let entries: Vec<_> = (0..SINGLE + ARRAYS)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding: binding as u32,
                visibility: stages,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: if binding < SINGLE { wgpu::TextureViewDimension::D2 } else { wgpu::TextureViewDimension::D2Array },
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries });
        let sum_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let pipeline_layout = |groups: &[Option<&wgpu::BindGroupLayout>]| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: groups, immediate_size: 0 });
        let render = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&pipeline_layout(&[Some(&layout), Some(&layout)])),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vertex"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fragment"), compilation_options: Default::default(), targets: &[Some(FORMAT.into())] }),
            multiview_mask: None,
            cache: None,
        });
        let compute = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: Some(&pipeline_layout(&[Some(&layout), Some(&layout), Some(&sum_layout)])),
            module: &module,
            entry_point: Some("compute"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |usage, size| device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
        let storage = buffer(wgpu::BufferUsages::STORAGE, 16);
        let sum = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &sum_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: storage.as_entire_binding() }] });
        let buffer = buffer(wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST, 256 * SIZE as u64);
        queue.write_buffer(&buffer, 0, &(0..256 * SIZE).map(|i| (i % 251) as u8).collect::<Vec<_>>());
        assert_eq!(*errors.lock().unwrap(), Vec::<String>::new());
        Some(Self { device, queue, errors, layout, render, compute, sum, buffer })
    }

    fn texture(&self, shape: Shape, target: bool) -> wgpu::Texture {
        let size = if target { TARGET_SIZE } else { SIZE };
        let copies = wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: shape.layers },
            mip_level_count: shape.mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | copies | if target { wgpu::TextureUsages::RENDER_ATTACHMENT } else { wgpu::TextureUsages::empty() },
            view_formats: &[],
        })
    }

    fn group(&self, views: &[wgpu::TextureView]) -> wgpu::BindGroup {
        let entries: Vec<_> = views.iter().enumerate().map(|(i, view)| wgpu::BindGroupEntry { binding: i as u32, resource: wgpu::BindingResource::TextureView(view) }).collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layout, entries: &entries })
    }

    fn write(&self, texture: &wgpu::Texture, mip: u32, layer: u32, part: bool, value: u8) {
        let size = (SIZE >> mip) >> part as u32;
        let data: Vec<u8> = (0..size * size * 4).map(|i| value.wrapping_add(i as u8)).collect();
        self.queue.write_texture(
            at(texture, mip, layer),
            &data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 4), rows_per_image: None },
            wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        );
    }
}

fn at(texture: &wgpu::Texture, mip: u32, layer: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo { texture, mip_level: mip, origin: wgpu::Origin3d { x: 0, y: 0, z: layer }, aspect: wgpu::TextureAspect::All }
}

/// Waits for wgpu's futures, which are ready at once or after a poll of the device.
fn pollster<T>(future: impl std::future::Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::yield_now();
    }
}

/// What came of an [`Op`].
#[derive(Debug, Default)]
struct Outcome {
    events: Vec<Event>,
    errors: Vec<String>,
}

struct Run {
    outcomes: Vec<Outcome>,
    /// The render targets at the end, on a GPU.
    pictures: Vec<Vec<u8>>,
}

fn run(stream: &Stream, ways: Ways, real: bool) -> Option<Run> {
    ways.set();
    let gpu = Gpu::new(real)?;
    let device = &gpu.device;
    let mut textures: Vec<wgpu::Texture> = stream.shapes.iter().enumerate().map(|(i, &shape)| gpu.texture(shape, i >= SAMPLED)).collect();
    // Destroyed textures and replaced groups stay alive, so that an index in the trackers is
    // never used again and means the same in every run.
    let mut kept = Vec::new();
    let mut groups: Vec<Option<wgpu::BindGroup>> = vec![None; GROUPS];
    let mut finished: Vec<Option<wgpu::CommandBuffer>> = Vec::new();
    let mut outcomes = Vec::new();
    let mut draws = 0u32;
    record::start();
    for op in &stream.ops {
        match op {
            &Op::Write { texture, mip, layer, part, value } => gpu.write(&textures[texture], mip, layer, part, value),
            &Op::NewView { texture } => drop(textures[texture].create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })),
            Op::NewGroup { group, views } => {
                let views: Vec<_> = views
                    .iter()
                    .enumerate()
                    .map(|(binding, view)| {
                        textures[view.texture].create_view(&wgpu::TextureViewDescriptor {
                            dimension: Some(if binding < SINGLE { wgpu::TextureViewDimension::D2 } else { wgpu::TextureViewDimension::D2Array }),
                            base_mip_level: view.mips.start,
                            mip_level_count: Some(view.mips.len() as u32),
                            base_array_layer: view.layers.start,
                            array_layer_count: Some(view.layers.len() as u32),
                            ..Default::default()
                        })
                    })
                    .collect();
                groups[*group] = Some(gpu.group(&views));
            }
            &Op::Destroy { texture } => {
                textures[texture].destroy();
                let new = gpu.texture(stream.shapes[texture], false);
                kept.push(std::mem::replace(&mut textures[texture], new));
            }
            Op::Encode { commands } => {
                let bundles: Vec<_> = commands
                    .iter()
                    .map(|command| match command {
                        Command::RenderPass { bundle: Some(group), .. } => {
                            let mut encoder = device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor { label: None, color_formats: &[Some(FORMAT)], depth_stencil: None, sample_count: 1, multiview: None });
                            encoder.set_pipeline(&gpu.render);
                            encoder.set_bind_group(0, &groups[*group], &[]);
                            encoder.set_bind_group(1, &groups[*group], &[]);
                            encoder.draw(0..3, 0..1);
                            Some(encoder.finish(&Default::default()))
                        }
                        _ => None,
                    })
                    .collect();
                let mut encoder = device.create_command_encoder(&Default::default());
                for (command, bundle) in commands.iter().zip(&bundles) {
                    match command {
                        Command::RenderPass { target, clear, binds, .. } => {
                            let view = textures[*target].create_view(&Default::default());
                            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: None,
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations { load: if *clear { wgpu::LoadOp::Clear(wgpu::Color::GREEN) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store },
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            pass.set_pipeline(&gpu.render);
                            let mut bound = [false; 2];
                            for &(slot, group, draw) in binds {
                                pass.set_bind_group(slot, &groups[group], &[]);
                                bound[slot as usize] = true;
                                if draw && bound == [true; 2] {
                                    // Each draw has a pixel of its own.
                                    let pixel = draws % (TARGET_SIZE * TARGET_SIZE);
                                    draws += 1;
                                    pass.set_viewport((pixel % TARGET_SIZE) as f32, (pixel / TARGET_SIZE) as f32, 1.0, 1.0, 0.0, 1.0);
                                    pass.draw(0..3, 0..1);
                                }
                            }
                            if let Some(bundle) = bundle {
                                pass.execute_bundles([bundle]);
                            }
                        }
                        Command::ComputePass { groups: [a, b] } => {
                            let mut pass = encoder.begin_compute_pass(&Default::default());
                            pass.set_pipeline(&gpu.compute);
                            pass.set_bind_group(0, &groups[*a], &[]);
                            pass.set_bind_group(1, &groups[*b], &[]);
                            pass.set_bind_group(2, &gpu.sum, &[]);
                            pass.dispatch_workgroups(1, 1, 1);
                        }
                        &Command::Copy { from, to, mip, layers } => {
                            let size = SIZE >> mip;
                            encoder.copy_texture_to_texture(at(&textures[from], mip, layers[0]), at(&textures[to], mip, layers[1]), wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 });
                        }
                        &Command::CopyIn { to, mip, layer, part } => {
                            let size = (SIZE >> mip) >> part as u32;
                            let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: None };
                            encoder.copy_buffer_to_texture(wgpu::TexelCopyBufferInfo { buffer: &gpu.buffer, layout }, at(&textures[to], mip, layer), wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 });
                        }
                        &Command::CopyOut { from, mip, layer } => {
                            let size = SIZE >> mip;
                            let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: None };
                            encoder.copy_texture_to_buffer(at(&textures[from], mip, layer), wgpu::TexelCopyBufferInfo { buffer: &gpu.buffer, layout }, wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 });
                        }
                        &Command::Clear { texture, mip } => encoder.clear_texture(&textures[texture], &wgpu::ImageSubresourceRange { base_mip_level: mip, mip_level_count: Some(1), ..Default::default() }),
                        Command::Transition { texture, mips, state } => {
                            let selector = mips.clone().map(|mips| wgpu::wgt::TextureSelector { mips, layers: 0..stream.shapes[*texture].layers });
                            encoder.transition_resources(std::iter::empty(), std::iter::once(wgpu::TextureTransition { texture: &textures[*texture], selector, state: *state }));
                        }
                    }
                }
                finished.push(Some(encoder.finish()));
            }
            Op::Submit { which } => {
                let buffers: Vec<_> = which.iter().map(|&i| finished[i].take().unwrap()).collect();
                finished.clear();
                gpu.queue.submit(buffers);
            }
        }
        outcomes.push(Outcome { events: record::take(), errors: std::mem::take(&mut gpu.errors.lock().unwrap()) });
    }
    let pictures = if real { textures[SAMPLED..].iter().map(|target| read(&gpu, target)).collect() } else { Vec::new() };
    Some(Run { outcomes, pictures })
}

fn read(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<u8> {
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (TARGET_SIZE * TARGET_SIZE * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(TARGET_SIZE * 4), rows_per_image: None };
    encoder.copy_texture_to_buffer(at(texture, 0, 0), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout }, texture.size());
    gpu.queue.submit([encoder.finish()]);
    buffer.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.get_mapped_range(..).unwrap().to_vec();
    data
}

/// What happened to a mip of a layer, in order.
#[derive(Debug, PartialEq)]
enum Step {
    Transition(TextureUses, TextureUses),
    Clear,
}

/// By texture (its index in the trackers), mip and layer.
type Steps = BTreeMap<(u32, u32, u32), Vec<Step>>;

fn steps(events: &[Event]) -> Steps {
    let mut steps = Steps::new();
    let mut add = |texture: u32, mips: &Range<u32>, layers: &Range<u32>, step: &dyn Fn() -> Step| {
        for mip in mips.clone() {
            for layer in layers.clone() {
                steps.entry((texture, mip, layer)).or_default().push(step());
            }
        }
    };
    for event in events {
        match event {
            &Event::Transition { texture, ref mips, ref layers, from, to } => add(texture, mips, layers, &|| Step::Transition(from, to)),
            Event::Clear { texture, mips, layers } => add(*texture, mips, layers, &|| Step::Clear),
            Event::Buffer { .. } | Event::CommandBuffer | Event::Destroy { .. } => {}
        }
    }
    steps
}

/// The transitions of each buffer, in order.
fn buffer_steps(events: &[Event]) -> BTreeMap<u32, Vec<(wgpu::BufferUses, wgpu::BufferUses)>> {
    let mut steps = BTreeMap::<_, Vec<_>>::new();
    for event in events {
        if let &Event::Buffer { buffer, from, to } = event {
            steps.entry(buffer).or_default().push((from, to));
        }
    }
    steps
}

// ---- the tests -----------------------------------------------------------------------------

const EACH: [Ways; 5] = [
    Ways { bind_once: true, ..OLD },
    Ways { skip_empty: true, ..OLD },
    Ways { settled: true, ..OLD },
    Ways { kept: true, ..OLD },
    NEW,
];

/// Every transition and clear, in every command buffer, submission and write, and every error.
#[test]
fn random_streams_do_the_same_to_every_texture() {
    let _alone = alone();
    let mut sum = Counts::default();
    let mut errors = 0;
    let mut buffers = 0;
    for seed in 0..60 {
        let stream = stream(seed, 160, seed % 3 != 0);
        let old = run(&stream, OLD, false).unwrap();
        let before = counts();
        assert_eq!((before.left_out, before.binds_saved, before.transits_saved, before.trackers_kept), (0, 0, 0, 0));
        errors += old.outcomes.iter().filter(|o| !o.errors.is_empty()).count();
        for ways in EACH {
            let new = run(&stream, ways, false).unwrap();
            let c = counts();
            if ways == NEW {
                sum.binds_saved += c.binds_saved;
                sum.walks_saved += c.walks_saved;
                sum.transits_saved += c.transits_saved;
                sum.transits += c.transits;
                sum.left_out += c.left_out;
                sum.walked += c.walked;
                sum.put_back += c.put_back;
                sum.unsettled += c.unsettled;
                sum.trackers += c.trackers;
                sum.trackers_kept += c.trackers_kept;
            }
            for (i, (old, new)) in old.outcomes.iter().zip(&new.outcomes).enumerate() {
                let context = || format!("seed {seed}, {ways:?}, operation {i}: {:?}", stream.ops[i]);
                assert_eq!(old.errors, new.errors, "{}", context());
                assert_eq!(steps(&old.events), steps(&new.events), "{}", context());
                buffers += buffer_steps(&old.events).values().map(Vec::len).sum::<usize>();
                assert_eq!(buffer_steps(&old.events), buffer_steps(&new.events), "{}", context());
            }
        }
    }
    println!("{errors} operations failed as they should; {buffers} transitions of buffers; {sum:?}");
    // The streams go through what they are for.
    assert!(errors > 50, "{errors}");
    assert!(sum.binds_saved > 1000 && sum.walks_saved > 500 && sum.transits_saved > 500, "{sum:?}");
    assert!(sum.left_out > 10_000 && sum.walked > 1000 && sum.put_back > 100 && sum.unsettled > 1000, "{sum:?}");
    assert!(buffers > 1000 && sum.trackers_kept * 10 > sum.trackers * 9, "{buffers}, {sum:?}");
}

/// The states of the textures, followed from the transitions alone: each starts from the state
/// the one before it left, and what a command buffer samples first is in the state for it.
#[test]
fn no_transition_is_missing() {
    let _alone = alone();
    let mut sampled = 0;
    for seed in 1000..1060 {
        let stream = stream(seed, 160, false);
        let new = run(&stream, NEW, false).unwrap();
        let mut states: BTreeMap<(u32, u32, u32), TextureUses> = BTreeMap::new();
        let apply = |events: &[Event], states: &mut BTreeMap<_, _>| {
            for (key, steps) in steps(events) {
                let state = states.entry(key).or_insert(TextureUses::UNINITIALIZED);
                for step in steps {
                    if let Step::Transition(from, to) = step {
                        assert_eq!(*state, from, "seed {seed}, {key:?}");
                        *state = to;
                    }
                }
            }
        };
        let mut views: Vec<Vec<ViewOf>> = vec![Vec::new(); GROUPS];
        // Finished command buffers: their events, what each uses first and what last.
        type Uses = BTreeMap<(u32, u32, u32), bool>;
        let mut finished: Vec<Option<(Vec<Event>, Uses, Uses)>> = Vec::new();
        for (op, outcome) in stream.ops.iter().zip(new.outcomes) {
            if !outcome.errors.is_empty() {
                panic!("seed {seed}: {op:?}: {:?}", outcome.errors);
            }
            match op {
                Op::NewGroup { group, views: v } => views[*group] = v.clone(),
                Op::Encode { commands } => {
                    let (mut first, mut last) = (Uses::new(), Uses::new());
                    for command in commands {
                        let mut note = |texture: usize, mips: Range<u32>, layers: Range<u32>, sampled: bool| {
                            for mip in mips {
                                for layer in layers.clone() {
                                    let key = (texture as u32, mip, layer);
                                    first.entry(key).or_insert(sampled);
                                    last.insert(key, sampled);
                                }
                            }
                        };
                        let mut groups = Vec::new();
                        match command {
                            Command::RenderPass { target, binds, bundle, .. } => {
                                note(*target, 0..1, 0..1, false);
                                groups.extend(binds.iter().map(|b| b.1).chain(*bundle));
                            }
                            Command::ComputePass { groups: g } => groups.extend(g),
                            Command::Copy { from, to, mip, layers } => {
                                note(*from, *mip..mip + 1, layers[0]..layers[0] + 1, false);
                                note(*to, *mip..mip + 1, layers[1]..layers[1] + 1, false);
                            }
                            Command::CopyIn { to: t, mip, layer, .. } | Command::CopyOut { from: t, mip, layer } => note(*t, *mip..mip + 1, *layer..layer + 1, false),
                            Command::Clear { texture, mip } => note(*texture, *mip..mip + 1, 0..stream.shapes[*texture].layers, false),
                            Command::Transition { texture, mips, state } => {
                                let shape = stream.shapes[*texture];
                                note(*texture, mips.clone().unwrap_or(0..shape.mips), 0..shape.layers, *state == TextureUses::RESOURCE);
                            }
                        }
                        for view in groups.iter().flat_map(|&g: &usize| &views[g]) {
                            note(view.texture, view.mips.clone(), view.layers.clone(), true);
                        }
                    }
                    finished.push(Some((outcome.events, first, last)));
                }
                Op::Submit { which } => {
                    let mut parts = outcome.events.split(|e| *e == Event::CommandBuffer);
                    assert_eq!(parts.next(), Some(&[][..]));
                    for &i in which {
                        let (events, first, last) = finished[i].take().unwrap();
                        apply(parts.next().unwrap(), &mut states);
                        for key in first.iter().filter(|u| *u.1).map(|u| u.0) {
                            assert_eq!(states.get(key), Some(&TextureUses::RESOURCE), "seed {seed}, {key:?} at its first use");
                            sampled += 1;
                        }
                        apply(&events, &mut states);
                        for key in last.iter().filter(|u| *u.1).map(|u| u.0) {
                            assert_eq!(states.get(key), Some(&TextureUses::RESOURCE), "seed {seed}, {key:?} at its last use");
                        }
                    }
                    assert!(parts.next().is_none());
                    finished.clear();
                }
                _ => apply(&outcome.events, &mut states),
            }
        }
    }
    let c = counts();
    println!("{sampled} first uses looked at; {c:?}");
    assert!(sampled > 10_000 && c.left_out > 10_000 && c.put_back > 100, "{sampled} {c:?}");
}

/// On a GPU, if there is one: the same pictures with every switch, uninitialised textures and
/// destroyed ones included.
#[test]
fn random_streams_draw_the_same_picture() {
    let _alone = alone();
    let mut drawn = 0;
    for seed in 2000..2008 {
        let stream = stream(seed, 160, seed % 2 == 0);
        let Some(old) = run(&stream, OLD, true) else {
            eprintln!("no GPU: not tested");
            return;
        };
        drawn += old.pictures.iter().flat_map(|p| p.chunks(4)).filter(|p| p[..] != [0; 4] && p[..] != [0, 255, 0, 255]).count();
        for ways in EACH {
            let new = run(&stream, ways, true).unwrap();
            assert!(old.pictures == new.pictures, "seed {seed}, {ways:?}");
        }
    }
    println!("{drawn} pixels drawn");
    assert!(drawn > 500, "{drawn}");
}

/// A group of textures uploaded once, and the group again.
fn settled_group(gpu: &Gpu) -> (Vec<wgpu::Texture>, wgpu::BindGroup) {
    let textures: Vec<_> = (0..SINGLE + ARRAYS).map(|_| gpu.texture(Shape { mips: 2, layers: 1 }, false)).collect();
    for texture in &textures {
        gpu.write(texture, 0, 0, false, 40);
        gpu.write(texture, 1, 0, false, 80);
    }
    let views: Vec<_> = textures
        .iter()
        .enumerate()
        .map(|(i, t)| t.create_view(&wgpu::TextureViewDescriptor { dimension: Some(if i < SINGLE { wgpu::TextureViewDimension::D2 } else { wgpu::TextureViewDimension::D2Array }), ..Default::default() }))
        .collect();
    let group = gpu.group(&views);
    (textures, group)
}

/// A pass that binds the groups in turn, `times` each, and draws after every bind.
fn pass_with(gpu: &Gpu, target: &wgpu::TextureView, groups: &[&wgpu::BindGroup], times: usize) -> wgpu::CommandBuffer {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations::default() })],
            ..Default::default()
        });
        pass.set_pipeline(&gpu.render);
        pass.set_bind_group(1, groups[0], &[]);
        for _ in 0..times {
            for &group in groups {
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }
    encoder.finish()
}

fn errors(gpu: &Gpu) -> Vec<String> {
    std::mem::take(&mut gpu.errors.lock().unwrap())
}

#[test]
fn a_pass_stores_and_checks_a_bind_group_once() {
    let _alone = alone();
    for ways in [OLD, NEW] {
        ways.set();
        let gpu = Gpu::new(false).unwrap();
        let target = gpu.texture(Shape { mips: 1, layers: 1 }, true).create_view(&Default::default());
        let (_a, a) = settled_group(&gpu);
        let (_b, b) = settled_group(&gpu);
        counts();
        gpu.queue.submit([pass_with(&gpu, &target, &[&a, &b], 100)]);
        let c = counts();
        assert_eq!(c.binds, 201);
        if ways == NEW {
            // `a` is bound to both slots at first. Each bind of slot 0 flushes slot 1 as well.
            assert_eq!((c.binds_saved, c.walks_saved), (199, 398), "{c:?}");
        } else {
            assert_eq!((c.binds_saved, c.walks_saved), (0, 0), "{c:?}");
        }
        assert_eq!(errors(&gpu), Vec::<String>::new());
    }
}

/// Textures are walked until the first submission that samples them, then no more; a use other
/// than sampling, a write or a new view makes the next pass walk that one again.
#[test]
fn textures_settle_and_unsettle() {
    let _alone = alone();
    NEW.set();
    let gpu = Gpu::new(false).unwrap();
    let target = gpu.texture(Shape { mips: 1, layers: 1 }, true).create_view(&Default::default());
    let (textures, group) = settled_group(&gpu);
    let all = textures.len();
    let pass = || pass_with(&gpu, &target, &[&group], 2);
    let walked = || {
        gpu.queue.submit([pass()]);
        let c = counts();
        assert_eq!(c.left_out + c.walked, all, "{c:?}");
        (c.walked, c.put_back)
    };
    counts();
    assert_eq!(walked(), (all, 0), "just uploaded");
    assert_eq!(walked(), (0, 0));
    assert_eq!(walked(), (0, 0));
    gpu.write(&textures[3], 1, 0, false, 7);
    // Walked by the pass, and looked at once more at the submission: it is not settled until
    // the device's tracker has seen it sampled there.
    assert_eq!(walked(), (1, 1), "written");
    assert_eq!(walked(), (0, 0));
    let _view = textures[4].create_view(&Default::default());
    assert_eq!(walked(), (1, 1), "a new view");
    assert_eq!(walked(), (0, 0));
    // Written after the pass was recorded: found at the submission.
    let recorded = pass();
    gpu.write(&textures[5], 0, 0, false, 7);
    record::start();
    gpu.queue.submit([recorded]);
    let transitions = record::take().into_iter().filter(|e| matches!(e, Event::Transition { to, .. } if *to == TextureUses::RESOURCE)).count();
    assert_eq!((counts().put_back, transitions), (1, 1));
    // Copied in a command buffer, which another one submitted with it samples after.
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_texture(at(&textures[0], 0, 0), at(&textures[1], 0, 0), wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 });
    gpu.queue.submit([encoder.finish(), pass()]);
    let c = counts();
    assert_eq!((c.walked, c.put_back), (0, 2), "{c:?}");
    assert_eq!(errors(&gpu), Vec::<String>::new());
}

#[test]
fn a_destroyed_texture_is_still_an_error() {
    let _alone = alone();
    for ways in [OLD, NEW] {
        ways.set();
        let gpu = Gpu::new(false).unwrap();
        let target = gpu.texture(Shape { mips: 1, layers: 1 }, true).create_view(&Default::default());
        let (textures, group) = settled_group(&gpu);
        for _ in 0..2 {
            gpu.queue.submit([pass_with(&gpu, &target, &[&group], 1)]);
        }
        let recorded = pass_with(&gpu, &target, &[&group], 1);
        assert_eq!(errors(&gpu), Vec::<String>::new());
        textures[2].destroy();
        gpu.queue.submit([recorded]);
        let at_submission = errors(&gpu);
        assert!(at_submission.len() == 1 && at_submission[0].contains("destroyed"), "{ways:?}: {at_submission:?}");
        // Recording one more is no error, submitting it is.
        let recorded = pass_with(&gpu, &target, &[&group], 1);
        assert_eq!(errors(&gpu), Vec::<String>::new(), "{ways:?}");
        gpu.queue.submit([recorded]);
        let after = errors(&gpu);
        assert!(after.len() == 1 && after[0].contains("destroyed"), "{ways:?}: {after:?}");
    }
}

/// On a GPU: a texture destroyed while a submission samples it stays until that is done.
#[test]
fn destroying_a_settled_texture_waits_for_the_gpu() {
    let _alone = alone();
    for ways in [OLD, NEW] {
        ways.set();
        let Some(gpu) = Gpu::new(true) else {
            eprintln!("no GPU: not tested");
            return;
        };
        let target = gpu.texture(Shape { mips: 1, layers: 1 }, true).create_view(&Default::default());
        let (textures, group) = settled_group(&gpu);
        for _ in 0..2 {
            gpu.queue.submit([pass_with(&gpu, &target, &[&group], 1)]);
        }
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        counts();
        // Long enough on the GPU: 64x64 pixels, 20,000 times.
        gpu.queue.submit([pass_with(&gpu, &target, &[&group], 20_000)]);
        assert_eq!(counts().left_out, if ways == NEW { textures.len() } else { 0 });
        record::start();
        textures[1].destroy();
        let events = record::take();
        assert!(matches!(events[..], [Event::Destroy { waits: true, .. }]), "{ways:?}: {events:?}");
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(errors(&gpu), Vec::<String>::new());
    }
}

/// Passes that find everything as they need it add no command buffer of wgpu's own.
#[test]
fn nothing_to_transition_is_no_command_buffer() {
    let _alone = alone();
    for ways in [OLD, NEW] {
        ways.set();
        let gpu = Gpu::new(false).unwrap();
        let target = gpu.texture(Shape { mips: 1, layers: 1 }, true).create_view(&Default::default());
        let (_textures, group) = settled_group(&gpu);
        for _ in 0..2 {
            gpu.queue.submit([pass_with(&gpu, &target, &[&group], 1)]);
        }
        counts();
        for _ in 0..10 {
            gpu.queue.submit([pass_with(&gpu, &target, &[&group], 1)]);
        }
        let c = counts();
        assert_eq!((c.transits, c.transits_saved), if ways == NEW { (0, 20) } else { (20, 0) });
        // One without commands, too.
        gpu.queue.submit([gpu.device.create_command_encoder(&Default::default()).finish()]);
        assert_eq!(errors(&gpu), Vec::<String>::new());
    }
}
