//! Shared loops (`bevy_ecs::nvf_share`, engine/vendor/README.md): each piece is done once, a
//! busy pool holds nobody up, and the parallel queries over them see every row once.

use bevy::ecs::nvf_share::{set_shared_loops, share, share_chunks, share_chunks_mut, share_map};
use bevy::ecs::prelude::*;
use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::time::{Duration, Instant};

/// The tests share the process's pool, and some fill it up.
static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn pool() -> std::sync::MutexGuard<'static, ()> {
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());
    ALONE.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn every_piece_is_done_once() {
    let _alone = pool();
    let once = |count: usize| {
        let done: Vec<AtomicU32> = (0..count).map(|_| AtomicU32::new(0)).collect();
        share(count, |n| {
            done[n].fetch_add(1, Relaxed);
        });
        assert!(done.iter().all(|d| d.load(Relaxed) == 1), "{count} pieces");
    };
    for on in [true, false] {
        set_shared_loops(on);
        for count in (0..70).chain([500, 4000]) {
            once(count);
        }
        // From several threads at a time, and from inside a piece.
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| (0..2000).for_each(|k| once(k % 9)));
            }
        });
        let sums = share_map(20, |n| share_map(30, |m| n * m).into_iter().sum::<usize>());
        assert_eq!(sums, (0..20).map(|n| n * 435).collect::<Vec<_>>());
        let mut all: Vec<u32> = (0..1003).collect();
        let firsts = share_chunks_mut(&mut all, 10, |chunk| {
            chunk.iter_mut().for_each(|x| *x *= 2);
            chunk[0]
        });
        assert_eq!(firsts, (0..101).map(|n| n * 20).collect::<Vec<_>>());
        assert_eq!(share_chunks(&all, 100, |chunk| chunk.iter().sum::<u32>()).iter().sum::<u32>(), 1002 * 1003);
        assert_eq!(share_chunks(&all[..0], 5, |c| c.len()), Vec::<usize>::new());
    }
    set_shared_loops(true);
}

#[test]
fn a_panic_comes_out_after_everyone_has_stopped() {
    let _alone = pool();
    for bad in 0..40 {
        let (inside, after) = (AtomicU32::new(0), AtomicBool::new(false));
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            share(40, |n| {
                assert!(!after.load(SeqCst), "a piece began after the panic came out");
                inside.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_micros(20));
                inside.fetch_sub(1, SeqCst);
                if n == bad {
                    std::panic::resume_unwind(Box::new(n));
                }
            });
        }));
        after.store(true, SeqCst);
        assert_eq!(*caught.unwrap_err().downcast::<usize>().unwrap(), bad);
        assert_eq!(inside.load(SeqCst), 0);
    }
    share(3, |_| {});
}

/// Everyone in the pool is in somebody else's long task, and more of those wait: the loop is
/// done at once by the thread that asks, which takes none of them.
#[test]
fn a_busy_pool_holds_nobody_up() {
    let _alone = pool();
    let (go, begun) = (std::sync::Arc::new(AtomicBool::new(false)), std::sync::Arc::new(AtomicU32::new(0)));
    let me = std::thread::current().id();
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let (go, begun) = (go.clone(), begun.clone());
            ComputeTaskPool::get().spawn(async move {
                begun.fetch_add(1, SeqCst);
                while !go.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                std::thread::current().id()
            })
        })
        .collect();
    while begun.load(SeqCst) < 3 {
        std::thread::yield_now();
    }
    let done = AtomicU32::new(0);
    for _ in 0..50 {
        share(8, |_| {
            assert_eq!(std::thread::current().id(), me);
            done.fetch_add(1, Relaxed);
        });
    }
    assert_eq!((done.load(Relaxed), begun.load(SeqCst)), (400, 3));
    go.store(true, SeqCst);
    for task in tasks {
        assert_ne!(bevy::tasks::block_on(task), me);
    }
}

#[derive(Component, Clone, Copy)]
struct Seen(u32);
#[derive(Component)]
struct Number(u64);
#[derive(Component)]
struct Kind<const N: usize>;
#[derive(Component)]
#[component(storage = "SparseSet")]
struct Loose;

