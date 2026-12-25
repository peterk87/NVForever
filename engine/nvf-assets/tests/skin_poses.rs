//! Skinned meshes are drawn the same with their joint matrices relative to the mesh
//! (`NVF_ROOT_POSES`, vendored bevy_pbr `render/skin.rs` and `skinning.wesl`: the vertex
//! shader multiplies by the mesh's place) as with Bevy's world-space matrices: in the main
//! pass, the depth prepass, the shadow pass and, through motion blur, the motion vectors.
//! Needs a GPU, so it runs on request:
//!
//! ```text
//! cargo test --release -p nvf-assets --test skin_poses -- --ignored --nocapture
//! ```

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::{DepthPrepass, MotionVectorPrepass};
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::pbr::nvf_set_root_poses;
use bevy::post_process::motion_blur::MotionBlur;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, PollType,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TextureFormat, TextureUsages,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use nvf_assets::{nif_material, NifMaterial, NifMaterialPlugin};

const SIZE: UVec2 = UVec2::new(640, 360);
/// Frames before anything is compared, for the pipelines.
const WARM_UP: usize = 8;
const FRAMES: usize = 40;
/// Where the scene is: away from the world's origin, yet near enough for a picture. At the
/// 70,000 units of the game's far cells an f32 has steps of a third of a pixel of this
/// view, and the two ways round differently along every edge; the matrices that far out are
/// held to each other in `src/actor/skin_matrix_tests.rs`.
const HERE: Vec3 = Vec3::new(4_096.0, 0.0, -8_192.0);
/// The joints of a column, one above the other.
const JOINTS: usize = 4;

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Clone, Copy)]
struct Blur(bool);

/// A skeleton root; its bones are in [`Bones`].
#[derive(Component)]
struct Walker(usize);

#[derive(Component)]
struct Bones(Vec<Entity>);

/// The skinned mesh that hangs beside its skeleton, not under it.
#[derive(Component)]
struct Beside;

fn app(blur: bool) -> App {
    let mut app = App::new();
    let plugins = DefaultPlugins
        .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
        .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
        .disable::<bevy::winit::WinitPlugin>()
        .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>()
        .disable::<bevy::log::LogPlugin>();
    app.add_plugins((plugins, NifMaterialPlugin))
        .insert_resource(ClearColor(Color::srgb(0.3, 0.4, 0.6)))
        .insert_resource(Blur(blur))
        .add_systems(Startup, scene);
    app.finish();
    app.cleanup();
    app
}

/// A square column of `JOINTS - 1` units, each ring of it weighted to the joints below and
/// above it.
fn column() -> Mesh {
    const RINGS: usize = 4 * (JOINTS - 1);
    let corners = [(-0.25, -0.25), (0.25, -0.25), (0.25, 0.25), (-0.25, 0.25)];
    let (mut positions, mut normals, mut uvs, mut joints, mut weights) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for ring in 0..=RINGS {
        let height = ring as f32 / 4.0;
        let below = (height.floor() as usize).min(JOINTS - 2);
        let blend = height - below as f32;
        for (x, z) in corners {
            positions.push([x, height, z]);
            normals.push(Vec3::new(x, 0.0, z).normalize().to_array());
            uvs.push([x + 0.5, height / 3.0]);
            joints.push([below as u16, below as u16 + 1, 0, 0]);
            weights.push([1.0 - blend, blend, 0.0, 0.0]);
        }
    }
    let mut indices = Vec::new();
    for ring in 0..RINGS as u32 {
        for side in 0..4 {
            let (a, b) = (ring * 4 + side, ring * 4 + (side + 1) % 4);
            indices.extend([a, a + 4, b, b, a + 4, b + 4]);
        }
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(joints));
    mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, weights);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

