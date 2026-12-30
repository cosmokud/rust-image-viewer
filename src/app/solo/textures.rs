//! Solo texture/decoded-image caches, dim memo, known-dimension lookups, decoded-cache loads,
//! and the animation handoff/upgrade lifecycle.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Drop the live image texture handle and reset upload tracking (`texture_frame =
    /// usize::MAX` means no frame is uploaded for the current image).
    pub(crate) fn clear_current_image_texture_upload(&mut self) {
        if let Some(texture) = self.texture.take() {
            drop(texture);
        }
        self.image_texture_dims = None;
        self.image_texture_mipmap_enabled = false;
        self.texture_frame = usize::MAX;
    }

    /// Texture-cache lookup with LRU touch: Some((handle, dims, mipmap_enabled)), or None after
    /// evicting the entry when the file stamp is missing or changed.
    pub(crate) fn cached_solo_image_texture_entry(
        &mut self,
        path: &PathBuf,
        key: &str,
    ) -> Option<(egui::TextureHandle, (u32, u32), bool)> {
        let Some(current_stamp) = file_stamp_for_path(path) else {
            self.remove_solo_image_texture_cache_entry(key);
            return None;
        };

        let Some(entry) = self.solo_image_texture_cache.get(key) else {
            return None;
        };
        if entry.stamp != current_stamp {
            self.remove_solo_image_texture_cache_entry(key);
            return None;
        }

        let texture = entry.texture.clone();
        let dims = (entry.width, entry.height);
        let mipmap_enabled = entry.mipmap_enabled;
        self.touch_solo_image_texture_cache_entry(key);

        Some((texture, dims, mipmap_enabled))
    }

    /// [`Self::cached_solo_image_texture_entry`] validated against `frame`: rejects + evicts when
    /// the handle's pixel size no longer matches the recorded dims, or the dims differ from the
    /// frame's.
    pub(crate) fn cached_solo_image_texture_entry_for_frame(
        &mut self,
        path: &PathBuf,
        key: &str,
        frame: &ImageFrame,
    ) -> Option<(egui::TextureHandle, (u32, u32), bool)> {
        let (texture, dims, mipmap_enabled) = self.cached_solo_image_texture_entry(path, key)?;
        let expected_size = [dims.0 as usize, dims.1 as usize];
        if texture.size() != expected_size {
            // A handle was mutated in place after the entry recorded its size (for example a
            // cross-file upload into a retained placeholder): the cached pixels no longer
            // match the entry's dimensions, so the entry cannot be trusted.
            self.remove_solo_image_texture_cache_entry(key);
            return None;
        }
        if !Self::solo_texture_dims_match_frame(Some(dims), frame) {
            self.remove_solo_image_texture_cache_entry(key);
            return None;
        }

        Some((texture, dims, mipmap_enabled))
    }

    /// Whether an image upload must allocate a fresh texture instead of mutating `self.texture`
    /// in place: the handle is still the retained placeholder, no valid frame has been uploaded
    /// yet (`texture_frame == usize::MAX`), or the handle is shared with a
    /// `solo_image_texture_cache` entry whose recorded dimensions/mipmap state would go stale.
    pub(crate) fn solo_image_texture_upload_needs_fresh_handle(&self) -> bool {
        self.retained_media_placeholder_visible
            || self.texture_frame == usize::MAX
            || self.texture.as_ref().is_some_and(|texture| {
                self.solo_image_texture_cache
                    .values()
                    .any(|entry| entry.texture.id() == texture.id())
            })
    }

    /// Upload a cached neighbour decode into the solo texture cache. Skipped for streamed
    /// animations, empty frames, existing valid entries, and missing/changed file stamps. Uses the
    /// StaticImage upload policy with the expected display min side, named `solo-image-preload:{key}`.
    pub(crate) fn preload_solo_image_texture(
        &mut self,
        ctx: &egui::Context,
        path: &PathBuf,
        max_texture_side: u32,
        cached: &CachedDecodedImage,
    ) {
        if cached.stream_kind.is_some() {
            return;
        }

        let key = crate::cache_key::key(
            path,
            crate::cache_key::KeyScope::TextureSide(max_texture_side),
        )
        .unwrap_or_default();
        let frame = &cached.first_frame;
        if frame.width == 0 || frame.height == 0 || frame.pixels.is_empty() {
            return;
        }
        if self
            .cached_solo_image_texture_entry_for_frame(path, &key, frame)
            .is_some()
        {
            return;
        }

        let Some(stamp) = file_stamp_for_path(path) else {
            return;
        };
        if stamp != cached.stamp {
            return;
        }

        let display_size = self.solo_expected_display_size_for_path(path, MediaType::Image, false);
        let display_min_side = display_size.x.min(display_size.y).max(1.0);
        let mut inputs = base_upload_policy_inputs(self);
        inputs.display_min_side = display_min_side;
        let policy = inputs.policy(crate::texture_upload::UploadKind::StaticImage);
        let (texture, (w, h)) = crate::texture_upload::upload_frame_with_limit(
            ctx,
            &format!("solo-image-preload:{key}"),
            None,
            frame.color_image.as_ref(),
            &frame.pixels,
            (frame.width, frame.height),
            max_texture_side,
            self.config.downscale_filter.to_image_filter(),
            &policy,
        );
        if texture.used_placeholder {
            // Defensive only: under egui 0.37 `used_placeholder` never becomes true on the
            // create path (`TextureId::default()` is the font atlas, not a returned handle), so
            // this guard currently cannot fire.
            return;
        }

        self.insert_solo_image_texture_cache_entry(
            key,
            CachedSoloImageTexture {
                stamp,
                texture: texture.handle,
                width: w,
                height: h,
                mipmap_enabled: texture.mipmap_enabled,
            },
        );
    }

    /// Load the current solo image from the decoded cache keyed `TextureSide(max_texture_side)`.
    /// GIF paths always miss (invalidate + drop the texture entry + count a miss). Missing entry,
    /// missing file or changed stamp -> miss (invalidate decoded entry; drop texture entry when
    /// the stamp changed/missing file). On a hit: installs a single-frame `LoadedImage`; reuses a
    /// valid cached texture when present, else for a streamed animation with a parked resume
    /// frame > 0 holds the retained placeholder, else drops the texture and counts a texture-cache
    /// miss. Non-preserved loads consume the deferred view reset and mark the layout for apply;
    /// streamed animations start their stream (skip 1) with the resume frame pending and set the
    /// seekbar total. Returns true on a hit.
    pub(crate) fn try_load_image_from_decoded_cache(
        &mut self,
        path: &PathBuf,
        max_texture_side: u32,
        gif_filter: FilterType,
        preserve_view_on_complete: bool,
    ) -> bool {
        let key = crate::cache_key::key(
            path,
            crate::cache_key::KeyScope::TextureSide(max_texture_side),
        )
        .unwrap_or_default();

        // Animated GIFs cannot be reconstructed from a single cached frame.
        // If we restore them from this cache they appear as static images.
        let path_is_gif = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("gif"))
            .unwrap_or(false);
        if path_is_gif {
            self.decoded_image_cache.invalidate(&key);
            self.remove_solo_image_texture_cache_entry(&key);
            self.perf_metrics.count(Metric::DecodedImageCacheMiss, 1);
            return false;
        }

        let Some(cached) = self.decoded_image_cache.get(&key) else {
            self.perf_metrics.count(Metric::DecodedImageCacheMiss, 1);
            return false;
        };

        let Some(current_stamp) = file_stamp_for_path(path) else {
            self.remove_solo_image_texture_cache_entry(&key);
            self.perf_metrics.count(Metric::DecodedImageCacheMiss, 1);
            return false;
        };

        if cached.stamp != current_stamp {
            self.decoded_image_cache.invalidate(&key);
            self.remove_solo_image_texture_cache_entry(&key);
            self.perf_metrics.count(Metric::DecodedImageCacheMiss, 1);
            return false;
        }

        self.perf_metrics.count(Metric::DecodedImageCacheHit, 1);

        if !preserve_view_on_complete {
            self.consume_deferred_media_view_reset();
        }
        self.clear_retained_solo_video_for_image_swap();
        let cached_texture = if cached.stream_kind.is_some() {
            None
        } else {
            self.cached_solo_image_texture_entry_for_frame(path, &key, &cached.first_frame)
        };

        self.image = Some(LoadedImage::from_single_frame(
            path.clone(),
            cached.first_frame.clone(),
            cached.original_width,
            cached.original_height,
        ));
        // A parked resume frame holds on the retained strip placeholder instead of
        // flashing frame 0 while the restarted stream catches up.
        let resume_pending_candidate = if cached.stream_kind.is_some() {
            self.manga_anim_resume_by_path
                .get(path)
                .copied()
                .filter(|frame| *frame > 0)
        } else {
            None
        };
        if let Some((texture, dims, mipmap_enabled)) = cached_texture {
            self.retained_media_placeholder_visible = false;
            self.texture = Some(texture);
            self.image_texture_dims = Some(dims);
            self.image_texture_mipmap_enabled = mipmap_enabled;
            self.texture_frame = 0;
            self.perf_metrics.count(Metric::SoloImageTextureCacheHit, 1);
        } else if resume_pending_candidate.is_some() {
            self.retained_media_placeholder_visible = true;
            self.texture_frame = usize::MAX;
        } else {
            self.retained_media_placeholder_visible = false;
            self.clear_current_image_texture_upload();
            if cached.stream_kind.is_none() {
                self.perf_metrics
                    .count(Metric::SoloImageTextureCacheMiss, 1);
            }
        }
        self.image_changed =
            Self::solo_image_load_completion_should_apply_layout(preserve_view_on_complete);
        if !preserve_view_on_complete {
            self.pending_media_layout = false;
        }
        self.error_message = None;

        if cached.stream_kind.is_some() {
            if let Some(rx) = LoadedImage::start_streaming_animation_with_options(
                path,
                Some(max_texture_side),
                gif_filter,
                &self.metadata_options(),
                1,
            ) {
                self.anim_stream_rx = Some(rx);
                self.anim_stream_path = Some(path.clone());
                self.anim_stream_done = false;
                self.anim_resume_pending = resume_pending_candidate;
                self.anim_seekbar_total_frames =
                    Some(self.image.as_ref().map(|i| i.frame_count()).unwrap_or(1));
            }
        }

        true
    }

    /// Install a strip animation captured for Solo entry: its decoded frames and live
    /// stream move over untouched, so playback continues at the parked frame with no
    /// re-decode pause — the animated-image counterpart of the video player handoff.
    /// A Solo-resolution upgrade stream starts in the background when the transferred
    /// frames are below Solo target size and swaps in once it covers the playhead.
    pub(crate) fn try_install_solo_anim_handoff(
        &mut self,
        path: &PathBuf,
        max_texture_side: u32,
        preserve_view_on_complete: bool,
    ) -> bool {
        let Some(stash) = self.pending_solo_anim_handoff.take() else {
            return false;
        };
        if stash.img.path != *path {
            return false;
        }
        if !preserve_view_on_complete {
            self.consume_deferred_media_view_reset();
        }
        self.clear_retained_solo_video_for_image_swap();
        self.image = Some(stash.img);
        self.retained_media_placeholder_visible = false;
        self.clear_current_image_texture_upload();
        self.image_changed =
            Self::solo_image_load_completion_should_apply_layout(preserve_view_on_complete);
        if !preserve_view_on_complete {
            self.pending_media_layout = false;
        }
        self.error_message = None;
        self.anim_stream_rx = stash.rx;
        self.anim_stream_path = Some(path.clone());
        self.anim_stream_done = stash.done;
        self.anim_resume_pending = None;
        self.anim_seekbar_total_frames =
            Some(self.image.as_ref().map(|i| i.frame_count()).unwrap_or(1));
        self.start_anim_upgrade_if_needed(path, max_texture_side);
        true
    }

    /// Start a solo-resolution upgrade stream when the transferred first frame is below
    /// `LoadedImage::target_dimensions(display, Some(max_texture_side))`: resets upgrade state and
    /// opens a skip-0 stream (`anim_upgrade_rx`); the drain in the autosize path swaps the whole
    /// frame vec in once it covers the playhead.
    fn start_anim_upgrade_if_needed(&mut self, path: &PathBuf, max_texture_side: u32) {
        self.anim_upgrade_rx = None;
        self.anim_upgrade_frames.clear();
        self.anim_upgrade_ended = false;
        let Some(img) = self.image.as_ref() else {
            return;
        };
        let Some(frame) = img.frames.first() else {
            return;
        };
        let (display_w, display_h) = img.display_dimensions();
        let (target_w, target_h) =
            LoadedImage::target_dimensions(display_w, display_h, Some(max_texture_side));
        if frame.width >= target_w && frame.height >= target_h {
            return;
        }
        let gif_filter = self.config.gif_resize_filter.to_image_filter();
        if let Some(rx) = LoadedImage::start_streaming_animation_with_options(
            path,
            Some(max_texture_side),
            gif_filter,
            &self.metadata_options(),
            0,
        ) {
            self.anim_upgrade_rx = Some(rx);
        }
    }

    /// Decoded cache entry exists for `(path, TextureSide(max_texture_side))` and its stamp matches
    /// the file's current stamp; a missing file or changed stamp invalidates the decoded entry and
    /// drops the texture-cache entry.
    pub(crate) fn has_valid_decoded_image_cache_entry(
        &mut self,
        path: &PathBuf,
        max_texture_side: u32,
    ) -> bool {
        let key = crate::cache_key::key(
            path,
            crate::cache_key::KeyScope::TextureSide(max_texture_side),
        )
        .unwrap_or_default();
        let Some(cached) = self.decoded_image_cache.get(&key) else {
            return false;
        };

        let Some(current_stamp) = file_stamp_for_path(path) else {
            self.decoded_image_cache.invalidate(&key);
            self.remove_solo_image_texture_cache_entry(&key);
            return false;
        };

        if cached.stamp != current_stamp {
            self.decoded_image_cache.invalidate(&key);
            self.remove_solo_image_texture_cache_entry(&key);
            return false;
        }

        true
    }

    /// Store the image's current (first) frame in the decoded cache keyed
    /// `TextureSide(max_texture_side)`. Requires a file stamp; skips frames above
    /// `DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES` (256 MiB) and non-streamed animations (windowed
    /// GIFs would freeze to one frame).
    pub(crate) fn cache_loaded_image_first_frame(
        &mut self,
        path: &PathBuf,
        max_texture_side: u32,
        image: &LoadedImage,
        stream_kind: Option<crate::image_loader::AnimationFormat>,
    ) {
        let Some(stamp) = file_stamp_for_path(path) else {
            return;
        };

        // Keep single-frame cache entries for static images and streamed animations (the
        // stream restarts on a cache hit). Non-streamed animations (windowed GIFs) hold
        // their frames in the live image, so a first-frame cache entry would freeze them.
        if image.is_animated() && stream_kind.is_none() {
            return;
        }

        let frame = image.current_frame_data();

        if frame.memory_bytes() > DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES {
            return;
        }

        self.decoded_image_cache.insert(
            crate::cache_key::key(
                path,
                crate::cache_key::KeyScope::TextureSide(max_texture_side),
            )
            .unwrap_or_default(),
            Arc::new(CachedDecodedImage {
                stamp,
                first_frame: frame.clone(),
                original_width: image.original_width,
                original_height: image.original_height,
                stream_kind,
            }),
        );
    }

    /// Dims memo lookup keyed `(path, metadata options mask)`.
    pub(crate) fn solo_dim_memo_get(&self, path: &Path, options_mask: u16) -> Option<(u32, u32)> {
        self.solo_dim_memo
            .borrow()
            .get(&(path.to_path_buf(), options_mask))
            .copied()
    }

    /// Dims memo insert keyed `(path, metadata options mask)`; zero dims are rejected.
    pub(crate) fn solo_dim_memo_store(&self, path: &Path, options_mask: u16, dims: (u32, u32)) {
        if dims.0 == 0 || dims.1 == 0 {
            return;
        }
        self.solo_dim_memo
            .borrow_mut()
            .insert((path.to_path_buf(), options_mask), dims);
    }

    /// Clear the dims memo and the in-flight `solo_dim_pending` stamp map.
    pub(crate) fn clear_solo_dim_memo(&mut self) {
        self.solo_dim_memo.borrow_mut().clear();
        self.solo_dim_pending.borrow_mut().clear();
    }

    /// Asks the background probe worker for header dimensions (appended to any queued batch),
    /// rate-limited to one pending request per `(path, mask)` per second so a batch replaced
    /// before it ran cannot pin the path forever.
    pub(crate) fn request_async_solo_dim_probe(&self, path: &Path, options_mask: u16) {
        const RETRY_AFTER: Duration = Duration::from_secs(1);
        let key = (path.to_path_buf(), options_mask);
        {
            let pending = self.solo_dim_pending.borrow();
            if pending
                .get(&key)
                .is_some_and(|submitted| submitted.elapsed() < RETRY_AFTER)
            {
                return;
            }
        }
        self.solo_dim_pending
            .borrow_mut()
            .insert(key, Instant::now());
        self.solo_probe_coordinator
            .append_batch(vec![SoloProbeRequest::Dims {
                path: path.to_path_buf(),
                metadata_options: self.metadata_options(),
            }]);
    }

    /// Dimensions available without probing the image file: the loaded image's display dims (if
    /// it is the same path), the dims memo, then the metadata cache. `None` means "not known yet".
    pub(crate) fn solo_known_media_dimensions_cached(
        &self,
        path: &PathBuf,
        media_type: MediaType,
    ) -> Option<(u32, u32)> {
        let opts = self.metadata_options();
        let options_mask = opts.options_mask();

        if media_type == MediaType::Image {
            if let Some(image) = self.image.as_ref() {
                if image.path == *path {
                    let dims = image.display_dimensions();
                    self.solo_dim_memo_store(path, options_mask, dims);
                    return (dims.0 > 0 && dims.1 > 0).then_some(dims);
                }
            }
        }
        if let Some(dims) = self.solo_dim_memo_get(path, options_mask) {
            return Some(dims);
        }

        let kind = match media_type {
            MediaType::Image => CachedMediaKind::Image,
            MediaType::Video => CachedMediaKind::Video,
        };
        let cached = lookup_cached_dimensions_with_options(path, kind, &opts)?;
        if media_type == MediaType::Image {
            self.solo_dim_memo_store(path, options_mask, cached);
        }
        Some(cached)
    }

    /// Dimensions with optional synchronous header probe. RAM-only hit returns; non-image misses
    /// return cached (possibly None). An image miss with `allow_sync_image_probe == false` queues
    /// `request_async_solo_dim_probe` and returns None; with `true` it probes the header, stores a
    /// `CachedProbedDims` record (identity + raw/crop/orientation fields) in the metadata cache and
    /// memos the display dims.
    pub(crate) fn solo_known_media_dimensions(
        &self,
        path: &PathBuf,
        media_type: MediaType,
        allow_sync_image_probe: bool,
    ) -> Option<(u32, u32)> {
        let cached = self.solo_known_media_dimensions_cached(path, media_type);
        if cached.is_some() || media_type != MediaType::Image {
            return cached;
        }

        if !allow_sync_image_probe {
            // Frame/LOD/preload path: the UI thread must not open the file. Ask the probe
            // worker and let the caller fall back to what is already on screen.
            self.request_async_solo_dim_probe(path, self.metadata_options().options_mask());
            return None;
        }

        let opts = self.metadata_options();
        let probed = crate::image_loader::probe_image_dim_info(path, &opts)?;
        let (file_size, modified_nanos) = crate::cache_key::file_identity(path).unwrap_or((0, 0));
        store_probed_dimensions(
            path,
            CachedProbedDims {
                raw_width: probed.raw_width,
                raw_height: probed.raw_height,
                exif_orientation: probed.exif_orientation,
                xmp_orientation: probed.xmp_orientation,
                crop_width: probed.crop_width,
                crop_height: probed.crop_height,
                probed_flags: probed.probed_flags,
                file_size,
                modified_nanos,
            },
        );
        let dims = (probed.display_width, probed.display_height);
        self.solo_dim_memo_store(path, opts.options_mask(), dims);
        Some(dims)
    }
}
