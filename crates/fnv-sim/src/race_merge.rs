//! Opt-in additive `RACE` `HNAM` (hairs) and `ENAM` (eyes) merging across plugins, plus
//! optional playable hair/eye sharing across playable races [design, #6768: opt-in tweak
//! off by default; no third-party DLL or source consulted].
//!
//! Both `fnv-actor` (`ActorForms`, character creator, `AgeRace`/`SexChange` hair
//! validation) and `fnv-game` (`GetRaceHairs`, `GetRaceEyes`, `Generic*Form` codes 0/1,
//! `AddRaceEye`/`RemoveRaceEye`/`ClearRaceEyes`) share this module so runtime scripts
//! and the actor/character-creator layer always see identical lists.

use crate::form::{FormMap, FormSet};
use std::collections::HashSet;

use fnv_esm::{LoadOrder, Schema};
use serde_json::Value;

use crate::extract::{self, first, global, has_flag, local_fid, Decoded};
use crate::FormId;

/// Record header flag for a deleted record [documented: xEdit TES4/FO3/FNV record flags].
const DELETED_FLAG: u32 = 0x20;

/// Opt-in `RACE` `HNAM`/`ENAM` merge and playable-sharing switches [design].
///
/// `Default` has both switches off, leaving unmodded vanilla behaviour unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RaceHairEyeMerge {
    /// Union `HNAM` and `ENAM` across all non-deleted `RACE` overrides in load order,
    /// preserving first-seen order, deduplicating, and filtering out deleted or invalid
    /// forms.
    pub merge_overrides: bool,
    /// Append every live playable `HAIR` and `EYES` record (`DATA` flag `"Playable"`) to
    /// every playable `RACE` (`DATA` flag `"Playable"`), keeping each race's own entries
    /// first and deduplicating.
    pub share_playable: bool,
}

impl RaceHairEyeMerge {
    /// Whether either opt-in switch is enabled.
    pub const fn is_active(self) -> bool {
        self.merge_overrides || self.share_playable
    }
}

/// Precomputed winning and load-order-merged hair/eye lists for a single live `RACE`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RaceHairEyeEntry {
    /// Winning `RACE` `DATA` flag `"Playable"` (`0x01`)
    /// [documented: xEdit wbDefinitionsFNV.pas RACE DATA].
    pub playable: bool,
    /// Winning record's `HNAM` FormIDs (vanilla last-winner behaviour).
    pub winning_hairs: Vec<FormId>,
    /// Winning record's `ENAM` FormIDs (vanilla last-winner behaviour).
    pub winning_eyes: Vec<FormId>,
    /// Load-order union of `HNAM` across all non-deleted `RACE` overrides, deduplicated
    /// and filtered to live non-deleted `HAIR` forms.
    pub merged_hairs: Vec<FormId>,
    /// Load-order union of `ENAM` across all non-deleted `RACE` overrides, deduplicated
    /// and filtered to live non-deleted `EYES` forms.
    pub merged_eyes: Vec<FormId>,
}

/// Per-load-order `RACE` `HNAM`/`ENAM` and playable `HAIR`/`EYES` index shared by
/// `fnv-actor` and `fnv-game`.
#[derive(Debug, Clone, Default)]
pub struct RaceHairEyeData {
    races: FormMap<RaceHairEyeEntry>,
    /// All live non-deleted `HAIR` records with `DATA` flag `"Playable"`, sorted by
    /// global `FormId` (deterministic load-order plugin index, then local ID).
    playable_hairs: Vec<FormId>,
    /// All live non-deleted `EYES` records with `DATA` flag `"Playable"`, sorted by
    /// global `FormId` (deterministic load-order plugin index, then local ID).
    playable_eyes: Vec<FormId>,
}

