//! A day of a small world run twice side by side, once with everyone looked at in every
//! frame and once with `residents/far.rs`'s rounds (`NVF_FAR_RESIDENTS`): levels, places,
//! orders and random draws have to be the same in every frame. Six interiors in a row
//! joined by doors, eight residents in each with packages by the hour that take them through
//! those doors, a player who goes from one to the next, and scripts that move, disable,
//! enable, kill, order and set talking or fighting whom they please, wherever it is. The
//! plugin and the navmeshes are made here (no game data).

use super::*;
use crate::outfits::tests::empty_world_data;
use fnv_esm::raw::{write_subrecords, Subrecord};
use fnv_nav::record::{tri_flags, DoorLink, NavMeshRecord, Triangle};

const ROOMS: u32 = 6;
const EACH: u32 = 8;
const CELL: u32 = 0x900;
const MARK: u32 = 0x910;
const DOOR_ON: u32 = 0x920;
const DOOR_BACK: u32 = 0x930;
const STAT: u32 = 0x940;
const NPC: u32 = 0x950;
const REF: u32 = 0xA00;
const PACK: u32 = 0xB00;
const QUEST: u32 = 0x8F0;
const G_HOUR: u32 = 0x804;
const DT: f32 = 0.25;
/// Game hours a second: a day in 1,440 seconds.
const RATE: f64 = 1.0 / 60.0;

fn sub(sig: &[u8; 4], data: Vec<u8>) -> Subrecord {
    Subrecord { sig: *sig, data, extended: false }
}

fn z(s: &str) -> Vec<u8> {
    [s.as_bytes(), &[0]].concat()
}

fn record(sig: &[u8; 4], id: u32, subs: &[Subrecord]) -> Vec<u8> {
    let payload = write_subrecords(subs);
    [&sig[..], &(payload.len() as u32).to_le_bytes(), &[0; 4], &id.to_le_bytes(), &[0; 4], &15u16.to_le_bytes(), &[0; 2], &payload].concat()
}

fn group(label: [u8; 4], kind: i32, body: &[u8]) -> Vec<u8> {
    [&b"GRUP"[..], &((24 + body.len()) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], body].concat()
}

/// A package of type `ty` at a location (kind, value, radius), from `hour` for `hours`.
fn pack(id: u32, ty: u8, at: (i32, u32, i32), target: Option<u32>, hours: (u8, u32)) -> Vec<u8> {
    let mut subs = vec![
        sub(b"EDID", z(&format!("Pack{id:X}"))),
        sub(b"PKDT", [&0u32.to_le_bytes()[..], &[ty, 0, 0, 0], &[0; 4]].concat()),
        sub(b"PLDT", [at.0.to_le_bytes(), at.1.to_le_bytes(), at.2.to_le_bytes()].concat()),
        sub(b"PSDT", [&[0xFF, 0xFF, 0, hours.0][..], &hours.1.to_le_bytes()].concat()),
    ];
    if let Some(t) = target {
        subs.push(sub(b"PTDT", [0i32.to_le_bytes(), t.to_le_bytes(), 128i32.to_le_bytes()].concat()));
    }
    record(b"PACK", id, &subs)
}

fn placed(sig: &[u8; 4], id: u32, base: u32, pos: [f32; 3]) -> Vec<u8> {
    let data = [pos[0].to_le_bytes(), pos[1].to_le_bytes(), pos[2].to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat();
    record(sig, id, &[sub(b"EDID", z(&format!("Ref{id:X}"))), sub(b"NAME", base.to_le_bytes().to_vec()), sub(b"DATA", data)])
}

/// The packages of the `n`th resident of `room`, chosen among by the hour.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn packages(room: u32, n: u32) -> Vec<(u8, (i32, u32, i32), Option<u32>, (u8, u32))> {
    let mark = |k: u32| (0, MARK + (room + k) % ROOMS, 0);
    let here = |radius| (3, 0, radius);
    const ALWAYS: (u8, u32) = (0xFF, 0);
    match n {
        // On the road: the next rooms by the hour, and home.
        0 => vec![(6, mark(0), None, (0, 6)), (6, mark(1), None, (6, 6)), (6, mark(2), None, (12, 6)), (6, mark(0), None, (18, 6))],
        1 => vec![(6, mark(ROOMS - 1), None, (3, 7)), (6, mark(0), None, (10, 17))],
        2 => vec![(12, here(400), None, ALWAYS)],
        3 => vec![(5, here(300), None, ALWAYS)],
        4 => vec![(14, here(256), None, ALWAYS)],
        // Goes after the first.
        5 => vec![(1, here(0), Some(REF + room * EACH), ALWAYS)],
        6 => vec![(12, here(300), None, (8, 12)), (6, mark(1), None, (20, 12))],
        // Stands where the fourth does.
        _ => vec![(6, here(0), None, ALWAYS)],
    }
}

