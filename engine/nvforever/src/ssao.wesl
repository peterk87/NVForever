// Screen-space ambient occlusion from the depth prepass (ssao.rs; enhanced graphics,
// docs/design/graphics-enhanced.md §3.1). Entry `occlusion` runs at half resolution: for
// each 2 x 2 block of the picture it works out how open the block's top-left pixel is
// (1 open, 0 closed) and writes that with the pixel's distance into a texture of its own;
// entry `apply` denoises that over the 4 x 4 texels its sample pattern repeats over, keeping
// to texels on this pixel's surface (so nothing bleeds across a depth edge), and
// multiplies the picture by it. Under FSR the passes run at the render size before FSR
// instead, and entry `multiply` gives the factor to a blend (ssao.rs `ao_before_fsr`). In
// the lighting (ssao.rs `ao_lighting_pass`) entry `denoise` writes the denoised factor per
// half-resolution texel for the lighting to read instead. An engineering choice, not the
// original game's.
//
// The estimate [engineering choice, #2897]: ground-truth ambient occlusion
// (`gtao_visibility`). The older count of buried samples on a spiral, kept as the fallback
// until the new one was measured, was removed in #5170.
//
// Before `occlusion`, entries `downsample_depth_0` and `downsample_depth_mip` build a 3-mip
// half/quarter/eighth-resolution reverse-Z depth pyramid (`R32Float`) from the
// second-smallest depth of each 2 x 2 block, which the outer horizon steps read instead of
// the full-resolution depth [engineering choice, #5170: fewer scattered reads far out, and
// thin 1-pixel foliage is not dilated nor a mid-air depth made up across an edge]. Under
// multisampling entry `resolve_depth` first copies sample 0 to a single-sampled depth.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import nvf_assets::first_person_depth::FIRST_PERSON_DEPTH_SHARE;

struct Ao {
    // x: radius (game units), y: strength, z: the projection's near plane, w: the
    // distance (game units) beyond which the effect has faded out.
    params: vec4<f32>,
    // x, y: the projection's x and y scale (clip_from_view[0][0], [1][1]); z: the
    // largest radius on the screen (a share of the height); w: the distance where the fade starts.
    proj: vec4<f32>,
    // x, y: the size the depth prepass was drawn at; z, w: the picture's size. They differ
    // under FSR's upscaling (fsr.rs `prepare`), whose depth is expanded to the picture's
    // size by nearest texels (fsr_depth.wgsl `expand_depth`); all 1 otherwise.
    render_scale: vec4<f32>,
    // x, y: the size of the picture the passes cover, from the top left of the depth
    // texture: FSR's render size while the occlusion is applied before FSR (entry
    // `multiply`, ssao.rs `ao_before_fsr`); 0 for the depth texture's whole size.
    area: vec4<f32>,
    // x: 0 (1 was the old estimate, removed in #5170); y: 1 to show the factor alone as a
    // grey picture (debug switch NVF_PLAY_DEBUG_AO, ssao.rs `AoDebug`); z: 1 when the
    // occlusion is asked for in the lighting (ssao.rs; not read here); w unused.
    mode: vec4<f32>,
    // The candidate remedies for the ground-truth estimate's shimmer on plants (debug aid
    // NVF_PLAY_DEBUG_AO_VARIANT, ssao.rs `AoVariant`), all 0 for the estimate as shipped:
    // x slice directions (0: SLICES), y depth samples on each side of a slice (0: STEPS),
    // z the VARIANT_* flags, w 0 for the sample pattern as it lies, else 1 + the frame's
    // number in 0..15 (`frame_shift`: while the camera jitters).
    variant: vec4<f32>,
    // View-space world-up direction (xyz) and macro sky-visibility strength (w: 0 off).
    up_view: vec4<f32>,
    // View-space direction toward primary shadow-casting light (xyz) and sun contact strength (w: 0..1).
    sun_view: vec4<f32>,
    // Camera world-space right basis (xyz); w = 1 when Physical GTAO bent normals are enabled.
    cam_right_world: vec4<f32>,
    // Camera world-space up basis (xyz); w unused.
    cam_up_world: vec4<f32>,
}

@if(MULTISAMPLED) @group(0) @binding(0) var depth: texture_depth_multisampled_2d;
@if(!MULTISAMPLED) @group(0) @binding(0) var depth: texture_depth_2d;
@group(0) @binding(1) var<uniform> ao: Ao;
// `apply` only.
@group(0) @binding(2) var screen: texture_2d<f32>;
@group(0) @binding(3) var screen_sampler: sampler;
// Half resolution: r how open, g the distance (game units).
@group(0) @binding(4) var openness: texture_2d<f32>;
// Half/quarter/eighth-resolution reverse-Z depth pyramid (`R32Float`), used by
// `occlusion` (all mips) and `downsample_depth_mip` (source mip view).
@group(0) @binding(5) var depth_pyramid: texture_2d<f32>;
// Half resolution world-space bent normal (xyz in [-1, 1], w confidence in [0, 1]),
// used by Physical MRT `denoise_bent` and `denoise_wide_bent`.
@group(0) @binding(6) var bent_in: texture_2d<f32>;

struct OcclusionBentOut {
    @location(0) ao: vec4<f32>,
    @location(1) bent: vec4<f32>,
}

fn view_dir_to_world(d: vec3<f32>) -> vec3<f32> {
    let right = ao.cam_right_world.xyz;
    let up = ao.cam_up_world.xyz;
    let back = cross(right, up);
    let w = d.x * right + d.y * up + d.z * back;
    let len2 = dot(w, w);
    return select(vec3(0.0, 1.0, 0.0), w * inverseSqrt(len2), len2 > 1e-8);
}

// The distance written for depth 0, and the most any texel holds: half floats end at
// 65,504, and the sky dome lies in the depth prepass at 175,000 units or more. Far beyond
// the fade, so nothing compares against it but other far texels.
const SKY: f32 = 60000.0;

// What `occlusion` writes: how open, and the distance held to SKY, plus neutral
// sky-vis (1) and sun-contact (1).
fn texel(open: f32, dist: f32) -> vec4<f32> {
    return vec4(open, min(dist, SKY), 1.0, 1.0);
}

const PI: f32 = 3.14159265;
const HALF_PI: f32 = 1.57079633;

// Ground-truth ambient occlusion, the constants of the shader side (the strength and the
// radius are ssao.rs's; ssao.rs `GTAO_SLICES`/`GTAO_STEPS` mirror the first two, a test
// keeps them the same) [engineering choice: to be traded against the cost once measured].
// Slice directions per pixel (each a line through the pixel, both sides marched).
const SLICES: i32 = 2;
// Depth samples on each side of a slice.
const STEPS: i32 = 4;
// Depth bias along the view vector (share of view distance, capped at a share of the
// occlusion radius): keeps a flat surface from occluding itself without capping sample
// cosines at 1 - bias, which blinded near-side occlusion on grazing floors below 14 deg
// [design: engineering choice, both values].
const DEPTH_BIAS: f32 = 0.0015;
const DEPTH_BIAS_MAX_RATIO: f32 = 0.05;
// Reverse-Z threshold above which depth holds squeezed first-person shapes
// (nvf_assets first_person_depth.wesl).
const FIRST_PERSON_THRESHOLD: f32 = 1.0 - FIRST_PERSON_DEPTH_SHARE;
// A neighbouring depth further than this share of the pixel's own depth is a depth edge,
// not the pixel's surface (`normal_at`, `depth_gradient`) [design: engineering choice].
const STEP_REJECT_RATIO: f32 = 0.2;
// An occluder counts fully within this share of the squared radius (half the radius) and
// not at all at the radius: the falloff by distance that keeps a thin thing far in front
// of a surface (a post before a wall) from hiding the surface's whole sky.
const FALLOFF_START: f32 = 0.25;
// The denoise keeps texels within this share of the distance (plus one unit) of the
// distance this pixel's plane has at them.
const DENOISE_TOLERANCE: f32 = 0.03;
// Where the plane-aware weights of the 16 texels add up to less than PLANE_WEIGHT_FEW
// (depth with no plane: alpha-tested plants, grass, a bush's leaves) the denoise weighs
// the texels by their gap to this pixel's own distance alone, within FALLBACK_TOLERANCE of
// it (plus one unit: the old blur's weight); above PLANE_WEIGHT_FEW + PLANE_WEIGHT_BLEND
// by the plane alone; smoothly between, so no edge is drawn where it changes. Without it a
// bush kept its own texel and one or two others, and the 4 x 4 turns showed as a grain
// [observed, 2026-11-18, main session's runs: the occlusion-alone pictures at Goodsprings]
// [engineering choice: the values, to be confirmed in pictures].
const PLANE_WEIGHT_FEW: f32 = 1.0;
const PLANE_WEIGHT_BLEND: f32 = 2.0;
const FALLBACK_TOLERANCE: f32 = 0.05;

// The candidate remedies for the shimmer on plants (`Ao.variant.z`; ssao.rs `AoVariant`
// mirrors the values, a test keeps them the same) [engineering choice: experiments, to be
// measured; the one kept gets its own constants and the others go]. Measured, `soft` and
// `thin` stay (the lighting's default, ssao.rs `LIGHTING_VARIANT`); `wide`, `wide6` and
// `nearest` (flags 1, 2 and 16) went in #5170.
// `soft`: where few texels lie on the pixel's plane, the result is pulled towards the plain
// mean of the texels within SOFT_TOLERANCE of the pixel's distance (every turn of the 4 x 4
// pattern once, at whatever depth), by up to SOFT_PULL.
const VARIANT_SOFT: u32 = 4u;
// `thin`: a sample below the horizon found so far lowers it by THIN_DECAY of the way down
// to that sample (never below the hemisphere's edge), so a single leaf in front no longer
// stands for a wall behind it.
const VARIANT_THIN: u32 = 8u;
// How plane-less the neighbourhood is, from the plane-aware weights of the 16 texels: 1 at
// or below SPARSE_FULL (where today's weights have gone over to the distance's fallback
// wholly), 0 from SPARSE_NONE (half the texels on the plane). A leaf card is a plane of
// its own, so a pixel on one often has three to six texels on its plane: the filter was
// planar there yet averaged only those few of the sixteen turns.
const SPARSE_FULL: f32 = 3.0;
const SPARSE_NONE: f32 = 8.0;
const SOFT_TOLERANCE: f32 = 0.5;
const SOFT_PULL: f32 = 0.75;
const THIN_DECAY: f32 = 0.25;

