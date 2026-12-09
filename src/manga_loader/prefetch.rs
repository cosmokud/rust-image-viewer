//! Preload/prefetch window maths.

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
    /// Preload counts (ahead, behind) from the applied visible-item signal.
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

    /// Dimension-probe window around the anchor, biased by scroll direction.
    /// Grid layouts get row-scaled 384/768 caps; strip gets its fractional look window.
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

    /// Entry-count capacity target: visible density × zoom tier, byte-clamped for grid layouts.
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

    /// Jump-prime window (behind, ahead) for a destination far from the current demand.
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

    /// Load a navigation destination before the viewport actually arrives there.
    /// Same windows and priority path as a `demand` at that index, minus the cache plan.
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
        // The destination is the only on-screen tile of a prime; the queue's own screen is
        // somewhere else, so the pass adds work without retargeting (or dropping) anything.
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

        // Deliberately unclamped: an anchor past the end means the caller is describing a
        // position this list does not have, and the window below then selects nothing.
        let visible_index = screen.anchor;
        let target_texture_side =
            Self::quantize_target_texture_side(target_texture_side, max_texture_side);
        let (request_downscale_filter, request_gif_filter) = if force_triangle_filters {
            (FilterType::Triangle, FilterType::Triangle)
        } else {
            (downscale_filter, gif_filter)
        };

        // Retarget first: pending work the viewport has left behind is demoted (or dropped when
        // it is more than the keep window away) before the in-flight cap below counts it. A
        // large jump needs nothing special any more: every on-screen tile outranks every
        // speculative one, so the destination of a Home/End or scrollbar drag is already first.
        if screen.retarget {
            self.retarget_pending(screen);
        }

        // Update scroll direction based on visible index change
        let prev_visible_index = self.last_visible_index;
        if visible_index > prev_visible_index {
            self.scroll_direction = 1; // Scrolling down
        } else if visible_index < prev_visible_index {
            self.scroll_direction = -1; // Scrolling up
        }
        self.last_visible_index = visible_index;

        // Apply scroll direction bias to the counts set by `demand`
        let (base_ahead, base_behind) = self.effective_preload_counts();

        // Apply scroll direction bias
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
        // A video that scrolled out of the window gets a fresh probe chance on the way back:
        // both its gate cooldown and (for videos only) the download budget spent on blocked
        // probes are dropped once the index leaves the window (never dropping currently visible
        // Masonry tiles that sit outside `start_idx..end_idx`).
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
        // An image with a spent budget is genuinely broken (corrupt header), so only videos are
        // revived here: their budget was burnt by gate timeouts rather than by the file.
        reentered.retain(|index| {
            image_list
                .get(*index)
                .is_some_and(|path| is_supported_video(path))
        });
        self.rearm_indices(reentered);
        // A video tile inside the window (or currently visible in Masonry) whose budget is spent
        // waits for its revive window; the ceiling has to pace re-attempts here or nothing would
        // ever re-request it again.
        self.revive_spent_video_thumbnails(image_list, screen.visible, start_idx, end_idx);

        // Collect indices that need loading, with the priority they should be served at.
        // CRITICAL: Iterate `screen.visible` directly FIRST so non-contiguous Masonry tiles
        // (e.g., shorter columns visible after pressing `End`) are NEVER skipped when they fall
        // outside `start_idx..end_idx`, then iterate the off-screen lookahead/behind window.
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

                // Check if file is a supported media type (image or video)
                let is_image = is_supported_image(&image_list[idx]);
                let is_video = is_supported_video(&image_list[idx]);
                if !is_image && !is_video {
                    return;
                }

                // On-screen tiles own the negative band (in the order the viewport will need
                // them); the rest is speculative and ordered by distance from the viewport.
                let priority = screen.priority_for(idx, &visible_rank);

                // Skip if already loading or loaded at sufficient LOD. If an on-screen tile is
                // already queued in `scheduler` at a lower (off-screen) priority, promote it now.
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

        // Submit through the shared scheduler. It never refuses work (a bounded channel did,
        // which is what wedged visible tiles behind a scroll burst): the queue is ordered by
        // priority, so enqueuing a visible tile is what makes it start next.
        //
        // In-flight cap: a window that slides every frame used to accumulate one extra decode per
        // step (`loads:57` in the crash log). Bound the in-flight set to the prefetch window or
        // two decodes per worker, whichever is larger. Priorities put the visible band first and
        // those are exempt, so the cap can only cut speculative work.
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

        // The keep window bounds the queue in practice; the cap is insurance against a layout
        // that keeps re-requesting far work. Whatever it cuts is the furthest, most speculative
        // tail, which is re-requested if the viewport ever comes back to it.
        self.trim_pending_loads();

        self.stats.images_pending = self.loading_indices.read().len();
    }

    /// Queue one decode. A re-request for an index that is already pending merges into the
    /// queued entry (keeping the sharper target) instead of queueing a second decode of the same
    /// file; only a genuinely new entry marks the index as loading.
    ///
    /// `loading_indices` is populated *before* `scheduler.submit()` wakes the coordinator so a
    /// fast worker completion can never race ahead of the insert and leave `index` stranded in
    /// `loading_indices` forever.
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

    /// Merge a re-request into the entry that is already queued for the same index.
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

    /// Re-key the queued decodes from the current screen and drop what is too far away.
    ///
    /// This is the heartbeat behind "what is on screen always wins": the frame loop calls it
    /// whenever the visible set changes, so a tile that just scrolled into view jumps every
    /// speculative request still waiting, and a tile the viewport left behind is demoted below
    /// anything the screen shows. Returns how many entries were re-keyed.
    pub fn retarget_pending(&mut self, screen: &ScreenView<'_>) -> usize {
        if !screen.retarget {
            return 0;
        }

        // `effective_preload_counts` answers `(ahead, behind)`; the keep window takes them the
        // other way round. The keep window is always a superset of the prefetch window, so a pass
        // can never drop what the same pass just queued.
        let (ahead, behind) = self.effective_preload_counts();
        let (keep_start, keep_end) = screen.keep_window(behind, ahead);
        let rank = screen.visible_rank();

        let outcome = self.scheduler.rekey(|index, priority, _touched_at| {
            let on_screen = rank.contains_key(index);
            if !on_screen && !(*index >= keep_start && *index < keep_end) {
                return None;
            }
            // An explicit visible-repair request is already as urgent as the queue gets.
            if priority <= PRIORITY_URGENT_RETRY {
                return Some(priority);
            }
            Some(screen.priority_for(*index, &rank))
        });

        let dropped = outcome.dropped.len();
        for index in outcome.dropped {
            // The index is no longer queued, so it must stop reading as in-flight or no later
            // pass could ever re-request it.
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
