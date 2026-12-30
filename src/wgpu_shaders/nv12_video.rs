//! GPU NV12 (Y `R8Unorm` + UV `Rg8Unorm`) video shader pipeline and persistent surface cache.

use std::borrow::Cow;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU32, Ordering};

use eframe::{egui, egui_wgpu, epaint, wgpu};
use hashbrown::HashMap;

use crate::config::TextureFilter;
use crate::video_player::{VideoColorMatrix, VideoColorRange, VideoFrame, VideoPixelFormat};
use crate::wgpu_shaders::scaling::{compute_clipped_sub_uv, ClippedSubUv};
use crate::wgpu_shaders::VideoSurfaceKey;

/// Embedded WGSL source for GPU NV12 YUV->RGB conversion and rendering.
pub const NV12_VIDEO_WGSL: &str = include_str!("nv12_video.wgsl");

const UNIFORM_SIZE_BYTES: usize = 64;
const INITIAL_UNIFORM_BUFFER_SLOTS: usize = 32;

/// Key identifying a persistent GPU NV12 surface inside [`Nv12VideoResources`].
pub type Nv12SurfaceKey = VideoSurfaceKey;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nv12FilterMode {
    Linear = 0,
    Nearest = 1,
}

impl From<TextureFilter> for Nv12FilterMode {
    fn from(filter: TextureFilter) -> Self {
        match filter {
            TextureFilter::Nearest => Self::Nearest,
            TextureFilter::Linear => Self::Linear,
        }
    }
}

/// Uniform payload matching `Nv12Uniforms` in `nv12_video.wgsl`: 64 bytes, field order as WGSL.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nv12Uniforms {
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub tex_size: [f32; 2],
    pub dst_size: [f32; 2],
    pub rotation_steps: u32,
    pub flip_h: u32,
    pub flip_v: u32,
    pub matrix: u32,
    pub range: u32,
    pub filter_mode: u32,
    pub tint_alpha: f32,
    pub _pad0: u32,
}

const _: () = assert!(std::mem::size_of::<Nv12Uniforms>() == UNIFORM_SIZE_BYTES);

impl Nv12Uniforms {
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
        out[44..48].copy_from_slice(&self.matrix.to_le_bytes());
        out[48..52].copy_from_slice(&self.range.to_le_bytes());
        out[52..56].copy_from_slice(&self.filter_mode.to_le_bytes());
        out[56..60].copy_from_slice(&self.tint_alpha.to_le_bytes());
        out[60..64].copy_from_slice(&self._pad0.to_le_bytes());
        out
    }
}

fn matrix_to_u32(matrix: VideoColorMatrix) -> u32 {
    match matrix {
        VideoColorMatrix::Bt601 => 0,
        VideoColorMatrix::Bt709 => 1,
        VideoColorMatrix::Bt2020 => 2,
    }
}

fn range_to_u32(range: VideoColorRange) -> u32 {
    match range {
        VideoColorRange::Limited => 0,
        VideoColorRange::Full => 1,
    }
}

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

struct Nv12GpuSurface {
    width: u32,
    height: u32,
    y_texture: wgpu::Texture,
    uv_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    matrix: VideoColorMatrix,
    range: VideoColorRange,
}

/// Persistent NV12 pipeline, uniform staging, and per-key Y+UV surfaces (`CallbackResources`).
pub struct Nv12VideoResources {
    pipeline: wgpu::RenderPipeline,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    uniform_buffer_capacity: u64,
    uniform_bind_group: wgpu::BindGroup,
    uniform_stride: u32,
    staging_data: Vec<u8>,
    needs_upload: bool,
    surfaces: HashMap<Nv12SurfaceKey, Nv12GpuSurface>,
}

