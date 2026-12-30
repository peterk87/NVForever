// SpeedTree trees (tree.rs): vertex shader for the bark (TREE_BARK) and the leaf cards
// (TREE_LEAVES), used for the main pass and the prepass (depth, shadows) so both see the
// same motion.
//
// Leaf cards: each card's four vertices sit at the leaf's position; UV_1 holds the
// corner's offset in the card's plane (local units, x right, y up). The card is spread
// in the plane of the view, so it always faces the camera (and, in the shadow pass, the
// light).
//
// Distant tree billboards (TREE_BILLBOARD, treelod.rs): every vertex of a card sits at
// the tree's foot; UV_1 holds the corner's offset (x right, y up, game units). The card
// stands upright and turns about the vertical towards the camera (the view position, so
// each tree faces it on its own). The wind uniform is zero for them.
//
// A far tree on one card (TREE_FAR, tree_far.rs): UV_1 holds a corner's offset (local units, x
// right of the trunk's axis, y up). The card stands upright on that axis and turns to the
// camera. Its textures hold FAR_HEADINGS pictures of the tree, seen from all around, FAR_ACROSS
// in a row; UV_0 is the corner's place in one picture. The card is cut into pieces, whose number
// times two is added to UV_0's x.
//
// Wind: the whole tree rocks along the wind, more the higher a point is; leaf cards also
// rustle (flutter and tilt), each with its own phase. Speeds come from the TREE record's
// rock and rustle speeds and strength from the weather's wind speed; amplitudes and the
// mapping to frequencies are chosen by eye (speedtree.md §6).
//
// The fragment shader (leaf cards, billboards and far trees' cards, main pass) is Bevy's
// standard one with the sun's shadow taken outside the crown on leaf cards (NVF_CROWN_SHADOW),
// a far tree's own normals (TREE_FAR) and soft cut-out edges where the view is multisampled
// (SOFT_EDGES; nvf_assets nif_material.rs `soft_edges`).

import bevy_pbr::{
    render::mesh_functions,
    render::mesh_view_bindings::view,
    render::view_transformations::position_world_to_clip,
};
import bevy_render::globals::Globals;
@if(PREPASS_PIPELINE) import bevy_pbr::prepass::io::{Vertex, VertexOutput};
@if(!PREPASS_PIPELINE) import bevy_pbr::render::forward_io::{Vertex, VertexOutput, FragmentOutput};
@if(!PREPASS_PIPELINE) import bevy_pbr::render::mesh_view_bindings::globals;
@if(!PREPASS_PIPELINE) import bevy_pbr::render::pbr_fragment::pbr_input_from_standard_material;
@if(!PREPASS_PIPELINE) import bevy_pbr::render::pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing};
@if(!PREPASS_PIPELINE && VISIBILITY_RANGE_DITHER) import bevy_pbr::render::pbr_functions::visibility_range_dither;
@if(!PREPASS_PIPELINE && TREE_FAR) import bevy_pbr::render::pbr_bindings;
@if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS) import bevy_pbr::prepass::bindings::previous_view_uniforms;
// NVForever surface buffer, the general writer's encoding (#8634).
@if(NVF_SURFACE_BUFFER && !PREPASS_PIPELINE) import nvf_assets::surface_buffer::{nvf_surface_0, nvf_surface_1, MARK_NONE, KIND_FOLIAGE};
// The prepass view bind group holds the globals at binding 1 (the main pass at 11).
@if(PREPASS_PIPELINE) @group(0) @binding(1) var<uniform> globals: Globals;

