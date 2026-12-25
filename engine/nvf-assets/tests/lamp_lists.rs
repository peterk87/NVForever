//! The lights of each cluster held as bits (vendored bevy_light `nvf_bits`) must give the
//! picture Bevy's lists give, to the bit: a room lit by many lamps, with a rectangle light,
//! decals, a reflection probe, an irradiance volume and lit fog, whose lamps move, flicker,
//! come and go. And a lamp marked as reaching nothing in view must not change it. Needs a GPU,
//! so it runs on request:
//!
//! ```text
//! cargo test --release -p nvf-assets --test lamp_lists -- --ignored --nocapture --test-threads=1
//! ```

use bevy::camera::RenderTarget;
use bevy::light::cluster::nvf_bits::{nvf_set_cluster_bits, NvfLampUnseen};
use bevy::light::cluster::ClusteredDecal;
use bevy::light::{EnvironmentMapLight, FogVolume, IrradianceVolume, LightProbe, RectLight, VolumetricFog, VolumetricLight};
use bevy::pbr::nvf_cluster_writes;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, PollType, TexelCopyBufferInfo,
    TexelCopyBufferLayout, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor, TextureViewDimension,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use nvf_assets::{nif_material, NifMaterial, NifMaterialPlugin};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

const SIZE: UVec2 = UVec2::new(640, 360);
/// Frames before anything is compared, for the pipelines and the images.
const WARM_UP: usize = 12;
const FRAMES: usize = 48;
/// The camera and the lamps rest in the frames from here to `MOVES_ON`, that one too.
const RESTS: usize = 20;
const MOVES_ON: usize = 28;

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Component)]
struct Lamp(usize);

/// A lamp far to the side, which reaches nothing on the screen but lies in the camera's view.
#[derive(Component)]
struct Out;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((
        DefaultPlugins
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
            .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
            .disable::<bevy::log::LogPlugin>()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>(),
        NifMaterialPlugin,
    ))
    .insert_resource(ClearColor(Color::BLACK))
    .add_systems(Startup, scene);
    app.finish();
    app.cleanup();
    // As the game does (nvforever main.rs).
    app.world_mut().resource_mut::<bevy::light::cluster::GlobalClusterSettings>().gpu_clustering = None;
    app
}

/// A cube map of one colour a face.
fn cube(images: &mut Assets<Image>, strength: u8) -> Handle<Image> {
    let faces = (0..6u8).flat_map(|f| [strength / (f + 1), strength / 2, strength / (6 - f), 255]).collect();
    let mut image = Image::new(Extent3d { width: 1, height: 1, depth_or_array_layers: 6 }, TextureDimension::D2, faces, TextureFormat::Rgba8Unorm, default());
    image.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    images.add(image)
}

