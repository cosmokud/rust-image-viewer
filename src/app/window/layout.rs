//! Monitor bounds fallbacks, floating-window reachability clamp and display scale re-basing.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Monitor bounds in points for layout: viewport-reported monitor -> last known monitor ->
    /// current viewport size (each must be finite and positive), else 1x1.
    pub(crate) fn floating_monitor_bounds_for_layout(
        viewport_monitor: Option<egui::Vec2>,
        current_viewport: egui::Vec2,
        last_known_monitor: egui::Vec2,
    ) -> egui::Vec2 {
        viewport_monitor
            .and_then(Self::valid_layout_bounds)
            .or_else(|| Self::valid_layout_bounds(last_known_monitor))
            .or_else(|| Self::valid_layout_bounds(current_viewport))
            .unwrap_or(egui::vec2(1.0, 1.0))
    }

    /// Caches the viewport-reported monitor size (points) when valid.
    pub(crate) fn refresh_last_known_monitor_size(&mut self, ctx: &egui::Context) {
        if let Some(monitor) = ctx
            .input(|i| i.raw.viewport().monitor_size)
            .and_then(Self::valid_layout_bounds)
        {
            self.last_known_monitor_size = monitor;
        }
    }

    /// Keeps the floating window reachable when it ends up entirely off its display: clamps
    /// position only (never size) into `clamp_into(display.work)` on Windows, or the work area at
    /// the window centre elsewhere; overhang past any edge is kept. Skipped while fullscreen/strip,
    /// resizing/panning/zooming, resize/layout/drag pending, startup hidden/cloaked, parked,
    /// maximized, scale restore in flight, native move loop active, or the shell owns the rect.
    pub(crate) fn enforce_floating_window_buttons_on_display(&mut self, ctx: &egui::Context) {
        if self.mode().is_fullscreen()
            || self.is_resizing
            || self.is_panning
            || self.floating_zoom_stage_active()
            || self.pending_window_resize.is_some()
            || self.pending_media_layout
            || self.floating_drag_start_outer_pos.is_some()
            || !self.startup_window_shown
            || self.startup_window_cloaked
            // A parked viewer stands off-desktop on purpose; pulling it back would undo the close.
            || self.viewer_window_hidden
            || self.current_window_is_maximized(ctx)
        {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            // Work area and window rect are both physical, so the clamp decision does not depend
            // on `pixels_per_point`. Stand down while the scale guard's restore (or our own flag)
            // is writing the window size: that restore is the authority for this geometry.
            if self.scale_restore_in_flight || crate::windows_env::is_scale_restore_in_flight() {
                return;
            }

            // OS modal move/size loop or an app-started native drag owns the rect; do not fight it.
            if crate::windows_env::is_native_size_move_active() {
                return;
            }

            // A Win chord moves the window outside the app: mid-move, the display under its centre
            // is still the one it is leaving, so clamping would drag it straight back and
            // Win+Shift+arrows would never arrive (`shell_owns_window_rect` = Win/recent chord).
            if crate::windows_env::shell_owns_window_rect() {
                return;
            }

            let Some(display) = self.current_display(ctx) else {
                return;
            };
            let Some(outer) = self.main_window_rect_physical(ctx) else {
                return;
            };
            let (left, top) = crate::window_geometry::clamp_into(display.work, outer);
            if left == outer.left && top == outer.top {
                return;
            }

            let ppp = ctx.pixels_per_point();
            if !ppp.is_finite() || ppp <= 0.01 {
                return;
            }
            self.send_outer_position(ctx, egui::pos2(left as f32 / ppp, top as f32 / ppp));
            return;
        }

        #[cfg(not(target_os = "windows"))]
        {
            let Some(outer) = ctx.input(|i| i.raw.viewport().outer_rect) else {
                return;
            };
            let Some(work) = monitor_work_area_points_at(outer.center(), ctx.pixels_per_point())
            else {
                return;
            };

            let mut corrected = outer.min;
            if corrected.y + outer.height() <= work.min.y {
                corrected.y = work.min.y;
            } else if corrected.y >= work.max.y {
                corrected.y = work.max.y - outer.height();
            }
            if corrected.x + outer.width() <= work.min.x {
                corrected.x = work.min.x;
            } else if corrected.x >= work.max.x {
                corrected.x = work.max.x - outer.width();
            }

            if (corrected - outer.min).length() > 0.5 {
                self.send_outer_position(ctx, corrected);
            }
        }
    }

    pub(crate) fn track_display_scale_change(&mut self, ctx: &egui::Context) {
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return;
        }

        let previous = self.last_ppp;
        if previous <= 0.0 || (ppp - previous).abs() <= 0.0001 {
            self.last_ppp = ppp;
            self.scale_restore_in_flight = false;
            return;
        }

        self.last_ppp = ppp;
        let zoom_before = self.zoom;

        // Read only on a scale change: the guard may fire a frame before the new ppp reaches egui,
        // and the pending flag must survive until both meet.
        let restored = {
            #[cfg(target_os = "windows")]
            {
                crate::windows_env::take_scale_restore_event()
            }
            #[cfg(not(target_os = "windows"))]
            {
                false
            }
        };
        // A point changed size, so media measured in points must scale by the same ratio or it
        // lands at a different physical size. Rescale on every reported change, not only guard
        // events: the OS reports several values across a seam and rescaling a subset leaves a
        // move there-and-back at a different zoom; the plain ratio telescopes back exactly.
        let inverse_scale = previous / ppp;
        self.zoom *= inverse_scale;
        self.zoom_target *= inverse_scale;
        self.offset *= inverse_scale;
        if let Some(cap) = self.floating_size_cap.as_mut() {
            *cap *= inverse_scale;
        }
        // Deferred floating placements target a logical size/zoom for a physical rect, and the
        // snapshot view restores a physical camera: rescale target_inner_size/target_zoom and
        // restore_view so both survive a DPI change before they land.
        if let Some(pending) = self.pending_floating_layout.as_mut() {
            pending.target_inner_size *= inverse_scale;
            pending.target_zoom *= inverse_scale;
            if let Some(restore) = pending.restore_view.as_mut() {
                restore.zoom *= inverse_scale;
                restore.zoom_target *= inverse_scale;
                restore.offset *= inverse_scale;
                if let Some(cap) = restore.floating_size_cap.as_mut() {
                    *cap *= inverse_scale;
                }
            }
        }
        self.refresh_display_refresh_hz(true);
        crate::diag::trace(
            "rect",
            &format!(
                "scale change previous={previous} now={ppp} restored={restored} zoom {zoom_before} -> {} ratio={inverse_scale}",
                self.zoom,
            ),
        );

        if restored {
            self.scale_restore_in_flight = true;

            // The in-window zoom lock was measured in the old point size.
            self.floating_zoom_inside_window_locked = false;
            self.pending_media_layout = false;
        } else {
            // No guard restore in flight (maximized window, or a size the app chose): clear the
            // flag. The zoom/offset rescale above still applies to every reported scale change.
            self.scale_restore_in_flight = false;
        }

        // Borderless fullscreen scale change: the old rect is in the old display's pixels and
        // would leave a gap or overshoot on the new one. Check the live rect against the current
        // display's target (not the DPI handler's placement) and re-request it when off target.
        #[cfg(target_os = "windows")]
        if self.mode().is_fullscreen()
            && crate::windows_env::fullscreen_target_active()
            && !self.toggle_fullscreen
            && !self.is_resizing
            && self.pending_window_resize.is_none()
            && self.viewer_place_frames == 0
            && !self.viewer_window_hidden
            && !self.current_window_is_maximized(ctx)
            && !self.fullscreen_window_on_target(ctx)
        {
            self.request_borderless_fullscreen_rect(ctx);
        }
    }
}
