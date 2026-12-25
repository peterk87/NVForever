//! Regression tests for the `sync_loaded_actor_effects` / `object_effect` fast paths:
//! ARMO with and without EITM, `SetObjectEffect` overrides (and `TempCloneForm` clones),
//! WEAP EITM fallback, and incremental `effects_actors` tracking equivalence across cell
//! relocations, created actors, dispelled abilities, and `World` replacement.

use crate::common::*;
use crate::game::{Game, GameConfig, RunCtx};
use crate::GameData;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use std::collections::BTreeSet;

const CELL_A: FormId = FormId(0x200);
const CELL_B: FormId = FormId(0x201);
const MOD_PER: u32 = 0x850;
const MOD_DT: u32 = 0x851;
const ENCH_APPAREL: FormId = FormId(0x880);
const ENCH_APPAREL_ALT: FormId = FormId(0x881);
const ENCH_WEAPON: FormId = FormId(0x882);
const ENCH_WEAPON_ALT: FormId = FormId(0x883);
const ABIL_DT: FormId = FormId(0x870);
const HAT_ENCH: FormId = FormId(0x890);
const HAT_PLAIN: FormId = FormId(0x891);
const HAT_PLAIN_DEST: FormId = FormId(0x892);
const PISTOL_ENCH: FormId = FormId(0x893);
const PISTOL_PLAIN: FormId = FormId(0x894);
const NPC_BASE: FormId = FormId(0x400);
const ACTOR_A: FormId = FormId(0x500);
const ACTOR_B: FormId = FormId(0x501);
const PKG: FormId = FormId(0x600);

