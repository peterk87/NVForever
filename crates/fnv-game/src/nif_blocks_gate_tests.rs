//! The load order's answer to "do scripts use NIF block functions?"
//! (`GameData::scripts_use_nif_blocks`, `SceneMirror::tells_created_trees`, #5247): set
//! when the game is made, before any script runs.

use super::*;
use crate::data::{Compiled, GameData};
use crate::game::{Game, GameConfig};
use fnv_esm::{LoadOrder, Schema};
use fnv_script::ir::{FuncId, XAssign, XCall, XExpr};
use fnv_script::{Block, FunctionTable, Program, ScriptKind, ScriptUnit, Stmt, UnitOwner, VarLetter, VarRef, VarSlot};
use fnv_sim::{FormStore, RefTable, SimConfig, World};

fn catalogue() -> (std::path::PathBuf, FunctionTable) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/script/functions.json");
    let table = FunctionTable::load(&path).unwrap();
    (path, table)
}

fn empty_game() -> (GameData, FormStore, RefTable) {
    let plugins: &[fnv_esm::Plugin] = &[];
    let lo = LoadOrder::new(plugins).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let (path, table) = catalogue();
    let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, table, &catalog, &refs);
    (data, forms, refs)
}

fn call(name: &str, args: Vec<XExpr>) -> XExpr {
    XExpr::Call { call: XCall { on: None, func: FuncId::Name(name.into()), args } }
}

fn var() -> XExpr {
    XExpr::Var { var: VarRef { on: None, var: VarSlot::Local { letter: VarLetter::Float, index: 1 } }, form: false }
}

/// `let a := <value>` in a GameMode block.
fn program_letting(value: XExpr) -> Program {
    let stmt = Stmt::Let { expr: XExpr::Assign { op: XAssign::Set, target: Box::new(var()), value: Box::new(value) } };
    Program { script_name: true, blocks: vec![Block { event: crate::game::event::GAME_MODE, params: None, body: vec![stmt] }], top: Vec::new() }
}

/// `let a := GetChildBlocks "Bip01 Head"` inside a lambda's body, inside a While loop.
fn nif_program() -> Program {
    let inner = program_letting(call("GetChildBlocks", vec![XExpr::Str { s: "Bip01 Head".into() }]));
    let lambda = XExpr::Lambda { params: Vec::new(), body: inner.blocks[0].body.clone(), value: None, index: 0 };
    let looped = Stmt::While { cond: XExpr::Num { value: 0.0, text: "0".into() }, body: vec![Stmt::Let { expr: XExpr::Assign { op: XAssign::Set, target: Box::new(var()), value: Box::new(lambda) } }] };
    Program { script_name: true, blocks: vec![Block { event: crate::game::event::GAME_MODE, params: None, body: vec![looped] }], top: Vec::new() }
}

/// Extender calls that ask nothing of a tree.
fn plain_program() -> Program {
    program_letting(call("GetModIndex", vec![call("GetNumericINISetting", vec![XExpr::Str { s: "fFoo:General".into() }])]))
}

fn compiled(program: Program) -> Compiled {
    let unit = ScriptUnit {
        plugin: "Test.esp".into(),
        owner: UnitOwner::Other { sig: "SCPT".into(), form: 0, ordinal: 0 },
        kind: ScriptKind::Object,
        header: Default::default(),
        variables: Vec::new(),
        refs: Vec::new(),
        has_scda: true,
        bytes: Vec::new(),
        source: None,
    };
    Compiled::new(unit, program, 0)
}

#[test]
fn every_nif_block_function_is_a_catalogued_name() {
    let (_, table) = catalogue();
    for n in NIF_BLOCK_FUNCTIONS {
        assert_eq!(*n, n.to_ascii_lowercase(), "lower case: {n}");
        assert!(table.unnumbered.contains_key(*n) || table.by_name(n).is_some(), "{n} is not in the catalogue");
    }
}

#[test]
fn runtime_units_reuse_the_catalogue_and_notice_a_replacement() {
    let (_, mut plain) = catalogue();
    let (&op, f) = plain.functions.iter_mut().next().unwrap();
    f.name = "PlainFunction".into();
    f.aliases.clear();
    let mut other = plain.clone();
    other.functions.get_mut(&op).unwrap().aliases.push("gEtChIlDbLoCkS".into());
    let numbered = program_letting(XExpr::Call {
        call: XCall { on: None, func: FuncId::Opcode(op), args: Vec::new() },
    });
    let mut slot = None;
    for (table, expected) in [(&plain, false), (&other, true), (&plain, false)] {
        assert_eq!(NifCallFinder::runtime(&mut slot, table, &numbered), expected);
        assert!(!NifCallFinder::runtime(&mut slot, table, &plain_program()));
        assert!(NifCallFinder::runtime(&mut slot, table, &nif_program()));
    }
}

