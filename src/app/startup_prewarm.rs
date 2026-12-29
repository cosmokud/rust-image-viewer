//! Startup image prewarm: overlaps the pre-window dimension probe and the first image
//! decode with `eframe::run_native`'s window/wgpu initialization.
//!
//! `bootstrap` (metadata cache already disabled) spawns one detached
//! `"startup-image-prewarm"` thread before the window exists. It probes once, reports
//! display dimensions for sizing the window before `run_native`, then decodes at the
//! texture-side target computed from `ASSUMED_MAX_TEX_SIDE`. `init_viewer` registers the
//! wake callback and seeds the RAM dimension memo; `start_image_load_or_adopt_prewarm`
//! adopts the receiver only when path and target side match exactly, else the ordinary
//! worker load runs.
//!
//! No GPU/GStreamer state is touched. `seed_dim_memo_from_prewarm`'s `store_probed_dimensions`
//! enqueue is a no-op with the metadata cache off (bootstrap disables it for startup, keeping
//! single-file launches independent of `metadata_cache.redb`).

use crate::app::*;
use crate::image_loader::ProbedImage;
use crate::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Adapter ceiling assumed while sizing the prewarm decode before wgpu exists. If the real
/// `max_texture_side` yields a different texture side than this assumption, `adopt_for_load`
/// drops the prewarm and the ordinary worker load runs instead.
pub(crate) const ASSUMED_MAX_TEX_SIDE: u32 = 8192;

const PREWARM_THREAD_NAME: &str = "startup-image-prewarm";

/// What the prewarm thread decoded, tagged with the texture side it was decoded for.
pub(crate) struct StartupPrewarmOutcome {
    pub(crate) target_side_used: u32,
    pub(crate) started_at: Instant,
    pub(crate) worker_elapsed: Duration,
    pub(crate) result: Result<(LoadedImage, Option<crate::image_loader::AnimationFormat>), String>,
}

/// Receiver handed to the viewer when it adopts the startup prewarm for its pending load.
pub(crate) struct StartupPrewarmReceiver {
    pub(crate) request_id: u64,
    pub(crate) rx: crossbeam_channel::Receiver<StartupPrewarmOutcome>,
}

pub(crate) struct StartupImagePrewarm {
    pub(crate) path: PathBuf,
    pub(crate) target_side_used: u32,
    pub(crate) options_mask: u16,
    pub(crate) probe: Option<ProbedImage>,
    /// Monitor size in points the pre-window sizing and prewarm side were computed from.
    pub(crate) screen_size: egui::Vec2,
    pub(crate) rx: crossbeam_channel::Receiver<StartupPrewarmOutcome>,
    pub(crate) wake: Arc<Mutex<Option<MediaLoadWakeCallback>>>,
    failed: Arc<AtomicBool>,
}

/// Outcome of trying to hand the startup prewarm to an image load.
pub(crate) enum PrewarmAdoption {
    Adopted(crossbeam_channel::Receiver<StartupPrewarmOutcome>),
    Rejected,
    Absent,
}

static STARTUP_IMAGE_PREWARM: Mutex<Option<StartupImagePrewarm>> = Mutex::new(None);

