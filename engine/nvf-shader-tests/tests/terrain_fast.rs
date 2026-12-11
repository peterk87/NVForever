//! Naga validation of `terrain.wesl` and `terrain_pbr.wesl` with the B1 optimizations:
//! - `TERRAIN_PRECOMPUTED_REF` (eliminates `base_reference` / `layer_reference` and
//!   per-layer `textureNumLevels`/`textureDimensions` resinfo queries);
//! - `TERRAIN_FAST_SHADER` (VGPR-trimmed compact taps + `vec3` raw array + far Hex3
//!   faint-tap ramp).

mod support;
use support::{Compiled, Compiler};

fn has_fn(compiled: &Compiled, needle: &str) -> bool {
    compiled
        .module
        .functions
        .iter()
        .any(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(needle)))
}

#[test]
fn terrain_precomputed_ref_and_fast_shader_compile_cleanly() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    for base in [
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_ANTI_TILING", "STANDARD_MATERIAL_NORMAL_MAP"][..],
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_ANTI_TILING", "STANDARD_MATERIAL_NORMAL_MAP", "TERRAIN_PRECOMPUTED_REF"][..],
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_ANTI_TILING", "STANDARD_MATERIAL_NORMAL_MAP", "TERRAIN_FAST_SHADER"][..],
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_ANTI_TILING", "STANDARD_MATERIAL_NORMAL_MAP", "TERRAIN_PRECOMPUTED_REF", "TERRAIN_FAST_SHADER"][..],
        &["TERRAIN_ANTI_TILING", "STANDARD_MATERIAL_NORMAL_MAP", "TERRAIN_FAST_SHADER"][..],
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_PRECOMPUTED_REF"][..],
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_PARALLAX", "TERRAIN_PRECOMPUTED_REF", "STANDARD_MATERIAL_NORMAL_MAP"][..],
        &["TERRAIN_HEIGHT_BLEND", "TERRAIN_ANTI_TILING", "TERRAIN_PRECOMPUTED_REF", "SURFACE_BAKE"][..],
    ] {
        let compiled = compiler.compile("nvforever/terrain.wesl", base);
        assert!(
            compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment),
            "{base:?}: fragment entry point"
        );
        let precomp = base.contains(&"TERRAIN_PRECOMPUTED_REF");
        let fast = base.contains(&"TERRAIN_FAST_SHADER");
        let hb = base.contains(&"TERRAIN_HEIGHT_BLEND");
        if hb {
            assert_eq!(has_fn(&compiled, "base_reference"), !precomp, "{base:?}: base_reference iff !TERRAIN_PRECOMPUTED_REF");
            assert_eq!(has_fn(&compiled, "layer_reference"), !precomp, "{base:?}: layer_reference iff !TERRAIN_PRECOMPUTED_REF");
            assert_eq!(has_fn(&compiled, "terrain_height_luma"), precomp, "{base:?}: terrain_height_luma iff TERRAIN_PRECOMPUTED_REF");
        }
        assert_eq!(has_fn(&compiled, "terrain_fast_taps"), fast, "{base:?}: terrain_fast_taps iff TERRAIN_FAST_SHADER");
    }
}

#[test]
fn terrain_fast_shader_compiles_under_physical_pbr() {
    let mut compiler = Compiler::with_physical_pbr();
    for extra in [
        &["NVF_PHYSICAL_PBR", "TERRAIN_HEIGHT_BLEND", "TERRAIN_ANTI_TILING", "TERRAIN_PRECOMPUTED_REF", "TERRAIN_FAST_SHADER", "STANDARD_MATERIAL_NORMAL_MAP"][..],
        &["NVF_PHYSICAL_PBR", "TERRAIN_HEIGHT_BLEND", "TERRAIN_PARALLAX", "TERRAIN_PRECOMPUTED_REF", "STANDARD_MATERIAL_NORMAL_MAP"][..],
    ] {
        let compiled = compiler.compile("nvforever/terrain.wesl", extra);
        assert!(
            compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment),
            "{extra:?}: physical fragment entry point"
        );
    }
}