#[test]
fn finder_reaches_calls_in_loops_lambdas_and_aliases() {
    let (_, table) = catalogue();
    let finder = NifCallFinder::new(&table);
    assert!(finder.program(&nif_program()));
    assert!(!finder.program(&plain_program()));
    assert!(!finder.program(&Program::default()));
    // The catalogue's alias of GetNifBlockTranslation.
    assert!(finder.program(&program_letting(call("GetNifTrans", vec![XExpr::Str { s: "Bip01 Head".into() }]))));
    // A call as another call's argument, and on a calling reference expression.
    assert!(finder.program(&program_letting(call("Ar_Size", vec![call("getnibound", Vec::new())]))));
    let on = XExpr::Call { call: XCall { on: Some(Box::new(call("GetSelf", Vec::new()))), func: FuncId::Name("ModelHasBlock".into()), args: Vec::new() } };
    assert!(finder.program(&program_letting(on)));
    // A result script's top statements.
    let result = Program { top: program_letting(call("SetNifBlockScale", Vec::new())).blocks.remove(0).body, ..Default::default() };
    assert!(finder.program(&result));
}

#[test]
fn load_order_with_a_nif_block_script_tells_created_trees_before_any_script_runs() {
    let (mut data, forms, refs) = empty_game();
    data.units.push(compiled(plain_program()));
    data.units.push(compiled(nif_program()));
    assert!(data.scripts_use_nif_blocks());
    let g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    // No script has run, nothing is watched: the engine still walks created trees.
    assert!(g.scene.tells_created_trees());
    assert_eq!(g.scene.watched().count(), 0);
}

#[test]
fn load_order_without_one_keeps_created_trees_closed_until_a_runtime_unit_uses_one() {
    let (mut data, forms, refs) = empty_game();
    data.units.push(compiled(plain_program()));
    assert!(!data.scripts_use_nif_blocks());
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    assert!(!g.scene.tells_created_trees());
    // The engine's startup watch of the player does not open it.
    g.scene.watch(fnv_sim::FormId::PLAYER_REF);
    assert!(!g.scene.tells_created_trees());
    // Nor does an engine-side question about one tree (FireWeapon's ProjectileNode).
    let _ = g.scene.node_now(fnv_sim::FormId(0xFF00_0001), "ProjectileNode");
    assert!(!g.scene.tells_created_trees());
    // A plain unit compiled at run time leaves it closed; one calling a NIF block
    // function (a Script Runner file, CompileScript, the console) opens it.
    g.note_runtime_unit(&compiled(plain_program()));
    assert!(!g.scene.tells_created_trees());
    g.note_runtime_unit(&compiled(nif_program()));
    assert!(g.scene.tells_created_trees());
}

#[test]
fn rebuilding_tree_reuses_nodes_with_one_load_and_preserves_identity_rules() {
    let mut scene = SceneMirror::default();
    let r = FormId::PLAYER_REF;
    scene.use_separate_player_models();
    scene.track_code_mod_transitions(true);
    let third = (r, ModelView::ThirdPerson);
    let first = (r, ModelView::FirstPerson);
    scene.rebuild_tree_for(r, ModelView::Reference, |nodes| {
        assert!(nodes.is_empty());
        nodes.push(SceneNode {
            name: "head".to_owned(), parent: None, translation: [0.0; 3], rotation: [0.0; 3],
            scale: 1.0, flags: 0, material: None, info: Some(Box::default()),
        });
        Some(7)
    });
    assert_eq!(scene.take_code_mod_transitions(), vec![(r, true)]);
    assert_eq!(scene.identified[&third], Some(7));
    let old = scene.trees[&third].as_ptr();
    scene.rebuild_tree_for(r, ModelView::FirstPerson, |nodes| {
        assert!(nodes.is_empty());
        Some(9)
    });
    assert_eq!(scene.take_code_mod_transitions(), vec![(r, true)]);
    scene.rebuild_tree_for(r, ModelView::ThirdPerson, |nodes| {
        assert_eq!(nodes.as_ptr(), old);
        assert_eq!(nodes[0].name, "head");
        nodes[0].name = "new".to_owned();
        Some(11)
    });
    assert_eq!(scene.trees[&third][0].name, "new");
    assert_eq!(scene.identified[&third], Some(11));
    scene.rebuild_tree_for(r, ModelView::Reference, |nodes| {
        nodes.clear();
        None
    });
    assert!(scene.trees[&third].is_empty());
    assert!(!scene.identified.contains_key(&third));
    assert_eq!(scene.identified[&first], Some(9));
    assert!(scene.take_code_mod_transitions().is_empty());
}