fn scene(mut commands: Commands, mut images: ResMut<Assets<Image>>, mut meshes: ResMut<Assets<Mesh>>, mut nif: ResMut<Assets<NifMaterial>>, mut plain: ResMut<Assets<StandardMaterial>>) {
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = images.add(target);
    commands.insert_resource(Target(target.clone()));
    // A hall 40 by 120 with pillars.
    let mut wall = |commands: &mut Commands, size: Vec3, at: Vec3, i: usize| {
        let base = StandardMaterial { base_color: Color::hsl((i * 47 % 360) as f32, 0.2, 0.6), perceptual_roughness: 0.4, ..default() };
        let shape = Mesh3d(meshes.add(Cuboid::from_size(size)));
        if i % 2 == 0 {
            commands.spawn((shape, MeshMaterial3d(nif.add(nif_material(base))), Transform::from_translation(at)));
        } else {
            commands.spawn((shape, MeshMaterial3d(plain.add(base)), Transform::from_translation(at)));
        }
    };
    wall(&mut commands, Vec3::new(40.0, 1.0, 120.0), Vec3::new(0.0, -0.5, -55.0), 0);
    wall(&mut commands, Vec3::new(40.0, 1.0, 120.0), Vec3::new(0.0, 10.5, -55.0), 1);
    wall(&mut commands, Vec3::new(1.0, 10.0, 120.0), Vec3::new(-20.0, 5.0, -55.0), 2);
    wall(&mut commands, Vec3::new(1.0, 10.0, 120.0), Vec3::new(20.0, 5.0, -55.0), 3);
    wall(&mut commands, Vec3::new(40.0, 10.0, 1.0), Vec3::new(0.0, 5.0, -115.0), 4);
    for i in 0..24 {
        let at = Vec3::new(if i % 2 == 0 { -9.0 } else { 9.0 }, 5.0, -4.0 - (i / 2) as f32 * 9.0);
        wall(&mut commands, Vec3::new(1.5, 10.0, 1.5), at, 5 + i);
    }
    for i in 0..110 {
        let color = Color::hsl((i * 31 % 360) as f32, 0.8, 0.6);
        let (range, shadow_maps_enabled) = (3.0 + (i * 7 % 13) as f32, i % 27 == 0);
        let mut lamp = if i % 4 == 3 {
            commands.spawn(SpotLight { color, intensity: 90_000.0, range: range * 2.0, outer_angle: 0.3 + (i % 5) as f32 * 0.2, shadow_maps_enabled, ..default() })
        } else {
            commands.spawn(PointLight { color, intensity: 30_000.0, range, shadow_maps_enabled, ..default() })
        };
        lamp.insert((Lamp(i), lamp_at(i, 0)));
        if i % 27 == 1 {
            lamp.insert(VolumetricLight);
        }
    }
    commands.spawn((Out, PointLight { intensity: 900_000.0, range: 9.0, ..default() }, Transform::from_xyz(-31.0, 5.0, -60.0)));
    commands.spawn((RectLight { color: Color::srgb(1.0, 0.9, 0.7), intensity: 50_000.0, range: 15.0, width: 4.0, height: 2.0, ..default() }, Transform::from_xyz(0.0, 9.0, -20.0).looking_at(Vec3::new(0.0, 0.0, -20.0), Vec3::X)));
    let spots: Vec<u8> = (0..16 * 16).flat_map(|i| [250, (i * 5 % 256) as u8, 30, if (i / 3) % 2 == 0 { 255 } else { 90 }]).collect();
    let spots = images.add(Image::new(Extent3d { width: 16, height: 16, depth_or_array_layers: 1 }, TextureDimension::D2, spots, TextureFormat::Rgba8UnormSrgb, default()));
    for i in 0..5 {
        commands.spawn((
            ClusteredDecal { base_color_texture: Some(spots.clone()), ..default() },
            Transform::from_xyz(i as f32 * 4.0 - 8.0, 0.0, -9.0 - i as f32 * 8.0).with_scale(Vec3::splat(5.0)).looking_to(Vec3::NEG_Y, Vec3::Z),
        ));
    }
    let (diffuse_map, specular_map) = (cube(&mut images, 90), cube(&mut images, 200));
    for z in [-15.0, -50.0] {
        commands.spawn((LightProbe::default(), EnvironmentMapLight { diffuse_map: diffuse_map.clone(), specular_map: specular_map.clone(), intensity: 300.0, ..default() }, Transform::from_xyz(0.0, 5.0, z).with_scale(Vec3::new(30.0, 12.0, 20.0))));
    }
    // One cell of ambient cubes: 1 by 2 by 3 texels.
    let voxels = (0..6u8).flat_map(|i| [40 * i, 120, 200 - 30 * i, 255]).collect();
    let voxels = images.add(Image::new(Extent3d { width: 1, height: 2, depth_or_array_layers: 3 }, TextureDimension::D3, voxels, TextureFormat::Rgba8Unorm, default()));
    commands.spawn((LightProbe::default(), IrradianceVolume { voxels, intensity: 200.0, ..default() }, Transform::from_xyz(0.0, 5.0, -80.0).with_scale(Vec3::new(38.0, 12.0, 30.0))));
    commands.spawn((FogVolume { density_factor: 0.02, ..default() }, Transform::from_xyz(0.0, 5.0, -55.0).with_scale(Vec3::new(40.0, 10.0, 120.0))));
    commands.spawn((Camera3d::default(), RenderTarget::Image(target.into()), Msaa::Off, VolumetricFog { ambient_intensity: 0.0, step_count: 32, ..default() }, camera(0)));
}

fn lamp_at(i: usize, frame: usize) -> Transform {
    let swing = if i % 9 == 0 { frame as f32 * 0.2 } else { 0.0 };
    Transform::from_xyz((i * 17 % 37) as f32 - 18.0 + swing.sin(), 1.0 + (i * 5 % 9) as f32, -(i as f32) - swing.cos())
        .with_rotation(Quat::from_euler(EulerRot::YXZ, i as f32, -0.9, 0.0))
}

fn camera(frame: usize) -> Transform {
    let at = |f: f32| Transform::from_xyz((f * 0.1).sin() * 6.0, 4.0, 2.0 - f * 0.7).looking_to(Vec3::new((f * 0.13).sin() * 0.7, -0.1, -1.0), Vec3::Y);
    at(resting(frame) as f32)
}

/// The frame as the things that rest see it.
fn resting(frame: usize) -> usize {
    if frame < RESTS { frame } else { RESTS + frame.saturating_sub(MOVES_ON) }
}

