//! The decode path for one tile plus video dimension probing.

#![allow(unused_imports)]

use super::*;

use crate::first_frame::FirstFrame;
use crate::image_loader::{
    get_media_type, is_supported_image, is_supported_video, probe_image_dim_info, LoadedImage,
    MediaType,
};
use crate::image_resize::downscale_rgba_if_needed;
use crate::metadata_cache::{
    lookup_cached_dimensions, lookup_cached_dimensions_batch,
    lookup_cached_dimensions_with_options, store_cached_dimensions, store_probed_dimensions,
    CachedMediaKind, CachedProbedDims,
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

/// One completed dimension probe: display dims plus the file identity they answer for.
struct DimProbeMemoEntry {
    dims: (u32, u32),
    file_size: u64,
    modified_nanos: u64,
}

/// In-flight dimension probe shared by concurrent callers (the dimension worker in
/// `dim_base.rs` and a decode worker must not probe the same header twice at once).
struct DimProbeFlight {
    state: std::sync::Mutex<Option<Option<(u32, u32)>>>,
    ready: std::sync::Condvar,
}

type DimProbeMemoMap = HashMap<(PathBuf, u16), DimProbeMemoEntry>;
type DimProbeInflightMap = HashMap<(PathBuf, u16), Arc<DimProbeFlight>>;

fn dim_probe_memo() -> &'static std::sync::Mutex<DimProbeMemoMap> {
    static MEMO: std::sync::OnceLock<std::sync::Mutex<DimProbeMemoMap>> =
        std::sync::OnceLock::new();
    MEMO.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn dim_probe_inflight() -> &'static std::sync::Mutex<DimProbeInflightMap> {
    static INFLIGHT: std::sync::OnceLock<std::sync::Mutex<DimProbeInflightMap>> =
        std::sync::OnceLock::new();
    INFLIGHT.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn dim_probe_memo_get(path: &Path, mask: u16) -> Option<(u32, u32)> {
    let (file_size, modified_nanos) = crate::cache_key::file_identity(path)?;
    let memo = dim_probe_memo().lock().ok()?;
    memo.get(&(path.to_path_buf(), mask)).and_then(|entry| {
        (entry.file_size == file_size && entry.modified_nanos == modified_nanos)
            .then_some(entry.dims)
    })
}

fn dim_probe_memo_store(path: &Path, mask: u16, dims: (u32, u32)) {
    let Some((file_size, modified_nanos)) = crate::cache_key::file_identity(path) else {
        return;
    };
    if let Ok(mut memo) = dim_probe_memo().lock() {
        if memo.len() >= 4096 {
            memo.clear();
        }
        memo.insert(
            (path.to_path_buf(), mask),
            DimProbeMemoEntry {
                dims,
                file_size,
                modified_nanos,
            },
        );
    }
}

/// Completes a claimed [`DimProbeFlight`] exactly once, on drop too (owner panic),
/// so waiters can never park forever on a dead probe.
struct DimProbeFlightGuard {
    key: (PathBuf, u16),
    flight: Arc<DimProbeFlight>,
    done: bool,
}

impl DimProbeFlightGuard {
    fn complete(&mut self, result: Option<(u32, u32)>) {
        if self.done {
            return;
        }
        if let Ok(mut state) = self.flight.state.lock() {
            *state = Some(result);
        }
        self.flight.ready.notify_all();
        if let Ok(mut inflight) = dim_probe_inflight().lock() {
            inflight.remove(&self.key);
        }
        self.done = true;
    }
}

impl Drop for DimProbeFlightGuard {
    fn drop(&mut self) {
        self.complete(None);
    }
}

impl MangaLoader {
    pub(crate) fn probe_image_dimensions_cached(
        path: &std::path::Path,
        opts: &crate::image_metadata::MetadataOptions,
    ) -> Option<(u32, u32)> {
        if let Some((w, h)) =
            lookup_cached_dimensions_with_options(path, CachedMediaKind::Image, opts)
        {
            return Some((w, h));
        }

        let mask = opts.options_mask();
        if let Some(dims) = dim_probe_memo_get(path, mask) {
            return Some(dims);
        }

        // Claim or join the single in-flight probe for (path, options): the dim worker
        // and a decode worker racing the same file share one header probe, and the
        // waiter takes the owner's result (or its failure) instead of probing again.
        let key = (path.to_path_buf(), mask);
        let (flight, is_owner) = {
            let mut inflight = dim_probe_inflight().lock().expect("dim probe lock");
            match inflight.get(&key) {
                Some(existing) => (Arc::clone(existing), false),
                None => {
                    let flight = Arc::new(DimProbeFlight {
                        state: std::sync::Mutex::new(None),
                        ready: std::sync::Condvar::new(),
                    });
                    inflight.insert(key.clone(), Arc::clone(&flight));
                    (flight, true)
                }
            }
        };
        if !is_owner {
            let mut state = flight.state.lock().expect("dim flight lock");
            while state.is_none() {
                state = flight.ready.wait(state).expect("dim flight wait");
            }
            return state.expect("completed flight");
        }

        // Owner: probe once, store in the metadata cache + memo, then publish to the flight
        // so waiters and later callers never re-open the same header.
        let mut guard = DimProbeFlightGuard {
            key,
            flight: Arc::clone(&flight),
            done: false,
        };

        let probed = probe_image_dim_info(path, opts);
        let result = probed.map(|probed| {
            let (file_size, modified_nanos) =
                crate::cache_key::file_identity(path).unwrap_or((0, 0));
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
            (probed.display_width, probed.display_height)
        });
        if let Some(dims) = result {
            dim_probe_memo_store(path, mask, dims);
        }
        guard.complete(result);
        result
    }

    pub(crate) fn path_is_webp(path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("webp"))
    }

    /// Counts one gstreamer dimension-probe attempt (`probe_video_dimensions_with_gstreamer`);
    /// the 1 s `summary` diag line reports it as `gst_probes`.
    pub(crate) fn note_gst_probe() {
        crate::diag::count(crate::diag::Counter::GstProbes, 1);
    }

    /// Genuine video dimensions obtainable without touching gstreamer or `VIDEO_PROBE_GATE`.
    /// Returns `None` if neither the metadata cache nor shell metadata probing has real dims —
    /// never returns `FALLBACK_VIDEO_DIMENSIONS` or filename guesses.
    pub(crate) fn probe_video_dimensions_cheap_real(path: &std::path::Path) -> Option<(u32, u32)> {
        if let Some((w, h)) = lookup_cached_dimensions(path, CachedMediaKind::Video) {
            return Some((w, h));
        }

        if let Some((w, h)) = probe_video_dimensions_without_gstreamer(path) {
            if w > 0 && h > 0 {
                store_cached_dimensions(path, CachedMediaKind::Video, w, h);
                return Some((w, h));
            }
        }

        None
    }

    /// Dimensions without touching the gstreamer gate: cache, shell metadata, filename hint,
    /// then `FALLBACK_VIDEO_DIMENSIONS`. May guess, unlike `probe_video_dimensions_cheap_real`.
    pub(crate) fn cheap_video_dimensions(path: &std::path::Path) -> (u32, u32) {
        if let Some((w, h)) = Self::probe_video_dimensions_cheap_real(path) {
            return (w, h);
        }

        Self::fallback_video_dimensions(path).unwrap_or(FALLBACK_VIDEO_DIMENSIONS)
    }

    /// Load one tile on a worker thread (video files get a first-frame placeholder).
    pub(crate) fn load_single_image(
        req: &LoadRequest,
        generation: &AtomicUsize,
    ) -> Option<DecodedImage> {
        // Diag forensics wrap: a failed decode returns `None` from several depths, and the log has
        // to name the file, so wrap the whole thing instead of instrumenting each exit.
        let started = Instant::now();
        let declared = Self::probe_image_dimensions_cached(&req.path, &req.metadata_options);
        // Breadcrumb: a hard kill leaves the offending file as the last line in the log.
        crate::diag::note_file(req.index, "decode-start", || {
            format!(
                "idx={} file={} bytes={} declared={}",
                req.index,
                diag_file_label(&req.path),
                std::fs::metadata(&req.path)
                    .map(|meta| meta.len())
                    .unwrap_or(0),
                declared.map_or_else(|| "?".to_string(), |(w, h)| format!("{w}x{h}"))
            )
        });
        let decoded = Self::load_single_image_inner(req, generation);
        let elapsed = started.elapsed();

        let slow = elapsed >= DECODE_FORENSICS_SLOW;
        if slow || decoded.is_none() {
            crate::diag::trace_file("decode-file", || {
                let (width, height, rgba_bytes) = decoded
                    .as_ref()
                    .map(|image| (image.width, image.height, image.rgba_byte_len()))
                    .unwrap_or((0, 0, 0));
                let declared = declared
                    .map(|(w, h)| format!("{}x{}", w, h))
                    .unwrap_or_else(|| "?".to_string());
                format!(
                    "idx={} file={} declared={} decoded={}x{} rgba={}B elapsed={}ms outcome={}",
                    req.index,
                    diag_file_label(&req.path),
                    declared,
                    width,
                    height,
                    rgba_bytes,
                    elapsed.as_millis(),
                    if decoded.is_some() { "ok" } else { "failed" }
                )
            });
        }

        decoded
    }

    pub(crate) fn load_single_image_inner(
        req: &LoadRequest,
        generation: &AtomicUsize,
    ) -> Option<DecodedImage> {
        let effective_texture_side = req
            .target_texture_side
            .max(1)
            .min(req.max_texture_side.max(1));

        let media_type = get_media_type(&req.path)?;

        match media_type {
            MediaType::Video => {
                // Video tile: extract the first frame as a thumbnail placeholder. One gate
                // permit for the tile; `extract_video_first_frame` reuses it instead of taking
                // a second. None = stale generation, cooldown, or gate contention (no cooldown
                // starts here; the deferred payload lets `ProbeBlockedState` pace the retry).
                let tile_permit =
                    probe_permit_for_index_if_current(req.index, generation, req.generation);
                // No permit (gate timeout or cooldown) is a transient miss, not a bad file: the
                // payload still carries cheap dimensions, but the tile must stay re-requestable.
                let deferred = tile_permit.is_none();
                match tile_permit.as_ref().and_then(|permit| {
                    Self::extract_video_first_frame(&req.path, effective_texture_side, Some(permit))
                }) {
                    Some(frame) => {
                        clear_probe_cooldown(req.index);
                        let resize_started = Instant::now();
                        let (width, height, color_image) = if frame.width <= effective_texture_side
                            && frame.height <= effective_texture_side
                            && frame.color_image.is_some()
                        {
                            (frame.width, frame.height, frame.color_image)
                        } else {
                            let (w, h, pixels) = downscale_rgba_if_needed(
                                frame.width,
                                frame.height,
                                &frame.pixels,
                                effective_texture_side,
                                req.downscale_filter,
                            );
                            let color_img = crate::texture_upload::rgba_vec_to_color_image(
                                w,
                                h,
                                pixels.into_owned(),
                            );
                            (w, h, Some(color_img))
                        };
                        let resize_time = resize_started.elapsed();

                        Some(DecodedImage {
                            index: req.index,
                            path: req.path.clone(),
                            color_image,
                            tiles: None,
                            width,
                            height,
                            original_width: frame.original_width,
                            original_height: frame.original_height,
                            media_type: MangaMediaType::Video,
                            requested_side: effective_texture_side,
                            queue_wait: Duration::ZERO,
                            decode_time: Duration::ZERO,
                            resize_time,
                            deferred: false,
                            generation: req.generation,
                        })
                    }
                    None => {
                        // Fallback: use cheap dimensions only. Do not call the full probe here,
                        // because that can re-run first-frame extraction for already-failed videos.
                        // A gate timeout also lands here: no decode worker may wait twice.
                        let (original_width, original_height) =
                            Self::cheap_video_dimensions(&req.path);

                        Some(DecodedImage {
                            index: req.index,
                            path: req.path.clone(),
                            color_image: None,
                            tiles: None,
                            width: 0,
                            height: 0,
                            original_width,
                            original_height,
                            media_type: MangaMediaType::Video,
                            requested_side: effective_texture_side,
                            queue_wait: Duration::ZERO,
                            decode_time: Duration::ZERO,
                            resize_time: Duration::ZERO,
                            deferred,
                            generation: req.generation,
                        })
                    }
                }
            }
            MediaType::Image => {
                let (original_width, original_height) =
                    Self::probe_image_dimensions_cached(&req.path, &req.metadata_options)?;

                // Animated media (GIF, animated WebP, APNG) decode only their first frame here:
                // a tile needs one frame; `manga_update_animated_textures` lazily loads the
                // full animation on focus. Full animation in a scroll pass made one long GIF
                // pay a stream count plus window composite for a thumbnail nobody sees animate.
                let is_animated_webp = LoadedImage::is_animated_webp(&req.path);
                let is_apng = LoadedImage::is_animated_png(&req.path);
                let is_gif = req
                    .path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"));

                let downscale_filter = req.downscale_filter;
                let gif_filter = req.gif_filter;

                if req.allow_vertical_tiling
                    && !is_animated_webp
                    && !is_apng
                    && !is_gif
                    && should_tile_vertically(original_width, original_height, req.max_texture_side)
                {
                    let (target_w, target_h) = compute_tall_tiled_dimensions(
                        original_width,
                        original_height,
                        effective_texture_side,
                        req.max_texture_side,
                        crate::texture_upload::MAX_UPLOAD_RGBA_BYTES,
                    );
                    let decode_max_side = if target_h < original_height {
                        Some(target_h.max(1))
                    } else {
                        None
                    };
                    // Tiles pass the RAW thumbnail preference: `thumbnail_is_useful` still
                    // rejects a preview too small for the requested side.
                    let (source_width, source_height, dec_w, dec_h, pixels) =
                        LoadedImage::load_static_raw_rgba_with_options(
                            &req.path,
                            decode_max_side,
                            &req.metadata_options,
                            true,
                            None,
                        )
                        .ok()?;

                    let resize_started = Instant::now();
                    let (final_w, final_h) = compute_tall_tiled_dimensions(
                        dec_w,
                        dec_h,
                        effective_texture_side,
                        req.max_texture_side,
                        crate::texture_upload::MAX_UPLOAD_RGBA_BYTES,
                    );
                    let (final_w, final_h, rgba_cow): (u32, u32, std::borrow::Cow<'_, [u8]>) =
                        if dec_w == final_w && dec_h == final_h && target_w > 0 {
                            (dec_w, dec_h, std::borrow::Cow::Borrowed(&pixels))
                        } else {
                            let resized = crate::image_resize::resize_rgba(
                                dec_w,
                                dec_h,
                                &pixels,
                                final_w,
                                final_h,
                                downscale_filter,
                            )
                            .ok()?;
                            (final_w, final_h, std::borrow::Cow::Owned(resized))
                        };
                    let tile_height = MANGA_TILE_HEIGHT.min(req.max_texture_side.max(1));
                    let tiles = slice_rgba_into_vertical_tiles(
                        final_w,
                        final_h,
                        rgba_cow.as_ref(),
                        tile_height,
                    );
                    if tiles.is_empty() {
                        return None;
                    }
                    let resize_time = resize_started.elapsed();

                    return Some(DecodedImage {
                        index: req.index,
                        path: req.path.clone(),
                        color_image: None,
                        tiles: Some(tiles),
                        width: final_w,
                        height: final_h,
                        original_width: source_width,
                        original_height: source_height,
                        media_type: MangaMediaType::StaticImage,
                        requested_side: effective_texture_side,
                        queue_wait: Duration::ZERO,
                        decode_time: Duration::ZERO,
                        resize_time,
                        deferred: false,
                        generation: req.generation,
                    });
                }

                // Grid/manga tiles are thumbnail requests: RAW may serve a preview or a
                // codec-scaled decode instead of a full demosaic.
                let mut img = if is_animated_webp || is_gif || is_apng {
                    LoadedImage::load_first_frame_thumbnail_with_options(
                        &req.path,
                        Some(effective_texture_side),
                        downscale_filter,
                        gif_filter,
                        &req.metadata_options,
                        true,
                    )
                    .ok()?
                } else {
                    LoadedImage::load_with_max_texture_side_and_options(
                        &req.path,
                        Some(effective_texture_side),
                        downscale_filter,
                        gif_filter,
                        &req.metadata_options,
                        true,
                        None,
                    )
                    .ok()?
                };
                img.reset_animation_to_first_frame();

                // Frame count is 1 for first-frame loads; the header checks above decide.
                let manga_media_type = if is_animated_webp || is_gif || is_apng || img.is_animated()
                {
                    MangaMediaType::AnimatedImage
                } else {
                    MangaMediaType::StaticImage
                };

                let frame = img.frames.into_iter().next()?;

                // Downscale if needed (should already be done by loader, but safety check)
                let resize_started = Instant::now();
                let (width, height, color_image) = if frame.width <= effective_texture_side
                    && frame.height <= effective_texture_side
                    && frame.color_image.is_some()
                {
                    (frame.width, frame.height, frame.color_image)
                } else {
                    let (w, h, pixels) = downscale_rgba_if_needed(
                        frame.width,
                        frame.height,
                        &frame.pixels,
                        effective_texture_side,
                        downscale_filter,
                    );
                    let color_img =
                        crate::texture_upload::rgba_vec_to_color_image(w, h, pixels.into_owned());
                    (w, h, Some(color_img))
                };
                let resize_time = resize_started.elapsed();

                Some(DecodedImage {
                    index: req.index,
                    path: req.path.clone(),
                    color_image,
                    tiles: None,
                    width,
                    height,
                    original_width,
                    original_height,
                    media_type: manga_media_type,
                    requested_side: effective_texture_side,
                    queue_wait: Duration::ZERO,
                    decode_time: Duration::ZERO,
                    resize_time,
                    deferred: false,
                    generation: req.generation,
                })
            }
        }
    }

    pub(crate) fn quantize_target_texture_side(
        target_texture_side: u32,
        max_texture_side: u32,
    ) -> u32 {
        let max_side = max_texture_side.max(1);
        let target = target_texture_side.max(1).min(max_side);

        for &bucket in LOD_SIDE_BUCKETS {
            if bucket >= target && bucket <= max_side {
                return bucket;
            }
        }

        max_side
    }

    pub(crate) fn limit_target_texture_side_for_index(
        &self,
        index: usize,
        target_texture_side: u32,
        max_texture_side: u32,
    ) -> u32 {
        let quantized = Self::quantize_target_texture_side(target_texture_side, max_texture_side);

        self.dimension_cache
            .get(&index)
            .map(|(width, height, media_type)| {
                // Tiled static pages are sized by target width: compute_tall_tiled_dimensions
                // caps only the width side and scales height, so the source limit is page width.
                let source_limit = if !self.last_layout.is_grid()
                    && *media_type == MangaMediaType::StaticImage
                    && should_tile_vertically(*width, *height, max_texture_side)
                {
                    (*width).max(1)
                } else {
                    (*width).max(*height).max(1)
                };
                quantized.min(source_limit)
            })
            .unwrap_or(quantized)
    }

    /// Probe real video dimensions for stable layout sizing: metadata cache / shell metadata
    /// (`probe_video_dimensions_cheap_real`), then the gstreamer dimension probe or a
    /// first-frame extraction under a non-blocking dim-probe permit. Never returns filename
    /// guesses; `run_dim_request` supplies fallback dims and marks them synthetic.
    /// `Ok(Some(dims))` = real dims. `Ok(None)` = probe produced no real dims (or the index is
    /// cooling down and `defer_on_contention == false`). `Err(())` = `defer_on_contention` was
    /// set and the index is cooling down or no dim-probe permit was free, so the caller defers
    /// instead of poisoning `dimension_cache` with fake fallback dims.
    pub(crate) fn probe_video_dimensions_with_defer(
        index: usize,
        path: &std::path::Path,
        defer_on_contention: bool,
    ) -> Result<Option<(u32, u32)>, ()> {
        if let Some((w, h)) = Self::probe_video_dimensions_cheap_real(path) {
            return Ok(Some((w, h)));
        }

        // Cooling down after a gate timeout: defer off-screen probes instead of poisoning
        // `dimension_cache` with fake 16:9 fallback dims.
        if probe_cooldown_active(index) {
            if defer_on_contention {
                return Err(());
            }
            return Ok(None);
        }

        // Non-blocking permit that reserves slots for visible thumbnail decodes: dimension probes
        // MUST NEVER starve visible video thumbnails or poison `VIDEO_PROBE_COOLDOWN_UNTIL`.
        let permit = acquire_dim_probe_permit();
        if let Some(permit) = permit.as_ref() {
            if gstreamer_runtime_available() {
                Self::note_gst_probe();
                if let Some((w, h)) = probe_video_dimensions_with_gstreamer(path) {
                    if w > 0 && h > 0 {
                        store_cached_dimensions(path, CachedMediaKind::Video, w, h);
                        clear_probe_cooldown(index);
                        return Ok(Some((w, h)));
                    }
                }
            }

            let probed = Self::extract_video_first_frame(path, 256, Some(permit))
                .map(|frame| (frame.original_width, frame.original_height));

            if let Some((w, h)) = probed {
                if w > 0 && h > 0 {
                    store_cached_dimensions(path, CachedMediaKind::Video, w, h);
                    clear_probe_cooldown(index);
                    return Ok(Some((w, h)));
                }
            }
        } else if defer_on_contention {
            return Err(());
        }

        // Return `Ok(None)` so `run_dim_request` marks any fallback dimension entry as synthetic
        // (never locked as authoritative or saved to folder snapshots).
        Ok(None)
    }

    /// Non-deferring wrapper: cooldown, gate contention, or unprobeable file -> `None`.
    pub(crate) fn probe_video_dimensions(
        index: usize,
        path: &std::path::Path,
    ) -> Option<(u32, u32)> {
        Self::probe_video_dimensions_with_defer(index, path, false)
            .ok()
            .flatten()
    }

    pub(crate) fn fallback_video_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
        let filename = path.file_name()?.to_string_lossy().to_lowercase();

        if filename.contains("vertical")
            || filename.contains("portrait")
            || filename.contains("9x16")
            || filename.contains("1080x1920")
            || filename.contains("720x1280")
        {
            return Some((1080, 1920));
        }

        if filename.contains("4k") || filename.contains("2160") {
            Some((3840, 2160))
        } else if filename.contains("1440") || filename.contains("2k") {
            Some((2560, 1440))
        } else if filename.contains("1080") || filename.contains("fhd") {
            Some((1920, 1080))
        } else if filename.contains("720") || filename.contains("hd") {
            Some((1280, 720))
        } else if filename.contains("480") || filename.contains("sd") {
            Some((854, 480))
        } else {
            Some((1920, 1080))
        }
    }

    /// First frame of a video tile, delegated to the app's alpha-aware extractor
    /// `extract_video_first_frame_thumbnail`: it demotes the alpha decodebin and retries opaque
    /// when a VP8/VP9 alpha stream fails on the alphacombine path.
    /// The permit is only reused/acquired so a tile's probe chain (dimensions, then the frame)
    /// shares one gate slot. Do not reintroduce a local alpha-unaware pipeline: it left every
    /// alpha webm on a permanent placeholder by aborting on the alphacombine bus error ("Cannot
    /// handle streams without an initial alpha buffer") instead of falling back, while playback
    /// worked.
    pub(crate) fn extract_video_first_frame(
        path: &std::path::Path,
        max_texture_side: u32,
        permit: Option<&VideoProbePermit>,
    ) -> Option<FirstFrame> {
        // `owned` drops on every exit (including the `?` early return), releasing an acquired
        // permit; a caller-supplied ticket stays borrowed.
        let mut owned = None;
        let _probe_permit = probe_permit(permit, &mut owned)?;
        crate::extract_video_first_frame_thumbnail(path, max_texture_side)
    }
}
