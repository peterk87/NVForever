//! [design] A private set of listings for the World Map. Only a real Travel
//! can hand them to the streamer. Models and parts use the usual caches.

use super::*;
use nvf_play::pipboy::{PipBoy, data::{DataState, travel::Pending}};
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering::Relaxed}};
use std::time::{Duration, Instant};

pub(crate) struct TravelAheadPlugin;

fn enabled_on(android: bool, setting: Option<&str>) -> bool {
    !android && setting.map(str::trim) != Some("0")
}

impl Plugin for TravelAheadPlugin {
    fn build(&self, app: &mut App) {
        if enabled_on(cfg!(target_os = "android"), std::env::var("NVF_TRAVEL_AHEAD").ok().as_deref()) {
            // PostUpdate sees both the final highlight and the result of the
            // pre-travel hook, even on a frame that closes the menu.
            app.init_resource::<Preview>()
                .add_systems(PostUpdate, follow_map)
                .add_systems(Update, arrive.after(super::travel).before(super::stream));
        }
    }
}

#[derive(Default)]
struct Focus {
    since: Option<(u32, Instant)>,
    asked: bool,
}

impl Focus {
    fn select(&mut self, interest: Option<(u32, bool)>, room: bool, now: Instant) -> Option<u32> {
        let Some((id, question)) = interest.filter(|_| room) else {
            *self = Self::default();
            return None;
        };
        if self.since.is_none_or(|(old, _)| old != id) {
            self.since = Some((id, now));
            self.asked = false;
        }
        // No or a veto leaves the pointer on the very same marker. Wait for
        // another question or for the pointer to leave before reading again.
        self.asked |= question;
        let hovered = self.since.is_some_and(|(_, at)| now.duration_since(at) >= Duration::from_millis(300));
        (question || (!self.asked && hovered)).then_some(id)
    }
}

/// Shared only with this prediction's listing and texture workers.
#[derive(Default)]
pub(super) struct Listing {
    actors: Mutex<Vec<u32>>,
    textures: AtomicUsize,
    ready: AtomicUsize,
    // A warm can already be queued when its listing has not been polled.
    warms: Mutex<Warms>,
}

#[derive(Default)]
struct Warms {
    decision: Option<bool>,
    tickets: Vec<ReadTicket>,
}

impl Listing {
    pub(super) fn actor(&self, base: u32) {
        if let Ok(mut ids) = self.actors.lock() {
            ids.push(base);
        }
    }

    pub(super) fn textures(&self, count: usize) {
        self.textures.fetch_add(count, Relaxed);
    }

    pub(super) fn warm(&self, ticket: ReadTicket) {
        let mut warms = self.warms.lock().expect("travel texture tickets");
        match warms.decision {
            None => warms.tickets.push(ticket),
            Some(true) => { ticket.raise(ReadPriority::NOW); }
            Some(false) => { ticket.cancel(); }
        }
    }

    fn decide(&self, approved: bool) {
        let tickets = {
            let mut warms = self.warms.lock().expect("travel texture tickets");
            warms.decision = Some(approved);
            std::mem::take(&mut warms.tickets)
        };
        for ticket in tickets {
            if approved {
                ticket.raise(ReadPriority::NOW);
            } else {
                ticket.cancel();
            }
        }
    }

    pub(super) fn decoded(&self, ready: bool) {
        self.ready.fetch_add(usize::from(ready), Relaxed);
    }

    pub(super) fn no_noise(&self) {
        self.textures.fetch_sub(1, Relaxed);
    }
}

type Grid = (i32, i32);

#[derive(Resource, Default)]
struct Preview {
    focus: Focus,
    reading: Option<Reading>,
}

struct Reading {
    marker: u32,
    centre: Grid,
    began: Instant,
    approved: Option<Instant>,
    cells: ReadAhead,
    report: Arc<Listing>,
    asked: HashMap<Grid, usize>,
    bases: HashSet<u32>,
    parts: Vec<String>,
}