// Where the 4 x 4 sample pattern lies this frame: moved by a cell of its own grid each
// frame while the camera jitters (TAA, FSR, DLSS; ssao.rs `follow_projection`), through
// all sixteen. The denoise's 4 x 4 texels still hold every turn once, so a plane's factor
// does not change; where few texels share a pixel's surface (leaves, silhouettes) the
// grain that was fixed on the screen, which no temporal method could average, becomes
// noise that one does. While an upscaler's camera renders natively, without its jitter (a
// view or size it cannot take), upscaler/prep.rs `prepare` puts the still pattern back
// (#5170).
fn frame_shift() -> vec2<i32> {
    let f = i32(ao.variant.w);
    if f == 0 {
        return vec2(0);
    }
    let k = ((f - 1) * 5 + 3) & 15;
    return vec2(k & 3, k >> 2u);
}

fn dims() -> vec2<i32> {
    if ao.area.x > 0.0 {
        return vec2<i32>(ao.area.xy);
    }
    return vec2<i32>(textureDimensions(depth));
}

// Whether a raw reverse-Z depth value belongs to a squeezed first-person shape
// (arms, weapon, Pip-Boy; nvf_assets first_person_depth.wesl).
fn is_first_person_depth(raw: f32) -> bool {
    return raw > FIRST_PERSON_THRESHOLD;
}

// The depth prepass's value at a pixel (reverse z: 0 is the far plane, the sky).
// First-person shapes (squeezed into [1 - FIRST_PERSON_DEPTH_SHARE, 1]) are excluded
// (returned as 0) so the player's weapon and arms neither receive nor cast world AO.
fn depth_at(p: vec2<i32>) -> f32 {
    let raw = textureLoad(depth, clamp(p, vec2(0), dims() - 1), 0);
    if raw <= 0.0 || is_first_person_depth(raw) {
        return 0.0;
    }
    return raw;
}

// Second-smallest of four values (branchless 4-element sorting network) [engineering
// choice, #5170]: in reverse-Z, selects an actual surface depth from the 2 x 2 block
// (avoiding mid-air depth averages across silhouettes), the second farthest. A nearer
// surface covering at most two of the four texels (a lone pixel, or a 1-pixel-wide twig
// across the block) is dropped, so thin foliage does not dilate into coarser pyramid mips;
// one covering three or four is kept.
fn second_smallest(a: f32, b: f32, c: f32, d: f32) -> f32 {
    let lo0 = min(a, b);
    let hi0 = max(a, b);
    let lo1 = min(c, d);
    let hi1 = max(c, d);
    return min(max(lo0, lo1), min(hi0, hi1));
}

// Mip 0 of `depth_pyramid` (half resolution): downsamples the full-resolution depth prepass.
@fragment
fn downsample_depth_0(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(in.position.xy)) * 2;
    let d00 = depth_at(p);
    let d10 = depth_at(p + vec2(1, 0));
    let d01 = depth_at(p + vec2(0, 1));
    let d11 = depth_at(p + vec2(1, 1));
    return vec4(second_smallest(d00, d10, d01, d11), 0.0, 0.0, 0.0);
}

// Coarser mips of `depth_pyramid` (quarter, eighth resolution): downsamples the previous mip.
@fragment
fn downsample_depth_mip(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let src_max = vec2<i32>(textureDimensions(depth_pyramid, 0)) - 1;
    let p = vec2<i32>(floor(in.position.xy)) * 2;
    let d00 = textureLoad(depth_pyramid, clamp(p, vec2(0), src_max), 0).r;
    let d10 = textureLoad(depth_pyramid, clamp(p + vec2(1, 0), vec2(0), src_max), 0).r;
    let d01 = textureLoad(depth_pyramid, clamp(p + vec2(0, 1), vec2(0), src_max), 0).r;
    let d11 = textureLoad(depth_pyramid, clamp(p + vec2(1, 1), vec2(0), src_max), 0).r;
    return vec4(second_smallest(d00, d10, d01, d11), 0.0, 0.0, 0.0);
}

// The depth value at texel `t` of pyramid level `level`, or 0 when `t` lies outside it.
fn pyramid_depth_checked(t: vec2<i32>, level: i32) -> f32 {
    let level_size = vec2<i32>(textureDimensions(depth_pyramid, level));
    if any(t < vec2(0)) || any(t >= level_size) {
        return 0.0;
    }
    return textureLoad(depth_pyramid, t, level).r;
}

// Project a view-space position back to screen pixels (y down).
fn project_view(v: vec3<f32>, size: vec2<f32>) -> vec2<f32> {
    let inv_z = 1.0 / max(-v.z, 1e-4);
    let ndc = vec2(v.x * ao.proj.x * inv_z, v.y * ao.proj.y * inv_z);
    return vec2((ndc.x * 0.5 + 0.5) * size.x, (0.5 - ndc.y * 0.5) * size.y);
}

// 2x2 ordered pattern for sun contact shadow step jitter (0..1).
fn pattern_2x2(p: vec2<i32>) -> f32 {
    var b = array<f32, 4>(0.125, 0.625, 0.875, 0.375);
    return b[(p.y & 1) * 2 + (p.x & 1)];
}

// The view-space position of pixel `p` at depth value `d` (reverse infinite z:
// distance = near / d), looking down −z.
fn view_pos(p: vec2<f32>, d: f32) -> vec3<f32> {
    let size = vec2<f32>(dims());
    let ndc = vec2(p.x / size.x * 2.0 - 1.0, 1.0 - p.y / size.y * 2.0);
    let z = ao.params.z / max(d, 1e-7);
    return vec3(ndc.x * z / ao.proj.x, ndc.y * z / ao.proj.y, -z);
}

// The texel of the depth as drawn that the pixel centred at `p` shows, as fsr_depth.wgsl
// `expand_depth` picks it; without upscaling, the pixel itself.
fn drawn_texel(p: vec2<f32>) -> vec2<f32> {
    return floor(p * ao.render_scale.xy / ao.render_scale.zw);
}

// The centre of drawn texel `t`, in pixels of the picture.
fn texel_centre(t: vec2<f32>) -> vec2<f32> {
    return (t + 0.5) * ao.render_scale.zw / ao.render_scale.xy;
}

// The depth value at drawn texel `t`, read at a pixel that shows it.
fn texel_depth(t: vec2<f32>) -> f32 {
    return depth_at(vec2<i32>(floor(texel_centre(t))));
}

// The maximum valid drawn-texel index along each axis.
fn drawn_max() -> vec2<f32> {
    return max(floor(vec2<f32>(dims()) * ao.render_scale.xy / ao.render_scale.zw) - 1.0, vec2(0.0));
}

// The depth value at drawn texel `t`, or 0 when `t` lies outside the drawn viewport.
fn texel_depth_checked(t: vec2<f32>, max_t: vec2<f32>) -> f32 {
    if any(t < vec2(0.0)) || any(t > max_t) {
        return 0.0;
    }
    return texel_depth(t);
}

// The view-space normal at pixel `px`, whose depth is `d`: from the neighbouring texels of
// the depth as drawn, on each axis the valid in-bounds side with the smaller reverse-Z step
// (planes are linear in reverse-Z `d = near / z`), so edges and viewport borders do not bend
// it. Thin 1-pixel foliage flanked by sky or depth jumps on both sides falls back to facing
// the camera (`v`).
fn normal_at(px: vec2<i32>, d: f32) -> vec3<f32> {
    let t = drawn_texel(vec2<f32>(px) + 0.5);
    let max_t = drawn_max();
    let p = view_pos(texel_centre(t), d);
    let v = normalize(-p);
    let dl = texel_depth_checked(t - vec2(1.0, 0.0), max_t);
    let dr = texel_depth_checked(t + vec2(1.0, 0.0), max_t);
    let du = texel_depth_checked(t - vec2(0.0, 1.0), max_t);
    let db = texel_depth_checked(t + vec2(0.0, 1.0), max_t);
    let el = select(3.4e38, abs(d - dl), dl > 0.0);
    let er = select(3.4e38, abs(dr - d), dr > 0.0);
    let eu = select(3.4e38, abs(d - du), du > 0.0);
    let eb = select(3.4e38, abs(db - d), db > 0.0);
    // Reject if both neighbours on either axis are out of bounds, sky, or a large jump.
    let max_step = max(d * STEP_REJECT_RATIO, 1e-6);
    if min(el, er) > max_step || min(eu, eb) > max_step {
        return v;
    }
    let dx = select(
        p - view_pos(texel_centre(t - vec2(1.0, 0.0)), dl),
        view_pos(texel_centre(t + vec2(1.0, 0.0)), dr) - p,
        er < el,
    );
    let dy = select(
        p - view_pos(texel_centre(t - vec2(0.0, 1.0)), du),
        view_pos(texel_centre(t + vec2(0.0, 1.0)), db) - p,
        eb < eu,
    );
    let c = cross(dy, dx);
    let len2 = dot(c, c);
    if !(len2 > 1e-12) {
        return v;
    }
    var n = c * inverseSqrt(len2);
    if dot(n, v) < 0.0 {
        n = -n;
    }
    return n;
}

// The 4 x 4 ordered pattern that turns each pixel's slices (0..1; the old estimate's spiral
// until #5170).
fn pattern(p: vec2<i32>) -> f32 {
    var b = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    let i = (p.y & 3) * 4 + (p.x & 3);
    return (b[i] + 0.5) / 16.0;
}

