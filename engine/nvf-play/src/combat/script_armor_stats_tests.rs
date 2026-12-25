//! #2272: the armour figures scripts set reach the armour table hits, NPCs and the menus
//! read. Synthetic records only; no game data.
use super::*;
use fnv_combat::condition::Zone;
use fnv_esm::raw::{write_subrecords, Subrecord};
use fnv_game::game::RunCtx;
use fnv_script::vm::XVal;

const VEST: FormId = FormId(0x920);
const HAT: FormId = FormId(0x921);

fn sub(sig: &[u8; 4], data: Vec<u8>) -> Subrecord {
    Subrecord { sig: *sig, data, extended: false }
}
fn z(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}
fn record(sig: &[u8; 4], flags: u32, id: u32, subs: &[Subrecord]) -> Vec<u8> {
    let body = write_subrecords(subs);
    [&sig[..], &(body.len() as u32).to_le_bytes(), &flags.to_le_bytes(), &id.to_le_bytes(), &[0; 4], &15u16.to_le_bytes(), &[0; 2], &body].concat()
}
fn group(sig: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&b"GRUP"[..], &((24 + body.len()) as u32).to_le_bytes(), &sig[..], &0i32.to_le_bytes(), &[0; 8], body].concat()
}
/// Armour of DT 5, no DR and 200 health.
fn armor(id: FormId, name: &str, slots: u32) -> Vec<u8> {
    let bmdt = [slots.to_le_bytes(), [0; 4]].concat();
    let data = [100i32.to_le_bytes(), 200i32.to_le_bytes(), 10f32.to_le_bytes()].concat();
    // Schema ArmorDNAM: DR i16, flags u16, DT f32, 4 bytes unused.
    let dnam = [[0; 4], 5f32.to_le_bytes(), [0; 4]].concat();
    record(b"ARMO", 0, id.0, &[sub(b"EDID", z(name)), sub(b"BMDT", bmdt), sub(b"DATA", data), sub(b"DNAM", dnam)])
}

struct Fixture {
    state: ScriptState,
    forms: CombatForms,
}

fn fixture() -> Fixture {
    let header = record(b"TES4", 1, 0, &[sub(b"HEDR", [1.34f32.to_le_bytes(), 0u32.to_le_bytes(), 0x1000u32.to_le_bytes()].concat())]);
    let records = [armor(VEST, "SyncVest", ArmorStats::UPPER_BODY), armor(HAT, "SyncHat", 1 << 10)].concat();
    let body = [header, group(b"ARMO", &records)].concat();
    let plugins = Box::leak(vec![fnv_esm::Plugin::parse(&body, "ArmorStats.esm".into()).unwrap()].into_boxed_slice());
    let state = ScriptState::over_plugins(plugins);
    let lo = fnv_esm::LoadOrder::new(plugins).unwrap();
    let schema = fnv_esm::Schema::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/fnv")).unwrap();
    Fixture { state, forms: CombatForms::build(&lo, &schema) }
}

impl Fixture {
    fn run(&mut self, body: &str) -> XVal {
        let game = &mut self.state.rt.as_mut().unwrap().game;
        game.run_query(&format!("Begin Function {{}}\n{body}\nEnd\n"), RunCtx::default()).unwrap_or_else(|e| panic!("{body}: {e}"))
    }
    fn copy_of_vest(&mut self) -> FormId {
        let game = &mut self.state.rt.as_mut().unwrap().game;
        match fnv_extender::nvse::call(game, &RunCtx::default(), "tempcloneform", None, &[XVal::Ref(VEST.0)]) {
            Some(Ok(XVal::Ref(id))) => FormId(id),
            other => panic!("{other:?}"),
        }
    }
    fn sync(&mut self) -> Vec<(FormId, String)> {
        let game = &self.state.rt.as_ref().unwrap().game;
        apply(&game.world, |id| game.unclone(id), &mut self.forms)
    }
    fn revision(&self) -> u64 {
        self.state.rt.as_ref().unwrap().game.world.armor_override_revision()
    }
}

