//! Video resume positions and Solo<->strip handoff: resume timestamp capture, live player /
//! texture / animation transfer across mode switches, resume seeks, and offscreen preview pruning.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn sync_manga_video_position_to_resume(&mut self, index: usize) {
        if !self.manga_video_player_matches(index) {
            return;
        }

        let position = self
            .manga_video_players
            .get_mut(&index)
            .and_then(Self::latest_video_position_from_player);

        if let Some(position) = position {
            self.manga_record_video_preview_resume_secs(index, position);
        }
    }

    pub(crate) fn sync_all_manga_video_positions_to_resume(&mut self) {
        let indices: Vec<usize> = self.manga_video_players.keys().copied().collect();
        for idx in indices {
            self.sync_manga_video_position_to_resume(idx);
        }
    }

    /// Animated-image counterpart of the video capture: record the current frame in
    /// `manga_anim_resume_by_path`, swap `self.image` for a one-frame stub (placeholder/dimension
    /// logic keeps working) and return the original animation. Install only via
    /// `install_captured_solo_anim` after the strip-entry refresh — its runtime-cache clear wipes
    /// `manga_animated_images` (video captures split the same way). `None` unless `image` has
    /// frames and is animated or streaming (`anim_stream_rx`).
    pub(crate) fn capture_solo_anim_for_manga_return(
        &mut self,
    ) -> Option<(PathBuf, crate::image_loader::LoadedImage)> {
        let img = self.image.as_ref()?;
        if img.frames.is_empty() || (!img.is_animated() && self.anim_stream_rx.is_none()) {
            return None;
        }
        let path = img.path.clone();
        self.manga_anim_resume_by_path
            .insert(path.clone(), img.current_frame_index());
        let solo_img = self.image.take()?;
        let stub_frame = solo_img.current_frame_data().clone();
        let (ow, oh) = (solo_img.original_width, solo_img.original_height);
        self.image = Some(crate::image_loader::LoadedImage::from_single_frame(
            path.clone(),
            stub_frame,
            ow,
            oh,
        ));
        Some((path, solo_img))
    }

    pub(crate) fn install_captured_solo_anim(
        &mut self,
        captured: Option<(PathBuf, crate::image_loader::LoadedImage)>,
    ) {
        let Some((path, img)) = captured else {
            return;
        };
        if let Some(idx) = self
            .image_list
            .iter()
            .position(|candidate| candidate == &path)
        {
            self.manga_animated_images.insert(idx, img);
            self.manga_anim_placeholder_uploads.insert(idx);
        }
    }

    /// Immediate capture + `install_captured_solo_anim`, for Solo-internal navigation
    /// (`load_media_internal` path switch): no strip-entry refresh follows to wipe the transfer.
    pub(crate) fn sync_solo_anim_position_to_manga_resume(&mut self) {
        let captured = self.capture_solo_anim_for_manga_return();
        self.install_captured_solo_anim(captured);
    }

    pub(crate) fn sync_solo_video_position_to_manga_resume(&mut self) {
        if self.video_player.is_none() {
            return;
        }

        let Some(current_path) = self
            .current_video_path
            .clone()
            .or_else(|| self.current_media_path())
        else {
            return;
        };
        let Some(index) = self
            .image_list
            .iter()
            .position(|path| path == &current_path)
        else {
            return;
        };

        let position = self
            .video_player
            .as_mut()
            .and_then(Self::latest_video_position_from_player);

        if let Some(position) = position {
            self.manga_record_video_preview_resume_secs(index, position);
        }
    }

    /// Captures the Solo video surface for the strip return: `Some(texture)` + `video_texture_dims`,
    /// else `(path, None, w, h)` from `solo_video_gpu_surface`; `None` unless the source path matches.
    pub(crate) fn capture_solo_video_texture_for_manga_return(
        &self,
    ) -> Option<(PathBuf, Option<egui::TextureHandle>, u32, u32)> {
        if self.video_player.is_none() && !matches!(self.current_media_type, Some(MediaType::Video))
        {
            return None;
        }

        let current_path = self
            .current_video_path
            .clone()
            .or_else(|| self.current_media_path())?;
        let source_path = self
            .video_texture_source_path
            .clone()
            .unwrap_or_else(|| current_path.clone());
        if source_path != current_path {
            return None;
        }

        if let Some(texture) = self.video_texture.as_ref() {
            let (width, height) = self.video_texture_dims?;
            if width == 0 || height == 0 {
                return None;
            }
            return Some((source_path, Some(texture.clone()), width, height));
        }

        let (_, width, height) = self.solo_video_gpu_surface?;
        if width == 0 || height == 0 {
            return None;
        }
        Some((source_path, None, width, height))
    }

    /// Resume unless the focused video was manually paused; unfocused paused tiles auto-resume.
    pub(crate) fn should_resume_handed_off_strip_video_in_solo(
        was_playing: bool,
        was_focused: bool,
    ) -> bool {
        was_playing || !was_focused
    }

    /// Extract a live strip/grid video player (`LongStrip`, `Masonry`, or `Gallery`) into
    /// `pending_solo_video_handoff` for handoff without a cold decoder restart. No-op unless
    /// `index` matches a player whose path is `target_path`; clears any stale handoff.
    /// Tile-scaled grid players (`player.is_scaled_output()`) still hand off for 0ms continuity,
    /// flagged `needs_full_res_upgrade` for the background native-resolution upgrade in `media/load.rs`.
    pub(crate) fn prepare_solo_video_handoff_from_strip(
        &mut self,
        index: usize,
        target_path: &Path,
    ) {
        self.pending_solo_video_handoff = None;
        if !self.manga_video_player_matches(index)
            || self
                .image_list
                .get(index)
                .is_none_or(|path| path.as_path() != target_path)
        {
            return;
        }

        let pending_play = self.manga_video_pending_play_after_paint == Some(index);
        if pending_play {
            self.manga_video_pending_play_after_paint = None;
        }
        let was_focused = self.manga_focused_video_index == Some(index);
        let Some(player) = self.remove_manga_video_player(index) else {
            return;
        };
        let should_resume_playing = Self::should_resume_handed_off_strip_video_in_solo(
            player.is_playing() || pending_play,
            was_focused,
        );
        let needs_full_res_upgrade = player.is_scaled_output();
        self.pending_solo_video_handoff = Some(PendingSoloVideoHandoff {
            path: target_path.to_path_buf(),
            player,
            should_resume_playing,
            needs_full_res_upgrade,
        });
    }

    pub(crate) fn capture_solo_video_player_for_strip_entry(
        &mut self,
    ) -> Option<(PathBuf, VideoPlayer)> {
        if !matches!(self.current_media_type, Some(MediaType::Video)) {
            return None;
        }
        let path = self
            .current_video_path
            .clone()
            .or_else(|| self.current_media_path())?;
        let player = self.video_player.take()?;
        self.solo_video_frame_pts = None;
        self.clear_staged_solo_video_upgrade();
        if self.video_texture_dims.is_none() {
            let dims = player.dimensions();
            if dims.0 > 0 && dims.1 > 0 {
                self.video_texture_dims = Some(dims);
            }
        }
        Some((path, player))
    }

    pub(crate) fn install_manga_video_player_for_path(
        &mut self,
        path: PathBuf,
        player: VideoPlayer,
    ) -> bool {
        if !self.mode().is_manga() {
            return false;
        }

        let Some(target_idx) = self
            .image_list
            .iter()
            .position(|candidate| candidate == &path)
        else {
            return false;
        };

        self.manga_video_player_paths.insert(target_idx, path);
        self.manga_video_players.insert(target_idx, player);
        self.manga_focused_video_index = Some(target_idx);
        self.clear_pending_manga_video_load();
        self.manga_video_failed.remove(&target_idx);
        if self.strip_entry_placeholder_index == Some(target_idx) {
            self.strip_entry_placeholder_index = None;
            self.strip_entry_placeholder_path = None;
        }
        true
    }

    /// Installs a captured Solo video surface on the manga entry for `path`: `Some(texture)`
    /// replaces any GPU surface; `None` moves `solo_video_gpu_surface` from Solo to
    /// `Manga(index)` (an unknown `path` clears the Solo surface when `texture` is `None`).
    pub(crate) fn install_manga_video_texture_for_path(
        &mut self,
        path: PathBuf,
        texture: Option<egui::TextureHandle>,
        width: u32,
        height: u32,
    ) {
        if width == 0 || height == 0 || !is_supported_video(&path) {
            return;
        }

        let Some(index) = self
            .image_list
            .iter()
            .position(|candidate| candidate == &path)
        else {
            if texture.is_none() {
                self.solo_video_gpu_surface = None;
                if let Some(ref rs) = self.wgpu_render_state {
                    crate::wgpu_shaders::remove_gpu_video_surface(
                        rs,
                        crate::wgpu_shaders::VideoSurfaceKey::Solo,
                    );
                }
            }
            return;
        };

        let mut installed = false;
        if let Some(texture) = texture {
            self.manga_video_gpu_surfaces.remove(&index);
            if let Some(ref rs) = self.wgpu_render_state {
                crate::wgpu_shaders::remove_gpu_video_surface(
                    rs,
                    crate::wgpu_shaders::VideoSurfaceKey::Manga(index),
                );
            }
            self.manga_video_textures
                .insert(index, (texture, width, height));
            self.manga_video_texture_paths.insert(index, path);
            installed = true;
        } else if let Some((surface_kind, _, _)) = self.solo_video_gpu_surface.take() {
            let moved = self.wgpu_render_state.as_ref().is_none_or(|rs| {
                crate::wgpu_shaders::move_gpu_video_surface(
                    rs,
                    surface_kind,
                    crate::wgpu_shaders::VideoSurfaceKey::Solo,
                    crate::wgpu_shaders::VideoSurfaceKey::Manga(index),
                )
            });
            if moved {
                self.manga_video_textures.remove(&index);
                self.manga_video_gpu_surfaces
                    .insert(index, (surface_kind, width, height));
                self.manga_video_texture_paths.insert(index, path);
                installed = true;
            }
        }

        if installed {
            self.touch_manga_video_texture(index);
            if self.strip_entry_placeholder_index == Some(index) {
                self.strip_entry_placeholder_index = None;
                self.strip_entry_placeholder_path = None;
            }
        }
    }

    pub(crate) fn enter_manga_mode_from_preserved_strip_cache(&mut self) {
        let current_media_dims = self.media_display_dimensions().or(self.video_texture_dims);
        let current_media_type = self.current_media_type;
        let current_image_is_animated =
            self.current_image_is_animated_for_mode_switch(current_media_type);
        let current_path = self.current_media_path();

        self.prepare_enter_manga_mode_state(current_media_type);
        if self.mode().is_grid() {
            if let Some(snapshot) = self.strip_return_masonry_list_snapshot.clone() {
                self.set_image_list_raw(snapshot);
                if let Some(path) = current_path.as_ref() {
                    if let Some(idx) = self
                        .image_list
                        .iter()
                        .position(|candidate| candidate == path)
                    {
                        self.set_current_index_clamped(idx);
                    }
                }
            }
            self.restore_masonry_folder_metadata_snapshot();
            self.mark_manga_dimension_cache_current_if_complete();
        }
        let current_dims_changed = self.cache_current_media_dimensions_for_manga(
            current_media_dims,
            current_media_type,
            current_image_is_animated,
        );

        // The fullscreen traversal may have discovered new dimensions for the currently viewed file,
        // or the restored layout may belong to the other grid kind. Rebuild strip layout before
        // restoring viewport position.
        if current_dims_changed || self.masonry_layout_is_gallery != self.mode().is_gallery() {
            self.invalidate_manga_layout_cache();
        }
    }

    pub(crate) fn seek_video_player_to_resume_position(
        player: &mut VideoPlayer,
        resume_position: Option<Duration>,
    ) -> bool {
        let Some(position) = resume_position else {
            return false;
        };

        if Self::video_resume_seek_needed(player.displayed_position(), position) {
            let _ = player.seek_to_time_with_mode(position.as_secs_f64(), VideoSeekMode::Accurate);
            return true;
        }
        false
    }

    pub(crate) fn manga_record_video_preview_resume_secs(
        &mut self,
        index: usize,
        position: Duration,
    ) {
        let secs = position.as_secs_f64();
        if !secs.is_finite() || secs < 0.0 {
            return;
        }

        if let Some(previous) = self.manga_video_preview_resume_secs.get(&index).copied() {
            // Guard against transient preroll/query-position drops to the start while preserving
            // normal forward playback progression.
            if secs <= Self::VIDEO_RESUME_MIN_SECONDS && previous > Self::VIDEO_RESUME_MIN_SECONDS {
                return;
            }
        }
        if let Some(previous) = self
            .image_list
            .get(index)
            .and_then(|path| self.manga_video_preview_resume_by_path.get(path))
            .copied()
        {
            if secs <= Self::VIDEO_RESUME_MIN_SECONDS && previous > Self::VIDEO_RESUME_MIN_SECONDS {
                return;
            }
        }

        self.manga_video_preview_resume_secs.insert(index, secs);
        if let Some(path) = self.image_list.get(index).cloned() {
            self.manga_video_preview_resume_by_path.insert(path, secs);
        }
    }

    pub(crate) fn manga_visible_indices_set_for_preview_tracking(&mut self) -> HashSet<usize> {
        if let Some(indices) = self.manga_collect_visible_indices_for_preview_tracking_rtree() {
            return indices;
        }

        self.manga_collect_visible_indices().into_iter().collect()
    }

    pub(crate) fn manga_resume_position_for_index(&self, index: usize) -> Option<Duration> {
        let secs = self
            .image_list
            .get(index)
            .and_then(|path| self.manga_video_preview_resume_by_path.get(path))
            .copied()
            .or_else(|| self.manga_video_preview_resume_secs.get(&index).copied());

        secs.and_then(|secs| {
            if secs.is_finite() && secs >= 0.0 {
                Some(Duration::from_secs_f64(secs))
            } else {
                None
            }
        })
    }

    pub(crate) fn manga_collect_visible_indices_for_preview_tracking_rtree(
        &mut self,
    ) -> Option<HashSet<usize>> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return Some(HashSet::new());
        }

        let viewport_top = self.manga_scroll_offset.max(0.0);
        let viewport_bottom = viewport_top + self.screen_size.y.max(1.0);

        if self.mode().is_masonry() {
            let zoom = self.zoom.max(0.0001);
            let viewport_left = -self.offset.x;
            let viewport_right = viewport_left + self.screen_size.x.max(1.0);
            let min_x = viewport_left / zoom;
            let max_x = viewport_right / zoom;
            let min_y = viewport_top / zoom;
            let max_y = viewport_bottom / zoom;
            let indices = self
                .manga_ensure_masonry_spatial_index()?
                .query_indices(min_x, min_y, max_x, max_y);
            return Some(indices.into_iter().collect());
        }

        let indices = self
            .manga_ensure_strip_spatial_index()?
            .query_vertical_band(viewport_top, viewport_bottom);
        Some(indices.into_iter().collect())
    }

    pub(crate) fn manga_prune_hidden_video_preview_state(&mut self) -> Option<HashSet<usize>> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return None;
        }
        if self.screen_size.y <= 1.0 {
            return None;
        }
        if self.mode().is_masonry() && self.manga_navigation_active_for_heavy_work() {
            return None;
        }

        let mut tracked_indices: HashSet<usize> = self
            .manga_video_preview_resume_secs
            .keys()
            .copied()
            .collect();
        tracked_indices.extend(self.manga_video_players.keys().copied());
        tracked_indices.extend(self.manga_video_textures.keys().copied());
        tracked_indices.extend(self.manga_video_gpu_surfaces.keys().copied());
        tracked_indices.extend(self.manga_video_texture_paths.keys().copied());
        if tracked_indices.is_empty() {
            return None;
        }

        // Use the spatial index visible-set query (R-tree) so tiny scroll deltas
        // or transient layout jitter do not incorrectly reset preview state.
        let visible_indices = self.manga_visible_indices_set_for_preview_tracking();
        if visible_indices.is_empty() {
            return None;
        }

        // 1. Always remove entries whose path no longer matches `self.image_list`.
        let mismatched_player_indices: Vec<usize> = self
            .manga_video_players
            .keys()
            .copied()
            .filter(|idx| !self.manga_video_player_matches(*idx))
            .collect();
        let mut cleared_focused = false;
        for idx in mismatched_player_indices {
            if let Some(mut player) = self.remove_manga_video_player(idx) {
                if player.is_playing() {
                    player.pause_async();
                }
            }
            if self
                .pending_manga_video_load
                .as_ref()
                .is_some_and(|pending| pending.index == idx)
            {
                self.clear_pending_manga_video_load();
            }
            if self.manga_focused_video_index == Some(idx) {
                cleared_focused = true;
            }
        }

        let mismatched_texture_indices: Vec<usize> = tracked_indices
            .iter()
            .copied()
            .filter(|idx| {
                (self.manga_video_textures.contains_key(idx)
                    || self.manga_video_gpu_surfaces.contains_key(idx)
                    || self.manga_video_texture_paths.contains_key(idx))
                    && !self.manga_video_texture_matches(*idx)
            })
            .collect();
        for idx in mismatched_texture_indices {
            self.remove_manga_video_texture(idx);
            self.manga_video_preview_resume_secs.remove(&idx);
        }

        // 2. Immediately prune offscreen video players (recording resume position first),
        // while keeping their paused last-frame textures/GPU surfaces resident up to the LRU cap.
        let hidden_player_indices: Vec<usize> = self
            .manga_video_players
            .keys()
            .copied()
            .filter(|idx| !visible_indices.contains(idx))
            .collect();
        for idx in hidden_player_indices {
            let record_position = self.manga_video_player_matches(idx);
            if let Some(mut player) = self.remove_manga_video_player(idx) {
                if record_position {
                    if let Some(position) = Self::latest_video_position_from_player(&mut player) {
                        self.manga_record_video_preview_resume_secs(idx, position);
                    }
                }
                if player.is_playing() {
                    player.pause_async();
                }
            }
            if self
                .pending_manga_video_load
                .as_ref()
                .is_some_and(|pending| pending.index == idx)
            {
                self.clear_pending_manga_video_load();
            }
            if self.manga_focused_video_index == Some(idx) {
                cleared_focused = true;
            }
        }

        if let Some(pending_idx) = self.pending_manga_video_load.as_ref().map(|p| p.index) {
            if !visible_indices.contains(&pending_idx) {
                self.clear_pending_manga_video_load();
            }
        }
        if let Some(focused_idx) = self.manga_focused_video_index {
            if !visible_indices.contains(&focused_idx) {
                cleared_focused = true;
            }
        }

        if cleared_focused {
            self.manga_focused_video_index = None;
        }

        // 3. Enforce bounded LRU cap on offscreen paused video textures / GPU surfaces.
        // Whenever an offscreen surface is evicted (reverting the tile to its frame-0 static
        // thumbnail), also clear its resume timestamp so thumbnail and playback start stay in sync.
        let mut resident_texture_indices: HashSet<usize> =
            self.manga_video_textures.keys().copied().collect();
        resident_texture_indices.extend(self.manga_video_gpu_surfaces.keys().copied());
        if resident_texture_indices.len() > Self::MANGA_MAX_RESIDENT_VIDEO_TEXTURES {
            let evict_count =
                resident_texture_indices.len() - Self::MANGA_MAX_RESIDENT_VIDEO_TEXTURES;
            let mut offscreen_candidates: Vec<(u64, usize)> = resident_texture_indices
                .into_iter()
                .filter(|idx| !visible_indices.contains(idx))
                .map(|idx| {
                    (
                        self.manga_video_texture_last_used
                            .get(&idx)
                            .copied()
                            .unwrap_or(0),
                        idx,
                    )
                })
                .collect();
            offscreen_candidates.sort_by_key(|&(last_used, idx)| (last_used, idx));
            for (_, idx) in offscreen_candidates.into_iter().take(evict_count) {
                let evicted_path = self
                    .manga_video_texture_paths
                    .get(&idx)
                    .cloned()
                    .or_else(|| self.image_list.get(idx).cloned());
                self.remove_manga_video_texture(idx);
                self.manga_video_preview_resume_secs.remove(&idx);
                if let Some(path) = evicted_path {
                    self.manga_video_preview_resume_by_path.remove(&path);
                }
            }
        }

        Some(visible_indices)
    }
}
