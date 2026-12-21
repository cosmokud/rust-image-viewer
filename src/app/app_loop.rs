//! `eframe::App::logic`, `ui`, and `clear_color`: the per-frame driver.
//!
//! Everything here is the ordering of one frame: consume async results, upload
//! what matters, apply window geometry once, then draw. The subsystems it calls
//! live in the sibling modules.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl eframe::App for ImageViewer {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // eframe runs `logic` for a minimized or occluded root window while skipping `ui` (and
        // with it `draw_frame`), so the single-instance receiver must be drained here: polling it
        // in the frame missed every request that arrived while the viewer was minimized.
        #[cfg(target_os = "windows")]
        self.poll_single_instance_open_request(ctx);

        if ctx.input(|i| i.raw.viewport().minimized.unwrap_or(false)) {
            self.cancel_floating_zoom_stage_immediately();
            #[cfg(target_os = "windows")]
            crate::windows_env::cancel_covered_transition_uncloak(
                self.resolved_main_hwnd(),
                self.startup_window_cloaked || self.should_exit,
            );
            if let Some(ref mut player) = self.video_player {
                if player.is_playing() {
                    player.pause_async();
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw_frame(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.background_clear_color()
    }
}

impl ImageViewer {
    /// The whole viewer frame. `eframe::App::ui` only forwards to it, so a test can drive a real
    /// frame without an `eframe::Frame`.
    pub(crate) fn draw_frame(&mut self, ui: &mut egui::Ui) {
        let ctx_owned = ui.ctx().clone();
        let ctx = &ctx_owned;
        self.egui_ctx = Some(ctx.clone());
        // Message handlers outside the frame loop (OS maximize/restore, DPI, chord redirects) need
        // a way to wake an idle winit/eframe loop to step a covered transition's reveal.
        #[cfg(target_os = "windows")]
        crate::windows_zoom_stage::register_egui_ctx(ctx);
        // Only read the clock for the trace: a disabled frame must not pay for it.
        let frame_started = crate::diag::enabled().then(Instant::now);
        // Snapshot physical numpad keys before any input/capture handling this frame
        // (egui merges numpad keys into their main-keyboard equivalents).
        self.numpad_input = crate::app::take_system_numpad_state();
        crate::diag::note_frame_start();
        crate::diag::note_stage("update");

        // A lost device cannot be drawn through: the next upload panics inside egui-wgpu's
        // staging-buffer path (and `panic = "abort"` kills the process with no report).
        if crate::app::device_loss::device_lost() {
            self.handle_gpu_device_loss(ctx);
            return;
        }

        // Reset per-frame repaint tracking and per-frame scroll dt cache
        self.needs_repaint = false;
        self.manga_scroll_frame_dt_s = None;
        self.floating_resize_pre_distort_frame = None;

        let viewport_close_requested = ctx.input(|input| input.viewport().close_requested());
        let viewer_close_requested = viewport_close_requested || self.pending_viewer_close;
        self.pending_viewer_close = false;

        // Closing the viewer while Settings or Stash is open only hides it: those are windows of
        // their own, and they stay alive until the user closes them. The frame keeps running
        // afterwards — those windows are immediate viewports, and skipping one frame closes them.
        if viewer_close_requested {
            if self.viewer_has_independent_window() {
                self.hide_viewer_window(ctx);
            } else {
                self.begin_fast_app_exit();
            }
        }

        // A hidden viewer has nothing left to show once the last of those windows closes.
        if self.viewer_window_hidden {
            if self.viewer_has_independent_window() {
                // A hidden root window still carries the frames the children draw in: keep the
                // event loop warm instead of relying on their input alone.
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                self.begin_fast_app_exit();
            }
        }

        if self.should_short_circuit_frame_for_exit(self.should_exit) {
            Self::send_fast_close_viewport_commands(ctx);
            return;
        }

        // Uncloak only after the previous post-resize frame has finished presenting.
        self.maybe_uncloak_startup_window();

        // The frame the app painted last, kept to stand over a resize that covers a display.
        #[cfg(target_os = "windows")]
        if self.transition_cover.is_none() {
            let current_generation = self
                .transition_cover_generation
                .load(std::sync::atomic::Ordering::SeqCst);
            let delivered = {
                let mut slot = self.pending_transition_screenshot.lock();
                match slot.as_ref() {
                    Some(pending) if pending.generation == current_generation => slot.take(),
                    // A delivery for a request that was replaced: never promote it to a cover.
                    Some(_) => {
                        *slot = None;
                        None
                    }
                    None => None,
                }
            };
            if let Some(pending) = delivered {
                // The rect can have changed since the request: the frame belongs to the
                // placement it was captured for, not to whatever placement is current now.
                if self.pending_viewer_rect == Some(pending.rect) {
                    let [width, height] = pending.image.size;
                    // In the layout the copying needs, and off the placement's path: the frame is
                    // stretched over the resize between two messages, with a refresh to spare.
                    let mut cover = Vec::with_capacity(width * height);
                    for pixel in &pending.image.pixels {
                        cover.push(
                            (pixel.r() as u32) << 16 | (pixel.g() as u32) << 8 | pixel.b() as u32,
                        );
                    }
                    self.transition_cover = Some(TransitionCover {
                        generation: pending.generation,
                        rect: pending.rect,
                        width,
                        height,
                        pixels: cover,
                        source_crop: pending.source_crop,
                    });
                    ctx.request_repaint();
                } else {
                    // The delivery was consumed without being used: the request it belonged to
                    // must be re-issued if that placement comes back, not waited on again.
                    self.transition_cover_request = None;
                }
            }
        }

        self.poll_pending_media_directory_scan(ctx);
        self.poll_pending_folder_navigation(ctx);
        self.poll_pending_solo_probe(ctx);
        self.preload_cached_solo_image_textures_for_current_neighbors(ctx);
        self.poll_pending_media_load(ctx);
        self.poll_pending_folder_placeholder_preview_scans(ctx);
        self.poll_pending_folder_placeholder_thumbnail_loads(ctx);
        if !(self.mode().is_strip()) {
            self.poll_pending_manga_video_load(ctx);
        }
        self.poll_pending_audio_track_switches(ctx);
        self.poll_pending_subtitle_rebuilds(ctx);
        self.poll_updates(ctx);
        self.poll_pending_file_size_probe(ctx);
        self.ensure_current_file_size_label();
        self.refresh_last_known_monitor_size(ctx);

        // Keep our cached screen size in sync with the real viewport.
        // Manga mode uses this for layout/scroll math; if it drifts from `ctx.content_rect()`,
        // you can get clamping oscillations and visible jitter.
        self.screen_size = ctx.content_rect().size();

        self.track_display_scale_change(ctx);

        // A fullscreen viewer follows the window when the shell carries it to another display.
        #[cfg(target_os = "windows")]
        self.enforce_fullscreen_display(ctx);

        // A viewer reopened from the Stash keeps the rectangle it was closed on, past the OS's
        // answer to the move across displays.
        self.assert_viewer_placement(ctx);

        // Safety net for scaled displays and monitor changes: pull the floating window back
        // only when it lies entirely off its display.
        self.enforce_floating_window_buttons_on_display(ctx);

        // Where the floating window stands, for the next file's layout to keep it there.
        self.remember_floating_window_position(ctx);

        // PERFORMANCE: Check if window is minimized to reduce resource usage
        let is_minimized = ctx.input(|i| i.raw.viewport().minimized.unwrap_or(false));

        // When minimized, skip most processing to save CPU/GPU
        if is_minimized {
            self.cancel_floating_zoom_stage_immediately();
            #[cfg(target_os = "windows")]
            crate::windows_env::cancel_covered_transition_uncloak(
                self.resolved_main_hwnd(),
                self.startup_window_cloaked || self.should_exit,
            );
            // Pause video playback when minimized to save CPU
            if let Some(ref mut player) = self.video_player {
                if player.is_playing() {
                    player.pause_async();
                }
            }
            // Masonry warmup is background work: keep its batch tick advancing while
            // minimized (the loader workers do the probing) instead of stalling the
            // layout generation until the window is restored.
            if self.mode().is_masonry() && self.masonry_metadata_preload_active {
                self.tick_masonry_metadata_preload();
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            // Don't request repaint when minimized - OS will handle restore
            return;
        }

        self.handle_masonry_preload_focus_loss(ctx);
        self.refresh_display_refresh_hz(false);
        self.update_pointer_activity_tracking(ctx);

        // Update FPS stats for the debug overlay (and for general diagnostics).
        // Use the previous frame's activity classification so low-rate overlay polls
        // do not skew FPS downward.
        let fps_frame_dt_hint_s = ctx.input(|i| Some(i.stable_dt));
        self.update_fps_stats(self.fps_last_frame_was_active, fps_frame_dt_hint_s);

        // Lazily install large CJK fonts only when we actually have a filename that needs them,
        // plus the subtitle face the user picked, in one font set.
        self.sync_egui_subtitle_and_cjk_fonts(ctx);

        // Apply requested startup window mode (exactly once).
        if !self.startup_window_mode_applied {
            self.startup_window_mode_applied = true;
            if self.config.startup_window_mode == StartupWindowMode::Fullscreen {
                self.toggle_fullscreen = true;
            }
        }

        // Handle file drops.
        ctx.input(|i| {
            if !i.raw.dropped_files.is_empty() {
                let path = i.raw.dropped_files[0].path().to_path_buf();
                if !path.as_os_str().is_empty() {
                    // Layout will be applied via `image_changed`.
                    self.load_image(&path);
                }
            }
        });

        // Window title might have changed due to file drops.
        self.apply_pending_window_title(ctx);

        // Windows re-themes every window to the *OS* theme when it handles `WM_SETTINGCHANGE`,
        // and it never knows the app's own choice, so the app's caption bars can be repainted
        // behind its back. The wndproc raises this flag when that message arrives; the frame it
        // is seen on drops the per-window records so each window's sync writes the app's theme
        // back. Event-driven: nothing here polls, and no frame is forced to repaint.
        if crate::windows_env::take_frame_theme_dirty() {
            self.forget_all_window_frame_themes();
        }
        self.sync_main_window_frame_theme(ctx);

        // External delete/move operations can invalidate the current folder contents.
        // Refresh periodically so cut-then-paste and out-of-process deletes do not leave ghosts.
        self.refresh_media_list_if_entries_disappeared();

        // Keep bottom overlays (video controls + manga toggle + zoom HUD) in sync.
        // Run this before input so the input handler can properly suppress actions over the video bar.
        let _ = self.update_bottom_overlays_visibility(ctx);

        // Debounced preset-file write for settings slider drags.
        self.flush_pending_settings_save(ctx);

        // Keep egui double-click timing & click radius live-synced with config.
        let desired_dbl_delay = self.config.double_click_grace_period.clamp(0.1, 1.5);
        let needs_input_opt_sync = ctx.options(|opt| {
            (opt.input_options.max_double_click_delay - desired_dbl_delay).abs() > 1e-6
                || (opt.input_options.max_click_dist - 12.0).abs() > 1e-4
        });
        if needs_input_opt_sync {
            ctx.options_mut(|opt| {
                opt.input_options.max_double_click_delay = desired_dbl_delay;
                opt.input_options.max_click_dist = 12.0;
            });
        }

        // Sync/interrupt any active floating zoom stage before input runs so keyboard shortcuts
        // never get overwritten by `drive_floating_zoom_stage` and split right-clicks fire immediately.
        #[cfg(target_os = "windows")]
        self.prepare_floating_zoom_stage_for_input(ctx);

        // The settings window is its own window: the viewer keeps handling its own input.
        self.handle_input(ctx);
        crate::diag::note_stage("input");

        if self.should_short_circuit_frame_for_exit(false) {
            self.cancel_floating_zoom_stage_immediately();
            Self::send_fast_close_viewport_commands(ctx);
            return;
        }

        // Input can switch media, which updates the title.
        self.apply_pending_window_title(ctx);

        // Input can switch media; update bottom overlay state again for this frame's drawing.
        let bottom_overlays_should_show = self.update_bottom_overlays_visibility(ctx);

        // CRITICAL: Update textures BEFORE layout checks.
        // For videos, the first frame (and dimensions) become available in update_texture.
        // We must decode frames first so that pending_media_layout and show_window_if_ready
        // can see the correct dimensions and apply layout before showing the window.
        let texture_animation_active = self.update_texture(ctx);
        crate::diag::note_stage("texture");
        #[cfg(target_os = "windows")]
        self.drive_floating_zoom_stage(ctx);
        let window_is_maximized = self.current_window_is_maximized(ctx);

        // Apply layout changes after image changes.
        self.apply_image_changed_layout(ctx, window_is_maximized);

        // Apply layout changes after image rotation (resize window to match new dimensions)
        if self.image_rotated {
            self.pending_floating_layout = None;
            self.strip_exit_placeholder_dims = None;
            if self.mode().is_fullscreen() {
                // Fullscreen: fit vertically to screen, centered.
                // Don't call apply_fullscreen_layout_for_current_image here because it would
                // try to restore the saved state (which has old rotation). Instead, just
                // recalculate zoom for the new rotated dimensions.
                self.offset = egui::Vec2::ZERO;
                if let Some((img_w, img_h)) = self.media_display_dimensions() {
                    if img_w > 0 && img_h > 0 {
                        let viewport_bounds = ctx.content_rect().size().max(egui::vec2(1.0, 1.0));
                        let monitor = self.monitor_size_points(ctx);
                        let target_bounds = egui::vec2(
                            monitor.x.max(viewport_bounds.x),
                            monitor.y.max(viewport_bounds.y),
                        );
                        let z = self.fit_zoom_for_target_bounds(
                            target_bounds,
                            egui::vec2(img_w as f32, img_h as f32),
                        );
                        self.zoom = z;
                        self.zoom_target = z;
                    }
                }
            } else if window_is_maximized {
                self.apply_maximized_layout_for_current_image(ctx);
            } else {
                // Floating: resize window to match new image dimensions (swapped after rotation)
                self.apply_floating_layout_for_current_image(ctx);
            }
            self.image_rotated = false;
        }

        // For videos, the first frame (and therefore dimensions) may arrive after the initial load.
        // Retry layout once we have dimensions so next/prev video switches obey the sizing rules.
        self.apply_pending_media_layout(ctx, window_is_maximized);

        // Process viewport commands
        if self.should_exit {
            Self::send_fast_close_viewport_commands(ctx);
            return;
        }
        // The window is erased with the background it is about to be painted with, and the
        // picture standing over a resize is taken down once this frame has been painted. A
        // transition cloak counted the previous frame at its target, so it can be uncloaked
        // here, before this frame paints: the counted frame is already presented.
        #[cfg(target_os = "windows")]
        {
            crate::windows_env::set_window_background(self.config.background_rgb);
            crate::windows_env::step_transition_cloak(
                self.resolved_main_hwnd(),
                self.startup_window_cloaked
                    || self.should_exit
                    || self.floating_zoom_stage_active(),
            );
        }

        self.drive_fullscreen_trace(ctx);

        if self.toggle_fullscreen {
            self.cancel_floating_zoom_stage_immediately();
            self.stop_manga_autoscroll();
            // A floating layout armed by a previous transition belongs to the mode being left.
            self.pending_floating_layout = None;
            self.strip_exit_placeholder_dims = None;
            let entering_fullscreen = !self.mode().is_fullscreen();
            let toggled_from_titlebar = self.toggle_fullscreen_from_titlebar;
            let window_was_maximized = self.current_window_is_maximized(ctx);
            let use_native_transition = self.use_native_fullscreen_window_transition()
                && !self.toggle_fullscreen_force_borderless;

            #[cfg(target_os = "windows")]
            {
                crate::windows_env::arm_fs_watch(1500);
                crate::windows_env::fs_trace("toggle", || {
                    format!(
                        "entering={entering_fullscreen} native={use_native_transition} from_titlebar={toggled_from_titlebar} was_maximized={window_was_maximized} masonry={} solo={}",
                        self.mode().is_masonry(),
                        self.mode().is_solo(),
                    )
                });
            }
            let entering_titlebar_strip = toggled_from_titlebar
                && self.mode_state.titlebar_pending_restore_layout().is_some();
            let preserve_strip_return_context = !entering_fullscreen
                && toggled_from_titlebar
                && self
                    .mode_state
                    .return_mode_for_fullscreen_toggle()
                    .is_some()
                && matches!(
                    self.mode_state.titlebar_previous_mode(),
                    Some(TitlebarToggleReturnMode::Manga(_))
                );
            let preserve_fullscreen_floating_view_state = !entering_fullscreen
                && self.mode().preserves_floating_view_on_exit(
                    self.config.fullscreen_reset_fit_on_mode_switch,
                );
            let reset_floating_fit = !preserve_fullscreen_floating_view_state;

            if !toggled_from_titlebar {
                self.mode_state.clear_titlebar_latches();
            }

            // When solo fullscreen was opened from strip mode, all fullscreen-exit triggers
            // (keyboard, title-bar button, menu actions) should return back to that strip mode,
            // not leave fullscreen to floating mode. The title-bar maximize/restore button is
            // intentionally different: it always exits to floating mode.
            if !entering_fullscreen
                && self.mode().is_solo()
                && self
                    .mode_state
                    .return_mode_for_fullscreen_toggle()
                    .is_some()
                && !toggled_from_titlebar
            {
                self.clear_floating_transition_snapshot();
                self.return_to_strip_mode_from_fullscreen_toggle();
            } else {
                // Startup fullscreen is not a floating entry: there is no settled floating view
                // to carry into fullscreen or return to on its first exit.
                let skip_floating_entry = entering_titlebar_strip || !self.startup_window_shown;
                if entering_fullscreen {
                    self.capture_floating_transition_snapshot(ctx, skip_floating_entry);
                }
                self.capture_floating_fullscreen_view_state(
                    entering_fullscreen,
                    skip_floating_entry,
                );
                let mode_before_toggle = self.mode();
                self.mode_transition(if entering_fullscreen {
                    ModeEvent::EnterFullscreen
                } else {
                    ModeEvent::ExitFullscreen
                });

                if entering_fullscreen {
                    self.saved_fullscreen_entry_index = Some(self.current_index);
                    self.pending_window_resize = None;
                    self.mode_state.set_pending_maximized_layout(false);

                    // No fullscreen transition animation: switch instantly.
                    self.fullscreen_transition = 1.0;
                    self.fullscreen_transition_target = 1.0;

                    self.arm_fullscreen_entry_pending_layout(
                        ctx,
                        entering_titlebar_strip,
                        use_native_transition,
                        window_was_maximized,
                        mode_before_toggle,
                    );
                } else {
                    // Exiting fullscreen - use delayed resize to prevent flash
                    self.fullscreen_transition = 0.0;
                    self.fullscreen_transition_target = 0.0;
                    // The guard may take sides again: the fullscreen rect is no longer wanted.
                    #[cfg(target_os = "windows")]
                    crate::windows_env::set_fullscreen_guard(false);
                    self.set_pending_fullscreen_layout(false);
                    if !preserve_strip_return_context {
                        self.clear_strip_return_context();
                    }

                    // Leave strip before the exit effects so they read the solo mode.
                    if mode_before_toggle.is_manga() {
                        self.stop_manga_wheel_scroll();
                        self.stop_manga_autoscroll();

                        // Keep floating mode in sync with the strip item currently centered
                        // in the viewport (the same item reflected by the status/title bars).
                        self.manga_update_current_index();
                        let visible_idx = self
                            .current_index
                            .min(self.image_list.len().saturating_sub(1));
                        let target_path = self.image_list.get(visible_idx).cloned();
                        let target_media_type =
                            target_path.as_ref().and_then(|path| get_media_type(path));

                        if matches!(target_media_type, Some(MediaType::Video)) {
                            self.sync_manga_video_position_to_resume(visible_idx);
                            if let Some(path) = target_path.as_ref() {
                                self.prepare_solo_video_handoff_from_strip(visible_idx, path);
                            }
                        } else {
                            self.pending_solo_video_handoff = None;
                        }
                        self.prepare_mode_switch_placeholder_from_manga_index(
                            visible_idx,
                            target_media_type,
                        );

                        if mode_before_toggle.is_grid() {
                            self.capture_masonry_mode_session_snapshot();
                        }
                        if mode_before_toggle.is_true_masonry()
                            || self.has_resident_masonry_runtime_cache()
                        {
                            self.persist_current_masonry_folder_metadata_snapshot();
                        }

                        let keep_resident_masonry_cache = mode_before_toggle.is_grid()
                            || self.has_resident_masonry_runtime_cache();
                        set_metadata_cache_enabled(false);
                        if keep_resident_masonry_cache {
                            self.manga_suspend_runtime_for_solo_fullscreen();
                        } else {
                            self.clear_manga_runtime_cache(false);
                            self.clear_manga_video_resume_except(target_path.as_deref());
                        }

                        if let Some(path) = target_path {
                            self.load_strip_exit_media_preserving_snapshot(
                                &path,
                                reset_floating_fit,
                            );
                        }
                    }

                    self.clear_fullscreen_view_states_for_exit_if_needed();
                    self.reset_precise_rotation();
                    self.strip_open_force_fit_path = None;
                    self.saved_fullscreen_entry_index = None;
                    self.pending_window_resize = None;
                    self.mode_state.set_pending_maximized_layout(false);
                    self.mode_state
                        .set_force_floating_layout_once(!preserve_fullscreen_floating_view_state);

                    let defer_floating_layout = self.media_display_dimensions().is_some();
                    if use_native_transition && window_was_maximized {
                        self.request_native_maximize = Some(false);
                    }
                    if defer_floating_layout {
                        // Keep the fullscreen zoom/render while the window shrinks: the floating
                        // fit is deferred until the content rect matches the target size (or the
                        // bounded fallback expires), so no small floating picture is painted
                        // inside the still-fullscreen window.
                        if mode_before_toggle.is_manga() {
                            self.begin_strip_exit_deferred_floating_layout(ctx, reset_floating_fit);
                        } else {
                            self.begin_deferred_floating_layout(ctx, reset_floating_fit);
                            self.mode_state.set_force_floating_layout_once(false);
                            self.pending_media_layout = false;
                        }
                    } else {
                        self.floating_transition_snapshot = None;
                        self.pending_media_layout = reset_floating_fit
                            && matches!(self.current_media_type, Some(MediaType::Video));
                    }
                    // Every fullscreen-to-floating exit places behind the covered transition —
                    // solo, strip/manga, titlebar reentry and empty views alike.
                    #[cfg(target_os = "windows")]
                    if self
                        .exit_transition_cloak_target(mode_before_toggle)
                        .is_some()
                    {
                        self.cover_next_placement = true;
                        ctx.request_repaint();
                    }
                }
            }
            self.toggle_fullscreen = false;
            self.toggle_fullscreen_force_borderless = false;
            self.toggle_fullscreen_from_titlebar = false;

            if let Some(path) = self.current_media_path() {
                self.pending_window_title = Some(self.compute_window_title_for_path(&path));
            }
        }

        // A picker asked for while fullscreen waits here until the window is back.
        self.drive_pending_open_with(ctx);

        let fullscreen_animation_active = false;

        // Process pending window resize (delayed to prevent flash on fullscreen exit)
        let pending_resize_active =
            if let Some((size, pos, frames_remaining)) = self.pending_window_resize.take() {
                if frames_remaining <= 1 {
                    // Apply the resize now
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
                    false
                } else {
                    // Wait another frame
                    self.pending_window_resize = Some((size, pos, frames_remaining - 1));
                    true // Need another frame
                }
            } else {
                false
            };

        if let Some(maximize) = self.request_native_maximize.take() {
            #[cfg(target_os = "windows")]
            {
                let hwnd = self.resolved_main_hwnd();
                if maximize {
                    // Remember where the window stood, so a later restore can put it back on the
                    // display it came from instead of wherever the OS thinks it belongs.
                    self.maximize_restore_anchor = self.main_window_rect_physical(ctx);
                    // `SW_MAXIMIZE` sizes off the display holding the window, so a window half off
                    // a seam is parked on its display inside the covered call, where the proc's
                    // `WM_GETMINMAXINFO` answer sees the new centre.
                    let park = self.maximize_park_rect(ctx);
                    let display = self.current_display(ctx);
                    // A natively maximized fullscreen window carries its own frame, so the
                    // fullscreen-display pass skips it: record the display origin here so the
                    // covered transition's frame-ready check still sees a fitted fullscreen frame.
                    if self.mode().is_fullscreen() && self.fullscreen_display_origin.is_none() {
                        if let Some(display) = display {
                            self.fullscreen_display_origin =
                                Some((display.monitor.left, display.monitor.top));
                        }
                    }
                    let target = display
                        .map(crate::window_geometry::maximized_rect)
                        .or_else(|| crate::windows_env::native_maximize_target(hwnd))
                        .or(self.maximize_restore_anchor);
                    if let Some(target) = target {
                        if !crate::windows_env::post_native_window_state(hwnd, true, target, park) {
                            // Posting failed: apply behind the same covered call rather than
                            // calling ShowWindow naked inside the frame.
                            crate::windows_env::apply_native_window_state_now(
                                hwnd, true, target, park,
                            );
                        }
                    }
                } else {
                    let anchor = self.maximize_restore_anchor.take();
                    let target = anchor
                        .and_then(|anchor| self.restored_window_target_rect(ctx, anchor))
                        .or_else(|| crate::windows_env::native_restore_target(hwnd));
                    let posted = target.is_some_and(|target| {
                        crate::windows_env::post_native_window_state(hwnd, false, target, None)
                    });
                    if !posted {
                        if let Some(target) = target {
                            crate::windows_env::apply_native_window_state_now(
                                hwnd, false, target, None,
                            );
                        } else {
                            // Could not compute a cover target: keep the anchor for a later path.
                            self.maximize_restore_anchor = anchor;
                        }
                    }
                }
            }

            #[cfg(not(target_os = "windows"))]
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(maximize));
            }

            ctx.request_repaint_after(Duration::from_millis(16));
        }

        self.apply_pending_titlebar_restore_layout(ctx);
        self.drive_pending_fullscreen_layout(ctx);
        self.drive_pending_floating_layout(ctx);

        if self.mode_state.pending_maximized_layout() {
            if self.fullscreen_layout_ready(ctx) {
                self.apply_maximized_layout_for_current_image(ctx);
                self.mode_state.set_pending_maximized_layout(false);
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }

        if self.request_minimize {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            self.request_minimize = false;
        }

        // For images and videos during startup: skip ALL drawing until the first frame is
        // decoded, its texture is uploaded and layout is applied. This prevents the flash of
        // an empty window with background/controls before the media appears. Like MPV, we want
        // the window to appear only when it has the first frame ready.
        let startup_media_hidden = !self.startup_window_shown
            && matches!(
                self.current_media_type,
                Some(MediaType::Image) | Some(MediaType::Video)
            );
        if startup_media_hidden
            && matches!(self.current_media_type, Some(MediaType::Image))
            && self.image.is_some()
        {
            // `draw_image` is skipped while the startup media is not ready, so upload the
            // decoded image's texture here or `startup_ready_to_show` would wait for a
            // texture that only the skipped draw path uploads (until the 2s fallback).
            self.ensure_current_solo_image_texture_uploaded(ctx);
        }
        let skip_startup_media_draw = startup_media_hidden && !self.startup_ready_to_show();
        // While the Win32 layered floating zoom stage is `Travelling`, `main_hwnd` is DWM-cloaked
        // and invisible: skip expensive egui chrome/controls/input layout work. Instead of leaving
        // the frame clear-only, paint the frozen solo media below so both `FLIP_DISCARD` swapchain
        // backbuffers retain the media frame if DWM exposes `main_hwnd` during a cloak/MPO/G-Sync
        // transition (detached Settings/Stash viewports stay alive).
        let skip_cloaked_zoom_travelling = self.floating_zoom_stage_is_travelling();
        let skip_drawing = skip_startup_media_draw || skip_cloaked_zoom_travelling;

        // Run detached `show_viewport_immediate` windows BEFORE the main window lays out or
        // paints any text. Each immediate child viewport runs its own full pass and GPU upload
        // nested inside this update; if a child viewport introduces new font sizes or glyphs and
        // grows/repacks the shared `FontAtlas` *after* the main window already laid out galleys,
        // the main window's titlebar/breadcrumb glyphs sample stale UVs from the resized atlas.
        // Keep Settings and Stash alive even while `main_hwnd` is cloaked during `Travelling`
        // (skipping a frame would close an open immediate viewport).
        if !skip_startup_media_draw {
            self.draw_settings_modal(ctx);
            self.draw_stash_modal(ctx);
        }
        if !skip_drawing {
            self.draw_delete_confirmation_modal(ctx);
            self.draw_history_confirmation_modal(ctx);
            self.draw_rename_modal(ctx);
            self.draw_metadata_viewer_dialog(ctx);
        }
        let detached_modals_before = (
            self.settings_modal_open(),
            self.stash.open,
            self.pending_single_delete_target.is_some()
                || !self.pending_marked_delete_targets.is_empty(),
            self.history_confirm.is_some(),
            self.rename_overlay.is_some(),
            self.metadata_viewer.is_some(),
        );

        // The one frame a floating media swap changes the client size is painted media-only for
        // the new rectangle; chrome is laid out for the client the window still has, so skip it
        // for this frame and let it return at the new size on the next. A floating layout waiting
        // for the window to reach its target size keeps painting the previous fullscreen-sized
        // frame, so its chrome is skipped too rather than baked into the transition cover.
        let skip_transition_chrome = self.floating_resize_pre_distort_frame.is_some()
            || self.pending_floating_layout.is_some();

        // Draw controls overlay (top bar for title/buttons) BEFORE the main view.
        // This ensures title-bar hover/selection state is available to suppress gestures
        // (drag/pan/double-click) in the same frame.
        if !skip_drawing {
            if skip_transition_chrome {
                self.mouse_over_window_buttons = false;
                self.mouse_over_title_text = false;
                self.mouse_over_title_bar_drag_handle = false;
                self.title_bar_menu_active = false;
                self.title_text_dragging = false;
            } else {
                self.draw_controls(ctx);
            }
        } else if skip_startup_media_draw {
            self.mouse_over_window_buttons = false;
            self.mouse_over_title_text = false;
            self.mouse_over_title_bar_drag_handle = false;
            self.title_bar_menu_active = false;
            self.title_text_dragging = false;
        }

        // Draw image/video and check if draw animations need repaint
        let draw_animation_active = if skip_drawing {
            if skip_cloaked_zoom_travelling && !skip_startup_media_draw {
                self.paint_solo_media_only(ui);
            }
            false
        } else {
            self.draw_image(ui)
        };
        crate::diag::note_stage("draw");

        // Draw video controls overlay (bottom bar for video playback controls)
        if !skip_drawing && !skip_transition_chrome {
            self.draw_video_controls(ctx);
            // Also draw manga mode video controls if in manga mode
            self.draw_manga_video_controls(ctx);
        }

        // Draw manga mode toggle button and zoom HUD (bottom-right in fullscreen)
        if !skip_drawing && !skip_transition_chrome {
            self.draw_manga_zoom_bar(ctx);
            self.draw_manga_toggle_button(ctx);
        }

        // Draw FPS overlay (top-right) when enabled.
        if !skip_drawing && !skip_transition_chrome {
            self.draw_fps_overlay(ctx);
            self.draw_file_action_context_menu(ctx);
            self.draw_chrome_text_menu(ctx);
            self.draw_update_dialog(ctx);
        }
        if !skip_drawing {
            self.draw_folder_loading_overlay(ctx);
        }
        let detached_modals_after = (
            self.settings_modal_open(),
            self.stash.open,
            self.pending_single_delete_target.is_some()
                || !self.pending_marked_delete_targets.is_empty(),
            self.history_confirm.is_some(),
            self.rename_overlay.is_some(),
            self.metadata_viewer.is_some(),
        );
        if detached_modals_after != detached_modals_before {
            ctx.request_repaint();
        }

        let (hide_idle_cursor, cursor_idle_repaint_after) = if skip_drawing {
            (false, None)
        } else {
            self.cursor_autohide_state(ctx)
        };

        if hide_idle_cursor {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }

        // Startup UX: keep the window hidden until initial layout is applied.
        // This avoids the brief flash of the default empty window on Explorer-open.
        let armed_startup_reveal = self.show_window_if_ready(ctx);
        if !armed_startup_reveal
            && self.startup_window_cloaked
            && self.startup_window_shown
            && !skip_drawing
        {
            #[cfg(target_os = "windows")]
            self.note_startup_reveal_frame_painted_live(ctx);
            #[cfg(not(target_os = "windows"))]
            self.note_startup_reveal_frame_painted(ctx.content_rect().size());
        }

        // Determine if we need continuous repainting.
        // Keep visual animations separate from background loader work so idle
        // masonry does not run at full frame rate while decoding off-screen items.
        let (
            manga_pending_loads,
            manga_pending_decoded,
            manga_pending_dimensions,
            manga_pending_dimension_probes,
        ) = self
            .manga_loader
            .as_ref()
            .map(|loader| {
                let backlog = loader.backlog();
                (
                    backlog.loads,
                    backlog.decoded,
                    backlog.dimension_results,
                    backlog.dimension_probes,
                )
            })
            .unwrap_or((0, 0, 0, 0));
        if skip_drawing || !self.mode().is_manga() {
            self.manga_visible_mipmap_upgrade_pending = false;
            self.manga_deferred_mipmap_wake_at = None;
            self.last_manga_wheel_input_at = None;
            self.manga_scroll_just_woke_from_idle = false;
        }
        let masonry_metadata_preload_running = self.mode().is_manga()
            && self.mode().is_masonry()
            && self.masonry_metadata_preload_active;
        let manga_mailbox_pending =
            self.mode().is_manga() && !self.manga_decoded_mailbox.is_empty();
        let manga_background_work_pending = self.mode().is_manga()
            && (manga_pending_loads > 0
                || manga_pending_decoded > 0
                || manga_mailbox_pending
                || manga_pending_dimensions > 0
                || manga_pending_dimension_probes > 0
                || self.manga_demand_outstanding
                || masonry_metadata_preload_running);
        let manga_upload_catchup_pending =
            self.manga_should_catchup_uploads(manga_mailbox_pending, manga_pending_decoded);
        let manga_needs_fast_background_poll = self.manga_should_fast_poll_background(
            masonry_metadata_preload_running,
            manga_pending_dimensions,
            manga_pending_dimension_probes,
        );
        let pending_layout_flush = self.manga_pending_layout_flush_needed();
        let manga_scroll_active = self.mode().is_manga()
            && ((self.manga_scroll_target - self.manga_scroll_offset).abs() > 0.05
                || self.manga_scroll_velocity.abs() > 0.5
                || self.manga_wheel_scroll_active
                || self.manga_scrollbar_dragging
                || self.manga_shift_wheel_pan_velocity_x.abs() > 0.01);
        // Check if configured strip/masonry hold bindings are active for continuous scrolling.
        let manga_arrow_held = self.mode().is_manga()
            && self.mode().is_fullscreen()
            && ctx.input(|input| {
                let ctrl = input.modifiers.ctrl;
                let shift = input.modifiers.shift;
                let alt = input.modifiers.alt;

                if self.mode().is_masonry() {
                    self.action_binding_down(Action::MasonryPanUp, input, ctrl, shift, alt)
                        || self.action_binding_down(Action::MasonryPanDown, input, ctrl, shift, alt)
                        || self.action_binding_down(Action::MasonryPanLeft, input, ctrl, shift, alt)
                        || self.action_binding_down(
                            Action::MasonryPanRight,
                            input,
                            ctrl,
                            shift,
                            alt,
                        )
                        || self.action_binding_down(Action::MasonryPanUp2, input, ctrl, shift, alt)
                        || self.action_binding_down(
                            Action::MasonryPanDown2,
                            input,
                            ctrl,
                            shift,
                            alt,
                        )
                        || self.action_binding_down(Action::MasonryPanUp3, input, ctrl, shift, alt)
                        || self.action_binding_down(
                            Action::MasonryPanDown3,
                            input,
                            ctrl,
                            shift,
                            alt,
                        )
                } else {
                    self.action_binding_down(Action::MangaPreviousImageFit, input, ctrl, shift, alt)
                        || self.action_binding_down(
                            Action::MangaNextImageFit,
                            input,
                            ctrl,
                            shift,
                            alt,
                        )
                        || self.action_binding_down(
                            Action::MangaPreviousImage,
                            input,
                            ctrl,
                            shift,
                            alt,
                        )
                        || self.action_binding_down(Action::MangaNextImage, input, ctrl, shift, alt)
                        || self.action_binding_down(Action::MangaPanUp, input, ctrl, shift, alt)
                        || self.action_binding_down(Action::MangaPanDown, input, ctrl, shift, alt)
                        || self.action_binding_down(Action::MangaPanLeft, input, ctrl, shift, alt)
                        || self.action_binding_down(Action::MangaPanRight, input, ctrl, shift, alt)
                }
            });

        let floating_zoom_settle_grace = self.floating_zoom_stage_settle_grace_remaining();
        let any_animation_active = fullscreen_animation_active
            || pending_resize_active
            || texture_animation_active
            || draw_animation_active
            || (self.floating_zoom_stage_active() && floating_zoom_settle_grace.is_none())
            || self.is_panning
            || self.is_resizing
            || self.is_seeking
            || self.is_volume_dragging
            || manga_scroll_active
            || manga_arrow_held;
        let video_playing = self
            .video_player
            .as_ref()
            .map_or(false, |player| player.is_playing());
        let manga_video_playing = self
            .manga_focused_video_index
            .and_then(|idx| self.manga_video_players.get(&idx))
            .map_or(false, |player| player.is_playing());
        // A sparse embedded-subtitle scan publishes cues while it reads: a paused video needs
        // repaints to draw them as they arrive.
        let video_subtitle_scan = self
            .video_player
            .as_ref()
            .is_some_and(|player| player.active_embedded_subtitle_scan_in_progress())
            || self
                .manga_focused_video_index
                .and_then(|idx| self.manga_video_players.get(&idx))
                .is_some_and(|player| player.active_embedded_subtitle_scan_in_progress());
        // A seek or track switch finishes off the draw path: poll it at frame cadence so a
        // paused seek's frame or a fresh track list paints as soon as it is ready.
        let mut video_control_work = false;
        let mut video_seek_frame_primed = false;
        if let Some(player) = self.video_player.as_mut() {
            video_control_work |= player.has_active_control_work();
            video_seek_frame_primed |= player.take_seek_frame_primed();
        }
        if let Some(player) = self
            .manga_focused_video_index
            .and_then(|idx| self.manga_video_players.get_mut(&idx))
        {
            video_control_work |= player.has_active_control_work();
            video_seek_frame_primed |= player.take_seek_frame_primed();
        }
        let manga_video_pending_play = self.manga_video_pending_play_after_paint.is_some();
        let media_load_pending = self.pending_media_load.is_some();
        let manga_video_load_pending = self.pending_manga_video_load.is_some();
        self.fps_last_frame_was_active = any_animation_active
            || media_load_pending
            || manga_video_load_pending
            || manga_video_pending_play
            || pending_layout_flush
            || manga_upload_catchup_pending
            || manga_needs_fast_background_poll
            || manga_background_work_pending
            || manga_video_playing
            || video_playing;
        self.manga_last_upload_vsync_paced = any_animation_active || manga_upload_catchup_pending;

        // Update idle state and optimize repaint scheduling
        if any_animation_active {
            self.last_activity_time = Instant::now();
            self.is_idle = false;
            self.idle_frame_skip_counter = 0;
        } else {
            // Consider idle after 100ms of no activity
            let idle_threshold = Duration::from_millis(100);
            self.is_idle = self.last_activity_time.elapsed() > idle_threshold;
        }

        self.run_idle_config_sync_if_needed();

        // Smart repaint scheduling for CPU efficiency:
        // - Active animations: immediate repaint
        // - Visible manga placeholders / queued uploads: poll near 60fps
        // - Off-screen/background manga decode only: poll slowly
        // - Waiting for video dims: poll at 60fps
        // - Idle with video playing: poll near high-refresh cadence
        // - Time-based auto-hide UI: repaint once at its deadline
        // - Fully idle: push repaint far into the future (event loop will still wake on input)
        crate::diag::note_stage("schedule");
        let mut repaint_reason = "none";
        if self.startup_window_cloaked && self.startup_window_shown {
            // Never park while DWM-cloaked post-show: next frame must run to uncloak after swap.
            repaint_reason = "startup-uncloak";
            ctx.request_repaint();
        } else if any_animation_active {
            // Pace all active vertical-scroll views (Masonry, Gallery, Long Strip) 1:1 with VSync.
            repaint_reason = "animation-immediate";
            ctx.request_repaint();
        } else if transition_cloak_active() {
            // A transition cloak (chord hop, DPI change, or cloaked mode exit) stays up until
            // its final frame at the destination paints; an idle static image must not park
            // here and stay hidden.
            repaint_reason = "transition-cloak";
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if resize_ghost_active() {
            // Kept for the unified cover helper: any active cover transition already schedules
            // frames above; this branch keeps frames coming if only the ghost is tracked.
            repaint_reason = "resize-ghost";
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if let Some(grace_remaining) = floating_zoom_settle_grace {
            // Quiet settle grace after spring rest: sleep cheaply without spinning CPU/DWM;
            // any wheel tick, click, or key wakes immediately via `request_repaint()`.
            repaint_reason = "floating-zoom-settle-grace";
            ctx.request_repaint_after(grace_remaining.min(Duration::from_millis(8)));
        } else if !self.startup_window_shown {
            // Keep polling until startup_ready_to_show() or its 2s safety fallback triggers.
            repaint_reason = "startup-preroll";
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if manga_video_pending_play {
            repaint_reason = "manga-video-pending-play";
            ctx.request_repaint();
        } else if media_load_pending || manga_video_load_pending {
            repaint_reason = "media-load-pending";
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if pending_layout_flush {
            repaint_reason = "pending-layout";
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if manga_upload_catchup_pending {
            // Post-scroll upload catch-up: drain mailbox/decoded items smoothly across VSync frames
            // within the per-frame time budget without throttling to 60Hz.
            repaint_reason = "manga-upload-catchup";
            ctx.request_repaint();
        } else if manga_needs_fast_background_poll {
            let poll_secs = (self.current_frame_budget_ms() / 1000.0).clamp(0.002, 0.016);
            repaint_reason = "manga-background-refresh";
            ctx.request_repaint_after(Duration::from_secs_f32(poll_secs));
        } else if manga_background_work_pending {
            repaint_reason = "manga-background-66ms";
            ctx.request_repaint_after(Duration::from_millis(66));
        } else if manga_video_playing {
            // Keep all manga video modes (Masonry, Gallery, Long Strip) on high-refresh
            // cadence so 60/120/144 FPS hovered or focused previews do not skip frames.
            repaint_reason = "manga-video-playing-7ms";
            ctx.request_repaint_after(Duration::from_millis(7));
        } else if video_playing {
            // Solo video playback should match the same high-refresh pacing used by
            // long-strip focused video mode when hardware permits.
            repaint_reason = "video-playing";
            ctx.request_repaint_after(Duration::from_millis(7));
        } else if video_subtitle_scan {
            // Cues land progressively from the scan thread: poll for them at frame cadence.
            repaint_reason = "video-subtitle-scan";
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if video_seek_frame_primed {
            // The primed frame landed after the last poll: draw it now, not on the next event.
            repaint_reason = "video-seek-frame";
            ctx.request_repaint();
        } else if video_control_work {
            // A seek or track switch still holds `playbin`: keep polling until it settles.
            repaint_reason = "video-control-work";
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.pending_media_directory_scan.is_some()
            || self.pending_folder_navigation.is_some()
            || self.solo_probe_reschedule_pending
            || self.solo_probe_coordinator.has_pending_work()
        {
            // Directory listing and neighbor lookback/lookfront probes finish on worker
            // threads that cannot wake the reactive event loop; keep one cheap poll frame
            // alive until their results are applied (the next/previous window must be ready
            // before any user input arrives).
            repaint_reason = "solo-preload";
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.video_player.is_some() && !self.mode().is_manga() {
            // A resident paused solo video player must never skip manga settle/spinner/demand wakes.
            if let Some(delay) = cursor_idle_repaint_after {
                repaint_reason = "cursor-idle";
                ctx.request_repaint_after(delay);
            }
        } else {
            let mut next_repaint: Option<Duration> = None;

            let mut schedule_min = |d: Duration| {
                next_repaint = Some(match next_repaint {
                    Some(cur) => cur.min(d),
                    None => d,
                });
            };

            if self.config.show_fps {
                // Poll FPS overlay on the configured cadence.
                let fps_overlay_poll_ms = self.config.show_fps_update_interval_ms.clamp(50, 10_000);
                schedule_min(Duration::from_millis(fps_overlay_poll_ms));
            }

            // Top control bar auto-hide: schedule a single repaint right when it should disappear.
            if self.show_controls {
                let hovering_top = ctx.input(|i| {
                    i.pointer
                        .hover_pos()
                        .map_or(false, |p| p.y < self.top_controls_hotzone_height())
                });
                if !hovering_top {
                    let delay = Duration::from_secs_f32(self.config.controls_hide_delay.max(0.0));
                    let elapsed = self.controls_show_time.elapsed();
                    let remaining = if elapsed < delay {
                        delay - elapsed
                    } else {
                        Duration::ZERO
                    };
                    schedule_min(remaining);
                }
            }

            // Bottom overlays auto-hide: only schedule when they are being shown by the timer
            // (i.e. not actively kept alive by hover/drag interaction).
            if (self.show_video_controls || self.show_manga_toggle || self.show_manga_zoom_bar)
                && !bottom_overlays_should_show
            {
                let delay = Duration::from_secs_f32(self.config.bottom_overlay_hide_delay.max(0.0));
                let elapsed = self.video_controls_show_time.elapsed();
                let remaining = if elapsed < delay {
                    delay - elapsed
                } else {
                    Duration::ZERO
                };
                schedule_min(remaining);
            }

            if let Some(delay) = cursor_idle_repaint_after {
                schedule_min(delay);
            }

            // A gate-blocked tile wakes exactly when its probe becomes issuable; a full-frame
            // pump across the whole backoff window was pure repaint cost.
            if self.mode().is_manga() {
                if let Some(wake) = self.manga_probe_blocked_wake() {
                    schedule_min(wake);
                }
                // Same for a spent video thumbnail: wake at its revive window, not every pump.
                if let Some(wake) = self.manga_video_revive_wake() {
                    schedule_min(wake);
                }
                // Wake once at settle-debounce expiry so deferred mipmap/quality upgrades run cleanly.
                if let Some(wake) = self.manga_settle_upgrade_wake() {
                    schedule_min(wake);
                }
                // Wake right at the 300ms spinner threshold (and 16ms thereafter) so missing
                // tiles never fail to display a loading spinner when the loop is otherwise quiet.
                if let Some(wake) = self.manga_placeholder_spinner_wake() {
                    schedule_min(wake);
                }
                // Wake once a spent heal-budget window expires so a visible blank tile is never
                // permanently abandoned after transient contention.
                if let Some(wake) = self.manga_heal_budget_wake() {
                    schedule_min(wake);
                }
            }

            // Watchdog: outstanding demand with zero in-flight work must keep waking the pump.
            if self.mode().is_manga() && self.manga_demand_outstanding {
                // Cheap wake-up for a parked loop: nothing is decoding, so this only has to
                // notice a spent video thumbnail's revive window (>= 1s) — not run a frame rate.
                schedule_min(Duration::from_millis(250));
            }

            if let Some(d) = next_repaint {
                repaint_reason = "idle-deadline";
                ctx.request_repaint_after(d);
            } else {
                // Force truly idle behavior even if the integration's default would otherwise
                // keep repainting. Input events still wake the event loop immediately.
                repaint_reason = "idle-parked";
                ctx.request_repaint_after(Duration::from_secs(60 * 60 * 24));
            }
        }

        // Frame log for the transition trace (`RIV_FS_TRACE=1`): the rects this frame was laid
        // out with against the rects the window has.
        #[cfg(target_os = "windows")]
        if crate::windows_env::fs_watch_active() {
            let (inner, outer) = ctx.input(|input| {
                let viewport = input.raw.viewport();
                (
                    viewport.inner_rect.map(|rect| rect.size()),
                    viewport.outer_rect.map(|rect| rect.size()),
                )
            });
            crate::windows_env::fs_trace("frame", || {
                format!(
                    "fullscreen={} masonry={} screen={:?} inner={:?} outer={:?} os={:?}",
                    self.mode().is_fullscreen(),
                    self.mode().is_masonry(),
                    ctx.content_rect().size(),
                    inner,
                    outer,
                    crate::windows_env::window_rect(self.resolved_main_hwnd()).map(|rect| (
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top
                    )),
                )
            });
        }

        // Last thing in the frame: the rectangle this frame asked for. Everything above it had to
        // be drawn first, so the window's new area is covered by the very frame it is placed in.
        self.apply_pending_viewer_rect(ctx);

        // A covered transition (chord hop, DPI change, fullscreen toggle, native maximize/restore,
        // or app placement) advances at the start of the next frame once a frame laid out final
        // at its target is counted here and presented. The count is only incremented when the
        // layout is ready and the live rectangle is at the target, so the reveal waits for two
        // such frames before uncloaking underneath the opaque ghost. Startup, exit and the
        // floating zoom stage own their own cloaks and are never taken over or uncloaked here.
        #[cfg(target_os = "windows")]
        {
            let hwnd = self.resolved_main_hwnd();
            let frame_ready = self.transition_cloak_frame_ready();
            crate::windows_env::note_transition_cloak_frame(hwnd, frame_ready);
        }
        #[cfg(target_os = "windows")]
        self.note_floating_zoom_update_exit();

        // Guarded: a disabled session pays one cached bool load, no locks and no clock reads.
        if let Some(frame_started) = frame_started {
            // Present handoff: everything above had to finish before egui/wgpu could present.
            crate::diag::note_stage("present");
            let backlog = self
                .manga_loader
                .as_ref()
                .map(crate::manga_loader::MangaLoader::backlog)
                .map(|backlog| {
                    (
                        backlog.loads,
                        backlog.decoded,
                        backlog.dimension_results,
                        backlog.dimension_probes,
                    )
                })
                .unwrap_or((0, 0, 0, 0));
            let stats = diag_frame_stats(self, frame_started, repaint_reason, backlog);
            crate::diag::frame(&stats);
        }
    }
}

#[cfg(target_os = "windows")]
fn resize_ghost_active() -> bool {
    crate::windows_env::resize_ghost_active()
}

#[cfg(not(target_os = "windows"))]
fn resize_ghost_active() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn transition_cloak_active() -> bool {
    crate::windows_env::transition_cloak_active()
}

#[cfg(not(target_os = "windows"))]
fn transition_cloak_active() -> bool {
    false
}

impl ImageViewer {
    /// True when manga mode should drain decoded mailbox/loader items at VSync cadence.
    pub(crate) fn manga_should_catchup_uploads(
        &self,
        mailbox_pending: bool,
        pending_decoded: usize,
    ) -> bool {
        self.manga_should_catchup_uploads_with_playback(
            self.manga_strip_focused_video_playing(),
            mailbox_pending,
            pending_decoded,
        )
    }

    /// Video-playback-parameterized catchup predicate used by `app_loop` and tests.
    pub(crate) fn manga_should_catchup_uploads_with_playback(
        &self,
        strip_focused_video_playing: bool,
        mailbox_pending: bool,
        pending_decoded: usize,
    ) -> bool {
        self.mode().is_manga()
            && !strip_focused_video_playing
            && (mailbox_pending || pending_decoded > 0)
    }

    /// True when manga background probes, TTV tracking, or settled deferred mipmap upgrades need
    /// monitor-rate polling.
    pub(crate) fn manga_should_fast_poll_background(
        &self,
        masonry_metadata_preload_running: bool,
        pending_dimensions: usize,
        pending_dimension_probes: usize,
    ) -> bool {
        self.mode().is_manga()
            && (masonry_metadata_preload_running
                || !self.manga_ttv_pending.is_empty()
                || pending_dimensions > 0
                || pending_dimension_probes > 0
                || (self.manga_visible_mipmap_upgrade_pending
                    && !self.manga_strip_focused_video_playing()))
    }

    /// True when solo layout or deferred Long Strip dimension invalidation still needs a flush pass.
    pub(crate) fn manga_pending_layout_flush_needed(&self) -> bool {
        self.pending_media_layout
            || (self.mode().is_manga()
                && !self.mode().is_masonry()
                && self.manga_strip_deferred_dim_min_idx.is_some())
    }

    /// Applies the layout response to `image_changed`, keeping a Strip -> Floating exit's
    /// deferred transition armed across same-item async completion.
    pub(crate) fn apply_image_changed_layout(
        &mut self,
        ctx: &egui::Context,
        window_is_maximized: bool,
    ) {
        if !self.image_changed {
            return;
        }
        if self
            .pending_floating_layout
            .is_some_and(|p| p.from_strip_exit)
        {
            let current_dims = self.media_display_dimensions();
            let dims_changed =
                current_dims.is_some() && current_dims != self.strip_exit_placeholder_dims;
            if dims_changed {
                if let Some(pending) = self.pending_floating_layout {
                    let still_fullscreen_sized = !Self::floating_layout_size_matches_target(
                        self.screen_size,
                        pending.target_inner_size,
                    );
                    if still_fullscreen_sized {
                        if let Some((w, h)) = current_dims {
                            let bounds = pending
                                .fullscreen_bounds
                                .unwrap_or_else(|| self.screen_size.max(egui::vec2(1.0, 1.0)));
                            let fit = self
                                .fit_zoom_for_target_bounds(bounds, egui::vec2(w as f32, h as f32));
                            self.apply_floating_zoom_only(fit);
                        }
                    }
                }
                self.strip_exit_placeholder_dims = current_dims;
                self.pending_media_layout = true;
            }
            self.image_changed = false;
            return;
        }

        self.pending_floating_layout = None;
        self.strip_exit_placeholder_dims = None;
        self.clear_zoom_stage_click_handoff_state();
        // If we're about to enter fullscreen (startup or user toggle), skip applying
        // a floating layout first to avoid a one-frame flash.
        if !self.mode().is_fullscreen() && self.toggle_fullscreen {
            // Fullscreen entry logic will apply the appropriate layout.
            self.image_changed = false;
            return;
        }
        if self.mode_state.force_floating_layout_once() && window_is_maximized {
            self.pending_media_layout = true;
        } else if self.mode_state.force_floating_layout_once() {
            self.apply_floating_layout_for_media_swap(ctx);
            self.mode_state.set_force_floating_layout_once(false);
        } else if self.mode().is_fullscreen() {
            if self.mode_state.titlebar_pending_restore_layout().is_some() {
                // The titlebar strip restore applies its own layout once the target rect lands;
                // never fit the intermediate solo view against the floating-sized window.
                self.image_changed = false;
                return;
            }
            // Fullscreen: keep fullscreen and fit vertically, centered.
            self.apply_fullscreen_layout_for_current_image(ctx);
        } else if window_is_maximized {
            self.apply_maximized_layout_for_current_image(ctx);
        } else {
            // Floating: size exactly to image (fit-to-screen if needed) and center window.
            self.apply_floating_layout_for_media_swap(ctx);
        }
        self.image_changed = false;
    }

    /// Retries the layout once media dimensions arrive (e.g. the first video frame), deferring
    /// while a Strip -> Floating exit's pending placement owns the frame.
    pub(crate) fn apply_pending_media_layout(
        &mut self,
        ctx: &egui::Context,
        window_is_maximized: bool,
    ) {
        if !self.pending_media_layout {
            return;
        }
        if self
            .pending_floating_layout
            .is_some_and(|p| p.from_strip_exit)
        {
            ctx.request_repaint_after(Duration::from_millis(16));
            return;
        }
        if self.media_display_dimensions().is_some() {
            if self.mode_state.force_floating_layout_once() && window_is_maximized {
                ctx.request_repaint_after(Duration::from_millis(16));
            } else if self.mode_state.force_floating_layout_once() {
                self.apply_floating_layout_for_media_swap(ctx);
                self.mode_state.set_force_floating_layout_once(false);
                self.pending_media_layout = false;
            } else if self.mode().is_fullscreen() {
                if self.mode_state.pending_fullscreen_layout() {
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else {
                    self.apply_fullscreen_layout_for_current_image(ctx);
                    self.pending_media_layout = false;
                }
            } else if window_is_maximized {
                self.apply_maximized_layout_for_current_image(ctx);
                self.pending_media_layout = false;
            } else {
                self.apply_floating_layout_for_media_swap(ctx);
                self.pending_media_layout = false;
            }
        }
    }

    /// Arms a Strip -> Floating exit's deferred floating layout, keeping the fullscreen-fit
    /// frame until the window reaches the floating target size.
    pub(crate) fn begin_strip_exit_deferred_floating_layout(
        &mut self,
        ctx: &egui::Context,
        reset_fit: bool,
    ) {
        let snapshot_outer_centre = self
            .floating_transition_snapshot
            .map(|snapshot| snapshot.outer_centre_physical());
        self.begin_deferred_floating_layout(ctx, reset_fit);
        if self.pending_floating_layout.is_none() {
            self.mode_state.set_force_floating_layout_once(false);
            self.pending_media_layout = false;
            return;
        }
        if let Some(centre) = snapshot_outer_centre {
            // Keep the remembered outer centre on the placement the snapshot asked for, so the
            // floating layout applied after a same-item dimension update re-centres there.
            self.floating_window_centre_physical = Some(centre);
        }
        let current_dims = self.media_display_dimensions();
        let fullscreen_bounds = self.screen_size.max(egui::vec2(1.0, 1.0));
        if let Some(pending) = self.pending_floating_layout.as_mut() {
            pending.from_strip_exit = true;
            pending.fullscreen_bounds = Some(fullscreen_bounds);
        }
        self.image_changed = false;
        self.strip_exit_placeholder_dims = current_dims;
        if let Some((w, h)) = current_dims {
            let fit_zoom =
                self.fit_zoom_for_target_bounds(fullscreen_bounds, egui::vec2(w as f32, h as f32));
            self.apply_floating_zoom_only(fit_zoom);
        }
        self.mode_state.set_force_floating_layout_once(false);
        self.pending_media_layout = false;
    }

    /// Loads the visible strip item for a fullscreen exit while preserving the captured floating
    /// snapshot's outer centre when reset fit is used.
    pub(crate) fn load_strip_exit_media_preserving_snapshot(
        &mut self,
        path: &PathBuf,
        reset_floating_fit: bool,
    ) {
        let saved_snapshot_pos = self.floating_transition_snapshot;
        self.load_image(path);
        if reset_floating_fit && self.floating_transition_snapshot.is_none() {
            self.floating_transition_snapshot = saved_snapshot_pos;
        }
    }
}
