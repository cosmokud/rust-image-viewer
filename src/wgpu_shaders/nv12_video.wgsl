// GPU NV12 (Y R8Unorm + interleaved UV Rg8Unorm) to RGB video shader.
//
// Performs YUV -> RGB matrix conversion (BT.601 / BT.709 / BT.2020) and range
// expansion (Limited 16-235 / Full 0-255) directly in float32 on the GPU,
// matching egui-wgpu's target_format and premultiplied-alpha convention.

const MATRIX_BT601: u32 = 0u;
const MATRIX_BT709: u32 = 1u;
const MATRIX_BT2020: u32 = 2u;

const RANGE_LIMITED: u32 = 0u;
const RANGE_FULL: u32 = 1u;

const FILTER_LINEAR: u32 = 0u;
const FILTER_NEAREST: u32 = 1u;

struct Nv12Uniforms {
    uv_min: vec2<f32>,
    uv_max: vec2<f32>,
    tex_size: vec2<f32>,
    dst_size: vec2<f32>,
    rotation_steps: u32,
    flip_h: u32,
    flip_v: u32,
    matrix: u32,
    range: u32,
    filter_mode: u32,
    tint_alpha: f32,
    _pad0: u32,
};

@group(0) @binding(0) var<uniform> uniforms: Nv12Uniforms;
@group(1) @binding(0) var r_y_tex: texture_2d<f32>;
@group(1) @binding(1) var r_uv_tex: texture_2d<f32>;
@group(1) @binding(2) var r_linear_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) quad_uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var out: VertexOutput;
    let x = f32((vertex_index & 1u) << 2u) - 1.0;
    let y = 1.0 - f32((vertex_index & 2u) << 1u);
    out.position = vec4<f32>(x, y, 0.0, 1.0);
    out.quad_uv = vec2<f32>(0.5 * (x + 1.0), 0.5 * (1.0 - y));
    return out;
}

// 0-1 linear from 0-1 sRGB gamma (matches egui.wgsl for sRGB-aware render targets).
fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let lower = srgb / vec3<f32>(12.92);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

fn apply_rotation_and_flip(
    q: vec2<f32>,
    rotation_steps: u32,
    flip_h: u32,
    flip_v: u32,
) -> vec2<f32> {
    var r: vec2<f32>;
    let steps = rotation_steps & 3u;
    if steps == 0u {
        r = q;
    } else if steps == 1u {
        r = vec2<f32>(q.y, 1.0 - q.x);
    } else if steps == 2u {
        r = vec2<f32>(1.0 - q.x, 1.0 - q.y);
    } else {
        r = vec2<f32>(1.0 - q.y, q.x);
    }
    if flip_h != 0u {
        r.x = 1.0 - r.x;
    }
    if flip_v != 0u {
        r.y = 1.0 - r.y;
    }
    return r;
}

fn sample_nv12_yuv(tex_uv: vec2<f32>) -> vec3<f32> {
    let y_dims_i = vec2<i32>(textureDimensions(r_y_tex, 0));
    let uv_dims_i = vec2<i32>(textureDimensions(r_uv_tex, 0));

    if uniforms.filter_mode == FILTER_NEAREST {
        let max_y = max(y_dims_i - vec2<i32>(1, 1), vec2<i32>(0, 0));
        let max_uv = max(uv_dims_i - vec2<i32>(1, 1), vec2<i32>(0, 0));
        let y_coord = clamp(vec2<i32>(floor(tex_uv * vec2<f32>(y_dims_i))), vec2<i32>(0), max_y);
        let uv_coord = clamp(y_coord / vec2<i32>(2, 2), vec2<i32>(0), max_uv);
        let y_val = textureLoad(r_y_tex, y_coord, 0).r;
        let uv_val = textureLoad(r_uv_tex, uv_coord, 0).rg;
        return vec3<f32>(y_val, uv_val.x, uv_val.y);
    }

    let y_dims_f = vec2<f32>(y_dims_i);
    let uv_dims_f = vec2<f32>(uv_dims_i);
    let uv_uv = tex_uv * (y_dims_f / max(uv_dims_f * 2.0, vec2<f32>(1.0, 1.0)));
    let y_val = textureSampleLevel(r_y_tex, r_linear_sampler, tex_uv, 0.0).r;
    let uv_val = textureSampleLevel(r_uv_tex, r_linear_sampler, uv_uv, 0.0).rg;
    return vec3<f32>(y_val, uv_val.x, uv_val.y);
}

fn evaluate_straight_rgba(in: VertexOutput) -> vec4<f32> {
    let t = apply_rotation_and_flip(
        in.quad_uv,
        uniforms.rotation_steps,
        uniforms.flip_h,
        uniforms.flip_v,
    );
    let tex_uv = mix(uniforms.uv_min, uniforms.uv_max, t);
    let yuv = sample_nv12_yuv(tex_uv);

    var y: f32;
    var cb: f32;
    var cr: f32;
    let neutral_chroma = 128.0 / 255.0;
    if uniforms.range == RANGE_FULL {
        y = yuv.x;
        cb = yuv.y - neutral_chroma;
        cr = yuv.z - neutral_chroma;
    } else {
        y = (yuv.x - (16.0 / 255.0)) * (255.0 / 219.0);
        cb = (yuv.y - neutral_chroma) * (255.0 / 224.0);
        cr = (yuv.z - neutral_chroma) * (255.0 / 224.0);
    }

    var rgb: vec3<f32>;
    if uniforms.matrix == MATRIX_BT601 {
        rgb = vec3<f32>(
            y + 1.402 * cr,
            y - 0.34413629 * cb - 0.71413629 * cr,
            y + 1.772 * cb,
        );
    } else if uniforms.matrix == MATRIX_BT2020 {
        rgb = vec3<f32>(
            y + 1.4746 * cr,
            y - 0.16455313 * cb - 0.57135313 * cr,
            y + 1.8814 * cb,
        );
    } else {
        // BT.709
        rgb = vec3<f32>(
            y + 1.5748 * cr,
            y - 0.18732427 * cb - 0.46812427 * cr,
            y + 1.8556 * cb,
        );
    }

    let clamped_rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(uniforms.tint_alpha, 0.0, 1.0);
    return vec4<f32>(clamped_rgb, alpha);
}

@fragment
fn fs_main_gamma(in: VertexOutput) -> @location(0) vec4<f32> {
    let rgba = evaluate_straight_rgba(in);
    return vec4<f32>(rgba.rgb * rgba.a, rgba.a);
}

@fragment
fn fs_main_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    let rgba = evaluate_straight_rgba(in);
    return vec4<f32>(linear_from_gamma_rgb(rgba.rgb) * rgba.a, rgba.a);
}