fn plugin() -> Vec<u8> {
    let hedr = [1.34f32.to_le_bytes(), 0i32.to_le_bytes(), 0xC00u32.to_le_bytes()].concat();
    let payload = write_subrecords(&[sub(b"HEDR", hedr)]);
    let tes4 = [&b"TES4"[..], &(payload.len() as u32).to_le_bytes(), &1u32.to_le_bytes(), &[0; 4], &[0; 4], &15u16.to_le_bytes(), &[0; 2], &payload].concat();
    let glob = |id, edid: &str, v: f32| record(b"GLOB", id, &[sub(b"EDID", z(edid)), sub(b"FNAM", vec![b'f']), sub(b"FLTV", v.to_le_bytes().to_vec())]);
    let globs = [glob(0x801, "GameYear", 2281.0), glob(0x802, "GameMonth", 9.0), glob(0x803, "GameDay", 19.0), glob(G_HOUR, "GameHour", 5.0), glob(0x805, "GameDaysPassed", 5.0), glob(0x806, "TimeScale", 60.0)].concat();
    let (mut packs, mut npcs, mut cells) = (Vec::new(), record(b"NPC_", 0x7, &[sub(b"EDID", z("Player"))]), Vec::new());
    let mut next = PACK;
    for room in 0..ROOMS {
        let mut refs = [
            placed(b"REFR", MARK + room, STAT, [450.0, 450.0, 0.0]),
            placed(b"REFR", DOOR_ON + room, STAT, [-2000.0, 0.0, 0.0]),
            placed(b"REFR", DOOR_BACK + room, STAT, [-2000.0, -2000.0, 0.0]),
        ]
        .concat();
        for n in 0..EACH {
            let mut subs = vec![sub(b"EDID", z(&format!("Npc{room}{n}")))];
            for (ty, at, target, hours) in packages(room, n) {
                packs.extend(pack(next, ty, at, target, hours));
                subs.push(sub(b"PKID", next.to_le_bytes().to_vec()));
                next += 1;
            }
            let id = room * EACH + n;
            npcs.extend(record(b"NPC_", NPC + id, &subs));
            let at = if n == 7 { 4 } else { n };
            refs.extend(placed(b"ACHR", REF + id, NPC + id, [150.0 + 90.0 * at as f32, 250.0 + 60.0 * (at % 3) as f32, 0.0]));
        }
        let cell = CELL + room;
        cells.extend(record(b"CELL", cell, &[sub(b"EDID", z(&format!("Room{room}"))), sub(b"DATA", vec![1])]));
        cells.extend(group(cell.to_le_bytes(), 6, &group(cell.to_le_bytes(), 9, &refs)));
    }
    let quest = record(b"QUST", QUEST, &[sub(b"EDID", z("Talk")), sub(b"DATA", [vec![1, 50, 0, 0], 0f32.to_le_bytes().to_vec()].concat())]);
    let script = || sub(b"SCHR", [&[0u8; 16][..], &0u16.to_le_bytes(), &1u16.to_le_bytes()].concat());
    let topic = |id: u32, edid: &str, kinds: &[u8]| {
        let dial = record(b"DIAL", id, &[sub(b"EDID", z(edid)), sub(b"FULL", z(edid)), sub(b"PNAM", 50f32.to_le_bytes().to_vec()), sub(b"DATA", vec![0, 0])]);
        let lines: Vec<u8> = kinds
            .iter()
            .enumerate()
            .flat_map(|(i, kind)| {
                let response = [0u32.to_le_bytes(), 50u32.to_le_bytes(), [0; 4], [1, 0, 0, 0], [0; 4], [0; 4]].concat();
                let said = [sub(b"DATA", vec![*kind, 0, 0, 0]), sub(b"QSTI", QUEST.to_le_bytes().to_vec()), sub(b"TRDT", response), sub(b"NAM1", z("A line of a few words.")), sub(b"NAM2", z("")), sub(b"NAM3", z("")), script(), sub(b"NEXT", vec![]), script()];
                record(b"INFO", id + 1 + i as u32, &said)
            })
            .collect();
        [dial, group(id.to_le_bytes(), 7, &lines)].concat()
    };
    let dial = [topic(0x8A0, "HELLO", &[0, 1]), topic(0x8A8, "IdleChatter", &[0]), topic(0x8B0, "ObserveCombat", &[0])].concat();
    let top = |sig: &[u8; 4], body: &[u8]| group(*sig, 0, body);
    [
        tes4,
        top(b"GLOB", &globs),
        top(b"STAT", &record(b"STAT", STAT, &[sub(b"EDID", z("Marker"))])),
        top(b"NPC_", &npcs),
        top(b"PACK", &packs),
        top(b"QUST", &quest),
        top(b"DIAL", &dial),
        top(b"CELL", &group([0; 4], 2, &group([0; 4], 3, &cells))),
    ]
    .concat()
}

