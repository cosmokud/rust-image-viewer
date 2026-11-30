// Zero-copy Direct3D12 / Direct3D11 shared BGRA texture video shader.
//
// Samples hardware-shared Bgra8Unorm GPU textures (hardware-swizzled to RGBA
// on sample), preserves alpha by premultiplying rgb * alpha, and matches
// egui-wgpu's target_format and premultiplied-alpha BlendState.

const FILTER_LINEAR: u32 = 0u;
const FILTER_NEAREST: u32 = 1u;

struct D3dVideoUniforms {
    uv_min: vec2<f32>,
    uv_max: vec2<f32>,
    tex_size: vec2<f32>,
    dst_size: vec2<f32>,
    rotation_steps: u32,
    flip_h: u32,
    flip_v: u32,
    filter_mode: u32,
    tint_alpha: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> uniforms: D3dVideoUniforms;
@group(1) @binding(0) var r_tex: texture_2d<f32>;
@group(1) @binding(1) var r_linear_sampler: sampler;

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

fn sample_shared_bgra(tex_uv: vec2<f32>) -> vec4<f32> {
    if uniforms.filter_mode == FILTER_NEAREST {
        let dims_i = vec2<i32>(textureDimensions(r_tex, 0));
        let max_coord = max(dims_i - vec2<i32>(1, 1), vec2<i32>(0, 0));
        let texel = clamp(vec2<i32>(floor(tex_uv * vec2<f32>(dims_i))), vec2<i32>(0), max_coord);
        return textureLoad(r_tex, texel, 0);
    }
    return textureSampleLevel(r_tex, r_linear_sampler, tex_uv, 0.0);
}

fn evaluate_straight_rgba(in: VertexOutput) -> vec4<f32> {
    let t = apply_rotation_and_flip(
        in.quad_uv,
        uniforms.rotation_steps,
        uniforms.flip_h,
        uniforms.flip_v,
    );
    let tex_uv = mix(uniforms.uv_min, uniforms.uv_max, t);
    let sampled = sample_shared_bgra(tex_uv);
    let rgb = clamp(sampled.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(sampled.a, 0.0, 1.0) * clamp(uniforms.tint_alpha, 0.0, 1.0);
    return vec4<f32>(rgb, alpha);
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
