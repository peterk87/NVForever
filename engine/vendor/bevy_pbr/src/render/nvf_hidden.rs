//! NVForever: the occlusion culling's answers, brought back to the CPU: which meshes the GPU
//! found hidden, and for how many frames running.
//!
//! **What comes back.** The late phase of the culling (mesh_preprocess.wesl `nvf_note_hidden`)
//! sets one bit for each mesh it leaves out because nearer things hide it, by the mesh's slot
//! in the instance buffer. The bits are copied out in the frame's own commands and mapped when
//! the GPU is done with them, on whichever thread polls the device; nothing here waits. With
//! 10,000 meshes that is 1.3 KB a frame.
//!
//! **How late.** The answer of frame N reaches the game's frame N+2 or N+3. An answer older
//! than [`READING_FRAMES`] is not used, so if they stop coming, everything counts as seen.
//!
//! **What counts as seen**, always: a mesh with no answer yet (new, or drawn by nothing that is
//! tested), one outside the view, one that opts out of the culling, everything after a cut of
//! the camera until an answer taken after it comes, and everything while a second camera draws
//! the same world ([`NvfHiddenMeshes`] in the main world; the answers are the main camera's).
//! And a mesh only counts as hidden when a box somewhat larger than its own is: by a margin
//! that grows with the camera's speed, and by where the mesh itself is heading.
//!
//! **Slots change hands.** A mesh keeps its slot while it is in the render world; then the slot
//! goes to another. The tracker keeps whose it is and since when, and an answer of an earlier
//! frame says nothing about the new owner.
//!
//! **Uses.** [`NvfHiddenMeshes`] in the main world, for work that may be done less often for
//! what nobody sees. [`NvfParkedItems`] in the render world: transparent items hidden for
//! [`SETTLED`] answers are left out of the batches and draws of the main view (vendored
//! bevy_render `batch_and_prepare_sorted_render_phase`), while the GPU goes on testing them.
//! That one is off, `NVF_HIDDEN_TRANSPARENT=1` turns it on to measure: on a walk between
//! houses it left out 2 of 73 items a frame, and in 10 of 420 frames something came round a
//! corner late, 4,030 of 230,400 pixels at worst [measured: nvf-assets
//! `tests/hidden_feedback.rs`]. Late work is no matter for what is only posed or loaded less
//! often; for what is drawn it is.
//!
//! Off unless `nvf_set_hidden_feedback(true)` was called before the app is finished; the
//! shader, the pipelines and the draws are then upstream's. `NVF_LESS_CPU_STATS=1` logs both.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock, RwLockReadGuard};
use std::time::Instant;

use bevy_app::{App, PreUpdate};
use bevy_camera::{visibility::RenderLayers, Camera, Camera3d};
use bevy_core_pipeline::prepass::nvf_late_draws::nvf_is_cut;
use bevy_diagnostic::FrameCount;
use bevy_ecs::{
    entity::{Entity, EntityHashMap},
    prelude::*,
};
use bevy_log::info;
use bevy_math::{Mat4, Vec3};
use bevy_render::{
    batching::gpu_preprocessing::{
        nvf_hidden_feedback, BatchedInstanceBuffers, NvfParkedItems, NvfSlotChange,
    },
    occlusion_culling::OcclusionCulling,
    render_resource::{
        binding_types::storage_buffer_sized, BindGroup, BindGroupEntries,
        BindGroupLayoutDescriptor, BindGroupLayoutEntries, Buffer, BufferDescriptor, BufferUsages,
        CommandEncoder, MapMode, PipelineCache, ShaderStages,
    },
    renderer::RenderDevice,
    view::{ExtractedView, RetainedViewEntity},
    Render, RenderApp, RenderSystems,
};
use bevy_transform::components::GlobalTransform;

use super::{collect_meshes_for_gpu_building, MeshInputUniform, MeshUniform};

/// The oldest answer that is used, in frames. The shader asks a moving mesh to be hidden this
/// far ahead of it (`NVF_FRAMES_AHEAD`), and the margin covers this many of the camera's steps.
pub const READING_FRAMES: u32 = 5;

/// Answers running before a mesh counts as hidden for good ([`NvfHiddenRead::is_hidden`]).
/// Something that flickers in and out behind a railing never gets there.
pub const SETTLED: u32 = 3;

