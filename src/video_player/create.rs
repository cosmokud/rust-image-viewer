//! Building a player with decoder fallback.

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

/// How long a playing decoder gets to deliver its first frame before it counts as broken for
/// this file. A hardware decoder is expected to be fast, so the first window is short; a
/// software decoder on a large frame needs more room to produce its first sample.
const HARDWARE_FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(600);
const SOFTWARE_FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(1500);

/// Whether the live pipeline autoplugged a D3D11/D3D12 decoder.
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

/// The decoders this pipeline autoplugged, named the way the rank table knows them.
///
/// Audio decoders and anything outside [`DECODER_FAMILIES`] are left out: only a video decoder
/// can be swapped for another tier or another software implementation.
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

/// Demote one decoder that stayed silent.
pub(crate) fn demote_decoder(name: &'static str) -> bool {
    if is_software_decoder(name) {
        demote_silent_software_decoder(name)
    } else {
        demote_decoder_factory(name)
    }
}

/// Demote every decoder this pipeline used that produced nothing, returning the ones that were
/// demoted.
///
/// A hardware demotion forces the codec's software fallback ahead of the remaining hardware
/// tier (D3D12 → D3D11 → software); a silent software decoder is demoted in favour of the next
/// installed software decoder for its codec (openh264dec cannot decode a level-6 H.264 stream,
/// avdec_h264 can). Empty when nothing could be demoted, i.e. the codec has no other decoder.
fn demote_silent_decoders(pipeline: &gst::Pipeline) -> Vec<&'static str> {
    let mut demoted = Vec::new();
    for name in autoplugged_decoders(pipeline) {
        if demote_decoder(name) {
            demoted.push(name);
        }
    }
    demoted
}

/// How long a path remembers the decoders that stayed silent for it.
///
/// Long enough that re-hovering the same file does not pay every first-frame timeout again;
/// short enough that a driver or plugin update is retried without restarting the app.
const SILENT_DECODER_MEMO_TTL: Duration = Duration::from_secs(600);

/// Largest frame the hardware decoders may be handed.
///
/// A 4096x6216 level-6 H.264 stream is accepted by `d3d12h264dec` and then delivers no frame;
/// the attempt itself faults the NVIDIA driver (`DXGI_ERROR_DRIVER_INTERNAL_ERROR` with 200 MiB
/// of an 11 GiB budget in use), and that removal is adapter-wide, so it takes the viewer's own
/// wgpu device with it. The driver is never given such a stream: the load skips the hardware
/// tiers up front and decodes in software, which plays it.
pub(crate) const HARDWARE_DECODE_MAX_SIDE: u32 = 4096;

/// True when the source is past what a hardware decoder can be given.
pub(crate) fn exceeds_hardware_decode_limit(source_dimensions: Option<(u32, u32)>) -> bool {
    source_dimensions.is_some_and(|(width, height)| width.max(height) > HARDWARE_DECODE_MAX_SIDE)
}

/// Ceiling on decoder attempts for one load.
///
/// A demotion can only be trusted to end the loop when it retires a decoder this load has not
/// already tried. Two software decoders are the case that does not: demoting one forces the
/// other back ahead of it, so `openh264dec -> avdec_h264 -> openh264dec` never runs out of
/// demotions and the load would spin forever, rebuilding a 25 MP pipeline each round. The
/// per-decoder check below ends that cycle; this cap is what ends any other one.
const MAX_DECODER_ATTEMPTS: usize = 8;

