//! Seeking: flags, preroll, prime-after-seek and mode selection.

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

impl VideoPlayer {
    pub(crate) fn seek_flags_for_mode(mode: VideoSeekMode) -> gst::SeekFlags {
        match mode {
            VideoSeekMode::Accurate => gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            VideoSeekMode::Keyframe => {
                gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_BEFORE
            }
        }
    }

    pub(crate) fn seek_preroll_timeout(mode: VideoSeekMode) -> Duration {
        match mode {
            VideoSeekMode::Accurate => Duration::from_millis(ACCURATE_SEEK_PREROLL_TIMEOUT_MS),
            VideoSeekMode::Keyframe => Duration::from_millis(KEYFRAME_SEEK_PREROLL_TIMEOUT_MS),
        }
    }

    pub(crate) fn duration_to_clock_time(duration: Duration) -> gst::ClockTime {
        gst::ClockTime::from_nseconds(duration.as_nanos().min(u64::MAX as u128) as u64)
    }

    pub(crate) fn prime_post_seek_frame(&self, mode: VideoSeekMode) {
        if self.is_playing {
            return;
        }
        prime_post_seek_frame_parts(&self.pipeline, &self.video_sink, self.state.as_ref(), mode);
    }

    pub(crate) fn seek_to_clock_time(
        &mut self,
        target: gst::ClockTime,
        mode: VideoSeekMode,
    ) -> Result<(), String> {
        // Remember the target before either path runs: position queries answer
        // 0/nothing while the seek flushes and prerolls (see `seek_target`).
        if target.nseconds() != u64::MAX {
            self.seek_target.set(Some((
                Duration::from_nanos(target.nseconds()),
                Instant::now(),
            )));
        }
        // The UI thread only enqueues: a seek on a wedged pipeline would freeze the drawing
        // frame for the whole `SEEK_TIMEOUT`. The control thread runs it, closes the seek
        // window it opens here, and primes a paused pipeline's frame afterwards.
        if on_ui_thread() && self.control_queue.is_some() {
            if self.is_wedged() {
                return Err(WEDGED_PIPELINE_ERROR.to_string());
            }
            self.state.clear_frames();
            self.last_position.set(None);
            self.last_frame_pts = None;
            self.eos_seen = false;
            self.last_frame_at.set(None);
            self.play_started_at.set(Some(Instant::now()));
            let command = ControlCommand::Seek {
                target,
                mode,
                paused: !self.is_playing,
            };
            let sent = self
                .control_queue
                .as_ref()
                .is_some_and(|queue| queue.send(command));
            if !sent {
                // The control thread is gone (the player is being torn down).
                return Err("The video control thread is gone".to_string());
            }
            return Ok(());
        }

        // Not on the UI thread (or no control queue): this seek runs here, so its window is a
        // matched pair around the blocking call, never a count a coalesced command could leak.
        self.state.begin_sync_seek();
        self.state.clear_frames();
        self.last_position.set(None);
        self.last_frame_pts = None;
        self.eos_seen = false;
        self.last_frame_at.set(None);

        // FIX: Wait for the pipeline to finish any pending state changes
        // (like reaching PAUSED on initial load) before seeking.
        // If it's already playing/paused, this returns instantly so scrubbing stays smooth!
        let _ = self.pipeline.state(gst::ClockTime::from_mseconds(500));

        let pipeline = self.pipeline.clone();
        let seek_result = run_gst_with_timeout("seek", SEEK_TIMEOUT, move || {
            pipeline.seek_simple(Self::seek_flags_for_mode(mode), target)
        });
        let seek_result = match seek_result {
            Some(result) => result.map_err(|e| format!("Failed to seek: {}", e)),
            None => {
                self.state.mark_wedged();
                // The decoder that hung the seek would be autoplugged again on the reload:
                // demote the ones this pipeline uses so the retry actually decodes.
                demote_active_decoders(&self.pipeline);
                Err(
                    "Timed out while seeking: the video pipeline is unresponsive (a hardware \
                     decoder hang)."
                        .to_string(),
                )
            }
        };

        self.state.end_sync_seek();

        if seek_result.is_ok() {
            self.prime_post_seek_frame(mode);
        }

        seek_result
    }

