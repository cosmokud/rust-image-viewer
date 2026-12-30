//! `MangaLoader` and its internal fields, channels and probes.

#![allow(unused_imports)]

use super::*;

use crate::first_frame::FirstFrame;
use crate::image_loader::{
    get_media_type, is_supported_image, is_supported_video, probe_image_dimensions, LoadedImage,
    MediaType,
};
use crate::image_resize::downscale_rgba_if_needed;
use crate::metadata_cache::{
    lookup_cached_dimensions, lookup_cached_dimensions_batch, store_cached_dimensions,
    CachedMediaKind,
};
use crate::video_player::gstreamer_runtime_available;
use crate::video_thumbnail::{
    probe_video_dimensions_with_gstreamer, probe_video_dimensions_without_gstreamer,
};
use crate::viewer_mode::MangaLayoutMode;
use crate::FileStamp;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use hashbrown::{HashMap, HashSet};
use image::imageops::FilterType;
use lru::LruCache;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// High-performance manga image loader with parallel decoding.
pub struct MangaLoader {
    /// Screen-prioritized decode queue shared with the coordinator.
    ///
    /// The UI re-keys entries as the viewport moves (visible first, speculative by distance) and
    /// drops far ones; the coordinator pops lowest priority first, so it starts the freshest screen work.
    pub(crate) scheduler: Arc<WorkQueue<usize, LoadRequest>>,
    /// Bounded channel of decoded payloads from workers (capacity `MAX_PENDING_UPLOADS`).
    pub(crate) result_rx: Receiver<DecodedImage>,
    /// Indices with an in-flight request for the active generation (queued in `scheduler` or running;
    /// `scheduler.contains` distinguishes). Index -> generation so stale completions cannot clear newer work.
    pub(crate) loading_indices: Arc<RwLock<HashMap<usize, usize>>>,
    /// Highest loaded texture side per index for the active generation (LOD-aware skip logic).
    pub(crate) loaded_levels: Arc<RwLock<HashMap<usize, u32>>>,
    /// Retry state for indices whose decode failed or produced no usable pixels: backoff retries
    /// while below the ceiling, visible retries promoted via `PRIORITY_URGENT_RETRY`.
    pub(crate) retry_state: Arc<RwLock<HashMap<usize, RetryState>>>,
    /// Indices whose last video probe could not run because the gate was busy. Separate from
    /// `retry_state`: a probe miss paces the next attempt and never exhausts the decode budget.
    pub(crate) probe_blocked: HashMap<usize, ProbeBlockedState>,
    /// Videos whose spent thumbnail budget re-opens on a widening schedule. Images never appear
    /// here: their ceiling is final until the file itself changes.
    pub(crate) video_revive: HashMap<usize, VideoReviveState>,
    /// Cached source dimensions + media type for stable layout; seeded by metadata/header probes
    /// and updated from real decoded payloads and video playback. Maps index -> (w, h, media_type).
    pub dimension_cache: HashMap<usize, (u32, u32, MangaMediaType)>,
    /// Indices whose `dimension_cache` entry is a synthetic fallback (not a real probe/decode).
    /// Fallback entries must never be locked as authoritative or saved to folder snapshots.
    pub(crate) fallback_dimension_indices: HashSet<usize>,

