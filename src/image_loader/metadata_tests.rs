//! Metadata-aware decode tests: orientation, ICC, XMP crop and the IFD1 fast path.

#![allow(unused_imports)]
#![allow(dead_code)]

use super::*;

use crate::image_metadata::{
    apply_icc_to_srgb_rgba8, apply_orientation_dims, apply_orientation_rgba8, apply_xmp_crop_rgba8,
    effective_display_dims, probe_flags, EffectiveVisualMetadata, MetadataOptions, XmpAdjustments,
};
use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use zune_core::colorspace::ColorSpace;
use zune_image::codecs::jpeg::JpegEncoder;
use zune_image::image::Image as ZuneImage;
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

/// Quadrant test image: distinct colours at every corner so a transform is visible.
fn encode_quadrants(width: usize, height: usize) -> Vec<u8> {
    encode_jpeg_rgb(width, height, |x, y| {
        let left = x < width / 2;
        let top = y < height / 2;
        match (left, top) {
            (true, true) => [230, 20, 20],
            (false, true) => [20, 230, 20],
            (true, false) => [20, 20, 230],
            (false, false) => [230, 230, 230],
        }
    })
}

fn app_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend(((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn exif_app1(tiff: &[u8]) -> Vec<u8> {
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(tiff);
    app_segment(0xE1, &payload)
}

fn xmp_app1(xmp: &[u8]) -> Vec<u8> {
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(xmp);
    app_segment(0xE1, &payload)
}

fn icc_app2(icc: &[u8]) -> Vec<u8> {
    let mut payload = b"ICC_PROFILE\0".to_vec();
    payload.push(1);
    payload.push(1);
    payload.extend_from_slice(icc);
    app_segment(0xE2, &payload)
}

/// Inserts APP segments right after SOI of an already-encoded JPEG.
fn with_segments(jpeg: &[u8], segments: &[Vec<u8>]) -> Vec<u8> {
    let mut out = jpeg[..2].to_vec();
    for segment in segments {
        out.extend_from_slice(segment);
    }
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// Minimal little-endian TIFF with a single Orientation entry in IFD0.
fn exif_tiff_orientation(orientation: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"II*\0");
    out.extend(8u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(0x0112u16.to_le_bytes()); // Orientation
    out.extend(3u16.to_le_bytes()); // SHORT
    out.extend(1u32.to_le_bytes());
    out.extend(orientation.to_le_bytes());
    out.extend([0u8, 0]);
    out.extend(0u32.to_le_bytes());
    out
}

fn xmp_attr_packet(props: &[(&str, &str)]) -> Vec<u8> {
    let mut text = String::from(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"",
    );
    for (key, value) in props {
        text.push_str(&format!(" {key}=\"{value}\""));
    }
    text.push_str("/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>");
    text.into_bytes()
}

fn display_p3_icc() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3()
        .encode()
        .expect("encode Display P3 profile")
}

fn temp_path(name: &str) -> PathBuf {
    let dir = crate::image_loader::tests::unique_temp_dir("riv_metadata_decode");
    fs::create_dir_all(&dir).expect("temp dir");
    dir.join(name)
}

fn exif_on() -> MetadataOptions {
    MetadataOptions {
        exif: true,
        ..MetadataOptions::none()
    }
}

fn no_metadata() -> MetadataOptions {
    MetadataOptions::none()
}

/// Orientation from EXIF: probe swaps the sides only when EXIF is enabled.
#[test]
fn probe_applies_exif_orientation_only_when_enabled() {
    let path = temp_path("orientation.jpg");
    let jpeg = encode_quadrants(120, 80);
    fs::write(
        &path,
        with_segments(&jpeg, &[exif_app1(&exif_tiff_orientation(6))]),
    )
    .expect("write jpeg");

    assert_eq!(
        probe_image_dimensions_with_options(&path, &no_metadata()),
        Some((120, 80)),
        "EXIF off keeps the stored frame size"
    );
    assert_eq!(
        probe_image_dimensions_with_options(&path, &exif_on()),
        Some((80, 120)),
        "Orientation 6 swaps the sides"
    );

    let info = probe_image_dim_info(&path, &exif_on()).expect("probe");
    assert_eq!((info.raw_width, info.raw_height), (120, 80));
    assert_eq!((info.display_width, info.display_height), (80, 120));
    assert_eq!(info.exif_orientation, 6);
    assert_eq!(
        info.probed_flags & probe_flags::EXIF_ORIENTATION,
        probe_flags::EXIF_ORIENTATION
    );
    // With EXIF off nothing was consulted, so nothing is claimed.
    let info_off = probe_image_dim_info(&path, &no_metadata()).expect("probe");
    assert_eq!(info_off.probed_flags, 0);
    assert_eq!(info_off.exif_orientation, 0);

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// Every orientation, through both the `LoadedImage` path and the raw/tiled path.
#[test]
fn decode_static_applies_all_orientations() {
    for orientation in 1..=8u16 {
        let path = temp_path(&format!("orientation-{orientation}.jpg"));
        let jpeg = encode_quadrants(120, 80);
        fs::write(
            &path,
            with_segments(&jpeg, &[exif_app1(&exif_tiff_orientation(orientation))]),
        )
        .expect("write jpeg");

        let base = LoadedImage::load_static_with_options(
            &path,
            None,
            FilterType::Triangle,
            &no_metadata(),
            false,
            None,
        )
        .expect("base decode");
        assert_eq!(base.display_dimensions(), (120, 80));

        let loaded = LoadedImage::load_static_with_options(
            &path,
            None,
            FilterType::Triangle,
            &exif_on(),
            false,
            None,
        )
        .expect("oriented decode");
        let expected_dims = apply_orientation_dims(120, 80, orientation as u8);
        assert_eq!(
            loaded.display_dimensions(),
            expected_dims,
            "display dims for orientation {orientation}"
        );
        let base_frame = base.current_frame_data();
        let (expected_pixels, expected_w, expected_h) = apply_orientation_rgba8(
            base_frame.pixels.clone(),
            base_frame.width,
            base_frame.height,
            orientation as u8,
        );
        let frame = loaded.current_frame_data();
        assert_eq!((frame.width, frame.height), (expected_w, expected_h));
        assert_eq!(frame.pixels, expected_pixels, "pixels for {orientation}");

        // The tiled/raw path applies the same transform before tiles are sliced.
        let (source_w, source_h, tiled_w, tiled_h, tiled_pixels) =
            LoadedImage::load_static_raw_rgba_with_options(&path, None, &exif_on(), false, None)
                .expect("tiled decode");
        assert_eq!((source_w, source_h), expected_dims);
        assert_eq!((tiled_w, tiled_h), (expected_w, expected_h));
        assert_eq!(
            tiled_pixels, expected_pixels,
            "tiled pixels for {orientation}"
        );

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}

/// Without an XMP crop the texture-side downscale runs before the EXIF rotation: every
/// orientation must give the same dimensions and the same rotated pixels as rotating at full
/// resolution first (non-square source, side limit cutting both axes).
#[test]
fn downscale_before_orientation_matches_rotate_then_downscale_for_all_orientations() {
    let (src_w, src_h) = (120u32, 80u32);
    let max_side = 60u32;
    let mut pixels = vec![0u8; (src_w * src_h * 4) as usize];
    for y in 0..src_h {
        for x in 0..src_w {
            let i = ((y * src_w + x) * 4) as usize;
            // Distinct corner quadrants plus per-axis variation so resampling matters.
            let corner = match (x < src_w / 2, y < src_h / 2) {
                (true, true) => [220u8, 30, 30],
                (false, true) => [30, 220, 30],
                (true, false) => [30, 30, 220],
                (false, false) => [220, 220, 40],
            };
            pixels[i] = corner[0].saturating_sub((x % 17) as u8);
            pixels[i + 1] = corner[1].saturating_sub((y % 19) as u8);
            pixels[i + 2] = corner[2];
            pixels[i + 3] = 255;
        }
    }

    for orientation in 1..=8u8 {
        let visual = EffectiveVisualMetadata {
            orientation,
            ..Default::default()
        };
        let (w_before, h_before, downscaled_before) = apply_visual_metadata(
            pixels.clone(),
            src_w,
            src_h,
            Some(max_side),
            FilterType::Triangle,
            &visual,
        )
        .expect("downscale-before-orientation");

        // Reference order: rotate at full resolution, then downscale.
        let (rotated, rw, rh) = apply_orientation_rgba8(pixels.clone(), src_w, src_h, orientation);
        let (tw, th) = LoadedImage::target_dimensions(rw, rh, Some(max_side));
        let downscaled_after = resize_rgba(rw, rh, &rotated, tw, th, FilterType::Triangle)
            .expect("rotate-then-downscale reference");

        assert_eq!(
            (w_before, h_before),
            (tw, th),
            "dimensions for orientation {orientation}"
        );
        assert_eq!(downscaled_before.len(), downscaled_after.len());
        let max_delta = downscaled_before
            .iter()
            .zip(downscaled_after.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(
            max_delta <= 1,
            "orientation {orientation}: max channel delta {max_delta} between downscale-before and rotate-first"
        );
    }
}

/// The raw/tiled path keeps the target side and applies orientation before slicing.
#[test]
fn tiled_raw_path_orients_then_scales() {
    let path = temp_path("tiled-orientation.jpg");
    let jpeg = encode_quadrants(120, 80);
    fs::write(
        &path,
        with_segments(&jpeg, &[exif_app1(&exif_tiff_orientation(6))]),
    )
    .expect("write jpeg");

    let (source_w, source_h, width, height, pixels) =
        LoadedImage::load_static_raw_rgba_with_options(&path, Some(64), &exif_on(), false, None)
            .expect("tiled decode");
    assert_eq!((source_w, source_h), (80, 120));
    let (expected_w, expected_h) = LoadedImage::target_dimensions(80, 120, Some(64));
    assert_eq!((width, height), (expected_w, expected_h));
    assert_eq!(pixels.len(), (width as usize) * (height as usize) * 4);

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// ICC is applied to decoded pixels when enabled (and only then).
#[test]
fn decode_applies_icc_profile_when_enabled() {
    let path = temp_path("icc.jpg");
    let jpeg = encode_quadrants(64, 64);
    fs::write(&path, with_segments(&jpeg, &[icc_app2(&display_p3_icc())])).expect("write jpeg");

    let opts_off = MetadataOptions::none();
    let opts_on = MetadataOptions {
        icc: true,
        ..MetadataOptions::none()
    };
    let base = LoadedImage::load_static_with_options(
        &path,
        None,
        FilterType::Triangle,
        &opts_off,
        false,
        None,
    )
    .expect("base decode");
    let converted = LoadedImage::load_static_with_options(
        &path,
        None,
        FilterType::Triangle,
        &opts_on,
        false,
        None,
    )
    .expect("icc decode");

    let base_frame = base.current_frame_data();
    let mut expected = base_frame.pixels.clone();
    let applied = apply_icc_to_srgb_rgba8(
        &mut expected,
        base_frame.width,
        base_frame.height,
        &display_p3_icc(),
    )
    .expect("p3 transform");
    assert!(applied, "RGB profile must apply");
    assert_eq!(converted.current_frame_data().pixels, expected);
    assert_ne!(
        converted.current_frame_data().pixels,
        base_frame.pixels,
        "a wide-gamut profile must change saturated pixels"
    );

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// XMP orientation and crop are applied together, crop staying on full-resolution pixels.
#[test]
fn decode_applies_xmp_orientation_and_crop() {
    let path = temp_path("xmp.jpg");
    let jpeg = encode_quadrants(120, 80);
    let xmp = xmp_attr_packet(&[
        ("tiff:Orientation", "6"),
        ("crs:HasCrop", "True"),
        ("crs:CropLeft", "0.0"),
        ("crs:CropTop", "0.0"),
        ("crs:CropRight", "0.5"),
        ("crs:CropBottom", "0.5"),
    ]);
    fs::write(&path, with_segments(&jpeg, &[xmp_app1(&xmp)])).expect("write jpeg");

    let opts = MetadataOptions {
        xmp: true,
        xmp_orientation: true,
        xmp_adjustments: true,
        ..MetadataOptions::none()
    };
    let base = LoadedImage::load_static_with_options(
        &path,
        None,
        FilterType::Triangle,
        &no_metadata(),
        false,
        None,
    )
    .expect("base decode");
    let loaded = LoadedImage::load_static_with_options(
        &path,
        None,
        FilterType::Triangle,
        &opts,
        false,
        None,
    )
    .expect("xmp decode");

    let mut visual = EffectiveVisualMetadata {
        orientation: 6,
        ..Default::default()
    };
    visual.xmp_adjustments = Some(XmpAdjustments {
        has_crop: true,
        crop_left: Some(0.0),
        crop_top: Some(0.0),
        crop_right: Some(0.5),
        crop_bottom: Some(0.5),
        ..Default::default()
    });
    let (raw_w, raw_h) = (120, 80);
    assert_eq!(
        loaded.display_dimensions(),
        effective_display_dims(raw_w, raw_h, &visual)
    );

    let base_frame = base.current_frame_data();
    let (oriented, ow, oh) = apply_orientation_rgba8(
        base_frame.pixels.clone(),
        base_frame.width,
        base_frame.height,
        6,
    );
    let (expected, _, _) =
        apply_xmp_crop_rgba8(oriented, ow, oh, visual.xmp_adjustments.as_ref().unwrap());
    assert_eq!(loaded.current_frame_data().pixels, expected);

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

fn build_jpeg_with_exif_thumbnail(
    primary_jpeg: &[u8],
    thumb_jpeg: &[u8],
    primary_orientation: u16,
) -> Vec<u8> {
    use ::exif::experimental::Writer;
    use ::exif::{Field, In, Tag, Value};

    let mut writer = Writer::new();
    let orientation_field = Field {
        tag: Tag::Orientation,
        ifd_num: In::PRIMARY,
        value: Value::Short(vec![primary_orientation]),
    };
    writer.push_field(&orientation_field);
    writer.set_jpeg(thumb_jpeg, In::THUMBNAIL);

    let mut tiff_cursor = Cursor::new(Vec::new());
    writer.write(&mut tiff_cursor, false).expect("write EXIF");
    let tiff = tiff_cursor.into_inner();

    with_segments(primary_jpeg, &[exif_app1(&tiff)])
}

/// Orientation 6: the IFD1 thumbnail (stored landscape) is upright when the primary is, so
/// the fast path must compare oriented aspect ratios and accept it.
#[test]
fn ifd1_thumbnail_aspect_check_uses_oriented_primary() {
    let path = temp_path("ifd1-orientation.jpg");
    // Primary is bright red 800x600 stored, 600x800 displayed. Thumbnail is blue 240x180
    // stored (4:3), 180x240 displayed (3:4): only the oriented comparison matches.
    let primary = encode_jpeg_rgb(800, 600, |_, _| [220, 20, 20]);
    let thumb = encode_jpeg_rgb(240, 180, |_, _| [20, 40, 230]);
    fs::write(&path, build_jpeg_with_exif_thumbnail(&primary, &thumb, 6)).expect("write jpeg");

    let loaded = LoadedImage::load_first_frame_thumbnail(
        &path,
        Some(256),
        FilterType::Triangle,
        FilterType::Nearest,
    )
    .expect("thumbnail load");
    assert_eq!(loaded.display_dimensions(), (600, 800));
    let frame = loaded.current_frame_data();
    assert!(
        frame.pixels[2] > frame.pixels[0] + 100,
        "expected the blue IFD1 thumbnail, got rgb=({},{},{})",
        frame.pixels[0],
        frame.pixels[1],
        frame.pixels[2]
    );

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// ICC on the primary image bypasses the IFD1 fast path: the thumbnail cannot carry the
/// colour transform, so the preview would not match the image.
#[test]
fn ifd1_thumbnail_bypassed_when_primary_has_icc() {
    let path = temp_path("ifd1-icc.jpg");
    let primary = encode_jpeg_rgb(800, 600, |_, _| [220, 20, 20]);
    let thumb = encode_jpeg_rgb(240, 180, |_, _| [20, 40, 230]);
    let combined = build_jpeg_with_exif_thumbnail(&primary, &thumb, 6);
    // Insert the ICC segment after SOI (before the EXIF segment).
    let mut with_icc = combined[..2].to_vec();
    with_icc.extend(icc_app2(&display_p3_icc()));
    with_icc.extend_from_slice(&combined[2..]);
    fs::write(&path, with_icc).expect("write jpeg");

    let opts = MetadataOptions {
        icc: true,
        ..MetadataOptions::default()
    };
    let loaded = LoadedImage::load_first_frame_thumbnail_with_options(
        &path,
        Some(256),
        FilterType::Triangle,
        FilterType::Nearest,
        &opts,
        false,
    )
    .expect("thumbnail load");
    // Full primary decode: red, not the blue embedded preview.
    let frame = loaded.current_frame_data();
    assert!(
        frame.pixels[0] > frame.pixels[2] + 100,
        "expected the red primary decode, got rgb=({},{},{})",
        frame.pixels[0],
        frame.pixels[1],
        frame.pixels[2]
    );

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// XMP adjustments on the primary image bypass the IFD1 fast path too.
#[test]
fn ifd1_thumbnail_bypassed_when_primary_has_xmp_adjustments() {
    let path = temp_path("ifd1-xmp.jpg");
    let primary = encode_jpeg_rgb(800, 600, |_, _| [220, 20, 20]);
    let thumb = encode_jpeg_rgb(240, 180, |_, _| [20, 40, 230]);
    let combined = build_jpeg_with_exif_thumbnail(&primary, &thumb, 6);
    let xmp = xmp_attr_packet(&[("crs:Exposure2012", "0.5")]);
    let mut with_xmp = combined[..2].to_vec();
    with_xmp.extend(xmp_app1(&xmp));
    with_xmp.extend_from_slice(&combined[2..]);
    fs::write(&path, with_xmp).expect("write jpeg");

    let opts = MetadataOptions {
        xmp: true,
        xmp_adjustments: true,
        ..MetadataOptions::default()
    };
    let loaded = LoadedImage::load_first_frame_thumbnail_with_options(
        &path,
        Some(256),
        FilterType::Triangle,
        FilterType::Nearest,
        &opts,
        false,
    )
    .expect("thumbnail load");
    let frame = loaded.current_frame_data();
    assert!(
        frame.pixels[0] > frame.pixels[2] + 100,
        "expected the red primary decode, got rgb=({},{},{})",
        frame.pixels[0],
        frame.pixels[1],
        frame.pixels[2]
    );

    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// EXIF disabled must skip the IFD1 fast path entirely.
#[test]
fn ifd1_thumbnail_skipped_when_exif_disabled() {
    let path = temp_path("ifd1-exif-off.jpg");
    let primary = encode_jpeg_rgb(800, 600, |_, _| [220, 20, 20]);
    let thumb = encode_jpeg_rgb(240, 180, |_, _| [20, 40, 230]);
    fs::write(&path, build_jpeg_with_exif_thumbnail(&primary, &thumb, 1)).expect("write jpeg");

    let loaded = LoadedImage::load_first_frame_thumbnail_with_options(
        &path,
        Some(256),
        FilterType::Triangle,
        FilterType::Nearest,
        &MetadataOptions::none(),
        false,
    )
    .expect("thumbnail load");
    let frame = loaded.current_frame_data();
    assert!(
        frame.pixels[0] > frame.pixels[2] + 100,
        "EXIF off must decode the primary, got rgb=({},{},{})",
        frame.pixels[0],
        frame.pixels[1],
        frame.pixels[2]
    );

    let _ = fs::remove_dir_all(path.parent().unwrap());
}
