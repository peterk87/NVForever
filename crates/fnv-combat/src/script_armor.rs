//! The armour figures scripts set (`SetArmorDT` and its kin), laid over
//! [`CombatForms::armor`] so everything that reads the table sees them
//! (docs/spec-notes/armor-stat-bridge.md).
use std::collections::BTreeMap;

use fnv_sim::FormId;

use crate::data::{ArmorOverride, ArmorStats, CombatForms};

/// The armour scripts changed this session, as it was without the scripts (`None`: not in
/// the table), so a sync starts from it again and nothing adds up.
#[derive(Default)]
pub(crate) struct ScriptArmor {
    originals: BTreeMap<FormId, Option<ArmorStats>>,
    /// The state of the scripts the table was last synced to.
    key: Option<u64>,
}

impl CombatForms {
    /// The armour without this session's script changes (Code Mods' stay).
    pub fn unscripted_armor(&self, id: FormId) -> Option<&ArmorStats> {
        match self.script_armor.originals.get(&id) {
            Some(orig) => orig.as_ref(),
            None => self.armor.get(&id),
        }
    }

    /// The key of the last [`Self::begin_script_armor`]; `None` when there was none or a
    /// Code Mod changed armour since, so the script changes must be laid on again.
    pub fn script_armor_key(&self) -> Option<u64> {
        self.script_armor.key
    }

    /// Take every script change off the armour and note the script state `key` that the
    /// [`Self::set_script_armor`] calls after this one stand for.
    pub fn begin_script_armor(&mut self, key: u64) {
        for (id, orig) in std::mem::take(&mut self.script_armor.originals) {
            self.put_armor(id, orig);
        }
        self.script_armor.key = Some(key);
    }

    /// Lay `ov` over the unscripted figures of `base` for armour `id`, which is `base` or a
    /// `TempCloneForm` copy of it. Gives the figures before and after; `None` when `base`
    /// is no armour.
    pub fn set_script_armor(&mut self, id: FormId, base: FormId, ov: &ArmorOverride) -> Option<(ArmorStats, ArmorStats)> {
        let was = self.unscripted_armor(base)?.clone();
        let now = ov.apply(&was);
        let before = self.armor.insert(id, now.clone());
        self.script_armor.originals.entry(id).or_insert(before);
        Some((was, now))
    }

    /// Before a Code Mod changes `id`: its unscripted figures back, and the next sync due.
    pub(crate) fn unscript_armor(&mut self, id: FormId) {
        if let Some(orig) = self.script_armor.originals.remove(&id) {
            self.put_armor(id, orig);
        }
        self.script_armor.key = None;
    }

    pub(crate) fn put_armor(&mut self, id: FormId, stats: Option<ArmorStats>) {
        match stats {
            Some(a) => {
                self.armor.insert(id, a);
            }
            None => {
                self.armor.remove(&id);
            }
        }
    }
}
