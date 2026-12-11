use crate::diagnostic::internal::DiagnosticsRecorder;
use crate::render_phase::TrackedRenderPass;
use crate::render_resource::{CommandEncoder, RenderPassDescriptor};
use crate::renderer::{wgpu_wrapper, RenderDevice};
use alloc::borrow::Cow;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::change_detection::Tick;
use bevy_ecs::component::ComponentId;
use bevy_ecs::prelude::*;
use bevy_ecs::query::{QueryData, QueryFilter, QueryState};
use bevy_ecs::system::{
    Deferred, SystemAccess, SystemBuffer, SystemMeta, SystemName, SystemParam,
    SystemParamValidationError,
};
use bevy_ecs::world::unsafe_world_cell::UnsafeWorldCell;
use bevy_ecs::world::DeferredWorld;
#[cfg(feature = "trace")]
use bevy_log::info_span;
#[cfg(not(target_arch = "wasm32"))]
use bevy_tasks::ComputeTaskPool;
use core::marker::PhantomData;
use wgpu::CommandBuffer;

#[derive(Default)]
struct PendingCommandBuffersInner {
    commands: Vec<PendingCommandBuffer>,
}

enum PendingCommandBuffer {
    Buffer(CommandBuffer),
    Encoder {
        encoder: CommandEncoder,
        #[cfg(feature = "trace")]
        name: Cow<'static, str>,
    },
    // NVForever early finish (#1427): an encoder whose system is done, already handed to
    // the compute threads to finish while the render thread records the systems after it.
    #[cfg(not(target_arch = "wasm32"))]
    Early(alloc::sync::Arc<early::EarlyFinish>),
}

/// NVForever encoder threads (2026-12-11): nanoseconds the process's main thread spent
/// finishing render encoders, and blocked waiting for one, and how many times, since the
/// start. Bevy's `TaskPool::scope` ticks the compute pool's shared executor on the calling
/// thread, so the main thread, inside any parallel query or scope of its own, can take an
/// encoder-finishing task (or the submission's wait for one) from the render thread and hold
/// up its own frame for it. A measuring aid (nvforever `sync_log.rs`); with the encoder
/// threads on (the default) both should stay 0.
pub struct MainThreadEncoders {
    pub nanos: core::sync::atomic::AtomicU64,
    pub count: core::sync::atomic::AtomicU64,
}

/// See [`MainThreadEncoders`]: encoders finished on the main thread.
pub static MAIN_THREAD_ENCODER_FINISH: MainThreadEncoders = MainThreadEncoders {
    nanos: core::sync::atomic::AtomicU64::new(0),
    count: core::sync::atomic::AtomicU64::new(0),
};

/// See [`MainThreadEncoders`]: the main thread blocked on an encoder another thread finishes.
pub static MAIN_THREAD_ENCODER_WAIT: MainThreadEncoders = MainThreadEncoders {
    nanos: core::sync::atomic::AtomicU64::new(0),
    count: core::sync::atomic::AtomicU64::new(0),
};

#[cfg(not(target_arch = "wasm32"))]
fn on_main_thread(counter: &MainThreadEncoders, began: std::time::Instant) {
    use core::sync::atomic::Ordering::Relaxed;
    if std::thread::current().name() == Some("main") {
        counter.nanos.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
        counter.count.fetch_add(1, Relaxed);
    }
}

/// NVForever encoder threads (2026-12-11): the encoders systems are done with are finished on
/// threads of their own (`nvf-encoder <n>`), not as tasks of the compute pool. A compute-pool
/// task can be run by any thread ticking the pool's shared executor, and Bevy's
/// `TaskPool::scope` ticks it on the calling thread (bevy_tasks 0.20.1 `task_pool.rs`,
/// `scope` and `execute_global_scope`): the main thread, inside any parallel query or scope of
/// its own, took the render thread's encoders (the blended pass's took 1-3 ms on the Strip)
/// or blocked on one, and its frame waited. Here only these threads and the render thread
/// (in the submission) finish encoders. `NVF_ENCODER_THREADS=<n>` sets how many (default 2,
/// the compute pool's size on a 4-core CPU); `0` puts the compute pool back.
#[cfg(not(target_arch = "wasm32"))]
mod encoder_threads {
    use super::early::EarlyFinish;
    use alloc::collections::VecDeque;
    use alloc::sync::Arc;
    use std::sync::{Condvar, Mutex, OnceLock};

