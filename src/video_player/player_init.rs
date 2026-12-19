//! Player construction, initialisation and the role the bus plays at startup.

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

/// One heavy subtitle rebuild at a time: each one builds, prerolls and starts a whole pipeline,
/// so a burst of picks must not stack several of them on the decoders. A superseded rebuild
/// holds it only until its next cancel check, which is right after acquiring it.
static SUBTITLE_REBUILD_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What a rebuild attempt returns once it was superseded. Deliberately not timeout-like: the
/// decoder-fallback ladder treats any other error as final, so a cancelled attempt is never
/// retried and never demotes a decoder.
const REBUILD_CANCELLED: &str = "The subtitle rebuild was superseded by a newer choice";

/// Selects the preferred Windows zero-copy GPU converter backend when DX12 zero-copy is enabled
/// and hardware decoding is not disabled (both native-resolution and GPU-downscaled tile previews).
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

/// Builds the appsink caps string for video playback, optionally preferring a D3D12 or D3D11
/// zero-copy `BGRA` GPU surface (native or GPU-downscaled) with system-memory fallback.
///
/// Deliberately omits `colorimetry=sRGB` on RGBA caps so `videoconvert` preserves BT.709
/// transfer parity (`1:1:5:1`) with NV12 and D3D12/D3D11 GPU conversion instead of applying
/// a darkening BT.709->sRGB transfer curve.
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

/// Builds the appsink caps string for video playback without zero-copy GPU memory features.
///
/// When `output_dimensions` is `None` (GPU-scaled playback), prefers `NV12` so YUV
/// streams bypass CPU `videoconvert` and `limited_range` expansion while preserving `RGBA`
/// fallback for alpha-channel streams (single-structure `{ NV12, RGBA }` caps let
/// GStreamer `videoconvert` keep alpha in `RGBA` instead of dropping it). When fixed
/// `output_dimensions` are requested (CPU downscaling / headless fallback), requests `RGBA`.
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

/// Builds parsed GStreamer [`gst::Caps`] for the playback appsink.
pub(crate) fn build_video_appsink_caps(
    output_dimensions: Option<(u32, u32)>,
) -> Result<gst::Caps, String> {
    build_video_appsink_caps_with_zero_copy(output_dimensions, None)
}

/// Configures playbin's internal `deinterlace` element.
///
/// `mode=auto` keeps progressive streams bit-exact (passthrough) and skips interlaced caps
/// the element cannot handle. `yadif` matches ffmpeg's `yadif=0:-1:0`, and `fields=top`
/// keeps 1:1 output cadence instead of doubling frames with `fields=all` / `fields=auto`.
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

