//! Scroll anchors/offsets (top/center/pointer), mode-switch placeholder handoff (GPU surface or
//! texture), zoom-interaction noting, and the full manga runtime-cache clear.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Scroll offset that vertically centers `target_index` in Masonry; `None` outside
    /// Masonry/empty list or when the layout item is missing.
    pub(crate) fn masonry_scroll_offset_for_index_centered(
        &mut self,
        target_index: usize,
    ) -> Option<f32> {
        if !self.mode().is_masonry() || self.image_list.is_empty() {
            return None;
        }

        self.masonry_ensure_layout_cache();
        let item = self.masonry_layout_items.get(target_index).copied()?;
        let zoom = self.zoom.max(0.0001);
        let item_center_y = (item.y + item.height * 0.5) * zoom;
        let max_scroll = (self.manga_total_height() - self.screen_size.y).max(0.0);
        Some((item_center_y - self.screen_size.y * 0.5).clamp(0.0, max_scroll))
    }

    /// Top-of-viewport anchor `(page_index, fraction_within_page)`. Stores a fraction, not a
    /// pixel offset, so lazily discovered page heights keep the same content row pinned.
    /// `None` in solo/empty. Re-apply with `manga_apply_scroll_anchor`.
    pub(crate) fn manga_capture_scroll_anchor(&mut self) -> Option<(usize, f32)> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return None;
        }

        let scroll = self.manga_scroll_offset.max(0.0);
        let idx = self.manga_index_at_y(scroll);
        let start = self.manga_page_start_y(idx);
        let h = self.manga_page_height_cached(idx).max(0.0001);
        let within = (scroll - start).clamp(0.0, h);
        let fraction = (within / h).clamp(0.0, 1.0);
        Some((idx, fraction))
    }

    /// Removal hook for a dropped placeholder: frees the `VideoSurfaceKey::Transition` GPU
    /// surface (texture handles drop with the placeholder).
    pub(crate) fn cleanup_unused_mode_switch_placeholder(
        &self,
        placeholder: &ModeSwitchPlaceholder,
    ) {
        if let ModeSwitchPlaceholderPayload::GpuVideoSurface {
            key: crate::wgpu_shaders::VideoSurfaceKey::Transition,
            ..
        } = placeholder.payload
        {
            if let Some(ref rs) = self.wgpu_render_state {
                crate::wgpu_shaders::remove_gpu_video_surface(
                    rs,
                    crate::wgpu_shaders::VideoSurfaceKey::Transition,
                );
            }
        }
    }

    pub(crate) fn clear_pending_mode_switch_placeholder(&mut self) {
        if let Some(placeholder) = self.pending_mode_switch_placeholder.take() {
            self.cleanup_unused_mode_switch_placeholder(&placeholder);
        }
    }

    /// Build the mode-switch placeholder for item `index` before leaving manga mode, in order: video
    /// GPU surface (moved to `VideoSurfaceKey::Transition`; no wgpu render state counts as done),
    /// video texture, cached image texture, then a downscaled tiled-strip placeholder. Clears first.
    pub(crate) fn prepare_mode_switch_placeholder_from_manga_index(
        &mut self,
        index: usize,
        target_media_type: Option<MediaType>,
    ) {
        self.clear_pending_mode_switch_placeholder();

        let Some(target_media_type) = target_media_type else {
            return;
        };

        if target_media_type == MediaType::Video && self.manga_video_texture_matches(index) {
            if let Some(&(surface_kind, w, h)) = self.manga_video_gpu_surfaces.get(&index) {
                if w > 0 && h > 0 {
                    let moved = self.wgpu_render_state.as_ref().is_none_or(|rs| {
                        crate::wgpu_shaders::move_gpu_video_surface(
                            rs,
                            surface_kind,
                            crate::wgpu_shaders::VideoSurfaceKey::Manga(index),
                            crate::wgpu_shaders::VideoSurfaceKey::Transition,
                        )
                    });
                    if moved {
                        self.manga_video_gpu_surfaces.remove(&index);
                        if !self.manga_video_textures.contains_key(&index) {
                            self.manga_video_texture_paths.remove(&index);
                            self.manga_video_texture_last_used.remove(&index);
                        }
                        let dims = self.manga_item_source_dimensions(index).unwrap_or((w, h));
                        self.pending_mode_switch_placeholder = Some(ModeSwitchPlaceholder {
                            payload: ModeSwitchPlaceholderPayload::GpuVideoSurface {
                                kind: surface_kind,
                                key: crate::wgpu_shaders::VideoSurfaceKey::Transition,
                            },
                            dims,
                            media_type: MediaType::Video,
                        });
                        return;
                    }
                }
            }
            if let Some((texture, w, h)) = self.manga_video_textures.get(&index) {
                if *w > 0 && *h > 0 {
                    let dims = self.manga_item_source_dimensions(index).unwrap_or((*w, *h));
                    self.pending_mode_switch_placeholder = Some(ModeSwitchPlaceholder {
                        payload: ModeSwitchPlaceholderPayload::Texture(texture.clone()),
                        dims,
                        media_type: MediaType::Video,
                    });
                    return;
                }
            }
        }

        if let Some((texture, w, h, manga_media_type)) =
            self.image_list.get(index).and_then(|path| {
                self.manga_texture_cache
                    .get_texture_handle_info_for_path(index, path)
            })
        {
            let compatible = matches!(
                (target_media_type, manga_media_type),
                (MediaType::Image, MangaMediaType::StaticImage)
                    | (MediaType::Image, MangaMediaType::AnimatedImage)
                    | (MediaType::Video, MangaMediaType::Video)
            );

            if compatible && w > 0 && h > 0 {
                let dims = self.manga_item_source_dimensions(index).unwrap_or((w, h));
                self.pending_mode_switch_placeholder = Some(ModeSwitchPlaceholder {
                    payload: ModeSwitchPlaceholderPayload::Texture(texture),
                    dims,
                    media_type: target_media_type,
                });
            }
            return;
        }

        if let Some((texture, dims)) =
            self.build_tiled_strip_mode_switch_placeholder(index, target_media_type)
        {
            self.pending_mode_switch_placeholder = Some(ModeSwitchPlaceholder {
                payload: ModeSwitchPlaceholderPayload::Texture(texture),
                dims,
                media_type: target_media_type,
            });
        }
    }

    /// Aspect-preserved downscaled placeholder from a vertically tiled strip entry. `None` unless
    /// the item has tiled texture + mipmap info, is compatible with `target_media_type`, an egui
    /// context exists, and `tiled_strip_placeholder_image` produced pixels; dims prefer
    /// `manga_item_source_dimensions` over tex dims.
    fn build_tiled_strip_mode_switch_placeholder(
        &self,
        index: usize,
        target_media_type: MediaType,
    ) -> Option<(egui::TextureHandle, (u32, u32))> {
        let path = self.image_list.get(index)?;
        let (tex_w, tex_h, _tile_height) = self
            .manga_texture_cache
            .peek_tiled_dimensions_for_path(index, path.as_path())?;
        if tex_w == 0 || tex_h == 0 {
            return None;
        }
        let (_, _, manga_media_type, _) = self
            .manga_texture_cache
            .peek_texture_mipmap_info_for_path(index, path.as_path())?;
        let compatible = matches!(
            (target_media_type, manga_media_type),
            (MediaType::Image, MangaMediaType::StaticImage)
                | (MediaType::Image, MangaMediaType::AnimatedImage)
                | (MediaType::Video, MangaMediaType::Video)
        );
        if !compatible {
            return None;
        }
        let ctx = self.egui_ctx.clone()?;
        let image = Self::tiled_strip_placeholder_image(
            self.manga_texture_cache
                .peek_tiled_for_path(index, path.as_path())?,
            tex_w,
            tex_h,
        )?;
        let texture = ctx.load_texture(
            format!("strip_tiled_placeholder_{index}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        let dims = self
            .manga_item_source_dimensions(index)
            .unwrap_or((tex_w, tex_h));
        Some((texture, dims))
    }

    /// Downscale a vertically tiled page into one aspect-preserving `ColorImage` capped at 1024
    /// on its longest side (nearest-neighbour resample, gray-30 background where no slot writes).
    /// `None` on zero dims, empty slots, or when no pixel was written.
    pub(crate) fn tiled_strip_placeholder_image(
        tiled: &crate::manga_loader::TiledMangaTexture,
        tex_w: u32,
        tex_h: u32,
    ) -> Option<egui::ColorImage> {
        const TILED_PLACEHOLDER_MAX_SIDE: u32 = 1024;
        if tex_w == 0 || tex_h == 0 || tiled.slots.is_empty() {
            return None;
        }
        let (out_w, out_h) = if tex_w >= tex_h {
            if tex_w <= TILED_PLACEHOLDER_MAX_SIDE {
                (tex_w, tex_h)
            } else {
                let w = TILED_PLACEHOLDER_MAX_SIDE;
                let h = ((tex_h as f64 * w as f64 / tex_w as f64).round() as u32)
                    .clamp(1, TILED_PLACEHOLDER_MAX_SIDE);
                (w, h)
            }
        } else if tex_h <= TILED_PLACEHOLDER_MAX_SIDE {
            (tex_w, tex_h)
        } else {
            let h = TILED_PLACEHOLDER_MAX_SIDE;
            let w = ((tex_w as f64 * h as f64 / tex_h as f64).round() as u32)
                .clamp(1, TILED_PLACEHOLDER_MAX_SIDE);
            (w, h)
        };
        let out_w_usize = out_w as usize;
        let out_h_usize = out_h as usize;
        let mut pixels =
            vec![egui::Color32::from_gray(30); out_w_usize.saturating_mul(out_h_usize)];
        let mut wrote_any = false;
        for slot in &tiled.slots {
            let [src_w, src_h] = slot.source.size;
            if src_w == 0 || src_h == 0 || slot.height == 0 {
                continue;
            }
            let slot_y0 = slot.y_start;
            let slot_y1 = slot.y_start.saturating_add(slot.height).min(tex_h);
            if slot_y1 <= slot_y0 {
                continue;
            }
            let row_start = ((slot_y0 as f64 / tex_h as f64) * out_h as f64).floor() as u32;
            let row_end =
                (((slot_y1 as f64 / tex_h as f64) * out_h as f64).ceil() as u32).min(out_h);
            if row_end <= row_start {
                continue;
            }
            for out_y in row_start..row_end {
                let sy_full = ((out_y as f64 + 0.5) * tex_h as f64 / out_h as f64)
                    .clamp(slot_y0 as f64, (slot_y1 - 1) as f64);
                let src_y = ((sy_full - slot_y0 as f64) * src_h as f64 / slot.height as f64).floor()
                    as usize;
                let src_y = src_y.min(src_h as usize - 1);
                let src_row_start = src_y * src_w as usize;
                let dst_row_start = out_y as usize * out_w_usize;
                for out_x in 0..out_w_usize {
                    let src_x = (((out_x as f64 + 0.5) * src_w as f64 / out_w as f64).floor()
                        as usize)
                        .min(src_w as usize - 1);
                    if let Some(pixel) = slot.source.pixels.get(src_row_start + src_x) {
                        pixels[dst_row_start + out_x] = *pixel;
                        wrote_any = true;
                    }
                }
            }
        }
        if !wrote_any {
            return None;
        }
        Some(egui::ColorImage::new([out_w_usize, out_h_usize], pixels))
    }

    /// Center-of-viewport anchor `(page_index, fraction_within_page)` for zoom stability;
    /// `None` in solo/empty. Re-apply with `manga_apply_center_anchor`.
    pub(crate) fn manga_capture_center_anchor(&mut self) -> Option<(usize, f32)> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return None;
        }

        let center_y = self.manga_scroll_offset.max(0.0) + self.screen_size.y * 0.5;
        let idx = self.manga_index_at_y(center_y);
        let start = self.manga_page_start_y(idx);
        let h = self.manga_page_height_cached(idx).max(0.0001);
        let fraction = ((center_y - start) / h).clamp(0.0, 1.0);
        Some((idx, fraction))
    }

    /// Put the anchor point back at the viewport center, clamped to `[0, max_scroll]`; zeroes
    /// scroll momentum.
    pub(crate) fn manga_apply_center_anchor(&mut self, anchor: (usize, f32)) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }

        let (anchor_idx, anchor_fraction) = anchor;
        if anchor_idx >= self.image_list.len() {
            return;
        }

        let total_height = self.manga_total_height();
        let start_y = self.manga_page_start_y(anchor_idx);
        let anchor_h = self.manga_page_height_cached(anchor_idx).max(0.0001);
        let anchor_abs_y = start_y + anchor_fraction.clamp(0.0, 1.0) * anchor_h;

        // Offset that places the anchor at the viewport center.
        let new_offset = anchor_abs_y - self.screen_size.y * 0.5;

        let max_scroll = (total_height - self.screen_size.y).max(0.0);
        let new_offset = new_offset.clamp(0.0, max_scroll);

        self.manga_scroll_offset = new_offset;
        self.manga_scroll_target = new_offset;
        self.manga_scroll_velocity = 0.0;
    }

    /// Put a top-of-viewport anchor back at the viewport top, preserving in-flight scroll momentum
    /// (velocity + target lead) so async dimension updates don't cancel scrolling. While the wheel
    /// spring is active, wheel overscroll is kept: an already out-of-range offset stays put.
    pub(crate) fn manga_apply_scroll_anchor(&mut self, anchor: (usize, f32)) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }

        let (anchor_idx, anchor_fraction) = anchor;
        if anchor_idx >= self.image_list.len() {
            return;
        }

        let delta_to_target = self.manga_scroll_target - self.manga_scroll_offset;
        let preserved_velocity = self.manga_scroll_velocity;

        let total_height = self.manga_total_height();
        let start_y = self.manga_page_start_y(anchor_idx);
        let anchor_h = self.manga_page_height_cached(anchor_idx).max(0.0001);
        let within = anchor_fraction.clamp(0.0, 1.0) * anchor_h;
        let new_offset = start_y + within;

        let max_scroll = (total_height - self.screen_size.y).max(0.0);
        let effective_offset = if self.manga_wheel_scroll_active {
            let max_overscroll = self.manga_wheel_max_overscroll();
            let base = if self.manga_scroll_offset < 0.0 || self.manga_scroll_offset > max_scroll {
                self.manga_scroll_offset
            } else {
                new_offset
            };
            self.manga_scroll_offset = base.clamp(-max_overscroll, max_scroll + max_overscroll);
            base
        } else {
            let clamped = new_offset.clamp(0.0, max_scroll);
            self.manga_scroll_offset = clamped;
            clamped
        };

        self.manga_scroll_target = (effective_offset + delta_to_target).clamp(0.0, max_scroll);
        self.manga_scroll_velocity = preserved_velocity;
    }

    /// Pointer-anchored zoom capture at `screen_y`: `(page_index, fraction_within_page,
    /// screen_y)`. `None` in solo/empty.
    pub(crate) fn manga_capture_anchor_at_screen_y(
        &mut self,
        screen_y: f32,
    ) -> Option<(usize, f32, f32)> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return None;
        }

        let target_y = self.manga_scroll_offset.max(0.0) + screen_y;
        let idx = self.manga_index_at_y(target_y);
        let start = self.manga_page_start_y(idx);
        let h = self.manga_page_height_cached(idx).max(0.0001);
        let fraction = ((target_y - start) / h).clamp(0.0, 1.0);
        Some((idx, fraction, screen_y))
    }

    /// Put the captured point back at the same `screen_y`, clamped to `[0, max_scroll]`;
    /// zeroes scroll momentum.
    pub(crate) fn manga_apply_anchor_at_screen_y(&mut self, anchor: (usize, f32, f32)) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }

        let (anchor_idx, anchor_fraction, screen_y) = anchor;
        if anchor_idx >= self.image_list.len() {
            return;
        }

        let total_height = self.manga_total_height();
        let start_y = self.manga_page_start_y(anchor_idx);
        let anchor_h = self.manga_page_height_cached(anchor_idx).max(0.0001);
        let anchor_abs_y = start_y + anchor_fraction.clamp(0.0, 1.0) * anchor_h;

        // Offset that places the anchor at screen_y.
        let new_offset = anchor_abs_y - screen_y;

        let max_scroll = (total_height - self.screen_size.y).max(0.0);
        let new_offset = new_offset.clamp(0.0, max_scroll);

        self.manga_scroll_offset = new_offset;
        self.manga_scroll_target = new_offset;
        self.manga_scroll_velocity = 0.0;
    }

    /// Zoom counts as navigation: `masonry_navigation_was_active` keeps the recent-cache budget
    /// (`demand.rs`), and clearing the scheduled quality refine keeps refine work off mid-zoom.
    pub(crate) fn masonry_note_zoom_interaction(&mut self) {
        self.masonry_navigation_was_active = true;
        self.masonry_quality_refine_due_at = None;
        self.masonry_quality_refine_frames_remaining = 0;
    }

    /// Post-direct-zoom bookkeeping: refresh `current_index`, and in Masonry mark the zoom
    /// interaction so deferred heavy work waits.
    pub(crate) fn manga_finish_direct_zoom_change(&mut self) {
        self.manga_update_current_index();
        if self.mode().is_masonry() {
            self.masonry_note_zoom_interaction();
        }
    }

    /// Full runtime-cache reset (textures, loader, video/anim workloads, scroll/upload metrics).
    /// `preserve_dimensions` keeps the loader's dimension cache and its list signature so
    /// strip/Masonry do not re-probe; resume-by-path maps (video/anim) always survive.
    pub(crate) fn clear_manga_runtime_cache(&mut self, preserve_dimensions: bool) {
        self.manga_texture_cache.clear();
        self.masonry_runtime_cache_signature = 0;
        self.clear_masonry_authoritative_dimension_lock();
        self.strip_entry_placeholder_index = None;
        self.strip_entry_placeholder_path = None;
        self.manga_ttv_pending.clear();
        self.manga_ttv_samples_ms.clear();
        self.manga_upload_batch_limit = Self::MANGA_UPLOAD_BATCH_BASE;
        self.manga_cache_target_capacity = Self::MANGA_CACHE_MIN_ENTRIES;
        self.manga_target_texture_side = self.max_texture_side.max(1);
        self.manga_visible_indices_last = 0;
        self.manga_visible_strip_equivalent_last = 0.0;
        self.manga_visible_indices_peak = 0;
        self.manga_pending_loads_peak = 0;
        self.manga_pending_decoded_peak = 0;
        let dropped_mailbox: Vec<DecodedImage> = self.manga_decoded_mailbox.drain(..).collect();
        crate::manga_loader::drop_decoded_batch_off_thread(dropped_mailbox);
        self.last_manga_scroll_tick = None;
        self.manga_scroll_just_woke_from_idle = false;
        self.manga_scroll_frame_dt_s = None;
        self.last_manga_wheel_input_at = None;
        self.last_manga_nav_active_at = None;
        self.manga_deferred_mipmap_wake_at = None;
        self.manga_last_upload_vsync_paced = false;
        self.manga_strip_deferred_dim_min_idx = None;
        self.manga_visible_mipmap_upgrade_pending = false;
        self.manga_demand_last_visible.clear();
        self.masonry_navigation_was_active = false;
        self.masonry_quality_refine_due_at = None;
        self.masonry_quality_refine_frames_remaining = 0;

        // Reset the loader: dimension cache kept only when `preserve_dimensions`.
        if let Some(ref mut loader) = self.manga_loader {
            if preserve_dimensions {
                loader.clear_preserving_dimensions();
            } else {
                loader.clear();
            }
        }
        if !preserve_dimensions {
            self.manga_dimension_cache_list_signature = 0;
            self.strip_dim_warmup_complete = false;
            self.strip_dim_warmup_list_signature = 0;
            self.strip_dim_warmup_cursor = 0;
        }

        // Clear manga video players and textures
        self.clear_manga_runtime_workloads();
        self.clear_manga_video_textures();
        self.manga_video_preview_resume_secs.clear();

        // Park every resident animation at its current frame before dropping the
        // decoded frames: the resume-by-path entries below survive this clear, but
        // only if they are written first (cold strip->Solo used to restart at 0).
        let park_indices: Vec<usize> = self.manga_animated_images.keys().copied().collect();
        for idx in park_indices {
            self.manga_park_anim(idx);
        }
        // Clear animated images and streaming state
        self.manga_animated_images.clear();
        self.manga_anim_failed.clear();
        self.manga_anim_seekbar_total_frames.clear();
        // (Resume-by-path intentionally survives runtime-cache clears, like video's.)
        self.manga_anim_preps.clear();
        self.manga_anim_placeholder_uploads.clear();

        self.reset_masonry_metadata_preload();
    }
}
