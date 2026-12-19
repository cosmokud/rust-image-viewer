//! Floating window dragging and window moves.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn floating_zoom_inside_window_active(&self, ctx: &egui::Context) -> bool {
        if self.mode().is_fullscreen() {
            return false;
        }

        let Some(display_size) = self.image_display_size_at_zoom() else {
            return false;
        };

        let ppp = ctx.pixels_per_point();
        ctx.input(|i| i.raw.viewport().inner_rect)
            .map(|inner_rect| {
                floating_image_exceeds_window_size(
                    (display_size.x, display_size.y),
                    (inner_rect.width(), inner_rect.height()),
                    ppp,
                )
            })
            .unwrap_or(false)
    }

    /// Window outer position in physical screen pixels for a floating-window drag, so a
    /// mid-drag `pixels_per_point` change (monitor with a different DPI scale) cannot leak into
    /// the delta.
    pub(crate) fn floating_drag_target_outer_phys(
        start_outer_physical: egui::Pos2,
        start_cursor_physical: egui::Pos2,
        current_cursor_physical: egui::Pos2,
    ) -> egui::Pos2 {
        start_outer_physical + (current_cursor_physical - start_cursor_physical)
    }

    /// The same target in egui points, as `ViewportCommand::OuterPosition` wants it.
    pub(crate) fn floating_drag_target_outer_pos(
        start_outer_physical: egui::Pos2,
        start_cursor_physical: egui::Pos2,
        current_cursor_physical: egui::Pos2,
        pixels_per_point: f32,
    ) -> egui::Pos2 {
        let ppp = pixels_per_point.max(0.01);
        Self::floating_drag_target_outer_phys(
            start_outer_physical,
            start_cursor_physical,
            current_cursor_physical,
        ) / ppp
    }

    pub(crate) fn drag_floating_window_without_native_snap(&mut self, ctx: &egui::Context) {
        if self.floating_zoom_inside_window_active(ctx) {
            self.floating_zoom_inside_window_locked = true;
        }

        let Some(current_cursor_physical) = get_global_cursor_pos() else {
            // Platforms without a global cursor query: hand the drag to the windowing system
            // once (it owns the move from there), instead of re-issuing StartDrag every frame.
            if self.floating_drag_start_outer_pos.is_none() {
                let ppp = ctx.pixels_per_point().max(0.01);
                self.floating_drag_start_outer_pos = ctx
                    .input(|i| i.raw.viewport().outer_rect)
                    .map(|r| r.min * ppp);
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                ctx.request_repaint();
            }
            return;
        };

        let (start_outer_physical, start_cursor_physical) = match (
            self.floating_drag_start_outer_pos,
            self.floating_drag_start_cursor_screen,
        ) {
            (Some(outer), Some(cursor)) => (outer, cursor),
            _ => {
                let ppp = ctx.pixels_per_point().max(0.01);
                // Prefer the live window rectangle over egui's cached one so the anchor is the
                // place the window actually stands in physical pixels.
                #[cfg(target_os = "windows")]
                let outer_pos = crate::windows_env::window_rect(self.resolved_main_hwnd())
                    .map(|rect| egui::pos2(rect.left as f32, rect.top as f32))
                    .unwrap_or_else(|| {
                        ctx.input(|i| i.raw.viewport().outer_rect)
                            .map(|r| r.min * ppp)
                            .unwrap_or(egui::Pos2::ZERO)
                    });
                #[cfg(not(target_os = "windows"))]
                let outer_pos = ctx
                    .input(|i| i.raw.viewport().outer_rect)
                    .map(|r| r.min * ppp)
                    .unwrap_or(egui::Pos2::ZERO);
                self.floating_drag_start_outer_pos = Some(outer_pos);
                self.floating_drag_start_cursor_screen = Some(current_cursor_physical);
                // Keep repainting while the button is held so the loop keeps sampling the
                // cursor at its own cadence instead of egui's event cadence: that is what
                // keeps the window glued to the cursor when it overshoots the window.
                ctx.request_repaint();
                return;
            }
        };

        let ppp = ctx.pixels_per_point().max(0.01);
        if !self.floating_drag_threshold_crossed {
            let deadzone_px = (4.0 * ppp).max(4.0);
            if (current_cursor_physical - start_cursor_physical).length() < deadzone_px {
                ctx.request_repaint();
                return;
            }
            self.floating_drag_threshold_crossed = true;
        }

        let target_phys = Self::floating_drag_target_outer_phys(
            start_outer_physical,
            start_cursor_physical,
            current_cursor_physical,
        );
        // Write the move synchronously, inside this frame, instead of handing it to the
        // viewport command queue: that path posts an async SetWindowPos and invalidates the
        // window after Present, which costs a second CPU/GPU frame per move and drops the drag
        // to a fraction of the display's refresh rate. A direct physical move lands before
        // Present, keeps the loop paced by vsync, and stays in physical pixels across a DPI
        // change.
        #[cfg(target_os = "windows")]
        if crate::windows_env::move_window(
            self.resolved_main_hwnd(),
            target_phys.x.round() as i32,
            target_phys.y.round() as i32,
        ) {
            ctx.request_repaint();
            return;
        }
        let new_pos = target_phys / ppp;
        self.send_outer_position(ctx, new_pos);
        // A drag that outruns the window can lose pointer events (capture changes, and
        // cursor moves that no longer arrive once the cursor sits outside the window),
        // so keep the loop hot while the drag is alive: each frame re-samples the cursor.
        ctx.request_repaint();
    }

    pub(crate) fn apply_manga_pan_step_with_dt(
        &mut self,
        direction: f32,
        multiplier: f32,
        dt: f32,
    ) {
        let dt = dt.clamp(0.0, 1.0 / 30.0);
        let scroll_amount = self.config.manga_arrow_scroll_speed * 0.5 * multiplier * (dt * 60.0);
        if self.manga_add_scroll_target_delta(direction * scroll_amount) {
            self.manga_update_preload_queue();
        }
    }

    pub(crate) fn apply_manga_pan_step(&mut self, direction: f32, multiplier: f32) {
        let dt = self.manga_frame_scroll_dt();
        self.apply_manga_pan_step_with_dt(direction, multiplier, dt);
    }
}
