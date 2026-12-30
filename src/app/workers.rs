//! Background worker coordinators and their loops: media load, solo probe, folder preview scan
//! and placeholder thumbnails, manga focused video load, stash hover preview, plus decode helpers.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;
use crate::work_queue::WorkQueue;

/// Latest-request-wins media-load loop: wakes on `wake_rx`, drains coalesced tokens, takes the
/// one `latest_request` under the mutex, sends each result, invokes the wake callback, and keeps
/// going while a newer request is present. Exits when the wake channel or result receiver closes.
pub(crate) fn run_media_load_coordinator(
    latest_request: Arc<Mutex<Option<MediaLoadRequest>>>,
    wake_rx: crossbeam_channel::Receiver<()>,
    result_tx: crossbeam_channel::Sender<MediaLoadResult>,
    wake_callback: Arc<Mutex<Option<MediaLoadWakeCallback>>>,
) {
    while wake_rx.recv().is_ok() {
        loop {
            while wake_rx.try_recv().is_ok() {}

            let Some(request) = latest_request.lock().take() else {
                break;
            };

            let result = process_media_load_request(request);
            if result_tx.send(result).is_err() {
                return;
            }
            let wake = wake_callback.lock().as_ref().cloned();
            if let Some(wake) = wake {
                wake();
            }

            if latest_request.lock().is_none() {
                break;
            }
        }
    }
}

/// Shared image decode body for the media-load coordinator and the startup prewarm thread.
///
/// `prefetched_probe` carries a probe the caller already ran (the startup prewarm thread)
/// so the static decode path does not open and parse the file a second time; ordinary worker
/// requests pass `None`. Returns the decoded image plus its streaming animation format.
pub(crate) fn decode_image_request(
    path: &Path,
    max_texture_side: u32,
    downscale_filter: FilterType,
    gif_filter: FilterType,
    metadata_options: &crate::image_metadata::MetadataOptions,
    prefetched_probe: Option<crate::image_loader::ProbedImage>,
) -> Result<(LoadedImage, Option<crate::image_loader::AnimationFormat>), String> {
    // Primary Solo/Floating load: never trade the frame for an embedded RAW preview.
    // Streamable animations (animated WebP, plus GIF/APNG under the full-decode budget) load
    // frame 1 here and stream the rest in the background; everything else loads in one piece
    // (over-budget GIFs take the windowed loader, APNG/statics decode normally).
    let stream_kind =
        LoadedImage::animation_stream_kind(path, Some(max_texture_side), metadata_options);
    let loaded = if stream_kind.is_some() {
        LoadedImage::load_first_frame_only_with_options(
            path,
            Some(max_texture_side),
            downscale_filter,
            gif_filter,
            metadata_options,
            false,
        )
    } else {
        LoadedImage::load_with_max_texture_side_and_options(
            path,
            Some(max_texture_side),
            downscale_filter,
            gif_filter,
            metadata_options,
            false,
            prefetched_probe,
        )
    };
    loaded.map(|image| (image, stream_kind))
}

