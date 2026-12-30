//! Player construction, one-time GStreamer init and the background text-branch rebuild.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image_simd::u16x8;
use parking_lot::Mutex;
use rayon::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// One heavy subtitle rebuild at a time (each builds, prerolls and starts a pipeline), so a burst
/// of picks cannot stack decoders; a superseded rebuild drops the gate at its next cancel check.
static SUBTITLE_REBUILD_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What a superseded rebuild returns. Not timeout-like on purpose: the fallback ladder treats
/// other errors as final, so a cancelled attempt is never retried and never demotes a decoder.
const REBUILD_CANCELLED: &str = "The subtitle rebuild was superseded by a newer choice";

/// Windows zero-copy backend: `None` unless `prefer_zero_copy_gpu && !disable_hardware_decode`.
/// D3D12 when `enable_d3d12_decode` is set and `d3d12upload`/`d3d12convert` + [`d3d12_memory_api`]
/// exist; else D3D11 when its factories + [`d3d11_memory_api`] exist; off Windows always `None`.
/// `output_dimensions` is unused (native and fixed-output caps both work).
pub(crate) fn select_zero_copy_backend(
    prefer_zero_copy_gpu: bool,
    _output_dimensions: Option<(u32, u32)>,
    disable_hardware_decode: bool,
    enable_d3d12_decode: bool,
) -> Option<SharedGpuBackend> {
    #[cfg(target_os = "windows")]
    {
        if !prefer_zero_copy_gpu || disable_hardware_decode {
            return None;
        }
        if enable_d3d12_decode
            && gst::ElementFactory::find("d3d12upload").is_some()
            && gst::ElementFactory::find("d3d12convert").is_some()
            && d3d12_memory_api().is_some()
        {
            return Some(SharedGpuBackend::D3D12);
        }
        if gst::ElementFactory::find("d3d11upload").is_some()
            && gst::ElementFactory::find("d3d11convert").is_some()
            && d3d11_memory_api().is_some()
        {
            return Some(SharedGpuBackend::D3D11);
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (
            prefer_zero_copy_gpu,
            _output_dimensions,
            disable_hardware_decode,
            enable_d3d12_decode,
        );
        None
    }
}

/// Appsink caps string for video playback.
///
/// Fixed output dims (> 0): `BGRA` in D3D12/D3D11 memory at `w x h` when a zero-copy backend is
/// given, else `RGBA` at those dims (no NV12 variant). Native (`None`): zero-copy `BGRA` first
/// (when given), then CPU `{ NV12, RGBA }` -- one structure so `videoconvert` keeps alpha in
/// `RGBA` while YUV skips CPU conversion and limited-range expansion.
///
/// Omits `colorimetry=sRGB` on RGBA caps so `videoconvert` preserves BT.709 transfer parity
/// (`1:1:5:1`) with NV12 and D3D12/D3D11 GPU conversion instead of a darkening sRGB transfer.
pub(crate) fn build_video_appsink_caps_string_with_zero_copy(
    output_dimensions: Option<(u32, u32)>,
    zero_copy_backend: Option<SharedGpuBackend>,
) -> String {
    match (output_dimensions, zero_copy_backend) {
        (Some((width, height)), Some(SharedGpuBackend::D3D12)) if width > 0 && height > 0 => {
            format!(
                "video/x-raw(memory:D3D12Memory),format=(string)BGRA,width={},height={},pixel-aspect-ratio=1/1;video/x-raw,format=RGBA,width={},height={},pixel-aspect-ratio=1/1",
                width, height, width, height
            )
        }
        (Some((width, height)), Some(SharedGpuBackend::D3D11)) if width > 0 && height > 0 => {
            format!(
                "video/x-raw(memory:D3D11Memory),format=(string)BGRA,width={},height={},pixel-aspect-ratio=1/1;video/x-raw,format=RGBA,width={},height={},pixel-aspect-ratio=1/1",
                width, height, width, height
            )
        }
        (Some((width, height)), None) if width > 0 && height > 0 => format!(
            "video/x-raw,format=RGBA,width={},height={},pixel-aspect-ratio=1/1",
            width, height
        ),
        (_, Some(SharedGpuBackend::D3D12)) => {
            "video/x-raw(memory:D3D12Memory),format=(string)BGRA;video/x-raw,format=(string){ NV12, RGBA }"
                .to_string()
        }
        (_, Some(SharedGpuBackend::D3D11)) => {
            "video/x-raw(memory:D3D11Memory),format=(string)BGRA;video/x-raw,format=(string){ NV12, RGBA }"
                .to_string()
        }
        (_, None) => "video/x-raw,format=(string){ NV12, RGBA }".to_string(),
    }
}

/// `#[cfg(test)]` wrapper: [`build_video_appsink_caps_string_with_zero_copy`] with no GPU
/// backend.
#[cfg(test)]
pub(crate) fn build_video_appsink_caps_string(output_dimensions: Option<(u32, u32)>) -> String {
    build_video_appsink_caps_string_with_zero_copy(output_dimensions, None)
}

/// Builds parsed GStreamer [`gst::Caps`] for the playback appsink with optional zero-copy GPU preference.
pub(crate) fn build_video_appsink_caps_with_zero_copy(
    output_dimensions: Option<(u32, u32)>,
    zero_copy_backend: Option<SharedGpuBackend>,
) -> Result<gst::Caps, String> {
    let caps_string =
        build_video_appsink_caps_string_with_zero_copy(output_dimensions, zero_copy_backend);
    gst::Caps::from_str(&caps_string).map_err(|e| format!("Failed to create video caps: {}", e))
}

/// Builds parsed GStreamer [`gst::Caps`] for the playback appsink with no zero-copy backend.
pub(crate) fn build_video_appsink_caps(
    output_dimensions: Option<(u32, u32)>,
) -> Result<gst::Caps, String> {
    build_video_appsink_caps_with_zero_copy(output_dimensions, None)
}

/// Configures playbin's internal `deinterlace` element: `mode=auto` keeps progressive streams
/// bit-exact and skips interlaced caps it cannot handle; `yadif` matches ffmpeg's `yadif=0:-1:0`;
/// `fields=top` keeps 1:1 output cadence instead of doubling frames (`fields=all`/`fields=auto`).
pub(crate) fn configure_deinterlace_element(element: &gst::Element) {
    let is_deinterlace = element
        .factory()
        .is_some_and(|factory| factory.name().as_str() == "deinterlace");
    if !is_deinterlace {
        return;
    }
    set_deinterlace_property_from_str(element, "mode", "auto");
    set_deinterlace_property_from_str(element, "method", "yadif");
    set_deinterlace_property_from_str(element, "fields", "top");
}

/// Set an enum property by nick only when exposed and the installed plugin's enum knows the nick.
fn set_deinterlace_property_from_str(element: &gst::Element, name: &str, value: &str) {
    if !element.has_property(name, None) {
        return;
    }
    let Some(pspec) = element.find_property(name) else {
        return;
    };
    let Some(enum_class) = gst::glib::EnumClass::with_type(pspec.value_type()) else {
        return;
    };
    if enum_class.value_by_nick(value).is_none() {
        return;
    }
    element.set_property_from_str(name, value);
}

/// Build the `upload ! convert ! appsink` bin for `backend` with the zero-copy appsink caps;
/// `None` when element creation, `add_many` or `link_many` fails (caller resets the caps).
fn try_build_zero_copy_video_bin(
    backend: SharedGpuBackend,
    output_dimensions: Option<(u32, u32)>,
    appsink: &gst_app::AppSink,
) -> Option<(gst::Bin, gst::Element)> {
    let (upload_name, convert_name) = match backend {
        SharedGpuBackend::D3D12 => ("d3d12upload", "d3d12convert"),
        SharedGpuBackend::D3D11 => ("d3d11upload", "d3d11convert"),
    };
    let caps = build_video_appsink_caps_with_zero_copy(output_dimensions, Some(backend)).ok()?;
    let upload = gst::ElementFactory::make(upload_name).build().ok()?;
    let convert = gst::ElementFactory::make(convert_name).build().ok()?;
    if convert.find_property("add-borders").is_some() {
        convert.set_property("add-borders", false);
    }
    if convert.find_property("video-direction").is_some() {
        convert.set_property_from_str("video-direction", "auto");
    }
    let bin = gst::Bin::new();
    appsink.set_caps(Some(&caps));
    if bin
        .add_many([&upload, &convert, appsink.upcast_ref()])
        .is_err()
    {
        return None;
    }
    if gst::Element::link_many([&upload, &convert, appsink.upcast_ref()]).is_err() {
        let _ = bin.remove_many([&upload, &convert, appsink.upcast_ref()]);
        return None;
    }
    Some((bin, upload))
}

/// Keyframe index for decode-through seeks (ns, stream time, sorted): Matroska Cues (mkv/webm)
/// and MP4 `stss` (mp4/m4v/mov) name every keyframe in milliseconds; unsupported containers or
/// unreadable indices fall back to an empty index instead of failing playback.
pub(crate) fn load_seek_keyframes_ns(path: &Path) -> Arc<Vec<u64>> {
    Arc::new(match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("mkv") || ext.eq_ignore_ascii_case("webm") => {
            matroska_video_keyframe_times_ns(path)
        }
        Some(ext)
            if ext.eq_ignore_ascii_case("mp4")
                || ext.eq_ignore_ascii_case("m4v")
                || ext.eq_ignore_ascii_case("mov") =>
        {
            mp4_video_keyframe_times_ns(path)
        }
        _ => Vec::new(),
    })
}