struct Fixture {
    data: GameData,
    forms: FormStore,
    refs: RefTable,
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

fn effect_subs(base: u32, mag: u32, av: i32) -> Vec<fnv_esm::raw::Subrecord> {
    vec![
        sub(b"EFID", base.to_le_bytes().to_vec()),
        sub(b"EFIT", [u32s(&[mag, 0, 0, 0]), av.to_le_bytes().to_vec()].concat()),
    ]
}

fn fixture() -> Fixture {
    let ench = |id: FormId, edid: &str, kind: u32, ef: u32, mag: u32, av: i32| {
        let mut subs = vec![sub(b"EDID", z(edid)), sub(b"ENIT", u32s(&[kind, 0, 0, 0]))];
        subs.extend(effect_subs(ef, mag, av));
        record(b"ENCH", 0, id.0, &subs)
    };
    let mut spel_subs = vec![sub(b"EDID", z("AbilDT")), sub(b"SPIT", u32s(&[4, 0, 0, 0]))];
    spel_subs.extend(effect_subs(MOD_DT, 15, 76));
    let spel = record(b"SPEL", 0, ABIL_DT.0, &spel_subs);

    let armo = |id: FormId, edid: &str, slots: u32, eitm: Option<FormId>, with_dest: bool| {
        let mut bmdt = Vec::with_capacity(8);
        bmdt.extend(slots.to_le_bytes());
        bmdt.extend([0u8; 4]);
        let mut subs = vec![
            sub(b"EDID", z(edid)),
            sub(b"BMDT", bmdt),
            sub(b"DATA", [0u32.to_le_bytes().to_vec(), 10u32.to_le_bytes().to_vec(), 1.0f32.to_le_bytes().to_vec()].concat()),
        ];
        if let Some(e) = eitm {
            subs.push(sub(b"EITM", e.0.to_le_bytes().to_vec()));
        }
        if with_dest {
            subs.push(sub(b"DEST", vec![0; 8]));
        }
        record(b"ARMO", 0, id.0, &subs)
    };
    let weap = |id: FormId, edid: &str, eitm: Option<FormId>| {
        let mut subs = vec![sub(b"EDID", z(edid))];
        if let Some(e) = eitm {
            subs.push(sub(b"EITM", e.0.to_le_bytes().to_vec()));
        }
        record(b"WEAP", 0, id.0, &subs)
    };
    let placed_actor = |id: FormId, edid: &str| {
        record(b"ACHR", 0, id.0, &[sub(b"EDID", z(edid)), sub(b"NAME", NPC_BASE.0.to_le_bytes().to_vec()), sub(b"DATA", vec![0; 24])])
    };
    let cell_a = [
        record(b"CELL", 0, CELL_A.0, &[sub(b"DATA", vec![1])]),
        group(CELL_A.0.to_le_bytes(), 6, &group(CELL_A.0.to_le_bytes(), 8, &placed_actor(ACTOR_A, "ActorA"))),
    ]
    .concat();
    let cell_b = [
        record(b"CELL", 0, CELL_B.0, &[sub(b"DATA", vec![1])]),
        group(CELL_B.0.to_le_bytes(), 6, &group(CELL_B.0.to_le_bytes(), 8, &placed_actor(ACTOR_B, "ActorB"))),
    ]
    .concat();

    let bytes = [
        tes4(),
        top(b"MGEF", &[mgef(MOD_PER, "ModPer", 6), mgef(MOD_DT, "ModDT", 76)].concat()),
        top(b"SPEL", &spel),
        top(
            b"ENCH",
            &[
                ench(ENCH_APPAREL, "EnchApparel", 3, MOD_PER, 2, 6),
                ench(ENCH_APPAREL_ALT, "EnchApparelAlt", 3, MOD_PER, 4, 6),
                ench(ENCH_WEAPON, "EnchWeapon", 2, MOD_DT, 5, 76),
                ench(ENCH_WEAPON_ALT, "EnchWeaponAlt", 2, MOD_DT, 9, 76),
            ]
            .concat(),
        ),
        top(
            b"ARMO",
            &[
                // Distinct non-zero biped slots (Hat, Eyeglasses, Necklace) so all three
                // synthetic pieces are legally equippable at once under vanilla slot rules.
                armo(HAT_ENCH, "HatEnch", 1 << 10, Some(ENCH_APPAREL), false),
                armo(HAT_PLAIN, "HatPlain", 1 << 11, None, false),
                armo(HAT_PLAIN_DEST, "HatPlainDest", 1 << 12, None, true),
            ]
            .concat(),
        ),
        top(b"WEAP", &[weap(PISTOL_ENCH, "PistolEnch", Some(ENCH_WEAPON)), weap(PISTOL_PLAIN, "PistolPlain", None)].concat()),
        top(
            b"NPC_",
            &[
                record(b"NPC_", 0, FormId::PLAYER_BASE.0, &[sub(b"EDID", z("Player"))]),
                record(b"NPC_", 0, NPC_BASE.0, &[sub(b"EDID", z("Guard")), sub(b"SPLO", ABIL_DT.0.to_le_bytes().to_vec())]),
            ]
            .concat(),
        ),
        top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &[cell_a, cell_b].concat()))),
    ]
    .concat();

    let plugins = vec![Plugin::parse(&bytes, "AbilitiesFastPath.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let catalogue = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, FunctionTable::load(&path).unwrap(), &catalogue, &refs);
    Fixture { data, forms, refs }
}

fn game(f: &Fixture) -> Game<'_> {
    Game::new(&f.data, World::new(&f.forms, &f.refs, SimConfig::default()), GameConfig { strict: true, ..Default::default() })
}

/// Scan all placements and created actors using the pre-cache inclusion rules.
fn reference_effects_actors(g: &Game<'_>) -> BTreeSet<FormId> {
    let mut actors: BTreeSet<FormId> = g.world.placed.refs.iter().filter_map(|(&r, p)| {
        (matches!(&p.sig, b"ACHR" | b"ACRE")
            && (p.cell.is_some_and(|c| g.loaded_cells.contains(&c))
                || g.moved.contains(&r)
                || g.extra.get(&r).is_some_and(|e| e.current_package.is_some()))
            && g.effects_loaded(r)).then_some(r)
    }).collect();
    actors.extend(g.created_actors().into_iter().filter(|&r| g.effects_loaded(r)));
    actors.insert(FormId::PLAYER_REF);
    actors.extend(g.effects.iter().filter(|e| e.worn.is_some() || g.is_ability_effect(e)).map(|e| e.target));
    actors.extend(g.extra.iter().filter(|(_, x)| !x.dispelled.is_empty()).map(|(r, _)| *r));
    actors
}

