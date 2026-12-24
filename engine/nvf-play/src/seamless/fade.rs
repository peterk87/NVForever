//! Seamless doors: the crossing, a cut or a held black (#5771, docs/design/seamless-doors.md).
//!
//! A crossing ([`Staged::crossing`], begun by activation through [`Staged::cross`]) goes one
//! of two ways:
//! - [`SwapMode::Cut`], the door's far side staged and ready at E, into a place drawn before in
//!   this run: [`run`] sends the [`PlaceSwap`] in its first frame, the frame after E, before
//!   that frame is drawn, with no black. The camera moves with the player (`swap::apply_swap`),
//!   so that frame is drawn in the place entered, and every temporal history is cut
//!   (`SwapCount`).
//! - [`SwapMode::Held`], not ready, or a place never drawn in this run (its meshes' pipelines
//!   not made: it would show grey while they compile): the screen goes black over [`FADE_OUT`]
//!   and stays black until the far side, staged at once (`stage::stage`), is ready, however
//!   long that takes. The swap goes out at full black (the player lands on the door's XTEL
//!   with its heading, standing still, the pitch kept).
//!
//! After the swap the place entered must be drawn ([`arrival`]): the render world has counted
//! [`COUNT_LAG`] frames since the swap (its counts are the place entered's then), with no
//! pipeline compiling and no cell around the arrival left to draw ([`RenderWait`], what a
//! loading screen waits for). A held black stays full until then, however long, and then
//! clears over [`FADE_IN`]. A cut whose place turns out not drawn yet ([`LATE_BLACK_FROM`]
//! pipelines or more compiling, or cells to draw) puts the black up at once, full, and clears
//! it the same way once it is; fewer pipelines are a few meshes' variants, which it ends with,
//! as it does when drawn at once. One line
//! logs how each crossing's place was drawn, with the times and what it waited for
//! ([`arrival_line`]). Once a black has lasted [`WATCH_SECS`], and again every [`WATCH_SECS`],
//! a watchdog says what it still waits for; it changes nothing: no cap, no loading screen.
//!
//! - The black is a full-screen interface node over every menu and under the loading screen
//!   ([`FADE_Z`]); while a menu holds the game (the pause menu opened during the black) it
//!   stays drawn under every menu ([`MENU_FADE_Z`]), so no unready picture shows behind it.
//! - The crossing's clock is real time (`Time<Real>`), as the loading screen's: while it holds
//!   the game ([`Crossing::holds_world`]: from E, or from a cut found not drawn, until the
//!   black starts to clear) the game's clock stands still (`pause::freeze_picture`), the
//!   scripts and the AI wait (`script::run_scripts`, `Game::loading`) and no fight steps
//!   (`seamless::world_runs`), as behind a loading screen [owner 2026-12-06, #5771: hostiles
//!   shot the player during the fade]. A cut does not hold it: its swap is the next frame.
//! - While a crossing lasts the player cannot move or activate, turn the view, open the
//!   Pip-Boy or see the prompt ([`HELD`]): the groups scripts lock with DisablePlayerControls,
//!   held through `control::ControlLocks` beside the scripts' own from after the scripts'
//!   frame ([`hold_controls`]) and taken off again before the next one compares its locks with
//!   them (`script::sync_locks`; [`release_controls`]), so the scripts' locks, their changes
//!   and their log are as without the crossing; once the crossing is over they are taken off
//!   in that frame's physics ([`release_ended`]), before activation and the menus read them.
//!   What the held groups turn down meanwhile is the crossing's, not a script's
//!   ([`lock_holder`]): logged as the crossing's and not counted in `control::LockStats`.
//! - A staged place released during the crossing (any travel) ends it at once.
//!
//! Every rule and constant here is NVForever's own [design, #5771].

use super::stage::not_ready;
use super::{ActorsDue, Crossing, Phase, PlaceSwap, RenderWait, Staged, StagedArrivals, StagedRender, SwapMode};
use crate::control::ControlLocks;
use crate::phys::StagedPhys;
use crate::{Location, PlaySet, PlayState};
use bevy::prelude::*;

/// Seconds a held black takes to come up; the swap goes out at full black, at the earliest
/// [design, #5771].
pub const FADE_OUT: f32 = 0.18;
/// Seconds it takes to clear in the place entered [design, #5771].
pub const FADE_IN: f32 = 0.25;
/// The black's stacking level: over every menu (the pause menu's 110, a form's 180), under
/// the loading screen's 200 [design, #5771].
pub const FADE_Z: i32 = 199;
/// The black's stacking level while a menu holds the game: under every menu (the lowest is
/// 100), over the HUD [design, #5771].
pub const MENU_FADE_Z: i32 = 99;
/// Seconds a held black lasts before the watchdog says what it still waits for, and between
/// its lines after that [design, #5771; the owner, 2026-12-05: no cap, a line in the log].
pub const WATCH_SECS: f32 = 15.0;
/// Render frames the pipeline gate must have counted since a swap before its counts are the
/// place entered's: the swap's frame is drawn while the next one is simulated (pipelined
/// rendering), counted at the end of its drawing, and read by the main world a frame after
/// that [design, #5771; nvforever `pipeline_gate.rs`: the main world's reading "may be a frame
/// or two old"].
pub const COUNT_LAG: u32 = 3;
/// Pipelines still compiling once a cut's place is counted from which it is not drawn: black
/// until it is. Fewer are a few meshes' variants, which a cut ends with: a place drawn before
/// asked for 2 blended ones after a cut, its frames drawn whole meanwhile; a place never drawn
/// asked for 47 and 86 as it first showed [design, #5771; observed 2026-12-05].
pub const LATE_BLACK_FROM: u32 = 8;

