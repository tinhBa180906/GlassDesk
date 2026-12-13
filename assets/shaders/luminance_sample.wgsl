// Perceptual relative luminance 64x32 downsample shader (`WP-4.1`).
//
// Samples a non-sRGB Rgba8Unorm backdrop texture using a 4-tap rotated box pattern,
// linearizes sRGB channels per IEC 61966-2-1, computes Rec. 709 / WCAG 2.1 relative
// luminance Y, and outputs:
//   R = mean relative luminance (0.0..=1.0)
//   G = min tap relative luminance (0.0..=1.0)
//   B = max tap relative luminance (0.0..=1.0)
//   A = 1.0

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var t_backdrop: texture_2d<f32>;
@group(0) @binding(1) var s_backdrop: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    let x = f32((vertex_index << 1u) & 2u);
    let y = f32(vertex_index & 2u);

    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn srgb_to_linear_channel(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.04045) {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn relative_luminance_from_srgb(rgb: vec3<f32>) -> f32 {
    let linear_rgb = vec3<f32>(
        srgb_to_linear_channel(rgb.r),
        srgb_to_linear_channel(rgb.g),
        srgb_to_linear_channel(rgb.b),
    );
    return clamp(dot(linear_rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // One 64x32 luminance cell spans (1/64, 1/32) in normalized UV space.
    // Use a 4-tap rotated pattern inside the cell to prevent single-pixel aliasing
    // while capturing local contrast variance.
    let cell = vec2<f32>(1.0 / 64.0, 1.0 / 32.0);
    let o0 = vec2<f32>(-0.32, -0.14) * cell;
    let o1 = vec2<f32>( 0.14, -0.32) * cell;
    let o2 = vec2<f32>( 0.32,  0.14) * cell;
    let o3 = vec2<f32>(-0.14,  0.32) * cell;

    let c0 = textureSample(t_backdrop, s_backdrop, clamp(in.uv + o0, vec2<f32>(0.0), vec2<f32>(1.0))).rgb;
    let c1 = textureSample(t_backdrop, s_backdrop, clamp(in.uv + o1, vec2<f32>(0.0), vec2<f32>(1.0))).rgb;
    let c2 = textureSample(t_backdrop, s_backdrop, clamp(in.uv + o2, vec2<f32>(0.0), vec2<f32>(1.0))).rgb;
    let c3 = textureSample(t_backdrop, s_backdrop, clamp(in.uv + o3, vec2<f32>(0.0), vec2<f32>(1.0))).rgb;

    let y0 = relative_luminance_from_srgb(c0);
    let y1 = relative_luminance_from_srgb(c1);
    let y2 = relative_luminance_from_srgb(c2);
    let y3 = relative_luminance_from_srgb(c3);

    let mean_luma = (y0 + y1 + y2 + y3) * 0.25;
    let min_luma = min(min(y0, y1), min(y2, y3));
    let max_luma = max(max(y0, y1), max(y2, y3));

    return vec4<f32>(
        clamp(mean_luma, 0.0, 1.0),
        clamp(min_luma, 0.0, 1.0),
        clamp(max_luma, 0.0, 1.0),
        1.0,
    );
}
