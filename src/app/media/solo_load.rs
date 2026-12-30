//! Async image/video loads and the solo HQ video-upgrade handoff.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Start HQ when LQ is within this lead (seconds) of HQ's parked target (`lead_remaining <=`).
const SOLO_UPGRADE_STARTUP_LEAD_SECS: f64 = 0.045;

/// LQ this far past HQ's parked target (seconds) means decode ate the lead; re-seek HQ.
const SOLO_UPGRADE_FAR_BEHIND_SECS: f64 = 0.45;

/// Re-seek budget: past this many re-dispatches, stay on LQ.
const SOLO_UPGRADE_MAX_RESEEKS: u8 = 3;

/// Max HQ/LQ PTS difference (seconds) that still counts as the same picture while paused.
const SOLO_UPGRADE_PAUSED_MATCH_SECS: f64 = 0.08;

/// Normal-swap HQ/LQ drift tolerance (seconds); 2 re-seeks or 1.2 s warming bypass the drift check.
const SOLO_UPGRADE_MAX_DRIFT_SECS: f64 = 0.18;

/// If staged HQ delivers no live frame this long after `play_async`, discard it and stay on LQ.
const SOLO_UPGRADE_LIVE_START_TIMEOUT: Duration = Duration::from_millis(3500);

/// Whether a loop-start park has waited out: missing playhead/length gives 600 ms, a known
/// duration gives `duration + 1.5s` clamped to 3..=8 s.
fn solo_upgrade_wrap_wait_expired(
    staged_at: Instant,
    lq_pts: Option<Duration>,
    duration: Option<Duration>,
) -> bool {
    let (Some(_), Some(duration)) = (lq_pts, duration) else {
        // A just-staged pipeline may not report a playhead yet: give it a moment, never forever.
        return staged_at.elapsed() >= Duration::from_millis(600);
    };
    let wait = (duration + Duration::from_millis(1500))
        .clamp(Duration::from_secs(3), Duration::from_secs(8));
    staged_at.elapsed() >= wait
}

impl ImageViewer {
    pub(crate) fn start_async_image_load_with_view_policy(
        &mut self,
        path: PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        preserve_view_on_complete: bool,
    ) {
        self.start_async_image_load_internal(
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            preserve_view_on_complete,
            true,
        );
    }

    /// Silent background zoom-LOD refresh of the displayed image; never paints the loading overlay.
    pub(crate) fn start_async_image_lod_refresh(
        &mut self,
        path: PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        preserve_view_on_complete: bool,
    ) {
        self.start_async_image_load_internal(
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            preserve_view_on_complete,
            false,
        );
    }

    fn start_async_image_load_internal(
        &mut self,
        path: PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        preserve_view_on_complete: bool,
        show_loading_overlay: bool,
    ) {
        let request_id = self.next_media_load_request_id;
        self.next_media_load_request_id = self.next_media_load_request_id.saturating_add(1).max(1);

        self.pending_media_load = Some(PendingMediaLoad {
            request_id,
            path: path.clone(),
            kind: PendingMediaLoadKind::Image,
            max_texture_side: Some(max_texture_side),
            preserve_view_on_complete,
            started_at: Instant::now(),
            show_loading_overlay,
        });

        self.media_load_coordinator.submit(MediaLoadRequest::Image {
            request_id,
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            metadata_options: self.metadata_options(),
        });
    }

    pub(crate) fn live_video_output_bounds_for_solo(&self) -> Option<(u32, u32)> {
        let viewport = self.solo_viewport_size_for_lod();
        let max_side = self.max_texture_side.max(1);
        let width = (viewport.x.ceil() as u32).clamp(1, max_side);
        let height = (viewport.y.ceil() as u32).clamp(1, max_side);
        Some((width, height))
    }

    pub(crate) fn async_video_output_bounds_for_solo(&self) -> Option<(u32, u32)> {
        let max_side = self.max_texture_side.max(1);

        // The display the window is on, never the primary: decode output larger than the screen
        // it is shown on is wasted texture memory, smaller is a blurry first frame.
        #[cfg(target_os = "windows")]
        if let Some(display) = self.current_display_from_window_rect() {
            let width = (display.monitor.width() as u32).clamp(1, max_side);
            let height = (display.monitor.height() as u32).clamp(1, max_side);
            return Some((width, height));
        }

        self.live_video_output_bounds_for_solo()
    }

    /// Keep on-screen size across an HQ dims change: zoom *= sqrt((old_w/new_w)*(old_h/new_h)), clamped.
    pub(crate) fn rescale_zoom_for_video_dimension_upgrade(
        &mut self,
        old_dims: (u32, u32),
        new_dims: (u32, u32),
    ) {
        if old_dims == new_dims
            || old_dims.0 == 0
            || old_dims.1 == 0
            || new_dims.0 == 0
            || new_dims.1 == 0
        {
            return;
        }
        let ratio_w = old_dims.0 as f32 / new_dims.0 as f32;
        let ratio_h = old_dims.1 as f32 / new_dims.1 as f32;
        let ratio = (ratio_w * ratio_h).sqrt();
        if ratio.is_finite() && ratio > 0.0 && (ratio - 1.0).abs() > 0.001 {
            self.zoom = self.clamp_zoom(self.zoom * ratio);
            self.zoom_target = self.clamp_zoom(self.zoom_target * ratio);
        }
    }

    pub(crate) fn start_async_video_load(&mut self, path: PathBuf) {
        self.start_async_video_load_internal(path, false);
    }

    /// Muted deferred-play HQ decode to hot-upgrade a tile-scaled solo video; LQ keeps audio and motion.
    pub(crate) fn start_async_video_load_for_upgrade(&mut self, path: PathBuf) {
        self.start_async_video_load_internal(path, true);
    }