// The offset of the first step along each side of a slice (0..1), from the same 4 x 4
// cell as `pattern` but its sixteen values in another order (i -> 7i + 5 mod 16, a
// permutation), so within the denoise's 4 x 4 texels every turn and every offset occurs
// once and the two do not run together.
fn step_offset(p: vec2<i32>) -> f32 {
    let k = i32(pattern(p) * 16.0);
    return (f32((k * 7 + 5) & 15) + 0.5) / 16.0;
}

@fragment
fn occlusion(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let half = vec2<i32>(floor(in.position.xy));
    let px = half * 2;
    let d = depth_at(px);
    if d <= 0.0 {
        return texel(1.0, SKY);
    }
    let c = vec2<f32>(px) + 0.5;
    let p = view_pos(c, d);
    let dist = -p.z;
    let fade = 1.0 - smoothstep(ao.proj.w, ao.params.w, dist);
    if fade <= 0.0 {
        return texel(1.0, dist);
    }
    let n = normal_at(px, d);
    let radius = ao.params.x;
    let size = vec2<f32>(dims());
    // The largest radius on the screen is a share of the picture's height (ssao.rs
    // `MAX_SCREEN_RADIUS`), so every size shades as far.
    let on_screen = min(radius * ao.proj.y * 0.5 * size.y / dist, ao.proj.z * size.y);
    if on_screen < 1.0 {
        return texel(1.0, dist);
    }
    // The centre at the centre of the drawn texel the pixel shows (as `normal_at` and
    // `horizon_sample` take positions): under an upscaler's expanded depth
    // (NVF_AO_BEFORE_FSR=0) a display pixel's centre with its texel's depth lies off the
    // surface and occluded itself; without upscaling it is the pixel's centre.
    let centre = view_pos(texel_centre(drawn_texel(c)), d);
    let vis = gtao_visibility(half, c, centre, n, on_screen);
    let open = 1.0 - ao.params.y * (1.0 - vis);
    // Never NaN nor outside 0..1 (comparisons with NaN are false; negative open clamps to 0).
    let safe = select(1.0, clamp(open, 0.0, 1.0), vis >= 0.0);
    let local_ao = mix(1.0, safe, fade);
    if ao.up_view.w <= 0.001 && ao.sun_view.w <= 0.001 {
        return texel(local_ao, dist);
    }
    var sky_vis = 1.0;
    var contact = 1.0;
    // A first-person pixel never gets here: `depth_at` reads it as the sky.
    @if(!NVF_AO_DISPLAY) if ao.up_view.w > 0.001 {
        sky_vis = macro_sky_visibility(half, c, centre, n, dist);
    }
    @if(!NVF_AO_DISPLAY) if ao.sun_view.w > 0.001 {
        contact = sun_contact_shadow(half, centre, n, dist);
    }
    let sky_safe = select(1.0, clamp(sky_vis, 0.0, 1.0), sky_vis >= 0.0);
    let contact_safe = select(1.0, clamp(contact, 0.0, 1.0), contact >= 0.0);
    return vec4(local_ao, min(dist, SKY), sky_safe, contact_safe);
}

// Physical lighting MRT occlusion pass: computes the exact same AO / sky-vis / sun-contact
// channels as `occlusion` while also outputting the world-space GTAO bent normal (.xyz) and
// fade confidence (.w) to attachment 1 for diffuse IBL steering.
@fragment
fn occlusion_bent(in: FullscreenVertexOutput) -> OcclusionBentOut {
    let half = vec2<i32>(floor(in.position.xy));
    let px = half * 2;
    let d = depth_at(px);
    if d <= 0.0 {
        return OcclusionBentOut(texel(1.0, SKY), vec4(0.0));
    }
    let c = vec2<f32>(px) + 0.5;
    let p = view_pos(c, d);
    let dist = -p.z;
    let fade = 1.0 - smoothstep(ao.proj.w, ao.params.w, dist);
    if fade <= 0.0 {
        return OcclusionBentOut(texel(1.0, dist), vec4(0.0));
    }
    let n = normal_at(px, d);
    let radius = ao.params.x;
    let size = vec2<f32>(dims());
    let on_screen = min(radius * ao.proj.y * 0.5 * size.y / dist, ao.proj.z * size.y);
    if on_screen < 1.0 {
        return OcclusionBentOut(texel(1.0, dist), vec4(view_dir_to_world(n), fade));
    }
    let centre = view_pos(texel_centre(drawn_texel(c)), d);
    let gtao = gtao_visibility_and_bent(half, c, centre, n, on_screen);
    let vis = gtao.w;
    var bent_v = gtao.xyz;
    let open = 1.0 - ao.params.y * (1.0 - vis);
    let safe = select(1.0, clamp(open, 0.0, 1.0), vis >= 0.0);
    let local_ao = mix(1.0, safe, fade);
    var sky_vis = 1.0;
    var contact = 1.0;
    if ao.up_view.w > 0.001 {
        sky_vis = macro_sky_visibility(half, c, centre, n, dist);
    }
    if ao.sun_view.w > 0.001 {
        contact = sun_contact_shadow(half, centre, n, dist);
    }
    let sky_safe = select(1.0, clamp(sky_vis, 0.0, 1.0), sky_vis >= 0.0);
    let contact_safe = select(1.0, clamp(contact, 0.0, 1.0), contact >= 0.0);
    // Under overhangs/porches (low macro sky visibility), bias the bent normal subtly away
    // from the occluded overhead ceiling toward the open horizon / warm ground bounce. The
    // 0.35 is a look choice of ours [design].
    if ao.up_view.w > 0.001 {
        let tilt = bent_v - ao.up_view.xyz * ((1.0 - sky_safe) * 0.35);
        let t_len2 = dot(tilt, tilt);
        if t_len2 > 1e-6 {
            bent_v = tilt * inverseSqrt(t_len2);
        }
    }
    let bent_w = view_dir_to_world(bent_v);
    return OcclusionBentOut(vec4(local_ao, min(dist, SKY), sky_safe, contact_safe), vec4(bent_w, fade));
}

// Ground-truth ambient occlusion [documented: Jimenez, Wu, Pesce, Jarabo, "Practical
// Real-Time Strategies for Accurate Indirect Occlusion", SIGGRAPH 2016 course, the
// horizon-based visibility integral; written from the paper's maths, no code copied]: the
// cosine-weighted share of the hemisphere above pixel `c` (view-space position `p`,
// normal `n`) that the depth leaves open, 1 open, 0 closed. Per slice (a direction on
// the screen through the pixel and the view vector) the depth is marched outwards on both
// sides for the highest horizon, and the visible arc between the two horizons integrated
// analytically against the normal projected into the slice.
//
// [engineering choice, own maths] The slices' sum is divided by the same slices' integral
// with nothing in the way, not by their count: with a few slices the plain mean is 1 for
// open ground only on average over the directions (for a surface tilted by a from the
// view a slice gives between cos a and cos a + a sin a), which the pattern would show as
// a grain on open ground. The ratio is exactly 1 there with any slice count and tends to
// the same integral as the slices increase.
fn gtao_visibility(half: vec2<i32>, c: vec2<f32>, p: vec3<f32>, n: vec3<f32>, on_screen: f32) -> f32 {
    return gtao_visibility_and_bent(half, c, p, n, on_screen).w;
}

// Same GTAO horizon integral as `gtao_visibility`, also returning the view-space average
// unoccluded direction (bent normal) in `.xyz` alongside visibility in `.w`.
fn gtao_visibility_and_bent(half: vec2<i32>, c: vec2<f32>, p: vec3<f32>, n: vec3<f32>, on_screen: f32) -> vec4<f32> {
    let size = vec2<f32>(dims());
    let radius = ao.params.x;
    let p_len = length(p);
    let v = -p / max(p_len, 1e-6);
    let bias = min(p_len * DEPTH_BIAS, radius * DEPTH_BIAS_MAX_RATIO);
    let turn = pattern(half + frame_shift());
    let offset = step_offset(half + frame_shift());
    var visible = 0.0;
    var unblocked = 0.0;
    var bent_acc = vec3(0.0);
    // The variants' slice and step counts (NVF_PLAY_DEBUG_AO_VARIANT); SLICES and STEPS
    // otherwise. The slices stay evenly spread over the half turn: slice k of n at
    // (k + turn) pi / n, the sixteen turns between them.
    let slices = select(SLICES, i32(ao.variant.x), ao.variant.x > 0.5);
    let steps = select(STEPS, i32(ao.variant.y), ao.variant.y > 0.5);
    let thin = (u32(ao.variant.z) & VARIANT_THIN) != 0u;
    // The depth pyramid for the outer steps, but not from an upscaler's expanded depth
    // (render_scale, NVF_AO_BEFORE_FSR=0), whose steps read the depth as drawn; ssao.rs
    // `AmbientOcclusion::reads_pyramid` is the same test and skips the pyramid's passes then.
    let use_pyramid = ao.render_scale.x == ao.render_scale.z;
    let pyramid_mips = i32(textureNumLevels(depth_pyramid));
    for (var k = 0; k < slices; k++) {
        let phi = (f32(k) + turn) * PI / f32(slices);
        // The slice's direction on the screen (pixels, y down) and in view space (y up).
        let dir = vec2(cos(phi), sin(phi));
        let along = vec3(dir.x, -dir.y, 0.0);
        // The slice's tangent: in the slice, perpendicular to the view vector, towards `dir`.
        let tangent = normalize(along - v * dot(along, v));
        // The normal projected into the slice: its length and its angle from the view
        // vector, positive towards `dir`.
        let nt = dot(n, tangent);
        let nv = dot(n, v);
        let np_len = length(vec2(nt, nv));
        let gamma = select(0.0, atan2(nt, nv), np_len > 1e-6);
        let sin_g = sin(gamma);
        let cos_g = cos(gamma);
        // The highest horizon on each side as its cosine from the view vector, starting at
        // the edge of the normal's hemisphere (angle gamma + pi/2 towards `dir`, gamma - pi/2
        // away from it).
        var c_pos = -sin_g;
        var c_neg = sin_g;
        for (var j = 0; j < steps; j++) {
            let f = (f32(j) + offset) / f32(steps);
            // From a pixel away out to the radius on the screen, closer together near the
            // pixel, where the contact shadows are [engineering choice].
            let reach = 1.0 + f * f * (on_screen - 1.0);
            let mip = select(0, clamp(i32(floor(log2(max(reach * 0.25, 1.0)))), 0, pyramid_mips), use_pyramid);
            let s_pos = horizon_sample(c + dir * reach, p, v, bias, -sin_g, size, radius, mip);
            let s_neg = horizon_sample(c - dir * reach, p, v, bias, sin_g, size, radius, mip);
            if thin {
                c_pos = thin_horizon(c_pos, s_pos, -sin_g);
                c_neg = thin_horizon(c_neg, s_neg, sin_g);
            } else {
                c_pos = max(c_pos, s_pos.x);
                c_neg = max(c_neg, s_neg.x);
            }
        }
        let h_neg = max(-acos(clamp(c_neg, -1.0, 1.0)), gamma - HALF_PI);
        let h_pos = min(acos(clamp(c_pos, -1.0, 1.0)), gamma + HALF_PI);
        let slice_vis = np_len * (visible_arc(h_neg, gamma, cos_g, sin_g) + visible_arc(h_pos, gamma, cos_g, sin_g));
        visible += slice_vis;
        // The same with nothing in the way (h = gamma -/+ pi/2): cos g + g sin g.
        unblocked += np_len * (cos_g + gamma * sin_g);
        // Slice bent direction: midpoint between the two horizons in the slice plane,
        // recombined with the out-of-slice normal component (identically `n` when unoccluded),
        // the slices weighted by their visible arc (at least 0.02). Our own construction on
        // the paper's horizon angles, not its bent-normal formula [design].
        let h_mid = 0.5 * (h_neg + h_pos);
        let n_perp = n - (nt * tangent + nv * v);
        let slice_bent = n_perp + np_len * (sin(h_mid) * tangent + cos(h_mid) * v);
        bent_acc += slice_bent * max(slice_vis, 0.02);
    }
    let b_len2 = dot(bent_acc, bent_acc);
    let bent_v = select(n, bent_acc * inverseSqrt(b_len2), b_len2 > 1e-6);
    if unblocked <= 1e-5 {
        return vec4(bent_v, 1.0);
    }
    return vec4(bent_v, clamp(visible / unblocked, 0.0, 1.0));
}

