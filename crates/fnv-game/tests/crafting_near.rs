//! Crafting from the containers near the player (`fnv_game::crafting_near`) on a synthetic
//! plugin: which containers count, that the player's own ingredients go first, and what a
//! mod's crafting page reads.

use crate::common;

use common::*;
use fnv_esm::{LoadOrder, Plugin, Schema, Subrecord};
use fnv_game::crafting_near::NEAR_MAP;
use fnv_game::game::{Game, GameConfig};
use fnv_game::GameData;
use fnv_script::vm::XVal;
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use serde_json::Value as Json;

const CELL: u32 = 0x200;
const GANG: u32 = 0x700;
const BOX: u32 = 0x800;
const SCRAP: FormId = FormId(0x810);
const PISTOL: FormId = FormId(0x811);
const NEAR: FormId = FormId(0x501);
const NEARER: FormId = FormId(0x502);
const FAR: FormId = FormId(0x503);
const OWNED: FormId = FormId(0x504);
const LOCKED: FormId = FormId(0x505);

fn refr(fid: FormId, x: f32, extra: Vec<Subrecord>) -> Vec<u8> {
    let data = [x, 0.0, 0.0, 0.0, 0.0, 0.0f32].iter().flat_map(|v| v.to_le_bytes()).collect();
    record(b"REFR", 0, fid.0, &[vec![sub(b"NAME", BOX.to_le_bytes().to_vec())], extra, vec![sub(b"DATA", data)]].concat())
}

fn plugin_bytes() -> Vec<u8> {
    let cell = record(b"CELL", 0, CELL, &[sub(b"EDID", z("Workshop")), sub(b"DATA", vec![1])]);
    let refs = [
        refr(NEAR, 600.0, vec![]),
        refr(NEARER, 100.0, vec![]),
        refr(FAR, 800.0, vec![]),
        refr(OWNED, 120.0, vec![sub(b"XOWN", GANG.to_le_bytes().to_vec())]),
        refr(LOCKED, 130.0, vec![]),
    ]
    .concat();
    let children = group(CELL.to_le_bytes(), 6, &group(CELL.to_le_bytes(), 9, &refs));
    let value_weight = [5i32.to_le_bytes(), 1f32.to_le_bytes()].concat();
    [
        tes4(),
        top(b"NPC_", &record(b"NPC_", 0, FormId::PLAYER_BASE.0, &[sub(b"EDID", z("Player"))])),
        top(b"FACT", &record(b"FACT", 0, GANG, &[sub(b"EDID", z("Gang")), sub(b"DATA", vec![0, 0, 0, 0])])),
        top(b"CONT", &record(b"CONT", 0, BOX, &[sub(b"EDID", z("Box")), sub(b"DATA", vec![0; 5])])),
        top(b"MISC", &record(b"MISC", 0, SCRAP.0, &[sub(b"EDID", z("Scrap")), sub(b"DATA", value_weight)])),
        top(b"WEAP", &record(b"WEAP", 0, PISTOL.0, &[sub(b"EDID", z("Pistol")), sub(b"DATA", vec![0; 15])])),
        top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &[cell, children].concat()))),
    ]
    .concat()
}

#[test]
fn recipes_use_the_free_containers_in_reach_after_the_player_s_own() {
    let plugins = vec![Plugin::parse(&plugin_bytes(), "Workshop.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let schema = Schema::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../schemas/fnv")).unwrap();
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/script/functions.json");
    let j: Json = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let table = FunctionTable::load(&p).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, table, &j, &refs);
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig { strict: true, ..GameConfig::default() });
    g.player_entered(Some(FormId(CELL)));
    let player = g.world.get(FormId::PLAYER_REF).unwrap();
    (player.cell, player.pos) = (Some(FormId(CELL)), [0.0; 3]);
    g.world.lock(LOCKED, Some(25)).unwrap();
    for r in [NEAR, NEARER, FAR, OWNED, LOCKED] {
        g.world.add_item(r, SCRAP, 10).unwrap();
        g.world.add_item(r, PISTOL, 1).unwrap();
    }
    g.world.add_item(FormId::PLAYER_REF, SCRAP, 3).unwrap();

    assert!(g.crafting_containers().is_empty(), "off by default");
    assert_eq!(g.crafting_count(&[], SCRAP), 3);

    // 10 m is 700 units: not the far one, nor the owned or the locked one.
    g.tweaks.craft_from_containers = 10.0;
    let near = g.crafting_containers();
    assert_eq!(near, [NEARER, NEAR]);
    assert_eq!(g.crafting_count(&near, SCRAP), 23);
    assert_eq!(g.crafting_count(&near, PISTOL), 0, "weapons stay in their containers");
    g.publish_crafting_near(&near, [SCRAP].into());
    assert_eq!(g.ext.jip_temp.refmaps.get(NEAR_MAP), Some(&vec![(SCRAP.0, XVal::Num(20.0))]));

    // The player's three, the nearer box's ten, two of the other's.
    g.crafting_take(&near, SCRAP, 15).unwrap();
    let left: Vec<i32> = [FormId::PLAYER_REF, NEARER, NEAR, FAR, OWNED, LOCKED].into_iter().map(|r| g.world.item_count(r, SCRAP).unwrap()).collect();
    assert_eq!(left, [0, 0, 8, 10, 10, 10]);

    g.tweaks.craft_from_containers = 0.0;
    let near = g.crafting_containers();
    g.publish_crafting_near(&near, [SCRAP].into());
    assert_eq!(g.ext.jip_temp.refmaps.get(NEAR_MAP), None);
}
