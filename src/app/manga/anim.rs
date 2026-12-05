//! Animated tile texture updates.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn manga_reset_anim_to_first_frame(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        stream_done: bool,
    ) {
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
        let reset_filter = if self.manga_should_force_triangle_filters() {
            FilterType::Triangle
        } else {
            self.config.gif_resize_filter.to_image_filter()
        };
        let policy = base_upload_policy_inputs(self)
            .policy(crate::texture_upload::UploadKind::MangaAnimatedFrame);

        if let Some(img) = self.manga_animated_images.get_mut(&idx) {
            if !stream_done && img.frame_count() > 1 {
                img.trim_streamed_frames_to_first();
            }
            img.reset_animation_to_first_frame();
            img.last_frame_time = Instant::now();

            // Force the texture back to the first frame so off-focus items stay static.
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
                reset_filter,
                &policy,
            );
            let was_existing_slot = slot.is_some();
            if let Some(path) = entry_path.as_deref().filter(|_| was_existing_slot) {
                self.manga_anim_updated_this_frame.insert(idx);
                let _ = self
                    .manga_texture_cache
                    .update_texture(idx, path, uploaded.handle, w, h);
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
        }
    }

    /// Outstanding-demand signal for the preload pump: a visible item is neither in flight nor
    /// loaded at the target LOD. Level-triggered, unlike the in-flight backlog counters.
    /// `visible` is the active mode's visible set (masonry, strip or collected fallback).
    pub(crate) fn manga_refresh_demand_outstanding_with_hints(
        &mut self,
        visible: Option<&[usize]>,
        force_recheck: bool,
    ) -> bool {
        let outstanding = if self.mode().is_solo() || self.image_list.is_empty() {
            self.manga_demand_last_visible.clear();
            false
        } else {
            let mut scratch_owned = None;
            let indices: &[usize] = match visible {
                Some(indices) => indices,
                None => {
                    let mut buf = std::mem::take(&mut self.manga_visible_indices_scratch);
                    self.manga_collect_visible_indices_into(&mut buf);
                    scratch_owned = Some(buf);
                    scratch_owned.as_deref().unwrap_or(&[])
                }
            };

            let layout = self.mode().layout();
            let same_visible_set = !force_recheck
                && !self.manga_demand_outstanding
                && self.manga_texture_missing_since.is_empty()
                && self.manga_uploads_last_pass == 0
                && self.manga_demand_last_target_side == self.manga_target_texture_side
                && self.manga_demand_last_list_signature == self.image_list_signature
                && self.manga_demand_last_layout == layout
                && self.manga_demand_last_checked_at.elapsed() < Duration::from_millis(50)
                && indices == self.manga_demand_last_visible.as_slice();

            let result = if same_visible_set {
                false
            } else {
                crate::diag::note_stage("preload_pump");
                // Re-key the decode queue from the visible set this frame drew: the visible band
                // stays first even between throttled preload passes.
                self.manga_retarget_pending_loads(indices);
                self.manga_refresh_unloadable_media();
                let bookkeeping = self.manga_loader.as_ref().is_some_and(|loader| {
                    loader.demand_outstanding(
                        &self.image_list,
                        indices,
                        self.max_texture_side,
                        self.manga_target_texture_side,
                    )
                });
                // Loader bookkeeping alone can read "satisfied" forever while the tile renders a
                // placeholder (level set by a decode that never reached the GPU). The texture cache
                // is the only truth for what is actually drawn.
                let missing = self.manga_repair_visible_textures(indices);

                self.manga_demand_last_visible.clear();
                self.manga_demand_last_visible.extend_from_slice(indices);
                self.manga_demand_last_target_side = self.manga_target_texture_side;
                self.manga_demand_last_list_signature = self.image_list_signature;
                self.manga_demand_last_layout = layout;
                self.manga_demand_last_checked_at = Instant::now();

                // A tile waiting out a gate backoff (or a video revive window) is not issuable
                // demand: `demand_outstanding` reports it as settled and the parked loop is woken by
                // `manga_probe_blocked_wake` / `manga_video_revive_wake` at the exact deadline.
                bookkeeping || missing
            };

            if let Some(buf) = scratch_owned {
                self.manga_visible_indices_scratch = buf;
            }
            result
        };
        self.manga_demand_outstanding = outstanding;
        outstanding
    }
}
