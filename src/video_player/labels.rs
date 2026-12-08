//! Human-readable track labels and subtitle font fallbacks.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use image_simd::u16x8;
use parking_lot::Mutex;
use rayon::prelude::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub(crate) fn tag_string_from_list<T>(tags: &gst::TagList) -> Option<String>
where
    for<'a> T: gst::tags::Tag<'a, TagType = &'a str>,
{
    tags.get::<T>().map(|value| value.get().to_string())
}

/// ISO 639-1 / 639-2 pairs for the languages whose script often needs a font fallback.
///
/// Kept as the single canonical table: the UI's own language labels are derived from here
/// too, so an unknown 3-letter tag can never turn into an invented 2-letter code.
const KNOWN_LANGUAGES: &[(&str, &str, &str)] = &[
    ("ja", "jpn", "Japanese"),
    ("en", "eng", "English"),
    ("ko", "kor", "Korean"),
    ("zh", "zho", "Chinese"),
    ("fr", "fra", "French"),
    ("de", "deu", "German"),
    ("es", "spa", "Spanish"),
    ("it", "ita", "Italian"),
    ("pt", "por", "Portuguese"),
    ("ru", "rus", "Russian"),
    ("uk", "ukr", "Ukrainian"),
    ("ar", "ara", "Arabic"),
    ("he", "heb", "Hebrew"),
    ("fa", "fas", "Persian"),
    ("ur", "urd", "Urdu"),
    ("th", "tha", "Thai"),
    ("vi", "vie", "Vietnamese"),
    ("id", "ind", "Indonesian"),
    ("ms", "msa", "Malay"),
    ("tl", "tgl", "Tagalog"),
    ("hi", "hin", "Hindi"),
    ("bn", "ben", "Bengali"),
    ("ta", "tam", "Tamil"),
    ("te", "tel", "Telugu"),
    ("ml", "mal", "Malayalam"),
    ("kn", "kan", "Kannada"),
    ("mr", "mar", "Marathi"),
    ("gu", "guj", "Gujarati"),
    ("pa", "pan", "Punjabi"),
    ("si", "sin", "Sinhala"),
    ("my", "mya", "Burmese"),
    ("km", "khm", "Khmer"),
    ("lo", "lao", "Lao"),
    ("tr", "tur", "Turkish"),
    ("pl", "pol", "Polish"),
    ("cs", "ces", "Czech"),
    ("sk", "slk", "Slovak"),
    ("hu", "hun", "Hungarian"),
    ("ro", "ron", "Romanian"),
    ("el", "ell", "Greek"),
    ("sv", "swe", "Swedish"),
    ("da", "dan", "Danish"),
    ("fi", "fin", "Finnish"),
    ("nb", "nor", "Norwegian"),
    ("nl", "nld", "Dutch"),
    ("is", "isl", "Icelandic"),
    ("hr", "hrv", "Croatian"),
    ("sr", "srp", "Serbian"),
    ("bs", "bos", "Bosnian"),
    ("bg", "bul", "Bulgarian"),
    ("sl", "slv", "Slovenian"),
    ("et", "est", "Estonian"),
    ("lv", "lav", "Latvian"),
    ("lt", "lit", "Lithuanian"),
    ("ca", "cat", "Catalan"),
    ("sq", "sqi", "Albanian"),
    ("mk", "mkd", "Macedonian"),
    ("az", "aze", "Azerbaijani"),
    ("ka", "kat", "Georgian"),
    ("hy", "hye", "Armenian"),
    ("kk", "kaz", "Kazakh"),
    ("sw", "swa", "Swahili"),
    ("af", "afr", "Afrikaans"),
    ("ne", "nep", "Nepali"),
    ("ps", "pus", "Pashto"),
];

/// Legacy ISO 639-2/B codes GStreamer tags still use.
const LEGACY_LANGUAGE_CODES: [(&str, &str); 8] = [
    ("chi", "zh"),
    ("cze", "cs"),
    ("ger", "de"),
    ("fre", "fr"),
    ("rum", "ro"),
    ("slo", "sk"),
    ("per", "fa"),
    ("may", "ms"),
];

