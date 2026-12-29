//! The loading screen's state, read by everything that waits for a screen or holds one
//! up. `nvf_play::loading` runs the screen: its systems alone write the fields of
//! [`Loading`], [`Trip`], [`StartHold`] and [`LoadPhases`] that have no notes of their own
//! about who sets them (they were private to that module before this crate, #9334).

use crate::{PlayState, Travel};
use bevy::prelude::*;

/// Real seconds the world waits for that at most [engineering choice: a start must not
/// depend on it; about twice the 2-2.9 s measured, and the scripts take about 5 s beside it].
pub const PICTURE_CAP_SECS: f64 = 5.0;

/// The trip a loading screen is up for.
#[derive(Debug, Clone, Copy)]
pub struct Trip {
    pub travel: Travel,
    /// The `Travel` has gone out.
    pub sent: bool,
    /// Frames since the screen came up.
    pub frames: u32,
    /// Real time the screen came up.
    pub started: f64,
    /// Since when everything has been loaded (real time, frames).
    pub ready: Option<(f64, u32)>,
    /// Behind plain black, a seamless door's travel ([`Loading::black_next`]), and the
    /// seconds into it its watchdog last spoke.
    pub black: bool,
    pub told: f64,
}

/// The start held behind a loading screen.
#[derive(Debug, Clone, Copy)]
pub struct StartHold {
    /// Real time the screen came up.
    pub started: f64,
    /// Since when everything has been ready (real time, frames).
    pub ready: Option<(f64, u32)>,
}

