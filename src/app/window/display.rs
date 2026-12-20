//! Display lookup for the main window.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Frames a covered placement waits for the transition screenshot it asked for.
///
/// `eframe` captures the screenshot on the paint after the request, and `wgpu-core` returns the
/// read-back on a following queue submission, so a delivery needs a few frames to land. The cap
/// keeps a screenshot that never arrives from stalling the resize forever.
#[cfg(target_os = "windows")]
const TRANSITION_COVER_WAIT_FRAMES: u8 = 6;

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

    /// Where to settle the window before maximizing: `None` when it already overlaps the work
    /// area of the display it belongs to, otherwise the same size clamped into that work area.
    /// Executed inside the covered native maximize call so `WM_GETMINMAXINFO` picks the right
    /// display.
    #[cfg(target_os = "windows")]
    pub(crate) fn maximize_park_rect(
        &self,
        ctx: &egui::Context,
    ) -> Option<crate::window_geometry::Rect> {
        use crate::window_geometry::Rect;

        let display = self.current_display(ctx)?;
        let outer = self.main_window_rect_physical(ctx)?;
        let (left, top) = crate::window_geometry::clamp_into(display.work, outer);
        if left == outer.left && top == outer.top {
            return None;
        }
        Some(Rect::new(
            left,
            top,
            left + outer.width(),
            top + outer.height(),
        ))
    }

    /// The restored floating rectangle for a native restore: the pre-maximize anchor clamped into
    /// its display's work area, at the anchor's own size. The covered restore lands the window on
    /// this rectangle behind its cover instead of sending an async `OuterPosition` reassert.
    #[cfg(target_os = "windows")]
    pub(crate) fn restored_window_target_rect(
        &self,
        ctx: &egui::Context,
        anchor: crate::window_geometry::Rect,
    ) -> Option<crate::window_geometry::Rect> {
        use crate::window_geometry::Rect;

        let display = crate::window_geometry::display_for_window_centre(anchor)
            .or_else(|| self.current_display(ctx))?;
        let (left, top) = crate::window_geometry::clamp_into(display.work, anchor);
        Some(Rect::new(
            left,
            top,
            left + anchor.width(),
            top + anchor.height(),
        ))
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn resolved_main_hwnd(&self) -> winapi::shared::windef::HWND {
        if self.main_hwnd != 0 {
            return self.main_hwnd as winapi::shared::windef::HWND;
        }
        crate::windows_env::active_window_handle()
    }

    /// Physical outer rectangle of the floating window.
    ///
    /// Uses the live native window when the main handle is known and falls back to egui's
    /// viewport outer rectangle (headless tests, where `main_hwnd == 0`).
    pub(crate) fn floating_outer_rect_physical(
        &self,
        ctx: &egui::Context,
    ) -> Option<crate::window_geometry::Rect> {
        #[cfg(target_os = "windows")]
        if self.main_hwnd != 0 {
            return self.main_window_rect_physical(ctx);
        }
        let outer = ctx.input(|input| input.raw.viewport().outer_rect)?;
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return None;
        }
        let left = (outer.min.x * ppp).round() as i32;
        let top = (outer.min.y * ppp).round() as i32;

        Some(crate::window_geometry::Rect::new(
            left,
            top,
            left + (outer.width() * ppp).round() as i32,
            top + (outer.height() * ppp).round() as i32,
        ))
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
            || self.pending_floating_layout.is_some()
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
        if crate::windows_env::shell_owns_window_rect()
            || crate::windows_env::is_native_size_move_active()
        {
            return;
        }

        if let Some(rect) = self.floating_outer_rect_physical(ctx) {
            let ppp = ctx.pixels_per_point();
            if !ppp.is_finite() || ppp <= 0.01 {
                return;
            }
            self.floating_window_position =
                Some(egui::pos2(rect.left as f32 / ppp, rect.top as f32 / ppp));
            self.floating_window_centre_physical = Some(egui::pos2(
                rect.left as f32 + rect.width() as f32 * 0.5,
                rect.top as f32 + rect.height() as f32 * 0.5,
            ));
        }
    }

    /// Outer position in points of an inner size whose outer box is centred on
    /// `outer_centre_physical`, clamped by `floating_position_for_inner`.
    pub(crate) fn floating_position_for_outer_centre(
        &self,
        ctx: &egui::Context,
        outer_centre_physical: egui::Pos2,
        inner_size: egui::Vec2,
    ) -> egui::Pos2 {
        let ppp = ctx.pixels_per_point();
        let scale = if ppp.is_finite() && ppp > 0.01 {
            ppp
        } else {
            1.0
        };
        let outer = self.outer_size_for_inner(ctx, inner_size);
        let position = egui::pos2(
            outer_centre_physical.x / scale - outer.x * 0.5,
            outer_centre_physical.y / scale - outer.y * 0.5,
        );
        self.floating_position_for_inner(ctx, position, inner_size)
    }

    /// Where a reopened floating window of `inner_size` goes, using the remembered outer centre
    /// when one is known and the remembered top-left corner otherwise.
    pub(crate) fn remembered_floating_outer_position(
        &self,
        ctx: &egui::Context,
        inner_size: Option<egui::Vec2>,
    ) -> Option<egui::Pos2> {
        match (self.floating_window_centre_physical, inner_size) {
            (Some(centre), Some(size)) => {
                Some(self.floating_position_for_outer_centre(ctx, centre, size))
            }
            _ => self.floating_window_position,
        }
    }

    /// The remembered outer centre (in points) for a wanted inner size, or the remembered
    /// top-left corner when no centre is known.
    pub(crate) fn floating_target_position_for_inner(
        &self,
        ctx: &egui::Context,
        inner_size: egui::Vec2,
    ) -> egui::Pos2 {
        match self.floating_window_centre_physical {
            Some(centre) => self.floating_position_for_outer_centre(ctx, centre, inner_size),
            None => match self.floating_window_position {
                Some(position) => self.floating_position_for_inner(ctx, position, inner_size),
                None => self.floating_centred_position(ctx, inner_size),
            },
        }
    }

    /// A remembered corner for a wanted inner size: partial overhang is kept, and it is pulled
    /// back onto the display's work area only when it would otherwise lie entirely off screen.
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

    /// Whether `target_client_size` has the media's own aspect shape within sub-pixel rounding:
    /// the floating layout sizes the client as `media * zoom`, so the compositor scale from the
    /// old client lands on the media's aspect exactly only when this holds.
    pub(crate) fn floating_pre_distort_target_matches_media(
        target_client_size: egui::Vec2,
        media_w: u32,
        media_h: u32,
    ) -> bool {
        if target_client_size.x <= 0.0
            || target_client_size.y <= 0.0
            || media_w == 0
            || media_h == 0
        {
            return false;
        }
        let media_aspect = media_w as f32 / media_h as f32;
        let target_aspect = target_client_size.x / target_client_size.y;
        media_aspect.is_finite()
            && target_aspect.is_finite()
            && (target_aspect / media_aspect - 1.0).abs() <= 0.005
    }

    /// The outer position that gives a floating window a new inner size while keeping its
    /// current centre: resizing next/previous files expands/contracts around the window's
    /// centre, not its top-left corner, and a window that was never moved stays centred on the
    /// display. `old_inner`/`old_outer` are the current viewport rects in points.
    pub(crate) fn floating_center_stable_outer_pos(
        old_inner: egui::Rect,
        old_outer: egui::Rect,
        new_inner_size: egui::Vec2,
    ) -> egui::Pos2 {
        let inner_to_outer_offset = old_inner.min - old_outer.min;
        let target_inner_min = old_inner.center() - new_inner_size * 0.5;
        target_inner_min - inner_to_outer_offset
    }

    /// Arms the single pre-distort frame for a floating media swap when the new client is a
    /// different size and its aspect is the media's own shape (the normal floating layout).
    ///
    /// Drawing that frame full-client in the old surface makes the compositor's scale into the
    /// new client land on the target aspect, so the swap never appears stretched and no frame is
    /// resampled on the CPU. Non-media placements (fullscreen exits, mode changes, drags,
    /// manual resizes) keep their existing placement/cover paths.
    pub(crate) fn arm_floating_resize_pre_distort(
        &mut self,
        ctx: &egui::Context,
        target_client_size_pt: egui::Vec2,
    ) {
        #[cfg(target_os = "windows")]
        {
            if !self.mode().is_solo()
                || self.mode().is_fullscreen()
                || self.current_window_is_maximized(ctx)
                || self.is_resizing
                || self.floating_zoom_stage_active()
                || self.pending_window_resize.is_some()
                || self.floating_drag_start_outer_pos.is_some()
                || self.toggle_fullscreen
                || self.defer_media_view_reset
                || self.retained_media_placeholder_visible
                || self.viewer_window_hidden
                || self.cover_next_placement
                || !self.startup_window_shown
                || self.startup_window_cloaked
                || crate::windows_env::shell_owns_window_rect()
                || crate::windows_env::is_native_size_move_active()
            {
                return;
            }
            let Some(rect) = self.pending_viewer_rect else {
                return;
            };
            let Some(old_inner_rect) = ctx.input(|i| i.raw.viewport().inner_rect) else {
                return;
            };
            let old_client_size_pt = old_inner_rect.size();
            let Some((media_w, media_h)) = self.media_display_dimensions() else {
                return;
            };
            if media_w == 0 || media_h == 0 {
                return;
            }
            // Only the untouched navigation view: rotation can make the layout rectangle a
            // different shape than the media's own aspect.
            if self.current_precise_rotation_angle_degrees().abs() >= 0.01
                || self.precise_rotation_target_degrees.abs() >= 0.01
            {
                return;
            }
            // The compositor scale is the inverse of the old/new client ratio; it only lands on
            // the media's aspect when the new client itself is the media's shape.
            if !Self::floating_pre_distort_target_matches_media(
                target_client_size_pt,
                media_w,
                media_h,
            ) {
                return;
            }
            if (old_client_size_pt - target_client_size_pt).length() <= 0.5 {
                return;
            }
            let hwnd = self.resolved_main_hwnd();
            if !crate::windows_env::is_window_visible(hwnd)
                || crate::windows_env::is_window_cloaked(hwnd)
            {
                return;
            }
            // The surface this frame paints into is the one the live client has; if the window
            // moved under the app (a Win chord is excluded above, but be defensive) the old
            // client we would compensate for is not the one on screen.
            let ppp = ctx.pixels_per_point();
            if !ppp.is_finite() || ppp <= 0.01 {
                return;
            }
            if let Some((cw, ch)) = crate::windows_zoom_stage::client_size(hwnd) {
                let live_pt = egui::vec2(cw as f32 / ppp, ch as f32 / ppp);
                if (live_pt - old_client_size_pt).length() > 2.0 {
                    return;
                }
            }
            if rect.width() <= 0 || rect.height() <= 0 {
                return;
            }
            // Match the final placement `request_floating_autosize` would have made on this
            // frame (it is skipped on the pre-distort frame): the window keeps its current
            // centre instead of anchoring the new size at the old top-left corner.
            let old_outer_rect = ctx.input(|i| i.raw.viewport().outer_rect);
            if let Some(old_outer_rect) = old_outer_rect {
                let outer_pos = Self::floating_center_stable_outer_pos(
                    old_inner_rect,
                    old_outer_rect,
                    target_client_size_pt,
                );
                let outer = self.outer_size_for_inner(ctx, target_client_size_pt);
                let width = (outer.x * ppp).round() as i32;
                let height = (outer.y * ppp).round() as i32;
                let left = (outer_pos.x * ppp).round() as i32;
                let top = (outer_pos.y * ppp).round() as i32;
                self.pending_viewer_rect = Some(crate::window_geometry::Rect::new(
                    left,
                    top,
                    left + width,
                    top + height,
                ));
            }
            self.cancel_transition_cover_wait();
            self.cover_next_placement = false;
            self.floating_resize_pre_distort_frame = Some(FloatingResizePreDistortFrame {
                old_client_size_pt,
                target_client_size_pt,
            });
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (ctx, target_client_size_pt);
        }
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
        let pre_distort = self.floating_resize_pre_distort_frame.take();
        #[cfg(target_os = "windows")]
        if let Some(rect) = self.pending_viewer_rect.take() {
            if pre_distort.is_some() {
                let hwnd = self.resolved_main_hwnd();
                let window_visible = self.startup_window_shown
                    && !self.startup_window_cloaked
                    && crate::windows_env::is_window_visible(hwnd)
                    && !crate::windows_env::is_window_cloaked(hwnd);
                if window_visible {
                    // The frame painted for the old client is in the old-size surface and was laid
                    // out to be scaled into this rectangle; writing the native placement before
                    // Present makes the compositor show it already at the new client, and the
                    // next frame's surface reconfigure matches it exactly.
                    crate::windows_env::clear_posted_window_rect();
                    crate::windows_env::strip_thick_frame(hwnd);
                    self.cancel_transition_cover_wait();
                    self.cover_next_placement = false;
                    crate::diag::trace(
                        "rect",
                        &format!(
                            "pre-distort place ({},{}) {}x{}",
                            rect.left,
                            rect.top,
                            rect.width(),
                            rect.height()
                        ),
                    );
                    let placed = crate::windows_env::set_window_rect(
                        hwnd,
                        rect.left,
                        rect.top,
                        rect.width(),
                        rect.height(),
                    );
                    if !placed {
                        crate::windows_env::post_window_rect(hwnd, rect, false);
                    }
                    ctx.request_repaint();
                    return;
                }
                self.pending_viewer_rect = Some(rect);
            }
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
                self.cancel_transition_cover_wait();
                self.cover_next_placement = false;
                return;
            }
            let touches_a_display = crate::windows_env::rect_covers_display(rect)
                || crate::windows_env::window_covers_display(hwnd);
            let cover_wanted = touches_a_display || self.cover_next_placement;
            let window_visible = self.startup_window_shown
                && !self.startup_window_cloaked
                && crate::windows_env::is_window_visible(hwnd)
                && !crate::windows_env::is_window_cloaked(hwnd);
            if !window_visible {
                // The window is hidden or cloaked by another owner (startup/exit/zoom stage):
                // place without waiting for a screenshot cover, and let any required solid
                // fallback run in the handler if it becomes visible there.
                self.cancel_transition_cover_wait();
                self.cover_next_placement = false;
                if crate::windows_env::post_window_rect(hwnd, rect, cover_wanted) {
                    ctx.request_repaint();
                }
                return;
            }
            let (frame_w, frame_h) = self.frame_size_in_pixels(ctx);
            let current_generation = self
                .transition_cover_generation
                .load(std::sync::atomic::Ordering::SeqCst);
            let cover_is_current = self.transition_cover.as_ref().is_some_and(|cover| {
                cover.generation == current_generation
                    && cover.rect == rect
                    && cover.width == frame_w
                    && cover.height == frame_h
            });
            let request_in_flight = self.transition_cover_request.is_some_and(|request| {
                request.generation == current_generation
                    && request.rect == rect
                    && request.width == frame_w
                    && request.height == frame_h
            });
            if cover_wanted
                && !cover_is_current
                && self.transition_cover_waits < TRANSITION_COVER_WAIT_FRAMES
            {
                if request_in_flight {
                    // Keep the request that is already in flight across wait frames: `eframe`
                    // captures it on the paint after it was asked for and `wgpu-core` returns it
                    // on a later submission. Replacing it every wait frame would discard each
                    // delivery before it could be promoted, and waiting keeps the window at the
                    // frame size the request was made for.
                    self.transition_cover_waits += 1;
                    self.pending_viewer_rect = Some(rect);
                    ctx.request_repaint();
                    return;
                }
                self.transition_cover = None;
                self.transition_cover_waits += 1;
                self.pending_viewer_rect = Some(rect);
                let source_crop =
                    self.transition_cover_source_crop(ctx, hwnd, rect, frame_w, frame_h);
                let slot = Arc::clone(&self.pending_transition_screenshot);
                let generation_counter = Arc::clone(&self.transition_cover_generation);
                let generation =
                    generation_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                *slot.lock() = None;
                self.transition_cover_request = Some(TransitionCoverRequest {
                    generation,
                    rect,
                    width: frame_w,
                    height: frame_h,
                });
                let repaint_ctx = ctx.clone();
                ctx.request_screenshot(move |image| {
                    let mut delivered = slot.lock();
                    if generation_counter.load(std::sync::atomic::Ordering::SeqCst) != generation {
                        return;
                    }
                    *delivered = Some(PendingTransitionScreenshot {
                        generation,
                        rect,
                        image,
                        source_crop,
                    });
                    drop(delivered);
                    repaint_ctx.request_repaint();
                });
                ctx.request_repaint();
                return;
            }
            // Waiting is over: apply the frame if it arrived; otherwise the solid background
            // fallback covers the placement in the window procedure.
            let applied_cover = if cover_is_current {
                self.transition_cover.take()
            } else {
                self.transition_cover = None;
                None
            };
            self.transition_cover_waits = 0;
            self.cover_next_placement = false;
            self.transition_cover_request = None;
            if applied_cover.is_none() {
                // A wait that timed out must not let a late frame be promoted over a later one.
                self.transition_cover_generation
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                *self.pending_transition_screenshot.lock() = None;
            }
            if let Some(cover) = applied_cover {
                crate::windows_env::set_pending_cover(
                    rect,
                    cover.width,
                    cover.height,
                    cover.source_crop,
                    &cover.pixels,
                );
            }
            // `cover_wanted` rides with the placement: if no screenshot arrived before the wait
            // expired, the handler stands the solid background fallback over the rectangle and
            // only cloaks the main window behind an opaque cover.
            if crate::windows_env::post_window_rect(self.resolved_main_hwnd(), rect, cover_wanted) {
                ctx.request_repaint();
            }
            return;
        }

        let _ = ctx;
    }

    /// Clears a transition cover wait and invalidates any screenshot still in flight for it, so
    /// a late delivery can never be promoted onto a later placement.
    pub(crate) fn cancel_transition_cover_wait(&mut self) {
        self.transition_cover = None;
        self.transition_cover_waits = 0;
        #[cfg(target_os = "windows")]
        {
            self.transition_cover_request = None;
            self.transition_cover_generation
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.pending_transition_screenshot.lock() = None;
        }
    }

    /// The region `(x, y, width, height)` of the current frame a Fullscreen → Floating cover
    /// should show: the solo media quad in physical pixels, with the fullscreen background bars
    /// around it left out so the floating cover holds pure image/video pixels edge to edge.
    ///
    /// `None` for every other placement, Floating → Fullscreen included, so those keep showing
    /// the whole frame aspect-fit exactly as before.
    #[cfg(target_os = "windows")]
    fn transition_cover_source_crop(
        &self,
        ctx: &egui::Context,
        hwnd: winapi::shared::windef::HWND,
        rect: crate::window_geometry::Rect,
        frame_w: usize,
        frame_h: usize,
    ) -> Option<(i32, i32, i32, i32)> {
        if !self.mode().is_solo()
            || self.mode().is_fullscreen()
            || !matches!(
                self.current_media_type,
                Some(MediaType::Image) | Some(MediaType::Video)
            )
            || self.solo_media_error_text().is_some()
            || !(self.image.is_some()
                || self.video_player.is_some()
                || self.retained_media_placeholder_visible)
            || !crate::windows_env::window_covers_display(hwnd)
            || crate::windows_env::rect_covers_display(rect)
        {
            return None;
        }
        let content_rect = ctx.content_rect();
        let media_rect = self.current_media_rect(content_rect)?;
        Self::solo_media_source_crop(
            media_rect,
            content_rect,
            ctx.pixels_per_point(),
            frame_w,
            frame_h,
        )
    }

    /// Physical-pixel crop `(x, y, width, height)` of a solo media quad inside a fullscreen
    /// transition frame, clamped strictly to `(0, 0, frame_w, frame_h)`.
    ///
    /// `media_rect` and `content_rect` are in logical points with the content's top-left as the
    /// origin. The quad's fractional edges round inward, so the crop never samples the fullscreen
    /// background bars that surround it. `None` when the crop is empty or degenerate: the caller
    /// then falls back to showing the whole frame.
    #[cfg(target_os = "windows")]
    pub(crate) fn solo_media_source_crop(
        media_rect: egui::Rect,
        content_rect: egui::Rect,
        ppp: f32,
        frame_w: usize,
        frame_h: usize,
    ) -> Option<(i32, i32, i32, i32)> {
        if frame_w == 0
            || frame_h == 0
            || !ppp.is_finite()
            || ppp <= 0.01
            || !media_rect.min.x.is_finite()
            || !media_rect.min.y.is_finite()
            || !media_rect.max.x.is_finite()
            || !media_rect.max.y.is_finite()
            || !content_rect.min.x.is_finite()
            || !content_rect.min.y.is_finite()
        {
            return None;
        }
        let ppp = f64::from(ppp);
        let origin_x = f64::from(content_rect.min.x);
        let origin_y = f64::from(content_rect.min.y);
        let left = ((f64::from(media_rect.min.x) - origin_x) * ppp)
            .ceil()
            .clamp(0.0, frame_w as f64) as i32;
        let top = ((f64::from(media_rect.min.y) - origin_y) * ppp)
            .ceil()
            .clamp(0.0, frame_h as f64) as i32;
        let right = ((f64::from(media_rect.max.x) - origin_x) * ppp)
            .floor()
            .clamp(0.0, frame_w as f64) as i32;
        let bottom = ((f64::from(media_rect.max.y) - origin_y) * ppp)
            .floor()
            .clamp(0.0, frame_h as f64) as i32;
        let width = right - left;
        let height = bottom - top;
        if width <= 0 || height <= 0 {
            return None;
        }
        Some((left, top, width, height))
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

#[cfg(all(test, target_os = "windows"))]
mod transition_cover_tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
    }

    #[test]
    fn fullscreen_to_floating_cover_crop_excludes_side_bars_for_wide_media() {
        // 16:9 media fitted into a 21:9 fullscreen: 2560x1440 centred at x=440, red bars at
        // x=0..440 and x=3000..3440. The crop keeps only the media quad.
        let content = rect(0.0, 0.0, 3440.0, 1440.0);
        let media = rect(440.0, 0.0, 2560.0, 1440.0);
        assert_eq!(
            ImageViewer::solo_media_source_crop(media, content, 1.0, 3440, 1440),
            Some((440, 0, 2560, 1440))
        );
    }

    #[test]
    fn fullscreen_to_floating_cover_crop_excludes_side_bars_for_portrait_media() {
        // 9:16 media fitted into a 3440x1440 fullscreen: 810x1440 centred at x=1315.
        let content = rect(0.0, 0.0, 3440.0, 1440.0);
        let media = rect(1315.0, 0.0, 810.0, 1440.0);
        assert_eq!(
            ImageViewer::solo_media_source_crop(media, content, 1.0, 3440, 1440),
            Some((1315, 0, 810, 1440))
        );
    }

    #[test]
    fn fullscreen_to_floating_cover_crop_scales_through_display_ppp() {
        // The same 3440x1440 frame at 125% scaling is 2752x1152 logical points; the 16:9 media
        // quad is 2048x1152 points at x=352, which lands back on the physical 440,0,2560,1440.
        let content = rect(0.0, 0.0, 2752.0, 1152.0);
        let media = rect(352.0, 0.0, 2048.0, 1152.0);
        assert_eq!(
            ImageViewer::solo_media_source_crop(media, content, 1.25, 3440, 1440),
            Some((440, 0, 2560, 1440))
        );
    }

    #[test]
    fn fullscreen_to_floating_cover_crop_rounds_inward_and_clamps_to_frame() {
        let content = rect(0.0, 0.0, 100.0, 100.0);
        // Fractional edges round inward: left/top up, right/bottom down, so no surrounding
        // background pixel leaks into the crop. The negative edge clamps to the frame.
        let media = rect(-10.3, 5.25, 100.0, 85.5);
        assert_eq!(
            ImageViewer::solo_media_source_crop(media, content, 1.0, 100, 100),
            Some((0, 6, 89, 84))
        );
        // Media that overflows the right edge is clamped to the frame width.
        let overflowing = rect(80.0, 10.0, 70.0, 50.0);
        assert_eq!(
            ImageViewer::solo_media_source_crop(overflowing, content, 1.0, 100, 100),
            Some((80, 10, 20, 50))
        );
        // A media quad entirely outside the frame has nothing to crop.
        let outside = rect(150.0, 0.0, 50.0, 100.0);
        assert_eq!(
            ImageViewer::solo_media_source_crop(outside, content, 1.0, 100, 100),
            None
        );
    }

    #[test]
    fn degenerate_fullscreen_to_floating_cover_crop_falls_back_to_whole_frame() {
        let content = rect(0.0, 0.0, 3440.0, 1440.0);
        assert_eq!(
            ImageViewer::solo_media_source_crop(
                rect(100.0, 100.0, 0.0, 100.0),
                content,
                1.0,
                3440,
                1440
            ),
            None
        );
        assert_eq!(
            ImageViewer::solo_media_source_crop(
                rect(100.0, 100.0, 100.0, 100.0),
                content,
                1.0,
                0,
                1440
            ),
            None
        );
        assert_eq!(
            ImageViewer::solo_media_source_crop(
                rect(100.0, 100.0, 100.0, 100.0),
                content,
                0.0,
                3440,
                1440
            ),
            None
        );
        assert_eq!(
            ImageViewer::solo_media_source_crop(
                rect(f32::NAN, 100.0, 100.0, 100.0),
                content,
                1.0,
                3440,
                1440
            ),
            None
        );
    }
}
