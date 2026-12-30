//! Per-index backoff, probe-gate accounting and index bookkeeping.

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
    /// Drop this index's gate cooldown and probe backoff (`reset_index_state_for` uses this), so
    /// the next request gets a fresh probed attempt.
    pub fn clear_probe_cooldown_for(&mut self, index: usize) {
        clear_probe_cooldown(index);
        self.probe_blocked.remove(&index);
    }

    /// True while a video index waits out its `ProbeBlockedState` backoff after gate misses.
    /// Paces probe attempts only; the caller still treats the tile as outstanding work.
    pub fn probe_backoff_active(&self, index: usize, now: Instant) -> bool {
        self.probe_blocked
            .get(&index)
            .is_some_and(|state| now < state.next_probe_at)
    }

    /// True when `index` is currently tracked as gate-blocked (even if its backoff is due).
    pub fn is_probe_blocked(&self, index: usize) -> bool {
        self.probe_blocked.contains_key(&index) || probe_cooldown_active(index)
    }

    /// Clear `probe_blocked` and `video_revive`: a payload reached the texture cache, so gate-failure
    /// history and spent revive budget are obsolete. Leaving `probe_blocked` set kept
    /// `demand_outstanding` true for a resolved tile and woke the parked loop every pump interval.
    pub fn note_probe_succeeded(&mut self, index: usize) {
        self.probe_blocked.remove(&index);
        self.video_revive.remove(&index);
    }

    /// Record that the last attempt for `index` could not run its gated probe.
    /// Aligns the backoff deadline with any active global `VIDEO_PROBE_COOLDOWN` so waking up
    /// does not immediately bounce against an unexpired cooldown.
    pub fn note_probe_blocked(&mut self, index: usize) {
        let now = Instant::now();
        let state = self
            .probe_blocked
            .entry(index)
            .or_insert_with(|| ProbeBlockedState {
                misses: 0,
                next_probe_at: now,
            });
        state.note_miss(now);
        if let Some(cooldown_until) = probe_cooldown_deadline(index) {
            if cooldown_until > state.next_probe_at {
                state.next_probe_at = cooldown_until;
            }
        }
    }

    /// Drop every settled memo (`retry_state`, loading/loaded, cooldown, `probe_blocked`) so the tile
    /// can resolve fresh; `prefetch` re-entry and `grant_video_revive` call this.
    pub fn rearm_index(&mut self, index: usize) {
        self.reset_index_state_for(index);
        self.release_inflight(index);
    }

    /// Batch form of `rearm_index`; no filtering here (callers pass only the indices to reset,
    /// e.g. `prefetch` passes videos that left `probe_blocked`).
    pub fn rearm_indices<I>(&mut self, indices: I)
    where
        I: IntoIterator<Item = usize>,
    {
        for index in indices {
            self.rearm_index(index);
        }
    }

    /// Drop the video-revive history for `index` (e.g. when a replaced file is revived).
    pub fn clear_video_revive_for(&mut self, index: usize) {
        self.video_revive.remove(&index);
    }

    /// Record that `index` cannot be drawn: pin retry at the ceiling (prefetch/visible-retry skip
    /// it), drop in-flight/loaded bookkeeping, and pin videos at `VIDEO_THUMBNAIL_REVIVE_MAX` revives.
    /// "X card" state, cleared by a file-stamp change (app X-mark refresh -> `reset_index_state_for`,
    /// or [`Self::rearm_failed_indices`]) or a whole-loader clear; an unchanged file stays dead.
    pub fn mark_unloadable(&mut self, index: usize, path: &Path) {
        let now = Instant::now();
        let stamp = FileStamp::of_path(path);
        self.loading_indices.write().remove(&index);
        self.loaded_levels.write().remove(&index);
        self.probe_blocked.remove(&index);
        clear_probe_cooldown(index);
        self.retry_state.write().insert(
            index,
            RetryState {
                attempts: PRELOAD_RETRY_MAX_ATTEMPTS,
                next_retry_at: now,
                stamp,
                stamp_checked_at: now,
            },
        );
        if is_supported_video(path) {
            self.video_revive.insert(
                index,
                VideoReviveState {
                    revives: VIDEO_THUMBNAIL_REVIVE_MAX,
                    next_revive_at: now,
                },
            );
        }
        self.stats.images_pending = self.loading_indices.read().len();
    }

    /// Record that `index` produced no usable texture, keeping the bounded retry backoff intact
    /// so a corrupt file cannot spin the pump.
    pub fn register_upload_failure(&mut self, index: usize, path: &Path) {
        Self::register_decode_failure(
            &self.loaded_levels,
            &self.retry_state,
            index,
            FileStamp::of_path(path),
        );
    }

    /// Release a stranded dimension probe so the index can be probed again.
    pub fn drop_dim_pending(&mut self, index: usize) {
        self.dim_pending.remove(&index);
    }

    /// True once `index` reached `PRELOAD_RETRY_MAX_ATTEMPTS`. Images stay blocked until a file-stamp
    /// change; videos re-open via `grant_video_revive` (`demand_outstanding`/`retry_visible` handle it).
    pub fn retry_blocked(&self, index: usize) -> bool {
        self.retry_state
            .read()
            .get(&index)
            .is_some_and(|state| state.attempts >= PRELOAD_RETRY_MAX_ATTEMPTS)
    }

    /// True when `index` has permanently settled its retry budget (no further automatic retries
    /// or video-revive attempts will run). Images settle at `PRELOAD_RETRY_MAX_ATTEMPTS`; videos
    /// stay active while `video_revive` still has re-opens remaining.
    pub fn is_retry_settled(&self, index: usize, is_video: bool) -> bool {
        if !self.retry_blocked(index) {
            return false;
        }
        if !is_video {
            return true;
        }
        self.video_revive
            .get(&index)
            .is_some_and(|state| state.revives >= VIDEO_THUMBNAIL_REVIVE_MAX)
    }

    /// True while `index` is waiting out a post-failure backoff window before its next attempt.
    pub fn retry_waiting(&self, index: usize, now: Instant) -> bool {
        self.retry_state.read().get(&index).is_some_and(|state| {
            state.attempts < PRELOAD_RETRY_MAX_ATTEMPTS && now < state.next_retry_at
        })
    }

    /// Highest level the loader believes is loaded for `index` (may be set with no texture).
    pub fn loaded_level_for(&self, index: usize) -> Option<u32> {
        self.loaded_levels.read().get(&index).copied()
    }

    /// True while a request for `index` is in flight for the active generation.
    pub fn is_index_in_flight(&self, index: usize) -> bool {
        self.loading_indices.read().get(&index).copied() == Some(self.current_generation)
    }

    /// Snapshot of work for the caller's stall tracking:
    /// `(indices popped from the scheduler (decoding), indices awaiting a dimension probe)`.
    ///
    /// A request still queued in the priority queue is deliberately excluded: it is behind the
    /// screen's work by design, and the stale-work sweep must not reclaim it as if a decode had
    /// hung.
    pub fn decoding_index_snapshot(&self) -> (Vec<usize>, Vec<usize>) {
        let loading = self.loading_indices.read();
        let decoding = loading
            .keys()
            .copied()
            .filter(|index| !self.scheduler.contains(index))
            .collect();
        (decoding, self.dim_pending.iter().copied().collect())
    }

    /// Sync jump-tracking to an externally handled visible-index change (masonry scrollbar drags
    /// can jump far enough that the UI already repositioned). Only direction and position are
    /// recorded; pending decodes are kept because they still land in the cache for the return.
    pub fn sync_visible_index(&mut self, visible_index: usize) {
        let previous_index = self.last_visible_index;

        if visible_index > previous_index {
            self.scroll_direction = 1;
        } else if visible_index < previous_index {
            self.scroll_direction = -1;
        }

        self.last_visible_index = visible_index;
    }
}
