//! Media open path (`load_media`/`load_image`), solo view-state save, and pending-load cancellation.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Open `path` as any media type without retaining the previous solo frame (alias of `load_media`).
    pub(crate) fn load_image(&mut self, path: &PathBuf) {
        self.load_media_internal(path, false);
    }

    /// Explicit open of `path` (any supported media); supersedes pending loads and clears failure/memo state.
    pub(crate) fn load_media(&mut self, path: &PathBuf) {
        self.load_media_internal(path, false);
    }

    /// Shared open path; in solo, `retain_visible_media_until_ready` keeps the previous frame/player up.
    pub(crate) fn load_media_internal(
        &mut self,
        path: &PathBuf,
        retain_visible_media_until_ready: bool,
    ) {
        // A new explicit load supersedes a deferred Strip -> Floating exit placement by clearing
        // its armed layout/dims snapshot; only that item's own async completion stays on it.
        if self
            .pending_floating_layout
            .is_some_and(|p| p.from_strip_exit)
        {
            self.pending_floating_layout = None;
            self.strip_exit_placeholder_dims = None;
        }
        let load_media_start = Instant::now();
        // An explicit open is the retry the decode-failure memo must allow; always clear it.
        self.clear_solo_decode_failure(path);
        if !retain_visible_media_until_ready {
            let options_mask = self.metadata_options().options_mask();
            // Retaining navigation loads skip this block, keeping the prefetched neighbour's
            // memo/probe and momentum warm. Explicit opens clear them except when the startup
            // prewarm already probed this exact path/options and seeded the memo.
            if !crate::app::startup_prewarm::has_seeded_probe_for(path.as_path(), options_mask) {
                self.solo_dim_memo
                    .borrow_mut()
                    .remove(&(path.clone(), options_mask));
                self.solo_dim_pending
                    .borrow_mut()
                    .remove(&(path.clone(), options_mask));
            }
            self.set_solo_preload_momentum(SoloPreloadMomentum::Neutral);
        }
        self.pending_solo_navigation = None;
        // Supersede any pending Grid/Masonry folder-jump scan.
        self.cancel_pending_folder_navigation();

        if self.mode().is_solo()
            && self.mode().layout() == MangaLayoutMode::Masonry
            && self.has_resident_masonry_runtime_cache()
        {
            self.pause_masonry_metadata_preload();
        } else {
            self.reset_masonry_metadata_preload();
        }
        let is_folder_entry = self.is_folder_navigation_entry_path(path.as_path());
        let retain_solo_media =
            retain_visible_media_until_ready && self.mode().is_solo() && !is_folder_entry;
        if retain_solo_media {
            // Cancel the superseded load but keep the previous frame/video visible until the
            // newest target is ready (retained/deferred flags stay set for the swap).
            self.cancel_pending_media_load_keeping_retained_media();
        } else {
            self.clear_pending_media_load();
        }
        self.pending_video_thumbnail_placeholder = None;
        self.clear_video_playback_unavailable_state();

        self.current_file_size_label = None;
        self.current_file_size_label_path = None;
        self.pending_file_size_probe = None;
        self.pending_file_size_probe_path = None;

        // Stage the native window title (taskbar); path conversion is lossy-UTF-8 safe.
        self.pending_window_title = Some(self.compute_window_title_for_path(path));

        // Preserve the outgoing solo video's resume position (unconditional, like the animation
        // sync below — a session opened straight into Solo must still resume when navigating
        // back). Its last frame (CPU texture or Solo GPU surface) is handed to the strip/grid
        // only when a resident masonry cache or strip-return layout will receive it.
        let outgoing_solo_video_texture = if self.mode().is_solo()
            && (self.video_player.is_some()
                || matches!(self.current_media_type, Some(MediaType::Video)))
        {
            let prev_path = self
                .current_video_path
                .clone()
                .or_else(|| self.current_media_path());
            if prev_path.as_ref().is_some_and(|prev| prev != path) {
                self.sync_solo_video_position_to_manga_resume();
                if self.has_resident_masonry_runtime_cache()
                    || self.mode_state.strip_return_layout().is_some()
                {
                    self.capture_solo_video_texture_for_manga_return()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // Preserve outgoing solo animation's frame + decoded frames the same way, so the
        // tile placeholder resumes where Solo left it even when navigating within Solo.
        if self.mode().is_solo() && self.image.as_ref().is_some_and(|img| img.path != *path) {
            self.sync_solo_anim_position_to_manga_resume();
        }

        // Determine media type up-front so we can decide whether to keep a placeholder frame.
        let media_type = if is_folder_entry {
            Some(MediaType::Image)
        } else {
            get_media_type(path)
        };

        let pending_solo_video_handoff = self.pending_solo_video_handoff.take().filter(|handoff| {
            matches!(media_type, Some(MediaType::Video)) && handoff.path == *path
        });

        let outgoing_video_source_path = self.video_texture_source_path.clone();
        let mut retaining_live_video = false;
        let mut used_mode_switch_placeholder = false;
        let transition_placeholder = self
            .pending_mode_switch_placeholder
            .take()
            .and_then(|placeholder| {
                let matches_target = Some(placeholder.media_type) == media_type;
                if matches_target {
                    used_mode_switch_placeholder = true;
                    Some(placeholder)
                } else {
                    self.cleanup_unused_mode_switch_placeholder(&placeholder);
                    None
                }
            })
            .or_else(|| {
                if retain_solo_media
                    && Self::retain_visible_media_placeholder_for_swap(
                        self.mode().is_fullscreen(),
                        media_type,
                    )
                {
                    retaining_live_video = self.video_player.is_some();
                    self.capture_current_media_placeholder()
                } else {
                    None
                }
            });
        let keep_current_view_until_swap =
            retain_solo_media && (transition_placeholder.is_some() || retaining_live_video);

        self.current_media_type = media_type;
        if !retaining_live_video {
            self.current_video_path =
                matches!(media_type, Some(MediaType::Video)).then(|| path.clone());
        }

        // Clear previous decode state; captured placeholders are restored below so the old frame
        // stays up during navigation. Dropping a TextureHandle frees its GPU texture via egui later.
        // Keep the Solo GPU surface alive while the live video or a GpuVideoSurface placeholder
        // still references it (the placeholder move below needs it present).
        let preserve_solo_gpu = retaining_live_video
            || matches!(
                transition_placeholder.as_ref().map(|p| &p.payload),
                Some(ModeSwitchPlaceholderPayload::GpuVideoSurface { .. })
            );
        if let Some((prev_path, prev_texture, w, h)) = outgoing_solo_video_texture {
            if prev_texture.is_some() || !preserve_solo_gpu {
                self.install_manga_video_texture_for_path(prev_path, prev_texture, w, h);
            }
        }
        let restored_video_source_path = outgoing_video_source_path
            .or_else(|| self.current_video_path.clone())
            .or_else(|| self.current_media_path());
        if retaining_live_video {
            // Keep the previous video playing on its own player and Solo surface until the
            // replacement is ready; only the image placeholder state is cleared.
            if let Some(texture) = self.texture.take() {
                drop(texture);
            }
            self.image_texture_dims = None;
            self.image = None;
            self.retained_media_placeholder_visible = true;
        } else {
            self.stop_fullscreen_video_playback();
            if let Some(texture) = self.video_texture.take() {
                drop(texture);
            }
            self.solo_video_gpu_surface = None;
            self.video_texture_source_path = None;
            self.video_texture_dims = None;
            if !preserve_solo_gpu {
                if let Some(ref rs) = self.wgpu_render_state {
                    crate::wgpu_shaders::remove_gpu_video_surface(
                        rs,
                        crate::wgpu_shaders::VideoSurfaceKey::Solo,
                    );
                }
            }
            if let Some(texture) = self.texture.take() {
                drop(texture);
            }
            self.image_texture_dims = None;
            self.image = None;
            self.retained_media_placeholder_visible = transition_placeholder.is_some();

            if let Some(placeholder) = transition_placeholder {
                match placeholder.payload {
                    ModeSwitchPlaceholderPayload::Texture(texture) => {
                        match placeholder.media_type {
                            MediaType::Image => {
                                self.texture = Some(texture);
                                self.image_texture_dims = Some(placeholder.dims);
                            }
                            MediaType::Video => {
                                self.video_texture = Some(texture);
                                self.video_texture_source_path = restored_video_source_path.clone();
                                self.video_texture_dims = Some(placeholder.dims);
                            }
                        }
                    }
                    ModeSwitchPlaceholderPayload::GpuVideoSurface {
                        kind: surface_kind,
                        key: src_key,
                    } => {
                        let moved = if src_key == crate::wgpu_shaders::VideoSurfaceKey::Solo {
                            true
                        } else if let Some(ref rs) = self.wgpu_render_state {
                            crate::wgpu_shaders::move_gpu_video_surface(
                                rs,
                                surface_kind,
                                src_key,
                                crate::wgpu_shaders::VideoSurfaceKey::Solo,
                            )
                        } else {
                            true
                        };
                        if moved {
                            self.solo_video_gpu_surface =
                                Some((surface_kind, placeholder.dims.0, placeholder.dims.1));
                            self.video_texture_source_path = restored_video_source_path.clone();
                            self.video_texture_dims = Some(placeholder.dims);
                        } else {
                            self.retained_media_placeholder_visible = false;
                        }
                    }
                }
            }
        }

        // Drop any in-flight fullscreen animation stream/upgrade and its resume gate.
        self.reset_fullscreen_anim_stream_state();

        // Reset GIF playback state for new media
        self.gif_paused = false;
        self.gif_seeking = false;
        self.gif_seek_preview_frame = None;

        if keep_current_view_until_swap {
            self.freeze_current_media_view();
            self.defer_media_view_reset = true;
            // The visible placeholder is already laid out: a layout pending for a superseded
            // target must not run for it while the new target loads.
            self.image_changed = false;
        } else {
            self.reset_media_view_for_swap();
            self.defer_media_view_reset = false;

            // Mode-switch placeholder needs a layout pass; navigation placeholders are already laid out.
            if used_mode_switch_placeholder {
                self.image_changed = true;
            }
        }
        self.error_message = None;

        let defer_directory_work_for_fast_startup = self.defer_directory_work_for_fast_startup();
        if !defer_directory_work_for_fast_startup {
            self.start_async_file_size_probe(path.clone());
        }

        // Reuse cached directory listing when the parent folder is unchanged.
        let index_stats_before = self.media_directory_index.stats();
        let index_lookup_start = Instant::now();

        self.pending_media_directory_scan = None;
        self.pending_media_directory_target = None;
        self.pending_media_directory_scan_kind = None;
        self.pending_media_directory_started_at = None;

        if let Some(files) = self.media_directory_index.try_cached_media_for_path(path) {
            self.set_image_list(files);
        } else {
            // Keep the open file visible while the directory list resolves in the background.
            // The scan always starts immediately (even during Floating fast startup) and the
            // UI polls while it is pending, so next/previous is never blocked on this fallback.
            self.set_image_list(vec![path.clone()]);
            let _ =
                self.begin_media_directory_scan(path, PendingMediaDirectoryScanKind::InitialLoad);
        }

        if self.image_list.is_empty() {
            self.set_image_list(vec![path.clone()]);
        }

        self.perf_metrics
            .record(Metric::MediaIndexLookupMs, index_lookup_start.elapsed());
        let index_stats_after = self.media_directory_index.stats();
        if index_stats_after.hits > index_stats_before.hits {
            self.perf_metrics.count(
                Metric::MediaIndexHits,
                index_stats_after.hits - index_stats_before.hits,
            );
        }
        if index_stats_after.misses > index_stats_before.misses {
            self.perf_metrics.count(
                Metric::MediaIndexMisses,
                index_stats_after.misses - index_stats_before.misses,
            );
        }
        self.set_current_index_clamped(
            self.image_list
                .iter()
                .position(|candidate| candidate == path)
                .unwrap_or(0),
        );
        // `set_image_list` clears the RAM dimension memo when the list changes, which
        // drops the startup prewarm probe seeded in `init_viewer`; re-seed it here so the
        // target texture side lookup below stays a memo hit (no UI-thread header probe).
        let _ = crate::app::startup_prewarm::seed_dim_memo_from_prewarm(self, path);

        match media_type {
            Some(MediaType::Video) => {
                if !gstreamer_runtime_available() {
                    self.gstreamer_initialized = false;
                    self.discard_retained_solo_media_on_failure();
                    self.set_video_playback_unavailable_for_path(
                        path,
                        Self::gstreamer_missing_video_error_text().to_string(),
                    );
                    self.show_video_controls = false;
                    self.image_changed = true;
                    self.pending_media_layout = false;
                    self.perf_metrics
                        .record(Metric::LoadMediaPrepareMs, load_media_start.elapsed());
                    return;
                }

                // Write-only flag (no readers); GStreamer itself initializes lazily in `VideoPlayer`.
                self.gstreamer_initialized = true;

                if let Some(mut handoff) = pending_solo_video_handoff {
                    if handoff.should_resume_playing && !handoff.player.is_playing() {
                        handoff.player.play_async();
                    }

                    let dims = handoff.player.dimensions();
                    if dims.0 > 0 && dims.1 > 0 {
                        store_cached_dimensions(path, CachedMediaKind::Video, dims.0, dims.1);
                    }

                    let needs_full_res_upgrade = handoff.needs_full_res_upgrade;
                    if needs_full_res_upgrade {
                        if let Some(pos) =
                            Self::latest_video_position_from_player(&mut handoff.player)
                        {
                            let secs = pos.as_secs_f64();
                            if secs.is_finite() && secs >= 0.0 {
                                self.manga_video_preview_resume_by_path
                                    .insert(path.clone(), secs);
                            }
                        }
                    }

                    self.video_player = Some(handoff.player);
                    self.last_video_frame = None;
                    self.solo_video_frame_pts = None;
                    self.current_video_path = Some(path.clone());
                    self.error_message = None;
                    self.clear_video_playback_unavailable_state();

                    if self.defer_media_view_reset {
                        self.pending_media_layout = false;
                    } else {
                        self.retained_media_placeholder_visible = false;
                        self.image_changed = true;
                        self.pending_media_layout = true;
                    }

                    if needs_full_res_upgrade {
                        self.start_async_video_load_for_upgrade(path.clone());
                    }
                } else {
                    self.start_async_video_load(path.clone());
                }
            }
            Some(MediaType::Image) => {
                if is_folder_entry {
                    self.consume_deferred_media_view_reset();
                    self.drop_retained_media_placeholder();
                    self.image = Some(Self::build_folder_placeholder_image(
                        path.clone(),
                        Self::is_up_navigation_entry_path(path.as_path()),
                    ));
                    self.texture = None;
                    self.image_texture_dims = Some((512, 512));
                    self.show_video_controls = false;
                    self.error_message = None;
                    self.image_changed = true;
                    self.pending_media_layout = false;
                    self.perf_metrics
                        .record(Metric::LoadMediaPrepareMs, load_media_start.elapsed());
                    return;
                }

                // Load as image with the configured filters. Streamable animations (WebP, plus
                // GIF/APNG under the full-decode budget) decode frame 1 here; the rest stream in
                // from a background worker.
                let downscale_filter = self.config.downscale_filter.to_image_filter();
                let gif_filter = self.config.gif_resize_filter.to_image_filter();
                let target_lod_side =
                    self.solo_target_texture_side_for_path(path, MediaType::Image, true);
                let max_tex =
                    Self::solo_image_load_texture_side(target_lod_side, self.max_texture_side);

                // Strip->Solo animation handoff first: the focused strip animation's frames and
                // live stream move over untouched, so Solo resumes at the parked frame without
                // a re-decode pause.
                if self.try_install_solo_anim_handoff(path, max_tex, false) {
                    crate::app::startup_prewarm::discard();
                    self.schedule_solo_probe_window(path, media_type);
                    self.perf_metrics
                        .record(Metric::LoadMediaPrepareMs, load_media_start.elapsed());
                    return;
                }

                if self.try_load_image_from_decoded_cache(path, max_tex, gif_filter, false) {
                    crate::app::startup_prewarm::discard();
                    self.schedule_solo_probe_window(path, media_type);
                    self.perf_metrics
                        .record(Metric::LoadMediaPrepareMs, load_media_start.elapsed());
                    return;
                }

                if !self.mode().is_fullscreen() && !keep_current_view_until_swap {
                    self.pending_media_layout = true;
                }
                self.start_image_load_or_adopt_prewarm(path, max_tex, downscale_filter, gif_filter);
            }
            None => {
                self.discard_retained_solo_media_on_failure();
                self.error_message = Some(format!("Unsupported file format: {:?}", path));
            }
        }

        if media_type.is_some() && !is_folder_entry {
            // Start neighbour lookback/lookfront probing as soon as the target is chosen, even
            // while this file is still decoding, so repeated next/previous presses stay instant.
            self.schedule_solo_probe_window(path, media_type);
        }

        self.perf_metrics
            .record(Metric::LoadMediaPrepareMs, load_media_start.elapsed());
    }

    /// The camera the current solo-media view is showing right now.
    pub(crate) fn current_fullscreen_view_state(&self) -> FullscreenViewState {
        FullscreenViewState {
            zoom: self.zoom,
            zoom_target: self.zoom_target,
            offset: self.offset,
            precise_rotation_degrees: self.precise_rotation_degrees,
            precise_rotation_target_degrees: self.precise_rotation_target_degrees,
            rotation_steps: self.current_rotation_steps,
            flip_horizontal: self.flip_horizontal,
            flip_vertical: self.flip_vertical,
        }
    }

    /// Persist the solo fullscreen camera for the current image when the config allows.
    pub(crate) fn save_current_fullscreen_view_state(&mut self) {
        // The state is the solo camera: saving it from the strip or the grid stored a zoom and a
        // pan that belonged to no image on screen, and restoring it later moved their camera.
        if !self.mode().is_fullscreen()
            || !self.mode().is_solo()
            || !self.config.fullscreen_remember_view_state_in_ram
        {
            return;
        }

        // A retained placeholder, or a pending load with nothing rendered, means
        // `image_list[current_index]` already names the incoming file while the camera still
        // belongs to the previous media or a pre-layout default; saving would poison that file.
        if self.retained_media_placeholder_visible
            || (self.pending_media_load.is_some()
                && self.image.is_none()
                && self.video_player.is_none())
        {
            return;
        }

        let Some(path) = self.image_list.get(self.current_index).cloned() else {
            return;
        };

        let state = self.current_fullscreen_view_state();
        self.fullscreen_view_states.insert(path, state);
    }

    /// Full reset (unlike `cancel_pending_media_load_keeping_retained_media`): pending/prewarm/staged/retained.
    pub(crate) fn clear_pending_media_load(&mut self) {
        self.pending_media_load = None;
        self.startup_prewarm_rx = None;
        self.clear_staged_solo_video_upgrade();
        self.retained_media_placeholder_visible = false;
        self.defer_media_view_reset = false;
    }

    /// Cancels an in-flight media request (and any staged video upgrade) while leaving the
    /// previous image/video visible so a quick next/previous press keeps it on screen.
    pub(crate) fn cancel_pending_media_load_keeping_retained_media(&mut self) {
        self.pending_media_load = None;
        self.startup_prewarm_rx = None;
        self.pending_solo_video_upgrade_request_id = None;
        self.clear_staged_solo_video_upgrade();
    }
}
