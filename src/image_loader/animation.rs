//! The shared animation interface over GIF and animated WebP.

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

impl LoadedImage {
    /// Check if this is an animated image
    pub fn is_animated(&self) -> bool {
        self.frame_count() > 1
    }

    /// Get total number of frames
    pub fn frame_count(&self) -> usize {
        match &self.animation_storage {
            AnimationStorage::FullyDecoded => self.frames.len(),
            AnimationStorage::GifWindow(state) => state.total_frames,
        }
    }

    /// Get total duration of the animation in milliseconds
    pub fn total_duration_ms(&self) -> u32 {
        match &self.animation_storage {
            AnimationStorage::FullyDecoded => self.frames.iter().map(|f| f.delay_ms).sum(),
            AnimationStorage::GifWindow(state) => state.frame_delays_ms.iter().copied().sum(),
        }
    }

    /// Get current frame index
    pub fn current_frame_index(&self) -> usize {
        match &self.animation_storage {
            AnimationStorage::FullyDecoded => self.current_frame,
            AnimationStorage::GifWindow(state) => state.global_frame,
        }
    }

    /// Set current frame index directly (for seeking)
    pub fn set_frame(&mut self, frame_index: usize) {
        match &mut self.animation_storage {
            AnimationStorage::FullyDecoded => {
                if !self.frames.is_empty() {
                    self.current_frame = frame_index.min(self.frames.len() - 1);
                    self.last_frame_time = Instant::now();
                }
            }
            AnimationStorage::GifWindow(state) => {
                if state.total_frames == 0 {
                    return;
                }

                Self::poll_gif_window_prefetch(state);
                let target_global = frame_index.min(state.total_frames - 1);
                let window_end = state.window_start.saturating_add(self.frames.len());
                if target_global < state.window_start || target_global >= window_end {
                    // A window crossing used to re-decode from frame 0 right here, on the
                    // UI thread: a multi-hundred-ms freeze every window during playback.
                    // The next window is now decoded in the background while the current
                    // one plays; take it when it covers the target, and only fall back to
                    // the synchronous decode for seeks the prefetch did not anticipate.
                    match Self::take_gif_prefetched_window(state, target_global) {
                        Some((start, decoded)) => {
                            let decoded_len = decoded.len();
                            self.frames = decoded;
                            Self::note_gif_window_installed(state, start, decoded_len);
                        }
                        None => {
                            state.prefetched = None;
                            state.prefetch_rx = None;
                            state.prefetch_start = None;
                            let desired_start = target_global.saturating_sub(state.window_size / 2);
                            let max_start = state.total_frames.saturating_sub(state.window_size);
                            let new_window_start = desired_start.min(max_start);
                            let truncated = state.truncated;
                            let visual = state.visual.clone();

                            if let Ok(mut decoded) = Self::decode_gif_disposal_range_with_visual(
                                &state.path,
                                state.target_width,
                                state.target_height,
                                state.gif_filter,
                                new_window_start,
                                state.window_size,
                                truncated,
                                &visual,
                            ) {
                                decoded.shrink_to_fit();
                                let decoded_len = decoded.len();
                                self.frames = decoded;
                                Self::note_gif_window_installed(
                                    state,
                                    new_window_start,
                                    decoded_len,
                                );
                            }
                        }
                    }
                }

                // Second half of the window: start decoding the next one in the background
                // so it is ready before playback crosses into it.
                if !self.frames.is_empty() {
                    let relative = target_global.saturating_sub(state.window_start);
                    let frames_len = self.frames.len();
                    if frames_len.saturating_sub(relative) <= state.window_size / 2 {
                        Self::ensure_gif_window_prefetch(state, frames_len);
                    }
                }

                if !self.frames.is_empty() {
                    let relative = target_global.saturating_sub(state.window_start);
                    self.current_frame = relative.min(self.frames.len() - 1);
                    state.global_frame = target_global;
                    self.last_frame_time = Instant::now();
                }
            }
        }
    }

    /// Record a freshly installed window, clamping the promised frame count to a truncated
    /// file's real end. Without the clamp, every following animation step would see a window
    /// shorter than requested and re-decode the tail again: a full stream decode per tick.
    fn note_gif_window_installed(state: &mut GifWindowState, start: usize, decoded_len: usize) {
        if state.truncated && decoded_len < state.window_size {
            let last_global = start.saturating_add(decoded_len);
            if last_global < state.total_frames {
                state.total_frames = last_global;
                state.frame_delays_ms.truncate(last_global);
            }
        }
        state.window_start = start;
    }

    /// Global frame the window after the current one starts at, mirroring the crossing
    /// arithmetic in `set_frame` (and the wrap to frame 0 at the end of the loop).
    fn gif_next_window_start(state: &GifWindowState, frames_len: usize) -> Option<usize> {
        let window_end = state.window_start.saturating_add(frames_len);
        if window_end >= state.total_frames {
            return (state.window_start > 0).then_some(0);
        }
        let max_start = state.total_frames.saturating_sub(state.window_size);
        let start = window_end
            .saturating_sub(state.window_size / 2)
            .min(max_start);
        (start > state.window_start).then_some(start)
    }

