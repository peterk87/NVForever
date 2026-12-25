//! xNVSE's mod local data, GetUserTime, inventory references and temporary clones
//! [documented: their pages; observed: the peer's nvse-data and nvse-inv probes in the
//! original game, 2026-10-26].

use fnv_sim::form::FormMap;
use crate::game::Game;
use fnv_script::vm::{ArrayKind, XKey, XVal};
use fnv_sim::FormId;

/// Clone ids: from here for a clone that belongs to no plugin (GetSourceModIndex 255);
/// the calling script's (mod index 0 for a runtime script) from [`CLONE_LOCAL`]
/// [observed: TempCloneForm with and without indexToCallingScript].
pub const CLONE_BASE: u32 = 0xFE00_0000;
pub const CLONE_LOCAL: u32 = 0x00FE_0000;

fn text(args: &[XVal], k: usize) -> String {
    match args.get(k) {
        Some(XVal::Str(s)) => s.clone(),
        _ => String::new(),
    }
}

fn form(args: &[XVal], k: usize) -> Option<FormId> {
    match args.get(k)? {
        XVal::Ref(0) => None,
        XVal::Ref(r) => Some(FormId(*r)),
        _ => None,
    }
}

fn yes(b: bool) -> XVal {
    XVal::Num(f64::from(u8::from(b)))
}


/// A new revision number, never handed out before in this process ([`Game::clones_revision`]).
pub(crate) fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Game<'_> {
    /// The original a clone was made from, through clones of clones; the form itself
    /// otherwise.
    pub fn unclone(&self, mut f: FormId) -> FormId {
        while let Some(&o) = self.clones.get(&f) {
            f = o;
        }
        f
    }

    /// Read-only view of active `TempCloneForm` alias -> parent mappings.
    /// A number that changes whenever the clone list does and is never the same in two
    /// games: a reader keyed on it walks `clones` only when it changed (#9315).
    pub fn clones_revision(&self) -> u64 {
        self.clones_revision
    }

    pub fn clones(&self) -> &FormMap<FormId> {
        &self.clones
    }

    /// Snapshot `source`'s session `MODL/` override (if any) onto `clone` at
    /// `TempCloneForm` creation time so pre-clone `SetModelPath` / `SetIdleAnimPath`
    /// edits carry onto `clone`, while post-clone edits to `source` remain isolated
    /// [observed: `w4g_02_tempcloneform_world_proj_csty`,
    /// `w4g_13_isidleplaying_and_idle_replace`].
    pub(crate) fn snapshot_model_path(&mut self, source: FormId, clone: FormId) {
        if let Some(val) = self.field_overrides.get(&(source, "MODL/".into())).cloned() {
            self.field_overrides.insert((clone, "MODL/".into()), val);
        }
    }
}

