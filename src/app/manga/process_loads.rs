//! Strip total-height / prefix-offset layout cache (`manga_total_height`).

use crate::app::*;

impl ImageViewer {
    /// Total height in screen pixels of the current strip or grid layout at the current zoom.
    ///
    /// Empty list: invalidates the layout cache, clears masonry items/total, returns 0. Solo:
    /// returns 0 without clearing the grid layout. Masonry: rebuilds via
    /// `masonry_ensure_layout_cache` and returns `masonry_layout_total_height * zoom`. Strip:
    /// rebuilds prefix-sum `manga_layout_offsets` (len + 1 entries) and drops the strip spatial
    /// index when invalid or a cache key changed (quantized zoom 1e-4, rounded `screen_y`, len).
    pub(crate) fn manga_total_height(&mut self) -> f32 {
        if self.image_list.is_empty() {
            self.invalidate_manga_layout_cache();
            self.masonry_layout_items.clear();
            self.masonry_layout_total_height = 0.0;
            return 0.0;
        }

        // Solo has no strip to measure but must NOT clear the grid on the way past: that layout
        // is the cache the next strip entry restores. Dropping it here made every solo excursion
        // re-probe the folder and re-lay out the grid mid-scroll.
        if self.mode().is_solo() {
            return 0.0;
        }

        if self.mode().is_masonry() {
            self.masonry_ensure_layout_cache();
            return self.masonry_layout_total_height * self.zoom.max(0.0001);
        }

        // Quantize cache keys: `screen_rect()`-derived sizes can jitter by sub-pixel amounts
        // frame-to-frame on some backends, which would otherwise force an O(n) recompute every
        // call and make wheel scrolling feel laggy.
        let zoom = (self.zoom * 10_000.0).round() / 10_000.0;
        let screen_y = self.screen_size.y.round();
        let len = self.image_list.len();

        let needs_recompute = !self.manga_total_height_cache_valid
            || (self.manga_total_height_cache_zoom - zoom).abs() > 1e-6
            || (self.manga_total_height_cache_screen_y - screen_y).abs() > 1e-6
            || self.manga_total_height_cache_len != len;

        if needs_recompute {
            let mut total = 0.0;
            self.manga_layout_offsets.clear();
            self.manga_strip_spatial_index = None;
            self.manga_layout_offsets.reserve(len + 1);
            self.manga_layout_offsets.push(0.0);
            for idx in 0..len {
                let h = self.manga_get_image_display_height(idx).max(0.0);
                total += h;
                self.manga_layout_offsets.push(total);
            }
            self.manga_total_height_cache = total;
            self.manga_total_height_cache_zoom = zoom;
            self.manga_total_height_cache_screen_y = screen_y;
            self.manga_total_height_cache_len = len;
            self.manga_total_height_cache_valid = true;
        }

        self.manga_total_height_cache
    }
}
