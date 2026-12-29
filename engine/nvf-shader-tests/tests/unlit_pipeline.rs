//! The shader of a shape that is never lit (nvf-assets nif_material.rs, "Unlit for good"):
//! the NIF material composed through Bevy's shader cache with the shader def `NVF_UNLIT` and
//! validated by Naga, for the blends such shapes are drawn with (dust, smoke, glows, beams,
//! particles, effect overlays) and the defs they can meet. No render device is created and no
//! fragment is run: that the picture is the same is argued in nif_material.rs, and held here
//! by the steps that are left.
//!
//! With the def nothing of the lighting is in the module: not Bevy's lighting function, no
//! shadow map of the sun, a lamp or a spot, and of the material's textures its colour alone.
//! What the fragment does besides is what it does without the def: the same `discard`s, the
//! same post-lighting runs (fog) at the same depth, the soft fade, the display sum.

use crate::support::{Compiled, Compiler};

const NIF: &str = "nvf_assets/nif_material.wesl";
const DEF: &str = "NVF_UNLIT";

/// Parts of the names of the functions that light a fragment or read a shadow map.
const LIGHTING: [&str; 6] =
    ["apply_pbr_lighting", "fetch_point_shadow", "fetch_spot_shadow", "sample_directional_cascade", "sample_shadow_map", "sample_shadow_cubemap"];

/// The main pass's blend defs as bevy_pbr render/mesh.rs gives them. An added shape and a
/// premultiplied one share theirs. No opaque or alpha-tested shape is marked as never lit.
const ALPHA: &[&str] = &["BLEND_ALPHA"];
const ADDED: &[&str] = &["PREMULTIPLY_ALPHA", "BLEND_PREMULTIPLIED_ALPHA"];
const MULTIPLIED: &[&str] = &["PREMULTIPLY_ALPHA", "BLEND_MULTIPLY"];

fn functions<'a>(compiled: &'a Compiled, name_part: &'a str) -> impl Iterator<Item = &'a naga::Function> {
    compiled.module.functions.iter().map(|(_, f)| f).filter(move |f| f.name.as_deref().is_some_and(|n| n.contains(name_part)))
}

fn has_fn(compiled: &Compiled, name_part: &str) -> bool {
    functions(compiled, name_part).next().is_some()
}

/// Every statement of `block` with the number of `if`s around it, those in its branches too.
fn walk(block: &naga::Block, depth: usize, visit: &mut dyn FnMut(&naga::Statement, usize)) {
    for stmt in block.iter() {
        visit(stmt, depth);
        match stmt {
            naga::Statement::Block(b) => walk(b, depth, visit),
            naga::Statement::If { accept, reject, .. } => {
                walk(accept, depth + 1, visit);
                walk(reject, depth + 1, visit);
            }
            naga::Statement::Switch { cases, .. } => cases.iter().for_each(|c| walk(&c.body, depth, visit)),
            naga::Statement::Loop { body, continuing, .. } => {
                walk(body, depth, visit);
                walk(continuing, depth, visit);
            }
            _ => {}
        }
    }
}

/// The `discard`s of the NIF fragment, by the number of `if`s around each.
fn discards(compiled: &Compiled) -> Vec<usize> {
    let mut out = Vec::new();
    for f in functions(compiled, "nif_fragment") {
        walk(&f.body, 0, &mut |stmt, depth| {
            if matches!(stmt, naga::Statement::Kill) {
                out.push(depth);
            }
        });
    }
    out.sort_unstable();
    out
}

/// The calls the NIF fragment makes to functions whose names contain `callee`, by the number
/// of `if`s around each.
fn calls(compiled: &Compiled, callee: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for f in functions(compiled, "nif_fragment") {
        walk(&f.body, 0, &mut |stmt, depth| {
            if let naga::Statement::Call { function, .. } = stmt {
                if compiled.module.functions[*function].name.as_deref().is_some_and(|n| n.contains(callee)) {
                    out.push(depth);
                }
            }
        });
    }
    out.sort_unstable();
    out
}

/// The texture reads of functions whose names contain `name_part`.
fn texture_reads(compiled: &Compiled, name_part: &str) -> usize {
    functions(compiled, name_part)
        .map(|f| f.expressions.iter().filter(|(_, e)| matches!(e, naga::Expression::ImageSample { .. })).count())
        .sum()
}

