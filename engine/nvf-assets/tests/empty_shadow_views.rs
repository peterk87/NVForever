//! Nothing recorded or submitted for nothing (vendored bevy_render `nvf_skip_empty`, bevy_pbr
//! `NvfEmptyShadowLayers`): a shadow view without casters clears its layer once and is then left
//! out. The frames must be those of drawing every view every frame, to the bit, while casters
//! come and go, two cameras and several lights take turns in the same layers and the static
//! shadow cache copies into them. Needs a GPU, so it runs on request:
//!
//! ```text
//! cargo test --release -p nvf-assets --test empty_shadow_views -- --ignored --nocapture
//! ```

use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::light::{CascadeShadowConfigBuilder, NotShadowCaster};
use bevy::pbr::HoldLightShadowMaps;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, PollType,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TextureFormat, TextureUsages,
};
use bevy::render::renderer::{nvf_skip_empty, RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use std::sync::{Mutex, MutexGuard, PoisonError};

const SIZE: UVec2 = UVec2::new(320, 180);
/// Frames with every caster drawn, for the pipelines.
const WARM_UP: usize = 8;
const FRAMES: usize = 90;
const ALL_FACES: u8 = 0b11_1111;

/// The switch and the counters are one for the process.
static SWITCH: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    SWITCH.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A box that casts, by the ground it stands on.
#[derive(Component)]
struct Caster(usize);

#[derive(Resource)]
struct Targets([Handle<Image>; 2]);

#[derive(Resource, Clone, Copy, Debug, PartialEq)]
struct Scene {
    /// The game's hold of the lamps' maps, with its static cache.
    hold: bool,
    /// The sun's cascades with an early and a late pass.
    occlusion: bool,
    shadows: bool,
}

fn app(wanted: Scene) -> App {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
            .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::log::LogPlugin>()
            .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>(),
    )
    .add_plugins(ExtractResourcePlugin::<HoldLightShadowMaps>::default())
    .insert_resource(ClearColor(Color::BLACK))
    .init_resource::<HoldLightShadowMaps>()
    .insert_resource(wanted)
    .add_systems(Startup, scene);
    app.finish();
    app.cleanup();
    app
}

/// Two grounds far apart, each with a camera, a point and a spot light; two suns over both.
fn scene(
    mut commands: Commands,
    wanted: Res<Scene>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let ground = meshes.add(Plane3d::default().mesh().size(40.0, 40.0));
    let caster = meshes.add(Cuboid::new(0.8, 1.4, 0.8));
    let grey = materials.add(StandardMaterial::from(Color::srgb(0.6, 0.6, 0.6)));
    let targets = [0, 1].map(|_| {
        let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
        target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        images.add(target)
    });
    for (place, target) in targets.iter().enumerate() {
        let at = Vec3::X * 500.0 * place as f32;
        // The ground takes shadows and casts none, so that a view can be without casters.
        commands.spawn((
            Mesh3d(ground.clone()),
            MeshMaterial3d(grey.clone()),
            Transform::from_translation(at),
            NotShadowCaster,
        ));
        for i in 0..4 {
            let to = at + Vec3::new(i as f32 * 2.0 - 3.0, 0.7, (i % 2) as f32 * 2.0 - 1.0);
            commands.spawn((
                Caster(place),
                Mesh3d(caster.clone()),
                MeshMaterial3d(grey.clone()),
                Transform::from_translation(to),
            ));
        }
        commands.spawn((
            PointLight { intensity: 400_000.0, range: 25.0, shadow_maps_enabled: wanted.shadows, ..default() },
            Transform::from_translation(at + Vec3::new(1.0, 3.5, 0.5)),
        ));
        commands.spawn((
            SpotLight { intensity: 900_000.0, range: 30.0, outer_angle: 0.9, shadow_maps_enabled: wanted.shadows, ..default() },
            Transform::from_translation(at + Vec3::new(-5.0, 6.0, 4.0)).looking_at(at, Vec3::Y),
        ));
        let mut eye = commands.spawn((
            Camera3d::default(),
            Camera { order: place as isize, ..default() },
            RenderTarget::Image(target.clone().into()),
            Msaa::Off,
            DepthPrepass,
            Transform::from_translation(at + Vec3::new(0.0, 7.0, 10.0)).looking_at(at, Vec3::Y),
        ));
        if wanted.occlusion {
            eye.insert(OcclusionCulling);
        }
    }
    commands.insert_resource(Targets(targets));
    for (turn, illuminance) in [(0.6, 2500.0), (-1.1, 1500.0)] {
        let mut sun = commands.spawn((
            DirectionalLight { illuminance, shadow_maps_enabled: wanted.shadows, ..default() },
            CascadeShadowConfigBuilder { num_cascades: 2, maximum_distance: 40.0, ..default() }.build(),
            Transform::from_rotation(Quat::from_euler(EulerRot::YXZ, turn, -0.8, 0.0)),
        ));
        if wanted.occlusion {
            sun.insert(OcclusionCulling);
        }
    }
}

