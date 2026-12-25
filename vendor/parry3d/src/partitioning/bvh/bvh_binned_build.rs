use super::bvh_tree::{BvhBuildStrategy, BvhNodeIndex, BvhNodeWide};
use super::{Bvh, BvhNode, BvhWorkspace};
use crate::bounding_volume::{Aabb, BoundingVolume};
use crate::math::{Real, VectorExt};

impl Bvh {
    /// Fully rebuilds this BVH using the given strategy.
    ///
    /// This rebuilds a BVH with the same leaves, but different intermediate nodes and depth using
    /// the specified building strategy.
    pub fn rebuild(&mut self, workspace: &mut BvhWorkspace, strategy: BvhBuildStrategy) {
        if self.nodes.len() < 2 {
            // Nothing to rebuild if the tree is empty or only contains the root.
            // This takes care of the case where we have a partial root too.
            return;
        }

        workspace.rebuild_leaves.clear();
        for node in self.nodes.iter() {
            if node.left.is_leaf() {
                workspace.rebuild_leaves.push(node.left);
            }
            if node.right.is_leaf() {
                workspace.rebuild_leaves.push(node.right);
            }
        }

        self.nodes.clear();
        self.parents.clear();
        self.free_wide_nodes.clear();
        self.nodes.push(BvhNodeWide::zeros());
        self.parents.push(BvhNodeIndex::default());

        match strategy {
            BvhBuildStrategy::Binned => self.rebuild_range_binned(0, &mut workspace.rebuild_leaves),
            BvhBuildStrategy::Ploc => self.rebuild_range_ploc(0, &mut workspace.rebuild_leaves),
        }
    }

    pub(crate) fn rebuild_range_binned(&mut self, target_node_id: u32, leaves: &mut [BvhNode]) {
        // Only one partition is live at a time. Reuse the same labels
        // at every level and keep small rebuilds allocation-free.
        const LOCAL: usize = 128;
        if leaves.len() <= LOCAL {
            self.rebuild_labelled(target_node_id, leaves, &mut [0; LOCAL]);
        } else {
            let mut labels = alloc::vec![0; leaves.len()];
            self.rebuild_labelled(target_node_id, leaves, &mut labels);
        }
    }

    fn rebuild_labelled(&mut self, target_node_id: u32, leaves: &mut [BvhNode], labels: &mut [u8]) {
        let mid = Self::binned_split(leaves, labels);
        // Recurse.
        let (left_leaves, right_leaves) = leaves.split_at_mut(mid);

        assert!(!left_leaves.is_empty() && !right_leaves.is_empty());

        // Recurse.
        if left_leaves.len() == 1 {
            let target = &mut self.nodes[target_node_id as usize];
            target.left = left_leaves[0];

            if target.left.is_leaf() {
                self.leaf_node_indices[target.left.children as usize] =
                    BvhNodeIndex::left(target_node_id);
            } else {
                self.parents[target.left.children as usize] = BvhNodeIndex::left(target_node_id);
            }
        } else {
            let left_id = self.nodes.len() as u32;
            self.nodes.push(BvhNodeWide::zeros());
            self.parents.push(BvhNodeIndex::left(target_node_id));
            self.rebuild_labelled(left_id, left_leaves, labels);
            self.nodes[target_node_id as usize].left = self.nodes[left_id as usize].merged(left_id);
        }

        if right_leaves.len() == 1 {
            let target = &mut self.nodes[target_node_id as usize];
            target.right = right_leaves[0];

            if target.right.is_leaf() {
                self.leaf_node_indices[target.right.children as usize] =
                    BvhNodeIndex::right(target_node_id);
            } else {
                self.parents[target.right.children as usize] = BvhNodeIndex::right(target_node_id);
            }
        } else {
            let right_id = self.nodes.len() as u32;
            self.nodes.push(BvhNodeWide::zeros());
            self.parents.push(BvhNodeIndex::right(target_node_id));
            self.rebuild_labelled(right_id, right_leaves, labels);
            self.nodes[target_node_id as usize].right =
                self.nodes[right_id as usize].merged(right_id);
        }
    }

