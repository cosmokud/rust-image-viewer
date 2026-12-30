//! Animated PNG: header chunk-walk probe, zune-png frame iteration — rect-local blend/dispose.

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
use zune_core::result::DecodingResult;
use zune_image::image::Image as ZuneImage;
use zune_png::{BlendOp, DisposeOp, PngDecoder};

/// Full-canvas RGBA buffer with rect-local blend/dispose (zune-png's `post_process_image`
/// clears the whole canvas on `Background` and needs a full previous canvas for `Previous`).
struct ApngCanvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl ApngCanvas {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        }
    }

    fn rect_copy(&self, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(w as usize * h as usize * 4);
        for row in 0..h {
            let start = ((y + row) * self.width + x) as usize * 4;
            out.extend_from_slice(&self.pixels[start..start + w as usize * 4]);
        }
        out
    }

    fn rect_paste(&mut self, x: u32, y: u32, w: u32, h: u32, src: &[u8]) {
        for row in 0..h {
            let dst_start = ((y + row) * self.width + x) as usize * 4;
            let src_start = row as usize * w as usize * 4;
            self.pixels[dst_start..dst_start + w as usize * 4]
                .copy_from_slice(&src[src_start..src_start + w as usize * 4]);
        }
    }

    fn rect_clear(&mut self, x: u32, y: u32, w: u32, h: u32) {
        for row in 0..h {
            let start = ((y + row) * self.width + x) as usize * 4;
            self.pixels[start..start + w as usize * 4].fill(0);
        }
    }

    /// Blend one frame rect onto the canvas, return the full-canvas snapshot, then apply
    /// `dispose` to the canvas so the next frame starts from the disposed state.
    fn apply_frame(
        &mut self,
        rect: (u32, u32, u32, u32),
        frame_rgba: &[u8],
        dispose: DisposeOp,
        blend: BlendOp,
    ) -> Vec<u8> {
        let (x, y, info_w, info_h) = rect;
        let (w, h) = (info_w, info_h);
        // fcTL offsets/sizes are not trusted to fit the canvas; clamp (source rows stride by info_w).
        let x = x.min(self.width);
        let y = y.min(self.height);
        let w = w.min(self.width - x);
        let h = h.min(self.height - y);
        let saved = if dispose == DisposeOp::Previous {
            Some(self.rect_copy(x, y, w, h))
        } else {
            None
        };

        match blend {
            BlendOp::Source => {
                for row in 0..h {
                    let src_start = row as usize * info_w as usize * 4;
                    let dst_start = ((y + row) * self.width + x) as usize * 4;
                    self.pixels[dst_start..dst_start + w as usize * 4]
                        .copy_from_slice(&frame_rgba[src_start..src_start + w as usize * 4]);
                }
            }
            BlendOp::Over => {
                for row in 0..h {
                    for col in 0..w {
                        let s = (row as usize * info_w as usize + col as usize) * 4;
                        let d = (((y + row) * self.width + x + col) as usize) * 4;
                        let (sr, sg, sb, sa) = (
                            frame_rgba[s] as f32 / 255.0,
                            frame_rgba[s + 1] as f32 / 255.0,
                            frame_rgba[s + 2] as f32 / 255.0,
                            frame_rgba[s + 3] as f32 / 255.0,
                        );
                        let (dr, dg, db, da) = (
                            self.pixels[d] as f32 / 255.0,
                            self.pixels[d + 1] as f32 / 255.0,
                            self.pixels[d + 2] as f32 / 255.0,
                            self.pixels[d + 3] as f32 / 255.0,
                        );
                        let oa = sa + da * (1.0 - sa);
                        if oa <= 0.0 {
                            self.pixels[d..d + 4].fill(0);
                            continue;
                        }
                        let channel = |sc: f32, dc: f32| {
                            ((sc * sa + dc * da * (1.0 - sa)) / oa * 255.0).round()
                        };
                        self.pixels[d] = channel(sr, dr).clamp(0.0, 255.0) as u8;
                        self.pixels[d + 1] = channel(sg, dg).clamp(0.0, 255.0) as u8;
                        self.pixels[d + 2] = channel(sb, db).clamp(0.0, 255.0) as u8;
                        self.pixels[d + 3] = (oa * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }

        let snapshot = self.pixels.clone();
        match dispose {
            DisposeOp::None => {}
            DisposeOp::Background => self.rect_clear(x, y, w, h),
            DisposeOp::Previous => {
                if let Some(saved) = saved {
                    self.rect_paste(x, y, w, h, &saved);
                }
            }
        }
        snapshot
    }
}

/// `fcTL` delay ms: `num/den` s (`den == 0` -> 100), `num == 0` -> 100, integer-truncated.
fn apng_delay_ms(num: u16, den: u16) -> u32 {
    if num == 0 {
        return 100;
    }
    let den = if den == 0 { 100 } else { den } as u32;
    (num as u32 * 1000) / den
}

/// Convert one decoded frame's native pixels to RGBA bytes.
fn apng_frame_to_rgba(
    pix: DecodingResult,
    width: usize,
    height: usize,
    colorspace: ColorSpace,
) -> Result<Vec<u8>, String> {
    // zune-png's decode() allocates the canvas-sized buffer (`png_info` dims) but writes the
    // frame's rows packed at the front (`inner_buffer_size` = frame dims); truncate to the rect.
    let components = colorspace.num_components();
    let expected = width * height * components;
    let mut img = match pix {
        DecodingResult::U8(mut data) => {
            data.truncate(expected);
            ZuneImage::from_u8(&data, width, height, colorspace)
        }
        DecodingResult::U16(mut data) => {
            data.truncate(expected);
            ZuneImage::from_u16(&data, width, height, colorspace)
        }
        _ => return Err("APNG frame has an unsupported sample format".to_string()),
    };
    img.convert_color(ColorSpace::RGBA)
        .map_err(|e| format!("Failed to convert APNG frame to RGBA: {}", e))?;
    img.flatten_to_u8()
        .into_iter()
        .next()
        .ok_or_else(|| "APNG frame had no pixel data".to_string())
}

/// Iterator over composited APNG frames: `(full-canvas RGBA, delay_ms)`. Non-sequence
/// (poster) frames are decoded but skipped; a decode failure ends iteration, keeping yielded frames.
struct ApngFrameIter {
    decoder: PngDecoder<Cursor<Vec<u8>>>,
    canvas: ApngCanvas,
    colorspace: ColorSpace,
    ended: bool,
}

impl ApngFrameIter {
    fn new(path: &Path) -> Result<Self, String> {
        let mut bytes = Vec::new();
        open_media_reader(path)?
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Failed to read PNG file: {}", e))?;
        let mut decoder = PngDecoder::new(Cursor::new(bytes));
        decoder
            .decode_headers()
            .map_err(|e| format!("Failed to read APNG headers: {:?}", e))?;
        let (width, height) = decoder
            .dimensions()
            .ok_or_else(|| "APNG has no dimensions".to_string())?;
        let (width, height) = (width as u32, height as u32);
        if let Some(err) = decode_budget_error(width, height) {
            return Err(err);
        }
        let colorspace = decoder
            .colorspace()
            .ok_or_else(|| "APNG has no colorspace".to_string())?;
        Ok(Self {
            decoder,
            canvas: ApngCanvas::new(width, height),
            colorspace,
            ended: false,
        })
    }

    fn canvas_size(&self) -> (u32, u32) {
        (self.canvas.width, self.canvas.height)
    }
}

impl Iterator for ApngFrameIter {
    type Item = (Vec<u8>, u32);

    fn next(&mut self) -> Option<Self::Item> {
        while !self.ended {
            if !self.decoder.more_frames() {
                self.ended = true;
                return None;
            }
            if self.decoder.decode_headers().is_err() {
                self.ended = true;
                return None;
            }
            let info = self.decoder.frame_info()?;
            let pix = match self.decoder.decode() {
                Ok(pix) => pix,
                Err(_) => {
                    self.ended = true;
                    return None;
                }
            };
            if !info.is_part_of_seq {
                continue;
            }
            let rgba = match apng_frame_to_rgba(pix, info.width, info.height, self.colorspace) {
                Ok(rgba) => rgba,
                Err(_) => {
                    self.ended = true;
                    return None;
                }
            };
            let delay_ms = apng_delay_ms(info.delay_num, info.delay_denom);
            let rect = (
                info.x_offset as u32,
                info.y_offset as u32,
                info.width as u32,
                info.height as u32,
            );
            let snapshot = self
                .canvas
                .apply_frame(rect, &rgba, info.dispose_op, info.blend_op);
            return Some((snapshot, delay_ms));
        }
        None
    }
}

impl LoadedImage {
    /// `(width, height, num_frames)` from a header-only chunk walk (max 4096 chunks, no
    /// decoding). `None` when not an APNG (no valid `IHDR`+`acTL` before the first `IDAT`).
    pub(crate) fn apng_canvas_info(path: &Path) -> Option<(u32, u32, u32)> {
        fn read_exact(reader: &mut dyn BufReadSeek, buf: &mut [u8]) -> bool {
            reader.read_exact(buf).is_ok()
        }
        fn skip(reader: &mut dyn BufReadSeek, n: u64) -> bool {
            reader.seek(std::io::SeekFrom::Current(n as i64)).is_ok()
        }

        let mut reader = open_media_reader(path).ok()?;
        let reader: &mut dyn BufReadSeek = &mut *reader;
        let mut signature = [0u8; 8];
        if !read_exact(reader, &mut signature) || signature != [137, 80, 78, 71, 13, 10, 26, 10] {
            return None;
        }
        let (mut width, mut height, mut num_frames) = (0u32, 0u32, 0u32);
        // acTL must precede the first IDAT per spec; stop there.
        for _ in 0..4096 {
            let mut header = [0u8; 8];
            if !read_exact(reader, &mut header) {
                return None;
            }
            let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
            let chunk_type = &header[4..8];
            match chunk_type {
                b"IHDR" => {
                    // The arm reads 8 payload bytes and then skips `len - 8` + 4 CRC bytes; a
                    // hostile `len < 8` would underflow `len - 8`, so reject it up front.
                    if len < 8 {
                        return None;
                    }
                    let mut dims = [0u8; 8];
                    if !read_exact(reader, &mut dims) {
                        return None;
                    }
                    width = u32::from_be_bytes([dims[0], dims[1], dims[2], dims[3]]);
                    height = u32::from_be_bytes([dims[4], dims[5], dims[6], dims[7]]);
                    // With `len >= 8` and `len <= u32::MAX`, `len - 8 + 4` neither underflows
                    // nor exceeds the `i64` seek offset in `skip`.
                    if !skip(reader, len - 8 + 4) {
                        return None;
                    }
                }
                b"acTL" => {
                    // Same guard as IHDR: the 8-byte payload read and `len - 8 + 4` skip need
                    // `len >= 8`.
                    if len < 8 {
                        return None;
                    }
                    let mut data = [0u8; 8];
                    if !read_exact(reader, &mut data) {
                        return None;
                    }
                    num_frames = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                    if !skip(reader, len - 8 + 4) {
                        return None;
                    }
                }
                b"IDAT" => {
                    return (width > 0 && num_frames > 0).then_some((width, height, num_frames));
                }
                b"IEND" => return None,
                _ => {
                    if !skip(reader, len + 4) {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// Whether this PNG carries an animation (`acTL` declaring more than one frame).
    pub fn is_animated_png(path: &Path) -> bool {
        if !extension_is(path, "png") {
            return false;
        }
        Self::apng_canvas_info(path).is_some_and(|(_, _, frames)| frames > 1)
    }

    /// Composited canvas → display frame with orientation/crop/ICC and the target resize.
    #[allow(clippy::too_many_arguments)]
    fn apng_canvas_frame(
        canvas_rgba: Vec<u8>,
        canvas_w: u32,
        canvas_h: u32,
        target_w: u32,
        target_h: u32,
        filter: FilterType,
        delay_ms: u32,
        visual: &crate::image_metadata::EffectiveVisualMetadata,
    ) -> Result<ImageFrame, String> {
        let max_side = target_w.max(target_h).max(1);
        let (final_w, final_h, pixels) = apply_visual_metadata(
            canvas_rgba,
            canvas_w,
            canvas_h,
            Some(max_side),
            filter,
            visual,
        )?;
        Ok(ImageFrame::from_rgba(pixels, final_w, final_h, delay_ms))
    }

    fn apng_display_and_target(
        path: &Path,
        max_texture_side: Option<u32>,
        opts: &MetadataOptions,
        canvas_w: u32,
        canvas_h: u32,
    ) -> (
        u32,
        u32,
        u32,
        u32,
        crate::image_metadata::EffectiveVisualMetadata,
    ) {
        let visual = probe_effective_visual_from_path(path, opts);
        let (display_w, display_h) =
            crate::image_metadata::effective_display_dims(canvas_w, canvas_h, &visual);
        let (target_w, target_h) = Self::target_dimensions(display_w, display_h, max_texture_side);
        (display_w, display_h, target_w, target_h, visual)
    }

    /// Decode all APNG frames synchronously, capped by `MAX_FRAMES_SAFETY` and 512 MiB.
    pub(crate) fn load_apng_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
    ) -> Result<Self, String> {
        let mut iter = ApngFrameIter::new(path)?;
        let (canvas_w, canvas_h) = iter.canvas_size();
        let (display_w, display_h, target_w, target_h, visual) =
            Self::apng_display_and_target(path, max_texture_side, opts, canvas_w, canvas_h);

        // Same 512 MiB cap as animated WebP; sync load stops at MAX_FRAMES_SAFETY (stream: 20000).
        const MAX_ANIMATION_MEMORY: usize = 512 * 1024 * 1024;
        const MAX_FRAMES_SAFETY: usize = 1000;
        let mut frames = Vec::new();
        let mut total_bytes: usize = 0;
        for (canvas_rgba, delay_ms) in iter.by_ref().take(MAX_FRAMES_SAFETY) {
            let frame = Self::apng_canvas_frame(
                canvas_rgba,
                canvas_w,
                canvas_h,
                target_w,
                target_h,
                filter,
                delay_ms,
                &visual,
            )?;
            total_bytes = total_bytes.saturating_add(frame.memory_bytes());
            frames.push(frame);
            if total_bytes >= MAX_ANIMATION_MEMORY {
                break;
            }
        }
        if frames.is_empty() {
            return Err("No frames in animated PNG".to_string());
        }
        frames.shrink_to_fit();
        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames,
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: display_w,
            original_height: display_h,
            animation_storage: AnimationStorage::FullyDecoded,
        })
    }

    pub(crate) fn load_apng_first_frame_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
    ) -> Result<Self, String> {
        let mut iter = ApngFrameIter::new(path)?;
        let (canvas_w, canvas_h) = iter.canvas_size();
        let (display_w, display_h, target_w, target_h, visual) =
            Self::apng_display_and_target(path, max_texture_side, opts, canvas_w, canvas_h);
        let (canvas_rgba, delay_ms) = iter
            .next()
            .ok_or_else(|| "No frames in animated PNG".to_string())?;
        let frame = Self::apng_canvas_frame(
            canvas_rgba,
            canvas_w,
            canvas_h,
            target_w,
            target_h,
            filter,
            delay_ms,
            &visual,
        )?;
        Ok(LoadedImage {
            path: path.to_path_buf(),
            frames: vec![frame],
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width: display_w,
            original_height: display_h,
            animation_storage: AnimationStorage::FullyDecoded,
        })
    }

    /// Stream APNG frames in the background (frame 1 already held); `None` if not a multi-frame APNG.
    #[allow(dead_code)]
    pub(crate) fn start_streaming_apng(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        Self::start_streaming_apng_with_options(
            path,
            max_texture_side,
            filter,
            &MetadataOptions::default(),
            1,
        )
    }

    pub(crate) fn start_streaming_apng_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) -> Option<crossbeam_channel::Receiver<ImageFrame>> {
        if !Self::is_animated_png(path) {
            return None;
        }
        let (tx, rx) = crossbeam_channel::bounded::<ImageFrame>(WEBP_STREAM_CHANNEL_CAPACITY);
        let path = path.to_path_buf();
        let opts = *opts;
        crate::async_runtime::spawn_blocking_or_thread("apng-stream", move || {
            Self::stream_apng_frames(&path, max_texture_side, filter, &tx, &opts, skip_frames);
        });
        Some(rx)
    }

    /// Composite/send frames after `skip_frames`; stops at 20000 frames, closed channel, or 1 GiB budget.
    pub(crate) fn stream_apng_frames(
        path: &Path,
        max_texture_side: Option<u32>,
        filter: FilterType,
        tx: &crossbeam_channel::Sender<ImageFrame>,
        opts: &MetadataOptions,
        skip_frames: usize,
    ) {
        let mut iter = match ApngFrameIter::new(path) {
            Ok(iter) => iter,
            Err(err) => {
                crate::diag::trace("apng-stream-skip", &format!("cannot open: {}", err));
                return;
            }
        };
        let (canvas_w, canvas_h) = iter.canvas_size();
        let (_, _, target_w, target_h, visual) =
            Self::apng_display_and_target(path, max_texture_side, opts, canvas_w, canvas_h);

        const MAX_FRAMES_SAFETY: usize = 20000;
        let mut sent_bytes: usize = 0;
        for (frame_index, (canvas_rgba, delay_ms)) in
            iter.by_ref().take(MAX_FRAMES_SAFETY).enumerate()
        {
            // Skip sending frames the caller already holds (frame 1, or a parked decoded
            // prefix when resuming); they are still composited to keep canvas state correct.
            if frame_index < skip_frames {
                continue;
            }
            let frame = match Self::apng_canvas_frame(
                canvas_rgba,
                canvas_w,
                canvas_h,
                target_w,
                target_h,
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
                return;
            }
        }
    }
}