/// One of `n` for this frame and purpose, the same in every run.
fn pick(frame: usize, purpose: u64, n: u64) -> u64 {
    let mut x = (frame as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ purpose.wrapping_mul(0xD1B5_4A32_D192_ED03);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x ^ (x >> 31)) % n
}

/// Whether the casters of a ground are there. It changes every few frames, and in the middle
/// both grounds stay empty for a while.
fn casts(i: usize, place: usize) -> bool {
    if i < WARM_UP {
        return true;
    }
    let frame = i - WARM_UP;
    !(50..60).contains(&frame) && pick(frame / 3, place as u64, 2) == 0
}

fn step(app: &mut App, i: usize) {
    let wanted = *app.world().resource::<Scene>();
    let world = app.world_mut();
    for (caster, mut seen) in world.query::<(&Caster, &mut Visibility)>().iter_mut(world) {
        *seen = if casts(i, caster.0) { Visibility::Inherited } else { Visibility::Hidden };
    }
    if i >= WARM_UP && wanted.shadows {
        // Lights come and go, so layers change hands between them.
        let second_sun = pick(i / 7, 10, 3) != 0;
        for (n, mut sun) in world.query::<&mut DirectionalLight>().iter_mut(world).enumerate() {
            sun.shadow_maps_enabled = n == 0 || second_sun;
        }
        let first_spot = pick(i / 5, 11, 3) != 0;
        for (n, mut spot) in world.query::<&mut SpotLight>().iter_mut(world).enumerate() {
            spot.shadow_maps_enabled = n == 1 || first_spot;
        }
    }
    if wanted.hold && i > 0 {
        let points: Vec<Entity> = world.query_filtered::<Entity, With<PointLight>>().iter(world).collect();
        let spots: Vec<Entity> = world.query_filtered::<Entity, With<SpotLight>>().iter(world).collect();
        let mut hold = world.resource_mut::<HoldLightShadowMaps>();
        let hold = &mut *hold;
        hold.active = true;
        hold.static_cache = true;
        hold.point_capacity = 3;
        hold.spot_capacity = 3;
        for map in [&mut hold.held, &mut hold.to_static, &mut hold.on_static, &mut hold.static_quiet] {
            map.clear();
        }
        for (n, point) in points.into_iter().enumerate() {
            // The two lights change places now and then.
            let swapped = pick(i / 11, 12, 2) as usize;
            hold.slots.insert(point, ((n + swapped) % 2) as u32);
            match pick(i, 20 + n as u64, 7) {
                0 => _ = hold.to_static.insert(point, ALL_FACES),
                1 | 2 => _ = hold.on_static.insert(point, ALL_FACES),
                3 => _ = hold.held.insert(point, ALL_FACES),
                4 => {
                    hold.to_static.insert(point, 0b00_1100);
                    hold.on_static.insert(point, 0b11_0000);
                    hold.static_quiet.insert(point, 0b00_0100);
                }
                _ => {}
            }
        }
        for (n, spot) in spots.into_iter().enumerate() {
            hold.spot_slots.insert(spot, n as u32);
        }
    }
    app.update();
}

