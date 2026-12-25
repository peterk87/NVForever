//! SpeedTree plants drawn lighter far from the camera: the Graphics row Lighter distant plants
//! (off by default; #9713). Off, every plant of the loaded cells is drawn in full, as before.
//!
//! A desert view holds some 400 shrubs, each of about 2,000 leaf cards and thousands of
//! triangles of wood, most of them a few dozen pixels high. With the row on ([`Parts`]):
//!
//! | Part | From (game units) | What |
//! |---|---|---|
//! | `leaves` | 3072 | fewer leaf cards with distance, each one larger (tree.wesl `card_keep`) |
//! | `bark` | 4500 | the same branches from about a quarter of the triangles (tree.rs `BarkLod`) |
//! | `meshes` | 5120 | the cards `leaves` drops are left out of the mesh too (tree.rs `LEAF_TIERS`) |
//! | `card` | 5120 | the whole plant on one card once it is small on the screen (tree_far.rs) |
//!
//! All the figures are [design], chosen by eye. Near the camera nothing changes. The shadow maps
//! keep every leaf card at any distance (tree.rs `StandIn`); far wood casts its coarse shape.
//!
//! **The run's state is fixed at the start** ([`decide_run`]): the test aid `NVF_FAR_PLANTS` when
//! set (`1` on, `0` off, or some of the parts above, as `leaves,bark`, to measure them apart), else
//! the row's saved value in `NVForever.ini`, else off. The lighter meshes and pictures are made
//! with each plant, and only in a run that uses them, so a change takes effect at the next start.

use bevy::prelude::*;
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
    /// Only with `leaves`: the cards left out are those it drops.
    pub meshes: bool,
    pub card: bool,
}

impl Parts {
    const ALL: Parts = Parts { leaves: true, bark: true, meshes: true, card: true };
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
            Parts { leaves: has("leaves"), bark: has("bark"), meshes: has("leaves") && has("meshes"), card: has("card") }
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
        app.add_systems(Startup, move || info!("lighter distant plants: {}", if parts == Parts::default() { "off".to_string() } else { format!("{parts:?}") }));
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
        assert_eq!(decide(Some("leaves, Bark"), None), Parts { leaves: true, bark: true, ..off });
        assert_eq!(decide(Some("meshes"), None), off, "the smaller meshes need the thinning");
        assert_eq!(parts(), off, "a test draws every plant in full");
    }

    #[test]
    fn the_note_keeps_to_the_budget() {
        assert_eq!(nvf_play::settings::note_over_budget(NOTE), None);
        assert!(nvf_play::settings::note_says_next_start(NOTE));
    }
}