    pub(super) struct Pool {
        jobs: Mutex<VecDeque<Arc<EarlyFinish>>>,
        ready: Condvar,
    }

    impl Pool {
        pub(super) fn push(&self, job: Arc<EarlyFinish>) {
            self.jobs.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
            self.ready.notify_one();
        }

        fn work(&self) {
            loop {
                let job = {
                    let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(job) = jobs.pop_front() {
                            break job;
                        }
                        jobs = self.ready.wait(jobs).unwrap_or_else(|e| e.into_inner());
                    }
                };
                // A panic finishing an encoder marks its slot taken (`UnwindGuard`), so the
                // submission panics on the render thread; this thread goes on.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
            }
        }
    }

    /// The threads, started on first use; `None` with `NVF_ENCODER_THREADS=0` or when no
    /// thread could be started.
    pub(super) fn pool() -> Option<&'static Pool> {
        static POOL: OnceLock<Option<&'static Pool>> = OnceLock::new();
        *POOL.get_or_init(|| {
            let threads = std::env::var("NVF_ENCODER_THREADS")
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(2)
                .min(8);
            if threads == 0 {
                bevy_log::info!("render encoders: finished on the compute pool (NVF_ENCODER_THREADS=0)");
                return None;
            }
            let pool: &'static Pool = Box::leak(Box::new(Pool { jobs: Mutex::new(VecDeque::new()), ready: Condvar::new() }));
            let mut started = 0;
            for i in 0..threads {
                let spawned = std::thread::Builder::new()
                    .name(alloc::format!("nvf-encoder {i}"))
                    .spawn(move || pool.work());
                match spawned {
                    Ok(_) => started += 1,
                    Err(e) => bevy_log::warn!("render encoders: thread {i} not started: {e}"),
                }
            }
            if started == 0 {
                return None;
            }
            bevy_log::info!("render encoders: finished on {started} thread(s) of their own (NVF_ENCODER_THREADS=0: the compute pool)");
            Some(pool)
        })
    }
}

/// NVForever early finish (#1427). Upstream finishes every pending encoder at once, in
/// `submit_pending_command_buffers`, while the render thread waits. Here an encoder is
/// handed to the compute threads as soon as the system that recorded it is done
/// ([`RenderContextState`]'s `queue`), so most are finished by the time the frame is
/// submitted. Whichever of a compute thread or the submission reaches an encoder first
/// finishes it; the submission waits only for one already being finished. The command
/// buffers are submitted in the same order as upstream.
#[cfg(not(target_arch = "wasm32"))]
mod early {
    use super::*;
    use alloc::sync::Arc;
    use std::sync::{Condvar, Mutex};

    enum State {
        Waiting {
            encoder: CommandEncoder,
            #[cfg(feature = "trace")]
            name: Cow<'static, str>,
        },
        Running,
        Done(CommandBuffer),
        Taken,
    }

    pub(super) enum ClaimResult {
        Done(CommandBuffer),
        Claimed {
            encoder: CommandEncoder,
            #[cfg(feature = "trace")]
            name: Cow<'static, str>,
        },
        Running,
    }

    pub(super) struct EarlyFinish {
        state: Mutex<State>,
        done: Condvar,
    }

