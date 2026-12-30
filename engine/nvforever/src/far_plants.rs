//! SpeedTree plants drawn lighter far from the camera: the Graphics row Lighter distant plants
//! (off by default; #9713). With it off every plant of the loaded cells is drawn in full, and
//! nothing here runs.
//!
//! A desert view holds some 400 shrubs, each of about 2,000 leaf cards and thousands of
//! triangles of wood, most of them a few dozen pixels high. With the row on ([`Parts`]):
//!
//! | Part | From (game units) | What |
//! |---|---|---|
//! | `leaves` | 3,072 | fewer leaf cards with distance, each one larger (tree.wesl `card_keep`) |
//! | `bark` | 4,500 | the same branches with fewer triangles ([`BarkDetail`]) |
//! | `meshes` | 5,120 | leaf meshes without the cards the shader drops there ([`LEAF_TIERS`]) |
//! | `card` | 5,120, once a plant is 44 pixels high | the whole plant as one card with its picture (tree_far.rs); not under Physical lighting |
//!
//! | `shadows` | sun cascades above 1.92 units per texel | thin and enlarge leaf cards |
//!
//! The distances and shares are [design]. Far wood casts the shadow of its lighter shape.
//!
//! Distances are from the nearest camera that draws the loaded place ([`Cameras`]).
//!
//! **The run's state is fixed at the start** ([`decide_run`]): the test aid `NVF_FAR_PLANTS` when
//! set (`1` on, `0` off, or the names of the parts wanted, with commas, to measure them apart),
//! else the row's saved value in `NVForever.ini`, else off. What a part needs is made with each
//! plant, and only in a run that uses it, so a change takes effect at the next start.

use crate::place_layers::{restored, PlaceLayered, PlaceSlots, Slot, SlotAware};
use crate::sky::SHADOW_LAYER;
use crate::tree::{leaf_indices, order_leaves, LeafMaterial, LeafOrder, LEAF_ORDERS};
use crate::tree_far::{self, Card};
use crate::world::LateMeshes;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{NoAutoAabb, RenderLayers, VisibilityRange, VisibilitySystems};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, VertexAttributeValues};
use bevy::prelude::*;
use bevy::transform::TransformSystems;
use std::sync::{Arc, OnceLock};

/// The settings key of the Lighter distant plants row.
pub const KEY: &str = "far-plants";

/// The row's label.
pub const LABEL: &str = "Lighter distant plants";

/// The row's note (at most 200 characters, settings-page.md §0 rule 7).
pub const NOTE: &str = "On: trees and shrubs far from you are drawn with less detail. Helps the GPU outdoors. Not in the original. Takes effect at the next start.";

/// The test aid that overrides the saved row for a run (module notes).
pub const ENV: &str = "NVF_FAR_PLANTS";

/// What is lighter far away (module notes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub leaves: bool,
    pub bark: bool,
    /// Never without `leaves`: the meshes lack the cards which that part's shader drops.
    pub meshes: bool,
    pub card: bool,
    pub shadows: bool,
}

impl Parts {
    const ALL: Parts = Parts { leaves: true, bark: true, meshes: true, card: true, shadows: true };
}

/// The run's state, decided once.
static RUN: OnceLock<Parts> = OnceLock::new();

/// What this run draws lighter: nothing before [`FarPlantsPlugin`] has decided, and in tests.
pub fn parts() -> Parts {
    RUN.get().copied().unwrap_or_default()
}

/// Decide the run's state: the test aid when set, else the saved row (only for a run whose INI
/// is read), else off.
fn decide_run(read_ini: bool) -> Parts {
    *RUN.get_or_init(|| {
        let stored = if read_ini { crate::settings::stored_at_start(KEY).and_then(|v| nvf_play::settings::parse_switch(&v)) } else { None };
        decide(std::env::var(ENV).ok().as_deref(), stored)
    })
}

/// [`decide_run`]'s rule.
fn decide(aid: Option<&str>, stored: Option<bool>) -> Parts {
    match aid.map(str::trim) {
        Some("1") => Parts::ALL,
        Some("0") => Parts::default(),
        Some(names) if !names.is_empty() => {
            let has = |n: &str| names.split(',').any(|p| p.trim().eq_ignore_ascii_case(n));
            Parts { leaves: has("leaves") || has("meshes"), bark: has("bark"), meshes: has("meshes"), card: has("card"), shadows: has("shadows") }
        }
        _ if stored == Some(true) => Parts::ALL,
        _ => Parts::default(),
    }
}

/// The row's value: the next start's choice.
#[derive(Resource, Default)]
pub struct FarPlantsRow(pub bool);