impl Nv12VideoResources {
    /// Builds the NV12 pipeline for egui's `target_format` and premultiplied `BlendState`.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("riv_nv12_video_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(NV12_VIDEO_WGSL)),
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("riv_nv12_uniform_bgl"),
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
                label: Some("riv_nv12_texture_bgl"),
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
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("riv_nv12_pipeline_layout"),
            bind_group_layouts: &[
                Some(&uniform_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let fragment_entry = if target_format.is_srgb() {
            "fs_main_linear"
        } else {
            "fs_main_gamma"
        };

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

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("riv_nv12_video_pipeline"),
            layout: Some(&pipeline_layout),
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
        });

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("riv_nv12_linear_sampler"),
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
            uniform_bind_group_layout,
            texture_bind_group_layout,
            linear_sampler,
            uniform_buffer,
            uniform_buffer_capacity,
            uniform_bind_group,
            uniform_stride,
            staging_data: Vec::with_capacity((uniform_stride as usize) * 8),
            needs_upload: false,
            surfaces: HashMap::new(),
        }
    }

    fn create_uniform_buffer_and_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        capacity: u64,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("riv_nv12_uniform_buffer"),
            size: capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("riv_nv12_uniform_bind_group"),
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

    fn ensure_surface(
        &mut self,
        device: &wgpu::Device,
        key: Nv12SurfaceKey,
        width: u32,
        height: u32,
        matrix: VideoColorMatrix,
        range: VideoColorRange,
    ) -> &mut Nv12GpuSurface {
        let needs_alloc = self
            .surfaces
            .get(&key)
            .is_none_or(|surface| surface.width != width || surface.height != height);

        if needs_alloc {
            let y_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("riv_nv12_y_plane"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let uv_w = width.div_ceil(2);
            let uv_h = height.div_ceil(2);
            let uv_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("riv_nv12_uv_plane"),
                size: wgpu::Extent3d {
                    width: uv_w,
                    height: uv_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rg8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });

            let y_view = y_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let uv_view = uv_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("riv_nv12_texture_bind_group"),
                layout: &self.texture_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&y_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&uv_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                ],
            });

            self.surfaces.insert(
                key,
                Nv12GpuSurface {
                    width,
                    height,
                    y_texture,
                    uv_texture,
                    bind_group,
                    matrix,
                    range,
                },
            );
        }

        let surface = self.surfaces.get_mut(&key).expect("surface inserted above");
        surface.matrix = matrix;
        surface.range = range;
        surface
    }

    fn push_uniforms(&mut self, uniforms: &Nv12Uniforms) -> u32 {
        let offset = self.staging_data.len() as u32;
        let stride = self.uniform_stride as usize;
        self.staging_data.resize(offset as usize + stride, 0);
        let bytes = uniforms.to_bytes();
        self.staging_data[offset as usize..offset as usize + UNIFORM_SIZE_BYTES]
            .copy_from_slice(&bytes);
        self.needs_upload = true;
        offset
    }

    fn flush_uploads(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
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
    }
}

/// Registers [`Nv12VideoResources`] in `render_state.renderer`'s `callback_resources` (used
/// by `--probe-gpu-play`; the app inserts the same resources lazily in upload/prepare).
pub fn register_nv12_video_resources(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if !renderer.callback_resources.contains::<Nv12VideoResources>() {
        let resources = Nv12VideoResources::new(&render_state.device, render_state.target_format);
        renderer.callback_resources.insert(resources);
    }
}

/// Uploads an NV12 [`VideoFrame`] directly into the persistent `(Y, UV)` GPU textures for `key`,
/// reallocating textures only when `(width, height)` changes.
pub fn upload_nv12_frame(
    render_state: &egui_wgpu::RenderState,
    key: Nv12SurfaceKey,
    frame: &VideoFrame,
) -> bool {
    let VideoPixelFormat::Nv12 {
        y_stride,
        uv_offset,
        uv_stride,
        matrix,
        range,
    } = &frame.pixel_format
    else {
        return false;
    };
    let (y_stride, uv_offset, uv_stride, matrix, range) =
        (*y_stride, *uv_offset, *uv_stride, *matrix, *range);

    if !frame.has_valid_pixels() {
        return false;
    }

    let max_dim = render_state.device.limits().max_texture_dimension_2d;
    if frame.width > max_dim || frame.height > max_dim {
        return false;
    }

    let uv_w = frame.width.div_ceil(2);
    let uv_h = frame.height.div_ceil(2);
    // `has_valid_pixels` already checked dims > 0 and that both last-row end offsets fit.
    let y_min_bytes = (frame.height as usize - 1) * y_stride as usize + frame.width as usize;
    let uv_row_bytes = uv_w as usize * 2;
    let uv_min_bytes = (uv_h as usize - 1) * uv_stride as usize + uv_row_bytes;

    let mut renderer = render_state.renderer.write();
    if !renderer.callback_resources.contains::<Nv12VideoResources>() {
        let resources = Nv12VideoResources::new(&render_state.device, render_state.target_format);
        renderer.callback_resources.insert(resources);
    }

    let Some(resources) = renderer.callback_resources.get_mut::<Nv12VideoResources>() else {
        return false;
    };

    let surface = resources.ensure_surface(
        &render_state.device,
        key,
        frame.width,
        frame.height,
        matrix,
        range,
    );

    render_state.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &surface.y_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &frame.pixels[..y_min_bytes],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(y_stride),
            rows_per_image: Some(frame.height),
        },
        wgpu::Extent3d {
            width: frame.width,
            height: frame.height,
            depth_or_array_layers: 1,
        },
    );

    render_state.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &surface.uv_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &frame.pixels[uv_offset..uv_offset + uv_min_bytes],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(uv_stride),
            rows_per_image: Some(uv_h),
        },
        wgpu::Extent3d {
            width: uv_w,
            height: uv_h,
            depth_or_array_layers: 1,
        },
    );

    true
}