/// The margin round a box while the camera stands still, as a part of the screen's height.
const MARGIN: f32 = 0.02;

/// The margin covers the camera's own movement past things this far away or farther, in world
/// units (a room's width). Nearer edges can uncover a mesh sooner than it is drawn again.
const MARGIN_DISTANCE: f32 = 200.0;

/// The widest margin; there the camera moves so fast that little counts as hidden.
const MARGIN_MOST: f32 = 0.3;

/// How far the camera may be from where an answer was taken for the transparent items to go by
/// it, in world units: five steps of a sprint. A faster camera has everything drawn.
const FAST: f32 = 64.0;

/// Copies in flight at most. The GPU is three frames behind at worst; with none free, that
/// frame's answer is left out.
const COPIES: usize = 4;

/// Whether the counters are logged (`NVF_LESS_CPU_STATS=1`).
fn stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_LESS_CPU_STATS").is_ok_and(|v| v.trim() == "1"))
}

/// One frame's answers.
struct Reading {
    frame: u32,
    /// The view they are for, and where it was.
    view: RetainedViewEntity,
    view_from_world: Mat4,
    /// One bit for each slot.
    words: Vec<u32>,
}

/// Where the last answer was taken.
#[derive(Clone, Copy)]
struct Taken {
    frame: u32,
    view: RetainedViewEntity,
    view_from_world: Mat4,
}

/// A slot of the instance buffer.
#[derive(Clone, Copy, Default)]
struct Slot {
    /// Whose it is, and the frame it was given out.
    owner: Option<Entity>,
    since: u32,
    /// Answers running that found it hidden.
    hidden: u8,
}

/// For every mesh, how many answers running found it hidden.
#[derive(Default)]
struct Tracker {
    slots: Vec<Slot>,
    slot_of: EntityHashMap<u32>,
    /// The slots whose count is not zero: only these and an answer's own bits are looked at.
    counted: Vec<u32>,
    /// The slots whose count has reached [`SETTLED`].
    settled: Vec<u32>,
    taken: Option<Taken>,
}

/// The bit of `slot` in `words`, set or cleared.
fn set_bit(words: &mut Vec<u32>, slot: usize, on: bool) {
    let (word, bit) = (slot / 32, 1 << (slot % 32));
    if on {
        if word >= words.len() {
            words.resize(word + 1, 0);
        }
        words[word] |= bit;
    } else if let Some(word) = words.get_mut(word) {
        *word &= !bit;
    }
}

impl Tracker {
    /// A slot was given out or taken back in `frame`.
    fn change(&mut self, change: NvfSlotChange, frame: u32) {
        let index = change.slot as usize;
        if index >= self.slots.len() {
            if change.owner.is_none() {
                return;
            }
            self.slots.resize(index + 1, Slot::default());
        }
        let owner = change.owner.map(|owner| owner.id());
        let before = core::mem::replace(&mut self.slots[index], Slot { owner, since: frame, hidden: 0 });
        if let Some(before) = before.owner
            && self.slot_of.get(&before) == Some(&change.slot)
        {
            self.slot_of.remove(&before);
        }
        if let Some(owner) = owner {
            self.slot_of.insert(owner, change.slot);
        }
        set_bit(&mut self.counted, index, false);
        set_bit(&mut self.settled, index, false);
    }

    /// Takes in one frame's answers. They come in the order of their frames.
    fn take(&mut self, reading: &Reading) {
        // After a cut, a change of view or a gap the counts start over: what hid a mesh then
        // is not what hides it now.
        let running = self.taken.is_some_and(|last| {
            last.view == reading.view
                && reading.frame.wrapping_sub(last.frame) <= READING_FRAMES
                && !nvf_is_cut(&last.view_from_world, &reading.view_from_world)
        });
        self.taken = Some(Taken {
            frame: reading.frame,
            view: reading.view,
            view_from_world: reading.view_from_world,
        });
        for word in 0..reading.words.len().max(self.counted.len()) {
            let hidden = reading.words.get(word).copied().unwrap_or(0);
            let mut look = hidden | self.counted.get(word).copied().unwrap_or(0);
            while look != 0 {
                let bit = look.trailing_zeros();
                look &= look - 1;
                let index = word * 32 + bit as usize;
                let Some(slot) = self.slots.get_mut(index) else {
                    break;
                };
                // Given out after that frame: the bit is about the mesh that had it before.
                let mine = slot.owner.is_some()
                    && reading.frame.wrapping_sub(slot.since) <= u32::MAX / 2;
                slot.hidden = if hidden >> bit & 1 != 0 && mine {
                    if running { slot.hidden.saturating_add(1) } else { 1 }
                } else {
                    0
                };
                let count = u32::from(slot.hidden);
                set_bit(&mut self.counted, index, count > 0);
                set_bit(&mut self.settled, index, count >= SETTLED);
            }
        }
    }