/// The loading screen's state.
#[derive(Resource, Default)]
pub struct Loading {
    /// The renderer lifted the upload limit this frame. False without a renderer.
    pub uploads_free: bool,
    /// Covered frames under the limit of play, including the one that began them.
    pub landing: u8,
    /// The player's tweak: no tip text or band (`nvf_play::tweaks`).
    pub hide_tips: bool,
    /// The player's Click to Exit Load Screens tweak: a finished screen stays up, saying
    /// so, until a key or a button is pressed [design: docs/design/tweaks.md].
    pub click_to_exit: bool,
    /// The player's No Exterior Load Screens tweak: a trip out of an interior shows the
    /// black alone, no picture or tip [design: docs/design/tweaks.md].
    pub plain_going_out: bool,
    /// Named NVForever option `location-load-screens` (off by default; #3844): prefer
    /// location-specific load screens when any match the destination, synced live from
    /// [`LocationLoadScreens`] [documented: JIP LN NVSE v57.30 / Settings INI v56.24
    /// `jip_nvse.ini` `bLoadScreenFix`; design: `docs/spec-notes/location-load-screens.md`].
    pub prefer_location: bool,
    /// The next screen is the plain one (set for one [`spawn_screen`]).
    pub plain_once: bool,
    pub waiting_click: bool,
    /// That screen was a travel's, not the start's ([`Loading::moves_player`]).
    pub clicked_after_travel: bool,
    pub trip: Option<Trip>,
    /// The start of the run, held until the world can be played ([`StartCover`]).
    pub start: Option<StartHold>,
    /// Actors around the player whose parts are still being read, so they are not drawn
    /// yet. Set by nvforever every frame (`readahead::actors_waiting`); stays false
    /// without it.
    pub actors_busy: bool,
    /// The residents in view drawn under the start's screen, and those still to draw. Set
    /// by nvforever every frame while the start's screen is up (`residents::drive`); stays
    /// `None` without residents.
    pub start_actors: Option<StartActors>,
    /// Since when the start's screen has waited for its residents while they may be drawn
    /// (real time), and whether [`PLACE_CAP_SECS`] has passed.
    pub placing_since: Option<f64>,
    pub placing_capped: bool,
    /// A screen is up for a [`CoverRequest`].
    pub cover: bool,
    /// What the game was in when a [`CoverRequest`] came (its state, and whether the
    /// pause menu held it): an [`Uncover`] goes back to it. Leaving `PlayState::Menu`
    /// for the screen closes the pause menu (`nvf_play::pause`), so a load from the main
    /// menu or the pause menu that comes to nothing would otherwise go on playing, quest
    /// scripts and all, behind the menu.
    pub cover_from: Option<(PlayState, bool)>,
    /// Nothing of the game is on screen yet (nvforever `handoff.rs`: a start whose window
    /// is still hidden): loading may take long frames, as behind a screen.
    pub unseen: bool,
    /// The renderer still has cells to draw around the camera. Set by the renderer every
    /// frame after its streaming (nvforever `loading_gate`); stays false without one.
    pub render_busy: bool,
    /// Loading screens shown so far.
    pub shown: u32,
    /// Travels gone out so far, behind a screen or black (each [`Travel`] sent): with
    /// [`Loading::shown`] it tells one wait for a place from the next, a travel under the
    /// start's screen or behind black included (nvforever `texture_streaming`'s hold).
    pub travels_sent: u32,
    /// The next travel's screen is one for anywhere, not one of its destination: a
    /// script called EnableLoadingMenu before moving the player (`nvf_play::script`)
    /// [documented: GECK wiki EnableLoadingMenu, "does not use any loading screens
    /// specific to the current location"].
    pub generic_next: bool,
    /// The next travel goes on behind plain black instead of a loading screen: a door's with
    /// the Seamless doors row on (`nvf_play::seamless`: activation for a door whose far side
    /// cannot be staged, the scripts for a door a script activated). Taken by that travel.
    pub black_next: bool,
    /// The next travel is the player's own trip through a load door or a fast travel,
    /// not a script moving the player (MoveTo): the actors of the destination are put
    /// at their package's place behind its screen (nvforever `residents.rs`, issue
    /// #1208). Set by the door's activation and the fast travel; taken by the residents
    /// when the `Travel` goes out.
    pub arriving: bool,
    /// Pipelines the view still needs are compiling. Set by the renderer every frame
    /// (nvforever `loading_gate`, `pipeline_gate`); stays false without one.
    pub pipelines_busy: bool,
    /// How many: the renderer's count behind [`Loading::pipelines_busy`] (0 before the first
    /// render frame). The opening's wait after New Game (`nvf_play::intro`) reads it to tell a
    /// slow compile still going from one stuck (#7294).
    pub pipelines_waiting: u32,
    /// Hidden Pip-Boy draws or their teardown still need the cover [design: nvforever/pipboy_arm.rs].
    pub pipboy_warming: bool,
    /// The lamps' shadow maps are still being drawn behind the screen, so they are whole when
    /// it comes down. Set by nvforever every frame (`light_shadows`, its pre-draw, which gives
    /// up after a few seconds of its own); stays false without it.
    pub lamp_shadows_busy: bool,
    /// The textures in view are still being reloaded sharper behind the screen, so the first
    /// view is not soft. Set by nvforever every frame (`texture_streaming`, with Texture
    /// streaming on, which gives up after a few seconds of its own); stays false without it.
    pub textures_busy: bool,
    /// It is the textures' turn: a travel's screen whose travel has gone out (behind black
    /// too), or the start's, waits for nothing but them ([`turn_given`]; the clouds' hold, which
    /// only begins once the screen has settled, does not count); a travel under the start's
    /// screen also waits for the start's own waits (its scripts, its residents still to place),
    /// so the hold comes once, at the true end. Set by the screen's own system, which alone
    /// knows all it waits for, its caps applied (physics, the scripts); false with no screen,
    /// under a cover, and cleared as a screen begins or comes down. nvforever's texture
    /// streamer begins its wait only then, the screen's last [design], since earlier there was
    /// nothing to size [observed: a Goodsprings start of this branch, 2026-12-19: no world
    /// shape it swept was shown until about 20 frames before the screen came down; cells are
    /// spawned hidden and shown when their last reference has spawned, nvforever `world.rs`
    /// `finish_cell`, which does not explain the whole wait]. It reads this one frame later and raises [`Loading::textures_busy`] in
    /// time: the frame the turn is given is the first of [`SETTLE_FRAMES`] the screen needs
    /// with nothing waited for, and the wait arrives in the next.
    pub textures_turn: bool,
    /// The bounce light of the destination is being made under the screen (nvforever
    /// `rtgi_volume::entry`, behind its developer aid; #3009), so the room is lit on its first
    /// frame. It gives up on its own within a limit of real time (stock light for the visit);
    /// stays false without it.
    pub rtgi_busy: bool,
    /// Made, and waiting to be drawn under the screen: counted as pipelines, under their cap
    /// ([`PIPELINE_CAP_SECS`]); stays false without it.
    pub rtgi_drawing: bool,
    /// The volumetric clouds are asked for but not yet drawn behind the screen with every texel
    /// cast since the last cut (nvforever `medium.rs` `clouds_gate`, set every frame). A settled
    /// screen waits for them up to [`CLOUDS_HOLD_SECS`]; stays false without them.
    pub clouds_busy: bool,
    /// They are so drawn, for the log as the screen comes down (false also without them).
    pub clouds_ready: bool,
    /// Since when only pipelines have been waited for (real time), and whether
    /// [`PIPELINE_CAP_SECS`] has passed this screen.
    pub pipelines_since: Option<f64>,
    pub pipelines_capped: bool,
    /// Since when the bounce light alone has been waited for, its pipelines' count held
    /// ([`carry_pipelines`]).
    pub pipelines_paused: Option<f64>,
    /// The cap has just passed: nvforever logs which pipelines are late.
    pub pipeline_cap_note: bool,
    /// The start's screen is not on the window yet (since this real time): the world holds
    /// off, so that its reads and pipelines do not come first ([`Loading::world_held`]).
    pub picture_hold: Option<std::time::Instant>,
    /// The screen that is up so far, timed as [`LoadPhases`].
    pub phases: LoadPhases,
    /// The last screen that came down, timed (issue #2407): nvforever's reports send it
    /// with a slow load.
    pub last_phases: Option<LoadPhases>,
}

