// Heavy-tier scaling WGSL: adaptive Lanczos3 downscale only (ScalingFilterMode::Lanczos3;
// see `select_scaling_filter_mode` in scaling.rs for CPU-side ratio/size routing).
//
// Split from the 8x8 Lanczos2 fallback (`scaling_lanczos2.wgsl`) because the HLSL backend
// emits every function in a module regardless of entry point: that constant 8x8 loop
// (72 `lanczos()` evaluations, 144 `sin()` calls) would otherwise be compiled even by
// frames that only sample Lanczos3. Startup large-photo fits predict Lanczos3 only, so
// separate modules keep that first heavy compile short. Fast tier is `scaling_fast.wgsl`.
//
// Output is premultiplied alpha for egui-wgpu's BlendState. Rust selects `fs_main_linear`
// for sRGB target formats (linear output; target re-encodes on store) and `fs_main_gamma`
// for linear target formats (gamma-encoded output).

const PI: f32 = 3.141592653589793;

// 64-byte layout must match `ScalingUniforms` in `src/wgpu_shaders/scaling.rs`.
// `filter_mode`/`has_mipmaps` are CPU-side tier routing only (unused here).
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

// Normalized sinc sin(pi*x)/(pi*x); |x| < 1e-4 returns the x=0 limit 1.0 (avoids 0/0).
fn sinc(x: f32) -> f32 {
    if abs(x) < 1e-4 {
        return 1.0;
    }
    let px = PI * x;
    return sin(px) / px;
}

// Lanczos kernel: hard zero for |x| >= lobes, else sinc(x) * sinc(x / lobes).
fn lanczos(x: f32, lobes: f32) -> f32 {
    let ax = abs(x);
    if ax >= lobes {
        return 0.0;
    }
    return sinc(x) * sinc(x / lobes);
}

// tex_scale = src_px/dst_px per axis. sx/sy clamp to [1,4]: Rust caps the max axis
// ratio at 4.0, while one axis can be <1 when only the other minifies; clamping keeps
// the tap radius bounded and treats <1x as 1x. center = uv * dims - 0.5 puts integer
// coordinates on texel centers.
fn sample_lanczos3(tex_uv: vec2<f32>, tex_scale: vec2<f32>) -> vec4<f32> {
    let dims_i = vec2<i32>(textureDimensions(r_tex, 0));
    let dims_f = vec2<f32>(dims_i);
    let max_coord = dims_i - vec2<i32>(1, 1);

    let center = tex_uv * dims_f - vec2<f32>(0.5, 0.5);
    let sx = clamp(tex_scale.x, 1.0, 4.0);
    let sy = clamp(tex_scale.y, 1.0, 4.0);

    // Per axis with scale > 2x: step 2 texels and evaluate at the pair midpoint
    // (px = ix + 0.5; bilinear at (ix+1)/dims averages texels ix, ix+1). Keeps taps
    // <= 13 per axis (13x13 = 169 max) even at 4x downscale. When either axis steps
    // by 2, the other (<= 2x) axis keeps half_offset 0 so the bilinear path still
    // samples exact texel centers.
    let use_bilinear_step = sx > 2.0 || sy > 2.0;
    let step_x = select(1, 2, sx > 2.0);
    let step_y = select(1, 2, sy > 2.0);
    let half_offset_x = select(0.0, 0.5, sx > 2.0);
    let half_offset_y = select(0.0, 0.5, sy > 2.0);

    // Tap radius in texel units: ceil(3 * scale); loop covers [base - r, base + r].
    let rx = i32(ceil(3.0 * sx));
    let ry = i32(ceil(3.0 * sy));
    let base_x = i32(floor(center.x));
    let base_y = i32(floor(center.y));

    let min_x = base_x - rx;
    let max_x = base_x + rx;
    let min_y = base_y - ry;
    let max_y = base_y + ry;

    var accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var weight_sum = 0.0;

    for (var iy = min_y; iy <= max_y; iy += step_y) {
        let py = f32(iy) + half_offset_y;
        let wy = lanczos((py - center.y) / sy, 3.0);
        // Zero-weight rows/taps are skipped (Lanczos hard cutoff at |x| >= lobes).
        if wy == 0.0 {
            continue;
        }
        let v = (py + 0.5) / dims_f.y;
        var row_accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        var row_weight = 0.0;

        for (var ix = min_x; ix <= max_x; ix += step_x) {
            let px = f32(ix) + half_offset_x;
            let wx = lanczos((px - center.x) / sx, 3.0);
            if wx != 0.0 {
                // Bilinear path clamps UV to [0,1] + ClampToEdge sampler; textureLoad
                // path clamps integer coords to [0, max_coord]. Both clamp at edges.
                var c: vec4<f32>;
                if use_bilinear_step {
                    let u = (px + 0.5) / dims_f.x;
                    let sample_uv = clamp(vec2<f32>(u, v), vec2<f32>(0.0), vec2<f32>(1.0));
                    c = textureSampleLevel(r_tex, r_linear_sampler, sample_uv, 0.0);
                } else {
                    c = textureLoad(r_tex, clamp(vec2<i32>(ix, iy), vec2<i32>(0), max_coord), 0);
                }
                row_accum += c * wx;
                row_weight += wx;
            }
        }
        accum += row_accum * wy;
        weight_sum += row_weight * wy;
    }

    // accum = sum_y wy * (sum_x wx * c), weight_sum = sum_y wy * sum_x wx; dividing
    // normalizes to unit DC gain (weights include negative lobes). Guard the degenerate
    // near-zero sum with a center fetch.
    if weight_sum > 1e-6 {
        return accum / weight_sum;
    }
    return textureSampleLevel(r_tex, r_linear_sampler, tex_uv, 0.0);
}

