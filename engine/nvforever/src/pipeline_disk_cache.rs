//! What compiling the pipelines costs, kept on disk so that a launch after the first does
//! not pay it again: the shaders as composed, and the driver's pipeline cache.
//!
//! **Where the time goes** [observed 2026-11-19, Novac 22:00 start with DLSS,
//! `NVF_PLAY_TEST_PIPELINE_LOG` timing lines, about 200 pipelines]: on the first launch of a
//! build the driver compiles each pipeline, about 0.6-0.8 s for the material ones (20 s in
//! all); on the next, NVIDIA's own disk cache answers in about 1 ms. What is left then is
//! composing the Wesl shaders (bevy_shader's `wesl::compile`, 15-90 ms a module, 2.7 s in
//! all, one at a time under the shader cache's lock) while the pool's threads wait for that
//! lock; making the module from the WGSL is about 2 ms. Composing on several threads at once
//! was tried and is slower: each composition took 3 to 9 times as long [observed: 4 and 12
//! threads; the composer's identifiers share reference counts, wesl 0.6 `BUILTIN_IDENTS`].
//!
//! On a driver cache without them (`NVF_PLAY_TEST_SPIRV_SALT`, vendor/README.md) the driver's
//! compiles queued behind the async compute pool's 4 threads; the vendored bevy_render now
//! compiles pipelines on a pool of their own.
//!
//! **What it gives** [observed 2026-11-19, the Novac 22:00 start with DLSS, then 12 s of
//! walking and turning (`NVF_PLAY_TEST_MOVE`, `NVF_PLAY_TEST_LOOK`); the screen's wait for
//! pipelines, then the pipelines asked after it and their time asked to ready, all together]:
//!
//! | NVIDIA's cache | as main | first launch | second launch |
//! |---|---|---|---|
//! | warm | 3.80 s; 45, 6.3 s | 4.05 s; 43, 6.4 s | 2.33 s; 43, 1.2 s |
//! | cold | 6.11 s; 45, 21.7 s | 5.25 s; 43, 17.7 s | 2.25 s; 43, 1.1 s |
//!
//! ("as main": `NVF_PIPELINE_CACHE=0 NVF_PIPELINE_PREWARM=0 NVF_PIPELINE_THREADS=0`.)
//!
//! **Composed shaders** (`<cache>\pipelines\composed-shaders.bin`): the vendored bevy_shader
//! keeps each composition with the sources it read (`bevy::shader::nvf_composed`) and uses
//! it again while those sources are the same, so a launch after the first composes only what
//! changed.
//!
//! **The driver's pipeline cache** (`<cache>\pipelines\<key>.bin`): Bevy creates every
//! pipeline without one [documented: bevy_render 0.20.1 `pipeline_cache.rs`, `cache:
//! None`]. wgpu can create them with one (`Features::PIPELINE_CACHE`, a `VkPipelineCache` on
//! Vulkan) and hand its contents out (`PipelineCache::get_data`), with a header that checks
//! the adapter, the driver and the length when it is read back, so a cache from another GPU
//! or another driver is not used [documented: wgpu-core 30 `pipeline_cache.rs`
//! `validate_pipeline_cache`; `fallback: true` makes an empty cache instead]. wgpu does not
//! check the body (its header's hash space is a constant; protecting the body is left to
//! the app), so the file ends with a trailer of its own, [`TRAILER_MAGIC`] and the body's
//! hash, checked before the body reaches the driver: a damaged body is not used. Past
//! [`MAX_DRIVER_BYTES`] the file is removed, and the next run starts a new cache, since a
//! `VkPipelineCache` keeps all it was loaded with and would never fit again. The composed
//! shaders' file carries the same trailer: a damaged composition would fail its pipeline for
//! the run, so a file whose body does not match is not used at all. (The pipeline list has
//! none: a damaged line is skipped, and a damaged recipe only fails its own build, inside an
//! error scope.) The key is wgpu's for the adapter (`util::pipeline_cache_key`); another
//! GPU's file not written for [`STALE_DAYS`] days is removed. On NVIDIA it
//! adds little to the driver's own disk cache, which already answers; it is for drivers and
//! settings without one (NVIDIA's shader cache can be switched off or fill up).
//!
//! **The pipeline list** (`<cache>\pipelines\pipeline-list.bin`): every render and compute
//! pipeline earlier runs asked for, as its descriptor with its shaders named by path; the
//! vendored bevy_render builds them on a pool of its own from the start of the run, and hands
//! one to the game when it asks for the same descriptor (`bevy::render::render_resource::
//! PipelineManifest`, vendored `nvf_manifest.rs`). A pipeline no run asked for in 30 runs is
//! dropped; the file is cut at 512 MB. It is read on the I/O pool, so the start does not wait
//! for it.
//!
//! **Making shader modules** (naga) no longer holds the shader cache's lock; composing them,
//! the larger cost, still does (above: on several threads at once it is slower) (vendored
//! bevy_shader `ModuleStep`, bevy_render `nvf_modules`): a Novac start's 245 modules took
//! 751 ms one at a time while the compile threads waited 3.9 s in all for the lock
//! [observed 2026-11-19, `pipeline timing:` lines]. This needs wgpu's error scopes per
//! thread (its `std` feature, vendored bevy_render's Cargo.toml).
//!
//! **On Metal** (macOS, 2026-12-03): pipelines compile on the render thread (a compile pool
//! faulted the GPU there) and there is no list pool, so the list was never built ahead ("0
//! built from it" at every screen) and each launch made every pipeline again the first time
//! the game asked for it, during play for those first asked after a screen (a conversation,
//! the weather, a new area). Metal has no pipeline cache wgpu can hand out (`the device has
//! none`), but macOS keeps its own compiled-shader cache, so a pipeline made in an earlier
//! launch of the same build takes about 0.2 ms instead of 50-600 ms. So while a start's or a
//! travel's screen is up the render thread builds the list itself (vendored bevy_render
//! `nvf_build_list_inline`, one at a time in what is left of the screen's 50 ms a frame after
//! the game's own pipelines, `nvf_set_loading_screen`), and the screen waits for it like for
//! its own pipelines (`pipeline_gate::count`, within `PIPELINE_CAP_SECS`), for at most 3 s of
//! the render thread's time a screen (`NVF_LIST_SCREEN_BUDGET`); the rest waits for later screens.
//!
//! **Which home:** the cache folder of the home this run uses (`EngineHome::cache`). An
//! unattended run without its own `NVFOREVER_HOME` reads and writes none, as it reads no
//! INI (`nvf_play::settings::SettingsFile::for_run`). `NVF_PIPELINE_CACHE=0` turns all three
//! off for comparing; `NVF_PIPELINE_CACHE=composed` and `=driver` keep only that one (and the
//! list); `NVF_PIPELINE_MANIFEST=0` turns the list alone off.
//!
//! **Log lines** (each loading screen's end, then each save): `pipeline list: N listed; by
//! the screen's end R built from it, S of the A pipelines asked taken from it ...`, and
//! `pipeline list: saved N (B bytes) ...; P pipelines asked after the screen came down, Q of
//! them taken from the list`.
//!
//! **Another build's or a crashed warm-up's cache is emptied** before anything is read
//! (#5480): three players' RX 6000-series cards crashed in AMD's driver on a pipeline list
//! pool thread every time v0.9.0's main menu loaded, and starting with the folder deleted
//! fixed it [observed: #5456, a player's report]. Which file was at fault is not known
//! [hypothesis: an entry an earlier build wrote]. `build.txt` holds the build that wrote the
//! folder (NVForever's version, and its commit when the build carries one): a missing or
//! different stamp empties the folder, so the first start after an update compiles anew. And
//! `warming` is written while the list is being built from (removed once its pool has built
//! everything, or the first loading screen came down when there is no list, or at a normal
//! exit): left there, the run before ended in that window, and the folder is emptied too, so
//! a bad cache costs a player one crash, not every start. ([`prepare_dir`].)
//!
//! **When they are saved:** once every pipeline asked for has been ready for
//! [`QUIET_SECS`], at most every [`MIN_GAP_SECS`], when more were asked for since the last
//! save (`pipeline_gate::PipelineGate`; a run that does not reach the world saves nothing),
//! so a loading screen's and a new place's compiles are kept soon after they finish and a
//! quiet game writes nothing. Each file is written on the I/O pool (the driver cache's
//! contents are taken there too, not on the main thread) to a temporary file of this
//! process's own (its PID and a count in the name, so two instances on one home never write
//! the same one) that is renamed over the old one, so a crash mid-write leaves the previous
//! one; the temporary file such a crash leaves is removed by a later run once it is
//! [`STALE_TEMP_SECS`] old. A driver cache whose contents did not change is not written
//! again, and one past the cap is not even copied out again that run.