fn pixels(app: &App, which: usize) -> Vec<u8> {
    let target = &app.world().resource::<Targets>().0[which];
    let render = app.sub_app(RenderApp).world();
    let image = render.resource::<RenderAssets<GpuImage>>().get(target).expect("the target is on the GPU");
    let device = render.resource::<RenderDevice>();
    let row = SIZE.x * 4;
    assert_eq!(row % 256, 0);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(row * SIZE.y),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        image.texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
        },
        Extent3d { width: SIZE.x, height: SIZE.y, depth_or_array_layers: 1 },
    );
    render.resource::<RenderQueue>().submit([encoder.finish()]);
    buffer.slice(..).map_async(MapMode::Read, |r| r.expect("mapped"));
    device.poll(PollType::wait_indefinitely()).expect("the GPU finishes");
    buffer.slice(..).get_mapped_range().expect("mapped").to_vec()
}

fn frames(wanted: Scene, skip: bool) -> Vec<Vec<u8>> {
    nvf_skip_empty::set(skip, true);
    let mut app = app(wanted);
    let mut out = Vec::new();
    for i in 0..WARM_UP + FRAMES {
        step(&mut app, i);
        if i >= WARM_UP {
            out.push(pixels(&app, 0));
            out.push(pixels(&app, 1));
        }
    }
    out
}

/// The pictures that differ, with how many pixels: frame, camera, pixels.
fn differing(a: &[Vec<u8>], b: &[Vec<u8>]) -> Vec<(usize, usize, usize)> {
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(i, (a, b))| {
            (i / 2, i % 2, a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a != b).count())
        })
        .filter(|(_, _, n)| *n > 0)
        .collect()
}

#[derive(Debug, PartialEq)]
struct Counts {
    submits: u64,
    submits_saved: u64,
    drawn: u64,
    cleared: u64,
    saved: u64,
    encoders_saved: u64,
}

fn counts() -> Counts {
    Counts {
        submits: nvf_skip_empty::SUBMITS.take(),
        submits_saved: nvf_skip_empty::SUBMITS_SAVED.take(),
        drawn: nvf_skip_empty::SHADOWS_DRAWN.take(),
        cleared: nvf_skip_empty::SHADOWS_CLEARED.take(),
        saved: nvf_skip_empty::SHADOWS_SAVED.take(),
        encoders_saved: nvf_skip_empty::SHADOW_ENCODERS_SAVED.take(),
    }
}

#[test]
#[ignore = "needs a GPU"]
fn leaving_out_empty_shadow_views_draws_the_same_frames() {
    let _alone = alone();
    let plain = Scene { hold: false, occlusion: false, shadows: true };
    let without = frames(Scene { shadows: false, ..plain }, true);
    for wanted in [plain, Scene { hold: true, ..plain }, Scene { occlusion: true, ..plain }, Scene { hold: true, occlusion: true, ..plain }] {
        let every = frames(wanted, false);
        let again = frames(wanted, false);
        let differ = differing(&every, &again);
        assert!(differ.is_empty(), "{wanted:?}: the scene draws the same twice: {differ:?}");
        let shadowed = differing(&without, &every).len();
        assert!(shadowed > FRAMES / 2, "{wanted:?}: shadows are in the picture ({shadowed})");
        counts();
        let left_out = frames(wanted, true);
        let counts = counts();
        println!("{wanted:?}: {counts:?}");
        let differ = differing(&every, &left_out);
        assert!(differ.is_empty(), "{wanted:?}: {differ:?}");
        assert!(counts.saved > 0 && counts.cleared > 0 && counts.drawn > 0, "{wanted:?}: {counts:?}");
    }
    nvf_skip_empty::set(true, false);
}

