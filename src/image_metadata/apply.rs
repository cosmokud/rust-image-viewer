//! Pixel-level application of orientation, ICC profiles and XMP adjustments.
//!
//! XMP order is fixed: crop first (fractions of the *oriented* frame, so callers orient
//! before cropping), then tonal grading, then the small-angle rotation.

use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

use super::types::{EffectiveVisualMetadata, XmpAdjustments};

/// Pixel cap for the rotation output, checked before allocating (128M px = 512 MiB as RGBA8).
const MAX_ROTATED_PIXELS: u64 = 128 * 1024 * 1024;

/// Width/height after applying EXIF orientation (5..=8 swap the axes; other values pass
/// through unchanged).
pub fn apply_orientation_dims(w: u32, h: u32, orientation: u8) -> (u32, u32) {
    if (5..=8).contains(&orientation) {
        (h, w)
    } else {
        (w, h)
    }
}

/// Display dimensions after orientation, then a usable XMP crop. Invalid crops (non-finite,
/// outside 0..=1, inverted) are ignored rather than clamped; zero dims collapse to (1, 1).
pub fn effective_display_dims(
    raw_w: u32,
    raw_h: u32,
    visual: &EffectiveVisualMetadata,
) -> (u32, u32) {
    let (w, h) = apply_orientation_dims(raw_w, raw_h, visual.orientation);
    if w == 0 || h == 0 {
        return (1, 1);
    }
    if let Some(adj) = &visual.xmp_adjustments {
        if let Some(dims) = xmp_crop_display_dims(raw_w, raw_h, visual.orientation, adj) {
            return dims;
        }
    }
    (w, h)
}

/// Final display dimensions for an orientation plus a valid XMP crop, or `None` when the
/// adjustments carry no usable crop.
///
/// Computes `round(dim * (right - left))`, while `crop_rgba` uses
/// `ceil(right * dim) - floor(left * dim)`; the two can differ by a few pixels on fractional
/// edges (64 px at 0.2..0.8 -> 38 vs 40), so keep them in sync when touching either.
pub fn xmp_crop_display_dims(
    raw_w: u32,
    raw_h: u32,
    orientation: u8,
    adj: &XmpAdjustments,
) -> Option<(u32, u32)> {
    if !adj.has_crop {
        return None;
    }
    let (w, h) = apply_orientation_dims(raw_w, raw_h, orientation);
    if w == 0 || h == 0 {
        return None;
    }
    let (left, top, right, bottom) = normalized_crop(adj)?;
    let cw = ((f64::from(w) * f64::from(right - left)).round() as u32).max(1);
    let ch = ((f64::from(h) * f64::from(bottom - top)).round() as u32).max(1);
    Some((cw.min(w), ch.min(h)))
}

/// Applies EXIF orientation 1..=8 to an RGBA8 buffer, returning `(pixels, width, height)`.
/// Out-of-range orientation, zero dims or a buffer not exactly `w * h * 4` pass through
/// untouched; 5..=8 swap the dimensions.
///
/// The one implementation of the EXIF transform: the thumbnail fast-path and the static
/// decoders all go through it.
pub fn apply_orientation_rgba8(
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    orientation: u8,
) -> (Vec<u8>, u32, u32) {
    let w = w as usize;
    let h = h as usize;
    if orientation <= 1 || orientation > 8 || w == 0 || h == 0 || pixels.len() != w * h * 4 {
        return (pixels, w as u32, h as u32);
    }

    let (new_w, new_h) = if matches!(orientation, 5..=8) {
        (h, w)
    } else {
        (w, h)
    };
    let mut out = vec![0u8; new_w * new_h * 4];

    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let src = (y * w + x) * 4;
            let dst = (ny * new_w + nx) * 4;
            out[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
        }
    }

    (out, new_w as u32, new_h as u32)
}