    fn readings(&self, entity: Entity) -> u32 {
        self.slot_of
            .get(&entity)
            .and_then(|slot| self.slots.get(*slot as usize))
            .map_or(0, |slot| u32::from(slot.hidden))
    }

    /// Whether the last answer still says something in `frame` for a camera that is at
    /// `view_from_world` now.
    fn holds(&self, frame: u32, view_from_world: &Mat4) -> bool {
        self.taken.is_some_and(|taken| {
            frame.wrapping_sub(taken.frame) <= READING_FRAMES
                && !nvf_is_cut(&taken.view_from_world, view_from_world)
        })
    }
}

/// Which meshes the main camera has not seen for a while, as the GPU's occlusion culling found
/// it two or three frames ago (the module comment has the rules).
///
/// For work that may be done less often, or later, for what nobody sees. Never for whether
/// something is drawn at all: it comes into view up to [`READING_FRAMES`] frames before this
/// says so. Both worlds have one; they share what they know, and each decides for its own
/// camera whether everything counts as seen.
#[derive(Resource, Clone, Default)]
pub struct NvfHiddenMeshes {
    tracker: Arc<RwLock<Tracker>>,
    /// The answers say something now. Off until the first one.
    holds: bool,
}

impl NvfHiddenMeshes {
    /// To ask about several meshes. Do not hold it over other work: the render world waits
    /// for it to take in the next answers.
    pub fn read(&self) -> NvfHiddenRead<'_> {
        NvfHiddenRead {
            tracker: self
                .holds
                .then(|| self.tracker.read().unwrap_or_else(PoisonError::into_inner)),
        }
    }

    /// For how many answers running (about as many frames) the mesh of `entity` has been
    /// hidden; 0: seen, or nothing is known.
    pub fn readings(&self, entity: Entity) -> u32 {
        self.read().readings(entity)
    }
}

/// [`NvfHiddenMeshes::read`].
pub struct NvfHiddenRead<'a> {
    tracker: Option<RwLockReadGuard<'a, Tracker>>,
}

impl NvfHiddenRead<'_> {
    /// Whether anything can be hidden at the moment. When not, there is no need to ask.
    pub fn says_anything(&self) -> bool {
        self.tracker.is_some()
    }

    /// [`NvfHiddenMeshes::readings`].
    #[inline]
    pub fn readings(&self, entity: Entity) -> u32 {
        self.tracker.as_ref().map_or(0, |tracker| tracker.readings(entity))
    }

    /// Whether the mesh of `entity` has been hidden for [`SETTLED`] answers running.
    #[inline]
    pub fn is_hidden(&self, entity: Entity) -> bool {
        self.readings(entity) >= SETTLED
    }
}

/// A buffer the bits are copied to and read from.
struct Copy {
    buffer: Buffer,
    /// From the copy until it has been read.
    busy: Arc<AtomicBool>,
}

/// This frame's copy, mapped once its commands are with the GPU.
struct Made {
    buffer: Buffer,
    busy: Arc<AtomicBool>,
    bytes: u64,
    taken: Taken,
}

/// Answers that arrived and were not taken in yet, and lists to use again.
#[derive(Default)]
struct Arrived {
    readings: Vec<Reading>,
    spare: Vec<Vec<u32>>,
}