    fn start_async_video_load_internal(&mut self, path: PathBuf, is_upgrade: bool) {
        if !gstreamer_runtime_available() {
            if is_upgrade {
                self.clear_staged_solo_video_upgrade();
                return;
            }
            self.pending_media_load = None;
            self.pending_solo_video_upgrade_request_id = None;
            self.discard_retained_solo_media_on_failure();
            self.set_video_playback_unavailable_for_path(
                &path,
                Self::gstreamer_missing_video_error_text().to_string(),
            );
            return;
        }

        // Newer request supersedes any staged player and cancels the old worker's sync; late results go stale.
        if is_upgrade {
            self.cancel_staged_solo_video_upgrade();
        } else {
            self.clear_staged_solo_video_upgrade();
        }

        let request_id = self.next_media_load_request_id;
        self.next_media_load_request_id = self.next_media_load_request_id.saturating_add(1).max(1);

        if is_upgrade {
            self.pending_solo_video_upgrade_request_id = Some(request_id);
        }

        let (muted, initial_volume) = if is_upgrade {
            // HQ decodes silently: LQ keeps the audio until the swap hands it over.
            let volume = self
                .video_player
                .as_ref()
                .map_or(self.config.video_default_volume, |player| player.volume());
            (true, volume)
        } else {
            let muted = if self.config.video_muted_remember {
                self.config.state_muted
            } else {
                self.config.video_muted_by_default
            };
            let initial_volume = if self.config.video_volume_remember {
                self.config.state_volume
            } else {
                self.config.video_default_volume
            };
            (muted, initial_volume)
        };
        let (prefer_hardware_decode, disable_hardware_decode, enable_d3d12_decode) =
            self.effective_video_decoder_preferences();
        let prefer_zero_copy_gpu = self.prefer_zero_copy_gpu();
        // With wgpu active, cap at the largest surface the GPU path can carry so normal videos
        // decode at native resolution via NV12 without CPU videoscale/videoconvert; the shader
        // scales to the window. Anything past that bound takes the scaled path instead, because
        // the zero-copy converter delivers no frames at all for a 4096x6216 stream.
        let output_bounds = if self.wgpu_render_state.is_some() {
            let max_side = max_video_output_side(self.max_texture_side);
            Some((max_side, max_side))
        } else {
            self.async_video_output_bounds_for_solo()
        };

        self.pending_media_load = Some(PendingMediaLoad {
            request_id,
            path: path.clone(),
            kind: PendingMediaLoadKind::Video,
            max_texture_side: output_bounds.map(|(width, height)| width.max(height)),
            preserve_view_on_complete: is_upgrade,
            started_at: Instant::now(),
            show_loading_overlay: !is_upgrade,
        });

        let saved_position = self.manga_video_preview_resume_by_path.get(&path).copied();

        // Drop a pending first-frame thumbnail: a mode-switch placeholder must keep its
        // seamless frame, and a resume/upgrade load must not paint frame 0 over the live video.
        if is_upgrade || saved_position.is_some() || self.pending_mode_switch_placeholder.is_some()
        {
            self.pending_video_thumbnail_placeholder = None;
        }

        // The worker reads its lead seek from this live playhead sync (updated every frame), so
        // HQ lands ahead of LQ even though building a pipeline takes seconds.
        let upgrade_sync = is_upgrade.then(|| {
            let (position, playing) = self.video_player.as_ref().map_or((None, false), |player| {
                (player.displayed_position(), player.is_playing())
            });
            Arc::new(SoloVideoUpgradeSync::new(position, playing))
        });
        self.pending_solo_video_upgrade_sync = upgrade_sync.clone();

        let initial_suburi = self
            .video_player
            .as_ref()
            .filter(|_| self.current_video_path.as_deref() == Some(path.as_path()))
            .and_then(|player| player.loaded_external_subtitle().map(Path::to_path_buf));
        // Only a fresh open discovers subtitles: a reload/upgrade keeps the user's pick.
        let auto_discover_external_subtitle = !is_upgrade && initial_suburi.is_none();

        self.media_load_coordinator.submit(MediaLoadRequest::Video {
            request_id,
            path,
            muted,
            initial_volume,
            prefer_hardware_decode,
            disable_hardware_decode,
            enable_d3d12_decode,
            prefer_zero_copy_gpu,
            output_bounds,
            resume_position_secs: saved_position,
            defer_play: is_upgrade,
            upgrade_sync,
            video_loop: self.config.video_loop,
            // A reload/upgrade of the same file keeps the sidecar the live player already has.
            initial_suburi,
            auto_discover_external_subtitle,
        });
    }

    /// Adopt the startup prewarm decode only when path and texture side match exactly;
    /// rejected/absent prewarm drops it and falls back to the normal worker request.
    pub(crate) fn start_image_load_or_adopt_prewarm(
        &mut self,
        path: &PathBuf,
        max_texture_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
    ) {
        match crate::app::startup_prewarm::adopt_for_load(path, max_texture_side) {
            PrewarmAdoption::Adopted(rx) => {
                let request_id = self.next_media_load_request_id;
                self.next_media_load_request_id =
                    self.next_media_load_request_id.saturating_add(1).max(1);
                self.pending_media_load = Some(PendingMediaLoad {
                    request_id,
                    path: path.clone(),
                    kind: PendingMediaLoadKind::Image,
                    max_texture_side: Some(max_texture_side),
                    preserve_view_on_complete: false,
                    started_at: Instant::now(),
                    show_loading_overlay: true,
                });
                self.startup_prewarm_rx = Some(StartupPrewarmReceiver { request_id, rx });
            }
            PrewarmAdoption::Rejected | PrewarmAdoption::Absent => {
                self.start_async_image_load(
                    path.clone(),
                    max_texture_side,
                    downscale_filter,
                    gif_filter,
                );
            }
        }
    }

