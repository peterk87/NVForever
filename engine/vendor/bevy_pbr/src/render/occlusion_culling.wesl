//! Occlusion culling utility functions.

fn get_aabb_size_in_pixels(aabb: vec4<f32>, depth_pyramid: texture_2d<f32>) -> vec2<f32> {
    let depth_pyramid_size_mip_0 = vec2<f32>(textureDimensions(depth_pyramid, 0));
    let aabb_width_pixels = (aabb.z - aabb.x) * depth_pyramid_size_mip_0.x;
    let aabb_height_pixels = (aabb.w - aabb.y) * depth_pyramid_size_mip_0.y;
    return vec2(aabb_width_pixels, aabb_height_pixels);
}

fn get_occluder_depth(
    aabb: vec4<f32>,
    aabb_pixel_size: vec2<f32>,
    depth_pyramid: texture_2d<f32>
) -> f32 {
    let aabb_width_pixels = aabb_pixel_size.x;
    let aabb_height_pixels = aabb_pixel_size.y;

    let depth_pyramid_size_mip_0 = vec2<f32>(textureDimensions(depth_pyramid, 0));
    let depth_level = max(0, i32(ceil(log2(max(aabb_width_pixels, aabb_height_pixels))))); // TODO: Naga doesn't like this being a u32
    let depth_pyramid_size = vec2<f32>(textureDimensions(depth_pyramid, depth_level));
    let aabb_top_left = vec2<u32>(aabb.xy * depth_pyramid_size);

    let depth_quad_a = textureLoad(depth_pyramid, aabb_top_left, depth_level).x;
    let depth_quad_b = textureLoad(depth_pyramid, aabb_top_left + vec2(1u, 0u), depth_level).x;
    let depth_quad_c = textureLoad(depth_pyramid, aabb_top_left + vec2(0u, 1u), depth_level).x;
    let depth_quad_d = textureLoad(depth_pyramid, aabb_top_left + vec2(1u, 1u), depth_level).x;
    return min(min(depth_quad_a, depth_quad_b), min(depth_quad_c, depth_quad_d));
}

/// NVForever: the farthest depth on record under the part of the box that is on screen,
/// `aabb` as above.
///
/// `get_occluder_depth` reads the level where the whole box is one texel long, two by two
/// texels of it, so a box beside its occluder's edge, a long thin one or one that reaches
/// past the edge of the screen is seldom found hidden. This leaves out what is off screen and
/// reads every texel the rest touches two levels finer: at most four texels long there, it
/// touches at most five by five.
fn nvf_occluder_depth(aabb: vec4<f32>, depth_pyramid: texture_2d<f32>) -> f32 {
    let on_screen = saturate(aabb);
    let pixels = (on_screen.zw - on_screen.xy) * vec2<f32>(textureDimensions(depth_pyramid, 0));
    let coarse = i32(ceil(log2(max(max(pixels.x, pixels.y), 1.0))));
    let level = clamp(coarse - 2, 0, i32(textureNumLevels(depth_pyramid)) - 1);
    let size = vec2<i32>(textureDimensions(depth_pyramid, level));
    let first = min(vec2<i32>(on_screen.xy * vec2<f32>(size)), size - 1);
    let last = min(vec2<i32>(on_screen.zw * vec2<f32>(size)), size - 1);
    var depth = 1.0;
    for (var y = first.y; y <= last.y; y += 1) {
        for (var x = first.x; x <= last.x; x += 1) {
            depth = min(depth, textureLoad(depth_pyramid, vec2(x, y), level).x);
        }
    }
    return depth;
}