fn evaluate_color(in: VertexOutput) -> vec4<f32> {
    let t = apply_rotation_and_flip(
        in.quad_uv,
        uniforms.rotation_steps,
        uniforms.flip_h,
        uniforms.flip_v,
    );
    let tex_uv = mix(uniforms.uv_min, uniforms.uv_max, t);
    // Swap dst axes for odd rotation steps so tex_scale compares texture axes with their
    // true destination axes. Both sizes are physical pixels (ppp already applied);
    // tex_scale = src/dst. This module always runs Lanczos3 (tier chosen CPU-side).
    let dst_for_tex = select(
        uniforms.dst_size,
        uniforms.dst_size.yx,
        (uniforms.rotation_steps & 1u) != 0u,
    );
    let tex_scale = uniforms.tex_size / max(dst_for_tex, vec2<f32>(1.0, 1.0));

    let raw_color = sample_lanczos3(tex_uv, tex_scale);

    // Premultiplied-alpha invariant: alpha in [0,1], rgb in [0, alpha]; clamps negative
    // Lanczos lobes. tint_alpha scales the whole premultiplied RGBA (uniform fade).
    let alpha = clamp(raw_color.a, 0.0, 1.0);
    let rgb = clamp(raw_color.rgb, vec3<f32>(0.0), vec3<f32>(alpha));
    let tint_alpha = clamp(uniforms.tint_alpha, 0.0, 1.0);
    return vec4<f32>(rgb, alpha) * tint_alpha;
}

// Rust picks `fs_main_linear` for sRGB targets and `fs_main_gamma` for linear targets
// (see `scaling.rs`); both keep perceived color consistent with egui-wgpu.
@fragment
fn fs_main_gamma(in: VertexOutput) -> @location(0) vec4<f32> {
    return evaluate_color(in);
}

@fragment
fn fs_main_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    let gamma_color = evaluate_color(in);
    return vec4<f32>(linear_from_gamma_rgb(gamma_color.rgb), gamma_color.a);
}
