//! Changes of materials that touch only their numbers go straight to the GPU's rows, looks of
//! materials nothing draws are kept back, and new materials are capped per frame (vendored
//! bevy_pbr `nvf_material_values.rs`, bevy_render `erased_render_asset.rs`, `material_anim.rs`):
//! the frames must be those of Bevy's own way to the bit, and so must what the renderer holds
//! at the end. Needs a GPU, so it runs on request:
//!
//! ```text
//! cargo test --release -p nvf-assets --test material_values -- --ignored --nocapture
//! ```

use bevy::camera::RenderTarget;
use bevy::core_pipeline::core_3d::{AlphaMask3d, Opaque3d, Transparent3d};
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::pbr::{EntitiesNeedingSpecialization, ExtendedMaterial, MaterialExtension, NvfMaterialChanges, SpecializedMaterialPipelineCache};
use bevy::prelude::*;
use bevy::render::erased_render_asset::{nvf_set_materials_per_frame, ExtractedAssets, NVF_MATERIALS_PER_FRAME};
use bevy::render::material_bind_groups::{nvf_set_material_values, MaterialBindGroupAllocators, RenderMaterialBindings};
use bevy::render::render_asset::{RenderAssetBytesPerFrame, RenderAssets};
use bevy::render::render_phase::{ViewBinnedRenderPhases, ViewSortedRenderPhases};
use bevy::render::render_resource::{
    AsBindGroup, BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, Face, MapMode, PollType,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TextureDimension, TextureFormat, TextureUsages, WgpuFeatures,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::settings::{RenderCreation, WgpuSettings};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use fnv_nif::anim::{Channel, Key, KeyKind, Keys, ValueTrack};
use nvf_assets::anim_play::{Clip, MaterialTarget, MaterialTrack, Playing};
use nvf_assets::material_anim::{animate_rig_materials, bind_rig_materials, MaterialSlot, RigMaterials, UnseenMaterials};
use nvf_assets::{nif_material, NifMaterial, NifMaterialPlugin};
use std::any::TypeId;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

const SIZE: UVec2 = UVec2::new(640, 360);

/// The switches are one for the process.
static SWITCHES: Mutex<()> = Mutex::new(());

/// Everything new on, or Bevy's own way.
fn switches(on: bool) -> MutexGuard<'static, ()> {
    let guard = SWITCHES.lock().unwrap_or_else(PoisonError::into_inner);
    set(on);
    guard
}

fn set(on: bool) {
    nvf_set_material_values(on);
    nvf_set_materials_per_frame(if on { NVF_MATERIALS_PER_FRAME } else { 0 });
}

#[derive(Resource)]
struct Target(Handle<Image>);

fn app(bindless: bool) -> App {
    let mut app = App::new();
    let arrays = WgpuFeatures::TEXTURE_BINDING_ARRAY | WgpuFeatures::BUFFER_BINDING_ARRAY;
    let settings = WgpuSettings { disabled_features: (!bindless).then_some(arrays), ..default() };
    let mut plugins = DefaultPlugins
        .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
        .set(RenderPlugin { synchronous_pipeline_compilation: true, render_creation: RenderCreation::Automatic(Box::new(settings)), ..default() })
        .disable::<bevy::winit::WinitPlugin>()
        .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>();
    if std::env::var_os("NVF_LESS_CPU_STATS").is_none() {
        plugins = plugins.disable::<bevy::log::LogPlugin>();
    }
    app.add_plugins((plugins, NifMaterialPlugin, MaterialPlugin::<Tinted>::default()));
    app.insert_resource(ClearColor(Color::srgb(0.3, 0.4, 0.6)));
    app.finish();
    app.cleanup();
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = app.world_mut().resource_mut::<Assets<Image>>().add(target);
    app.insert_resource(Target(target));
    app
}

fn eye(app: &mut App, at: Transform) -> Entity {
    let target = app.world().resource::<Target>().0.clone();
    app.world_mut().spawn((Camera3d::default(), RenderTarget::Image(target.into()), Msaa::Off, DepthPrepass, at)).id()
}

/// An extension of the kind that cannot be changed in place: `#[uniform]` makes a buffer each
/// time the material is bound.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
struct Tint {
    #[uniform(100)]
    tint: Vec4,
}
impl MaterialExtension for Tint {}
type Tinted = ExtendedMaterial<StandardMaterial, Tint>;