use crate::pipeline_gate::PipelineGate;
use bevy::prelude::*;
use bevy::render::render_resource::{PipelineCache, PipelineManifest};
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::RenderApp;
use bevy::shader::nvf_composed::ComposedStore;
use bevy::tasks::IoTaskPool;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Instant;

/// How long every pipeline must have been ready before a save.
pub const QUIET_SECS: f64 = 2.0;
/// The least time between two saves.
pub const MIN_GAP_SECS: f64 = 10.0;
/// Minimum interval between mid-session rewrites of the ~96 MiB composed-shaders file
/// unless at least [`COMPOSED_NEW_BATCH`] new shaders were composed [design: prevents
/// rewriting the whole cache every 10 s on mere cache-hit touches].
const COMPOSED_MIN_GAP_SECS: f64 = 60.0;
/// New shader compositions that justify flushing `composed-shaders.bin` sooner than
/// [`COMPOSED_MIN_GAP_SECS`] [design].
const COMPOSED_NEW_BATCH: u32 = 16;
/// A driver cache bigger than this is neither written nor read: it keeps every pipeline it
/// was ever given (Mesa ANV on Intel Arc B580 already reaches ~97 MiB for a single Mojave
/// manifest), so raised from 128 MiB to 512 MiB to prevent deleting and cold-recompiling the
/// entire driver cache mid-playthrough.
const MAX_DRIVER_BYTES: usize = 512 << 20;
/// The driver cache file's trailer: this, then the body's hash (`source_hash`, 8 bytes
/// little-endian).
const TRAILER_MAGIC: &[u8; 8] = b"NVFPCH01";
const TRAILER_LEN: usize = TRAILER_MAGIC.len() + 8;
/// The composed shaders' file in the cache folder.
const COMPOSED_FILE: &str = "composed-shaders.bin";
/// The pipeline list's file in the cache folder.
const LIST_FILE: &str = "pipeline-list.bin";
/// The build that wrote the cache folder ([`prepare_dir`]).
const STAMP_FILE: &str = "build.txt";
/// There while the list is being built from ([`prepare_dir`]).
const WARMING_FILE: &str = "warming";

