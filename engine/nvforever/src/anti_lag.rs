//! Latency reduction: AMD Anti-Lag through Vulkan (`VK_AMD_anti_lag`, #1778). The driver keeps
//! the CPU from preparing frames ahead of the GPU, which is meant to bring input to the screen
//! sooner [hypothesis: not yet measured on an AMD GPU]. Off by default: Settings > Graphics >
//! Latency reduction, or `--latency-reduction`.
//!
//! The switch, the frame indices and the points in the frame are here; on NVIDIA GPUs the same
//! switch drives the driver's low latency mode instead (`VK_NV_low_latency2`,
//! `nv_low_latency.rs`), from the same points. A device has one of the two or neither.
//!
//! - **The extension.** Bevy creates the Vulkan device. With its `raw_vulkan_init` feature, a
//!   callback ([`AntiLagInitPlugin`]) adds `VK_AMD_anti_lag` and turns its `antiLag` feature on
//!   when the GPU's driver offers both [documented: Vulkan registry `vk.xml`, extension 477].
//!   AMD's drivers offer it: Windows Adrenalin 24.9.1 or later, Linux Mesa RADV 26.3 or later
//!   [documented: GPUOpen's Anti-Lag 2 page; Mesa 26.3]. Elsewhere the settings row is dimmed
//!   and the log says so, once.
//! - **The calls.** `vkAntiLagUpdateAMD` goes "immediately before input to the application is
//!   processed", where it may block to pace the CPU, and again "before `QueuePresent`" with the
//!   same frame index [documented: Khronos `proposals/VK_AMD_anti_lag.adoc`].
//!   - Input: after the main schedule, each update runs the sub-apps' extract. With pipelined
//!     rendering (the game keeps it), `RenderExtractApp`'s extract waits for the render thread,
//!     hands it the frame just simulated, and only then does winit deliver the next frame's
//!     input [documented: bevy_app 0.20.1 `sub_app.rs` `SubApps::update`; bevy_render 0.20.1
//!     `pipelined_rendering.rs`, `renderer_extract` and the frame diagram]. So the call wraps
//!     that extract and goes right after the hand-off, with the next frame's index: a wait in
//!     it falls before the next input, not inside the frame just handed over. The frame cap's
//!     wait goes in the same place, just before it (`frame_pace::after_hand_off`). Without
//!     pipelined rendering (no `RenderExtractApp`) both fall back to the end of `Last`, the
//!     call after the cap (`frame_pace::cap_rate`), so before the frame just simulated is
//!     extracted and drawn.
//!   - Present: Bevy's renderer draws a frame while the main world runs the next one. The
//!     frame's index is extracted with it, and the render world sends it just before Bevy's
//!     `render_system`, which submits and presents in one step [engineering choice: the latest
//!     point before the present that Bevy offers].
//! - **Off** sends mode OFF, so the driver paces nothing. `maxFPS` stays 0: the frame cap is
//!   `frame_pace`'s [engineering choice].
//!
//! With `raw_vulkan_init` on, Bevy creates a Vulkan-only wgpu instance whenever the backends
//! include Vulkan (the default) and Vulkan starts; other backends remain for when it can't
//! (bevy_render 0.20.1 `renderer/raw_vulkan_init.rs`). The vendored bevy_render keeps
//! `WGPU_BACKEND` and indirect-call validation as they were without the feature
//! (`engine/vendor/README.md`).

use std::ffi::{c_void, CStr};

use ash::vk;
use bevy::prelude::*;
use bevy::render::pipelined_rendering::RenderExtractApp;
use bevy::render::renderer::raw_vulkan_init::{AdditionalVulkanFeatures, RawVulkanInitSettings};
use bevy::render::renderer::{render_system, RenderAdapterInfo, RenderDevice};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};

