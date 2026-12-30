//! Manga cache clearing and focused-media index selection.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Drop all manga runtime caches (`clear_manga_runtime_cache(false)`: textures, video
    /// players/surfaces, animations, mailbox, loader + dimensions) and the masonry layout cache.
    pub(crate) fn manga_clear_cache(&mut self) {
        self.clear_manga_runtime_cache(false);

        self.invalidate_manga_layout_cache();
        self.masonry_layout_items.clear();
        self.masonry_layout_total_height = 0.0;
    }

    /// Manga focused media index: solo/empty -> `current_index`; masonry -> intersecting tile
    /// minimizing `dx² * 0.25 + dy²`; strip -> nearest page center among rtree candidates (or
    /// `manga_index_at_y` range). No intersection / unusable cache -> clamped `current_index`
    /// (masonry's nearest-Y fallback is unreachable for finite scores; see NOTE below).
    pub(crate) fn manga_get_focused_media_index(&mut self) -> usize {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return self.current_index;
        }

        let len = self.image_list.len();

        if self.mode().is_masonry() {
            self.masonry_ensure_layout_cache();
            if self.masonry_layout_items.len() != len {
                return self.current_index.min(len.saturating_sub(1));
            }

            let zoom = self.zoom.max(0.0001);

            let viewport_top = self.manga_scroll_offset.max(0.0);
            let viewport_h = self.screen_size.y.max(1.0);
            let viewport_bottom = viewport_top + viewport_h;
            let viewport_left = -self.offset.x;
            let viewport_right = viewport_left + self.screen_size.x.max(1.0);
            let viewport_center_x = viewport_left + self.screen_size.x * 0.5;
            let viewport_center_y = viewport_top + viewport_h * 0.5;

            let mut best_idx = self.current_index.min(len.saturating_sub(1));
            let mut best_score = f32::MAX;

            if self.manga_use_rtree_backend() {
                let layout_left = viewport_left / zoom;
                let layout_right = viewport_right / zoom;
                let layout_top = viewport_top / zoom;
                let layout_bottom = viewport_bottom / zoom;
                let mut candidates = std::mem::take(&mut self.manga_visible_indices_scratch);
                candidates.clear();
                if let Some(index) = self.manga_ensure_masonry_spatial_index() {
                    index.query_indices_into(
                        layout_left,
                        layout_top,
                        layout_right,
                        layout_bottom,
                        &mut candidates,
                    );
                }
                for &idx in &candidates {
                    let Some(item) = self.masonry_layout_items.get(idx) else {
                        continue;
                    };

                    let item_top = item.y * zoom;
                    let item_bottom = item_top + item.height * zoom;
                    let item_left = item.x * zoom;
                    let item_right = item_left + item.width * zoom;
                    if item_top >= viewport_bottom || item_bottom <= viewport_top {
                        continue;
                    }
                    if item_left >= viewport_right || item_right <= viewport_left {
                        continue;
                    }

                    let cx = item_left + item.width * zoom * 0.5;
                    let cy = item_top + item.height * zoom * 0.5;
                    let dx = cx - viewport_center_x;
                    let dy = cy - viewport_center_y;
                    let score = dx * dx * 0.25 + dy * dy;
                    if score < best_score {
                        best_score = score;
                        best_idx = idx;
                    }
                }
                self.manga_visible_indices_scratch = candidates;
            } else {
                for (idx, item) in self.masonry_layout_items.iter().enumerate() {
                    let item_top = item.y * zoom;
                    let item_bottom = item_top + item.height * zoom;
                    let item_left = item.x * zoom;
                    let item_right = item_left + item.width * zoom;
                    if item_top >= viewport_bottom || item_bottom <= viewport_top {
                        continue;
                    }
                    if item_left >= viewport_right || item_right <= viewport_left {
                        continue;
                    }

                    let cx = item_left + item.width * zoom * 0.5;
                    let cy = item_top + item.height * zoom * 0.5;
                    let dx = cx - viewport_center_x;
                    let dy = cy - viewport_center_y;
                    let score = dx * dx * 0.25 + dy * dy;
                    if score < best_score {
                        best_score = score;
                        best_idx = idx;
                    }
                }
            }

            if best_score.is_finite() {
                return best_idx;
            }

            // NOTE: `f32::MAX` is finite, so a no-intersection result returned the seeded
            // `current_index` above; this fallback only runs if a candidate score became NaN.
            let mut fallback_score = f32::MAX;
            for (idx, item) in self.masonry_layout_items.iter().enumerate() {
                let cy = (item.y + item.height * 0.5) * zoom;
                let score = (cy - viewport_center_y).abs();
                if score < fallback_score {
                    fallback_score = score;
                    best_idx = idx;
                }
            }
            return best_idx;
        }

        let viewport_top = self.manga_scroll_offset.max(0.0);
        let viewport_h = self.screen_size.y.max(1.0);
        let viewport_bottom = viewport_top + viewport_h;
        let viewport_center = viewport_top + viewport_h * 0.5;

        let mut candidate_indices = std::mem::take(&mut self.manga_visible_indices_scratch);
        candidate_indices.clear();
        if self.manga_use_rtree_backend() {
            self.manga_query_visible_indices_rtree_into(
                viewport_top,
                viewport_bottom,
                &mut candidate_indices,
            );
        }

        if candidate_indices.is_empty() {
            // Rtree disabled or returned no candidates: scan the index range covering the viewport.
            let start_idx = self.manga_index_at_y(viewport_top);
            let mut end_idx = self.manga_index_at_y(viewport_bottom);
            if end_idx < start_idx {
                end_idx = start_idx;
            }
            candidate_indices.extend(start_idx..=end_idx.min(len.saturating_sub(1)));
        }

        self.manga_ensure_layout_cache();
        if self.manga_layout_offsets.len() != len + 1 {
            self.manga_visible_indices_scratch = candidate_indices;
            return self.current_index.min(len.saturating_sub(1));
        }

        let mut best_idx = self.current_index.min(len.saturating_sub(1));
        let mut best_center_distance = f32::MAX;

        // Page center from cumulative Y offsets; pick nearest to viewport center.
        for &idx in &candidate_indices {
            if idx >= len || idx + 1 >= self.manga_layout_offsets.len() {
                continue;
            }
            let start = self.manga_layout_offsets[idx];
            let end = self.manga_layout_offsets[idx + 1];
            let center = (start + end) * 0.5;
            let center_distance = (center - viewport_center).abs();
            if center_distance < best_center_distance {
                best_center_distance = center_distance;
                best_idx = idx;
            }
        }
        self.manga_visible_indices_scratch = candidate_indices;

        best_idx
    }
}
