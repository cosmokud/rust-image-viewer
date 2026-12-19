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
    /// Generation of the newest position-affecting command (seek, restart, track switch,
    /// close). Bumped when the command is enqueued so an in-flight decode-through seek
    /// aborts immediately instead of finishing into the newer command.
    pub(crate) seek_generation: AtomicU64,
    /// End-of-stream seen on the bus, shared with the control thread's decode-through
    /// seek wait so it can stop waiting without draining the bus.
    pub(crate) eos_seen: AtomicBool,
    /// A decode-through seek paused a playing pipeline and intended to resume it. A track
    /// switch or plain seek that supersedes the seek restores `Playing` while this holds;
    /// explicit state changes clear it so an explicit `Pause` still wins.
    pub(crate) pending_resume_after_seek: AtomicBool,
    /// Whether the sink-bin ghost pads carry the decode-through probe that enforces
    /// [`SeekDecodeGate`]. Off for test pipelines without a real video sink bin.
    pub(crate) seek_decode_gate_attached: bool,
    /// Downstream-only decode-through seek gate, read by the sink-bin ghost pad probes.
    pub(crate) seek_decode_gate: Mutex<SeekDecodeGate>,
}

/// Downstream-only decode-through seek gate, protected by a tiny mutex on [`VideoState`].
///
/// While armed, the sink-bin ghost pad probes rewrite the first segment event so the target
/// time becomes the segment start, then drop pre-target video/audio buffers until the first
/// buffer at (video) or spanning (audio) the target. Both flags disarm as soon as the target
/// buffer passes, so the probes pass through for the rest of the seek.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SeekDecodeGate {
    pub(crate) active: bool,
    pub(crate) generation: u64,
    /// Seek target in stream time (what the user asked for).
    pub(crate) target_ns: u64,
    /// Per-stream target converted to the segment's own position coordinate (raw buffer PTS
    /// space); demuxers with a start/time offset (MP4 B-frame/elst shifts) need this.
    pub(crate) video_target_pos_ns: u64,
    pub(crate) audio_target_pos_ns: u64,
    pub(crate) video_drop_active: bool,
    pub(crate) audio_drop_active: bool,
    pub(crate) video_seg_rewritten: bool,
    pub(crate) audio_seg_rewritten: bool,
}

impl SeekDecodeGate {
    /// Arm for one seek generation: both streams must rewrite their next segment and drop
    /// buffers before the target.
    pub(crate) fn arm(&mut self, generation: u64, target_ns: u64) {
        self.active = true;
        self.generation = generation;
        self.target_ns = target_ns;
        self.video_target_pos_ns = target_ns;
        self.audio_target_pos_ns = target_ns;
        self.video_drop_active = true;
        self.audio_drop_active = true;
        self.video_seg_rewritten = false;
        self.audio_seg_rewritten = false;
    }

    pub(crate) fn disarm(&mut self) {
        self.active = false;
    }

    /// Disarm only when the gate still belongs to `generation`: a stale seek must never wipe
    /// a newer seek's freshly armed gate.
    pub(crate) fn disarm_if_generation(&mut self, generation: u64) {
        if self.generation == generation {
            self.active = false;
        }
    }

    /// Whether the video probe has seen the segment and passed a buffer at/after the target.
    /// The seek wait requires this before treating a `Paused` state as a real preroll: a
    /// paused pipeline reports `VoidPending` for a few milliseconds after a flush seek starts.
    pub(crate) fn video_target_seen(&self) -> bool {
        self.video_seg_rewritten && !self.video_drop_active
    }

    /// Decide one buffer for the active decode-through gate; `true` means drop it. The first
    /// kept video buffer at/after the target disarms video drops, and the first kept audio
    /// buffer (including the one spanning the target) disarms audio drops.
    pub(crate) fn drop_buffer(
        &mut self,
        is_video: bool,
        pts_ns: Option<u64>,
        duration_ns: Option<u64>,
    ) -> bool {
        let target_ns = if is_video {
            self.video_target_pos_ns
        } else {
            self.audio_target_pos_ns
        };
        if is_video {
            if !self.video_drop_active {
                return false;
            }
            if should_drop_video_buffer(pts_ns, target_ns) {
                return true;
            }
            if pts_ns.is_some_and(|pts| pts >= target_ns) {
                self.video_drop_active = false;
            }
            false
        } else {
            if !self.audio_drop_active {
                return false;
            }
            if should_drop_audio_buffer(pts_ns, duration_ns, target_ns) {
                return true;
            }
            self.audio_drop_active = false;
            false
        }
    }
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