/// The materials under test, each a `StandardMaterial` and something of its own.
trait Kind: Material + AsBindGroup<Data: Clone + Eq + std::hash::Hash> {
    fn make(base: StandardMaterial) -> Self;
    fn base(&mut self) -> &mut StandardMaterial;
    /// A number of its own.
    fn own(&mut self, x: f32);
}
impl Kind for StandardMaterial {
    fn make(base: StandardMaterial) -> Self {
        base
    }
    fn base(&mut self) -> &mut StandardMaterial {
        self
    }
    fn own(&mut self, x: f32) {
        self.perceptual_roughness = 0.1 + 0.8 * x;
    }
}
impl Kind for NifMaterial {
    fn make(base: StandardMaterial) -> Self {
        nif_material(base)
    }
    fn base(&mut self) -> &mut StandardMaterial {
        &mut self.base
    }
    fn own(&mut self, x: f32) {
        // The band where the test for holes starts to count is a shader of its own, so this
        // one stays among the numbers: how much a falloff leaves.
        self.extension.falloff = Vec4::new(1.0, 0.0, 1.0, x);
    }
}
impl Kind for Tinted {
    fn make(base: StandardMaterial) -> Self {
        Tinted { base, extension: Tint::default() }
    }
    fn base(&mut self) -> &mut StandardMaterial {
        &mut self.base
    }
    fn own(&mut self, x: f32) {
        self.extension.tint = Vec4::splat(x);
    }
}

/// The same numbers in every run.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % n
    }
    fn part(&mut self) -> f32 {
        self.roll(1000) as f32 / 999.0
    }
}

fn textures(app: &mut App) -> Vec<Handle<Image>> {
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    (0..6u32).map(|k| images.add(texture(k))).collect()
}

/// A chequered picture with holes in its alpha.
fn texture(k: u32) -> Image {
    let texels = (0..16 * 16u32)
        .flat_map(|i| {
            let on = (i % 16 / (1 + k % 4) + i / 16 / 3) % 2 == 0;
            [(40 * k) as u8, if on { 230 } else { 60 }, 255 - (30 * k) as u8, if on { 255 } else { (40 * k) as u8 }]
        })
        .collect();
    let size = Extent3d { width: 16, height: 16, depth_or_array_layers: 1 };
    let mut image = Image::new(size, TextureDimension::D2, texels, TextureFormat::Rgba8UnormSrgb, default());
    image.sampler = bevy::image::ImageSampler::Descriptor(bevy::image::ImageSamplerDescriptor {
        address_mode_u: bevy::image::ImageAddressMode::Repeat,
        address_mode_v: bevy::image::ImageAddressMode::Repeat,
        ..default()
    });
    image
}

const COLUMNS: usize = 16;
const ROWS: usize = 9;

/// A wall of panels, each with a material of its own, lit and casting shadows on a floor.
fn wall<M: Kind>(app: &mut App, images: &[Handle<Image>]) -> Vec<(Entity, Handle<M>)> {
    let panel = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::new(0.9, 0.9, 0.2));
    let floor = app.world_mut().resource_mut::<Assets<Mesh>>().add(Plane3d::default().mesh().size(60.0, 60.0));
    let grey = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(Color::srgb(0.5, 0.5, 0.5));
    app.world_mut().spawn((Mesh3d(floor), MeshMaterial3d(grey), Transform::from_xyz(0.0, -5.0, 0.0)));
    let light = DirectionalLight { shadow_maps_enabled: true, ..default() };
    app.world_mut().spawn((light, Transform::from_xyz(3.0, 9.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y)));
    eye(app, Transform::from_xyz(0.0, 1.0, 14.0).looking_at(Vec3::new(0.0, -0.5, 0.0), Vec3::Y));
    (0..COLUMNS * ROWS)
        .map(|i| {
            let base = StandardMaterial {
                base_color: Color::hsl((i * 47 % 360) as f32, 0.6, 0.5),
                base_color_texture: (i % 3 == 0).then(|| images[i % images.len()].clone()),
                alpha_mode: if i % 6 == 0 { AlphaMode::Mask(0.5) } else { AlphaMode::Opaque },
                ..default()
            };
            let handle = app.world_mut().resource_mut::<Assets<M>>().add(M::make(base));
            let at = Vec3::new((i % COLUMNS) as f32 - 7.5, (i / COLUMNS) as f32 - 4.0, 0.0);
            let e = app.world_mut().spawn((Mesh3d(panel.clone()), MeshMaterial3d(handle.clone()), Transform::from_translation(at)));
            (e.id(), handle)
        })
        .collect()
}