    fn binned_split(leaves: &mut [BvhNode], labels: &mut [u8]) -> usize {
        // PERF: calculate an optimal bin count dynamically based on the number of leaves to split?
        //       The paper suggests (4 + 2 * sqrt(num_leaves).floor()).min(16)
        const NUM_BINS: usize = 8;
        const BIN_EPSILON: Real = 1.0e-5;

        assert!(leaves.len() > 1);

        let centroid_aabb = Aabb::from_points(leaves.iter().map(|node| node.center()));
        let bins_axis = centroid_aabb.extents().max_position();
        let bins_range = [
            centroid_aabb.mins.vget(bins_axis),
            centroid_aabb.maxs.vget(bins_axis),
        ];

        // Compute bins characteristics.
        let k1 = NUM_BINS as Real * (1.0 - BIN_EPSILON) / (bins_range[1] - bins_range[0]);
        let k0 = bins_range[0];
        // NOTE: the clamp guards against degenerate leaf AABBs, whose non-finite or very
        //       large coordinates would push the bin index outside [0, NUM_BINS - 1]
        //       (the unsigned cast saturates).
        let bin_id_unclamped = |center: Real| (k1 * (center - k0)) as u32 as usize;
        if leaves.len() == 2 {
            // The split must have one child on each side. Keep the same bin
            // order as the full cost scan, including coincident centers.
            let first = bin_id_unclamped(leaves[0].center().vget(bins_axis)).min(NUM_BINS - 1);
            let second = bin_id_unclamped(leaves[1].center().vget(bins_axis)).min(NUM_BINS - 1);
            if first <= second {
                return 1;
            }
            // With only the end bins occupied every plane gives this
            // same split, including the default when the cost overflows.
            if second == 0 && first == NUM_BINS - 1 {
                leaves.swap(0, 1);
                return 1;
            }
            // Let the regular cost scan handle out-of-range arithmetic.
        }
        let mut bins = [BvhBin::default(); NUM_BINS];
        // The bucket ID is in 0..8 after clamping.
        let labels = &mut labels[..leaves.len()];
        for (leaf, label) in leaves.iter().zip(labels.iter_mut()) {
            let bin_id = bin_id_unclamped(leaf.center().vget(bins_axis)).min(NUM_BINS - 1);
            *label = bin_id as u8;
            let bin = &mut bins[bin_id];
            bin.aabb.merge(&leaf.aabb());
            bin.leaf_count += 1;
        }

        // If the middle bins are empty, every split has the same sets
        // of leaves. The first plane wins ties and is also the default
        // when none of the costs is less than Real::MAX.
        let (best_plane, best_leaf_count) =
            if bins[0].leaf_count + bins[NUM_BINS - 1].leaf_count == leaves.len() as u32 {
                (0, bins[0].leaf_count)
            } else {
                Self::choose_bin_plane(&bins)
            };

        // With the splitting plane selected, sort & split the leaves in place.
        let mut mid = best_leaf_count as usize;

        // In degenerate cases where all the node end up on the same bin,
        // just split the range in two.
        if mid == 0 || mid == leaves.len() {
            mid = leaves.len() / 2;
        } else {
            // Sort in-place.
            // Each cursor advances after a swap. Neither label is
            // inspected again, so the labels themselves need no swapping.
            let mut left_id = 0;
            let mut right_id = mid;

            'outer: while left_id != mid && right_id != leaves.len() {
                while usize::from(labels[left_id]) <= best_plane {
                    left_id += 1;

                    if left_id == mid {
                        break 'outer;
                    }
                }

                while usize::from(labels[right_id]) > best_plane {
                    right_id += 1;

                    if right_id == leaves.len() {
                        break 'outer;
                    }
                }

                leaves.swap(left_id, right_id);
                left_id += 1;
                right_id += 1;
            }
        }
        mid
    }

    // Keep the full cost scan out of the small-node path.
    #[inline(never)]
    fn choose_bin_plane<const NUM_BINS: usize>(bins: &[BvhBin; NUM_BINS]) -> (usize, u32) {
        let mut best_plane = 0;
        let mut best_leaf_count = bins[0].leaf_count;
        let mut right_merges = *bins;
        let mut right_acc = bins[NUM_BINS - 1];
        for i in 1..NUM_BINS - 1 {
            right_acc.aabb.merge(&right_merges[NUM_BINS - 1 - i].aabb);
            right_acc.leaf_count += &right_merges[NUM_BINS - 1 - i].leaf_count;
            right_merges[NUM_BINS - 1 - i] = right_acc;
        }
        let mut best_cost = Real::MAX;
        let mut left_merge = bins[0];
        for i in 0..NUM_BINS - 1 {
            let right = &right_merges[i + 1];
            let cost = left_merge.aabb.volume() * left_merge.leaf_count as Real
                + right.aabb.volume() * right.leaf_count as Real;
            if cost < best_cost {
                best_cost = cost;
                best_plane = i;
                best_leaf_count = left_merge.leaf_count;
            }
            left_merge.aabb.merge(&bins[i + 1].aabb);
            left_merge.leaf_count += bins[i + 1].leaf_count;
        }

        (best_plane, best_leaf_count)
    }
}