/// The control groups a crossing holds [design, #5771]: moving and activating, turning the
/// view, the Pip-Boy and the prompt. Not fighting, POV or sneaking, whose locks would put the
/// weapon away, go back to first person or stand the player up.
pub const HELD: ControlLocks = ControlLocks { movement: true, pipboy: true, fighting: false, pov: false, looking: true, rollover: true, sneaking: false };

/// System sets for the crossing's control-lock bracket around [`PlaySet::Scripts`]:
/// inner holds (such as the player's drink, `nvforever` `idles.rs`) release after
/// [`CrossingLocks::Release`] and hold before [`CrossingLocks::Hold`], so the crossing's
/// snapshot holds their bits and [`release_ended`] keeps them while the inner hold goes on
/// [design, #8933].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CrossingLocks {
    Release,
    Hold,
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<Held>()
        .add_systems(Update, (run, release_ended).chain().in_set(PlaySet::Physics).after(super::stage::stage))
        .add_systems(Update, release_controls.in_set(CrossingLocks::Release).after(PlaySet::Activation).before(PlaySet::Scripts))
        .add_systems(Update, hold_controls.in_set(CrossingLocks::Hold).after(PlaySet::Scripts).before(PlaySet::Ui));
}

/// How black a held crossing's screen is `t` seconds after E, before the swap: up in a
/// straight line to full over [`FADE_OUT`], then full.
pub fn black_before(t: f32) -> f32 {
    (t / FADE_OUT).clamp(0.0, 1.0)
}

/// How black it is `t` seconds after the swap: down in a straight line to nothing over
/// [`FADE_IN`].
pub fn black_after(t: f32) -> f32 {
    (1.0 - t / FADE_IN).clamp(0.0, 1.0)
}

/// Whether the watchdog speaks `waited` seconds into a held black, having last spoken `told`
/// seconds into it (0: not yet).
pub fn watchdog_due(waited: f32, told: f32) -> bool {
    waited >= told + WATCH_SECS
}

/// `own` with the crossing's groups held too.
fn with_held(own: ControlLocks) -> ControlLocks {
    let (own, held) = (own.flags(), HELD.flags());
    ControlLocks::from_flags(std::array::from_fn(|i| own[i] || held[i]))
}

/// The black node, there while a crossing's black is up.
#[derive(Component)]
pub struct Black;

/// How far the place entered is drawn ([`arrival`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// The render world's counts are not the place entered's yet ([`COUNT_LAG`]).
    Uncounted,
    /// Pipelines compiling and cells to draw left.
    Waiting { pipelines: u32, cells: u32 },
    Drawn,
}

/// How far the place entered is drawn, from the render world's counts (`wait`) and their
/// frame count at the swap (`swap_frames`). Without a renderer (`None`) it counts as drawn.
pub fn arrival(swap_frames: u32, wait: Option<&RenderWait>) -> Arrival {
    let Some(w) = wait else { return Arrival::Drawn };
    if w.frames < swap_frames.saturating_add(COUNT_LAG) {
        Arrival::Uncounted
    } else if w.pipelines == 0 && w.cells == 0 {
        Arrival::Drawn
    } else {
        Arrival::Waiting { pipelines: w.pipelines, cells: w.cells }
    }
}

/// What the render world was waited for, as the log says it.
fn waits_text((pipelines, cells): (u32, u32)) -> String {
    format!("pipelines {pipelines} compiling, cells {cells} streaming")
}

/// The line logged as a crossing's place is found drawn at `now` (times in ms): a cut drawn
/// at once (but for a few pipelines, [`LATE_BLACK_FROM`]), a cut and then the black it
/// needed, or a held black, why it was held, until the swap and after it, with the most
/// pipelines and cells waited for.
pub fn arrival_line(c: &Crossing, now: f32) -> String {
    let ms = |s: f32| (s.max(0.0) * 1000.0).round() as u32;
    let head = format!("seamless: 0x{:08X} into {:?}", c.link.door, c.link.dest);
    let swapped = c.swapped.unwrap_or(now);
    let after = if c.most == (0, 0) { "with nothing to wait for".to_string() } else { format!("for {}", waits_text(c.most)) };
    match (c.mode, c.late) {
        (SwapMode::Cut, None) if c.most.0 > 0 => format!("{head}: cut, drawn at once but for pipelines {} compiling ({} frames after E)", c.most.0, c.frames),
        (SwapMode::Cut, None) => format!("{head}: cut, drawn at once ({} frames after E)", c.frames),
        (SwapMode::Cut, Some(late)) => format!("{head}: cut, then black {} ms {after}", ms(now - late)),
        (SwapMode::Held, _) => format!("{head}: faded ({}), black {} ms: {} ms to the swap, then {} ms {after}", c.why, ms(now - c.began), ms(swapped - c.began), ms(now - swapped)),
    }
}

