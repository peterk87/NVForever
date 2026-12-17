//! The actors of the masters that blow up on death (`Game::blows_up_on_death`, #8149,
//! docs/spec-notes/turret-death.md) are the turrets and nothing else. Needs the game data,
//! which is never in the repository: set `FNVLAB_DATA_DIR` (the parity lab's `data_dir`) to
//! the game's `Data` folder. Without it, or without the ten masters there, the test prints
//! why it was skipped and passes.

use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_game::game::{Game, GameConfig};
use fnv_game::GameData;
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use serde_json::Value as Json;
use std::collections::BTreeSet;
use std::path::Path;

const MASTERS: [&str; 10] = [
    "FalloutNV.esm",
    "DeadMoney.esm",
    "HonestHearts.esm",
    "OldWorldBlues.esm",
    "LonesomeRoad.esm",
    "GunRunnersArsenal.esm",
    "ClassicPack.esm",
    "MercenaryPack.esm",
    "TribalPack.esm",
    "CaravanPack.esm",
];

/// Every placed actor of the masters that blows up on death has a base whose Editor ID
/// names a turret, and HELIOS One's ceiling turret is one of them [hypothesis under test:
/// the Immobile robots that carry a weapon are the turrets].
#[test]
fn the_masters_actors_that_blow_up_are_turrets() {
    let Some(dir) = nvf_test_data::data_dir_with(&MASTERS) else { return };
    let plugins: Vec<Plugin> = MASTERS.iter().map(|m| Plugin::open(dir.join(m)).unwrap()).collect();
    let lo = LoadOrder::new(&plugins).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let schema = Schema::load_dir(root.join("schemas/fnv")).unwrap();
    let fp = root.join("schemas/script/functions.json");
    let j: Json = serde_json::from_str(&std::fs::read_to_string(&fp).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, FunctionTable::load(&fp).unwrap(), &j, &refs);
    let world = World::new(&forms, &refs, SimConfig::default());
    let mut g = Game::new(&data, world, GameConfig::default());
    g.new_game();

    let placed: Vec<FormId> = refs.refs.keys().copied().collect();
    let bases: BTreeSet<String> = placed.into_iter().filter(|&r| g.blows_up_on_death(r)).map(|r| data.name(refs.refs[&r].base)).collect();
    println!("{} bases blow up on death: {bases:?}", bases.len());
    let others: Vec<&String> = bases.iter().filter(|b| !b.to_ascii_lowercase().contains("turret")).collect();
    assert!(others.is_empty(), "not turrets: {others:?}");
    let helios = refs.by_edid("VHeliosTurret2REF").expect("HELIOS One's ceiling turret");
    assert!(g.blows_up_on_death(helios), "HELIOS One's ceiling turret");
}