struct TreeWind {
    // xyz: wind direction (world, horizontal, unit); w: strength 0-1.
    wind: vec4<f32>,
    // x: unused; y: rock angular speed; z: rustle angular speed (rad/s); w: tree
    // height in local units.
    motion: vec4<f32>,
    previous_wind: vec4<f32>,
    change_frame: vec4<u32>,
    // Leaf cards: the crown sphere (local units: centre xyz, radius w) for the sun's
    // shadow (NVF_CROWN_SHADOW); zero elsewhere.
    crown: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> tree_wind: TreeWind;
// The normals of a far tree's pictures (local space, 0 to 1 for -1 to 1), placed as its colours.
@if(TREE_FAR) @group(constants::MATERIAL_BIND_GROUP) @binding(101) var far_normals: texture_2d<f32>;

// How far the top of the tree moves along the wind, as a fraction of its height, at
// full strength [tuned by eye].
const ROCK: f32 = 0.25;
// Leaf flutter along the wind (fraction of the card size) and tilt (radians) at full
// strength [tuned by eye].
const FLUTTER: f32 = 0.08;
const TILT: f32 = 0.35;

// World-space offset of a point `local` (game space, z up) of the tree placed by
// `world_from_local`.
fn rock(world_from_local: mat4x4<f32>, local: vec3<f32>, wind: vec4<f32>, time: f32) -> vec3<f32> {
    let origin = world_from_local[3].xyz;
    let scale = length(world_from_local[0].xyz);
    let height = max(tree_wind.motion.w, 1e-4);
    let h = clamp(local.z / height, 0.0, 1.5);
    // Each tree has its own phase, from where it stands.
    let phase = dot(origin.xz, vec2<f32>(0.0131, 0.0173));
    // Seconds since start-up (wraps after an hour: one jump in the motion per hour).
    let t = time * tree_wind.motion.y;
    // Leaning with the wind, plus two unrelated swings.
    let swing = 0.5 + 0.35 * sin(t + phase) + 0.15 * sin(2.31 * t + 1.7 * phase);
    return wind.xyz * (wind.w * ROCK * h * h * height * scale * swing);
}

// Lighter distant plants (TREE_THIN, far_plants.rs): farther than THIN_NEAR game units from the
// eye, a crown has fewer and larger leaf cards [design]. A shrub has some 2,000 cards, each a few
// pixels wide there, and every one still costs its vertices and at least a 2 x 2 block of
// fragments. At the distance d a card is kept with the chance f = THIN_NEAR / d (at least
// THIN_MIN) and drawn 1 / sqrt(f) times as large, so the crown covers about as much. Which cards
// are kept follows from a hash of their places, so every pass and every frame agree. A card about
// to go shrinks to a point first, over the last THIN_EDGE of its f, so none disappears at once.
const THIN_NEAR: f32 = 3072.0;
const THIN_MIN: f32 = 0.06;
const THIN_EDGE: f32 = 0.2;

// 0 to 1 from the bits of `p`.
fn card_hash(p: vec3<f32>) -> f32 {
    var h = (bitcast<u32>(p.x) * 747796405u) ^ (bitcast<u32>(p.y) * 2891336453u) ^ (bitcast<u32>(p.z) * 277803737u);
    h = (h ^ (h >> 16u)) * 2246822519u;
    h = (h ^ (h >> 13u)) * 3266489917u;
    h = h ^ (h >> 16u);
    return f32(h >> 8u) / 16777216.0;
}

// How many times as large the leaf card at `local` is drawn, on the tree at `origin` (world):
// 1 near, 0 when it is dropped. Only sun cascades use texel size.
// [design] 2.4 / 1.25 = 1.92 game units per texel before the first card shrinks.
const THIN_TEXEL: f32 = 2.4;
@if(NVF_SHADOW_THIN)
fn card_keep(local: vec3<f32>, origin: vec3<f32>) -> f32 {
    let whole = 1.0 / (1.0 - THIN_EDGE);
    let f = clamp(THIN_TEXEL * 0.5 * view.viewport.z * abs(view.clip_from_view[0][0]), THIN_MIN, whole);
    if f >= whole {
        return 1.0;
    }
    return saturate((f - card_hash(local)) / (THIN_EDGE * f)) / sqrt(min(f, 1.0));
}
@if(!TREE_THIN && !NVF_SHADOW_THIN)
fn card_keep(local: vec3<f32>, origin: vec3<f32>) -> f32 {
    return 1.0;
}
@if(TREE_THIN && !NVF_SHADOW_THIN)
fn card_keep(local: vec3<f32>, origin: vec3<f32>) -> f32 {
    if view.clip_from_view[3][3] == 1.0 {
        return 1.0;
    }
    let f = clamp(THIN_NEAR / max(distance(origin, view.world_position.xyz), 1.0), THIN_MIN, 1.0);
    if f >= 1.0 {
        return 1.0;
    }
    return saturate((f - card_hash(local)) / (THIN_EDGE * f)) / sqrt(f);
}

const FAR_HEADINGS: f32 = 16.0;
const FAR_ACROSS: u32 = 4u;

// Where the camera at `eye` (world) lies from a far tree, along the tree's own x and y axes (any
// length: only the direction counts).
@if(TREE_FAR)
fn far_eye(world_from_local: mat4x4<f32>, eye: vec3<f32>) -> vec2<f32> {
    return (transpose(mat3x3<f32>(world_from_local[0].xyz, world_from_local[1].xyz, world_from_local[2].xyz)) * (eye - world_from_local[3].xyz)).xy;
}

// The world place of the corner `corner` (UV_1) of a far tree's card, turned to `eye` (`far_eye`).
@if(TREE_FAR)
fn far_place(world_from_local: mat4x4<f32>, eye: vec2<f32>, corner: vec2<f32>) -> vec3<f32> {
    let flat = select(vec2<f32>(1.0, 0.0), eye / max(length(eye), 1e-6), dot(eye, eye) > 1e-12);
    return (world_from_local * vec4<f32>(-flat.y * corner.x, flat.x * corner.x, corner.y, 1.0)).xyz;
}

// The texture coordinate for `uv` (UV_0) in the picture taken from nearest to `eye` (`far_eye`).
// Each piece of each tree's card passes from one picture to the next at an angle of its own, up
// to half a step early or late, so that a tree never changes as a whole.
@if(TREE_FAR)
fn far_uv(origin: vec3<f32>, eye: vec2<f32>, uv: vec2<f32>) -> vec2<f32> {
    let piece = floor(uv.x * 0.5);
    let turned = atan2(eye.y, eye.x) * FAR_HEADINGS / 6.283185307;
    let own = card_hash(vec3<f32>(piece + 1.0, origin.x, origin.z)) - 0.5;
    let k = u32(i32(round(turned + own)) + 2 * i32(FAR_HEADINGS)) % u32(FAR_HEADINGS);
    let cell = vec2<f32>(f32(k % FAR_ACROSS), f32(k / FAR_ACROSS));
    return (cell + vec2<f32>(uv.x - 2.0 * piece, uv.y)) / f32(FAR_ACROSS);
}

@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    var out: VertexOutput;
    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    // Each triangle uses just one card, with one position shared by all
    // corners (tree.rs leaf_indices). At zero size it covers no samples.
    @if(NVF_LEAF_ZERO && TREE_LEAVES && VERTEX_UVS_B) let keep = card_keep(vertex.position, world_from_local[3].xyz);
    @if(NVF_LEAF_ZERO && TREE_LEAVES && VERTEX_UVS_B) if keep == 0.0 {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    let base = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(vertex.position, 1.0)).xyz;
    var world = base + rock(world_from_local, vertex.position, tree_wind.wind, globals.time);

