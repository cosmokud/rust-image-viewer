//! The demand description the UI hands in, and the plan that comes back.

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

/// What the viewer currently shows; one `MangaLoader::demand` call consumes it and derives the
/// LOD, probe/preload windows and cache-capacity/pin plan.
pub struct Demand<'a> {
    pub image_list: &'a [PathBuf],
    pub layout: MangaLayoutMode,
    /// Index at the viewport top; anchors the probe and preload windows.
    pub anchor_index: usize,
    pub visible_indices: &'a [usize],
    /// Viewport page count; `cache_capacity_target` uses `max(this, visible_indices.len())`.
    pub visible_page_count: usize,
    /// Long-strip fractional viewport coverage; None for grid layouts.
    pub strip_visible_item_equivalent: Option<f32>,
    pub max_texture_side: u32,
    /// Display-derived side before LOD quantization; quantized inside the loader.
    pub target_texture_side: u32,
    pub downscale_filter: FilterType,
    pub gif_filter: FilterType,
    pub force_triangle_filters: bool,
    pub masonry_rows: usize,
    pub zoom: f32,
    /// Viewport moving toward lower indices; biases preload direction and priorities.
    pub moving_up: bool,
    /// Active scroll/navigation: skips stamp re-arm and uses the smaller NAV capacity budget.
    pub navigation_active: bool,
    /// Floor the capacity hint at 7/8 of `previous_cache_capacity` (or visible count).
    pub preserve_recent_cache: bool,
    /// Capacity from the previous demand; used by the retain floor.
    pub previous_cache_capacity: usize,
}

impl Demand<'_> {
    /// Media items that fill one viewport: the unit the drop radius is measured in.
    pub(crate) fn screen_items(&self) -> usize {
        match self.strip_visible_item_equivalent {
            // Strip: fractional coverage, so three half-visible tall pages (~1.5) ceil to 2 screens.
            Some(equivalent) if equivalent.is_finite() => equivalent.ceil().max(1.0) as usize,
            _ => self.visible_indices.len().max(1),
        }
    }
}

/// Screen-priority policy input: on-screen indices in serve order, movement direction, and the
/// screen-size unit for the keep window. `priority_for` turns it into priorities and `keep_window`
/// into the half-open range pending work is dropped outside of.
pub(crate) struct ScreenView<'a> {
    /// On-screen indices in serve order: the tile the viewport needs next comes first.
    /// Empty for a jump prime, where only `anchor` matters.
    pub(crate) visible: &'a [usize],
    /// Index at the viewport top; the only on-screen tile of a prime pass.
    pub(crate) anchor: usize,
    /// The viewport is moving towards lower indices.
    pub(crate) moving_up: bool,
    /// Items that fill one viewport; the drop radius is a multiple of this.
    pub(crate) screen_items: usize,
    /// `false` for a jump prime: it adds destination work without retargeting the screen's queue.
    pub(crate) retarget: bool,
}

impl ScreenView<'_> {
    /// Index span the viewport covers, using the anchor when nothing is visible.
    pub(crate) fn visible_span(&self) -> (usize, usize) {
        let mut iter = self.visible.iter().copied();
        let Some(first) = iter.next() else {
            return (self.anchor, self.anchor);
        };
        let (mut min_idx, mut max_idx) = (first, first);
        for idx in iter {
            if idx < min_idx {
                min_idx = idx;
            }
            if idx > max_idx {
                max_idx = idx;
            }
        }
        (min_idx, max_idx)
    }

    /// Visible index -> serve order. Built once per pass and then reused for every candidate.
    pub(crate) fn visible_rank(&self) -> HashMap<usize, i32> {
        if self.visible.is_empty() {
            // A prime has exactly one on-screen tile: its destination.
            return std::iter::once((self.anchor, 0)).collect();
        }
        self.visible
            .iter()
            .enumerate()
            .map(|(rank, index)| (*index, rank as i32))
            .collect()
    }

    /// Decode priority for `index`: on-screen tiles own the negative band ordered by `rank` (next-needed
    /// first); speculative work is distance from the viewport edge, with the runway ahead beating the
    /// region already passed as the scroll-direction tiebreak.
    pub(crate) fn priority_for(&self, index: usize, rank: &HashMap<usize, i32>) -> i32 {
        // A prime describes a destination the viewport is travelling to: it must beat even the
        // tiles still on screen, because those are about to be replaced.
        if !self.retarget && index == self.anchor {
            return PRIORITY_JUMP_TARGET;
        }
        if let Some(&position) = rank.get(&index) {
            return PRIORITY_ON_SCREEN_BASE.saturating_add(position);
        }

        let (first, last) = self.visible_span();
        let distance = if index < first {
            first - index
        } else {
            index.saturating_sub(last)
        };
        let distance = distance.min(i32::MAX as usize / 2) as i32;
        let against_scroll = if self.moving_up {
            index > last
        } else {
            index < first
        };

        PRIORITY_OFF_SCREEN_BASE
            .saturating_add(distance.saturating_mul(2))
            .saturating_add(i32::from(against_scroll))
    }

    /// Indices outside this half-open range are too far from the viewport to keep queued.
    pub(crate) fn keep_window(&self, behind: usize, ahead: usize) -> (usize, usize) {
        let (first, last) = self.visible_span();
        let screens = self
            .screen_items
            .max(1)
            .saturating_mul(SCREEN_DROP_RADIUS_SCREENS);
        let keep_behind = behind.saturating_add(screens);
        let keep_ahead = ahead.saturating_add(screens);

        (
            first.saturating_sub(keep_behind),
            last.saturating_add(keep_ahead).saturating_add(1),
        )
    }
}

/// Loader-side answers for `Demand`; the app applies them.
pub struct DemandPlan {
    /// Capacity hint for `visible_page_count`/retain floor; does not bound retained textures.
    pub cache_capacity: usize,
    /// Visible indices the texture cache must pin.
    pub pinned_indices: Vec<usize>,
}

/// Work products waiting to be consumed by the UI thread.
pub struct Taken {
    pub decoded: Vec<DecodedImage>,
    pub dimension_updates: Vec<usize>,
}

/// Pending counts main.rs polls for repaint scheduling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Backlog {
    pub loads: usize,
    pub decoded: usize,
    pub dimension_results: usize,
    pub dimension_probes: usize,
}

/// Repairs a visible-retry may carry besides a plain re-request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryRepair {
    None,
    /// Quality upgrade: `forget_indices` clears loaded+retry state (and retry ceiling), keeps in-flight.
    ForceReload,
    /// Stall heal: `reset_index_state_for` clears loading/loaded/retry/probe; skipped during backoff.
    ResetState,
}

/// Visible-item repair request; retry params for `retry_visible` / `request_visible_retry`.
pub struct VisibleRetry<'a> {
    pub image_list: &'a [PathBuf],
    pub index: usize,
    pub max_texture_side: u32,
    pub target_texture_side: u32,
    pub downscale_filter: FilterType,
    pub gif_filter: FilterType,
    pub force_triangle_filters: bool,
    pub repair: RetryRepair,
}