impl VideoPlayer {
    /// One-time process-wide GStreamer init, cached in `GST_INIT_RESULT`: fails without the runtime
    /// DLLs; configures the Windows env and pending decoder preference before `gst::init()`;
    /// re-applies the AV1 stability rank on live factories (a probe worker may have initialized
    /// first); errors when neither `playbin` nor `playbin3` is available.
    pub(crate) fn ensure_init() -> Result<(), String> {
        if !gstreamer_runtime_available() {
            return Err(
                "GStreamer runtime was not found. Video playback is unavailable on this system."
                    .to_string(),
            );
        }

        static GST_INIT_RESULT: OnceLock<Result<(), String>> = OnceLock::new();
        GST_INIT_RESULT
            .get_or_init(|| {
                #[cfg(target_os = "windows")]
                configure_gstreamer_env_windows();
                apply_pending_decoder_preference_before_gst_init();

                gst::init()
                    .map_err(|e| format!("Failed to initialize GStreamer: {}", e))
                    .and_then(|_| {
                        // GST_PLUGIN_FEATURE_RANK may have been applied after an earlier
                        // gst::init() (probe workers): re-apply the AV1 stability demotion on
                        // the live factories regardless of init order.
                        apply_av1_decoder_stability_ranks();

                        // Early actionable error if playback elements are missing (still tried
                        // again by name at pipeline creation).
                        let has_playbin = gst::ElementFactory::find("playbin").is_some()
                            || gst::ElementFactory::find("playbin3").is_some();
                        if has_playbin {
                            Ok(())
                        } else {
                            Err("GStreamer initialized, but neither `playbin` nor `playbin3` is available. This usually means the playback plugins (gst-plugins-base) were not found/loaded. Verify your GStreamer *runtime* install and plugin paths.".to_string())
                        }
                    })
            })
            .clone()
    }

