//! The machine's memory budgets and the asset caches' keep limits that follow them (#1170).
//!
//! At the start the game reads the machine's RAM (`GlobalMemoryStatusEx` on Windows,
//! `hw.memsize` and `kern.memorystatus_level` on macOS ([`read_ram`]), `/proc/meminfo`'s
//! `MemTotal` and `MemAvailable` elsewhere) and the GPU's memory budget, and
//! logs both (`memory budget: RAM … MB, GPU budget … MB (…)`, or that the GPU budget could not
//! be read). The GPU budget is `VK_EXT_memory_budget`'s, read through
//! wgpu's Vulkan device (`Device::as_hal`): wgpu-hal 30 enables that extension whenever the
//! adapter offers it (except on Mesa's RADV) [documented: wgpu-hal 30.0.1
//! `vulkan/adapter.rs`, "Optional `VK_EXT_memory_budget`"], so no wgpu patch is needed. Of
//! the device-local heaps ([`device_local`]) it sums `heapBudget`, "an estimate of how much
//! memory the process can allocate from that heap before allocations may fail or cause
//! performance degradation", and `heapUsage`, "the estimated heap usage of the process"
//! [documented: Vulkan `VkPhysicalDeviceMemoryBudgetPropertiesEXT`]. Budget and use are the
//! same memory, measured by the driver: what the process holds of it, blocks the allocator
//! keeps empty included (#898). An integrated GPU's memory is the machine's RAM: it has no
//! GPU budget on desktop. Android reports device-local heap use and budget or capacity
//! for unified GPUs, and uses the system RAM check for memory pressure [design, #5128].
//!
//! Where the driver does not give the extension (RADV: wgpu leaves it off there), Linux takes
//! the card's VRAM from amdgpu's sysfs
//! (`/sys/bus/pci/devices/<pci>/drm/card*/device/mem_info_vram_{total,used}`, bytes)
//! [documented: kernel `Documentation/gpu/amdgpu/driver-misc.rst`], the card chosen by the
//! adapter's PCI address, and this process's share of it from amdgpu's per-client fdinfo
//! (`/proc/self/fdinfo`, `drm-memory-vram`, an amdgpu alias for `drm-resident-vram`, KiB)
//! [documented: kernel `Documentation/gpu/drm-usage-stats.rst`; observed on this machine's
//! kernel 7.0.0 and Mesa 25.2.8]. The DRM files are filtered to the card's render node. A
//! `dup()`ed file descriptor reports the same `drm-client-id`, so the files are grouped by it
//! before summing [documented: `drm-usage-stats.rst`, "Userspace should make sure to not
//! double account any usage statistics"]. Both feed the press check as the extension's
//! figures do. Where fdinfo has no such line, the card's whole use is every program's and is
//! only logged: the press check then stays on RAM. The log's second line says which of the
//! two it got.
//!
//! **Keep limits** ([`nvf_assets::KeepLimits`], read by the release sweep each 2 s) scale
//! down from five minutes and 2048 unused entries per cache on a machine with less than
//! [`FULL_RAM_MB`] of RAM or [`FULL_VRAM_MB`] of GPU budget, by the smaller share ([`limits_for`]).
//! **Pressed** ([`pressed`], checked every 2 s, the GPU budget read again each time so other
//! programs' use counts): when the process uses over 85 % of the GPU budget, or the machine
//! has under 10 % of its RAM free, the sweep keeps [`PRESSED`] (unused entries go after
//! 30 s, at most 128 per cache, the longest unused first) until the GPU use is under 75 % and
//! over 20 % of the RAM is free. What the process uses is the allocator's blocks, which are
//! never given back, so past 85 % what is in them counts instead ([`pressure_share`]), and
//! unused textures may fill only the room left in them ([`idle_room`]). Each change is logged. Each check's figures stay on
//! [`MemoryBudget`] (`vram_use_mb`, `ram_share`) for the performance overlay's VRAM and
//! RAM rows (`perf_overlay`, issue #1868), which do not read them again.
//!
//! **The GPU allocator's blocks** (#2754: a 2 GB GeForce GT 1030 ran out of GPU memory at
//! the default settings). wgpu takes GPU memory from the driver in blocks and hands parts
//! of them out; by default a block is 128 to 256 MB ("favor performance"), or 8 to 64 MB
//! when asked to favour memory [documented: wgpu-hal 30.0.1 `src/lib.rs`,
//! `AllocationSizes::from_memory_hints`; wgpu-types `MemoryHints`]. What the process holds
//! of the budget is the blocks, not what is in them: in Goodsprings at 1280x800 the default
//! blocks held 1,408 MB for 822 MB in use [observed: this machine, `stress sample`'s `gpu
//! allocated` and `gpu reserved`, 2026-11-16], and the GT 1030's log read 1,430 of its
//! 1,520 MB at ten minutes. So on a card with less than [`LARGE_BLOCKS_VRAM_MB`] of budget
//! the small blocks are asked for ([`hints_for`]). The hint is given when the device is
//! made, before any budget can be read, so the budget is the one **the run before** read,
//! kept in the cache's `gpu-budget.txt` (a number of MB; the local data folder's
//! `NVForever\cache` on Windows with the default home, else `<home>\cache`); a first run, which has none,
//! takes the small blocks [design: a card that turns out large gets the large blocks from
//! its second run]. `NVF_GPU_BLOCKS=large` or `small` says which instead, and
//! `NVF_PLAY_TEST_VRAM_MB` counts as the remembered budget.
//!
//! **Told once** [design, #2754]: the first time this process holds over
//! [`TELL_SHARE`] of the GPU budget the player gets a corner message that the graphics
//! memory is almost full, and the log a line.
//!
//! **A travel trim** [design, #5439: a worldspace travel ran 6-12 GB cards out of GPU
//! memory 3-10 s after it, the place left still cached for up to five minutes while the
//! place entered loaded on top; #7877: the same on 8-16 GB cards with 200+ plugins, the
//! caches pressed and the "almost full" line only seconds before the stop]: at a travel,
//! once its cells are despawned (`world::travel`, [`at_travel`]), the last check's use is
//! planned against what the load may add ([`TravelPlan`]: the most a travel's load added
//! this run, and no less than what is held). When that peak would pass
//! [`TRAVEL_PEAK_SHARE`] of the GPU budget (the test aid's cap counting as the budget), the
//! caches are pressed at once and the release sweep drops every cache entry nothing uses
//! (`nvf_assets::release::TravelTrim`), behind the loading screen, before the place
//! entered loads. One line says the plan either way. The load is then watched
//! ([`TravelWatch`]): checks every [`TRAVEL_CHECK_SECS`] until the loading screen is down
//! and [`TRAVEL_WATCH_SECS`] have passed, a tight travel's press held all along and its
//! loading screen no bar to a step of [`next_shed`]; at the end one line says the use, the
//! load's peak and what it added, which the next travel's plan takes. With no reading of
//! this process's use (no extension and no amdgpu fdinfo, an integrated GPU), nothing
//! changes.
//!
//! **A byte bound on unused textures** [design]: with a GPU budget known
//! (read, or the test aid's), the start sets `nvf_assets::release::TextureByteBound` to
//! [`TEXTURE_IDLE_SHARE`] of it ([`texture_bound_for`]); the release sweep then lets the
//! longest unused textures go while the unused ones hold more, none unused for less than a
//! few seconds. An integrated GPU, whose budget is not read, takes half the machine's RAM
//! as the budget here ([`shared_memory_mb`], #9620): with its use unknown, only the RAM
//! check pressed the caches, and unused textures were held by age and count alone. With no
//! budget figure otherwise there is no bound and the sweep is as before. The
//! start-up line says which.
//!
//! **Giving memory back** [design, #2754: an 8 GB RTX 4060 at 2560x1440 with 4096 shadow
//! maps held 7,037 MB of a 6,844 MB budget and stalled 1-2 s at a time; #3349: a GTX 1080
//! at 3840x2160 with 8x multisampling went past its budget and lost the device]. The caches
//! cannot give back what the allocator keeps (#898), but the largest single textures can:
//! the sun's shadow maps (a 4096² layer is 64 MiB against 16 MiB at 2048², five layers by
//! day in first person) and the multisampled view targets (each sample is a full-size
//! colour and depth target). Textures larger than the allocator's blocks get allocations
//! of their own from the driver, so dropping them returns their memory [observed:
//! `gpu-sheds-over-budget`, 2026-11-25: 4096 to 2048 maps took the use from 1,444 to
//! 1,204 MB]; smaller ones go back into blocks the allocator keeps (#898) and return
//! nothing. At 1920x1080 the steps gave back 240 MB (maps), 128 MB (8x to 4x) and 0 MB
//! (4x to 2x — measured before the step went to off in #7298; 4x to off gives back more,
//! unmeasured); at 1280x720 the multisampling steps gave back 0-1 MB. The step is kept
//! for larger windows (a 4x target at 2560x1440 is past the largest block) [hypothesis]. When this process holds over
//! [`SHED_SHARE`] of the GPU budget at [`SHED_AFTER_CHECKS`] checks in a row, one step of
//! [`next_shed`] is taken (shadow maps 4096 to 2048, then ALCS Quality to Performance and
//! Performance to off, #8276, then multisampling 8x to 4x, then 4x to off — 2x is not a sample count every device guarantees, #7298), at most one every
//! [`SHED_WAIT_SECS`]; each is logged with the use before, the next check logs the use
//! after, and the player is told in a corner message what was lowered. The change is made as the settings page's own rows make it, so the page shows
//! the lower value; it is kept in `NVForever.ini` only if the player saves the settings
//! page afterwards [design: on that card the lower value is the one that fits]. Nothing
//! is raised again in the run.
//!
//! Test aids, since there is no small machine to test on: `NVF_PLAY_TEST_VRAM_MB=<MB>` and
//! `NVF_PLAY_TEST_RAM_MB=<MB>` take the GPU budget and the RAM as at most that (the RAM's
//! free part shrinks by what was taken off).

use bevy::prelude::*;
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use nvf_assets::KeepLimits;

/// RAM at which the caches keep their full limits [design: the stress tour's process
/// stays under about 5 GB (owner 2026-10-22: about 4.7 GB used); 16 GB leaves the rest of
/// the machine room].
pub const FULL_RAM_MB: u64 = 16 * 1024;
/// GPU budget at which the caches keep their full limits [design: an 8 GB card; the tour's
/// GPU allocations peak around 3-4 GB].
pub const FULL_VRAM_MB: u64 = 8 * 1024;
/// Machines with at least this much RAM and GPU budget keep unused models, textures, and
/// landscape/LOD materials resident for much longer while unpressed (`BIG_LIMITS`), so
/// revisiting areas avoids disk decode + GPU upload hitches (`NVF_BIG_MEMORY_CACHE=0`
/// reverts to `KeepLimits::default()`). Pressure backstops (`GPU_PRESSURE` / `RAM_PRESSURE`)
/// still drop immediately to `PRESSED` (30 s / 128) if either budget approaches full.
pub const BIG_RAM_MB: u64 = 24 * 1024;
pub const BIG_VRAM_MB: u64 = 8 * 1024;
pub const BIG_LIMITS: KeepLimits = KeepLimits { secs: 3600.0, max: 16384 };
/// A share of the GPU budget used: over `.0` presses the caches, under `.1` lets go [design].
pub const GPU_PRESSURE: (f64, f64) = (0.85, 0.75);
/// Android's unified heap figures are for sizing and diagnostics. System RAM drives pressure.
pub const USE_GPU_PRESSURE: bool = !cfg!(target_os = "android");
/// A share of the RAM in use by the whole machine: over `.0` (under 10 % free) presses the
/// caches, under `.1` lets go [design: what the machine has free is what paging follows;
/// the game's own commit (about 5 GB in a soak) on an 8 GB machine leaves about a quarter
/// free, which is not pressed].
pub const RAM_PRESSURE: (f64, f64) = (0.90, 0.80);
/// The keep limits while pressed: the least the budgets scale to [design: 10 s and 32
/// entries were tried first; on a tour slice capped at a 2 GB card they pressed at 77 s
/// and never let go (the allocator keeps emptied blocks, #898, so dropping assets does not
/// lower the process's use), and re-preparing what was dropped took the 1 % low from 35 to
/// 95 ms; streaming-hitches.md §5].
pub const PRESSED: KeepLimits = MIN_LIMITS;
/// The least the scaled limits go to [design].
const MIN_LIMITS: KeepLimits = KeepLimits { secs: 30.0, max: 128 };