static SILENT_DECODERS: OnceLock<Mutex<HashMap<PathBuf, (Instant, Vec<&'static str>)>>> =
    OnceLock::new();

fn silent_decoder_memo() -> &'static Mutex<HashMap<PathBuf, (Instant, Vec<&'static str>)>> {
    SILENT_DECODERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Decoders a previous load of this path already found silent.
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

/// Restores the decoder ranks this call changed once the player exists (or the call gives up).
///
/// The pipeline has already autoplugged its decoders by then, so the ranks only affect other
/// loads: a file whose decoders stay silent must not push every file of the same codec onto
/// software decoding for the whole demotion cooldown. Only this load's own demotions are put
/// back: a concurrent load (or a playback wedge) keeps its ranks.
pub(crate) struct RestoreDecoderRanks {
    pub(crate) since: Instant,
    pub(crate) owner: u64,
}

impl Drop for RestoreDecoderRanks {
    fn drop(&mut self) {
        reinstate_demotions_since(self.since, self.owner);
    }
}

/// True when a pipeline has been transitioned toward `Paused` (preroll) or `Playing`, so it is
/// expected to deliver at least one sample to the appsink.
pub(crate) fn pipeline_targets_preroll_or_playback(
    is_playing: bool,
    current: gst::State,
    pending: gst::State,
) -> bool {
    is_playing
        || matches!(current, gst::State::Paused | gst::State::Playing)
        || matches!(pending, gst::State::Paused | gst::State::Playing)
}

/// True when a prerolling or playing pipeline still has not produced a single frame once its
/// grace period ran out. Callers demote the decoder that stayed silent and retry instead of
/// handing a pipeline that never fills the appsink to the UI.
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

fn delivers_no_frames(player: &mut VideoPlayer) -> bool {
    let timeout = if pipeline_uses_hardware_decoder(player.pipeline()) {
        HARDWARE_FIRST_FRAME_TIMEOUT
    } else {
        SOFTWARE_FIRST_FRAME_TIMEOUT
    };
    delivers_no_frames_with_timeout(player, timeout)
}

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

/// Create and start a video player, retrying with progressively demoted hardware
/// decoders when a load times out, and falling back to non-zero-copy GPU caps if a
/// zero-copy converter fails to link or preroll on an exotic driver.
///
/// Hardware decoders (notably `d3d12av1dec`/`d3d11av1dec` on some NVIDIA driver
/// combinations) can hang the GStreamer streaming thread. Without a fallback, one
/// wedged decoder would block the media-load worker forever, making next/previous
/// navigation appear dead. Each attempt is bounded by the player's internal timeouts;
/// when an attempt fails with a timeout, the corresponding hardware tier is demoted and
/// playback is retried (d3d12 → d3d11 → software). Demotions are reinstated after
/// `DEMOTION_COOLDOWN`, so a wedged file cannot pin software decoding for the session.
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
    // Every new player gets a fresh chance at hardware decoding once the cooldown elapsed.
    reinstate_stale_demotions();
    // Whatever this load demotes is undone once its pipeline exists: the ranks only steer
    // decoder selection while a pipeline prerolls, and leaving them changed would put other
    // files of the same codec on software decoding. The owner token scopes that undo to this
    // load: a concurrent load's demotions must survive it.
    let load_owner = next_load_owner();
    let _load_owner_scope = LoadOwnerScope::enter(load_owner);
    let _restore_decoder_ranks = RestoreDecoderRanks {
        since: Instant::now(),
        owner: load_owner,
    };
    // A stream past the hardware decoders' limit never reaches one: the attempt is what faults
    // the driver, and a demotion after the fact cannot undo that. Software decoding plays these.
    if exceeds_hardware_decode_limit(source_dimensions) {
        // The demotion below reads the live factory registry, which panics before `gst::init`.
        // A probe or a worker can be the first caller here, so initialize first.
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
    // Decoders a previous load of this same file found silent: skip them up front instead of
    // paying their first-frame timeouts again.
    for decoder in memoized_silent_decoders(path) {
        demote_decoder(decoder);
    }
    // The container's keyframe index is the same for every decoder attempt: parse it once
    // here rather than once per retry.
    let seek_keyframes_ns = load_seek_keyframes_ns(path);
    let mut silent_decoders: Vec<&'static str> = Vec::new();
    let mut attempts: usize = 0;
    // A file this process already failed on goes straight to the opaque path.
    let mut alpha_memoized = alpha_opaque_fallback_enabled() && alpha_opaque_memoized(path);
    let mut alpha_retried = false;
    let mut alpha_freshly_memoized = false;
    let mut zero_copy_gpu = prefer_zero_copy_gpu;
    loop {
        attempts += 1;
        let mut alpha_error: Option<String> = None;
        let attempt = {
            // Ranks are restored once this attempt has autoplugged its decoder.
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
                    // Only a decoder this load has not already retired is progress. Without that
                    // filter the software pair below re-ranks each other forever.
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
                // Alpha-path failure: retried exactly once with the alpha decodebins disabled. A
                // failure after that degrades through the ordinary demote path below, never a loop.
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
                // Ordinary failures (corrupt file, missing codec, ...) will not be fixed
                // by switching decoders; report them immediately.
                if !timeout_like || disable_hardware_decode {
                    return Err(err);
                }
                if !demote_next_hardware_tier() {
                    if zero_copy_gpu {
                        zero_copy_gpu = false;
                        continue;
                    }
                    // Every hardware tier is already demoted (only software remains) and
                    // it still timed out — nothing left to try.
                    return Err(err);
                }
            }
        }
    }
}
