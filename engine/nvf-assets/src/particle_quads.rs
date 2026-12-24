//! Particle squares made on the GPU: a system sends one small record a particle, and the vertex
//! shader (particle_quads.wesl) makes the square facing the camera from it.
//!
//! Why: a particle system's squares change every frame, and as a mesh of their own they cost far
//! more than their bytes. A rewritten `Mesh` is cloned into the render world, given a new place in
//! the vertex and index buffers, packed and written there, and its entity is extracted, given its
//! pipeline and queued again: about 33 µs a system and frame on the render thread [observed:
//! ideas/move-to-gpu.md, idea 5], besides 216 bytes a particle. Here every system of a frame goes
//! up in one write of 52 bytes a particle, and the meshes drawn never change.
//!
//! - **What is drawn.** Shared meshes of 32 to 8,192 nameless squares ([`CLASSES`]): a system wears
//!   the smallest that holds its particles, and the squares past its count draw nothing. They have
//!   the attributes of [`crate::particles::particle_mesh`], unused, so the pipelines get the same
//!   definitions and the material the same treatment as before, plus one that numbers the corners
//!   ([`ATTRIBUTE_QUAD_CORNER`]); [`specialize`] (called by `NifSurface::specialize`) sees it and
//!   puts this vertex shader in place of Bevy's.
//! - **What is sent.** One buffer (`MeshLayouts::nvf_quad_records`, in bevy_pbr's own mesh bind
//!   group) of 13-word records: first one for each system ([`QuadSlot`], named by the entity's
//!   `MeshTag`: the camera's axes, the system's middle, its count and first particle), then the
//!   particles, in the order the mesh had them. The two producers (nvforever's particles.rs and
//!   effect_particles.rs) each have a share of it ([`QuadPart`]), sent only in frames where that
//!   producer drew.
//! - **The order among blended shapes** is the one the meshes had. Bevy sorts by the centre of a
//!   mesh's box, which these meshes do not have; so the entity itself stands at that centre
//!   ([`QuadPart::close`] works it out from the same corners) and the particles are sent with it.
//!   [`place`] moves the entity after the frame's transforms were propagated.
//! - **When a system does not fit** (more than 8,192 particles, no room in the buffer, no slot, a
//!   place that is not a number) it wears its own mesh for that frame, as before.
//! - **The off switch**: `NVF_PARTICLE_QUADS=0` leaves the binding out and every system on its own
//!   mesh. So does a device whose shader stages read fewer than 16 storage buffers. Ribbons are
//!   not squares and keep their meshes.

use bevy::asset::{load_internal_asset, uuid_handle, RenderAssetUsages};
use bevy::camera::primitives::Aabb;
use bevy::ecs::system::SystemParam;
use bevy::mesh::{Indices, MeshTag, MeshVertexAttribute, MeshVertexBufferLayoutRef, PrimitiveTopology, VertexFormat};
use bevy::pbr::{MeshLayouts, MeshPipeline};
use bevy::prelude::*;
use bevy::render::render_resource::{RenderPipelineDescriptor, SpecializedMeshPipelineError};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems};
use std::sync::{Arc, Mutex, PoisonError};

/// particle_quads.wesl.
const SHADER: Handle<Shader> = uuid_handle!("d2a6f0c4-93be-4c1d-8a57-0e4b6c9f7a31");

/// The corner a vertex of the shared meshes is: the square's number × 4 + the corner.
pub const ATTRIBUTE_QUAD_CORNER: MeshVertexAttribute = MeshVertexAttribute::new("Quad_Corner", 0x4E56_4651_7561_6453, VertexFormat::Uint32);

/// The squares of the shared meshes. Four times from one to the next: a system changes meshes
/// seldom, and the squares it does not use cost the vertex stage next to nothing.
pub const CLASSES: [usize; 5] = [32, 128, 512, 2048, crate::particles::MAX_PARTICLES];

const RECORD_BYTES: usize = 52;
const _: () = assert!(RECORD_BYTES as u64 == MeshLayouts::NVF_QUAD_RECORD_BYTES);
/// Bits of a system's last word that hold its count; the rest is its first record.
const COUNT_BITS: u32 = 14;
const _: () = assert!(crate::particles::MAX_PARTICLES < 1 << COUNT_BITS && MeshLayouts::NVF_QUAD_RECORDS <= 1 << (32 - COUNT_BITS));

