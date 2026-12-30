//! The `zune-image` static decode path and its options.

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
use zune_core::bit_depth::BitDepth;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_core::result::DecodingResult;
use zune_image::image::Image as ZuneImage;

/// `true` when the extension belongs to `ZUNE_STATIC_EXTENSIONS` (jpg/jpeg/png/bmp/psd); the
/// `image` crate handles the rest (WebP fallback, ICO, TIFF).
pub(crate) fn should_decode_static_with_zune(path: &Path) -> bool {
    extension_matches(path, ZUNE_STATIC_EXTENSIONS)
}

/// Decoder options shared by the direct fast paths and the generic zune-image path: fast
/// mode, inflate bounded by `max_alloc_usize`, PNG animation disabled (static first frame
/// only), JPEG output forced to RGBA, and width/height caps from the header (0 = probe
/// failed, leave uncapped).
pub(crate) fn static_zune_decoder_options(
    path: &Path,
    max_alloc_usize: usize,
    width: u32,
    height: u32,
) -> DecoderOptions {
    let mut options = DecoderOptions::new_fast()
        .inflate_set_limit(max_alloc_usize)
        // For static loading we only need the first frame (if any).
        .png_set_decode_animated(false);

    if extension_matches(path, ZUNE_JPEG_EXTENSIONS) {
        options = options.jpeg_set_out_colorspace(ColorSpace::RGBA);
    }

    if width > 0 {
        options = options.set_max_width(width as usize);
    }
    if height > 0 {
        options = options.set_max_height(height as usize);
    }

    options
}

pub(crate) fn decode_static_with_zune_limits(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    // Size decode limits from the container header (fast, no full decode) to keep
    // throughput high while still bounding decode memory. These are the *stored* frame
    // dimensions: the decoder sees the unrotated bitstream, so an oriented display size
    // would reject a portrait-tagged landscape image.
    let (w, h) = probe_raw_dimensions(path).unwrap_or((0, 0));

    // Reject a bomb from the header alone: the allocation happens inside zune.
    if let Some(err) = decode_budget_error(w, h) {
        return Err(err);
    }

    let max_alloc = decode_alloc_budget(w, h);
    let max_alloc_usize = usize::try_from(max_alloc).unwrap_or(usize::MAX);

    let options = static_zune_decoder_options(path, max_alloc_usize, w, h);

    // One oversized decode at a time: a 200 MP frame is most of a gigabyte, and masonry decodes
    // tiles in parallel. The permit is held until the pixels are out.
    let _large = LargeDecodePermit::for_dimensions(w, h);

    // Fast paths for the two common static formats: decode interleaved RGBA straight out of
    // zune-jpeg / zune-png instead of letting zune-image deinterleave the frame into planar
    // channels, convert colours there and re-interleave it with `flatten_to_u8`. Anything
    // these paths do not handle (unexpected colourspace/buffer, 16-bit PNG, decoder error)
    // falls through to the generic zune-image path so its pixel values and errors stay exact.
    let direct = if extension_matches(path, ZUNE_JPEG_EXTENSIONS) {
        decode_static_jpeg_direct(path, options)
    } else if extension_is(path, "png") {
        decode_static_png_direct(path, options)
    } else {
        Ok(None)
    };
    if let Ok(Some((width, height, pixels))) = direct {
        check_decoded_buffer_len(pixels.len())?;
        return Ok((width, height, pixels));
    }

    decode_static_with_zune_image(path, options)
}

/// Generic `zune-image` static decode with planar deinterleave, RGBA conversion and
/// re-interleave. The enabled codecs are JPEG/PNG/BMP/PSD only; zune-image's WebP codec is
/// deliberately not compiled in (see Cargo.toml).
fn decode_static_with_zune_image(
    path: &Path,
    options: DecoderOptions,
) -> Result<(u32, u32, Vec<u8>), String> {
    let reader = open_media_reader(path)?;
    let mut img = ZuneImage::read(reader, options)
        .map_err(|e| format!("Failed to load image with zune-image: {}", e))?;

    img.convert_color(ColorSpace::RGBA)
        .map_err(|e| format!("Failed to convert decoded image to RGBA: {}", e))?;

    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("Decoded image has invalid dimensions".to_string());
    }

    let width = u32::try_from(w).map_err(|_| "Decoded image width too large".to_string())?;
    let height = u32::try_from(h).map_err(|_| "Decoded image height too large".to_string())?;
    // A decoder may ignore the header it was validated against; bound the real output too.
    if let Some(err) = decode_budget_error(width, height) {
        return Err(err);
    }

    let pixels = img
        .flatten_to_u8()
        .into_iter()
        .next()
        .ok_or_else(|| "Decoded image had no pixel data".to_string())?;

    let expected_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Decoded image size overflow".to_string())?;

    if pixels.len() != expected_len {
        return Err(format!(
            "Decoded pixel buffer size mismatch: expected {}, got {}",
            expected_len,
            pixels.len()
        ));
    }
    check_decoded_buffer_len(pixels.len())?;

    Ok((width, height, pixels))
}

