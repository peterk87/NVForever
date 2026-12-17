//! Turrets blow up on death (docs/spec-notes/turret-death.md, #8149): an Immobile Robot
//! creature that carries a weapon asks the engine to blow it up when it dies
//! (`CombatRequest::BlowUp`) and is removed once it has (`Game::remove_blown_up`); an
//! unarmed Immobile robot (Mr. House's chamber, Festus), a robot that moves (Mr. Gutsy)
//! and an armed Immobile creature that is no robot (the spore plant) die as bodies.

use crate::common;

use common::*;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_game::combat::CombatRequest;
use fnv_game::game::{Game, GameConfig};
use fnv_game::GameData;
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use serde_json::Value as Json;

const CELL: u32 = 0x200;
const GUN: u32 = 0x600;
const TURRET: u32 = 0x801;
const CHAMBER: u32 = 0x802;
const GUTSY: u32 = 0x803;
const SPORE: u32 = 0x804;

const TURRET_REF: FormId = FormId(0x301);
const CHAMBER_REF: FormId = FormId(0x302);
const GUTSY_REF: FormId = FormId(0x303);
const SPORE_REF: FormId = FormId(0x304);

/// ACBS "Immobile" (bit 23) [documented: schema `gameplay.json`].
const IMMOBILE: u32 = 1 << 23;
/// CREA DATA types Abomination (3) and Robot (6) [documented: xEdit wbCreatureTypeEnum].
const ABOMINATION: u8 = 3;
const ROBOT: u8 = 6;

fn acbs(flags: u32) -> fnv_esm::raw::Subrecord {
    let mut d = Vec::with_capacity(24);
    d.extend(flags.to_le_bytes());
    d.extend(50u16.to_le_bytes()); // fatigue
    d.extend(0u16.to_le_bytes()); // barter gold
    d.extend(5u16.to_le_bytes()); // level
    d.extend(1u16.to_le_bytes()); // calc min
    d.extend(20u16.to_le_bytes()); // calc max
    d.extend(100u16.to_le_bytes()); // speed multiplier
    d.extend(0f32.to_le_bytes()); // karma
    d.extend(0i16.to_le_bytes()); // disposition base
    d.extend(0u16.to_le_bytes()); // template flags
    sub(b"ACBS", d)
}

fn crea(fid: u32, edid: &str, kind: u8, flags: u32, armed: bool) -> Vec<u8> {
    let mut data = vec![kind, 50, 0, 0];
    data.extend(10i16.to_le_bytes()); // health
    data.extend([0, 0]);
    data.extend(5i16.to_le_bytes()); // damage
    data.extend([5u8; 7]); // attributes
    let mut subs = vec![sub(b"EDID", z(edid)), sub(b"FULL", z(edid)), acbs(flags), sub(b"DATA", data)];
    if armed {
        subs.push(sub(b"CNTO", [GUN.to_le_bytes(), 1i32.to_le_bytes()].concat()));
    }
    record(b"CREA", 0, fid, &subs)
}

fn placed(fid: FormId, base: u32, x: f32) -> Vec<u8> {
    let data = [x, 0.0, 0.0, 0.0, 0.0, 1.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    record(b"ACRE", 0, fid.0, &[sub(b"NAME", base.to_le_bytes().to_vec()), sub(b"DATA", data)])
}

fn plugin_bytes() -> Vec<u8> {
    let weap = record(b"WEAP", 0, GUN, &[sub(b"EDID", z("TestTurretGun")), sub(b"DATA", vec![0; 15])]);
    let creas = [
        crea(TURRET, "TestTurret", ROBOT, IMMOBILE, true),
        crea(CHAMBER, "TestChamber", ROBOT, IMMOBILE, false),
        crea(GUTSY, "TestGutsy", ROBOT, 0, true),
        crea(SPORE, "TestSporePlant", ABOMINATION, IMMOBILE, true),
    ]
    .concat();
    let refs = [placed(TURRET_REF, TURRET, 100.0), placed(CHAMBER_REF, CHAMBER, 200.0), placed(GUTSY_REF, GUTSY, 300.0), placed(SPORE_REF, SPORE, 400.0)].concat();
    let cell = record(b"CELL", 0, CELL, &[sub(b"EDID", z("TestTurretCell"))]);
    let cells = [cell, group(CELL.to_le_bytes(), 6, &group(CELL.to_le_bytes(), 9, &refs))].concat();
    [tes4(), top(b"WEAP", &weap), top(b"CREA", &creas), top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &cells)))].concat()
}

struct Fixture {
    data: GameData,
    forms: FormStore,
    refs: RefTable,
}

fn fixture() -> Fixture {
    let plugins = vec![Plugin::parse(&plugin_bytes(), "TurretDeath.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let schema = Schema::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../schemas/fnv")).unwrap();
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/script/functions.json");
    let j: Json = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, FunctionTable::load(&p).unwrap(), &j, &refs);
    Fixture { data, forms, refs }
}

fn game(f: &Fixture) -> Game<'_> {
    let world = World::new(&f.forms, &f.refs, SimConfig::default());
    let mut g = Game::new(&f.data, world, GameConfig::default());
    g.new_game();
    g.player_entered(Some(FormId(CELL)));
    g
}

fn blow_ups(g: &Game) -> Vec<FormId> {
    g.combat_requests.iter().filter_map(|r| match r {
        CombatRequest::BlowUp { actor, .. } => Some(*actor),
        _ => None,
    }).collect()
}

#[test]
fn only_an_immobile_armed_robot_blows_up_on_death() {
    let f = fixture();
    let g = game(&f);
    assert!(g.blows_up_on_death(TURRET_REF), "the turret");
    assert!(!g.blows_up_on_death(CHAMBER_REF), "an unarmed Immobile robot (House's chamber, Festus)");
    assert!(!g.blows_up_on_death(GUTSY_REF), "a robot that moves");
    assert!(!g.blows_up_on_death(SPORE_REF), "an armed Immobile creature that is no robot");
    assert!(!g.blows_up_on_death(FormId::PLAYER_REF));
}

#[test]
fn a_killed_turret_asks_to_blow_up_and_is_removed_once_it_has() {
    let f = fixture();
    let mut g = game(&f);
    g.combat_requests.clear();
    for r in [CHAMBER_REF, GUTSY_REF, SPORE_REF] {
        assert!(g.kill(r, Some(FormId::PLAYER_REF)));
    }
    assert!(blow_ups(&g).is_empty(), "the others die as bodies: {:?}", g.combat_requests);

    assert!(!g.remove_blown_up(TURRET_REF), "a living turret is not removed");
    assert!(g.kill(TURRET_REF, Some(FormId::PLAYER_REF)));
    assert_eq!(blow_ups(&g), vec![TURRET_REF]);
    assert!(g.combat_requests.contains(&CombatRequest::BlowUp { actor: TURRET_REF, by: Some(FormId::PLAYER_REF) }));

    let died = g.extra.get(&TURRET_REF).and_then(|e| e.died_day);
    assert!(g.remove_blown_up(TURRET_REF));
    assert!(!g.world.is_enabled(TURRET_REF).unwrap(), "removed");
    assert!(g.is_dead(TURRET_REF), "still dead");
    assert_eq!(g.extra.get(&TURRET_REF).and_then(|e| e.died_day), died, "keeps its time of death");
    assert!(!g.remove_blown_up(TURRET_REF), "already gone");
}
