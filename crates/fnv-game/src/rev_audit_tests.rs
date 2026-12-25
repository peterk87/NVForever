use crate::common::{record, sub, tes4, top, z};
use crate::game::{Game, GameConfig};
use crate::perks;
use crate::GameData;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
const PERK: FormId = FormId(0x70F);
const GLOBAL: FormId = FormId(0x800);
const P: FormId = FormId::PLAYER_REF;

fn fixture(function: u16, value: u32) -> (GameData, FormStore, RefTable) {
    // A Get Max Carry Weight entry with a subject-tab condition >= 2.
    let mut condition = vec![0x60, 0, 0, 0];
    condition.extend(2f32.to_le_bytes());
    condition.extend(function.to_le_bytes());
    condition.extend([0, 0]);
    condition.extend(value.to_le_bytes());
    condition.extend([0; 12]);
    let perk = record(b"PERK", 0, PERK.0, &[
        sub(b"EDID", z("ConditionalHoarder")),
        sub(b"DATA", vec![0, 1, 1, 1, 0]),
        sub(b"PRKE", vec![2, 0, 0]),
        sub(b"DATA", vec![perks::GET_MAX_CARRY_WEIGHT, perks::ADD_VALUE, 1]),
        sub(b"PRKC", vec![0]),
        sub(b"CTDA", condition),
        sub(b"EPFT", vec![1]),
        sub(b"EPFD", 25.0f32.to_le_bytes().to_vec()),
        sub(b"PRKF", vec![]),
    ]);
    let npc = record(b"NPC_", 0, 7, &[sub(b"EDID", z("Player")), sub(b"DATA", [100i32.to_le_bytes().to_vec(), vec![5; 7]].concat())]);
    let settings = [
        record(b"GMST", 0, 0x8A2, &[sub(b"EDID", z("fAVDCarryWeightsBase")), sub(b"DATA", 150.0f32.to_le_bytes().to_vec())]),
        record(b"GMST", 0, 0x8A3, &[sub(b"EDID", z("fAVDCarryWeightMult")), sub(b"DATA", 10.0f32.to_le_bytes().to_vec())]),
    ].concat();
    let global = record(b"GLOB", 0, GLOBAL.0, &[sub(b"EDID", z("TestGlobal")), sub(b"FNAM", vec![b'f']), sub(b"FLTV", 0f32.to_le_bytes().to_vec())]);
    let bytes = [tes4(), top(b"GMST", &settings), top(b"GLOB", &global), top(b"PERK", &perk), top(b"NPC_", &npc)].concat();
    let plugins = vec![Plugin::parse(&bytes, "Test.esm".into()).unwrap()];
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

fn check_carry(code: u16, cached: bool) {
    let (data, forms, refs) = fixture(14, u32::from(code));
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.new_game();
    g.player.perks.insert(PERK, 1);
    g.extra.entry(P).or_default();
    g.script_cache_enabled = Some(cached);
    g.sync_loaded_actor_effects();
    let capacity = g.world.encumbrance(P).unwrap().capacity;
    // The first encumbrance read can initialize the inventory and its revision.
    g.sync_loaded_actor_effects();
    crate::functions::actor::shift_growing_or_base(&mut g, P, code, 3.0).unwrap();
    assert_eq!(crate::functions::actor::damage(&g, P, code), 3.0);
    g.sync_loaded_actor_effects();
    assert_eq!(g.world.encumbrance(P).unwrap().capacity, capacity + 25.0);
    crate::functions::actor::shift_growing_or_base(&mut g, P, code, -3.0).unwrap();
    g.sync_loaded_actor_effects();
    assert_eq!(g.world.encumbrance(P).unwrap().capacity, capacity);
}

#[test]
fn rads_carry() {
    check_carry(crate::aid::RAD_LEVEL, false);
    check_carry(crate::aid::RAD_LEVEL, true);
}

#[test]
fn dehydration_carry() {
    check_carry(crate::aid::DEHYDRATION, false);
    check_carry(crate::aid::DEHYDRATION, true);
}

#[test]
fn flag_noop_during_global_change_preserves_weight_evaluation() {
    let (data, forms, refs) = fixture(0x4A, GLOBAL.0);
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.new_game();
    g.player.perks.insert(PERK, 1);
    g.script_cache_enabled = Some(true);
    let set_flag = |g: &mut Game| {
        g.run_source("SetIgnoreFriendlyHits 1", crate::game::RunCtx { self_ref: Some(P), ..Default::default() }).unwrap();
    };
    set_flag(&mut g);
    g.sync_loaded_actor_effects();
    let capacity = g.world.encumbrance(P).unwrap().capacity;
    // The first encumbrance read can initialize the inventory and its revision.
    g.sync_loaded_actor_effects();
    g.world.set_global(GLOBAL, 3.0).unwrap();
    set_flag(&mut g);
    g.sync_loaded_actor_effects();
    assert_eq!(g.world.encumbrance(P).unwrap().capacity, capacity + 25.0);
}

#[test]
fn waiting_package_preserves_weight_evaluation() {
    let (data, forms, refs) = fixture(0x4A, GLOBAL.0);
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.new_game();
    g.player.perks.insert(PERK, 1);
    g.script_cache_enabled = Some(true);
    g.loaded_cells.insert(FormId(0x200));
    let a = g.create_at(FormId(7), Some(FormId(0x200)), [0.0; 3], [0.0; 3]).unwrap();
    g.time = 1.0;
    g.extra.entry(a).or_default().package_due = Some(5.0);
    g.world.get(a).unwrap().outfitted = true;
    g.sync_loaded_actor_effects();
    let capacity = g.world.encumbrance(P).unwrap().capacity;
    // The first encumbrance read can initialize the inventory and its revision.
    g.sync_loaded_actor_effects();
    g.world.set_global(GLOBAL, 3.0).unwrap();
    g.tick_packages();
    assert_eq!(g.extra[&a].package_due, Some(5.0));
    assert_eq!(g.package_scan_due, 5.0);
    g.sync_loaded_actor_effects();
    assert_eq!(g.world.encumbrance(P).unwrap().capacity, capacity + 25.0);
}

#[test]
fn strength_damage_tracks_the_carry_multiplier_without_held_perks() {
    let (data, forms, refs) = fixture(14, u32::from(crate::aid::RAD_LEVEL));
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.new_game();
    assert!(g.player.perks.is_empty());
    g.script_cache_enabled = Some(true);
    let run = |g: &mut Game, line| {
        g.run_source(line, crate::game::RunCtx { self_ref: Some(P), ..Default::default() }).unwrap();
    };
    run(&mut g, "DamageAV Strength 1");
    run(&mut g, "SetIgnoreFriendlyHits 1");
    g.sync_loaded_actor_effects();
    assert_eq!(g.world.encumbrance(P).unwrap().capacity, 190.0);
    g.sync_loaded_actor_effects();
    g.world.change_setting("fAVDCarryWeightMult", fnv_sim::settings::Setting::Float(20.0)).unwrap();
    run(&mut g, "SetIgnoreFriendlyHits 1");
    g.sync_loaded_actor_effects();
    assert_eq!(g.world.encumbrance(P).unwrap().capacity, 230.0);
}

#[test]
fn asking_for_an_ai_reset_keeps_perk_conditions_current() {
    let (data, forms, refs) = fixture(0x4A, GLOBAL.0);
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.new_game();
    g.player.perks.insert(PERK, 1);
    g.script_cache_enabled = Some(true);
    let a = g.create_at(FormId(7), Some(FormId(0x200)), [0.0; 3], [0.0; 3]).unwrap();
    g.extra.entry(a).or_default();
    g.sync_loaded_actor_effects();
    let capacity = g.world.encumbrance(P).unwrap().capacity;
    g.sync_loaded_actor_effects();
    let rev = g.extra.rev();
    // Up and down again: each step is seen, as while every ask marked the extras changed.
    for (value, more) in [(3.0, 25.0), (0.0, 0.0)] {
        g.world.set_global(GLOBAL, value).unwrap();
        assert!(!g.take_ai_reset(a));
        g.sync_loaded_actor_effects();
        assert_eq!(g.world.encumbrance(P).unwrap().capacity, capacity + more);
    }
    assert_eq!(g.extra.rev(), rev, "the extras themselves are not marked changed");
}
