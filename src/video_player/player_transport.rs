//! Transport: play/pause (blocking + queued), control errors, buffering suppression, time reads.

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
    /// Blocking `Playing` transition bounded by `STATE_CHANGE_TIMEOUT`: timeout marks the pipeline
    /// wedged; errors append the bus error text; success clears buffering/eos, arms stall timing
    /// and calls `update_duration()`.
    pub fn play(&mut self) -> Result<(), String> {
        let pipeline = self.pipeline.clone();
        let state_result = run_gst_with_timeout("state-playing", STATE_CHANGE_TIMEOUT, move || {
            pipeline.set_state(gst::State::Playing)
        });
        let result = match state_result {
            Some(result) => result,
            None => {
                self.state.mark_wedged();
                return Err(
                    "Timed out while starting playback: the video pipeline is unresponsive \
                     (a hardware decoder hang). Try disabling hardware acceleration."
                        .to_string(),
                );
            }
        };
        if let Err(err) = result {
            // State-change errors are symptoms: pull the real bus reason (decoder, URI, sink...).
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
        self.state.clear_eos_seen();
        self.last_frame_at.set(None);
        self.play_started_at.set(Some(Instant::now()));

        self.update_duration();

        Ok(())
    }

    /// Alpha-path bus error recorded by bus error drains, if any; `None` once taken.
    pub fn take_alpha_decode_error(&mut self) -> Option<String> {
        self.alpha_decode_error.take()
    }

    /// Catch the alpha-path bus error playbin posts after a successful state change.
    ///
    /// A pass-through bus sync handler records the last matching Error without consuming it
    /// (`Pass`: normal app bus pumping still sees every message). Polls every 5 ms until
    /// `window` elapses, a sample is delivered (preroll counts), the stream is audio-only, or an
    /// error is recorded; then leaves a no-op `Pass` handler behind (the binding cannot unset one).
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
        while Instant::now() < deadline && self.samples_delivered() == 0 && !self.is_audio_only() {
            if seen.lock().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        bus.set_sync_handler(|_bus, _message| gst::BusSyncReply::Pass);
        let reason = seen.lock().take();
        reason
    }

    /// Blocking `Paused` transition (`STATE_CHANGE_TIMEOUT`; timeout wedges the pipeline); errors
    /// append the bus error text. Success clears buffering state and `last_frame_at` only.
    pub fn pause(&mut self) -> Result<(), String> {
        let pipeline = self.pipeline.clone();
        let state_result = run_gst_with_timeout("state-paused", STATE_CHANGE_TIMEOUT, move || {
            pipeline.set_state(gst::State::Paused)
        });
        let result = match state_result {
            Some(result) => result,
            None => {
                self.state.mark_wedged();
                return Err(
                    "Timed out while pausing: the video pipeline is unresponsive (a hardware \
                     decoder hang)."
                        .to_string(),
                );
            }
        };
        if let Err(err) = result {
            // Mirror `play()`: append the real bus error text (alpha errors also land in
            // `alpha_decode_error`) so zero-copy/alpha-opaque retries see why.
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

    /// Bounded preroll wait (`timeout + 250 ms` join): `pipeline.state(timeout).is_ok() && current
    /// == Paused`. Timeout, error or any other state returns `false`.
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

    /// Queue `Play` on the control thread and apply local playing state now. `false` = no control
    /// queue / thread gone (caller retries next frame); failures arrive as `ControlEvent::Failed`,
    /// timeouts as `Wedged("play")`.
    pub fn play_async(&mut self) -> bool {
        if !self.queue_state_change(ControlCommand::Play) {
            return false;
        }

        // Duration comes from the per-frame poll: querying here would block for QUERY_TIMEOUT.
        self.is_playing = true;
        self.buffering_paused = false;
        self.buffering_pause_suppressed_until = None;
        self.eos_seen = false;
        self.state.clear_eos_seen();
        self.last_frame_at.set(None);
        self.play_started_at.set(Some(Instant::now()));
        true
    }

    /// Queue `Pause` and clear local playing/buffering state now; same contract as `play_async`.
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

    /// Enqueue a state change without touching `is_playing` (buffering pause != user pause).
    /// `false` = no control queue or thread gone; unbounded latest-wins, never "full".
    pub(crate) fn queue_state_change(&self, command: ControlCommand) -> bool {
        self.control_queue
            .as_ref()
            .is_some_and(|queue| queue.send(command))
    }

    /// User-click toggle (`pause_async` if playing, else `play_async`); a blocking state change
    /// could freeze the frame for `STATE_CHANGE_TIMEOUT` (5 s).
    pub fn toggle_play_pause_async(&mut self) -> bool {
        if self.is_playing {
            self.pause_async()
        } else {
            self.play_async()
        }
    }

    /// Take the pending control error (command failure, wedge, or preroll bus error).
    /// Calls `report_wedged_once(None)` first so an uncommanded wedge (timed-out seek/query,
    /// stalled decoder) surfaces once per player instead of freezing silently.
    pub fn take_control_error(&mut self) -> Option<String> {
        if self.is_wedged() {
            self.report_wedged_once(None);
        }
        self.control_error.take()
    }

    /// Latch one wedge error per player (`wedged_reported` stays set even if `control_error`
    /// already holds another message). A pending subtitle rebuild is the recovery and replaces
    /// the player wholesale, so suppress the wedge while one runs; if it fails, the next poll
    /// reports the wedge.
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

    /// Local play intent; stays true while a BUFFERING dip paused the sinks.
    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    /// True once the pipeline stopped answering (timeout, control wedge or stall); never resets.
    pub fn is_wedged(&self) -> bool {
        self.state.is_wedged()
    }

    /// Samples processed from the appsink since creation (preroll included; monotonic).
    pub fn samples_delivered(&self) -> u64 {
        self.state.samples.load(Ordering::Relaxed)
    }

    /// Borrow the live pipeline (decoder/stall probes, retry logic and diagnostics).
    pub fn pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    /// While playing, suppress buffering pauses for 1 s and queue `Play` if a dip had paused it.
    pub(crate) fn suppress_buffering_pause_for_track_switch(&mut self) {
        if !self.is_playing {
            return;
        }

        self.buffering_pause_suppressed_until = Some(Instant::now() + Duration::from_secs(1));
        // Queued: an inline unpause is a blocking state change (up to STATE_CHANGE_TIMEOUT).
        if self.buffering_paused && self.queue_state_change(ControlCommand::Play) {
            self.buffering_paused = false;
        }
    }

    /// Suppress `BUFFERING < 100` pauses for `duration`; queue `Play` if a buffering pause is
    /// active. Works regardless of `is_playing`; call after `play_async()` (which clears the
    /// deadline) to cover seek-time dips that arrive just after playback goes live.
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

    /// PTS of the newest rendered frame with a PTS (cleared by seek/restart), else `position()`
    /// (TTL-cached, seek-corrected).
    pub fn displayed_position(&self) -> Option<Duration> {
        self.last_frame_pts.or_else(|| self.position())
    }

    /// Cached total duration; `None` until `update_duration()` gets one.
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    /// Query and cache duration once (`None` retries); no-op if `pipeline_reads_allowed()` is false
    /// (query blocks this caller up to `QUERY_TIMEOUT`; timeout marks the pipeline wedged).
    pub fn update_duration(&mut self) {
        if self.duration.is_some() || !self.pipeline_reads_allowed() {
            return;
        }
        let pipeline = self.pipeline.clone();
        let query_result = run_gst_with_timeout("query-duration", QUERY_TIMEOUT, move || {
            pipeline
                .query_duration::<gst::ClockTime>()
                .map(|dur| Duration::from_nanos(dur.nseconds()))
        });
        if query_result.is_none() {
            self.state.mark_wedged();
        }
        self.duration = query_result.flatten();
    }

    /// `position() / duration` as f64; 0.0 without both or when duration is 0; not clamped.
    pub fn position_fraction(&self) -> f64 {
        match (self.position(), self.duration) {
            (Some(pos), Some(dur)) if dur.as_nanos() > 0 => pos.as_secs_f64() / dur.as_secs_f64(),
            _ => 0.0,
        }
    }
}
