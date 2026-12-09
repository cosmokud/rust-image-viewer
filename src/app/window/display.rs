//! Display lookup for the main window.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn monitor_size_points(&self, ctx: &egui::Context) -> egui::Vec2 {
        // The display the window is on, never the primary: a window moved to monitor 2 that still
        // sized itself against monitor 1 is what resized it on every layout pass.
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display(ctx) {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                return egui::vec2(
                    display.monitor.width() as f32 / ppp,
                    display.monitor.height() as f32 / ppp,
                );
            }
        }

        Self::floating_monitor_bounds_for_layout(
            ctx.input(|i| i.raw.viewport().monitor_size),
            self.screen_size,
            self.last_known_monitor_size,
        )
    }

    /// The display owning the window: the one nearest the window's centre.
    #[cfg(target_os = "windows")]
    pub(crate) fn current_display(
        &self,
        ctx: &egui::Context,
    ) -> Option<crate::window_geometry::Display> {
        use crate::window_geometry::display_for_window_centre;

        if let Some(rect) = self.main_window_rect_physical(ctx) {
            return display_for_window_centre(rect);
        }

        // No usable window rect: fall back to the monitor size the viewport reports, which is
        // physical pixels, and ask the display nearest its centre.
        let monitor = Self::floating_monitor_bounds_for_layout(
            ctx.input(|i| i.raw.viewport().monitor_size),
            self.screen_size,
            self.last_known_monitor_size,
        );
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return None;
        }
        crate::window_geometry::display_at(((monitor.x * ppp) as i32, (monitor.y * ppp) as i32))
    }

    /// The display owning the window, without an egui context: the window rect is the only
    /// question, and the OS answers it synchronously.
    #[cfg(target_os = "windows")]
    pub(crate) fn current_display_from_window_rect(
        &self,
    ) -> Option<crate::window_geometry::Display> {
        let rect = crate::windows_env::window_rect(self.resolved_main_hwnd())?;
        crate::window_geometry::display_for_window_centre(crate::window_geometry::Rect::new(
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
        ))
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn current_display(
        &self,
        _ctx: &egui::Context,
    ) -> Option<crate::window_geometry::Display> {
        None
    }

    /// The main window's outer rectangle in physical pixels.
    #[cfg(target_os = "windows")]
    pub(crate) fn main_window_rect_physical(
        &self,
        ctx: &egui::Context,
    ) -> Option<crate::window_geometry::Rect> {
        use crate::window_geometry::Rect;

        let hwnd = self.resolved_main_hwnd();
        if let Some(rect) = crate::windows_env::window_rect(hwnd) {
            return Some(Rect::new(rect.left, rect.top, rect.right, rect.bottom));
        }

        let outer = ctx.input(|i| i.raw.viewport().outer_rect)?;
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return None;
        }
        let size = outer.size() * ppp;
        Some(Rect::new(
            (outer.min.x * ppp).round() as i32,
            (outer.min.y * ppp).round() as i32,
            (outer.min.x * ppp).round() as i32 + size.x.round() as i32,
            (outer.min.y * ppp).round() as i32 + size.y.round() as i32,
        ))
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn park_window_on_its_display(
        &mut self,
        hwnd: winapi::shared::windef::HWND,
        ctx: &egui::Context,
    ) {
        let Some(display) = self.current_display(ctx) else {
            return;
        };
        let Some(outer) = self.main_window_rect_physical(ctx) else {
            return;
        };
        // No-op when already inside: only the two edges the buttons live on are corrected.
        let (left, top) = crate::window_geometry::clamp_into(display.work, outer);
        if left == outer.left && top == outer.top {
            return;
        }
        crate::windows_env::set_window_rect(hwnd, left, top, outer.width(), outer.height());
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn reassert_position_after_restore(&mut self, ctx: &egui::Context) {
        let Some(anchor) = self.maximize_restore_anchor.take() else {
            return;
        };
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return;
        }

        // OS restore puts the window back where it thinks it belongs; keep it on the display
        // the maximize started from, and inside that display's work area.
        let display = crate::window_geometry::display_for_window_centre(anchor)
            .or_else(|| self.current_display(ctx));
        let Some(display) = display else {
            return;
        };
        let size = self
            .main_window_rect_physical(ctx)
            .map(|rect| (rect.width(), rect.height()))
            .unwrap_or((anchor.width(), anchor.height()));
        let (left, top) = crate::window_geometry::clamp_into(
            display.work,
            crate::window_geometry::Rect::new(
                anchor.left,
                anchor.top,
                anchor.left + size.0,
                anchor.top + size.1,
            ),
        );
        self.send_outer_position(ctx, egui::pos2(left as f32 / ppp, top as f32 / ppp));
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn resolved_main_hwnd(&self) -> winapi::shared::windef::HWND {
        if self.main_hwnd != 0 {
            return self.main_hwnd as winapi::shared::windef::HWND;
        }
        crate::windows_env::active_window_handle()
    }

    /// Records where the floating window stands, so a next/previous layout can keep it there
    /// and a fullscreen exit can come back to it. Skipped while fullscreen, maximized or in the
    /// middle of a transition, when the rectangle on screen is not the floating one.
    pub(crate) fn remember_floating_window_position(&mut self, ctx: &egui::Context) {
        if self.mode().is_fullscreen()
            || self.current_window_is_maximized(ctx)
            || self.is_resizing
            || self.floating_zoom_stage_active()
            || self.pending_window_resize.is_some()
            || self.floating_drag_start_outer_pos.is_some()
            || !self.startup_window_shown
            || self.startup_window_cloaked
            // The parked window is off the desktop: its rectangle is not the one to come back to.
            || self.viewer_window_hidden
        {
            return;
        }
        // A Win chord moves the window from outside the app, and egui's cached rectangle is the
        // one from before that move: remembering it would send the next file layout back to the
        // display the window just left.
        #[cfg(target_os = "windows")]
        if crate::windows_env::shell_owns_window_rect() {
            return;
        }

        if let Some(outer) = ctx.input(|input| input.raw.viewport().outer_rect) {
            self.floating_window_position = Some(outer.min);
        }
    }

    /// A remembered corner for a wanted inner size: pulled back inside the display's work area,
    /// so a window that grew on a smaller file is still fully reachable on a larger one.
    pub(crate) fn floating_position_for_inner(
        &self,
        ctx: &egui::Context,
        position: egui::Pos2,
        inner_size: egui::Vec2,
    ) -> egui::Pos2 {
        #[cfg(target_os = "windows")]
        {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                let outer = self.outer_size_for_inner(ctx, inner_size);
                let width = (outer.x * ppp).round() as i32;
                let height = (outer.y * ppp).round() as i32;
                let left = (position.x * ppp).round() as i32;
                let top = (position.y * ppp).round() as i32;
                let display = crate::window_geometry::display_at((left, top))
                    .or_else(|| self.current_display(ctx));
                if let Some(display) = display {
                    let (left, top) = crate::window_geometry::clamp_into(
                        display.work,
                        crate::window_geometry::Rect::new(left, top, left + width, top + height),
                    );
                    return egui::pos2(left as f32 / ppp, top as f32 / ppp);
                }
            }
        }

        position
    }

    pub(crate) fn center_window_on_monitor(&mut self, ctx: &egui::Context, inner_size: egui::Vec2) {
        let position = self.floating_centred_position(ctx, inner_size);
        self.send_outer_position(ctx, position);
    }

    /// Where a floating window of `inner_size` stands when it is centred on its display.
    pub(crate) fn floating_centred_position(
        &self,
        ctx: &egui::Context,
        inner_size: egui::Vec2,
    ) -> egui::Pos2 {
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display(ctx) {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                // Physical pixels throughout: the outer box (inner + chrome) is centred in the
                // display's work area, and only the final position is handed back in points.
                let outer = self.outer_size_for_inner(ctx, inner_size);
                let outer_w = (outer.x * ppp).round() as i32;
                let outer_h = (outer.y * ppp).round() as i32;
                let (left, top) = crate::window_geometry::centre_in(display.work, outer_w, outer_h);
                return egui::pos2(left as f32 / ppp, top as f32 / ppp);
            }
        }

        let monitor = self.monitor_size_points(ctx);
        let x = (monitor.x - inner_size.x) * 0.5;
        let y = (monitor.y - inner_size.y) * 0.5;
        egui::pos2(x.max(0.0), y)
    }

    /// Moves and sizes the viewer in one window placement.
    ///
    /// A move and a resize asked for separately reach the compositor as two rectangles, and the
    /// first one is on screen for a frame with the old content clipped into it: floating leaves
    /// its corner for the display's origin before it grows, and fullscreen shrinks in that origin
    /// before it moves back. Either way the desktop shows through for a frame. Writing the whole
    /// rectangle in one `SetWindowPos` leaves no intermediate rectangle to see.
    pub(crate) fn place_viewer_window(
        &mut self,
        ctx: &egui::Context,
        inner_size: egui::Vec2,
        outer_pos: egui::Pos2,
    ) {
        if inner_size.x < 1.0 || inner_size.y < 1.0 {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                let outer = self.outer_size_for_inner(ctx, inner_size);
                let width = (outer.x * ppp).round() as i32;
                let height = (outer.y * ppp).round() as i32;
                let left = (outer_pos.x * ppp).round() as i32;
                let top = (outer_pos.y * ppp).round() as i32;
                let rect = crate::window_geometry::Rect::new(left, top, left + width, top + height);
                // Identical placement already pending: re-posting it would only re-arm
                // the cover wait and repaint for a surface reconfigure that changes
                // nothing (the end-of-frame apply still runs and requests its repaint).
                if self.pending_viewer_rect == Some(rect) {
                    return;
                }
                self.pending_viewer_rect = Some(rect);
                ctx.request_repaint();
                return;
            }
        }

        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(inner_size));
        self.send_outer_position(ctx, outer_pos);
    }

    /// Hands the placement this frame asked for to the window, to be applied once the frame is
    /// painted.
    ///
    /// Placing it here, inside the frame, is what showed the desktop through the window while it
    /// grew: the frame still being painted holds the old surface size, so only the part of it the
    /// old rectangle covers was written and the rest was the desktop. The placement is posted
    /// instead and lands after that frame is presented; the redraw that follows paints the whole
    /// new rectangle.
    pub(crate) fn apply_pending_viewer_rect(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "windows")]
        if let Some(rect) = self.pending_viewer_rect.take() {
            // A resize over a display is covered with the frame the app painted last, which egui
            // hands over the frame after it is asked for. A resize that cannot be covered — one
            // that stays inside the window's own area, or one whose frame never arrives — goes
            // ahead regardless.
            // The picture has to be of the frame the window is showing now. One taken before the
            // window last changed size is of the wrong rectangle — it was the size the window had
            // before it went fullscreen — and standing it over the resize looks worse than the
            // hole it stands in for.
            let hwnd = self.resolved_main_hwnd();
            // Already at the wanted rectangle: posting it again would resize the wgpu
            // surface to the size it already has. Nothing to cover, nothing to move.
            if self
                .main_window_rect_physical(ctx)
                .is_some_and(|current| current == rect)
            {
                self.transition_cover = None;
                self.transition_cover_waits = 0;
                self.cover_next_placement = false;
                return;
            }
            let window_visible = self.startup_window_shown
                && !self.startup_window_cloaked
                && crate::windows_env::is_window_visible(hwnd)
                && !crate::windows_env::is_window_cloaked(hwnd);
            if !window_visible {
                self.transition_cover = None;
                *self.pending_transition_screenshot.lock() = None;
                self.transition_cover_waits = 0;
                self.cover_next_placement = false;
                if crate::windows_env::post_window_rect(hwnd, rect) {
                    ctx.request_repaint();
                }
                return;
            }
            let (frame_w, frame_h) = self.frame_size_in_pixels(ctx);
            let cover_is_current = self
                .transition_cover
                .as_ref()
                .is_some_and(|(width, height, _)| *width == frame_w && *height == frame_h);
            let touches_a_display = crate::windows_env::rect_covers_display(rect)
                || crate::windows_env::window_covers_display(hwnd);
            let cover_wanted = touches_a_display || self.cover_next_placement;
            if cover_wanted && !cover_is_current && self.transition_cover_waits < 3 {
                self.transition_cover = None;
                self.transition_cover_waits += 1;
                self.pending_viewer_rect = Some(rect);
                let slot = Arc::clone(&self.pending_transition_screenshot);
                *slot.lock() = None;
                let repaint_ctx = ctx.clone();
                ctx.request_screenshot(move |image| {
                    *slot.lock() = Some(image);
                    repaint_ctx.request_repaint();
                });
                ctx.request_repaint();
                return;
            }
            self.transition_cover_waits = 0;
            self.cover_next_placement = false;
            if let Some((width, height, cover)) = self.transition_cover.as_ref() {
                crate::windows_env::set_pending_cover(rect, *width, *height, cover);
                self.transition_cover = None;
            }
            if crate::windows_env::post_window_rect(self.resolved_main_hwnd(), rect) {
                ctx.request_repaint();
            }
            return;
        }

        let _ = ctx;
    }

    /// The size of the frame the window is showing, in physical pixels.
    #[cfg(target_os = "windows")]
    fn frame_size_in_pixels(&self, ctx: &egui::Context) -> (usize, usize) {
        let ppp = ctx.pixels_per_point();
        let inner = ctx.input(|input| input.raw.viewport().inner_rect.map(|rect| rect.size()));
        match inner {
            Some(inner) => (
                (inner.x * ppp).round().max(0.0) as usize,
                (inner.y * ppp).round().max(0.0) as usize,
            ),
            None => (0, 0),
        }
    }

    /// Outer size (inner plus decorations) for a wanted inner size, in points.
    pub(crate) fn outer_size_for_inner(
        &self,
        ctx: &egui::Context,
        inner_size: egui::Vec2,
    ) -> egui::Vec2 {
        let (inner_rect, outer_rect) =
            ctx.input(|i| (i.raw.viewport().inner_rect, i.raw.viewport().outer_rect));
        match (inner_rect, outer_rect) {
            (Some(inner), Some(outer)) => inner_size + (outer.size() - inner.size()),
            _ => inner_size,
        }
    }

    /// Refreshes `fps_display_refresh_hz` from the monitor hosting the main window.
    pub(crate) fn refresh_display_refresh_hz(&mut self, force: bool) {
        #[cfg(target_os = "windows")]
        let hwnd = self.resolved_main_hwnd() as isize;
        #[cfg(not(target_os = "windows"))]
        let hwnd = self.main_hwnd;

        let hwnd_changed = hwnd != 0 && hwnd != self.last_monitor_refresh_hz_hwnd;
        let interval_due =
            self.last_monitor_refresh_hz_check_at.elapsed() >= Duration::from_millis(500);
        if !force && !hwnd_changed && !interval_due {
            return;
        }

        self.last_monitor_refresh_hz_check_at = Instant::now();
        if hwnd != 0 {
            self.last_monitor_refresh_hz_hwnd = hwnd;
        }
        if let Some(hz) = get_monitor_refresh_hz_for_hwnd(hwnd) {
            self.fps_display_refresh_hz = Some(hz);
        }
    }
}