/// Which records are whose: the first of a share's systems, how many, and its end; its particles
/// start after its systems.
struct Share {
    first: u32,
    systems: u32,
    end: u32,
}

/// The model particle systems' share (nvforever particles.rs).
pub const SYSTEMS: usize = 0;
/// The effect shaders' share (nvforever effect_particles.rs).
pub const EFFECTS: usize = 1;
static SHARES: [Share; 2] = [Share { first: 0, systems: 2048, end: 49_152 }, Share { first: 49_152, systems: 512, end: MeshLayouts::NVF_QUAD_RECORDS as u32 }];

/// A particle's square, as the producers know it.
pub struct Square {
    pub pos: Vec3,
    /// Half its width.
    pub half: f32,
    /// Its turn in the plane that faces the camera (radians).
    pub angle: f32,
    /// Its part of the texture: left, width, top, height.
    pub rect: [f32; 4],
    /// Linear, as the vertex colour of its mesh was.
    pub color: [f32; 4],
}

/// A system's own record, kept while the system lives and used again after.
struct QuadSlot {
    index: u32,
    free: Arc<Mutex<Vec<u32>>>,
}

impl Drop for QuadSlot {
    fn drop(&mut self) {
        self.free.lock().unwrap_or_else(PoisonError::into_inner).push(self.index);
    }
}

/// How one system is drawn, kept by its producer.
#[derive(Default)]
pub struct QuadDraw {
    slot: Option<QuadSlot>,
    /// The shared mesh its entity wears; `None`: the system's own mesh.
    class: Option<usize>,
    /// Where its entity stands in its parent's space (the origin with its own mesh).
    at: Vec3,
    /// The camera's axes it was last sent with.
    basis: [Vec3; 3],
}

impl QuadDraw {
    /// Where its entity stands in its parent's space.
    pub fn at(&self) -> Vec3 {
        self.at
    }

    /// The camera's axes of its last frame, while it is drawn from records: the buffer holds one
    /// frame's particles, so a system left as it was is sent again.
    pub fn last_basis(&self) -> Option<[Vec3; 3]> {
        self.class.map(|_| self.basis)
    }
}

/// One producer's records of a frame, as bytes: its systems' and its particles'.
#[derive(Default)]
struct Sent {
    systems: Vec<u8>,
    particles: Vec<u8>,
    /// Written since they were last handed on.
    fresh: bool,
}

/// An entity to move, and the mesh to give it where that changes.
struct Move {
    entity: Entity,
    at: Vec3,
    mesh: Option<Handle<Mesh>>,
    tag: Option<u32>,
}

/// Totals for the log line.
#[derive(Default)]
struct Counts {
    systems: u64,
    particles: u64,
    bytes: u64,
    left_out: u64,
}

/// One producer's side: the records it sends this frame and the entities it moves.
pub struct QuadPart {
    on: bool,
    share: &'static Share,
    sent: Sent,
    free: Arc<Mutex<Vec<u32>>>,
    /// Slots given out so far; the freed ones are used first.
    slots: u32,
    moves: Vec<Move>,
    /// The system being sent: its first particle, the camera's axes, the point its draw is
    /// sorted by where that is given, else the box of its corners.
    first: usize,
    basis: [Vec3; 3],
    sort_at: Option<Vec3>,
    corners: (Vec3, Vec3),
    counts: Counts,
}

impl QuadPart {
    fn new(share: &'static Share) -> QuadPart {
        QuadPart { on: false, share, sent: Sent::default(), free: Arc::default(), slots: 0, moves: Vec::new(), first: 0, basis: [Vec3::ZERO; 3], sort_at: None, corners: (Vec3::ZERO, Vec3::ZERO), counts: Counts::default() }
    }

    fn particles(&self) -> usize {
        self.sent.particles.len() / RECORD_BYTES
    }

    /// A producer's frame begins: nothing sent yet.
    pub fn begin(&mut self) {
        self.sent.particles.clear();
    }

    /// Whether a system of `n` particles can be sent; then [`Self::push`] each and
    /// [`Self::close`] it. Its draw is sorted by `sort_at`, else by the centre of its squares' box.
    pub fn open(&mut self, n: usize, basis: [Vec3; 3], sort_at: Option<Vec3>) -> bool {
        let room = (self.share.end - self.share.first - self.share.systems) as usize;
        if !self.on || n > crate::particles::MAX_PARTICLES || self.particles() + n > room {
            return false;
        }
        self.first = self.particles();
        self.basis = basis;
        self.sort_at = sort_at;
        self.corners = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        self.sent.particles.reserve(n * RECORD_BYTES);
        true
    }

