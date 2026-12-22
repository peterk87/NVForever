//! The armour figures scripts set (`SetArmorDT`, `SetArmorArmorRating`, `SetObjectHealth`,
//! the slot masks) laid over combat's armour table, so hits on the player and NPCs, wear
//! and the menus use what the getters read
//! (#2272; docs/spec-notes/armor-stat-bridge.md). A script change lasts for the session;
//! every sync starts from the unscripted figures, so nothing adds up.
use std::collections::BTreeSet;

use bevy::prelude::*;
use fnv_combat::data::{ArmorOverride, ArmorStats};
use fnv_combat::CombatForms;
use fnv_sim::world::{ItemOverride, World as SimWorld};
use fnv_sim::FormId;

use super::Combat;
use crate::script::ScriptState;
use crate::sim::SimState;

#[cfg(test)]
#[path = "script_armor_stats_tests.rs"]
mod tests;

/// The armour named in the line that reports a sync; the rest are counted.
const NAMED: usize = 5;

/// Lay the scripts' armour figures over the combat table when they changed. `reported`: the
/// armour a log line named or counted already.
pub(super) fn sync(script: Option<Res<ScriptState>>, sim: Option<Res<SimState>>, mut combat: ResMut<Combat>, mut reported: Local<BTreeSet<FormId>>) {
    let (Some(rt), Some(sim)) = (script.as_deref().and_then(|s| s.rt.as_ref()), sim) else { return };
    if combat.forms.script_armor_key() == Some(sim.world.armor_override_revision()) {
        return;
    }
    let changed = apply(&sim.world, |id| rt.game.unclone(id), &mut combat.forms);
    let fresh: Vec<_> = changed.into_iter().filter(|(id, _)| reported.insert(*id)).collect();
    if !fresh.is_empty() {
        let mut parts: Vec<String> = fresh.iter().take(NAMED).map(|(_, line)| line.clone()).collect();
        if fresh.len() > NAMED {
            parts.push(format!("and {} more", fresh.len() - NAMED));
        }
        info!("combat: scripts changed the stats of {} armor(s): {}", fresh.len(), parts.join("; "));
    }
}

/// Bring `forms.armor` in step with `world`'s item overrides: every armour a script
/// changed, and every `TempCloneForm` copy of one (which has no record of its own;
/// `unclone` gives what it copies). Gives the changed armour with what changed.
fn apply(world: &SimWorld, unclone: impl Fn(FormId) -> FormId, forms: &mut CombatForms) -> Vec<(FormId, String)> {
    forms.begin_script_armor(world.armor_override_revision());
    let mut out = Vec::new();
    for (id, ov) in world.item_overrides() {
        // An override of a weapon, or of what combat does not read, leaves the table alone.
        let ov = armor_override(ov);
        if ov == ArmorOverride::default() {
            continue;
        }
        let Some((was, now)) = forms.set_script_armor(id, unclone(id), &ov) else { continue };
        out.extend(describe(id, &was, &now).map(|line| (id, line)));
    }
    out
}

/// What of an item override combat reads, each value brought into its field's range
/// [design]. DR is a percentage there and percent × 100 in the record.
fn armor_override(ov: &ItemOverride) -> ArmorOverride {
    let (low, high) = (f32::from(i16::MIN), f32::from(i16::MAX));
    ArmorOverride {
        health: ov.health,
        dt: ov.armor_dt.map(|v| v.clamp(f32::MIN, f32::MAX)),
        dr_raw: ov.armor_dr.map(|v| (v * 100.0).round().clamp(low, high) as i32),
        slots: ov.slots,
    }
}

fn describe(id: FormId, was: &ArmorStats, now: &ArmorStats) -> Option<String> {
    let mut parts = Vec::new();
    if was.dt != now.dt {
        parts.push(format!("DT {} -> {}", was.dt, now.dt));
    }
    if was.dr_raw != now.dr_raw {
        parts.push(format!("DR {} -> {}", was.dr_raw as f32 / 100.0, now.dr_raw as f32 / 100.0));
    }
    if was.health != now.health {
        parts.push(format!("health {} -> {}", was.health, now.health));
    }
    if was.slots != now.slots {
        parts.push(format!("slots {:#x} -> {:#x}", was.slots, now.slots));
    }
    (!parts.is_empty()).then(|| format!("{} {id} {}", was.edid.as_deref().unwrap_or("?"), parts.join(", ")))
}
