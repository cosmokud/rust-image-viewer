// Fast-tier high-quality image scaling shader: 1:1, nearest-neighbour, Catmull-Rom
// bicubic, and the hardware trilinear fetch used by mipmapped minification.
//
// Deliberately carries no Lanczos kernels (no `sin`, no nested loops): the HLSL
// backend emits every function in the module, so keeping the heavy Lanczos3/Lanczos2
// kernels in `scaling_heavy.wgsl` lets FXC compile this startup-tier pipeline in a
// fraction of the time and leaves the heavy pipeline to load lazily on first use.
//
// Color space & blending match egui-wgpu's Rgba8Unorm premultiplied-alpha
// convention so there is zero gamma or brightness shift across surfaces.

const FILTER_CATMULL_ROM: u32 = 0u;
const FILTER_EXACT_1TO1: u32 = 3u;
const FILTER_NEAREST: u32 = 4u;

struct ScalingUniforms {
    uv_min: vec2<f32>,
    uv_max: vec2<f32>,
    tex_size: vec2<f32>,
    dst_size: vec2<f32>,
    rotation_steps: u32,
    flip_h: u32,
    flip_v: u32,
    filter_mode: u32,
    tint_alpha: f32,
    has_mipmaps: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var<uniform> uniforms: ScalingUniforms;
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

fn catmull_rom_weights(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    let w0 = -0.5 * t3 + t2 - 0.5 * t;
    let w1 = 1.5 * t3 - 2.5 * t2 + 1.0;
    let w2 = -1.5 * t3 + 2.0 * t2 + 0.5 * t;
    let w3 = 0.5 * t3 - 0.5 * t2;
    return vec4<f32>(w0, w1, w2, w3);
}

fn sample_catmull_rom_row(base_x: i32, y: i32, max_coord: vec2<i32>, wx: vec4<f32>) -> vec4<f32> {
    let cy = clamp(y, 0, max_coord.y);
    let c0 = textureLoad(r_tex, vec2<i32>(clamp(base_x - 1, 0, max_coord.x), cy), 0);
    let c1 = textureLoad(r_tex, vec2<i32>(clamp(base_x, 0, max_coord.x), cy), 0);
    let c2 = textureLoad(r_tex, vec2<i32>(clamp(base_x + 1, 0, max_coord.x), cy), 0);
    let c3 = textureLoad(r_tex, vec2<i32>(clamp(base_x + 2, 0, max_coord.x), cy), 0);
    return c0 * wx.x + c1 * wx.y + c2 * wx.z + c3 * wx.w;
}

fn sample_catmull_rom(tex_uv: vec2<f32>) -> vec4<f32> {
    let dims_i = vec2<i32>(textureDimensions(r_tex, 0));
    let dims_f = vec2<f32>(dims_i);
    let max_coord = dims_i - vec2<i32>(1, 1);

    let pixel_pos = tex_uv * dims_f - vec2<f32>(0.5, 0.5);
    let base = vec2<i32>(floor(pixel_pos));
    let frac = pixel_pos - vec2<f32>(base);

    let wx = catmull_rom_weights(frac.x);
    let wy = catmull_rom_weights(frac.y);

    let r0 = sample_catmull_rom_row(base.x, base.y - 1, max_coord, wx);
    let r1 = sample_catmull_rom_row(base.x, base.y, max_coord, wx);
    let r2 = sample_catmull_rom_row(base.x, base.y + 1, max_coord, wx);
    let r3 = sample_catmull_rom_row(base.x, base.y + 2, max_coord, wx);

    return r0 * wy.x + r1 * wy.y + r2 * wy.z + r3 * wy.w;
}

fn sample_nearest(tex_uv: vec2<f32>) -> vec4<f32> {
    let dims_i = vec2<i32>(textureDimensions(r_tex, 0));
    let max_coord = dims_i - vec2<i32>(1, 1);
    let texel = clamp(vec2<i32>(floor(tex_uv * vec2<f32>(dims_i))), vec2<i32>(0), max_coord);
    return textureLoad(r_tex, texel, 0);
}

fn evaluate_color(in: VertexOutput) -> vec4<f32> {
    let t = apply_rotation_and_flip(
        in.quad_uv,
        uniforms.rotation_steps,
        uniforms.flip_h,
        uniforms.flip_v,
    );
    let tex_uv = mix(uniforms.uv_min, uniforms.uv_max, t);

    var raw_color: vec4<f32>;
    if uniforms.filter_mode == FILTER_NEAREST {
        raw_color = sample_nearest(tex_uv);
    } else if uniforms.filter_mode == FILTER_EXACT_1TO1 {
        raw_color = textureSample(r_tex, r_linear_sampler, tex_uv);
    } else if uniforms.filter_mode == FILTER_CATMULL_ROM {
        raw_color = sample_catmull_rom(tex_uv);
    } else {
        // Mipmapped minification: plain hardware trilinear fetch.
        raw_color = textureSample(r_tex, r_linear_sampler, tex_uv);
    }

    // Clamp to valid premultiplied-alpha bounds so negative Catmull-Rom lobes
    // never produce out-of-range RGB values or dark halos.
    let alpha = clamp(raw_color.a, 0.0, 1.0);
    let rgb = clamp(raw_color.rgb, vec3<f32>(0.0), vec3<f32>(alpha));
    let tint_alpha = clamp(uniforms.tint_alpha, 0.0, 1.0);
    return vec4<f32>(rgb, alpha) * tint_alpha;
}

@fragment
fn fs_main_gamma(in: VertexOutput) -> @location(0) vec4<f32> {
    return evaluate_color(in);
}

@fragment
fn fs_main_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    let gamma_color = evaluate_color(in);
    return vec4<f32>(linear_from_gamma_rgb(gamma_color.rgb), gamma_color.a);
}
