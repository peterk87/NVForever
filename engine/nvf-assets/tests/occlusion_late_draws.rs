//! With occlusion culling, the shapes that come into view are drawn by the main pass alone
//! (vendored bevy_core_pipeline `nvf_late_draws`): the frames must be those of Bevy's own late
//! prepass, and those without any culling, to the bit. Needs a GPU, so it runs on request
//! (`NVF_OCCLUSION_FINE=0` for Bevy's own hidden test, `NVF_OCCLUSION_STATS=1` for counts):
//!
//! ```text
//! cargo test --release -p nvf-assets --test occlusion_late_draws -- --ignored --nocapture
//! ```

use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::nvf_late_draws::nvf_set_main_pass_draws_late;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::pbr::MeshPipelineKey;
use bevy::prelude::*;
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, CompareFunction, DepthStencilState,
    Extent3d, FragmentState, MapMode, MultisampleState, PollType, RenderPipelineDescriptor,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TextureDimension, TextureFormat, TextureUsages,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use nvf_assets::{depth_equal, nif_material, NifMaterial, NifMaterialPlugin};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

const SIZE: UVec2 = UVec2::new(640, 360);
/// Frames before anything is compared, for the pipelines and the first pyramid.
const WARM_UP: usize = 12;
const FRAMES: usize = 72;
/// The wall is gone from this frame on: all it hid comes into view at once.
const WALL_GONE: usize = 30;
/// The camera is elsewhere from this frame on.
const CUT: usize = 50;

#[derive(Component)]
struct Wall;

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource)]
struct Scene {
    shapes: i32,
    culled: bool,
}

fn app(shapes: i32, culled: bool) -> App {
    let mut app = App::new();
    let mut plugins = DefaultPlugins
        .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
        .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
        .disable::<bevy::winit::WinitPlugin>()
        .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>();
    if std::env::var_os("NVF_OCCLUSION_STATS").is_none() {
        plugins = plugins.disable::<bevy::log::LogPlugin>();
    }
    app.add_plugins((plugins, NifMaterialPlugin))
        .insert_resource(ClearColor(Color::srgb(0.3, 0.4, 0.6)))
        .insert_resource(Scene { shapes, culled })
        .add_systems(Startup, scene);
    app.finish();
    app.cleanup();
    app
}

/// A field of boxes behind a wall: whole ones, cut-outs with holes, and plain Bevy ones.
fn scene(
    mut commands: Commands,
    wanted: Res<Scene>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut nif: ResMut<Assets<NifMaterial>>,
    mut plain: ResMut<Assets<StandardMaterial>>,
) {
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = images.add(target);
    commands.insert_resource(Target(target.clone()));
    let holes: Vec<u8> = (0..16 * 16)
        .flat_map(|i| [200, 180, 90, if (i % 16 / 4 + i / 16 / 4) % 2 == 0 { 255 } else { 0 }])
        .collect();
    let holes = images.add(Image::new(
        Extent3d { width: 16, height: 16, depth_or_array_layers: 1 },
        TextureDimension::D2,
        holes,
        TextureFormat::Rgba8UnormSrgb,
        default(),
    ));
    let boxes = meshes.add(Cuboid::new(1.2, 1.6, 1.2));
    let n = wanted.shapes;
    for i in 0..n * n {
        let (x, z) = ((i % n - n / 2) as f32, (i / n) as f32);
        let base = StandardMaterial {
            base_color: Color::hsl((i * 37 % 360) as f32, 0.6, 0.5),
            ..default()
        };
        let at = Transform::from_xyz(x * 1.9, 0.8, -12.0 - z * 1.9).with_rotation(Quat::from_rotation_y(i as f32));
        match i % 3 {
            0 => commands.spawn((Mesh3d(boxes.clone()), MeshMaterial3d(nif.add(nif_material(base))), at)),
            1 => commands.spawn((
                Mesh3d(boxes.clone()),
                MeshMaterial3d(nif.add(nif_material(StandardMaterial {
                    base_color_texture: Some(holes.clone()),
                    alpha_mode: AlphaMode::Mask(0.5),
                    ..base
                }))),
                at,
            )),
            _ => commands.spawn((Mesh3d(boxes.clone()), MeshMaterial3d(plain.add(base)), at)),
        };
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(200.0, 200.0))),
        MeshMaterial3d(nif.add(nif_material(StandardMaterial::from(Color::srgb(0.4, 0.35, 0.3))))),
    ));
    commands.spawn((
        Wall,
        Mesh3d(meshes.add(Cuboid::new(14.0, 9.0, 0.5))),
        MeshMaterial3d(nif.add(nif_material(StandardMaterial::from(Color::srgb(0.7, 0.7, 0.7))))),
        Transform::from_xyz(0.0, 4.5, -4.0),
    ));
    commands.spawn((DirectionalLight::default(), Transform::from_xyz(4.0, 9.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y)));
    let mut eye = commands.spawn((
        Camera3d::default(),
        RenderTarget::Image(target.into()),
        Msaa::Off,
        DepthPrepass,
        camera(0),
    ));
    if wanted.culled {
        eye.insert(OcclusionCulling);
    }
}

