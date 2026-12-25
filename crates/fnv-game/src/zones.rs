//! Encounter zones in the game: a zone's level is set when its first cell loads, and the
//! leveled lists of every actor and container placed there are read at the reference's
//! level from then on (docs/spec-notes/encounter-zones.md; the rules are
//! `fnv_sim::zones`).

use crate::data::ActorDef;
use crate::game::Game;
use fnv_sim::zones::LevelAt;
use fnv_sim::form::FastFormPairHasher;
use fnv_sim::FormId;
use serde::Serialize;

/// What a cell load did to levels: a zone's level set, or a leveled actor fixed at a
/// level (for the engine's log and its drawn actors).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LevelNews {
    /// `zone` was entered for the first time: its level is now `level` (its minimum
    /// `min_level`, the player at `player_level`).
    Zone { zone: FormId, level: u16, min_level: i8, player_level: u16 },
    /// The placed actor `actor`, whose template chain meets the leveled list `list`, was
    /// fixed at `at` and stands for `base` (the end of its template chain); `at_display` is what it stood for at the fixed level 1 used before
    /// encounter zones were read (for the log: which actors the zones changed).
    Actor { actor: FormId, list: FormId, at: LevelAt, base: Option<FormId>, at_display: Option<FormId>, zone: Option<FormId> },
}

/// `NVF_TEMPLATE_CACHE` (local perf round 7, on unless `=0`): [`Game::runtime_template_source`]
/// answers from a per-thread cache keyed by session list edits and runtime actor edits.
pub(crate) fn template_cache_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_TEMPLATE_CACHE").map_or(true, |v| v.trim() != "0"))
}

/// A fresh list-edit generation: unique over the process, so two games (or a game and
/// its restored successor) never share cache entries.
pub(crate) fn next_actor_lists_gen() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TemplateKey {
    base: FormId,
    seed: FormId,
    level: u16,
    all_levels: bool,
    /// The group's flag reader (`from_template`), by address: a different reader is a
    /// different chain.
    group: usize,
}

/// In two halves, for [`FastFormPairHasher`]: the actor, and what is mostly the same for all.
impl std::hash::Hash for TemplateKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let rest = (self.group as u32).rotate_left(8) ^ (u32::from(self.level) << 1) ^ u32::from(self.all_levels);
        state.write_u32(self.base.0.wrapping_add(rest));
        state.write_u32(self.seed.0);
    }
}

/// Entries a thread keeps before it starts again [our choice: a few MB at most].
const TEMPLATE_CACHE_MAX: usize = 1 << 16;

type Generation = (u64, u64);
type Answers = std::collections::HashMap<TemplateKey, Option<FormId>, std::hash::BuildHasherDefault<FastFormPairHasher>>;

/// Keep recent games separate so growth never copies answers from a
/// previous game. Multiple active games can share a thread. A miss must
/// still release the borrow before computing the answer.
#[derive(Default)]
struct TemplateCache {
    tables: Vec<(Generation, Answers)>,
}

impl TemplateCache {
    // Keep the most recently populated generation first. Swapping between
    // games on hits only searches this short list and moves no tables.
    fn get(&self, generation: Generation, key: &TemplateKey) -> Option<Option<FormId>> {
        self.tables.iter().find(|(g, _)| *g == generation)?.1.get(key).copied()
    }

    fn insert(&mut self, generation: Generation, key: TemplateKey, answer: Option<FormId>) {
        const KEEP: usize = 4;
        if let Some(i) = self.tables.iter().position(|(g, _)| *g == generation) {
            self.tables[..=i].rotate_right(1);
        } else {
            let entries = if self.tables.len() == KEEP {
                let (_, mut oldest) = self.tables.pop().unwrap();
                if oldest.capacity() > TEMPLATE_CACHE_MAX / KEEP {
                    Answers::default()
                } else {
                    oldest.clear();
                    oldest
                }
            } else {
                Answers::default()
            };
            self.tables.insert(0, (generation, entries));
        }
        // The previous per-thread limit applies across the tables together.
        if self.tables.iter().map(|(_, m)| m.len()).sum::<usize>() >= TEMPLATE_CACHE_MAX {
            self.tables.truncate(1);
            if self.tables[0].1.len() >= TEMPLATE_CACHE_MAX {
                self.tables[0].1.clear();
            }
        }
        self.tables[0].1.insert(key, answer);
    }
}

