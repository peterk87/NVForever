//! Loose items stay on their side of a surface, and taking one disturbs only what it held
//! up (docs/spec-notes/physics.md §5.6). Hand-built worlds, no game data.

use fnv_collide::{CollisionObject, Iso, Motion, Shape};
use fnv_phys::*;

const ID: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// The physics rates the game offers (60, 120, 144, 160 Hz; Match FPS lies between).
const RATES: [f32; 2] = [60.0, 160.0];

fn object(shape: Shape, motion: Motion) -> CollisionObject {
    CollisionObject {
        node: None,
        node_block: 0,
        node_transform: Iso::IDENTITY,
        body_transform: Iso::IDENTITY,
        motion,
        layer: if motion == Motion::Static { layers::STATIC } else { layers::CLUTTER },
        mass: if motion == Motion::Static { 0.0 } else { 1.0 },
        friction: 0.5,
        restitution: 0.4,
        shape: shape.into(),
        shell: 0.0,
        material: None,
        wind: false,
    }
}

fn at(form_id: u32, position: [f32; 3], rotation: [f32; 9]) -> RefPose {
    RefPose { form_id, position, rotation, scale: 1.0 }
}

/// Turned `a` about z after a tilt of `tilt` about x (row-major).
fn turned(a: f32, tilt: f32) -> [f32; 9] {
    let ((s, c), (st, ct)) = (a.sin_cos(), tilt.sin_cos());
    [c, -s * ct, s * st, s, c * ct, -c * st, 0.0, st, ct]
}

/// A mesh of `nx` by `ny` squares of `side` units, level at z = 0, from (0, 0) on.
fn sheet(w: &mut PhysWorld, form_id: u32, from: [f32; 3], side: f32, nx: u32, ny: u32) {
    let v = (0..=ny).flat_map(|y| (0..=nx).map(move |x| [x as f32 * side, y as f32 * side, 0.0])).collect();
    let k = nx + 1;
    let t = (0..ny).flat_map(|y| (0..nx).map(move |x| y * k + x)).flat_map(|i| [[i, i + 1, i + k + 1], [i, i + k + 1, i + k]]).collect();
    let mesh = Shape::TriMesh { vertices: v, triangles: t, materials: vec![] };
    let r = w.add_ref(&at(form_id, from, ID), &[object(mesh, Motion::Static)]);
    assert!(r.errors.is_empty(), "{:?}", r.errors);
}

fn block(half: [f32; 3], motion: Motion) -> CollisionObject {
    object(Shape::Box { half_extents: half }, motion)
}

/// An item as the level data places it: asleep.
fn placed(w: &mut PhysWorld, form_id: u32, position: [f32; 3], half: [f32; 3]) {
    let p = PreparedRef::new(&w.params, &at(form_id, position, ID), &[block(half, Motion::Dynamic)]).asleep();
    let r = w.insert_ref(p);
    assert!(r.errors.is_empty(), "{:?}", r.errors);
}

fn steps(w: &mut PhysWorld, secs: f32, hz: f32) {
    w.set_step(1.0 / hz);
    for _ in 0..(secs * hz) as usize {
        w.step();
    }
}

fn place(w: &PhysWorld, form_id: u32) -> [f32; 3] {
    w.ref_bodies(form_id)[0].translation
}

fn asleep(w: &PhysWorld, form_id: u32) -> bool {
    w.ref_bodies(form_id)[0].sleeping
}

/// Notes, cards and knives (16 by 22 units, 0.5 to 2 thick) dropped and thrown down on a
/// mesh floor, level, tilted and on edge: all of them stay on it. 31 of these 1,764 went
/// through before [observed: 8 with `NVF_PHYS_SIDES=0`, 31 when rapier's contact reuse
/// does not look at a pair again before it can meet either].
#[test]
fn thin_things_thrown_on_a_mesh_floor_stay_on_it() {
    for hz in RATES {
        for half in [0.25, 0.5, 1.0] {
            for speed in [0.0, 400.0, 1000.0] {
                for tilt in [0.0, 0.3, 1.2] {
                    let mut w = PhysWorld::new(PhysParams::default());
                    sheet(&mut w, 1, [-1024.0, -1024.0, 0.0], 128.0, 16, 16);
                    w.set_step(1.0 / hz);
                    let ids = 10..59u32;
                    for id in ids.clone() {
                        let i = id - 10;
                        let from = [(i % 7) as f32 * 120.0 - 360.0, (i / 7) as f32 * 120.0 - 360.0, 10.0 + i as f32 * 3.7];
                        w.add_ref(&at(id, from, turned(i as f32, tilt)), &[block([8.0, 11.0, half], Motion::Dynamic)]);
                        w.set_ref_velocity(id, 2, -speed);
                    }
                    steps(&mut w, 3.0, hz);
                    let lost: Vec<(u32, f32)> = ids.map(|id| (id, place(&w, id)[2])).filter(|(_, z)| *z < 0.0).collect();
                    assert!(lost.is_empty(), "{hz} Hz, {half} thick by half, thrown at {speed}, tilted by {tilt}: {lost:?} went through the floor");
                }
            }
        }
    }
}

