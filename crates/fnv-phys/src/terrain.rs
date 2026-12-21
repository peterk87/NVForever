//! Terrain collision: one triangle mesh per exterior cell from its landscape surface
//! (`fnv_world::land_surface`, docs/spec-notes/world.md §3): the LAND grid as stored, or
//! smoothed (#2149), the same surface the renderer draws.
//!
//! Vertices sit on the surface's grid (the 33 × 33 LAND grid, 128 units apart, or its
//! smoothed subdivision), relative to the cell's south-west corner (the collider is
//! translated there). Each grid square is split along its south-west → north-east
//! diagonal, the split the renderer uses (engine terrain, a [hypothesis] about the
//! original there too); [`height_at`] and `Surface::height_at` state the same surface
//! analytically and the tests check that the two agree. A triangle mesh rather than
//! rapier's heightfield: rapier 0.36's heightfield misses vertical rays that run exactly
//! along some grid lines [observed, physics.md §3], and ground probes at whole-grid
//! positions are common.

use fnv_world::land::{SIDE, SPACING};
use fnv_world::land_surface::{grid_height_at, grid_triangles, Surface};
use fnv_world::CELL_SIZE;
use rapier3d::geometry::{ColliderBuilder, TriMeshFlags};
use rapier3d::math::Vector;

/// Triangles of the LAND grid as stored, counter-clockwise seen from above (+z).
pub fn triangles() -> Vec<[u32; 3]> {
    grid_triangles(SIDE)
}

/// The terrain collider of the exterior cell at `grid`, placed in world space, on the LAND
/// grid as stored. `heights` is `fnv_world::Land::heights`: `SIDE * SIDE` world-unit
/// heights, row-major, rows south → north, columns west → east, from the cell's south-west
/// corner. Lengths are multiplied by `k` (rapier's internal unit per game unit, `PhysWorld`).
pub fn collider(grid: (i32, i32), heights: &[f32], k: f32) -> ColliderBuilder {
    assert_eq!(heights.len(), SIDE * SIDE, "LAND heights are {SIDE} x {SIDE}");
    collider_surface(grid, &Surface::stored(heights), k)
}

/// All surfaces of one resolution have identical xy and triangle order. Only
/// the vertex remap and edge lookup slots survive from one LAND to another.
/// Rebuild every normal and the full BVH with the actual heights.
fn surface_mesh(vertices: &[Vector], surface: &Surface) -> Option<rapier3d::parry::shape::TriMesh> {
    use rapier3d::parry::shape::TriMeshHeightLayout;
    use std::sync::OnceLock;
    type Plan = OnceLock<Option<TriMeshHeightLayout>>;
    static STORED: Plan = Plan::new();
    static TWICE: Plan = Plan::new();
    static FOUR: Plan = Plan::new();
    let layout = match surface.side() {
        33 => &STORED,
        65 => &TWICE,
        129 => &FOUR,
        _ => return None,
    };
    layout.get_or_init(|| TriMeshHeightLayout::new(vertices, &surface.triangles())).as_ref()?.build(vertices)
}

/// `NVF_PHYS_GRID_LAYOUT=0` builds every cell's collider from scratch, to compare.
fn layout_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PHYS_GRID_LAYOUT").map_or(true, |v| v.trim() != "0"))
}

/// The terrain collider of the exterior cell at `grid` on `surface` (stored or smoothed),
/// placed in world space; lengths multiplied by `k` as in [`collider`].
pub fn collider_surface(grid: (i32, i32), surface: &Surface, k: f32) -> ColliderBuilder {
    let vertices: Vec<_> = (0..surface.heights().len())
        .map(|i| {
            let [x, y, z] = surface.vertex(i);
            Vector::new(x, y, z) * k
        })
        .collect();
    let origin = Vector::new(grid.0 as f32 * CELL_SIZE, grid.1 as f32 * CELL_SIZE, 0.0) * k;
    if layout_enabled() {
        if let Some(mesh) = surface_mesh(&vertices, surface) {
            return ColliderBuilder::new(rapier3d::parry::shape::SharedShape::new(mesh)).translation(origin);
        }
    }
    ColliderBuilder::trimesh_with_flags(vertices, surface.triangles(), TriMeshFlags::FIX_INTERNAL_EDGES)
        .expect("the landscape grid is a valid mesh")
        .translation(origin)
}