/// Changes some materials at random: mostly numbers, now and then all that decides how they
/// are drawn. With `numbers`, nothing but numbers. Returns how many materials changed.
fn shuffle<M: Kind>(app: &mut App, dice: &mut Dice, wall: &[(Entity, Handle<M>)], images: &[Handle<Image>], numbers: bool) -> usize {
    let mut touched = std::collections::HashSet::new();
    for _ in 0..dice.roll(12) {
        let which = dice.roll(wall.len());
        touched.insert(which);
        let mut materials = app.world_mut().resource_mut::<Assets<M>>();
        let mut m = materials.get_mut(&wall[which].1).unwrap();
        let what = dice.roll(if numbers { 7 } else { 14 });
        let x = dice.part();
        let base = m.base();
        match what {
            0 => base.base_color = Color::hsl(x * 360.0, 0.7, 0.5),
            1 => base.emissive = LinearRgba::rgb(x * 3.0, 0.2, 1.0 - x),
            2 => base.uv_transform = bevy::math::Affine2::from_translation(Vec2::new(x, 1.0 - x)),
            3 => base.metallic = x,
            4 => base.base_color.set_alpha(x),
            5 | 6 => m.own(x),
            7 => base.base_color_texture = Some(images[dice.roll(images.len())].clone()),
            8 => base.base_color_texture = None,
            9 => base.alpha_mode = AlphaMode::Mask(x),
            10 => base.alpha_mode = AlphaMode::Blend,
            11 => base.alpha_mode = AlphaMode::Opaque,
            12 => base.cull_mode = [None, Some(Face::Back)][dice.roll(2)],
            _ => base.depth_bias = x * 4.0,
        }
    }
    touched.len()
}

/// What the renderer holds of the materials of type `M`: each slab's bytes, where each
/// material is, each mesh's pipeline, and what is in which bin.
fn held<M: Kind>(app: &App) -> Vec<String> {
    let render = app.sub_app(RenderApp).world();
    let mut out = Vec::new();
    for (slab, binding, bytes) in render.resource::<MaterialBindGroupAllocators>()[&TypeId::of::<M>()].nvf_contents() {
        out.push(format!("slab {slab} binding {binding}: {bytes:?}"));
    }
    for (id, binding) in render.resource::<RenderMaterialBindings>().iter() {
        out.push(format!("material {id:?}: {binding:?}"));
    }
    for (view, meshes) in render.resource::<SpecializedMaterialPipelineCache>().iter() {
        for (e, pipeline) in meshes.iter() {
            out.push(format!("pipeline {view:?} {e:?}: {pipeline:?}"));
        }
    }
    macro_rules! binned {
        ($phase:ty, $name:literal) => {
            for (view, phase) in &render.resource::<ViewBinnedRenderPhases<$phase>>().0 {
                for key in phase.multidrawable_meshes.keys() {
                    out.push(format!("{} {view:?} set {:?} {:?} {:?}", $name, key.pipeline, key.material_bind_group_index, key.slabs.vertex_slab_id));
                }
                for (key, bin) in &phase.batchable_meshes {
                    let _ = bin;
                    out.push(format!("{} {view:?} batch {:?} {:?}", $name, key.0.pipeline, key.0.material_bind_group_index));
                }
                for (key, bin) in &phase.unbatchable_meshes {
                    let mut meshes: Vec<_> = bin.entities.keys().collect();
                    meshes.sort_unstable();
                    out.push(format!("{} {view:?} alone {:?} {:?}: {meshes:?}", $name, key.0.pipeline, key.0.material_bind_group_index));
                }
                out.push(format!("{} {view:?}: {} meshes", $name, phase.nvf_binned_len()));
            }
        };
    }
    binned!(Opaque3d, "opaque");
    binned!(AlphaMask3d, "cut out");
    for (view, phase) in &render.resource::<ViewSortedRenderPhases<Transparent3d>>().0 {
        for ((_, e), item) in &phase.items {
            out.push(format!("blended {view:?} {e:?}: {:?}", item.pipeline));
        }
    }
    out.sort_unstable();
    out
}

