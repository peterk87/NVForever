//! Bevy asset plugins shared by the viewer and the game: the game's archives (VFS), NIF
//! scene graphs and prepared static models, DDS textures, KF playback (one clip, or layered
//! clips blended by priority).

pub mod actor;
pub mod anim_blend;
pub mod anim_play;
pub mod authored;
mod bc5_field;
pub mod bone_overrides;
pub mod camera_shot;
pub mod data;
pub mod env_map;
mod give_way;
pub mod guard;
pub mod load_times;
pub mod material_anim;
pub mod model;
pub mod model_glow;
pub mod model_light;
pub mod morph;
pub mod particle_quads;
pub mod particles;
mod pbr_field;
pub mod read_pool;
pub mod reflection_cube;
pub mod reflection_room;
pub mod release;
pub mod room_rays;
pub mod nif_data;
pub mod nif_material;
pub mod nif_spawn;
pub mod skin_curvature;
pub mod tangents;
pub mod terrain_macro;
pub mod terrain_sampling;
pub mod texture;
pub mod texture_namers;
pub mod tone_input;

pub use data::{ArchivePlugin, GameData};
pub use give_way::give_way;
pub use particles::{ParticleSystemDef, PreparedParticles};
pub use model::{ModelCache, PreparedModel, PreparedShape};
pub use nif_data::NifExtraData;
pub use nif_material::{ambient_occlusion_opt_in, ambient_occlusion_opt_out, depth_equal, enable_foliage_canopy, fade_prepass, grass_edges, nif_material, soft_edges, NifMaterial, NifMaterialPlugin, AMBIENT_OCCLUSION_DEF};
pub use nif_spawn::{NifHidden, NifRoot, SpawnCtx, SpawnReport};
pub use release::{AssetReleasePlugin, KeepLimits};
/// The reflections' mount-pack test aid (pbr_field/reflect.rs).
pub use pbr_field::reflect::{mount_pack_panel, mount_pack_requested, seed_mount_pack, MOUNT_PACK_ENV};
/// The terrain parallax's ground-pack test aid (pbr_field/ground.rs).
pub use pbr_field::ground::{ground_pack_requested, seed_ground_pack, GroundPack, GROUND_DEPTH, GROUND_PACK_ENV};
pub use texture::{TextureCache, TextureWarmer, ALPHA_HEIGHT_DEPTH};

pub mod nif_surface_blend;

/// Whether idle-system run-condition gating is enabled (`NVF_GATE_IDLE`, default ON;
/// set `NVF_GATE_IDLE=0` or `NVF_GATE_IDLE_SYSTEMS=0` to restore the ungated schedule).
pub fn gate_idle_systems() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        if let Ok(v) = std::env::var("NVF_GATE_IDLE") {
            return v.trim() != "0";
        }
        std::env::var("NVF_GATE_IDLE_SYSTEMS").map_or(true, |v| v.trim() != "0")
    })
}

/// Attach `cond` to `set` in `schedule` when [`gate_idle_systems`] is enabled.
/// When `NVF_GATE_IDLE=0`, leaves `set` ungated so the schedule matches the unpatched build.
pub fn gate_set<M>(
    app: &mut bevy::prelude::App,
    schedule: impl bevy::ecs::schedule::ScheduleLabel,
    set: impl bevy::prelude::SystemSet,
    cond: impl bevy::ecs::schedule::SystemCondition<M>,
) {
    use bevy::prelude::IntoScheduleConfigs;
    if gate_idle_systems() {
        app.configure_sets(schedule, set.run_if(cond));
    }
}

/// `systems`, asked for only while `cond` holds, when [`gate_idle_systems`] is enabled: one
/// question at the first of them in place of each finding out that it has nothing to do.
pub fn gated<M, C>(
    systems: impl bevy::prelude::IntoScheduleConfigs<bevy::ecs::system::ScheduleSystem, M>,
    cond: impl bevy::ecs::schedule::SystemCondition<C>,
) -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    use bevy::prelude::IntoScheduleConfigs;
    let systems = systems.into_configs();
    if gate_idle_systems() {
        systems.run_if(cond)
    } else {
        systems
    }
}

/// For the condition of systems that have to see the end of a thing too (a screen's last look
/// is taken away, a session's leavings are cleared): whether it is `on`, or `was` when this was
/// last asked.
pub fn on_or_was(on: bool, was: &mut bool) -> bool {
    std::mem::replace(was, on) || on
}

/// Systems in `Last` that only log or flush on `AppExit`.
#[derive(bevy::prelude::SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExitReportSet;

#[derive(bevy::prelude::Resource)]
struct ExitReportConfigured;

/// Run condition for [`ExitReportSet`]: true only when an `AppExit` message is queued.
pub fn app_exiting(exit: Option<bevy::prelude::Res<bevy::prelude::Messages<bevy::app::AppExit>>>) -> bool {
    exit.is_some_and(|e| !e.is_empty())
}

/// Gate [`ExitReportSet`] once per `App` after `ExitSystems` so exit-only `Last` summary
/// systems cost a single condition check per frame instead of ~100 system dispatches.
pub fn configure_exit_reports(app: &mut bevy::prelude::App) {
    use bevy::prelude::IntoScheduleConfigs;
    if app.world().contains_resource::<ExitReportConfigured>() {
        return;
    }
    app.insert_resource(ExitReportConfigured);
    if gate_idle_systems() {
        app.configure_sets(
            bevy::app::Last,
            ExitReportSet.after(bevy::window::ExitSystems).run_if(app_exiting),
        );
    }
}

#[cfg(test)]
mod visual_bones_tests;