/// Drops the cached Y/UV textures and bind group for `key`; a later upload reallocates.
pub fn remove_nv12_surface(render_state: &egui_wgpu::RenderState, key: Nv12SurfaceKey) {
    let mut renderer = render_state.renderer.write();
    if let Some(resources) = renderer.callback_resources.get_mut::<Nv12VideoResources>() {
        resources.surfaces.remove(&key);
    }
}

/// Drops every `Manga(_)` surface (both kinds); all non-manga keys survive.
pub fn clear_manga_nv12_surfaces(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if let Some(resources) = renderer.callback_resources.get_mut::<Nv12VideoResources>() {
        resources
            .surfaces
            .retain(|key, _| !matches!(key, Nv12SurfaceKey::Manga(_)));
    }
}

/// Drops every cached NV12 GPU surface (used on shutdown).
pub fn clear_all_nv12_surfaces(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if let Some(resources) = renderer.callback_resources.get_mut::<Nv12VideoResources>() {
        resources.surfaces.clear();
    }
}

/// Moves the `from` surface to `to` without CPU readback or texture reallocation (any
/// existing surface at `to` is replaced). `from == to` -> `true`; absent `from` -> `false`.
pub fn move_nv12_surface(
    render_state: &egui_wgpu::RenderState,
    from: Nv12SurfaceKey,
    to: Nv12SurfaceKey,
) -> bool {
    if from == to {
        return true;
    }
    let mut renderer = render_state.renderer.write();
    let Some(resources) = renderer.callback_resources.get_mut::<Nv12VideoResources>() else {
        return false;
    };
    let Some(surface) = resources.surfaces.remove(&from) else {
        return false;
    };
    resources.surfaces.insert(to, surface);
    true
}

struct Nv12PaintCallback {
    key: Nv12SurfaceKey,
    tex_size: (u32, u32),
    matrix: VideoColorMatrix,
    range: VideoColorRange,
    final_rect: egui::Rect,
    clipped_sub_uv: ClippedSubUv,
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
    filter_mode: Nv12FilterMode,
    tint_alpha: f32,
    target_format: wgpu::TextureFormat,
    uniform_offset: AtomicU32,
}