#[derive(Copy, Clone, Debug)]
struct BvhBin {
    aabb: Aabb,
    leaf_count: u32,
}

impl Default for BvhBin {
    fn default() -> Self {
        Self {
            aabb: Aabb::new_invalid(),
            leaf_count: 0,
        }
    }
}

// A height mesh splits each square into two consecutive triangles. While
// splitting on x or y their bounding-box centres always go to the same bin.
// The ordinary partition swaps the first misplaced leaf on the left with
// the first on the right. Both cursors start on pair boundaries, so the
// very next swap moves the other two leaves and preserves both pairs.
//
// Use the same pending-leaf space as the unpaired builder. In this scratch
// slice only, the second leaf's duplicate x/y fields hold the two centre
// bounds. Restore its box before publishing a node or doing a vertical split.
#[cfg(feature = "dim3")]
mod height_pairs {
    use super::{Aabb, BoundingVolume, Bvh, BvhBin, BvhNode, BvhNodeIndex, BvhNodeWide, VectorExt};
    use crate::math::Vector;
    use alloc::vec::Vec;

    type Pair = [BvhNode; 2];

    fn pack(a: Aabb, b: Aabb, first: u32) -> Option<Pair> {
        let ca = a.center();
        let cb = b.center();
        // Degenerate and arbitrary height layouts can always use the generic builder.
        if !ca.is_finite()
            || !cb.is_finite()
            || a.mins.x.to_bits() != b.mins.x.to_bits()
            || a.mins.y.to_bits() != b.mins.y.to_bits()
            || a.maxs.x.to_bits() != b.maxs.x.to_bits()
            || a.maxs.y.to_bits() != b.maxs.y.to_bits()
        {
            return None;
        }
        let mut left = BvhNode::leaf(a, first);
        let mut right = BvhNode::leaf(b, first + 1);
        left.data.resolve_pending_change();
        right.data.resolve_pending_change();
        right.mins = ca.min(cb);
        right.maxs = Vector::new(b.mins.z, b.maxs.z, ca.z.max(cb.z));
        Some([left, right])
    }

    fn restore([left, right]: &mut Pair) {
        let z = right.maxs;
        right.mins = Vector::new(left.mins.x, left.mins.y, z.x);
        right.maxs = Vector::new(left.maxs.x, left.maxs.y, z.y);
    }

    fn centres([_, packed]: &Pair) -> Aabb {
        let low = packed.mins;
        Aabb::new(low, Vector::new(low.x, low.y, packed.maxs.z))
    }

    fn bounds([first, packed]: &Pair) -> Aabb {
        let mut both = first.aabb();
        both.mins.z = both.mins.z.min(packed.maxs.x);
        both.maxs.z = both.maxs.z.max(packed.maxs.y);
        both
    }

    impl Bvh {
        pub(crate) fn from_height_pairs(count: usize, get: impl Fn(usize) -> Aabb) -> Option<Self> {
            if count < 64 || !count.is_multiple_of(2) || count > u32::MAX as usize {
                return None;
            }
            let mut pairs = Vec::with_capacity(count / 2);
            for i in (0..count).step_by(2) {
                pairs.push(pack(get(i), get(i + 1), i as u32)?);
            }
            let mut tree = Self::new();
            tree.nodes.reserve(count - 1);
            tree.parents.reserve(count);
            tree.nodes.push(BvhNodeWide::zeros());
            tree.parents.push(BvhNodeIndex::default());
            tree.leaf_node_indices.reserve_len(count);
            for i in 0..count {
                let _ = tree.leaf_node_indices.insert(i, BvhNodeIndex::default());
            }
            tree.build_height_pairs(0, &mut pairs, &mut alloc::vec![0; count]);
            Some(tree)
        }

