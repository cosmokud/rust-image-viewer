//! Solo-fullscreen handoff from the strip/masonry grid: suspend runtime work on entry,
//! reuse the resident masonry cache and scroll position on return.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// True when the grid being returned to can keep the masonry runtime cache that solo
    /// fullscreen kept alive: the list is non-empty, `strip_return_preserve_masonry_cache` is
    /// armed, the loader still exists, and `state.list_signature` matches the entry list snapshot
    /// (or the live list's signature when no snapshot was kept).
    pub(crate) fn should_reuse_masonry_cache_on_return(&self, state: MasonryReturnState) -> bool {
        let current_signature = self
            .strip_return_masonry_list_snapshot
            .as_ref()
            .map(|files| Self::compute_image_list_signature(files))
            .unwrap_or(self.image_list_signature);

        !self.image_list.is_empty()
            && masonry_return_can_reuse_runtime_cache(
                state.list_signature,
                current_signature,
                self.strip_return_preserve_masonry_cache,
                self.manga_loader.is_some(),
            )
    }

    /// Jump the viewport to `current_index`: centered on that item in masonry when the layout
    /// can place it, else its page top clamped to the scroll range; clears scroll velocity and
    /// any wheel inertia.
    pub(crate) fn scroll_strip_to_current_index(&mut self) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }

        let target_index = self
            .current_index
            .min(self.image_list.len().saturating_sub(1));
        self.set_current_index_clamped(target_index);
        let max_scroll = (self.manga_total_height() - self.screen_size.y).max(0.0);
        let target_scroll = if self.mode().is_masonry() {
            self.masonry_scroll_offset_for_index_centered(target_index)
                .unwrap_or_else(|| {
                    self.manga_get_scroll_offset_for_index(target_index)
                        .clamp(0.0, max_scroll)
                })
        } else {
            self.manga_get_scroll_offset_for_index(target_index)
                .clamp(0.0, max_scroll)
        };

        self.manga_scroll_offset = target_scroll;
        self.manga_scroll_target = target_scroll;
        self.manga_scroll_velocity = 0.0;
        self.stop_manga_wheel_scroll();
    }

    /// Solo-fullscreen entry from the strip/grid: cancel loader work while keeping dimension +
    /// texture caches, hold metadata preload (paused for masonry, reset for strip), sync video
    /// resume positions, park animations, and hand a fully decoded focused animation to Solo
    /// before dropping strip runtime workloads.
    pub(crate) fn manga_suspend_runtime_for_solo_fullscreen(&mut self) {
        if let Some(ref mut loader) = self.manga_loader {
            loader.cancel_all();
        }

        // Keep dimension/texture caches resident for fast strip return but stop active runtime
        // work. Stamping the current list signature is what lets return re-entry detect that the
        // kept cache still belongs to this exact folder list instead of clearing and re-probing
        // (`mark_masonry_runtime_cache_resident` no-ops on an empty list).
        self.mark_masonry_runtime_cache_resident();
        if self.mode().layout() == MangaLayoutMode::Masonry {
            self.pause_masonry_metadata_preload();
        } else {
            self.reset_masonry_metadata_preload();
        }
        self.sync_all_manga_video_positions_to_resume();
        // Park every resident animation at its current frame so refocus/Solo resumes there;
        // `manga_anim_resume_by_path` survives the suspend.
        let anim_indices: Vec<usize> = self.manga_animated_images.keys().copied().collect();
        for idx in anim_indices {
            self.manga_park_anim(idx);
        }
        // Hand the focused fully-decoded animation to Solo (same idea as the strip video player
        // extraction): frames + live stream receiver move untouched instead of re-decoding from
        // frame 0. `GifWindow` storage is reinserted and then dropped by the clear below, so
        // windowed GIFs take Solo's cold-load path.
        self.pending_solo_anim_handoff = None;
        if let Some(idx) = self.manga_focused_anim_index {
            if let Some(img) = self.manga_animated_images.remove(&idx) {
                if matches!(
                    img.animation_storage,
                    crate::image_loader::AnimationStorage::FullyDecoded
                ) {
                    let rx = self.manga_anim_streams.remove(&idx);
                    let done = self
                        .manga_anim_stream_done
                        .get(&idx)
                        .copied()
                        .unwrap_or(true);
                    self.pending_solo_anim_handoff = Some(PendingAnimHandoff { img, rx, done });
                } else {
                    self.manga_animated_images.insert(idx, img);
                }
            }
        }
        self.clear_manga_runtime_workloads();
        self.manga_animated_images.clear();
        self.manga_anim_failed.clear();
        self.manga_anim_seekbar_total_frames.clear();
        self.manga_anim_preps.clear();
        self.manga_anim_placeholder_uploads.clear();
    }
}
