//! Quest objective targets: which targets of the objectives shown and not done pass their
//! conditions, and the door outdoors at which a target indoors is marked
//! (docs/spec-notes/quests-dialogue.md §2, "Target conditions"; ESM gap audit row 17).
//!
//! - A target's conditions run with the **target reference as subject** and no target
//!   [documented: GECK wiki Quest Objectives Tab, "the conditions are applied to the quest
//!   target", "Run on Target is invalid"; observed: the masters' subject-run `GetDead` /
//!   `GetDisabled` items on targets name no reference].
//! - The engine evaluates them for its markers as they change; the console's
//!   ShowQuestTargets and MoveToQuestTarget when called.

use crate::game::Game;
use fnv_sim::{FormId, World};
use std::collections::HashSet;

/// One target of an objective shown and not done, and whether its conditions pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetCheck {
    pub quest: FormId,
    pub objective: i32,
    /// The target's place in its objective's list, or its slot in the host's quest.
    pub index: usize,
    pub target: FormId,
    /// "Compass Marker Ignores Locks".
    pub ignores_locks: bool,
    /// The conditions pass: the target is marked.
    pub shown: bool,
    /// The host cell and position for a shared marker.
    pub at: Option<(FormId, [f32; 3])>,
}

impl Game<'_> {
    /// Every target of `quest`'s objectives shown and not done (objectives by index,
    /// targets in record order), each with whether its conditions pass now. A target
    /// with no reference (none set, or one the load order lacks) is left out.
    pub fn check_quest_targets(&mut self, quest: FormId) -> Vec<TargetCheck> {
        // A co-op guest's: the host's objectives (`Game::coop_host_quest`).
        let open: Vec<i32> = match &self.coop_host_quest {
            Some(h) if self.coop_guest && h.quest == quest => h.objectives.iter().filter(|(_, done)| !**done).map(|(i, _)| *i).collect(),
            _ if self.coop_guest => return Vec::new(),
            _ => {
                let Some(state) = self.quests.get(&quest) else { return Vec::new() };
                state.objectives.iter().filter(|(_, o)| o.displayed && !o.completed).map(|(i, _)| *i).collect()
            }
        };
        self.check_open_targets(quest, open)
    }

    /// The tracked quest's markers, using host slots for quests the host has.
    pub fn check_quest_markers(&mut self, quest: FormId) -> Vec<TargetCheck> {
        if !self.coop_guest {
            return self.check_quest_targets(quest);
        }
        let active = self.coop_host_quest.as_ref().filter(|h| h.quest == quest);
        if active.is_some() || self.coop_host_story.quests.contains_key(&quest) {
            if active.is_some_and(|h| h.completed || h.failed) {
                return Vec::new();
            }
            let mut targets = self.coop_host_story.marked_targets(quest);
            if let Some(h) = active {
                targets.retain(|c| h.objectives.get(&c.objective) != Some(&true));
            }
            return targets;
        }
        let Some(state) = self.quests.get(&quest).filter(|s| !s.completed && !s.failed) else { return Vec::new() };
        let open = state.objectives.iter().filter(|(_, o)| o.displayed && !o.completed).map(|(i, _)| *i).collect();
        self.check_open_targets(quest, open)
    }

    fn check_open_targets(&mut self, quest: FormId, open: Vec<i32>) -> Vec<TargetCheck> {
        let Some(def) = self.data.quests.get(&quest) else { return Vec::new() };
        let mut out = Vec::new();
        for objective in open {
            // One111's key for a target's list: the objective by its place among the
            // quest's objectives, the target by its place in the record
            // (`crate::ext_state::nvse_one111::ListKey::Three`).
            let place = def.objectives.keys().position(|k| *k == objective).and_then(|p| i32::try_from(p).ok()).unwrap_or(-2);
            let key = |t: usize| crate::ext_state::nvse_one111::ListKey::Three(quest, place, i32::try_from(t).unwrap_or(-1));
            // The scripts' target list when they changed it (`crate::nvse_jip10`): a
            // record's target keeps its conditions, an added one has none [hypothesis].
            if self.objective_targets_changed(quest, objective) {
                let record = def.objectives.get(&objective).map(|d| d.targets.clone()).unwrap_or_default();
                for (index, target) in self.objective_targets(quest, objective).into_iter().enumerate() {
                    let at = record.iter().position(|t| t.target == Some(target));
                    let t = at.map(|k| &record[k]);
                    let label = format!("QUST {quest} objective {objective} target {index}");
                    let shown = at.zip(t).is_none_or(|(k, t)| {
                        let conds = self.condition_list(key(k), &t.conditions);
                        self.conditions_pass(&conds, Some(target), None, &label)
                    });
                    out.push(TargetCheck { quest, objective, index, target, ignores_locks: t.is_some_and(|t| t.ignores_locks), shown, at: None });
                }
                continue;
            }
            for (index, t) in def.objectives.get(&objective).into_iter().flat_map(|d| d.targets.iter().enumerate()) {
                let Some(target) = t.target else { continue };
                let label = format!("QUST {quest} objective {objective} target {index}");
                // A list a script changed (One111's SetConditionFormThree…, `crate::nvse_one111`).
                let conds = self.condition_list(key(index), &t.conditions);
                let shown = self.conditions_pass(&conds, Some(target), None, &label);
                out.push(TargetCheck { quest, objective, index, target, ignores_locks: t.ignores_locks, shown, at: None });
            }
        }
        out
    }

    /// The references marked destroyed (`SetDestroyed 1`, a destruction stage with the
    /// Destroy flag, a save's destroyed form): the doors among them are left out of a
    /// marker's way ([`door_there`]).
    ///
    /// While the lazy `ExtraIndex` is up (`ExtraState::refresh_index`), only the references
    /// it lists as destroyed and those written since it was refreshed are read, with the
    /// same answer as the walk of every `RefExtra` that is left for when it is not
    /// [design].
    pub fn destroyed_refs(&self) -> HashSet<FormId> {
        if !self.extra.index.initialized {
            return self.extra.iter().filter(|(_, e)| e.destroyed).map(|(&r, _)| r).collect();
        }
        let dirty = self.extra.dirty_refs();
        self.extra.index.destroyed.iter().chain(dirty).copied().filter(|r| self.extra.get(r).is_some_and(|e| e.destroyed)).collect()
    }

    /// The doors outdoors (in an exterior cell) that lead into the interior `cell`, in
    /// FormID order.
    pub fn doors_into(&self, cell: FormId) -> Vec<FormId> {
        let refs = self.world.placed;
        refs.refs
            .iter()
            .filter(|(_, d)| {
                d.teleport.is_some_and(|t| refs.get(t.door).is_some_and(|inside| inside.cell == Some(cell)))
                    && d.cell.is_some_and(|c| refs.cell_world.contains_key(&c))
            })
            .map(|(id, _)| *id)
            .collect()
    }
}

