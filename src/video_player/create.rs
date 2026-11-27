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
use std::collections::VecDeque;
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
fn autoplugged_decoders(pipeline: &gst::Pipeline) -> Vec<&'static str> {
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

/// Demote every decoder this pipeline used that produced nothing.
///
/// A hardware demotion forces the codec's software fallback ahead of the remaining hardware
/// tier (D3D12 → D3D11 → software); a silent software decoder is demoted in favour of the next
/// installed software decoder for its codec (openh264dec cannot decode a level-6 H.264 stream,
/// avdec_h264 can). `false` when nothing could be demoted, i.e. the codec has no other decoder.
fn demote_silent_decoders(pipeline: &gst::Pipeline) -> bool {
    let mut demoted = false;
    for name in autoplugged_decoders(pipeline) {
        demoted |= if is_software_decoder(name) {
            demote_silent_software_decoder(name)
        } else {
            demote_decoder_factory(name)
        };
    }
    demoted
}

/// True when a playing pipeline still has not produced a single frame once its grace period ran
/// out. Callers demote the decoder that stayed silent and retry instead of handing a pipeline
/// that never fills the appsink to the UI.
fn delivers_no_frames(player: &mut VideoPlayer) -> bool {
    if !player.is_playing() || player.samples_delivered() > 0 {
        return false;
    }
    let timeout = if pipeline_uses_hardware_decoder(player.pipeline()) {
        HARDWARE_FIRST_FRAME_TIMEOUT
    } else {
        SOFTWARE_FIRST_FRAME_TIMEOUT
    };
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        if player.samples_delivered() > 0 {
            return false;
        }
    }
    true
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
    start: F,
) -> Result<VideoPlayer, String>
where
    F: Fn(&mut VideoPlayer) -> Result<(), String> + Copy,
{
    // Every new player gets a fresh chance at hardware decoding once the cooldown elapsed.
    reinstate_stale_demotions();
    // A file this process already failed on goes straight to the opaque path.
    let mut alpha_memoized = alpha_opaque_fallback_enabled() && alpha_opaque_memoized(path);
    let mut alpha_retried = false;
    let mut alpha_freshly_memoized = false;
    let mut zero_copy_gpu = prefer_zero_copy_gpu;
    loop {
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
                start,
                &mut alpha_error,
            )
        };

        match attempt {
            Ok(mut player) => {
                if delivers_no_frames(&mut player) {
                    let demoted = demote_silent_decoders(player.pipeline());
                    drop(player);
                    if demoted {
                        crate::diag::trace(
                            "video-decode",
                            &format!("Demoted a silent decoder and retrying {}", path.display()),
                        );
                        continue;
                    }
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
