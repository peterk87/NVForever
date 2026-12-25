//! B10 shader verification:
//! When `ReflectionCamera` uses `ScreenSpaceTransmission { steps: 0 }` under
//! `NVF_REFLECTION_LIGHT`, `VIEW_TRANSMISSION_TEXTURE` remains defined (zero extra pipeline
//! variants) while Bevy binds the 1x1 fallback texture. Verify that `distant_lights.wesl`
//! and `nif_material.wesl` (`REFRACT` and additive `!ADD_LINEAR`) validate cleanly with Naga
//! with the `textureDimensions(view_transmission_texture).x` fallback guards.

mod support;

use support::Compiler;

#[test]
fn distant_lights_compiles_display_and_physical_variants() {
    let mut display = Compiler::with_ambient_occlusion_hook();
    for extra in [
        &["VIEW_TRANSMISSION_TEXTURE"][..],
        &["VIEW_TRANSMISSION_TEXTURE", "DISTANCE_FOG"][..],
        &["VIEW_TRANSMISSION_TEXTURE", "DISTANCE_FOG", "TONEMAP_IN_SHADER"][..],
    ] {
        let compiled = display.compile("nvforever/distant_lights.wesl", extra);
        assert!(compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Vertex));
        assert!(compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
    }

    let mut phys = Compiler::with_physical_pbr();
    for extra in [
        &["NVF_PHYSICAL_PBR"][..],
        &["NVF_PHYSICAL_PBR", "DISTANCE_FOG"][..],
        &["NVF_PHYSICAL_PBR", "DISTANCE_FOG", "TONEMAP_IN_SHADER"][..],
    ] {
        let compiled = phys.compile("nvforever/distant_lights.wesl", extra);
        assert!(compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Vertex));
        assert!(compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
    }
}

#[test]
fn nif_refract_and_additive_compile_with_transmission_fallback_guard() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    for extra in [
        &["VIEW_TRANSMISSION_TEXTURE", "REFRACT"][..],
        &["VIEW_TRANSMISSION_TEXTURE", "REFRACT", "NVF_OPAQUE_NO_DISCARD"][..],
        &["VIEW_TRANSMISSION_TEXTURE", "PREMULTIPLY_ALPHA", "BLEND_PREMULTIPLIED_ALPHA"][..],
        &["VIEW_TRANSMISSION_TEXTURE", "PREMULTIPLY_ALPHA", "BLEND_PREMULTIPLIED_ALPHA", "NVF_BLENDED"][..],
        &["VIEW_TRANSMISSION_TEXTURE", "PREMULTIPLY_ALPHA", "BLEND_PREMULTIPLIED_ALPHA", "ADD_LINEAR"][..],
    ] {
        let compiled = compiler.compile("nvf_assets/nif_material.wesl", extra);
        assert!(compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
    }
}
