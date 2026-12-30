//! Windows WIC decode path for camera RAW files. Pixels come only from installed WIC codecs
//! (Microsoft Raw Image Extension), chosen by container signature in `CreateDecoderFromFilename`;
//! a missing/unsupported codec is a descriptive `Err`, not "not media". On Windows,
//! `load_wic_raw_rgba` tries the embedded JPEG preview when WIC cannot open the container;
//! non-Windows builds `Err` on decode/probe entries and return default metadata.
//!
//! Any-thread safe: `ComGuard` initializes COM per thread (`COINIT_MULTITHREADED`, or reuses an
//! existing apartment on `RPC_E_CHANGED_MODE`) and thread-local `THREAD_COM` caches one factory.
//! Frame decodes return stored orientation (`frame_already_oriented` is always false);
//! `wic_orientation` reports the tag for the display path to apply once, and
//! `thumbnail_already_oriented` flags maker pre-rotated WIC thumbnails.

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::MetadataOptions;
use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use std::path::{Path, PathBuf};

/// RGBA8 pixels plus geometry/metadata. `width`/`height` are the buffer size after preview/
/// thumbnail substitution, codec scaling and clamping; `source_*` are the layout dims (full frame,
/// or the preview's own dims when `embedded_preview_only` ran).
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct WicDecodedRaw {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub used_thumbnail: bool,
    pub icc_profile: Option<Vec<u8>>,
    pub wic_orientation: Option<u8>,
    pub thumbnail_already_oriented: bool,
    /// Always `false` from WIC (stored orientation); kept for uniform decoder flags.
    pub frame_already_oriented: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WicRawMetadata {
    pub orientation: Option<u8>,
    pub exif_fields: Vec<(String, String)>,
    pub xmp_fields: Vec<(String, String)>,
    pub iptc_fields: Vec<(String, String)>,
    pub icc_profile: Option<Vec<u8>>,
    pub color_space: Option<u32>,
    /// Query paths the container exposed (cap 256); source for IPTC discovery and diagnostics.
    pub available_paths: Vec<String>,
}

/// Fast dimensions from the WIC frame header: no demosaic, no pixel copy.
pub(crate) fn probe_wic_raw_dimensions(path: &Path) -> Result<(u32, u32), String> {
    #[cfg(target_os = "windows")]
    {
        platform::probe_dimensions(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Err("RAW decoding requires Windows WIC".to_string())
    }
}

/// Stored frame dimensions plus the container orientation, from one WIC decoder open.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WicRawFrameInfo {
    pub width: u32,
    pub height: u32,
    pub orientation: Option<u8>,
}

/// [`probe_wic_raw_dimensions`] plus the container orientation when `want_orientation` is true
/// (`false` skips the metadata query when the container's own EXIF/XMP already has one).
pub(crate) fn probe_wic_raw_dim_and_orientation(
    path: &Path,
    want_orientation: bool,
) -> Result<WicRawFrameInfo, String> {
    #[cfg(target_os = "windows")]
    {
        platform::probe_dim_and_orientation(path, want_orientation)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, want_orientation);
        Err("RAW decoding requires Windows WIC".to_string())
    }
}

/// Decode a RAW file to RGBA8.
///
/// `max_texture_side == 0` means no limit. With `prefer_thumbnail_or_scaled` and a limit, tries
/// WIC `GetThumbnail` (<= 768), the embedded JPEG preview, WIC thumbnail again (`.dcr` skips),
/// then `IWICBitmapSourceTransform` before the full frame (clamped). If WIC cannot open the
/// container (Windows), the embedded JPEG preview is used alone and its dims become `source_*`.
pub(crate) fn load_wic_raw_rgba(
    path: &Path,
    max_texture_side: u32,
    prefer_thumbnail_or_scaled: bool,
) -> Result<WicDecodedRaw, String> {
    #[cfg(target_os = "windows")]
    {
        platform::load_rgba(path, max_texture_side, prefer_thumbnail_or_scaled)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, max_texture_side, prefer_thumbnail_or_scaled);
        Err("RAW decoding requires Windows WIC".to_string())
    }
}

/// Query WIC metadata, strictly limited to what `opts` enables.
///
/// Never fails (default result). ICC is still read when `opts.icc` is set without a query reader;
/// `orientation` is filled only under `opts.exif` (XMP-only orientation gets `None` here).
pub(crate) fn probe_wic_raw_metadata(path: &Path, opts: &MetadataOptions) -> WicRawMetadata {
    #[cfg(target_os = "windows")]
    {
        platform::probe_metadata(path, opts)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, opts);
        WicRawMetadata::default()
    }
}

/// Timings for the WIC sub-operations a RAW decode runs, in milliseconds.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct WicRawBench {
    pub thumbnail_ms: f64,
    pub thumbnail_dims: Option<(u32, u32)>,
    pub transform_ms: Vec<f64>,
    pub transform_dims: Vec<Option<(u32, u32)>>,
}

/// Time the thumbnail fetch (`thumbnail_source` + `source_dims`, no pixel decode) and the
/// codec-scaled `decode_transform` at each target, without the full-frame demosaic.
#[cfg(test)]
pub(crate) fn bench_wic_raw_ops(path: &Path, targets: &[u32]) -> Result<WicRawBench, String> {
    #[cfg(target_os = "windows")]
    {
        platform::bench(path, targets)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, targets);
        Err("RAW decoding requires Windows WIC".to_string())
    }
}

/// Aspect-preserving rounded size in `max_side`; 0/zero-side/fitting pass through, sides >= 1.
pub(crate) fn fit_within(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    if max_side == 0 || width == 0 || height == 0 || (width <= max_side && height <= max_side) {
        return (width, height);
    }
    let scale = (max_side as f64 / width as f64).min(max_side as f64 / height as f64);
    (
        ((width as f64) * scale).round().max(1.0) as u32,
        ((height as f64) * scale).round().max(1.0) as u32,
    )
}

/// Whether an embedded thumbnail is worth decoding: rejects zero sizes/limits; long side must be
/// >= `max_side` for <= 512 (no tile upscaling) or >= `max_side/2` above (2x max); aspect within
/// 25% in stored or orientation-swapped dims (makers rotate previews for 5..=8).
pub(crate) fn thumbnail_is_useful(
    thumb_width: u32,
    thumb_height: u32,
    source_width: u32,
    source_height: u32,
    max_side: u32,
) -> bool {
    if thumb_width == 0 || thumb_height == 0 || max_side == 0 {
        return false;
    }
    let long_side = thumb_width.max(thumb_height);
    // Grid tiles want a preview at least as large as the tile (no upscaling). Bigger requests
    // tolerate at most a 2x upscale: a 1024 preview is fine for 2048, a 512 one is not.
    let required = if max_side <= 512 {
        max_side
    } else {
        max_side / 2
    };
    if long_side < required {
        return false;
    }
    aspect_close(source_width, source_height, thumb_width, thumb_height)
        || aspect_close(source_height, source_width, thumb_width, thumb_height)
}

