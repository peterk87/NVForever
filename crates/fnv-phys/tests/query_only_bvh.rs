//! The game's serial broad phase may skip leaves only if the original
//! contact filter rejects every pair containing them. Ray queries use the
//! same tree, including these leaves.
use rapier3d::geometry::{Group, InteractionGroups, InteractionTestMode};
use rapier3d::math::Vector;
use rapier3d::parry::bounding_volume::Aabb;
use rapier3d::parry::partitioning::{Bvh, BvhWorkspace};

fn verify<const CHANGED: bool>(bvh: &Bvh, work: &mut BvhWorkspace, round: u32) -> (usize, usize) {
    let mut all = Vec::new();
    bvh.traverse_bvtt_single_tree::<CHANGED>(work, &mut |a, b| all.push((a, b)));
    let mut kept = 0;
    for mask in [0u32, 1, 2, 4, 7, 12, 15, 16] {
        let take = |i: u32| ((i.wrapping_mul(23773819) ^ (i >> 3) ^ (round * 41)) & 15) < mask;
        let wanted = all
            .iter()
            .copied()
            .filter(|&(a, b)| take(a) && take(b))
            .collect::<Vec<_>>();
        let mut found = Vec::new();
        bvh.traverse_bvtt_single_tree_filtered::<CHANGED>(work, take, &mut |a, b| {
            found.push((a, b))
        });
        assert_eq!(wanted, found, "round {round}, mask {mask}");
        kept += found.len();
    }
    (all.len() * 8, kept)
}
#[test]
fn ignoring_query_only_leaves_keeps_the_original_pair_order() {
    let mut w = BvhWorkspace::default();
    let mut tree = Bvh::new();
    let mut count = (0, 0);
    let mut seed = 133u64;
    let mut draw = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as u32
    };
    for round in 0..180 {
        let n = match round % 30 {
            0 => {
                tree = Bvh::new();
                0
            }
            1 => 1,
            2 => 2,
            3 => 130,
            4 => 240,
            _ => 25,
        };
        for _ in 0..n {
            let k = draw() % 500;
            if draw().is_multiple_of(10) {
                tree.remove(k);
                continue;
            }
            let p = Vector::new(
                (draw() % 24) as f32,
                (draw() % 24) as f32,
                (draw() % 6) as f32,
            );
            let r = Vector::splat(0.3 + (draw() % 31) as f32 * 0.13);
            tree.insert_or_update_partially(Aabb::new(p - r, p + r), k, 0.);
        }
        tree.refit(&mut w);
        for (a, b) in [
            verify::<true>(&tree, &mut w, round),
            verify::<false>(&tree, &mut w, round),
        ] {
            count.0 += a;
            count.1 += b;
        }
    }
    assert!(count.1 > 0 && count.0 > count.1);
}

#[test]
fn a_group_with_no_members_and_no_mask_never_interacts() {
    let ignored = InteractionGroups::none();
    for mode in [InteractionTestMode::And, InteractionTestMode::Or] {
        for membership in [Group::NONE, Group::GROUP_1, Group::ALL] {
            for filter in [Group::NONE, Group::GROUP_1, Group::ALL] {
                let other = InteractionGroups::new(membership, filter, mode);
                assert!(!ignored.test(other));
                assert!(!other.test(ignored));
            }
        }
    }
}
