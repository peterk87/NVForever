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

// An unchanged included leaf opposite a changed included one is still
// eligible. A whole branch can be quiet for contacts even when most of
// its leaves moved. Check this after both kinds of refit and re-insertion.
#[test]
fn changed_query_only_subtrees_do_not_hide_mixed_contacts() {
    let mut tree = Bvh::new();
    let mut work = BvhWorkspace::default();
    let mut previous = Vec::new();
    let mut kept = 0;
    for round in 0..64u32 {
        let mut current = Vec::new();
        for i in 0..128u32 {
            // The left group is mostly query-only. Move one contact leaf
            // across both groups periodically, keeping other partners still.
            if round != 0 && i >= 88 && i != 100 {
                continue;
            }
            let x = if i == 100 {
                (round % 20) as f32
            } else {
                (i / 8) as f32
            };
            let y = ((i + round) % 7) as f32 * 0.3;
            let p = Vector::new(x, y, 0.0);
            let r = Vector::splat(0.7);
            let bounds = Aabb::new(p - r, p + r);
            if round % 5 == 4 {
                tree.reinsert_or_update_with_change_detection(bounds, i, 0.04);
            } else {
                tree.insert_or_update_partially(bounds, i, 0.04);
            }
            current.push(i);
        }
        if round % 8 == 0 {
            tree.refit(&mut work);
        } else {
            tree.refit_partial(&previous, &current);
        }
        previous = current;
        let include = |i: u32| i >= 88 || i == round;
        let mut expected = Vec::new();
        tree.traverse_bvtt_single_tree::<true>(&mut work, &mut |a, b| {
            if include(a) && include(b) {
                expected.push((a, b));
            }
        });
        let mut filtered = Vec::new();
        tree.traverse_bvtt_single_tree_filtered::<true>(&mut work, include, &mut |a, b| {
            filtered.push((a, b))
        });
        assert_eq!(filtered, expected, "round {round}");
        kept += filtered.len();
    }
    assert!(kept > 0);
}
