use fnv_sim::form::FormSet;
use crate::common::{group, record, sub, tes4, top, z};
use crate::data::GameData;
use crate::game::{Game, GameConfig};
use fnv_esm::{LoadOrder, Plugin, Schema};
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};
use std::collections::BTreeSet;

fn empty_game() -> (GameData, FormStore, RefTable) {
    let plugins: &[fnv_esm::Plugin] = &[];
    let lo = LoadOrder::new(plugins).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let data = GameData::build(&lo, &schema, FunctionTable::load(&path).unwrap(), &catalog, &refs);
    (data, forms, refs)
}

#[test]
fn an_untemplated_actor_is_its_own_source_until_overlaid() {
    use crate::data::ActorDef;

    let (mut data, forms, refs) = empty_game();
    let direct = FormId(0x301);
    let parent = FormId(0x302);
    let child = FormId(0x303);
    let npc = || ActorDef { sig: *b"NPC_", ..Default::default() };
    data.actors.insert(direct, npc());
    data.actors.insert(parent, npc());
    data.actors.insert(child, ActorDef { template: Some(parent), template_base: true, ..npc() });
    let resolve = |g: &Game, base| {
        let select = |d: &ActorDef| d.template_base;
        let found = g.template_source(base, A1, select).unwrap().0;
        assert_eq!(g.template_source_id(base, A1, select), Some(found));
        assert_eq!(g.runtime_template_source_id(base, g.pick_seed(A1), g.leveled_at(A1), select), Some(found));
        found
    };
    {
        let g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
        assert!(data.untemplated_actor(direct).is_some());
        assert!(data.untemplated_actor(child).is_none());
        assert!(data.untemplated_actor(THING).is_none());
        assert_eq!(resolve(&g, direct), direct);
        assert_eq!(resolve(&g, child), parent);
    }
    data.upsert_runtime_form_meta(direct, *b"NPC_", None, None, Some(ActorDef { template: Some(parent), template_base: true, ..npc() }));
    assert!(data.untemplated_actor(direct).is_none());
    let g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    assert_eq!(resolve(&g, direct), parent);
}

#[test]
fn extra_index_tracks_sparse_flags_across_cold_build_and_live_mutations() {
    let (data, forms, refs) = empty_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let a = FormId(0x0000_6001);
    let b = FormId(0x0000_6002);
    let c = FormId(0x0000_6003);

    // Pre-populate before lazy index initialization.
    g.extra.entry(a).or_default().teammate = true;
    g.extra.entry(a).or_default().marked_for_delete = true;
    g.extra.entry(b).or_default().burning = Some(5.0);

    assert_eq!(g.teammates_indexed(), vec![a]);
    assert_eq!(*g.marked_for_delete_refs(), [a].into());
    assert!(g.extra.index.initialized);
    assert!(g.extra.index.burning.contains(&b));

    // Live mutations after initialization stay synchronized.
    g.extra.entry(c).or_default().teammate = true;
    assert_eq!(g.teammates_indexed(), vec![a, c]);

    g.extra.entry(a).or_default().teammate = false;
    assert_eq!(g.teammates_indexed(), vec![c]);

    let mut seen = 0;
    assert_eq!(g.marked_for_delete_since(&mut seen).cloned(), Some([a].into()));
    assert_eq!(g.marked_for_delete_since(&mut seen), None);
    g.extra.entry(c).or_default().marked_for_delete = true;
    assert_eq!(*g.marked_for_delete_refs(), [a, c].into());
    assert_eq!(g.marked_for_delete_since(&mut seen).cloned(), Some([a, c].into()));
    g.extra.entry(c).or_default().dead = false;
    assert_eq!(g.marked_for_delete_since(&mut seen), None);

    g.extra.entry(b).or_default().burning = None;
    g.extra.refresh_index();
    assert!(g.extra.index.burning.is_empty());

    g.extra.get_mut(&c).unwrap().av_damage.insert(crate::actor_values::FATIGUE, 30.0);
    g.tick_knockouts(0.25);
    assert!(g.extra.get(&c).unwrap().av_damage[&crate::actor_values::FATIGUE] < 30.0);

    g.extra.remove(&c);
    assert!(g.teammates_indexed().is_empty());
    assert_eq!(*g.marked_for_delete_refs(), [a].into());
    assert!(g.extra.index.fatigue_damaged.is_empty());

    g.extra.values_mut().for_each(|e| e.marked_for_delete = false);
    assert!(g.marked_for_delete_refs().is_empty());
    assert!(g.marked_for_delete_since(&mut seen).is_some_and(BTreeSet::is_empty));

    // Knockouts & concussions stay fast when sparse sets are empty.
    assert!(g.tick_knockouts(0.016).is_empty());
    g.tick_concussions();
    assert!(g.destruction_tick(0.016).is_empty());
}

/// Who is on what furniture is the same from the index, with writes it has not seen yet,
/// and from every record, through 4,000 steps of actors sitting down, getting up and going.
#[test]
fn who_is_on_furniture_is_the_same_from_the_index_and_from_every_record() {
    use crate::game::FurnitureUse;
    let (data, forms, refs) = placed_actors_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let mut x = 7u32;
    let mut below = |n: u32| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 16) % n
    };
    let (mut seated, mut pending, mut cold) = (0, 0, 0);
    for step in 0..4000 {
        let r = FormId(0x7000 + below(40));
        match below(12) {
            0..=3 => {
                let seat = FurnitureUse { reference: FormId(0x9000 + below(6)), marker_id: 1, state: 2 + below(3) as u8 };
                g.set_furniture_use(r, Some(seat));
            }
            4 | 5 => g.set_furniture_use(r, None),
            6 => {
                g.extra.remove(&r);
            }
            7 => g.extra.entry(r).or_default().dead = true,
            8 if below(8) == 0 => g.extra.values_mut().for_each(|_| {}),
            9 if below(40) == 0 => g.stand_everyone_up(),
            10 => g.extra.refresh_index(),
            _ => {}
        }
        let all: Vec<_> = g.extra.iter().filter_map(|(r, e)| Some((*r, e.furniture?))).collect();
        assert_eq!(g.extra.on_furniture().collect::<Vec<_>>(), all, "step {step}");
        let seat = FormId(0x9000 + below(6));
        assert_eq!(g.furniture_used_by_other(r, seat), all.iter().any(|(who, u)| *who != r && u.reference == seat), "step {step}");
        seated += all.len();
        pending += usize::from(!g.extra.dirty_refs().is_empty() && g.extra.index.initialized);
        cold += usize::from(!g.extra.index.initialized);
    }
    assert!(seated > 4000 && pending > 1000 && cold > 100, "{seated} seated, {pending} pending, {cold} without an index");
}

