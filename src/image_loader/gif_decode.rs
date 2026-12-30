//! GIF frame decode, disposal handling, block-structure scan and the sliding window.

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::{
    probe_effective_visual_from_path, EffectiveVisualMetadata, MetadataOptions,
};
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
    /// Load a GIF: fully decoded under `GIF_FULL_DECODE_BUDGET_BYTES`, otherwise windowed.
    #[allow(dead_code)]
    pub(crate) fn load_gif(
        path: &Path,
        max_texture_side: Option<u32>,
        gif_filter: FilterType,
    ) -> Result<Self, String> {
        Self::load_gif_with_options(
            path,
            max_texture_side,
            gif_filter,
            &MetadataOptions::default(),
        )
    }

    pub(crate) fn load_gif_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        gif_filter: FilterType,
        opts: &MetadataOptions,
    ) -> Result<Self, String> {
        let scan = Self::scan_gif_info_with_options(path, max_texture_side, opts)?;
        if scan.total_frames == 0 {
            return Err("No frames in GIF".to_string());
        }
        let visual = probe_effective_visual_from_path(path, opts);

        // Each frame holds unmultiplied RGBA plus its pre-built ColorImage: 8 bytes per pixel.
        let estimated_total_bytes = (scan.target_width as usize)
            .saturating_mul(scan.target_height as usize)
            .saturating_mul(8)
            .saturating_mul(scan.total_frames);

        // Full decode under the budget: seeks are instant and loop wraps do not hitch. The
        // sliding window stays only as the RAM bound for GIFs at/over the budget, at the cost
        // of a re-decode per window crossing.
        let use_window_mode = estimated_total_bytes >= GIF_FULL_DECODE_BUDGET_BYTES;

        if !use_window_mode {
            let mut frames = Self::decode_gif_disposal_range_with_visual(
                path,
                scan.target_width,
                scan.target_height,
                gif_filter,
                0,
                scan.total_frames,
                scan.truncated,
                &visual,
            )?;
            frames.shrink_to_fit();

            return Ok(LoadedImage {
                path: path.to_path_buf(),
                frames,
                current_frame: 0,
                last_frame_time: Instant::now(),
                original_width: scan.source_width,
                original_height: scan.source_height,
                animation_storage: AnimationStorage::FullyDecoded,
            });
        }

        let window_size = GIF_FRAME_WINDOW_SIZE.min(scan.total_frames.max(1));
        let mut frames = Self::decode_gif_disposal_range_with_visual(
            path,
            scan.target_width,
            scan.target_height,
            gif_filter,
            0,
            window_size,
            scan.truncated,
            &visual,
        )?;
        if frames.is_empty() {
            return Err("Failed to decode GIF frame window".to_string());
        }
        frames.shrink_to_fit();

        // The file ends before the requested window did: only the frames already decoded exist,
        // so the frame count must not promise more of them.
        let mut total_frames = scan.total_frames;
        let mut frame_delays_ms = scan.frame_delays_ms;
        if scan.truncated && frames.len() < window_size {
            total_frames = frames.len();
            frame_delays_ms.truncate(total_frames);
        }

        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames,
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: scan.source_width,
            original_height: scan.source_height,
            animation_storage: AnimationStorage::GifWindow(GifWindowState {
                path: path.to_path_buf(),
                gif_filter,
                target_width: scan.target_width,
                target_height: scan.target_height,
                visual,
                total_frames,
                frame_delays_ms,
                window_start: 0,
                window_size,
                global_frame: 0,
                truncated: scan.truncated,
                prefetch_rx: None,
                prefetch_start: None,
                prefetched: None,
            }),
        })
    }

    /// Start streaming GIF frames in the background: the caller already holds frame 1 from
    /// `load_gif_first_frame`, and each following composited frame is sent as soon as it
    /// decodes. `None` for non-GIF paths. Callers gate on `animation_stream_kind` (over-budget
    /// GIFs stay windowed); `stream_gif_frames` re-checks the budget as a safety net.
    #[allow(dead_code)]
    pub(crate) fn start_streaming_gif(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        Self::start_streaming_gif_with_options(
            path,
            max_texture_side,
            filter,
            &MetadataOptions::default(),
            1,
        )
    }

    pub(crate) fn start_streaming_gif_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        if !extension_is(path, "gif") {
            return None;
        }
        let (tx, rx) = crossbeam_channel::bounded::<ImageFrame>(WEBP_STREAM_CHANNEL_CAPACITY);
        let path = path.to_path_buf();
        let opts = *opts;
        crate::async_runtime::spawn_blocking_or_thread("gif-stream", move || {
            Self::stream_gif_frames(&path, max_texture_side, filter, &tx, &opts, skip_frames);
        });
        Some(rx)
    }

    /// Composite/send frames after the first `skip_frames`; clean end, corrupt tail, closed
    /// channel or the 1 GiB budget all stop the stream with frames sent so far usable.
    pub(crate) fn stream_gif_frames(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        tx: &crossbeam_channel::Sender<ImageFrame>,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) {
        use gif::DecodeOptions;
        use gif_dispose::Screen;

        let reader = match open_media_reader(path) {
            Ok(reader) => reader,
            Err(_) => return,
        };
        let mut decoder = DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::Indexed);
        let mut decoder = match decoder.read_info(reader) {
            Ok(decoder) => decoder,
            Err(_) => return,
        };
        let (width, height) = (decoder.width() as u32, decoder.height() as u32);
        if let Some(err) = decode_budget_error(width, height) {
            crate::diag::trace("gif-stream-skip", &format!("huge frame: {}", err));
            return;
        }

        let visual = probe_effective_visual_from_path(path, opts);
        let (source_width, source_height) =
            crate::image_metadata::effective_display_dims(width, height, &visual);
        let (target_width, target_height) =
            Self::target_dimensions(source_width, source_height, max_texture_side);

        let mut screen = Screen::new_decoder(&decoder);
        const MAX_FRAMES_SAFETY: usize = 4000;
        let mut sent_bytes: usize = 0;
        for frame_index in 0..MAX_FRAMES_SAFETY {
            let raw_frame = match decoder.read_next_frame() {
                Ok(Some(frame)) => frame,
                // Clean end, or a corrupt/truncated tail: frames already sent stay usable,
                // exactly as in the tolerant range decode.
                Ok(None) | Err(_) => return,
            };
            let delay_ms = Self::gif_delay_ms(raw_frame.delay);
            if screen.blit_frame(raw_frame).is_err() {
                return;
            }
            // Skip sending frames the caller already holds (frame 1, or a parked decoded
            // prefix when resuming); they still had to be composited here, since disposal
            // state builds up from the first frame.
            if frame_index >= skip_frames {
                let frame = match Self::screen_frame_with_visual(
                    &mut screen,
                    target_width,
                    target_height,
                    filter,
                    delay_ms,
                    &visual,
                ) {
                    Ok(frame) => frame,
                    Err(_) => return,
                };
                sent_bytes = sent_bytes.saturating_add(frame.memory_bytes());
                if tx.send(frame).is_err() {
                    return;
                }
                if sent_bytes >= GIF_FULL_DECODE_BUDGET_BYTES {
                    // Safety net for callers that streamed without the plan check.
                    return;
                }
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn scan_gif_info(
        path: &Path,
        max_texture_side: Option<u32>,
    ) -> Result<GifScanInfo, String> {
        Self::scan_gif_info_with_options(path, max_texture_side, &MetadataOptions::default())
    }

    pub(crate) fn scan_gif_info_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        opts: &MetadataOptions,
    ) -> Result<GifScanInfo, String> {
        let (width, height, frame_delays_ms, truncated) = Self::scan_gif_blocks(path)?;
        let (width, height) = (width as u32, height as u32);
        // GIF logical screen size is header data: bound it before any frame is composited.
        if let Some(err) = decode_budget_error(width, height) {
            return Err(err);
        }

        let visual = probe_effective_visual_from_path(path, opts);
        let (source_width, source_height) =
            crate::image_metadata::effective_display_dims(width, height, &visual);
        let (target_width, target_height) =
            Self::target_dimensions(source_width, source_height, max_texture_side);

        Ok(GifScanInfo {
            source_width,
            source_height,
            target_width,
            target_height,
            total_frames: frame_delays_ms.len(),
            frame_delays_ms,
            truncated,
        })
    }

    /// Walk the GIF block structure for logical-screen dims, delays and `truncated` without
    /// touching pixel data — no LZW decode, which cost as much as the real decode and delayed
    /// the first frame of large GIFs by seconds).
    ///
    /// A stream with no complete frame is an error; one that breaks after some frames reports
    /// those frames with `truncated = true`. Frames past `MAX_FRAMES_SAFETY` (4000) are ignored.
    fn scan_gif_blocks(path: &Path) -> Result<(u16, u16, Vec<u32>, bool), String> {
        fn read_exact(reader: &mut dyn BufReadSeek, buf: &mut [u8]) -> bool {
            reader.read_exact(buf).is_ok()
        }
        fn skip(reader: &mut dyn BufReadSeek, n: u64) -> bool {
            reader.seek(std::io::SeekFrom::Current(n as i64)).is_ok()
        }
        fn skip_sub_blocks(reader: &mut dyn BufReadSeek) -> bool {
            loop {
                let mut size = [0u8; 1];
                if !read_exact(reader, &mut size) {
                    return false;
                }
                if size[0] == 0 {
                    return true;
                }
                if !skip(reader, size[0] as u64) {
                    return false;
                }
            }
        }

        let mut reader = open_media_reader(path)?;
        let reader: &mut dyn BufReadSeek = &mut *reader;

        let mut header = [0u8; 6];
        if !read_exact(reader, &mut header) || &header[..4] != b"GIF8" {
            return Err("Failed to read GIF: invalid signature".to_string());
        }
        let mut screen = [0u8; 7];
        if !read_exact(reader, &mut screen) {
            return Err("GIF frame error: truncated logical screen descriptor".to_string());
        }
        let width = u16::from_le_bytes([screen[0], screen[1]]);
        let height = u16::from_le_bytes([screen[2], screen[3]]);
        if screen[4] & 0x80 != 0 {
            let gct_bytes = 3u64 << ((screen[4] & 0x07) + 1);
            if !skip(reader, gct_bytes) {
                return Err("GIF frame error: truncated global color table".to_string());
            }
        }

        const MAX_FRAMES_SAFETY: usize = 4000;
        let mut frame_delays_ms: Vec<u32> = Vec::new();
        let mut pending_delay_cs: Option<u16> = None;
        let mut truncated = false;

        'blocks: while frame_delays_ms.len() < MAX_FRAMES_SAFETY {
            let mut introducer = [0u8; 1];
            if !read_exact(reader, &mut introducer) {
                truncated = true;
                break;
            }
            match introducer[0] {
                0x3B => break,
                0x21 => {
                    let mut label = [0u8; 1];
                    if !read_exact(reader, &mut label) {
                        truncated = true;
                        break;
                    }
                    if label[0] == 0xF9 {
                        // Graphic Control Extension: size byte, then `[packed, delay_lo,
                        // delay_hi, transparent]`; the zero terminator is read by
                        // `skip_sub_blocks`.
                        let mut size = [0u8; 1];
                        if !read_exact(reader, &mut size) {
                            truncated = true;
                            break;
                        }
                        let mut data = vec![0u8; size[0] as usize];
                        if !read_exact(reader, &mut data) {
                            truncated = true;
                            break;
                        }
                        if data.len() >= 3 {
                            pending_delay_cs = Some(u16::from_le_bytes([data[1], data[2]]));
                        }
                    }
                    if !skip_sub_blocks(reader) {
                        truncated = true;
                        break;
                    }
                }
                0x2C => {
                    let mut descriptor = [0u8; 9];
                    if !read_exact(reader, &mut descriptor) {
                        truncated = true;
                        break;
                    }
                    if descriptor[8] & 0x80 != 0 {
                        let lct_bytes = 3u64 << ((descriptor[8] & 0x07) + 1);
                        if !skip(reader, lct_bytes) {
                            truncated = true;
                            break 'blocks;
                        }
                    }
                    let mut min_code = [0u8; 1];
                    if !read_exact(reader, &mut min_code) || !skip_sub_blocks(reader) {
                        // The frame's pixels never completed: it does not count (a decoder
                        // error here would not have yielded the frame either).
                        truncated = true;
                        break;
                    }
                    frame_delays_ms.push(Self::gif_delay_ms(pending_delay_cs.unwrap_or(0)));
                    pending_delay_cs = None;
                }
                _ => {
                    if frame_delays_ms.is_empty() {
                        return Err(format!(
                            "GIF frame error: unknown block introducer 0x{:02X}",
                            introducer[0]
                        ));
                    }
                    truncated = true;
                    break;
                }
            }
        }

        if frame_delays_ms.is_empty() {
            return Err("GIF frame error: no complete frames in GIF".to_string());
        }
        Ok((width, height, frame_delays_ms, truncated))
    }

    #[allow(dead_code)]
    pub(crate) fn decode_gif_disposal_range(
        path: &Path,
        target_width: u32,
        target_height: u32,
        gif_filter: FilterType,
        start_frame: usize,
        frame_count: usize,
        tolerate_truncated_tail: bool,
    ) -> Result<Vec<ImageFrame>, String> {
        Self::decode_gif_disposal_range_with_visual(
            path,
            target_width,
            target_height,
            gif_filter,
            start_frame,
            frame_count,
            tolerate_truncated_tail,
            &EffectiveVisualMetadata::default(),
        )
    }

    /// Composite `[start_frame, start_frame + frame_count)` with `visual` applied (earlier
    /// frames build disposal state). Once one requested frame exists, a decode error is
    /// tolerated only with `tolerate_truncated_tail`; a blit failure is always tolerated.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_gif_disposal_range_with_visual(
        path: &Path,
        target_width: u32,
        target_height: u32,
        gif_filter: FilterType,
        start_frame: usize,
        frame_count: usize,
        tolerate_truncated_tail: bool,
        visual: &EffectiveVisualMetadata,
    ) -> Result<Vec<ImageFrame>, String> {
        use gif::DecodeOptions;
        use gif_dispose::Screen;

        if frame_count == 0 {
            return Ok(Vec::new());
        }

        let reader = open_media_reader(path)?;
        let mut decoder = DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::Indexed);

        let mut decoder = decoder
            .read_info(reader)
            .map_err(|e| format!("Failed to read GIF: {}", e))?;

        let mut screen = Screen::new_decoder(&decoder);
        let end_frame = start_frame.saturating_add(frame_count);

        let mut frame_index = 0usize;
        let mut out = Vec::with_capacity(frame_count.min(96));
        // Frames of the requested range already composited; only these make a truncated
        // stream acceptable, so a broken seek window still reports the real error.
        let mut composited = 0usize;

        loop {
            if frame_index >= end_frame {
                break;
            }

            let raw_frame = match decoder.read_next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(err) => {
                    if tolerate_truncated_tail && composited > 0 {
                        break;
                    }
                    return Err(format!("GIF frame error: {}", err));
                }
            };

            let delay_ms = Self::gif_delay_ms(raw_frame.delay);
            if let Err(err) = screen.blit_frame(raw_frame) {
                // A frame that does not fit its own logical screen is a broken file. The
                // frames composited so far are still real, and `gif-dispose` can panic here:
                // never take the app down over one corrupt GIF.
                if composited > 0 {
                    break;
                }
                return Err(format!("Failed to composite GIF frame: {}", err));
            }

            if frame_index >= start_frame {
                out.push(Self::screen_frame_with_visual(
                    &mut screen,
                    target_width,
                    target_height,
                    gif_filter,
                    delay_ms,
                    visual,
                )?);
                composited = composited.saturating_add(1);
            }

            frame_index = frame_index.saturating_add(1);
        }

        Ok(out)
    }

    /// GIF delay in ms from centiseconds (`delay_cs * 10`); 0 maps to the conventional 100 ms.
    pub(crate) fn gif_delay_ms(delay_cs: u16) -> u32 {
        let delay_ms = (delay_cs as u32).saturating_mul(10);
        if delay_ms == 0 {
            100
        } else {
            delay_ms
        }
    }
}
