//! Maximized/fullscreen fit and display-move refit for the current media, plus the floating
//! zoom spring animation.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Bounds a maximized window's media is fitted into: the work area of the display the window
    /// is on, in points. The viewport rect is the same number once the OS applies the maximize
    /// (both come from `rcWork`), but it lags the request by a frame.
    pub(crate) fn maximized_layout_bounds(&self, ctx: &egui::Context) -> egui::Vec2 {
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display(ctx) {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                let work = crate::window_geometry::maximized_rect(display);
                return egui::vec2(work.width() as f32 / ppp, work.height() as f32 / ppp);
            }
        }

        ctx.content_rect().size()
    }

    /// Fit the current media's height into the maximized work area (a height-only fit; width
    /// follows the aspect) and reset pan + zoom spring, so a maximize entry does not depend on
    /// the lagging viewport rect.
    pub(crate) fn apply_maximized_layout_for_current_image(&mut self, ctx: &egui::Context) {
        self.offset = egui::Vec2::ZERO;
        self.zoom_velocity = 0.0;

        let Some((_, img_h_u)) = self.media_display_dimensions() else {
            return;
        };

        let img_h = img_h_u as f32;
        if img_h <= 0.0 {
            return;
        }

        let available = self.maximized_layout_bounds(ctx);
        let fit_zoom = self.fit_zoom_for_target_height(available.y.max(1.0), img_h);

        self.zoom = fit_zoom;
        self.zoom_target = fit_zoom;
    }

    /// Apply the solo fullscreen camera in priority order: parked reopen view for this exact
    /// path, carried floating view (unless `force_fit`), per-image fullscreen memory, else default
    /// fit. `force_fit` is cleared after fitting; manga modes return early (they own their camera).
    pub(crate) fn apply_fullscreen_layout_for_current_image(&mut self, ctx: &egui::Context) {
        // Fits one image to the screen, the solo view's layout. Manga layouts have their own camera:
        // running it there scaled columns by one image's fit factor and left a black band on the right.
        if !self.mode().is_solo() {
            return;
        }

        let current_path = self.image_list.get(self.current_index).cloned();
        let force_fit = current_path
            .as_ref()
            .is_some_and(|path| self.strip_open_force_fit_path.as_ref() == Some(path));

        // A viewer closed on this exact file comes back to its closed camera before per-image memory/default fit.
        if self.restore_parked_fullscreen_view_pending {
            self.restore_parked_fullscreen_view_pending = false;
            if let Some((path, state)) = self.parked_fullscreen_view.clone() {
                if current_path.as_ref() == Some(&path) {
                    self.apply_fullscreen_view_state(&state);
                    return;
                }
            }
        }

        // A freshly carried floating view wins over a stale fullscreen map entry, unless the
        // strip asked to force-fit this open.
        if !force_fit {
            if self.apply_pending_floating_fullscreen_view_state() {
                return;
            }
        }

        // Per-image fullscreen camera memory (restore returns false when absent).
        if let Some(path) = current_path.as_ref() {
            if self.restore_fullscreen_view_state(path) {
                return;
            }
        }

        self.fit_solo_fullscreen_view(ctx);
        if force_fit {
            self.strip_open_force_fit_path = None;
        }
    }

    /// Fits the solo media to the display the window is on, ignoring every remembered camera
    /// (also clears the view memory flag, pan and precise rotation).
    ///
    /// The fullscreen entry paths restore the camera an image was last looked at, which is a
    /// camera for the display it was looked at on: a window carried to a display of another size
    /// needs the fit that display allows, not that memory.
    pub(crate) fn fit_solo_fullscreen_view(&mut self, ctx: &egui::Context) {
        self.current_fullscreen_view_has_memory = false;
        self.offset = egui::Vec2::ZERO;
        self.reset_precise_rotation();

        if let Some((img_w, img_h)) = self.media_display_dimensions() {
            if img_w > 0 && img_h > 0 {
                let target_bounds = self.fullscreen_fit_target_bounds(ctx);
                let z = self.fit_zoom_for_target_bounds(
                    target_bounds,
                    egui::vec2(img_w as f32, img_h as f32),
                );
                self.zoom = z;
                self.zoom_target = z;
            }
        }
    }

    /// The bounds a fullscreen fit is computed against, in points. A natively maximized window
    /// (native fullscreen transition or maximized floating entry) is at the work area; otherwise
    /// the actual fullscreen target rect of the current display (work area for windowed fullscreen
    /// with a visible taskbar, whole display for borderless or auto-hide taskbar).
    pub(crate) fn fullscreen_fit_target_bounds(&self, ctx: &egui::Context) -> egui::Vec2 {
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display(ctx) {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                let target = if self.current_window_is_maximized(ctx) {
                    crate::window_geometry::maximized_rect(display)
                } else {
                    self.fullscreen_target_rect(display)
                };
                return egui::vec2(target.width() as f32 / ppp, target.height() as f32 / ppp);
            }
        }

        let viewport_bounds = ctx.content_rect().size().max(egui::vec2(1.0, 1.0));
        let monitor = self.monitor_size_points(ctx);
        egui::vec2(
            monitor.x.max(viewport_bounds.x),
            monitor.y.max(viewport_bounds.y),
        )
    }

    /// Refit after Win+Shift+arrow carries the fullscreen window to another display. Solo fits
    /// without its remembered camera (it belongs to the old display). Manga layouts derive their
    /// camera from the viewport: grid (Masonry/Gallery) resets zoom to 1 and scrolls to the current
    /// item; LongStrip refits height/scroll to the current media. Item index stays.
    pub(crate) fn refit_view_after_display_move(&mut self, ctx: &egui::Context) {
        if self.image_list.is_empty() {
            return;
        }

        if self.mode().is_solo() {
            // The queued layout would restore the old display's camera over this fit.
            self.pending_media_layout = false;
            self.fit_solo_fullscreen_view(ctx);
            return;
        }

        self.offset = egui::Vec2::ZERO;
        self.zoom_velocity = 0.0;
        self.manga_shift_wheel_pan_velocity_x = 0.0;

        if self.mode().is_grid() {
            // The grid at 100% is its fit: the columns divide the viewport.
            self.zoom = 1.0;
            self.zoom_target = 1.0;
            self.invalidate_manga_layout_cache_for_zoom();
            self.scroll_strip_to_current_index();
            return;
        }

        self.reset_long_strip_view_to_current_media();
        self.manga_update_current_index();
    }

    /// Advance the floating zoom spring toward `zoom_target`; returns true while it must keep
    /// repainting. Fullscreen, resize, deferred layout and zoom-stage frames pin the spring.
    pub(crate) fn tick_floating_zoom_animation(&mut self, ctx: &egui::Context) -> bool {
        if self.mode().is_fullscreen() {
            self.zoom_target = self.zoom;
            self.zoom_velocity = 0.0;
            return false;
        }

        // Resizing, a deferred floating layout, or the layered zoom stage owns zoom: collapse
        // zoom_target to zoom and stop the spring. The 1-frame keyboard-interrupt handoff is
        // exempt so the keyboard action keeps ownership of `zoom_target`.
        if self.is_resizing
            || self.pending_floating_layout.is_some()
            || (self.floating_zoom_stage_active() && !self.floating_zoom_key_interrupt_pending())
        {
            self.zoom_target = self.zoom;
            self.zoom_velocity = 0.0;
            return false;
        }

        let error = self.zoom_target - self.zoom;

        const SNAP_THRESHOLD: f32 = 0.0005;
        const VELOCITY_THRESHOLD: f32 = 0.001;

        if error.abs() < SNAP_THRESHOLD && self.zoom_velocity.abs() < VELOCITY_THRESHOLD {
            self.zoom = self.zoom_target;
            self.zoom_velocity = 0.0;
            self.maybe_refresh_current_solo_image_lod();
            return false; // Animation complete, no repaint needed
        }

        // Critically damped spring (damping ratio 1, omega = speed * 2): no overshoot, and
        // speed <= 0 snaps instantly. Higher speed = stiffer/faster spring.

        let speed = self.config.zoom_animation_speed;

        if speed <= 0.0 {
            self.zoom = self.zoom_target;
            self.zoom_velocity = 0.0;
            self.maybe_refresh_current_solo_image_lod();
            return false;
        }

        let omega = speed * 2.0;
        let omega_sq = omega * omega;

        let dt = ctx.input(|i| i.stable_dt).min(0.033); // Cap at ~30fps minimum for stability

        // Semi-implicit Euler (velocity first, then position) is stable at this dt cap.
        let spring_force = omega_sq * error;
        let damping_force = 2.0 * omega * self.zoom_velocity;

        let acceleration = spring_force - damping_force;

        self.zoom_velocity += acceleration * dt;
        self.zoom += self.zoom_velocity * dt;

        self.zoom = self.clamp_zoom(self.zoom);

        error.abs() > SNAP_THRESHOLD || self.zoom_velocity.abs() > VELOCITY_THRESHOLD
    }
}
