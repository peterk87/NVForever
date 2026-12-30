// Grass (grass.rs): vertex shader for the main pass and the prepass (depth), so both see
// the same motion, and the main pass's fragment shader.
//
// Two vertex entries, one for each way grass.rs draws (its module notes), ending in the same
// code (`grass_vertex`):
//
// - Merged (no GRASS_INSTANCED): a mesh holds every plant of one type in a quarter of a
//   cell, each plant's copy of the model placed, coloured and given its normal on the CPU.
//   UV_1 holds, per vertex, the sway weight (the model's vertex alpha: 0 at the foot, more
//   towards the tips) and the height above the plant's foot (game units); the colour's alpha
//   the way to the plant's foot (`foot_of`).
// - Instanced (GRASS_INSTANCED): a chunk of up to 256 plants of one shape is drawn with a
//   shared index mesh whose one attribute names the plant within the chunk (high 16 bits)
//   and the model vertex (low 16 bits). The chunk's mesh tag is where its plants' records
//   start in `grass_plants`; the model's vertices are in `grass_proto`. The entry places the
//   model vertex as grass.rs `plant_transform` does (scaled, turned about the vertical,
//   leaned onto the slope where the type fits to it, moved to the plant's spot) and makes
//   what the merged meshes carried: the same UV_1, the colour times the plant's shade, the
//   ground's normal or (GRASS_TUFT_NORMALS, Physical lighting) the tuft's
//   (`grass_canopy_normal`, grass.rs's), and the plant's foot. A record whose scales are both
//   0 holds no plant: its vertices go outside the clip volume.
//
// Wind: a vertex moves along the wind by its sway weight × the wind's magnitude, in waves
// that travel across the ground, so neighbouring plants move nearly together and distant
// ones do not. The wave speed comes from the grass type's wave period and the magnitude
// from the weather's wind speed (grass.md §5).
//
// Distance: beyond the grass distance the plants sink into the ground, each vertex by its
// own height (so the plant flattens) and a little more, over the fade range. The game
// fades its grass out over that range; how it does so is not known (grass.md §5).
//
// Edges (fragment, GRASS_COVERAGE: the view is multisampled): the texture's alpha is cut
// at the model's alpha-test threshold, as in the depth prepass, but texels below the
// threshold are not dropped: they cover a share of the pixel's samples, alpha / threshold
// (alpha to coverage). Strands end softly instead of in hard steps, and thin strands
// whose alpha the smaller mip levels have averaged down stay visible at a distance. The
// share is 1 wherever the prepass wrote depth, so nothing behind is wrongly hidden.
// Without multisampling the alpha is tested as before.
//
// Light (fragment): lit with the ground's normal (grass.rs), but with the ambient light
// and the sun weighted by `light` (grass.md §5).
//
// Burning (nvf_play grass_fire, docs/design/grass-fire.md): the burn map holds a byte per
// 64-unit patch of the ground, wrapping every 512 patches: 0 untouched, up to 0.5 while
// the patch burns, 0.5 to 1 once it has burnt. A plant turns black over the first half
// (its vertex colour), glows like embers while it burns (fragment), and over the second
// half sinks into the ground the way distant grass does.