fn scene(
    mut commands: Commands,
    blur: Res<Blur>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut binds: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    mut nif: ResMut<Assets<NifMaterial>>,
    mut plain: ResMut<Assets<StandardMaterial>>,
) {
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = images.add(target);
    commands.insert_resource(Target(target.clone()));

    let column = meshes.add(column());
    // The joints stand one unit apart in the bind pose.
    let bind = binds.add(SkinnedMeshInverseBindposes::from(
        (0..JOINTS).map(|i| Mat4::from_translation(Vec3::new(0.0, -(i as f32), 0.0))).collect::<Vec<_>>(),
    ));
    let own = binds.add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY; JOINTS]));
    let cell = commands.spawn((Transform::from_translation(HERE), Visibility::Inherited)).id();
    for n in 0..4 {
        // Both sides, whichever way the column's triangles wind.
        let colour = StandardMaterial { base_color: Color::hsl(n as f32 * 80.0, 0.7, 0.5), double_sided: true, cull_mode: None, ..default() };
        let root = commands.spawn((Walker(n), walk(n, 0), Visibility::Inherited, ChildOf(cell))).id();
        let mut bones = Vec::new();
        for i in 0..JOINTS {
            let under = bones.last().copied().unwrap_or(root);
            bones.push(commands.spawn((Transform::from_xyz(0.0, if i == 0 { 0.0 } else { 1.0 }, 0.0), Visibility::Inherited, ChildOf(under))).id());
        }
        let skin = SkinnedMesh { inverse_bindposes: bind.clone(), joints: bones.clone() };
        match n {
            // As nvf-assets spawns an actor's shape: the root's child with no transform of
            // its own, in the game's material and in Bevy's.
            0 => commands.spawn((Mesh3d(column.clone()), MeshMaterial3d(nif.add(nif_material(colour))), skin, NoFrustumCulling, ChildOf(root))),
            1 | 3 => commands.spawn((Mesh3d(column.clone()), MeshMaterial3d(plain.add(colour)), skin, NoFrustumCulling, ChildOf(root))),
            // Beside its skeleton, somewhere else and turned: its own place says nothing
            // about where it is drawn.
            _ => commands.spawn((
                Beside,
                Mesh3d(column.clone()),
                MeshMaterial3d(plain.add(colour)),
                skin,
                NoFrustumCulling,
                Transform::from_xyz(-3.0, 0.5, 2.0).with_rotation(Quat::from_rotation_z(0.8)),
                ChildOf(cell),
            )),
        };
        if n == 3 {
            // A shape skinned to itself (nvf-assets `skin_in_place`: a held weapon), under
            // the last bone.
            let held = commands
                .spawn((
                    Mesh3d(column.clone()),
                    MeshMaterial3d(plain.add(StandardMaterial { base_color: Color::srgb(0.9, 0.9, 0.2), double_sided: true, cull_mode: None, ..default() })),
                    NoFrustumCulling,
                    Transform::from_xyz(0.0, 1.0, 0.0).with_rotation(Quat::from_rotation_z(1.4)).with_scale(Vec3::splat(0.4)),
                    ChildOf(bones[JOINTS - 1]),
                ))
                .id();
            commands.entity(held).insert(SkinnedMesh { inverse_bindposes: own.clone(), joints: vec![held; JOINTS] });
        }
        commands.entity(root).insert(Bones(bones));
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(60.0, 60.0))),
        MeshMaterial3d(plain.add(StandardMaterial::from(Color::srgb(0.5, 0.5, 0.45)))),
        Transform::from_translation(HERE),
    ));
    commands.spawn((
        DirectionalLight { shadow_maps_enabled: true, ..default() },
        Transform::from_translation(HERE + Vec3::new(4.0, 9.0, 6.0)).looking_at(HERE, Vec3::Y),
    ));
    let mut eye = commands.spawn((
        Camera3d::default(),
        RenderTarget::Image(target.into()),
        Msaa::Off,
        DepthPrepass,
        Transform::from_translation(HERE + Vec3::new(0.0, 3.5, 11.0)).looking_at(HERE + Vec3::new(0.0, 1.5, 0.0), Vec3::Y),
    ));
    if blur.0 {
        eye.insert((MotionVectorPrepass, MotionBlur { shutter_angle: 1.0, samples: 4 }));
    }
}

/// Where walker `n` stands in `frame`: each goes to and fro on its own way and turns.
fn walk(n: usize, frame: usize) -> Transform {
    let (n, t) = (n as f32, frame as f32);
    Transform::from_xyz(-4.5 + 3.0 * n + 1.2 * (0.25 * t + n).sin(), 0.0, -1.0 + 0.8 * (0.2 * t + n).cos()).with_rotation(Quat::from_rotation_y(0.4 * n + 0.1 * t))
}

