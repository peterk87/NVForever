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
//!
//! The distances and shares are [design], chosen by eye. Nearer plants are drawn as before, and
//! the sun's shadow maps keep every leaf card at any distance; far wood casts the shadow of its
//! lighter shape.
//!
//! Distances are from the nearest camera that draws the loaded place ([`Cameras`]).
//!
//! **The run's state is fixed at the start** ([`decide_run`]): the test aid `NVF_FAR_PLANTS` when
//! set (`1` on, `0` off, or the names of the parts wanted, with commas, to measure them apart),
//! else the row's saved value in `NVForever.ini`, else off. What a part needs is made with each
//! plant, and only in a run that uses it, so a change takes effect at the next start.

use crate::place_layers::SlotAware;
use bevy::prelude::*;
use bevy::transform::TransformSystems;
use std::sync::OnceLock;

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
}

impl Parts {
    const ALL: Parts = Parts { leaves: true, bark: true };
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
            Parts { leaves: has("leaves"), bark: has("bark") }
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
    }
}

/// The cameras that draw the loaded place: the player's, the scope's lens, the water's mirror and
/// the others that go with the player.
type Cameras<'w, 's> = Query<'w, 's, (&'static GlobalTransform, &'static Camera), With<SlotAware>>;

/// Where the active cameras are.
fn eyes_of(cameras: &Cameras) -> Vec<Vec3> {
    cameras.iter().filter(|(_, c)| c.is_active).map(|(place, _)| place.translation()).collect()
}

/// The distance from `plant` to the nearest of `eyes`.
fn nearest(eyes: &[Vec3], plant: Vec3) -> f32 {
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
        assert_eq!(decide(Some(" Leaves"), None), Parts { leaves: true, bark: false });
        assert_eq!(decide(Some("bark, leaves"), None), Parts { leaves: true, bark: true });
        assert_eq!(decide(Some("grass"), Some(true)), off, "no part's name");
        assert_eq!(parts(), off, "a test draws every plant in full");
    }

    #[test]
    fn far_wood_is_coarse_until_a_camera_is_near_again() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>().add_systems(Update, choose_bark);
        let [full, coarse] = [(); 2].map(|_| app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default()));
        let at = |d: f32| GlobalTransform::from_translation(Vec3::new(d, 0.0, 0.0));
        let eye = app.world_mut().spawn((Camera::default(), SlotAware, at(0.0))).id();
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
        let other = app.world_mut().spawn((Camera { is_active: false, ..default() }, SlotAware, at(0.0))).id();
        app.update();
        assert_eq!(app.world().get::<Mesh3d>(wood).unwrap().0, coarse);
        app.world_mut().get_mut::<Camera>(other).unwrap().is_active = true;
        app.update();
        assert_eq!(app.world().get::<Mesh3d>(wood).unwrap().0, full);
    }

    #[test]
    fn the_note_keeps_to_the_budget() {
        assert_eq!(nvf_play::settings::note_over_budget(NOTE), None);
        assert!(nvf_play::settings::note_says_next_start(NOTE));
    }
}