pub(crate) fn process_media_load_request(request: MediaLoadRequest) -> MediaLoadResult {
    let started_at = Instant::now();

    match request {
        MediaLoadRequest::Image {
            request_id,
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            metadata_options,
        } => {
            let result = decode_image_request(
                &path,
                max_texture_side,
                downscale_filter,
                gif_filter,
                &metadata_options,
                None,
            )
            .map(|(image, stream_kind)| AsyncImageLoad {
                image,
                stream_kind,
                max_texture_side,
                gif_filter,
            });

            MediaLoadResult::Image {
                request_id,
                path,
                result,
                worker_elapsed: started_at.elapsed(),
            }
        }
        MediaLoadRequest::Video {
            request_id,
            path,
            muted,
            initial_volume,
            prefer_hardware_decode,
            disable_hardware_decode,
            enable_d3d12_decode,
            prefer_zero_copy_gpu,
            output_bounds,
            resume_position_secs,
            defer_play,
            upgrade_sync,
            video_loop,
            initial_suburi,
            auto_discover_external_subtitle,
        } => {
            let source_dimensions = cached_or_probe_video_dimensions(&path);
            let output_dimensions =
                video_output_dimensions_for_bounds(source_dimensions, output_bounds);
            let prep_meta = Cell::new(None::<SoloVideoUpgradePrepMeta>);
            // A fresh open picks the best sidecar itself; an upgrade keeps the live player's.
            let auto_discovered = if initial_suburi.is_none() && auto_discover_external_subtitle {
                ImageViewer::preferred_external_subtitle_for_video(&path)
            } else {
                None
            };
            let open = |subtitle: Option<&Path>| {
                create_video_player_with_fallback(
                    &path,
                    muted,
                    initial_volume,
                    prefer_hardware_decode,
                    disable_hardware_decode,
                    enable_d3d12_decode,
                    prefer_zero_copy_gpu,
                    source_dimensions,
                    output_dimensions,
                    subtitle,
                    |player| {
                        if defer_play {
                            let meta = prepare_deferred_solo_video_upgrade(
                                player,
                                resume_position_secs,
                                upgrade_sync.as_ref(),
                                video_loop,
                            )?;
                            prep_meta.set(Some(meta));
                            return Ok(());
                        }
                        if let Some(seconds) = resume_position_secs {
                            let _ = player.pause();
                            let _ = player.seek_to_time_with_mode(seconds, VideoSeekMode::Accurate);
                        }
                        player.play()?;
                        Ok(())
                    },
                )
            };

            let mut result = open(initial_suburi.as_deref().or(auto_discovered.as_deref()));
            let mut subtitle_warning = None;
            if let Some(auto) = auto_discovered.as_ref() {
                match &result {
                    // `VideoPlayer::new` swallows an unreadable sidecar: say so instead.
                    Ok(player) if player.loaded_external_subtitle().is_none() => {
                        subtitle_warning =
                            Some(format!("Could not read subtitles from {}", auto.display()));
                    }
                    Err(_) => {
                        // A bad sidecar must never cost the video: reopen without it.
                        subtitle_warning = Some(format!(
                            "Could not read subtitles from {}; opening without them",
                            auto.display()
                        ));
                        result = open(initial_suburi.as_deref());
                    }
                    Ok(_) => {}
                }
            }

            MediaLoadResult::Video {
                request_id,
                path,
                result,
                subtitle_warning,
                worker_elapsed: started_at.elapsed(),
                upgrade_meta: prep_meta.get(),
            }
        }
    }
}

/// How far ahead of the live LQ playhead the paused HQ pipeline is prerolled.
const SOLO_UPGRADE_INITIAL_LEAD_SECS: f64 = 0.75;

/// Room the lead seek must leave before the end of the stream before it is treated as EOF.
const SOLO_UPGRADE_MIN_EOF_HEADROOM_SECS: f64 = 0.25;

/// Where the paused HQ pipeline waits when the lead would run past the end and the video loops.
const SOLO_UPGRADE_LOOP_START_SECS: f64 = 0.0;

/// Picks the lead seek target, parking at the loop start instead of running past the end.
/// Returns `(target_secs, wrapped_to_loop_start)`: durations <= 0.8 s count as unknown; within
/// `SOLO_UPGRADE_MIN_EOF_HEADROOM_SECS` of the end a looping video wraps to `LOOP_START_SECS`,
/// otherwise the target clamps to `duration - 0.15`.
fn solo_upgrade_target(
    duration_secs: Option<f64>,
    live_secs: f64,
    lead_secs: f64,
    video_loop: bool,
) -> (f64, bool) {
    let target = live_secs.max(0.0) + lead_secs;
    let Some(duration) = duration_secs.filter(|duration| *duration > 0.8) else {
        return (target.max(0.0), false);
    };
    if target < duration - SOLO_UPGRADE_MIN_EOF_HEADROOM_SECS {
        return (target.max(0.0), false);
    }
    if video_loop {
        (SOLO_UPGRADE_LOOP_START_SECS, true)
    } else {
        ((duration - 0.15).max(0.0), false)
    }
}

