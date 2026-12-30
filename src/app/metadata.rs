//! Config-derived metadata options and the cache invalidation a toggle change requires.

#![allow(unused_imports)]

use crate::app::*;
use crate::image_metadata::MetadataOptions;
use crate::prelude::*;

impl ImageViewer {
    /// Standards currently probed/applied, derived live from `Settings -> Image -> Apply Metadata`
    /// (`MetadataOptions::from_config` already gates XMP sub-toggles on `metadata_xmp`).
    pub(crate) fn metadata_options(&self) -> MetadataOptions {
        MetadataOptions::from_config(&self.config)
    }

    /// Drops every cache built under the previous metadata standards and queues repaint/reload.
    /// Call AFTER `self.config` holds the new toggles (reads `metadata_options()` once and hands
    /// that `opts` to the manga loader). Cleared: summary cache; solo decoded/texture caches, LRU,
    /// `image_cached_dims_memo`, `solo_dim_memo` and decode failures; manga loader options/runtime
    /// caches (`clear_manga_runtime_cache(false)`); masonry metadata cache/layout/spatial indexes,
    /// manga offsets/dim caches. Solo video/audio untouched (metadata only changes pictures).
    pub(crate) fn invalidate_for_metadata_change(&mut self) {
        let opts = self.metadata_options();

        // Summaries of what a file carries (also feeds the View Metadata dialog).
        crate::image_metadata::clear_metadata_summary_cache();

        self.decoded_image_cache.invalidate_all();
        self.solo_image_texture_cache.clear();
        self.solo_image_texture_cache_order.clear();
        self.image_cached_dims_memo.set(None);
        self.clear_solo_dim_memo();
        self.clear_solo_decode_failures();

        // Strip/grid: loader options, textures, mailbox, dims and layout all derive from the probe options.
        if let Some(loader) = self.manga_loader.as_mut() {
            loader.set_metadata_options(opts);
        }
        self.clear_manga_runtime_cache(false);
        self.masonry_folder_metadata_ram_cache
            .entries_by_folder
            .clear();
        self.masonry_folder_metadata_ram_cache.lru_folders.clear();
        self.masonry_folder_metadata_ram_cache.total_bytes = 0;
        self.clear_masonry_authoritative_dimension_lock();
        self.masonry_layout_items.clear();
        self.masonry_layout_total_height = 0.0;
        self.masonry_layout_screen_x = 0.0;
        self.masonry_layout_items_per_row = 0;
        self.masonry_layout_len = 0;
        self.masonry_layout_list_signature = 0;
        self.masonry_layout_valid = false;
        self.masonry_layout_is_gallery = false;
        self.masonry_spatial_index = None;
        self.manga_total_height_cache_valid = false;
        self.manga_layout_offsets.clear();
        self.manga_strip_spatial_index = None;
        self.manga_dimension_cache_list_signature = 0;

        // Keep path, drop pixels: reload with the new options. Clearing `pending_window_resize`
        // cancels an in-flight resize so the floating window re-autosizes when new dims land.
        self.image_changed = true;
        self.pending_media_layout = true;
        self.pending_window_resize = None;
        // Strip/grid/masonry re-request from cleared caches; a solo still image (not a folder
        // entry) must reload. Solo video is untouched.
        if self.mode().is_solo() {
            if let Some(path) = self.current_media_path() {
                if matches!(self.current_media_type, Some(MediaType::Image))
                    && !self.is_folder_navigation_entry_path(path.as_path())
                {
                    self.load_image(&path);
                }
            }
        }
        self.needs_repaint = true;
    }
}
