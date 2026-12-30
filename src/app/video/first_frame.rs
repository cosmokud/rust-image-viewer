//! Video-thumbnail first-frame extraction: software GStreamer attempt (alpha-decodebin
//! retry + memo), Windows shell thumbnailer, hardware-decode last resort, plus pure
//! scale/color/NV12->RGBA helpers.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

#[derive(Clone, Copy, Default, Debug)]
struct FirstFrameAttemptDiag {
    wait_outcome: Option<WaitOutcome>,
    seeked_zero: bool,
}

fn emit_thumb_extract_trace(
    source: &'static str,
    started: Option<Instant>,
    path: &Path,
    max_side: u32,
    diag: FirstFrameAttemptDiag,
    frame: Option<&FirstFrame>,
) {
    crate::diag::trace_lazy("thumb-extract", || {
        let elapsed_ms = started.map_or(0, |t| t.elapsed().as_millis());
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_else(|| "none".to_string());
        let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let wait = diag.wait_outcome.map_or("none", |w| match w {
            WaitOutcome::FrameReady => "frame_ready",
            WaitOutcome::Error => "error",
            WaitOutcome::NoVideoStream => "no_video",
            WaitOutcome::TimedOut => "timed_out",
        });
        let (out_dims, orig_dims) = match frame {
            Some(f) => (
                format!("{}x{}", f.width, f.height),
                format!("{}x{}", f.original_width, f.original_height),
            ),
            None => ("0x0".to_string(), "0x0".to_string()),
        };
        format!(
            "source={source} ext={ext} bytes={bytes} elapsed_ms={elapsed_ms} wait_outcome={wait} seeked_zero={} out_dims={out_dims} orig_dims={orig_dims} max_side={max_side}",
            diag.seeked_zero
        )
    });
}

pub(crate) fn extract_video_first_frame_thumbnail(
    path: &Path,
    max_texture_side: u32,
) -> Option<FirstFrame> {
    let started = crate::diag::enabled().then(Instant::now);

    if !gstreamer_runtime_available() {
        let Some((pixels, width, height, original_width, original_height)) =
            extract_video_first_frame_without_gstreamer(path, max_texture_side)
        else {
            emit_thumb_extract_trace(
                "failed",
                started,
                path,
                max_texture_side,
                FirstFrameAttemptDiag::default(),
                None,
            );
            return None;
        };

        let frame = FirstFrame::new(pixels, width, height, original_width, original_height);
        emit_thumb_extract_trace(
            "win_shell",
            started,
            path,
            max_texture_side,
            FirstFrameAttemptDiag::default(),
            Some(&frame),
        );
        return Some(frame);
    }

    use gstreamer as gst;

    // Decoder preference before `gst::init()`; AV1 stability ranks after a successful init. Cached.
    pub(crate) static GST_INIT: OnceLock<Result<(), ()>> = OnceLock::new();
    let init_result = GST_INIT.get_or_init(|| {
        crate::video_player::apply_pending_decoder_preference_before_gst_init();
        let result = gst::init().map_err(|_| ());
        if result.is_ok() {
            crate::video_player::apply_av1_decoder_stability_ranks();
        }
        result
    });
    if init_result.is_err() {
        emit_thumb_extract_trace(
            "failed",
            started,
            path,
            max_texture_side,
            FirstFrameAttemptDiag::default(),
            None,
        );
        return None;
    }

    // VP8/VP9-alpha files fail on the alpha decodebin path (`alphacombine` errors on the first
    // buffer). A failed alpha attempt is memoized (path+mtime) and retried once with the alpha
    // decodebins demoted to opaque; a memo hit demotes before the first attempt instead.
    let fallback = crate::video_player::alpha_opaque_fallback_enabled();
    let memoized = crate::video_player::alpha_opaque_memoized(path);
    let mut alpha_error = None;
    let mut sw_diag = FirstFrameAttemptDiag::default();
    let sw_frame = {
        let _guard = (memoized && fallback).then(crate::video_player::demote_alpha_decodebins);
        extract_first_frame_attempt(
            path,
            max_texture_side,
            &mut alpha_error,
            true,
            Some(&mut sw_diag),
        )
    };
    if let Some(frame) = sw_frame {
        emit_thumb_extract_trace(
            "gst_sw",
            started,
            path,
            max_texture_side,
            sw_diag,
            Some(&frame),
        );
        return Some(frame);
    }
    if !memoized && fallback {
        if let Some(reason) = alpha_error.as_deref() {
            crate::video_player::note_alpha_opaque_fallback(path, reason);
            let _guard = crate::video_player::demote_alpha_decodebins();
            let mut retry_diag = FirstFrameAttemptDiag::default();
            if let Some(frame) = extract_first_frame_attempt(
                path,
                max_texture_side,
                &mut None,
                true,
                Some(&mut retry_diag),
            ) {
                emit_thumb_extract_trace(
                    "gst_sw_alpha_retry",
                    started,
                    path,
                    max_texture_side,
                    retry_diag,
                    Some(&frame),
                );
                return Some(frame);
            }
        }
    }

    // Software decoding failed (e.g. HEVC/H.265 or another codec without a GStreamer SW decoder).
    // Prefer the OS thumbnailer first so a folder sweep of hardware-only videos never spawns a
    // trail of short-lived D3D12 decoder devices that could exhaust GPU memory / lose wgpu.
    if let Some((pixels, width, height, original_width, original_height)) =
        extract_video_first_frame_without_gstreamer(path, max_texture_side)
    {
        let frame = FirstFrame::new(pixels, width, height, original_width, original_height);
        emit_thumb_extract_trace(
            "win_shell",
            started,
            path,
            max_texture_side,
            sw_diag,
            Some(&frame),
        );
        return Some(frame);
    }

    // Last resort when both software GStreamer and OS thumbnailer failed: allow hardware decoders.
    let mut hw_diag = FirstFrameAttemptDiag::default();
    let hw_frame =
        extract_first_frame_attempt(path, max_texture_side, &mut None, false, Some(&mut hw_diag));
    emit_thumb_extract_trace(
        if hw_frame.is_some() {
            "gst_hw"
        } else {
            "failed"
        },
        started,
        path,
        max_texture_side,
        hw_diag,
        hw_frame.as_ref(),
    );
    hw_frame
}