/// Registers the row (Graphics; nvf-settings-layout places it). Its value before the INI is
/// read is the default, or the test aid's: what Defaults puts back.
pub fn add_row(app: &mut App, group: &'static str) {
    app.insert_resource(FarPlantsRow(decide(std::env::var(ENV).ok().as_deref(), None) != Parts::default()));
    nvf_play::settings::add_setting(
        app,
        nvf_play::settings::Setting {
            key: KEY,
            group,
            label: LABEL,
            note: NOTE,
            switches: "",
            get: |w| w.resource::<FarPlantsRow>().0,
            set: |w, on| w.resource_mut::<FarPlantsRow>().0 = on,
            slider: None,
        },
    );
    nvf_play::settings::set_applies_at_start(app, KEY);
}

/// Decides the run's state. `read_ini`: a run whose saved rows count.
pub struct FarPlantsPlugin {
    pub read_ini: bool,
}

impl Plugin for FarPlantsPlugin {
    fn build(&self, app: &mut App) {
        let parts = decide_run(self.read_ini);
        let state = if parts == Parts::default() { "off".to_string() } else { format!("on, {parts:?}") };
        app.add_systems(Startup, move || info!("lighter distant plants: {state}"));
        if parts.bark {
            app.add_systems(PostUpdate, choose_bark.after(TransformSystems::Propagate));
        }
        // Under Physical lighting light also comes through the leaves, which a picture does not show.
        if parts.card && !nvf_assets::authored::physical_pbr() {
            app.init_resource::<tree_far::Pictures>().add_systems(Update, tree_far::finish_pictures);
        }
        if parts.meshes || parts.card {
            app.add_systems(PostUpdate, draw_far_leaves.after(order_leaves).before(VisibilitySystems::CheckVisibility));
        }
    }
}

