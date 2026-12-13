// Generic 2D SDF vector shape shader (`RoundedRect`, `Circle/Ring`, `CapsuleLine`).
// Outputs strict Pre-Multiplied Alpha for DirectComposition compositing.

struct ShapeFrameUniform {
    viewport_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> frame: ShapeFrameUniform;

struct VertexOutput {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) pixel_pos: vec2<f32>,
    @location(1) p0_p1: vec4<f32>,
    @location(2) fill_rgba: vec4<f32>,
    @location(3) stroke_rgba: vec4<f32>,
    @location(4) params: vec4<f32>,
};

@vertex
fn vs_main(
    @builtin(vertex_index) vid: u32,
    @location(0) p0_p1: vec4<f32>,
    @location(1) fill_rgba: vec4<f32>,
    @location(2) stroke_rgba: vec4<f32>,
    @location(3) params: vec4<f32>,
) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vid];
    let kind = params.x;
    let stroke_pad = max(params.z, 0.0) + 2.0;

    var box_origin = vec2<f32>(0.0, 0.0);
    var box_size = vec2<f32>(0.0, 0.0);
    if kind > 1.5 {
        // CapsuleLine: p0_p1 = (x0, y0, x1, y1), params.y = half_width.
        let pad = max(params.y, 0.5) + stroke_pad;
        let min_p = min(p0_p1.xy, p0_p1.zw) - vec2<f32>(pad, pad);
        let max_p = max(p0_p1.xy, p0_p1.zw) + vec2<f32>(pad, pad);
        box_origin = min_p;
        box_size = max_p - min_p;
    } else {
        // RoundedRect or Circle: p0_p1 = (x, y, width, height).
        box_origin = p0_p1.xy - vec2<f32>(stroke_pad, stroke_pad);
        box_size = p0_p1.zw + vec2<f32>(stroke_pad * 2.0, stroke_pad * 2.0);
    }

    let pixel_pos = box_origin + corner * box_size;
    let ndc = vec2<f32>(
        (pixel_pos.x / max(frame.viewport_size.x, 1.0)) * 2.0 - 1.0,
        1.0 - (pixel_pos.y / max(frame.viewport_size.y, 1.0)) * 2.0,
    );

    var out: VertexOutput;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.pixel_pos = pixel_pos;
    out.p0_p1 = p0_p1;
    out.fill_rgba = fill_rgba;
    out.stroke_rgba = stroke_rgba;
    out.params = params;
    return out;
}

fn sdf_rounded_rect(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let r = clamp(radius, 0.0, min(half_size.x, half_size.y));
    let q = abs(p) - (half_size - vec2<f32>(r, r));
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sdf_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let denom = max(dot(ba, ba), 1e-6);
    let h = clamp(dot(pa, ba) / denom, 0.0, 1.0);
    return length(pa - ba * h);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let kind = in.params.x;
    let radius_or_half_w = in.params.y;
    let stroke_w = max(in.params.z, 0.0);
    let opacity = clamp(in.params.w, 0.0, 1.0);

    var dist: f32 = 0.0;
    if kind < 0.5 {
        // 0.0: RoundedRect
        let half_size = max(in.p0_p1.zw * 0.5, vec2<f32>(0.5, 0.5));
        let center = in.p0_p1.xy + half_size;
        dist = sdf_rounded_rect(in.pixel_pos - center, half_size, radius_or_half_w);
    } else if kind < 1.5 {
        // 1.0: Circle / Ring
        let half_size = max(in.p0_p1.zw * 0.5, vec2<f32>(0.5, 0.5));
        let center = in.p0_p1.xy + half_size;
        let r = min(half_size.x, half_size.y);
        dist = length(in.pixel_pos - center) - r;
    } else {
        // 2.0: CapsuleLine
        dist = sdf_segment(in.pixel_pos, in.p0_p1.xy, in.p0_p1.zw) - max(radius_or_half_w, 0.5);
    }

    let aa = max(fwidth(dist), 0.75);
    let fill_cov = 1.0 - smoothstep(-aa * 0.5, aa * 0.5, dist);
    let fill_pm = vec4<f32>(in.fill_rgba.rgb * in.fill_rgba.a, in.fill_rgba.a) * fill_cov;

    var out_pm = fill_pm;
    if stroke_w > 0.0 && in.stroke_rgba.a > 0.0 {
        let half_s = stroke_w * 0.5;
        let stroke_cov = 1.0 - smoothstep(half_s - aa * 0.5, half_s + aa * 0.5, abs(dist));
        let stroke_pm = vec4<f32>(in.stroke_rgba.rgb * in.stroke_rgba.a, in.stroke_rgba.a) * stroke_cov;
        // Source-over pre-multiplied compositing of stroke on top of fill.
        out_pm = stroke_pm + fill_pm * (1.0 - stroke_pm.a);
    }

    let final_pm = out_pm * opacity;
    if final_pm.a <= 0.001 {
        discard;
    }
    return final_pm;
}