/// A card falling flat finds the floor before its middle is through it, however far over it
/// the last look was. rapier took a pair without contacts for one without contacts until
/// the body had come nearer by the whole prediction distance (1.4 units), and the card was
/// through by then [observed: vendor/rapier3d/README.nvforever.md, "A pair without contacts"].
#[test]
fn a_falling_card_meets_the_floor_before_it_is_through() {
    for hz in RATES {
        for speed in [20.0, 40.0, 60.0, 80.0, 120.0, 160.0, 200.0] {
            let mut w = PhysWorld::new(PhysParams::default());
            sheet(&mut w, 1, [-1024.0, -1024.0, 0.0], 128.0, 16, 16);
            for i in 0..40u32 {
                let from = [(i % 8) as f32 * 100.0 - 350.0, (i / 8) as f32 * 100.0 - 250.0, 1.5 + i as f32 * 0.1];
                w.add_ref(&at(10 + i, from, ID), &[block([8.0, 11.0, 0.25], Motion::Dynamic)]);
                w.set_ref_velocity(10 + i, 2, -speed);
            }
            steps(&mut w, 1.0, hz);
            assert_eq!(w.sides_counts().put_back, 0, "{hz} Hz, {speed} units a second: cards were put back from under the floor");
            assert!((10..50).all(|id| place(&w, id)[2] > 0.0));
        }
    }
}

/// An item the level data has sunk into a mesh by more than half its height lies asleep
/// there, and comes up onto the mesh when something moves it: a mesh has no inside, and
/// pushes a body whose middle is under it down.
#[test]
fn an_item_placed_into_a_mesh_comes_up_onto_it() {
    for hz in RATES {
        for half in [0.5, 1.0, 2.0] {
            for under in [0.0, 0.25, 0.5, 1.0, 2.0] {
                let mut w = PhysWorld::new(PhysParams::default());
                sheet(&mut w, 1, [-512.0, -512.0, 0.0], 128.0, 8, 8);
                placed(&mut w, 10, [40.0, 20.0, -under], [8.0, 11.0, half]);
                steps(&mut w, 0.5, hz);
                assert!(asleep(&w, 10) && place(&w, 10)[2] == -under, "asleep where the level data has it");
                w.wake_ref(10);
                steps(&mut w, 3.0, hz);
                let z = place(&w, 10)[2];
                assert!((z - half).abs() < 0.5, "{hz} Hz, {half} thick by half, its middle {under} under the mesh: at {z} after it was woken");
                assert!(asleep(&w, 10) && !w.ref_held_in_place(10));
            }
        }
    }
}

/// An item deep in a solid (in the compartment of a desk whose collision is one block) or
/// over nothing (in a display case that is only drawn) stays where it was put when it is
/// woken. Taken hold of, it is loose.
#[test]
fn an_item_in_a_solid_or_over_nothing_is_held_until_it_is_taken_hold_of() {
    for solid in [true, false] {
        let mut w = PhysWorld::new(PhysParams::default());
        if solid {
            w.add_ref(&at(1, [0.0; 3], ID), &[block([40.0, 30.0, 40.0], Motion::Static)]);
        }
        let from = [5.0, 5.0, 20.0];
        placed(&mut w, 10, from, [8.0, 11.0, 1.0]);
        steps(&mut w, 0.2, 60.0);
        w.wake_ref(10);
        steps(&mut w, 2.0, 60.0);
        assert_eq!(place(&w, 10), from, "in a solid: {solid}");
        assert!(w.ref_held_in_place(10));
        assert!(w.grab(GripOn::Ref(10), from, HoldParams::default()).is_some(), "it can be taken hold of");
        assert!(!w.ref_held_in_place(10));
        w.set_grip_target([5.0, 5.0, 80.0]);
        steps(&mut w, 2.0, 60.0);
        let z = place(&w, 10)[2];
        assert!((z - 80.0).abs() < 5.0, "in a solid: {solid}: carried to {z}");
    }
}

