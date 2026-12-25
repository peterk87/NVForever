//! Several prepared cells in one frame at a door's full black, none in a frame with no room for
//! one (`crate::frame_budget`), and which frames physics steps in ([`StepFrames`]), over the
//! made-up cells: no game data.

use super::*;
use crate::frame_budget::Mode;
use crate::seamless::SwapMode;
use bevy::ecs::system::RunSystemOnce;
use std::time::Duration;

const LONG: Duration = Duration::from_secs(3600);

/// The first cell in, its eight neighbours prepared and not put in yet.
fn eight_prepared(ctx: &LoadCtx) -> PhysState {
    let mut p = state(true);
    p.stream(ctx, centre(0, 0), CELLS_PER_FRAME);
    p.loader.run_manual(true);
    p
}

/// However many cells the black's frames take, they go in in the same order and give the same
/// world, bit for bit, as one a frame; a frame whose time is up already still takes one.
#[test]
fn cells_put_in_together_give_the_world_one_a_frame_gives() {
    let (d, sim) = (play_data(), sim());
    let ctx = LoadCtx { d: &d, sim: &sim, data: None };
    let run = |budget: usize, left: Option<Duration>| {
        let mut p = eight_prepared(&ctx);
        let mut frames = Vec::new();
        while p.cells.len() < 9 {
            assert!(frames.len() < 20, "stuck: {frames:?}");
            let had = p.cells.len();
            p.stream_cells(&ctx, centre(0, 0), (budget, left.map(|t| Instant::now() + t)), true);
            frames.push(p.cells.len() - had);
        }
        for _ in 0..30 {
            p.world.step();
        }
        (fingerprint(&p), frames)
    };
    let (one, frames) = run(CELLS_PER_FRAME, None);
    assert_eq!(frames, [1; 8]);
    let (together, frames) = run(CELLS_BEHIND_LOADING_SCREEN, Some(LONG));
    assert_eq!(frames, [8]);
    assert_eq!(together, one);
    let (late, frames) = run(CELLS_BEHIND_LOADING_SCREEN, Some(Duration::ZERO));
    assert_eq!(frames, [1; 8], "no time left: one all the same");
    assert_eq!(late, one);
}

/// A cell can wait for a frame with room only while the player has every cell near them.
#[test]
fn a_cell_the_player_may_step_on_does_not_wait() {
    let (d, sim) = (play_data(), sim());
    let ctx = LoadCtx { d: &d, sim: &sim, data: None };
    let mut p = eight_prepared(&ctx);
    assert!(p.cells_can_wait(centre(0, 0)), "the neighbours are half a cell away");
    let edge = [CELL_SIZE - 100.0, 0.5 * CELL_SIZE, 50.0];
    assert!(!p.cells_can_wait(edge), "100 units from a cell that is not in");
    for _ in 0..8 {
        p.stream(&ctx, centre(0, 0), CELLS_PER_FRAME);
    }
    assert!(!p.cells_can_wait(centre(0, 0)), "nothing left to wait");
}

/// The systems alone: the made-up place around the player with eight cells prepared, 100 frames
/// a second behind it.
fn app() -> App {
    let (d, sim) = (play_data(), sim());
    let mut phys = eight_prepared(&LoadCtx { d: &d, sim: &sim, data: None });
    phys.place_player(centre(0, 0), 200.0, 1000.0).expect("ground under the start");
    let mut pace = StreamPace::new(Mode::Shared);
    for _ in 0..64 {
        pace.begin(0.01, false, false, Instant::now());
    }
    let mut app = App::new();
    app.insert_resource(PlayWorld(d))
        .insert_resource(sim)
        .insert_resource(Player { heading: 0.0, pitch: 0.0, eye_height: 120.0, feet: centre(0, 0), body_eye: None, body_view: None, placed: None })
        .insert_resource(phys)
        .insert_resource(pace)
        .init_resource::<StagedPhys>()
        .init_resource::<Staged>();
    app
}

/// A frame at a door's full `black` or in view, `spent` of it gone to other loading work: how
/// many cells it put into the place the player is in.
fn frame(app: &mut App, black: bool, spent: Duration) -> usize {
    let w = app.world_mut();
    let had = w.resource::<PhysState>().cells.len();
    let mut pace = w.resource_mut::<StreamPace>();
    pace.begin(0.01, false, black, Instant::now());
    pace.spent(spent);
    w.run_system_once(stream).unwrap();
    w.resource::<PhysState>().cells.len() - had
}

fn cross(app: &mut App, to: Location, swapped: Option<f32>) {
    let mut doors = app.world_mut().resource_mut::<Staged>();
    let link = crate::seamless::tests::link(0x10, to);
    assert_eq!(doors.cross(link, 1.0), SwapMode::Held);
    doors.crossing.as_mut().unwrap().swapped = swapped;
}

