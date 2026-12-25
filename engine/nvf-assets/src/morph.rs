//! Vertex morphs on models (docs/spec-notes/vertex-morphs.md): a shape's
//! `NiGeomMorpherController` blends its `NiMorphData` targets by weights over time
//! (waving flags, sagging wires, the Big MT's holograms).
//!
//! A morphing shape's mesh is kept in the main world too (its usage includes
//! `MAIN_WORLD`), registered here by asset id when the model is prepared
//! (`ModelCtx::prepare`), and rewritten from the shared clock: every placed
//! copy of a model shares its free-morph meshes, so they all wave in step [hypothesis: the original's
//! controllers run on the game's clock the same way; no capture has compared two flags].
//! [design, #5231] A registered mesh is rewritten only in frames where an entity drawing it
//! ([`MorphUser`], marked by [`mark_morph_user`] when its `Mesh3d` is inserted) is visible
//! in the hierarchy (`InheritedVisibility`, this frame's): the model cache keeps a model's
//! meshes after its cells are unloaded, and nothing on screen needs those. The system runs
//! in `PostUpdate` between visibility propagation and the asset events, so a shape that
//! comes back is written for the current clock in the frame it is drawn again.
//! Normals are left as stored: every morph controller of the base archives has
//! `morpher_flags` UPDATE_NORMALS_DISABLED [observed: `examples/morph_survey.rs`;
//! documented: nif.xml GeomMorpherFlags].
//! [design, #2685] Manager-controlled morphs instead use private meshes and the
//! active rig sequence clock (`play_sequence_morphs`), including its held endpoint.
//!
//! Only shapes in view are written
//! -------------------------------
//! [design] A rewritten mesh is copied to the render world, packed and uploaded again, and
//! every entity drawing it is extracted and queued again: the whole price is paid for a flag
//! behind the player's back too. So a shape no camera can see is left with the pose of its
//! last write ([`MorphViews`], this frame's frusta). Nothing stale is seen, because the test
//! runs after the frusta are up to date and before the asset events: the frame that turns to
//! a shape writes it for the current clock. The test errs toward writing: the shape is taken
//! larger than it is, with a margin that grows with its distance, and with its shadow (its
//! bounds swept along each directional light), so that a flag behind the player whose shadow
//! lies on the ground ahead goes on waving there. `NVF_MORPH_IN_VIEW=0` writes every shown
//! shape wherever it is, as before.
//!
//! Only their vertices are sent
//! ----------------------------
//! [design] A morph moves vertices and nothing else, so its mesh need not count as a changed
//! asset, which would send all of it to the render world as if it were new and have every
//! entity drawing it looked at again ([`VertexWriter`], vendored bevy_render's
//! `mesh/nvf_vertices.rs`). What does depend on the pose is the entities' bounds, which are
//! written here then ([`Bounds`]); whatever follows a change of bounds (a lamp's held
//! shadow map) goes on seeing one. `NVF_VERTICES_IN_PLACE=0`: a changed mesh, as before.

use crate::anim_play::{OwnCycle, Playing};
use bevy::camera::primitives::{Aabb, Frustum, MeshAabb};
use bevy::camera::visibility::{DynamicSkinnedMeshBounds, NoAutoAabb, NoFrustumCulling};
use bevy::ecs::query::QueryData;
use bevy::ecs::system::SystemParam;
use bevy::math::Vec3A;
use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use bevy::render::mesh::NvfMovedVertices;
use bevy::shape::HalfSpace;
use fnv_nif::anim::{GeomMorpher, Sequence, ValueTrack};
use bevy::platform::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

/// How much larger than its bounds a shape is taken: its bounds are those of its last
/// written pose, and a waving flag leaves them.
const VIEW_GROWTH: f32 = 1.5;
/// Game units added to that: near shadows of lamps, a camera moved after the test.
const VIEW_MARGIN: f32 = 512.0;
/// And this share of its distance (about six degrees), so that a turn meets a shape already
/// in motion and its upload is not one more thing to do in the frame that shows it.
const VIEW_TURN: f32 = 0.1;
/// How far along a directional light's rays a shape's shadow is followed. A flag 1,000
/// units up throws one this long with the sun 14 degrees above the horizon.
const SHADOW_REACH: f32 = 4096.0;

/// Overrides `NVF_MORPH_IN_VIEW` (the tests run both ways in one process).
#[derive(Resource, Clone, Copy)]
pub struct MorphInView(pub bool);

/// `NVF_MORPH_IN_VIEW`, read once: on unless it is `0`.
pub fn in_view_from_env() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_MORPH_IN_VIEW").is_none_or(|v| v != "0"))
}

/// Overrides `NVF_VERTICES_IN_PLACE` (the tests run both ways in one process).
#[derive(Resource, Clone, Copy)]
pub struct VerticesInPlace(pub bool);

/// `NVF_VERTICES_IN_PLACE`, read once: on unless it is `0`.
fn in_place_from_env() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NVF_VERTICES_IN_PLACE").is_none_or(|v| v != "0"))
}

/// Puts new positions on meshes that are drawn (module notes, "Only their vertices are sent").
#[derive(SystemParam)]
pub struct VertexWriter<'w> {
    pub meshes: ResMut<'w, Assets<Mesh>>,
    setting: Option<Res<'w, VerticesInPlace>>,
    /// Not there without a renderer.
    moved: Option<Res<'w, NvfMovedVertices>>,
}

/// What [`VertexWriter::put`] did.
#[derive(Debug, PartialEq)]
pub enum Put {
    /// The mesh is gone, or has another number of vertices: nothing.
    Not,
    /// The mesh is a changed asset now, and everything follows from that.
    Changed,
    /// Its vertices are written over the old ones; those drawing it need these bounds
    /// ([`Bounds`]).
    InPlace(Option<Aabb>),
}

impl VertexWriter<'_> {
    /// `positions` for `mesh`'s vertices.
    pub fn put(&mut self, mesh: AssetId<Mesh>, positions: Vec<[f32; 3]>) -> Put {
        if self.meshes.get(mesh).is_none_or(|m| m.count_vertices() != positions.len()) {
            return Put::Not;
        }
        let positions = VertexAttributeValues::Float32x3(positions);
        if let Some(moved) = self.moved.as_ref().filter(|_| self.setting.as_ref().map_or_else(in_place_from_env, |s| s.0)) {
            let Some(to) = self.meshes.get_mut_untracked(mesh) else { return Put::Not };
            // Otherwise compressed: the whole mesh.
            if let Some(old @ VertexAttributeValues::Float32x3(_)) = to.attribute_mut(Mesh::ATTRIBUTE_POSITION) {
                *old = positions;
                moved.push(mesh);
                return Put::InPlace(to.get_aabb());
            }
        }
        let Some(mut to) = self.meshes.get_mut(mesh) else { return Put::Not };
        to.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        Put::Changed
    }
}