/// Preroll the upgrade pipeline on the worker thread: pause, wait for the paused preroll, then
/// seek to a lead ahead of the live LQ playhead so the UI only has to call `play_async`, never
/// seek. When LQ is paused, HQ parks on LQ's exact frame instead.
///
/// An adaptive retry (skipped after a loop-start wrap) runs when the seek, a user scrub during it
/// (epoch change), or LQ moving more than 0.25 s past the target left HQ too close to where LQ
/// is now: lead = clamp(seek_ms * 1.4 + 550, 750, 2500 ms). On a slow 4K GOP the seek itself
/// eats most of the lead. Returns `SOLO_UPGRADE_CANCELLED` once `sync` is cancelled.
fn prepare_deferred_solo_video_upgrade(
    player: &mut VideoPlayer,
    resume_position_secs: Option<f64>,
    sync: Option<&Arc<SoloVideoUpgradeSync>>,
    video_loop: bool,
) -> Result<SoloVideoUpgradePrepMeta, String> {
    let cancelled = || sync.is_some_and(|sync| sync.is_cancelled());

    player.pause()?;
    let _ = player.wait_for_paused_preroll(Duration::from_millis(500));
    player.update_duration();
    if cancelled() {
        return Err(SOLO_UPGRADE_CANCELLED.to_string());
    }

    let (mut live_pos, live_playing, epoch_0) =
        sync.map(|sync| sync.snapshot()).unwrap_or((None, false, 0));
    // The shared playhead is authoritative; the resume timestamp only fills its gap.
    if live_pos.is_none() {
        live_pos = resume_position_secs
            .filter(|secs| secs.is_finite() && *secs >= 0.0)
            .map(Duration::from_secs_f64);
    };
    let duration_secs = player.duration().map(|duration| duration.as_secs_f64());
    let live_secs = live_pos.map_or(0.0, |position| position.as_secs_f64());

    if !live_playing {
        if live_secs > 0.05 {
            let _ = player.seek_to_time_with_mode(live_secs, VideoSeekMode::Accurate);
        }
        let _ = player.wait_for_paused_preroll(Duration::from_millis(150));
        log_solo_upgrade_prep("paused", 0, 0.0, live_pos, None, false, 0);
        return Ok(SoloVideoUpgradePrepMeta {
            wrapped_to_loop_start: false,
            target_pts: live_pos,
        });
    }

    let (mut target, mut wrapped) = solo_upgrade_target(
        duration_secs,
        live_secs,
        SOLO_UPGRADE_INITIAL_LEAD_SECS,
        video_loop,
    );
    let seek_started = Instant::now();
    let _ = player.seek_to_time_with_mode(target, VideoSeekMode::Accurate);
    let mut seek_elapsed = seek_started.elapsed();
    let mut seeks = 1usize;
    if cancelled() {
        return Err(SOLO_UPGRADE_CANCELLED.to_string());
    }

    let (live_pos_1, live_playing_1, epoch_1) = sync
        .map(|sync| sync.snapshot())
        .unwrap_or((None, false, epoch_0));
    let live_secs_1 = live_pos_1.map_or(live_secs, |position| position.as_secs_f64());
    if !live_playing_1 {
        // The user paused while the seek ran: park HQ on their exact frame instead.
        let _ = player.seek_to_time_with_mode(live_secs_1, VideoSeekMode::Accurate);
        seeks += 1;
        target = live_secs_1;
        wrapped = false;
    } else if !wrapped && (epoch_1 != epoch_0 || target < live_secs_1 + 0.25) {
        // One adaptive retry: the seek spent most of the lead, or the user scrubbed LQ away.
        let lead = (seek_elapsed.as_secs_f64() * 1.4 + 0.55).clamp(0.75, 2.5);
        let (retry_target, retry_wrapped) =
            solo_upgrade_target(duration_secs, live_secs_1, lead, video_loop);
        let retry_started = Instant::now();
        let _ = player.seek_to_time_with_mode(retry_target, VideoSeekMode::Accurate);
        seek_elapsed += retry_started.elapsed();
        seeks += 1;
        target = retry_target;
        wrapped = retry_wrapped;
    }

    // A flushing seek primes the paused pipeline; wait once more only when it delivered nothing.
    if player.samples_delivered() == 0 {
        let _ = player.wait_for_paused_preroll(Duration::from_millis(150));
    }
    log_solo_upgrade_prep(
        "playing",
        seeks,
        seek_elapsed.as_secs_f64() * 1000.0,
        live_pos_1.or(live_pos),
        Some(target),
        wrapped,
        player.samples_delivered(),
    );
    Ok(SoloVideoUpgradePrepMeta {
        wrapped_to_loop_start: wrapped,
        target_pts: Some(Duration::from_secs_f64(target.max(0.0))),
    })
}