/// Nine by nine squares of side 100 in each room; the far corner's door leads to the next
/// room, the near corner's back.
fn graph() -> NavGraph {
    const N: usize = 9;
    let vid = |i: usize, j: usize| (j * (N + 1) + i) as u16;
    let tri = |i: isize, j: isize, h: usize| if i < 0 || j < 0 || i >= N as isize || j >= N as isize { -1 } else { ((j as usize * N + i as usize) * 2 + h) as i16 };
    let rooms: Vec<(NavMeshRecord, u32)> = (0..ROOMS)
        .map(|room| {
            let mut m = NavMeshRecord { form_id: 0x700 + room, ..Default::default() };
            m.vertices = (0..=N).flat_map(|j| (0..=N).map(move |i| [i as f32 * 100.0, j as f32 * 100.0, 0.0])).collect();
            for (j, i) in (0..N).flat_map(|j| (0..N).map(move |i| (j, i))) {
                let (a, b, c, d) = (vid(i, j), vid(i + 1, j), vid(i + 1, j + 1), vid(i, j + 1));
                let (x, y) = (i as isize, j as isize);
                m.triangles.push(Triangle { v: [a, b, c], edges: [tri(x, y - 1, 1), tri(x + 1, y, 1), tri(x, y, 1)], flags: 0, cover: 0 });
                m.triangles.push(Triangle { v: [a, c, d], edges: [tri(x, y, 0), tri(x, y + 1, 0), tri(x - 1, y, 0)], flags: 0, cover: 0 });
            }
            let last = m.triangles.len() - 1;
            for (door, t) in [(DOOR_ON + room, last), (DOOR_BACK + room, 0)] {
                m.door_links.push(DoorLink { door, triangle: t as u16 });
                m.triangles[t].flags |= tri_flags::DOOR;
            }
            (m, CELL + room)
        })
        .collect();
    let input: Vec<_> = rooms.iter().map(|(m, cell)| (m, Some(*cell), Some(Space::Interior(*cell)))).collect();
    let mut g = NavGraph::assemble(&input);
    g.join_doors(&input, |door| {
        let on = (DOOR_ON..DOOR_ON + ROOMS).contains(&door);
        let room = if on { door - DOOR_ON } else { door - DOOR_BACK };
        let (to, other) = if on { ((room + 1) % ROOMS, DOOR_BACK) } else { ((room + ROOMS - 1) % ROOMS, DOOR_ON) };
        let at = if on { [60.0, 30.0, 0.0] } else { [840.0, 870.0, 0.0] };
        Some((other + to, at, 0.5, Space::Interior(CELL + to)))
    });
    g
}

/// One of the two runs.
struct Side {
    game: Game<'static>,
    core: Core,
    nav: NavState,
    streamer: Streamer,
    doors: nvf_play::doors::Doors,
    looked: usize,
}

fn side(data: &'static GameData, forms: &'static FormStore, refs: &'static RefTable, world: &WorldData, rounds: bool) -> Side {
    let mut game = Game::new(data, World::new(forms, refs, SimConfig::default()), GameConfig::default());
    game.set_actor_place(FormId::PLAYER_REF, Some(FormId(CELL)), [450.0, 300.0, 0.0], 0.0).unwrap();
    // The quest that holds the lines, as a new game starts it: without it nobody talks.
    game.start_quest(FormId(QUEST));
    let mut core = Residents::build(world, &[], Clock { hour: None, days_passed: None, rate: RATE }, 100.0, true).unwrap().core;
    core.ai.set_far_rounds(rounds);
    for id in 0..ROOMS * EACH {
        core.add(refs, FormId(REF + id), None);
    }
    assert_eq!(core.list.len(), (ROOMS * EACH) as usize);
    Side { game, core, nav: NavState::from_graph(std::sync::Arc::new(graph())), streamer: crate::sky::cartographer_live_tests::test_streamer(Some(CELL)), doors: Default::default(), looked: 0 }
}