        fn build_height_pairs(&mut self, id: u32, pairs: &mut [Pair], labels: &mut [u8]) {
            if pairs.len() == 1 {
                let mut pair = pairs[0];
                restore(&mut pair);
                // Only z can differ. In ascending order or a tie the original
                // two-leaf split never swaps. For a reversed pair check that
                // the high centre reaches the end bin, as in binned_split.
                let dz = pair[0].center().z - pair[1].center().z;
                if dz > 0.0 {
                    if (8.0 * (1.0 - 1.0e-5) / dz * dz) as u32 >= 7 {
                        pair.swap(0, 1);
                    } else {
                        let _ = Self::binned_split(&mut pair, labels);
                    }
                }
                let node = &mut self.nodes[id as usize];
                [node.left, node.right] = pair;
                self.leaf_node_indices[node.left.children as usize] = BvhNodeIndex::left(id);
                self.leaf_node_indices[node.right.children as usize] = BvhNodeIndex::right(id);
                return;
            }

            let Some(mid) = Self::split_height_pairs(pairs, labels) else {
                // A z split can separate the triangles. Also use the general
                // path if a degenerate split could bisect a pair.
                for pair in pairs.iter_mut() {
                    restore(pair);
                }
                self.rebuild_labelled(id, pairs.as_flattened_mut(), labels);
                return;
            };
            let (left, right) = pairs.split_at_mut(mid);
            let l = self.nodes.len() as u32;
            self.nodes.push(BvhNodeWide::zeros());
            self.parents.push(BvhNodeIndex::left(id));
            self.build_height_pairs(l, left, labels);
            self.nodes[id as usize].left = self.nodes[l as usize].merged(l);
            let r = self.nodes.len() as u32;
            self.nodes.push(BvhNodeWide::zeros());
            self.parents.push(BvhNodeIndex::right(id));
            self.build_height_pairs(r, right, labels);
            self.nodes[id as usize].right = self.nodes[r as usize].merged(r);
        }

        fn split_height_pairs(pairs: &mut [Pair], labels: &mut [u8]) -> Option<usize> {
            let mut extent = centres(&pairs[0]);
            for pair in &pairs[1..] {
                extent.merge(&centres(pair));
            }
            let axis = extent.extents().max_position();
            if axis == 2 {
                return None;
            }
            let low = extent.mins.vget(axis);
            let scale = 8.0 * (1.0 - 1.0e-5) / (extent.maxs.vget(axis) - low);
            let bin = |p: &Pair| ((scale * (p[1].mins.vget(axis) - low)) as u32 as usize).min(7);
            if pairs.len() == 2 {
                let a = bin(&pairs[0]);
                let b = bin(&pairs[1]);
                if a <= b {
                    return Some(1);
                }
                if a == 7 && b == 0 {
                    pairs.swap(0, 1);
                    return Some(1);
                }
            }
            let mut bins = [BvhBin::default(); 8];
            let labels = &mut labels[..pairs.len()];
            for (pair, label) in pairs.iter().zip(labels.iter_mut()) {
                let at = bin(pair);
                *label = at as u8;
                bins[at].aabb.merge(&bounds(pair));
                bins[at].leaf_count += 2;
            }
            let (plane, leaves) =
                if bins[0].leaf_count + bins[7].leaf_count == pairs.len() as u32 * 2 {
                    (0, bins[0].leaf_count)
                } else {
                    Self::choose_bin_plane(&bins)
                };
            let mid = leaves as usize / 2;
            if mid == 0 || mid == pairs.len() {
                return None;
            }
            let mut left = 0;
            let mut right = mid;
            while left < mid && right < pairs.len() {
                if usize::from(labels[left]) <= plane {
                    left += 1;
                } else if usize::from(labels[right]) > plane {
                    right += 1;
                } else {
                    pairs.swap(left, right);
                    left += 1;
                    right += 1;
                }
            }
            Some(mid)
        }
    }
}
