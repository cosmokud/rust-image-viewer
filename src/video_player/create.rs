//! Player creation with the decoder, alpha and zero-copy fallback ladder.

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
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Grace period for a prerolling/playing decoder to deliver its first frame: short for hardware,
/// longer for a software decoder on a large frame (`SOFTWARE_FIRST_FRAME_TIMEOUT`).
const HARDWARE_FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(600);
const SOFTWARE_FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(1500);

/// Whether the live pipeline autoplugged a D3D11/D3D12 decoder (picks the first-frame grace).
fn pipeline_uses_hardware_decoder(pipeline: &gst::Pipeline) -> bool {
    pipeline
        .iterate_recurse()
        .into_iter()
        .flatten()
        .any(|element| {
            element.factory().is_some_and(|factory| {
                let name = factory.name();
                D3D12_DECODER_FACTORIES.contains(&name.as_str())
                    || D3D11_DECODER_FACTORIES.contains(&name.as_str())
            })
        })
}

/// The video decoders this pipeline autoplugged, named as in [`DECODER_FAMILIES`] (each once);
/// audio decoders and hardware decoders outside the table (NV-codec) are left out.
pub(crate) fn autoplugged_decoders(pipeline: &gst::Pipeline) -> Vec<&'static str> {
    let mut found = Vec::new();
    for element in pipeline.iterate_recurse().into_iter().flatten() {
        let Some(factory) = element.factory() else {
            continue;
        };
        let name = factory.name();
        let known = DECODER_FAMILIES
            .iter()
            .flat_map(|family| family.hardware.iter().chain(family.software.iter()))
            .copied()
            .find(|known| *known == name.as_str());
        if let Some(known) = known {
            if !found.contains(&known) {
                found.push(known);
            }
        }
    }
    found
}

/// Demote one silent decoder: hardware via [`demote_decoder_factory`] (also forces the codec's
/// installed software fallback ahead), software via [`demote_silent_software_decoder`] (next
/// installed software decoder for the codec).
pub(crate) fn demote_decoder(name: &'static str) -> bool {
    if is_software_decoder(name) {
        demote_silent_software_decoder(name)
    } else {
        demote_decoder_factory(name)
    }
}

/// Demote every decoder this pipeline used that can be demoted, returning the demoted names.
/// Hardware demotion ranks the factory `NONE` and lifts the codec's software fallback above the
/// remaining hardware tier; silent software goes to the codec's next installed software decoder
/// (`openh264dec` rejects a level-6 H.264 stream that `avdec_h264` decodes). Empty if none.
fn demote_silent_decoders(pipeline: &gst::Pipeline) -> Vec<&'static str> {
    let mut demoted = Vec::new();
    for name in autoplugged_decoders(pipeline) {
        if demote_decoder(name) {
            demoted.push(name);
        }
    }
    demoted
}

/// How long a path remembers its silent decoders (expired entries are pruned on lookup): long
/// enough that re-hovering the file skips the first-frame timeouts again, short enough that a
/// driver/plugin update is retried without an app restart.
const SILENT_DECODER_MEMO_TTL: Duration = Duration::from_secs(600);

/// Largest frame side (px) hardware decoders may be handed: `max(width, height) > 4096` demotes
/// every hardware tier for the load and decodes in software.
///
/// A 4096x6216 level-6 H.264 stream is accepted by `d3d12h264dec`, delivers no frame, and the
/// attempt faults the NVIDIA driver (`DXGI_ERROR_DRIVER_INTERNAL_ERROR`, 200 MiB of an 11 GiB
/// budget in use) adapter-wide, taking the viewer's own wgpu device with it; a demotion after
/// the fact cannot undo that (`demote_hardware_decoders_for_load` runs up front instead).
pub(crate) const HARDWARE_DECODE_MAX_SIDE: u32 = 4096;

/// True when known source dimensions exceed `HARDWARE_DECODE_MAX_SIDE` on either side.
pub(crate) fn exceeds_hardware_decode_limit(source_dimensions: Option<(u32, u32)>) -> bool {
    source_dimensions.is_some_and(|(width, height)| width.max(height) > HARDWARE_DECODE_MAX_SIDE)
}

