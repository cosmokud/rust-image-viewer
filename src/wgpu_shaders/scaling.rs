//! GPU image scaling: WGSL tier routing (fast / Lanczos3 / Lanczos2), clipped-UV precompute,
//! and the `egui-wgpu` `PaintCallback` plus background warm-up.

use std::borrow::Cow;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use eframe::{egui, egui_wgpu, epaint, wgpu};
use lru::LruCache;
use parking_lot::Mutex;

use crate::config::TextureFilter;

/// Fast-tier WGSL source: 1:1, nearest, Catmull-Rom and mipmapped trilinear only.
pub const SCALING_FAST_WGSL: &str = include_str!("scaling_fast.wgsl");
/// Heavy-tier WGSL source for Lanczos3 downscaling (the common large-photo fit).
pub const SCALING_LANCZOS3_WGSL: &str = include_str!("scaling_lanczos3.wgsl");
/// Heavy-tier WGSL source for the 8x8 Lanczos2 fallback used by unmipmapped >4x minify.
pub const SCALING_LANCZOS2_WGSL: &str = include_str!("scaling_lanczos2.wgsl");

const UNIFORM_SIZE_BYTES: usize = 64;
const INITIAL_UNIFORM_BUFFER_SLOTS: usize = 64;
const DEFAULT_BIND_GROUP_CACHE_CAP: usize = 128;
const BIND_GROUP_STALE_PASS_THRESHOLD: u64 = 16;

/// Filter mode passed as `filter_mode`; discriminants must match `FILTER_*` in `scaling_fast.wgsl`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalingFilterMode {
    /// 4x4 Catmull-Rom bicubic: magnification and the >1.5 MP unmipmapped minify cap.
    CatmullRom = 0,
    /// Adaptive Lanczos3 downscale up to 4x (mipmapped: only below ratio 1/0.90).
    Lanczos3 = 1,
    /// Mipmapped: hardware trilinear (scale <= 0.90). Unmipmapped: 8x8 Lanczos2 (> 4x minify).
    ExtremeMinify = 2,
    /// Fast linear 1:1 sample (|src - dst| <= 0.5 px); zero-dimension fallback.
    Exact1To1 = 3,
    /// Crisp nearest-neighbor sampling when explicitly configured by the user.
    Nearest = 4,
}

impl ScalingFilterMode {
    /// Whether this mode needs a heavy (Lanczos) pipeline: `Lanczos3` always, `ExtremeMinify`
    /// only without mipmaps (8x8 Lanczos2 fallback); mipmapped `ExtremeMinify` stays Fast.
    pub fn needs_heavy_pipeline(self, has_mipmaps: bool) -> bool {
        ScalingPipelineTier::for_mode(self, has_mipmaps) != ScalingPipelineTier::Fast
    }
}

/// Which compiled scaling pipeline a draw resolves to. The two heavy kernels live in
/// separate WGSL modules so a Lanczos3 frame never pays for compiling the 8x8 Lanczos2
/// loop (the HLSL backend emits every function in a module).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScalingPipelineTier {
    Fast = 0,
    Lanczos3 = 1,
    Lanczos2 = 2,
}

impl ScalingPipelineTier {
    pub(crate) fn for_mode(mode: ScalingFilterMode, has_mipmaps: bool) -> Self {
        match mode {
            ScalingFilterMode::Lanczos3 => Self::Lanczos3,
            ScalingFilterMode::ExtremeMinify if !has_mipmaps => Self::Lanczos2,
            ScalingFilterMode::ExtremeMinify
            | ScalingFilterMode::CatmullRom
            | ScalingFilterMode::Exact1To1
            | ScalingFilterMode::Nearest => Self::Fast,
        }
    }

    fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Lanczos3,
            2 => Self::Lanczos2,
            _ => Self::Fast,
        }
    }

    fn wgsl(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::Fast => None,
            Self::Lanczos3 => Some((
                SCALING_LANCZOS3_WGSL,
                "riv_scaling_shader_lanczos3",
                "riv_scaling_pipeline_lanczos3",
            )),
            Self::Lanczos2 => Some((
                SCALING_LANCZOS2_WGSL,
                "riv_scaling_shader_lanczos2",
                "riv_scaling_pipeline_lanczos2",
            )),
        }
    }
}

/// Clipped destination rect and its corresponding texture sub-UV bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClippedSubUv {
    pub clipped_rect: egui::Rect,
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
}

/// Uniform payload matching `ScalingUniforms` in all three scaling WGSL modules: 64 bytes,
/// field order mirrored by `to_bytes`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScalingUniforms {
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub tex_size: [f32; 2],
    pub dst_size: [f32; 2],
    pub rotation_steps: u32,
    pub flip_h: u32,
    pub flip_v: u32,
    pub filter_mode: u32,
    pub tint_alpha: f32,
    pub has_mipmaps: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}

const _: () = assert!(std::mem::size_of::<ScalingUniforms>() == UNIFORM_SIZE_BYTES);

