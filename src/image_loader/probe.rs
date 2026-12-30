//! Dimension probing without decoding pixels.
//!
//! Dimensions are reported as the *display* size: the stored frame size with the enabled
//! metadata (EXIF/XMP orientation, XMP crop) applied. The raw stored size stays available for
//! callers that decode pixels, because that is what the bitstream contains. RAW containers go
//! through one WIC decoder open (`GetSize()` plus optional orientation); everything else uses
//! `imagesize` plus the container metadata parsers.

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::{
    effective_visual_metadata, probe_metadata_from_path, summary_crop_display_dims,
    summary_orientations, EffectiveVisualMetadata, ExifSummary, ImageMetadataSummary,
    MetadataOptions,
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

/// Everything one header/metadata probe learned about a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProbedImageDims {
    /// Frame dimensions as stored in the file (before orientation/crop).
    pub raw_width: u32,
    pub raw_height: u32,
    /// Final on-screen dimensions (after orientation/crop) for the options used.
    pub display_width: u32,
    pub display_height: u32,
    /// EXIF orientation in `1..=8`, or `0` when absent/not probed.
    pub exif_orientation: u8,
    /// XMP orientation in `1..=8`, or `0` when absent/not probed.
    pub xmp_orientation: u8,
    pub has_xmp_crop: bool,
    /// An XMP `crs:*` adjustments block is present (crop or tonal).
    pub has_xmp_adjustments: bool,
    /// Display size the XMP crop keeps, when there is one.
    pub crop_width: u32,
    pub crop_height: u32,
    /// Only filled by [`probe_image`] (decoders that apply the profile) and only when
    /// `opts.icc` is on: a pure dimension probe never reads ICC and always reports `false`.
    pub has_icc_profile: bool,
    /// The [`crate::image_metadata::probe_flags`] bits this probe consulted.
    pub probed_flags: u8,
}

/// A probe result that also carries the display transform, for decoders that must apply it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ProbedImage {
    pub(crate) dims: ProbedImageDims,
    pub(crate) visual: EffectiveVisualMetadata,
}

/// Dimension probe returning the *display* size (orientation/crop applied). `None` when
/// dimensions are unavailable, zero, or cannot fit in `u32`.
pub fn probe_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    probe_image_dimensions_with_options(path, &MetadataOptions::default())
}

/// [`probe_image_dimensions`] with the metadata standards `opts` enables applied.
pub fn probe_image_dimensions_with_options(
    path: &Path,
    opts: &MetadataOptions,
) -> Option<(u32, u32)> {
    probe_image_dim_info(path, opts).map(|info| (info.display_width, info.display_height))
}

/// The full probe result: raw frame size plus the orientation/crop it carries.
///
/// Pure dimension probe (`MetadataOptions::for_dimension_probe` keeps only EXIF, XMP
/// orientation/crop and makernotes): ICC, IPTC and C2PA are never read, because none of them
/// changes layout size. Callers that also need the display transform use [`probe_image`].
pub fn probe_image_dim_info(path: &Path, opts: &MetadataOptions) -> Option<ProbedImageDims> {
    probe_image_inner(path, opts, false).map(|probed| probed.dims)
}

/// Raw frame size plus display transform, from headers and enabled metadata only.
pub(crate) fn probe_image(path: &Path, opts: &MetadataOptions) -> Option<ProbedImage> {
    probe_image_inner(path, opts, true)
}