/// A GPU budget under this (or not known yet) takes the allocator's small blocks [design:
/// the 4 GB card in #2754 reached 0.95 of its budget; a 6 GB card reads a budget under
/// 6 GB, so this takes it too].
pub const LARGE_BLOCKS_VRAM_MB: u64 = 6 * 1024;
/// The share of the GPU budget held at which the player is told, once a run [design:
/// past the 0.85 that presses the caches, before the 1.0 where allocations may fail].
pub const TELL_SHARE: f64 = 0.95;
/// What the player is told (a corner message).
pub const TELL_TEXT: &str = "Graphics memory is almost full. If the game stutters or stops, lower the graphics settings.";
/// The share of the GPU budget held over which a step of [`next_shed`] is taken [design:
/// the same share at which the player is told].
pub const SHED_SHARE: f64 = TELL_SHARE;
/// Checks in a row (2 s apart, [`TRAVEL_CHECK_SECS`] while a travel's load is watched)
/// over [`SHED_SHARE`], with no loading screen up, before a step is taken [design: a
/// moment's peak, such as a load, does not lower anything]. A travel whose plan was tight
/// ([`TravelPlan::tight`]) counts behind its loading screen too [design, #7877: on 6-16 GB
/// cards the stop came seconds after such a load; a lower detail beats a stop].
pub const SHED_AFTER_CHECKS: u32 = 2;
/// The least time between two steps, seconds [design: the memory of the step before is
/// back by then; checked in `gpu-sheds-over-budget`].
pub const SHED_WAIT_SECS: f64 = 10.0;
/// The share of the GPU budget a travel's load is expected to peak at ([`TravelPlan`])
/// over which the travel lets go first: the caches are pressed and drop at once what the
/// place left no longer uses (module notes, #5439, #7877) [design: the share that presses
/// the caches, so the press and the trim come before the load instead of seconds after
/// it; with no travel measured yet the load is taken to add what is held, so this trims
/// over 42.5 % held, where #5439's rule trimmed over 50 %].
pub const TRAVEL_PEAK_SHARE: f64 = GPU_PRESSURE.0;
/// Seconds between checks while a travel's load is watched ([`TravelWatch`]) [design,
/// #7877: the crash logs pressed the caches and read "almost full" 3 s before the stop,
/// a 2 s check comes too late for a load's climb].
pub const TRAVEL_CHECK_SECS: f64 = 0.5;
/// Seconds a travel's load is watched at least, and until the loading screen is down
/// [design, #7877: the place entered keeps streaming in after the screen; the stops came
/// 3-30 s after a travel].
pub const TRAVEL_WATCH_SECS: f64 = 10.0;
/// The share of the GPU budget the texture cache's unused images may hold before the sweep
/// lets the longest unused go (module notes, `nvf_assets::release::TextureByteBound`)
/// [design: a quarter of the budget left to textures nothing draws leaves the rest for
/// what is drawn, the view targets and the allocator's empty blocks (#898); the bound
/// lets nothing go younger than `BYTE_BOUND_MIN_AGE_SECS`].
pub const TEXTURE_IDLE_SHARE: f64 = 0.25;

/// What the caches keep, where they would be pressed, of a place left by a door and still
/// next to the player ([`MemoryBudget::limits_now`]) [design, local perf, next4: the
/// allocator keeps its blocks, so after an hour the use read is 3 GB more than is in them,
/// and every door dropped and read again the town outside it].
pub const DOOR_KEEP: KeepLimits = KeepLimits { secs: 3600.0, max: 4096 };
/// Outdoors again the limit falls from `.0` entries by `.1` a check, so what the place
/// behind the door alone used goes a few at a time [design: 285 textures at once took 39 ms,
/// 767 took 87 ms, behind the screen so far].
const DOOR_EASE: (usize, usize) = (1024, 64);
/// MB this process is taken to hold outside the allocator's blocks (the window's images).
const OUTSIDE_BLOCKS_MB: u64 = 512;
/// MB the blocks must have free for a door's load, so the load does not ask for new ones.
const DOOR_FREE_MB: u64 = 1536;
/// The share of the GPU budget really filled under which a door lets nothing go first, and
/// the shares (really filled, held) over which its load still drops what is not used.
const DOOR_SHARE: f64 = 0.70;
const DOOR_STOP: (f64, f64) = (0.80, 0.92);
/// Grid steps from the cell the player was last outdoors in that still count as that place.
const DOOR_STEPS: u32 = 3;

/// `NVF_DOOR_KEEP=0` drops the place left at every door as before, to compare.
fn door_keep_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_DOOR_KEEP").map_or(true, |v| v.trim() != "0"))
}

/// Whether a door's load has room beside the place left: of `used` MB held of `budget`,
/// `filled` are allocated (host memory counted with them, so never too few).
fn door_room(used: u64, budget: u64, filled: u64) -> bool {
    let share = |mb: u64| mb as f64 / budget.max(1) as f64;
    share(filled + OUTSIDE_BLOCKS_MB) < DOOR_SHARE && (share(used) < GPU_PRESSURE.1 || filled + DOOR_FREE_MB < used)
}

/// Whether a door's load came too near the budget: drop what is not used after all.
fn door_stop(used: u64, budget: u64, filled: Option<u64>) -> bool {
    let share = |mb: u64| mb as f64 / budget.max(1) as f64;
    share(used) > DOOR_STOP.1 || filled.is_none_or(|f| share((f + OUTSIDE_BLOCKS_MB).min(used)) > DOOR_STOP.0)
}

/// With the blocks held over [`GPU_PRESSURE`]`.0`, the shares of the GPU budget really filled
/// under which the caches let go and over which they are pressed after all ([`pressure_share`]).
const FILLED_PRESSURE: (f64, f64) = (0.70, 0.80);
/// The share really filled that unused textures may fill the blocks up to ([`idle_room`]).
const FILLED_TARGET: f64 = 0.72;
/// MB of unused textures over their room that go at one check [design: about 25 textures; 285
/// at once took 39 ms, see [`DOOR_EASE`]].
const IDLE_STEP_MB: u64 = 64;

/// `NVF_PRESS_FILLED=0` judges the caches by the blocks held alone as before, to compare.
fn press_filled_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::dev_aids::perf_switch("NVF_PRESS_FILLED"))
}

/// `NVF_PRESS_LOG=1` (measuring aid): every check's figures in the log.
fn press_log_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PRESS_LOG").is_ok_and(|v| v.trim() == "1"))
}

/// The share of the GPU budget [`pressed`] is asked about: of `used` MB held of `budget`,
/// `filled` are allocated. The allocator never gives a block back (#898), so once the blocks
/// pass 85 % the share held stays there, whatever the caches drop [observed: four play
/// sessions of 2026-12-18/19, pressed after 4 to 20 minutes and to the end, 9.4 GB held for
/// 2.6 to 7 GB filled, 1.5 to 4 times the frames over 25 ms]. So past it what is filled
/// counts, while the blocks have room for what comes in; near the budget's end (over
/// [`DOOR_STOP`]`.1` held) twice the room, and over [`TELL_SHARE`] the share held again.
fn pressure_share(used: u64, budget: u64, filled: Option<u64>) -> f64 {
    let share = |mb: u64| mb as f64 / budget.max(1) as f64;
    let held = share(used);
    // While pressed, keep accepting a low fill through the hysteresis
    // band. Giving back a block or a rise in budget can take the share
    // held below 85% before the drop in fill is seen. Below 75% the
    // share held alone already lets go. No new case starts pressure.
    let Some(filled) = filled.filter(|_| held >= GPU_PRESSURE.1 && held <= TELL_SHARE) else { return held };
    let room = if held > DOOR_STOP.1 { 2 * DOOR_FREE_MB } else { DOOR_FREE_MB };
    match share(filled + OUTSIDE_BLOCKS_MB) {
        f if filled + room >= used || f > FILLED_PRESSURE.1 => held,
        f if f < FILLED_PRESSURE.0 => f,
        // Between the two: as it was.
        _ => (GPU_PRESSURE.0 + GPU_PRESSURE.1) / 2.0,
    }
}

/// Age protects the return through a seamless door or a change of direction,
/// even when no travel is announced. Stop protecting near either hard limit.
fn recent_secs(used: u64, budget: u64, filled: Option<u64>) -> u32 {
    if filled.is_some_and(|f| pressure_share(used, budget, Some(f.saturating_add(96))) <= GPU_PRESSURE.0) {
        90
    } else {
        0
    }
}

/// Enable the trial with `NVF_PRESS_RECENT=1`.
fn recent_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NVF_PRESS_RECENT").is_ok_and(|v| v.trim() == "1"))
}

/// The MB filled the caches are eased towards: [`FILLED_TARGET`], and short of the room
/// [`pressure_share`] asks for, whichever is less.
fn fill_target(used: u64, budget: u64) -> u64 {
    let room = if used as f64 / budget.max(1) as f64 > DOOR_STOP.1 { 2 * DOOR_FREE_MB } else { DOOR_FREE_MB };
    ((budget as f64 * FILLED_TARGET) as u64).saturating_sub(OUTSIDE_BLOCKS_MB).min(used.saturating_sub(room + 256))
}

/// With the caches let go by what is filled, the MB unused textures may hold (they hold
/// `idle` now): up to [`fill_target`], so
/// the sweep lets the longest unused go, [`IDLE_STEP_MB`] at a time, and the caches are not
/// pressed again for what only they hold. `None`: the blocks held are under the press share.
fn idle_room(used: u64, budget: u64, filled: Option<u64>, idle: u64) -> Option<u64> {
    let held = used as f64 / budget.max(1) as f64;
    let filled = filled.filter(|_| held > GPU_PRESSURE.0)?;
    Some(fill_target(used, budget).saturating_sub(filled.saturating_sub(idle)).max(idle.saturating_sub(IDLE_STEP_MB)))
}

/// A step that gives GPU memory back (module notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shed {
    /// The sun's shadow maps (and the other maps the Shadow resolution row sizes) from
    /// 4096² to 2048².
    Shadows,
    /// ALCS (lamp shadows, light_shadows.rs) from Quality to Performance: 0.4-0.6 GB with
    /// the static cache [observed: #8276, Lucky 38 and Novac, allocator report].
    LampsQuality,
    /// ALCS from Performance to Off: 0.2-0.3 GB [observed: #8276].
    LampsPerformance,
    /// Multisampling from 8x to 4x.
    Msaa8,
    /// Multisampling from 4x to off (2x is not a guaranteed sample count, #7298).
    Msaa4,
}

impl Shed {
    /// What the log and the player are told was lowered.
    pub fn what(self) -> &'static str {
        match self {
            Shed::Shadows => "shadow resolution lowered to 2048",
            Shed::LampsQuality => "ALCS lowered to Performance",
            Shed::LampsPerformance => "ALCS turned off",
            Shed::Msaa8 => "anti-aliasing lowered to 4x",
            Shed::Msaa4 => "anti-aliasing lowered to off",
        }
    }
}

/// The next step that gives memory back: the shadow maps' side now, the ALCS row's choice
/// (light_shadows.rs `CHOICES`: 0 Off, 1 Performance, 2 Quality), and the multisampling
/// drawn (`None` while the anti-aliasing is done after the picture or by an upscaler,
/// where the samples are not drawn and lowering them gives nothing back). ALCS comes
/// before the multisampling: its cube textures are the largest opt-in block and the
/// allocation that failed first in 57 of 110 GPU out-of-memory crash logs (#8276).
pub fn next_shed(shadow_side: usize, lamps: usize, msaa_drawn: Option<bevy::render::view::Msaa>) -> Option<Shed> {
    use bevy::render::view::Msaa;
    if shadow_side > 2048 {
        return Some(Shed::Shadows);
    }
    match lamps {
        2.. => return Some(Shed::LampsQuality),
        1 => return Some(Shed::LampsPerformance),
        _ => {}
    }
    match msaa_drawn {
        Some(Msaa::Sample8) => Some(Shed::Msaa8),
        Some(Msaa::Sample4) => Some(Shed::Msaa4),
        _ => None,
    }
}

/// Take the next step of [`next_shed`] in `world`, if there is one, as the settings
/// page's rows would.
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

/// Says which blocks to ask for (`large` or `small`), whatever the budget.
pub const BLOCKS_ENV: &str = "NVF_GPU_BLOCKS";

/// Which blocks the GPU allocator is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocks {
    /// wgpu's default, 128 to 256 MB a block.
    Large,
    /// 8 to 64 MB a block.
    Small,
}

/// The blocks for a GPU budget of `vram_mb` (the run before's; `None` on a first run) and
/// what [`BLOCKS_ENV`] says.
pub fn hints_for(vram_mb: Option<u64>, said: Option<&str>) -> Blocks {
    match said.map(str::trim) {
        Some("large") => Blocks::Large,
        Some("small") => Blocks::Small,
        _ if vram_mb.is_some_and(|mb| mb >= LARGE_BLOCKS_VRAM_MB) => Blocks::Large,
        _ => Blocks::Small,
    }
}

/// Where the GPU budget is kept from run to run: in NVForever's cache, which on Windows
/// with the default home is the local data folder, not Documents (`EngineHome::user`), as
/// the rest of the cache is (#9225: a Documents folder Windows refused writes to kept it
/// from being written).
fn remembered_file() -> Option<std::path::PathBuf> {
    Some(fnv_install::EngineHome::user()?.cache().join("gpu-budget.txt"))
}

/// A remembered budget's text: a number of MB over 0.
fn parse_remembered(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok().filter(|mb| *mb > 0)
}

/// What the start decided, said in the log once it is up.
static BLOCKS_AT_START: std::sync::OnceLock<(Blocks, String)> = std::sync::OnceLock::new();

/// The memory hint for the device about to be made (the module notes' "blocks"). Called
/// once, before the renderer starts.
pub fn hints_at_start() -> bevy::render::settings::MemoryHints {
    let said = std::env::var(BLOCKS_ENV).ok();
    let aid = std::env::var("NVF_PLAY_TEST_VRAM_MB").ok().and_then(|v| parse_remembered(&v));
    let kept = remembered_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| parse_remembered(&t));
    let blocks = hints_for(aid.or(kept), said.as_deref());
    let why = match (said.as_deref().map(str::trim), aid, kept) {
        (Some(s @ ("large" | "small")), _, _) => format!("{BLOCKS_ENV}={s}"),
        (_, Some(mb), _) => format!("the test aid's GPU budget is {mb} MB"),
        (_, None, Some(mb)) => format!("the run before read a GPU budget of {mb} MB"),
        (_, None, None) => "no GPU budget is known from a run before".to_string(),
    };
    let _ = BLOCKS_AT_START.set((blocks, why));
    match blocks {
        Blocks::Large => bevy::render::settings::MemoryHints::Performance,
        Blocks::Small => bevy::render::settings::MemoryHints::MemoryUsage,
    }
}