/// `Game::followers_of` with the index cold (the full walk of every `RefExtra`) and with
/// it up (the actors filed by package plus the references written since the refresh).
fn followers_both_ways(g: &mut Game, leader: FormId) -> Vec<FormId> {
    // A pending write must be seen before the refresh ...
    let pending = g.followers_of(leader);
    g.extra.refresh_index();
    assert!(g.extra.index.initialized);
    let indexed = g.followers_of(leader);
    // ... and after it.
    assert_eq!(pending, indexed, "pending writes and the refreshed index disagree");
    // `values_mut` takes the index down: the full walk.
    g.extra.values_mut().for_each(|_| {});
    assert!(!g.extra.index.initialized);
    let walked = g.followers_of(leader);
    assert_eq!(indexed, walked, "the index and the full walk disagree");
    g.extra.refresh_index();
    walked
}

/// `Game::teammates` the same two ways.
fn teammates_both_ways(g: &mut Game) -> Vec<FormId> {
    let pending = g.teammates();
    g.extra.refresh_index();
    let indexed = g.teammates();
    assert_eq!(pending, indexed, "pending writes and the refreshed index disagree");
    g.extra.values_mut().for_each(|_| {});
    let walked = g.teammates();
    assert_eq!(indexed, walked, "the index and the full walk disagree");
    g.extra.refresh_index();
    walked
}