fn canonical_language_primary(value: &str) -> Option<&'static str> {
    let normalized = value.trim().to_ascii_lowercase();
    let primary = normalized.split(['-', '_', ' ']).next().unwrap_or_default();
    if primary.is_empty() {
        return None;
    }

    if let Some((_, canonical)) = LEGACY_LANGUAGE_CODES
        .iter()
        .find(|(legacy, _)| *legacy == primary)
    {
        return KNOWN_LANGUAGES
            .iter()
            .find(|(iso1, _, _)| iso1 == canonical)
            .map(|(iso1, _, _)| *iso1);
    }
    KNOWN_LANGUAGES
        .iter()
        .find(|(iso1, iso2, name)| {
            *iso1 == primary || *iso2 == primary || name.eq_ignore_ascii_case(primary)
        })
        .map(|(iso1, _, _)| *iso1)
}

/// Two-letter display code for a language tag, or `None` when the tag is not a known language.
///
/// `und`/`zxx`/`mul` (undetermined, no linguistic content, multiple) intentionally return
/// `None` instead of a made-up code, and an unknown 3-letter tag is never truncated.
pub fn short_language_tag(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_lowercase();
    let primary = normalized.split(['-', '_', ' ']).next().unwrap_or_default();
    if matches!(primary, "und" | "zxx" | "mul" | "mis" | "unc") {
        return None;
    }

    canonical_language_primary(value).map(|primary| primary.to_ascii_uppercase())
}

/// Full display name for a language tag, or `None` when it is unknown.
pub fn language_display_name(value: &str) -> Option<&'static str> {
    let primary = canonical_language_primary(value)?;
    KNOWN_LANGUAGES
        .iter()
        .find(|(iso1, _, _)| *iso1 == primary)
        .map(|(_, _, name)| *name)
}

pub(crate) fn subtitle_font_fallback_profile_for_hint(
    value: &str,
) -> Option<SubtitleFontFallbackProfile> {
    let primary = canonical_language_primary(value)?;
    match primary {
        "ja" | "zh" | "ko" => Some(SubtitleFontFallbackProfile::Cjk),
        "ar" | "fa" | "ur" => Some(SubtitleFontFallbackProfile::Arabic),
        "he" => Some(SubtitleFontFallbackProfile::Hebrew),
        "th" => Some(SubtitleFontFallbackProfile::Thai),
        "vi" => Some(SubtitleFontFallbackProfile::Vietnamese),
        _ => None,
    }
}

/// Font fallback for a track, from its language tags only (never from its title).
pub(crate) fn subtitle_font_fallback_profile_from_tags(
    tags: &gst::TagList,
) -> Option<SubtitleFontFallbackProfile> {
    tag_string_from_list::<gst::tags::LanguageCode>(tags)
        .and_then(|value| subtitle_font_fallback_profile_for_hint(&value))
        .or_else(|| {
            tag_string_from_list::<gst::tags::LanguageName>(tags)
                .and_then(|value| subtitle_font_fallback_profile_for_hint(&value))
        })
}

/// Font fallback from a sidecar filename stem.
///
/// Only spelled-out language names and full 3-letter ISO 639-2 codes count: a 2-letter token
/// is usually something else entirely (`Rocky.VI.srt` is Rocky 6, not Vietnamese), and a word
/// inside the title is not a language tag.
pub(crate) fn subtitle_font_fallback_profile_from_filename_stem(
    stem: &str,
) -> Option<SubtitleFontFallbackProfile> {
    // Only the trailing token after the title: `Movie.Thai.1080p` carries a tag, the words of a
    // title ("Thai lessons") do not, and a 2-letter token is a Roman numeral as often as a
    // language (`Rocky.VI`). Resolution/codec noise is skipped; the first real word decides.
    for token in stem.rsplit(|c: char| !c.is_ascii_alphanumeric()) {
        let lower = token.to_ascii_lowercase();
        let alphabetic = !lower.is_empty() && lower.chars().all(|c| c.is_ascii_alphabetic());
        if !alphabetic || lower.len() < 3 {
            continue;
        }
        return subtitle_font_fallback_profile_for_hint(&lower);
    }
    None
}

