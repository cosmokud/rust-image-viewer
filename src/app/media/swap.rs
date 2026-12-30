//! Visible-frame placeholder retention across media swaps, view freeze/reset, and solo texture-cache LRU.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn has_resident_masonry_runtime_cache(&self) -> bool {
        self.masonry_runtime_cache_signature != 0
            && self.masonry_runtime_cache_signature == self.image_list_signature
            && (self.manga_dimension_cache_list_signature == self.image_list_signature
                || !self.manga_texture_cache.is_empty())
    }

    pub(crate) fn can_reuse_preserved_masonry_layout(&self) -> bool {
        self.mode().is_grid()
            && self.masonry_layout_valid
            && self.masonry_layout_is_gallery == self.mode().is_gallery()
            && !self.masonry_layout_items.is_empty()
            && self.masonry_layout_list_signature == self.image_list_signature
            && self.manga_dimension_cache_list_signature == self.image_list_signature
    }

    /// Any supported target retains the visible frame; unsupported (`None`) does not.
    pub(crate) fn retain_visible_media_placeholder_for_swap(
        _is_fullscreen: bool,
        target_media_type: Option<MediaType>,
    ) -> bool {
        target_media_type.is_some()
    }

    /// Captures whatever is visibly on screen right now (image frame or video frame/surface),
    /// independent of the media type being loaded next. Used to keep the previous file visible
    /// while next/previous navigation loads the replacement in the background.
    pub(crate) fn capture_current_media_placeholder(&self) -> Option<ModeSwitchPlaceholder> {
        if let Some(tex) = self.video_texture.as_ref() {
            let dims = self.video_texture_dims.or_else(|| {
                self.video_player.as_ref().and_then(|player| {
                    let dims = player.dimensions();
                    (dims.0 > 0 && dims.1 > 0).then_some(dims)
                })
            })?;
            return Some(ModeSwitchPlaceholder {
                payload: ModeSwitchPlaceholderPayload::Texture(tex.clone()),
                dims,
                media_type: MediaType::Video,
            });
        }

        if let Some((surface_kind, w, h)) = self.solo_video_gpu_surface {
            let dims = self
                .video_texture_dims
                .or_else(|| {
                    self.video_player.as_ref().and_then(|player| {
                        let dims = player.dimensions();
                        (dims.0 > 0 && dims.1 > 0).then_some(dims)
                    })
                })
                .unwrap_or((w, h));
            return Some(ModeSwitchPlaceholder {
                payload: ModeSwitchPlaceholderPayload::GpuVideoSurface {
                    kind: surface_kind,
                    key: crate::wgpu_shaders::VideoSurfaceKey::Solo,
                },
                dims,
                media_type: MediaType::Video,
            });
        }

        if let Some(texture) = self.texture.as_ref() {
            // The live image's display dimensions are the source (post-orientation) size the
            // solo camera's zoom/offset are expressed in; `image_texture_dims` holds the LOD
            // texture's texel size. While a retained placeholder is on screen (including a
            // completed frame waiting for its texture upload), `image_texture_dims` is already
            // the placeholder's display dimensions and must win over any incoming image.
            let dims = if self.retained_media_placeholder_visible {
                self.image_texture_dims
                    .or_else(|| self.image.as_ref().map(|img| img.display_dimensions()))
            } else {
                self.image
                    .as_ref()
                    .map(|img| img.display_dimensions())
                    .or(self.image_texture_dims)
            }?;
            return Some(ModeSwitchPlaceholder {
                payload: ModeSwitchPlaceholderPayload::Texture(texture.clone()),
                dims,
                media_type: MediaType::Image,
            });
        }

        None
    }

    /// Clear retained-placeholder flags; drop placeholder texture/surface only if no decoded image/player owns it.
    pub(crate) fn drop_retained_media_placeholder(&mut self) {
        self.retained_media_placeholder_visible = false;
        self.defer_media_view_reset = false;

        if self.image.is_none() {
            if let Some(texture) = self.texture.take() {
                drop(texture);
            }
            self.image_texture_dims = None;
        }

        if self.video_player.is_none() {
            self.clear_solo_video_surface();
            self.last_video_frame = None;
        }
    }

    /// Stop and clear a retained solo video (player, texture/GPU surface, path) so a newly
    /// completed image can take over cleanly.
    pub(crate) fn clear_retained_solo_video_for_image_swap(&mut self) {
        if self.video_player.is_some()
            || self.video_texture.is_some()
            || self.solo_video_gpu_surface.is_some()
            || self.current_video_path.is_some()
        {
            self.stop_fullscreen_video_playback();
            self.last_video_frame = None;
            self.solo_video_frame_pts = None;
            self.clear_solo_video_surface();
            self.current_video_path = None;
        }
    }

    /// On failed replacement, clear retained solo video and unbacked image placeholder texture;
    /// reset placeholder/layout flags so the error panel is never hidden behind a stale frame.
    pub(crate) fn discard_retained_solo_media_on_failure(&mut self) {
        self.clear_retained_solo_video_for_image_swap();
        if self.image.is_none() {
            self.clear_current_image_texture_upload();
        }
        self.retained_media_placeholder_visible = false;
        self.defer_media_view_reset = false;
        self.pending_media_layout = false;
    }

    /// Snap zoom/rotation targets to the live camera, zero velocities, and cancel pending media layout.
    pub(crate) fn freeze_current_media_view(&mut self) {
        self.zoom_target = self.zoom;
        self.zoom_velocity = 0.0;
        self.precise_rotation_target_degrees = self.precise_rotation_degrees;
        self.precise_rotation_velocity = 0.0;
        self.pending_media_layout = false;
    }

    /// Reset the per-media camera (pan, zoom, rotation, flip) and floating transition snapshot.
    pub(crate) fn reset_media_view_for_swap(&mut self) {
        self.offset = egui::Vec2::ZERO;
        self.zoom_velocity = 0.0;
        self.zoom = 1.0;
        self.zoom_target = 1.0;
        self.floating_zoom_settled_zoom = None;
        self.floating_zoom_inside_window_locked = false;
        self.floating_transition_snapshot = None;
        self.current_rotation_steps = 0;
        self.reset_precise_rotation();
        self.flip_horizontal = false;
        self.flip_vertical = false;
        self.current_fullscreen_view_has_memory = false;
        self.pending_media_layout = false;
    }

    pub(crate) fn consume_deferred_media_view_reset(&mut self) {
        if self.defer_media_view_reset {
            self.reset_media_view_for_swap();
            self.defer_media_view_reset = false;
        }
    }

    /// Remove a cached texture and bump the cache generation so probe-window dedup signatures invalidate.
    pub(crate) fn remove_solo_image_texture_cache_entry(&mut self, key: &str) {
        self.solo_texture_cache_generation = self.solo_texture_cache_generation.wrapping_add(1);
        self.solo_image_texture_cache.remove(key);
        self.solo_image_texture_cache_order
            .retain(|cached_key| cached_key != key);
    }

    pub(crate) fn touch_solo_image_texture_cache_entry(&mut self, key: &str) {
        self.solo_image_texture_cache_order
            .retain(|cached_key| cached_key != key);
        self.solo_image_texture_cache_order
            .push_back(key.to_owned());
    }

    /// RGBA8 byte size used to charge a solo texture against the cache budget.
    pub(crate) fn solo_texture_bytes(width: u32, height: u32) -> usize {
        (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
    }

    /// Whether the cache must evict before an entry of `incoming_bytes` is inserted.
    pub(crate) fn solo_texture_cache_needs_eviction(
        len: usize,
        total_bytes: usize,
        incoming_bytes: usize,
    ) -> bool {
        len >= Self::SOLO_IMAGE_TEXTURE_CACHE_MAX_ENTRIES
            || total_bytes.saturating_add(incoming_bytes)
                > Self::SOLO_IMAGE_TEXTURE_CACHE_BUDGET_BYTES
    }

    /// Insert/replace a cache entry. A new key evicts LRU entries (explicit order, map-key fallback)
    /// until count/byte limits fit; replacing a key skips eviction. Insert/remove bump the cache generation.
    pub(crate) fn insert_solo_image_texture_cache_entry(
        &mut self,
        key: String,
        entry: CachedSoloImageTexture,
    ) {
        if !self.solo_image_texture_cache.contains_key(&key) {
            let incoming_bytes = Self::solo_texture_bytes(entry.width, entry.height);
            let mut total_bytes: usize = self
                .solo_image_texture_cache
                .values()
                .map(|cached| Self::solo_texture_bytes(cached.width, cached.height))
                .sum();
            while Self::solo_texture_cache_needs_eviction(
                self.solo_image_texture_cache.len(),
                total_bytes,
                incoming_bytes,
            ) {
                let old_key = self
                    .solo_image_texture_cache_order
                    .pop_front()
                    .or_else(|| self.solo_image_texture_cache.keys().next().cloned());
                let Some(old_key) = old_key else {
                    break;
                };
                if let Some(evicted) = self.solo_image_texture_cache.remove(&old_key) {
                    total_bytes = total_bytes
                        .saturating_sub(Self::solo_texture_bytes(evicted.width, evicted.height));
                }
            }
        }

        self.solo_texture_cache_generation = self.solo_texture_cache_generation.wrapping_add(1);
        self.solo_image_texture_cache.insert(key.clone(), entry);
        self.touch_solo_image_texture_cache_entry(&key);
    }

    pub(crate) fn solo_texture_dims_match_frame(
        texture_dims: Option<(u32, u32)>,
        frame: &ImageFrame,
    ) -> bool {
        texture_dims.is_some_and(|(width, height)| width == frame.width && height == frame.height)
    }
}
