//! Which animated formats stream their remaining frames in the background, and the dispatch
//! that starts the right worker.

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::MetadataOptions;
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

impl LoadedImage {
    /// Whether this file loads as a streamed animation (frame 1 now, rest from a background
    /// worker via `start_streaming_animation*`). WebP streams whenever animated; GIF and
    /// APNG only while estimated all-frames cost (`target_w * target_h * 8` bytes/frame:
    /// RGBA + `ColorImage`) is under `GIF_FULL_DECODE_BUDGET_BYTES` — over-budget GIFs use the
    /// sliding window, APNGs the synchronous capped load; APNG also rejects > 20000 frames.
    pub(crate) fn animation_stream_kind(
        path: &Path,
        max_texture_side: Option<u32>,
        opts: &MetadataOptions,
    ) -> Option<AnimationFormat> {
        if extension_is(path, "webp") {
            return LoadedImage::is_animated_webp(path).then_some(AnimationFormat::Webp);
        }
        if extension_is(path, "gif") {
            let scan = Self::scan_gif_info_with_options(path, max_texture_side, opts).ok()?;
            if scan.total_frames <= 1 {
                return None;
            }
            let estimated_bytes = (scan.target_width as usize)
                .saturating_mul(scan.target_height as usize)
                .saturating_mul(8)
                .saturating_mul(scan.total_frames);
            return (estimated_bytes < GIF_FULL_DECODE_BUDGET_BYTES)
                .then_some(AnimationFormat::Gif);
        }
        if extension_is(path, "png") {
            let (canvas_w, canvas_h, num_frames) = Self::apng_canvas_info(path)?;
            if num_frames <= 1 || num_frames > 20000 {
                return None;
            }
            let visual = crate::image_metadata::probe_effective_visual_from_path(path, opts);
            let (display_w, display_h) =
                crate::image_metadata::effective_display_dims(canvas_w, canvas_h, &visual);
            let (target_w, target_h) =
                Self::target_dimensions(display_w, display_h, max_texture_side);
            let estimated_bytes = (target_w as usize)
                .saturating_mul(target_h as usize)
                .saturating_mul(8)
                .saturating_mul(num_frames as usize);
            return (estimated_bytes < GIF_FULL_DECODE_BUDGET_BYTES)
                .then_some(AnimationFormat::Apng);
        }
        None
    }

    /// Stream frames 2.. of an animated image in the background; the caller already holds
    /// frame 1 (`load_first_frame_only`). Receiver disconnect = worker done or error (partial
    /// frames stay usable). `None` unless GIF (extension only), animated WebP or animated PNG.
    #[allow(dead_code)]
    pub(crate) fn start_streaming_animation(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        Self::start_streaming_animation_with_options(
            path,
            max_texture_side,
            filter,
            &MetadataOptions::default(),
            1,
        )
    }

    /// [`Self::start_streaming_animation`] with metadata options and `skip_frames`: leading
    /// frames the caller already holds (1 for a fresh load, a parked prefix when resuming)
    /// are still decoded to keep canvas state correct but not sent.
    pub(crate) fn start_streaming_animation_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        if extension_is(path, "gif") {
            Self::start_streaming_gif_with_options(
                path,
                max_texture_side,
                filter,
                opts,
                skip_frames,
            )
        } else if extension_is(path, "webp") {
            Self::start_streaming_webp_with_options(
                path,
                max_texture_side,
                filter,
                opts,
                skip_frames,
            )
        } else if extension_is(path, "png") {
            Self::start_streaming_apng_with_options(
                path,
                max_texture_side,
                filter,
                opts,
                skip_frames,
            )
        } else {
            None
        }
    }
}
