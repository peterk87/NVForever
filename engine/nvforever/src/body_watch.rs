//! Body watch (test aid `NVF_PLAY_TEST_BODY_WATCH=<text>[,<text>...]`, seamless doors' NPC
//! checks, #5771): where the bodies of the actors whose name (`Actor <ref> <EDID>`,
//! `Creature <ref> <EDID>`) holds one of the texts (any case) hang, counted per reference:
//! under the current place's root, or under the staged place's (the far side of a seamless
//! door, drawn ahead: `world::in_staged_place`). Only the bodies a reference is drawn by
//! count (its `RefVisual`): not one a load door's fade is taking away. It only measures.
//!
//! Log: a line whenever a watched reference's counts change or it is drawn by another body
//! (drawn anew under the other root, put somewhere), and one for each at the exit:
//! `body watch: <name>: <c> in the current place[ (<d> units from the player)], <s> in the
//! staged place`, the distance the nearest current one's from the player's feet.

use crate::world::{bevy_to_game, in_staged_place, StagedHold};
use bevy::prelude::*;
use nvf_play::player::Player;
use nvf_play::RefVisual;
use std::collections::BTreeMap;

pub struct BodyWatchPlugin;

impl Plugin for BodyWatchPlugin {
    fn build(&self, app: &mut App) {
        let texts = texts(&std::env::var("NVF_PLAY_TEST_BODY_WATCH").unwrap_or_default());
        if texts.is_empty() {
            return;
        }
        app.insert_resource(BodyWatch { texts, seen: BTreeMap::new() })
            .add_systems(PostUpdate, watch.after(bevy::transform::TransformSystems::Propagate))
            .add_systems(Last, report.in_set(nvf_assets::ExitReportSet));
    }
}

/// The watched texts, lower case.
fn texts(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect()
}

/// A watched reference's bodies: how many in each place, the nearest current one's distance
/// from the player, and the bodies themselves.
#[derive(Debug, Clone, Default, PartialEq)]
struct Counts {
    current: usize,
    staged: usize,
    nearest: Option<f32>,
    bodies: Vec<Entity>,
}

impl Counts {
    /// The same bodies in the same places (the distance changes as anyone walks).
    fn same(&self, other: &Counts) -> bool {
        (self.current, self.staged, &self.bodies) == (other.current, other.staged, &other.bodies)
    }

    fn line(&self, name: &str) -> String {
        let away = self.nearest.map_or_else(String::new, |d| format!(" ({d:.0} units from the player)"));
        format!("body watch: {name}: {} in the current place{away}, {} in the staged place", self.current, self.staged)
    }
}

#[derive(Resource)]
struct BodyWatch {
    texts: Vec<String>,
    /// Each watched reference seen so far: its name and its counts at the last line.
    seen: BTreeMap<u32, (String, Counts)>,
}

/// This frame's counts of the watched references, from the bodies drawn now.
fn count(w: &BodyWatch, bodies: &Query<(Entity, &RefVisual, &Name, &GlobalTransform)>, staged: &StagedHold, feet: Option<Vec3>) -> BTreeMap<u32, (String, Counts)> {
    let mut now: BTreeMap<u32, (String, Counts)> = BTreeMap::new();
    for (e, v, name, g) in bodies {
        let lower = name.as_str().to_ascii_lowercase();
        if !w.texts.iter().any(|t| lower.contains(t.as_str())) {
            continue;
        }
        let (_, c) = now.entry(v.0).or_insert_with(|| (name.as_str().to_string(), Counts::default()));
        c.bodies.push(e);
        if in_staged_place(staged, e) {
            c.staged += 1;
        } else {
            c.current += 1;
            if let Some(p) = feet {
                let d = bevy_to_game(g.translation()).distance(p);
                c.nearest = Some(c.nearest.map_or(d, |n| n.min(d)));
            }
        }
    }
    for (_, c) in now.values_mut() {
        c.bodies.sort_unstable();
    }
    now
}

fn watch(mut w: ResMut<BodyWatch>, bodies: Query<(Entity, &RefVisual, &Name, &GlobalTransform)>, staged: StagedHold, player: Option<Res<Player>>) {
    let now = count(&w, &bodies, &staged, player.as_deref().map(|p| Vec3::from_array(p.feet)));
    // A reference seen before and drawn by nothing now: its counts fall to none.
    let gone: Vec<(u32, String)> = w.seen.iter().filter(|(r, _)| !now.contains_key(r)).map(|(r, (n, _))| (*r, n.clone())).collect();
    for (r, (name, c)) in now.into_iter().chain(gone.into_iter().map(|(r, n)| (r, (n, Counts::default())))) {
        if w.seen.get(&r).is_none_or(|(_, was)| !was.same(&c)) {
            info!("{}", c.line(&name));
            w.seen.insert(r, (name, c));
        }
    }
}

fn report(mut exit: MessageReader<AppExit>, w: Res<BodyWatch>, bodies: Query<(Entity, &RefVisual, &Name, &GlobalTransform)>, staged: StagedHold, player: Option<Res<Player>>) {
    if exit.read().next().is_none() {
        return;
    }
    let mut now = count(&w, &bodies, &staged, player.as_deref().map(|p| Vec3::from_array(p.feet)));
    for (r, (name, _)) in &w.seen {
        now.entry(*r).or_insert_with(|| (name.clone(), Counts::default()));
    }
    for (name, c) in now.values() {
        info!("{} (at the exit)", c.line(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #5771: a watched reference's line comes again when where its bodies hang changes, or
    /// when it is drawn by another body (drawn anew beside the player after a crossing, in the
    /// same place as before), not as it walks (the distance alone).
    #[test]
    fn only_where_and_by_which_bodies_it_is_drawn_makes_a_change() {
        let (a, b) = (Entity::from_raw_u32(7).unwrap(), Entity::from_raw_u32(8).unwrap());
        let here = Counts { current: 1, staged: 0, nearest: Some(161.4), bodies: vec![a] };
        assert!(here.same(&Counts { nearest: Some(900.0), ..here.clone() }), "it walked");
        assert!(!here.same(&Counts { current: 0, staged: 1, nearest: None, bodies: vec![a] }), "it went through the door");
        assert!(!here.same(&Counts { bodies: vec![b], ..here.clone() }), "drawn anew by another body");
        assert!(!here.same(&Counts { current: 2, bodies: vec![a, b], ..here.clone() }), "drawn twice");
    }
}