/// The bits on the GPU and their way back.
#[derive(Resource)]
pub struct NvfHiddenReadback {
    bits: Option<(Buffer, BindGroup)>,
    copies: Vec<Copy>,
    made: Option<Made>,
    /// The frame the bits were last cleared for.
    frame: Option<u32>,
    arrived: Arc<Mutex<Arrived>>,
    /// The margin of this frame's test, and where the camera was in the last one.
    pub(super) margin: f32,
    eye: Option<Vec3>,
    /// Frames whose answer was left out because no copy was free.
    skipped: u32,
}

impl FromWorld for NvfHiddenReadback {
    fn from_world(_: &mut World) -> Self {
        NvfHiddenReadback {
            bits: None,
            copies: Vec::new(),
            made: None,
            frame: None,
            arrived: Arc::default(),
            margin: MARGIN,
            eye: None,
            skipped: 0,
        }
    }
}

/// Group 1 of the late culling pipeline: the bits.
pub(super) fn hidden_bind_group_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "nvf hidden meshes bind group layout",
        &BindGroupLayoutEntries::single(ShaderStages::COMPUTE, storage_buffer_sized(false, None)),
    )
}

/// Clears the bits for the view that is about to be tested and gives the group to bind.
///
/// With several culled cameras the first one's answers count; a later one's bits are written
/// after the copy and cleared next frame.
pub(super) fn begin(
    readback: &mut NvfHiddenReadback,
    encoder: &mut CommandEncoder,
    device: &RenderDevice,
    pipelines: &PipelineCache,
    slots: usize,
    frame: u32,
) -> BindGroup {
    // One bit each; 65,536 slots are 8 KB.
    let bytes = (slots.div_ceil(32) as u64 * 4).max(8192).next_power_of_two();
    if readback.bits.as_ref().is_none_or(|(buffer, _)| buffer.size() < bytes) {
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("nvf hidden meshes"),
            size: bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(
            "nvf hidden meshes bind group",
            &pipelines.get_bind_group_layout(&hidden_bind_group_layout()),
            &BindGroupEntries::single(buffer.as_entire_binding()),
        );
        readback.bits = Some((buffer, group));
        // Too small now. Those in flight are kept alive by their own callbacks.
        readback.copies.clear();
    }
    let (buffer, group) = readback.bits.as_ref().expect("made above");
    if readback.frame != Some(frame) {
        encoder.clear_buffer(buffer, 0, None);
    }
    group.clone()
}

/// Copies the bits out, for the first view tested in a frame.
pub(super) fn end(
    readback: &mut NvfHiddenReadback,
    encoder: &mut CommandEncoder,
    device: &RenderDevice,
    view: &ExtractedView,
    slots: usize,
    frame: u32,
) {
    if readback.frame.replace(frame) == Some(frame) {
        return;
    }
    let Some((bits, _)) = &readback.bits else {
        return;
    };
    let free = readback.copies.iter().position(|copy| !copy.busy.load(Ordering::Acquire));
    let at = match free {
        Some(at) => at,
        None if readback.copies.len() < COPIES => {
            readback.copies.push(Copy {
                buffer: device.create_buffer(&BufferDescriptor {
                    label: Some("nvf hidden meshes, to read"),
                    size: bits.size(),
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                busy: Arc::default(),
            });
            readback.copies.len() - 1
        }
        None => {
            readback.skipped += 1;
            return;
        }
    };
    let bytes = (slots.div_ceil(32) as u64 * 4).max(4);
    let copy = &readback.copies[at];
    encoder.copy_buffer_to_buffer(bits, 0, &copy.buffer, 0, bytes);
    copy.busy.store(true, Ordering::Release);
    readback.made = Some(Made {
        buffer: copy.buffer.clone(),
        busy: copy.busy.clone(),
        bytes,
        taken: Taken {
            frame,
            view: view.retained_view_entity,
            view_from_world: view.world_from_view.to_matrix().inverse(),
        },
    });
}

/// Asks for this frame's copy once the frame's commands were submitted. The answer is put on
/// the list by the thread that polls the device (nvforever `gpu_poll`) or by a later submit.
fn map_copy(mut readback: ResMut<NvfHiddenReadback>) {
    let Some(Made { buffer, busy, bytes, taken }) = readback.made.take() else {
        return;
    };
    let arrived = readback.arrived.clone();
    buffer.clone().slice(..bytes).map_async(MapMode::Read, move |result| {
        if result.is_ok() {
            if let Ok(mapped) = buffer.slice(..bytes).get_mapped_range() {
                let mut arrived = arrived.lock().unwrap_or_else(PoisonError::into_inner);
                let mut words = arrived.spare.pop().unwrap_or_default();
                words.clear();
                words.extend(
                    mapped
                        .chunks_exact(4)
                        .map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]])),
                );
                arrived.readings.push(Reading {
                    frame: taken.frame,
                    view: taken.view,
                    view_from_world: taken.view_from_world,
                    words,
                });
            }
            buffer.unmap();
        }
        busy.store(false, Ordering::Release);
    });
}

