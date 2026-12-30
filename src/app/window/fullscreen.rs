//! Fullscreen/floating transition layout — toggle/restore requests, deferred layout waits, sizing.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Arms or clears the fullscreen layout wait; arming stamps
    /// `pending_fullscreen_layout_armed_at` for the bounded fallback.
    pub(crate) fn set_pending_fullscreen_layout(&mut self, pending: bool) {
        self.mode_state.set_pending_fullscreen_layout(pending);
        self.pending_fullscreen_layout_armed_at = pending.then(Instant::now);
    }

    pub(crate) fn fullscreen_layout_ready(&self, ctx: &egui::Context) -> bool {
        let viewport = ctx.content_rect().size();

        // The window must be the current display's actual target: work area when natively
        // maximized (native fullscreen transition / maximized floating layout), else the borderless
        // fullscreen rect for its mode. Compares `content_rect` (points) against it within 2 pt.
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display(ctx) {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.01 {
                let expected = if self.current_window_is_maximized(ctx) {
                    crate::window_geometry::maximized_rect(display)
                } else {
                    self.fullscreen_target_rect(display)
                };
                return (viewport.x - expected.width() as f32 / ppp).abs() <= 2.0
                    && (viewport.y - expected.height() as f32 / ppp).abs() <= 2.0;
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
    /// Off unless `RIV_FS_AUTOTOGGLE` is set (non-empty, not `0`). Enters fullscreen at 1 s, leaves
    /// at 3 s and exits the process at 6 s; with `RIV_FS_TRACE` the log in
    /// `<exe dir>/.tmp/fs-trace/state.log` covers both directions.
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

    /// Whether a fullscreen toggle keeps the strip-return context latched: a title-bar restore
    /// from solo fullscreen to floating keeps the snapshot, scroll and preserved cache, so
    /// re-entering solo fullscreen can still return to the exact strip state.
    pub(crate) fn preserves_strip_return_on_fullscreen_toggle(
        &self,
        entering_fullscreen: bool,
        toggled_from_titlebar: bool,
    ) -> bool {
        !entering_fullscreen
            && toggled_from_titlebar
            && self.mode().is_solo_fullscreen()
            && self.mode_state.strip_return_layout().is_some()
    }

    pub(crate) fn request_shortcut_fullscreen_toggle(&mut self) {
        self.stop_manga_autoscroll();

        let entering_fullscreen = !self.mode().is_fullscreen();
        if !entering_fullscreen {
            self.clear_strip_return_context();
        }
        self.mode_state.clear_titlebar_latches();
        self.toggle_fullscreen_from_titlebar = false;

        if entering_fullscreen {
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
            // Restore is gone; an armed fullscreen wait that was only for a Solo fullscreen entry
            // must not repaint forever, while a genuine Solo fullscreen entry keeps its own wait.
            if self.mode_state.pending_fullscreen_layout() && !self.mode().is_solo_fullscreen() {
                self.set_pending_fullscreen_layout(false);
            }
            return false;
        }

        let timed_out = self
            .pending_fullscreen_layout_armed_at
            .is_some_and(|armed| armed.elapsed() >= PENDING_FULLSCREEN_LAYOUT_TIMEOUT);
        #[cfg(target_os = "windows")]
        let target_landed = self.titlebar_restore_window_on_target(ctx);
        #[cfg(not(target_os = "windows"))]
        let target_landed = true;
        let ready = (self.pending_viewer_rect.is_none()
            && self.fullscreen_layout_ready(ctx)
            && target_landed)
            || timed_out;

        if !ready {
            ctx.request_repaint_after(Duration::from_millis(16));
            return true;
        }

        self.mode_state.set_titlebar_pending_restore_layout(None);
        self.set_pending_fullscreen_layout(false);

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

    /// Whether the fullscreen outer rect is within 2 px of the current display's target (size
    /// alone cannot tell a same-resolution second monitor apart).
    #[cfg(target_os = "windows")]
    fn titlebar_restore_window_on_target(&self, ctx: &egui::Context) -> bool {
        let Some(display) = self.current_display(ctx) else {
            return false;
        };
        let Some(outer) = self.main_window_rect_physical(ctx) else {
            return false;
        };
        let expected = if self.current_window_is_maximized(ctx) {
            crate::window_geometry::maximized_rect(display)
        } else {
            self.fullscreen_target_rect(display)
        };
        (outer.left - expected.left).abs() <= 2
            && (outer.top - expected.top).abs() <= 2
            && (outer.width() - expected.width()).abs() <= 2
            && (outer.height() - expected.height()).abs() <= 2
    }

    /// Arms the fullscreen layout wait for an entry (including titlebar strip reentry): the fit is
    /// deferred until the content rect reaches the target, since fitting before the window moves
    /// crops the media inside the floating-sized window.
    pub(crate) fn arm_fullscreen_entry_pending_layout(
        &mut self,
        ctx: &egui::Context,
        entering_titlebar_strip: bool,
        use_native_transition: bool,
        window_was_maximized: bool,
        mode_before_toggle: Mode,
    ) {
        if use_native_transition {
            if window_was_maximized {
                if entering_titlebar_strip {
                    self.set_pending_fullscreen_layout(true);
                } else {
                    self.set_pending_fullscreen_layout(false);
                    self.apply_fullscreen_layout_for_current_image(ctx);
                }
            } else {
                self.set_pending_fullscreen_layout(true);
                self.request_native_maximize = Some(true);
            }
        } else {
            self.set_pending_fullscreen_layout(true);

            // Borderless pseudo-fullscreen instead of OS fullscreen avoids the brief desktop flash
            // from toggling window styles/swapchain. The rect comes from the window's display in
            // physical px, so monitor 2 fills monitor 2 with no scale-derived gap.
            self.request_borderless_fullscreen_rect(ctx);
            // Covered transition for every layout (solo, strip/manga, titlebar reentry, empty
            // views): screenshot cover or solid fallback, with main_hwnd cloaked only behind an
            // opaque cover (never while the screenshot is still being waited for).
            #[cfg(target_os = "windows")]
            if self
                .entry_transition_cloak_target(mode_before_toggle)
                .is_some()
            {
                self.cover_next_placement = true;
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn drive_pending_fullscreen_layout(&mut self, ctx: &egui::Context) {
        if !self.mode_state.pending_fullscreen_layout() {
            return;
        }
        if self.mode_state.titlebar_pending_restore_layout().is_some() {
            // Titlebar strip restore applies its own layout once the target rect lands; never fit
            // the intermediate solo view against the floating-sized window.
            ctx.request_repaint_after(Duration::from_millis(16));
            return;
        }
        let timed_out = self
            .pending_fullscreen_layout_armed_at
            .is_some_and(|armed| armed.elapsed() >= PENDING_FULLSCREEN_LAYOUT_TIMEOUT);
        if self.fullscreen_layout_ready(ctx) || timed_out {
            self.apply_fullscreen_layout_for_current_image(ctx);
            self.set_pending_fullscreen_layout(false);
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    pub(crate) fn apply_floating_layout_for_current_image(&mut self, ctx: &egui::Context) {
        let _ = self.apply_floating_layout_for_current_image_inner(ctx);
    }

    /// Sets the floating fit (pan reset, zoom/zoom_target, zero velocity, clears inside-window
    /// lock and settled latch) without placing the window. Used by immediate floating layout and
    /// by deferred layouts once the window has reached the placement's target size.
    pub(crate) fn apply_floating_zoom_only(&mut self, zoom: f32) {
        self.offset = egui::Vec2::ZERO;
        self.zoom = zoom;
        self.zoom_target = zoom;
        self.zoom_velocity = 0.0;
        self.floating_zoom_inside_window_locked = false;
        self.floating_zoom_settled_zoom = None;
    }

    /// Restores the exact floating view captured before fullscreen (zoom, pan, inside-window lock,
    /// size cap; velocity zeroed, settled latch cleared) once the window reaches its rect.
    pub(crate) fn apply_floating_view_restore(&mut self, restore: FloatingViewRestore) {
        self.zoom = restore.zoom;
        self.zoom_target = restore.zoom_target;
        self.zoom_velocity = 0.0;
        self.offset = restore.offset;
        self.floating_zoom_inside_window_locked = restore.inside_window_locked;
        self.floating_size_cap = restore.floating_size_cap;
        self.floating_zoom_settled_zoom = None;
    }

    /// Applies a deferred floating view — once the content rect is within tolerance of the target
    /// size (or the timeout expires), then clears the pending layout and strip placeholder dims;
    /// polls every 16 ms while waiting.
    pub(crate) fn drive_pending_floating_layout(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_floating_layout else {
            return;
        };
        let size_matches = Self::floating_layout_size_matches_target(
            ctx.content_rect().size(),
            pending.target_inner_size,
        );
        let timed_out = pending.armed_at.elapsed() >= PENDING_FLOATING_LAYOUT_TIMEOUT;
        if size_matches || timed_out {
            if pending.reset_fit {
                self.apply_floating_zoom_only(pending.target_zoom);
            } else if let Some(restore) = pending.restore_view {
                self.apply_floating_view_restore(restore);
            }
            self.pending_floating_layout = None;
            self.strip_exit_placeholder_dims = None;
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    /// Cover rect for leaving fullscreen/strip (`is_fullscreen()` also covers strip/manga) when a
    /// placement is pending; floating-mode toggles return `None`.
    #[cfg(target_os = "windows")]
    pub(crate) fn exit_transition_cloak_target(
        &self,
        mode_before_toggle: Mode,
    ) -> Option<crate::window_geometry::Rect> {
        if mode_before_toggle.is_fullscreen() {
            self.pending_viewer_rect
        } else {
            None
        }
    }

    /// Cover rect for a floating-solo entry (any sticky layout, titlebar reentry, empty views)
    /// when a placement is pending; fullscreen/strip modes return `None`.
    #[cfg(target_os = "windows")]
    pub(crate) fn entry_transition_cloak_target(
        &self,
        mode_before_toggle: Mode,
    ) -> Option<crate::window_geometry::Rect> {
        if !mode_before_toggle.is_fullscreen() {
            self.pending_viewer_rect
        } else {
            None
        }
    }

    /// Whether the frame just laid out may count as painted at the transition cloak's target: no
    /// pending floating/fullscreen layout wait; when fullscreen, no pending display refit and the
    /// live display origin matches `fullscreen_display_origin`. Solo is ready when there is no
    /// media type/file, an error, unavailable video playback, renderable media or a retained
    /// placeholder; strip views use `has_renderable_strip_frame` (empty/error list returns true).
    #[cfg(target_os = "windows")]
    pub(crate) fn transition_cloak_frame_ready(&self) -> bool {
        if self.pending_floating_layout.is_some() || self.mode_state.pending_fullscreen_layout() {
            return false;
        }
        let fullscreen_frame_fitted = !self.mode().is_fullscreen() || {
            !self.pending_display_refit
                && self.fullscreen_display_origin.is_some_and(|origin| {
                    self.current_display_from_window_rect()
                        .is_some_and(|display| {
                            (display.monitor.left, display.monitor.top) == origin
                        })
                })
        };
        if !fullscreen_frame_fitted {
            return false;
        }
        if self.mode().is_solo() {
            return self.current_media_type.is_none()
                || self.image_list.get(self.current_index).is_none()
                || self.error_message.is_some()
                || self.is_video_playback_unavailable_active()
                || self.has_renderable_solo_media()
                || self.retained_media_placeholder_visible;
        }
        self.has_renderable_strip_frame()
    }

    /// Floating layout the current media wants: `(zoom, inner_size, outer_position)`. Does not
    /// touch zoom/offset or place the window, but stores `floating_size_cap` (raw media size when
    /// unset); `None` for a hidden viewer or missing media dims. Caller applies now or defers it.
    pub(crate) fn floating_layout_target_for_current_image(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<(f32, egui::Vec2, egui::Pos2)> {
        if self.viewer_window_hidden {
            return None;
        }
        let Some((media_w_u, media_h_u)) = self.media_display_dimensions() else {
            return None;
        };
        let media_w = media_w_u as f32;
        let media_h = media_h_u as f32;
        let monitor = self.monitor_size_points(ctx);

        if !self.config.floating_mode_remember_position {
            let (zoom, size) = self.floating_layout_size_for_media(media_w, media_h, monitor)?;
            self.floating_size_cap = Some(egui::vec2(media_w, media_h));
            let position = self.floating_centred_position(ctx, size);
            return Some((zoom, size, position));
        }

        // First floating layout stores raw media size as the cap; reset-view double-click and
        // manual resize (`adopt_floating_resize_cap`) replace it.
        let cap = self
            .floating_size_cap
            .get_or_insert(egui::vec2(media_w, media_h));
        let (zoom, size) =
            Self::floating_layout_size_for_media_capped(media_w, media_h, monitor, *cap)?;
        let position = self.floating_target_position_for_inner(ctx, size);
        Some((zoom, size, position))
    }

    /// Starts a floating layout whose zoom/pan change waits for the window to reach its target
    /// size. `reset_fit` fits the media and places the window (using the snapshot's outer centre
    /// when present); `false` restores the snapshot's inner size/position and view, or autosizes
    /// at the current zoom via `request_floating_autosize_inner`. Sets `cover_next_placement` when
    /// a new placement was posted; `pending_floating_layout` holds the deferred zoom/pan.
    pub(crate) fn begin_deferred_floating_layout(&mut self, ctx: &egui::Context, reset_fit: bool) {
        let snapshot = self.floating_transition_snapshot.take();
        if self.viewer_window_hidden {
            return;
        }
        if self.restore_viewer_size_pending {
            self.apply_floating_layout_for_current_image(ctx);
            return;
        }
        if reset_fit {
            let Some((zoom, size, fallback_position)) =
                self.floating_layout_target_for_current_image(ctx)
            else {
                return;
            };
            let position = match snapshot {
                Some(snapshot) => self.floating_position_for_outer_centre(
                    ctx,
                    snapshot.outer_centre_physical(),
                    size,
                ),
                None => fallback_position,
            };
            #[cfg(target_os = "windows")]
            let previous_pending_rect = self.pending_viewer_rect;
            self.place_viewer_window(ctx, size, position);
            #[cfg(target_os = "windows")]
            if self.pending_viewer_rect != previous_pending_rect {
                self.cover_next_placement = true;
            }
            self.pending_floating_layout = Some(PendingFloatingLayout {
                target_inner_size: size,
                armed_at: Instant::now(),
                reset_fit: true,
                target_zoom: zoom,
                restore_view: None,
                from_strip_exit: false,
                fullscreen_bounds: None,
            });
        } else if let Some(snapshot) = snapshot {
            let ppp = ctx.pixels_per_point();
            let scale = if ppp.is_finite() && ppp > 0.01 {
                ppp
            } else {
                1.0
            };
            let inner_size = snapshot.restored_inner_size(ppp);
            if inner_size.x < 1.0 || inner_size.y < 1.0 {
                return;
            }
            let outer_position = egui::pos2(
                snapshot.outer_rect_physical.left as f32 / scale,
                snapshot.outer_rect_physical.top as f32 / scale,
            );
            let position = self.floating_position_for_inner(ctx, outer_position, inner_size);
            self.place_viewer_window(ctx, inner_size, position);
            self.cover_next_placement = true;
            self.pending_floating_layout = Some(PendingFloatingLayout {
                target_inner_size: inner_size,
                armed_at: Instant::now(),
                reset_fit: false,
                target_zoom: self.zoom,
                restore_view: Some(snapshot.restored_view(ppp)),
                from_strip_exit: false,
                fullscreen_bounds: None,
            });
        } else {
            #[cfg(target_os = "windows")]
            let previous_pending_rect = self.pending_viewer_rect;
            let Some(size) = self.request_floating_autosize_inner(ctx) else {
                return;
            };
            #[cfg(target_os = "windows")]
            if self.pending_viewer_rect != previous_pending_rect {
                self.cover_next_placement = true;
            }
            self.pending_floating_layout = Some(PendingFloatingLayout {
                target_inner_size: size,
                armed_at: Instant::now(),
                reset_fit: false,
                target_zoom: self.zoom,
                restore_view: None,
                from_strip_exit: false,
                fullscreen_bounds: None,
            });
        }
    }

    /// Lays out a media swap (next/previous load or first video frame): applies the floating
    /// target immediately, then arms the pre-distort frame when the target client size differs
    /// from the live one.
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

        // Parked/hidden viewer (Settings/Stash still open) sits off the desktop: laying it out
        // would move it back on screen. The next open re-applies the layout.
        if self.viewer_window_hidden {
            return None;
        }

        let Some((media_w_u, media_h_u)) = self.media_display_dimensions() else {
            return None;
        };
        let media_w = media_w_u as f32;
        let media_h = media_h_u as f32;

        // Reopened from the Stash at the size it was closed with: fit the file into the existing
        // window instead of resizing the window to the file (no placement; returns None).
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

        let (zoom, size, position) = self.floating_layout_target_for_current_image(ctx)?;
        self.apply_floating_zoom_only(zoom);
        self.place_viewer_window(ctx, size, position);
        Some(size)
    }

    /// Arms a floating fit for a maximized floating window restored from the titlebar: the OS
    /// restore returns the pre-maximize rect (`maximize_restore_anchor`), so the fit waits for
    /// that inner size and applies `fit_zoom.min(1.0)` without re-placing the window.
    pub(crate) fn arm_floating_refit_after_titlebar_restore(&mut self, ctx: &egui::Context) {
        let Some((media_w, media_h)) = self.media_display_dimensions() else {
            return;
        };
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return;
        }
        let Some(anchor) = self.maximize_restore_anchor else {
            return;
        };
        let chrome = self.outer_size_for_inner(ctx, egui::Vec2::ZERO);
        let target_inner_size = egui::vec2(
            (anchor.width() as f32 / ppp - chrome.x).max(1.0),
            (anchor.height() as f32 / ppp - chrome.y).max(1.0),
        );
        let target_zoom = self
            .fit_zoom_for_target_bounds(
                target_inner_size,
                egui::vec2(media_w as f32, media_h as f32),
            )
            .min(1.0);
        self.pending_floating_layout = Some(PendingFloatingLayout {
            target_inner_size,
            armed_at: Instant::now(),
            reset_fit: true,
            target_zoom,
            restore_view: None,
            from_strip_exit: false,
            fullscreen_bounds: None,
        });
    }

    /// End of a manual edge drag: stores the current inner size as the next/previous size cap
    /// when `floating_mode_remember_position` is on and the window is not fullscreen.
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
