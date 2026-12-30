//! Strip/masonry demand accounting: parked wake-ups (revive, probe gate, heal, spinner),
//! missing-texture repair, unloadable marks, and the preload pass that calls loader `demand()`.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Soonest wake-up a spent video thumbnail needs before its budget re-opens; `None` when no
    /// visible video is waiting on the revive schedule.
    pub(crate) fn manga_video_revive_wake(&mut self) -> Option<Duration> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return None;
        }
        let now = Instant::now();
        let waiting = self
            .manga_loader
            .as_ref()
            .is_some_and(|loader| loader.video_revive_waiting(now));
        if !waiting {
            return None;
        }
        let visible = self.manga_collect_visible_indices();
        self.manga_loader
            .as_ref()
            .and_then(|loader| loader.video_revive_visible_wake(&self.image_list, &visible, now))
    }

    /// Soonest wake-up a gate-blocked visible tile needs; `None` when nothing is pacing one.
    pub(crate) fn manga_probe_blocked_wake(&mut self) -> Option<Duration> {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return None;
        }
        // Nothing pacing (the common case) must cost no spatial query at all.
        let now = Instant::now();
        let pacing = self
            .manga_loader
            .as_ref()
            .is_some_and(|loader| loader.probe_gate_pacing(now));
        if !pacing {
            return None;
        }
        let visible = self.manga_collect_visible_indices();
        self.manga_loader
            .as_ref()
            .and_then(|loader| loader.probe_blocked_visible_wake(&visible, now))
    }

    /// Pure repair predicate: the media kind has a drawable texture path, the tile currently has
    /// none, and the loader has not permanently settled its retries. `manga_visible_texture_missed`
    /// folds video surface/texture matches into `has_texture`; folder entries are not
    /// image/video (`is_supported_*` false), so they pass `supported = false`.
    pub(crate) fn manga_tile_needs_texture(
        supported: bool,
        has_texture: bool,
        retry_blocked: bool,
    ) -> bool {
        supported && !has_texture && !retry_blocked
    }

    /// One bounded heal step for a tile missing a texture for `missing_for`.
    /// Returns `(keep_pumping, repair_now, budget)`; after `MANGA_TEXTURE_HEAL_MAX` repairs in
    /// `MANGA_TEXTURE_HEAL_WINDOW` it returns `keep_pumping = false` so a broken file settles
    /// instead of spinning the pump.
    pub(crate) fn manga_miss_heal_step(
        missing_for: Duration,
        budget: Option<(u32, Instant)>,
        now: Instant,
    ) -> (bool, bool, (u32, Instant)) {
        let (spent, window_start) = match budget {
            Some((spent, window_start))
                if now.saturating_duration_since(window_start)
                    < Self::MANGA_TEXTURE_HEAL_WINDOW =>
            {
                (spent, window_start)
            }
            _ => (0, now),
        };

        if spent >= Self::MANGA_TEXTURE_HEAL_MAX {
            return (false, false, (spent, window_start));
        }

        let repair_now = missing_for >= Self::MANGA_TEXTURE_MISS_HEAL_AFTER;
        (
            true,
            repair_now,
            (spent + u32::from(repair_now), window_start),
        )
    }

    /// True when a placeholder has been pending long enough to animate its spinner. Retry-ceiling
    /// tiles stay static (nothing is loading) and the per-frame budget bounds the drawing cost.
    pub(crate) fn manga_placeholder_spinner_due(
        pending_for: Option<Duration>,
        retry_blocked: bool,
        budget_left: usize,
    ) -> bool {
        !retry_blocked
            && budget_left > 0
            && pending_for.is_some_and(|age| age >= Self::MANGA_PLACEHOLDER_SPINNER_AFTER)
    }

    /// True when `index` is marked unloadable (decode failed; the tile paints the X card).
    pub(crate) fn manga_media_is_unloadable(&self, index: usize) -> bool {
        self.manga_unloadable_media.contains_key(&index)
    }

    /// Mark `index` unloadable: the tile paints the X card and no loader request is issued for
    /// it, so a corrupt file cannot keep a decode chain alive. Pins the loader's retry ceiling,
    /// inserts the (path, stamp) mark and clears pending/spinner/heal timers.
    pub(crate) fn manga_mark_media_unloadable(&mut self, index: usize) {
        if self.manga_unloadable_media.contains_key(&index) {
            return;
        }
        let Some(path) = self.image_list.get(index).cloned() else {
            return;
        };
        let stamp = FileStamp::of_path(path.as_path());
        if let Some(loader) = self.manga_loader.as_mut() {
            // Pin the index at the retry ceiling: prefetch and every visible-retry path then
            // skip it until the file changes.
            loader.mark_unloadable(index, path.as_path());
        }
        self.manga_unloadable_media.insert(index, (path, stamp));
        self.manga_ttv_pending.remove(&index);
        self.manga_texture_missing_since.remove(&index);
        self.manga_texture_heal_budget.remove(&index);
        crate::diag::trace("manga-unloadable", &format!("idx={}", index));
    }

    /// Drop the X marks whose file changed (or disappeared) since the failure, and the ones
    /// whose index no longer exists. Runs at `UNLOADABLE_STAMP_RECHECK` pace: one `stat` per
    /// marked file per interval, never per frame.
    pub(crate) fn manga_refresh_unloadable_media(&mut self) {
        let now = Instant::now();
        if now < self.manga_unloadable_recheck_at + Self::UNLOADABLE_STAMP_RECHECK {
            return;
        }
        self.manga_unloadable_recheck_at = now;

        let image_list = std::mem::take(&mut self.image_list);
        let mut revived = Vec::new();
        self.manga_unloadable_media
            .retain(|&index, (failed_path, stamp)| {
                let Some(path) = image_list.get(index) else {
                    return false;
                };
                // A different file at the same index (folder switch) is not the one that failed.
                if path != failed_path {
                    revived.push(index);
                    return false;
                }
                let current = FileStamp::of_path(path.as_path());
                if current.is_some() && current == *stamp {
                    return true;
                }
                revived.push(index);
                false
            });
        self.image_list = image_list;

        for index in revived {
            self.manga_anim_failed.remove(&index);
            self.manga_ttv_pending.remove(&index);
            if let Some(loader) = self.manga_loader.as_mut() {
                loader.clear_video_revive_for(index);
                loader.reset_index_state_for(index);
            }
            crate::manga_loader::trace_rule("unloadable-revived", index);
        }
    }

    /// Placeholder for a tile whose file cannot be drawn: the X replaces the loading card, and
    /// nothing above this point may request a decode or a spinner for it again.
    pub(crate) fn paint_unloadable_media_placeholder(
        &self,
        ui: &egui::Ui,
        rect: egui::Rect,
        label: &str,
    ) {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, egui::Color32::from_gray(24));
        let size = (rect.width().min(rect.height()) * 0.22).clamp(12.0, 40.0);
        paint_unloadable_cross(
            painter,
            egui::Rect::from_center_size(
                rect.center() - egui::vec2(0.0, size * 0.4),
                egui::Vec2::splat(size * 1.6),
            ),
            egui::Color32::from_rgb(214, 90, 82),
        );
        if rect.height() >= 64.0 {
            painter.text(
                rect.center() + egui::vec2(0.0, size * 0.75),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional((size * 0.4).clamp(9.0, 14.0)),
                egui::Color32::from_gray(120),
            );
        }
    }

    /// Indeterminate spinner on a placeholder tile still waiting for its texture.
    ///
    /// Records `manga_texture_missing_since` immediately on draw (after the retry-settled gate,
    /// before the config/due gates) so spinner timing and demand repair never depend on
    /// `manga_repair_visible_textures()` running later. Returns true only when painted, so play
    /// glyphs can yield to it; consumes one slot of the per-frame
    /// `manga_placeholder_spinners_left` budget.
    pub(crate) fn manga_paint_placeholder_spinner(
        &mut self,
        ui: &egui::Ui,
        index: usize,
        rect: egui::Rect,
    ) -> bool {
        let is_video = self
            .image_list
            .get(index)
            .is_some_and(|path| crate::image_loader::is_supported_video(path));
        let retry_blocked = self.manga_media_is_unloadable(index)
            || self
                .manga_loader
                .as_ref()
                .is_some_and(|loader| loader.is_retry_settled(index, is_video));
        if retry_blocked {
            return false;
        }

        let since = *self
            .manga_texture_missing_since
            .entry(index)
            .or_insert_with(Instant::now);

        if !self.config.show_loading_spinners {
            return false;
        }

        let pending_for = Some(since.elapsed());
        if !Self::manga_placeholder_spinner_due(
            pending_for,
            retry_blocked,
            self.manga_placeholder_spinners_left,
        ) {
            return false;
        }

        // Must be the egui clock, not `Instant`: the spinner only turns when we repaint.
        paint_loading_spinner(ui.painter(), rect, ui.input(|input| input.time));
        self.manga_placeholder_spinners_left -= 1;
        true
    }

    /// Soonest wake-up for a visible tile whose `MANGA_TEXTURE_HEAL_MAX` budget was spent in the
    /// current `MANGA_TEXTURE_HEAL_WINDOW`, so it is never abandoned forever while visibly blank.
    pub(crate) fn manga_heal_budget_wake(&self) -> Option<Duration> {
        if self.mode().is_solo() || self.manga_texture_heal_budget.is_empty() {
            return None;
        }
        let now = Instant::now();
        self.manga_texture_heal_budget
            .values()
            .filter(|(spent, _)| *spent >= Self::MANGA_TEXTURE_HEAL_MAX)
            .map(|(_, window_start)| {
                let elapsed = now.saturating_duration_since(*window_start);
                Self::MANGA_TEXTURE_HEAL_WINDOW.saturating_sub(elapsed)
            })
            .min()
    }

    /// Soonest wake-up needed so a missing-texture placeholder tile starts or continues animating
    /// its spinner right at `MANGA_PLACEHOLDER_SPINNER_AFTER` even when the event loop is quiet.
    pub(crate) fn manga_placeholder_spinner_wake(&self) -> Option<Duration> {
        if !self.config.show_loading_spinners
            || self.mode().is_solo()
            || self.manga_texture_missing_since.is_empty()
        {
            return None;
        }

        let now = Instant::now();
        self.manga_texture_missing_since
            .iter()
            .filter_map(|(&index, &since)| {
                let is_video = self
                    .image_list
                    .get(index)
                    .is_some_and(|path| crate::image_loader::is_supported_video(path));
                let settled = self.manga_media_is_unloadable(index)
                    || self
                        .manga_loader
                        .as_ref()
                        .is_some_and(|loader| loader.is_retry_settled(index, is_video));
                if settled {
                    return None;
                }
                let elapsed = now.saturating_duration_since(since);
                if elapsed >= Self::MANGA_PLACEHOLDER_SPINNER_AFTER {
                    Some(Self::MANGA_PLACEHOLDER_SPINNER_REPAINT)
                } else {
                    Some(Self::MANGA_PLACEHOLDER_SPINNER_AFTER - elapsed)
                }
            })
            .min()
    }

    /// True when a visible tile has no texture for its current path although the loader may
    /// still report it loaded. Includes supported videos when video thumbnail extraction is
    /// available so stuck video tiles are tracked, show spinners, and self-heal without hover.
    pub(crate) fn manga_visible_texture_missed(&self, index: usize) -> bool {
        let Some(path) = self.image_list.get(index) else {
            return false;
        };

        let is_image = crate::image_loader::is_supported_image(path);
        let is_video = crate::image_loader::is_supported_video(path)
            && (gstreamer_runtime_available() || cfg!(target_os = "windows"));
        let has_texture = self
            .manga_texture_cache
            .contains_for_path(index, path.as_path())
            || (is_video
                && self.manga_video_texture_matches(index)
                && (self.manga_video_textures.contains_key(&index)
                    || self.manga_video_gpu_surfaces.contains_key(&index)));
        let retry_settled = self
            .manga_loader
            .as_ref()
            .is_some_and(|loader| loader.is_retry_settled(index, is_video));

        Self::manga_tile_needs_texture(is_image || is_video, has_texture, retry_settled)
    }

    /// Self-healing pass for visible tiles the loader may believe are done: reclaim hung loader
    /// work (500 ms scan), mark settled + textureless media unloadable, prune stale timers, and
    /// repair missing-texture tiles after `MANGA_TEXTURE_MISS_HEAL_AFTER` within the per-index
    /// `MANGA_TEXTURE_HEAL_MAX` / `MANGA_TEXTURE_HEAL_WINDOW` budget. Returns whether any
    /// repairable tile is still missing. Called from
    /// `manga_refresh_demand_outstanding_with_hints` on every non-cached recompute (visible set,
    /// list signature, layout, target side or its 50 ms window changed).
    pub(crate) fn manga_repair_visible_textures(&mut self, visible: &[usize]) -> bool {
        let now = Instant::now();

        if now >= self.manga_stale_scan_at {
            self.manga_stale_scan_at = now + Self::MANGA_STALE_SCAN_INTERVAL;
            self.manga_evict_stale_work(now);
        }

        // Permanently settled media (images past retry ceiling; videos past retry ceiling +
        // revive budget) that still render nothing: the file is broken, so give it the X card.
        // Gate-deferred videos never spend retries and stay unaffected.
        let exhausted: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|&index| {
                if self.manga_media_is_unloadable(index) {
                    return false;
                }
                let Some(path) = self.image_list.get(index) else {
                    return false;
                };
                let is_image = crate::image_loader::is_supported_image(path);
                let is_video = crate::image_loader::is_supported_video(path);
                if !is_image && !is_video {
                    return false;
                }
                let settled = self
                    .manga_loader
                    .as_ref()
                    .is_some_and(|loader| loader.is_retry_settled(index, is_video));
                if !settled {
                    return false;
                }
                let has_texture = self
                    .manga_texture_cache
                    .contains_for_path(index, path.as_path())
                    || (is_video
                        && self.manga_video_texture_matches(index)
                        && (self.manga_video_textures.contains_key(&index)
                            || self.manga_video_gpu_surfaces.contains_key(&index)));
                !has_texture
            })
            .collect();
        for index in exhausted {
            self.manga_mark_media_unloadable(index);
        }

        let missing: Vec<usize> = visible
            .iter()
            .copied()
            .filter(|&index| {
                !self.manga_media_is_unloadable(index) && self.manga_visible_texture_missed(index)
            })
            .collect();

        // Prune timers for tiles that scrolled out of view, became unloadable/settled, or already
        // reached full native resolution. Keep timers alive for visible tiles that still have a
        // low-res preview pending Stage 2 quality upgrade (`draw_item` removes them immediately
        // once full quality lands); heal budgets still only track tiles with NO texture (`missing`).
        let image_list = &self.image_list;
        let texture_cache = &self.manga_texture_cache;
        let unloadable = &self.manga_unloadable_media;
        let loader_ref = self.manga_loader.as_ref();
        self.manga_texture_missing_since.retain(|&index, _| {
            if missing.contains(&index) {
                return true;
            }
            if !visible.contains(&index) || unloadable.contains_key(&index) {
                return false;
            }
            let Some(path) = image_list.get(index) else {
                return false;
            };
            let is_video = crate::image_loader::is_supported_video(path);
            let retry_settled =
                loader_ref.is_some_and(|loader| loader.is_retry_settled(index, is_video));
            if retry_settled {
                return false;
            }
            !texture_cache.is_full_resolution_for_path(index, path.as_path())
        });
        self.manga_texture_heal_budget
            .retain(|index, (_, window_start)| {
                missing.contains(index)
                    && now.saturating_duration_since(*window_start)
                        < Self::MANGA_TEXTURE_HEAL_WINDOW
            });

        let mut still_missing = false;
        let mut repairs: Vec<usize> = Vec::new();

        for &index in &missing {
            // Genuinely decoding work is not stuck: the stale in-flight scan bounds it. Resetting
            // here would only queue a duplicate decode behind the live one.
            if self
                .manga_loader
                .as_ref()
                .is_some_and(|loader| loader.is_index_in_flight(index))
            {
                self.manga_texture_missing_since.entry(index).or_insert(now);
                still_missing = true;
                continue;
            }

            // Videos parked on gate backoff or the revive schedule are already tracked by
            // `manga_probe_blocked_wake` / `manga_video_revive_wake`: record their missing-since
            // timestamp so placeholder spinners still appear, without resetting their backoff or
            // forcing 250ms watchdog polling.
            let is_video = self
                .image_list
                .get(index)
                .is_some_and(|path| crate::image_loader::is_supported_video(path));
            if is_video
                && self.manga_loader.as_ref().is_some_and(|loader| {
                    loader.probe_backoff_active(index, now)
                        || (loader.retry_blocked(index) && !loader.is_retry_settled(index, true))
                })
            {
                self.manga_texture_missing_since.entry(index).or_insert(now);
                continue;
            }

            // A tile waiting out a short post-failure retry backoff should keep pumping until
            // `next_retry_at` elapses, without resetting its retry counter.
            if self
                .manga_loader
                .as_ref()
                .is_some_and(|loader| loader.retry_waiting(index, now))
            {
                self.manga_texture_missing_since.entry(index).or_insert(now);
                still_missing = true;
                continue;
            }

            let since = *self.manga_texture_missing_since.entry(index).or_insert(now);
            let (keep_pumping, repair_now, budget) = Self::manga_miss_heal_step(
                now.saturating_duration_since(since),
                self.manga_texture_heal_budget.get(&index).copied(),
                now,
            );
            self.manga_texture_heal_budget.insert(index, budget);
            still_missing |= keep_pumping;
            if repair_now {
                repairs.push(index);
            }
        }

        for index in repairs {
            let claimed = self
                .manga_loader
                .as_ref()
                .is_some_and(|loader| loader.loaded_level_for(index).is_some());
            if let Some(loader) = self.manga_loader.as_mut() {
                // Clears level/loading/retry/probe-block so the next prefetch re-requests the
                // tile; `claimed` only picks the trace rule (loader thought a level was loaded).
                loader.reset_index_state_for(index);
            }
            self.manga_texture_missing_since.insert(index, now);
            crate::manga_loader::trace_rule(
                if claimed { "stuck-level" } else { "no-texture" },
                index,
            );
        }

        still_missing
    }

    /// Force-clear loader work stuck in flight too long: a hung decode or a generation-dropped
    /// dimension probe otherwise blocks its index for the session. Only work a worker started is
    /// tracked (`decoding_index_snapshot`); queued work is excluded on purpose because the
    /// scheduler serving the screen first is not a hung decode.
    pub(crate) fn manga_evict_stale_work(&mut self, now: Instant) {
        let Some((inflight, pending_probes)) = self
            .manga_loader
            .as_ref()
            .map(|loader| loader.decoding_index_snapshot())
        else {
            return;
        };

        let limit = Self::MANGA_STALE_INFLIGHT_LIMIT;
        let stale_loads =
            Self::stale_first_seen(&mut self.manga_inflight_since, &inflight, now, limit);
        let stale_probes = Self::stale_first_seen(
            &mut self.manga_pending_probe_since,
            &pending_probes,
            now,
            limit,
        );

        if stale_loads.is_empty() && stale_probes.is_empty() {
            return;
        }

        if let Some(loader) = self.manga_loader.as_mut() {
            for &index in &stale_loads {
                // Keep the failure history: a corrupt file that hung a decode worker must not
                // get a fresh retry budget on every stale sweep.
                loader.release_inflight(index);
            }
            for &index in &stale_probes {
                loader.drop_dim_pending(index);
            }
        }

        for &index in &stale_loads {
            crate::manga_loader::trace_rule("stale-in-flight", index);
        }
        for &index in &stale_probes {
            crate::manga_loader::trace_rule("stale-dim", index);
        }
    }

    /// Track when each in-flight index was first seen; return the ones past `limit` and forget
    /// them so the eviction fires once. Entries leave as soon as the loader reports them done.
    pub(crate) fn stale_first_seen(
        first_seen: &mut HashMap<usize, Instant>,
        in_flight: &[usize],
        now: Instant,
        limit: Duration,
    ) -> Vec<usize> {
        first_seen.retain(|index, _| in_flight.contains(index));

        let mut stale = Vec::new();
        for &index in in_flight {
            let since = *first_seen.entry(index).or_insert(now);
            if now.saturating_duration_since(since) >= limit {
                stale.push(index);
            }
        }

        for index in &stale {
            first_seen.remove(index);
        }

        stale
    }

    /// Bypass preload cooldown/throttle and run a preload pass now: clears the visible-set
    /// cache + cooldown and backdates the last-update stamp so the throttle check passes. Used
    /// on mode switches, Home/End jumps, and solo -> strip return.
    pub(crate) fn manga_force_immediate_preload_update(&mut self) {
        self.manga_demand_last_visible.clear();
        self.manga_preload_cooldown = 0;
        self.manga_last_preload_update = Instant::now() - Duration::from_millis(100);
        self.manga_update_preload_queue();
    }

    /// Throttled preload demand pass: sample the visible set / viewport equivalent, compute
    /// serve order + priority signature, then call `loader.demand()` and apply the returned
    /// cache capacity and pinned indices.
    pub(crate) fn manga_update_preload_queue(&mut self) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }

        // Frame-count cooldown gate, ticked down in `manga_tick_scroll_cooldown` (only tests
        // currently arm it; `manga_force_immediate_preload_update` clears it).
        if self.manga_preload_cooldown > 0 {
            return;
        }

        // Pacing: 120 ms while a strip video plays (cut placeholder churn), 16 ms while the
        // viewport moves (a tile entering the window is queued the frame it appears; the
        // screen-priority queue preserves order), else 50 ms while still.
        let min_update_interval = if self.manga_strip_focused_video_playing() {
            Duration::from_millis(Self::MANGA_STRIP_PLAYBACK_PRELOAD_INTERVAL_MS)
        } else if self.manga_navigation_active_for_heavy_work() {
            Self::MANGA_NAV_PRELOAD_INTERVAL
        } else {
            Duration::from_millis(50)
        };
        if self.manga_last_preload_update.elapsed() < min_update_interval {
            return;
        }
        let prev_scroll_pos = self.manga_last_scroll_position;
        self.manga_last_preload_update = Instant::now();

        let current_visible_index = self.manga_index_at_y(self.manga_scroll_offset.max(0.0));

        // Visible set is the source of truth for count and (Long Strip only) the fractional
        // viewport-coverage estimate; partial tall pages must not inflate probe windows.
        let visible_indices = self.manga_collect_visible_indices();
        let visible_indices_count = visible_indices.len().max(1);
        let visible_page_count = visible_indices_count;
        let viewport_top = self.manga_scroll_offset.max(0.0);
        let viewport_bottom = viewport_top + self.screen_size.y.max(1.0);
        let is_masonry = self.mode().is_masonry();
        let strip_visible_item_equivalent = if is_masonry {
            self.manga_visible_strip_equivalent_last = 0.0;
            None
        } else {
            let visible_item_equivalent = self.manga_strip_visible_item_equivalent(
                &visible_indices,
                viewport_top,
                viewport_bottom,
            );
            self.manga_visible_strip_equivalent_last = visible_item_equivalent;
            Some(visible_item_equivalent)
        };

        self.manga_target_texture_side =
            self.manga_target_texture_side_for_preload(current_visible_index, &visible_indices);
        self.manga_record_target_side_sample(self.manga_target_texture_side);
        self.manga_visible_indices_last = visible_indices_count;
        self.manga_visible_indices_peak =
            self.manga_visible_indices_peak.max(visible_indices_count);

        let scrolling_up = self.manga_scroll_offset < prev_scroll_pos - 0.5;
        let moving_up = scrolling_up || self.manga_scroll_velocity < -0.5;
        let navigation_active_for_screen = self.manga_navigation_active_for_heavy_work();
        // Serve order = on-screen band, top-to-bottom unless navigating downward (then reversed
        // to leading-edge first; see `manga_visible_serve_order`). The loader maps that order
        // to decode priorities, so visible tiles outrank every speculative queued request.
        let serve_order = self.manga_visible_serve_order(
            &visible_indices,
            moving_up,
            navigation_active_for_screen,
        );
        self.manga_screen_priority_signature = Self::manga_screen_priority_signature(
            &visible_indices,
            moving_up,
            navigation_active_for_screen,
        );
        let preserve_recent_cache = if is_masonry {
            self.masonry_navigation_active_for_heavy_work()
                || self.masonry_navigation_was_active
                || self.masonry_quality_refine_due_at.is_some()
                || self.masonry_quality_refine_frames_remaining > 0
        } else {
            self.manga_wheel_scroll_active
                || self.is_panning
                || self.manga_scroll_velocity.abs() > 0.5
        };
        let previous_cache_capacity = self
            .manga_cache_target_capacity
            .max(Self::MANGA_CACHE_MIN_ENTRIES);
        let (downscale_filter, gif_filter) = self.manga_decode_filters_for_strip_mode();
        let force_triangle_filters = self.manga_should_force_triangle_filters();
        let layout = self.mode().layout();
        let navigation_active = self.masonry_navigation_active_for_heavy_work();
        let masonry_rows = self
            .masonry_items_per_row
            .clamp(2, self.masonry_items_per_row_cap());

        let plan = {
            let Some(loader) = self.manga_loader.as_mut() else {
                return;
            };

            loader.demand(&crate::manga_loader::Demand {
                image_list: &self.image_list,
                layout,
                anchor_index: current_visible_index,
                visible_indices: &serve_order,
                visible_page_count,
                strip_visible_item_equivalent,
                max_texture_side: self.max_texture_side,
                target_texture_side: self.manga_target_texture_side,
                downscale_filter,
                gif_filter,
                force_triangle_filters,
                masonry_rows,
                zoom: self.zoom,
                moving_up,
                navigation_active,
                preserve_recent_cache,
                previous_cache_capacity,
            })
        };

        self.manga_cache_target_capacity = plan.cache_capacity;
        self.manga_texture_cache
            .set_pinned_indices(plan.pinned_indices);

        // Record the post-scroll offset only after the demand plan: the next pass's
        // `scrolling_up` check diffs against it.
        self.manga_last_scroll_position = self.manga_scroll_offset;
    }

    /// Signature of the visible set last handed to the loader (preload pass or
    /// `manga_retarget_pending_loads`); equal signatures skip redundant queue re-keys.
    ///
    /// Hashes ALL visible indices (not just first/last/len) so Masonry column subset changes
    /// with the same endpoints always trigger `retarget_pending()`.
    pub(crate) fn manga_screen_priority_signature(
        visible: &[usize],
        moving_up: bool,
        navigation_active: bool,
    ) -> (u64, usize, bool, bool) {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &idx in visible {
            hash ^= idx as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        (hash, visible.len(), moving_up, navigation_active)
    }

    /// Frame-path screen sync for the decode queue: called from
    /// `manga_refresh_demand_outstanding_with_hints` with the visible set the draw pass just
    /// collected, independent of the throttled preload pass (16 ms navigating / 50 ms still /
    /// 120 ms strip video playing). When the visible-set signature changed and queued decodes
    /// exist, re-key the scheduler with `ScreenView { retarget: true }` — a tile that scrolled
    /// into view jumps every speculative request and work left behind is demoted or dropped —
    /// so "what is on screen wins" on the frame the viewport moves.
    pub(crate) fn manga_retarget_pending_loads(&mut self, visible: &[usize]) {
        if self.mode().is_solo() || self.image_list.is_empty() {
            return;
        }
        if !self
            .manga_loader
            .as_ref()
            .is_some_and(|loader| loader.pending_loads() > 0)
        {
            return;
        }

        let moving_up = self.manga_scroll_velocity < -0.5
            || self.manga_scroll_offset < self.manga_last_scroll_position - 0.5;
        let navigation_active = self.manga_navigation_active_for_heavy_work();
        let signature =
            Self::manga_screen_priority_signature(visible, moving_up, navigation_active);
        if signature == self.manga_screen_priority_signature {
            return;
        }
        self.manga_screen_priority_signature = signature;

        let serve_order = self.manga_visible_serve_order(visible, moving_up, navigation_active);
        let screen_items = if self.mode().is_masonry() {
            visible.len().max(1)
        } else {
            self.manga_visible_strip_equivalent_last.ceil().max(1.0) as usize
        };
        let screen = crate::manga_loader::ScreenView {
            visible: &serve_order,
            anchor: self.manga_index_at_y(self.manga_scroll_offset.max(0.0)),
            moving_up,
            screen_items,
            retarget: true,
        };
        if let Some(loader) = self.manga_loader.as_mut() {
            loader.retarget_pending(&screen);
        }
    }
}