    // Bevy space: y is up. Right = up x (towards the camera, flattened).
    @if(TREE_BILLBOARD && VERTEX_UVS_B) let to_cam = view.world_position.xyz - base;
    @if(TREE_BILLBOARD && VERTEX_UVS_B) var flat = vec2<f32>(to_cam.x, to_cam.z);
    @if(TREE_BILLBOARD && VERTEX_UVS_B) var right = vec3<f32>(1.0, 0.0, 0.0);
    @if(TREE_BILLBOARD && VERTEX_UVS_B) if (dot(flat, flat) > 1e-6) {
        flat = normalize(flat);
        right = vec3<f32>(flat.y, 0.0, -flat.x);
    }
    @if(TREE_BILLBOARD && VERTEX_UVS_B) world += right * vertex.uv_b.x + vec3<f32>(0.0, vertex.uv_b.y, 0.0);
    @if(TREE_BILLBOARD && VERTEX_UVS_B) out.uv_b = vertex.uv_b;

    @if(TREE_FAR && VERTEX_UVS_B) let eye = far_eye(world_from_local, view.world_position.xyz);
    @if(TREE_FAR && VERTEX_UVS_B) world = far_place(world_from_local, eye, vertex.uv_b)
        + rock(world_from_local, vec3<f32>(0.0, 0.0, vertex.uv_b.y), tree_wind.wind, globals.time);
    @if(TREE_FAR && VERTEX_UVS_B) out.uv_b = vertex.uv_b;

