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

/// How one queued seek is executed on the control thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeekExecution {
    /// Plain flushing seek with no downstream gate: audio-only files, keyframe drag
    /// previews, and pipelines without the sink-bin decode-through probe.
    Plain {
        flags: gst::SeekFlags,
        position: gst::ClockTime,
    },
    /// Downstream-only decode-through: pause, arm the gate at `target_ns`, seek to
    /// `position` (the preceding keyframe when the container has an index), wait for the
    /// paused target preroll; left PAUSED, the caller resumes if playback was active.
    DecodeThrough {
        flags: gst::SeekFlags,
        position: gst::ClockTime,
        target_ns: u64,
    },
}

/// Decide how a queued seek should run.
///
/// Audio-only (`!has_video`): `Plain` with `Accurate` flags at `target`, whatever the mode.
/// With an indexed preceding keyframe (`keyframes`, sorted ns): `Accurate` decodes through
/// from that keyframe; `Keyframe` is a `Plain` `Accurate` seek straight to it (never KEY_UNIT,
/// which snaps mid-GOP on open-GOP Matroska). Without an index: `Accurate` decodes through
/// with `Keyframe` flags (demuxer snap, e.g. AVI/TS/Cues-less MKV) at `target`; `Keyframe`
/// is the same snap as a `Plain` seek.
pub(crate) fn plan_control_seek(
    target: gst::ClockTime,
    mode: VideoSeekMode,
    has_video: bool,
    keyframes: &[u64],
) -> SeekExecution {
    if !has_video {
        return SeekExecution::Plain {
            flags: VideoPlayer::seek_flags_for_mode(VideoSeekMode::Accurate),
            position: target,
        };
    }
    let target_ns = target.nseconds();
    match preceding_keyframe_ns(keyframes, target_ns) {
        Some(keyframe_ns) => {
            if mode == VideoSeekMode::Keyframe {
                // The demuxer's KEY_UNIT snap starts mid-GOP on open-GOP Matroska (no
                // reference frame, DELTA_UNIT buffers), so indexed containers seek straight
                // to the preceding indexed keyframe instead.
                return SeekExecution::Plain {
                    flags: VideoPlayer::seek_flags_for_mode(VideoSeekMode::Accurate),
                    position: gst::ClockTime::from_nseconds(keyframe_ns),
                };
            }
            SeekExecution::DecodeThrough {
                flags: VideoPlayer::seek_flags_for_mode(VideoSeekMode::Accurate),
                position: gst::ClockTime::from_nseconds(keyframe_ns),
                target_ns,
            }
        }
        None => {
            if mode == VideoSeekMode::Keyframe {
                return SeekExecution::Plain {
                    flags: VideoPlayer::seek_flags_for_mode(VideoSeekMode::Keyframe),
                    position: target,
                };
            }
            SeekExecution::DecodeThrough {
                flags: VideoPlayer::seek_flags_for_mode(VideoSeekMode::Keyframe),
                position: target,
                target_ns,
            }
        }
    }
}