/// Loop-iteration cap checked before a silent-decoder retry (`attempts < MAX_DECODER_ATTEMPTS`):
/// a demotion only ends the loop when it retires a decoder this load has not tried yet. With two
/// software decoders it never does (`openh264dec -> avdec_h264 -> openh264dec` would rebuild a
/// 25 MP pipeline forever), which the per-decoder filter ends. `Err` retries are bounded by
/// one-shot flags (alpha, zero-copy) and by `demote_next_hardware_tier` running out of tiers.
const MAX_DECODER_ATTEMPTS: usize = 8;

static SILENT_DECODERS: OnceLock<Mutex<HashMap<PathBuf, (Instant, Vec<&'static str>)>>> =
    OnceLock::new();

fn silent_decoder_memo() -> &'static Mutex<HashMap<PathBuf, (Instant, Vec<&'static str>)>> {
    SILENT_DECODERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Silent decoders a previous load of this path recorded (prunes expired entries).
fn memoized_silent_decoders(path: &Path) -> Vec<&'static str> {
    let mut memo = silent_decoder_memo().lock();
    let now = Instant::now();
    memo.retain(|_, (learned_at, _)| {
        now.saturating_duration_since(*learned_at) < SILENT_DECODER_MEMO_TTL
    });
    memo.get(path)
        .map(|(_, decoders)| decoders.clone())
        .unwrap_or_default()
}

