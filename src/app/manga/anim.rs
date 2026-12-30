//! Focused animated-tile lifecycle: async prep, frame streaming/hold, park/resume by path, and
//! placeholder uploads. Also hosts the preload pump's level-triggered demand signal
//! (`manga_refresh_demand_outstanding_with_hints`).

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    fn manga_anim_filter(&self) -> FilterType {
        if self.manga_should_force_triangle_filters() {
            FilterType::Triangle
        } else {
            self.config.gif_resize_filter.to_image_filter()
        }
    }

    /// Animation target side: dynamic-media LOD floored at the cached texture's max dimension
    /// (both clamped by `max_texture_side`), so animation never downsizes below its thumbnail.
    pub(crate) fn manga_anim_target_side(&mut self, idx: usize) -> u32 {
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
        self.manga_target_texture_side_for_dynamic_media(idx, MangaMediaType::AnimatedImage)
            .max(cached_side_floor)
    }

    /// Upload the entry's current frame into its tile texture slot (parked placeholder / first
    /// frame path). Existing slots update in place and mark `manga_anim_updated_this_frame`;
    /// a fresh insert forgets loader indices evicted by the texture cache.
    pub(crate) fn manga_upload_anim_frame_texture(&mut self, ctx: &egui::Context, idx: usize) {
        let target_side = self.manga_anim_target_side(idx);
        let filter = self.manga_anim_filter();
        let policy = base_upload_policy_inputs(self)
            .policy(crate::texture_upload::UploadKind::MangaAnimatedFrame);

        if let Some(img) = self.manga_animated_images.get(&idx) {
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
                filter,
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

    /// True while a focused animation is inside its configured hover-delay window
    /// (preparation deliberately not started yet). The tile spinner covers the wait.
    pub(crate) fn manga_anim_focus_delay_pending(&self, idx: usize) -> bool {
        let delay_ms = self.config.anim_hover_delay_ms;
        delay_ms > 0
            && self.manga_focused_anim_index == Some(idx)
            && matches!(self.manga_anim_focus_since, Some((i, since)) if i == idx && since.elapsed() < std::time::Duration::from_millis(delay_ms as u64))
    }

    /// True while a focused animation's prep is held because a keyboard scroll key is
    /// still held down (see `manga_keyboard_navigation_held`): the tile is frozen on its
    /// thumbnail and owes the user a spinner. Mouse input never holds prep.
    pub(crate) fn manga_anim_input_hold_pending(&self, idx: usize) -> bool {
        self.manga_focused_anim_index == Some(idx)
            && self.manga_anim_keyboard_nav_held
            && !self.manga_anim_preps.contains_key(&idx)
            && !self.manga_anim_streams.contains_key(&idx)
            && self
                .manga_animated_images
                .get(&idx)
                .is_none_or(|img| img.frame_count() <= 1)
    }

    /// True while a streamed resume frame is still past the decoded frontier: playback
    /// holds still (the tile texture keeps showing the parked placeholder frame) until
    /// the stream delivers it, exactly like Solo's `anim_resume_pending` hold. Windowed
    /// GIFs never wait — their resume applies by seeking the window (see below).
    pub(crate) fn manga_anim_resume_awaiting_stream(&self, idx: usize) -> bool {
        let Some(path) = self.image_list.get(idx) else {
            return false;
        };
        let Some(&saved) = self.manga_anim_resume_by_path.get(path) else {
            return false;
        };
        self.manga_animated_images.get(&idx).is_some_and(|img| {
            matches!(
                img.animation_storage,
                crate::image_loader::AnimationStorage::FullyDecoded
            ) && saved >= img.frame_count()
        })
    }

    /// Park a focused animation where it stands: remember its frame (the tile texture already
    /// shows it) so refocusing — or opening Solo — resumes from the same frame, like video
    /// preview resume. Decoded frames stay resident; a later stream restart skips them.
    pub(crate) fn manga_park_anim(&mut self, idx: usize) {
        let Some(path) = self.image_list.get(idx).cloned() else {
            return;
        };
        if let Some(img) = self.manga_animated_images.get(&idx) {
            let frame = img.current_frame_index();
            self.manga_anim_resume_by_path.insert(path, frame);
        }
    }

    /// Jump an entry to its parked frame when that frame is resident. Returns true when
    /// applied now; a frame past the decoded frontier stays pending for the stream drain.
    /// Windowed GIFs park by global frame number, so their resume seeks the window
    /// directly (same seek-cost caveat as a seekbar scrub). Applying queues a placeholder
    /// texture upload via `manga_anim_placeholder_uploads`.
    pub(crate) fn manga_apply_anim_resume(&mut self, idx: usize) -> bool {
        let Some(path) = self.image_list.get(idx).cloned() else {
            return false;
        };
        let Some(&saved) = self.manga_anim_resume_by_path.get(&path) else {
            return false;
        };
        if let Some(img) = self.manga_animated_images.get_mut(&idx) {
            let windowed = matches!(
                img.animation_storage,
                crate::image_loader::AnimationStorage::GifWindow(_)
            );
            if windowed || saved < img.frame_count() {
                img.set_frame(saved);
                self.manga_anim_resume_by_path.remove(&path);
                self.manga_anim_placeholder_uploads.insert(idx);
                return true;
            }
        }
        false
    }

    /// Finalize a pending resume on stream close: consume the saved frame, clamp for fully-decoded
    /// storage, seek windowed GIFs directly, queue placeholder upload; applies nothing if no frames landed.
    pub(crate) fn manga_clamp_anim_resume(&mut self, idx: usize) {
        let Some(path) = self.image_list.get(idx).cloned() else {
            return;
        };
        let Some(saved) = self.manga_anim_resume_by_path.remove(&path) else {
            return;
        };
        if let Some(img) = self.manga_animated_images.get_mut(&idx) {
            if !img.frames.is_empty() {
                let windowed = matches!(
                    img.animation_storage,
                    crate::image_loader::AnimationStorage::GifWindow(_)
                );
                if windowed {
                    img.set_frame(saved);
                } else {
                    img.set_frame(saved.min(img.frame_count() - 1));
                }
                self.manga_anim_placeholder_uploads.insert(idx);
            }
        }
    }

    /// Prepare the focused animation on a worker thread: `animation_stream_kind` picks
    /// first-frame-only (`Streamed`) vs whole-file (`Complete`), errors send `Failed`, one
    /// bounded(1) channel per prep. The tile keeps its thumbnail texture until the prep lands.
    pub(crate) fn manga_spawn_anim_prep(
        &mut self,
        idx: usize,
        path: PathBuf,
        target_side: u32,
        downscale_filter: FilterType,
        gif_filter: FilterType,
    ) {
        let (tx, rx) = crossbeam_channel::bounded::<MangaAnimPrepResult>(1);
        let opts = self.metadata_options();
        crate::async_runtime::spawn_blocking_or_thread("manga-anim-prep", move || {
            let result = match LoadedImage::animation_stream_kind(&path, Some(target_side), &opts) {
                Some(_) => LoadedImage::load_first_frame_only_with_options(
                    &path,
                    Some(target_side),
                    downscale_filter,
                    gif_filter,
                    &opts,
                    true,
                )
                .map(MangaAnimPrepResult::Streamed),
                None => LoadedImage::load_with_max_texture_side_and_options(
                    &path,
                    Some(target_side),
                    downscale_filter,
                    gif_filter,
                    &opts,
                    true,
                    None,
                )
                .map(MangaAnimPrepResult::Complete),
            };
            let _ = tx.send(result.unwrap_or(MangaAnimPrepResult::Failed));
        });
        self.manga_anim_preps.insert(idx, rx);
    }

    /// Apply a landed prep; drop stale results for an already-resident `idx`. `Streamed` starts
    /// the animation stream from `base_frames` (or marks stream done) and applies parked resume;
    /// `Complete` marks stream done (animated: seekbar total + resume; single-frame: memoized in
    /// `manga_anim_failed`); `Failed` keeps an existing thumbnail still or marks unloadable.
    fn manga_apply_anim_prep(&mut self, idx: usize, result: MangaAnimPrepResult) {
        match result {
            MangaAnimPrepResult::Streamed(img) => {
                if self.manga_animated_images.contains_key(&idx) {
                    return;
                }
                let path = img.path.clone();
                let base_frames = img.frame_count();
                self.manga_animated_images.insert(idx, img);
                let target_side = self.manga_anim_target_side(idx);
                let filter = self.manga_anim_filter();
                match LoadedImage::start_streaming_animation_with_options(
                    &path,
                    Some(target_side),
                    filter,
                    &self.metadata_options(),
                    base_frames,
                ) {
                    Some(rx) => {
                        self.manga_anim_streams.insert(idx, rx);
                        self.manga_anim_stream_done.insert(idx, false);
                        self.manga_anim_seekbar_total_frames
                            .entry(idx)
                            .or_insert(base_frames);
                    }
                    None => {
                        self.manga_anim_stream_done.insert(idx, true);
                    }
                }
                self.manga_apply_anim_resume(idx);
            }
            MangaAnimPrepResult::Complete(img) => {
                if self.manga_animated_images.contains_key(&idx) {
                    return;
                }
                let animated = img.is_animated();
                let total_frames = img.frame_count();
                self.manga_animated_images.insert(idx, img);
                self.manga_anim_stream_done.insert(idx, true);
                if animated {
                    self.manga_anim_seekbar_total_frames
                        .insert(idx, total_frames.max(1));
                    self.manga_apply_anim_resume(idx);
                } else {
                    // Single-frame file: keep it as a still instead of retrying.
                    self.manga_anim_seekbar_total_frames.remove(&idx);
                    self.manga_anim_failed.insert(idx);
                }
            }
            MangaAnimPrepResult::Failed => {
                let has_thumbnail = self
                    .image_list
                    .get(idx)
                    .is_some_and(|path| self.manga_texture_cache.contains_for_path(idx, path));
                if has_thumbnail {
                    // Thumbnail exists: only the animation is unavailable, keep the still.
                    self.manga_anim_failed.insert(idx);
                } else {
                    // Nothing drawable: X card, no further decodes.
                    self.manga_mark_media_unloadable(idx);
                }
            }
        }
    }

    /// Land finished animation preparations (a disconnected worker channel counts as failed).
    /// Returns true when anything landed.
    pub(crate) fn manga_drain_anim_preps(&mut self) -> bool {
        let mut landed = false;
        let indices: Vec<usize> = self.manga_anim_preps.keys().copied().collect();
        for idx in indices {
            let Some(rx) = self.manga_anim_preps.get(&idx) else {
                continue;
            };
            match rx.try_recv() {
                Ok(result) => {
                    self.manga_anim_preps.remove(&idx);
                    self.manga_apply_anim_prep(idx, result);
                    landed = true;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.manga_anim_preps.remove(&idx);
                    self.manga_anim_failed.insert(idx);
                    landed = true;
                }
            }
        }
        landed
    }

    /// Drain parked placeholder uploads; indices whose decoded entry was evicted are skipped.
    /// Returns true when the pending set was non-empty (repaint hint), not when an upload ran.
    pub(crate) fn manga_drain_anim_placeholder_uploads(&mut self, ctx: &egui::Context) -> bool {
        if self.manga_anim_placeholder_uploads.is_empty() {
            return false;
        }
        let pending: Vec<usize> = self.manga_anim_placeholder_uploads.drain().collect();
        for idx in pending {
            if self.manga_animated_images.contains_key(&idx) {
                self.manga_upload_anim_frame_texture(ctx, idx);
            }
        }
        true
    }

    /// Outstanding-demand signal for the preload pump: a visible item is neither in flight nor
    /// loaded at the target LOD. Level-triggered, unlike the in-flight backlog counters.
    /// `visible` is the active mode's visible set (masonry, strip or collected fallback).
    /// Cached false needs `!force_recheck`, prior false, no missing textures, zero uploads last
    /// pass, unchanged visible set/target side/list signature/layout, and <50 ms since last check.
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
                // placeholder (level set by a decode that never reached the GPU). Rendered tile
                // textures (cache or live video surface) are the only truth for what is drawn.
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
