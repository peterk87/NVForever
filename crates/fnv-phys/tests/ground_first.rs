//! The controller's ground check against a mesh asks one triangle at a time and stops at the
//! first that holds the character up (`vendor/rapier3d/README.nvforever.md`). Here it stands
//! beside the published way, the contacts with every triangle near the character: the same
//! answer, from fewer triangles. Hand-built scenes, no game data.
//! `controller_reference.rs` compares whole moves, the grounded status among them.

use rapier3d::control::{CharacterLength, KinematicCharacterController};
use rapier3d::geometry::ContactManifold;
use rapier3d::math::{Pose, Real, Rotation, Vector};
use rapier3d::parry::query::{DefaultQueryDispatcher, PersistentQueryDispatcher};
use rapier3d::parry::shape::{SharedShape, TriMesh, TriMeshFlags};

struct Rng(u64);

impl Rng {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }
}

const N: usize = 12;

/// Uneven ground of `N` by `N` squares of two triangles each, and its heights at the corners.
fn ground(r: &mut Rng, cell: f32, rough: f32, flags: TriMeshFlags) -> (TriMesh, Vec<f32>) {
    let heights: Vec<f32> = (0..(N + 1) * (N + 1)).map(|_| rough * r.unit()).collect();
    let points = (0..(N + 1) * (N + 1)).map(|i| Vector::new((i % (N + 1)) as f32 * cell, (i / (N + 1)) as f32 * cell, heights[i])).collect();
    let mut triangles = Vec::new();
    for y in 0..N {
        for x in 0..N {
            let i = (y * (N + 1) + x) as u32;
            let across = N as u32 + 1;
            triangles.extend([[i, i + 1, i + across], [i + 1, i + across + 1, i + across]]);
        }
    }
    (TriMesh::with_flags(points, triangles, flags).unwrap(), heights)
}

/// About the height of the ground at `(x, y)`: between the four corners around.
fn height(heights: &[f32], cell: f32, x: f32, y: f32) -> f32 {
    let (fx, fy) = (x / cell, y / cell);
    let (ix, iy) = ((fx as usize).min(N - 1), (fy as usize).min(N - 1));
    let (tx, ty) = (fx - ix as f32, fy - iy as f32);
    let at = |x: usize, y: usize| heights[y * (N + 1) + x];
    let near = at(ix, iy) * (1.0 - tx) + at(ix + 1, iy) * tx;
    let far = at(ix, iy + 1) * (1.0 - tx) + at(ix + 1, iy + 1) * tx;
    near * (1.0 - ty) + far * ty
}

/// A character's shape and how far its lowest point is below its middle.
fn character(r: &mut Rng) -> (SharedShape, f32) {
    match r.unit() {
        x if x < 0.2 => (SharedShape::capsule_z(0.55, 0.3), 0.85),
        x if x < 0.3 => (SharedShape::ball(0.4), 0.4),
        x if x < 0.4 => (SharedShape::cuboid(0.3, 0.25, 0.9), 0.9),
        _ => {
            // A cylinder with a cone below and above, as the game's characters are.
            let ring = |radius: f32, z: f32| (0..12).map(move |i| (i as f32 / 12.0 * std::f32::consts::TAU).sin_cos()).map(move |(s, c)| Vector::new(radius * c, radius * s, z));
            let points: Vec<_> = ring(0.05, -0.9).chain(ring(0.3, -0.5)).chain(ring(0.3, 0.5)).chain(ring(0.05, 0.9)).collect();
            (SharedShape::convex_hull(&points).unwrap(), 0.9)
        }
    }
}

/// The controller's own rule for a manifold that holds the character up.
fn holds_up(m: &ContactManifold, at: &Pose, up: Vector, prediction: Real) -> bool {
    let normal = -(at.rotation * m.local_n1);
    normal.dot(up) >= 1.0e-3 && m.points.iter().any(|p| p.dist <= prediction)
}