    /// Install a completed decode (worker or startup-prewarm result). Returns `true` when a
    /// streaming animation was started and the caller must `continue` the poll loop.
    fn install_pending_image_result(
        &mut self,
        preserve_view_on_complete: bool,
        path: PathBuf,
        result: Result<AsyncImageLoad, String>,
    ) -> bool {
        match result {
            Ok(loaded) => {
                // A completed still frame keeps the already-bound texture and frozen view until
                // `update_texture` uploads the new frame (`texture_frame = usize::MAX` forces it
                // below). This covers retained placeholders and zoom LOD refreshes, and lets a
                // Next/Prev pressed before `update_texture` capture the visible placeholder
                // instead of dropping the view to background for a frame.
                let keep_placeholder_until_texture_upload = self.texture.is_some()
                    && self.anim_resume_pending.is_none()
                    && loaded.stream_kind.is_none();
                if !preserve_view_on_complete && !keep_placeholder_until_texture_upload {
                    self.consume_deferred_media_view_reset();
                }
                self.clear_retained_solo_video_for_image_swap();
                if !keep_placeholder_until_texture_upload {
                    self.retained_media_placeholder_visible = false;
                }
                // Store post-orientation display dims in the RAM dimension memo only: the
                // metadata cache stores raw frame size + orientation (a later header probe fills it).

                self.cache_loaded_image_first_frame(
                    &path,
                    loaded.max_texture_side,
                    &loaded.image,
                    loaded.stream_kind,
                );
                self.clear_solo_decode_failure(&path);
                self.solo_dim_memo_store(
                    &path,
                    self.metadata_options().options_mask(),
                    loaded.image.display_dimensions(),
                );
                // Resume where the strip placeholder/previous Solo view was parked, like the
                // video handoff: streamed animations apply it once the stream reaches the frame;
                // complete/windowed loads apply it immediately. The retained placeholder stays up
                // until then — clearing it up front flashed frame 0 while the stream caught up.
                let resume_frame = self.manga_anim_resume_by_path.get(&path).copied();
                self.image = Some(loaded.image);
                self.image_changed =
                    Self::solo_image_load_completion_should_apply_layout(preserve_view_on_complete);
                if !preserve_view_on_complete {
                    self.pending_media_layout = false;
                }
                self.error_message = None;
                self.clear_video_playback_unavailable_state();
                self.schedule_solo_probe_window(&path, Some(MediaType::Image));

                if loaded.stream_kind.is_some() {
                    if let Some(rx) = LoadedImage::start_streaming_animation_with_options(
                        &path,
                        Some(loaded.max_texture_side),
                        loaded.gif_filter,
                        &self.metadata_options(),
                        1,
                    ) {
                        self.anim_stream_rx = Some(rx);
                        self.anim_stream_path = Some(path);
                        self.anim_stream_done = false;
                        self.anim_seekbar_total_frames = Some(
                            self.image
                                .as_ref()
                                .map(|image| image.frame_count())
                                .unwrap_or(1),
                        );
                        if resume_frame.is_some_and(|frame| frame > 0) {
                            self.anim_resume_pending = resume_frame;
                            self.retained_media_placeholder_visible = true;
                            self.texture_frame = usize::MAX;
                        } else {
                            self.clear_current_image_texture_upload();
                        }
                        return true;
                    }
                }
                if keep_placeholder_until_texture_upload {
                    // Force `update_texture` to upload the completed frame even though
                    // the previous placeholder texture is still bound.
                    self.texture_frame = usize::MAX;
                } else {
                    self.clear_current_image_texture_upload();
                }
                if loaded.stream_kind.is_none() {
                    if let (Some(frame), Some(img)) = (resume_frame, self.image.as_mut()) {
                        img.set_frame(frame);
                    }
                }
            }
            Err(err) => {
                // Remember the failure: zoom/pan ticks must not resubmit this file.
                self.memoize_solo_decode_failure(&path);
                self.discard_retained_solo_media_on_failure();
                self.error_message = Some(err);
            }
        }
        false
    }

