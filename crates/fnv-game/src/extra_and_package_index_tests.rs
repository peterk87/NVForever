use crate::data::GameData;
use crate::game::{Game, GameConfig};
use fnv_esm::{LoadOrder, Schema};
use fnv_script::FunctionTable;
use fnv_sim::{FormId, FormStore, RefTable, SimConfig, World};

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
    assert_eq!(g.marked_for_delete_refs(), vec![a]);
    assert!(g.extra.index.initialized);
    assert!(g.extra.index.burning.contains(&b));

    // Live mutations after initialization stay synchronized.
    g.extra.entry(c).or_default().teammate = true;
    assert_eq!(g.teammates_indexed(), vec![a, c]);

    g.extra.entry(a).or_default().teammate = false;
    assert_eq!(g.teammates_indexed(), vec![c]);

    g.extra.entry(c).or_default().marked_for_delete = true;
    assert_eq!(g.marked_for_delete_refs(), vec![a, c]);

    g.extra.entry(b).or_default().burning = None;
    g.extra.refresh_index();
    assert!(g.extra.index.burning.is_empty());

    g.extra.get_mut(&c).unwrap().av_damage.insert(crate::actor_values::FATIGUE, 30.0);
    g.tick_knockouts(0.25);
    assert!(g.extra.get(&c).unwrap().av_damage[&crate::actor_values::FATIGUE] < 30.0);

    g.extra.remove(&c);
    assert!(g.teammates_indexed().is_empty());
    assert_eq!(g.marked_for_delete_refs(), vec![a]);
    assert!(g.extra.index.fatigue_damaged.is_empty());

    g.extra.values_mut().for_each(|e| e.marked_for_delete = false);
    assert!(g.marked_for_delete_refs().is_empty());

    // Knockouts & concussions stay fast when sparse sets are empty.
    assert!(g.tick_knockouts(0.016).is_empty());
    g.tick_concussions();
    assert!(g.destruction_tick(0.016).is_empty());
}

/// Who is on what furniture, who is a ghost, who looks different and how many are teammates
/// is the same from the index, with writes it has not seen yet, and from every record,
/// through 4,000 steps of actors sitting down, getting up, changing and going.
#[test]
fn who_is_on_furniture_is_the_same_from_the_index_and_from_every_record() {
    use crate::game::FurnitureUse;
    let (data, forms, refs) = empty_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let mut x = 7u32;
    let mut below = |n: u32| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 16) % n
    };
    let (mut seated, mut pending, mut cold, mut others) = (0, 0, 0, 0);
    for step in 0..4000 {
        let r = if below(20) == 0 { FormId::PLAYER_REF } else { FormId(0x7000 + below(40)) };
        match below(16) {
            12 => g.extra.entry(r).or_default().ghost = below(2) == 0,
            13 => g.extra.entry(r).or_default().race = (below(2) == 0).then_some(FormId(0x19)),
            14 => g.extra.entry(r).or_default().female = (below(2) == 0).then_some(true),
            15 => g.extra.entry(r).or_default().teammate = below(2) == 0,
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
        let of = |one: fn(&crate::game::RefExtra) -> bool| g.extra.iter().filter(|(_, e)| one(e)).map(|(r, _)| *r).collect::<Vec<_>>();
        assert_eq!(g.extra.ghosts().collect::<Vec<_>>(), of(|e| e.ghost), "step {step}");
        assert_eq!(g.extra.looking_different().map(|(r, _)| r).collect::<Vec<_>>(), of(|e| e.race.is_some() || e.female.is_some()), "step {step}");
        let teammates = of(|e| e.teammate && !e.dead).len();
        assert_eq!(g.extra.living_teammates(), teammates, "step {step}");
        others += of(|e| e.ghost || e.race.is_some()).len() + teammates;
        let seat = FormId(0x9000 + below(6));
        assert_eq!(g.furniture_used_by_other(r, seat), all.iter().any(|(who, u)| *who != r && u.reference == seat), "step {step}");
        seated += all.len();
        pending += usize::from(!g.extra.dirty_refs().is_empty() && g.extra.index.initialized);
        cold += usize::from(!g.extra.index.initialized);
    }
    assert!(seated > 4000 && pending > 1000 && cold > 100 && others > 4000, "{seated} seated, {pending} pending, {cold} without an index, {others} ghosts, teammates and the like");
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

/// The destroyed references from the index match the walk of every `RefExtra`: with a write
/// the index has not taken yet, after it has, and with the index down.
#[test]
fn destroyed_refs_from_the_index_match_the_full_walk() {
    use std::collections::HashSet;

    fn both_ways(g: &mut Game, want: &[FormId]) {
        let want: HashSet<FormId> = want.iter().copied().collect();
        assert_eq!(g.destroyed_refs(), want, "a pending write");
        g.extra.refresh_index();
        assert!(g.extra.index.initialized);
        assert_eq!(g.destroyed_refs(), want, "the refreshed index");
        g.extra.values_mut().for_each(|_| {});
        assert!(!g.extra.index.initialized);
        assert_eq!(g.destroyed_refs(), want, "the full walk");
        g.extra.refresh_index();
    }

    let (data, forms, refs) = empty_game();
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), GameConfig::default());
    let [a, b, c] = [0x6001, 0x6002, 0x6003].map(FormId);
    both_ways(&mut g, &[]);
    g.extra.entry(a).or_default().destroyed = true;
    g.extra.entry(b).or_default().teammate = true;
    both_ways(&mut g, &[a]);
    g.extra.entry(c).or_default().destroyed = true;
    both_ways(&mut g, &[a, c]);
    g.extra.get_mut(&a).unwrap().destroyed = false;
    both_ways(&mut g, &[c]);
    g.extra.remove(&c);
    both_ways(&mut g, &[]);
    g.extra.values_mut().for_each(|e| e.destroyed = true);
    both_ways(&mut g, &[a, b]);
}