// Variant `thin`: the horizon `h` (a cosine from the view vector) after `sample`
// (x: horizon cosine, y: decay weight in 0..THIN_DECAY) on a side whose hemisphere edge is
// `lowest`. A higher sample raises `h`; a lower sample decays `h` only by `sample.y` (zero
// for off-screen, sky, first-person, and out-of-radius foreground samples so they never
// erase real background occlusion or create bright halos around foreground plants). The
// occluder is taken to be thin (a leaf, a blade, a post) rather than the front of something
// solid [hypothesis: the course notes cited at `gtao_visibility` describe a heuristic of this
// kind for thin occluders; this form and its value are our own]. Under Physical lighting
// (#4287) a higher sample raises `h` only 0.36 of the way and a lower one decays it at 0.45
// where the others decay at THIN_DECAY, the same `sample.y` scaled, so the samples that may
// not decay `h` still do not [design: #4287's values, tuned by eye on #3828's branch].
fn thin_horizon(h: f32, sample: vec2<f32>, lowest: f32) -> f32 {
    @if(!NVF_AO_DISPLAY) if ao.up_view.w > 0.001 || ao.sun_view.w > 0.001 {
        return select(mix(h, max(sample.x, lowest), sample.y * (0.45 / THIN_DECAY)), mix(h, sample.x, 0.36), sample.x > h);
    }
    return select(mix(h, max(sample.x, lowest), sample.y), sample.x, sample.x > h);
}

// The integral of cos(t - gamma) |sin t| from the view vector (t = 0) to the horizon at
// angle `h` in the slice [documented: the paper's closed form,
// 1/4 (-cos(2h - gamma) + cos(gamma) + 2 h sin(gamma)), the same for either side].
fn visible_arc(h: f32, gamma: f32, cos_g: f32, sin_g: f32) -> f32 {
    return 0.25 * (cos_g - cos(2.0 * h - gamma) + 2.0 * h * sin_g);
}

// Horizon sample at screen position `q`: returns (horizon cosine, thin-occluder decay weight).
// Off-screen, sky, first-person, and out-of-radius foreground samples return (lowest, 0.0)
// so they neither raise the horizon nor decay an already-established horizon.
// Inner steps (`mip == 0`) read full-resolution depth; outer steps (`mip > 0`) read the
// half/quarter/eighth-resolution depth pyramid [engineering choice, #5170: bounds outer-step
// cache footprint while keeping contact steps at full resolution].
fn horizon_sample(q: vec2<f32>, p: vec3<f32>, v: vec3<f32>, bias: f32, lowest: f32, size: vec2<f32>, radius: f32, mip: i32) -> vec2<f32> {
    if any(q < vec2(0.0)) || any(q >= size) {
        return vec2(lowest, 0.0);
    }
    var st: vec2<f32>;
    var qd: f32;
    var dq = vec2(0.0);
    var mp = vec2(0);
    let level = mip - 1;
    if mip > 0 {
        let mip_size = vec2<i32>(textureDimensions(depth_pyramid, level));
        let scale = f32(1u << u32(mip));
        mp = clamp(vec2<i32>(floor(q / scale)), vec2(0), mip_size - 1);
        qd = textureLoad(depth_pyramid, mp, level).r;
        st = (vec2<f32>(mp) + 0.5) * scale;
    } else {
        // The position at the centre of the drawn texel `q` shows (without upscaling, the
        // pixel's centre).
        dq = drawn_texel(q);
        st = texel_centre(dq);
        qd = depth_at(vec2<i32>(floor(st)));
    }
    if qd <= 0.0 {
        return vec2(lowest, 0.0);
    }
    @if(!NVF_AO_DISPLAY) let physical = ao.up_view.w > 0.001 || ao.sun_view.w > 0.001;
    // Under Physical lighting (#4287) the farther of the sample and two diagonal neighbours
    // two texels away, so a twig or blade a texel or two wide does not stand for a wall;
    // neighbours outside the drawn viewport are skipped, as in `normal_at`. From the depth
    // pyramid's first level the neighbours are its own texels one away on the diagonal (two
    // pixels, as at full resolution). The coarser levels take no taps: one texel there is 4 or
    // 8 pixels, so the taps would erase a post many pixels wide, and their texels already
    // dropped every surface covering at most half a block (`second_smallest`) [engineering
    // choice, #5170].
    var eff_d = qd;
    @if(!NVF_AO_DISPLAY) if physical {
        var d_p = 0.0;
        var d_n = 0.0;
        if mip == 1 {
            d_p = pyramid_depth_checked(mp + vec2(1, 1), level);
            d_n = pyramid_depth_checked(mp - vec2(1, 1), level);
        } else if mip == 0 {
            let max_t = drawn_max();
            d_p = texel_depth_checked(dq + vec2(2.0, 2.0), max_t);
            d_n = texel_depth_checked(dq - vec2(2.0, 2.0), max_t);
        }
        if d_p > 0.0 {
            eff_d = min(eff_d, d_p);
        }
        if d_n > 0.0 {
            eff_d = min(eff_d, d_n);
        }
    }
    let raw_delta = view_pos(st, eff_d) - p;
    let raw_dd = dot(raw_delta, raw_delta);
    // The pixel's own drawn texel again (an upscaled depth, a step shorter than a texel):
    // no horizon and no decay from it.
    if raw_dd < 1e-8 {
        return vec2(lowest, 0.0);
    }
    // Under Physical lighting (#4287) a sample far in front of `p` for its sideways offset (a
    // slab of leaves in mid-air) counts less, as the falloff does [design: #4287's values].
    var slab = 1.0;
    @if(!NVF_AO_DISPLAY) if physical {
        let fwd = max(dot(raw_delta, v), 0.0);
        let lat = sqrt(max(raw_dd - fwd * fwd, 0.0));
        slab = 1.0 - smoothstep(lat * 0.9 + 6.0, lat * 1.8 + 22.0, fwd);
    }
    let delta = raw_delta - v * bias;
    let dd = dot(delta, delta);
    let dv = dot(delta, v);
    let cosine = dv * inverseSqrt(max(dd, 1e-4));
    let weight = (1.0 - smoothstep(FALLOFF_START, 1.0, raw_dd / (radius * radius))) * slab;
    let s = mix(lowest, cosine, weight);
    // Continuous thin decay: any sample strictly behind `p` (open gap past a thin leaf/post)
    // decays at full `THIN_DECAY`; foreground samples decay at `THIN_DECAY * weight`,
    // reaching 0 smoothly at/beyond `radius` (and, under Physical lighting, for a mid-air
    // slab) so distant foreground plants never erase wall AO.
    let decay = select(THIN_DECAY * weight, THIN_DECAY, dot(raw_delta, v) < 0.0);
    return vec2(s, decay);
}

// Long-range architectural sky-visibility constants (game units; ~3.2 m world radius).
const MACRO_RADIUS: f32 = 220.0;
const MACRO_STEPS: i32 = 8;
// (The macro samples take the view-ray DEPTH_BIAS too, capped at DEPTH_BIAS_MAX_RATIO of
// MACRO_RADIUS, in place of #4287's cosine bias of 0.04, for the reason given at DEPTH_BIAS.)
const MACRO_FALLOFF_START: f32 = 0.35;
const MACRO_FADE_START: f32 = 3200.0;
const MACRO_FADE_END: f32 = 6500.0;
const MACRO_THIN_RISE: f32 = 0.22;
const MACRO_THIN_DECAY: f32 = 0.55;