impl crate::coop::HostStory {
    /// Host slots, excluding endings and completions already heard in the story.
    pub fn marked_targets(&self, quest: FormId) -> Vec<TargetCheck> {
        let state = self.quests.get(&quest);
        if state.is_some_and(|s| s.ended) {
            return Vec::new();
        }
        self.targets.range((quest, 0)..=(quest, u32::MAX))
            // Target slots can arrive before their quest entry or beyond its objective cap.
            .filter(|(_, c)| state.and_then(|s| s.objectives.get(&c.objective)) != Some(&true))
            .map(|(_, c)| *c)
            .collect()
    }
}

/// The door a marker for a target indoors stands at: of `doors` in the world now
/// ([`door_there`]), the first that is not locked in `world`, else the first; with
/// `ignores_locks` the first [hypothesis: the Objectives Tab's path "will attempt to avoid
/// locked doors if possible"; NVForever picks one door, quests-dialogue.md §2]. `None`
/// when none of `doors` is there.
pub fn marker_door(world: &World, destroyed: &HashSet<FormId>, doors: &[FormId], ignores_locks: bool) -> Option<FormId> {
    let mut there = doors.iter().copied().filter(|&d| door_there(world, destroyed, d));
    let first = there.clone().next();
    if ignores_locks {
        return first;
    }
    there.find(|d| !door_locked(world, *d)).or(first)
}

/// The door is in the world now: enabled (with its enable parents) and not deleted. A
/// marker never leads through a disabled door: Nellis's hangar has two pairs of doors on
/// the same spot, one into each version of the hangar, and the marker for Loyal led
/// through the disabled pair, so it pointed at the hangar door outside and back out of it
/// inside (issue #2566) [hypothesis: the original's marker path takes only doors that
/// are there]. The world map's door outdoors ([`marker_door`]) leaves such doors out too.
///
/// A door in `destroyed` (the references `SetDestroyed 1` or a destruction stage marked,
/// [`crate::game::Game::destroyed_refs`]) is not there either: it cannot be activated, so
/// no one can walk through it [documented: GECK wiki SetDestroyed, "Destroyed
/// doors/activators will no longer give rollover text and cannot be activated"], and a
/// marker that led through it pointed the player at a door that does nothing (the Hoover
/// Dam power plant's tower door, destroyed at the end of the battle, while the way in is
/// the next door along) [hypothesis: the original's marker path takes only doors that can
/// be used; observed: a play session on 2026-12-06 showed the route through the destroyed
/// door].
pub fn door_there(world: &World, destroyed: &HashSet<FormId>, door: FormId) -> bool {
    !destroyed.contains(&door) && world.peek(door).is_none_or(|s| !s.deleted()) && world.is_enabled(door).unwrap_or(true)
}

/// The door outdoors where the world map marks a target in the interior `cell`: one of
/// `direct`, the doors outdoors straight into it ([`marker_door`]), else the door outdoors
/// that starts the shortest way to it through other interiors ([`DoorGraph::outdoor_door`],
/// #2458).
pub fn outdoor_marker_door(world: &World, destroyed: &HashSet<FormId>, graph: &DoorGraph, direct: &[FormId], cell: FormId, ignores_locks: bool) -> Option<FormId> {
    marker_door(world, destroyed, direct, ignores_locks).or_else(|| graph.outdoor_door(world, destroyed, Place::of_cell(world.placed, cell), ignores_locks))
}

/// [design, #2538] The applicable lock, including the load door's partner (`World::lock_of`).
fn door_locked(world: &World, door: FormId) -> bool {
    world.lock_of(door).is_some_and(|l| l.locked)
}