import bevy_pbr::{
    render::mesh_functions,
    render::mesh_view_bindings::view,
    render::view_transformations::position_world_to_clip,
};
import bevy_render::globals::Globals;
// The instanced entry has its own vertex input (`GrassVertex`): Bevy's `Vertex` declares a
// position at location 0, which its bucket meshes do not have.
@if(PREPASS_PIPELINE && !GRASS_INSTANCED) import bevy_pbr::prepass::io::Vertex;
@if(PREPASS_PIPELINE) import bevy_pbr::prepass::io::VertexOutput;
@if(!PREPASS_PIPELINE && !GRASS_INSTANCED) import bevy_pbr::render::forward_io::Vertex;
@if(!PREPASS_PIPELINE) import bevy_pbr::render::forward_io::{VertexOutput, FragmentOutput};
@if(!PREPASS_PIPELINE) import bevy_pbr::render::mesh_view_bindings::globals;
@if(!PREPASS_PIPELINE) import bevy_pbr::render::pbr_fragment::pbr_input_from_standard_material;
@if(!PREPASS_PIPELINE) import bevy_pbr::render::pbr_functions::{nvf_apply_pbr_lighting, main_pass_post_lighting_processing};
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS) import bevy_pbr::render::mesh_view_bindings::lights;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS) import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS) import bevy_pbr::render::shadows::fetch_directional_shadow;
// The scrub translucency's sun takes what the surface's own sun takes in the lighting loop
// (pbr_functions.wesl): the contact shadow S, then the sun visibility V = K * min(C, T)
// (sun_visibility.wesl) [design, #6075]. With Ambient occlusion on it also takes the
// occlusion pass's sun contact shadow (ssao_lighting.wesl `nvf_physical_occlusion` .z), as
// the loop's ssao_lighting/hook.rs `PHYSICAL_CONTACT_SHADOW_TEXT` gives the first light.
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS && NVF_AMBIENT_OCCLUSION) import nvforever::ssao_lighting::nvf_physical_occlusion;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS && CONTACT_SHADOWS && DEPTH_PREPASS) import bevy_pbr::render::pbr_functions::calculate_contact_shadow;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS && CONTACT_SHADOWS && DEPTH_PREPASS) import bevy_pbr::render::mesh_view_bindings::contact_shadows_settings;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS && CONTACT_SHADOWS && DEPTH_PREPASS) import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_CONTACT_SHADOWS_ENABLED_BIT;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS && NVF_SUN_VISIBILITY) import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_NVF_OUTDOOR_SUN_BIT;
@if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS && NVF_SUN_VISIBILITY) import nvforever::sun_visibility::nvf_sun_visibility;
@if(!PREPASS_PIPELINE && VISIBILITY_RANGE_DITHER) import bevy_pbr::render::pbr_functions::visibility_range_dither;
@if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS) import bevy_pbr::prepass::bindings::previous_view_uniforms;
// NVForever surface buffer, the general writer's encoding (#8634).
@if(NVF_SURFACE_BUFFER && !PREPASS_PIPELINE) import nvf_assets::surface_buffer::{nvf_surface_0, nvf_surface_1, MARK_NONE, KIND_FOLIAGE};
// The prepass view bind group holds the globals at binding 1 (the main pass at 11).
@if(PREPASS_PIPELINE) @group(0) @binding(1) var<uniform> globals: Globals;

struct GrassParams {
    // xyz: wind direction (world, horizontal, unit); w: how far a vertex with sway
    // weight 1 moves (game units).
    wind: vec4<f32>,
    // x: wave angular speed (rad/s); y: distance at which the grass starts to go; z:
    // distance over which it goes; w: the shape's tuft height before the plant's scale.
    motion: vec4<f32>,
    // x: factor on the ambient light; y: factor on every other light (the sun).
    light: vec4<f32>,
    previous_wind: vec4<f32>,
    previous_motion: vec4<f32>,
    change_frame: vec4<u32>,
    // x: the shape's reach across from its foot before the plant's scale (at least 4), for
    // the instanced tuft normals; yzw unused.
    shape: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> grass: GrassParams;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var burn_map: texture_2d<f32>;

// A record of the instanced path (grass.rs `Record`). A model vertex (`grass_proto`, grass.rs
// `proto_records`): a = (position xyz, sway weight), b = (uv, 0, 0), c = (linear colour rgb,
// 0). A plant (`grass_plants`, grass.rs `plant_record`): a = (spot in cell space xyz, shade
// factor), b = (the ground's unit normal xyz, scale across), c = (cos yaw, sin yaw, scale up,
// 1 where it leans with the slope).
@if(GRASS_INSTANCED)
struct GrassRecord {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
}

@if(GRASS_INSTANCED) @group(constants::MATERIAL_BIND_GROUP) @binding(102) var<storage, read> grass_proto: array<GrassRecord>;
@if(GRASS_INSTANCED) @group(constants::MATERIAL_BIND_GROUP) @binding(103) var<storage, read> grass_plants: array<GrassRecord>;

// The instanced path's vertex input: the bucket mesh's one attribute (grass.rs
// `ATTRIBUTE_GRASS_VERTEX`).
@if(GRASS_INSTANCED)
struct GrassVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) packed: u32,
}