#[test]
fn object_effect_fast_path_preserves_armo_weap_overrides_and_clones() {
    let f = fixture();
    let mut g = game(&f);

    // Authored ARMO (enchanted, plain, plain+DEST) and WEAP (enchanted, plain).
    assert_eq!(g.object_effect(HAT_ENCH), Some(ENCH_APPAREL));
    assert_eq!(g.object_effect(HAT_PLAIN), None);
    assert_eq!(g.object_effect(HAT_PLAIN_DEST), None);
    assert_eq!(g.object_effect(PISTOL_ENCH), Some(ENCH_WEAPON));
    assert_eq!(g.object_effect(PISTOL_PLAIN), None);

    // Equip both plain and enchanted armor on the player; only the enchanted piece produces a worn effect.
    g.world.add_item(FormId::PLAYER_REF, HAT_PLAIN, 1).unwrap();
    g.world.add_item(FormId::PLAYER_REF, HAT_PLAIN_DEST, 1).unwrap();
    g.world.add_item(FormId::PLAYER_REF, HAT_ENCH, 1).unwrap();
    g.world.equip(FormId::PLAYER_REF, HAT_PLAIN).unwrap();
    g.world.equip(FormId::PLAYER_REF, HAT_PLAIN_DEST).unwrap();
    g.world.equip(FormId::PLAYER_REF, HAT_ENCH).unwrap();
    assert_eq!(g.worn_enchantments(FormId::PLAYER_REF), vec![(HAT_ENCH, ENCH_APPAREL)]);
    g.sync_loaded_actor_effects();
    assert!(g.effects.iter().any(|e| e.target == FormId::PLAYER_REF && e.worn == Some(HAT_ENCH) && e.source == ENCH_APPAREL));

    // SetObjectEffect override on plain ARMO adds an apparel enchantment; clearing removes it.
    assert!(g.set_object_effect(HAT_PLAIN, Some(ENCH_APPAREL_ALT)));
    assert_eq!(g.object_effect(HAT_PLAIN), Some(ENCH_APPAREL_ALT));
    assert_eq!(g.worn_enchantments(FormId::PLAYER_REF), vec![(HAT_ENCH, ENCH_APPAREL), (HAT_PLAIN, ENCH_APPAREL_ALT)]);
    assert!(g.effects.iter().any(|e| e.target == FormId::PLAYER_REF && e.worn == Some(HAT_PLAIN) && e.source == ENCH_APPAREL_ALT));

    assert!(g.set_object_effect(HAT_ENCH, None));
    assert_eq!(g.object_effect(HAT_ENCH), None);
    assert!(!g.effects.iter().any(|e| e.target == FormId::PLAYER_REF && e.worn == Some(HAT_ENCH)));

    // SetObjectEffect on WEAP overrides and clears the weapon enchantment.
    assert!(g.set_object_effect(PISTOL_ENCH, Some(ENCH_WEAPON_ALT)));
    assert_eq!(g.object_effect(PISTOL_ENCH), Some(ENCH_WEAPON_ALT));
    assert!(g.set_object_effect(PISTOL_ENCH, None));
    assert_eq!(g.object_effect(PISTOL_ENCH), None);

    // TempCloneForm snapshot isolates clone from post-clone edits on original.
    let clone = FormId(0xFF00_9001);
    g.clones.insert(clone, HAT_PLAIN);
    g.snapshot_object_effect(HAT_PLAIN, clone);
    assert_eq!(g.object_effect(clone), Some(ENCH_APPAREL_ALT));
    assert!(g.set_object_effect(HAT_PLAIN, None));
    assert_eq!(g.object_effect(HAT_PLAIN), None);
    assert_eq!(g.object_effect(clone), Some(ENCH_APPAREL_ALT));
}