impl ScalingUniforms {
    /// Serializes the uniform struct into little-endian bytes without unsafe casts.
    pub fn to_bytes(&self) -> [u8; UNIFORM_SIZE_BYTES] {
        let mut out = [0u8; UNIFORM_SIZE_BYTES];
        out[0..4].copy_from_slice(&self.uv_min[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.uv_min[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.uv_max[0].to_le_bytes());
        out[12..16].copy_from_slice(&self.uv_max[1].to_le_bytes());
        out[16..20].copy_from_slice(&self.tex_size[0].to_le_bytes());
        out[20..24].copy_from_slice(&self.tex_size[1].to_le_bytes());
        out[24..28].copy_from_slice(&self.dst_size[0].to_le_bytes());
        out[28..32].copy_from_slice(&self.dst_size[1].to_le_bytes());
        out[32..36].copy_from_slice(&self.rotation_steps.to_le_bytes());
        out[36..40].copy_from_slice(&self.flip_h.to_le_bytes());
        out[40..44].copy_from_slice(&self.flip_v.to_le_bytes());
        out[44..48].copy_from_slice(&self.filter_mode.to_le_bytes());
        out[48..52].copy_from_slice(&self.tint_alpha.to_le_bytes());
        out[52..56].copy_from_slice(&self.has_mipmaps.to_le_bytes());
        out[56..60].copy_from_slice(&self._pad0.to_le_bytes());
        out[60..64].copy_from_slice(&self._pad1.to_le_bytes());
        out
    }
}

/// Maps degrees to an exact clockwise 90-degree step (`0..=3`), or `None` for non-cardinal
/// angles (rotated-mesh fallback).
pub fn exact_rotation_steps_from_degrees(degrees: f32) -> Option<u8> {
    if !degrees.is_finite() {
        return None;
    }
    let normalized = (degrees + 180.0).rem_euclid(360.0) - 180.0;
    if normalized.abs() < 0.01 {
        Some(0)
    } else if (normalized - 90.0).abs() < 0.01 {
        Some(1)
    } else if (normalized.abs() - 180.0).abs() < 0.01 {
        Some(2)
    } else if (normalized + 90.0).abs() < 0.01 {
        Some(3)
    } else {
        None
    }
}

/// Destination-pixel ceiling above which unmipmapped minification (ratio <= 4x) skips Lanczos3:
/// its up-to-169 taps can't hold 144 Hz at 1440p/4K, so it falls back to 16-tap Catmull-Rom.
const LANCZOS3_MAX_DST_PIXELS: f32 = 1_500_000.0;

/// Minify ratio (src/dst) where dst/src drops to 0.90 (1 / 0.90): mipmapped draws use trilinear.
const MIP_TRILINEAR_MIN_RATIO: f32 = 1.0 / 0.90;

/// Chooses the filter mode from user filter preference, texture dimensions, physical
/// destination size, 90-degree rotation step, and whether the source has a mip chain.
pub fn select_scaling_filter_mode(
    texture_filter: TextureFilter,
    tex_size: (u32, u32),
    dst_size_px: (f32, f32),
    rotation_steps: u8,
    has_mipmaps: bool,
) -> ScalingFilterMode {
    if texture_filter == TextureFilter::Nearest {
        return ScalingFilterMode::Nearest;
    }
    if tex_size.0 == 0 || tex_size.1 == 0 || dst_size_px.0 <= 0.0 || dst_size_px.1 <= 0.0 {
        return ScalingFilterMode::Exact1To1;
    }

    let (src_w, src_h) = if (rotation_steps & 1) != 0 {
        (tex_size.1 as f32, tex_size.0 as f32)
    } else {
        (tex_size.0 as f32, tex_size.1 as f32)
    };

    if (src_w - dst_size_px.0).abs() <= 0.5 && (src_h - dst_size_px.1).abs() <= 0.5 {
        return ScalingFilterMode::Exact1To1;
    }

    let minify_ratio = (src_w / dst_size_px.0).max(src_h / dst_size_px.1);
    if minify_ratio <= 1.0 {
        ScalingFilterMode::CatmullRom
    } else if has_mipmaps && minify_ratio >= MIP_TRILINEAR_MIN_RATIO {
        // Mipmapped source past scale 0.90: hardware trilinear at derivative LOD replaces
        // the Lanczos3 kernel, whose up-to-169 taps cannot hold 144 FPS at 1440p/4K.
        ScalingFilterMode::ExtremeMinify
    } else if !has_mipmaps
        && dst_size_px.0 * dst_size_px.1 > LANCZOS3_MAX_DST_PIXELS
        && minify_ratio <= 4.0
    {
        // No mip chain, but the destination is too large for Lanczos3: 16-tap Catmull-Rom
        // keeps 144 Hz headroom (a mipmapped source past scale 0.90 already took the branch
        // above; one in the 0.90..1.0 window still runs Lanczos3).
        ScalingFilterMode::CatmullRom
    } else if minify_ratio <= 4.0 {
        ScalingFilterMode::Lanczos3
    } else {
        ScalingFilterMode::ExtremeMinify
    }
}

/// Screen-quad -> texture UV (`[0.0, 1.0]^2`): inverse clockwise quarter-turn
/// (`rotation_steps & 3`) then H/V flips; must match `apply_rotation_and_flip` in the WGSL.
pub fn apply_rotation_and_flip_point(
    q: [f32; 2],
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
) -> [f32; 2] {
    let mut r = match rotation_steps & 3 {
        0 => q,
        1 => [q[1], 1.0 - q[0]],
        2 => [1.0 - q[0], 1.0 - q[1]],
        _ => [1.0 - q[1], q[0]],
    };
    if flip_h {
        r[0] = 1.0 - r[0];
    }
    if flip_v {
        r[1] = 1.0 - r[1];
    }
    r
}

/// Intersects `final_rect` with `clip_rect` and returns the clipped rect plus its texture-space
/// `(uv_min, uv_max)` after rotation/flip; `None` if either rect is non-positive or the
/// intersection has zero area.
pub fn compute_clipped_sub_uv(
    final_rect: egui::Rect,
    clip_rect: egui::Rect,
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
) -> Option<ClippedSubUv> {
    if !final_rect.is_positive()
        || final_rect.width() <= 0.0
        || final_rect.height() <= 0.0
        || !clip_rect.is_positive()
    {
        return None;
    }

    let clipped_rect = final_rect.intersect(clip_rect);
    if !clipped_rect.is_positive() || clipped_rect.width() <= 0.0 || clipped_rect.height() <= 0.0 {
        return None;
    }

    let inv_w = 1.0 / final_rect.width();
    let inv_h = 1.0 / final_rect.height();

    let sx0 = ((clipped_rect.min.x - final_rect.min.x) * inv_w).clamp(0.0, 1.0);
    let sx1 = ((clipped_rect.max.x - final_rect.min.x) * inv_w).clamp(0.0, 1.0);
    let sy0 = ((clipped_rect.min.y - final_rect.min.y) * inv_h).clamp(0.0, 1.0);
    let sy1 = ((clipped_rect.max.y - final_rect.min.y) * inv_h).clamp(0.0, 1.0);

    let p0 = apply_rotation_and_flip_point([sx0, sy0], rotation_steps, flip_h, flip_v);
    let p1 = apply_rotation_and_flip_point([sx1, sy1], rotation_steps, flip_h, flip_v);

    Some(ClippedSubUv {
        clipped_rect,
        uv_min: [p0[0].min(p1[0]), p0[1].min(p1[1])],
        uv_max: [p0[0].max(p1[0]), p0[1].max(p1[1])],
    })
}

struct CachedTextureBindGroup {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    last_used_pass: u64,
}

/// GPU pipelines, uniform staging, and LRU per-texture bind groups in
/// `egui_wgpu::CallbackResources`. Fast tier is built eagerly in [`Self::new`]; heavy
/// Lanczos3/Lanczos2 compile lazily on first demand or are adopted from the startup warm-up
/// (`predicted_startup_scaling_tier`).
pub struct ScalingPipelineResources {
    pipeline: wgpu::RenderPipeline,
    lanczos3_pipeline: Option<wgpu::RenderPipeline>,
    lanczos2_pipeline: Option<wgpu::RenderPipeline>,
    pipeline_layout: wgpu::PipelineLayout,
    target_format: wgpu::TextureFormat,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    uniform_buffer_capacity: u64,
    uniform_bind_group: wgpu::BindGroup,
    uniform_stride: u32,
    staging_data: Vec<u8>,
    needs_upload: bool,
    pass_counter: u64,
    bind_groups: LruCache<egui::TextureId, CachedTextureBindGroup>,
}

/// Layout handles shared by the fast and heavy pipelines. Created before any FXC compile so
/// the heavy warm-up thread can compile concurrently with the fast one on the same handles.
struct ScalingLayouts {
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
}

impl ScalingLayouts {
    fn new(device: &wgpu::Device) -> Self {
        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("riv_scaling_uniform_bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(UNIFORM_SIZE_BYTES as u64),
                    },
                    count: None,
                }],
            });

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("riv_scaling_texture_bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("riv_scaling_pipeline_layout"),
            bind_group_layouts: &[
                Some(&uniform_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        Self {
            uniform_bind_group_layout,
            texture_bind_group_layout,
            pipeline_layout,
        }
    }
}

impl ScalingPipelineResources {
    /// Builds the fast-tier pipeline and layouts for `egui`'s `target_format` and
    /// premultiplied-alpha `BlendState`; heavy pipelines start as `None`.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        Self::from_layouts(ScalingLayouts::new(device), device, target_format)
    }

    /// Builds the fast-tier resources on the shared layouts (also used by the warm-up thread).
    fn from_layouts(
        layouts: ScalingLayouts,
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let ScalingLayouts {
            uniform_bind_group_layout,
            texture_bind_group_layout,
            pipeline_layout,
        } = layouts;

        // Compile only the fast module here; heavy Lanczos3/Lanczos2 pipelines are built by
        // the heavy warm-up thread (same layouts) or lazily in `ensure_heavy_pipeline`.
        let pipeline = Self::create_pipeline(
            device,
            &pipeline_layout,
            target_format,
            SCALING_FAST_WGSL,
            "riv_scaling_shader_fast",
            "riv_scaling_pipeline_fast",
        );

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("riv_scaling_linear_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let min_align = device.limits().min_uniform_buffer_offset_alignment.max(16) as usize;
        let uniform_stride = align_up(UNIFORM_SIZE_BYTES, min_align) as u32;
        let uniform_buffer_capacity =
            (uniform_stride as u64) * (INITIAL_UNIFORM_BUFFER_SLOTS as u64);

        let (uniform_buffer, uniform_bind_group) = Self::create_uniform_buffer_and_bind_group(
            device,
            &uniform_bind_group_layout,
            uniform_buffer_capacity,
        );

        Self {
            pipeline,
            lanczos3_pipeline: None,
            lanczos2_pipeline: None,
            pipeline_layout,
            target_format,
            uniform_bind_group_layout,
            texture_bind_group_layout,
            linear_sampler,
            uniform_buffer,
            uniform_buffer_capacity,
            uniform_bind_group,
            uniform_stride,
            staging_data: Vec::with_capacity((uniform_stride as usize) * 8),
            needs_upload: false,
            pass_counter: 0,
            bind_groups: LruCache::new(NonZeroUsize::new(DEFAULT_BIND_GROUP_CACHE_CAP).unwrap()),
        }
    }

    /// Compiles one scaling pipeline from a WGSL module on the shared layout and blend state.
    fn create_pipeline(
        device: &wgpu::Device,
        pipeline_layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        wgsl: &'static str,
        shader_label: &'static str,
        pipeline_label: &'static str,
    ) -> wgpu::RenderPipeline {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(shader_label),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(wgsl)),
        });

        // sRGB targets take linear shader output (hardware encodes on store); linear targets
        // take gamma-encoded output (`fs_main_gamma`).
        let fragment_entry = if target_format.is_srgb() {
            "fs_main_linear"
        } else {
            "fs_main_gamma"
        };

        // Match egui-wgpu's exact premultiplied-alpha BlendState (renderer.rs:443-454).
        let blend_state = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };

        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(pipeline_label),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                unclipped_depth: false,
                conservative: false,
                cull_mode: None,
                front_face: wgpu::FrontFace::default(),
                polygon_mode: wgpu::PolygonMode::default(),
                strip_index_format: None,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fragment_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(blend_state),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Lazily compiles `tier`'s heavy pipeline, adopting a finished warm-up result if waiting.
    fn ensure_heavy_pipeline(&mut self, device: &wgpu::Device, tier: ScalingPipelineTier) {
        let Some((wgsl, shader_label, pipeline_label)) = tier.wgsl() else {
            return;
        };
        let slot = match tier {
            ScalingPipelineTier::Fast => return,
            ScalingPipelineTier::Lanczos3 => &mut self.lanczos3_pipeline,
            ScalingPipelineTier::Lanczos2 => &mut self.lanczos2_pipeline,
        };
        if slot.is_some() {
            return;
        }
        if let Some(pipeline) = take_warm_heavy_pipeline(tier) {
            *slot = Some(pipeline);
            return;
        }
        let pipeline = Self::create_pipeline(
            device,
            &self.pipeline_layout,
            self.target_format,
            wgsl,
            shader_label,
            pipeline_label,
        );
        *slot = Some(pipeline);
    }

    fn pipeline_for(&self, tier: ScalingPipelineTier) -> &wgpu::RenderPipeline {
        match tier {
            ScalingPipelineTier::Fast => &self.pipeline,
            ScalingPipelineTier::Lanczos3 => self
                .lanczos3_pipeline
                .as_ref()
                .expect("Lanczos3 scaling pipeline must be initialized before painting"),
            ScalingPipelineTier::Lanczos2 => self
                .lanczos2_pipeline
                .as_ref()
                .expect("Lanczos2 scaling pipeline must be initialized before painting"),
        }
    }

    fn create_uniform_buffer_and_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        capacity: u64,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("riv_scaling_uniform_buffer"),
            size: capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("riv_scaling_uniform_bind_group"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: NonZeroU64::new(UNIFORM_SIZE_BYTES as u64),
                }),
            }],
        });
        (buffer, bind_group)
    }

    fn push_uniforms(&mut self, uniforms: &ScalingUniforms) -> u32 {
        let offset = self.staging_data.len() as u32;
        let stride = self.uniform_stride as usize;
        self.staging_data.resize(offset as usize + stride, 0);
        let bytes = uniforms.to_bytes();
        self.staging_data[offset as usize..offset as usize + UNIFORM_SIZE_BYTES]
            .copy_from_slice(&bytes);
        self.needs_upload = true;
        offset
    }

    fn ensure_texture_bind_group(
        &mut self,
        device: &wgpu::Device,
        texture_id: egui::TextureId,
        texture: &wgpu::Texture,
    ) {
        // egui re-points ids: reuse only a bind group wrapping this exact texture.
        if let Some(cached) = self.bind_groups.get_mut(&texture_id) {
            if cached.texture == *texture {
                cached.last_used_pass = self.pass_counter;
                return;
            }
        }

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("riv_scaling_texture_bind_group"),
            layout: &self.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        });

        let entry = CachedTextureBindGroup {
            texture: texture.clone(),
            bind_group,
            last_used_pass: self.pass_counter,
        };

        if self.bind_groups.contains(&texture_id) {
            self.bind_groups.put(texture_id, entry);
            return;
        }

        // Only entries untouched in the current pass are evictable; when every entry was
        // used this pass, grow the cache by 16 instead of thrashing a live bind group.
        while self.bind_groups.len() >= self.bind_groups.cap().get() {
            if self
                .bind_groups
                .peek_lru()
                .is_some_and(|(_, v)| v.last_used_pass < self.pass_counter)
            {
                self.bind_groups.pop_lru();
            } else {
                let expanded =
                    NonZeroUsize::new(self.bind_groups.cap().get().saturating_add(16)).unwrap();
                self.bind_groups.resize(expanded);
                break;
            }
        }

        self.bind_groups.put(texture_id, entry);
    }

    fn flush_uploads_and_prune(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if !self.needs_upload {
            return;
        }
        let required = self.staging_data.len() as u64;
        if required > self.uniform_buffer_capacity {
            let new_cap = self
                .uniform_buffer_capacity
                .saturating_mul(2)
                .max(required.next_power_of_two());
            let (new_buf, new_bg) = Self::create_uniform_buffer_and_bind_group(
                device,
                &self.uniform_bind_group_layout,
                new_cap,
            );
            self.uniform_buffer = new_buf;
            self.uniform_bind_group = new_bg;
            self.uniform_buffer_capacity = new_cap;
        }

        if !self.staging_data.is_empty() {
            queue.write_buffer(&self.uniform_buffer, 0, &self.staging_data);
            self.staging_data.clear();
        }
        self.needs_upload = false;
        // One tick per frame that staged uniforms; bind groups unused for > 16 ticks get pruned.
        self.pass_counter = self.pass_counter.wrapping_add(1);

        let pass_now = self.pass_counter;
        let stale_keys: Vec<egui::TextureId> = self
            .bind_groups
            .iter()
            .filter_map(|(id, cached)| {
                (pass_now.saturating_sub(cached.last_used_pass) > BIND_GROUP_STALE_PASS_THRESHOLD)
                    .then_some(*id)
            })
            .collect();
        for key in stale_keys {
            self.bind_groups.pop(&key);
        }

        if self.bind_groups.cap().get() > DEFAULT_BIND_GROUP_CACHE_CAP
            && self.bind_groups.len() <= DEFAULT_BIND_GROUP_CACHE_CAP
        {
            self.bind_groups
                .resize(NonZeroUsize::new(DEFAULT_BIND_GROUP_CACHE_CAP).unwrap());
        }
    }
}

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