    /// Start a replacement pipeline for an `Embedded` pick that needs a live text branch, off the
    /// UI thread; early return when a rebuild for the same target is pending or
    /// [`VideoPlayer::needs_subtitle_rebuild`] says no (`Off`, sidecars, app-drawn text never do).
    ///
    /// The replacement is created, prerolled and handed this player's track selection before it
    /// is seeked and started on `riv-video-rebuild`, while this pipeline keeps playing until
    /// [`VideoPlayer::poll_pending_subtitle_rebuild`] swaps it in. A later call supersedes an
    /// earlier one (dropping the pending handle sets cancel), and the stale replacement is dropped
    /// on its own thread.
    pub(crate) fn rebuild_for_subtitle_selection(
        &mut self,
        target_subtitle: VideoSubtitleSelection,
    ) -> Result<(), String> {
        let params = self.rebuild_create_params();
        // Same target already pending: reused. Any other pending rebuild is superseded: dropping
        // it sets its cancel flag so its thread stops at its next checkpoint.
        let pending = self.pending_subtitle_rebuild.take();
        if pending
            .as_ref()
            .is_some_and(|pending| pending.target_subtitle == target_subtitle)
        {
            self.pending_subtitle_rebuild = pending;
            return Ok(());
        }
        // Already satisfies the target with a live text branch; `Off`/`External` never rebuild.
        if !self.needs_subtitle_rebuild(&target_subtitle) {
            return Ok(());
        }

        let position = self.displayed_position();
        let selection = self.track_selection_snapshot();
        let playing = self.is_playing;
        let thread_target = target_subtitle.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = Arc::clone(&cancel);
        let (sender, result) = crossbeam_channel::bounded(1);

        std::thread::Builder::new()
            .name("riv-video-rebuild".to_string())
            .spawn(move || {
                let cancelled = || thread_cancel.load(Ordering::Acquire);
                // `None` = superseded: nothing is sent, and whatever was built is dropped here.
                let built = (|| -> Option<Result<VideoPlayer, String>> {
                    if cancelled() {
                        return None;
                    }
                    // Serialized with every other rebuild: one heavy pipeline prerolls at a time.
                    let _gate = SUBTITLE_REBUILD_GATE
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if cancelled() {
                        return None;
                    }
                    let start = |replacement: &mut VideoPlayer| -> Result<(), String> {
                        if cancelled() {
                            return Err(REBUILD_CANCELLED.to_string());
                        }
                        // Preroll first: the seek needs streams.
                        replacement.pause()?;
                        let _ = replacement.wait_for_paused_preroll(Duration::from_millis(500));
                        replacement.update_duration();
                        if cancelled() {
                            return Err(REBUILD_CANCELLED.to_string());
                        }
                        // Inline and before the seek: playbin applies the selection once its text
                        // branch is up; one after a paused seek can leave it with no text output.
                        replacement.apply_track_selection_snapshot_sync(
                            &VideoTrackSelectionSnapshot {
                                audio: selection.audio,
                                subtitle: thread_target.clone(),
                            },
                        )?;
                        if cancelled() {
                            return Err(REBUILD_CANCELLED.to_string());
                        }
                        if let Some(position) =
                            position.filter(|position| position.as_secs_f64() > 0.001)
                        {
                            replacement.seek_to_time_with_mode(
                                position.as_secs_f64(),
                                VideoSeekMode::Accurate,
                            )?;
                            let _ = replacement.wait_for_paused_preroll(Duration::from_millis(250));
                        }
                        if cancelled() {
                            return Err(REBUILD_CANCELLED.to_string());
                        }
                        if playing {
                            replacement.play()?;
                        }
                        Ok(())
                    };
                    // Same decoder ladder as a normal load: text recovery must not give up early.
                    let created = create_video_player_with_fallback(
                        &params.path,
                        params.muted,
                        params.initial_volume,
                        params.prefer_hardware_decode,
                        params.disable_hardware_decode,
                        params.enable_d3d12_decode,
                        params.prefer_zero_copy_gpu,
                        params.source_dimensions,
                        params.output_dimensions,
                        None,
                        start,
                    );
                    // Cancellation wins over the ladder: a superseded rebuild surfaces no error.
                    if cancelled() {
                        return None;
                    }
                    Some(created)
                })();
                if let Some(built) = built {
                    // A superseded rebuild finds no receiver: its replacement is dropped here.
                    let _ = sender.send(built);
                }
            })
            .map_err(|err| format!("Failed to start the subtitle rebuild: {}", err))?;

        self.pending_subtitle_rebuild = Some(PendingSubtitleRebuild {
            target_subtitle,
            result,
            cancel,
        });
        Ok(())
    }