/// Keep the budget the device gave for the next run's start.
fn remember(budget_mb: u64) {
    let Some(file) = remembered_file() else { return };
    if fnv_install::guard_write(&file, None).is_err() {
        return;
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&file, format!("{budget_mb}\n")) {
        warn!("memory budget: the GPU budget could not be kept for the next run ({e})");
    }
}

/// What was read at the start (MB, test aids applied), and whether the caches are pressed.
#[derive(Resource, Clone, Debug, Default)]
pub struct MemoryBudget {
    /// The initial GPU budget or Android device-local heap capacity, if available.
    pub vram_mb: Option<u64>,
    /// The last check's figures, kept for the performance overlay (`perf_overlay`), which
    /// reads nothing a second time: this process's use of the GPU budget and the budget,
    /// MB (the test aid's cap applied), and the machine's RAM in use, a share (the test
    /// aid's RAM taken as RAM the machine does not have, as the press check takes it).
    /// `None` where not read, and where the driver gives only the card's whole use (amdgpu
    /// sysfs), which is not this process's to compare with the budget.
    pub vram_use_mb: Option<(u64, u64)>,
    /// Android device-local capacity when the driver exposes no process budget.
    pub vram_capacity_mb: Option<u64>,
    pub ram_share: Option<f64>,
    /// The test aids' caps (MB), applied again at each check.
    aid_vram: Option<u64>,
    aid_ram: Option<u64>,
    /// The limits the budgets give, when not pressed.
    pub base: KeepLimits,
    pub pressed: bool,
    /// The player was told the GPU memory is almost full (once a run).
    told: bool,
    /// The most of the GPU budget this process held at a check, MB.
    vram_peak_mb: u64,
    /// Checks in a row over [`SHED_SHARE`].
    over_checks: u32,
    /// When the last step that gave memory back was taken (real seconds).
    shed_at: Option<f64>,
    /// The steps taken, in order.
    pub shed: Vec<Shed>,
    /// The step just taken and the use before it (MB), said with the next check's use.
    shed_before: Option<(Shed, u64)>,
    /// A travel's load watched, and the most one added (#7877).
    pub travel: TravelWatch,
    /// MB allocated in the allocator's blocks at the last look ([`watch_use`]).
    filled_mb: Option<u64>,
    /// MB of those blocks at the same look.
    blocks_mb: Option<u64>,
    /// The blocks held are over the press share, and what is filled decides ([`pressure_share`]).
    by_fill: bool,
    /// The worldspace and cell the player was last outdoors in ([`Self::leaving`]).
    outdoors: Option<(u32, (i32, i32))>,
    /// The entries kept now of what a door left ([`DOOR_KEEP`], [`DOOR_EASE`]).
    door: Option<usize>,
}

impl MemoryBudget {
    /// MB of what this process holds that is filled: what is allocated in the blocks, and all
    /// it holds outside them, which has no room in it. `None`: not looked yet.
    fn filled_now(&self) -> Option<u64> {
        let used = self.vram_use_mb.map_or(0, |u| u.0);
        self.filled_mb.map(|f| f + self.blocks_mb.map_or(0, |b| used.saturating_sub(b)))
    }

    /// True when the machine has generous RAM/VRAM (`BIG_LIMITS` active) and neither
    /// memory budget is currently under pressure. Not while the caches are let go only by what
    /// is filled ([`pressure_share`]): what is read ahead is in no unused texture's room.
    pub fn wide_cache_ready(&self) -> bool {
        !self.pressed && !self.by_fill && self.base.max > nvf_assets::release::KEEP_UNUSED_MAX
    }

    /// A travel from cell `at` of worldspace `world` (`None` from indoors): remembered for
    /// the way back.
    pub fn leaving(&mut self, world: u32, at: Option<(i32, i32)>) {
        if let Some(c) = at {
            self.outdoors = Some((world, c));
        }
    }

    /// Whether a travel to cell `to` of worldspace `world` (`None` into an interior) stays at
    /// the place left: what it used is wanted again.
    pub fn stays_near(&self, world: u32, to: Option<(i32, i32)>) -> bool {
        let Some(to) = to else { return true };
        self.outdoors.is_some_and(|(w, c)| w == world && c.0.abs_diff(to.0).max(c.1.abs_diff(to.1)) <= DOOR_STEPS)
    }

    /// The limits now: the machine's own, or pressed; pressed with a door's place kept, that
    /// many of it.
    fn limits_now(&self) -> KeepLimits {
        match self.door {
            _ if !self.pressed => self.base,
            Some(max) => KeepLimits { max, ..DOOR_KEEP },
            None => PRESSED,
        }
    }

    /// A check's step of what a door left is kept: all of it `indoors`, less and less
    /// outdoors, nothing past the stop shares.
    fn ease_door(&mut self, indoors: bool) {
        let Some(max) = self.door else { return };
        let stop = self.vram_use_mb.is_none_or(|(used, budget)| door_stop(used, budget, self.filled_now()));
        self.door = if stop {
            None
        } else if indoors || self.travel.watching() {
            Some(max)
        } else {
            let max = max.min(DOOR_EASE.0 + DOOR_EASE.1).saturating_sub(DOOR_EASE.1);
            (max > PRESSED.max).then_some(max)
        };
    }
}

/// A slightly larger starting size may keep a small layout from growing
/// into a much larger buffer. Only used on the existing large-card path.
fn first_mesh_start_mb(value: Option<&str>) -> u64 {
    value.and_then(|s| s.trim().parse().ok()).filter(|n| (2..=16).contains(n)).unwrap_or(2)
}

/// No change to the maximum or the doubling rule after the first growth.
fn first_mesh_growth_mb(value: Option<&str>) -> u64 {
    value.and_then(|s| s.trim().parse().ok()).filter(|n| (32..=256).contains(n)).unwrap_or(256)
}

/// `NVF_SLAB_CENSUS=1` samples the render assets once a second. Use off the clock.
/// The largest live offset, not just the sum of bytes, must fit in the slab.
/// The regular mesh counters still tell about buffers made between these samples.
fn mesh_slab_census(
    allocator: Res<bevy::render::mesh::allocator::MeshAllocator>,
    meshes: Res<bevy::render::render_asset::RenderAssets<bevy::render::mesh::RenderMesh>>,
    mut last: Local<Option<std::time::Instant>>,
) {
    if last.is_some_and(|t| t.elapsed().as_secs() == 0) {
        return;
    }
    *last = Some(std::time::Instant::now());
    let mut slabs = std::collections::BTreeMap::new();
    let mut missing = 0;
    let mut count = 0;
    let mut add = |id: u32, kind: char, stride: u64, capacity: u64, range: std::ops::Range<u32>| {
        let entry = slabs.entry((id, kind, stride)).or_insert([capacity, 0, 0, 0]);
        entry[1] += 1;
        entry[2] += u64::from(range.end - range.start) * stride;
        entry[3] = entry[3].max(u64::from(range.end) * stride);
    };
    for (id, mesh) in meshes.iter() {
        count += 1;
        let Some(allocated) = allocator.mesh_slabs(&id) else {
            missing += 1;
            continue;
        };
        if let Some(s) = allocator.mesh_vertex_slice(&id) {
            add(allocated.vertex_slab_id.id.get(), 'v', mesh.layout.0.layout().array_stride, s.buffer.size(), s.range);
        } else {
            missing += 1;
        }
        if let (Some(index), Some(format)) = (allocated.index_slab_id, mesh.index_format()) {
            if let Some(s) = allocator.mesh_index_slice(&id) {
                add(index.id.get(), 'i', format.byte_size() as u64, s.buffer.size(), s.range);
            } else {
                missing += 1;
            }
        }
    }
    let mut line = String::new();
    for ((id, kind, stride), [bytes, owners, live, end]) in slabs {
        use std::fmt::Write as _;
        let _ = write!(line, " {id},{kind},{stride},{bytes},{owners},{live},{end}");
    }
    info!("mesh slab census: {count} meshes, {missing} missing slices; id,kind,stride,capacity,owners,live,end:{line}");
}

#[cfg(test)]
#[test]
fn mesh_growth_override_is_bounded_and_optional() {
    for invalid in [None, Some(""), Some("-1"), Some("0"), Some("31"), Some("257"), Some("128M")] {
        assert_eq!(first_mesh_growth_mb(invalid), 256);
    }
    for invalid in [None, Some(""), Some("-1"), Some("0"), Some("1"), Some("17"), Some("4M")] {
        assert_eq!(first_mesh_start_mb(invalid), 2);
    }
    for n in 2..=16 {
        assert_eq!(first_mesh_start_mb(Some(&format!(" {n} "))), n);
    }
    for n in 32..=256 {
        assert_eq!(first_mesh_growth_mb(Some(&format!(" {n} "))), n);
    }
}

pub struct MemoryBudgetPlugin;

impl Plugin for MemoryBudgetPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MemoryBudget>().add_systems(Startup, read_budgets).add_systems(Update, watch_use).add_systems(Last, say_peak.in_set(nvf_assets::ExitReportSet));
    }

    /// Tune `MeshAllocatorSettings` on high-VRAM GPUs before the first frame allocates
    /// mesh slabs. Starting tiny slabs at 4 MiB by default keeps single-mesh layouts small while
    /// jumping hot vertex/index slabs to 192 MiB or 112 MiB for two less busy layouts on their first growth (and 2x
    /// thereafter), avoiding 50+ startup slab copies (~835 MiB) and mid-play 130->195->293
    /// MiB slab resize hitches. `NVF_LARGE_MESH_SLABS=0` keeps upstream defaults.
    fn finish(&self, app: &mut App) {
        if std::env::var("NVF_LARGE_MESH_SLABS").ok().as_deref().map(str::trim) == Some("0") {
            info!("mesh allocator: large VRAM slab pre-sizing off (NVF_LARGE_MESH_SLABS=0)");
            return;
        }
        let forced = std::env::var("NVF_LARGE_MESH_SLABS").ok().as_deref().map(str::trim) == Some("1");
        let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) else { return };
        let world = render_app.world_mut();
        let vram_mb = {
            let device = world.get_resource::<RenderDevice>();
            let adapter = world.get_resource::<RenderAdapterInfo>();
            let pci = adapter.map(|a| a.device_pci_bus_id.as_str());
            let read = read_vram(device, integrated(adapter), pci).ok().map(|v| v.budget_mb);
            let aid = std::env::var("NVF_PLAY_TEST_VRAM_MB").ok().and_then(|v| parse_remembered(&v));
            capped(read, aid)
        };
        if !forced && !vram_mb.is_some_and(|mb| mb >= FULL_VRAM_MB) {
            return;
        }
        if let Some(mut settings) = world.get_resource_mut::<bevy::render::mesh::allocator::MeshAllocatorSettings>() {
            let start = first_mesh_start_mb(std::env::var("NVF_MESH_START_MB").ok().as_deref().or(Some("4")));
            let growth = first_mesh_growth_mb(std::env::var("NVF_MESH_GROWTH_MB").ok().as_deref().or(Some("192")));
            settings.min_slab_size = start << 20;
            settings.first_growth_min_size = growth << 20;
            settings.growth_factor = 2.0;
            info!(
                "mesh allocator: large-VRAM slab sizing on (VRAM budget {} MB; min {start} MiB, first-growth floor {growth} MiB, growth 2.0x; NVF_LARGE_MESH_SLABS=0 disables)",
                vram_mb.unwrap_or(0)
            );
        }
        if std::env::var("NVF_SLAB_CENSUS").is_ok_and(|s| s.trim() == "1") {
            use bevy::render::{Render, RenderSystems};
            render_app.add_systems(Render, mesh_slab_census.in_set(RenderSystems::Cleanup));
        }
    }
}

/// The keep limits for `ram_mb` of RAM and `vram_mb` of GPU budget: full at
/// [`FULL_RAM_MB`] / [`FULL_VRAM_MB`] and over, else by the smaller share, no lower than
/// 30 s and 128 entries. An unknown budget does not count.
pub fn limits_for(ram_mb: Option<u64>, vram_mb: Option<u64>) -> KeepLimits {
    let share = |have: Option<u64>, full: u64| have.map_or(1.0, |h| (h as f64 / full as f64).min(1.0));
    let s = share(ram_mb, FULL_RAM_MB).min(share(vram_mb, FULL_VRAM_MB));
    let full = KeepLimits::default();
    KeepLimits { secs: (full.secs * s).round().max(MIN_LIMITS.secs), max: ((full.max as f64 * s).round() as usize).max(MIN_LIMITS.max) }
}

/// The memory an integrated GPU is taken to have for the texture byte bound: half the
/// machine's RAM, MB [design, #9620: its textures are in the RAM, which the game and other
/// programs need too]. `None` for a card of its own.
pub fn shared_memory_mb(integrated: bool, ram_mb: Option<u64>) -> Option<u64> {
    ram_mb.filter(|_| integrated).map(|mb| mb / 2)
}

/// Whether the expanded high-RAM/high-VRAM asset cache tier is enabled (`NVF_BIG_MEMORY_CACHE=0`
/// reverts to the 300 s / 2048 default).
pub fn big_memory_cache_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("NVF_BIG_MEMORY_CACHE").ok().as_deref().map(str::trim) != Some("0"))
}

/// Like [`limits_for`], upgrading to [`BIG_LIMITS`] on machines with >= [`BIG_RAM_MB`] RAM
/// and >= [`BIG_VRAM_MB`] GPU budget when `big_cache` is enabled.
pub fn limits_for_machine(ram_mb: Option<u64>, vram_mb: Option<u64>, big_cache: bool) -> KeepLimits {
    if big_cache && ram_mb.is_some_and(|r| r >= BIG_RAM_MB) && vram_mb.is_some_and(|v| v >= BIG_VRAM_MB) {
        return BIG_LIMITS;
    }
    limits_for(ram_mb, vram_mb)
}

