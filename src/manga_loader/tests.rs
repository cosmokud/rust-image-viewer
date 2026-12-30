//! Manga loader tests: demand/prefetch windows and priority ordering, retry/re-arm pacing,
//! video probe gating and cooldowns, dimension batching, texture-cache budget/eviction, and
//! coordinator dispatch.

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

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const TARGET_SIDE: u32 = 512;
    pub(crate) const MAX_SIDE: u32 = 4096;

    pub(crate) fn paths(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("img{i:04}.png")))
            .collect()
    }

    /// `_cached` is unused (demand no longer evicts by window); kept for call-site readability.
    pub(crate) fn demand<'a>(
        list: &'a [PathBuf],
        visible: &'a [usize],
        _cached: &'a [usize],
        anchor: usize,
        layout: MangaLayoutMode,
    ) -> Demand<'a> {
        Demand {
            image_list: list,
            layout,
            anchor_index: anchor,
            visible_indices: visible,
            visible_page_count: visible.len().max(1),
            strip_visible_item_equivalent: (!layout.is_grid()).then_some(1.5),
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            masonry_rows: 3,
            zoom: 1.0,
            moving_up: false,
            navigation_active: false,
            preserve_recent_cache: false,
            previous_cache_capacity: MANGA_CACHE_MIN_ENTRIES,
        }
    }

    /// Dimension window `(start, end)` of the last queued probe operation (`demand` queues an
    /// optional `is_visible` batch followed by the range batch; `prime` queues one range batch).
    pub(crate) fn dim_window(loader: &MangaLoader) -> (usize, usize) {
        let probe = loader.probe.as_ref().expect("probe channels");
        let mut reqs: Vec<DimRequest> = Vec::new();
        while let Ok(req) = probe.dim_requests.try_recv() {
            reqs.push(req);
        }
        let last = reqs
            .pop()
            .expect("demand must enqueue a dimension probe window");
        let mut min_idx: Option<usize> = None;
        let mut max_idx: Option<usize> = None;
        let mut include = |req: &DimRequest| {
            for &(idx, _) in &req.items {
                min_idx = Some(min_idx.map_or(idx, |m| m.min(idx)));
                max_idx = Some(max_idx.map_or(idx, |m| m.max(idx)));
            }
        };
        if !last.is_visible {
            if let Some(prev) = reqs.last().filter(|req| req.is_visible) {
                include(prev);
            }
        }
        include(&last);
        let start = min_idx.expect("demand must enqueue a dimension probe window");
        let end = max_idx.expect("demand must enqueue a dimension probe window") + 1;
        (start, end)
    }

    /// Drain the decode queue in service order (lowest numeric priority first, FIFO on ties).
    /// Stand-in for the coordinator's single-slot `pop_one` dispatch loop.
    pub(crate) fn preload_requests(loader: &MangaLoader) -> Vec<LoadRequest> {
        loader
            .probe
            .as_ref()
            .expect("probe channels")
            .scheduler
            .drain()
            .into_iter()
            .map(|scheduled| scheduled.item)
            .collect()
    }

    /// The decode queue in service order, without draining it.
    pub(crate) fn peek_requests(loader: &MangaLoader) -> Vec<Scheduled<LoadRequest>> {
        loader
            .probe
            .as_ref()
            .expect("probe channels")
            .scheduler
            .peek()
    }

    /// Drain the queue, returning only urgent visible-repair entries; the rest are re-enqueued.
    pub(crate) fn urgent_requests(loader: &MangaLoader) -> Vec<Scheduled<LoadRequest>> {
        let mut urgent = Vec::new();
        let mut rest = Vec::new();
        for scheduled in loader
            .probe
            .as_ref()
            .expect("probe channels")
            .scheduler
            .drain()
        {
            if scheduled.priority <= PRIORITY_URGENT_RETRY {
                urgent.push(scheduled);
            } else {
                rest.push(scheduled);
            }
        }
        for scheduled in rest {
            loader.enqueue_load(scheduled.priority, scheduled.item);
        }
        urgent
    }

    pub(crate) fn inject_dimensions(
        loader: &MangaLoader,
        items: Vec<(usize, u32, u32, MangaMediaType)>,
    ) {
        let results = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .dim_results
            .clone();
        results
            .try_send(DimResult {
                generation: loader.current_generation,
                items,
                fallback: Vec::new(),
                deferred: Vec::new(),
            })
            .expect("dimension result channel has room");
    }

    #[test]
    pub(crate) fn video_probe_gate_releases_permit_on_early_return() {
        fn probe_that_bails(gate: &std::sync::Arc<VideoProbeGate>) -> Option<u32> {
            let _permit = gate.acquire_timeout(Duration::from_millis(1))?;
            None
        }

        let gate = std::sync::Arc::new(VideoProbeGate::new(2));
        assert_eq!(probe_that_bails(&gate), None);
        assert_eq!(gate.available(), 2);

        let first = gate.acquire_timeout(Duration::from_millis(1)).unwrap();
        let second = gate.acquire_timeout(Duration::from_millis(1)).unwrap();
        assert!(gate.acquire_timeout(Duration::from_millis(1)).is_none());

        drop(first);
        let third = gate.acquire_timeout(Duration::from_millis(1));
        assert!(third.is_some());
        drop(third);
        drop(second);
        assert_eq!(gate.available(), 2);
    }

    #[test]
    pub(crate) fn parked_dim_chunks_are_never_dropped() {
        let (tx, rx) = crossbeam_channel::bounded::<DimResult>(1);
        let mut parked = std::collections::VecDeque::new();
        let chunk = |index: usize| DimResult {
            generation: 0,
            items: vec![(index, 640, 480, MangaMediaType::StaticImage)],
            fallback: Vec::new(),
            deferred: Vec::new(),
        };

        // First chunk fills the only slot, the second cannot follow it.
        assert_eq!(
            MangaLoader::queue_dim_chunk(&tx, chunk(0), &mut parked),
            DimSend::Flushed
        );
        assert_eq!(
            MangaLoader::queue_dim_chunk(&tx, chunk(1), &mut parked),
            DimSend::Parked
        );
        assert_eq!(
            MangaLoader::queue_dim_chunk(&tx, chunk(2), &mut parked),
            DimSend::Parked
        );
        assert_eq!(parked.len(), 2);

        // Draining the channel releases the parked chunks in order, one slot at a time.
        assert!(rx.try_recv().is_ok());
        assert_eq!(
            MangaLoader::flush_parked_dim_chunks(&tx, &mut parked),
            DimSend::Parked
        );
        assert_eq!(parked.len(), 1);
        assert!(rx.try_recv().is_ok());
        assert_eq!(
            MangaLoader::flush_parked_dim_chunks(&tx, &mut parked),
            DimSend::Flushed
        );
        assert!(parked.is_empty());
        let got: Vec<usize> = [rx.try_recv(), rx.try_recv()]
            .into_iter()
            .flatten()
            .map(|res| res.items[0].0)
            .collect();
        assert_eq!(got, vec![2]);
    }

    #[test]
    pub(crate) fn video_probe_permit_count_scales_with_cores_within_bounds() {
        let count = video_probe_permit_count();
        assert!((MIN_CONCURRENT_VIDEO_PROBES..=MAX_CONCURRENT_VIDEO_PROBES).contains(&count));
    }

    #[test]
    pub(crate) fn probe_cooldown_blocks_until_cleared_or_window_moves() {
        // Indices unique to this test: the map is shared with every real worker.
        let cooled = 99_001;
        start_probe_cooldown(cooled);
        assert!(probe_cooldown_active(cooled));

        clear_probe_cooldown(cooled);
        assert!(!probe_cooldown_active(cooled));

        for index in [99_002, 99_003, 99_004] {
            start_probe_cooldown(index);
        }
        clear_probe_cooldowns_outside(99_003, 99_004);
        assert!(!probe_cooldown_active(99_002), "left the window");
        assert!(probe_cooldown_active(99_003), "still visible");
        assert!(!probe_cooldown_active(99_004), "window is half-open");

        clear_all_probe_cooldowns();
        assert!(!probe_cooldown_active(99_003));
    }

    #[test]
    pub(crate) fn tile_probe_chain_takes_one_permit() {
        // A tile hands its permit down the probe chain: no second acquisition while holding one.
        let gate = std::sync::Arc::new(VideoProbeGate::new(1));
        let held = gate.acquire_timeout(Duration::from_millis(1)).unwrap();
        let mut owned = None;
        assert!(probe_permit(Some(&held), &mut owned).is_some());
        assert!(owned.is_none(), "nested acquire would deadlock the gate");
        assert_eq!(gate.available(), 0);

        // Without a ticket the chain takes its own permit from the shared gate.
        let mut owned = None;
        drop(held);
        assert!(probe_permit(None, &mut owned).is_some());
        assert!(owned.is_some());
    }

    #[test]
    pub(crate) fn demand_probe_window_matches_grid_rows_arithmetic() {
        let list = paths(400);
        let visible = [40usize];

        // rows 3, 1 visible: forward max(2, 24) = 24, backward max(1, 12) = 12.
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 40, MangaLayoutMode::Masonry));
        assert_eq!(dim_window(&loader), (28, 64));

        let mut up = demand(&list, &visible, &[], 40, MangaLayoutMode::Masonry);
        up.moving_up = true;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&up);
        assert_eq!(dim_window(&loader), (16, 52));
    }

    #[test]
    pub(crate) fn demand_probe_window_scales_with_visible_count() {
        let list = paths(400);
        let visible = [19usize, 20, 21, 22, 23, 24];

        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 21, MangaLayoutMode::Masonry));
        assert_eq!(dim_window(&loader), (9, 45));

        let mut up = demand(&list, &visible, &[], 21, MangaLayoutMode::Masonry);
        up.moving_up = true;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&up);
        assert_eq!(dim_window(&loader), (0, 33));
    }

    #[test]
    pub(crate) fn demand_probe_window_clamps_to_list_edges() {
        let list = paths(50);

        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Gallery));
        assert_eq!(dim_window(&loader), (0, 24));

        let mut up = demand(&list, &[49], &[], 49, MangaLayoutMode::Gallery);
        up.moving_up = true;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&up);
        assert_eq!(dim_window(&loader), (25, 50));
    }

    #[test]
    pub(crate) fn demand_out_of_range_anchor_queues_nothing() {
        let list = paths(50);
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &[999], &[], 999, MangaLayoutMode::Masonry));

        assert_eq!(loader.backlog().dimension_probes, 0);
        assert!(preload_requests(&loader).is_empty());
    }

    #[test]
    pub(crate) fn demand_probe_window_uses_strip_fractional_coverage() {
        let list = paths(200);
        let visible = [30usize, 31];

        // 1.5 visible pages -> behind ceil(1.5) = 2, ahead ceil(3.0) = 3.
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(
            &list,
            &visible,
            &[],
            30,
            MangaLayoutMode::LongStrip,
        ));
        assert_eq!(dim_window(&loader), (28, 33));

        let mut up = demand(&list, &visible, &[], 30, MangaLayoutMode::LongStrip);
        up.moving_up = true;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&up);
        assert_eq!(dim_window(&loader), (27, 32));
    }

    #[test]
    pub(crate) fn demand_preload_window_biases_towards_scroll_direction() {
        let list = paths(200);
        let mut loader = MangaLoader::without_workers();

        // Anchor moves forward: 3 ahead, 2 behind around 60 -> 58..=63.
        loader.demand(&demand(
            &list,
            &[60usize],
            &[],
            60,
            MangaLayoutMode::LongStrip,
        ));
        let indices = preload_requests(&loader)
            .iter()
            .map(|req| req.index)
            .collect::<Vec<_>>();
        assert_eq!(indices.len(), 6);
        assert!(indices.iter().all(|idx| (58..=63).contains(idx)));

        // Anchor moves back: the bias flips -> 3 behind, 2 ahead around 50 = 47..=52.
        loader.demand(&demand(
            &list,
            &[50usize],
            &[],
            50,
            MangaLayoutMode::LongStrip,
        ));
        let indices = preload_requests(&loader)
            .iter()
            .map(|req| req.index)
            .collect::<Vec<_>>();
        assert!(indices.iter().all(|idx| (47..=52).contains(idx)));
        assert!(indices.contains(&47));
        assert!(indices.contains(&52));
    }

    #[test]
    pub(crate) fn on_screen_tiles_are_served_before_the_speculative_runway() {
        let list = paths(200);
        let mut loader = MangaLoader::without_workers();
        // The caller hands the visible band in serve order (leading edge first).
        loader.demand(&demand(
            &list,
            &[60usize, 61, 62],
            &[],
            60,
            MangaLayoutMode::Masonry,
        ));

        let requests = peek_requests(&loader);
        assert!(!requests.is_empty());
        assert_eq!(
            requests
                .iter()
                .take(3)
                .map(|req| req.item.index)
                .collect::<Vec<_>>(),
            vec![60, 61, 62],
            "the visible band must be the first wave"
        );
        assert_eq!(
            requests
                .iter()
                .filter(|req| req.priority < PRIORITY_OFF_SCREEN_BASE)
                .count(),
            3,
            "only on-screen tiles may own the negative priority band"
        );

        // Ties favor the runway ahead: its first request is never farther than the first behind.
        let first_ahead = requests
            .iter()
            .find(|req| req.item.index > 62)
            .unwrap()
            .item
            .index;
        let first_behind = requests
            .iter()
            .find(|req| req.item.index < 60)
            .unwrap()
            .item
            .index;
        assert!(first_ahead.abs_diff(62) <= first_behind.abs_diff(60));
    }

    #[test]
    pub(crate) fn a_settled_screen_never_drops_what_it_just_queued() {
        let list = paths(400);
        let mut loader = MangaLoader::without_workers();
        let demand = demand(&list, &[100usize], &[], 100, MangaLayoutMode::Masonry);
        loader.demand(&demand);
        let queued = peek_requests(&loader).len();
        let dropped = loader.screen_priority_stats().dropped;

        // Same viewport again: nothing re-keyed or dropped. The keep window must stay a
        // superset of the prefetch window, or a pass drops the runway the next pass re-queues.
        loader.demand(&demand);
        assert_eq!(
            loader.screen_priority_stats().dropped,
            dropped,
            "a settled screen must not churn its own runway"
        );
        assert_eq!(peek_requests(&loader).len(), queued);
    }

    #[test]
    pub(crate) fn a_jump_destination_outranks_the_screen_it_is_replacing() {
        let list = paths(400);
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(
            &list,
            &[10usize],
            &[],
            10,
            MangaLayoutMode::Masonry,
        ));

        // Home/End and scrollbar jumps prime the destination without retargeting the queue.
        loader.prime(
            &list,
            300,
            MAX_SIDE,
            TARGET_SIDE,
            FilterType::Triangle,
            FilterType::Triangle,
            false,
        );

        let requests = peek_requests(&loader);
        assert_eq!(requests.first().map(|req| req.item.index), Some(300));
        assert_eq!(requests[0].priority, PRIORITY_JUMP_TARGET);
        let still_on_screen = requests
            .iter()
            .find(|req| req.item.index == 10)
            .expect("the old screen must not be dropped by a prime");
        assert!(still_on_screen.priority > PRIORITY_JUMP_TARGET);
        assert!(still_on_screen.priority < PRIORITY_OFF_SCREEN_BASE);
    }

    #[test]
    pub(crate) fn retarget_promotes_a_queued_tile_that_scrolled_into_view() {
        let list = paths(400);
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(
            &list,
            &[100usize],
            &[],
            100,
            MangaLayoutMode::Masonry,
        ));

        let speculative = peek_requests(&loader)
            .into_iter()
            .find(|req| req.item.index == 110)
            .expect("110 is inside the keep window")
            .priority;
        assert!(speculative >= PRIORITY_OFF_SCREEN_BASE);

        // Frame-path sync lands on 110: the queued entry jumps bands without a second decode.
        let screen = ScreenView {
            visible: &[110],
            anchor: 110,
            moving_up: false,
            screen_items: 1,
            retarget: true,
        };
        assert!(loader.retarget_pending(&screen) > 0);

        let promoted = peek_requests(&loader)
            .into_iter()
            .find(|req| req.item.index == 110)
            .expect("still queued")
            .priority;
        assert!(promoted < PRIORITY_OFF_SCREEN_BASE);
        assert!(promoted < speculative);
    }

    #[test]
    pub(crate) fn leaving_the_keep_window_drops_pending_work_and_rearms_it() {
        let list = paths(400);
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(
            &list,
            &[10usize],
            &[],
            10,
            MangaLayoutMode::LongStrip,
        ));
        assert!(peek_requests(&loader)
            .iter()
            .any(|req| req.item.index == 10));
        assert!(loader.is_index_in_flight(10));

        // Jump far away: index 10 is more than two screens behind the new viewport.
        loader.demand(&demand(
            &list,
            &[200usize],
            &[],
            200,
            MangaLayoutMode::LongStrip,
        ));
        assert!(
            !peek_requests(&loader)
                .iter()
                .any(|req| req.item.index == 10),
            "work the viewport left behind must not stay queued"
        );
        assert!(
            !loader.is_index_in_flight(10),
            "a dropped request must stop reading as in-flight, or it can never be re-requested"
        );
        assert!(peek_requests(&loader)
            .iter()
            .any(|req| req.item.index == 200));

        // Coming back re-requests it: the drop was never a permanent decision.
        loader.demand(&demand(
            &list,
            &[10usize],
            &[],
            10,
            MangaLayoutMode::LongStrip,
        ));
        assert!(peek_requests(&loader)
            .iter()
            .any(|req| req.item.index == 10));
    }

    #[test]
    pub(crate) fn demand_lod_side_quantizes_up_and_caps_by_source_box() {
        let list = paths(10);
        let visible = [0usize];

        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 0, MangaLayoutMode::LongStrip));
        // 512 is already an LOD bucket; 300 lies between buckets and rounds up to 384.
        assert_eq!(
            preload_requests(&loader)
                .iter()
                .find(|req| req.index == 0)
                .map(|req| req.target_texture_side),
            Some(512)
        );

        let mut unquantized = demand(&list, &visible, &[], 0, MangaLayoutMode::LongStrip);
        unquantized.target_texture_side = 300;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&unquantized);
        assert_eq!(
            preload_requests(&loader)
                .iter()
                .find(|req| req.index == 0)
                .map(|req| req.target_texture_side),
            Some(384)
        );

        let mut loader = MangaLoader::without_workers();
        loader
            .dimension_cache
            .insert(0, (120, 180, MangaMediaType::StaticImage));
        loader.demand(&demand(&list, &visible, &[], 0, MangaLayoutMode::LongStrip));
        // Quantized 512 capped by the 180px source long side.
        assert_eq!(
            preload_requests(&loader)
                .iter()
                .find(|req| req.index == 0)
                .map(|req| req.target_texture_side),
            Some(180)
        );
    }

    #[test]
    pub(crate) fn demand_lod_side_clamps_zero_and_one() {
        let list = paths(4);
        let visible = [0usize];

        let mut zero_target = demand(&list, &visible, &[], 0, MangaLayoutMode::LongStrip);
        zero_target.target_texture_side = 0;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&zero_target);
        assert_eq!(
            preload_requests(&loader)
                .first()
                .map(|req| req.target_texture_side),
            Some(96)
        );

        let mut tiny_max = demand(&list, &visible, &[], 0, MangaLayoutMode::LongStrip);
        tiny_max.target_texture_side = 0;
        tiny_max.max_texture_side = 1;
        let mut loader = MangaLoader::without_workers();
        loader.demand(&tiny_max);
        let requests = preload_requests(&loader);
        assert_eq!(requests.first().map(|req| req.target_texture_side), Some(1));
        assert!(requests.iter().all(|req| req.max_texture_side == 1));
    }

    #[test]
    pub(crate) fn demand_capacity_grid_and_strip_zoom_tiers() {
        let list = paths(10);
        let visible = [0usize, 1, 2];

        // Grid rows 3, zoom 0.8 (zoom factor 2): 3 visible * (3+3) density * 2 = 36 -> 64 floor.
        let mut loader = MangaLoader::without_workers();
        let mut grid = demand(&list, &visible, &[], 1, MangaLayoutMode::Masonry);
        grid.zoom = 0.8;
        let plan = loader.demand(&grid);
        assert_eq!(plan.cache_capacity, 64);

        // Strip zoom 0.8 (zoom factor 1): 3 visible * 5 * 1 = 15 -> 64 floor.
        let mut loader = MangaLoader::without_workers();
        let mut strip = demand(&list, &visible, &[], 1, MangaLayoutMode::LongStrip);
        strip.zoom = 0.8;
        let plan = loader.demand(&strip);
        assert_eq!(plan.cache_capacity, 64);

        // Strip zoom 0.4 (zoom factor 3): 6 visible * 5 * 3 = 90.
        let mut loader = MangaLoader::without_workers();
        let six: Vec<usize> = (0..6).collect();
        let mut strip = demand(&list, &six, &[], 1, MangaLayoutMode::LongStrip);
        strip.zoom = 0.4;
        let plan = loader.demand(&strip);
        assert_eq!(plan.cache_capacity, 90);
    }

    #[test]
    pub(crate) fn demand_capacity_clamps_to_byte_budget_for_huge_folders() {
        let list = paths(400);
        let visible: Vec<usize> = (0..40).collect();
        let mut dense = demand(&list, &visible, &[], 10, MangaLayoutMode::Masonry);
        dense.masonry_rows = 10;
        dense.zoom = 0.3;

        // target_texture_side 512: density target clamps to 1024, byte budget allows 512.
        let mut loader = MangaLoader::without_workers();
        let plan = loader.demand(&dense);
        assert_eq!(plan.cache_capacity, 512);

        // target_texture_side 4096: byte budget collapses to the 64-entry floor.
        dense.target_texture_side = 4096;
        let mut loader = MangaLoader::without_workers();
        let plan = loader.demand(&dense);
        assert_eq!(plan.cache_capacity, 64);
    }

    #[test]
    pub(crate) fn demand_keeps_preserved_capacity_floor_while_navigating() {
        let list = paths(10);
        let visible = [0usize, 1];
        let mut preserve = demand(&list, &visible, &[], 1, MangaLayoutMode::LongStrip);
        preserve.preserve_recent_cache = true;
        preserve.previous_cache_capacity = 200;

        let mut loader = MangaLoader::without_workers();
        let plan = loader.demand(&preserve);
        // Retain floor = 200 * 7/8 = 175, above the 64-entry computed target.
        assert_eq!(plan.cache_capacity, 175);
        assert_eq!(plan.pinned_indices, visible.to_vec());
    }

    #[test]
    pub(crate) fn demand_keeps_loaded_entries_outside_the_prefetch_window() {
        let list = paths(300);
        let visible = [40usize, 41];
        let cached = [0usize, 41, 90, 200];
        let mut loader = MangaLoader::without_workers();
        for idx in cached {
            loader.loaded_levels.write().insert(idx, TARGET_SIDE);
        }

        let plan = loader.demand(&demand(
            &list,
            &visible,
            &cached,
            40,
            MangaLayoutMode::Masonry,
        ));

        assert_eq!(plan.pinned_indices, visible.to_vec());
        // Scrolling away must not discard the level of a tile that is still cached: the texture
        // cache alone decides what to release, and only when its byte budget is exceeded.
        for idx in cached {
            assert!(
                loader.loaded_levels.read().contains_key(&idx),
                "index {idx} was forgotten by demand"
            );
        }
    }

    /// One 256x256 RGBA texture plus its mip allowance, as the cache accounts it.
    pub(crate) const TILE_256_BYTES: usize = 256 * 256 * 4 * 4 / 3;

    pub(crate) fn test_texture(ctx: &egui::Context, name: &str, side: u32) -> egui::TextureHandle {
        let pixels = vec![egui::Color32::WHITE; (side * side) as usize];
        ctx.load_texture(
            name,
            egui::ColorImage::new([side as usize, side as usize], pixels),
            egui::TextureOptions::NEAREST,
        )
    }

    #[test]
    pub(crate) fn texture_cache_keeps_entries_that_fit_the_byte_budget() {
        let ctx = egui::Context::default();
        let mut cache = MangaTextureCache::with_byte_budget(4 * 1024 * 1024);

        for idx in 0..3 {
            let texture = test_texture(&ctx, &format!("t{idx}"), 256);
            let evicted = cache.insert_with_type(
                idx,
                PathBuf::from(format!("img{idx}.png")),
                texture,
                256,
                256,
                MangaMediaType::StaticImage,
            );
            assert!(evicted.is_empty(), "index {idx} evicted under budget");
        }

        assert_eq!(cache.total_entries(), 3);
        assert_eq!(cache.resident_bytes(), 3 * TILE_256_BYTES);
        assert_eq!(cache.resident_bytes(), cache.recomputed_resident_bytes());
    }

    #[test]
    pub(crate) fn tiled_slot_gpu_handles_keep_the_resident_total_in_sync() {
        let ctx = egui::Context::default();
        let mut cache = MangaTextureCache::with_byte_budget(64 * 1024 * 1024);
        let path = PathBuf::from("tall_page.png");
        let source =
            crate::texture_upload::rgba_slice_to_color_image(64, 64, &vec![10; 64 * 64 * 4]);
        let tiled = TiledMangaTexture {
            tile_height: 64,
            slots: vec![MangaTileSlot {
                y_start: 0,
                height: 64,
                source,
                gpu: None,
            }],
        };
        cache.insert_tiled(0, path.clone(), tiled, 64, 64, MangaMediaType::StaticImage);
        let cpu_bytes = 64 * 64 * 4;
        let gpu_bytes = 64 * 64 * 4 * 4 / 3;
        assert_eq!(cache.resident_bytes(), cpu_bytes);

        let texture = test_texture(&ctx, "slot", 64);
        assert!(cache.set_tiled_slot_gpu(0, &path, 0, texture));
        assert_eq!(cache.resident_bytes(), cpu_bytes + gpu_bytes);
        assert_eq!(cache.resident_bytes(), cache.recomputed_resident_bytes());

        // Keep only slot 1..=1: slot 0 (the only one present) drops back to CPU-only bytes.
        assert_eq!(cache.evict_tiled_gpu_handles_except(0, Some(1..=1)), 1);
        assert_eq!(cache.resident_bytes(), cpu_bytes);
        assert_eq!(cache.resident_bytes(), cache.recomputed_resident_bytes());

        cache.remove(0);
        assert_eq!(cache.resident_bytes(), 0);
        assert_eq!(cache.resident_bytes(), cache.recomputed_resident_bytes());
    }

    #[test]
    pub(crate) fn texture_cache_evicts_lru_only_when_over_the_byte_budget() {
        let ctx = egui::Context::default();
        // Room for exactly one 256x256 tile.
        let mut cache = MangaTextureCache::with_byte_budget(TILE_256_BYTES + 1024);

        for idx in 0..3 {
            let texture = test_texture(&ctx, &format!("t{idx}"), 256);
            cache.insert_with_type(
                idx,
                PathBuf::from(format!("img{idx}.png")),
                texture,
                256,
                256,
                MangaMediaType::StaticImage,
            );
        }

        assert_eq!(cache.cached_indices(), vec![2]);
    }

    #[test]
    pub(crate) fn texture_cache_never_evicts_pinned_visible_tiles() {
        let ctx = egui::Context::default();
        let mut cache = MangaTextureCache::with_byte_budget(TILE_256_BYTES + 1024);
        cache.set_pinned_indices([0]);

        for idx in 0..2 {
            let texture = test_texture(&ctx, &format!("t{idx}"), 256);
            cache.insert_with_type(
                idx,
                PathBuf::from(format!("img{idx}.png")),
                texture,
                256,
                256,
                MangaMediaType::StaticImage,
            );
        }

        assert_eq!(cache.cached_indices(), vec![0]);
        assert!(cache.contains_for_path(0, Path::new("img0.png")));
    }

    #[test]
    pub(crate) fn lowering_the_byte_budget_releases_off_screen_entries() {
        let ctx = egui::Context::default();
        let mut cache = MangaTextureCache::with_byte_budget(4 * 1024 * 1024);
        for idx in 0..3 {
            let texture = test_texture(&ctx, &format!("t{idx}"), 256);
            cache.insert_with_type(
                idx,
                PathBuf::from(format!("img{idx}.png")),
                texture,
                256,
                256,
                MangaMediaType::StaticImage,
            );
        }

        let evicted = cache.set_max_bytes(TILE_256_BYTES + 1024);
        assert_eq!(evicted, vec![0, 1]);
        assert_eq!(cache.cached_indices(), vec![2]);
    }

    #[test]
    pub(crate) fn cancel_all_drops_pending_work_but_keeps_dimensions() {
        let list = paths(120);
        let visible = [10usize];
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(
            &list,
            &visible,
            &[],
            10,
            MangaLayoutMode::LongStrip,
        ));
        inject_dimensions(
            &mut loader,
            vec![(12, 400, 600, MangaMediaType::StaticImage)],
        );
        loader.take(0, 4);
        assert_eq!(loader.get_dimensions(12), Some((400, 600)));

        let backlog = loader.backlog();
        assert!(backlog.loads > 0);
        assert!(backlog.dimension_probes > 0);

        loader.cancel_all();
        let backlog = loader.backlog();
        assert_eq!(backlog.loads, 0);
        assert_eq!(backlog.decoded, 0);
        assert_eq!(backlog.dimension_results, 0);
        assert_eq!(backlog.dimension_probes, 0);
        assert_eq!(loader.get_dimensions(12), Some((400, 600)));
    }

    #[test]
    pub(crate) fn clear_and_cancel_all_are_separate_behaviours() {
        let mut loader = MangaLoader::without_workers();
        loader
            .dimension_cache
            .insert(3, (500, 700, MangaMediaType::StaticImage));

        loader.cancel_all();
        assert_eq!(loader.get_dimensions(3), Some((500, 700)));

        loader.clear_preserving_dimensions();
        assert_eq!(loader.get_dimensions(3), Some((500, 700)));

        loader.clear();
        assert_eq!(loader.get_dimensions(3), None);
    }

    #[test]
    pub(crate) fn inflight_cap_bounds_prefetch_but_never_starves_visible_index() {
        let list = paths(400);
        let mut loader = MangaLoader::without_workers();

        // First demand establishes the baseline window; the second is a one-index scroll.
        loader.last_visible_index = 200;
        loader.demand(&demand(&list, &[200], &[], 200, MangaLayoutMode::Masonry));
        let _ = preload_requests(&loader);

        // Simulate a scroll storm: 500 decodes already in flight, all far from the next viewport.
        {
            let generation = loader.current_generation;
            let mut loading = loader.loading_indices.write();
            loading.clear();
            for idx in 1000..1500 {
                loading.insert(idx, generation);
            }
        }

        loader.demand(&demand(&list, &[201], &[], 201, MangaLayoutMode::Masonry));

        assert!(
            loader.loading_indices.read().contains_key(&201),
            "visible index must bypass the in-flight cap"
        );
        assert_eq!(
            loader.loading_indices.read().len(),
            501,
            "cap spilled: only the visible index may be added while 500 are in flight"
        );
        let queued: Vec<usize> = preload_requests(&loader)
            .iter()
            .map(|req| req.index)
            .collect();
        assert_eq!(queued, vec![201]);
    }

    #[test]
    pub(crate) fn retry_visible_requeues_urgently_after_forget() {
        let list = paths(40);
        let mut loader = MangaLoader::without_workers();
        let retry = VisibleRetry {
            image_list: &list,
            index: 7,
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            repair: RetryRepair::ForceReload,
        };
        assert!(loader.retry_visible(&retry));

        let urgent = urgent_requests(&loader);
        assert_eq!(urgent.len(), 1);
        assert_eq!(urgent[0].item.index, 7);
        assert_eq!(urgent[0].priority, PRIORITY_URGENT_RETRY);

        // Already in flight: a second retry must not stack another request.
        assert!(!loader.retry_visible(&retry));
        assert!(urgent_requests(&loader).is_empty());
    }

    #[test]
    pub(crate) fn retry_visible_after_mark_unloaded_reloads_a_satisfied_index() {
        let list = paths(40);
        let mut loader = MangaLoader::without_workers();
        // Pretend the index is loaded at full LOD and not in flight.
        loader.loaded_levels.write().insert(7, MAX_SIDE);

        let mut retry = VisibleRetry {
            image_list: &list,
            index: 7,
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            repair: RetryRepair::ForceReload,
        };
        assert!(loader.retry_visible(&retry));
        assert_eq!(urgent_requests(&loader).len(), 1);

        loader.forget_indices([7]);
        (retry.repair, retry.index) = (RetryRepair::ResetState, 8);
        loader
            .loading_indices
            .write()
            .insert(8, loader.current_generation);
        assert!(loader.retry_visible(&retry));
        assert!(loader.loading_indices.read().get(&8) == Some(&loader.current_generation));
    }

    #[test]
    pub(crate) fn reset_index_state_forgets_one_index_only() {
        let list = paths(40);
        let visible = [10usize];
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(
            &list,
            &visible,
            &[],
            10,
            MangaLayoutMode::LongStrip,
        ));

        let before = loader.backlog().loads;
        assert!(before > 1);
        loader.reset_index_state_for(10);

        assert_eq!(loader.backlog().loads, before - 1);
        assert!(!loader.loading_indices.read().contains_key(&10));
        assert!(loader.loading_indices.read().contains_key(&11));
    }

    #[test]
    pub(crate) fn sync_visible_index_keeps_pending_work_and_tracks_direction() {
        let list = paths(300);
        let visible = [10usize];
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 10, MangaLayoutMode::Masonry));
        let loads_before = loader.backlog().loads;
        assert!(loads_before > 0);
        let generation_before = loader.current_generation;

        loader.sync_visible_index(280);
        assert_eq!(
            loader.backlog().loads,
            loads_before,
            "a far jump must keep in-flight decodes so scrolling back is a redraw"
        );
        assert_eq!(loader.current_generation, generation_before);
        assert_eq!(loader.scroll_direction, 1);
        assert_eq!(loader.last_visible_index, 280);

        loader.sync_visible_index(3);
        assert_eq!(loader.scroll_direction, -1);
        assert_eq!(loader.last_visible_index, 3);
    }

    #[test]
    pub(crate) fn take_applies_dimension_results_once_per_change() {
        let mut loader = MangaLoader::without_workers();
        inject_dimensions(
            &mut loader,
            vec![(5, 800, 1200, MangaMediaType::StaticImage)],
        );

        let taken = loader.take(0, 4);
        assert!(taken.decoded.is_empty());
        assert_eq!(taken.dimension_updates, vec![5]);
        assert_eq!(loader.get_dimensions(5), Some((800, 1200)));
        assert_eq!(loader.get_media_type(5), Some(MangaMediaType::StaticImage));

        // Same dimensions again: already satisfied, so no update and no new request.
        inject_dimensions(
            &mut loader,
            vec![(5, 800, 1200, MangaMediaType::StaticImage)],
        );
        let taken = loader.take(0, 4);
        assert!(taken.dimension_updates.is_empty());
        assert!(preload_requests(&loader).is_empty());
    }

    #[test]
    pub(crate) fn unloadable_index_is_skipped_by_every_request_path() {
        let dir = std::env::temp_dir().join(format!(
            "riv_unloadable_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("corrupt.gif");
        std::fs::write(&path, b"GIF89a truncated").unwrap();
        let list = vec![path.clone()];

        let mut loader = MangaLoader::without_workers();
        loader.mark_unloadable(0, path.as_path());

        // Prefetch window, visible retry and the pump's idle check must all leave it alone.
        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Masonry));
        assert!(
            preload_requests(&loader).is_empty(),
            "an unloadable index must not be queued by prefetch"
        );
        assert!(urgent_requests(&loader).is_empty());

        let retry = VisibleRetry {
            image_list: &list,
            index: 0,
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            repair: RetryRepair::ForceReload,
        };
        assert!(!loader.retry_visible(&retry));
        assert!(!loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));
        assert!(loader.retry_blocked(0));

        // A rewritten file revives it.
        std::fs::write(&path, b"still corrupt, but a different file").unwrap();
        loader
            .retry_state
            .write()
            .get_mut(&0)
            .unwrap()
            .stamp_checked_at = Instant::now() - FAILED_STAMP_RECHECK;
        let rearmed = loader.rearm_failed_in_window(&list, 0, 1);
        assert_eq!(rearmed, 1);
        assert!(!loader.retry_blocked(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    pub(crate) fn visible_retry_refuses_an_index_past_the_retry_ceiling() {
        let list = paths(40);
        let mut loader = MangaLoader::without_workers();
        loader.retry_state.write().insert(
            7,
            RetryState {
                attempts: PRELOAD_RETRY_MAX_ATTEMPTS,
                next_retry_at: Instant::now(),
                stamp: None,
                stamp_checked_at: Instant::now(),
            },
        );

        let retry = VisibleRetry {
            image_list: &list,
            index: 7,
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            repair: RetryRepair::ForceReload,
        };

        // Without this the tile heal/upgrade paths keep clearing the level of a corrupt file
        // and re-queue it, which is the churn that pegged the CPU.
        assert!(!loader.retry_visible(&retry));
        assert!(urgent_requests(&loader).is_empty());
    }

    #[test]
    pub(crate) fn demand_skips_indices_already_loaded_at_sufficient_lod() {
        let list = paths(30);
        let visible = [10usize];
        let mut loader = MangaLoader::without_workers();
        loader.loaded_levels.write().insert(10, MAX_SIDE);

        loader.demand(&demand(
            &list,
            &visible,
            &[],
            10,
            MangaLayoutMode::LongStrip,
        ));
        let requests = preload_requests(&loader);
        assert!(!requests.is_empty());
        assert!(requests.iter().all(|req| req.index != 10));
    }

    #[test]
    pub(crate) fn demand_outstanding_tracks_pump_need_not_in_flight_work() {
        let list = paths(3);
        let mut loader = MangaLoader::without_workers();
        // Source box known, so the LOD target is reachable by the file.
        loader
            .dimension_cache
            .insert(0, (4000, 4000, MangaMediaType::StaticImage));
        loader
            .dimension_cache
            .insert(1, (4000, 4000, MangaMediaType::StaticImage));

        // Nothing in flight, nothing loaded.
        assert!(loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));

        // In flight for the active generation.
        loader
            .loading_indices
            .write()
            .insert(0, loader.current_generation);
        assert!(!loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));

        // Loaded below target -> still outstanding; at target -> satisfied.
        loader.loading_indices.write().clear();
        loader.loaded_levels.write().insert(0, TARGET_SIDE / 2);
        assert!(loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));
        loader.loaded_levels.write().insert(0, TARGET_SIDE);
        assert!(!loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));

        // Retry ceiling on an image -> satisfied; a video stays outstanding while a revive is due.
        loader.loaded_levels.write().clear();
        loader.retry_state.write().insert(
            1,
            RetryState {
                attempts: PRELOAD_RETRY_MAX_ATTEMPTS,
                next_retry_at: Instant::now(),
                stamp: None,
                stamp_checked_at: Instant::now(),
            },
        );
        assert!(!loader.demand_outstanding(&list, &[1], MAX_SIDE, TARGET_SIDE));
    }

    #[test]
    pub(crate) fn take_honours_the_dimension_result_limit() {
        let items = (0..8)
            .map(|idx| (idx, 100 + idx as u32, 200, MangaMediaType::StaticImage))
            .collect();
        let mut loader = MangaLoader::without_workers();
        inject_dimensions(&mut loader, items);

        let taken = loader.take(0, 1);
        // One message may carry several indices; the limit bounds messages drained.
        assert!(!taken.dimension_updates.is_empty());
        assert!(taken.dimension_updates.len() <= 8);
        assert_eq!(loader.backlog().dimension_results, 0);
    }

    #[test]
    pub(crate) fn prime_clamps_window_to_list_and_destination() {
        let list = paths(60);
        let visible = [0usize, 1, 2, 3, 4, 5];
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 0, MangaLayoutMode::Masonry));

        // rows 3: behind max(6, 12) = 12, ahead max(12, 24) = 24 around index 55.
        loader.prime(
            &list,
            55,
            MAX_SIDE,
            TARGET_SIDE,
            FilterType::Triangle,
            FilterType::Triangle,
            true,
        );
        assert_eq!(dim_window(&loader), (43, 60));
        assert!(preload_requests(&loader)
            .iter()
            .all(|req| matches!(req.downscale_filter, FilterType::Triangle)));
    }

    #[test]
    pub(crate) fn warm_dimensions_background_queues_only_the_missing_range() {
        let list = paths(200);
        let mut loader = MangaLoader::without_workers();
        loader.warm_dimensions_background(&list, 90, 120, 0);

        let probe = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .dim_background_requests
            .clone();
        let req = probe.try_recv().expect("background probe batch");
        assert_eq!(req.items.first().map(|(idx, _)| *idx), Some(90));
        assert_eq!(req.items.last().map(|(idx, _)| *idx), Some(119));

        // Everything in that window is now pending, so a second request adds nothing.
        loader.warm_dimensions_background(&list, 90, 120, 0);
        assert!(probe.try_recv().is_err());
    }

    #[test]
    pub(crate) fn prime_forces_triangle_filters_for_neighbours() {
        let list = paths(30);
        let visible = [0usize];
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 0, MangaLayoutMode::LongStrip));

        loader.prime(
            &list,
            20,
            MAX_SIDE,
            TARGET_SIDE,
            FilterType::Nearest,
            FilterType::CatmullRom,
            true,
        );
        let requests = preload_requests(&loader);
        assert!(!requests.is_empty());
        assert!(requests
            .iter()
            .all(|req| matches!(req.downscale_filter, FilterType::Triangle)));
        assert!(requests
            .iter()
            .all(|req| matches!(req.gif_filter, FilterType::Triangle)));
    }

    #[test]
    pub(crate) fn probed_dimensions_reject_unusable_headers() {
        // Zero/absurd sides clamp the texture target to 1 and wedge the tile as "satisfied".
        assert_eq!(sanitize_probed_dimensions(0, 1600), None);
        assert_eq!(sanitize_probed_dimensions(1200, 0), None);
        assert_eq!(sanitize_probed_dimensions(70_000, 10), None);
        assert_eq!(sanitize_probed_dimensions(40_000, 40_000), None);
        assert_eq!(sanitize_probed_dimensions(10_000, 10), None);

        assert_eq!(sanitize_probed_dimensions(1, 100), Some((1, 100)));
        assert_eq!(sanitize_probed_dimensions(1200, 1600), Some((1200, 1600)));
        assert_eq!(sanitize_probed_dimensions(4000, 6000), Some((4000, 6000)));

        assert_eq!(
            probed_or_fallback_dimensions(Some((0, 0)), MangaMediaType::StaticImage),
            FALLBACK_IMAGE_DIMENSIONS
        );
        assert_eq!(
            probed_or_fallback_dimensions(Some((0, 0)), MangaMediaType::Video),
            FALLBACK_VIDEO_DIMENSIONS
        );
        assert_eq!(
            probed_or_fallback_dimensions(None, MangaMediaType::StaticImage),
            FALLBACK_IMAGE_DIMENSIONS
        );
        assert_eq!(
            probed_or_fallback_dimensions(Some((800, 1200)), MangaMediaType::StaticImage),
            (800, 1200)
        );
    }

    #[test]
    pub(crate) fn stale_dimension_results_release_their_pending_probes() {
        let mut loader = MangaLoader::without_workers();
        loader.dim_pending.insert(4);
        loader.current_generation = 1;

        let results = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .dim_results
            .clone();
        results
            .try_send(DimResult {
                generation: 0,
                items: vec![(4, 100, 200, MangaMediaType::StaticImage)],
                fallback: Vec::new(),
                deferred: Vec::new(),
            })
            .expect("dimension result channel has room");

        assert!(loader.take(0, 4).dimension_updates.is_empty());
        assert_eq!(loader.backlog().dimension_probes, 0, "stranded probe");
        assert_eq!(loader.get_dimensions(4), None);
    }

    #[test]
    pub(crate) fn decoding_snapshot_excludes_queued_work_and_covers_pending_probes() {
        let list = paths(20);
        let visible = [3usize];
        let mut loader = MangaLoader::without_workers();
        loader.demand(&demand(&list, &visible, &[], 3, MangaLayoutMode::Masonry));

        // Queued, not decoding: the scheduler owns it until a worker pops it.
        let (decoding, probing) = loader.decoding_index_snapshot();
        assert!(!decoding.contains(&3));
        assert!(!probing.is_empty());

        // Popped entry is still in loading_indices but gone from scheduler -> reads as decoding.
        let _ = preload_requests(&loader);
        let (decoding, _) = loader.decoding_index_snapshot();
        assert!(decoding.contains(&3));

        loader.reset_index_state_for(3);
        loader.drop_dim_pending(3);
        let (decoding, probing) = loader.decoding_index_snapshot();
        assert!(!decoding.contains(&3));
        assert!(!probing.contains(&3));
    }

    #[test]
    pub(crate) fn rewritten_file_is_rearmed_outside_the_prefetch_window_block() {
        let dir = std::env::temp_dir().join(format!(
            "riv_rearm_window_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("corrupt.png");
        std::fs::write(&path, b"broken").unwrap();
        let stamp = FileStamp::of_path(&path).unwrap();
        let list = vec![path.clone()];

        let mut loader = MangaLoader::without_workers();
        loader.retry_state.write().insert(
            0,
            RetryState {
                attempts: PRELOAD_RETRY_MAX_ATTEMPTS,
                next_retry_at: Instant::now(),
                stamp: Some(stamp),
                stamp_checked_at: Instant::now() - FAILED_STAMP_RECHECK,
            },
        );
        loader.loaded_levels.write().insert(0, TARGET_SIDE);

        // Rewritten: the pass clears the failure and its loaded level together so it can re-queue.
        std::fs::write(&path, b"a different file").unwrap();
        let rearmed = loader.rearm_failed_in_window(&list, 0, 1);
        assert_eq!(rearmed, 1, "the rewritten file must be re-armed");
        assert!(!loader.retry_blocked(0));
        assert_eq!(loader.loaded_level_for(0), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    pub(crate) fn blocked_index_stays_dead_while_the_file_is_unchanged() {
        let dir = std::env::temp_dir().join(format!(
            "riv_rearm_unchanged_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("corrupt.gif");
        std::fs::write(&path, b"not a gif").unwrap();
        let stamp = FileStamp::of_path(&path).unwrap();

        let list = vec![path.clone()];
        let mut loader = MangaLoader::without_workers();
        loader.retry_state.write().insert(
            0,
            RetryState {
                attempts: PRELOAD_RETRY_MAX_ATTEMPTS,
                next_retry_at: Instant::now(),
                stamp: Some(stamp),
                // Long enough ago that the recheck interval does not gate this call.
                stamp_checked_at: Instant::now() - FAILED_STAMP_RECHECK,
            },
        );

        loader.rearm_failed_indices(&list, [0]);
        assert!(
            loader.retry_blocked(0),
            "an unchanged corrupt file must stay blocked"
        );

        // Rewriting the file changes the stamp: the index is re-armed on the next recheck.
        std::fs::write(&path, b"not a gif either, but a new file").unwrap();
        // Filesystem mtime granularity can land in the same second; the size is what differs
        // here, and a real rewrite changes shape either way.
        loader
            .retry_state
            .write()
            .get_mut(&0)
            .unwrap()
            .stamp_checked_at = Instant::now() - FAILED_STAMP_RECHECK;
        loader.rearm_failed_indices(&list, [0]);
        assert!(
            !loader.retry_blocked(0),
            "a rewritten file must be re-armed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    pub(crate) fn rearm_recheck_is_rate_limited_per_index() {
        let list = paths(4);
        let mut loader = MangaLoader::without_workers();
        loader.retry_state.write().insert(
            1,
            RetryState {
                attempts: PRELOAD_RETRY_MAX_ATTEMPTS,
                next_retry_at: Instant::now(),
                // Fresh `stamp_checked_at` + no stamp: the recheck is inside the interval, so
                // rearm skips it before stat'ing and the index stays blocked.
                stamp: None,
                stamp_checked_at: Instant::now(),
            },
        );

        loader.rearm_failed_indices(&list, [1]);
        assert!(
            loader.retry_blocked(1),
            "a recheck inside the interval must not re-stat the file"
        );
    }

    #[test]
    pub(crate) fn upload_failure_clears_the_level_and_settles_after_the_retry_ceiling() {
        let list = paths(4);
        let mut loader = MangaLoader::without_workers();
        loader.loaded_levels.write().insert(1, TARGET_SIDE);

        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS {
            // Bogus path: the stamp is `None`, which still records the failure shape.
            loader.register_upload_failure(1, Path::new("img0001.png"));
        }

        // A level set without a texture must never keep the tile "satisfied" for good.
        assert_eq!(loader.loaded_level_for(1), None);
        assert!(loader.retry_blocked(1));
        assert!(!loader.demand_outstanding(&list, &[1], MAX_SIDE, TARGET_SIDE));
    }

    #[test]
    pub(crate) fn gate_blocked_probe_never_spends_the_retry_budget() {
        let list = vec![PathBuf::from("clip0001.mp4")];
        let mut loader = MangaLoader::without_workers();

        // Many gate-blocked passes: no attempt may be recorded, so the tile stays requestable.
        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS * 4 {
            loader.note_probe_blocked(0);
        }

        assert!(
            !loader.retry_blocked(0),
            "gate misses are not the file's fault"
        );
        assert!(loader
            .probe_blocked_visible_wake(&[0], Instant::now())
            .is_some());
        assert!(
            loader
                .probe_blocked_visible_wake(&[1], Instant::now())
                .is_none(),
            "an index that is not gate-blocked is not waiting on the gate"
        );

        // Nothing pacing: the frame loop must park instead of keeping a 250ms wake-up forever.
        let settled = MangaLoader::without_workers();
        assert!(settled
            .probe_blocked_visible_wake(&[0, 1, 2], Instant::now())
            .is_none());
        // Inside the window a request would be refused, so the tile is not issuable demand: the
        // wake-up asserted above brings the pump back instead of repainting every interval.
        assert!(
            !loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE),
            "a tile inside its backoff window is not issuable demand"
        );

        // The backoff paces attempts without closing them: once it elapses the window queues it.
        loader.probe_blocked.clear();
        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Masonry));
        assert!(
            preload_requests(&loader).iter().any(|req| req.index == 0),
            "an unblocked video must be queued by prefetch"
        );
    }

    #[test]
    pub(crate) fn leaving_the_window_rearms_a_gate_blocked_video() {
        let list = vec![PathBuf::from("clip0001.mp4")];
        let mut loader = MangaLoader::without_workers();

        // A video that burnt its budget on blocked probes: still blocked, as before the fix.
        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS {
            loader.register_upload_failure(0, Path::new("clip0001.mp4"));
        }
        loader.note_probe_blocked(0);
        assert!(loader.retry_blocked(0));

        // Scroll away: the window no longer contains the index, so it is re-armed.
        loader.demand(&demand(&list, &[], &[], 9, MangaLayoutMode::Masonry));
        assert!(
            !loader.retry_blocked(0),
            "a video that left the window must get a fresh chance"
        );
        assert!(!loader.probe_blocked.contains_key(&0));
        // Leaving the window is not a revive grant, so no revive history is burnt on the way out.
        assert!(!loader.video_revive.contains_key(&0));

        // An image at the ceiling is still a broken file, not a gate victim.
        let images = vec![PathBuf::from("img0001.png")];
        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS {
            loader.register_upload_failure(0, Path::new("img0001.png"));
        }
        loader.note_probe_blocked(0);
        loader.demand(&demand(&images, &[], &[], 9, MangaLayoutMode::Masonry));
        assert!(
            loader.retry_blocked(0),
            "images stay dead without a file change"
        );
        assert!(!loader.video_revive.contains_key(&0));
    }

    #[test]
    pub(crate) fn spent_video_thumbnail_budget_reopens_without_a_hover() {
        let list = vec![PathBuf::from("clip0001.mp4")];
        let mut loader = MangaLoader::without_workers();

        // The decoder hiccup spent the whole budget: exactly the state that used to leave the
        // tile on a static placeholder until the cursor happened to touch it.
        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS {
            loader.register_upload_failure(0, Path::new("clip0001.mp4"));
        }
        assert!(loader.retry_blocked(0));
        // A spent video budget is waiting work, not a settled failure: the visible tile reports a
        // wake-up instead of letting the loop park for the session.
        assert!(
            loader
                .video_revive_visible_wake(&list, &[0], Instant::now())
                .is_some(),
            "a spent video budget must schedule its own revive"
        );
        // With a revive window still open the pump parks instead of retrying a refused pass, and
        // the wake-up is what brings it back.
        loader.video_revive.insert(
            0,
            VideoReviveState {
                revives: 0,
                next_revive_at: Instant::now() + Duration::from_secs(1),
            },
        );
        assert!(!loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));
        assert!(loader
            .video_revive_visible_wake(&list, &[0], Instant::now())
            .is_some_and(|wait| wait <= Duration::from_secs(1)));

        // The next window pass re-opens it once the revive window has elapsed, with no hover and
        // no retry_visible: the frame loop alone heals the tile.
        loader.video_revive.insert(
            0,
            VideoReviveState {
                revives: 0,
                next_revive_at: Instant::now(),
            },
        );
        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Masonry));
        assert!(!loader.retry_blocked(0), "the budget must re-open");
        assert!(
            preload_requests(&loader).iter().any(|req| req.index == 0),
            "the revived video must be queued by the same pass"
        );

        // Revives are bounded and widen: a genuinely broken video settles instead of spinning.
        loader.video_revive.insert(
            0,
            VideoReviveState {
                revives: VIDEO_THUMBNAIL_REVIVE_MAX,
                next_revive_at: Instant::now() + Duration::from_secs(3600),
            },
        );
        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS {
            loader.register_upload_failure(0, Path::new("clip0001.mp4"));
        }
        assert!(
            loader
                .video_revive_visible_wake(&list, &[0], Instant::now())
                .is_none(),
            "exhausted revives must stop scheduling wake-ups"
        );
        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Masonry));
        assert!(loader.retry_blocked(0), "exhausted revives settle the tile");
    }

    #[test]
    pub(crate) fn hover_demand_accelerates_a_pacing_video() {
        let list = vec![PathBuf::from("clip0001.mp4")];
        let mut loader = MangaLoader::without_workers();
        for _ in 0..PRELOAD_RETRY_MAX_ATTEMPTS {
            loader.register_upload_failure(0, Path::new("clip0001.mp4"));
        }
        loader.video_revive.insert(
            0,
            VideoReviveState {
                revives: 0,
                next_revive_at: Instant::now() + Duration::from_secs(60),
            },
        );

        // Hover only drops the pacing: the frame loop still owns the decode, so a first-frame
        // pipeline can never run on the UI thread.
        loader.accelerate_video_thumbnail_revive(0);
        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Masonry));
        assert!(!loader.retry_blocked(0));
        assert!(loader.probe_blocked.is_empty());
    }

    #[test]
    pub(crate) fn background_large_drop_executes_off_calling_thread() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread::ThreadId;

        struct ProbeDrop {
            caller: ThreadId,
            ran: Arc<AtomicBool>,
            different_thread: Arc<AtomicBool>,
        }
        impl Drop for ProbeDrop {
            fn drop(&mut self) {
                self.different_thread.store(
                    std::thread::current().id() != self.caller,
                    Ordering::Release,
                );
                self.ran.store(true, Ordering::Release);
            }
        }

        let ran = Arc::new(AtomicBool::new(false));
        let different_thread = Arc::new(AtomicBool::new(false));
        defer_large_drop(ProbeDrop {
            caller: std::thread::current().id(),
            ran: Arc::clone(&ran),
            different_thread: Arc::clone(&different_thread),
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while !ran.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(ran.load(Ordering::Acquire));
        assert!(different_thread.load(Ordering::Acquire));
    }

    #[test]
    pub(crate) fn cancel_all_clears_probe_blocked_video_revive_and_probe_cooldowns() {
        let mut loader = MangaLoader::without_workers();
        let idx = 9101;
        start_probe_cooldown(idx);
        loader.note_probe_blocked(idx);
        loader.video_revive.insert(
            idx,
            VideoReviveState {
                revives: VIDEO_THUMBNAIL_REVIVE_MAX,
                next_revive_at: Instant::now() + Duration::from_secs(60),
            },
        );

        assert!(probe_cooldown_active(idx));
        assert!(loader.is_probe_blocked(idx));

        loader.cancel_all();

        assert!(loader.probe_blocked.is_empty());
        assert!(loader.video_revive.is_empty());
        assert!(!probe_cooldown_active(idx));
    }

    #[test]
    pub(crate) fn take_decoded_discards_stale_generation_payloads() {
        let (result_tx, result_rx) = crossbeam_channel::bounded::<DecodedImage>(4);
        let mut loader = MangaLoader::without_workers();
        loader.result_rx = result_rx;
        loader.current_generation = 5;

        let make = |index: usize, generation: usize| DecodedImage {
            index,
            path: PathBuf::from(format!("img{index:04}.png")),
            color_image: None,
            tiles: None,
            width: 100,
            height: 100,
            original_width: 100,
            original_height: 100,
            media_type: MangaMediaType::StaticImage,
            requested_side: 100,
            queue_wait: Duration::ZERO,
            decode_time: Duration::ZERO,
            resize_time: Duration::ZERO,
            deferred: false,
            generation,
        };

        result_tx.send(make(0, 4)).unwrap(); // stale generation
        result_tx.send(make(1, 5)).unwrap(); // current generation

        let (decoded, _) = loader.take_decoded(4);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].index, 1);
        assert_eq!(decoded[0].generation, 5);
    }

    #[test]
    pub(crate) fn note_probe_blocked_aligns_deadline_with_global_probe_cooldown() {
        let mut loader = MangaLoader::without_workers();
        let idx = 9102;
        start_probe_cooldown(idx);
        loader.note_probe_blocked(idx);

        let wake = loader
            .probe_blocked_visible_wake(&[idx], Instant::now())
            .expect("probe_blocked must schedule a wake");
        assert!(
            wake >= VIDEO_PROBE_COOLDOWN - Duration::from_secs(1),
            "probe_blocked deadline should align with global 5s cooldown instead of bouncing at 250ms, got {:?}",
            wake
        );
        clear_probe_cooldown(idx);
    }

    #[test]
    pub(crate) fn video_thumbnail_pacing_includes_video_revive_waiting_and_hover_accelerates() {
        let mut loader = MangaLoader::without_workers();
        loader.video_revive.insert(
            0,
            VideoReviveState {
                revives: 1,
                next_revive_at: Instant::now() + Duration::from_secs(30),
            },
        );
        assert!(
            loader.video_thumbnail_pacing(Instant::now()),
            "waiting video_revive must enable hover acceleration"
        );
        loader.accelerate_video_thumbnail_revive(0);
        assert!(loader.video_revive_due(0, Instant::now()));
    }

    #[test]
    pub(crate) fn stale_generation_worker_does_not_start_probe_cooldown() {
        let idx = 9103;
        clear_probe_cooldown(idx);
        let generation = AtomicUsize::new(2);
        let permit = probe_permit_for_index_if_current(idx, &generation, 1);
        assert!(permit.is_none());
        assert!(
            !probe_cooldown_active(idx),
            "stale generation must not poison probe cooldown for the new generation"
        );
    }

    #[test]
    pub(crate) fn prefetch_enqueues_non_contiguous_visible_indices_first_even_outside_anchor_window(
    ) {
        let list = paths(200);
        let mut loader = MangaLoader::without_workers();
        // Simulate pressing `End` in Masonry: anchor is at 199 (scroll_direction = 1 gives a
        // small `behind` window), while shorter Masonry columns show indices 120 and 150.
        let visible = [120usize, 150, 198, 199];
        loader.demand(&demand(&list, &visible, &[], 199, MangaLayoutMode::Masonry));

        let queued = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .scheduler
            .drain();
        assert!(queued.len() >= visible.len());
        let first_four: Vec<usize> = queued.iter().take(4).map(|s| s.item.index).collect();
        assert_eq!(
            first_four,
            vec![120, 150, 198, 199],
            "all visible indices (including shorter Masonry columns outside start..end) must be served first in visual order"
        );
        for (rank, scheduled) in queued.iter().take(4).enumerate() {
            assert_eq!(scheduled.priority, PRIORITY_ON_SCREEN_BASE + rank as i32);
        }
    }

    #[test]
    pub(crate) fn request_visible_retry_promotes_already_queued_off_screen_item_to_urgent_priority()
    {
        let list = paths(50);
        let mut loader = MangaLoader::without_workers();

        // Queue index 10 at low off-screen priority and index 11 at higher off-screen priority.
        loader.enqueue_load(
            PRIORITY_OFF_SCREEN_BASE + 50,
            LoadRequest {
                metadata_options: crate::image_metadata::MetadataOptions::default(),
                generation: 0,
                index: 10,
                path: list[10].clone(),
                max_texture_side: MAX_SIDE,
                target_texture_side: TARGET_SIDE,
                downscale_filter: FilterType::Triangle,
                gif_filter: FilterType::Triangle,
                queued_at: Instant::now(),
                allow_vertical_tiling: false,
            },
        );
        loader.enqueue_load(
            PRIORITY_OFF_SCREEN_BASE + 1,
            LoadRequest {
                metadata_options: crate::image_metadata::MetadataOptions::default(),
                generation: 0,
                index: 11,
                path: list[11].clone(),
                max_texture_side: MAX_SIDE,
                target_texture_side: TARGET_SIDE,
                downscale_filter: FilterType::Triangle,
                gif_filter: FilterType::Triangle,
                queued_at: Instant::now(),
                allow_vertical_tiling: false,
            },
        );

        // Requesting a visible retry for already-queued index 10 must promote it to
        // PRIORITY_URGENT_RETRY ahead of index 11.
        let started_new = loader.request_visible_retry(
            &list,
            10,
            MAX_SIDE,
            TARGET_SIDE,
            FilterType::Triangle,
            FilterType::Triangle,
            true,
        );
        assert!(!started_new);

        let drained = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .scheduler
            .drain();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].item.index, 10);
        assert_eq!(drained[0].priority, PRIORITY_URGENT_RETRY);
        assert_eq!(drained[1].item.index, 11);
    }

    #[test]
    pub(crate) fn dim_probe_permit_reserves_slot_for_visible_thumbnails() {
        let gate = Arc::new(VideoProbeGate::new(2));
        // With 2 permits available, reserving 1 allows a dimension probe to take 1 permit.
        let p1 = gate.try_acquire_reserving(1);
        assert!(p1.is_some());
        assert_eq!(gate.available(), 1);

        // With only 1 permit left (the reserved slot), a dimension probe must yield `None`.
        let p2 = gate.try_acquire_reserving(1);
        assert!(p2.is_none());
        assert_eq!(gate.available(), 1);

        // A visible thumbnail decode can still claim the reserved permit immediately.
        let visible_permit = gate.acquire_timeout(Duration::from_millis(10));
        assert!(visible_permit.is_some());
        assert_eq!(gate.available(), 0);

        drop(visible_permit);
        drop(p1);
        assert_eq!(gate.available(), 2);
    }

    #[test]
    pub(crate) fn cancel_pending_dimension_probes_invalidates_stale_dim_results_only() {
        let mut loader = MangaLoader::without_workers();
        loader
            .dimension_cache
            .insert(1, (800, 600, MangaMediaType::StaticImage));
        loader.dim_pending.insert(5);
        let prev_decode_gen = loader.current_generation;

        loader.cancel_pending_dimension_probes();

        assert_eq!(loader.current_generation, prev_decode_gen);
        assert!(loader.dim_pending.is_empty());
        assert_eq!(loader.get_dimensions(1), Some((800, 600)));

        // A late DimResult from the cancelled dim generation must be discarded.
        let results = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .dim_results
            .clone();
        results
            .try_send(DimResult {
                generation: 0,
                items: vec![(5, 100, 200, MangaMediaType::StaticImage)],
                fallback: Vec::new(),
                deferred: Vec::new(),
            })
            .expect("dim result channel has room");
        assert!(loader.take(0, 4).dimension_updates.is_empty());
        assert_eq!(loader.get_dimensions(5), None);
    }

    #[test]
    pub(crate) fn coordinator_loop_dispatches_urgent_item_without_waiting_for_full_wave() {
        // Both queued items fit the 2-worker pool: pins dispatch, loading_indices clear,
        // urgent_in_flight back to 0, clean join. Does not exercise single-slot refill.
        let (scheduler, wake_rx) = WorkQueue::<usize, LoadRequest>::new();
        let (result_tx, _result_rx) = crossbeam_channel::bounded::<DecodedImage>(16);
        let loading_indices = Arc::new(RwLock::new(HashMap::new()));
        let loaded_levels = Arc::new(RwLock::new(HashMap::new()));
        let retry_state = Arc::new(RwLock::new(HashMap::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicUsize::new(0));
        let urgent_in_flight = Arc::new(AtomicUsize::new(0));
        let decode_pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .expect("2-thread test pool"),
        );

        let coord_sched = Arc::clone(&scheduler);
        let coord_loading = Arc::clone(&loading_indices);
        let coord_loaded = Arc::clone(&loaded_levels);
        let coord_retry = Arc::clone(&retry_state);
        let coord_shutdown = Arc::clone(&shutdown);
        let coord_gen = Arc::clone(&generation);
        let coord_pool = Arc::clone(&decode_pool);
        let coord_urgent = Arc::clone(&urgent_in_flight);

        let handle = std::thread::spawn(move || {
            MangaLoader::coordinator_loop(
                coord_sched,
                wake_rx,
                result_tx,
                coord_loading,
                coord_loaded,
                coord_retry,
                coord_shutdown,
                coord_gen,
                coord_pool,
                coord_urgent,
            );
        });

        let make_req = |index: usize| LoadRequest {
            metadata_options: crate::image_metadata::MetadataOptions::default(),
            generation: 0,
            index,
            path: PathBuf::from(format!("nonexistent_test_{index}.png")),
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            queued_at: Instant::now(),
            allow_vertical_tiling: false,
        };

        // Submit an urgent on-screen item and an off-screen item; both should complete quickly
        // and clear their loading_indices entries.
        loading_indices.write().insert(1, 0);
        loading_indices.write().insert(2, 0);
        scheduler.submit(2, PRIORITY_OFF_SCREEN_BASE + 10, make_req(2), |_, _| {});
        scheduler.submit(1, PRIORITY_ON_SCREEN_BASE, make_req(1), |_, _| {});

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !loading_indices.read().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            loading_indices.read().is_empty(),
            "coordinator should drain all dispatched tasks cleanly"
        );
        assert_eq!(urgent_in_flight.load(Ordering::Acquire), 0);

        shutdown.store(true, Ordering::Release);
        scheduler.wake();
        handle.join().expect("coordinator thread exited cleanly");
    }

    #[test]
    pub(crate) fn enqueue_load_marks_loading_before_submit_and_never_strands_fast_worker() {
        let mut loader = MangaLoader::new();
        let files: Vec<PathBuf> = (0..24)
            .map(|i| PathBuf::from(format!("nonexistent_fast_race_{i}.png")))
            .collect();

        // Repeatedly enqueue fast-failing visible retries against live workers. Before the fix,
        // `loading_indices.insert()` ran after `scheduler.submit()`, so a fast worker could call
        // `clear_loading_if_generation()` first and strand the index in `loading_indices` forever.
        for round in 0..4 {
            for idx in 0..files.len() {
                let _ = loader.retry_visible(&VisibleRetry {
                    image_list: &files,
                    index: idx,
                    max_texture_side: MAX_SIDE,
                    target_texture_side: TARGET_SIDE,
                    downscale_filter: FilterType::Triangle,
                    gif_filter: FilterType::Triangle,
                    force_triangle_filters: true,
                    repair: RetryRepair::ResetState,
                });
            }

            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && !loader.loading_indices.read().is_empty() {
                let _ = loader.take(32, 4);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                loader.loading_indices.read().is_empty(),
                "round {round}: fast worker completions must never leave indices stranded in loading_indices"
            );
        }

        // Stale-generation requests must be rejected without inserting into `loading_indices`.
        let stale_gen = loader.current_generation + 99;
        let stale_req = LoadRequest {
            metadata_options: crate::image_metadata::MetadataOptions::default(),
            generation: stale_gen,
            index: 0,
            path: files[0].clone(),
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            queued_at: Instant::now(),
            allow_vertical_tiling: false,
        };
        assert!(!loader.enqueue_load(PRIORITY_URGENT_RETRY, stale_req));
        assert!(!loader.loading_indices.read().contains_key(&0));
    }

    #[test]
    pub(crate) fn offscreen_video_dim_probe_defers_instead_of_caching_fallback_when_urgent_active()
    {
        let mut loader = MangaLoader::without_workers();
        let path = PathBuf::from("unprobed_offscreen_video_clip.mp4");
        loader.dim_pending.insert(7);

        let dim_tx = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .dim_results
            .clone();
        let dim_gen = AtomicUsize::new(loader.current_dim_generation);
        let mut parked = std::collections::VecDeque::new();

        MangaLoader::run_dim_request(
            DimRequest {
                metadata_options: crate::image_metadata::MetadataOptions::default(),
                generation: loader.current_dim_generation,
                is_visible: false,
                items: vec![(7, path)],
            },
            &dim_tx,
            &dim_gen,
            &mut parked,
            &|| true,
        );

        let taken = loader.take(0, 4);
        assert!(
            taken.dimension_updates.is_empty(),
            "deferred off-screen video must not emit a fake fallback dimension update"
        );
        assert_eq!(
            loader.backlog().dimension_probes,
            0,
            "deferred off-screen video must release dim_pending so warmup can re-probe it"
        );
        assert_eq!(
            loader.get_dimensions(7),
            None,
            "dimension_cache must not be poisoned with fake FALLBACK_VIDEO_DIMENSIONS while urgent decodes are active"
        );
    }

    #[test]
    pub(crate) fn deferred_empty_video_decode_does_not_poison_dimension_cache() {
        let (result_tx, result_rx) = crossbeam_channel::bounded::<DecodedImage>(4);
        let mut loader = MangaLoader::without_workers();
        loader.result_rx = result_rx;

        result_tx
            .try_send(DecodedImage {
                index: 2,
                path: PathBuf::from("sample_video_1.webm"),
                color_image: None,
                tiles: None,
                width: 0,
                height: 0,
                original_width: 1920,
                original_height: 1080,
                media_type: MangaMediaType::Video,
                requested_side: 256,
                queue_wait: Duration::ZERO,
                decode_time: Duration::ZERO,
                resize_time: Duration::ZERO,
                deferred: true,
                generation: 0,
            })
            .expect("result channel has room");

        let taken = loader.take(4, 0);
        assert_eq!(taken.decoded.len(), 1);
        assert!(
            taken.dimension_updates.is_empty(),
            "deferred empty video decode must not emit fake fallback dimension updates"
        );
        assert_eq!(
            loader.get_dimensions(2),
            None,
            "deferred empty video decode must not write fake 1920x1080 into dimension_cache"
        );
    }

    #[test]
    pub(crate) fn fallback_dimension_entry_is_tracked_and_cleared_by_real_probe() {
        let mut loader = MangaLoader::without_workers();
        let files = vec![PathBuf::from("sample_video_2.mp4")];

        let seeded = loader.seed_fallback_dimensions_for_range(&files, 0, 1, 1);
        assert_eq!(seeded, 1);
        assert_eq!(loader.get_dimensions(0), Some(FALLBACK_VIDEO_DIMENSIONS));
        assert!(loader.is_fallback_dimension(0));
        assert!(loader.has_fallback_dimensions());

        // Real probe replaces fallback dimensions and clears the fallback flag.
        let dim_tx = loader
            .probe
            .as_ref()
            .expect("probe channels")
            .dim_results
            .clone();
        dim_tx
            .try_send(DimResult {
                generation: loader.current_dim_generation,
                items: vec![(0, 1080, 1920, MangaMediaType::Video)],
                fallback: Vec::new(),
                deferred: Vec::new(),
            })
            .expect("dim result channel has room");

        let taken = loader.take(0, 4);
        assert_eq!(taken.dimension_updates, vec![0]);
        assert_eq!(loader.get_dimensions(0), Some((1080, 1920)));
        assert!(!loader.is_fallback_dimension(0));
        assert!(!loader.has_fallback_dimensions());

        // A later synthetic fallback result must never overwrite an already-probed real dimension.
        dim_tx
            .try_send(DimResult {
                generation: loader.current_dim_generation,
                items: vec![(0, 1920, 1080, MangaMediaType::Video)],
                fallback: vec![0],
                deferred: Vec::new(),
            })
            .expect("dim result channel has room");
        let taken2 = loader.take(0, 4);
        assert!(taken2.dimension_updates.is_empty());
        assert_eq!(loader.get_dimensions(0), Some((1080, 1920)));
        assert!(!loader.is_fallback_dimension(0));
    }

    #[test]
    pub(crate) fn visible_retry_preserves_attempt_count_until_retry_ceiling() {
        let dir = std::env::temp_dir().join(format!(
            "riv_retry_preserve_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("corrupt_video.mp4");
        std::fs::write(
            &path,
            b"<html><head><title>404 Not Found</title></head></html>",
        )
        .unwrap();
        let list = vec![path.clone()];

        let mut loader = MangaLoader::without_workers();
        let retry = VisibleRetry {
            image_list: &list,
            index: 0,
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            repair: RetryRepair::None,
        };

        // Failure #1 -> attempts == 1.
        loader.register_upload_failure(0, path.as_path());
        assert_eq!(loader.retry_state.read().get(&0).unwrap().attempts, 1);

        // Expire backoff and issue a visible retry: attempts must stay 1, not reset to 0.
        loader
            .retry_state
            .write()
            .get_mut(&0)
            .unwrap()
            .next_retry_at = Instant::now() - Duration::from_millis(1);
        assert!(loader.retry_visible(&retry));
        assert_eq!(
            loader.retry_state.read().get(&0).unwrap().attempts,
            1,
            "request_visible_retry must not wipe retry_state attempts"
        );
        loader.release_inflight(0);

        // Failure #2 -> attempts == 2; stall-heal ResetState during active backoff must NOT wipe it.
        loader.register_upload_failure(0, path.as_path());
        assert_eq!(loader.retry_state.read().get(&0).unwrap().attempts, 2);
        let reset_retry = VisibleRetry {
            repair: RetryRepair::ResetState,
            ..retry
        };
        assert!(!loader.retry_visible(&reset_retry));
        assert_eq!(
            loader.retry_state.read().get(&0).unwrap().attempts,
            2,
            "ResetState must not wipe an active post-failure retry backoff"
        );

        // Failure #3 -> hits PRELOAD_RETRY_MAX_ATTEMPTS ceiling.
        loader.register_upload_failure(0, path.as_path());
        assert!(loader.retry_blocked(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    pub(crate) fn unloadable_video_is_skipped_by_all_request_paths_and_revives_on_file_change() {
        let dir = std::env::temp_dir().join(format!(
            "riv_unloadable_video_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("corrupt_video.mp4");
        std::fs::write(
            &path,
            b"<html><head><title>404 Not Found</title></head></html>",
        )
        .unwrap();
        let list = vec![path.clone()];

        let mut loader = MangaLoader::without_workers();
        loader.mark_unloadable(0, path.as_path());

        assert!(loader.retry_blocked(0));
        assert!(loader.is_retry_settled(0, true));
        assert_eq!(
            loader.video_revive_visible_wake(&list, &[0], Instant::now()),
            None
        );

        loader.demand(&demand(&list, &[0], &[], 0, MangaLayoutMode::Masonry));
        assert!(preload_requests(&loader).is_empty());
        assert!(urgent_requests(&loader).is_empty());

        let retry = VisibleRetry {
            image_list: &list,
            index: 0,
            max_texture_side: MAX_SIDE,
            target_texture_side: TARGET_SIDE,
            downscale_filter: FilterType::Triangle,
            gif_filter: FilterType::Triangle,
            force_triangle_filters: false,
            repair: RetryRepair::ForceReload,
        };
        assert!(!loader.retry_visible(&retry));
        assert!(!loader.demand_outstanding(&list, &[0], MAX_SIDE, TARGET_SIDE));

        // Replacing the file on disk revives the video with a fresh retry & revive budget.
        std::fs::write(&path, b"different bytes representing a replaced video file").unwrap();
        loader
            .retry_state
            .write()
            .get_mut(&0)
            .unwrap()
            .stamp_checked_at = Instant::now() - FAILED_STAMP_RECHECK;
        let rearmed = loader.rearm_failed_in_window(&list, 0, 1);
        assert_eq!(rearmed, 1);
        assert!(!loader.retry_blocked(0));
        assert!(!loader.is_retry_settled(0, true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------------------------------------------------------------------
    // Metadata options
    // ---------------------------------------------------------------------------

    fn write_oriented_jpeg(path: &Path, width: u32, height: u32, orientation: u16) {
        use zune_core::colorspace::ColorSpace;
        use zune_image::codecs::jpeg::JpegEncoder;
        use zune_image::image::Image as ZuneImage;
        use zune_image::traits::EncoderTrait;

        let (w, h) = (width as usize, height as usize);
        let rgb = vec![180u8; w * h * 3];
        let img = ZuneImage::from_u8(&rgb, w, h, ColorSpace::RGB);
        let mut jpeg = Vec::new();
        JpegEncoder::new()
            .encode(&img, &mut jpeg)
            .expect("encode jpeg");

        // Minimal little-endian TIFF: one Orientation SHORT in IFD0.
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II*\0");
        tiff.extend(8u32.to_le_bytes());
        tiff.extend(1u16.to_le_bytes());
        tiff.extend(0x0112u16.to_le_bytes());
        tiff.extend(3u16.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(orientation.to_le_bytes());
        tiff.extend([0u8, 0]);
        tiff.extend(0u32.to_le_bytes());

        let mut payload = b"Exif\0\0".to_vec();
        payload.extend(tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
        out.extend_from_slice(&jpeg[2..]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    pub(crate) fn set_metadata_options_drops_dimensions_and_bumps_generations() {
        let mut loader = MangaLoader::without_workers();
        loader
            .dimension_cache
            .insert(0, (100, 200, MangaMediaType::StaticImage));
        loader.fallback_dimension_indices.insert(0);
        loader.dim_pending.insert(0);

        let generation = loader.current_generation;
        let dim_generation = loader.current_dim_generation;
        let opts = crate::image_metadata::MetadataOptions {
            xmp: true,
            xmp_adjustments: true,
            ..crate::image_metadata::MetadataOptions::none()
        };
        loader.set_metadata_options(opts);

        assert_eq!(loader.metadata_options, opts);
        assert!(loader.dimension_cache.is_empty());
        assert!(loader.fallback_dimension_indices.is_empty());
        assert!(loader.dim_pending.is_empty());
        assert!(loader.current_generation > generation);
        assert!(loader.current_dim_generation > dim_generation);

        // Setting the same options again is a no-op.
        let generation = loader.current_generation;
        loader.set_metadata_options(opts);
        assert_eq!(loader.current_generation, generation);
    }

    #[test]
    pub(crate) fn probe_image_dimensions_cached_respects_metadata_options() {
        let dir = crate::image_loader::tests::unique_temp_dir("riv_manga_meta_probe");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oriented.jpg");
        write_oriented_jpeg(&path, 120, 80, 6);

        let off = crate::image_metadata::MetadataOptions::none();
        assert_eq!(
            MangaLoader::probe_image_dimensions_cached(&path, &off),
            Some((120, 80))
        );

        let on = crate::image_metadata::MetadataOptions {
            exif: true,
            ..crate::image_metadata::MetadataOptions::none()
        };
        assert_eq!(
            MangaLoader::probe_image_dimensions_cached(&path, &on),
            Some((80, 120))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RAW thumbnail/tile decoding goes through WIC and needs a real sample. Samples are
    /// untracked files in `.scratch/test-samples/raw/` (or `RIV_RAW_SAMPLES_DIR`).
    #[test]
    #[ignore = "needs real RAW samples in .scratch/test-samples/raw (download from raw.pixls.us)"]
    pub(crate) fn raw_thumbnail_and_tiled_decode_respect_metadata_options() {
        let dir = std::env::var_os("RIV_RAW_SAMPLES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/test-samples/raw")
            });
        let Some(sample) = std::fs::read_dir(&dir).ok().and_then(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .find(|path| crate::image_loader::is_raw_image(path))
        }) else {
            eprintln!("no RAW sample in {}; skipping", dir.display());
            return;
        };

        let opts = crate::image_metadata::MetadataOptions::all_enabled();
        // Thumbnail-grade decode: previews are allowed.
        let thumbnail = LoadedImage::load_first_frame_thumbnail_with_options(
            &sample,
            Some(256),
            FilterType::Triangle,
            FilterType::Nearest,
            &opts,
            true,
        )
        .expect("RAW thumbnail decodes");
        assert!(thumbnail.original_width > 0 && thumbnail.original_height > 0);

        // Tiled path: orientation/metadata is applied inside the raw decode, so source_* and
        // pixels describe the upright display image, not the stored frame layout.
        let (source_w, source_h, _, _, pixels) =
            LoadedImage::load_static_raw_rgba_with_options(&sample, Some(512), &opts, true, None)
                .expect("RAW tiled decode");
        assert!(source_w > 0 && source_h > 0);
        assert!(!pixels.is_empty());
    }
}
