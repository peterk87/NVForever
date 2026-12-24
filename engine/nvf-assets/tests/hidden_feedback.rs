//! The occlusion culling's answers on the CPU (vendored bevy_pbr `nvf_hidden`): over a walk
//! through a town of walls, with turns, cuts, things that move, come and go, no mesh that is
//! on the screen is reported hidden for longer than the answers are late, and leaving hidden
//! transparent items out of the draws changes no pixel. Nor does it change one to use the
//! packed bins of an unchanged phase again (vendored bevy_render `nvf_keep_bins`). Needs a
//! GPU, so it runs on request:
//!
//! ```text
//! cargo test -p nvf-assets --test hidden_feedback -- --ignored --nocapture --test-threads 1
//! ```

use bevy::camera::RenderTarget;
use bevy::core_pipeline::prepass::nvf_late_draws::nvf_set_main_pass_draws_late;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::pbr::{nvf_set_answer_delay, nvf_set_transparent_parking, NvfHiddenMeshes, READING_FRAMES, SETTLED};
use bevy::prelude::*;
use bevy::render::batching::gpu_preprocessing::{nvf_set_hidden_feedback, nvf_set_keep_bins, NvfParkedItems, NVF_BIN_PACKS};
use bevy::render::occlusion_culling::OcclusionCulling;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, PollType, TexelCopyBufferInfo,
    TexelCopyBufferLayout, TextureFormat, TextureUsages,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderPlugin};
use bevy::window::ExitCondition;
use nvf_assets::NifMaterialPlugin;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, PoisonError};

const SIZE: UVec2 = UVec2::new(640, 360);
/// Frames before anything is compared, for the pipelines and the first pyramid.
const WARM_UP: usize = 12;
const FRAMES: usize = 420;
/// The camera is somewhere else at once in these frames.
const CUTS: [usize; 3] = [150, 210, 330];
/// The game's camera height and a brisk walk, in its units (70 to the metre).
const EYE: f32 = 120.0;
const WALK: f32 = 4.0;
/// Blocks of houses this far apart, with streets between them.
const BLOCK: f32 = 900.0;
const HOUSE: Vec3 = Vec3::new(520.0, 420.0, 520.0);

/// A shape's number, the same in every app of a test.
#[derive(Component, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Number(u32);

/// A shape that walks to and fro: from where, how far, and how many frames there and back.
#[derive(Component)]
struct Walker(Vec3, Vec3, f32);

/// A shape that is there in every other stretch of so many frames.
#[derive(Component, Clone)]
struct Comer(usize, Handle<Mesh>, Handle<StandardMaterial>, Transform);

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Default)]
struct Frame(usize);

/// What the scene is drawn for.
#[derive(Resource, Clone, Copy, PartialEq)]
enum Show {
    /// Every shape in a plain colour of its own, nothing blended and nothing culled: which are
    /// on the screen. `false`: without the see-through ones, which hide nothing in the game.
    Numbers(bool),
    /// As the game draws it: the see-through shapes blended, with the occlusion culling.
    Game,
}

/// By frame, the shapes the main world was told are hidden, with for how many answers.
#[derive(Resource, Default)]
struct Told(Vec<BTreeMap<Number, u32>>);

struct Random(u32);
impl Random {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1 << 24) as f32
    }
    fn within(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
}

fn app(show: Show) -> App {
    let mut app = App::new();
    app.add_plugins((
        DefaultPlugins
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
            .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::log::LogPlugin>()
            .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>(),
        NifMaterialPlugin,
    ))
    .insert_resource(ClearColor(Color::BLACK))
    .insert_resource(show)
    .init_resource::<Frame>()
    .init_resource::<Told>()
    .add_systems(Startup, scene)
    .add_systems(Update, (move_things, listen));
    app.finish();
    app.cleanup();
    app
}

/// The colour that stands for a shape's number.
fn colour_of(number: u32) -> Color {
    let part = |shift: u32| ((number >> shift & 31) * 8 + 4) as u8;
    Color::srgb_u8(part(0), part(5), part(10))
}

/// The number a pixel stands for; the ground and the sky are 0.
fn number_of(pixel: &[u8]) -> u32 {
    let part = |i: usize| u32::from(pixel[i]) / 8;
    part(0) | part(1) << 5 | part(2) << 10
}

