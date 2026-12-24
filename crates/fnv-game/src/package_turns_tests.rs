//! Package scans that pass by whoever only waits, against scans that read everyone: the same
//! actors choose, in the same order, at the same times, with the same turns and next scans,
//! while package scripts and everything else change the actors under them.

use super::*;
use crate::common::{group, le16, record, st, sub, tes4, top, unit, z};
use crate::data::GameData;
use crate::game::GameConfig;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_script::FunctionTable;
use fnv_sim::{FormStore, RefTable, SimConfig, World};

const N: u32 = 48;
const CELLS: u32 = 4;
const CELL: u32 = 0x900;
const NPC: u32 = 0xA00;
const PACK: u32 = 0xB00;
const REF: u32 = 0xC00;
const ENABLE: u16 = 0x1021;
const DISABLE: u16 = 0x1022;
const EVALUATE: u16 = 0x105E;
const KILL: u16 = 0x108B;

fn actor(i: u32) -> FormId {
    FormId(REF + i % N)
}

/// Twelve actors in each of four cells, each with a package of its own; as it begins, three
/// in four of those disable, enable, kill or order another actor, before or after it in the
/// scan.
fn world() -> (GameData, FormStore, RefTable) {
    let (mut packs, mut npcs, mut cells) = (Vec::new(), record(b"NPC_", 0, FormId::PLAYER_BASE.0, &[sub(b"EDID", z("Player"))]), Vec::new());
    let mut refs = vec![Vec::new(); CELLS as usize];
    for i in 0..N {
        let mut subs = vec![sub(b"EDID", z(&format!("Pack{i}"))), sub(b"PKDT", vec![0; 12]), sub(b"PSDT", [&[0xFF, 0xFF, 0, 0xFF][..], &[0; 4]].concat())];
        // One kills: the day is long.
        let op = [Some(DISABLE), Some(ENABLE), Some(EVALUATE), None, Some(ENABLE), Some(DISABLE), Some(ENABLE), None][i as usize % 8].filter(|_| i != 21).or((i == 21).then_some(KILL));
        if let Some(op) = op {
            let other = actor(i * 7 + 3).0;
            subs.push(sub(b"POBA", vec![]));
            subs.extend(unit(0, &[le16(0x1C), le16(1), st(op, &le16(0))].concat(), &[], &[other]));
        }
        packs.extend(record(b"PACK", 0, PACK + i, &subs));
        npcs.extend(record(b"NPC_", 0, NPC + i, &[sub(b"EDID", z(&format!("Npc{i}"))), sub(b"ACBS", vec![0; 24]), sub(b"PKID", (PACK + i).to_le_bytes().to_vec())]));
        let place = [sub(b"NAME", (NPC + i).to_le_bytes().to_vec()), sub(b"DATA", vec![0; 24])];
        refs[(i * 5 % CELLS) as usize].extend(record(b"ACHR", 0, REF + i, &place));
    }
    for (i, refs) in refs.iter().enumerate() {
        let id = CELL + i as u32;
        cells.extend(record(b"CELL", 0, id, &[sub(b"EDID", z(&format!("Cell{i}"))), sub(b"DATA", vec![1])]));
        cells.extend(group(id.to_le_bytes(), 6, &group(id.to_le_bytes(), 8, refs)));
    }
    let bytes = [tes4(), top(b"PACK", &packs), top(b"NPC_", &npcs), top(b"CELL", &group([0; 4], 2, &group([0; 4], 3, &cells)))].concat();
    let plugins = vec![Plugin::parse(&bytes, "Turns.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, FunctionTable::load(&path).unwrap(), &catalog, &refs);
    (data, forms, refs)
}

struct Draw(u32);

impl Draw {
    fn to(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) % n
    }
}

/// Four minutes of frames under one seed: what each frame's scan did, as text, how many
/// actors were passed by unread, and how many a scan's scripts put out of the world or back.
fn trace(f: &(GameData, FormStore, RefTable), seed: u32, on: bool) -> (Vec<String>, u64, usize) {
    let cfg = GameConfig { package_interval: Some(10.0), seed: u64::from(seed), ..Default::default() };
    let mut g = Game::new(&f.0, World::new(&f.1, &f.2, SimConfig::default()), cfg);
    g.package_turns.on = Some(on);
    g.script_cache_enabled = Some(seed % 4 != 3);
    g.tweaks.npc_weapon_mods = seed % 2 == 1;
    g.loaded_cells.insert(FormId(CELL));
    let mut draw = Draw(seed);
    let (mut seen, mut out, mut scripts) = (0, Vec::new(), 0);
    g.time = 1.0;
    for frame in 0..1500 {
        // Everybody is met in the first minute.
        if frame < 400 && frame % 100 == 0 {
            g.loaded_cells = [FormId(CELL + frame / 100)].into_iter().collect();
            g.package_scan_due = 0.0;
        }
        let a = actor(draw.to(N));
        match draw.to(60) {
            0 | 1 => g.world.set_enabled(a, false).unwrap(),
            2..=5 => g.world.set_enabled(a, true).unwrap(),
            6 => g.extra.entry(a).or_default().dead = draw.to(2) == 0,
            7 => g.extra.entry(a).or_default().dead = false,
            8 => g.extra.entry(a).or_default().ai_off = draw.to(2) == 0,
            // It is given its package anew at its turn, whose begin script then runs.
            9..=20 => g.extra.entry(a).or_default().current_package = None,
            21..=30 => {
                if let Some(e) = g.extra.get_mut(&a) {
                    e.current_package = e.current_package.map(|_| FormId(PACK + draw.to(N)));
                }
            }
            31 => {
                g.extra.remove(&a);
            }
            32 => g.extra.values_mut().for_each(|e| e.package_reached = false),
            33 => {
                g.evaluate_package(a);
            }
            34 => g.world.get(a).unwrap().outfitted = false,
            35 => {
                g.loaded_cells = [FormId(CELL + draw.to(CELLS))].into_iter().collect();
                g.package_scan_due = 0.0;
            }
            36 => g.toggles.actors_ai_off = draw.to(4) == 0,
            37 => g.toggles.actors_ai_off = false,
            38 => {
                g.create_at(FormId(NPC + draw.to(N)), Some(FormId(CELL + draw.to(CELLS))), [0.0; 3], [0.0; 3]).unwrap();
            }
            39 => {
                if let Some(e) = g.extra.get_mut(&a) {
                    e.package_due = e.package_due.map(|d| d - 3.0);
                }
            }
            40 => {
                g.set_actor_place(a, Some(FormId(CELL + draw.to(CELLS))), [1.0; 3], 0.0).unwrap();
            }
            41 => {
                let _ = g.extra.iter().filter(|(_, e)| e.dead).count();
                g.extra.refresh_index();
            }
            _ => {}
        }
        let there = |g: &Game| (0..N).map(|i| g.present(actor(i))).collect::<Vec<_>>();
        let before = there(&g);
        g.tick_packages();
        scripts += before.iter().zip(there(&g)).filter(|(b, a)| *b != a).count();
        let events: Vec<String> = g.events[seen..].iter().map(|e| format!("{:?}", e.kind)).collect();
        seen = g.events.len();
        let turns: Vec<_> = g.extra.iter().map(|(r, e)| (r.0, e.package_due.map(f64::to_bits), e.current_package.map(|p| p.0), e.dead, e.npc_weapon_mods_rolled)).collect();
        let world: Vec<_> = (0..N).map(|i| (g.present(actor(i)), g.world.peek(actor(i)).is_some_and(|s| s.outfitted))).collect();
        out.push(format!("frame {frame}, next scan {:#x}: {events:?}\n{turns:?}\n{world:?} {:?}", g.package_scan_due.to_bits(), g.world.take_touched_refs()));
        g.time += [0.05, 0.1, 0.25, 0.3][draw.to(4) as usize];
    }
    (out, g.package_turns.passed, scripts)
}

#[test]
fn whoever_only_waits_is_passed_by_and_everything_else_is_the_same() {
    let f = world();
    let (mut passed, mut chosen, mut scripts) = (0, 0, 0);
    for seed in 0..24 {
        let ((new, by, by_script), (old, none, _)) = (trace(&f, seed, true), trace(&f, seed, false));
        assert_eq!(none, 0);
        for (n, o) in new.iter().zip(&old) {
            assert_eq!(n, o, "seed {seed}");
        }
        assert_eq!(new.len(), old.len());
        passed += by;
        chosen += new.iter().map(|l| l.matches("PackageChosen").count()).sum::<usize>();
        scripts += by_script;
    }
    println!("{passed} passed by, {chosen} choices, {scripts} actors put out of the world or back by a package's script");
    assert!(passed > 20_000 && chosen > 2_000 && scripts > 200, "{passed} passed by, {chosen} choices, {scripts} by scripts");
}

/// What a choice's script does to an actor further on in the same scan is seen in that scan.
#[test]
fn an_actor_written_since_the_index_is_read() {
    let f = world();
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&f.0, World::new(&f.1, &f.2, SimConfig::default()), cfg);
    let a = actor(9);
    g.extra.entry(a).or_default().current_package = Some(FormId(PACK + 9));
    g.extra.entry(a).or_default().package_due = Some(50.0);
    g.world.outfit(a).unwrap();
    g.world.get(a).unwrap().outfitted = true;
    assert_eq!(g.extra.turn(a), None, "no index yet");
    assert!(!g.package_turn_waits(a, 1.0, 11.0));
    g.extra.refresh_index();
    assert!(g.package_turn_waits(a, 1.0, 11.0));
    assert!(!g.package_turn_waits(a, 1.0, 50.5), "its turn comes before the next scan");
    assert!(!g.package_turn_waits(a, 50.0, 50.0), "its turn has come");
    g.extra.get_mut(&a).unwrap().package_due = Some(2.0);
    assert!(!g.package_turn_waits(a, 1.0, 11.0), "written since");
    g.extra.refresh_index();
    assert!(!g.package_turn_waits(a, 1.0, 11.0), "and now sooner");
    g.extra.get_mut(&a).unwrap().dead = true;
    g.extra.refresh_index();
    assert!(g.package_turn_waits(a, 3.0, 11.0), "the dead have no turn");
    g.extra.get_mut(&a).unwrap().dead = false;
    g.extra.refresh_index();
    g.world.get(a).unwrap().outfitted = false;
    assert!(!g.package_turn_waits(a, 1.0, 1.5), "not dressed: the scan sees to it");
}
