//! Embedded EXIF thumbnail extraction fast-path (IFD1 JPEG thumbnails via `kamadak-exif`).

use super::*;

use crate::image_metadata::MetadataOptions;
use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_image::image::Image as ZuneImage;

/// Cap JPEG header scan so files without EXIF do not force a multi-megabyte scan.
const EXIF_HEADER_READ_LIMIT_BYTES: u64 = 256 * 1024;
/// Upper bound for embedded IFD1 JPEG thumbnails.
const MAX_EXIF_THUMBNAIL_BYTES: usize = 512 * 1024;
/// Minimum long side for an embedded thumbnail to be useful without blur.
const MIN_EXIF_THUMBNAIL_LONG_SIDE: u32 = 32;
/// Maximum preview target side eligible for the EXIF thumbnail fast-path.
pub(crate) const MAX_EXIF_THUMBNAIL_TARGET_SIDE: u32 = 512;

/// Attempts to decode an embedded IFD1 JPEG thumbnail for small previews
/// (`max_texture_side` in `1..=MAX_EXIF_THUMBNAIL_TARGET_SIDE`). Returns `(source_w, source_h,
/// out_w, out_h, rgba)` with `source_*` = the primary's *display* dims (orientation/crop from
/// `opts`). Bails (`None`) unless `opts.exif` is on, the path is JPEG, `opts.makernotes` is
/// off, the primary's raw size fits the decode budget, and the primary carries none of the
/// metadata the thumbnail cannot reproduce: ICC (`opts.icc`), XMP orientation override
/// (`opts.xmp && opts.xmp_orientation`) or XMP adjustments (`opts.xmp && opts.xmp_adjustments`).
pub(crate) fn try_load_exif_thumbnail(
    path: &Path,
    max_texture_side: u32,
    downscale_filter: FilterType,
    opts: &MetadataOptions,
) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    if !opts.exif {
        return None;
    }
    if max_texture_side == 0 || max_texture_side > MAX_EXIF_THUMBNAIL_TARGET_SIDE {
        return None;
    }
    if !extension_matches(path, ZUNE_JPEG_EXTENSIONS) {
        return None;
    }

    let probed = probe_image(path, opts)?;
    let dims = probed.dims;
    if opts.makernotes
        || (opts.icc && dims.has_icc_profile)
        || (opts.xmp && opts.xmp_orientation && dims.xmp_orientation != 0)
        || (opts.xmp && opts.xmp_adjustments && dims.has_xmp_adjustments)
    {
        return None;
    }

    if decode_budget_error(dims.raw_width, dims.raw_height).is_some() {
        return None;
    }

    // The aspect check compares oriented sizes: an Orientation 6 primary is tall on screen
    // even though its stored frame is wide.
    let source_w = dims.display_width;
    let source_h = dims.display_height;
    let (target_w, target_h) =
        LoadedImage::target_dimensions(source_w, source_h, Some(max_texture_side));
    let target_long = target_w.max(target_h);

    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file.take(EXIF_HEADER_READ_LIMIT_BYTES));
    let (thumb_w, thumb_h, thumb_pixels) = extract_exif_thumbnail_rgba_from_reader(
        &mut reader,
        Some((source_w, source_h, target_long)),
    )?;

    let (out_w, out_h, out_pixels) = if (thumb_w, thumb_h) != (target_w, target_h) {
        let resized = resize_rgba(
            thumb_w,
            thumb_h,
            &thumb_pixels,
            target_w,
            target_h,
            downscale_filter,
        )
        .ok()?;
        (target_w, target_h, resized)
    } else {
        (thumb_w, thumb_h, thumb_pixels)
    };

    check_decoded_buffer_len(out_pixels.len()).ok()?;
    Some((source_w, source_h, out_w, out_h, out_pixels))
}

