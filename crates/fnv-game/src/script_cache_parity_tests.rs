//! Parity tests comparing `NVF_SCRIPT_CACHE` ON vs OFF across:
//! - `run_frame_blocks` (quests start/stop/delay, GameMode & MenuMode ref scripts, carried item scripts)
//! - `SetScript` / `RemoveScript` (both between frames and mid-loop)
//! - `watch_doors` (`OnOpen` / `OnClose`)
//! - cell-indexed `moved` references & `created_actors`
//! - `file_carried_notes` dirty-gating on `Inventory::revision()`
//! - `sync_loaded_actor_effects` dirty-gating (equip/unequip, cell transitions, `SetObjectEffect`)
//! - `combat_blocks` & `end_timed_packages` dirty-gating

use crate::awareness::State as AwareState;
use crate::common::*;
use crate::game::{Game, GameConfig, InstKey};
use crate::GameData;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_script::vm::Value;
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use std::collections::BTreeSet;

const CELL_A: FormId = FormId(0x200);
const CELL_B: FormId = FormId(0x201);
const QUEST_A: FormId = FormId(0x300);
const QUEST_B: FormId = FormId(0x301);
const SCPT_QUEST_A: FormId = FormId(0x310);
const SCPT_QUEST_B: FormId = FormId(0x311);
const SCPT_REF_GM: FormId = FormId(0x320);
const SCPT_REF_ALT: FormId = FormId(0x321);
const SCPT_REF_SETTER: FormId = FormId(0x322);
const SCPT_DOOR: FormId = FormId(0x323);
const SCPT_ITEM: FormId = FormId(0x324);
const ACTI_BASE_A: FormId = FormId(0x400);
const ACTI_BASE_B: FormId = FormId(0x401);
const ACTI_BASE_SETTER: FormId = FormId(0x402);
const DOOR_BASE: FormId = FormId(0x403);
const MISC_ITEM: FormId = FormId(0x404);
const NOTE_ITEM: FormId = FormId(0x405);
const NPC_BASE: FormId = FormId(0x406);
const REF_SETTER: FormId = FormId(0x500);
const REF_A: FormId = FormId(0x501);
const REF_B: FormId = FormId(0x502);
const REF_DOOR: FormId = FormId(0x503);
const REF_NPC: FormId = FormId(0x504);
const MOD_DT: u32 = 0x851;
const ENCH_APPAREL: FormId = FormId(0x880);
const HAT_ENCH: FormId = FormId(0x890);

struct Fixture {
    data: GameData,
    forms: FormStore,
    refs: RefTable,
}

struct TestEnv;

impl fnv_script::compile::Env for TestEnv {
    fn form(&self, name: &str) -> Option<fnv_script::compile::FormInfo> {
        let (f, sig) = match name {
            "ScptRefAlt" => (SCPT_REF_ALT.0, *b"SCPT"),
            "ActiBaseA" => (ACTI_BASE_A.0, *b"ACTI"),
            "QuestB" => (QUEST_B.0, *b"QUST"),
            _ => return None,
        };
        Some(fnv_script::compile::FormInfo { form: f, sig })
    }
    fn info(&self, form: u32) -> Option<fnv_script::compile::FormInfo> {
        Some(fnv_script::compile::FormInfo { form, sig: *b"SCPT" })
    }
    fn editor_id(&self, _: u32) -> Option<String> {
        None
    }
    fn local_form(&self, form: u32) -> Option<u32> {
        Some(form)
    }
    fn script_vars(&self, _: u32) -> Option<Vec<fnv_script::unit::VarDecl>> {
        None
    }
}

fn scpt(table: &FunctionTable, id: FormId, edid: &str, src: &str) -> Vec<u8> {
    let compiled = fnv_script::compile::compile(src, table, &TestEnv, None);
    assert!(compiled.errors().next().is_none(), "{edid}: {:?}", compiled.diags);
    let refs: Vec<u32> = compiled
        .refs
        .iter()
        .map(|r| match r {
            fnv_script::unit::RefSlot::Form(f) => *f,
            other => panic!("unexpected ref slot: {other:?}"),
        })
        .collect();
    let vars: Vec<(u32, &str, u8)> = compiled
        .variables
        .iter()
        .map(|v| {
            let ty = match v.ty {
                fnv_script::unit::VarType::Int => 1,
                _ => 0,
            };
            (v.index, v.name.as_str(), ty)
        })
        .collect();
    let mut fields = vec![sub(b"EDID", z(edid))];
    fields.extend(unit(0, &compiled.bytes, &vars, &refs));
    fields.push(sub(b"SCTX", src.as_bytes().to_vec()));
    record(b"SCPT", 0, id.0, &fields)
}