fn note_silent_decoders(path: &Path, decoders: &[&'static str]) {
    if decoders.is_empty() {
        return;
    }
    silent_decoder_memo()
        .lock()
        .insert(path.to_path_buf(), (Instant::now(), decoders.to_vec()));
}

/// Scope guard restoring this load's own decoder demotions when
/// `create_video_player_with_fallback` returns (built or gave up). They must survive the retry
/// attempts (each retry picks a different decoder); by the drop the pipeline has autoplugged, so
/// only later loads see the restored ranks. Only demotions with this `owner` and
/// `demoted_at >= since` are restored: a concurrent load's or playback wedge's survive.
pub(crate) struct RestoreDecoderRanks {
    /// Load start; only demotions at/after it are this load's.
    pub(crate) since: Instant,
    /// Token from [`next_load_owner`] (stamped via `LoadOwnerScope`).
    pub(crate) owner: u64,
}

impl Drop for RestoreDecoderRanks {
    fn drop(&mut self) {
        reinstate_demotions_since(self.since, self.owner);
    }
}

/// True when a pipeline has been transitioned toward `Paused` (preroll) or `Playing`, so it is
/// expected to deliver a sample. `is_playing` is the player's flag; the rest is a state query.
pub(crate) fn pipeline_targets_preroll_or_playback(
    is_playing: bool,
    current: gst::State,
    pending: gst::State,
) -> bool {
    is_playing
        || matches!(current, gst::State::Paused | gst::State::Playing)
        || matches!(pending, gst::State::Paused | gst::State::Playing)
}

/// True when a pipeline targeting preroll/playback delivers no frame within `timeout` (polled
/// every 10 ms): `false` once a sample lands, when it is not targeting preroll/playback, or
/// when it reaches `Paused`/`Playing` as `is_audio_only()` (no video sink to fill). Callers
/// demote the silent decoder and retry instead of handing an empty appsink to the UI.
pub(crate) fn delivers_no_frames_with_timeout(player: &mut VideoPlayer, timeout: Duration) -> bool {
    if player.samples_delivered() > 0 {
        return false;
    }
    let (_, current, pending) = player.pipeline().state(gst::ClockTime::ZERO);
    if !pipeline_targets_preroll_or_playback(player.is_playing(), current, pending) {
        return false;
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        if player.samples_delivered() > 0 {
            return false;
        }
        // An audio-only container never fills the video sink: nothing is broken, there is
        // simply no video to deliver, so it must not be retried or rejected as a silent
        // decoder. Only trusted once the pipeline prerolled, when its stream set is final:
        // mid-discovery a video file can read as audio-only for a moment.
        let (_, current, _) = player.pipeline().state(gst::ClockTime::ZERO);
        if matches!(current, gst::State::Paused | gst::State::Playing) && player.is_audio_only() {
            return false;
        }
    }
    true
}

/// [`delivers_no_frames_with_timeout`] with the grace period for the autoplugged decoder kind.
fn delivers_no_frames(player: &mut VideoPlayer) -> bool {
    let timeout = if pipeline_uses_hardware_decoder(player.pipeline()) {
        HARDWARE_FIRST_FRAME_TIMEOUT
    } else {
        SOFTWARE_FIRST_FRAME_TIMEOUT
    };
    delivers_no_frames_with_timeout(player, timeout)
}

/// Whether a pipeline/start error looks like a zero-copy converter/GPU-device/caps/link failure
/// worth one non-zero-copy `videoconvert` retry; file/URI errors are excluded.
fn should_retry_without_zero_copy(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    if lower.contains("resource not found")
        || lower.contains("no such file")
        || lower.contains("could not open file")
        || lower.contains("failed to build file uri")
    {
        return false;
    }
    lower.contains("d3d12")
        || lower.contains("d3d11")
        || lower.contains("not-negotiated")
        || lower.contains("negotiation")
        || lower.contains("caps")
        || lower.contains("link")
        || lower.contains("pad")
        || lower.contains("device")
        || lower.contains("convert")
        || lower.contains("upload")
        || lower.contains("internal data stream error")
        || lower.contains("failed to preroll")
}

/// Create and start a player, retrying through the fallback ladder.
///
/// Each iteration builds and starts one `alpha_attempt`. An `Ok` player goes through
/// [`delivers_no_frames`]: silent decoders are demoted and retried while the attempt cap and a
/// fresh decoder name allow. An `Err` retries once on the alpha-opaque path (VP8/VP9 alpha
/// failure), once without zero-copy GPU caps (converter/link failure), then demotes the next
/// hardware tier (D3D12 -> D3D11 -> none) on timeout-like errors. Hardware decoders
/// (`d3d12av1dec`/`d3d11av1dec` on some NVIDIA drivers) can hang; without the ladder one wedged
/// decoder fails the load after its full timeout and navigation looks dead. This load's
/// demotions are restored on return ([`RestoreDecoderRanks`]); playback-time demotions (stall,
/// wedge) last `DEMOTION_COOLDOWN`.
#[allow(clippy::too_many_arguments)]
pub fn create_video_player_with_fallback<F>(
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
    start: F,
) -> Result<VideoPlayer, String>
where
    F: Fn(&mut VideoPlayer) -> Result<(), String> + Clone,
{
    // Reinstate cooldown-expired (stall/wedge) demotions: a new player gets a fresh hardware chance.
    reinstate_stale_demotions();
    // Demotions must survive this load's retry attempts (each retry picks another decoder) and
    // are undone on return: the pipeline has autoplugged by then, so leaving them would push
    // other files of the codec to software. `owner` scopes the undo to this load.
    let load_owner = next_load_owner();
    let _load_owner_scope = LoadOwnerScope::enter(load_owner);
    let _restore_decoder_ranks = RestoreDecoderRanks {
        since: Instant::now(),
        owner: load_owner,
    };
    // Past the limit: demote hardware up front (the attempt faults the driver); software plays.
    if exceeds_hardware_decode_limit(source_dimensions) {
        // Reading the live factory registry panics before `gst::init`; a probe/worker may be first.
        let _ = VideoPlayer::ensure_init();
        demote_hardware_decoders_for_load();
        crate::diag::trace(
            "video-decode",
            &format!(
                "Source {:?} is past the {} px hardware limit; decoding in software {}",
                source_dimensions,
                HARDWARE_DECODE_MAX_SIDE,
                path.display()
            ),
        );
    }
    // Decoders a previous load of this file found silent: skip their first-frame timeouts.
    for decoder in memoized_silent_decoders(path) {
        demote_decoder(decoder);
    }
    // Parse the container's keyframe index once, not per retry attempt.
    let seek_keyframes_ns = load_seek_keyframes_ns(path);
    let mut silent_decoders: Vec<&'static str> = Vec::new();
    let mut attempts: usize = 0;
    // A file this process already failed on (same path + mtime) starts on the opaque path.
    let mut alpha_memoized = alpha_opaque_fallback_enabled() && alpha_opaque_memoized(path);
    let mut alpha_retried = false;
    let mut alpha_freshly_memoized = false;
    let mut zero_copy_gpu = prefer_zero_copy_gpu;
    loop {
        attempts += 1;
        let mut alpha_error: Option<String> = None;
        let attempt = {
            // Alpha decodebins are ranked NONE for this attempt; the guard restores them on exit.
            let _alpha_guard = alpha_memoized.then(demote_alpha_decodebins);
            alpha_attempt(
                path,
                muted,
                initial_volume,
                prefer_hardware_decode,
                disable_hardware_decode,
                enable_d3d12_decode,
                zero_copy_gpu,
                source_dimensions,
                output_dimensions,
                initial_suburi,
                Arc::clone(&seek_keyframes_ns),
                start.clone(),
                &mut alpha_error,
            )
        };

        match attempt {
            Ok(mut player) => {
                if delivers_no_frames(&mut player) {
                    // Only a fresh decoder is progress; else the software pair re-ranks forever.
                    let fresh: Vec<&'static str> = demote_silent_decoders(player.pipeline())
                        .into_iter()
                        .filter(|name| !silent_decoders.contains(name))
                        .collect();
                    drop(player);
                    if !fresh.is_empty() && attempts < MAX_DECODER_ATTEMPTS {
                        silent_decoders.extend(fresh);
                        note_silent_decoders(path, &silent_decoders);
                        crate::diag::trace(
                            "video-decode",
                            &format!("Demoted a silent decoder and retrying {}", path.display()),
                        );
                        continue;
                    }
                    crate::diag::trace(
                        "video-decode",
                        &format!(
                            "Giving up after {} attempts; decoders tried: {:?}",
                            attempts, silent_decoders
                        ),
                    );
                    return Err("The decoder produced no frames for this video.".to_string());
                }

                if alpha_freshly_memoized {
                    crate::diag::write_line(&format!(
                        "[video-alpha] path={} fallback=opaque result=ok",
                        path.display()
                    ));
                }
                return Ok(player);
            }
            Err(err) => {
                let timeout_like = is_timeout_like_error(&err);
                // Alpha-path failure: retried once on the opaque path (`alpha_memoized` skips the
                // demotion and notes it); later failures degrade below, never a loop.
                if alpha_opaque_fallback_enabled()
                    && !alpha_retried
                    && !alpha_memoized
                    && (alpha_error.is_some() || is_alpha_decode_error(None, &err, None))
                {
                    alpha_retried = true;
                    alpha_memoized = true;
                    let reason = alpha_error.unwrap_or_else(|| err.clone());
                    alpha_freshly_memoized = note_alpha_opaque_fallback(path, &reason);
                    continue;
                }
                if zero_copy_gpu && should_retry_without_zero_copy(&err) {
                    crate::diag::trace(
                        "video-zero-copy",
                        &format!("Fallback to non-zero-copy pipeline after error: {err}"),
                    );
                    zero_copy_gpu = false;
                    continue;
                }
                // Ordinary failures (corrupt file, missing codec...) are not fixed by switching
                // decoders; `disable_hardware_decode` also leaves no tier to demote. Report now.
                if !timeout_like || disable_hardware_decode {
                    return Err(err);
                }
                if !demote_next_hardware_tier() {
                    if zero_copy_gpu {
                        zero_copy_gpu = false;
                        continue;
                    }
                    // No hardware tier left (software only) and the non-zero-copy retry is used up.
                    return Err(err);
                }
            }
        }
    }
}
