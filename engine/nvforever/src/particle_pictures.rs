//! The same particles drawn both ways on the GPU: squares made from records
//! (`nvf_assets::particle_quads`) beside the meshes that were rewritten each frame, in every
//! way particles are blended here, lit and unlit, cut out in the prepass, soft against a wall,
//! over each other, sorted by their emitter, on a camera's own layer, near the world's origin
//! and far out. Needs a GPU, so it runs on request:
//!
//! ```text
//! cargo test -p nvforever --lib particles::pictures -- --ignored --nocapture
//! ```

use super::tests::{test_def, test_particle};
use super::*;
use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, PollType, TexelCopyBufferInfo, TexelCopyBufferLayout, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use nvf_assets::particles::Strip;
use nvf_assets::{nif_material, NifMaterial, NifMaterialPlugin};

const SIZE: UVec2 = UVec2::new(640, 360);
const FRAMES: usize = 14;
/// The world camera looks the other way in these frames.
const AWAY: std::ops::Range<usize> = 8..10;
/// Far out in the Mojave (game units): positions there are held to 1/128 of a unit.
const FAR: Vec3 = Vec3::new(-71_300.0, 48_900.0, 9_200.0);
/// A channel may be off by this much of 255: positions differ by a rounding.
const CLOSE: u8 = 2;

#[derive(Resource)]
struct Target(Handle<Image>);

/// The frame being drawn, and whether every system's particles are in reverse.
#[derive(Resource, Default)]
struct Shown {
    frame: usize,
    backwards: bool,
}

/// Where the scene is (game space) and how many of it.
#[derive(Resource, Clone, Copy)]
struct Place {
    origin: Vec3,
    copies: usize,
}

struct Kind {
    name: &'static str,
    mode: AlphaMode,
    lit: bool,
    soft: f32,
    at: Vec3,
    /// How far its particles lie from `at`.
    wide: f32,
    radius: f32,
    count: fn(usize) -> usize,
    strip: bool,
    /// Its draw is sorted by its emitter (a placed reference's), not by its particles.
    placed: bool,
    /// Under a camera, on its layer.
    overlay: bool,
}

const PLAIN: Kind = Kind { name: "", mode: AlphaMode::Blend, lit: false, soft: 0.0, at: Vec3::ZERO, wide: 20.0, radius: 8.0, count: |_| 20, strip: false, placed: false, overlay: false };
const KINDS: [Kind; 10] = [
    Kind { name: "smoke, soft at the floor and the wall", soft: 14.0, at: Vec3::new(0.0, 200.0, 10.0), radius: 14.0, count: |_| 40, ..PLAIN },
    Kind { name: "haze in the smoke, lit", lit: true, at: Vec3::new(12.0, 210.0, 16.0), radius: 11.0, count: |_| 25, ..PLAIN },
    // Through two of the shared meshes' sizes.
    Kind { name: "sparks, more each frame", mode: AlphaMode::Add, soft: 6.0, at: Vec3::new(-50.0, 180.0, 22.0), radius: 3.5, count: |f| 5 + f * 11, ..PLAIN },
    Kind { name: "soot", mode: AlphaMode::Multiply, at: Vec3::new(50.0, 190.0, 20.0), count: |_| 12, ..PLAIN },
    Kind { name: "leaves, cut out", mode: AlphaMode::Mask(0.5), lit: true, at: Vec3::new(-40.0, 160.0, 10.0), radius: 5.0, count: |_| 30, ..PLAIN },
    Kind { name: "a fire that goes out and comes back", soft: 8.0, at: Vec3::new(-10.0, 170.0, 10.0), count: |f| if (4..6).contains(&f) { 0 } else { 18 }, placed: true, ..PLAIN },
    Kind { name: "rain", at: Vec3::new(0.0, 230.0, 30.0), wide: 90.0, radius: 0.8, count: |_| 900, ..PLAIN },
    Kind { name: "a ribbon", at: Vec3::new(30.0, 150.0, 20.0), radius: 3.0, count: |_| 3, strip: true, ..PLAIN },
    Kind { name: "in front of a camera of its own", at: Vec3::new(14.0, 40.0, -8.0), wide: 5.0, radius: 2.0, count: |_| 12, overlay: true, ..PLAIN },
    Kind { name: "in front of that camera, added", mode: AlphaMode::Add, at: Vec3::new(-14.0, 40.0, -8.0), wide: 5.0, radius: 2.0, count: |_| 12, overlay: true, ..PLAIN },
];

