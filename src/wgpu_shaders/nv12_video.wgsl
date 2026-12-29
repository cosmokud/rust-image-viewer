// NV12 video WGSL: Y plane R8Unorm + interleaved UV plane Rg8Unorm (both single-mip;
// Rust allocates chroma at ceil(w/2) x ceil(h/2)) -> straight RGB in f32.
//
// Matrix (BT.601/BT.709/BT.2020) and range normalization (limited Y 16..235, C 16..240;
// full 0..255 with chroma centered at 128/255). NV12 has no alpha: output alpha is
// `tint_alpha` only, premultiplied in the fragment entries for egui-wgpu's BlendState.
//
// Rust selects `fs_main_linear` for sRGB target formats (linear output; target re-encodes
// on store) and `fs_main_gamma` for linear target formats (gamma-encoded output).

// Must match `matrix_to_u32`/`range_to_u32`/`Nv12FilterMode` in
// `src/wgpu_shaders/nv12_video.rs` (BT.601=0, BT.709=1, BT.2020=2; Limited=0, Full=1;
// Linear=0, Nearest=1).
const MATRIX_BT601: u32 = 0u;
const MATRIX_BT709: u32 = 1u;
const MATRIX_BT2020: u32 = 2u;

const RANGE_LIMITED: u32 = 0u;
const RANGE_FULL: u32 = 1u;

const FILTER_LINEAR: u32 = 0u;
const FILTER_NEAREST: u32 = 1u;

// 64-byte layout must match `Nv12Uniforms` in `src/wgpu_shaders/nv12_video.rs`
// (`to_bytes`); `tex_size`/`dst_size`/`_pad0` are unused here (layout parity only).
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

// Exact sRGB EOTF (piecewise; cutoff 0.04045, 12.92, 1.055, 2.4); matches egui.wgsl.
fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let lower = srgb / vec3<f32>(12.92);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

// Screen-quad UV -> texture UV: inverse clockwise quarter-turn (`steps & 3`) then H/V
// flips in texture space. Must stay identical to `apply_rotation_and_flip_point` in
// `scaling.rs`, which precomputes `uv_min`/`uv_max` for clipped draws with it.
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

    // Nearest: integer Y texel, chroma texel = Y / 2 (integer division) matches the
    // ceil(w/2) x ceil(h/2) UV plane for even and odd sizes; both loads are mip 0.
    if uniforms.filter_mode == FILTER_NEAREST {
        let max_y = max(y_dims_i - vec2<i32>(1, 1), vec2<i32>(0, 0));
        let max_uv = max(uv_dims_i - vec2<i32>(1, 1), vec2<i32>(0, 0));
        let y_coord = clamp(vec2<i32>(floor(tex_uv * vec2<f32>(y_dims_i))), vec2<i32>(0), max_y);
        let uv_coord = clamp(y_coord / vec2<i32>(2, 2), vec2<i32>(0), max_uv);
        let y_val = textureLoad(r_y_tex, y_coord, 0).r;
        let uv_val = textureLoad(r_uv_tex, uv_coord, 0).rg;
        return vec3<f32>(y_val, uv_val.x, uv_val.y);
    }

    // Linear: both planes sampled at LOD 0. Chroma is ceil(w/2) x ceil(h/2), so
    // 2*uv_dims can exceed y_dims on odd dimensions; rescale UV by y_dims/(2*uv_dims)
    // (exactly 1.0 for even dimensions) so the ceil-rounded chroma plane aligns with Y.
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

    // Unorm planes sample as [0,1]; 128/255 is 8-bit neutral chroma.
    var y: f32;
    var cb: f32;
    var cr: f32;
    let neutral_chroma = 128.0 / 255.0;
    if uniforms.range == RANGE_FULL {
        // Full: Y already [0,1]; recenter chroma only (range -0.5..+0.5).
        y = yuv.x;
        cb = yuv.y - neutral_chroma;
        cr = yuv.z - neutral_chroma;
    } else {
        // Limited: Y 16..235 -> [0,1]; chroma 16..240 -> [-0.5, +0.5].
        y = (yuv.x - (16.0 / 255.0)) * (255.0 / 219.0);
        cb = (yuv.y - neutral_chroma) * (255.0 / 224.0);
        cr = (yuv.z - neutral_chroma) * (255.0 / 224.0);
    }

    // Matrices use Kr/Kb: BT.601 (0.299/0.114), BT.709 (0.2126/0.0722),
    // BT.2020 (0.2627/0.0593); Kg = 1 - Kr - Kb and
    // G = Y - (2Kb(1-Kb)/Kg)Cb - (2Kr(1-Kr)/Kg)Cr.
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
        // BT.709 (also fallback for unknown matrix values).
        rgb = vec3<f32>(
            y + 1.5748 * cr,
            y - 0.18732427 * cb - 0.46812427 * cr,
            y + 1.8556 * cb,
        );
    }

    // Clamp gamut after matrix+range; NV12 is opaque so alpha is clamped tint_alpha.
    let clamped_rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(uniforms.tint_alpha, 0.0, 1.0);
    return vec4<f32>(clamped_rgb, alpha);
}

// Rust picks `fs_main_linear` for sRGB target formats and `fs_main_gamma` for linear
// targets. Linear path ordering matters: linearize straight RGB first, then multiply by
// alpha.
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