/// Drains queued bus messages up to the first `Error`; returns its alpha-path reason, or
/// `None` when that error is not alpha-related (or no error is queued).
pub(crate) fn alpha_bus_error(pipeline: &gstreamer::Pipeline) -> Option<String> {
    use gstreamer::prelude::*;

    let bus = pipeline.bus()?;
    while let Some(msg) = bus.pop() {
        if let gstreamer::MessageView::Error(err) = msg.view() {
            let src_factory = crate::video_player::message_src_factory(&msg);
            return crate::video_player::alpha_decode_error_reason(
                src_factory.as_deref(),
                &format!("{}", err.error()),
                err.debug().as_deref(),
            );
        }
    }
    None
}

/// Outcome of `wait_for_frame`: the appsink preroll slot filled, the bus reported an error,
/// PAUSED/EOS was reached with no frame, or the deadline expired.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WaitOutcome {
    FrameReady,
    Error,
    NoVideoStream,
    TimedOut,
}

/// Even, aspect-preserving square-pixel dims for `videoscale` when the stream exceeds
/// `max_texture_side` or has non-square PAR: `display_*` aspect, scale capped at 1.0,
/// rounded to even and clamped to `max(2, max_texture_side & !1)`. `None` for zero dims or
/// an already square-pixel frame (`display == coded`) that fits, so small/odd frames stay
/// untouched (neither upscaled nor rounded).
pub(crate) fn compute_first_frame_scale_target(
    coded_width: u32,
    coded_height: u32,
    display_width: u32,
    display_height: u32,
    max_texture_side: u32,
) -> Option<(u32, u32)> {
    if coded_width == 0 || coded_height == 0 || display_width == 0 || display_height == 0 {
        return None;
    }

    if display_width <= max_texture_side
        && display_height <= max_texture_side
        && display_width == coded_width
        && display_height == coded_height
    {
        return None;
    }

    let max_even = (max_texture_side & !1).max(2);
    let max_side = max_even as f64;
    let scale = (max_side / display_width as f64)
        .min(max_side / display_height as f64)
        .min(1.0);
    let round_even = |value: f64| -> u32 {
        let rounded = value.round().max(2.0) as u32;
        (rounded & !1).max(2).min(max_even)
    };
    let target_w = round_even((display_width as f64) * scale);
    let target_h = round_even((display_height as f64) * scale);
    Some((target_w, target_h))
}