pub(crate) fn subtitle_font_desc_for_profile(profile: SubtitleFontFallbackProfile) -> &'static str {
    match profile {
        SubtitleFontFallbackProfile::Cjk => SUBTITLE_FONT_DESC_FALLBACK_CJK,
        SubtitleFontFallbackProfile::Arabic => SUBTITLE_FONT_DESC_FALLBACK_ARABIC,
        SubtitleFontFallbackProfile::Hebrew => SUBTITLE_FONT_DESC_FALLBACK_HEBREW,
        SubtitleFontFallbackProfile::Thai => SUBTITLE_FONT_DESC_FALLBACK_THAI,
        SubtitleFontFallbackProfile::Vietnamese => SUBTITLE_FONT_DESC_FALLBACK_VIETNAMESE,
    }
}

pub(crate) fn push_language_label_parts(parts: &mut Vec<String>, tags: &gst::TagList) {
    // Prefer the spelled-out name, fall back to the short code: never both.
    push_unique_label_part(
        parts,
        tag_string_from_list::<gst::tags::LanguageName>(tags).or_else(|| {
            tag_string_from_list::<gst::tags::LanguageCode>(tags)
                .and_then(|value| language_display_name(&value).map(str::to_string))
                .or_else(|| {
                    tag_string_from_list::<gst::tags::LanguageCode>(tags)
                        .and_then(|value| short_language_tag(&value))
                })
        }),
    );
}

pub(crate) fn push_unique_label_part(parts: &mut Vec<String>, value: Option<String>) {
    let Some(value) = value.map(|v| v.trim().to_string()) else {
        return;
    };
    if value.is_empty()
        || parts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&value))
    {
        return;
    }
    parts.push(value);
}

/// Appends the codec to the last part as `(ASS)`, so a row reads `Subtitle 1 / Japanese (ASS)`.
fn push_codec_suffix(parts: &mut [String], last: usize, codec: Option<String>) {
    let Some(codec) = codec.filter(|codec| !codec.trim().is_empty()) else {
        return;
    };
    let codec = codec.trim().to_ascii_uppercase();
    if parts[last].to_ascii_uppercase().contains(&codec) {
        return;
    }
    parts[last] = format!("{} ({})", parts[last], codec);
}

fn format_track_label(
    prefix: &str,
    index: i32,
    tags: Option<&gst::TagList>,
    codec_tag: fn(&gst::TagList) -> Option<String>,
) -> String {
    let mut parts = vec![format!("{} {}", prefix, index + 1)];

    if let Some(tags) = tags {
        push_language_label_parts(&mut parts, tags);
        push_unique_label_part(&mut parts, tag_string_from_list::<gst::tags::Title>(tags));
    }

    // An untagged row keeps its codec: `Subtitle 1 (ASS)` says more than `Subtitle 1`.
    let codec = tags.and_then(|tags| {
        codec_tag(tags).or_else(|| tag_string_from_list::<gst::tags::Codec>(tags))
    });
    let last = parts.len() - 1;
    push_codec_suffix(&mut parts, last, codec);
    parts.join(" / ")
}

pub(crate) fn format_audio_track_label(index: i32, tags: Option<&gst::TagList>) -> String {
    format_track_label("Audio", index, tags, |tags| {
        tag_string_from_list::<gst::tags::AudioCodec>(tags)
    })
}

pub(crate) fn format_subtitle_track_label(index: i32, tags: Option<&gst::TagList>) -> String {
    format_track_label("Subtitle", index, tags, |tags| {
        tag_string_from_list::<gst::tags::SubtitleCodec>(tags)
    })
}

pub(crate) fn track_infos_from_stream_collection(
    collection: &gst::StreamCollection,
    stream_type: gst::StreamType,
    label_builder: fn(i32, Option<&gst::TagList>) -> String,
) -> Vec<VideoTrackInfo> {
    let mut tracks = Vec::new();

    for stream in collection {
        if !stream.stream_type().contains(stream_type) {
            continue;
        }

        let Some(stream_id) = stream.stream_id().map(|id| id.to_string()) else {
            continue;
        };

        let index = tracks.len() as i32;
        let tags = stream.tags();
        tracks.push(VideoTrackInfo {
            index,
            label: label_builder(index, tags.as_ref()),
            stream_id: Some(stream_id),
        });
    }

    tracks
}