/// The bounds of an entity drawing a morphing mesh.
#[derive(QueryData)]
#[query_data(mutable)]
pub struct Bounds {
    pub aabb: Option<&'static mut Aabb>,
    unculled: Has<NoFrustumCulling>,
    by_hand: Has<NoAutoAabb>,
    by_skin: Has<DynamicSkinnedMeshBounds>,
}

impl BoundsItem<'_, '_> {
    /// The entity's mesh was written in place ([`Put::InPlace`]): its bounds are what Bevy's
    /// `calculate_bounds` gives a changed mesh. Where that leaves them alone (nobody asks for
    /// them, another system works them out) they only count as written, as they did.
    pub fn put(self, new: Option<Aabb>) {
        let kept = self.unculled || self.by_hand || self.by_skin;
        match (self.aabb, new) {
            (Some(mut b), Some(new)) if !kept => *b = new,
            (Some(mut b), _) => b.set_changed(),
            _ => {}
        }
    }
}

/// What decides whether a morphing shape is in view: every 3D camera with its frustum, and
/// the directional lights, whose shadows reach into views the shape itself is not in.
#[derive(SystemParam)]
pub struct MorphViews<'w, 's> {
    setting: Option<Res<'w, MorphInView>>,
    cameras: Query<'w, 's, (&'static Camera, &'static GlobalTransform, &'static Frustum), With<Camera3d>>,
    suns: Query<'w, 's, &'static GlobalTransform, With<DirectionalLight>>,
}

impl MorphViews<'_, '_> {
    /// Whether shapes out of view are left alone at all.
    pub fn on(&self) -> bool {
        self.setting.as_ref().map_or_else(in_view_from_env, |s| s.0)
    }

    /// This frame's views into `eyes`, whose lists are kept from frame to frame.
    pub fn read(&self, eyes: &mut MorphEyes) {
        eyes.cameras.clear();
        eyes.suns.clear();
        eyes.everything = !self.on();
        if eyes.everything {
            return;
        }
        for (_, g, f) in self.cameras.iter().filter(|(c, ..)| c.is_active) {
            // The sides only: a shape past the far plane may still throw a shadow, and the
            // near plane is behind the sides for everything not in them.
            let sides = [f.half_spaces[0], f.half_spaces[1], f.half_spaces[2], f.half_spaces[3]];
            // A side whose normal is not about unit length (zero, NaN) was never set: this
            // camera's view is not known yet, so everything counts as in it.
            if sides.iter().any(|h| h.normal().length_squared().partial_cmp(&0.25) != Some(std::cmp::Ordering::Greater)) {
                eyes.everything = true;
                return;
            }
            eyes.cameras.push((g.translation_vec3a(), sides));
        }
        // No camera (a test, the first frames): in doubt, written.
        eyes.everything = eyes.cameras.is_empty();
        eyes.suns.extend(self.suns.iter().map(|g| Vec3A::from(*g.forward()) * SHADOW_REACH));
    }
}

/// The views of one frame, read by [`MorphViews::read`].
#[derive(Default)]
pub struct MorphEyes {
    /// The switch is off, or the views are not known: every shape counts as in view.
    everything: bool,
    /// Each active camera's place and its frustum's four sides.
    cameras: Vec<(Vec3A, [HalfSpace; 4])>,
    /// Each directional light's rays, as long as a shadow is followed.
    suns: Vec<Vec3A>,
}

impl MorphEyes {
    /// Whether some camera may see the ball at `centre` (world space), or its shadow, with
    /// the margins above. True when in doubt (a value not finite included).
    pub fn may_see(&self, centre: Vec3A, radius: f32) -> bool {
        self.everything
            || self.cameras.iter().any(|(eye, sides)| {
                let r = radius * VIEW_GROWTH + VIEW_MARGIN + centre.distance(*eye) * VIEW_TURN;
                // Outside when the ball is behind one side all along every light's ray: the
                // distance to a plane is linear, so the ends of the ray decide.
                !sides.iter().any(|side| {
                    let n = side.normal();
                    let here = n.dot(centre) + side.d();
                    let nearest = self.suns.iter().fold(here, |best, ray| best.max(here + n.dot(*ray)));
                    nearest < -r
                })
            })
    }

    /// [`Self::may_see`] for a shape with its bounds and placement; true without either.
    pub fn may_see_shape(&self, placed: Option<&GlobalTransform>, bounds: Option<&Aabb>) -> bool {
        match (placed, bounds) {
            _ if self.everything => true,
            (Some(g), Some(b)) => self.may_see(g.affine().transform_point3a(b.center), g.radius_vec3a(b.half_extents)),
            _ => true,
        }
    }
}

/// `NVF_LESS_CPU_STATS=1`: morphing meshes written and left alone out of view, summed until
/// the next line. Faces (nvforever's lips.rs) count here too.
#[derive(Default)]
pub struct MorphCounts {
    written: AtomicU32,
    left: AtomicU32,
    frames: AtomicU32,
}

pub static MORPH_COUNTS: MorphCounts = MorphCounts { written: AtomicU32::new(0), left: AtomicU32::new(0), frames: AtomicU32::new(0) };

impl MorphCounts {
    pub fn wanted() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("NVF_LESS_CPU_STATS").is_some_and(|v| v == "1"))
    }

    pub fn add(&self, written: u32, left: u32) {
        if written > 0 {
            self.written.fetch_add(written, Relaxed);
        }
        if left > 0 {
            self.left.fetch_add(left, Relaxed);
        }
    }

    /// One frame over; the line every 300 of them.
    fn frame(&self) {
        if !Self::wanted() || self.frames.fetch_add(1, Relaxed) + 1 < 300 {
            return;
        }
        let frames = self.frames.swap(0, Relaxed);
        let (written, left) = (self.written.swap(0, Relaxed), self.left.swap(0, Relaxed));
        let (in_place, whole) = bevy::render::mesh::nvf_moved_vertices();
        info!("less cpu, morphs in view: {written} flag, wire and face meshes written, {left} left alone out of view, in {frames} frames; since the start {in_place} written in place, {whole} handed back to go whole");
    }
}

/// [design, #2685] Manager morphs retain each named sequence's weights, including
/// non-repeating CLAMP tracks. Their time comes directly from the rig's Playing.
#[derive(Debug)]
pub struct SequenceMorph {
    shape: String,
    sequences: Vec<(String, GeomMorpher)>,
}

