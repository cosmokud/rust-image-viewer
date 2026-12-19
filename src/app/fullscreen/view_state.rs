//!

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn remember_current_fullscreen_view_state(&mut self) {
        if !self.mode().is_fullscreen() || self.mode().is_manga() {
            return;
        }

        self.current_fullscreen_view_has_memory = true;
        self.save_current_fullscreen_view_state();
    }

    pub(crate) fn clear_current_fullscreen_view_memory(&mut self) {
        self.current_fullscreen_view_has_memory = false;

        let Some(path) = self.image_list.get(self.current_index).cloned() else {
            return;
        };

        self.fullscreen_view_states.remove(&path);
    }

    pub(crate) fn clear_fullscreen_view_states_for_exit_if_needed(&mut self) {
        if !self.config.fullscreen_remember_view_state_in_ram {
            self.fullscreen_view_states.clear();
        }
        self.current_fullscreen_view_has_memory = false;
    }

    pub(crate) fn capture_floating_fullscreen_view_state(
        &mut self,
        entering_fullscreen: bool,
        entering_titlebar_strip: bool,
    ) {
        if entering_fullscreen
            && !self.mode().is_fullscreen()
            && self.mode().is_solo()
            && !entering_titlebar_strip
            && !self.config.fullscreen_reset_fit_on_mode_switch
        {
            self.pending_floating_fullscreen_view_state = Some(FloatingFullscreenViewState {
                zoom: self.zoom,
                zoom_target: self.zoom_target,
                offset: self.offset,
            });
        } else {
            self.pending_floating_fullscreen_view_state = None;
        }
    }

    /// Captures the `#1` floating window state just before entering fullscreen.
    ///
    /// Runs after any active floating zoom stage has been cancelled/landed so `main_hwnd` holds
    /// the live settled rectangle. Non-floating entries (and titlebar-strip reentry) clear the
    /// snapshot instead of carrying a stale one.
    pub(crate) fn capture_floating_transition_snapshot(
        &mut self,
        ctx: &egui::Context,
        entering_titlebar_strip: bool,
    ) {
        if self.mode().is_fullscreen()
            || !self.mode().is_solo()
            || entering_titlebar_strip
            || self.viewer_window_hidden
        {
            self.floating_transition_snapshot = None;
            return;
        }
        let Some(outer_rect_physical) = self.floating_outer_rect_physical(ctx) else {
            self.floating_transition_snapshot = None;
            return;
        };
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            self.floating_transition_snapshot = None;
            return;
        }
        let inner_size = ctx
            .input(|input| input.raw.viewport().inner_rect.map(|rect| rect.size()))
            .or_else(|| {
                let content = ctx.content_rect().size();
                (content.x > 0.0 && content.y > 0.0).then_some(content)
            })
            .unwrap_or_else(|| {
                egui::vec2(
                    outer_rect_physical.width() as f32 / ppp,
                    outer_rect_physical.height() as f32 / ppp,
                )
            });
        self.floating_transition_snapshot = Some(FloatingTransitionSnapshot {
            outer_rect_physical,
            ppp,
            inner_size,
            zoom: self.zoom,
            zoom_target: self.zoom_target,
            offset: self.offset,
            inside_window_locked: self.floating_zoom_inside_window_locked,
            floating_size_cap: self.floating_size_cap,
        });
    }

    pub(crate) fn clear_floating_transition_snapshot(&mut self) {
        self.floating_transition_snapshot = None;
    }

    pub(crate) fn apply_pending_floating_fullscreen_view_state(&mut self) -> bool {
        let Some(state) = self.pending_floating_fullscreen_view_state.take() else {
            return false;
        };

        self.zoom = state.zoom;
        self.zoom_target = state.zoom_target;
        self.zoom_velocity = 0.0;
        self.offset = state.offset;
        self.current_fullscreen_view_has_memory = true;
        self.reset_precise_rotation();
        true
    }

    pub(crate) fn long_strip_fit_zoom_for_media_height(&self, img_h: f32) -> Option<f32> {
        if img_h <= 0.0 {
            return None;
        }

        let screen_h = self.screen_size.y.max(1.0);
        let base_scale = if img_h > screen_h {
            screen_h / img_h
        } else {
            1.0
        };
        let desired_total_scale = screen_h / img_h;
        Some(self.clamp_zoom(desired_total_scale / base_scale))
    }
}

impl FloatingTransitionSnapshot {
    /// Outer window centre in physical pixels.
    pub(crate) fn outer_centre_physical(&self) -> egui::Pos2 {
        egui::pos2(
            self.outer_rect_physical.left as f32 + self.outer_rect_physical.width() as f32 * 0.5,
            self.outer_rect_physical.top as f32 + self.outer_rect_physical.height() as f32 * 0.5,
        )
    }

    /// Logical value scale preserving physical sizes when the DPI changed in fullscreen.
    pub(crate) fn dpi_scale(&self, current_ppp: f32) -> f32 {
        if self.ppp.is_finite() && self.ppp > 0.01 && current_ppp.is_finite() && current_ppp > 0.01
        {
            self.ppp / current_ppp
        } else {
            1.0
        }
    }

    pub(crate) fn restored_inner_size(&self, current_ppp: f32) -> egui::Vec2 {
        self.inner_size * self.dpi_scale(current_ppp)
    }

    pub(crate) fn restored_view(&self, current_ppp: f32) -> FloatingViewRestore {
        let scale = self.dpi_scale(current_ppp);
        FloatingViewRestore {
            zoom: self.zoom * scale,
            zoom_target: self.zoom_target * scale,
            offset: self.offset * scale,
            inside_window_locked: self.inside_window_locked,
            floating_size_cap: self.floating_size_cap.map(|cap| cap * scale),
        }
    }
}