/// Held in a solid, an item is loose again when the solid is gone.
#[test]
fn an_item_held_in_a_solid_falls_when_the_solid_is_gone() {
    let mut w = PhysWorld::new(PhysParams::default());
    sheet(&mut w, 1, [-512.0, -512.0, 0.0], 128.0, 8, 8);
    w.add_ref(&at(2, [0.0, 0.0, 40.0], ID), &[block([40.0, 30.0, 40.0], Motion::Static)]);
    placed(&mut w, 10, [5.0, 5.0, 60.0], [8.0, 11.0, 1.0]);
    steps(&mut w, 0.2, 60.0);
    w.wake_ref(10);
    steps(&mut w, 0.5, 60.0);
    assert!(w.ref_held_in_place(10));
    w.remove_ref(2);
    steps(&mut w, 3.0, 60.0);
    let z = place(&w, 10)[2];
    assert!((z - 1.0).abs() < 0.5, "on the floor: at {z}");
}

/// Only disabled, the solid leaves the item asleep in the air, as anything asleep on a
/// disabled support (§4.3.1), and no longer held: a push makes it fall.
#[test]
fn an_item_held_in_a_solid_stays_in_the_air_when_the_solid_is_disabled() {
    let mut w = PhysWorld::new(PhysParams::default());
    sheet(&mut w, 1, [-512.0, -512.0, 0.0], 128.0, 8, 8);
    w.add_ref(&at(2, [0.0, 0.0, 40.0], ID), &[block([40.0, 30.0, 40.0], Motion::Static)]);
    let from = [5.0, 5.0, 60.0];
    placed(&mut w, 10, from, [8.0, 11.0, 1.0]);
    steps(&mut w, 0.2, 60.0);
    w.wake_ref(10);
    steps(&mut w, 0.5, 60.0);
    assert!(w.ref_held_in_place(10));
    assert!(w.remove_ref_leaving_rest(2));
    steps(&mut w, 3.0, 60.0);
    assert!(place(&w, 10) == from && asleep(&w, 10) && !w.ref_held_in_place(10));
    assert!(w.push_ref(10, from, [10.0, 0.0, 0.0], 1000.0).is_some());
    steps(&mut w, 3.0, 60.0);
    let z = place(&w, 10)[2];
    assert!((z - 1.0).abs() < 0.5, "pushed, it fell on the floor: at {z}");
}

/// Taking an item from a shelf: what it lay on, what stood beside it and what is sunk into
/// the shelf beside it sleep on, not moved at all. rapier wakes all of them, and the sunk
/// one was pushed down through the shelf then.
#[test]
fn taking_an_item_leaves_its_neighbours_asleep() {
    for hz in RATES {
        let mut w = PhysWorld::new(PhysParams::default());
        // The shelf over a floor.
        sheet(&mut w, 1, [-512.0, -512.0, -60.0], 128.0, 8, 8);
        sheet(&mut w, 2, [-100.0, -30.0, 0.0], 20.0, 10, 3);
        let neighbours = [10, 11, 12];
        placed(&mut w, 10, [0.0, 0.0, 1.5], [8.0, 11.0, 1.5]);
        placed(&mut w, 11, [16.5, 0.0, 6.0], [8.0, 11.0, 6.0]);
        placed(&mut w, 12, [-16.5, 0.0, -1.0], [8.0, 11.0, 5.0]);
        placed(&mut w, 20, [0.0, 0.0, 4.5], [8.0, 11.0, 1.5]);
        steps(&mut w, 0.5, hz);
        let before = neighbours.map(|id| place(&w, id));
        assert!(neighbours.iter().all(|&id| asleep(&w, id)) && asleep(&w, 20));
        w.remove_ref(20);
        for n in 0..(2.0 * hz) as usize {
            w.step();
            let awake: Vec<u32> = neighbours.into_iter().filter(|&id| !asleep(&w, id)).collect();
            assert!(awake.is_empty(), "{hz} Hz, step {n}: {awake:?} awake");
        }
        assert_eq!(neighbours.map(|id| place(&w, id)), before, "{hz} Hz");
    }
}