const SOLO_UPGRADE_CANCELLED: &str = "solo video upgrade cancelled";

#[allow(clippy::too_many_arguments)]
fn log_solo_upgrade_prep(
    mode: &str,
    seeks: usize,
    seek_ms: f64,
    live_pos: Option<Duration>,
    target: Option<f64>,
    wrapped: bool,
    samples: u64,
) {
    crate::diag::trace_lazy("solo-upgrade-worker", || {
        format!(
            "mode={mode} seeks={seeks} seek_ms={seek_ms:.1} live_ms={:.1} target_ms={:.1} wrapped={wrapped} samples={samples}",
            live_pos.map_or(-1.0, |position| position.as_secs_f64() * 1000.0),
            target.map_or(-1.0, |target| target * 1000.0),
        )
    });
}

/// Drains the queued solo-probe batch one request at a time; after each send, breaks out early
/// when a newer batch has replaced the rest (`latest_batch` becomes `Some`), and clears `busy`
/// under `latest_batch`'s lock once nothing is queued.
pub(crate) fn run_solo_probe_coordinator(
    latest_batch: Arc<Mutex<Option<Vec<SoloProbeRequest>>>>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    wake_rx: crossbeam_channel::Receiver<()>,
    result_tx: crossbeam_channel::Sender<SoloProbeResult>,
) {
    use std::sync::atomic::Ordering;

    while wake_rx.recv().is_ok() {
        loop {
            while wake_rx.try_recv().is_ok() {}

            let batch = {
                let mut latest = latest_batch.lock();
                match latest.take() {
                    Some(batch) => batch,
                    None => {
                        // Clear under the same lock `submit_batch`/`append_batch` use, so a
                        // batch queued right after this can never be left with busy=false.
                        busy.store(false, Ordering::Release);
                        break;
                    }
                }
            };

            for request in batch {
                let result = process_solo_probe_request(request);
                if result_tx.send(result).is_err() {
                    busy.store(false, Ordering::Release);
                    return;
                }

                if latest_batch.lock().is_some() {
                    // A newer window superseded the rest of this batch.
                    break;
                }
            }
        }
    }
}

pub(crate) fn process_solo_probe_request(request: SoloProbeRequest) -> SoloProbeResult {
    match request {
        SoloProbeRequest::Image {
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            texture_preload,
            metadata_options,
        } => SoloProbeResult::Image {
            cached: load_solo_probe_image_with_options(
                path.as_path(),
                max_texture_side,
                downscale_filter,
                gif_filter,
                &metadata_options,
                // Neighbour probe: a thumbnail-grade decode, so RAW may serve a preview.
                true,
            ),
            path,
            max_texture_side,
            texture_preload,
        },
        SoloProbeRequest::Dims {
            path,
            metadata_options,
        } => {
            let dims = crate::image_loader::probe_image_dim_info(&path, &metadata_options)
                .map(|info| (info.display_width, info.display_height));
            SoloProbeResult::Dims {
                path,
                options_mask: metadata_options.options_mask(),
                dims,
            }
        }
        SoloProbeRequest::Video {
            path,
            max_texture_side,
        } => SoloProbeResult::Video {
            thumbnail: crate::manga_loader::with_video_probe_gate(|| {
                extract_video_first_frame_thumbnail(path.as_path(), max_texture_side)
            })
            .flatten(),
            path,
        },
    }
}