/// GetFollowers and GetTeammates read the lazy `ExtraIndex` and give what the full walk
/// gives, in the same order, while packages, deaths, presence, removals and package
/// changes by script come and go [observed: 2026-12-12, the script profiler,
/// `getfollowers` 80 to 90 µs and `getteammates` 90 µs a call on a 244-plugin load order].
#[test]
fn followers_and_teammates_from_the_index_match_the_full_walk() {
    use crate::data::ActorDef;
    use crate::package::{PackageDef, PackageType, Target, TargetKind};

    let player = FormId::PLAYER_REF;
    let to_player = Some(Target { kind: TargetKind::Reference(Some(player)), count_distance: 0 });
    let (mut data, mut forms, refs) = empty_game();
    let cell = FormId(0x9001);
    let follow = FormId(0x9002);
    let wander = FormId(0x9003);
    let accompany = FormId(0x9004);
    let base = FormId(0x9005);
    data.package_defs.insert(follow, PackageDef { ty: PackageType::Follow, target: to_player, ..PackageDef::default() });
    data.package_defs.insert(wander, PackageDef { ty: PackageType::Wander, ..PackageDef::default() });
    data.package_defs.insert(accompany, PackageDef { ty: PackageType::Accompany, target: to_player, ..PackageDef::default() });
    data.actors.insert(base, ActorDef::default());
    data.sigs.insert(base, *b"NPC_");
    forms.sigs.insert(base, *b"NPC_");
    // A script's change of the Wander package into a Follow package (`package_overrides`).
    let wander_follows = PackageDef { ty: PackageType::Follow, target: to_player, ..PackageDef::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.loaded_cells.insert(cell);
    let [a, b, c, d, e] = std::array::from_fn::<_, 5, _>(|_| g.create_at(base, Some(cell), [0.0; 3], [0.0; 3]).unwrap());
    let mut sorted = vec![a, b, c, d, e];
    sorted.sort_unstable();
    assert_eq!(sorted, vec![a, b, c, d, e], "created in FormID order");

    // Before the index is ever built: the full walk.
    g.extra.entry(a).or_default().current_package = Some(follow);
    g.extra.entry(b).or_default().current_package = Some(wander);
    g.extra.entry(c).or_default().current_package = Some(accompany);
    g.extra.entry(d).or_default().current_package = Some(follow);
    g.extra.entry(d).or_default().dead = true;
    assert!(!g.extra.index.initialized);
    assert_eq!(g.followers_of(player), vec![a, c]);
    assert_eq!(followers_both_ways(&mut g, player), vec![a, c]);
    assert_eq!(g.extra.index.by_package[&follow].iter().copied().collect::<Vec<_>>(), vec![a, d]);
    assert_eq!(g.extra.index.package_of.get(&b), Some(&wander));
    // Nobody follows another leader.
    assert!(followers_both_ways(&mut g, a).is_empty());

    // A package chosen after the refresh counts at once, and is filed again.
    g.extra.entry(b).or_default().current_package = Some(follow);
    assert_eq!(followers_both_ways(&mut g, player), vec![a, b, c]);
    assert!(!g.extra.index.by_package.contains_key(&wander), "an empty package's list goes");
    assert_eq!(g.extra.index.package_of.get(&b), Some(&follow));

    // A package let go of leaves the index; the dead one comes back to life.
    g.extra.get_mut(&a).unwrap().current_package = None;
    g.extra.get_mut(&d).unwrap().dead = false;
    assert_eq!(followers_both_ways(&mut g, player), vec![b, c, d]);
    assert_eq!(g.extra.index.package_of.get(&a), None);

    // A package whose definition a script turned into a Follow package: read now.
    g.extra.entry(e).or_default().current_package = Some(wander);
    assert_eq!(followers_both_ways(&mut g, player), vec![b, c, d]);
    g.package_overrides.insert(wander, &wander_follows);
    assert_eq!(followers_both_ways(&mut g, player), vec![b, c, d, e]);
    g.package_overrides.remove(&wander);

    // A disabled actor is not present; a removed one has no package.
    g.world.set_enabled(c, false).unwrap();
    g.extra.remove(&d);
    assert_eq!(followers_both_ways(&mut g, player), vec![b]);
    assert_eq!(g.extra.index.package_of.get(&d), None);

    // GetTeammates: the flag, a death, a mod companion with and without a `RefExtra`.
    assert!(teammates_both_ways(&mut g).is_empty());
    g.extra.entry(a).or_default().teammate = true;
    g.extra.entry(c).or_default().teammate = true;
    g.extra.entry(c).or_default().dead = true;
    assert_eq!(teammates_both_ways(&mut g), vec![a]);
    g.companions.mod_companions.insert(b, Default::default());
    g.companions.mod_companions.insert(FormId(0x9100), Default::default());
    g.companions.mod_companions.insert(player, Default::default());
    let mut want = vec![a, b, FormId(0x9100)];
    want.sort_unstable();
    assert_eq!(teammates_both_ways(&mut g), want, "in FormID order");
    g.extra.get_mut(&a).unwrap().teammate = false;
    g.extra.entry(b).or_default().dead = true;
    assert_eq!(teammates_both_ways(&mut g), vec![FormId(0x9100)]);
}

/// The destroyed and the damaged references from the index match the walk of every
/// `RefExtra`: with a write the index has not taken yet, after it has, and with the index
/// down.
#[test]
fn destroyed_and_damaged_refs_from_the_index_match_the_full_walk() {
    

    fn both_ways(g: &mut Game, want: &[FormId]) {
        fn check(g: &Game, want: &FormSet, how: &str) {
            assert_eq!(&*g.destroyed_refs(), want, "{how}");
            let mut damaged: Vec<_> = g.damaged_refs().collect();
            damaged.sort_unstable();
            let mut want: Vec<_> = want.iter().copied().collect();
            want.sort_unstable();
            assert_eq!(damaged, want, "{how}, each once");
        }
        let want: FormSet = want.iter().copied().collect();
        check(g, &want, "a pending write");
        g.extra.refresh_index();
        assert!(g.extra.index.initialized);
        check(g, &want, "the refreshed index");
        g.extra.values_mut().for_each(|_| {});
        assert!(!g.extra.index.initialized);
        check(g, &want, "the full walk");
        g.extra.refresh_index();
    }
    // Destroyed and damaged go together here.
    fn set(e: &mut crate::game::RefExtra, on: bool) {
        e.destroyed = on;
        e.damage = on.then(Default::default);
    }

    let (data, forms, refs) = empty_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let [a, b, c] = [0x6001, 0x6002, 0x6003].map(FormId);
    both_ways(&mut g, &[]);
    set(g.extra.entry(a).or_default(), true);
    g.extra.entry(b).or_default().teammate = true;
    both_ways(&mut g, &[a]);
    set(g.extra.entry(c).or_default(), true);
    both_ways(&mut g, &[a, c]);
    set(g.extra.get_mut(&a).unwrap(), false);
    both_ways(&mut g, &[c]);
    g.extra.remove(&c);
    both_ways(&mut g, &[]);
    g.extra.values_mut().for_each(|e| set(e, true));
    both_ways(&mut g, &[a, b]);
}

#[test]
fn newly_eligible_actors_choose_at_the_next_periodic_scan_in_form_id_order() {
    use crate::{data::ActorDef, package::PackageDef, trace::EventKind};

    let (mut data, mut forms, refs) = empty_game();
    let cell = FormId(0x8001);
    let package = FormId(0x8002);
    let base = FormId(0x8003);
    data.package_defs.insert(package, PackageDef::default());
    data.actors.insert(base, ActorDef { packages: vec![package], ..Default::default() });
    data.sigs.insert(base, *b"NPC_");
    forms.sigs.insert(base, *b"NPC_");
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.loaded_cells.insert(cell);
    g.time = 1.0;
    g.tick_packages();
    assert_eq!(g.package_scan_due, 11.0);

    let actors = std::array::from_fn::<_, 4, _>(|_| g.create_at(base, Some(cell), [0.0; 3], [0.0; 3]).unwrap());
    let [_, enabled, resurrected, unpaused] = actors;
    g.world.set_enabled(enabled, false).unwrap();
    g.extra.entry(resurrected).or_default().dead = true;
    g.extra.entry(unpaused).or_default().ai_off = true;

    g.time = 5.0;
    crate::functions::refs::enable_ref(&mut g, enabled, false).unwrap();
    g.resurrect(resurrected, false);
    g.extra.entry(unpaused).or_default().ai_off = false;
    let chosen = |g: &Game| {
        g.events
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::PackageChosen { actor, package: Some(p) } if p == package => Some(actor),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    g.tick_packages();
    assert!(chosen(&g).is_empty());
    assert_eq!(g.package_scan_due, 11.0);

    g.time = 11.0;
    g.tick_packages();
    assert_eq!(chosen(&g), actors);
}

/// The turn `Game::tick_packages` gives an actor first seen at `now` (its phase of the interval).
fn first_turn(a: FormId, now: f64, interval: f64) -> f64 {
    now + interval * ((a.0.wrapping_mul(2_654_435_761) >> 22) as f64 / 1024.0)
}

#[test]
fn a_scan_stores_a_turn_only_for_the_actors_that_chose() {
    use crate::{data::ActorDef, package::PackageDef};

    let (mut data, mut forms, refs) = empty_game();
    let cell = FormId(0x8001);
    let package = FormId(0x8002);
    let base = FormId(0x8003);
    data.package_defs.insert(package, PackageDef::default());
    data.actors.insert(base, ActorDef { packages: vec![package], ..Default::default() });
    data.sigs.insert(base, *b"NPC_");
    forms.sigs.insert(base, *b"NPC_");
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.loaded_cells.insert(cell);
    let actors = std::array::from_fn::<_, 4, _>(|_| g.create_at(base, Some(cell), [0.0; 3], [0.0; 3]).unwrap());
    let turns = |g: &Game| actors.map(|a| g.extra.get(&a).and_then(|e| e.package_due));

    // First sight: each chooses and gets its turn.
    g.time = 1.0;
    g.tick_packages();
    let first = actors.map(|a| first_turn(a, 1.0, 10.0));
    assert_eq!(turns(&g), first.map(Some));
    assert!(first.iter().all(|t| *t > 1.5), "the test's actors all wait past the next scan: {first:?}");
    let earliest = first.iter().copied().fold(f64::INFINITY, f64::min);
    assert_eq!(g.package_scan_due, earliest);

    // A scan in which nobody's turn has come (the loaded cells changed, `Game::set_loaded`):
    // the turns stand and nothing is queued for the index. Queries keyed on
    // `extra.rev` must still see the change, as before.
    g.extra.refresh_index();
    let rev = g.extra.rev();
    let events = g.events.len();
    g.package_scan_due = 0.0;
    g.time = 1.25;
    g.tick_packages();
    assert_ne!(g.extra.rev(), rev);
    let rev = g.extra.rev();
    assert!(g.extra.dirty_refs().is_empty());
    assert_eq!(turns(&g), first.map(Some));
    assert_eq!(g.events.len(), events);
    assert_eq!(g.package_scan_due, earliest);

    // The earliest actor's turn: it alone chooses, and its next turn is stored.
    g.time = earliest;
    g.tick_packages();
    assert_ne!(g.extra.rev(), rev);
    let after = first.map(|t| if t == earliest { t + 10.0 } else { t });
    assert_eq!(turns(&g), after.map(Some));
    // Only the one that chose is queued for the index.
    for (a, t) in actors.into_iter().zip(first) {
        assert_eq!(g.extra.dirty_refs().contains(&a), t == earliest, "{a}");
    }
    let next = after.iter().copied().fold(f64::INFINITY, f64::min);
    assert_eq!(g.package_scan_due, next.max(earliest + 0.25));

    // A turn missed by more than an interval keeps the actor's phase, as before.
    g.time = earliest + 25.0;
    g.tick_packages();
    let late = after.map(|t| t + 10.0 * ((earliest + 25.0 - t) / 10.0).floor().max(0.0) + 10.0);
    assert_eq!(turns(&g), late.map(Some));
}

const SCAN_NPC: FormId = FormId(0x406);
const SCAN_ACTI: FormId = FormId(0x400);
const SCAN_CELL_A: FormId = FormId(0x200);
const SCAN_CELL_B: FormId = FormId(0x201);
const A1: FormId = FormId(0x501);
const A2: FormId = FormId(0x502);
const THING: FormId = FormId(0x503);
const B1: FormId = FormId(0x511);
const B2: FormId = FormId(0x512);
const B3: FormId = FormId(0x513);
const SCAN_PACKAGE: FormId = FormId(0x8002);

/// Two interior cells of placed actors (`A*`, `B*`) and a thing that is no actor.
fn placed_actors_game() -> (GameData, FormStore, RefTable) {
    use crate::package::PackageDef;

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = Schema::load_dir(root.join("fnv")).unwrap();
    let path = root.join("script/functions.json");
    let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let placed = |sig: &[u8; 4], id: FormId, base: FormId| {
        let data: Vec<u8> = [0.0f32; 6].iter().flat_map(|v| v.to_le_bytes()).collect();
        record(sig, 0, id.0, &[sub(b"NAME", base.0.to_le_bytes().to_vec()), sub(b"DATA", data)])
    };
    let cell = |id: FormId, edid: &str, refs: &[u8]| {
        [record(b"CELL", 0, id.0, &[sub(b"EDID", z(edid)), sub(b"DATA", vec![1])]), group(id.0.to_le_bytes(), 6, &group(id.0.to_le_bytes(), 8, refs))].concat()
    };
    let cell_a = cell(SCAN_CELL_A, "ScanCellA", &[placed(b"ACHR", A1, SCAN_NPC), placed(b"ACHR", A2, SCAN_NPC), placed(b"REFR", THING, SCAN_ACTI)].concat());
    let cell_b = cell(SCAN_CELL_B, "ScanCellB", &[placed(b"ACHR", B1, SCAN_NPC), placed(b"ACHR", B2, SCAN_NPC), placed(b"ACHR", B3, SCAN_NPC)].concat());
    let npcs = [
        record(b"NPC_", 0, FormId::PLAYER_BASE.0, &[sub(b"EDID", z("Player"))]),
        record(b"NPC_", 0, SCAN_NPC.0, &[sub(b"EDID", z("ScanNpc")), sub(b"ACBS", vec![0; 24])]),
    ]
    .concat();
    let bytes = [
        tes4(),
        top(b"ACTI", &record(b"ACTI", 0, SCAN_ACTI.0, &[sub(b"EDID", z("ScanActi"))])),
        top(b"NPC_", &npcs),
        top(b"CELL", &group(0i32.to_le_bytes(), 2, &group(0i32.to_le_bytes(), 3, &[cell_a, cell_b].concat()))),
    ]
    .concat();
    let plugins = vec![Plugin::parse(&bytes, "test.esm".into()).unwrap()];
    let lo = LoadOrder::new(&plugins).unwrap();
    let forms = FormStore::build(&lo, &schema);
    let refs = RefTable::build(&lo, &schema);
    let mut data = GameData::build(&lo, &schema, FunctionTable::load(&path).unwrap(), &catalog, &refs);
    data.package_defs.insert(SCAN_PACKAGE, PackageDef::default());
    data.actors.entry(SCAN_NPC).or_default().packages = vec![SCAN_PACKAGE];
    (data, forms, refs)
}

/// `Game::package_actors` by its definition, read from the world and the extras alone:
/// the actors in loaded cells and those with a current package.
fn package_actors_by_definition(g: &Game) -> BTreeSet<FormId> {
    [A1, A2, B1, B2, B3]
        .into_iter()
        .filter(|a| g.cell_of(*a).is_some_and(|c| g.loaded_cells.contains(&c)) || g.extra.get(a).is_some_and(|e| e.current_package.is_some()))
        .collect()
}

/// The set is right whether the index is behind the extras (the extras are read) or up to
/// date (the index answers), and the index lists exactly the references with a package.
fn check_package_actors(g: &mut Game, at: &str) {
    let expected = package_actors_by_definition(g);
    assert_eq!(g.package_actors(), expected, "{at}: as the extras stand");
    g.extra.refresh_index();
    let packaged: std::collections::BTreeMap<FormId, bool> = g.extra.iter()
        .filter_map(|(&r, e)| e.current_package.map(|_| (r, e.npc_weapon_mods_rolled))).collect();
    assert_eq!(g.extra.packaged_refs(), Some(&packaged), "{at}: the index");
    assert_eq!(g.package_actors(), expected, "{at}: with the index up to date");
}

/// A quarter-second walk through 15 s of periodic scans with the set of package actors
/// changing under it; every scan's choices, turns and next scan, as text.
fn package_scan_trace(fixture: &(GameData, FormStore, RefTable), cached: bool) -> Vec<String> {
    use crate::trace::EventKind;

    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&fixture.0, World::new(&fixture.1, &fixture.2, SimConfig::default()), cfg);
    g.script_cache_enabled = Some(cached);
    g.loaded_cells.insert(SCAN_CELL_A);
    // Out of the loaded cells: B1 runs a package, B2 too but is dead, B3 has extras and no
    // package. THING has a package and is no actor.
    g.extra.entry(B1).or_default().current_package = Some(SCAN_PACKAGE);
    g.extra.entry(B2).or_default().current_package = Some(SCAN_PACKAGE);
    g.extra.entry(B2).or_default().dead = true;
    g.extra.entry(B3).or_default().teammate = true;
    g.extra.entry(THING).or_default().current_package = Some(SCAN_PACKAGE);
    check_package_actors(&mut g, "start");
    assert_eq!(g.package_actors(), BTreeSet::from([A1, A2, B1, B2]));

    let mut trace = Vec::new();
    let mut events = 0;
    g.time = 1.0;
    for step in 0..=60 {
        match step {
            // A script's EvaluatePackage on an actor out of the loaded cells: it joins.
            5 => {
                g.evaluate_package(B3);
            }
            // B1 lets its package go: it leaves.
            12 => g.set_package(B1, None),
            // B2's extras go altogether.
            20 => {
                g.extra.remove(&B2);
            }
            // A write through every entry leaves the index to be built again.
            25 => g.extra.values_mut().for_each(|e| e.package_reached = false),
            // The other cell loads (`Game::set_loaded` asks for a scan at once).
            30 => {
                g.loaded_cells.insert(SCAN_CELL_B);
                g.package_scan_due = 0.0;
            }
            // The first cell unloads: its actors go on choosing, as they run a package.
            40 => {
                g.loaded_cells.remove(&SCAN_CELL_A);
                g.package_scan_due = 0.0;
            }
            45 => g.extra.entry(A1).or_default().dead = true,
            _ => {}
        }
        check_package_actors(&mut g, &format!("step {step}, before the scan"));
        g.tick_packages();
        let chosen: Vec<String> = g.events[events..]
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::PackageChosen { actor, package } => Some(format!("{actor}>{package:?}")),
                _ => None,
            })
            .collect();
        events = g.events.len();
        let turns: Vec<String> = [A1, A2, B1, B2, B3, THING].iter().map(|a| format!("{:?}", g.extra.get(a).map(|e| (e.current_package, e.package_due.map(f64::to_bits), e.dead)))).collect();
        trace.push(format!("step {step} t {} next scan {:#x} actors {:?} chosen {chosen:?} turns {turns:?}", g.time, g.package_scan_due.to_bits(), g.package_actors()));
        check_package_actors(&mut g, &format!("step {step}, after the scan"));
        g.time += 0.25;
    }
    trace
}