fn step(app: &mut App, frame: usize) {
    let world = app.world_mut();
    for mut at in world.query_filtered::<&mut Transform, With<Camera3d>>().iter_mut(world) {
        at.set_if_neq(camera(frame));
    }
    for (lamp, mut at, mut seen, light) in world.query::<(&Lamp, &mut Transform, &mut Visibility, Option<&mut PointLight>)>().iter_mut(world) {
        at.set_if_neq(lamp_at(lamp.0, resting(frame)));
        // Some flicker in every frame, some go out and come back.
        if let (Some(mut light), 0) = (light, lamp.0 % 5) {
            light.intensity = 20_000.0 + (frame * 37 % 11) as f32 * 2_000.0;
        }
        let on = lamp.0 % 11 != 0 || resting(frame) / 6 % 2 == 0;
        seen.set_if_neq(if on { Visibility::Inherited } else { Visibility::Hidden });
    }
    app.update();
}

/// Each frame's pixels, and how often the view's lists were written from bits: while
/// everything rests, and in the first frame in which it moves again.
fn frames(bits: bool, unseen: fn(&mut World)) -> (Vec<Vec<u8>>, [u32; 2]) {
    nvf_set_cluster_bits(bits);
    let mut app = app();
    let (mut out, mut marks) = (Vec::new(), [0; 3]);
    for i in 0..WARM_UP + FRAMES {
        let frame = i.saturating_sub(WARM_UP);
        if i == 2 {
            unseen(app.world_mut());
        }
        step(&mut app, frame);
        if i >= WARM_UP {
            out.push(pixels(&app));
        }
        // The far plane follows the lamps of the frame before.
        for (mark, at) in marks.iter_mut().zip([RESTS + 2, MOVES_ON, MOVES_ON + 1]) {
            if frame == at {
                *mark = nvf_cluster_writes();
            }
        }
    }
    (out, [marks[1] - marks[0], marks[2] - marks[1]])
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

/// The frames that differ, with how many pixels.
fn differing(a: &[Vec<u8>], b: &[Vec<u8>]) -> Vec<(usize, usize)> {
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(i, (a, b))| (i, a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a != b).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// Mark a lamp that stays where it is as reaching nothing in view.
fn mark(world: &mut World, lamp: Entity) {
    let at = world.get::<Transform>(lamp).unwrap().translation;
    let range = world.get::<PointLight>(lamp).unwrap().range;
    world.entity_mut(lamp).insert(NvfLampUnseen(Some((at, range))));
}

/// What [`differing`] finds between the same pictures.
const SAME: [(usize, usize); 0] = [];

/// The switch is one for the process.
static SWITCH: Mutex<()> = Mutex::new(());

#[test]
#[ignore = "needs a GPU"]
fn lamps_held_as_bits_light_the_room_as_the_lists_did() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let nothing: fn(&mut World) = |_| {};
    let (lists, _) = frames(false, nothing);
    // `NVF_TEST_PICTURE=<path>`: the first frame as raw RGBA, to look at.
    if let Some(path) = std::env::var_os("NVF_TEST_PICTURE") {
        std::fs::write(path, &lists[0]).unwrap();
    }
    let colours: std::collections::HashSet<&[u8]> = lists.iter().flat_map(|f| f.as_chunks::<4>().0.iter().map(|c| &c[..])).collect();
    assert!(colours.len() > 5000, "the room is lit: {} colours", colours.len());
    assert_eq!(differing(&lists, &frames(false, nothing).0), SAME, "the scene draws the same twice");
    let (bits, writes) = frames(true, nothing);
    assert_eq!(differing(&lists, &bits), SAME);
    assert_eq!(writes, [0, 1], "nothing is written while nothing moves, and once when it does again");

    // A lamp that reaches nothing on the screen can go; one that lights a wall cannot.
    let (without, _) = frames(true, |world| {
        let out = world.query_filtered::<Entity, With<Out>>().single(world).unwrap();
        mark(world, out);
    });
    assert_eq!(differing(&lists, &without), SAME);
    let (dark, _) = frames(true, |world| {
        let lamps: Vec<Entity> = world.query_filtered::<(Entity, &Lamp), With<PointLight>>().iter(world).filter(|(_, l)| l.0 % 10 == 1).map(|(e, _)| e).collect();
        lamps.into_iter().for_each(|e| mark(world, e));
    });
    assert!(differing(&lists, &dark).len() > FRAMES / 2, "a mark on a lamp in view shows");
}

#[test]
#[ignore = "a timing, and needs a GPU"]
fn measure_lamps_as_bits() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    for round in 0..3 {
        for on in [false, true] {
            nvf_set_cluster_bits(on);
            let mut app = app();
            (0..30).for_each(|_| step(&mut app, 0));
            let start = Instant::now();
            (0..400).for_each(|i| step(&mut app, i % 20));
            println!("round {round}, bits {on}: {:.3} ms a frame", start.elapsed().as_secs_f64() * 1000.0 / 400.0);
        }
    }
}
