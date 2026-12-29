//! Thin data, scheduling and callback contracts shared between `nvf-platform` and the
//! host application (`nvforever`), keeping `nvf-platform` strictly independent of `nvforever`.

use bevy::log::BoxedLayer;
use bevy::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(not(target_os = "android"))]
pub type LostExitEndRunFn = fn(&mut dyn FnMut(), bool, &mut dyn FnMut(), &mut dyn FnMut());

pub struct Host {
    // Crash & process lifecycle
    pub exit_watch_start: fn(&Path),
    pub exit_watch_said: fn(&str) -> Option<String>,
    pub run_end_install: fn(),
    pub run_end_said: fn(&str) -> Option<String>,
    pub run_end_console_handler: fn(),
    pub stall_watch_install: fn(&Path, PathBuf),
    pub previous_log_stalled: fn(&str),
    pub events_log_install: fn(&Path, &str),
    pub events_log_layer: fn() -> Option<BoxedLayer>,
    pub events_log_flush: fn() -> Option<u64>,
    pub events_log_path: fn() -> Option<&'static Path>,
    pub profile_layer: fn() -> Option<BoxedLayer>,
    pub foreign_modules_line_written: fn() -> bool,
    pub arm_pc_install: fn(),
    pub arm_pc_said: fn() -> Option<&'static str>,
    pub mesh_blend_loss_note: fn() -> Option<&'static str>,
    #[cfg(not(target_os = "android"))]
    pub lost_exit_end_run: LostExitEndRunFn,

    // Handoff & CLI
    pub command_line: fn() -> Vec<String>,
    pub split_is_p1: fn() -> bool,

    // Host render / memory / sky extensions
    pub developer_data: fn() -> bool,
    pub bundle_present: fn() -> bool,
    pub device_lost: fn(),
    pub write_sidecars: fn(&Path, &str),
    pub warnings_layer: fn() -> Option<BoxedLayer>,
    pub finish_at_process_end: fn() -> Option<bool>,
    pub process_end_wait: std::time::Duration,
    pub finish_for_handoff: fn(&mut World),
    pub shed_one: fn(&mut World) -> Option<crate::memory_budget::Shed>,
    pub held: fn(&World) -> (String, String),
    /// The caches are pressed (`memory_budget`): what is kept only for later goes.
    pub caches_pressed: fn(&mut World),
}

static HOST: OnceLock<Host> = OnceLock::new();

/// Register host callbacks once at startup (Android restarts reuse the process and hooks).
pub fn connect(hooks: Host) {
    let _ = HOST.get_or_init(|| hooks);
}

pub fn host() -> &'static Host {
    HOST.get().expect("platform services connected at startup")
}

/// Non-panicking lookup for crash-reporting and panic-hook paths that may run before
/// `connect()` (or in standalone `nvf-platform` unit tests).
pub fn try_host() -> Option<&'static Host> {
    HOST.get()
}

pub fn restart_args(args: &[String]) -> Vec<String> {
    const VALUED: &[&str] = &[
        "--load", "--load-refused", "--cell", "--pos", "--heading", "--pitch", "--hour", "--weather",
        #[cfg(any(test, debug_assertions, feature = "dev-aids"))]
        "--preview-weather",
        "--world", "--eye-height", "--size", "--window-at", "--handoff", "--handoff-window", "--adaptive-quality-step", "--host", "--join",
    ];
    let follower = args.iter().any(|arg| arg == "--pilot-follow");
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let name = a.split('=').next().unwrap_or(a);
        // `--pilot-follow` follows a lobby's host, so it goes with `--join` (which it needs).
        if a == "--new-game" || a == "--menu" || a == "--window-maximized" || a == "--pilot-follow" {
            i += 1;
            continue;
        }
        // These options require a pilot mode, which the successor no longer has.
        if follower && matches!(name, "--pilot-fast-voice" | "--pilot-low-render" | "--pilot-no-god" | "--pilot-save-load") {
            i += 1;
            continue;
        }
        if VALUED.contains(&name) || (follower && matches!(name, "--pilot-speed" | "--pilot-known")) {
            i += if a.contains('=') { 1 } else { 2 };
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

pub fn android_startup_line(mut extra: Vec<String>) -> Vec<String> {
    if extra.is_empty() {
        extra.extend(["--play", "--menu", "--android-player-start"].map(String::from));
    }
    extra.insert(0, "nvforever".into());
    extra
}

pub const P2_ENV: &str = "NVF_SPLIT_P2";

pub trait LeaveHold: Resource {
    fn holds(&self) -> bool;
}

pub trait Streaming: Resource {
    fn settled(&self) -> bool;
}

pub fn developer_data() -> bool {
    HOST.get().is_some_and(|h| (h.developer_data)())
}

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TouchInputSystems;

#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SyncStream;

#[derive(Resource, Default)]
pub struct StreamerState {
    pub settled: bool,
    pub refs_no_model: usize,
    pub refs_error_marker: usize,
}
