//! Native fullscreen transitions and the requests that start them.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn fullscreen_layout_ready(&self, ctx: &egui::Context) -> bool {
        let viewport = ctx.content_rect().size();

        // Both targets of the fullscreen window are the *current* display's:
        // native maximize gives the work area, borderless fullscreen the whole display.
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display(ctx) {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                let matches = |rect: crate::window_geometry::Rect| {
                    (viewport.x - rect.width() as f32 / ppp).abs() <= 2.0
                        && (viewport.y - rect.height() as f32 / ppp).abs() <= 2.0
                };
                return matches(crate::window_geometry::maximized_rect(display))
                    || matches(crate::window_geometry::fullscreen_rect(display));
            }
        }

        let monitor = self.monitor_size_points(ctx);
        (viewport.x - monitor.x).abs() <= 2.0 && (viewport.y - monitor.y).abs() <= 2.0
    }

    pub(crate) fn sync_current_index_to_visible_media(&mut self) {
        let visible_path = if matches!(self.current_media_type, Some(MediaType::Video)) {
            self.current_video_path
                .as_ref()
                .or(self.pending_file_size_probe_path.as_ref())
                .or(self.current_file_size_label_path.as_ref())
        } else {
            self.image
                .as_ref()
                .map(|img| &img.path)
                .or(self.pending_file_size_probe_path.as_ref())
                .or(self.current_file_size_label_path.as_ref())
        };

        let Some(visible_path) = visible_path else {
            return;
        };

        if let Some(index) = self
            .image_list
            .iter()
            .position(|candidate| candidate == visible_path)
        {
            self.set_current_index_clamped(index);
        }
    }

    pub(crate) fn request_titlebar_fullscreen_reentry(
        &mut self,
        return_mode: Option<TitlebarToggleReturnMode>,
    ) {
        self.sync_current_index_to_visible_media();
        self.toggle_fullscreen_from_titlebar = true;
        if self.config.maximize_to_borderless_fullscreen {
            self.toggle_fullscreen_force_borderless = true;
        }
        self.mode_transition(ModeEvent::RequestTitlebarReentry(return_mode));
        self.toggle_fullscreen = true;
    }

    pub(crate) fn request_goto_file_fullscreen_toggle(&mut self) {
        self.stop_manga_autoscroll();

        if self.mode().is_fullscreen()
            && self.mode().is_solo()
            && self
                .mode_state
                .return_mode_for_fullscreen_toggle()
                .is_some()
        {
            self.return_to_strip_mode_from_fullscreen_toggle();
            return;
        }

        if !self.mode().is_fullscreen() {
            if let Some(previous_mode) = self.mode_state.take_titlebar_previous_mode() {
                self.request_titlebar_fullscreen_reentry(Some(previous_mode));
                return;
            }

            if self.config.maximize_to_borderless_fullscreen {
                self.toggle_fullscreen_force_borderless = true;
            }
        }

        self.toggle_fullscreen = true;
    }

    /// Diagnostic driver: toggles fullscreen by itself so one transition can be traced.
    ///
    /// Off unless `RIV_FS_AUTOTOGGLE` is set. Enters fullscreen a second in, leaves it two seconds
    /// later, and exits the process two seconds after that, so the trace in
    /// `<exe dir>/.tmp/fs-trace/state.log` covers both directions of one toggle.
    #[cfg(target_os = "windows")]
    pub(crate) fn drive_fullscreen_trace(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::{AtomicBool, Ordering};

        if !crate::windows_env::fs_autotoggle_requested() {
            return;
        }

        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        static ENTERED: AtomicBool = AtomicBool::new(false);
        static LEFT: AtomicBool = AtomicBool::new(false);

        let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
        if elapsed >= std::time::Duration::from_secs(1) && !ENTERED.swap(true, Ordering::SeqCst) {
            self.request_shortcut_fullscreen_toggle();
        } else if elapsed >= std::time::Duration::from_secs(3) && !LEFT.swap(true, Ordering::SeqCst)
        {
            self.request_shortcut_fullscreen_toggle();
        } else if elapsed >= std::time::Duration::from_secs(6) {
            std::process::exit(0);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    pub(crate) fn request_shortcut_fullscreen_toggle(&mut self) {
        self.stop_manga_autoscroll();

        self.clear_strip_return_context();
        self.mode_state.clear_titlebar_latches();
        self.toggle_fullscreen_from_titlebar = false;

        if !self.mode().is_fullscreen() {
            if self.config.maximize_to_borderless_fullscreen {
                self.toggle_fullscreen_force_borderless = true;
            }
        }

        self.toggle_fullscreen = true;
    }

    pub(crate) fn capture_pending_masonry_solo_reentry(&mut self, index: usize) {
        if !self.mode().is_grid() {
            self.pending_masonry_solo_reentry = None;
            return;
        }

        self.pending_masonry_solo_reentry = Some(PendingMasonrySoloReentry {
            index,
            list_signature: self.image_list_signature,
            scroll_offset: self.manga_scroll_offset,
            scroll_target: self.manga_scroll_target,
            zoom: self.zoom,
            zoom_target: self.zoom_target,
            offset: self.offset,
            items_per_row: self.masonry_items_per_row,
        });
    }

    pub(crate) fn pending_masonry_solo_reentry_index(&self) -> Option<usize> {
        let state = self.pending_masonry_solo_reentry?;
        if !self.mode().is_masonry()
            || self.masonry_items_per_row != state.items_per_row
            || self.image_list_signature != state.list_signature
        {
            return None;
        }

        const SCROLL_EPSILON: f32 = 0.5;
        const ZOOM_EPSILON: f32 = 0.0005;
        const OFFSET_EPSILON: f32 = 0.5;

        let scroll_unchanged = (self.manga_scroll_offset - state.scroll_offset).abs()
            <= SCROLL_EPSILON
            && (self.manga_scroll_target - state.scroll_target).abs() <= SCROLL_EPSILON;
        let zoom_unchanged = (self.zoom - state.zoom).abs() <= ZOOM_EPSILON
            && (self.zoom_target - state.zoom_target).abs() <= ZOOM_EPSILON;
        let offset_unchanged = (self.offset - state.offset).length() <= OFFSET_EPSILON;

        if scroll_unchanged && zoom_unchanged && offset_unchanged {
            Some(state.index)
        } else {
            None
        }
    }

    pub(crate) fn apply_pending_titlebar_restore_layout(&mut self, ctx: &egui::Context) -> bool {
        let Some(layout_mode) = self.mode_state.titlebar_pending_restore_layout() else {
            return false;
        };

        if !self.mode().is_fullscreen() || self.mode().is_manga() {
            self.mode_state.set_titlebar_pending_restore_layout(None);
            return false;
        }

        let ready = self.fullscreen_layout_ready(ctx);

        if !ready {
            ctx.request_repaint_after(Duration::from_millis(16));
            return true;
        }

        self.mode_state.set_titlebar_pending_restore_layout(None);

        if self.mode_state.return_mode_for_fullscreen_toggle() == Some(layout_mode) {
            self.return_to_strip_mode_from_fullscreen_toggle();
            return true;
        }

        self.clear_strip_return_context();
        self.sync_current_index_to_visible_media();
        self.mode_state.set_layout(layout_mode);
        self.toggle_manga_mode();
        true
    }

    pub(crate) fn apply_floating_layout_for_current_image(&mut self, ctx: &egui::Context) {
        let _ = self.apply_floating_layout_for_current_image_inner(ctx);
    }

    /// Lays out a media swap (next/previous load or the first video frame). A client-size change
    /// arms the one-frame pre-distort placement in `arm_floating_resize_pre_distort`.
    pub(crate) fn apply_floating_layout_for_media_swap(&mut self, ctx: &egui::Context) {
        let target_client_size = self.apply_floating_layout_for_current_image_inner(ctx);
        if let Some(target_client_size) = target_client_size {
            self.arm_floating_resize_pre_distort(ctx, target_client_size);
        }
    }

    fn apply_floating_layout_for_current_image_inner(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<egui::Vec2> {
        self.offset = egui::Vec2::ZERO;

        // A closed viewer is parked outside the desktop: laying it out would move it back on
        // screen. The next open re-applies the layout.
        if self.viewer_window_hidden {
            return None;
        }

        let Some((media_w_u, media_h_u)) = self.media_display_dimensions() else {
            return None;
        };
        let media_w = media_w_u as f32;
        let media_h = media_h_u as f32;
        let monitor = self.monitor_size_points(ctx);

        // A viewer reopened from the Stash keeps the size it was closed at: the file is fitted
        // into that window instead of the window being resized to the file.
        if self.restore_viewer_size_pending {
            self.restore_viewer_size_pending = false;
            if let Some(size) =
                ctx.input(|input| input.raw.viewport().inner_rect.map(|rect| rect.size()))
            {
                let zoom = self.fit_zoom_for_target_bounds(size, egui::vec2(media_w, media_h));
                self.zoom = zoom;
                self.zoom_target = zoom;
                return None;
            }
        }

        if !self.config.floating_mode_remember_position {
            // Every file is laid out on its own, centred: no remembered rectangle survives.
            let Some((zoom, size)) = self.floating_layout_size_for_media(media_w, media_h, monitor)
            else {
                return None;
            };
            self.zoom = zoom;
            self.zoom_target = zoom;
            self.floating_size_cap = Some(egui::vec2(media_w, media_h));
            // Size and corner together: the reference point of this layout is the centred
            // floating window, and writing it in two placements shows the desktop in between.
            let position = self.floating_centred_position(ctx, size);
            self.place_viewer_window(ctx, size, position);
            return Some(size);
        }

        // The first file of the session sets the ceiling the next/previous steps may grow to;
        // a manual resize replaces it (`adopt_floating_resize_cap`).
        let cap = self
            .floating_size_cap
            .get_or_insert(egui::vec2(media_w, media_h));
        let Some((zoom, size)) =
            Self::floating_layout_size_for_media_capped(media_w, media_h, monitor, *cap)
        else {
            return None;
        };

        self.zoom = zoom;
        self.zoom_target = zoom;
        // Keep the window where it is: re-centring every file is what made it jump around while
        // walking a folder. The remembered corner is only nudged back if it fell entirely off
        // the display.
        let position = match self.floating_window_position {
            Some(position) => self.floating_position_for_inner(ctx, position, size),
            None => self.floating_centred_position(ctx, size),
        };
        self.place_viewer_window(ctx, size, position);
        Some(size)
    }

    /// The user finished dragging a window edge: that size is the new ceiling for next/previous.
    pub(crate) fn adopt_floating_resize_cap(&mut self, ctx: &egui::Context) {
        if !self.config.floating_mode_remember_position || self.mode().is_fullscreen() {
            return;
        }
        if let Some(inner) = ctx.input(|input| input.raw.viewport().inner_rect) {
            let size = inner.size();
            if size.x >= 1.0 && size.y >= 1.0 {
                self.floating_size_cap = Some(size);
            }
        }
    }
}
