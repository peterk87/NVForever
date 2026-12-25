//! What the GPU and the render thread tell, put to use on the main thread.
//!
//! **Hidden actors** ([`HiddenActors`]). An actor behind a wall is within the view, so it used to
//! be posed at the full rate for its distance, though nobody sees it. With Occlusion culling on, the
//! GPU says which meshes it found hidden (vendored bevy_pbr `nvf_hidden.rs`); an actor all of
//! whose meshes have been hidden for several answers running is posed at the rate of one
//! off the screen (`locomotion.rs`), and at the full rate from the frame one of them is not.
//! Not when its shadow may be on the screen ([`HiddenFrame::on_screen`]), and never in a fight, a
//! talk or an attack: `locomotion.rs` poses those every frame whatever is seen of them.
//! `NVF_HIDDEN_ACTORS=0`: hidden actors are posed as seen ones.
//!
//! **Room for uploads** ([`upload_limit`]). While frames are fast, `world.rs` lets the render
//! thread send two or three times as much to the GPU in a frame. It looks at the frame time
//! alone, so it also did when that time *was* the render thread's, and made each such frame
//! longer. The render thread's own time is measured here (its schedule less its waits
//! for the window's image), and the raise is left out while it leaves less than [`ROOM_MS`]
//! of the frame. A frame limited by the GPU or by the main thread has that room by itself: it
//! is longer than the render thread's work. The limit never goes above what `world.rs`
//! allows nor below its base: less than that would hold back what is about to be seen.
//! `NVF_UPLOAD_ROOM=0`: the raise as before.
//!
//! `NVF_LESS_CPU_STATS=1` logs both every few seconds, with which of the main thread, the render
//! thread and the GPU took longest in the frames over [`SLOW_MS`] and what was sent in them.

use crate::light_shadows::{CastingLight, ShadowSource};
use crate::rt_shadows::RtSlottedLamps;
use bevy::ecs::system::SystemParam;
use bevy::light::CascadeShadowConfig;
use bevy::pbr::{NvfHiddenMeshes, NvfHiddenRead};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssetBytesPerFrameLimiter;
use bevy::render::renderer::{render_system, RenderQueue};
use bevy::render::view::SWAPCHAIN_WAITS;
use bevy::render::{Render, RenderApp, RenderSystems};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;
use std::time::Instant;

/// The render thread's time that must be left of a frame for its uploads to be raised, in
/// milliseconds [estimated: the render world's extract, which is not in its own time, takes up
/// to one of them; the raised limit's extra 4-8 MiB are about one more].
const ROOM_MS: f32 = 2.0;

/// A frame at least this long is a slow one in the log line, in milliseconds.
const SLOW_MS: f32 = 25.0;

/// How far past the sun's shadow distance an actor can stand and still cast into it, in world
/// units: a person's shadow with the sun 7 degrees up (128 units tall).
const LONG_SHADOW: f32 = 1024.0;

/// How far an actor reaches from where it stands, in world units: the biggest creatures' arms.
const ACTOR_REACH: f32 = 256.0;

/// `NVF_LESS_CPU_STATS=1`: the `less cpu, ...` lines.
pub fn less_cpu_stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"))
}

/// A switch that is on unless its variable is `0`, read once.
fn switch(name: &str, cell: &'static OnceLock<bool>) -> bool {
    *cell.get_or_init(|| !std::env::var(name).is_ok_and(|v| v.trim() == "0"))
}