#[test]
fn companions_cross_before_nearby_followers_in_each_groups_form_order() {
    use crate::package::{PackageDef, PackageType, Target, TargetKind};
    let (mut data, forms, refs) = placed_actors_game();
    let (follow, accompany, wait) = (FormId(0x8003), FormId(0x8004), FormId(0x8005));
    for (id, ty) in [(follow, PackageType::Follow), (accompany, PackageType::Accompany), (wait, PackageType::Guard)] {
        let target = Some(Target { kind: TargetKind::Reference(Some(FormId::PLAYER_REF)), count_distance: 0 });
        data.package_defs.insert(id, PackageDef { ty, target, ..Default::default() });
    }
    for cached in [true, false] {
        let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
        g.script_cache_enabled = Some(cached);
        g.world.get(FormId::PLAYER_REF).unwrap().cell = Some(SCAN_CELL_B);
        // In the original cell, distance does not matter. B3 is in another
        // interior. An arbitrary ref with a package is a candidate too.
        g.world.get(A1).unwrap().pos = [5000.0, 0.0, 0.0];
        for (r, p) in [(A1, follow), (A2, accompany), (THING, follow), (B1, SCAN_PACKAGE), (B2, wait), (B3, follow)] {
            g.extra.entry(r).or_default().current_package = Some(p);
        }
        g.extra.refresh_index();
        for r in [B1, B2] {
            g.extra.entry(r).or_default().teammate = true;
        }
        let who = g.bring_teammates(Some((Some(SCAN_CELL_A), [0.0; 3])));
        assert_eq!(who, vec![B1, A1, A2, THING]);
        assert!(who.iter().all(|&a| g.world.peek(a).unwrap().cell == Some(SCAN_CELL_B)));
    }
}