// The burn map's patch size (game units) and size (patches); nvf_play grass_fire PATCH, MAP.
const BURN_PATCH: f32 = 64.0;
const BURN_MAP: i32 = 512;
// How dark burnt grass gets (a factor on its colour) [chosen].
const CHARRED: f32 = 0.05;

// A vertex's plant's foot (Bevy world space): the vertex colour's alpha holds the way
// there, game x and y packed as (x + 1024) × 2048 + (y + 1024) (grass.rs `pack_foot`).
fn foot_of(world: vec3<f32>, packed: f32) -> vec3<f32> {
    let qx = floor(packed / 2048.0);
    let qy = packed - qx * 2048.0;
    // Game (x, y) is Bevy (x, -z).
    return world + vec3<f32>(qx - 1024.0, 0.0, -(qy - 1024.0));
}

// The burn map's value at a point (Bevy world space): game (x, y) is Bevy (x, -z)
// (nvforever world.rs `bevy_to_game`).
fn burn_at(world: vec3<f32>) -> f32 {
    // (`patch` is a reserved word in WGSL.)
    let square = vec2<i32>(floor(vec2<f32>(world.x, -world.z) / BURN_PATCH));
    let t = ((square % BURN_MAP) + BURN_MAP) % BURN_MAP;
    return textureLoad(burn_map, t, 0).r;
}

// How far below the ground a plant's foot ends up once it is gone (game units).
const SINK: f32 = 24.0;
// Wave length of the wind's waves along and across the wind (game units) [chosen].
const WAVE_ALONG: f32 = 900.0;
const WAVE_ACROSS: f32 = 2300.0;

// Evaluate the identical deformation at either frame's model, time and camera.
// `distance_sink` is disabled in orthographic shadow prepasses where `view.world_position`
// is the shadow cascade camera origin rather than the player camera.
@if(VERTEX_UVS_B)
fn deform(base: vec3<f32>, uv_b: vec2<f32>, wind: vec4<f32>, motion: vec4<f32>, time: f32, camera: vec3<f32>, burn: f32, distance_sink: bool) -> vec3<f32> {
    var world = base;
    let along = wind.xyz;
    let across = vec3<f32>(-along.z, 0.0, along.x);
    let phase = 6.2831853 * (dot(world, along) / WAVE_ALONG + dot(world, across) / WAVE_ACROSS);
    let t = time * motion.x;
    let swing = 0.5 + 0.35 * sin(t - phase) + 0.15 * sin(2.31 * t - 1.7 * phase);
    world += along * (wind.w * uv_b.x * swing);
    let far = select(0.0, clamp((distance(camera, world) - motion.y) / motion.z, 0.0, 1.0), distance_sink);
    let gone = max(far, saturate(burn * 2.0 - 1.0));
    world.y -= gone * (uv_b.y + SINK);
    return world;
}