/// What [`take_answers`] counts between two log lines.
#[derive(Default)]
struct Counts {
    since: Option<Instant>,
    frames: u32,
    readings: u32,
    late: u32,
    latest: u32,
    all_seen: u32,
    all_drawn: u32,
    nanos: u64,
    left_out: u64,
    looked_at: u64,
}

/// Takes in the slots that changed hands and the answers that arrived, and decides which
/// transparent items are left out of this frame's draws. After the frame's meshes have their
/// slots, before anything is batched.
fn take_answers(
    mut readback: ResMut<NvfHiddenReadback>,
    mut hidden: ResMut<NvfHiddenMeshes>,
    instances: Option<ResMut<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>>,
    mut parked: ResMut<NvfParkedItems>,
    views: Query<&ExtractedView, With<OcclusionCulling>>,
    frame: Res<FrameCount>,
    mut counts: Local<Counts>,
) {
    let start = stats().then(Instant::now);
    let frame = frame.0;
    let hidden = &mut *hidden;
    let readback = &mut *readback;
    let mut tracker = hidden.tracker.write().unwrap_or_else(PoisonError::into_inner);
    let tracker = &mut *tracker;
    if let Some(mut instances) = instances {
        for change in instances.current_input_buffer.nvf_take_slot_changes() {
            tracker.change(change, frame);
        }
    }
    {
        let mut arrived = readback.arrived.lock().unwrap_or_else(PoisonError::into_inner);
        let Arrived { readings, spare } = &mut *arrived;
        let wait = NVF_ANSWER_DELAY.load(Ordering::Relaxed);
        let ready = readings.partition_point(|reading| frame.wrapping_sub(reading.frame) >= wait);
        for reading in readings.drain(..ready) {
            tracker.take(&reading);
            let late = frame.wrapping_sub(reading.frame);
            counts.readings += 1;
            counts.late += late;
            counts.latest = counts.latest.max(late);
            spare.push(reading.words);
        }
    }

    // The view the answers are for, where it is now.
    let view = tracker
        .taken
        .and_then(|taken| views.iter().find(|view| view.retained_view_entity == taken.view))
        .or_else(|| views.iter().next());
    let now = view.map(|view| view.world_from_view.to_matrix().inverse());
    hidden.holds = now.is_some_and(|now| tracker.holds(frame, &now));

    // How far the camera goes in a frame decides how much room this frame's test leaves.
    let eye = view.map(|view| view.world_from_view.translation());
    let step = match (readback.eye, eye) {
        (Some(before), Some(now)) => before.distance(now),
        _ => 0.0,
    };
    readback.eye = eye;
    readback.margin = margin(step, view.map_or(1.0, |view| view.clip_from_view.y_axis.y));

    parked.slots.clear();
    parked.view = None;
    let slow = tracker.taken.is_some_and(|taken| {
        eye.is_some_and(|eye| {
            taken.view_from_world.inverse().w_axis.truncate().distance_squared(eye) <= FAST * FAST
        })
    });
    if hidden.holds && slow && nvf_transparent_parking() {
        parked.view = tracker.taken.map(|taken| taken.view);
        parked.slots.extend_from_slice(&tracker.settled);
    }

    if let Some(start) = start {
        counts.frames += 1;
        counts.all_seen += u32::from(!hidden.holds);
        counts.all_drawn += u32::from(parked.view.is_none());
        counts.nanos += start.elapsed().as_nanos() as u64;
        report(&mut counts, tracker, readback.skipped, &parked);
    }
}