pub(crate) fn run_folder_placeholder_preview_scan_worker(
    request_rx: crossbeam_channel::Receiver<FolderPlaceholderPreviewScanRequest>,
    result_tx: crossbeam_channel::Sender<FolderPlaceholderPreviewScanResult>,
) {
    pub(crate) const MAX_BATCH: usize = 24;

    let mut batch: Vec<FolderPlaceholderPreviewScanRequest> = Vec::with_capacity(MAX_BATCH);

    loop {
        let first = match request_rx.recv() {
            Ok(req) => req,
            Err(_) => return,
        };

        batch.clear();
        batch.push(first);

        while batch.len() < MAX_BATCH {
            match request_rx.try_recv() {
                Ok(req) => batch.push(req),
                Err(crossbeam_channel::TryRecvError::Empty)
                | Err(crossbeam_channel::TryRecvError::Disconnected) => break,
            }
        }

        batch.sort_by_key(|req| req.priority);

        for req in batch.drain(..) {
            let stamp = file_stamp_for_path(req.directory.as_path());
            let media_paths = ImageViewer::collect_folder_placeholder_preview_media_paths(
                req.directory.as_path(),
                req.max_count,
            );

            if result_tx
                .send(FolderPlaceholderPreviewScanResult::Ready {
                    directory: req.directory,
                    stamp,
                    media_paths,
                })
                .is_err()
            {
                return;
            }
        }
    }
}

/// Folder-placeholder thumbnail worker: one decode at a time, always the most visible card.
///
/// The queue is shared with the UI thread, which re-keys every card it paints to the top band
/// and demotes (or drops) the ones it stopped painting. Popping one item per iteration is what
/// lets the other worker join in on the very next card: a batch popped here could no longer be
/// reordered.
pub(crate) fn run_folder_placeholder_thumbnail_load_worker(
    scheduler: std::sync::Weak<WorkQueue<PathBuf, FolderPlaceholderThumbnailLoadRequest>>,
    wake_rx: crossbeam_channel::Receiver<()>,
    result_tx: crossbeam_channel::Sender<FolderPlaceholderThumbnailLoadResult>,
) {
    loop {
        // The viewer owns the queue; when it is gone the worker is done. Holding only a weak
        // reference is also what lets the parked `recv_timeout` below see the channel close.
        let Some(scheduler) = scheduler.upgrade() else {
            return;
        };

        let request = scheduler.pop_batch(1).into_iter().next();
        let Some(request) = request.map(|scheduled| scheduled.item) else {
            if !crate::work_queue::park_for_work(&wake_rx) {
                return;
            }
            continue;
        };

        // More cards are queued: hand the other worker a token so it joins in instead of
        // sleeping next to a non-empty queue.
        scheduler.wake_if_pending();

        let path = request.path;
        let result = load_folder_placeholder_thumbnail(
            path.as_path(),
            request.max_texture_side,
            request.downscale_filter,
            request.gif_filter,
            &request.metadata_options,
        )
        .map(FolderPlaceholderThumbnailLoadResult::Ready)
        .unwrap_or(FolderPlaceholderThumbnailLoadResult::Failed { path });

        if result_tx.send(result).is_err() {
            return;
        }
    }
}

pub(crate) fn load_solo_probe_image_with_options(
    path: &Path,
    max_texture_side: u32,
    downscale_filter: FilterType,
    gif_filter: FilterType,
    opts: &MetadataOptions,
    prefer_raw_thumbnail_or_scaled: bool,
) -> Option<CachedDecodedImage> {
    let stamp = file_stamp_for_path(path)?;

    // Thumbnail-grade load: one frame for every animated format. The full animation is loaded
    // separately when the media is actually shown.
    let mut image = LoadedImage::load_first_frame_thumbnail_with_options(
        path,
        Some(max_texture_side),
        downscale_filter,
        gif_filter,
        opts,
        prefer_raw_thumbnail_or_scaled,
    )
    .ok()?;
    image.reset_animation_to_first_frame();

    let stream_kind = LoadedImage::animation_stream_kind(path, Some(max_texture_side), opts);
    let frame = image.current_frame_data().clone();

    if frame.memory_bytes() > DECODED_IMAGE_CACHE_SKIP_ENTRY_BYTES {
        return None;
    }

    Some(CachedDecodedImage {
        stamp,
        first_frame: frame,
        original_width: image.original_width,
        original_height: image.original_height,
        stream_kind,
    })
}