/// Extracts and decodes the IFD1 embedded JPEG thumbnail from a container stream.
///
/// Orientation is the IFD1 tag, falling back to the primary's, default 1. With
/// `target_constraint` `Some((source_w, source_h, target_long))`, size (max 1.25x upscale)
/// and aspect (~20%) are checked on the header dims and again on the oriented decoded frame.
pub(crate) fn extract_exif_thumbnail_rgba_from_reader<R: std::io::BufRead + std::io::Seek>(
    reader: &mut R,
    target_constraint: Option<(u32, u32, u32)>,
) -> Option<(u32, u32, Vec<u8>)> {
    let exif = ::exif::Reader::new().read_from_container(reader).ok()?;

    let offset = exif
        .get_field(::exif::Tag::JPEGInterchangeFormat, ::exif::In::THUMBNAIL)?
        .value
        .get_uint(0)? as usize;
    let len = exif
        .get_field(
            ::exif::Tag::JPEGInterchangeFormatLength,
            ::exif::In::THUMBNAIL,
        )?
        .value
        .get_uint(0)? as usize;

    if !(4..=MAX_EXIF_THUMBNAIL_BYTES).contains(&len) {
        return None;
    }

    let exif_buf = exif.buf();
    let end = offset.checked_add(len)?;
    if end > exif_buf.len() {
        return None;
    }

    let thumb_jpeg = &exif_buf[offset..end];
    if !thumb_jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }

    let orientation = exif
        .get_field(::exif::Tag::Orientation, ::exif::In::THUMBNAIL)
        .or_else(|| exif.get_field(::exif::Tag::Orientation, ::exif::In::PRIMARY))
        .and_then(|field| field.value.get_uint(0))
        .unwrap_or(1);

    let probed = imagesize::blob_size(thumb_jpeg).ok()?;
    let raw_w = u32::try_from(probed.width).ok()?;
    let raw_h = u32::try_from(probed.height).ok()?;
    if raw_w == 0 || raw_h == 0 {
        return None;
    }

    let (oriented_w, oriented_h) = if matches!(orientation, 5..=8) {
        (raw_h, raw_w)
    } else {
        (raw_w, raw_h)
    };

    if let Some((source_w, source_h, target_long)) = target_constraint {
        if !thumbnail_satisfies_target(source_w, source_h, oriented_w, oriented_h, target_long) {
            return None;
        }
    }

    // 4096-side caps reject absurd embedded header dimensions at header parse.
    let options = DecoderOptions::new_fast()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(4096)
        .set_max_height(4096);
    let mut img = ZuneImage::read(Cursor::new(thumb_jpeg), options).ok()?;
    img.convert_color(ColorSpace::RGBA).ok()?;
    let (decoded_w, decoded_h) = img.dimensions();
    let decoded_w = u32::try_from(decoded_w).ok()?;
    let decoded_h = u32::try_from(decoded_h).ok()?;
    if decoded_w == 0 || decoded_h == 0 {
        return None;
    }
    let pixels = img.flatten_to_u8().into_iter().next()?;
    let expected = (decoded_w as usize)
        .checked_mul(decoded_h as usize)?
        .checked_mul(4)?;
    if pixels.len() != expected {
        return None;
    }

    let (final_w, final_h, final_pixels) =
        apply_exif_orientation(decoded_w, decoded_h, pixels, orientation);

    if let Some((source_w, source_h, target_long)) = target_constraint {
        if !thumbnail_satisfies_target(source_w, source_h, final_w, final_h, target_long) {
            return None;
        }
    }

    Some((final_w, final_h, final_pixels))
}