thread_local! {
    static TEMPLATE_CACHE: std::cell::RefCell<TemplateCache> = Default::default();
}

/// News kept untaken at most.
const MAX_NEWS: usize = 4096;

impl<'a> Game<'a> {
    /// The player's level as leveled lists read it.
    pub(crate) fn list_player_level(&self) -> u16 {
        self.player_level().clamp(1.0, f64::from(u16::MAX)) as u16
    }

    /// Tell the world the player's level, for its item rolls (`World::set_player_level`;
    /// not locks, and not saved). `self.world` is the played world during a game
    /// turn (the engine's `script::with_world`); called outside one it reaches only the
    /// stand-in, and the next tick puts it right.
    pub fn sync_player_level(&mut self) {
        self.world.set_player_level(self.list_player_level());
    }

    /// The encounter zone's current level, once visited (`None` before first entry).
    /// With `bNoLockEncounterZoneLevels` enabled, a visited zone recomputes its level
    /// against the current player level (respecting `min_level` and `Match PC Below
    /// Minimum Level`, including session `SetZoneMinLevel` / `SetZoneFlag` overrides)
    /// instead of staying frozen at its first-visit level [design: docs/design/tweaks.md].
    pub fn zone_level(&self, zone: FormId) -> Option<u16> {
        let locked = self.world.zone_level(zone)?;
        if self.tweaks.no_lock_encounter_zone_levels {
            let def = self.world.effective_zone_def(zone).unwrap_or_default();
            Some(fnv_sim::zones::level_on_entry(&def, self.list_player_level()))
        } else {
            Some(locked)
        }
    }

    /// The level `r` reads leveled lists at (`fnv_sim::World::level_at_with_zone_lock`):
    /// fixed when its cell was loaded, else what it would be fixed at now (recomputing a
    /// zone's level against the current player level when `bNoLockEncounterZoneLevels` is
    /// enabled).
    pub fn leveled_at(&self, r: FormId) -> LevelAt {
        self.world.level_at_with_zone_lock(r, self.list_player_level(), !self.tweaks.no_lock_encounter_zone_levels)
    }

    /// The reference whose FormID seeds the leveled picks of `r`: itself until
    /// ResurrectActor rolled them again (`fnv_sim::leveled::roll_seed`, `crate::resurrect`),
    /// as the engine's drawn actor and the carried items are seeded. Every group of data
    /// then comes from the same pick (docs/spec-notes/actors.md §1.3).
    pub fn pick_seed(&self, r: FormId) -> FormId {
        fnv_sim::leveled::roll_seed(r, self.extra.get(&r).map_or(0, |e| e.rolls))
    }

    /// The actor base that supplies a group of the data of `r` (placed with `base`), its
    /// leveled lists read at its level with its pick seed
    /// ([`crate::data::GameData::template_source_at`]).
    pub fn template_source(&self, base: FormId, r: FormId, from_template: fn(&ActorDef) -> bool) -> Option<(FormId, &'a ActorDef)> {
        // Seed and level only affect leveled picks. An actor with no TPLT
        // does not read either or call the group selector.
        if let Some(d) = self.data.untemplated_actor(base) {
            return Some((base, d));
        }
        self.runtime_template_source(base, self.pick_seed(r), self.leveled_at(r), from_template)
    }

