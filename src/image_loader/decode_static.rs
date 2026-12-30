//! Static image load into `LoadedImage`: EXIF-thumbnail and RAW/WIC fast paths, static
//! decoder routing, and the metadata pipeline (orientation, XMP crop, texture-side
//! downscale, ICC, tonal).

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::{
    apply_icc_to_srgb_rgba8, apply_orientation_rgba8, apply_xmp_crop_rgba8, apply_xmp_tonal_rgba8,
    EffectiveVisualMetadata, MetadataOptions,
};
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
    #[allow(dead_code)]
    pub(crate) fn load_static_raw_rgba(
        path: &Path,
        max_texture_side: Option<u32>,
    ) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
        Self::load_static_raw_rgba_with_options(
            path,
            max_texture_side,
            &MetadataOptions::default(),
            false,
            None,
        )
    }

    /// [`Self::load_static_raw_rgba`] with the metadata standards `opts` enables applied.
    ///
    /// Returns `(display_width, display_height, texture_width, texture_height, rgba)`: the
    /// first pair is the oriented/cropped on-screen size, the second what the pixels actually
    /// are after the texture-side limit.
    ///
    /// `prefer_raw_thumbnail_or_scaled` forwards to the WIC RAW decode (true for grid/thumbnail
    /// requests, false for Solo/Floating loads); `prefetched_probe` is a probe the caller
    /// already ran (startup prewarm). An XMP crop forces a full-resolution decode
    /// (`decode_side = None`); RAW also fills a missing ICC profile/EXIF orientation from WIC.
    /// A maker-oriented WIC preview (`already_oriented`) clears the orientation so
    /// `apply_visual_metadata` does not rotate it twice (non-RAW is always `false`).
    pub(crate) fn load_static_raw_rgba_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        opts: &MetadataOptions,
        prefer_raw_thumbnail_or_scaled: bool,
        prefetched_probe: Option<ProbedImage>,
    ) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
        let probed = prefetched_probe.or_else(|| probe_image(path, opts));
        let mut visual = probed
            .as_ref()
            .map(|probed| probed.visual.clone())
            .unwrap_or_default();
        let has_crop = visual
            .xmp_adjustments
            .as_ref()
            .is_some_and(|adjustments| adjustments.has_crop);
        // A cropped image decodes at full resolution so the kept region stays sharp; a
        // proportional pre-crop decode target is the upgrade if memory ever becomes a problem.
        let decode_side = if has_crop { None } else { max_texture_side };

        let (source_w, source_h, width, height, pixels, already_oriented) = if is_raw_image(path) {
            // Vertical tiling slices this buffer, so the WIC decode only returns a thumbnail
            // when `thumbnail_is_useful` (wic_raw) accepted it for the requested side.
            let decoded = load_wic_raw_rgba(
                path,
                decode_side.unwrap_or(0),
                prefer_raw_thumbnail_or_scaled,
            )?;
            if opts.icc && visual.icc_profile.is_none() {
                visual.icc_profile = decoded.icc_profile.clone();
            }
            // The container parsers may not reach a proprietary RAW's EXIF: WIC knows it.
            if opts.exif
                && probed
                    .as_ref()
                    .is_none_or(|probed| probed.dims.exif_orientation == 0)
            {
                if let Some(orientation) = decoded.wic_orientation {
                    visual.orientation = orientation;
                }
            }
            (
                decoded.source_width,
                decoded.source_height,
                decoded.width,
                decoded.height,
                decoded.rgba,
                // WIC never rotates frame pixels (`frame_already_oriented` is always false
                // and unread here), but a maker-rotated preview is upright.
                decoded.thumbnail_already_oriented,
            )
        } else {
            let (source_w, source_h, width, height, pixels) =
                decode_static_primary(path, decode_side)?;
            (source_w, source_h, width, height, pixels, false)
        };

        let (display_w, display_h) = match probed.as_ref() {
            Some(probed) => (probed.dims.display_width, probed.dims.display_height),
            None => crate::image_metadata::effective_display_dims(source_w, source_h, &visual),
        };
        if already_oriented {
            visual.orientation = 1;
        }

        let (width, height, pixels) = apply_visual_metadata(
            pixels,
            width,
            height,
            max_texture_side,
            FilterType::Triangle,
            &visual,
        )?;

        Ok((display_w, display_h, width, height, pixels))
    }

    /// Load a static image with default metadata options and no RAW thumbnail preference.
    #[allow(dead_code)]
    pub(crate) fn load_static(
        path: &Path,
        max_texture_side: Option<u32>,
        downscale_filter: FilterType,
    ) -> Result<Self, String> {
        Self::load_static_with_options(
            path,
            max_texture_side,
            downscale_filter,
            &MetadataOptions::default(),
            false,
            None,
        )
    }

    /// [`Self::load_static`] with metadata options and the RAW thumbnail preference.
    ///
    /// Tries the embedded EXIF IFD1 thumbnail first when `0 < max_texture_side <=
    /// MAX_EXIF_THUMBNAIL_TARGET_SIDE` (`try_load_exif_thumbnail` returns primary display dims
    /// as `source_*`); otherwise `load_static_raw_rgba_with_options`.
    pub(crate) fn load_static_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        downscale_filter: FilterType,
        opts: &MetadataOptions,
        prefer_raw_thumbnail_or_scaled: bool,
        prefetched_probe: Option<ProbedImage>,
    ) -> Result<Self, String> {
        if let Some(max_side) =
            max_texture_side.filter(|&s| s > 0 && s <= MAX_EXIF_THUMBNAIL_TARGET_SIDE)
        {
            if let Some((source_width, source_height, width, height, pixels)) =
                try_load_exif_thumbnail(path, max_side, downscale_filter, opts)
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

        let (source_width, source_height, width, height, pixels) =
            Self::load_static_raw_rgba_with_options(
                path,
                max_texture_side,
                opts,
                prefer_raw_thumbnail_or_scaled,
                prefetched_probe,
            )?;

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

/// Applies the enabled display metadata to decoded pixels:
/// - `Some(xmp_adjustments)`: orient -> crop (full resolution; fractions are relative to the
///   *oriented* frame, matching `xmp_crop_display_dims`) -> downscale -> ICC -> tonal/small-angle
///   rotation -> downscale again (rotation can grow the frame past the texture limit).
/// - `None`: downscale -> orient (long edge is invariant under the 90°/270° axis swap).
/// An ICC profile that cannot apply to RGBA (e.g. CMYK) leaves pixels untouched by design.
pub(crate) fn apply_visual_metadata(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    max_texture_side: Option<u32>,
    filter: FilterType,
    visual: &EffectiveVisualMetadata,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (pixels, width, height) = match &visual.xmp_adjustments {
        // Crop fractions are relative to the *oriented* frame (`xmp_crop_display_dims` swaps
        // the axes first), so orient before cropping; both stay at full resolution before
        // the downscale so the kept region is cropped, not resampled.
        Some(adjustments) => {
            let (pixels, width, height) =
                apply_orientation_rgba8(pixels, width, height, visual.orientation);
            let (pixels, width, height) = apply_xmp_crop_rgba8(pixels, width, height, adjustments);
            let (width, height, pixels) =
                downscale_to_texture_side(pixels, width, height, max_texture_side, filter)?;
            (pixels, width, height)
        }
        // No XMP adjustments: downscale the stored frame first, then rotate the smaller result.
        None => {
            let (width, height, pixels) =
                downscale_to_texture_side(pixels, width, height, max_texture_side, filter)?;
            apply_orientation_rgba8(pixels, width, height, visual.orientation)
        }
    };

    let (mut pixels, mut width, mut height) = match &visual.icc_profile {
        Some(profile) => {
            let mut pixels = pixels;
            // Ignore the error on purpose: an inapplicable profile leaves pixels untouched.
            let _ = apply_icc_to_srgb_rgba8(&mut pixels, width, height, profile);
            (pixels, width, height)
        }
        None => (pixels, width, height),
    };

    if let Some(adjustments) = &visual.xmp_adjustments {
        let (adjusted, adjusted_w, adjusted_h) =
            apply_xmp_tonal_rgba8(pixels, width, height, adjustments);
        pixels = adjusted;
        width = adjusted_w;
        height = adjusted_h;
        // A small-angle rotation can grow the image past the texture limit.
        (width, height, pixels) =
            downscale_to_texture_side(pixels, width, height, max_texture_side, filter)?;
    }

    Ok((width, height, pixels))
}

/// Aspect-preserving downscale to `max_texture_side` (no-op for `None`, 0, or already-fitting
/// sizes); target dims come from `LoadedImage::target_dimensions`.
fn downscale_to_texture_side(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    max_texture_side: Option<u32>,
    filter: FilterType,
) -> Result<(u32, u32, Vec<u8>), String> {
    let Some(max_side) = max_texture_side.filter(|&side| side > 0) else {
        return Ok((width, height, pixels));
    };
    if width <= max_side && height <= max_side {
        return Ok((width, height, pixels));
    }
    let (target_w, target_h) = LoadedImage::target_dimensions(width, height, Some(max_side));
    let resized = resize_rgba(width, height, &pixels, target_w, target_h, filter)
        .map_err(|error| format!("Failed to resize static image: {error}"))?;
    Ok((target_w, target_h, resized))
}

/// Non-RAW static routing: native libwebp for `.webp`, turbojpeg for JPEG (`turbojpeg`
/// feature), then `open_image_with_reasonable_limits` (zune-image for `ZUNE_STATIC_EXTENSIONS`,
/// `image` crate otherwise). Failing fast paths fall through. NOTE: the RAW branch below is
/// unreachable from the only caller (`load_static_raw_rgba_with_options` handles RAW first).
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

/// RAW through WIC (fallback path only; see `decode_static_primary`): `source_*` stay the full
/// frame dims, the pixels may be a preview or a codec-scaled decode for small texture requests.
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