#[test]
#[ignore = "needs a GPU"]
fn an_empty_view_is_cleared_once() {
    let _alone = alone();
    let wanted = Scene { hold: false, occlusion: false, shadows: true };
    nvf_skip_empty::set(true, true);
    let mut app = app(wanted);
    for i in 0..WARM_UP {
        step(&mut app, i);
    }
    let hide = |app: &mut App, hidden: bool| {
        let world = app.world_mut();
        for mut seen in world.query_filtered::<&mut Visibility, With<Caster>>().iter_mut(world) {
            *seen = if hidden { Visibility::Hidden } else { Visibility::Inherited };
        }
        counts();
        app.update();
        counts()
    };
    // Two suns of two cascades for each of the two cameras, twelve cube faces, two spots.
    let views = 2 * 2 * 2 + 12 + 2;
    let first = hide(&mut app, true);
    assert_eq!(first.drawn, 0, "nothing casts: {first:?}");
    // Each layer that had casters is cleared once. The cameras' cascades take turns in the same
    // four layers, so the second finds them clear, and a lamp's faces without casters (the one
    // that looks up) were cleared before.
    assert_eq!(first.cleared + first.saved, views, "{first:?}");
    assert!(first.cleared >= 4 + 2 && first.saved >= 4 + 2, "{first:?}");
    for _ in 0..3 {
        let next = hide(&mut app, true);
        assert_eq!((next.drawn, next.cleared, next.saved), (0, 0, views), "{next:?}");
        // The early and the late pass of two cameras.
        assert_eq!(next.encoders_saved, 4, "{next:?}");
        assert_eq!((next.submits, next.submits_saved), (0, 1), "{next:?}");
    }
    let back = hide(&mut app, false);
    assert!(back.drawn > 0, "casters are drawn again: {back:?}");

    // Without the switch: every view, every frame.
    nvf_skip_empty::set(false, true);
    hide(&mut app, true);
    let every = hide(&mut app, true);
    assert_eq!((every.saved, every.encoders_saved, every.submits, every.submits_saved), (0, 0, 1, 0), "{every:?}");
    nvf_skip_empty::set(true, false);
}

#[derive(Resource, Default)]
struct Arrived {
    readbacks: Vec<Vec<u8>>,
    screenshots: Vec<Vec<u8>>,
}

/// The second submission is still made when a readback or a screenshot needs it.
#[test]
#[ignore = "needs a GPU"]
fn readbacks_and_screenshots_still_arrive() {
    let _alone = alone();
    nvf_skip_empty::set(true, true);
    let mut app = app(Scene { hold: false, occlusion: false, shadows: true });
    app.init_resource::<Arrived>();
    for i in 0..WARM_UP {
        step(&mut app, i);
    }
    // The casters stay from here on, so every later frame is this one.
    let picture = pixels(&app, 0);
    let target = app.world().resource::<Targets>().0[0].clone();
    counts();
    app.update();
    let quiet = counts();
    assert_eq!((quiet.submits, quiet.submits_saved), (0, 1), "{quiet:?}");

    let readback = app
        .world_mut()
        .spawn(Readback::texture(target.clone()))
        .observe(|done: On<ReadbackComplete>, mut arrived: ResMut<Arrived>| {
            arrived.readbacks.push(done.data.clone());
        })
        .id();
    app.world_mut().spawn(Screenshot::image(target)).observe(
        |done: On<ScreenshotCaptured>, mut arrived: ResMut<Arrived>| {
            arrived.screenshots.push(done.image.data.clone().expect("the picture"));
        },
    );
    for _ in 0..10 {
        app.update();
        app.sub_app(RenderApp)
            .world()
            .resource::<RenderDevice>()
            .poll(PollType::wait_indefinitely())
            .expect("the GPU finishes");
    }
    assert!(counts().submits > 0);
    app.world_mut().despawn(readback);
    app.update();
    app.update();
    counts();
    app.update();
    assert_eq!(counts().submits, 0, "nothing asks for one any more");

    let arrived = app.world().resource::<Arrived>();
    assert!(arrived.readbacks.len() > 1, "{} readbacks", arrived.readbacks.len());
    assert!(arrived.readbacks.iter().all(|data| *data == picture), "the readback is the frame");
    assert_eq!(arrived.screenshots.len(), 1);
    assert_eq!(arrived.screenshots[0].len(), picture.len());
    nvf_skip_empty::set(true, false);
}