impl RaceHairEyeData {
    /// Build from a `LoadOrder` through the Layer 1 schema.
    pub fn build(lo: &LoadOrder, schema: &Schema) -> RaceHairEyeData {
        let mut live_hairs = HashSet::new();
        let mut live_eyes = HashSet::new();
        let mut playable_hairs = Vec::new();
        let mut playable_eyes = Vec::new();
        let mut race_ids = Vec::new();

        for (&g, defs) in &lo.index {
            let Some(win) = defs.last() else { continue };
            let r = lo.records[win.plugin as usize][win.ordinal as usize];
            if r.header.flags & DELETED_FLAG != 0 {
                continue;
            }
            let id = FormId(g);
            match &r.header.sig {
                b"HAIR" => {
                    live_hairs.insert(id);
                    if let Ok(d) = extract::decode(r, schema) {
                        if first(&d, b"DATA").is_some_and(|f| has_flag(f, "Playable")) {
                            playable_hairs.push(id);
                        }
                    }
                }
                b"EYES" => {
                    live_eyes.insert(id);
                    if let Ok(d) = extract::decode(r, schema) {
                        if first(&d, b"DATA").is_some_and(|f| has_flag(f, "Playable")) {
                            playable_eyes.push(id);
                        }
                    }
                }
                b"RACE" => race_ids.push(g),
                _ => {}
            }
        }

        playable_hairs.sort_unstable();
        playable_eyes.sort_unstable();
        race_ids.sort_unstable();

        let mut races = FormMap::with_capacity_and_hasher(race_ids.len(), Default::default());
        for g in race_ids {
            let Some(defs) = lo.index.get(&g) else { continue };
            let Some(win) = defs.last() else { continue };
            let win_pi = win.plugin as usize;
            let win_rec = lo.records[win_pi][win.ordinal as usize];
            let Ok(win_decoded) = extract::decode(win_rec, schema) else { continue };

            let playable = first(&win_decoded, b"DATA")
                .and_then(|v| v.get("flags"))
                .is_some_and(|f| has_flag(f, "Playable"));
            let winning_hairs = decode_form_list(lo, win_pi, &win_decoded, b"HNAM");
            let winning_eyes = decode_form_list(lo, win_pi, &win_decoded, b"ENAM");

            let mut merged_hairs = Vec::new();
            let mut seen_hairs = HashSet::new();
            let mut merged_eyes = Vec::new();
            let mut seen_eyes = HashSet::new();

            let last_idx = defs.len() - 1;
            for (idx, def) in defs.iter().enumerate() {
                let pi = def.plugin as usize;
                let rec = lo.records[pi][def.ordinal as usize];
                if &rec.header.sig != b"RACE" || rec.header.flags & DELETED_FLAG != 0 {
                    continue;
                }
                let decoded_owned;
                let decoded = if idx == last_idx {
                    &win_decoded
                } else {
                    match extract::decode(rec, schema) {
                        Ok(d) => {
                            decoded_owned = d;
                            &decoded_owned
                        }
                        Err(_) => continue,
                    }
                };
                for h in decode_form_list(lo, pi, decoded, b"HNAM") {
                    if live_hairs.contains(&h) && seen_hairs.insert(h) {
                        merged_hairs.push(h);
                    }
                }
                for e in decode_form_list(lo, pi, decoded, b"ENAM") {
                    if live_eyes.contains(&e) && seen_eyes.insert(e) {
                        merged_eyes.push(e);
                    }
                }
            }

            races.insert(
                FormId(g),
                RaceHairEyeEntry {
                    playable,
                    winning_hairs,
                    winning_eyes,
                    merged_hairs,
                    merged_eyes,
                },
            );
        }

        RaceHairEyeData { races, playable_hairs, playable_eyes }
    }

    /// Resolve the `HNAM` hair list for `race` under `merge`.
    /// Returns `None` when `race` is not a live `RACE` record.
    pub fn hairs_for(&self, race: FormId, merge: RaceHairEyeMerge) -> Option<Vec<FormId>> {
        let entry = self.races.get(&race)?;
        Some(resolve_list(&entry.winning_hairs, &entry.merged_hairs, &self.playable_hairs, entry.playable, merge))
    }

    /// Resolve the `ENAM` eye list for `race` under `merge`.
    /// Returns `None` when `race` is not a live `RACE` record.
    pub fn eyes_for(&self, race: FormId, merge: RaceHairEyeMerge) -> Option<Vec<FormId>> {
        let entry = self.races.get(&race)?;
        Some(resolve_list(&entry.winning_eyes, &entry.merged_eyes, &self.playable_eyes, entry.playable, merge))
    }

    /// All live playable `HAIR` FormIDs, in deterministic load order.
    pub fn playable_hairs(&self) -> &[FormId] {
        &self.playable_hairs
    }

    /// All live playable `EYES` FormIDs, in deterministic load order.
    pub fn playable_eyes(&self) -> &[FormId] {
        &self.playable_eyes
    }
}

fn resolve_list(
    winning: &[FormId],
    merged: &[FormId],
    playable_pool: &[FormId],
    race_playable: bool,
    merge: RaceHairEyeMerge,
) -> Vec<FormId> {
    if !merge.is_active() {
        return winning.to_vec();
    }
    let mut out = if merge.merge_overrides { merged.to_vec() } else { winning.to_vec() };
    if merge.share_playable && race_playable {
        let mut seen: FormSet = out.iter().copied().collect();
        for &id in playable_pool {
            if seen.insert(id) {
                out.push(id);
            }
        }
    }
    out
}

fn decode_form_list(lo: &LoadOrder, pi: usize, d: &[Decoded], sig: &[u8; 4]) -> Vec<FormId> {
    first(d, sig)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| local_fid(v).and_then(|l| global(lo, pi, l).ok().flatten()))
                .collect()
        })
        .unwrap_or_default()
}
