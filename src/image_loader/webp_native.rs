//! Native C `libwebp` static decoder (`libwebp-sys2`) with direct decode-time scaling.

use super::*;

use libwebp_sys::{
    WebPBitstreamFeatures, WebPDecBuffer, WebPDecode, WebPDecoderConfig, WebPFreeDecBuffer,
    WebPGetFeatures, WebPInitDecoderConfig, WebPRGBABuffer, MODE_RGBA, VP8_STATUS_OK,
};
use std::mem::MaybeUninit;
use std::os::raw::c_int;
use std::path::Path;

/// RAII cleanup: `WebPFreeDecBuffer` on every exit path after `WebPInitDecoderConfig`
/// succeeded. Declared after `config` so it drops before `config`'s storage.
struct DecBufferGuard(*mut WebPDecBuffer);

impl Drop for DecBufferGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is `&mut config.output` (initialized by `WebPInitDecoderConfig`);
        // `config` outlives the guard, and `is_external_memory` is 1 so libwebp only nulls
        // `private_memory` (never touches the already-dropped `pixels` buffer).
        unsafe {
            WebPFreeDecBuffer(self.0);
        }
    }
}

/// Decodes a static WebP image via native `libwebp`, optionally scaling directly during decode.
///
/// Returns `(source_width, source_height, out_width, out_height, unmultiplied_rgba)`.
/// Rejects animated WebP bitstreams so `webp-animation` continues to own multi-frame playback.
pub(crate) fn decode_static_webp(
    path: &Path,
    max_texture_side: Option<u32>,
) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
    let data = std::fs::read(path).map_err(|e| format!("Failed to read WebP file: {}", e))?;
    decode_static_webp_bytes(&data, max_texture_side)
}

