//! Focused manga video: frame upload (shared GPU surface or RGBA fallback), per-frame playback
//! tick (loop, dimensions, resume position, diag), and distant-player eviction.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// No-op in every mode: solo/masonry return early, and strip keeps focused playback at
    /// source quality (no decoder restart for zoom-driven LOD swaps).
    pub(crate) fn manga_maybe_refresh_focused_video_lod(&mut self) {
        if self.mode().is_solo() || self.mode().is_masonry() {
            return;
        }
    }

    /// Evict players beyond `manga_max_video_players`: pass 1 drops the farthest non-visible
    /// players (visible previewed players stay resident for seamless resume when possible); pass
    /// 2, if the visible set alone exceeds the cap, drops the farthest non-focused player. Never
    /// evicts the focused player. Removal records latest position into resume-by-path when the
    /// tracked path matches (stale index guard) and pauses async; last-frame textures/GPU
    /// surfaces are kept so tiles stay painted until they scroll offscreen.
    pub(crate) fn manga_evict_distant_video_players(
        &mut self,
        focused_idx: usize,
        visible_indices_hint: Option<&HashSet<usize>>,
    ) {
        if self.manga_video_players.len() <= self.manga_max_video_players {
            return;
        }

        let computed_visible_indices = if visible_indices_hint.is_none() {
            Some(self.manga_visible_indices_set_for_preview_tracking())
        } else {
            None
        };
        let visible_indices = visible_indices_hint
            .or(computed_visible_indices.as_ref())
            .expect("visible indices must be available");

        let mut hidden_distances: Vec<(usize, usize)> = self
            .manga_video_players
            .keys()
            .map(|&idx| {
                let dist = idx.abs_diff(focused_idx);
                (idx, dist)
            })
            .filter(|(idx, _)| {
                Some(*idx) != self.manga_focused_video_index && !visible_indices.contains(idx)
            })
            .collect();

        hidden_distances.sort_by_key(|&(_, dist)| dist);

        while self.manga_video_players.len() > self.manga_max_video_players {
            if let Some((idx, _)) = hidden_distances.pop() {
                let record_position = self.manga_video_player_matches(idx);
                if let Some(mut player) = self.remove_manga_video_player(idx) {
                    if record_position {
                        if let Some(position) = Self::latest_video_position_from_player(&mut player)
                        {
                            self.manga_record_video_preview_resume_secs(idx, position);
                        }
                    }
                    if player.is_playing() {
                        player.pause_async();
                    }
                }
            } else {
                break;
            }
        }

        if self.manga_video_players.len() > self.manga_max_video_players {
            let mut visible_distances: Vec<(usize, usize)> = self
                .manga_video_players
                .keys()
                .map(|&idx| (idx, idx.abs_diff(focused_idx)))
                .filter(|(idx, _)| {
                    *idx != focused_idx && Some(*idx) != self.manga_focused_video_index
                })
                .collect();
            visible_distances.sort_by_key(|&(_, dist)| dist);

            while self.manga_video_players.len() > self.manga_max_video_players {
                if let Some((idx, _)) = visible_distances.pop() {
                    let record_position = self.manga_video_player_matches(idx);
                    if let Some(mut player) = self.remove_manga_video_player(idx) {
                        if record_position {
                            if let Some(position) =
                                Self::latest_video_position_from_player(&mut player)
                            {
                                self.manga_record_video_preview_resume_secs(idx, position);
                            }
                        }
                        if player.is_playing() {
                            player.pause_async();
                        }
                    }
                } else {
                    break;
                }
            }
        }
    }

    pub(crate) fn diag_video_pixel_format_label(fmt: &VideoPixelFormat) -> &'static str {
        match fmt {
            VideoPixelFormat::Rgba => "RGBA",
            VideoPixelFormat::Nv12 { .. } => "NV12",
            VideoPixelFormat::SharedGpu(shared) => match shared.backend {
                SharedGpuBackend::D3D12 => "D3D12",
                SharedGpuBackend::D3D11 => "D3D11",
            },
        }
    }

    /// Upload one video frame into tile `index`. Frames within `max_texture_side` first try the
    /// shared GPU surface path (`VideoSurfaceKey::Manga(index)`); otherwise the GPU surface is
    /// removed and a downscaled RGBA texture is uploaded with the `VideoFrame` policy (mipmaps
    /// never). The texture slot stores display dimensions (or uploaded size when display == frame
    /// size); on GPU success the CPU texture is removed. Focused uploads record frame PTS as the
    /// subtitle clock; texture path + LRU touch are updated, and missing static posters are seeded
    /// from CPU-readable frames (<=512 px) into `manga_texture_cache`. Returns true when the GPU
    /// surface path succeeded.
    pub(crate) fn upload_manga_video_frame(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        frame: VideoFrame,
        upload_side: u32,
        downscale_filter: FilterType,
    ) -> bool {
        let max_side = self.max_texture_side.max(1);
        let uploaded_gpu = (frame.width <= max_side && frame.height <= max_side)
            .then(|| {
                self.wgpu_render_state.as_ref().and_then(|rs| {
                    crate::wgpu_shaders::upload_gpu_video_frame(
                        rs,
                        crate::wgpu_shaders::VideoSurfaceKey::Manga(index),
                        &frame,
                    )
                })
            })
            .flatten();

        let (disp_w, disp_h) = frame.display_dimensions();
        if let Some(surface_kind) = uploaded_gpu {
            self.manga_video_textures.remove(&index);
            self.manga_video_gpu_surfaces
                .insert(index, (surface_kind, disp_w, disp_h));
        } else {
            self.manga_video_gpu_surfaces.remove(&index);
            if let Some(ref rs) = self.wgpu_render_state {
                crate::wgpu_shaders::remove_gpu_video_surface(
                    rs,
                    crate::wgpu_shaders::VideoSurfaceKey::Manga(index),
                );
            }

            // VideoFrame policy: mipmaps never (shader scales on GPU); live tiles re-upload each frame.
            let policy = base_upload_policy_inputs(self)
                .policy(crate::texture_upload::UploadKind::VideoFrame);
            let (handle, w, h) = upload_video_frame_rgba_fallback(
                ctx,
                &format!("manga_video_{}", index),
                self.manga_video_textures
                    .get_mut(&index)
                    .map(|(texture, _, _)| texture),
                &frame,
                upload_side,
                downscale_filter,
                &policy,
            );
            let (stored_disp_w, stored_disp_h) = if disp_w != frame.width || disp_h != frame.height
            {
                (disp_w, disp_h)
            } else {
                (w, h)
            };
            if let Some((_, stored_w, stored_h)) = self.manga_video_textures.get_mut(&index) {
                *stored_w = stored_disp_w;
                *stored_h = stored_disp_h;
            } else {
                self.manga_video_textures
                    .insert(index, (handle, stored_disp_w, stored_disp_h));
            }
        }

        if self.manga_focused_video_index == Some(index) {
            // Same stream_time clock as the texture just uploaded, for the subtitle overlay.
            self.manga_focused_video_frame_pts = frame.pts.map(|pts| (index, pts));
        }

        if let Some(path) = self.image_list.get(index).cloned() {
            self.manga_video_texture_paths.insert(index, path.clone());
            self.touch_manga_video_texture(index);

            // No static poster yet + CPU-readable frame: seed the thumbnail cache so unhovering
            // never drops the tile back to a grey placeholder.
            if !self
                .manga_texture_cache
                .contains_for_path(index, path.as_path())
                && !matches!(frame.pixel_format, VideoPixelFormat::SharedGpu(_))
            {
                let thumb_side = upload_side.min(512).max(1);
                let thumb_policy = self.manga_upload_policy(
                    index,
                    MangaMediaType::Video,
                    (frame.width, frame.height),
                );
                let (thumb_handle, thumb_w, thumb_h) = upload_video_frame_rgba_fallback(
                    ctx,
                    &format!("manga_{}", index),
                    None,
                    &frame,
                    thumb_side,
                    downscale_filter,
                    &thumb_policy,
                );
                let evicted = self.manga_texture_cache.insert_with_type(
                    index,
                    path,
                    thumb_handle,
                    thumb_w,
                    thumb_h,
                    MangaMediaType::Video,
                );
                if let Some(loader) = self.manga_loader.as_mut() {
                    loader.note_probe_succeeded(index);
                    if !evicted.is_empty() {
                        loader.forget_indices(evicted);
                    }
                }
            }
        }

        uploaded_gpu.is_some()
    }

    /// Per-frame focused-video tick: drops the subtitle PTS clock when focus/player is gone, then
    /// only for `manga_focused_video_index`: wedged-decoder detection, duration update, EOS loop
    /// restart (`video_loop`), frame poll, source-dimension layout updates (unless masonry
    /// authoritative lock), frame upload, resume position recording, and layout invalidation or
    /// deferred dimension flush. Non-focused players are not polled; solo returns immediately.
    pub(crate) fn manga_update_video_textures(&mut self, ctx: &egui::Context) {
        if self.mode().is_solo() {
            return;
        }

        // The frame clock is locked to the texture on screen: it survives seeks and paused
        // ticks, and is dropped only when its tile is no longer focused or its player is gone.
        if let Some((frame_idx, _)) = self.manga_focused_video_frame_pts {
            if self.manga_focused_video_index != Some(frame_idx)
                || !self.manga_video_players.contains_key(&frame_idx)
            {
                self.manga_focused_video_frame_pts = None;
            }
        }

        if let Some(focused_idx) = self.manga_focused_video_index {
            let upload_side = if self.mode().is_masonry() {
                self.manga_target_texture_side_for_dynamic_media(focused_idx, MangaMediaType::Video)
            } else {
                // Long-strip focused playback keeps highest available quality.
                self.max_texture_side.max(1)
            };
            let mut video_dimensions_changed = false;
            let mut focused_position_to_record = None;
            let mut frame_to_upload = None;
            let mut diag_is_playing = false;

            if let Some(player) = self.manga_video_players.get_mut(&focused_idx) {
                // Detect a frozen decoder early and demote the AV1 hardware decoders so
                // the next load starts without a state-change timeout delay.
                player.mark_wedged_if_stalled();

                player.update_duration();

                if player.is_eos() {
                    if self.config.video_loop {
                        // Enqueues only: a wedged decoder used to block this frame for 5 s.
                        player.restart_async();
                    }
                }

                if let Some(frame) = player.get_frame() {
                    focused_position_to_record = frame.pts.or_else(|| player.position());
                    if crate::diag::enabled() {
                        diag_is_playing = player.is_playing();
                    }

                    // Update layout dimensions from source/original video size (not decoded frame size).
                    // Decoded frames may be output-bounded/downscaled, which would otherwise shrink
                    // strip layout dimensions and cause cascading reflow/squash at low zoom.
                    let (source_w, source_h) = player.dimensions();
                    let (layout_w, layout_h) = if source_w > 0 && source_h > 0 {
                        (source_w, source_h)
                    } else {
                        (frame.width, frame.height)
                    };
                    if layout_w > 0 && layout_h > 0 {
                        if !self.masonry_authoritative_dimension_lock_active() {
                            if let Some(ref mut loader) = self.manga_loader {
                                video_dimensions_changed =
                                    loader.update_video_dimensions(focused_idx, layout_w, layout_h);
                            }
                        }
                    }

                    frame_to_upload = Some(frame);
                }
            }

            if let Some(frame) = frame_to_upload {
                let diag_frame_meta = crate::diag::enabled().then(|| {
                    (
                        frame.pts,
                        Self::diag_video_pixel_format_label(&frame.pixel_format),
                        frame.width,
                        frame.height,
                    )
                });
                let downscale_filter = if self.manga_should_force_triangle_filters() {
                    FilterType::Triangle
                } else {
                    self.config.downscale_filter.to_image_filter()
                };
                let uploaded_gpu = self.upload_manga_video_frame(
                    ctx,
                    focused_idx,
                    frame,
                    upload_side,
                    downscale_filter,
                );
                if let Some((frame_pts, fmt, fw, fh)) = diag_frame_meta {
                    if let Some((trace_idx, arrived_at, frames_logged, last_pts)) =
                        self.diag_hover_trace.as_mut()
                    {
                        if *trace_idx == focused_idx && *frames_logged < 12 {
                            *frames_logged += 1;
                            let n = *frames_logged;
                            let wall_ms = arrived_at.elapsed().as_millis();
                            let dpts_ms = match (frame_pts, *last_pts) {
                                (Some(cur), Some(prev)) => {
                                    Some(cur.as_millis() as i128 - prev.as_millis() as i128)
                                }
                                _ => None,
                            };
                            *last_pts = frame_pts.or(*last_pts);
                            crate::diag::trace_lazy("hover-frame", || {
                                format!(
                                    "idx={focused_idx} n={n} wall_ms={wall_ms} pts_ms={} dpts_ms={} fmt={fmt} dims={fw}x{fh} uploaded_gpu={uploaded_gpu} is_playing={diag_is_playing}",
                                    frame_pts.map_or_else(
                                        || "none".to_string(),
                                        |d| d.as_millis().to_string(),
                                    ),
                                    dpts_ms.map_or_else(
                                        || "none".to_string(),
                                        |d| d.to_string(),
                                    ),
                                )
                            });
                        }
                    }
                }
            }

            if let Some(position) = focused_position_to_record {
                self.manga_record_video_preview_resume_secs(focused_idx, position);
            }

            if video_dimensions_changed {
                if self.mode().is_masonry() && !self.masonry_authoritative_dimension_lock_active() {
                    self.masonry_queue_dimension_updates(std::iter::once(focused_idx));
                    if !self.masonry_navigation_active_for_heavy_work() {
                        let force_flush = !self.masonry_metadata_preload_active;
                        self.masonry_flush_pending_dimension_updates(force_flush);
                    }
                } else if !self.mode().is_masonry() {
                    // Strip mode uses cached page-height offsets for placement.
                    // If video playback reports better dimensions than the initial probe,
                    // force a layout rebuild so width/height stay in sync (no stretch/squash).
                    self.invalidate_manga_layout_cache();
                }
            }
        }
    }
}