fn app(origin: Vec3, copies: usize) -> App {
    let mut app = App::new();
    let plugins = DefaultPlugins
        .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
        .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
        .disable::<bevy::winit::WinitPlugin>()
        .disable::<bevy::log::LogPlugin>()
        .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>();
    app.add_plugins((plugins, NifMaterialPlugin))
        .insert_resource(ClearColor(Color::srgb(0.3, 0.4, 0.6)))
        .insert_resource(Place { origin, copies })
        .init_resource::<Particles>()
        .init_resource::<Shown>()
        .add_systems(Startup, scene)
        .add_systems(Update, (drift, take_basis).chain())
        .add_systems(PostUpdate, draw.in_set(ParticleDrawSet));
    configure_draw_set(&mut app);
    app.finish();
    app.cleanup();
    app
}

/// A round picture, faint at its rim, each quarter of another colour: a square turned or
/// mirrored shows.
fn picture() -> Image {
    let texel = |i: usize| {
        let (x, y) = ((i % 32) as f32 - 15.5, (i / 32) as f32 - 15.5);
        let alpha = (1.0 - (x * x + y * y).sqrt() / 16.0).clamp(0.0, 1.0);
        let [r, g, b] = match (x < 0.0, y < 0.0) {
            (true, true) => [250, 90, 40],
            (false, true) => [240, 220, 60],
            (true, false) => [70, 200, 90],
            (false, false) => [80, 110, 240],
        };
        [r, g, b, (alpha * 255.0) as u8]
    };
    Image::new(Extent3d { width: 32, height: 32, depth_or_array_layers: 1 }, TextureDimension::D2, (0..32 * 32).flat_map(texel).collect(), TextureFormat::Rgba8UnormSrgb, default())
}

fn scene(mut commands: Commands, place: Res<Place>, mut p: ResMut<Particles>, mut images: ResMut<Assets<Image>>, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<NifMaterial>>) {
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = images.add(target);
    commands.insert_resource(Target(target.clone()));
    let picture = images.add(picture());
    let to_bevy = crate::world::game_to_bevy();
    let origin = to_bevy.transform_point(place.origin);
    let root = commands.spawn((WorldRoot, to_bevy, Visibility::default())).id();
    let plain = |c: Color| nif_material(StandardMaterial { base_color: c, perceptual_roughness: 0.9, ..default() });
    commands.spawn((Mesh3d(meshes.add(Plane3d::default().mesh().size(900.0, 900.0))), MeshMaterial3d(materials.add(plain(Color::srgb(0.45, 0.4, 0.35)))), Transform::from_translation(origin)));
    commands.spawn((Mesh3d(meshes.add(Cuboid::new(40.0, 60.0, 8.0))), MeshMaterial3d(materials.add(plain(Color::srgb(0.6, 0.6, 0.65)))), Transform::from_translation(origin + Vec3::new(4.0, 15.0, -204.0)).with_rotation(Quat::from_rotation_y(0.4))));
    commands.spawn((DirectionalLight::default(), Transform::from_xyz(4.0, 9.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y)));
    // As the game's: the world camera with its prepass and occlusion culling, the arms' over it.
    commands.spawn((Camera3d::default(), RenderTarget::Image(target.clone().into()), Msaa::Off, DepthPrepass, OcclusionCulling, crate::fly::FlyCam { yaw: 0.0, pitch: 0.0, speed: 0.0 }));
    let arms = RenderLayers::layer(crate::sky::ARMS_LAYER);
    let over = commands
        .spawn((Camera3d::default(), Camera { order: 1, clear_color: ClearColorConfig::None, ..default() }, RenderTarget::Image(target.into()), Msaa::Off, DepthPrepass, arms.clone(), Transform::from_translation(origin)))
        .id();
    let holder = commands.spawn((to_bevy, Visibility::default(), ChildOf(over))).id();
    for copy in 0..place.copies {
        for kind in &KINDS {
            let base = StandardMaterial { base_color_texture: Some(picture.clone()), unlit: !kind.lit, alpha_mode: kind.mode, cull_mode: None, double_sided: kind.lit, ..default() };
            let mut material = nif_material(base);
            material.extension.soft.x = kind.soft;
            let mesh = meshes.add(particle_mesh());
            let entity = commands
                .spawn((Mesh3d(mesh.clone()), MeshMaterial3d(materials.add(material)), Transform::IDENTITY, Visibility::Hidden, NotShadowCaster, NoFrustumCulling, ChildOf(if kind.overlay { holder } else { root })))
                .id();
            let mut def = test_def(kind.strip.then_some(Strip { max_points: 6, step: 0.05 }));
            def.name = kind.name.into();
            def.emitter.color = [1.0, 0.95, 0.9, 0.8];
            def.subtextures = vec![[0.0, 1.0, 0.0, 1.0], [0.5, 0.5, 0.0, 1.0]];
            if kind.overlay {
                commands.entity(entity).insert(arms.clone());
            }
            let sort_at = kind.placed.then_some(place.origin + spread_out(copy) + kind.at);
            let live = Live { def, particles: Vec::new(), geometry: ParticleGeometry::default(), mesh, entity, quads: default(), served: 0, owed: 0.0, camera_local: kind.overlay, sort_at };
            p.systems.insert(Key { source: Source::Model(format!("{} {copy}", kind.name)), instance: None }, Some(vec![live]));
        }
    }
}