// What both vertex entries share, from the vertex in the mesh's own space (the cell's game
// space, `position`) and what the mesh gives it: its normal (mesh space; read only where
// the merged meshes' normal was), uv, uv_b (sway weight, height above the foot), colour, and
// its plant's foot (Bevy world space), at which the whole plant reads the burn map, so it
// chars and sinks as one.
fn grass_vertex(
    instance_index: u32,
    position: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    uv_b: vec2<f32>,
    color: vec3<f32>,
    foot: vec3<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    let world_from_local = mesh_functions::get_world_from_local(instance_index);
    var world = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(position, 1.0)).xyz;

    let burn = burn_at(foot);
    @if(PREPASS_PIPELINE && VIEW_PROJECTION_ORTHOGRAPHIC) let distance_sink = false;
    @if(!PREPASS_PIPELINE || !VIEW_PROJECTION_ORTHOGRAPHIC) let distance_sink = true;
    @if(VERTEX_UVS_B) world = deform(world, uv_b, grass.wind, grass.motion, globals.time, view.world_position.xyz, burn, distance_sink);
    @if(VERTEX_UVS_B) out.uv_b = uv_b;

    out.world_position = vec4<f32>(world, 1.0);
    out.position = position_world_to_clip(world);
    @if(VERTEX_UVS_A) out.uv = uv;

    @if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) out.unclipped_depth = out.position.z;
    @if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) out.position.z = min(out.position.z, 1.0);
    @if(PREPASS_PIPELINE && NORMAL_PREPASS_OR_DEFERRED_PREPASS && VERTEX_NORMALS) out.world_normal = mesh_functions::mesh_normal_local_to_world(normal, instance_index);
    @if(PREPASS_PIPELINE && NORMAL_PREPASS_OR_DEFERRED_PREPASS && !VERTEX_NORMALS) out.world_normal = view.world_from_view[2].xyz;
    @if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS) {
        let previous_model = mesh_functions::get_previous_world_from_local(instance_index);
        var previous_world = mesh_functions::mesh_position_local_to_world(previous_model, vec4(position, 1.0)).xyz;
        @if(VERTEX_UVS_B) {
            // The view transform is rigid: its transposed rotation and translation
            // recover the previous camera position without a matrix inverse.
            let v = previous_view_uniforms.view_from_world;
            let rotation = transpose(mat3x3(v[0].xyz, v[1].xyz, v[2].xyz));
            let camera = -(rotation * v[3].xyz);
            let changed = globals.frame_count == grass.change_frame.x;
            let wind = select(grass.wind, grass.previous_wind, changed);
            let motion = select(grass.motion, grass.previous_motion, changed);
            let previous_time_unwrapped = globals.time - globals.delta_time;
            let previous_time = select(previous_time_unwrapped, previous_time_unwrapped + 3600.0, previous_time_unwrapped < 0.0);
            previous_world = deform(previous_world, uv_b, wind, motion, previous_time, camera, burn, distance_sink);
        }
        out.previous_world_position = vec4(previous_world, 1.0);
    }
    @if(!PREPASS_PIPELINE && VERTEX_NORMALS) {
        var wn = mesh_functions::mesh_normal_local_to_world(normal, instance_index);
        // Canopy shading (Physical lighting): the tuft's normal leans with the wind's push.
        @if(!PREPASS_PIPELINE && NVF_CANOPY && VERTEX_UVS_B) {
            let bend = saturate(uv_b.x * grass.wind.w / 60.0) * 0.25;
            wn = normalize(wn + grass.wind.xyz * bend);
        }
        out.world_normal = wn;
    }

    // Opaque: the merged meshes' alpha held the way to the foot.
    @if(VERTEX_COLORS) {
        var vc = color * mix(1.0, CHARRED, saturate(burn * 2.0));
        // Canopy shading: each plant's brightness and hue varied a little by its foot
        // [design, tuned by eye on #3828's branch].
        @if(!PREPASS_PIPELINE && NVF_CANOPY) {
            let h1 = fract(sin(dot(foot.xz, vec2<f32>(12.9898, 78.233))) * 43758.5453);
            let h2 = fract(sin(dot(foot.xz, vec2<f32>(39.3468, 11.135))) * 24634.6345);
            let luma_var = mix(0.86, 1.14, h1);
            let hue_var = mix(vec3<f32>(1.06, 1.01, 0.90), vec3<f32>(0.93, 1.02, 0.96), h2);
            vc *= hue_var * luma_var;
        }
        out.color = vec4<f32>(vc, 1.0);
    }
    @if(VERTEX_OUTPUT_INSTANCE_INDEX) out.instance_index = instance_index;
    @if(VISIBILITY_RANGE_DITHER) out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(
        instance_index, world_from_local[3]);
    return out;
}

