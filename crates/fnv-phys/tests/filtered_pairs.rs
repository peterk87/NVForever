//! A pair with a pair filter (every ragdoll collider's has one) keeps its contacts while it
//! has barely moved, when the hooks let it (`PhysicsHooks::recycles_filtered_pairs`,
//! vendor/rapier3d): the filter is still asked in every step and obeyed in that step, a small
//! body on a large one is measured round the small one, and a pair whose contacts a hook
//! rewrote is not taken over. Hand-built rapier worlds in metres, no game data.

use rapier3d::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The filter's answers.
const NO_CONTACT: usize = 0;
const NOT_SOLVED: usize = 1;
const SOLVED: usize = 2;

struct Hooks {
    /// Whether pairs with the filter alone may be taken over.
    reuse: bool,
    answer: AtomicUsize,
    asked: AtomicUsize,
}

impl Hooks {
    fn new(reuse: bool) -> Hooks {
        Hooks { reuse, answer: AtomicUsize::new(SOLVED), asked: AtomicUsize::new(0) }
    }
}

impl PhysicsHooks for Hooks {
    fn filter_contact_pair(&self, _: &PairFilterContext) -> Option<SolverFlags> {
        self.asked.fetch_add(1, Relaxed);
        match self.answer.load(Relaxed) {
            NO_CONTACT => None,
            NOT_SOLVED => Some(SolverFlags::empty()),
            _ => Some(SolverFlags::COMPUTE_RIGID_IMPULSES),
        }
    }

    fn recycles_filtered_pairs(&self) -> bool {
        self.reuse
    }

    /// Takes every contact away, as the ragdolls' hook does for a limb beyond a wall.
    fn modify_solver_contacts(&self, c: &mut ContactModificationContext) {
        if let Some(m) = c.rigid_mut() {
            m.solver_contacts.clear();
        }
    }
}

/// How far the ball starts over the ground: within rapier's prediction distance of 0.02, so
/// the pair has a contact point from the first step.
const GAP: f32 = 0.002;

/// A ball with a pair filter, 2 mm over a ground 100 m wide, with no gravity: it stays
/// where it is put. The ground is 80 times the ball's size, as a terrain cell is to a limb.
fn ball_over_ground() -> (PhysicsWorld, RigidBodyHandle, ColliderHandle, ColliderHandle) {
    let mut world = PhysicsWorld::new();
    world.gravity = Vector::new(0.0, 0.0, 0.0);
    let (_, ground) = world.insert(RigidBodyBuilder::fixed(), ColliderBuilder::cuboid(50.0, 0.5, 50.0).translation(Vector::new(0.0, -0.5, 0.0)));
    let (body, ball) = world.insert(
        RigidBodyBuilder::dynamic().translation(Vector::new(0.0, 0.5 + GAP, 0.0)).can_sleep(false),
        ColliderBuilder::ball(0.5).active_hooks(ActiveHooks::FILTER_CONTACT_PAIRS),
    );
    (world, body, ball, ground)
}

/// The distance of the pair's contact point as its last full update found it.
fn dist(world: &PhysicsWorld, ball: ColliderHandle, ground: ColliderHandle) -> Option<f32> {
    world.contact_pair(ball, ground)?.manifolds().iter().flat_map(|m| m.points.iter()).map(|p| p.dist).next()
}

/// The ball `lift` higher than it started and turned by `turn` radians where it is.
fn put(world: &mut PhysicsWorld, body: RigidBodyHandle, lift: f32, turn: f32) {
    world.bodies[body].set_translation(Vector::new(0.0, 0.5 + GAP + lift, 0.0), true);
    world.bodies[body].set_rotation(Rotation::from_rotation_arc(Vector::X, Vector::new(turn.cos(), turn.sin(), 0.0)), true);
}