/// Keyframe index for decode-through seeks: Matroska Cues / MP4 `stss` name every keyframe and
/// parse in milliseconds. Unsupported containers or unreadable indices fall back to an empty
/// index instead of failing playback.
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
                        // The GST_PLUGIN_FEATURE_RANK env var may have been applied after
                        // an earlier gst::init() (probe workers); re-apply the AV1 stability
                        // demotion on the live feature objects regardless of init order.
                        apply_av1_decoder_stability_ranks();

                        // Provide an early, actionable error if playback elements are missing.
                        // (We still try both names at actual pipeline creation time.)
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

    /// Start a replacement pipeline for an `Embedded` pick that needs a live text branch, off
    /// the UI thread.
    ///
    /// Only recovering an embedded text branch needs this: `Off` clears `PLAY_FLAG_TEXT` and on
    /// legacy `playbin` that tears the text streams down, while an external sidecar is rendered
    /// from parsed cues and never touches `playbin` at all. The replacement is created,
    /// prerolled and handed this player's track selection before it is seeked and started, on
    /// the `riv-video-rebuild` thread: this pipeline keeps playing (and the UI thread stays
    /// responsive) until [`VideoPlayer::poll_pending_subtitle_rebuild`] swaps the replacement
    /// in. A later call supersedes an earlier one, so a stale rebuild can never overwrite a
    /// newer choice; the superseded replacement is dropped on the thread that built it.
    pub(crate) fn rebuild_for_subtitle_selection(
        &mut self,
        target_subtitle: VideoSubtitleSelection,
    ) -> Result<(), String> {
        let params = self.rebuild_create_params();
        // A rebuild already running for this same target is reused. Any other one is for a
        // superseded choice: dropping it sets its cancel flag, so its thread stops at the next
        // checkpoint instead of finishing a pipeline nobody will swap in.
        let pending = self.pending_subtitle_rebuild.take();
        if pending
            .as_ref()
            .is_some_and(|pending| pending.target_subtitle == target_subtitle)
        {
            self.pending_subtitle_rebuild = pending;
            return Ok(());
        }
        // This pipeline already has what the target names, with a live text branch, so there is
        // nothing to rebuild for. `Off` and `External` never need one.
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
                    // Serialized with every other rebuild: two heavy pipelines prerolling at
                    // once is what piled a burst of picks up on the decoders.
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
                        // Inline, and before the seek: playbin stores the selection and applies
                        // it once its text branch is up, while one issued after a paused seek
                        // can leave the replacement with no text output at all.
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
                    // The same decoder-fallback ladder a normal load uses: recovering a text
                    // branch must not be the one path that gives up on the first failed decoder.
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
                    // Cancellation wins over whatever the ladder reported: a superseded
                    // rebuild must not surface an error either.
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

    /// Swap in the replacement a background text-branch rebuild finished, if one is ready.
    ///
    /// Called once per frame: the swap never happens at the click that started the rebuild, so a
    /// failure is reported here instead. `Ok(true)` means a replacement landed (and the caller
    /// should repaint: a paused player would otherwise keep the old frame on screen). The live
    /// volume, mute, play state and audio track come along, since the user can change any of
    /// them while the rebuild runs.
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

        // The rebuild captured these when it started; a change since still belongs to the
        // picture that stays on screen through the swap.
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

        // shortcut: the replacement sits at the position the rebuild captured, so a seek made
        // while it ran is lost; re-seek here once a rebuild can outlast a user seek.
        // The outgoing pipeline tears its own threads down on drop, and the replacement's fresh
        // state is what clears a wedged one.
        *self = replacement;
        if let Some(err) = audio_error {
            // The swap itself succeeded: the audio pick failed on the new pipeline, which is a
            // transient notice (surfaced by `queue_video_notice` this frame), not a reason to
            // report the rebuild as failed. Returning `Ok(true)` still repaints the swap.
            self.runtime_error = Some(err);
        }
        Ok(true)
    }

    /// Whether a background text-branch rebuild is still running (the UI keeps repainting for it).
    pub fn has_pending_subtitle_rebuild(&self) -> bool {
        self.pending_subtitle_rebuild.is_some()
    }

    /// [`VideoPlayer::create_params`] with the volume and mute this player is at now, so a
    /// rebuild does not reset them to what this pipeline started with (a rebuild right after
    /// `set_volume`/`set_muted` would otherwise lose both).
    pub(crate) fn rebuild_create_params(&self) -> VideoCreateParams {
        let mut params = self.create_params.clone();
        params.muted = self.is_muted;
        params.initial_volume = self.volume;
        params
    }

    /// Create a new video player for the given file.
    ///
    /// `initial_suburi` is an external subtitle sidecar, parsed here and rendered from its cues:
    /// `playbin` is never given a `suburi` (see [`subtitles`]). An unreadable sidecar is logged
    /// and left unselected instead of failing the video.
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
        // Deeply nested boxes overflow qtdemux's streaming-thread stack before
        // a bus error can be delivered, so refuse the file before any pipeline exists.
        reject_pathological_container(path)?;
        apply_decoder_preference_windows(
            prefer_hardware_decode,
            disable_hardware_decode,
            enable_d3d12_decode,
        );
        Self::ensure_init()?;

        // The embedded-text scan starts before the pipeline so its header (track order and
        // codecs) is ready by the first pick. It only reads subtitle payloads, never video.
        let embedded_subtitle_cache = EmbeddedSubtitleCache::start(path);

        // External subtitles are parsed and drawn by the app, never handed to `playbin` as a
        // `suburi`: `subparse`/`streamsynchronizer` shifted them against the video clock and a
        // switch meant rebuilding the pipeline. An unreadable sidecar must not cost the video.
        let initial_external =
            initial_suburi.and_then(|path| match subtitles::parse_subtitle_file(path) {
                Ok(track) => Some((path.to_path_buf(), Arc::new(track))),
                Err(err) => {
                    crate::diag::trace("video-subtitles", &err);
                    None
                }
            });

        // Build a correct file:// URI (including percent-encoding for spaces, etc.).
        // Using a raw `file:///C:/path with spaces.mp4` string is not a valid URI.
        let uri = gst::glib::filename_to_uri(path, None)
            .map_err(|e| format!("Failed to build file URI for {:?}: {}", path, e))?
            .to_string();
        let is_local_file = uri.starts_with("file://");

        // Create the pipeline.
        // Prefer `playbin` first because its legacy track-selection properties are more stable
        // with our current selector flow. Fall back to `playbin3` when it is the only option.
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

        // playsink inserts its own `deinterlace` element inside the video bin; configure it
        // as it is created for both `playbin` and the `playbin3` fallback.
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

        // Embedded text is drawn by the app from parsed cues whenever the container can be
        // scanned sparsely (and always while a sidecar is selected): leaving playbin's own
        // text output on would double-render and cost a flush seek per switch.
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

        // Create appsink for video frames.
        // On Windows DX12 `wgpu` when `output_dimensions == None`, prefer D3D12 (or D3D11)
        // zero-copy GPU BGRA frames; otherwise fall back cleanly to `videoconvert` (`NV12; RGBA`).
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

        // Try building a zero-copy GPU sink bin first; if element creation or linking fails on
        // an exotic driver/installation, revert to the non-zero-copy `videoconvert` sink bin.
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

        // Create ghost pad for the bin.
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
        // Downstream-only decode-through seek gate: rewrite the segment and drop pre-target
        // buffers before the video bin's converter/appsink ever see them.
        attach_seek_decode_probe(ghost_pad.upcast_ref::<gst::Pad>(), Arc::clone(&state), true);

        pipeline.set_property("video-sink", &video_bin);

        // Set up audio with volume control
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

        // Set up appsink callbacks.
        // NOTE: In PAUSED state (e.g. when the user pauses or when seeking while paused),
        // playbin/appsink typically delivers the next frame as a *preroll* buffer, not a
        // regular sample. To show the exact frame when seeking while paused, handle BOTH.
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
                    // Deliberately not gated on `seek_in_progress`: the primed post-seek
                    // frame is pulled with `try_pull_preroll` (see `prime_post_seek_frame_parts`).
                    if let Ok(sample) = sink.pull_preroll() {
                        process_video_sample(sample, state_clone_preroll.as_ref());
                        if state_clone_preroll.seek_in_progress() {
                            // The seek already pushed its clean target frame: the UI must
                            // repaint now, even if a later poll sees the seek finished.
                            state_clone_preroll.note_seek_frame_primed();
                        }
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        // One control thread per player: it owns the blocking state/seek calls the UI thread used
        // to make inline (a wedged decoder froze the frame for the entire 5 s timeout).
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

        player.apply_subtitle_font_fallback_for_selection(&player.subtitle_selection);

        // Apply initial volume/mute settings
        player.apply_volume();

        Ok(player)
    }
}
