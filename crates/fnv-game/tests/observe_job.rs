//! An AI observer session job of the original game run in NVForever
//! (`fnv_game::observe_job`, #8759), no game data: the job is the one
//! tools/capture/observe_fixture.py writes with the observer's own generator
//! (tools/capture/tests/test_observe_fixture.py keeps the committed file in step), on a
//! synthetic plugin with a cell and two actors.

use crate::common::*;
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_game::game::{Game, GameConfig};
use fnv_game::observe_job::SessionJob;
use fnv_game::GameData;
use fnv_script::vm::XVal;
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use serde_json::Value as Json;

const JOB: &str = include_str!("data/observe_fixture.steps.json");

const CELL: u32 = 0x200;
const NPC_BASE: u32 = 0x800;
const NPC_A: FormId = FormId(0x300);
const NPC_B: FormId = FormId(0x301);

fn npc(fid: u32, edid: &str) -> Vec<u8> {
    let mut acbs = Vec::with_capacity(24);
    acbs.extend(0u32.to_le_bytes());
    acbs.extend(50u16.to_le_bytes());
    acbs.extend(0u16.to_le_bytes());
    acbs.extend(5u16.to_le_bytes());
    acbs.extend(1u16.to_le_bytes());
    acbs.extend(20u16.to_le_bytes());
    acbs.extend(100u16.to_le_bytes());
    acbs.extend(0f32.to_le_bytes());
    acbs.extend(0i16.to_le_bytes());
    acbs.extend(0u16.to_le_bytes());
    let mut aidt = vec![0u8; 20];
    aidt[1] = 2;
    aidt[2] = 50;
    aidt[3] = 50;
    let subs = vec![
        sub(b"EDID", z(edid)),
        sub(b"FULL", z(edid)),
        sub(b"ACBS", acbs),
        sub(b"DATA", [50i32.to_le_bytes().to_vec(), vec![5; 7]].concat()),
        sub(b"AIDT", aidt),
    ];
    record(b"NPC_", 0, fid, &subs)
}

fn placed(fid: FormId, base: u32, x: f32) -> Vec<u8> {
    let data = [x, 0.0, 0.0, 0.0, 0.0, 1.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    record(b"ACHR", 0, fid.0, &[sub(b"NAME", base.to_le_bytes().to_vec()), sub(b"DATA", data)])
}

fn plugin_bytes() -> Vec<u8> {
    let refs = [placed(NPC_A, NPC_BASE, 100.0), placed(NPC_B, NPC_BASE, 250.0)].concat();
    let cell = record(b"CELL", 0, CELL, &[sub(b"EDID", z("ObserveJobCell"))]);
    let cells = [cell, group(CELL.to_le_bytes(), 6, &group(CELL.to_le_bytes(), 9, &refs))].concat();
    // The clock globals the job's header, `remember` and `until` scripts read.
    let glob = |fid: u32, edid: &str, v: f32| record(b"GLOB", 0, fid, &[sub(b"EDID", z(edid)), sub(b"FNAM", vec![b'f']), sub(b"FLTV", v.to_le_bytes().to_vec())]);
    let globs = [glob(0x900, "GameYear", 2281.0), glob(0x901, "GameMonth", 10.0), glob(0x902, "GameDay", 19.0), glob(0x903, "GameHour", 8.0), glob(0x904, "TimeScale", 30.0), glob(0x905, "GameDaysPassed", 1.0)].concat();
    [tes4(), top(b"GLOB", &globs), top(b"NPC_", &npc(NPC_BASE, "ObserveJobNpc")), top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &cells)))].concat()
}

struct Fixture {
    data: GameData,
    forms: FormStore,
    refs: RefTable,
}

fn fixture() -> Fixture {
    let plugins = vec![Plugin::parse(&plugin_bytes(), "ObserveJob.esm".into()).unwrap()];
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
    g
}

/// Runs the job to its end, one job tick and one game frame a loop, as the engine does.
/// `each` is called after every loop with the loop's number (to stage an event).
fn run(g: &mut Game<'_>, each: &mut dyn FnMut(&mut Game<'_>, u32)) -> (Vec<Json>, Vec<String>) {
    let mut job = SessionJob::parse(JOB).expect("the committed job parses");
    let mut lines = Vec::new();
    let mut console = Vec::new();
    for n in 0..5000 {
        let mut on_console = |g: &mut Game<'_>, line: &str| {
            console.push(line.to_string());
            // `coc`, as the engine's console does it: the player is in the cell.
            if line.eq_ignore_ascii_case("coc ObserveJobCell") {
                g.world.get(FormId::PLAYER_REF).expect("the player").cell = Some(FormId(CELL));
                g.player_entered(Some(FormId(CELL)));
            }
            Ok(())
        };
        lines.extend(job.tick(g, &mut on_console));
        if job.finished() {
            break;
        }
        // A frame of 1/60 s: the clock (the engine's own step) and the game's frame.
        g.world.advance_real_seconds(1.0 / 60.0).expect("the clock advances");
        g.tick();
        each(g, n);
    }
    assert!(job.finished(), "the job did not end in 5000 loops; last lines: {:?}", &lines[lines.len().saturating_sub(3)..]);
    (lines, console)
}

fn of_kind<'l>(lines: &'l [Json], kind: &str) -> Vec<&'l Json> {
    lines.iter().filter(|l| l["kind"] == kind).collect()
}

