//! Public media types (`MediaType`, `ImageFrame`), the supported-extension tables and the animation storage state.

#![allow(unused_imports)]

use super::*;

use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use jwalk::WalkDir;
use memmap2::MmapOptions;
use rayon::slice::ParallelSliceMut;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
#[cfg(target_os = "windows")]
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
        },
        UI::Shell::{IShellLinkW, SHGetPathFromIDListEx, ShellLink, GPFIDL_DEFAULT},
    },
};
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_image::image::Image as ZuneImage;

/// Non-RAW image extensions; RAW extensions are matched separately via `is_raw_extension`.
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "psd", "ico", "tiff", "tif",
];

pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "avi", "mov", "wmv", "flv", "m4v", "3gp", "ogv",
];

/// All supported media extensions (images + videos)
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    // Images
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "psd", "ico", "tiff", "tif", // Videos
    "mp4", "mkv", "webm", "avi", "mov", "wmv", "flv", "m4v", "3gp", "ogv",
];

/// Synthetic entry name used to navigate to the parent directory.
pub const FOLDER_UP_ENTRY_NAME: &str = "[]...]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Image,
    Video,
}

/// Check if a file is a supported image
pub fn is_supported_image(path: &Path) -> bool {
    extension_matches(path, SUPPORTED_IMAGE_EXTENSIONS) || is_raw_extension(path)
}

/// Check if a file is a supported video
pub fn is_supported_video(path: &Path) -> bool {
    extension_matches(path, SUPPORTED_VIDEO_EXTENSIONS)
}

/// Check if a file is any supported media (image or video)
pub fn is_supported_media(path: &Path) -> bool {
    extension_matches(path, SUPPORTED_EXTENSIONS) || is_raw_extension(path)
}

/// Get the media type for a file
pub fn get_media_type(path: &Path) -> Option<MediaType> {
    if is_supported_image(path) {
        Some(MediaType::Image)
    } else if is_supported_video(path) {
        Some(MediaType::Video)
    } else {
        None
    }
}

/// One frame of a loaded image: a static image's single frame or one animation frame.
#[derive(Clone)]
pub struct ImageFrame {
    /// Unmultiplied RGBA, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
    /// Pre-converted egui `ColorImage` (4 B/pixel) built off the UI thread for zero-copy upload.
    pub color_image: Option<std::sync::Arc<egui::ColorImage>>,
}

impl ImageFrame {
    /// Builds an `ImageFrame` and pre-converts RGBA to `Arc<egui::ColorImage>` on the calling
    /// thread; `color_image` is `None` unless `width > 0`, `height > 0` and `pixels.len() == w * h * 4`.
    pub fn from_rgba(pixels: Vec<u8>, width: u32, height: u32, delay_ms: u32) -> Self {
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4));
        let color_image =
            if width > 0 && height > 0 && expected_len.is_some_and(|len| pixels.len() == len) {
                Some(crate::texture_upload::rgba_slice_to_color_image(
                    width, height, &pixels,
                ))
            } else {
                None
            };
        Self {
            pixels,
            width,
            height,
            delay_ms,
            color_image,
        }
    }

    /// Buffer bytes held: `pixels` plus 4 bytes per `Color32` pixel in the pre-built `color_image`.
    pub fn memory_bytes(&self) -> usize {
        self.pixels.len().saturating_add(
            self.color_image
                .as_ref()
                .map_or(0, |img| img.pixels.len().saturating_mul(4)),
        )
    }
}

pub(crate) enum AnimationStorage {
    FullyDecoded,
    GifWindow(GifWindowState),
}

/// An animated format whose frames can be streamed in the background after the first frame:
/// the loader decodes frame 1 instantly, then a worker sends the rest over a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnimationFormat {
    Gif,
    Webp,
    Apng,
}

pub(crate) struct GifWindowState {
    pub(crate) path: PathBuf,
    pub(crate) gif_filter: FilterType,
    pub(crate) target_width: u32,
    pub(crate) target_height: u32,
    /// Display metadata the frames were decoded with, reapplied when the window re-seeks.
    pub(crate) visual: crate::image_metadata::EffectiveVisualMetadata,
    /// Whole-animation frame count; clamped on truncated files to the frames that exist.
    pub(crate) total_frames: usize,
    /// Per-frame delays indexed by absolute frame; `frame_delays_ms.len() == total_frames`.
    pub(crate) frame_delays_ms: Vec<u32>,
    pub(crate) window_start: usize,
    pub(crate) window_size: usize,
    /// Absolute (whole-animation) index corresponding to `LoadedImage::current_frame`.
    pub(crate) global_frame: usize,
    /// The stream ran out while frames were still coming (a truncated GIF). Window re-seeks
    /// must not turn that into a hard error after the first window already rendered.
    pub(crate) truncated: bool,
    /// Background decode of the next window so a crossing never re-decodes on the caller's
    /// thread: `prefetch_start` is where it begins, `prefetched` holds it once the worker finishes.
    pub(crate) prefetch_rx: Option<crossbeam_channel::Receiver<(usize, Vec<ImageFrame>)>>,
    pub(crate) prefetch_start: Option<usize>,
    pub(crate) prefetched: Option<(usize, Vec<ImageFrame>)>,
}

pub(crate) struct GifScanInfo {
    /// Logical screen size after orientation/crop: the size the frames are displayed at.
    pub(crate) source_width: u32,
    pub(crate) source_height: u32,
    /// Texture dimensions: the display size fitted to `max_texture_side`.
    pub(crate) target_width: u32,
    pub(crate) target_height: u32,
    pub(crate) total_frames: usize,
    /// One delay per counted frame, so `total_frames == frame_delays_ms.len()`.
    pub(crate) frame_delays_ms: Vec<u32>,
    /// The stream ended in a decode error after frames were already counted. Corrupt GIFs are
    /// common, and the frames before the corruption are what the tile renders anyway.
    pub(crate) truncated: bool,
}
