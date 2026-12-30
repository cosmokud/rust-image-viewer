//! Zero-copy D3D12 / D3D11 shared GPU texture renderer for `wgpu 30.0.2` (DX12 backend).

use std::borrow::Cow;
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use eframe::{egui, egui_wgpu, epaint, wgpu};
use hashbrown::HashMap;

use crate::config::TextureFilter;
use crate::video_player::{SharedGpuVideoFrame, VideoFrame, VideoPixelFormat};
use crate::wgpu_shaders::scaling::{compute_clipped_sub_uv, ClippedSubUv};
use crate::wgpu_shaders::VideoSurfaceKey;

/// Embedded WGSL source for zero-copy shared BGRA GPU video rendering.
pub const D3D_VIDEO_WGSL: &str = include_str!("d3d_video.wgsl");

const UNIFORM_SIZE_BYTES: usize = 64;
const INITIAL_UNIFORM_BUFFER_SLOTS: usize = 32;
const MAX_CACHED_HANDLES_PER_SURFACE: usize = 16;
/// VRAM one surface may keep pinned in cached frame textures.
///
/// Each cached handle references a decoder-pool buffer, keeping it resident until evicted:
/// ~127 MiB for sixteen 1080p frames (7.9 MiB each), ~506 MiB for sixteen 4K UHD frames
/// (31.6 MiB each; a paused 4K clip was observed holding ~16 via `--probe-gpu-play`). The
/// byte ceiling stops one large frame buying the same count; the count ceiling bounds small ones.
const MAX_CACHED_HANDLE_BYTES: usize = 192 * 1024 * 1024;
/// Frames kept alive per surface so the decoder pool cannot recycle a buffer whose NT-handle
/// texture the GPU may still be sampling.
const INFLIGHT_SAMPLE_RING_LEN: usize = 3;
/// One frame texture's footprint in bytes (BGRA).
fn handle_bytes(width: u32, height: u32) -> usize {
    (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4)
}

/// Whether caching one more handle of `new_bytes` breaks either ceiling.
fn cache_over_budget(cached_count: usize, cached_bytes: usize, new_bytes: usize) -> bool {
    cached_count >= MAX_CACHED_HANDLES_PER_SURFACE
        || cached_bytes.saturating_add(new_bytes) > MAX_CACHED_HANDLE_BYTES
}

/// Key identifying a persistent D3D zero-copy video surface inside [`D3dVideoResources`].
pub type D3dSurfaceKey = VideoSurfaceKey;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum D3dFilterMode {
    Linear = 0,
    Nearest = 1,
}

impl From<TextureFilter> for D3dFilterMode {
    fn from(filter: TextureFilter) -> Self {
        match filter {
            TextureFilter::Nearest => Self::Nearest,
            TextureFilter::Linear => Self::Linear,
        }
    }
}

/// Uniform payload matching `D3dVideoUniforms` in `d3d_video.wgsl`: 64 bytes, WGSL field order.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct D3dVideoUniforms {
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub tex_size: [f32; 2],
    pub dst_size: [f32; 2],
    pub rotation_steps: u32,
    pub flip_h: u32,
    pub flip_v: u32,
    pub filter_mode: u32,
    pub tint_alpha: f32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub _pad2: u32,
}

const _: () = assert!(std::mem::size_of::<D3dVideoUniforms>() == UNIFORM_SIZE_BYTES);

impl D3dVideoUniforms {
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
        out[52..56].copy_from_slice(&self._pad0.to_le_bytes());
        out[56..60].copy_from_slice(&self._pad1.to_le_bytes());
        out[60..64].copy_from_slice(&self._pad2.to_le_bytes());
        out
    }
}