    pub(crate) fn poll_pending_media_load(&mut self, ctx: &egui::Context) {
        let mut applied_any = false;

        loop {
            // Drain the startup-prewarm channel when it belongs to the pending image request and
            // feed it through the same install path as a worker result.
            let prewarm_matches_pending = self
                .startup_prewarm_rx
                .as_ref()
                .zip(self.pending_media_load.as_ref())
                .is_some_and(|(prewarm, pending)| {
                    prewarm.request_id == pending.request_id
                        && pending.kind == PendingMediaLoadKind::Image
                });
            if self.startup_prewarm_rx.is_some() && !prewarm_matches_pending {
                self.startup_prewarm_rx = None;
            }
            if prewarm_matches_pending {
                let polled = self
                    .startup_prewarm_rx
                    .as_ref()
                    .map(|prewarm| prewarm.rx.try_recv());
                match polled {
                    Some(Ok(outcome)) => {
                        let Some(prewarm) = self.startup_prewarm_rx.take() else {
                            continue;
                        };
                        let Some(pending) = self.pending_media_load.take() else {
                            continue;
                        };
                        if prewarm.request_id != pending.request_id {
                            continue;
                        }
                        let worker_elapsed = outcome.worker_elapsed;
                        let total_elapsed = outcome.started_at.elapsed();
                        self.perf_metrics
                            .record(Metric::LoadMediaAsyncMs, total_elapsed);
                        self.perf_metrics
                            .record(Metric::LoadMediaAsyncWorkerMs, worker_elapsed);
                        self.perf_metrics.record(
                            Metric::LoadMediaAsyncQueueMs,
                            total_elapsed.saturating_sub(worker_elapsed),
                        );
                        let max_texture_side =
                            pending.max_texture_side.unwrap_or(outcome.target_side_used);
                        let gif_filter = self.config.gif_resize_filter.to_image_filter();
                        let result = outcome.result.map(|(image, stream_kind)| AsyncImageLoad {
                            image,
                            stream_kind,
                            max_texture_side,
                            gif_filter,
                        });
                        if self.install_pending_image_result(
                            pending.preserve_view_on_complete,
                            pending.path,
                            result,
                        ) {
                            continue;
                        }
                        applied_any = true;
                        continue;
                    }
                    Some(Err(crossbeam_channel::TryRecvError::Empty)) => {}
                    Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => {
                        // The prewarm thread vanished without a result: restart the same
                        // request on the normal async worker path.
                        self.startup_prewarm_rx = None;
                        if let Some(pending) = self.pending_media_load.take() {
                            let path = pending.path;
                            let max_texture_side =
                                pending.max_texture_side.unwrap_or(self.max_texture_side);
                            let downscale_filter = self.config.downscale_filter.to_image_filter();
                            let gif_filter = self.config.gif_resize_filter.to_image_filter();
                            if !pending.preserve_view_on_complete {
                                self.start_async_image_load(
                                    path,
                                    max_texture_side,
                                    downscale_filter,
                                    gif_filter,
                                );
                            }
                        }
                        continue;
                    }
                    None => {}
                }
            }

            let result = match self.media_load_coordinator.try_recv() {
                Ok(result) => result,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.discard_retained_solo_media_on_failure();
                    self.clear_pending_media_load();
                    break;
                }
            };

            let (result_request_id, result_path, worker_elapsed) = match &result {
                MediaLoadResult::Image {
                    request_id,
                    path,
                    worker_elapsed,
                    ..
                } => (*request_id, path, *worker_elapsed),
                MediaLoadResult::Video {
                    request_id,
                    path,
                    worker_elapsed,
                    ..
                } => (*request_id, path, *worker_elapsed),
            };

            let Some(pending) = self.pending_media_load.as_ref() else {
                continue;
            };

            if result_request_id != pending.request_id || result_path != &pending.path {
                self.perf_metrics.count(Metric::LoadMediaAsyncStale, 1);
                continue;
            }

            let Some(pending) = self.pending_media_load.take() else {
                continue;
            };
            let total_elapsed = pending.started_at.elapsed();
            self.perf_metrics
                .record(Metric::LoadMediaAsyncMs, total_elapsed);
            self.perf_metrics
                .record(Metric::LoadMediaAsyncWorkerMs, worker_elapsed);
            self.perf_metrics.record(
                Metric::LoadMediaAsyncQueueMs,
                total_elapsed.saturating_sub(worker_elapsed),
            );

            match result {
                MediaLoadResult::Image { path, result, .. } => {
                    if self.install_pending_image_result(
                        pending.preserve_view_on_complete,
                        path,
                        result,
                    ) {
                        continue;
                    }
                }
                MediaLoadResult::Video {
                    path,
                    result,
                    upgrade_meta,
                    subtitle_warning,
                    ..
                } => {
                    // A deferred upgrade (the only video load with preserve_view_on_complete) may
                    // stage only into its own live solo view; otherwise drop it rather than install
                    // a paused, muted HQ player.
                    let is_upgrade_load = pending.preserve_view_on_complete;
                    let is_silent_upgrade =
                        self.pending_solo_video_upgrade_request_id == Some(result_request_id);
                    if is_upgrade_load {
                        self.pending_solo_video_upgrade_request_id = None;

                        if !is_silent_upgrade
                            || !self.mode().is_solo()
                            || self.current_video_path.as_ref() != Some(&path)
                            || self.video_player.is_none()
                        {
                            self.perf_metrics.count(Metric::LoadMediaAsyncStale, 1);
                            self.clear_staged_solo_video_upgrade();
                            continue;
                        }

                        match result {
                            Ok(player) => {
                                // `staged_at` is the request start (`pending.started_at`), so park timeouts include build time.
                                self.stage_solo_video_upgrade(
                                    ctx,
                                    result_request_id,
                                    path,
                                    player,
                                    upgrade_meta,
                                    pending.started_at,
                                );
                                applied_any = true;
                            }
                            Err(err) => {
                                crate::diag::trace(
                                    "solo-upgrade",
                                    &format!("prep failed staying on LQ: {err}"),
                                );
                                self.clear_staged_solo_video_upgrade();
                            }
                        }
                        continue;
                    }

                    match result {
                        Ok(mut player) => {
                            // Path-keyed Solo resume overrides index-keyed strip resume; invalid seconds are dropped.
                            let resume_position_secs = self
                                .manga_video_preview_resume_by_path
                                .get(&path)
                                .copied()
                                .or_else(|| {
                                    self.image_list
                                        .iter()
                                        .position(|candidate| candidate == &path)
                                        .and_then(|idx| {
                                            self.manga_video_preview_resume_secs.get(&idx).copied()
                                        })
                                })
                                .filter(|secs| secs.is_finite() && *secs >= 0.0);
                            let resume_position = resume_position_secs.map(Duration::from_secs_f64);
                            Self::seek_video_player_to_resume_position(
                                &mut player,
                                resume_position,
                            );

                            let dims = player.dimensions();
                            if dims.0 > 0 && dims.1 > 0 {
                                store_cached_dimensions(
                                    &path,
                                    CachedMediaKind::Video,
                                    dims.0,
                                    dims.1,
                                );
                            }

                            self.video_player = Some(player);
                            self.last_video_frame = None;
                            self.solo_video_frame_pts = None;
                            self.current_video_path = Some(path.clone());
                            self.error_message = None;
                            self.clear_video_playback_unavailable_state();
                            if let Some(warning) = subtitle_warning {
                                self.queue_video_notice("Subtitle unavailable", warning);
                            }

                            // With `defer_media_view_reset` install silently: `update_texture` applies
                            // the deferred reset/layout on the new player's first uploaded frame.
                            if self.defer_media_view_reset {
                                self.pending_media_layout = false;
                            } else {
                                self.retained_media_placeholder_visible = false;
                                self.image_changed = true;
                                self.pending_media_layout = true;
                            }

                            self.schedule_solo_probe_window(&path, Some(MediaType::Video));
                        }
                        Err(err) => {
                            self.discard_retained_solo_media_on_failure();
                            self.error_message = None;
                            self.set_video_playback_unavailable_for_path(
                                &path,
                                format!("Failed to load video: {}", err),
                            );
                        }
                    }
                }
            }

            applied_any = true;
        }