    /// Marks the slot taken if the finishing thread unwinds, so the submission panics
    /// instead of waiting for ever.
    struct UnwindGuard<'a>(&'a EarlyFinish, bool);

    impl Drop for UnwindGuard<'_> {
        fn drop(&mut self) {
            if !self.1 {
                *self.0.state.lock().unwrap_or_else(|e| e.into_inner()) = State::Taken;
                self.0.done.notify_all();
            }
        }
    }

    fn finish(
        encoder: CommandEncoder,
        #[cfg(feature = "trace")] name: &Cow<'static, str>,
    ) -> CommandBuffer {
        #[cfg(feature = "trace")]
        let _span = info_span!("finish_command_buffer", system = name.as_ref()).entered();
        encoder.finish()
    }

    impl EarlyFinish {
        /// Hands `encoder` to the compute threads.
        pub(super) fn start(
            encoder: CommandEncoder,
            #[cfg(feature = "trace")] name: Cow<'static, str>,
        ) -> Arc<Self> {
            let slot = Arc::new(Self {
                state: Mutex::new(State::Waiting {
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                }),
                done: Condvar::new(),
            });
            let task_slot = slot.clone();
            // NVForever encoder threads (2026-12-11): on threads of their own unless
            // `NVF_ENCODER_THREADS=0`.
            if let Some(pool) = encoder_threads::pool() {
                pool.push(task_slot);
            } else {
                ComputeTaskPool::get()
                    .spawn(async move { task_slot.run() })
                    .detach();
            }
            slot
        }

        /// On a compute thread: finishes the encoder unless the submission took it first.
        pub(super) fn run(&self) {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(*guard, State::Waiting { .. }) {
                return;
            }
            let State::Waiting {
                encoder,
                #[cfg(feature = "trace")]
                name,
            } = core::mem::replace(&mut *guard, State::Running)
            else {
                unreachable!()
            };
            drop(guard);
            let mut unwind = UnwindGuard(self, false);
            let began = std::time::Instant::now();
            let buffer = finish(
                encoder,
                #[cfg(feature = "trace")]
                &name,
            );
            on_main_thread(&MAIN_THREAD_ENCODER_FINISH, began);
            unwind.1 = true;
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = State::Done(buffer);
            self.done.notify_all();
        }

        /// Takes a finished buffer, claims an unstarted encoder before a compute
        /// thread picks it up, or reports that a compute thread is already finishing it.
        pub(super) fn try_claim(&self) -> ClaimResult {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match core::mem::replace(&mut *guard, State::Taken) {
                State::Done(buffer) => ClaimResult::Done(buffer),
                State::Waiting {
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                } => ClaimResult::Claimed {
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                },
                State::Running => {
                    *guard = State::Running;
                    ClaimResult::Running
                }
                State::Taken => {
                    panic!("finishing a command encoder failed on a compute thread")
                }
            }
        }

        /// The command buffer: finished here if no compute thread has started on it,
        /// else waited for.
        pub(super) fn wait(&self) -> CommandBuffer {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match core::mem::replace(&mut *guard, State::Taken) {
                    State::Waiting {
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    } => {
                        drop(guard);
                        return finish(
                            encoder,
                            #[cfg(feature = "trace")]
                            &name,
                        );
                    }
                    State::Done(buffer) => return buffer,
                    State::Running => {
                        *guard = State::Running;
                        let began = std::time::Instant::now();
                        guard = self.done.wait(guard).unwrap_or_else(|e| e.into_inner());
                        on_main_thread(&MAIN_THREAD_ENCODER_WAIT, began);
                    }
                    State::Taken => {
                        panic!("finishing a command encoder failed on a compute thread")
                    }
                }
            }
        }
    }
}

wgpu_wrapper!(struct WgpuPendingCommandBuffersInner(PendingCommandBuffersInner));

/// A resource that holds command buffers and encoders that are pending submission to the render queue.
#[derive(Resource)]
pub struct PendingCommandBuffers(WgpuPendingCommandBuffersInner);

impl Default for PendingCommandBuffers {
    fn default() -> Self {
        Self(WgpuPendingCommandBuffersInner::new(
            PendingCommandBuffersInner::default(),
        ))
    }
}

impl PendingCommandBuffers {
    pub fn push(&mut self, buffers: impl IntoIterator<Item = CommandBuffer>) {
        self.0
            .commands
            .extend(buffers.into_iter().map(PendingCommandBuffer::Buffer));
    }

