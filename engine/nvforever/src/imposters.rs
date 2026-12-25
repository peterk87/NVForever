//! Imposters: references with the XSRF Imposter flag are drawn while the camera stands
//! in a region whose imposter list names them, at any distance, and not otherwise; cells
//! never draw them (`world::load_cell`). The rule and its sources: `fnv_world::imposter`,
//! docs/spec-notes/world.md §2.
//!
//! WastelandNV's are the Strip's walls, hotels and light glows and the South Vegas
//! buildings, as flat stand-ins seen from far vantage points (StripImposter,
//! StripImposterBlackMountain, StripImposterJacobstown); near Vegas
//! (StripImposterClose) only near versions of the glows are listed, and the full
//! buildings in the loaded cells show [observed].
//!
//! The camera's position stands for the player's [engineering choice: in play mode the
//! camera is the player's eye; the free-fly camera has no player].

use crate::emittance::EmittanceState;
use crate::world::{bevy_to_game, ref_affine, spawn_model, Streamer, WorldData, WorldRoot};
use bevy::prelude::*;
use nvf_assets::model::ModelCtx;
use bevy::platform::collections::HashMap;
use std::collections::BTreeSet;

/// The imposters drawn now.
#[derive(Resource, Default)]
pub struct Imposters {
    /// The worldspace and the regions (indices into `WorldData::imposters`) the camera
    /// was in when the drawn set was chosen; `None` before the first choice.
    chosen: Option<(u32, Vec<usize>)>,
    /// Reference → the entity holding its model (a child of the world root).
    drawn: HashMap<u32, Entity>,
    /// [engine choice] The set being drawn: its key, the references whose models are not
    /// prepared yet (each spawns once its model is in the cache, prepared on a worker,
    /// instead of every model being prepared on the main thread in one frame: 10-27 ms
    /// each for the Strip's glows), and the counts for the log line.
    #[allow(clippy::type_complexity)]
    pending: Option<((u32, Vec<usize>), Vec<(u32, fnv_world::Placement)>, usize, usize)>,
}

impl Imposters {
    fn settled_at(&self, key: &(u32, Vec<usize>)) -> bool {
        // An unfinished region change has already removed the old references
        // and may have added new ones. Returning to the previous region must
        // reconcile what is actually drawn, even if its key is still chosen.
        self.pending.is_none() && self.chosen.as_ref() == Some(key)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn update(
    mut commands: Commands,
    world: Res<WorldData>,
    mut streamer: ResMut<Streamer>,
    mut state: ResMut<Imposters>,
    root: Query<Entity, With<WorldRoot>>,
    camera: Query<&GlobalTransform, crate::fly::WorldCamera>,
    mut models: ModelCtx,
    mut emittance: ResMut<EmittanceState>,
    seamless: Option<Res<nvf_play::seamless::SeamlessSettings>>,
) {
    let (Ok(root), Ok(cam)) = (root.single(), camera.single()) else { return };
    let g = bevy_to_game(cam.translation());
    let regions: Vec<usize> = if streamer.interior.is_some() {
        Vec::new()
    } else {
        let rs = &world.imposters.regions;
        (0..rs.len()).filter(|&i| rs[i].world == Some(world.world) && rs[i].contains(g.x, g.y)).collect()
    };
    let key = (world.world, regions);
    if state.settled_at(&key) {
        return;
    }
    let rs = &world.imposters.regions;
    let (want, mut added, gone) = match state.pending.take() {
        Some((k, want, added, gone)) if k == key => (want, added, gone),
        _ => {
            let listed: BTreeSet<u32> = key.1.iter().flat_map(|&i| rs[i].refs.iter().copied()).collect();
            // Only flagged references (the GECK draws a listed one only with the flag
            // [documented: GECK wiki "Reference"]), enabled at the start; a script's Enable or
            // Disable later is `RefVisual` sync's (nvf-play).
            let want: Vec<(u32, fnv_world::Placement)> = listed
                .iter()
                .filter_map(|&r| Some((r, world.index.placement(world.lo, world.schema, r)?)))
                .filter(|(_, p)| p.imposter && world.enabled(p, 0))
                .collect();
            let gone: Vec<u32> = state.drawn.keys().filter(|r| !listed.contains(r)).copied().collect();
            for r in &gone {
                if let Some(e) = state.drawn.remove(r) {
                    commands.entity(e).despawn();
                }
            }
            (want, 0, gone.len())
        }
    };
    let s = &mut *streamer;
    let ajar_doors = crate::doors::ajar_drawn(seamless.as_deref());
    let mut waiting = Vec::new();
    for (r, p) in want {
        if state.drawn.contains_key(&r) {
            continue;
        }
        let Some(base) = p.base.and_then(|b| fnv_world::placed::base_object_cached(world.lo, world.schema, b)) else { continue };
        if let Some(path) = base.world_model_path() {
            if !models.models_ready([(path.as_str(), base.world_alt_textures.as_slice())]) {
                waiting.push((r, p));
                continue;
            }
        }
        let (r, p) = (&r, &p);
        let holder = commands.spawn((Name::new(format!("Imposter {r:08X}")), Transform::IDENTITY, Visibility::default())).id();
        commands.entity(root).add_child(holder);
        spawn_model(&mut commands, holder, &world, p, *r, &base, ref_affine(p), &mut models, &mut emittance, &s.hide, &mut s.stats, crate::world::SpawnMode::Full, ajar_doors);
        state.drawn.insert(*r, holder);
        added += 1;
    }
    if !waiting.is_empty() {
        state.pending = Some((key, waiting, added, gone));
        return;
    }
    let names: Vec<&str> = key.1.iter().map(|&i| rs[i].edid.as_deref().unwrap_or("?")).collect();
    info!(
        "imposters: {} drawn ({} added, {} removed) for regions [{}]",
        state.drawn.len(),
        added,
        gone,
        names.join(", ")
    );
    state.chosen = Some(key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_before_a_worker_finishes_reconciles_the_drawn_set() {
        let a = (7, vec![1]);
        let b = (7, vec![2]);
        let mut state = Imposters { chosen: Some(a.clone()), ..default() };
        assert!(state.settled_at(&a));
        // B removed a reference from A and drew another while waiting.
        state.pending = Some((b.clone(), Vec::new(), 1, 1));
        assert!(!state.settled_at(&b));
        assert!(!state.settled_at(&a));
    }
}