impl Reading {
    fn matches(&self, t: nvf_play::Travel) -> bool {
        t.interior.is_none() && t.world == Some(self.cells.world) && self.centre == cell_of(t.feet[0], t.feet[1])
    }

    fn requested(&self) -> impl Iterator<Item = &ReadyKey> {
        self.cells.listed.iter().flat_map(move |(c, cell)| cell.models.iter().take(self.asked.get(c).copied().unwrap_or(0)))
    }

    fn approve(&mut self, models: &mut ModelCtx, parts: &mut ActorParts, now: Instant) {
        self.approved = Some(now);
        self.report.decide(true);
        for (_, ticket) in self.cells.listing.values() {
            ticket.raise(ReadPriority::NOW);
        }
        models.cache.finish_prediction(true);
        parts.finish_prediction(true);
    }

    fn log(&self, ready: usize, approved: Instant) {
        let listed = self.cells.listed.len();
        info!(
            "travel ahead: {} ms, ready/asked: cells {}/{}, models {}/{}, textures {}/{}",
            approved.duration_since(self.began).as_millis(), listed, listed + self.cells.listing.len(),
            ready, self.asked.values().sum::<usize>(), self.report.ready.load(Relaxed), self.report.textures.load(Relaxed)
        );
    }

    fn discard(self) {
        self.report.decide(false);
        for (_, ticket) in self.cells.listing.values() {
            ticket.cancel();
        }
        // Release the terrain and any finished task outputs off the menu thread.
        nvf_assets::read_pool::read_pool().spawn(async move { drop(self) }).detach();
    }

    // [design] Leave templates, leveled lists and outfits to the real spawn.
    // Even a throwaway appearance resolution can roll random choices.
    fn actor_parts(&mut self, world: &crate::actors::ActorWorld, ctx: &mut ActorCtx) {
        use fnv_actor::resolve::{creature_part_path, is_editor_marker, mesh_path};
        if self.parts.is_empty() {
            let Some(base) = self.report.actors.try_lock().ok().and_then(|mut ids| ids.pop()) else { return };
            if !self.bases.insert(base) {
                return;
            }
            let id = fnv_sim::FormId(base);
            let forms = &world.actors;
            if let Some(creature) = forms.creatures.get(&id) {
                let Some(sk) = creature.skeleton.as_deref().filter(|s| !is_editor_marker(s)).map(mesh_path) else { return };
                self.parts.extend(creature.models.iter().filter(|m| !m.trim().is_empty()).take(32).map(|m| creature_part_path(&sk, m)));
            } else if let Some(npc) = forms.npcs.get(&id) {
                let Some(race) = npc.race.and_then(|r| forms.races.get(&r)) else { return };
                let sex = usize::from(npc.female);
                self.parts.extend(race.head[sex].iter().chain(&race.body[sex]).take(32)
                    .filter_map(|p| p.model.as_deref()).filter(|m| !is_editor_marker(m)).map(mesh_path));
            }
        }
        if let Some(path) = self.parts.pop() {
            ctx.predict_part(&path);
        }
    }