/// The byte bound on the texture cache's unused images for a GPU budget of `vram_mb` (the
/// test aid's cap applied; an integrated GPU's [`shared_memory_mb`]): [`TEXTURE_IDLE_SHARE`]
/// of it. No budget known, or a budget of 0: no bound, the sweep as before.
pub fn texture_bound_for(vram_mb: Option<u64>) -> nvf_assets::release::TextureByteBound {
    let bytes = vram_mb.filter(|&mb| mb > 0).map(|mb| (mb as f64 * TEXTURE_IDLE_SHARE * MB as f64) as u64);
    nvf_assets::release::TextureByteBound(bytes)
}

/// Whether the caches are pressed now, from each budget's share used with its
/// (press, let go) thresholds: over a press threshold presses them, under every let-go
/// threshold lets go, between keeps `was`.
pub fn pressed(was: bool, shares: &[(f64, (f64, f64))]) -> bool {
    if shares.iter().any(|&(s, (on, _))| s > on) {
        true
    } else if shares.iter().all(|&(s, (_, off))| s < off) {
        false
    } else {
        was
    }
}

/// What a travel expects of its load (module notes, #7877): this process's use of the
/// GPU budget at the travel, what the load may add and the peak they come to, MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TravelPlan {
    pub used_mb: u64,
    pub budget_mb: u64,
    /// What the load may add: the most a travel's load has added this run, and no less
    /// than what is held (the place entered as large as the one left, #5439).
    pub growth_mb: u64,
    /// A travel this run measured more than what is held.
    pub measured: bool,
}

impl TravelPlan {
    pub fn peak_mb(&self) -> u64 {
        self.used_mb + self.growth_mb
    }

    /// The expected peak's share of the budget.
    pub fn share(&self) -> f64 {
        self.peak_mb() as f64 / self.budget_mb.max(1) as f64
    }

    /// The peak would pass [`TRAVEL_PEAK_SHARE`]: let go before the load.
    pub fn tight(&self) -> bool {
        self.share() > TRAVEL_PEAK_SHARE
    }

    /// For the log: what is held, what the load may add and the peak.
    pub fn text(&self) -> String {
        let why = if self.measured { "the most a travel's load added this run" } else { "taken as what is held" };
        format!(
            "this process holds {} of {} MB of the GPU budget; the load may add {} MB ({why}), up to {} MB, {:.0} % of the budget",
            self.used_mb,
            self.budget_mb,
            self.growth_mb,
            self.peak_mb(),
            self.share() * 100.0
        )
    }
}

/// The plan for a travel from the last check's (use, budget) in MB
/// ([`MemoryBudget::vram_use_mb`], the test aid's cap applied) and the most a travel's
/// load added this run ([`TravelWatch::most_growth_mb`]). No reading: none.
pub fn travel_plan(vram_use_mb: Option<(u64, u64)>, most_growth_mb: Option<u64>) -> Option<TravelPlan> {
    let (used_mb, budget_mb) = vram_use_mb?;
    let most = most_growth_mb.unwrap_or(0);
    Some(TravelPlan { used_mb, budget_mb, growth_mb: most.max(used_mb), measured: most > used_mb })
}

/// A travel's load watched (module notes, #7877): from the travel until the loading screen
/// is down and [`TRAVEL_WATCH_SECS`] have passed, this process's use is read every
/// [`TRAVEL_CHECK_SECS`] and its peak kept; at the end what the load added (the peak over
/// the use at the travel) is said and remembered for the next travel's plan.
#[derive(Clone, Debug, Default)]
pub struct TravelWatch {
    /// The most a travel's load added this run, MB.
    pub most_growth_mb: Option<u64>,
    at: Option<Watching>,
}

#[derive(Clone, Copy, Debug)]
struct Watching {
    /// The first check after the travel (real seconds); `None` until it runs.
    since: Option<f64>,
    used_mb: u64,
    peak_mb: u64,
    tight: bool,
}

/// What a watched travel's load came to, MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TravelEnded {
    pub used_at_travel_mb: u64,
    pub peak_mb: u64,
    pub growth_mb: u64,
    pub most_growth_mb: u64,
}

impl TravelWatch {
    /// A travel with `used_mb` held; `tight` from its plan. A travel while one is watched
    /// starts over from this one.
    pub fn start(&mut self, used_mb: u64, tight: bool) {
        self.at = Some(Watching { since: None, used_mb, peak_mb: used_mb, tight });
    }

    pub fn watching(&self) -> bool {
        self.at.is_some()
    }

    /// The travel's plan said its peak would pass [`TRAVEL_PEAK_SHARE`]: the caches stay
    /// pressed and a loading screen does not hold back a step that gives memory back.
    pub fn tight(&self) -> bool {
        self.at.is_some_and(|w| w.tight)
    }

    /// No check has run since the travel: the next one is due at once.
    pub fn fresh(&self) -> bool {
        self.at.is_some_and(|w| w.since.is_none())
    }

    /// A check at `now` (real seconds) with this process's use (`None`: not read this
    /// time) and whether a loading screen is up: the end of the watch, when it has come.
    pub fn check(&mut self, now: f64, used_mb: Option<u64>, loading: bool) -> Option<TravelEnded> {
        let w = self.at.as_mut()?;
        let since = *w.since.get_or_insert(now);
        if let Some(u) = used_mb {
            w.peak_mb = w.peak_mb.max(u);
        }
        if loading || now - since < TRAVEL_WATCH_SECS {
            return None;
        }
        let w = self.at.take()?;
        let growth_mb = w.peak_mb.saturating_sub(w.used_mb);
        let most = self.most_growth_mb.unwrap_or(0).max(growth_mb);
        self.most_growth_mb = Some(most);
        Some(TravelEnded { used_at_travel_mb: w.used_mb, peak_mb: w.peak_mb, growth_mb, most_growth_mb: most })
    }
}

/// `world::travel`, once it has despawned the place left's cells: plan the travel's load
/// ([`travel_plan`]) and, when its peak would pass [`TRAVEL_PEAK_SHARE`] of the GPU budget,
/// press the caches ([`PRESSED`]) and ask the release sweep for a travel trim, both before
/// the place entered loads; then watch the load ([`TravelWatch`]). One line says the plan.
///
/// `near`: a door's travel, whose place left stays next to the player
/// ([`MemoryBudget::stays_near`]): with room in the blocks already held ([`door_room`])
/// nothing is let go first; [`watch_use`] does it if the load needs it.
pub fn at_travel(budget: Option<&mut MemoryBudget>, trim: Option<&mut nvf_assets::release::TravelTrim>, limits: Option<&mut KeepLimits>, near: bool) {
    let Some(budget) = budget else { return };
    if !USE_GPU_PRESSURE {
        // Where the GPU figures do not drive pressure (Android's unified heap), they do not
        // press the caches before a travel either.
        debug!("memory budget: a travel: the GPU figures do not drive pressure here: nothing let go first");
        return;
    }
    let Some(plan) = travel_plan(budget.vram_use_mb, budget.travel.most_growth_mb) else {
        debug!("memory budget: a travel with no reading of this process's GPU use: nothing let go first");
        return;
    };
    let tight = plan.tight();
    if tight && near && door_keep_on() {
        if let Some(filled) = budget.filled_now().filter(|&f| door_room(plan.used_mb, plan.budget_mb, f)) {
            budget.travel.start(plan.used_mb, true);
            budget.door = Some(DOOR_KEEP.max);
            if let Some(l) = limits {
                *l = budget.limits_now();
            }
            info!(
                "memory budget: a travel by a door: this process holds {} of {} MB of the GPU budget, {filled} MB of it filled: the place left is kept",
                plan.used_mb, plan.budget_mb
            );
            return;
        }
    }
    budget.door = None;
    budget.travel.start(plan.used_mb, tight);
    if !tight {
        info!("memory budget: a travel: {}: room enough, nothing let go first", plan.text());
        return;
    }
    info!(
        "memory budget: a travel: {}: over {:.0} %, so the caches are pressed and trimmed before the place entered loads",
        plan.text(),
        TRAVEL_PEAK_SHARE * 100.0
    );
    if let Some(trim) = trim {
        trim.request(format!(
            "this process held {} of {} MB of the GPU budget and the load may add {} MB, {:.0} % at the peak, over {:.0} %",
            plan.used_mb,
            plan.budget_mb,
            plan.growth_mb,
            plan.share() * 100.0,
            TRAVEL_PEAK_SHARE * 100.0
        ));
    }
    if !budget.pressed {
        budget.pressed = true;
        if let Some(l) = limits {
            *l = PRESSED;
        }
    }
}

/// One memory heap from `VK_EXT_memory_budget`: device-local or not, its budget and this
/// process's use, bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heap {
    pub device_local: bool,
    pub budget: u64,
    pub usage: u64,
}

/// The GPU's own memory, (budget, this process's use) in bytes: the device-local heaps'
/// sums. `None` for an integrated GPU (its "device-local" heap is a carve-out of the RAM,
/// and what spills goes to the RAM, which [`RAM_PRESSURE`] watches) and without a
/// device-local budget.
pub fn device_local(heaps: &[Heap], integrated: bool) -> Option<(u64, u64)> {
    if integrated {
        return None;
    }
    let local = heaps.iter().filter(|h| h.device_local);
    let (budget, usage) = local.fold((0, 0), |(b, u), h| (b + h.budget, u + h.usage));
    (budget > 0).then_some((budget, usage))
}

/// A test aid's MB (`NVF_PLAY_TEST_VRAM_MB` / `_RAM_MB`), when set and a number.
fn aid_mb(name: &str) -> Option<u64> {
    let v = std::env::var(name).ok()?;
    match v.trim().parse::<u64>() {
        Ok(mb) if mb > 0 => {
            info!("test aid {name}: {mb} MB");
            Some(mb)
        }
        _ => {
            warn!("{name}={v}: expected megabytes, a whole number over 0");
            None
        }
    }
}

/// The lower of what was read and what a test aid allows.
fn capped(read: Option<u64>, aid: Option<u64>) -> Option<u64> {
    match (read, aid) {
        (Some(r), Some(a)) => Some(r.min(a)),
        (r, a) => r.or(a),
    }
}

const MB: u64 = 1024 * 1024;

/// The machine's RAM in MB: (total, free now).
#[cfg(windows)]
fn read_ram() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..unsafe { std::mem::zeroed() } };
    // SAFETY: `m` is a MEMORYSTATUSEX with its length set, as the call asks.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some((m.ullTotalPhys / MB, m.ullAvailPhys / MB))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_ram() -> Option<(u64, u64)> {
    meminfo_ram(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// Android can size caches and describe the system even without an available-RAM reading.
#[cfg(target_os = "android")]
pub(crate) fn read_total_ram_mb() -> Option<u64> {
    let from_proc = std::fs::read_to_string("/proc/meminfo").ok().and_then(|text| meminfo_mb(&text, "MemTotal:"));
    from_proc.filter(|&mb| mb > 0).or_else(|| {
        // SAFETY: both sysconf keys query values without using caller-owned memory.
        let (pages, page_size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
        let bytes = u64::try_from(pages).ok()?.checked_mul(u64::try_from(page_size).ok()?)?;
        let mb = bytes / MB;
        (mb > 0).then_some(mb)
    })
}

/// macOS: the total is `hw.memsize` (bytes) [documented: sysctl(3), `HW_MEMSIZE`]; free now
/// is `kern.memorystatus_level`, the kernel's percentage of memory available, the figure
/// `memory_pressure` prints as "System-wide memory free percentage" [observed: macOS 27.2,
/// M5 Pro, 48 GB]. Free pages alone are not it: macOS keeps the RAM full of file cache and
/// compressed pages, so `vm_stat`'s free pages were 4.8 % while 66 % was available
/// [observed, same machine], which would hold the sweep in [`PRESSED`] for good. Like Linux's
/// `MemAvailable`, it counts what can be had back without swapping.
#[cfg(target_os = "macos")]
fn read_ram() -> Option<(u64, u64)> {
    let total = sysctl_number::<u64>(c"hw.memsize")? / MB;
    let level = sysctl_number::<u32>(c"kern.memorystatus_level")?.min(100);
    Some((total, total * u64::from(level) / 100))
}

/// A sysctl whose value is a plain number of `T`'s size; None if the name is missing or
/// the size differs.
#[cfg(target_os = "macos")]
fn sysctl_number<T: Default + Copy>(name: &std::ffi::CStr) -> Option<T> {
    let mut value = T::default();
    let mut size = std::mem::size_of::<T>();
    // SAFETY: `value` is a live T and `size` its size; sysctlbyname writes at most `size`
    // bytes and sets `size` to what it wrote; no new value is set.
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &mut size, std::ptr::null_mut(), 0) };
    (r == 0 && size == std::mem::size_of::<T>()).then_some(value)
}

/// `MemTotal` and `MemAvailable` from `/proc/meminfo`, kB, as MB: (total, free now).
#[cfg(any(not(windows), test))]
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn meminfo_ram(text: &str) -> Option<(u64, u64)> {
    Some((meminfo_mb(text, "MemTotal:")?, meminfo_mb(text, "MemAvailable:")?))
}

#[cfg(any(not(windows), test))]
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn meminfo_mb(text: &str, key: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(key))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

/// The RAM's share in use, a test aid's cap taken as RAM the machine does not have.
fn ram_share(ram: (u64, u64), aid: Option<u64>) -> f64 {
    let (total, free) = ram;
    let cap = aid.map_or(total, |a| a.min(total));
    let free = free.saturating_sub(total - cap);
    1.0 - free as f64 / cap.max(1) as f64
}