/// The margin round a box for a camera that went `step` units since the last frame;
/// `scale`: one over the tangent of half the view's height.
fn margin(step: f32, scale: f32) -> f32 {
    let past = step * READING_FRAMES as f32 / MARGIN_DISTANCE;
    let margin = MARGIN + past * scale * 0.5;
    // A jump of the camera gives no number worth having.
    if margin.is_finite() { margin.min(MARGIN_MOST) } else { MARGIN_MOST }
}

/// One line each for the answers and for the transparent items, every five seconds.
fn report(counts: &mut Counts, tracker: &Tracker, skipped: u32, parked: &NvfParkedItems) {
    let since = *counts.since.get_or_insert_with(Instant::now);
    if since.elapsed().as_secs() < 5 {
        return;
    }
    let bits = |words: &[u32]| words.iter().map(|word| word.count_ones()).sum::<u32>();
    let (left_out, looked_at) =
        (parked.left_out.load(Ordering::Relaxed), parked.looked_at.load(Ordering::Relaxed));
    let frames = counts.frames.max(1);
    info!(
        "less cpu, hidden meshes: {} of {} hidden, {} for {SETTLED} answers or more; answers {:.1} frames late, {} at most, {} of {frames} frames without one that holds, {skipped} left out so far; {:.1} us a frame",
        bits(&tracker.counted),
        tracker.slot_of.len(),
        bits(&tracker.settled),
        f64::from(counts.late) / f64::from(counts.readings.max(1)),
        counts.latest,
        counts.all_seen,
        counts.nanos as f64 / 1000.0 / f64::from(frames),
    );
    info!(
        "less cpu, hidden transparent items: {:.1} of {:.1} a frame left out; all drawn in {} of {frames} frames",
        (left_out - counts.left_out) as f64 / f64::from(frames),
        (looked_at - counts.looked_at) as f64 / f64::from(frames),
        counts.all_drawn,
    );
    *counts = Counts { since: Some(Instant::now()), left_out, looked_at, ..Counts::default() };
}

static NVF_ANSWER_DELAY: AtomicU32 = AtomicU32::new(0);

/// For tests: answers are taken in no sooner than so many frames after their own, as on a
/// machine whose GPU is that far behind.
pub fn nvf_set_answer_delay(frames: u32) {
    NVF_ANSWER_DELAY.store(frames, Ordering::Relaxed);
}

static NVF_TRANSPARENT_PARKING: AtomicBool = AtomicBool::new(false);

/// Whether transparent items hidden for a while are left out of the draws. For tests, which
/// compare the two in one process; a run has `NVF_HIDDEN_TRANSPARENT=1`.
pub fn nvf_set_transparent_parking(on: bool) {
    NVF_TRANSPARENT_PARKING.store(on, Ordering::Relaxed);
}

fn nvf_transparent_parking() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| std::env::var("NVF_HIDDEN_TRANSPARENT").is_ok_and(|v| v.trim() == "1"))
        || NVF_TRANSPARENT_PARKING.load(Ordering::Relaxed)
}

/// Decides, each frame, whether the main world may go by the answers: not after a cut, not
/// when they are old, and not while another camera draws the same world (a scope, a
/// reflection), whose view they are not.
fn judge_answers(
    mut hidden: ResMut<NvfHiddenMeshes>,
    frame: Res<FrameCount>,
    cameras: Query<
        (&Camera, &GlobalTransform, Option<&RenderLayers>, Has<OcclusionCulling>),
        With<Camera3d>,
    >,
) {
    let mut culled = None;
    for (camera, at, layers, culls) in &cameras {
        if camera.is_active && culls {
            if culled.is_some() {
                hidden.holds = false;
                return;
            }
            culled = Some((at, layers.cloned().unwrap_or_default()));
        }
    }
    let holds = culled.is_some_and(|(at, seen)| {
        let alone = cameras.iter().all(|(camera, _, layers, culls)| {
            culls || !camera.is_active || !layers.unwrap_or_default().intersects(&seen)
        });
        alone && {
            let tracker = hidden.tracker.read().unwrap_or_else(PoisonError::into_inner);
            tracker.holds(frame.0, &at.to_matrix().inverse())
        }
    });
    hidden.holds = holds;
}

