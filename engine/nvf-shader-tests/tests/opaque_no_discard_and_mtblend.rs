//! B9 shader verification:
//! 1. `NVF_OPAQUE_NO_DISCARD`: opaque NIF main-pass pipelines compile with zero Naga `Kill`
//!    (`discard;`) statements unless `NVF_HOLES`, `NVF_ALPHA_CUT`, or `MAY_DISCARD` is active,
//!    restoring hardware Early-Z.
//! 2. `NVF_MTBLEND_SIMPLE`: `MESH_TERRAIN_BLEND` with `BINDLESS` compiles cleanly both with
//!    and without `NVF_MTBLEND_SIMPLE`, and drops the Hex3 (`detail_sample_taps`,
//!    `detail_normal_taps`) and height-reference (`detail_height_reference`) helpers when on.

mod support;

use bevy_shader::ShaderDefVal;
use support::{Compiled, Compiler};

fn has_fn(compiled: &Compiled, needle: &str) -> bool {
    compiled.module.functions.iter().any(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(needle)))
}

fn kills_in_block(block: &naga::Block) -> usize {
    block
        .iter()
        .map(|stmt| match stmt {
            naga::Statement::Kill => 1,
            naga::Statement::Block(b) => kills_in_block(b),
            naga::Statement::If { accept, reject, .. } => kills_in_block(accept) + kills_in_block(reject),
            naga::Statement::Switch { cases, .. } => cases.iter().map(|c| kills_in_block(&c.body)).sum(),
            naga::Statement::Loop { body, continuing, .. } => kills_in_block(body) + kills_in_block(continuing),
            _ => 0,
        })
        .sum()
}

fn total_module_kills(compiled: &Compiled) -> usize {
    let fn_kills: usize = compiled.module.functions.iter().map(|(_, f)| kills_in_block(&f.body)).sum();
    let ep_kills: usize = compiled.module.entry_points.iter().map(|ep| kills_in_block(&ep.function.body)).sum();
    fn_kills + ep_kills
}

fn mtblend_defs(simple: bool) -> Vec<ShaderDefVal> {
    let mut defs: Vec<ShaderDefVal> = vec![
        "VIEW_TRANSMISSION_TEXTURE".into(),
        "BINDLESS".into(),
        "NIF_SURFACE_BLEND".into(),
        "MESH_TERRAIN_BLEND".into(),
        "NVF_OPAQUE_NO_DISCARD".into(),
        ShaderDefVal::UInt("MESH_TERRAIN_GRID".into(), 32),
        ShaderDefVal::UInt("MESH_TERRAIN_SUB".into(), 4),
        ShaderDefVal::Bool("MESH_TERRAIN_SUBDIVIDED".into(), true),
        ShaderDefVal::UInt("MESH_TERRAIN_HEIGHT_TILE_WIDTH".into(), 129),
        ShaderDefVal::UInt("MESH_TERRAIN_HEIGHT_TILE_HEIGHT".into(), 130),
        ShaderDefVal::UInt("MESH_TERRAIN_CELL_SIZE".into(), 4096),
        ShaderDefVal::UInt("MESH_TERRAIN_SPACING".into(), 128),
        ShaderDefVal::UInt("MESH_TERRAIN_COS_FULL_E6".into(), 500_000),
        ShaderDefVal::UInt("MESH_TERRAIN_COS_NONE_E6".into(), 173_648),
        ShaderDefVal::UInt("MESH_TERRAIN_PENETRATION_E6".into(), 250_000),
        ShaderDefVal::UInt("MESH_TERRAIN_V2_COS_PARALLEL_E6".into(), 866_025),
        ShaderDefVal::UInt("MESH_TERRAIN_V2_COS_STEEP_E6".into(), 500_000),
        ShaderDefVal::UInt("MESH_TERRAIN_STEEP_COS_FULL_E6".into(), 500_000),
        ShaderDefVal::UInt("MESH_TERRAIN_STEEP_COS_NONE_E6".into(), 173_648),
        ShaderDefVal::UInt("MESH_TERRAIN_ROUGHNESS_E6".into(), 850_000),
        ShaderDefVal::UInt("MESH_TERRAIN_REFLECTANCE_E6".into(), 200_000),
        ShaderDefVal::UInt("MESH_TERRAIN_HEIGHT_WIDTH".into(), 129 * 7),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_ROW".into(), 130 * 7),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_QUADRANT_WORDS".into(), 32),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_VERTEX_WORDS".into(), 10),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_QUADRANTS".into(), 196),
        ShaderDefVal::UInt("MESH_TERRAIN_QUAD_VERTICES".into(), 289),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_MAX_OVERLAYS".into(), 11),
        ShaderDefVal::UInt("MESH_TERRAIN_PALETTE_IMAGES".into(), 384),
        ShaderDefVal::UInt("MESH_TERRAIN_PALETTE_ENTRIES".into(), 400),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_NEAR".into(), 2048),
        ShaderDefVal::UInt("MESH_TERRAIN_DETAIL_FAR".into(), 4096),
        ShaderDefVal::UInt("MESH_TERRAIN_FLAG_TWO_COMPONENT".into(), 1 << 6),
        ShaderDefVal::UInt("MESH_TERRAIN_FLAG_FLIP_Y".into(), 1 << 7),
    ];
    if simple {
        defs.push("NVF_MTBLEND_SIMPLE".into());
    }
    defs
}