/// Vulkan heap figures. The second value says whether the heaps carry an extension
/// budget and process usage or just capacity and no usage.
fn read_heaps(device: &RenderDevice, allow_capacity: bool) -> Result<(Vec<Heap>, bool), String> {
    use ash::vk;
    let wgpu_device = device.wgpu_device();
    // SAFETY: only reads through the hal device, which stays alive in the guard.
    let Some(hal) = (unsafe { wgpu_device.as_hal::<wgpu::hal::api::Vulkan>() }) else {
        return Err("not the Vulkan backend".into());
    };
    if !hal.enabled_device_extensions().contains(&ash::ext::memory_budget::NAME) {
        if !allow_capacity {
            return Err("VK_EXT_memory_budget is not enabled on this device (wgpu leaves it off on Mesa's RADV)".into());
        }
        let instance = hal.shared_instance().raw_instance();
        // SAFETY: the physical device belongs to this live instance.
        let props = unsafe { instance.get_physical_device_memory_properties(hal.raw_physical_device()) };
        let heaps = props.memory_heaps[..props.memory_heap_count as usize].iter();
        return Ok((heaps.map(|h| Heap { device_local: h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL), budget: h.size, usage: 0 }).collect(), false));
    }
    let instance = hal.shared_instance().raw_instance();
    let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
    let mut props = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
    // SAFETY: the physical device belongs to this instance; the budget struct is chained
    // as the extension (enabled, checked above) asks. Vulkan 1.1 core, which wgpu requires.
    unsafe { instance.get_physical_device_memory_properties2(hal.raw_physical_device(), &mut props) };
    let n = props.memory_properties.memory_heap_count as usize;
    let heaps = props.memory_properties.memory_heaps[..n].iter().enumerate();
    Ok((heaps.map(|(i, h)| Heap { device_local: h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL), budget: budget.heap_budget[i], usage: budget.heap_usage[i] }).collect(), true))
}

/// The GPU budget, and this process's use of it when the driver gives that, MB.
struct Vram {
    budget_mb: u64,
    /// `None` where only the card's whole use is readable: that is every program's, so it
    /// neither feeds the press check nor is labelled this process's.
    used_mb: Option<u64>,
    /// Where the budget came from, short enough for the start-up line.
    source: String,
    /// The start-up line's second sentence, for a source that needs explaining.
    detail: Option<String>,
}

/// The GPU budget and this process's use of it, MB, or why not.
#[cfg(not(target_os = "android"))]
fn read_vram(device: Option<&RenderDevice>, integrated: bool, pci_bus_id: Option<&str>) -> Result<Vram, String> {
    if integrated {
        return Err("an integrated GPU: its memory is the RAM".into());
    }
    let from_extension = read_heaps(device.ok_or("no render device")?, false)
        .and_then(|(heaps, _)| device_local(&heaps, false).ok_or_else(|| "no device-local heap budget".to_string()));
    match from_extension {
        Ok((b, u)) => Ok(Vram {
            budget_mb: b / MB,
            used_mb: Some(u / MB),
            source: "VK_EXT_memory_budget, device-local heaps".into(),
            detail: None,
        }),
        Err(why) => vram_beside_the_extension(pci_bus_id, why),
    }
}

#[cfg(target_os = "android")]
fn read_vram(device: Option<&RenderDevice>, _integrated: bool, _pci_bus_id: Option<&str>) -> Result<Vram, String> {
    let (heaps, has_budget) = read_heaps(device.ok_or("no render device")?, true)?;
    android_vram(&heaps, has_budget).ok_or_else(|| "no device-local heap figures".into())
}

#[cfg(any(target_os = "android", test))]
fn android_vram(heaps: &[Heap], has_budget: bool) -> Option<Vram> {
    let (limit, used) = device_local(heaps, false)?;
    Some(Vram {
        budget_mb: limit / MB,
        used_mb: has_budget.then_some(used / MB),
        source: if has_budget { "VK_EXT_memory_budget, device-local heaps" } else { "Vulkan device-local heap capacity" }.into(),
        detail: None,
    })
}

/// The budget read where the driver does not give the extension's figures: amdgpu's sysfs
/// (Linux) has the card's VRAM, and its per-client fdinfo has this process's share of it.
#[cfg(not(any(windows, target_os = "android")))]
fn vram_beside_the_extension(pci_bus_id: Option<&str>, why: String) -> Result<Vram, String> {
    let id = pci_bus_id.ok_or_else(|| format!("{why}; the adapter has no PCI address"))?;
    let (b, card_used) = sysfs_vram(id).map_err(|e| format!("{why}; {e}"))?;
    let ours = process_vram_mb(id);
    Ok(Vram {
        budget_mb: b,
        used_mb: ours,
        source: "amdgpu sysfs, the card's VRAM".into(),
        detail: Some(match ours {
            Some(_) => format!(
                "{why}; this process's use is /proc/self/fdinfo's drm-memory-vram, summed over the card's \
                 DRM files, and the press check compares it with the budget; the card's {card_used} MB is every program's"
            ),
            None => format!(
                "{why}; the card reports {card_used} MB in use by every program and fdinfo has no \
                 drm-memory-vram for this process, so the GPU press check is off and only RAM pressure applies"
            ),
        }),
    })
}

/// This process's own use of the card's VRAM, MB, from amdgpu's per-client fdinfo
/// (`drm-memory-vram`, KiB [documented: `Documentation/gpu/drm-usage-stats.rst`]). A DRM file
/// belongs to the card it was opened on, so only the files whose render node sits at the
/// adapter's PCI address count. A `dup()`ed fd shares one `drm-client-id`, so those count once.
#[cfg(not(any(windows, target_os = "android")))]
fn process_vram_mb(pci_bus_id: &str) -> Option<u64> {
    let mut texts = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fdinfo").ok()?.flatten() {
        let fd = entry.file_name();
        let Ok(node) = std::fs::read_link(format!("/proc/self/fd/{}", fd.to_string_lossy())) else {
            continue;
        };
        if !node.starts_with("/dev/dri") || drm_node_card(&node).as_deref() != Some(pci_bus_id) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(entry.path()) {
            texts.push(text);
        }
    }
    vram_by_client(texts.iter().map(String::as_str))
}

/// The VRAM these fdinfo texts report for their clients, MB: one figure per `drm-client-id`,
/// so a `dup()`ed descriptor is not counted twice [documented: `drm-usage-stats.rst`]. A text
/// with no client id counts on its own.
#[cfg(all(not(windows), any(not(target_os = "android"), test)))]
fn vram_by_client<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<u64> {
    use bevy::platform::collections::HashMap;
    let mut per_client: HashMap<String, u64> = HashMap::new();
    for (i, text) in texts.into_iter().enumerate() {
        let Some(mb) = fdinfo_vram_mb(text) else { continue };
        let key = fdinfo_client_id(text).map_or_else(|| format!("#{i}"), str::to_string);
        per_client.entry(key).or_insert(mb);
    }
    let sum = per_client.values().sum();
    (!per_client.is_empty()).then_some(sum)
}

/// `drm-client-id: 2771` as the client's id, which every fd of one open file shares.
#[cfg(all(not(windows), any(not(target_os = "android"), test)))]
fn fdinfo_client_id(text: &str) -> Option<&str> {
    text.lines().find(|l| l.starts_with("drm-client-id:"))?.split_whitespace().nth(1)
}

/// The card a `/dev/dri/renderD*` node belongs to, as its PCI address.
#[cfg(not(any(windows, target_os = "android")))]
fn drm_node_card(node: &std::path::Path) -> Option<String> {
    let drm = std::path::Path::new("/sys/class/drm").join(node.file_name()?);
    let device = std::fs::canonicalize(drm.join("device")).ok()?;
    Some(device.file_name()?.to_string_lossy().to_string())
}

/// `drm-memory-vram:   607296 KiB` as MB. amdgpu prints this key in KiB [documented:
/// `Documentation/gpu/drm-usage-stats.rst` allows bytes, `KiB` or `MiB`; observed `KiB` on
/// this machine's kernel 7.0.0].
#[cfg(all(not(windows), any(not(target_os = "android"), test)))]
fn fdinfo_vram_mb(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("drm-memory-vram:"))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

/// Off Linux there is no sysfs to fall back on.
#[cfg(windows)]
fn vram_beside_the_extension(_pci_bus_id: Option<&str>, why: String) -> Result<Vram, String> {
    Err(why)
}