/// What [`run`] does with the black this frame.
enum Frame {
    /// The crossing is over.
    Over,
    /// No black (a cut still being checked).
    Clear,
    /// The black at this alpha.
    Black(f32),
}

/// The locks held before the crossing added [`HELD`] (the scripts' own locks, plus any
/// inner hold such as the player's drink ordered before [`CrossingLocks::Hold`]).
#[derive(Resource, Default)]
pub struct Held(Option<ControlLocks>);

/// Who turns down a control group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockHolder {
    /// A script (DisablePlayerControls).
    Script,
    /// A seamless door's crossing ([`HELD`]).
    Crossing,
    /// The player's drink, while its activation idle plays (`control::IdleHold`, #8933).
    Drink,
}

impl LockHolder {
    /// The refusal's reason, for its log line.
    pub fn why(self) -> &'static str {
        match self {
            LockHolder::Script => "a script has disabled the player's controls",
            LockHolder::Crossing => "a seamless door is moving the player",
            LockHolder::Drink => "the player is drinking",
        }
    }
}

/// What a system that turns down a locked control reads to say who locked it: the controls'
/// locks, the crossing's hold and the drink's hold ([`lock_holder`]).
pub type LockSources<'w> = (Option<Res<'w, ControlLocks>>, Option<Res<'w, Held>>, Option<Res<'w, crate::control::IdleHold>>);

/// Who holds `group` (`control::group`), locked now: the crossing, when it holds the controls
/// (`hold`), `group` is in [`HELD`], and either the pre-crossing snapshot left `group` free
/// or the player's drink added it (since the drink nests inside the crossing's snapshot);
/// else the player's drink, when it added the group (`idle`, #8933); else a script.
pub fn lock_holder(hold: Option<&Held>, idle: Option<&crate::control::IdleHold>, group: usize) -> LockHolder {
    let drink_added = idle.and_then(|i| i.added).is_some_and(|added| added.flags()[group]);
    match hold.and_then(|h| h.0) {
        Some(own) if HELD.flags()[group] && (!own.flags()[group] || drink_added) => LockHolder::Crossing,
        _ if drink_added => LockHolder::Drink,
        _ => LockHolder::Script,
    }
}

