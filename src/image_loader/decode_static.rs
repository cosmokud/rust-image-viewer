//! Static image load into `LoadedImage`, including rotation.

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

impl LoadedImage {
    /// Decode static image RGBA pixels without constructing a full-frame `ColorImage`.
    /// Used by tall vertical tiling so worker threads can slice directly into per-tile
    /// `ColorImage` strips without allocating a redundant full-page `ColorImage` first.
    pub(crate) fn load_static_raw_rgba(
        path: &Path,
        max_texture_side: Option<u32>,
    ) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
        if is_raw_image(path) {
            // Vertical tiling slices this buffer, so a small embedded preview would be
            // stretched over every tile: always ask WIC for the frame (codec-scaled if needed).
            let decoded = load_wic_raw_rgba(path, max_texture_side.unwrap_or(0), false)?;
            return Ok((
                decoded.source_width,
                decoded.source_height,
                decoded.width,
                decoded.height,
                decoded.rgba,
            ));
        }
        decode_static_primary(path, max_texture_side)
    }

    /// Load a static image (JPG, PNG, WEBP, etc.)
    pub(crate) fn load_static(
        path: &Path,
        max_texture_side: Option<u32>,
        downscale_filter: FilterType,
    ) -> Result<Self, String> {
        if let Some(max_side) =
            max_texture_side.filter(|&s| s > 0 && s <= MAX_EXIF_THUMBNAIL_TARGET_SIDE)
        {
            if let Some((source_width, source_height, width, height, pixels)) =
                try_load_exif_thumbnail(path, max_side, downscale_filter)
            {
                let frame = ImageFrame::from_rgba(pixels, width, height, 0);
                return Ok(LoadedImage {
                    path: path.to_path_buf(),
                    frames: vec![frame],
                    current_frame: 0,
                    last_frame_time: Instant::now(),
                    original_width: source_width,
                    original_height: source_height,
                    animation_storage: AnimationStorage::FullyDecoded,
                });
            }
        }

        let (source_width, source_height, mut width, mut height, mut pixels) =
            decode_static_primary(path, max_texture_side)?;

        if let Some(max_side) = max_texture_side {
            if max_side > 0 && (width > max_side || height > max_side) {
                let scale = (max_side as f64 / width as f64).min(max_side as f64 / height as f64);
                let target_width = ((width as f64) * scale).round().max(1.0) as u32;
                let target_height = ((height as f64) * scale).round().max(1.0) as u32;

                pixels = resize_rgba(
                    width,
                    height,
                    &pixels,
                    target_width,
                    target_height,
                    downscale_filter,
                )
                .map_err(|e| format!("Failed to resize static image: {}", e))?;
                width = target_width;
                height = target_height;
            }
        }

        let frame = ImageFrame::from_rgba(pixels, width, height, 0);

        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames: vec![frame],
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: source_width,
            original_height: source_height,
            animation_storage: AnimationStorage::FullyDecoded,
        })
    }
}

fn decode_static_primary(
    path: &Path,
    max_texture_side: Option<u32>,
) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
    if is_raw_image(path) {
        return decode_raw_primary(path, max_texture_side);
    }

    if extension_is(path, "webp") {
        if let Ok(decoded) = decode_static_webp(path, max_texture_side) {
            return Ok(decoded);
        }
    }

    #[cfg(feature = "turbojpeg")]
    if extension_matches(path, ZUNE_JPEG_EXTENSIONS) {
        if let Ok(decoded) = decode_jpeg_with_turbojpeg(path, max_texture_side) {
            return Ok(decoded);
        }
    }

    let (w, h, pixels) = open_image_with_reasonable_limits(path)?;
    Ok((w, h, w, h, pixels))
}

/// RAW through WIC: `source_*` stay the full frame dims, the pixels may be a preview or a
/// codec-scaled decode for small texture requests.
fn decode_raw_primary(
    path: &Path,
    max_texture_side: Option<u32>,
) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
    let max_side = max_texture_side.unwrap_or(0);
    let prefer_thumbnail_or_scaled = max_side > 0 && max_side <= RAW_THUMBNAIL_PREFERENCE_MAX_SIDE;
    let decoded = load_wic_raw_rgba(path, max_side, prefer_thumbnail_or_scaled)?;
    Ok((
        decoded.source_width,
        decoded.source_height,
        decoded.width,
        decoded.height,
        decoded.rgba,
    ))
}