    /// The next particle of the system being sent.
    pub fn push(&mut self, q: &Square) {
        let (s, c) = q.angle.sin_cos();
        if self.sort_at.is_none() {
            // The corners as the meshes had them, for the box they were sorted by.
            let [right, up, _] = self.basis;
            let (x, y) = ((right * c + up * s) * q.half, (up * c - right * s) * q.half);
            for corner in [-x - y, x - y, x + y, -x + y] {
                let p = q.pos + corner;
                self.corners = (self.corners.0.min(p), self.corners.1.max(p));
            }
        }
        let ([u, w, v, h], [r, g, b, a]) = (q.rect, q.color);
        push_record(&mut self.sent.particles, [q.pos.x, q.pos.y, q.pos.z, c * q.half, s * q.half, u, w, v, h, r, g, b, a].map(f32::to_bits));
    }

    /// The system is sent: `entity` wears a shared mesh and stands at the point its draw is sorted
    /// by. False when it cannot be drawn this way (then nothing of it is sent, and
    /// [`Self::own_mesh`] is the producer's to call).
    pub fn close(&mut self, draw: &mut QuadDraw, entity: Entity, classes: &mut QuadMeshes, meshes: &mut Assets<Mesh>) -> bool {
        let n = self.particles() - self.first;
        // The very centre Bevy takes of a mesh's box (`Aabb::enclosing`).
        let at = self.sort_at.unwrap_or_else(|| Aabb::from_min_max(self.corners.0, self.corners.1).center.into());
        if n == 0 || !at.is_finite() || !self.take_slot(draw) {
            self.sent.particles.truncate(self.first * RECORD_BYTES);
            return false;
        }
        let Some(slot) = &draw.slot else { return false };
        let class = class_for(n, draw.class);
        let [right, up, back] = self.basis;
        let first = self.share.first + self.share.systems + self.first as u32;
        let axes = [right.x, right.y, right.z, up.x, up.y, up.z, back.x, back.y, back.z, at.x, at.y, at.z].map(f32::to_bits);
        let mut words = [0; 13];
        words[..12].copy_from_slice(&axes);
        words[12] = (first << COUNT_BITS) | n as u32;
        let place = slot.index as usize * RECORD_BYTES;
        if self.sent.systems.len() < place + RECORD_BYTES {
            self.sent.systems.resize(place + RECORD_BYTES, 0);
        }
        self.sent.systems[place..place + RECORD_BYTES].copy_from_slice(&record(words));
        self.sent.fresh = true;
        if draw.class != Some(class) || draw.at != at {
            let changed = draw.class != Some(class);
            self.moves.push(Move { entity, at, mesh: changed.then(|| classes.mesh(class, meshes)), tag: changed.then_some(self.share.first + slot.index) });
        }
        (draw.class, draw.at, draw.basis) = (Some(class), at, self.basis);
        self.counts.systems += 1;
        self.counts.particles += n as u64;
        true
    }

    /// The system is drawn from its own mesh (`mesh`, whose vertices are in its parent's space).
    pub fn own_mesh(&mut self, draw: &mut QuadDraw, entity: Entity, mesh: &Handle<Mesh>) {
        self.counts.left_out += u64::from(self.on);
        if draw.class.take().is_some() {
            draw.at = Vec3::ZERO;
            self.moves.push(Move { entity, at: Vec3::ZERO, mesh: Some(mesh.clone()), tag: None });
        }
    }

    fn take_slot(&mut self, draw: &mut QuadDraw) -> bool {
        if draw.slot.is_some() {
            return true;
        }
        let freed = self.free.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let index = match freed {
            Some(i) => i,
            None if self.slots < self.share.systems => {
                self.slots += 1;
                self.slots - 1
            }
            None => return false,
        };
        draw.slot = Some(QuadSlot { index, free: self.free.clone() });
        true
    }
}

fn record(words: [u32; 13]) -> [u8; RECORD_BYTES] {
    let mut out = [0; RECORD_BYTES];
    for (to, word) in out.chunks_exact_mut(4).zip(words) {
        to.copy_from_slice(&word.to_ne_bytes());
    }
    out
}

fn push_record(to: &mut Vec<u8>, words: [u32; 13]) {
    to.extend_from_slice(&record(words));
}

