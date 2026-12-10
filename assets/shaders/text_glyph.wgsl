// GlassDesk Text Glyph Shader
// Renders rasterized cosmic-text glyph quads (both grayscale Mask and Color Emoji)
// with strict Pre-Multiplied Alpha output on top of Liquid Glass cards.

struct TextFrameUniform {
    viewport_size: vec2<f32>,
    _pad: vec2<f32>,
};

struct GlyphInstanceInput {
    @location(0) rect: vec4<f32>,       // (x, y, width, height) in physical pixels
    @location(1) uv_rect: vec4<f32>,    // (u0, v0, u1, v1) in atlas UV space
    @location(2) color_rgba: vec4<f32>, // normalized tint color
    @location(3) is_color_glyph: f32,   // 1.0 for Color Emoji, 0.0 for grayscale mask
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color_rgba: vec4<f32>,
    @location(2) is_color_glyph: f32,
};

@group(0) @binding(0)
var<uniform> frame: TextFrameUniform;

@group(0) @binding(1)
var atlas_texture: texture_2d<f32>;

@group(0) @binding(2)
var atlas_sampler: sampler;

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    inst: GlyphInstanceInput,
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

    var out: VsOut;
    out.position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, corner);
    out.color_rgba = inst.color_rgba;
    out.is_color_glyph = inst.is_color_glyph;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(atlas_texture, atlas_sampler, in.uv);
    let alpha = texel.a * in.color_rgba.a;
    let rgb = select(in.color_rgba.rgb, texel.rgb, in.is_color_glyph > 0.5);
    return vec4<f32>(rgb * alpha, alpha);
}
