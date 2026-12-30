//! Modal/folder/stash thumbnail textures (`modal_thumbnail_cache` is shared). Dialog cards decode
//! synchronously in `ensure_modal_thumbnail_texture`; folder/stash thumbnails use a prioritised
//! `WorkQueue` + workers drained in `poll_pending_folder_placeholder_thumbnail_loads`.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// TTL cache (`FOLDER_PLACEHOLDER_STAMP_CACHE_TTL` = 2 s) for `FileStamp` lookups while
    /// painting; expired entries re-stat (stamp None = missing/unreadable).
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

    /// `PRIORITY_ON_SCREEN_BASE` (-100_000) + clamp(screen_y, 0..60_000); lower = served first, None -> 0.
    pub(crate) fn folder_placeholder_thumbnail_priority(screen_y: Option<f32>) -> i32 {
        let y = screen_y.unwrap_or(0.0).clamp(0.0, 60_000.0) as i32;
        PRIORITY_ON_SCREEN_BASE.saturating_add(y)
    }

    /// Asks for one folder thumbnail (`screen_y` = card top, None without geometry). True if
    /// queued/in flight, false if cached/suppressed (unloadable pin or 3 s backoff).
    pub(crate) fn request_folder_placeholder_thumbnail_load(
        &mut self,
        path: &PathBuf,
        screen_y: Option<f32>,
    ) -> bool {
        if self.try_get_cached_modal_thumbnail_texture(path).is_some() {
            return false;
        }

        // Worker already decoding (`pending` set, not in queue): don't re-queue; queued cards fall through to submit.
        if self.folder_placeholder_thumbnail_pending.contains(path)
            && !self.folder_placeholder_thumbnail_scheduler.contains(path)
        {
            return true;
        }

        // Pinned unloadable: retry only once the stamp changes (missing stamp -> stay false); clear marks to re-queue.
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
            // Visible card jumps the queue: trim below drops least-urgent queued entries (new entries only).
            self.trim_folder_placeholder_thumbnail_queue();
        }

        true
    }

    /// Re-keys + re-touches a queued entry without new work (`touch` false if absent/in flight); keeps painted tiles placed.
    pub(crate) fn touch_folder_placeholder_thumbnail(
        &mut self,
        path: &PathBuf,
        screen_y: Option<f32>,
    ) {
        let priority = Self::folder_placeholder_thumbnail_priority(screen_y);
        self.folder_placeholder_thumbnail_scheduler
            .touch(path, priority);
    }

    /// Trims queued entries to `folder_placeholder_thumbnail_pending_soft_limit()` (48, 24 during
    /// heavy work) via `WorkQueue::trim_to` (least-urgent: highest numeric priority, newest seq first).
    fn trim_folder_placeholder_thumbnail_queue(&mut self) {
        let limit = self.folder_placeholder_thumbnail_pending_soft_limit();
        if self.folder_placeholder_thumbnail_scheduler.len() <= limit {
            return;
        }
        for path in self.folder_placeholder_thumbnail_scheduler.trim_to(limit) {
            self.folder_placeholder_thumbnail_pending.remove(&path);
        }
    }

    /// Priority pass per poll: idle >= VISIBLE_TTL (200 ms; `submit`/`touch` refresh touched_at,
    /// `rekey` does not) demotes to OFF_SCREEN_BASE + idle_ms; idle >= 1500 ms drops (None).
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

    /// Clears pending after a worker result unless the queue already holds a fresh entry (old mark
    /// can be pruned mid-decode and a repaint re-submits; the new entry owns the mark).
    fn release_folder_placeholder_thumbnail_pending(&mut self, path: &PathBuf) {
        if !self.folder_placeholder_thumbnail_scheduler.contains(path) {
            self.folder_placeholder_thumbnail_pending.remove(path);
        }
    }

    /// Drains up to 48 (8 when heavy work deferred) folder-scan results per frame; repaints now or wakes in 66 ms.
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

    /// True when `fps_last_dt_s` >= 18 ms (~55 FPS); 0.0 after the idle reset means not tight.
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

    /// Policy for one placeholder kind: `base_upload_policy_inputs` (filters/mipmap masters);
    /// `display_min_side`/`navigation_active` stay neutral.
    pub(crate) fn folder_placeholder_upload_policy(
        &self,
        media_kind: FolderPlaceholderThumbnailMediaKind,
    ) -> crate::texture_upload::UploadPolicy {
        let mut inputs = base_upload_policy_inputs(self);
        // Fold the >= 18 ms frame budget and active manga/masonry navigation into frame_budget_tight:
        // per UploadKind rules this blocks mipmap assembly for static/video placeholders only.
        inputs.frame_budget_tight = self.folder_placeholder_upload_frame_budget_tight()
            || self.folder_placeholder_heavy_work_deferred();
        inputs.policy(manga_placeholder_kind(media_kind))
    }

    /// Per-frame drain: refresh priority, process up to `upload_limit()` results (Ready matching
    /// stamp -> upload + caches; missing/changed stamp -> drop cache; Failed -> pin + backoff).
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
                        // Vanished/unreadable since decode: drop cached texture + apply 3 s backoff.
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
                    // Failed = no thumbnail producible (missing stamp/media type/decode error): pin unloadable until stamp changes.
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

    /// Synchronous UI-thread modal thumbnail: stamp-validated cache -> unloadable pin -> preview
    /// image/video decode -> upload -> cache. Decode failure pins `unloadable_files`; missing stamp/type returns None.
    pub(crate) fn ensure_modal_thumbnail_texture(
        &mut self,
        ctx: &egui::Context,
        path: &PathBuf,
    ) -> Option<(egui::TextureId, egui::Vec2)> {
        if let Some(texture) = self.try_get_cached_modal_thumbnail_texture(path) {
            return Some(texture);
        }
        // A failed decode is remembered: a reopened dialog paints the X instead of decoding every frame.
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
                    // Preview-grade decode: `true` prefers embedded RAW thumbnail / codec-scaled decode over demosaic.
                    true,
                ) {
                    Some(cached) => cached,
                    None => {
                        self.unloadable_files.insert(path.clone(), Some(stamp));
                        return None;
                    }
                };
                // GIF/WebP count as animated even without delay/stream metadata; AnimatedFrame picks animated filter.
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

    /// First `LOD_SIDE_BUCKETS` entry >= 192 (currently 192); part of cache keys/upload names.
    pub(crate) fn modal_thumbnail_target_side(&self) -> u32 {
        LOD_SIDE_BUCKETS
            .iter()
            .copied()
            .find(|&side| side >= 192)
            .unwrap_or(192)
    }
}