        if applied_any {
            ctx.request_repaint();
        }
    }

    /// Load `path` while keeping the previous solo frame/video visible until the replacement is ready.
    pub(crate) fn load_image_retaining_visible_media(&mut self, path: &PathBuf) {
        self.load_media_internal(path, true);
    }

    /// Keep the upgrade worker's view of the live playhead current: it picks the lead seek from
    /// it, so a pipeline that took seconds to build still lands ahead of where LQ is now.
    fn sync_solo_video_upgrade_playhead(&self) {
        let Some(sync) = self.pending_solo_video_upgrade_sync.as_ref() else {
            return;
        };
        let Some(player) = self.video_player.as_ref() else {
            return;
        };
        if let Some(position) = player.displayed_position() {
            sync.update_position(position);
        }
        sync.set_playing(player.is_playing());
    }

    fn solo_video_upgrade_epoch(&self) -> u64 {
        self.pending_solo_video_upgrade_sync
            .as_ref()
            .map_or(0, |sync| sync.snapshot().2)
    }

    /// An explicit user seek invalidates the lead the worker prepared off-thread.
    pub(crate) fn bump_solo_video_upgrade_epoch(&self) {
        if let Some(sync) = self.pending_solo_video_upgrade_sync.as_ref() {
            sync.bump_epoch();
        }
    }

    /// Install a worker-prepared HQ player as `staged`: nothing on screen changes yet and LQ
    /// keeps playing. Swap later in one frame once HQ proves live/non-buffering motion, or a paused match.
    pub(crate) fn stage_solo_video_upgrade(
        &mut self,
        ctx: &egui::Context,
        request_id: u64,
        path: PathBuf,
        mut player: VideoPlayer,
        meta: Option<SoloVideoUpgradePrepMeta>,
        staged_at: Instant,
    ) {
        // Worker never unmutes a deferred player; keep LQ the only audible pipeline until the swap.
        player.set_muted(true);
        player.drain_bus_messages_while_paused();

        let mut staged = StagedSoloVideoUpgrade {
            request_id,
            path,
            player,
            phase: SoloUpgradePhase::WaitingForTrigger,
            staged_gpu_surface: None,
            staged_cpu_texture: None,
            last_staged_frame: None,
            target_pts: meta.and_then(|meta| meta.target_pts),
            wrapped_to_loop_start: meta.is_some_and(|meta| meta.wrapped_to_loop_start),
            saw_lq_near_eof_for_wrap: false,
            last_lq_pts: None,
            staged_at,
            play_started_at: None,
            live_frames_after_play: 0,
            last_live_frame_pts: None,
            last_live_samples: 0,
            last_seen_lq_epoch: self.solo_video_upgrade_epoch(),
        };

        // Upload the prerolled frame now so the swap moves an already-populated surface without reallocating.
        self.stage_next_solo_upgrade_frame(&mut staged, ctx);
        if staged.target_pts.is_none() {
            staged.target_pts = staged
                .last_staged_frame
                .as_ref()
                .and_then(|frame| frame.pts);
        }

        crate::diag::trace_lazy("solo-upgrade-staged", || {
            format!(
                "request={} target_ms={:.1} wrapped={} gpu_staged={}",
                staged.request_id,
                staged
                    .target_pts
                    .map_or(-1.0, |target| target.as_secs_f64() * 1000.0),
                staged.wrapped_to_loop_start,
                staged.staged_gpu_surface.is_some(),
            )
        });

        self.staged_solo_video_upgrade = Some(staged);
        self.poll_staged_solo_video_upgrade(ctx);
    }

    /// Move the newest HQ frame onto the staged GPU surface, or a CPU texture when the frame
    /// cannot be imported. Returns `false` when the player had no new frame.
    fn stage_next_solo_upgrade_frame(
        &mut self,
        staged: &mut StagedSoloVideoUpgrade,
        ctx: &egui::Context,
    ) -> bool {
        let Some(frame) = staged.player.get_frame() else {
            return false;
        };

        let max_side = self.max_texture_side.max(1);
        let uploaded = (frame.width <= max_side && frame.height <= max_side)
            .then(|| {
                self.wgpu_render_state.as_ref().and_then(|render_state| {
                    crate::wgpu_shaders::upload_gpu_video_frame(
                        render_state,
                        crate::wgpu_shaders::VideoSurfaceKey::SoloUpgrade,
                        &frame,
                    )
                })
            })
            .flatten();

        let (disp_w, disp_h) = frame.display_dimensions();
        if let Some(surface_kind) = uploaded {
            staged.staged_gpu_surface = Some((surface_kind, disp_w, disp_h));
            if let Some((texture, _, _)) = staged.staged_cpu_texture.take() {
                drop(texture);
            }
        } else {
            if staged.staged_gpu_surface.take().is_some() {
                if let Some(render_state) = self.wgpu_render_state.as_ref() {
                    crate::wgpu_shaders::remove_gpu_video_surface(
                        render_state,
                        crate::wgpu_shaders::VideoSurfaceKey::SoloUpgrade,
                    );
                }
            }
            let target_side =
                self.solo_target_texture_side_for_path(&staged.path, MediaType::Video, false);
            let policy = base_upload_policy_inputs(self)
                .policy(crate::texture_upload::UploadKind::VideoFrame);
            let (handle, w, h) = upload_video_frame_rgba_fallback(
                ctx,
                "video_frame_solo_upgrade",
                staged
                    .staged_cpu_texture
                    .as_mut()
                    .map(|(texture, _, _)| texture),
                &frame,
                target_side,
                self.config.downscale_filter.to_image_filter(),
                &policy,
            );
            staged.staged_cpu_texture = Some((handle, w, h));
        }

        staged.last_staged_frame = Some(frame);
        true
    }

    /// One per-frame step of the shadow-warmup handoff: keep LQ playing, start the staged HQ at
    /// the right moment, and swap in a single frame once HQ is genuinely moving.
    pub(crate) fn poll_staged_solo_video_upgrade(&mut self, ctx: &egui::Context) {
        self.sync_solo_video_upgrade_playhead();

        let Some(mut staged) = self.staged_solo_video_upgrade.take() else {
            return;
        };

        // Ownership/health guard: view changed, LQ gone, or staged player wedged/errored -> discard.
        let abandoned = !self.mode().is_solo()
            || self.current_video_path.as_ref() != Some(&staged.path)
            || self.video_player.is_none()
            || staged.player.is_wedged()
            || staged.player.take_control_error().is_some();
        if abandoned {
            self.discard_staged_solo_video_upgrade(staged);
            self.clear_pending_solo_video_upgrade_sync();
            ctx.request_repaint();
            return;
        }

        let video_loop = self.config.video_loop;
        // EOS ends the handoff: a non-looping HQ is never swapped in (playback would end early
        // while LQ is fine); a looping HQ that went live restarts instead.
        if staged.player.is_eos() {
            if !video_loop {
                crate::diag::trace(
                    "solo-upgrade",
                    "HQ reached end of stream before the swap; staying on LQ",
                );
                self.discard_staged_solo_video_upgrade(staged);
                self.clear_staged_solo_video_upgrade();
                ctx.request_repaint();
                return;
            }
            if staged.phase == SoloUpgradePhase::WarmingLive {
                staged.player.restart_async();
                staged.live_frames_after_play = 0;
                staged.last_live_frame_pts = None;
                staged.last_live_samples = 0;
                staged.play_started_at = Some(Instant::now());
            }
            self.staged_solo_video_upgrade = Some(staged);
            ctx.request_repaint();
            return;
        }

        let (lq_playing, lq_pts, duration) = {
            let live = self
                .video_player
                .as_ref()
                .expect("checked video_player.is_some() above");
            (
                live.is_playing(),
                live.displayed_position(),
                live.duration(),
            )
        };

        if self.solo_video_upgrade_epoch() != staged.last_seen_lq_epoch {
            if self.is_seeking {
                // The playhead is still moving under the user's finger: re-decide on release.
                self.staged_solo_video_upgrade = Some(staged);
                ctx.request_repaint();
                return;
            }
            self.reseek_staged_solo_video_upgrade(ctx, staged);
            return;
        }

        if !lq_playing {
            self.poll_staged_solo_video_upgrade_paused(ctx, staged, lq_pts);
            return;
        }

        if staged.phase == SoloUpgradePhase::WaitingForTrigger {
            self.poll_staged_solo_video_upgrade_trigger(ctx, staged, lq_pts, duration, video_loop);
            return;
        }

        self.poll_staged_solo_video_upgrade_warming(ctx, staged, lq_pts);
    }

    /// LQ is paused: swap once a staged frame is within `SOLO_UPGRADE_PAUSED_MATCH_SECS` of LQ's PTS
    /// (unknown counts as match) or after 2 re-seeks; otherwise re-preroll HQ off-thread.
    fn poll_staged_solo_video_upgrade_paused(
        &mut self,
        ctx: &egui::Context,
        mut staged: StagedSoloVideoUpgrade,
        lq_pts: Option<Duration>,
    ) {
        if staged.phase == SoloUpgradePhase::WarmingLive {
            staged.player.pause_async();
            staged.phase = SoloUpgradePhase::WaitingForTrigger;
            staged.play_started_at = None;
        }
        self.stage_next_solo_upgrade_frame(&mut staged, ctx);
        staged.player.drain_bus_messages_while_paused();

        let staged_pts = staged
            .last_staged_frame
            .as_ref()
            .and_then(|frame| frame.pts)
            .or(staged.target_pts);
        let same_picture = match (staged_pts, lq_pts) {
            (Some(staged_pts), Some(lq_pts)) => {
                (staged_pts.as_secs_f64() - lq_pts.as_secs_f64()).abs()
                    <= SOLO_UPGRADE_PAUSED_MATCH_SECS
            }
            _ => true,
        };
        // Unknown PTS counts as matching so a timestamp-less pipeline cannot block the swap forever.
        let has_staged_visual =
            staged.staged_gpu_surface.is_some() || staged.staged_cpu_texture.is_some();

        if has_staged_visual && (same_picture || self.solo_video_upgrade_reseek_attempts >= 2) {
            self.commit_staged_solo_video_upgrade(ctx, staged);
        } else {
            // The user paused before reaching HQ's lead target: let the worker preroll the exact
            // paused frame off-thread instead of seeking here.
            self.reseek_staged_solo_video_upgrade(ctx, staged);
        }
    }

    /// LQ is playing and HQ is prerolled ahead of it: wait for the playhead to arrive, then start
    /// HQ (still muted) and let the next ticks prove it is really moving.
    fn poll_staged_solo_video_upgrade_trigger(
        &mut self,
        ctx: &egui::Context,
        mut staged: StagedSoloVideoUpgrade,
        lq_pts: Option<Duration>,
        duration: Option<Duration>,
        video_loop: bool,
    ) {
        self.stage_next_solo_upgrade_frame(&mut staged, ctx);
        staged.player.drain_bus_messages_while_paused();

        if staged.wrapped_to_loop_start {
            // HQ is parked at the loop start, which LQ only reaches after it wraps.
            if let (Some(lq_pts), Some(duration)) = (lq_pts, duration) {
                if lq_pts + Duration::from_millis(500) >= duration {
                    staged.saw_lq_near_eof_for_wrap = true;
                }
            }
            if staged.saw_lq_near_eof_for_wrap
                && lq_pts.is_some_and(|lq_pts| lq_pts < Duration::from_millis(500))
            {
                staged.wrapped_to_loop_start = false;
                staged.saw_lq_near_eof_for_wrap = false;
                staged.target_pts = Some(Duration::ZERO);
            } else if solo_upgrade_wrap_wait_expired(staged.staged_at, lq_pts, duration) {
                // Unknown playhead/length or no wrap yet: give up rather than wait for an undetectable loop.
                crate::diag::trace("solo-upgrade", "loop-start park expired; re-preparing HQ");
                self.reseek_staged_solo_video_upgrade(ctx, staged);
                return;
            } else {
                staged.last_lq_pts = lq_pts;
                self.staged_solo_video_upgrade = Some(staged);
                ctx.request_repaint();
                return;
            }
        } else if video_loop {
            // LQ looped before reaching the lead target: that target belongs to the previous pass.
            let looped_early = match (lq_pts, staged.last_lq_pts) {
                (Some(lq_pts), Some(previous)) => lq_pts + Duration::from_millis(400) < previous,
                _ => false,
            };
            if looped_early {
                self.reseek_staged_solo_video_upgrade(ctx, staged);
                return;
            }
        }
        staged.last_lq_pts = lq_pts;

        let lead_remaining = match (staged.target_pts, lq_pts) {
            (Some(target), Some(lq_pts)) => target.as_secs_f64() - lq_pts.as_secs_f64(),
            // No known target: start now rather than stall the upgrade.
            _ => f64::NEG_INFINITY,
        };
        if lead_remaining > SOLO_UPGRADE_STARTUP_LEAD_SECS {
            self.staged_solo_video_upgrade = Some(staged);
            ctx.request_repaint();
            return;
        }

        if lead_remaining < -SOLO_UPGRADE_FAR_BEHIND_SECS
            && self.solo_video_upgrade_reseek_attempts < 2
        {
            // LQ already ran past the prepared lead: starting HQ here would show an old frame.
            self.reseek_staged_solo_video_upgrade(ctx, staged);
            return;
        }

        staged.player.set_muted(true);
        staged.player.drain_bus_messages_while_paused();
        staged.player.play_async();
        // Seek-time BUFFERING can arrive just after play_async; don't let it pause the fresh HQ.
        staged
            .player
            .suppress_buffering_pause_for(Duration::from_millis(1200));
        staged.phase = SoloUpgradePhase::WarmingLive;
        staged.play_started_at = Some(Instant::now());
        staged.live_frames_after_play = 0;
        staged.last_live_frame_pts = staged
            .last_staged_frame
            .as_ref()
            .and_then(|frame| frame.pts)
            .or(staged.target_pts);
        staged.last_live_samples = staged.player.samples_delivered();
        crate::diag::trace(
            "solo-upgrade-play",
            &format!(
                "lq_ms={:.1} target_ms={:.1} lead_ms={:.1}",
                lq_pts.map_or(-1.0, |lq_pts| lq_pts.as_secs_f64() * 1000.0),
                staged
                    .target_pts
                    .map_or(-1.0, |target| target.as_secs_f64() * 1000.0),
                lead_remaining * 1000.0,
            ),
        );

        self.staged_solo_video_upgrade = Some(staged);
        ctx.request_repaint();
    }

    /// LQ is playing and HQ is playing behind it: swap as soon as HQ has proven motion, is not
    /// buffering, and sits close enough to LQ's picture to be invisible.
    fn poll_staged_solo_video_upgrade_warming(
        &mut self,
        ctx: &egui::Context,
        mut staged: StagedSoloVideoUpgrade,
        lq_pts: Option<Duration>,
    ) {
        if self.stage_next_solo_upgrade_frame(&mut staged, ctx) {
            let frame_pts = staged
                .last_staged_frame
                .as_ref()
                .and_then(|frame| frame.pts);
            let samples_now = staged.player.samples_delivered();
            let pts_advanced = match (frame_pts, staged.last_live_frame_pts) {
                (Some(pts), Some(previous)) => pts > previous + Duration::from_millis(5),
                (Some(_), None) => true,
                _ => false,
            };
            if pts_advanced || (frame_pts.is_none() && samples_now > staged.last_live_samples) {
                staged.live_frames_after_play = staged.live_frames_after_play.saturating_add(1);
                if frame_pts.is_some() {
                    staged.last_live_frame_pts = frame_pts;
                }
                staged.last_live_samples = samples_now;
            }
        }

        // A decoder frozen after going live must never swap in; it would freeze LQ's motion on screen.
        staged.player.mark_wedged_if_stalled();
        let play_elapsed = staged
            .play_started_at
            .map_or(Duration::ZERO, |started_at| started_at.elapsed());
        if staged.player.is_wedged()
            || (staged.live_frames_after_play == 0
                && play_elapsed >= SOLO_UPGRADE_LIVE_START_TIMEOUT)
        {
            crate::diag::trace(
                "solo-upgrade",
                &format!(
                    "HQ never came live after {}ms; staying on LQ",
                    play_elapsed.as_millis()
                ),
            );
            self.discard_staged_solo_video_upgrade(staged);
            self.clear_pending_solo_video_upgrade_sync();
            self.solo_video_upgrade_reseek_attempts = 0;
            ctx.request_repaint();
            return;
        }

        let has_staged_visual =
            staged.staged_gpu_surface.is_some() || staged.staged_cpu_texture.is_some();
        let not_buffering = !staged.player.is_buffering_paused();
        // Live motion proof: >=3 advancing frames, or >=1 after 900 ms for a slow decoder start.
        // Advancing = new PTS (>5 ms later), or sample count grew for dimensionless frames.
        let motion_proven = staged.live_frames_after_play >= 3
            || (staged.live_frames_after_play >= 1 && play_elapsed >= Duration::from_millis(900));

        if has_staged_visual && not_buffering && motion_proven {
            let hq_pts = staged.player.displayed_position();
            let drift = match (hq_pts, lq_pts) {
                (Some(hq_pts), Some(lq_pts)) => (hq_pts.as_secs_f64() - lq_pts.as_secs_f64()).abs(),
                _ => 0.0,
            };
            // Unknown PTS = zero drift; 2 earlier re-seeks or 1.2 s warming bypass the drift check.
            if drift <= SOLO_UPGRADE_MAX_DRIFT_SECS
                || self.solo_video_upgrade_reseek_attempts >= 2
                || play_elapsed >= Duration::from_millis(1200)
            {
                self.commit_staged_solo_video_upgrade(ctx, staged);
                return;
            }
            self.reseek_staged_solo_video_upgrade(ctx, staged);
            return;
        }

        self.staged_solo_video_upgrade = Some(staged);
        ctx.request_repaint();
    }

    /// Hand over to staged HQ: mute LQ first, copy volume/mute and track selection onto HQ, then
    /// move the warmed GPU surface (or CPU texture fallback) onto `Solo` in the same frame.
    fn commit_staged_solo_video_upgrade(
        &mut self,
        ctx: &egui::Context,
        mut staged: StagedSoloVideoUpgrade,
    ) {
        let old_dims = self.media_display_dimensions();
        let Some(lq) = self.video_player.as_mut() else {
            self.discard_staged_solo_video_upgrade(staged);
            self.clear_pending_solo_video_upgrade_sync();
            return;
        };

        let live_muted = lq.is_muted();
        let live_volume = lq.volume();
        let live_playing = lq.is_playing();
        let lq_ms = lq.displayed_position();

        // Audio: silence the outgoing pipeline before the incoming one can make a sound.
        lq.set_muted(true);
        staged.player.set_volume(live_volume);
        staged.player.set_muted(live_muted);
        // The user's track choice and an active sidecar follow the picture onto HQ.
        if let Err(err) = migrate_video_track_selection(lq, &mut staged.player) {
            tracing::warn!("failed to carry the track selection onto the upgraded player: {err}");
        }
        if !live_playing && staged.player.is_playing() {
            staged.player.pause_async();
        }

        // Visual: move the warmed surface onto `Solo` without reallocating (fallbacks below).
        let moved_surface =
            staged
                .staged_gpu_surface
                .take()
                .and_then(|(surface_kind, width, height)| {
                    let render_state = self.wgpu_render_state.as_ref()?;
                    if crate::wgpu_shaders::move_gpu_video_surface(
                        render_state,
                        surface_kind,
                        crate::wgpu_shaders::VideoSurfaceKey::SoloUpgrade,
                        crate::wgpu_shaders::VideoSurfaceKey::Solo,
                    ) {
                        return Some((surface_kind, width, height));
                    }
                    // The warmed surface vanished before the swap: re-upload the newest staged frame
                    // so `Solo` is never claimed without a surface behind it.
                    crate::wgpu_shaders::remove_gpu_video_surface(
                        render_state,
                        crate::wgpu_shaders::VideoSurfaceKey::SoloUpgrade,
                    );
                    let frame = staged.last_staged_frame.as_ref()?;
                    let surface_kind = crate::wgpu_shaders::upload_gpu_video_frame(
                        render_state,
                        crate::wgpu_shaders::VideoSurfaceKey::Solo,
                        frame,
                    )?;
                    let (disp_w, disp_h) = frame.display_dimensions();
                    Some((surface_kind, disp_w, disp_h))
                });
        if let Some((surface_kind, width, height)) = moved_surface {
            if let Some(texture) = self.video_texture.take() {
                drop(texture);
            }
            self.solo_video_gpu_surface = Some((surface_kind, width, height));
            self.video_texture_source_path = Some(staged.path.clone());
            self.video_texture_dims = Some((width, height));
        } else if let Some((texture, width, height)) = staged.staged_cpu_texture.take() {
            self.solo_video_gpu_surface = None;
            if let Some(render_state) = self.wgpu_render_state.as_ref() {
                crate::wgpu_shaders::remove_gpu_video_surface(
                    render_state,
                    crate::wgpu_shaders::VideoSurfaceKey::Solo,
                );
            }
            self.video_texture = Some(texture);
            self.video_texture_source_path = Some(staged.path.clone());
            self.video_texture_dims = Some((width, height));
        }
        self.last_video_frame = staged.last_staged_frame.take();

        let new_dims = staged.player.dimensions();
        if new_dims.0 > 0 && new_dims.1 > 0 {
            store_cached_dimensions(&staged.path, CachedMediaKind::Video, new_dims.0, new_dims.1);
        }

        let path = staged.path.clone();
        let hq_ms = staged.player.displayed_position();
        let live_frames = staged.live_frames_after_play;
        let total_ms = staged.staged_at.elapsed();

        // Replacing `video_player` drops LQ; its `Drop` tears the pipeline down on a background thread.
        self.video_player = Some(staged.player);
        self.solo_video_frame_pts = None;
        if let Some(old_dims) = old_dims {
            let effective_new_dims = self.media_display_dimensions().unwrap_or(new_dims);
            self.rescale_zoom_for_video_dimension_upgrade(old_dims, effective_new_dims);
        }

        self.pending_solo_video_upgrade_request_id = None;
        self.clear_pending_solo_video_upgrade_sync();
        self.solo_video_upgrade_reseek_attempts = 0;

        self.schedule_solo_probe_window(&path, Some(MediaType::Video));

        crate::diag::trace_lazy("solo-upgrade-swap", || {
            let drift_ms = match (hq_ms, lq_ms) {
                (Some(hq_ms), Some(lq_ms)) => {
                    (hq_ms.as_secs_f64() - lq_ms.as_secs_f64()).abs() * 1000.0
                }
                _ => -1.0,
            };
            format!(
                "lq_ms={:.1} hq_ms={:.1} drift_ms={drift_ms:.1} live_frames={live_frames} total_ms={} gpu_staged={}",
                lq_ms.map_or(-1.0, |lq_ms| lq_ms.as_secs_f64() * 1000.0),
                hq_ms.map_or(-1.0, |hq_ms| hq_ms.as_secs_f64() * 1000.0),
                total_ms.as_millis(),
                self.solo_video_gpu_surface.is_some(),
            )
        });
        ctx.request_repaint();
    }

    /// Throw the staged player away and prepare a new one from where LQ is now. The seek happens
    /// on the worker, never here, so LQ keeps painting throughout.
    fn reseek_staged_solo_video_upgrade(
        &mut self,
        ctx: &egui::Context,
        staged: StagedSoloVideoUpgrade,
    ) {
        let path = staged.path.clone();
        self.discard_staged_solo_video_upgrade(staged);
        self.clear_pending_solo_video_upgrade_sync();

        if self.solo_video_upgrade_reseek_attempts >= SOLO_UPGRADE_MAX_RESEEKS {
            // Budget exhausted: stay on LQ and reset the counter instead of chasing the playhead forever.
            self.solo_video_upgrade_reseek_attempts = 0;
            crate::diag::trace(
                "solo-upgrade",
                "giving up after repeated re-seeks; staying on LQ",
            );
            ctx.request_repaint();
            return;
        }
        self.solo_video_upgrade_reseek_attempts =
            self.solo_video_upgrade_reseek_attempts.saturating_add(1);
        self.start_async_video_load_for_upgrade(path);
        ctx.request_repaint();
    }

    fn discard_staged_solo_video_upgrade(&mut self, staged: StagedSoloVideoUpgrade) {
        if let Some(render_state) = self.wgpu_render_state.as_ref() {
            crate::wgpu_shaders::remove_gpu_video_surface(
                render_state,
                crate::wgpu_shaders::VideoSurfaceKey::SoloUpgrade,
            );
        }
        // Dropping the player hands its pipeline teardown to its own background thread.
        drop(staged);
    }

    fn clear_pending_solo_video_upgrade_sync(&mut self) {
        if let Some(sync) = self.pending_solo_video_upgrade_sync.take() {
            sync.cancel();
        }
    }

    /// Cancel the upgrade sync (checked at worker seek checkpoints), drop staged player/surface.
    fn cancel_staged_solo_video_upgrade(&mut self) {
        self.clear_pending_solo_video_upgrade_sync();
        if let Some(staged) = self.staged_solo_video_upgrade.take() {
            self.discard_staged_solo_video_upgrade(staged);
        } else if let Some(render_state) = self.wgpu_render_state.as_ref() {
            crate::wgpu_shaders::remove_gpu_video_surface(
                render_state,
                crate::wgpu_shaders::VideoSurfaceKey::SoloUpgrade,
            );
        }
    }

    /// Cancel any staged/in-flight HQ upgrade, drop its pending video load, and reset the re-seek budget.
    pub(crate) fn clear_staged_solo_video_upgrade(&mut self) {
        self.cancel_staged_solo_video_upgrade();
        let abandoned_request_id = self.pending_solo_video_upgrade_request_id.take();
        // Clear an upgrade-owned pending video load so a worker that already finished cannot
        // hand a deferred HQ player to the ordinary solo video path after the upgrade is gone.
        if self.pending_media_load.as_ref().is_some_and(|pending| {
            pending.kind == PendingMediaLoadKind::Video
                && (pending.preserve_view_on_complete
                    || Some(pending.request_id) == abandoned_request_id)
        }) {
            self.pending_media_load = None;
        }
        self.solo_video_upgrade_reseek_attempts = 0;
    }
}