fn first_difference(a: &[String], b: &[String]) -> Option<String> {
    let short = |s: &String| s.chars().take(300).collect::<String>();
    a.iter().zip(b).find(|(a, b)| a != b).map(|(a, b)| format!("{}\nis not\n{}", short(a), short(b))).or_else(|| (a.len() != b.len()).then(|| format!("{} and {} entries", a.len(), b.len())))
}

const FRAMES: usize = 90;

/// `FRAMES` frames of random changes, the way `on` says.
fn random_changes<M: Kind>(bindless: bool, on: bool, numbers: bool) -> Vec<Vec<u8>> {
    let _switches = switches(on);
    let mut app = app(bindless);
    let images = textures(&mut app);
    let wall = wall::<M>(&mut app, &images);
    for _ in 0..4 {
        app.update();
    }
    let mut dice = Dice(7);
    // Each material changed once, so that all are known.
    for (_, h) in &wall {
        app.world_mut().resource_mut::<Assets<M>>().get_mut(h).unwrap().base().metallic = 0.2;
    }
    app.update();
    app.update();
    let (mut out, mut changed, mut whole_way, mut marked) = (Vec::new(), 0, 0, 0);
    for _ in 0..FRAMES {
        changed += shuffle(&mut app, &mut dice, &wall, &images, numbers);
        app.update();
        marked += app.world().resource::<EntitiesNeedingSpecialization<M>>().changed.len();
        whole_way += app.sub_app(RenderApp).world().resource::<ExtractedAssets<MeshMaterial3d<M>>>().added.len();
        out.push(pixels(&app));
    }
    let straight = on && TypeId::of::<M>() != TypeId::of::<Tinted>();
    println!("{} bindless {bindless} new way {on} numbers only {numbers}: {changed} changes, {whole_way} taken the whole way, {marked} meshes marked", std::any::type_name::<M>());
    assert!(changed > 200);
    if straight && numbers {
        assert_eq!((whole_way, marked), (0, 0));
    } else if straight {
        assert!(whole_way < changed * 3 / 4 && whole_way > changed / 5);
    } else {
        assert_eq!((whole_way, marked), (changed, changed));
    }
    assert_eq!(app.world().resource::<NvfMaterialChanges<M>>().ready(), straight);

    // Now everything Bevy's way, from the same assets: nothing the renderer holds may change.
    app.update();
    let ours = held::<M>(&app);
    set(false);
    for (_, h) in &wall {
        let mut materials = app.world_mut().resource_mut::<Assets<M>>();
        let mut material = materials.get_mut(h).unwrap();
        let _: &mut M = &mut material;
    }
    app.update();
    app.update();
    let theirs = held::<M>(&app);
    assert!(ours.len() > wall.len() * 2);
    assert_eq!(first_difference(&ours, &theirs), None);
    out
}

fn random_changes_draw_the_same<M: Kind>(bindless: bool) {
    for numbers in [true, false] {
        let old = random_changes::<M>(bindless, false, numbers);
        let still: usize = old.windows(2).filter(|w| w[0] == w[1]).count();
        assert!(still < FRAMES / 3, "the changes are seen: {still} frames like the one before");
        let new = random_changes::<M>(bindless, true, numbers);
        assert_eq!(differing(&old, &new), []);
    }
}

#[test]
#[ignore = "needs a GPU"]
fn random_changes_of_standard_materials() {
    random_changes_draw_the_same::<StandardMaterial>(true);
}

#[test]
#[ignore = "needs a GPU"]
fn random_changes_of_nif_materials() {
    random_changes_draw_the_same::<NifMaterial>(true);
}

#[test]
#[ignore = "needs a GPU"]
fn random_changes_of_a_material_with_a_buffer_of_its_own() {
    random_changes_draw_the_same::<Tinted>(true);
}

#[test]
#[ignore = "needs a GPU"]
fn random_changes_without_bindless() {
    random_changes_draw_the_same::<StandardMaterial>(false);
    random_changes_draw_the_same::<NifMaterial>(false);
    random_changes_draw_the_same::<Tinted>(false);
}

