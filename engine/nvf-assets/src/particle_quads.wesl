// Particle squares made from one record each (particle_quads.rs, whose module notes say what is
// sent and when): the vertex shader of the main pass and of the prepass for the shared meshes of
// nameless squares. It fills what bevy_pbr's own vertex shaders (render/mesh.wesl,
// prepass/prepass.wesl) fill for a mesh with positions, normals, one texture coordinate and
// colours, so everything after it (blending, light, the soft edges, the cut-outs' prepass) is the
// ordinary shapes' own.
//
// A square's corners are what `ParticleGeometry::rebuild` (nvforever particles.rs) writes into a
// mesh: lower left, lower right, upper right, upper left, in the camera's right and up.

import bevy_pbr::{
    render::mesh_functions,
    render::view_transformations::position_world_to_clip,
};
@if(PREPASS_PIPELINE) import bevy_pbr::prepass::io::VertexOutput;
@if(!PREPASS_PIPELINE) import bevy_pbr::render::forward_io::VertexOutput;

// bevy_pbr's mesh group has this buffer where the device has room for it (render/mesh_bindings.rs,
// `MeshLayouts::nvf_quad_records`). Words, not a structure: a whole number read as a float may lose
// its bits.
@group(2) @binding(10) var<storage, read> nvf_quad_records: array<u32>;

struct QuadVertex {
    @builtin(instance_index) instance_index: u32,
    // The square's number in its mesh times four, plus the corner.
    @location(0) corner: u32,
}

const WORDS: u32 = 13u;
const COUNT_BITS: u32 = 14u;

fn float_at(word: u32) -> f32 {
    return bitcast<f32>(nvf_quad_records[word]);
}

fn vec3_at(word: u32) -> vec3<f32> {
    return vec3<f32>(float_at(word), float_at(word + 1u), float_at(word + 2u));
}

@vertex
fn vertex(vertex: QuadVertex) -> VertexOutput {
    var out: VertexOutput;
    // The system's own record: the camera's right, up and back, the point its entity stands at
    // (all in the space of the entity's parent), how many squares it has and where they start.
    let system = mesh_functions::get_tag(vertex.instance_index) * WORDS;
    let first_and_count = nvf_quad_records[system + 12u];
    let quad = vertex.corner >> 2u;
    if quad >= (first_and_count & ((1u << COUNT_BITS) - 1u)) {
        // The mesh has more squares than the system: all four corners at one point outside the
        // view, which draws nothing.
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let right = vec3_at(system);
    let up = vec3_at(system + 3u);
    let centre = vec3_at(system + 9u);

    let record = ((first_and_count >> COUNT_BITS) + quad) * WORDS;
    let across = float_at(record + 3u);
    let along = float_at(record + 4u);
    let x = right * across + up * along;
    let y = up * across - right * along;
    let corner = vertex.corner & 3u;
    let to_the_right = corner == 1u || corner == 2u;
    let to_the_top = corner >= 2u;
    let position = (vec3_at(record) - centre) + select(-x, x, to_the_right) + select(-y, y, to_the_top);

    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    out.world_position = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(position, 1.0));
    out.position = position_world_to_clip(out.world_position.xyz);

@if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) {
    out.unclipped_depth = out.position.z;
    out.position.z = min(out.position.z, 1.0);
}

@if(!PREPASS_PIPELINE && VERTEX_NORMALS)
    out.world_normal = mesh_functions::mesh_normal_local_to_world(vec3_at(system + 6u), vertex.instance_index);
@if(PREPASS_PIPELINE && NORMAL_PREPASS_OR_DEFERRED_PREPASS && VERTEX_NORMALS)
    out.world_normal = mesh_functions::mesh_normal_local_to_world(vec3_at(system + 6u), vertex.instance_index);

@if(VERTEX_UVS_A) {
    // The top of a texture is its smaller v.
    let u = float_at(record + 5u);
    let w = float_at(record + 6u);
    let v = float_at(record + 7u);
    let h = float_at(record + 8u);
    out.uv = vec2<f32>(select(u, u + w, to_the_right), select(v + h, v, to_the_top));
}

@if(VERTEX_COLORS)
    out.color = vec4<f32>(vec3_at(record + 9u), float_at(record + 12u));

@if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS)
    // The meshes that were rewritten each frame had no memory of where a particle was: only the
    // world's own motion counts, as then. (The entity's own last place says where the whole
    // system's middle was, not this particle.)
    out.previous_world_position = out.world_position;

@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = vertex.instance_index;

@if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(vertex.instance_index, world_from_local[3]);

    return out;
}
