//! Naga compilation and structural verification for B3 (`NVF_FAST_DISPLAY_LIGHTING`):
//! - zero-shadow / back-facing / out-of-range early skips in `pbr_functions.wesl`
//! - `Fd_Burley` + `derive_lighting_input` skip in `pbr_lighting.wesl` when diffuse is off
//! - `NVF_NO_AMBIENT_SPEC` omitting double ambient-specular add/subtract in `terrain.wesl`
//!   and `nif_material.wesl`.

mod support;
use support::{Compiled, Compiler};

fn has_function(compiled: &Compiled, needle: &str) -> bool {
    compiled
        .module
        .functions
        .iter()
        .any(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(needle)))
}

#[test]
fn fast_display_lighting_and_no_ambient_spec_compile_across_world_shaders() {
    let mut fast = Compiler::with_reflection_gate();
    let mut legacy = Compiler::with_legacy_lighting();

    for (shader, extra) in [
        ("nvforever/terrain.wesl", &["NVF_NO_AMBIENT_SPEC"][..]),
        ("nvforever/terrain.wesl", &["NVF_NO_AMBIENT_SPEC", "NVF_AMBIENT_OCCLUSION", "TERRAIN_ANTI_TILING", "TERRAIN_FAST_SHADER"][..]),
        ("nvf_assets/nif_material.wesl", &["NVF_NO_AMBIENT_SPEC"][..]),
        ("nvf_assets/nif_material.wesl", &["NVF_NO_AMBIENT_SPEC", "NVF_AMBIENT_OCCLUSION", "ENVIRONMENT_MAP", "NVF_PBR_REFLECT"][..]),
        ("nvf_assets/nif_material.wesl", &["NVF_NO_AMBIENT_SPEC", "FIRST_PERSON_DEPTH", "SHADE_LIGHT"][..]),
        ("nvf_assets/nif_material.wesl", &["NVF_PBR_METALLIC"][..]),
        ("nvforever/grass.wesl", &["NVF_AMBIENT_OCCLUSION"][..]),
        ("nvforever/tree.wesl", &["TREE_LEAVES", "NVF_AMBIENT_OCCLUSION"][..]),
        ("bevy_pbr/render/pbr.wesl", &["STANDARD_MATERIAL_CLEARCOAT"][..]),
    ] {
        let compiled = fast.compile(shader, extra);
        assert!(
            compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment),
            "{shader} {extra:?}: expected fragment entry point",
        );
    }

    // With NVF_NO_AMBIENT_SPEC, terrain.wesl and nif_material.wesl do not call ambient_light.
    for shader in ["nvforever/terrain.wesl", "nvf_assets/nif_material.wesl"] {
        let with_opt = fast.compile(shader, &["NVF_NO_AMBIENT_SPEC"]);
        let without_opt = legacy.compile(shader, &[]);
        assert!(
            !has_function(&with_opt, "ambient_light"),
            "{shader}: NVF_NO_AMBIENT_SPEC must eliminate ambient::ambient_light call",
        );
        assert!(
            has_function(&without_opt, "ambient_light"),
            "{shader}: legacy path must retain ambient::ambient_light call",
        );
    }
}

#[test]
fn fast_lighting_compiles_with_sss_and_physical_pbr() {
    for physical in [false, true] {
        let mut compiler = Compiler::with_sss(physical);
        let base_extra: &[&str] = if physical {
            &["NVF_PHYSICAL_PBR", "NVF_AMBIENT_OCCLUSION", "NVF_SKIN_SSS"]
        } else {
            &["NVF_NO_AMBIENT_SPEC", "NVF_AMBIENT_OCCLUSION", "NVF_SKIN_SSS"]
        };
        let skin = compiler.compile("nvf_assets/nif_material.wesl", base_extra);
        assert!(skin.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
        let foliage_extra: &[&str] = if physical {
            &["NVF_PHYSICAL_PBR", "NVF_AMBIENT_OCCLUSION", "NVF_FOLIAGE_SSS"]
        } else {
            &["NVF_AMBIENT_OCCLUSION", "NVF_FOLIAGE_SSS"]
        };
        let grass = compiler.compile("nvforever/grass.wesl", foliage_extra);
        assert!(grass.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
    }
}