    fn append(&mut self, commands: &mut Vec<PendingCommandBuffer>) {
        self.0.commands.append(commands);
    }

    pub fn push_encoder(&mut self, encoder: CommandEncoder, name: impl Into<Cow<'static, str>>) {
        #[cfg(not(feature = "trace"))]
        let _ = name;

        self.0.commands.push(PendingCommandBuffer::Encoder {
            encoder,
            #[cfg(feature = "trace")]
            name: name.into(),
        });
    }

    pub fn finish(&mut self) -> impl Iterator<Item = CommandBuffer> {
        #[cfg(feature = "trace")]
        let _finish_command_buffers_span = info_span!("finish_command_buffers").entered();

        let commands = self.0.commands.drain(..);

        #[cfg(target_arch = "wasm32")]
        {
            finish_sequential(commands)
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            finish_parallel(commands)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.commands.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.commands.len()
    }
}

/// Finishes pending command buffers sequentially, preserving their order.
///
/// Used on wasm, where wgpu command encoders and buffers are `!Send` and so
/// cannot be finished across task pool threads.
#[cfg(target_arch = "wasm32")]
fn finish_sequential(
    commands: impl Iterator<Item = PendingCommandBuffer>,
) -> impl Iterator<Item = CommandBuffer> {
    commands.into_iter().map(|command| match command {
        PendingCommandBuffer::Buffer(command_buffer) => command_buffer,
        PendingCommandBuffer::Encoder { encoder, .. } => encoder.finish(),
    })
}

/// Finishes pending command encoders in parallel on the [`ComputeTaskPool`],
/// then reassembles the command buffers in their original order.
#[cfg(not(target_arch = "wasm32"))]
fn finish_parallel(
    commands: impl Iterator<Item = PendingCommandBuffer>,
) -> impl Iterator<Item = CommandBuffer> {
    struct PendingEncoder {
        index: usize,
        encoder: CommandEncoder,
        #[cfg(feature = "trace")]
        name: Cow<'static, str>,
    }

    let mut command_buffers = Vec::with_capacity(commands.size_hint().0);
    let mut encoders = Vec::new();
    let mut running = Vec::new();

    for (index, command) in commands.into_iter().enumerate() {
        match command {
            PendingCommandBuffer::Buffer(command_buffer) => {
                command_buffers.push((index, command_buffer));
            }
            // NVForever early finish (#1427): claim unstarted encoders up front and
            // defer waiting on in-flight slots until after the compute scope, so
            // neither the render thread nor compute workers block on a Condvar while
            // other encoders still need CPU time.
            PendingCommandBuffer::Early(slot) => match slot.try_claim() {
                early::ClaimResult::Done(command_buffer) => {
                    command_buffers.push((index, command_buffer));
                }
                early::ClaimResult::Claimed {
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                } => {
                    encoders.push(PendingEncoder {
                        index,
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    });
                }
                early::ClaimResult::Running => {
                    running.push((index, slot));
                }
            },
            PendingCommandBuffer::Encoder {
                encoder,
                #[cfg(feature = "trace")]
                name,
            } => {
                encoders.push(PendingEncoder {
                    index,
                    encoder,
                    #[cfg(feature = "trace")]
                    name,
                });
            }
        }
    }

    if encoders.len() == 1 {
        let item = encoders.pop().unwrap();
        #[cfg(feature = "trace")]
        let _span = info_span!("finish_command_buffer", system = item.name.as_ref()).entered();
        command_buffers.push((item.index, item.encoder.finish()));
    } else if !encoders.is_empty() {
        let mut finished_encoders = ComputeTaskPool::get().scope(|scope| {
            // Spawn latest encoders first so heavy late passes (e.g. transparent /
            // opaque main pass) start immediately instead of trailing at the end.
            for item in encoders.into_iter().rev() {
                scope.spawn(async move {
                    #[cfg(feature = "trace")]
                    let _span =
                        info_span!("finish_command_buffer", system = item.name.as_ref()).entered();
                    (item.index, item.encoder.finish())
                });
            }
        });
        command_buffers.append(&mut finished_encoders);
    }

    for (index, slot) in running {
        command_buffers.push((index, slot.wait()));
    }

    command_buffers.sort_unstable_by_key(|(index, _)| *index);
    command_buffers
        .into_iter()
        .map(|(_, command_buffer)| command_buffer)
}

#[derive(Default)]
struct RenderContextStateInner {
    command_encoder: Option<CommandEncoder>,
    // NVForever encoder spans: ID of the GPU time span currently open on `command_encoder`.
    encoder_span_id: Option<u64>,
    commands: Vec<PendingCommandBuffer>,
    render_device: Option<RenderDevice>,
}

impl RenderContextStateInner {
    fn flush_encoder(&mut self) {
        if let Some(encoder) = self.command_encoder.take() {
            self.commands.push(PendingCommandBuffer::Encoder {
                encoder,
                #[cfg(feature = "trace")]
                name: "RenderContextState::flush_encoder".into(),
            });
        }
    }
}

wgpu_wrapper!(struct WgpuRenderContextStateInner(RenderContextStateInner));

/// A resource that holds the current render context state, including command encoder and command buffers.
/// This is used internally by the [`RenderContext`] system parameter. Implements [`SystemBuffer`] to
/// append command buffers and unfinished encoders in topological system order. Pending encoders are
/// finished in parallel immediately before submission.
pub struct RenderContextState(WgpuRenderContextStateInner);

impl Default for RenderContextState {
    fn default() -> Self {
        Self(WgpuRenderContextStateInner::new(
            RenderContextStateInner::default(),
        ))
    }
}

impl RenderContextState {
    fn flush_encoder(&mut self) {
        self.0.flush_encoder();
    }

