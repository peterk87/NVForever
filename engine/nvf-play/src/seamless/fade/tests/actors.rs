//! A door's black waits a little for the actors near the door (`Crossing::waits_for_actors`).

use super::*;

/// The app at the held swap's full black, the place entered counted with nothing left to draw but
/// `due` actors.
fn entered(due: u32) -> App {
    let mut app = app(Duration::from_millis(50));
    app.insert_resource(ActorsDue(due));
    counts(&mut app, 7, 0, 0);
    let (saloon, now) = (link(DOOR, SALOON), app.world().resource::<Time<Real>>().elapsed_secs());
    let mut s = app.world_mut().resource_mut::<Staged>();
    s.place = Some(StagedPlace { link: saloon, phase: Phase::Ready, since: 0.0, away_since: None });
    assert_eq!(s.cross(saloon, now), SwapMode::Held, "never drawn in this run");
    while swaps(&mut app).is_empty() {
        app.update();
    }
    counts(&mut app, 7 + COUNT_LAG, 0, 0);
    app
}

/// How many frames of 50 ms the black stays full from now on; `each` runs before every one.
fn full_frames(app: &mut App, mut each: impl FnMut(&mut App, u32)) -> u32 {
    let mut frames = 0;
    while crossing(app).is_some_and(|c| c.drawn.is_none()) {
        assert!(frames < 100, "stuck black");
        each(app, frames);
        app.update();
        assert_eq!(black(app), Some(1.0));
        frames += 1;
    }
    frames
}

/// Nobody due: the black clears in the frame it did before. Actors due hold it until they are
/// drawn.
#[test]
fn a_black_waits_for_the_actors_due_and_no_longer() {
    assert_eq!(full_frames(&mut entered(0), |_, _| {}), 1);
    let mut app = entered(3);
    let frames = full_frames(&mut app, |app, n| {
        if n == 3 {
            app.insert_resource(ActorsDue(0));
        }
    });
    assert_eq!(frames, 4, "the frame that finds them drawn");
    for _ in 0..8 {
        app.update();
    }
    assert!(crossing(&app).is_none() && black(&mut app).is_none(), "cleared and over");
}

/// Actors never drawn hold it 0.3 s and not longer, even when their own materials keep the
/// pipelines busy.
#[test]
fn a_black_waits_at_most_three_tenths_of_a_second_for_actors() {
    let (least, most) = (6, 8);
    let frames = full_frames(&mut entered(3), |_, _| {});
    assert!((least..=most).contains(&frames), "{frames} frames of 50 ms");
    let frames = full_frames(&mut entered(3), |app, n| {
        if n == 1 {
            counts(app, 60, 9, 0);
        }
    });
    assert!((least..=most).contains(&frames), "{frames} frames of 50 ms with pipelines to make");
}

/// A cut shows its place at once, whoever is still to be drawn there.
#[test]
fn a_cut_never_turns_black_for_actors() {
    let mut app = app(Duration::from_millis(16));
    app.insert_resource(ActorsDue(5));
    counts(&mut app, 100, 0, 0);
    assert_eq!(press_e(&mut app, Phase::Ready), SwapMode::Cut);
    app.update();
    counts(&mut app, 100 + COUNT_LAG, 0, 0);
    app.update();
    assert!(crossing(&app).is_none() && black(&mut app).is_none());
}