/// Spawns the startup prewarm thread for `path` and blocks until it reports display
/// dimensions (the window is still sized before `run_native`, as with the old synchronous
/// probe). Returns `None` on spawn failure, probe-channel disconnect, or unknown dimensions;
/// the caller falls back to `800x600`. Replaces any previous handoff state.
pub(crate) fn spawn_startup_image_prewarm(
    path: PathBuf,
    config: &Config,
    screen_size: egui::Vec2,
) -> Option<(u32, u32)> {
    let metadata_options = MetadataOptions::from_config(config);
    let options_mask = metadata_options.options_mask();
    let downscale_filter = config.downscale_filter.to_image_filter();
    let gif_filter = config.gif_resize_filter.to_image_filter();
    let (probe_tx, probe_rx) =
        crossbeam_channel::bounded::<(Option<(u32, u32)>, Option<ProbedImage>)>(1);
    let (result_tx, result_rx) = crossbeam_channel::bounded::<StartupPrewarmOutcome>(1);
    let wake: Arc<Mutex<Option<MediaLoadWakeCallback>>> = Arc::new(Mutex::new(None));
    let wake_worker = Arc::clone(&wake);
    let failed = Arc::new(AtomicBool::new(false));
    let failed_worker = Arc::clone(&failed);
    let thread_path = path.clone();

    let spawned = std::thread::Builder::new()
        .name(PREWARM_THREAD_NAME.to_string())
        .spawn(move || {
            run_startup_image_prewarm(
                thread_path,
                metadata_options,
                downscale_filter,
                gif_filter,
                screen_size,
                probe_tx,
                result_tx,
                wake_worker,
                failed_worker,
            );
        });
    if spawned.is_err() {
        return None;
    }

    // Wait for the single probe; the thread derives the same target side from the same inputs.
    let Ok((display_dims, probe)) = probe_rx.recv() else {
        return None;
    };
    let target_side_used = ImageViewer::solo_floating_image_target_texture_side(
        display_dims,
        screen_size,
        screen_size.x,
        ASSUMED_MAX_TEX_SIDE,
    );
    *STARTUP_IMAGE_PREWARM.lock() = Some(StartupImagePrewarm {
        path,
        target_side_used,
        options_mask,
        probe,
        screen_size,
        rx: result_rx,
        wake,
        failed,
    });
    display_dims
}

#[allow(clippy::too_many_arguments)]
fn run_startup_image_prewarm(
    path: PathBuf,
    metadata_options: MetadataOptions,
    downscale_filter: FilterType,
    gif_filter: FilterType,
    screen_size: egui::Vec2,
    probe_tx: crossbeam_channel::Sender<(Option<(u32, u32)>, Option<ProbedImage>)>,
    result_tx: crossbeam_channel::Sender<StartupPrewarmOutcome>,
    wake: Arc<Mutex<Option<MediaLoadWakeCallback>>>,
    failed: Arc<AtomicBool>,
) {
    // Keep WIC/COM and all header parsing off the UI thread: the probe initializes COM
    // multithreaded on its calling thread.
    let probed = probe_image(&path, &metadata_options);
    let display_dims = probed
        .as_ref()
        .map(|probed| (probed.dims.display_width, probed.dims.display_height))
        .filter(|(width, height)| *width > 0 && *height > 0);
    let _ = probe_tx.send((display_dims, probed.clone()));

    let target_side_used = ImageViewer::solo_floating_image_target_texture_side(
        display_dims,
        screen_size,
        screen_size.x,
        ASSUMED_MAX_TEX_SIDE,
    );
    let started_at = Instant::now();
    let result = decode_image_request(
        &path,
        target_side_used,
        downscale_filter,
        gif_filter,
        &metadata_options,
        // Reuse the probe when it succeeded so the static decode never probes again; on a
        // probe failure the decoder may still retry its own, like the normal worker load.
        probed,
    );
    let worker_elapsed = started_at.elapsed();
    if result.is_err() {
        failed.store(true, Ordering::Release);
    }
    if result_tx
        .send(StartupPrewarmOutcome {
            target_side_used,
            started_at,
            worker_elapsed,
            result,
        })
        .is_ok()
    {
        let wake = wake.lock().as_ref().cloned();
        if let Some(wake) = wake {
            wake();
        }
    }
}

/// Registers the UI wake callback (`egui_ctx.request_repaint`) on the pending startup
/// prewarm. Returns `true` when the result already arrived, so the caller repaints now.
pub(crate) fn register_prewarm_wake_callback(path: &Path, wake: MediaLoadWakeCallback) -> bool {
    let guard = STARTUP_IMAGE_PREWARM.lock();
    let Some(prewarm) = guard.as_ref() else {
        return false;
    };
    if prewarm.path != path {
        return false;
    }
    *prewarm.wake.lock() = Some(wake);
    !prewarm.rx.is_empty()
}

