//! Focused manga video-tile load lifecycle: start/queue request, failure/stale gates, result
//! poll + apply on the UI thread, plus the tiny `start_async_image_load` wrapper.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn clear_pending_manga_video_load(&mut self) {
        self.pending_manga_video_load = None;
    }

    pub(crate) fn clear_pending_manga_video_load_with_reason(&mut self, reason: &'static str) {
        if let Some(pending) = self.pending_manga_video_load.take() {
            crate::diag::trace_lazy("hover-cancel", || {
                format!(
                    "idx={} req={} elapsed_ms={} reason={reason}",
                    pending.index,
                    pending.request_id,
                    pending.started_at.elapsed().as_millis(),
                )
            });
        }
    }

    /// Drops failed-video memos that aged out or left the window: a re-entered tile retries
    /// instead of failing for the whole session.
    pub(crate) fn prune_manga_video_failed(&mut self, visible: Option<&HashSet<usize>>) {
        if self.manga_video_failed.is_empty() {
            return;
        }
        let now = Instant::now();
        self.manga_video_failed.retain(|&index, failed_at| {
            !Self::manga_video_failure_expired(*failed_at, now)
                && visible.map_or(true, |set| set.contains(&index))
        });
    }

    pub(crate) fn manga_video_failure_expired(failed_at: Instant, now: Instant) -> bool {
        now.saturating_duration_since(failed_at) >= Self::MANGA_VIDEO_FAILED_COOLDOWN
    }

    /// Only start playback on a newly loaded focused player once at least one frame has
    /// been prerolled/uploaded (or an existing surface is already resident on the tile).
    pub(crate) fn should_start_loaded_manga_playback(
        should_start_playback: bool,
        initial_frame_uploaded: bool,
        samples_delivered: u64,
        has_existing_surface: bool,
        is_playing: bool,
    ) -> bool {
        should_start_playback
            && !is_playing
            && (initial_frame_uploaded || samples_delivered > 0 || has_existing_surface)
    }

    /// A refused play must not latch the focus index, or the tile never retries.
    pub(crate) fn manga_video_focus_should_latch(play_refused: bool) -> bool {
        !play_refused
    }

    pub(crate) fn manga_video_load_expired(started_at: Instant, now: Instant) -> bool {
        now.saturating_duration_since(started_at) >= Self::MANGA_VIDEO_LOAD_STALE_AFTER
    }

    pub(crate) fn manga_video_load_pending_for_index(&self, index: usize) -> bool {
        self.pending_manga_video_load
            .as_ref()
            .is_some_and(|pending| {
                pending.index == index
                    && self
                        .image_list
                        .get(index)
                        .is_some_and(|current_path| current_path == &pending.path)
            })
    }

    /// "Stuck" = the loader exhausted retries (`retry_blocked`), is gated by the video probe
    /// backoff (`is_probe_blocked`), or the tile's placeholder has been pending longer than
    /// `MANGA_PLACEHOLDER_STALL_RETRY_MS` (900 ms). Does not check the texture cache; callers do.
    pub(crate) fn manga_placeholder_is_stuck(&self, index: usize) -> bool {
        let Some(loader) = self.manga_loader.as_ref() else {
            return false;
        };
        loader.retry_blocked(index)
            || loader.is_probe_blocked(index)
            || self.manga_should_heal_placeholder_retry(index)
    }

    /// Hover demand on a video tile whose loader gave up: re-open the spent revive budget and clear
    /// the probe backoff (schedules via `accelerate_video_thumbnail_revive`, never probes inline).
    /// A first-frame decode costs seconds of GStreamer work and the probe gate waits up to
    /// `VIDEO_PROBE_ACQUIRE_TIMEOUT` (400 ms), so probing on the frame path froze the window.
    pub(crate) fn manga_hover_accelerate_video_thumbnail(&mut self, index: usize) -> bool {
        if self.mode().is_solo() || self.manga_media_is_unloadable(index) {
            return false;
        }
        let Some(path) = self.image_list.get(index) else {
            return false;
        };
        // Cheap gates first: the frame loop calls this for every hovered tile.
        if !is_supported_video(path.as_path()) {
            return false;
        }
        if self
            .manga_texture_cache
            .contains_for_path(index, path.as_path())
        {
            return false;
        }
        if !self.manga_placeholder_is_stuck(index) {
            return false;
        }

        if let Some(loader) = self.manga_loader.as_mut() {
            loader.accelerate_video_thumbnail_revive(index);
        }
        true
    }

    /// Queue an async focused-video load for `index`/`path`, replacing `pending_manga_video_load` with
    /// a new monotonic `request_id`. Missing GStreamer fails the tile immediately. Output bounds: grid
    /// hover -> tile bounds, strip with wgpu -> `max_video_output_side`, else unbounded source.
    pub(crate) fn start_async_manga_focused_video_load(
        &mut self,
        index: usize,
        path: PathBuf,
        muted: bool,
        initial_volume: f64,
        autoplay: bool,
        seamless_lod_refresh: bool,
    ) {
        if !gstreamer_runtime_available() {
            self.clear_pending_manga_video_load();
            self.remove_manga_video_player(index);
            self.remove_manga_video_texture(index);
            self.manga_video_preview_resume_secs.remove(&index);
            if self.manga_focused_video_index == Some(index) {
                self.manga_focused_video_index = None;
            }
            self.video_playback_unavailable_reason =
                Some(Self::gstreamer_missing_video_error_text().to_string());
            return;
        }

        let request_id = self.next_manga_video_load_request_id;
        self.next_manga_video_load_request_id = self
            .next_manga_video_load_request_id
            .saturating_add(1)
            .max(1);
        let output_bounds = if self.mode().is_masonry() {
            // Grid hover playback is a preview: keep the decode surface at tile size.
            self.masonry_hover_video_output_bounds(index)
        } else if self.wgpu_render_state.is_some() {
            // Native resolution, bounded by what the GPU path can carry; see MAX_VIDEO_GPU_SIDE.
            let max_side = max_video_output_side(self.max_texture_side);
            Some((max_side, max_side))
        } else {
            // Long-strip focused playback stays at source quality.
            None
        };

        self.pending_manga_video_load = Some(PendingMangaFocusedVideoLoad {
            request_id,
            index,
            path: path.clone(),
            started_at: Instant::now(),
        });

        let saved_position = self.manga_video_preview_resume_by_path.get(&path).copied();

        if crate::diag::enabled() {
            let mode_label = match self.mode().layout() {
                crate::viewer_mode::MangaLayoutMode::Masonry => "masonry",
                crate::viewer_mode::MangaLayoutMode::Gallery => "gallery",
                crate::viewer_mode::MangaLayoutMode::LongStrip => "strip",
            };
            let has_thumb_cached = self
                .manga_texture_cache
                .contains_for_path(index, path.as_path());
            let has_live_tex = self.manga_video_textures.contains_key(&index);
            let has_live_gpu = self.manga_video_gpu_surfaces.contains_key(&index);
            let path_for_diag = path.as_path();
            crate::diag::trace_lazy("hover-start", || {
                let ext = path_for_diag
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_else(|| "none".to_string());
                let bytes = std::fs::metadata(path_for_diag)
                    .map(|m| m.len())
                    .unwrap_or(0);
                let bounds_str =
                    output_bounds.map_or_else(|| "none".to_string(), |(w, h)| format!("{w}x{h}"));
                let resume_ms = saved_position.map_or_else(
                    || "none".to_string(),
                    |s| ((s * 1000.0).round() as u64).to_string(),
                );
                format!(
                    "idx={index} req_id={request_id} mode={mode_label} ext={ext} bytes={bytes} output_bounds={bounds_str} saved_resume_ms={resume_ms} muted={muted} has_thumb_cached={has_thumb_cached} has_live_tex={has_live_tex} has_live_gpu={has_live_gpu}"
                )
            });
        }

        let (prefer_hardware_decode, disable_hardware_decode, enable_d3d12_decode) =
            self.effective_video_decoder_preferences();
        let prefer_zero_copy_gpu = self.prefer_zero_copy_gpu();
        let initial_suburi = self
            .manga_video_players
            .get(&index)
            .filter(|_| self.manga_video_player_matches(index))
            .and_then(|player| player.loaded_external_subtitle().map(Path::to_path_buf));
        self.manga_video_load_coordinator
            .submit(MangaFocusedVideoLoadRequest {
                request_id,
                // A seamless LOD refresh migrates the user's pick instead of rediscovering.
                auto_discover_external_subtitle: initial_suburi.is_none() && !seamless_lod_refresh,
                initial_suburi,
                index,
                path,
                muted,
                initial_volume,
                prefer_hardware_decode,
                disable_hardware_decode,
                enable_d3d12_decode,
                prefer_zero_copy_gpu,
                output_bounds,
                autoplay,
                seamless_lod_refresh,
                resume_position_secs: saved_position,
            });
    }

    /// Drain finished focused-video load results; stale (id/index/path mismatch or unfocused) results
    /// count `MangaVideoAsyncStale`/`hover-stale`. Success applies the player and queues its dims in
    /// unlocked Masonry; failure records the memo. Repaints if anything applied.
    pub(crate) fn poll_pending_manga_video_load(&mut self, ctx: &egui::Context) {
        let mut applied_any = false;
        let mut pending_dimension_updates = Vec::new();

        loop {
            let result = match self.manga_video_load_coordinator.try_recv() {
                Ok(result) => result,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.clear_pending_manga_video_load();
                    break;
                }
            };

            let (result_request_id, result_index, result_path, worker_elapsed) = (
                result.request_id,
                result.index,
                &result.path,
                result.worker_elapsed,
            );

            let Some(pending) = self.pending_manga_video_load.as_ref() else {
                // Late result for an expired/cleared load: drop it, but never silently.
                self.perf_metrics.count(Metric::MangaVideoAsyncStale, 1);
                crate::diag::trace_lazy("hover-stale", || {
                    format!(
                        "idx={result_index} req={result_request_id} worker_ms={} reason=no_pending",
                        worker_elapsed.as_millis()
                    )
                });
                continue;
            };

            if result_request_id != pending.request_id
                || result_index != pending.index
                || result_path != &pending.path
            {
                self.perf_metrics.count(Metric::MangaVideoAsyncStale, 1);
                crate::diag::trace_lazy("hover-stale", || {
                    format!(
                        "idx={result_index} req={result_request_id} worker_ms={} reason=mismatch",
                        worker_elapsed.as_millis()
                    )
                });
                continue;
            }

            let Some(pending) = self.pending_manga_video_load.take() else {
                continue;
            };

            let total_elapsed = pending.started_at.elapsed();
            self.perf_metrics
                .record(Metric::MangaVideoAsyncMs, total_elapsed);
            self.perf_metrics
                .record(Metric::MangaVideoAsyncWorkerMs, worker_elapsed);
            self.perf_metrics.record(
                Metric::MangaVideoAsyncQueueMs,
                total_elapsed.saturating_sub(worker_elapsed),
            );

            let still_targeted = self.mode().is_manga()
                && self.manga_focused_video_index == Some(result_index)
                && self
                    .image_list
                    .get(result_index)
                    .is_some_and(|current_path| current_path == result_path);

            if !still_targeted {
                self.perf_metrics.count(Metric::MangaVideoAsyncStale, 1);
                crate::diag::trace_lazy("hover-stale", || {
                    format!(
                        "idx={result_index} req={result_request_id} worker_ms={} reason=not_targeted",
                        worker_elapsed.as_millis()
                    )
                });
                continue;
            }

            match result {
                MangaFocusedVideoLoadResult {
                    index,
                    path,
                    autoplay,
                    seamless_lod_refresh,
                    result: Ok(player),
                    subtitle_warning,
                    ..
                } => {
                    if self.apply_loaded_manga_focused_video_with_timing(
                        ctx,
                        index,
                        path,
                        player,
                        autoplay,
                        seamless_lod_refresh,
                        Some((worker_elapsed, total_elapsed)),
                    ) {
                        pending_dimension_updates.push(index);
                    }
                    if let Some(warning) = subtitle_warning {
                        self.queue_video_notice("Subtitle unavailable", warning);
                    }
                    applied_any = true;
                }
                MangaFocusedVideoLoadResult {
                    index,
                    path,
                    result: Err(err),
                    ..
                } => {
                    self.manga_video_failed.insert(index, Instant::now());
                    self.video_playback_unavailable_reason =
                        Some(format!("Failed to load video: {}", err));
                    eprintln!(
                        "Failed to create video player for manga index {} ({}): {}",
                        index,
                        path.display(),
                        err
                    );

                    if self.manga_focused_video_index == Some(index)
                        && !self.manga_video_players.contains_key(&index)
                    {
                        self.manga_focused_video_index = None;
                    }
                }
            }
        }

        if self.mode().is_masonry()
            && !self.masonry_authoritative_dimension_lock_active()
            && !pending_dimension_updates.is_empty()
        {
            self.masonry_queue_dimension_updates(pending_dimension_updates);
            if !self.masonry_navigation_active_for_heavy_work() {
                let force_flush = !self.masonry_metadata_preload_active;
                self.masonry_flush_pending_dimension_updates(force_flush);
            }
        }

        if applied_any {
            ctx.request_repaint();
        }
    }

    /// Test-facing wrapper for `apply_loaded_manga_focused_video_with_timing` (no timing data).
    #[cfg(test)]
    pub(crate) fn apply_loaded_manga_focused_video(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        path: PathBuf,
        player: VideoPlayer,
        autoplay: bool,
        seamless_lod_refresh: bool,
    ) -> bool {
        self.apply_loaded_manga_focused_video_with_timing(
            ctx,
            index,
            path,
            player,
            autoplay,
            seamless_lod_refresh,
            None,
        )
    }

    /// Apply a completed focused-video load on the UI thread: seamless LOD refresh migrates state
    /// (position, play/pause, mute/volume, tracks), else audio overrides + autoplay; pulls the
    /// prerolled frame while paused (re-checks/seek resume), records preview resume, updates loader
    /// dims unless Masonry's authoritative lock is on, uploads the initial frame. If playback should
    /// start, pauses other players and arms `manga_video_pending_play_after_paint` for the next
    /// frame (`video_visibility.rs`). Returns true when video dims changed for a Masonry flush.
    #[allow(clippy::too_many_arguments)]
    fn apply_loaded_manga_focused_video_with_timing(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        path: PathBuf,
        mut player: VideoPlayer,
        autoplay: bool,
        seamless_lod_refresh: bool,
        timing: Option<(Duration, Duration)>,
    ) -> bool {
        if self.manga_video_players.contains_key(&index) && !self.manga_video_player_matches(index)
        {
            self.remove_manga_video_player(index);
            self.remove_manga_video_texture(index);
        }

        let mut should_start_playback = false;
        let mut synchronized_state = false;
        if seamless_lod_refresh && self.manga_video_player_matches(index) {
            if let Some(current_player) = self.manga_video_players.get_mut(&index) {
                let current_position = current_player.displayed_position();
                let current_was_playing = current_player.is_playing();
                let current_muted = current_player.is_muted();
                let current_volume = current_player.volume();

                if let Some(position) = current_position {
                    let _ = player
                        .seek_to_time_with_mode(position.as_secs_f64(), VideoSeekMode::Accurate);
                }

                should_start_playback = current_was_playing;
                if !current_was_playing && player.is_playing() {
                    player.pause_async();
                }

                player.set_muted(current_muted);
                player.set_volume(current_volume);
                if let Err(err) = migrate_video_track_selection(current_player, &mut player) {
                    tracing::warn!(
                        "failed to carry the track selection onto the reloaded player: {err}"
                    );
                }
                synchronized_state = true;
            }
        }

        if !synchronized_state {
            Self::apply_video_audio_overrides(
                &mut player,
                self.manga_video_user_muted,
                self.manga_video_user_volume,
            );
            should_start_playback = autoplay;
        }

        // Pull the prerolled frame while the player is still paused so `displayed_position()`
        // reflects the prerolled PTS (avoiding a redundant seek when the worker already seeked)
        // and so starting playback cannot overwrite frame 0 before we upload it.
        let mut initial_frame = player.get_frame();

        // Re-check resume position at apply-time to cover races where
        // fullscreen/preview position was recorded after this async load started.
        let resume_position = self.manga_resume_position_for_index(index);
        let seeked_on_apply =
            Self::seek_video_player_to_resume_position(&mut player, resume_position);
        if seeked_on_apply {
            initial_frame = player.get_frame();
        }
        if let Some(position) = player.displayed_position() {
            self.manga_record_video_preview_resume_secs(index, position);
        }

        let mut dimensions_updated = false;
        let dims = player.dimensions();
        if dims.0 > 0 && dims.1 > 0 && !self.masonry_authoritative_dimension_lock_active() {
            if let Some(ref mut loader) = self.manga_loader {
                if loader.update_video_dimensions(index, dims.0, dims.1) {
                    dimensions_updated = true;
                }
            }
        }

        let diag_init_meta = crate::diag::enabled().then(|| {
            initial_frame.as_ref().map(|f| {
                (
                    f.pts,
                    Self::diag_video_pixel_format_label(&f.pixel_format),
                    f.width,
                    f.height,
                )
            })
        });

        let mut initial_frame_uploaded = false;
        let mut initial_uploaded_gpu = false;
        if let Some(frame) = initial_frame {
            let displayed_position = frame.pts;
            let target_side =
                self.manga_target_texture_side_for_dynamic_media(index, MangaMediaType::Video);
            let filter = if self.manga_should_force_triangle_filters() {
                FilterType::Triangle
            } else {
                self.config.downscale_filter.to_image_filter()
            };
            initial_uploaded_gpu =
                self.upload_manga_video_frame(ctx, index, frame, target_side, filter);
            initial_frame_uploaded = true;
            if let Some(position) = displayed_position {
                self.manga_record_video_preview_resume_secs(index, position);
            }
        }

        let has_existing_surface = self.manga_video_textures.contains_key(&index)
            || self.manga_video_gpu_surfaces.contains_key(&index);
        if Self::should_start_loaded_manga_playback(
            should_start_playback,
            initial_frame_uploaded,
            player.samples_delivered(),
            has_existing_surface,
            player.is_playing(),
        ) {
            // Keep the single-playing-video invariant before starting the newly
            // loaded focused player.
            for (&other_idx, other_player) in self.manga_video_players.iter_mut() {
                if other_idx != index && other_player.is_playing() {
                    other_player.pause_async();
                }
            }
            // Defer `play_async()` until the next UI frame (after Frame 0 has been imported,
            // painted, and presented on screen) so GStreamer's live clock cannot advance past
            // early frames during first-frame GPU upload / VSync. Consumed by
            // `manga_update_video_focus` (`video_visibility.rs`).
            self.manga_video_pending_play_after_paint = Some(index);
            ctx.request_repaint();
        } else if self.manga_video_pending_play_after_paint == Some(index) {
            self.manga_video_pending_play_after_paint = None;
        }

        if let Some(init_meta) = diag_init_meta {
            let (worker_ms, total_ms, queue_ms) = match timing {
                Some((worker, total)) => (
                    worker.as_millis(),
                    total.as_millis(),
                    total.saturating_sub(worker).as_millis(),
                ),
                None => (0, 0, 0),
            };
            let init_pts = init_meta.and_then(|(pts, _, _, _)| pts);
            let pending_play = self.manga_video_pending_play_after_paint == Some(index);
            let samples = player.samples_delivered();
            let state_str = {
                use gstreamer::prelude::ElementExt;
                let (_, cur, pend) = player.pipeline().state(gstreamer::ClockTime::ZERO);
                format!("{cur:?}/{pend:?}")
            };
            crate::diag::trace_lazy("hover-arrived", || {
                let (init_pts_str, fmt, frame_dims) = match init_meta {
                    Some((pts, fmt, fw, fh)) => (
                        pts.map_or_else(|| "none".to_string(), |d| d.as_millis().to_string()),
                        fmt,
                        format!("{fw}x{fh}"),
                    ),
                    None => ("none".to_string(), "None", "0x0".to_string()),
                };
                format!(
                    "idx={index} worker_ms={worker_ms} total_ms={total_ms} queue_ms={queue_ms} init_pts_ms={init_pts_str} fmt={fmt} frame_dims={frame_dims} player_dims={}x{} samples={samples} uploaded_gpu={initial_uploaded_gpu} pending_play={pending_play} seeked_on_apply={seeked_on_apply} state={state_str}",
                    dims.0, dims.1
                )
            });
            self.diag_hover_trace = Some((index, Instant::now(), 0, init_pts));
        }

        self.manga_video_player_paths.insert(index, path);
        self.manga_video_players.insert(index, player);
        self.error_message = None;
        self.manga_evict_distant_video_players(index, None);
        dimensions_updated
    }

    pub(crate) fn start_async_image_load(
        &mut self,
        path: PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
    ) {
        self.start_async_image_load_with_view_policy(
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            false,
        );
    }
}