/// Where copy `copy` of the systems stands beside the first.
fn spread_out(copy: usize) -> Vec3 {
    Vec3::new((copy % 5) as f32 * 9.0, (copy / 5) as f32 * 16.0, 0.0)
}

/// A number in −1..1 for particle `i`, the same in every run.
fn scatter(i: usize, salt: f32) -> f32 {
    ((i as f32 + 1.0) * 0.618_034 * salt).fract() * 2.0 - 1.0
}

/// This frame's particles and cameras, from the frame's number alone.
fn drift(shown: Res<Shown>, place: Res<Place>, mut p: ResMut<Particles>, mut cameras: Query<&mut Transform, WorldCamera>) {
    let f = shown.frame as f32;
    let eye = crate::world::game_to_bevy().transform_point(place.origin) + Vec3::new(f * 1.7 - 12.0, 24.0 + f * 0.6, 0.0);
    let turned = if AWAY.contains(&shown.frame) { std::f32::consts::PI } else { f * 0.02 - 0.1 };
    for mut at in &mut cameras {
        *at = Transform::from_translation(eye).with_rotation(Quat::from_euler(EulerRot::YXZ, turned, -0.05, f * 0.01));
    }
    for copy in 0..place.copies {
        for kind in &KINDS {
            let key = Key { source: Source::Model(format!("{} {copy}", kind.name)), instance: None };
            let Some(Some(systems)) = p.systems.get_mut(&key) else { continue };
            let middle = if kind.overlay { kind.at } else { place.origin + spread_out(copy) + kind.at };
            for live in systems {
                live.particles.clear();
                live.particles.extend((0..(kind.count)(shown.frame)).map(|i| {
                    let sway = Vec3::new((f * 0.3 + i as f32).sin(), (f * 0.2 + i as f32).cos(), f * 0.1);
                    let pos = middle + Vec3::new(scatter(i, 1.0), scatter(i, 1.7) * 0.6, scatter(i, 2.9).abs()) * kind.wide + sway;
                    let trail = if kind.strip { (0..5).map(|k| pos - Vec3::new(k as f32 * 6.0, 0.0, (k as f32 + f * 0.2).sin() * 4.0)).collect() } else { Vec::new() };
                    let mut q = test_particle(pos, trail);
                    q.radius = kind.radius * (1.0 + 0.4 * scatter(i, 4.3));
                    q.angle = i as f32 + f * 0.1;
                    q.tex = i % 2;
                    q
                }));
                if shown.backwards {
                    live.particles.reverse();
                }
            }
        }
    }
}

/// Draw every frame, from records where `records` says so, and give each one's pixels.
fn frames(app: &mut App, records: impl Fn(usize) -> bool) -> Vec<Vec<u8>> {
    (0..FRAMES)
        .map(|frame| {
            app.world_mut().resource_mut::<Shown>().frame = frame;
            app.world_mut().resource_mut::<ParticleQuads>().set_on(records(frame));
            app.update();
            let world = app.world();
            for live in world.resource::<Particles>().systems.values().flatten().flatten() {
                if *world.get::<Visibility>(live.entity).unwrap() == Visibility::Hidden {
                    continue;
                }
                let own = world.get::<Mesh3d>(live.entity).unwrap().0 == live.mesh;
                assert_eq!(own, live.def.strip.is_some() || !records(frame), "frame {frame}: {}", live.def.name);
            }
            pixels(app)
        })
        .collect()
}

