//! Morphing meshes out of view are not rewritten (`nvf_assets::morph`): the frames must be those
//! of the meshes rewritten every frame, to the bit, as the camera turns away and back, with a
//! flag behind it whose shadow lies in view. And those of the vertices written in place
//! (`VertexWriter`) must be those of the meshes sent whole. Needs a GPU, so it runs on request:
//!
//! ```text
//! cargo test -p nvf-assets --test morphs_in_view -- --ignored --nocapture
//! ```

use bevy::asset::{AssetEventSystems, RenderAssetUsages};
use bevy::camera::visibility::VisibilitySystems;
use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::mesh::morph::{MeshMorphWeights, MorphAttributes};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, PollType,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TextureFormat, TextureUsages,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use fnv_nif::anim::{Channel, Key, KeyKind, Keys, ValueTrack};
use nvf_assets::anim_play::OwnCycle;
use nvf_assets::morph::{mark_morph_user, play_vertex_morphs, MorphInView, ShapeMorph, VerticesInPlace};
use nvf_assets::{nif_material, ModelCache, NifMaterial, NifMaterialPlugin};
use std::sync::Arc;
use std::time::Duration;

const SIZE: UVec2 = UVec2::new(640, 360);
/// Frames before anything is compared, for the pipelines.
const WARM_UP: usize = 6;

#[derive(Resource)]
struct Target(Handle<Image>);

/// Where the camera looks, in degrees: slowly away from the flags and back, then in jumps.
fn turns() -> Vec<f32> {
    let slowly = (0..20).map(|i| i as f32 * 9.0);
    slowly.clone().chain(slowly.rev()).chain([180.0, 180.0, 180.0, 0.0, 0.0, 90.0, 270.0, 0.0, 180.0, 5.0]).collect()
}

fn app(in_view: bool, in_place: bool) -> App {
    let mut app = App::new();
    let plugins = DefaultPlugins
        .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
        .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
        .disable::<bevy::winit::WinitPlugin>()
        .disable::<bevy::log::LogPlugin>()
        .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>();
    app.add_plugins((plugins, NifMaterialPlugin))
        .insert_resource(ClearColor(Color::srgb(0.3, 0.4, 0.6)))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(33)))
        .insert_resource(MorphInView(in_view))
        .insert_resource(VerticesInPlace(in_place))
        .init_resource::<ModelCache>()
        .add_observer(mark_morph_user)
        .add_systems(Startup, scene)
        // As nvforever's main.rs has it.
        .add_systems(
            PostUpdate,
            play_vertex_morphs
                .after(VisibilitySystems::VisibilityPropagate)
                .after(VisibilitySystems::UpdateFrusta)
                .before(AssetEventSystems),
        );
    app.finish();
    app.cleanup();
    app
}

/// A flag of 24 × 12 squares and what it morphs to: a wave along it and a fold down it, each
/// coming and going over a loop of its own keys.
fn flag(phase: f32) -> (Mesh, ShapeMorph) {
    let (w, h) = (24u32, 12u32);
    let mut base = Vec::new();
    let (mut wave, mut fold) = (Vec::new(), Vec::new());
    let mut uvs = Vec::new();
    for y in 0..=h {
        for x in 0..=w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            base.push([u * 120.0, v * 60.0, 0.0]);
            wave.push([-u * 14.0, 0.0, (u * 9.0).sin() * 22.0 * u]);
            fold.push([0.0, -u * 25.0, (v * 5.0 + u * 4.0).cos() * 12.0 * u]);
            uvs.push([u, 1.0 - v]);
        }
    }
    let indices = (0..h).flat_map(|y| (0..w).flat_map(move |x| {
        let i = y * (w + 1) + x;
        [i, i + 1, i + w + 2, i, i + w + 2, i + w + 1]
    }));
    let key = |time: f32, value: f32| Key { time, value: [value], forward: [0.0], backward: [0.0], tbc: [0.0; 3] };
    let track = |values: [f32; 4]| Some(ValueTrack::Float(Channel::Keys(Keys { kind: KeyKind::Linear, keys: values.iter().enumerate().map(|(i, v)| key(i as f32 * 0.5, *v)).collect() })));
    let morph = ShapeMorph {
        label: "flag.nif Flag:0".into(),
        base: base.clone(),
        offsets: vec![(wave, track([-1.0, 1.0, 0.3, -1.0])), (fold, track([0.0, 0.4, 1.0, 0.0]))],
        cycle: OwnCycle { start: 0.0, stop: 1.5, frequency: 1.0, phase, cycle_type: 0 },
    };
    let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, RenderAssetUsages::all());
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; base.len()]);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, base);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(bevy::mesh::Indices::U32(indices.collect()));
    (mesh, morph)
}