impl SequenceMorph {
    pub fn bind(g: &GeomMorpher, sequences: &[Sequence], shape: &str) -> Option<Self> {
        if g.flags & 0x20 == 0 || !g.relative || g.morphs.len() < 2 || g.morphs.iter().any(|m| m.vectors.len() != g.num_vertices) {
            return None;
        }
        let sequences: Vec<_> = sequences.iter().filter_map(|s| {
            let name = s.name.as_ref()?;
            let mut bound = g.clone();
            (bound.take_sequence(s, shape) > 0 && bound.moves()).then(|| (name.clone(), bound))
        }).collect();
        (!sequences.is_empty()).then(|| Self { shape: shape.into(), sequences })
    }

    pub fn num_vertices(&self) -> usize {
        self.sequences[0].1.num_vertices
    }
}

/// [design, #2685] One rig shape's private mesh and the morph weights it was last
/// written for. The source stays shared until the first sample, then only this entity's
/// copy changes.
#[derive(Component)]
pub struct PlayingMorph {
    root: Entity,
    morph: Arc<SequenceMorph>,
    own: bool,
    /// The sequence and weights of the last write: the private copy holds their pose
    /// (nothing else writes it), so equal weights mean nothing to write.
    last: Option<(usize, Vec<f32>)>,
    logged: HashSet<String>,
    /// Private meshes written, summed over frames (the tests count them).
    pub writes: u64,
}

impl PlayingMorph {
    pub fn new(root: Entity, morph: Arc<SequenceMorph>) -> Self {
        Self { root, morph, own: false, last: None, logged: HashSet::new(), writes: 0 }
    }
}

/// [design, #2685] Sample after the rig advances: held and restored CLAMP endpoints
/// use the same sequence_time as alpha/UV. Independent references never share writes.
/// [design, #5231] A shape hidden in the hierarchy this frame (`InheritedVisibility`) is
/// not written, and a shape whose weights equal those of its last write is not touched
/// (no `AssetEvent::Modified`, so no re-upload); weights are compared before any
/// positions are computed. A hidden shape's copy keeps the pose of its last write, so
/// the first frame it is shown again writes it only if the weights moved meanwhile. So
/// does one out of view ([`MorphViews`]).
/// Scheduled like [`play_vertex_morphs`]: `PostUpdate`, after visibility propagation and
/// before the asset events.
#[allow(clippy::type_complexity)]
pub fn play_sequence_morphs(
    players: Query<&Playing>,
    mut shapes: Query<(&mut Mesh3d, &mut PlayingMorph, Option<&InheritedVisibility>, Option<&GlobalTransform>, Bounds)>,
    mut writer: VertexWriter,
    mut weights: Local<Vec<f32>>,
    views: MorphViews,
    mut eyes: Local<MorphEyes>,
) {
    if shapes.is_empty() {
        return;
    }
    views.read(&mut eyes);
    let (mut written, mut left) = (0, 0);
    for (mut handle, mut state, visible, placed, bounds) in &mut shapes {
        if visible.is_some_and(|v| !v.get()) {
            continue;
        }
        let Ok(p) = players.get(state.root) else { continue };
        let Some(index) = state.morph.sequences.iter().position(|(name, _)| name.eq_ignore_ascii_case(&p.name)) else { continue };
        let morph = state.morph.clone();
        let (_, g) = &morph.sequences[index];
        let t = p.sequence_time();
        weights.clear();
        weights.extend((0..g.morphs.len()).map(|i| g.weight_at(i, t)));
        if state.own && state.last.as_ref().is_some_and(|(i, w)| *i == index && *w == *weights) {
            continue;
        }
        // After the weights, so that a shape held still is not counted as work saved. `last`
        // stays what the mesh shows, so the frame that sees the shape again writes it.
        if !eyes.may_see_shape(placed, bounds.aabb.as_deref()) {
            left += 1;
            continue;
        }
        if !state.own {
            let Some(copy) = writer.meshes.get(&handle.0).cloned() else { continue };
            handle.0 = writer.meshes.add(copy);
            state.own = true;
        }
        let mut positions = Vec::new();
        g.positions_at(t, &mut positions);
        match writer.put(handle.id(), positions) {
            Put::Not => continue,
            Put::Changed => {}
            Put::InPlace(new) => bounds.put(new),
        }
        let state = &mut *state;
        state.last = Some((index, weights.clone()));
        state.writes += 1;
        written += 1;
        if state.logged.insert(p.name.clone()) {
            info!("vertex morphs: {} {} plays {} on rig clock", p.source, state.morph.shape, p.name);
        }
    }
    MORPH_COUNTS.add(written, left);
}

/// One morphing shape: its stored vertices, the later morphs' offsets with their
/// weights, and the timing they run on.
#[derive(Debug)]
pub struct ShapeMorph {
    /// `<model path> <shape name>`, for the log.
    pub label: String,
    /// Morph 0, the shape's stored vertices.
    pub base: Vec<[f32; 3]>,
    /// Each later morph's offsets and its weight over time (`None`: weight 0).
    pub offsets: Vec<(Vec<[f32; 3]>, Option<ValueTrack>)>,
    pub cycle: OwnCycle,
}

impl ShapeMorph {
    /// The weights at `clock` seconds of play.
    pub fn weights(&self, clock: f32) -> Vec<f32> {
        let t = self.cycle.time(clock);
        self.offsets.iter().map(|(_, w)| w.as_ref().and_then(|w| w.at(t)).map_or(0.0, |v| v[0])).collect()
    }

    /// The vertex positions for `weights`: the base plus each morph times its weight
    /// (relative targets [hypothesis], docs/spec-notes/vertex-morphs.md §2).
    pub fn positions(&self, weights: &[f32]) -> Vec<[f32; 3]> {
        let mut out = self.base.clone();
        for ((offsets, _), &w) in self.offsets.iter().zip(weights) {
            if w == 0.0 {
                continue;
            }
            for (p, v) in out.iter_mut().zip(offsets) {
                p[0] += w * v[0];
                p[1] += w * v[1];
                p[2] += w * v[2];
            }
        }
        out
    }
}

/// The meshes that morph (kept in [`crate::ModelCache`]), by asset id (weak: a mesh nothing holds any more is dropped
/// from the list), with the weights they were last written for.
#[derive(Default)]
pub struct MorphMeshes {
    entries: Vec<(AssetId<Mesh>, Arc<ShapeMorph>, Vec<f32>)>,
    /// The ids of `entries`, for [`MorphMeshes::contains`] (asked for every `Mesh3d` inserted).
    registered: HashSet<AssetId<Mesh>>,
    logged: HashSet<String>,
    /// Meshes rewritten, summed over frames.
    pub writes: u64,
}

