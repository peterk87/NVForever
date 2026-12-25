//! What render passes and submissions cost the CPU with and without the changes that
//! tests/wgpu_less_cpu.rs checks: `cargo test --release -p nvf-rtgi-live --test wgpu_less_cpu_time -- --ignored
//! --nocapture`. Bindless groups of a few hundred textures, each bound many times in a pass, as
//! the materials of a cell are.

use std::time::{Duration, Instant};

use wgpu::wgc::command::less_cpu;

const TEXTURES: usize = 2400;
const GROUPS: usize = 8;
const PER_GROUP: usize = 300;
const PASSES: usize = 6;
const BINDS: usize = 400;
const FRAMES: usize = 300;

const SHADER: &str = r#"
@group(0) @binding(0) var textures: binding_array<texture_2d<f32>>;
@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}
@fragment
fn fragment() -> @location(0) vec4<f32> {
    return textureLoad(textures[7], vec2<i32>(0, 0), 0);
}
"#;

fn wait<T>(future: impl std::future::Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

/// The median times to finish (record) and to submit a frame of [`PASSES`] passes, each in a
/// command buffer of its own, that bind the groups in turn, [`BINDS`] times in all, and draw.
fn time(real: bool, new_texture_each_frame: bool) -> Option<[Duration; 2]> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: if real { wgpu::Backends::PRIMARY } else { wgpu::Backends::NOOP },
        flags: wgpu::InstanceFlags::empty(),
        backend_options: wgpu::BackendOptions { noop: wgpu::NoopBackendOptions::enabled(), ..Default::default() },
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = wait(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) = wait(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::TEXTURE_BINDING_ARRAY,
        required_limits: wgpu::Limits { max_binding_array_elements_per_shader_stage: PER_GROUP as u32, ..Default::default() },
        ..Default::default()
    }))
    .ok()?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = |size: u32, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let sampled = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
    let upload = |texture: &wgpu::Texture| {
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(16), rows_per_image: None };
        queue.write_texture(texture.as_image_copy(), &[80; 64], layout, texture.size());
    };
    let textures: Vec<_> = (0..TEXTURES).map(|_| texture(4, sampled)).collect();
    textures.iter().for_each(upload);
    let views: Vec<_> = textures.iter().map(|t| t.create_view(&Default::default())).collect();
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: std::num::NonZeroU32::new(PER_GROUP as u32),
        }],
    });
    let group = |views: &[&wgpu::TextureView]| {
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureViewArray(views) }] })
    };
    let slab = |g: usize| views[g * PER_GROUP..(g + 1) * PER_GROUP].iter().collect::<Vec<_>>();
    let mut groups: Vec<_> = (0..GROUPS).map(|g| group(&slab(g))).collect();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vertex"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fragment"), compilation_options: Default::default(), targets: &[Some(format.into())] }),
        multiview_mask: None,
        cache: None,
    });
    let target = texture(4, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());

    let mut times = [Vec::new(), Vec::new()];
    for frame in 0..FRAMES {
        if new_texture_each_frame {
            // As while a cell streams in: a material's slab gets a texture, so it is a new group.
            let new = texture(4, sampled);
            upload(&new);
            let new = new.create_view(&Default::default());
            let mut slab = slab(frame % GROUPS);
            slab[frame % PER_GROUP] = &new;
            groups[frame % GROUPS] = group(&slab);
        }
        let mut finish = Duration::ZERO;
        let mut buffers = Vec::with_capacity(PASSES);
        for _ in 0..PASSES {
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &target, depth_slice: None, resolve_target: None, ops: wgpu::Operations::default() })],
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                for bind in 0..BINDS {
                    pass.set_bind_group(0, &groups[bind % GROUPS], &[]);
                    pass.draw(0..3, 0..1);
                }
            }
            let start = Instant::now();
            buffers.push(encoder.finish());
            finish += start.elapsed();
        }
        let start = Instant::now();
        queue.submit(buffers);
        let submit = start.elapsed();
        if frame >= FRAMES / 3 {
            times[0].push(finish);
            times[1].push(submit);
        }
        if real && frame % 3 == 2 {
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
    }
    Some(times.map(|mut t| {
        t.sort();
        t[t.len() / 2]
    }))
}

#[test]
#[ignore = "a measurement"]
fn time_passes_with_many_textures() {
    // In a debug build the walks that are left out are done all the same, to check them.
    #[cfg(debug_assertions)]
    less_cpu::CHECK.set(false);
    println!("{PASSES} passes, {BINDS} binds and draws each, {GROUPS} groups of {PER_GROUP} textures; medians of a frame");
    for (real, streaming) in [(false, false), (false, true), (true, false), (true, true)] {
        println!("{}, {}:", if real { "GPU" } else { "no-op backend" }, if streaming { "a new texture and group each frame" } else { "nothing changes" });
        for (name, once, skip, settled, kept) in [
            ("before", false, false, false, false),
            ("bind groups once per pass", true, false, false, false),
            ("and no empty command buffers", true, true, false, false),
            ("and settled textures", true, true, true, false),
            ("and kept trackers", true, true, true, true),
            ("without them, again", true, true, true, false),
            ("before, again", false, false, false, false),
        ] {
            less_cpu::BIND_ONCE.set(once);
            less_cpu::SKIP_EMPTY.set(skip);
            less_cpu::SETTLED_TEXTURES.set(settled);
            less_cpu::KEEP_TRACKERS.set(kept);
            match time(real, streaming) {
                Some([finish, submit]) => println!("  {name}: record {finish:?}, submit {submit:?}"),
                None => println!("  no GPU"),
            }
        }
    }
}