#[test]
fn the_figures_scripts_set_protect() {
    let mut f = fixture();
    let hat = format!("{:?}", f.forms.armor[&HAT]);
    assert_eq!(f.forms.armor_values_worn(&[(VEST, 1.0)]), (5.0, 0.0));
    assert!(f.sync().is_empty(), "no script change, nothing to do");

    f.run("SetArmorDT 20 SyncVest\nSetArmorArmorRating 1500 SyncVest\nSetObjectHealth 80 SyncVest\nSetArmorDT 30 SyncVest");
    let lines = f.sync();
    // The setter takes the record's DR, percent x 100. Different figures combine and the
    // last value of one stands.
    assert_eq!(f.forms.armor_values_worn(&[(VEST, 1.0)]), (30.0, 15.0));
    assert_eq!((f.forms.item_health(VEST), f.forms.armor[&VEST].slots), (80, ArmorStats::UPPER_BODY));
    assert_eq!(format!("{:?}", f.forms.armor[&HAT]), hat, "armour no script touched");
    assert_eq!(lines.len(), 1);
    assert!(lines[0].1.contains("DT 5 -> 30, DR 0 -> 15, health 200 -> 80"), "{}", lines[0].1);
}

#[test]
fn a_slot_mask_moves_what_it_covers() {
    let mut f = fixture();
    let worn = [(VEST, 1.0), (HAT, 1.0)];
    assert_eq!(f.forms.armor_values_worn_in_zone_with(&worn, 1.0, Zone::Head).0, 5.0);
    f.run(&format!("SetEquipmentSlotsMask {} SyncVest", ArmorStats::UPPER_BODY | 1));
    f.sync();
    assert_eq!(f.forms.armor[&VEST].slots, ArmorStats::UPPER_BODY | 1);
    assert_eq!(f.forms.armor_values_worn_in_zone_with(&worn, 1.0, Zone::Head).0, 10.0);
}

#[test]
fn syncs_do_not_add_up_and_a_new_session_has_the_records_back() {
    let mut f = fixture();
    let vest = format!("{:?}", f.forms.armor[&VEST]);
    f.run("SetArmorDT 20 SyncVest");
    f.sync();
    f.sync();
    assert_eq!(f.forms.armor[&VEST].dt, 20.0);
    // The same value again, or a figure combat does not read, is no change.
    let at = f.revision();
    f.run("SetArmorDT 20 SyncVest\nSetWeight 3 SyncVest");
    assert_eq!(f.revision(), at);
    assert_eq!(f.forms.script_armor_key(), Some(at));

    f.state = fixture().state;
    assert_ne!(f.revision(), at);
    f.sync();
    assert_eq!(format!("{:?}", f.forms.armor[&VEST]), vest);
}

#[test]
fn a_copy_protects_and_stays_apart_from_its_original() {
    let mut f = fixture();
    f.run("SetArmorDT 20 SyncVest");
    let copy = f.copy_of_vest();
    f.sync();
    assert_eq!(f.forms.armor_values_worn(&[(copy, 1.0)]), (20.0, 0.0), "the original's figures at the copy's making");
    {
        let game = &mut f.state.rt.as_mut().unwrap().game;
        fnv_extender::nvse::call(game, &RunCtx::default(), "setarmordt", None, &[XVal::Num(8.0), XVal::Ref(copy.0)]).unwrap().unwrap();
    }
    f.run("SetArmorDT 25 SyncVest");
    f.sync();
    assert_eq!((f.forms.armor[&copy].dt, f.forms.armor[&VEST].dt), (8.0, 25.0));
    assert_eq!(f.forms.worn_armor([copy]), vec![copy], "it can be worn");

    f.state = fixture().state;
    f.sync();
    assert!(!f.forms.armor.contains_key(&copy), "the copy goes with its session");
}

#[test]
fn a_rating_its_field_cannot_hold_is_kept_in_range() {
    let mut f = fixture();
    f.run("SetArmorArmorRating 100000 SyncVest");
    f.sync();
    assert_eq!(f.forms.armor[&VEST].dr_raw, i32::from(i16::MAX));
}

#[test]
fn a_code_mods_change_stays_under_the_scripts() {
    let mut f = fixture();
    f.run("SetArmorDT 20 SyncVest");
    f.sync();
    let patched = ArmorStats { health: 900, dt: 7.0, ..f.forms.original_armor(VEST).unwrap().clone() };
    assert_eq!(f.forms.original_armor(VEST).unwrap().dt, 5.0, "a Code Mod builds on the record");
    f.forms.upsert_runtime_armor(VEST, patched);
    assert_eq!(f.forms.script_armor_key(), None, "the script's change is due again");
    f.sync();
    assert_eq!((f.forms.armor[&VEST].dt, f.forms.armor[&VEST].health), (20.0, 900));
    f.forms.remove_runtime_form(VEST);
    assert_eq!(f.forms.armor[&VEST].dt, 5.0);
    f.sync();
    assert_eq!((f.forms.armor[&VEST].dt, f.forms.armor[&VEST].health), (20.0, 200));
}