/// The cameras that draw the loaded place: the player's, the scope's lens, the water's mirror, the
/// minimap's and the others that go with the player.
type Cameras<'w, 's> = Query<'w, 's, (&'static GlobalTransform, &'static Camera, &'static Projection), With<SlotAware>>;

/// Where one of [`Cameras`] is.
struct Eye {
    at: Vec3,
    /// For a view without perspective (the minimap's, from above): from the world to its picture.
    flat: Option<Mat4>,
    /// Pixels that one game unit covers at a distance of one, straight ahead.
    pixels_at_one: f32,
}

impl Eye {
    fn distance(&self, plant: Vec3) -> f32 {
        let Some(clip_from_world) = self.flat else { return self.at.distance(plant) };
        // Such a view keeps every leaf card (tree.wesl `card_keep`), so the plants in its picture or
        // just beside it count as near. The others are none of its business.
        let p = clip_from_world.project_point3(plant);
        if p.x.abs().max(p.y.abs()) < 1.2 && (0.0..=1.0).contains(&p.z) { 0.0 } else { f32::INFINITY }
    }

    /// Whether the plant at `at` may be drawn as its card for this camera; `now`: it is.
    fn takes_card(&self, card: &Card, at: Vec3, now: bool) -> bool {
        let d = self.distance(at);
        tree_far::wants_card(card.size * self.pixels_at_one / d, d, self.at.y - at.y, now)
    }
}

/// The active cameras. The minimap's counts between its pictures too: it is active only in the
/// frames its window asks for one, and the plants would change twice each time.
fn eyes_of(cameras: &Cameras) -> Vec<Eye> {
    let mut eyes = Vec::new();
    for (place, camera, projection) in cameras {
        let flat = matches!(projection, Projection::Orthographic(_)).then(|| camera.clip_from_view() * place.to_matrix().inverse());
        if camera.is_active || flat.is_some() {
            // Without perspective the size does not follow the distance: `Eye::distance` decides.
            let height = if flat.is_some() { 0.0 } else { camera.physical_viewport_size().map_or(f32::INFINITY, |s| s.y as f32) };
            eyes.push(Eye { at: place.translation(), flat, pixels_at_one: 0.5 * height * camera.clip_from_view().y_axis.y.abs() });
        }
    }
    eyes
}

/// The distance from `plant` to the nearest of `eyes`.
fn nearest(eyes: &[Eye], plant: Vec3) -> f32 {
    eyes.iter().map(|e| e.distance(plant)).fold(f32::INFINITY, f32::min)
}

/// Game units from the eye beyond which a plant's wood is drawn coarse, and inside which it is
/// drawn in full again: the gap keeps a plant at the edge from switching back and forth.
const COARSE_BEYOND: f32 = 4500.0;
const FULL_WITHIN: f32 = 4000.0;
/// Branches with a smaller radius than this (game units) have no coarse wood: 4 units across are
/// about one pixel where it begins (1440 lines, the game's 75 degrees).
pub const THIN_BRANCH: f32 = 2.0;

/// On a plant's wood: its full mesh, and the coarse one (`fnv_spt::generate_coarse`).
#[derive(Component)]
pub struct BarkDetail {
    full: Handle<Mesh>,
    coarse: Handle<Mesh>,
    is_coarse: bool,
}

impl BarkDetail {
    pub fn new(full: Handle<Mesh>, coarse: Handle<Mesh>) -> BarkDetail {
        BarkDetail { full, coarse, is_coarse: false }
    }
}

/// Give each plant's wood the mesh for its distance.
fn choose_bark(cameras: Cameras, mut barks: Query<(&GlobalTransform, &mut BarkDetail, &mut Mesh3d)>) {
    let eyes = eyes_of(&cameras);
    if eyes.is_empty() {
        return;
    }
    for (place, mut detail, mut mesh) in &mut barks {
        let coarse = nearest(&eyes, place.translation()) > if detail.is_coarse { FULL_WITHIN } else { COARSE_BEYOND };
        if coarse != detail.is_coarse {
            detail.is_coarse = coarse;
            mesh.0 = if coarse { detail.coarse.clone() } else { detail.full.clone() };
        }
    }
}

/// Distances (game units) beyond which a crown is drawn with a mesh of only the leaf cards that
/// tree.wesl `card_keep` can still show there. The shader drops a card by shrinking it to a point,
/// but only after its vertices are worked out, in the depth and in the main pass; at the edge of
/// the loaded cells four in five are dropped. The picture is the same without them [design].
pub const LEAF_TIERS: [f32; 3] = [5120.0, 8192.0, 13312.0];
/// A tier is taken this far beyond its distance and left at half of it, so that a plant at the
/// edge does not switch back and forth. Both are more than the eye moves in a frame, so no card is
/// missing when it comes back.
const LEAF_TIER_GAP: f32 = 128.0;

/// A crown's leaf meshes for far away: for each of [`LEAF_TIERS`] the cards shown beyond it, in
/// every other draw order (tree.rs [`LeafOrder`]).
pub type LeafTiers = [[Handle<Mesh>; LEAF_ORDERS / 2]; LEAF_TIERS.len()];

/// tree.wesl's constants of the same names.
const THIN_NEAR: f32 = 3072.0;
const THIN_MIN: f32 = 0.06;
const THIN_EDGE: f32 = 0.2;

/// tree.wesl `card_hash`.
fn card_hash(p: Vec3) -> f32 {
    let mut h = p.x.to_bits().wrapping_mul(747_796_405) ^ p.y.to_bits().wrapping_mul(2_891_336_453) ^ p.z.to_bits().wrapping_mul(277_803_737);
    h = (h ^ (h >> 16)).wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(3_266_489_917);
    h ^= h >> 16;
    (h >> 8) as f32 / 16_777_216.0
}

/// tree.wesl `card_keep` for the leaf card at `place` (the plant's own space) seen from `d` game
/// units away: how many times as large it is drawn, 0 when it is dropped.
pub fn card_keep(place: Vec3, d: f32) -> f32 {
    let f = (THIN_NEAR / d.max(1.0)).clamp(THIN_MIN, 1.0);
    if f >= 1.0 {
        return 1.0;
    }
    ((f - card_hash(place)) / (THIN_EDGE * f)).clamp(0.0, 1.0) / f.sqrt()
}

/// Whether the card at `place` can show at `d` game units or farther. A card once dropped stays
/// dropped farther away; the margin covers the GPU's own rounding of the distance.
fn shows_beyond(place: Vec3, d: f32) -> bool {
    card_keep(place, d / 1.001) > 0.0
}

/// The [`LeafTiers`] of the crown with the leaf mesh `whole` (its indices are not read). `cards`:
/// each card's first vertex of four, and its place.
pub fn leaf_tiers(whole: &Mesh, cards: &[(u32, Vec3)], meshes: &mut Assets<Mesh>) -> LeafTiers {
    LEAF_TIERS.map(|d| {
        let mut shown: Vec<(u32, Vec3)> = cards.iter().copied().filter(|c| shows_beyond(c.1, d)).collect();
        // A mesh must not be empty; the shader still hides this one.
        if shown.is_empty() {
            shown.extend(cards.first());
        }
        let mesh = cards_alone(whole, &shown);
        for (i, card) in shown.iter_mut().enumerate() {
            card.0 = 4 * i as u32;
        }
        std::array::from_fn(|k| meshes.add(mesh.clone().with_inserted_indices(Indices::U32(leaf_indices(&shown, 2 * k)))))
    })
}

/// The leaf mesh `whole` with the vertices of `cards` only, in their order, and no indices.
fn cards_alone(whole: &Mesh, cards: &[(u32, Vec3)]) -> Mesh {
    fn pick<T: Copy>(all: &[T], cards: &[(u32, Vec3)]) -> Vec<T> {
        cards.iter().flat_map(|c| &all[c.0 as usize..c.0 as usize + 4]).copied().collect()
    }
    use VertexAttributeValues::{Float32x2, Float32x3, Float32x4};
    let mut mesh = Mesh::new(whole.primitive_topology(), whole.asset_usage);
    for (attribute, values) in whole.attributes() {
        let values = match values {
            Float32x2(v) => Float32x2(pick(v, cards)),
            Float32x3(v) => Float32x3(pick(v, cards)),
            Float32x4(v) => Float32x4(pick(v, cards)),
            // A leaf mesh has no others (tree.rs `build`).
            _ => continue,
        };
        mesh.insert_attribute(*attribute, values);
    }
    mesh
}

/// How many of [`LEAF_TIERS`] a plant `d` game units away is beyond, when it was beyond `now`.
fn tiers_passed(d: f32, now: usize) -> usize {
    LEAF_TIERS.iter().enumerate().take_while(|&(i, &t)| d > t + if i < now { LEAF_TIER_GAP / 2.0 } else { LEAF_TIER_GAP }).count()
}

/// Frames for which a plant is still drawn under a card it has just taken. The first plants to use
/// a card need them: until its textures and its shaders' pipelines are ready the card is not drawn,
/// and the plant would be gone for a moment.
const OVERLAP: u8 = 60;

/// What is seen of a plant.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Drawn {
    /// The plant itself.
    #[default]
    Itself,
    /// One of its [`LeafTiers`] in place of its leaves.
    Tier { tier: usize, order: usize },
    /// Its [`Card`], for this many frames now ([`OVERLAP`] at most).
    Card { frames: u8 },
}

