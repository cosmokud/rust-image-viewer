//! Floating-window manual resize: aspect-preserving size math and native/viewport placement.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Converts a manual floating-resize target into one physical outer rect, anchoring the edge
/// opposite `direction` to the rounded physical start rect (`start_outer_pos` +
/// `start_inner_size`) so repeated drag frames cannot drift. Left/Right re-centre y from
/// `new_pos`, Top/Bottom re-centre x; `None` for bad ppp, non-positive rounded size, or `None`
/// direction. Borderless floating windows have outer == client (`apply_pending_viewer_rect`).
pub(crate) fn floating_resize_physical_rect(
    start_outer_pos: egui::Pos2,
    start_inner_size: egui::Vec2,
    new_pos: egui::Pos2,
    new_size: egui::Vec2,
    ppp: f32,
    direction: ResizeDirection,
) -> Option<(i32, i32, i32, i32)> {
    if !ppp.is_finite() || ppp <= 0.01 {
        return None;
    }
    let width = (new_size.x * ppp).round() as i32;
    let height = (new_size.y * ppp).round() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }
    let start_left = (start_outer_pos.x * ppp).round() as i32;
    let start_top = (start_outer_pos.y * ppp).round() as i32;
    let start_right = ((start_outer_pos.x + start_inner_size.x) * ppp).round() as i32;
    let start_bottom = ((start_outer_pos.y + start_inner_size.y) * ppp).round() as i32;
    let centred_x = (new_pos.x * ppp).round() as i32;
    let centred_y = (new_pos.y * ppp).round() as i32;

    let left = match direction {
        ResizeDirection::Right | ResizeDirection::BottomRight | ResizeDirection::TopRight => {
            start_left
        }
        ResizeDirection::Left | ResizeDirection::TopLeft | ResizeDirection::BottomLeft => {
            start_right - width
        }
        ResizeDirection::Top | ResizeDirection::Bottom => centred_x,
        ResizeDirection::None => return None,
    };
    let top = match direction {
        ResizeDirection::Bottom | ResizeDirection::BottomRight | ResizeDirection::BottomLeft => {
            start_top
        }
        ResizeDirection::Top | ResizeDirection::TopLeft | ResizeDirection::TopRight => {
            start_bottom - height
        }
        ResizeDirection::Left | ResizeDirection::Right => centred_y,
        ResizeDirection::None => return None,
    };
    let right = left + width;
    let bottom = top + height;
    Some((left, top, right, bottom))
}

impl ImageViewer {
    /// Cursor icon for a resize edge/corner (`None` -> `Default`).
    pub(crate) fn get_resize_cursor(&self, direction: ResizeDirection) -> egui::CursorIcon {
        match direction {
            ResizeDirection::Left | ResizeDirection::Right => egui::CursorIcon::ResizeHorizontal,
            ResizeDirection::Top | ResizeDirection::Bottom => egui::CursorIcon::ResizeVertical,
            ResizeDirection::TopLeft | ResizeDirection::BottomRight => egui::CursorIcon::ResizeNwSe,
            ResizeDirection::TopRight | ResizeDirection::BottomLeft => egui::CursorIcon::ResizeNeSw,
            ResizeDirection::None => egui::CursorIcon::Default,
        }
    }

