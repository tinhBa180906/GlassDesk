// GlassDesk Backdrop Blit Shader
// Maps a static wallpaper texture into the monitor's rcWork target using WallpaperFitMode
// (Fill, Fit, Stretch, Tile, Center, Span) with solid-color letterboxing fallback.

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct BackdropBlitUniform {
    uv_scale: vec2<f32>,
    uv_offset: vec2<f32>,
    fallback_rgba: vec4<f32>,
    tile_mode: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0)
var<uniform> params: BackdropBlitUniform;

@group(0) @binding(1)
var src_texture: texture_2d<f32>;

@group(0) @binding(2)
var src_sampler: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    let x = f32(i32(vertex_index & 1u) * 4 - 1);
    let y = f32(i32(vertex_index & 2u) * 2 - 1);
    var out: VsOut;
    out.position = vec4<f32>(x, -y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (y + 1.0) * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let mapped = in.uv * params.uv_scale + params.uv_offset;
    let sample_uv = select(clamp(mapped, vec2<f32>(0.0), vec2<f32>(1.0)), fract(mapped), params.tile_mode != 0u);
    let sampled = textureSample(src_texture, src_sampler, sample_uv);

    let out_of_bounds = params.tile_mode == 0u
        && (mapped.x < 0.0 || mapped.x > 1.0 || mapped.y < 0.0 || mapped.y > 1.0);

    let rgb = select(sampled.rgb, params.fallback_rgba.rgb, out_of_bounds);
    return vec4<f32>(rgb, 1.0);
}
