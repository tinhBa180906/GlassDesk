// GlassDesk Dual-Kawase Upsample Blur Shader (0.5x pyramid)
// 8-tap filter: 4 cardinal samples (weight 1 each at +-2*offset) + 4 diagonal samples (weight 2 each) / 12.

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct KawaseUniform {
    texel_size: vec2<f32>,
    offset: f32,
    _padding: f32,
};

@group(0) @binding(0)
var<uniform> params: KawaseUniform;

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
    let hp = params.texel_size * (0.5 + params.offset);

    var sum = vec3<f32>(0.0);
    // 4 cardinal taps (weight 1 each)
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(-hp.x * 2.0, 0.0)).rgb;
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(hp.x * 2.0, 0.0)).rgb;
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(0.0, -hp.y * 2.0)).rgb;
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(0.0, hp.y * 2.0)).rgb;

    // 4 diagonal taps (weight 2 each)
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(-hp.x, hp.y)).rgb * 2.0;
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(hp.x, hp.y)).rgb * 2.0;
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(-hp.x, -hp.y)).rgb * 2.0;
    sum += textureSample(src_texture, src_sampler, in.uv + vec2<f32>(hp.x, -hp.y)).rgb * 2.0;

    return vec4<f32>(sum / 12.0, 1.0);
}