/// Where a reference is, for the doors between places: an interior cell, or a worldspace
/// (its exterior cells are one place).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    Interior(FormId),
    World(FormId),
}

impl Place {
    /// The place of a reference in `cell`.
    pub fn of_cell(refs: &fnv_sim::RefTable, cell: FormId) -> Place {
        refs.cell_world.get(&cell).map_or(Place::Interior(cell), |&w| Place::World(w))
    }
}

/// Places joined by their load doors (REFR XTEL): from each place, the doors in it and
/// the place each leads to, in FormID order. Built once from the placed references.
#[derive(Debug, Clone, Default)]
pub struct DoorGraph {
    pub edges: std::collections::BTreeMap<Place, Vec<(FormId, Place)>>,
}

/// A quest marker leads through at most this many doors [design].
pub const MARKER_DOORS_MAX: usize = 8;

/// Whether a door leads anywhere, and through a lock: `None` when it is no way at all
/// (not there, [`door_there`]), else whether it counts as locked.
type DoorTest<'a> = &'a dyn Fn(FormId) -> Option<bool>;

/// What a marker's way makes of a door: one that is not there is no way, and a locked one
/// is a way to be avoided unless the target `ignores_locks`.
fn door_test<'a>(world: &'a World, destroyed: &'a HashSet<FormId>, ignores_locks: bool) -> impl Fn(FormId) -> Option<bool> + 'a {
    move |d| door_there(world, destroyed, d).then(|| !ignores_locks && door_locked(world, d))
}

/// One breadth-first search over a [`DoorGraph`] from one place (or several at once),
/// kept so that several targets share it: it goes on only as far as the next target asked
/// for needs.
///
/// The way it gives leads through the fewest locked doors; of those ways, through the
/// fewest doors; of those, the one found first, a place's doors in FormID order. It is at
/// most [`MARKER_DOORS_MAX`] doors long. So a lock no way can go around (the Strip's gate
/// to Freeside) does not make the locks further on count for nothing: until #10601 it
/// did, and the way from the Strip to Colonel Moore went in at a locked door of Hoover Dam
/// while the World Map marked an unlocked one [hypothesis: the Objectives Tab's path "will
/// attempt to avoid locked doors if possible" (GECK wiki), read as every door on the way
/// for itself].
///
/// A place is gone on from again only when it is reached through fewer locked doors than
/// before; a door is tested only when it could do that.
#[derive(Debug)]
struct WaySearch {
    /// Each arrival at a place, the starts first.
    arrivals: Vec<Arrival>,
    /// The arrival at each place reached with the fewest locked doors so far.
    best: std::collections::HashMap<Place, usize>,
    /// The next arrival to go on from.
    next: usize,
    /// The one target the search is for, when no other shares it: the dead ends beside the
    /// way to it are passed over ([`DoorGraph::leads_on`]). A shared search looks into them,
    /// as the next target asked for may be one.
    only: Option<Place>,
}

#[derive(Debug)]
struct Arrival {
    place: Place,
    /// Doors on the way here, and how many of them are locked.
    doors: usize,
    locked: usize,
    /// The arrival and door this one came from; `None` for a start.
    from: Option<(usize, FormId)>,
}

impl WaySearch {
    fn new(starts: &[Place]) -> WaySearch {
        let mut s = WaySearch { arrivals: Vec::new(), best: Default::default(), next: 0, only: None };
        for &place in starts {
            s.arrive(Arrival { place, doors: 0, locked: 0, from: None });
        }
        s
    }

    fn arrive(&mut self, a: Arrival) {
        self.best.insert(a.place, self.arrivals.len());
        self.arrivals.push(a);
    }

    /// The fewest locked doors on a way found to `place` so far.
    fn locked_to(&self, place: Place) -> Option<usize> {
        self.best.get(&place).map(|&i| self.arrivals[i].locked)
    }

    /// The doors from a start to `to`, empty when it is one; `test` must be the same test
    /// on every call of one search.
    fn path_to(&mut self, graph: &DoorGraph, to: Place, test: DoorTest) -> Option<Vec<FormId>> {
        // The first way without locked doors is the shortest one, as the arrivals are gone
        // on from in order of their doors; a way with some may still be bettered.
        while self.locked_to(to) != Some(0) && self.next < self.arrivals.len() {
            let i = self.next;
            self.next += 1;
            let Arrival { place, doors, locked, .. } = self.arrivals[i];
            if doors >= MARKER_DOORS_MAX {
                continue;
            }
            for &(door, next) in graph.edges.get(&place).into_iter().flatten() {
                let known = self.locked_to(next);
                if known.is_some_and(|k| k <= locked) {
                    continue;
                }
                if self.only.is_some_and(|only| !graph.leads_on(place, next, only)) {
                    continue;
                }
                let Some(lock) = test(door) else { continue };
                let locked = locked + usize::from(lock);
                if known.is_none_or(|k| locked < k) {
                    self.arrive(Arrival { place: next, doors: doors + 1, locked, from: Some((i, door)) });
                }
            }
        }
        let mut at = *self.best.get(&to)?;
        let mut way = Vec::new();
        while let Some((prev, door)) = self.arrivals[at].from {
            way.push(door);
            at = prev;
        }
        way.reverse();
        Some(way)
    }
}