pub(crate) fn load_folder_placeholder_thumbnail(
    path: &Path,
    max_texture_side: u32,
    downscale_filter: FilterType,
    gif_filter: FilterType,
    metadata_options: &MetadataOptions,
) -> Option<FolderPlaceholderThumbnailDecoded> {
    let stamp = file_stamp_for_path(path)?;
    let media_type = get_media_type(path)?;

    match media_type {
        MediaType::Image => {
            let animated_by_ext = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "gif" | "webp"))
                .unwrap_or(false);

            let cached = load_solo_probe_image_with_options(
                path,
                max_texture_side,
                downscale_filter,
                gif_filter,
                metadata_options,
                true,
            )?;
            let frame = cached.first_frame;
            let media_kind =
                if animated_by_ext || cached.stream_kind.is_some() || frame.delay_ms > 0 {
                    FolderPlaceholderThumbnailMediaKind::AnimatedImage
                } else {
                    FolderPlaceholderThumbnailMediaKind::StaticImage
                };

            let color_image = frame.color_image.unwrap_or_else(|| {
                crate::texture_upload::rgba_vec_to_color_image(
                    frame.width,
                    frame.height,
                    frame.pixels,
                )
            });

            Some(FolderPlaceholderThumbnailDecoded {
                path: path.to_path_buf(),
                stamp,
                color_image,
                width: frame.width,
                height: frame.height,
                media_kind,
            })
        }
        MediaType::Video => {
            // Placeholder video thumbnails can run alongside strip/masonry video probes: share
            // VIDEO_PROBE_GATE so the two do not multiply concurrent decodes on a saturated disk.
            let thumbnail = crate::manga_loader::with_video_probe_gate(|| {
                extract_video_first_frame_thumbnail(path, max_texture_side)
            })??;
            let color_image = thumbnail.color_image.unwrap_or_else(|| {
                crate::texture_upload::rgba_vec_to_color_image(
                    thumbnail.width,
                    thumbnail.height,
                    thumbnail.pixels,
                )
            });
            Some(FolderPlaceholderThumbnailDecoded {
                path: path.to_path_buf(),
                stamp,
                color_image,
                width: thumbnail.width,
                height: thumbnail.height,
                media_kind: FolderPlaceholderThumbnailMediaKind::Video,
            })
        }
    }
}

pub(crate) struct MangaFocusedVideoLoadRequest {
    pub(crate) request_id: u64,
    /// External subtitle sidecar the previous player loaded, carried across a reload.
    pub(crate) initial_suburi: Option<PathBuf>,
    /// No sidecar was carried over: find and attach the best one on disk.
    pub(crate) auto_discover_external_subtitle: bool,
    pub(crate) index: usize,
    pub(crate) path: PathBuf,
    pub(crate) muted: bool,
    pub(crate) initial_volume: f64,
    pub(crate) prefer_hardware_decode: bool,
    pub(crate) disable_hardware_decode: bool,
    pub(crate) enable_d3d12_decode: bool,
    pub(crate) prefer_zero_copy_gpu: bool,
    pub(crate) output_bounds: Option<(u32, u32)>,
    pub(crate) autoplay: bool,
    pub(crate) seamless_lod_refresh: bool,
    pub(crate) resume_position_secs: Option<f64>,
}

pub(crate) struct MangaFocusedVideoLoadResult {
    pub(crate) request_id: u64,
    pub(crate) index: usize,
    pub(crate) path: PathBuf,
    pub(crate) result: Result<VideoPlayer, String>,
    /// Non-fatal subtitle problem to surface once the player is installed.
    pub(crate) subtitle_warning: Option<String>,
    pub(crate) worker_elapsed: Duration,
    pub(crate) autoplay: bool,
    pub(crate) seamless_lod_refresh: bool,
}

pub(crate) struct MangaFocusedVideoLoadCoordinator {
    pub(crate) latest_request: Arc<Mutex<Option<MangaFocusedVideoLoadRequest>>>,
    pub(crate) wake_tx: crossbeam_channel::Sender<()>,
    pub(crate) result_rx: crossbeam_channel::Receiver<MangaFocusedVideoLoadResult>,
}

