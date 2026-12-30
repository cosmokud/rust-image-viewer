//! Manga navigation/settle timing predicates, the FPS overlay, and visible-placeholder TTV
//! tracking for the loader.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Manga navigation active: scrollbar/autoscroll motion within 90 ms, wheel within
    /// `MANGA_WHEEL_NAV_GRACE_MS` (150 ms), panning, zoom +/- held, wheel inertia, target/offset
    /// delta > 0.25 px, velocity > 0.25, video seek/volume drag, or GIF seeking.
    pub(crate) fn manga_navigation_active_for_heavy_work(&self) -> bool {
        let recent_navigation_window = Duration::from_millis(90);
        let scrollbar_recently_moving = self.manga_scrollbar_dragging
            && self
                .masonry_scrollbar_last_motion_at
                .is_some_and(|started_at| started_at.elapsed() <= recent_navigation_window);
        let autoscroll_recently_moving = self.manga_autoscroll_active
            && self
                .masonry_autoscroll_last_motion_at
                .is_some_and(|started_at| started_at.elapsed() <= recent_navigation_window);
        let wheel_grace = Duration::from_millis(Self::MANGA_WHEEL_NAV_GRACE_MS);
        let wheel_recently_active = self
            .last_manga_wheel_input_at
            .is_some_and(|at| at.elapsed() <= wheel_grace);

        self.mode().is_manga()
            && (scrollbar_recently_moving
                || autoscroll_recently_moving
                || wheel_recently_active
                || self.is_panning
                || self.manga_zoom_plus_held
                || self.manga_zoom_minus_held
                || self.manga_wheel_scroll_active
                || (self.manga_scroll_target - self.manga_scroll_offset).abs() > 0.25
                || self.manga_scroll_velocity.abs() > 0.25
                || self.manga_video_seeking
                || self.manga_video_volume_dragging
                || self.gif_seeking)
    }

    pub(crate) fn masonry_navigation_active_for_heavy_work(&self) -> bool {
        self.mode().is_masonry() && self.manga_navigation_active_for_heavy_work()
    }

    pub(crate) fn folder_placeholder_heavy_work_deferred(&self) -> bool {
        self.manga_navigation_active_for_heavy_work()
    }

    /// Per-frame bookkeeping: while navigation is active, stamp the settle clock and clear any
    /// armed deferred-mipmap wake so a parked repaint loop does not spin.
    pub(crate) fn manga_note_navigation_state(&mut self) {
        if self.manga_navigation_active_for_heavy_work() {
            self.last_manga_nav_active_at = Some(Instant::now());
            self.manga_deferred_mipmap_wake_at = None;
        }
    }

    /// `Some(MANGA_SETTLE_DEBOUNCE_MS)` while navigating, else remaining cooldown, or `None` after 600 ms.
    pub(crate) fn manga_settle_debounce_remaining(&self) -> Option<Duration> {
        let debounce = Duration::from_millis(Self::MANGA_SETTLE_DEBOUNCE_MS);
        if self.manga_navigation_active_for_heavy_work() {
            return Some(debounce);
        }
        let last = self.last_manga_nav_active_at?;
        let elapsed = last.elapsed();
        (elapsed < debounce).then(|| debounce.saturating_sub(elapsed))
    }

    /// Shortest armed wake delay (None outside manga): scrollbar/autoscroll 90 ms, wheel grace,
    /// settle debounce (600 ms), masonry quality-refine, deferred-mipmap wake; past due -> Some(0).
    pub(crate) fn manga_settle_upgrade_wake(&self) -> Option<Duration> {
        if !self.mode().is_manga() {
            return None;
        }
        let now = Instant::now();
        let recent_navigation_window = Duration::from_millis(90);
        let scrollbar_wake = if self.manga_scrollbar_dragging {
            self.masonry_scrollbar_last_motion_at.and_then(|at| {
                let elapsed = now.saturating_duration_since(at);
                (elapsed < recent_navigation_window)
                    .then(|| recent_navigation_window.saturating_sub(elapsed))
            })
        } else {
            None
        };
        let autoscroll_wake = if self.manga_autoscroll_active {
            self.masonry_autoscroll_last_motion_at.and_then(|at| {
                let elapsed = now.saturating_duration_since(at);
                (elapsed < recent_navigation_window)
                    .then(|| recent_navigation_window.saturating_sub(elapsed))
            })
        } else {
            None
        };
        let wheel_grace = Duration::from_millis(Self::MANGA_WHEEL_NAV_GRACE_MS);
        let wheel_wake = self.last_manga_wheel_input_at.and_then(|at| {
            let elapsed = now.saturating_duration_since(at);
            (elapsed < wheel_grace).then(|| wheel_grace.saturating_sub(elapsed))
        });
        let settle_debounce = Duration::from_millis(Self::MANGA_SETTLE_DEBOUNCE_MS);
        let settle_debounce_wake = self.last_manga_nav_active_at.and_then(|at| {
            let elapsed = now.saturating_duration_since(at);
            (elapsed < settle_debounce).then(|| settle_debounce.saturating_sub(elapsed))
        });
        let masonry_wake = self
            .masonry_quality_refine_due_at
            .map(|due| due.saturating_duration_since(now));
        let mipmap_wake = self
            .manga_deferred_mipmap_wake_at
            .map(|due| due.saturating_duration_since(now));
        [
            scrollbar_wake,
            autoscroll_wake,
            wheel_wake,
            settle_debounce_wake,
            masonry_wake,
            mipmap_wake,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Draw the optional FPS/diagnostics overlay (`config.show_fps`, foreground right-top below
    /// title/breadcrumb): FPS/frame ms, decode preference, media/dimension index stats, and in
    /// manga mode TTV, upload backlog, screen-priority queue, p95 timings, target-side buckets.
    pub(crate) fn draw_fps_overlay(&self, ctx: &egui::Context) {
        if !self.config.show_fps {
            return;
        }

        let fps = if self.fps_overlay_smoothed.is_finite() {
            self.fps_overlay_smoothed.max(0.0)
        } else {
            0.0
        };
        let mut text = if fps > 0.0 && self.fps_overlay_last_dt_s > 0.0 {
            let ms = (self.fps_overlay_last_dt_s * 1000.0).max(0.0);
            format!("{fps:.0} FPS  ({ms:.1} ms)")
        } else {
            "0 FPS  (idle)".to_string()
        };

        let decode_text = {
            let caps = detect_video_acceleration_capabilities();
            let (prefer_hardware_decode, disable_hardware_decode, enable_d3d12_decode) =
                self.effective_video_decoder_preferences();

            let active_decode = if disable_hardware_decode || !caps.hardware_decode_available {
                "SW"
            } else if enable_d3d12_decode {
                "HW+D3D12"
            } else if prefer_hardware_decode {
                "HW"
            } else {
                "AUTO"
            };

            format!(
                " | DEC {} (hw:{})",
                active_decode,
                if caps.hardware_decode_available {
                    "on"
                } else {
                    "off"
                },
            )
        };
        text.push_str(&decode_text);

        if self.mode().is_manga() {
            if let Some((p50, p95, samples)) = self.manga_ttv_percentiles_ms() {
                text.push_str(&format!(
                    " | TTV p50/p95 {p50:.0}/{p95:.0} ms (n={samples})"
                ));
            }

            if let Some(backlog) = self.manga_loader.as_ref().map(|loader| loader.backlog()) {
                text.push_str(&format!(
                    " | U{} L{}/{} D{}/{} V{}/{}",
                    self.manga_upload_batch_limit,
                    backlog.loads,
                    self.manga_pending_loads_peak,
                    backlog.decoded,
                    self.manga_pending_decoded_peak,
                    self.manga_visible_indices_last,
                    self.manga_visible_indices_peak
                ));
            } else {
                text.push_str(&format!(" | U{}", self.manga_upload_batch_limit));
            }

            // Screen-priority queue: decodes waiting for a worker, and the drops/re-keys the
            // policy has done. A high drop count during a fling is the feature working.
            if let Some(stats) = self
                .manga_loader
                .as_ref()
                .map(|loader| loader.screen_priority_stats())
            {
                text.push_str(&format!(
                    " | SQ {}/{}/{}",
                    stats.queued, stats.dropped, stats.rekeyed
                ));
            }
        }

        let index_stats = self.media_directory_index.stats();
        text.push_str(&format!(
            " | IDX H{} M{}",
            index_stats.hits, index_stats.misses
        ));

        let decoded_hits = self.perf_metrics.counter(Metric::DecodedImageCacheHit);
        let decoded_misses = self.perf_metrics.counter(Metric::DecodedImageCacheMiss);
        if decoded_hits > 0 || decoded_misses > 0 {
            text.push_str(&format!(" | DC H{} M{}", decoded_hits, decoded_misses));
        }

        let metadata_stats = metadata_cache_stats();
        if metadata_stats.dimension_hits > 0
            || metadata_stats.dimension_misses > 0
            || metadata_stats.dimension_expired > 0
            || metadata_stats.dimension_evicted > 0
            || metadata_stats.dimension_write_drops > 0
        {
            text.push_str(&format!(
                " | MC D{}/{} E{} V{} X{}",
                metadata_stats.dimension_hits,
                metadata_stats.dimension_misses,
                metadata_stats.dimension_expired,
                metadata_stats.dimension_evicted,
                metadata_stats.dimension_write_drops,
            ));
        }

        if let Some(p95) = self.perf_metrics.p95(Metric::MediaIndexLookupMs) {
            text.push_str(&format!(" p95:{p95:.2}ms"));
        }

        if self.mode().is_manga() {
            if let Some(p95) = self.perf_metrics.p95(Metric::MangaUploadPassMs) {
                text.push_str(&format!(" | UP p95:{p95:.2}ms"));
            }

            if let Some(p95) = self.perf_metrics.p95(Metric::MangaDecodeQueueWaitMs) {
                text.push_str(&format!(" | QW p95:{p95:.2}ms"));
            }
            if let Some(p95) = self.perf_metrics.p95(Metric::MangaDecodeWorkerMs) {
                text.push_str(&format!(" | DEC p95:{p95:.2}ms"));
            }
            if let Some(p95) = self.perf_metrics.p95(Metric::MangaDecodeResizeMs) {
                text.push_str(&format!(" | RSZ p95:{p95:.2}ms"));
            }
            if let Some(p95) = self.perf_metrics.p95(Metric::MangaUploadTextureMs) {
                text.push_str(&format!(" | UTX p95:{p95:.2}ms"));
            }
            if let Some(p95) = self.perf_metrics.p95(Metric::MasonryLayoutRebuildMs) {
                text.push_str(&format!(" | LY p95:{p95:.2}ms"));
            }
            if let Some(p95) = self.perf_metrics.p95(Metric::MasonrySpatialRebuildMs) {
                text.push_str(&format!(" | SI p95:{p95:.2}ms"));
            }
            if let Some(p95) = self.perf_metrics.p95(Metric::MangaVisibleQueryMs) {
                text.push_str(&format!(" | VQ p95:{p95:.2}ms"));
            }

            let uploaded_total = self.perf_metrics.counter(Metric::MangaUploadedTextures);
            if uploaded_total > 0 {
                text.push_str(&format!(" | UTot {}", uploaded_total));
            }

            let visible_query_rtree = self.perf_metrics.counter(Metric::MangaVisibleQueryRtree);
            let visible_query_linear = self.perf_metrics.counter(Metric::MangaVisibleQueryLinear);
            if visible_query_rtree > 0 || visible_query_linear > 0 {
                text.push_str(&format!(
                    " | VQ R/L {}/{}",
                    visible_query_rtree, visible_query_linear
                ));
            }

            if self.mode().is_masonry() {
                text.push_str(&format!(
                    " | DQ {}",
                    self.masonry_pending_dimension_updates.len()
                ));

                text.push_str(&format!(" | DM {}", self.manga_decoded_mailbox.len()));

                let dim_commit_visible = self.perf_metrics.counter(Metric::MasonryDimCommitVisible);
                let dim_commit_idle = self.perf_metrics.counter(Metric::MasonryDimCommitIdle);
                let dim_commit_deferred =
                    self.perf_metrics.counter(Metric::MasonryDimCommitDeferred);
                if dim_commit_visible > 0 || dim_commit_idle > 0 || dim_commit_deferred > 0 {
                    text.push_str(&format!(
                        " | DQ V/I/D {}/{}/{}",
                        dim_commit_visible, dim_commit_idle, dim_commit_deferred
                    ));
                }

                let decoded_mailbox_drop =
                    self.perf_metrics.counter(Metric::MangaDecodedMailboxDrop);
                if decoded_mailbox_drop > 0 {
                    text.push_str(&format!(" | DMdrop {}", decoded_mailbox_drop));
                }
            }

            let retry_enqueued = self.perf_metrics.counter(Metric::MangaRetryEnqueued);
            let retry_rejected = self.perf_metrics.counter(Metric::MangaRetryRejected);
            if retry_enqueued > 0 || retry_rejected > 0 {
                text.push_str(&format!(" | RR {}/{}", retry_enqueued, retry_rejected));
            }

            let side_low = self.perf_metrics.counter(Metric::MangaTargetSideLow);
            let side_mid = self.perf_metrics.counter(Metric::MangaTargetSideMid);
            let side_high = self.perf_metrics.counter(Metric::MangaTargetSideHigh);
            if side_low > 0 || side_mid > 0 || side_high > 0 {
                text.push_str(&format!(
                    " | TS L/M/H {}/{}/{}",
                    side_low, side_mid, side_high
                ));
            }

            let deferred_nav = self.perf_metrics.counter(Metric::MangaUpgradeDeferredNav);
            let low_lod_nav = self.perf_metrics.counter(Metric::MangaRetryLowLodNav);
            if deferred_nav > 0 || low_lod_nav > 0 {
                text.push_str(&format!(" | NavDQ {} NavLL {}", deferred_nav, low_lod_nav));
            }
        }

        // Clear the title/breadcrumb bars when controls are visible.
        let y_offset = if self.show_controls {
            self.top_controls_visible_height() + 8.0
        } else {
            8.0
        };
        egui::Area::new(egui::Id::unique("fps_overlay"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-8.0, y_offset))
            .show(ctx, |ui| {
                let chrome = chrome_palette_for_ui(ui);
                // Use a no-wrap galley + explicit rect sizing to prevent wrapping.
                let font = egui::FontId::proportional(13.0);
                let text_color = chrome.page_pill_text;
                let galley = ui
                    .painter()
                    .layout_no_wrap(text.clone(), font.clone(), text_color);

                let padding_x = 10.0;
                let padding_y = 6.0;
                let min_w = 170.0; // Keep a stable width even when FPS is short.

                let size = egui::Vec2::new(
                    (galley.rect.width() + padding_x * 2.0).max(min_w),
                    galley.rect.height() + padding_y * 2.0,
                );

                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ui.painter().rect_filled(rect, 6.0, chrome.page_pill_bg);
                if chrome.page_pill_border.a() > 0 {
                    ui.painter().rect_stroke(
                        rect,
                        6.0,
                        egui::Stroke::new(1.0_f32, chrome.page_pill_border),
                        egui::StrokeKind::Inside,
                    );
                }
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    text,
                    font,
                    text_color,
                );
            });
    }

    /// Start TTV tracking for a visible placeholder tile (first timestamp wins); no-op in solo/unloadable/retry-blocked.
    pub(crate) fn manga_mark_placeholder_visible(&mut self, index: usize) {
        if self.mode().is_solo() {
            return;
        }
        // Dead tiles are not pending work: keeping them here drove the 16 ms poll (and full-frame
        // repaint) for as long as a corrupt file was on screen — the sustained 100% CPU bug.
        if self.manga_media_is_unloadable(index)
            || self
                .manga_loader
                .as_ref()
                .is_some_and(|loader| loader.retry_blocked(index))
        {
            return;
        }
        self.manga_ttv_pending
            .entry(index)
            .or_insert_with(Instant::now);
    }
}