    /// Swap in the replacement a background rebuild finished, if ready.
    ///
    /// Called once per frame (the swap never happens at the click that started it, so failures
    /// surface here). `Ok(true)` means a replacement landed and the caller should repaint; live
    /// volume, mute, play state and audio track carry over since they can change during the rebuild.
    pub fn poll_pending_subtitle_rebuild(&mut self) -> Result<bool, String> {
        let Some(pending) = self.pending_subtitle_rebuild.as_ref() else {
            return Ok(false);
        };
        let built = match pending.result.try_recv() {
            Ok(built) => built,
            Err(crossbeam_channel::TryRecvError::Empty) => return Ok(false),
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.pending_subtitle_rebuild = None;
                return Err("The subtitle rebuild stopped without a player".to_string());
            }
        };
        self.pending_subtitle_rebuild = None;
        let mut replacement = built?;

        // Captured at rebuild start; newer changes belong to the pinned picture through the swap.
        replacement.set_volume(self.volume);
        replacement.set_muted(self.is_muted);
        let mut audio_error = None;
        if replacement.current_audio_selection() != self.audio_selection {
            audio_error = replacement.set_audio_selection(self.audio_selection).err();
        }
        // Queued, never awaited: this runs on the UI thread.
        if self.is_playing && !replacement.is_playing() {
            replacement.play_async();
        } else if !self.is_playing && replacement.is_playing() {
            replacement.pause_async();
        }