/// Streets between houses, full of crates, panes of glass and signs, some behind the houses,
/// some in the open, some on the move, and some that come and go.
fn scene(
    mut commands: Commands,
    show: Res<Show>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut target = Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None);
    target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = images.add(target);
    commands.insert_resource(Target(target.clone()));

    let mut random = Random(7);
    let mut number = 0;
    let mut spawn = |commands: &mut Commands, mesh: Handle<Mesh>, at: Transform, glass: bool, how: usize| {
        number += 1;
        let base = StandardMaterial { base_color: colour_of(number), unlit: true, ..default() };
        let material = materials.add(match *show {
            Show::Game if glass => StandardMaterial {
                base_color: base.base_color.with_alpha(0.5),
                alpha_mode: AlphaMode::Blend,
                cull_mode: None,
                ..base
            },
            _ if glass => StandardMaterial { cull_mode: None, ..base },
            _ => base,
        });
        if glass && *show == Show::Numbers(false) {
            return;
        }
        let shape = (Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()), at);
        let mut e = commands.spawn(Number(number));
        match how {
            // Across the street and back.
            1 => e.insert((shape, Walker(at.translation, Vec3::X * 420.0, 160.0))),
            2 => e.insert((shape, Walker(at.translation, Vec3::Z * 420.0, 110.0))),
            // Here in every other stretch, so that slots change hands.
            3 => e.insert(Comer(9 + number as usize % 23, mesh, material, at)),
            _ => e.insert(shape),
        };
    };
    let house = meshes.add(Cuboid::from_size(HOUSE));
    // Several of each, so that some items join a draw and most need one of their own.
    let crates: Vec<_> = (0..4).map(|i| meshes.add(Cuboid::from_length(40.0 + 12.0 * i as f32))).collect();
    let panes: Vec<_> = (0..4).map(|i| meshes.add(Cuboid::new(70.0 + 9.0 * i as f32, 90.0, 4.0))).collect();
    for i in 0..49 {
        let block = Vec3::new((i % 7 - 3) as f32 * BLOCK, 0.0, (i / 7 - 3) as f32 * BLOCK);
        spawn(&mut commands, house.clone(), Transform::from_translation(block + Vec3::Y * HOUSE.y / 2.0), false, 0);
        for j in 0..14 {
            // Round the house, in the street.
            let side = random.within(300.0, 440.0) * if random.next() < 0.5 { -1.0 } else { 1.0 };
            let along = random.within(-440.0, 440.0);
            let (x, z) = if random.next() < 0.5 { (side, along) } else { (along, side) };
            let at = Transform::from_translation(block + Vec3::new(x, random.within(30.0, 200.0), z))
                .with_rotation(Quat::from_rotation_y(random.within(0.0, 3.1)));
            let glass = j % 2 == 0;
            let mesh = if glass { &panes } else { &crates }[(random.next() * 4.0) as usize % 4].clone();
            let how = match j { 0 | 1 => 1, 2 | 3 => 2, 4..=7 => 3, _ => 0 };
            spawn(&mut commands, mesh, at, glass, how);
        }
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(9000.0, 9000.0))),
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::BLACK, unlit: true, ..default() })),
    ));
    let mut eye = commands.spawn((
        Camera3d::default(),
        RenderTarget::Image(target.into()),
        Projection::from(PerspectiveProjection { near: 5.0, ..default() }),
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        DepthPrepass,
        camera(0),
    ));
    if *show == Show::Game {
        eye.insert(OcclusionCulling);
    }
}

/// Along a street, round its corners, along the next, looking about; elsewhere after a cut.
fn camera(frame: usize) -> Transform {
    let part = CUTS.iter().filter(|cut| frame >= **cut).count();
    let since = (frame - part.checked_sub(1).map_or(0, |i| CUTS[i])) as f32;
    // The streets run half a block beside the middles of the houses, and cross there.
    let start = [Vec2::new(-1.5, -1.9), Vec2::new(1.5, 0.1), Vec2::new(-0.5, 1.1), Vec2::new(0.5, -2.9)][part] * BLOCK;
    let on = since * WALK;
    let (at, heading) = if on < BLOCK * 0.4 {
        (start + Vec2::new(0.0, on), 0.0)
    } else {
        // Round a corner, closely, in a dozen frames.
        let turned = ((on - BLOCK * 0.4) / 50.0).min(1.0) * std::f32::consts::FRAC_PI_2;
        (start + Vec2::new(-(on - BLOCK * 0.4) * turned.sin(), BLOCK * 0.4), turned)
    };
    let look = heading + (since * 0.045).sin() * 0.7;
    let eye = Vec3::new(at.x, EYE + (since * 0.3).sin() * 3.0, at.y);
    Transform::from_translation(eye).looking_to(Vec3::new(-look.sin(), -0.05, look.cos()), Vec3::Y)
}

