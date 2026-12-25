//! Grass: plants generated on the landscape textures that name grass types (LTEX GNAM →
//! GRAS), not placed by references. Where they stand is `fnv_world::grass::place`; this
//! module draws them, per cell quadrant and grass type, with grass.wesl, which sways the
//! plants in the wind and lowers them into the ground beyond the grass distance.
//! Facts, sources and confidence tags: docs/spec-notes/grass.md.
//!
//! Two ways of drawing, one shader (grass.wesl):
//!
//! - **Instanced** (the default, [`GrassInstancedMaterial`]): each plant is one 48-byte
//!   record ([`plant_record`]: its spot, ground normal, turn, scales, shade, whether it leans
//!   with the slope), and the model's vertices are on the GPU once per shape (`proto`, one
//!   record a vertex). A chunk of up to 256 plants of one shape is drawn with a shared index
//!   mesh made for a bucket of 16, 32, 64, 128 or 256 plants ([`bucket_mesh`]), whose only
//!   vertex attribute ([`ATTRIBUTE_GRASS_VERTEX`]) names the plant within the chunk and the
//!   model vertex. The chunk's `MeshTag` is where its block of records starts in the shape's
//!   instance buffer ([`RecordPool`]); the vertex shader reads the record and the model vertex
//!   and does what the merged meshes did on the CPU. A block goes back to its pool when the
//!   chunk's entity goes ([`GrassChunk`]'s remove hook). [design] With high-poly grass
//!   replacers (500 and more vertices a tuft) the merged meshes held tens of millions of
//!   vertices and gigabytes of GPU memory; this keeps a plant at 48 bytes.
//! - **Merged** ([`GrassMaterial`]): every plant's copy of the shape merged into one mesh per
//!   cell quadrant and grass type ([`merged_mesh`]). Kept for devices that cannot read two
//!   more storage buffers in the vertex stage or run on a GL backend ([`GrassPath`], decided
//!   once at the start and logged), for a shape of more than 65,535 vertices (that shape
//!   only), and under the test aid `NVF_GRASS_MERGED=1` (the whole run: to compare the two).
//!
//! Grass fires (`nvf_play::grass_fire`, docs/design/grass-fire.md): the patches each
//! cell's plants stand on are the fires' fuel ([`GrassCtx::spawn`]), and every grass
//! material reads the fires' burn map ([`GrassBurn`]), which blackens and then sinks the
//! plants of the patches that burn (grass.wesl, "Burning").

use crate::fade::CellFade;
use crate::world::{bevy_to_game, WorldData};
use bevy::asset::{embedded_asset, RenderAssetUsages};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{NoAutoAabb, RenderLayers};
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::system::SystemParam;
use bevy::ecs::world::DeferredWorld;
use bevy::light::{NotShadowCaster, NvfDirectionalShadowOnly};
use bevy::math::Affine3A;
use bevy::mesh::{Indices, MeshTag, MeshVertexAttribute, MeshVertexBufferLayoutRef, PrimitiveTopology, VertexFormat};
use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MeshPipelineKey};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError};
use bevy::render::renderer::{RenderAdapter, RenderDevice};
use bevy::render::storage::ShaderBuffer;
use bevy::shader::{ShaderDefVal, ShaderRef};
use bevy::tasks::{futures::check_ready, Task};
use fnv_nif::scene::{mesh_data, scene_objects, Decoded, SceneObject};
use fnv_nif::NifFile;
use fnv_world::grass::{load_grass, place_on, texture_grasses, Grass, GrassSettings, Plant};
use fnv_world::land::{load_land, Land, LandParts};
use fnv_world::land_surface::Surface;
use fnv_world::CELL_SIZE;
use nvf_assets::model::ModelCtx;
use nvf_play::grass_fire::GrassFires;
use std::ops::Range;
use std::sync::Arc;

pub type GrassMaterial = ExtendedMaterial<StandardMaterial, GrassSway>;
pub type GrassInstancedMaterial = ExtendedMaterial<StandardMaterial, GrassInstanced>;

/// Render layer for grass chunks: seen by the main, scope, and JIP extra cameras and lit/cast
/// by the sun, omitted from the water `ReflectionCamera` when `NVF_REFLECTION_LIGHT` is on.
pub const GRASS_LAYER: usize = 34;

const SHADER: &str = "embedded://nvforever/grass.wesl";

/// How far a vertex with sway weight 1 moves at no wind and at full wind (game units):
/// the game's `[Grass] fGrassWindMagnitudeMin` and `fGrassWindMagnitudeMax` [documented:
/// `Fallout_default.ini`; hypothesis: what they scale, grass.md §5].
const WIND_MAGNITUDE: (f32, f32) = (5.0, 125.0);

/// The plants a chunk's block of instance records holds, smallest first: a chunk takes the
/// smallest that fits it, and a group of more plants than the largest is split ([`split`])
/// [design: powers of two, so a block wastes at most half its records and a shape needs
/// five index meshes].
const BUCKETS: [usize; 5] = [16, 32, 64, 128, 256];

/// The floats of one record (a plant's, or a model vertex's): three `vec4<f32>`.
const RECORD_FLOATS: usize = 12;
type Record = [f32; RECORD_FLOATS];
const RECORD_BYTES: usize = RECORD_FLOATS * 4;

/// The fewest records an instance buffer holds; it grows by doubling [design].
const MIN_RECORDS: usize = 256;

/// The most vertices of a shape drawn instanced: the bucket meshes' attribute keeps the
/// model vertex in 16 bits ([`ATTRIBUTE_GRASS_VERTEX`]).
const MAX_INSTANCED_VERTICES: usize = 65_535;

/// The storage buffers a shader stage must be able to read for the instanced path: Bevy's
/// own in the vertex stage (the meshes' input, the visibility ranges, and what else a view
/// binds there) and the two of [`GrassInstanced`] [design: wgpu's default limit, which the
/// D3D12, Vulkan and Metal adapters give; downlevel devices that give fewer keep the merged
/// path].
const VERTEX_STORAGE_NEEDED: u32 = 8;

const INSTANCES_LABEL: &str = "grass instances";
const PROTO_LABEL: &str = "grass model vertices";

/// The one vertex attribute of the instanced path's bucket meshes: `(plant << 16) | vertex`,
/// the plant's place within its chunk's block and the model vertex (grass.wesl
/// `GrassVertex`).
pub const ATTRIBUTE_GRASS_VERTEX: MeshVertexAttribute = MeshVertexAttribute::new("Grass_Vertex", 0x4E56_4647_7261_7376, VertexFormat::Uint32);

/// The `GrassParams` uniform of grass.wesl.
#[derive(Clone, Copy, Debug, Default, ShaderType, Reflect)]
pub struct GrassParams {
    /// xyz: wind direction (Bevy world space, horizontal, unit); w: how far a vertex with
    /// sway weight 1 moves (game units).
    pub wind: Vec4,
    /// x: wave angular speed (rad/s); y: distance at which the grass starts to go; z:
    /// distance over which it goes (game units); w: the shape's tuft height before the plant's
    /// scale (game units), for the canopy's root shading (grass.wesl `NVF_CANOPY`).
    pub motion: Vec4,
    /// x: factor on the ambient light; y: factor on every other light (the sun).
    pub light: Vec4,
    /// Parameters before the most recent change; used only on that rendered frame.
    pub previous_wind: Vec4,
    pub previous_motion: Vec4,
    /// x: rendered frame of the change (FrameCount increments in Last).
    pub change_frame: UVec4,
    /// x: the shape's reach from its foot across (game units, before the plant's scale, at
    /// least 4), for the instanced path's tuft normals (grass.wesl `GRASS_TUFT_NORMALS`);
    /// yzw unused.
    pub shape: Vec4,
}

/// The extension part of [`GrassMaterial`]: the vertex shader of the main pass and the
/// prepass (so the depth matches), and the main pass's fragment shader, which softens
/// the strands' cut-out edges where the view is multisampled (grass.wesl, "Edges").
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct GrassSway {
    #[uniform(100)]
    pub params: GrassParams,
    /// The grass fires' burn map ([`GrassBurn`]), read by the vertex and fragment shaders.
    #[texture(101)]
    pub burn: Handle<Image>,
}

/// The extension part of [`GrassInstancedMaterial`]: as [`GrassSway`], with the shape's
/// model vertices and its plants' records, which the vertex shader reads (grass.wesl
/// `GRASS_INSTANCED`).
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct GrassInstanced {
    #[uniform(100)]
    pub params: GrassParams,
    #[texture(101)]
    pub burn: Handle<Image>,
    /// One record a model vertex ([`proto_records`]), written once.
    #[storage(102, read_only, visibility(vertex))]
    pub proto: Handle<ShaderBuffer>,
    /// One record a plant ([`plant_record`]), in blocks ([`RecordPool`]).
    #[storage(103, read_only, visibility(vertex))]
    pub instances: Handle<ShaderBuffer>,
}

/// The grass fires' burn map as a texture: one texel per patch, wrapping
/// (`nvf_play::grass_fire`, module notes), copied from the fires when it changes
/// (`crate::grass_fire_fx`). All zero (nothing burnt) without fires.
#[derive(Resource)]
pub struct GrassBurn(pub Handle<Image>);

impl FromWorld for GrassBurn {
    fn from_world(world: &mut World) -> Self {
        use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
        let n = nvf_play::grass_fire::MAP as u32;
        let image = Image::new_fill(Extent3d { width: n, height: n, depth_or_array_layers: 1 }, TextureDimension::D2, &[0], TextureFormat::R8Unorm, RenderAssetUsages::default());
        GrassBurn(world.resource_mut::<Assets<Image>>().add(image))
    }
}

/// Whether grass takes the ambient occlusion in the lighting (ssao_lighting.rs) where
/// bevy_pbr's rule gives it the def (it writes depth, in the prepass with its coverage). On by
/// default; the switch to leave the swaying blades out if their shimmer in shade outweighs
/// the darker roots in pictures [engineering choice, #2897 stage two plan §4].
const GRASS_READS_AMBIENT_OCCLUSION: bool = true;