/// The residents (nvforever `residents.rs`) under the start's screen: drawn behind it,
/// so that the first seconds of play do not spawn them a few a frame (docs/design/
/// loading-screen.md §1a).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StartActors {
    /// Residents drawn under the screen so far.
    pub placed: usize,
    /// Residents in view not drawn yet.
    pub left: usize,
    /// They are drawn under the screen, which waits for them; off with test aid
    /// `NVF_START_ACTORS_UNDER_SCREEN=0`, which draws them after it, as before.
    pub under_screen: bool,
    /// They may be drawn now (the cells around the player in, drawn and in physics, the
    /// scripts made). The screen waits for them before too, held by those, but
    /// [`PLACE_CAP_SECS`] counts only from here.
    pub drawing: bool,
}

/// Where a loading screen's time went (issue #2407): for each thing it waited for
/// ([`missing`]: cells to draw, cells in physics, actors to draw, actors to place,
/// pipelines, the scripts, the Pip-Boy warm-up, ALCS, textures to sharpen, the bounce
/// light), the real seconds from the screen coming up to the last frame it was still missing,
/// and the longest frame under the screen. A wait that ends last is what held the screen; a
/// long frame is work on the main thread (a cell built, a save read) where a long wait made of
/// short frames is work elsewhere (reads from the disk, the model and texture pools, pipeline
/// compiles) [engineering choice].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadPhases {
    /// Seconds the screen was up.
    pub total: f64,
    /// Each wait and when it ended, in the order first seen.
    pub until: Vec<(&'static str, f64)>,
    /// The longest frame under the screen (real seconds) and the frames counted.
    pub longest_frame: f64,
    pub frames: u32,
    /// What the game files gave under the screen: files, bytes, time in the reads and
    /// time queued for an archive (`fnv_vfs::read_stats`; from its first frame counted).
    pub reads: fnv_vfs::ReadStats,
    pub reads_from: Option<fnv_vfs::ReadStats>,
    /// The pipelines compiled under the screen and where their time went, summed over the
    /// compile threads (vendored bevy_render `nvf_pipeline_time`, #2407).
    pub pipelines: bevy::render::render_resource::NvfPipelineTime,
    pub pipelines_from: Option<bevy::render::render_resource::NvfPipelineTime>,
}

impl LoadPhases {
    /// Count a frame `at` seconds after the screen came up, `frame` long, still waiting for `wait`.
    pub fn note(&mut self, wait: &[&'static str], at: f64, frame: f64) {
        let now = fnv_vfs::read_stats();
        self.reads = now.since(self.reads_from.get_or_insert(now));
        let piped = bevy::render::render_resource::nvf_pipeline_time();
        self.pipelines = piped.since(self.pipelines_from.get_or_insert(piped));
        self.frames += 1;
        self.total = self.total.max(at);
        self.longest_frame = self.longest_frame.max(frame);
        for &w in wait {
            match self.until.iter_mut().find(|(n, _)| *n == w) {
                Some((_, t)) => *t = t.max(at),
                None => self.until.push((w, at)),
            }
        }
    }

    /// The log line's text: `up 3.40 s; cells to draw 3.10 s, pipelines 0.40 s; longest frame 0.90 s of 41; read 812 files, 95.0 MB, 0.30 s reading, 0.10 s queued for an archive; 45 pipelines compiled: 1.20 s queued for a thread, 0.30 s for the shader cache, 0.10 s composing, 0.40 s making modules, 2.00 s creating`
    /// (the pipelines' seconds are summed over the compile threads).
    pub fn text(&self) -> String {
        let waits = if self.until.is_empty() { "nothing waited for".to_string() } else { self.until.iter().map(|(n, t)| format!("{n} {t:.2} s")).collect::<Vec<_>>().join(", ") };
        let (r, p) = (&self.reads, &self.pipelines);
        format!(
            "up {:.2} s; {waits}; longest frame {:.2} s of {}; read {} files, {:.1} MB, {:.2} s reading, {:.2} s queued for an archive; {} pipelines compiled: {:.2} s queued for a thread, {:.2} s for the shader cache, {:.2} s composing, {:.2} s making modules, {:.2} s creating",
            self.total,
            self.longest_frame,
            self.frames,
            r.files,
            r.bytes as f64 / 1e6,
            r.read_ns as f64 / 1e9,
            r.queued_ns as f64 / 1e9,
            p.pipelines,
            p.queued_ms / 1e3,
            p.lock_ms / 1e3,
            p.compose_ms / 1e3,
            p.naga_ms / 1e3,
            p.create_ms / 1e3
        )
    }
}

impl Loading {
    /// Whether a settled screen is finishing under the upload limit of play.
    pub fn landing(&self) -> bool {
        self.landing > 0
    }