    /// Runtime template selection when the caller holds the played world's level
    /// and seed, rather than the script world's between-turn stand-in.
    pub fn runtime_template_source(&self, base: FormId, seed: FormId, at: LevelAt, from_template: fn(&ActorDef) -> bool) -> Option<(FormId, &'a ActorDef)> {
        let data: &'a crate::data::GameData = self.data;
        if !template_cache_on() {
            return data.template_source_at_with(base, seed, at, from_template, &|id| self.actor_list_override(id));
        }
        // Runtime actor definitions and injections can change inside one game.
        // Keep their revision separate from script list edits. Per-thread caching (the hostility
        // rounds read it on the compute pool) lets a fight's thousands of reads per frame
        // walk the leveled picks (a seeded ChaCha8 and the lists) once per actor.
        let generation = (self.actor_lists_gen, data.runtime_actor_rev());
        let key = TemplateKey {
            base,
            seed,
            level: at.level,
            all_levels: at.all_levels,
            group: from_template as usize,
        };
        let hit = TEMPLATE_CACHE.with(|c| c.borrow().get(generation, &key));
        let id = match hit {
            Some(id) => id,
            None => {
                let id = data.template_source_at_with(base, seed, at, from_template, &|id| self.actor_list_override(id)).map(|(id, _)| id);
                TEMPLATE_CACHE.with(|c| c.borrow_mut().insert(generation, key, id));
                id
            }
        };
        id.and_then(|id| data.actors.get(&id).map(|d| (id, d)))
    }

    /// Like [`Game::template_source`], returning only the resolved FormID so
    /// runtime-only overlay actors resolve cleanly without requiring a static borrow.
    pub fn template_source_id(&self, base: FormId, r: FormId, from_template: fn(&ActorDef) -> bool) -> Option<FormId> {
        if self.data.untemplated_actor(base).is_some() {
            return Some(base);
        }
        self.runtime_template_source_id(base, self.pick_seed(r), self.leveled_at(r), from_template)
    }

    /// Like [`Game::runtime_template_source`], returning only the resolved FormID.
    pub fn runtime_template_source_id(&self, base: FormId, seed: FormId, at: LevelAt, from_template: fn(&ActorDef) -> bool) -> Option<FormId> {
        self.data.template_source_id_at_with(base, seed, at, from_template, &|id| self.actor_list_override(id))
    }

    /// The creature whose own Is Ghost and Invulnerable flags `r` (placed with `base`)
    /// has, its leveled lists read at its level with its pick seed
    /// ([`crate::data::GameData::own_flags_source_at_with`]).
    pub fn own_flags_source(&self, base: FormId, r: FormId) -> Option<(FormId, &'a ActorDef)> {
        let data: &'a crate::data::GameData = self.data;
        data.own_flags_source_at_with(base, self.pick_seed(r), self.leveled_at(r), &|id| self.actor_list_override(id))
    }

    /// The actor base whose name `r` (placed with `base`) is shown by, at its level.
    pub fn display_base(&self, base: FormId, r: FormId) -> FormId {
        self.template_source_id(base, r, |d| d.template_base).unwrap_or(base)
    }

    /// Minor actor flags from the same runtime list view as drawing and gameplay, through
    /// the "Use Model/Animation" template as [`crate::data::GameData::minor_flags`], with
    /// the session's SetActorBaseFlags overrides.
    pub fn runtime_minor_flags(&self, base: FormId, seed: FormId, at: LevelAt) -> crate::templates::MinorFlags {
        use crate::actor_values::acbs;
        use std::borrow::Cow;
        // Asked of every actor near the player in every frame; only an actor made at run
        // time cannot be lent, so it is not among the kept answers.
        let found = if self.data.only_authored_actors() {
            self.runtime_template_source(base, seed, at, |d| d.template_model).map(|(id, d)| (id, Cow::Borrowed(d)))
        } else {
            self.data.template_source_resolved_at_with(base, seed, at, |d| d.template_model, &|id| self.actor_list_override(id))
        };
        found.map_or(Default::default(), |(id, d)| {
            let crea = &d.sig == b"CREA";
            crate::templates::MinorFlags {
                not_pushable: self.acbs_flag(id, &d, acbs::NOT_PUSHABLE, |d| d.not_pushable),
                no_head_track: self.acbs_flag(id, &d, acbs::NO_HEAD_TRACK, |d| d.no_head_track),
                no_head: crea && self.acbs_flag(id, &d, acbs::NO_HEAD, |d| d.no_head),
                no_right_arm: crea && self.acbs_flag(id, &d, acbs::NO_RIGHT_ARM, |d| d.no_right_arm),
                no_left_arm: crea && self.acbs_flag(id, &d, acbs::NO_LEFT_ARM, |d| d.no_left_arm),
            }
        })
    }

