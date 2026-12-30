//! Fullscreen target/placement rects, floating layout sizing, and window state helpers.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Whether fullscreen covers only the display's work area: `Windowed` mode with a taskbar
    /// that is not auto-hide keeps the taskbar strip visible; auto-hide reserves no work area,
    /// making the work area the whole display (same as `Borderless`).
    #[cfg(target_os = "windows")]
    pub(crate) fn fullscreen_target_uses_work_area(&self) -> bool {
        self.config.fullscreen_mode == crate::config::FullscreenMode::Windowed
            && !crate::windows_env::taskbar_is_autohide()
    }

    /// Fullscreen rect for `display` — work area or whole monitor per `fullscreen_mode` and
    /// taskbar auto-hide; also syncs the DPI handler's work-area flag.
    #[cfg(target_os = "windows")]
    pub(crate) fn fullscreen_target_rect(
        &self,
        display: crate::window_geometry::Display,
    ) -> crate::window_geometry::Rect {
        let uses_work_area = self.fullscreen_target_uses_work_area();
        // Keep the DPI handler's copy in step with the rect computed here: it places a borderless
        // fullscreen window on the destination display before the next frame runs.
        crate::windows_env::set_fullscreen_uses_work_area(uses_work_area);
        crate::window_geometry::fullscreen_target(display, uses_work_area)
    }

    /// Whether the live window outer rect is within 2 px of its current display's fullscreen
    /// target.
    #[cfg(target_os = "windows")]
    pub(crate) fn fullscreen_window_on_target(&self, ctx: &egui::Context) -> bool {
        let Some(display) = self.current_display(ctx) else {
            return false;
        };
        let Some(outer) = self.main_window_rect_physical(ctx) else {
            return false;
        };
        let target = self.fullscreen_target_rect(display);
        (outer.left - target.left).abs() <= 2
            && (outer.top - target.top).abs() <= 2
            && (outer.width() - target.width()).abs() <= 2
            && (outer.height() - target.height()).abs() <= 2
    }

    /// Borderless fullscreen: requests one physical rect for the current fullscreen target
    /// (whole monitor, or work area in `Windowed` mode) as a single placement posted at frame end.
    #[cfg(target_os = "windows")]
    pub(crate) fn request_borderless_fullscreen_rect(&mut self, ctx: &egui::Context) {
        // Guard first: a scale change on the way must not fight the rect requested below.
        crate::windows_env::set_fullscreen_guard(true);

        let Some(display) = self.current_display(ctx) else {
            return;
        };

        // One placement for the whole rect, written at frame end: two commands reach the
        // compositor as two rects, and desktop shows in the area gained until the placed frame
        // paints. Requested every frame until the window is there; only a changed target cancels
        // the cover wait, so repeating the same rect never restarts the covered frame.
        let target = self.fullscreen_target_rect(display);
        if self.pending_viewer_rect != Some(target) {
            self.cancel_transition_cover_wait();
        }
        self.pending_viewer_rect = Some(target);
        ctx.request_repaint();
    }

    /// Keeps the fullscreen viewer on the display it is on — Win+Shift+arrow carries the window to
    /// a neighbour and the shell's rect still covers the display it left; writing the current
    /// display's target rect follows the move, and refitting keeps the same relative media size.
    /// Non-fullscreen clears the pending refit and recorded display origin.
    #[cfg(target_os = "windows")]
    pub(crate) fn enforce_fullscreen_display(&mut self, ctx: &egui::Context) {
        if !self.mode().is_fullscreen() {
            self.pending_display_refit = false;
            self.fullscreen_display_origin = None;
            return;
        }
        if self.is_resizing
            || self.pending_window_resize.is_some()
            || self.toggle_fullscreen
            || self.viewer_window_hidden
            || self.viewer_place_frames != 0
            // A natively maximized window is owned by the OS (its frame extends past `rcWork`).
            || self.current_window_is_maximized(ctx)
        {
            return;
        }
        let Some(display) = self.current_display(ctx) else {
            return;
        };
        let Some(outer) = self.main_window_rect_physical(ctx) else {
            return;
        };
        let target = self.fullscreen_target_rect(display);
        let on_display = (outer.left - target.left).abs() <= 2
            && (outer.top - target.top).abs() <= 2
            && (outer.width() - target.width()).abs() <= 2
            && (outer.height() - target.height()).abs() <= 2;
        // Mid-chord the shell owns the rect and its frames are too early to fit, and a completed
        // shell move requests no repaint, so poll back in 80 ms. A chord this app carried itself is
        // already over (the shell writes nothing more), so holding the keys down would otherwise
        // leave the old display's size; fit at once. Same when a transition cloak already stands
        // on the destination target: refitting now makes the first uncloaked frame fitted/centred.
        let cloak_on_destination = crate::windows_env::transition_cloak_active() && on_display;
        if crate::windows_env::shell_owns_window_rect()
            && !crate::windows_env::chord_carried_recently(700)
            && !cloak_on_destination
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
            return;
        }

        let pending_titlebar_restore = self.mode_state.titlebar_pending_restore_layout().is_some();

        // Carried to another display — the camera belongs to the old one. The window may arrive
        // already at the right size (a too-big window is resized on the way), so needing a resize
        // says nothing about whether the fit does.
        self.note_fullscreen_display_origin((display.monitor.left, display.monitor.top));

        if on_display {
            if pending_titlebar_restore {
                // Titlebar strip restore applies its own layout once the target rect is ready;
                // refitting the intermediate solo view here would invalidate the preserved grid
                // layout before the restore reads it. `pending_display_refit` stays queued for the
                // strip mode the restore lands in.
                ctx.request_repaint();
                return;
            }
            // On target — fit the camera to this display now that the viewport really has this
            // display's size (wait while `fullscreen_layout_ready` still reports the old size).
            if self.pending_display_refit {
                if !self.fullscreen_layout_ready(ctx) {
                    ctx.request_repaint_after(std::time::Duration::from_millis(40));
                    return;
                }
                self.pending_display_refit = false;
                self.refit_view_after_display_move(ctx);
                ctx.request_repaint();
            }
            return;
        }

        crate::diag::trace(
            "rect",
            &format!(
                "fullscreen refit outer=({},{},{},{}) target=({},{},{},{})",
                outer.left,
                outer.top,
                outer.right,
                outer.bottom,
                target.left,
                target.top,
                target.right,
                target.bottom,
            ),
        );
        self.request_borderless_fullscreen_rect(ctx);
        if !pending_titlebar_restore {
            self.pending_media_layout = true;
            self.pending_display_refit = true;
        }
        ctx.request_repaint();
    }

    /// Records the fullscreen display origin and queues a display refit when it changes; the refit
    /// stays queued across a titlebar strip restore and runs once the restored mode owns it.
    #[cfg(target_os = "windows")]
    pub(crate) fn note_fullscreen_display_origin(&mut self, origin: (i32, i32)) {
        match self.fullscreen_display_origin {
            None => self.fullscreen_display_origin = Some(origin),
            Some(previous) if previous != origin => {
                self.fullscreen_display_origin = Some(origin);
                self.pending_display_refit = true;
                self.refresh_display_refresh_hz(true);
            }
            _ => {}
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub(crate) fn request_borderless_fullscreen_rect(&mut self, ctx: &egui::Context) {
        let monitor = self.monitor_size_points(ctx);
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::OuterPosition(egui::Pos2::ZERO));
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::InnerSize(monitor));
    }

    /// Fits media into `monitor` (zoom <= 1.0), then floors the inner size at 200x150 points per
    /// axis (breaking aspect for tiny media); returns `(zoom, inner_size_in_points)`.
    pub(crate) fn floating_layout_size_for_media_bounds(
        media_w: f32,
        media_h: f32,
        monitor: egui::Vec2,
    ) -> Option<(f32, egui::Vec2)> {
        if media_w <= 0.0 || media_h <= 0.0 || monitor.x <= 0.0 || monitor.y <= 0.0 {
            return None;
        }

        let zoom = if media_w > monitor.x || media_h > monitor.y {
            (monitor.x / media_w).min(monitor.y / media_h).min(1.0)
        } else {
            1.0
        };

        let size = egui::Vec2::new((media_w * zoom).max(200.0), (media_h * zoom).max(150.0));
        Some((zoom, size))
    }

    pub(crate) fn floating_layout_size_for_media(
        &self,
        media_w: f32,
        media_h: f32,
        monitor: egui::Vec2,
    ) -> Option<(f32, egui::Vec2)> {
        Self::floating_layout_size_for_media_bounds(media_w, media_h, monitor)
    }

    /// Floating layout with a size ceiling: `cap_zoom = min(cap.x/w, cap.y/h, 1.0)` (1.0 when cap
    /// is invalid), then bounds-fit into `monitor` with its 200x150 pt floor; media smaller than
    /// `cap` keeps its own size, larger shrinks uniformly, and the returned zoom is
    /// `fit_zoom * cap_zoom`.
    pub(crate) fn floating_layout_size_for_media_capped(
        media_w: f32,
        media_h: f32,
        monitor: egui::Vec2,
        cap: egui::Vec2,
    ) -> Option<(f32, egui::Vec2)> {
        if media_w <= 0.0 || media_h <= 0.0 || monitor.x <= 0.0 || monitor.y <= 0.0 {
            return None;
        }

        let cap_zoom = if cap.x > 0.0 && cap.y > 0.0 {
            (cap.x / media_w).min(cap.y / media_h).min(1.0)
        } else {
            1.0
        };
        let (fit_zoom, size) = Self::floating_layout_size_for_media_bounds(
            media_w * cap_zoom,
            media_h * cap_zoom,
            monitor,
        )?;
        Some((fit_zoom * cap_zoom, size))
    }

    /// Whether an inner size is within `FLOATING_LAYOUT_SIZE_TOLERANCE_PT` of the deferred
    /// floating target on both axes.
    pub(crate) fn floating_layout_size_matches_target(
        current_inner_size: egui::Vec2,
        target_inner_size: egui::Vec2,
    ) -> bool {
        (current_inner_size.x - target_inner_size.x).abs() <= FLOATING_LAYOUT_SIZE_TOLERANCE_PT
            && (current_inner_size.y - target_inner_size.y).abs()
                <= FLOATING_LAYOUT_SIZE_TOLERANCE_PT
    }

    /// Resets for a single-instance media handoff: leaves strip mode, clears strip/floating/
    /// fullscreen transition state, disarms the fullscreen guard, queues native unmaximize.
    pub(crate) fn prepare_single_instance_media_handoff(&mut self, ctx: &egui::Context) {
        if self.mode().is_manga() {
            self.stop_manga_wheel_scroll();
            self.stop_manga_autoscroll();
            self.mode_transition(ModeEvent::LeaveStrip);
            set_metadata_cache_enabled(false);
            self.manga_clear_cache();
            self.manga_loader = None;
        }

        self.mode_transition(ModeEvent::Handoff);
        self.strip_return_masonry_state = None;
        self.strip_return_masonry_list_snapshot = None;
        self.strip_return_preserve_masonry_cache = false;
        self.toggle_fullscreen = false;
        #[cfg(target_os = "windows")]
        crate::windows_env::set_fullscreen_guard(false);
        self.toggle_fullscreen_force_borderless = false;
        self.toggle_fullscreen_from_titlebar = false;
        self.pending_window_resize = None;
        self.image_changed = false;
        self.pending_media_layout = false;
        self.pending_floating_layout = None;
        self.pending_fullscreen_layout_armed_at = None;
        self.saved_fullscreen_entry_index = None;
        self.fullscreen_view_states.clear();
        self.current_fullscreen_view_has_memory = false;
        self.floating_transition_snapshot = None;
        self.floating_zoom_inside_window_locked = false;
        self.strip_open_force_fit_path = None;
        self.fullscreen_transition = 0.0;
        self.fullscreen_transition_target = 0.0;

        self.request_native_maximize = if self.current_window_is_maximized(ctx) {
            Some(false)
        } else {
            None
        };
    }

    pub(crate) fn current_window_is_maximized(&self, ctx: &egui::Context) -> bool {
        let viewport_maximized = ctx.input(|i| i.raw.viewport().maximized);

        #[cfg(target_os = "windows")]
        {
            // Ask the viewer's own HWND (self.main_hwnd, else the installed main viewer HWND):
            // the foreground window may belong to another app or the Stash/Settings side window.
            // Only when neither HWND exists does the egui viewport maximized flag decide.
            let hwnd = if self.main_hwnd != 0 {
                self.main_hwnd as winapi::shared::windef::HWND
            } else {
                crate::windows_env::main_viewer_hwnd()
            };
            if !hwnd.is_null() {
                return crate::windows_env::is_window_maximized(hwnd);
            }
            viewport_maximized.unwrap_or(false)
        }

        #[cfg(not(target_os = "windows"))]
        {
            viewport_maximized.unwrap_or(false)
        }
    }

    pub(crate) fn use_native_fullscreen_window_transition(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.config.fullscreen_native_window_transition
        }

        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }
}