/// An image and the numbers of a material that shows it change in one frame, with materials
/// coming and going: one frame later at most the picture is Bevy's.
#[test]
#[ignore = "needs a GPU"]
fn an_image_that_changes_with_its_material_is_picked_up() {
    let run = |on: bool| {
        let _switches = switches(on);
        let mut app = app(true);
        let images = textures(&mut app);
        let mut wall = wall::<NifMaterial>(&mut app, &images);
        let panel = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::new(0.9, 0.9, 0.2));
        for _ in 0..4 {
            app.update();
        }
        let mut dice = Dice(3);
        let mut out = Vec::new();
        for round in 0..20 {
            shuffle(&mut app, &mut dice, &wall, &images, false);
            let k = dice.roll(images.len());
            *app.world_mut().resource_mut::<Assets<Image>>().get_mut(&images[k]).unwrap() = texture(round + 1);
            for (i, (_, h)) in wall.iter().enumerate() {
                if i % 3 == 0 {
                    app.world_mut().resource_mut::<Assets<NifMaterial>>().get_mut(h).unwrap().base.metallic = dice.part();
                }
            }
            // One goes and another takes its place, numbers changed in its first frames.
            let gone = dice.roll(wall.len());
            let at = *app.world().get::<Transform>(wall[gone].0).unwrap();
            app.world_mut().despawn(wall[gone].0);
            let base = StandardMaterial { base_color_texture: Some(images[k].clone()), ..default() };
            let handle = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(nif_material(base));
            let e = app.world_mut().spawn((Mesh3d(panel.clone()), MeshMaterial3d(handle.clone()), at)).id();
            wall[gone] = (e, handle.clone());
            app.update();
            app.world_mut().resource_mut::<Assets<NifMaterial>>().get_mut(&handle).unwrap().base.metallic = 0.7;
            for _ in 0..3 {
                app.update();
            }
            out.push(pixels(&app));
        }
        out
    };
    assert_eq!(differing(&run(false), &run(true)), []);
}

/// 300 new materials in one frame of play, their images coming later under a byte limit: the
/// cap spreads them, and in the end the picture is Bevy's.
#[test]
#[ignore = "needs a GPU"]
fn capped_materials_all_arrive() {
    let run = |on: bool| {
        let _switches = switches(on);
        let mut app = app(true);
        let images = textures(&mut app);
        wall::<NifMaterial>(&mut app, &images);
        for _ in 0..4 {
            app.update();
        }
        app.world_mut().resource_mut::<RenderAssetBytesPerFrame>().max_bytes = Some(2000);
        let panel = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::new(0.4, 0.4, 0.4));
        app.update();
        let late = textures(&mut app);
        for i in 0..300usize {
            let base = StandardMaterial {
                base_color: Color::hsl((i * 31 % 360) as f32, 0.6, 0.5),
                base_color_texture: (i % 2 == 0).then(|| late[i % late.len()].clone()),
                ..default()
            };
            let handle = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(nif_material(base));
            let at = Vec3::new((i % 25) as f32 * 0.6 - 7.2, (i / 25) as f32 * 0.6 - 3.5, 2.0);
            app.world_mut().spawn((Mesh3d(panel.clone()), MeshMaterial3d(handle), Transform::from_translation(at)));
        }
        let bound = |app: &App| app.sub_app(RenderApp).world().resource::<RenderMaterialBindings>().len();
        let (mut most, mut before, mut frames) = (0, bound(&app), 0);
        let all = before + 300;
        while bound(&app) < all {
            app.update();
            most = most.max(bound(&app) - before);
            before = bound(&app);
            frames += 1;
            assert!(frames < 60, "{before} of {all} after {frames} frames");
        }
        println!("new way {on}: 300 materials in {frames} frames, {most} at most in one");
        for _ in 0..3 {
            app.update();
        }
        (most, pixels(&app))
    };
    let (all_at_once, old) = run(false);
    assert!(all_at_once >= 150);
    let (most, new) = run(true);
    assert!(most <= NVF_MATERIALS_PER_FRAME as usize);
    assert_eq!(differing(&[old], &[new]), []);
}