/// Returns `true` when `render_state` is backed by `wgpu`'s DX12 HAL on Windows.
pub fn is_wgpu_dx12_backend(render_state: &egui_wgpu::RenderState) -> bool {
    #[cfg(target_os = "windows")]
    {
        // SAFETY: `as_hal` only downcasts the device to the DX12 HAL (None on any other
        // backend); the guard is tested with `is_some()` and dropped immediately without
        // being dereferenced or retained, and the wgpu device outlives the call.
        unsafe { render_state.device.as_hal::<wgpu::hal::api::Dx12>() }.is_some()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = render_state;
        false
    }
}

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CachedHandleKey {
    nt_handle: usize,
    subresource_index: u32,
    content_width: u32,
    content_height: u32,
}

struct CachedD3dHandle {
    memory_ptr: usize,
    backing_width: u32,
    backing_height: u32,
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    last_used_seq: u64,
}

struct D3dGpuSurface {
    content_width: u32,
    content_height: u32,
    active_handle: Option<CachedHandleKey>,
    cached_handles: HashMap<CachedHandleKey, CachedD3dHandle>,
    inflight_frames: VecDeque<Arc<SharedGpuVideoFrame>>,
    use_seq: u64,
}

impl D3dGpuSurface {
    fn new(content_width: u32, content_height: u32) -> Self {
        Self {
            content_width,
            content_height,
            active_handle: None,
            cached_handles: HashMap::new(),
            inflight_frames: VecDeque::with_capacity(INFLIGHT_SAMPLE_RING_LEN),
            use_seq: 0,
        }
    }

    fn reset(&mut self, content_width: u32, content_height: u32) {
        self.content_width = content_width;
        self.content_height = content_height;
        self.active_handle = None;
        self.cached_handles.clear();
        self.inflight_frames.clear();
    }

    /// VRAM the cached handles keep pinned, in bytes.
    fn cached_handle_bytes(&self) -> usize {
        self.cached_handles
            .values()
            .map(|entry| handle_bytes(entry.backing_width, entry.backing_height))
            .sum()
    }
}

/// Persistent zero-copy D3D pipeline, uniform staging, and per-key shared-handle caches.
pub struct D3dVideoResources {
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
    surfaces: HashMap<VideoSurfaceKey, D3dGpuSurface>,
}

