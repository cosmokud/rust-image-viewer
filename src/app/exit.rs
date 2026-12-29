//! Viewer park/restore and placement settle, plus the fast-exit shutdown path.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Frames a reopened viewer's rectangle is re-asserted for. Enough for the OS's DPI adjustment
/// (and the scale guard's answer to it) to have run, short enough not to fight a real resize.
pub(crate) const VIEWER_PLACE_FRAMES: u8 = 4;

/// Reveal state for a viewer coming back from the parked position: when the target physical
/// rectangle is known the frame must match it (within the startup physical tolerance), otherwise
/// any fresh painted frame counts and the existing timeout/frame cap still guarantees a reveal.
#[cfg(target_os = "windows")]
pub(crate) fn parked_reopen_reveal_state(
    target: Option<crate::window_geometry::Rect>,
    ppp: f32,
    now: Instant,
) -> StartupRevealState {
    match target {
        Some(rect) => StartupRevealState::for_physical_rect(rect, ppp, now),
        None => StartupRevealState::new(None, now),
    }
}

impl ImageViewer {
    pub(crate) fn should_short_circuit_frame_for_exit(
        &self,
        viewport_close_requested: bool,
    ) -> bool {
        self.should_exit || viewport_close_requested
    }

    /// True while Settings or Stash is open. Both are independent top-level windows, so closing
    /// the viewer parks it instead of exiting; `app_loop` re-checks this every frame and exits
    /// once the last of them closes. Detached confirmation/metadata dialogs are deliberately not
    /// counted: closing the viewer exits with them.
    pub(crate) fn viewer_has_independent_window(&self) -> bool {
        self.settings.open || self.stash.open
    }

    /// Gives the screen to Settings/Stash while keeping the viewer's state (file, mode, stash,
    /// history). It is parked just outside the virtual desktop, not hidden: Windows stops
    /// sending redraws to a hidden window, and those viewports are drawn from this window's
    /// frames, so hiding it froze them.
    pub(crate) fn hide_viewer_window(&mut self, ctx: &egui::Context) {
        self.cancel_floating_zoom_stage_immediately();
        if self.viewer_window_hidden {
            // Already parked: the close it asked for is still refused, or the window would be
            // destroyed under the Settings/Stash windows it is drawing.
            self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::CancelClose);
            ctx.request_repaint();
            return;
        }
        // Nothing should keep playing behind a window the user just closed.
        if let Some(player) = self.video_player.as_mut() {
            if player.is_playing() {
                player.pause_async();
            }
        }
        // The window is about to leave the screen with whatever view it was showing: keep that
        // exact camera (zoom, pan, rotation) next to the file it belongs to, so reopening that
        // file from the Stash comes back to the same place instead of a fresh fit.
        self.restore_parked_fullscreen_view_pending = false;
        if self.mode().is_fullscreen() && self.mode().is_solo() {
            self.current_fullscreen_view_has_memory = true;
            self.save_current_fullscreen_view_state();
            self.parked_fullscreen_view = self
                .image_list
                .get(self.current_index)
                .cloned()
                .map(|path| (path, self.current_fullscreen_view_state()));
        } else {
            self.parked_fullscreen_view = None;
        }