/// The smallest shared mesh for `n` squares; the one worn as long as `n` fills half of the next
/// smaller, so that a count about a boundary does not change meshes every frame.
fn class_for(n: usize, worn: Option<usize>) -> usize {
    let least = CLASSES.iter().position(|&c| n <= c).unwrap_or(CLASSES.len() - 1);
    match worn {
        Some(w) if w > least && n * 2 > CLASSES[w - 1] => w,
        _ => least,
    }
}

/// The shared meshes, each made when a system first needs it.
#[derive(Default)]
pub struct QuadMeshes([Option<Handle<Mesh>>; CLASSES.len()]);

impl QuadMeshes {
    fn mesh(&mut self, class: usize, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        self.0[class]
            .get_or_insert_with(|| {
                let mesh = meshes.add(quad_mesh(CLASSES[class]));
                // Its first system is drawn this frame: not behind a streaming backlog.
                bevy::render::render_asset::nvf_prepare_at_once(mesh.id());
                mesh
            })
            .clone()
    }
}

/// `n` nameless squares: the attributes of `particle_mesh`, all zero, and the corners' numbers.
fn quad_mesh(n: usize) -> Mesh {
    let mut m = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
    m.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; n * 4]);
    m.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0f32, 0.0, 1.0]; n * 4]);
    m.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; n * 4]);
    m.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; n * 4]);
    m.insert_attribute(ATTRIBUTE_QUAD_CORNER, (0..n as u32 * 4).collect::<Vec<u32>>());
    m.insert_indices(Indices::U32((0..n as u32).flat_map(|q| [0, 1, 2, 0, 2, 3].map(|c| q * 4 + c)).collect()));
    m
}

/// The main world's side: what the producers send this frame.
#[derive(Resource)]
pub struct ParticleQuads {
    meshes: QuadMeshes,
    parts: [QuadPart; 2],
    frames: u32,
}

impl Default for ParticleQuads {
    fn default() -> Self {
        ParticleQuads { meshes: QuadMeshes::default(), parts: [QuadPart::new(&SHARES[SYSTEMS]), QuadPart::new(&SHARES[EFFECTS])], frames: 0 }
    }
}

impl ParticleQuads {
    /// Whether systems are drawn from records: the device has the buffer, and
    /// `NVF_PARTICLE_QUADS` is not `0`.
    pub fn on(&self) -> bool {
        self.parts[0].on
    }

    /// Switch it (the picture tests draw both ways in one process).
    pub fn set_on(&mut self, on: bool) {
        for part in &mut self.parts {
            part.on = on;
        }
    }

    /// Producer `part`'s side ([`SYSTEMS`], [`EFFECTS`]) and the shared meshes.
    pub fn part(&mut self, part: usize) -> (&mut QuadPart, &mut QuadMeshes) {
        (&mut self.parts[part], &mut self.meshes)
    }
}

/// The entities [`place`] moves.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub struct Placed<'w, 's> {
    entities: ParamSet<'w, 's, (
        Query<'w, 's, &'static GlobalTransform>,
        Query<'w, 's, (&'static mut Transform, &'static mut GlobalTransform, &'static mut Mesh3d, Option<&'static ChildOf>)>,
    )>,
}

/// Move producer `PART`'s entities to where [`QuadPart::close`] put them. After the producer and
/// after this frame's transforms were propagated, so the entity's `GlobalTransform` is written
/// here as well, from its parent's (the next propagation comes to the same); before visibility
/// and the asset events, like the producers.
pub fn place<const PART: usize>(mut commands: Commands, quads: Option<ResMut<ParticleQuads>>, mut placed: Placed) {
    let Some(mut quads) = quads else { return };
    if quads.parts[PART].moves.is_empty() {
        return;
    }
    for m in quads.parts[PART].moves.drain(..) {
        let parent = placed.entities.p1().get(m.entity).ok().and_then(|(.., parent)| parent.map(ChildOf::parent));
        let above = parent.and_then(|p| placed.entities.p0().get(p).ok().copied()).unwrap_or_default();
        // Gone with the world root (a load): nothing to move.
        let mut all = placed.entities.p1();
        let Ok((mut local, mut global, mut worn, _)) = all.get_mut(m.entity) else { continue };
        *local = Transform::from_translation(m.at);
        *global = above.mul_transform(*local);
        if let Some(mesh) = m.mesh {
            worn.0 = mesh;
        }
        if let Some(tag) = m.tag {
            commands.entity(m.entity).try_insert(MeshTag::new(tag));
        }
    }
}