        // KNOWN GAP: the replacement sits at the position the rebuild captured, so a seek made
        // while it ran is lost; re-seek here once a rebuild can outlast a user seek. The outgoing
        // pipeline tears its threads down on drop; the fresh state clears a wedged one.
        *self = replacement;
        if let Some(err) = audio_error {
            // The swap succeeded: the audio pick failed on the new pipeline, a transient notice
            // (`queue_video_notice` this frame), not a failed rebuild; `Ok(true)` still repaints.
            self.runtime_error = Some(err);
        }
        Ok(true)
    }

    /// Whether a background text-branch rebuild is still running (the UI keeps repainting for it).
    pub fn has_pending_subtitle_rebuild(&self) -> bool {
        self.pending_subtitle_rebuild.is_some()
    }

    /// [`VideoPlayer::create_params`] with the live volume/mute, so a rebuild right after
    /// `set_volume`/`set_muted` does not reset them to what this pipeline started with.
    pub(crate) fn rebuild_create_params(&self) -> VideoCreateParams {
        let mut params = self.create_params.clone();
        params.muted = self.is_muted;
        params.initial_volume = self.volume;
        params
    }

    /// Create a new video player for the given file. `initial_suburi` is an external subtitle
    /// sidecar, parsed here and drawn from cues (`playbin` never gets a `suburi`, see [`subtitles`]);
    /// an unreadable sidecar is logged and left unselected instead of failing the video.
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(
        path: &Path,
        muted: bool,
        initial_volume: f64,
        prefer_hardware_decode: bool,
        disable_hardware_decode: bool,
        enable_d3d12_decode: bool,
        prefer_zero_copy_gpu: bool,
        source_dimensions: Option<(u32, u32)>,
        output_dimensions: Option<(u32, u32)>,
        initial_suburi: Option<&Path>,
    ) -> Result<Self, String> {
        Self::new_with_keyframes(
            path,
            muted,
            initial_volume,
            prefer_hardware_decode,
            disable_hardware_decode,
            enable_d3d12_decode,
            prefer_zero_copy_gpu,
            source_dimensions,
            output_dimensions,
            initial_suburi,
            load_seek_keyframes_ns(path),
        )
    }

    /// [`VideoPlayer::new`] with the container's keyframe index supplied by the caller, so a
    /// decoder-fallback retry loop parses it once instead of once per attempt.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_keyframes(
        path: &Path,
        muted: bool,
        initial_volume: f64,
        prefer_hardware_decode: bool,
        disable_hardware_decode: bool,
        enable_d3d12_decode: bool,
        prefer_zero_copy_gpu: bool,
        source_dimensions: Option<(u32, u32)>,
        output_dimensions: Option<(u32, u32)>,
        initial_suburi: Option<&Path>,
        seek_keyframes_ns: Arc<Vec<u64>>,
    ) -> Result<Self, String> {
        // Nested boxes overflow qtdemux's stack before a bus error: refuse before a pipeline exists.
        reject_pathological_container(path)?;
        apply_decoder_preference_windows(
            prefer_hardware_decode,
            disable_hardware_decode,
            enable_d3d12_decode,
        );
        Self::ensure_init()?;

        // Start the embedded-text scan before the pipeline so its header (track order, codecs) is
        // ready by the first pick; reads headers and subtitle payloads, skipping media with seeks.
        let embedded_subtitle_cache = EmbeddedSubtitleCache::start(path);

        // External subtitles are parsed and drawn by the app, never handed to `playbin` as a
        // `suburi` (`subparse`/`streamsynchronizer` shifted them against the video clock, and a
        // switch meant rebuilding); an unreadable sidecar must not cost the video.
        let initial_external =
            initial_suburi.and_then(|path| match subtitles::parse_subtitle_file(path) {
                Ok(track) => Some((path.to_path_buf(), Arc::new(track))),
                Err(err) => {
                    crate::diag::trace("video-subtitles", &err);
                    None
                }
            });

        // file:// URI via `filename_to_uri` (encodes spaces); a raw `file://` string is not a URI.
        let uri = gst::glib::filename_to_uri(path, None)
            .map_err(|e| format!("Failed to build file URI for {:?}: {}", path, e))?
            .to_string();
        let is_local_file = uri.starts_with("file://");

        // Create the pipeline. Prefer legacy `playbin` (stable track-selection properties with our
        // selector flow); fall back to `playbin3` only when it is the only option.
        let playbin = match gst::ElementFactory::make("playbin")
            .name("playbin")
            .property("uri", &uri)
            .build()
        {
            Ok(p) => p,
            Err(e_playbin) => {
                match gst::ElementFactory::make("playbin3")
                    .name("playbin")
                    .property("uri", &uri)
                    .build()
                {
                    Ok(p) => p,
                    Err(e_playbin3) => {
                        return Err(format!(
                            "Failed to create video pipeline. Tried `playbin` ({}) and `playbin3` ({}). \
Ensure your GStreamer installation includes the playback elements (usually from gst-plugins-base).",
                            e_playbin, e_playbin3
                        ));
                    }
                }
            }
        };

        // playsink inserts its own `deinterlace` element in the video bin; configure it as created.
        playbin.connect("element-setup", false, |values| {
            if let Some(element) = values
                .get(1)
                .and_then(|value| value.get::<gst::Element>().ok())
            {
                configure_deinterlace_element(&element);
            }
            None
        });
        configure_local_file_playback_buffering(&playbin, uri.as_str());
        configure_local_file_source_read_behavior(&playbin, uri.as_str());

        // Embedded text is app-drawn from parsed cues whenever the container can be scanned sparsely
        // (and always with a sidecar selected); playbin's own text output would double-render and
        // cost a flush seek per switch.
        if initial_external.is_some() || container_supports_sparse_subtitle_extraction(path) {
            disable_playbin_flags(playbin.upcast_ref(), PLAY_FLAG_TEXT);
        }

        let pipeline = playbin
            .downcast::<gst::Pipeline>()
            .map_err(|_| "Failed to cast to Pipeline")?;

        let state = Arc::new(VideoState {
            frame_queue: Mutex::new(VecDeque::with_capacity(DEFAULT_FRAME_QUEUE_CAPACITY)),
            frame_queue_capacity: AtomicUsize::new(DEFAULT_FRAME_QUEUE_CAPACITY),
            buffer_pool: ArrayQueue::new(FRAME_BUFFER_POOL_CAPACITY),
            video_width: AtomicU32::new(0),
            video_height: AtomicU32::new(0),
            wedged: AtomicBool::new(false),
            sync_seek_in_progress: AtomicUsize::new(0),
            control_seek_active: AtomicBool::new(false),
            control_track_switch_active: AtomicBool::new(false),
            queued_seek: AtomicBool::new(false),
            queued_track_switch: AtomicBool::new(false),
            seek_frame_primed: AtomicBool::new(false),
            needs_range_expand: AtomicI8::new(RANGE_EXPAND_UNKNOWN),
            samples: AtomicU64::new(0),
            d3d11_sync_fence: Mutex::new(None),
            seek_keyframes_ns,
            seek_generation: AtomicU64::new(0),
            eos_seen: AtomicBool::new(false),
            pending_resume_after_seek: AtomicBool::new(false),
            seek_decode_gate_attached: true,
            seek_decode_gate: Mutex::new(SeekDecodeGate::default()),
        });

        // Create appsink for video frames. On Windows with zero-copy preferred (and hardware decode
        // on), prefer D3D12 (or D3D11) zero-copy BGRA frames, fixed dims included; else the
        // `videoconvert` bin below (`NV12; RGBA` native, `RGBA` at fixed dims).
        let zero_copy_backend = select_zero_copy_backend(
            prefer_zero_copy_gpu,
            output_dimensions,
            disable_hardware_decode,
            enable_d3d12_decode,
        );
        let fallback_caps = build_video_appsink_caps(output_dimensions)?;
        let appsink = gst_app::AppSink::builder()
            .name("videosink")
            .caps(&fallback_caps)
            .max_buffers(APPSINK_MAX_BUFFERS)
            .drop(true)
            .wait_on_eos(false)
            .enable_last_sample(false)
            .qos(false)
            .sync(true)
            .build();
        appsink.set_drop_out_of_segment(true);

        // Zero-copy sink bin first (D3D12, then D3D11 if that fails); on element-creation or
        // linking failure revert to the non-zero-copy `videoconvert` sink bin.
        let zero_copy_bin = zero_copy_backend.and_then(|backend| {
            try_build_zero_copy_video_bin(backend, output_dimensions, &appsink).or_else(|| {
                if backend == SharedGpuBackend::D3D12
                    && gst::ElementFactory::find("d3d11upload").is_some()
                    && gst::ElementFactory::find("d3d11convert").is_some()
                    && d3d11_memory_api().is_some()
                {
                    try_build_zero_copy_video_bin(
                        SharedGpuBackend::D3D11,
                        output_dimensions,
                        &appsink,
                    )
                } else {
                    None
                }
            })
        });

        let (video_bin, first_video_element) = if let Some(pair) = zero_copy_bin {
            pair
        } else {
            appsink.set_caps(Some(&fallback_caps));
            let bin = gst::Bin::new();
            let videoconvert = gst::ElementFactory::make("videoconvert")
                .build()
                .map_err(|e| format!("Failed to create videoconvert: {}", e))?;

            let first = if output_dimensions.is_some() {
                let videoscale = gst::ElementFactory::make("videoscale")
                    .build()
                    .map_err(|e| format!("Failed to create videoscale: {}", e))?;

                bin.add_many([&videoscale, &videoconvert, appsink.upcast_ref()])
                    .map_err(|e| format!("Failed to add elements to bin: {}", e))?;

                gst::Element::link_many([&videoscale, &videoconvert, appsink.upcast_ref()])
                    .map_err(|e| format!("Failed to link video elements: {}", e))?;

                videoscale
            } else {
                bin.add_many([&videoconvert, appsink.upcast_ref()])
                    .map_err(|e| format!("Failed to add elements to bin: {}", e))?;

                gst::Element::link_many([&videoconvert, appsink.upcast_ref()])
                    .map_err(|e| format!("Failed to link video elements: {}", e))?;

                videoconvert
            };
            (bin, first)
        };

        let pad = first_video_element
            .static_pad("sink")
            .ok_or("Failed to get sink pad")?;
        let ghost_pad = gst::GhostPad::with_target(&pad)
            .map_err(|e| format!("Failed to create ghost pad: {}", e))?;
        ghost_pad
            .set_active(true)
            .map_err(|e| format!("Failed to activate ghost pad: {}", e))?;
        video_bin
            .add_pad(&ghost_pad)
            .map_err(|e| format!("Failed to add ghost pad: {}", e))?;
        // Downstream-only decode-through gate: rewrite the segment and drop pre-target buffers
        // before the video bin's converter/appsink ever sees them.
        attach_seek_decode_probe(ghost_pad.upcast_ref::<gst::Pad>(), Arc::clone(&state), true);

        pipeline.set_property("video-sink", &video_bin);

        // `volume` is optional: without it playbin's own default audio sink is left in place.
        let volume = gst::ElementFactory::make("volume")
            .name("volume")
            .build()
            .ok();

        if let Some(ref vol) = volume {
            let audio_bin = gst::Bin::new();
            let audioconvert = gst::ElementFactory::make("audioconvert")
                .build()
                .map_err(|e| format!("Failed to create audioconvert: {}", e))?;
            let audioresample = gst::ElementFactory::make("audioresample")
                .build()
                .map_err(|e| format!("Failed to create audioresample: {}", e))?;
            let audiosink = gst::ElementFactory::make("autoaudiosink")
                .build()
                .map_err(|e| format!("Failed to create audiosink: {}", e))?;

            audio_bin
                .add_many([&audioconvert, &audioresample, vol, &audiosink])
                .map_err(|e| format!("Failed to add audio elements to bin: {}", e))?;
            gst::Element::link_many([&audioconvert, &audioresample, vol, &audiosink])
                .map_err(|e| format!("Failed to link audio elements: {}", e))?;

            let audio_pad = audioconvert
                .static_pad("sink")
                .ok_or("Failed to get audio sink pad")?;
            let audio_ghost_pad = gst::GhostPad::with_target(&audio_pad)
                .map_err(|e| format!("Failed to create audio ghost pad: {}", e))?;
            audio_ghost_pad
                .set_active(true)
                .map_err(|e| format!("Failed to activate audio ghost pad: {}", e))?;
            audio_bin
                .add_pad(&audio_ghost_pad)
                .map_err(|e| format!("Failed to add audio ghost pad: {}", e))?;
            attach_seek_decode_probe(
                audio_ghost_pad.upcast_ref::<gst::Pad>(),
                Arc::clone(&state),
                false,
            );

            pipeline.set_property("audio-sink", &audio_bin);
        }

        // PAUSED playbin/appsink delivers the next frame as a preroll (`new_preroll`), playing as a
        // sample (`new_sample`); handle both so a paused seek shows the exact frame.
        let state_clone = Arc::clone(&state);
        let state_clone_preroll = Arc::clone(&state);
        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if !state_clone.seek_in_progress() {
                        process_video_sample(sample, state_clone.as_ref());
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .new_preroll(move |sink| {
                    // Not gated on `seek_in_progress`: the post-seek target frame arrives as a
                    // preroll while the seek window is open, so dropping it here would leave the
                    // old frame on screen until `prime_post_seek_frame_parts` pulls.
                    if let Ok(sample) = sink.pull_preroll() {
                        process_video_sample(sample, state_clone_preroll.as_ref());
                        if state_clone_preroll.seek_in_progress() {
                            // The seek already pushed its clean target frame: repaint now, even
                            // if a later poll sees the seek finished.
                            state_clone_preroll.note_seek_frame_primed();
                        }
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        // One control thread per player owns the blocking state/seek calls the UI thread used to
        // make inline (a wedged decoder froze the frame for the full 5 s timeout).
        let (control_queue, control_events) = spawn_control_thread(
            pipeline.clone(),
            std::sync::Arc::clone(&state),
            appsink.clone(),
        );

        let player = VideoPlayer {
            pipeline,
            video_sink: appsink,
            state,
            volume_element: volume,
            duration: None,
            is_playing: false,
            buffering_paused: false,
            buffering_pause_suppressed_until: None,
            is_muted: muted,
            volume: initial_volume.clamp(0.0, 1.0),
            is_local_file,
            original_width: source_dimensions.map_or(0, |(width, _)| width),
            original_height: source_dimensions.map_or(0, |(_, height)| height),
            has_output_dimensions: output_dimensions.is_some(),
            last_frame_pts: None,
            last_position: Cell::new(None),
            seek_target: Cell::new(None),
            wedged_reported: false,
            last_frame_at: Cell::new(None),
            play_started_at: Cell::new(None),
            last_polled_at: Cell::new(None),
            eos_seen: false,
            audio_selection: VideoAudioSelection::Track(0),
            audio_selection_is_default: true,
            subtitle_selection: initial_external
                .as_ref()
                .map(|(path, _)| VideoSubtitleSelection::External(path.clone()))
                .unwrap_or(VideoSubtitleSelection::Off),
            subtitle_selection_is_default: initial_external.is_none(),
            active_external_subtitle: initial_external
                .as_ref()
                .map(|(_, track)| Arc::clone(track)),
            loaded_external_subtitle: initial_external.as_ref().map(|(path, _)| path.clone()),
            external_subtitle_cache: initial_external.iter().cloned().collect(),
            embedded_subtitle_cache,
            text_branch_disabled: false,
            audio_track_cache: RefCell::default(),
            subtitle_track_cache: RefCell::default(),
            stream_collection_generation: 0,
            create_params: VideoCreateParams {
                path: path.to_path_buf(),
                muted,
                initial_volume: initial_volume.clamp(0.0, 1.0),
                prefer_hardware_decode,
                disable_hardware_decode,
                enable_d3d12_decode,
                prefer_zero_copy_gpu,
                source_dimensions,
                output_dimensions,
            },
            stream_collection: None,
            selected_stream_ids: Vec::new(),
            control_queue: Some(control_queue),
            control_events,
            control_error: None,
            runtime_error: None,
            alpha_decode_error: None,
            pending_subtitle_rebuild: None,
        };

        // No switch is running on a fresh pipeline: write the font fallback inline once.
        player.apply_subtitle_font_fallback_for_selection(&player.subtitle_selection);

        player.apply_volume();

        Ok(player)
    }
}