impl Drawn {
    /// Whether the leaves, the wood and the stand-in are seen.
    fn seen(self) -> [bool; 3] {
        match self {
            Drawn::Itself => [true, true, false],
            Drawn::Tier { .. } => [false, true, true],
            Drawn::Card { frames } => [frames < OVERLAP, frames < OVERLAP, true],
        }
    }
}

/// On a plant's leaves: what is drawn in their place far away ([`draw_far_leaves`]).
#[derive(Component)]
pub struct FarLeaves {
    tiers: Option<Arc<LeafTiers>>,
    /// The species' card, empty until its pictures are made.
    card: Option<Arc<OnceLock<Card>>>,
    /// The plant's wood, which the card shows too.
    wood: Option<Entity>,
    drawn: Drawn,
    /// Made when it is first needed.
    stand_in: Option<Entity>,
}

impl FarLeaves {
    pub fn new(tiers: Option<Arc<LeafTiers>>, card: Option<Arc<OnceLock<Card>>>, wood: Option<Entity>) -> FarLeaves {
        FarLeaves { tiers, card, wood, drawn: Drawn::Itself, stand_in: None }
    }
}

/// What is seen in place of a far plant's leaves, and as its card of its wood too: a child of the
/// leaves, so it goes when they do.
///
/// What it is seen in place of is on [`SHADOW_LAYER`], which the sun and the lamps draw their
/// shadow maps from and no camera draws. So the shadows are the whole plant's, with every setting
/// of Sun shadows [design].
#[derive(Component)]
struct StandIn;

type FarPlant<'a> = (Entity, &'a GlobalTransform, &'a LeafOrder, &'a MeshMaterial3d<LeafMaterial>, &'a Aabb, Option<&'a PlaceLayered>, Option<&'a VisibilityRange>, &'a mut FarLeaves);

type Look<'a> = (&'a mut Mesh3d, &'a mut MeshMaterial3d<LeafMaterial>);

