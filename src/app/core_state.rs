//! Small state queries and setters used across the viewer.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn compute_image_list_signature(files: &[PathBuf]) -> u64 {
        let mut hasher = DefaultHasher::new();
        files.len().hash(&mut hasher);
        for path in files {
            path.hash(&mut hasher);
        }
        hasher.finish()
    }

    pub(crate) fn masonry_metadata_ram_cache_limit_bytes(&self) -> u64 {
        self.config
            .masonry_metadata_ram_cache_limit_mb
            .saturating_mul(1024 * 1024)
    }

    pub(crate) fn clear_masonry_authoritative_dimension_lock(&mut self) {
        self.masonry_authoritative_dimension_signature = 0;
        self.masonry_authoritative_dimension_folder = None;
    }

    pub(crate) fn has_solo_video_surface(&self) -> bool {
        self.video_texture.is_some() || self.solo_video_gpu_surface.is_some()
    }

    /// Clears texture/GPU surface/source path/dims, the exact-ASS overlay + texture, any staged
    /// HQ upgrade (and its SoloUpgrade surface), and the Solo wgpu video surface.
    pub(crate) fn clear_solo_video_surface(&mut self) {
        self.video_texture = None;
        self.solo_video_gpu_surface = None;
        self.video_texture_source_path = None;
        self.video_texture_dims = None;
        self.ass_overlay_renderer.reset();
        self.ass_overlay_texture = None;
        self.clear_staged_solo_video_upgrade();
        if let Some(ref rs) = self.wgpu_render_state {
            crate::wgpu_shaders::remove_gpu_video_surface(
                rs,
                crate::wgpu_shaders::VideoSurfaceKey::Solo,
            );
        }
    }

    /// True while floating startup still waits for first media: Floating mode, solo,
    /// `image_list.len() <= 1`, and (Image: `image` None with no error; Video: no surface, playback
    /// not unavailable). Callers skip optional directory/file-size work to keep first frames cheap.
    pub(crate) fn defer_directory_work_for_fast_startup(&self) -> bool {
        if self.config.startup_window_mode != StartupWindowMode::Floating
            || self.mode().is_manga()
            || self.image_list.len() > 1
        {
            return false;
        }

        match self.current_media_type {
            Some(MediaType::Image) => self.image.is_none() && self.error_message.is_none(),
            Some(MediaType::Video) => {
                !self.has_solo_video_surface() && !self.is_video_playback_unavailable_active()
            }
            None => false,
        }
    }

    /// Flushes the deferred config save once idle (`sync_disk_file_with_template` == `save()`); `Drop` also flushes.
    pub(crate) fn run_idle_config_sync_if_needed(&mut self) {
        if !self.pending_idle_config_sync || !self.is_idle {
            return;
        }

        self.pending_idle_config_sync = false;
        self.config.sync_disk_file_with_template();
    }
}
