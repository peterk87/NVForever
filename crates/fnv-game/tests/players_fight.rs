//! Who is in the player's fight, as the level-up menu and the reputation box count it
//! (`Game::in_players_fight`, `experience::hunters`, #9444), on a synthetic plugin: one
//! enemy's death leaves the others in it, and an enemy called to the fight about the
//! player's companion is in it too.

use crate::common::*;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_game::awareness::{Cause, State, Timers};
use fnv_game::detection::{Band, Detection, SneakState};
use fnv_game::experience::hunters;
use fnv_game::game::{Game, GameConfig};
use fnv_game::GameData;
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use serde_json::Value as Json;
use std::collections::BTreeMap;

const RAIDERS: u32 = 0x910;
const PLAYER_FACTION: u32 = 0x911;
const RAIDER: u32 = 0x800;
const TOWNSMAN: u32 = 0x801;
const WRLD: u32 = 0x900;
const PCELL: u32 = 0x901;
const HOME: u32 = 0x902;
const FIRST: FormId = FormId(0x301);
const SECOND: FormId = FormId(0x302);
const THIRD: FormId = FormId(0x303);
/// Neutral to everyone.
const BYSTANDER: FormId = FormId(0x304);
const COMPANION: FormId = FormId(0x305);
const PLAYER: FormId = FormId::PLAYER_REF;

fn acbs() -> fnv_esm::raw::Subrecord {
    let mut d = 0u32.to_le_bytes().to_vec();
    d.extend([0u8; 16]);
    d.extend(0i16.to_le_bytes());
    d.extend(0u16.to_le_bytes());
    sub(b"ACBS", d)
}

/// An Aggressive NPC of `faction`, if any.
fn npc(fid: u32, edid: &str, faction: Option<u32>) -> Vec<u8> {
    let mut subs = vec![sub(b"EDID", z(edid)), acbs()];
    subs.extend(faction.map(|f| sub(b"SNAM", [f.to_le_bytes(), [0; 4]].concat())));
    subs.push(sub(b"AIDT", [vec![1, 4, 50, 50], vec![0; 16]].concat()));
    subs.push(sub(b"DATA", [100i32.to_le_bytes().to_vec(), vec![5; 7]].concat()));
    record(b"NPC_", 0, fid, &subs)
}

fn data(x: f32) -> fnv_esm::raw::Subrecord {
    sub(b"DATA", [x, 0.0, 0.0, 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect())
}

fn placed(fid: FormId, base: u32, x: f32) -> Vec<u8> {
    record(b"ACHR", 0, fid.0, &[sub(b"NAME", base.to_le_bytes().to_vec()), data(x)])
}

fn plugin_bytes() -> Vec<u8> {
    let enemy = [PLAYER_FACTION.to_le_bytes(), 0i32.to_le_bytes(), 1u32.to_le_bytes()].concat();
    let factions = [
        record(b"FACT", 0, RAIDERS, &[sub(b"EDID", z("Raiders")), sub(b"XNAM", enemy)]),
        record(b"FACT", 0, PLAYER_FACTION, &[sub(b"EDID", z("PlayerFaction"))]),
    ]
    .concat();
    let npcs = [npc(0x7, "Player", Some(PLAYER_FACTION)), npc(RAIDER, "Raider", Some(RAIDERS)), npc(TOWNSMAN, "Townsman", None)].concat();
    let player = record(b"ACHR", 0x400, PLAYER.0, &[sub(b"NAME", 0x7u32.to_le_bytes().to_vec()), data(100.0)]);
    let pcell = [record(b"CELL", 0, PCELL, &[sub(b"DATA", vec![0])]), group(PCELL.to_le_bytes(), 6, &group(PCELL.to_le_bytes(), 8, &player))].concat();
    let refs = [placed(FIRST, RAIDER, 300.0), placed(SECOND, RAIDER, 600.0), placed(THIRD, RAIDER, 900.0), placed(BYSTANDER, TOWNSMAN, 1200.0), placed(COMPANION, TOWNSMAN, 200.0)].concat();
    let home = record(b"CELL", 0, HOME, &[sub(b"DATA", vec![0]), sub(b"XCLC", vec![0; 8])]);
    let cells = [home, group(HOME.to_le_bytes(), 6, &group(HOME.to_le_bytes(), 9, &refs))].concat();
    let blocks = group(0i32.to_le_bytes(), 4, &group(0i32.to_le_bytes(), 5, &cells));
    let wrld = [record(b"WRLD", 0, WRLD, &[sub(b"EDID", z("TestWorld"))]), group(WRLD.to_le_bytes(), 1, &[pcell, blocks].concat())].concat();
    [tes4(), top(b"FACT", &factions), top(b"NPC_", &npcs), top(b"WRLD", &wrld)].concat()
}

struct Fixture {
    data: GameData,
    forms: FormStore,
    refs: RefTable,
}

fn fixture() -> Fixture {
    let plugins = vec![Plugin::parse(&plugin_bytes(), "PlayersFight.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let schema = Schema::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../schemas/fnv")).unwrap();
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/script/functions.json");
    let j: Json = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let table = FunctionTable::load(&p).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, table, &j, &refs);
    Fixture { data, forms, refs }
}

fn game(f: &Fixture) -> Game<'_> {
    let world = World::new(&f.forms, &f.refs, SimConfig::default());
    let mut g = Game::new(&f.data, world, GameConfig::default());
    g.new_game();
    g.player_entered(Some(FormId(HOME)));
    assert!(g.would_attack(FIRST, PLAYER) && !g.would_attack(BYSTANDER, PLAYER));
    g
}

fn seen(band: Band) -> Detection {
    let value = match band {
        Band::Detected => 50.0,
        Band::Noticed => -10.0,
        Band::Hidden => -100.0,
    };
    Detection { value, band, ..Detection::default() }
}

