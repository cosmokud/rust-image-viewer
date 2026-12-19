//! Sampling frames, EOS, stall detection, restart and shutdown.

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
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

impl VideoPlayer {
    /// Get the latest video frame if updated
    /// Takes ownership of the freshest frame and drops stale queued frames.
    pub fn get_frame(&mut self) -> Option<VideoFrame> {
        self.drain_control_events();
        self.adopt_default_subtitle_selection();
        self.adopt_default_audio_selection();
        self.last_polled_at.set(Some(Instant::now()));
        let latest = self.state.pop_latest_frame();

        if let Some(frame) = latest {
            self.last_frame_at.set(Some(Instant::now()));
            if frame.pts.is_some() {
                self.last_frame_pts = frame.pts;
            }
            let (disp_w, disp_h) = frame.display_dimensions();
            if (!self.has_output_dimensions
                || (self.original_width == 0 && self.original_height == 0))
                && disp_w > 0
                && disp_h > 0
            {
                self.original_width = disp_w;
                self.original_height = disp_h;
            }
            return Some(frame);
        }

        None
    }

    /// Detect a frozen decoder on the currently playing pipeline and demote the
    /// decoders it actually uses immediately, so the NEXT file loads without waiting for a
    /// state-change timeout. Call once per UI frame while the video is visible.
    ///
    /// A hardware-decoder hang freezes frame delivery completely, so "no frame for a
    /// while while playing" is a reliable signal once the guards (pause, buffering,
    /// track-switch suppression, seek, EOS, slow start) are excluded.
    pub fn mark_wedged_if_stalled(&mut self) {
        if self.state.is_wedged() {
            return;
        }
        if !self.is_playing
            || self.buffering_paused
            || self.eos_seen
            || self.buffering_pause_suppressed_until.is_some()
            || self.state.seek_in_progress()
            // A track switch tears down and re-links the text/audio pads: no frame for a
            // while is expected there, not a wedged decoder.
            || self.has_active_control_work()
        {
            return;
        }

        let now = Instant::now();
        let Some(started_at) = self.play_started_at.get() else {
            return;
        };
        if now.duration_since(started_at) < STALL_DETECTION_START_GRACE {
            return;
        }
        let Some(last_frame_at) = self.last_frame_at.get() else {
            // No frame since play()/pause()/seek() yet — allow time to deliver one.
            return;
        };
        if now.duration_since(last_frame_at) < STALL_DETECTION_NO_FRAME_TIMEOUT {
            return;
        }

        // No frames while playing: the decoder (or its GPU device) is wedged. Demote the
        // decoders this pipeline actually uses, so subsequent loads skip the broken path.
        self.state.mark_wedged();
        demote_active_decoders(&self.pipeline);
    }

    /// Get square-pixel video display dimensions.
    pub fn dimensions(&self) -> (u32, u32) {
        if !self.has_output_dimensions {
            let live_w = self.state.video_width.load(Ordering::Acquire);
            let live_h = self.state.video_height.load(Ordering::Acquire);
            if live_w > 0 && live_h > 0 {
                return (live_w, live_h);
            }
        }
        if self.original_width > 0 && self.original_height > 0 {
            (self.original_width, self.original_height)
        } else {
            (
                self.state.video_width.load(Ordering::Acquire),
                self.state.video_height.load(Ordering::Acquire),
            )
        }
    }

    /// True when the pipeline was configured with output-dimension scaling (e.g. grid tile preview).
    pub(crate) fn is_scaled_output(&self) -> bool {
        self.has_output_dimensions
    }

    /// Lightweight `VideoPlayer` stub for unit tests (no decoder threads or media files).
    #[cfg(test)]
    pub(crate) fn new_test_stub(
        original_dims: (u32, u32),
        has_output_dimensions: bool,
        is_playing: bool,
        last_frame_pts: Option<Duration>,
    ) -> Option<Self> {
        // Arguments are evaluated before the call, so init before building the pipeline.
        Self::ensure_init().ok()?;
        Self::new_test_stub_with_pipeline(
            gst::Pipeline::new(),
            original_dims,
            has_output_dimensions,
            is_playing,
            last_frame_pts,
        )
    }

