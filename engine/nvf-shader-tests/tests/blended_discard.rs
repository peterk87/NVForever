//! Blended fragments that draw nothing (nvf-assets nif_material.rs, module notes; #6502): the
//! NIF material composed through Bevy's shader cache and validated by Naga for the main pass
//! of each blend pipeline (alpha, premultiplied/added, multiply), with the shader def
//! `NVF_BLENDED` and without. No render device is created and no fragment is run: what the
//! drop leaves of the picture is argued in nif_material.wesl `blended_draws_nothing`.
//!
//! With the def the fragment holds the drop before the lighting (one more `discard`), and the
//! additive pipeline the second one before the frame behind is read (two more); without it the
//! fragment has none of them, and in the variants the drop leaves out (soft edges) neither.
//! In the additive block the post-lighting run on black is inside its own branch (skipped
//! where black stays black), with the def or without.

use crate::support;
use support::{Compiled, Compiler};

fn has_fn(compiled: &Compiled, needle: &str) -> bool {
    compiled.module.functions.iter().any(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(needle)))
}

/// The `discard` statements (Naga's `Kill`) in functions whose names contain `name_part`,
/// at any depth of their bodies.
fn kills(compiled: &Compiled, name_part: &str) -> usize {
    fn walk(block: &naga::Block) -> usize {
        block
            .iter()
            .map(|stmt| match stmt {
                naga::Statement::Kill => 1,
                naga::Statement::Block(b) => walk(b),
                naga::Statement::If { accept, reject, .. } => walk(accept) + walk(reject),
                naga::Statement::Switch { cases, .. } => cases.iter().map(|c| walk(&c.body)).sum(),
                naga::Statement::Loop { body, continuing, .. } => walk(body) + walk(continuing),
                _ => 0,
            })
            .sum()
    }
    compiled
        .module
        .functions
        .iter()
        .filter(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(name_part)))
        .map(|(_, f)| walk(&f.body))
        .sum()
}

