//! Painting a single strip/masonry tile.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn draw_manga_item(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        image_rect: egui::Rect,
        navigation_active_for_visible_retry: bool,
    ) -> bool {
        let image_rect = if self.mode().is_masonry() {
            self.masonry_item_display_rect(idx, image_rect)
        } else {
            image_rect
        };
        let gallery_mode = self.mode().is_gallery();
        let play_button_opacity = self.config.manga_play_button_opacity;
        let gallery_fit_rect = |rect: egui::Rect, width: u32, height: u32| -> egui::Rect {
            if width == 0 || height == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
                return rect;
            }
            if !gallery_mode {
                let tex_aspect = width as f32 / height as f32;
                let rect_aspect = rect.width() / rect.height();
                let rel_diff = (tex_aspect - rect_aspect).abs() / tex_aspect.max(rect_aspect);
                // Non-gallery tiles (strip/masonry) normally match their slot aspect within
                // rounding tolerance; only letterbox when fallback/transient dims disagree by
                // >5% so a thumbnail or live video is never visibly squished or stretched.
                if rel_diff <= 0.05 {
                    return rect;
                }
            }
            let fitted = Self::fit_size_preserving_aspect(
                egui::vec2(width as f32, height as f32),
                rect.size(),
            );
            egui::Rect::from_center_size(rect.center(), fitted)
        };
        let mut requested_retry = false;

        let folder_entry = self.image_list.get(idx).cloned().and_then(|path| {
            if self.is_folder_navigation_entry_path(path.as_path()) {
                Some(path)
            } else {
                None
            }
        });

        if let Some(path) = folder_entry.as_ref() {
            self.paint_folder_entry_card(ui, image_rect, path.as_path());

            let preview_only = self.mark_selection_preview_contains(idx)
                && self.mark_visual_for_index(idx).is_none();
            let mark_visual = if preview_only {
                Some(FileMarkVisual::Preview)
            } else {
                self.mark_visual_for_index(idx)
            };
            if let Some(mark_visual) = mark_visual {
                self.paint_marked_item_overlay(ui.painter(), image_rect, mark_visual);
            }

            return false;
        }

        let media_path = self.image_list.get(idx).cloned();
        let probably_animated_by_path = media_path
            .as_ref()
            .is_some_and(|path| self.is_probably_animated_image_path(path.as_path()))
            && !self.manga_anim_failed.contains(&idx);

        let cached_media_type = self
            .manga_loader
            .as_ref()
            .and_then(|loader| loader.get_media_type(idx));

        let is_video = cached_media_type.map_or(false, |mt| mt == MangaMediaType::Video);

        let is_animated_image = cached_media_type
            .map_or(false, |mt| mt == MangaMediaType::AnimatedImage)
            || probably_animated_by_path;

        // Loader media type first; extension is the fallback until the loader classifies it.
        let is_video = is_video
            || self
                .image_list
                .get(idx)
                .map_or(false, |p| is_supported_video(p));

        let retry_media_type = if is_video {
            MangaMediaType::Video
        } else if is_animated_image {
            MangaMediaType::AnimatedImage
        } else {
            MangaMediaType::StaticImage
        };
        let video_playback_runtime_available = !is_video || gstreamer_runtime_available();
        let video_thumbnail_retry_allowed =
            !is_video || video_playback_runtime_available || cfg!(target_os = "windows");
        // Full-source cached texture: skip the 15-bucket LOD scans entirely; the retry
        // targets are the texture's own dims and no upgrade can be pending.
        let (fill_retry_target_side, final_retry_target_side, final_retry_dims) =
            match self.manga_full_source_retry_targets(idx) {
                Some((fill, final_side, dims)) => (fill, final_side, dims),
                None => {
                    let (fill, final_side) =
                        self.manga_retry_target_sides_for_rect(idx, image_rect, retry_media_type);
                    let dims =
                        self.manga_bucket_dimensions_for_side(idx, final_side, image_rect.size());
                    (fill, final_side, dims)
                }
            };

        let video_load_pending = video_playback_runtime_available
            && is_video
            && self.manga_video_load_pending_for_index(idx);
        // The focused-video loading spinner below paints over the thumbnail; the play
        // glyph must yield to it (spinner takes priority over the frozen poster).
        let video_spinner_here = self.config.show_loading_spinners
            && video_load_pending
            && self.manga_focused_video_index == Some(idx)
            && !self.manga_video_texture_matches(idx);

        // Grid tiles autoplay on hover only when the safety gate clears them. A blocked tile
        // paints the X + reason glyph over its poster instead of a play glyph; tiles that
        // already own a resident player (e.g. handed off from solo) are never gated.
        let playback_block =
            if is_video && self.mode().is_masonry() && !self.manga_video_players.contains_key(&idx)
            {
                self.masonry_video_playback_block(idx)
            } else {
                None
            };

        if self.manga_media_is_unloadable(idx) {
            // The file already failed to produce a drawable texture: X card, no request, no
            // spinner. Applies to both unloadable images and permanently failed videos so
            // nothing here touches the loader or keeps spinning.
            self.paint_unloadable_media_placeholder(ui, image_rect, "Can't load");
        } else if is_video {
            if !self.manga_video_texture_matches(idx) {
                self.remove_manga_video_texture(idx);
            }

            let live_video_drawn = if let Some(&(surface_kind, tex_w, tex_h)) =
                self.manga_video_gpu_surfaces.get(&idx)
            {
                let draw_rect = gallery_fit_rect(image_rect, tex_w, tex_h);
                crate::wgpu_shaders::paint_gpu_video_surface(
                    ui.ctx(),
                    ui.painter(),
                    self.wgpu_render_state.as_ref(),
                    surface_kind,
                    crate::wgpu_shaders::VideoSurfaceKey::Manga(idx),
                    draw_rect,
                    0,
                    false,
                    false,
                    self.config.texture_filter_video,
                    egui::Color32::WHITE,
                )
            } else if let Some((texture, tex_w, tex_h)) = self.manga_video_textures.get(&idx) {
                let draw_rect = gallery_fit_rect(image_rect, *tex_w, *tex_h);
                ui.painter().image(
                    texture.id(),
                    draw_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
                true
            } else {
                false
            };

            if live_video_drawn {
                self.manga_texture_missing_since.remove(&idx);

                // The focused tile's subtitles, on the same clock as its frame.
                if self.manga_focused_video_index == Some(idx) {
                    if !self.config.subtitle_exact_ass {
                        self.ass_overlay_renderer.reset();
                        self.manga_ass_overlay_texture = None;
                    }
                    // The video itself may be letterboxed inside the tile: the exact ASS
                    // overlay is positioned against the picture, not the tile.
                    let video_dims = self
                        .manga_video_gpu_surfaces
                        .get(&idx)
                        .map(|(_, width, height)| (*width, *height))
                        .or_else(|| {
                            self.manga_video_textures
                                .get(&idx)
                                .map(|(_, width, height)| (*width, *height))
                        });
                    let video_rect = match video_dims {
                        Some((width, height)) => gallery_fit_rect(image_rect, width, height),
                        None => image_rect,
                    };
                    let (ass, cues) = if let Some(player) = self.manga_video_players.get(&idx) {
                        let clock = self
                            .manga_focused_video_frame_pts
                            .filter(|(frame_idx, _)| *frame_idx == idx)
                            .map(|(_, pts)| pts)
                            .or_else(|| player.displayed_position());
                        let ass = if self.config.subtitle_exact_ass {
                            clock.and_then(|clock| {
                                player
                                    .active_ass_subtitle_payload()
                                    .map(|payload| (payload, clock))
                            })
                        } else {
                            None
                        };
                        let cues = clock
                            .map(|clock| player.active_subtitle_cues(clock))
                            .unwrap_or_default();
                        (ass, cues)
                    } else {
                        (None, Vec::new())
                    };
                    let exact_painted = match ass {
                        Some((payload, clock)) => self.paint_ass_overlay(
                            ui,
                            video_rect,
                            &payload,
                            video_dims.unwrap_or((0, 0)),
                            clock,
                            true,
                        ),
                        None => false,
                    };
                    if !exact_painted {
                        Self::paint_subtitle_overlay(
                            ui,
                            image_rect,
                            &cues,
                            true,
                            self.show_video_controls,
                            &SubtitleOverlayStyle::from_config(&self.config),
                        );
                    }
                }

                // Draw play indicator only when not actively playing (or about to start on next frame).
                let is_playing = self.manga_video_pending_play_after_paint == Some(idx)
                    || self
                        .manga_video_players
                        .get(&idx)
                        .map_or(false, |p| p.is_playing());

                if !is_playing {
                    if let Some(block) = playback_block {
                        Self::paint_tile_playback_blocked_glyph(
                            ui.painter(),
                            image_rect,
                            block.label(),
                        );
                    } else {
                        Self::paint_tile_play_glyph(ui.painter(), image_rect, play_button_opacity);
                    }
                }

                // Ensure a static thumbnail is still cached in `manga_texture_cache` even while
                // the live hover player is active, so moving the cursor away never drops the tile
                // back to a grey placeholder.
                let has_static_thumb = media_path
                    .as_deref()
                    .is_some_and(|path| self.manga_texture_cache.contains_for_path(idx, path));
                if !has_static_thumb && video_thumbnail_retry_allowed {
                    requested_retry |= self.manga_request_retry_for_visible_item(
                        idx,
                        fill_retry_target_side,
                        false,
                        retry_media_type,
                        navigation_active_for_visible_retry,
                    );
                }

                // The transient notice (failed track switch, bus error) of this tile's player,
                // in the same panel the solo surface uses and sized to the tile.
                if self.manga_focused_video_index == Some(idx) {
                    if let Some((title, detail, remaining_seconds)) = self.active_video_notice() {
                        self.paint_transient_video_notice(
                            ui.painter(),
                            image_rect,
                            remaining_seconds,
                            &title,
                            &detail,
                        );
                        ui.ctx().request_repaint_after(Duration::from_millis(16));
                    }
                }
            } else if self.strip_entry_placeholder_matches(idx) {
                // Immediate fallback when entering strip mode from solo-video fullscreen.
                // Keeps only the strip-entry frame visible until manga cache catches up.
                if self.strip_entry_video_texture_matches_placeholder_path() {
                    if let Some((surface_kind, w, h)) = self
                        .solo_video_gpu_surface
                        .filter(|_| self.video_texture.is_none())
                    {
                        let draw_rect = gallery_fit_rect(image_rect, w, h);
                        let _ = crate::wgpu_shaders::paint_gpu_video_surface(
                            ui.ctx(),
                            ui.painter(),
                            self.wgpu_render_state.as_ref(),
                            surface_kind,
                            crate::wgpu_shaders::VideoSurfaceKey::Solo,
                            draw_rect,
                            0,
                            false,
                            false,
                            self.config.texture_filter_video,
                            egui::Color32::WHITE,
                        );
                    } else if let Some(texture) = self.video_texture.as_ref() {
                        let draw_rect = self
                            .video_texture_dims
                            .map(|(w, h)| gallery_fit_rect(image_rect, w, h))
                            .unwrap_or(image_rect);
                        ui.painter().image(
                            texture.id(),
                            draw_rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    } else {
                        ui.painter()
                            .rect_filled(image_rect, 0.0, egui::Color32::from_gray(25));
                        self.manga_paint_placeholder_spinner(ui, idx, image_rect);
                    }
                } else {
                    ui.painter()
                        .rect_filled(image_rect, 0.0, egui::Color32::from_gray(25));
                    self.manga_paint_placeholder_spinner(ui, idx, image_rect);
                }

                if video_thumbnail_retry_allowed {
                    requested_retry |= self.manga_request_retry_for_visible_item(
                        idx,
                        fill_retry_target_side,
                        false,
                        retry_media_type,
                        navigation_active_for_visible_retry,
                    );
                }
            } else if let Some((texture_id, tex_w, tex_h)) =
                self.image_list.get(idx).and_then(|path| {
                    self.manga_texture_cache
                        .get_texture_info_for_path(idx, path)
                })
            {
                // Cached first-frame thumbnail as poster while the live player starts.
                let draw_rect = gallery_fit_rect(image_rect, tex_w, tex_h);
                ui.painter().image(
                    texture_id,
                    draw_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );

                let is_playing = self
                    .manga_video_players
                    .get(&idx)
                    .map_or(false, |p| p.is_playing());

                if !is_playing {
                    if let Some(block) = playback_block {
                        Self::paint_tile_playback_blocked_glyph(
                            ui.painter(),
                            image_rect,
                            block.label(),
                        );
                    } else if !video_spinner_here {
                        // Transparent monochrome play glyph: the tile is a video, not a button.
                        Self::paint_tile_play_glyph(ui.painter(), image_rect, play_button_opacity);
                    }
                }

                let thumbnail_upgrade_pending = video_thumbnail_retry_allowed
                    && self.manga_texture_upgrade_needed_for_index(
                        idx,
                        tex_w,
                        tex_h,
                        final_retry_dims.0,
                        final_retry_dims.1,
                        retry_media_type,
                    );
                if thumbnail_upgrade_pending {
                    // Keep the spinner continuous from placeholder -> low-res -> full quality.
                    self.manga_paint_placeholder_spinner(ui, idx, image_rect);
                    requested_retry |= self.manga_request_retry_for_visible_item(
                        idx,
                        final_retry_target_side,
                        true,
                        retry_media_type,
                        navigation_active_for_visible_retry,
                    );
                } else {
                    self.manga_texture_missing_since.remove(&idx);
                }
            } else {
                // Video not yet loaded: grey placeholder + spinner only, so a loading tile
                // never shows two glyphs at once (no play/clapperboard glyph here).
                ui.painter()
                    .rect_filled(image_rect, 0.0, egui::Color32::from_gray(25));
                if let Some(block) = playback_block {
                    Self::paint_tile_playback_blocked_glyph(
                        ui.painter(),
                        image_rect,
                        block.label(),
                    );
                }
                self.manga_paint_placeholder_spinner(ui, idx, image_rect);

                if video_thumbnail_retry_allowed {
                    self.manga_mark_placeholder_visible(idx);

                    requested_retry |= self.manga_request_retry_for_visible_item(
                        idx,
                        fill_retry_target_side,
                        false,
                        retry_media_type,
                        navigation_active_for_visible_retry,
                    );
                }
            }

            if video_spinner_here {
                let time = ui.input(|i| i.time);
                paint_loading_spinner(ui.painter(), image_rect, time);
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        } else {
            // Image order: single texture -> tiled (lazy tile GPU upload) -> strip-entry
            // placeholder from the solo texture -> grey placeholder + spinner.
            if let Some((texture_id, tex_w, tex_h)) = self.image_list.get(idx).and_then(|path| {
                self.manga_texture_cache
                    .get_texture_info_for_path(idx, path)
            }) {
                let draw_rect = gallery_fit_rect(image_rect, tex_w, tex_h);
                let texture_filter = if is_animated_image {
                    self.config.texture_filter_animated
                } else {
                    self.config.texture_filter_static
                };
                let updated_this_frame = self.manga_anim_updated_this_frame.contains(&idx);
                if !crate::wgpu_shaders::scaling::paint_scaled_image(
                    ui.ctx(),
                    ui.painter(),
                    self.wgpu_render_state.as_ref(),
                    texture_id,
                    Some([tex_w as usize, tex_h as usize]),
                    updated_this_frame,
                    draw_rect,
                    0,
                    false,
                    false,
                    texture_filter,
                    egui::Color32::WHITE,
                ) {
                    ui.painter().image(
                        texture_id,
                        draw_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }

                let texture_upgrade_pending = self.manga_texture_upgrade_needed_for_index(
                    idx,
                    tex_w,
                    tex_h,
                    final_retry_dims.0,
                    final_retry_dims.1,
                    retry_media_type,
                );
                let is_focused_anim = self.manga_focused_anim_index == Some(idx);
                let still_streaming = self
                    .manga_anim_stream_done
                    .get(&idx)
                    .map_or(false, |&done| !done);
                let has_active_stream = self.manga_anim_streams.contains_key(&idx);
                let painted_anim_spinner = self.config.show_loading_spinners
                    && is_focused_anim
                    && (still_streaming
                        || has_active_stream
                        || self.manga_anim_preps.contains_key(&idx)
                        || self.manga_anim_focus_delay_pending(idx)
                        || self.manga_anim_input_hold_pending(idx));
                if painted_anim_spinner {
                    let time = ui.input(|i| i.time);
                    paint_loading_spinner(ui.painter(), image_rect, time);
                    ui.ctx().request_repaint_after(Duration::from_millis(16));
                }

                if is_animated_image {
                    let is_actively_animating = self.manga_focused_anim_index == Some(idx)
                        && !self.gif_paused
                        && self
                            .manga_animated_images
                            .get(&idx)
                            .is_some_and(|img| img.is_animated());

                    if !is_actively_animating && !painted_anim_spinner {
                        Self::paint_tile_play_glyph(ui.painter(), image_rect, play_button_opacity);
                    }
                }

                if texture_upgrade_pending {
                    // Keep the spinner continuous from placeholder -> low-res -> full quality.
                    if !painted_anim_spinner {
                        self.manga_paint_placeholder_spinner(ui, idx, image_rect);
                    }
                    requested_retry |= self.manga_request_retry_for_visible_item(
                        idx,
                        final_retry_target_side,
                        true,
                        retry_media_type,
                        navigation_active_for_visible_retry,
                    );
                } else {
                    self.manga_texture_missing_since.remove(&idx);
                }
            } else if let Some((path, (tex_w, tex_h, tile_height))) =
                media_path.as_deref().and_then(|path| {
                    self.manga_texture_cache
                        .peek_tiled_dimensions_for_path(idx, path)
                        .map(|dims| (path, dims))
                })
            {
                requested_retry |= self.draw_tiled_manga_image_item(
                    ui,
                    idx,
                    path,
                    image_rect,
                    tex_w,
                    tex_h,
                    tile_height,
                    gallery_mode,
                    retry_media_type,
                    final_retry_target_side,
                    final_retry_dims,
                    navigation_active_for_visible_retry,
                );
            } else if self.strip_entry_placeholder_matches(idx) {
                // Immediate fallback when entering strip mode from solo-image fullscreen.
                // Keeps only the strip-entry image visible while manga textures are still loading.
                if self.strip_entry_image_texture_matches_placeholder_path() {
                    if let Some(texture) = self.texture.as_ref() {
                        let draw_rect = self
                            .image_texture_dims
                            .map(|(w, h)| gallery_fit_rect(image_rect, w, h))
                            .unwrap_or(image_rect);
                        let texture_filter = if is_animated_image {
                            self.config.texture_filter_animated
                        } else {
                            self.config.texture_filter_static
                        };
                        if !crate::wgpu_shaders::scaling::paint_scaled_image(
                            ui.ctx(),
                            ui.painter(),
                            self.wgpu_render_state.as_ref(),
                            texture.id(),
                            Some(texture.size()),
                            self.solo_texture_updated_this_frame,
                            draw_rect,
                            0,
                            false,
                            false,
                            texture_filter,
                            egui::Color32::WHITE,
                        ) {
                            ui.painter().image(
                                texture.id(),
                                draw_rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                egui::Color32::WHITE,
                            );
                        }
                    } else {
                        ui.painter()
                            .rect_filled(image_rect, 0.0, egui::Color32::from_gray(30));
                        self.manga_paint_placeholder_spinner(ui, idx, image_rect);
                    }
                } else {
                    ui.painter()
                        .rect_filled(image_rect, 0.0, egui::Color32::from_gray(30));
                    self.manga_paint_placeholder_spinner(ui, idx, image_rect);
                }

                requested_retry |= self.manga_request_retry_for_visible_item(
                    idx,
                    fill_retry_target_side,
                    false,
                    retry_media_type,
                    navigation_active_for_visible_retry,
                );
            } else {
                // Image not loaded yet - an empty placeholder plus the loading spinner. No
                // play glyph while the spinner is up (spinner takes priority).
                ui.painter()
                    .rect_filled(image_rect, 0.0, egui::Color32::from_gray(30));
                let painted_spinner = self.manga_paint_placeholder_spinner(ui, idx, image_rect);

                if is_animated_image && !painted_spinner {
                    Self::paint_tile_play_glyph(ui.painter(), image_rect, play_button_opacity);
                }

                self.manga_mark_placeholder_visible(idx);

                requested_retry |= self.manga_request_retry_for_visible_item(
                    idx,
                    fill_retry_target_side,
                    false,
                    retry_media_type,
                    navigation_active_for_visible_retry,
                );
            }
        }

        let preview_only =
            self.mark_selection_preview_contains(idx) && self.mark_visual_for_index(idx).is_none();
        let mark_visual = if preview_only {
            Some(FileMarkVisual::Preview)
        } else {
            self.mark_visual_for_index(idx)
        };
        if let Some(mark_visual) = mark_visual {
            self.paint_marked_item_overlay(ui.painter(), image_rect, mark_visual);
        }

        requested_retry
    }

    /// Paint a vertically tiled tall image: upload GPU tiles for the strict visible range first,
    /// then the `MANGA_TILE_PREFETCH_MARGIN` margin, under the per-frame
    /// `manga_tile_uploads_left` budget; evict handles outside the padded keep range; paint the
    /// uploaded visible tiles; request a visible retry + spinner while the texture is still below
    /// target. Rects are content-rect-local points (viewport top = 0). Returns whether a visible
    /// retry was requested.
    #[allow(clippy::too_many_arguments)]
    fn draw_tiled_manga_image_item(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        path: &Path,
        image_rect: egui::Rect,
        tex_w: u32,
        tex_h: u32,
        tile_height: u32,
        gallery_mode: bool,
        retry_media_type: MangaMediaType,
        final_retry_target_side: u32,
        final_retry_dims: (u32, u32),
        navigation_active_for_visible_retry: bool,
    ) -> bool {
        let draw_rect = if !gallery_mode || tex_w == 0 || tex_h == 0 {
            image_rect
        } else {
            let fitted = Self::fit_size_preserving_aspect(
                egui::vec2(tex_w as f32, tex_h as f32),
                image_rect.size(),
            );
            egui::Rect::from_center_size(image_rect.center(), fitted)
        };

        let ctx = ui.ctx().clone();
        let viewport_top = 0.0f32;
        let viewport_bottom = ctx.content_rect().height().max(1.0);

        // Tile windows: draw = strict visible; upload = visible + prefetch margin; keep =
        // viewport widened by `MANGA_TILE_EVICT_VIEWPORT_PADDING` viewport heights + margin.
        let strict_visible = visible_tile_range(
            draw_rect.top(),
            draw_rect.height(),
            viewport_top,
            viewport_bottom,
            tex_h,
            tile_height,
            0,
        );
        let upload_range = visible_tile_range(
            draw_rect.top(),
            draw_rect.height(),
            viewport_top,
            viewport_bottom,
            tex_h,
            tile_height,
            Self::MANGA_TILE_PREFETCH_MARGIN,
        );
        let keep_range = eviction_keep_tile_range(
            draw_rect.top(),
            draw_rect.height(),
            viewport_top,
            viewport_bottom,
            tex_h,
            tile_height,
            Self::MANGA_TILE_EVICT_VIEWPORT_PADDING,
            Self::MANGA_TILE_PREFETCH_MARGIN,
        );

        let policy = self.manga_upload_policy(idx, retry_media_type, (tex_w, tile_height));
        let tile_filter = self.config.texture_filter_static;
        let wgpu_render_state = &self.wgpu_render_state;
        let mut uploads_left = self.manga_tile_uploads_left;
        let mut any_pending = false;

        if self
            .manga_texture_cache
            .peek_tiled_for_path(idx, path)
            .is_some()
        {
            self.manga_texture_cache
                .evict_tiled_gpu_handles_except(idx, keep_range.clone());

            {
                let cache = &mut self.manga_texture_cache;
                let mut upload_slot = |tile_idx: usize| {
                    let Some(slot) = cache
                        .peek_tiled_for_path(idx, path)
                        .and_then(|tiled| tiled.slots.get(tile_idx))
                    else {
                        return;
                    };
                    if slot.gpu.is_some() {
                        return;
                    }
                    let slot_w = slot.source.size[0] as u32;
                    let slot_h = slot.source.size[1] as u32;
                    if slot_w == 0 || slot_h == 0 {
                        return;
                    }
                    if uploads_left == 0 {
                        // Budget exhausted: leave the slot for the next frame; repaint below.
                        any_pending = true;
                        return;
                    }
                    let uploaded = crate::texture_upload::upload(
                        &ctx,
                        &format!("manga_{idx}_tile_{tile_idx}"),
                        None,
                        crate::texture_upload::PixelSource::ColorImage(&slot.source),
                        (slot_w, slot_h),
                        &policy,
                    );
                    cache.set_tiled_slot_gpu(idx, path, tile_idx, uploaded.handle);
                    uploads_left -= 1;
                };

                // Prioritize visible tiles before +1 prefetch margin tiles.
                if let Some(ref visible_range) = strict_visible {
                    for tile_idx in visible_range.clone() {
                        upload_slot(tile_idx);
                    }
                }
                if let Some(ref prefetch_range) = upload_range {
                    for tile_idx in prefetch_range.clone() {
                        if strict_visible
                            .as_ref()
                            .is_some_and(|visible_range| visible_range.contains(&tile_idx))
                        {
                            continue;
                        }
                        upload_slot(tile_idx);
                    }
                }
            }

            // Slots with no GPU handle yet paint a grey rect until a later frame uploads them.
            if let (Some(visible_range), Some(tiled)) = (
                strict_visible.as_ref(),
                self.manga_texture_cache.peek_tiled_for_path(idx, path),
            ) {
                let total_h_f = tex_h.max(1) as f64;
                let rect_top_f = draw_rect.top() as f64;
                let rect_h_f = draw_rect.height() as f64;
                let painter = ui.painter();
                let full_uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

                for tile_idx in visible_range.clone() {
                    let Some(slot) = tiled.slots.get(tile_idx) else {
                        continue;
                    };
                    let tile_y0 =
                        (rect_top_f + rect_h_f * (slot.y_start as f64 / total_h_f)) as f32;
                    let tile_y1 = (rect_top_f
                        + rect_h_f * ((slot.y_start + slot.height) as f64 / total_h_f))
                        as f32;
                    let tile_rect = egui::Rect::from_min_max(
                        egui::pos2(draw_rect.left(), tile_y0),
                        egui::pos2(draw_rect.right(), tile_y1),
                    );
                    if let Some(tex) = slot.gpu.as_ref() {
                        if !crate::wgpu_shaders::scaling::paint_scaled_image(
                            &ctx,
                            painter,
                            wgpu_render_state.as_ref(),
                            tex.id(),
                            Some(tex.size()),
                            false,
                            tile_rect,
                            0,
                            false,
                            false,
                            tile_filter,
                            egui::Color32::WHITE,
                        ) {
                            painter.image(tex.id(), tile_rect, full_uv, egui::Color32::WHITE);
                        }
                    } else {
                        painter.rect_filled(tile_rect, 0.0, egui::Color32::from_gray(30));
                    }
                }
            }
        }

        self.manga_tile_uploads_left = uploads_left;
        // Withheld uploads need another frame; `manga_tile_uploads_pending_repaint` also keeps
        // `draw_manga_mode`'s return value true.
        if any_pending {
            self.manga_tile_uploads_pending_repaint = true;
            ctx.request_repaint();
        }

        if self.manga_texture_upgrade_needed_for_index(
            idx,
            tex_w,
            tex_h,
            final_retry_dims.0,
            final_retry_dims.1,
            retry_media_type,
        ) {
            self.manga_paint_placeholder_spinner(ui, idx, image_rect);
            self.manga_request_retry_for_visible_item(
                idx,
                final_retry_target_side,
                true,
                retry_media_type,
                navigation_active_for_visible_retry,
            )
        } else {
            self.manga_texture_missing_since.remove(&idx);
            false
        }
    }
}