fn mgef(fid: u32, edid: &str, av: i32) -> Vec<u8> {
    let data = [
        u32s(&[0]),
        0.0f32.to_le_bytes().to_vec(),
        u32s(&[0]),
        vec![0xFF; 8],
        vec![0; 4],
        vec![0; 4],
        1.0f32.to_le_bytes().to_vec(),
        vec![0; 24],
        vec![0; 8],
        u32s(&[0]),
        av.to_le_bytes().to_vec(),
    ]
    .concat();
    record(b"MGEF", 0, fid, &[sub(b"EDID", z(edid)), sub(b"DATA", data)])
}

fn build_fixture() -> Fixture {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let table = FunctionTable::load(&path).unwrap();

    let s_qa = scpt(&table, SCPT_QUEST_A, "ScptQuestA", "scn ScptQuestA\nint n\nBegin GameMode\nset n to n + 1\nEnd\nBegin MenuMode\nset n to n + 10\nEnd\n");
    let s_qb = scpt(&table, SCPT_QUEST_B, "ScptQuestB", "scn ScptQuestB\nint n\nBegin GameMode\nset n to n + 1\nEnd\n");
    let s_gm = scpt(&table, SCPT_REF_GM, "ScptRefGm", "scn ScptRefGm\nint n\nBegin GameMode\nset n to n + 1\nEnd\nBegin MenuMode\nset n to n + 100\nEnd\n");
    let s_alt = scpt(&table, SCPT_REF_ALT, "ScptRefAlt", "scn ScptRefAlt\nint n\nBegin GameMode\nset n to n + 7\nEnd\n");
    let s_setter = scpt(
        &table,
        SCPT_REF_SETTER,
        "ScptRefSetter",
        "scn ScptRefSetter\nint trigger\nBegin GameMode\nif trigger == 1\nSetScript ScptRefAlt ActiBaseA\nset trigger to 2\nendif\nEnd\n",
    );
    let s_door = scpt(&table, SCPT_DOOR, "ScptDoor", "scn ScptDoor\nint opens\nint closes\nBegin OnOpen\nset opens to opens + 1\nEnd\nBegin OnClose\nset closes to closes + 1\nEnd\n");
    let s_item = scpt(&table, SCPT_ITEM, "ScptItem", "scn ScptItem\nint n\nBegin GameMode\nset n to n + 1\nEnd\n");

    let mut qdata_a = vec![1u8, 0, 0, 0]; // Start Game Enabled
    qdata_a.extend(0.05f32.to_le_bytes()); // fast delay
    let qust_a = record(b"QUST", 0, QUEST_A.0, &[sub(b"EDID", z("QuestA")), sub(b"SCRI", SCPT_QUEST_A.0.to_le_bytes().to_vec()), sub(b"DATA", qdata_a)]);
    let mut qdata_b = vec![0u8, 0, 0, 0]; // initially stopped
    qdata_b.extend(0.05f32.to_le_bytes());
    let qust_b = record(b"QUST", 0, QUEST_B.0, &[sub(b"EDID", z("QuestB")), sub(b"SCRI", SCPT_QUEST_B.0.to_le_bytes().to_vec()), sub(b"DATA", qdata_b)]);

    let acti_a = record(b"ACTI", 0, ACTI_BASE_A.0, &[sub(b"EDID", z("ActiBaseA")), sub(b"SCRI", SCPT_REF_GM.0.to_le_bytes().to_vec())]);
    let acti_b = record(b"ACTI", 0, ACTI_BASE_B.0, &[sub(b"EDID", z("ActiBaseB")), sub(b"SCRI", SCPT_REF_GM.0.to_le_bytes().to_vec())]);
    let acti_setter = record(b"ACTI", 0, ACTI_BASE_SETTER.0, &[sub(b"EDID", z("ActiSetter")), sub(b"SCRI", SCPT_REF_SETTER.0.to_le_bytes().to_vec())]);
    let door_b = record(b"DOOR", 0, DOOR_BASE.0, &[sub(b"EDID", z("DoorBase")), sub(b"SCRI", SCPT_DOOR.0.to_le_bytes().to_vec())]);
    let misc_item = record(b"MISC", 0, MISC_ITEM.0, &[sub(b"EDID", z("ScriptedMisc")), sub(b"SCRI", SCPT_ITEM.0.to_le_bytes().to_vec()), sub(b"DATA", [1u32.to_le_bytes().to_vec(), 1.0f32.to_le_bytes().to_vec()].concat())]);
    let note_item = record(b"NOTE", 0, NOTE_ITEM.0, &[sub(b"EDID", z("TestNote")), sub(b"FULL", z("Test Note"))]);
    let npc = record(b"NPC_", 0, NPC_BASE.0, &[sub(b"EDID", z("TestNpc")), sub(b"ACBS", vec![0; 24])]);
    let mgef_dt = mgef(MOD_DT, "ModDT", 76);
    let ench = record(
        b"ENCH",
        0,
        ENCH_APPAREL.0,
        &[
            sub(b"EDID", z("EnchHat")),
            sub(b"ENIT", u32s(&[3, 0, 0, 0])),
            sub(b"EFID", MOD_DT.to_le_bytes().to_vec()),
            sub(b"EFIT", [u32s(&[10, 0, 0, 0]), 76i32.to_le_bytes().to_vec()].concat()),
        ],
    );
    let mut bmdt = Vec::with_capacity(8);
    bmdt.extend(1u32.to_le_bytes());
    bmdt.extend([0u8; 4]);
    let hat = record(
        b"ARMO",
        0,
        HAT_ENCH.0,
        &[
            sub(b"EDID", z("EnchHatItem")),
            sub(b"BMDT", bmdt),
            sub(b"EITM", ENCH_APPAREL.0.to_le_bytes().to_vec()),
            sub(b"DATA", [0u32.to_le_bytes().to_vec(), 10u32.to_le_bytes().to_vec(), 1.0f32.to_le_bytes().to_vec()].concat()),
        ],
    );

    let refr_rec = |id: FormId, base: FormId, pos: [f32; 3]| {
        let data: Vec<u8> = [pos[0], pos[1], pos[2], 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        record(b"REFR", 0, id.0, &[sub(b"NAME", base.0.to_le_bytes().to_vec()), sub(b"DATA", data)])
    };
    let achr_rec = |id: FormId, base: FormId| {
        let data: Vec<u8> = [0.0f32; 6].iter().flat_map(|v| v.to_le_bytes()).collect();
        record(b"ACHR", 0, id.0, &[sub(b"NAME", base.0.to_le_bytes().to_vec()), sub(b"DATA", data)])
    };
    let cell_a_refs = [
        refr_rec(REF_SETTER, ACTI_BASE_SETTER, [0.0, 0.0, 0.0]),
        refr_rec(REF_A, ACTI_BASE_A, [10.0, 0.0, 0.0]),
        refr_rec(REF_DOOR, DOOR_BASE, [20.0, 0.0, 0.0]),
        achr_rec(REF_NPC, NPC_BASE),
    ]
    .concat();
    let cell_a = [
        record(b"CELL", 0, CELL_A.0, &[sub(b"EDID", z("CellA")), sub(b"DATA", vec![1])]),
        group(CELL_A.0.to_le_bytes(), 6, &group(CELL_A.0.to_le_bytes(), 8, &cell_a_refs)),
    ]
    .concat();
    let cell_b = [
        record(b"CELL", 0, CELL_B.0, &[sub(b"EDID", z("CellB")), sub(b"DATA", vec![1])]),
        group(CELL_B.0.to_le_bytes(), 6, &group(CELL_B.0.to_le_bytes(), 8, &refr_rec(REF_B, ACTI_BASE_B, [0.0, 0.0, 0.0]))),
    ]
    .concat();

    let glob = |id: u32, edid: &str, val: f32| {
        record(b"GLOB", 0, id, &[sub(b"EDID", z(edid)), sub(b"FNAM", vec![b'f']), sub(b"FLTV", val.to_le_bytes().to_vec())])
    };
    let globs = [
        glob(0x110, "GameHour", 12.0),
        glob(0x111, "GameDaysPassed", 0.0),
        glob(0x112, "GameDay", 19.0),
        glob(0x113, "GameMonth", 10.0),
        glob(0x114, "GameYear", 2281.0),
    ]
    .concat();

    let bytes = [
        tes4(),
        top(b"GLOB", &globs),
        top(b"MGEF", &mgef_dt),
        top(b"ENCH", &ench),
        top(b"SCPT", &[s_qa, s_qb, s_gm, s_alt, s_setter, s_door, s_item].concat()),
        top(b"QUST", &[qust_a, qust_b].concat()),
        top(b"ACTI", &[acti_a, acti_b, acti_setter].concat()),
        top(b"DOOR", &door_b),
        top(b"MISC", &misc_item),
        top(b"NOTE", &note_item),
        top(b"ARMO", &hat),
        top(b"NPC_", &[record(b"NPC_", 0, FormId::PLAYER_BASE.0, &[sub(b"EDID", z("Player"))]), npc].concat()),
        top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &[cell_a, cell_b].concat()))),
    ]
    .concat();
    let plugins = vec![Plugin::parse(&bytes, "test.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, table, &catalog, &refs);
    Fixture { data, forms, refs }
}

type ScenarioResult = (Vec<(String, f64)>, BTreeSet<FormId>, Vec<(FormId, FormId)>, Vec<FormId>, Vec<FormId>);

fn run_scenario(f: &Fixture, cached: bool) -> ScenarioResult {
    let cfg = GameConfig { frame_seconds: 0.05, ..GameConfig::default() };
    let mut g = Game::new(&f.data, World::new(&f.forms, &f.refs, SimConfig::default()), cfg);
    g.script_cache_enabled = Some(cached);
    g.start_quest(QUEST_A);
    g.loaded_cells = BTreeSet::from([CELL_A]);

    // Steady frames in CELL_A.
    g.frames(3);

    // Start QUEST_B mid-session, stop QUEST_A.
    g.start_quest(QUEST_B);
    g.stop_quest(QUEST_A);
    g.frames(2);

    // Open and close REF_DOOR -> OnOpen, then OnClose.
    g.world.get(REF_DOOR).unwrap().open = true;
    g.tick();
    g.world.get(REF_DOOR).unwrap().open = false;
    g.tick();

    // Carry scripted item + note; note should be filed, item should tick GameMode.
    g.world.add_item(FormId::PLAYER_REF, MISC_ITEM, 1).unwrap();
    g.world.add_item(FormId::PLAYER_REF, NOTE_ITEM, 1).unwrap();
    g.frames(2);

    // Move REF_B from unloaded CELL_B into loaded CELL_A (exercises cell-indexed `moved`).
    g.world.get(REF_B).unwrap().cell = Some(CELL_A);
    g.moved.insert(REF_B);
    g.frames(2);

    // Move REF_B back to unloaded CELL_B; it must stop running.
    g.world.get(REF_B).unwrap().cell = Some(CELL_B);
    g.frames(2);

    // Mid-loop SetScript: REF_SETTER (0x500) runs BEFORE REF_A (0x501) and calls
    // `SetScript ScptRefAlt ActiBaseA`; REF_A must run ScptRefAlt (+7) on THAT SAME FRAME.
    g.store_raw(InstKey::Ref { reference: REF_SETTER }, Some(SCPT_REF_SETTER), 1, Value::Num(1.0));
    g.frames(2);

    // MenuMode frame.
    g.menu = Some(1002);
    g.tick();
    g.menu = None;

    // Equip enchanted hat on NPC and player -> sync_loaded_actor_effects must apply ENCH_APPAREL.
    g.world.add_item(FormId::PLAYER_REF, HAT_ENCH, 1).unwrap();
    g.world.equip(FormId::PLAYER_REF, HAT_ENCH).unwrap();
    g.world.add_item(REF_NPC, HAT_ENCH, 1).unwrap();
    g.world.equip(REF_NPC, HAT_ENCH).unwrap();
    g.tick();
    let active_after_equip: Vec<(FormId, FormId)> = g.effects.iter().map(|e| (e.target, e.source)).collect();

    // Unequip hat on NPC -> worn effect must clear.
    g.world.unequip(REF_NPC, HAT_ENCH).unwrap();
    g.tick();
    let active_after_unequip: Vec<FormId> = g.effects.iter().map(|e| e.target).collect();

    // Combat blocks parity: transition NPC to Combat then back to Normal.
    g.awareness.actors.entry(REF_NPC).or_default().state = AwareState::Combat;
    g.tick();
    let fighting_in_combat = g.fighting.contains(&REF_NPC);
    g.awareness.actors.get_mut(&REF_NPC).unwrap().state = AwareState::Normal;
    g.tick();
    let fighting_after = g.fighting.contains(&REF_NPC);

    // Created actor parity.
    let spawned = g.create_at(NPC_BASE, Some(CELL_A), [0.0; 3], [0.0; 3]).unwrap();
    let created_actors = g.created_actors();
    assert!(created_actors.contains(&spawned));

    let vars = vec![
        ("qa.n".into(), g.var(InstKey::Quest { quest: QUEST_A }, 1).num()),
        ("qb.n".into(), g.var(InstKey::Quest { quest: QUEST_B }, 1).num()),
        ("ref_a.n".into(), g.var(InstKey::Ref { reference: REF_A }, 1).num()),
        ("ref_b.n".into(), g.var(InstKey::Ref { reference: REF_B }, 1).num()),
        ("door.opens".into(), g.var(InstKey::Ref { reference: REF_DOOR }, 1).num()),
        ("door.closes".into(), g.var(InstKey::Ref { reference: REF_DOOR }, 2).num()),
        ("item.n".into(), g.var(InstKey::Item { holder: FormId::PLAYER_REF, item: MISC_ITEM }, 1).num()),
        ("fighting_in_combat".into(), f64::from(u8::from(fighting_in_combat))),
        ("fighting_after".into(), f64::from(u8::from(fighting_after))),
    ];
    (vars, g.player.notes.clone(), active_after_equip, active_after_unequip, created_actors)
}

#[test]
fn script_cache_matches_uncached_across_all_script_and_effect_paths() {
    let f = build_fixture();
    let cached = run_scenario(&f, true);
    let uncached = run_scenario(&f, false);
    assert_eq!(cached, uncached, "cached vs uncached parity mismatch");
    // Sanity-check that each subsystem actually exercised non-trivial work:
    let vars: std::collections::BTreeMap<String, f64> = cached.0.into_iter().collect();
    assert_eq!(vars["qa.n"], 3.0);
    assert_eq!(vars["qb.n"], 16.0);
    // REF_A ran ScptRefGm for 11 GameMode frames (+1 each), then mid-loop SetScript switched
    // it to ScptRefAlt (+7) on frame 12 onward => 11 + 7*6 = 53 (or exact match with uncached).
    assert!(vars["ref_a.n"] > 20.0, "ref_a ran both original and SetScript replacement");
    assert_eq!(vars["ref_b.n"], 2.0);
    assert_eq!(vars["door.opens"], 1.0);
    assert_eq!(vars["door.closes"], 1.0);
    assert!(vars["item.n"] >= 8.0);
    assert_eq!(vars["fighting_in_combat"], 1.0);
    assert_eq!(vars["fighting_after"], 0.0);
    assert!(cached.1.contains(&NOTE_ITEM));
    assert!(cached.2.contains(&(FormId::PLAYER_REF, ENCH_APPAREL)));
    assert!(cached.2.contains(&(REF_NPC, ENCH_APPAREL)));
    assert!(cached.3.contains(&FormId::PLAYER_REF));
    assert!(!cached.3.contains(&REF_NPC));
}

#[test]
fn end_timed_packages_cache_matches_uncached() {
    let f = build_fixture();
    let run = |cached: bool| {
        let mut g = Game::new(&f.data, World::new(&f.forms, &f.refs, SimConfig::default()), GameConfig::default());
        g.script_cache_enabled = Some(cached);
        let pkg = FormId(0x900);
        g.extra.entry(REF_NPC).or_default().current_package = Some(pkg);
        g.extra.entry(REF_NPC).or_default().package_ends = Some((pkg, 10.0));
        // Calendar starts at day 0 < 10.0 -> package must remain until day >= 10.0.
        g.end_timed_packages();
        let before = g.extra.get(&REF_NPC).and_then(|e| e.package_ends);
        // Advance calendar past day 10.0.
        let _ = g.world.advance_hours(24.0 * 11.0);
        g.end_timed_packages();
        let after = g.extra.get(&REF_NPC).and_then(|e| e.package_ends);
        (before, after)
    };
    let cached = run(true);
    let uncached = run(false);
    assert_eq!(cached, uncached);
    assert!(cached.0.is_some());
    assert!(cached.1.is_none());
}

/// The ends of many packages, with changes the gate has to see and writes it need not: the
/// same ones end at the same ticks with the cache as without.
#[test]
fn timed_packages_end_at_the_same_ticks_with_the_cache() {
    use crate::package::{flags, PackageDef, PackageType};
    let mut f = build_fixture();
    // One with a goal, one that is held too, and one of a type that has none (a script changes
    // it now and then).
    let held = flags::MUST_COMPLETE | flags::CONTINUE_IF_PC_NEAR;
    let near = flags::CONTINUE_IF_PC_NEAR;
    for (id, ty, flags) in [(0x900, PackageType::Travel, 0), (0x901, PackageType::Travel, held), (0x902, PackageType::Wander, near)] {
        f.data.package_defs.insert(FormId(id), PackageDef { ty, flags, ..PackageDef::default() });
    }
    let travels = PackageDef { ty: PackageType::Travel, ..PackageDef::default() };
    let run = |cached: bool, seed: u64| {
        let mut state = seed;
        // SplitMix64.
        let mut below = |n: u64| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) % n
        };
        let mut g = Game::new(&f.data, World::new(&f.forms, &f.refs, SimConfig::default()), GameConfig::default());
        g.script_cache_enabled = Some(cached);
        let mut seen = Vec::new();
        let (mut ended, mut near) = (0, 0);
        for _ in 0..400 {
            let r = [FormId(0x9000 + below(8) as u32), REF_NPC][below(2) as usize];
            let day = g.world.calendar().map_or(0.0, |c| f64::from(c.days_passed));
            let package = FormId(0x900 + below(3) as u32);
            match below(12) {
                0 | 1 => {
                    let e = g.extra.entry(r).or_default();
                    e.current_package = Some(package);
                    e.package_ends = Some((package, day + below(6) as f64 * 0.5));
                    // By its schedule, a package runs on until its goal is met.
                    e.package_ends_by_schedule = below(3) > 0;
                    e.package_goal_met = below(3) == 0;
                }
                7 => g.extra.entry(r).or_default().package_goal_met = below(2) == 0,
                8 => g.extra.entry(r).or_default().ai_off = below(4) == 0,
                9 => g.extra.entry(r).or_default().dead = below(4) == 0,
                11 if below(2) == 0 => {
                    if g.package_overrides.remove(&FormId(0x902)).is_none() {
                        g.package_overrides.insert(FormId(0x902), &travels);
                    }
                }
                11 => {
                    let cell = [CELL_A, CELL_B][below(2) as usize];
                    for r in &[FormId::PLAYER_REF, REF_NPC][..1 + below(4).min(1) as usize] {
                        g.world.get(*r).unwrap().cell = Some(cell);
                    }
                }
                10 if below(4) == 0 => g.toggles.actors_ai_off = !g.toggles.actors_ai_off,
                // The timer of a package it has left.
                2 => g.extra.entry(r).or_default().current_package = Some(package),
                3 => drop(g.extra.remove(&r)),
                4 => g.extra.entry(r).or_default().rolls += 1,
                5 => g.extra.values_mut().for_each(|_| {}),
                6 => drop(g.world.advance_hours(below(20) as f64)),
                _ => {}
            }
            let before = g.extra.iter().filter(|(_, e)| e.package_ends.is_some()).count();
            g.end_timed_packages();
            let left: Vec<_> = g
                .extra
                .iter()
                .filter_map(|(r, e)| Some((*r, e.current_package, e.package_ends?, e.package_goal_met, e.continuing_pc_near)))
                .collect();
            ended += before - left.len();
            near += left.iter().filter(|left| left.4).count();
            seen.push(left);
        }
        (seen, ended, near)
    };
    let (mut ended, mut near) = (0, 0);
    for seed in 0..20 {
        let (cached, uncached) = (run(true, seed), run(false, seed));
        assert_eq!(cached, uncached, "seed {seed}");
        ended += cached.1;
        near += cached.2;
    }
    assert!(ended > 200 && near > 50, "{ended} {near}");
}