/// True when the oriented thumbnail is >= `MIN_EXIF_THUMBNAIL_LONG_SIDE`, needs at most 1.25x
/// upscaling to `target_long`, and keeps the primary's aspect ratio within ~20%.
pub(crate) fn thumbnail_satisfies_target(
    source_w: u32,
    source_h: u32,
    thumb_w: u32,
    thumb_h: u32,
    target_long: u32,
) -> bool {
    let thumb_long = thumb_w.max(thumb_h);
    if thumb_long < MIN_EXIF_THUMBNAIL_LONG_SIDE || thumb_w == 0 || thumb_h == 0 {
        return false;
    }

    // Do not upscale past 1.25x (`target_long <= thumb_long * 1.25`).
    if u64::from(thumb_long).saturating_mul(5) < u64::from(target_long).saturating_mul(4) {
        return false;
    }

    // Reject letterboxed or orientation-mismatched thumbnails whose aspect ratio diverges > 20%.
    let lhs = u64::from(source_w).saturating_mul(u64::from(thumb_h));
    let rhs = u64::from(source_h).saturating_mul(u64::from(thumb_w));
    let min_cross = lhs.min(rhs);
    let max_cross = lhs.max(rhs);
    min_cross > 0 && max_cross.saturating_mul(5) <= min_cross.saturating_mul(6)
}

