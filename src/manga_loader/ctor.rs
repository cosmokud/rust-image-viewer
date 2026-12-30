//! Constructors and `Default`/`Drop` for the loader, probe gate/permit and texture cache; spawns workers.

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

impl VideoProbeGate {
    pub(crate) fn new(permits: usize) -> Self {
        Self {
            available: parking_lot::Mutex::new(permits),
            released: parking_lot::Condvar::new(),
        }
    }
}

impl Drop for VideoProbePermit {
    fn drop(&mut self) {
        PROBE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
        *self.gate.available.lock() += 1;
        self.gate.released.notify_one();
    }
}

impl MangaLoader {
    /// Create a loader: channels + `WorkQueue`, below-normal decode pool, coordinator/dimension threads.
    pub fn new() -> Self {
        let LoaderChannels {
            result_tx,
            result_rx,
            dim_request_tx,
            dim_request_rx,
            dim_background_request_tx,
            dim_background_request_rx,
            dim_result_tx,
            dim_result_rx,
        } = LoaderChannels::bounded();

        let (scheduler, wake_rx) = WorkQueue::new();

        let loading_indices = Arc::new(RwLock::new(HashMap::new()));
        let loaded_levels = Arc::new(RwLock::new(HashMap::new()));
        let retry_state = Arc::new(RwLock::new(HashMap::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicUsize::new(0));
        let dim_generation = Arc::new(AtomicUsize::new(0));
        let urgent_in_flight = Arc::new(AtomicUsize::new(0));

        // Dedicated decode pool: decode must not compete with the global Rayon pool and runs below
        // normal priority; a failed build falls back to one below-normal thread.
        let decode_pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(decode_worker_thread_count())
                .thread_name(|i| format!("manga-decode-{i}"))
                .start_handler(|_| set_current_thread_below_normal())
                .build()
                .unwrap_or_else(|_| {
                    rayon::ThreadPoolBuilder::new()
                        .num_threads(1)
                        .thread_name(|i| format!("manga-decode-fallback-{i}"))
                        .start_handler(|_| set_current_thread_below_normal())
                        .build()
                        .expect("single-thread manga decode pool")
                }),
        );

        // Coordinator owns `wake_rx`/`result_tx`; the loader keeps `scheduler`/`result_rx` + map `Arc`s.
        let loading_clone = Arc::clone(&loading_indices);
        let loaded_clone = Arc::clone(&loaded_levels);
        let retry_clone = Arc::clone(&retry_state);
        let shutdown_clone = Arc::clone(&shutdown);
        let generation_clone = Arc::clone(&generation);
        let decode_pool_clone = Arc::clone(&decode_pool);
        let urgent_clone = Arc::clone(&urgent_in_flight);

        let scheduler_clone = Arc::clone(&scheduler);
        crate::async_runtime::spawn_blocking_or_thread("manga-loader-coordinator", move || {
            Self::coordinator_loop(
                scheduler_clone,
                wake_rx,
                result_tx,
                loading_clone,
                loaded_clone,
                retry_clone,
                shutdown_clone,
                generation_clone,
                decode_pool_clone,
                urgent_clone,
            );
        });

        // Dedicated dimension-probe thread: never borrows `decode_pool` (off-screen probes must not
        // starve visible decodes) and yields background work while `urgent_decode_active`.
        let shutdown_clone = Arc::clone(&shutdown);
        let dim_generation_clone = Arc::clone(&dim_generation);
        let dim_scheduler = Arc::clone(&scheduler);
        let dim_urgent_in_flight = Arc::clone(&urgent_in_flight);
        crate::async_runtime::spawn_blocking_or_thread("manga-dimension-worker", move || {
            set_current_thread_below_normal();
            // Chunks the result channel refused. Re-emitted on the next pass: dropping them made
            // the tile fall back to 16:9 and re-probe, which is what stalled the gallery.
            let mut parked: std::collections::VecDeque<DimResult> =
                std::collections::VecDeque::new();
            let urgent_decode_active = || {
                dim_scheduler.has_priority_below(PRIORITY_OFF_SCREEN_BASE)
                    || dim_urgent_in_flight.load(Ordering::Acquire) > 0
            };

            while !shutdown_clone.load(Ordering::Acquire) {
                // Parked results go out before new work, with a short poll instead of a 500ms
                // block so a drained channel is refilled on the next tick.
                if !parked.is_empty() {
                    match Self::flush_parked_dim_chunks(&dim_result_tx, &mut parked) {
                        DimSend::Disconnected => return,
                        DimSend::Flushed => {}
                        DimSend::Parked => {
                            if let Ok(request) = dim_request_rx.try_recv().or_else(|_| {
                                if urgent_decode_active() {
                                    Err(crossbeam_channel::TryRecvError::Empty)
                                } else {
                                    dim_background_request_rx.try_recv()
                                }
                            }) {
                                if let Some(req) =
                                    Self::dim_request_ready(request, &dim_generation_clone)
                                {
                                    Self::run_dim_request(
                                        req,
                                        &dim_result_tx,
                                        &dim_generation_clone,
                                        &mut parked,
                                        &urgent_decode_active,
                                    );
                                }
                                continue;
                            }

                            std::thread::sleep(Duration::from_millis(
                                DIM_RESULT_SEND_RETRY_SLEEP_MS,
                            ));
                            continue;
                        }
                    }
                }

                let req = loop {
                    if let Ok(request) = dim_request_rx.try_recv() {
                        break Some(request);
                    }

                    if !urgent_decode_active() {
                        if let Ok(request) = dim_background_request_rx.try_recv() {
                            break Some(request);
                        }
                    }

                    if urgent_decode_active() {
                        // While visible thumbnails are queued/decoding, only accept foreground
                        // dimension requests; pause background warm-up until the screen settles.
                        match dim_request_rx.recv_timeout(Duration::from_millis(25)) {
                            Ok(request) => break Some(request),
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                                if shutdown_clone.load(Ordering::Acquire) {
                                    break None;
                                }
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break None,
                        }
                    } else {
                        crossbeam_channel::select! {
                            recv(dim_request_rx) -> request => {
                                if let Ok(request) = request {
                                    break Some(request);
                                }
                            }
                            recv(dim_background_request_rx) -> request => {
                                if let Ok(request) = request {
                                    break Some(request);
                                }
                            }
                            default(Duration::from_millis(500)) => {
                                if shutdown_clone.load(Ordering::Acquire) {
                                    break None;
                                }
                            }
                        }
                    }
                };

                let Some(req) = req else {
                    break;
                };

                if let Some(req) = Self::dim_request_ready(req, &dim_generation_clone) {
                    Self::run_dim_request(
                        req,
                        &dim_result_tx,
                        &dim_generation_clone,
                        &mut parked,
                        &urgent_decode_active,
                    );
                }
            }
        });

        Self {
            scheduler,
            result_rx,
            loading_indices,
            loaded_levels,
            retry_state,
            probe_blocked: HashMap::new(),
            video_revive: HashMap::new(),
            dimension_cache: HashMap::new(),
            fallback_dimension_indices: HashSet::new(),
            dim_request_tx,
            dim_background_request_tx,
            dim_result_rx,
            dim_pending: HashSet::new(),
            shutdown,
            scroll_direction: 1,
            last_visible_index: 0,
            generation,
            current_generation: 0,
            dim_generation,
            current_dim_generation: 0,
            stats: LoaderStats::default(),
            visible_page_count: 1,
            strip_visible_item_equivalent: None,
            cache_capacity_last: MANGA_CACHE_MIN_ENTRIES,
            last_layout: MangaLayoutMode::LongStrip,
            last_visible_indices_count: 1,
            last_masonry_rows: 2,
            metadata_options: crate::image_metadata::MetadataOptions::default(),
            #[cfg(test)]
            probe: None,
        }
    }
}

