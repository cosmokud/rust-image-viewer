//! Custom `wgpu` / WGSL rendering pipelines executed via `egui_wgpu::PaintCallback`.

pub mod d3d_video;
pub mod nv12_video;
pub mod scaling;

use eframe::{egui, egui_wgpu};

use crate::config::TextureFilter;
use crate::video_player::{VideoFrame, VideoPixelFormat};

/// Key identifying a persistent GPU video surface (solo viewer, inline manga tile, stash hover preview, or mode-switch transition).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoSurfaceKey {
    Solo,
    /// Full-resolution solo upgrade warming off screen; moved onto `Solo` in one draw on swap.
    SoloUpgrade,
    Manga(usize),
    Stash,
    Transition,
}

/// Active GPU video shader backend backing a surface key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVideoSurfaceKind {
    Nv12,
    D3d,
}

/// Registers both video pipelines eagerly (used by `--probe-gpu-play`; app paths init lazily).
pub fn register_video_shader_resources(render_state: &egui_wgpu::RenderState) {
    nv12_video::register_nv12_video_resources(render_state);
    d3d_video::register_d3d_video_resources(render_state);
}

/// Uploads/imports `frame` for `key`, evicting the other shader kind at that key so each
/// key holds one kind; failed uploads and CPU `Rgba` frames drop both kinds and return `None`.
pub fn upload_gpu_video_frame(
    render_state: &egui_wgpu::RenderState,
    key: VideoSurfaceKey,
    frame: &VideoFrame,
) -> Option<GpuVideoSurfaceKind> {
    match &frame.pixel_format {
        VideoPixelFormat::SharedGpu(_) => {
            if d3d_video::upload_d3d_video_frame(render_state, key, frame) {
                nv12_video::remove_nv12_surface(render_state, key);
                Some(GpuVideoSurfaceKind::D3d)
            } else {
                remove_gpu_video_surface(render_state, key);
                None
            }
        }
        VideoPixelFormat::Nv12 { .. } => {
            if nv12_video::upload_nv12_frame(render_state, key, frame) {
                d3d_video::remove_d3d_surface(render_state, key);
                Some(GpuVideoSurfaceKind::Nv12)
            } else {
                remove_gpu_video_surface(render_state, key);
                None
            }
        }
        VideoPixelFormat::Rgba => {
            remove_gpu_video_surface(render_state, key);
            None
        }
    }
}

/// Paints the `kind` surface at `key`; `false` => the caller falls back to egui quads.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_gpu_video_surface(
    ctx: &egui::Context,
    painter: &egui::Painter,
    render_state: Option<&egui_wgpu::RenderState>,
    kind: GpuVideoSurfaceKind,
    key: VideoSurfaceKey,
    final_rect: egui::Rect,
    rotation_steps: u8,
    flip_h: bool,
    flip_v: bool,
    texture_filter: TextureFilter,
    tint: egui::Color32,
) -> bool {
    match kind {
        GpuVideoSurfaceKind::D3d => d3d_video::paint_d3d_video(
            ctx,
            painter,
            render_state,
            key,
            final_rect,
            rotation_steps,
            flip_h,
            flip_v,
            texture_filter,
            tint,
        ),
        GpuVideoSurfaceKind::Nv12 => nv12_video::paint_nv12_video(
            ctx,
            painter,
            render_state,
            key,
            final_rect,
            rotation_steps,
            flip_h,
            flip_v,
            texture_filter,
            tint,
        ),
    }
}

/// Drops both NV12 and D3D cached surfaces for `key`.
pub fn remove_gpu_video_surface(render_state: &egui_wgpu::RenderState, key: VideoSurfaceKey) {
    nv12_video::remove_nv12_surface(render_state, key);
    d3d_video::remove_d3d_surface(render_state, key);
}

/// Moves the `kind` surface `from` -> `to` without readback or reallocation (replaces `to`,
/// clears the other kind there). `from == to` -> `true` no-op; absent `from` -> `false`.
pub fn move_gpu_video_surface(
    render_state: &egui_wgpu::RenderState,
    kind: GpuVideoSurfaceKind,
    from: VideoSurfaceKey,
    to: VideoSurfaceKey,
) -> bool {
    match kind {
        GpuVideoSurfaceKind::D3d => {
            let moved = d3d_video::move_d3d_surface(render_state, from, to);
            if moved && from != to {
                nv12_video::remove_nv12_surface(render_state, to);
            }
            moved
        }
        GpuVideoSurfaceKind::Nv12 => {
            let moved = nv12_video::move_nv12_surface(render_state, from, to);
            if moved && from != to {
                d3d_video::remove_d3d_surface(render_state, to);
            }
            moved
        }
    }
}

/// Drops every `Manga(_)` surface (both kinds); all non-manga keys survive.
pub fn clear_manga_gpu_video_surfaces(render_state: &egui_wgpu::RenderState) {
    nv12_video::clear_manga_nv12_surfaces(render_state);
    d3d_video::clear_manga_d3d_surfaces(render_state);
}

/// Drops every cached NV12 and D3D GPU video surface (used on shutdown).
pub fn clear_all_gpu_video_surfaces(render_state: &egui_wgpu::RenderState) {
    nv12_video::clear_all_nv12_surfaces(render_state);
    d3d_video::clear_all_d3d_surfaces(render_state);
}