#[test]
fn effects_actors_incremental_cache_matches_oracle_across_relocation_creation_and_dispel() {
    let f = fixture();
    let mut g = game(&f);
    g.loaded_cells.insert(CELL_A);
    g.extra.entry(ACTOR_B).or_default().current_package = Some(PKG);

    // Initial cold build: only PLAYER_REF and ACTOR_A (placed in CELL_A).
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(got.contains(&ACTOR_A) && !got.contains(&ACTOR_B));
    g.sync_loaded_actor_effects();
    assert!(g.effects.iter().any(|e| e.target == ACTOR_A && e.source == ABIL_DT));

    // ACTOR_B walks from unloaded CELL_B into loaded CELL_A (via set_actor_place, no ref script).
    g.set_actor_place(ACTOR_B, Some(CELL_A), [10.0, 20.0, 0.0], 0.0).unwrap();
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(got.contains(&ACTOR_B));
    g.sync_loaded_actor_effects();
    assert!(g.effects.iter().any(|e| e.target == ACTOR_B && e.source == ABIL_DT));

    // Direct world.get(r).cell mutation moving ACTOR_B back to CELL_B removes it after sync ends its ability.
    g.world.get(ACTOR_B).unwrap().cell = Some(CELL_B);
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(got.contains(&ACTOR_B), "still listed while its ability effect is active so sync can end it");
    g.sync_loaded_actor_effects();
    assert!(!g.effects.iter().any(|e| e.target == ACTOR_B && e.source == ABIL_DT));
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(!got.contains(&ACTOR_B));

    // Created actor spawned into CELL_A is tracked, then pruned when deleted.
    let spawned = g.world.place(NPC_BASE, Some(CELL_A), [0.0; 3], [0.0; 3], 1).unwrap();
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(got.contains(&spawned));
    g.sync_loaded_actor_effects();
    assert!(g.effects.iter().any(|e| e.target == spawned && e.source == ABIL_DT));
    g.world.set_deleted(spawned, true).unwrap();
    g.sync_loaded_actor_effects();
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(!got.contains(&spawned));

    // Dispel ACTOR_A's ability while loaded, then unload CELL_A: ACTOR_A must still be
    // picked up once by effects_actors so sync_abilities clears its dispelled list.
    g.run_query(
        "Begin Function {}\nActorA.Dispel AbilDT\nEnd\n",
        RunCtx { self_ref: Some(FormId::PLAYER_REF), ..Default::default() },
    )
    .unwrap();
    assert!(g.extra.get(&ACTOR_A).is_some_and(|x| x.dispelled.contains(&ABIL_DT)));
    g.loaded_cells.clear();
    g.loaded_cells.insert(CELL_B);
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(got.contains(&ACTOR_A), "dispelled actor must stay in effects_actors until unload clears dispelled");
    assert!(got.contains(&ACTOR_B));
    g.sync_loaded_actor_effects();
    assert!(g.extra.get(&ACTOR_A).is_some_and(|x| x.dispelled.is_empty()));
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(!got.contains(&ACTOR_A));

    // Replacing Game.world with a fresh World sharing the same RefTable invalidates the cache:
    // relocate ACTOR_B into CELL_A first, then swap World so ACTOR_B returns to CELL_B.
    g.loaded_cells.clear();
    g.loaded_cells.insert(CELL_A);
    g.sync_loaded_actor_effects();
    g.set_actor_place(ACTOR_B, Some(CELL_A), [1.0, 2.0, 0.0], 0.0).unwrap();
    assert!(g.effects_actors().contains(&ACTOR_B));
    g.world = World::new(&f.forms, &f.refs, SimConfig::default());
    let got = g.effects_actors();
    assert_eq!(got, reference_effects_actors(&g));
    assert!(got.contains(&ACTOR_A) && !got.contains(&ACTOR_B));
}

