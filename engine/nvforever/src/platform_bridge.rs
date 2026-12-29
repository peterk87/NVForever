//! Bind the binary's rendering, logging and process services at startup.
use bevy::prelude::*;
use nvf_platform::memory_budget::{next_shed, Shed};
use nvf_platform::seams::Host;
use std::path::Path;

#[cfg(not(target_os = "android"))]
fn lost_exit_end_run(
    report: &mut dyn FnMut(),
    shows_player: bool,
    tell: &mut dyn FnMut(),
    stop: &mut dyn FnMut(),
) {
    crate::lost_exit::end_run(
        report,
        crate::lost_exit::arm,
        shows_player,
        tell,
        stop,
        || crate::lost_exit::end_process(crate::lost_exit::NO_WATCHDOG),
    );
}

/// Register host callbacks once at startup (before `crash::install`, `handoff`, and `settings`).
pub fn connect() {
    nvf_platform::seams::connect(Host {
        exit_watch_start: crate::exit_watch::start,
        exit_watch_said: |text| crate::exit_watch::said(text).map(str::to_string),
        run_end_install: crate::run_end::install,
        run_end_said: |text| crate::run_end::said(text).map(str::to_string),
        run_end_console_handler: crate::run_end::console_handler,
        stall_watch_install: crate::stall_watch::install,
        previous_log_stalled: |text| {
            if crate::stall_watch::said_stall(text) {
                crate::system_marks::stalled_before();
            }
        },
        events_log_install: crate::events_log::install,
        events_log_layer: crate::events_log::layer,
        events_log_flush: crate::events_log::flush,
        events_log_path: crate::events_log::path,
        profile_layer: crate::profile::layer,
        foreign_modules_line_written: crate::foreign_modules::line_written,
        arm_pc_install: crate::arm_pc::install,
        arm_pc_said: crate::arm_pc::said,
        mesh_blend_loss_note: crate::mesh_blend_rule::loss_note,
        #[cfg(not(target_os = "android"))]
        lost_exit_end_run,

        command_line: crate::command_line,
        split_is_p1: crate::split::is_p1,


        developer_data: crate::reports::developer_data,
        bundle_present: crate::dlss::bundle_present,
        device_lost: crate::rtgi_volume::entry::lost::device_lost,
        write_sidecars,
        warnings_layer: crate::reports::warnings_layer,
        finish_at_process_end: crate::frame_telemetry::finish_at_process_end,
        process_end_wait: crate::frame_telemetry::PROCESS_END_WAIT,
        finish_for_handoff,
        shed_one,
        held,
        caches_pressed: crate::kept_exterior::remove_hidden,
    });
}

fn write_sidecars(dir: &Path, when: &str) {
    if crate::reports::active().is_some() {
        let rec = crate::reports::anomaly::dump_recorder(&dir.join(format!("recorder-{when}-{}.jsonl", std::process::id())));
        let snap = crate::reports::snapshot::dump(&dir.join(format!("snapshot-{when}-{}.json", std::process::id())));
        match (rec.is_ok(), snap.is_ok()) {
            (true, true) => info!("reports: the flight recorder and world snapshot written beside the crash report"),
            (true, false) => info!("reports: the flight recorder written beside the crash report (no world snapshot yet)"),
            (false, true) => info!("reports: the world snapshot written beside the crash report (no flight recorder)"),
            (false, false) => {}
        }
    }
}

pub fn note_place(cam: Query<&GlobalTransform, With<crate::fly::FlyCam>>, streamer: Res<crate::world::Streamer>, world: Res<crate::world::WorldData>, mut last: Local<String>) {
    let Ok(cam) = cam.single() else { return };
    let g = crate::world::bevy_to_game(cam.translation());
    let space = match streamer.interior {
        Some(c) => format!("interior {}", world.index.cells.get(&c).and_then(|c| c.edid.clone()).unwrap_or_else(|| format!("{c:08X}"))),
        None => {
            let (x, y) = fnv_world::cell_of(g.x, g.y);
            let name = world.grid_cell((x, y)).and_then(|c| c.edid.clone()).map(|n| format!(" {n}")).unwrap_or_default();
            format!("{} cell {x},{y}{name}", world.index.worldspaces.get(&world.world).and_then(|w| w.edid.clone()).unwrap_or_default())
        }
    };
    let text = format!("{space}, position {:.0}, {:.0}, {:.0}", g.x, g.y, g.z);
    if *last != text {
        crate::crash::set_place(&text);
        *last = text;
    }
}

fn shed_one(world: &mut World) -> Option<Shed> {
    use crate::graphics::{self, ScreenAa};
    use bevy::render::view::Msaa;
    let side = crate::sky::map_side(world.get_resource::<bevy::light::DirectionalLightShadowMap>());
    let samples_drawn = world.get_resource::<graphics::Graphics>().is_some_and(|g| g.screen_aa == ScreenAa::Off) && !crate::upscaler::temporal_active(world);
    let drawn = world.get_resource::<graphics::MsaaSetting>().map(|m| m.0).filter(|_| samples_drawn);
    let lamps = world.get_resource::<crate::light_shadows::LightShadows>().map_or(0, |l| l.choice);
    let step = next_shed(side, lamps, drawn)?;
    match step {
        Shed::Shadows => graphics::set_shadow_resolution_choice(world, 0),
        Shed::LampsQuality | Shed::LampsPerformance => {
            world.insert_resource(crate::light_shadows::LightShadows { choice: lamps - 1 });
        }
        // 8x to 4x, then 4x to off: a half-count step lands on 2x, which is not among the
        // sample counts every device guarantees (the WebGPU spec guarantees {1, 4}), so
        // memory_budget's own step must not ask for it — the last multisampling step is off
        // (#7298). The engine never takes the ladder past 4x; a player who chooses the 2x row
        // still gets it, as its own graphics.rs concern.
        Shed::Msaa8 | Shed::Msaa4 => {
            let to = if step == Shed::Msaa8 { Msaa::Sample4 } else { Msaa::Off };
            let i = graphics::AA_CHOICES.iter().position(|&(_, a, m)| a == ScreenAa::Off && m == to)?;
            graphics::set_aa_choice(world, i);
        }
    }
    Some(step)
}