/// After the swap the black's frames take the place's cells as fast as their time allows; in
/// view, and before the swap, it is one a frame as ever.
#[test]
fn a_doors_black_takes_the_entered_places_cells_together() {
    let here = Location { world: 0x3C, interior: None };
    let mut app = app();
    assert_eq!(frame(&mut app, false, Duration::ZERO), 1, "in view");
    cross(&mut app, here, None);
    assert_eq!(frame(&mut app, true, Duration::ZERO), 1, "the place being left");
    cross(&mut app, here, Some(1.3));
    let mut frames = Vec::new();
    while app.world().resource::<PhysState>().cells.len() < 9 {
        frames.push(frame(&mut app, true, Duration::ZERO));
    }
    // By the clock: a machine with other work may put a frame's second cell off.
    assert!(frames.iter().any(|n| *n > 1), "{frames:?}");
}

/// A frame the other jobs have filled takes no cell, three in a row at most, and never makes one
/// near the player wait.
#[test]
fn a_full_frame_leaves_a_far_cell_for_the_next() {
    let mut app = app();
    let full = Duration::from_millis(9);
    let taken: Vec<usize> = (0..5).map(|_| frame(&mut app, false, full)).collect();
    assert_eq!(taken, [0, 0, 0, 1, 0]);
    assert_eq!(frame(&mut app, false, Duration::ZERO), 1, "a frame with room");
    let edge = [CELL_SIZE - 100.0, 0.5 * CELL_SIZE, 50.0];
    let near = PhysCell::Exterior(1, 0);
    let mut app = self::app();
    app.world_mut().resource_mut::<PhysState>().player.as_mut().unwrap().feet = edge;
    let mut frames = 0;
    while !app.world().resource::<PhysState>().cells.contains_key(&near) {
        assert_eq!(frame(&mut app, false, full), 1, "one a frame until it is in");
        frames += 1;
        assert!(frames < 9);
    }
}

fn staged_cells(app: &App) -> usize {
    app.world().resource::<StagedPhys>().0.as_ref().expect("a staged place").cells.len()
}

/// The staged place's cells: together at the black that waits for them, one a frame in view, none
/// in a full frame while no crossing waits.
#[test]
fn a_doors_black_takes_the_staged_places_cells_together() {
    let (far, there) = (centre(5, 5), Location { world: 0x3C, interior: None });
    let staged_app = || {
        let mut app = app();
        let w = app.world_mut();
        let d = w.resource::<PlayWorld>().0;
        let mut s = w.resource::<PhysState>().staged_like(&d, there);
        s.loader = loader::Loader::manual();
        s.stream_ahead(&LoadCtx { d: &d, sim: w.resource::<SimState>(), data: None }, far, CELLS_PER_FRAME);
        s.loader.run_manual(true);
        w.resource_mut::<StagedPhys>().0 = Some(Box::new(s));
        let mut link = crate::seamless::tests::link(0x10, there);
        link.arrival.0 = far;
        w.resource_mut::<Staged>().place = Some(crate::seamless::StagedPlace { link, phase: crate::seamless::Phase::Loading, since: 0.0, away_since: None });
        app
    };
    let frame = |app: &mut App, black: bool, spent: Duration| {
        let had = staged_cells(app);
        let w = app.world_mut();
        let mut pace = w.resource_mut::<StreamPace>();
        pace.begin(0.01, false, black, Instant::now());
        pace.spent(spent);
        w.run_system_once(stream_staged).unwrap();
        staged_cells(app) - had
    };
    let mut app = staged_app();
    assert_eq!(frame(&mut app, false, Duration::ZERO), 1, "in view");
    assert_eq!(frame(&mut app, false, Duration::from_millis(9)), 0, "a full frame");
    cross(&mut app, there, None);
    assert_eq!(frame(&mut app, false, Duration::from_millis(9)), 1, "the crossing waits for it");
    let black: Vec<usize> = (0..4).map(|_| frame(&mut app, true, Duration::ZERO)).collect();
    assert!(black.iter().any(|n| *n > 1), "at full black: {black:?}");
}

/// At 10 ms frames and a 60 Hz step the next frame is the better one exactly where this one steps
/// and it does not; where every frame steps, never.
#[test]
fn step_frames_know_the_frame_without_a_step() {
    let params = PhysParams::default();
    let run = |elapsed: f32| {
        let (mut stepper, mut steps) = (Stepper::default(), StepFrames::default());
        let frames: Vec<(bool, bool)> = (0..200)
            .map(|_| {
                let stepped = stepper.advance(&params, elapsed) > 0;
                steps.frame(f64::from(elapsed), stepper.accumulated, f64::from(params.dt));
                assert_eq!(steps.stepped(), stepped);
                (stepped, steps.better_next())
            })
            .collect();
        for w in frames.windows(2) {
            assert_eq!(w[0].1, w[0].0 && !w[1].0, "{elapsed} s: {w:?}");
        }
        frames.iter().filter(|f| f.1).count()
    };
    let better = run(0.01);
    assert!((60..=100).contains(&better), "{better} of 200 frames");
    for slow in [0.017, 0.034, 0.05] {
        assert_eq!(run(slow), 0, "every frame of {slow} s steps");
    }
}