impl egui_wgpu::CallbackTrait for Nv12PaintCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if !callback_resources.contains::<Nv12VideoResources>() {
            callback_resources.insert(Nv12VideoResources::new(device, self.target_format));
        }
        let resources = callback_resources
            .get_mut::<Nv12VideoResources>()
            .expect("Nv12VideoResources inserted above");

        let ppp = screen_descriptor.pixels_per_point.max(0.01);
        let dst_size_px = (
            (self.final_rect.width() * ppp).max(1.0),
            (self.final_rect.height() * ppp).max(1.0),
        );

        let uniforms = Nv12Uniforms {
            uv_min: self.clipped_sub_uv.uv_min,
            uv_max: self.clipped_sub_uv.uv_max,
            tex_size: [self.tex_size.0.max(1) as f32, self.tex_size.1.max(1) as f32],
            dst_size: [dst_size_px.0, dst_size_px.1],
            rotation_steps: u32::from(self.rotation_steps & 3),
            flip_h: u32::from(self.flip_h),
            flip_v: u32::from(self.flip_v),
            matrix: matrix_to_u32(self.matrix),
            range: range_to_u32(self.range),
            filter_mode: self.filter_mode as u32,
            tint_alpha: self.tint_alpha.clamp(0.0, 1.0),
            _pad0: 0,
        };

        let offset = resources.push_uniforms(&uniforms);
        self.uniform_offset.store(offset, Ordering::Relaxed);
        Vec::new()
    }

    fn finish_prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(resources) = callback_resources.get_mut::<Nv12VideoResources>() {
            resources.flush_uploads(device, queue);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: epaint::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(resources) = callback_resources.get::<Nv12VideoResources>() else {
            return;
        };
        let Some(surface) = resources.surfaces.get(&self.key) else {
            return;
        };

        let offset = self.uniform_offset.load(Ordering::Relaxed);
        render_pass.set_pipeline(&resources.pipeline);
        render_pass.set_bind_group(0, &resources.uniform_bind_group, &[offset]);
        render_pass.set_bind_group(1, &surface.bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

/// Paints the cached NV12 surface at `key` via `nv12_video.wgsl` (YUV->RGB).
///
/// `true` when handled: callback queued, clipped offscreen, non-positive `final_rect`.
/// `false` for CPU fallback: headless, missing surface, non-uniform tint, non-positive `clip_rect`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_nv12_video(
    ctx: &egui::Context,
    painter: &egui::Painter,
    render_state: Option<&egui_wgpu::RenderState>,
    key: Nv12SurfaceKey,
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

    let surface_info = {
        let renderer = render_state.renderer.read();
        renderer
            .callback_resources
            .get::<Nv12VideoResources>()
            .and_then(|res| {
                res.surfaces
                    .get(&key)
                    .map(|s| (s.width, s.height, s.matrix, s.range))
            })
    };

    let Some((tex_w, tex_h, matrix, range)) = surface_info else {
        return false;
    };

    if tex_w == 0 || tex_h == 0 {
        return false;
    }

    let callback = egui_wgpu::Callback::new_paint_callback(
        clipped_sub_uv.clipped_rect,
        Nv12PaintCallback {
            key,
            tex_size: (tex_w, tex_h),
            matrix,
            range,
            final_rect,
            clipped_sub_uv,
            rotation_steps: rotation_steps & 3,
            flip_h,
            flip_v,
            filter_mode: Nv12FilterMode::from(texture_filter),
            tint_alpha: f32::from(tint.a()) / 255.0,
            target_format: render_state.target_format,
            uniform_offset: AtomicU32::new(0),
        },
    );

    painter.add(egui::Shape::Callback(callback));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgsl_shader_parses_and_validates_with_naga() {
        let module = wgpu::naga::front::wgsl::parse_str(NV12_VIDEO_WGSL)
            .expect("nv12_video.wgsl must parse cleanly with Naga WGSL frontend");
        let mut validator = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        );
        let info = validator
            .validate(&module)
            .expect("nv12_video.wgsl must pass Naga full validation");

        let entry_names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|ep| ep.name.as_str())
            .collect();
        assert_eq!(module.entry_points.len(), 3);
        assert!(entry_names.contains(&"vs_main"));
        assert!(entry_names.contains(&"fs_main_gamma"));
        assert!(entry_names.contains(&"fs_main_linear"));
        assert!(!info.get_entry_point(1).sampling_set.is_empty());
        assert!(!info.get_entry_point(2).sampling_set.is_empty());
    }

    #[test]
    fn uniform_serialization_matches_wgsl_layout() {
        let u = Nv12Uniforms {
            uv_min: [0.125, 0.25],
            uv_max: [0.875, 0.75],
            tex_size: [1920.0, 1080.0],
            dst_size: [1280.0, 720.0],
            rotation_steps: 1,
            flip_h: 1,
            flip_v: 0,
            matrix: matrix_to_u32(VideoColorMatrix::Bt2020),
            range: range_to_u32(VideoColorRange::Full),
            filter_mode: Nv12FilterMode::Nearest as u32,
            tint_alpha: 0.5,
            _pad0: 0,
        };
        let bytes = u.to_bytes();
        assert_eq!(bytes.len(), 64);
        assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0.125);
        assert_eq!(f32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0.875);
        assert_eq!(
            f32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            1920.0
        );
        assert_eq!(f32::from_le_bytes(bytes[28..32].try_into().unwrap()), 720.0);
        assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[36..40].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[44..48].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[48..52].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[52..56].try_into().unwrap()), 1);
        assert_eq!(f32::from_le_bytes(bytes[56..60].try_into().unwrap()), 0.5);
    }

    #[test]
    fn paint_nv12_video_headless_and_offscreen_safety() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(640.0, 360.0));
        let mut fallback_triggered = false;

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            fallback_triggered = !paint_nv12_video(
                ui.ctx(),
                ui.painter(),
                None,
                Nv12SurfaceKey::Solo,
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
}