/// The objective paths from one place to several targets ([`DoorGraph::path`] for each),
/// sharing one search that avoids locked doors and one that does not mind them.
/// The world and the set of destroyed references must not change between the calls of one `DoorWays`.
/// GetCurrentQuestObjectiveTeleportLinks ran a new search per target, each testing every
/// door it met, and cost about 540 µs a call on average, up to 31 ms [observed:
/// 2026-12-12, the script profiler, 244 plugins].
#[derive(Debug)]
pub struct DoorWays<'g> {
    graph: &'g DoorGraph,
    avoiding_locks: WaySearch,
    ignoring_locks: WaySearch,
}

impl<'g> DoorWays<'g> {
    pub fn new(graph: &'g DoorGraph, from: Place) -> DoorWays<'g> {
        DoorWays { graph, avoiding_locks: WaySearch::new(&[from]), ignoring_locks: WaySearch::new(&[from]) }
    }

    /// The same as `graph.path(world, destroyed, from, to, ignores_locks)`.
    pub fn path(&mut self, world: &World, destroyed: &HashSet<FormId>, to: Place, ignores_locks: bool) -> Option<Vec<FormId>> {
        let search = if ignores_locks { &mut self.ignoring_locks } else { &mut self.avoiding_locks };
        search.path_to(self.graph, to, &door_test(world, destroyed, ignores_locks))
    }
}

/// The ways [`DoorGraph::path`] gave from the player's place, kept while nothing they
/// depend on changes: the doors' locks ([`World::lock_serial`]), which references are
/// there ([`World::presence_serial`]), the destroyed references and the place the ways
/// start from. The compass keeps its first doors by the same rule (nvf-play compass.rs
/// `QuestDoorCache`).
#[derive(Debug, Default)]
pub struct DoorRoutes {
    of: Option<(u64, u64, Place)>,
    destroyed: HashSet<FormId>,
    ways: std::collections::HashMap<(Place, bool), Option<Vec<FormId>>>,
}

impl DoorRoutes {
    /// [`DoorGraph::path`] from `from` to `to`, searched for only when it is not known.
    /// `graph` must be the same one on every call.
    pub fn path(&mut self, graph: &DoorGraph, world: &World, destroyed: &HashSet<FormId>, from: Place, to: Place, ignores_locks: bool) -> Option<&[FormId]> {
        let now = Some((world.lock_serial(), world.presence_serial(), from));
        if self.of != now || self.destroyed != *destroyed {
            self.of = now;
            self.destroyed.clone_from(destroyed);
            self.ways.clear();
        }
        self.ways.entry((to, ignores_locks)).or_insert_with(|| DoorWays::new(graph, from).path(world, destroyed, to, ignores_locks)).as_deref()
    }
}

impl DoorGraph {
    /// The complete door sequence for an objective, including an empty sequence
    /// when both references are in the same place: the way through the fewest locked doors
    /// (none counts as locked with `ignores_locks`), then the fewest doors, at most
    /// [`MARKER_DOORS_MAX`], all in the world ([`WaySearch`]). The caller appends the
    /// target itself.
    pub fn path(&self, world: &World, destroyed: &HashSet<FormId>, from: Place, to: Place, ignores_locks: bool) -> Option<Vec<FormId>> {
        self.way(&[from], to, &door_test(world, destroyed, ignores_locks))
    }

    /// One [`WaySearch`] from `starts` to `to`, which passes over dead ends.
    fn way(&self, starts: &[Place], to: Place, test: DoorTest) -> Option<Vec<FormId>> {
        WaySearch { only: Some(to), ..WaySearch::new(starts) }.path_to(self, to, test)
    }

    /// The door outdoors (standing in a worldspace) where the world map marks a target
    /// indoors at `to`: the first door of the way into `to` from any worldspace
    /// ([`DoorGraph::path`]'s rule); `None` for a target outdoors or one no way leads to. A
    /// target several doors deep (Colonel Moore in Hoover Dam's power plant, #2458) is so
    /// marked at the door outdoors its building starts from [hypothesis: the original's
    /// world map marker for such a target, observer-checks.md question 179].
    pub fn outdoor_door(&self, world: &World, destroyed: &HashSet<FormId>, to: Place, ignores_locks: bool) -> Option<FormId> {
        if matches!(to, Place::World(_)) {
            return None;
        }
        let worlds: Vec<Place> = self.edges.keys().copied().filter(|p| matches!(p, Place::World(_))).collect();
        self.way(&worlds, to, &door_test(world, destroyed, ignores_locks))?.first().copied()
    }

    pub fn build(refs: &fnv_sim::RefTable) -> DoorGraph {
        let mut edges: std::collections::BTreeMap<Place, Vec<(FormId, Place)>> = Default::default();
        for (&id, d) in &refs.refs {
            let (Some(t), Some(cell)) = (d.teleport, d.cell) else { continue };
            let Some(dest) = refs.get(t.door).and_then(|o| o.cell) else { continue };
            edges.entry(Place::of_cell(refs, cell)).or_default().push((id, Place::of_cell(refs, dest)));
        }
        DoorGraph { edges }
    }