        self.parked_viewer_inner_size =
            ctx.input(|input| input.raw.viewport().inner_rect.map(|rect| rect.size()));
        // Captured before the park below: parking leaves the window just outside the desktop, so
        // the display and rectangle the OS reports afterwards belong to the neighbour monitor.
        #[cfg(target_os = "windows")]
        {
            self.parked_display = self.current_display(ctx);
            self.parked_viewer_rect = self.main_window_rect_physical(ctx);
        }
        self.restore_viewer_size_pending = false;
        self.viewer_window_hidden = true;
        // Refuse the close itself: the window keeps running, it just moves out of sight.
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::CancelClose);
        #[cfg(target_os = "windows")]
        {
            // A parked reveal from an earlier reopen must not uncloak the window while parked.
            self.startup_reveal = None;
            self.startup_window_cloaked = false;
            self.cancel_viewer_placements_for_park();
            crate::windows_env::park_window_offscreen(self.resolved_main_hwnd());
        }
        ctx.request_repaint();
    }

    /// Cancels placement work still aimed at the on-screen viewer before it is parked: drops an
    /// in-flight covered transition without uncloaking it, hides its resize ghost, and clears
    /// queued placements so nothing moves the parked window back on-screen.
    #[cfg(target_os = "windows")]
    pub(crate) fn cancel_viewer_placements_for_park(&mut self) {
        crate::windows_env::cancel_covered_transition_keep_cloak();
        self.pending_viewer_rect = None;
        crate::windows_env::clear_posted_window_rect();
        crate::windows_env::clear_posted_native_window_state();
        self.cancel_transition_cover_wait();
    }

    /// Brings the viewer back after it was closed behind the Settings/Stash windows: same place
    /// and size it was left at, with the reopening file fitted into that window. Commands are
    /// addressed to the root viewport: this also runs inside the Stash's own frame, where a
    /// plain viewport command would move the Stash instead.
    pub(crate) fn show_viewer_window_if_hidden(&mut self, ctx: &egui::Context) {
        if !self.viewer_window_hidden {
            return;
        }
        self.viewer_window_hidden = false;

        // Taken from the close, not from the parked window: the parked window stands beside the
        // desktop, so asking the OS which display owns it answers with the neighbour.
        #[cfg(target_os = "windows")]
        let parked_rect = self.parked_viewer_rect.take();
        #[cfg(target_os = "windows")]
        let parked_display = self.parked_display.take();
        #[cfg(target_os = "windows")]
        let main_hwnd = self.resolved_main_hwnd();
        #[cfg(target_os = "windows")]
        crate::windows_env::unpark_window_offscreen(main_hwnd);
        self.pending_viewer_rect = None;
        #[cfg(target_os = "windows")]
        {
            crate::windows_env::clear_posted_window_rect();
            crate::windows_env::clear_posted_native_window_state();
            self.cancel_transition_cover_wait();
        }

        // The physical restore runs before any point-based command: those are converted with the
        // scale of whatever display the parked window stood on, which is what left the reopened
        // viewer on the second monitor with a fullscreen rectangle that did not cover it.
        #[cfg(target_os = "windows")]
        if self.restore_parked_viewer_rect(ctx, parked_rect, parked_display) {
            return;
        }

        // A viewer closed in fullscreen comes back in fullscreen: the mode never changed while it
        // was parked, so laying a floating rectangle over it produced a floating/fullscreen mix.
        if self.mode().is_fullscreen() {
            self.restore_viewer_size_pending = false;
            // With a live main hwnd, `request_borderless_fullscreen_rect` owns placement below;
            // the point position is only the handleless (headless/test) fallback.
            #[cfg(target_os = "windows")]
            let main_hwnd_present = !main_hwnd.is_null();
            #[cfg(target_os = "windows")]
            if !main_hwnd_present {
                if let Some(position) =
                    self.remembered_floating_outer_position(ctx, self.parked_viewer_inner_size)
                {
                    self.send_viewer_viewport_cmd(
                        ctx,
                        egui::ViewportCommand::OuterPosition(position),
                    );
                }
            }
            #[cfg(not(target_os = "windows"))]
            if let Some(position) =
                self.remembered_floating_outer_position(ctx, self.parked_viewer_inner_size)
            {
                self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::OuterPosition(position));
            }
            self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Visible(true));
            self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Minimized(false));
            self.request_borderless_fullscreen_rect(ctx);
            // Re-layout the opened file; when it is the parked one, that restores its camera.
            self.restore_parked_fullscreen_view_pending =
                self.mode().is_solo() && self.parked_fullscreen_view.is_some();
            self.pending_media_layout = true;
            #[cfg(target_os = "windows")]
            {
                let target = self.pending_viewer_rect;
                self.arm_parked_reveal_if_cloaked(ctx, target);
            }
            ctx.request_repaint();
            return;
        }

        let size = self.parked_viewer_inner_size;
        let position = match self.remembered_floating_outer_position(ctx, size) {
            Some(position) => position,
            None => {
                let fallback = size.unwrap_or(egui::vec2(800.0, 600.0));
                let anchor = ctx
                    .input(|input| input.raw.viewport().monitor_size)
                    .unwrap_or(fallback);
                egui::pos2(
                    ((anchor.x - fallback.x) * 0.5).max(0.0),
                    ((anchor.y - fallback.y) * 0.5).max(0.0),
                )
            }
        };

        #[cfg(target_os = "windows")]
        if let Some(rect) = self.native_reopen_floating_rect(ctx, size, position, main_hwnd) {
            self.pending_viewer_rect = None;
            crate::windows_env::clear_posted_window_rect();
            crate::windows_env::strip_thick_frame(main_hwnd);
            if crate::windows_env::set_window_rect(
                main_hwnd,
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
            ) {
                self.viewer_place_rect = Some(rect);
                self.viewer_place_frames = VIEWER_PLACE_FRAMES;
                self.restore_viewer_size_pending = size.is_some();
                self.arm_parked_reveal_if_cloaked(ctx, Some(rect));
                self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Visible(true));
                self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Minimized(false));
                ctx.request_repaint();
                return;
            }
        }

        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::OuterPosition(position));
        if let Some(size) = size {
            self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::InnerSize(size));
            // The reopened window keeps its size; the media is fitted into it.
            self.restore_viewer_size_pending = true;
        }

        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Visible(true));
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Minimized(false));
        #[cfg(target_os = "windows")]
        self.arm_parked_reveal_if_cloaked(ctx, None);
        ctx.request_repaint();
    }

    /// Fallback physical outer rectangle for a reopened floating viewer, from the remembered
    /// position and inner size; used when `restore_parked_viewer_rect` had no valid parked rect
    /// or its native move failed.
    #[cfg(target_os = "windows")]
    fn native_reopen_floating_rect(
        &self,
        ctx: &egui::Context,
        inner_size: Option<egui::Vec2>,
        outer_position: egui::Pos2,
        hwnd: winapi::shared::windef::HWND,
    ) -> Option<crate::window_geometry::Rect> {
        if hwnd.is_null() {
            return None;
        }
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.01 {
            return None;
        }
        let inner = inner_size?;
        let outer = self.outer_size_for_inner(ctx, inner);
        let width = (outer.x * ppp).round() as i32;
        let height = (outer.y * ppp).round() as i32;
        if width <= 0 || height <= 0 {
            return None;
        }
        let left = (outer_position.x * ppp).round() as i32;
        let top = (outer_position.y * ppp).round() as i32;
        Some(crate::window_geometry::Rect::new(
            left,
            top,
            left + width,
            top + height,
        ))
    }

    /// Arms the startup reveal state when the parked window is still DWM-cloaked: marks it shown
    /// (skipping the startup-hide path) so unparking never shows the stale parked swapchain frame,
    /// and the existing timeout/frame-cap safety still reveals it if no matching frame arrives.
    #[cfg(target_os = "windows")]
    fn arm_parked_reveal_if_cloaked(
        &mut self,
        ctx: &egui::Context,
        target: Option<crate::window_geometry::Rect>,
    ) {
        let hwnd = self.resolved_main_hwnd();
        if hwnd.is_null() || !crate::windows_env::is_window_cloaked(hwnd) {
            return;
        }
        self.startup_window_cloaked = true;
        self.startup_window_shown = true;
        self.startup_reveal = Some(parked_reopen_reveal_state(
            target,
            ctx.pixels_per_point(),
            Instant::now(),
        ));
    }

    /// Opens the file forwarded by a second launch when one is waiting; returns true when a
    /// request was consumed. Called from `App::logic`, not the frame: eframe skips `App::ui`
    /// (and `draw_frame`) while the root viewport is minimized or occluded, so a receiver polled
    /// there missed requests until the window was restored by hand.
    #[cfg(target_os = "windows")]
    pub(crate) fn poll_single_instance_open_request(&mut self, ctx: &egui::Context) -> bool {
        let Some(path) = self
            .file_receiver
            .as_ref()
            .and_then(|receiver| receiver.try_recv())
        else {
            return false;
        };

        self.prepare_single_instance_media_handoff(ctx);
        self.load_media(&path);
        // A second launch is a request to see the file: show the viewer again if it was hidden
        // behind the Settings/Stash windows, restore it if minimized, and bring it to the
        // foreground.
        self.reveal_viewer_for_incoming_file(ctx);
        true
    }

    /// Brings the viewer back for an incoming file request: shows it when parked behind
    /// Settings/Stash, restores it when minimized, then focuses it. `ViewportCommand::Focus` is
    /// a no-op while minimized (winit's `focus_window` bails when `IsIconic`), so the restore
    /// must be queued first or a forwarded file loads into a window that stays minimized.
    pub(crate) fn reveal_viewer_for_incoming_file(&mut self, ctx: &egui::Context) {
        self.show_viewer_window_if_hidden(ctx);
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Minimized(false));
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Puts the parked viewer back on the display and rectangle it was closed on, written in
    /// physical pixels before any point-based command. A fullscreen viewer is restored to that
    /// display's fullscreen rect: measured around the parked window, its floating rect belongs
    /// to the neighbour display.
    ///
    /// Returns false when no valid parked rect/display/hwnd is available or `set_window_rect`
    /// fails, so the caller can fall back to point-based commands (restore/layout flags may
    /// already be set).
    #[cfg(target_os = "windows")]
    fn restore_parked_viewer_rect(
        &mut self,
        ctx: &egui::Context,
        parked_rect: Option<crate::window_geometry::Rect>,
        parked_display: Option<crate::window_geometry::Display>,
    ) -> bool {
        let display = parked_display
            .or_else(|| parked_rect.and_then(crate::window_geometry::display_for_window_centre));
        // A rectangle no display owns — the placeholder a minimized window carries — is not a
        // place to come back to.
        let parked_rect = parked_rect.filter(|rect| {
            rect.width() > 0
                && rect.height() > 0
                && display.is_some_and(|display| {
                    rect.left < display.monitor.right
                        && rect.right > display.monitor.left
                        && rect.top < display.monitor.bottom
                        && rect.bottom > display.monitor.top
                })
        });

        let target = if self.mode().is_fullscreen() {
            let Some(display) = display else {
                return false;
            };
            crate::windows_env::set_fullscreen_guard(true);
            self.restore_viewer_size_pending = false;
            // Re-layout the opened file; when it is the parked one, that restores its camera.
            self.restore_parked_fullscreen_view_pending =
                self.mode().is_solo() && self.parked_fullscreen_view.is_some();
            self.pending_media_layout = true;
            self.fullscreen_target_rect(display)
        } else {
            let Some(rect) = parked_rect else {
                return false;
            };
            // The reopened window keeps its size; the media is fitted into it.
            self.restore_viewer_size_pending = self.parked_viewer_inner_size.is_some();
            rect
        };

        crate::windows_env::clear_posted_window_rect();
        let hwnd = self.resolved_main_hwnd();
        if hwnd.is_null() {
            return false;
        }
        if !crate::windows_env::set_window_rect(
            hwnd,
            target.left,
            target.top,
            target.width(),
            target.height(),
        ) {
            return false;
        }
        // Asserted again for the next frames: moving off the parked position crosses displays,
        // and the OS's DPI adjustment rewrites the rectangle the window was just given.
        self.viewer_place_rect = Some(target);
        self.viewer_place_frames = VIEWER_PLACE_FRAMES;
        self.arm_parked_reveal_if_cloaked(ctx, Some(target));
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Visible(true));
        self.send_viewer_viewport_cmd(ctx, egui::ViewportCommand::Minimized(false));
        ctx.request_repaint();
        true
    }

    /// Keeps a reopened viewer on the rectangle it was just put back at for
    /// `VIEWER_PLACE_FRAMES` frames: the move back crosses displays and the OS's DPI adjustment
    /// rewrites the rect (without this the window came back at its parked size, in the corner of
    /// the new display). When the count reaches 0 the media is laid out against the settled window.
    pub(crate) fn assert_viewer_placement(&mut self, ctx: &egui::Context) {
        if self.viewer_place_frames == 0 {
            return;
        }
        // The window has been taken over: parked again, resized by the user, or put into a new
        // mode by a resize this frame already queued.
        if self.viewer_window_hidden
            || self.is_resizing
            || self.pending_window_resize.is_some()
            || self.toggle_fullscreen
        {
            self.viewer_place_frames = 0;
            self.viewer_place_rect = None;
            return;
        }

        self.viewer_place_frames -= 1;
        if let Some(rect) = self.viewer_place_rect {
            #[cfg(target_os = "windows")]
            crate::windows_env::set_window_rect(
                self.resolved_main_hwnd(),
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
            );
            #[cfg(not(target_os = "windows"))]
            let _ = rect;
        }
        if self.viewer_place_frames == 0 {
            self.viewer_place_rect = None;
            // Settled: lay the media out once against the window it now has, and keep the size
            // the viewer was reopened at instead of resizing the window to the file.
            self.restore_viewer_size_pending = !self.mode().is_fullscreen();
            self.pending_media_layout = true;
        }
        ctx.request_repaint();
    }

    pub(crate) fn begin_fast_app_exit(&mut self) {
        if self.should_exit {
            self.cancel_floating_zoom_stage_immediately();
            return;
        }

        // Cloak/hide every top-level window this UI thread owns (viewer, Stash, Settings,
        // dialogs, metadata viewer, resize ghost, zoom stage) before anything can uncloak the
        // viewer or the optional config saves block: eframe still clears and presents 1-2
        // frames before the close command destroys the windows, which would show solid
        // background frames or an uncloaked viewer. Ghost first; the cloak is left in place
        // because the exit path owns it from here.
        #[cfg(target_os = "windows")]
        {
            crate::windows_env::clear_posted_native_window_state();
            crate::windows_env::cancel_covered_transition_keep_cloak();
            crate::windows_env::hide_all_app_windows_for_exit();
        }

        self.should_exit = true;
        self.cancel_floating_zoom_stage_immediately();

        // The side windows can still be open: write the rectangles they last settled on before
        // the debounced save is dropped with the process.
        if self.stash.geometry_save_due.take().is_some() {
            self.save_stash_window_geometry();
        }
        if self.settings.geometry_save_due.take().is_some() {
            self.save_settings_window_geometry();
        }
        if self.settings.save_due_at.take().is_some() {
            self.config.save();
        }

        self.discard_runtime_work_for_exit();
        // Spins until an in-flight cache write finishes (skipped in tests).
        #[cfg(not(test))]
        crate::metadata_cache::request_metadata_cache_shutdown();
    }

    #[cfg(target_os = "windows")]
    #[allow(dead_code)]
    pub(crate) fn cloak_viewer_window_for_exit(&self) {
        if self.main_hwnd == 0 {
            return;
        }
        crate::windows_env::hide_window_for_exit(self.main_hwnd as winapi::shared::windef::HWND);
    }

    pub(crate) fn discard_runtime_work_for_exit(&mut self) {
        self.media_load_coordinator.cancel_pending();
        self.solo_probe_coordinator.cancel_pending();
        self.manga_video_load_coordinator.cancel_pending();

        self.clear_pending_media_load();
        self.clear_manga_runtime_workloads();
        self.reset_masonry_metadata_preload();

        if let Some(loader) = self.manga_loader.as_mut() {
            loader.cancel_all();
        }
        self.manga_loader = None;
        // The loader that held the failure history is gone; nothing is pinned any more.
        self.manga_unloadable_media.clear();
        self.manga_texture_cache.clear();
        self.manga_decoded_mailbox.clear();

        self.image = None;
        self.texture = None;
        self.clear_solo_video_surface();
        self.manga_video_gpu_surfaces.clear();
        self.stash.preview.clear();
        if let Some(ref rs) = self.wgpu_render_state {
            crate::wgpu_shaders::clear_all_gpu_video_surfaces(rs);
        }
        self.last_video_frame = None;
        self.pending_video_thumbnail_placeholder = None;
        self.retained_media_placeholder_visible = false;
    }

    pub(crate) fn close_viewport_commands() -> [egui::ViewportCommand; 1] {
        [egui::ViewportCommand::Close]
    }

    pub(crate) fn send_fast_close_viewport_commands(ctx: &egui::Context) {
        for command in Self::close_viewport_commands() {
            ctx.send_viewport_cmd(command);
        }
        ctx.request_repaint();
    }

    pub(crate) fn masonry_authoritative_dimension_lock_active(&self) -> bool {
        self.mode().is_masonry()
            && self.masonry_authoritative_dimension_signature != 0
            && self.masonry_authoritative_dimension_signature == self.image_list_signature
            && self.masonry_authoritative_dimension_folder.is_some()
    }

    pub(crate) fn manga_dimension_cache_covers_current_list(&self) -> bool {
        let Some(loader) = self.manga_loader.as_ref() else {
            return false;
        };

        let mut required_entries = 0usize;
        for (idx, path) in self.image_list.iter().enumerate() {
            if self.is_folder_navigation_entry_path(path.as_path()) {
                continue;
            }

            required_entries += 1;
            let Some((width, height, _)) = loader.dimension_cache.get(&idx).copied() else {
                return false;
            };
            if width == 0 || height == 0 {
                return false;
            }
        }

        required_entries > 0
    }
}
