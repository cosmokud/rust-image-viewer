//! Animated WebP: truncated-file sanitising, full-animation frame decode and frame timing
//! (streaming lives in `webp_stream`).

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::{probe_effective_visual_from_path, MetadataOptions};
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
/// length while the bytes stop inside a chunk. `webp_animation::Decoder::new` validates the
/// bitstream with libwebp `WebPGetFeatures` and demuxes with partial parsing off, so it
/// refuses the whole file and callers silently fall back to a static first frame. Keeping
/// only the complete chunks (and fixing the declared length) turns it into a valid, shorter
/// animation. `None` when the bytes are not RIFF/WEBP, not truncated, not flagged animated by
/// `is_animated_webp_bytes`, or fewer than two complete `ANMF` frames survive.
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
    /// Full synchronous decode of every frame into `FullyDecoded` storage (default options);
    /// `Err` when not animated. The loader calls `load_animated_webp_with_options`.
    #[allow(dead_code)]
    pub(crate) fn load_animated_webp(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Result<Self, String> {
        Self::load_animated_webp_with_options(
            path,
            max_texture_side,
            filter,
            &MetadataOptions::default(),
        )
    }

    /// Decode all frames with `visual` metadata and texture-side limit; `original_*` are the
    /// first frame's display dims; truncated files are sanitised first. Stops after the frame
    /// that reaches 512 MiB cumulative `ImageFrame::memory_bytes`, or at 1000 frames.
    pub(crate) fn load_animated_webp_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
    ) -> Result<Self, String> {
        use webp_animation::Decoder;

        if !Self::is_animated_webp(path) {
            return Err("WEBP is not animated".to_string());
        }

        let visual = probe_effective_visual_from_path(path, opts);
        let buffer = read_webp_animation_buffer(path)?;
        // A truncated animation keeps the frames that are complete instead of refusing them all.
        let sanitized = sanitize_truncated_animated_webp(&buffer);
        let decoder = Decoder::new(sanitized.as_deref().unwrap_or(&buffer))
            .map_err(|e| format!("Failed to decode animated WEBP: {}", e))?;

        let mut frames = Vec::new();

        // The memory budget, not a frame cap, is the real limit so long animations (common
        // in WebP – often 100-500+ frames) play from start to finish without truncation; the
        // 1000-frame cap below is only a guard against a corrupt/pathological frame count.
        const MAX_ANIMATION_MEMORY: usize = 512 * 1024 * 1024; // 512 MiB
        const MAX_FRAMES_SAFETY: usize = 1000; // generous hard cap
        let mut total_decoded_bytes: usize = 0;

        // Determine downscale targets once from the first frame's display size.
        let mut target_width: Option<u32> = None;
        let mut target_height: Option<u32> = None;
        let mut display_source = (0_u32, 0_u32);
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

            // Compute downscale targets on the first frame, from the display size: the
            // orientation and crop decide the on-screen aspect ratio, not the stored one.
            if target_width.is_none() {
                display_source =
                    crate::image_metadata::effective_display_dims(width, height, &visual);
                let (tw, th) =
                    Self::target_dimensions(display_source.0, display_source.1, max_texture_side);
                target_width = Some(tw);
                target_height = Some(th);
            }

            let tw = target_width.unwrap_or(width);
            let th = target_height.unwrap_or(height);
            let (final_w, final_h, pixels) = apply_visual_metadata(
                data.to_vec(),
                width,
                height,
                Some(tw.max(th).max(1)),
                filter,
                &visual,
            )?;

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

        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames,
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: display_source.0,
            original_height: display_source.1,
            animation_storage: AnimationStorage::FullyDecoded,
        })
    }
}