/// Adds the feedback to an app whose culling runs on the GPU, when it is asked for.
pub(super) fn build(app: &mut App) {
    if !nvf_hidden_feedback() {
        return;
    }
    let hidden = NvfHiddenMeshes::default();
    app.insert_resource(hidden.clone()).add_systems(PreUpdate, judge_answers);
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    use bevy_render::GpuResourceAppExt as _;
    render_app
        .insert_resource(hidden)
        .init_resource::<NvfParkedItems>()
        .init_gpu_resource::<NvfHiddenReadback>()
        .add_systems(
            Render,
            (
                take_answers
                    .in_set(RenderSystems::PrepareMeshes)
                    .after(collect_meshes_for_gpu_building),
                map_copy.in_set(RenderSystems::Cleanup),
            ),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_math::Quat;
    use bevy_render::sync_world::MainEntity;

    fn the_view() -> RetainedViewEntity {
        RetainedViewEntity::new(MainEntity::from(entity(1000)), None, 0)
    }

    fn at(eye: Vec3, yaw: f32) -> Mat4 {
        Mat4::from_rotation_translation(Quat::from_rotation_y(yaw.to_radians()), eye).inverse()
    }

    fn reading(frame: u32, view_from_world: Mat4, hidden: &[u32]) -> Reading {
        let mut words = vec![0; 4];
        for slot in hidden {
            words[*slot as usize / 32] |= 1 << (slot % 32);
        }
        Reading { frame, view: the_view(), view_from_world, words }
    }

    fn entity(index: u32) -> Entity {
        Entity::from_raw_u32(index).unwrap()
    }

    fn give(tracker: &mut Tracker, slot: u32, owner: u32, frame: u32) {
        tracker.change(NvfSlotChange { slot, owner: Some(entity(owner).into()) }, frame);
    }

    #[test]
    fn answers_running_are_counted_and_one_that_sees_it_starts_over() {
        let mut tracker = Tracker::default();
        give(&mut tracker, 40, 7, 1);
        give(&mut tracker, 3, 8, 1);
        let view = at(Vec3::ZERO, 0.0);
        for frame in 1..=4 {
            tracker.take(&reading(frame, view, &[40]));
            assert_eq!(tracker.readings(entity(7)), frame);
            assert_eq!(tracker.readings(entity(8)), 0, "the other slot");
            assert_eq!(tracker.settled.iter().any(|word| *word != 0), frame >= SETTLED);
        }
        assert_eq!(tracker.readings(entity(9)), 0, "a mesh nobody knows is seen");
        tracker.take(&reading(5, view, &[]));
        assert_eq!(tracker.readings(entity(7)), 0);
        assert!(tracker.settled.iter().chain(&tracker.counted).all(|word| *word == 0));
        for frame in 6..=400 {
            tracker.take(&reading(frame, view, &[40]));
        }
        assert_eq!(tracker.readings(entity(7)), 255, "the count stops, it does not wrap");
    }

    #[test]
    fn an_answer_says_nothing_about_a_mesh_that_got_the_slot_later() {
        let mut tracker = Tracker::default();
        let view = at(Vec3::ZERO, 0.0);
        give(&mut tracker, 5, 1, 10);
        for frame in 10..14 {
            tracker.take(&reading(frame, view, &[5]));
        }
        assert_eq!(tracker.readings(entity(1)), 4);
        // Taken back and given to another in one frame, with two answers under way.
        tracker.change(NvfSlotChange { slot: 5, owner: None }, 16);
        assert_eq!(tracker.readings(entity(1)), 0, "it left");
        give(&mut tracker, 5, 2, 16);
        tracker.take(&reading(14, view, &[5]));
        tracker.take(&reading(15, view, &[5]));
        assert_eq!(tracker.readings(entity(2)), 0, "those were about the other");
        assert!(tracker.settled.iter().all(|word| *word == 0));
        tracker.take(&reading(16, view, &[5]));
        assert_eq!(tracker.readings(entity(2)), 1);
        // The first comes back to another slot, while its old one is taken back late.
        give(&mut tracker, 6, 1, 17);
        tracker.take(&reading(17, view, &[5, 6]));
        assert_eq!((tracker.readings(entity(1)), tracker.readings(entity(2))), (1, 2));
        give(&mut tracker, 9, 2, 18);
        tracker.change(NvfSlotChange { slot: 5, owner: None }, 18);
        tracker.take(&reading(18, view, &[9]));
        assert_eq!(tracker.readings(entity(2)), 1, "its new slot is not taken back with the old");
    }

    #[test]
    fn a_cut_or_a_gap_starts_the_counts_over_and_old_answers_say_nothing() {
        let mut tracker = Tracker::default();
        give(&mut tracker, 0, 1, 1);
        let here = at(Vec3::ZERO, 0.0);
        assert!(!tracker.holds(1, &here), "no answer yet");
        for frame in 1..=5 {
            tracker.take(&reading(frame, here, &[0]));
        }
        assert!(tracker.holds(5 + READING_FRAMES, &here));
        assert!(!tracker.holds(6 + READING_FRAMES, &here), "too old");
        assert!(tracker.holds(7, &at(Vec3::X * 30.0, 5.0)), "a step and a look round");
        let there = at(Vec3::X * 900.0, 0.0);
        assert!(!tracker.holds(7, &there), "moved away");
        assert!(!tracker.holds(7, &at(Vec3::ZERO, 90.0)), "turned away");
        tracker.take(&reading(8, there, &[0]));
        assert_eq!(tracker.readings(entity(1)), 1, "after the cut");
        assert!(tracker.holds(9, &there));
        tracker.take(&reading(9, there, &[0]));
        assert_eq!(tracker.readings(entity(1)), 2);
        tracker.take(&reading(9 + READING_FRAMES + 1, there, &[0]));
        assert_eq!(tracker.readings(entity(1)), 1, "after a gap");
    }

    #[test]
    fn the_margin_grows_with_the_cameras_speed_and_stops() {
        assert_eq!(margin(0.0, 1.3), MARGIN);
        assert!(margin(7.0, 1.3) > margin(3.0, 1.3));
        // Five steps of 7 units past an edge 200 away shift what is behind it by 35 / 200.
        assert!((margin(7.0, 2.0) - MARGIN - 0.175).abs() < 1e-6);
        assert_eq!(margin(1.0e9, 1.3), MARGIN_MOST);
        assert_eq!(margin(f32::NAN, 1.3), MARGIN_MOST);
    }

    #[test]
    fn a_second_camera_on_the_same_world_makes_everything_seen() {
        let mut app = App::new();
        let hidden = NvfHiddenMeshes::default();
        {
            let mut tracker = hidden.tracker.write().unwrap();
            give(&mut tracker, 0, 1, 0);
            for frame in 0..4 {
                tracker.take(&reading(frame, Mat4::IDENTITY, &[0]));
            }
        }
        app.insert_resource(hidden).insert_resource(FrameCount(4)).add_systems(PreUpdate, judge_answers);
        let world = |app: &mut App, layers: &[usize], active: bool| {
            let camera = Camera { is_active: active, ..Default::default() };
            app.world_mut()
                .spawn((Camera3d::default(), camera, GlobalTransform::IDENTITY, RenderLayers::from_layers(layers)))
                .id()
        };
        let asked = |app: &mut App| {
            app.update();
            app.world().resource::<NvfHiddenMeshes>().readings(entity(1))
        };
        assert_eq!(asked(&mut app), 0, "no camera");
        let main = world(&mut app, &[0, 2], true);
        assert_eq!(asked(&mut app), 0, "a camera that does not cull");
        app.world_mut().entity_mut(main).insert(OcclusionCulling);
        assert_eq!(asked(&mut app), 4);
        world(&mut app, &[7], true);
        assert_eq!(asked(&mut app), 4, "a menu's own camera");
        let scope = world(&mut app, &[0], false);
        assert_eq!(asked(&mut app), 4, "the scope is put away");
        app.world_mut().get_mut::<Camera>(scope).unwrap().is_active = true;
        assert_eq!(asked(&mut app), 0, "through the scope");
        app.world_mut().despawn(scope);
        assert_eq!(asked(&mut app), 4);
        app.world_mut().get_mut::<GlobalTransform>(main).unwrap().clone_from(&GlobalTransform::from_xyz(900.0, 0.0, 0.0));
        assert_eq!(asked(&mut app), 0, "a door");
    }
}