/// The clips of the unseen test: a scroll, a flicker of the light and a fade.
fn tracks() -> Vec<MaterialTrack> {
    let keys = |values: &[f32]| Channel::Keys(Keys {
        kind: KeyKind::Linear,
        keys: values.iter().enumerate().map(|(i, v)| Key { time: i as f32, value: [*v], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }).collect(),
    });
    let track = |shape: &str, target, values: &[f32]| MaterialTrack { shape: shape.into(), target, values: Arc::new(ValueTrack::Float(keys(values))), cycle: None, priority: 0 };
    vec![
        track("scroll", MaterialTarget::UvOffset(0), &[0.0, 1.0, 0.3, 2.0, 0.1, 1.4, 0.2]),
        track("flicker", MaterialTarget::EmissiveMult, &[0.1, 1.0, 0.0, 0.7, 0.2, 1.0, 0.4]),
        track("fade", MaterialTarget::Alpha, &[1.0, 0.0, 0.8, 0.1, 1.0, 0.3, 0.9]),
    ]
}

#[derive(Resource, Default)]
struct Clock(f32);

/// How long the rigs' looks took, summed.
#[derive(Resource, Default)]
struct Posing(Option<Instant>, f64);

/// Rigs play their idle at the time `Clock` says.
fn play(app: &mut App) {
    let set = |clock: Res<Clock>, mut rigs: Query<&mut Playing>| rigs.iter_mut().for_each(|mut p| p.time = clock.0);
    let start = |mut posing: ResMut<Posing>| posing.0 = Some(Instant::now());
    let stop = |mut posing: ResMut<Posing>| posing.1 += posing.0.take().map_or(0.0, |s| s.elapsed().as_secs_f64());
    app.init_resource::<Clock>().init_resource::<Posing>();
    app.add_systems(Update, (bind_rig_materials, set, start, animate_rig_materials, stop).chain());
}

/// A rig of one mesh that wears `shared`, driven as `shape`.
fn rig(app: &mut App, clip: &Clip, idle: &Arc<Vec<MaterialTrack>>, shape: &str, mesh: Handle<Mesh>, shared: Handle<NifMaterial>, at: Transform) -> Entity {
    let e = app.world_mut().spawn((Mesh3d(mesh), MeshMaterial3d(shared.clone()), at)).id();
    let slots = vec![MaterialSlot::new(shape.into(), e, shared, [1.0, 0.8, 0.3], 1.0, 1.0)];
    let rig = RigMaterials { slots, idle: idle.clone(), dark: false, fade: 1.0 };
    app.world_mut().entity_mut(e).insert((Playing::new("rig", clip, |_| None), rig));
    e
}

/// Three groups of driven shapes: one before the camera at first, one it turns to, and one
/// behind it that throws its shadow into the picture (a cut-out whose holes scroll).
fn driven((unseen, direct): (bool, bool), mut each: impl FnMut(usize, &App)) -> Vec<Vec<u8>> {
    let _switches = switches(unseen || direct);
    let mut app = app(true);
    play(&mut app);
    let mut settings = app.world_mut().resource_mut::<UnseenMaterials>();
    (settings.on, settings.direct) = (unseen, direct);
    let images = textures(&mut app);
    let panel = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::new(1.6, 1.6, 0.1));
    let floor = app.world_mut().resource_mut::<Assets<Mesh>>().add(Plane3d::default().mesh().size(80.0, 80.0));
    let grey = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(Color::srgb(0.5, 0.5, 0.5));
    app.world_mut().spawn((Mesh3d(floor), MeshMaterial3d(grey), Transform::from_xyz(0.0, -1.0, 0.0)));
    let light = DirectionalLight { shadow_maps_enabled: true, ..default() };
    app.world_mut().spawn((light, Transform::from_xyz(0.0, 8.0, 12.0).looking_at(Vec3::ZERO, Vec3::Y)));
    let mut clip = Clip::from_controllers(tracks(), Vec::new(), Vec::new());
    clip.stop = 6.0;
    let idle = Arc::new(clip.materials.clone());
    for (centre, turn) in [(Vec3::new(0.0, 0.5, -6.0), 0.0), (Vec3::new(0.0, 0.5, 26.0), std::f32::consts::PI), (Vec3::new(0.0, 3.4, 6.5), 0.0)] {
        for (i, shape) in ["scroll", "flicker", "fade"].into_iter().enumerate() {
            let shared = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(nif_material(StandardMaterial {
                base_color_texture: Some(images[1 + i].clone()),
                alpha_mode: if shape == "fade" { AlphaMode::Blend } else { AlphaMode::Mask(0.5) },
                ..default()
            }));
            let at = Transform::from_translation(centre + Vec3::X * (i as f32 * 2.0 - 2.0)).with_rotation(Quat::from_rotation_y(turn));
            rig(&mut app, &clip, &idle, shape, panel.clone(), shared, at);
        }
    }
    let away = Transform::from_xyz(0.0, 0.8, 0.0).looking_at(Vec3::new(0.0, 0.3, -6.0), Vec3::Y);
    let back = Transform::from_xyz(0.0, 0.8, 20.0).looking_at(Vec3::new(0.0, 0.3, 26.0), Vec3::Y);
    let nothing = Transform::from_xyz(0.0, 0.8, 0.0).looking_at(Vec3::new(9.0, 9.0, 0.0), Vec3::Y);
    let eye = eye(&mut app, away);
    let mut out = Vec::new();
    for i in 0..96 {
        app.world_mut().resource_mut::<Clock>().0 = i as f32 * 0.06;
        // Cuts, a turn, and a look at the sky.
        let at = match i {
            0..=29 => away,
            30..=44 => back,
            45..=54 => away,
            55..=62 => nothing,
            63..=80 => away.with_rotation(away.rotation * Quat::from_rotation_y((i - 63) as f32 * std::f32::consts::PI / 17.0)),
            _ => away,
        };
        *app.world_mut().get_mut::<Transform>(eye).unwrap() = at;
        app.update();
        each(i, &app);
        if i >= 8 {
            out.push(pixels(&app));
        }
    }
    out
}

