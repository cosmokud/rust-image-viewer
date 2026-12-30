//! Focused animated-image (GIF/WebP/APNG) playback in manga mode: focus debounce + keyboard-hold
//! gating, async prep/stream, frame upload, park/resume, and offscreen eviction. Video frame
//! upload lives in `video_focus.rs`.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Drive animated-image playback in manga mode: debounce/keyboard-hold gating, one stream at
    /// a time, async prep + frame drain (max 8 frames/tick), focused frame upload, parked-resume
    /// application, and +/-5 index eviction around the visible range. Only the focused animation is
    /// advanced/uploaded; the texture cache already holds a first-frame thumbnail from the loader.
    pub(crate) fn manga_update_animated_textures(&mut self, ctx: &egui::Context) -> bool {
        crate::diag::note_stage("anim_stream");
        self.manga_anim_updated_this_frame.clear();
        if self.mode().is_solo() {
            return false;
        }

        // No navigation gate: prep/stream are fully async, so a tile whose focus lands mid-scroll
        // starts immediately (like a manual hover). Focus debounce and keyboard-hold are the only
        // prep holds; loader demand/retry stays deferred during navigation elsewhere. (Clearing
        // streams during scroll used to freeze the placeholder until the scroll settled.)

        let mut needs_repaint = false;
        let mut anim_render_failed: Vec<usize> = Vec::new();
        let active_gif_filter = if self.manga_should_force_triangle_filters() {
            FilterType::Triangle
        } else {
            self.config.gif_resize_filter.to_image_filter()
        };
        let active_downscale_filter = if self.manga_should_force_triangle_filters() {
            FilterType::Triangle
        } else {
            self.config.downscale_filter.to_image_filter()
        };

        let prev_focused = self.manga_focused_anim_index;
        // Focused animated index: masonry hovered tile (hover-autoplay cooldown gate), strip
        // viewport-center media; unloadable excluded (failed only filters the extension fallback).
        let focused_anim_idx = self.manga_get_focused_animated_index();
        self.manga_focused_anim_index = focused_anim_idx;

        // Focus-stability debounce for starting work (`anim_hover_delay_ms`, default 0 = instant
        // on any focus change). Every scroll source moves the viewport and churns the focused
        // index, resetting this timer, so no per-input tracking is needed for coverage.
        match focused_anim_idx {
            Some(idx) => {
                let stable = matches!(self.manga_anim_focus_since, Some((i, _)) if i == idx);
                if !stable {
                    self.manga_anim_focus_since = Some((idx, Instant::now()));
                }
            }
            None => self.manga_anim_focus_since = None,
        }
        let anim_delay = Duration::from_millis(self.config.anim_hover_delay_ms as u64);
        let focus_settled = anim_delay.is_zero()
            || focused_anim_idx.is_some_and(|idx| {
                matches!(self.manga_anim_focus_since, Some((i, since)) if i == idx && since.elapsed() >= anim_delay)
            });
        // Input hold: mouse input (wheel, cursor, scrollbar, pan) never delays prep; only a held
        // keyboard scroll key does, because focus keeps churning through tiles while it is down.
        // Schedules repaint at the debounce deadline, then 16 ms repaints while held; prep fires
        // on the release frame.
        let keyboard_held = self.manga_keyboard_navigation_held(ctx);
        self.manga_anim_keyboard_nav_held = keyboard_held;
        let prep_allowed = focus_settled && !keyboard_held;
        if !prep_allowed && focused_anim_idx.is_some() {
            if !focus_settled {
                if let Some((_, since)) = self.manga_anim_focus_since {
                    ctx.request_repaint_after(anim_delay.saturating_sub(since.elapsed()));
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }

        // Only one animation stream stays active: drop non-focused streams and park them at
        // their current frame (tile texture already shows it); a later refocus restarts the
        // stream past frames already resident.
        let focused = focused_anim_idx;
        let streams_to_drop: Vec<usize> = self
            .manga_anim_streams
            .keys()
            .copied()
            .filter(|idx| Some(*idx) != focused)
            .collect();
        for idx in &streams_to_drop {
            let stream_done = self
                .manga_anim_stream_done
                .get(idx)
                .copied()
                .unwrap_or(true);

            self.manga_anim_streams.remove(idx);
            self.manga_anim_seekbar_total_frames.remove(idx);
            self.manga_park_anim(*idx);
            if !stream_done {
                self.manga_anim_stream_done.insert(*idx, false);
            }
        }

        if prev_focused != focused_anim_idx {
            if let Some(new_idx) = focused_anim_idx {
                self.manga_apply_anim_resume(new_idx);
                needs_repaint = true;
            }

            if let Some(prev_idx) = prev_focused {
                if !streams_to_drop.contains(&prev_idx) {
                    self.manga_park_anim(prev_idx);
                }
            }
        }

        let viewport_top = self.manga_scroll_offset.max(0.0);
        let viewport_h = self.screen_size.y.max(1.0);
        let viewport_bottom = viewport_top + viewport_h;
        let vis_start = self.manga_index_at_y(viewport_top);
        let vis_end = self.manga_index_at_y(viewport_bottom);
        // Land background preps + parked placeholder uploads first: neither blocks scrolling,
        // and both must settle before the focused upload below.
        if self.manga_drain_anim_preps() {
            needs_repaint = true;
        }
        if self.manga_drain_anim_placeholder_uploads(ctx) {
            needs_repaint = true;
        }

        // Start/prep only the focused animation; prep is async (worker thread), so the tile keeps
        // its decoded thumbnail texture while it is in flight.
        if let Some(idx) = focused_anim_idx.filter(|&idx| !self.manga_media_is_unloadable(idx)) {
            // Complete only when the entry exists AND its stream finished; skip if busy/failed.
            let already_complete = self.manga_animated_images.contains_key(&idx)
                && self
                    .manga_anim_stream_done
                    .get(&idx)
                    .copied()
                    .unwrap_or(true);
            let busy = self.manga_anim_streams.contains_key(&idx)
                || self.manga_anim_preps.contains_key(&idx);
            let failed = self.manga_anim_failed.contains(&idx);
            if !already_complete && !busy && !failed && prep_allowed {
                if let Some(path) = self.image_list.get(idx).cloned() {
                    // Breadcrumb before the animated decode, as for static/video decodes.
                    let target_side = self.manga_anim_target_side(idx);
                    crate::diag::note_file(idx, "anim-start", || {
                        format!(
                            "idx={idx} file={} bytes={} side={target_side}",
                            Self::diag_file_label(&path),
                            std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0)
                        )
                    });
                    if let Some(held_frames) = self
                        .manga_animated_images
                        .get(&idx)
                        .map(|img| img.frame_count())
                    {
                        // Parked mid-stream entry: resume the stream past resident frames.
                        match LoadedImage::start_streaming_animation_with_options(
                            &path,
                            Some(target_side),
                            active_gif_filter,
                            &self.metadata_options(),
                            held_frames,
                        ) {
                            Some(rx) => {
                                self.manga_anim_streams.insert(idx, rx);
                                self.manga_anim_stream_done.insert(idx, false);
                                self.manga_anim_seekbar_total_frames
                                    .entry(idx)
                                    .or_insert(held_frames);
                            }
                            None => {
                                self.manga_anim_stream_done.insert(idx, true);
                            }
                        }
                    } else {
                        self.manga_spawn_anim_prep(
                            idx,
                            path,
                            target_side,
                            active_downscale_filter,
                            active_gif_filter,
                        );
                    }
                }
            }
        }

        // Drain up to 8 frames per stream per tick; disconnected streams finalize the resume.
        let stream_indices: Vec<usize> = self.manga_anim_streams.keys().copied().collect();
        for idx in stream_indices {
            const MAX_MANGA_STREAM_FRAMES_PER_TICK: usize = 8;
            let mut disconnected = false;
            let mut drained_this_tick = 0usize;
            if let Some(rx) = self.manga_anim_streams.get(&idx) {
                loop {
                    if drained_this_tick >= MAX_MANGA_STREAM_FRAMES_PER_TICK {
                        break;
                    }

                    match rx.try_recv() {
                        Ok(frame) => {
                            if let Some(img) = self.manga_animated_images.get_mut(&idx) {
                                img.frames.push(frame);
                            }
                            drained_this_tick += 1;
                            needs_repaint = true;
                        }
                        Err(crossbeam_channel::TryRecvError::Empty) => break,
                        Err(crossbeam_channel::TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
            }
            if drained_this_tick > 0 {
                // A parked resume frame may have just become resident.
                self.manga_apply_anim_resume(idx);
            }
            if disconnected {
                self.manga_clamp_anim_resume(idx);
                self.manga_anim_streams.remove(&idx);
                self.manga_anim_stream_done.insert(idx, true);
                self.manga_anim_seekbar_total_frames.remove(&idx);
            }
        }

        // Request repaint while any stream or preparation is active.
        if !self.manga_anim_streams.is_empty() || !self.manga_anim_preps.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Focused animation only. NOTE: target-side floor mirrors `manga_anim_target_side`;
        // keep in sync when the animated LOD policy changes.
        let anim_upload_policy = base_upload_policy_inputs(self)
            .policy(crate::texture_upload::UploadKind::MangaAnimatedFrame);
        for &idx in focused_anim_idx.iter() {
            let cached_side_floor = self
                .image_list
                .get(idx)
                .and_then(|path| {
                    self.manga_texture_cache
                        .peek_texture_dimensions_for_path(idx, path)
                })
                .map(|(w, h)| w.max(h).max(1))
                .unwrap_or(1)
                .min(self.max_texture_side.max(1));
            let target_side = self
                .manga_target_texture_side_for_dynamic_media(idx, MangaMediaType::AnimatedImage)
                .max(cached_side_floor);
            let stream_done = self
                .manga_anim_stream_done
                .get(&idx)
                .copied()
                .unwrap_or(true);

            let webp_override_delay = if let Some((path, frame_count, total_duration_ms)) =
                self.manga_animated_images.get(&idx).and_then(|img| {
                    if Self::path_uses_animated_fps_override(img.path.as_path()) {
                        Some((img.path.clone(), img.frame_count(), img.total_duration_ms()))
                    } else {
                        None
                    }
                }) {
                self.sync_custom_fps_with_current_media_default(
                    path.as_path(),
                    frame_count,
                    total_duration_ms as u64,
                );
                self.webp_effective_fps_override()
                    .map(Self::frame_delay_for_fps)
            } else {
                None
            };

            // Resume frame still streaming holds playback/upload so the parked placeholder stays
            // on screen instead of flashing frames 0..n (Solo's `anim_resume_pending` hold).
            let resume_awaiting = self.manga_anim_resume_awaiting_stream(idx);
            if let Some(img) = self.manga_animated_images.get_mut(&idx) {
                let frame_changed = if resume_awaiting {
                    false
                } else if !self.gif_paused && img.frame_count() > 1 {
                    // If still streaming and on the last frame, hold rather than wrap.
                    if !stream_done && img.current_frame_index() + 1 >= img.frame_count() {
                        false
                    } else if let Some(delay) = webp_override_delay {
                        Self::update_animation_with_delay(img, delay)
                    } else {
                        img.update_animation()
                    }
                } else {
                    false
                };

                let cache_entry_matches = self
                    .image_list
                    .get(idx)
                    .is_some_and(|path| self.manga_texture_cache.contains_for_path(idx, path));
                if !resume_awaiting && (frame_changed || !cache_entry_matches) {
                    let frame = img.current_frame_data();
                    let frame_color = frame.color_image.clone();
                    let frame_pixels = &frame.pixels;
                    let frame_size = (frame.width, frame.height);

                    let entry_path = self.image_list.get(idx).cloned();
                    let mut slot = entry_path.as_ref().and_then(|path| {
                        self.manga_texture_cache
                            .get_texture_handle_info_for_path(idx, path)
                    });
                    let (uploaded, (w, h)) = crate::texture_upload::upload_frame_with_limit(
                        ctx,
                        &format!("manga_anim_{}", idx),
                        slot.as_mut().map(|(texture, _, _, _)| texture),
                        frame_color.as_ref(),
                        frame_pixels,
                        frame_size,
                        target_side,
                        active_gif_filter,
                        &anim_upload_policy,
                    );
                    if uploaded.used_placeholder {
                        // GPU refused the frame; later frames will be too.
                        anim_render_failed.push(idx);
                    }
                    let was_existing_slot = slot.is_some();
                    if let Some(path) = entry_path.as_deref().filter(|_| was_existing_slot) {
                        self.manga_anim_updated_this_frame.insert(idx);
                        let _ = self.manga_texture_cache.update_texture(
                            idx,
                            path,
                            uploaded.handle,
                            w,
                            h,
                        );
                    } else if let Some(path) = entry_path {
                        let evicted = self.manga_texture_cache.insert_with_type(
                            idx,
                            path,
                            uploaded.handle,
                            w,
                            h,
                            MangaMediaType::AnimatedImage,
                        );
                        if !evicted.is_empty() {
                            if let Some(loader) = self.manga_loader.as_mut() {
                                loader.forget_indices(evicted);
                            }
                        }
                    }

                    needs_repaint = true;
                }

                // Schedule next repaint for animation.
                if img.frame_count() > 1 && !self.gif_paused {
                    let current_delay = webp_override_delay
                        .unwrap_or_else(|| Duration::from_millis(img.current_delay_ms() as u64));
                    let elapsed = img.last_frame_time.elapsed();
                    if elapsed < current_delay {
                        ctx.request_repaint_after(current_delay - elapsed);
                    } else {
                        needs_repaint = true;
                    }
                }
            }
        }

        // GPU-refused focused animation: mark unloadable so the tile shows the X card, not a
        // spinner loop.
        for idx in anim_render_failed {
            self.manga_mark_media_unloadable(idx);
        }

        // Evict decoded animations outside the visible range padded by 5 indices.
        let keep_start = vis_start.saturating_sub(5);
        let keep_end = vis_end.saturating_add(5);

        let indices_to_remove: Vec<usize> = self
            .manga_animated_images
            .keys()
            .filter(|&&idx| idx < keep_start || idx > keep_end)
            .copied()
            .collect();

        for idx in indices_to_remove {
            // Park before dropping decoded frames: otherwise a far jump (Home/End, long scroll)
            // resets the placeholder to frame 0 on return even though the tile texture survived.
            self.manga_park_anim(idx);
            self.manga_animated_images.remove(&idx);
            self.manga_anim_preps.remove(&idx);
            self.manga_anim_placeholder_uploads.remove(&idx);
            self.manga_anim_streams.remove(&idx);
            self.manga_anim_stream_done.remove(&idx);
            self.manga_anim_seekbar_total_frames.remove(&idx);
            if self.manga_focused_anim_index == Some(idx) {
                self.manga_focused_anim_index = None;
            }
        }

        needs_repaint
    }
}