/// The calls functions whose names contain `caller_part` make to functions whose names
/// contain `callee_part`, each with the number of `if` statements around it.
fn call_depths(compiled: &Compiled, caller_part: &str, callee_part: &str) -> Vec<usize> {
    let callees: Vec<_> = compiled
        .module
        .functions
        .iter()
        .filter(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(callee_part)))
        .map(|(h, _)| h)
        .collect();
    fn walk(block: &naga::Block, callees: &[naga::Handle<naga::Function>], depth: usize, out: &mut Vec<usize>) {
        for stmt in block.iter() {
            match stmt {
                naga::Statement::Call { function, .. } if callees.contains(function) => out.push(depth),
                naga::Statement::Block(b) => walk(b, callees, depth, out),
                naga::Statement::If { accept, reject, .. } => {
                    walk(accept, callees, depth + 1, out);
                    walk(reject, callees, depth + 1, out);
                }
                naga::Statement::Switch { cases, .. } => cases.iter().for_each(|c| walk(&c.body, callees, depth, out)),
                naga::Statement::Loop { body, continuing, .. } => {
                    walk(body, callees, depth, out);
                    walk(continuing, callees, depth, out);
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for (_, f) in compiled.module.functions.iter().filter(|(_, f)| f.name.as_deref().is_some_and(|n| n.contains(caller_part))) {
        walk(&f.body, &callees, 0, &mut out);
    }
    out.sort();
    out
}

/// The main pass's blend defs as bevy_pbr render/mesh.rs gives them, with the drops the
/// def adds to the fragment: alpha blend and multiply one, the additive pipeline two.
/// What every 3D view's main pass has: the view transmission texture's bindings
/// (`VIEW_TRANSMISSION_TEXTURE`, bevy_pbr render/mesh.rs from the view's
/// `ScreenSpaceTransmission`, which nvf-assets nif_material.rs makes a required component of
/// every `Camera3d` and nvforever scope_view.rs gives the scope's picture camera). The additive
/// block reads the frame behind through them, as it did before #6502.
const VIEW: [&str; 1] = ["VIEW_TRANSMISSION_TEXTURE"];

const BLENDS: [(&[&str], usize); 3] = [
    (&["BLEND_ALPHA"], 1),
    (&["PREMULTIPLY_ALPHA", "BLEND_PREMULTIPLIED_ALPHA"], 2),
    (&["PREMULTIPLY_ALPHA", "BLEND_MULTIPLY"], 1),
];

#[test]
fn the_blended_drop_compiles_into_each_blend_pipeline_and_only_under_its_def() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    for (blend, drops) in BLENDS {
        let premultiplied = blend.contains(&"BLEND_PREMULTIPLIED_ALPHA");
        let mut extras: Vec<&[&str]> = vec![
            &[],
            &["DISTANCE_FOG"],
            // Soft intersections with the depth prepass (screen derivatives in soft_fade,
            // taken before the drop).
            &["NVF_SOFT_FADE", "DEPTH_PREPASS", "DISTANCE_FOG"],
            // A muzzle flash: first-person depth.
            &["FIRST_PERSON_DEPTH"],
            &["NVF_AMBIENT_OCCLUSION", "DISTANCE_FOG"],
        ];
        if premultiplied {
            extras.push(&["ADD_LINEAR"]);
        }
        for extra in extras {
            let mut defs: Vec<&'static str> = VIEW.to_vec();
            defs.extend_from_slice(blend);
            defs.extend_from_slice(extra);
            let off = compiler.compile("nvf_assets/nif_material.wesl", &defs);
            defs.push("NVF_BLENDED");
            let on = compiler.compile("nvf_assets/nif_material.wesl", &defs);
            for (compiled, def) in [(&off, false), (&on, true)] {
                assert!(
                    compiled.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment),
                    "{defs:?} def={def}: a fragment entry point"
                );
                assert_eq!(has_fn(compiled, "blended_draws_nothing"), def, "{defs:?} def={def}: the test before the lighting iff NVF_BLENDED");
            }
            assert_eq!(kills(&on, "nif_fragment"), kills(&off, "nif_fragment") + drops, "{defs:?}: the drops NVF_BLENDED adds");
            assert_eq!(call_depths(&on, "nif_fragment", "blended_draws_nothing").len(), 1, "{defs:?}: tested once");
            if premultiplied {
                // The additive block: the colour's post-lighting run in the block (one `if`),
                // black's inside its own branch (two), Bevy's step for the other alpha modes
                // in the `else` (one).
                for (compiled, def) in [(&off, false), (&on, true)] {
                    assert_eq!(
                        call_depths(compiled, "nif_fragment", "main_pass_post_lighting_processing"),
                        vec![1, 1, 2],
                        "{defs:?} def={def}: black's post-lighting run is a branch of its own"
                    );
                }
            }
        }
    }
}

#[test]
fn the_variants_the_drop_leaves_out_get_none() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    for (blend, _) in BLENDS {
        // Alpha to coverage on a blended cut-out in a multisampled view (nif_material.rs
        // `alpha_to_coverage_edges`): the fragment's alpha is the samples' share, not the blend's.
        let mut defs: Vec<&'static str> = VIEW.to_vec();
        defs.extend_from_slice(blend);
        defs.extend(["MAY_DISCARD", "SOFT_EDGES", "MULTISAMPLED"]);
        let off = compiler.compile("nvf_assets/nif_material.wesl", &defs);
        defs.push("NVF_BLENDED");
        let on = compiler.compile("nvf_assets/nif_material.wesl", &defs);
        assert_eq!(kills(&on, "nif_fragment"), kills(&off, "nif_fragment"), "{defs:?}: no drop with soft edges");
        assert!(on.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment), "{defs:?}: a fragment entry point");
    }
}

#[test]
fn water_branches_before_the_mirror_reads() {
    let mut compiler = support::Compiler::with_ambient_occlusion_hook();
    for seen in [false, true] {
        for gated in [false, true] {
            let mut defs = vec!["DEPTH_PREPASS", "VIEW_TRANSMISSION_TEXTURE", "DISTANCE_FOG"];
            if seen {
                defs.push("NVF_WATER_SEEN_BUFFER");
            }
            if gated {
                defs.push("NVF_WATER_MIRROR_GATE");
            }
            let compiled = compiler.compile("nvforever/water.wesl", &defs);
            // The footprint always runs. The old lookup only tested "above".
            // The new one also needs reflective water and a matching mirror.
            let depth = if gated { 3 } else { 1 };
            assert_eq!(call_depths(&compiled, "water_fragment", "reflection_uv_footprint"), [0]);
            assert_eq!(call_depths(&compiled, "water_fragment", "sample_world_reflection"), [depth]);
            assert_eq!(call_depths(&compiled, "water_fragment", "sky_colour"), [depth]);
            assert_eq!(call_depths(&compiled, "water_fragment", "ssr"), [2]);
        }
    }
}