/// Decide how a seek that runs on the calling (off-UI) thread should run.
///
/// Decode-through needs both a video stream and the sink-bin probe (`gate_attached`, i.e.
/// [`VideoState::seek_decode_gate_attached`]) that enforces [`SeekDecodeGate`]; audio-only
/// files and probe-less pipelines keep the plain flushing seek.
pub(crate) fn plan_sync_seek(
    target: gst::ClockTime,
    mode: VideoSeekMode,
    audio_only: bool,
    gate_attached: bool,
    keyframes: &[u64],
) -> SeekExecution {
    plan_control_seek(target, mode, !audio_only && gate_attached, keyframes)
}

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

    /// Prime the post-seek frame into `state` for a paused player (playing gets sink frames).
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
        // Clamp a past-EOF target to the known duration so UI seeks to the end land at EOF
        // instead of arming the decode-through gate past the stream (`u64::MAX` = no position).
        let target = match self.duration {
            Some(duration) => {
                let max_ns = duration.as_nanos().min(u64::MAX as u128) as u64;
                if target.nseconds() != u64::MAX && target.nseconds() > max_ns {
                    gst::ClockTime::from_nseconds(max_ns)
                } else {
                    target
                }
            }
            None => target,
        };
        // Remember the target before either path runs: position queries answer
        // 0/nothing while the seek flushes and prerolls (see `seek_target`).
        if target.nseconds() != u64::MAX {
            self.seek_target.set(Some((
                Duration::from_nanos(target.nseconds()),
                Instant::now(),
            )));
        }
        // The UI thread only enqueues (sending opens the shared seek window): a seek on a
        // wedged pipeline would freeze the drawing frame for the whole `SEEK_TIMEOUT`. The
        // control thread runs it, closes the window, and primes a paused pipeline's frame.
        if on_ui_thread() && self.control_queue.is_some() {
            if self.is_wedged() {
                return Err(WEDGED_PIPELINE_ERROR.to_string());
            }
            self.state.clear_frames();
            self.last_position.set(None);
            self.last_frame_pts = None;
            self.eos_seen = false;
            self.state.clear_eos_seen();
            self.last_frame_at.set(None);
            self.play_started_at.set(Some(Instant::now()));
            let command = ControlCommand::Seek {
                target,
                mode,
                paused: !self.is_playing,
                has_video: !self.is_audio_only(),
                gen: 0,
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
        // Supersede any in-flight decode-through seek; take the generation this gate owns.
        let generation = self.state.next_seek_generation();
        self.state.disarm_seek_decode_gate();
        self.state.clear_frames();
        self.last_position.set(None);
        self.last_frame_pts = None;
        self.eos_seen = false;
        self.state.clear_eos_seen();
        self.last_frame_at.set(None);

        // Wait up to 500 ms for a pending async state change (e.g. the initial PAUSED preroll)
        // to settle before seeking; a pipeline already in a stable state returns at once, so
        // synchronous scrubbing stays smooth.
        let _ = self.pipeline.state(gst::ClockTime::from_mseconds(500));

        let plan = plan_sync_seek(
            target,
            mode,
            self.is_audio_only(),
            self.state.seek_decode_gate_attached,
            &self.state.seek_keyframes_ns,
        );
        let mut prime_after_seek = true;
        let seek_result = match plan {
            SeekExecution::DecodeThrough {
                flags,
                position,
                target_ns,
            } => {
                let report = execute_decode_through_seek(
                    &self.pipeline,
                    &self.state,
                    generation,
                    DecodeThroughRequest {
                        flags,
                        position,
                        target_ns,
                        should_play: self.is_playing,
                    },
                );
                match report.outcome {
                    DecodeThroughOutcome::Reached | DecodeThroughOutcome::Eos => {
                        if !self.is_playing {
                            Ok(())
                        } else {
                            match resume_pipeline_playing(&self.pipeline, &self.state) {
                                Ok(()) => Ok(()),
                                Err(StateChangeFailure::Failed(err)) => {
                                    Err(format!("Failed to resume playback: {}", err))
                                }
                                Err(StateChangeFailure::Wedged) => {
                                    Err("Timed out while resuming playback: the video pipeline is \
                                     unresponsive (a hardware decoder hang)."
                                        .to_string())
                                }
                            }
                        }
                    }
                    DecodeThroughOutcome::Superseded => {
                        prime_after_seek = false;
                        Ok(())
                    }
                    DecodeThroughOutcome::Wedged | DecodeThroughOutcome::TimedOut => {
                        self.state.mark_wedged();
                        // Demote this pipeline's decoders: the hung one would be autoplugged
                        // again on reload, so the retry must pick the software fallback.
                        demote_active_decoders(&self.pipeline);
                        Err(
                            "Timed out while seeking: the video pipeline is unresponsive (a \
                             hardware decoder hang)."
                                .to_string(),
                        )
                    }
                    DecodeThroughOutcome::Failed(err) => Err(format!("Failed to seek: {}", err)),
                }
            }
            SeekExecution::Plain { flags, position } => {
                let pipeline = self.pipeline.clone();
                let seek_result = run_gst_with_timeout("seek", SEEK_TIMEOUT, move || {
                    pipeline.seek_simple(flags, position)
                });
                match seek_result {
                    Some(result) => result.map_err(|e| format!("Failed to seek: {}", e)),
                    None => {
                        self.state.mark_wedged();
                        // Demote this pipeline's decoders: the hung one would be autoplugged
                        // again on reload, so the retry must pick the software fallback.
                        demote_active_decoders(&self.pipeline);
                        Err(
                            "Timed out while seeking: the video pipeline is unresponsive (a \
                             hardware decoder hang)."
                                .to_string(),
                        )
                    }
                }
            }
        };

        self.state.end_sync_seek();

        if seek_result.is_ok() && prime_after_seek {
            self.prime_post_seek_frame(mode);
        }

        seek_result
    }

    /// Seek to a position (0.0 to 1.0) using the provided mode; no-op without a known duration.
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

    /// Get the current playback position, TTL-cached and corrected for an in-flight seek.
    pub fn position(&self) -> Option<Duration> {
        const QUERY_MIN_INTERVAL: Duration = Duration::from_millis(100);

        let now = Instant::now();
        let result = if let Some((queried_at, cached)) = self.last_position.get() {
            if now.duration_since(queried_at) < QUERY_MIN_INTERVAL {
                cached
            } else if !self.pipeline_reads_allowed() {
                // Wedged, seeking, switching tracks, or a blocking command queued: never spawn
                // a (250ms, possibly leaking) query thread into `playbin`; serve the cached one.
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

    /// While a seek is still flushing/prerolling, the pipeline reports 0 or nothing; serve
    /// the seek target instead so positions (seekbar thumb, time label) hold at the committed
    /// spot. The target clears once a real query lands within 1 s of it (keyframe seeks land
    /// earlier and keep showing the target) or after 2.5 s, whichever comes first.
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
