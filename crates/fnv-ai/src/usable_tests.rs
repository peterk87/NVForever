//! A sandbox that looks through the furniture and idle markers only (`usable.rs`) against one
//! that looks through everything in its cells: the same choices, the same random numbers.

use super::*;
use crate::furniture::Eligibility;
use fnv_esm::{LoadOrder, Schema};
use fnv_game::package::{furniture, IdleCollection, PackageType};
use fnv_game::{game::GameConfig, GameData};
use fnv_nav::record::{NavMeshRecord, Triangle};
use fnv_nav::Space;
use fnv_script::FunctionTable;
use fnv_sim::{FormStore, RefTable, SimConfig, World};
use std::path::Path;

const HOUSE: FormId = FormId(0x800);
const LAND: FormId = FormId(0x801);
const PACKAGE: FormId = FormId(0x802);
const ACTOR: FormId = FormId(0x803);
/// The cells round (0, 0) of `LAND`, in the grid's order.
const FIELDS: u32 = 0x810;
const STATIC: FormId = FormId(0x820);
const CHAIR: FormId = FormId(0x821);
const BED: FormId = FormId(0x822);
const MARKER: FormId = FormId(0x823);
const OBJECTS: u32 = 0x1000;

/// Nine by nine squares of side 100 round the origin of `space`.
fn floor(form_id: u32) -> NavMeshRecord {
    const N: isize = 9;
    let vid = |i: isize, j: isize| (j * (N + 1) + i) as u16;
    let tri = |i: isize, j: isize, h: isize| if i < 0 || j < 0 || i >= N || j >= N { -1 } else { ((j * N + i) * 2 + h) as i16 };
    let vertices = (0..=N).flat_map(|j| (0..=N).map(move |i| [i as f32 * 100.0 - 450.0, j as f32 * 100.0 - 450.0, 0.0])).collect();
    let mut triangles = Vec::new();
    for (j, i) in (0..N).flat_map(|j| (0..N).map(move |i| (j, i))) {
        let (a, b, c, d) = (vid(i, j), vid(i + 1, j), vid(i + 1, j + 1), vid(i, j + 1));
        triangles.push(Triangle { v: [a, b, c], edges: [tri(i, j - 1, 1), tri(i + 1, j, 1), tri(i, j, 1)], flags: 0, cover: 0 });
        triangles.push(Triangle { v: [a, c, d], edges: [tri(i, j, 0), tri(i, j + 1, 0), tri(i - 1, j, 0)], flags: 0, cover: 0 });
    }
    NavMeshRecord { form_id, vertices, triangles, ..Default::default() }
}

struct Draw(u32);

impl Draw {
    fn to(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) % n
    }
}

/// A house and nine fields full of things, one in six of them furniture or an idle marker;
/// some a floor up, some the sandbox is to leave alone, some created at run time.
fn with_places(seed: u32, test: impl FnOnce(&mut Game, &NavGraph, &mut Draw)) {
    let mut draw = Draw(seed);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let functions = root.join("schemas/script/functions.json");
    let schema = Schema::load_dir(root.join("schemas/fnv")).unwrap();
    let order = LoadOrder::new(&[]).unwrap();
    let mut refs = RefTable::default();
    let fields = (0..9).map(|i| ((i / 3 - 1, i % 3 - 1), FormId(FIELDS + i as u32)));
    refs.world_grid.insert(LAND, fields.clone().collect());
    let mut next = OBJECTS;
    for (cell, corner) in std::iter::once((HOUSE, None)).chain(fields.map(|(at, c)| (c, Some(at)))) {
        for _ in 0..120 {
            let base = [STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, STATIC, CHAIR, BED, MARKER][draw.to(18) as usize];
            let mut place = |lo: i32, across: u32| (lo + draw.to(across) as i32) as f32;
            let mut pos = match corner {
                None => [place(-400, 800), place(-400, 800), 0.0],
                Some((x, y)) => [place(x * 4096, 4096), place(y * 4096, 4096), 0.0],
            };
            if draw.to(5) == 0 {
                pos[2] = 300.0;
            }
            let mut p = floors_tests::placed(FormId(next), base, pos);
            (p.cell, p.stored_in, p.ignored_by_sandbox) = (Some(cell), Some(cell), draw.to(8) == 0);
            refs.by_cell.entry(cell).or_default().push(p.id);
            refs.refs.insert(p.id, p);
            next += 1;
        }
    }
    let mut data = GameData::build(&order, &schema, FunctionTable::load(&functions).unwrap(),
        &serde_json::from_slice(&std::fs::read(&functions).unwrap()).unwrap(), &refs);
    data.furniture.insert(BED, furniture::SLEEP);
    data.furniture.insert(CHAIR, furniture::SIT);
    data.idle_markers.insert(MARKER, IdleCollection { timer: 10.0, ..Default::default() });
    let mut forms = FormStore::default();
    for (base, sig) in [(STATIC, b"STAT"), (CHAIR, b"FURN"), (BED, b"FURN"), (MARKER, b"IDLM")] {
        forms.sigs.insert(base, *sig);
    }
    let mut game = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    for i in 0..20 {
        game.world.place(CHAIR, Some([HOUSE, FormId(FIELDS + 4)][i % 2]), [10.0 * i as f32, 0.0, 0.0], [0.0; 3], 1).unwrap();
    }
    let (house, field) = (floor(1), floor(2));
    let nav = NavGraph::assemble(&[(&house, Some(HOUSE.0), Some(Space::Interior(HOUSE.0))), (&field, Some(FIELDS + 4), Some(Space::World(LAND.0)))]);
    test(&mut game, &nav, &mut draw);
}