/// This build, as the cache folder's stamp says it: NVForever's version, and its commit when
/// the build carries one (`NVF_GIT_COMMIT`, as the player reports).
fn this_build() -> String {
    match option_env!("NVF_GIT_COMMIT") {
        Some(commit) if !commit.is_empty() => format!("{} {commit}", env!("CARGO_PKG_VERSION")),
        _ => env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// What [`prepare_dir`] found in the cache folder.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// Written by this build (or nothing in it yet): kept.
    Kept,
    /// Written by another build (its stamp), or by one before the stamp (`None`): emptied.
    OtherBuild(Option<String>),
    /// The run before ended while the list was being built from: emptied.
    Warming,
}

/// Before anything in `dir` is read: empty it when another build wrote it or the run before
/// ended during its warm-up (module notes), then stamp it with `build` and mark the warm-up
/// begun. Errors are left: a file that cannot go (another instance holding it) is read as
/// before, and checked again next start.
fn prepare_dir(dir: &Path, build: &str) -> (Found, usize) {
    let stamp = std::fs::read_to_string(dir.join(STAMP_FILE)).ok().map(|s| s.trim().to_string());
    let others = || std::fs::read_dir(dir).map(|r| r.flatten().any(|e| e.file_name() != STAMP_FILE && e.path().is_file())).unwrap_or(false);
    let found = if dir.join(WARMING_FILE).is_file() {
        Found::Warming
    } else if stamp.as_deref() == Some(build) {
        Found::Kept
    } else if stamp.is_some() || others() {
        Found::OtherBuild(stamp)
    } else {
        Found::Kept
    };
    let mut removed = 0;
    if found != Found::Kept {
        if let Ok(read) = std::fs::read_dir(dir) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.is_file() && std::fs::remove_file(&path).is_ok() && entry.file_name() != WARMING_FILE && entry.file_name() != STAMP_FILE {
                    removed += 1;
                }
            }
        }
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(STAMP_FILE), build);
    let _ = std::fs::write(dir.join(WARMING_FILE), std::process::id().to_string());
    (found, removed)
}

/// What this run keeps, and what was saved of it.
#[derive(Resource)]
struct DiskCache {
    driver: Option<(wgpu::PipelineCache, PathBuf)>,
    composed: Option<(Arc<ComposedStore>, PathBuf)>,
    list: Option<(Arc<PipelineManifest>, PathBuf)>,
    /// The list's counts when the last loading screen came down (`None`: none yet, or one up).
    at_screen_end: Option<bevy::render::render_resource::ManifestStats>,
    screen_up: bool,
    saved_asked: u32,
    last_save: Option<Instant>,
    last_composed_save: Option<Instant>,
    quiet_since: Option<Instant>,
    writing: Arc<AtomicBool>,
    /// The hash of the driver cache's contents last written.
    driver_saved: Arc<AtomicU64>,
    /// The warm-up's mark ([`prepare_dir`]) until [`end_warming`] removes it.
    warming: Option<PathBuf>,
    /// A loading screen has come down this run.
    screen_done: bool,
}

/// What this run keeps (`NVF_PIPELINE_CACHE`, `NVF_PIPELINE_MANIFEST`, module notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kept {
    composed: bool,
    driver: bool,
    list: bool,
}

impl Kept {
    fn parse(cache: Option<&str>, manifest: Option<&str>) -> Kept {
        let list = cache != Some("0") && manifest != Some("0");
        match cache {
            Some("0") => Kept { composed: false, driver: false, list },
            Some("composed") => Kept { composed: true, driver: false, list },
            Some("driver") => Kept { composed: false, driver: true, list },
            _ => Kept { composed: true, driver: true, list },
        }
    }

    fn none(self) -> bool {
        !(self.composed || self.driver || self.list)
    }
}

pub struct PipelineDiskCachePlugin;

impl Plugin for PipelineDiskCachePlugin {
    fn build(&self, _app: &mut App) {}