// Horizon sample for `macro_sky_visibility`, as `horizon_sample` takes it: (horizon cosine,
// decay weight in 0..MACRO_THIN_DECAY). Off-screen, sky, first-person (`depth_at` reads it as
// the sky) and out-of-radius or mid-air foreground samples return a decay of 0, so they
// neither raise the horizon nor erase one already found.
// As in `horizon_sample`, the steps from 8 pixels out (`mip` > 0) read the depth pyramid's
// level `mip - 1` instead of the full-resolution depth [engineering choice, #5170].
fn macro_horizon_sample(q: vec2<f32>, p: vec3<f32>, v: vec3<f32>, bias: f32, lowest: f32, size: vec2<f32>, radius: f32, mip: i32) -> vec2<f32> {
    if any(q < vec2(0.0)) || any(q >= size) {
        return vec2(lowest, 0.0);
    }
    var st: vec2<f32>;
    var qd: f32;
    var dq = vec2(0.0);
    var mp = vec2(0);
    let level = mip - 1;
    if mip > 0 {
        let mip_size = vec2<i32>(textureDimensions(depth_pyramid, level));
        let scale = f32(1u << u32(mip));
        mp = clamp(vec2<i32>(floor(q / scale)), vec2(0), mip_size - 1);
        qd = textureLoad(depth_pyramid, mp, level).r;
        st = (vec2<f32>(mp) + 0.5) * scale;
    } else {
        dq = drawn_texel(q);
        st = texel_centre(dq);
        qd = depth_at(vec2<i32>(floor(st)));
    }
    if qd <= 0.0 {
        return vec2(lowest, 0.0);
    }
    // Erode isolated foreground twigs/blades via two symmetric neighbor taps; neighbours
    // outside the drawn viewport are skipped, as in `normal_at`. At the depth pyramid's first
    // level the taps are its own texels one away on the diagonal, and the coarser levels take
    // none, as in `horizon_sample` [engineering choice, #5170: 2 pixels at the first level
    // against 3 at full resolution].
    var d_p = 0.0;
    var d_n = 0.0;
    if mip == 1 {
        d_p = pyramid_depth_checked(mp + vec2(1, 1), level);
        d_n = pyramid_depth_checked(mp - vec2(1, 1), level);
    } else if mip == 0 {
        let max_t = drawn_max();
        d_p = texel_depth_checked(dq + vec2(3.0, 3.0), max_t);
        d_n = texel_depth_checked(dq - vec2(3.0, 3.0), max_t);
    }
    var eff_d = qd;
    if d_p > 0.0 {
        eff_d = min(eff_d, d_p);
    }
    if d_n > 0.0 {
        eff_d = min(eff_d, d_n);
    }
    let raw_delta = view_pos(st, eff_d) - p;
    let raw_dd = dot(raw_delta, raw_delta);
    if raw_dd < 1e-8 {
        return vec2(lowest, 0.0);
    }
    // Foreground slab-thickness attenuation so mid-air foliage does not act like solid walls.
    let fwd = max(dot(raw_delta, v), 0.0);
    let lat = sqrt(max(raw_dd - fwd * fwd, 0.0));
    let slab = 1.0 - smoothstep(lat * 0.85 + 8.0, lat * 1.7 + 26.0, fwd);
    let delta = raw_delta - v * bias;
    let cosine = dot(delta, v) * inverseSqrt(max(dot(delta, delta), 1e-4));
    let weight = (1.0 - smoothstep(MACRO_FALLOFF_START, 1.0, raw_dd / (radius * radius))) * slab;
    let decay = select(MACRO_THIN_DECAY * weight, MACRO_THIN_DECAY, dot(raw_delta, v) < 0.0);
    return vec2(mix(lowest, cosine, weight), decay);
}

// Upward-weighted architectural sky-visibility (`.b`): detects roofs/awnings/overhangs.
fn macro_sky_visibility(half: vec2<i32>, c: vec2<f32>, p: vec3<f32>, n: vec3<f32>, dist: f32) -> f32 {
    let fade = 1.0 - smoothstep(MACRO_FADE_START, MACRO_FADE_END, dist);
    if fade <= 0.0 {
        return 1.0;
    }
    let size = vec2<f32>(dims());
    // `ao.proj.z` is a share of the picture's height (ssao.rs `MAX_SCREEN_RADIUS`), so the cap
    // is in pixels only times the height, as the main estimate's is (`occlusion`): 1.6 times its largest
    // radius (128 pixels at 1080 lines). Without the height it was 0.12 pixels and the
    // function always returned 1 (#5373).
    let max_px = ao.proj.z * size.y * 1.6;
    let on_screen = min(MACRO_RADIUS * ao.proj.y * 0.5 * size.y / dist, max_px);
    if on_screen < 4.0 {
        return 1.0;
    }
    let p_len = length(p);
    let v = -p / max(p_len, 1e-6);
    let bias = min(p_len * DEPTH_BIAS, MACRO_RADIUS * DEPTH_BIAS_MAX_RATIO);
    let up_v = normalize(ao.up_view.xyz);
    let turn = pattern(half);
    let offset = step_offset(half);
    let slices = select(SLICES, i32(ao.variant.x), ao.variant.x > 0.5);
    var visible = 0.0;
    var unblocked = 0.0;
    // The depth pyramid for the steps from 8 pixels out, under the same rule as
    // `gtao_visibility`'s (not from an upscaler's expanded depth; ssao.rs
    // `AmbientOcclusion::reads_pyramid`) [engineering choice, #5170]; the nearer steps read the
    // full resolution.
    let use_pyramid = ao.render_scale.x == ao.render_scale.z;
    let pyramid_mips = i32(textureNumLevels(depth_pyramid));
    for (var k = 0; k < slices; k++) {
        let phi = (f32(k) + turn) * PI / f32(slices);
        let dir = vec2(cos(phi), sin(phi));
        let along = vec3(dir.x, -dir.y, 0.0);
        let tangent = normalize(along - v * dot(along, v));
        let nt = dot(n, tangent);
        let nv = dot(n, v);
        let np_len = length(vec2(nt, nv));
        let gamma = select(0.0, atan2(nt, nv), np_len > 1e-6);
        let sin_g = sin(gamma);
        let cos_g = cos(gamma);
        var c_pos = -sin_g;
        var c_neg = sin_g;
        for (var j = 0; j < MACRO_STEPS; j++) {
            let f = (f32(j) + offset) / f32(MACRO_STEPS);
            let reach = 3.0 + f * f * (on_screen - 3.0);
            let mip = select(0, clamp(i32(floor(log2(max(reach * 0.25, 1.0)))), 0, pyramid_mips), use_pyramid);
            let s_pos = macro_horizon_sample(c + dir * reach, p, v, bias, -sin_g, size, MACRO_RADIUS, mip);
            let s_neg = macro_horizon_sample(c - dir * reach, p, v, bias, sin_g, size, MACRO_RADIUS, mip);
            c_pos = select(mix(c_pos, max(s_pos.x, -sin_g), s_pos.y), mix(c_pos, s_pos.x, MACRO_THIN_RISE), s_pos.x > c_pos);
            c_neg = select(mix(c_neg, max(s_neg.x, sin_g), s_neg.y), mix(c_neg, s_neg.x, MACRO_THIN_RISE), s_neg.x > c_neg);
        }
        let h_neg = max(-acos(clamp(c_neg, -1.0, 1.0)), gamma - HALF_PI);
        let h_pos = min(acos(clamp(c_pos, -1.0, 1.0)), gamma + HALF_PI);
        let up_t = dot(tangent, up_v);
        let w_pos = 0.55 + 0.95 * max(up_t, 0.0);
        let w_neg = 0.55 + 0.95 * max(-up_t, 0.0);
        visible += np_len * (w_neg * visible_arc(h_neg, gamma, cos_g, sin_g) + w_pos * visible_arc(h_pos, gamma, cos_g, sin_g));
        unblocked += np_len * (w_neg * visible_arc(gamma - HALF_PI, gamma, cos_g, sin_g) + w_pos * visible_arc(gamma + HALF_PI, gamma, cos_g, sin_g));
    }
    if unblocked <= 1e-5 {
        return 1.0;
    }
    let macro_vis = 1.0 - ao.up_view.w * (1.0 - clamp(visible / unblocked, 0.0, 1.0));
    return mix(1.0, macro_vis, fade);
}

// Screen-space sun contact shadow constants (game units; tight close-up contact seams).
const CONTACT_STEPS: i32 = 12;
const CONTACT_LENGTH: f32 = 24.0;
const CONTACT_FADE_START: f32 = 160.0;
const CONTACT_FADE_END: f32 = 380.0;

// Tight screen-space directional raymarch for crisp ground/bush/wheel contact shadows (`.a`).
fn sun_contact_shadow(half: vec2<i32>, p: vec3<f32>, n: vec3<f32>, dist: f32) -> f32 {
    if ao.sun_view.w <= 0.001 || dist >= CONTACT_FADE_END {
        return 1.0;
    }
    let sun_dir = normalize(ao.sun_view.xyz);
    let ndotl = dot(n, sun_dir);
    if ndotl <= 0.02 {
        return 1.0;
    }
    let ray_len = clamp(CONTACT_LENGTH * (0.75 + 0.0003 * dist), 14.0, 32.0);
    let p0 = p + n * (0.25 + 0.0010 * dist) + sun_dir * (0.30 + 0.0008 * dist);
    var t_max = 1.0;
    if sun_dir.z > 1e-4 {
        let max_dz = (-ao.params.z * 1.15) - p0.z;
        if max_dz <= 0.0 {
            return 1.0;
        }
        t_max = min(1.0, max_dz / (sun_dir.z * ray_len));
    }
    let size = vec2<f32>(dims());
    // Cap screen-space march span to 24 px so steps stay <= 2 px apart and never dot thin geometry.
    let px0 = project_view(p0, size);
    let px1 = project_view(p0 + sun_dir * (ray_len * t_max), size);
    let delta_px = px1 - px0;
    let screen_span = length(delta_px);
    if screen_span > 24.0 {
        t_max *= 24.0 / screen_span;
    }
    let step_screen_dir = select(vec2(1.0, 0.0), delta_px / max(screen_span, 1e-4), screen_span > 1e-3);
    let perp = vec2(-step_screen_dir.y, step_screen_dir.x) * 3.0;
    let jitter = pattern(half);
    let min_bias = 0.30 + 0.0010 * dist;
    let thickness = 3.2 + 0.004 * dist;
    var hit = 0.0;
    for (var i = 0; i < CONTACT_STEPS; i++) {
        let t = ((f32(i) + jitter) / f32(CONTACT_STEPS)) * t_max;
        let qv = p0 + sun_dir * (ray_len * t);
        let qpx = project_view(qv, size);
        if any(qpx < vec2(0.0)) || any(qpx >= size) {
            break;
        }
        // `depth_at` reads first-person shapes as the sky (0), so they cast no contact shadow.
        let qd = depth_at(vec2<i32>(floor(qpx)));
        if qd <= 0.0 {
            continue;
        }
        let scene_z = ao.params.z / qd;
        let ray_z = -qv.z;
        let dz = ray_z - scene_z;
        if dz > min_bias && dz < thickness {
            let qd2 = depth_at(vec2<i32>(floor(qpx + perp)));
            let qd3 = depth_at(vec2<i32>(floor(qpx - perp)));
            if qd2 <= 0.0 || qd3 <= 0.0 {
                continue;
            }
            let eff_d = min(qd, min(qd2, qd3));
            let dz2 = ray_z - (ao.params.z / eff_d);
            if dz2 > min_bias && dz2 < thickness {
                let uv = qpx / size;
                let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
                let edge_fade = smoothstep(0.0, 0.06, edge);
                let conf = (1.0 - smoothstep(0.75, 1.0, t)) * (1.0 - smoothstep(thickness * 0.70, thickness, dz2)) * edge_fade;
                hit += conf * 0.34;
            }
        }
    }
    let strength = ao.sun_view.w * (1.0 - smoothstep(CONTACT_FADE_START, CONTACT_FADE_END, dist)) * smoothstep(0.02, 0.14, ndotl);
    return 1.0 - 0.28 * strength * clamp(hit, 0.0, 1.0);
}

