//! Modal thumbnail textures and folder placeholder thumbnail loads.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn cached_file_stamp(&mut self, path: &Path, ttl: Duration) -> Option<FileStamp> {
        if let Some(cached) = self.folder_placeholder_stamp_cache.get(path) {
            if cached.checked_at.elapsed() <= ttl {
                return cached.stamp;
            }
        }

        let stamp = file_stamp_for_path(path);
        self.folder_placeholder_stamp_cache.insert(
            path.to_path_buf(),
            CachedPathStamp {
                stamp,
                checked_at: Instant::now(),
            },
        );

        stamp
    }

    pub(crate) fn try_get_cached_modal_thumbnail_texture(
        &mut self,
        path: &PathBuf,
    ) -> Option<(egui::TextureId, egui::Vec2)> {
        let (texture_id, image_size, cached_stamp) = match self.modal_thumbnail_cache.get(path) {
            Some(cached) => (
                cached.texture.id(),
                egui::vec2(cached.width as f32, cached.height as f32),
                cached.stamp,
            ),
            None => return None,
        };

        let stamp =
            self.cached_file_stamp(path.as_path(), Self::FOLDER_PLACEHOLDER_STAMP_CACHE_TTL)?;
        if cached_stamp == stamp {
            return Some((texture_id, image_size));
        }

        self.modal_thumbnail_cache.remove(path);
        None
    }

    /// Priority for a folder thumbnail: the painted cards own the top band, ordered by the
    /// on-screen top of the card, so the next row the viewport needs is decoded first.
    pub(crate) fn folder_placeholder_thumbnail_priority(screen_y: Option<f32>) -> i32 {
        let y = screen_y.unwrap_or(0.0).clamp(0.0, 60_000.0) as i32;
        PRIORITY_ON_SCREEN_BASE.saturating_add(y)
    }

    /// Ask for one folder thumbnail. `screen_y` is the on-screen top of the card that wants it
    /// (`None` when the caller has no geometry, e.g. a dialog preview).
    pub(crate) fn request_folder_placeholder_thumbnail_load(
        &mut self,
        path: &PathBuf,
        screen_y: Option<f32>,
    ) -> bool {
        if self.try_get_cached_modal_thumbnail_texture(path).is_some() {
            return false;
        }

        // A worker is decoding it already: nothing to re-queue, and an in-flight decode is never
        // retargeted (it is not in the queue any more). A card that is still queued falls
        // through so the paint re-keys it to the top band and refreshes its touch time.
        if self.folder_placeholder_thumbnail_pending.contains(path)
            && !self.folder_placeholder_thumbnail_scheduler.contains(path)
        {
            return true;
        }

        // A file that already failed is only re-read once its stamp changes: a corrupt image
        // must not be decoded again every three seconds while its card stays on screen.
        if self.unloadable_files.contains_key(path) {
            let stamp = self.unloadable_files.get(path).copied().flatten();
            let current = FileStamp::of_path(path.as_path());
            if current.is_none() || current == stamp {
                return false;
            }
            self.unloadable_files.remove(path);
            self.folder_placeholder_thumbnail_failures.remove(path);
        }

        if self
            .folder_placeholder_thumbnail_failures
            .get(path)
            .is_some_and(|failed_at| failed_at.elapsed() < Duration::from_secs(3))
        {
            return false;
        }

        let target_side = self.modal_thumbnail_target_side();
        let downscale_filter = self.config.downscale_filter.to_image_filter();
        let gif_filter = self.config.gif_resize_filter.to_image_filter();
        let priority = Self::folder_placeholder_thumbnail_priority(screen_y);
        let request = FolderPlaceholderThumbnailLoadRequest {
            path: path.clone(),
            max_texture_side: target_side,
            downscale_filter,
            gif_filter,
            metadata_options: self.metadata_options(),
        };

        let is_new = self.folder_placeholder_thumbnail_scheduler.submit(
            path.clone(),
            priority,
            request,
            |existing, new| {
                existing.max_texture_side = new.max_texture_side;
                existing.downscale_filter = new.downscale_filter;
                existing.gif_filter = new.gif_filter;
                existing.metadata_options = new.metadata_options;
            },
        );

        if is_new {
            self.folder_placeholder_thumbnail_pending
                .insert(path.clone());
            self.folder_placeholder_thumbnail_failures.remove(path);
            // A visible card never waits for a stale queue: when the budget is full the furthest
            // pending thumbnails are dropped to make room for this one.
            self.trim_folder_placeholder_thumbnail_queue();
        }

        true
    }

    /// Re-key a thumbnail that is already queued because its card is painted again.
    ///
    /// Separate from `request_...` so a caller with a per-frame load budget (the stash gallery)
    /// can keep an in-flight card at the top of the queue without spending a decode on it.
    pub(crate) fn touch_folder_placeholder_thumbnail(
        &mut self,
        path: &PathBuf,
        screen_y: Option<f32>,
    ) {
        let priority = Self::folder_placeholder_thumbnail_priority(screen_y);
        self.folder_placeholder_thumbnail_scheduler
            .touch(path, priority);
    }

    /// Bound the queued thumbnails to the pending budget, dropping the ones furthest from the
    /// viewport first. They are re-requested when their card is painted again.
    fn trim_folder_placeholder_thumbnail_queue(&mut self) {
        let limit = self.folder_placeholder_thumbnail_pending_soft_limit();
        if self.folder_placeholder_thumbnail_scheduler.len() <= limit {
            return;
        }
        for path in self.folder_placeholder_thumbnail_scheduler.trim_to(limit) {
            self.folder_placeholder_thumbnail_pending.remove(&path);
        }
    }

    /// Demote folder thumbnails that stopped being painted, and drop the ones that have been off
    /// screen long enough to be more than the drop radius away.
    ///
    /// The draw path only requests a card while it paints it, so "not touched recently" is
    /// exactly "not on screen". A demoted card keeps its place at the bottom (it is re-promoted
    /// the moment it is painted again); a dropped one hands its budget to the visible cards.
    pub(crate) fn folder_placeholder_thumbnail_refresh_priority(&mut self) {
        if self.folder_placeholder_thumbnail_scheduler.is_empty() {
            return;
        }

        let now = Instant::now();
        let outcome =
            self.folder_placeholder_thumbnail_scheduler
                .rekey(|_path, priority, touched_at| {
                    let idle = now.saturating_duration_since(touched_at);
                    if idle >= Self::FOLDER_PLACEHOLDER_THUMBNAIL_PENDING_DROP_AFTER {
                        return None;
                    }
                    if idle >= Self::FOLDER_PLACEHOLDER_THUMBNAIL_VISIBLE_TTL {
                        return Some(
                            PRIORITY_OFF_SCREEN_BASE
                                .saturating_add(idle.as_millis().min(i32::MAX as u128) as i32),
                        );
                    }
                    Some(priority)
                });

        for path in outcome.dropped {
            self.folder_placeholder_thumbnail_pending.remove(&path);
        }
    }

    /// A worker finished `path`: drop the pending mark unless the card was re-requested while the
    /// decode was in flight, in which case the queue owns a fresh entry.
    fn release_folder_placeholder_thumbnail_pending(&mut self, path: &PathBuf) {
        if !self.folder_placeholder_thumbnail_scheduler.contains(path) {
            self.folder_placeholder_thumbnail_pending.remove(path);
        }
    }

    pub(crate) fn poll_pending_folder_placeholder_preview_scans(&mut self, ctx: &egui::Context) {
        let max_scan_results_per_frame = if self.folder_placeholder_heavy_work_deferred() {
            8
        } else {
            48
        };

        let mut applied = 0usize;
        while applied < max_scan_results_per_frame {
            let result = match self.folder_placeholder_preview_scan_result_rx.try_recv() {
                Ok(result) => result,
                Err(_) => break,
            };

            match result {
                FolderPlaceholderPreviewScanResult::Ready {
                    directory,
                    stamp,
                    media_paths,
                } => {
                    self.folder_placeholder_preview_scan_pending
                        .remove(&directory);
                    self.folder_placeholder_stamp_cache.insert(
                        directory.clone(),
                        CachedPathStamp {
                            stamp,
                            checked_at: Instant::now(),
                        },
                    );
                    self.folder_placeholder_thumbnail_cache.insert(
                        directory,
                        FolderPlaceholderThumbnailSelection {
                            stamp,
                            media_paths,
                            loading: false,
                        },
                    );
                }
            }

            applied = applied.saturating_add(1);
        }

        if applied > 0 {
            ctx.request_repaint();
        } else if !self.folder_placeholder_preview_scan_pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(66));
        }
    }

    pub(crate) fn folder_placeholder_upload_frame_budget_tight(&self) -> bool {
        self.fps_last_dt_s.is_finite()
            && self.fps_last_dt_s > 0.0
            && self.fps_last_dt_s * 1000.0 >= 18.0
    }

    pub(crate) fn folder_placeholder_thumbnail_upload_limit(&self) -> usize {
        if self.folder_placeholder_heavy_work_deferred()
            || self.folder_placeholder_upload_frame_budget_tight()
        {
            1
        } else {
            Self::FOLDER_PLACEHOLDER_THUMBNAIL_UPLOADS_PER_FRAME
        }
    }

    pub(crate) fn folder_placeholder_upload_policy(
        &self,
        media_kind: FolderPlaceholderThumbnailMediaKind,
    ) -> crate::texture_upload::UploadPolicy {
        let mut inputs = base_upload_policy_inputs(self);
        // Both placeholder vetoes collapse into one flag: assembly is deferred while the
        // preview scan or the frame budget is busy.
        inputs.frame_budget_tight = self.folder_placeholder_upload_frame_budget_tight()
            || self.folder_placeholder_heavy_work_deferred();
        inputs.policy(manga_placeholder_kind(media_kind))
    }

    pub(crate) fn poll_pending_folder_placeholder_thumbnail_loads(&mut self, ctx: &egui::Context) {
        // Screen priority heartbeat: cards that stopped being painted are demoted (or dropped)
        // before their decodes can compete with the ones the viewport shows now.
        self.folder_placeholder_thumbnail_refresh_priority();

        let max_thumbnail_results_per_frame = self.folder_placeholder_thumbnail_upload_limit();
        let mut uploaded_any = false;
        let mut processed = 0usize;

        while processed < max_thumbnail_results_per_frame {
            let result = match self.folder_placeholder_thumbnail_result_rx.try_recv() {
                Ok(result) => result,
                Err(_) => break,
            };

            processed = processed.saturating_add(1);

            match result {
                FolderPlaceholderThumbnailLoadResult::Ready(decoded) => {
                    self.release_folder_placeholder_thumbnail_pending(&decoded.path);

                    let Some(current_stamp) = file_stamp_for_path(decoded.path.as_path()) else {
                        self.modal_thumbnail_cache.remove(&decoded.path);
                        self.folder_placeholder_thumbnail_failures
                            .insert(decoded.path, Instant::now());
                        continue;
                    };
                    if current_stamp != decoded.stamp {
                        self.modal_thumbnail_cache.remove(&decoded.path);
                        continue;
                    }

                    let texture = crate::texture_upload::upload(
                        ctx,
                        &format!(
                            "folder-placeholder-thumbnail:{}",
                            crate::cache_key::key(
                                decoded.path.as_path(),
                                crate::cache_key::KeyScope::TextureSide(
                                    self.modal_thumbnail_target_side()
                                )
                            )
                            .unwrap_or_default()
                        ),
                        None,
                        crate::texture_upload::PixelSource::ColorImage(&decoded.color_image),
                        (decoded.width, decoded.height),
                        &self.folder_placeholder_upload_policy(decoded.media_kind),
                    )
                    .handle;

                    self.folder_placeholder_thumbnail_failures
                        .remove(&decoded.path);
                    self.folder_placeholder_stamp_cache.insert(
                        decoded.path.clone(),
                        CachedPathStamp {
                            stamp: Some(decoded.stamp),
                            checked_at: Instant::now(),
                        },
                    );
                    self.modal_thumbnail_cache.insert(
                        decoded.path,
                        ModalThumbnailTexture {
                            texture,
                            width: decoded.width,
                            height: decoded.height,
                            stamp: decoded.stamp,
                        },
                    );
                    uploaded_any = true;
                }
                FolderPlaceholderThumbnailLoadResult::Failed { path } => {
                    self.release_folder_placeholder_thumbnail_pending(&path);
                    // The worker reports failure only when the decode produced no thumbnail,
                    // so this file is undrawable: paint the X and stop queueing decodes for
                    // it until its stamp changes.
                    let stamp = FileStamp::of_path(path.as_path());
                    self.unloadable_files.insert(path.clone(), stamp);
                    self.folder_placeholder_thumbnail_failures
                        .insert(path, Instant::now());
                }
            }
        }

        if uploaded_any {
            ctx.request_repaint();
        } else if !self.folder_placeholder_thumbnail_pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(66));
        }
    }

    pub(crate) fn ensure_modal_thumbnail_texture(
        &mut self,
        ctx: &egui::Context,
        path: &PathBuf,
    ) -> Option<(egui::TextureId, egui::Vec2)> {
        if let Some(texture) = self.try_get_cached_modal_thumbnail_texture(path) {
            return Some(texture);
        }
        // A failed decode is remembered, so a dialog reopened on a corrupt file paints the X
        // instead of decoding the same bytes again on every frame.
        if self.modal_thumbnail_is_unloadable(path.as_path()) {
            return None;
        }

        let stamp = file_stamp_for_path(path.as_path())?;

        let target_side = self.modal_thumbnail_target_side();
        let media_type = get_media_type(path)?;
        let animated_by_ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "gif" | "webp"))
            .unwrap_or(false);

        let (color_image, pixels, width, height, policy) = match media_type {
            MediaType::Image => {
                let cached = match load_solo_probe_image_with_options(
                    path,
                    target_side,
                    self.config.downscale_filter.to_image_filter(),
                    self.config.gif_resize_filter.to_image_filter(),
                    &self.metadata_options(),
                    // Dialog thumbnail: a preview-grade decode.
                    true,
                ) {
                    Some(cached) => cached,
                    None => {
                        self.unloadable_files.insert(path.clone(), Some(stamp));
                        return None;
                    }
                };
                let animated = cached.first_frame.delay_ms > 0
                    || cached.stream_kind.is_some()
                    || animated_by_ext;
                let kind = if animated {
                    crate::texture_upload::UploadKind::AnimatedFrame
                } else {
                    crate::texture_upload::UploadKind::StaticThumbnail
                };
                let policy = base_upload_policy_inputs(self).policy(kind);
                (
                    cached.first_frame.color_image,
                    cached.first_frame.pixels,
                    cached.first_frame.width,
                    cached.first_frame.height,
                    policy,
                )
            }
            MediaType::Video => {
                let cached = match extract_video_first_frame_thumbnail(path, target_side) {
                    Some(cached) => cached,
                    None => {
                        self.unloadable_files.insert(path.clone(), Some(stamp));
                        return None;
                    }
                };
                let mut inputs = base_upload_policy_inputs(self);
                inputs.display_min_side = self.solo_current_display_min_side();
                let policy = inputs.policy(crate::texture_upload::UploadKind::VideoThumbnail);
                (
                    cached.color_image,
                    cached.pixels,
                    cached.width,
                    cached.height,
                    policy,
                )
            }
        };

        let source = match color_image.as_ref() {
            Some(img) => crate::texture_upload::PixelSource::ColorImage(img),
            None => crate::texture_upload::PixelSource::Rgba(&pixels),
        };
        let texture = crate::texture_upload::upload(
            ctx,
            &format!(
                "modal-thumbnail:{}",
                crate::cache_key::key(path, crate::cache_key::KeyScope::TextureSide(target_side))
                    .unwrap_or_default()
            ),
            None,
            source,
            (width, height),
            &policy,
        )
        .handle;

        self.modal_thumbnail_cache.insert(
            path.clone(),
            ModalThumbnailTexture {
                texture,
                width,
                height,
                stamp,
            },
        );

        self.modal_thumbnail_cache.get(path).map(|cached| {
            (
                cached.texture.id(),
                egui::vec2(cached.width as f32, cached.height as f32),
            )
        })
    }

    pub(crate) fn modal_thumbnail_target_side(&self) -> u32 {
        LOD_SIDE_BUCKETS
            .iter()
            .copied()
            .find(|&side| side >= 192)
            .unwrap_or(192)
    }
}