impl D3dVideoResources {
    /// Builds the zero-copy D3D pipeline for egui's `target_format` and premultiplied `BlendState`.
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("riv_d3d_video_shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(D3D_VIDEO_WGSL)),
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("riv_d3d_video_uniform_bgl"),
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
                label: Some("riv_d3d_video_texture_bgl"),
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
            label: Some("riv_d3d_video_pipeline_layout"),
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
            label: Some("riv_d3d_video_pipeline"),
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
            label: Some("riv_d3d_video_linear_sampler"),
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
            label: Some("riv_d3d_video_uniform_buffer"),
            size: capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("riv_d3d_video_uniform_bind_group"),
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

    fn push_uniforms(&mut self, uniforms: &D3dVideoUniforms) -> u32 {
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

#[cfg(target_os = "windows")]
fn import_shared_nt_handle_texture(
    device: &wgpu::Device,
    shared: &SharedGpuVideoFrame,
    max_dim: u32,
) -> Option<(wgpu::Texture, wgpu::TextureView, u32, u32)> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D12::{
        ID3D12Resource, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM,
    };

    if shared.nt_handle == 0 || shared.width == 0 || shared.height == 0 {
        return None;
    }

    // SAFETY: every raw DX12 call targets the live device behind `device`:
    // - `as_hal` downcasts to the DX12 HAL (`?` returns None on any other backend) and keeps
    //   the hal device borrowed for this whole block.
    // - `shared.nt_handle` is a non-zero GStreamer-owned NT handle kept alive by
    //   `shared.sample`; `OpenSharedHandle` only borrows it (never closed here) and returns an
    //   owned `ID3D12Resource` whose desc is validated before wrapping.
    // - `texture_from_raw` + `create_texture_from_hal` use the same raw device and a descriptor
    //   matching the D3D12 desc (extent, mip count, sample count 1, Bgra8Unorm for UNORM or
    //   TYPELESS). The shared texture is initialized by GStreamer (sync'd before frame
    //   extraction); `UNINITIALIZED` maps to COMMON (shared NT textures enter DX12 in COMMON)
    //   and `create_texture_from_hal` uses `TextureClearMode::None` (no clear needed).
    unsafe {
        let hal_dev = device.as_hal::<wgpu::hal::api::Dx12>()?;
        let mut resource: Option<ID3D12Resource> = None;
        hal_dev
            .raw_device()
            .OpenSharedHandle(
                HANDLE(shared.nt_handle as *mut std::ffi::c_void),
                &mut resource,
            )
            .ok()?;
        let resource = resource?;
        let raw_desc = resource.GetDesc();
        if raw_desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || raw_desc
                .Flags
                .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
            || (raw_desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                && raw_desc.Format != DXGI_FORMAT_B8G8R8A8_TYPELESS)
        {
            return None;
        }

        let backing_width = u32::try_from(raw_desc.Width).ok()?;
        let backing_height = raw_desc.Height;
        let array_layers = u32::from(raw_desc.DepthOrArraySize).max(1);
        if backing_width < shared.width
            || backing_height < shared.height
            || backing_width > max_dim
            || backing_height > max_dim
            || shared.subresource_index >= array_layers
        {
            return None;
        }

        let mip_level_count = u32::from(raw_desc.MipLevels).max(1);
        let sample_count = raw_desc.SampleDesc.Count.max(1);
        if sample_count != 1 {
            return None;
        }

        let extent = wgpu::Extent3d {
            width: backing_width,
            height: backing_height,
            depth_or_array_layers: array_layers,
        };
        let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
            resource,
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureDimension::D2,
            extent,
            mip_level_count,
            sample_count,
        );
        let texture = device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
            hal_tex,
            &wgpu::TextureDescriptor {
                label: Some("riv_d3d_shared_video_tex"),
                size: extent,
                mip_level_count,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::TextureUses::UNINITIALIZED,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("riv_d3d_shared_video_view"),
            format: Some(wgpu::TextureFormat::Bgra8Unorm),
            dimension: Some(wgpu::TextureViewDimension::D2),
            aspect: wgpu::TextureAspect::All,
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: shared.subresource_index,
            array_layer_count: Some(1),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
        });
        Some((texture, view, backing_width, backing_height))
    }
}

#[cfg(not(target_os = "windows"))]
fn import_shared_nt_handle_texture(
    _device: &wgpu::Device,
    _shared: &SharedGpuVideoFrame,
    _max_dim: u32,
) -> Option<(wgpu::Texture, wgpu::TextureView, u32, u32)> {
    None
}

/// Registers [`D3dVideoResources`] in `render_state.renderer`'s `callback_resources` (used by
/// `--probe-gpu-play`; the app inserts the same resources lazily in upload/prepare).
pub fn register_d3d_video_resources(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if !renderer.callback_resources.contains::<D3dVideoResources>() {
        let resources = D3dVideoResources::new(&render_state.device, render_state.target_format);
        renderer.callback_resources.insert(resources);
    }
}