/// The card's VRAM from amdgpu's sysfs, MB: (total, used). The adapter's PCI address names
/// the card, since a machine with two GPUs has a `card*` for each. Both files are in bytes
/// [documented: `Documentation/gpu/amdgpu/driver-misc.rst`].
#[cfg(not(any(windows, target_os = "android")))]
fn sysfs_vram(id: &str) -> Result<(u64, u64), String> {
    let drm = format!("/sys/bus/pci/devices/{id}/drm");
    let entries = std::fs::read_dir(&drm).map_err(|e| format!("no VRAM figures: {drm}: {e}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        // `card3` is the card; `card3-DP-2`, `renderD131` and `controlD67` are not.
        if !name.starts_with("card") || !name[4..].chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let device = entry.path().join("device");
        let total = read_sysfs_mb(&device.join("mem_info_vram_total"));
        let used = read_sysfs_mb(&device.join("mem_info_vram_used"));
        if let (Some(total), Some(used)) = (total, used) {
            return Ok((total, used));
        }
    }
    Err(format!("no mem_info_vram_* under {drm} (not an amdgpu card?)"))
}

/// A sysfs counter in bytes as MB [documented: `Documentation/gpu/amdgpu/driver-misc.rst`].
#[cfg(not(any(windows, target_os = "android")))]
fn read_sysfs_mb(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse::<u64>().ok().map(|b| b / MB)
}

/// The driver's figure for this process's use of the GPU budget and the budget, MB, as
/// [`watch_use`] reads them (no test aid applied); `None` where the driver does not give this
/// process's use. For measuring aids (texture_swap_aid.rs).
pub(crate) fn driver_use_mb(device: Option<&RenderDevice>, adapter: Option<&RenderAdapterInfo>) -> Option<(u64, u64)> {
    let pci = adapter.map(|a| a.device_pci_bus_id.as_str());
    let v = read_vram(device, integrated(adapter), pci).ok()?;
    Some((v.used_mb?, v.budget_mb))
}

fn integrated(adapter: Option<&RenderAdapterInfo>) -> bool {
    adapter.is_some_and(|a| a.device_type == wgpu::DeviceType::IntegratedGpu)
}

/// Read the budgets, log them and set the keep limits.
fn read_budgets(mut commands: Commands, device: Option<Res<RenderDevice>>, adapter: Option<Res<RenderAdapterInfo>>, mut budget: ResMut<MemoryBudget>) {
    let ram = read_ram();
    let aid_ram = aid_mb("NVF_PLAY_TEST_RAM_MB");
    let total_ram = ram.map(|r| r.0);
    #[cfg(target_os = "android")]
    let total_ram = total_ram.or_else(read_total_ram_mb);
    let ram_mb = capped(total_ram, aid_ram);
    let vram = read_vram(device.as_deref(), integrated(adapter.as_deref()), adapter.as_deref().map(|a| a.device_pci_bus_id.as_str()));
    let aid_vram = aid_mb("NVF_PLAY_TEST_VRAM_MB");
    let vram_mb = match &vram {
        Ok(v) => capped(Some(v.budget_mb), aid_vram),
        Err(_) => aid_vram,
    };
    let source = match &vram {
        Ok(v) => match v.used_mb {
            Some(used) => format!("{}; this process uses {used} MB", v.source),
            None => format!("{}; this process's use not read", v.source),
        },
        Err(e) => format!("not read: {e}"),
    };
    let base = limits_for_machine(ram_mb, vram_mb, big_memory_cache_enabled());
    let ram_text = match (ram, ram_mb) {
        (Some((t, free)), Some(mb)) if mb < t => format!("RAM {mb} MB (test aid; the machine has {t} MB, {free} free)"),
        (Some((t, free)), _) => format!("RAM {t} MB ({free} free)"),
        (None, Some(mb)) if total_ram.is_some() => format!("RAM {mb} MB (available RAM not read)"),
        (None, Some(mb)) => format!("RAM {mb} MB (test aid; the machine's not read)"),
        (None, None) => "RAM not read".to_string(),
    };
    let vram_text = match (&vram, vram_mb) {
        (Ok(v), Some(mb)) if mb < v.budget_mb => format!("GPU budget {mb} MB (test aid; the device's {} MB, {source})", v.budget_mb),
        (_, Some(mb)) => format!("GPU budget {mb} MB ({source})"),
        (_, None) => format!("GPU budget {source}"),
    };
    let bound = texture_bound_for(vram_mb.or_else(|| shared_memory_mb(integrated(adapter.as_deref()), ram_mb)));
    let bound_text = bound.0.map_or("no byte bound on unused textures".to_string(), |b| format!("unused textures at most {} MB", b / MB));
    info!("memory budget: {ram_text}, {vram_text}; caches keep unused models and textures {:.0} s, at most {} per cache; {bound_text}", base.secs, base.max);
    if let Ok(v) = &vram {
        if let Some(detail) = &v.detail {
            info!("memory budget: {detail}");
        }
        // The device's own budget, not the test aid's: the next run's blocks follow it.
        if USE_GPU_PRESSURE || v.used_mb.is_some() {
            remember(v.budget_mb);
        }
    }
    if let Some((blocks, why)) = BLOCKS_AT_START.get() {
        let size = match blocks {
            Blocks::Large => "large (128 to 256 MB)",
            Blocks::Small => "small (8 to 64 MB)",
        };
        info!("memory budget: GPU memory is taken in {size} blocks: {why}");
    }
    let vram_use_mb = vram.as_ref().ok().and_then(|v| v.used_mb.map(|used| (used, vram_mb.unwrap_or(v.budget_mb))));
    let vram_capacity_mb = vram.as_ref().ok()
        .filter(|v| cfg!(target_os = "android") && v.used_mb.is_none())
        .map(|v| v.budget_mb);
    let ram_in_use = ram.map(|r| ram_share(r, aid_ram));
    *budget = MemoryBudget { vram_mb, vram_use_mb, vram_capacity_mb, ram_share: ram_in_use, aid_vram, aid_ram, base, pressed: false, told: false, vram_peak_mb: vram_use_mb.map_or(0, |u| u.0), ..default() };
    commands.insert_resource(base);
    commands.insert_resource(bound);
}

fn gpu_for_pressure(gpu: Option<(u64, u64)>, use_gpu_pressure: bool) -> Option<(u64, u64)> {
    gpu.filter(|_| use_gpu_pressure)
}

/// Use the same totals as the full report, without cloning names under the
/// allocator lock. Leave the original path for other backends and comparison.
fn block_usage(d: &wgpu::Device) -> Option<(u64, u64)> {
    static FAST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *FAST.get_or_init(|| crate::dev_aids::perf_switch("NVF_PRESS_FAST")) {
        // SAFETY: the guard keeps the hal device alive. Read-only, on the existing worker.
        let totals = unsafe { d.as_hal::<wgpu::hal::api::Vulkan>() }.map(|hal| hal.nvf_block_totals());
        if let Some(s) = totals {
            if press_log_on() {
                info!(
                    "memory blocks MiB: all {} {}/{}, local {} {}/{}, mapped local {}/{}, empty local {} {}, sparse local {} {}/{}",
                    s.blocks, s.filled / MB, s.held / MB, s.local_blocks, s.local_filled / MB, s.local_held / MB,
                    s.mapped_local_filled / MB, s.mapped_local_held / MB, s.empty_local, s.empty_local_bytes / MB,
                    s.sparse_local, s.sparse_local_filled / MB, s.sparse_local_held / MB
                );
            }
            return Some((s.filled / MB, s.held / MB));
        }
    }
    d.generate_allocator_report().map(|r| (r.total_allocated_bytes / MB, r.total_reserved_bytes / MB))
}

/// Every 2 s (every [`TRAVEL_CHECK_SECS`] while a travel's load is watched, and at once on
/// the frame after a travel): this process's use of the GPU budget (both read again: other
/// programs change the budget) and the machine's free RAM; press the caches near either.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn watch_use(
    real: Res<Time<Real>>,
    device: Option<Res<RenderDevice>>,
    adapter: Option<Res<RenderAdapterInfo>>,
    mut budget: ResMut<MemoryBudget>,
    mut limits: ResMut<KeepLimits>,
    (mut corner, mut commands, loading): (Option<ResMut<nvf_play::corner_messages::CornerMessages>>, Commands, Option<Res<nvf_play::loading::Loading>>),
    (streamer, mut trim): (Option<Res<crate::world::Streamer>>, Option<ResMut<nvf_assets::release::TravelTrim>>),
    (ledger, mut bound, mut ease): (Option<Res<nvf_assets::release::GpuLedger>>, Option<ResMut<nvf_assets::release::TextureByteBound>>, Option<ResMut<nvf_assets::release::EaseUnused>>),
    mut last: Local<f64>,
    mut look: Local<Option<bevy::tasks::Task<Option<(u64, u64)>>>>,
) {
    let now = real.elapsed_secs_f64();
    // Keep both paths on the worker. The full report copies every allocation name.
    if let Some(filled) = look.as_mut().and_then(bevy::tasks::futures::check_ready) {
        *look = None;
        (budget.filled_mb, budget.blocks_mb) = filled.unzip();
    }
    if *last == 0.0 {
        // Its own phase among the cache sweeps (`nvf_assets::release::sweep_tick`).
        *last = 1.2;
    }
    let every = if budget.travel.watching() { TRAVEL_CHECK_SECS } else { f64::from(nvf_assets::release::SWEEP_SECS) };
    if now - *last < every && !budget.travel.fresh() {
        return;
    }
    *last = now;
    // A loading screen's peak (the cells and pipelines coming in) does not count, unless
    // the travel's plan said its load would pass the press share (#7877).
    let loading_now = loading.as_deref().is_some_and(nvf_play::loading::Loading::active);
    let gpu = budget.vram_mb.and_then(|_| {
        let pci = adapter.as_deref().map(|a| a.device_pci_bus_id.as_str());
        read_vram(device.as_deref(), integrated(adapter.as_deref()), pci).ok()
    }).and_then(|v| v.used_mb.map(|used| (capped(Some(v.budget_mb), budget.aid_vram).unwrap_or(v.budget_mb), used)));
    let ram = read_ram();
    budget.vram_use_mb = gpu.map(|(b, used)| (used, b));
    if look.is_none() && (door_keep_on() || press_filled_on()) && gpu.is_some() {
        if let Some(d) = device.as_deref().map(|d| d.wgpu_device().clone()) {
            *look = Some(bevy::tasks::AsyncComputeTaskPool::get().spawn(async move { block_usage(&d) }));
        }
    }
    // A door's place is kept only while there is room: past the stop shares the load that
    // passed them drops what is not used, as it would have before it began.
    let kept = budget.door;
    budget.ease_door(streamer.as_deref().is_some_and(|s| s.interior.is_some()));
    if kept.is_some() && budget.door.is_none() && budget.travel.watching() {
        info!("memory budget: a door's load came near the budget ({:?} MB, {:?} MB filled): the place left is dropped after all", budget.vram_use_mb, budget.filled_mb);
        if let Some(t) = trim.as_mut() {
            t.request("a door's load came near the GPU budget".to_string());
        }
    }
    let tight_travel = budget.travel.tight();
    if let Some(end) = budget.travel.check(now, gpu.map(|(_, used)| used), loading_now) {
        let b = gpu.map_or(budget.vram_mb.unwrap_or(0), |(b, _)| b);
        let held = gpu.map_or("?".to_string(), |(_, used)| used.to_string());
        info!(
            "memory budget: after a travel this process holds {held} of {b} MB; the load's peak was {} MB ({:.0} %), {} MB over the {} MB held at the travel; the most a travel's load added this run: {} MB",
            end.peak_mb,
            end.peak_mb as f64 / b.max(1) as f64 * 100.0,
            end.growth_mb,
            end.used_at_travel_mb,
            end.most_growth_mb
        );
    }
    budget.ram_share = ram.map(|r| ram_share(r, budget.aid_ram));
    let mut shares = Vec::new();
    if let Some((_, used)) = gpu {
        budget.vram_peak_mb = budget.vram_peak_mb.max(used);
    }
    if let Some((b, used)) = gpu_for_pressure(gpu, USE_GPU_PRESSURE) {
        let share = used as f64 / b.max(1) as f64;
        let filled = budget.filled_now().filter(|_| press_filled_on());
        shares.push((pressure_share(used, b, filled), GPU_PRESSURE));
        budget.by_fill = share > GPU_PRESSURE.0;
        // A model kept holds its textures, which are then in use to the texture sweep: on a
        // replay 1,537 models were kept with 7 MB of textures unused.
        // They go only for what the unused textures do not cover. The place a door left is
        // wanted again: its own limits and stop shares hold it ([`MemoryBudget::ease_door`]).
        let idle = ledger.as_deref().map_or(0, |l| l.textures_idle / MB);
        let by_fill = filled.filter(|_| budget.by_fill && budget.door.is_none());
        let easing = by_fill.is_some_and(|f| f > fill_target(used, b) + idle);
        if let Some(ease) = ease.as_mut() {
            let recent_secs = if easing && recent_on() { recent_secs(used, b, by_fill) } else { 0 };
            ease.set_if_neq(nvf_assets::release::EaseUnused { models: easing, recent_secs, textures: by_fill.map(|_| IDLE_STEP_MB * MB) });
        }
        if let Some(bound) = bound.as_mut() {
            let whole = texture_bound_for(budget.vram_mb);
            let now = match (whole.0, idle_room(used, b, by_fill, idle)) {
                (Some(w), Some(mb)) => nvf_assets::release::TextureByteBound(Some(w.min(mb * MB))),
                _ => whole,
            };
            bound.set_if_neq(now);
            if press_log_on() {
                info!(
                    "memory budget look: held {used} of {b} MB, filled {:?} of {:?} MB of blocks, unused textures {idle} MB, their bound {:?} MB, pressed {}, models let go {easing}",
                    budget.filled_mb,
                    budget.blocks_mb,
                    now.0.map(|n| n / MB),
                    budget.pressed
                );
            }
        }
        if share > TELL_SHARE && !budget.told {
            budget.told = true;
            warn!("memory budget: the GPU memory is almost full (this process holds {used} of {b} MB); the player is told once");
            commands.queue(|world: &mut World| say_held(world, "almost full"));
            if let Some(c) = corner.as_mut() {
                c.push(TELL_TEXT.to_string().into());
            }
        }
        if let Some((step, before)) = budget.shed_before.take() {
            info!("memory budget: after {} this process holds {used} of {b} MB (it held {before} MB)", step.what());
        }
        budget.over_checks = if share > SHED_SHARE && (!loading_now || tight_travel) { budget.over_checks + 1 } else { 0 };
        if budget.over_checks >= SHED_AFTER_CHECKS && budget.shed_at.is_none_or(|t| now - t >= SHED_WAIT_SECS) {
            budget.shed_at = Some(now);
            commands.queue(move |world: &mut World| {
                let Some(step) = shed_one(world) else { return };
                warn!("memory budget: over {:.0} % of the GPU budget ({used} of {b} MB) at {SHED_AFTER_CHECKS} checks in a row: {} to give memory back", SHED_SHARE * 100.0, step.what());
                let mut m = world.resource_mut::<MemoryBudget>();
                m.shed.push(step);
                m.shed_before = Some((step, used));
                if let Some(mut c) = world.get_resource_mut::<nvf_play::corner_messages::CornerMessages>() {
                    c.push(format!("Graphics memory is full: {}.", step.what()).into());
                }
            });
        }
    }
    if let Some(r) = ram {
        shares.push((ram_share(r, budget.aid_ram), RAM_PRESSURE));
    }
    // A tight travel's load keeps the caches pressed until its watch ends (`at_travel`).
    let now_pressed = (budget.travel.tight() && budget.door.is_none()) || pressed(budget.pressed, &shares);
    let same = now_pressed == budget.pressed;
    budget.pressed = now_pressed;
    let limits_now = budget.limits_now();
    if *limits != limits_now {
        *limits = limits_now;
    }
    if same {
        return;
    }
    let gpu_text = gpu.map_or("?".to_string(), |(b, used)| format!("{used} of {b} MB, {} MB of it filled", budget.filled_mb.map_or("?".to_string(), |f| f.to_string())));
    let ram_text = ram.map_or("?".to_string(), |r| format!("{:.0} % in use", ram_share(r, budget.aid_ram) * 100.0));
    info!(
        "memory budget: {} (GPU: this process uses {gpu_text}; RAM: {ram_text}); caches keep unused {:.0} s, at most {} per cache",
        if now_pressed { "near a budget, caches pressed" } else { "back under the budgets" },
        limits.secs,
        limits.max
    );
    if now_pressed {
        commands.queue(|world: &mut World| say_held(world, "caches pressed"));
    }
}

/// `memory budget: held when <why>: ...`: what is resident as a budget is neared, so a
/// crash report tells what a travel left behind (#5439): the main world's images and their
/// GPU bytes, its meshes, the cells drawn (and dying or still spawning) and the distant
/// land; then, on a line of its own, the texture cache's bytes by the GPU ledger.
fn say_held(world: &mut World, why: &str) {
    let (images, image_bytes) = world.get_resource::<Assets<Image>>().map_or((0, 0), |a| (a.len(), a.iter().map(|(_, i)| nvf_assets::release::image_bytes(i)).sum::<u64>()));
    let meshes = world.get_resource::<Assets<Mesh>>().map_or(0, |a| a.len());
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
    info!("memory budget: held when {why}: {images} images ({:.0} MB), {meshes} meshes; {cells}; {land}", image_bytes as f64 / (1024.0 * 1024.0));
    // The engine's own count beside the driver's (measurement only; `GpuLedger`).
    if let Some(l) = world.get_resource::<nvf_assets::release::GpuLedger>() {
        info!("memory budget: the engine's own count when {why}: {}", l.text());
    }
}

/// At the exit: the most of the GPU budget the run held.
fn say_peak(mut exit: MessageReader<AppExit>, budget: Res<MemoryBudget>) {
    if exit.read().next().is_none() {
        return;
    }
    if let Some((_, b)) = budget.vram_use_mb {
        info!("memory budget: this process held at most {} of the {b} MB GPU budget in this run", budget.vram_peak_mb);
    }
}

#[cfg(test)]
mod tests {
    /// #2754: small blocks under 6 GB of budget and on a first run; the variable wins.
    #[test]
    fn the_allocators_blocks_follow_the_remembered_budget() {
        use super::{hints_for, parse_remembered, Blocks};
        assert_eq!(hints_for(Some(1819), None), Blocks::Small);
        assert_eq!(hints_for(Some(3600), None), Blocks::Small);
        assert_eq!(hints_for(Some(7300), None), Blocks::Large);
        assert_eq!(hints_for(None, None), Blocks::Small, "a first run");
        assert_eq!(hints_for(Some(1819), Some("large")), Blocks::Large);
        assert_eq!(hints_for(Some(7300), Some(" small ")), Blocks::Small);
        assert_eq!(hints_for(Some(7300), Some("other")), Blocks::Large);
        assert_eq!(parse_remembered("1819\n"), Some(1819));
        assert_eq!(parse_remembered("0"), None);
        assert_eq!(parse_remembered("lots"), None);
    }