    /// After `RenderPlugin::finish`, which puts the device and Bevy's pipeline cache into the
    /// render world, and before its first frame queues a pipeline.
    fn finish(&self, app: &mut App) {
        let kept = Kept::parse(
            std::env::var("NVF_PIPELINE_CACHE").ok().as_deref(),
            std::env::var("NVF_PIPELINE_MANIFEST").ok().as_deref(),
        );
        if !kept.list {
            info!("pipeline list: off (NVF_PIPELINE_CACHE=0 or NVF_PIPELINE_MANIFEST=0)");
        }
        if kept.none() {
            info!("pipeline cache: off (NVF_PIPELINE_CACHE=0)");
            return;
        }
        let Some(dir) = cache_dir() else { return };
        let build = this_build();
        match prepare_dir(&dir, &build) {
            (Found::Kept, _) => {}
            (Found::OtherBuild(old), n) => {
                info!("pipeline cache: cleared ({n} files), written by {}; this is {build}", old.as_deref().unwrap_or("an earlier build"))
            }
            (Found::Warming, n) => warn!(
                "pipeline cache: cleared ({n} files): the run before ended while pipelines were being built from it (a crash in the graphics driver?, #5480)"
            ),
        }
        let stale_dir = dir.clone();
        IoTaskPool::get()
            .spawn(async move {
                for stale in stale_temp_files(&stale_dir, std::process::id(), std::time::SystemTime::now()) {
                    match std::fs::remove_file(&stale) {
                        Ok(()) => info!("pipeline cache: removed {}, left by a save that did not finish", stale.display()),
                        Err(e) => warn!("pipeline cache: {} not removed: {e}", stale.display()),
                    }
                }
            })
            .detach();
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        let world = render.world_mut();
        // The composed shaders and the driver cache are read here, not on the I/O pool as the
        // list is: both must be in place before the first pipeline is queued (the shader cache
        // composes through the store, and each pipeline is created with the driver cache).
        let composed = kept.composed.then(|| {
            let file = dir.join(COMPOSED_FILE);
            let began = Instant::now();
            let bytes = std::fs::read(&file).unwrap_or_default();
            // With its trailer, as the driver cache: a damaged composition would fail its
            // pipeline for the run, so a file whose body does not match is not used at all.
            let body = match trailed_body(&bytes) {
                Ok(body) => body,
                Err(why) if !bytes.is_empty() => {
                    info!("composed shaders: {} bytes at {}, {why}: starting anew", bytes.len(), file.display());
                    &[][..]
                }
                Err(_) => &[][..],
            };
            let store = Arc::new(ComposedStore::from_bytes(body));
            info!(
                "composed shaders: {} kept at {} (read in {:.0} ms)",
                store.len(),
                file.display(),
                began.elapsed().as_secs_f64() * 1000.0
            );
            (store, file)
        });
        let driver = kept.driver.then(|| driver_cache(world, &dir)).flatten();
        let list = kept.list.then(|| {
            let file = dir.join(LIST_FILE);
            let list = Arc::new(PipelineManifest::new());
            let (reading, path) = (list.clone(), file.clone());
            IoTaskPool::get()
                .spawn(async move {
                    let began = Instant::now();
                    match std::fs::read(&path) {
                        Ok(bytes) => {
                            let n = reading.load(&bytes);
                            info!(
                                "pipeline list: {n} pipelines from earlier runs ({} bytes) read in {:.0} ms from {}",
                                bytes.len(),
                                began.elapsed().as_secs_f64() * 1000.0,
                                path.display()
                            );
                        }
                        Err(_) => {
                            reading.load(&[]);
                            info!("pipeline list: none yet at {}", path.display());
                        }
                    }
                })
                .detach();
            (list, file)
        });
        if let Some(mut pipelines) = world.get_resource_mut::<PipelineCache>() {
            pipelines.set_composed_store(composed.as_ref().map(|(s, _)| s.clone()));
            pipelines.set_wgpu_pipeline_cache(driver.as_ref().map(|(c, _)| c.clone()));
            pipelines.set_pipeline_manifest(list.as_ref().map(|(l, _)| l.clone()));
        }
        app.insert_resource(DiskCache {
            driver,
            composed,
            list,
            at_screen_end: None,
            screen_up: false,
            saved_asked: 0,
            last_save: None,
            last_composed_save: None,
            quiet_since: None,
            writing: Arc::default(),
            driver_saved: Arc::default(),
            warming: Some(dir.join(WARMING_FILE)),
            screen_done: false,
        })
        .add_systems(Last, (note_screen_end, save_when_quiet, end_warming).chain());
    }
}

/// The warm-up is over: the list's pool has built everything it read (or, without a list,
/// the first loading screen came down), or the run ends normally. Its mark goes.
fn end_warming(mut exit: MessageReader<AppExit>, mut disk: ResMut<DiskCache>) {
    let exiting = exit.read().next().is_some();
    if disk.warming.is_none() {
        return;
    }
    let built = match &disk.list {
        Some((list, _)) => list.loaded() && list.queued() == 0,
        None => disk.screen_done,
    };
    if built || exiting {
        if let Some(mark) = disk.warming.take() {
            let _ = std::fs::remove_file(mark);
        }
    }
}

/// When a start's or a travel's loading screen comes down: how much of the list was ready.
fn note_screen_end(loading: Option<Res<nvf_play::loading::Loading>>, mut disk: ResMut<DiskCache>) {
    let up = loading.is_some_and(|l| l.starting() || l.travelling());
    let was_up = std::mem::replace(&mut disk.screen_up, up);
    disk.screen_done |= was_up && !up;
    let Some((list, _)) = &disk.list else { return };
    if up || !was_up {
        return;
    }
    let s = list.stats();
    info!(
        "pipeline list: {} listed; by the screen's end {} built from it, {} of the {} pipelines asked taken from it ({} built by their own task, {} not in it), {} failed, {} left to build{}",
        s.listed,
        s.replayed,
        s.served,
        s.asked,
        s.claimed,
        s.fresh,
        s.failed,
        list.queued(),
        if cfg!(target_os = "macos") { format!("; {:.0} ms building it on the render thread so far", list.inline_ms()) } else { String::new() }
    );
    disk.at_screen_end = Some(s);
}

/// The driver's pipeline cache, from what an earlier run saved (module notes).
fn driver_cache(world: &World, dir: &Path) -> Option<(wgpu::PipelineCache, PathBuf)> {
    let (device, info) = (world.get_resource::<RenderDevice>()?, world.get_resource::<RenderAdapterInfo>()?);
    if !device.features().contains(bevy::render::settings::WgpuFeatures::PIPELINE_CACHE) {
        info!("pipeline cache: the device has none");
        return None;
    }
    let Some(key) = wgpu::util::pipeline_cache_key(info) else {
        info!("pipeline cache: none for this backend");
        return None;
    };
    let file = dir.join(format!("{key}.bin"));
    let began = Instant::now();
    let data = std::fs::read(&file).ok().and_then(|d| match driver_body(&d) {
        Ok(body) => Some(body.to_vec()),
        Err(why) => {
            info!("pipeline cache: {} bytes at {}, {why}: starting a new one", d.len(), file.display());
            None
        }
    });
    // SAFETY: the body is what `get_data` gave on an earlier run, byte for byte: its hash
    // in the file's trailer matched (`driver_body`). wgpu then checks its header (adapter,
    // driver, cache UUID, length) and falls back to an empty cache when any does not match
    // [documented: wgpu-core 30 `validate_pipeline_cache`].
    let cache = unsafe {
        device.wgpu_device().create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label: Some("nvforever pipeline cache"),
            data: data.as_deref(),
            fallback: true,
        })
    };
    match &data {
        Some(d) => info!("pipeline cache: read {} bytes from {} in {:.0} ms", d.len(), file.display(), began.elapsed().as_secs_f64() * 1000.0),
        None => info!("pipeline cache: none yet at {}", file.display()),
    }
    let (dir, keep) = (dir.to_path_buf(), file.clone());
    IoTaskPool::get()
        .spawn(async move {
            for stale in stale_driver_files(&dir, &keep, std::time::SystemTime::now()) {
                match std::fs::remove_file(&stale) {
                    Ok(()) => info!("pipeline cache: removed {}, another GPU's, unused for {STALE_DAYS} days", stale.display()),
                    Err(e) => warn!("pipeline cache: {} not removed: {e}", stale.display()),
                }
            }
        })
        .detach();
    Some((cache, file))
}