const EXTENSION: &CStr = c"VK_AMD_anti_lag";
// Structure types: 1000000000 + (477 - 1) * 1000 + offset [documented: vk.xml, extension 477].
const PHYSICAL_DEVICE_ANTI_LAG_FEATURES: vk::StructureType = vk::StructureType::from_raw(1_000_476_000);
const ANTI_LAG_DATA: vk::StructureType = vk::StructureType::from_raw(1_000_476_001);
const ANTI_LAG_PRESENTATION_INFO: vk::StructureType = vk::StructureType::from_raw(1_000_476_002);
// `VkAntiLagModeAMD` and `VkAntiLagStageAMD` [documented: vk.xml].
const MODE_ON: i32 = 1;
const MODE_OFF: i32 = 2;
const STAGE_INPUT: i32 = 0;
const STAGE_PRESENT: i32 = 1;

/// `VkPhysicalDeviceAntiLagFeaturesAMD` (ash 0.38 predates the extension).
#[repr(C)]
struct PhysicalDeviceAntiLagFeatures {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    anti_lag: vk::Bool32,
}

/// `VkAntiLagPresentationInfoAMD`.
#[repr(C)]
struct AntiLagPresentationInfo {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    stage: i32,
    frame_index: u64,
}

/// `VkAntiLagDataAMD`.
#[repr(C)]
struct AntiLagData {
    s_type: vk::StructureType,
    p_next: *const c_void,
    mode: i32,
    max_fps: u32,
    presentation_info: *const AntiLagPresentationInfo,
}

/// `vkAntiLagUpdateAMD`.
type AntiLagUpdate = unsafe extern "system" fn(vk::Device, *const AntiLagData);

/// Marks, in Bevy's `AdditionalVulkanFeatures`, a device made with `VK_AMD_anti_lag` on.
struct AntiLagEnabled;

/// Asks for the extension when Bevy creates the Vulkan device. Added before `DefaultPlugins`:
/// Bevy reads the callbacks when it creates the renderer.
pub struct AntiLagInitPlugin;

impl Plugin for AntiLagInitPlugin {
    fn build(&self, app: &mut App) {
        let mut settings = app.world_mut().get_resource_or_init::<RawVulkanInitSettings>();
        // SAFETY: the callback adds the extension and its feature only when the adapter offers
        // both, and removes nothing.
        unsafe {
            settings.add_create_device_callback(|args, adapter, features| {
                if !supported(adapter) {
                    return;
                }
                args.extensions.push(EXTENSION);
                // Must outlive the device's creation, which only the callback's caller sees
                // the end of: one small allocation is kept for each device made.
                let chained = Box::leak(Box::new(PhysicalDeviceAntiLagFeatures {
                    s_type: PHYSICAL_DEVICE_ANTI_LAG_FEATURES,
                    p_next: args.create_info.p_next.cast_mut(),
                    anti_lag: vk::TRUE,
                }));
                args.create_info.p_next = std::ptr::from_ref(chained).cast();
                features.insert::<AntiLagEnabled>();
            });
        }
        crate::nv_low_latency::ask_for_extension(&mut settings);
    }
}

/// Whether the adapter's driver offers the extension and its `antiLag` feature.
fn supported(adapter: &wgpu::hal::vulkan::Adapter) -> bool {
    if !adapter.physical_device_capabilities().supports_extension(EXTENSION) {
        return false;
    }
    let mut anti_lag = PhysicalDeviceAntiLagFeatures { s_type: PHYSICAL_DEVICE_ANTI_LAG_FEATURES, p_next: std::ptr::null_mut(), anti_lag: vk::FALSE };
    let mut features = vk::PhysicalDeviceFeatures2 { p_next: std::ptr::from_mut(&mut anti_lag).cast(), ..Default::default() };
    // SAFETY: the chain holds one structure of an extension the device offers (Vulkan 1.1 and up,
    // which the extension requires).
    unsafe { adapter.shared_instance().raw_instance().get_physical_device_features2(adapter.raw_physical_device(), &mut features) };
    anti_lag.anti_lag == vk::TRUE
}

