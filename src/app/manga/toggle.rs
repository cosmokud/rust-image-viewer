//! Index -> scroll-offset helper shared by paging and strip-return sync.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Scroll offset that puts `target_index` at the viewport top.
    ///
    /// Grid (masonry + gallery): unscaled layout item `y * zoom` (min 0), or 0 when the layout
    /// has no item for the index. Strip: `manga_page_start_y` of the clamped index.
    pub(crate) fn manga_get_scroll_offset_for_index(&mut self, target_index: usize) -> f32 {
        if self.mode().is_grid() {
            self.masonry_ensure_layout_cache();
            if let Some(item) = self.masonry_layout_items.get(target_index) {
                return (item.y * self.zoom.max(0.0001)).max(0.0);
            }
            return 0.0;
        }

        // Keep paging aligned with the currently rendered strip geometry.
        self.manga_page_start_y(target_index.min(self.image_list.len().saturating_sub(1)))
    }
}