/// A temporary file of another process not written for this long is left by a save that
/// did not finish (a crash or a kill mid-write, `write_replacing`) and is removed.
const STALE_TEMP_SECS: u64 = 10 * 60;

/// The temporary files of [`write_replacing`] in `dir` (`<name>.bin.<pid>-<n>.tmp`) that
/// are not this process's (`pid`) and were not written for [`STALE_TEMP_SECS`].
fn stale_temp_files(dir: &Path, pid: u32, now: std::time::SystemTime) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let ours = format!(".{pid}-");
    read.flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".tmp") && n.contains(".bin.") && !n.contains(&ours))
        })
        .filter(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age.as_secs() >= STALE_TEMP_SECS)
        })
        .collect()
}

/// Another GPU's driver cache not written for this many days is removed (a machine that
/// switches between two GPUs keeps both).
const STALE_DAYS: u64 = 30;

/// The driver cache files in `dir` other than `keep` (wgpu's key: `wgpu_pipeline_cache_*`)
/// not written for [`STALE_DAYS`].
fn stale_driver_files(dir: &Path, keep: &Path, now: std::time::SystemTime) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.flatten()
        .map(|e| e.path())
        .filter(|p| p.as_path() != keep)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("wgpu_pipeline_cache_") && n.ends_with(".bin"))
        })
        .filter(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age.as_secs() >= STALE_DAYS * 86_400)
        })
        .collect()
}

/// The body of a driver cache file whose trailer matches it (module notes), or why not.
fn driver_body(file: &[u8]) -> Result<&[u8], &'static str> {
    let body = trailed_body(file)?;
    if body.len() > MAX_DRIVER_BYTES {
        return Err("more than the cap");
    }
    Ok(body)
}

/// The body of a file written with its trailer ([`driver_file`]: the driver cache and the
/// composed shaders), when the trailer matches it, or why not.
fn trailed_body(file: &[u8]) -> Result<&[u8], &'static str> {
    let Some(at) = file.len().checked_sub(TRAILER_LEN) else { return Err("too short for its trailer") };
    let (body, trailer) = file.split_at(at);
    if &trailer[..TRAILER_MAGIC.len()] != TRAILER_MAGIC {
        return Err("no trailer (written by an older build, or damaged)");
    }
    let hash = u64::from_le_bytes(trailer[TRAILER_MAGIC.len()..].try_into().unwrap());
    if bevy::shader::nvf_composed::source_hash(body) != hash {
        return Err("its body does not match its hash (damaged, or hashed by another build)");
    }
    Ok(body)
}

/// A driver cache file (or the composed shaders'): the body, then its trailer.
fn driver_file(body: &[u8], hash: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + TRAILER_LEN);
    out.extend_from_slice(body);
    out.extend_from_slice(TRAILER_MAGIC);
    out.extend_from_slice(&hash.to_le_bytes());
    out
}

/// `<cache>\pipelines` of this run's home, or `None` when this run keeps nothing (module notes).
fn cache_dir() -> Option<PathBuf> {
    // Unattended: a test aid drives this run (as nvf_play's test_aid::Unattended).
    let unattended = std::env::vars_os().any(|(k, _)| k.to_str().is_some_and(nvf_play::drives_run));
    if !keeps_cache(unattended, std::env::var_os(fnv_install::HOME_ENV).is_some_and(|h| !h.is_empty())) {
        info!("pipeline cache: off, an unattended run without its own home");
        return None;
    }
    Some(fnv_install::EngineHome::user()?.cache().join("pipelines"))
}

/// An unattended run keeps a cache only in a home of its own, as its INI (module notes).
fn keeps_cache(unattended: bool, own_home: bool) -> bool {
    !unattended || own_home
}

/// Whether to save now: more pipelines asked for than at the last save, none busy for
/// [`QUIET_SECS`], and [`MIN_GAP_SECS`] since the last save.
fn due(asked: u32, saved_asked: u32, quiet_for: Option<f64>, since_save: Option<f64>) -> bool {
    asked > saved_asked && quiet_for.is_some_and(|q| q >= QUIET_SECS) && since_save.is_none_or(|s| s >= MIN_GAP_SECS)
}

/// Whether `composed-shaders.bin` is due to be rewritten during a quiet save window:
/// the first save runs as soon as `changed` is set; later hit-only touches wait for
/// [`COMPOSED_MIN_GAP_SECS`] unless at least [`COMPOSED_NEW_BATCH`] new compositions
/// arrived [design].
fn composed_save_due(changed: bool, pending_new: u32, since_composed: Option<f64>) -> bool {
    changed && (since_composed.is_none_or(|s| s >= COMPOSED_MIN_GAP_SECS) || pending_new >= COMPOSED_NEW_BATCH)
}