/// The crossing's clock (module notes): the cut, or the held black and its swap, the place
/// entered drawn, the black clearing.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // a Bevy system: its parameters
pub fn run(
    mut commands: Commands,
    time: Res<Time<Real>>,
    state: Res<State<PlayState>>,
    location: Res<Location>,
    (render, arrivals, staged_phys, wait, due): (Res<StagedRender>, Option<Res<StagedArrivals>>, Option<Res<StagedPhys>>, Option<Res<RenderWait>>, Option<Res<ActorsDue>>),
    mut staged: ResMut<Staged>,
    mut swaps: MessageWriter<PlaceSwap>,
    mut black: Query<(Entity, &mut BackgroundColor, &mut GlobalZIndex), With<Black>>,
) {
    let now = time.elapsed_secs();
    let Staged { place, crossing, .. } = &mut *staged;
    let frame = match crossing.as_mut() {
        None => Frame::Over,
        Some(c) => {
            c.frames += 1;
            let (t, l) = (now - c.began, c.link);
            match (c.swapped, c.drawn) {
                // Drawn: the black clears, and the crossing is over once it has.
                (Some(_), Some(at)) if now - at < FADE_IN => Frame::Black(black_after(now - at)),
                (Some(_), Some(_)) => Frame::Over,
                (Some(_), None) => {
                    let waits = match arrival(c.swap_frames, wait.as_deref()) {
                        Arrival::Drawn => None,
                        Arrival::Uncounted => Some("the render world's count of the place entered".to_string()),
                        // A cut's place with a few meshes' variants left is drawn (the
                        // constant's notes).
                        Arrival::Waiting { pipelines, cells: 0 } if c.mode == SwapMode::Cut && c.late.is_none() && pipelines < LATE_BLACK_FROM => {
                            c.most.0 = c.most.0.max(pipelines);
                            None
                        }
                        Arrival::Waiting { pipelines, cells } => {
                            c.most = (c.most.0.max(pipelines), c.most.1.max(cells));
                            if c.late.is_none() && c.mode == SwapMode::Cut {
                                c.late = Some(now);
                                info!("seamless: the cut through 0x{:08X} shows {:?} not drawn yet: black until it is ({})", l.door, l.dest, waits_text((pipelines, cells)));
                            }
                            Some(waits_text((pipelines, cells)))
                        }
                    };
                    // All in but for actors near the door: the black waits for them a little,
                    // for their materials too once it did, and then no longer.
                    let waits = waits.filter(|_| !c.actors_waited(now));
                    match waits {
                        None if c.waits_for_actors(now, due.as_deref().map_or(0, |d| d.0)) => Frame::Black(1.0),
                        None => {
                            c.drawn = Some(now);
                            info!("{}", arrival_line(c, now));
                            if c.black() { Frame::Black(1.0) } else { Frame::Over }
                        }
                        Some(what) if c.black() => {
                            if watchdog_due(t, c.told) {
                                c.told = t;
                                info!("seamless: still black for door 0x{:08X} after {t:.0} s, waiting for {what}", l.door);
                            }
                            Frame::Black(1.0)
                        }
                        Some(_) => Frame::Clear,
                    }
                }
                (None, _) => {
                    let ready = place.as_ref().is_some_and(|p| p.link.door == l.door && p.phase == Phase::Ready);
                    if ready && (c.mode == SwapMode::Cut || t >= FADE_OUT) {
                        swaps.write(PlaceSwap { from: *location, to: l.dest, door: l.door, partner: l.partner, cell: l.cell, feet: l.arrival.0, heading_deg: l.arrival.1, mode: c.mode });
                        (c.swapped, c.swap_frames) = (Some(now), wait.as_deref().map_or(0, |w| w.frames));
                        if c.black() { Frame::Black(1.0) } else { Frame::Clear }
                    } else {
                        if watchdog_due(t, c.told) {
                            c.told = t;
                            let physics = staged_phys.as_deref().is_some_and(|p| crate::phys::staged_ready(p, l.arrival.0));
                            let waits: Vec<&str> = match place.as_ref().filter(|p| p.link.door == l.door) {
                                Some(_) => not_ready(&l, &render, arrivals.as_deref().and_then(|a| a.0), physics).collect(),
                                None => vec!["its staging to begin"],
                            };
                            info!("seamless: still black for door 0x{:08X} after {t:.0} s, waiting for {}", l.door, waits.join(" and "));
                        }
                        Frame::Black(black_before(t))
                    }
                }
            }
        }
    };
    let alpha = match frame {
        Frame::Black(alpha) => alpha,
        Frame::Over | Frame::Clear => {
            if matches!(frame, Frame::Over) {
                *crossing = None;
            }
            for (e, ..) in &black {
                commands.entity(e).despawn();
            }
            return;
        }
    };
    let color = Color::BLACK.with_alpha(alpha);
    let z = GlobalZIndex(if *state.get() == PlayState::Playing { FADE_Z } else { MENU_FADE_Z });
    match black.single_mut() {
        Ok((_, mut bg, mut at)) => {
            bg.0 = color;
            at.set_if_neq(z);
        }
        Err(_) => {
            let full = Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() };
            commands.spawn((Black, full, BackgroundColor(color), z));
        }
    }
}

/// The crossing's groups held beside the scripts' own (and any inner hold ordered before
/// [`CrossingLocks::Hold`]), after the scripts' frame put theirs in `ControlLocks`: what the
/// next frame's input, activation and the menus read.
pub fn hold_controls(staged: Res<Staged>, mut held: ResMut<Held>, mut locks: ResMut<ControlLocks>) {
    if !staged.crossing() {
        return;
    }
    let own = *locks;
    held.0 = Some(own);
    let both = with_held(own);
    if both != own {
        *locks = both;
    }
}

/// The pre-crossing locks back before inner holds release (after [`CrossingLocks::Release`])
/// and the scripts' frame compares its own with them.
pub fn release_controls(mut held: ResMut<Held>, mut locks: ResMut<ControlLocks>) {
    let Some(own) = held.0 else { return };
    held.0 = None;
    if *locks != own {
        *locks = own;
    }
}