#[test]
fn actor_cell_buckets_match_full_scan_as_cells_and_presence_change() {
    let f = fixture();
    let mut g = game(&f);
    g.loaded_cells.insert(CELL_A);
    let spawned = g.world.place(NPC_BASE, Some(CELL_B), [0.0; 3], [0.0; 3], 1).unwrap();
    let item = g.world.place(HAT_PLAIN, Some(CELL_A), [0.0; 3], [0.0; 3], 1).unwrap();
    let check = |g: &mut Game<'_>, actor, included| {
        let actual = g.effects_actors();
        assert_eq!(actual, reference_effects_actors(g));
        assert_eq!(actual.contains(&actor), included);
    };

    check(&mut g, item, false);
    check(&mut g, spawned, false);
    g.world.get(spawned).unwrap().cell = Some(CELL_A);
    check(&mut g, spawned, true);
    g.world.get(spawned).unwrap().cell = None;
    check(&mut g, spawned, false);
    g.world.get(spawned).unwrap().cell = Some(CELL_B);
    check(&mut g, spawned, false);
    g.loaded_cells = BTreeSet::from([CELL_B]);
    check(&mut g, spawned, true);
    g.world.set_enabled(spawned, false).unwrap();
    check(&mut g, spawned, false);
    g.world.set_enabled(spawned, true).unwrap();
    check(&mut g, spawned, true);
    g.world.set_deleted(spawned, true).unwrap();
    check(&mut g, spawned, false);
    g.world.set_deleted(spawned, false).unwrap();
    check(&mut g, spawned, true);

    g.loaded_cells = BTreeSet::from([CELL_A]);
    g.world.get(ACTOR_B).unwrap().cell = Some(CELL_A);
    check(&mut g, ACTOR_B, false);
    g.extra.entry(ACTOR_B).or_default().current_package = Some(PKG);
    check(&mut g, ACTOR_B, true);
    g.world.get(ACTOR_B).unwrap().cell = Some(CELL_B);
    check(&mut g, ACTOR_B, false);
    g.loaded_cells = BTreeSet::from([CELL_B]);
    check(&mut g, ACTOR_B, true);
    g.extra.get_mut(&ACTOR_B).unwrap().current_package = None;
    check(&mut g, ACTOR_B, true);
}

#[test]
fn local_effect_reads_keep_unloaded_indexed_targets_only_while_active() {
    let f = fixture();
    let mut g = game(&f);
    g.loaded_cells.insert(CELL_A);
    let mut abilities = super::ActiveAbilitiesMap::default();
    let mut worn = super::ActiveWornMap::default();
    let live = BTreeSet::from([FormId::PLAYER_REF, ACTOR_A]);
    let all = BTreeSet::from([FormId::PLAYER_REF, ACTOR_A, ACTOR_B]);
    assert_eq!(g.effects_actors_with_indexed(&abilities, &worn), live);
    g.world.get(ACTOR_A).unwrap().cell = Some(CELL_B);
    assert!(!g.effects_loaded(ACTOR_A));
    abilities.insert(ACTOR_A, vec![ABIL_DT]);
    worn.insert(ACTOR_B, vec![(HAT_ENCH, ENCH_APPAREL)]);
    assert_eq!(g.effects_actors_with_indexed(&abilities, &worn), all);
    worn.insert(ACTOR_A, vec![(HAT_ENCH, ENCH_APPAREL)]);
    assert_eq!(g.effects_actors_with_indexed(&abilities, &worn), all);
    abilities.clear();
    assert_eq!(g.effects_actors_with_indexed(&abilities, &worn), all);
    worn.clear();
    assert_eq!(g.effects_actors_with_indexed(&abilities, &worn), BTreeSet::from([FormId::PLAYER_REF]));
    g.world.get(ACTOR_A).unwrap().cell = Some(CELL_A);
    assert_eq!(g.effects_actors_with_indexed(&abilities, &worn), live);
}