#[allow(clippy::type_complexity)]
fn move_things(
    mut commands: Commands,
    frame: Res<Frame>,
    mut eye: Query<&mut Transform, (With<Camera3d>, Without<Walker>)>,
    mut walkers: Query<(&Walker, &mut Transform), Without<Camera3d>>,
    comers: Query<(Entity, &Comer, &Number)>,
    mut here: Local<BTreeMap<Entity, Entity>>,
) {
    for mut at in &mut eye {
        *at = camera(frame.0);
    }
    for (Walker(from, way, frames), mut at) in &mut walkers {
        at.translation = from + way * (frame.0 as f32 / frames * std::f32::consts::TAU).sin() * 0.5;
    }
    for (e, Comer(stretch, mesh, material, at), number) in &comers {
        let wanted = frame.0 / stretch % 2 == 0;
        if wanted && !here.contains_key(&e) {
            let shape = (Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()), *at, Shown(*number));
            here.insert(e, commands.spawn(shape).id());
        } else if !wanted {
            if let Some(shape) = here.remove(&e) {
                commands.entity(shape).despawn();
            }
        }
    }
}

/// The shape a [`Comer`] stands for while it is there.
#[derive(Component)]
struct Shown(Number);

/// Notes what the main world is told, where the game's own systems ask.
fn listen(
    hidden: Option<Res<NvfHiddenMeshes>>,
    shapes: Query<(Entity, Option<&Number>, Option<&Shown>), With<Mesh3d>>,
    mut told: ResMut<Told>,
) {
    let Some(hidden) = hidden else { return };
    let hidden = hidden.read();
    told.0.push(
        shapes
            .iter()
            .filter_map(|(e, number, shown)| Some((*number.or(shown.map(|s| &s.0))?, hidden.readings(e))))
            .filter(|(_, readings)| *readings > 0)
            .collect(),
    );
}

fn step(app: &mut App, i: usize) {
    app.world_mut().resource_mut::<Frame>().0 = i.saturating_sub(WARM_UP);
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

/// By frame, the shapes on the screen with how many pixels of each.
fn on_screen(with_glass: bool) -> Vec<BTreeMap<Number, u32>> {
    nvf_set_hidden_feedback(false);
    let mut app = app(Show::Numbers(with_glass));
    let mut out = Vec::new();
    for i in 0..WARM_UP + FRAMES {
        step(&mut app, i);
        if i >= WARM_UP {
            let mut seen = BTreeMap::new();
            for pixel in pixels(&app).chunks_exact(4) {
                match number_of(pixel) {
                    0 => {}
                    number => *seen.entry(Number(number)).or_insert(0) += 1,
                }
            }
            out.push(seen);
        }
    }
    out
}

/// The switches are one for the process.
static SWITCH: Mutex<()> = Mutex::new(());

/// The heart of it: see the file's comment. An answer is taken in `delay` frames after its own
/// at the soonest, which is where a GPU that is behind puts it.
#[test]
#[ignore = "needs a GPU"]
fn nothing_on_the_screen_is_reported_hidden_beyond_the_delay() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let (bare, glazed) = (on_screen(false), on_screen(true));
    let seen = |frame: usize, number: Number| {
        let of = |shapes: &[BTreeMap<Number, u32>]| shapes[frame].get(&number).copied().unwrap_or(0);
        of(&bare).max(of(&glazed))
    };
    let shapes: std::collections::BTreeSet<Number> = bare.iter().chain(&glazed).flat_map(|f| f.keys().copied()).collect();
    assert!(shapes.len() > 200, "the walk sees something of the town: {} shapes", shapes.len());

    for late_prepass in [false, true] {
        for delay in [0, 3, READING_FRAMES - 1] {
            nvf_set_main_pass_draws_late(!late_prepass);
            nvf_set_hidden_feedback(true);
            nvf_set_answer_delay(delay);
            let mut app = app(Show::Game);
            for i in 0..WARM_UP + FRAMES {
                step(&mut app, i);
                pixels(&app);
            }
            let told = std::mem::take(&mut app.world_mut().resource_mut::<Told>().0);
            let told = &told[told.len() - FRAMES..];

            // The frames a shape was told hidden while it was on the screen, by how many
            // frames it had been there.
            let (mut by_age, mut hidden, mut on, mut worst) = (vec![0; 16], 0, 0, 0);
            for frame in 0..FRAMES {
                on += shapes.iter().filter(|n| seen(frame, **n) > 0).count();
                for (number, readings) in &told[frame] {
                    hidden += usize::from(*readings >= SETTLED);
                    if seen(frame, *number) == 0 {
                        continue;
                    }
                    let age = (0..=frame).rev().take_while(|f| seen(*f, *number) > 0).count();
                    by_age[age.min(15)] += 1;
                    worst = worst.max(seen(frame, *number));
                    // The answer in hand is at most `READING_FRAMES` old, and is the truth of
                    // its own frame: a shape that was on the screen then is not in it.
                    assert!(
                        age <= READING_FRAMES as usize,
                        "frame {frame}: {number:?} is told hidden for {readings} answers, and has been on the screen for {age} frames"
                    );
                }
            }
            println!(
                "answers {delay} frames late, late prepass {late_prepass}: {:.0} shapes on the screen and {:.0} told hidden a frame; told hidden though on the screen, by frames there: {by_age:?}, {worst} pixels at most",
                on as f64 / FRAMES as f64,
                hidden as f64 / FRAMES as f64
            );
            assert!(hidden > FRAMES * 40, "the answers come: {hidden}");
            // After a cut everything is seen, once the main world has noticed (the camera's
            // place is worked out after its systems ran).
            for cut in CUTS {
                // An answer taken after the cut may already be there.
                let told = &told[cut + 1];
                assert!(told.values().all(|readings| *readings == 1 && delay == 0), "the frame after the cut at {cut}: {told:?}");
            }
        }
    }
    nvf_set_answer_delay(0);
    nvf_set_hidden_feedback(false);
    nvf_set_main_pass_draws_late(false);
}