/// Registers [`ScalingPipelineResources`] eagerly (uncalled in-tree, `#[allow(dead_code)]`);
/// the app inserts resources lazily in `ScalingPaintCallback::prepare`.
#[allow(dead_code)]
pub fn register_scaling_resources(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if !renderer
        .callback_resources
        .contains::<ScalingPipelineResources>()
    {
        let resources =
            ScalingPipelineResources::new(&render_state.device, render_state.target_format);
        renderer.callback_resources.insert(resources);
    }
}

/// Container for fast-tier resources compiled on the `"scaling-fast-warmup"` thread.
struct ScalingWarmup {
    finished: AtomicBool,
    resources: Mutex<Option<ScalingPipelineResources>>,
}

impl ScalingWarmup {
    fn new() -> Self {
        Self {
            finished: AtomicBool::new(false),
            resources: Mutex::new(None),
        }
    }

    fn is_ready(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn take_resources(&self) -> Option<ScalingPipelineResources> {
        self.resources.lock().take()
    }
}

/// Sets `finished`/`SCALING_FAST_READY` on drop, even on a compiler panic, so painting falls
/// back to a synchronous compile instead of waiting on a dead thread.
struct WarmupFinishGuard(Arc<ScalingWarmup>);

impl Drop for WarmupFinishGuard {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
        SCALING_FAST_READY.store(true, Ordering::Release);
    }
}