#[test]
fn the_periodic_scan_is_the_same_with_and_without_the_package_index() {
    let fixture = placed_actors_game();
    let cached = package_scan_trace(&fixture, true);
    let uncached = package_scan_trace(&fixture, false);
    for (c, u) in cached.iter().zip(&uncached) {
        assert_eq!(c, u);
    }
    assert_eq!(cached.len(), uncached.len());
    // The walk did what it is there to check: every live actor chose, more than once.
    for a in [A1, A2, B1, B2, B3] {
        let n = cached.iter().filter(|l| l.contains(&format!("{a}>"))).count();
        assert!(n >= 1, "{a} chose {n} time(s)");
    }
    assert!(!cached.iter().any(|l| l.contains(&format!("{THING}>"))), "a thing that is no actor never chooses");
}

#[test]
fn outfit_skips_dressed_placed_actors_but_keeps_dynamic_and_host_touches() {
    let (data, forms, refs) = placed_actors_game();
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.loaded_cells.insert(SCAN_CELL_A);
    let created = g.create_at(SCAN_NPC, Some(SCAN_CELL_A), [0.0; 3], [0.0; 3]).unwrap();
    let actors = [A1, A2, created];
    for a in actors {
        g.world.get(a).unwrap().outfitted = true;
        g.extra.entry(a).or_default().package_due = Some(5.0);
    }
    assert_eq!(g.package_actors(), BTreeSet::from(actors));

    // A single-player scan must still reclassify a created reference whose base
    // may have changed since its last mutable access.
    assert!(!g.world.tracking());
    let _ = g.world.take_touched_refs();
    let before = g.extra.rev();
    g.time = 1.0;
    g.tick_packages();
    assert_eq!(g.world.take_touched_refs(), BTreeSet::from([created]));
    assert_ne!(g.extra.rev(), before);
    assert_eq!(actors.map(|a| g.extra[&a].package_due), [Some(5.0); 3]);

    // A co-op host keeps the complete stream of touched references.
    g.world.set_tracking(true);
    let _ = g.world.take_touched();
    g.package_scan_due = 0.0;
    g.tick_packages();
    assert_eq!(g.world.take_touched(), BTreeSet::from(actors));
    g.world.set_tracking(false);

    // The newly arrived actor is still dressed, a dead one is still left out.
    g.world.get(A1).unwrap().outfitted = false;
    g.world.get(A2).unwrap().outfitted = false;
    g.extra.entry(A2).or_default().dead = true;
    let _ = g.world.take_touched_refs();
    g.package_scan_due = 0.0;
    g.tick_packages();
    assert_eq!(g.world.take_touched_refs(), BTreeSet::from([A1, created]));
}

#[test]
fn load_outfits_preserve_package_scope_host_touches_and_mod_rolls() {
    let (data, forms, refs) = placed_actors_game();
    for cached in [true, false] {
        let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
        g.script_cache_enabled = Some(cached);
        g.loaded_cells.insert(SCAN_CELL_A);
        let created = g.create_at(SCAN_NPC, Some(SCAN_CELL_A), [0.0; 3], [0.0; 3]).unwrap();
        for a in [A1, A2, created] {
            g.world.get(a).unwrap().outfitted = true;
        }
        // A2 has left its authored cell but runs a package. B1 is an unloaded
        // corpse. The dirty index lost B2 and gained B1 since the last scan.
        g.world.get(A2).unwrap().cell = Some(SCAN_CELL_B);
        for a in [A2, B2, THING] {
            g.extra.entry(a).or_default().current_package = Some(SCAN_PACKAGE);
        }
        g.extra.refresh_index();
        g.extra.remove(&B2);
        g.extra.entry(B1).or_default().current_package = Some(SCAN_PACKAGE);
        g.extra.entry(B1).or_default().dead = true;
        g.extra.entry(A1).or_default().package_due = Some(99.0);
        g.package_scan_due = 17.0;
        let rev = g.extra.rev();
        let _ = g.world.take_touched_refs();
        g.outfit_loaded_actors();
        assert_eq!(g.world.take_touched_refs(), BTreeSet::from([B1, created]));
        assert_eq!(g.extra.rev(), rev);
        assert_eq!(g.extra[&A1].package_due, Some(99.0));
        assert_eq!(g.package_scan_due, 17.0);
        assert!(g.world.peek(B2).is_none() && g.world.peek(THING).is_none());

        g.world.set_tracking(true);
        g.outfit_loaded_actors();
        assert_eq!(g.world.take_touched(), BTreeSet::from([A1, A2, B1, created]));
        g.world.set_tracking(false);
        // Even dressed placements still get their first weapon-mod roll.
        g.tweaks.npc_weapon_mods = true;
        g.outfit_loaded_actors();
        assert!(g.extra[&A1].npc_weapon_mods_rolled);
    }
}