#[test]
fn opaque_nif_main_pass_has_zero_discards_when_gated() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();

    // Legacy opaque main pass (NVF_OPAQUE_NO_DISCARD=0): still carries dead holes + alpha_cut discards.
    let legacy = compiler.compile("nvf_assets/nif_material.wesl", &["VIEW_TRANSMISSION_TEXTURE"]);
    assert!(
        total_module_kills(&legacy) >= 2,
        "legacy opaque shader should contain the ungated holes and alpha_cut discards"
    );

    // Opaque main pass with NVF_OPAQUE_NO_DISCARD: zero Kill statements anywhere in the module.
    let gated = compiler.compile(
        "nvf_assets/nif_material.wesl",
        &["VIEW_TRANSMISSION_TEXTURE", "NVF_OPAQUE_NO_DISCARD"],
    );
    assert_eq!(
        total_module_kills(&gated),
        0,
        "opaque NIF main pass with NVF_OPAQUE_NO_DISCARD must have 0 Kill statements for Early-Z"
    );

    // Also verify bindless + physical PBR opaque variant has 0 Kill statements.
    let mut phys = Compiler::with_physical_pbr();
    let gated_phys = phys.compile(
        "nvf_assets/nif_material.wesl",
        &["VIEW_TRANSMISSION_TEXTURE", "BINDLESS", "NVF_PHYSICAL_PBR", "NVF_OPAQUE_NO_DISCARD"],
    );
    assert_eq!(total_module_kills(&gated_phys), 0, "bindless physical PBR opaque must have 0 Kill");

    // Re-enabling holes, alpha_cut, or MAY_DISCARD brings back only the required discard(s).
    let with_holes = compiler.compile(
        "nvf_assets/nif_material.wesl",
        &["VIEW_TRANSMISSION_TEXTURE", "NVF_OPAQUE_NO_DISCARD", "NVF_HOLES"],
    );
    assert_eq!(total_module_kills(&with_holes), 1, "NVF_HOLES re-enables only the holes discard");

    let with_cut = compiler.compile(
        "nvf_assets/nif_material.wesl",
        &["VIEW_TRANSMISSION_TEXTURE", "NVF_OPAQUE_NO_DISCARD", "NVF_ALPHA_CUT"],
    );
    assert_eq!(total_module_kills(&with_cut), 1, "NVF_ALPHA_CUT re-enables only the alpha_cut discard");

    let with_mask = compiler.compile(
        "nvf_assets/nif_material.wesl",
        &["VIEW_TRANSMISSION_TEXTURE", "NVF_OPAQUE_NO_DISCARD", "MAY_DISCARD"],
    );
    assert_eq!(total_module_kills(&with_mask), 1, "MAY_DISCARD re-enables only alpha_discard");
}

#[test]
fn mesh_terrain_blend_compiles_with_and_without_simple_def() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();

    let full = compiler.compile_with_defs("nvf_assets/nif_material.wesl", &mtblend_defs(false));
    assert!(full.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
    assert!(has_fn(&full, "detail_sample_taps"), "full mtblend keeps detail_sample_taps");
    assert!(has_fn(&full, "detail_normal_taps"), "full mtblend keeps detail_normal_taps");
    assert!(has_fn(&full, "detail_height_reference"), "full mtblend keeps detail_height_reference");
    assert_eq!(total_module_kills(&full), 0, "opaque mtblend with NVF_OPAQUE_NO_DISCARD has 0 Kill");

    let simple = compiler.compile_with_defs("nvf_assets/nif_material.wesl", &mtblend_defs(true));
    assert!(simple.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment));
    assert!(!has_fn(&simple, "detail_sample_taps"), "simple mtblend drops detail_sample_taps");
    assert!(!has_fn(&simple, "detail_normal_taps"), "simple mtblend drops detail_normal_taps");
    assert!(!has_fn(&simple, "detail_height_reference"), "simple mtblend drops detail_height_reference");
    assert!(!has_fn(&simple, "terrain_hex3"), "simple mtblend drops terrain_hex3");
    assert!(!has_fn(&simple, "terrain_height_weights"), "simple mtblend drops terrain_height_weights");
    assert_eq!(total_module_kills(&simple), 0, "simple opaque mtblend with NVF_OPAQUE_NO_DISCARD has 0 Kill");
}
