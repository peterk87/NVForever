//! A save copied ahead ([`World::copy_ahead`]) is, byte for byte, the save a full copy at
//! the same moment gives, whatever was written, made, taken away or put back in between.

use super::*;
use crate::forms::{ActorBase, BaseForm, Container, Door, Entry, Item};
use rand_core::RngCore;

const CELL: FormId = FormId(0x20);
const PEOPLE: FormId = FormId(0x100);
const CHEST: FormId = FormId(0x101);
const DOOR: FormId = FormId(0x102);
const ROCK: FormId = FormId(0x103);
const GUN: FormId = FormId(0x110);
const COAT: FormId = FormId(0x111);
const CAP: FormId = FormId(0x112);
const PILL: FormId = FormId(0x113);
const ITEMS: [FormId; 4] = [GUN, COAT, CAP, PILL];
/// Of each kind of placed reference.
const EACH: u32 = 40;
const FIRST: u32 = 0x1000;

fn forms() -> FormStore {
    let mut f = FormStore::default();
    let carried = vec![Entry::new(GUN, 1), Entry::new(COAT, 1), Entry::new(CAP, 20)];
    let item = |kind| BaseData::Item(Item::minimal(kind, Some(5), Some(1.0)));
    for (id, sig, data) in [
        (PEOPLE, *b"NPC_", BaseData::Actor(ActorBase { entries: carried.clone(), attributes: Some([5; 7]) })),
        (CHEST, *b"CONT", BaseData::Container(Container { respawns: true, entries: carried })),
        (DOOR, *b"DOOR", BaseData::Door(Door { automatic: false, minimal_use: false })),
        (ROCK, *b"STAT", BaseData::Activator),
        (GUN, *b"WEAP", item(ItemKind::Weapon)),
        (COAT, *b"ARMO", item(ItemKind::Armor)),
        (CAP, *b"MISC", item(ItemKind::Misc)),
        (PILL, *b"ALCH", item(ItemKind::Aid)),
    ] {
        f.sigs.insert(id, sig);
        f.bases.insert(id, BaseForm { id, sig, edid: None, name: None, script: None, prompt: None, voice_filter: false, data });
    }
    for (i, (name, v)) in [(clock::GAME_YEAR, 2281.0), (clock::GAME_MONTH, 9.0), (clock::GAME_DAY, 19.0), (clock::GAME_HOUR, 8.0), (clock::GAME_DAYS_PASSED, 1.0)].into_iter().enumerate() {
        let id = FormId(0x35 + i as u32);
        f.edids.insert(name.to_ascii_lowercase(), id);
        f.globals.insert(id, v);
    }
    f
}

fn placed() -> RefTable {
    let mut t = RefTable::default();
    for i in 0..EACH * 5 {
        let id = FormId(FIRST + i);
        let base = [PEOPLE, CHEST, DOOR, CAP, ROCK][(i % 5) as usize];
        t.refs.insert(id, PlacedRef {
            id, sig: if base == PEOPLE { *b"ACHR" } else { *b"REFR" }, edid: None, base, cell: Some(CELL), stored_in: Some(CELL),
            plugin: 0, flags: 0, in_persistent_group: false, pos: [i as f32, 0.0, 0.0], rot: [0.0; 3], scale: None, count: None, ammo: None,
            health: None, owner: None, lock: None, teleport: None,
            enable_parent: None, linked: None, patrol_idle: None, patrol_topic: None, merchant_container: None, marker_reputation: None,
            open_by_default: false, primitive: None, activate_parents: Vec::new(), parent_activate_only: false, ignored_by_sandbox: false, prompt: None, radiation: None,
            radius: None, encounter_zone: None, level_modifier: None, map_marker: None, radio: None,
        });
        t.by_cell.entry(CELL).or_default().push(id);
        if base == CHEST && i % 2 == 0 {
            t.merchant_containers.insert(id, vec![FormId(FIRST)]);
        }
    }
    t
}

struct Dice(ChaCha8Rng);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        (self.0.next_u32() as usize) % n
    }
    fn item(&mut self) -> FormId {
        ITEMS[self.below(4)]
    }
    /// A reference: any placed one or any the world has, dead numbers now and then.
    fn any(&mut self, w: &World) -> FormId {
        let made: Vec<FormId> = w.created().map(|(id, _)| id).collect();
        match self.below(10) {
            0 => FormId::PLAYER_REF,
            1..=4 if !made.is_empty() => made[self.below(made.len())],
            _ => FormId(FIRST + self.below(EACH as usize * 5) as u32),
        }
    }
}

const WRITES: usize = 46;