    /// Whether actor `r` has ACBS Not Pushable (bit 27) as it runs now (its template chain
    /// at its level, a SetActorBaseFlags change included): nothing pushes it aside, neither
    /// the player nor other actors [documented: GECK wiki, Animation Tab: "Not Pushable:
    /// Cannot be pushed by the player, NPCs or other forces"; actor-fields.md §1].
    pub fn not_pushable(&self, r: FormId) -> bool {
        crate::functions::base_of(self, r).is_some_and(|base| self.runtime_minor_flags(base, self.pick_seed(r), self.leveled_at(r)).not_pushable)
    }

    /// The base form whose voice type `r` (placed with `base`) speaks with: the "Traits"
    /// source of its template chain, at its level, so an actor whose traits come from a
    /// leveled list speaks with the voice of the entry picked for it (the one whose race
    /// and sex it shows; docs/spec-notes/voice.md §7). `base` itself for a talking
    /// activator or an actor without such a template. `GetIsVoiceType` reads the same
    /// source (`Game::traits_def`), so a line chosen for a voice is played in that voice.
    pub fn voice_base(&self, base: FormId, r: FormId) -> FormId {
        self.voice_base_in(&self.world, base, r)
    }

    /// [`Game::voice_base`] with `r`'s level read from `world`: for callers that hold the
    /// world themselves between frames (the engine, `script::with_world`).
    pub fn voice_base_in(&self, world: &fnv_sim::World, base: FormId, r: FormId) -> FormId {
        let at = world.level_at_with_zone_lock(r, self.list_player_level(), !self.tweaks.no_lock_encounter_zone_levels);
        // Seeded as the drawn actor and its carried items are: by the reference until
        // ResurrectActor rolled its picks again, so a resurrected actor speaks with the
        // voice of the entry it now shows.
        let seed = fnv_sim::leveled::roll_seed(r, self.extra.get(&r).map_or(0, |e| e.rolls));
        self.data.template_source_id_at_with(base, seed, at, |d| d.template_traits, &|id| self.actor_list_override(id)).unwrap_or(base)
    }

    /// `cell` comes into the loaded area: its encounter zone gets its level if it has none,
    /// and the actors and containers placed there are fixed at their level
    /// (`fnv_sim::zones`). A placed actor whose carried items come from a leveled pick takes
    /// them from the pick at that level, unless they were rolled already.
    pub(crate) fn fix_cell_levels(&mut self, cell: FormId) {
        self.world.set_no_lock_encounter_zone_levels(self.tweaks.no_lock_encounter_zone_levels);
        let player_level = self.list_player_level();
        let placed = self.world.placed;
        // A script's zone for the cell or its worldspace first (`nvse_jg5::cell_zone`).
        let mut zones: Vec<FormId> = crate::nvse_jg5::cell_zone(self, cell).into_iter().collect();
        let refs: Vec<FormId> = placed.by_cell.get(&cell).cloned().unwrap_or_default();
        for &r in &refs {
            zones.extend(self.world.ref_own_zone(r));
        }
        for z in zones {
            if let Some(level) = self.world.enter_zone(z, player_level) {
                self.zone_levels_set += 1;
                let min_level = self.zone(z).map_or(0, |d| d.min_level);
                self.push_level_news(LevelNews::Zone { zone: z, level, min_level, player_level });
            }
        }
        for r in refs {
            self.fix_ref_level(r, player_level, false);
        }
    }

    /// Fix the level of the placed actor or container `r` (when not fixed yet). `reroll`:
    /// its carried items are about to be rolled again, so their source follows the new
    /// pick even though they were rolled before.
    fn fix_ref_level(&mut self, r: FormId, player_level: u16, reroll: bool) {
        let placed = self.world.placed;
        let Some(p) = placed.get(r) else { return };
        let actor = matches!(&p.sig, b"ACHR" | b"ACRE");
        if !actor && self.world.forms.sig(p.base) != Some(*b"CONT") {
            return;
        }
        let Some(at) = self.world.fix_level(r, player_level) else { return };
        if !actor {
            return;
        }
        // Carried items not rolled yet come from the pick at this level.
        if reroll || self.world.peek(r).is_none() {
            let source = self.template_source_id(p.base, r, |d| d.template_inventory).filter(|&s| s != p.base);
            self.world.set_inventory_source(r, source);
        }
        let (base, list) = self.chain_end(p.base, crate::templates::Picks::at(self.pick_seed(r), at));
        if let Some(list) = list {
            let (at_display, _) = self.chain_end(p.base, crate::templates::Picks::new(self.pick_seed(r)));
            self.push_level_news(LevelNews::Actor { actor: r, list, at, base, at_display, zone: self.world.zone_of(r) });
        }
    }