/// Transforms RGBA8 pixels from an embedded ICC profile into sRGB.
///
/// Returns `Ok(false)` when the profile is valid but its colour model cannot be applied to
/// RGBA data (e.g. CMYK); pixels are then left untouched. Invalid profiles, invalid dims or a
/// buffer-size mismatch return `Err`, also leaving pixels untouched. Gray profiles are fed the
/// BT.709 luma of each pixel's RGB plus its alpha and only write back RGB; alpha survives both
/// paths.
pub fn apply_icc_to_srgb_rgba8(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    icc_bytes: &[u8],
) -> Result<bool, String> {
    if width == 0 || height == 0 {
        return Err("empty image dimensions".to_string());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if pixels.len() != expected {
        return Err("pixel buffer size does not match dimensions".to_string());
    }
    let source = ColorProfile::new_from_slice(icc_bytes)
        .map_err(|error| format!("invalid ICC profile: {error}"))?;
    let destination = ColorProfile::new_srgb();
    let options = TransformOptions::default();

    match source.color_space {
        DataColorSpace::Rgb => {
            let transform = source
                .create_transform_8bit(Layout::Rgba, &destination, Layout::Rgba, options)
                .map_err(|error| format!("unsupported ICC transform: {error}"))?;
            let mut out = vec![0u8; pixels.len()];
            transform
                .transform(pixels, &mut out)
                .map_err(|error| format!("ICC transform failed: {error}"))?;
            pixels.copy_from_slice(&out);
            Ok(true)
        }
        DataColorSpace::Gray => {
            let mut gray_alpha = Vec::with_capacity(pixels.len() / 2);
            for pixel in pixels.as_chunks::<4>().0 {
                let luma = (0.2126 * f32::from(pixel[0])
                    + 0.7152 * f32::from(pixel[1])
                    + 0.0722 * f32::from(pixel[2]))
                .round()
                .clamp(0.0, 255.0) as u8;
                gray_alpha.push(luma);
                gray_alpha.push(pixel[3]);
            }
            let transform = source
                .create_transform_8bit(Layout::GrayAlpha, &destination, Layout::Rgba, options)
                .map_err(|error| format!("unsupported gray ICC transform: {error}"))?;
            let mut out = vec![0u8; pixels.len()];
            transform
                .transform(&gray_alpha, &mut out)
                .map_err(|error| format!("ICC transform failed: {error}"))?;
            for (pixel, converted) in pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(out.as_chunks::<4>().0)
            {
                pixel[0] = converted[0];
                pixel[1] = converted[1];
                pixel[2] = converted[2];
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Best-effort XMP crop -> tonal -> small-angle rotation. Never panics and never emits NaN;
/// non-finite fields are treated as neutral and a mismatched buffer is returned unchanged.
pub fn apply_xmp_adjustments_rgba8(
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    adj: &XmpAdjustments,
) -> (Vec<u8>, u32, u32) {
    let (pixels, w, h) = apply_xmp_crop_rgba8(pixels, w, h, adj);
    apply_xmp_tonal_rgba8(pixels, w, h, adj)
}

/// The crop half of the XMP adjustments, meant to run on full-resolution pixels after
/// orientation (fractions are relative to the oriented frame, mirroring
/// `xmp_crop_display_dims`) so the kept region keeps its detail before any downscale.
pub fn apply_xmp_crop_rgba8(
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    adj: &XmpAdjustments,
) -> (Vec<u8>, u32, u32) {
    if w == 0 || h == 0 || pixels.len() != (w as usize) * (h as usize) * 4 {
        return (pixels, w, h);
    }
    if !adj.has_crop {
        return (pixels, w, h);
    }
    let Some((left, top, right, bottom)) = normalized_crop(adj) else {
        return (pixels, w, h);
    };
    crop_rgba(&pixels, w, h, left, top, right, bottom)
}

/// The tonal (and small-angle rotation) half of the XMP adjustments. Cheap enough to run after
/// a downscale, where it touches far fewer pixels. Grading runs before rotation; rotation is
/// skipped when the angle is non-finite or `<= 0.01` degrees and clamped to +/-45 degrees.
pub fn apply_xmp_tonal_rgba8(
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    adj: &XmpAdjustments,
) -> (Vec<u8>, u32, u32) {
    if w == 0 || h == 0 || pixels.len() != (w as usize) * (h as usize) * 4 {
        return (pixels, w, h);
    }
    let mut out = pixels;
    apply_tonal_adjustments(&mut out, adj);
    let (mut width, mut height) = (w, h);
    if let Some(angle) = adj.crop_angle {
        if angle.is_finite() && angle.abs() > 0.01 {
            if let Some((rotated, rw, rh)) =
                rotate_rgba(&out, width, height, angle.clamp(-45.0, 45.0))
            {
                out = rotated;
                width = rw;
                height = rh;
            }
        }
    }
    (out, width, height)
}

// Invariant: all four bounds finite, within 0..=1, non-empty (right > left, bottom > top);
// anything else returns None and callers skip the crop.
fn normalized_crop(adj: &XmpAdjustments) -> Option<(f32, f32, f32, f32)> {
    let left = finite(adj.crop_left)?;
    let top = finite(adj.crop_top)?;
    let right = finite(adj.crop_right)?;
    let bottom = finite(adj.crop_bottom)?;
    if !(0.0..=1.0).contains(&left)
        || !(0.0..=1.0).contains(&top)
        || !(0.0..=1.0).contains(&right)
        || !(0.0..=1.0).contains(&bottom)
    {
        return None;
    }
    if right <= left || bottom <= top {
        return None;
    }
    Some((left, top, right, bottom))
}

fn finite(value: Option<f32>) -> Option<f32> {
    value.filter(|v| v.is_finite())
}

// Non-finite -> 0; clamps to 0..=1 before rounding so NaN/out-of-range never escape.
fn unit_to_u8(value: f32) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

// Units: exposure in stops (2^exposure, clamped +/-5); contrast/highlights/shadows/saturation/
// vibrance/tint are percent / 100 clamped to +/-1; temperature is Kelvin relative to 6500 K
// (scaled /6500); tint is scaled /150. Non-finite fields fall back to neutral. Luma weights
// are BT.709 (0.2126/0.7152/0.0722); grayscale runs last using the post-temperature luma.
fn apply_tonal_adjustments(pixels: &mut [u8], adj: &XmpAdjustments) {
    let exposure = finite(adj.exposure)
        .map(|v| v.clamp(-5.0, 5.0))
        .unwrap_or(0.0);
    let exposure_mul = 2f32.powf(exposure);
    let contrast = finite(adj.contrast)
        .map(|v| (v / 100.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let contrast_mul = 1.0 + contrast * 0.5;
    let highlights = finite(adj.highlights)
        .map(|v| (v / 100.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let shadows = finite(adj.shadows)
        .map(|v| (v / 100.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let saturation = finite(adj.saturation)
        .map(|v| (v / 100.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let vibrance = finite(adj.vibrance)
        .map(|v| (v / 100.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let temperature = finite(adj.temperature)
        .map(|v| ((v - 6500.0) / 6500.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let tint = finite(adj.tint)
        .map(|v| (v / 150.0).clamp(-1.0, 1.0))
        .unwrap_or(0.0);
    let grayscale = adj.grayscale;
    let neutral = exposure == 0.0
        && contrast == 0.0
        && highlights == 0.0
        && shadows == 0.0
        && saturation == 0.0
        && vibrance == 0.0
        && temperature == 0.0
        && tint == 0.0
        && !grayscale;
    if neutral {
        return;
    }

    for pixel in pixels.as_chunks_mut::<4>().0 {
        let mut r = f32::from(pixel[0]) / 255.0;
        let mut g = f32::from(pixel[1]) / 255.0;
        let mut b = f32::from(pixel[2]) / 255.0;

        r *= exposure_mul;
        g *= exposure_mul;
        b *= exposure_mul;

        r = (r - 0.5) * contrast_mul + 0.5;
        g = (g - 0.5) * contrast_mul + 0.5;
        b = (b - 0.5) * contrast_mul + 0.5;

        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if shadows != 0.0 {
            let weight = (1.0 - luma).clamp(0.0, 1.0);
            let amount = shadows * weight * weight * 0.5;
            r += amount * (1.0 - r);
            g += amount * (1.0 - g);
            b += amount * (1.0 - b);
        }
        if highlights != 0.0 {
            let weight = luma.clamp(0.0, 1.0);
            let amount = highlights * weight * weight * 0.5;
            r += amount * (1.0 - r);
            g += amount * (1.0 - g);
            b += amount * (1.0 - b);
        }

        r *= 1.0 + temperature * 0.1 + tint * 0.05;
        g *= 1.0 - tint * 0.1;
        b *= 1.0 - temperature * 0.1 + tint * 0.05;

        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let chroma = (max - min).clamp(0.0, 1.0);
        let sat_factor = (1.0 + saturation + vibrance * (1.0 - chroma)).clamp(0.0, 3.0);
        r = luma + (r - luma) * sat_factor;
        g = luma + (g - luma) * sat_factor;
        b = luma + (b - luma) * sat_factor;

        if grayscale {
            r = luma;
            g = luma;
            b = luma;
        }

        pixel[0] = unit_to_u8(r);
        pixel[1] = unit_to_u8(g);
        pixel[2] = unit_to_u8(b);
    }
}

// Pixel bounds: x0 = floor(left * w), x1 = ceil(right * w) (clamped to at least x0 + 1 and at
// most w), likewise y. `xmp_crop_display_dims` rounds the width fraction instead, so the two
// can disagree by a few pixels on fractional edges.
fn crop_rgba(
    pixels: &[u8],
    w: u32,
    h: u32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> (Vec<u8>, u32, u32) {
    let x0 = ((left * w as f32).floor() as i64).clamp(0, i64::from(w) - 1) as u32;
    let y0 = ((top * h as f32).floor() as i64).clamp(0, i64::from(h) - 1) as u32;
    let x1 = ((right * w as f32).ceil() as i64).clamp(i64::from(x0) + 1, i64::from(w)) as u32;
    let y1 = ((bottom * h as f32).ceil() as i64).clamp(i64::from(y0) + 1, i64::from(h)) as u32;
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    for y in 0..ch {
        let src_start = (((y0 + y) as usize) * (w as usize) + x0 as usize) * 4;
        let dst_start = (y as usize) * (cw as usize) * 4;
        let len = (cw as usize) * 4;
        if let (Some(src), Some(dst)) = (
            pixels.get(src_start..src_start + len),
            out.get_mut(dst_start..dst_start + len),
        ) {
            dst.copy_from_slice(src);
        }
    }
    (out, cw, ch)
}

// Inverse-maps destination pixels around the center with bilinear sampling of straight
// (non-premultiplied) RGBA; samples outside the source stay transparent black. Returns None
// when the output would exceed MAX_ROTATED_PIXELS so the caller keeps the unrotated buffer.
fn rotate_rgba(pixels: &[u8], w: u32, h: u32, angle_deg: f32) -> Option<(Vec<u8>, u32, u32)> {
    let angle = angle_deg.to_radians();
    let cos = angle.cos();
    let sin = angle.sin();
    let abs_cos = cos.abs();
    let abs_sin = sin.abs();
    let nw = ((w as f32 * abs_cos + h as f32 * abs_sin).ceil() as u64).max(1);
    let nh = ((w as f32 * abs_sin + h as f32 * abs_cos).ceil() as u64).max(1);
    if nw.checked_mul(nh)? > MAX_ROTATED_PIXELS {
        return None;
    }
    let nw = nw as u32;
    let nh = nh as u32;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let ncx = nw as f32 / 2.0;
    let ncy = nh as f32 / 2.0;
    for ny in 0..nh {
        for nx in 0..nw {
            let dx = nx as f32 + 0.5 - ncx;
            let dy = ny as f32 + 0.5 - ncy;
            let sx = cos * dx + sin * dy + cx - 0.5;
            let sy = -sin * dx + cos * dy + cy - 0.5;
            if sx < 0.0 || sy < 0.0 || sx > (w - 1) as f32 || sy > (h - 1) as f32 {
                continue;
            }
            let x0 = sx.floor() as u32;
            let y0 = sy.floor() as u32;
            let x1 = (x0 + 1).min(w - 1);
            let y1 = (y0 + 1).min(h - 1);
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let dst = ((ny as usize) * (nw as usize) + nx as usize) * 4;
            for channel in 0..4 {
                let sample = |x: u32, y: u32| -> f32 {
                    let index = ((y as usize) * (w as usize) + x as usize) * 4 + channel;
                    pixels.get(index).map(|v| f32::from(*v)).unwrap_or(0.0)
                };
                let top = sample(x0, y0) * (1.0 - fx) + sample(x1, y0) * fx;
                let bottom = sample(x0, y1) * (1.0 - fx) + sample(x1, y1) * fx;
                let value = top * (1.0 - fy) + bottom * fy;
                out[dst + channel] = unit_to_u8(value / 255.0);
            }
        }
    }
    Some((out, nw, nh))
}