/// One write of the world, the `op`th kind. One that the reference does not allow returns an
/// error and leaves whatever it had done until then, as in play.
fn write<'a>(w: &mut World<'a>, spare: &mut World<'a>, op: usize, d: &mut Dice) {
    let (r, r2, item, n) = (d.any(w), d.any(w), d.item(), 1 + d.below(5) as i32);
    let at = [d.below(1000) as f32 * 0.37, d.below(1000) as f32, -0.0];
    match op {
        0 => drop(w.get(r).map(|s| s.pos = at)),
        1 => drop(w.get(r).map(|s| (s.rot, s.cell) = (at, (n > 2).then_some(CELL)))),
        2 => drop(w.set_enabled(r, false)),
        3 => drop(w.set_enabled(r, true)),
        4 => drop(w.set_deleted(r, true)),
        5 => drop(w.set_deleted(r, false)),
        6 => drop(w.lock(r, Some(n as u8 * 20))),
        7 => drop(w.unlock(r)),
        8 => drop(w.set_open_key(r, CAP)),
        9 => drop(w.add_item(r, item, n)),
        10 => drop(w.remove_item(r, item, n)),
        11 => drop(w.transfer(r, r2, item, n)),
        12 => drop(w.transfer_all(r, r2)),
        13 => drop(w.remove_all_items(r)),
        14 => drop(w.drop_item(r, item, n)),
        15 => drop(w.drop_equipped(r, item)),
        16 => drop(w.drop_death_weapon(r, GUN, n > 2)),
        17 => drop(w.take_death_weapon(r, GUN)),
        18 => drop(w.equip(r, item)),
        19 => drop(w.equip_scripted(r, item)),
        20 => drop(w.unequip(r, item)),
        21 => drop(w.lock_equip(r, item, [None, Some(EquipLock::NoEquip), Some(EquipLock::NoUnequip)][d.below(3)])),
        // One held on by a lock and not worn, which is let go.
        22 => {
            let _ = w.lock_equip(r, item, Some(EquipLock::NoUnequip));
            w.prune_equip_locks(r);
        }
        23 => drop(w.set_actor_value(r, "Strength", at[0])),
        24 => drop(w.outfit(r)),
        25 => drop(w.dress_as(r, &[item])),
        26 => drop(w.wear_as(r, &[item])),
        // One of the people, who has something better than what it wears.
        27 => {
            let who = FormId(FIRST + 5 * d.below(EACH as usize) as u32);
            let _ = w.outfit(who);
            let _ = w.unequip(who, COAT);
            drop(w.review_equipment(who));
        }
        28 => drop(w.reset_containers(CELL)),
        29 => {
            let _ = w.detach_cell(CELL);
            let _ = w.advance_hours(100.0);
            let _ = w.attach_cell(CELL);
        }
        30 | 31 => drop(w.place([PEOPLE, CHEST, CAP, GUN][d.below(4)], Some(CELL), at, at, n)),
        32 => {
            // Under a number of its own, below and above the ones taken so far.
            let id = FormId(FormId::FIRST_DYNAMIC.0 + 0x1000 + d.below(0x1000) as u32);
            let _ = w.place_as(id, item, Some(CELL), at, at);
        }
        33 => {
            let alias = FormId(0xFE00_0000 + d.below(50) as u32);
            let _ = w.place_temporary_scene_base(alias, TemporarySceneBase { original: ROCK, model_override: None }, None, at, at, 1);
        }
        34 => drop(w.mark_transient_reference(r)),
        35 => drop(w.inventory_mut(r).map(|i| i.add(item, n))),
        36 => drop(w.add_item_extra(r, item, 1, Extra { condition: Some(0.5), ..Extra::default() })),
        37 => drop(w.reset_inventory(r)),
        38 => drop(w.restock_inventory(r)),
        39 => drop(w.clear_inventory_but_live(r)),
        40 => drop(w.activate(FormId::PLAYER_REF, r)),
        41 => drop(w.activate_scripted(r2, r)),
        // A whole state put over another.
        42 => {
            let other = w.peek(r2).cloned();
            if let (Some(o), Ok(s)) = (other, w.get(r)) {
                *s = o;
            }
        }
        43 => drop(w.give_items_of(r, PEOPLE)),
        44 => drop(w.add_death_item(r, item)),
        // The world goes to the scripts' runtime for their frame, is written there and comes
        // back, as each frame of the game does it.
        45 => {
            std::mem::swap(w, spare);
            let _ = spare.get(r).map(|s| s.open = !s.open);
            let _ = spare.set_deleted(r2, n > 2);
            std::mem::swap(w, spare);
        }
        _ => unreachable!(),
    }
}

/// What a save is written as.
fn bytes(s: &Snapshot) -> String {
    serde_json::to_string(s).unwrap()
}