fn scene(mut commands: Commands, mut cache: ResMut<ModelCache>, mut images: ResMut<Assets<Image>>, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<NifMaterial>>) {
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = images.add(target);
    commands.insert_resource(Target(target.clone()));
    let mut colour = |c: Color| materials.add(nif_material(StandardMaterial { base_color: c, cull_mode: None, double_sided: true, ..default() }));
    let ground = colour(Color::srgb(0.5, 0.45, 0.4));
    let cloth = [colour(Color::srgb(0.8, 0.15, 0.1)), colour(Color::srgb(0.1, 0.3, 0.8)), colour(Color::srgb(0.9, 0.8, 0.2))];
    // Two see-through ones that cross each other: sorted by the middle of their pose.
    let gauze = [Color::srgba(0.1, 0.8, 0.3, 0.6), Color::srgba(0.8, 0.1, 0.8, 0.6)].map(|c| materials.add(nif_material(StandardMaterial { base_color: c, alpha_mode: AlphaMode::Blend, cull_mode: None, double_sided: true, ..default() })));
    for (i, gauze) in gauze.into_iter().enumerate() {
        let (flag, morph) = flag(0.7 * i as f32);
        let flag = meshes.add(flag);
        cache.morphs.add(flag.id(), Arc::new(morph));
        commands.spawn((Mesh3d(flag), MeshMaterial3d(gauze), Transform::from_xyz(150.0 + 20.0 * i as f32, 60.0, -1_200.0 - 5.0 * i as f32).with_scale(Vec3::splat(3.0))));
    }
    commands.spawn((Mesh3d(meshes.add(Plane3d::default().mesh().size(9_000.0, 9_000.0))), MeshMaterial3d(ground)));
    // Ahead of the camera, further off to its left, and behind it with the low sun at its back:
    // that one's shadow lies on the ground ahead.
    let places = [Vec3::new(-300.0, 40.0, -1_600.0), Vec3::new(-1_500.0, 60.0, -2_600.0), Vec3::new(-250.0, 900.0, 1_200.0)];
    for (i, (at, cloth)) in places.into_iter().zip(cloth).enumerate() {
        let (flag, morph) = flag(i as f32 * 0.4);
        let flag = meshes.add(flag);
        cache.morphs.add(flag.id(), Arc::new(morph));
        commands.spawn((Mesh3d(flag), MeshMaterial3d(cloth), Transform::from_translation(at).with_rotation(Quat::from_rotation_y(0.3 * i as f32)).with_scale(Vec3::splat(5.0))));
    }
    let shadows = CascadeShadowConfigBuilder { first_cascade_far_bound: 600.0, maximum_distance: 4_000.0, ..default() }.build();
    commands.spawn((DirectionalLight { shadow_maps_enabled: true, ..default() }, shadows, Transform::from_xyz(0.0, 0.5, 1.0).looking_at(Vec3::ZERO, Vec3::Y)));
    commands.spawn((Camera3d::default(), RenderTarget::Image(target.into()), Msaa::Off, DepthPrepass, Transform::from_xyz(0.0, 70.0, 0.0)));
}

/// Every frame's pixels, and how many meshes were rewritten for them.
fn frames(in_view: bool, in_place: bool) -> (Vec<Vec<u8>>, u64) {
    let mut app = app(in_view, in_place);
    let mut out = Vec::new();
    for degrees in std::iter::repeat_n(0.0, WARM_UP).chain(turns()) {
        let world = app.world_mut();
        for mut at in world.query_filtered::<&mut Transform, With<Camera3d>>().iter_mut(world) {
            at.rotation = Quat::from_euler(EulerRot::YXZ, degrees.to_radians(), -0.1, 0.0);
        }
        app.update();
        out.push(pixels(&app));
    }
    (out.split_off(WARM_UP), app.world().resource::<ModelCache>().morphs.writes)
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

fn differing(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a != b).count()
}

#[test]
#[ignore = "needs a GPU"]
fn flags_left_alone_out_of_view_are_never_seen_stale() {
    let (old, all) = frames(false, false);
    let (new, some) = frames(true, false);
    let turns = turns();
    // The flags and the shadow wave in the picture: two frames with the same view differ.
    let still: Vec<usize> = (1..turns.len()).filter(|&i| turns[i] == turns[i - 1]).map(|i| differing(&old[i], &old[i - 1])).collect();
    println!("pixels that move between two frames of one view: {still:?}; meshes written: {all} before, {some} now");
    assert!(still.iter().any(|n| *n > 1_000));
    let off: Vec<(f32, usize)> = turns.iter().zip(old.iter().zip(&new)).map(|(t, (a, b))| (*t, differing(a, b))).filter(|(_, n)| *n > 0).collect();
    assert!(off.is_empty(), "degrees and pixels that differ: {off:?}");
    assert!(some < all * 9 / 10, "{some} of {all} written");
}