    /// Seek to a position (0.0 to 1.0) using the provided mode.
    pub fn seek_with_mode(&mut self, position: f64, mode: VideoSeekMode) -> Result<(), String> {
        let position = position.clamp(0.0, 1.0);

        if let Some(duration) = self.duration {
            let seek_pos = Duration::from_secs_f64(duration.as_secs_f64() * position);
            let seek_pos_ns = seek_pos.as_nanos() as i64;

            self.seek_to_clock_time(gst::ClockTime::from_nseconds(seek_pos_ns as u64), mode)?;
        }

        Ok(())
    }

    /// Seek to a specific time in seconds using the provided mode.
    pub fn seek_to_time_with_mode(
        &mut self,
        seconds: f64,
        mode: VideoSeekMode,
    ) -> Result<(), String> {
        let seek_pos_ns = (seconds * 1_000_000_000.0) as u64;

        self.seek_to_clock_time(gst::ClockTime::from_nseconds(seek_pos_ns), mode)?;

        Ok(())
    }

    /// Get current playback position in seconds
    pub fn position(&self) -> Option<Duration> {
        const QUERY_MIN_INTERVAL: Duration = Duration::from_millis(100);

        let now = Instant::now();
        let result = if let Some((queried_at, cached)) = self.last_position.get() {
            if now.duration_since(queried_at) < QUERY_MIN_INTERVAL {
                cached
            } else if !self.pipeline_reads_allowed() {
                // A wedged pipeline, an in-flight seek or track switch, or one queued on the
                // control thread: never spawn a (250ms, possibly leaking) query thread into
                // `playbin`. Serve the last known position instead.
                self.last_position
                    .get()
                    .and_then(|(_, cached)| cached)
                    .or(self.last_frame_pts)
            } else {
                self.query_position_now(now)
            }
        } else if !self.pipeline_reads_allowed() {
            self.last_position
                .get()
                .and_then(|(_, cached)| cached)
                .or(self.last_frame_pts)
        } else {
            self.query_position_now(now)
        };
        self.seek_corrected_position(result)
    }

    fn query_position_now(&self, now: Instant) -> Option<Duration> {
        let pipeline = self.pipeline.clone();
        // `None` here means the query timed out (helper thread abandoned), NOT that the
        // pipeline reported no position — those come back as `Some(None)`.
        let query_result = run_gst_with_timeout("query-position", QUERY_TIMEOUT, move || {
            pipeline
                .query_position::<gst::ClockTime>()
                .map(|pos| Duration::from_nanos(pos.nseconds()))
        });
        if query_result.is_none() {
            // Query timed out: the pipeline is wedged. Stop spawning helper threads.
            self.state.mark_wedged();
        }
        let result = query_result.flatten();
        self.last_position.set(Some((now, result)));
        result
    }

    /// While a seek is still flushing/prerolling, the pipeline reports 0 or nothing;
    /// serve the seek target instead so positions (seekbar thumb, time label) hold
    /// at the committed spot. The target clears once a real query lands within a
    /// second of it (keyframe seeks may land earlier — those keep showing the
    /// target until the age bound) or after 2.5 s, whichever comes first.
    fn seek_corrected_position(&self, queried: Option<Duration>) -> Option<Duration> {
        let Some((target, sent_at)) = self.seek_target.get() else {
            return queried;
        };
        let landed =
            queried.is_some_and(|pos| (pos.as_secs_f64() - target.as_secs_f64()).abs() <= 1.0);
        if landed || sent_at.elapsed() > Duration::from_millis(2500) {
            self.seek_target.set(None);
            return queried;
        }
        Some(target)
    }
}

/// Prime the frame at the post-seek position into `state` for a paused pipeline, given the
/// pipeline parts instead of a whole player (the control thread owns the seek there).
pub(crate) fn prime_post_seek_frame_parts(
    pipeline: &gst::Pipeline,
    video_sink: &gst_app::AppSink,
    state: &VideoState,
    mode: VideoSeekMode,
) {
    let timeout = VideoPlayer::seek_preroll_timeout(mode);
    let timeout_clock_time = VideoPlayer::duration_to_clock_time(timeout);

    // A flushing seek completes asynchronously. Wait for the paused pipeline to preroll
    // before pulling the frame that should be visible at the target timestamp.
    let _ = pipeline.state(timeout_clock_time);

    if let Some(sample) = video_sink.try_pull_preroll(timeout_clock_time) {
        state.clear_frames();
        process_video_sample(sample, state);
        state.note_seek_frame_primed();
        return;
    }

    if let Some(sample) = video_sink.try_pull_preroll(gst::ClockTime::ZERO) {
        state.clear_frames();
        process_video_sample(sample, state);
        state.note_seek_frame_primed();
    }
}