/// Heavy-tier pipeline built on a `"scaling-heavy-warmup"` thread while startup runs, when
/// the startup draw is predicted to need Lanczos3 or the unmipmapped Lanczos2 fallback.
struct ScalingHeavyWarmup {
    tier: ScalingPipelineTier,
    finished: AtomicBool,
    pipeline: Mutex<Option<wgpu::RenderPipeline>>,
}

impl ScalingHeavyWarmup {
    fn new(tier: ScalingPipelineTier) -> Self {
        Self {
            tier,
            finished: AtomicBool::new(false),
            pipeline: Mutex::new(None),
        }
    }

    fn is_ready(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn take_pipeline(&self) -> Option<wgpu::RenderPipeline> {
        self.pipeline.lock().take()
    }
}

/// Sets `finished`/`SCALING_HEAVY_READY` on drop, even on panic, so `startup_ready_to_show`
/// never waits on a dead thread and painting falls back to a synchronous compile.
struct HeavyWarmupFinishGuard(Arc<ScalingHeavyWarmup>);

impl Drop for HeavyWarmupFinishGuard {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
        SCALING_HEAVY_READY.store(true, Ordering::Release);
    }
}

static SCALING_FAST_WARMUP: Mutex<Option<Arc<ScalingWarmup>>> = Mutex::new(None);
/// Lock-free readiness for the paint hot path: `true` when no warm-up is pending.
static SCALING_FAST_READY: AtomicBool = AtomicBool::new(true);
static SCALING_HEAVY_WARMUP: Mutex<Option<Arc<ScalingHeavyWarmup>>> = Mutex::new(None);
/// `true` when no heavy warm-up is pending, or the predicted one has finished compiling.
static SCALING_HEAVY_READY: AtomicBool = AtomicBool::new(true);

/// Compiles the fast-tier pipeline on `"scaling-fast-warmup"` without holding the renderer
/// lock (no FXC block on the first paint). A heavy `warm_tier` compiles concurrently on
/// `"scaling-heavy-warmup"` with the same layouts. Results are adopted into
/// `CallbackResources` on first use; `wake` repaints when either lands. No-op if pending.
pub(crate) fn start_fast_scaling_warmup(
    render_state: &egui_wgpu::RenderState,
    wake: impl Fn() + Send + Sync + 'static,
    warm_tier: ScalingPipelineTier,
) {
    if render_state
        .renderer
        .read()
        .callback_resources
        .contains::<ScalingPipelineResources>()
    {
        return;
    }
    let mut slot = SCALING_FAST_WARMUP.lock();
    if slot.is_some() {
        return;
    }
    let warmup = Arc::new(ScalingWarmup::new());
    *slot = Some(Arc::clone(&warmup));
    SCALING_FAST_READY.store(false, Ordering::Release);
    let heavy_warmup = if warm_tier != ScalingPipelineTier::Fast {
        let heavy = Arc::new(ScalingHeavyWarmup::new(warm_tier));
        *SCALING_HEAVY_WARMUP.lock() = Some(Arc::clone(&heavy));
        SCALING_HEAVY_READY.store(false, Ordering::Release);
        Some(heavy)
    } else {
        None
    };
    drop(slot);

    let device = render_state.device.clone();
    let target_format = render_state.target_format;
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
    let worker_warmup = Arc::clone(&warmup);
    let spawned = std::thread::Builder::new()
        .name("scaling-fast-warmup".to_string())
        .spawn(move || {
            let guard = WarmupFinishGuard(Arc::clone(&worker_warmup));
            let layouts = ScalingLayouts::new(&device);
            if let Some(heavy) = heavy_warmup {
                spawn_heavy_scaling_warmup(
                    &device,
                    layouts.pipeline_layout.clone(),
                    target_format,
                    Arc::clone(&wake),
                    heavy,
                );
            }
            let resources = ScalingPipelineResources::from_layouts(layouts, &device, target_format);
            *worker_warmup.resources.lock() = Some(resources);
            worker_warmup.finished.store(true, Ordering::Release);
            SCALING_FAST_READY.store(true, Ordering::Release);
            drop(guard);
            wake();
        });
    if spawned.is_err() {
        warmup.finished.store(true, Ordering::Release);
        SCALING_FAST_READY.store(true, Ordering::Release);
        SCALING_HEAVY_READY.store(true, Ordering::Release);
        *SCALING_HEAVY_WARMUP.lock() = None;
    }
}

/// Spawns `"scaling-heavy-warmup"` on the fast warm-up's layouts to overlap both FXC compiles.
fn spawn_heavy_scaling_warmup(
    device: &wgpu::Device,
    pipeline_layout: wgpu::PipelineLayout,
    target_format: wgpu::TextureFormat,
    wake: Arc<dyn Fn() + Send + Sync>,
    warmup: Arc<ScalingHeavyWarmup>,
) {
    let Some((wgsl, shader_label, pipeline_label)) = warmup.tier.wgsl() else {
        warmup.finished.store(true, Ordering::Release);
        SCALING_HEAVY_READY.store(true, Ordering::Release);
        return;
    };
    let device = device.clone();
    let worker_warmup = Arc::clone(&warmup);
    let spawned = std::thread::Builder::new()
        .name("scaling-heavy-warmup".to_string())
        .spawn(move || {
            let guard = HeavyWarmupFinishGuard(Arc::clone(&worker_warmup));
            let pipeline = ScalingPipelineResources::create_pipeline(
                &device,
                &pipeline_layout,
                target_format,
                wgsl,
                shader_label,
                pipeline_label,
            );
            *worker_warmup.pipeline.lock() = Some(pipeline);
            worker_warmup.finished.store(true, Ordering::Release);
            SCALING_HEAVY_READY.store(true, Ordering::Release);
            drop(guard);
            wake();
        });
    if spawned.is_err() {
        warmup.finished.store(true, Ordering::Release);
        SCALING_HEAVY_READY.store(true, Ordering::Release);
    }
}

/// True once no warm-up is pending (or none was started): painting may build the fast
/// pipeline synchronously in that case. While a warm-up thread is still compiling, painting
/// falls back to egui's quad and asks for another repaint instead of blocking on FXC.
pub(crate) fn fast_scaling_ready() -> bool {
    SCALING_FAST_READY.load(Ordering::Acquire)
}

/// True once no heavy warm-up is pending (or none was started): the startup reveal does not
/// have to wait for a Lanczos pipeline that will never be drawn.
pub(crate) fn heavy_scaling_ready() -> bool {
    SCALING_HEAVY_READY.load(Ordering::Acquire)
}

/// Takes finished fast-tier resources, clearing the slot so they are adopted exactly once.
pub(crate) fn take_warm_scaling_resources() -> Option<ScalingPipelineResources> {
    let mut slot = SCALING_FAST_WARMUP.lock();
    let warmup = slot.clone()?;
    let resources = warmup.take_resources();
    if warmup.is_ready() {
        *slot = None;
    }
    resources
}