    fn command_encoder(&mut self, label: &str) -> &mut CommandEncoder {
        let render_device = self
            .0
            .render_device
            .clone()
            .expect("RenderDevice must be set before accessing command_encoder");

        self.0.command_encoder.get_or_insert_with(|| {
            render_device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
        })
    }
}

impl SystemBuffer for RenderContextState {
    fn queue(&mut self, _system_meta: &SystemMeta, mut world: DeferredWorld) {
        #[cfg(feature = "trace")]
        let _span =
            info_span!("RenderContextState::apply", system = %_system_meta.name()).entered();

        let inner = &mut *self.0;

        inner.flush_encoder();

        #[cfg(feature = "trace")]
        for command in &mut inner.commands {
            if let PendingCommandBuffer::Encoder { name, .. } = command {
                *name = _system_meta.name().clone().into();
            }
        }

        // NVForever early finish (#1427): the system is done recording, so its encoders
        // can be finished now, on the compute threads.
        #[cfg(not(target_arch = "wasm32"))]
        {
            inner.commands = inner
                .commands
                .drain(..)
                .map(|command| match command {
                    PendingCommandBuffer::Encoder {
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    } => PendingCommandBuffer::Early(early::EarlyFinish::start(
                        encoder,
                        #[cfg(feature = "trace")]
                        name,
                    )),
                    other => other,
                })
                .collect();
        }

        if !inner.commands.is_empty() {
            let mut pending = world.resource_mut::<PendingCommandBuffers>();
            pending.append(&mut inner.commands);
        }

        inner.render_device = None;
        inner.encoder_span_id = None;
    }
}

/// NVForever encoder spans (measurement aid, `NVF_PLAY_TEST_PROFILE_ENCODERS=1`): a GPU
/// time span around everything each render system records, named `enc:<system>`, so the
/// work between and after the passes' own spans (copies, resolves, passes without a
/// span) is timed too. The passes' spans nest inside it.
fn encoder_spans_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PLAY_TEST_PROFILE_ENCODERS").is_ok_and(|v| v == "1"))
}

impl Drop for RenderContext<'_, '_> {
    fn drop(&mut self) {
        self.end_encoder_span();
    }
}