impl MorphMeshes {
    pub fn add(&mut self, mesh: AssetId<Mesh>, morph: Arc<ShapeMorph>) {
        self.entries.push((mesh, morph, Vec::new()));
        self.registered.insert(mesh);
    }

    /// Morphing meshes registered and still present.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The registered meshes (nvforever's profile aid, `profile change sources:`).
    pub fn ids(&self) -> impl Iterator<Item = AssetId<Mesh>> + '_ {
        self.entries.iter().map(|(id, ..)| *id)
    }

    /// Whether `mesh` is a registered morphing mesh.
    pub fn contains(&self, mesh: AssetId<Mesh>) -> bool {
        self.registered.contains(&mesh)
    }
}

/// [design, #5231] An entity whose `Mesh3d` was a registered morphing mesh when it was
/// inserted ([`mark_morph_user`]). The mark is not taken off: [`play_vertex_morphs`]
/// reads the entity's current mesh, so a stale mark costs one query row and no write.
/// The mark needs an insert: a `Mesh3d` whose handle were set in place to a registered
/// mesh would stay unmarked and its shape would not move. No code does that; the rigs'
/// and the trees' in-place changes set private copies, which are not registered.
#[derive(Component)]
pub struct MorphUser;

/// [design, #5231] Mark an entity given a registered morphing mesh, so
/// [`play_vertex_morphs`] queries only those. Registration comes first: a model's
/// morphs are registered when it is put in the cache, before any spawn can use it.
pub fn mark_morph_user(ev: On<Insert<Mesh3d>>, meshes: Query<&Mesh3d>, cache: Option<Res<crate::ModelCache>>, mut commands: Commands) {
    let e = ev.event().entity;
    let Some(cache) = cache else { return };
    if cache.morphs.is_empty() {
        return;
    }
    if meshes.get(e).is_ok_and(|m| cache.morphs.contains(m.id())) {
        commands.entity(e).try_insert(MorphUser);
    }
}

/// The clock the free morphs run on, where something may hold it (photo mode). The players
/// must run while it is held: a flag out of view when the picture froze is written when the
/// photographer turns to it. Without this resource they follow `Time`.
#[derive(Resource, Default)]
pub struct MorphClock {
    secs: f32,
}

/// Follow the game's clock while the view is live (piped from the condition that says so),
/// before [`play_vertex_morphs`].
pub fn hold_clock(live: In<bool>, time: Res<Time>, mut clock: ResMut<MorphClock>) {
    if *live {
        clock.secs = time.elapsed_secs();
    }
}