/// Takes the prebuilt heavy-tier pipeline for `tier` and clears the shared slot once that
/// tier's warm-up is finished (a pipeline was handed out, or the warm-up is ready with no
/// pipeline left), so it is adopted exactly once. A warm-up for the other tier is left in
/// the slot untouched for its own query in the same `prepare` pass or a later
/// `ensure_heavy_pipeline` call.
fn take_warm_heavy_pipeline(tier: ScalingPipelineTier) -> Option<wgpu::RenderPipeline> {
    let mut slot = SCALING_HEAVY_WARMUP.lock();
    let warmup = slot.clone()?;
    if warmup.tier != tier {
        return None;
    }
    let pipeline = warmup.take_pipeline();
    if pipeline.is_some() || warmup.is_ready() {
        *slot = None;
    }
    pipeline
}

struct ScalingPaintCallback {
    texture_id: egui::TextureId,
    texture: wgpu::Texture,
    final_rect: egui::Rect,
    clipped_sub_uv: ClippedSubUv,
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
    texture_filter: TextureFilter,
    tint_alpha: f32,
    target_format: wgpu::TextureFormat,
    // Published by `prepare` for `paint`; same render thread, so Relaxed atomics suffice.
    uniform_offset: AtomicU32,
    /// The [`ScalingPipelineTier`] this draw resolved to (`from_u32` defaults to Fast).
    pipeline_tier: AtomicU32,
}