/// The render world's side: the records on their way to the buffer.
#[derive(Resource, Default)]
struct SentQuads([Sent; 2]);

/// Take what the producers sent, giving them last frame's memory back: nothing is copied.
fn take_records(mut main: ResMut<MainWorld>, mut sent: ResMut<SentQuads>) {
    let Some(mut quads) = main.get_resource_mut::<ParticleQuads>() else { return };
    for (part, sent) in quads.parts.iter_mut().zip(&mut sent.0) {
        if part.sent.fresh {
            std::mem::swap(&mut part.sent, sent);
            part.sent.fresh = false;
            part.counts.bytes += (sent.systems.len() + sent.particles.len()) as u64;
        }
    }
}

/// Write them. A producer that sent nothing leaves its share as it was.
fn write_records(mut sent: ResMut<SentQuads>, pipeline: Option<Res<MeshPipeline>>, queue: Res<RenderQueue>) {
    let Some(buffer) = pipeline.as_ref().and_then(|p| p.mesh_layouts.nvf_quad_records.as_ref()) else { return };
    for (sent, share) in sent.0.iter_mut().zip(&SHARES) {
        if !std::mem::take(&mut sent.fresh) {
            continue;
        }
        let at = |record: u32| u64::from(record) * RECORD_BYTES as u64;
        queue.write_buffer(buffer, at(share.first), &sent.systems);
        queue.write_buffer(buffer, at(share.first + share.systems), &sent.particles);
    }
}

/// `NVF_LESS_CPU_STATS=1`: a line every 300 frames.
fn log_counts(mut quads: ResMut<ParticleQuads>) {
    quads.frames += 1;
    if quads.frames < 300 {
        return;
    }
    let frames = std::mem::take(&mut quads.frames);
    let mut all = Counts::default();
    for part in &mut quads.parts {
        let c = std::mem::take(&mut part.counts);
        all = Counts { systems: all.systems + c.systems, particles: all.particles + c.particles, bytes: all.bytes + c.bytes, left_out: all.left_out + c.left_out };
    }
    info!("{}", counts_line(frames, quads.on(), &all));
}

fn counts_line(frames: u32, on: bool, c: &Counts) -> String {
    let a = |n: u64| n as f64 / f64::from(frames.max(1));
    // A particle's four corners and six indices in a mesh.
    let meshes = c.particles * (4 * 48 + 6 * 4);
    format!(
        "less cpu, particle quads: {}; a frame: {:.1} systems of {:.0} particles sent as {:.1} KB of records, not {:.1} KB of rewritten meshes; {:.2} systems on a mesh of their own; over {frames} frames",
        if on { "on" } else { "off" },
        a(c.systems),
        a(c.particles),
        a(c.bytes) / 1024.0,
        a(meshes) / 1024.0,
        a(c.left_out)
    )
}

/// The shared meshes' pipelines take particle_quads.wesl for their vertex shader; every other
/// pipeline is left alone. First of what `NifSurface::specialize` does.
pub fn specialize(descriptor: &mut RenderPipelineDescriptor, layout: &MeshVertexBufferLayoutRef) -> Result<(), SpecializedMeshPipelineError> {
    if layout.0.contains(ATTRIBUTE_QUAD_CORNER) {
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[ATTRIBUTE_QUAD_CORNER.at_shader_location(0)])?];
        descriptor.vertex.shader = SHADER;
    }
    Ok(())
}

/// Added by `NifMaterialPlugin`.
pub struct ParticleQuadsPlugin;

impl Plugin for ParticleQuadsPlugin {
    fn build(&self, app: &mut App) {
        load_internal_asset!(app, SHADER, "particle_quads.wesl", |s, _| Shader::from_wesl(s, "embedded://nvf_assets/particle_quads.wesl"));
        app.init_resource::<ParticleQuads>();
        if crate::morph::MorphCounts::wanted() {
            app.add_systems(Last, log_counts);
        }
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render
                .init_resource::<SentQuads>()
                .add_systems(ExtractSchedule, take_records)
                .add_systems(Render, write_records.in_set(RenderSystems::PrepareResources));
        }
    }

    /// The device is there by now.
    fn finish(&self, app: &mut App) {
        let fits = app.world().get_resource::<RenderDevice>().is_some_and(|d| MeshLayouts::nvf_quad_records_fit(&d.limits()));
        app.world_mut().resource_mut::<ParticleQuads>().set_on(fits);
    }
}

