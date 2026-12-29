//! The clock is read by the ids of its globals, and still by their names while a form
//! defined in the run may have taken one over.

use super::*;
use crate::forms::BaseForm;

/// Synthetic globals for the calendar tests.
const NAMES: [(&str, f32); 6] = [
    (clock::GAME_YEAR, 2053.0),
    (clock::GAME_MONTH, 4.0),
    (clock::GAME_DAY, 13.0),
    (clock::GAME_HOUR, 6.0),
    (clock::GAME_DAYS_PASSED, 1.0),
    (clock::TIME_SCALE, 17.0),
];
const HOUR: FormId = FormId(0x733);
const OTHER: FormId = FormId(0x900);

fn forms() -> FormStore {
    let mut f = FormStore::default();
    for (i, (name, v)) in NAMES.into_iter().enumerate() {
        let id = FormId(0x730 + i as u32);
        f.edids.insert(name.to_ascii_lowercase(), id);
        f.globals.insert(id, v);
    }
    f.globals.insert(OTHER, 3.0);
    f
}

#[test]
fn the_clock_knows_its_globals_by_id() {
    let (f, placed) = (forms(), RefTable::default());
    let w = World::new(&f, &placed, SimConfig::default());
    for (i, (name, v)) in NAMES.into_iter().enumerate() {
        let id = FormId(0x730 + i as u32);
        assert_eq!(w.time_global_ids.named(name), Some(id), "{name}");
        assert_eq!(w.time_global(name).unwrap(), (id, v), "{name}");
    }
    assert_eq!(w.time_global_ids.named("PCVampire"), None);
}

#[test]
fn the_clock_reads_what_was_written_to_its_globals() {
    let (f, placed) = (forms(), RefTable::default());
    let mut w = World::new(&f, &placed, SimConfig::default());
    w.set_global(HOUR, 15.5).unwrap();
    w.set_global(FormId(0x730), 2054.0).unwrap();
    let c = w.calendar().unwrap();
    assert_eq!((c.year, c.month, c.day, c.hour, c.days_passed), (2054.0, 4.0, 13.0, 15.5, 1.0));
    w.advance_hours(10.0).unwrap();
    let c = w.calendar().unwrap();
    assert_eq!((c.day, c.hour), (14.0, 1.5));
    assert_eq!(w.global(HOUR).unwrap(), 1.5, "kept in the global itself");
    assert_eq!(w.time_scale(), Some(17.0));
}

#[test]
fn a_global_missing_from_the_plugins_is_still_said_to_be_missing() {
    let (mut f, placed) = (forms(), RefTable::default());
    f.edids.remove("gamemonth");
    // A form of the name that is no global.
    f.edids.insert("gameday".into(), FormId(0x901));
    let w = World::new(&f, &placed, SimConfig::default());
    assert_eq!(w.time_global_ids.month, None);
    assert_eq!(w.time_global_ids.day, None);
    assert!(matches!(w.time_global(clock::GAME_MONTH), Err(SimError::MissingGlobal(_))));
    assert!(matches!(w.time_global(clock::GAME_DAY), Err(SimError::MissingGlobal(_))));
    assert!(w.calendar().is_err());
}

#[test]
fn a_form_defined_in_the_run_can_take_a_name_over() {
    let (f, placed) = (forms(), RefTable::default());
    let w = World::new(&f, &placed, SimConfig::default());
    assert_eq!(w.calendar().unwrap().hour, 6.0);
    let form = |edid: &str| BaseForm { id: OTHER, sig: *b"GLOB", edid: Some(edid.into()), name: None, script: None, prompt: None, voice_filter: false, data: BaseData::Activator };
    f.upsert_runtime_base(form("GameHour"));
    assert_eq!(w.calendar().unwrap().hour, 3.0, "the name is the new form's now");
    let made_then = World::new(&f, &placed, SimConfig::default());
    assert_eq!(made_then.calendar().unwrap().hour, 3.0);
    f.remove_runtime_base(OTHER);
    assert_eq!(w.calendar().unwrap().hour, 6.0, "and the plugins' again");
    assert_eq!(made_then.calendar().unwrap().hour, 6.0, "also in a world made meanwhile");
}
