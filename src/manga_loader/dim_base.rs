//! Dimension probing: request queues, chunked/parked results, application, fallback seeding.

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

impl MangaLoader {
    /// `None` once the generation moved: folder switches must not keep the worker on obsolete probes.
    pub(crate) fn dim_request_ready(
        req: DimRequest,
        generation: &AtomicUsize,
    ) -> Option<DimRequest> {
        (req.generation == generation.load(Ordering::Acquire)).then_some(req)
    }

    /// Probe one batch on the dedicated dimension-worker thread (never `decode_pool`), streaming
    /// chunks to `dim_result_tx` and parking what the bounded channel refuses. Aborts when
    /// `dim_generation` moves (Home/End jump, list change); off-screen items sleep 2ms while
    /// urgent decodes run, and unprobeable off-screen videos go to `deferred` (no fake dims).
    pub(crate) fn run_dim_request(
        req: DimRequest,
        dim_result_tx: &Sender<DimResult>,
        dim_generation: &AtomicUsize,
        parked: &mut std::collections::VecDeque<DimResult>,
        urgent_decode_active: &dyn Fn() -> bool,
    ) {
        let mut out: Vec<(usize, u32, u32, MangaMediaType)> =
            Vec::with_capacity(DIM_RESULT_CHUNK_SIZE.min(req.items.len()));
        let mut fallback: Vec<usize> = Vec::new();
        let mut deferred: Vec<usize> = Vec::new();
        let mut last_flush = Instant::now();
        let flush_interval = Duration::from_millis(120);

        let flush_out = |out: &mut Vec<(usize, u32, u32, MangaMediaType)>,
                         fallback: &mut Vec<usize>,
                         parked: &mut std::collections::VecDeque<DimResult>|
         -> bool {
            if out.is_empty() {
                return true;
            }
            if req.generation != dim_generation.load(Ordering::Acquire) {
                out.clear();
                fallback.clear();
                return false;
            }
            out.sort_unstable_by_key(|(idx, _, _, _)| *idx);
            let chunk = DimResult {
                generation: req.generation,
                items: std::mem::take(out),
                fallback: std::mem::take(fallback),
                deferred: Vec::new(),
            };
            Self::queue_dim_chunk(dim_result_tx, chunk, parked) != DimSend::Disconnected
        };

        for (idx, path) in req.items {
            if req.generation != dim_generation.load(Ordering::Acquire) {
                return;
            }
            if !req.is_visible && urgent_decode_active() {
                std::thread::sleep(Duration::from_millis(2));
                if req.generation != dim_generation.load(Ordering::Acquire) {
                    return;
                }
            }

            let is_video = is_supported_video(&path);
            let is_image = is_supported_image(&path);
            if !is_video && !is_image {
                continue;
            }

            let media_type = if is_video {
                MangaMediaType::Video
            } else {
                MangaMediaType::StaticImage
            };

            // Diag breadcrumb so a hung probe names the file (same role as the decode path's).
            crate::diag::note_file(idx, "dim-probe", || {
                format!(
                    "idx={} file={} bytes={} kind={}",
                    idx,
                    diag_file_label(&path),
                    std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0),
                    if is_video { "video" } else { "image" }
                )
            });

            let dims = if is_video {
                // Urgent decodes active: off-screen video probes take only real non-gstreamer
                // metadata, else defer (released from `dim_pending`, no fake 16:9 fallback).
                if !req.is_visible && urgent_decode_active() {
                    match Self::probe_video_dimensions_cheap_real(&path) {
                        Some((w, h)) => Some((w, h)),
                        None => {
                            deferred.push(idx);
                            continue;
                        }
                    }
                } else {
                    match Self::probe_video_dimensions_with_defer(idx, &path, !req.is_visible) {
                        Ok(dims) => dims,
                        Err(()) => {
                            deferred.push(idx);
                            continue;
                        }
                    }
                }
            } else {
                Self::probe_image_dimensions_cached(&path, &req.metadata_options)
            };

            let (w, h, is_fallback) = if let Some((w, h)) = dims {
                (w, h, false)
            } else if is_video {
                let fb =
                    Self::fallback_video_dimensions(&path).unwrap_or(FALLBACK_VIDEO_DIMENSIONS);
                (fb.0, fb.1, true)
            } else {
                (
                    FALLBACK_IMAGE_DIMENSIONS.0,
                    FALLBACK_IMAGE_DIMENSIONS.1,
                    true,
                )
            };

            out.push((idx, w, h, media_type));
            if is_fallback {
                fallback.push(idx);
            }

            // Stream completed chunks incrementally so masonry warmup progress never stalls
            // behind a long batch of slow video probes.
            if out.len() >= DIM_RESULT_CHUNK_SIZE || last_flush.elapsed() >= flush_interval {
                if !flush_out(&mut out, &mut fallback, parked) {
                    return;
                }
                last_flush = Instant::now();
            }
        }