/// The crossing over (this frame's [`run`]): the pre-crossing locks back at once, so the
/// activation and the menus of this frame read them (keeping any inner hold such as a drink),
/// not the crossing's.
pub fn release_ended(staged: Res<Staged>, held: ResMut<Held>, locks: ResMut<ControlLocks>) {
    if !staged.crossing() {
        release_controls(held, locks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seamless::tests::link;
    use crate::seamless::StagedPlace;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    mod actors;

    const OUTSIDE: Location = Location { world: 0xDA726, interior: None };
    const SALOON: Location = Location { world: 0xDA726, interior: Some(0x106185) };
    /// The Prospector Saloon's outside door.
    const DOOR: u32 = 0x0010636F;

    /// The crossing's clock alone, each frame `step` long on the game's clock, with the
    /// render world's counts as the test sets them ([`counts`]).
    fn app(step: Duration) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(step))
            .insert_resource(State::new(PlayState::Playing))
            .insert_resource(OUTSIDE)
            .init_resource::<Staged>()
            .init_resource::<StagedRender>()
            .init_resource::<RenderWait>()
            .add_message::<PlaceSwap>()
            .add_systems(Update, run);
        app.world_mut().resource_mut::<Time<Virtual>>().set_max_delta(Duration::from_secs(60));
        app.update();
        app
    }

    /// E on the saloon's door, its far side staged in `phase`, the saloon drawn before in this
    /// run: the mode the crossing takes.
    fn press_e(app: &mut App, phase: Phase) -> SwapMode {
        let saloon = link(DOOR, SALOON);
        let now = app.world().resource::<Time<Real>>().elapsed_secs();
        let mut s = app.world_mut().resource_mut::<Staged>();
        s.place = Some(StagedPlace { link: saloon, phase, since: 0.0, away_since: None });
        s.seen.insert(SALOON);
        s.cross(saloon, now)
    }

    /// The render world's counts from now on: `frames` render frames finished, with these
    /// pipelines compiling and cells to draw.
    fn counts(app: &mut App, frames: u32, pipelines: u32, cells: u32) {
        *app.world_mut().resource_mut::<RenderWait>() = RenderWait { frames, pipelines, cells };
    }

    fn crossing(app: &App) -> Option<Crossing> {
        app.world().resource::<Staged>().crossing
    }

    fn swaps(app: &mut App) -> Vec<PlaceSwap> {
        app.world_mut().resource_mut::<Messages<PlaceSwap>>().drain().collect()
    }

    /// How black the screen is: `None` without the black node.
    fn black(app: &mut App) -> Option<f32> {
        app.world_mut().query_filtered::<&BackgroundColor, With<Black>>().iter(app.world()).next().map(|b| b.0.alpha())
    }

    /// The black's stacking level: `None` without the black node.
    fn black_z(app: &mut App) -> Option<i32> {
        app.world_mut().query_filtered::<&GlobalZIndex, With<Black>>().iter(app.world()).next().map(|z| z.0)
    }

    /// #5771: E on a door whose far side is staged and ready, into a place drawn before, swaps
    /// in the crossing's first frame, to the door's arrival, with no black at all; the
    /// crossing lasts until the render world has counted frames of the place entered, and
    /// ends with no black once they show nothing left to draw. Nothing swaps again.
    #[test]
    fn a_ready_door_cuts_in_the_crossings_first_frame_with_no_black() {
        let mut app = app(Duration::from_millis(16));
        counts(&mut app, 100, 0, 0);
        assert_eq!(press_e(&mut app, Phase::Ready), SwapMode::Cut);
        app.update();
        let sent = swaps(&mut app);
        let arrival = link(DOOR, SALOON).arrival;
        assert_eq!(sent.iter().map(|w| (w.door, w.from, w.to, w.mode, w.feet, w.heading_deg)).collect::<Vec<_>>(), [(DOOR, OUTSIDE, SALOON, SwapMode::Cut, arrival.0, arrival.1)]);
        assert_eq!(crossing(&app).map(|c| (c.frames, c.swap_frames)), Some((1, 100)), "the first frame after E");
        assert_eq!(black(&mut app), None, "no black");
        for frames in [101, 102] {
            counts(&mut app, frames, 0, 0);
            app.update();
            assert!(crossing(&app).is_some_and(|c| c.drawn.is_none()) && black(&mut app).is_none(), "not counted yet, no black ({frames})");
        }
        counts(&mut app, 100 + COUNT_LAG, 0, 0);
        app.update();
        assert!(crossing(&app).is_none() && black(&mut app).is_none(), "drawn: over, with no black");
        app.update();
        assert!(swaps(&mut app).is_empty() && black(&mut app).is_none());
    }

    /// #5771: a cut whose place turns out not drawn yet (pipelines still compiling once the
    /// render world has counted it: as many pipelines compiling as a place never drawn asks
    /// for) puts the black up at once, full, keeps it while anything is left, and clears it
    /// over the fade in once nothing is.
    #[test]
    fn a_cut_found_not_drawn_puts_the_black_up_at_once_until_it_is() {
        let mut app = app(Duration::from_millis(16));
        counts(&mut app, 10, 0, 0);
        assert_eq!(press_e(&mut app, Phase::Ready), SwapMode::Cut);
        app.update();
        counts(&mut app, 10 + COUNT_LAG, LATE_BLACK_FROM + 22, 0);
        app.update();
        assert_eq!(black(&mut app), Some(1.0), "full black at once, no fade");
        assert!(crossing(&app).is_some_and(|c| c.late.is_some() && c.most == (LATE_BLACK_FROM + 22, 0)));
        counts(&mut app, 12 + COUNT_LAG, 2, 0);
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(black(&mut app), Some(1.0), "still black while the pipelines compile");
        counts(&mut app, 30, 0, 0);
        app.update();
        assert_eq!(black(&mut app), Some(1.0), "drawn: the clearing starts from full");
        app.update();
        let clearing = black(&mut app).expect("clearing");
        assert!(clearing > 0.0 && clearing < 1.0, "{clearing}");
        for _ in 0..20 {
            app.update();
        }
        assert!(black(&mut app).is_none() && crossing(&app).is_none(), "cleared and over");
    }

    /// #5771: E on a door whose far side is not in yet brings the black up over the fade out
    /// and holds it, minutes if need be, with no swap and no cap, the watchdog speaking every
    /// 15 s; once the far side is ready the swap goes out at full black that frame; the black
    /// stays full, again with no cap, until the render world has counted the place entered
    /// with no pipeline compiling and no cell left to draw, and then clears over the fade in.
    #[test]
    fn a_door_not_ready_holds_the_black_until_it_is_in_and_drawn_then_clears() {
        let mut app = app(Duration::from_millis(50));
        counts(&mut app, 7, 0, 0);
        assert_eq!(press_e(&mut app, Phase::Loading), SwapMode::Held);
        app.update();
        let first = black(&mut app).expect("the black comes up");
        assert!(first > 0.0 && first < 1.0, "{first}");
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(black(&mut app), Some(1.0), "full black after the fade out");
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(5)));
        for _ in 0..40 {
            app.update();
        }
        assert!(swaps(&mut app).is_empty(), "no swap while the far side loads");
        assert_eq!(black(&mut app), Some(1.0), "still black 200 s on: no cap");
        let told = crossing(&app).expect("still crossing").told;
        assert!(told > 180.0, "the watchdog kept speaking: last at {told} s");
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(50)));
        app.world_mut().resource_mut::<Staged>().place.as_mut().expect("staged").phase = Phase::Ready;
        app.update();
        assert_eq!(swaps(&mut app).iter().map(|w| (w.door, w.mode)).collect::<Vec<_>>(), [(DOOR, SwapMode::Held)], "the swap the frame it is ready");
        assert_eq!(black(&mut app), Some(1.0), "at full black");
        // The place entered: pipelines compiling and cells to draw, then pipelines alone.
        counts(&mut app, 7 + COUNT_LAG, 40, 12);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(5)));
        for _ in 0..5 {
            app.update();
        }
        counts(&mut app, 60, 3, 0);
        app.update();
        assert_eq!(black(&mut app), Some(1.0), "still full black 25 s after the swap: no cap");
        assert!(crossing(&app).is_some_and(|c| c.drawn.is_none() && c.most == (40, 12) && c.told > 200.0), "the most waited for kept; the watchdog spoke");
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(50)));
        counts(&mut app, 61, 0, 0);
        app.update();
        assert_eq!(black(&mut app), Some(1.0), "drawn: the clearing starts from full");
        app.update();
        let clearing = black(&mut app).expect("clearing");
        assert!(clearing > 0.0 && clearing < 1.0, "{clearing}");
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(black(&mut app), None, "cleared");
        assert!(crossing(&app).is_none() && swaps(&mut app).is_empty());
    }

    /// #5771: the place entered is drawn once the render world's counts are its own
    /// ([`COUNT_LAG`] frames past the swap's) and show nothing left; without a renderer at
    /// once.
    #[test]
    fn the_place_entered_is_drawn_once_counted_with_nothing_left() {
        let at = |frames, pipelines, cells| arrival(20, Some(&RenderWait { frames, pipelines, cells }));
        assert_eq!(at(20, 0, 0), Arrival::Uncounted);
        assert_eq!(at(20 + COUNT_LAG - 1, 5, 0), Arrival::Uncounted, "the swap's own frame not counted yet");
        assert_eq!(at(20 + COUNT_LAG, 5, 2), Arrival::Waiting { pipelines: 5, cells: 2 });
        assert_eq!(at(20 + COUNT_LAG, 0, 1), Arrival::Waiting { pipelines: 0, cells: 1 });
        assert_eq!(at(90, 0, 0), Arrival::Drawn);
        assert_eq!(arrival(20, None), Arrival::Drawn, "no renderer");
        assert_eq!(arrival(u32::MAX, Some(&RenderWait { frames: u32::MAX, pipelines: 0, cells: 0 })), Arrival::Drawn, "no overflow");
    }

    /// #5771: a cut whose place is counted with only a few pipelines compiling (fewer than
    /// [`LATE_BLACK_FROM`]: a few meshes' variants) is over with no black; a cell left to draw
    /// is never that: black.
    #[test]
    fn a_cut_with_a_few_pipelines_left_ends_with_no_black() {
        for (pipelines, cells, blacked) in [(LATE_BLACK_FROM - 1, 0, false), (0, 1, true)] {
            let mut app = app(Duration::from_millis(16));
            counts(&mut app, 40, 0, 0);
            assert_eq!(press_e(&mut app, Phase::Ready), SwapMode::Cut);
            app.update();
            counts(&mut app, 40 + COUNT_LAG, pipelines, cells);
            app.update();
            assert_eq!(black(&mut app).is_some(), blacked, "pipelines {pipelines}, cells {cells}");
            assert_eq!(crossing(&app).is_some(), blacked, "over unless black (pipelines {pipelines}, cells {cells})");
        }
    }

    /// #5771: each crossing's line says cut or faded, why it was held, the times in ms and the
    /// most it waited for.
    #[test]
    fn each_crossing_logs_how_its_place_was_drawn() {
        let saloon = link(DOOR, SALOON);
        let mut c = Crossing::new(saloon, SwapMode::Cut, "staged, ready and drawn before", 10.0);
        (c.frames, c.swapped) = (4, Some(10.008));
        assert_eq!(arrival_line(&c, 10.04), format!("seamless: 0x0010636F into {SALOON:?}: cut, drawn at once (4 frames after E)"));
        c.most = (2, 0);
        assert_eq!(arrival_line(&c, 10.04), format!("seamless: 0x0010636F into {SALOON:?}: cut, drawn at once but for pipelines 2 compiling (4 frames after E)"));
        (c.late, c.most) = (Some(10.03), (12, 0));
        assert_eq!(arrival_line(&c, 10.53), format!("seamless: 0x0010636F into {SALOON:?}: cut, then black 500 ms for pipelines 12 compiling, cells 0 streaming"));
        let mut c = Crossing::new(saloon, SwapMode::Held, "not drawn before this run: its pipelines to make", 10.0);
        (c.swapped, c.most) = (Some(10.25), (47, 2));
        assert_eq!(
            arrival_line(&c, 11.5),
            format!("seamless: 0x0010636F into {SALOON:?}: faded (not drawn before this run: its pipelines to make), black 1500 ms: 250 ms to the swap, then 1250 ms for pipelines 47 compiling, cells 2 streaming")
        );
        c.most = (0, 0);
        assert!(arrival_line(&c, 10.3).ends_with("then 50 ms with nothing to wait for"));
    }

    /// #5771: a held black ready before it is full swaps at full black, not before.
    #[test]
    fn a_held_black_swaps_at_full_black_at_the_earliest() {
        let mut app = app(Duration::from_millis(50));
        assert_eq!(press_e(&mut app, Phase::Loading), SwapMode::Held);
        app.world_mut().resource_mut::<Staged>().place.as_mut().expect("staged").phase = Phase::Ready;
        app.update();
        app.update();
        assert!(swaps(&mut app).is_empty(), "0.1 s in: still coming up");
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(swaps(&mut app).len(), 1, "at full black");
    }

    /// #5771: the black comes up in a straight line to full over the fade out and clears in
    /// one over the fade in, never past full or below none; the watchdog speaks every 15 s.
    #[test]
    fn the_black_comes_up_full_and_clears_and_the_watchdog_speaks_every_fifteen_seconds() {
        assert_eq!(black_before(0.0), 0.0);
        assert!((black_before(FADE_OUT * 0.5) - 0.5).abs() < 1e-5);
        assert_eq!((black_before(FADE_OUT), black_before(600.0), black_before(-0.1)), (1.0, 1.0, 0.0));
        assert_eq!(black_after(0.0), 1.0);
        assert!((black_after(FADE_IN * 0.5) - 0.5).abs() < 1e-5);
        assert_eq!((black_after(FADE_IN), black_after(5.0)), (0.0, 0.0));
        assert!(!watchdog_due(14.9, 0.0) && watchdog_due(15.0, 0.0));
        assert!(!watchdog_due(29.0, 15.0) && watchdog_due(30.1, 15.0));
    }

    /// #5771: a crossing holds moving, looking, the Pip-Boy and the prompt beside whatever a
    /// script locked, and leaves the weapon, the view and sneaking as the scripts have them.
    #[test]
    fn a_crossing_holds_its_groups_beside_the_scripts_own() {
        let held = with_held(ControlLocks::default());
        assert_eq!(held, HELD);
        assert!(!held.fighting && !held.pov && !held.sneaking);
        let script = ControlLocks { fighting: true, sneaking: true, ..ControlLocks::default() };
        let both = with_held(script);
        assert!(both.fighting && both.sneaking && both.movement && both.looking && both.pipboy && both.rollover && !both.pov);
        assert_eq!(with_held(ControlLocks::ALL), ControlLocks::ALL);
    }

    /// #5771 (the owner, 2026-12-06): a held crossing holds the game, its clock paused as a
    /// loading screen's, from E until its black starts to clear; its own clock is real time,
    /// so with the game's clock paused throughout it still comes up, swaps, finds the place
    /// drawn and clears. A cut holds nothing.
    #[test]
    fn a_held_crossing_runs_on_with_the_games_clock_paused_and_holds_it_until_it_clears() {
        let mut app = app(Duration::from_millis(50));
        counts(&mut app, 7, 0, 0);
        assert_eq!(press_e(&mut app, Phase::Ready), SwapMode::Cut);
        assert!(!app.world().resource::<Staged>().holds_world(), "a cut holds nothing");
        app.world_mut().resource_mut::<Staged>().crossing = None;
        assert_eq!(press_e(&mut app, Phase::Loading), SwapMode::Held);
        assert!(app.world().resource::<Staged>().holds_world(), "from E");
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(black(&mut app), Some(1.0), "full black, the game's clock paused");
        app.world_mut().resource_mut::<Staged>().place.as_mut().expect("staged").phase = Phase::Ready;
        app.update();
        assert_eq!(swaps(&mut app).len(), 1, "the swap at full black");
        assert!(app.world().resource::<Staged>().holds_world(), "the place entered not drawn yet");
        counts(&mut app, 7 + COUNT_LAG, 0, 0);
        app.update();
        assert!(!app.world().resource::<Staged>().holds_world(), "drawn: the black starts to clear, the game goes on");
        for _ in 0..8 {
            app.update();
        }
        assert!(black(&mut app).is_none() && crossing(&app).is_none(), "cleared and over");
        assert_eq!(app.world().resource::<Time<Virtual>>().elapsed_secs(), 0.0, "the game's clock stood still throughout");
    }

    /// #5771 (playtest nit 4): while a menu holds the game during the black (the pause menu),
    /// the black stays drawn, under every menu; back in play it is over every menu again.
    #[test]
    fn the_black_stays_under_a_menu_opened_during_it() {
        let mut app = app(Duration::from_millis(50));
        assert_eq!(press_e(&mut app, Phase::Loading), SwapMode::Held);
        app.update();
        assert_eq!(black_z(&mut app), Some(FADE_Z));
        app.insert_resource(State::new(PlayState::Menu));
        for _ in 0..5 {
            app.update();
        }
        assert_eq!((black(&mut app), black_z(&mut app)), (Some(1.0), Some(MENU_FADE_Z)), "drawn, under the menu");
        app.insert_resource(State::new(PlayState::Playing));
        app.update();
        assert_eq!(black_z(&mut app), Some(FADE_Z));
    }

    /// #5771 (playtest nit 6): a group the crossing holds and the scripts leave free is the
    /// crossing's to turn down; one the scripts lock, or any outside a crossing, a script's.
    /// Once the crossing is over, its hold comes off in that frame's physics.
    #[test]
    fn what_the_crossing_holds_is_turned_down_as_its_own() {
        use crate::control::group::{MOVEMENT, PIPBOY};
        let own = ControlLocks { movement: true, ..ControlLocks::default() };
        let hold = Held(Some(own));
        assert_eq!(lock_holder(Some(&hold), None, PIPBOY), LockHolder::Crossing);
        assert_eq!(lock_holder(Some(&hold), None, MOVEMENT), LockHolder::Script, "the scripts lock it too");
        assert_eq!(lock_holder(Some(&Held(None)), None, PIPBOY), LockHolder::Script, "no crossing holds the controls");
        assert_eq!(lock_holder(None, None, PIPBOY), LockHolder::Script);
        let mut app = App::new();
        app.init_resource::<Staged>().insert_resource(hold).insert_resource(with_held(own)).add_systems(Update, release_ended);
        app.update();
        assert_eq!(*app.world().resource::<ControlLocks>(), own, "the crossing over: the scripts' own locks back");
        assert!(app.world().resource::<Held>().0.is_none());
    }

    /// #8933: a group the player's drink added is the drink's to turn down; one a script
    /// locks itself stays the script's, and the crossing comes first for groups it holds,
    /// including when the drink nests inside the crossing's snapshot.
    #[test]
    fn what_the_drink_holds_is_turned_down_as_its_own() {
        use crate::control::group::{FIGHTING, LOOKING, MOVEMENT, PIPBOY, ROLLOVER};
        use crate::control::IdleHold;
        let drink_bits = ControlLocks { movement: true, pipboy: true, looking: true, ..ControlLocks::default() };
        let drink = IdleHold { added: Some(drink_bits), frozen: None };
        assert_eq!(lock_holder(None, Some(&drink), MOVEMENT), LockHolder::Drink);
        assert_eq!(lock_holder(None, Some(&drink), PIPBOY), LockHolder::Drink);
        assert_eq!(lock_holder(None, Some(&drink), LOOKING), LockHolder::Drink);
        assert_eq!(lock_holder(None, Some(&drink), ROLLOVER), LockHolder::Script, "not one the drink holds");
        // A script locked movement itself: the drink added only looking and Pip-Boy.
        let only_look = IdleHold { added: Some(ControlLocks { looking: true, ..ControlLocks::default() }), frozen: None };
        assert_eq!(lock_holder(None, Some(&only_look), MOVEMENT), LockHolder::Script);
        assert_eq!(lock_holder(None, Some(&IdleHold::default()), MOVEMENT), LockHolder::Script, "no drink");
        // Overlapping crossing and drink: crossing's snapshot holds the drink's bits (plus any
        // script-owned bits), yet the crossing still comes first for groups in HELD that the
        // drink added, while script-owned bits stay Script and non-HELD groups stay Script.
        let crossing_over_drink = Held(Some(drink_bits));
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink), MOVEMENT), LockHolder::Crossing);
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink), PIPBOY), LockHolder::Crossing);
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink), LOOKING), LockHolder::Crossing);
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink), ROLLOVER), LockHolder::Crossing);
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink), FIGHTING), LockHolder::Script, "not in HELD");
        // With a script-owned Pip-Boy bit: drink added only movement and looking, so Pip-Boy is Script.
        let drink_no_pipboy = IdleHold { added: Some(ControlLocks { movement: true, looking: true, ..ControlLocks::default() }), frozen: None };
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink_no_pipboy), MOVEMENT), LockHolder::Crossing);
        assert_eq!(lock_holder(Some(&crossing_over_drink), Some(&drink_no_pipboy), PIPBOY), LockHolder::Script);
        assert_eq!(LockHolder::Drink.why(), "the player is drinking");
    }
}