impl Side {
    /// One frame as [`drive`] runs it, without a picture: the drawing's part is what it
    /// leaves in each resident.
    fn frame(&mut self, world: &WorldData, now: f32) {
        let Side { game, core, nav, streamer, doors, looked } = self;
        core.watch.new_frame();
        core.take_moved(game, true, &nav.graph, None);
        core.process_levels(game, world, streamer, None);
        core.check_left_out(game, world, streamer, None);
        core.process_arrivals(game, nav, world, streamer, None, StagedRender::default(), None);
        let picture = (&Time::<Virtual>::default(), Default::default(), Default::default());
        core.think(game, true, true, nav, world, streamer, doors, None, None, DT, now, 0, picture);
        core.place_scripted(None);
        core.door_uses.clear();
        let mut nth = 0;
        while let Some(i) = core.watch.get(nth) {
            nth += 1;
            let r = &mut core.list[i];
            if !r.joined || r.failed {
                continue;
            }
            let was = core.watch.visit(i);
            let w = &core.ai.agents[&r.actor].walker;
            let visible = r.present && drawn_in(world, streamer, None, w.space, w.feet).is_some();
            let moved = std::mem::take(&mut r.moved) | std::mem::take(&mut r.jumped);
            let restart = std::mem::take(&mut r.restart);
            if stale_seat(r.seat, r.wants, moved).is_some() {
                r.seat = Seat::None;
            }
            let now = retry::Now { wants: r.wants, eligible: false, seconds: DT, changed: moved };
            r.seat = next_seat(r.seat, r.spawned, false, &now, restart).0;
            r.spawned = visible;
            (r.last_feet, r.last_space) = (w.feet, Some(w.space));
            if r.rests(visible) && core.out_of_the_way(i) {
                core.watch.rests(i, was);
            }
        }
        *looked += nth;
        streamer.buffer.remember(world.world, streamer.interior, std::iter::empty());
    }

    /// The player goes into `room`.
    fn go(&mut self, room: u32) {
        let cell = FormId(CELL + room);
        self.streamer.interior = Some(cell.0);
        self.game.loaded_cells = [cell].into_iter().collect();
        self.game.set_actor_place(FormId::PLAYER_REF, Some(cell), [450.0, 300.0, 0.0], 0.0).unwrap();
    }

    /// What a script does to `who` (and `other`), by `kind`.
    fn script(&mut self, kind: u32, who: FormId, other: FormId, x: u32) {
        let g = &mut self.game;
        match kind {
            0..=3 => {
                let at = [(50 + x % 800) as f32, (50 + x / 800 % 800) as f32, 0.0];
                g.set_actor_place(who, Some(FormId(CELL + x / 7 % ROOMS)), at, 1.0).unwrap();
                g.teleported.insert(who);
            }
            4 | 5 => g.world.set_enabled(who, false).unwrap(),
            6..=8 => {
                for id in 0..ROOMS * EACH {
                    g.world.set_enabled(FormId(REF + id), true).unwrap();
                }
            }
            9 | 10 => {
                g.evaluate_package(who);
            }
            11..=13 => {
                let _ = g.start_actor_conversation(who, other, None);
            }
            14 => {
                g.start_combat(who, other);
            }
            15 => {
                g.kill(who, None);
            }
            16 => {
                let hour = g.world.global(FormId(G_HOUR)).unwrap();
                g.set_global_by_script(FormId(G_HOUR), (hour + 2.0) % 24.0).unwrap();
            }
            // Laid down somewhere else in its room by another system (`Residents::put_walker`).
            _ => {
                let a = self.core.ai.agents.get_mut(&who).unwrap();
                a.walker.feet = [(50 + x % 800) as f32, 100.0, 0.0];
                a.walker.tri = fnv_nav::graph::NONE;
                self.core.ai.stir(who);
            }
        }
    }

