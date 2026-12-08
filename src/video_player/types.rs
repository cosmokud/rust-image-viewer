//! Public value types: seek mode, track info, subtitle selection, video frames.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image_simd::u16x8;
use parking_lot::Mutex;
use rayon::prelude::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoSeekMode {
    Accurate,
    Keyframe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrackInfo {
    pub index: i32,
    pub label: String,
    pub(crate) stream_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubtitleFontFallbackProfile {
    Cjk,
    Arabic,
    Hebrew,
    Thai,
    Vietnamese,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoSubtitleSelection {
    /// Subtitles hidden: `PLAY_FLAG_TEXT` is cleared. On legacy `playbin` that also tears the
    /// text branch down, so the next `Embedded` pick rebuilds the pipeline.
    Off,
    /// Embedded track by its 0-based position in [`VideoPlayer::embedded_subtitle_tracks`].
    /// With an external sidecar loaded the playbin index is this plus one.
    Embedded(i32),
    /// External sidecar file. Only applies to a pipeline prerolled with that `suburi`.
    External(PathBuf),
}

/// Audio output selection: `Off` (silenced) or one track by its 0-based index.
///
/// Replaces the overloaded `-1` sentinel, which meant "Off", "clear the property" and
/// GStreamer's own "auto" at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoAudioSelection {
    Off,
    Track(i32),
}

impl VideoAudioSelection {
    /// The selected track index, or `None` when audio is off.
    pub fn track_index(self) -> Option<i32> {
        match self {
            VideoAudioSelection::Off => None,
            VideoAudioSelection::Track(index) => Some(index),
        }
    }
}

/// Audio plus subtitle selection, moved onto a replacement player (LQ→HQ swap, resize reload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrackSelectionSnapshot {
    pub audio: VideoAudioSelection,
    pub subtitle: VideoSubtitleSelection,
}

/// YUV color matrix used to convert NV12 video frames to RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoColorMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

/// YUV quantization range used by NV12 video frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoColorRange {
    Limited,
    Full,
}

/// Direct3D backend backing a zero-copy shared GPU video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SharedGpuBackend {
    D3D12,
    D3D11,
}

/// Safe wrapper for an NT shared GPU texture handle backed by a live `gst::Sample`.
///
/// Keeping `sample` alive prevents GStreamer's buffer pool from recycling or overwriting the
/// GPU texture while `wgpu` renders it. Both `gst_d3d12_memory_get_nt_handle` and
/// `gst_d3d11_memory_get_nt_handle` return handles owned by `GstMemory` (caller must not
/// `CloseHandle`), so `owns_handle` is `false` for those APIs and `Drop` closes the handle
/// only when `owns_handle` is `true`.
pub struct SharedGpuVideoFrame {
    pub backend: SharedGpuBackend,
    pub nt_handle: usize,
    pub owns_handle: bool,
    pub subresource_index: u32,
    pub sample: Arc<gst::Sample>,
    pub width: u32,
    pub height: u32,
    pub format: gst_video::VideoFormat,
}

impl Drop for SharedGpuVideoFrame {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        if self.owns_handle && self.nt_handle != 0 {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(
                    windows::Win32::Foundation::HANDLE(self.nt_handle as *mut _),
                );
            }
        }
    }
}

impl PartialEq for SharedGpuVideoFrame {
    fn eq(&self, other: &Self) -> bool {
        self.backend == other.backend
            && self.nt_handle == other.nt_handle
            && self.owns_handle == other.owns_handle
            && self.subresource_index == other.subresource_index
            && Arc::ptr_eq(&self.sample, &other.sample)
            && self.width == other.width
            && self.height == other.height
            && self.format == other.format
    }
}

impl Eq for SharedGpuVideoFrame {}

impl std::fmt::Debug for SharedGpuVideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedGpuVideoFrame")
            .field("backend", &self.backend)
            .field("nt_handle", &format_args!("0x{:x}", self.nt_handle))
            .field("owns_handle", &self.owns_handle)
            .field("subresource_index", &self.subresource_index)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .finish()
    }
}

/// Pixel memory layout carried inside [`VideoFrame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoPixelFormat {
    Rgba,
    Nv12 {
        y_stride: u32,
        uv_offset: usize,
        uv_stride: u32,
        matrix: VideoColorMatrix,
        range: VideoColorRange,
    },
    SharedGpu(Arc<SharedGpuVideoFrame>),
}

/// Video frame data extracted from GStreamer
#[derive(Clone)]
pub struct VideoFrame {
    pub pixels: Bytes,
    pub width: u32,
    pub height: u32,
    /// Square-pixel display width (accounts for non-1:1 pixel aspect ratio).
    pub display_width: u32,
    /// Square-pixel display height (accounts for non-1:1 pixel aspect ratio).
    pub display_height: u32,
    pub pts: Option<Duration>,
    pub pixel_format: VideoPixelFormat,
}

impl VideoFrame {
    /// Square-pixel display dimensions for layout and rendering.
    pub fn display_dimensions(&self) -> (u32, u32) {
        if self.display_width > 0 && self.display_height > 0 {
            (self.display_width, self.display_height)
        } else {
            (self.width, self.height)
        }
    }

    /// Returns `true` when the frame holds a valid pixel payload or shared GPU texture handle
    /// matching its declared `width`, `height`, and `pixel_format`.
    pub fn has_valid_pixels(&self) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        match &self.pixel_format {
            VideoPixelFormat::Rgba => {
                let Some(needed) = (self.width as usize)
                    .checked_mul(self.height as usize)
                    .and_then(|px| px.checked_mul(4))
                else {
                    return false;
                };
                self.pixels.len() >= needed
            }
            VideoPixelFormat::Nv12 {
                y_stride,
                uv_offset,
                uv_stride,
                ..
            } => {
                let y_row_bytes = self.width as usize;
                let uv_row_bytes = (self.width.div_ceil(2) as usize).saturating_mul(2);
                if (*y_stride as usize) < y_row_bytes || (*uv_stride as usize) < uv_row_bytes {
                    return false;
                }
                let y_h = self.height as usize;
                let uv_h = self.height.div_ceil(2) as usize;
                let Some(y_needed) = (y_h - 1)
                    .checked_mul(*y_stride as usize)
                    .and_then(|base| base.checked_add(y_row_bytes))
                else {
                    return false;
                };
                let Some(uv_needed) = (uv_h - 1)
                    .checked_mul(*uv_stride as usize)
                    .and_then(|base| base.checked_add(uv_row_bytes))
                else {
                    return false;
                };
                let Some(uv_end) = uv_offset.checked_add(uv_needed) else {
                    return false;
                };
                self.pixels.len() >= y_needed && uv_end <= self.pixels.len()
            }
            VideoPixelFormat::SharedGpu(shared) => {
                shared.nt_handle != 0
                    && shared.width == self.width
                    && shared.height == self.height
                    && shared.format == gst_video::VideoFormat::Bgra
            }
        }
    }
}