    use super::*;

    #[test]
    fn keep_limits_scale_with_the_smaller_budget_share() {
        let full = KeepLimits::default();
        assert_eq!(limits_for(Some(48 * 1024), Some(12 * 1024)), full, "the owner's machine");
        assert_eq!(limits_for(None, None), full, "nothing read: as before");
        assert_eq!(limits_for(Some(8 * 1024), None), KeepLimits { secs: 150.0, max: 1024 }, "8 GB of RAM: half");
        assert_eq!(limits_for(Some(32 * 1024), Some(4 * 1024)), KeepLimits { secs: 150.0, max: 1024 }, "a 4 GB card: half");
        assert_eq!(limits_for(Some(8 * 1024), Some(2 * 1024)), KeepLimits { secs: 75.0, max: 512 }, "the smaller share");
        assert_eq!(limits_for(Some(1024), Some(256)), MIN_LIMITS, "never under the least");
        assert_eq!(limits_for_machine(Some(32 * 1024), Some(9 * 1024), true), BIG_LIMITS, "32 GB RAM + >=8 GB VRAM uses big cache tier");
        assert_eq!(limits_for_machine(Some(32 * 1024), Some(9 * 1024), false), full, "NVF_BIG_MEMORY_CACHE=0 keeps default");
        assert_eq!(limits_for_machine(Some(16 * 1024), Some(12 * 1024), true), full, "16 GB RAM stays on default tier");
    }

    /// The Linux RAM read: `/proc/meminfo`'s two lines, kB as MB; another key that starts the
    /// same way, or a missing line, does not fool it.
    #[test]
    fn meminfo_gives_the_ram_and_what_of_it_is_available() {
        let sample = "MemTotal:       32143116 kB\nMemFree:         1234567 kB\n\
                      MemAvailable:   20000000 kB\nCached:           800000 kB\n";
        assert_eq!(meminfo_ram(sample), Some((32143116 / 1024, 20000000 / 1024)));
        let total_only = "MemTotal:       32143116 kB\n";
        assert_eq!(meminfo_mb(total_only, "MemTotal:"), Some(32143116 / 1024));
        assert_eq!(meminfo_ram(total_only), None, "total alone does not yield pressure");
        assert_eq!(meminfo_ram(""), None);
        // MemFree is not MemAvailable: "Mem" alone must not match.
        assert_eq!(meminfo_ram("MemFree: 100 kB\nMemTotal: 200 kB\n"), None);
    }

    /// The per-process VRAM read: amdgpu's fdinfo line in KiB as MB, and nothing else.
    #[cfg(not(windows))]
    #[test]
    fn fdinfo_vram_is_read_in_mb() {
        let sample = "pos:\t0\nflags:\t02100002\ndrm-client-id:\t2771\ndrm-memory-vram: \t607296 KiB\n\
                      drm-memory-gtt: \t1340812 KiB\n";
        assert_eq!(fdinfo_vram_mb(sample), Some(593));
        assert_eq!(fdinfo_vram_mb("drm-memory-gtt: 1 KiB\n"), None, "GTT is not VRAM");
        assert_eq!(fdinfo_vram_mb("drm-memory-vram: \n"), None);
    }

    /// A `dup()`ed descriptor and its original are one client and count once; two clients add
    /// up; a text without a client id still counts.
    #[cfg(not(windows))]
    #[test]
    fn fdinfo_vram_counts_a_shared_client_once() {
        let one = "drm-client-id:\t2771\ndrm-memory-vram: \t607296 KiB\n";
        let same = "drm-client-id:\t2771\ndrm-memory-vram: \t607296 KiB\n";
        let other = "drm-client-id:\t2772\ndrm-memory-vram: \t1024 KiB\n";
        assert_eq!(vram_by_client([one, same]), Some(593), "one client, counted once");
        assert_eq!(vram_by_client([one, other]), Some(594), "two clients add up");
        assert_eq!(vram_by_client(["drm-memory-vram: \t2048 KiB\n"]), Some(2), "no client id: counts alone");
        assert_eq!(vram_by_client(["drm-memory-gtt: 1 KiB\n"]), None, "no VRAM line: none");
    }

    #[test]
    fn memory_is_given_back_shadows_first_then_lamps_then_samples_to_off() {
        use bevy::render::view::Msaa;
        assert_eq!(next_shed(4096, 2, Some(Msaa::Sample8)), Some(Shed::Shadows));
        // #8276: ALCS steps down before the samples, Quality to Performance to off.
        assert_eq!(next_shed(2048, 2, Some(Msaa::Sample8)), Some(Shed::LampsQuality));
        assert_eq!(next_shed(2048, 1, Some(Msaa::Sample8)), Some(Shed::LampsPerformance));
        assert_eq!(next_shed(2048, 1, None), Some(Shed::LampsPerformance), "with an upscaler ALCS is still a step");
        assert_eq!(next_shed(2048, 0, Some(Msaa::Sample8)), Some(Shed::Msaa8));
        assert_eq!(next_shed(2048, 0, Some(Msaa::Sample4)), Some(Shed::Msaa4));
        // The last multisampling step is off, not 2x: a device need not support a 2x count
        // (#7298), so the ladder's step lands on Msaa::Off in shed_one and stops here.
        assert_eq!(next_shed(2048, 0, Some(Msaa::Sample2)), None);
        assert_eq!(next_shed(2048, 0, None), None, "samples not drawn: nothing to give back");
        assert_eq!(next_shed(4096, 0, None), Some(Shed::Shadows));
        assert_eq!(Shed::LampsQuality.what(), "ALCS lowered to Performance");
        // Shed::Msaa4 describes dropping 4x to off (what() reads "lowered to off").
        assert_eq!(Shed::Msaa4.what(), "anti-aliasing lowered to off");
    }

    #[test]
    fn caches_are_pressed_near_a_budget_and_let_go_well_under() {
        assert!(!pressed(false, &[]));
        assert!(pressed(false, &[(0.5, GPU_PRESSURE), (0.9, GPU_PRESSURE)]), "one budget over 85 %");
        assert!(pressed(true, &[(0.8, GPU_PRESSURE), (0.2, RAM_PRESSURE)]), "between: stays pressed");
        assert!(!pressed(false, &[(0.8, GPU_PRESSURE)]), "between: stays let go");
        assert!(!pressed(true, &[(0.7, GPU_PRESSURE), (0.74, RAM_PRESSURE)]), "every budget under its let-go share");
        assert!(!pressed(false, &[(0.88, RAM_PRESSURE)]), "RAM 88 % in use: not yet");
        assert!(pressed(false, &[(0.92, RAM_PRESSURE)]), "under 10 % of the RAM free");
    }

    /// The GPU budget is the device-local heaps' only, and the use compared with it is
    /// those heaps' too; an integrated GPU, or none device-local, has none.
    #[test]
    fn the_gpu_budget_is_the_device_local_heaps() {
        const G: u64 = 1 << 30;
        // A discrete card: 12 GB of its own, 32 GB of the machine's seen through it.
        let discrete = [Heap { device_local: true, budget: 11 * G, usage: 3 * G }, Heap { device_local: false, budget: 30 * G, usage: 5 * G }];
        assert_eq!(device_local(&discrete, false), Some((11 * G, 3 * G)), "the host heap's use does not count against the card");
        // A card with a second, small device-local heap (the host-visible BAR window).
        let bar = [Heap { device_local: true, budget: 7 * G, usage: G }, Heap { device_local: true, budget: G / 4, usage: G / 8 }, Heap { device_local: false, budget: 16 * G, usage: G }];
        assert_eq!(device_local(&bar, false), Some((7 * G + G / 4, G + G / 8)));
        // An APU: a 512 MB carve-out marked device-local, the rest in the RAM's heap.
        let apu = [Heap { device_local: true, budget: G / 2, usage: G / 2 }, Heap { device_local: false, budget: 14 * G, usage: 2 * G }];
        assert_eq!(device_local(&apu, true), None, "an integrated GPU: the RAM check covers it");
        // No device-local budget reported.
        assert_eq!(device_local(&[Heap { device_local: false, budget: 8 * G, usage: G }], false), None);
        assert_eq!(device_local(&[], false), None, "no extension: no heaps");
    }

    #[test]
    fn android_reads_unified_device_local_heaps_and_preserves_desktop_integrated_policy() {
        let heaps = [
            Heap { device_local: true, budget: 2048 * MB, usage: 1024 * MB },
            Heap { device_local: true, budget: 128 * MB, usage: 64 * MB },
            Heap { device_local: false, budget: 8192 * MB, usage: 4096 * MB },
        ];
        let estimate = android_vram(&heaps, true).unwrap();
        assert_eq!((estimate.budget_mb, estimate.used_mb), (2176, Some(1088)));
        let capacity = android_vram(&heaps, false).unwrap();
        assert_eq!((capacity.budget_mb, capacity.used_mb), (2176, None));
        assert!(android_vram(&heaps[2..], true).is_none());
        assert!(android_vram(&heaps[2..], false).is_none());
        assert_eq!(device_local(&heaps, true), None);
    }

    #[test]
    fn android_unified_heap_telemetry_does_not_drive_cache_or_graphics_pressure() {
        let gpu = android_vram(&[Heap { device_local: true, budget: 1024 * MB, usage: 1000 * MB }], true).unwrap();
        let gpu = gpu.used_mb.map(|used| (gpu.budget_mb, used));
        assert_eq!(gpu, Some((1024, 1000)));
        assert_eq!(gpu_for_pressure(gpu, true), gpu);
        assert_eq!(gpu_for_pressure(gpu, false), None);
        assert!(!pressed(false, &[(ram_share((8000, 1000), None), RAM_PRESSURE)]));
        assert!(pressed(false, &[(ram_share((8000, 700), None), RAM_PRESSURE)]));
    }

    #[test]
    fn the_ram_aid_takes_ram_away_from_whats_free() {
        // 48 GB, 32 GB free: 33 % in use.
        assert!((ram_share((48_000, 32_000), None) - 1.0 / 3.0).abs() < 1e-9);
        // Capped at 6 GB: the 16 GB in use leave nothing free.
        assert_eq!(ram_share((48_000, 32_000), Some(6_000)), 1.0);
        // Capped at 24 GB: 8 of them free.
        assert!((ram_share((48_000, 32_000), Some(24_000)) - (1.0 - 8.0 / 24.0)).abs() < 1e-9);
    }

    #[test]
    fn a_test_aid_only_lowers_what_was_read() {
        assert_eq!(capped(Some(12000), Some(2048)), Some(2048));
        assert_eq!(capped(Some(1000), Some(2048)), Some(1000));
        assert_eq!(capped(None, Some(2048)), Some(2048));
        assert_eq!(capped(Some(12000), None), Some(12000));
    }

    /// #5439, #7877: a travel's plan takes the load as adding what is held until a travel
    /// is measured, then the most one added; it is tight past the press share of the
    /// budget, and there is none without a reading. The test aid's cap is the budget the
    /// reading carries (`watch_use`).
    #[test]
    fn a_travel_plans_for_the_peak_of_its_load() {
        assert_eq!(travel_plan(None, Some(4000)), None, "no reading: no plan");
        let p = travel_plan(Some((2000, 6000)), None).unwrap();
        assert_eq!((p.growth_mb, p.peak_mb(), p.measured), (2000, 4000, false), "nothing measured: the load adds what is held");
        assert!(!p.tight(), "two thirds at the peak: room");
        assert!(travel_plan(Some((3000, 6000)), None).unwrap().tight(), "half held: the peak is the whole budget");
        assert!(!travel_plan(Some((2550, 6000)), None).unwrap().tight(), "85 % at the peak exactly: not over");
        assert!(travel_plan(Some((2600, 6000)), None).unwrap().tight());
        // The RX 9070 XT of #7877: a 15.4 GB budget, 4 GB held, a worldspace travel that
        // added 10 GB before: tight, where #5439's half-the-budget rule did nothing.
        let p = travel_plan(Some((4000, 15_400)), Some(10_000)).unwrap();
        assert_eq!((p.growth_mb, p.peak_mb(), p.measured), (10_000, 14_000, true));
        assert!(p.tight());
        assert!(!travel_plan(Some((4000, 15_400)), None).unwrap().tight(), "the same without the measured travel");
        // A travel that added less than is held does not lower the plan.
        assert_eq!(travel_plan(Some((3000, 12_000)), Some(500)).unwrap().growth_mb, 3000);
        assert!(travel_plan(Some((3000, capped(Some(12_000), Some(4096)).unwrap())), None).unwrap().tight(), "the same use under a 4 GB test cap");
        assert_eq!(
            travel_plan(Some((4000, 15_400)), Some(10_000)).unwrap().text(),
            "this process holds 4000 of 15400 MB of the GPU budget; the load may add 10000 MB (the most a travel's load added this run), up to 14000 MB, 91 % of the budget"
        );
    }

