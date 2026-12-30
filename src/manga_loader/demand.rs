//! `MangaLoader::demand`: what to load next given what is visible.

#![allow(unused_imports)]

use super::*;

use crate::first_frame::FirstFrame;
use crate::image_loader::{
    get_media_type, is_supported_image, is_supported_video, probe_image_dimensions, LoadedImage,
    MediaType,
};
use crate::image_resize::downscale_rgba_if_needed;
use crate::metadata_cache::{
    lookup_cached_dimensions, lookup_cached_dimensions_batch, store_cached_dimensions,
    CachedMediaKind,
};
use crate::video_player::gstreamer_runtime_available;
use crate::video_thumbnail::{
    probe_video_dimensions_with_gstreamer, probe_video_dimensions_without_gstreamer,
};
use crate::viewer_mode::MangaLayoutMode;
use crate::FileStamp;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use hashbrown::{HashMap, HashSet};
use image::imageops::FilterType;
use lru::LruCache;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

impl MangaLoader {
    /// The only way the viewer says "this is what is on screen".
    ///
    /// Runs the derived sequence in order: LOD side, capacity/visible count, screen-first `prefetch`
    /// (retarget, keep-window eviction, queueing), dimension-probe window, stamp re-arm. The texture
    /// cache stays with the app (egui handles): capacity target and pins return in `DemandPlan`.
    pub fn demand(&mut self, demand: &Demand<'_>) -> DemandPlan {
        let image_list = demand.image_list;
        let visible_indices_count = demand.visible_indices.len().max(1);
        self.last_layout = demand.layout;
        self.last_visible_indices_count = visible_indices_count;
        // 100 columns is the ceiling the `Max items per row` setting allows.
        self.last_masonry_rows = demand.masonry_rows.clamp(2, 100);
        self.strip_visible_item_equivalent = demand
            .strip_visible_item_equivalent
            .filter(|value| value.is_finite())
            .map(|value| value.max(1.0));

        let target_texture_side =
            Self::quantize_target_texture_side(demand.target_texture_side, demand.max_texture_side);
        let cache_capacity = Self::cache_capacity_target(visible_indices_count, demand);
        self.cache_capacity_last = cache_capacity;
        // Cache-bounded visible count: capacity is derived from the raw count, then feeds back.
        self.visible_page_count = visible_indices_count.min(cache_capacity.max(1)).max(1);

        // The screen is the priority authority: enqueue visible thumbnail decodes FIRST before
        // queueing off-screen dimension probes so visible tiles immediately claim worker slots.
        let screen = ScreenView {
            visible: demand.visible_indices,
            anchor: demand.anchor_index,
            moving_up: demand.moving_up,
            screen_items: demand.screen_items(),
            retarget: true,
        };

        self.prefetch(
            image_list,
            &screen,
            demand.max_texture_side,
            target_texture_side,
            demand.downscale_filter,
            demand.gif_filter,
            demand.force_triangle_filters,
        );

        let (behind, ahead) = Self::probe_window(demand);
        let cache_start = demand.anchor_index.saturating_sub(behind);
        let cache_end = (demand.anchor_index + ahead).min(image_list.len());
        // Queue dimension probes for currently visible indices ahead of off-screen range probes.
        self.queue_visible_dimension_indices(image_list, demand.visible_indices);
        self.queue_dimension_range(image_list, cache_start, cache_end);
        // Defer synchronous FileStamp::of_path probes while actively scrolling/navigating.
        if !demand.navigation_active {
            self.rearm_failed_in_window(image_list, cache_start, cache_end);
        }

        // Wanted texture-cache state; the app owns the cache (egui handles) and applies it.
        // Retention is not planned here: the cache evicts only when its byte budget is exceeded.
        DemandPlan {
            cache_capacity,
            pinned_indices: demand.visible_indices.to_vec(),
        }
    }
}