/// One pile, at rest by itself: the item taken had something on it and something beside it.
/// What lay on it falls, and what stood beside it, in the same island of rapier's until then,
/// does not stir.
#[test]
fn what_stood_beside_an_item_sleeps_on_while_what_lay_on_it_falls() {
    for hz in RATES {
        for settled in [false, true] {
            let mut w = PhysWorld::new(PhysParams::default());
            w.add_ref(&at(1, [0.0, 0.0, -10.0], ID), &[block([200.0, 200.0, 10.0], Motion::Static)]);
            placed(&mut w, 20, [0.0, 0.0, 3.0], [8.0, 11.0, 3.0]);
            placed(&mut w, 10, [15.9, 0.0, 3.0], [8.0, 11.0, 3.0]);
            placed(&mut w, 11, [-3.0, 0.0, 7.5], [3.0, 3.0, 1.5]);
            if settled {
                steps(&mut w, 0.1, hz);
                w.wake_ref(20);
            }
            steps(&mut w, 10.0, hz);
            assert!([10, 11, 20].iter().all(|&id| asleep(&w, id)), "{hz} Hz, settled {settled}");
            let before = place(&w, 10);
            w.remove_ref(20);
            for n in 0..(3.0 * hz) as usize {
                w.step();
                assert!(asleep(&w, 10) && place(&w, 10) == before, "{hz} Hz, settled {settled}, step {n}");
            }
            let z = place(&w, 11)[2];
            assert!((z - 1.5).abs() < 0.3 && asleep(&w, 11), "{hz} Hz, settled {settled}: at {z}");
            // Struck later, the one beside it wakes by itself.
            assert!(w.push_ref(10, before, [10.0, 0.0, 0.0], 1000.0).is_some());
            steps(&mut w, 0.2, hz);
            assert!(!asleep(&w, 10) && place(&w, 10) != before && asleep(&w, 11), "{hz} Hz, settled {settled}");
        }
    }
}

/// What lay on the item taken falls onto what is under it, and so does what leaned on it.
#[test]
fn what_an_item_held_up_falls_when_it_is_taken() {
    for hz in RATES {
        let mut w = PhysWorld::new(PhysParams::default());
        sheet(&mut w, 1, [-512.0, -512.0, 0.0], 128.0, 8, 8);
        let half = [8.0, 11.0, 1.5];
        for (id, z) in [(10, 1.5), (11, 4.5), (12, 7.5)] {
            placed(&mut w, id, [0.0, 0.0, z], half);
        }
        // A board on its lower edge, leaning by 20 degrees on the top edge of a block.
        placed(&mut w, 21, [200.0, 0.0, 10.0], [10.0, 20.0, 10.0]);
        let (tilt, up) = (1.22f32, [1.0f32, 20.0]);
        let r = [tilt.cos(), 0.0, -tilt.sin(), 0.0, 1.0, 0.0, tilt.sin(), 0.0, tilt.cos()];
        let from = [188.5, 0.0, up[1] * tilt.sin() + up[0] * tilt.cos()];
        let p = PreparedRef::new(&w.params, &at(22, from, r), &[block([up[1], 10.0, up[0]], Motion::Dynamic)]).asleep();
        w.insert_ref(p);
        steps(&mut w, 0.5, hz);
        assert!([10, 11, 12, 21, 22].iter().all(|&id| asleep(&w, id)));
        w.remove_ref(11);
        w.remove_ref(21);
        steps(&mut w, 3.0, hz);
        let z = place(&w, 12)[2];
        assert!((z - 4.5).abs() < 0.5, "{hz} Hz: at {z}");
        assert!((place(&w, 10)[2] - 1.5).abs() < 0.3, "{hz} Hz");
        let z = place(&w, 22)[2];
        assert!((z - 1.0).abs() < 0.5, "{hz} Hz: the board that leaned lies flat: at {z}");
    }
}