    /// Async dimension-probe request channel (main thread -> worker).
    pub(crate) dim_request_tx: Sender<DimRequest>,
    /// Low-priority async dimension-probe request channel for background warm-up work.
    pub(crate) dim_background_request_tx: Sender<DimRequest>,
    /// Async dimension-probe result channel (worker -> main thread).
    pub(crate) dim_result_rx: Receiver<DimResult>,
    /// Indices with an outstanding async dimension request (main thread only).
    pub(crate) dim_pending: HashSet<usize>,
    /// Flag to signal shutdown to worker threads
    pub(crate) shutdown: Arc<AtomicBool>,
    /// Current scroll direction: positive = scrolling down, negative = scrolling up
    pub(crate) scroll_direction: i32,
    /// Last anchor seen by `prefetch`/`sync_visible_index`; diffs drive `scroll_direction` and preload bias.
    pub(crate) last_visible_index: usize,
    /// Generation counter invalidating stale requests (`clear`/`cancel_all`/metadata change).
    pub(crate) generation: Arc<AtomicUsize>,
    /// Current generation for filtering results
    pub(crate) current_generation: usize,
    /// Separate generation counter for dimension probes so large jumps (Home/End) can drop
    /// stale off-screen dimension batches without cancelling already-decoded textures.
    pub(crate) dim_generation: Arc<AtomicUsize>,
    /// Current dimension-probe generation on the UI thread.
    pub(crate) current_dim_generation: usize,
    /// Statistics for debugging
    pub stats: LoaderStats,
    /// Cache-bounded visible count driving preload counts (`demand()` clamps raw visible count).
    pub(crate) visible_page_count: usize,
    /// Long-strip-only viewport coverage equivalent (e.g. 1.5 visible pages).
    pub(crate) strip_visible_item_equivalent: Option<f32>,
    /// Last demand's cache capacity; write-only today (no reader: texture eviction is byte-based).
    pub(crate) cache_capacity_last: usize,
    /// Layout and raw on-screen count from the last demand; prime windows are derived from them.
    pub(crate) last_layout: MangaLayoutMode,
    pub(crate) last_visible_indices_count: usize,
    pub(crate) last_masonry_rows: usize,
    /// Metadata standards the loader probes and applies to every dimension/decode request.
    pub(crate) metadata_options: crate::image_metadata::MetadataOptions,
    /// Test seam: the worker-facing halves of the channels, so tests can observe/inject.
    #[cfg(test)]
    pub(crate) probe: Option<LoaderProbe>,
}

#[cfg(test)]
pub(crate) struct LoaderProbe {
    pub(crate) scheduler: Arc<WorkQueue<usize, LoadRequest>>,
    pub(crate) dim_requests: Receiver<DimRequest>,

    pub(crate) dim_background_requests: Receiver<DimRequest>,
    pub(crate) dim_results: Sender<DimResult>,
}

/// Statistics for monitoring loader performance.
#[derive(Default, Clone)]
pub struct LoaderStats {
    pub images_loaded: usize,
    pub images_pending: usize,
}

/// Channels a loader owns or keeps private to its workers.
pub(crate) struct LoaderChannels {
    pub(crate) result_tx: Sender<DecodedImage>,
    pub(crate) result_rx: Receiver<DecodedImage>,
    pub(crate) dim_request_tx: Sender<DimRequest>,
    pub(crate) dim_request_rx: Receiver<DimRequest>,
    pub(crate) dim_background_request_tx: Sender<DimRequest>,
    pub(crate) dim_background_request_rx: Receiver<DimRequest>,
    pub(crate) dim_result_tx: Sender<DimResult>,
    pub(crate) dim_result_rx: Receiver<DimResult>,
}

impl LoaderChannels {
    pub(crate) fn bounded() -> Self {
        // Bounded channels prevent unbounded memory growth under scroll bursts. The decode
        // queue itself is a `WorkQueue`: bounded by the screen's keep window, not by a channel.
        // Sizes: result = MAX_PENDING_UPLOADS; dim request/background/result = 64 (couples to
        // `DIM_RESULT_SEND_MAX_ATTEMPTS`).
        let (result_tx, result_rx) =
            crossbeam_channel::bounded::<DecodedImage>(MAX_PENDING_UPLOADS);
        let (dim_request_tx, dim_request_rx) = crossbeam_channel::bounded::<DimRequest>(64);
        let (dim_background_request_tx, dim_background_request_rx) =
            crossbeam_channel::bounded::<DimRequest>(64);
        let (dim_result_tx, dim_result_rx) = crossbeam_channel::bounded::<DimResult>(64);

        Self {
            result_tx,
            result_rx,
            dim_request_tx,
            dim_request_rx,
            dim_background_request_tx,
            dim_background_request_rx,
            dim_result_tx,
            dim_result_rx,
        }
    }
}