/// The lights that can throw an actor's shadow: maps on now, or casting with its maps kept
/// between draws (light_shadows.rs switches those off for Bevy in most frames).
type Lamp = (Entity, &'static GlobalTransform, Option<&'static PointLight>, Option<&'static SpotLight>, Has<CastingLight>, Has<ShadowSource>);

/// Which actors nobody sees, for a system that may do less for them.
#[derive(SystemParam)]
pub struct HiddenActors<'w, 's> {
    meshes: Option<Res<'w, NvfHiddenMeshes>>,
    suns: Query<'w, 's, (&'static DirectionalLight, &'static CascadeShadowConfig)>,
    #[allow(clippy::type_complexity)]
    lamps: Query<'w, 's, Lamp, Or<(With<PointLight>, With<SpotLight>)>>,
    /// The lamps whose shadows are ray traced: no maps, but shadows.
    traced: Option<Res<'w, RtSlottedLamps>>,
    /// The lamps found casting this frame: where, and how far.
    casting: Local<'s, Vec<(Vec3, f32)>>,
}

impl HiddenActors<'_, '_> {
    /// This frame's answers. Drop [`HiddenFrame::meshes`] once the meshes have been asked
    /// about: the render world waits for it.
    pub fn frame(&mut self) -> HiddenFrame<'_> {
        static ON: OnceLock<bool> = OnceLock::new();
        self.casting.clear();
        let meshes = self.meshes.as_deref().filter(|_| switch("NVF_HIDDEN_ACTORS", &ON)).map(NvfHiddenMeshes::read).filter(NvfHiddenRead::says_anything);
        let mut sun_to = 0.0f32;
        if meshes.is_some() {
            for (sun, cascades) in &self.suns {
                if sun.shadow_maps_enabled {
                    sun_to = sun_to.max(cascades.bounds.last().map_or(f32::INFINITY, |far| far + LONG_SHADOW));
                }
            }
            for (e, at, point, spot, casts, source) in &self.lamps {
                let maps = point.is_some_and(|p| p.shadow_maps_enabled) || spot.is_some_and(|s| s.shadow_maps_enabled);
                if maps || casts || source || self.traced.as_ref().is_some_and(|t| t.contains(e)) {
                    let range = point.map_or(0.0, |p| p.range).max(spot.map_or(0.0, |s| s.range));
                    self.casting.push((at.translation(), range + ACTOR_REACH));
                }
            }
        }
        HiddenFrame { meshes, sun_to, casting: &self.casting }
    }
}

/// [`HiddenActors::frame`].
pub struct HiddenFrame<'a> {
    /// The meshes' answers; `None`: everything counts as seen.
    pub meshes: Option<NvfHiddenRead<'a>>,
    /// How far from the eye an actor may cast a shadow of the sun that is drawn.
    sun_to: f32,
    casting: &'a [(Vec3, f32)],
}

impl HiddenFrame<'_> {
    /// Whether nobody sees the mesh of `part` for now.
    pub fn hides(&self, part: Entity) -> bool {
        self.meshes.as_ref().is_some_and(|m| m.is_hidden(part))
    }

    /// Whether an actor counts as on the screen: a mesh of it is `seen`; or all within the view
    /// are hidden (`behind`) but its shadow may be seen, `at` standing in the reach of a lamp
    /// that casts, or `dist` from the eye where the sun's shadows are drawn. `counted`: this
    /// decides its rate, nothing else holds it at the full one (for the log line).
    pub fn on_screen(&self, seen: bool, behind: bool, at: Vec3, dist: f32, counted: bool) -> bool {
        if seen || !behind {
            return seen;
        }
        let shadow = dist <= self.sun_to || self.casting.iter().any(|(lamp, reach)| lamp.distance_squared(at) <= reach * reach);
        if counted && less_cpu_stats() {
            ACTORS[usize::from(shadow)].fetch_add(1, Relaxed);
        }
        shadow
    }
}

/// For the log line: hidden actors posed as unseen ones, and those kept as seen for their shadow.
static ACTORS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The render thread's own time and the time from one frame of it to the next, in milliseconds,
/// smoothed (`f32` bits). 0: not measured yet.
static RENDER_OWN: AtomicU32 = AtomicU32::new(0);
static RENDER_FRAME: AtomicU32 = AtomicU32::new(0);