/// One engine round `dt` seconds on, as `nvforever` detection.rs runs it: the pairs
/// measured, the unmeasured ones lost, the states settled, the alarms raised.
fn round(g: &mut Game, dt: f64, pairs: &[(FormId, FormId, Band)]) {
    g.time += dt;
    g.detection.measures_player = true;
    for &(d, t, band) in pairs {
        g.detection.record(d, t, seen(band), g.time);
        g.observe_threat(d, t, &seen(band), [100.0, 0.0, 0.0]);
    }
    g.detection.forget_older_than(g.time - 1.0);
    let near: BTreeMap<FormId, [f32; 3]> =
        [(FIRST, 300.0), (SECOND, 600.0), (THIRD, 900.0), (BYSTANDER, 1200.0), (COMPANION, 200.0)].into_iter().filter(|(r, _)| !g.is_dead(*r)).map(|(r, x)| (r, [x, 0.0, 0.0])).collect();
    g.lose_unmeasured(&near.keys().copied().collect());
    g.settle_awareness();
    g.raise_alarms(&near);
    g.awareness.take_changes();
}

#[test]
fn a_dying_enemy_leaves_the_others_of_its_group_in_the_fight() {
    let f = fixture();
    let mut g = game(&f);
    assert_eq!(hunters(&g), 0, "hostile and near, but no fight yet");
    // The first finds the player and calls the others.
    round(&mut g, 0.25, &[(FIRST, PLAYER, Band::Detected)]);
    assert_eq!(g.awareness.state(FIRST), State::Combat);
    assert!(g.in_players_fight(SECOND) && g.in_players_fight(THIRD), "called: at once in the fight, before they settle");
    // The second finds the player too; the third only searches.
    round(&mut g, 0.25, &[(FIRST, PLAYER, Band::Detected), (SECOND, PLAYER, Band::Detected)]);
    assert_eq!((g.awareness.state(SECOND), g.awareness.state(THIRD)), (State::Combat, State::Alert));
    assert_eq!(hunters(&g), 3);
    g.kill(FIRST, Some(PLAYER));
    assert_eq!(hunters(&g), 2, "on the frame of the death");
    for _ in 0..12 {
        round(&mut g, 0.25, &[(SECOND, PLAYER, Band::Detected)]);
        assert!(g.in_players_fight(SECOND) && g.in_players_fight(THIRD) && !g.in_players_fight(FIRST));
    }
    // The last fighter dies: the one still searching holds the fight, until its alarm runs
    // out and it is back in Normal.
    g.kill(SECOND, Some(PLAYER));
    let alarmed = g.time;
    while g.awareness.state(THIRD) != State::Normal {
        assert_eq!(hunters(&g), 1);
        round(&mut g, 0.25, &[]);
        assert!(g.time - alarmed <= Timers::default().alarm, "the alarm runs out");
    }
    assert_eq!(hunters(&g), 0, "out of the fight, though hostile and near");
}

/// The player's companion was the first of their side to fight, so the alarm names it and
/// not the player: the called raider is in the player's fight all the same, and no
/// `[CAUTION]` for it.
#[test]
fn an_enemy_called_about_the_players_companion_is_in_the_fight() {
    let f = fixture();
    let mut g = game(&f);
    g.extra.entry(COMPANION).or_default().teammate = true;
    assert!(g.with_player(COMPANION));
    // The first raider finds the companion, not the player, and calls the others.
    round(&mut g, 0.25, &[(FIRST, COMPANION, Band::Detected)]);
    assert_eq!(g.fighting_target_of(FIRST), Some(COMPANION));
    let called: Vec<_> = g.awareness.get(SECOND).unwrap().alarms.iter().map(|a| (a.owner, a.cause)).collect();
    assert_eq!(called, vec![(COMPANION, Cause::Ally)]);
    // Not settled yet, as one kept out of Alert by its package.
    assert_eq!(g.awareness.state(SECOND), State::Normal);
    assert!(g.in_players_fight(SECOND));
    g.kill(FIRST, Some(PLAYER));
    round(&mut g, 0.25, &[]);
    assert_eq!(g.awareness.state(SECOND), State::Alert);
    assert!(!g.hunts_player(SECOND) && g.in_players_fight(SECOND));
    assert_ne!(g.player_sneak_state(), (SneakState::Caution, Some(SECOND)));
    // Beyond the alarms' reach it holds nothing.
    let at = g.world.get(SECOND).unwrap().pos;
    g.world.get(SECOND).unwrap().pos = [100.0 + fnv_game::combat_group::ALARM_RADIUS + 1.0, 0.0, 0.0];
    assert!(!g.in_players_fight(SECOND));
    g.world.get(SECOND).unwrap().pos = at;
    assert!(g.in_players_fight(SECOND));
}

/// One fighting the companion counts when it would attack the player too; the companion's
/// own foe that has nothing against the player does not, nor does a fight between others.
#[test]
fn a_fight_with_the_companion_counts_for_the_players_enemies_only() {
    let f = fixture();
    let mut g = game(&f);
    g.extra.entry(COMPANION).or_default().teammate = true;
    g.start_combat(FIRST, COMPANION);
    g.start_combat(BYSTANDER, COMPANION);
    g.settle_awareness();
    assert_eq!((g.awareness.state(FIRST), g.awareness.state(BYSTANDER)), (State::Combat, State::Combat));
    assert!(!g.hunts_player(FIRST) && g.in_players_fight(FIRST));
    assert!(!g.in_players_fight(BYSTANDER), "it would not attack the player");
    // The raider's foe is no companion any more: not the player's fight.
    g.extra.entry(COMPANION).or_default().teammate = false;
    assert!(!g.in_players_fight(FIRST));
}
