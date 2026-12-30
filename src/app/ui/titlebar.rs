//! Title-bar drag handle, pan/drag-move predicates, title-UI blocking and zoom ceiling.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Full-width `TITLE_BAR_HEIGHT` strip at `screen_rect.min` used as the floating chrome drag
    /// handle. Mode-agnostic here; `input/input.rs` sets `mouse_over_title_bar_drag_handle` only
    /// while the bar draws, outside fullscreen, for this rect minus the button zone (labels not
    /// excluded: `drag_can_start` rejects `mouse_over_title_text`). Needed because the empty
    /// stretch between details and buttons hits no widget and would fall through to main-view drag.
    pub(crate) fn title_bar_drag_handle_rect(&self, screen_rect: egui::Rect) -> egui::Rect {
        egui::Rect::from_min_size(
            screen_rect.min,
            egui::Vec2::new(screen_rect.width(), Self::TITLE_BAR_HEIGHT),
        )
    }

    /// Whether this frame starts a strip drag-pan. `pan_down_action` is held for the whole
    /// gesture, so only the starting frame may latch the anchor: re-latching each frame measures
    /// delta from the current pointer, cancelling the drag and freezing the strip.
    pub(crate) fn manga_pan_starts(
        is_panning: bool,
        pan_down_action: bool,
        double_clicked: bool,
    ) -> bool {
        pan_down_action && !double_clicked && !is_panning
    }

    /// Whether a drag latched at press time moves the window instead of panning: in floating
    /// mode the chrome bar always does, plus anywhere else while the media fits the window
    /// (nothing to pan); fullscreen never moves the window.
    pub(crate) fn drag_moves_window(
        is_fullscreen: bool,
        over_title_bar_drag_handle: bool,
        media_exceeds_window: bool,
    ) -> bool {
        !is_fullscreen && (over_title_bar_drag_handle || !media_exceeds_window)
    }

    /// Title-bar UI owns the pointer: over window buttons, over title text (labels + folder
    /// toggle), dragging title text, or title-bar menu/popup active. Empty bar and drag handle do
    /// not block. Gates canvas gestures/shortcuts/wheel.
    pub(crate) fn title_bar_ui_blocking(&self) -> bool {
        self.mouse_over_window_buttons
            || self.mouse_over_title_text
            || self.title_text_dragging
            || self.title_bar_menu_active
    }

    pub(crate) fn max_zoom_factor(&self) -> f32 {
        // Config is percent (100 = 1.0x); clamp to [0.1, 1000.0] so bad config cannot break math.
        let factor = (self.config.max_zoom_percent / 100.0).max(0.1);
        factor.clamp(0.1, 1000.0)
    }
}