/// The latency reduction switch (the settings row, `--latency-reduction`).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatencyReduction {
    pub on: bool,
    /// Frame generation turns it on while it runs (`frame_gen.rs`), whatever the switch says.
    pub by_frame_generation: bool,
}

impl LatencyReduction {
    /// Whether the driver is asked to pace frames.
    pub fn active(&self) -> bool {
        self.on || self.by_frame_generation
    }
}

/// The driver's `vkAntiLagUpdateAMD` for the render device, present only when the device was
/// made with the extension.
#[derive(Resource, Clone, Copy)]
pub struct AntiLagDriver {
    device: vk::Device,
    update: AntiLagUpdate,
}

impl AntiLagDriver {
    fn send(&self, on: bool, stage: i32, frame: u64) {
        let info = AntiLagPresentationInfo { s_type: ANTI_LAG_PRESENTATION_INFO, p_next: std::ptr::null_mut(), stage, frame_index: frame };
        let data = AntiLagData { s_type: ANTI_LAG_DATA, p_next: std::ptr::null(), mode: if on { MODE_ON } else { MODE_OFF }, max_fps: 0, presentation_info: &info };
        // SAFETY: the device was made with the extension and its feature on, and lasts as long as
        // the app; the call has no externally synchronized parameters [documented: vk.xml].
        unsafe { (self.update)(self.device, &data) };
    }
}

/// The driver technique latency reduction runs on, on this GPU: `None` when its Vulkan driver
/// has neither (the settings row is dimmed, and the switch does nothing).
pub fn technique(world: &World) -> Option<&'static str> {
    if world.contains_resource::<AntiLagDriver>() {
        Some("AMD Anti-Lag")
    } else if let Some(driver) = world.get_resource::<crate::nv_low_latency::NvLowLatency>() {
        // Streamline's Reflex while the DLSS Frame Generation spike keeps it (#2317, Stage 3).
        Some(if driver.through_streamline() { "NVIDIA Reflex (Streamline)" } else { "NVIDIA low latency" })
    } else {
        None
    }
}

/// Whether this GPU's driver takes latency reduction (for the settings row).
pub fn available(world: &World) -> bool {
    technique(world).is_some()
}

/// Frame indices in the main world: `current` is the frame whose input this update
/// processes, `next` the one announced once this frame is handed to the renderer.
#[derive(Resource, Default)]
struct Frames {
    current: u64,
    next: u64,
}

/// The render world's copy: the frame it draws, and whether the switch was on for it.
#[derive(Resource, Default, Clone, Copy)]
pub(crate) struct Presenting {
    pub(crate) frame: u64,
    pub(crate) on: bool,
}

/// The switch and the calls to the driver.
pub struct AntiLagPlugin(pub bool);