/// Actors new to the periodic choice (created, enabled, resurrected, their AI back on) get
/// their first package within a second, not at the turn the others wait for together
/// (#10481).
#[test]
fn newly_eligible_actors_choose_within_a_second_in_form_id_order() {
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
    assert_eq!(g.package_scan_due, 2.0);

    let actors = std::array::from_fn::<_, 4, _>(|_| g.create_at(base, Some(cell), [0.0; 3], [0.0; 3]).unwrap());
    let [_, enabled, resurrected, unpaused] = actors;
    g.world.set_enabled(enabled, false).unwrap();
    g.extra.entry(resurrected).or_default().dead = true;
    g.extra.entry(unpaused).or_default().ai_off = true;

    g.time = 1.5;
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
    assert_eq!(g.package_scan_due, 2.0);

    g.time = 2.0;
    g.tick_packages();
    assert_eq!(chosen(&g), actors);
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

/// The turns of a crowd come within a second of each other, but each in its own tick: no
/// frame has more than a few choices, even when all are due at once, and none is left out
/// (#10481).
#[test]
fn a_crowds_package_turns_are_spread_over_the_ticks() {
    use crate::{ai::PACKAGE_INTERVAL, data::ActorDef, package::PackageDef};

    const CROWD: usize = 200;
    let (mut data, mut forms, refs) = empty_game();
    let (cell, package, base) = (FormId(0x8001), FormId(0x8002), FormId(0x8003));
    data.package_defs.insert(package, PackageDef::default());
    data.actors.insert(base, ActorDef { packages: vec![package], ..Default::default() });
    data.sigs.insert(base, *b"NPC_");
    forms.sigs.insert(base, *b"NPC_");
    let cfg = GameConfig { package_interval: Some(PACKAGE_INTERVAL), ..Default::default() };
    let mut g = Game::new(&data, World::new(&forms, &refs, SimConfig::default()), cfg);
    g.loaded_cells.insert(cell);
    let actors: Vec<FormId> = (0..CROWD).map(|_| g.create_at(base, Some(cell), [0.0; 3], [0.0; 3]).unwrap()).collect();
    let run = |g: &mut Game, until: f64| {
        while g.time < until {
            g.time += 1.0 / 60.0;
            g.tick_packages();
        }
    };
    run(&mut g, 19.0);
    assert_eq!((g.package_stats.most_first, g.package_stats.turns), (CROWD, 0), "each chose when first seen");

    run(&mut g, 21.2);
    assert_eq!(g.package_stats.turns, CROWD as u64, "everybody once");
    let most = g.package_stats.most_turns;
    assert!((1..=8).contains(&most), "{most} in one tick");

    // All at the same moment: carried over from tick to tick.
    for a in &actors {
        g.extra.entry(*a).or_default().package_due = Some(30.0);
    }
    run(&mut g, 29.9);
    assert_eq!(g.package_stats.turns, CROWD as u64);
    run(&mut g, 31.0);
    assert_eq!(g.package_stats.turns, 2 * CROWD as u64, "nobody is left out");
    assert_eq!(g.package_stats.most_turns, 8);
}