/// Show each far plant's [`StandIn`] in place of its leaves, with the mesh for the distance and the
/// heading of the camera, or in place of all of it as its card.
fn draw_far_leaves(
    mut commands: Commands,
    cameras: Cameras,
    slots: Res<PlaceSlots>,
    mut late: Option<ResMut<LateMeshes>>,
    mut plants: Query<FarPlant>,
    mut stand_ins: Query<Look, (With<StandIn>, Without<FarLeaves>)>,
) {
    let eyes = eyes_of(&cameras);
    if eyes.is_empty() {
        return;
    }
    for (e, at, order, material, aabb, placed, fade, mut far) in &mut plants {
        let beyond = match far.drawn {
            Drawn::Tier { tier, .. } => tier + 1,
            _ => 0,
        };
        // The plants of another place behind a seamless door stay themselves: the lights of this
        // one draw from SHADOW_LAYER too.
        let here = placed.map_or(Slot::A, |p| p.0) == slots.current;
        let at = at.translation();
        let frames = match far.drawn {
            Drawn::Card { frames } => Some(frames),
            _ => None,
        };
        let card = far.card.as_ref().and_then(|c| c.get()).filter(|c| here && eyes.iter().all(|e| e.takes_card(c, at, frames.is_some())));
        let tier = far.tiers.as_ref().filter(|_| here).and_then(|t| Some((t, tiers_passed(nearest(&eyes, at), beyond).checked_sub(1)?)));
        let card_wanted = card.is_some();
        // What is wanted, and its mesh and material.
        let (want, look) = if let Some(card) = card {
            let frames = frames.map_or(0, |f| (f + 1).min(OVERLAP));
            (Drawn::Card { frames }, Some((Mesh3d(card.mesh.clone()), MeshMaterial3d(card.material.clone()))))
        } else if let Some((tiers, tier)) = tier {
            let order = order.current / 2;
            (Drawn::Tier { tier, order }, Some((Mesh3d(tiers[tier][order].clone()), material.clone())))
        } else {
            (Drawn::Itself, None)
        };
        if want == far.drawn {
            continue;
        }
        let Some(stand_in) = far.stand_in else {
            let Some(look) = look else { continue };
            // Seen from the next frame on: a new entity is not drawn in its first.
            let unseen = (StandIn, RenderLayers::none(), NotShadowCaster, NotShadowReceiver);
            let mut made = commands.spawn((look, Transform::IDENTITY, *aabb, NoAutoAabb, unseen, ChildOf(e)));
            // As far faded in as its cell is; fade.rs gives it the later steps.
            if let Some(fade) = fade {
                made.insert(fade.clone());
            }
            far.stand_in = Some(made.id());
            continue;
        };
        if let Some((mesh, material)) = look {
            let Ok((mut has_mesh, mut has_material)) = stand_ins.get_mut(stand_in) else { continue };
            let other_mesh = has_mesh.set_if_neq(mesh);
            // A card's mesh may be made long after the stand-in, and not be uploaded yet.
            if let Some(late) = late.as_mut().filter(|_| other_mesh && card_wanted) {
                late.replaced(stand_in);
            }
            has_material.set_if_neq(material);
        }
        let (was, now) = (far.drawn.seen(), want.seen());
        let parts = [(Some(e), RenderLayers::layer(SHADOW_LAYER)), (far.wood, RenderLayers::layer(SHADOW_LAYER)), (Some(stand_in), RenderLayers::none())];
        for (i, (part, unseen)) in parts.into_iter().enumerate() {
            if let Some(part) = part.filter(|_| was[i] != now[i]) {
                show(&mut commands, part, now[i], placed, unseen);
            }
        }
        far.drawn = want;
    }
}