    // Rustle: each card (all four corners share its position) gets its own phase.
    @if(!NVF_LEAF_ZERO && TREE_LEAVES && VERTEX_UVS_B) let keep = card_keep(vertex.position, world_from_local[3].xyz);
    @if(TREE_LEAVES && VERTEX_UVS_B) let s = length(world_from_local[0].xyz) * keep;
    @if(TREE_LEAVES && VERTEX_UVS_B) let phase = dot(vertex.position, vec3<f32>(311.7, 173.3, 237.1));
    @if(TREE_LEAVES && VERTEX_UVS_B) let r = sin(globals.time * tree_wind.motion.z + phase);
    @if(TREE_LEAVES && VERTEX_UVS_B) let a = tree_wind.wind.w * TILT * r;
    @if(TREE_LEAVES && VERTEX_UVS_B) let c = cos(a);
    @if(TREE_LEAVES && VERTEX_UVS_B) let sn = sin(a);
    @if(TREE_LEAVES && VERTEX_UVS_B) let corner = vec2<f32>(c * vertex.uv_b.x - sn * vertex.uv_b.y, sn * vertex.uv_b.x + c * vertex.uv_b.y);
    @if(TREE_LEAVES && VERTEX_UVS_B) let size = length(vertex.uv_b);
    @if(TREE_LEAVES && VERTEX_UVS_B) let right = view.world_from_view[0].xyz;
    @if(TREE_LEAVES && VERTEX_UVS_B) let up = view.world_from_view[1].xyz;
    @if(TREE_LEAVES && VERTEX_UVS_B) world += (right * corner.x + up * corner.y) * s;
    @if(TREE_LEAVES && VERTEX_UVS_B) world += tree_wind.wind.xyz * (tree_wind.wind.w * FLUTTER * size * s * r);
    @if(TREE_LEAVES && VERTEX_UVS_B) out.uv_b = vertex.uv_b;

    out.world_position = vec4<f32>(world, 1.0);
    out.position = position_world_to_clip(world);
    @if(VERTEX_UVS_A) out.uv = vertex.uv;
    @if(TREE_FAR && VERTEX_UVS_A && VERTEX_UVS_B) out.uv = far_uv(world_from_local[3].xyz, eye, vertex.uv);
    @if(TREE_BARK && VERTEX_UVS_B) out.uv_b = vertex.uv_b;