impl egui_wgpu::CallbackTrait for ScalingPaintCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if callback_resources.contains::<ScalingPipelineResources>() {
            // Already registered: drop any unused background warm-up result.
            let _ = crate::wgpu_shaders::scaling::take_warm_scaling_resources();
        } else {
            let resources = crate::wgpu_shaders::scaling::take_warm_scaling_resources()
                .unwrap_or_else(|| ScalingPipelineResources::new(device, self.target_format));
            callback_resources.insert(resources);
        }

        let resources = callback_resources
            .get_mut::<ScalingPipelineResources>()
            .expect("ScalingPipelineResources inserted above");
        // Adopt a finished background heavy pipeline into its matching slot (or drop it
        // when that slot already holds one). `take_warm_heavy_pipeline` leaves a warm-up
        // for the other tier in place, so the Lanczos3 query first does not discard a
        // Lanczos2 warm-up: the Lanczos2 iteration here and `ensure_heavy_pipeline` below
        // still see it.
        for tier in [ScalingPipelineTier::Lanczos3, ScalingPipelineTier::Lanczos2] {
            let existing = match tier {
                ScalingPipelineTier::Lanczos3 => resources.lanczos3_pipeline.is_some(),
                ScalingPipelineTier::Lanczos2 => resources.lanczos2_pipeline.is_some(),
                ScalingPipelineTier::Fast => true,
            };
            let warm = take_warm_heavy_pipeline(tier);
            if !existing {
                match tier {
                    ScalingPipelineTier::Lanczos3 => resources.lanczos3_pipeline = warm,
                    ScalingPipelineTier::Lanczos2 => resources.lanczos2_pipeline = warm,
                    ScalingPipelineTier::Fast => {}
                }
            }
        }

        let ppp = screen_descriptor.pixels_per_point.max(0.01);
        let dst_size_px = (
            (self.final_rect.width() * ppp).max(1.0),
            (self.final_rect.height() * ppp).max(1.0),
        );
        let tex_w = self.texture.width().max(1);
        let tex_h = self.texture.height().max(1);
        let has_mipmaps = self.texture.mip_level_count() > 1;
        let filter_mode = select_scaling_filter_mode(
            self.texture_filter,
            (tex_w, tex_h),
            dst_size_px,
            self.rotation_steps,
            has_mipmaps,
        );
        let pipeline_tier = ScalingPipelineTier::for_mode(filter_mode, has_mipmaps);
        if pipeline_tier != ScalingPipelineTier::Fast {
            resources.ensure_heavy_pipeline(device, pipeline_tier);
        }
        self.pipeline_tier
            .store(pipeline_tier as u32, Ordering::Relaxed);

        let uniforms = ScalingUniforms {
            uv_min: self.clipped_sub_uv.uv_min,
            uv_max: self.clipped_sub_uv.uv_max,
            tex_size: [tex_w as f32, tex_h as f32],
            dst_size: [dst_size_px.0, dst_size_px.1],
            rotation_steps: u32::from(self.rotation_steps & 3),
            flip_h: u32::from(self.flip_h),
            flip_v: u32::from(self.flip_v),
            filter_mode: filter_mode as u32,
            tint_alpha: self.tint_alpha.clamp(0.0, 1.0),
            has_mipmaps: u32::from(has_mipmaps),
            _pad0: 0,
            _pad1: 0,
        };

        let offset = resources.push_uniforms(&uniforms);
        self.uniform_offset.store(offset, Ordering::Relaxed);
        resources.ensure_texture_bind_group(device, self.texture_id, &self.texture);

        Vec::new()
    }

    fn finish_prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // Runs per callback after all prepares: the first call uploads + ticks `pass_counter`.
        if let Some(resources) = callback_resources.get_mut::<ScalingPipelineResources>() {
            resources.flush_uploads_and_prune(device, queue);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: epaint::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(resources) = callback_resources.get::<ScalingPipelineResources>() else {
            return;
        };
        let Some(cached_tex) = resources.bind_groups.peek(&self.texture_id) else {
            return;
        };
        if cached_tex.texture != self.texture {
            return;
        }

        let offset = self.uniform_offset.load(Ordering::Relaxed);
        let tier = ScalingPipelineTier::from_u32(self.pipeline_tier.load(Ordering::Relaxed));
        render_pass.set_pipeline(resources.pipeline_for(tier));
        render_pass.set_bind_group(0, &resources.uniform_bind_group, &[offset]);
        render_pass.set_bind_group(1, &cached_tex.bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

/// Paints an axis-aligned (or 90°-step rotated + H/V flipped) image via the scaling shader.
///
/// `true` when handled: callback queued, clipped offscreen, or non-positive `final_rect`.
/// `false` keeps egui's quad path (repaint requested for transient cases): headless, fast
/// warm-up pending, non-uniform RGB tint, texture updated/missing/size mismatch, or
/// non-positive `clip_rect`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_scaled_image(
    ctx: &egui::Context,
    painter: &egui::Painter,
    render_state: Option<&egui_wgpu::RenderState>,
    texture_id: egui::TextureId,
    expected_tex_size: Option<[usize; 2]>,
    texture_updated_this_frame: bool,
    final_rect: egui::Rect,
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
    texture_filter: TextureFilter,
    tint: egui::Color32,
) -> bool {
    let Some(render_state) = render_state else {
        return false;
    };

    // The fast-tier pipeline is still compiling on its warm-up thread: let egui's quad
    // paint this frame and repaint into the shader path once it lands, never blocking FXC.
    if !crate::wgpu_shaders::scaling::fast_scaling_ready() {
        ctx.request_repaint();
        return false;
    }

    // Premultiplied scalar tint only supports r == g == b == a (white at alpha); else fall back.
    if !(tint.r() == tint.a() && tint.g() == tint.a() && tint.b() == tint.a()) {
        return false;
    }

    let clip_rect = painter.clip_rect().intersect(ctx.content_rect());
    let Some(clipped_sub_uv) =
        compute_clipped_sub_uv(final_rect, clip_rect, rotation_steps, flip_h, flip_v)
    else {
        return !final_rect.is_positive()
            || final_rect.width() <= 0.0
            || final_rect.height() <= 0.0
            || clip_rect.is_positive();
    };

    if texture_updated_this_frame {
        ctx.request_repaint();
        return false;
    }

    let gpu_texture = render_state
        .renderer
        .read()
        .texture(&texture_id)
        .and_then(|t| t.texture.clone());

    let Some(gpu_texture) = gpu_texture else {
        ctx.request_repaint();
        return false;
    };

    if let Some([exp_w, exp_h]) = expected_tex_size {
        if gpu_texture.width() as usize != exp_w || gpu_texture.height() as usize != exp_h {
            ctx.request_repaint();
            return false;
        }
    }

    let callback = egui_wgpu::Callback::new_paint_callback(
        clipped_sub_uv.clipped_rect,
        ScalingPaintCallback {
            texture_id,
            texture: gpu_texture,
            final_rect,
            clipped_sub_uv,
            rotation_steps: rotation_steps & 3,
            flip_h,
            flip_v,
            texture_filter,
            tint_alpha: f32::from(tint.a()) / 255.0,
            target_format: render_state.target_format,
            uniform_offset: AtomicU32::new(0),
            pipeline_tier: AtomicU32::new(0),
        },
    );

    painter.add(egui::Shape::Callback(callback));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_uv_close(actual: [f32; 2], expected: [f32; 2]) {
        assert!(
            (actual[0] - expected[0]).abs() < 1e-5 && (actual[1] - expected[1]).abs() < 1e-5,
            "expected UV {:?}, got {:?}",
            expected,
            actual
        );
    }

    #[test]
    fn wgsl_shader_parses_and_validates_with_naga() {
        for (label, source) in [
            ("scaling_fast.wgsl", SCALING_FAST_WGSL),
            ("scaling_lanczos3.wgsl", SCALING_LANCZOS3_WGSL),
            ("scaling_lanczos2.wgsl", SCALING_LANCZOS2_WGSL),
        ] {
            let module = wgpu::naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|err| panic!("{label} must parse cleanly with Naga: {err:?}"));
            let mut validator = wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            );
            let info = validator
                .validate(&module)
                .unwrap_or_else(|err| panic!("{label} must pass Naga full validation: {err:?}"));

            let entry_names: Vec<&str> = module
                .entry_points
                .iter()
                .map(|ep| ep.name.as_str())
                .collect();
            assert_eq!(module.entry_points.len(), 3, "{label} entry points");
            assert!(entry_names.contains(&"vs_main"), "{label}");
            assert!(entry_names.contains(&"fs_main_gamma"), "{label}");
            assert!(entry_names.contains(&"fs_main_linear"), "{label}");
            assert!(
                !info.get_entry_point(1).sampling_set.is_empty(),
                "{label} first fragment entry must sample"
            );
            assert!(
                !info.get_entry_point(2).sampling_set.is_empty(),
                "{label} second fragment entry must sample"
            );
        }
    }

    #[test]
    fn filter_modes_route_to_the_matching_shader_tier() {
        // Fast tier: never needs the Lanczos/heavy pipeline.
        for mode in [
            ScalingFilterMode::Exact1To1,
            ScalingFilterMode::Nearest,
            ScalingFilterMode::CatmullRom,
        ] {
            assert!(!mode.needs_heavy_pipeline(false), "{mode:?}");
            assert!(!mode.needs_heavy_pipeline(true), "{mode:?}");
        }
        // Heavy tier: Lanczos3 always; ExtremeMinify only without mipmaps (Lanczos2 fallback).
        assert!(ScalingFilterMode::Lanczos3.needs_heavy_pipeline(false));
        assert!(ScalingFilterMode::Lanczos3.needs_heavy_pipeline(true));
        assert!(ScalingFilterMode::ExtremeMinify.needs_heavy_pipeline(false));
        assert!(!ScalingFilterMode::ExtremeMinify.needs_heavy_pipeline(true));

        // The two heavy kernels map to distinct pipeline tiers.
        assert_eq!(
            ScalingPipelineTier::for_mode(ScalingFilterMode::Lanczos3, false),
            ScalingPipelineTier::Lanczos3
        );
        assert_eq!(
            ScalingPipelineTier::for_mode(ScalingFilterMode::Lanczos3, true),
            ScalingPipelineTier::Lanczos3
        );
        assert_eq!(
            ScalingPipelineTier::for_mode(ScalingFilterMode::ExtremeMinify, false),
            ScalingPipelineTier::Lanczos2
        );
        assert_eq!(
            ScalingPipelineTier::for_mode(ScalingFilterMode::ExtremeMinify, true),
            ScalingPipelineTier::Fast
        );
        for mode in [
            ScalingFilterMode::Exact1To1,
            ScalingFilterMode::Nearest,
            ScalingFilterMode::CatmullRom,
        ] {
            assert_eq!(
                ScalingPipelineTier::for_mode(mode, false),
                ScalingPipelineTier::Fast,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn scaling_filter_mode_selection_covers_all_regimes() {
        // Exact 1:1 -> fast path (including 0.5px rounding tolerance & 90° rotation)
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (1920, 1080),
                (1920.0, 1080.0),
                0,
                false
            ),
            ScalingFilterMode::Exact1To1
        );
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (1920, 1080),
                (1080.4, 1919.6),
                1,
                false
            ),
            ScalingFilterMode::Exact1To1
        );

        // Magnification -> Catmull-Rom
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (800, 600),
                (1600.0, 1200.0),
                0,
                false
            ),
            ScalingFilterMode::CatmullRom
        );
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (800, 600),
                (1200.0, 1600.0),
                3,
                false
            ),
            ScalingFilterMode::CatmullRom
        );

        // Mild downscaling on a small surface without mipmaps -> Adaptive Lanczos3
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (2000, 1000),
                (1000.0, 500.0),
                0,
                false
            ),
            ScalingFilterMode::Lanczos3
        );
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (4000, 2000),
                (1000.0, 500.0),
                2,
                false
            ),
            ScalingFilterMode::Lanczos3
        );

        // Extreme minification (> 4x, no mipmaps) -> ExtremeMinify (Lanczos2 tier)
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (4001, 2000),
                (1000.0, 500.0),
                0,
                false
            ),
            ScalingFilterMode::ExtremeMinify
        );
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (8000, 4000),
                (500.0, 1000.0),
                1,
                false
            ),
            ScalingFilterMode::ExtremeMinify
        );

        // Nearest user setting overrides everything
        for dst in [(1920.0, 1080.0), (3840.0, 2160.0), (200.0, 100.0)] {
            assert_eq!(
                select_scaling_filter_mode(TextureFilter::Nearest, (1920, 1080), dst, 0, false),
                ScalingFilterMode::Nearest
            );
        }
    }

    #[test]
    fn scaling_filter_mode_caps_lanczos3_on_large_or_mipmapped_minification() {
        // Mipmapped texture minified past scale 0.90 -> hardware trilinear, not Lanczos3,
        // even at ratios the old code spent 121-169 taps on (a fitted 7968x5320 RAW).
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (7968, 5320),
                (2560.0, 1440.0),
                0,
                true
            ),
            ScalingFilterMode::ExtremeMinify
        );
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (2000, 1000),
                (1000.0, 500.0),
                0,
                true
            ),
            ScalingFilterMode::ExtremeMinify
        );
        // Just under the 0.90 scale threshold (ratio 1.05) keeps Lanczos3 with mipmaps.
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (1050, 525),
                (1000.0, 500.0),
                0,
                true
            ),
            ScalingFilterMode::Lanczos3
        );
        // No mipmaps on a >1.5MP surface: capped to 16-tap Catmull-Rom at 1440p/4K.
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (7968, 5320),
                (2560.0, 1440.0),
                0,
                false
            ),
            ScalingFilterMode::CatmullRom
        );
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (7968, 5320),
                (3840.0, 2160.0),
                0,
                false
            ),
            ScalingFilterMode::CatmullRom
        );
        // The same minification on a small surface keeps Lanczos3 without mipmaps.
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (2000, 1000),
                (1000.0, 500.0),
                0,
                false
            ),
            ScalingFilterMode::Lanczos3
        );
        // Magnification is unaffected by mipmaps or surface size.
        assert_eq!(
            select_scaling_filter_mode(
                TextureFilter::Linear,
                (800, 600),
                (2560.0, 1440.0),
                0,
                true
            ),
            ScalingFilterMode::CatmullRom
        );
    }

    #[test]
    fn clipped_sub_uv_unclipped_and_offscreen() {
        let screen = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1920.0, 1080.0));
        let full = egui::Rect::from_min_max(egui::pos2(100.0, 50.0), egui::pos2(900.0, 650.0));

        let unclipped = compute_clipped_sub_uv(full, screen, 0, false, false).unwrap();
        assert_eq!(unclipped.clipped_rect, full);
        assert_uv_close(unclipped.uv_min, [0.0, 0.0]);
        assert_uv_close(unclipped.uv_max, [1.0, 1.0]);

        let offscreen =
            egui::Rect::from_min_max(egui::pos2(2000.0, 0.0), egui::pos2(2500.0, 500.0));
        assert!(compute_clipped_sub_uv(offscreen, screen, 0, false, false).is_none());
    }

    #[test]
    fn clipped_sub_uv_zoomed_pan_and_flips() {
        let clip = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1000.0, 800.0));
        // 2000x1600 rect panned so the clip covers UV [0.25..0.75] x [0.125..0.625]
        let final_rect =
            egui::Rect::from_min_max(egui::pos2(-500.0, -200.0), egui::pos2(1500.0, 1400.0));

        let normal = compute_clipped_sub_uv(final_rect, clip, 0, false, false).unwrap();
        assert_eq!(normal.clipped_rect, clip);
        assert_uv_close(normal.uv_min, [0.25, 0.125]);
        assert_uv_close(normal.uv_max, [0.75, 0.625]);

        let flip_h = compute_clipped_sub_uv(final_rect, clip, 0, true, false).unwrap();
        assert_uv_close(flip_h.uv_min, [0.25, 0.125]);
        assert_uv_close(flip_h.uv_max, [0.75, 0.625]);

        // Asymmetric pan on X: visible screen X in [0.1..0.4]
        let asym = egui::Rect::from_min_max(egui::pos2(-100.0, 0.0), egui::pos2(900.0, 800.0));
        let asym_clip = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(300.0, 800.0));

        let no_flip = compute_clipped_sub_uv(asym, asym_clip, 0, false, false).unwrap();
        assert_uv_close(no_flip.uv_min, [0.1, 0.0]);
        assert_uv_close(no_flip.uv_max, [0.4, 1.0]);

        let h_flipped = compute_clipped_sub_uv(asym, asym_clip, 0, true, false).unwrap();
        assert_uv_close(h_flipped.uv_min, [0.6, 0.0]);
        assert_uv_close(h_flipped.uv_max, [0.9, 1.0]);

        let v_flipped = compute_clipped_sub_uv(asym, asym_clip, 0, false, true).unwrap();
        assert_uv_close(v_flipped.uv_min, [0.1, 0.0]);
        assert_uv_close(v_flipped.uv_max, [0.4, 1.0]);
    }

    #[test]
    fn clipped_sub_uv_all_rotations_and_corners() {
        // Screen rect is 1000x1000, clipped to sx in [0.2, 0.8], sy in [0.1, 0.6]
        let final_rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1000.0, 1000.0));
        let clip_rect =
            egui::Rect::from_min_max(egui::pos2(200.0, 100.0), egui::pos2(800.0, 600.0));

        // 0°: u = sx in [0.2, 0.8], v = sy in [0.1, 0.6]
        let r0 = compute_clipped_sub_uv(final_rect, clip_rect, 0, false, false).unwrap();
        assert_uv_close(r0.uv_min, [0.2, 0.1]);
        assert_uv_close(r0.uv_max, [0.8, 0.6]);

        // 90° CW: u = sy in [0.1, 0.6], v = 1 - sx in [0.2, 0.8]
        let r90 = compute_clipped_sub_uv(final_rect, clip_rect, 1, false, false).unwrap();
        assert_uv_close(r90.uv_min, [0.1, 0.2]);
        assert_uv_close(r90.uv_max, [0.6, 0.8]);

        // 180°: u = 1 - sx in [0.2, 0.8], v = 1 - sy in [0.4, 0.9]
        let r180 = compute_clipped_sub_uv(final_rect, clip_rect, 2, false, false).unwrap();
        assert_uv_close(r180.uv_min, [0.2, 0.4]);
        assert_uv_close(r180.uv_max, [0.8, 0.9]);

        // 270° CW: u = 1 - sy in [0.4, 0.9], v = sx in [0.2, 0.8]
        let r270 = compute_clipped_sub_uv(final_rect, clip_rect, 3, false, false).unwrap();
        assert_uv_close(r270.uv_min, [0.4, 0.2]);
        assert_uv_close(r270.uv_max, [0.9, 0.8]);

        // Verify shader corner evaluation (`mix(uv_min, uv_max, apply_rotation_and_flip(quad_uv))`)
        // matches direct screen->tex mapping at all 4 corners for every rotation & flip combo.
        for rot in 0..4u8 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let sub =
                        compute_clipped_sub_uv(final_rect, clip_rect, rot, flip_h, flip_v).unwrap();
                    for (qx, sx) in [(0.0f32, 0.2f32), (1.0f32, 0.8f32)] {
                        for (qy, sy) in [(0.0f32, 0.1f32), (1.0f32, 0.6f32)] {
                            let expected =
                                apply_rotation_and_flip_point([sx, sy], rot, flip_h, flip_v);
                            let t = apply_rotation_and_flip_point([qx, qy], rot, flip_h, flip_v);
                            let actual = [
                                sub.uv_min[0] + (sub.uv_max[0] - sub.uv_min[0]) * t[0],
                                sub.uv_min[1] + (sub.uv_max[1] - sub.uv_min[1]) * t[1],
                            ];
                            assert_uv_close(actual, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn exact_rotation_steps_parses_cardinal_angles() {
        assert_eq!(exact_rotation_steps_from_degrees(0.0), Some(0));
        assert_eq!(exact_rotation_steps_from_degrees(360.0), Some(0));
        assert_eq!(exact_rotation_steps_from_degrees(90.0), Some(1));
        assert_eq!(exact_rotation_steps_from_degrees(180.0), Some(2));
        assert_eq!(exact_rotation_steps_from_degrees(-180.0), Some(2));
        assert_eq!(exact_rotation_steps_from_degrees(-90.0), Some(3));
        assert_eq!(exact_rotation_steps_from_degrees(270.0), Some(3));
        assert_eq!(exact_rotation_steps_from_degrees(15.0), None);
        assert_eq!(exact_rotation_steps_from_degrees(f32::NAN), None);
    }

    #[test]
    fn uniform_serialization_matches_wgsl_layout() {
        let u = ScalingUniforms {
            uv_min: [0.25, 0.5],
            uv_max: [0.75, 1.0],
            tex_size: [1920.0, 1080.0],
            dst_size: [960.0, 540.0],
            rotation_steps: 2,
            flip_h: 1,
            flip_v: 0,
            filter_mode: 1,
            tint_alpha: 0.75,
            has_mipmaps: 1,
            _pad0: 0,
            _pad1: 0,
        };
        let bytes = u.to_bytes();
        assert_eq!(bytes.len(), 64);
        assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0.25);
        assert_eq!(f32::from_le_bytes(bytes[12..16].try_into().unwrap()), 1.0);
        assert_eq!(
            f32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            1920.0
        );
        assert_eq!(f32::from_le_bytes(bytes[28..32].try_into().unwrap()), 540.0);
        assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[36..40].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[44..48].try_into().unwrap()), 1);
        assert_eq!(f32::from_le_bytes(bytes[48..52].try_into().unwrap()), 0.75);
        assert_eq!(u32::from_le_bytes(bytes[52..56].try_into().unwrap()), 1);
    }

    #[test]
    fn paint_scaled_image_headless_and_offscreen_safety() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 200.0));
        let mut fallback_triggered = false;

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            // Headless only (render_state = None): the offscreen-clip branch is not exercised.
            fallback_triggered = !paint_scaled_image(
                ui.ctx(),
                ui.painter(),
                None,
                egui::TextureId::Managed(1),
                Some([200, 200]),
                false,
                rect,
                0,
                false,
                false,
                TextureFilter::Linear,
                egui::Color32::WHITE,
            );
        });
        output.textures_delta.clear();

        assert!(fallback_triggered);
    }

    /// Headless `wgpu` render-pass timing (real adapter, `#[ignore]`d): 7968x5320 source at
    /// 1440p/4K, mipmapped ExtremeMinify vs Lanczos3 on a single-mip copy. Elapsed is 110
    /// frames (10 warm-up) / 100, asserts worst trilinear < 6.94 ms (144 Hz budget).
    ///
    /// Run with: `cargo test --release bench_wgpu_scaling_144hz -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a wgpu adapter (headless GPU benchmark)"]
    fn bench_wgpu_scaling_144hz_render_pass() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let mut instance_descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_descriptor.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(instance_descriptor);
        let adapter = runtime
            .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
            .expect("wgpu adapter");
        let info = adapter.get_info();
        println!(
            "wgpu bench adapter: {} backend={:?} device_type={:?}",
            info.name, info.backend, info.device_type
        );
        let limits = wgpu::Limits::default().using_resolution(adapter.limits());
        let (device, queue) = runtime
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("riv scaling bench device"),
                required_limits: limits,
                ..Default::default()
            }))
            .expect("wgpu device");

        let (src_w, src_h) = (7968u32, 5320u32);
        let mip_levels = 32 - src_w.max(src_h).leading_zeros();
        let make_src = |levels: u32, label: &str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: src_w,
                    height: src_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let mip_tex = make_src(mip_levels, "riv bench src mip");
        let flat_tex = make_src(1, "riv bench src flat");
        // Level-0 payload only: mip-tail contents are unspecified (timing only; the sampler
        // runs the same fetch path regardless).
        let payload = vec![0x7fu8; (src_w * src_h * 4) as usize];
        for tex in [&mip_tex, &flat_tex] {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &payload,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(src_w * 4),
                    rows_per_image: Some(src_h),
                },
                wgpu::Extent3d {
                    width: src_w,
                    height: src_h,
                    depth_or_array_layers: 1,
                },
            );
        }
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .expect("poll after upload");

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut resources = ScalingPipelineResources::new(&device, format);

        let run_case = |resources: &mut ScalingPipelineResources,
                        label: &str,
                        tex: &wgpu::Texture,
                        mode: ScalingFilterMode,
                        dst_w: u32,
                        dst_h: u32,
                        id_seed: u64|
         -> f64 {
            let dst = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("riv bench dst"),
                size: wgpu::Extent3d {
                    width: dst_w,
                    height: dst_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = dst.create_view(&wgpu::TextureViewDescriptor::default());
            let tex_id = egui::TextureId::Managed(id_seed);
            let uniforms = ScalingUniforms {
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                tex_size: [src_w as f32, src_h as f32],
                dst_size: [dst_w as f32, dst_h as f32],
                rotation_steps: 0,
                flip_h: 0,
                flip_v: 0,
                filter_mode: mode as u32,
                tint_alpha: 1.0,
                has_mipmaps: u32::from(tex.mip_level_count() > 1),
                _pad0: 0,
                _pad1: 0,
            };
            let offset = resources.push_uniforms(&uniforms);
            resources.ensure_texture_bind_group(&device, tex_id, tex);
            resources.flush_uploads_and_prune(&device, &queue);
            let has_mipmaps = tex.mip_level_count() > 1;
            let tier = ScalingPipelineTier::for_mode(mode, has_mipmaps);
            if tier != ScalingPipelineTier::Fast {
                resources.ensure_heavy_pipeline(&device, tier);
            }
            let pipeline = resources.pipeline_for(tier);
            let bind_group = resources
                .bind_groups
                .peek(&tex_id)
                .expect("bind group")
                .bind_group
                .clone();

            let frames = 100usize;
            let mut last = None;
            let started = std::time::Instant::now();
            for _ in 0..(frames + 10) {
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("riv bench encoder"),
                });
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("riv bench pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &resources.uniform_bind_group, &[offset]);
                    pass.set_bind_group(1, &bind_group, &[]);
                    pass.draw(0..3, 0..1);
                }
                last = Some(queue.submit(Some(encoder.finish())));
            }
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: last,
                    timeout: None,
                })
                .expect("poll bench");
            let ms = started.elapsed().as_secs_f64() * 1000.0 / frames as f64;
            println!(
                "wgpu bench {label} {dst_w}x{dst_h}: {ms:.3} ms/frame ({:.0} FPS)",
                1000.0 / ms
            );
            ms
        };

        let mut worst_new = 0.0f64;
        for (dst_w, dst_h) in [(2560u32, 1440u32), (3840, 2160)] {
            let new_ms = run_case(
                &mut resources,
                "mip-trilinear (new)",
                &mip_tex,
                ScalingFilterMode::ExtremeMinify,
                dst_w,
                dst_h,
                7001,
            );
            let old_ms = run_case(
                &mut resources,
                "lanczos3 (old)",
                &flat_tex,
                ScalingFilterMode::Lanczos3,
                dst_w,
                dst_h,
                7002,
            );
            println!("wgpu bench {dst_w}x{dst_h} summary: old Lanczos3 {old_ms:.3} ms/frame -> new mip {new_ms:.3} ms/frame");
            worst_new = worst_new.max(new_ms);
        }
        assert!(
            worst_new < 6.94,
            "mipmapped scaling {worst_new:.3} ms/frame exceeds the 144 FPS budget (6.94 ms)"
        );
    }

    /// Serializes the tests that touch the process-global `SCALING_HEAVY_WARMUP` slot.
    static WARMUP_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Restores the global warm-up slot on drop so a failed assertion cannot leak state.
    struct ResetHeavyWarmupSlot;

    impl Drop for ResetHeavyWarmupSlot {
        fn drop(&mut self) {
            *SCALING_HEAVY_WARMUP.lock() = None;
        }
    }

    #[test]
    fn take_warm_heavy_pipeline_keeps_pending_warmup_for_other_tier() {
        let _serialized = WARMUP_TEST_LOCK.lock();
        let _reset = ResetHeavyWarmupSlot;

        let pending = Arc::new(ScalingHeavyWarmup::new(ScalingPipelineTier::Lanczos2));
        *SCALING_HEAVY_WARMUP.lock() = Some(Arc::clone(&pending));

        assert!(take_warm_heavy_pipeline(ScalingPipelineTier::Lanczos3).is_none());
        assert!(
            SCALING_HEAVY_WARMUP.lock().is_some(),
            "a Lanczos3 query must leave a pending Lanczos2 warm-up in the slot"
        );

        assert!(take_warm_heavy_pipeline(ScalingPipelineTier::Lanczos2).is_none());
        assert!(
            SCALING_HEAVY_WARMUP.lock().is_some(),
            "a pending Lanczos2 warm-up must stay in the slot until it is ready"
        );
    }

    #[test]
    fn take_warm_heavy_pipeline_clears_ready_warmup_only_for_matching_tier() {
        let _serialized = WARMUP_TEST_LOCK.lock();
        let _reset = ResetHeavyWarmupSlot;

        let ready = Arc::new(ScalingHeavyWarmup::new(ScalingPipelineTier::Lanczos2));
        ready.finished.store(true, Ordering::Release);
        *SCALING_HEAVY_WARMUP.lock() = Some(Arc::clone(&ready));

        assert!(take_warm_heavy_pipeline(ScalingPipelineTier::Lanczos3).is_none());
        assert!(
            SCALING_HEAVY_WARMUP.lock().is_some(),
            "a Lanczos3 query must leave a ready Lanczos2 warm-up in the slot"
        );

        assert!(take_warm_heavy_pipeline(ScalingPipelineTier::Lanczos2).is_none());
        assert!(
            SCALING_HEAVY_WARMUP.lock().is_none(),
            "a ready warm-up whose pipeline is gone must clear the slot"
        );
    }
}