/// The pipeline changes both grass materials make: fades, canopy, edges, depth test.
fn specialize_grass(descriptor: &mut RenderPipelineDescriptor, mesh_key: MeshPipelineKey) {
    // Grass fades in and out with its cell (fade.rs).
    nvf_assets::fade_prepass(descriptor, mesh_key);
    nvf_assets::enable_foliage_canopy(descriptor);
    if nvf_assets::authored::physical_pbr()
        && nvf_assets::authored::sss_enabled()
        && !descriptor.vertex.shader_defs.contains(&"PREPASS_PIPELINE".into())
    {
        if let Some(fragment) = descriptor.fragment.as_mut() {
            if !fragment.shader_defs.contains(&"NVF_FOLIAGE_SSS".into()) {
                fragment.shader_defs.push("NVF_FOLIAGE_SSS".into());
            }
        }
    }
    if !GRASS_READS_AMBIENT_OCCLUSION {
        nvf_assets::ambient_occlusion_opt_out(descriptor);
    }
    // A multisampled view with a depth-only prepass: the prepass writes the share of
    // the pixel's samples each blade covers, and the main pass tests depth for
    // equality (nvf_assets `grass_edges`).
    if nvf_assets::grass_edges(descriptor, mesh_key) {
        return;
    }
    // Main pass of any other multisampled view: the fragment's alpha is the share of
    // the pixel's samples it covers.
    let prepass = descriptor.vertex.shader_defs.contains(&"PREPASS_PIPELINE".into());
    if !prepass && descriptor.multisample.count > 1 {
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader_defs.push("GRASS_COVERAGE".into());
            descriptor.multisample.alpha_to_coverage_enabled = true;
        }
    }
    // Without multisampling both passes test the alpha at the cutoff: the main pass
    // tests depth for equality with the prepass (left alone with alpha to coverage).
    nvf_assets::depth_equal(descriptor, mesh_key);
}

fn push_def(defs: &mut Vec<ShaderDefVal>, def: &'static str) {
    let def = ShaderDefVal::from(def);
    if !defs.contains(&def) {
        defs.push(def);
    }
}

/// The shader defs of the instanced path's pipelines (main pass, prepasses, shadows), to its
/// vertex and fragment stages: `GRASS_INSTANCED`, `GRASS_TUFT_NORMALS` where the merged path
/// gives the plants tuft normals (Physical lighting, [`merged_mesh`]), and the defs bevy_pbr
/// would have pushed for the merged meshes' attributes (POSITION, NORMAL, UV_0, UV_1, COLOR:
/// bevy_pbr render/mesh.rs `MeshPipeline::specialize`; prepass/mod.rs
/// `PrepassPipeline::specialize` pushes `VERTEX_NORMALS` only in a normal or deferred
/// prepass), so `VertexOutput` (forward_io.wesl, prepass/io.wesl) has the same fields between
/// the vertex and fragment stages in every pass as on the merged path.
fn instanced_defs(prepass: bool, normals_in_prepass: bool, tuft_normals: bool) -> Vec<&'static str> {
    let mut defs = vec!["GRASS_INSTANCED", "VERTEX_POSITIONS", "VERTEX_UVS", "VERTEX_UVS_A", "VERTEX_UVS_B", "VERTEX_COLORS"];
    if !prepass || normals_in_prepass {
        defs.push("VERTEX_NORMALS");
    }
    if tuft_normals {
        defs.push("GRASS_TUFT_NORMALS");
    }
    defs
}

/// The instanced path's vertex input and defs ([`instanced_defs`]); before
/// [`specialize_grass`], so a fragment stage it makes from the vertex stage's defs has them.
fn specialize_instanced(descriptor: &mut RenderPipelineDescriptor, layout: &MeshVertexBufferLayoutRef) -> Result<(), SpecializedMeshPipelineError> {
    descriptor.vertex.buffers = vec![layout.0.get_layout(&[ATTRIBUTE_GRASS_VERTEX.at_shader_location(0)])?];
    let has = |d: &'static str| descriptor.vertex.shader_defs.contains(&ShaderDefVal::from(d));
    let defs = instanced_defs(has("PREPASS_PIPELINE"), has("NORMAL_PREPASS_OR_DEFERRED_PREPASS"), nvf_assets::authored::physical_pbr());
    for def in defs {
        push_def(&mut descriptor.vertex.shader_defs, def);
        if let Some(fragment) = descriptor.fragment.as_mut() {
            push_def(&mut fragment.shader_defs, def);
        }
    }
    Ok(())
}

impl MaterialExtension for GrassSway {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn prepass_vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
    fn specialize(
        _: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        specialize_grass(descriptor, key.mesh_key);
        Ok(())
    }
}

impl MaterialExtension for GrassInstanced {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn prepass_vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
    fn specialize(
        _: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        specialize_instanced(descriptor, layout)?;
        specialize_grass(descriptor, key.mesh_key);
        // A fragment stage made after the defs were pushed (the fade's prepass fragment)
        // takes them too.
        if let Some(fragment) = descriptor.fragment.as_mut() {
            for def in instanced_defs(
                descriptor.vertex.shader_defs.contains(&"PREPASS_PIPELINE".into()),
                descriptor.vertex.shader_defs.contains(&"NORMAL_PREPASS_OR_DEFERRED_PREPASS".into()),
                nvf_assets::authored::physical_pbr(),
            ) {
                push_def(&mut fragment.shader_defs, def);
            }
        }
        Ok(())
    }
}

/// Grass settings from the command line.
#[derive(Resource, Clone, Copy, Debug)]
pub struct GrassConfig {
    /// Grass grows and is drawn (`--no-grass`; the settings page switches it while the
    /// game runs: off hides what has grown and grows none on the cells loaded from then
    /// on, on shows it again and grows what those cells are owed, [`GrassOwed`]).
    pub enabled: bool,
    /// Grass is fully drawn up to this distance from the camera (the game's
    /// `fGrassStartFadeDistance`) and gone `fade_range` further (`fGrassFadeRange`).
    pub fade_start: f32,
    pub fade_range: f32,
    /// Factors on the ambient light and on the sun's light for grass (grass.md §5).
    pub light: (f32, f32),
    pub generate: GrassSettings,
}

/// Which way grass is drawn in this run (module notes), decided once at the start
/// ([`choose_path`]). Merged until then.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrassPath {
    pub instanced: bool,
}

/// Whether the instanced path can run: `Err` says why not. `merged_aid`: the test aid
/// `NVF_GRASS_MERGED=1`; `gl`: a GL backend; `vertex_storage`: the adapter reads storage
/// buffers in vertex shaders (wgpu `DownlevelFlags::VERTEX_STORAGE`); `storage_per_stage`:
/// the device's `max_storage_buffers_per_shader_stage`.
fn instanced_check(merged_aid: bool, gl: bool, vertex_storage: bool, storage_per_stage: u32) -> Result<(), &'static str> {
    if merged_aid {
        Err("test aid NVF_GRASS_MERGED=1")
    } else if gl {
        Err("GL backend")
    } else if !vertex_storage {
        Err("no storage buffers in vertex shaders")
    } else if storage_per_stage < VERTEX_STORAGE_NEEDED {
        Err("too few storage buffers a shader stage")
    } else {
        Ok(())
    }
}

/// Decide [`GrassPath`] from the test aid and the device, and log it.
fn choose_path(mut path: ResMut<GrassPath>, device: Option<Res<RenderDevice>>, adapter: Option<Res<RenderAdapter>>) {
    let aid = std::env::var("NVF_GRASS_MERGED").is_ok_and(|v| v.trim() == "1");
    let chosen = match (device, adapter) {
        (Some(device), Some(adapter)) => instanced_check(
            aid,
            adapter.get_info().backend == wgpu::Backend::Gl,
            adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::VERTEX_STORAGE),
            device.limits().max_storage_buffers_per_shader_stage,
        ),
        _ if aid => Err("test aid NVF_GRASS_MERGED=1"),
        _ => Err("no render device"),
    };
    match chosen {
        Ok(()) => info!("grass: instanced ({RECORD_BYTES} bytes a plant, each model's vertices on the GPU once)"),
        Err(why) => info!("grass: merged meshes ({why})"),
    }
    path.instanced = chosen.is_ok();
}

/// How a shape is drawn ([`GrassPath`], and its size).
enum ShapeDraw {
    Merged(Handle<GrassMaterial>),
    Instanced(InstancedShape),
}

/// An instanced shape's material and instance buffer; its records' pool and bucket meshes
/// are in [`GrassCache`] ([`ShapeGpu`]).
struct InstancedShape {
    material: Handle<GrassInstancedMaterial>,
    instances: Handle<ShaderBuffer>,
}

/// One shape of a grass model, kept on the CPU: the merged path gives every plant a
/// transformed copy; the instanced path bounds the plants with it.
struct GrassShape {
    positions: Vec<Vec3>,
    /// The tallest vertex above the shape's foot (game units, at least 6).
    max_height: f32,
    /// How far the vertices reach from the foot across (game units), and their lowest and
    /// highest z: the plants' bounds on the instanced path ([`plant_bounds`]).
    foot_radius: f32,
    low: f32,
    high: f32,
    uvs: Vec<[f32; 2]>,
    /// Vertex colours (linear); the alpha is the sway weight.
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
    draw: ShapeDraw,
}

/// A shape's reach across and its lowest and highest z ([`GrassShape`]).
fn extent(positions: &[Vec3]) -> (f32, f32, f32) {
    let radius = positions.iter().fold(0.0f32, |m, p| m.max(Vec2::new(p.x, p.y).length()));
    let low = positions.iter().fold(f32::MAX, |m, p| m.min(p.z));
    let high = positions.iter().fold(f32::MIN, |m, p| m.max(p.z));
    (radius, low.min(high), high)
}

struct GrassModel {
    shapes: Vec<GrassShape>,
}

/// The pool of one instanced shape's plant records, on the CPU (uploaded by
/// [`upload_instances`]). Blocks are handed out by bucket ([`BUCKETS`]): a freed block goes to
/// its bucket's free list and is taken again first; else the pool grows at its end.
#[derive(Default)]
struct RecordPool {
    /// The whole buffer: the blocks, then unused records up to a power of two.
    records: Vec<Record>,
    /// Where the next new block starts.
    end: usize,
    /// Freed blocks' offsets, by bucket.
    free: [Vec<u32>; BUCKETS.len()],
    /// Plants held in records.
    plants: usize,
    /// The records changed since the last upload.
    dirty: bool,
}