/// Extracts the color matrix from GStreamer [`gst_video::VideoInfo`], falling back to
/// BT.709 for HD (`width >= 1280 || height >= 720`) and BT.601 for SD.
pub(crate) fn color_matrix_from_video_info(video_info: &gst_video::VideoInfo) -> VideoColorMatrix {
    match video_info.colorimetry().matrix() {
        gst_video::VideoColorMatrix::Bt601 | gst_video::VideoColorMatrix::Fcc => {
            VideoColorMatrix::Bt601
        }
        gst_video::VideoColorMatrix::Bt709 | gst_video::VideoColorMatrix::Smpte240m => {
            VideoColorMatrix::Bt709
        }
        gst_video::VideoColorMatrix::Bt2020 => VideoColorMatrix::Bt2020,
        _ => {
            if video_info.width() >= 1280 || video_info.height() >= 720 {
                VideoColorMatrix::Bt709
            } else {
                VideoColorMatrix::Bt601
            }
        }
    }
}

/// Extracts the YUV quantization range from GStreamer [`gst_video::VideoInfo`], defaulting to
/// [`VideoColorRange::Limited`] unless explicitly `Range0_255`.
pub(crate) fn color_range_from_video_info(video_info: &gst_video::VideoInfo) -> VideoColorRange {
    match video_info.colorimetry().range() {
        gst_video::VideoColorRange::Range0_255 => VideoColorRange::Full,
        _ => VideoColorRange::Limited,
    }
}

/// Packs strided/slice-padded NV12 `Y` and `UV` planes into contiguous tight rows inside `dst`.
///
/// Returns `(y_stride, uv_offset, uv_stride)` on success, or `None` when strides/slices are invalid.
pub(crate) fn repack_nv12_planes(
    src_y: &[u8],
    src_y_stride: usize,
    src_uv: &[u8],
    src_uv_stride: usize,
    width: u32,
    height: u32,
    dst: &mut BytesMut,
) -> Option<(u32, usize, u32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let y_row_bytes = width as usize;
    let y_h = height as usize;
    let uv_row_bytes = (width.div_ceil(2) as usize).checked_mul(2)?;
    let uv_h = height.div_ceil(2) as usize;

    if src_y_stride < y_row_bytes || src_uv_stride < uv_row_bytes {
        return None;
    }

    let min_y_len = (y_h - 1)
        .checked_mul(src_y_stride)?
        .checked_add(y_row_bytes)?;
    let min_uv_len = (uv_h - 1)
        .checked_mul(src_uv_stride)?
        .checked_add(uv_row_bytes)?;
    if src_y.len() < min_y_len || src_uv.len() < min_uv_len {
        return None;
    }

    let y_packed_len = y_row_bytes.checked_mul(y_h)?;
    let uv_packed_len = uv_row_bytes.checked_mul(uv_h)?;
    let total_len = y_packed_len.checked_add(uv_packed_len)?;
    dst.resize(total_len, 0);

    if src_y_stride == y_row_bytes {
        dst[..y_packed_len].copy_from_slice(&src_y[..y_packed_len]);
    } else {
        for row in 0..y_h {
            let src_start = row * src_y_stride;
            let dst_start = row * y_row_bytes;
            dst[dst_start..dst_start + y_row_bytes]
                .copy_from_slice(&src_y[src_start..src_start + y_row_bytes]);
        }
    }

    if src_uv_stride == uv_row_bytes {
        dst[y_packed_len..total_len].copy_from_slice(&src_uv[..uv_packed_len]);
    } else {
        for row in 0..uv_h {
            let src_start = row * src_uv_stride;
            let dst_start = y_packed_len + row * uv_row_bytes;
            dst[dst_start..dst_start + uv_row_bytes]
                .copy_from_slice(&src_uv[src_start..src_start + uv_row_bytes]);
        }
    }

    Some((y_row_bytes as u32, y_packed_len, uv_row_bytes as u32))
}

