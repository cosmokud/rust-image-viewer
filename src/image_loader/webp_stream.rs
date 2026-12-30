//! Animated WebP: first frame now, remaining frames streamed in the background.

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

impl LoadedImage {
    /// Start streaming WebP animation frames one-by-one through a bounded crossbeam channel
    /// (capacity `WEBP_STREAM_CHANNEL_CAPACITY`: `send` blocks, bounding frames in flight).
    ///
    /// The **first frame** is skipped because the caller already has it from
    /// `load_first_frame_only` (`skip_frames = 1`); later frames are sent as decoded. Dropping
    /// the sender (worker exit) shows the receiver `Disconnected`: all frames sent, or an
    /// unrecoverable error — partial frames stay usable. `None` only when the path is not an
    /// animated WebP (`is_animated_webp`, extension checked first); an open/decode failure in
    /// the worker just closes the channel.
    #[allow(dead_code)]
    pub fn start_streaming_webp(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        Self::start_streaming_webp_with_options(
            path,
            max_texture_side,
            filter,
            &MetadataOptions::default(),
            1,
        )
    }

    /// [`Self::start_streaming_webp`] with metadata options applied to every frame and
    /// `skip_frames`: leading frames to decode-and-discard because the caller already holds
    /// them (`1` for a fresh load, a parked prefix length when resuming).
    pub fn start_streaming_webp_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        if !Self::is_animated_webp(path) {
            return None;
        }

        let (tx, rx) = crossbeam_channel::bounded::<ImageFrame>(WEBP_STREAM_CHANNEL_CAPACITY);
        let path = path.to_path_buf();
        let opts = *opts;

        crate::async_runtime::spawn_blocking_or_thread("webp-stream", move || {
            Self::stream_webp_frames(&path, max_texture_side, filter, &tx, &opts, skip_frames);
        });

        Some(rx)
    }

    /// Worker body: read + sanitise the file, decode every frame, apply `visual` metadata and
    /// the texture-side limit, send frames `skip_frames..`. Never reports errors: any failure
    /// returns, dropping `tx`. A per-frame `apply_visual_metadata` error sends the raw
    /// unscaled, un-oriented frame instead of aborting (unlike the first-frame loader, which
    /// propagates).
    pub(crate) fn stream_webp_frames(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        tx: &crossbeam_channel::Sender<ImageFrame>,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) {
        use webp_animation::Decoder;

        if !Self::is_animated_webp(path) {
            return;
        }

        let visual = probe_effective_visual_from_path(path, opts);
        let buffer = match read_webp_animation_buffer(path) {
            Ok(b) => b,
            Err(_) => return,
        };
        // A truncated animation keeps the frames that are complete instead of refusing them all.
        let sanitized = sanitize_truncated_animated_webp(&buffer);
        let decoder = match Decoder::new(sanitized.as_deref().unwrap_or(&buffer)) {
            Ok(d) => d,
            Err(_) => return,
        };

        // Streaming is expected to decode the full animation (no memory budget); the high
        // cap is only an infinite-loop guard for corrupt files.
        const MAX_FRAMES_SAFETY: usize = 20000;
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
                crate::diag::trace("stream-decode-skip", &format!("huge frame: {}", err));
                return;
            }

            if target_width.is_none() {
                let (display_w, display_h) =
                    crate::image_metadata::effective_display_dims(width, height, &visual);
                let (tw, th) = Self::target_dimensions(display_w, display_h, max_texture_side);
                target_width = Some(tw);
                target_height = Some(th);
            }

            let tw = target_width.unwrap_or(width);
            let th = target_height.unwrap_or(height);

            let (final_w, final_h, pixels) = match apply_visual_metadata(
                data.to_vec(),
                width,
                height,
                Some(tw.max(th).max(1)),
                filter,
                &visual,
            ) {
                Ok(result) => result,
                Err(_) => (width, height, data.to_vec()),
            };

            // Skip frames the caller already holds (frame 1, or a parked decoded prefix
            // when resuming); they are still decoded to keep canvas state correct.
            if frame_index >= skip_frames {
                let img_frame = ImageFrame::from_rgba(pixels, final_w, final_h, delay_ms);
                // If send fails, the receiver was dropped (user navigated away).
                if tx.send(img_frame).is_err() {
                    return;
                }
            }

            // No total memory budget: the bounded channel is the backpressure, and the UI
            // appends received frames to `LoadedImage::frames` as it drains them.
        }
        // tx is dropped here → receiver sees Disconnected
    }

    /// Animation check without decoding frames: reads the first 21 bytes (after requiring the
    /// `.webp` extension); `false` when unreadable/short.
    pub fn is_animated_webp(path: &Path) -> bool {
        if !extension_is(path, "webp") {
            return false;
        }

        // Read only the first 21 bytes instead of initializing a full decoder.
        let mut file = match File::open(path) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let mut header = [0u8; 21];
        if file.read_exact(&mut header).is_err() {
            return false;
        }
        Self::is_animated_webp_bytes(&header)
    }

    /// Same check on an in-memory WebP header (at least its first 21 bytes).
    ///
    /// WebP animation is signaled by VP8X feature bit 0x02 at byte 20.
    pub(crate) fn is_animated_webp_bytes(bytes: &[u8]) -> bool {
        if bytes.len() < 21 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
            return false;
        }
        if &bytes[12..16] != b"VP8X" {
            return false;
        }
        (bytes[20] & 0x02) != 0
    }

    /// Single-frame fast-path entry with default metadata options; `Err` when the file is
    /// not an animated WebP.
    #[allow(dead_code)]
    pub(crate) fn load_webp_first_frame(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Result<Self, String> {
        Self::load_webp_first_frame_with_options(
            path,
            max_texture_side,
            filter,
            &MetadataOptions::default(),
        )
    }

    /// Decode only frame 1 of an animated WebP (metadata applied, scaled to the display
    /// size's target dims; `original_*` are display dims). Budget and payload length are
    /// checked after the first frame decodes; callers stream frames 2.. via
    /// `start_streaming_webp*`.
    pub(crate) fn load_webp_first_frame_with_options(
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

        // Get the first frame from the animation iterator.
        let frame = decoder
            .into_iter()
            .next()
            .ok_or_else(|| "No frames in animated WEBP".to_string())?;

        let delay_ms = webp_frame_delay_ms(0, frame.timestamp());

        let (width, height) = frame.dimensions();
        let data = frame.data();
        // WEBP carries real dims in the bitstream, so this is the first point a bomb is visible.
        if let Some(err) = decode_budget_error(width, height) {
            return Err(err);
        }
        check_decoded_buffer_len(data.len())?;

        let (display_w, display_h) =
            crate::image_metadata::effective_display_dims(width, height, &visual);
        let (target_w, target_h) = Self::target_dimensions(display_w, display_h, max_texture_side);
        let (final_w, final_h, pixels) = apply_visual_metadata(
            data.to_vec(),
            width,
            height,
            Some(target_w.max(target_h).max(1)),
            filter,
            &visual,
        )?;

        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames: vec![ImageFrame::from_rgba(pixels, final_w, final_h, delay_ms)],
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: display_w,
            original_height: display_h,
            animation_storage: AnimationStorage::FullyDecoded,
        })
    }
}