/// Imports and caches a zero-copy D3D12/D3D11 shared [`VideoFrame`] for `key`. A hit needs
/// the same `(nt_handle, subresource_index, content_width, content_height)` plus the first
/// GstMemory pointer (`memory_ptr`), skipping `OpenSharedHandle`. Early rejections leave
/// surfaces untouched; an import failure removes `key`'s surface. `false` => CPU RGBA path.
pub fn upload_d3d_video_frame(
    render_state: &egui_wgpu::RenderState,
    key: D3dSurfaceKey,
    frame: &VideoFrame,
) -> bool {
    let VideoPixelFormat::SharedGpu(ref shared) = frame.pixel_format else {
        return false;
    };
    if !frame.has_valid_pixels() || !is_wgpu_dx12_backend(render_state) {
        return false;
    }

    let max_dim = render_state.device.limits().max_texture_dimension_2d;
    if frame.width > max_dim || frame.height > max_dim {
        return false;
    }

    // First GstMemory data pointer: catches a pool recycling the same handle for a new buffer.
    let memory_ptr = shared
        .sample
        .buffer()
        .filter(|buf| buf.n_memory() > 0)
        .map_or(0, |buf| buf.peek_memory(0).as_ptr() as usize);

    let mut renderer = render_state.renderer.write();
    if !renderer.callback_resources.contains::<D3dVideoResources>() {
        let resources = D3dVideoResources::new(&render_state.device, render_state.target_format);
        renderer.callback_resources.insert(resources);
    }

    let Some(resources) = renderer.callback_resources.get_mut::<D3dVideoResources>() else {
        return false;
    };

    let surface = resources
        .surfaces
        .entry(key)
        .or_insert_with(|| D3dGpuSurface::new(frame.width, frame.height));

    if surface.content_width != frame.width || surface.content_height != frame.height {
        surface.reset(frame.width, frame.height);
    }

    let handle_key = CachedHandleKey {
        nt_handle: shared.nt_handle,
        subresource_index: shared.subresource_index,
        content_width: frame.width,
        content_height: frame.height,
    };

    surface.use_seq = surface.use_seq.saturating_add(1);
    let seq = surface.use_seq;

    let cache_hit = surface
        .cached_handles
        .get_mut(&handle_key)
        .is_some_and(|entry| {
            if entry.memory_ptr == memory_ptr {
                entry.last_used_seq = seq;
                true
            } else {
                false
            }
        });

    if !cache_hit {
        let Some((texture, view, backing_width, backing_height)) =
            import_shared_nt_handle_texture(&render_state.device, shared, max_dim)
        else {
            resources.surfaces.remove(&key);
            return false;
        };

        let bind_group = render_state
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("riv_d3d_video_texture_bind_group"),
                layout: &resources.texture_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&resources.linear_sampler),
                    },
                ],
            });

        // Evict down to both ceilings, oldest use first. The active handle and the one being
        // inserted are never candidates, so a single-frame cache always survives.
        let new_bytes = handle_bytes(backing_width, backing_height);
        while cache_over_budget(
            surface.cached_handles.len(),
            surface.cached_handle_bytes(),
            new_bytes,
        ) {
            let Some(evict_key) = surface
                .cached_handles
                .iter()
                .filter(|&(k, _)| Some(*k) != surface.active_handle && *k != handle_key)
                .min_by_key(|(_, v)| v.last_used_seq)
                .map(|(k, _)| *k)
            else {
                break;
            };
            surface.cached_handles.remove(&evict_key);
        }

        surface.cached_handles.insert(
            handle_key,
            CachedD3dHandle {
                memory_ptr,
                backing_width,
                backing_height,
                _texture: texture,
                bind_group,
                last_used_seq: seq,
            },
        );
    }

    surface.active_handle = Some(handle_key);
    surface.inflight_frames.push_back(Arc::clone(shared));
    while surface.inflight_frames.len() > INFLIGHT_SAMPLE_RING_LEN {
        surface.inflight_frames.pop_front();
    }

    true
}

/// Drops the cached shared-texture handles and sample references for `key`.
pub fn remove_d3d_surface(render_state: &egui_wgpu::RenderState, key: D3dSurfaceKey) {
    let mut renderer = render_state.renderer.write();
    if let Some(resources) = renderer.callback_resources.get_mut::<D3dVideoResources>() {
        resources.surfaces.remove(&key);
    }
}

/// Drops every `Manga(_)` surface (both kinds); all non-manga keys survive.
pub fn clear_manga_d3d_surfaces(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if let Some(resources) = renderer.callback_resources.get_mut::<D3dVideoResources>() {
        resources
            .surfaces
            .retain(|key, _| !matches!(key, D3dSurfaceKey::Manga(_)));
    }
}

/// Drops every cached zero-copy D3D video surface (used on shutdown).
pub fn clear_all_d3d_surfaces(render_state: &egui_wgpu::RenderState) {
    let mut renderer = render_state.renderer.write();
    if let Some(resources) = renderer.callback_resources.get_mut::<D3dVideoResources>() {
        resources.surfaces.clear();
    }
}

