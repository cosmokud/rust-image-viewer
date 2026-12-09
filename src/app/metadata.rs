//! Metadata options and the cache invalidation a change to them requires.

#![allow(unused_imports)]

use crate::app::*;
use crate::image_metadata::MetadataOptions;
use crate::prelude::*;

impl ImageViewer {
    /// The metadata standards the viewer currently probes and applies.
    ///
    /// Issue 03 wires the plumbing; the `Settings -> Image` toggles that fill this in arrive
    /// with Issue 04, which derives it from `self.config`.
    pub(crate) fn metadata_options(&self) -> MetadataOptions {
        MetadataOptions::default()
    }

    /// Applies a change to [`Self::metadata_options`].
    ///
    /// The `Settings -> Image` rows that call it arrive with Issue 04.
    #[allow(dead_code)]
    ///
    /// Every cache that stored dimensions or pixels under the old standards is dropped: the
    /// summary cache, the solo decode/probe caches, the draw-path dimension memo, the manga
    /// loader's in-RAM dimensions, the texture cache and the masonry layout. What is on screen
    /// is then queued for reload so it repaints with the new options.
    pub(crate) fn invalidate_for_metadata_change(&mut self) {
        let opts = self.metadata_options();

        // Summaries of what a file carries (also feeds the View Metadata dialog).
        crate::image_metadata::clear_metadata_summary_cache();

        // Solo: decoded neighbours, uploaded textures and the per-frame dimension memo.
        self.decoded_image_cache.invalidate_all();
        self.solo_image_texture_cache.clear();
        self.solo_image_texture_cache_order.clear();
        self.image_cached_dims_memo.set(None);

        // Strip/grid: dimension cache, textures, mailbox and layout geometry all derive from
        // the options the loader probed with.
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
        self.masonry_spatial_index = None;
        self.manga_total_height_cache_valid = false;
        self.manga_layout_offsets.clear();
        self.manga_strip_spatial_index = None;
        self.manga_dimension_cache_list_signature = 0;

        // The image keeps its path but not its pixels: reload it with the new options. The
        // floating window re-autosizes on the frames after the new dimensions land.
        self.image_changed = true;
        self.pending_media_layout = true;
        self.pending_window_resize = None;
        // Strip/masonry tiles re-request from the cleared caches on their own; a solo view
        // holds its decoded image, so it has to be loaded again.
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