@fragment
fn apply(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let src = textureSample(screen, screen_sampler, in.uv);
    let px = vec2<i32>(floor(in.position.xy));
    let d = depth_at(px);
    let shown = ao.mode.y > 0.5;
    if d <= 0.0 || ao.params.z / d >= ao.params.w {
        return select(src, vec4(1.0, 1.0, 1.0, src.a), shown);
    }
    let open = openness_at(px, d);
    // The factor alone as grey (NVF_PLAY_DEBUG_AO=view).
    return select(vec4(src.rgb * open, src.a), vec4(open, open, open, src.a), shown);
}

// Before FSR: the factor the picture is multiplied by, through the pipeline's blend (the
// render-size rectangle of the HDR picture and of FSR's opaque copy, ssao.rs `ao_before_fsr`).
// With the grey view the pipeline's blend replaces the colour instead (ssao.rs).
@fragment
fn multiply(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(in.position.xy));
    let d = depth_at(px);
    if d <= 0.0 || ao.params.z / d >= ao.params.w {
        return vec4(1.0);
    }
    // Never a value outside 0..1 nor NaN (comparisons with NaN are false): FSR's exposure
    // averages the whole HDR picture, so one NaN pixel would blacken the frame.
    let open = openness_at(px, d);
    let safe = select(1.0, min(open, 1.0), open >= 0.0);
    return vec4(safe, safe, safe, 1.0);
}

// Under multisampling (ssao.rs `resolve_depth`): the depth prepass resolved once to one
// sample, written as depth into a single-sampled texture of the prepass's format, which the
// passes then read with their single-sampled pipelines. The value is sample 0 as it is, so
// every pass reads what it read from the multisampled depth, bit for bit (variant `nearest`,
// which took the nearest sample here, went in #5170). Without multisampling it is not run
// (its layout takes only the multisampled depth); it is written for either depth so the
// shader's test resolves one source.
@fragment
fn resolve_depth(in: FullscreenVertexOutput) -> @builtin(frag_depth) f32 {
    let p = vec2<i32>(floor(in.position.xy));
    return textureLoad(depth, p, 0);
}

// In the lighting (ssao.rs `ao_lighting_pass`, ssao_lighting.rs): for each half-resolution
// texel q the factor of the full pixel 2q, denoised by the same filter `apply` and
// `multiply` use (`openness_at`, a variant's included), with that pixel's distance, so
// the lighting can take each fragment's factor from the texels of its own surface
// (ssao_lighting.wesl `nvf_ambient_visibility`). The sky and pixels beyond the fade hold 1.
@fragment
fn denoise(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(in.position.xy)) * 2;
    let d = depth_at(px);
    if d <= 0.0 {
        return texel(1.0, SKY);
    }
    let dist = ao.params.z / d;
    if dist >= ao.params.w {
        return texel(1.0, dist);
    }
    let open = openness_at(px, d);
    // Never NaN nor outside 0..1 (comparisons with NaN are false).
    let safe = select(1.0, clamp(open, 0.0, 1.0), open >= 0.0);
    @if(!NVF_AO_DISPLAY) if ao.up_view.w > 0.001 || ao.sun_view.w > 0.001 {
        let phys = denoise_physical_channels(px, d, safe);
        return vec4(phys.x, min(dist, SKY), phys.y, phys.z);
    }
    return texel(safe, dist);
}