    /// #7877: a tight travel presses the caches and asks for a trim before the load; a
    /// travel with room or with no reading changes nothing; both readings start a watch.
    #[test]
    fn a_tight_travel_presses_and_trims_before_the_load() {
        let mut trim = nvf_assets::release::TravelTrim::default();
        let mut limits = KeepLimits::default();
        let mut room = MemoryBudget { vram_use_mb: Some((3000, 12_000)), ..default() };
        at_travel(Some(&mut room), Some(&mut trim), Some(&mut limits), false);
        assert!(!trim.busy() && !room.pressed && limits == KeepLimits::default(), "room: nothing let go");
        assert!(room.travel.watching() && !room.travel.tight(), "but the load is watched");
        let mut unread = MemoryBudget::default();
        at_travel(Some(&mut unread), Some(&mut trim), Some(&mut limits), false);
        assert!(!trim.busy() && !unread.travel.watching(), "no reading: nothing");
        let mut tight = MemoryBudget { vram_use_mb: Some((4000, 6000)), ..default() };
        at_travel(Some(&mut tight), Some(&mut trim), Some(&mut limits), false);
        assert!(trim.busy(), "tight: a trim asked");
        assert!(tight.pressed && limits == PRESSED, "and the caches pressed before the load");
        assert!(tight.travel.tight() && tight.travel.fresh(), "the watch's first check is due at once");
        // Measured: the room case's 3 GB held with a 10 GB load before is tight now.
        let mut trim = nvf_assets::release::TravelTrim::default();
        room.travel.most_growth_mb = Some(10_000);
        at_travel(Some(&mut room), Some(&mut trim), None, false);
        assert!(trim.busy() && room.pressed);
    }

    /// Blocks held past the press share, as after ten minutes of play: what is filled decides,
    /// while they have room; nearer the budget's end it takes more room, and then none helps.
    #[test]
    fn empty_blocks_do_not_keep_the_caches_pressed() {
        let now = |was: bool, used: u64, filled: Option<u64>| pressed(was, &[(pressure_share(used, 11_087, filled), GPU_PRESSURE)]);
        assert!(!now(true, 9472, Some(6836)), "the session of 2026-12-19: let go");
        assert!(now(true, 9472, None) && now(false, 9472, None), "not looked yet: as before");
        assert!(now(true, 9472, Some(7400)) && !now(false, 9472, Some(7400)), "between: stays as it was");
        assert!(now(false, 9472, Some(8000)), "no room in the blocks");
        assert!(now(false, 10_300, Some(8600)), "filled over the share");
        assert!(now(true, 10_300, Some(7300)) && !now(true, 10_300, Some(7100)), "over 92 % held");
        assert!(now(false, 10_300, Some(7300)), "over 92 % held: twice the room");
        assert!(now(true, 10_600, Some(3000)), "almost full");
        assert_eq!(pressure_share(8000, 11_087, Some(2000)), 8000.0 / 11_087.0, "under the press share: what is held");
    }

    #[test]
    fn returning_an_empty_block_does_not_prevent_recovery() {
        let now = |was: bool, used: u64, b: u64, f: Option<u64>| pressed(was, &[(pressure_share(used, b, f), GPU_PRESSURE)]);
        assert!(now(false, 9450, 11_087, Some(8537)));
        // Same drop in live bytes, either with the empty block still
        // held or after giving it back. Neither should stay pressed.
        assert!(!now(true, 9450, 11_087, Some(5914)));
        assert!(!now(true, 9194, 11_087, Some(5914)));
        assert!(!now(true, 9450, 11_120, Some(5914)));
        assert!(now(true, 9194, 11_087, Some(7500)));
        assert!(now(true, 9194, 11_087, None));
        assert!(!now(false, 9194, 11_087, Some(8150)));
        assert!(pressed(true, &[(pressure_share(9194, 11_087, Some(5914)), GPU_PRESSURE), (0.85, RAM_PRESSURE)]));
    }

    #[test]
    fn recent_models_lose_protection_before_an_emergency() {
        assert_eq!(recent_secs(9450, 11_087, None), 0);
        for (used, b) in [(9450, 11_087), (10_300, 11_087), (7040, 8192), (5300, 6144)] {
            let presses = (0..=used).find(|&f| pressure_share(used, b, Some(f)) > GPU_PRESSURE.0).unwrap();
            assert_eq!(recent_secs(used, b, Some(presses - 96 - 1)), 90);
            assert_eq!(recent_secs(used, b, Some(presses - 96)), 0);
        }
    }

    /// The unused models start to go before the caches are pressed, on any card: 9450 of
    /// 11087 MB held, nearer the end, and on 8 and 6 GB.
    #[test]
    fn models_ease_before_the_caches_are_pressed() {
        for (used, b) in [(9450, 11_087), (10_300, 11_087), (7040, 8192), (5300, 6144)] {
            let t = fill_target(used, b);
            for f in [t, t + 200] {
                assert!(pressure_share(used, b, Some(f)) < GPU_PRESSURE.0, "{f} of {used} of {b}");
            }
        }
    }

    /// What is held outside the blocks counts as filled, at a door too.
    #[test]
    fn memory_outside_the_blocks_has_no_room_in_it() {
        let b = |blocks_mb| MemoryBudget { vram_use_mb: Some((9472, 11_087)), filled_mb: Some(6400), blocks_mb, ..default() };
        assert_eq!(b(Some(9472)).filled_now(), Some(6400));
        assert_eq!(b(Some(6700)).filled_now(), Some(9172));
        assert_eq!(b(None).filled_now(), Some(6400));
        assert!(door_room(9472, 11_087, 6400) && !door_room(9472, 11_087, 9172));
    }

    /// Wider read-ahead stays off while only what is filled lets the caches go.
    #[test]
    fn caches_let_go_by_what_is_filled_read_no_further_ahead() {
        let b = |by_fill| MemoryBudget { base: BIG_LIMITS, by_fill, ..default() };
        assert!(b(false).wide_cache_ready() && !b(true).wide_cache_ready());
    }

    /// The room for unused textures ends short of the fill that presses the caches.
    #[test]
    fn unused_textures_fill_only_the_room_left() {
        assert_eq!(idle_room(8000, 11_087, Some(7000), 500), None, "under the press share: the whole bound");
        assert_eq!(idle_room(9472, 11_087, None, 0), None);
        assert_eq!(idle_room(9472, 11_087, Some(6000), 0), Some(1470));
        assert_eq!(idle_room(9472, 11_087, Some(7000), 1000), Some(1470), "what they hold now is not counted twice");
        assert_eq!(idle_room(9472, 11_087, Some(8200), 40), Some(0), "full: none");
        assert_eq!(idle_room(9472, 11_087, Some(8200), 1000), Some(936), "a step at a time");
        assert_eq!(idle_room(9472, 11_087, Some(7500), 1000), Some(970), "and no further than needed");
        for used in [9430, 9472, 10_000, 10_300] {
            let filled = 5000 + idle_room(used, 11_087, Some(5000), 0).unwrap();
            assert!(!pressed(false, &[(pressure_share(used, 11_087, Some(filled)), GPU_PRESSURE)]), "{used} held, {filled} filled");
        }
    }

    /// A door with room in the blocks already held keeps the place left, pressed or not; a
    /// travel farther, a look not taken yet and a full card let it go first as before.
    #[test]
    fn a_door_keeps_the_place_left_while_the_blocks_have_room() {
        let go = |used: u64, filled: Option<u64>, near: bool| {
            let mut trim = nvf_assets::release::TravelTrim::default();
            let mut limits = PRESSED;
            let mut b = MemoryBudget { vram_use_mb: Some((used, 10_700)), filled_mb: filled, pressed: true, ..default() };
            at_travel(Some(&mut b), Some(&mut trim), Some(&mut limits), near);
            assert!(b.travel.watching() && b.travel.tight(), "the load is watched as closely either way");
            (trim.busy(), limits)
        };
        assert_eq!(go(9300, Some(6000), true), (false, DOOR_KEEP), "an hour in: 3 GB of the blocks empty");
        assert_eq!(go(9300, Some(6000), false), (true, PRESSED), "a fast travel");
        assert_eq!(go(9300, None, true), (true, PRESSED), "not looked yet");
        assert_eq!(go(9300, Some(8000), true), (true, PRESSED), "little room");
        assert_eq!(go(6000, Some(5800), true), (false, DOOR_KEEP), "full blocks, room for more");
    }

    /// Which travels stay at the place left.
    #[test]
    fn a_door_and_the_way_back_stay_near() {
        let mut b = MemoryBudget::default();
        assert!(!b.stays_near(1, Some((0, 0))), "never outdoors yet");
        b.leaving(1, Some((-10, -16)));
        assert!(b.stays_near(1, None), "into a house");
        b.leaving(1, None);
        assert!(b.stays_near(1, Some((-9, -16))) && b.stays_near(1, Some((-7, -13))), "out again");
        assert!(!b.stays_near(1, Some((-6, -16))) && !b.stays_near(2, Some((-10, -16))), "far off, another worldspace");
    }

    /// Indoors all of it is kept; outdoors less at each check after the load's watch, down to
    /// the pressed limits; a load too near the budget ends it at once.
    #[test]
    fn what_a_door_left_goes_a_little_at_a_time() {
        let mut b = MemoryBudget { vram_use_mb: Some((9300, 10_700)), filled_mb: Some(7000), pressed: true, door: Some(DOOR_KEEP.max), ..default() };
        b.ease_door(true);
        assert_eq!(b.limits_now(), DOOR_KEEP);
        let mut seen = Vec::new();
        while b.door.is_some() {
            b.ease_door(false);
            seen.push(b.limits_now().max);
        }
        assert_eq!((seen[0], seen[1]), (1024, 960));
        assert!(seen.windows(2).all(|w| w[0] > w[1] && w[0] - w[1] <= 64), "{seen:?}");
        assert_eq!(b.limits_now(), PRESSED);
        for full in [(9300, Some(8500)), (9900, Some(7000)), (9300, None)] {
            let mut b = MemoryBudget { vram_use_mb: Some((full.0, 10_700)), filled_mb: full.1, pressed: true, door: Some(DOOR_KEEP.max), ..default() };
            b.ease_door(true);
            assert_eq!(b.limits_now(), PRESSED, "{full:?}");
        }
    }

    /// #7877: the watch keeps the load's peak through the loading screen and at least
    /// [`TRAVEL_WATCH_SECS`], then says what the load added and keeps the most.
    #[test]
    fn a_travels_watch_keeps_the_peak_and_the_most_a_load_added() {
        let mut w = TravelWatch::default();
        assert_eq!(w.check(0.0, Some(1000), false), None, "nothing watched");
        w.start(3000, true);
        assert!(w.watching() && w.tight() && w.fresh());
        assert_eq!(w.check(100.0, Some(2800), true), None, "the trim lowered the use");
        assert!(!w.fresh());
        assert_eq!(w.check(101.0, None, true), None, "a check with no reading");
        assert_eq!(w.check(103.0, Some(5600), true), None, "the load's peak");
        assert_eq!(w.check(115.0, Some(5200), true), None, "the screen still up: watched on");
        assert_eq!(w.check(115.5, Some(5000), false), Some(TravelEnded { used_at_travel_mb: 3000, peak_mb: 5600, growth_mb: 2600, most_growth_mb: 2600 }));
        assert!(!w.watching() && !w.tight());
        assert_eq!(w.most_growth_mb, Some(2600));
        // A smaller travel keeps the most; a screen down early waits for the least time.
        w.start(5000, false);
        assert_eq!(w.check(200.0, Some(5100), false), None);
        assert_eq!(w.check(209.5, Some(5300), false), None, "under the least watch");
        assert_eq!(w.check(210.0, Some(5200), false).map(|e| (e.growth_mb, e.most_growth_mb)), Some((300, 2600)));
        // The use falling below the travel's (the trim, the allocator giving blocks back)
        // adds nothing.
        w.start(4000, false);
        w.check(300.0, Some(3500), false);
        assert_eq!(w.check(310.0, Some(3600), false).map(|e| e.growth_mb), Some(0));
        // A travel while one is watched starts over from the new one.
        w.start(1000, true);
        w.check(400.0, Some(1500), true);
        w.start(1200, false);
        assert!(!w.tight() && w.fresh());
        w.check(401.0, Some(1300), false);
        assert_eq!(w.check(411.0, None, false).map(|e| (e.used_at_travel_mb, e.peak_mb)), Some((1200, 1300)));
    }

    /// T2.1: the byte bound on unused textures is a quarter of a known GPU budget, and
    /// none without one.
    #[test]
    fn the_texture_byte_bound_follows_a_known_gpu_budget_only() {
        use nvf_assets::release::TextureByteBound;
        assert_eq!(texture_bound_for(None), TextureByteBound(None), "no budget: no bound");
        assert_eq!(texture_bound_for(Some(0)), TextureByteBound(None));
        assert_eq!(texture_bound_for(Some(8 * 1024)), TextureByteBound(Some(2 * 1024 * MB)));
        assert_eq!(texture_bound_for(Some(512)), TextureByteBound(Some(128 * MB)), "the test aid's 512 MB cap");
        assert_eq!(TextureByteBound::default(), TextureByteBound(None), "off unless the budget sets it");
    }

    /// #9620: an integrated GPU's bound follows half the RAM (7 GB: 896 MB of unused
    /// textures); a card of its own whose budget is not read has none, as before.
    #[test]
    fn an_integrated_gpu_bounds_unused_textures_by_the_ram() {
        assert_eq!(texture_bound_for(shared_memory_mb(true, Some(7 * 1024))).0, Some(896 * MB));
        assert_eq!(shared_memory_mb(true, None), None);
        assert_eq!(shared_memory_mb(false, Some(7 * 1024)), None);
    }

    /// macOS: the machine's RAM reads, and what is free is part of the total.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reads_the_machines_ram() {
        let (total, free) = read_ram().expect("hw.memsize and kern.memorystatus_level");
        assert!(total >= 1024, "at least 1 GB: {total} MB");
        assert!(free <= total, "{free} of {total} MB");
        assert_eq!(sysctl_number::<u32>(c"no.such.sysctl"), None);
        assert_eq!(sysctl_number::<u32>(c"hw.memsize"), None, "an 8-byte value is not read as 4");
    }
}