fn aspect_close(a_w: u32, a_h: u32, b_w: u32, b_h: u32) -> bool {
    let lhs = u64::from(a_w).saturating_mul(u64::from(b_h));
    let rhs = u64::from(a_h).saturating_mul(u64::from(b_w));
    let (min, max) = if lhs < rhs { (lhs, rhs) } else { (rhs, lhs) };
    min > 0 && max.saturating_mul(4) <= min.saturating_mul(5)
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;

    use std::cell::OnceCell;
    use std::ffi::c_void;

    use windows::{
        core::{Interface, GUID, HSTRING, PCWSTR, PWSTR},
        Win32::{
            Foundation::{GENERIC_READ, RPC_E_CHANGED_MODE},
            Graphics::Imaging::{
                CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoder,
                IWICBitmapFrameDecode, IWICBitmapSource, IWICBitmapSourceTransform,
                IWICColorContext, IWICFormatConverter, IWICImagingFactory, IWICMetadataQueryReader,
                IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
                WICBitmapTransformRotate0, WICDecodeMetadataCacheOnDemand,
            },
            System::Com::StructuredStorage::{
                PropVariantClear, PropVariantToStringAlloc, PROPVARIANT,
            },
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IEnumString,
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
            },
        },
    };

    /// One thread's COM init. `uninitialize` is set only when this thread made the init (`S_OK`
    /// or `S_FALSE`, both needing `CoUninitialize`); `RPC_E_CHANGED_MODE` is not undone.
    struct ComGuard {
        uninitialize: bool,
    }

    impl ComGuard {
        fn init() -> Result<Self, String> {
            // SAFETY: ComGuard lives only in this thread's THREAD_COM, so Drop's
            // CoUninitialize runs on the same thread and balances this init (S_OK/S_FALSE).
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.is_ok() {
                Ok(Self { uninitialize: true })
            } else if hr == RPC_E_CHANGED_MODE {
                // Already in another apartment (UI thread is STA): WIC works there; not undone.
                Ok(Self {
                    uninitialize: false,
                })
            } else {
                Err(format!("CoInitializeEx for WIC failed: {hr:?}"))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.uninitialize {
                // SAFETY: runs on the thread whose THREAD_COM owns this guard (never moved off
                // it) and balances the successful CoInitializeEx in `init`.
                unsafe { CoUninitialize() }
            }
        }
    }

    /// One thread's COM apartment plus its cached WIC factory (`CoCreateInstance` overhead adds up
    /// across probes/decodes). `Drop` clears the factory while `_guard` still holds the apartment
    /// (Rust field drop order would drop `_guard` first).
    struct ThreadCom {
        _guard: ComGuard,
        factory: OnceCell<Result<IWICImagingFactory, String>>,
    }

    impl ThreadCom {
        fn init() -> Result<Self, String> {
            Ok(Self {
                _guard: ComGuard::init()?,
                factory: OnceCell::new(),
            })
        }

        fn factory(&self) -> Result<IWICImagingFactory, String> {
            self.factory
                .get_or_init(|| {
                    // SAFETY: THREAD_COM ran ThreadCom::init (`_guard`) before this cell on the
                    // same thread, so COM is initialized; in-proc server, null outer, AddRef'd.
                    unsafe {
                        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    }
                    .map_err(|err| format!("Failed to create the WIC imaging factory: {err}"))
                })
                .clone()
        }
    }

    impl Drop for ThreadCom {
        fn drop(&mut self) {
            // Drop body runs before fields: release the factory while `_guard` still holds COM.
            let _ = self.factory.take();
        }
    }

    thread_local! {
        static THREAD_COM: OnceCell<Result<ThreadCom, String>> = const { OnceCell::new() };
    }

    fn create_factory() -> Result<IWICImagingFactory, String> {
        THREAD_COM.with(|cell| match cell.get_or_init(ThreadCom::init) {
            Ok(thread_com) => thread_com.factory(),
            Err(err) => Err(err.clone()),
        })
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_decoder(path: &Path) -> Result<IWICBitmapDecoder, String> {
        let factory = create_factory()?;
        let wide = wide_path(path);
        // SAFETY: `wide` is a live NUL-terminated UTF-16 buffer outliving the call, `factory` is a
        // live in-proc COM object; null vendor GUID lets WIC choose the codec by container
        // signature; GENERIC_READ + metadata cached on demand.
        unsafe {
            factory.CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
        }
        .map_err(|err| {
            format!(
                "Failed to open RAW image with WIC ({}): {err}. \
                 The Windows Raw Image Extension may not be installed or may not support this camera.",
                path.display()
            )
        })
    }

    fn first_frame(decoder: &IWICBitmapDecoder) -> Result<IWICBitmapFrameDecode, String> {
        // SAFETY: `decoder` is a live COM object; index 0 is queried and any codec/range error
        // becomes `Err` (no pointer arguments).
        unsafe { decoder.GetFrame(0) }
            .map_err(|err| format!("WIC RAW decoder returned no first frame: {err}"))
    }

    fn source_size(frame: &IWICBitmapFrameDecode) -> Result<(u32, u32), String> {
        let mut width = 0_u32;
        let mut height = 0_u32;
        // SAFETY: `frame` is a live COM object (derefs to IWICBitmapSource); `width` and
        // `height` are valid stack out-slots that WIC writes on success; zero dims are rejected.
        unsafe { frame.GetSize(&mut width, &mut height) }
            .map_err(|err| format!("WIC RAW frame size query failed: {err}"))?;
        if width == 0 || height == 0 {
            return Err("WIC RAW frame reported an empty size".to_string());
        }
        Ok((width, height))
    }

    fn source_dims(source: &IWICBitmapSource) -> Option<(u32, u32)> {
        let mut width = 0_u32;
        let mut height = 0_u32;
        // SAFETY: `source` is a live COM object; `width`/`height` are valid stack out-slots; Err
        // and zero dims map to `None`.
        unsafe { source.GetSize(&mut width, &mut height) }.ok()?;
        (width > 0 && height > 0).then_some((width, height))
    }

    fn rgba_buffer_len(width: u32, height: u32) -> Result<usize, String> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "WIC RAW frame dimensions overflow".to_string())?;
        check_decoded_buffer_len(len)?;
        Ok(len)
    }

    fn convert_to_rgba(
        factory: &IWICImagingFactory,
        source: &IWICBitmapSource,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        let len = rgba_buffer_len(width, height)?;
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "WIC RAW frame stride overflow".to_string())?;
        // SAFETY: `factory` is live (in-proc COM); CreateFormatConverter takes no pointers and
        // returns an AddRef'd converter.
        let converter: IWICFormatConverter = unsafe { factory.CreateFormatConverter() }
            .map_err(|err| format!("WIC failed to create a format converter: {err}"))?;
        // SAFETY: `converter`/`source` are live COM objects and `source` outlives the call;
        // non-indexed 32bppRGBA makes dithering/palette args ignored and a null palette valid.
        unsafe {
            converter.Initialize(
                source,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
        }
        .map_err(|err| format!("WIC failed to convert RAW pixels to RGBA: {err}"))?;

        let mut buffer = vec![0_u8; len];
        // SAFETY: null `prc` = full source; the slice wrapper passes buffer.len()
        // (= width*height*4) as cbBufferSize, equal to stride * height; WIC writes <= that.
        unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut buffer) }
            .map_err(|err| format!("WIC failed to copy RAW pixels: {err}"))?;
        Ok(buffer)
    }

    fn thumbnail_source(
        frame: &IWICBitmapFrameDecode,
        decoder: &IWICBitmapDecoder,
    ) -> Option<IWICBitmapSource> {
        // SAFETY: `frame` and `decoder` are live COM objects; `GetThumbnail` returns Err when
        // absent (mapped to None), never crashes; frame thumbnail preferred, decoder fallback.
        unsafe { frame.GetThumbnail().ok() }.or_else(|| unsafe { decoder.GetThumbnail().ok() })
    }

    fn decode_thumbnail(
        factory: &IWICImagingFactory,
        frame: &IWICBitmapFrameDecode,
        decoder: &IWICBitmapDecoder,
        source_width: u32,
        source_height: u32,
        max_side: u32,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let thumbnail = thumbnail_source(frame, decoder)?;
        let (thumb_width, thumb_height) = source_dims(&thumbnail)?;
        if !thumbnail_is_useful(
            thumb_width,
            thumb_height,
            source_width,
            source_height,
            max_side,
        ) {
            return None;
        }
        let rgba = convert_to_rgba(factory, &thumbnail, thumb_width, thumb_height).ok()?;
        clamp_to_max_side(thumb_width, thumb_height, rgba, max_side).ok()
    }

    /// Codec-scaled decode (`IWICBitmapSourceTransform`) to RGBA8; `None` if `max_side == 0`,
    /// target not smaller, transform fails, or closest size invalid (may snap up; caller clamps).
    fn decode_transform(
        frame: &IWICBitmapFrameDecode,
        source_width: u32,
        source_height: u32,
        max_side: u32,
    ) -> Option<(u32, u32, Vec<u8>)> {
        if max_side == 0 {
            return None;
        }
        let (want_width, want_height) = fit_within(source_width, source_height, max_side);
        if want_width >= source_width && want_height >= source_height {
            return None;
        }
        let transform: IWICBitmapSourceTransform = frame.cast().ok()?;
        let mut closest_width = want_width.max(1);
        let mut closest_height = want_height.max(1);
        // SAFETY: `transform` is a live COM interface cast from `frame`; the two dims are valid
        // in/out stack slots (desired size in, codec's closest out).
        unsafe { transform.GetClosestSize(&mut closest_width, &mut closest_height) }.ok()?;
        if closest_width == 0
            || closest_height == 0
            || closest_width > source_width
            || closest_height > source_height
            || (closest_width >= source_width && closest_height >= source_height)
        {
            return None;
        }

        let stride = closest_width.checked_mul(4)?;
        let len = rgba_buffer_len(closest_width, closest_height).ok()?;
        let mut buffer = vec![0_u8; len];
        // SAFETY: null `prc` = full source; output is closest_width*closest_height 32bppRGBA with
        // no rotation; stride is 4*closest_width and buffer.len() (cbBufferSize) equals
        // stride*height; WIC writes <= that and returns Err on unsupported format/transform.
        unsafe {
            transform.CopyPixels(
                std::ptr::null(),
                closest_width,
                closest_height,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapTransformRotate0,
                stride,
                &mut buffer,
            )
        }
        .ok()?;
        Some((closest_width, closest_height, buffer))
    }

    fn clamp_to_max_side(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        max_side: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        if max_side == 0 || (width <= max_side && height <= max_side) {
            return Ok((width, height, rgba));
        }
        let (target_width, target_height) = fit_within(width, height, max_side);
        let resized = resize_rgba(
            width,
            height,
            &rgba,
            target_width,
            target_height,
            FilterType::Triangle,
        )?;
        Ok((target_width, target_height, resized))
    }

    fn decode_full_rgba(
        factory: &IWICImagingFactory,
        frame: &IWICBitmapFrameDecode,
        source_width: u32,
        source_height: u32,
        max_side: u32,
        allow_transform: bool,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        // Header dims come from the file: pixel ceiling + RAM guard before the RGBA buffer alloc.
        if let Some(err) = decode_budget_error(source_width, source_height) {
            return Err(err);
        }
        // A full RAW demosaic costs seconds even at a few megapixels: every decode here (even a
        // codec-scaled attempt) holds the process-wide large-decode permit, bounding concurrency.
        let _permit = LargeDecodePermit::for_raw_demosaic();

        if allow_transform {
            if let Some((width, height, rgba)) =
                decode_transform(frame, source_width, source_height, max_side)
            {
                // GetClosestSize may snap *up*, so the codec result can still exceed the limit.
                return clamp_to_max_side(width, height, rgba, max_side);
            }
        }

        let rgba = convert_to_rgba(factory, frame, source_width, source_height)?;
        clamp_to_max_side(source_width, source_height, rgba, max_side)
    }

    #[cfg(test)]
    pub(super) fn bench(path: &Path, targets: &[u32]) -> Result<WicRawBench, String> {
        let decoder = open_decoder(path)?;
        let frame = first_frame(&decoder)?;
        let (source_width, source_height) = source_size(&frame)?;
        let mut out = WicRawBench::default();
        let started = std::time::Instant::now();
        out.thumbnail_dims = thumbnail_source(&frame, &decoder)
            .as_ref()
            .and_then(source_dims);
        out.thumbnail_ms = started.elapsed().as_secs_f64() * 1000.0;
        for &target in targets {
            let started = std::time::Instant::now();
            let decoded = decode_transform(&frame, source_width, source_height, target);
            out.transform_ms
                .push(started.elapsed().as_secs_f64() * 1000.0);
            out.transform_dims
                .push(decoded.map(|(width, height, _)| (width, height)));
        }
        Ok(out)
    }

    pub(super) fn probe_dimensions(path: &Path) -> Result<(u32, u32), String> {
        let decoder = open_decoder(path)?;
        let frame = first_frame(&decoder)?;
        source_size(&frame)
    }

    pub(super) fn probe_dim_and_orientation(
        path: &Path,
        want_orientation: bool,
    ) -> Result<WicRawFrameInfo, String> {
        let decoder = open_decoder(path)?;
        let frame = first_frame(&decoder)?;
        let (width, height) = source_size(&frame)?;
        // Only query metadata when the caller has no orientation from the container itself.
        let orientation = if want_orientation {
            query_orientation(&frame)
        } else {
            None
        };
        Ok(WicRawFrameInfo {
            width,
            height,
            orientation,
        })
    }

    /// The WIC objects one decode needs, opened together. `open_frame`'s error string identifies
    /// the failed step; `load_rgba` falls back to the embedded JPEG preview on any failure.
    struct WicFrame {
        factory: IWICImagingFactory,
        decoder: IWICBitmapDecoder,
        frame: IWICBitmapFrameDecode,
        source_width: u32,
        source_height: u32,
    }

    fn open_frame(path: &Path) -> Result<WicFrame, String> {
        let factory = create_factory()?;
        let decoder = open_decoder(path)?;
        let frame = first_frame(&decoder)?;
        let (source_width, source_height) = source_size(&frame)?;
        Ok(WicFrame {
            factory,
            decoder,
            frame,
            source_width,
            source_height,
        })
    }

    pub(super) fn load_rgba(
        path: &Path,
        max_texture_side: u32,
        prefer_thumbnail_or_scaled: bool,
    ) -> Result<WicDecodedRaw, String> {
        let WicFrame {
            factory,
            decoder,
            frame,
            source_width,
            source_height,
        } = match open_frame(path) {
            Ok(opened) => opened,
            // Embedded preview still renders containers WIC rejects; preview dims become source_*.
            Err(wic_err) => return embedded_preview_only(path, max_texture_side, wic_err),
        };
        let orientation = query_orientation(&frame);

        let mut decoded = WicDecodedRaw {
            source_width,
            source_height,
            wic_orientation: orientation,
            // WIC frame decodes return stored (sensor) orientation; the EXIF tag is metadata.
            frame_already_oriented: false,
            ..WicDecodedRaw::default()
        };
        if !prefer_thumbnail_or_scaled {
            // Only full-image consumers can apply ICC; grid tiles must not pay a profile read.
            decoded.icc_profile = read_color_contexts(&frame).0;
        }

        if prefer_thumbnail_or_scaled && max_texture_side > 0 {
            // WIC thumbnail, except Kodak DCR (slow fetch). Orientation 5..=8 thumbnails matching
            // the swapped source aspect but not stored are maker pre-rotated; don't rotate twice.
            let wic_thumbnail = || {
                if extension_is(path, "dcr") {
                    return None;
                }
                let (width, height, rgba) = decode_thumbnail(
                    &factory,
                    &frame,
                    &decoder,
                    source_width,
                    source_height,
                    max_texture_side,
                )?;
                let already_oriented = orientation.is_some_and(|value| value >= 5)
                    && aspect_close(source_height, source_width, width, height)
                    && !aspect_close(source_width, source_height, width, height);
                Some((width, height, rgba, already_oriented))
            };

            // 0. Small grid/gallery tiles (<= 768): GetThumbnail is a cheap preview read; accept
            // only if long side >= min(max_side, 512) (the maker's JPEG preview may be full-res).
            if max_texture_side <= 768 {
                if let Some((width, height, rgba, already_oriented)) = wic_thumbnail() {
                    if width.max(height) >= max_texture_side.min(512) {
                        decoded.rgba = rgba;
                        decoded.width = width;
                        decoded.height = height;
                        decoded.used_thumbnail = true;
                        decoded.thumbnail_already_oriented = already_oriented;
                        return Ok(decoded);
                    }
                }
            }

            // 1. The maker's embedded JPEG preview: one JPEG decode instead of a demosaic, the only
            // path for every container; assumed stored orientation, so
            // `thumbnail_already_oriented` stays false here.
            let min_long_side = max_texture_side.min(1024);
            if let Ok(Some(preview)) =
                decode_raw_embedded_preview(path, max_texture_side, min_long_side)
            {
                decoded.rgba = preview.rgba;
                decoded.width = preview.width;
                decoded.height = preview.height;
                decoded.used_thumbnail = true;
                return Ok(decoded);
            }
            // 2. WIC's thumbnail for containers without a usable embedded preview.
            if let Some((width, height, rgba, already_oriented)) = wic_thumbnail() {
                decoded.thumbnail_already_oriented = already_oriented;
                decoded.rgba = rgba;
                decoded.width = width;
                decoded.height = height;
                decoded.used_thumbnail = true;
                return Ok(decoded);
            }
        }

        let (width, height, rgba) = decode_full_rgba(
            &factory,
            &frame,
            source_width,
            source_height,
            max_texture_side,
            prefer_thumbnail_or_scaled,
        )?;
        decoded.rgba = rgba;
        decoded.width = width;
        decoded.height = height;
        Ok(decoded)
    }

    /// Decode a RAW whose WIC codec cannot open it from its embedded JPEG preview (min side 0 =
    /// any); keeps the WIC error when there is none, and uses preview dims as `source_*`.
    fn embedded_preview_only(
        path: &Path,
        max_texture_side: u32,
        wic_err: String,
    ) -> Result<WicDecodedRaw, String> {
        match decode_raw_embedded_preview(path, max_texture_side, 0) {
            Ok(Some(preview)) => Ok(WicDecodedRaw {
                width: preview.width,
                height: preview.height,
                source_width: preview.preview_width,
                source_height: preview.preview_height,
                rgba: preview.rgba,
                used_thumbnail: true,
                ..WicDecodedRaw::default()
            }),
            _ => Err(wic_err),
        }
    }

    fn wide_query_name(name: &str) -> HSTRING {
        HSTRING::from(name)
    }

    /// Read a WIC query value as text, clearing the PROPVARIANT on every path.
    fn query_string(reader: &IWICMetadataQueryReader, name: &str) -> Option<String> {
        let name = wide_query_name(name);
        let mut variant = PROPVARIANT::default();
        // SAFETY: `reader` is live; `name` is a live HSTRING (Param<PCWSTR>, NUL-terminated for
        // the call); `variant` is a valid, zero-initialized out slot WIC may fill.
        let read = unsafe { reader.GetMetadataByName(&name, &mut variant) }.is_ok();
        let value = if read {
            // SAFETY: GetMetadataByName succeeded, so `variant` holds an initialized
            // PROPVARIANT; the helper only reads it, and it is cleared below on every path.
            unsafe { propvariant_to_string(&variant) }
        } else {
            None
        };
        // SAFETY: zero-initialized PROPVARIANT is VT_EMPTY (clear is a no-op); a filled variant
        // is released here, on success and failure alike, so no value leaks.
        unsafe {
            let _ = PropVariantClear(&mut variant);
        }
        value
    }

    /// SAFETY: `variant` must point to an initialized `PROPVARIANT` valid for the call (never
    /// bare or partially initialized memory); it is only read, not mutated or cleared. The COM
    /// string from `PropVariantToStringAlloc` is freed with `CoTaskMemFree` on every path.
    unsafe fn propvariant_to_string(variant: &PROPVARIANT) -> Option<String> {
        let ptr = PropVariantToStringAlloc(variant).ok()?;
        let text = if ptr.is_null() {
            None
        } else {
            ptr.to_string().ok()
        };
        CoTaskMemFree(Some(ptr.0 as *const c_void));
        text
    }

    fn query_u32(reader: &IWICMetadataQueryReader, name: &str) -> Option<u32> {
        query_string(reader, name).and_then(|value| value.trim().parse::<u32>().ok())
    }

    /// Tried in order, first 1..=8 wins: `System.Photo.Orientation`, TIFF tag 274 in
    /// IFD0/APP1/SubIFD, XMP `tiff:Orientation`.
    const ORIENTATION_QUERY_PATHS: &[&str] = &[
        "System.Photo.Orientation",
        "/ifd/{ushort=274}",
        "/app1/ifd/{ushort=274}",
        "/SubIFD/{ushort=274}",
        "/xmp/{wstr=http://ns.adobe.com/tiff/1.0/}Orientation",
    ];

    fn query_orientation(frame: &IWICBitmapFrameDecode) -> Option<u8> {
        // SAFETY: `frame` is live; a frame without metadata returns Err (None), never crashes.
        let reader = unsafe { frame.GetMetadataQueryReader() }.ok()?;
        for path in ORIENTATION_QUERY_PATHS {
            if let Some(value) = query_u32(&reader, path) {
                if (1..=8).contains(&value) {
                    return Some(value as u8);
                }
            }
        }
        None
    }

    /// A batch of `IEnumString::Next` output slots. Every non-null PWSTR left in it is freed
    /// with `CoTaskMemFree` when the batch drops: the success, `cap` early-return, failing
    /// `Next` and unwind paths all free the COM strings exactly once, since each freed slot is
    /// nulled as it is freed and the batch is rebuilt inside every loop iteration.
    struct PwstrBatch([PWSTR; 16]);

    impl PwstrBatch {
        /// Frees every non-null slot and nulls it. Split out of `Drop` so the test can run the
        /// free loop twice on the same batch and prove the second pass frees nothing.
        fn free_all(&mut self) {
            for slot in &mut self.0 {
                if !slot.is_null() {
                    // SAFETY: `slot` is a non-null COM string from `IEnumString::Next` that has
                    // not been freed yet; freeing it once and nulling the slot rules out a
                    // second free when the array is inspected or dropped again.
                    unsafe { CoTaskMemFree(Some(slot.0 as *const c_void)) };
                    *slot = PWSTR::null();
                }
            }
        }
    }

    impl Drop for PwstrBatch {
        fn drop(&mut self) {
            self.free_all();
        }
    }

    /// All metadata paths the container exposes, capped at `cap`. Every non-null PWSTR COM
    /// string `Next` writes is owned by the local `PwstrBatch` guard, whose `Drop` frees
    /// whatever remains on a failing `Next`, the `cap` early return or an unwind.
    fn enumerate_paths(reader: &IWICMetadataQueryReader, cap: usize) -> Vec<String> {
        // SAFETY: `reader` is live; on success the enumerator yields COM-allocated PWSTRs owned
        // by that iteration's `PwstrBatch`; Err maps to an empty list.
        let Ok(enumerator) = (unsafe { reader.GetEnumerator() }) else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        loop {
            let mut batch = PwstrBatch([PWSTR::null(); 16]);
            let mut fetched = 0_u32;
            // SAFETY: `enumerator` is live; `batch.0` is 16 null PWSTR slots passed as celt, and
            // `fetched` is a valid out slot; S_FALSE (fewer) is detected via `fetched < 16`.
            // `batch` is rebuilt every iteration and owns every non-null slot `Next` writes, so
            // `break`, `return` or unwind frees them all exactly once via `PwstrBatch::drop`.
            let hr = unsafe { enumerator.Next(&mut batch.0, Some(&mut fetched)) };
            if hr.is_err() || fetched == 0 {
                break;
            }
            let count = (fetched as usize).min(batch.0.len());
            for item in &batch.0[..count] {
                if !item.is_null() {
                    // SAFETY: a non-null PWSTR from IEnumString::Next is a NUL-terminated COM
                    // string borrowed from `batch` (invalid UTF-16 returns Err); it is freed
                    // once by `PwstrBatch::drop` when this iteration ends or unwinds.
                    if let Ok(text) = unsafe { item.to_string() } {
                        paths.push(text);
                    }
                }
                if paths.len() >= cap {
                    return paths;
                }
            }
            if fetched < batch.0.len() as u32 {
                break;
            }
        }
        paths
    }

    #[cfg(test)]
    mod pwstr_batch_tests {
        use super::PwstrBatch;
        use windows::core::PWSTR;
        use windows::Win32::System::Com::CoTaskMemAlloc;

        /// A COM-allocated NUL-terminated UTF-16 copy of `text`, freed by `PwstrBatch::drop`.
        fn com_wide(text: &str) -> PWSTR {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = wide.len() * std::mem::size_of::<u16>();
            // SAFETY: `CoTaskMemAlloc` with a non-zero byte count returns an uninitialized block
            // of that size (or null, asserted below); the block is written in full before read.
            let raw = unsafe { CoTaskMemAlloc(bytes) } as *mut u16;
            assert!(!raw.is_null(), "CoTaskMemAlloc failed");
            // SAFETY: `raw` points to `bytes` bytes of freshly allocated, uninitialized memory
            // and `wide` holds `wide.len()` initialized u16s; the ranges do not overlap and the
            // block is large enough for the copy.
            unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), raw, wide.len()) };
            PWSTR(raw)
        }

        #[test]
        fn pwstr_batch_drop_frees_every_non_null_slot_once() {
            let mut batch = PwstrBatch([PWSTR::null(); 16]);
            batch.0[0] = com_wide("alpha");
            batch.0[5] = com_wide("beta");
            batch.0[15] = com_wide("gamma");
            // `free_all` is exactly what `Drop` runs; every freed slot is nulled, so running it
            // a second time (and the automatic `Drop` when `batch` goes out of scope) must free
            // nothing. Explicit `PwstrBatch::drop` is rejected by rustc (E0040), hence the split.
            batch.free_all();
            assert!(batch.0.iter().all(|slot| slot.is_null()));
            batch.free_all();
            assert!(batch.0.iter().all(|slot| slot.is_null()));
            drop(batch);
        }
    }

    /// Up to 4 WIC color contexts -> `(last ICC bytes <= 8 MiB, last non-zero ExifColorSpace)`.
    fn read_color_contexts(frame: &IWICBitmapFrameDecode) -> (Option<Vec<u8>>, Option<u32>) {
        const MAX_CONTEXTS: usize = 4;
        const MAX_ICC_BYTES: u32 = 8 * 1024 * 1024;
        let mut contexts: [Option<IWICColorContext>; MAX_CONTEXTS] = Default::default();
        let mut count = 0_u32;
        // SAFETY: `frame` is live; the wrapper passes contexts.len()=4 as cCount and WIC fills
        // owned Option<IWICColorContext> slots (initial None) plus the count; first `count` read.
        if unsafe { frame.GetColorContexts(&mut contexts, &mut count) }.is_err() {
            return (None, None);
        }
        let mut profile = None;
        let mut color_space = None;
        for context in contexts.iter_mut().take(count as usize).flatten() {
            // SAFETY: `context` is live; GetExifColorSpace takes no pointers; Err is ignored.
            if let Ok(space) = unsafe { context.GetExifColorSpace() } {
                if space != 0 {
                    color_space = Some(space);
                }
            }
            let mut actual = 0_u32;
            // The generated binding always passes a buffer pointer, but WIC only reports the
            // profile size when the buffer pointer is NULL, so ask the vtable directly.
            // SAFETY: `context` is live with its vtable; as_raw is `this`; cbBuffer=0 + NULL
            // pbBuffer asks only for the required size in `actual`, per the vtable signature.
            let hr = unsafe {
                let vtable = Interface::vtable(context);
                (vtable.GetProfileBytes)(
                    Interface::as_raw(context),
                    0,
                    std::ptr::null_mut(),
                    &mut actual,
                )
            };
            if hr.is_err() || actual == 0 || actual > MAX_ICC_BYTES {
                continue;
            }
            let mut buffer = vec![0_u8; actual as usize];
            // SAFETY: `context` is live; `buffer` is `actual` bytes from the sizing call and its
            // length is cbBuffer; WIC updates `actual` and truncate() clamps it.
            if unsafe { context.GetProfileBytes(&mut buffer, &mut actual) }.is_ok() {
                buffer.truncate(actual as usize);
                profile = Some(buffer);
            }
        }
        (profile, color_space)
    }

    const EXIF_QUERY_FIELDS: &[(&str, &str)] = &[
        ("System.Photo.Make", "Make"),
        ("System.Photo.Model", "Model"),
        ("System.Photo.DateTaken", "DateTimeOriginal"),
        ("System.Photo.ExposureTime", "ExposureTime"),
        ("System.Photo.FNumber", "FNumber"),
        ("System.Photo.ISOSpeed", "ISO"),
        ("System.Photo.FocalLength", "FocalLength"),
        ("System.Photo.LensModel", "LensModel"),
        ("System.Photo.Orientation", "Orientation"),
    ];

    const XMP_QUERY_FIELDS: &[(&str, &str)] = &[
        (
            "/xmp/{wstr=http://ns.adobe.com/tiff/1.0/}Orientation",
            "tiff:Orientation",
        ),
        (
            "/xmp/{wstr=http://ns.adobe.com/xap/1.0/}Rating",
            "xmp:Rating",
        ),
        ("/xmp/{wstr=http://ns.adobe.com/xap/1.0/}Label", "xmp:Label"),
        (
            "/xmp/{wstr=http://ns.adobe.com/xap/1.0/}CreatorTool",
            "xmp:CreatorTool",
        ),
        (
            "/xmp/{wstr=http://purl.org/dc/elements/1.1/}title",
            "dc:title",
        ),
        (
            "/xmp/{wstr=http://purl.org/dc/elements/1.1/}description",
            "dc:description",
        ),
        (
            "/xmp/{wstr=http://purl.org/dc/elements/1.1/}rights",
            "dc:rights",
        ),
        (
            "/xmp/{wstr=http://purl.org/dc/elements/1.1/}creator",
            "dc:creator",
        ),
    ];

    #[cfg(test)]
    pub(super) fn diagnostics(path: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(decoder) = open_decoder(path) else {
            out.push("decoder: ERR".to_string());
            return out;
        };
        // SAFETY: `decoder` is live; GetFrameCount takes no pointers and Err maps to 0.
        let count = unsafe { decoder.GetFrameCount() }.unwrap_or(0);
        out.push(format!("frame_count={count}"));
        for index in 0..count.min(8) {
            // SAFETY: `decoder` is live and `index < count.min(8) <= count`; out-of-range would
            // return Err, not UB; `frame` stays alive through the loop body.
            let Ok(frame) = (unsafe { decoder.GetFrame(index) }) else {
                out.push(format!("frame{index}: ERR"));
                continue;
            };
            if let Ok((width, height)) = source_size(&frame) {
                out.push(format!("frame{index}={width}x{height}"));
            }
            if let Some(thumbnail) = thumbnail_source(&frame, &decoder) {
                if let Some((width, height)) = source_dims(&thumbnail) {
                    out.push(format!("  frame{index}_thumb={width}x{height}"));
                }
            }
            // SAFETY: `frame` is live; a frame without a metadata reader returns Err (skipped).
            if let Ok(reader) = unsafe { frame.GetMetadataQueryReader() } {
                for query in [
                    "/ifd/{ushort=256}",
                    "/ifd/{ushort=257}",
                    "/ifd/{ushort=279}",
                    "/SubIFD/{ushort=256}",
                    "/SubIFD/{ushort=257}",
                    "System.Image.HorizontalSize",
                    "System.Image.VerticalSize",
                    "/app1/ifd/{ushort=256}",
                    "/app1/ifd/{ushort=257}",
                ] {
                    if let Some(value) = query_string(&reader, query) {
                        out.push(format!("    {query}={value}"));
                    }
                }
            }
        }
        out
    }

    pub(super) fn probe_metadata(path: &Path, opts: &MetadataOptions) -> WicRawMetadata {
        let mut out = WicRawMetadata::default();
        if !opts.any_enabled() {
            return out;
        }
        let Ok(decoder) = open_decoder(path) else {
            return out;
        };
        let Ok(frame) = first_frame(&decoder) else {
            return out;
        };
        // SAFETY: `frame` is live; no reader returns Err (None); only ICC still runs.
        let reader = unsafe { frame.GetMetadataQueryReader() }.ok();
        if let Some(reader) = &reader {
            if opts.exif || opts.xmp || opts.iptc {
                out.available_paths = enumerate_paths(reader, 256);
            }
            if opts.exif {
                out.orientation = query_orientation(&frame);
                for (query, label) in EXIF_QUERY_FIELDS {
                    if let Some(value) = query_string(reader, query) {
                        if !value.is_empty() {
                            out.exif_fields.push(((*label).to_string(), value));
                        }
                    }
                }
            }
            if opts.xmp {
                for (query, label) in XMP_QUERY_FIELDS {
                    if let Some(value) = query_string(reader, query) {
                        if !value.is_empty() {
                            out.xmp_fields.push(((*label).to_string(), value));
                        }
                    }
                }
            }
            if opts.iptc {
                // IPTC paths differ per format; keep string values whose path names it.
                let mut count = 0_usize;
                for query in out.available_paths.iter().filter(|query| {
                    let lower = query.to_ascii_lowercase();
                    lower.contains("iptc") || lower.contains("app13")
                }) {
                    if count >= 64 {
                        break;
                    }
                    if let Some(value) = query_string(reader, query) {
                        if !value.is_empty() {
                            out.iptc_fields.push((query.clone(), value));
                            count += 1;
                        }
                    }
                }
            }
        }
        if opts.icc {
            let (profile, color_space) = read_color_contexts(&frame);
            out.icc_profile = profile;
            out.color_space = color_space;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_within_preserves_aspect_and_never_zeroes_a_side() {
        assert_eq!(fit_within(4000, 3000, 1024), (1024, 768));
        assert_eq!(fit_within(3000, 4000, 1024), (768, 1024));
        assert_eq!(fit_within(100, 50, 1024), (100, 50));
        assert_eq!(fit_within(100, 50, 0), (100, 50));
        let (width, height) = fit_within(10_000, 3, 16);
        assert!(width >= 1 && height >= 1);
        assert!(width <= 16 && height <= 16);
    }

    #[test]
    fn thumbnail_must_be_large_enough_and_match_the_frame_aspect() {
        // 3:2 frame, 3:2 preview at a usable size.
        assert!(thumbnail_is_useful(1600, 1067, 6000, 4000, 512));
        // Tiny preview for a big request is not worth upscaling.
        assert!(!thumbnail_is_useful(160, 107, 6000, 4000, 512));
        // A 1024 preview serves a 1024 request exactly and a 2048 one at 2x, but not 4096.
        assert!(thumbnail_is_useful(1024, 683, 6000, 4000, 1024));
        assert!(thumbnail_is_useful(1024, 683, 6000, 4000, 2048));
        assert!(!thumbnail_is_useful(1024, 683, 6000, 4000, 4096));
        // A panoramic preview of a 3:2 frame is letterboxed, not a thumbnail of the frame.
        assert!(!thumbnail_is_useful(1600, 600, 6000, 4000, 512));
        // Orientation-swapped previews are accepted: 4000x6000 rotated is 6000x4000.
        assert!(thumbnail_is_useful(1600, 2400, 4000, 6000, 512));
        assert!(!thumbnail_is_useful(0, 0, 6000, 4000, 512));
        assert!(!thumbnail_is_useful(1600, 1067, 6000, 4000, 0));
    }

    #[test]
    fn raw_extensions_are_supported_media() {
        use crate::image_loader::{is_raw_image, is_supported_image, is_supported_media};
        for name in [
            "photo.cr2",
            "photo.CR3",
            "photo.nef",
            "photo.arw",
            "photo.dng",
            "photo.raf",
            "photo.orf",
            "photo.rw2",
            "photo.x3f",
            "photo.3fr",
            "photo.srw",
            "photo.ari",
            "photo.arq",
        ] {
            let path = Path::new(name);
            assert!(is_raw_image(path), "{name} must be RAW");
            assert!(is_supported_image(path), "{name} must be a supported image");
            assert!(is_supported_media(path), "{name} must be supported media");
        }
        assert!(!is_raw_image(Path::new("photo.tif")));
        assert!(is_supported_image(Path::new("photo.tif")));
    }

    /// Real-sample harness: CC0 RAW files from raw.pixls.us in `.scratch/test-samples/raw/`
    /// (override `RIV_RAW_SAMPLES_DIR`). Run:
    /// `cargo test --bin rust-image-viewer wic_raw -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs real RAW samples in .scratch/test-samples/raw (download from raw.pixls.us)"]
    fn wic_raw_real_samples() {
        let dir = std::env::var_os("RIV_RAW_SAMPLES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/test-samples/raw")
            });
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!(
                "no RAW samples at {} (set RIV_RAW_SAMPLES_DIR)",
                dir.display()
            );
            return;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "sample directory is empty");

        let mut decoded = 0_usize;
        for path in &paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            println!("\n== {name}");
            for line in platform::diagnostics(path) {
                println!("  {line}");
            }
            let dimensions = probe_wic_raw_dimensions(path);
            println!("  probe: {dimensions:?}");
            let full = load_wic_raw_rgba(path, 0, false);
            match &full {
                Ok(raw) => {
                    decoded += 1;
                    println!(
                        "  full: {}x{} (source {}x{}) bytes={} orientation={:?} frame_oriented={}",
                        raw.width,
                        raw.height,
                        raw.source_width,
                        raw.source_height,
                        raw.rgba.len(),
                        raw.wic_orientation,
                        raw.frame_already_oriented
                    );
                }
                Err(err) => println!("  full: ERR {err}"),
            }
            let thumb = load_wic_raw_rgba(path, 256, true);
            match &thumb {
                Ok(raw) => println!(
                    "  thumb256: {}x{} used_thumbnail={} thumb_oriented={}",
                    raw.width, raw.height, raw.used_thumbnail, raw.thumbnail_already_oriented
                ),
                Err(err) => println!("  thumb256: ERR {err}"),
            }
            let scaled = load_wic_raw_rgba(path, 1024, false);
            match &scaled {
                Ok(raw) => println!(
                    "  scaled1024: {}x{} (source {}x{})",
                    raw.width, raw.height, raw.source_width, raw.source_height
                ),
                Err(err) => println!("  scaled1024: ERR {err}"),
            }
            let metadata = probe_wic_raw_metadata(path, &MetadataOptions::all_enabled());
            println!(
                "  metadata: orientation={:?} exif={:?} xmp={:?} iptc={} icc={} color_space={:?} paths={}",
                metadata.orientation,
                metadata.exif_fields,
                metadata.xmp_fields,
                metadata.iptc_fields.len(),
                metadata.icc_profile.as_ref().map_or(0, Vec::len),
                metadata.color_space,
                metadata.available_paths.len()
            );
            for path_name in metadata.available_paths.iter().take(12) {
                println!("    path: {path_name}");
            }
            // Probe and full load must agree on failure. Caveat: `load_wic_raw_rgba` can still
            // succeed via `embedded_preview_only`, so a preview-only sample trips this assertion.
            assert!(dimensions.is_ok() || full.is_err());
        }
        println!("\ndecoded {decoded}/{} samples", paths.len());
        // At least the DNG-class samples must decode when the codec is installed.
        assert!(
            decoded > 0,
            "no sample decoded: is the Raw Image Extension installed?"
        );
    }

    /// Metadata probes must cost nothing for disabled standards and must fill what container
    /// parsing missed for proprietary RAW containers.
    #[test]
    #[ignore = "needs real RAW samples in .scratch/test-samples/raw (download from raw.pixls.us)"]
    fn wic_raw_metadata_respects_options() {
        let dir = std::env::var_os("RIV_RAW_SAMPLES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/test-samples/raw")
            });
        let Some(sample) = std::fs::read_dir(&dir).ok().and_then(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .find(|path| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("cr3"))
                })
        }) else {
            eprintln!("no CR3 sample in {}; skipping", dir.display());
            return;
        };

        let none = probe_wic_raw_metadata(&sample, &MetadataOptions::none());
        assert!(none.orientation.is_none());
        assert!(none.exif_fields.is_empty());
        assert!(none.xmp_fields.is_empty());
        assert!(none.iptc_fields.is_empty());
        assert!(none.icc_profile.is_none());
        assert!(none.available_paths.is_empty());

        let all = probe_wic_raw_metadata(&sample, &MetadataOptions::all_enabled());
        println!("wic metadata: {all:?}");
        assert!(all.orientation.is_some(), "CR3 must expose an orientation");

        let exif_only = probe_wic_raw_metadata(
            &sample,
            &MetadataOptions {
                xmp: false,
                ..MetadataOptions::all_enabled()
            },
        );
        assert!(exif_only.xmp_fields.is_empty());

        // The public entry point falls back to WIC for standards our parser could not find.
        let summary = crate::image_metadata::probe_metadata_from_path(
            &sample,
            &MetadataOptions::all_enabled(),
        );
        println!("summary: {summary:?}");
        assert!(summary.exif.is_some(), "CR3 EXIF must come from WIC");
        assert_eq!(
            summary.exif.as_ref().and_then(|exif| exif.orientation),
            all.orientation
        );
    }

    /// Copies the first DNG sample, patches its IFD0 Orientation tag to 6, and checks WIC frame
    /// dims plus orientation applied once (unchanged off, swapped dims with EXIF on).
    #[test]
    #[ignore = "needs real RAW samples in .scratch/test-samples/raw (download from raw.pixls.us)"]
    fn wic_raw_orientation_behavior() {
        let dir = std::env::var_os("RIV_RAW_SAMPLES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/test-samples/raw")
            });
        let Some(sample) = std::fs::read_dir(&dir).ok().and_then(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .find(|path| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("dng"))
                })
        }) else {
            eprintln!(
                "no DNG sample in {}; skipping orientation test",
                dir.display()
            );
            return;
        };
        let bytes = std::fs::read(&sample).expect("read sample");
        // Patch the IFD0 TIFF Orientation entry (tag 0x0112, SHORT) to 6 (II/MM both handled).
        let patched = patch_tiff_orientation(&bytes, 6);
        let Some(patched) = patched else {
            eprintln!("orientation tag not found in {}", sample.display());
            return;
        };
        let temp =
            std::env::temp_dir().join(format!("riv-wic-orientation-{}.dng", std::process::id()));
        std::fs::write(&temp, &patched).expect("write patched sample");
        let original = probe_wic_raw_dimensions(&sample);
        let rotated = probe_wic_raw_dimensions(&temp);
        let metadata = probe_wic_raw_metadata(&temp, &MetadataOptions::all_enabled());
        println!("sample: {}", sample.display());
        println!("  orientation tag after patch: {:?}", metadata.orientation);
        println!("  frame size original: {original:?}");
        println!("  frame size with orientation=6: {rotated:?}");
        for (label, path) in [("original", &sample), ("orientation=6", &temp)] {
            for (max_side, prefer) in [(0, false), (256, true), (1024, true)] {
                match load_wic_raw_rgba(path, max_side, prefer) {
                    Ok(raw) => println!(
                        "  {label} side={max_side} prefer={prefer}: {}x{} source {}x{} thumbnail={} thumb_oriented={} frame_oriented={}",
                        raw.width,
                        raw.height,
                        raw.source_width,
                        raw.source_height,
                        raw.used_thumbnail,
                        raw.thumbnail_already_oriented,
                        raw.frame_already_oriented
                    ),
                    Err(err) => println!("  {label} side={max_side} prefer={prefer}: ERR {err}"),
                }
            }
        }
        // The orientation is applied exactly once by the display path: zero times with the
        // toggles off, and once (source dims swapped) with EXIF on.
        if let Ok(frame) = load_wic_raw_rgba(&temp, 0, false) {
            let off = crate::image_metadata::MetadataOptions::none();
            let (_, _, off_w, off_h, _) =
                LoadedImage::load_static_raw_rgba_with_options(&temp, None, &off, false, None)
                    .expect("tiled decode with metadata off");
            assert_eq!(
                (off_w, off_h),
                (frame.width, frame.height),
                "orientation off must not rotate WIC pixels"
            );
            let exif_on = crate::image_metadata::MetadataOptions {
                exif: true,
                ..crate::image_metadata::MetadataOptions::none()
            };
            let orientation = metadata.orientation.unwrap_or(1);
            let (expected_w, expected_h) = crate::image_metadata::apply_orientation_dims(
                frame.width,
                frame.height,
                orientation,
            );
            let (_, _, on_w, on_h, _) =
                LoadedImage::load_static_raw_rgba_with_options(&temp, None, &exif_on, false, None)
                    .expect("tiled decode with EXIF on");
            assert_eq!(
                (on_w, on_h),
                (expected_w, expected_h),
                "EXIF orientation {orientation} must be applied exactly once"
            );
        }
        let _ = std::fs::remove_file(&temp);
        assert!(rotated.is_ok(), "patched DNG must still decode");
        assert_eq!(
            metadata.orientation,
            Some(6),
            "the patched orientation tag must be visible to WIC"
        );
        assert_eq!(
            original.ok(),
            rotated.ok(),
            "WIC frame dimensions: orientation does not resize the decoded frame"
        );
    }

    /// Rewrite the first classic-TIFF IFD0 Orientation entry (tag 0x0112, SHORT) to `value`;
    /// `None` if missing. Test-only: no BigTIFF, assumes a well-formed 4-byte value field.
    fn patch_tiff_orientation(bytes: &[u8], value: u16) -> Option<Vec<u8>> {
        let mut out = bytes.to_vec();
        let le = out.starts_with(b"II*\0");
        let be = out.starts_with(b"MM\0*");
        if !le && !be {
            return None;
        }
        let read_u16 = |data: &[u8], offset: usize| -> Option<u16> {
            let slice = data.get(offset..offset + 2)?;
            Some(if le {
                u16::from_le_bytes([slice[0], slice[1]])
            } else {
                u16::from_be_bytes([slice[0], slice[1]])
            })
        };
        let read_u32 = |data: &[u8], offset: usize| -> Option<u32> {
            let slice = data.get(offset..offset + 4)?;
            Some(if le {
                u32::from_le_bytes(slice.try_into().ok()?)
            } else {
                u32::from_be_bytes(slice.try_into().ok()?)
            })
        };
        let ifd = read_u32(&out, 4)? as usize;
        let count = read_u16(&out, ifd)? as usize;
        for index in 0..count {
            let entry = ifd + 2 + index * 12;
            let tag = read_u16(&out, entry)?;
            if tag == 0x0112 {
                let field_type = read_u16(&out, entry + 2)?;
                if field_type == 3 {
                    let offset = entry + 8;
                    if le {
                        out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
                    } else {
                        out[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
                    }
                    return Some(out);
                }
            }
        }
        None
    }
}