/// Put a part of a plant where the cameras of its place see it, or else on the layers `unseen`.
fn show(commands: &mut Commands, part: Entity, seen: bool, placed: Option<&PlaceLayered>, unseen: RenderLayers) {
    let layers = if seen { restored(placed, None) } else { Some(unseen) };
    let mut part = commands.entity(part);
    match layers {
        Some(layers) => part.try_insert(layers),
        None => part.try_remove::<RenderLayers>(),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_unless_the_row_or_the_aid_says_so() {
        let off = Parts::default();
        assert_eq!(decide(None, None), off);
        assert_eq!(decide(None, Some(false)), off);
        assert_eq!(decide(None, Some(true)), Parts::ALL);
        assert_eq!(decide(Some("0"), Some(true)), off);
        assert_eq!(decide(Some("1"), Some(false)), Parts::ALL);
        assert_eq!(decide(Some(""), Some(true)), Parts::ALL, "an empty aid is none");
        assert_eq!(decide(Some(" Leaves"), None), Parts { leaves: true, ..off });
        assert_eq!(decide(Some("bark, leaves"), None), Parts { leaves: true, bark: true, ..off });
        assert_eq!(decide(Some("meshes"), None), Parts { leaves: true, meshes: true, ..off }, "never the meshes alone");
        assert_eq!(decide(Some("card"), None), Parts { card: true, ..off });
        assert_eq!(decide(Some("shadows"), None), Parts { shadows: true, ..off });
        assert_eq!(decide(Some("grass"), Some(true)), off, "no part's name");
        assert_eq!(parts(), off, "a test draws every plant in full");
    }

    #[test]
    fn far_wood_is_coarse_until_a_camera_is_near_again() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>().add_systems(Update, choose_bark);
        let [full, coarse] = [(); 2].map(|_| app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default()));
        let at = |d: f32| GlobalTransform::from_translation(Vec3::new(d, 0.0, 0.0));
        let eye = app.world_mut().spawn((Camera::default(), Projection::default(), SlotAware, at(0.0))).id();
        let wood = app.world_mut().spawn((Mesh3d(full.clone()), BarkDetail::new(full.clone(), coarse.clone()), at(0.0))).id();
        let mut mesh_at = |d: f32| {
            *app.world_mut().get_mut::<GlobalTransform>(eye).unwrap() = at(d);
            app.update();
            app.world().get::<Mesh3d>(wood).unwrap().0.clone()
        };
        let (edge, between) = (COARSE_BEYOND + 1.0, 0.5 * (COARSE_BEYOND + FULL_WITHIN));
        assert_eq!([0.0, between, edge, between, FULL_WITHIN - 1.0].map(&mut mesh_at), [full.clone(), full.clone(), coarse.clone(), coarse.clone(), full.clone()]);
        // A second camera beside the plant (a scope, a mirror) keeps the full wood; one that is
        // off does not.
        mesh_at(edge);
        let other = app.world_mut().spawn((Camera { is_active: false, ..default() }, Projection::default(), SlotAware, at(0.0))).id();
        app.update();
        assert_eq!(app.world().get::<Mesh3d>(wood).unwrap().0, coarse);
        app.world_mut().get_mut::<Camera>(other).unwrap().is_active = true;
        app.update();
        assert_eq!(app.world().get::<Mesh3d>(wood).unwrap().0, full);
    }

    /// A plant with a mesh for each tier and draw order, at the origin, and a camera. Its card is
    /// not made yet.
    struct Plant {
        app: App,
        eye: Entity,
        leaves: Entity,
        wood: Entity,
        tiers: Arc<LeafTiers>,
        card: Arc<OnceLock<Card>>,
    }

    impl Plant {
        fn new() -> Plant {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>().init_asset::<LeafMaterial>().init_resource::<PlaceSlots>();
            app.add_systems(Update, draw_far_leaves);
            let mut mesh = || app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default());
            let near: Arc<[Handle<Mesh>; LEAF_ORDERS]> = Arc::new(std::array::from_fn(|_| mesh()));
            let tiers: Arc<LeafTiers> = Arc::new(std::array::from_fn(|_| std::array::from_fn(|_| mesh())));
            let material = app.world_mut().resource_mut::<Assets<LeafMaterial>>().add(LeafMaterial::default());
            let world = app.world_mut();
            let eye = world.spawn((Camera::default(), Projection::default(), SlotAware, GlobalTransform::IDENTITY)).id();
            let order = LeafOrder { meshes: near.clone(), current: 2 };
            let wood = world.spawn_empty().id();
            let card = Arc::new(OnceLock::new());
            let far = FarLeaves::new(Some(tiers.clone()), Some(card.clone()), Some(wood));
            let leaves = world.spawn((Mesh3d(near[2].clone()), MeshMaterial3d(material), GlobalTransform::IDENTITY, Aabb::default(), order, far)).id();
            Plant { app, eye, leaves, wood, tiers, card }
        }

        /// The camera `d` units away, and a frame later.
        fn seen_from(&mut self, d: f32) -> &mut Plant {
            *self.app.world_mut().get_mut::<GlobalTransform>(self.eye).unwrap() = GlobalTransform::from_translation(Vec3::new(d, 0.0, 0.0));
            self.frame()
        }

        fn frame(&mut self) -> &mut Plant {
            self.app.update();
            self
        }

        fn stand_in(&self) -> Option<Entity> {
            self.app.world().get::<FarLeaves>(self.leaves).unwrap().stand_in
        }

        fn layers(&self, e: Entity) -> Option<RenderLayers> {
            self.app.world().get::<RenderLayers>(e).cloned()
        }

        /// The layers of the leaves and of the stand-in.
        fn both(&self) -> [Option<RenderLayers>; 2] {
            [self.leaves, self.stand_in().unwrap()].map(|e| self.layers(e))
        }
    }

    const BEYOND: f32 = LEAF_TIERS[0] + 2.0 * LEAF_TIER_GAP;

    /// The layers of the leaves and the stand-in while the plant itself is seen, and while the
    /// stand-in is (`None`: the layer every camera sees).
    fn itself() -> [Option<RenderLayers>; 2] {
        [None, Some(RenderLayers::none())]
    }
    fn far_away() -> [Option<RenderLayers>; 2] {
        [Some(RenderLayers::layer(SHADOW_LAYER)), None]
    }

    #[test]
    fn far_leaves_are_drawn_by_a_stand_in_and_still_cast_their_shadow() {
        let mut p = Plant::new();
        assert!(p.seen_from(100.0).stand_in().is_none(), "none is made for a near plant");
        // Made in one frame, seen from the next. At no time are both seen, or neither.
        assert_eq!(p.seen_from(BEYOND).both(), itself());
        assert_eq!(p.frame().both(), far_away());
        let stand_in = p.stand_in().unwrap();
        let world = p.app.world();
        assert!(world.get::<NotShadowCaster>(stand_in).is_some() && world.get::<NotShadowCaster>(p.leaves).is_none());
        assert_eq!(world.get::<ChildOf>(stand_in).map(|c| c.parent()), Some(p.leaves));
        // The cards for the distance, in the order for the heading the leaves have.
        let mesh = |p: &Plant| p.app.world().get::<Mesh3d>(stand_in).unwrap().0.clone();
        assert_eq!(mesh(&p), p.tiers[0][1]);
        assert_eq!(mesh(p.seen_from(LEAF_TIERS[2] + 2.0 * LEAF_TIER_GAP)), p.tiers[2][1]);
        assert_eq!(p.both(), far_away());
        assert_eq!(p.seen_from(100.0).both(), itself());
        // The same one is used again, at once.
        assert_eq!(p.seen_from(BEYOND).both(), far_away());
        assert_eq!(p.stand_in(), Some(stand_in));
    }

    #[test]
    fn a_new_card_is_drawn_over_the_plant_before_it_replaces_leaves_and_wood() {
        let mut p = Plant::new();
        // A picture of 1,440 lines; a camera without a size takes no cards.
        let eye = p.eye;
        let viewport = bevy::camera::Viewport { physical_size: UVec2::new(2560, 1440), ..default() };
        p.app.world_mut().get_mut::<Camera>(eye).unwrap().viewport = Some(viewport);
        let shadow = Some(RenderLayers::layer(SHADOW_LAYER));
        p.seen_from(BEYOND).frame();
        assert_eq!((p.both(), p.layers(p.wood)), (far_away(), None), "no card yet: a mesh with fewer leaf cards");
        let mesh = p.app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default());
        let material = p.app.world_mut().resource_mut::<Assets<LeafMaterial>>().add(LeafMaterial::default());
        assert!(p.card.set(Card { mesh: mesh.clone(), material: material.clone(), size: 100.0 }).is_ok());
        for _ in 0..OVERLAP {
            assert_eq!((p.frame().both(), p.layers(p.wood)), ([None, None], None));
        }
        let world = p.app.world();
        let stand_in = p.stand_in().unwrap();
        assert_eq!((&world.get::<Mesh3d>(stand_in).unwrap().0, &world.get::<MeshMaterial3d<LeafMaterial>>(stand_in).unwrap().0), (&mesh, &material));
        assert_eq!((p.frame().both(), p.layers(p.wood)), (far_away(), shadow.clone()));
        assert_eq!((p.frame().both(), p.layers(p.wood)), (far_away(), shadow));
        assert_eq!((p.seen_from(100.0).both(), p.layers(p.wood)), (itself(), None));
    }

    #[test]
    fn a_plant_near_any_camera_or_in_another_place_is_drawn_itself() {
        let mut p = Plant::new();
        p.seen_from(BEYOND).frame();
        assert_eq!(p.both(), far_away());
        // The scope's lens or a mirror beside it.
        let other = p.app.world_mut().spawn((Camera::default(), Projection::default(), SlotAware, GlobalTransform::IDENTITY)).id();
        assert_eq!(p.frame().both(), itself());
        p.app.world_mut().get_mut::<Camera>(other).unwrap().is_active = false;
        assert_eq!(p.frame().both(), far_away());
        // Its place is no longer the one the player is in, and then it is again in another slot.
        p.app.insert_resource(PlaceSlots { current: Slot::B, staged: Some(Slot::A) });
        assert_eq!(p.frame().both(), itself());
        let (leaves, stand_in) = (p.leaves, p.stand_in().unwrap());
        for e in [leaves, stand_in] {
            p.app.world_mut().entity_mut(e).insert(PlaceLayered(Slot::B));
        }
        assert_eq!(p.frame().both(), [Some(RenderLayers::layer(SHADOW_LAYER)), Some(RenderLayers::layer(Slot::B.place()))]);
        p.app.insert_resource(PlaceSlots::default());
        assert_eq!(p.frame().both(), [Some(RenderLayers::layer(Slot::B.place())), Some(RenderLayers::none())]);
    }

    #[test]
    fn a_view_from_above_keeps_the_plants_in_its_picture() {
        // 2,000 units wide and high, 500 above the ground.
        let view = OrthographicProjection { near: 0.0, far: 1000.0, area: Rect::new(-1000.0, -1000.0, 1000.0, 1000.0), ..OrthographicProjection::default_3d() };
        let at = GlobalTransform::from(Transform::from_xyz(0.0, 500.0, 0.0).looking_to(Vec3::NEG_Y, Vec3::NEG_Z));
        let eye = Eye { at: at.translation(), flat: Some(bevy::camera::CameraProjection::get_clip_from_view(&view) * at.to_matrix().inverse()), pixels_at_one: 0.0 };
        assert_eq!(eye.distance(Vec3::new(900.0, 0.0, -900.0)), 0.0);
        assert_eq!(eye.distance(Vec3::new(1100.0, 0.0, 0.0)), 0.0, "its crown may reach in");
        assert_eq!(eye.distance(Vec3::new(1300.0, 0.0, 0.0)), f32::INFINITY);
        assert_eq!(eye.distance(Vec3::new(0.0, 600.0, 0.0)), f32::INFINITY, "above the camera");
        // A card stands upright: it must not be in the picture, and may be elsewhere.
        let card = Card { mesh: Handle::default(), material: Handle::default(), size: 100.0 };
        assert!(!eye.takes_card(&card, Vec3::ZERO, true) && eye.takes_card(&card, Vec3::new(1300.0, 0.0, 0.0), false));
    }

    #[test]
    fn far_leaf_meshes_leave_out_only_cards_with_no_size() {
        let places: Vec<Vec3> = (0..4000).map(|i| Vec3::new((i as f32 * 0.7391).sin(), (i as f32 * 1.313).cos(), i as f32 * 0.001)).collect();
        for t in LEAF_TIERS {
            let kept = places.iter().filter(|p| shows_beyond(**p, t)).count() as f32 / places.len() as f32;
            assert!((kept - THIN_NEAR / t).abs() < 0.05, "about the share kept at {t}: {kept}");
            for p in places.iter().filter(|p| !shows_beyond(**p, t)) {
                assert!([t, 1.5 * t, 10.0 * t].iter().all(|d| card_keep(*p, *d) == 0.0), "a card left out beyond {t} has no size there");
            }
        }
        // Taken late and left late, never inside its distance.
        assert_eq!(tiers_passed(LEAF_TIERS[0], 0), 0);
        assert_eq!(tiers_passed(LEAF_TIERS[0] + LEAF_TIER_GAP + 1.0, 0), 1);
        assert_eq!(tiers_passed(LEAF_TIERS[0] + LEAF_TIER_GAP - 1.0, 1), 1);
        assert_eq!(tiers_passed(LEAF_TIERS[0] + 1.0, 1), 0);
        assert_eq!(tiers_passed(1.0e6, 0), LEAF_TIERS.len());
        // The shader has the same figures.
        let shader = include_str!("tree.wesl");
        for (name, value) in [("THIN_NEAR", THIN_NEAR), ("THIN_MIN", THIN_MIN), ("THIN_EDGE", THIN_EDGE)] {
            assert!(shader.contains(&format!("const {name}: f32 = {value:?};")), "{name}");
        }
    }

    #[test]
    fn a_far_leaf_mesh_has_the_vertices_of_its_cards() {
        // 40 cards; every vertex knows its card and its corner.
        let cards: Vec<(u32, Vec3)> = (0..40).map(|i| (4 * i, Vec3::new(i as f32, 0.5, 0.0))).collect();
        let each = |f: &dyn Fn(u32, u32) -> [f32; 2]| (0..40).flat_map(|i| (0..4).map(move |c| (i, c))).map(|(i, c)| f(i, c)).collect::<Vec<_>>();
        let positions: Vec<[f32; 3]> = cards.iter().flat_map(|c| [c.1.to_array(); 4]).collect();
        let whole = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, each(&|i, c| [i as f32, c as f32]));
        let mut meshes = Assets::<Mesh>::default();
        let tiers = leaf_tiers(&whole, &cards, &mut meshes);
        for (tier, d) in tiers.iter().zip(LEAF_TIERS) {
            let shown: Vec<f32> = cards.iter().filter(|c| shows_beyond(c.1, d)).map(|c| c.1.x).collect();
            assert!(!shown.is_empty() && shown.len() < cards.len());
            for mesh in tier {
                let mesh = meshes.get(mesh).unwrap();
                let Some(VertexAttributeValues::Float32x2(corners)) = mesh.attribute(Mesh::ATTRIBUTE_UV_1) else { panic!() };
                let Some(VertexAttributeValues::Float32x3(at)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { panic!() };
                assert_eq!((corners.len(), at.len(), mesh.indices().unwrap().len()), (4 * shown.len(), 4 * shown.len(), 6 * shown.len()));
                for (v, corner) in corners.iter().enumerate() {
                    assert_eq!((*corner, at[v][0]), ([shown[v / 4], (v % 4) as f32], shown[v / 4]));
                }
                assert!(mesh.indices().unwrap().iter().all(|i| i < corners.len()));
            }
        }
    }

    #[test]
    fn the_note_keeps_to_the_budget() {
        assert_eq!(nvf_play::settings::note_over_budget(NOTE), None);
        assert!(nvf_play::settings::note_says_next_start(NOTE));
    }
}
