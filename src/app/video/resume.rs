//! Video resume positions across modes.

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

    pub(crate) fn sync_solo_video_position_to_manga_resume(&mut self) {
        if !matches!(self.current_media_type, Some(MediaType::Video)) {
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

    pub(crate) fn capture_solo_video_texture_for_manga_return(
        &self,
    ) -> Option<(PathBuf, Option<egui::TextureHandle>, u32, u32)> {
        if !matches!(self.current_media_type, Some(MediaType::Video)) {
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

    pub(crate) fn should_resume_handed_off_strip_video_in_solo(
        was_playing: bool,
        was_focused: bool,
    ) -> bool {
        was_playing || !was_focused
    }

    /// Extract a live strip/grid video player (`LongStrip`, `Masonry`, or `Gallery`) for direct
    /// handoff into solo mode without tearing down and cold-restarting the decoder pipeline.
    ///
    /// Tile-scaled players from grid modes (`player.is_scaled_output()`) are still handed off for
    /// 0ms continuity and flagged with `needs_full_res_upgrade` so solo silently hot-upgrades to
    /// native resolution in the background.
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

        let was_focused = self.manga_focused_video_index == Some(index);
        let Some(player) = self.remove_manga_video_player(index) else {
            return;
        };
        let should_resume_playing =
            Self::should_resume_handed_off_strip_video_in_solo(player.is_playing(), was_focused);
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
        self.pending_solo_video_upgrade_request_id = None;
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
                self.manga_video_gpu_surfaces
                    .insert(index, (surface_kind, width, height));
                self.manga_video_texture_paths.insert(index, path);
                installed = true;
            }
        }

        if installed && self.strip_entry_placeholder_index == Some(index) {
            self.strip_entry_placeholder_index = None;
            self.strip_entry_placeholder_path = None;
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

        // The fullscreen traversal may have discovered new dimensions for the currently viewed file.
        // Rebuild strip layout with the latest metadata before restoring viewport position.
        if current_dims_changed {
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

        let hidden_indices: Vec<usize> = tracked_indices
            .into_iter()
            .filter(|idx| {
                !visible_indices.contains(idx)
                    || (self.manga_video_players.contains_key(idx)
                        && !self.manga_video_player_matches(*idx))
                    || (self.manga_video_texture_paths.contains_key(idx)
                        && !self.manga_video_texture_matches(*idx))
            })
            .collect();
        if hidden_indices.is_empty() {
            return Some(visible_indices);
        }

        let mut cleared_focused = false;
        for idx in hidden_indices {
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
            self.manga_video_preview_resume_secs.remove(&idx);
            self.remove_manga_video_texture(idx);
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

        if cleared_focused {
            self.manga_focused_video_index = None;
        }

        Some(visible_indices)
    }
}