/// Byte-slice core of [`decode_static_webp`]: rejects animated bitstreams
/// (`has_animation`), checks the source budget before allocating, lets libwebp scale to
/// `LoadedImage::target_dimensions`, decodes into an external RGBA buffer, and verifies the
/// reported output dims match the request. Returns `(src_w, src_h, out_w, out_h, rgba)`.
pub(crate) fn decode_static_webp_bytes(
    data: &[u8],
    max_texture_side: Option<u32>,
) -> Result<(u32, u32, u32, u32, Vec<u8>), String> {
    if data.is_empty() {
        return Err("Empty WebP buffer".to_string());
    }

    let mut features_uninit = MaybeUninit::<WebPBitstreamFeatures>::uninit();
    // SAFETY: `data` is a valid slice for `data.len()` bytes (non-empty is checked above)
    // and `features_uninit` is writable storage; libwebp only reads `data`.
    let status =
        unsafe { WebPGetFeatures(data.as_ptr(), data.len(), features_uninit.as_mut_ptr()) };
    if status != VP8_STATUS_OK {
        return Err(format!("WebPGetFeatures failed with status {}", status));
    }
    // SAFETY: libwebp's `GetFeatures` calls `DefaultFeatures` before parsing, so after
    // `VP8_STATUS_OK` every field of `features_uninit` is initialized.
    let features = unsafe { features_uninit.assume_init() };

    if features.has_animation != 0 {
        return Err("WebP is animated".to_string());
    }

    let src_w = u32::try_from(features.width)
        .ok()
        .filter(|&w| w > 0)
        .ok_or_else(|| "Invalid WebP width".to_string())?;
    let src_h = u32::try_from(features.height)
        .ok()
        .filter(|&h| h > 0)
        .ok_or_else(|| "Invalid WebP height".to_string())?;

    if let Some(err) = decode_budget_error(src_w, src_h) {
        return Err(err);
    }

    let (out_w, out_h) = LoadedImage::target_dimensions(src_w, src_h, max_texture_side);
    let out_w_cint = c_int::try_from(out_w).map_err(|_| "WebP width overflow".to_string())?;
    let out_h_cint = c_int::try_from(out_h).map_err(|_| "WebP height overflow".to_string())?;
    let stride_bytes = (out_w as usize)
        .checked_mul(4)
        .ok_or_else(|| "WebP stride overflow".to_string())?;
    let stride_cint =
        c_int::try_from(stride_bytes).map_err(|_| "WebP stride overflow".to_string())?;
    let buf_len = stride_bytes
        .checked_mul(out_h as usize)
        .ok_or_else(|| "WebP buffer size overflow".to_string())?;
    check_decoded_buffer_len(buf_len)?;

    let _large = LargeDecodePermit::for_dimensions(src_w, src_h);

    let mut config_uninit = MaybeUninit::<WebPDecoderConfig>::uninit();
    // SAFETY: `config_uninit` is writable storage; libwebp memsets and initializes it on
    // success (returns 1), leaves it uninitialized on 0.
    if unsafe { WebPInitDecoderConfig(config_uninit.as_mut_ptr()) } == 0 {
        return Err("WebPInitDecoderConfig version mismatch".to_string());
    }
    // SAFETY: `WebPInitDecoderConfig` returned nonzero, so `config_uninit` is fully
    // initialized (memset + DefaultFeatures + WebPInitDecBuffer).
    let mut config = unsafe { config_uninit.assume_init() };
    let _guard = DecBufferGuard(&mut config.output);

    if (out_w, out_h) != (src_w, src_h) {
        config.options.use_scaling = 1;
        config.options.scaled_width = out_w_cint;
        config.options.scaled_height = out_h_cint;
    }
    // libwebp's own worker threads only pay off on frames big enough to matter (2 MP+).
    if u64::from(src_w).saturating_mul(u64::from(src_h)) >= 2 * 1024 * 1024 {
        config.options.use_threads = 1;
    }

    let mut pixels = vec![0u8; buf_len];
    config.output.colorspace = MODE_RGBA;
    config.output.is_external_memory = 1;
    config.output.u.RGBA = WebPRGBABuffer {
        rgba: pixels.as_mut_ptr(),
        stride: stride_cint,
        size: buf_len,
    };

    // SAFETY: `data` is valid for `data.len()` bytes; `config` is initialized and its
    // `output.u.RGBA` points at `pixels` (stable `buf_len` capacity, untouched until this
    // returns); stride/size match the RGBA output contract.
    let decode_status = unsafe { WebPDecode(data.as_ptr(), data.len(), &mut config) };
    if decode_status != VP8_STATUS_OK {
        return Err(format!("WebPDecode failed with status {}", decode_status));
    }
    if config.output.width != out_w_cint || config.output.height != out_h_cint {
        return Err(format!(
            "WebP decoded dimension mismatch: expected {}x{}, got {}x{}",
            out_w, out_h, config.output.width, config.output.height
        ));
    }

    Ok((src_w, src_h, out_w, out_h, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Cursor;

    fn encode_test_webp(rgba: &image::RgbaImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        rgba.write_to(&mut out, image::ImageFormat::WebP)
            .expect("encode static WebP");
        out.into_inner()
    }

    #[test]
    fn native_webp_decodes_static_rgba_preserving_alpha() {
        let mut img = image::RgbaImage::new(32, 24);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let alpha = if (x + y) % 2 == 0 { 128 } else { 255 };
            *px = image::Rgba([(x * 8) as u8, (y * 10) as u8, 200, alpha]);
        }
        let encoded = encode_test_webp(&img);

        let root = crate::image_loader::tests::unique_temp_dir("riv_webp_native_alpha");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("alpha.webp");
        fs::write(&path, &encoded).unwrap();

        let loaded = LoadedImage::load_with_max_texture_side(
            &path,
            None,
            image::imageops::FilterType::Triangle,
            image::imageops::FilterType::Nearest,
        )
        .expect("static WebP loads via libwebp");

        assert_eq!(loaded.display_dimensions(), (32, 24));
        let frame = loaded.current_frame_data();
        assert_eq!((frame.width, frame.height), (32, 24));
        // Spot check unmultiplied RGBA alpha preservation and premultiplied ColorImage.
        assert_eq!(&frame.pixels[0..4], &[0, 0, 200, 128]);
        assert_eq!(&frame.pixels[4..8], &[8, 0, 200, 255]);
        let color_img = frame.color_image.as_ref().expect("pre-built ColorImage");
        assert_eq!(
            color_img.pixels[0],
            egui::Color32::from_rgba_unmultiplied(0, 0, 200, 128)
        );
        assert_eq!(color_img.pixels[1], egui::Color32::from_rgb(8, 0, 200));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn native_webp_scales_during_decode_and_keeps_source_dimensions() {
        let img = image::RgbaImage::from_pixel(120, 60, image::Rgba([40, 180, 90, 255]));
        let encoded = encode_test_webp(&img);

        let (src_w, src_h, out_w, out_h, pixels) =
            decode_static_webp_bytes(&encoded, Some(40)).expect("scaled native WebP decode");
        assert_eq!((src_w, src_h), (120, 60));
        assert_eq!((out_w, out_h), (40, 20));
        assert_eq!(pixels.len(), 40 * 20 * 4);
        assert_eq!(&pixels[0..4], &[40, 180, 90, 255]);
    }

    #[test]
    fn native_webp_rejects_animated_webp() {
        let mut encoder = webp_animation::Encoder::new((16, 16)).expect("anim webp encoder");
        let frame0 = vec![255u8; 16 * 16 * 4];
        let frame1 = vec![128u8; 16 * 16 * 4];
        encoder.add_frame(&frame0, 0).expect("add frame 0");
        encoder.add_frame(&frame1, 50).expect("add frame 1");
        let animated_bytes = encoder.finalize(100).expect("finalize animated WebP");

        let err = decode_static_webp_bytes(&animated_bytes, None)
            .expect_err("animated WebP must be rejected by static native decoder");
        assert!(err.contains("animated"), "unexpected error: {err}");
    }
}