    /// Everything of the `i`th resident the two runs have to agree on.
    fn state(&self, i: usize) -> impl PartialEq + std::fmt::Debug {
        let r = &self.core.list[i];
        let a = &self.core.ai.agents[&r.actor];
        let w = &a.walker;
        let place = (w.space, w.feet.map(f32::to_bits), w.heading.to_bits(), w.travelled.to_bits());
        let game = self.game.world.peek(r.actor).map(|s| (s.cell, s.pos.map(f32::to_bits)));
        let order = (self.game.extra.get(&r.actor).and_then(|e| e.current_package), a.activity, a.using, a.chat, a.search.is_some());
        (r.actor, self.core.ai.level(r.actor), r.present, place, game, order)
    }
}

#[test]
fn a_day_with_far_residents_left_alone_is_the_day_with_everyone_looked_at() {
    let plugins = Box::leak(Box::new(vec![fnv_esm::Plugin::parse(&plugin(), "Rounds.esm".into()).unwrap()]));
    let lo = fnv_esm::LoadOrder::new(plugins).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = fnv_esm::Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut forms = FormStore::build(&lo, &schema);
    for (name, v) in [("faisocialchanceforconversationinterior", 60.0), ("faisocialtimerforconversationsmin", 8.0), ("faisocialtimerforconversationsmax", 20.0)] {
        forms.settings.insert(name.into(), fnv_sim::settings::Setting::Float(v));
    }
    let forms: &'static FormStore = Box::leak(Box::new(forms));
    let refs: &'static RefTable = Box::leak(Box::new(RefTable::build(&lo, &schema)));
    let data: &'static GameData = Box::leak(Box::new(GameData::build(&lo, &schema, fnv_script::FunctionTable::load(&path).unwrap(), &json, refs)));
    let world = empty_world_data();
    let mut every = side(data, forms, refs, &world, false);
    let mut far = side(data, forms, refs, &world, true);

    let mut seed = 20_261_223u32;
    let mut draw = |n: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % n
    };
    let frames = (24.0 / RATE / f64::from(DT)) as u32;
    let mut levels = std::collections::BTreeMap::<String, usize>::new();
    let (mut kills, mut fights) = (0, 0);
    for f in 0..frames {
        if f % 300 == 299 {
            let room = draw(ROOMS);
            every.go(room);
            far.go(room);
        }
        if f > 20 && draw(25) == 0 {
            let mut kind = draw(20);
            // A few die and fight, and the clock is set twice, late enough for a day's walks.
            kills += u32::from(kind == 15);
            fights += u32::from(kind == 14);
            if (kind == 15 && (f < frames / 2 || kills % 4 != 0)) || (kind == 14 && (f < frames / 2 || fights % 3 != 0)) || (kind == 16 && f % 5 != 0) {
                kind = 0;
            }
            let (who, x) = (draw(ROOMS * EACH), draw(1 << 20));
            let other = if who % EACH == 2 { who + 1 } else { who / EACH * EACH + 2 };
            for s in [&mut every, &mut far] {
                s.script(kind, FormId(REF + who), FormId(REF + other), x);
            }
        }
        let now = f as f32 * DT;
        every.frame(&world, now);
        far.frame(&world, now);
        for i in 0..far.core.list.len() {
            assert_eq!(far.state(i), every.state(i), "frame {f}, looked at: {}", far.core.watch.now().any(|j| i == j));
            *levels.entry(format!("{:?}", far.core.ai.level(far.core.list[i].actor))).or_default() += 1;
        }
        assert_eq!(far.core.ai.social_draws(), every.core.ai.social_draws(), "random draws by frame {f}");
        assert_eq!(far.core.watch.stats.late, 0, "left out in frame {f}: {}", far.core.watch.stats.last_late);
    }
    let count = |s: &Side| (s.core.counts, s.core.social, s.core.sandbox, s.core.arrivals, serde_json::to_string(&s.core.ai.process_stats).unwrap());
    assert_eq!(count(&far), count(&every));
    // The day held what it is to compare, and most were left alone in most of it.
    let all = every.looked;
    println!("{frames} frames; residents by level {levels:?}; counts {:?}; looked at {} of {all}; read to keep apart {:?}", count(&far), far.looked, far.core.ai.apart_reads());
    assert_eq!(levels.len(), 4, "{levels:?}");
    assert!(far.core.counts[0] > 100 && far.core.social[1] > 0 && far.core.sandbox[1] > 0, "{:?}", count(&far));
    assert_eq!(all, (frames * ROOMS * EACH) as usize);
    assert!(far.looked * 2 < all, "{} of {all}", far.looked);
    let (read, of) = far.core.ai.apart_reads();
    assert!(read * 2 < of, "{read} of {of}");
}
