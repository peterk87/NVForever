//! The contacts of a step worked out on several threads ([`fnv_phys::set_share`]), and the sweeps
//! of its fast bodies, are the ones worked out on one: a crowd of ragdolls, boxes and thrown
//! drums on a hill and a triangle mesh, every body's pose compared to the bit after every step. Hand-built world, no game data. A file of its own:
//! who helps is set for the whole process.

use fnv_collide::ragdoll::{JointKind, Ragdoll, RagdollBody, RagdollJoint};
use fnv_collide::{CollisionObject, Iso, Motion, Shape};
use fnv_phys::*;
use fnv_world::land::{SIDE, SPACING};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;

const ID: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
const RAGDOLLS: u32 = 10;
const BOXES: u32 = 30;
/// Their shape is swept the long way when they are fast.
const DRUMS: u32 = 12;

fn iso(p: [f32; 3]) -> Iso {
    Iso { translation: p, rotation: ID }
}

fn object(shape: Shape, motion: Motion, layer: u8, mass: f32) -> CollisionObject {
    CollisionObject {
        node: None,
        node_block: 0,
        node_transform: Iso::IDENTITY,
        body_transform: Iso::IDENTITY,
        motion,
        layer,
        mass,
        friction: 0.5,
        restitution: 0.3,
        shape: shape.into(),
        shell: 0.0,
        material: None,
        wind: false,
    }
}

/// A trunk with a head and four limbs.
fn figure() -> Arc<Ragdoll> {
    let body = |name: &str, a: [f32; 3], b: [f32; 3], radius: f32, mass: f32, rest: [f32; 3]| {
        let mut object = object(Shape::Capsule { a, b, radius }, Motion::Keyframed, layers::BIPED, mass);
        object.node = Some(name.into());
        object.node_transform = iso(rest);
        RagdollBody { object, linear_damping: 0.1, angular_damping: 0.05, stored: iso(rest), unit: 7.0, inertia: None }
    };
    let limb = |name: &str, x: f32, z: f32| body(name, [0.0, 0.0, -4.0], [0.0, 0.0, -34.0], 4.0, 6.0, [x, 0.0, z]);
    let ball = JointKind::Ragdoll { twist_a: [0.0, 0.0, 1.0], plane_a: [1.0, 0.0, 0.0], twist_b: [0.0, 0.0, 1.0], plane_b: [1.0, 0.0, 0.0], cone_max: 0.9, plane_min: -0.9, plane_max: 0.9, twist_min: -0.3, twist_max: 0.3 };
    let joint = |a: usize, pivot_b: [f32; 3], pivot_a: [f32; 3]| RagdollJoint { block: 0, a, b: 0, pivot_a, pivot_b, kind: ball, max_friction: 100.0, strength: None };
    Arc::new(Ragdoll {
        bodies: vec![
            body("trunk", [0.0, 0.0, 8.0], [0.0, 0.0, 40.0], 9.0, 30.0, [0.0, 0.0, 40.0]),
            body("head", [0.0, 0.0, 0.0], [0.0, 0.0, 4.0], 7.0, 4.0, [0.0, 0.0, 100.0]),
            limb("l arm", -16.0, 80.0),
            limb("r arm", 16.0, 80.0),
            limb("l leg", -7.0, 38.0),
            limb("r leg", 7.0, 38.0),
        ],
        joints: vec![
            joint(1, [0.0, 0.0, 52.0], [0.0, 0.0, -8.0]),
            joint(2, [-16.0, 0.0, 40.0], [0.0; 3]),
            joint(3, [16.0, 0.0, 40.0], [0.0; 3]),
            joint(4, [-7.0, 0.0, -2.0], [0.0; 3]),
            joint(5, [7.0, 0.0, -2.0], [0.0; 3]),
        ],
        problems: vec![],
    })
}

fn hill(x: f32, y: f32) -> f32 {
    60.0 * (x / 310.0).sin() * (y / 270.0).cos() + 0.1 * x
}