impl RecordPool {
    /// A block of bucket `bucket` holding `plants` (and "no plant" records after them):
    /// its offset in records.
    fn allocate(&mut self, bucket: usize, plants: &[Record]) -> u32 {
        let size = BUCKETS[bucket];
        let n = plants.len().min(size);
        let offset = match self.free[bucket].pop() {
            Some(o) => o as usize,
            None => {
                let o = self.end;
                self.end += size;
                if self.end > self.records.len() {
                    self.records.resize(self.end.next_power_of_two().max(MIN_RECORDS), [0.0; RECORD_FLOATS]);
                }
                o
            }
        };
        let block = &mut self.records[offset..offset + size];
        block[..n].copy_from_slice(&plants[..n]);
        block[n..].fill([0.0; RECORD_FLOATS]);
        self.plants += n;
        self.dirty = true;
        offset as u32
    }

    /// Give a block back ([`GrassChunk`]'s remove hook).
    fn release(&mut self, bucket: usize, offset: u32, plants: u32) {
        self.free[bucket].push(offset);
        self.plants = self.plants.saturating_sub(plants as usize);
    }
}

/// The GPU side of an instanced shape that has plants: its records' pool and the bucket
/// meshes made so far.
struct ShapeGpu {
    instances: Handle<ShaderBuffer>,
    pool: RecordPool,
    buckets: [Option<Handle<Mesh>>; BUCKETS.len()],
    /// Bytes of the bucket meshes made and of the model's vertex records.
    mesh_bytes: usize,
}

impl ShapeGpu {
    fn new(instances: Handle<ShaderBuffer>, vertices: usize) -> Self {
        Self { instances, pool: RecordPool::default(), buckets: Default::default(), mesh_bytes: vertices * RECORD_BYTES }
    }

    /// The shape's index mesh for bucket `bucket`, made on first use.
    fn bucket(&mut self, bucket: usize, shape: &GrassShape, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        if let Some(h) = &self.buckets[bucket] {
            return h.clone();
        }
        let plants = BUCKETS[bucket];
        let h = meshes.add(bucket_mesh(shape.positions.len(), &shape.indices, plants));
        self.mesh_bytes += plants * (shape.positions.len() + shape.indices.len()) * 4;
        self.buckets[bucket] = Some(h.clone());
        h
    }
}

/// Grass types, the textures that grow them and their models, loaded on first use.
#[derive(Resource, Default)]
pub struct GrassCache {
    types: Vec<Grass>,
    by_form: HashMap<u32, Option<usize>>,
    /// LTEX FormID → indices into `types`.
    texture_types: TextureTypes,
    /// Per index into `types`; `None` remembers a failure.
    models: HashMap<usize, Option<Arc<GrassModel>>>,
    /// The instanced shapes' records and bucket meshes, by (index into `types`, shape).
    instanced: HashMap<(usize, usize), ShapeGpu>,
    /// Plants in the loaded cells, and those of them near enough to be drawn.
    pub plants: usize,
    pub plants_in_range: usize,
    /// Plants generated since the start, and the time spent placing them and building
    /// their meshes (part of the cells' loading time).
    pub plants_generated: usize,
    pub build_ms: f64,
}

impl GrassCache {
    /// Grass models made (the stress census).
    pub fn models(&self) -> usize {
        self.models.values().flatten().count()
    }

    pub fn describe(&self) -> String {
        let mut s = format!("grass {} plants ({} in range, {} types)", self.plants, self.plants_in_range, self.models.values().flatten().count());
        if !self.instanced.is_empty() {
            let held: usize = self.instanced.values().map(|g| g.pool.plants).sum();
            let records: usize = self.instanced.values().map(|g| g.pool.records.len() * RECORD_BYTES).sum();
            let meshes: usize = self.instanced.values().map(|g| g.mesh_bytes).sum();
            let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
            s += &format!(", instanced: {held} plants in records, {:.1} MB instance buffers, {:.1} MB bucket meshes and model vertices", mb(records), mb(meshes));
        }
        s
    }
}

/// The block of instance records an instanced chunk draws ([`RecordPool`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    kind: usize,
    shape: usize,
    offset: u32,
    bucket: usize,
    plants: u32,
}

/// A grass mesh: the plants of one type in one quadrant of a cell (on the instanced path, up
/// to 256 of them, [`split`]). Where it casts shadows
/// (Physical lighting, [`GrassCtx::take_in`]) it casts them for the sun and the moon only:
/// never for a lamp or the flashlight, with the lamp grid on or off (bevy_light
/// `NvfDirectionalShadowOnly`, engine/vendor/README.md "directional shadow only"), nor for
/// the first-person arms' shade light (player_body.rs `near_shade_casters`) [design, #6075].
#[derive(Component)]
#[require(NvfDirectionalShadowOnly)]
#[component(on_remove = release_block)]
pub struct GrassChunk {
    /// Centre (game space, world) and radius of its bounds.
    centre: Vec3,
    radius: f32,
    plants: u32,
    /// On the instanced path, its records; given back when it goes.
    block: Option<Block>,
}

#[cfg(test)]
impl GrassChunk {
    pub(crate) fn test_stub() -> Self {
        Self { centre: Vec3::ZERO, radius: 1.0, plants: 1, block: None }
    }
}

/// A chunk's entity went (with its cell): its block of records goes back to its pool.
fn release_block(mut world: DeferredWorld, ctx: HookContext) {
    let Some(block) = world.get::<GrassChunk>(ctx.entity).and_then(|c| c.block) else { return };
    if let Some(mut cache) = world.get_resource_mut::<GrassCache>() {
        if let Some(gpu) = cache.instanced.get_mut(&(block.kind, block.shape)) {
            gpu.pool.release(block.bucket, block.offset, block.plants);
        }
    }
}

/// On a cell whose grass was not grown because grass was switched off: what growing it
/// takes, once grass is switched on ([`grow_owed`]).
#[derive(Component, Clone, Copy, Debug)]
pub struct GrassOwed {
    land: u32,
    grid: (i32, i32),
    water: Option<f32>,
}

#[derive(SystemParam)]
pub struct GrassCtx<'w> {
    config: Res<'w, GrassConfig>,
    cache: ResMut<'w, GrassCache>,
    materials: ResMut<'w, Assets<GrassMaterial>>,
    instanced_materials: ResMut<'w, Assets<GrassInstancedMaterial>>,
    /// Takes the instanced shapes' new buffers: `Assets<ShaderBuffer>` is the water's in
    /// the systems that take both (world.rs `stream`).
    buffers: ResMut<'w, GrassBuffers>,
    path: Res<'w, GrassPath>,
    burn: Res<'w, GrassBurn>,
    fires: Option<ResMut<'w, GrassFires>>,
}

pub struct GrassPlugin(pub GrassConfig);

impl Plugin for GrassPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "grass.wesl");
        app.add_plugins(MaterialPlugin::<GrassMaterial>::default())
            .add_plugins(MaterialPlugin::<GrassInstancedMaterial>::default())
            .insert_resource(self.0)
            .init_resource::<GrassCache>()
            .init_resource::<GrassBurn>()
            .init_resource::<GrassPath>()
            .init_resource::<GrassBuffers>()
            .add_systems(Startup, choose_path)
            .add_systems(Update, (wind.after(crate::sky::update_sky), cull.after(crate::world::stream)))
            // Before the fades are applied, so the new meshes get their cell's range.
            .add_systems(Update, grow_owed.after(crate::world::stream).before(crate::fade::fade_cells).before(cull))
            // Once the frame's cells are in.
            .add_systems(PostUpdate, upload_instances);
    }
}

/// Waves per minute (GRAS wave period [documented: Construction Set wiki; hypothesis:
/// real minutes, grass.md §5]) as an angular speed in rad/s.
fn wave_speed(wave_period: f32) -> f32 {
    std::f32::consts::TAU * wave_period.max(0.0) / 60.0
}

/// How far a vertex with sway weight 1 moves for a wind strength of 0-1.
fn wind_magnitude(strength: f32) -> f32 {
    WIND_MAGNITUDE.0 + (WIND_MAGNITUDE.1 - WIND_MAGNITUDE.0) * strength.clamp(0.0, 1.0)
}

/// Whether a material's parameters lag the wind or the distances.
fn stale(p: &GrassParams, wind: Vec4, fade: Vec2) -> bool {
    p.wind != wind || p.motion.yz() != fade
}

/// Give a material's parameters the wind and the distances, keeping the old ones for the
/// motion vectors of the frame of the change.
fn retune(p: &mut GrassParams, wind: Vec4, fade: Vec2, frame: u32) {
    p.previous_wind = p.wind;
    p.previous_motion = p.motion;
    p.change_frame.x = frame.wrapping_add(1);
    p.wind = wind;
    p.motion.y = fade.x;
    p.motion.z = fade.y;
}

/// Give every grass material the weather's wind, as the trees get it (tree.rs `wind`),
/// and the distances it goes at (the settings page's grass distance,
/// `draw_distance.rs`): materials are only touched when these or the set of materials
/// change.
fn wind(
    sky: Res<crate::sky::SkyState>,
    config: Res<GrassConfig>,
    cache: Res<GrassCache>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut materials: ResMut<Assets<GrassMaterial>>,
    mut instanced: ResMut<Assets<GrassInstancedMaterial>>,
    mut last: Local<(Vec4, Vec2, usize)>,
) {
    let dir = crate::tree::wind_vector(&sky);
    let wind = dir.truncate().extend(wind_magnitude(dir.w));
    let fade = Vec2::new(config.fade_start, config.fade_range.max(1.0));
    let built = cache.models.len();
    if *last == (wind, fade, built) {
        return;
    }
    *last = (wind, fade, built);
    for s in cache.models.values().flatten().flat_map(|m| &m.shapes) {
        // Read first: taking the asset mutably marks it changed.
        match &s.draw {
            ShapeDraw::Merged(h) => {
                if materials.get(h).is_some_and(|m| stale(&m.extension.params, wind, fade)) {
                    if let Some(mut m) = materials.get_mut(h) {
                        retune(&mut m.extension.params, wind, fade, frame.0);
                    }
                }
            }
            ShapeDraw::Instanced(i) => {
                if instanced.get(&i.material).is_some_and(|m| stale(&m.extension.params, wind, fade)) {
                    if let Some(mut m) = instanced.get_mut(&i.material) {
                        retune(&mut m.extension.params, wind, fade, frame.0);
                    }
                }
            }
        }
    }
}