#[test]
fn a_filtered_pair_that_barely_moved_keeps_its_contacts_when_the_hooks_let_it() {
    for reuse in [true, false] {
        let (mut world, body, ball, ground) = ball_over_ground();
        let hooks = Hooks::new(reuse);
        world.step_with_events(&hooks, &());
        let first = dist(&world, ball, ground).expect("a contact point within the prediction distance");
        assert!((first - GAP).abs() < 1e-4, "{first}");
        // Three small moves: 6 mm up and 0.012 radians round in all, which moves no point of
        // the ball more than 17 mm against the ground. Measured with the ground's size the
        // turn alone would be 0.8 m.
        for i in 1..=3 {
            put(&mut world, body, 0.002 * i as f32, 0.004 * i as f32);
            let asked = hooks.asked.load(Relaxed);
            world.step_with_events(&hooks, &());
            assert!(hooks.asked.load(Relaxed) > asked, "reuse {reuse}, move {i}: the filter is asked in every step");
            let now = dist(&world, ball, ground).expect("still in contact");
            if reuse {
                assert_eq!(now, first, "move {i}: the contact is the first step's");
            } else {
                assert!((now - first - 0.002 * i as f32).abs() < 1e-4, "move {i}: worked out anew, {first} to {now}");
            }
        }
        // Farther than the prediction distance from where it was last worked out: anew.
        put(&mut world, body, 0.014, 0.012);
        world.step_with_events(&hooks, &());
        let now = dist(&world, ball, ground).expect("still in contact");
        assert!((now - first - 0.014).abs() < 1e-4, "reuse {reuse}: {first} to {now}");
    }
}

#[test]
fn the_filter_is_obeyed_in_the_step_its_answer_changes() {
    let (mut world, _, ball, ground) = ball_over_ground();
    let hooks = Hooks::new(true);
    let flags = |world: &PhysicsWorld| -> Vec<SolverFlags> { world.contact_pair(ball, ground).map(|p| p.manifolds().iter().map(|m| m.data.solver_flags).collect()).unwrap_or_default() };
    // Nothing moves from here on: every step could take the pair over.
    for _ in 0..3 {
        world.step_with_events(&hooks, &());
    }
    assert_eq!(flags(&world), [SolverFlags::COMPUTE_RIGID_IMPULSES]);
    assert!(world.contact_pair(ball, ground).is_some_and(|p| p.has_any_active_contact()));

    hooks.answer.store(NO_CONTACT, Relaxed);
    world.step_with_events(&hooks, &());
    assert_eq!(dist(&world, ball, ground), None, "no contact from the step the filter refuses the pair");
    assert!(!world.contact_pair(ball, ground).is_some_and(|p| p.has_any_active_contact()));

    hooks.answer.store(NOT_SOLVED, Relaxed);
    for _ in 0..3 {
        world.step_with_events(&hooks, &());
        assert_eq!(flags(&world), [SolverFlags::empty()]);
    }

    // The pair was taken over in the steps before; other flags work it out anew.
    hooks.answer.store(SOLVED, Relaxed);
    world.step_with_events(&hooks, &());
    assert_eq!(flags(&world), [SolverFlags::COMPUTE_RIGID_IMPULSES]);
    assert!(dist(&world, ball, ground).is_some());
}

#[test]
fn contacts_a_hook_rewrote_are_not_taken_over() {
    let (mut world, _, ball, ground) = ball_over_ground();
    let hooks = Hooks::new(true);
    let touching = |world: &PhysicsWorld| world.contact_pair(ball, ground).is_some_and(|p| p.has_any_active_contact());
    world.step_with_events(&hooks, &());
    assert!(touching(&world));
    // The hook takes the contact away for as long as the collider asks for it.
    world.colliders.get_mut(ball).unwrap().set_active_hooks(ActiveHooks::FILTER_CONTACT_PAIRS | ActiveHooks::MODIFY_SOLVER_CONTACTS);
    for _ in 0..2 {
        world.step_with_events(&hooks, &());
        assert!(!touching(&world));
    }
    // And no longer: the ball has not moved, but its contact is back in the next step.
    world.colliders.get_mut(ball).unwrap().set_active_hooks(ActiveHooks::FILTER_CONTACT_PAIRS);
    world.step_with_events(&hooks, &());
    assert!(touching(&world), "the pair is worked out anew once the hook is off");
}
