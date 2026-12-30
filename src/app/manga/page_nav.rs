//! Manga page geometry and paging: visible/top index lookup, smooth + continuous page steps,
//! start/end jumps, and wheel-scroll stop. Page Y values are content-space pixels (subtract
//! `manga_scroll_offset` for viewport Y).

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Cached page top (content-space Y) at index: strip offset, or masonry slot y * zoom. Solo/empty -> 0.
    pub(crate) fn manga_page_start_y(&mut self, index: usize) -> f32 {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return 0.0;
        }

        if self.mode().is_masonry() {
            self.masonry_ensure_layout_cache();
            return self
                .masonry_layout_items
                .get(index)
                .map(|item| item.y * self.zoom.max(0.0001))
                .unwrap_or(0.0);
        }

        self.manga_ensure_layout_cache();
        self.manga_layout_offsets.get(index).copied().unwrap_or(0.0)
    }

    /// Cached page height at index: strip offset delta, or masonry slot height * zoom. Out-of-range -> 0.
    pub(crate) fn manga_page_height_cached(&mut self, index: usize) -> f32 {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return 0.0;
        }

        if self.mode().is_masonry() {
            self.masonry_ensure_layout_cache();
            return self
                .masonry_layout_items
                .get(index)
                .map(|item| item.height.max(0.0) * self.zoom.max(0.0001))
                .unwrap_or(0.0);
        }

        self.manga_ensure_layout_cache();
        if index + 1 >= self.manga_layout_offsets.len() {
            return 0.0;
        }
        (self.manga_layout_offsets[index + 1] - self.manga_layout_offsets[index]).max(0.0)
    }

    /// Page under the viewport vertical center (`scroll + screen_y / 2`); solo/empty -> clamped current_index.
    pub(crate) fn manga_visible_index(&mut self) -> usize {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return self
                .current_index
                .min(self.image_list.len().saturating_sub(1));
        }

        let visible_h = self.screen_size.y.max(1.0);
        let y_center = self.manga_scroll_offset.max(0.0) + visible_h * 0.5;
        self.manga_index_at_y(y_center)
    }

    /// Page containing viewport top (`manga_index_at_y(scroll)`): the last page whose top is
    /// at/above the viewport top, so paging steps never skip files.
    pub(crate) fn manga_top_index(&mut self) -> usize {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return self
                .current_index
                .min(self.image_list.len().saturating_sub(1));
        }
        self.manga_index_at_y(self.manga_scroll_offset.max(0.0))
    }

    /// PageUp: step exactly one previous file via smooth continuous paging (avoids instant strip
    /// snaps that can flash a transient black frame).
    pub(crate) fn manga_page_up(&mut self) {
        self.manga_page_up_smooth_continuous();
    }

    /// ArrowLeft-fit paging: set `manga_scroll_target` (zero velocity) to the previous file's
    /// top. If the current page's top is scrolled offscreen (>1 px tolerance), scroll back to
    /// that top first; only step when the top is visible. `current` uses
    /// `min(manga_top_index(), current_index)` so held keys keep stepping while a smooth scroll
    /// is in flight (the top index stays pinned until the viewport crosses the page boundary).
    pub(crate) fn manga_page_up_smooth(&mut self) {
        if self.mode().is_solo() {
            return;
        }
        self.stop_manga_wheel_scroll();

        // Forward-looking destination while a smooth scroll is in flight (manga_top_index stays
        // pinned until the viewport crosses the next page boundary).
        let current = self.manga_top_index().min(self.current_index);

        let current_image_start_y = self.manga_page_start_y(current);
        let viewport_top = self.manga_scroll_offset.max(0.0);

        const TOLERANCE: f32 = 1.0;
        let top_is_visible = viewport_top <= current_image_start_y + TOLERANCE;

        if !top_is_visible {
            self.manga_scroll_target = current_image_start_y;
            self.manga_scroll_velocity = 0.0;
            self.manga_update_preload_queue();
            return;
        }

        if current == 0 {
            return;
        }
        let target = current - 1;
        self.set_current_index_clamped(target);
        let scroll_to = self.manga_get_scroll_offset_for_index(target);
        self.manga_scroll_target = scroll_to;
        self.manga_scroll_velocity = 0.0;

        // Prime the loader around the destination so the transition stays smooth.
        let target_texture_side = self.manga_target_texture_side_for_preload(target, &[]);
        let (downscale_filter, gif_filter) = self.manga_decode_filters_for_strip_mode();
        let force_triangle_filters = self.manga_should_force_triangle_filters();
        if let Some(ref mut loader) = self.manga_loader {
            if !self.image_list.is_empty() {
                loader.prime(
                    &self.image_list,
                    target,
                    self.max_texture_side,
                    target_texture_side,
                    downscale_filter,
                    gif_filter,
                    force_triangle_filters,
                );
            }
        }

        // Still run the standard queue update (throttled) for eviction bookkeeping.
        self.manga_update_preload_queue();
    }

    /// PageDown: step exactly one next file via smooth continuous paging (avoids instant strip
    /// snaps that can flash a transient black frame).
    pub(crate) fn manga_page_down(&mut self) {
        self.manga_page_down_smooth_continuous();
    }

    /// ArrowRight-fit paging: set `manga_scroll_target` (zero velocity) to the next file's top.
    /// If the current page's bottom is not visible (`viewport_bottom < end - 1 px`), first
    /// scroll to align that bottom with the viewport bottom, clamped to scrollable range.
    /// `current` uses `max(manga_top_index(), current_index)` (same in-flight stepping rationale
    /// as `manga_page_up_smooth`). Empty returns; at the last item the step is a no-op once its
    /// bottom is visible.
    pub(crate) fn manga_page_down_smooth(&mut self) {
        if self.mode().is_solo() {
            return;
        }
        self.stop_manga_wheel_scroll();

        if self.image_list.is_empty() {
            return;
        }

        // Forward-looking anchor while animating toward the next page (same rationale as
        // `manga_page_up_smooth`).
        let current = self.manga_top_index().max(self.current_index);

        let current_image_start_y = self.manga_page_start_y(current);
        let current_image_height = self.manga_page_height_cached(current);
        let current_image_end_y = current_image_start_y + current_image_height;
        let viewport_top = self.manga_scroll_offset.max(0.0);
        let viewport_bottom = viewport_top + self.screen_size.y;

        const TOLERANCE: f32 = 1.0;
        let bottom_is_visible = viewport_bottom >= current_image_end_y - TOLERANCE;

        if !bottom_is_visible {
            let total_height = self.manga_total_height();
            let max_scroll = (total_height - self.screen_size.y).max(0.0);
            let scroll_to = (current_image_end_y - self.screen_size.y).clamp(0.0, max_scroll);
            self.manga_scroll_target = scroll_to;
            self.manga_scroll_velocity = 0.0;
            self.manga_update_preload_queue();
            return;
        }

        let target = (current + 1).min(self.image_list.len() - 1);
        if target == current {
            return;
        }

        self.set_current_index_clamped(target);
        let scroll_to = self.manga_get_scroll_offset_for_index(target);
        self.manga_scroll_target = scroll_to;
        self.manga_scroll_velocity = 0.0;

        // Prime the loader around the destination so the transition stays smooth.
        let target_texture_side = self.manga_target_texture_side_for_preload(target, &[]);
        let (downscale_filter, gif_filter) = self.manga_decode_filters_for_strip_mode();
        let force_triangle_filters = self.manga_should_force_triangle_filters();
        if let Some(ref mut loader) = self.manga_loader {
            loader.prime(
                &self.image_list,
                target,
                self.max_texture_side,
                target_texture_side,
                downscale_filter,
                gif_filter,
                force_triangle_filters,
            );
        }

        // Still run the standard queue update (throttled) for eviction bookkeeping.
        self.manga_update_preload_queue();
    }

    /// Hold-ArrowLeft paging: always targets `current - 1` (`current = min(top_index,
    /// current_index)`) without the top-visible check; primes the destination via
    /// `manga_prime_navigation_destination`. No-op in solo or at index 0.
    pub(crate) fn manga_page_up_smooth_continuous(&mut self) {
        if self.mode().is_solo() {
            return;
        }
        self.stop_manga_wheel_scroll();

        let current = self.manga_top_index().min(self.current_index);
        if current == 0 {
            return;
        }
        let target = current - 1;
        self.set_current_index_clamped(target);
        let scroll_to = self.manga_get_scroll_offset_for_index(target);
        self.manga_scroll_target = scroll_to;
        self.manga_scroll_velocity = 0.0;
        self.manga_prime_navigation_destination(target);
    }

    /// Hold-ArrowRight paging: always targets `current + 1` (`current = max(top_index,
    /// current_index)`) without the bottom-visible check. No-op in solo, empty, or at the last
    /// item.
    pub(crate) fn manga_page_down_smooth_continuous(&mut self) {
        if self.mode().is_solo() {
            return;
        }
        self.stop_manga_wheel_scroll();

        if self.image_list.is_empty() {
            return;
        }

        let current = self.manga_top_index().max(self.current_index);
        let target = (current + 1).min(self.image_list.len() - 1);
        if target == current {
            return;
        }

        self.set_current_index_clamped(target);
        let scroll_to = self.manga_get_scroll_offset_for_index(target);
        self.manga_scroll_target = scroll_to;
        self.manga_scroll_velocity = 0.0;
        self.manga_prime_navigation_destination(target);
    }

    /// Instant jump to index 0 / scroll 0: resets scroll + wheel state, invalidates layout caches,
    /// cancels pending dimension probes, and forces a no-cooldown preload update. Solo returns
    /// early; unlike `manga_go_to_end`, the empty-list guard is left to `set_current_index_clamped`.
    pub(crate) fn manga_go_to_start(&mut self) {
        if self.mode().is_solo() {
            return;
        }
        self.stop_manga_wheel_scroll();
        self.manga_scroll_offset = 0.0;
        self.manga_scroll_target = 0.0;
        self.manga_scroll_velocity = 0.0;
        self.last_manga_scroll_tick = None;
        self.manga_scroll_just_woke_from_idle = false;
        self.last_manga_wheel_input_at = None;
        self.set_current_index_clamped(0);
        // Defensive rebuild: scroll position is not a layout-cache key, but this also clears
        // spatial indices, pending dimension updates, and demand-last-visible.
        self.invalidate_manga_layout_cache();
        // Drop stale off-screen dimension probes so the new viewport gets immediate priority
        if let Some(loader) = self.manga_loader.as_mut() {
            loader.cancel_pending_dimension_probes();
        }
        // Immediately trigger preload for new position (no cooldown)
        self.manga_force_immediate_preload_update();
    }

    /// Instant jump to the last index and clamped bottom scroll (`total_height - screen_y`,
    /// min 0): invalidates layout caches, resets scroll + wheel state, cancels pending dimension
    /// probes, and forces a no-cooldown preload update. Solo/empty returns early.
    pub(crate) fn manga_go_to_end(&mut self) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }
        self.stop_manga_wheel_scroll();
        let last_index = self.image_list.len() - 1;
        self.set_current_index_clamped(last_index);
        // Defensive rebuild: scroll position is not a layout-cache key; also drops spatial
        // indices and pending dimension updates before the jump measures total height.
        self.invalidate_manga_layout_cache();
        let total_height = self.manga_total_height();
        let visible_height = self.screen_size.y;
        let target = (total_height - visible_height).max(0.0);
        self.manga_scroll_offset = target;
        self.manga_scroll_target = target;
        self.manga_scroll_velocity = 0.0;
        self.last_manga_scroll_tick = None;
        self.manga_scroll_just_woke_from_idle = false;
        self.last_manga_wheel_input_at = None;
        // Drop stale off-screen dimension probes so the new viewport gets immediate priority
        if let Some(loader) = self.manga_loader.as_mut() {
            loader.cancel_pending_dimension_probes();
        }
        // Immediately trigger preload for new position (no cooldown)
        self.manga_force_immediate_preload_update();
    }

    /// Cancel wheel inertia/smooth scrolling (clears active flag, velocity, exact offset, wake
    /// latch, last wheel input time) and clamp scroll offset + target into
    /// `0..=(total_height - screen_y).max(0)`; solo returns after clearing flags.
    pub(crate) fn stop_manga_wheel_scroll(&mut self) {
        self.manga_wheel_scroll_active = false;
        self.manga_scroll_velocity = 0.0;
        self.manga_scroll_exact_offset = None;
        self.manga_scroll_just_woke_from_idle = false;
        self.last_manga_wheel_input_at = None;

        if self.mode().is_solo() {
            return;
        }

        let max_scroll = (self.manga_total_height() - self.screen_size.y).max(0.0);
        let clamped = self.manga_scroll_offset.clamp(0.0, max_scroll);
        self.manga_scroll_offset = clamped;
        self.manga_scroll_target = clamped;
    }
}