/// Decodes a JPEG straight to interleaved RGBA with `zune-jpeg` using the shared options
/// (zune-image's JPEG codec is a re-export of the same decoder). Returns `Ok(None)` on
/// anything unusual (non-RGBA output, missing dims, short buffer) so the caller falls back
/// to the generic path; header and decoded dims are both budget-checked.
pub(crate) fn decode_static_jpeg_direct(
    path: &Path,
    options: DecoderOptions,
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    let media = open_media_bytes(path)?;
    let reader = Cursor::new(media.as_slice());
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(reader, options);
    decoder
        .decode_headers()
        .map_err(|e| format!("Failed to load image with zune-image: {}", e))?;
    if decoder.output_colorspace() != Some(ColorSpace::RGBA) {
        return Ok(None);
    }
    let Some((w, h)) = decoder.dimensions() else {
        return Ok(None);
    };
    if w == 0 || h == 0 {
        return Err("Decoded image has invalid dimensions".to_string());
    }
    let width = u32::try_from(w).map_err(|_| "Decoded image width too large".to_string())?;
    let height = u32::try_from(h).map_err(|_| "Decoded image height too large".to_string())?;
    // Bound the dimensions the decoder actually read, not only the header guess.
    if let Some(err) = decode_budget_error(width, height) {
        return Err(err);
    }
    let pixels = decoder
        .decode()
        .map_err(|e| format!("Failed to load image with zune-image: {}", e))?;
    let expected_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Decoded image size overflow".to_string())?;
    if pixels.len() != expected_len {
        return Ok(None);
    }
    Ok(Some((width, height, pixels)))
}

/// Decodes an 8-bit PNG straight to interleaved RGBA with `zune-png`, expanding RGB / Luma /
/// LumaA with the same channel rules `zune-image`'s RGBA conversion uses (RGB gains opaque
/// alpha, Luma is replicated, LumaA is replicated carrying its alpha). 16-bit PNGs and
/// anything unexpected return `Ok(None)` so the generic path keeps its exact pixels.
pub(crate) fn decode_static_png_direct(
    path: &Path,
    options: DecoderOptions,
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    let media = open_media_bytes(path)?;
    let reader = Cursor::new(media.as_slice());
    let mut decoder = zune_png::PngDecoder::new_with_options(reader, options);
    if decoder.decode_headers().is_err() {
        return Ok(None);
    }
    // Only 8-bit frames: zune-image's 16-bit -> 8-bit depth conversion (÷257) differs from
    // zune-png's strip-to-8-bit (top byte), so 16-bit PNGs stay on the generic path.
    if decoder.depth() != Some(BitDepth::Eight) {
        return Ok(None);
    }
    let Some(colorspace) = decoder.colorspace() else {
        return Ok(None);
    };
    if !matches!(
        colorspace,
        ColorSpace::RGBA | ColorSpace::RGB | ColorSpace::Luma | ColorSpace::LumaA
    ) {
        return Ok(None);
    }
    let Some((w, h)) = decoder.dimensions() else {
        return Ok(None);
    };
    if w == 0 || h == 0 {
        return Err("Decoded image has invalid dimensions".to_string());
    }
    let width = u32::try_from(w).map_err(|_| "Decoded image width too large".to_string())?;
    let height = u32::try_from(h).map_err(|_| "Decoded image height too large".to_string())?;
    // Bound the dimensions the decoder actually read, not only the header guess.
    if let Some(err) = decode_budget_error(width, height) {
        return Err(err);
    }
    let decoded = decoder
        .decode()
        .map_err(|e| format!("Failed to load image with zune-image: {}", e))?;
    let DecodingResult::U8(data) = decoded else {
        return Ok(None);
    };
    let Some(pixels) = expand_png_u8_to_rgba(colorspace, w, h, data) else {
        return Ok(None);
    };
    Ok(Some((width, height, pixels)))
}

/// Expands an 8-bit decoded PNG buffer to interleaved RGBA, mirroring the channel rules of
/// `zune_image`'s `ColorspaceConv::to(RGBA)`.
fn expand_png_u8_to_rgba(
    colorspace: ColorSpace,
    width: usize,
    height: usize,
    data: Vec<u8>,
) -> Option<Vec<u8>> {
    let pixels = width.checked_mul(height)?;
    match colorspace {
        ColorSpace::RGBA => (data.len() == pixels.checked_mul(4)?).then_some(data),
        ColorSpace::RGB => {
            if data.len() != pixels.checked_mul(3)? {
                return None;
            }
            // Expand four RGB pixels per 12-byte chunk (one 16-byte store) so LLVM can
            // vectorize the widening; the remainder (0-3 pixels) is handled 3 bytes at a time.
            let mut out = Vec::with_capacity(pixels * 4);
            let mut chunks = data.chunks_exact(12);
            for c in &mut chunks {
                out.extend_from_slice(&[
                    c[0], c[1], c[2], 255, c[3], c[4], c[5], 255, c[6], c[7], c[8], 255, c[9],
                    c[10], c[11], 255,
                ]);
            }
            for px in chunks.remainder().chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            Some(out)
        }
        ColorSpace::Luma => {
            if data.len() != pixels {
                return None;
            }
            let mut out = vec![0u8; pixels * 4];
            for (out_px, &l) in out.chunks_exact_mut(4).zip(data.iter()) {
                out_px[0] = l;
                out_px[1] = l;
                out_px[2] = l;
                out_px[3] = 255;
            }
            Some(out)
        }
        ColorSpace::LumaA => {
            if data.len() != pixels.checked_mul(2)? {
                return None;
            }
            let mut out = vec![0u8; pixels * 4];
            for (out_px, la) in out.chunks_exact_mut(4).zip(data.chunks_exact(2)) {
                let l = la[0];
                out_px[0] = l;
                out_px[1] = l;
                out_px[2] = l;
                out_px[3] = la[1];
            }
            Some(out)
        }
        _ => None,
    }
}