// Stage 1 physical denoise: symmetric 5x5 core (as `openness_at`) + stride-2 5x5 foliage/distance ring over `.r`, `.b`, `.a`.
fn denoise_physical_channels(px: vec2<i32>, d: f32, ao_in: f32) -> vec3<f32> {
    let near = ao.params.z;
    let z = near / d;
    let grad = depth_gradient(px, d);
    let size = vec2<i32>(textureDimensions(openness));
    let half = px >> vec2(1u);
    let odd = px & vec2(1);
    let dist_blur = smoothstep(110.0, 420.0, z);
    let soft_tol = (0.45 + 0.35 * dist_blur) * z + 85.0;
    var plane_sum = vec3(0.0);
    var plane_w = 0.0;
    var dist_sum = vec3(0.0);
    var dist_w = 0.0;
    var soft_sum = vec3(0.0);
    var soft_count = 0.0;
    var nearest = vec3(1.0);
    var nearest_gap = 3.4e38;
    var min_v = vec3(1.0);
    var max_v = vec3(0.0);
    var valid_minmax = false;
    // The core: the symmetric kernel of `openness_at` (centred on `px`, every 4 x 4 phase of
    // the sample pattern weighed 1 on a plane), not the 4 x 4 window that sat a pixel up and
    // left of `px`.
    for (var dy = -2; dy <= 2; dy++) {
        let sy = select(select(1.0, 0.5, dy == -2 || dy == 2), select(1.0, 0.0, dy == -2), odd.y == 1);
        if sy <= 0.0 {
            continue;
        }
        for (var dx = -2; dx <= 2; dx++) {
            let sx = select(select(1.0, 0.5, dx == -2 || dx == 2), select(1.0, 0.0, dx == -2), odd.x == 1);
            if sx <= 0.0 {
                continue;
            }
            let spatial = sx * sy;
            let q = clamp(half + vec2(dx, dy), vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            let v = vec3(t.r, t.b, t.a);
            let expected = d + dot(grad, vec2<f32>(q * 2 - px));
            let plane = near / max(expected, 1e-7);
            let gap = select(3.4e38, abs(t.g - plane), expected > 0.0);
            let w = spatial * max(1.0 - gap / (DENOISE_TOLERANCE * plane + 1.0), 0.0);
            plane_sum += v * w;
            plane_w += w;
            let own_gap = abs(t.g - z);
            let wd = spatial * max(1.0 - own_gap / (FALLBACK_TOLERANCE * z + 1.0), 0.0);
            dist_sum += v * wd;
            dist_w += wd;
            if wd > 0.0 {
                min_v = min(min_v, v);
                max_v = max(max_v, v);
                valid_minmax = true;
            }
            if own_gap < nearest_gap {
                nearest_gap = own_gap;
                nearest = v;
            }
            if t.g > 0.0 && t.g < SKY * 0.99 && own_gap <= soft_tol {
                soft_sum += v * spatial;
                soft_count += spatial;
            }
        }
    }
    // Outer ring at stride 2 (+-4 half-res texels = 18x18 screen px) for soft grass/bush/distant blur.
    for (var dy = -2; dy <= 2; dy++) {
        for (var dx = -2; dx <= 2; dx++) {
            if abs(dx) <= 1 && abs(dy) <= 1 {
                continue;
            }
            let q = clamp(half + vec2(dx, dy) * 2, vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            if t.g > 0.0 && t.g < SKY * 0.99 && abs(t.g - z) <= soft_tol {
                soft_sum += vec3(t.r, t.b, t.a);
                soft_count += 1.0;
            }
        }
    }
    let planar = smoothstep(PLANE_WEIGHT_FEW, PLANE_WEIGHT_FEW + PLANE_WEIGHT_BLEND, plane_w);
    let plane_mean = select(nearest, plane_sum / plane_w, plane_w > 0.0);
    let dist_mean = select(nearest, dist_sum / dist_w, dist_w > 0.0);
    let soft_mean = select(dist_mean, soft_sum / soft_count, soft_count > 0.0);
    let spread = select(0.0, max(max_v.x - min_v.x, max(max_v.y - min_v.y, max_v.z - min_v.z)), valid_minmax);
    let var_pull = smoothstep(0.08, 0.25, spread);
    let foliage_rough = 1.0 - smoothstep(3.0, 11.0, plane_w);
    let heavy_blur = max(dist_blur, max(foliage_rough, var_pull));

    var out = mix(dist_mean, plane_mean, planar * (1.0 - 0.65 * var_pull));
    out.x = mix(ao_in, out.x, max(heavy_blur, 1.0 - planar));

    if soft_count > 0.0 {
        let sparse = 1.0 - smoothstep(SPARSE_FULL, SPARSE_NONE, plane_w);
        let pull = max(SOFT_PULL * sparse, clamp(0.45 + 0.50 * heavy_blur, 0.0, 0.95) * step(0.02, heavy_blur));
        if pull > 0.0 {
            out = mix(out, soft_mean, pull);
        }
        let isolated = 1.0 - smoothstep(1.5, 4.5, dist_w);
        if isolated > 0.0 {
            out = mix(out, max(soft_mean, vec3(0.84, 0.88, 0.96)), isolated * 0.70);
        }
    }
    return select(vec3(1.0), clamp(out, vec3(0.0), vec3(1.0)), out >= vec3(0.0));
}

// Stage 2 physical denoise: one 7x7 Gaussian a-trous pass, 49 taps plus 5 (not separable; up to 50x50 px at distance
// or on non-planar grass/bushes). Passes through unchanged when physical PBR channels are off.
@fragment
fn denoise_wide(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let half = vec2<i32>(floor(in.position.xy));
    let size = vec2<i32>(textureDimensions(openness));
    let c = textureLoad(openness, clamp(half, vec2(0), size - 1), 0);
    if ao.up_view.w <= 0.001 && ao.sun_view.w <= 0.001 {
        return c;
    }
    let z = c.g;
    if z <= 0.0 || z >= SKY * 0.99 {
        return c;
    }
    let zw = textureLoad(openness, clamp(half + vec2(-2, 0), vec2(0), size - 1), 0).g;
    let ze = textureLoad(openness, clamp(half + vec2(2, 0), vec2(0), size - 1), 0).g;
    let zn = textureLoad(openness, clamp(half + vec2(0, -2), vec2(0), size - 1), 0).g;
    let zs = textureLoad(openness, clamp(half + vec2(0, 2), vec2(0), size - 1), 0).g;
    let inv_z = 1.0 / max(z, 1.0);
    let sky_edge = zw <= 0.0 || ze <= 0.0 || zn <= 0.0 || zs <= 0.0 || zw >= SKY * 0.99 || ze >= SKY * 0.99 || zn >= SKY * 0.99 || zs >= SKY * 0.99;
    let err_x = abs(0.5 * (1.0 / max(zw, 1.0) + 1.0 / max(ze, 1.0)) - inv_z) * z;
    let err_y = abs(0.5 * (1.0 / max(zn, 1.0) + 1.0 / max(zs, 1.0)) - inv_z) * z;
    let foliage_rough = select(smoothstep(0.03, 0.20, max(err_x, err_y)), 1.0, sky_edge);
    let dist_blur = smoothstep(110.0, 420.0, z);
    let blur_amt = max(dist_blur, foliage_rough);
    let stride = select(2, 3, dist_blur > 0.25 || foliage_rough > 0.35) + select(0, 1, dist_blur > 0.65);
    let tol = (0.06 + 0.55 * blur_amt) * z + 2.0 + 95.0 * blur_amt;

    var g_w = array<f32, 7>(1.0, 6.0, 15.0, 20.0, 15.0, 6.0, 1.0);
    var sum = vec3(0.0);
    var w_sum = 0.0;
    for (var dy = -3; dy <= 3; dy++) {
        let wy = g_w[dy + 3];
        for (var dx = -3; dx <= 3; dx++) {
            let q = clamp(half + vec2(dx, dy) * stride, vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            if t.g <= 0.0 || t.g >= SKY * 0.99 {
                continue;
            }
            let w_depth = max(1.0 - abs(t.g - z) / tol, 0.0);
            let w = wy * g_w[dx + 3] * w_depth;
            sum += vec3(t.r, t.b, t.a) * w;
            w_sum += w;
        }
    }
    let res = select(vec3(c.r, c.b, c.a), sum / w_sum, w_sum > 1e-4);
    let safe_res = select(vec3(1.0), clamp(res, vec3(0.0), vec3(1.0)), res >= vec3(0.0));
    return vec4(safe_res.x, min(z, SKY), safe_res.y, safe_res.z);
}

// Stage 1 Physical MRT denoise: identical bilateral weights to `denoise_physical_channels`,
// jointly filtering both AO/sky-vis/sun-contact and the world-space GTAO bent normal.
@fragment
fn denoise_bent(in: FullscreenVertexOutput) -> OcclusionBentOut {
    let half = vec2<i32>(floor(in.position.xy));
    let px = half * 2;
    let d = depth_at(px);
    if d <= 0.0 {
        return OcclusionBentOut(texel(1.0, SKY), vec4(0.0));
    }
    let dist = ao.params.z / d;
    if dist >= ao.params.w {
        return OcclusionBentOut(texel(1.0, dist), vec4(0.0));
    }
    let open = openness_at(px, d);
    let safe = select(1.0, clamp(open, 0.0, 1.0), open >= 0.0);
    let near = ao.params.z;
    let z = dist;
    let grad = depth_gradient(px, d);
    let size = vec2<i32>(textureDimensions(openness));
    let odd = px & vec2(1);
    let dist_blur = smoothstep(110.0, 420.0, z);
    let soft_tol = (0.45 + 0.35 * dist_blur) * z + 85.0;
    var plane_sum = vec3(0.0);
    var plane_w = 0.0;
    var dist_sum = vec3(0.0);
    var dist_w = 0.0;
    var soft_sum = vec3(0.0);
    var soft_count = 0.0;
    var bent_plane = vec4(0.0);
    var bent_dist = vec4(0.0);
    var bent_soft = vec4(0.0);
    var nearest = vec3(1.0);
    var nearest_bent = vec4(0.0);
    var nearest_gap = 3.4e38;
    var min_v = vec3(1.0);
    var max_v = vec3(0.0);
    var valid_minmax = false;
    for (var dy = -2; dy <= 2; dy++) {
        let sy = select(select(1.0, 0.5, dy == -2 || dy == 2), select(1.0, 0.0, dy == -2), odd.y == 1);
        if sy <= 0.0 {
            continue;
        }
        for (var dx = -2; dx <= 2; dx++) {
            let sx = select(select(1.0, 0.5, dx == -2 || dx == 2), select(1.0, 0.0, dx == -2), odd.x == 1);
            if sx <= 0.0 {
                continue;
            }
            let spatial = sx * sy;
            let q = clamp(half + vec2(dx, dy), vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            let b = textureLoad(bent_in, q, 0);
            let v = vec3(t.r, t.b, t.a);
            let expected = d + dot(grad, vec2<f32>(q * 2 - px));
            let plane = near / max(expected, 1e-7);
            let gap = select(3.4e38, abs(t.g - plane), expected > 0.0);
            let w = spatial * max(1.0 - gap / (DENOISE_TOLERANCE * plane + 1.0), 0.0);
            plane_sum += v * w;
            plane_w += w;
            bent_plane += b * w;
            let own_gap = abs(t.g - z);
            let wd = spatial * max(1.0 - own_gap / (FALLBACK_TOLERANCE * z + 1.0), 0.0);
            dist_sum += v * wd;
            dist_w += wd;
            bent_dist += b * wd;
            if wd > 0.0 {
                min_v = min(min_v, v);
                max_v = max(max_v, v);
                valid_minmax = true;
            }
            if own_gap < nearest_gap {
                nearest_gap = own_gap;
                nearest = v;
                nearest_bent = b;
            }
            if t.g > 0.0 && t.g < SKY * 0.99 && own_gap <= soft_tol {
                soft_sum += v * spatial;
                bent_soft += b * spatial;
                soft_count += spatial;
            }
        }
    }
    for (var dy = -2; dy <= 2; dy++) {
        for (var dx = -2; dx <= 2; dx++) {
            if abs(dx) <= 1 && abs(dy) <= 1 {
                continue;
            }
            let q = clamp(half + vec2(dx, dy) * 2, vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            if t.g > 0.0 && t.g < SKY * 0.99 && abs(t.g - z) <= soft_tol {
                soft_sum += vec3(t.r, t.b, t.a);
                bent_soft += textureLoad(bent_in, q, 0);
                soft_count += 1.0;
            }
        }
    }
    let planar = smoothstep(PLANE_WEIGHT_FEW, PLANE_WEIGHT_FEW + PLANE_WEIGHT_BLEND, plane_w);
    let plane_mean = select(nearest, plane_sum / plane_w, plane_w > 0.0);
    let dist_mean = select(nearest, dist_sum / dist_w, dist_w > 0.0);
    let soft_mean = select(dist_mean, soft_sum / soft_count, soft_count > 0.0);
    let b_plane_mean = select(nearest_bent, bent_plane / plane_w, plane_w > 0.0);
    let b_dist_mean = select(nearest_bent, bent_dist / dist_w, dist_w > 0.0);
    let b_soft_mean = select(b_dist_mean, bent_soft / soft_count, soft_count > 0.0);
    let spread = select(0.0, max(max_v.x - min_v.x, max(max_v.y - min_v.y, max_v.z - min_v.z)), valid_minmax);
    let var_pull = smoothstep(0.08, 0.25, spread);
    let foliage_rough = 1.0 - smoothstep(3.0, 11.0, plane_w);
    let heavy_blur = max(dist_blur, max(foliage_rough, var_pull));

    var out = mix(dist_mean, plane_mean, planar * (1.0 - 0.65 * var_pull));
    var b_out = mix(b_dist_mean, b_plane_mean, planar * (1.0 - 0.65 * var_pull));
    out.x = mix(safe, out.x, max(heavy_blur, 1.0 - planar));

    if soft_count > 0.0 {
        let sparse = 1.0 - smoothstep(SPARSE_FULL, SPARSE_NONE, plane_w);
        let pull = max(SOFT_PULL * sparse, clamp(0.45 + 0.50 * heavy_blur, 0.0, 0.95) * step(0.02, heavy_blur));
        if pull > 0.0 {
            out = mix(out, soft_mean, pull);
            b_out = mix(b_out, b_soft_mean, pull * 0.65);
        }
        let isolated = 1.0 - smoothstep(1.5, 4.5, dist_w);
        if isolated > 0.0 {
            out = mix(out, max(soft_mean, vec3(0.84, 0.88, 0.96)), isolated * 0.70);
        }
    }
    let phys = select(vec3(1.0), clamp(out, vec3(0.0), vec3(1.0)), out >= vec3(0.0));
    let b_len2 = dot(b_out.xyz, b_out.xyz);
    let b_norm = select(vec4(0.0), vec4(b_out.xyz * inverseSqrt(b_len2), clamp(b_out.w, 0.0, 1.0)), b_len2 > 1e-4 && b_out.w > 0.01);
    return OcclusionBentOut(vec4(phys.x, min(dist, SKY), phys.y, phys.z), b_norm);
}

// Stage 2 Physical MRT wide denoise: identical 7x7 Gaussian a-trous bilateral weights to
// `denoise_wide`, jointly smoothing both AO/sky-vis/sun-contact and the world-space bent normal.
@fragment
fn denoise_wide_bent(in: FullscreenVertexOutput) -> OcclusionBentOut {
    let half = vec2<i32>(floor(in.position.xy));
    let size = vec2<i32>(textureDimensions(openness));
    let c = textureLoad(openness, clamp(half, vec2(0), size - 1), 0);
    let cb = textureLoad(bent_in, clamp(half, vec2(0), size - 1), 0);
    if ao.up_view.w <= 0.001 && ao.sun_view.w <= 0.001 {
        return OcclusionBentOut(c, cb);
    }
    let z = c.g;
    if z <= 0.0 || z >= SKY * 0.99 {
        return OcclusionBentOut(c, vec4(0.0));
    }
    let zw = textureLoad(openness, clamp(half + vec2(-2, 0), vec2(0), size - 1), 0).g;
    let ze = textureLoad(openness, clamp(half + vec2(2, 0), vec2(0), size - 1), 0).g;
    let zn = textureLoad(openness, clamp(half + vec2(0, -2), vec2(0), size - 1), 0).g;
    let zs = textureLoad(openness, clamp(half + vec2(0, 2), vec2(0), size - 1), 0).g;
    let inv_z = 1.0 / max(z, 1.0);
    let sky_edge = zw <= 0.0 || ze <= 0.0 || zn <= 0.0 || zs <= 0.0 || zw >= SKY * 0.99 || ze >= SKY * 0.99 || zn >= SKY * 0.99 || zs >= SKY * 0.99;
    let err_x = abs(0.5 * (1.0 / max(zw, 1.0) + 1.0 / max(ze, 1.0)) - inv_z) * z;
    let err_y = abs(0.5 * (1.0 / max(zn, 1.0) + 1.0 / max(zs, 1.0)) - inv_z) * z;
    let foliage_rough = select(smoothstep(0.03, 0.20, max(err_x, err_y)), 1.0, sky_edge);
    let dist_blur = smoothstep(110.0, 420.0, z);
    let blur_amt = max(dist_blur, foliage_rough);
    let stride = select(2, 3, dist_blur > 0.25 || foliage_rough > 0.35) + select(0, 1, dist_blur > 0.65);
    let tol = (0.06 + 0.55 * blur_amt) * z + 2.0 + 95.0 * blur_amt;

    var g_w = array<f32, 7>(1.0, 6.0, 15.0, 20.0, 15.0, 6.0, 1.0);
    var sum = vec3(0.0);
    var b_sum = vec4(0.0);
    var w_sum = 0.0;
    for (var dy = -3; dy <= 3; dy++) {
        let wy = g_w[dy + 3];
        for (var dx = -3; dx <= 3; dx++) {
            let q = clamp(half + vec2(dx, dy) * stride, vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            if t.g <= 0.0 || t.g >= SKY * 0.99 {
                continue;
            }
            let w_depth = max(1.0 - abs(t.g - z) / tol, 0.0);
            let w = wy * g_w[dx + 3] * w_depth;
            sum += vec3(t.r, t.b, t.a) * w;
            b_sum += textureLoad(bent_in, q, 0) * w;
            w_sum += w;
        }
    }
    let res = select(vec3(c.r, c.b, c.a), sum / w_sum, w_sum > 1e-4);
    let b_res = select(cb, b_sum / w_sum, w_sum > 1e-4);
    let safe_res = select(vec3(1.0), clamp(res, vec3(0.0), vec3(1.0)), res >= vec3(0.0));
    let b_len2 = dot(b_res.xyz, b_res.xyz);
    let b_norm = select(vec4(0.0), vec4(b_res.xyz * inverseSqrt(b_len2), clamp(b_res.w, 0.0, 1.0)), b_len2 > 1e-4 && b_res.w > 0.01);
    return OcclusionBentOut(vec4(safe_res.x, min(z, SKY), safe_res.y, safe_res.z), b_norm);
}

// How open pixel `px` (depth value `d`, not the sky) is, from the half-resolution texels.
fn openness_at(px: vec2<i32>, d: f32) -> f32 {
    let near = ao.params.z;
    let z = near / d;
    let grad = depth_gradient(px, d);
    let size = vec2<i32>(textureDimensions(openness));
    let half = px >> vec2(1u);
    let odd = px & vec2(1);
    var total = 0.0;
    var weight = 0.0;
    // The same texels weighed by the gap to this pixel's own distance alone (the fallback
    // where few lie on its plane, PLANE_WEIGHT_FEW).
    var dist_total = 0.0;
    var dist_weight = 0.0;
    // The texel nearest this pixel's distance, for a pixel no texel shares a surface with
    // (a pole or a grass blade a pixel wide, a silhouette pixel in an odd row or column).
    var nearest = 1.0;
    var nearest_gap = 3.4e38;
    // Variant `soft`: the plain sum and count of the texels within SOFT_TOLERANCE of this
    // pixel's distance.
    var soft_total = 0.0;
    var soft_count = 0.0;
    // Symmetric kernel centred on `px` whose 4 x 4 Bayer phase sums equal 1 on a flat plane:
    // for even axes (`odd == 0`, including all of `denoise`), offsets -2..=2 take weights
    // [0.5, 1, 1, 1, 0.5] (centroid 0, total 4); for odd axes (`odd == 1`), offsets -1..=2
    // take [0, 1, 1, 1, 1] (centroid 0, total 4). Total flat-plane weight stays 16.
    for (var dy = -2; dy <= 2; dy++) {
        let sy = select(select(1.0, 0.5, dy == -2 || dy == 2), select(1.0, 0.0, dy == -2), odd.y == 1);
        if sy <= 0.0 {
            continue;
        }
        for (var dx = -2; dx <= 2; dx++) {
            let sx = select(select(1.0, 0.5, dx == -2 || dx == 2), select(1.0, 0.0, dx == -2), odd.x == 1);
            if sx <= 0.0 {
                continue;
            }
            let spatial = sx * sy;
            let q = clamp(half + vec2(dx, dy), vec2(0), size - 1);
            let t = textureLoad(openness, q, 0);
            // The depth value this pixel's plane has at the texel's pixel: under the reverse
            // infinite projection a plane's depth values are affine in the screen position
            // (depth = near / distance), so the plane is followed exactly, a slope seen at a
            // grazing angle too, and a texel off it (across a depth edge) is left out.
            let expected = d + dot(grad, vec2<f32>(q * 2 - px));
            let plane = near / max(expected, 1e-7);
            let gap = select(3.4e38, abs(t.g - plane), expected > 0.0);
            let w = spatial * max(1.0 - gap / (DENOISE_TOLERANCE * plane + 1.0), 0.0);
            total += t.r * w;
            weight += w;
            let own_gap = abs(t.g - z);
            let wd = spatial * max(1.0 - own_gap / (FALLBACK_TOLERANCE * z + 1.0), 0.0);
            dist_total += t.r * wd;
            dist_weight += wd;
            if own_gap < nearest_gap {
                nearest_gap = own_gap;
                nearest = t.r;
            }
            if own_gap <= SOFT_TOLERANCE * z + 1.0 {
                soft_total += t.r * spatial;
                soft_count += spatial;
            }
        }
    }
    // The plane's weights where enough texels lie on it, the distance's where few do.
    let planar = smoothstep(PLANE_WEIGHT_FEW, PLANE_WEIGHT_FEW + PLANE_WEIGHT_BLEND, weight);
    let sum = mix(dist_total, total, planar);
    let sum_weight = mix(dist_weight, weight, planar);
    let open = select(nearest, sum / sum_weight, sum_weight > 0.0);
    // The candidate remedy for plants the denoise takes, `soft` (NVF_PLAY_DEBUG_AO_VARIANT;
    // the lighting's default with `thin`), pulled in by how sparse the plane is.
    if (u32(ao.variant.z) & VARIANT_SOFT) == 0u || soft_count <= 0.0 {
        return open;
    }
    let sparse = 1.0 - smoothstep(SPARSE_FULL, SPARSE_NONE, weight);
    return mix(open, soft_total / soft_count, SOFT_PULL * sparse);
}

// How the depth value changes per pixel at pixel `px` (depth value `d`): on each axis from
// the valid in-bounds neighbouring texel of the depth as drawn on the side with the smaller
// reverse-Z step, as `normal_at` takes it, so depth edges and viewport borders do not tilt
// its plane.
fn depth_gradient(px: vec2<i32>, d: f32) -> vec2<f32> {
    let t = drawn_texel(vec2<f32>(px) + 0.5);
    let max_t = drawn_max();
    // Pixels from one drawn texel's centre to the next (1 without upscaling).
    let pitch = ao.render_scale.zw / ao.render_scale.xy;
    let dl = texel_depth_checked(t - vec2(1.0, 0.0), max_t);
    let dr = texel_depth_checked(t + vec2(1.0, 0.0), max_t);
    let du = texel_depth_checked(t - vec2(0.0, 1.0), max_t);
    let db = texel_depth_checked(t + vec2(0.0, 1.0), max_t);
    let el = select(3.4e38, abs(d - dl), dl > 0.0);
    let er = select(3.4e38, abs(dr - d), dr > 0.0);
    let eu = select(3.4e38, abs(d - du), du > 0.0);
    let eb = select(3.4e38, abs(db - d), db > 0.0);
    let max_step = max(d * STEP_REJECT_RATIO, 1e-6);
    let gx = select(0.0, select(d - dl, dr - d, er < el), min(el, er) <= max_step);
    let gy = select(0.0, select(d - du, db - d, eb < eu), min(eu, eb) <= max_step);
    return vec2(gx, gy) / pitch;
}