    fn poll_gif_window_prefetch(state: &mut GifWindowState) {
        if state.prefetched.is_some() {
            return;
        }
        let Some(rx) = state.prefetch_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(decoded) => {
                state.prefetched = Some(decoded);
                state.prefetch_rx = None;
                state.prefetch_start = None;
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                state.prefetch_rx = None;
                state.prefetch_start = None;
            }
        }
    }

    /// Decode the next window on a background worker while the current one is still playing.
    fn ensure_gif_window_prefetch(state: &mut GifWindowState, frames_len: usize) {
        Self::poll_gif_window_prefetch(state);
        if state.prefetch_rx.is_some() || state.prefetched.is_some() {
            return;
        }
        let Some(start) = Self::gif_next_window_start(state, frames_len) else {
            return;
        };
        let (tx, rx) = crossbeam_channel::bounded::<(usize, Vec<ImageFrame>)>(1);
        let path = state.path.clone();
        let visual = state.visual.clone();
        let target_width = state.target_width;
        let target_height = state.target_height;
        let gif_filter = state.gif_filter;
        let frame_count = state.window_size;
        let truncated = state.truncated;
        crate::async_runtime::spawn_blocking_or_thread("gif-window-prefetch", move || {
            if let Ok(frames) = Self::decode_gif_disposal_range_with_visual(
                &path,
                target_width,
                target_height,
                gif_filter,
                start,
                frame_count,
                truncated,
                &visual,
            ) {
                // A dropped receiver (user seeked elsewhere or navigated away) ends the job.
                let _ = tx.send((start, frames));
            }
        });
        state.prefetch_rx = Some(rx);
        state.prefetch_start = Some(start);
    }

    /// The prefetched window covering `target`, if one is ready. When the background decode
    /// for a covering window is still in flight, wait for that worker instead of starting a
    /// second, synchronous decode of the same range on this thread.
    fn take_gif_prefetched_window(
        state: &mut GifWindowState,
        target: usize,
    ) -> Option<(usize, Vec<ImageFrame>)> {
        Self::poll_gif_window_prefetch(state);
        if let Some((start, frames)) = state.prefetched.as_ref() {
            if *start <= target && target < start.saturating_add(frames.len()) {
                return state.prefetched.take();
            }
        }
        if state.prefetch_start.is_some_and(|start| start <= target) {
            if let Some(rx) = state.prefetch_rx.take() {
                state.prefetch_start = None;
                if let Ok((start, frames)) = rx.recv() {
                    if start <= target && target < start.saturating_add(frames.len()) {
                        return Some((start, frames));
                    }
                }
            }
        }
        None
    }

    /// Get current position as a fraction (0.0 to 1.0) based on frame index
    pub fn position_fraction(&self) -> f64 {
        if self.frame_count() <= 1 {
            return 0.0;
        }

        // Calculate position based on cumulative time of frames before current
        let total_duration = self.total_duration_ms() as f64;
        if total_duration <= 0.0 {
            return self.current_frame_index() as f64 / (self.frame_count() - 1) as f64;
        }

        let mut cumulative_time: f64 = 0.0;
        let current = self.current_frame_index();
        match &self.animation_storage {
            AnimationStorage::FullyDecoded => {
                for i in 0..current {
                    cumulative_time += self.frames[i].delay_ms as f64;
                }
            }
            AnimationStorage::GifWindow(state) => {
                for i in 0..current {
                    cumulative_time += state.frame_delays_ms[i] as f64;
                }
            }
        }
        cumulative_time / total_duration
    }

    pub fn current_delay_ms(&self) -> u32 {
        match &self.animation_storage {
            AnimationStorage::FullyDecoded => self
                .frames
                .get(self.current_frame)
                .map(|frame| frame.delay_ms)
                .unwrap_or(100),
            AnimationStorage::GifWindow(state) => state
                .frame_delays_ms
                .get(state.global_frame)
                .copied()
                .unwrap_or(100),
        }
    }

    pub fn reset_animation_to_first_frame(&mut self) {
        self.set_frame(0);
    }

    pub fn trim_streamed_frames_to_first(&mut self) {
        if self.frames.len() > 1 {
            self.frames.truncate(1);
            self.current_frame = 0;
        }

        if let AnimationStorage::GifWindow(state) = &mut self.animation_storage {
            state.window_start = 0;
            state.global_frame = 0;
            state.prefetched = None;
            state.prefetch_rx = None;
            state.prefetch_start = None;
        }
    }

    /// Update animation frame if needed, returns true if frame changed
    pub fn update_animation(&mut self) -> bool {
        if !self.is_animated() {
            return false;
        }

        let current_delay = Duration::from_millis(self.current_delay_ms() as u64);
        if self.last_frame_time.elapsed() >= current_delay {
            let next = (self.current_frame_index() + 1) % self.frame_count();
            self.set_frame(next);
            true
        } else {
            false
        }
    }

    /// Get the current frame
    pub fn current_frame_data(&self) -> &ImageFrame {
        &self.frames[self.current_frame]
    }
}
