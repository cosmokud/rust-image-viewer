//! Manga upload pass: drain decoded payloads into the texture cache under time/byte budgets,
//! upload-policy selection, source/display dimension lookup, deferred strip dimension flush.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Source dimensions for layout/display scaling: folder navigation entries report 512x512,
    /// then loader metadata, matched video surface/texture dims, and finally cached texture dims.
    pub(crate) fn manga_get_image_source_dimensions(&self, index: usize) -> Option<(f32, f32)> {
        if self
            .image_list
            .get(index)
            .is_some_and(|path| self.is_folder_navigation_entry_path(path.as_path()))
        {
            return Some((512.0, 512.0));
        }

        let loader_dims = self
            .manga_loader
            .as_ref()
            .and_then(|loader| loader.get_dimensions(index))
            .and_then(|(w, h)| if w > 0 && h > 0 { Some((w, h)) } else { None })
            .map(|(w, h)| (w as f32, h as f32));

        if loader_dims.is_some() {
            return loader_dims;
        }

        if self.manga_video_texture_matches(index) {
            if let Some(&(_, w, h)) = self.manga_video_gpu_surfaces.get(&index) {
                if w > 0 && h > 0 {
                    return Some((w as f32, h as f32));
                }
            }
            if let Some((_, w, h)) = self.manga_video_textures.get(&index) {
                if *w > 0 && *h > 0 {
                    return Some((*w as f32, *h as f32));
                }
            }
        }

        self.manga_texture_cache
            .peek_texture_dimensions_for_path(index, self.image_list.get(index)?.as_path())
            .and_then(|(w, h)| {
                if w > 0 && h > 0 {
                    Some((w as f32, h as f32))
                } else {
                    None
                }
            })
    }

    /// Display height in points: `min(source_h, screen_height) * zoom`; falls back to one
    /// screen height at `zoom` when dimensions are unknown.
    pub(crate) fn manga_get_image_display_height(&self, index: usize) -> f32 {
        let img_h = self
            .manga_get_image_source_dimensions(index)
            .map(|(_, h)| h);

        if let Some(img_h) = img_h {
            if img_h > 0.0 {
                let base_scale = if img_h > self.screen_size.y {
                    self.screen_size.y / img_h
                } else {
                    1.0
                };
                let scale = base_scale * self.zoom;
                return img_h * scale;
            }
        }

        // Assume one full screen height at zoom 1.0 when dims are unknown.
        self.screen_size.y * self.zoom
    }

    /// Display width in points under the same fit-to-screen-height scale as
    /// `manga_get_image_display_height`; falls back to a 2:3 portrait aspect (0.67 * height).
    pub(crate) fn manga_get_image_display_width(&self, index: usize) -> f32 {
        let dims = self.manga_get_image_source_dimensions(index);

        if let Some((img_w, img_h)) = dims {
            if img_h > 0.0 {
                let base_scale = if img_h > self.screen_size.y {
                    self.screen_size.y / img_h
                } else {
                    1.0
                };
                let scale = base_scale * self.zoom;
                return img_w * scale;
            }
        }

        // Assume 2:3 portrait (manga) when dims are unknown.
        self.screen_size.y * 0.67 * self.zoom
    }

    pub(crate) fn manga_strip_item_current_display_size(&self, index: usize) -> egui::Vec2 {
        egui::vec2(
            self.manga_get_image_display_width(index).max(1.0),
            self.manga_get_image_display_height(index).max(1.0),
        )
    }

    /// Upload policy for strip/masonry: `MangaPage` (static pages) and `MangaVideoThumbnail`
    /// may use mipmaps, `MangaAnimatedFrame` never does; `navigation_active` vetoes mipmaps
    /// for the two mipmap-capable kinds across Long Strip, Masonry and Gallery. Display min
    /// side is gathered only for kinds whose mipmap decision reads it.
    pub(crate) fn manga_upload_policy_with_nav(
        &mut self,
        index: usize,
        media_type: MangaMediaType,
        size: (u32, u32),
        navigation_active: bool,
    ) -> crate::texture_upload::UploadPolicy {
        let kind = upload_media_kind(media_type);
        let mut inputs = base_upload_policy_inputs(self);
        inputs.navigation_active = navigation_active;
        if kind.uses_display_min_side() {
            // Gather the display size only for kinds whose mipmap decision reads it;
            // touching the masonry layout cache for animated frames is wasted work.
            let min_side = size.0.min(size.1) as f32;
            inputs.display_min_side = if self.mode().is_masonry() {
                self.masonry_item_current_display_size(index)
                    .map(|size| size.x.min(size.y).max(1.0))
                    .unwrap_or(min_side.max(1.0))
            } else {
                let size = self.manga_strip_item_current_display_size(index);
                size.x.min(size.y)
            };
        }
        inputs.policy(kind)
    }

    /// Upload policy using the current heavy-work navigation state.
    pub(crate) fn manga_upload_policy(
        &mut self,
        index: usize,
        media_type: MangaMediaType,
        size: (u32, u32),
    ) -> crate::texture_upload::UploadPolicy {
        let navigation_active = self.manga_navigation_active_for_heavy_work();
        self.manga_upload_policy_with_nav(index, media_type, size, navigation_active)
    }

    /// True when a replacement payload should rebuild a deferred mipmap: navigation quiet,
    /// decoded dims not smaller than the cached entry on either axis, the cache entry has
    /// `mipmap_deferred` set, and the settled policy (navigation off) enables mipmaps at the
    /// decoded size. If the settled policy still refuses, the deferred flag is cleared so the
    /// tile is not re-requested forever.
    pub(crate) fn manga_decoded_fulfills_deferred_mipmap(
        &mut self,
        index: usize,
        path: &Path,
        media_type: MangaMediaType,
        decoded_size: (u32, u32),
        existing_size: (u32, u32),
        navigation_active: bool,
    ) -> bool {
        if navigation_active
            || decoded_size.0 < existing_size.0
            || decoded_size.1 < existing_size.1
            || !self
                .manga_texture_cache
                .is_mipmap_deferred_for_path(index, path)
        {
            return false;
        }
        let settled_policy =
            self.manga_upload_policy_with_nav(index, media_type, decoded_size, false);
        if settled_policy.mipmap_enabled(decoded_size) {
            true
        } else {
            self.manga_texture_cache
                .clear_mipmap_deferred_for_path(index, path);
            false
        }
    }

    /// Flushes deferred Long Strip dimension invalidations once navigation settles
    /// or when the viewport approaches the earliest deferred page index.
    pub(crate) fn manga_flush_deferred_strip_dims_if_needed(&mut self) -> bool {
        if self.mode().is_solo() || self.mode().is_masonry() {
            return false;
        }
        let Some(min_deferred_idx) = self.manga_strip_deferred_dim_min_idx else {
            return false;
        };
        let nav_active = self.manga_navigation_active_for_heavy_work();
        let viewport_near_deferred = if nav_active && self.manga_total_height_cache_valid {
            let viewport_bottom_idx = self
                .manga_index_at_y(self.manga_scroll_offset.max(0.0) + self.screen_size.y.max(1.0));
            viewport_bottom_idx.saturating_add(4) >= min_deferred_idx
        } else {
            false
        };
        if !nav_active || viewport_near_deferred {
            let anchor = self.manga_capture_scroll_anchor();
            self.invalidate_manga_layout_cache();
            if let Some(anchor) = anchor {
                self.manga_apply_scroll_anchor(anchor);
                self.manga_update_current_index();
            }
            return true;
        }
        false
    }

    /// Oversized-payload path: trace, spend one upload failure (marks the tile unloadable once
    /// the retry budget settles), and clear the TTV timer. Never uploads.
    fn manga_record_oversized_upload_skip(
        &mut self,
        index: usize,
        path: &Path,
        width: u32,
        height: u32,
        rgba_byte_len: usize,
        media_type: MangaMediaType,
        reason: &str,
    ) {
        crate::diag::trace_file("upload-skip", || {
            format!(
                "idx={} file={} {}x{} rgba={}B {}",
                index,
                Self::diag_file_label(path),
                width,
                height,
                rgba_byte_len,
                reason
            )
        });
        let settled = self
            .manga_loader
            .as_mut()
            .map(|loader| {
                loader.register_upload_failure(index, path);
                loader.is_retry_settled(index, media_type == MangaMediaType::Video)
            })
            .unwrap_or(false);
        if settled {
            self.manga_mark_media_unloadable(index);
        }
        self.manga_ttv_pending.remove(&index);
    }

    /// Drain the loader into the decoded mailbox, flush dimension updates, and upload a
    /// time/RGBA-byte bounded batch to GPU textures. Called per frame from `draw_manga_mode`
    /// unless a playing strip video throttles background ticks. Returns `dims_updated` so the
    /// caller can re-anchor scroll after page-height changes; solo returns false.
    pub(crate) fn manga_process_pending_loads(&mut self, ctx: &egui::Context) -> bool {
        if self.mode().is_solo() {
            return false;
        }

        let upload_pass_started = Instant::now();

        let navigation_active = self.manga_navigation_active_for_heavy_work();
        let defer_masonry_layout_work = self.masonry_navigation_active_for_heavy_work();

        let (pending_loads, pending_decoded, pending_dims) = self
            .manga_loader
            .as_ref()
            .map(|loader| {
                let backlog = loader.backlog();
                (backlog.loads, backlog.decoded, backlog.dimension_results)
            })
            .unwrap_or((0, 0, 0));
        let decoded_backlog_total =
            pending_decoded.saturating_add(self.manga_decoded_mailbox.len());
        self.manga_pending_loads_peak = self.manga_pending_loads_peak.max(pending_loads);
        self.manga_pending_decoded_peak =
            self.manga_pending_decoded_peak.max(decoded_backlog_total);
        let upload_batch_limit =
            self.manga_compute_upload_batch_limit(pending_loads, decoded_backlog_total);
        self.manga_upload_batch_limit = upload_batch_limit;

        let (new_decoded_images, mut layout_dim_updates) = {
            let Some(loader) = self.manga_loader.as_mut() else {
                return false;
            };

            let mailbox_headroom = Self::MANGA_DECODED_MAILBOX_MAX_ITEMS
                .saturating_sub(self.manga_decoded_mailbox.len());
            let max_decoded = mailbox_headroom.min(upload_batch_limit.saturating_mul(4).max(1));
            // Limiting messages per frame prevents layout updates from causing bursts of work.
            // A backed-up dimension channel drains wider even while navigating: the dim worker
            // parks refused chunks, and dims that never arrive leave tiles on 16:9 and re-probing.
            let dim_poll_limit = if navigation_active || self.masonry_metadata_preload_active {
                if pending_dims >= 2 {
                    4
                } else {
                    1
                }
            } else {
                4
            };
            let taken = loader.take(max_decoded, dim_poll_limit);

            (taken.decoded, taken.dimension_updates)
        };
        crate::diag::note_stage("drain");

        if self.mode().is_masonry()
            && self.masonry_authoritative_dimension_lock_active()
            && !layout_dim_updates.is_empty()
        {
            self.sync_masonry_authoritative_dimensions();
            layout_dim_updates.clear();
        }

        let layout_dims_changed = !layout_dim_updates.is_empty();
        let mut dims_updated = false;

        // Dimension updates can change page heights; invalidate cached layout/prefix sums.
        // Masonry queues them and flushes when navigation settles (`force_flush` when metadata
        // preload is inactive). During active Long Strip scroll, only rebuild immediately if an
        // item at/above/inside the viewport changed; far-below updates are deferred until scroll
        // settles or nears them.
        if layout_dims_changed {
            crate::diag::note_stage("dim_flush");
            if self.mode().is_masonry() {
                self.masonry_queue_dimension_updates(layout_dim_updates.iter().copied());
                if !defer_masonry_layout_work {
                    let force_flush = !self.masonry_metadata_preload_active;
                    self.masonry_flush_pending_dimension_updates(force_flush);
                }
                dims_updated = true;
            } else if navigation_active && self.manga_total_height_cache_valid {
                let viewport_bottom_idx = self.manga_index_at_y(
                    self.manga_scroll_offset.max(0.0) + self.screen_size.y.max(1.0),
                );
                let min_updated = layout_dim_updates.iter().copied().min().unwrap_or(0);
                if min_updated > viewport_bottom_idx.saturating_add(4) {
                    self.manga_strip_deferred_dim_min_idx = Some(
                        self.manga_strip_deferred_dim_min_idx
                            .map_or(min_updated, |cur| cur.min(min_updated)),
                    );
                } else {
                    self.invalidate_manga_layout_cache();
                    dims_updated = true;
                }
            } else {
                self.invalidate_manga_layout_cache();
                dims_updated = true;
            }
        }

        let mailbox_received = !new_decoded_images.is_empty();
        if mailbox_received {
            self.manga_decoded_mailbox.extend(new_decoded_images);
        }

        let mut visible_indices = std::mem::take(&mut self.manga_visible_indices_scratch);
        self.manga_collect_visible_indices_into(&mut visible_indices);
        let mut visible_set = std::mem::take(&mut self.manga_visible_set_scratch);
        visible_set.clear();
        visible_set.extend(visible_indices.iter().copied());
        self.manga_visible_indices_last = visible_indices.len();
        self.manga_visible_indices_peak = self
            .manga_visible_indices_peak
            .max(self.manga_visible_indices_last);
        self.manga_texture_cache
            .set_pinned_indices_slice(&visible_indices);

        let upload_anchor_index = visible_indices.first().copied().unwrap_or(
            self.current_index
                .min(self.image_list.len().saturating_sub(1)),
        );
        crate::diag::note_stage("mailbox_prune");
        let _near_radius =
            self.manga_prune_decoded_mailbox(&visible_set, upload_anchor_index, navigation_active);
        // During active scrolling only upload blank currently visible (band 0) items. The
        // mailbox sort key (band, upgrade_penalty, distance, ...) makes those a prefix, so
        // `take_while` counts exactly that prefix and leaves offscreen prefetch + upgrades for
        // already-cached textures for the next idle pass.
        let eligible_uploads = if self.manga_should_backoff_uploads() {
            0
        } else if navigation_active {
            self.manga_decoded_mailbox
                .iter()
                .take_while(|decoded| {
                    visible_set.contains(&decoded.index)
                        && !self
                            .manga_texture_cache
                            .contains_for_path(decoded.index, decoded.path.as_path())
                })
                .count()
        } else {
            self.manga_decoded_mailbox.len()
        };
        self.manga_visible_indices_scratch = visible_indices;
        self.manga_visible_set_scratch = visible_set;

        let upload_count = upload_batch_limit.min(eligible_uploads);

        crate::diag::note_stage("cache_evict");
        // Inserts evict on their own and return what they dropped; nothing is released while the
        // cache fits its byte budget.
        let mut evicted_to_mark_unloaded = Vec::new();
        let byte_budget = self.manga_upload_byte_budget(navigation_active);
        let mut uploaded_textures = 0u64;
        let mut processed_items = 0usize;
        let mut queued_upload_bytes = 0usize;
        let mut had_large_upload = false;
        let mut large_mipmapped_uploads_this_pass = 0usize;
        let mut mipmap_only_upgrades_this_pass = 0usize;
        let upload_loop_start = Instant::now();
        let inline_upload_budget =
            Duration::from_secs_f32(self.manga_inline_upload_budget_ms(navigation_active) / 1000.0);

        // Upload decoded images to GPU as textures within strict time + RGBA byte budgets.
        while processed_items < upload_count {
            if uploaded_textures > 0
                && (queued_upload_bytes >= byte_budget
                    || upload_loop_start.elapsed() >= inline_upload_budget)
            {
                break;
            }

            let Some((
                front_idx,
                front_bytes,
                front_media_type,
                front_dims,
                front_matches_list,
                front_is_mipmap_only,
                front_cached_info,
            )) = self.manga_decoded_mailbox.front().map(|front| {
                let matches_list = self
                    .image_list
                    .get(front.index)
                    .is_some_and(|path| path == &front.path);
                let cached_info = self
                    .manga_texture_cache
                    .peek_texture_mipmap_info_for_path(front.index, front.path.as_path());
                let is_mipmap_only = matches_list
                    && cached_info.is_some_and(|(existing_w, existing_h, _, mipmap_deferred)| {
                        mipmap_deferred
                            && !self.manga_texture_upgrade_needed(
                                existing_w,
                                existing_h,
                                front.width,
                                front.height,
                                front.media_type,
                            )
                    });
                (
                    front.index,
                    front.pixel_bytes(),
                    front.media_type,
                    (front.width, front.height),
                    matches_list,
                    is_mipmap_only,
                    cached_info,
                )
            })
            else {
                break;
            };

            // Per-pass caps (only after the first upload): navigating refuses a large payload
            // and stops after a large upload; at rest stop at the RGBA byte budget, after one
            // mipmap-only upgrade, and after one large mipmapped upload (mipmap builds spike
            // wall time).
            if uploaded_textures > 0 {
                if navigation_active
                    && (had_large_upload || front_bytes > Self::MANGA_LARGE_TEXTURE_BYTES)
                {
                    break;
                }
                if !navigation_active
                    && queued_upload_bytes.saturating_add(front_bytes) > byte_budget
                {
                    break;
                }
                if mipmap_only_upgrades_this_pass >= 1 && front_is_mipmap_only {
                    break;
                }
                if !navigation_active
                    && large_mipmapped_uploads_this_pass >= 1
                    && front_bytes > Self::MANGA_LARGE_TEXTURE_BYTES
                    && front_matches_list
                    && self
                        .manga_upload_policy_with_nav(
                            front_idx,
                            front_media_type,
                            front_dims,
                            false,
                        )
                        .mipmap_enabled(front_dims)
                {
                    break;
                }
            }
            let _ = front_cached_info;

            let Some(decoded) = self.manga_decoded_mailbox.pop_front() else {
                break;
            };
            processed_items += 1;

            if !self
                .image_list
                .get(decoded.index)
                .is_some_and(|path| path == &decoded.path)
            {
                if let Some(loader) = self.manga_loader.as_mut() {
                    loader.reset_index_state_for(decoded.index);
                }
                crate::manga_loader::drop_color_image_off_thread(decoded.color_image);
                continue;
            }

            // An index already diagnosed as undrawable: drop the late payload of a request
            // that was queued before the diagnosis instead of uploading it to a tile showing
            // the X card.
            if self.manga_media_is_unloadable(decoded.index) {
                crate::manga_loader::drop_color_image_off_thread(decoded.color_image);
                continue;
            }

            self.perf_metrics
                .record(Metric::MangaDecodeQueueWaitMs, decoded.queue_wait);
            self.perf_metrics
                .record(Metric::MangaDecodeWorkerMs, decoded.decode_time);
            self.perf_metrics
                .record(Metric::MangaDecodeResizeMs, decoded.resize_time);
            self.manga_record_target_side_sample(decoded.requested_side);

            // Keep current texture unless the decoded payload is a meaningful quality or
            // deferred-mipmap upgrade.
            let mut is_mipmap_only_upgrade = false;
            if let Some((existing_w, existing_h, _)) = self
                .manga_texture_cache
                .get_entry_dimensions_for_path(decoded.index, decoded.path.as_path())
            {
                let dim_upgrade = self.manga_texture_upgrade_needed(
                    existing_w,
                    existing_h,
                    decoded.width,
                    decoded.height,
                    decoded.media_type,
                );
                let mipmap_upgrade = !dim_upgrade
                    && self.manga_decoded_fulfills_deferred_mipmap(
                        decoded.index,
                        decoded.path.as_path(),
                        decoded.media_type,
                        (decoded.width, decoded.height),
                        (existing_w, existing_h),
                        navigation_active,
                    );
                if !dim_upgrade && !mipmap_upgrade {
                    // If a video thumbnailer returned a frame smaller than `requested_side`, it
                    // has reached its maximum available thumbnail size for this video: mark it
                    // full-resolution so the UI stops requesting upgrades and stops its spinner.
                    if decoded.media_type == MangaMediaType::Video
                        && decoded.width > 0
                        && decoded.height > 0
                        && decoded.width.max(decoded.height) < decoded.requested_side
                    {
                        self.manga_texture_cache.set_full_resolution_for_path(
                            decoded.index,
                            decoded.path.as_path(),
                            true,
                        );
                    }
                    self.manga_ttv_pending.remove(&decoded.index);
                    crate::manga_loader::drop_color_image_off_thread(decoded.color_image);
                    continue;
                }
                is_mipmap_only_upgrade = mipmap_upgrade;
            }

            let rgba_byte_len = decoded.memory_bytes();

            if let Some(tiles) = decoded.tiles {
                if let Some(reason) = crate::texture_upload::oversized_tiled_payload_reason(
                    &tiles,
                    rgba_byte_len,
                    self.max_texture_side,
                ) {
                    self.manga_record_oversized_upload_skip(
                        decoded.index,
                        decoded.path.as_path(),
                        decoded.width,
                        decoded.height,
                        rgba_byte_len,
                        decoded.media_type,
                        &reason,
                    );
                    continue;
                }

                // Store tiled slots with `gpu: None`; draw_item lazily uploads visible tiles.
                let tile_height = tiles
                    .first()
                    .map(|tile| tile.height)
                    .filter(|&h| h > 0)
                    .unwrap_or(MANGA_TILE_HEIGHT);
                let slots = tiles
                    .into_iter()
                    .map(|tile| MangaTileSlot {
                        y_start: tile.y_start,
                        height: tile.height,
                        source: tile.color_image,
                        gpu: None,
                    })
                    .collect();
                let tiled = TiledMangaTexture { tile_height, slots };

                crate::diag::note_stage("cache_insert");
                let is_full_resolution = decoded.original_width > 0
                    && decoded.original_height > 0
                    && decoded.width >= decoded.original_width
                    && decoded.height >= decoded.original_height;
                let evicted = self.manga_texture_cache.insert_tiled(
                    decoded.index,
                    decoded.path.clone(),
                    tiled,
                    decoded.width,
                    decoded.height,
                    decoded.media_type,
                );
                self.manga_texture_cache.set_full_resolution_for_path(
                    decoded.index,
                    decoded.path.as_path(),
                    is_full_resolution,
                );
                uploaded_textures = uploaded_textures.saturating_add(1);

                if let Some(started_at) = self.manga_ttv_pending.remove(&decoded.index) {
                    self.manga_record_ttv_sample(started_at.elapsed());
                }
                if let Some(loader) = self.manga_loader.as_mut() {
                    loader.note_probe_succeeded(decoded.index);
                }

                evicted_to_mark_unloaded.extend(evicted);
                continue;
            }

            // No pixel data (failed frame extraction or empty placeholder). The decode worker's
            // coordinator already recorded the outcome before enqueueing: an empty non-deferred
            // payload spent one retry attempt and cleared `loaded_levels`; a `deferred` payload
            // (gated probe could not run) spent none and also stays unloaded. Only the gate miss
            // is counted here via `note_probe_blocked` so its backoff aligns with the gate
            // cooldown; counting a genuine decode failure again here would halve the retry
            // budget toward a permanent placeholder.
            let Some(color_image) = decoded.color_image.as_ref() else {
                let settled = self
                    .manga_loader
                    .as_mut()
                    .map(|loader| {
                        if decoded.deferred {
                            loader.note_probe_blocked(decoded.index);
                        }
                        loader.is_retry_settled(
                            decoded.index,
                            decoded.media_type == MangaMediaType::Video,
                        )
                    })
                    .unwrap_or(false);
                // Permanently settled media (images past retry ceiling; videos past retry + revive
                // budget): the file will not resolve by itself, so paint the X and drop every
                // request path for it. Gate-deferred videos never spend retries and stay active.
                if settled {
                    self.manga_mark_media_unloadable(decoded.index);
                    self.manga_texture_cache
                        .clear_mipmap_deferred_for_path(decoded.index, decoded.path.as_path());
                }
                self.manga_ttv_pending.remove(&decoded.index);
                continue;
            };

            // A parked animation owns this tile's placeholder frame: a fresh first-frame
            // thumbnail must not overwrite the resumed frame parked there.
            let placeholder_owned = self
                .manga_anim_resume_by_path
                .get(&decoded.path)
                .copied()
                .unwrap_or(0)
                > 0
                || self
                    .manga_animated_images
                    .get(&decoded.index)
                    .is_some_and(|img| img.current_frame_index() > 0);
            if placeholder_owned {
                if let Some(started_at) = self.manga_ttv_pending.remove(&decoded.index) {
                    self.manga_record_ttv_sample(started_at.elapsed());
                }
                if let Some(loader) = self.manga_loader.as_mut() {
                    loader.note_probe_succeeded(decoded.index);
                }
                continue;
            }

            // Never hand an oversized payload to the GPU: `color_image` would copy it whole and
            // texture creation would fail anyway. Treat it as an upload failure so the tile falls
            // back to the placeholder instead of pinning another full-size RGBA copy.
            if let Some(reason) = crate::texture_upload::oversized_payload_reason(
                (decoded.width, decoded.height),
                rgba_byte_len,
                self.max_texture_side,
            ) {
                self.manga_record_oversized_upload_skip(
                    decoded.index,
                    decoded.path.as_path(),
                    decoded.width,
                    decoded.height,
                    rgba_byte_len,
                    decoded.media_type,
                    &reason,
                );
                continue;
            }

            let policy = self.manga_upload_policy(
                decoded.index,
                decoded.media_type,
                (decoded.width, decoded.height),
            );

            let upload_texture_started = Instant::now();
            crate::diag::note_stage("upload");
            let uploaded = crate::texture_upload::upload(
                ctx,
                &format!("manga_{}", decoded.index),
                None,
                crate::texture_upload::PixelSource::ColorImage(color_image),
                (decoded.width, decoded.height),
                &policy,
            );
            let texture = uploaded.handle;
            let mipmap_deferred = !uploaded.mipmap_enabled
                && !uploaded.used_placeholder
                && policy.mipmap_deferred((decoded.width, decoded.height));
            let upload_ms = upload_texture_started.elapsed();
            self.perf_metrics
                .record(Metric::MangaUploadTextureMs, upload_ms);
            // Forensics: a slow upload is where a decode that slipped the pixel budget shows up.
            if upload_ms.as_millis() >= Self::MANGA_UPLOAD_FORENSICS_MS {
                crate::diag::trace_file("upload", || {
                    format!(
                        "idx={} file={} declared={}x{} decoded={}x{} rgba={}B elapsed={}ms",
                        decoded.index,
                        Self::diag_file_label(&decoded.path),
                        decoded.original_width,
                        decoded.original_height,
                        decoded.width,
                        decoded.height,
                        rgba_byte_len,
                        upload_ms.as_millis()
                    )
                });
            }

            // Insert into cache (LRU-evicts unpinned entries over its byte budget) and record
            // full-resolution state; evicted indices are forgotten from the loader after the pass.
            crate::diag::note_stage("cache_insert");
            let video_thumbnail_capped = decoded.media_type == MangaMediaType::Video
                && decoded.width > 0
                && decoded.height > 0
                && decoded.width.max(decoded.height) < decoded.requested_side;
            let is_full_resolution = video_thumbnail_capped
                || (decoded.original_width > 0
                    && decoded.original_height > 0
                    && decoded.width >= decoded.original_width
                    && decoded.height >= decoded.original_height);
            let evicted = self
                .manga_texture_cache
                .insert_with_type_with_mipmap_deferred(
                    decoded.index,
                    decoded.path.clone(),
                    texture,
                    decoded.width,
                    decoded.height,
                    decoded.media_type,
                    mipmap_deferred,
                );
            self.manga_texture_cache.set_full_resolution_for_path(
                decoded.index,
                decoded.path.as_path(),
                is_full_resolution,
            );
            uploaded_textures = uploaded_textures.saturating_add(1);
            queued_upload_bytes = queued_upload_bytes.saturating_add(rgba_byte_len);
            if rgba_byte_len > Self::MANGA_LARGE_TEXTURE_BYTES {
                had_large_upload = true;
                if uploaded.mipmap_enabled {
                    large_mipmapped_uploads_this_pass =
                        large_mipmapped_uploads_this_pass.saturating_add(1);
                }
            }
            if is_mipmap_only_upgrade {
                mipmap_only_upgrades_this_pass = mipmap_only_upgrades_this_pass.saturating_add(1);
            }

            if let Some(started_at) = self.manga_ttv_pending.remove(&decoded.index) {
                self.manga_record_ttv_sample(started_at.elapsed());
            }
            // The tile now draws: whatever the gate refused before is settled, so it must leave
            // the outstanding-demand set or the parked frame loop keeps waking for it.
            if let Some(loader) = self.manga_loader.as_mut() {
                loader.note_probe_succeeded(decoded.index);
            }

            evicted_to_mark_unloaded.extend(evicted);

            if queued_upload_bytes >= byte_budget
                || upload_loop_start.elapsed() >= inline_upload_budget
            {
                break;
            }
        }
        self.manga_upload_items_last_pass = processed_items;

        if !evicted_to_mark_unloaded.is_empty() {
            if let Some(loader) = self.manga_loader.as_mut() {
                loader.forget_indices(evicted_to_mark_unloaded);
            }
        }

        // Tick the cache's frame counter for LRU tracking
        self.manga_texture_cache.tick();
        self.manga_uploads_last_pass = uploaded_textures as usize;
        self.manga_upload_ms_last_pass = upload_pass_started.elapsed().as_secs_f64() * 1000.0;
        crate::diag::note_stage("upload_done");

        self.perf_metrics
            .record(Metric::MangaUploadPassMs, upload_pass_started.elapsed());
        if uploaded_textures > 0 {
            self.perf_metrics
                .count(Metric::MangaUploadedTextures, uploaded_textures);
        }

        dims_updated
    }
}