/// What particle_quads.wesl makes of the records, worked out on the CPU: the tests hold it
/// against the meshes that were rewritten before.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use super::*;

    /// One corner as the vertex shader leaves it, its place in the space of the entity's parent.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Corner {
        pub position: Vec3,
        pub normal: Vec3,
        pub uv: [f32; 2],
        pub color: [f32; 4],
    }

    /// The corners that draw something of `draw`'s system, from the records producer `part` sent
    /// last and nothing took yet; `None` while the system wears its own mesh.
    pub fn corners(quads: &ParticleQuads, part: usize, draw: &QuadDraw) -> Option<Vec<Corner>> {
        let class = draw.class?;
        let part = &quads.parts[part];
        // The tag its entity has, and the buffer as the shader indexes it.
        let tag = part.share.first + draw.slot.as_ref()?.index;
        let record = |at: u32| -> [u32; 13] {
            let first_particle = part.share.first + part.share.systems;
            let (from, at) = if at < first_particle { (&part.sent.systems, at - part.share.first) } else { (&part.sent.particles, at - first_particle) };
            let bytes = &from[at as usize * RECORD_BYTES..][..RECORD_BYTES];
            std::array::from_fn(|k| u32::from_ne_bytes(bytes[k * 4..][..4].try_into().unwrap()))
        };
        let float = |words: &[u32; 13], k: usize| f32::from_bits(words[k]);
        let vec3 = |words: &[u32; 13], k: usize| Vec3::new(float(words, k), float(words, k + 1), float(words, k + 2));
        let system = record(tag);
        let (right, up, back, centre) = (vec3(&system, 0), vec3(&system, 3), vec3(&system, 6), vec3(&system, 9));
        let mut out = Vec::new();
        for vertex in 0..CLASSES[class] as u32 * 4 {
            let (quad, corner) = (vertex >> 2, vertex & 3);
            if quad >= system[12] & ((1 << COUNT_BITS) - 1) {
                continue;
            }
            let q = record((system[12] >> COUNT_BITS) + quad);
            let (across, along) = (float(&q, 3), float(&q, 4));
            let (x, y) = (right * across + up * along, up * across - right * along);
            let (to_the_right, to_the_top) = (corner == 1 || corner == 2, corner >= 2);
            let position = (vec3(&q, 0) - centre) + if to_the_right { x } else { -x } + if to_the_top { y } else { -y };
            let [u, w, v, h] = [5, 6, 7, 8].map(|k| float(&q, k));
            out.push(Corner {
                position: position + draw.at,
                normal: back,
                uv: [if to_the_right { u + w } else { u }, if to_the_top { v } else { v + h }],
                color: [9, 10, 11, 12].map(|k| float(&q, k)),
            });
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASIS: [Vec3; 3] = [Vec3::X, Vec3::Z, Vec3::NEG_Y];

    fn square(i: usize) -> Square {
        Square { pos: Vec3::new(i as f32, 0.0, 0.0), half: 1.0, angle: 0.0, rect: [0.0, 1.0, 0.0, 1.0], color: [1.0; 4] }
    }

    fn on() -> ParticleQuads {
        let mut q = ParticleQuads::default();
        q.set_on(true);
        q
    }

    /// Send a system of `n`; whether it went.
    fn send(q: &mut ParticleQuads, part: usize, draw: &mut QuadDraw, n: usize, meshes: &mut Assets<Mesh>) -> bool {
        let (part, classes) = q.part(part);
        if !part.open(n, BASIS, None) {
            return false;
        }
        (0..n).for_each(|i| part.push(&square(i)));
        part.close(draw, Entity::PLACEHOLDER, classes, meshes)
    }

    #[test]
    fn a_count_about_a_boundary_does_not_change_meshes() {
        assert_eq!([1, 32, 33, 128, 129, 8192].map(|n| class_for(n, None)), [0, 0, 1, 1, 2, 4]);
        // Grown at once, given back at half of the next smaller.
        assert_eq!(class_for(33, Some(0)), 1);
        assert_eq!([32, 17, 16].map(|n| class_for(n, Some(1))), [1, 1, 0]);
        assert_eq!(class_for(3, Some(4)), 0);
        assert_eq!(class_for(8192, Some(4)), 4);
    }

    #[test]
    fn the_shared_meshes_number_their_corners_and_have_a_particle_meshs_attributes() {
        let (m, one) = (quad_mesh(2), crate::particles::particle_mesh());
        for (attribute, _) in one.attributes() {
            assert!(m.attribute(attribute.id).is_some(), "{}", attribute.name);
        }
        assert!(matches!(m.attribute(ATTRIBUTE_QUAD_CORNER), Some(bevy::mesh::VertexAttributeValues::Uint32(v)) if *v == [0, 1, 2, 3, 4, 5, 6, 7]));
        assert!(matches!(m.indices(), Some(Indices::U32(v)) if *v == [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]));
    }

    /// What does not fit is refused whole, and leaves what was sent before it alone.
    #[test]
    fn a_system_that_does_not_fit_is_refused_and_the_others_stay() {
        let (mut q, mut meshes) = (on(), Assets::<Mesh>::default());
        let (mut first, mut big, mut last) = (QuadDraw::default(), QuadDraw::default(), QuadDraw::default());
        assert!(send(&mut q, EFFECTS, &mut first, 3, &mut meshes));
        assert!(!send(&mut q, EFFECTS, &mut big, crate::particles::MAX_PARTICLES + 1, &mut meshes), "more than the largest mesh");
        assert!(send(&mut q, EFFECTS, &mut big, 8000, &mut meshes));
        assert!(!send(&mut q, EFFECTS, &mut last, 7900, &mut meshes), "no room left in the share");
        assert!(last.last_basis().is_none());
        assert!(send(&mut q, EFFECTS, &mut last, 2, &mut meshes), "a small one still fits");
        let count = |d: &QuadDraw| test_support::corners(&q, EFFECTS, d).map(|c| (c.len(), c[0].position, c[c.len() - 1].position));
        let ends = |n: f32| (Vec3::new(-1.0, 0.0, -1.0), Vec3::new(n - 2.0, 0.0, 1.0));
        for (d, n) in [(&first, 3), (&big, 8000), (&last, 2)] {
            let (a, b) = ends(n as f32);
            assert_eq!(count(d), Some((n * 4, a, b)));
        }
        // A place that is not a number: refused, nothing of it kept.
        let sent = q.part(EFFECTS).0.particles();
        let (part, classes) = q.part(EFFECTS);
        assert!(part.open(1, BASIS, None));
        part.push(&Square { pos: Vec3::NAN, ..square(0) });
        assert!(!part.close(&mut QuadDraw::default(), Entity::PLACEHOLDER, classes, &mut meshes));
        assert_eq!(part.particles(), sent);
        // The next frame has all the room again.
        part.begin();
        assert!(send(&mut q, EFFECTS, &mut last, 7900, &mut meshes));
    }

    /// A system gone gives its slot to the next; with all slots out the next is refused.
    #[test]
    fn slots_are_used_again_and_run_out() {
        let (mut q, mut meshes) = (on(), Assets::<Mesh>::default());
        let slots = SHARES[EFFECTS].systems as usize;
        let mut all: Vec<QuadDraw> = (0..=slots).map(|_| QuadDraw::default()).collect();
        for (i, draw) in all.iter_mut().enumerate() {
            assert_eq!(send(&mut q, EFFECTS, draw, 1, &mut meshes), i < slots, "system {i}");
        }
        let gone = all.remove(7).slot.as_ref().unwrap().index;
        assert!(send(&mut q, EFFECTS, all.last_mut().unwrap(), 1, &mut meshes));
        assert_eq!(all.last().unwrap().slot.as_ref().unwrap().index, gone);
        let mut taken: Vec<u32> = all.iter().map(|d| d.slot.as_ref().unwrap().index).collect();
        taken.sort_unstable();
        assert_eq!(taken, (0..slots as u32).collect::<Vec<_>>(), "no slot is had twice");
    }

    #[test]
    fn the_log_line_gives_a_frames_share() {
        let c = Counts { systems: 600, particles: 60_000, bytes: 3_200_000, left_out: 3 };
        let line = counts_line(300, true, &c);
        assert_eq!(line, "less cpu, particle quads: on; a frame: 2.0 systems of 200 particles sent as 10.4 KB of records, not 42.2 KB of rewritten meshes; 0.01 systems on a mesh of their own; over 300 frames");
    }
}