fn scene() -> PhysWorld {
    let mut w = PhysWorld::new(PhysParams::default());
    let heights: Vec<f32> = (0..SIDE * SIDE).map(|i| hill((i % SIDE) as f32 * SPACING, (i / SIDE) as f32 * SPACING)).collect();
    w.add_terrain((0, 0), &heights);
    // A rough plate of triangles over part of the hill, as rocks and roads are.
    let (n, step) = (24u32, 40.0);
    let vertices = (0..n * n)
        .map(|i| {
            let (x, y) = (900.0 + (i % n) as f32 * step, 900.0 + (i / n) as f32 * step);
            [x, y, hill(x, y) + 25.0 + 9.0 * (x / 37.0).sin() * (y / 53.0).sin()]
        })
        .collect();
    let triangles = (0..(n - 1) * (n - 1))
        .flat_map(|i| {
            let a = i / (n - 1) * n + i % (n - 1);
            [[a, a + 1, a + n + 1], [a, a + n + 1, a + n]]
        })
        .collect();
    let mesh = object(Shape::TriMesh { vertices, triangles, materials: vec![] }, Motion::Static, layers::STATIC, 0.0);
    let r = w.add_ref(&RefPose { form_id: 0x100, position: [0.0; 3], rotation: ID, scale: 1.0 }, &[mesh]);
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    let spot = |i: u32, high: f32| {
        let (x, y) = (1000.0 + (i % 6) as f32 * 62.0, 1000.0 + (i / 6) as f32 * 58.0);
        [x, y, hill(x, y) + high + (i % 5) as f32 * 11.0]
    };
    let rag = figure();
    for i in 0..RAGDOLLS {
        let at = spot(i, 60.0);
        let nodes: Vec<Iso> = rag.bodies.iter().map(|b| b.rest()).map(|n| iso([n.translation[0] + at[0], n.translation[1] + at[1], n.translation[2] + at[2]])).collect();
        let r = w.add_ragdoll(&RagdollStart { form_id: 0x200 + i, ragdoll: &rag, scale: 1.0, nodes: &nodes, velocity: [0.0; 3], parts: &[], asleep: false });
        assert_eq!((r.bodies, r.errors.len()), (6, 0));
    }
    let boxed = [object(Shape::Box { half_extents: [9.0, 6.0, 4.0] }, Motion::Dynamic, layers::CLUTTER, 3.0)];
    for i in 0..BOXES {
        w.add_ref(&RefPose { form_id: 0x300 + i, position: spot(i, 190.0), rotation: ID, scale: 1.0 }, &boxed);
    }
    w
}

/// Drums thrown at the ground.
fn throw(w: &mut PhysWorld) {
    let rim = |z: f32| (0..12).map(move |i| std::f32::consts::TAU * i as f32 / 12.0).map(move |a| [7.0 * a.cos(), 7.0 * a.sin(), z]);
    let drum = [object(Shape::ConvexHull { points: rim(-9.0).chain(rim(9.0)).collect() }, Motion::Dynamic, layers::CLUTTER, 5.0)];
    for i in 0..DRUMS {
        let (x, y) = (1010.0 + (i % 4) as f32 * 90.0, 1010.0 + (i / 4) as f32 * 110.0);
        w.add_ref(&RefPose { form_id: 0x400 + i, position: [x, y, hill(x, y) + 400.0], rotation: ID, scale: 1.0 }, &drum);
        assert_eq!(w.set_ref_velocity_vec(0x400 + i, [40.0 * i as f32, -300.0, -2500.0]), 1);
    }
}

/// Every moving body's pose, to the bit.
fn poses(w: &PhysWorld) -> Vec<u32> {
    let rag = (0..RAGDOLLS).flat_map(|i| w.ragdoll_nodes(0x200 + i).unwrap()).flatten().flat_map(|n| n.translation.into_iter().chain(n.rotation));
    let boxes = (0..BOXES).map(|i| 0x300 + i).chain((0..DRUMS).map(|i| 0x400 + i)).flat_map(|r| w.ref_bodies(r)).flat_map(|b| b.translation.into_iter().chain(b.rotation));
    rag.chain(boxes).map(f32::to_bits).collect()
}

static SHARED: AtomicUsize = AtomicUsize::new(0);
static BY_HELPERS: AtomicUsize = AtomicUsize::new(0);

/// Three threads race for the pieces, the last piece first.
fn helpers(count: usize, piece: &(dyn Fn(usize) + Sync)) {
    SHARED.fetch_add(1, Relaxed);
    let next = AtomicUsize::new(0);
    let work = |helper: bool| loop {
        let n = next.fetch_add(1, Relaxed);
        if n >= count {
            break;
        }
        piece(count - 1 - n);
        BY_HELPERS.fetch_add(usize::from(helper), Relaxed);
        std::thread::yield_now();
    };
    std::thread::scope(|s| {
        s.spawn(|| work(true));
        s.spawn(|| work(true));
        work(false);
    });
}

#[test]
fn contacts_found_on_several_threads_are_those_found_on_one() {
    let (mut alone, mut shared) = (scene(), scene());
    let start = poses(&alone);
    for step in 0..400 {
        if step == 100 {
            throw(&mut alone);
            throw(&mut shared);
        }
        set_share(None);
        alone.step();
        set_share(Some(helpers));
        shared.step();
        assert!(poses(&alone) == poses(&shared), "apart after step {step}");
    }
    set_share(None);
    assert_ne!(start, poses(&alone)[..start.len()], "they fell");
    let (times, by) = (SHARED.load(Relaxed), BY_HELPERS.load(Relaxed));
    assert!(times > 200 && by > 200, "{times} steps shared, {by} pieces done by the helpers");
}
