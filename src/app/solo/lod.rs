//! Solo-mode LOD target-side computation.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn solo_viewport_size_for_lod(&self) -> egui::Vec2 {
        let viewport = if self.mode().is_fullscreen() {
            self.screen_size
        } else {
            Self::floating_monitor_bounds_for_layout(
                None,
                self.screen_size,
                self.last_known_monitor_size,
            )
        };

        egui::vec2(viewport.x.max(1.0), viewport.y.max(1.0))
    }

    pub(crate) fn solo_expected_display_size_for_path(
        &self,
        path: &PathBuf,
        media_type: MediaType,
        allow_sync_image_probe: bool,
    ) -> egui::Vec2 {
        let dims = self.solo_known_media_dimensions(path, media_type, allow_sync_image_probe);
        self.solo_expected_display_size_for_dims(dims, path)
    }

    /// Same as [`Self::solo_expected_display_size_for_path`] for dimensions the caller already
    /// fetched: the LOD path must not pay a second lookup for the same file.
    pub(crate) fn solo_expected_display_size_for_dims(
        &self,
        source_dims: Option<(u32, u32)>,
        path: &PathBuf,
    ) -> egui::Vec2 {
        let viewport = self.solo_viewport_size_for_lod();
        let Some((img_w_u, img_h_u)) = source_dims else {
            return viewport;
        };

        let img_w = img_w_u as f32;
        let img_h = img_h_u as f32;
        if img_w <= 0.0 || img_h <= 0.0 {
            return viewport;
        }

        let zoom = if self.mode().is_fullscreen() {
            let force_fit = self.strip_open_force_fit_path.as_ref() == Some(path);
            let saved_zoom = if force_fit {
                None
            } else {
                self.fullscreen_view_states
                    .get(path)
                    .map(|state| state.zoom.max(state.zoom_target))
            };

            saved_zoom.unwrap_or_else(|| {
                self.fit_zoom_for_target_bounds(viewport, egui::vec2(img_w, img_h))
            })
        } else {
            self.floating_layout_size_for_media(img_w, img_h, viewport)
                .map(|(zoom, _)| zoom)
                .unwrap_or(1.0)
        };

        egui::vec2((img_w * zoom).max(1.0), (img_h * zoom).max(1.0))
    }

    pub(crate) fn solo_quantize_target_texture_side(
        &self,
        target_texture_side: u32,
        source_dims: Option<(u32, u32)>,
    ) -> u32 {
        Self::solo_quantize_target_texture_side_pure(
            target_texture_side,
            source_dims,
            self.max_texture_side,
        )
    }

    /// Pure form of [`Self::solo_quantize_target_texture_side`] for callers without a viewer
    /// (the startup image prewarm thread, which assumes [`crate::app::startup_prewarm::ASSUMED_MAX_TEX_SIDE`]).
    pub(crate) fn solo_quantize_target_texture_side_pure(
        target_texture_side: u32,
        source_dims: Option<(u32, u32)>,
        max_texture_side: u32,
    ) -> u32 {
        let max_side = max_texture_side.max(1);
        let source_long = source_dims
            .map(|(width, height)| width.max(height).max(1))
            .unwrap_or(max_side);
        let target = target_texture_side.max(1).min(max_side).min(source_long);

        let mut last_candidate = 0u32;
        for &bucket in LOD_SIDE_BUCKETS {
            let candidate = bucket.min(max_side).min(source_long);
            if candidate == 0 || candidate == last_candidate {
                continue;
            }
            last_candidate = candidate;

            if candidate >= target {
                return candidate;
            }
        }

        source_long.min(max_side).max(1)
    }

    /// Solo-mode LOD target scale from the screen width (the non-masonry branch of
    /// `manga_lod_target_scale_factor`).
    pub(crate) fn solo_lod_target_scale(screen_width: f32) -> f32 {
        if screen_width >= 3200.0 {
            1.06
        } else if screen_width >= 2560.0 {
            1.03
        } else {
            1.0
        }
    }

    /// Dynamic texture-side target for a solo display whose longest on-screen side is
    /// `item_screen_max_side`: the solo-mode form of
    /// `manga_strip_target_texture_side_from_display_side`.
    pub(crate) fn solo_target_texture_side_for_display_max(
        item_screen_max_side: f32,
        screen_width: f32,
        max_texture_side: u32,
    ) -> u32 {
        let max_side = max_texture_side.max(1);
        let scaled = (item_screen_max_side.max(1.0)
            * Self::MANGA_DYNAMIC_TARGET_OVERSCAN
            * Self::solo_lod_target_scale(screen_width))
        .ceil() as u32;
        scaled.clamp(Self::MANGA_DYNAMIC_TARGET_MIN_SIDE.min(max_side), max_side)
    }

    /// The solo floating-mode texture side requested for an image with the given display
    /// dimensions: the window fit ([`Self::floating_layout_size_for_media_bounds`]) gives the
    /// on-screen size, [`Self::solo_target_texture_side_for_display_max`] the LOD target and
    /// [`Self::solo_quantize_target_texture_side_pure`] the bucket. Shared by the live viewer
    /// and the startup prewarm thread, which runs before any viewer exists.
    pub(crate) fn solo_floating_image_target_texture_side(
        source_dims: Option<(u32, u32)>,
        monitor_bounds: egui::Vec2,
        screen_width: f32,
        max_texture_side: u32,
    ) -> u32 {
        let viewport = egui::vec2(monitor_bounds.x.max(1.0), monitor_bounds.y.max(1.0));
        let display_size = match source_dims {
            Some((img_w_u, img_h_u)) if img_w_u > 0 && img_h_u > 0 => {
                let img_w = img_w_u as f32;
                let img_h = img_h_u as f32;
                let zoom = Self::floating_layout_size_for_media_bounds(img_w, img_h, viewport)
                    .map(|(zoom, _)| zoom)
                    .unwrap_or(1.0);
                egui::vec2((img_w * zoom).max(1.0), (img_h * zoom).max(1.0))
            }
            _ => viewport,
        };
        let target = Self::solo_target_texture_side_for_display_max(
            display_size.x.max(display_size.y),
            screen_width,
            max_texture_side,
        );
        Self::solo_quantize_target_texture_side_pure(target, source_dims, max_texture_side)
    }

    pub(crate) fn solo_target_texture_side_for_path(
        &self,
        path: &PathBuf,
        media_type: MediaType,
        allow_sync_image_probe: bool,
    ) -> u32 {
        let source_dims =
            self.solo_known_media_dimensions(path, media_type, allow_sync_image_probe);
        self.solo_target_texture_side_for_dims(source_dims, path)
    }

    pub(crate) fn solo_target_texture_side_for_dims(
        &self,
        source_dims: Option<(u32, u32)>,
        path: &PathBuf,
    ) -> u32 {
        let display_size = self.solo_expected_display_size_for_dims(source_dims, path);
        let target = self
            .manga_strip_target_texture_side_from_display_side(display_size.x.max(display_size.y));
        self.solo_quantize_target_texture_side(target, source_dims)
    }

    pub(crate) fn solo_lod_display_size_for_zoom(
        source_dims: (u32, u32),
        zoom: f32,
        zoom_target: f32,
    ) -> egui::Vec2 {
        let scale = zoom.max(zoom_target).max(0.0001);
        egui::vec2(
            (source_dims.0 as f32 * scale).max(1.0),
            (source_dims.1 as f32 * scale).max(1.0),
        )
    }

    pub(crate) fn solo_target_texture_side_for_current_zoom(&self, path: &PathBuf) -> Option<u32> {
        let source_dims = self
            .solo_known_media_dimensions(path, MediaType::Image, false)
            .or_else(|| self.image.as_ref().map(|img| img.display_dimensions()))?;
        Some(self.solo_target_texture_side_for_current_zoom_with_dimensions(source_dims))
    }

    pub(crate) fn solo_target_texture_side_for_current_zoom_with_dimensions(
        &self,
        source_dims: (u32, u32),
    ) -> u32 {
        let display_size =
            Self::solo_lod_display_size_for_zoom(source_dims, self.zoom, self.zoom_target);
        let target = self
            .manga_strip_target_texture_side_from_display_side(display_size.x.max(display_size.y));

        self.solo_quantize_target_texture_side(target, Some(source_dims))
    }

    pub(crate) fn solo_image_load_completion_should_apply_layout(
        preserve_view_on_complete: bool,
    ) -> bool {
        !preserve_view_on_complete
    }

    pub(crate) fn solo_image_load_texture_side(target_lod_side: u32, max_texture_side: u32) -> u32 {
        let max_texture_side = max_texture_side.max(1);
        if target_lod_side > 0 {
            target_lod_side.min(max_texture_side).max(1)
        } else {
            max_texture_side
        }
    }

    pub(crate) fn solo_image_lod_refresh_target_side(
        current_texture_dims: Option<(u32, u32)>,
        desired_target_side: u32,
        pending_target_side: Option<u32>,
    ) -> Option<u32> {
        let desired_target_side = desired_target_side.max(1);
        if pending_target_side.is_some_and(|pending| pending >= desired_target_side) {
            return None;
        }

        let current_side = current_texture_dims
            .map(|(width, height)| width.max(height))
            .unwrap_or(0);
        (current_side < desired_target_side).then_some(desired_target_side)
    }

    pub(crate) fn solo_decode_failure_key(&self, path: &Path) -> (PathBuf, u16) {
        (path.to_path_buf(), self.metadata_options().options_mask())
    }

    pub(crate) fn solo_decode_is_known_failed(&self, path: &Path) -> bool {
        self.failed_decode_memo
            .contains(&self.solo_decode_failure_key(path))
    }

    pub(crate) fn memoize_solo_decode_failure(&mut self, path: &Path) {
        let key = self.solo_decode_failure_key(path);
        self.failed_decode_memo.insert(key);
    }

    pub(crate) fn clear_solo_decode_failure(&mut self, path: &Path) {
        let key = self.solo_decode_failure_key(path);
        self.failed_decode_memo.remove(&key);
    }

    pub(crate) fn clear_solo_decode_failures(&mut self) {
        self.failed_decode_memo.clear();
    }

    /// Texture sides worth looking up for `desired_side`, smallest first: every LOD bucket
    /// that already covers it, then the GPU ceiling.
    pub(crate) fn solo_lod_candidate_sides(desired_side: u32, max_texture_side: u32) -> Vec<u32> {
        let desired = desired_side.max(1);
        let max_side = max_texture_side.max(1);
        let mut sides: Vec<u32> = LOD_SIDE_BUCKETS
            .iter()
            .copied()
            .filter(|&side| side >= desired && side <= max_side)
            .collect();
        sides.push(max_side);
        sides.sort_unstable();
        sides.dedup();
        sides
    }

    /// A decoded frame already at least as sharp as `desired_side`, if one is cached.
    pub(crate) fn solo_lod_reusable_cached_side(
        &self,
        path: &Path,
        desired_side: u32,
    ) -> Option<u32> {
        let desired = desired_side.max(1);
        Self::solo_lod_candidate_sides(desired, self.max_texture_side)
            .into_iter()
            .find(|&side| {
                let key =
                    crate::cache_key::key(path, crate::cache_key::KeyScope::TextureSide(side))
                        .unwrap_or_default();
                self.decoded_image_cache.get(&key).is_some_and(|cached| {
                    cached.first_frame.width.max(cached.first_frame.height) >= desired
                })
            })
    }

    pub(crate) fn maybe_refresh_current_solo_image_lod(&mut self) {
        if self.mode().is_manga()
            || self.current_media_type != Some(MediaType::Image)
            || self.retained_media_placeholder_visible
        {
            // During a retained placeholder `image_texture_dims` holds the placeholder's
            // display dimensions, not the current image's texel dimensions.
            return;
        }

        let Some(path) = self.image_list.get(self.current_index).cloned() else {
            return;
        };

        // A file that already failed to decode must not be resubmitted on every zoom tick.
        if self.solo_decode_is_known_failed(&path) {
            return;
        }

        let Some((current_texture_dims, is_animated)) = self.image.as_ref().and_then(|img| {
            if img.path != path {
                return None;
            }

            let frame = img.current_frame_data();
            Some((
                self.image_texture_dims
                    .or(Some((frame.width, frame.height))),
                img.is_animated(),
            ))
        }) else {
            return;
        };

        if is_animated {
            return;
        }

        let Some(target_side) = self.solo_target_texture_side_for_current_zoom(&path) else {
            return;
        };
        let pending_target_side = self.pending_media_load.as_ref().and_then(|pending| {
            (pending.kind == PendingMediaLoadKind::Image && pending.path == path)
                .then_some(pending.max_texture_side)
                .flatten()
        });
        let Some(refresh_side) = Self::solo_image_lod_refresh_target_side(
            current_texture_dims,
            target_side,
            pending_target_side,
        ) else {
            return;
        };

        // One demosaic per RAW, at the GPU ceiling: stepping 1024 -> 2048 -> 4096 -> 8192
        // through LibRaw during a zoom is minutes of CPU for pixels already on screen.
        let refresh_side = if crate::image_loader::is_raw_image(path.as_path()) {
            self.max_texture_side.max(refresh_side).max(1)
        } else {
            refresh_side
        };
        // Any cached frame at least as sharp as the target is reused as-is.
        let refresh_side = self
            .solo_lod_reusable_cached_side(&path, refresh_side)
            .unwrap_or(refresh_side);

        let downscale_filter = self.config.downscale_filter.to_image_filter();
        let gif_filter = self.config.gif_resize_filter.to_image_filter();
        let preserve_view_on_complete = !self.mode().is_fullscreen();
        if self.try_load_image_from_decoded_cache(
            &path,
            refresh_side,
            gif_filter,
            preserve_view_on_complete,
        ) {
            if self.pending_media_load.as_ref().is_some_and(|pending| {
                pending.kind == PendingMediaLoadKind::Image
                    && pending.path == path
                    && pending.max_texture_side.unwrap_or(0) < refresh_side
            }) {
                self.pending_media_load = None;
            }
            self.schedule_solo_probe_window(&path, Some(MediaType::Image));
            return;
        }

        self.start_async_image_lod_refresh(
            path,
            refresh_side,
            downscale_filter,
            gif_filter,
            preserve_view_on_complete,
        );
    }

    pub(crate) fn solo_visible_item_equivalent_for_path(
        &self,
        path: &PathBuf,
        media_type: MediaType,
        allow_sync_image_probe: bool,
    ) -> f32 {
        let viewport = self.solo_viewport_size_for_lod();
        let dims = if allow_sync_image_probe {
            self.solo_known_media_dimensions(path, media_type, true)
        } else {
            // Window sizing runs on the frame path: a RAM miss must only fall back to the
            // viewport, never queue/block a dimension probe from inside the lookup.
            self.solo_known_media_dimensions_cached(path, media_type)
        };
        let display_size = self.solo_expected_display_size_for_dims(dims, path);
        (viewport.y / display_size.y.max(1.0)).max(1.0)
    }

    pub(crate) fn solo_probe_window_counts_for_path(
        &self,
        path: &PathBuf,
        media_type: Option<MediaType>,
    ) -> (usize, usize) {
        let visible_item_equivalent = media_type
            .or_else(|| get_media_type(path))
            .map(|kind| self.solo_visible_item_equivalent_for_path(path, kind, false))
            .unwrap_or(1.0);

        self.manga_strip_preload_window_counts(visible_item_equivalent)
    }

    pub(crate) fn solo_current_display_min_side(&self) -> f32 {
        let current_display = if matches!(self.current_media_type, Some(MediaType::Image)) {
            self.image_display_size_at_zoom()
        } else if let Some((width, height)) = self.media_display_dimensions() {
            Some(egui::vec2(
                width as f32 * self.zoom.max(0.0001),
                height as f32 * self.zoom.max(0.0001),
            ))
        } else {
            self.image_list.get(self.current_index).and_then(|path| {
                self.current_media_type.map(|media_type| {
                    self.solo_expected_display_size_for_path(path, media_type, false)
                })
            })
        };

        current_display
            .map(|size| size.x.min(size.y).max(1.0))
            .unwrap_or_else(|| {
                let viewport = self.solo_viewport_size_for_lod();
                viewport.x.min(viewport.y).max(1.0)
            })
    }

    /// Display-side min dimension the current image is expected to have once the layout queued
    /// for this frame runs.
    ///
    /// `update_texture` uploads before `apply_image_changed_layout`, so on the frame a new image
    /// arrives `self.zoom` still holds the previous view's zoom (1.0 at startup). The upload
    /// policy would then skip mipmaps on a fitted large image, and the next frame would pay for
    /// a second full texture upload. Returns `None` when no layout is pending or its zoom cannot
    /// be predicted here (transition/parked states), leaving the live zoom in charge.
    pub(crate) fn solo_pending_layout_display_min_side(&self, ctx: &egui::Context) -> Option<f32> {
        if !(self.image_changed || self.pending_media_layout) || !self.mode().is_solo() {
            return None;
        }
        if self
            .pending_floating_layout
            .is_some_and(|pending| pending.from_strip_exit)
        {
            return None;
        }
        if !self.mode().is_fullscreen() && self.toggle_fullscreen {
            return None;
        }
        // Prefer the decoded image the texture upload is about to use: while a retained
        // placeholder is still visible, `media_display_dimensions` reports the placeholder's
        // size, but by the time the layout runs the upload has handed the view over to this image.
        let dims = self
            .image
            .as_ref()
            .map(|img| img.display_dimensions())
            .or_else(|| self.media_display_dimensions())?;
        let media = egui::vec2(dims.0 as f32, dims.1 as f32);
        if media.x <= 0.0 || media.y <= 0.0 {
            return None;
        }

        let zoom = if self.mode_state.force_floating_layout_once() {
            if self.current_window_is_maximized(ctx) {
                return None;
            }
            self.solo_floating_layout_swap_zoom(ctx, media)?
        } else if self.mode().is_fullscreen() {
            if self.mode_state.titlebar_pending_restore_layout().is_some() {
                return None;
            }
            let path = self.image_list.get(self.current_index)?;
            let force_fit = self.strip_open_force_fit_path.as_ref() == Some(path);
            // Same precedence as `apply_fullscreen_layout_for_current_image`.
            let parked_zoom = if self.restore_parked_fullscreen_view_pending {
                self.parked_fullscreen_view
                    .as_ref()
                    .filter(|(parked_path, _)| parked_path == path)
                    .map(|(_, state)| state.zoom)
            } else {
                None
            };
            let pending_zoom = if force_fit {
                None
            } else {
                self.pending_floating_fullscreen_view_state
                    .map(|state| state.zoom)
            };
            let saved_zoom = if force_fit || !self.config.fullscreen_remember_view_state_in_ram {
                None
            } else {
                self.fullscreen_view_states
                    .get(path)
                    .map(|state| state.zoom)
            };
            parked_zoom
                .or(pending_zoom)
                .or(saved_zoom)
                .unwrap_or_else(|| {
                    self.fit_zoom_for_target_bounds(self.fullscreen_fit_target_bounds(ctx), media)
                })
        } else if self.current_window_is_maximized(ctx) {
            let available = self.maximized_layout_bounds(ctx);
            self.fit_zoom_for_target_height(available.y.max(1.0), media.y)
        } else {
            self.solo_floating_layout_swap_zoom(ctx, media)?
        };

        let display = media * zoom;
        Some(display.x.min(display.y).max(1.0))
    }

    /// Zoom that `apply_floating_layout_for_media_swap` will apply to the current image.
    fn solo_floating_layout_swap_zoom(
        &self,
        ctx: &egui::Context,
        media: egui::Vec2,
    ) -> Option<f32> {
        // `apply_floating_layout_for_current_image_inner` leaves the zoom untouched when the
        // window is parked or when no viewport rectangle is available to fit into.
        if self.viewer_window_hidden {
            return None;
        }
        if self.restore_viewer_size_pending {
            let inner =
                ctx.input(|input| input.raw.viewport().inner_rect.map(|rect| rect.size()))?;
            return Some(self.fit_zoom_for_target_bounds(inner, media));
        }
        let monitor = self.monitor_size_points(ctx);
        if !self.config.floating_mode_remember_position {
            return self
                .floating_layout_size_for_media(media.x, media.y, monitor)
                .map(|(zoom, _)| zoom);
        }
        // `floating_layout_target_for_current_image` uses the media's own size as the cap when
        // the first floating layout has not stored one yet.
        let cap = self.floating_size_cap.unwrap_or(media);
        Self::floating_layout_size_for_media_capped(media.x, media.y, monitor, cap)
            .map(|(zoom, _)| zoom)
    }

    pub(crate) fn solo_video_thumbnail_policy(&self) -> crate::texture_upload::UploadPolicy {
        let mut inputs = base_upload_policy_inputs(self);
        inputs.display_min_side = self.solo_current_display_min_side();
        inputs.policy(crate::texture_upload::UploadKind::VideoThumbnail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_image_target_texture_side_uses_shared_lod_buckets() {
        let monitor = egui::vec2(1920.0, 1080.0);
        // 24 MP 6000x4000 fitted into 1920x1080: display max ~1620 px, target 1620*1.35=2187
        // -> next LOD bucket 2560 on both the assumed and a real adapter ceiling.
        let side = ImageViewer::solo_floating_image_target_texture_side(
            Some((6000, 4000)),
            monitor,
            monitor.x,
            crate::app::startup_prewarm::ASSUMED_MAX_TEX_SIDE,
        );
        assert_eq!(side, 2560);
        assert_eq!(
            side,
            ImageViewer::solo_floating_image_target_texture_side(
                Some((6000, 4000)),
                monitor,
                monitor.x,
                16384
            )
        );

        // A small image that fits 1:1 at startup keeps its own long side.
        let side = ImageViewer::solo_floating_image_target_texture_side(
            Some((640, 480)),
            monitor,
            monitor.x,
            crate::app::startup_prewarm::ASSUMED_MAX_TEX_SIDE,
        );
        assert_eq!(side, 640);

        // Missing dimensions fall back to the viewport, matching the live probe-failure path.
        let side = ImageViewer::solo_floating_image_target_texture_side(
            None,
            monitor,
            monitor.x,
            crate::app::startup_prewarm::ASSUMED_MAX_TEX_SIDE,
        );
        assert_eq!(
            side,
            ImageViewer::solo_floating_image_target_texture_side(None, monitor, monitor.x, 16384)
        );
    }
}
