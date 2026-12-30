//! Public video value types: seek mode, tracks, selections, color, shared GPU handles, frames.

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
    /// 0-based dense track index (the legacy `current-audio`/`current-text` property value).
    pub index: i32,
    pub label: String,
    /// playbin3 stream-collection id; `None` for legacy playbin tracks.
    pub(crate) stream_id: Option<String>,
}

/// Language group selecting a fallback `subtitle-font-desc` for playbin's text overlay.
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
    /// Hidden. Clears `PLAY_FLAG_TEXT` when on: legacy `playbin` then drops the text streams,
    /// so only a later bitmap `Embedded` pick rebuilds (`playbin3` keeps them; app-drawn never).
    Off,
    /// Embedded track by its 0-based track index in [`VideoPlayer::embedded_subtitle_tracks`].
    Embedded(i32),
    /// External sidecar, parsed/drawn by the app against the frame clock. Selecting one never
    /// rebuilds or flush-seeks the pipeline (only switches playbin's text output off if on).
    External(PathBuf),
}

/// Audio output selection: `Off` (silenced) or one track's 0-based index. Replaces the
/// overloaded `-1` sentinel that meant Off / clear the property / GStreamer auto at once.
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

/// NT shared GPU texture handle backed by a live `gst::Sample` (keeps the buffer pool from
/// recycling the texture while `wgpu` reads it). The D3D12/D3D11 getters return `GstMemory`-
/// owned handles: in-tree producers set `owns_handle = false`; only `true` makes `Drop` close it.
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
            // SAFETY: `Drop` runs once and `owns_handle` is the caller's promise that
            // `nt_handle` is a live, owned, not-yet-closed Win32 handle (in-tree producers
            // set it false so GStreamer keeps ownership); zero is excluded above,
            // `CloseHandle` is thread-agnostic, and its failure is ignored.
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

/// Decoded video frame; producers leave `pixels` empty for `SharedGpu` (data is in the handle).
#[derive(Clone)]
pub struct VideoFrame {
    pub pixels: Bytes,
    pub width: u32,
    pub height: u32,
    /// Square-pixel display width (accounts for non-1:1 pixel aspect ratio).
    pub display_width: u32,
    /// Square-pixel display height (accounts for non-1:1 pixel aspect ratio).
    pub display_height: u32,
    /// Stream-time PTS (container start/edit list applied by the sample segment), if any.
    pub pts: Option<Duration>,
    pub pixel_format: VideoPixelFormat,
}

impl VideoFrame {
    /// Square-pixel display dimensions; falls back to `(width, height)` if either is 0.
    pub fn display_dimensions(&self) -> (u32, u32) {
        if self.display_width > 0 && self.display_height > 0 {
            (self.display_width, self.display_height)
        } else {
            (self.width, self.height)
        }
    }

    /// Structural check before reading/uploading: RGBA `pixels.len() >= w*h*4`; NV12 both
    /// last-row bounds fit (`y_stride >= w`, `uv_stride >= ceil(w/2)*2`, no plane-overlap
    /// check); SharedGpu non-zero handle with matching `width`/`height` and BGRA format.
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