fn held(world: &World) -> (String, String) {
    let cells = world.get_resource::<crate::world::Streamer>().map_or("no cells".to_string(), |s| {
        format!(
            "{} cells drawn ({} dying, {} spawning, {})",
            s.loaded.len(),
            s.dying.len(),
            s.spawning.len(),
            s.interior.map_or("outdoors".to_string(), |c| format!("interior 0x{c:08X}"))
        )
    });
    let land = world.get_resource::<crate::lod::LodState>().map_or("no distant land".to_string(), crate::lod::LodState::held_text);
    (cells, land)
}

fn finish_for_handoff(world: &mut World) {
        crate::frame_telemetry::finish_for_exit(world);
        // A pipeline-cache save still running makes driver calls: waited for, with a
        // limit, as in `main` (#8480).
        crate::pipeline_disk_cache::wait_for_save();
        // Before Streamline's shutdown, as in `main`: no Vulkan call alongside it.
        crate::gpu_poll::stop();
        crate::dlss::end_now(world, "the run hands over to a new one");
}

impl nvf_platform::seams::LeaveHold for crate::coop::HoldLeave {
    fn holds(&self) -> bool { self.holds() }
}

impl nvf_platform::seams::Streaming for crate::world::Streamer {
    fn settled(&self) -> bool { self.settled }
}

use nvf_platform::quality_governor::*;

/// Each frame while [`wanted`]: count the frame, and on a change put the overrides in force
/// and log one line.
#[allow(clippy::type_complexity)]
fn govern(
    mut commands: Commands,
    time: Res<Time<Real>>,
    row: Res<AdaptiveQuality>,
    mut governor: ResMut<Governor>,
    mut in_force: ResMut<QualityOverrides>,
    (play, paused, loading, streamer, window): (Option<Res<State<nvf_play::PlayState>>>, Option<Res<nvf_play::pause::Paused>>, Option<Res<nvf_play::loading::Loading>>, Option<Res<crate::world::Streamer>>, Query<&bevy::window::Window, With<bevy::window::PrimaryWindow>>),
    (pace, refresh, fg_cap, dlssg, thermal): (Option<Res<crate::frame_pace::FramePace>>, Option<Res<crate::frame_pace::Refresh>>, Option<Res<crate::frame_gen::FrameGenCap>>, Option<Res<crate::frame_gen::DlssgRequest>>, Option<Res<crate::mobile_performance::ThermalRuntime>>),
) {
    let now_ms = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    let waited = std::time::Duration::from_nanos(crate::frame_pace::LIMITER_WAITED_NANOS.swap(0, std::sync::atomic::Ordering::Relaxed)).as_secs_f64();
    let state = FrameState {
        in_play: play.as_deref().is_none_or(|s| *s.get() == nvf_play::PlayState::Playing),
        paused: paused.is_some_and(|p| p.0),
        loading: loading.as_deref().is_some_and(nvf_play::loading::Loading::active),
        cells_changing: streamer.as_deref().is_some_and(|s| !s.spawning.is_empty() || !s.dying.is_empty()),
        generated_frames: crate::dlss::frame_generation_running(),
        // Under the target test aid, smoke games share one screen: focus is not asked.
        unfocused: TARGET_AID.is_none() && window.single().is_ok_and(|w| !w.focused),
    };
    let goal = match (*TARGET_AID, pace.as_deref()) {
        (Some(fps), _) => Target { fps, bounded: false },
        (None, Some(p)) => {
            let r = refresh.as_deref().copied().unwrap_or_default();
            // The cap the limiter keeps: the thermal policy's stands in for the page's, as in
            // frame_pace.rs `wait_for_cap` (`mobile_performance::runtime_cap`).
            let runtime = crate::frame_pace::FramePace { cap: thermal.as_deref().map_or(p.cap, |t| t.cap(p.cap)), ..*p };
            let cap = crate::frame_pace::own_cap(&runtime, &r, fg_cap.map_or(0, |c| c.0));
            target(cap, p.presents_vsync(dlssg.is_some_and(|d| d.on)), r.millihertz.map(|m| (m + 500) / 1000))
        }
        (None, None) => target(0, false, None),
    };
    let Some(change) = governor.frame(now_ms, mode_in_force(row.0), state, time.delta_secs_f64(), waited, goal) else { return };
    info!("adaptive quality: {}", change.describe());
    in_force.0 = governor.in_force();
    if change.from.shadows != change.to.shadows {
        let on = change.to.shadows;
        commands.queue(move |world: &mut World| crate::shadow_rate::govern_performance(world, on));
    }
}

pub fn register_governor(app: &mut App, group: &'static str) {
    crate::quality_governor::register(app, group);
    app.add_systems(Update, govern.run_if(wanted).before(crate::upscaler::follow_request));
}

#[cfg(target_os = "android")]
pub fn sync_stream(mut commands: Commands, streamer: Option<Res<crate::world::Streamer>>) {
    use nvf_platform::seams::StreamerState;
    if let Some(s) = streamer {
        commands.insert_resource(StreamerState {
            settled: s.settled,
            refs_no_model: s.stats.refs_no_model,
            refs_error_marker: s.stats.refs_error_marker,
        });
    } else {
        commands.remove_resource::<StreamerState>();
    }
}