#[test]
fn a_save_copied_ahead_is_the_full_copy_byte_for_byte() {
    let (forms, placed) = (forms(), placed());
    // How often each kind of write changed what a save holds, and how often the save came
    // before the chunks were through and after.
    let mut seen = [0usize; WRITES];
    let (mut early, mut whole, mut again) = (0, 0, 0);
    for seed in 0..150u64 {
        let mut d = Dice(ChaCha8Rng::seed_from_u64(seed));
        let cfg = SimConfig { seed, ..SimConfig::default() };
        let mut w = World::new(&forms, &placed, cfg);
        let mut spare = World::new(&forms, &placed, SimConfig::default());
        for i in 0..EACH * 5 {
            if i % 7 != 0 {
                let _ = w.get(FormId(FIRST + i));
            }
        }
        for _ in 0..20 {
            let _ = w.place([CAP, PEOPLE][d.below(2)], Some(CELL), [1.0; 3], [0.0; 3], 1);
        }
        for save in 0..4 {
            // Few or many chunks of any size, writes between all of them.
            let (frames, most) = (d.below(12), 1 + d.below(80));
            for _ in 0..frames {
                w.copy_ahead(most, false);
                for _ in 0..d.below(6) {
                    let op = d.below(WRITES);
                    let before = w.refs.iter().map(|(&id, s)| (id, s.clone())).collect::<BTreeMap<_, _>>();
                    let left_out = w.transient_refs.len();
                    write(&mut w, &mut spare, op, &mut d);
                    seen[op] += usize::from(before.len() != w.refs.len() || left_out != w.transient_refs.len() || before.iter().any(|(id, s)| w.refs.get(id) != Some(s)));
                }
            }
            let prepared = w.snapshot();
            let report = w.take_copy_report();
            assert_eq!(report.is_some(), frames > 0, "seed {seed}, save {save}");
            if let Some(r) = report {
                assert!(!r.miscounted, "seed {seed}, save {save}: {r:?}");
                early += usize::from(r.unreached > 0);
                whole += usize::from(r.unreached == 0);
                again += usize::from(r.written > 0);
            }
            // Nothing is prepared now: this one is made in one go.
            let full = w.snapshot();
            assert!(w.take_copy_report().is_none());
            assert_eq!(bytes(&prepared), bytes(&full), "seed {seed}, save {save}");
            if d.below(3) == 0 {
                w = World::restore(&forms, &placed, &prepared).unwrap();
            }
        }
    }
    assert!(early > 50 && whole > 50 && again > 100, "saves before the chunks were through {early}, after {whole}, with something written since {again}");
    // Every kind of write did change what a save holds.
    let idle: Vec<usize> = (0..WRITES).filter(|&i| seen[i] == 0).collect();
    assert!(idle.is_empty(), "these writes never changed anything: {idle:?} of {seen:?}");
}

#[test]
fn the_save_copies_only_what_was_written_since() {
    let (forms, placed) = (forms(), placed());
    let mut w = World::new(&forms, &placed, SimConfig::default());
    for i in 0..EACH * 5 {
        w.get(FormId(FIRST + i)).unwrap();
    }
    for _ in 0..20 {
        w.copy_ahead(10, true);
    }
    w.get(FormId(FIRST + 3)).unwrap().pos = [9.0; 3];
    w.set_deleted(FormId(FIRST + 8), true).unwrap();
    let made = w.place(CAP, None, [0.0; 3], [0.0; 3], 1).unwrap();
    let s = w.snapshot();
    assert!(s.refs[&FormId(FIRST + 3)].pos == [9.0; 3] && s.refs[&FormId(FIRST + 8)].deleted() && s.refs.contains_key(&made));
    let r = w.take_copy_report().unwrap();
    assert_eq!((r.chunks, r.ahead, r.unreached, r.written, r.refs), (20, 200, 1, 2, 201));
    assert!(r.full.is_some() && r.compare().unwrap().unwrap() > 1000, "{r:?}");
}

/// The people walking about are written every frame: once all is copied, they are not copied
/// again each frame, and a great many written ones are.
#[test]
fn what_is_written_after_the_last_chunk_is_copied_again_only_when_it_is_much() {
    let (forms, placed) = (forms(), RefTable::default());
    let mut w = World::new(&forms, &placed, SimConfig::default());
    let made: Vec<FormId> = (0..3000).map(|_| w.place(CAP, None, [0.0; 3], [0.0; 3], 1).unwrap()).collect();
    for _ in 0..7 {
        w.copy_ahead(500, false);
    }
    let touch = |w: &mut World, n: usize| made[..n].iter().for_each(|&id| w.get(id).unwrap().pos[0] += 1.0);
    touch(&mut w, 400);
    w.copy_ahead(500, false);
    touch(&mut w, 2500);
    w.copy_ahead(500, false);
    w.copy_ahead(500, false);
    let prepared = w.snapshot();
    let r = w.take_copy_report().unwrap();
    assert_eq!((r.chunks, r.ahead, r.unreached, r.written), (7, 3500, 0, 2000));
    assert_eq!(bytes(&prepared), bytes(&w.snapshot()));
}

#[test]
fn a_copy_thrown_away_leaves_a_full_one() {
    let (forms, placed) = (forms(), placed());
    let mut w = World::new(&forms, &placed, SimConfig::default());
    w.get(FormId(FIRST)).unwrap();
    w.copy_ahead(10, false);
    w.forget_copy_ahead();
    assert_eq!(w.snapshot().refs.len(), 1);
    assert!(w.take_copy_report().is_none());
}