/// The storage buffers of instanced shapes made this frame, on their way into
/// `Assets<ShaderBuffer>`. [design] Their handles are reserved at once and the buffers
/// put in by [`upload_instances`] in the same frame, so the material made with them
/// never reaches the renderer before they do: a material whose buffer is missing is
/// given Bevy's one-byte placeholder, which a storage binding refuses (a validation
/// error for each such frame).
#[derive(Resource)]
pub struct GrassBuffers {
    handles: bevy::asset::AssetHandleProvider,
    pending: Vec<(Handle<ShaderBuffer>, ShaderBuffer)>,
}

impl FromWorld for GrassBuffers {
    fn from_world(world: &mut World) -> Self {
        GrassBuffers { handles: world.resource::<Assets<ShaderBuffer>>().get_handle_provider(), pending: Vec::new() }
    }
}

impl GrassBuffers {
    fn add(&mut self, buffer: ShaderBuffer) -> Handle<ShaderBuffer> {
        let handle = self.handles.reserve_handle().typed::<ShaderBuffer>();
        self.pending.push((handle.clone(), buffer));
        handle
    }
}

/// Copy the instance records that changed this frame to their buffers. [design] The
/// material's bind group needs no touch: a `ShaderBuffer` whose GPU buffer is made anew
/// (it grew) is listed in bevy_render's `RenderChangedShaderBuffers`, and the material
/// bind groups that hold it are made again in the same frame (vendored bevy_render
/// storage.rs `prepare_asset`, material_bind_groups.rs
/// `invalidate_bind_group_for_changed_shader_buffers_if_needed`); one of the same size is
/// written in place.
fn upload_instances(mut cache: ResMut<GrassCache>, mut new: ResMut<GrassBuffers>, mut buffers: ResMut<Assets<ShaderBuffer>>) {
    // The buffers of the shapes built this frame, before anything reads them.
    for (handle, buffer) in new.pending.drain(..) {
        if let Err(e) = buffers.insert(handle.id(), buffer) {
            warn!("grass: a shape's buffer was not kept: {e}");
        }
    }
    if !cache.instanced.values().any(|g| g.pool.dirty) {
        return;
    }
    for gpu in cache.instanced.values_mut().filter(|g| g.pool.dirty) {
        // A buffer not in yet (none should be: they go in above) stays dirty.
        if let Some(mut b) = buffers.get_mut(&gpu.instances) {
            *b = records_buffer(&gpu.pool.records, INSTANCES_LABEL);
            gpu.pool.dirty = false;
        }
    }
}

/// Grass was switched on with cells loaded that have none: grow what they are owed, a
/// cell a frame as streaming loads them.
fn grow_owed(
    mut commands: Commands,
    world: Res<WorldData>,
    mut streamer: ResMut<crate::world::Streamer>,
    owed: Query<(Entity, &GrassOwed)>,
    mut grass: GrassCtx,
    mut models: ModelCtx,
) {
    if !grass.config.enabled {
        return;
    }
    let Some((cell, &o)) = owed.iter().next() else { return };
    commands.entity(cell).remove::<GrassOwed>();
    let Some(land) = load_land(world.lo, world.schema, o.land, LandParts::ALL) else { return };
    // The surface the cell's ground is drawn on (smoothed or stored, #2149).
    let Some(surface) = world.land_surface(o.grid) else { return };
    grass.spawn(&mut commands, cell, &world, o.land, &land, &surface, o.grid, o.water, &mut models);
    if streamer.fade_secs > 0.0 {
        // The new meshes need a fade range like the cell's other meshes (fade.rs).
        streamer.fades.entry(o.grid).and_modify(CellFade::again).or_insert(CellFade::new(1.0, false));
    }
}

/// Hide the grass meshes that lie wholly beyond the grass distance (the shader has
/// lowered all their plants into the ground), or all of them while grass is switched
/// off, and count the plants.
fn cull(
    config: Res<GrassConfig>,
    mut cache: ResMut<GrassCache>,
    camera: Query<&GlobalTransform, crate::fly::WorldCamera>,
    mut chunks: Query<(&GrassChunk, &mut Visibility)>,
) {
    let Ok(cam) = camera.single() else { return };
    let eye = bevy_to_game(cam.translation());
    let reach = config.fade_start + config.fade_range;
    let (mut plants, mut near) = (0, 0);
    for (c, mut v) in &mut chunks {
        let show = config.enabled && eye.distance(c.centre) - c.radius <= reach;
        plants += c.plants as usize;
        near += if show { c.plants as usize } else { 0 };
        v.set_if_neq(if show { Visibility::Inherited } else { Visibility::Hidden });
    }
    if (cache.plants, cache.plants_in_range) != (plants, near) {
        (cache.plants, cache.plants_in_range) = (plants, near);
    }
}

/// Where a model's shapes go: the materials and, on the instanced path, the taker of new buffers
/// that makes their buffers ([`load_model`]).
struct ShapeSink<'a> {
    merged: &'a mut Assets<GrassMaterial>,
    instanced: Option<(&'a mut Assets<GrassInstancedMaterial>, &'a mut GrassBuffers)>,
    params: GrassParams,
    burn: &'a Handle<Image>,
}

impl GrassCtx<'_> {
    /// Index of a grass type in the cache (loading its record on first use).
    fn kind(&mut self, world: &WorldData, grass: u32) -> Option<usize> {
        if let Some(k) = self.cache.by_form.get(&grass) {
            return *k;
        }
        let k = load_grass(world.lo, world.schema, grass).map(|g| {
            self.cache.types.push(g);
            self.cache.types.len() - 1
        });
        if k.is_none() {
            warn!("grass {grass:08X}: no GRAS record");
        }
        self.cache.by_form.insert(grass, k);
        k
    }

    fn model(&mut self, kind: usize, models: &mut ModelCtx) -> Option<Arc<GrassModel>> {
        if let Some(m) = self.cache.models.get(&kind) {
            return m.clone();
        }
        let g = &self.cache.types[kind];
        let params = GrassParams {
            wind: Vec4::ZERO,
            motion: Vec4::new(wave_speed(g.wave_period), self.config.fade_start, self.config.fade_range.max(1.0), 0.0),
            light: Vec4::new(self.config.light.0, self.config.light.1, 0.0, 0.0),
            ..default()
        };
        let name = g.edid.clone().unwrap_or_else(|| format!("{:08X}", g.form_id));
        let mut sink = ShapeSink {
            merged: &mut self.materials,
            instanced: self.path.instanced.then_some((&mut *self.instanced_materials, &mut *self.buffers)),
            params,
            burn: &self.burn.0,
        };
        let made = match g.model.as_deref().map(model_path) {
            None => Err("no model".to_string()),
            // A panic reading a broken file counts as an error: that grass is not drawn.
            Some(path) => nvf_assets::guard::guarded(|| load_model(&path, models, &mut sink)).map_err(|e| format!("{path}: {e}")),
        };
        let made = match made {
            Ok(m) => Some(Arc::new(m)),
            Err(e) => {
                warn!("grass {name}: {e}");
                None
            }
        };
        self.cache.models.insert(kind, made.clone());
        made
    }

    /// Generate and draw the grass of one cell's landscape (`land`, the LAND record
    /// `land_id`, drawn on `surface`) under `cell` (an entity at the cell's south-west
    /// corner, game space). With grass switched off the cell is owed it ([`GrassOwed`]).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&mut self, commands: &mut Commands, cell: Entity, world: &WorldData, land_id: u32, land: &Land, surface: &Surface, grid: (i32, i32), water: Option<f32>, models: &mut ModelCtx) {
        if !self.config.enabled {
            commands.entity(cell).insert(GrassOwed { land: land_id, grid, water });
            return;
        }
        let t0 = std::time::Instant::now();
        self.grow(commands, cell, world, land, surface, grid, water, models);
        self.cache.build_ms += t0.elapsed().as_secs_f64() * 1000.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn grow(&mut self, commands: &mut Commands, cell: Entity, world: &WorldData, land: &Land, surface: &Surface, grid: (i32, i32), water: Option<f32>, models: &mut ModelCtx) {
        let Some(seed) = self.seed(world, land, models) else { return };
        let grown = seed.grow(land, surface, grid, water);
        self.take_in(commands, cell, grid, grown, models);
    }

    /// What growing a cell's grass reads besides its landscape: the types its textures
    /// grow (their records read on first use) and those types' models (made on first use).
    /// Both need this thread, and both are kept, so later cells find them. `None`: none of
    /// the landscape's textures grows grass.
    fn seed(&mut self, world: &WorldData, land: &Land, models: &mut ModelCtx) -> Option<GrassSeed> {
        let max_types = self.config.generate.max_types_per_texture;
        let mut texture_types = TextureTypes::default();
        for t in land.layers.iter().filter_map(|l| l.texture) {
            if !self.cache.texture_types.contains_key(&t) {
                // The first types named, in stored order [hypothesis, grass.md §3].
                let kinds: Vec<usize> = texture_grasses(world.lo, world.schema, t).into_iter().filter_map(|g| self.kind(world, g)).take(max_types).collect();
                self.cache.texture_types.insert(t, kinds);
            }
            texture_types.insert(t, self.cache.texture_types[&t].clone());
        }
        let kinds: HashSet<usize> = texture_types.values().flatten().copied().collect();
        if kinds.is_empty() {
            return None;
        }
        let grass_models: HashMap<usize, Arc<GrassModel>> = kinds.into_iter().filter_map(|k| Some((k, self.model(k, models)?))).collect();
        Some(GrassSeed { types: self.cache.types.clone(), texture_types, models: grass_models, settings: self.config.generate, patches: self.fires.is_some() })
    }

    /// Put a cell's grown grass under `cell`: its meshes (on the instanced path, the plants'
    /// records into their shape's pool), the grass fires' fuel, the counts.
    fn take_in(&mut self, commands: &mut Commands, cell: Entity, grid: (i32, i32), grown: Grown, models: &mut ModelCtx) {
        self.cache.plants_generated += grown.plants;
        if let Some(fires) = self.fires.as_deref_mut().filter(|_| !grown.patches.is_empty()) {
            fires.fires.add_fuel(grid, grown.patches);
        }
        let cast_shadows = nvf_assets::authored::physical_pbr();
        for part in grown.chunks {
            let child = match part {
                GrownChunk::Merged { mesh, material, chunk } => commands.spawn((Mesh3d(models.meshes.add(*mesh)),MeshMaterial3d(material), Transform::IDENTITY,
                    RenderLayers::layer(GRASS_LAYER), chunk, ChildOf(cell))).id(),
                GrownChunk::Instanced { kind, shape, records, aabb, mut chunk } => {
                    let Some(model) = self.cache.models.get(&kind).cloned().flatten() else { continue };
                    let Some(s) = model.shapes.get(shape) else { continue };
                    let ShapeDraw::Instanced(inst) = &s.draw else { continue };
                    let Some(bucket) = bucket_for(records.len()) else { continue };
                    let gpu = self.cache.instanced.entry((kind, shape)).or_insert_with(|| ShapeGpu::new(inst.instances.clone(), s.positions.len()));
                    let mesh = gpu.bucket(bucket, s, &mut models.meshes);
                    let offset = gpu.pool.allocate(bucket, &records);
                    chunk.block = Some(Block { kind, shape, offset, bucket, plants: records.len() as u32 });
                    commands
                        .spawn((
                            Mesh3d(mesh),
                            MeshMaterial3d(inst.material.clone()),
                            MeshTag::new(offset),
                            // Mesh space is the cell's game space, as on the merged path.
                            aabb,
                            NoAutoAabb,
                            Transform::IDENTITY,
                            chunk,
                            ChildOf(cell),
                        ))
                        .id()
                }
            };
            if !cast_shadows {
                // Display-value mode: plants take the sun's shadows but cast none [chosen].
                // Under Physical lighting grass casts for the sun and the moon only, and only
                // into the first cascade (sky.rs `sun_casters_over_slice` strips GrassChunk
                // from cascades 1+); not for the first-person arms' shade light
                // (player_body.rs `near_shade_casters`), the lamps or the flashlight
                // [design, #6075].
                commands.entity(child).insert(NotShadowCaster);
            }
        }
    }

    /// [design] As [`GrassCtx::spawn`], with the placing and the meshes on a read thread
    /// (docs/design/streaming-hitches.md §3.5): what needs this thread is done here (the
    /// types and their models, [`GrassCtx::seed`]), the plants are placed and their meshes
    /// merged (or their records made) on the read pool, and [`GrassCtx::finish`] puts them
    /// under the cell when [`GrassGrowth::ready`] has them. `None`: nothing will grow (grass
    /// switched off, the cell owed it as in `spawn`; or no texture of the landscape grows any).
    #[allow(clippy::too_many_arguments)]
    pub fn begin(&mut self, commands: &mut Commands, cell: Entity, world: &WorldData, land_id: u32, land: Land, surface: Surface, grid: (i32, i32), water: Option<f32>, models: &mut ModelCtx) -> Option<GrassGrowth> {
        if !self.config.enabled {
            commands.entity(cell).insert(GrassOwed { land: land_id, grid, water });
            return None;
        }
        let t0 = std::time::Instant::now();
        let seed = self.seed(world, &land, models);
        self.cache.build_ms += t0.elapsed().as_secs_f64() * 1000.0;
        let seed = seed?;
        let task = nvf_assets::read_pool::spawn_measured(async move { seed.grow(&land, &surface, grid, water) });
        Some(GrassGrowth { task, grid })
    }

    /// The grass [`GrassCtx::begin`] started, grown: under its cell.
    pub fn finish(&mut self, commands: &mut Commands, cell: Entity, grid: (i32, i32), grown: Grown, models: &mut ModelCtx) {
        let t0 = std::time::Instant::now();
        self.take_in(commands, cell, grid, grown, models);
        self.cache.build_ms += t0.elapsed().as_secs_f64() * 1000.0;
    }
}

