//! The vertex shader that makes particle squares from records (nvf-assets
//! particle_quads.wesl), composed through Bevy's shader cache and validated by Naga for the
//! passes blended and cut-out particles are drawn in. It has to hand on what bevy_pbr's own
//! vertex shader hands on for a mesh, since the fragment shaders after it are the ordinary
//! shapes', and may read only what the mesh group has for it. No render device is created.

mod support;
use support::{Compiled, Compiler};

const QUADS: &str = "nvf_assets/particle_quads.wesl";

fn vertex_entry(compiled: &Compiled) -> (usize, &naga::EntryPoint) {
    compiled
        .module
        .entry_points
        .iter()
        .enumerate()
        .find(|(_, e)| e.stage == naga::ShaderStage::Vertex && e.name == "vertex")
        .expect("a vertex entry point")
}

/// The vertex shader's outputs: each one's name and where it goes (a location with how it is
/// interpolated, or a builtin; for the position also whether it is invariant).
fn outputs(compiled: &Compiled) -> Vec<(String, String)> {
    let result = vertex_entry(compiled).1.function.result.as_ref().expect("vertex output");
    let naga::TypeInner::Struct { members, .. } = &compiled.module.types[result.ty].inner else {
        panic!("the vertex shader returns its IO struct");
    };
    members.iter().map(|m| (m.name.clone().unwrap_or_default(), format!("{:?}", m.binding))).collect()
}

#[test]
fn it_hands_on_what_a_meshs_vertex_shader_does() {
    let mut compiler = Compiler::with_ambient_occlusion_hook();
    for (ordinary, defs) in [
        ("bevy_pbr/render/mesh.wesl", &[][..]),
        ("bevy_pbr/render/mesh.wesl", &["VISIBILITY_RANGE_DITHER"][..]),
        ("bevy_pbr/prepass/prepass.wesl", &["PREPASS_PIPELINE", "DEPTH_PREPASS"][..]),
        ("bevy_pbr/prepass/prepass.wesl", &["PREPASS_PIPELINE", "MOTION_VECTOR_PREPASS"][..]),
        ("bevy_pbr/prepass/prepass.wesl", &["PREPASS_PIPELINE", "UNCLIPPED_DEPTH_ORTHO_EMULATION"][..]),
        (
            "bevy_pbr/prepass/prepass.wesl",
            &["PREPASS_PIPELINE", "NORMAL_PREPASS", "NORMAL_PREPASS_OR_DEFERRED_PREPASS", "MOTION_VECTOR_PREPASS"][..],
        ),
    ] {
        let quads = compiler.compile(QUADS, defs);
        let mesh = compiler.compile(ordinary, defs);
        assert_eq!(outputs(&quads), outputs(&mesh), "{defs:?}");

        // The mesh group's bindings it reads are among the unified layout's (bevy_pbr
        // render/mesh_bindings.rs), the records at 10 with them.
        let info = quads.info.get_entry_point(vertex_entry(&quads).0);
        let read: Vec<(u32, bool)> = quads
            .module
            .global_variables
            .iter()
            .filter(|(handle, _)| !info[*handle].is_empty())
            .filter_map(|(_, v)| {
                let at = v.binding.as_ref().filter(|b| b.group == 2)?;
                Some((at.binding, v.name.as_deref().is_some_and(|n| n.contains("nvf_quad_records"))))
            })
            .collect();
        assert!(read.iter().all(|(at, _)| [0, 1, 6, 9, 10].contains(at)), "{defs:?}: {read:?}");
        let records: Vec<u32> = read.iter().filter(|(_, records)| *records).map(|(at, _)| *at).collect();
        assert_eq!(records, vec![10], "{defs:?}: the records");
    }
}
