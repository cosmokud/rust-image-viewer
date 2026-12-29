// Heavy-tier scaling WGSL: constant-cost 8x8 Lanczos2 bilinear super-sampling fallback
// for unmipmapped ExtremeMinify (>4x minify; egui-wgpu textures have a single mip).
// Kept in its own module because the HLSL backend emits every function in a module
// regardless of entry point, so Lanczos3 frames must not pay for this 8x8 `sin()` loop
// (Lanczos3 is `scaling_lanczos3.wgsl`; fast tier is `scaling_fast.wgsl`).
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

// tex_scale = src_px/dst_px per axis (this tier handles unmipmapped max-axis ratio >4).
// Rust sets tex_size to the texture dims, so step_uv = tex_scale / dims = 1/dst_size in
// UV (one dst pixel). Kernel arguments are in destination-pixel units: the 8x8 weight
// pattern is fixed (constant cost) for any ratio, offsets spanning -1.68..+1.68 dst px
// within Lanczos2 support -2..+2.
fn sample_lanczos2_downscale(tex_uv: vec2<f32>, tex_scale: vec2<f32>) -> vec4<f32> {
    let dims_f = vec2<f32>(textureDimensions(r_tex, 0));
    let step_uv = tex_scale / max(dims_f, vec2<f32>(1.0, 1.0));

    var accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var weight_sum = 0.0;

    // Fixed 8x8 taps at 0.48 dst-px spacing, centered on the destination pixel
    // ((i - 3.5) * 0.48 spans -1.68..+1.68 dst px; Lanczos2 support is -2..+2).
    for (var j = 0; j < 8; j += 1) {
        let uy = (f32(j) - 3.5) * 0.48;
        let wy = lanczos(uy, 2.0);
        var row_accum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        var row_weight = 0.0;

        for (var i = 0; i < 8; i += 1) {
            let ux = (f32(i) - 3.5) * 0.48;
            let wx = lanczos(ux, 2.0);
            let offset_uv = vec2<f32>(ux, uy) * step_uv;
            // Edge-clamp UV (sampler is also ClampToEdge): edges smear, never wrap.
            let sample_uv = clamp(tex_uv + offset_uv, vec2<f32>(0.0), vec2<f32>(1.0));
            let c = textureSampleLevel(r_tex, r_linear_sampler, sample_uv, 0.0);
            row_accum += c * wx;
            row_weight += wx;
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
    // tex_scale = src/dst. This module always runs Lanczos2 (tier chosen CPU-side).
    let dst_for_tex = select(
        uniforms.dst_size,
        uniforms.dst_size.yx,
        (uniforms.rotation_steps & 1u) != 0u,
    );
    let tex_scale = uniforms.tex_size / max(dst_for_tex, vec2<f32>(1.0, 1.0));

    let raw_color = sample_lanczos2_downscale(tex_uv, tex_scale);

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