/// Rewrite every registered mesh in use whose weights changed since its last write.
/// [design, #5231] In use: some [`MorphUser`] entity draws it, is visible in the
/// hierarchy this frame and may be in a view ([`MorphViews`]). A mesh out of use is not
/// written and forgets its last weights, so it is written for the current clock in the first
/// frame it is in use again.
/// Scheduled in `PostUpdate` after `VisibilitySystems::VisibilityPropagate` and
/// `UpdateFrusta` (this frame's `InheritedVisibility` and frusta) and before
/// `AssetEventSystems` (the write reaches this frame's render). `ViewVisibility` (in a view)
/// is computed after the asset events, so a shape turned into view would show one stale
/// frame; it is not used.
#[allow(clippy::too_many_arguments)]
pub fn play_vertex_morphs(
    time: Res<Time>,
    held: Option<Res<MorphClock>>,
    mut cache: ResMut<crate::ModelCache>,
    mut writer: VertexWriter,
    mut users: Query<(&Mesh3d, &InheritedVisibility, Option<&GlobalTransform>, Bounds), With<MorphUser>>,
    // Each mesh a shown entity draws, and whether one of those entities may be in view.
    mut shown: Local<HashMap<AssetId<Mesh>, bool>>,
    views: MorphViews,
    mut eyes: Local<MorphEyes>,
) {
    MORPH_COUNTS.frame();
    let clock = held.map_or_else(|| time.elapsed_secs(), |c| c.secs);
    shown.clear();
    if !users.is_empty() {
        views.read(&mut eyes);
    }
    for (mesh, _, placed, bounds) in users.iter().filter(|(_, v, ..)| v.get()) {
        let in_view = shown.entry(mesh.id()).or_insert(false);
        *in_view = *in_view || eyes.may_see_shape(placed, bounds.aabb);
    }
    let (mut written, mut left) = (0, 0);
    // Written in place, and the bounds of those drawing them.
    let mut placed: Vec<(AssetId<Mesh>, Option<Aabb>)> = Vec::new();
    let MorphMeshes { entries, registered, logged, writes } = &mut cache.morphs;
    let before = entries.len();
    entries.retain_mut(|(id, morph, last)| {
        let in_view = shown.get(id).copied();
        if in_view != Some(true) {
            left += in_view.is_some() as u32;
            last.clear();
            return writer.meshes.contains(*id);
        }
        // Read the weights first: a mesh unchanged is not touched (no re-upload).
        let w = morph.weights(clock);
        if *last == w {
            return writer.meshes.contains(*id);
        }
        match writer.put(*id, morph.positions(&w)) {
            Put::Not => return false,
            Put::Changed => {}
            Put::InPlace(new) => placed.push((*id, new)),
        }
        if !last.is_empty() && logged.insert(morph.label.clone()) {
            info!("vertex morphs: {} running ({} morph(s), weights {:?})", morph.label, w.len(), w.iter().map(|x| (x * 100.0).round() / 100.0).collect::<Vec<_>>());
        }
        *last = w;
        *writes += 1;
        written += 1;
        true
    });
    MORPH_COUNTS.add(written, left);
    if !placed.is_empty() {
        for (mesh, _, _, bounds) in &mut users {
            if let Some((_, new)) = placed.iter().find(|(id, _)| *id == mesh.id()) {
                bounds.put(*new);
            }
        }
    }
    if entries.len() != before {
        registered.clear();
        registered.extend(entries.iter().map(|(id, ..)| *id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnv_nif::anim::{Channel, Key, KeyKind, Keys};

    /// [design, #2685] A one-node rig whose shape morphs on `Forward` (CLAMP, 3..7 s at
    /// frequency 2: one vertex from [1, 0, 0] to [1, 4, 0]), its mesh added to `app`.
    fn fog_rig(app: &mut App) -> (crate::model::Rig, crate::anim_play::Clip, Handle<Mesh>) {
        use crate::anim_play::Clip;
        use crate::model::{Rig, RigNode, RigShape};
        use fnv_nif::anim::{MorphTarget, Track, TrackData};
        let ramp = Keys { kind: KeyKind::Linear, keys: [3.0, 7.0].into_iter().enumerate().map(|(i, time)| Key {
            time, value: [i as f32], forward: [0.0], backward: [0.0], tbc: [0.0; 3],
        }).collect() };
        let seq = Sequence {
            block: 0, name: Some("Forward".into()), start_time: 3.0, stop_time: 7.0,
            frequency: 2.0, cycle_type: 2, accum_root_name: None, text_keys: Vec::new(),
            tracks: vec![Track { node_name: Some("OwnedFog".into()), controller_type: Some("NiGeomMorpherController".into()),
                controller_id: None, interpolator_id: Some("OwnedFrame".into()), priority: None,
                data: TrackData::Other("OwnedSynthetic".into()), values: Some(ValueTrack::Float(Channel::Keys(ramp))), bools: None }],
        };
        let target = |name: &str, vector| MorphTarget {
            name: Some(name.into()), vectors: vec![vector], weight: None, stored_weight: 0.0, interpolator_type: None,
        };
        let g = GeomMorpher {
            controller: 1, target: 0, flags: 0x20, start_time: 0.0, stop_time: 0.0,
            frequency: 1.0, phase: 0.0, update_normals: false, relative: true, num_vertices: 1,
            morphs: vec![target("Base", [1.0, 0.0, 0.0]), target("OwnedFrame", [0.0, 4.0, 0.0])],
        };
        assert!(SequenceMorph::bind(&g, std::slice::from_ref(&seq), "Other").is_none());
        let morph = Arc::new(SequenceMorph::bind(&g, std::slice::from_ref(&seq), "OwnedFog").unwrap());
        let clip = Clip::from_sequence(&seq);
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::all());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[1.0, 0.0, 0.0]]);
        let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        let rig = Rig {
            nodes: vec![RigNode { name: Some("OwnedFog".into()), parent: None, local: Transform::IDENTITY, hidden: false, billboard: None }],
            shapes: vec![RigShape { node: 0, mesh: source.clone(), material: default(), skin: None,
                look: ("OwnedFog".into(), [0.0; 3], 1.0, 1.0), refraction: 0.0, animated: false, morph: Some(morph), block: 0 }],
            idle: None, door: None, groups: vec![clip.clone()], effect: None,
        };
        (rig, clip, source)
    }

    /// Mesh assets modified (`AssetEvent::Modified`: each one an extraction and upload).
    #[derive(Resource, Default)]
    struct Touched(u32);

    fn count_touched(mut events: MessageReader<AssetEvent<Mesh>>, mut touched: ResMut<Touched>) {
        touched.0 += events.read().filter(|e| matches!(e, AssetEvent::Modified { .. })).count() as u32;
    }

    /// An app with the asset events running, counting mesh modifications in `Last`.
    fn counting_app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), bevy::asset::AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_resource::<Touched>()
            .add_systems(Last, count_touched);
        app
    }

    fn touched(app: &App) -> u32 {
        app.world().resource::<Touched>().0
    }

    #[test]
    fn forward_morph_uses_rig_clock_and_holds_restored_end_per_instance() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>().add_systems(Update, play_sequence_morphs);
        let (rig, clip, source) = fog_rig(&mut app);
        let parent = app.world_mut().spawn_empty().id();
        let mut spawn = || {
            let (root, _, _) = rig.spawn_nodes(&mut app.world_mut().commands(), parent, Transform::IDENTITY, "owned.nif", 0.0);
            app.world_mut().flush();
            // No visibility propagation here: shown by hand (#5231 skips hidden shapes).
            app.world_mut().entity_mut(root).insert(InheritedVisibility::VISIBLE);
            root
        };
        let a = spawn();
        let b = spawn();
        let position = |app: &App, e| {
            let handle = &app.world().get::<Mesh3d>(e).unwrap().0;
            let meshes = app.world().resource::<Assets<Mesh>>();
            match meshes.get(handle).unwrap().attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
                VertexAttributeValues::Float32x3(v) => v[0],
                _ => panic!("positions must be Float32x3"),
            }
        };
        // [design, #2685] An inactive group keeps the source pose until PlayGroup.
        app.update();
        assert_eq!(position(&app, a), [1.0, 0.0, 0.0]);
        app.world_mut().entity_mut(a).insert(Playing::new("owned.nif", &clip, |_| None));
        let mut restored = Playing::new("owned.nif", &clip, |_| None);
        restored.time = clip.stop;
        restored.held = true;
        app.world_mut().entity_mut(b).insert(restored);
        app.update();
        assert_eq!(position(&app, a), [1.0, 0.0, 0.0]);
        assert_eq!(position(&app, b), [1.0, 4.0, 0.0]);
        assert_ne!(app.world().get::<Mesh3d>(a).unwrap().0, app.world().get::<Mesh3d>(b).unwrap().0);
        app.world_mut().get_mut::<Playing>(a).unwrap().time = 5.0;
        app.update();
        assert_eq!(position(&app, a), [1.0, 2.0, 0.0]);
        assert_eq!(position(&app, b), [1.0, 4.0, 0.0]);
        app.world_mut().get_mut::<Playing>(a).unwrap().time = 100.0;
        app.world_mut().get_mut::<Playing>(a).unwrap().held = true;
        app.update();
        app.update();
        assert_eq!(position(&app, a), [1.0, 4.0, 0.0]);
        let meshes = app.world().resource::<Assets<Mesh>>();
        assert!(matches!(meshes.get(&source).unwrap().attribute(Mesh::ATTRIBUTE_POSITION), Some(VertexAttributeValues::Float32x3(v)) if v[0] == [1.0, 0.0, 0.0]));
    }

    /// [design, #5231] A rig shape's mesh is modified only in frames where the shape is
    /// shown and its weights moved since its last write; a hidden or despawned shape (its
    /// cell unloaded) touches no mesh asset, counted as `AssetEvent::Modified`.
    #[test]
    fn rig_morph_touches_its_mesh_only_when_shown_and_moved() {
        use crate::anim_play::Playing;
        let mut app = counting_app();
        app.add_systems(Update, play_sequence_morphs);
        let (rig, clip, source) = fog_rig(&mut app);
        let parent = app.world_mut().spawn_empty().id();
        let (shape, _, _) = rig.spawn_nodes(&mut app.world_mut().commands(), parent, Transform::IDENTITY, "owned.nif", 0.0);
        app.world_mut().flush();
        let mut playing = Playing::new("owned.nif", &clip, |_| None);
        playing.time = 5.0;
        app.world_mut().entity_mut(shape).insert((playing, InheritedVisibility::VISIBLE));
        let y = |app: &App| {
            let handle = &app.world().get::<Mesh3d>(shape).unwrap().0;
            match app.world().resource::<Assets<Mesh>>().get(handle).unwrap().attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
                VertexAttributeValues::Float32x3(v) => v[0][1],
                _ => panic!("positions must be Float32x3"),
            }
        };
        let writes = |app: &App| app.world().get::<PlayingMorph>(shape).unwrap().writes;
        let set_time = |app: &mut App, t: f32| app.world_mut().get_mut::<Playing>(shape).unwrap().time = t;
        // Shown: its private copy is written once.
        app.update();
        assert_eq!((y(&app), writes(&app), touched(&app)), (2.0, 1, 1));
        // The same weights frame after frame: nothing touched.
        for _ in 0..5 {
            app.update();
        }
        assert_eq!((writes(&app), touched(&app)), (1, 1));
        // Hidden while the clock moves: nothing touched, the old pose kept.
        app.world_mut().entity_mut(shape).insert(InheritedVisibility::HIDDEN);
        for t in [5.5, 6.0, 6.0] {
            set_time(&mut app, t);
            app.update();
        }
        assert_eq!((y(&app), writes(&app), touched(&app)), (2.0, 1, 1));
        // Shown again: written once for the current time, then left alone.
        app.world_mut().entity_mut(shape).insert(InheritedVisibility::VISIBLE);
        app.update();
        app.update();
        assert_eq!((y(&app), writes(&app), touched(&app)), (3.0, 2, 2));
        // Shown again with the weights of its last write: nothing to write.
        app.world_mut().entity_mut(shape).insert(InheritedVisibility::HIDDEN);
        app.update();
        app.world_mut().entity_mut(shape).insert(InheritedVisibility::VISIBLE);
        app.update();
        assert_eq!((writes(&app), touched(&app)), (2, 2));
        // Despawned (its cell unloaded): nothing touched, the shared source never was.
        app.world_mut().entity_mut(parent).despawn();
        app.world_mut().despawn(shape);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(touched(&app), 2);
        let meshes = app.world().resource::<Assets<Mesh>>();
        assert!(matches!(meshes.get(&source).unwrap().attribute(Mesh::ATTRIBUTE_POSITION), Some(VertexAttributeValues::Float32x3(v)) if v[0] == [1.0, 0.0, 0.0]));
    }

    /// [design, #5231] The free-morph mesh of a model still cached is touched
    /// (`AssetEvent::Modified`) only in frames where a visible entity draws it and its
    /// weights moved: not while hidden, not after its users despawn with their cell.
    #[test]
    fn free_morph_touches_its_mesh_only_when_drawn_and_moved() {
        use std::time::Duration;
        let ramp = Keys { kind: KeyKind::Linear, keys: vec![Key { time: 0.0, value: [0.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }, Key { time: 2.0, value: [1.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }] };
        let morph = Arc::new(ShapeMorph {
            label: "flag.nif Flag:0".into(),
            base: vec![[0.0, 0.0, 0.0]],
            offsets: vec![(vec![[0.0, 4.0, 0.0]], Some(ValueTrack::Float(Channel::Keys(ramp))))],
            cycle: OwnCycle { start: 0.0, stop: 2.0, frequency: 1.0, phase: 0.0, cycle_type: 0 },
        });
        let mut app = counting_app();
        app.init_resource::<Time>().init_resource::<crate::ModelCache>()
            .add_observer(mark_morph_user).add_systems(Update, play_vertex_morphs);
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::all());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]]);
        let flag = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        app.world_mut().resource_mut::<crate::ModelCache>().morphs.add(flag.id(), morph);
        let step = |app: &mut App, secs: f32| {
            app.world_mut().resource_mut::<Time>().advance_to(Duration::from_secs_f32(secs));
            app.update();
        };
        // Cached, nothing draws it, the clock running: never touched.
        for i in 1..=5 {
            step(&mut app, 0.1 * i as f32);
        }
        assert_eq!(touched(&app), 0);
        let user = app.world_mut().spawn((Mesh3d(flag.clone()), InheritedVisibility::VISIBLE)).id();
        app.world_mut().flush();
        // Drawn: one touch a frame while the weights move, none while they hold.
        step(&mut app, 0.6);
        step(&mut app, 0.7);
        assert_eq!(touched(&app), 2);
        step(&mut app, 0.7);
        step(&mut app, 0.7);
        assert_eq!(touched(&app), 2);
        // Hidden: none.
        app.world_mut().entity_mut(user).insert(InheritedVisibility::HIDDEN);
        step(&mut app, 0.8);
        step(&mut app, 0.9);
        assert_eq!(touched(&app), 2);
        // Its user despawned with its cell, the model kept in the cache: none, frame after frame.
        app.world_mut().despawn(user);
        for i in 1..=10 {
            step(&mut app, 1.0 + 0.1 * i as f32);
        }
        assert_eq!(touched(&app), 2);
        assert_eq!(app.world().resource::<crate::ModelCache>().morphs.len(), 1);
        assert_eq!(app.world().resource::<crate::ModelCache>().morphs.writes, 2);
    }

    /// [design, #5231] A registered mesh is written only while a visible entity draws it,
    /// and at once for the current clock when one does again; a mesh gone is dropped.
    #[test]
    fn free_morph_written_only_while_in_use() {
        use std::time::Duration;
        let ramp = Keys { kind: KeyKind::Linear, keys: vec![Key { time: 0.0, value: [0.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }, Key { time: 2.0, value: [1.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }] };
        let morph = Arc::new(ShapeMorph {
            label: "flag.nif Flag:0".into(),
            base: vec![[0.0, 0.0, 0.0]],
            offsets: vec![(vec![[0.0, 4.0, 0.0]], Some(ValueTrack::Float(Channel::Keys(ramp))))],
            cycle: OwnCycle { start: 0.0, stop: 2.0, frequency: 1.0, phase: 0.0, cycle_type: 0 },
        });
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>().init_resource::<Time>().init_resource::<crate::ModelCache>()
            .add_observer(mark_morph_user).add_systems(Update, play_vertex_morphs);
        let new_mesh = || {
            let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::all());
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]]);
            mesh
        };
        let flag = app.world_mut().resource_mut::<Assets<Mesh>>().add(new_mesh());
        let other = app.world_mut().resource_mut::<Assets<Mesh>>().add(new_mesh());
        app.world_mut().resource_mut::<crate::ModelCache>().morphs.add(flag.id(), morph);
        let y = |app: &App| match app.world().resource::<Assets<Mesh>>().get(&flag).unwrap().attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
            VertexAttributeValues::Float32x3(v) => v[0][1],
            _ => panic!("positions must be Float32x3"),
        };
        let writes = |app: &App| app.world().resource::<crate::ModelCache>().morphs.writes;
        let step = |app: &mut App, secs: f32| {
            app.world_mut().resource_mut::<Time>().advance_to(Duration::from_secs_f32(secs));
            app.update();
        };
        // Registered, nothing draws it: not written.
        step(&mut app, 0.5);
        assert_eq!((y(&app), writes(&app)), (0.0, 0));
        // Only a registered mesh marks its entity.
        let bystander = app.world_mut().spawn((Mesh3d(other), InheritedVisibility::VISIBLE)).id();
        let user = app.world_mut().spawn((Mesh3d(flag.clone()), InheritedVisibility::VISIBLE)).id();
        app.world_mut().flush();
        assert!(app.world().get::<MorphUser>(bystander).is_none() && app.world().get::<MorphUser>(user).is_some());
        // Drawn: written as the clock moves.
        step(&mut app, 0.5);
        assert_eq!((y(&app), writes(&app)), (1.0, 1));
        step(&mut app, 1.0);
        assert_eq!((y(&app), writes(&app)), (2.0, 2));
        // Hidden: not written.
        app.world_mut().entity_mut(user).insert(InheritedVisibility::HIDDEN);
        step(&mut app, 1.5);
        assert_eq!((y(&app), writes(&app)), (2.0, 2));
        // Shown again with the clock unchanged: written at once for the current clock.
        app.world_mut().entity_mut(user).insert(InheritedVisibility::VISIBLE);
        step(&mut app, 1.5);
        assert_eq!((y(&app), writes(&app)), (3.0, 3));
        // Its user despawned (cell unloaded, model still cached): not written.
        app.world_mut().despawn(user);
        step(&mut app, 2.25);
        assert_eq!((y(&app), writes(&app)), (3.0, 3));
        assert_eq!(app.world().resource::<crate::ModelCache>().morphs.len(), 1);
        // A new user (the cell drawn again): written in the frame it appears, for the
        // current clock (one loop later, 0.25 s into the cycle).
        app.world_mut().spawn((Mesh3d(flag.clone()), InheritedVisibility::VISIBLE));
        app.world_mut().flush();
        step(&mut app, 2.25);
        assert_eq!((y(&app), writes(&app)), (0.5, 4));
        // The mesh asset gone: its entry is dropped.
        app.world_mut().resource_mut::<Assets<Mesh>>().remove(&flag);
        step(&mut app, 2.5);
        assert!(app.world().resource::<crate::ModelCache>().morphs.is_empty());
    }

    /// A camera at `eye` looking along `yaw` (0: -Z), as `UpdateFrusta` leaves it.
    fn aim(app: &mut App, camera: Entity, eye: Vec3, yaw: f32) -> Frustum {
        let place = Transform::from_translation(eye).with_rotation(Quat::from_rotation_y(yaw));
        let clip = bevy::math::proj::perspective_infinite_reverse(1.2, 16.0 / 9.0, 5.0) * place.to_matrix().inverse();
        let frustum = Frustum(bevy::shape::ViewFrustum::from_clip_from_world(&clip));
        app.world_mut().entity_mut(camera).insert((GlobalTransform::from(place), frustum));
        frustum
    }

    /// A flag waving 4 units over a two-second loop, its app counting the mesh events, with
    /// a camera and the view test on or off.
    fn flag_app(in_view: bool, at: Vec3) -> (App, Handle<Mesh>, Entity, Entity) {
        let ramp = Keys { kind: KeyKind::Linear, keys: vec![Key { time: 0.0, value: [0.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }, Key { time: 2.0, value: [1.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }] };
        let morph = Arc::new(ShapeMorph {
            label: "flag.nif Flag:0".into(),
            base: vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0]],
            offsets: vec![(vec![[0.0, 4.0, 0.0], [0.0, 0.0, 40.0]], Some(ValueTrack::Float(Channel::Keys(ramp))))],
            cycle: OwnCycle { start: 0.0, stop: 2.0, frequency: 1.0, phase: 0.0, cycle_type: 0 },
        });
        let mut app = counting_app();
        app.insert_resource(MorphInView(in_view)).init_resource::<Time>().init_resource::<crate::ModelCache>()
            .add_observer(mark_morph_user).add_systems(Update, play_vertex_morphs);
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::all());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, morph.base.clone());
        let flag = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        app.world_mut().resource_mut::<crate::ModelCache>().morphs.add(flag.id(), morph);
        let user = app.world_mut().spawn((Mesh3d(flag.clone()), InheritedVisibility::VISIBLE, GlobalTransform::from_translation(at), Aabb::from_min_max(Vec3::ZERO, Vec3::new(100.0, 1.0, 1.0)))).id();
        let camera = app.world_mut().spawn(Camera3d::default()).id();
        app.world_mut().flush();
        (app, flag, user, camera)
    }

    fn step_to(app: &mut App, secs: f32) {
        app.world_mut().resource_mut::<Time>().advance_to(std::time::Duration::from_secs_f32(secs));
        app.update();
    }

    fn positions_of(app: &App, mesh: &Handle<Mesh>) -> Vec<[f32; 3]> {
        match app.world().resource::<Assets<Mesh>>().get(mesh).unwrap().attribute(Mesh::ATTRIBUTE_POSITION).unwrap() {
            VertexAttributeValues::Float32x3(v) => v.clone(),
            _ => panic!("positions must be Float32x3"),
        }
    }

    /// A camera turning round on the spot, slowly and in jumps, with a flag 6,000 units
    /// away: in every frame whose frustum holds the flag its vertices are those of the old
    /// path, and the frames that look away from it write nothing.
    #[test]
    fn a_flag_in_view_is_always_the_old_one_and_out_of_view_is_not_written() {
        let at = Vec3::new(500.0, 0.0, -6000.0);
        let (mut new, new_flag, user, new_camera) = flag_app(true, at);
        let (mut old, old_flag, _, old_camera) = flag_app(false, at);
        let bounds = *new.world().get::<Aabb>(user).unwrap();
        let (mut seen, mut frames) = (0, 0);
        let turns = (0..90).map(|i| i as f32 * 4.0).chain([0.0, 180.0, 0.0, 90.0, 10.0, 200.0, 350.0]);
        for (i, degrees) in turns.enumerate() {
            let frustum = aim(&mut new, new_camera, Vec3::ZERO, degrees.to_radians());
            aim(&mut old, old_camera, Vec3::ZERO, degrees.to_radians());
            let secs = 0.05 + 0.016 * i as f32;
            step_to(&mut new, secs);
            step_to(&mut old, secs);
            frames += 1;
            if frustum.intersects_obb(&bounds, &GlobalTransform::from_translation(at).affine(), true, false) {
                seen += 1;
                assert_eq!(positions_of(&new, &new_flag), positions_of(&old, &old_flag), "{degrees} degrees");
            }
        }
        assert_eq!(touched(&old), frames, "the old path writes it every frame");
        assert!(seen > 20 && touched(&new) >= seen, "{seen} frames saw it, {} wrote it", touched(&new));
        assert!(touched(&new) < frames / 2, "{} of {frames} frames wrote it", touched(&new));
    }

    /// The margin and the shadow: a flag just past the edge is written, one behind the
    /// camera only while a directional light throws its shadow into the view; without a
    /// camera, or with one whose frustum was never set, everything is.
    #[test]
    fn a_flag_near_the_view_or_shading_it_is_written() {
        let writes = |at: Vec3, sun: Option<Vec3>, aimed: bool| {
            let (mut app, _, _, camera) = flag_app(true, at);
            if aimed {
                aim(&mut app, camera, Vec3::ZERO, 0.0);
            }
            if let Some(rays) = sun {
                app.world_mut().spawn((DirectionalLight::default(), GlobalTransform::from(Transform::default().looking_to(rays, Vec3::X))));
            }
            step_to(&mut app, 0.5);
            touched(&app)
        };
        let behind = Vec3::new(0.0, 800.0, 2500.0);
        assert_eq!(writes(Vec3::new(0.0, 0.0, 300.0), None, true), 1, "just behind the camera: in the margin");
        assert_eq!(writes(behind, None, true), 0, "well behind it");
        assert_eq!(writes(behind, Some(Vec3::new(0.0, -0.3, -1.0)), true), 1, "the sun behind it too: its shadow falls ahead");
        assert_eq!(writes(behind, Some(Vec3::new(0.0, -0.3, 1.0)), true), 0, "the sun ahead: its shadow falls further behind");
        assert_eq!(writes(behind, None, false), 1, "a frustum never set: in doubt");
        let (mut app, _, _, camera) = flag_app(true, behind);
        app.world_mut().despawn(camera);
        step_to(&mut app, 0.5);
        assert_eq!(touched(&app), 1, "no camera: in doubt");
        // Bounds not known yet: in doubt.
        let (mut app, _, user, camera) = flag_app(true, behind);
        aim(&mut app, camera, Vec3::ZERO, 0.0);
        app.world_mut().entity_mut(user).remove::<Aabb>();
        step_to(&mut app, 0.5);
        assert_eq!(touched(&app), 1, "no bounds: in doubt");
    }

    /// Photo mode holds the clock, not the writing: a flag out of view when the picture
    /// froze is written for the held moment when the camera turns to it.
    #[test]
    fn a_held_clock_still_writes_a_flag_turned_to() {
        #[derive(Resource)]
        struct Live(bool);
        let (mut app, flag, _, camera) = flag_app(true, Vec3::new(0.0, 0.0, -6000.0));
        app.init_resource::<MorphClock>().insert_resource(Live(true))
            .add_systems(Update, (|l: Res<Live>| l.0).pipe(hold_clock).before(play_vertex_morphs));
        aim(&mut app, camera, Vec3::ZERO, std::f32::consts::PI);
        step_to(&mut app, 1.0);
        app.insert_resource(Live(false));
        step_to(&mut app, 1.5);
        assert_eq!((touched(&app), positions_of(&app, &flag)[0][1]), (0, 0.0));
        aim(&mut app, camera, Vec3::ZERO, 0.0);
        step_to(&mut app, 1.75);
        assert_eq!((touched(&app), positions_of(&app, &flag)[0][1]), (1, 2.0), "the held moment, 1 s");
        step_to(&mut app, 1.9);
        assert_eq!(touched(&app), 1, "and not written again while it is held");
    }

    /// A rig's morph (a door's fog, a hologram) out of view keeps its last pose and is
    /// written for the rig's clock in the frame that sees it.
    #[test]
    fn a_rig_morph_out_of_view_catches_up_when_seen() {
        let mut app = counting_app();
        app.insert_resource(MorphInView(true)).add_systems(Update, play_sequence_morphs);
        let (rig, clip, _) = fog_rig(&mut app);
        let parent = app.world_mut().spawn_empty().id();
        let (shape, _, _) = rig.spawn_nodes(&mut app.world_mut().commands(), parent, Transform::IDENTITY, "owned.nif", 0.0);
        app.world_mut().flush();
        let mut playing = Playing::new("owned.nif", &clip, |_| None);
        playing.time = 5.0;
        let at = GlobalTransform::from_translation(Vec3::new(0.0, 0.0, -6000.0));
        app.world_mut().entity_mut(shape).insert((playing, InheritedVisibility::VISIBLE, at, Aabb::from_min_max(Vec3::ZERO, Vec3::ONE)));
        let camera = app.world_mut().spawn(Camera3d::default()).id();
        aim(&mut app, camera, Vec3::ZERO, std::f32::consts::PI);
        app.update();
        app.world_mut().get_mut::<Playing>(shape).unwrap().time = 6.0;
        app.update();
        assert_eq!(touched(&app), 0, "behind the camera");
        aim(&mut app, camera, Vec3::ZERO, 0.0);
        app.update();
        let handle = app.world().get::<Mesh3d>(shape).unwrap().0.clone();
        assert_eq!((touched(&app), positions_of(&app, &handle)[0][1]), (1, 3.0));
    }

    #[test]
    fn base_plus_weighted_offsets() {
        let ramp = Keys { kind: KeyKind::Linear, keys: vec![Key { time: 0.0, value: [0.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }, Key { time: 2.0, value: [1.0], forward: [0.0], backward: [0.0], tbc: [0.0; 3] }] };
        let m = ShapeMorph {
            label: "flag.nif Flag:0".into(),
            base: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
            offsets: vec![(vec![[0.0, 0.0, 0.0], [0.0, 4.0, 0.0]], Some(ValueTrack::Float(Channel::Keys(ramp)))), (vec![[1.0, 0.0, 0.0], [1.0, 0.0, 0.0]], None)],
            cycle: OwnCycle { start: 0.0, stop: 2.0, frequency: 1.0, phase: 0.0, cycle_type: 0 },
        };
        // Half way through the loop, and again one cycle later.
        for clock in [1.0, 3.0] {
            let w = m.weights(clock);
            assert!((w[0] - 0.5).abs() < 1e-5 && w[1] == 0.0);
            assert_eq!(m.positions(&w), vec![[0.0, 0.0, 0.0], [10.0, 2.0, 0.0]]);
        }
    }
}
