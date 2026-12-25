//! Crafting from the containers near the player (docs/spec-notes/crafting.md §5)
//! [design: NVForever's own, not in the original; asked for by a player].
//!
//! With the tweak "Craft From Nearby Containers" ([`crate::tweaks::Tweaks::craft_from_containers`],
//! metres, 0 off) the recipe menu counts the ingredients in the containers round the
//! player as well as those carried, and takes what the player does not carry from them,
//! the nearest first. Nothing is moved until something is made, so leaving the menu, a
//! load or a crash changes nothing.
//!
//! **Which containers** ([`Game::crafting_containers`]): container references in the
//! player's cell (outdoors the cells round it too) that the player could open without a
//! lock or a theft: enabled, not marked inaccessible, not locked, not owned by someone
//! else, and not a trader's stock. Bodies and companions do not count.
//!
//! **Weapons and armour** are never taken from a container: they carry condition and
//! mods, and a recipe says nothing about which one it uses.

use crate::game::Game;
use fnv_script::vm::XVal;
use fnv_sim::world::SimError;
use fnv_sim::FormId;
use std::collections::BTreeSet;

/// Game units in a metre [hypothesis: the round figure `nvf_play::activate::pick` uses].
pub const UNITS_PER_METRE: f32 = 70.0;

/// The RefMap the counts in the containers are published under while the recipe menu is
/// open, item -> count: `RefMapArrayGetFloat "*_NVFCraftNear" item`. For a mod that draws
/// its own crafting page and counts the ingredients itself. Temporary, never saved.
pub const NEAR_MAP: &str = "*_nvfcraftnear";

impl Game<'_> {
    /// The containers the recipe menu takes ingredients from, the nearest first (module
    /// notes); none with the tweak off.
    pub fn crafting_containers(&self) -> Vec<FormId> {
        let reach = self.tweaks.craft_from_containers * UNITS_PER_METRE;
        if !reach.is_finite() || reach <= 0.0 {
            return Vec::new();
        }
        let (Some(cell), Some(at)) = (self.cell_of(FormId::PLAYER_REF), self.ref_pos(FormId::PLAYER_REF)) else { return Vec::new() };
        let refs: Vec<FormId> = self.scan_cells(cell, 1).into_iter().flat_map(|c| self.refs_in_cell(c, false)).collect();
        let stocks: BTreeSet<FormId> = refs.iter().filter_map(|&r| self.merchant_container(r)).collect();
        let mut near: Vec<(f32, FormId)> = refs
            .into_iter()
            .filter_map(|r| {
                let p = self.ref_pos(r)?;
                let d = (0..3).map(|k| (p[k] - at[k]).powi(2)).sum::<f32>().sqrt();
                (d <= reach && !stocks.contains(&r) && self.crafting_container(r)).then_some((d, r))
            })
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        near.into_iter().map(|(_, r)| r).collect()
    }

    /// Whether the player could open container `r` freely (module notes), its distance and
    /// the traders' stocks aside.
    fn crafting_container(&self, r: FormId) -> bool {
        let container = crate::functions::base_of(self, r).and_then(|b| self.data.sig(b)) == Some(*b"CONT");
        container
            && self.present(r)
            && !self.world.placed.get(r).is_some_and(|p| p.flags & fnv_sim::refs::INACCESSIBLE != 0)
            && !self.world.lock_of(r).is_some_and(|l| l.locked)
            && self.ownership(r).is_none_or(|o| self.counts_as_owner(FormId::PLAYER_REF, &o))
    }

    /// How many of `item` a recipe can use: the player's and those in `near`
    /// ([`Game::crafting_containers`]).
    pub fn crafting_count(&mut self, near: &[FormId], item: FormId) -> i64 {
        i64::from(self.world.item_count(FormId::PLAYER_REF, item).unwrap_or(0)) + self.crafting_count_near(near, item)
    }

    fn crafting_count_near(&mut self, near: &[FormId], item: FormId) -> i64 {
        if matches!(self.data.sig(item).as_ref(), Some(b"WEAP" | b"ARMO")) {
            return 0;
        }
        near.iter().map(|&c| i64::from(self.world.item_count(c, item).unwrap_or(0).max(0))).sum()
    }

    /// Take `count` of `item` for a recipe: the player's first, then from `near` in turn.
    pub fn crafting_take(&mut self, near: &[FormId], item: FormId, count: i32) -> Result<(), SimError> {
        let near = if matches!(self.data.sig(item).as_ref(), Some(b"WEAP" | b"ARMO")) { &near[..0] } else { near };
        let mut left = count;
        for from in std::iter::once(FormId::PLAYER_REF).chain(near.iter().copied()) {
            let n = self.world.item_count(from, item)?.min(left);
            if n > 0 {
                left -= self.world.remove_item(from, item, n)?;
                if from != FormId::PLAYER_REF {
                    tracing::info!("recipe menu: {n} x {} taken from container {from}", self.data.name(item));
                }
            }
            if left <= 0 {
                break;
            }
        }
        Ok(())
    }

    /// Publish what `near` holds of `items` under [`NEAR_MAP`]; no map without containers.
    pub fn publish_crafting_near(&mut self, near: &[FormId], items: BTreeSet<FormId>) {
        if near.is_empty() {
            self.ext.jip_temp.refmaps.remove(NEAR_MAP);
            return;
        }
        // In FormID order, as a RefMap keeps its keys.
        let counts = items.into_iter().map(|i| (i.0, XVal::Num(self.crafting_count_near(near, i) as f64))).collect();
        self.ext.jip_temp.refmaps.insert(NEAR_MAP.to_string(), counts);
    }
}