/// `read_icc_for_visual` is set only by decoders that apply the profile to pixels: a pure
/// dimension probe must not parse an ICC profile just to learn a size.
fn probe_image_inner(
    path: &Path,
    opts: &MetadataOptions,
    read_icc_for_visual: bool,
) -> Option<ProbedImage> {
    let probe_opts = opts.for_dimension_probe();
    // ICC does not change dimensions, but a decoder may still need the profile, so it is
    // only *read* when the caller applies the visual transform.
    let read_opts = if read_icc_for_visual {
        MetadataOptions {
            icc: opts.icc,
            ..probe_opts
        }
    } else {
        probe_opts
    };

    // RAW containers need WIC for the frame size, and possibly for the orientation too. The
    // container summary is parsed first so one WIC open can answer both: for TIFF-based RAWs
    // the EXIF/XMP in the header usually already carries the orientation and WIC only has to
    // report `GetSize()`.
    let raw = is_raw_image(path);
    let mut summary = if raw && read_opts.any_enabled() {
        crate::image_metadata::probe_metadata_from_path_without_wic(path, &read_opts)
    } else {
        ImageMetadataSummary::default()
    };

    let (raw_width, raw_height) = if raw {
        probe_raw_dimensions_with_orientation(path, &mut summary, &probe_opts)?
    } else {
        probe_raw_dimensions(path)?
    };

    let mut dims = ProbedImageDims {
        raw_width,
        raw_height,
        display_width: raw_width,
        display_height: raw_height,
        ..ProbedImageDims::default()
    };
    let mut visual = EffectiveVisualMetadata::default();

    if read_opts.any_enabled() {
        // Non-RAW containers get their summary here; RAW already parsed it above.
        if !raw {
            summary = probe_metadata_from_path(path, &read_opts);
        }

        let (exif_orientation, xmp_orientation) = summary_orientations(&summary, &probe_opts);
        dims.exif_orientation = exif_orientation;
        dims.xmp_orientation = xmp_orientation;
        dims.has_icc_profile = opts.icc && summary.icc.is_some();
        if let Some((crop_w, crop_h)) =
            summary_crop_display_dims(&summary, &probe_opts, raw_width, raw_height)
        {
            dims.has_xmp_crop = true;
            dims.crop_width = crop_w;
            dims.crop_height = crop_h;
        }
        if probe_opts.xmp_adjustments {
            dims.has_xmp_adjustments = summary
                .xmp
                .as_ref()
                .is_some_and(|xmp| xmp.adjustments.is_some());
        }

        dims.probed_flags = probe_opts.dimension_probe_flags();
        // `read_opts` (not the dimension subset) so an enabled ICC profile survives: it does
        // not change dimensions but decoders must still apply it.
        visual = effective_visual_metadata(&summary, &read_opts);
        let (display_width, display_height) =
            crate::image_metadata::effective_display_dims(raw_width, raw_height, &visual);
        dims.display_width = display_width;
        dims.display_height = display_height;
    }

    Some(ProbedImage { dims, visual })
}

/// Stored frame dimensions for a RAW container, plus the WIC orientation when the container
/// parsers left it unknown: one WIC decoder open answers both (`want_orientation` is false
/// when `summary` already carries an orientation, which skips the metadata query). The
/// orientation is merged into `summary` exactly where `merge_wic_raw_fallback` puts it.
/// Falls back to `imagesize` when WIC fails or reports 0x0.
fn probe_raw_dimensions_with_orientation(
    path: &Path,
    summary: &mut ImageMetadataSummary,
    opts: &MetadataOptions,
) -> Option<(u32, u32)> {
    let (exif_orientation, xmp_orientation) = summary_orientations(summary, opts);
    let want_orientation = (opts.exif || (opts.xmp && opts.xmp_orientation))
        && exif_orientation == 0
        && xmp_orientation == 0;

    if let Ok(info) = probe_wic_raw_dim_and_orientation(path, want_orientation) {
        if want_orientation {
            if let Some(orientation) = info.orientation {
                match &mut summary.exif {
                    Some(exif) if exif.orientation.is_none() => {
                        exif.orientation = Some(orientation)
                    }
                    Some(_) => {}
                    None => {
                        summary.exif = Some(ExifSummary {
                            orientation: Some(orientation),
                            ..ExifSummary::default()
                        })
                    }
                }
            }
        }
        if info.width > 0 && info.height > 0 {
            return Some((info.width, info.height));
        }
    }

    probe_imagesize_dimensions(path)
}

/// Stored frame dimensions: WIC for RAW containers (the same codec the decode path uses),
/// `imagesize` for everything else.
pub(crate) fn probe_raw_dimensions(path: &Path) -> Option<(u32, u32)> {
    // RAW containers are often not understood by `imagesize` (CR3 is ISO-BMFF, RAF has its
    // own header), and the WIC codec is the same one the decode path uses, so their answer
    // cannot disagree with what actually gets decoded.
    if is_raw_image(path) {
        if let Ok((width, height)) = probe_wic_raw_dimensions(path) {
            if width > 0 && height > 0 {
                return Some((width, height));
            }
        }
    }

    probe_imagesize_dimensions(path)
}

/// `imagesize` crate header parse; rejects zero or >u32 dimensions.
fn probe_imagesize_dimensions(path: &Path) -> Option<(u32, u32)> {
    let size = imagesize::size(path).ok()?;
    let width = u32::try_from(size.width).ok()?;
    let height = u32::try_from(size.height).ok()?;

    if width == 0 || height == 0 {
        return None;
    }

    Some((width, height))
}
