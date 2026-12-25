//! Naga validation of B8 shaders:
//! - `bevy_post_process/auto_exposure/auto_exposure.wesl` (unstrided and `NVF_HISTOGRAM_STRIDE=4`)
//! - `nvforever/imagespace.wesl` (plain and `FUSE_POST_COMPOSITE`)
//! - `nvforever/post.wesl` (all bloom/blur/composite entry points)

mod support;
use bevy_shader::ShaderDefVal;
use support::Compiler;

#[test]
fn auto_exposure_compiles_unstrided_and_strided() {
    let mut compiler = Compiler::new(&[]);
    for defs in [
        vec![],
        vec![ShaderDefVal::UInt("NVF_HISTOGRAM_STRIDE".into(), 2)],
        vec![ShaderDefVal::UInt("NVF_HISTOGRAM_STRIDE".into(), 4)],
    ] {
        let compiled = compiler.compile_with_defs(
            "bevy_post_process/auto_exposure/auto_exposure.wesl",
            &defs,
        );
        let entries: Vec<&str> = compiled
            .module
            .entry_points
            .iter()
            .filter(|e| e.stage == naga::ShaderStage::Compute)
            .map(|e| e.name.as_str())
            .collect();
        assert!(entries.contains(&"compute_histogram"), "{defs:?}: missing compute_histogram");
        assert!(entries.contains(&"compute_average"), "{defs:?}: missing compute_average");
    }
}

#[test]
fn imagespace_compiles_plain_and_fused_post_composite() {
    let mut compiler = Compiler::new(&[]);
    for extra in [&[][..], &["FUSE_POST_COMPOSITE"][..]] {
        let compiled = compiler.compile("nvforever/imagespace.wesl", extra);
        assert!(
            compiled
                .module
                .entry_points
                .iter()
                .any(|e| e.stage == naga::ShaderStage::Fragment && e.name == "fragment"),
            "{extra:?}: missing fragment entry point"
        );
    }
}

#[test]
fn post_shader_compiles_all_entries() {
    let mut compiler = Compiler::new(&[]);
    let compiled = compiler.compile("nvforever/post.wesl", &[]);
    let entries: Vec<&str> = compiled
        .module
        .entry_points
        .iter()
        .filter(|e| e.stage == naga::ShaderStage::Fragment)
        .map(|e| e.name.as_str())
        .collect();
    for want in [
        "bright",
        "bright_hdr",
        "blur_across",
        "blur_down",
        "blur_across_fine",
        "blur_down_fine",
        "composite",
    ] {
        assert!(entries.contains(&want), "post.wesl missing entry {want}");
    }
}