// The merged meshes: the mesh's attributes as they are.
@if(!GRASS_INSTANCED) @vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    var foot = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(vertex.position, 1.0)).xyz;
    @if(VERTEX_COLORS) foot = foot_of(foot, vertex.color.a);
    var normal = vec3<f32>(0.0, 0.0, 1.0);
    @if(PREPASS_PIPELINE && NORMAL_PREPASS_OR_DEFERRED_PREPASS && VERTEX_NORMALS) normal = vertex.normal;
    @if(!PREPASS_PIPELINE && VERTEX_NORMALS) normal = vertex.normal;
    var uv = vec2<f32>(0.0, 0.0);
    @if(VERTEX_UVS_A) uv = vertex.uv;
    var uv_b = vec2<f32>(0.0, 0.0);
    @if(VERTEX_UVS_B) uv_b = vertex.uv_b;
    var color = vec3<f32>(1.0, 1.0, 1.0);
    @if(VERTEX_COLORS) color = vertex.color.rgb;
    return grass_vertex(vertex.instance_index, vertex.position, normal, uv, uv_b, color, foot);
}

// The rotation that takes +Z onto the unit `n`, applied to `v`: glam's
// `Quat::from_rotation_arc(Vec3::Z, n)` (grass.rs `plant_transform`), as Rodrigues' formula
// with the axis Z × n left unnormalised. Ground facing straight down (never placed) turns
// half about y.
@if(GRASS_INSTANCED)
fn lean_onto(n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let c = n.z;
    if c < -0.9999 {
        return vec3<f32>(-v.x, v.y, -v.z);
    }
    let a = vec3<f32>(-n.y, n.x, 0.0);
    return v * c + cross(a, v) + a * (dot(a, v) / (1.0 + c));
}

// grass.rs `grass_canopy_normal`: a tuft's normal, from the ground's at its dense root out
// to radial at the blade tips (cell space; `ground` unit).
@if(GRASS_INSTANCED && GRASS_TUFT_NORMALS)
fn grass_canopy_normal(w: vec3<f32>, foot: vec3<f32>, ground: vec3<f32>, max_h: f32, max_r: f32) -> vec3<f32> {
    let offset = w - foot;
    let height = max(dot(offset, ground), 0.0);
    let horiz = offset - ground * dot(offset, ground);
    let tip = clamp(height / max(max_h, 1.0), 0.0, 1.0);
    let rad = clamp(length(horiz) / max(max_r, 1.0), 0.0, 1.0);
    let horiz_scale = 0.55 + 0.65 * max(tip, rad * 0.7);
    let up_scale = max(0.85 - 0.30 * tip, 0.40) * max(max_r, 6.0);
    let n = horiz * horiz_scale + ground * up_scale;
    let l = length(n);
    return select(ground, n / l, l > 1e-6);
}

// The instanced plants: the plant's record and the model vertex make what the merged
// meshes held (grass.rs `merged_mesh`).
@if(GRASS_INSTANCED) @vertex
fn vertex(vertex: GrassVertex) -> VertexOutput {
    let plant = grass_plants[mesh_functions::get_tag(vertex.instance_index) + (vertex.packed >> 16u)];
    let model = grass_proto[vertex.packed & 0xffffu];
    let scale_xy = plant.b.w;
    let scale_z = plant.c.z;
    if scale_xy == 0.0 && scale_z == 0.0 {
        // No plant in this record: outside the clip volume, so its triangles are dropped.
        var out: VertexOutput;
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    // Model space → cell space: scaled, turned about the vertical, leaned onto the slope,
    // moved to the plant's spot.
    let scaled = vec3<f32>(model.a.xy * scale_xy, model.a.z * scale_z);
    let yaw = plant.c.xy;
    var turned = vec3<f32>(yaw.x * scaled.x - yaw.y * scaled.y, yaw.y * scaled.x + yaw.x * scaled.y, scaled.z);
    let ground = plant.b.xyz;
    if plant.c.w > 0.5 {
        turned = lean_onto(ground, turned);
    }
    let at = plant.a.xyz;
    let position = at + turned;
    var normal = ground;
    @if(GRASS_TUFT_NORMALS) normal = grass_canopy_normal(position, at, ground, max(grass.motion.w * scale_z, 6.0), max(grass.shape.x * scale_xy, 4.0));
    let uv_b = vec2<f32>(model.a.w, max(turned.z, 0.0));
    let color = model.c.rgb * plant.a.w;
    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    let foot = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(at, 1.0)).xyz;
    return grass_vertex(vertex.instance_index, position, normal, model.b.xy, uv_b, color, foot);
}