    fn step(&mut self, world: &WorldData, stream: &Streamer, tile: f32, actors: Option<&crate::actors::ActorWorld>, ctx: &mut ActorCtx) {
        let deadline = Instant::now() + Duration::from_micros(400);
        let ring = stream.radius.clamp(0, 2);
        let area = AheadArea { centre: self.centre, inner: 0, ring, near: 0, give_up: false, start: true, deadline: Some(deadline) };
        read_ahead_cells_with(world, &mut self.cells, area, |_| false, &stream.hide, Some(&stream.model_overrides),
            loaded_models, tile, ctx.models, Some(&self.report));
        if let Some(actors) = actors.filter(|_| Instant::now() < deadline && ctx.cache.prediction_room()) {
            self.actor_parts(actors, ctx);
        }
        // Keep the queue short too: cancellation must fit in a menu frame.
        let mut left = 32usize.saturating_sub(ctx.models.cache.in_flight()).min(16);
        for c in read_ahead_order(self.centre, 0, ring) {
            let Some(cell) = self.cells.listed.get(&c) else { continue };
            let next = self.asked.entry(c).or_default();
            while let Some(k) = cell.models.get(*next) {
                if left == 0 || Instant::now() >= deadline {
                    return;
                }
                ctx.models.models_ready_keyed_at([k], ReadPriority::PREDICTION);
                *next += 1;
                left -= 1;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn follow_map(
    mut preview: ResMut<Preview>,
    pip: Res<PipBoy>,
    data: Option<Res<DataState>>,
    pending: Res<Pending>,
    sim: Res<nvf_play::sim::SimState>,
    script: Option<Res<nvf_play::script::ScriptState>>,
    mates: Option<Res<nvf_play::coop_mates::SocialMates>>,
    budget: Option<Res<crate::memory_budget::MemoryBudget>>,
    world: Res<WorldData>,
    stream: Res<Streamer>,
    terrain: Res<crate::terrain::TerrainSettings>,
    actors: Option<Res<crate::actors::ActorWorld>>,
    mut parts: ResMut<ActorParts>,
    mut models: ModelCtx,
) {
    let interest = data.as_deref().and_then(|d| d.travel_interest(&pip));
    if interest.is_none() && preview.focus.since.is_none() && preview.reading.is_none() {
        return;
    }
    let now = Instant::now();
    let room = budget.as_deref().is_some_and(|b| !b.pressed && b.base.max >= nvf_assets::release::KEEP_UNUSED_MAX);
    let approved = pending.approved();
    let selected = preview.focus.select(interest, room && approved.is_none(), now);
    if let Some(r) = preview.reading.as_mut() {
        if let Some(at) = r.approved {
            // The screen sends Travel later. A restart or a superseded
            // request must not hold terrain indefinitely.
            if now.duration_since(at) < Duration::from_secs(10) && (interest.is_none() || approved.is_some()) {
                return;
            }
        } else if room && approved.is_some_and(|(id, t)| id == r.marker && r.matches(t)) {
            r.approve(&mut models, &mut parts, now);
            return;
        }
    }
    if preview.reading.as_ref().is_some_and(|r| {
        r.approved.is_some() || selected != Some(r.marker) || world.world != r.cells.world
    }) {
        models.cache.finish_prediction(false);
        parts.finish_prediction(false);
        preview.reading.take().unwrap().discard();
    }
    let Some(marker) = selected else { return };
    if preview.reading.is_none() {
        let Some((space, pos)) = data.as_deref().and_then(|d| d.travel_hint(marker, &sim, script.as_deref(), mates.as_deref())) else { return };
        if space != world.world {
            return;
        }
        let centre = cell_of(pos[0], pos[1]);
        // Leave space for the ring and the LAND neighbours at its edge.
        if centre.0.unsigned_abs().max(centre.1.unsigned_abs()) > i32::MAX as u32 - 4 {
            return;
        }
        preview.reading = Some(Reading {
            marker, centre, began: now, approved: None, cells: ReadAhead { world: space, ..default() },
            report: default(), asked: default(), bases: default(), parts: default(),
        });
    }
    if let Some(r) = preview.reading.as_mut() {
        r.step(&world, &stream, terrain.tile, actors.as_deref(), &mut ActorCtx { cache: &mut parts, models: &mut models });
    }
}

fn arrive(
    mut trips: MessageReader<nvf_play::Travel>,
    mut preview: ResMut<Preview>,
    mut stream: ResMut<Streamer>,
    mut models: ModelCtx,
    mut parts: ResMut<ActorParts>,
    mut held: Local<Vec<Arc<PreparedModel>>>,
) {
    // A trim runs in Last. Hold the destination's prepared models through
    // that one sweep. From the next frame the usual cache limits apply.
    held.clear();
    let Some(t) = trips.read().last() else { return };
    let Some(mut r) = preview.reading.take() else { return };
    // An unrelated script or door can move the player while the map is up.
    let Some(at) = r.approved else {
        models.cache.finish_prediction(false);
        parts.finish_prediction(false);
        r.discard();
        return;
    };
    if r.matches(*t) {
        held.extend(r.requested().filter_map(|k| models.cache.prepared_for(k).cloned()));
        r.log(held.len(), at);
        let radius = stream.radius;
        let ahead = &mut stream.ahead;
        ahead.switch_world(r.cells.world);
        // The walking ring wins an overlap. Never replace an active task.
        for (c, listing) in r.cells.listing.drain() {
            if !ahead.listed.contains_key(&c) {
                ahead.listing.entry(c).or_insert(listing);
            }
        }
        // A quick Yes can leave some of a listing's models unasked.
        // Submit the rest in the same order as newly completed listings.
        for c in read_ahead_order(r.centre, 0, radius.clamp(0, 2)) {
            if ahead.listing.contains_key(&c) || ahead.listed.contains_key(&c) {
                continue;
            }
            if let Some(mut cell) = r.cells.listed.remove(&c) {
                cell.ready = models.models_ready_keyed_at(&cell.models, cell_priority(c, r.centre, radius));
                ahead.listed.insert(c, cell);
            }
        }
    } else {
        r.discard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_begins_at_once_and_no_stops_even_a_long_hover() {
        let mut f = Focus::default();
        let now = Instant::now();
        assert_eq!(f.select(Some((5, true)), true, now), Some(5));
        assert_eq!(f.select(Some((5, false)), true, now + Duration::from_secs(1)), None);
        assert_eq!(f.select(Some((5, true)), true, now + Duration::from_secs(2)), Some(5));
        assert_eq!(f.select(None, true, now + Duration::from_secs(3)), None);
    }

    #[test]
    fn another_marker_cancels_the_first_and_starts_its_own_wait() {
        let mut f = Focus::default();
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        assert_eq!(f.select(Some((5, false)), true, now), None);
        assert_eq!(f.select(Some((5, false)), true, at(300)), Some(5));
        assert_eq!(f.select(Some((8, false)), true, at(301)), None);
        assert_eq!(f.select(Some((8, false)), true, at(600)), None);
        assert_eq!(f.select(Some((8, false)), true, at(601)), Some(8));
        assert_eq!(f.select(Some((9, true)), true, at(602)), Some(9));
    }

    #[test]
    fn a_texture_queued_either_side_of_the_answer_follows_it() {
        use nvf_assets::read_pool::{read_pool, spawn_at};
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let blockers: Vec<_> = (0..read_pool().thread_num()).map(|_| {
            let gate = gate.clone();
            spawn_at(ReadPriority::NOW, async move {
                let _ = gate.lock().unwrap().recv();
            }).0
        }).collect();
        for yes in [false, true] {
            let report = Listing::default();
            let first = spawn_at(ReadPriority::PREDICTION, async {});
            report.warm(first.1);
            assert_eq!(first.1.priority(), Some(ReadPriority::PREDICTION));
            report.decide(yes);
            let late = spawn_at(ReadPriority::PREDICTION, async {});
            report.warm(late.1);
            for ticket in [first.1, late.1] {
                assert_eq!(ticket.priority(), yes.then_some(ReadPriority::NOW));
                assert_eq!(ticket.waiting(), yes);
            }
        }
        drop(go);
        for task in blockers {
            bevy::tasks::block_on(task);
        }
    }

    #[test]
    fn switched_off_or_android_installs_nothing() {
        assert!(enabled_on(false, None));
        assert!(!enabled_on(false, Some(" 0 ")));
        assert!(!enabled_on(true, Some("1")));
    }

    #[test]
    fn without_room_even_a_question_has_no_destination() {
        let mut f = Focus::default();
        let now = Instant::now();
        assert_eq!(f.select(Some((5, true)), false, now), None);
        assert_eq!(f.select(Some((5, true)), true, now), Some(5));
        assert_eq!(f.select(Some((5, true)), false, now), None);
        assert!(f.since.is_none());
    }
}