    @if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) out.unclipped_depth = out.position.z;
    @if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) out.position.z = min(out.position.z, 1.0);
    @if(PREPASS_PIPELINE && NORMAL_PREPASS_OR_DEFERRED_PREPASS && VERTEX_NORMALS) out.world_normal = mesh_functions::mesh_normal_local_to_world(vertex.normal, vertex.instance_index);
    @if(PREPASS_PIPELINE && NORMAL_PREPASS_OR_DEFERRED_PREPASS && !VERTEX_NORMALS) out.world_normal = view.world_from_view[2].xyz;
    @if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS) {
        let previous_model = mesh_functions::get_previous_world_from_local(vertex.instance_index);
        let previous_base = mesh_functions::mesh_position_local_to_world(previous_model, vec4(vertex.position, 1.0)).xyz;
        let previous_time_unwrapped = globals.time - globals.delta_time;
        let previous_time = select(previous_time_unwrapped, previous_time_unwrapped + 3600.0, previous_time_unwrapped < 0.0);
        let wind = select(tree_wind.wind, tree_wind.previous_wind, globals.frame_count == tree_wind.change_frame.x);
        var previous_world = previous_base + rock(previous_model, vertex.position, wind, previous_time);
        @if(TREE_FAR && VERTEX_UVS_B) {
            let v = previous_view_uniforms.view_from_world;
            let camera = -(transpose(mat3x3(v[0].xyz, v[1].xyz, v[2].xyz)) * v[3].xyz);
            previous_world = far_place(previous_model, far_eye(previous_model, camera), vertex.uv_b)
                + rock(previous_model, vec3<f32>(0.0, 0.0, vertex.uv_b.y), wind, previous_time);
        }
        @if((TREE_BILLBOARD || TREE_LEAVES) && VERTEX_UVS_B) {
            let v = previous_view_uniforms.view_from_world;
            let rotation = transpose(mat3x3(v[0].xyz, v[1].xyz, v[2].xyz));
            @if(TREE_BILLBOARD) {
                let camera = -(rotation * v[3].xyz);
                let to_camera = camera - previous_base;
                var previous_flat = vec2(to_camera.x, to_camera.z);
                var previous_right = vec3(1.0, 0.0, 0.0);
                if dot(previous_flat, previous_flat) > 1e-6 {
                    previous_flat = normalize(previous_flat);
                    previous_right = vec3(previous_flat.y, 0.0, -previous_flat.x);
                }
                previous_world += previous_right * vertex.uv_b.x + vec3(0.0, vertex.uv_b.y, 0.0);
            }
            @if(TREE_LEAVES) {
                let scale = length(previous_model[0].xyz) * keep;
                let previous_phase = dot(vertex.position, vec3(311.7, 173.3, 237.1));
                let rustle = sin(previous_time * tree_wind.motion.z + previous_phase);
                let angle = wind.w * TILT * rustle;
                let previous_c = cos(angle);
                let previous_sn = sin(angle);
                let previous_corner = vec2(previous_c * vertex.uv_b.x - previous_sn * vertex.uv_b.y, previous_sn * vertex.uv_b.x + previous_c * vertex.uv_b.y);
                previous_world += (rotation[0] * previous_corner.x + rotation[1] * previous_corner.y) * scale;
                previous_world += wind.xyz * (wind.w * FLUTTER * length(vertex.uv_b) * scale * rustle);
            }
        }
        out.previous_world_position = vec4(previous_world, 1.0);
    }
    @if(!PREPASS_PIPELINE && VERTEX_NORMALS) {
        var wn = mesh_functions::mesh_normal_local_to_world(vertex.normal, vertex.instance_index);
        // Canopy shading (Physical lighting): a leaf card's normal bent out toward its
        // corners, so a card reads as part of a rounded clump [design, #3828's branch].
        @if(!PREPASS_PIPELINE && TREE_LEAVES && VERTEX_UVS_B && NVF_CANOPY) {
            wn = normalize(wn + (right * corner.x + up * corner.y) * (0.28 / max(size, 1.0)));
        }
        out.world_normal = wn;
    }

    @if(VERTEX_COLORS) out.color = vertex.color;
    @if(VERTEX_OUTPUT_INSTANCE_INDEX) out.instance_index = vertex.instance_index;
    @if(VISIBILITY_RANGE_DITHER) out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(
        vertex.instance_index, world_from_local[3]);
    return out;
}