    /// The actor at the end of `base`'s template chain (every `TPLT` followed, whatever the
    /// flags), with `picks`; and the first leveled list met on the way (`None`: the chain
    /// meets none, the level does not matter to it).
    fn chain_end(&self, base: FormId, mut picks: crate::templates::Picks) -> (Option<FormId>, Option<FormId>) {
        let lists = |id| self.actor_list_override(id);
        let mut id = self.data.actor_base_with(base, &mut picks, &lists);
        for _ in 0..16 {
            let Some(next) = id.and_then(|i| self.data.runtime_actor(i)).and_then(|d| d.template).and_then(|t| self.data.actor_base_with(t, &mut picks, &lists)) else { break };
            if Some(next) == id {
                break;
            }
            id = Some(next);
        }
        (id, picks.picked().first().map(|p| p.0))
    }

    /// `r` is made anew by a cell reset: its level is fixed again at the player's level
    /// now (its zone's level stays as it was unless `bNoLockEncounterZoneLevels` is on).
    pub(crate) fn refix_level(&mut self, r: FormId) {
        self.world.set_no_lock_encounter_zone_levels(self.tweaks.no_lock_encounter_zone_levels);
        self.world.unfix_level(r);
        let player_level = self.list_player_level();
        self.fix_ref_level(r, player_level, true);
    }

    /// Keep `n` for [`Game::take_level_news`] (at most [`MAX_NEWS`]: a caller that never
    /// takes them does not grow the list for ever).
    fn push_level_news(&mut self, n: LevelNews) {
        if self.level_news.len() < MAX_NEWS {
            self.level_news.push(n);
        }
    }

    /// The zone levels set and leveled actors fixed since the last call.
    pub fn take_level_news(&mut self) -> Vec<LevelNews> {
        std::mem::take(&mut self.level_news)
    }
}

#[cfg(test)]
mod template_cache_tests {
    use super::*;

    fn key(seed: u32) -> TemplateKey {
        TemplateKey { base: FormId(42), seed: FormId(seed), level: 9, all_levels: false, group: 1 }
    }

    #[test]
    fn template_answers_stay_with_their_game_and_runtime_overlay() {
        let mut c = TemplateCache::default();
        let key = key(14);
        for gen in 1..=4 {
            c.insert((gen, 7), key, Some(FormId(gen as u32)));
        }
        for gen in 1..=4 {
            assert_eq!(c.get((gen, 7), &key), Some(Some(FormId(gen as u32))));
            assert_eq!(c.get((gen, 8), &key), None);
            assert_eq!(c.get((gen, 7), &TemplateKey { all_levels: true, ..key }), None);
            assert_eq!(c.get((gen, 7), &TemplateKey { group: 2, ..key }), None);
        }
        c.insert((4, 8), key, None);
        assert_eq!(c.get((1, 7), &key), None);
        assert_eq!(c.get((4, 7), &key), Some(Some(FormId(4))));
        assert_eq!(c.get((4, 8), &key), Some(None));
    }

    #[test]
    fn template_tables_share_one_entry_limit() {
        let mut c = TemplateCache::default();
        for i in 0..(TEMPLATE_CACHE_MAX * 3 / 2) {
            c.insert(((i % 4) as u64, 1), key(i as u32), None);
            assert!(c.tables.iter().map(|(_, m)| m.len()).sum::<usize>() <= TEMPLATE_CACHE_MAX);
        }
        for i in 0..=TEMPLATE_CACHE_MAX {
            c.insert((10, 2), key(i as u32), Some(FormId(123)));
        }
        assert_eq!(c.get((10, 2), &key(TEMPLATE_CACHE_MAX as u32)), Some(Some(FormId(123))));
        assert!(c.tables.iter().map(|(_, m)| m.len()).sum::<usize>() <= TEMPLATE_CACHE_MAX);
    }
}