/// Moves the `from` surface to `to` without reopening handles (cached handles move with it,
/// any existing surface at `to` is replaced). `from == to` -> `true`; absent `from` -> `false`.
pub fn move_d3d_surface(
    render_state: &egui_wgpu::RenderState,
    from: D3dSurfaceKey,
    to: D3dSurfaceKey,
) -> bool {
    if from == to {
        return true;
    }
    let mut renderer = render_state.renderer.write();
    let Some(resources) = renderer.callback_resources.get_mut::<D3dVideoResources>() else {
        return false;
    };
    let Some(surface) = resources.surfaces.remove(&from) else {
        return false;
    };
    resources.surfaces.insert(to, surface);
    true
}

struct D3dPaintCallback {
    key: D3dSurfaceKey,
    tex_size: (u32, u32),
    final_rect: egui::Rect,
    clipped_sub_uv: ClippedSubUv,
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
    filter_mode: D3dFilterMode,
    tint_alpha: f32,
    target_format: wgpu::TextureFormat,
    uniform_offset: AtomicU32,
}

impl egui_wgpu::CallbackTrait for D3dPaintCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if !callback_resources.contains::<D3dVideoResources>() {
            callback_resources.insert(D3dVideoResources::new(device, self.target_format));
        }
        let resources = callback_resources
            .get_mut::<D3dVideoResources>()
            .expect("D3dVideoResources inserted above");

        let ppp = screen_descriptor.pixels_per_point.max(0.01);
        let dst_size_px = (
            (self.final_rect.width() * ppp).max(1.0),
            (self.final_rect.height() * ppp).max(1.0),
        );

        let uniforms = D3dVideoUniforms {
            uv_min: self.clipped_sub_uv.uv_min,
            uv_max: self.clipped_sub_uv.uv_max,
            tex_size: [self.tex_size.0.max(1) as f32, self.tex_size.1.max(1) as f32],
            dst_size: [dst_size_px.0, dst_size_px.1],
            rotation_steps: u32::from(self.rotation_steps & 3),
            flip_h: u32::from(self.flip_h),
            flip_v: u32::from(self.flip_v),
            filter_mode: self.filter_mode as u32,
            tint_alpha: self.tint_alpha.clamp(0.0, 1.0),
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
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
        // Called per callback after all `prepare`s; `flush_uploads` no-ops once it has run.
        if let Some(resources) = callback_resources.get_mut::<D3dVideoResources>() {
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
        let Some(resources) = callback_resources.get::<D3dVideoResources>() else {
            return;
        };
        let Some(surface) = resources.surfaces.get(&self.key) else {
            return;
        };
        let Some(active_key) = surface.active_handle else {
            return;
        };
        let Some(handle) = surface.cached_handles.get(&active_key) else {
            return;
        };

        let offset = self.uniform_offset.load(Ordering::Relaxed);
        render_pass.set_pipeline(&resources.pipeline);
        render_pass.set_bind_group(0, &resources.uniform_bind_group, &[offset]);
        render_pass.set_bind_group(1, &handle.bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

/// Paints the cached zero-copy D3D surface at `key` via `d3d_video.wgsl`.
///
/// `true` when handled: callback queued, clipped offscreen, or non-positive `final_rect`.
/// `false` for CPU fallback: headless, non-DX12, missing surface/handle, non-uniform RGB tint,
/// or non-positive `clip_rect`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_d3d_video(
    ctx: &egui::Context,
    painter: &egui::Painter,
    render_state: Option<&egui_wgpu::RenderState>,
    key: D3dSurfaceKey,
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

    if !is_wgpu_dx12_backend(render_state) {
        return false;
    }

    if !(tint.r() == tint.a() && tint.g() == tint.a() && tint.b() == tint.a()) {
        return false;
    }

    let clip_rect = painter.clip_rect().intersect(ctx.content_rect());
    let Some(mut clipped_sub_uv) =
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
            .get::<D3dVideoResources>()
            .and_then(|res| {
                let surface = res.surfaces.get(&key)?;
                let active_key = surface.active_handle?;
                let handle = surface.cached_handles.get(&active_key)?;
                Some((
                    surface.content_width,
                    surface.content_height,
                    handle.backing_width,
                    handle.backing_height,
                ))
            })
    };

    let Some((content_w, content_h, backing_w, backing_h)) = surface_info else {
        return false;
    };

    if content_w == 0 || content_h == 0 || backing_w == 0 || backing_h == 0 {
        return false;
    }

    // Backing texture may exceed content dims (import enforces backing >= content): rescale UVs.
    let uv_scale_x = (content_w as f32 / backing_w as f32).clamp(0.0, 1.0);
    let uv_scale_y = (content_h as f32 / backing_h as f32).clamp(0.0, 1.0);
    clipped_sub_uv.uv_min[0] *= uv_scale_x;
    clipped_sub_uv.uv_min[1] *= uv_scale_y;
    clipped_sub_uv.uv_max[0] *= uv_scale_x;
    clipped_sub_uv.uv_max[1] *= uv_scale_y;

    let callback = egui_wgpu::Callback::new_paint_callback(
        clipped_sub_uv.clipped_rect,
        D3dPaintCallback {
            key,
            tex_size: (content_w, content_h),
            final_rect,
            clipped_sub_uv,
            rotation_steps: rotation_steps & 3,
            flip_h,
            flip_v,
            filter_mode: D3dFilterMode::from(texture_filter),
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
        let module = wgpu::naga::front::wgsl::parse_str(D3D_VIDEO_WGSL)
            .expect("d3d_video.wgsl must parse cleanly with Naga WGSL frontend");
        let mut validator = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        );
        let info = validator
            .validate(&module)
            .expect("d3d_video.wgsl must pass Naga full validation");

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
    fn handle_cache_evicts_by_bytes_before_count() {
        let uhd = handle_bytes(3840, 2160);
        let fhd = handle_bytes(1920, 1080);

        // One 4K frame fits; six fit, a seventh pushes past the 192 MiB ceiling.
        assert!(!cache_over_budget(0, 0, uhd));
        assert!(!cache_over_budget(5, uhd * 5, uhd));
        assert!(cache_over_budget(6, uhd * 6, uhd));

        // The count ceiling is what bounds a small stream.
        assert!(!cache_over_budget(15, fhd * 15, fhd));
        assert!(cache_over_budget(16, fhd * 16, fhd));
    }

    #[test]
    fn uniform_serialization_matches_wgsl_layout() {
        let u = D3dVideoUniforms {
            uv_min: [0.125, 0.25],
            uv_max: [0.875, 0.75],
            tex_size: [1920.0, 1080.0],
            dst_size: [960.0, 540.0],
            rotation_steps: 2,
            flip_h: 1,
            flip_v: 0,
            filter_mode: D3dFilterMode::Nearest as u32,
            tint_alpha: 0.5,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        let bytes = u.to_bytes();
        assert_eq!(bytes.len(), 64);
        assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0.125);
        assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0.25);
        assert_eq!(f32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0.875);
        assert_eq!(f32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0.75);
        assert_eq!(
            f32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            1920.0
        );
        assert_eq!(
            f32::from_le_bytes(bytes[20..24].try_into().unwrap()),
            1080.0
        );
        assert_eq!(f32::from_le_bytes(bytes[24..28].try_into().unwrap()), 960.0);
        assert_eq!(f32::from_le_bytes(bytes[28..32].try_into().unwrap()), 540.0);
        assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[36..40].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[44..48].try_into().unwrap()), 1);
        assert_eq!(f32::from_le_bytes(bytes[48..52].try_into().unwrap()), 0.5);
    }

    #[test]
    fn paint_d3d_video_headless_and_non_dx12_safety() {
        let ctx = egui::Context::default();
        let mut fallback_triggered = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            fallback_triggered = !paint_d3d_video(
                ui.ctx(),
                ui.painter(),
                None,
                D3dSurfaceKey::Solo,
                egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(640.0, 360.0)),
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