#[test]
fn choices_from_the_usable_pieces_are_the_choices_from_everything() {
    let mut kinds = std::collections::BTreeMap::<&str, u32>::new();
    let mut counts = usable::Counts::default();
    for seed in 0..40 {
        with_places(seed, |game, nav, draw| {
            let inside = seed % 2 == 0;
            let at = Place { space: if inside { Space::Interior(HOUSE.0) } else { Space::World(LAND.0) }, pos: [0.0; 3] };
            let goal = if seed % 4 == 0 { Goal::Inside { space: at.space, at } } else { Goal::Near { place: at, radius: [300.0, 1000.0, 5000.0][seed as usize % 3], reference: None } };
            let def = PackageDef { ty: PackageType::Sandbox, ..Default::default() };
            let mut two = [true, false].map(|on| {
                let mut e = Eligibility::default();
                e.usable.on = Some(on);
                (Sandbox::start(game, ACTOR, PACKAGE, &def, &goal, at), e)
            });
            for (s, _) in &mut two {
                // No calendar in this world: the hour reads as 12.
                s.sleep = (11.0, if seed % 5 == 0 { 2.0 } else { 0.0 });
                s.meals = [(11.0, if seed % 7 == 0 { 2.0 } else { 0.0 }); 3];
            }
            for step in 0..60 {
                let any = |draw: &mut Draw| FormId(OBJECTS + draw.to(1200));
                for _ in 0..30 {
                    let (r, on) = (any(draw), draw.to(3) > 0);
                    game.world.set_enabled(r, on).unwrap();
                }
                let mut held = Held::default();
                for _ in 0..60 {
                    held.add(any(draw), FormId(0x900));
                }
                let from = Place { pos: [draw.to(600) as f32 - 300.0, draw.to(600) as f32 - 300.0, 0.0], ..if step % 20 == 19 { Place { space: Space::Interior(0x999), ..at } } else { at } };
                let seen = two.each_ref().map(|(s, e)| s.objects(game, &held, e, from));
                let of_use: Vec<_> = seen[1].iter().filter(|o| game.world.placed.get(o.0).is_some_and(|p| p.base != STATIC)).copied().collect();
                assert_eq!(seen[0], of_use, "seed {seed}, step {step}: the pieces and their order");
                let next = two.each_mut().map(|(s, e)| s.next(game, nav, &held, ACTOR, from, e));
                assert_eq!(next[0], next[1], "seed {seed}, step {step}");
                *kinds.entry(match next[0].doing {
                    Doing::Standing => "standing",
                    Doing::Wandering => "wandering",
                    Doing::Sitting(_) => "sitting",
                    Doing::AtIdleMarker(_) => "at an idle marker",
                    Doing::Sleeping(_) => "sleeping",
                    Doing::Eating(_) => "eating",
                }).or_default() += 1;
                let failed = draw.to(4) == 0;
                for ((s, _), c) in two.iter_mut().zip(&next) {
                    if failed {
                        s.failed(game, c);
                    } else {
                        s.begin(game, c);
                    }
                }
                assert_eq!(two[0].0.schedule(), two[1].0.schedule(), "seed {seed}, step {step}: the random numbers");
                game.time += f64::from(draw.to(90));
            }
            let looked: usize = two[0].1.usable.cells_known().iter().sum();
            counts.looked += looked as u64;
            counts.of += 120 * two[0].1.usable.cells_known().len() as u64;
        });
    }
    println!("{kinds:?}, {counts:?}");
    assert_eq!(kinds.len(), 6, "{kinds:?}");
    assert!(counts.looked * 4 < counts.of, "{counts:?}");
}

/// Another game's tables are read afresh.
#[test]
fn another_games_pieces_are_its_own() {
    let e = Eligibility::default();
    let mut seen = Vec::new();
    for seed in [1, 2] {
        with_places(seed, |game, _, _| {
            let pieces = e.usable.of(game, HOUSE);
            let all = game.world.placed.by_cell[&HOUSE].iter().filter(|r| game.world.placed.get(**r).unwrap().base != STATIC).copied().collect::<Vec<_>>();
            assert_eq!(*pieces, *all);
            assert!(e.usable.of(game, FormId(0x9999)).is_empty(), "no such cell");
            seen.push(all);
        });
    }
    assert_ne!(seen[0], seen[1]);
}