/// The sync that looks only at the actors written to leaves the same effects and spell
/// lists as one over every actor in every frame, through whatever changes in between.
#[test]
fn a_sync_over_the_actors_written_to_does_what_one_over_everyone_does() {
    use crate::data::{PerkDef, PerkEffect, PerkEntry};
    const PERKS: [FormId; 3] = [FormId(0xA00), FormId(0xA01), FormId(0xA02)];
    let mut f = fixture();
    // The first perk gives what the actors have anyway, the second an ability of its own.
    let own = FormId(0x872);
    f.data.spell_types.insert(own, super::SPELL_ABILITY);
    f.data.effect_items.insert(own, f.data.effect_items[&ABIL_DT].clone());
    for (perk, spell) in PERKS.into_iter().zip([ABIL_DT, own, own]) {
        f.data.perks.insert(perk, PerkDef { entries: vec![PerkEntry { rank: 0, effect: PerkEffect::Ability(spell), ..Default::default() }], ..Default::default() });
        f.data.perk_ability_spells.insert(spell);
    }
    let mut seed = 11u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut games = [true, false].map(|kept| {
        let mut g = game(&f);
        g.script_cache_enabled = Some(kept);
        g.loaded_cells.insert(CELL_A);
        for r in [FormId::PLAYER_REF, ACTOR_A, ACTOR_B] {
            g.world.add_item(r, HAT_ENCH, 1).unwrap();
            g.world.add_item(r, HAT_PLAIN, 1).unwrap();
        }
        let spawned = g.world.place(NPC_BASE, Some(CELL_A), [0.0; 3], [0.0; 3], 1).unwrap();
        g.sync_loaded_actor_effects();
        (g, spawned)
    });
    assert_eq!(games[0].1, games[1].1);
    let actors = [FormId::PLAYER_REF, ACTOR_A, ACTOR_B, games[0].1];
    let state = |g: &Game<'_>| {
        let mut effects: Vec<_> = g.effects.iter().map(|e| (e.target, e.source, e.worn, e.inactive)).collect();
        effects.sort();
        let lists = actors.map(|r| g.extra.get(&r).map(|x| (x.spells.clone(), x.dispelled.clone(), x.worn_dispelled.clone(), x.abilities_given)));
        (effects, lists)
    };
    let (mut few, mut begun, mut last) = (0, 0, 0);
    for step in 0..20_000 {
        let (op, r, pick, on) = (below(26), actors[below(4)], below(3), below(2) == 0);
        for (g, _) in &mut games {
            match op {
                0 => _ = g.set_actor_place(r, Some([CELL_A, CELL_B][pick % 2]), [10.0, 20.0, 0.0], 0.0),
                1 => g.extra.entry(r).or_default().current_package = on.then_some(PKG),
                2 => g.extra.entry(r).or_default().teammate = on && r != FormId::PLAYER_REF,
                3 if on => _ = g.extra.entry(r).or_default().perks.insert(PERKS[pick], 1),
                3 => _ = g.extra.entry(r).or_default().perks.remove(&PERKS[pick]),
                4 if on => _ = g.player.perks.insert(PERKS[pick], 1),
                4 => _ = g.player.perks.remove(&PERKS[pick]),
                5 if on => _ = g.player.teammate_perks.insert(PERKS[pick]),
                5 => _ = g.player.teammate_perks.remove(&PERKS[pick]),
                6 => g.loaded_cells = [vec![CELL_A], vec![CELL_B], vec![CELL_A, CELL_B]][pick].iter().copied().collect(),
                7 if on => _ = g.world.equip(r, [HAT_ENCH, HAT_PLAIN][pick % 2]),
                7 => _ = g.world.unequip(r, [HAT_ENCH, HAT_PLAIN][pick % 2]),
                8 => _ = g.set_object_effect([HAT_ENCH, HAT_PLAIN][pick % 2], on.then_some(ENCH_APPAREL_ALT)),
                9 => _ = g.world.set_enabled(r, on),
                10 => {
                    let had = g.dispel(r, None, |e| e.source == ABIL_DT && e.worn.is_none());
                    if had > 0 {
                        g.extra.entry(r).or_default().dispelled.push(ABIL_DT);
                        g.note_dispelled_ability(r);
                    }
                }
                11 => g.extra.entry(r).or_default().spells.retain(|s| *s != ABIL_DT),
                12 => {
                    let x = g.extra.entry(r).or_default();
                    if !x.spells.contains(&own) {
                        x.spells.push(own);
                    }
                }
                13 => g.extra.entry(r).or_default().dead = on,
                14 => _ = g.extra.values_mut().count(),
                // Writes that are nothing to the effects, as most frames have.
                15..=19 => _ = g.extra.get_mut(&r),
                20..=22 => _ = g.take_ai_reset(r),
                23 => g.extra.touch_waiting_package(),
                _ => {}
            }
            g.sync_loaded_actor_effects();
        }
        let [kept, every] = [0, 1].map(|i| state(&games[i].0));
        assert_eq!(kept, every, "step {step}: {op} {r} {pick} {on}");
        few += usize::from(games[0].0.effects_sync_cache.as_ref().and_then(|c| c.all.as_ref()).is_some_and(|all| all.used > 0));
        begun += usize::from(kept.0.len() != last);
        last = kept.0.len();
    }
    assert!(few > 5_000 && begun > 1_000, "{few} {begun}");
}