/// Reconciles pre-`videoflip` display dims with post-`videoflip` coded dims.
///
/// A 90°/270° `videoflip` rotation flips landscape/portrait orientation, so the pre-flip
/// `(display_w, display_h)` is swapped to match the rotated dims `VideoPlayer` reports;
/// otherwise pre-flip dims are kept. Missing/zero pre-flip dims fall back to
/// `post_flip_display`; square pre- or post-flip dims never swap.
pub(crate) fn resolve_original_display_dimensions(
    pre_flip_display: Option<(u32, u32)>,
    post_flip_coded: (u32, u32),
    post_flip_display: (u32, u32),
) -> (u32, u32) {
    let Some((display_w, display_h)) = pre_flip_display else {
        return post_flip_display;
    };
    if display_w == 0 || display_h == 0 {
        return post_flip_display;
    }
    let (final_w, final_h) = post_flip_coded;
    if display_w != display_h
        && final_w != final_h
        && (display_w > display_h) != (final_w > final_h)
    {
        (display_h, display_w)
    } else {
        (display_w, display_h)
    }
}

/// YUV->RGB matrix: explicit tags win (`Fcc`->BT.601, `Smpte240m`->BT.709, `Bt2020`
/// stays); untagged streams use `width >= 1280 || height >= 720` -> BT.709 on the
/// pre-scale display dims so downscaling before `appsink` never demotes an untagged HD
/// stream to BT.601.
pub(crate) fn resolve_first_frame_color_matrix(
    matrix: gstreamer_video::VideoColorMatrix,
    original_width: u32,
    original_height: u32,
) -> crate::video_player::VideoColorMatrix {
    match matrix {
        gstreamer_video::VideoColorMatrix::Bt601 | gstreamer_video::VideoColorMatrix::Fcc => {
            crate::video_player::VideoColorMatrix::Bt601
        }
        gstreamer_video::VideoColorMatrix::Bt709 | gstreamer_video::VideoColorMatrix::Smpte240m => {
            crate::video_player::VideoColorMatrix::Bt709
        }
        gstreamer_video::VideoColorMatrix::Bt2020 => crate::video_player::VideoColorMatrix::Bt2020,
        _ => {
            if original_width >= 1280 || original_height >= 720 {
                crate::video_player::VideoColorMatrix::Bt709
            } else {
                crate::video_player::VideoColorMatrix::Bt601
            }
        }
    }
}

/// Strided NV12 `Y` + interleaved `UV` planes (odd dims OK; chroma nearest at `(col/2, row/2)`)
/// to tightly packed RGBA8 with the `Kr`/`Kb` BT.601/BT.709/BT.2020 coefficients shared
/// with `VideoPlayer`'s GPU NV12 shader and `d3d12convert` (bypassing CPU `videoconvert`'s
/// BT.601 darkening). `range` selects Limited (16..235) / Full input scaling; alpha is 255.
/// `None` on zero dims, bad strides or short planes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nv12_planes_to_rgba(
    y_plane: &[u8],
    y_stride: usize,
    uv_plane: &[u8],
    uv_stride: usize,
    width: u32,
    height: u32,
    matrix: crate::video_player::VideoColorMatrix,
    range: crate::video_player::VideoColorRange,
) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || y_stride < w {
        return None;
    }
    let uv_h = h.div_ceil(2);
    let uv_row_bytes = w.div_ceil(2).checked_mul(2)?;
    if uv_stride < uv_row_bytes {
        return None;
    }
    let y_needed = (h - 1).checked_mul(y_stride)?.checked_add(w)?;
    let uv_needed = (uv_h - 1)
        .checked_mul(uv_stride)?
        .checked_add(uv_row_bytes)?;
    if y_plane.len() < y_needed || uv_plane.len() < uv_needed {
        return None;
    }

    let (kr, kb) = match matrix {
        crate::video_player::VideoColorMatrix::Bt601 => (0.299f32, 0.114f32),
        crate::video_player::VideoColorMatrix::Bt709 => (0.2126f32, 0.0722f32),
        crate::video_player::VideoColorMatrix::Bt2020 => (0.2627f32, 0.0593f32),
    };
    let kg = 1.0 - kr - kb;
    let c_rv = 2.0 * (1.0 - kr);
    let c_gu = -2.0 * kb * (1.0 - kb) / kg;
    let c_gv = -2.0 * kr * (1.0 - kr) / kg;
    let c_bu = 2.0 * (1.0 - kb);

    let (y_off, y_scale, uv_scale) = match range {
        crate::video_player::VideoColorRange::Limited => (16.0f32, 255.0 / 219.0, 255.0 / 224.0),
        crate::video_player::VideoColorRange::Full => (0.0f32, 1.0f32, 1.0f32),
    };

    let mut out = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
    for row in 0..h {
        let y_row = &y_plane[row * y_stride..row * y_stride + w];
        let uv_row = &uv_plane[(row / 2) * uv_stride..(row / 2) * uv_stride + uv_row_bytes];
        let dst_row = &mut out[row * w * 4..(row + 1) * w * 4];
        for col in 0..w {
            let y = (y_row[col] as f32 - y_off) * y_scale;
            let uv_idx = (col / 2) * 2;
            let u = (uv_row[uv_idx] as f32 - 128.0) * uv_scale;
            let v = (uv_row[uv_idx + 1] as f32 - 128.0) * uv_scale;

            let r = (y + c_rv * v).clamp(0.0, 255.0).round() as u8;
            let g = (y + c_gu * u + c_gv * v).clamp(0.0, 255.0).round() as u8;
            let b = (y + c_bu * u).clamp(0.0, 255.0).round() as u8;
            let idx = col * 4;
            dst_row[idx] = r;
            dst_row[idx + 1] = g;
            dst_row[idx + 2] = b;
            dst_row[idx + 3] = 255;
        }
    }
    Some(out)
}

