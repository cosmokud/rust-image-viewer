//! The stream/shared state the bus and appsink callbacks write into.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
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

/// Shared state between GStreamer callbacks and the main application
pub(crate) struct VideoState {
    // Adaptive bounded queue keeps freshest frames and avoids hard-coding one depth.
    pub(crate) frame_queue: Mutex<VecDeque<VideoFrame>>,
    pub(crate) frame_queue_capacity: AtomicUsize,
    pub(crate) buffer_pool: ArrayQueue<BytesMut>,
    pub(crate) video_width: AtomicU32,
    pub(crate) video_height: AtomicU32,
    /// The pipeline stopped answering: a blocking GStreamer call timed out. The control thread
    /// sets this the instant it happens, so every reader sees it immediately.
    pub(crate) wedged: AtomicBool,
    /// Synchronous seeks in flight (`seek_to_clock_time` off the UI thread). A counter, and
    /// only ever changed in matched pairs: coalescing is what leaked the old counter, so a
    /// coalesced control-thread seek no longer touches it.
    pub(crate) sync_seek_in_progress: AtomicUsize,
    /// A seek-like command (`Seek`/`Restart`) is running on the control thread.
    pub(crate) control_seek_active: AtomicBool,
    /// A track switch (`SetSubtitle`/`SetAudio`) is running on the control thread.
    pub(crate) control_track_switch_active: AtomicBool,
    /// A seek-like command is still queued. Written under the control queue lock, read here.
    pub(crate) queued_seek: AtomicBool,
    /// A track switch is still queued. Written under the control queue lock, read here.
    pub(crate) queued_track_switch: AtomicBool,
    /// A paused seek primed a frame into the queue: the UI repaints once to show it, even if
    /// the seek finished between its frame poll and its repaint scheduling.
    pub(crate) seek_frame_primed: AtomicBool,
    // -1 unknown, 0 full-range (no expand), 1 limited-range (expand)
    pub(crate) needs_range_expand: AtomicI8,
    /// Samples the appsink callbacks accepted; `--probe-video` reads it over a fixed window.
    pub(crate) samples: AtomicU64,
    /// Cached D3D11 fence for flushing/waiting before D3D12 reads a shared NT handle.
    pub(crate) d3d11_sync_fence: Mutex<Option<D3D11SyncFence>>,
    /// Video keyframe timestamps (ns, stream time) from the container's index (Matroska
    /// Cues or MP4 `stss`), when the file carries one. Empty for containers without an
    /// index; those snap to the preceding keyframe in the demuxer instead.
    pub(crate) seek_keyframes_ns: Arc<Vec<u64>>,
}

pub(crate) const RANGE_EXPAND_UNKNOWN: i8 = -1;

pub(crate) const RANGE_EXPAND_FALSE: i8 = 0;

pub(crate) const RANGE_EXPAND_TRUE: i8 = 1;

pub(crate) const DEFAULT_FRAME_QUEUE_CAPACITY: usize = 4;

pub(crate) const MAX_FRAME_QUEUE_CAPACITY: usize = 6;

pub(crate) const FRAME_BUFFER_POOL_CAPACITY: usize = 16;

pub(crate) const PLAY_FLAG_AUDIO: u64 = 1 << 1;

pub(crate) const PLAY_FLAG_TEXT: u64 = 1 << 2;

pub(crate) const PLAY_FLAG_DOWNLOAD: u64 = 1 << 7;

pub(crate) const PLAY_FLAG_BUFFERING: u64 = 1 << 8;

pub(crate) const LOCAL_FILE_BUFFER_DURATION_NS: i64 = 10_000_000_000;

pub(crate) const LOCAL_FILE_BUFFER_SIZE_BYTES: i32 = 50 * 1024 * 1024;

pub(crate) const LOCAL_FILE_RING_BUFFER_MAX_SIZE_BYTES: u64 = 96 * 1024 * 1024;

pub(crate) const LOCAL_FILE_SOURCE_BLOCK_SIZE_BYTES: i32 = 256 * 1024;

pub(crate) const APPSINK_MAX_BUFFERS: u32 = 3;

