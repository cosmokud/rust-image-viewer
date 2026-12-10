//! The `VideoPlayer` struct itself.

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

pub struct VideoPlayer {
    pub(crate) pipeline: gst::Pipeline,
    pub(crate) video_sink: gst_app::AppSink,
    pub(crate) state: Arc<VideoState>,
    pub(crate) volume_element: Option<gst::Element>,
    pub(crate) duration: Option<Duration>,
    pub(crate) is_playing: bool,
    /// The media is a local `file://` URI: its BUFFERING messages are pipeline churn (a
    /// multiqueue fill/drain cycle), never a network stall worth pausing playback for.
    pub(crate) is_local_file: bool,
    pub(crate) buffering_paused: bool,
    pub(crate) buffering_pause_suppressed_until: Option<Instant>,
    pub(crate) is_muted: bool,
    pub(crate) volume: f64, // 0.0 to 1.0
    pub(crate) original_width: u32,
    pub(crate) original_height: u32,
    pub(crate) has_output_dimensions: bool,
    pub(crate) last_frame_pts: Option<Duration>,
    // TTL cache for position queries: querying a GStreamer pipeline can block (wedged
    // decoder), so we run queries on a helper thread and reuse the last good value for
    // a short interval to keep per-frame UI polling cheap.
    pub(crate) last_position: Cell<Option<(Instant, Option<Duration>)>>,
    /// Target of the most recent seek and when it was sent. While the seek flushes
    /// and prerolls, pipeline position queries answer 0 or nothing, which flashed
    /// seekbar thumbs to the left edge after every commit seek; `position()`
    /// serves this target until a real query lands near it (or it ages out).
    pub(crate) seek_target: Cell<Option<(Duration, Instant)>>,
    /// True once the wedged pipeline was reported to the UI, so it surfaces once instead of
    /// raising the same notice every frame. The wedge itself lives on [`VideoState`], shared
    /// with the control thread.
    pub(crate) wedged_reported: bool,
    // Timestamps used by `mark_wedged_if_stalled` to detect a frozen decoder while the
    // pipeline is nominally playing.
    pub(crate) last_frame_at: Cell<Option<Instant>>,
    pub(crate) play_started_at: Cell<Option<Instant>>,
    // When get_frame() was last called. Only actively-polled players (the solo video and
    // the focused manga video) may use `last_frame_at` for drop-time stall detection;
    // grid previews are polled once at load time and would otherwise look "stalled".
    pub(crate) last_polled_at: Cell<Option<Instant>>,
    // Set when the pipeline reaches end-of-stream: no more frames arrive by design, so
    // stall detection must not fire (and must reset when playback restarts/seeks).
    pub(crate) eos_seen: bool,
    /// Audio selection: the single source of truth for `Off` vs a real track index.
    pub(crate) audio_selection: VideoAudioSelection,
    /// True until the user (or a migration) picks an audio track: `playbin`'s own default is
    /// then adopted once the stream is known, so a container that marks track 1 as default is
    /// not reported (and migrated) as `Track(0)`.
    pub(crate) audio_selection_is_default: bool,
    /// Subtitle selection: the single source of truth for `Off`/`Embedded`/`External`.
    pub(crate) subtitle_selection: VideoSubtitleSelection,
    /// True until the user (or a migration) picks subtitles: the first embedded track is then
    /// adopted as the selection once the stream is actually known.
    pub(crate) subtitle_selection_is_default: bool,
    /// The sidecar selected for app-side rendering. `playbin` never gets a `suburi`: the
    /// cues are parsed here and drawn against the frame clock.
    pub(crate) active_external_subtitle: Option<Arc<ParsedSubtitleTrack>>,
    /// The path of [`VideoPlayer::active_external_subtitle`], kept separate so the selection
    /// enum can carry it without cloning the whole parsed track.
    pub(crate) loaded_external_subtitle: Option<PathBuf>,
    /// Parsed sidecars by path: switching between them (or carrying one across a player swap)
    /// is an in-memory lookup, never a pipeline rebuild.
    pub(crate) external_subtitle_cache: HashMap<PathBuf, Arc<ParsedSubtitleTrack>>,
    /// Sparse extraction of this file's embedded text subtitles, on its own thread: an
    /// embedded pick is then the same in-memory swap as a sidecar one.
    pub(crate) embedded_subtitle_cache: EmbeddedSubtitleCache,
    /// True once `Off` cleared `PLAY_FLAG_TEXT` on a legacy `playbin`: that tears the text branch
    /// down for good, so the next `Embedded` pick needs a rebuilt pipeline to render again (see
    /// [`VideoPlayer::needs_subtitle_rebuild`]).
    pub(crate) text_branch_disabled: bool,
    /// Track lists survived from the last successful enumeration: `n-text` can read 0 for a
    /// frame around a flag change, and an emptied list would make the popup lose its rows.
    pub(crate) audio_track_cache: RefCell<CachedTrackList>,
    pub(crate) subtitle_track_cache: RefCell<CachedTrackList>,
    /// Bumped on every stream-collection update; part of the track cache key.
    pub(crate) stream_collection_generation: u64,
    /// Everything [`VideoPlayer::new`] was called with, so a text-branch rebuild can recreate
    /// the same pipeline shape.
    pub(crate) create_params: VideoCreateParams,
    pub(crate) stream_collection: Option<gst::StreamCollection>,
    pub(crate) selected_stream_ids: Vec<String>,
    // `None` once dropped, which ends the control thread so it exits before teardown.
    pub(crate) control_queue: Option<ControlQueue>,
    pub(crate) control_events: crossbeam_channel::Receiver<ControlEvent>,
    /// Last failure reported by the control thread; the UI polls it for the error popup.
    pub(crate) control_error: Option<String>,
    /// A `MessageView::Error` seen on the bus during normal polling. Unlike `control_error`
    /// this never tears the player down; the UI shows it as a transient notice.
    pub(crate) runtime_error: Option<String>,
    /// Alpha-path decode failure seen on the bus; consumed by the opaque-fallback retry.
    pub(crate) alpha_decode_error: Option<String>,
    /// A text-branch rebuild building a replacement on a helper thread: this pipeline keeps
    /// playing until [`VideoPlayer::poll_pending_subtitle_rebuild`] has one to swap in.
    pub(crate) pending_subtitle_rebuild: Option<PendingSubtitleRebuild>,
}

/// A replacement pipeline for an embedded text branch, being built off the UI thread.
pub(crate) struct PendingSubtitleRebuild {
    /// The subtitle selection the replacement is built with. Only recovering an embedded text
    /// branch needs a rebuild; external sidecars never do.
    pub(crate) target_subtitle: VideoSubtitleSelection,
    pub(crate) result: crossbeam_channel::Receiver<Result<VideoPlayer, String>>,
    /// Set when this rebuild is superseded (dropped): its thread stops at the next checkpoint
    /// instead of finishing a pipeline nobody will swap in.
    pub(crate) cancel: Arc<AtomicBool>,
}

impl Drop for PendingSubtitleRebuild {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

/// The arguments [`VideoPlayer::new`] built the pipeline from.
#[derive(Debug, Clone)]
pub(crate) struct VideoCreateParams {
    pub(crate) path: PathBuf,
    pub(crate) muted: bool,
    pub(crate) initial_volume: f64,
    pub(crate) prefer_hardware_decode: bool,
    pub(crate) disable_hardware_decode: bool,
    pub(crate) enable_d3d12_decode: bool,
    pub(crate) prefer_zero_copy_gpu: bool,
    pub(crate) source_dimensions: Option<(u32, u32)>,
    pub(crate) output_dimensions: Option<(u32, u32)>,
}