@if(!PREPASS_PIPELINE) @fragment
fn fragment(
    in: VertexOutput,
    @builtin(front_facing) is_front: bool,
) -> FragmentOutput {
    @if(!PREPASS_PIPELINE && VISIBILITY_RANGE_DITHER && !NVF_FADED_IN_PREPASS) visibility_range_dither(in.position, in.visibility_range_dither);
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    // A far tree is lit with the normals of its leaves and wood, not with the card's. The same
    // sampler as the colours': both textures are made alike (tree_far.rs).
    @if(!PREPASS_PIPELINE && TREE_FAR) {
        let own = textureSampleBias(far_normals, pbr_bindings::base_color_sampler, in.uv, view.mip_bias).xyz * 2.0 - 1.0;
        let normal = normalize(mesh_functions::mesh_normal_local_to_world(own, in.instance_index));
        pbr_input.world_normal = normal;
        pbr_input.N = normal;
    }
    // The share of the pixel's samples the leaf covers: 1 at the cutoff and above, falling
    // to 0 within a pixel outside it.
    @if(!PREPASS_PIPELINE && SOFT_EDGES) let edge_alpha = pbr_input.material.base_color.a;
    @if(!PREPASS_PIPELINE && SOFT_EDGES) let edge = saturate((edge_alpha - pbr_input.material.alpha_cutoff) / max(fwidth(edge_alpha), 0.0001) + 1.0);
    @if(!PREPASS_PIPELINE && SOFT_EDGES) if edge <= 0.0 {
        discard;
    }
    @if(!PREPASS_PIPELINE && SOFT_EDGES) pbr_input.material.base_color.a = 1.0;
    // PREPASS_COVERAGE (nvf_assets `soft_edges`): the depth prepass wrote the card on the
    // samples it covers and the depth test is for equality: nothing to test here.
    @if(!PREPASS_PIPELINE && PREPASS_COVERAGE) pbr_input.material.base_color.a = 1.0;
    @if(!PREPASS_PIPELINE && !SOFT_EDGES && !PREPASS_COVERAGE) pbr_input.material.base_color = alpha_discard(pbr_input.material.flags, pbr_input.material.alpha_cutoff, pbr_input.material.base_color);
    // Leaf cards receive no shadows (tree.rs `spawn`); the sun's comes from where its ray
    // leaves the crown (vendored bevy_pbr pbr_functions.wesl, "crown shadow"), the crown
    // rocking with the tree.
    @if(!PREPASS_PIPELINE && NVF_CROWN_SHADOW) {
        let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
        let crown = tree_wind.crown.xyz;
        let centre = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(crown, 1.0)).xyz
            + rock(world_from_local, crown, tree_wind.wind, globals.time);
        pbr_input.nvf_crown = vec4<f32>(centre, tree_wind.crown.w * length(world_from_local[0].xyz));
    }
    var out: FragmentOutput;
    out.color = apply_pbr_lighting(pbr_input);
    // [design, #8634] NVForever surface buffer, the general writer (nvf_assets
    // surface_buffer.wesl): the normal and perceptual roughness the call above lit with, mark 0, W
    // 0; foliage (this fragment serves leaf cards and billboards alone; the bark is drawn by
    // Bevy's own material).
    @if(NVF_SURFACE_BUFFER && !PREPASS_PIPELINE) {
        out.nvf_surface_0 = nvf_surface_0(pbr_input.N, pbr_input.material.perceptual_roughness, MARK_NONE);
        out.nvf_surface_1 = nvf_surface_1(vec3(0.0), KIND_FOLIAGE);
    }
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    @if(!PREPASS_PIPELINE && SOFT_EDGES) out.color.a = edge;
    return out;
}
