//! Applying floating/maximized/fullscreen layout to the current image.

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

    pub(crate) fn apply_fullscreen_layout_for_current_image(&mut self, ctx: &egui::Context) {
        // This fits one image to the screen, which is the solo view's layout. The strip and the
        // grid have their own camera: running it there scaled their columns by a single image's
        // fit factor and left a black band on the right.
        if !self.mode().is_solo() {
            return;
        }

        let current_path = self.image_list.get(self.current_index).cloned();
        let force_fit = current_path
            .as_ref()
            .is_some_and(|path| self.strip_open_force_fit_path.as_ref() == Some(path));

        // A viewer closed on this very file comes back to the camera it was closed at, before the
        // per-image memory or the default fit gets a say.
        if self.restore_parked_fullscreen_view_pending {
            self.restore_parked_fullscreen_view_pending = false;
            if let Some((path, state)) = self.parked_fullscreen_view.clone() {
                if current_path.as_ref() == Some(&path) {
                    self.apply_fullscreen_view_state(&state);
                    return;
                }
            }
        }

        // A freshly carried floating view takes precedence over a stale fullscreen map entry.
        if !force_fit {
            if self.apply_pending_floating_fullscreen_view_state() {
                return;
            }
        }

        // Check if we have a saved view state for this image (fullscreen per-image memory).
        if let Some(path) = current_path.as_ref() {
            if self.restore_fullscreen_view_state(path) {
                // State was restored, don't apply default layout
                return;
            }
        }

        self.fit_solo_fullscreen_view(ctx);
        if force_fit {
            self.strip_open_force_fit_path = None;
        }
    }

    /// Fits the solo image to the display the window is on, ignoring every remembered camera.
    ///
    /// The fullscreen entry paths restore the camera an image was last looked at, which is a
    /// camera for the display it was looked at on: a window carried to a display of another size
    /// needs the fit that display allows, not that memory.
    pub(crate) fn fit_solo_fullscreen_view(&mut self, ctx: &egui::Context) {
        self.current_fullscreen_view_has_memory = false;
        self.offset = egui::Vec2::ZERO;
        self.reset_precise_rotation();

        // Get dimensions from either image or video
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

    /// The bounds a fullscreen fit is computed against, in points.
    ///
    /// A natively maximized window (native fullscreen transition or maximized floating entry)
    /// is at the work area; otherwise the fit uses the actual fullscreen target rectangle of the
    /// current display (the work area for windowed fullscreen with a visible taskbar, the whole
    /// display for borderless fullscreen and for an auto-hide taskbar).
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

    /// Fits the media to the display a Win+Shift+arrow carried the fullscreen window to.
    ///
    /// A solo image is fitted without its remembered camera, which belongs to the display it came
    /// from. The strip and the grid carry their own camera — row heights and column widths come
    /// from the viewport size — so after the window arrives at another size the camera is still
    /// framing the old display. Each layout is fitted again from the same entry point that fits it
    /// on the way in, keeping the item being viewed.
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

    pub(crate) fn tick_floating_zoom_animation(&mut self, ctx: &egui::Context) -> bool {
        if self.mode().is_fullscreen() {
            self.zoom_target = self.zoom;
            self.zoom_velocity = 0.0;
            return false;
        }

        // While resizing, waiting for a deferred floating layout or driving the layered zoom
        // stage, do not mutate zoom via spring (except during a 1-frame keyboard-interrupt
        // handoff where the keyboard action owns `zoom_target`).
        if self.is_resizing
            || self.pending_floating_layout.is_some()
            || (self.floating_zoom_stage_active() && !self.floating_zoom_key_interrupt_pending())
        {
            self.zoom_target = self.zoom;
            self.zoom_velocity = 0.0;
            return false;
        }

        let error = self.zoom_target - self.zoom;

        // Snap threshold - if we're very close, just snap to target
        const SNAP_THRESHOLD: f32 = 0.0005;
        const VELOCITY_THRESHOLD: f32 = 0.001;

        if error.abs() < SNAP_THRESHOLD && self.zoom_velocity.abs() < VELOCITY_THRESHOLD {
            self.zoom = self.zoom_target;
            self.zoom_velocity = 0.0;
            self.maybe_refresh_current_solo_image_lod();
            return false; // Animation complete, no repaint needed
        }

        // Critically-damped spring system for snappy, responsive animation
        // This eliminates overshoot while providing immediate response
        //
        // Physics: critically damped when damping_ratio = 1.0
        // x'' = -omega^2 * (x - target) - 2 * omega * x'
        //
        // Higher omega = faster response (snappier)
        // speed=0 means instant snap, speed=1-10 provides smooth animation

        let speed = self.config.zoom_animation_speed;

        // Speed 0 = instant snap
        if speed <= 0.0 {
            self.zoom = self.zoom_target;
            self.zoom_velocity = 0.0;
            self.maybe_refresh_current_solo_image_lod();
            return false;
        }

        // Scale omega: speed=5 gives omega~10 (smooth), speed=10 gives omega~20 (snappy)
        // Lower values = slower/smoother animation
        let omega = speed * 2.0;
        let omega_sq = omega * omega;

        let dt = ctx.input(|i| i.stable_dt).min(0.033); // Cap at ~30fps minimum for stability

        // Semi-implicit Euler integration for stability:
        // 1. Update velocity with spring force and damping
        // 2. Update position with new velocity
        let spring_force = omega_sq * error;
        let damping_force = 2.0 * omega * self.zoom_velocity;

        // Acceleration = spring force - damping (critically damped: damping = 2*omega)
        let acceleration = spring_force - damping_force;

        self.zoom_velocity += acceleration * dt;
        self.zoom += self.zoom_velocity * dt;

        // Clamp zoom to valid range
        self.zoom = self.clamp_zoom(self.zoom);

        // Return whether animation needs to continue
        error.abs() > SNAP_THRESHOLD || self.zoom_velocity.abs() > VELOCITY_THRESHOLD
    }
}