#[test]
fn the_ground_check_on_a_mesh_answers_as_the_contacts_with_all_its_triangles() {
    let mut r = Rng(0x2545_F491_4F6C_DD1D);
    let (mut grounded_cases, mut airborne_cases) = (0, 0);
    // Triangles whose contacts were worked out where the character stood on the ground.
    let (mut tried_grounded, mut all_grounded) = (0, 0);
    for scene in 0..48 {
        // Squares as wide as the terrain's, and small ones as a street's mesh has.
        let cell = if scene % 2 == 0 { 1.83 } else { r.range(0.2, 0.6) };
        let rough = cell * r.range(0.0, 0.15);
        // The terrain's meshes keep the normals of their inner edges, others do not.
        let flags = if scene % 4 < 2 { TriMeshFlags::FIX_INTERNAL_EDGES } else { TriMeshFlags::empty() };
        let (mesh, heights) = ground(&mut r, cell, rough, flags);
        // The mesh anywhere in the world, turned, and now and then leaning a little.
        let lean = if r.chance(0.3) { r.range(-0.15, 0.15) } else { 0.0 };
        let turn = Rotation::from_axis_angle(Vector::X, lean) * Rotation::from_rotation_z(r.range(-3.2, 3.2));
        let far = if r.chance(0.5) { 1400.0 } else { 20.0 };
        let mesh_pos = Pose::from_parts(Vector::new(r.range(-far, far), r.range(-far, far), r.range(-50.0, 50.0)), turn);
        for case in 0..200 {
            let (shape, bottom) = character(&mut r);
            let offset = r.range(0.005, 0.03);
            let c = KinematicCharacterController { up: Vector::Z, offset: CharacterLength::Absolute(offset), ..Default::default() };
            let prediction = offset + 0.05;
            // From a little way in the ground to a little above the reach of the check.
            let (x, y) = (r.range(0.0, N as f32 * cell), r.range(0.0, N as f32 * cell));
            let above = match case % 8 {
                0 => 0.0,
                1 => prediction,
                _ => r.range(-0.01, 0.1),
            };
            let middle = mesh_pos * Vector::new(x, y, height(&heights, cell, x, y) + bottom + above);
            let at = Pose::from_parts(middle, Rotation::from_rotation_z(r.range(-3.2, 3.2)));

            let mut manifolds: Vec<ContactManifold> = Vec::new();
            let _ = DefaultQueryDispatcher.contact_manifolds(&at.inv_mul(&mesh_pos), &*shape, &mesh, prediction, &mut manifolds, &mut None);
            let published = manifolds.iter().any(|m| holds_up(m, &at, Vector::Z, prediction));

            let (grounded, tried) = c.grounded_on_mesh(&*shape, &at, &mesh, &mesh_pos).expect("a rigid mesh and a character of one part");
            assert_eq!(grounded, published, "scene {scene}, case {case}: {} triangles near, {tried} tried", manifolds.len());
            assert!(tried <= manifolds.len(), "scene {scene}, case {case}");
            if grounded {
                grounded_cases += 1;
                tried_grounded += tried;
                all_grounded += manifolds.len();
            } else {
                // Nothing held the character up, so every triangle near it was asked.
                assert_eq!(tried, manifolds.len(), "scene {scene}, case {case}");
                airborne_cases += 1;
            }
        }
    }
    // Both answers are reached, and on the ground the check stops well before the last triangle.
    assert!(grounded_cases > 1500 && airborne_cases > 500, "{grounded_cases} on the ground, {airborne_cases} in the air");
    assert!(tried_grounded * 4 < all_grounded * 3, "{tried_grounded} triangles tried of {all_grounded} near, on the ground");
}

#[test]
fn a_character_of_several_parts_keeps_the_published_ground_check() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let (mesh, _) = ground(&mut r, 1.0, 0.1, TriMeshFlags::empty());
    let parts = SharedShape::compound(vec![(Pose::from_translation(Vector::ZERO), SharedShape::ball(0.4))]);
    let c = KinematicCharacterController { up: Vector::Z, ..Default::default() };
    let at = Pose::from_translation(Vector::new(5.0, 5.0, 0.45));
    assert_eq!(c.grounded_on_mesh(&*parts, &at, &mesh, &Pose::from_translation(Vector::ZERO)), None);
}