/// Predicts the scaling filter mode the first visible floating frame of `path` draws with,
/// from the prewarm probe and `max_texture_side` (single-mip: `has_mipmaps = false`). `None`
/// when no matching prewarm probe exists, its dimensions are zero, or it carries XMP
/// crop/adjustments whose geometry is not modelled here.
pub(crate) fn predicted_startup_scaling_mode(
    path: &Path,
    config: &Config,
    max_texture_side: u32,
    pixels_per_point: f32,
) -> Option<crate::wgpu_shaders::scaling::ScalingFilterMode> {
    let guard = STARTUP_IMAGE_PREWARM.lock();
    let prewarm = guard.as_ref()?;
    if prewarm.path != path {
        return None;
    }
    let probe = prewarm.probe.as_ref()?;
    let dims = &probe.dims;
    if dims.has_xmp_crop || dims.has_xmp_adjustments {
        return None;
    }
    let display_dims = (dims.display_width, dims.display_height);
    let raw_dims = (dims.raw_width, dims.raw_height);
    if display_dims.0 == 0 || display_dims.1 == 0 || raw_dims.0 == 0 || raw_dims.1 == 0 {
        return None;
    }
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.01 {
        pixels_per_point
    } else {
        1.0
    };
    let monitor_points = prewarm.screen_size;
    let (_, size_points) = ImageViewer::floating_layout_size_for_media_bounds(
        display_dims.0 as f32,
        display_dims.1 as f32,
        monitor_points,
    )?;
    let texture_side = ImageViewer::solo_floating_image_target_texture_side(
        Some(display_dims),
        monitor_points,
        monitor_points.x,
        max_texture_side,
    );
    let (tex_w, tex_h) = LoadedImage::target_dimensions(raw_dims.0, raw_dims.1, Some(texture_side));
    // Without an XMP crop the stored frame is downscaled first and rotated afterwards, so a
    // 90°/270° orientation swaps the resulting texture sides.
    let texture_dims = if matches!(probe.visual.orientation, 5..=8) {
        (tex_h, tex_w)
    } else {
        (tex_w, tex_h)
    };
    let dst_size_px = (size_points.x * ppp, size_points.y * ppp);
    let static_mode = crate::wgpu_shaders::scaling::select_scaling_filter_mode(
        config.texture_filter_static,
        texture_dims,
        dst_size_px,
        0,
        false,
    );
    // Animated formats draw with `texture_filter_animated`; the probe does not tell them
    // apart from static files, so report heavy if either configured filter would need it.
    if static_mode.needs_heavy_pipeline(false) {
        return Some(static_mode);
    }
    if config.texture_filter_animated != config.texture_filter_static {
        let animated_mode = crate::wgpu_shaders::scaling::select_scaling_filter_mode(
            config.texture_filter_animated,
            texture_dims,
            dst_size_px,
            0,
            false,
        );
        if animated_mode.needs_heavy_pipeline(false) {
            return Some(animated_mode);
        }
    }
    Some(static_mode)
}

/// The scaling pipeline tier the first visible frame of `path` is predicted to draw with
/// (single-mip egui textures: `has_mipmaps = false`). A heavy tier means its compile should
/// run in the background alongside the fast-tier compile during startup.
pub(crate) fn predicted_startup_scaling_tier(
    path: &Path,
    config: &Config,
    max_texture_side: u32,
    pixels_per_point: f32,
) -> crate::wgpu_shaders::scaling::ScalingPipelineTier {
    predicted_startup_scaling_mode(path, config, max_texture_side, pixels_per_point)
        .map(|mode| crate::wgpu_shaders::scaling::ScalingPipelineTier::for_mode(mode, false))
        .unwrap_or(crate::wgpu_shaders::scaling::ScalingPipelineTier::Fast)
}