/// RGBA-only limited-range (16-235 -> 0-255) expansion mirroring `process_video_sample` in
/// `video_player/labels.rs` (explicit range decides, else `guess_limited_range_rgba`);
/// returns whether pixels were expanded.
pub(crate) fn maybe_expand_limited_range_rgba(
    color_range: gstreamer_video::VideoColorRange,
    pixels: &mut [u8],
) -> bool {
    let should_expand = match color_range {
        gstreamer_video::VideoColorRange::Range16_235 => true,
        gstreamer_video::VideoColorRange::Range0_255 => false,
        _ => crate::video_player::guess_limited_range_rgba(pixels),
    };
    if should_expand {
        crate::video_player::expand_limited_range_rgba_in_place(pixels);
    }
    should_expand
}

/// One first-frame attempt on a fresh `uridecodebin` pipeline. `force_sw` pins software
/// decoders; `alpha_error` receives the alpha-path failure when that is what broke it;
/// `diag` collects wait/seek outcomes for tracing.
fn extract_first_frame_attempt(
    path: &Path,
    max_texture_side: u32,
    alpha_error: &mut Option<String>,
    force_sw: bool,
    mut diag: Option<&mut FirstFrameAttemptDiag>,
) -> Option<FirstFrame> {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    use gstreamer_video as gst_video;
    use gstreamer_video::prelude::*;
    use std::str::FromStr;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Deeply nested boxes overflow qtdemux's streaming-thread stack; skip the
    // file rather than creating the pipeline that walks it.
    if crate::video_player::reject_pathological_container(path).is_err() {
        return None;
    }

    let uri = gst::glib::filename_to_uri(path, None).ok()?.to_string();

    // Chain: videoscale -> scale capsfilter -> videoconvert -> videoflip (optional, only when
    // the element has `video-direction`; omitted otherwise) -> output capsfilter -> appsink.
    // Scaling in native decoded YUV/alpha before `videoconvert` shrinks 4K frames before
    // conversion; output caps omit `colorimetry=sRGB`, which would make `videoconvert` apply
    // a BT.709->sRGB TRC crush vs NV12/D3D12 `1:1:5:1` parity.
    let pipeline = gst::Pipeline::new();
    let uridecodebin = gst::ElementFactory::make("uridecodebin")
        .name("dec")
        .property("uri", &uri)
        .build()
        .ok()?;
    let videoscale = gst::ElementFactory::make("videoscale").build().ok()?;
    let scale_capsfilter = gst::ElementFactory::make("capsfilter").build().ok()?;
    let videoconvert = gst::ElementFactory::make("videoconvert").build().ok()?;
    let videoflip = gst::ElementFactory::make("videoflip")
        .build()
        .ok()
        .and_then(|flip| {
            if flip.find_property("video-direction").is_some() {
                flip.set_property_from_str("video-direction", "auto");
                Some(flip)
            } else {
                None
            }
        });
    // Prefer NV12 for opaque YUV streams so Rust converts YUV->RGBA with exact BT.709/BT.601
    // parity against `VideoPlayer`'s GPU NV12 shader and `d3d12convert` (bypassing GStreamer
    // CPU `videoconvert`'s BT.601 darkening on BT.709 streams), while keeping RGBA for alpha.
    let output_caps = gst::Caps::from_str("video/x-raw,format=(string){ NV12, RGBA }").ok()?;
    let output_capsfilter = gst::ElementFactory::make("capsfilter")
        .property("caps", &output_caps)
        .build()
        .ok()?;
    let appsink = gst_app::AppSink::builder()
        .name("sink")
        .max_buffers(1)
        .drop(true)
        .build();

    pipeline.add(&uridecodebin).ok()?;
    let mut chain: Vec<&gst::Element> = vec![&videoscale, &scale_capsfilter, &videoconvert];
    if let Some(ref flip) = videoflip {
        chain.push(flip);
    }
    chain.push(&output_capsfilter);
    chain.push(appsink.upcast_ref());

    pipeline.add_many(&chain).ok()?;
    gst::Element::link_many(&chain).ok()?;

    if force_sw {
        crate::video_thumbnail::force_software_decoding(&pipeline);
    }

    let original_display_dims: Arc<Mutex<Option<(u32, u32)>>> = Arc::new(Mutex::new(None));
    let original_display_dims_pad = Arc::clone(&original_display_dims);
    let video_pad_linked = Arc::new(AtomicBool::new(false));
    let videoscale_weak = videoscale.downgrade();
    let scale_capsfilter_weak = scale_capsfilter.downgrade();

    uridecodebin.connect_pad_added(move |_src, src_pad| {
        let caps = src_pad
            .current_caps()
            .unwrap_or_else(|| src_pad.query_caps(None));
        let Some(structure) = caps.structure(0) else {
            return;
        };
        if !structure.name().starts_with("video/") {
            return;
        }
        // First video pad wins: later video pads return early so they cannot overwrite the
        // scale caps or pre-flip display dims, and videoscale.sink links only once.
        if video_pad_linked.swap(true, Ordering::AcqRel) {
            return;
        }
        let (Some(videoscale), Some(scale_capsfilter)) =
            (videoscale_weak.upgrade(), scale_capsfilter_weak.upgrade())
        else {
            return;
        };
        if let Ok(video_info) = gst_video::VideoInfo::from_caps(&caps) {
            let coded_width = video_info.width();
            let coded_height = video_info.height();
            let par = video_info.par();
            let (display_w, display_h) = crate::video_thumbnail::video_display_dimensions(
                coded_width,
                coded_height,
                par.numer(),
                par.denom(),
                0,
            );
            if display_w > 0 && display_h > 0 {
                *original_display_dims_pad.lock() = Some((display_w, display_h));
                if let Some((target_w, target_h)) = compute_first_frame_scale_target(
                    coded_width,
                    coded_height,
                    display_w,
                    display_h,
                    max_texture_side,
                ) {
                    let scale_caps_str = format!(
                        "video/x-raw,width={},height={},pixel-aspect-ratio=1/1",
                        target_w, target_h
                    );
                    if let Ok(scale_caps) = gst::Caps::from_str(&scale_caps_str) {
                        scale_capsfilter.set_property("caps", &scale_caps);
                    }
                }
            }
        }
        if let Some(sink_pad) = videoscale.static_pad("sink") {
            if !sink_pad.is_linked() {
                let _ = src_pad.link(&sink_pad);
            }
        }
    });

    // `(rgba, final_w, final_h, original_display_w, original_display_h)`. `pad-added` caps
    // normally make videoscale deliver the final size; otherwise the fallback resize/downscale
    // runs here on the streaming thread from the mapped preroll buffer.
    type ExtractedFrame = (Vec<u8>, u32, u32, u32, u32);
    let frame_data: Arc<Mutex<Option<ExtractedFrame>>> = Arc::new(Mutex::new(None));
    let frame_data_clone = Arc::clone(&frame_data);
    let original_display_dims_preroll = Arc::clone(&original_display_dims);

    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_preroll(move |sink| {
                if let Ok(sample) = sink.pull_preroll() {
                    if let (Some(buffer), Some(caps)) = (sample.buffer(), sample.caps()) {
                        if let Ok(video_info) = gst_video::VideoInfo::from_caps(caps) {
                            let coded_width = video_info.width();
                            let coded_height = video_info.height();
                            let par = video_info.par();
                            let post_flip_display =
                                crate::video_thumbnail::video_display_dimensions(
                                    coded_width,
                                    coded_height,
                                    par.numer(),
                                    par.denom(),
                                    0,
                                );
                            let (display_width, display_height) =
                                resolve_original_display_dimensions(
                                    *original_display_dims_preroll.lock(),
                                    (coded_width, coded_height),
                                    post_flip_display,
                                );
                            if let Ok(vframe) = gst_video::VideoFrameRef::from_buffer_ref_readable(
                                buffer,
                                &video_info,
                            ) {
                                let strides = vframe.plane_stride();
                                let is_nv12 = video_info.format() == gst_video::VideoFormat::Nv12;
                                let repacked: Vec<u8>;
                                let src_rgba: Option<&[u8]> = if is_nv12 {
                                    if let (
                                        Some(&y_stride),
                                        Some(&uv_stride),
                                        Ok(y_plane),
                                        Ok(uv_plane),
                                    ) = (
                                        strides.first(),
                                        strides.get(1),
                                        vframe.plane_data(0),
                                        vframe.plane_data(1),
                                    ) {
                                        let matrix = resolve_first_frame_color_matrix(
                                            video_info.colorimetry().matrix(),
                                            display_width,
                                            display_height,
                                        );
                                        let range =
                                            crate::video_player::color_range_from_video_info(
                                                &video_info,
                                            );
                                        if let Some(converted) = nv12_planes_to_rgba(
                                            y_plane,
                                            y_stride.max(0) as usize,
                                            uv_plane,
                                            uv_stride.max(0) as usize,
                                            coded_width,
                                            coded_height,
                                            matrix,
                                            range,
                                        ) {
                                            repacked = converted;
                                            Some(repacked.as_slice())
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                } else if let (Some(&stride), Ok(plane)) =
                                    (strides.first(), vframe.plane_data(0))
                                {
                                    let row_bytes = (coded_width as usize).saturating_mul(4);
                                    let stride = stride.max(0) as usize;
                                    let packed_len =
                                        row_bytes.saturating_mul(coded_height as usize);
                                    if row_bytes > 0
                                        && stride == row_bytes
                                        && plane.len() >= packed_len
                                    {
                                        Some(&plane[..packed_len])
                                    } else if row_bytes > 0
                                        && stride >= row_bytes
                                        && plane.len()
                                            >= stride.saturating_mul(coded_height as usize)
                                    {
                                        let mut buf = Vec::with_capacity(packed_len);
                                        for row in 0..(coded_height as usize) {
                                            let start = row * stride;
                                            buf.extend_from_slice(&plane[start..start + row_bytes]);
                                        }
                                        repacked = buf;
                                        Some(repacked.as_slice())
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };

                                if let Some(src_rgba) = src_rgba {
                                    let (final_width, final_height, mut final_pixels) =
                                        if post_flip_display.0 != coded_width
                                            || post_flip_display.1 != coded_height
                                        {
                                            // Anamorphic fallback when `pad-added` did not pin
                                            // square-pixel caps: resize coded pixels to display dims.
                                            let max_side = max_texture_side.max(1) as f64;
                                            let scale = (max_side
                                                / post_flip_display.0.max(1) as f64)
                                                .min(max_side / post_flip_display.1.max(1) as f64)
                                                .min(1.0);
                                            let target_w = ((post_flip_display.0 as f64) * scale)
                                                .round()
                                                .max(1.0)
                                                as u32;
                                            let target_h = ((post_flip_display.1 as f64) * scale)
                                                .round()
                                                .max(1.0)
                                                as u32;
                                            match crate::image_resize::resize_rgba(
                                                coded_width,
                                                coded_height,
                                                src_rgba,
                                                target_w,
                                                target_h,
                                                FilterType::Triangle,
                                            ) {
                                                Ok(resized) => (target_w, target_h, resized),
                                                Err(_) => {
                                                    let (w, h, px) = downscale_rgba_if_needed(
                                                        coded_width,
                                                        coded_height,
                                                        src_rgba,
                                                        max_texture_side,
                                                        FilterType::Triangle,
                                                    );
                                                    (w, h, px.into_owned())
                                                }
                                            }
                                        } else {
                                            let (w, h, px) = downscale_rgba_if_needed(
                                                coded_width,
                                                coded_height,
                                                src_rgba,
                                                max_texture_side,
                                                FilterType::Triangle,
                                            );
                                            (w, h, px.into_owned())
                                        };

                                    if !is_nv12 {
                                        maybe_expand_limited_range_rgba(
                                            video_info.colorimetry().range(),
                                            &mut final_pixels,
                                        );
                                    }

                                    *frame_data_clone.lock() = Some((
                                        final_pixels,
                                        final_width,
                                        final_height,
                                        display_width,
                                        display_height,
                                    ));
                                }
                            }
                        }
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    let pipeline_paused = pipeline.clone();
    if run_gst_with_timeout("thumb-paused", Duration::from_secs(8), move || {
        pipeline_paused.set_state(gst::State::Paused)
    })
    .map_or(true, |result| result.is_err())
    {
        // A synchronous failure or timeout usually mirrors a queued bus error: capture it for
        // the alpha retry before tearing the pipeline down.
        *alpha_error = alpha_error.take().or_else(|| alpha_bus_error(&pipeline));
        let pipeline_null = pipeline.clone();
        let _ = run_gst_with_timeout("thumb-null", Duration::from_secs(1), move || {
            pipeline_null.set_state(gst::State::Null)
        });
        return None;
    }

    let bus = pipeline.bus()?;
    let wait_for_frame = |alpha_error: &mut Option<String>, timeout_ms: u64| -> WaitOutcome {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            if frame_data.lock().is_some() {
                return WaitOutcome::FrameReady;
            }

            if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(50)) {
                match msg.view() {
                    gst::MessageView::Error(err) => {
                        let src_factory = crate::video_player::message_src_factory(&msg);
                        if let Some(reason) = crate::video_player::alpha_decode_error_reason(
                            src_factory.as_deref(),
                            &format!("{}", err.error()),
                            err.debug().as_deref(),
                        ) {
                            *alpha_error = Some(reason);
                        }
                        return WaitOutcome::Error;
                    }
                    gst::MessageView::AsyncDone(_) | gst::MessageView::Eos(_) => {
                        return if frame_data.lock().is_some() {
                            WaitOutcome::FrameReady
                        } else {
                            // Pipeline reached PAUSED/EOS without prerolling any video frame
                            // (e.g. missing software decoder for this codec): abort immediately
                            // instead of holding a probe permit for the full timeout.
                            WaitOutcome::NoVideoStream
                        };
                    }
                    _ => {}
                }
            }
        }

        if frame_data.lock().is_some() {
            WaitOutcome::FrameReady
        } else {
            WaitOutcome::TimedOut
        }
    };

    let initial_wait = wait_for_frame(alpha_error, 1500);
    if let Some(diag) = diag.as_deref_mut() {
        diag.wait_outcome = Some(initial_wait);
    }
    let extracted_frame = match initial_wait {
        WaitOutcome::Error | WaitOutcome::NoVideoStream => None,
        WaitOutcome::FrameReady => {
            let pre_seek_frame = frame_data.lock().clone();
            *frame_data.lock() = None;
            let pipeline_seek = pipeline.clone();
            let seeked_to_zero =
                run_gst_with_timeout("thumb-seek", Duration::from_secs(2), move || {
                    pipeline_seek
                        .seek_simple(
                            gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                            gst::ClockTime::ZERO,
                        )
                        .is_ok()
                })
                .unwrap_or(false);
            if let Some(diag) = diag.as_deref_mut() {
                diag.seeked_zero = seeked_to_zero;
            }
            if seeked_to_zero {
                if wait_for_frame(alpha_error, 3000) == WaitOutcome::FrameReady {
                    frame_data.lock().clone().or(pre_seek_frame)
                } else {
                    pre_seek_frame
                }
            } else {
                pre_seek_frame
            }
        }
        WaitOutcome::TimedOut => {
            // Still prerolling (slow decode on a large file): give it the longer wait without
            // attempting a premature seek.
            let _ = wait_for_frame(alpha_error, 2500);
            frame_data.lock().clone()
        }
    };

    let pipeline_null = pipeline.clone();
    let _ = run_gst_with_timeout("thumb-null", Duration::from_secs(1), move || {
        pipeline_null.set_state(gst::State::Null)
    });

    let (pixels, final_width, final_height, width, height) = extracted_frame?;
    if pixels.is_empty() || final_width == 0 || final_height == 0 {
        return None;
    }

    Some(FirstFrame::new(
        pixels,
        final_width,
        final_height,
        width,
        height,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_target_downscales_4k_landscape_to_even_aspect_preserving_dims() {
        assert_eq!(
            compute_first_frame_scale_target(3840, 2160, 3840, 2160, 512),
            Some((512, 288))
        );
        let (w, h) = compute_first_frame_scale_target(3840, 2160, 3840, 2160, 600).unwrap();
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert!(w <= 600 && h <= 600);
        assert_eq!((w, h), (600, 338));
    }

    #[test]
    fn scale_target_preserves_portrait_orientation() {
        let (w, h) = compute_first_frame_scale_target(2160, 3840, 2160, 3840, 512).unwrap();
        assert_eq!((w, h), (288, 512));
        assert!(h > w);
    }

    #[test]
    fn scale_target_rescales_anamorphic_par_to_square_pixels() {
        // 1440x1080 coded with 4:3 PAR -> 1920x1080 display
        assert_eq!(
            compute_first_frame_scale_target(1440, 1080, 1920, 1080, 2048),
            Some((1920, 1080))
        );
        assert_eq!(
            compute_first_frame_scale_target(1440, 1080, 1920, 1080, 512),
            Some((512, 288))
        );
    }

    #[test]
    fn scale_target_does_not_upscale_or_round_small_square_pixel_frames() {
        assert_eq!(
            compute_first_frame_scale_target(320, 240, 320, 240, 512),
            None
        );
        assert_eq!(
            compute_first_frame_scale_target(319, 241, 319, 241, 512),
            None
        );
        assert_eq!(
            compute_first_frame_scale_target(512, 288, 512, 288, 512),
            None
        );
    }

    #[test]
    fn resolve_original_display_dimensions_swaps_when_videoflip_rotates_90_or_270() {
        // Pre-flip 4K landscape, post-flip portrait thumbnail -> swapped original dims.
        assert_eq!(
            resolve_original_display_dimensions(Some((3840, 2160)), (288, 512), (288, 512)),
            (2160, 3840)
        );
        // No rotation (or 180°): orientation matches -> keep pre-flip original dims.
        assert_eq!(
            resolve_original_display_dimensions(Some((3840, 2160)), (512, 288), (512, 288)),
            (3840, 2160)
        );
        // Fallback when pad-added caps were unfixed.
        assert_eq!(
            resolve_original_display_dimensions(None, (640, 360), (640, 360)),
            (640, 360)
        );
    }

    #[test]
    fn maybe_expand_limited_range_rgba_matches_video_player_policy() {
        // Explicit Range16_235 always expands [16..235] -> [0..255].
        let mut limited = [16, 126, 235, 255].repeat(64);
        assert!(maybe_expand_limited_range_rgba(
            gstreamer_video::VideoColorRange::Range16_235,
            &mut limited,
        ));
        assert_eq!(limited[0], 0);
        assert_eq!(limited[2], 255);
        assert_eq!(limited[3], 255);

        // Explicit Range0_255 never expands.
        let mut full = [16, 126, 235, 255].repeat(64);
        let before = full.clone();
        assert!(!maybe_expand_limited_range_rgba(
            gstreamer_video::VideoColorRange::Range0_255,
            &mut full,
        ));
        assert_eq!(full, before);

        // Unknown range uses heuristic and expands confined [16..235] frame.
        let mut unknown_limited = [16, 126, 235, 255].repeat(64);
        assert!(maybe_expand_limited_range_rgba(
            gstreamer_video::VideoColorRange::Unknown,
            &mut unknown_limited,
        ));
        assert_eq!(unknown_limited[0], 0);
        assert_eq!(unknown_limited[2], 255);
    }

    #[test]
    fn resolve_first_frame_color_matrix_uses_original_hd_dimensions() {
        // Untagged 1080p stream downscaled to 512x288 must still select BT.709.
        assert_eq!(
            resolve_first_frame_color_matrix(
                gstreamer_video::VideoColorMatrix::Unknown,
                1920,
                1080,
            ),
            crate::video_player::VideoColorMatrix::Bt709
        );
        // Untagged SD stream selects BT.601.
        assert_eq!(
            resolve_first_frame_color_matrix(gstreamer_video::VideoColorMatrix::Unknown, 640, 480),
            crate::video_player::VideoColorMatrix::Bt601
        );
        // Explicit matrix always wins over dimensions.
        assert_eq!(
            resolve_first_frame_color_matrix(gstreamer_video::VideoColorMatrix::Bt601, 3840, 2160),
            crate::video_player::VideoColorMatrix::Bt601
        );
    }

    #[test]
    fn nv12_planes_to_rgba_respects_stride_and_bt709_vs_bt601() {
        // 2x2 warm pixel with padded strides (Y stride=4, UV stride=4): Y=90, U=110, V=160.
        let y_plane = [90, 90, 0, 0, 90, 90, 0, 0];
        let uv_plane = [110, 160, 0, 0];
        let bt709 = nv12_planes_to_rgba(
            &y_plane,
            4,
            &uv_plane,
            4,
            2,
            2,
            crate::video_player::VideoColorMatrix::Bt709,
            crate::video_player::VideoColorRange::Limited,
        )
        .expect("BT.709 NV12 conversion must succeed");
        let bt601 = nv12_planes_to_rgba(
            &y_plane,
            4,
            &uv_plane,
            4,
            2,
            2,
            crate::video_player::VideoColorMatrix::Bt601,
            crate::video_player::VideoColorRange::Limited,
        )
        .expect("BT.601 NV12 conversion must succeed");
        assert_eq!(bt709.len(), 16);
        assert_eq!(bt709[3], 255);
        // For warm Cr>0 pixels, BT.709 preserves brighter R & G than BT.601.
        assert!(
            bt709[0] > bt601[0],
            "BT.709 R={} vs BT.601 R={}",
            bt709[0],
            bt601[0]
        );
        assert!(
            bt709[1] > bt601[1],
            "BT.709 G={} vs BT.601 G={}",
            bt709[1],
            bt601[1]
        );
    }
}