@if(!PREPASS_PIPELINE) @fragment
fn fragment(
    in: VertexOutput,
    @builtin(front_facing) is_front: bool,
) -> FragmentOutput {
    @if(!PREPASS_PIPELINE && VISIBILITY_RANGE_DITHER && !NVF_FADED_IN_PREPASS) visibility_range_dither(in.position, in.visibility_range_dither);
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let cutoff = max(pbr_input.material.alpha_cutoff, 0.01);
    let alpha = pbr_input.material.base_color.a;
    @if(!PREPASS_PIPELINE && GRASS_COVERAGE) let coverage = saturate(alpha / cutoff);
    @if(!PREPASS_PIPELINE && GRASS_COVERAGE) if coverage < 0.03 {
        discard;
    }
    @if(!PREPASS_PIPELINE && !GRASS_COVERAGE) let coverage = 1.0;
    // PREPASS_COVERAGE (nvf_assets `grass_edges`): the depth prepass wrote the blade on the
    // samples it covers and the depth test is for equality: nothing to test here.
    @if(!PREPASS_PIPELINE && !GRASS_COVERAGE && !PREPASS_COVERAGE) if alpha < cutoff {
        discard;
    }
    pbr_input.material.base_color.a = 1.0;
    // Canopy shading: the dense root darker (occlusion and colour), the tips open.
    @if(!PREPASS_PIPELINE && NVF_CANOPY) var canopy_tip = 0.5;
    @if(!PREPASS_PIPELINE && NVF_CANOPY) {
        @if(VERTEX_UVS_B) canopy_tip = saturate(max(in.uv_b.x, in.uv_b.y / max(grass.motion.w, 6.0)));
        let root_ao = mix(0.32, 1.0, pow(canopy_tip, 0.65));
        pbr_input.diffuse_occlusion *= vec3<f32>(root_ao);
        let root_grounding = mix(0.68, 1.0, smoothstep(0.0, 0.28, canopy_tip));
        pbr_input.material.base_color = vec4<f32>(pbr_input.material.base_color.rgb * root_grounding, pbr_input.material.base_color.a);
    }
    var out: FragmentOutput;
    // Grass weighs the ambient light and the sun differently from other surfaces
    // (grass.md §5): the two parts of the display-value lighting sum (nvforever lights.rs
    // DISPLAY_HELPERS) are scaled, each by its factor's display value, so that either part
    // alone is scaled by the factor as light. Under Physical lighting the sun keeps its whole
    // light and the canopy's root shading grounds the tuft instead [design, #3828's branch].
    @if(NVF_PHYSICAL_PBR) let grass_weights = vec2<f32>(1.0, 1.0);
    @if(!NVF_PHYSICAL_PBR) let grass_weights = pow(max(grass.light.xy, vec2(0.0)), vec2(1.0 / 2.2));
    var lit = nvf_apply_pbr_lighting(pbr_input, grass_weights).rgb;
    // [design, #8634] NVForever surface buffer, the general writer (nvf_assets
    // surface_buffer.wesl): the normal and perceptual roughness the call above lit with (the
    // ground's normal, or under Physical lighting the tuft's, GRASS_TUFT_NORMALS'
    // `grass_canopy_normal`), mark 0, W 0; foliage.
    @if(NVF_SURFACE_BUFFER && !PREPASS_PIPELINE) {
        out.nvf_surface_0 = nvf_surface_0(pbr_input.N, pbr_input.material.perceptual_roughness, MARK_NONE);
        out.nvf_surface_1 = nvf_surface_1(vec3(0.0), KIND_FOLIAGE);
    }
    // Backlit desert scrub translucency fallback under Physical lighting when SSS is off
    // (when SSS is on, grass.rs `specialize_grass` enables NVF_FOLIAGE_SSS for full multi-light
    // foliage transmission inside nvf_apply_pbr_lighting). Its sun is shaded as the light
    // loop shades the surface's own: the cascade shadow C (read past the blade, toward the
    // light), the contact shadows S (the occlusion pass's, Bevy's), then V = K * min(C, T)
    // for the outdoor sun [design, #6075].
    @if(!PREPASS_PIPELINE && NVF_CANOPY && !NVF_FOLIAGE_SSS) {
        let view_z = dot(vec4<f32>(view.view_from_world[0].z, view.view_from_world[1].z, view.view_from_world[2].z, view.view_from_world[3].z), in.world_position);
        let albedo = pbr_input.material.base_color.rgb;
        let tip_weight = mix(0.35, 1.0, canopy_tip);
        let ndotv = max(abs(dot(pbr_input.N, pbr_input.V)), 0.0001);
        let rim_grazing = pow(1.0 - saturate(ndotv), 2.5);
        @if(NVF_AMBIENT_OCCLUSION) let sun_contact = nvf_physical_occlusion(in.position.xy, -view_z).z;
        for (var i = 0u; i < lights.n_directional_lights; i += 1u) {
            let light = lights.directional_lights[i];
            let L = light.direction_to_light;
            if L.y <= -0.05 {
                continue;
            }
            var sh = 1.0;
            if (light.flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
                let back_pos = in.world_position + vec4<f32>(L * 6.0, 0.0);
                let back_n = select(pbr_input.world_normal, -pbr_input.world_normal, dot(pbr_input.N, L) < 0.0);
                sh = fetch_directional_shadow(i, back_pos, back_n, view_z, in.position.xy);
                // The occlusion pass's sun contact on the first light of a world view.
                @if(NVF_AMBIENT_OCCLUSION)
                if i == 0u && lights.ambient_color.a < 0.0 {
                    sh *= sun_contact;
                }
            }
            @if(CONTACT_SHADOWS && DEPTH_PREPASS)
            if contact_shadows_settings.linear_steps > 0u && sh > 0.0
                    && (light.flags & DIRECTIONAL_LIGHT_FLAGS_CONTACT_SHADOWS_ENABLED_BIT) != 0u {
                sh *= calculate_contact_shadow(in.world_position.xyz, in.position.xy, L, contact_shadows_settings.linear_steps);
            }
            @if(NVF_SUN_VISIBILITY)
            if (light.flags & DIRECTIONAL_LIGHT_FLAGS_NVF_OUTDOOR_SUN_BIT) != 0u {
                sh = nvf_sun_visibility(in.world_position.xyz, L, sh, view_z);
            }
            if sh <= 0.001 {
                continue;
            }
            let back_wrap = saturate((-dot(pbr_input.N, L) + 0.42) / 1.42);
            let path_len = 0.42 / max(back_wrap, 0.30);
            let beer = exp(-vec3<f32>(0.18, 0.16, 1.15) * path_len);
            let cos_a = dot(pbr_input.V, -L);
            let g = 0.58;
            let denom = max(1.0 + g * g - 2.0 * g * cos_a, 0.05);
            let hg = (1.0 - g * g) / (2.0 * denom * sqrt(denom));
            let phase = mix(0.65, min(hg, 3.2), 0.58);
            let transmission = albedo * (0.32 * back_wrap * phase * sh * tip_weight) * beer;
            let forward_rim = pow(saturate(cos_a * 0.5 + 0.5), 3.0);
            let sheen = albedo * (rim_grazing * (0.12 + 0.32 * forward_rim) * sh * tip_weight) * vec3<f32>(1.15, 1.02, 0.78);
            lit += (transmission + sheen) * light.color.rgb * (view.exposure / 3.14159265);
        }
    }
    // Embers while the patch burns, flickering, brighter at the foot [chosen].
    let burn = burn_at(in.world_position.xyz);
    if burn > 0.004 && burn < 0.5 {
        let p = in.world_position.xyz;
        let flicker = 0.65 + 0.35 * sin(globals.time * 9.0 + p.x * 0.11 + p.z * 0.07);
        var low = 1.0;
        @if(VERTEX_UVS_B) low = 1.0 - saturate(in.uv_b.y / 60.0) * 0.6;
        lit += vec3<f32>(1.0, 0.32, 0.06) * (0.9 * flicker * low);
    }
    out.color = vec4(lit, 1.0);
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
    out.color.a = coverage;
    return out;
}