impl MangaFocusedVideoLoadCoordinator {
    pub(crate) fn new() -> Self {
        let latest_request: Arc<Mutex<Option<MangaFocusedVideoLoadRequest>>> =
            Arc::new(Mutex::new(None));
        let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
        let (result_tx, result_rx) = crossbeam_channel::bounded::<MangaFocusedVideoLoadResult>(8);

        let latest_request_worker = Arc::clone(&latest_request);
        crate::async_runtime::spawn_blocking_or_thread("manga-video-load-coordinator", move || {
            run_manga_focused_video_load_coordinator(latest_request_worker, wake_rx, result_tx);
        });

        Self {
            latest_request,
            wake_tx,
            result_rx,
        }
    }

    pub(crate) fn submit(&self, request: MangaFocusedVideoLoadRequest) {
        *self.latest_request.lock() = Some(request);
        let _ = self.wake_tx.try_send(());
    }

    pub(crate) fn cancel_pending(&self) {
        *self.latest_request.lock() = None;
    }

    pub(crate) fn try_recv(
        &self,
    ) -> Result<MangaFocusedVideoLoadResult, crossbeam_channel::TryRecvError> {
        self.result_rx.try_recv()
    }
}

pub(crate) fn run_manga_focused_video_load_coordinator(
    latest_request: Arc<Mutex<Option<MangaFocusedVideoLoadRequest>>>,
    wake_rx: crossbeam_channel::Receiver<()>,
    result_tx: crossbeam_channel::Sender<MangaFocusedVideoLoadResult>,
) {
    while wake_rx.recv().is_ok() {
        loop {
            while wake_rx.try_recv().is_ok() {}

            let Some(request) = latest_request.lock().take() else {
                break;
            };

            let result = process_manga_focused_video_load_request(request);
            if result_tx.send(result).is_err() {
                return;
            }

            if latest_request.lock().is_none() {
                break;
            }
        }
    }
}

pub(crate) fn process_manga_focused_video_load_request(
    request: MangaFocusedVideoLoadRequest,
) -> MangaFocusedVideoLoadResult {
    let started_at = Instant::now();

    let source_dimensions = cached_or_probe_video_dimensions(&request.path);
    let output_dimensions =
        video_output_dimensions_for_bounds(source_dimensions, request.output_bounds);
    let auto_discovered =
        if request.initial_suburi.is_none() && request.auto_discover_external_subtitle {
            ImageViewer::preferred_external_subtitle_for_video(&request.path)
        } else {
            None
        };
    let open = |subtitle: Option<&Path>| {
        create_video_player_with_fallback(
            &request.path,
            request.muted,
            request.initial_volume,
            request.prefer_hardware_decode,
            request.disable_hardware_decode,
            request.enable_d3d12_decode,
            request.prefer_zero_copy_gpu,
            source_dimensions,
            output_dimensions,
            subtitle,
            |player| {
                // Preroll in PAUSED so GStreamer decodes and queues the exact initial frame (frame 0
                // or the resume timestamp) with the playback clock frozen. The UI thread uploads that
                // prerolled frame and starts `play_async()` after Frame 0 paints so playback starts
                // cleanly from t=0 without jumping past early frames.
                player.pause()?;
                if let Some(seconds) = request.resume_position_secs {
                    let _ = player.seek_to_time_with_mode(seconds, VideoSeekMode::Accurate);
                }
                if !request.muted {
                    let _ = player.wait_for_paused_preroll(Duration::from_millis(150));
                }
                player.update_duration();
                Ok(())
            },
        )
    };

    let mut result = open(
        request
            .initial_suburi
            .as_deref()
            .or(auto_discovered.as_deref()),
    );
    let mut subtitle_warning = None;
    if let Some(auto) = auto_discovered.as_ref() {
        match &result {
            // `VideoPlayer::new` swallows an unreadable sidecar: say so instead.
            Ok(player) if player.loaded_external_subtitle().is_none() => {
                subtitle_warning =
                    Some(format!("Could not read subtitles from {}", auto.display()));
            }
            Err(_) => {
                // A bad sidecar must never cost the video: reopen without it.
                subtitle_warning = Some(format!(
                    "Could not read subtitles from {}; opening without them",
                    auto.display()
                ));
                result = open(request.initial_suburi.as_deref());
            }
            Ok(_) => {}
        }
    }

    MangaFocusedVideoLoadResult {
        request_id: request.request_id,
        index: request.index,
        path: request.path,
        result,
        subtitle_warning,
        worker_elapsed: started_at.elapsed(),
        autoplay: request.autoplay,
        seamless_lod_refresh: request.seamless_lod_refresh,
    }
}