#[test]
#[ignore = "needs a GPU"]
fn vertices_written_in_place_draw_what_whole_meshes_do() {
    for in_view in [false, true] {
        let before = bevy::render::mesh::nvf_moved_vertices();
        let (whole, writes) = frames(in_view, false);
        assert_eq!(bevy::render::mesh::nvf_moved_vertices(), before, "nothing is written in place with the switch off");
        let (in_place, same) = frames(in_view, true);
        let after = bevy::render::mesh::nvf_moved_vertices();
        let off: Vec<(usize, usize)> = whole.iter().zip(&in_place).enumerate().map(|(i, (a, b))| (i, differing(a, b))).filter(|(_, n)| *n > 0).collect();
        println!("only in view {in_view}: {writes} and {same} writes, {} in place, {} handed back; frames and pixels that differ: {off:?}", after.0 - before.0, after.1 - before.1);
        assert_eq!(writes, same);
        assert!(off.is_empty());
        assert!(u64::from(after.0 - before.0) > same * 9 / 10, "nearly all of them in place");
    }
}

/// How the flags of [`measure_the_engines_morph_targets`] are moved.
#[derive(Clone, Copy, Debug)]
enum How {
    /// Not at all: what the rest of the frame costs.
    Still,
    /// Their meshes are rewritten each frame, each as a changed asset.
    Rewritten,
    /// Their vertices are written where they lie.
    InPlace,
    /// Bevy's morph targets: the offsets stay on the GPU, only weights are written.
    Targets,
}

/// A flag moved by its weights, as Bevy's morph targets take them.
#[derive(Component)]
struct Weighed(ShapeMorph);

fn weigh(time: Res<Time>, mut flags: Query<(&Weighed, &mut MeshMorphWeights)>) {
    for (flag, mut to) in &mut flags {
        *to = MeshMorphWeights::Value { weights: flag.0.weights(time.elapsed_secs()) };
    }
}

/// What the engine's own morph targets would save beside rewriting the meshes (move-to-gpu.md,
/// idea 5, step 3): the time of a whole frame with 600 other shapes in it.
#[test]
#[ignore = "a timing, and needs a GPU"]
fn measure_the_engines_morph_targets() {
    for flags in [2, 8, 32] {
        let mut apps: Vec<(How, App)> = [How::Still, How::Rewritten, How::InPlace, How::Targets].map(|how| (how, crowd(how, flags))).into();
        for (_, app) in &mut apps {
            (0..40).for_each(|_| app.update());
        }
        for round in 0..3 {
            for (how, app) in &mut apps {
                let start = std::time::Instant::now();
                (0..200).for_each(|_| app.update());
                println!("{flags} flags, round {round}, {how:?}: {:.3} ms a frame", start.elapsed().as_secs_f64() * 1000.0 / 200.0);
            }
        }
    }
}

fn crowd(how: How, flags: usize) -> App {
    let mut app = app(false, matches!(how, How::InPlace));
    app.add_systems(Update, weigh);
    app.update();
    let world = app.world_mut();
    let old: Vec<Entity> = world.query_filtered::<Entity, With<nvf_assets::morph::MorphUser>>().iter(world).collect();
    old.into_iter().for_each(|e| assert!(world.despawn(e)));
    let mut material = |i: usize| {
        let mode = [AlphaMode::Opaque, AlphaMode::Mask(0.5), AlphaMode::Blend][i % 3];
        world.resource_mut::<Assets<NifMaterial>>().add(nif_material(StandardMaterial { base_color: Color::hsl(i as f32 * 25.0, 0.6, 0.5), alpha_mode: mode, cull_mode: None, ..default() }))
    };
    let materials: Vec<_> = (0..12).map(&mut material).collect();
    let boxes: Vec<_> = (0..20).map(|i| world.resource_mut::<Assets<Mesh>>().add(Cuboid::new(30.0 + i as f32, 40.0, 30.0))).collect();
    for i in 0..600 {
        let at = Vec3::new((i % 30) as f32 * 60.0 - 870.0, 20.0, -400.0 - (i / 30) as f32 * 90.0);
        world.spawn((Mesh3d(boxes[i % 20].clone()), MeshMaterial3d(materials[i % 12].clone()), Transform::from_translation(at)));
    }
    for i in 0..flags {
        let (mut mesh, morph) = flag(i as f32 * 0.1);
        let at = Transform::from_xyz((i % 8) as f32 * 130.0 - 450.0, 60.0 + (i / 8) as f32 * 70.0, -420.0);
        let material = MeshMaterial3d(materials[0].clone());
        match how {
            How::Still => {
                let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
                world.spawn((Mesh3d(mesh), material, at));
            }
            How::Rewritten | How::InPlace => {
                let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
                world.resource_mut::<ModelCache>().morphs.add(mesh.id(), Arc::new(morph));
                world.spawn((Mesh3d(mesh), material, at));
            }
            How::Targets => {
                let offsets = morph.offsets.iter().flat_map(|(o, _)| o.iter().map(|v| MorphAttributes::new(Vec3::from_array(*v), Vec3::ZERO, Vec3::ZERO)));
                mesh.set_morph_targets(offsets.collect());
                let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
                let weights = morph.weights(0.0);
                world.spawn((Mesh3d(mesh), material, at, MeshMorphWeights::Value { weights }, Weighed(morph)));
            }
        }
    }
    app
}