impl Plugin for AntiLagPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(LatencyReduction { on: self.0, by_frame_generation: false })
            .init_resource::<Frames>()
            .add_systems(First, begin_frame)
            .add_systems(Update, log_switch);
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        render
            .init_resource::<Presenting>()
            .add_systems(ExtractSchedule, extract)
            .add_systems(Render, announce_present.in_set(RenderSystems::Render).before(render_system));
        crate::nv_low_latency::add_systems(app);
    }

    fn finish(&self, app: &mut App) {
        // Here, not in `build`: by now pipelined rendering's `build` has set up the extract this wraps.
        if announce_input_after_hand_off(app) {
            app.insert_resource(crate::frame_pace::WaitsAfterHandOff);
        } else {
            app.add_systems(Last, announce_input_in_last.after(crate::frame_pace::cap_rate));
        }
        let Some(render) = app.get_sub_app(RenderApp) else { return };
        let world = render.world();
        let enabled = world.get_resource::<AdditionalVulkanFeatures>().is_some_and(|f| f.has::<AntiLagEnabled>());
        let adapter = world.get_resource::<RenderAdapterInfo>().map_or_else(String::new, |i| format!("{} ({:?}, {} {})", i.name, i.backend, i.driver, i.driver_info));
        let driver = if enabled { world.get_resource::<RenderDevice>().and_then(|d| load(d.wgpu_device())) } else { None };
        match driver {
            Some(driver) => {
                info!("latency reduction: AMD Anti-Lag (VK_AMD_anti_lag) available on {adapter}");
                app.insert_resource(driver);
                app.sub_app_mut(RenderApp).insert_resource(driver);
            }
            // No Anti-Lag: NVIDIA's low latency mode, where the driver has that.
            None => match crate::nv_low_latency::load(app) {
                Ok(driver) if crate::dlss::frame_generation_on() => {
                    // Whether Streamline's Reflex runs is known after the DLSS loader's cleanup;
                    // the calls follow it (`nv_low_latency.rs` `ViaStreamline`).
                    info!("latency reduction: NVIDIA Reflex through Streamline available on {adapter} (the direct VK_NV_low_latency2 calls only if Streamline's Reflex is not kept)");
                    app.insert_resource(driver.clone());
                    app.sub_app_mut(RenderApp).insert_resource(driver);
                }
                Ok(driver) => {
                    info!("latency reduction: NVIDIA low latency (VK_NV_low_latency2) available on {adapter}");
                    app.insert_resource(driver.clone());
                    app.sub_app_mut(RenderApp).insert_resource(driver);
                }
                Err(why) => info!("latency reduction: not available on {adapter}: no AMD Anti-Lag (its Vulkan driver has no VK_AMD_anti_lag) and no NVIDIA low latency ({why})"),
            },
        }
    }
}

/// Looks the driver's `vkAntiLagUpdateAMD` up for the render device.
fn load(device: &wgpu::Device) -> Option<AntiLagDriver> {
    // SAFETY: only the device's handle is read and a function looked up.
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let raw = hal.raw_device().handle();
    // SAFETY: as above; the name is the extension's command [documented: vk.xml].
    let found = unsafe { hal.shared_instance().raw_instance().get_device_proc_addr(raw, c"vkAntiLagUpdateAMD".as_ptr()) }?;
    // SAFETY: the registry's signature of `vkAntiLagUpdateAMD`.
    let update = unsafe { std::mem::transmute::<unsafe extern "system" fn(), AntiLagUpdate>(found) };
    Some(AntiLagDriver { device: raw, update })
}

fn begin_frame(mut frames: ResMut<Frames>) {
    frames.current = frames.next;
}

/// Puts the input call right after the hand-off to the render thread: wraps
/// `RenderExtractApp`'s extract, which waits for the render thread and hands it the frame just
/// simulated (`renderer_extract`), and announces the next frame once it returns. False without
/// pipelined rendering.
fn announce_input_after_hand_off(app: &mut App) -> bool {
    let Some(extract_app) = app.get_sub_app_mut(RenderExtractApp) else { return false };
    let mut hand_off = extract_app.take_extract();
    extract_app.set_extract(move |main_world, extract_world| {
        // The frame's simulation ends here: the hand-off first waits for the render thread.
        crate::nv_low_latency::simulation_end(main_world, main_world.resource::<Frames>().current);
        let began = crate::sync_log::begin();
        if let Some(hand_off) = hand_off.as_mut() {
            hand_off(main_world, extract_world);
        }
        crate::sync_log::hand_off_done(began);
        crate::frame_pace::after_hand_off(main_world);
        announce_input(main_world);
    });
    true
}

/// Without pipelined rendering: the frame's simulation ends and the next frame is announced at
/// the end of `Last`.
fn announce_input_in_last(world: &mut World) {
    crate::nv_low_latency::simulation_end(world, world.resource::<Frames>().current);
    announce_input(world);
}