/// Raises of the upload limit let through, and left out for want of room.
static RAISES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The main thread's latest schedule and the GPU's latest frame, in microseconds (only with
/// `NVF_LESS_CPU_STATS=1`).
static MAIN_TOOK: AtomicU64 = AtomicU64::new(0);
static GPU_TOOK: AtomicU64 = AtomicU64::new(0);

/// The upload limit for this frame: `raised`, what `world.rs` allows a fast frame, while the
/// render thread has room for it, else `base` (module notes).
pub fn upload_limit(base: usize, raised: usize) -> usize {
    static ON: OnceLock<bool> = OnceLock::new();
    if raised <= base || !switch("NVF_UPLOAD_ROOM", &ON) {
        return raised;
    }
    let ms = |v: &AtomicU32| f32::from_bits(v.load(Relaxed));
    let room = has_room(ms(&RENDER_OWN), ms(&RENDER_FRAME));
    RAISES[usize::from(!room)].fetch_add(1, Relaxed);
    if room { raised } else { base }
}

/// Whether a render thread busy for `own` of the `frame` milliseconds can take more uploads.
/// Yes while nothing is measured, as before.
fn has_room(own: f32, frame: f32) -> bool {
    own <= 0.0 || frame - own >= ROOM_MS
}

/// The smoothed value after `now`: up at once, down over about ten frames, so a frame that had
/// much to send counts for the next ones too.
fn smoothed(before: f32, now: f32) -> f32 {
    if now >= before { now } else { before + (now - before) * 0.1 }
}

/// Measures the render thread and says what the log line needs.
pub struct GpuFeedbackPlugin;

impl Plugin for GpuFeedbackPlugin {
    fn build(&self, app: &mut App) {
        if less_cpu_stats() {
            app.init_resource::<MainBegan>().add_systems(First, main_begin).add_systems(Last, main_end.before(crate::frame_pace::cap_rate));
        }
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        render
            .init_resource::<RenderBegan>()
            .add_systems(Render, render_begin.before(RenderSystems::ExtractCommands))
            .add_systems(Render, render_end.after(RenderSystems::PostCleanup));
        if less_cpu_stats() {
            render.add_systems(Render, gpu_done.in_set(RenderSystems::Render).after(render_system));
        }
    }
}

#[derive(Resource, Default)]
struct MainBegan(Option<Instant>);

fn main_begin(mut began: ResMut<MainBegan>) {
    began.0 = Some(Instant::now());
}

fn main_end(mut began: ResMut<MainBegan>) {
    if let Some(at) = began.0.take() {
        MAIN_TOOK.store(at.elapsed().as_micros() as u64, Relaxed);
    }
}

/// When the render thread's schedule began, and what the window's image had cost by then.
#[derive(Resource, Default)]
struct RenderBegan {
    at: Option<Instant>,
    /// From the schedule before to this one, in milliseconds.
    frame: f32,
    waited: u64,
    line: Line,
}

/// Nanoseconds spent waiting for the window's image or its present.
fn swapchain_waits() -> u64 {
    let (present, _, acquire, _) = SWAPCHAIN_WAITS.totals();
    present + acquire
}

fn render_begin(mut began: ResMut<RenderBegan>) {
    let now = Instant::now();
    began.frame = began.at.map_or(0.0, |at| (now - at).as_secs_f32() * 1000.0);
    began.at = Some(now);
    began.waited = swapchain_waits();
}

fn render_end(mut began: ResMut<RenderBegan>, sent: Option<Res<RenderAssetBytesPerFrameLimiter>>) {
    let Some(at) = began.at else { return };
    let waited = swapchain_waits().saturating_sub(began.waited) as f32 / 1e6;
    let own = (at.elapsed().as_secs_f32() * 1000.0 - waited).max(0.0);
    let store = |cell: &AtomicU32, now: f32| cell.store(smoothed(f32::from_bits(cell.load(Relaxed)), now).to_bits(), Relaxed);
    store(&RENDER_OWN, own);
    // The frame's length follows both ways alike: it is what the raise is measured against.
    RENDER_FRAME.store(began.frame.to_bits(), Relaxed);
    if less_cpu_stats() {
        let sent = sent.map_or(0, |s| s.bytes_written.load(Relaxed));
        let (frame, main) = (began.frame, MAIN_TOOK.load(Relaxed) as f32 / 1000.0);
        began.line.frame(frame, [main, own, GPU_TOOK.load(Relaxed) as f32 / 1000.0], sent);
    }
}

/// After the frame's submission: note when the GPU finishes it (as sync_log.rs).
fn gpu_done(queue: Res<RenderQueue>) {
    let submitted = Instant::now();
    queue.on_submitted_work_done(move || GPU_TOOK.store(submitted.elapsed().as_micros() as u64, Relaxed));
}

/// What the log lines gather.
#[derive(Default)]
struct Line {
    since: Option<Instant>,
    frames: u64,
    /// The slow frames by what took longest in them: the main thread, the render thread, the GPU.
    slow: [u64; 3],
    /// Bytes sent under a limit, in the slow frames and in the others.
    sent: [u64; 2],
}

/// Which of the main thread, the render thread and the GPU took longest.
fn longest(took: [f32; 3]) -> usize {
    (0..3).max_by(|a, b| took[*a].total_cmp(&took[*b])).unwrap_or(0)
}

impl Line {
    fn frame(&mut self, frame: f32, took: [f32; 3], sent: usize) {
        self.frames += 1;
        let slow = frame >= SLOW_MS;
        if slow {
            self.slow[longest(took)] += 1;
        }
        self.sent[usize::from(!slow)] += sent as u64;
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed().as_secs() < 5 {
            return;
        }
        let slow: u64 = self.slow.iter().sum();
        let mib = |bytes: u64, frames: u64| bytes as f64 / (1 << 20) as f64 / frames.max(1) as f64;
        info!(
            "less cpu, upload room: {} raised limits, {} left out for want of {ROOM_MS} ms; {slow} of {} frames over {SLOW_MS} ms, longest in them: main thread {}, render thread {}, GPU {}; {:.2} MiB sent in each, {:.2} in the others",
            RAISES[0].swap(0, Relaxed),
            RAISES[1].swap(0, Relaxed),
            self.frames,
            self.slow[0],
            self.slow[1],
            self.slow[2],
            mib(self.sent[0], slow),
            mib(self.sent[1], self.frames - slow),
        );
        let [less, kept] = [0, 1].map(|i| ACTORS[i].swap(0, Relaxed) as f64 / self.frames as f64);
        info!("less cpu, hidden actors: {less:.1} a frame posed as off the screen, {kept:.1} kept at their rate for their shadow");
        *self = Line { since: Some(Instant::now()), ..default() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sun_to: f32, casting: &[(Vec3, f32)]) -> HiddenFrame<'_> {
        HiddenFrame { meshes: None, sun_to, casting }
    }

    #[test]
    fn a_hidden_actor_counts_as_seen_while_its_shadow_may_be() {
        let lamps = [(Vec3::new(1000.0, 0.0, 0.0), 300.0)];
        let f = frame(5000.0, &lamps);
        let far = Vec3::new(9000.0, 0.0, 0.0);
        assert!(f.on_screen(true, false, far, 9000.0, true), "seen");
        assert!(f.on_screen(true, true, far, 9000.0, true), "one part seen, another behind something");
        assert!(!f.on_screen(false, false, Vec3::ZERO, 10.0, true), "off the screen, as before");
        assert!(!f.on_screen(false, true, far, 9000.0, true), "behind a wall, past every shadow");
        assert!(f.on_screen(false, true, far, 4000.0, true), "the sun's shadows reach there");
        assert!(f.on_screen(false, true, Vec3::new(1200.0, 0.0, 0.0), 9000.0, true), "a lamp lights it");
        assert!(!frame(0.0, &[]).on_screen(false, true, Vec3::ZERO, 10.0, true), "nothing casts");
    }

    /// The parameter over a world: no answers, no hidden actor; the lights are gathered by
    /// what casts, whether its maps are on this frame or kept.
    #[test]
    fn with_no_answers_nothing_is_hidden() {
        fn ask(mut hidden: HiddenActors, parts: Query<Entity>) {
            let frame = hidden.frame();
            assert!(frame.meshes.is_none() && parts.iter().all(|e| !frame.hides(e)));
        }
        let mut app = App::new();
        app.add_systems(Update, ask);
        app.world_mut().spawn((PointLight { shadow_maps_enabled: true, ..default() }, GlobalTransform::default()));
        app.update();
        // The resource is there before the first answer is.
        app.init_resource::<NvfHiddenMeshes>();
        app.update();
    }

    #[test]
    fn uploads_are_raised_only_with_room_on_the_render_thread() {
        assert!(has_room(0.0, 0.0), "nothing measured: as before");
        assert!(has_room(3.0, 8.0), "the main thread or the GPU sets the frame");
        assert!(!has_room(7.5, 8.0), "the render thread sets it");
        assert!(!has_room(6.5, 8.0));
        assert_eq!(upload_limit(4, 4), 4, "no raise to judge");
    }

    #[test]
    fn a_heavy_frame_counts_for_the_next_ones() {
        assert_eq!(smoothed(3.0, 9.0), 9.0);
        let mut own = 9.0;
        for _ in 0..5 {
            own = smoothed(own, 3.0);
        }
        assert!(own > 6.0);
        for _ in 0..40 {
            own = smoothed(own, 3.0);
        }
        assert!(own < 3.2);
    }

    #[test]
    fn the_longest_of_the_three_is_named() {
        assert_eq!([longest([9.0, 3.0, 5.0]), longest([2.0, 3.0, 1.0]), longest([2.0, 3.0, 5.0])], [0, 1, 2]);
    }
}