    /// Manual floating resize for `direction` preserving aspect: first call latches
    /// `resize_start_*` and returns, later calls apply physical-px delta in points. 200x150 min /
    /// 16000 cap, corners pick the closer candidate, opposite edge anchored. No-op in fullscreen,
    /// natively maximized, or without dims; Windows `set_window_rect`, else viewport commands.
    pub(crate) fn resize_floating_keep_aspect(
        &mut self,
        ctx: &egui::Context,
        direction: ResizeDirection,
    ) {
        if self.mode().is_fullscreen() {
            return;
        }
        // Sending OuterPosition/InnerSize while natively maximized makes winit restore the
        // window as a side-effect; a manual floating resize never belongs on a zoomed window.
        if self.current_window_is_maximized(ctx) {
            return;
        }
        let Some((media_w_u, media_h_u)) = self.media_display_dimensions() else {
            return;
        };
        if media_w_u == 0 || media_h_u == 0 {
            return;
        }
        let media_w = media_w_u as f32;
        let media_h = media_h_u as f32;
        let aspect = media_w / media_h;

        let Some(current_cursor_screen) = get_global_cursor_pos() else {
            return;
        };

        let (start_outer_pos, start_inner_size, start_cursor_screen) = match (
            self.resize_start_outer_pos,
            self.resize_start_inner_size,
            self.resize_start_cursor_screen,
        ) {
            (Some(p), Some(s), Some(c)) => (p, s, c),
            _ => {
                let outer_pos = ctx
                    .input(|i| i.raw.viewport().outer_rect)
                    .map(|r| r.min)
                    .unwrap_or(egui::Pos2::ZERO);
                let inner_size = ctx
                    .input(|i| i.raw.viewport().inner_rect)
                    .map(|r| r.size())
                    .unwrap_or_else(|| ctx.content_rect().size());

                self.resize_start_outer_pos = Some(outer_pos);
                self.resize_start_inner_size = Some(inner_size);
                self.resize_start_cursor_screen = Some(current_cursor_screen);
                self.resize_last_size = None;
                return;
            }
        };

        let delta = {
            let ppp = ctx.pixels_per_point();
            if !ppp.is_finite() || ppp <= 0.01 {
                return;
            }
            // The cursor position is physical screen pixels; the resize geometry is in points.
            (current_cursor_screen - start_cursor_screen) / ppp
        };

        let clamp_min_w: f32 = 200.0;
        let clamp_min_h: f32 = 150.0;
        let max_size = egui::Vec2::new(16000.0, 16000.0);

        let start_left = start_outer_pos.x.round();
        let start_top = start_outer_pos.y.round();
        let start_right = (start_outer_pos.x + start_inner_size.x).round();
        let start_bottom = (start_outer_pos.y + start_inner_size.y).round();
        let start_w = start_right - start_left;
        let start_h = start_bottom - start_top;
        let start_center_x = start_left + start_w * 0.5;
        let start_center_y = start_top + start_h * 0.5;

        let size_from_width = |w: f32| -> (f32, f32) {
            let w = w.clamp(clamp_min_w, max_size.x);
            let h = (w / aspect).clamp(clamp_min_h, max_size.y);
            let w = h * aspect;
            (w.round(), h.round())
        };

        let size_from_height = |h: f32| -> (f32, f32) {
            let h = h.clamp(clamp_min_h, max_size.y);
            let w = (h * aspect).clamp(clamp_min_w, max_size.x);
            let h = w / aspect;
            (w.round(), h.round())
        };

        let (new_w, new_h) = match direction {
            ResizeDirection::Right => size_from_width(start_w + delta.x),
            ResizeDirection::Bottom => size_from_height(start_h + delta.y),
            ResizeDirection::BottomRight => {
                let dx = start_w + delta.x;
                let dy = start_h + delta.y;
                let (w1, h1) = size_from_width(dx);
                let (w2, h2) = size_from_height(dy);
                let e1 = (w1 - dx).powi(2) + (h1 - dy).powi(2);
                let e2 = (w2 - dx).powi(2) + (h2 - dy).powi(2);
                if e1 <= e2 {
                    (w1, h1)
                } else {
                    (w2, h2)
                }
            }
            ResizeDirection::Left => size_from_width(start_w - delta.x),
            ResizeDirection::Top => size_from_height(start_h - delta.y),
            ResizeDirection::TopLeft => {
                let dx = start_w - delta.x;
                let dy = start_h - delta.y;
                let (w1, h1) = size_from_width(dx);
                let (w2, h2) = size_from_height(dy);
                let e1 = (w1 - dx).powi(2) + (h1 - dy).powi(2);
                let e2 = (w2 - dx).powi(2) + (h2 - dy).powi(2);
                if e1 <= e2 {
                    (w1, h1)
                } else {
                    (w2, h2)
                }
            }
            ResizeDirection::TopRight => {
                let dx = start_w + delta.x;
                let dy = start_h - delta.y;
                let (w1, h1) = size_from_width(dx);
                let (w2, h2) = size_from_height(dy);
                let e1 = (w1 - dx).powi(2) + (h1 - dy).powi(2);
                let e2 = (w2 - dx).powi(2) + (h2 - dy).powi(2);
                if e1 <= e2 {
                    (w1, h1)
                } else {
                    (w2, h2)
                }
            }
            ResizeDirection::BottomLeft => {
                let dx = start_w - delta.x;
                let dy = start_h + delta.y;
                let (w1, h1) = size_from_width(dx);
                let (w2, h2) = size_from_height(dy);
                let e1 = (w1 - dx).powi(2) + (h1 - dy).powi(2);
                let e2 = (w2 - dx).powi(2) + (h2 - dy).powi(2);
                if e1 <= e2 {
                    (w1, h1)
                } else {
                    (w2, h2)
                }
            }
            ResizeDirection::None => return,
        };

        let (new_x, new_y) = match direction {
            ResizeDirection::Right => (start_left, start_center_y - new_h * 0.5),
            ResizeDirection::Bottom => (start_center_x - new_w * 0.5, start_top),
            ResizeDirection::BottomRight => (start_left, start_top),
            ResizeDirection::Left => (start_right - new_w, start_center_y - new_h * 0.5),
            ResizeDirection::Top => (start_center_x - new_w * 0.5, start_bottom - new_h),
            ResizeDirection::TopLeft => (start_right - new_w, start_bottom - new_h),
            ResizeDirection::TopRight => (start_left, start_bottom - new_h),
            ResizeDirection::BottomLeft => (start_right - new_w, start_top),
            ResizeDirection::None => return,
        };

        let new_size = egui::Vec2::new(new_w, new_h);
        let new_pos = egui::pos2(new_x, new_y);
        let ppp = ctx.pixels_per_point();
        // Zoomed-inside-window: keep zoom and lock; else refit zoom to new size and reset pan.
        let keep_zoom_inside_window_mode = self
            .image_display_size_at_zoom()
            .and_then(|display_size| {
                ctx.input(|i| i.raw.viewport().inner_rect)
                    .map(|inner_rect| {
                        floating_image_exceeds_window_size(
                            (display_size.x, display_size.y),
                            (inner_rect.width(), inner_rect.height()),
                            ppp,
                        )
                    })
            })
            .unwrap_or(false);

        if keep_zoom_inside_window_mode {
            self.floating_zoom_inside_window_locked = true;
            self.zoom_target = self.zoom;
        } else {
            self.floating_zoom_inside_window_locked = false;
            let new_zoom = self.clamp_zoom((new_w / media_w).min(new_h / media_h));
            self.zoom = new_zoom;
            self.zoom_target = new_zoom;
            self.offset = egui::Vec2::ZERO;
        }
        self.zoom_velocity = 0.0;
        self.resize_last_size = Some(new_size);

        #[cfg(target_os = "windows")]
        {
            let hwnd = self.resolved_main_hwnd();
            if !hwnd.is_null() {
                if let Some((left, top, right, bottom)) = floating_resize_physical_rect(
                    start_outer_pos,
                    start_inner_size,
                    new_pos,
                    new_size,
                    ppp,
                    direction,
                ) {
                    crate::windows_env::clear_posted_window_rect();
                    self.pending_viewer_rect = None;
                    self.cancel_transition_cover_wait();
                    crate::windows_env::strip_thick_frame(hwnd);
                    if crate::windows_env::set_window_rect(
                        hwnd,
                        left,
                        top,
                        right - left,
                        bottom - top,
                    ) {
                        return;
                    }
                }
            }
        }

        match direction {
            ResizeDirection::BottomRight => {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(new_size));
            }
            _ => {
                self.send_outer_position(ctx, new_pos);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(new_size));
            }
        }
    }
}