/// A look kept from the renderer while nothing draws its shape is there in the first frame
/// something does: after a cut, at a turn, and in a shadow whose caster is behind the camera.
/// One that is drawn is there in its frame without an event.
#[test]
#[ignore = "needs a GPU"]
fn unseen_looks_are_there_when_seen() {
    let old = driven((false, false), |_, app| assert_eq!(app.world().resource::<UnseenMaterials>().behind(), 0));
    let still = old.windows(2).filter(|w| w[0] == w[1]).count();
    assert!(still < 20, "the clips are seen: {still} frames like the one before");
    for (unseen, direct) in [(true, true), (true, false), (false, true)] {
        let mut behind = String::new();
        let (mut most, mut whole_way) = (0, 0);
        let new = driven((unseen, direct), |i, app| {
            let n = app.world().resource::<UnseenMaterials>().behind();
            most = most.max(n);
            let _ = write!(behind, "{i}:{n} ");
            if i >= 8 {
                whole_way += app.sub_app(RenderApp).world().resource::<ExtractedAssets<MeshMaterial3d<NifMaterial>>>().added.len();
            }
        });
        println!("unseen {unseen} direct {direct}: {whole_way} materials taken the whole way, looks kept back by frame: {behind}");
        assert_eq!(most >= 3, unseen, "a group out of view is kept back, or none is");
        // Without `direct` a shape's first change in sight still goes the whole way.
        assert!(whole_way == 0 || !direct);
        assert_eq!(differing(&old, &new), []);
    }
}

/// Two blended sheets of one size at one place, one of them animated: that one is drawn over
/// the other whichever came first, as when it was queued again in every frame.
#[test]
#[ignore = "needs a GPU"]
fn a_changing_sheet_stays_over_the_one_at_its_place() {
    let run = |on: bool| {
        let _switches = switches(on);
        let mut app = app(true);
        let sheet = app.world_mut().resource_mut::<Assets<Mesh>>().add(Rectangle::new(3.0, 3.0));
        let mut changing = Vec::new();
        for (x, first) in [(-2.0, true), (2.0, false)] {
            for moves in [first, !first] {
                let base_color = if moves { Color::srgba(1.0, 0.1, 0.1, 0.6) } else { Color::srgba(0.1, 0.2, 1.0, 0.6) };
                let handle = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(nif_material(StandardMaterial { base_color, unlit: true, alpha_mode: AlphaMode::Blend, ..default() }));
                // Not quite as far as the other pair.
                let at = Transform::from_xyz(x, 0.0, x * 0.1);
                let e = app.world_mut().spawn((Mesh3d(sheet.clone()), MeshMaterial3d(handle.clone()), at)).id();
                if moves {
                    changing.push((e, handle));
                }
            }
        }
        eye(&mut app, Transform::from_xyz(0.0, 0.0, 9.0).looking_at(Vec3::ZERO, Vec3::Y));
        let mut out = Vec::new();
        for i in 0..40 {
            for (_, handle) in &changing {
                app.world_mut().resource_mut::<Assets<NifMaterial>>().get_mut(handle).unwrap().base.base_color.set_alpha(0.3 + 0.01 * i as f32);
            }
            app.update();
            if i >= 4 {
                let phases = app.sub_app(RenderApp).world().resource::<ViewSortedRenderPhases<Transparent3d>>();
                let order: Vec<bool> = phases.values().flat_map(|phase| phase.items.keys()).map(|(_, e)| changing.iter().any(|(c, _)| *c == e.id())).collect();
                assert_eq!(order, [false, true, false, true], "frame {i}");
                out.push(pixels(&app));
            }
        }
        out
    };
    assert_eq!(differing(&run(false), &run(true)), []);
}