/// The functions of this file; `None` for any other name.
pub(crate) fn call(g: &mut Game, name: &str, subject: Option<FormId>, args: &[XVal]) -> Option<Result<XVal, String>> {
    let v = match name {
        // Keys without regard to case; numbers, strings and forms [observed: nvse-data;
        // the values last for the session, hypothesis].
        "setmodlocaldata" => {
            let v = args.get(1).cloned().unwrap_or(XVal::Num(0.0));
            g.mod_data.insert(text(args, 0).to_lowercase(), (text(args, 0), v));
            XVal::Num(1.0)
        }
        "getmodlocaldata" => g.mod_data.get(&text(args, 0).to_lowercase()).map_or(XVal::Num(0.0), |(_, v)| v.clone()),
        "modlocaldataexists" => yes(g.mod_data.contains_key(&text(args, 0).to_lowercase())),
        "removemodlocaldata" => yes(g.mod_data.remove(&text(args, 0).to_lowercase()).is_some()),
        "getallmodlocaldata" => {
            let entries = g.mod_data.values().map(|(k, v)| (XKey::Str(k.clone()), v.clone())).collect();
            XVal::Array(g.ext.new_array(ArrayKind::StringMap, entries))
        }
        // [documented: GetUserTime; observed: a string map of the 8 keys] the computer's
        // local time.
        "getusertime" => {
            let now = jiff::Timestamp::now().to_zoned_datetime(crate::local_time::system_zone());
            let pairs: [(&str, u32); 8] = [
                ("Year", now.year().max(0) as u32),
                ("Month", now.month() as u32),
                ("DayOfWeek", now.weekday().to_sunday_zero_offset() as u32),
                ("Day", now.day() as u32),
                ("Hour", now.hour() as u32),
                ("Minute", now.minute() as u32),
                ("Second", now.second() as u32),
                ("Millisecond", (now.millisecond() as u32).min(999)),
            ];
            let entries = pairs.iter().map(|(k, v)| (XKey::Str((*k).to_string()), XVal::Num(f64::from(*v)))).collect();
            XVal::Array(g.ext.new_array(ArrayKind::StringMap, entries))
        }
        // [documented: IsInventoryRef; observed: 1 on foreach's reference, 0 on a world
        // reference].
        "isinventoryref" => yes(subject.is_some_and(|r| g.temp_item(r).is_some())),
        // [documented: GetInvRefsForItem] the container's inventory references of an item:
        // one per kind of item here [hypothesis: the original may give one per stack].
        "getinvrefsforitem" => {
            let item = form(args, 0).unwrap_or(FormId(0));
            let c = subject.unwrap_or(FormId(0));
            // NVFIM patch: one reference per group of units that differ in condition or
            // mods (the original gives one per extra data list); a stack whose units are
            // all alike keeps its single whole-stack reference.
            let mut kinds: Vec<(f32, u8)> = Vec::new();
            let has = if let Ok(inv) = g.world.inventory_mut(c) {
                for (e, _) in inv.groups_for(item).filter(|(e, n)| *n > 0 && !e.live) {
                    let k = (e.condition_or_whole(), e.mods);
                    if !kinds.iter().any(|x| x.0.to_bits() == k.0.to_bits() && x.1 == k.1) {
                        kinds.push(k);
                    }
                }
                inv.count(item) > 0
            } else {
                false
            };
            let refs = if !has {
                Vec::new()
            } else if kinds.len() <= 1 {
                vec![XVal::Ref(g.temp_ref(c, item).0)]
            } else {
                kinds.iter().map(|&(cond, mods)| XVal::Ref(g.temp_ref_at(c, item, fnv_sim::Pick::row(Some(cond), mods)).0)).collect()
            };
            let entries = refs.into_iter().enumerate().map(|(i, r)| (XKey::Num(i as f64), r)).collect();
            XVal::Array(g.ext.new_array(ArrayKind::List, entries))
        }
        // [documented: IsEquipped; observed: 1 after EquipItem, 0 after UnequipItem] on an
        // inventory reference: its item is worn by its container.
        "isequipped" => match subject.and_then(|r| g.temp_item(r).map(|t| (t, g.temp_pick(r)))) {
            // NVFIM patch: a group's reference reads whether a unit of that group is worn.
            Some(((c, item), pick)) if pick != fnv_sim::Pick::ANY => yes(g.world.inventory_mut(c).is_ok_and(|inv| inv.groups_for(item).any(|(e, _)| e.equipped && e.picked(pick)))),
            Some(((c, item), _)) => yes(g.world.inventory_mut(c).is_ok_and(|inv| inv.is_equipped(item))),
            None => XVal::Num(0.0),
        },
        // [documented: TempCloneForm; IsClonedForm; observed: the clone keeps the
        // original's name, type and fields] a new form standing for the original, for the
        // session.
        "tempcloneform" => {
            // [documented: TempCloneForm; observed: `w6d5p3_27_tempcloneform_caller_clean`]
            // An explicit non-null form overrides the calling reference; an omitted or
            // explicit null (`0`) form falls back to the calling reference's base.
            let original = form(args, 0).or_else(|| subject.and_then(|r| crate::functions::base_of(g, r)));
            let Some(f) = original else { return Some(Ok(XVal::Ref(0))) };
            let local = args.get(1).is_some_and(XVal::truthy);
            let id = match g.next_clone_identity(local) {
                Ok(id) => id,
                Err(error) => return Some(Err(error)),
            };
            g.snapshot_combat_style(f, id);
            g.snapshot_sound_traits(f, id);
            g.snapshot_explosion_traits(f, id);
            g.snapshot_sound_flags(f, id);
            g.snapshot_magic_traits(f, id);
            g.snapshot_magic_effects(f, id);
            g.snapshot_ammo_traits(f, id);
            g.snapshot_projectile_traits(f, id);
            g.snapshot_weapon_sounds(f, id);
            g.snapshot_object_effect(f, id);
            g.snapshot_weapon_crit_damage(f, id);
            g.snapshot_model_path(f, id);
            g.clones.insert(id, f);
            g.clones_revision = next_revision();
            // A clone of an item goes into containers (MCM's list of mods, `World`).
            g.world.add_clone_item(id, f);
            g.snapshot_armor_overrides(f, id);
            XVal::Ref(id.0)
        }
        // Both the cloned base form and a placed reference whose base is a temporary clone
        // report 1 [observed: `w6d5_28_tempcloneform_scene_bases_placeatme`, icR=1, icB=1].
        "isclonedform" => yes(form(args, 0).or(subject).is_some_and(|f| {
            g.clones.contains_key(&f)
                || crate::functions::base_of(g, f).is_some_and(|b| g.clones.contains_key(&b))
        })),
        _ => return None,
    };
    Some(Ok(v))
}