#[test]
fn the_parallel_queries_see_every_row_once() {
    let _alone = pool();
    for (round, on) in [(0u32, true), (1, true), (2, false), (3, true)] {
        set_shared_loops(on);
        let mut world = World::new();
        let (mut entities, mut x) = (Vec::new(), 77 + round);
        for n in 0..[3, 900, 5000, 5000][round as usize] {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut e = world.spawn((Seen(0), Number(n)));
            // Tables of very different lengths, and archetypes that share one.
            match (x >> 16) % 23 {
                0..=9 => {}
                10..=16 => drop(e.insert(Kind::<0>)),
                17..=19 => drop(e.insert(Kind::<1>)),
                20 => drop(e.insert(Kind::<2>)),
                21 => drop(e.insert((Kind::<0>, Kind::<1>))),
                _ => drop(e.insert(Loose)),
            }
            entities.push(e.id());
        }
        let count = entities.len() as u32;
        let sum = |numbers: u64| assert_eq!(numbers, u64::from(count) * (u64::from(count) - 1) / 2);
        let total = std::sync::atomic::AtomicU64::new(0);

        world.query::<(&mut Seen, &Number)>().par_iter_mut(&mut world).for_each(|(mut seen, number)| {
            seen.0 += 1;
            total.fetch_add(number.0, Relaxed);
        });
        sum(total.swap(0, Relaxed));
        // By archetype, with a value of each batch's own.
        world.query_filtered::<(&mut Seen, &Number), Without<Loose>>().par_iter_mut(&mut world).for_each_init(|| 0u64, |own, (mut seen, number)| {
            *own += number.0;
            seen.0 += 1;
        });
        world.query_filtered::<&mut Seen, With<Loose>>().par_iter_mut(&mut world).for_each(|mut seen| seen.0 += 1);
        world.query::<(&Seen, &Number)>().query(&world).par_iter_many(&entities).for_each(|row| {
            let (seen, number) = row.unwrap();
            assert_eq!(seen.0, 2);
            total.fetch_add(number.0, Relaxed);
        });
        sum(total.swap(0, Relaxed));
        let unique: bevy::ecs::entity::EntityHashSet = entities.iter().copied().collect();
        world.query::<(&mut Seen, &Number)>().query_mut(&mut world).par_iter_many_unique_mut(unique).for_each(|row| {
            let (mut seen, number) = row.unwrap();
            seen.0 += 1;
            total.fetch_add(number.0, Relaxed);
        });
        sum(total.swap(0, Relaxed));
        // Upstream's debug check in `fetch_contiguous` compares a part of a table with all of it.
        if !cfg!(debug_assertions) {
            world.query::<(&Seen, &Number)>().contiguous_par_iter(&world).unwrap().for_each(|(seen, numbers)| {
                assert!(seen.iter().all(|s| s.0 == 3));
                total.fetch_add(numbers.iter().map(|n| n.0).sum(), Relaxed);
            });
            sum(total.swap(0, Relaxed));
        }
    }
    set_shared_loops(true);
}

/// `cargo test --release -p nvf-assets --test shared_loops -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn time_a_loop() {
    let _alone = pool();
    let work = |us: u64| {
        let t = Instant::now();
        while t.elapsed() < Duration::from_micros(us) {
            std::hint::spin_loop();
        }
    };
    for busy in [false, true] {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let others = busy.then(|| {
            let stop = stop.clone();
            // Somebody else's tasks of a millisecond, always some waiting.
            std::thread::spawn(move || {
                while !stop.load(Relaxed) {
                    let tasks: Vec<_> = (0..4).map(|_| ComputeTaskPool::get().spawn(async move { work(1000) })).collect();
                    tasks.into_iter().for_each(bevy::tasks::block_on);
                }
            })
        });
        for (count, us) in [(4, 2), (4, 20), (16, 20), (4, 200)] {
            for on in [false, true] {
                set_shared_loops(on);
                let mut times: Vec<_> = (0..300)
                    .map(|_| {
                        std::thread::sleep(Duration::from_micros(300));
                        let t = Instant::now();
                        share(count, |_| work(us));
                        t.elapsed().as_nanos() as f64 / 1e3
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                println!(
                    "pool {}, {count} pieces of {us} us, {}: middle {:.0} us, worst of a hundred {:.0} us",
                    if busy { "busy" } else { "idle" },
                    if on { "shared" } else { "scope " },
                    times[150],
                    times[297]
                );
            }
        }
        stop.store(true, Relaxed);
        if let Some(o) = others {
            o.join().unwrap();
        }
    }
    set_shared_loops(true);
}