        if !flush_out(&mut out, &mut fallback, parked) {
            return;
        }

        if !deferred.is_empty() && req.generation == dim_generation.load(Ordering::Acquire) {
            let chunk = DimResult {
                generation: req.generation,
                items: Vec::new(),
                fallback: Vec::new(),
                deferred,
            };
            let _ = Self::queue_dim_chunk(dim_result_tx, chunk, parked);
        }
    }

    /// Hand one chunk over, or park it in `parked` for the next pass. Never discards while the
    /// receiver lives: a dropped chunk strands `dim_pending` and re-probes via gstreamer.
    pub(crate) fn queue_dim_chunk(
        dim_result_tx: &Sender<DimResult>,
        mut chunk: DimResult,
        parked: &mut std::collections::VecDeque<DimResult>,
    ) -> DimSend {
        // Keep order: a later chunk must not overtake one still parked.
        if !parked.is_empty() {
            parked.push_back(chunk);
            return DimSend::Parked;
        }

        for _ in 0..DIM_RESULT_SEND_MAX_ATTEMPTS {
            crate::diag::count(crate::diag::Counter::DimAttempts, 1);
            match dim_result_tx.try_send(chunk) {
                Ok(()) => {
                    crate::diag::count(crate::diag::Counter::DimChunks, 1);
                    return DimSend::Flushed;
                }
                Err(TrySendError::Full(returned)) => {
                    chunk = returned;
                    std::thread::sleep(Duration::from_millis(DIM_RESULT_SEND_RETRY_SLEEP_MS));
                }
                Err(TrySendError::Disconnected(_)) => return DimSend::Disconnected,
            }
        }

        crate::diag::count(crate::diag::Counter::DimParked, 1);
        parked.push_back(chunk);
        DimSend::Parked
    }

    /// Re-emit parked chunks FIFO until the channel fills; a refused chunk goes to front (`Parked`).
    pub(crate) fn flush_parked_dim_chunks(
        dim_result_tx: &Sender<DimResult>,
        parked: &mut std::collections::VecDeque<DimResult>,
    ) -> DimSend {
        while let Some(chunk) = parked.pop_front() {
            match dim_result_tx.try_send(chunk) {
                Ok(()) => crate::diag::count(crate::diag::Counter::DimFlushed, 1),
                Err(TrySendError::Full(returned)) => {
                    parked.push_front(returned);
                    return DimSend::Parked;
                }
                Err(TrySendError::Disconnected(_)) => {
                    crate::diag::count(crate::diag::Counter::DimDropped, parked.len() as u64 + 1);
                    parked.clear();
                    return DimSend::Disconnected;
                }
            }
        }

        DimSend::Flushed
    }

    /// Handle-only loader: no worker threads. Paired channels let tests inject dimension
    /// results and read what `demand`/`prime`/`retry_visible` enqueued.
    #[cfg(test)]
    pub(crate) fn without_workers() -> Self {
        let channels = LoaderChannels::bounded();
        let (scheduler, _wake_rx) = WorkQueue::new();

        Self {
            scheduler: Arc::clone(&scheduler),
            result_rx: channels.result_rx,
            loading_indices: Arc::new(RwLock::new(HashMap::new())),
            loaded_levels: Arc::new(RwLock::new(HashMap::new())),
            retry_state: Arc::new(RwLock::new(HashMap::new())),
            probe_blocked: HashMap::new(),
            video_revive: HashMap::new(),
            dimension_cache: HashMap::new(),
            fallback_dimension_indices: HashSet::new(),
            dim_request_tx: channels.dim_request_tx,
            dim_background_request_tx: channels.dim_background_request_tx,
            dim_result_rx: channels.dim_result_rx,
            dim_pending: HashSet::new(),
            shutdown: Arc::new(AtomicBool::new(false)),
            scroll_direction: 1,
            last_visible_index: 0,
            generation: Arc::new(AtomicUsize::new(0)),
            current_generation: 0,
            dim_generation: Arc::new(AtomicUsize::new(0)),
            current_dim_generation: 0,
            stats: LoaderStats::default(),
            visible_page_count: 1,
            strip_visible_item_equivalent: None,
            cache_capacity_last: MANGA_CACHE_MIN_ENTRIES,
            last_layout: MangaLayoutMode::LongStrip,
            last_visible_indices_count: 1,
            last_masonry_rows: 2,
            metadata_options: crate::image_metadata::MetadataOptions::default(),
            probe: Some(LoaderProbe {
                scheduler,
                dim_requests: channels.dim_request_rx,
                dim_background_requests: channels.dim_background_request_rx,
                dim_results: channels.dim_result_tx,
            }),
        }
    }

    /// Enqueue foreground-channel dimension probes for visible indices (`is_visible = true`, max
    /// `DIM_REQUEST_BATCH_SIZE`); `dim_pending` is marked only when the send succeeds.
    pub(crate) fn queue_visible_dimension_indices(
        &mut self,
        image_list: &[PathBuf],
        visible_indices: &[usize],
    ) {
        if visible_indices.is_empty() || image_list.is_empty() {
            return;
        }

        let mut items: Vec<(usize, PathBuf)> = Vec::new();
        for &idx in visible_indices {
            if items.len() >= DIM_REQUEST_BATCH_SIZE {
                break;
            }
            if self.dimension_cache.contains_key(&idx) || self.dim_pending.contains(&idx) {
                continue;
            }
            let Some(path) = image_list.get(idx) else {
                continue;
            };
            if !is_supported_image(path) && !is_supported_video(path) {
                continue;
            }
            items.push((idx, path.clone()));
        }

        if items.is_empty() {
            return;
        }

        let indices: Vec<usize> = items.iter().map(|(i, _)| *i).collect();
        if self
            .dim_request_tx
            .try_send(DimRequest {
                generation: self.current_dim_generation,
                is_visible: true,
                metadata_options: self.metadata_options,
                items,
            })
            .is_ok()
        {
            for idx in indices {
                self.dim_pending.insert(idx);
            }
        }
    }

    /// Enqueue a bounded foreground-channel probe batch for `[start, end)` (non-blocking, sent
    /// `is_visible: false`); results are applied by `take`/`apply_dimension_results`.
    pub(crate) fn queue_dimension_range(
        &mut self,
        image_list: &[PathBuf],
        start: usize,
        end: usize,
    ) {
        self.enqueue_dimension_range(image_list, start, end, self.dim_request_tx.clone());
    }

    /// Enqueue background-channel dimension probes for `[start, end)` (non-interactive masonry
    /// warm-up). The worker drains this channel only when no urgent decode is queued/in-flight.
    pub(crate) fn queue_background_dimension_range(
        &mut self,
        image_list: &[PathBuf],
        start: usize,
        end: usize,
    ) {
        self.enqueue_dimension_range(
            image_list,
            start,
            end,
            self.dim_background_request_tx.clone(),
        );
    }

    pub(crate) fn enqueue_dimension_range(
        &mut self,
        image_list: &[PathBuf],
        start: usize,
        end: usize,
        request_tx: Sender<DimRequest>,
    ) {
        let end = end.min(image_list.len());
        if start >= end {
            return;
        }

        // Bounded batch: skip cached/pending/unsupported; mark `dim_pending` only on send success.
        let mut items: Vec<(usize, PathBuf)> = Vec::new();
        for idx in start..end {
            if items.len() >= DIM_REQUEST_BATCH_SIZE {
                break;
            }

            if self.dimension_cache.contains_key(&idx) || self.dim_pending.contains(&idx) {
                continue;
            }

            let path = match image_list.get(idx) {
                Some(p) => p.clone(),
                None => continue,
            };

            if !is_supported_image(&path) && !is_supported_video(&path) {
                continue;
            }

            items.push((idx, path));
        }

        if items.is_empty() {
            return;
        }

        let indices: Vec<usize> = items.iter().map(|(i, _)| *i).collect();
        match request_tx.try_send(DimRequest {
            generation: self.current_dim_generation,
            is_visible: false,
            metadata_options: self.metadata_options,
            items,
        }) {
            Ok(()) => {
                for idx in indices {
                    self.dim_pending.insert(idx);
                }
            }
            Err(TrySendError::Full(_)) => {
                // Mailbox full: nothing is marked pending, so a later pass retries.
            }
            Err(TrySendError::Disconnected(_)) => {
                // Worker gone; ignore the warm-up request (index not marked pending).
            }
        }
    }

    /// Background metadata warm-up for `[start, end)`: queues probes and, when
    /// `fallback_seed_max > 0`, seeds the stall-recovery fallback dimensions.
    /// Returns how many fallback entries were seeded.
    pub fn warm_dimensions_background(
        &mut self,
        image_list: &[PathBuf],
        start: usize,
        end: usize,
        fallback_seed_max: usize,
    ) -> usize {
        self.queue_background_dimension_range(image_list, start, end);
        if fallback_seed_max == 0 {
            0
        } else {
            self.seed_fallback_dimensions_for_range(image_list, start, end, fallback_seed_max)
        }
    }

    /// Drain up to `max_messages` dimension results into `dimension_cache`; returns changed
    /// indices. Stale results only release `dim_pending`; fallbacks never overwrite real dims.
    pub(crate) fn apply_dimension_results(&mut self, max_messages: usize) -> Vec<usize> {
        let mut updated: Vec<usize> = Vec::new();

        for _ in 0..max_messages {
            let res = match self.dim_result_rx.try_recv() {
                Ok(r) => r,
                Err(_) => break,
            };

            // Stale (cancel/clear or Home/End jump): drop without applying but release `dim_pending`.
            let active_dim_gen = self.current_dim_generation.max(self.current_generation);
            if res.generation != active_dim_gen {
                for (idx, _, _, _) in res.items {
                    self.dim_pending.remove(&idx);
                }
                for idx in res.deferred {
                    self.dim_pending.remove(&idx);
                }
                continue;
            }

            for idx in res.deferred {
                self.dim_pending.remove(&idx);
            }

            let fallback_set: HashSet<usize> = res.fallback.into_iter().collect();

            for (idx, raw_w, raw_h, mt) in res.items {
                // Unsanitized header dims poison layout and can clamp the request target to 1.
                let sanitized = sanitize_probed_dimensions(raw_w, raw_h);
                let is_fallback = fallback_set.contains(&idx) || sanitized.is_none();
                let (w, h) = probed_or_fallback_dimensions(sanitized, mt);
                // Never let a synthetic fallback overwrite an already-probed real dimension.
                if is_fallback
                    && self.dimension_cache.contains_key(&idx)
                    && !self.fallback_dimension_indices.contains(&idx)
                {
                    self.dim_pending.remove(&idx);
                    continue;
                }
                let changed =
                    self.dimension_cache
                        .get(&idx)
                        .map_or(true, |(old_w, old_h, old_mt)| {
                            if *old_w == w && *old_h == h && *old_mt == mt {
                                return false;
                            }

                            // Ignore tiny video-size jitter from probes (masonry relayout churn).
                            if *old_mt == MangaMediaType::Video && mt == MangaMediaType::Video {
                                let width_delta = old_w.abs_diff(w);
                                let height_delta = old_h.abs_diff(h);
                                if width_delta <= 2 && height_delta <= 2 {
                                    let old_aspect = *old_w as f32 / (*old_h).max(1) as f32;
                                    let new_aspect = w as f32 / h.max(1) as f32;
                                    if (old_aspect - new_aspect).abs() <= 0.003 {
                                        return false;
                                    }
                                }
                            }

                            true
                        });

                if is_fallback {
                    self.fallback_dimension_indices.insert(idx);
                } else {
                    self.fallback_dimension_indices.remove(&idx);
                }

                if changed {
                    self.dimension_cache.insert(idx, (w, h, mt));
                    updated.push(idx);
                }

                self.dim_pending.remove(&idx);
            }
        }

        updated
    }

    /// Seed `FALLBACK_*` dims for up to `max_items` uncached supported items in `[start, end)`,
    /// marking `fallback_dimension_indices` (real decode/probe results overwrite later). Every
    /// visited index is cleared from `dim_pending` so a stalled probe cannot block re-queueing.
    pub(crate) fn seed_fallback_dimensions_for_range(
        &mut self,
        image_list: &[PathBuf],
        start: usize,
        end: usize,
        max_items: usize,
    ) -> usize {
        if max_items == 0 || image_list.is_empty() {
            return 0;
        }

        let end = end.min(image_list.len());
        if start >= end {
            return 0;
        }

        let mut seeded = 0usize;

        for idx in start..end {
            if seeded >= max_items {
                break;
            }

            let Some(path) = image_list.get(idx) else {
                self.dim_pending.remove(&idx);
                continue;
            };

            let is_video = is_supported_video(path);
            let is_image = is_supported_image(path);

            if !is_video && !is_image {
                self.dim_pending.remove(&idx);
                continue;
            }

            if self.dimension_cache.contains_key(&idx) {
                self.dim_pending.remove(&idx);
                continue;
            }

            let fallback = if is_video {
                (
                    FALLBACK_VIDEO_DIMENSIONS.0,
                    FALLBACK_VIDEO_DIMENSIONS.1,
                    MangaMediaType::Video,
                )
            } else {
                (
                    FALLBACK_IMAGE_DIMENSIONS.0,
                    FALLBACK_IMAGE_DIMENSIONS.1,
                    MangaMediaType::StaticImage,
                )
            };

            self.dimension_cache.insert(idx, fallback);
            self.fallback_dimension_indices.insert(idx);
            self.dim_pending.remove(&idx);
            seeded = seeded.saturating_add(1);
        }

        seeded
    }
}