/// The player's perks at an entry point, through gains, losses and a script's edit of a perk:
/// the same values from the same perks in the same order with the kept entries as without.
#[test]
fn entry_points_give_the_same_with_the_kept_entries() {
    use crate::cond::{Cmp, Condition, Operand, RunOn};
    use crate::data::{EntryPointDef, PerkDef, PerkEffect, PerkEntry};
    let mut seed = 5u64;
    let mut below = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut f = build_fixture();
    // GetDead, on the owner's tab and on the argument's.
    let dead = |is: u64| Condition { cmp: Cmp::Eq, or: false, run_on: RunOn::Subject, function: 46, params: Vec::new(), rhs: Operand::Value(is as f64) };
    for perk in 0..12 {
        let entries = (0..below(5) as u32).map(|ordinal| {
            let conditions = match below(8) {
                0 => None,
                1 | 2 => Some(Vec::new()),
                _ => Some((0..1 + below(3)).map(|_| (below(3) as i8, dead(below(2)))).collect()),
            };
            let (function, value) = [(1, 5.0), (2, 1.0 + below(4) as f32), (3, 0.5 + below(2) as f32)][below(3) as usize];
            let effect = PerkEffect::EntryPoint(EntryPointDef { point: below(3) as u8, function, value: Some(value), param_type: Some(1), conditions, ..Default::default() });
            PerkEntry { rank: below(3) as u8, priority: below(3) as u8, ordinal, effect }
        });
        f.data.perks.insert(FormId(0xA00 + perk), PerkDef { entries: entries.collect(), ..Default::default() });
    }
    let mut g = Game::new(&f.data, World::new(&f.forms, &f.refs, SimConfig::default()), GameConfig::default());
    let (mut changed, mut from_edits) = (0, 0);
    for _ in 0..10_000 {
        let perk = FormId(0xA00 + below(12) as u32);
        match below(20) {
            0..=3 => {
                g.player.perks.insert(perk, below(4) as u8);
                g.player.perk_order.push(perk);
            }
            4 | 5 => {
                g.player.perks.remove(&perk);
                g.player.perk_order.retain(|p| *p != perk);
            }
            6 => {
                let mut def = f.data.perks[&perk].clone();
                def.entries.reverse();
                def.entries.pop();
                g.lu3.perk_edits.insert(perk, def);
            }
            7 | 8 => g.lu3.perk_edits.clear(),
            9 => g.extra.entry(REF_NPC).or_default().dead ^= true,
            _ => {}
        }
        let (point, value) = (below(3) as u8, below(10) as f64);
        let tabs = [Some(REF_NPC), Some(REF_NPC)];
        let tabs = &tabs[..below(3) as usize];
        let [kept, asked] = [true, false].map(|cached| {
            g.script_cache_enabled = Some(cached);
            let (value, applied) = g.entry_point_with_other(FormId::PLAYER_REF, point, tabs, Some(REF_NPC), value);
            (value, applied.iter().map(|a| (a.perk, a.value)).collect::<Vec<_>>())
        });
        assert_eq!(kept, asked);
        changed += usize::from(kept.1.len() > 1);
        from_edits += usize::from(kept.1.iter().any(|(p, _)| g.lu3.perk_edits.contains_key(p)));
    }
    assert!(changed > 200 && from_edits > 100, "{changed} {from_edits}");
}