/// True when the pending startup prewarm already probed this path under the same metadata
/// options: the startup load keeps that freshly seeded dimension memo instead of clearing it.
pub(crate) fn has_seeded_probe_for(path: &Path, options_mask: u16) -> bool {
    let guard = STARTUP_IMAGE_PREWARM.lock();
    guard.as_ref().is_some_and(|prewarm| {
        prewarm.path == path && prewarm.options_mask == options_mask && prewarm.probe.is_some()
    })
}

/// Drops any pending startup prewarm: its receiver and decode result become unreachable.
pub(crate) fn discard() {
    *STARTUP_IMAGE_PREWARM.lock() = None;
}

/// Seeds the RAM dimension memo (and enqueues the metadata-cache probe record via
/// `store_probed_dimensions`, a no-op while the cache is disabled at startup) from the
/// prewarm probe, so the first image's target texture side is a memo hit instead of a UI-thread
/// `lod_sync_probe`. Idempotent.
pub(crate) fn seed_dim_memo_from_prewarm(viewer: &ImageViewer, path: &Path) -> Option<(u32, u32)> {
    let options_mask = viewer.metadata_options().options_mask();
    let probe = {
        let guard = STARTUP_IMAGE_PREWARM.lock();
        let prewarm = guard.as_ref()?;
        if prewarm.path != path || prewarm.options_mask != options_mask {
            return None;
        }
        prewarm.probe.clone()?
    };
    let dims = (probe.dims.display_width, probe.dims.display_height);
    viewer.solo_dim_memo_store(path, options_mask, dims);
    let (file_size, modified_nanos) = crate::cache_key::file_identity(path).unwrap_or((0, 0));
    store_probed_dimensions(
        path,
        CachedProbedDims {
            raw_width: probe.dims.raw_width,
            raw_height: probe.dims.raw_height,
            exif_orientation: probe.dims.exif_orientation,
            xmp_orientation: probe.dims.xmp_orientation,
            crop_width: probe.dims.crop_width,
            crop_height: probe.dims.crop_height,
            probed_flags: probe.dims.probed_flags,
            file_size,
            modified_nanos,
        },
    );
    Some(dims)
}

/// Takes the prewarm receiver when it matches this load's exact path and texture side and the
/// prewarm decode did not fail; otherwise drops the prewarm so the ordinary worker load runs.
pub(crate) fn adopt_for_load(path: &Path, max_texture_side: u32) -> PrewarmAdoption {
    let mut guard = STARTUP_IMAGE_PREWARM.lock();
    let Some(prewarm) = guard.as_ref() else {
        return PrewarmAdoption::Absent;
    };
    if prewarm.path != path {
        *guard = None;
        return PrewarmAdoption::Rejected;
    }
    if prewarm.target_side_used != max_texture_side {
        *guard = None;
        return PrewarmAdoption::Rejected;
    }
    if prewarm.failed.load(Ordering::Acquire) {
        *guard = None;
        return PrewarmAdoption::Rejected;
    }
    let prewarm = guard.take().expect("checked above");
    PrewarmAdoption::Adopted(prewarm.rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prewarm_assumed_side_matches_common_adapter_ceiling() {
        let monitor = egui::vec2(1920.0, 1080.0);
        for dims in [
            (640u32, 480u32),
            (1920, 1080),
            (3840, 2160),
            (6000, 4000),
            (12000, 8000),
        ] {
            let assumed = ImageViewer::solo_floating_image_target_texture_side(
                Some(dims),
                monitor,
                monitor.x,
                ASSUMED_MAX_TEX_SIDE,
            );
            let real = ImageViewer::solo_floating_image_target_texture_side(
                Some(dims),
                monitor,
                monitor.x,
                16384,
            );
            assert_eq!(assumed, real, "dims {dims:?}");
        }
    }
}
