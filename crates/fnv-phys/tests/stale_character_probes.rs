//! `PhysWorld::queries_without_new_characters`: a placement's ground probe after
//! characters were only added leaves the broad phase as it is (the new capsules unseen),
//! and refreshes after anything else, a removal above all.
use fnv_collide::{CollisionObject, Iso, Motion, Shape};
use fnv_phys::{CharacterParams, Filter, Owner, PhysParams, PhysWorld, RefPose};

fn ground(world: &mut PhysWorld) {
    let pose = RefPose { form_id: 2, position: [0., 0., -50.], rotation: [1., 0., 0., 0., 1., 0., 0., 0., 1.], scale: 1. };
    let shape = CollisionObject {
        node: None, node_block: 0, node_transform: Iso::IDENTITY, body_transform: Iso::IDENTITY,
        motion: Motion::Static, layer: 1, mass: 0., friction: 0.5, restitution: 0.,
        shape: Shape::Box { half_extents: [500., 500., 50.] }.into(), shell: 0., material: None, wind: false,
    };
    assert_eq!(world.add_ref(&pose, &[shape]).bodies, 1);
}

fn scene() -> PhysWorld {
    let mut w = PhysWorld::new(PhysParams { gravity: 0., ..Default::default() });
    ground(&mut w);
    w.step();
    w
}

/// A ray down onto (0, 0) from 300 up: what it meets first.
fn probe(w: &mut PhysWorld, stale_ok: bool) -> Option<Owner> {
    let q = if stale_ok { w.queries_without_new_characters() } else { w.queries_no_hitvol() };
    q.ray([0., 0., 300.], [0., 0., -1.], 600., &Filter::default()).map(|h| h.owner)
}

#[test]
fn a_probe_after_characters_were_only_added_does_not_refresh_and_misses_them() {
    if std::env::var("NVF_CHAR_ADD_NO_REFRESH").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let mut w = scene();
    let before = w.refresh_stats();
    let _a = w.add_character(7, CharacterParams::default(), [0., 0., 0.]);
    assert!(matches!(probe(&mut w, true), Some(Owner::Terrain { .. }) | Some(Owner::Ref { .. })), "the new capsule is not in the broad phase yet");
    let after = w.refresh_stats();
    assert_eq!(after.refreshes, before.refreshes, "no refresh for a character only added");
    assert_eq!(after.stale_probes, before.stale_probes + 1);
    // An ordinary query refreshes and meets it.
    assert!(matches!(probe(&mut w, false), Some(Owner::Character { id: 7 })));
    assert_eq!(w.refresh_stats().refreshes, before.refreshes + 1);
}

#[test]
fn a_probe_after_a_character_was_removed_refreshes() {
    let mut w = scene();
    let a = w.add_character(7, CharacterParams::default(), [0., 0., 0.]);
    w.update_queries();
    let before = w.refresh_stats();
    w.remove_character(a);
    assert!(matches!(probe(&mut w, true), Some(Owner::Terrain { .. }) | Some(Owner::Ref { .. })), "the removed capsule is gone");
    let after = w.refresh_stats();
    assert_eq!(after.refreshes, before.refreshes + 1, "a removal always refreshes");
    assert_eq!(after.stale_probes, before.stale_probes);
}
