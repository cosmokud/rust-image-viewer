//! Optional native `libjpeg-turbo` decoder (`turbojpeg` feature) with IDCT scaling.

use super::*;

use std::path::Path;
use turbojpeg::{Decompressor, Image, PixelFormat, ScalingFactor};

/// Decodes a JPEG via `libjpeg-turbo` using `1/8`, `1/4`, `1/2`, or `1/1` IDCT scaling.
///
/// Returns `(source_width, source_height, out_width, out_height, unmultiplied_rgba)`.
///
/// Budget and large-decode gating use the *source* dims (header-declared, attacker
/// controlled); the scaling factor is set before decompress so a huge JPEG is never decoded
/// at full size when a coarser IDCT step still covers the target texture side. Any error
/// makes `decode_static_primary` fall through to the zune/`image` path.
pub(crate) fn decode_jpeg_with_turbojpeg(
    path: &Path,
    max_texture_side: Option<u32>,
) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
    let data = std::fs::read(path).map_err(|e| format!("Failed to read JPEG file: {}", e))?;
    let mut decompressor =
        Decompressor::new().map_err(|e| format!("Failed to create turbojpeg decompressor: {e}"))?;

    let header = decompressor
        .read_header(&data)
        .map_err(|e| format!("Failed to read JPEG header with turbojpeg: {e}"))?;
    let src_w = u32::try_from(header.width)
        .ok()
        .filter(|&w| w > 0)
        .ok_or_else(|| "Invalid JPEG width".to_string())?;
    let src_h = u32::try_from(header.height)
        .ok()
        .filter(|&h| h > 0)
        .ok_or_else(|| "Invalid JPEG height".to_string())?;

    if let Some(err) = decode_budget_error(src_w, src_h) {
        return Err(err);
    }

    let factor = select_idct_scaling_factor(src_w, src_h, max_texture_side, header.is_lossless);
    if factor != ScalingFactor::ONE {
        decompressor
            .set_scaling_factor(factor)
            .map_err(|e| format!("Failed to set turbojpeg scaling factor: {e}"))?;
    }

    let scaled = header.scaled(factor);
    let out_w = u32::try_from(scaled.width)
        .ok()
        .filter(|&w| w > 0)
        .ok_or_else(|| "Invalid scaled JPEG width".to_string())?;
    let out_h = u32::try_from(scaled.height)
        .ok()
        .filter(|&h| h > 0)
        .ok_or_else(|| "Invalid scaled JPEG height".to_string())?;

    let pitch = (out_w as usize)
        .checked_mul(4)
        .ok_or_else(|| "JPEG stride overflow".to_string())?;
    let buf_len = pitch
        .checked_mul(out_h as usize)
        .ok_or_else(|| "JPEG buffer size overflow".to_string())?;
    check_decoded_buffer_len(buf_len)?;

    let _large = LargeDecodePermit::for_dimensions(src_w, src_h);

    let mut image = Image {
        pixels: vec![0u8; buf_len],
        width: out_w as usize,
        pitch,
        height: out_h as usize,
        format: PixelFormat::RGBA,
    };
    decompressor
        .decompress(&data, image.as_deref_mut())
        .map_err(|e| format!("Failed to decode JPEG with turbojpeg: {e}"))?;

    Ok((src_w, src_h, out_w, out_h, image.pixels))
}

/// Smallest IDCT step (`1/8`, then `1/4`, `1/2`) whose scaled dims cover
/// `target_dimensions(src, max_side)`; `1/1` when lossless, no side limit, already fits, or
/// no coarser step is big enough. `factor.scale` / `header.scaled` both ceil.
fn select_idct_scaling_factor(
    src_w: u32,
    src_h: u32,
    max_texture_side: Option<u32>,
    is_lossless: bool,
) -> ScalingFactor {
    if is_lossless {
        return ScalingFactor::ONE;
    }
    let Some(max_side) = max_texture_side.filter(|&s| s > 0) else {
        return ScalingFactor::ONE;
    };
    if src_w <= max_side && src_h <= max_side {
        return ScalingFactor::ONE;
    }

    let (target_w, target_h) = LoadedImage::target_dimensions(src_w, src_h, Some(max_side));
    for factor in [
        ScalingFactor::ONE_EIGHTH,
        ScalingFactor::ONE_QUARTER,
        ScalingFactor::ONE_HALF,
    ] {
        let sw = factor.scale(src_w as usize) as u32;
        let sh = factor.scale(src_h as usize) as u32;
        if sw >= target_w && sh >= target_h {
            return factor;
        }
    }

    ScalingFactor::ONE
}