/// 120 rigs of a flickering, a scrolling and a fading shape, half of them behind the camera.
#[test]
#[ignore = "a timing, and needs a GPU"]
fn measure_driven_rigs() {
    let modes = [("as before", false, false, false), ("rows in place", true, false, false), ("and unseen", true, true, false), ("and direct", true, true, true)];
    for round in 0..3 {
        for (name, values, unseen, direct) in modes {
            let _switches = switches(values);
            let mut app = app(true);
            play(&mut app);
            let mut settings = app.world_mut().resource_mut::<UnseenMaterials>();
            (settings.on, settings.direct) = (unseen, direct);
            let images = textures(&mut app);
            let panel = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::new(0.5, 0.5, 0.1));
            let mut clip = Clip::from_controllers(tracks(), Vec::new(), Vec::new());
            clip.stop = 6.0;
            let idle = Arc::new(clip.materials.clone());
            for i in 0..360usize {
                let shape = ["scroll", "flicker", "fade"][i % 3];
                let alpha_mode = if shape == "fade" { AlphaMode::Blend } else { AlphaMode::Opaque };
                let shared = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(nif_material(StandardMaterial { base_color_texture: Some(images[i % 6].clone()), alpha_mode, ..default() }));
                let z = if i % 2 == 0 { -9.0 } else { 9.0 };
                let at = Transform::from_xyz((i / 2 % 18) as f32 * 0.6 - 5.0, (i / 36) as f32 * 0.6 - 2.5, z);
                rig(&mut app, &clip, &idle, shape, panel.clone(), shared, at);
            }
            eye(&mut app, Transform::default());
            let mut start = Instant::now();
            for i in 0..360 {
                if i == 60 {
                    app.world_mut().resource_mut::<Posing>().1 = 0.0;
                    start = Instant::now();
                }
                app.world_mut().resource_mut::<Clock>().0 = i as f32 * 0.016;
                app.update();
            }
            let frame = start.elapsed().as_secs_f64() * 1000.0 / 300.0;
            let posing = app.world().resource::<Posing>().1 * 1e6 / 300.0;
            println!("round {round}, {name}: {frame:.3} ms a frame, {posing:.0} us of it in animate_rig_materials");
        }
    }
}

#[test]
#[ignore = "a timing, and needs a GPU"]
fn measure_value_changes() {
    for round in 0..3 {
        for on in [false, true] {
            let _switches = switches(on);
            let mut app = app(true);
            let images = textures(&mut app);
            let wall = wall::<NifMaterial>(&mut app, &images);
            for i in 0..60 {
                for (_, h) in wall.iter().take(60) {
                    app.world_mut().resource_mut::<Assets<NifMaterial>>().get_mut(h).unwrap().base.metallic = i as f32 / 60.0;
                }
                app.update();
            }
            let mut time = |changing: usize| {
                let start = Instant::now();
                for i in 0..400 {
                    for (_, h) in wall.iter().take(changing) {
                        app.world_mut().resource_mut::<Assets<NifMaterial>>().get_mut(h).unwrap().base.metallic = i as f32 / 400.0;
                    }
                    app.update();
                }
                start.elapsed().as_secs_f64() * 1000.0 / 400.0
            };
            let (none, sixty) = (time(0), time(60));
            println!("round {round}, new way {on}: {none:.3} ms a frame with no changes, {sixty:.3} ms with 60 materials changing");
        }
    }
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
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(i, (a, b))| (i, a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(a, b)| a != b).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}