#[test]
fn package_outfit_filter_only_removes_proven_noops() {
    use crate::data::{ActorDef, LeveledActorDef};

    let (mut data, forms, mut refs) = placed_actors_game();
    let (creature, leveled) = (FormId(0x9001), FormId(0x9002));
    data.actors.insert(creature, ActorDef { sig: *b"CREA", template: Some(SCAN_NPC), template_base: true, ..Default::default() });
    data.leveled_actors.insert(leveled, LeveledActorDef { entries: vec![(1, SCAN_NPC)], ..Default::default() });
    let candidates = |g: &Game| g.package_actor_list_if(|r, rolled| g.needs_package_outfit(r, rolled));
    for fast in [false, true] {
        if fast {
            refs.build_fast_index();
        }
        for cached in [true, false] {
            let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
            g.script_cache_enabled = Some(cached);
            g.tweaks.npc_weapon_mods = true;
            g.loaded_cells.insert(SCAN_CELL_A);
            let created = g.create_at(SCAN_NPC, Some(SCAN_CELL_A), [0.0; 3], [0.0; 3]).unwrap();
            // A1 is loaded and also runs a package. B1's live base is a creature
            // despite its ACHR placement, B2 already rolled, B3 resolves via a
            // list. THING is no ACHR/ACRE even with an NPC base and a package.
            for a in [A1, A2, B1, B2, B3, THING, created] {
                g.world.get(a).unwrap().outfitted = true;
                g.extra.entry(a).or_default().current_package = Some(SCAN_PACKAGE);
            }
            g.world.get(B1).unwrap().base = creature;
            g.world.get(B3).unwrap().base = leveled;
            g.world.get(THING).unwrap().base = SCAN_NPC;
            for a in [A1, B2, created] {
                g.extra.entry(a).or_default().npc_weapon_mods_rolled = true;
            }
            g.extra.entry(B2).or_default().dead = true;
            let all = vec![A1, A2, B1, B2, B3, created];
            assert_eq!(candidates(&g), [A1, A2, B3, created]);
            g.extra.refresh_index();
            assert_eq!(candidates(&g), [A1, A2, B3, created]);
            g.world.set_tracking(true);
            assert_eq!(candidates(&g), all);
            g.world.set_tracking(false);
            g.tweaks.npc_weapon_mods = false;
            assert_eq!(candidates(&g), [A1, A2, created]);
            g.tweaks.npc_weapon_mods = true;

            // An inventory reset can clear only the roll marker. A bulk update
            // can invalidate the index. Neither changes package membership.
            g.clear_npc_weapon_mods_roll(B2);
            assert_eq!(candidates(&g), [A1, A2, B2, B3, created]);
            g.extra.refresh_index();
            assert_eq!(candidates(&g), [A1, A2, B2, B3, created]);
            g.outfit_loaded_actors();
            assert!(!g.extra[&B1].npc_weapon_mods_rolled);
            assert!(g.extra[&B2].npc_weapon_mods_rolled);
            assert!(g.extra[&B3].npc_weapon_mods_rolled);
            assert!(!g.extra[&THING].npc_weapon_mods_rolled);
            g.extra.refresh_index();
            g.world.get(B1).unwrap().base = SCAN_NPC;
            assert_eq!(candidates(&g), [A1, A2, B1, created]);
            g.extra.values_mut().for_each(|e| e.npc_weapon_mods_rolled = false);
            assert_eq!(candidates(&g), all);
            g.outfit_loaded_actors();
            assert!(g.extra[&B1].npc_weapon_mods_rolled);
            g.world.get(B2).unwrap().outfitted = false;
            assert!(candidates(&g).contains(&B2));
        }
    }
}

#[test]
fn package_actor_index_reads_all_placements_and_rebuilds() {
    let (_, _, mut refs) = placed_actors_game();
    refs.by_cell.get_mut(&SCAN_CELL_A).unwrap().retain(|r| *r != A1);
    refs.refs.get_mut(&A2).unwrap().sig = *b"ACRE";
    let check = |refs: &RefTable| {
        for id in [A1, A2, THING, B1, B2, B3, FormId(0xdead)] {
            assert_eq!(refs.is_placed_actor(id), refs.get(id).is_some_and(|p| matches!(&p.sig, b"ACHR" | b"ACRE")));
        }
    };
    check(&refs);
    refs.build_fast_index();
    check(&refs);
    assert_eq!(refs.fast_actors_in_cell(SCAN_CELL_A), Some([A2].as_slice()));
    assert!(refs.is_placed_actor(A1));
    refs.refs.get_mut(&A2).unwrap().sig = *b"REFR";
    refs.refs.get_mut(&THING).unwrap().sig = *b"ACHR";
    refs.build_fast_index();
    check(&refs);
    assert_eq!(refs.fast_actors_in_cell(SCAN_CELL_A), Some([THING].as_slice()));
}

