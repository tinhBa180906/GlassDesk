// GlassDesk Icon Atlas Shader
// Renders rounded-square clipped application icons from a 1024x1024 Rgba8UnormSrgb GPU atlas
// with crisp fwidth anti-aliasing and strict Pre-Multiplied Alpha output.

struct IconFrameUniform {
    viewport_size: vec2<f32>,
    _pad: vec2<f32>,
};

struct IconQuadInstance {
    @location(0) rect: vec4<f32>,      // (x, y, width, height) in physical pixels
    @location(1) uv_rect: vec4<f32>,   // (u0, v0, u1, v1) in atlas UV space
    @location(2) params: vec4<f32>,    // (corner_radius, opacity, 0.0, 0.0)
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_pos: vec2<f32>,
    @location(2) half_size: vec2<f32>,
    @location(3) corner_radius: f32,
    @location(4) opacity: f32,
};

@group(0) @binding(0)
var<uniform> frame: IconFrameUniform;

@group(0) @binding(1)
var icon_atlas_texture: texture_2d<f32>;

@group(0) @binding(2)
var icon_atlas_sampler: sampler;

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let clamped_r = min(r, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(clamped_r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - clamped_r;
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    inst: IconQuadInstance,
) -> VsOut {
    var corner = vec2<f32>(0.0, 0.0);
    switch vertex_index {
        case 0u: { corner = vec2<f32>(0.0, 0.0); }
        case 1u: { corner = vec2<f32>(1.0, 0.0); }
        case 2u: { corner = vec2<f32>(0.0, 1.0); }
        case 3u: { corner = vec2<f32>(1.0, 0.0); }
        case 4u: { corner = vec2<f32>(1.0, 1.0); }
        default: { corner = vec2<f32>(0.0, 1.0); }
    }

    let screen_pos = inst.rect.xy + corner * inst.rect.zw;
    let ndc_x = (screen_pos.x / max(frame.viewport_size.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_pos.y / max(frame.viewport_size.y, 1.0)) * 2.0;

    let half_size = inst.rect.zw * 0.5;
    let local_pos = (corner - vec2<f32>(0.5)) * inst.rect.zw;

    var out: VsOut;
    out.position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, corner);
    out.local_pos = local_pos;
    out.half_size = half_size;
    out.corner_radius = inst.params.x;
    out.opacity = inst.params.y;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(icon_atlas_texture, icon_atlas_sampler, in.uv);
    let d = sd_rounded_box(in.local_pos, in.half_size, in.corner_radius);
    let aa = max(fwidth(d), 0.75);
    let mask = 1.0 - smoothstep(-aa, aa, d);

    let final_alpha = clamp(texel.a * mask * in.opacity, 0.0, 1.0);
    return vec4<f32>(texel.rgb * final_alpha, final_alpha);
}