/// An item pushed off its shelf where there is no floor (the gap between a shelf and a
/// room's wall) is put back where the level data had it.
#[test]
fn an_item_that_falls_out_of_a_room_is_put_back() {
    let mut w = PhysWorld::new(PhysParams::default());
    sheet(&mut w, 1, [-30.0, -30.0, 0.0], 20.0, 3, 3);
    let from = [20.0, 0.0, 1.5];
    placed(&mut w, 10, from, [8.0, 11.0, 1.5]);
    steps(&mut w, 0.2, 60.0);
    w.set_ref_velocity(10, 0, 300.0);
    w.wake_ref(10);
    let mut lowest = 0.0f32;
    w.set_step(1.0 / 60.0);
    for _ in 0..180 {
        w.step();
        lowest = lowest.min(place(&w, 10)[2]);
    }
    assert!(lowest < -10.0, "it left the shelf");
    assert_eq!(place(&w, 10), from);
    assert!(w.ref_held_in_place(10));
}

/// Synthetic contact shell in game units.
const SHELL: f32 = 0.7;

fn shelled(half: [f32; 3], motion: Motion) -> CollisionObject {
    CollisionObject { shell: SHELL, ..block(half, motion) }
}

/// A shelf of 200 by 200 units with its top at 0, and `n` items asleep on it, each `gap`
/// over the shelf, 40 apart.
fn shelf(gap: f32, n: u32) -> PhysWorld {
    let mut w = PhysWorld::new(PhysParams::default());
    w.add_ref(&at(1, [0.0, 0.0, -5.0], ID), &[shelled([200.0, 200.0, 5.0], Motion::Static)]);
    for i in 0..n {
        let p = PreparedRef::new(&w.params, &at(10 + i, [i as f32 * 40.0 - 100.0, 0.0, 6.0 + gap], ID), &[shelled([4.0, 6.0, 6.0], Motion::Dynamic)]).asleep();
        w.insert_ref(p);
    }
    w
}

fn moved(w: &PhysWorld, id: u32, from: [f32; 3]) -> f32 {
    let p = place(w, id);
    (0..3).map(|i| (p[i] - from[i]).powi(2)).sum::<f32>().sqrt()
}

/// Place the item on the shells of both shapes. Woken, it stays there; it does not drop.
#[test]
fn an_item_placed_on_the_shells_stays_where_it_is_when_it_wakes() {
    for hz in RATES {
        let mut w = shelf(2.0 * SHELL, 5);
        // One on another, the same.
        let top = PreparedRef::new(&w.params, &at(30, [-100.0, 0.0, 18.0 + 4.0 * SHELL], ID), &[shelled([4.0, 6.0, 6.0], Motion::Dynamic)]).asleep();
        w.insert_ref(top);
        steps(&mut w, 0.5, hz);
        let ids: Vec<u32> = (10..15).chain([30]).collect();
        let was: Vec<[f32; 3]> = ids.iter().map(|&id| place(&w, id)).collect();
        for &id in &ids {
            assert!(asleep(&w, id));
            w.wake_ref(id);
        }
        steps(&mut w, 3.0, hz);
        for (&id, &was) in ids.iter().zip(&was) {
            assert!(moved(&w, id, was) < 0.1, "{hz} Hz: {id:X} moved by {}", moved(&w, id, was));
            assert!(asleep(&w, id), "{hz} Hz: {id:X} is awake");
        }
    }
}

/// An item placed closer than the shells, on its shelf or beside another, is not pushed
/// away when it wakes: it keeps the room it was given.
#[test]
fn an_item_placed_closer_than_the_shells_keeps_its_room() {
    for hz in RATES {
        for gap in [0.0, 0.3, 0.7, 1.1] {
            let mut w = shelf(gap, 5);
            // Beside the first, as near.
            let beside = PreparedRef::new(&w.params, &at(30, [-92.0 + gap, 0.0, 6.0 + gap], ID), &[shelled([4.0, 6.0, 6.0], Motion::Dynamic)]).asleep();
            w.insert_ref(beside);
            steps(&mut w, 0.5, hz);
            let ids: Vec<u32> = (10..15).chain([30]).collect();
            let was: Vec<[f32; 3]> = ids.iter().map(|&id| place(&w, id)).collect();
            for &id in &ids {
                w.wake_ref(id);
            }
            steps(&mut w, 3.0, hz);
            for (&id, &was) in ids.iter().zip(&was) {
                assert!(moved(&w, id, was) < 0.15, "{hz} Hz, {gap} over the shelf: {id:X} moved by {}", moved(&w, id, was));
                assert!(asleep(&w, id), "{hz} Hz, {gap} over the shelf: {id:X} is awake");
            }
        }
    }
}