#[test]
fn waiting_package_keeps_its_turn_when_mod_eligibility_changes() {
    use crate::data::ActorDef;
    let (mut data, forms, refs) = placed_actors_game();
    let creature = FormId(0x9001);
    data.actors.insert(creature, ActorDef { sig: *b"CREA", ..Default::default() });
    let cfg = GameConfig { package_interval: Some(10.0), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.tweaks.npc_weapon_mods = true;
    let s = g.world.get(B1).unwrap();
    s.outfitted = true;
    s.base = creature;
    let e = g.extra.entry(B1).or_default();
    e.current_package = Some(SCAN_PACKAGE);
    e.package_due = Some(6.0);
    g.time = 1.0;
    for (base, rolled) in [(creature, false), (SCAN_NPC, true), (SCAN_NPC, true)] {
        g.world.get(B1).unwrap().base = base;
        g.package_scan_due = 0.0;
        let rev = g.extra.rev();
        g.tick_packages();
        assert_ne!(g.extra.rev(), rev);
        assert_eq!(g.extra[&B1].npc_weapon_mods_rolled, rolled);
        assert_eq!(g.extra[&B1].package_due, Some(6.0));
        assert_eq!(g.package_scan_due, 6.0);
    }
}

/// An actor a script created (PlaceAtMe) that runs a package stays in the periodic choice
/// once it is in an unloaded cell, as a placed actor does; one that runs none does not,
/// and a deleted one leaves it (#7046).
#[test]
fn unloaded_created_actors_running_a_package_stay_in_the_periodic_choice() {
    use crate::{data::ActorDef, package::PackageDef};

    let (mut data, mut forms, refs) = empty_game();
    let (cell, far) = (FormId(0x8001), FormId(0x8004));
    let package = FormId(0x8002);
    let base = FormId(0x8003);
    data.package_defs.insert(package, PackageDef::default());
    data.actors.insert(base, ActorDef { packages: vec![package], ..Default::default() });
    data.sigs.insert(base, *b"NPC_");
    forms.sigs.insert(base, *b"NPC_");
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.loaded_cells.insert(cell);
    let running = g.create_at(base, Some(far), [0.0; 3], [0.0; 3]).unwrap();
    let idle = g.create_at(base, Some(far), [0.0; 3], [0.0; 3]).unwrap();
    g.extra.entry(running).or_default().current_package = Some(package);

    let actors = g.package_actors();
    assert!(actors.contains(&running), "an unloaded created actor running a package");
    assert!(!actors.contains(&idle), "an unloaded created actor running none");

    g.world.set_deleted(running, true).unwrap();
    assert!(!g.package_actors().contains(&running), "a deleted created actor");
}

#[test]
fn package_door_list_keeps_live_locks_and_the_actors_current_cell() {
    use crate::package::{flags::*, PackageDef};
    let (mut data, forms, mut refs) = placed_actors_game();
    // Classification uses the placement's base and GameData's signature, even
    // if FormStore and live state say something else.
    data.sigs.insert(SCAN_ACTI, *b"DOOR");
    let unlock = FormId(0x8003);
    data.package_defs.insert(SCAN_PACKAGE, PackageDef { flags: LOCK_DOORS_AT_LOCATION, ..Default::default() });
    data.package_defs.insert(unlock, PackageDef { flags: UNLOCK_DOORS_AT_LOCATION, ..Default::default() });
    refs.build_fast_index();
    let run = |g: &mut Game, p| g.package_doors(A1, p, LOCK_DOORS_AT_LOCATION, UNLOCK_DOORS_AT_LOCATION);
    for cached in [false, true] {
        let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
        g.script_cache_enabled = Some(cached);
        assert_eq!(run(&mut g, unlock), 0); // No locks yet.
        assert!(g.world.peek(THING).is_none());
        g.world.lock(THING, Some(75)).unwrap();
        g.world.lock(A2, Some(25)).unwrap();
        g.world.get(A2).unwrap().base = SCAN_ACTI;
        g.world.get(THING).unwrap().base = SCAN_NPC;
        g.world.get(THING).unwrap().cell = Some(SCAN_CELL_B);
        // The authored cell, rather than the live door's cell, defines the list.
        assert_eq!(run(&mut g, unlock), 1);
        assert!(!g.world.lock_of(THING).unwrap().locked);
        assert!(g.world.lock_of(A2).unwrap().locked);
        assert_eq!(run(&mut g, unlock), 0);
        g.world.get(A1).unwrap().cell = Some(SCAN_CELL_B);
        assert_eq!(run(&mut g, SCAN_PACKAGE), 0);
        g.world.get(A1).unwrap().cell = Some(SCAN_CELL_A);
        assert_eq!(run(&mut g, SCAN_PACKAGE), 1);
        let lock = g.world.lock_of(THING).unwrap();
        assert_eq!((lock.level, lock.locked), (75, true));
        assert_eq!(g.package_door_notes, vec![(A1, unlock, false, 1), (A1, SCAN_PACKAGE, true, 1)]);
    }
}

#[test]
fn package_door_list_rechecks_both_immutable_sources_on_replacement() {
    use crate::package::flags::*;
    let (mut data, forms, refs) = placed_actors_game();
    let (mut other_data, _, mut other_refs) = placed_actors_game();
    data.sigs.insert(SCAN_ACTI, *b"DOOR");
    data.package_defs.get_mut(&SCAN_PACKAGE).unwrap().flags = UNLOCK_DOORS_AT_LOCATION;
    other_data.package_defs.get_mut(&SCAN_PACKAGE).unwrap().flags = UNLOCK_DOORS_AT_LOCATION;
    other_refs.by_cell.get_mut(&SCAN_CELL_A).unwrap().retain(|r| *r != THING);
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.script_cache_enabled = Some(true);
    let run = |g: &mut Game| g.package_doors(A1, SCAN_PACKAGE, LOCK_DOORS_AT_LOCATION, UNLOCK_DOORS_AT_LOCATION);
    g.world.lock(THING, None).unwrap();
    assert_eq!(run(&mut g), 1);
    g.world.lock(THING, None).unwrap();
    g.data = &other_data;
    assert_eq!(run(&mut g), 0);
    g.data = &data;
    assert_eq!(run(&mut g), 1);
    g.world.lock(THING, None).unwrap();
    g.world.placed = &other_refs;
    assert_eq!(run(&mut g), 0);
    g.world.placed = &refs;
    assert_eq!(run(&mut g), 1);
    assert_eq!(g.package_door_notes, vec![(A1, SCAN_PACKAGE, false, 1); 3]);
}

#[test]
fn package_door_list_resolves_the_partner_again_on_each_pass() {
    use crate::package::flags::*;
    let (mut data, mut forms, mut refs) = placed_actors_game();
    data.sigs.insert(SCAN_ACTI, *b"DOOR");
    forms.sigs.insert(SCAN_ACTI, *b"DOOR");
    data.package_defs.get_mut(&SCAN_PACKAGE).unwrap().flags = UNLOCK_DOORS_AT_LOCATION;
    refs.refs.get_mut(&THING).unwrap().teleport = Some(fnv_sim::refs::Teleport {
        door: B1, pos: [0.0; 3], rot: [0.0; 3], no_alarm: false,
    });
    refs.build_fast_index();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.script_cache_enabled = Some(true);
    let run = |g: &mut Game| g.package_doors(A1, SCAN_PACKAGE, LOCK_DOORS_AT_LOCATION, UNLOCK_DOORS_AT_LOCATION);
    assert_eq!(run(&mut g), 0);
    g.world.lock(B1, Some(75)).unwrap();
    assert_eq!(run(&mut g), 1);
    assert!(!g.world.lock_of(B1).unwrap().locked);
    g.world.lock(B1, None).unwrap();
    g.world.lock(THING, Some(25)).unwrap();
    assert_eq!(run(&mut g), 1);
    assert!(g.world.lock_of(B1).unwrap().locked);
    let own = g.world.lock_of(THING).unwrap();
    assert_eq!((own.level, own.locked), (25, false));
}

#[test]
fn package_door_list_respects_location_on_a_repeat_visit() {
    use crate::ai::AiPhase;
    use crate::package::{flags::UNLOCK_DOORS_AT_LOCATION, PackageDef};

    let (mut data, forms, mut refs) = placed_actors_game();
    data.sigs.insert(SCAN_ACTI, *b"DOOR");
    data.package_defs.insert(SCAN_PACKAGE, PackageDef { flags: UNLOCK_DOORS_AT_LOCATION, ..Default::default() });
    refs.build_fast_index();
    for cached in [false, true] {
        let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
        g.script_cache_enabled = Some(cached);
        g.world.lock(THING, Some(25)).unwrap();
        assert_eq!(g.package_location_doors(A1, SCAN_PACKAGE), 1);
        // Even a warm list must not apply the flag while the actor is travelling.
        g.world.lock(THING, Some(25)).unwrap();
        g.set_ai_phase(A1, Some(AiPhase::Travelling));
        assert_eq!(g.package_location_doors(A1, SCAN_PACKAGE), 0);
        assert!(g.world.lock_of(THING).unwrap().locked);
        g.set_ai_phase(A1, None);
        assert_eq!(g.package_location_doors(A1, SCAN_PACKAGE), 1);
        assert!(!g.world.lock_of(THING).unwrap().locked);
    }
}

/// The actors a periodic scan does something for, if all of them were due.
fn scanned(g: &Game) -> Vec<FormId> {
    g.package_scan_list().into_iter().filter(|&(r, unasked)| !unasked || g.package_scan_covers(r)).map(|(r, _)| r).collect()
}

#[test]
fn periodic_sources_follow_rolls_levels_lists_and_actor_overrides() {
    use crate::data::{ActorDef, LeveledActorDef};
    use fnv_script::vm::XVal;
    use fnv_sim::zones::LevelAt;

    let (mut data, forms, refs) = placed_actors_game();
    let list = FormId(0x724);
    let ordinary = FormId(0x725);
    let restricted = FormId(0x726);
    let npc = |no_low_level| ActorDef { sig: *b"NPC_", no_low_level, ..Default::default() };
    data.actors.insert(ordinary, npc(false));
    data.actors.insert(restricted, npc(true));
    let child = data.actors.get_mut(&SCAN_NPC).unwrap();
    child.template = Some(list);
    child.template_base = true;
    data.leveled_actors.insert(list, LeveledActorDef {
        entries: vec![(1, ordinary), (5, restricted)],
        counts: vec![1, 1],
        ..Default::default()
    });
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.script_cache_enabled = Some(true);
    g.loaded_cells.clear();
    g.extra.entry(B1).or_default().current_package = Some(SCAN_PACKAGE);
    fn agrees(g: &mut Game) -> bool {
        g.extra.refresh_index();
        let expected = g.package_actors();
        let first = scanned(g);
        assert_eq!(first, expected.into_iter().collect::<Vec<_>>());
        assert_eq!(scanned(g), first);
        first.contains(&B1)
    }
    g.world.set_level(B1, LevelAt::plain(1));
    assert!(agrees(&mut g));
    g.world.set_level(B1, LevelAt::plain(5));
    assert!(!agrees(&mut g));
    g.set_actor_base_flags(restricted, false, 0);
    assert!(agrees(&mut g));
    g.set_actor_base_flags(restricted, false, 1 << crate::actor_values::acbs::NO_LOW_LEVEL);
    assert!(!agrees(&mut g));
    g.world.set_level(B1, LevelAt { level: 5, all_levels: true });
    let mut results = BTreeSet::new();
    for roll in 0..64 {
        g.extra.entry(B1).or_default().rolls = roll;
        results.insert(agrees(&mut g));
    }
    assert_eq!(results.len(), 2);
    g.world.set_level(B1, LevelAt::plain(5));
    assert!(!agrees(&mut g));
    for chance in [100, 0] {
        crate::nvse_leveled::call(&mut g, "setchancenone", &[XVal::Ref(list.0), XVal::Num(f64::from(chance))]).unwrap().unwrap();
        assert_eq!(agrees(&mut g), chance == 100);
    }
    // Replace a runtime definition while the actor, list, seed and level stay the same.
    data.upsert_runtime_form_meta(SCAN_NPC, *b"NPC_", None, None, Some(ActorDef {
        template: Some(ordinary), template_base: true, ..npc(false)
    }));
    assert!(agrees(&mut g));
    g.world.unfix_level(B1);
    assert!(agrees(&mut g));
}

#[test]
fn periodic_sources_follow_actor_order_loaded_cells_and_changed_bases() {
    use crate::data::ActorDef;
    use fnv_sim::zones::LevelAt;

    let (mut data, forms, refs) = placed_actors_game();
    let restricted = FormId(0x727);
    data.actors.insert(restricted, ActorDef { sig: *b"NPC_", no_low_level: true, ..Default::default() });
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.script_cache_enabled = Some(true);
    g.loaded_cells.clear();
    for id in [A2, B1, B2, B3] {
        g.world.set_level(id, LevelAt::plain(1));
        g.extra.entry(id).or_default().current_package = Some(SCAN_PACKAGE);
    }
    g.extra.refresh_index();
    assert_eq!(scanned(&g), [A2, B1, B2, B3]);
    g.world.get(B1).unwrap().base = restricted;
    assert_eq!(scanned(&g), [A2, B2, B3]);
    g.extra.remove(&A2);
    g.extra.refresh_index();
    assert_eq!(scanned(&g), [B2, B3]);
    g.loaded_cells.insert(SCAN_CELL_B);
    assert_eq!(scanned(&g), [B1, B2, B3]);
    g.loaded_cells.clear();
    for i in 0..80 {
        g.world.set_level(FormId(0x3000 + i), LevelAt::plain(2));
    }
    assert_eq!(scanned(&g), [B2, B3]);
    g.script_cache_enabled = Some(false);
    assert_eq!(scanned(&g), [B2, B3]);
}

#[test]
fn periodic_sources_track_materialized_cells_and_replaced_tables() {
    use fnv_sim::zones::LevelAt;
    let (mut data, forms, refs) = placed_actors_game();
    let (other, _, _) = placed_actors_game();
    let no_refs = RefTable::default();
    data.actors.get_mut(&SCAN_NPC).unwrap().no_low_level = true;
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    g.script_cache_enabled = Some(true);
    g.loaded_cells.clear();
    g.world.set_level(B1, LevelAt::plain(4));
    g.extra.entry(B1).or_default().current_package = Some(SCAN_PACKAGE);
    g.extra.refresh_index();
    fn contains(g: &mut Game) -> bool {
        let live = g.package_actors();
        let current = scanned(g);
        assert_eq!(current, live.into_iter().collect::<Vec<_>>());
        assert_eq!(scanned(g), current);
        current.contains(&B1)
    }
    assert!(!contains(&mut g));
    // No materialized record, no revision change. Replacing immutable
    // sources can change both the definition and the placement.
    g.data = &other;
    assert!(contains(&mut g));
    g.world.placed = &no_refs;
    assert!(!contains(&mut g));
    g.world.placed = &refs;
    g.data = &data;
    assert!(!contains(&mut g));
    g.world.get(B1).unwrap().cell = None;
    assert!(contains(&mut g));
    g.world.get(B1).unwrap().cell = Some(SCAN_CELL_B);
    assert!(!contains(&mut g));
    g.loaded_cells.insert(SCAN_CELL_A);
    assert!(!contains(&mut g));
    g.world.get(B1).unwrap().cell = Some(SCAN_CELL_A);
    assert!(contains(&mut g));
    g.loaded_cells.clear();
    assert!(!contains(&mut g));
    let mut next = World::new(&forms, &refs, SimConfig::default());
    next.set_level(B1, LevelAt::plain(4));
    next.get(B1).unwrap().cell = None;
    g.world = next;
    assert!(contains(&mut g));
}