/// Terrain height at (`x`, `y`) relative to the cell's south-west corner, on the surface
/// [`collider`] builds (`None` outside the cell). Independent of rapier, for checks.
pub fn height_at(heights: &[f32], x: f32, y: f32) -> Option<f32> {
    grid_height_at(heights, SIDE, SPACING, x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rapier3d::prelude::*;

    /// A bumpy, asymmetric surface so that axis swaps, flips and the diagonal all show.
    pub fn bumpy() -> Vec<f32> {
        (0..SIDE * SIDE)
            .map(|k| {
                let (r, c) = ((k / SIDE) as f32, (k % SIDE) as f32);
                3.0 * r + 0.5 * c + 40.0 * ((r * 0.7).sin() * (c * 1.3).cos()) + if (r as usize + c as usize).is_multiple_of(3) { 25.0 } else { 0.0 }
            })
            .collect()
    }

    #[test]
    fn binned_collision_trees_keep_their_leaves_and_change_flags() {
        use rapier3d::parry::{
            bounding_volume::Aabb,
            partitioning::{Bvh, BvhBuildStrategy, BvhWorkspace},
        };

        for n in [3, 4, 17, 128, 129, 2048] {
            for spread in [0.0, 1.0, 1024.0] {
                let aabbs: Vec<_> = (0..n)
                    .map(|i| {
                        let p = Vector::new((i % 7) as f32, (i / 7) as f32, ((i * 83) % 19) as f32) * spread;
                        Aabb::new(p, p + Vector::splat(2.0))
                    })
                    .collect();
                for stride in [1, 3] {
                    let ids = aabbs.iter().enumerate().map(|(i, aabb)| (stride * i, *aabb));
                    let mut tree = Bvh::from_iter(BvhBuildStrategy::Binned, ids);
                    tree.assert_well_formed();
                    tree.assert_is_depth_first();
                    assert_eq!(tree.changed_leaf_count(0), n as u32);
                    for (i, expected) in aabbs.iter().enumerate() {
                        let key = (i * stride) as u32;
                        let leaf = tree.leaf_node(key).unwrap();
                        assert_eq!(leaf.leaf_data(), Some(key));
                        assert_eq!(leaf.aabb(), *expected);
                    }
                    tree.refit(&mut BvhWorkspace::default());
                    tree.assert_well_formed();
                    assert_eq!(tree.changed_leaf_count(0), 0);
                }
            }
        }
    }

    #[test]
    fn a_fixed_xy_layout_rebuilds_all_terrain_normals_and_the_same_bvh() {
        use rapier3d::parry::shape::{TriMesh, TriMeshHeightLayout};
        let make = |h: &[f32]| {
            let s = Surface::stored(h);
            (0..h.len()).map(|i| Vector::from_array(s.vertex(i)) * (1.0 / 70.0)).collect::<Vec<_>>()
        };
        let flat = vec![0.0; SIDE * SIDE];
        let layout = TriMeshHeightLayout::new(&make(&flat), &triangles()).unwrap();
        let bits = |v: &Vector| v.to_array().map(f32::to_bits);
        for heights in [flat, bumpy(), bumpy().into_iter().map(|v| -v).collect()] {
            let vertices = make(&heights);
            let got = layout.build(&vertices).unwrap();
            let expected = TriMesh::with_flags(vertices, triangles(), TriMeshFlags::FIX_INTERNAL_EDGES).unwrap();
            assert_eq!(got.flags(), expected.flags());
            assert_eq!(got.indices(), expected.indices());
            assert!(got.vertices().iter().map(bits).eq(expected.vertices().iter().map(bits)));
            let a = got.pseudo_normals().unwrap();
            let b = expected.pseudo_normals().unwrap();
            assert!(a.vertices_pseudo_normal.iter().map(bits).eq(b.vertices_pseudo_normal.iter().map(bits)));
            assert!(a.edges_pseudo_normal.iter().flatten().map(bits).eq(b.edges_pseudo_normal.iter().flatten().map(bits)));
            assert!(format!("{:?}", got.bvh()) == format!("{:?}", expected.bvh()));
        }
    }

    #[test]
    fn height_pairs_keep_vertical_splits_and_nonstandard_triangle_orders() {
        use rapier3d::parry::shape::{TriMesh, TriMeshHeightLayout};
        let triangles = grid_triangles(9);
        let mut reordered = triangles.clone();
        reordered.swap(121, 127);
        for faces in [triangles.clone(), reordered, triangles[..127].to_vec(), triangles[..60].to_vec()] {
            for scale in [0.0, 0.1, 1.0, 500.0] {
                let vertices = (0..81).map(|i| {
                    let h = ((i * 23 + i * i) % 17) as f32 - 8.0;
                    Vector::new((i % 9) as f32, (i / 9) as f32, scale * h)
                }).collect::<Vec<_>>();
                let layout = TriMeshHeightLayout::new(&vertices, &faces).unwrap();
                let result = layout.build(&vertices).unwrap();
                let reference = TriMesh::with_flags(vertices, faces.clone(), TriMeshFlags::FIX_INTERNAL_EDGES).unwrap();
                assert_eq!(result.indices(), reference.indices());
                assert!(format!("{:?}", result.bvh()) == format!("{:?}", reference.bvh()));
                let bits = |v: &Vector| v.to_array().map(f32::to_bits);
                let a = result.pseudo_normals().unwrap();
                let b = reference.pseudo_normals().unwrap();
                assert!(a.vertices_pseudo_normal.iter().map(bits).eq(b.vertices_pseudo_normal.iter().map(bits)));
                assert!(a.edges_pseudo_normal.iter().flatten().map(bits).eq(b.edges_pseudo_normal.iter().flatten().map(bits)));
            }
        }
    }

    #[test]
    fn a_fixed_xy_layout_rejects_changed_scale_and_nonfinite_heights() {
        use rapier3d::parry::shape::TriMeshHeightLayout;
        let mut v = [Vector::ZERO, Vector::X, Vector::Y];
        let indices = [[0, 1, 2]];
        let layout = TriMeshHeightLayout::new(&v, &indices).unwrap();
        assert!(layout.build(&v[..2]).is_none());
        v[1].x = 2.0;
        assert!(layout.build(&v).is_none());
        v[1] = Vector::X;
        v[1].z = f32::INFINITY;
        assert!(layout.build(&v).is_none());
        v[1] = Vector::Z;
        assert!(TriMeshHeightLayout::new(&v, &indices).is_none());
    }

    #[test]
    fn analytic_corners_and_diagonal() {
        let h = bumpy();
        assert_eq!(height_at(&h, 0.0, 0.0), Some(h[0]));
        assert_eq!(height_at(&h, CELL_SIZE, 0.0), Some(h[SIDE - 1]));
        assert_eq!(height_at(&h, 0.0, CELL_SIZE), Some(h[(SIDE - 1) * SIDE]));
        assert_eq!(height_at(&h, CELL_SIZE, CELL_SIZE), Some(h[SIDE * SIDE - 1]));
        // Midpoint of a square lies on the SW–NE diagonal: the mean of SW and NE.
        let mid = height_at(&h, SPACING * 0.5, SPACING * 0.5).unwrap();
        assert!((mid - (h[0] + h[SIDE + 1]) / 2.0).abs() < 1e-4);
        assert_eq!(height_at(&h, -1.0, 5.0), None);
    }

    #[test]
    fn heightfield_matches_analytic_surface() {
        let h = bumpy();
        let grid = (-3, 2);
        let mut world = PhysicsWorld::default();
        world.insert_collider(collider(grid, &h, 1.0), None);
        world.detect_collisions(&(), &());
        let (x0, y0) = (grid.0 as f32 * CELL_SIZE, grid.1 as f32 * CELL_SIZE);
        let mut n = 0;
        // Points inside squares (both triangles) and on vertex columns; the outer border
        // belongs to the neighbouring cell as much as to this one.
        for k in 0..400 {
            let x = 1.0 + (k as f32 * 97.31) % (CELL_SIZE - 2.0);
            let y = 1.0 + (k as f32 * 61.17 + 13.0) % (CELL_SIZE - 2.0);
            for (x, y) in [(x, y), ((k % 31 + 1) as f32 * SPACING, y)] {
                let want = height_at(&h, x, y).unwrap();
                let ray = Ray::new(Vector::new(x0 + x, y0 + y, 10_000.0), Vector::new(0.0, 0.0, -1.0));
                let (_, toi) = world.cast_ray(&ray, 20_000.0, true, QueryFilter::default()).unwrap_or_else(|| panic!("ray misses terrain at ({x}, {y})"));
                let got = 10_000.0 - toi;
                assert!((got - want).abs() < 0.05, "at ({x}, {y}): physics {got}, analytic {want}");
                n += 1;
            }
        }
        assert_eq!(n, 800);
    }

    /// The smoothed surface collides where it is drawn: rays down hit its own heights,
    /// for each mode and subdivision, at arbitrary points and along the fine grid lines.
    #[test]
    fn smoothed_collider_matches_the_surface() {
        use fnv_world::land_surface::{SmoothMode, SmoothParams};
        let h = bumpy();
        let mut block: fnv_world::land_surface::Block = [[None; 3]; 3];
        block[1][1] = Some(&h);
        for mode in [SmoothMode::Interpolate, SmoothMode::Fit, SmoothMode::DETAIL] {
            for (subdiv, max_deviation) in [(2, 8.0), (4, 16.0)] {
                let p = SmoothParams { mode, subdiv, max_deviation };
                let s = Surface::smoothed(&block, p).unwrap();
                let grid = (4, -1);
                let mut world = PhysicsWorld::default();
                world.insert_collider(collider_surface(grid, &s, 1.0), None);
                world.detect_collisions(&(), &());
                let (x0, y0) = (grid.0 as f32 * CELL_SIZE, grid.1 as f32 * CELL_SIZE);
                let inner = s.side() - 2;
                for k in 0..400 {
                    let x = 1.0 + (k as f32 * 97.31) % (CELL_SIZE - 2.0);
                    let y = 1.0 + (k as f32 * 61.17 + 13.0) % (CELL_SIZE - 2.0);
                    // Arbitrary, on a fine grid line, on a stored vertex's column.
                    for (x, y) in [(x, y), ((k % inner + 1) as f32 * s.spacing(), y), ((k % 31 + 1) as f32 * SPACING, y)] {
                        let want = s.height_at(x, y).unwrap();
                        let ray = Ray::new(Vector::new(x0 + x, y0 + y, 10_000.0), Vector::new(0.0, 0.0, -1.0));
                        let (_, toi) = world.cast_ray(&ray, 20_000.0, true, QueryFilter::default()).unwrap_or_else(|| panic!("{p:?}: ray misses terrain at ({x}, {y})"));
                        let got = 10_000.0 - toi;
                        assert!((got - want).abs() < 0.05, "{p:?} at ({x}, {y}): physics {got}, surface {want}");
                    }
                }
            }
        }
    }

    /// Off: the stored surface gives the collider it always did.
    #[test]
    fn stored_surface_is_the_land_grid() {
        let h = bumpy();
        let s = Surface::stored(&h);
        assert_eq!(s.triangles(), triangles());
        for (i, &z) in h.iter().enumerate() {
            assert_eq!(s.vertex(i), [(i % SIDE) as f32 * SPACING, (i / SIDE) as f32 * SPACING, z]);
        }
    }
}