    /// Advance the shared seek generation and return its new value.
    pub(crate) fn next_seek_generation(&self) -> u64 {
        self.seek_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    pub(crate) fn seek_generation(&self) -> u64 {
        self.seek_generation.load(Ordering::Acquire)
    }

    /// Arm the downstream decode-through gate for one seek generation.
    pub(crate) fn arm_seek_decode_gate(&self, generation: u64, target_ns: u64) {
        self.seek_decode_gate.lock().arm(generation, target_ns);
    }

    /// Disarm the gate unconditionally: plain seeks, restarts, track switches and close.
    pub(crate) fn disarm_seek_decode_gate(&self) {
        self.seek_decode_gate.lock().disarm();
    }

    /// Disarm only the generation that still owns the gate.
    pub(crate) fn disarm_seek_decode_gate_if_generation(&self, generation: u64) {
        self.seek_decode_gate
            .lock()
            .disarm_if_generation(generation);
    }

    /// Clear the shared EOS flag (seek/restart mirror of `VideoPlayer::eos_seen`).
    pub(crate) fn clear_eos_seen(&self) {
        self.eos_seen.store(false, Ordering::Release);
    }

    /// Record that the bus delivered EOS while a decode-through seek is waiting.
    pub(crate) fn note_eos_seen(&self) {
        self.eos_seen.store(true, Ordering::Release);
    }

    /// Whether a decode-through seek paused a playing pipeline that still needs resuming.
    pub(crate) fn has_pending_resume_after_seek(&self) -> bool {
        self.pending_resume_after_seek.load(Ordering::Acquire)
    }

    /// Record whether an in-flight/superseded decode-through seek owes playback a resume.
    pub(crate) fn set_pending_resume_after_seek(&self, pending: bool) {
        self.pending_resume_after_seek
            .store(pending, Ordering::Release);
    }

    /// Drop any pending resume (explicit state change, pause, or completed resume).
    pub(crate) fn clear_pending_resume_after_seek(&self) {
        self.set_pending_resume_after_seek(false);
    }
}

/// Clamp a decode-through target to a segment's stop so a past-EOF target never rewrites a
/// segment into `start > stop` (which would make every running-time query invalid).
pub(crate) fn effective_seek_target_ns(target_ns: u64, stop_ns: Option<u64>) -> u64 {
    stop_ns.map_or(target_ns, |stop| target_ns.min(stop))
}

/// Convert a seek target in stream time to the segment's own position coordinate (raw buffer
/// PTS space), clamped to non-negative values and to `stop` when the segment has one.
///
/// A segment carries `start` (position time where the segment starts) separately from `time`
/// (stream time at that start), so a demuxer that shifts timestamps — MP4 B-frame offsets /
/// edit-list shifts make qtdemux emit `start > time` — maps `position = stream + (start -
/// time)`. Segments with `start == time` (e.g. Matroska) map identity.
pub(crate) fn segment_position_target_ns(
    segment: &gst::FormattedSegment<gst::ClockTime>,
    stream_target_ns: u64,
) -> u64 {
    let start_ns = segment.start().map(|time| time.nseconds()).unwrap_or(0) as i128;
    let time_ns = segment.time().map(|time| time.nseconds()).unwrap_or(0) as i128;
    let offset = start_ns - time_ns;
    let mut position = (stream_target_ns as i128 + offset).max(0) as u64;
    if let Some(stop_ns) = segment.stop().map(|time| time.nseconds()) {
        position = position.min(stop_ns);
    }
    position
}

/// Rewrite a time-formatted segment so the decode-through target becomes its start.
///
/// Returns `None` when the (clamped) target is already at or before the segment start, i.e.
/// there is nothing to skip ahead past. The rewritten segment keeps `base`, `stop`, `offset`,
/// `rate`, `flags` and `position`; callers preserve the event's seqnum when rebuilding it.
pub(crate) fn rewrite_segment_for_target(
    segment: &gst::FormattedSegment<gst::ClockTime>,
    target_ns: u64,
) -> Option<gst::FormattedSegment<gst::ClockTime>> {
    let start_ns = segment.start().map(|time| time.nseconds()).unwrap_or(0);
    let stop_ns = segment.stop().map(|time| time.nseconds());
    let effective = effective_seek_target_ns(target_ns, stop_ns);
    if effective <= start_ns {
        return None;
    }
    let delta = effective.saturating_sub(start_ns);
    let time_ns = segment.time().map(|time| time.nseconds()).unwrap_or(0);
    let mut rewritten = segment.clone();
    rewritten.set_start(gst::ClockTime::from_nseconds(effective));
    rewritten.set_time(gst::ClockTime::from_nseconds(time_ns.saturating_add(delta)));
    Some(rewritten)
}

/// Whether a video buffer lies before the decode-through target and must be dropped.
pub(crate) fn should_drop_video_buffer(pts_ns: Option<u64>, target_ns: u64) -> bool {
    pts_ns.is_some_and(|pts| pts < target_ns)
}

/// Whether an audio buffer ends at or before the decode-through target and must be dropped.
///
/// A buffer spanning the target (`pts < target <= pts + duration`) is kept so `audioresample`
/// trims it cleanly and the audio sink starts at the exact target. A buffer without a
/// duration falls back to comparing its PTS.
pub(crate) fn should_drop_audio_buffer(
    pts_ns: Option<u64>,
    duration_ns: Option<u64>,
    target_ns: u64,
) -> bool {
    let Some(pts) = pts_ns else {
        return false;
    };
    match duration_ns {
        Some(duration) => pts.saturating_add(duration) <= target_ns,
        None => pts < target_ns,
    }
}

/// Downstream pad probe handler for the sink-bin ghost pads during a decode-through seek.
///
/// `EVENT_DOWNSTREAM`: rewrite the first time-formatted segment event so its start (and the
/// matching `time`) align with the gate target, preserving the event's seqnum.
/// `BUFFER`: drop pre-target buffers for each stream until its first target buffer passes.
/// `GAP`/`EOS` and every other event pass through untouched.
pub(crate) fn handle_seek_decode_probe(
    state: &VideoState,
    is_video: bool,
    info: &mut gst::PadProbeInfo,
) -> gst::PadProbeReturn {
    if info.mask.contains(gst::PadProbeType::EVENT_DOWNSTREAM) {
        handle_seek_decode_event(state, is_video, info);
    }
    if info.mask.contains(gst::PadProbeType::BUFFER) {
        return handle_seek_decode_buffer(state, is_video, info);
    }
    gst::PadProbeReturn::Ok
}

/// Attach the decode-through gate probe to one sink-bin ghost pad.
pub(crate) fn attach_seek_decode_probe(pad: &gst::Pad, state: Arc<VideoState>, is_video: bool) {
    let _ = pad.add_probe(
        gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
        move |_pad, info| handle_seek_decode_probe(&state, is_video, info),
    );
}

/// Rewrite the segment of a downstream event so `target_ns` becomes its start, preserving
/// the event's seqnum. `None` when the event is not a time segment or needs no rewrite.
pub(crate) fn rewrite_segment_event_for_target(
    event: &gst::Event,
    target_ns: u64,
) -> Option<gst::Event> {
    let seqnum = event.seqnum();
    let gst::EventView::Segment(segment_event) = event.view() else {
        return None;
    };
    let segment = segment_event.segment().downcast_ref::<gst::ClockTime>()?;
    let rewritten = rewrite_segment_for_target(segment, target_ns)?;
    Some(
        gst::event::Segment::builder(&rewritten)
            .seqnum(seqnum)
            .build(),
    )
}

fn handle_seek_decode_event(state: &VideoState, is_video: bool, info: &mut gst::PadProbeInfo) {
    let Some(event) = info.event() else {
        return;
    };
    let mut gate = state.seek_decode_gate.lock();
    if !gate.active {
        return;
    }
    let mut saw_eos = false;
    let replacement = match event.view() {
        gst::EventView::Segment(segment_event) => {
            let already_rewritten = if is_video {
                gate.video_seg_rewritten
            } else {
                gate.audio_seg_rewritten
            };
            if already_rewritten {
                None
            } else {
                // The target arrives in stream time; each stream's segment carries its own
                // start/time offset, so convert once here for this stream's rewrite and drops.
                let stream_target_ns = gate.target_ns;
                let position_target_ns = segment_event
                    .segment()
                    .downcast_ref::<gst::ClockTime>()
                    .map(|segment| segment_position_target_ns(segment, stream_target_ns))
                    .unwrap_or(stream_target_ns);
                if is_video {
                    gate.video_target_pos_ns = position_target_ns;
                } else {
                    gate.audio_target_pos_ns = position_target_ns;
                }
                let rewritten = rewrite_segment_event_for_target(event, position_target_ns);
                if is_video {
                    gate.video_seg_rewritten = true;
                } else {
                    gate.audio_seg_rewritten = true;
                }
                rewritten
            }
        }
        gst::EventView::Eos(_) => {
            // EOS passes through untouched, but the seek wait must know a stream ended
            // before a target buffer arrived (a past-EOF seek drops everything up to EOS).
            saw_eos = true;
            None
        }
        // GAP and every other event pass through untouched.
        _ => None,
    };
    drop(gate);
    if saw_eos {
        state.note_eos_seen();
    }
    if let Some(new_event) = replacement {
        if let Some(slot) = info.event_mut() {
            *slot = new_event;
        }
    }
}

fn handle_seek_decode_buffer(
    state: &VideoState,
    is_video: bool,
    info: &mut gst::PadProbeInfo,
) -> gst::PadProbeReturn {
    let Some(buffer) = info.buffer() else {
        return gst::PadProbeReturn::Ok;
    };
    let pts_ns = buffer.pts().map(|time| time.nseconds());
    let duration_ns = buffer.duration().map(|time| time.nseconds());
    let mut gate = state.seek_decode_gate.lock();
    if !gate.active {
        return gst::PadProbeReturn::Ok;
    }
    let seg_rewritten = if is_video {
        gate.video_seg_rewritten
    } else {
        gate.audio_seg_rewritten
    };
    if !seg_rewritten {
        // Buffers before this generation's segment belong to the old streaming cycle; the
        // flushing seek discards them downstream before the new segment arrives.
        return gst::PadProbeReturn::Ok;
    }
    let drop_active = if is_video {
        gate.video_drop_active
    } else {
        gate.audio_drop_active
    };
    if !drop_active {
        return gst::PadProbeReturn::Ok;
    }
    if gate.drop_buffer(is_video, pts_ns, duration_ns) {
        return gst::PadProbeReturn::Drop;
    }
    gst::PadProbeReturn::Ok
}