/// Announces the next frame at input: the one after the frame this update processed. On
/// NVIDIA this is where the driver's sleep is waited for (`nv_low_latency.rs`).
fn announce_input(world: &mut World) {
    let mut frames = world.resource_mut::<Frames>();
    frames.next = frames.current + 1;
    let next = frames.next;
    let on = world.resource::<LatencyReduction>().active();
    if let Some(driver) = world.get_resource::<AntiLagDriver>() {
        driver.send(on, STAGE_INPUT, next);
    }
    crate::nv_low_latency::input(world, on, next);
}

fn extract(mut presenting: ResMut<Presenting>, switch: Extract<Res<LatencyReduction>>, frames: Extract<Res<Frames>>) {
    *presenting = Presenting { frame: frames.current, on: switch.active() };
}

fn announce_present(presenting: Res<Presenting>, driver: Option<Res<AntiLagDriver>>) {
    if let Some(driver) = driver {
        driver.send(presenting.on, STAGE_PRESENT, presenting.frame);
    }
}

/// Says when the switch turns on or off, with the technique it runs on (or that it does
/// nothing where the driver has neither).
fn log_switch(world: &World, mut said: Local<Option<bool>>) {
    let switch = world.resource::<LatencyReduction>();
    let on = switch.active();
    if *said == Some(on) || (said.is_none() && !on) {
        *said = Some(on);
        return;
    }
    *said = Some(on);
    let how = technique(world).unwrap_or("not available on this GPU");
    let why = if switch.by_frame_generation && !switch.on { ", with frame generation" } else { "" };
    info!("latency reduction: {} ({how}{why})", if on { "on" } else { "off" });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::vk::Handle;
    use std::sync::Mutex;

    /// The Vulkan layouts on 64-bit targets [documented: vk.xml member order and C alignment].
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn the_structures_have_vulkans_layout() {
        use std::mem::{offset_of, size_of};
        assert_eq!((size_of::<PhysicalDeviceAntiLagFeatures>(), offset_of!(PhysicalDeviceAntiLagFeatures, anti_lag)), (24, 16));
        assert_eq!((size_of::<AntiLagPresentationInfo>(), offset_of!(AntiLagPresentationInfo, stage), offset_of!(AntiLagPresentationInfo, frame_index)), (32, 16, 24));
        assert_eq!((size_of::<AntiLagData>(), offset_of!(AntiLagData, mode), offset_of!(AntiLagData, max_fps), offset_of!(AntiLagData, presentation_info)), (32, 16, 20, 24));
    }

    /// (device, stage, frame, mode) of each call the test driver got, and of each extraction
    /// (`EXTRACTED`, mode 0). Each test has its own device, as the tests run in parallel.
    static CALLS: Mutex<Vec<(u64, i32, u64, i32)>> = Mutex::new(Vec::new());
    const EXTRACTED: i32 = -1;

    unsafe extern "system" fn record(device: vk::Device, data: *const AntiLagData) {
        // SAFETY: the driver is only called with a valid structure and presentation info.
        let (data, info) = unsafe { (&*data, &*(*data).presentation_info) };
        CALLS.lock().unwrap().push((device.as_raw(), info.stage, info.frame_index, data.mode));
    }

    /// Notes which frame the render world extracted, next to the driver's calls.
    fn note_extracted(frames: Extract<Res<Frames>>, driver: Res<AntiLagDriver>) {
        CALLS.lock().unwrap().push((driver.device.as_raw(), EXTRACTED, frames.current, 0));
    }

    /// Four updates of an app built like the game's without a GPU: Bevy's extraction into a
    /// render app that runs the `Render` schedule, pipelined or not, and the plugin added after
    /// them, as in `main.rs`. The switch is off for the last update. Returns (stage, frame,
    /// mode) in the order the calls were made.
    fn run_updates(device: u64, pipelined: bool) -> Vec<(i32, u64, i32)> {
        use bevy::app::TaskPoolPlugin;
        use bevy::ecs::schedule::{ScheduleLabel, SystemSet};
        use bevy::render::extract_plugin::ExtractPlugin;
        use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            ExtractPlugin::<RenderApp>::new(|_, _| {}, Render::base_schedule, Render.intern(), RenderSystems::ExtractCommands.intern(), RenderSystems::PostCleanup.intern()),
        ));
        let render = app.sub_app_mut(RenderApp);
        render.update_schedule = Some(Render.intern());
        render.add_systems(ExtractSchedule, note_extracted);
        if pipelined {
            app.add_plugins(PipelinedRenderingPlugin);
        }
        app.add_plugins(AntiLagPlugin(true));
        app.finish();
        let driver = AntiLagDriver { device: vk::Device::from_raw(device), update: record };
        app.insert_resource(driver);
        app.sub_app_mut(RenderApp).insert_resource(driver);
        app.cleanup();
        for update in 0..4 {
            app.world_mut().resource_mut::<LatencyReduction>().on = update < 3;
            app.update();
        }
        // Pipelined, dropping the app waits for the render thread to finish the last frame.
        drop(app);
        CALLS.lock().unwrap().iter().filter(|call| call.0 == device).map(|&(_, stage, frame, mode)| (stage, frame, mode)).collect()
    }

    /// Frames 1 to 4 are announced at input and 0 to 3 at present (0 has no input call), the
    /// last update's with the switch off, and each frame's input call comes before its present.
    fn check_indices(calls: &[(i32, u64, i32)]) {
        let stage = |s| calls.iter().filter(|c| c.0 == s).map(|c| (c.1, c.2)).collect::<Vec<_>>();
        assert_eq!(stage(STAGE_INPUT), [(1, MODE_ON), (2, MODE_ON), (3, MODE_ON), (4, MODE_OFF)], "{calls:?}");
        assert_eq!(stage(STAGE_PRESENT), [(0, MODE_ON), (1, MODE_ON), (2, MODE_ON), (3, MODE_OFF)], "{calls:?}");
        let at = |s, frame| calls.iter().position(|c| c.0 == s && c.1 == frame).unwrap();
        for frame in 1..=3 {
            assert!(at(STAGE_INPUT, frame) < at(STAGE_PRESENT, frame), "frame {frame}: {calls:?}");
        }
    }

    #[test]
    fn pipelined_input_is_announced_after_the_hand_off() {
        let calls = run_updates(1, true);
        check_indices(&calls);
        let at = |s, frame| calls.iter().position(|c| c.0 == s && c.1 == frame).unwrap();
        for frame in 0..=3 {
            // The render thread's present can come before or after the next input call; the
            // extraction (the hand-off) always comes before it.
            assert!(at(EXTRACTED, frame) < at(STAGE_INPUT, frame + 1), "frame {frame}: {calls:?}");
        }
    }

    #[test]
    fn without_pipelining_input_is_announced_at_the_end_of_last() {
        let calls: Vec<_> = run_updates(2, false).into_iter().filter(|c| c.0 != EXTRACTED).collect();
        check_indices(&calls);
        assert_eq!(
            calls,
            [
                (STAGE_INPUT, 1, MODE_ON),
                (STAGE_PRESENT, 0, MODE_ON),
                (STAGE_INPUT, 2, MODE_ON),
                (STAGE_PRESENT, 1, MODE_ON),
                (STAGE_INPUT, 3, MODE_ON),
                (STAGE_PRESENT, 2, MODE_ON),
                (STAGE_INPUT, 4, MODE_OFF),
                (STAGE_PRESENT, 3, MODE_OFF),
            ]
        );
    }

    #[test]
    fn frame_generation_turns_latency_reduction_on_whatever_the_switch_says() {
        assert!(!LatencyReduction { on: false, by_frame_generation: false }.active());
        assert!(LatencyReduction { on: false, by_frame_generation: true }.active());
        assert!(LatencyReduction { on: true, by_frame_generation: false }.active());
    }
}