/// LTEX FormID → grass types, as [`place_on`] takes them: std's table with the engine's hasher.
type TextureTypes = ::std::collections::HashMap<u32, Vec<usize>, bevy::platform::hash::FixedHasher>;

/// What a cell's grass grows from, besides its landscape ([`GrassCtx::seed`]): owned, so
/// the growing can run on a read thread.
struct GrassSeed {
    types: Vec<Grass>,
    /// LTEX FormID → indices into `types`, for the landscape's own textures.
    texture_types: TextureTypes,
    models: HashMap<usize, Arc<GrassModel>>,
    settings: GrassSettings,
    /// The grass fires want the patches the plants stand on.
    patches: bool,
}

/// One grass mesh of a cell, grown: merged, or (instanced) its plants' records, for the
/// main thread to put into its shape's pool.
enum GrownChunk {
    Merged { mesh: Box<Mesh>, material: Handle<GrassMaterial>, chunk: GrassChunk },
    Instanced { kind: usize, shape: usize, records: Vec<Record>, aabb: Aabb, chunk: GrassChunk },
}

/// A cell's grass, grown: the plants placed and their meshes made, by quadrant and type.
pub struct Grown {
    plants: usize,
    /// The grass fires' fuel: the patches the plants stand on, at the lowest plant's ground.
    patches: HashMap<nvf_play::grass_fire::Key, f32>,
    chunks: Vec<GrownChunk>,
}

/// A cell's grass being grown on a read thread ([`GrassCtx::begin`]).
pub struct GrassGrowth {
    task: Task<Grown>,
    pub grid: (i32, i32),
}

impl std::fmt::Debug for GrassGrowth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GrassGrowth({}, {})", self.grid.0, self.grid.1)
    }
}

impl GrassGrowth {
    /// The grown grass, once the read thread is done with it.
    pub fn ready(&mut self) -> Option<Grown> {
        check_ready(&mut self.task)
    }
}

impl GrassSeed {
    /// Place the plants on `land` (drawn on `surface`, grid square `grid`) and make their
    /// meshes or records. Reads nothing but its arguments.
    fn grow(&self, land: &Land, surface: &Surface, grid: (i32, i32), water: Option<f32>) -> Grown {
        let plants = place_on(land, surface, grid, water, &self.types, &self.texture_types, &self.settings);
        let mut grown = Grown { plants: plants.len(), patches: HashMap::new(), chunks: Vec::new() };
        if plants.is_empty() {
            return grown;
        }
        let origin = Vec3::new(grid.0 as f32 * CELL_SIZE, grid.1 as f32 * CELL_SIZE, 0.0);
        if self.patches {
            for p in &plants {
                let at = origin + Vec3::from_array(p.position);
                let z = grown.patches.entry(nvf_play::grass_fire::key(at.x, at.y)).or_insert(at.z);
                *z = z.min(at.z);
            }
        }
        // By quadrant and type: smaller meshes to cull and to leave out beyond the distance.
        let mut groups: HashMap<(usize, usize), Vec<&Plant>> = HashMap::new();
        for p in &plants {
            let q = usize::from(p.position[0] >= CELL_SIZE / 2.0) + 2 * usize::from(p.position[1] >= CELL_SIZE / 2.0);
            groups.entry((q, p.kind)).or_default().push(p);
        }
        for ((_, kind), group) in groups {
            let Some(model) = self.models.get(&kind) else { continue };
            let fit_to_slope = self.types[kind].fit_to_slope;
            for (index, shape) in model.shapes.iter().enumerate() {
                match &shape.draw {
                    ShapeDraw::Merged(material) => {
                        let (mesh, lo, hi) = merged_mesh(shape, &group, fit_to_slope);
                        let chunk = GrassChunk { centre: origin + (lo + hi) / 2.0, radius: (hi - lo).length() / 2.0, plants: group.len() as u32, block: None };
                        grown.chunks.push(GrownChunk::Merged { mesh: Box::new(mesh), material: material.clone(), chunk });
                    }
                    ShapeDraw::Instanced(_) => {
                        for (range, _) in split(group.len()) {
                            let part = &group[range];
                            let records = part.iter().map(|p| plant_record(p, fit_to_slope)).collect();
                            let (lo, hi) = part.iter().map(|p| plant_bounds(shape, p, fit_to_slope)).fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), (a, b)| (lo.min(a), hi.max(b)));
                            let chunk = GrassChunk { centre: origin + (lo + hi) / 2.0, radius: (hi - lo).length() / 2.0, plants: part.len() as u32, block: None };
                            grown.chunks.push(GrownChunk::Instanced { kind, shape: index, records, aabb: Aabb::from_min_max(lo, hi), chunk });
                        }
                    }
                }
            }
        }
        grown
    }
}

/// Model space → cell space for one plant: scaled, turned about the vertical, leaned onto
/// the slope, moved to its place.
fn plant_transform(p: &Plant, fit_to_slope: bool) -> Affine3A {
    let lean = if fit_to_slope { Quat::from_rotation_arc(Vec3::Z, Vec3::from_array(p.normal).normalize_or(Vec3::Z)) } else { Quat::IDENTITY };
    Affine3A::from_scale_rotation_translation(
        Vec3::new(p.scale[0], p.scale[0], p.scale[1]),
        lean * Quat::from_rotation_z(p.yaw),
        Vec3::from_array(p.position),
    )
}

/// The index of the smallest bucket that holds `n` plants ([`BUCKETS`]); `None` for none or
/// more than the largest.
fn bucket_for(n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    BUCKETS.iter().position(|&b| n <= b)
}

/// A group of `n` plants as instanced chunks, in the placement order: ranges of at most the
/// largest bucket, each with its bucket.
fn split(n: usize) -> impl Iterator<Item = (Range<usize>, usize)> {
    let max = BUCKETS[BUCKETS.len() - 1];
    (0..n).step_by(max).map(move |start| {
        let end = (start + max).min(n);
        (start..end, bucket_for(end - start).unwrap_or(BUCKETS.len() - 1))
    })
}

/// A plant's instance record (grass.wesl `GrassRecord`, the instanced vertex shader):
/// (spot in cell space xyz, [`shade_colour`] of its shade), (the ground's unit normal xyz,
/// scale across), (cos yaw, sin yaw, scale up, 1 where it leans with the slope else 0).
/// Scales of 0 both mean "no plant" (the unused end of a block).
fn plant_record(p: &Plant, fit_to_slope: bool) -> Record {
    let n = Vec3::from_array(p.normal).normalize_or(Vec3::Z);
    let (sin, cos) = p.yaw.sin_cos();
    [
        p.position[0],
        p.position[1],
        p.position[2],
        shade_colour(p.shade),
        n.x,
        n.y,
        n.z,
        p.scale[0],
        cos,
        sin,
        p.scale[1],
        if fit_to_slope { 1.0 } else { 0.0 },
    ]
}