/// Applies EXIF orientation (1..=8) to RGBA, returning `(width, height, pixels)` (5..=8 swap
/// width/height). Thin wrapper over the metadata module's transform so there is exactly one
/// implementation of the 2..=8 rotations.
pub(crate) fn apply_exif_orientation(
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    orientation: u32,
) -> (u32, u32, Vec<u8>) {
    let orientation = u8::try_from(orientation).unwrap_or(1);
    let (pixels, width, height) =
        crate::image_metadata::apply_orientation_rgba8(pixels, width, height, orientation);
    (width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::exif::experimental::Writer;
    use ::exif::{Field, In, Tag, Value};
    use std::fs;
    use zune_image::codecs::jpeg::JpegEncoder;
    use zune_image::traits::EncoderTrait;

    fn encode_jpeg_rgb(
        width: usize,
        height: usize,
        fill_fn: impl Fn(usize, usize) -> [u8; 3],
    ) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                rgb.extend_from_slice(&fill_fn(x, y));
            }
        }
        let img = ZuneImage::from_u8(&rgb, width, height, ColorSpace::RGB);
        let mut out = Vec::new();
        JpegEncoder::new()
            .encode(&img, &mut out)
            .expect("encode synthetic JPEG");
        out
    }

    fn build_jpeg_with_exif_thumbnail(
        primary_jpeg: &[u8],
        thumb_jpeg: &[u8],
        thumb_orientation: Option<u16>,
        primary_orientation: Option<u16>,
    ) -> Vec<u8> {
        assert!(primary_jpeg.starts_with(&[0xFF, 0xD8]));

        let mut writer = Writer::new();
        let default_primary_field = Field {
            tag: Tag::ImageDescription,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"test".to_vec()]),
        };
        let primary_field = primary_orientation.map(|v| Field {
            tag: Tag::Orientation,
            ifd_num: In::PRIMARY,
            value: Value::Short(vec![v]),
        });
        let thumb_field = thumb_orientation.map(|v| Field {
            tag: Tag::Orientation,
            ifd_num: In::THUMBNAIL,
            value: Value::Short(vec![v]),
        });
        if let Some(ref field) = primary_field {
            writer.push_field(field);
        } else {
            // TIFF requires IFD0 to be non-empty when IFD1 is present.
            writer.push_field(&default_primary_field);
        }
        if let Some(ref field) = thumb_field {
            writer.push_field(field);
        }
        writer.set_jpeg(thumb_jpeg, In::THUMBNAIL);

        let mut tiff_cursor = Cursor::new(Vec::new());
        writer
            .write(&mut tiff_cursor, false)
            .expect("write EXIF TIFF");
        let tiff_bytes = tiff_cursor.into_inner();

        let app1_len = u16::try_from(2 + 6 + tiff_bytes.len()).expect("APP1 fits in u16");
        let mut out = Vec::with_capacity(primary_jpeg.len() + app1_len as usize + 2);
        out.extend_from_slice(&[0xFF, 0xD8]);
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&app1_len.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff_bytes);
        out.extend_from_slice(&primary_jpeg[2..]);
        out
    }

    #[test]
    fn exif_thumbnail_fast_path_hits_and_falls_back_when_target_exceeds_limit() {
        let root = crate::image_loader::tests::unique_temp_dir("riv_exif_thumb");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("photo.jpg");

        // Primary JPEG is bright red (800x600); embedded IFD1 thumbnail is solid blue (240x180).
        // That makes it unambiguous whether the EXIF fast-path or full primary decode ran.
        let primary = encode_jpeg_rgb(800, 600, |_, _| [220, 20, 20]);
        let thumb = encode_jpeg_rgb(240, 180, |_, _| [20, 40, 230]);
        let combined = build_jpeg_with_exif_thumbnail(&primary, &thumb, None, None);
        fs::write(&path, &combined).unwrap();

        // Target 256: 256 / 240 = 1.067 <= 1.25 -> fast-path hits and returns blue thumbnail
        // while preserving primary display dimensions (800x600).
        let loaded = LoadedImage::load_first_frame_thumbnail(
            &path,
            Some(256),
            FilterType::Triangle,
            FilterType::Nearest,
        )
        .expect("thumbnail load succeeds");
        assert_eq!(loaded.display_dimensions(), (800, 600));
        let frame = loaded.current_frame_data();
        assert_eq!((frame.width, frame.height), (256, 192));
        assert!(
            frame.pixels[2] > frame.pixels[0] + 100,
            "expected blue EXIF thumbnail fast-path, got rgb=({},{},{})",
            frame.pixels[0],
            frame.pixels[1],
            frame.pixels[2]
        );
        assert!(frame.color_image.is_some());

        // Target 512: 512 / 240 = 2.13 > 1.25 -> thumbnail too small, must fall back to full
        // primary decode (red) resized to 512x384.
        let fallback = LoadedImage::load_first_frame_thumbnail(
            &path,
            Some(512),
            FilterType::Triangle,
            FilterType::Nearest,
        )
        .expect("fallback load succeeds");
        assert_eq!(fallback.display_dimensions(), (800, 600));
        let fallback_frame = fallback.current_frame_data();
        assert_eq!((fallback_frame.width, fallback_frame.height), (512, 384));
        assert!(
            fallback_frame.pixels[0] > fallback_frame.pixels[2] + 100,
            "expected red full primary decode fallback, got rgb=({},{},{})",
            fallback_frame.pixels[0],
            fallback_frame.pixels[1],
            fallback_frame.pixels[2]
        );

        // Full-res load (> 512) also decodes full primary image.
        let full = LoadedImage::load_with_max_texture_side(
            &path,
            Some(1024),
            FilterType::Triangle,
            FilterType::Nearest,
        )
        .expect("full load succeeds");
        assert_eq!((full.frames[0].width, full.frames[0].height), (800, 600));
        assert!(full.frames[0].pixels[0] > full.frames[0].pixels[2] + 100);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn exif_thumbnail_respects_orientation_tag() {
        let primary = encode_jpeg_rgb(120, 160, |_, _| [100, 100, 100]);
        // Thumbnail is 160x120 with a green top-left corner; Orientation=6 rotates 90 deg CW
        // into 120x160 with green now in the top-right corner!
        let thumb = encode_jpeg_rgb(160, 120, |x, y| {
            if x < 40 && y < 40 {
                [20, 230, 20]
            } else {
                [20, 20, 20]
            }
        });
        let combined = build_jpeg_with_exif_thumbnail(&primary, &thumb, Some(6), None);

        let mut cursor = Cursor::new(&combined);
        let (w, h, pixels) =
            extract_exif_thumbnail_rgba_from_reader(&mut cursor, Some((120, 160, 160)))
                .expect("oriented thumbnail extracts");
        assert_eq!((w, h), (120, 160));
        // Top-right corner (x=110, y=10) should now be green after 90 CW rotation.
        let idx = (10 * 120 + 110) * 4;
        assert!(
            pixels[idx + 1] > pixels[idx] + 100 && pixels[idx + 1] > pixels[idx + 2] + 100,
            "expected green rotated pixel at top-right, got {:?}",
            &pixels[idx..idx + 4]
        );
    }
}