/// Packs a strided RGBA plane into contiguous tight rows inside `dst`.
pub(crate) fn repack_rgba_plane(
    src: &[u8],
    src_stride: usize,
    width: u32,
    height: u32,
    dst: &mut BytesMut,
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Some(row_bytes) = (width as usize).checked_mul(4) else {
        return false;
    };
    let h = height as usize;
    if src_stride < row_bytes {
        return false;
    }
    let Some(min_len) = (h - 1)
        .checked_mul(src_stride)
        .and_then(|n| n.checked_add(row_bytes))
    else {
        return false;
    };
    if src.len() < min_len {
        return false;
    }
    let Some(packed_len) = row_bytes.checked_mul(h) else {
        return false;
    };
    dst.resize(packed_len, 0);

    if src_stride == row_bytes {
        dst.copy_from_slice(&src[..packed_len]);
    } else {
        for row in 0..h {
            let src_start = row * src_stride;
            let dst_start = row * row_bytes;
            dst[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
    }
    true
}

/// Converts normalized `[0.0, 1.0]` Y, U, V samples into clamped `[0.0, 1.0]` RGB using the
/// specified ITU-R matrix and quantization range.
pub fn yuv_to_rgb_f32(
    y_raw: f32,
    u_raw: f32,
    v_raw: f32,
    matrix: VideoColorMatrix,
    range: VideoColorRange,
) -> [f32; 3] {
    const NEUTRAL_CHROMA: f32 = 128.0 / 255.0;
    let (y, cb, cr) = match range {
        VideoColorRange::Limited => (
            (y_raw - (16.0 / 255.0)) * (255.0 / 219.0),
            (u_raw - NEUTRAL_CHROMA) * (255.0 / 224.0),
            (v_raw - NEUTRAL_CHROMA) * (255.0 / 224.0),
        ),
        VideoColorRange::Full => (y_raw, u_raw - NEUTRAL_CHROMA, v_raw - NEUTRAL_CHROMA),
    };

    let (r, g, b) = match matrix {
        VideoColorMatrix::Bt601 => (
            y + 1.402 * cr,
            y - 0.344_136_3 * cb - 0.714_136_3 * cr,
            y + 1.772 * cb,
        ),
        VideoColorMatrix::Bt709 => (
            y + 1.5748 * cr,
            y - 0.187_324_27 * cb - 0.468_124_27 * cr,
            y + 1.8556 * cb,
        ),
        VideoColorMatrix::Bt2020 => (
            y + 1.4746 * cr,
            y - 0.164_553_13 * cb - 0.571_353_13 * cr,
            y + 1.8814 * cb,
        ),
    };

    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// Swizzles a strided BGRA8 plane into tightly packed RGBA8 bytes inside `dst`.
pub(crate) fn repack_bgra_to_rgba_slice(
    src: &[u8],
    src_stride: usize,
    width: u32,
    height: u32,
    dst: &mut [u8],
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Some(row_bytes) = (width as usize).checked_mul(4) else {
        return false;
    };
    let h = height as usize;
    if src_stride < row_bytes {
        return false;
    }
    let Some(min_len) = (h - 1)
        .checked_mul(src_stride)
        .and_then(|n| n.checked_add(row_bytes))
    else {
        return false;
    };
    let Some(packed_len) = row_bytes.checked_mul(h) else {
        return false;
    };
    if src.len() < min_len || dst.len() < packed_len {
        return false;
    }

    for row in 0..h {
        let src_row = &src[row * src_stride..row * src_stride + row_bytes];
        let dst_row = &mut dst[row * row_bytes..row * row_bytes + row_bytes];
        for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
    }
    true
}

/// Downloads a shared GPU BGRA sample via GStreamer readable mapping into packed CPU RGBA8.
fn shared_gpu_frame_to_rgba(shared: &SharedGpuVideoFrame) -> Vec<u8> {
    let Some(buffer) = shared.sample.buffer() else {
        return Vec::new();
    };
    let Some(caps) = shared.sample.caps() else {
        return Vec::new();
    };
    let Ok(video_info) = gst_video::VideoInfo::from_caps(caps) else {
        return Vec::new();
    };
    if video_info.format() != gst_video::VideoFormat::Bgra {
        return Vec::new();
    }
    let Ok(vframe) = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &video_info) else {
        return Vec::new();
    };
    let strides = vframe.plane_stride();
    if strides.is_empty() || strides[0] <= 0 {
        return Vec::new();
    }
    let Ok(bgra_plane) = vframe.plane_data(0) else {
        return Vec::new();
    };
    let Some(packed_len) = (shared.width as usize)
        .checked_mul(shared.height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return Vec::new();
    };
    let mut out = vec![0u8; packed_len];
    if !repack_bgra_to_rgba_slice(
        bgra_plane,
        strides[0] as usize,
        shared.width,
        shared.height,
        &mut out,
    ) {
        return Vec::new();
    }
    out
}

/// CPU fallback converter returning packed RGBA8 pixels for any [`VideoFrame`]
/// (including `Rgba`, `Nv12`, and on-demand CPU readback of `SharedGpu` frames).
pub fn video_frame_to_rgba(frame: &VideoFrame) -> Vec<u8> {
    if !frame.has_valid_pixels() {
        return Vec::new();
    }

    let w = frame.width as usize;
    let h = frame.height as usize;
    match &frame.pixel_format {
        VideoPixelFormat::Rgba => frame.pixels[..w * h * 4].to_vec(),
        VideoPixelFormat::Nv12 {
            y_stride,
            uv_offset,
            uv_stride,
            matrix,
            range,
        } => {
            let mut out = vec![0u8; w * h * 4];
            let y_stride = *y_stride as usize;
            let uv_stride = *uv_stride as usize;
            let src = frame.pixels.as_ref();

            for row in 0..h {
                let y_row = &src[row * y_stride..row * y_stride + w];
                let uv_row_start = *uv_offset + (row / 2) * uv_stride;
                let uv_row = &src[uv_row_start..];
                let dst_row = &mut out[row * w * 4..(row + 1) * w * 4];

                for col in 0..w {
                    let y_raw = y_row[col] as f32 / 255.0;
                    let uv_idx = (col / 2) * 2;
                    let u_raw = uv_row[uv_idx] as f32 / 255.0;
                    let v_raw = uv_row[uv_idx + 1] as f32 / 255.0;
                    let rgb = yuv_to_rgb_f32(y_raw, u_raw, v_raw, *matrix, *range);

                    let base = col * 4;
                    dst_row[base] = (rgb[0] * 255.0).round() as u8;
                    dst_row[base + 1] = (rgb[1] * 255.0).round() as u8;
                    dst_row[base + 2] = (rgb[2] * 255.0).round() as u8;
                    dst_row[base + 3] = 255;
                }
            }

            out
        }
        VideoPixelFormat::SharedGpu(shared) => shared_gpu_frame_to_rgba(shared),
    }
}

/// CPU fallback converter returning packed RGBA8 pixels for any [`VideoFrame`].
///
/// Used when `wgpu` rendering is unavailable (headless tests) or by CPU pixel consumers such
/// as the Windows layered floating-zoom stage.
#[cfg(test)]
pub fn nv12_frame_to_rgba(frame: &VideoFrame) -> Vec<u8> {
    video_frame_to_rgba(frame)
}

pub(crate) fn process_video_sample(sample: gst::Sample, state: &VideoState) {
    let sample = Arc::new(sample);
    let Some(buffer) = sample.buffer() else {
        return;
    };
    let Some(caps) = sample.caps() else {
        return;
    };
    let Ok(video_info) = gst_video::VideoInfo::from_caps(caps) else {
        return;
    };

    let width = video_info.width();
    let height = video_info.height();
    if width == 0 || height == 0 {
        return;
    }

    let par = video_info.par();
    let (display_width, display_height) = crate::video_thumbnail::video_display_dimensions(
        width,
        height,
        par.numer(),
        par.denom(),
        0,
    );

    // Stream time, not the raw buffer PTS: a container start_time or an edit list shifts the
    // raw PTS away from the 0-based timeline a subtitle file is written on.
    let pts = buffer.pts();
    let pts = sample
        .segment()
        .and_then(|segment| segment.downcast_ref::<gst::ClockTime>())
        .and_then(|segment| pts.and_then(|position| segment.to_stream_time(position)))
        .or(pts)
        .map(|clock_time| Duration::from_nanos(clock_time.nseconds()));

    #[cfg(target_os = "windows")]
    if video_info.format() == gst_video::VideoFormat::Bgra {
        let shared = extract_d3d12_shared_frame_from_sample(&sample).or_else(|| {
            extract_d3d11_shared_frame_from_sample(&sample, Some(&state.d3d11_sync_fence))
        });
        if let Some(shared) = shared {
            state.samples.fetch_add(1, Ordering::Relaxed);
            state.video_width.store(display_width, Ordering::Release);
            state.video_height.store(display_height, Ordering::Release);
            state.update_queue_capacity(width, height);

            state.push_frame(VideoFrame {
                pixels: Bytes::new(),
                width,
                height,
                display_width,
                display_height,
                pts,
                pixel_format: VideoPixelFormat::SharedGpu(Arc::new(shared)),
            });
            return;
        }
    }

    let Ok(vframe) = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &video_info) else {
        return;
    };

    let (data, pixel_format) = match video_info.format() {
        gst_video::VideoFormat::Nv12 => {
            let strides = vframe.plane_stride();
            if strides.len() < 2 || strides[0] <= 0 || strides[1] <= 0 {
                return;
            }
            let Ok(y_plane) = vframe.plane_data(0) else {
                return;
            };
            let Ok(uv_plane) = vframe.plane_data(1) else {
                return;
            };

            let y_len = (width as usize).saturating_mul(height as usize);
            let uv_len = (width.div_ceil(2) as usize)
                .saturating_mul(2)
                .saturating_mul(height.div_ceil(2) as usize);
            let mut data = state.take_buffer(y_len.saturating_add(uv_len));

            let Some((y_stride, uv_offset, uv_stride)) = repack_nv12_planes(
                y_plane,
                strides[0] as usize,
                uv_plane,
                strides[1] as usize,
                width,
                height,
                &mut data,
            ) else {
                state.recycle_buffer(data.freeze());
                return;
            };

            let matrix = color_matrix_from_video_info(&video_info);
            let range = color_range_from_video_info(&video_info);
            (
                data,
                VideoPixelFormat::Nv12 {
                    y_stride,
                    uv_offset,
                    uv_stride,
                    matrix,
                    range,
                },
            )
        }
        gst_video::VideoFormat::Rgba => {
            let strides = vframe.plane_stride();
            if strides.is_empty() || strides[0] <= 0 {
                return;
            }
            let Ok(rgba_plane) = vframe.plane_data(0) else {
                return;
            };
            let packed_len = (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4);
            let mut data = state.take_buffer(packed_len);
            if !repack_rgba_plane(rgba_plane, strides[0] as usize, width, height, &mut data) {
                state.recycle_buffer(data.freeze());
                return;
            }

            let should_expand = match state.needs_range_expand.load(Ordering::Acquire) {
                RANGE_EXPAND_TRUE => true,
                RANGE_EXPAND_FALSE => false,
                _ => {
                    let by_caps = match video_info.colorimetry().range() {
                        gst_video::VideoColorRange::Range16_235 => Some(true),
                        gst_video::VideoColorRange::Range0_255 => Some(false),
                        _ => None,
                    };

                    // If caps don't clearly say, infer from first frame.
                    let inferred = by_caps.unwrap_or_else(|| guess_limited_range_rgba(&data));
                    state.needs_range_expand.store(
                        if inferred {
                            RANGE_EXPAND_TRUE
                        } else {
                            RANGE_EXPAND_FALSE
                        },
                        Ordering::Release,
                    );
                    inferred
                }
            };

            if should_expand {
                expand_limited_range_rgba_in_place(data.as_mut());
            }

            (data, VideoPixelFormat::Rgba)
        }
        gst_video::VideoFormat::Bgra => {
            let strides = vframe.plane_stride();
            if strides.is_empty() || strides[0] <= 0 {
                return;
            }
            let Ok(bgra_plane) = vframe.plane_data(0) else {
                return;
            };
            let packed_len = (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4);
            let mut data = state.take_buffer(packed_len);
            data.resize(packed_len, 0);
            if !repack_bgra_to_rgba_slice(
                bgra_plane,
                strides[0] as usize,
                width,
                height,
                data.as_mut(),
            ) {
                state.recycle_buffer(data.freeze());
                return;
            }
            if video_info.colorimetry().range() == gst_video::VideoColorRange::Range16_235 {
                expand_limited_range_rgba_in_place(data.as_mut());
            }
            (data, VideoPixelFormat::Rgba)
        }
        _ => return,
    };

    state.samples.fetch_add(1, Ordering::Relaxed);
    state.video_width.store(display_width, Ordering::Release);
    state.video_height.store(display_height, Ordering::Release);
    state.update_queue_capacity(width, height);

    let frame = VideoFrame {
        pixels: data.freeze(),
        width,
        height,
        display_width,
        display_height,
        pts,
        pixel_format,
    };

    state.push_frame(frame);
}
