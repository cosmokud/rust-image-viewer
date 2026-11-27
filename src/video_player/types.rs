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
    Off,
    Embedded(i32),
    External(PathBuf),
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

/// Pixel memory layout carried inside [`VideoFrame::pixels`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoPixelFormat {
    Rgba,
    Nv12 {
        y_stride: u32,
        uv_offset: usize,
        uv_stride: u32,
        matrix: VideoColorMatrix,
        range: VideoColorRange,
    },
}

/// Video frame data extracted from GStreamer
#[derive(Clone)]
pub struct VideoFrame {
    pub pixels: Bytes,
    pub width: u32,
    pub height: u32,
    pub pts: Option<Duration>,
    pub pixel_format: VideoPixelFormat,
}

impl VideoFrame {
    /// Returns `true` when `pixels` contains enough bytes for the declared `width`, `height`,
    /// and `pixel_format` (including strided NV12 planes).
    pub fn has_valid_pixels(&self) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        match self.pixel_format {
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
                if (y_stride as usize) < y_row_bytes || (uv_stride as usize) < uv_row_bytes {
                    return false;
                }
                let y_h = self.height as usize;
                let uv_h = self.height.div_ceil(2) as usize;
                let Some(y_needed) = (y_h - 1)
                    .checked_mul(y_stride as usize)
                    .and_then(|base| base.checked_add(y_row_bytes))
                else {
                    return false;
                };
                let Some(uv_needed) = (uv_h - 1)
                    .checked_mul(uv_stride as usize)
                    .and_then(|base| base.checked_add(uv_row_bytes))
                else {
                    return false;
                };
                let Some(uv_end) = uv_offset.checked_add(uv_needed) else {
                    return false;
                };
                self.pixels.len() >= y_needed && uv_end <= self.pixels.len()
            }
        }
    }
}

/// Borrowed Direct3D 11 texture metadata for a GStreamer D3D11-backed sample.
///
/// The texture pointer is owned by the underlying GStreamer buffer. Keep the
/// `gst::Sample` alive until the GUI renderer has finished using this frame.
#[cfg(target_os = "windows")]
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct VideoD3D11Frame {
    pub texture: *mut std::ffi::c_void,
    pub subresource_index: u32,
    pub width: u32,
    pub height: u32,
    pub format: gst_video::VideoFormat,
}
