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
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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

    /// Create a new video player for the given file
    #[allow(clippy::too_many_arguments)]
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

        // Build a correct file:// URI (including percent-encoding for spaces, etc.).
        // Using a raw `file:///C:/path with spaces.mp4` string is not a valid URI.
        let uri = gst::glib::filename_to_uri(path, None)
            .map_err(|e| format!("Failed to build file URI for {:?}: {}", path, e))?
            .to_string();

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

        configure_local_file_playback_buffering(&playbin, uri.as_str());
        configure_local_file_source_read_behavior(&playbin, uri.as_str());

        let pipeline = playbin
            .downcast::<gst::Pipeline>()
            .map_err(|_| "Failed to cast to Pipeline")?;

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

            pipeline.set_property("audio-sink", &audio_bin);
        }

        let state = Arc::new(VideoState {
            frame_queue: Mutex::new(VecDeque::with_capacity(DEFAULT_FRAME_QUEUE_CAPACITY)),
            frame_queue_capacity: AtomicUsize::new(DEFAULT_FRAME_QUEUE_CAPACITY),
            buffer_pool: ArrayQueue::new(FRAME_BUFFER_POOL_CAPACITY),
            video_width: AtomicU32::new(0),
            video_height: AtomicU32::new(0),
            seek_in_progress: AtomicBool::new(false),
            needs_range_expand: AtomicI8::new(RANGE_EXPAND_UNKNOWN),
            samples: AtomicU64::new(0),
            d3d11_sync_fence: Mutex::new(None),
        });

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
                    if let Ok(sample) = sink.pull_preroll() {
                        process_video_sample(sample, state_clone_preroll.as_ref());
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        // One control thread per player: it owns the blocking state/seek calls the UI thread used
        // to make inline (a wedged decoder froze the frame for the entire 5 s timeout).
        let (control_queue, control_events) =
            spawn_control_thread(pipeline.clone(), std::sync::Arc::clone(&state));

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
            original_width: source_dimensions.map_or(0, |(width, _)| width),
            original_height: source_dimensions.map_or(0, |(_, height)| height),
            has_output_dimensions: output_dimensions.is_some(),
            last_frame_pts: None,
            last_position: Cell::new(None),
            wedged: AtomicBool::new(false),
            last_frame_at: Cell::new(None),
            play_started_at: Cell::new(None),
            last_polled_at: Cell::new(None),
            eos_seen: false,
            audio_track_disabled: false,
            subtitle_track_disabled: false,
            subtitle_selection: VideoSubtitleSelection::Off,
            stream_collection: None,
            selected_stream_ids: Vec::new(),
            control_queue: Some(control_queue),
            control_events,
            control_error: None,
            alpha_decode_error: None,
        };

        let mut player = player;
        player.subtitle_selection = player.current_embedded_subtitle_track_index().map_or(
            VideoSubtitleSelection::Off,
            VideoSubtitleSelection::Embedded,
        );
        player.subtitle_track_disabled = !player.subtitle_output_enabled();
        player.apply_subtitle_font_fallback_for_selection(&player.subtitle_selection);

        // Apply initial volume/mute settings
        player.apply_volume();

        Ok(player)
    }
}
