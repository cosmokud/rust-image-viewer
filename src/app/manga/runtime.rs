//! Manga runtime reset/cleanup and placeholder plumbing.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn reset_fullscreen_anim_stream_state(&mut self) {
        self.anim_stream_rx = None;
        self.anim_stream_path = None;
        self.anim_stream_done = true;
        self.anim_seekbar_total_frames = None;
        self.anim_resume_pending = None;
        self.anim_upgrade_rx = None;
        self.anim_upgrade_frames.clear();
        self.anim_upgrade_ended = false;
    }

    pub(crate) fn reset_gif_seek_interaction_state(&mut self) {
        self.gif_seeking = false;
        self.gif_seek_preview_frame = None;
    }

    pub(crate) fn ensure_manga_loader(&mut self) {
        let opts = self.metadata_options();
        if self.manga_loader.is_none() {
            self.manga_loader = Some(MangaLoader::new());
        }
        if let Some(loader) = self.manga_loader.as_mut() {
            loader.set_metadata_options(opts);
        }
    }

    pub(crate) fn reset_manga_video_user_preferences(&mut self) {
        self.manga_video_user_muted = None;
        self.manga_video_user_volume = None;
    }

    pub(crate) fn set_strip_entry_placeholder_from_current_media(
        &mut self,
        current_media_type: Option<MediaType>,
    ) {
        let placeholder_path = match current_media_type {
            Some(MediaType::Image) if self.texture.is_some() => self
                .image
                .as_ref()
                .map(|img| img.path.clone())
                .or_else(|| self.current_media_path()),
            Some(MediaType::Video) if self.has_solo_video_surface() => self
                .current_video_path
                .clone()
                .or_else(|| self.current_media_path()),
            _ => None,
        };

        self.strip_entry_placeholder_index = placeholder_path.as_ref().and_then(|path| {
            self.image_list
                .iter()
                .position(|candidate| candidate == path)
        });
        self.strip_entry_placeholder_path = placeholder_path;
    }

    pub(crate) fn strip_entry_placeholder_matches(&self, index: usize) -> bool {
        self.strip_entry_placeholder_index == Some(index)
            && self
                .strip_entry_placeholder_path
                .as_ref()
                .is_some_and(|path| self.image_list.get(index) == Some(path))
    }

    pub(crate) fn strip_entry_video_texture_matches_placeholder_path(&self) -> bool {
        self.video_texture_source_path
            .as_ref()
            .and_then(|texture_path| {
                self.strip_entry_placeholder_path
                    .as_ref()
                    .map(|placeholder_path| texture_path == placeholder_path)
            })
            .unwrap_or(false)
    }

    pub(crate) fn strip_entry_image_texture_matches_placeholder_path(&self) -> bool {
        self.image
            .as_ref()
            .and_then(|img| {
                self.strip_entry_placeholder_path
                    .as_ref()
                    .map(|placeholder_path| &img.path == placeholder_path)
            })
            .unwrap_or(false)
    }

    pub(crate) fn manga_video_texture_matches(&self, index: usize) -> bool {
        self.manga_video_texture_paths
            .get(&index)
            .is_some_and(|path| self.image_list.get(index) == Some(path))
    }

    pub(crate) fn manga_video_player_matches(&self, index: usize) -> bool {
        self.manga_video_player_paths
            .get(&index)
            .is_some_and(|path| self.image_list.get(index) == Some(path))
    }

    pub(crate) fn remove_manga_video_player(&mut self, index: usize) -> Option<VideoPlayer> {
        if self.manga_video_pending_play_after_paint == Some(index) {
            self.manga_video_pending_play_after_paint = None;
        }
        self.manga_video_player_paths.remove(&index);
        self.manga_video_players.remove(&index)
    }

    pub(crate) fn clear_manga_video_players(&mut self) {
        // Record every player's position first (the suspend path already syncs all
        // explicitly; harmless to repeat): clearing through the runtime-cache path
        // (list refresh, settings reload) used to drop players leaving only a
        // stale-or-missing resume timestamp, so playback restarted at 0 — the
        // placeholder texture and the resume position must be saved together.
        let indices: Vec<usize> = self.manga_video_players.keys().copied().collect();
        for idx in indices {
            self.sync_manga_video_position_to_resume(idx);
        }
        self.manga_video_pending_play_after_paint = None;
        self.manga_video_players.clear();
        self.manga_video_player_paths.clear();
    }

    pub(crate) fn touch_manga_video_texture(&mut self, index: usize) {
        self.manga_video_texture_use_clock = self.manga_video_texture_use_clock.wrapping_add(1);
        self.manga_video_texture_last_used
            .insert(index, self.manga_video_texture_use_clock);
    }

    pub(crate) fn remove_manga_video_texture(&mut self, index: usize) {
        self.manga_video_textures.remove(&index);
        self.manga_video_gpu_surfaces.remove(&index);
        self.manga_video_texture_paths.remove(&index);
        self.manga_video_texture_last_used.remove(&index);
        self.manga_ass_overlay_texture = None;
        if let Some(ref rs) = self.wgpu_render_state {
            crate::wgpu_shaders::remove_gpu_video_surface(
                rs,
                crate::wgpu_shaders::VideoSurfaceKey::Manga(index),
            );
        }
    }

    pub(crate) fn clear_manga_video_textures(&mut self) {
        self.manga_video_textures.clear();
        self.manga_video_gpu_surfaces.clear();
        self.manga_video_texture_paths.clear();
        self.manga_video_texture_last_used.clear();
        self.manga_ass_overlay_texture = None;
        if let Some(ref rs) = self.wgpu_render_state {
            crate::wgpu_shaders::clear_manga_gpu_video_surfaces(rs);
        }
    }

    pub(crate) fn clear_manga_video_resume_except(&mut self, keep_path: Option<&Path>) {
        self.manga_video_preview_resume_secs.clear();
        if let Some(keep_path) = keep_path {
            self.manga_video_preview_resume_by_path
                .retain(|path, _| path.as_path() == keep_path);
            self.manga_anim_resume_by_path
                .retain(|path, _| path.as_path() == keep_path);
        } else {
            self.manga_video_preview_resume_by_path.clear();
            self.manga_anim_resume_by_path.clear();
        }
    }

    pub(crate) fn manga_media_type_for_current_media(
        media_type: MediaType,
        current_image_is_animated: bool,
    ) -> MangaMediaType {
        match media_type {
            MediaType::Video => MangaMediaType::Video,
            MediaType::Image => {
                if current_image_is_animated {
                    MangaMediaType::AnimatedImage
                } else {
                    MangaMediaType::StaticImage
                }
            }
        }
    }
}
