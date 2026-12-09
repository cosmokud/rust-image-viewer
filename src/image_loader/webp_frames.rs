//! Animated WebP frame buffers and frame timing.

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
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_image::image::Image as ZuneImage;

/// Trim a truncated animated WebP to its complete RIFF chunks, so the frames that made it to
/// disk still decode.
///
/// A partial download or a copy cut short leaves the RIFF header declaring the original full
/// length while the bytes stop inside a chunk. `libwebp`'s animation decoder has partial
/// decoding off and refuses the whole file, which silently falls back to a static first frame.
/// Keeping only the complete chunks (and fixing the declared length) turns it into a valid,
/// shorter animation. `None` when the bytes are not truncated, not an animation, or hold fewer
/// than two complete `ANMF` frames.
pub(crate) fn sanitize_truncated_animated_webp(bytes: &[u8]) -> Option<Vec<u8>> {
    // RIFF layout: "RIFF", total size minus 8, "WEBP".
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let declared_total =
        8usize.checked_add(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize)?;
    if declared_total <= bytes.len() || !LoadedImage::is_animated_webp_bytes(bytes) {
        return None;
    }

    // Walk the chunks: fourcc, little-endian payload size, payload, then one pad byte when the
    // payload is odd. The first chunk running past the end stops the walk: everything before
    // it is intact.
    let mut offset = 12usize;
    let mut complete_end = offset;
    let mut complete_anmf = 0usize;
    while offset + 8 <= bytes.len() {
        let fourcc = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let Some(payload_end) = offset
            .checked_add(8)
            .and_then(|start| start.checked_add(size))
        else {
            break;
        };
        let padded_end = payload_end + (size & 1);
        if padded_end > bytes.len() {
            // All the payload but not the RIFF pad byte: the data is complete, the pad is
            // appended below.
            if payload_end == bytes.len() && size & 1 == 1 {
                complete_end = payload_end;
                if fourcc == b"ANMF" {
                    complete_anmf += 1;
                }
            }
            break;
        }
        offset = padded_end;
        complete_end = offset;
        if fourcc == b"ANMF" {
            complete_anmf += 1;
        }
    }
    if complete_anmf < 2 {
        return None;
    }

    let mut trimmed = bytes[..complete_end].to_vec();
    // RIFF payloads are even-padded: keep the whole file even as well.
    if trimmed.len() & 1 == 1 {
        trimmed.push(0);
    }
    let riff_size = ((trimmed.len() - 8) as u32).to_le_bytes();
    trimmed[4..8].copy_from_slice(&riff_size);
    Some(trimmed)
}

impl LoadedImage {
    pub(crate) fn load_animated_webp(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Result<Self, String> {
        use webp_animation::Decoder;

        if !Self::is_animated_webp(path) {
            return Err("WEBP is not animated".to_string());
        }

        let buffer = read_webp_animation_buffer(path)?;
        // A truncated animation keeps the frames that are complete instead of refusing them all.
        let sanitized = sanitize_truncated_animated_webp(&buffer);
        let decoder = Decoder::new(sanitized.as_deref().unwrap_or(&buffer))
            .map_err(|e| format!("Failed to decode animated WEBP: {}", e))?;

        let mut frames = Vec::new();

        // Use a memory budget instead of a hard frame-count cap so that
        // long animations (common in WebP – often 100-500+ frames) can
        // play from start to finish without being truncated.
        const MAX_ANIMATION_MEMORY: usize = 512 * 1024 * 1024; // 512 MiB
        const MAX_FRAMES_SAFETY: usize = 1000; // generous hard cap
        let mut total_decoded_bytes: usize = 0;

        // Determine downscale targets once (using the first frame's dimensions later).
        let mut target_width: Option<u32> = None;
        let mut target_height: Option<u32> = None;
        let mut prev_timestamp: i32 = 0;

        for (frame_index, frame) in decoder.into_iter().enumerate() {
            if frame_index >= MAX_FRAMES_SAFETY {
                break;
            }

            let timestamp = frame.timestamp();
            let delay_ms = webp_frame_delay_ms(prev_timestamp, timestamp);
            prev_timestamp = timestamp;

            let (width, height) = frame.dimensions();
            let data = frame.data();
            if let Some(err) = decode_budget_error(width, height) {
                return Err(err);
            }

            // Compute downscale targets on the first frame.
            if target_width.is_none() {
                if let Some(max_side) = max_texture_side {
                    if max_side > 0 && (width > max_side || height > max_side) {
                        let scale =
                            (max_side as f64 / width as f64).min(max_side as f64 / height as f64);
                        target_width = Some(((width as f64) * scale).round().max(1.0) as u32);
                        target_height = Some(((height as f64) * scale).round().max(1.0) as u32);
                    } else {
                        target_width = Some(width);
                        target_height = Some(height);
                    }
                } else {
                    target_width = Some(width);
                    target_height = Some(height);
                }
            }

            let tw = target_width.unwrap_or(width);
            let th = target_height.unwrap_or(height);

            let (final_w, final_h, pixels) = if tw != width || th != height {
                let resized = resize_rgba(width, height, data, tw, th, filter)
                    .map_err(|e| format!("Failed to resize animated WEBP frame: {}", e))?;
                (tw, th, resized)
            } else {
                (width, height, data.to_vec())
            };

            let frame = ImageFrame::from_rgba(pixels, final_w, final_h, delay_ms);
            total_decoded_bytes = total_decoded_bytes.saturating_add(frame.memory_bytes());

            frames.push(frame);

            // Stop if we have exceeded the memory budget.
            if total_decoded_bytes >= MAX_ANIMATION_MEMORY {
                break;
            }
        }

        if frames.is_empty() {
            return Err("No frames in animated WEBP".to_string());
        }

        frames.shrink_to_fit();

        let out_w = frames[0].width;
        let out_h = frames[0].height;

        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames,
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: out_w,
            original_height: out_h,
            animation_storage: AnimationStorage::FullyDecoded,
        })
    }
}