    /// Same stub around `pipeline`, for tests that need a real `playbin` element.
    #[cfg(test)]
    pub(crate) fn new_test_stub_with_pipeline(
        pipeline: gst::Pipeline,
        original_dims: (u32, u32),
        has_output_dimensions: bool,
        is_playing: bool,
        last_frame_pts: Option<Duration>,
    ) -> Option<Self> {
        Self::ensure_init().ok()?;
        let video_sink = gst_app::AppSink::builder().build();
        let (_tx, control_events) = crossbeam_channel::bounded(1);
        let state = Arc::new(VideoState {
            frame_queue: Mutex::new(VecDeque::new()),
            frame_queue_capacity: AtomicUsize::new(DEFAULT_FRAME_QUEUE_CAPACITY),
            buffer_pool: ArrayQueue::new(1),
            video_width: AtomicU32::new(original_dims.0),
            video_height: AtomicU32::new(original_dims.1),
            wedged: AtomicBool::new(false),
            sync_seek_in_progress: AtomicUsize::new(0),
            control_seek_active: AtomicBool::new(false),
            control_track_switch_active: AtomicBool::new(false),
            queued_seek: AtomicBool::new(false),
            queued_track_switch: AtomicBool::new(false),
            seek_frame_primed: AtomicBool::new(false),
            needs_range_expand: AtomicI8::new(RANGE_EXPAND_UNKNOWN),
            samples: AtomicU64::new(0),
            d3d11_sync_fence: Mutex::new(None),
            seek_keyframes_ns: Arc::new(Vec::new()),
            seek_generation: AtomicU64::new(0),
            eos_seen: AtomicBool::new(false),
            pending_resume_after_seek: AtomicBool::new(false),
            seek_decode_gate_attached: false,
            seek_decode_gate: Mutex::new(SeekDecodeGate::default()),
        });
        Some(Self {
            pipeline,
            video_sink,
            state,
            volume_element: None,
            duration: Some(Duration::from_secs(60)),
            is_playing,
            is_local_file: false,
            buffering_paused: false,
            buffering_pause_suppressed_until: None,
            is_muted: false,
            volume: 1.0,
            original_width: original_dims.0,
            original_height: original_dims.1,
            has_output_dimensions,
            last_frame_pts,
            last_position: Cell::new(None),
            seek_target: Cell::new(None),
            wedged_reported: false,
            last_frame_at: Cell::new(None),
            play_started_at: Cell::new(None),
            last_polled_at: Cell::new(None),
            eos_seen: false,
            audio_selection: VideoAudioSelection::Track(0),
            audio_selection_is_default: true,
            subtitle_selection: VideoSubtitleSelection::Off,
            subtitle_selection_is_default: false,
            active_external_subtitle: None,
            loaded_external_subtitle: None,
            external_subtitle_cache: HashMap::new(),
            embedded_subtitle_cache: EmbeddedSubtitleCache::default(),
            text_branch_disabled: false,
            audio_track_cache: RefCell::default(),
            subtitle_track_cache: RefCell::default(),
            stream_collection_generation: 0,
            create_params: VideoCreateParams {
                path: PathBuf::new(),
                muted: false,
                initial_volume: 1.0,
                prefer_hardware_decode: false,
                disable_hardware_decode: true,
                enable_d3d12_decode: false,
                prefer_zero_copy_gpu: false,
                source_dimensions: Some(original_dims),
                output_dimensions: None,
            },
            stream_collection: None,
            selected_stream_ids: Vec::new(),
            control_queue: None,
            control_events,
            control_error: None,
            runtime_error: None,
            alpha_decode_error: None,
            pending_subtitle_rebuild: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn attach_test_control_queue(&mut self) -> crossbeam_channel::Receiver<()> {
        let (wake_tx, wake_rx) = crossbeam_channel::bounded(1);
        self.control_queue = Some(ControlQueue {
            commands: Arc::new(Mutex::new(VecDeque::new())),
            pending_blocking: Arc::new(AtomicUsize::new(0)),
            state: Arc::clone(&self.state),
            wake_tx,
        });
        wake_rx
    }

    #[cfg(test)]
    pub(crate) fn push_test_frame(&self, width: u32, height: u32, pts: Option<Duration>) {
        let pixel_count = (width as usize).saturating_mul(height as usize);
        let frame = VideoFrame {
            pixels: Bytes::from(vec![255u8; pixel_count.saturating_mul(4)]),
            width,
            height,
            display_width: width,
            display_height: height,
            pixel_format: VideoPixelFormat::Rgba,
            pts,
        };
        self.state.frame_queue.lock().push_back(frame);
        self.state.samples.fetch_add(1, Ordering::Relaxed);
    }

    /// Check if video has ended
    pub fn is_eos(&mut self) -> bool {
        const EOS_BUS_MESSAGES_PER_TICK: usize = 64;

        if let Some(bus) = self.pipeline.bus() {
            // Bound per-call bus draining so a large message burst cannot stall the UI thread.
            for _ in 0..EOS_BUS_MESSAGES_PER_TICK {
                let Some(msg) = bus.pop() else {
                    break;
                };

                match msg.view() {
                    gst::MessageView::Buffering(buffering) => {
                        let percent = buffering.percent();
                        let suppressed = self.buffering_pause_suppressed();
                        crate::diag::trace_lazy("buffering", || {
                            format!(
                                "percent={percent} buffering_paused={} suppressed={suppressed} is_playing={}",
                                self.buffering_paused, self.is_playing
                            )
                        });
                        // A local file's buffering element cycles on its own (a high-bitrate
                        // scene fills and drains multiqueue ~1.5x/s); pausing and resuming for
                        // every dip restarts the audio sink and cracks the sound. Local playback
                        // is never paused for BUFFERING.
                        if self.is_local_file {
                            continue;
                        }
                        // Queued, not inline: this runs from the per-frame poll, and a 1 s blocking
                        // state change here is a visible frame stall.
                        if percent >= 100 {
                            self.buffering_pause_suppressed_until = None;
                            if self.is_playing
                                && self.buffering_paused
                                && self.queue_state_change(ControlCommand::Play)
                            {
                                self.buffering_paused = false;
                            }
                        } else if suppressed {
                            if self.buffering_paused
                                && self.queue_state_change(ControlCommand::Play)
                            {
                                self.buffering_paused = false;
                            }
                        } else if self.is_playing
                            && !self.buffering_paused
                            && self.queue_state_change(ControlCommand::Pause)
                        {
                            self.buffering_paused = true;
                        }
                    }
                    _ => {
                        // Stream metadata, EOS and bus errors are shared with every other drain:
                        // an error here used to be dropped on the floor.
                        let drained = self.drain_one_bus_message(&msg);
                        if matches!(drained, DrainedBusMessage::EndOfStream) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// True while a `BUFFERING < 100` bus message paused playback (not a user pause).
    pub fn is_buffering_paused(&self) -> bool {
        self.buffering_paused
    }

    /// Drop the bus messages a flush seek posted while this pipeline was paused.
    ///
    /// Unlike `is_eos()` this never queues a state change: the pipeline is not playing, so a
    /// seek-time `BUFFERING` here must not arm a pause for the moment `play_async()` goes live.
    /// Stream metadata still lands, `EOS` still marks the pipeline ended, and a pipeline `Error`
    /// is recorded instead of being silently consumed.
    pub fn drain_bus_messages_while_paused(&mut self) {
        if self.is_playing {
            return;
        }
        const PAUSED_BUS_MESSAGES_PER_TICK: usize = 64;

        let Some(bus) = self.pipeline.bus() else {
            return;
        };
        for _ in 0..PAUSED_BUS_MESSAGES_PER_TICK {
            let Some(msg) = bus.pop() else {
                break;
            };
            // No buffering policy here: the pipeline is not playing, so a seek-time BUFFERING
            // must not arm a pause for the moment playback goes live. An error this early means
            // the preroll failed, which the caller still treats as a broken pipeline.
            if let DrainedBusMessage::Error(text) = self.drain_one_bus_message(&msg) {
                // The teardown path owns this error: leaving it in `runtime_error` as well would
                // raise the transient notice for the same message.
                self.runtime_error = None;
                self.control_error = Some(text);
            }
        }
    }

    /// Restart playback from the beginning without blocking the calling (UI) thread.
    ///
    /// The cheap local state reset happens here so the very next frame already reports "playing";
    /// the seek and the state change run on the control thread. Returns `false` when the queue is
    /// full, leaving end-of-stream set so the caller retries next frame.
    pub fn restart_async(&mut self) -> bool {
        let Some(queue) = self.control_queue.as_ref() else {
            return false;
        };
        if !queue.send(ControlCommand::Restart) {
            return false;
        }

        // Mirrors what `seek_to_time(0.0)` + `play()` did inline before the queue existed.
        self.state.clear_frames();
        // The 100ms position cache still holds the pre-seek time: a stalled-window check right
        // after the restart would otherwise read the old position. The seek target follows
        // the position to the restart point for the same reason.
        self.last_position.set(None);
        self.seek_target.set(Some((Duration::ZERO, Instant::now())));
        self.last_frame_pts = None;
        self.eos_seen = false;
        self.state.clear_eos_seen();
        self.last_frame_at.set(None);
        self.is_playing = true;
        self.buffering_paused = false;
        self.buffering_pause_suppressed_until = None;
        self.play_started_at.set(Some(Instant::now()));
        true
    }

    /// Apply outcomes reported by the control thread. Cheap: one `try_recv` per frame.
    pub(crate) fn drain_control_events(&mut self) {
        while let Ok(event) = self.control_events.try_recv() {
            match event {
                ControlEvent::Wedged(command) => {
                    self.state.mark_wedged();
                    // A wedged track switch says nothing about the video decoder: skip it
                    // there, so a subtitle pick cannot push a working decoder out.
                    if !matches!(command, WEDGE_SUBTITLE_SWITCH | WEDGE_AUDIO_SWITCH) {
                        demote_active_decoders(&self.pipeline);
                    }
                    self.report_wedged_once(Some(command));
                }
                ControlEvent::Failed(message) => {
                    crate::diag::trace("video-control", &message);
                    self.control_error = Some(message);
                }
                ControlEvent::SeekFailed(message) => {
                    // A seek that failed leaves a playing pipeline behind: a notice, not a teardown.
                    crate::diag::trace("video-control", &message);
                    self.runtime_error = Some(message);
                }
            }
        }
    }
}
