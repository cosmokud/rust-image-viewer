//! Manga LOD target-side computation: strip side caps, masonry density/navigation caps,
//! upgrade hysteresis and the quality-refine settle/start gates.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Scale factor on the retry-upgrade ratio/delta thresholds (`manga_texture_upgrade_needed`):
    /// strip 1.0; masonry 0.80 while a quality-refine pass is running (eager upgrades), else by
    /// visible density hint: >= 120 -> 0.98, >= 72 -> 0.94, >= 36 -> 0.90, else 0.86.
    pub(crate) fn manga_lod_upgrade_hysteresis_factor(&self) -> f32 {
        if !self.mode().is_masonry() {
            1.0
        } else if self.masonry_quality_refine_frames_remaining > 0 {
            0.80
        } else {
            let visible_hint = self.masonry_visible_density_hint();
            if visible_hint >= 120 {
                0.98
            } else if visible_hint >= 72 {
                0.94
            } else if visible_hint >= 36 {
                0.90
            } else {
                0.86
            }
        }
    }

    /// Arm a masonry quality-refine pass `MASONRY_QUALITY_REFINE_SETTLE_MS` (600 ms) after
    /// navigation stops; clears any remaining refine-frame budget.
    pub(crate) fn masonry_schedule_quality_refine(&mut self) {
        self.masonry_quality_refine_due_at =
            Some(Instant::now() + Duration::from_millis(Self::MASONRY_QUALITY_REFINE_SETTLE_MS));
        self.masonry_quality_refine_frames_remaining = 0;
    }

    /// Start the armed quality-refine pass once due. Requires masonry (not solo), no navigation
    /// (argument or `manga_navigation_active_for_heavy_work`), and no active settle debounce.
    /// Consumes `due_at`, grants `MASONRY_QUALITY_REFINE_MAX_FRAMES` (12) refine frames, and
    /// backdates `manga_last_preload_update` by 100 ms to bypass preload throttling. Returns
    /// whether the pass started.
    pub(crate) fn masonry_begin_quality_refine_if_due(
        &mut self,
        navigation_active_for_quality_work: bool,
    ) -> bool {
        if !self.mode().is_masonry()
            || self.mode().is_solo()
            || navigation_active_for_quality_work
            || self.manga_navigation_active_for_heavy_work()
            || self.manga_settle_debounce_remaining().is_some()
        {
            return false;
        }

        let Some(due_at) = self.masonry_quality_refine_due_at else {
            return false;
        };

        if Instant::now() < due_at {
            return false;
        }

        self.masonry_quality_refine_due_at = None;
        self.masonry_quality_refine_frames_remaining = Self::MASONRY_QUALITY_REFINE_MAX_FRAMES;
        self.manga_last_preload_update = Instant::now() - Duration::from_millis(100);
        true
    }

    /// Masonry target texture side for a tile whose on-screen long side is
    /// `item_screen_max_side`: basis = max(display, min(baseline_item_width, display * 1.08))
    /// floored at 48, where baseline is `screen_x / rows(clamped 2..cap) * zoom * 1.08`; then
    /// ceil(basis * zoom quality boost * `manga_lod_target_scale_factor`), capped by
    /// `masonry_navigation_target_side_cap` while navigating or `masonry_fill_target_side_cap`
    /// otherwise, clamped to [`masonry_dynamic_target_min_side`, `max_texture_side`]. Not
    /// source-clamped here (callers apply `manga_clamp_target_side_to_source`).
    pub(crate) fn masonry_target_texture_side_from_display_side_with_navigation(
        &self,
        item_screen_max_side: f32,
        navigation_active: bool,
    ) -> u32 {
        let max_side = self.max_texture_side.max(1);
        let zoom = self.zoom.max(0.0001);
        let rows = self
            .masonry_items_per_row
            .clamp(2, self.masonry_items_per_row_cap()) as f32;

        // Baseline uses viewport width split by rows and is normalized to a 1024px
        // reference at 3440px / 5 rows / 100% zoom before quality boost.
        let baseline_item_width = (self.screen_size.x.max(1.0) / rows)
            * zoom
            * Self::MANGA_MASONRY_ZOOM_QUALITY_BASELINE_SCALE;
        let basis = item_screen_max_side
            .max(baseline_item_width.min(item_screen_max_side.max(1.0) * 1.08))
            .max(48.0);
        let scaled =
            (basis * self.masonry_zoom_quality_boost(zoom) * self.manga_lod_target_scale_factor())
                .ceil() as u32;
        let scaled = if navigation_active {
            scaled.min(self.masonry_navigation_target_side_cap())
        } else {
            scaled.min(self.masonry_fill_target_side_cap())
        };

        scaled.clamp(self.masonry_dynamic_target_min_side(), max_side)
    }

    /// [`Self::masonry_target_texture_side_from_display_side_with_navigation`] using
    /// `masonry_navigation_active_for_heavy_work` as the navigation flag.
    pub(crate) fn masonry_target_texture_side_from_display_side(
        &self,
        item_screen_max_side: f32,
    ) -> u32 {
        self.masonry_target_texture_side_from_display_side_with_navigation(
            item_screen_max_side,
            self.masonry_navigation_active_for_heavy_work(),
        )
    }

    /// Long Strip texture side ceiling (`max_texture_side` in Solo and Masonry, i.e. no strip cap
    /// there). Strip: zoom <= 1.15 caps at 2560 settled / 2048 while navigating; zoom > 1.15
    /// caps at 4096 while navigating and at `max_texture_side` once settled, reserving > 4096
    /// decodes for zoomed-in settled views.
    pub(crate) fn manga_strip_lod_side_cap(&self) -> u32 {
        let max_side = self.max_texture_side.max(1);
        if self.mode().is_solo() || self.mode().is_masonry() {
            return max_side;
        }
        if self.zoom <= 1.15 {
            if self.manga_navigation_active_for_heavy_work() {
                2048.min(max_side)
            } else {
                2560.min(max_side)
            }
        } else if self.manga_navigation_active_for_heavy_work() {
            4096.min(max_side)
        } else {
            max_side
        }
    }

    /// Strip target texture side: ceil(max(1, display) * 1.35 overscan *
    /// `manga_lod_target_scale_factor`), clamped to [192.min(cap), cap] where cap is
    /// [`Self::manga_strip_lod_side_cap`]. Solo delegates to the uncapped shared pure formula.
    pub(crate) fn manga_strip_target_texture_side_from_display_side(
        &self,
        item_screen_max_side: f32,
    ) -> u32 {
        if self.mode().is_solo() {
            // Solo mode has no strip side cap: the ceiling is the adapter limit, so the
            // shared pure formula is used verbatim by both the viewer and the startup prewarm.
            return Self::solo_target_texture_side_for_display_max(
                item_screen_max_side,
                self.screen_size.x,
                self.max_texture_side,
            );
        }
        let max_side = self.manga_strip_lod_side_cap();
        let scaled = (item_screen_max_side.max(1.0)
            * Self::MANGA_DYNAMIC_TARGET_OVERSCAN
            * self.manga_lod_target_scale_factor())
        .ceil() as u32;

        scaled.clamp(Self::MANGA_DYNAMIC_TARGET_MIN_SIDE.min(max_side), max_side)
    }

    /// Masonry tile's on-screen display size: the fitted-aspect rect from
    /// `masonry_item_screen_rect` when laid out, else the fitted size of the cached layout slot
    /// (unscaled item width/height * zoom) via `masonry_item_display_size`. None outside masonry.
    pub(crate) fn masonry_item_current_display_size(&mut self, index: usize) -> Option<egui::Vec2> {
        if !self.mode().is_masonry() {
            return None;
        }

        if let Some(rect) = self.masonry_item_screen_rect(index) {
            return Some(rect.size());
        }

        self.masonry_ensure_layout_cache();
        self.masonry_layout_items.get(index).map(|item| {
            let slot_size = egui::vec2(
                item.width * self.zoom.max(0.0001),
                item.height * self.zoom.max(0.0001),
            );
            self.masonry_item_display_size(index, slot_size)
        })
    }
}