fn save_when_quiet(gate: Option<Res<PipelineGate>>, mut disk: ResMut<DiskCache>) {
    let Some(gate) = gate else { return };
    let now = Instant::now();
    if gate.busy() > 0 {
        disk.quiet_since = None;
        return;
    }
    let quiet_since = *disk.quiet_since.get_or_insert(now);
    let since_save = disk.last_save.map(|t| now.duration_since(t).as_secs_f64());
    let asked = gate.asked();
    if disk.writing.load(Relaxed) || !due(asked, disk.saved_asked, Some(now.duration_since(quiet_since).as_secs_f64()), since_save) {
        return;
    }
    disk.saved_asked = asked;
    disk.last_save = Some(now);
    // The driver cache's contents (up to MAX_DRIVER_BYTES) are copied out on a dedicated
    // background save thread, not on the main thread or IoTaskPool.
    // Once over the cap (`save_driver`) nothing more is written this run: the contents are
    // not copied out only to be thrown away.
    let driver = disk.driver.clone().filter(|_| disk.driver_saved.load(Relaxed) != OVER_CAP);
    let since_composed = disk.last_composed_save.map(|t| now.duration_since(t).as_secs_f64());
    let composed = disk.composed.clone().filter(|(store, _)| {
        composed_save_due(store.changed(), store.pending_new(), since_composed)
    });
    let list = disk.list.clone().filter(|(list, _)| list.changed());
    let at_screen_end = disk.at_screen_end;
    if driver.is_none() && composed.is_none() && list.is_none() {
        return;
    }
    if composed.is_some() {
        disk.last_composed_save = Some(now);
    }
    let (writing, driver_saved) = (disk.writing.clone(), disk.driver_saved.clone());
    writing.store(true, Relaxed);
    // Run disk serialization & ~96 MiB writes on a dedicated background thread rather than
    // `IoTaskPool` so asset/texture/sound streaming never queues behind cache flushes [design].
    let spawned = std::thread::Builder::new().name("nvf-pipeline-cache-save".into()).spawn(move || {
        // Cleared however the task ends, a panic included: else no save would run again.
        let _writing = ClearOnDrop(writing);
        // `get_data` is a driver call: not while the device is being switched (the gate
        // bevy_render's compile tasks hold for the same reason).
        let data = driver.and_then(|(cache, file)| {
            let _gate = bevy::render::render_resource::RENDER_DEVICE_API_GATE
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.get_data().map(|d| (d, file))
        });
        if let Some((data, file)) = data {
            save_driver(&data, &file, &driver_saved, asked);
        }
        if let Some((store, file)) = composed {
            let began = Instant::now();
            let body = store.to_bytes();
            let bytes = driver_file(&body, bevy::shader::nvf_composed::source_hash(&body));
            match write_replacing(&file, &bytes) {
                Ok(()) => info!(
                    "composed shaders: saved {} ({} bytes; {} used again and {} composed this run) in {:.0} ms to {}",
                    store.len(),
                    bytes.len(),
                    store.hits.load(Relaxed),
                    store.misses.load(Relaxed),
                    began.elapsed().as_secs_f64() * 1000.0,
                    file.display()
                ),
                Err(e) => warn!("composed shaders: not saved to {}: {e}", file.display()),
            }
        }
        if let Some((list, file)) = list {
            save_list(&list, &file, at_screen_end);
        }
    });
    if let Err(e) = spawned {
        disk.writing.store(false, Relaxed);
        warn!("pipeline cache: could not start save thread: {e}");
    }
}

/// Clears a flag when dropped.
struct ClearOnDrop(Arc<AtomicBool>);

impl Drop for ClearOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Relaxed);
    }
}

/// `DiskCache::driver_saved` once the driver cache passed [`MAX_DRIVER_BYTES`] this run.
const OVER_CAP: u64 = u64::MAX;

/// Write the driver cache's contents unless they are what was written last. Past
/// [`MAX_DRIVER_BYTES`] the file is removed instead, so the next run starts a new cache
/// (this one holds everything it was loaded with, so it would never fit again).
fn save_driver(data: &[u8], file: &Path, saved: &AtomicU64, asked: u32) {
    save_driver_capped(data, file, saved, asked, MAX_DRIVER_BYTES);
}