    /// The door of `from` that starts [`DoorGraph::path`]'s way to `to`; `None` when they
    /// are the same place or no way leads there.
    pub fn first_door(&self, world: &World, destroyed: &HashSet<FormId>, from: Place, to: Place, ignores_locks: bool) -> Option<FormId> {
        self.path(world, destroyed, from, to, ignores_locks)?.first().copied()
    }

    /// Whether a way from `place` to `to` may go through `next`, whatever state the doors
    /// are in: not through a place whose doors all lead back to `place`. Most of a
    /// worldspace's interiors are such places, and to ask whether a door is there and
    /// unlocked takes longer.
    fn leads_on(&self, place: Place, next: Place, to: Place) -> bool {
        next == to || self.edges.get(&next).is_some_and(|doors| doors.iter().any(|&(_, on)| on != place && on != next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The searches through the doors `open` allows, none of them locked.
    impl DoorGraph {
        fn search_from(&self, starts: &[Place], to: Place, open: impl Fn(FormId) -> bool) -> Option<Vec<FormId>> {
            self.way(starts, to, &|d| open(d).then_some(false))
        }

        fn search_path(&self, from: Place, to: Place, open: impl Fn(FormId) -> bool) -> Option<Vec<FormId>> {
            self.search_from(&[from], to, open)
        }

        fn search(&self, from: Place, to: Place, open: impl Fn(FormId) -> bool) -> Option<FormId> {
            self.search_path(from, to, open)?.first().copied()
        }

        /// The rule of [`WaySearch`] without its shortcuts: every way of at most
        /// [`MARKER_DOORS_MAX`] doors that enters no place twice is walked, and the first
        /// with the fewest locked doors, then the fewest doors, is kept.
        fn every_way(&self, from: Place, to: Place, test: DoorTest) -> Option<Vec<FormId>> {
            if from == to {
                return Some(Vec::new());
            }
            let mut best: Option<(usize, Vec<FormId>)> = None;
            let mut ways = std::collections::VecDeque::from([(vec![from], 0, Vec::new())]);
            while let Some((places, locked, doors)) = ways.pop_front() {
                if doors.len() >= MARKER_DOORS_MAX {
                    continue;
                }
                for &(door, next) in self.edges.get(places.last().unwrap()).into_iter().flatten() {
                    if places.contains(&next) {
                        continue;
                    }
                    let Some(lock) = test(door) else { continue };
                    let locked = locked + usize::from(lock);
                    let doors: Vec<FormId> = doors.iter().copied().chain([door]).collect();
                    if next == to {
                        // The ways come in order of their doors.
                        if best.as_ref().is_none_or(|b| locked < b.0) {
                            best = Some((locked, doors));
                        }
                        continue;
                    }
                    ways.push_back((places.iter().copied().chain([next]).collect(), locked, doors));
                }
            }
            best.map(|b| b.1)
        }
    }

    #[test]
    fn a_guest_uses_host_markers_for_host_quests_regardless_of_sync() {
        use crate::coop::{HostQuest, HostQuestState};
        use crate::coop_questlines::{bit, index, Questlines};
        use crate::data::GameData;
        use crate::quest::{Objective, ObjectiveState, QuestDef, QuestState, Target};
        use fnv_esm::{LoadOrder, Schema};
        use fnv_script::FunctionTable;
        use fnv_sim::{FormStore, RefTable};

        let lo = LoadOrder::new(&[]).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
        let schema = Schema::load_dir(root.join("fnv")).unwrap();
        let path = root.join("script/functions.json");
        let catalog = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let forms = FormStore::build(&lo, &schema);
        let refs = RefTable::build(&lo, &schema);
        let mut data = GameData::build(&lo, &schema, FunctionTable::load(&path).unwrap(), &catalog, &refs);
        let quest = FormId(1);
        let own = FormId(2);
        let host = FormId(3);
        let objective = Objective { index: 10, targets: vec![Target { target: Some(own), ..Default::default() }], ..Default::default() };
        data.quests.insert(quest, QuestDef { form: quest, objectives: [(10, objective)].into(), ..Default::default() });
        let mut g = Game::new(&data, World::new(&forms, &refs, Default::default()), Default::default());
        g.coop_guest = true;
        g.quests.insert(quest, QuestState { objectives: [(10, ObjectiveState { displayed: true, completed: false })].into(), ..Default::default() });
        g.coop_host_story.quests.insert(quest, HostQuestState { objectives: [(10, false)].into(), ..Default::default() });
        let at = Some((FormId(4), [1.0, 2.0, 3.0]));
        g.coop_host_story.targets.insert((quest, 0), TargetCheck { quest, objective: 10, index: 0, target: host, ignores_locks: true, shown: true, at });
        let line = index("house").unwrap();
        g.coop_questlines_cache.set(Questlines { of: [(quest, bit(line))].into() }).unwrap();

        g.player.quest_sync.on = Some(true);
        assert_eq!(g.check_quest_markers(quest)[0].at, at);
        assert_eq!(g.check_quest_markers(quest)[0].target, host);
        g.player.quest_sync.set_sat_out(line, true);
        assert_eq!(g.check_quest_markers(quest)[0].target, host);
        g.player.quest_sync.on = Some(false);
        assert_eq!(g.check_quest_markers(quest)[0].target, host);
        g.coop_host_story.quests.get_mut(&quest).unwrap().objectives.insert(10, true);
        assert!(g.check_quest_markers(quest).is_empty());

        g.coop_host_story.quests.remove(&quest);
        g.coop_host_quest = Some(HostQuest { quest, objectives: [(10, false)].into(), completed: false, failed: false });
        assert_eq!(g.check_quest_markers(quest)[0].target, host);
        g.coop_host_quest = None;
        assert_eq!(g.check_quest_markers(quest)[0].at, None);
        assert_eq!(g.check_quest_markers(quest)[0].target, own);
    }

    /// A worldspace W with a building B (two floors B1, B2) and a cave C entered from W.
    fn graph() -> DoorGraph {
        let (w, b1, b2, c) = (Place::World(FormId(1)), Place::Interior(FormId(10)), Place::Interior(FormId(11)), Place::Interior(FormId(20)));
        let mut g = DoorGraph::default();
        g.edges.insert(w, vec![(FormId(0x100), b1), (FormId(0x101), c)]);
        g.edges.insert(b1, vec![(FormId(0x110), w), (FormId(0x111), b2)]);
        g.edges.insert(b2, vec![(FormId(0x120), b1)]);
        g.edges.insert(c, vec![(FormId(0x130), w)]);
        g
    }

    #[test]
    fn a_marker_leads_through_the_first_door_of_the_shortest_way() {
        let g = graph();
        let (w, b2, c) = (Place::World(FormId(1)), Place::Interior(FormId(11)), Place::Interior(FormId(20)));
        // From the cave to the building's upper floor: out of the cave first.
        assert_eq!(g.search(c, b2, |_| true), Some(FormId(0x130)));
        // From outside: the building's door, two floors below the target.
        assert_eq!(g.search(w, b2, |_| true), Some(FormId(0x100)));
        // Upstairs to the cave: down first.
        assert_eq!(g.search(b2, c, |_| true), Some(FormId(0x120)));
        // There already, and a door shut on the only way.
        assert_eq!(g.search(c, c, |_| true), None);
        assert_eq!(g.search(w, b2, |d| d != FormId(0x111)), None);
    }

    #[test]
    fn objective_paths_keep_all_doors_and_do_not_walk_cycles() {
        let g = graph();
        let cave = Place::Interior(FormId(20));
        let upstairs = Place::Interior(FormId(11));
        assert_eq!(g.search_path(cave, upstairs, |_| true), Some(vec![FormId(0x130), FormId(0x100), FormId(0x111)]));
        assert_eq!(g.search_path(cave, cave, |_| true), Some(vec![]));
        assert_eq!(g.search_path(cave, upstairs, |d| d != FormId(0x111)), None);
        assert_eq!(g.search_path(cave, Place::Interior(FormId(999)), |_| true), None);
    }

    /// The ways are the ones a search finds that looks into every place, dead ends too, on
    /// 300 graphs of doors drawn at random.
    #[test]
    fn dead_ends_change_no_way() {
        let mut x = 11u32;
        let mut below = |n: u32| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 16) % n
        };
        let (mut found, mut none) = (0, 0);
        for graph in 0..300 {
            let places: Vec<Place> = (0..4 + below(12)).map(|n| if n < 2 { Place::World(FormId(n)) } else { Place::Interior(FormId(n)) }).collect();
            let mut g = DoorGraph::default();
            for door in 0..below(3 * places.len() as u32) {
                // Most lead out into the first and back, some only one way or to where they stand.
                let inside = places[below(places.len() as u32) as usize];
                let outside = if below(4) > 0 { places[0] } else { places[below(places.len() as u32) as usize] };
                g.edges.entry(outside).or_default().push((FormId(0x100 + 2 * door), inside));
                if below(6) > 0 {
                    g.edges.entry(inside).or_default().push((FormId(0x101 + 2 * door), outside));
                }
            }
            // Some doors are not there; in most graphs some of the others are locked.
            let (shut, locked) = (2 + below(5), below(8));
            let test: DoorTest = &|d| (d.0 % 7 != shut).then_some(d.0 % 5 == locked);
            // From each place, and from both worldspaces at once.
            let starts = places.iter().map(std::slice::from_ref).chain([&places[..2]]);
            for from in starts {
                for &to in &places {
                    let whole = WaySearch::new(from).path_to(&g, to, test);
                    assert_eq!(g.way(from, to, test), whole, "graph {graph}, {from:?} -> {to:?}: {g:?}");
                    *if whole.is_some() { &mut found } else { &mut none } += 1;
                }
            }
        }
        assert!(found > 5000 && none > 5000, "{found} ways, {none} without");
    }

    /// One shared search gives each target the path a search of its own gives, asked in
    /// any order, through the same doors, with the door limit (a chain of interiors
    /// longer than [`MARKER_DOORS_MAX`]) and places no way leads to.
    #[test]
    fn a_shared_search_finds_the_paths_one_search_per_target_finds() {
        let mut g = graph();
        // A chain W -> I0 -> I1 -> ... -> I11 behind door 0x200 + k, and a back door.
        let w = Place::World(FormId(1));
        let chain: Vec<Place> = (0..12).map(|k| Place::Interior(FormId(100 + k))).collect();
        g.edges.get_mut(&w).unwrap().push((FormId(0x200), chain[0]));
        for (k, pair) in chain.windows(2).enumerate() {
            g.edges.insert(pair[0], vec![(FormId(0x201 + k as u32), pair[1]), (FormId(0x300 + k as u32), w)]);
        }
        let mut places: Vec<Place> = g.edges.keys().copied().collect();
        places.extend(chain.iter().copied());
        places.push(Place::Interior(FormId(999)));
        places.push(Place::World(FormId(2)));
        places.sort();
        places.dedup();
        let tests: [DoorTest; 7] = [
            &|_| Some(false),
            &|d| (d != FormId(0x111)).then_some(false),
            &|d| (d != FormId(0x100) && d != FormId(0x205)).then_some(false),
            &|d| (d.0 % 3 != 0).then_some(false),
            // With locked doors: all of them, some, some beside doors that are not there.
            &|_| Some(true),
            &|d| Some(d.0 % 3 == 0),
            &|d| (d.0 % 5 != 0).then_some(d.0 % 2 == 0),
        ];
        for test in tests {
            for &from in &places {
                let mut shared = WaySearch::new(&[from]);
                // Forwards, then backwards over the same search: answers do not depend on
                // what was asked before.
                for &to in places.iter().chain(places.iter().rev()) {
                    let way = shared.path_to(&g, to, test);
                    assert_eq!(way, g.way(&[from], to, test), "{from:?} -> {to:?}");
                    let locks = |w: &Option<Vec<FormId>>| w.as_ref().map(|w| (w.iter().filter(|&&d| test(d) == Some(true)).count(), w.len()));
                    assert_eq!(locks(&way), locks(&g.every_way(from, to, test)), "{from:?} -> {to:?}");
                }
            }
        }
        // The limit holds: I11 is 12 doors from W, I7 is 8.
        assert_eq!(WaySearch::new(&[w]).path_to(&g, chain[11], &|_| Some(false)), None);
        assert_eq!(WaySearch::new(&[w]).path_to(&g, chain[7], &|_| Some(false)).map(|p| p.len()), Some(8));
    }

    /// `DoorWays::path`, one per start place and shared by every target, gives what
    /// `DoorGraph::path` gives for each, with and without "ignores locks".
    #[test]
    fn door_ways_give_the_objective_paths_of_door_graph_path() {
        let forms = fnv_sim::FormStore::default();
        let placed = fnv_sim::RefTable::default();
        let world = World::new(&forms, &placed, fnv_sim::SimConfig::default());
        let g = graph();
        let mut places: Vec<Place> = g.edges.keys().copied().collect();
        places.push(Place::Interior(FormId(999)));
        let none = Default::default();
        for &from in &places {
            let mut ways = DoorWays::new(&g, from);
            for &to in places.iter().chain(places.iter().rev()) {
                for ignores_locks in [false, true] {
                    assert_eq!(ways.path(&world, &none, to, ignores_locks), g.path(&world, &none, from, to, ignores_locks), "{from:?} -> {to:?}");
                }
            }
        }
    }

    #[test]
    fn a_target_several_doors_deep_is_marked_outdoors_at_its_buildings_door() {
        let g = graph();
        let upstairs = Place::Interior(FormId(11));
        // Upstairs is two doors from outside: the building's door outdoors (#2458).
        assert_eq!(g.search_from(&[Place::World(FormId(1))], upstairs, |_| true).and_then(|p| p.first().copied()), Some(FormId(0x100)));
        let worlds = [Place::World(FormId(1)), Place::World(FormId(2))];
        assert_eq!(g.search_from(&worlds, upstairs, |_| true), Some(vec![FormId(0x100), FormId(0x111)]));
        assert_eq!(g.search_from(&worlds, Place::World(FormId(2)), |_| true), Some(vec![]));
    }

    /// Two doors from the worldspace into the building: 0x100 (destroyed in these tests)
    /// and 0x102 beside it, and the building's second floor behind 0x111.
    fn two_ways_in() -> DoorGraph {
        let (w, b1, b2) = (Place::World(FormId(1)), Place::Interior(FormId(10)), Place::Interior(FormId(11)));
        let mut g = DoorGraph::default();
        g.edges.insert(w, vec![(FormId(0x100), b1), (FormId(0x102), b1)]);
        g.edges.insert(b1, vec![(FormId(0x111), b2)]);
        g
    }

    /// A marker never leads through a destroyed door (a door that cannot be activated), as
    /// it never leads through a disabled one: it takes the way that can be used. Failed
    /// before: the marker took the lowest door, the destroyed one (Hoover Dam's tower).
    #[test]
    fn a_marker_never_leads_through_a_destroyed_door() {
        let (forms, placed) = (fnv_sim::FormStore::default(), fnv_sim::RefTable::default());
        let world = World::new(&forms, &placed, fnv_sim::SimConfig::default());
        let g = two_ways_in();
        let (w, b1, b2) = (Place::World(FormId(1)), Place::Interior(FormId(10)), Place::Interior(FormId(11)));
        let none = HashSet::new();
        let gone: HashSet<FormId> = [FormId(0x100)].into_iter().collect();
        // Nothing destroyed: the lowest door, as before.
        assert_eq!(g.first_door(&world, &none, w, b2, false), Some(FormId(0x100)));
        assert_eq!(g.outdoor_door(&world, &none, b2, false), Some(FormId(0x100)));
        assert_eq!(marker_door(&world, &none, &[FormId(0x100), FormId(0x102)], false), Some(FormId(0x100)));
        // The first one destroyed: the next one along, for the compass, the Local Map,
        // the World Map and the objective's path.
        assert!(!door_there(&world, &gone, FormId(0x100)));
        assert!(door_there(&world, &gone, FormId(0x102)));
        assert_eq!(g.first_door(&world, &gone, w, b2, false), Some(FormId(0x102)));
        assert_eq!(g.first_door(&world, &gone, w, b2, true), Some(FormId(0x102)));
        assert_eq!(g.outdoor_door(&world, &gone, b2, false), Some(FormId(0x102)));
        assert_eq!(g.path(&world, &gone, w, b2, false), Some(vec![FormId(0x102), FormId(0x111)]));
        let mut ways = DoorWays::new(&g, w);
        for ignores_locks in [false, true] {
            assert_eq!(ways.path(&world, &gone, b2, ignores_locks), Some(vec![FormId(0x102), FormId(0x111)]));
        }
        assert_eq!(marker_door(&world, &gone, &[FormId(0x100), FormId(0x102)], false), Some(FormId(0x102)));
        assert_eq!(marker_door(&world, &gone, &[FormId(0x100)], true), None);
        // Every way destroyed: no marker at all rather than one at a dead door.
        let all: HashSet<FormId> = [FormId(0x100), FormId(0x102)].into_iter().collect();
        assert_eq!(g.first_door(&world, &all, w, b1, false), None);
        assert_eq!(g.outdoor_door(&world, &all, b1, false), None);
        assert_eq!(g.path(&world, &all, w, b1, false), None);
    }

    /// The Strip and Colonel Moore (#10601): the gate G between the two worldspaces is
    /// locked and there is no way around it; the dam has a locked way in (the lower FormID)
    /// and an unlocked one. The way from the Strip goes in at the unlocked one, as the World
    /// Map's marker does. Failed before: with no way free of locks, all locks were ignored,
    /// and the way went in at the locked door.
    #[test]
    fn a_lock_no_way_goes_around_leaves_the_others_avoided() {
        let (strip, mojave) = (Place::World(FormId(1)), Place::World(FormId(2)));
        let (tower1, tower2, plant) = (Place::Interior(FormId(10)), Place::Interior(FormId(11)), Place::Interior(FormId(12)));
        let (gate, locked, free, up1, up2) = (FormId(0x100), FormId(0x200), FormId(0x201), FormId(0x210), FormId(0x220));
        let mut g = DoorGraph::default();
        g.edges.insert(strip, vec![(gate, mojave)]);
        g.edges.insert(mojave, vec![(locked, tower1), (free, tower2)]);
        g.edges.insert(tower1, vec![(up1, plant)]);
        g.edges.insert(tower2, vec![(up2, plant)]);

        let forms = fnv_sim::FormStore::default();
        let mut placed = fnv_sim::RefTable::default();
        for door in [gate, locked, free, up1, up2] {
            placed.refs.insert(door, fnv_sim::refs::PlacedRef {
                id: door,
                sig: *b"REFR",
                edid: None,
                base: FormId(1),
                cell: None,
                stored_in: None,
                plugin: 0,
                flags: 0,
                in_persistent_group: true,
                pos: [0.0; 3],
                rot: [0.0; 3],
                scale: None,
                count: None,
                ammo: None,
                health: None,
                owner: None,
                lock: None,
                teleport: None,
                enable_parent: None,
                linked: None,
                patrol_idle: None,
                patrol_topic: None,
                merchant_container: None,
                marker_reputation: None,
                open_by_default: false,
                primitive: None,
                activate_parents: Vec::new(),
                parent_activate_only: false,
                ignored_by_sandbox: false,
                prompt: None,
                radiation: None,
                radius: None,
                encounter_zone: None,
                level_modifier: None,
                map_marker: None,
                radio: None,
            });
        }
        let mut world = World::new(&forms, &placed, fnv_sim::SimConfig::default());
        world.lock(gate, None).unwrap();
        world.lock(locked, None).unwrap();
        let none = HashSet::new();
        assert_eq!(g.outdoor_door(&world, &none, plant, false), Some(free));
        assert_eq!(g.path(&world, &none, strip, plant, false), Some(vec![gate, free, up2]));
        assert_eq!(DoorWays::new(&g, strip).path(&world, &none, plant, false), Some(vec![gate, free, up2]));
        assert_eq!(g.first_door(&world, &none, strip, plant, false), Some(gate));
        // A target that ignores locks: the lowest door, on both.
        assert_eq!(g.outdoor_door(&world, &none, plant, true), Some(locked));
        assert_eq!(g.path(&world, &none, strip, plant, true), Some(vec![gate, locked, up1]));
        // The unlocked way gone: through both locks rather than no way at all.
        let gone: HashSet<FormId> = [free].into_iter().collect();
        assert_eq!(g.outdoor_door(&world, &gone, plant, false), Some(locked));
        assert_eq!(g.path(&world, &gone, strip, plant, false), Some(vec![gate, locked, up1]));
    }
}