pub(crate) struct StashPreviewLoadRequest {
    pub(crate) request_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) muted: bool,
    pub(crate) initial_volume: f64,
    pub(crate) prefer_hardware_decode: bool,
    pub(crate) disable_hardware_decode: bool,
    pub(crate) enable_d3d12_decode: bool,
    pub(crate) prefer_zero_copy_gpu: bool,
    pub(crate) output_bounds: Option<(u32, u32)>,
}

pub(crate) struct StashPreviewLoadResult {
    pub(crate) request_id: u64,
    pub(crate) path: PathBuf,
    pub(crate) result: Result<VideoPlayer, String>,
}

/// Latest-only queue for the single stash hover-preview player.
///
/// Creating a GStreamer player takes seconds, so it never runs on the UI thread: the newest
/// request wins, and a result whose tile is no longer hovered is discarded by the caller.
pub(crate) struct StashPreviewPlayerCoordinator {
    latest_request: Arc<Mutex<Option<StashPreviewLoadRequest>>>,
    wake_tx: crossbeam_channel::Sender<()>,
    result_rx: crossbeam_channel::Receiver<StashPreviewLoadResult>,
}

impl StashPreviewPlayerCoordinator {
    pub(crate) fn new() -> Self {
        let latest_request: Arc<Mutex<Option<StashPreviewLoadRequest>>> =
            Arc::new(Mutex::new(None));
        let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
        let (result_tx, result_rx) = crossbeam_channel::bounded::<StashPreviewLoadResult>(4);

        let latest_request_worker = Arc::clone(&latest_request);
        crate::async_runtime::spawn_blocking_or_thread("stash-preview-player", move || {
            run_stash_preview_player_coordinator(latest_request_worker, wake_rx, result_tx);
        });

        Self {
            latest_request,
            wake_tx,
            result_rx,
        }
    }

    pub(crate) fn submit(&self, request: StashPreviewLoadRequest) {
        *self.latest_request.lock() = Some(request);
        let _ = self.wake_tx.try_send(());
    }

    pub(crate) fn try_recv(
        &self,
    ) -> Result<StashPreviewLoadResult, crossbeam_channel::TryRecvError> {
        self.result_rx.try_recv()
    }
}

pub(crate) fn run_stash_preview_player_coordinator(
    latest_request: Arc<Mutex<Option<StashPreviewLoadRequest>>>,
    wake_rx: crossbeam_channel::Receiver<()>,
    result_tx: crossbeam_channel::Sender<StashPreviewLoadResult>,
) {
    while wake_rx.recv().is_ok() {
        loop {
            while wake_rx.try_recv().is_ok() {}

            let Some(request) = latest_request.lock().take() else {
                break;
            };

            let result = process_stash_preview_load_request(request);
            if result_tx.send(result).is_err() {
                return;
            }

            if latest_request.lock().is_none() {
                break;
            }
        }
    }
}

pub(crate) fn process_stash_preview_load_request(
    request: StashPreviewLoadRequest,
) -> StashPreviewLoadResult {
    let source_dimensions = cached_or_probe_video_dimensions(&request.path);
    let output_dimensions =
        video_output_dimensions_for_bounds(source_dimensions, request.output_bounds);
    let result = create_video_player_with_fallback(
        &request.path,
        request.muted,
        request.initial_volume,
        request.prefer_hardware_decode,
        request.disable_hardware_decode,
        request.enable_d3d12_decode,
        request.prefer_zero_copy_gpu,
        source_dimensions,
        output_dimensions,
        None,
        |player| {
            player.play()?;
            Ok(())
        },
    );

    StashPreviewLoadResult {
        request_id: request.request_id,
        path: request.path,
        result,
    }
}