/// A plant's bounds in cell space on the instanced path, without transforming the model's
/// vertices (what the merged path does, and what the instanced path saves) [design]: the
/// shape's reach across and its z range, scaled by the plant's scales, around its spot; a
/// plant that leans with the slope can turn any way, so it gets the sphere of the farthest
/// reach. Conservative: every vertex of the plant lies inside.
fn plant_bounds(shape: &GrassShape, p: &Plant, fit_to_slope: bool) -> (Vec3, Vec3) {
    let at = Vec3::from_array(p.position);
    let across = shape.foot_radius * p.scale[0].abs();
    let (a, b) = (shape.low * p.scale[1], shape.high * p.scale[1]);
    let (z0, z1) = (a.min(b), a.max(b));
    if fit_to_slope {
        let reach = Vec2::new(across, z0.abs().max(z1.abs())).length();
        (at - Vec3::splat(reach), at + Vec3::splat(reach))
    } else {
        (at + Vec3::new(-across, -across, z0), at + Vec3::new(across, across, z1))
    }
}

/// A shape's model vertices as records (grass.wesl `grass_proto`): (position xyz, sway
/// weight = the colour's alpha), (uv, 0, 0), (linear colour rgb, 0).
fn proto_records(positions: &[Vec3], uvs: &[[f32; 2]], colors: &[[f32; 4]]) -> Vec<Record> {
    positions.iter().zip(uvs).zip(colors).map(|((p, uv), c)| [p.x, p.y, p.z, c[3], uv[0], uv[1], 0.0, 0.0, c[0], c[1], c[2], 0.0]).collect()
}

/// Records as a storage buffer the render world takes (the main world keeps its own copy).
fn records_buffer(records: &[Record], label: &'static str) -> ShaderBuffer {
    let mut b = ShaderBuffer::new(records.to_vec(), RenderAssetUsages::RENDER_WORLD);
    b.label = label.into();
    b
}

/// The index mesh of a shape for a bucket of `plants`: for each plant of the block and each
/// model vertex the attribute `(plant << 16) | vertex` ([`ATTRIBUTE_GRASS_VERTEX`]), and the
/// shape's triangles once a plant. Nothing else: grass.wesl reads the rest from the records.
fn bucket_mesh(vertices: usize, indices: &[u32], plants: usize) -> Mesh {
    let v = vertices as u32;
    let packed: Vec<u32> = (0..plants as u32).flat_map(|o| (0..v).map(move |i| (o << 16) | i)).collect();
    let idx: Vec<u32> = (0..plants as u32).flat_map(|o| indices.iter().map(move |i| o * v + i)).collect();
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(ATTRIBUTE_GRASS_VERTEX, packed);
    mesh.insert_indices(Indices::U32(idx));
    mesh
}

/// A stored colour value (display space) as a linear one. The game multiplies texture,
/// vertex colour and light in display space [hypothesis, as for the landscape's vertex
/// colours, terrain.rs]; this renderer multiplies in linear space.
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The brightness factor of a plant's shade. The factor is a display-space one
/// [hypothesis, as for the trees' dimming, tree.rs]; vertex colours multiply in linear
/// space, where the same darkening is the factor to the power 2.2.
fn shade_colour(shade: f32) -> f32 {
    shade.clamp(0.0, 1.0).powf(2.2)
}

/// One mesh holding a copy of `shape` for every plant (cell space), and its bounds.
///
/// Attributes: every vertex carries the landscape's normal under the plant, so the plant
/// is lit like the ground it stands on, whichever way its faces point. The models' own
/// normals are not used: most point sideways or down, which under the sun would leave
/// the plants nearly unlit, and the game's grass is evenly lit [observed; hypothesis,
/// grass.md §5]. UV_1 is (sway weight, height above the plant's foot), which grass.wesl
/// uses for the wind and the fade. The colour's alpha (the colour itself is opaque) holds
/// the way from the vertex to its plant's foot ([`pack_foot`]): the whole plant reads the
/// grass fires' burn map at its foot, so it chars and sinks as one (grass.wesl,
/// "Burning").
/// Under Physical lighting (canopy shading, part 3b of #3828's split): a tuft's normal, from
/// the ground's at its dense root out to radial at the blade tips, so tufts catch the low
/// sun's rim across their cards in place of one flat ground normal [design, tuned by eye on
/// #3828's branch]. The instanced path computes the same in grass.wesl.
fn grass_canopy_normal(w: Vec3, foot: Vec3, ground: Vec3, max_h: f32, max_r: f32) -> Vec3 {
    let ground = ground.normalize_or(Vec3::Z);
    let offset = w - foot;
    let height = offset.dot(ground).max(0.0);
    let horiz = offset - ground * offset.dot(ground);
    let tip = (height / max_h.max(1.0)).clamp(0.0, 1.0);
    let rad = (horiz.length() / max_r.max(1.0)).clamp(0.0, 1.0);
    let horiz_scale = 0.55 + 0.65 * tip.max(rad * 0.7);
    let up_scale = (0.85 - 0.30 * tip).max(0.40) * max_r.max(6.0);
    (horiz * horiz_scale + ground * up_scale).normalize_or(ground)
}

fn merged_mesh(shape: &GrassShape, plants: &[&Plant], fit_to_slope: bool) -> (Mesh, Vec3, Vec3) {
    let tuft_normals = nvf_assets::authored::physical_pbr();
    let shape_max_r = shape.foot_radius.max(4.0);
    let n = shape.positions.len() * plants.len();
    let (mut pos, mut nor, mut uv, mut uv_b, mut col) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
    let mut idx = Vec::with_capacity(shape.indices.len() * plants.len());
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in plants {
        let first = pos.len() as u32;
        let t = plant_transform(p, fit_to_slope);
        let shade = shade_colour(p.shade);
        let ground = Vec3::from_array(p.normal);
        let foot = Vec3::from_array(p.position);
        let max_h = (shape.max_height * p.scale[1]).max(6.0);
        let max_r = (shape_max_r * p.scale[0]).max(4.0);
        for (i, v) in shape.positions.iter().enumerate() {
            let w = t.transform_point3(*v);
            lo = lo.min(w);
            hi = hi.max(w);
            pos.push(w.to_array());
            if tuft_normals {
                nor.push(grass_canopy_normal(w, foot, ground, max_h, max_r).to_array());
            } else {
                nor.push(p.normal);
            }
            uv.push(shape.uvs[i]);
            let c = shape.colors[i];
            uv_b.push([c[3], (w.z - p.position[2]).max(0.0)]);
            col.push([c[0] * shade, c[1] * shade, c[2] * shade, pack_foot(p.position[0] - w.x, p.position[1] - w.y)]);
        }
        idx.extend(shape.indices.iter().map(|i| first + i));
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, nor);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, uv_b);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, col);
    mesh.insert_indices(Indices::U32(idx));
    (mesh, lo, hi)
}

/// The way from a vertex to its plant's foot (game x, y, units), rounded to whole units and
/// kept within ±1023, as one number: (x + 1024) × 2048 + (y + 1024), below 2²² so a 32-bit
/// float holds it exactly (grass.wesl `foot_of` unpacks it).
fn pack_foot(dx: f32, dy: f32) -> f32 {
    let q = |v: f32| (v.round().clamp(-1023.0, 1023.0) + 1024.0) as u32;
    (q(dx) * 2048 + q(dy)) as f32
}

/// Archive path of a GRAS model: `meshes\...`, lower case.
fn model_path(model: &str) -> String {
    let m = model.trim().replace('/', "\\").to_ascii_lowercase();
    let m = m.trim_start_matches('\\');
    if m.starts_with("meshes\\") {
        m.to_string()
    } else {
        format!("meshes\\{m}")
    }
}

fn affine(t: &fnv_nif::scene::Transform) -> Affine3A {
    let m = Mat3::from_cols_array(&t.rotation).transpose(); // stored row-major
    Affine3A::from_mat3_translation(m * t.scale, Vec3::from_array(t.translation))
}

/// The surface both grass materials share.
fn grass_base(image: Option<Handle<Image>>, cutoff: Option<f32>) -> StandardMaterial {
    StandardMaterial {
        base_color: if image.is_some() { Color::WHITE } else { Color::srgb(0.55, 0.5, 0.3) },
        base_color_texture: image,
        alpha_mode: AlphaMode::Mask(cutoff.unwrap_or(0.5)),
        // Both faces drawn and lit alike: the normal is the ground's, not the face's.
        cull_mode: None,
        double_sided: false,
        perceptual_roughness: 1.0,
        reflectance: 0.0,
        ..default()
    }
}