fn save_driver_capped(data: &[u8], file: &Path, saved: &AtomicU64, asked: u32, max_bytes: usize) {
    if data.len() > max_bytes {
        if saved.swap(OVER_CAP, Relaxed) != OVER_CAP {
            match std::fs::remove_file(file) {
                Ok(()) => info!("pipeline cache: {} bytes, more than {max_bytes}: {} removed, the next run starts a new one", data.len(), file.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => warn!("pipeline cache: {} bytes, more than {max_bytes}; {} not removed: {e}", data.len(), file.display()),
            }
        }
        return;
    }
    let hash = bevy::shader::nvf_composed::source_hash(data);
    if saved.load(Relaxed) == hash {
        return;
    }
    let began = Instant::now();
    match write_replacing(file, &driver_file(data, hash)) {
        Ok(()) => {
            saved.store(hash, Relaxed);
            info!("pipeline cache: saved {} bytes ({asked} pipelines asked) in {:.0} ms to {}", data.len(), began.elapsed().as_secs_f64() * 1000.0, file.display());
        }
        Err(e) => warn!("pipeline cache: not saved to {}: {e}", file.display()),
    }
}

/// Write the pipeline list, with what was asked since the last loading screen came down.
fn save_list(
    list: &PipelineManifest,
    file: &Path,
    at_screen_end: Option<bevy::render::render_resource::ManifestStats>,
) {
    let began = Instant::now();
    let bytes = list.to_bytes();
    let pipelines = bytes.iter().filter(|b| **b == b'\n').count().saturating_sub(3);
    let now = list.stats();
    let after = at_screen_end.map_or(String::new(), |s| {
        format!(
            "; {} pipelines asked after the screen came down, {} of them taken from the list",
            now.asked.saturating_sub(s.asked),
            now.served.saturating_sub(s.served)
        )
    });
    match write_replacing(file, &bytes) {
        Ok(()) => info!(
            "pipeline list: saved {pipelines} ({} bytes) in {:.0} ms to {}{after}",
            bytes.len(),
            began.elapsed().as_secs_f64() * 1000.0,
            file.display()
        ),
        Err(e) => warn!("pipeline list: not saved to {}: {e}", file.display()),
    }
}

/// Write `data` to a temporary file beside `file`, then rename it over `file`. The temporary
/// name carries this process's id and a count, so two instances (or two saves) on one home
/// never write the same temporary file.
fn write_replacing(file: &Path, data: &[u8]) -> std::io::Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension(format!("bin.{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Relaxed)));
    let written = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unattended_run_keeps_one_only_in_its_own_home() {
        assert!(keeps_cache(false, false), "the player's own runs keep one");
        assert!(keeps_cache(false, true));
        assert!(keeps_cache(true, true), "a test run with its own NVFOREVER_HOME");
        assert!(!keeps_cache(true, false), "a smoke run in no home of its own: none, as its INI");
    }

    #[test]
    fn the_switches_keep_all_some_or_none() {
        let k = |composed, driver, list| Kept { composed, driver, list };
        assert_eq!(Kept::parse(None, None), k(true, true, true));
        assert_eq!(Kept::parse(Some("0"), None), k(false, false, false));
        assert!(Kept::parse(Some("0"), None).none(), "NVF_PIPELINE_CACHE=0: all off");
        assert_eq!(Kept::parse(Some("composed"), None), k(true, false, true));
        assert_eq!(Kept::parse(Some("driver"), None), k(false, true, true));
        assert_eq!(Kept::parse(None, Some("0")), k(true, true, false), "the list alone off");
        assert_eq!(Kept::parse(Some("driver"), Some("0")), k(false, true, false));
    }

    #[test]
    fn a_saved_list_is_read_back_by_the_next_run() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-list-test-{}", std::process::id()));
        let file = dir.join(LIST_FILE);
        let list = PipelineManifest::new();
        list.load(&[]);
        save_list(&list, &file, None);
        let next = PipelineManifest::new();
        assert_eq!(next.load(&std::fs::read(&file).unwrap()), 0, "nothing asked: an empty list");
        assert!(next.loaded());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saves_after_new_pipelines_once_quiet_and_not_too_often() {
        assert!(due(10, 0, Some(QUIET_SECS), None), "the first save, once quiet");
        assert!(!due(10, 0, Some(QUIET_SECS - 0.1), None), "not while pipelines just finished");
        assert!(!due(10, 0, None, None), "not while any is busy");
        assert!(!due(10, 10, Some(60.0), Some(60.0)), "nothing new asked for");
        assert!(!due(11, 10, Some(60.0), Some(MIN_GAP_SECS - 1.0)), "too soon after the last");
        assert!(due(11, 10, Some(QUIET_SECS), Some(MIN_GAP_SECS)));
    }

    #[test]
    fn another_builds_or_a_crashed_warm_ups_cache_is_emptied_before_it_is_read() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-cache-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let names = |d: &Path| {
            let mut n: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            n.sort();
            n
        };
        // A new install: nothing to clear; stamped, warm-up marked.
        assert_eq!(prepare_dir(&dir, "0.9.1"), (Found::Kept, 0));
        assert_eq!(names(&dir), ["build.txt", "warming"]);
        // The run's caches, then its warm-up ends (end_warming).
        std::fs::write(dir.join(LIST_FILE), b"list").unwrap();
        std::fs::write(dir.join("key.bin"), b"driver").unwrap();
        std::fs::remove_file(dir.join(WARMING_FILE)).unwrap();
        // The same build: kept.
        assert_eq!(prepare_dir(&dir, "0.9.1"), (Found::Kept, 0));
        assert!(dir.join(LIST_FILE).is_file() && dir.join("key.bin").is_file());
        // That run crashed during its warm-up: emptied, whatever the build.
        assert_eq!(prepare_dir(&dir, "0.9.1"), (Found::Warming, 2));
        assert_eq!(names(&dir), ["build.txt", "warming"]);
        // Another build's cache: emptied, and stamped with this one.
        std::fs::write(dir.join(LIST_FILE), b"list").unwrap();
        std::fs::remove_file(dir.join(WARMING_FILE)).unwrap();
        assert_eq!(prepare_dir(&dir, "0.9.2 abc123"), (Found::OtherBuild(Some("0.9.1".into())), 1));
        assert_eq!(std::fs::read_to_string(dir.join(STAMP_FILE)).unwrap(), "0.9.2 abc123");
        // A cache from before the stamp (v0.9.0 and earlier): emptied.
        std::fs::remove_file(dir.join(WARMING_FILE)).unwrap();
        std::fs::remove_file(dir.join(STAMP_FILE)).unwrap();
        std::fs::write(dir.join(COMPOSED_FILE), b"composed").unwrap();
        assert_eq!(prepare_dir(&dir, "0.9.2 abc123"), (Found::OtherBuild(None), 1));
        assert!(!dir.join(COMPOSED_FILE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_save_replaces_the_file_whole() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-cache-test-{}", std::process::id()));
        let file = dir.join("pipelines").join("key.bin");
        write_replacing(&file, b"first").unwrap();
        write_replacing(&file, b"second").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        let left: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["key.bin"], "no temporary file left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_driver_cache_is_read_back_only_when_its_body_matches_its_hash() {
        let body = b"vk pipeline cache body".as_slice();
        let file = driver_file(body, bevy::shader::nvf_composed::source_hash(body));
        assert_eq!(driver_body(&file), Ok(body));
        let mut damaged = file.clone();
        damaged[3] ^= 1;
        assert!(driver_body(&damaged).is_err(), "a body damaged at the same length is not used");
        assert!(driver_body(body).is_err(), "a file without the trailer (an older build's) is not used");
        assert!(driver_body(b"short").is_err());
    }

    #[test]
    fn a_driver_cache_past_the_cap_is_removed_so_the_next_run_starts_a_new_one() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-cache-cap-{}", std::process::id()));
        let file = dir.join("key.bin");
        let saved = AtomicU64::new(0);
        save_driver(b"data", &file, &saved, 1);
        assert!(file.exists());
        save_driver_capped(&vec![0; 1024 + 1], &file, &saved, 2, 1024);
        assert!(!file.exists(), "over the cap: removed, not left to be read and grow again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unchanged_driver_cache_is_not_written_again() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-cache-same-{}", std::process::id()));
        let file = dir.join("key.bin");
        let saved = AtomicU64::new(0);
        save_driver(b"data", &file, &saved, 1);
        std::fs::remove_file(&file).unwrap();
        save_driver(b"data", &file, &saved, 2);
        assert!(!file.exists(), "the same contents are not written again");
        save_driver(b"more", &file, &saved, 3);
        assert_eq!(driver_body(&std::fs::read(&file).unwrap()), Ok(b"more".as_slice()), "written with its trailer");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_composed_file_gives_an_empty_store() {
        let store = ComposedStore::from_bytes(&[]);
        store.put("k".into(), "fn main() {}".into(), vec![("m".into(), Some(1))]);
        let body = store.to_bytes();
        let file = driver_file(&body, bevy::shader::nvf_composed::source_hash(&body));
        assert_eq!(ComposedStore::from_bytes(trailed_body(&file).unwrap()).len(), 1);
        let mut damaged = file.clone();
        let at = damaged.len() - TRAILER_LEN - 3; // inside the body, its length unchanged
        damaged[at] ^= 0x20;
        assert!(trailed_body(&damaged).is_err(), "a composition damaged at the same length is not used");
        assert!(trailed_body(&body).is_err(), "an older build's file without the trailer is not used");
    }

    #[test]
    fn only_old_temporary_files_of_other_processes_are_removed() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-cache-tmp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ours = dir.join("key.bin.1-0.tmp");
        let other = dir.join("key.bin.2-5.tmp");
        let foreign = dir.join("notes.tmp");
        for f in [&ours, &other, &foreign, &dir.join("key.bin")] {
            std::fs::write(f, b"x").unwrap();
        }
        let now = std::time::SystemTime::now();
        assert!(stale_temp_files(&dir, 1, now).is_empty(), "written just now: a save may be under way");
        let later = now + std::time::Duration::from_secs(STALE_TEMP_SECS + 60);
        assert_eq!(stale_temp_files(&dir, 1, later), [other], "not this process's own, nor files not ours");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_other_gpus_driver_caches_unused_for_long_are_removed() {
        let dir = std::env::temp_dir().join(format!("nvf-pipeline-cache-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ours = dir.join("wgpu_pipeline_cache_vulkan_1_2.bin");
        let other = dir.join("wgpu_pipeline_cache_vulkan_3_4.bin");
        for f in [&ours, &other, &dir.join(LIST_FILE), &dir.join(COMPOSED_FILE)] {
            std::fs::write(f, b"x").unwrap();
        }
        let now = std::time::SystemTime::now();
        assert!(stale_driver_files(&dir, &ours, now).is_empty(), "written just now: kept");
        let later = now + std::time::Duration::from_secs(STALE_DAYS * 86_400 + 60);
        assert_eq!(stale_driver_files(&dir, &ours, later), [other], "not ours, nor the list or the compositions");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_composed_files_wesl_is_the_one_in_cargo_lock() {
        // The composed shaders' file names the wesl it was composed with, so that another
        // wesl's compositions are not used; bevy_shader writes the version by hand.
        let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.lock")).unwrap();
        let version = lock
            .split("[[package]]")
            .find(|p| p.lines().any(|l| l == "name = \"wesl\""))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")))
            .and_then(|v| v.strip_suffix('"'))
            .expect("wesl in Cargo.lock");
        assert_eq!(bevy::shader::nvf_composed::WESL_VERSION, version);
    }

    #[test]
    fn composed_store_pending_new_distinguishes_puts_from_hit_touches_and_throttles_rewrites() {
        let store = ComposedStore::from_bytes(&[]);
        assert_eq!(store.pending_new(), 0);
        store.put("k1".into(), "fn main() {}".into(), vec![("m".into(), Some(1))]);
        assert_eq!(store.pending_new(), 1);
        assert!(store.changed());

        let bytes = store.to_bytes();
        assert_eq!(store.pending_new(), 0);
        assert!(!store.changed());

        // Reload in the next run: a cache hit bumps `used` and sets `changed`, but not `pending_new`.
        let next = ComposedStore::from_bytes(&bytes);
        let got = next.get("k1", |p| (p == "m").then_some(1));
        assert_eq!(got.map(|(w, _)| w).as_deref(), Some("fn main() {}"));
        assert!(next.changed());
        assert_eq!(next.pending_new(), 0);

        // First save in a run proceeds; subsequent hit-only saves wait for COMPOSED_MIN_GAP_SECS
        // unless COMPOSED_NEW_BATCH new compositions arrive.
        assert!(!composed_save_due(false, COMPOSED_NEW_BATCH, Some(COMPOSED_MIN_GAP_SECS)));
        assert!(composed_save_due(true, 0, None));
        assert!(!composed_save_due(true, 0, Some(10.0)));
        assert!(!composed_save_due(true, COMPOSED_NEW_BATCH - 1, Some(10.0)));
        assert!(composed_save_due(true, 0, Some(COMPOSED_MIN_GAP_SECS)));
        assert!(composed_save_due(true, COMPOSED_NEW_BATCH, Some(10.0)));
    }
}