/// A system parameter that provides access to a command encoder and render device for issuing
/// rendering commands inside any system running beneath the root [`super::RenderGraph`] schedule in the
/// [`super::render_system`] system.
#[derive(SystemParam)]
pub struct RenderContext<'w, 's> {
    state: Deferred<'s, RenderContextState>,
    system_name: SystemName,
    render_device: Res<'w, RenderDevice>,
    diagnostics_recorder: Option<Res<'w, DiagnosticsRecorder>>,
}

impl<'w, 's> RenderContext<'w, 's> {
    fn ensure_device(&mut self) {
        if self.state.0.render_device.is_none() {
            self.state.0.render_device = Some(self.render_device.clone());
        }
    }

    /// Returns the render device associated with this render context.
    pub fn render_device(&self) -> &RenderDevice {
        &self.render_device
    }

    /// Returns the diagnostics recorder, if available.
    pub fn diagnostic_recorder(&self) -> Option<Res<'w, DiagnosticsRecorder>> {
        self.diagnostics_recorder.as_ref().map(Res::clone)
    }

    /// Returns the current command encoder, creating one if it does not already exist.
    pub fn command_encoder(&mut self) -> &mut CommandEncoder {
        self.ensure_device();
        self.begin_encoder_span();
        self.state.command_encoder(self.system_name.as_str())
    }

    // NVForever encoder spans: see `encoder_spans_on`.
    fn begin_encoder_span(&mut self) {
        if self.state.0.command_encoder.is_some() || !encoder_spans_on() {
            return;
        }
        let Some(recorder) = self.diagnostics_recorder.as_deref() else {
            return;
        };
        let name = self.system_name.as_str();
        let short = name.split('<').next().unwrap_or(name);
        let short = short.rsplit("::").next().unwrap_or(short);
        let span_name = alloc::format!("enc:{short}");
        let encoder = self.state.command_encoder(name);
        let id = crate::diagnostic::RecordDiagnostics::begin_time_span_id(
            recorder,
            encoder,
            span_name.into(),
        );
        self.state.0.encoder_span_id = Some(id);
    }

    fn end_encoder_span(&mut self) {
        let Some(span_id) = self.state.0.encoder_span_id.take() else {
            return;
        };
        if let (Some(recorder), Some(encoder)) = (
            self.diagnostics_recorder.as_deref(),
            self.state.0.command_encoder.as_mut(),
        ) {
            crate::diagnostic::RecordDiagnostics::end_time_span_id(recorder, encoder, span_id);
        }
    }

    /// Begins a tracked render pass with the given descriptor.
    pub fn begin_tracked_render_pass<'a>(
        &'a mut self,
        descriptor: RenderPassDescriptor<'_>,
    ) -> TrackedRenderPass<'a> {
        self.ensure_device();
        self.begin_encoder_span();

        let command_encoder = self.state.0.command_encoder.get_or_insert_with(|| {
            self.render_device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some(self.system_name.as_str()),
                })
        });

        let render_pass = command_encoder.begin_render_pass(&descriptor);
        TrackedRenderPass::new(&self.render_device, render_pass)
    }

    /// NVForever split encoders (2026-11-25, engine/vendor/README.md "hosted shadow views"):
    /// what the system records from here goes into a new command encoder, submitted after
    /// the one so far. A system's encoders are finished side by side on the compute threads
    /// (early finish, above), so a system that records much can split what it records and
    /// not have the submission wait for one long encoder.
    pub fn nvf_split_encoder(&mut self) {
        self.end_encoder_span();
        self.state.flush_encoder();
    }

    /// Adds a finished command buffer to be submitted later.
    pub fn add_command_buffer(&mut self, command_buffer: CommandBuffer) {
        self.end_encoder_span();
        self.state.flush_encoder();
        self.state
            .0
            .commands
            .push(PendingCommandBuffer::Buffer(command_buffer));
    }
}