/// The shapes of a grass model with their textures. Grass models are plain triangle
/// shapes whose texture is named by a TallGrassShaderProperty and which are cut out by a
/// NiAlphaProperty alpha test [observed: grass.md §2]; the general model loader
/// (`nvf_assets::model`) reads neither that property's texture nor the vertex alpha.
fn load_model(path: &str, models: &mut ModelCtx, sink: &mut ShapeSink) -> Result<GrassModel, String> {
    let bytes = models.data.read(path).ok_or("not in any archive")?;
    let schema = models.data.schema.clone();
    let file = NifFile::parse(&bytes, Some(&schema)).map_err(|e| e.to_string())?;
    let dec = Decoded::new(&file, &bytes, &schema);
    let objects = scene_objects(&file, &dec);
    let by_block: HashMap<usize, &SceneObject> = objects.iter().map(|o| (o.block, o)).collect();
    let mut shapes = Vec::new();
    for o in objects.iter().filter(|o| !o.is_node) {
        // The shape and its ancestors, nearest first.
        let mut chain: Vec<&SceneObject> = vec![o];
        while let Some(&p) = chain.last().and_then(|c| c.parent).and_then(|p| by_block.get(&p)) {
            if chain.len() > 64 {
                break;
            }
            chain.push(p);
        }
        let block = |b: usize| dec.blocks[b].as_ref().ok();
        if chain.iter().any(|c| block(c.block).and_then(|s| s.int("flags")).unwrap_or(0) & 1 != 0) {
            continue; // hidden
        }
        let to_model = chain.iter().fold(Affine3A::IDENTITY, |t, c| affine(&c.transform) * t);
        let Some(data) = block(o.block).and_then(|s| s.block_ref("data")).and_then(|r| dec.get(r)) else { continue };
        let md = mesh_data(data);
        let n = md.positions.len();
        if n == 0 || md.triangles.is_empty() {
            continue;
        }
        // Properties: the nearest object that names one wins.
        let (mut texture, mut cutoff) = (None, None);
        for c in &chain {
            for &r in block(c.block).and_then(|s| s.refs("properties")).unwrap_or_default() {
                let Some(s) = dec.get(r) else { continue };
                match file.blocks[r as usize].type_name.as_str() {
                    "NiAlphaProperty" if cutoff.is_none() => {
                        let (flags, threshold) = (s.int("flags").unwrap_or(0), s.int("threshold").unwrap_or(128));
                        // Bit 9: alpha test; bits 10-12 = 4: "greater than" (nif.xml AlphaFlags).
                        let strict = (flags >> 10) & 7 == 4;
                        cutoff = (flags & 0x200 != 0).then_some((threshold as f32 + if strict { 0.5 } else { 0.0 }) / 255.0);
                    }
                    _ if texture.is_none() && dec.is_a(r as usize, "BSShaderProperty") => {
                        texture = s.text("file_name").map(str::to_string).filter(|t| !t.trim().is_empty());
                    }
                    _ => {}
                }
            }
        }
        // Grass textures are sampled clamped at their edges, not repeated.
        //
        // The grass models share one atlas (`GrassWastelandComp01.dds`, 1024 × 1024, four
        // plants), and several reach a little past it: the blade tips of `GrassWasteland02`,
        // `03` and `04` have V −0.013, −0.1 and −0.008, `GrassWasteland07` reaches U 1.23
        // [observed: `fnvtool nif decode`]. Repeated, those tips sample the far edge of the
        // atlas: its bottom rows are the dense feet of the plants below (mean alpha 66–70 of
        // 255, about 300 of 1,024 texels above alpha 100), while its top row and its left and right
        // columns are empty (alpha 0) [observed: the texture decoded from `Fallout - Textures2.bsa`].
        // So every such tip carried a small opaque triangle of blade feet, floating above the
        // plant (owner's playtest, 2026-10-12, `grasspixels`). The game shows none, which
        // clamping explains [hypothesis: the game's grass sampler clamps; the shader property
        // stores no clamp mode].
        let image = texture.as_deref().and_then(|t| models.textures.get_clamped(t, true, &models.data, &mut models.images, models.formats.as_deref()));
        if image.is_none() {
            warn!("{path}: grass texture {texture:?} not loaded");
        }
        let clean = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
        let colors: Vec<[f32; 4]> = if md.colors.len() == n {
            md.colors.iter().map(|c| [srgb_to_linear(clean(c[0])), srgb_to_linear(clean(c[1])), srgb_to_linear(clean(c[2])), clean(c[3])]).collect()
        } else {
            vec![[1.0, 1.0, 1.0, 0.0]; n]
        };

        let uvs = md.uv_sets.first().filter(|u| u.len() == n).cloned().unwrap_or_else(|| vec![[0.0, 0.0]; n]);
        let positions: Vec<Vec3> = md.positions.iter().map(|p| to_model.transform_point3(Vec3::from_array(*p))).collect();
        let max_height = positions.iter().fold(0.0f32, |m, p| m.max(p.z)).max(6.0);
        let (foot_radius, low, high) = extent(&positions);
        let indices: Vec<u32> = md.triangles.iter().filter(|t| t.iter().all(|&i| (i as usize) < n)).flatten().copied().collect();
        let mut shape_params = sink.params;
        shape_params.motion.w = max_height;
        shape_params.shape.x = foot_radius.max(4.0);
        let base = grass_base(image, cutoff);
        // [design] A shape too large for the bucket meshes' attribute keeps the merged path.
        let draw = match sink.instanced.as_mut().filter(|_| n <= MAX_INSTANCED_VERTICES) {
            Some((materials, buffers)) => {
                let proto = buffers.add(records_buffer(&proto_records(&positions, &uvs, &colors), PROTO_LABEL));
                let instances = buffers.add(records_buffer(&[[0.0; RECORD_FLOATS]; MIN_RECORDS], INSTANCES_LABEL));
                let material = materials.add(GrassInstancedMaterial {
                    base,
                    extension: GrassInstanced { params: shape_params, burn: sink.burn.clone(), proto, instances: instances.clone() },
                });
                ShapeDraw::Instanced(InstancedShape { material, instances })
            }
            None => ShapeDraw::Merged(sink.merged.add(GrassMaterial { base, extension: GrassSway { params: shape_params, burn: sink.burn.clone() } })),
        };
        shapes.push(GrassShape { positions, max_height, foot_radius, low, high, uvs, colors, indices, draw });
    }
    if shapes.is_empty() {
        return Err("no shapes".into());
    }
    Ok(GrassModel { shapes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plant(position: [f32; 3], normal: [f32; 3]) -> Plant {
        Plant { kind: 0, position, normal, yaw: 0.0, scale: [1.0, 2.0], shade: 1.0 }
    }

    fn shape(positions: Vec<Vec3>, uvs: Vec<[f32; 2]>, colors: Vec<[f32; 4]>, indices: Vec<u32>) -> GrassShape {
        let max_height = positions.iter().fold(0.0f32, |m, p| m.max(p.z)).max(6.0);
        let (foot_radius, low, high) = extent(&positions);
        GrassShape { positions, max_height, foot_radius, low, high, uvs, colors, indices, draw: ShapeDraw::Merged(Handle::default()) }
    }

    #[test]
    fn the_way_to_the_foot_packs_exactly() {
        let unpack = |v: f32| ((v / 2048.0).floor() - 1024.0, v - (v / 2048.0).floor() * 2048.0 - 1024.0);
        assert_eq!(unpack(pack_foot(-37.4, 112.6)), (-37.0, 113.0));
        assert_eq!(unpack(pack_foot(0.0, 0.0)), (0.0, 0.0));
        assert_eq!(unpack(pack_foot(5000.0, -5000.0)), (1023.0, -1023.0));
    }

    #[test]
    fn model_paths() {
        assert_eq!(model_path("Landscape\\Grass\\GrassWasteland05.NIF"), "meshes\\landscape\\grass\\grasswasteland05.nif");
        assert_eq!(model_path("meshes/landscape/grass/a.nif"), "meshes\\landscape\\grass\\a.nif");
    }

    #[test]
    fn wave_and_wind() {
        // 60 waves a minute: one a second.
        assert!((wave_speed(60.0) - std::f32::consts::TAU).abs() < 1e-5);
        assert_eq!(wave_speed(-3.0), 0.0);
        assert_eq!(wind_magnitude(0.0), 5.0);
        assert_eq!(wind_magnitude(1.0), 125.0);
        assert_eq!(wind_magnitude(7.0), 125.0);
    }

    #[test]
    fn plants_stand_on_their_spot_and_lean_with_the_slope() {
        // Level ground: the model's up stays up, scaled by the height scale.
        let t = plant_transform(&plant([10.0, 20.0, 30.0], [0.0, 0.0, 1.0]), true);
        assert!((t.transform_point3(Vec3::new(0.0, 0.0, 5.0)) - Vec3::new(10.0, 20.0, 40.0)).length() < 1e-4);
        // A slope facing east: the model's up follows the ground's normal.
        let n = Vec3::new(1.0, 0.0, 1.0).normalize();
        let t = plant_transform(&plant([0.0; 3], n.to_array()), true);
        assert!((t.transform_vector3(Vec3::Z).normalize() - n).length() < 1e-4);
        let t = plant_transform(&plant([0.0; 3], n.to_array()), false);
        assert!((t.transform_vector3(Vec3::Z).normalize() - Vec3::Z).length() < 1e-4);
    }

    #[test]
    fn merged_mesh_copies_the_shape_per_plant() {
        let shape = shape(
            vec![Vec3::ZERO, Vec3::X, Vec3::new(0.0, 0.0, 10.0)],
            vec![[0.0, 1.0], [1.0, 1.0], [0.5, 0.0]],
            vec![[0.5, 0.5, 0.5, 0.0], [0.5, 0.5, 0.5, 0.0], [1.0, 1.0, 1.0, 0.15]],
            vec![0, 1, 2],
        );
        assert_eq!(shape.max_height, 10.0);
        let (a, b) = (plant([0.0, 0.0, 100.0], [0.0, 0.0, 1.0]), plant([500.0, 0.0, 50.0], [0.0, 0.0, 1.0]));
        let b = Plant { yaw: std::f32::consts::FRAC_PI_2, ..b };
        let (mesh, lo, hi) = merged_mesh(&shape, &[&a, &b], true);
        assert_eq!(mesh.count_vertices(), 6);
        assert_eq!(mesh.indices().map(|i| i.iter().collect::<Vec<_>>()), Some(vec![0, 1, 2, 3, 4, 5]));
        assert!((lo - Vec3::new(0.0, 0.0, 50.0)).length() < 1e-4 && (hi - Vec3::new(500.0, 1.0, 120.0)).length() < 1e-4, "{lo} {hi}");
        // The tip: sway weight from the vertex alpha, height above the foot (10 × scale 2).
        let Some(bevy::mesh::VertexAttributeValues::Float32x2(uv_b)) = mesh.attribute(Mesh::ATTRIBUTE_UV_1) else { panic!("no UV_1") };
        assert_eq!(uv_b[5], [0.15, 20.0]);
        assert_eq!(uv_b[3], [0.0, 0.0]);
        // Every vertex has the ground's normal.
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL) else { panic!("no normals") };
        assert!(normals.iter().all(|n| *n == [0.0, 0.0, 1.0]));
    }

    #[test]
    fn grass_canopy_normals_stand_at_the_root_and_tilt_out_at_the_tips() {
        let foot = Vec3::ZERO;
        let ground = Vec3::Z;
        let base_n = grass_canopy_normal(Vec3::new(2.0, 0.0, 0.0), foot, ground, 20.0, 10.0);
        let tip_n = grass_canopy_normal(Vec3::new(10.0, 0.0, 20.0), foot, ground, 20.0, 10.0);
        assert!(base_n.z > 0.9, "base stays nearly upright: {base_n:?}");
        assert!(tip_n.x > base_n.x && tip_n.x > 0.7, "outer tips tilt strongly outward: {tip_n:?}");
        let slope = Vec3::new(0.4, 0.0, 1.0).normalize();
        let slope_foot_n = grass_canopy_normal(foot, foot, slope, 20.0, 10.0);
        assert!((slope_foot_n - slope).length() < 1e-5, "foot normal follows slope: {slope_foot_n:?} vs {slope:?}");
    }

    #[test]
    fn chunks_take_the_smallest_bucket_and_large_groups_split() {
        assert_eq!(bucket_for(0), None);
        assert_eq!(bucket_for(1), Some(0));
        assert_eq!(bucket_for(16), Some(0));
        assert_eq!(bucket_for(17), Some(1));
        assert_eq!(bucket_for(256), Some(4));
        assert_eq!(bucket_for(257), None);
        let sizes = |n: usize| split(n).map(|(r, b)| (r.start, r.end, BUCKETS[b])).collect::<Vec<_>>();
        assert_eq!(sizes(1), vec![(0, 1, 16)]);
        assert_eq!(sizes(16), vec![(0, 16, 16)]);
        assert_eq!(sizes(17), vec![(0, 17, 32)]);
        assert_eq!(sizes(256), vec![(0, 256, 256)]);
        assert_eq!(sizes(257), vec![(0, 256, 256), (256, 257, 16)]);
        assert_eq!(sizes(600), vec![(0, 256, 256), (256, 512, 256), (512, 600, 128)]);
        assert_eq!(sizes(0), vec![]);
    }

    #[test]
    fn the_pool_hands_out_reuses_and_zeroes_blocks() {
        let mut pool = RecordPool::default();
        let r = |v: f32| [v; RECORD_FLOATS];
        // A first block of 16 for 3 plants: the rest are "no plant" records.
        let a = pool.allocate(0, &[r(1.0), r(2.0), r(3.0)]);
        assert_eq!(a, 0);
        assert_eq!(pool.records.len(), MIN_RECORDS);
        assert_eq!(pool.records[2], r(3.0));
        assert!(pool.records[3..16].iter().all(|x| *x == r(0.0)));
        assert_eq!((pool.plants, pool.dirty), (3, true));
        // Blocks follow one another; the buffer doubles when it runs out.
        let b = pool.allocate(4, &[r(5.0); 200]);
        assert_eq!(b, 16);
        assert_eq!(pool.records.len(), 512);
        // A freed block is taken again by its bucket, and its old plants are cleared.
        pool.release(0, a, 3);
        assert_eq!(pool.plants, 200);
        let c = pool.allocate(1, &[r(7.0)]);
        assert_eq!(c, 272, "another bucket does not take the freed block of 16");
        let d = pool.allocate(0, &[r(9.0)]);
        assert_eq!(d, a);
        assert_eq!(pool.records[0], r(9.0));
        assert!(pool.records[1..16].iter().all(|x| *x == r(0.0)));
        assert_eq!(pool.plants, 202);
    }

    #[test]
    fn a_bucket_mesh_names_the_plant_and_the_vertex() {
        let mesh = bucket_mesh(3, &[0, 1, 2, 2, 1, 0], 16);
        let Some(bevy::mesh::VertexAttributeValues::Uint32(packed)) = mesh.attribute(ATTRIBUTE_GRASS_VERTEX) else { panic!("no grass vertex attribute") };
        assert_eq!(packed.len(), 48);
        assert_eq!(&packed[..4], &[0, 1, 2, 1 << 16]);
        assert_eq!(packed[47], (15 << 16) | 2);
        let idx: Vec<usize> = mesh.indices().expect("indices").iter().collect();
        assert_eq!(idx.len(), 96);
        assert_eq!(&idx[..12], &[0, 1, 2, 2, 1, 0, 3, 4, 5, 5, 4, 3]);
        assert_eq!(&idx[90..], &[45, 46, 47, 47, 46, 45]);
        assert!(mesh.attribute(Mesh::ATTRIBUTE_POSITION).is_none());
    }

    #[test]
    fn a_plant_record_holds_its_spot_turn_scales_and_shade() {
        let p = Plant { kind: 0, position: [1.0, 2.0, 3.0], normal: [0.0, 0.0, 2.0], yaw: std::f32::consts::FRAC_PI_3, scale: [1.5, 0.75], shade: 0.5 };
        let r = plant_record(&p, true);
        assert_eq!(&r[..3], &[1.0, 2.0, 3.0]);
        assert!((r[3] - shade_colour(0.5)).abs() < 1e-6);
        assert_eq!(&r[4..7], &[0.0, 0.0, 1.0], "the normal is made unit");
        assert_eq!(r[7], 1.5);
        assert!((r[8] - 0.5).abs() < 1e-6 && (r[9] - 3f32.sqrt() / 2.0).abs() < 1e-6, "cos and sin of the yaw");
        assert_eq!((r[10], r[11]), (0.75, 1.0));
        assert_eq!(plant_record(&p, false)[11], 0.0);
    }

    /// grass.wesl `lean_onto`: the rotation that takes +Z onto `n` (unit), applied to `v`.
    fn lean_onto(n: Vec3, v: Vec3) -> Vec3 {
        let c = n.z;
        if c < -0.9999 {
            return Vec3::new(-v.x, v.y, -v.z);
        }
        let a = Vec3::new(-n.y, n.x, 0.0);
        v * c + a.cross(v) + a * (a.dot(v) / (1.0 + c))
    }

    /// grass.wesl's instanced vertex position (cell space) from a record and a model vertex.
    fn shader_position(r: &Record, v: Vec3) -> Vec3 {
        let scaled = Vec3::new(v.x * r[7], v.y * r[7], v.z * r[10]);
        let (cos, sin) = (r[8], r[9]);
        let mut turned = Vec3::new(cos * scaled.x - sin * scaled.y, sin * scaled.x + cos * scaled.y, scaled.z);
        if r[11] > 0.5 {
            turned = lean_onto(Vec3::new(r[4], r[5], r[6]), turned);
        }
        Vec3::new(r[0], r[1], r[2]) + turned
    }

    #[test]
    fn the_shaders_lean_is_the_rotation_arc() {
        for n in [Vec3::Z, Vec3::new(1.0, 0.0, 1.0), Vec3::new(-0.3, 0.8, 0.5), Vec3::new(0.2, -0.1, 0.97), Vec3::new(0.9, 0.4, 0.1), Vec3::new(0.0, 1.0, 0.0)] {
            let n = n.normalize();
            let q = Quat::from_rotation_arc(Vec3::Z, n);
            for v in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(3.0, -2.0, 7.0)] {
                let (a, b) = (lean_onto(n, v), q * v);
                assert!((a - b).length() < 1e-4 * v.length().max(1.0), "{n} {v}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn the_shaders_plant_transform_matches_the_cpus() {
        let model = [Vec3::ZERO, Vec3::new(3.0, -1.0, 2.0), Vec3::new(-4.0, 2.5, 11.0), Vec3::new(0.5, 0.5, -1.0)];
        for fit in [false, true] {
            for p in [
                Plant { kind: 0, position: [10.0, 20.0, 30.0], normal: [0.3, -0.2, 0.9], yaw: 1.1, scale: [1.3, 0.8], shade: 1.0 },
                Plant { kind: 0, position: [-5.0, 2.0, 0.0], normal: [0.0, 0.0, 1.0], yaw: -2.7, scale: [0.6, 1.9], shade: 1.0 },
            ] {
                let t = plant_transform(&p, fit);
                let r = plant_record(&p, fit);
                for v in model {
                    let (a, b) = (shader_position(&r, v), t.transform_point3(v));
                    assert!((a - b).length() < 1e-3, "{fit} {v}: {a} vs {b}");
                }
            }
        }
    }

    #[test]
    fn plant_bounds_hold_every_vertex() {
        let s = shape(
            vec![Vec3::new(0.0, 0.0, -1.0), Vec3::new(6.0, -2.0, 4.0), Vec3::new(-3.0, 5.0, 14.0), Vec3::new(1.0, 1.0, 9.0)],
            vec![[0.0; 2]; 4],
            vec![[1.0; 4]; 4],
            vec![0, 1, 2, 1, 2, 3],
        );
        for fit in [false, true] {
            for p in [
                Plant { kind: 0, position: [100.0, 50.0, 7.0], normal: [0.5, 0.2, 0.8], yaw: 0.7, scale: [1.4, 1.2], shade: 1.0 },
                Plant { kind: 0, position: [0.0, 0.0, 0.0], normal: [-0.6, 0.0, 0.8], yaw: 4.0, scale: [0.5, 2.0], shade: 1.0 },
            ] {
                let (lo, hi) = plant_bounds(&s, &p, fit);
                let t = plant_transform(&p, fit);
                for v in &s.positions {
                    let w = t.transform_point3(*v);
                    assert!(w.cmpge(lo - 1e-3).all() && w.cmple(hi + 1e-3).all(), "{fit}: {w} outside {lo}..{hi}");
                }
            }
        }
    }

    #[test]
    fn model_vertices_become_records() {
        let r = proto_records(&[Vec3::new(1.0, 2.0, 3.0)], &[[0.25, 0.75]], &[[0.1, 0.2, 0.3, 0.4]]);
        assert_eq!(r, vec![[1.0, 2.0, 3.0, 0.4, 0.25, 0.75, 0.0, 0.0, 0.1, 0.2, 0.3, 0.0]]);
    }

    #[test]
    fn the_instanced_path_needs_vertex_storage_and_no_gl() {
        assert_eq!(instanced_check(false, false, true, 8), Ok(()));
        assert!(instanced_check(true, false, true, 8).is_err());
        assert!(instanced_check(false, true, true, 8).is_err());
        assert!(instanced_check(false, false, false, 8).is_err());
        assert!(instanced_check(false, false, true, 4).is_err());
    }

    #[test]
    fn instanced_defs_match_the_merged_meshes_attributes() {
        let main = instanced_defs(false, false, false);
        for d in ["GRASS_INSTANCED", "VERTEX_POSITIONS", "VERTEX_NORMALS", "VERTEX_UVS", "VERTEX_UVS_A", "VERTEX_UVS_B", "VERTEX_COLORS"] {
            assert!(main.contains(&d), "{d}");
        }
        assert!(!instanced_defs(true, false, false).contains(&"VERTEX_NORMALS"), "a depth prepass reads no normals");
        assert!(instanced_defs(true, true, false).contains(&"VERTEX_NORMALS"));
        assert!(instanced_defs(true, false, true).contains(&"GRASS_TUFT_NORMALS"));
    }
}