/// Along the wall and round its end, then somewhere else at once.
fn camera(frame: usize) -> Transform {
    if frame >= CUT {
        let along = (frame - CUT) as f32 * 0.2;
        return Transform::from_xyz(-900.0 + 880.0, 2.0, -30.0 + along).looking_at(Vec3::new(0.0, 1.0, -30.0), Vec3::Y);
    }
    let x = frame as f32 * 0.35;
    Transform::from_xyz(x, 1.8, 4.0).looking_at(Vec3::new(x * 0.4, 1.0, -12.0), Vec3::Y)
}

/// Draws the scene's frames and gives each one's pixels; `set` is called before each.
fn frames(culled: bool, mut set: impl FnMut(usize)) -> Vec<Vec<u8>> {
    let mut app = app(20, culled);
    let mut out = Vec::new();
    for i in 0..WARM_UP + FRAMES {
        let frame = i.saturating_sub(WARM_UP);
        set(i);
        step(&mut app, frame);
        if i >= WARM_UP {
            out.push(pixels(&app));
        }
    }
    out
}

fn step(app: &mut App, frame: usize) {
    let world = app.world_mut();
    for mut at in world.query_filtered::<&mut Transform, With<Camera3d>>().iter_mut(world) {
        *at = camera(frame);
    }
    if frame >= WALL_GONE {
        for mut seen in world.query_filtered::<&mut Visibility, With<Wall>>().iter_mut(world) {
            *seen = Visibility::Hidden;
        }
    }
    app.update();
}

fn pixels(app: &App) -> Vec<u8> {
    let target = &app.world().resource::<Target>().0;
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

/// The frames that differ, with how many pixels.
fn differing(a: &[Vec<u8>], b: &[Vec<u8>]) -> Vec<(usize, usize)> {
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(i, (a, b))| (i, a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a != b).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// The switch is one for the process.
static SWITCH: Mutex<()> = Mutex::new(());

/// The depth test of an opaque shape's main pass.
fn main_pass_depth(samples: u32, key: MeshPipelineKey) -> (Option<bool>, Option<CompareFunction>) {
    let mut pipeline = RenderPipelineDescriptor {
        fragment: Some(FragmentState::default()),
        depth_stencil: Some(DepthStencilState {
            format: TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: default(),
            bias: default(),
        }),
        multisample: MultisampleState { count: samples, ..default() },
        ..default()
    };
    depth_equal(&mut pipeline, key);
    let depth = pipeline.depth_stencil.unwrap();
    (depth.depth_write_enabled, depth.depth_compare)
}

/// The shapes that came into view are in no prepass, so the main pass that draws them must
/// be able to pass its depth test and to write their depth; where the late prepass stays, the
/// test for the prepass's very depth stays with it.
#[test]
fn only_a_main_pass_without_a_late_prepass_keeps_its_own_depth_test() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let equal = (Some(false), Some(CompareFunction::Equal));
    let own = (Some(true), Some(CompareFunction::GreaterEqual));
    let depth = MeshPipelineKey::DEPTH_PREPASS;
    nvf_set_main_pass_draws_late(true);
    assert_eq!(main_pass_depth(1, depth), own);
    assert_eq!(main_pass_depth(4, depth), equal, "multisampled");
    for more in [MeshPipelineKey::NORMAL_PREPASS, MeshPipelineKey::MOTION_VECTOR_PREPASS, MeshPipelineKey::DEFERRED_PREPASS] {
        assert_eq!(main_pass_depth(1, depth | more), equal, "{more:?}");
    }
    nvf_set_main_pass_draws_late(false);
    assert_eq!(main_pass_depth(1, depth), equal);
}

#[test]
#[ignore = "needs a GPU"]
fn the_main_pass_draws_what_comes_into_view_as_the_late_prepass_did() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let late_prepass = frames(true, |_| nvf_set_main_pass_draws_late(false));
    let colours: std::collections::HashSet<&[u8]> = late_prepass.iter().flat_map(|f| f.as_chunks::<4>().0.iter().map(|c| &c[..])).collect();
    assert!(colours.len() > 100, "the scene is drawn: {} colours", colours.len());
    let again = frames(true, |_| nvf_set_main_pass_draws_late(false));
    assert_eq!(differing(&late_prepass, &again), [], "the scene draws the same twice");

    // The pipelines made for the late prepass, then no late prepass: what came into view is
    // missing for its first frame. So the frames compared below have such shapes.
    let missing = frames(true, |i| nvf_set_main_pass_draws_late(i >= WARM_UP));
    let missing = differing(&late_prepass, &missing);
    println!("frames with shapes that came into view: {missing:?}");
    assert!(missing.iter().any(|(frame, _)| *frame == WALL_GONE));

    let main_pass = frames(true, |_| nvf_set_main_pass_draws_late(true));
    assert_eq!(differing(&late_prepass, &main_pass), []);
    let everything = frames(false, |_| nvf_set_main_pass_draws_late(false));
    assert_eq!(differing(&everything, &main_pass), [], "nothing in view is taken for hidden");
}

#[test]
#[ignore = "a timing, and needs a GPU"]
fn measure_the_late_prepass() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    for round in 0..3 {
        for on in [false, true] {
            nvf_set_main_pass_draws_late(on);
            let mut app = app(60, true);
            for _ in 0..40 {
                step(&mut app, 10);
            }
            let start = Instant::now();
            for i in 0..400 {
                step(&mut app, 10 + i % 12);
            }
            println!("round {round}, late shapes in the main pass {on}: {:.3} ms a frame", start.elapsed().as_secs_f64() * 1000.0 / 400.0);
        }
    }
}
