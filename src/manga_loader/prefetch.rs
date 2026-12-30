//! Prefetch pass: windows, capacity hint, jump prime, enqueue/merge, retarget, trim.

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
    /// Preload counts `(ahead, behind)` in items from `visible_page_count` (min 1).
    pub(crate) fn calculate_preload_counts(&self) -> (usize, usize) {
        let visible_items = self.visible_page_count.max(1);
        let ahead = visible_items
            .saturating_mul(PRELOAD_LOOK_AHEAD_MULTIPLIER)
            .clamp(MIN_PRELOAD_AHEAD, MAX_PRELOAD_AHEAD);
        let behind = visible_items
            .saturating_mul(PRELOAD_LOOK_BEHIND_MULTIPLIER)
            .clamp(MIN_PRELOAD_BEHIND, MAX_PRELOAD_BEHIND);

        (ahead, behind)
    }

    /// Strip counts `(behind, ahead)`: `ceil(visible × multiplier)`, min 1 each. Tuple order is
    /// the opposite of `effective_preload_counts`/`calculate_preload_counts` (`(ahead, behind)`).
    pub(crate) fn strip_window_counts(visible_item_equivalent: f32) -> (usize, usize) {
        let visible = visible_item_equivalent.max(1.0);
        let behind = (visible * STRIP_PRELOAD_LOOK_BEHIND_MULTIPLIER)
            .ceil()
            .max(1.0) as usize;
        let ahead = (visible * STRIP_PRELOAD_LOOK_AHEAD_MULTIPLIER)
            .ceil()
            .max(1.0) as usize;

        (behind, ahead)
    }

    /// (ahead, behind) preload counts for the current layout signal, direction-agnostic.
    pub(crate) fn effective_preload_counts(&self) -> (usize, usize) {
        match self.strip_visible_item_equivalent {
            Some(visible_item_equivalent) => {
                let (behind, ahead) = Self::strip_window_counts(visible_item_equivalent);
                (ahead, behind)
            }
            None => self.calculate_preload_counts(),
        }
    }

    /// Probe window `(behind, ahead)` around `demand.anchor_index`, scroll-biased. Grid: forward
    /// `max(visible×2, rows×8)`, backward `max(visible, rows×4)`, capped 384×rows / 768×rows;
    /// strip: fractional look window.
    pub(crate) fn probe_window(demand: &Demand<'_>) -> (usize, usize) {
        if demand.layout.is_grid() {
            let rows = demand.masonry_rows.clamp(2, 100);
            let directional_visible = demand.visible_indices.len().max(1);
            let forward = directional_visible
                .saturating_mul(2)
                .max(rows.saturating_mul(8));
            let backward = directional_visible.max(rows.saturating_mul(4));
            let max_behind = 384usize.saturating_mul(rows);
            let max_ahead = 768usize.saturating_mul(rows);

            if demand.moving_up {
                (forward.min(max_behind), backward.min(max_ahead))
            } else {
                (backward.min(max_behind), forward.min(max_ahead))
            }
        } else {
            let visible_item_equivalent = demand
                .strip_visible_item_equivalent
                .unwrap_or(demand.visible_indices.len() as f32);
            let (look_backward, look_forward) = Self::strip_window_counts(visible_item_equivalent);

            if demand.moving_up {
                (look_forward, look_backward)
            } else {
                (look_backward, look_forward)
            }
        }
    }

    /// Capacity hint (not an eviction bound: the cache evicts by bytes): grid `visible×(3+rows)×zoom`
    /// (byte-clamped), strip `visible×5×zoom`; `preserve_recent_cache` floors at 7/8 of previous
    /// target (or visible count).
    pub(crate) fn cache_capacity_target(
        visible_indices_count: usize,
        demand: &Demand<'_>,
    ) -> usize {
        let visible = demand.visible_page_count.max(visible_indices_count).max(1);
        let mut target = if demand.layout.is_grid() {
            let rows = demand.masonry_rows.clamp(2, 100);
            let zoom_factor = if demand.zoom <= 0.35 {
                4
            } else if demand.zoom <= 0.55 {
                3
            } else if demand.zoom <= 0.80 {
                2
            } else {
                1
            };
            let density_factor = 3 + rows;

            visible
                .saturating_mul(density_factor)
                .saturating_mul(zoom_factor)
                .clamp(MANGA_CACHE_MIN_ENTRIES, MANGA_CACHE_MAX_ENTRIES)
        } else {
            let zoom_factor = if demand.zoom <= 0.45 {
                3
            } else if demand.zoom <= 0.75 {
                2
            } else {
                1
            };

            visible
                .saturating_mul(5)
                .saturating_mul(zoom_factor)
                .clamp(MANGA_CACHE_MIN_ENTRIES, 512)
        };

        if demand.layout.is_grid() {
            // Byte-aware clamp: oversized textures must not inflate the entry-count target.
            // 1.5 x RGBA is the decode+texture peak per entry.
            let est_side = demand.target_texture_side.max(1) as usize;
            let est_bytes_per_texture = est_side
                .saturating_mul(est_side)
                .saturating_mul(4)
                .saturating_mul(3)
                / 2;
            let budget_bytes = if demand.navigation_active {
                MASONRY_CACHE_BUDGET_BYTES_NAV
            } else {
                MASONRY_CACHE_BUDGET_BYTES_IDLE
            };
            let byte_limited_capacity = (budget_bytes / est_bytes_per_texture.max(1))
                .clamp(MANGA_CACHE_MIN_ENTRIES, MANGA_CACHE_MAX_ENTRIES);
            let keep_floor = demand
                .visible_indices
                .len()
                .max(1)
                .max(demand.masonry_rows.clamp(2, 100).saturating_mul(4));
            target = target.min(byte_limited_capacity.max(keep_floor));
        }

        // Retain floor: preserving keeps >= 7/8 of the previous target (or visible count).
        if demand.preserve_recent_cache {
            let retain_floor = demand
                .previous_cache_capacity
                .saturating_mul(7)
                .saturating_div(8)
                .max(demand.visible_indices.len().max(1));
            target = target.max(retain_floor);
        }

        target
    }

    /// Strip-window (behind, ahead) for a fractional viewport coverage signal.
    pub fn strip_window_for_visible_equivalent(visible_item_equivalent: f32) -> (usize, usize) {
        Self::strip_window_counts(visible_item_equivalent)
    }

    /// Jump-prime window `(behind, ahead)` from the last demand's `last_*` layout fields.
    pub(crate) fn prime_window(&self) -> (usize, usize) {
        if self.last_layout.is_grid() {
            let rows = self.last_masonry_rows.clamp(2, 100);
            let visible = self.last_visible_indices_count.max(1);
            (
                visible.max(rows.saturating_mul(4)),
                visible.saturating_mul(2).max(rows.saturating_mul(8)),
            )
        } else {
            Self::strip_window_counts(self.strip_visible_item_equivalent.unwrap_or(1.0))
        }
    }

    /// Load a navigation destination (`index` clamped) before it arrives: `prime_window` probes
    /// plus a retarget-less `prefetch` anchored at it (`PRIORITY_JUMP_TARGET`); adds work without
    /// touching the queue's current screen order, no demand cache plan.
    pub fn prime(
        &mut self,
        image_list: &[PathBuf],
        index: usize,
        max_texture_side: u32,
        target_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        force_triangle_filters: bool,
    ) {
        let index = index.min(image_list.len().saturating_sub(1));
        let (behind, ahead) = self.prime_window();
        let start = index.saturating_sub(behind);
        let end = index.saturating_add(ahead).min(image_list.len());
        self.queue_dimension_range(image_list, start, end);
        let target_texture_side =
            Self::quantize_target_texture_side(target_texture_side, max_texture_side);
        self.rearm_failed_in_window(image_list, start, end);
        // No `visible`, `retarget: false`: `anchor` is the only on-screen tile and nothing is
        // re-keyed or dropped.
        let screen = ScreenView {
            visible: &[],
            anchor: index,
            moving_up: false,
            screen_items: self.visible_page_count.max(1),
            retarget: false,
        };
        self.prefetch(
            image_list,
            &screen,
            max_texture_side,
            target_texture_side,
            downscale_filter,
            gif_filter,
            force_triangle_filters,
        );
    }

    /// Apply one screen view: retarget/window update, drop or re-arm left-window indices, revive
    /// due videos, then enqueue missing decodes (visible first, then window order) under the
    /// in-flight cap and trim overflow. `screen.anchor` is not clamped to `image_list.len()`.
    pub(crate) fn prefetch(
        &mut self,
        image_list: &[PathBuf],
        screen: &ScreenView<'_>,
        max_texture_side: u32,
        target_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        force_triangle_filters: bool,
    ) {
        if image_list.is_empty() {
            return;
        }

        // Deliberately unclamped: callers may describe an anchor past the end of this list.
        // `visible_index` still drives direction/preload window, and the window below covers
        // `anchor.saturating_sub(behind)..len` — empty only once `anchor >= len + behind`.
        let visible_index = screen.anchor;
        let target_texture_side =
            Self::quantize_target_texture_side(target_texture_side, max_texture_side);
        let (request_downscale_filter, request_gif_filter) = if force_triangle_filters {
            (FilterType::Triangle, FilterType::Triangle)
        } else {
            (downscale_filter, gif_filter)
        };

        // Retarget first so dropped entries release `loading_indices` before the in-flight cap
        // counts them. On-screen tiles already outrank speculative ones; jumps need no special case.
        if screen.retarget {
            self.retarget_pending(screen);
        }

        // Scroll direction from anchor movement; an equal anchor keeps the previous direction.
        let prev_visible_index = self.last_visible_index;
        if visible_index > prev_visible_index {
            self.scroll_direction = 1; // Scrolling down
        } else if visible_index < prev_visible_index {
            self.scroll_direction = -1; // Scrolling up
        }
        self.last_visible_index = visible_index;

        // Direction bias: scrolling up swaps the counts so the 2x lookahead extends toward lower indices.
        let (base_ahead, base_behind) = self.effective_preload_counts();

        let ahead = if self.scroll_direction > 0 {
            base_ahead
        } else {
            base_behind
        };
        let behind = if self.scroll_direction > 0 {
            base_behind
        } else {
            base_ahead
        };

        let start_idx = visible_index.saturating_sub(behind);
        let end_idx = visible_index
            .saturating_add(ahead)
            .saturating_add(1)
            .min(image_list.len());

        let visible_rank = screen.visible_rank();
        // Indices outside the window (and not visible in Masonry) start fresh: cooldown and
        // `probe_blocked` drop, and videos (spent budget = gate misses, not a bad file) re-arm;
        // images keep their spent budget (real decode failure).
        clear_probe_cooldowns_outside_visible(start_idx, end_idx, &visible_rank);
        let mut reentered: Vec<usize> = Vec::new();
        if !self.probe_blocked.is_empty() {
            let (start, end) = (start_idx, end_idx);
            let in_window =
                |index: usize| (index >= start && index < end) || visible_rank.contains_key(&index);
            reentered = self
                .probe_blocked
                .keys()
                .copied()
                .filter(|&index| !in_window(index))
                .collect();
            self.probe_blocked.retain(|&index, _| in_window(index));
        }
        reentered.retain(|index| {
            image_list
                .get(*index)
                .is_some_and(|path| is_supported_video(path))
        });
        self.rearm_indices(reentered);
        // Revive spent-budget videos in window/visible set once the widening revive delay elapses.
        self.revive_spent_video_thumbnails(image_list, screen.visible, start_idx, end_idx);

        // Collect indices needing a load with priority. Iterate `screen.visible` first so
        // non-contiguous Masonry tiles (e.g. shorter columns still visible after `End`) survive even
        // outside `start_idx..end_idx`; `seen` dedups against the off-screen window iterated next.
        let mut requests: Vec<(i32, LoadRequest)> = Vec::new();
        let generation = self.current_generation;
        let now = Instant::now();
        let mut seen: HashSet<usize> = HashSet::with_capacity(
            screen
                .visible
                .len()
                .saturating_add(end_idx.saturating_sub(start_idx)),
        );

        {
            let loading = self.loading_indices.read();
            let loaded = self.loaded_levels.read();
            let retry = self.retry_state.read();

            let mut consider_index = |idx: usize| {
                if idx >= image_list.len() || !seen.insert(idx) {
                    return;
                }

                let request_target_texture_side = self.limit_target_texture_side_for_index(
                    idx,
                    target_texture_side,
                    max_texture_side,
                );

                let is_image = is_supported_image(&image_list[idx]);
                let is_video = is_supported_video(&image_list[idx]);
                if !is_image && !is_video {
                    return;
                }

                // On-screen tiles own the negative band (in the order the viewport will need
                // them); the rest is speculative and ordered by distance from the viewport.
                let priority = screen.priority_for(idx, &visible_rank);

                // Loading for this generation: promote a queued on-screen tile via `touch`
                // (no-op for an already-running decode), then skip. Loaded at >= target: skip.
                if loading.get(&idx).copied() == Some(generation) {
                    if priority < PRIORITY_OFF_SCREEN_BASE && self.scheduler.touch(&idx, priority) {
                        self.scheduler.wake();
                    }
                    return;
                }
                if loaded
                    .get(&idx)
                    .is_some_and(|side| *side >= request_target_texture_side)
                {
                    return;
                }

                if let Some(retry_state) = retry.get(&idx) {
                    let retry_due = now >= retry_state.next_retry_at;
                    if retry_state.attempts >= PRELOAD_RETRY_MAX_ATTEMPTS || !retry_due {
                        return;
                    }
                }

                // Gate-blocked video: wait out the probe backoff instead of burning attempts.
                if self
                    .probe_blocked
                    .get(&idx)
                    .is_some_and(|state| now < state.next_probe_at)
                {
                    return;
                }

                requests.push((
                    priority,
                    LoadRequest {
                        generation,
                        metadata_options: self.metadata_options,
                        index: idx,
                        path: image_list[idx].clone(),
                        max_texture_side,
                        target_texture_side: request_target_texture_side,
                        downscale_filter: request_downscale_filter,
                        gif_filter: request_gif_filter,
                        queued_at: Instant::now(),
                        allow_vertical_tiling: !self.last_layout.is_grid(),
                    },
                ));
            };

            for &idx in screen.visible {
                consider_index(idx);
            }
            for idx in start_idx..end_idx {
                consider_index(idx);
            }
        }

        // WorkQueue never refuses a submit (an old bounded channel wedged visible tiles behind
        // scroll bursts); it orders by priority, so enqueuing a visible tile schedules it next.
        // In-flight cap: `loading_indices` <= max(prefetch window, 2 × decode threads), so a
        // sliding window cannot accumulate a decode per step (`loads:57` in the crash log).
        // Visible-band entries (`priority < PRIORITY_OFF_SCREEN_BASE`, jump targets too) are exempt.
        let window = end_idx.saturating_sub(start_idx);
        let max_inflight = window.max(decode_worker_thread_count().saturating_mul(2));
        let mut inflight = self.loading_indices.read().len();

        requests.sort_by_key(|(priority, _)| *priority);
        for (priority, req) in requests {
            let exempt = priority < PRIORITY_OFF_SCREEN_BASE;
            if inflight >= max_inflight && !exempt {
                continue;
            }
            let is_new = self.enqueue_load(priority, req);
            if is_new {
                inflight = inflight.saturating_add(1);
            }
        }

        // `trim_pending_loads` is the hard 512-entry insurance behind the keep window: drops the
        // lowest-urgency (highest numeric priority) tail first, re-requested if the viewport returns.
        self.trim_pending_loads();

        self.stats.images_pending = self.loading_indices.read().len();
    }

    /// Queue one decode for `request.index`; returns `true` when the queue gained a new entry (a
    /// re-request merges into the queued entry via `merge_load_request`, never a second decode).
    ///
    /// `loading_indices[index]` is written to `req.generation` *before* `scheduler.submit()` wakes
    /// the coordinator, so a fast completion cannot race the insert and strand `index` as loading;
    /// a stale generation returns `false` without touching either structure.
    pub(crate) fn enqueue_load(&self, priority: i32, request: LoadRequest) -> bool {
        let index = request.index;
        let req_generation = request.generation;
        {
            let mut loading = self.loading_indices.write();
            if self.generation.load(Ordering::SeqCst) != req_generation {
                return false;
            }
            loading.insert(index, req_generation);
        }
        self.scheduler
            .submit(index, priority, request, Self::merge_load_request)
    }

    /// Merge a re-request into the queued entry for the same index: updates generation, LOD sides,
    /// filters and tiling; keeps the larger `target_texture_side` and earlier `queued_at` (traces
    /// measure from first enqueue). `path` and `metadata_options` keep the queued values.
    fn merge_load_request(existing: &mut LoadRequest, new: LoadRequest) {
        existing.generation = new.generation;
        existing.max_texture_side = new.max_texture_side;
        // Keep the sharper target: a LOD downgrade while navigating must not cancel a decode
        // that was already requested at a higher side, or the tile would re-decode the moment
        // navigation settles.
        existing.target_texture_side = existing.target_texture_side.max(new.target_texture_side);
        existing.downscale_filter = new.downscale_filter;
        existing.gif_filter = new.gif_filter;
        existing.allow_vertical_tiling = new.allow_vertical_tiling;
        existing.queued_at = existing.queued_at.min(new.queued_at);
    }

    /// Re-key queued decodes from `screen` and drop entries outside its keep window (the
    /// "what is on screen always wins" heartbeat): freshly visible tiles jump speculative work,
    /// left-behind tiles are demoted below anything on screen (`<= PRIORITY_URGENT_RETRY` entries
    /// keep their priority). Returns how many entries changed priority.
    pub fn retarget_pending(&mut self, screen: &ScreenView<'_>) -> usize {
        if !screen.retarget {
            return 0;
        }

        // `effective_preload_counts` returns `(ahead, behind)`; `keep_window` takes `(behind, ahead)`.
        // Keep window is a superset of the prefetch window, so retarget cannot drop this pass's work.
        let (ahead, behind) = self.effective_preload_counts();
        let (keep_start, keep_end) = screen.keep_window(behind, ahead);
        let rank = screen.visible_rank();

        let outcome = self.scheduler.rekey(|index, priority, _touched_at| {
            let on_screen = rank.contains_key(index);
            if !on_screen && !(*index >= keep_start && *index < keep_end) {
                return None;
            }
            // Already at or beyond PRIORITY_URGENT_RETRY (visible repair): keep, never downgrade.
            if priority <= PRIORITY_URGENT_RETRY {
                return Some(priority);
            }
            Some(screen.priority_for(*index, &rank))
        });

        let dropped = outcome.dropped.len();
        for index in outcome.dropped {
            // Dropped: clear its matching-generation in-flight marker or no later pass could re-request it.
            Self::clear_loading_if_generation(
                &self.loading_indices,
                index,
                self.current_generation,
            );
        }
        if dropped > 0 {
            self.stats.images_pending = self.loading_indices.read().len();
            crate::diag::trace(
                "drop-far",
                &format!(
                    "n={} keep={}..{} visible={}..{}",
                    dropped,
                    keep_start,
                    keep_end,
                    screen.visible_span().0,
                    screen.visible_span().1
                ),
            );
        }

        outcome.rekeyed
    }

    /// Drop the lowest-priority queued decodes past [`MAX_PENDING_REQUESTS`].
    pub(crate) fn trim_pending_loads(&mut self) {
        if self.scheduler.len() <= MAX_PENDING_REQUESTS {
            return;
        }
        for index in self.scheduler.trim_to(MAX_PENDING_REQUESTS) {
            Self::clear_loading_if_generation(
                &self.loading_indices,
                index,
                self.current_generation,
            );
        }
        self.stats.images_pending = self.loading_indices.read().len();
    }

    /// Decodes queued but not yet handed to a worker.
    pub fn pending_loads(&self) -> usize {
        self.scheduler.len()
    }
}