/// A subject's fields by name: the parts' `|`-joined texts split and zipped with the names
/// the `observing` line gives (`fields.parts`: per part, [name, kind] pairs), as
/// observe.py's `decode_subject` reads them.
fn subject(observing: &Json, parts: &Json) -> std::collections::BTreeMap<String, String> {
    let names = observing["fields"]["parts"].as_array().unwrap_or_else(|| panic!("no fields.parts in {observing}"));
    let mut out = std::collections::BTreeMap::new();
    for (part, part_names) in parts.as_array().unwrap().iter().zip(names) {
        let values: Vec<&str> = part.as_str().unwrap_or_else(|| panic!("a part that is not text: {part}")).split('|').collect();
        let part_names = part_names.as_array().unwrap();
        assert_eq!(values.len(), part_names.len(), "a part has one value per field: {part} against {part_names:?}");
        for (n, v) in part_names.iter().zip(values) {
            out.insert(n[0].as_str().unwrap().to_string(), v.to_string());
        }
    }
    out
}

#[test]
fn an_observer_session_job_runs_to_its_end_with_the_plugins_lines() {
    let f = fixture();
    let mut g = game(&f);
    let (lines, console) = run(&mut g, &mut |_, _| {});
    // For a look with the observer's own reader: NVF_OBSERVE_TEST_OUT=<file> keeps the
    // lines (`python tools/capture/observe.py report <file> --text`).
    if let Some(out) = std::env::var_os("NVF_OBSERVE_TEST_OUT") {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(out, text).expect("NVF_OBSERVE_TEST_OUT is writable");
    }

    assert_eq!(lines[0]["kind"], "host", "the first line says which game ran the job");
    assert_eq!(lines[0]["game"], "nvforever");
    assert_eq!(lines[1]["kind"], "start");
    assert_eq!(lines.last().unwrap()["kind"], "end");
    assert!(of_kind(&lines, "error").is_empty(), "no step failed: {:?}", of_kind(&lines, "error"));
    assert_eq!(console, ["coc ObserveJobCell"], "the job's console line reached the caller's console");

    // The load order as observe.py reads it: the plugin's index under its name.
    let mods: Vec<&Json> = of_kind(&lines, "result").into_iter().filter(|l| l["label"] == "__modindex__").collect();
    assert_eq!(mods.len(), 1);
    assert_eq!((mods[0]["field"].as_str(), mods[0]["value"].as_f64()), (Some("ObserveJob.esm"), Some(0.0)));

    assert_eq!(of_kind(&lines, "remembered").len(), 1, "t0 was remembered for the until script");
    let observing = of_kind(&lines, "observing");
    assert_eq!(observing.len(), 1);
    let observed = of_kind(&lines, "observed");
    assert_eq!(observed[0]["reason"], "until", "the observation ended on its game time, not on the sample cap");

    let samples = of_kind(&lines, "sample");
    assert!(samples.len() >= 2, "more than one sample in 0.02 game hours: {}", samples.len());
    assert_eq!(samples.len() as u64, observed[0]["samples"].as_u64().unwrap());
    for s in &samples {
        assert_eq!(s["errors"], 0, "every probe compiled and ran: {}", s["first_error"]);
    }
    // Game time moves from sample to sample (header: days, hour, ...).
    let head = observing[0]["fields"]["header"].as_array().unwrap();
    let days = head.iter().position(|n| n[0] == "days").expect("the header has days");
    let (first, last) = (samples[0]["header"][days].as_f64().unwrap(), samples[samples.len() - 1]["header"][days].as_f64().unwrap());
    assert!(last > first, "GameDaysPassed advanced: {first} to {last}");

    // Both tracked actors answer every sample, by their FormIDs, where the plugin places them.
    let tracked = samples[0]["groups"]["tracked"].as_array().expect("the tracked group");
    assert_eq!(tracked.len(), 2);
    let a = subject(observing[0], &tracked[0]);
    let b = subject(observing[0], &tracked[1]);
    assert_eq!((a["id"].as_str(), b["id"].as_str()), ("00000300", "00000301"));
    assert_eq!(a["base"], "00000800");
    assert_eq!(a["cell"], "00000200");
    assert_eq!((a["x"].as_str(), b["x"].as_str()), ("100", "250"), "positions through `$`");
    assert_eq!(a["dead"], "0");
    // The nearby scan finds the same two (the cell the job's coc entered).
    let near = samples[0]["groups"]["nearby"].as_array().expect("the nearby group");
    let ids: std::collections::BTreeSet<String> = near.iter().map(|p| subject(observing[0], p)["id"].clone()).collect();
    assert!(ids.contains("00000300") && ids.contains("00000301"), "the scan of the loaded cell finds both actors: {ids:?}");
}

#[test]
fn an_event_is_probed_when_it_is_raised_and_written_before_the_next_sample() {
    let f = fixture();
    let mut g = game(&f);
    let mut raised = false;
    let (lines, _) = run(&mut g, &mut |g, _| {
        // Once the observation listens: B hits A (the handlers' arguments: target, attacker).
        if !raised && g.handled("onhit") {
            raised = true;
            g.dispatch_event("OnHit", vec![XVal::Ref(NPC_A.0), XVal::Ref(NPC_B.0)], Some(NPC_A));
        }
    });
    assert!(raised, "the observe step listened for OnHit");
    let events = of_kind(&lines, "event");
    assert_eq!(events.len(), 1, "one event heard: {events:?}");
    assert_eq!(events[0]["name"], "OnHit");
    let v: Vec<&str> = events[0]["value"].as_str().expect("the probe's text").split('|').collect();
    assert_eq!(&v[..2], ["00000300", "00000301"], "target and attacker as the probe writes them");
    assert_eq!(v.len(), 7, "target, attacker, days, hour, health, knocked, dead");
    assert_eq!(v[6], "0", "the target is alive when it is hit");
    assert!(of_kind(&lines, "events_lost").is_empty());
    // After the job the game listens for nothing.
    assert!(!g.handled("onhit"));
}