fn pixels(app: &App) -> Vec<u8> {
    let target = &app.world().resource::<Target>().0;
    let render = app.sub_app(RenderApp).world();
    let image = render.resource::<RenderAssets<GpuImage>>().get(target).expect("the target is on the GPU");
    let device = render.resource::<RenderDevice>();
    let row = SIZE.x * 4;
    assert_eq!(row % 256, 0);
    let buffer = device.create_buffer(&BufferDescriptor { label: None, size: u64::from(row * SIZE.y), usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        image.texture.as_image_copy(),
        TexelCopyBufferInfo { buffer: &buffer, layout: TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
        Extent3d { width: SIZE.x, height: SIZE.y, depth_or_array_layers: 1 },
    );
    render.resource::<RenderQueue>().submit([encoder.finish()]);
    buffer.slice(..).map_async(MapMode::Read, |r| r.expect("mapped"));
    device.poll(PollType::wait_indefinitely()).expect("the GPU finishes");
    buffer.slice(..).get_mapped_range().expect("mapped").to_vec()
}

/// Per frame: the pixels that are not the same, those further off than [`CLOSE`], and the
/// furthest a channel is off.
fn off(a: &[Vec<u8>], b: &[Vec<u8>]) -> Vec<(usize, usize, u8)> {
    a.iter()
        .zip(b)
        .map(|(a, b)| {
            let furthest = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).map(|(a, b)| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0));
            furthest.fold((0, 0, 0), |(any, far, most), d| (any + usize::from(d > 0), far + usize::from(d > CLOSE), most.max(d)))
        })
        .collect()
}

#[test]
#[ignore = "needs a GPU"]
fn records_draw_the_pictures_the_meshes_did() {
    for (origin, may_be_off) in [(Vec3::ZERO, 40), (FAR, 1_200)] {
        let mut app = app(origin, 1);
        assert!(app.world().resource::<ParticleQuads>().on(), "this GPU has room for the records");
        // The pipelines are made and the first pyramid is there.
        frames(&mut app, |_| false);
        let meshes = frames(&mut app, |_| false);
        if let Some(folder) = std::env::var_os("NVF_TEST_PICTURES") {
            std::fs::write(std::path::Path::new(&folder).join(format!("meshes-{}.rgba", origin.x)), meshes.concat()).unwrap();
        }
        assert!(off(&meshes, &frames(&mut app, |_| false)).iter().all(|d| d.0 == 0), "the scene draws the same twice");
        let records = frames(&mut app, |_| true);
        if let Some(folder) = std::env::var_os("NVF_TEST_PICTURES") {
            std::fs::write(std::path::Path::new(&folder).join(format!("records-{}.rgba", origin.x)), records.concat()).unwrap();
        }
        let turned = frames(&mut app, |f| f % 2 == 1);
        app.world_mut().resource_mut::<Shown>().backwards = true;
        let backwards = frames(&mut app, |_| false);
        let (records, turned, backwards) = (off(&meshes, &records), off(&meshes, &turned), off(&meshes, &backwards));
        println!("at {origin}: records, per frame (pixels not the same, further off than {CLOSE}, furthest): {records:?}");
        println!("at {origin}: every other frame from records: {turned:?}");
        println!("at {origin}: the particles in reverse, for scale: {backwards:?}");
        for (frame, d) in records.iter().chain(&turned).enumerate() {
            assert!(d.1 <= may_be_off, "frame {}: {d:?}", frame % FRAMES);
        }
        let seen = (0..FRAMES).filter(|f| !AWAY.contains(f));
        assert!(seen.clone().all(|f| backwards[f].1 > 4 * may_be_off.max(1_000)), "a wrong order would be seen");
        // The particles are there: the scene without them is another picture.
        for live in app.world_mut().resource_mut::<Particles>().systems.values_mut().flatten().flatten() {
            live.particles.clear();
        }
        app.world_mut().resource_mut::<Place>().copies = 0;
        let bare = off(&meshes, &frames(&mut app, |_| true));
        println!("at {origin}: without particles: {bare:?}");
        assert!(seen.clone().all(|f| bare[f].1 > 10_000));
    }
}

#[test]
#[ignore = "a timing, and needs a GPU"]
fn measure_both_ways() {
    let mut app = app(Vec3::ZERO, 12);
    for on in [false, true] {
        frames(&mut app, |_| on);
    }
    for round in 0..3 {
        for on in [false, true] {
            app.world_mut().resource_mut::<ParticleQuads>().set_on(on);
            let start = std::time::Instant::now();
            for i in 0..200 {
                app.world_mut().resource_mut::<Shown>().frame = i % 4;
                app.update();
            }
            println!("round {round}: {} systems from {}: {:.3} ms a frame", 12 * KINDS.len(), if on { "records" } else { "meshes" }, start.elapsed().as_secs_f64() * 1000.0 / 200.0);
        }
    }
}
