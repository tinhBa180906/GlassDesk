// GlassDesk Liquid Glass Card Shader
// Renders SDF rounded-rect/squircle glass surfaces with 0.5x backdrop edge refraction,
// configurable tint/opacity, pointer-reactive specular rim, soft outer shadow, and
// strict Pre-Multiplied Alpha output for DirectComposition (CompositeAlphaMode::PreMultiplied).

struct GlassFrameUniform {
    viewport_size: vec2<f32>,
    pointer_pos: vec2<f32>,
    dpi_scale: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

struct CardInstanceInput {
    @location(0) rect: vec4<f32>,
    @location(1) tint_rgba: vec4<f32>,
    @location(2) params: vec4<f32>, // (corner_radius, opacity, refraction_strength, specular_intensity)
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) screen_pos: vec2<f32>,
    @location(1) local_pos: vec2<f32>,
    @location(2) half_size: vec2<f32>,
    @location(3) tint_rgba: vec4<f32>,
    @location(4) params: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: GlassFrameUniform;

@group(0) @binding(1)
var blurred_backdrop: texture_2d<f32>;

@group(0) @binding(2)
var backdrop_sampler: sampler;

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let clamped_r = min(r, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(clamped_r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - clamped_r;
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    inst: CardInstanceInput,
) -> VsOut {
    // 2-triangle quad covering the card plus an outer margin for soft drop shadow.
    var corner = vec2<f32>(0.0, 0.0);
    switch vertex_index {
        case 0u: { corner = vec2<f32>(0.0, 0.0); }
        case 1u: { corner = vec2<f32>(1.0, 0.0); }
        case 2u: { corner = vec2<f32>(0.0, 1.0); }
        case 3u: { corner = vec2<f32>(1.0, 0.0); }
        case 4u: { corner = vec2<f32>(1.0, 1.0); }
        default: { corner = vec2<f32>(0.0, 1.0); }
    }

    let shadow_pad = 16.0 * frame.dpi_scale;
    let expanded_origin = inst.rect.xy - vec2<f32>(shadow_pad);
    let expanded_size = inst.rect.zw + vec2<f32>(shadow_pad * 2.0);
    let screen_pos = expanded_origin + corner * expanded_size;

    let ndc_x = (screen_pos.x / max(frame.viewport_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_pos.y / max(frame.viewport_size.y, 1.0)) * 2.0;

    let center = inst.rect.xy + inst.rect.zw * 0.5;
    let half_size = inst.rect.zw * 0.5;

    var out: VsOut;
    out.position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.screen_pos = screen_pos;
    out.local_pos = screen_pos - center;
    out.half_size = half_size;
    out.tint_rgba = inst.tint_rgba;
    out.params = inst.params;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let corner_radius = in.params.x;
    let opacity = in.params.y;
    let refraction_strength = in.params.z;
    let specular_intensity = in.params.w;

    let d = sd_rounded_box(in.local_pos, in.half_size, corner_radius);
    let aa = max(fwidth(d), 0.75);
    let card_alpha = 1.0 - smoothstep(-aa, aa, d);

    // Subtle soft shadow strictly outside the card edge.
    let shadow_spread = 14.0 * frame.dpi_scale;
    let shadow_alpha = (1.0 - smoothstep(0.0, shadow_spread, max(d, 0.0))) * 0.22 * (1.0 - card_alpha);

    // Estimate outward SDF normal via finite differences for liquid-glass edge refraction.
    let eps = 1.0;
    let gx = sd_rounded_box(in.local_pos + vec2<f32>(eps, 0.0), in.half_size, corner_radius)
           - sd_rounded_box(in.local_pos - vec2<f32>(eps, 0.0), in.half_size, corner_radius);
    let gy = sd_rounded_box(in.local_pos + vec2<f32>(0.0, eps), in.half_size, corner_radius)
           - sd_rounded_box(in.local_pos - vec2<f32>(0.0, eps), in.half_size, corner_radius);
    let grad_len = max(length(vec2<f32>(gx, gy)), 0.0001);
    let normal = vec2<f32>(gx, gy) / grad_len;

    // Bend backdrop UVs near the glass perimeter proportional to refraction_strength.
    let rim_band = smoothstep(-22.0 * frame.dpi_scale, 0.0, d);
    let base_uv = in.screen_pos / max(frame.viewport_size, vec2<f32>(1.0));
    let refract_uv = clamp(
        base_uv - normal * rim_band * refraction_strength * 0.018,
        vec2<f32>(0.0),
        vec2<f32>(1.0),
    );

    // Sample blurred 0.5x backdrop unconditionally in uniform control flow.
    let backdrop_rgb = textureSample(blurred_backdrop, backdrop_sampler, refract_uv).rgb;

    // Blend refracted blurred backdrop with Liquid Glass tint.
    let tint_mix = clamp(opacity * in.tint_rgba.a, 0.05, 0.95);
    var card_rgb = mix(backdrop_rgb, in.tint_rgba.rgb, tint_mix);

    // Crisp inner specular rim modulated by pointer proximity + ambient top-left sheen.
    let rim_width = 1.8 * frame.dpi_scale;
    let inner_rim = smoothstep(-rim_width, -0.35, d) * (1.0 - smoothstep(-0.35, 0.75, d));
    let ptr_dist = length(in.screen_pos - frame.pointer_pos);
    let ptr_glow = exp(-ptr_dist / (220.0 * frame.dpi_scale));
    let ambient_sheen = max(dot(normal, normalize(vec2<f32>(-0.7, -0.7))), 0.0) * 0.45 + 0.15;
    let rim_boost = inner_rim * specular_intensity * (ambient_sheen + ptr_glow * 0.85);
    card_rgb = clamp(card_rgb + vec3<f32>(rim_boost), vec3<f32>(0.0), vec3<f32>(1.0));

    // Strictly Pre-Multiplied Alpha output for DirectComposition (zero dark halos).
    let final_alpha = clamp(card_alpha + shadow_alpha, 0.0, 1.0);
    let premul_rgb = card_rgb * card_alpha;
    return vec4<f32>(premul_rgb, final_alpha);
}