fn joined(parts: &[&[&'static str]]) -> Vec<&'static str> {
    parts.concat()
}

/// A fragment without the lighting, and with every step besides it.
fn assert_unlit(on: &Compiled, defs: &[&str]) {
    assert!(on.module.entry_points.iter().any(|e| e.stage == naga::ShaderStage::Fragment), "{defs:?}: a fragment entry point");
    for name in LIGHTING {
        assert!(!has_fn(on, name), "{defs:?}: `{name}` is still in the shader of a shape that is never lit");
    }
    assert_eq!(texture_reads(on, "pbr_input_from_standard_material"), 1, "{defs:?}: the material's colour texture alone");
    // A multiplied shape scales the fogged frame behind it: with the lighting too it has no
    // post-lighting run of its colour, and the fog on its factor is Physical lighting's alone.
    // The surface buffer runs the step on white and on black for the fog's share of a reflection.
    if defs.contains(&"BLEND_MULTIPLY") {
        let share = ["NVF_SURFACE_BUFFER", "NVF_PBR_REFLECT", "ENVIRONMENT_MAP"].iter().all(|d| defs.contains(d));
        assert_eq!(calls(on, "main_pass_post_lighting_processing").len(), if share { 2 } else { 0 }, "{defs:?}: a factor is not fogged as a colour");
        assert_eq!(calls(on, "apply_fog").len(), if defs.contains(&"NVF_PHYSICAL_PBR") && defs.contains(&"DISTANCE_FOG") { 2 } else { 0 }, "{defs:?}: the factor's fog");
    } else {
        assert!(has_fn(on, "main_pass_post_lighting_processing"), "{defs:?}: the fog");
    }
}

/// The material's switches that change the fragment, each with each other: every pipeline a
/// marked shape can ask for in the world view, on a device with bindless materials.
#[test]
fn every_mix_of_the_materials_switches_compiles_without_the_lighting() {
    const VIEW: &[&str] = &["VIEW_TRANSMISSION_TEXTURE", "DISTANCE_FOG", "DEPTH_PREPASS", "BINDLESS", "NVF_SURFACE_WEATHER", "NVF_BLENDED", DEF];
    const SWITCHES: [&str; 3] = ["NVF_SOFT_FADE", "FIRST_PERSON_DEPTH", "NIF_MAY_DISCARD"];
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    for blend in [ALPHA, ADDED, MULTIPLIED] {
        for set in 0..1usize << SWITCHES.len() {
            let mut defs = joined(&[VIEW, blend]);
            defs.extend(SWITCHES.iter().enumerate().filter(|(i, _)| (set >> i) & 1 == 1).map(|(_, d)| *d));
            // A multiplied shape is not faded (nif_material.rs `soft_intersections`).
            if blend == MULTIPLIED && defs.contains(&"NVF_SOFT_FADE") {
                continue;
            }
            assert_unlit(&compiler.compile(NIF, &defs), &defs);
            if blend == ADDED {
                defs.push("ADD_LINEAR");
                assert_unlit(&compiler.compile(NIF, &defs), &defs);
            }
        }
    }
}

/// The same defs with and without `NVF_UNLIT`: the lighting goes, the other steps stay.
fn assert_only_the_lighting_goes(compiler: &mut Compiler, defs: &[&'static str]) {
    let off = compiler.compile(NIF, defs);
    let on = compiler.compile(NIF, &joined(&[defs, &[DEF]]));
    assert_unlit(&on, defs);
    // The full shader has it, so the names above are the right ones.
    for name in ["apply_pbr_lighting", "sample_directional_cascade"] {
        assert!(has_fn(&off, name), "{defs:?}: `{name}` lights the shapes that can be lit");
    }
    assert!(texture_reads(&off, "pbr_input_from_standard_material") > 1, "{defs:?}: the lit material's textures");
    assert!(on.wgsl.len() < off.wgsl.len(), "{defs:?}");
    assert_eq!(discards(&on), discards(&off), "{defs:?}: the fragments dropped");
    for name in ["main_pass_post_lighting_processing", "apply_fog", "soft_fade", "add_display", "multiply_factor", "blended_draws_nothing", "holes_alpha", "blend_colour_scale"] {
        assert_eq!(calls(&on, name), calls(&off, name), "{defs:?}: `{name}`");
    }
}

/// What a view, a run's settings and the pipeline add, in the original's lighting. Not
/// TONEMAP_IN_SHADER (the Glow setting off): Bevy's tone mapping is not among the sources the
/// compiler here has (as in surface_buffer.rs); nif_material.rs holds the two copies of the
/// unlit colour, which it changes, to each other line by line.
#[test]
fn only_the_lighting_goes_from_the_original_look() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    const VIEW: &[&str] = &["VIEW_TRANSMISSION_TEXTURE", "NVF_BLENDED"];
    const EXTRAS: [&[&str]; 10] = [
        &[],
        // The world view: dust and smoke, their fade read from the depth prepass.
        &["DISTANCE_FOG", "DEPTH_PREPASS", "NVF_SOFT_FADE", "NVF_SURFACE_WEATHER"],
        &["DISTANCE_FOG", "DEPTH_PREPASS", "NVF_SOFT_FADE", "BINDLESS", "NVF_HDR"],
        // A view without a depth prepass (the scope's picture, the mirrored water).
        &["DISTANCE_FOG", "NVF_SOFT_FADE"],
        // Reflections and the surface buffer.
        &["DISTANCE_FOG", "ENVIRONMENT_MAP", "NVF_PBR_REFLECT", "NVF_SURFACE_BUFFER"],
        // An overlay, which is a decal: the ambient occlusion's debug view.
        &["DISTANCE_FOG", "DEPTH_PREPASS", "NVF_AMBIENT_OCCLUSION", "NIF_MAY_DISCARD"],
        // A muzzle flash.
        &["DISTANCE_FOG", "DEPTH_PREPASS", "NVF_SOFT_FADE", "FIRST_PERSON_DEPTH", "NVF_SURFACE_BUFFER"],
        &["DISTANCE_FOG", "DEPTH_PREPASS", "NVF_SUN_VISIBILITY", "NVF_CLOUD_VISIBILITY", "NVF_TERRAIN_VISIBILITY", "NVF_NO_AMBIENT_SPEC"],
        // A shape that fades in or out with its cell.
        &["DISTANCE_FOG", "VISIBILITY_RANGE_DITHER"],
        &["DISTANCE_FOG", "NIF_MAY_DISCARD", "NVF_ADD_SHOW_COPY"],
    ];
    for blend in [ALPHA, ADDED, MULTIPLIED] {
        for extra in EXTRAS {
            if blend == MULTIPLIED && extra.contains(&"NVF_SOFT_FADE") {
                continue;
            }
            assert_only_the_lighting_goes(&mut compiler, &joined(&[VIEW, blend, extra]));
        }
    }
    // A shape that writes depth keeps its fragments (nif_material.rs `blended_discard`).
    assert_only_the_lighting_goes(&mut compiler, &joined(&[&["VIEW_TRANSMISSION_TEXTURE", "DISTANCE_FOG", "DEPTH_PREPASS", "NVF_SOFT_FADE"], ALPHA]));
}

/// The same under Physical lighting, with subsurface scattering on for the run. The lit
/// surface's normal map, which that look also reads for its roughness, is not read either.
#[test]
fn only_the_lighting_goes_from_the_physical_look() {
    let mut compiler = Compiler::for_run(true, true, false, true);
    const VIEW: &[&str] = &["VIEW_TRANSMISSION_TEXTURE", "NVF_BLENDED", "NVF_PHYSICAL_PBR", "DISTANCE_FOG"];
    const EXTRAS: [&[&str]; 3] = [&[], &["DEPTH_PREPASS", "NVF_SOFT_FADE", "NVF_SURFACE_WEATHER"], &["ENVIRONMENT_MAP", "NVF_PBR_METAL", "DEPTH_PREPASS", "NVF_SOFT_FADE"]];
    for blend in [ALPHA, ADDED, MULTIPLIED] {
        for extra in EXTRAS {
            if blend == MULTIPLIED && extra.contains(&"NVF_SOFT_FADE") {
                continue;
            }
            let defs = joined(&[VIEW, blend, extra]);
            assert_only_the_lighting_goes(&mut compiler, &defs);
            let on = compiler.compile(NIF, &joined(&[&defs, &[DEF]]));
            assert!(!has_fn(&on, "normal_map_texel"), "{defs:?}: the normal map is read for nothing");
        }
    }
}