/// The game's frames, with the see-through items left out of the draws or not, and how many
/// a frame were.
fn game(parking: bool, delay: u32) -> (Vec<Vec<u8>>, f64, f64) {
    nvf_set_main_pass_draws_late(true);
    nvf_set_hidden_feedback(true);
    nvf_set_answer_delay(delay);
    nvf_set_transparent_parking(parking);
    let mut app = app(Show::Game);
    let mut out = Vec::new();
    for i in 0..WARM_UP + FRAMES {
        step(&mut app, i);
        let frame = pixels(&app);
        if i >= WARM_UP {
            out.push(frame);
        }
    }
    let parked = app.sub_app(RenderApp).world().resource::<NvfParkedItems>();
    let frames = (WARM_UP + FRAMES) as f64;
    let left_out = parked.left_out.load(Ordering::Relaxed) as f64 / frames;
    let looked_at = parked.looked_at.load(Ordering::Relaxed) as f64 / frames;
    nvf_set_transparent_parking(true);
    nvf_set_answer_delay(0);
    nvf_set_hidden_feedback(false);
    nvf_set_main_pass_draws_late(false);
    (out, left_out, looked_at)
}

/// The frames that differ, with how many pixels.
fn differing(a: &[Vec<u8>], b: &[Vec<u8>]) -> Vec<(usize, usize)> {
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(i, (a, b))| (i, a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| a != b).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}

#[test]
#[ignore = "needs a GPU"]
fn leaving_out_hidden_transparent_items_changes_no_picture() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let (all, none, _) = game(false, 0);
    assert_eq!(none, 0.0);
    let (again, ..) = game(false, 0);
    assert_eq!(differing(&all, &again), [], "the scene draws the same twice");
    for delay in [0, 3, READING_FRAMES - 1] {
        let (parked, left_out, items) = game(true, delay);
        let late = differing(&all, &parked);
        println!("answers {delay} frames late: {left_out:.0} of {items:.0} items a frame left out; frames that differ: {late:?}");
        assert!(left_out > 10.0, "hidden items are left out: {left_out} of {items}");
        assert_eq!(late, [], "answers {delay} frames late");
    }
}

/// The bins change here in most frames (the camera turns, shapes come and go) and stay in
/// some. In a debug build every table used again is compared with the bins as well.
#[test]
#[ignore = "needs a GPU"]
fn using_packed_bins_again_changes_no_picture() {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let packs = || NVF_BIN_PACKS.each_ref().map(|n| n.load(Ordering::Relaxed));
    let mut drawn = Vec::new();
    for keep in [false, true] {
        nvf_set_keep_bins(keep);
        let before = packs();
        drawn.push(game(true, 0).0);
        let [again, anew] = [0, 1].map(|i| packs()[i] - before[i]);
        println!("keeping {keep}: {again} packed tables used again, {anew} packed anew");
        assert_eq!(again > 0, keep, "{again} used again, {anew} packed anew");
    }
    nvf_set_keep_bins(true);
    assert_eq!(differing(&drawn[0], &drawn[1]), []);
}