/// A system parameter that can be used to explicitly flush pending command buffers to the render queue.
/// This is typically not necessary, as command buffers are automatically flushed at the end of each
/// render system. However, in some cases it may be useful to flush command buffers earlier.
#[derive(SystemParam)]
pub struct FlushCommands<'w> {
    pending: ResMut<'w, PendingCommandBuffers>,
    queue: Res<'w, super::RenderQueue>,
}

impl<'w> FlushCommands<'w> {
    /// Flushes all pending command buffers to the render queue.
    pub fn flush(&mut self) {
        let mut buffers = self.pending.finish().peekable();
        if buffers.peek().is_some() {
            self.queue.submit(buffers);
        }
    }
}

/// The entity corresponding to the current view being rendered.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Deref, DerefMut)]
pub struct CurrentView(pub Entity);

/// A query that fetches components for the entity corresponding to the current view being rendered,
/// as defined by the [`CurrentView`] resource, equivalent to `query.get(current_view.entity())`.
pub struct ViewQuery<'w, 's, D: QueryData, F: QueryFilter = ()> {
    entity: Entity,
    item: D::Item<'w, 's>,
    _filter: PhantomData<F>,
}

impl<'w, 's, D: QueryData, F: QueryFilter> ViewQuery<'w, 's, D, F> {
    #[inline]
    pub fn entity(&self) -> Entity {
        self.entity
    }

    #[inline]
    pub fn into_inner(self) -> D::Item<'w, 's> {
        self.item
    }
}

pub struct ViewQueryState<D: QueryData, F: QueryFilter> {
    resource_id: ComponentId,
    query_state: QueryState<D, F>,
}

// SAFETY: ViewQuery accesses the CurrentView resource (read) and query components.
// Access is properly registered in init_access.
unsafe impl<'a, D: QueryData + 'static, F: QueryFilter + 'static> SystemParam
    for ViewQuery<'a, '_, D, F>
{
    type State = ViewQueryState<D, F>;
    type Item<'w, 's> = ViewQuery<'w, 's, D, F>;

    fn init_state(world: &mut World) -> Self::State {
        ViewQueryState {
            resource_id: world
                .components_registrator()
                .register_component::<CurrentView>(),
            query_state: QueryState::new(world),
        }
    }

    fn init_access(
        state: &Self::State,
        system_meta: &mut SystemMeta,
        system_access: &mut SystemAccess,
        world: &mut World,
    ) {
        let component_access_set = system_access.require_shared_access::<Self>(system_meta);
        component_access_set.add_resource_read(state.resource_id);

        <Query<'_, '_, D, F> as SystemParam>::init_access(
            &state.query_state,
            system_meta,
            system_access,
            world,
        );
    }

    #[inline]
    unsafe fn get_param<'w, 's>(
        state: &'s mut Self::State,
        _system_meta: &SystemMeta,
        world: UnsafeWorldCell<'w>,
        _change_tick: Tick,
    ) -> Result<Self::Item<'w, 's>, SystemParamValidationError> {
        // SAFETY: We have registered resource read access in init_access
        let current_view = unsafe { world.get_resource::<CurrentView>() };

        let Some(current_view) = current_view else {
            return Err(SystemParamValidationError::skipped::<Self>(
                "CurrentView resource not present",
            ));
        };

        let entity = current_view.entity();

        // SAFETY: Query state access is properly registered in init_access.
        // The caller ensures the world matches the one used in init_state.
        let item = unsafe { state.query_state.get_unchecked(world, entity) }.map_err(|_| {
            SystemParamValidationError::skipped::<Self>("Current view entity does not match query")
        })?;

        Ok(ViewQuery {
            entity,
            item,
            _filter: PhantomData,
        })
    }
}

// SAFETY: ViewQuery with ReadOnlyQueryData only reads from the world.
unsafe impl<'w, 's, D: bevy_ecs::query::ReadOnlyQueryData + 'static, F: QueryFilter + 'static>
    bevy_ecs::system::ReadOnlySystemParam for ViewQuery<'w, 's, D, F>
{
}