impl Default for MangaLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MangaLoader {
    fn drop(&mut self) {
        // Signal shutdown and wake the idle coordinator (`wake_rx`) so it skips the park interval;
        // detached threads observe `shutdown` on their next poll (dim worker: <=500ms select).
        self.shutdown.store(true, Ordering::Release);
        self.scheduler.wake();
    }
}

impl MangaTextureCache {
    /// Count-bounded test cache: unpinned LRU capped at `max_entries` (min 1), byte budget unlimited.
    #[cfg(test)]
    pub fn new(max_entries: usize) -> Self {
        let capacity = NonZeroUsize::new(max_entries.max(1)).expect("cache capacity is non-zero");
        Self {
            pinned_entries: HashMap::with_capacity(max_entries),
            unpinned_entries: LruCache::new(capacity),
            max_bytes: usize::MAX,
            pinned_indices: HashSet::new(),
            resident_total_bytes: 0,
        }
    }

    /// Cache bounded by resident texture bytes (`texture_cache_vram_limit_mb`). The byte budget
    /// is the only eviction trigger: nothing is released while the cache fits it.
    pub fn with_byte_budget(max_bytes: usize) -> Self {
        Self {
            pinned_entries: HashMap::new(),
            unpinned_entries: LruCache::unbounded(),
            max_bytes: max_bytes.max(1),
            pinned_indices: HashSet::new(),
            resident_total_bytes: 0,
        }
    }
}