pub(crate) const KEYFRAME_SEEK_PREROLL_TIMEOUT_MS: u64 = 20;

pub(crate) const ACCURATE_SEEK_PREROLL_TIMEOUT_MS: u64 = 75;

// Bounds for blocking GStreamer calls. A wedged decoder (e.g. d3d12av1dec with a
// driver-side hang) can make `gst_element_set_state`/`gst_element_seek`/queries
// block forever, which would permanently freeze the media-load worker thread and
// make file navigation appear dead while the UI stays responsive. Every blocking
// call therefore runs on a helper thread with a hard timeout.
pub(crate) const STATE_CHANGE_TIMEOUT: Duration = Duration::from_secs(5);

/// Any blocking GStreamer call this long on the UI thread is a freeze worth a diag line.
pub(crate) const UI_BLOCKING_WARN_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) static UI_THREAD: std::sync::OnceLock<std::thread::ThreadId> =
    std::sync::OnceLock::new();

/// Called once from `main` so a synchronous state change on the frame path can be detected.
pub fn mark_ui_thread() {
    let _ = UI_THREAD.set(std::thread::current().id());
}

pub(crate) fn on_ui_thread() -> bool {
    UI_THREAD.get() == Some(&std::thread::current().id())
}

pub(crate) const SEEK_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) const QUERY_TIMEOUT: Duration = Duration::from_millis(250);

/// Bounded queue for control-thread results drained once per frame. A wedged decoder used to hold
/// the frame for the full 3-5 s timeout; now the UI thread only enqueues and polls.
pub(crate) const CONTROL_QUEUE_CAPACITY: usize = 8;

// Stall detection: a playing pipeline that delivers no frame for this long is almost
// certainly a wedged hardware decoder (a freeze, not a slow start). Detecting it early
// lets us demote the broken decoder BEFORE the user navigates, so the next file
// loads without a state-change timeout delay.
pub(crate) const STALL_DETECTION_NO_FRAME_TIMEOUT: Duration = Duration::from_secs(3);

// Grace period after play() begins before stall detection kicks in, to avoid flagging
// legitimate startup/buffering transients.
pub(crate) const STALL_DETECTION_START_GRACE: Duration = Duration::from_secs(3);

pub(crate) const SUBTITLE_FONT_DESC_FALLBACK_CJK: &str =
    "Noto Sans CJK JP, Noto Sans CJK SC, Noto Sans CJK KR, Microsoft YaHei, Meiryo, Malgun Gothic, Sans";

pub(crate) const SUBTITLE_FONT_DESC_FALLBACK_ARABIC: &str =
    "Noto Naskh Arabic, Noto Sans Arabic, Amiri, Scheherazade New, Tahoma, Arial, Sans";

pub(crate) const SUBTITLE_FONT_DESC_FALLBACK_HEBREW: &str =
    "Noto Sans Hebrew, Noto Serif Hebrew, Rubik, Arial Hebrew, Arial, Sans";

pub(crate) const SUBTITLE_FONT_DESC_FALLBACK_THAI: &str =
    "Noto Sans Thai, Noto Serif Thai, Leelawadee UI, Leelawadee, Tahoma, Sans";

pub(crate) const SUBTITLE_FONT_DESC_FALLBACK_VIETNAMESE: &str =
    "Noto Sans, Be Vietnam Pro, Arial, Tahoma, Segoe UI, Sans";

impl VideoState {
    pub(crate) fn adaptive_capacity_for_dims(width: u32, height: u32) -> usize {
        let pixels = (width as u64).saturating_mul(height as u64);

        if pixels >= (3840u64 * 2160u64) {
            2
        } else if pixels >= (2560u64 * 1440u64) {
            3
        } else if pixels >= (1920u64 * 1080u64) {
            4
        } else {
            5
        }
    }

    pub(crate) fn update_queue_capacity(&self, width: u32, height: u32) {
        let target = Self::adaptive_capacity_for_dims(width, height)
            .clamp(2, MAX_FRAME_QUEUE_CAPACITY.max(2));
        let previous = self.frame_queue_capacity.swap(target, Ordering::Release);
        if previous == target {
            return;
        }

        let mut queue = self.frame_queue.lock();
        while queue.len() > target {
            if let Some(stale) = queue.pop_front() {
                self.recycle_buffer(stale.pixels);
            }
        }
    }