/// The shelf may come after the item: a cell's references are added in any order.
#[test]
fn the_room_is_found_when_the_shelf_comes_after_the_item() {
    let mut w = PhysWorld::new(PhysParams::default());
    let p = PreparedRef::new(&w.params, &at(10, [0.0, 0.0, 6.0], ID), &[shelled([4.0, 6.0, 6.0], Motion::Dynamic)]).asleep();
    w.insert_ref(p);
    w.step();
    w.add_ref(&at(1, [0.0, 0.0, -5.0], ID), &[shelled([200.0, 200.0, 5.0], Motion::Static)]);
    w.step();
    let was = place(&w, 10);
    w.wake_ref(10);
    steps(&mut w, 3.0, 60.0);
    assert!(moved(&w, 10, was) < 0.15, "moved by {}", moved(&w, 10, was));
}

/// Once it has been clear of everything an item rests on the shells like any other.
#[test]
fn an_item_thrown_up_comes_to_rest_on_the_shells() {
    for hz in RATES {
        let mut w = shelf(0.0, 1);
        steps(&mut w, 0.5, hz);
        w.wake_ref(10);
        w.set_ref_velocity(10, 2, 200.0);
        steps(&mut w, 5.0, hz);
        let z = place(&w, 10)[2];
        assert!((z - 6.0 - 2.0 * SHELL).abs() < 0.1 || (z - 4.0 - 2.0 * SHELL).abs() < 0.1, "{hz} Hz: rests at {z}");
        assert!(asleep(&w, 10));
    }
}

/// An item placed closer than the terrain shell stays there. What
/// comes down on the ground rests on both shells.
#[test]
fn clutter_on_the_ground_keeps_its_height_when_it_wakes() {
    for hz in RATES {
        let mut w = PhysWorld::new(PhysParams::default());
        w.add_terrain((0, 0), &vec![0.0; fnv_world::land::SIDE * fnv_world::land::SIDE]);
        for (i, gap) in [0.0, 1.4, 2.8, 4.2].into_iter().enumerate() {
            let p = PreparedRef::new(&w.params, &at(10 + i as u32, [300.0 + 60.0 * i as f32, 500.0, 6.0 + gap], ID), &[shelled([4.0, 6.0, 6.0], Motion::Dynamic)]).asleep();
            w.insert_ref(p);
        }
        w.add_ref(&at(20, [900.0, 900.0, 40.0], ID), &[shelled([4.0, 6.0, 6.0], Motion::Dynamic)]);
        steps(&mut w, 0.5, hz);
        for id in 10..14 {
            let was = place(&w, id);
            w.wake_ref(id);
            steps(&mut w, 3.0, hz);
            assert!(moved(&w, id, was) < 0.15 && asleep(&w, id), "{hz} Hz: {id} moved by {}", moved(&w, id, was));
        }
        let z = place(&w, 20)[2];
        assert!((z - 6.0 - TERRAIN_SHELL - SHELL).abs() < 0.1 || (z - 4.0 - TERRAIN_SHELL - SHELL).abs() < 0.1, "{hz} Hz: rests at {z}");
    }
}

/// Outdoors too an item with nothing under it is held, once the ground there is loaded: one
/// under the ground here. Before that, the ground may be coming.
#[test]
fn an_item_under_the_ground_is_held_when_the_ground_is_loaded() {
    for loaded in [true, false] {
        let mut w = PhysWorld::new(PhysParams::default());
        let square = if loaded { (0, 0) } else { (1, 0) };
        w.add_terrain(square, &vec![0.0; fnv_world::land::SIDE * fnv_world::land::SIDE]);
        placed(&mut w, 10, [500.0, 500.0, -200.0], [4.0, 6.0, 6.0]);
        steps(&mut w, 0.5, 60.0);
        w.wake_ref(10);
        steps(&mut w, 2.0, 60.0);
        assert_eq!(w.ref_held_in_place(10), loaded);
        assert_eq!(place(&w, 10)[2] == -200.0, loaded, "at {}", place(&w, 10)[2]);
    }
}