    /// Whether a loading screen is up.
    pub fn active(&self) -> bool {
        self.trip.is_some() || self.cover || self.start.is_some()
    }

    /// Fewer pipelines are waited for than the frame before (one was made): the cap's
    /// clock starts again, so the cap ends a screen only after [`PIPELINE_CAP_SECS`] without
    /// progress. A steadily shrinking queue is not stuck: on a cold driver cache a start can
    /// compile for 40 s (#7331), and on macOS the render thread spreads pipeline creates over
    /// the screen's frames (vendored bevy_render `nvf_set_loading_screen`). nvforever's
    /// `world::loading_gate` calls it, on every platform.
    pub fn pipelines_progressed(&mut self) {
        self.pipelines_since = None;
    }

    /// Whether the start's screen is up ([`StartCover`]). Its time counts on no test
    /// aid's clock (`nvf_play::pause::PlayClock`) and not in `--run-seconds`: they count
    /// from when it comes down.
    pub fn starting(&self) -> bool {
        self.start.is_some()
    }

    /// Whether a loading screen is up for travel (not for a [`CoverRequest`]).
    pub fn travelling(&self) -> bool {
        self.trip.is_some()
    }

    /// Whether the screen that is up only takes the player to another place, in the game
    /// that goes on: a travel's, its wait for a press too ([`Loading::click_to_exit`]); not
    /// the start's, nor a [`CoverRequest`]'s, which end the game being played or begin one.
    /// The Pip-Boy radio plays on behind it (`nvf_play::radio`).
    pub fn moves_player(&self) -> bool {
        !self.cover && self.start.is_none() && (self.trip.is_some() || (self.waiting_click && self.clicked_after_travel))
    }

    /// Whether a travel is up whose [`Travel`] has not gone out yet (the tests).
    pub fn travel_pending(&self) -> bool {
        self.trip.is_some_and(|t| !t.sent)
    }

    /// Whether the travel up goes on behind black ([`Loading::black_next`]).
    pub fn behind_black(&self) -> bool {
        self.trip.is_some_and(|t| t.black)
    }

    /// Whether the start's or the travel's screen has everything in and only waits out
    /// [`SETTLE_SECS`] before it comes down (nvforever `pipeline_prewarm` stops drawing the
    /// cells unculled then, so the first frame seen is culled).
    pub fn settling(&self) -> bool {
        match (&self.trip, &self.start) {
            (Some(trip), _) => trip.sent && trip.ready.is_some(),
            (None, Some(start)) => start.ready.is_some(),
            (None, None) => false,
        }
    }

    /// Whether the world holds off loading until the start's screen has been drawn. The hold
    /// began when model reads shared the pool that compiles the screen's pipelines
    /// (docs/design/loading-screen.md §1a). They have their own pool now; whether the hold
    /// still helps a start has not been measured (#1732).
    pub fn world_held(&self) -> bool {
        self.picture_hold.is_some()
    }

    /// Let the world load once the screen is `drawn`, or [`PICTURE_CAP_SECS`] after it came up.
    ///
    /// By the wall clock: `Time<Real>` stands still for a whole frame, and the first frames
    /// are the long ones the cap is there to outlast.
    pub fn release_picture_hold(&mut self, drawn: bool, now: std::time::Instant) {
        let Some(since) = self.picture_hold else { return };
        let waited = now.duration_since(since).as_secs_f64();
        if drawn || waited >= PICTURE_CAP_SECS {
            self.picture_hold = None;
            info!("loading screen: the world starts loading {waited:.2} s after the screen ({})", if drawn { "drawn" } else { "not drawn yet" });
        }
    }

    /// Whether a long frame would not be seen: a screen is up, or nothing is shown yet.
    pub fn unseen_frames(&self) -> bool {
        self.active() || self.unseen
    }

    /// Whether the start's screen has stopped waiting for its residents
    /// ([`PLACE_CAP_SECS`]): those left are drawn after it.
    pub fn placing_capped(&self) -> bool {
        self.placing_capped
    }

    /// A start's screen that is up, and settling or not, for the tests of who follows it.
    pub fn starting_for_test(settling: bool) -> Loading {
        Loading { start: Some(StartHold { started: 0.0, ready: settling.then_some((0.0, 0)) }), ..default() }
    }
}