fn step(app: &mut App, frame: usize) {
    let blur = app.world().resource::<Blur>().0;
    let world = app.world_mut();
    let walkers: Vec<(Entity, usize, Vec<Entity>)> = world.query::<(Entity, &Walker, &Bones)>().iter(world).map(|(e, w, b)| (e, w.0, b.0.clone())).collect();
    for (root, n, bones) in walkers {
        *world.get_mut::<Transform>(root).unwrap() = walk(n, frame);
        // A new pose every third frame only, as animation detail skips the frames between:
        // in those the actor walks on with the pose it has.
        if frame % 3 == 0 {
            for (i, bone) in bones.iter().enumerate().skip(1) {
                let bend = 0.25 * ((frame as f32) * 0.3 + n as f32 + i as f32).sin();
                world.get_mut::<Transform>(*bone).unwrap().rotation = Quat::from_rotation_z(bend) * Quat::from_rotation_x(0.5 * bend);
            }
        }
        // One bone turned after the pose in a frame without one (head look).
        if frame == 16 {
            world.get_mut::<Transform>(bones[2]).unwrap().rotation = Quat::from_rotation_z(0.9);
        }
        // An actor leaves the picture and comes back: its skin is taken off and put on again.
        // Not with motion blur: Bevy has no last frame's matrices for a skin put on, and
        // what stands in their place differs.
        if n == 1 && !blur {
            *world.get_mut::<Visibility>(root).unwrap() = if (22..27).contains(&frame) { Visibility::Hidden } else { Visibility::Inherited };
        }
    }
    if frame == 31 {
        let mut beside = world.query_filtered::<&mut Transform, With<Beside>>();
        for mut at in beside.iter_mut(world) {
            at.translation += Vec3::new(1.0, 1.0, -1.0);
            at.rotate_y(0.5);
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

/// The scene's frames drawn with relative matrices or with world-space ones.
fn frames(relative: bool, blur: bool) -> Vec<Vec<u8>> {
    nvf_set_root_poses(relative);
    let mut app = app(blur);
    let mut out = Vec::new();
    for i in 0..WARM_UP + FRAMES {
        step(&mut app, i);
        if i >= WARM_UP {
            out.push(pixels(&app));
        }
    }
    out
}

/// The pixels of two pictures that are clearly not the same colour.
fn differing(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 8)).count()
}

/// The most pixels by which the frames of two runs differ, and in which frame.
fn most(a: &[Vec<u8>], b: &[Vec<u8>]) -> (usize, usize) {
    a.iter().zip(b).enumerate().map(|(i, (a, b))| (differing(a, b), i)).max().unwrap()
}

/// Pixels on an edge may fall on either side of it: the two ways round their sums apart.
const EDGE_PIXELS: usize = (SIZE.x * SIZE.y) as usize / 500;

#[test]
#[ignore = "needs a GPU"]
fn relative_skin_matrices_draw_the_frames_of_world_space_ones() {
    let world_space = frames(false, false);
    let colours: std::collections::HashSet<&[u8]> = world_space.iter().flat_map(|f| f.as_chunks::<4>().0.iter().map(|c| &c[..])).collect();
    assert!(colours.len() > 100, "the scene is drawn: {} colours", colours.len());
    // The columns are in the picture and move: consecutive frames differ by more than the
    // two ways of drawing may.
    let walking = world_space.windows(2).map(|w| differing(&w[0], &w[1])).min().unwrap();
    println!("pixels changed from one frame to the next, at least: {walking}");
    assert!(walking > EDGE_PIXELS, "{walking}");
    let again = most(&world_space, &frames(false, false));
    println!("world-space matrices twice: {again:?} (most pixels apart, frame)");

    let relative = frames(true, false);
    let apart = most(&world_space, &relative);
    println!("relative against world-space matrices: {apart:?} of {} pixels", SIZE.x * SIZE.y);
    assert!(apart.0 <= EDGE_PIXELS, "{apart:?}");

    // With motion blur the picture shows last frame's matrices and place too.
    let blurred = frames(false, true);
    let smeared = most(&world_space, &blurred);
    println!("motion blur changes: {smeared:?}");
    assert!(smeared.0 > 2 * EDGE_PIXELS, "the motion vectors are used: {smeared:?}");
    let apart = most(&blurred, &frames(true, true));
    println!("relative against world-space matrices, blurred: {apart:?}");
    assert!(apart.0 <= EDGE_PIXELS, "{apart:?}");
}