    pub(crate) fn take_buffer(&self, len: usize) -> BytesMut {
        let mut buffer = self
            .buffer_pool
            .pop()
            .unwrap_or_else(|| BytesMut::with_capacity(len.max(1)));
        buffer.clear();
        if buffer.capacity() < len {
            buffer.reserve(len - buffer.capacity());
        }
        buffer
    }

    pub(crate) fn recycle_buffer(&self, bytes: Bytes) {
        if bytes.is_empty() {
            return;
        }
        if let Ok(mut reusable) = bytes.try_into_mut() {
            reusable.clear();
            let _ = self.buffer_pool.push(reusable);
        }
    }

    pub(crate) fn push_frame(&self, frame: VideoFrame) {
        let target = self.frame_queue_capacity.load(Ordering::Acquire).max(2);

        let mut queue = self.frame_queue.lock();
        while queue.len() >= target {
            if let Some(stale) = queue.pop_front() {
                self.recycle_buffer(stale.pixels);
            }
        }
        queue.push_back(frame);
    }

    pub(crate) fn pop_latest_frame(&self) -> Option<VideoFrame> {
        let mut queue = self.frame_queue.lock();
        while queue.len() > 1 {
            if let Some(stale) = queue.pop_front() {
                self.recycle_buffer(stale.pixels);
            }
        }
        queue.pop_front()
    }

    pub(crate) fn clear_frames(&self) {
        let mut queue = self.frame_queue.lock();
        while let Some(stale) = queue.pop_front() {
            self.recycle_buffer(stale.pixels);
        }
    }

    pub(crate) fn begin_sync_seek(&self) {
        self.sync_seek_in_progress.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn end_sync_seek(&self) {
        // Saturating, so a seek that ended without one (or a timed-out one) cannot wrap the
        // counter around to `usize::MAX` and hide every later seek.
        let mut active = self.sync_seek_in_progress.load(Ordering::Relaxed);
        while active > 0 {
            match self.sync_seek_in_progress.compare_exchange_weak(
                active,
                active - 1,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(current) => active = current,
            }
        }
    }

    /// Set by the control thread when it starts or finishes a seek-like command.
    pub(crate) fn set_control_seek_active(&self, active: bool) {
        self.control_seek_active.store(active, Ordering::Release);
    }

    /// Set by the control thread when it starts or finishes a track switch.
    pub(crate) fn set_control_track_switch_active(&self, active: bool) {
        self.control_track_switch_active
            .store(active, Ordering::Release);
    }

    pub(crate) fn mark_wedged(&self) {
        self.wedged.store(true, Ordering::Release);
    }

    pub(crate) fn is_wedged(&self) -> bool {
        self.wedged.load(Ordering::Acquire)
    }

    pub(crate) fn note_seek_frame_primed(&self) {
        self.seek_frame_primed.store(true, Ordering::Release);
    }

    pub(crate) fn take_seek_frame_primed(&self) -> bool {
        self.seek_frame_primed.swap(false, Ordering::Acquire)
    }

    /// Whether a seek is in flight anywhere: synchronous, running, or still queued.
    pub(crate) fn seek_in_progress(&self) -> bool {
        self.sync_seek_in_progress.load(Ordering::Acquire) > 0
            || self.control_seek_active.load(Ordering::Acquire)
            || self.queued_seek.load(Ordering::Acquire)
    }

    pub(crate) fn track_switch_in_progress(&self) -> bool {
        self.control_track_switch_active.load(Ordering::Acquire)
            || self.queued_track_switch.load(Ordering::Acquire)
    }

    /// Whether the control thread has blocking work running or queued. The UI keeps polling
    /// (and repainting) while this holds, so a seek's primed frame or a fresh track list paints
    /// as soon as it is ready.
    pub(crate) fn has_active_control_work(&self) -> bool {
        self.seek_in_progress() || self.track_switch_in_progress()
    }
}
