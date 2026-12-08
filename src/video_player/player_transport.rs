//! Play/pause, position/duration, volume-neutral transport reads.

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
    /// Start playback
    pub fn play(&mut self) -> Result<(), String> {
        let pipeline = self.pipeline.clone();
        let state_result = run_gst_with_timeout("state-playing", STATE_CHANGE_TIMEOUT, move || {
            pipeline.set_state(gst::State::Playing)
        });
        let result = match state_result {
            Some(result) => result,
            None => {
                self.wedged.store(true, Ordering::Release);
                return Err(
                    "Timed out while starting playback: the video pipeline is unresponsive \
                     (a hardware decoder hang). Try disabling hardware acceleration."
                        .to_string(),
                );
            }
        };
        if let Err(err) = result {
            // State-change errors are often just a symptom. Try to extract the *real* reason
            // from the bus (missing demuxer/decoder, invalid URI, missing device/sink, etc.).
            let details = self.drain_bus_error_string();
            let message = match details {
                Some(d) => format!("Failed to start playback: {} ({})", err, d),
                None => format!("Failed to start playback: {}", err),
            };
            return Err(message);
        }
        self.is_playing = true;
        self.buffering_paused = false;
        self.buffering_pause_suppressed_until = None;
        self.eos_seen = false;
        self.last_frame_at.set(None);
        self.play_started_at.set(Some(Instant::now()));

        // Try to get duration after starting
        self.update_duration();

        Ok(())
    }

    /// The alpha-path error this player hit, if any; `None` once taken.
    pub fn take_alpha_decode_error(&mut self) -> Option<String> {
        self.alpha_decode_error.take()
    }

    /// Report the alpha-path failure that playbin posts *after* a successful state change.
    ///
    /// The only signal is the bus, and it arrives while the load is still being accepted, so a
    /// pass-through sync handler records it without consuming any message (the app's own pumping
    /// still sees everything). Polling stops at the first delivered frame, so a healthy stream
    /// only pays its own pre-roll time.
    pub(crate) fn preroll_alpha_error(&mut self, window: Duration) -> Option<String> {
        let seen: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let recorded = Arc::clone(&seen);
        let bus = self.pipeline.bus()?;
        bus.set_sync_handler(move |_bus, message| {
            if let gst::MessageView::Error(err) = message.view() {
                if let Some(reason) = alpha_decode_error_reason(
                    message_src_factory(message).as_deref(),
                    &format!("{}", err.error()),
                    err.debug().as_deref(),
                ) {
                    *recorded.lock() = Some(reason);
                }
            }
            gst::BusSyncReply::Pass
        });

        let deadline = Instant::now() + window;
        while Instant::now() < deadline && self.samples_delivered() == 0 {
            if seen.lock().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Leave a no-op handler behind: the binding cannot unset one, and Pass keeps the app's
        // message flow identical.
        bus.set_sync_handler(|_bus, _message| gst::BusSyncReply::Pass);
        let reason = seen.lock().take();
        reason
    }

    /// Pause playback
    pub fn pause(&mut self) -> Result<(), String> {
        let pipeline = self.pipeline.clone();
        let state_result = run_gst_with_timeout("state-paused", STATE_CHANGE_TIMEOUT, move || {
            pipeline.set_state(gst::State::Paused)
        });
        let result = match state_result {
            Some(result) => result,
            None => {
                self.wedged.store(true, Ordering::Release);
                return Err(
                    "Timed out while pausing: the video pipeline is unresponsive (a hardware \
                     decoder hang)."
                        .to_string(),
                );
            }
        };
        if let Err(err) = result {
            // Mirror `play()`: surface the real GStreamer bus error (and any alpha-path error)
            // so zero-copy and alpha-opaque fallback retries see the underlying reason.
            let details = self.drain_bus_error_string();
            let message = match details {
                Some(d) => format!("Failed to pause playback: {} ({})", err, d),
                None => format!("Failed to pause playback: {}", err),
            };
            return Err(message);
        }
        self.is_playing = false;
        self.buffering_paused = false;
        self.buffering_pause_suppressed_until = None;
        self.last_frame_at.set(None);
        Ok(())
    }

    /// Wait up to `timeout` for the pipeline (both video and audio sinks) to finish
    /// transitioning into `State::Paused` so playback starts cleanly from the prerolled frame.
    pub fn wait_for_paused_preroll(&mut self, timeout: Duration) -> bool {
        let pipeline = self.pipeline.clone();
        let gst_timeout =
            gst::ClockTime::from_nseconds(timeout.as_nanos().min(u64::MAX as u128) as u64);
        let thread_timeout = timeout.saturating_add(Duration::from_millis(250));
        run_gst_with_timeout("wait-paused-preroll", thread_timeout, move || {
            let (res, cur, _) = pipeline.state(gst_timeout);
            res.is_ok() && cur == gst::State::Paused
        })
        .unwrap_or(false)
    }

    /// `play()` without the wait: the state change runs on the control thread and the local state
    /// is applied now, so the next frame already reports "playing". `false` = queue gone
    /// (caller retries next frame); a failed state change arrives as `ControlEvent::Failed`.
    pub fn play_async(&mut self) -> bool {
        if !self.queue_state_change(ControlCommand::Play) {
            return false;
        }

        // Duration comes from the per-frame poll: querying it here blocks for QUERY_TIMEOUT.
        self.is_playing = true;
        self.buffering_paused = false;
        self.buffering_pause_suppressed_until = None;
        self.eos_seen = false;
        self.last_frame_at.set(None);
        self.play_started_at.set(Some(Instant::now()));
        true
    }

    /// `pause()` without the wait. Same queue contract as `play_async`.
    pub fn pause_async(&mut self) -> bool {
        if !self.queue_state_change(ControlCommand::Pause) {
            return false;
        }
        self.is_playing = false;
        self.buffering_paused = false;
        self.buffering_pause_suppressed_until = None;
        self.last_frame_at.set(None);
        true
    }

    /// Enqueue a state change without touching `is_playing`: a buffering pause is not a user pause.
    /// `false` = control thread gone or queue rejected it; the caller leaves its own flag alone and
    /// retries on the next poll.
    pub(crate) fn queue_state_change(&self, command: ControlCommand) -> bool {
        self.control_queue
            .as_ref()
            .is_some_and(|queue| queue.send(command))
    }

    /// `toggle_play_pause` without the wait: a user click must not freeze the frame for 5s.
    pub fn toggle_play_pause_async(&mut self) -> bool {
        if self.is_playing {
            self.pause_async()
        } else {
            self.play_async()
        }
    }

    /// Take the last state-change failure reported by the control thread, if any.
    ///
    /// A pipeline can also wedge outside a queued command (a timed-out seek, position query or
    /// a stalled decoder), so the wedge itself is surfaced here too: once, not every frame,
    /// instead of leaving the UI with a silently frozen picture.
    pub fn take_control_error(&mut self) -> Option<String> {
        if self.is_wedged() {
            self.report_wedged_once(None);
        }
        self.control_error.take()
    }

    /// Store one control error for a wedged pipeline, at most once per player.
    ///
    /// A subtitle rebuild in flight is the recovery: it replaces this player wholesale, so the
    /// wedge is not reported while it runs (a teardown now would only discard the rebuild). If
    /// that rebuild fails, the next poll reports the wedge.
    pub(crate) fn report_wedged_once(&mut self, command: Option<&'static str>) {
        if self.wedged_reported || self.pending_subtitle_rebuild.is_some() {
            return;
        }
        self.wedged_reported = true;
        if self.control_error.is_none() {
            self.control_error = Some(match command {
                Some(command) => format!("{WEDGED_PIPELINE_ERROR} ({command})"),
                None => WEDGED_PIPELINE_ERROR.to_string(),
            });
        }
    }

    /// Check if currently playing
    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    /// True once a blocking GStreamer call timed out on this pipeline: it will not recover.
    pub fn is_wedged(&self) -> bool {
        self.wedged.load(Ordering::Acquire)
    }

    /// Frames the appsink delivered since the player was created (`--probe-video` counter).
    pub fn samples_delivered(&self) -> u64 {
        self.state.samples.load(Ordering::Relaxed)
    }

    /// The live pipeline, for the `--probe-video` diagnostic only.
    pub fn pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    pub(crate) fn suppress_buffering_pause_for_track_switch(&mut self) {
        if !self.is_playing {
            return;
        }

        self.buffering_pause_suppressed_until = Some(Instant::now() + Duration::from_secs(1));
        // Queued: the unpause used to block the UI thread for its full 1 s timeout.
        if self.buffering_paused && self.queue_state_change(ControlCommand::Play) {
            self.buffering_paused = false;
        }
    }

    /// Keep `BUFFERING < 100` messages from pausing playback for `duration`.
    ///
    /// Applies whether or not the player is playing yet: a seek-time `BUFFERING` can land a frame
    /// after `play_async()`, and pausing there freezes a pipeline that just went live.
    pub fn suppress_buffering_pause_for(&mut self, duration: Duration) {
        self.buffering_pause_suppressed_until = Some(Instant::now() + duration);
        if self.buffering_paused && self.queue_state_change(ControlCommand::Play) {
            self.buffering_paused = false;
        }
    }

    pub(crate) fn buffering_pause_suppressed(&mut self) -> bool {
        match self.buffering_pause_suppressed_until {
            Some(deadline) if Instant::now() < deadline => true,
            Some(_) => {
                self.buffering_pause_suppressed_until = None;
                false
            }
            None => false,
        }
    }

    /// Position of the newest frame returned to the renderer, falling back to pipeline time.
    pub fn displayed_position(&self) -> Option<Duration> {
        self.last_frame_pts.or_else(|| self.position())
    }

    /// Get total duration
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    /// Update cached duration (call periodically)
    pub fn update_duration(&mut self) {
        // Never query a wedged pipeline, nor refresh a known duration while a blocking command
        // holds `playbin`: the query would block the calling (UI) thread for its whole timeout.
        if self.is_wedged() || (self.duration.is_some() && !self.pipeline_reads_allowed()) {
            return;
        }
        if self.duration.is_none() {
            let pipeline = self.pipeline.clone();
            let query_result = run_gst_with_timeout("query-duration", QUERY_TIMEOUT, move || {
                pipeline
                    .query_duration::<gst::ClockTime>()
                    .map(|dur| Duration::from_nanos(dur.nseconds()))
            });
            if query_result.is_none() {
                self.wedged.store(true, Ordering::Release);
            }
            self.duration = query_result.flatten();
        }
    }

    /// Get current position as a fraction (0.0 to 1.0)
    pub fn position_fraction(&self) -> f64 {
        match (self.position(), self.duration) {
            (Some(pos), Some(dur)) if dur.as_nanos() > 0 => pos.as_secs_f64() / dur.as_secs_f64(),
            _ => 0.0,
        }
    }
}
