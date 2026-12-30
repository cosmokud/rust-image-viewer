//! Preload/navigation priming: destination prime, strip window counts, visible-item coverage
//! estimate, and the full manga layout-cache invalidation.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Prime the loader for an upcoming navigation destination (`target` clamped to the list):
    /// target texture side from `manga_target_texture_side_for_preload(target, &[])`, strip
    /// decode filters (forced Triangle when `manga_should_force_triangle_filters`), then
    /// `loader.prime` (same window/priority as a demand there, without retargeting). Resets the
    /// preload cooldown, backdates `manga_last_preload_update` by 100 ms and updates the preload
    /// queue. No-op in solo or on an empty list.
    pub(crate) fn manga_prime_navigation_destination(&mut self, target: usize) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }

        let target = target.min(self.image_list.len().saturating_sub(1));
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

        self.manga_preload_cooldown = 0;
        self.manga_last_preload_update = Instant::now() - Duration::from_millis(100);
        self.manga_update_preload_queue();
    }

    /// Strip `(behind, ahead)` loader window for a fractional visible-item coverage signal
    /// (delegates to `MangaLoader::strip_window_for_visible_equivalent`).
    pub(crate) fn manga_strip_preload_window_counts(
        &self,
        visible_item_equivalent: f32,
    ) -> (usize, usize) {
        MangaLoader::strip_window_for_visible_equivalent(visible_item_equivalent)
    }

    /// Fractional visible-item count for strip window sizing: sum over visible indices of
    /// (viewport overlap / page height) clamped to 0..1, floored at 1.0. Masonry or empty input
    /// falls back to `visible_indices.len().max(1)`.
    pub(crate) fn manga_strip_visible_item_equivalent(
        &mut self,
        visible_indices: &[usize],
        viewport_top: f32,
        viewport_bottom: f32,
    ) -> f32 {
        if self.mode().is_masonry() || visible_indices.is_empty() {
            return visible_indices.len().max(1) as f32;
        }

        let mut visible_item_equivalent = 0.0f32;
        for &idx in visible_indices {
            let item_top = self.manga_page_start_y(idx);
            let item_height = self.manga_page_height_cached(idx).max(0.0001);
            let item_bottom = item_top + item_height;
            let overlap = (viewport_bottom.min(item_bottom) - viewport_top.max(item_top)).max(0.0);
            visible_item_equivalent += (overlap / item_height).clamp(0.0, 1.0);
        }

        visible_item_equivalent.max(1.0)
    }

    /// Drop all layout-derived caches: strip total-height/offset cache + strip spatial index;
    /// masonry layout validity/signature/gallery flag/deferred flag + masonry spatial index;
    /// pending masonry dimension updates; deferred strip dim-min index; demand last-visible set.
    /// Dimension caches, textures and preload pacing state are left intact.
    pub(crate) fn invalidate_manga_layout_cache(&mut self) {
        self.manga_total_height_cache_valid = false;
        self.manga_layout_offsets.clear();
        self.manga_strip_spatial_index = None;
        self.masonry_spatial_index = None;
        self.masonry_layout_list_signature = 0;
        self.masonry_layout_valid = false;
        self.masonry_layout_is_gallery = false;
        self.masonry_layout_invalidation_deferred = false;
        self.manga_strip_deferred_dim_min_idx = None;
        self.masonry_pending_dimension_updates.clear();
        self.manga_demand_last_visible.clear();
    }
}
