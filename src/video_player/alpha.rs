//! VP8/VP9 alpha fallback (detection, memo, decodebin demotion) and `VideoPlayer` teardown.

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

/// Autoplugged for VP8/VP9 alpha streams; their `alphacombine` bin errors on the first buffer
/// ("Cannot handle streams without an initial alpha buffer") and never prerolls, so such a file
/// decodes only with these ranked `NONE` for the attempt (opaque output, no alpha).
pub(crate) const ALPHA_DECODEBINS: &[&str] = &["vp8alphadecodebin", "vp9alphadecodebin"];

/// Every element that exists only on the alpha decode path. The failing bus message's source
/// factory is the signal that survives any plugin wording change.
pub(crate) const ALPHA_PATH_ELEMENTS: &[&str] =
    &["alphacombine", "vp8alphadecodebin", "vp9alphadecodebin"];

/// Upper bound for `preroll_alpha_error`: its bus sync handler stops the wait at the first sample
/// or alpha error; the error normally lands within tens of ms of the first buffer.
pub(crate) const ALPHA_PREROLL_WINDOW: Duration = Duration::from_millis(500);

/// Downcast `Message::src` (bare `Object`) to `gst::Element`, then read its factory name.
pub(crate) fn message_src_factory(message: &gst::Message) -> Option<String> {
    message
        .src()
        .and_then(|src| src.downcast_ref::<gst::Element>())
        .and_then(|element| element.factory())
        .map(|factory| factory.name().to_string())
}

/// True for the alpha-path decode failure: `src_factory` in `ALPHA_PATH_ELEMENTS`, or the
/// lowercase `"{error} {debug}"` text contains `alpha buffer` (fallback when the factory is lost).
pub(crate) fn is_alpha_decode_error(
    src_factory: Option<&str>,
    error: &str,
    debug: Option<&str>,
) -> bool {
    if src_factory.is_some_and(|name| ALPHA_PATH_ELEMENTS.contains(&name)) {
        return true;
    }
    format!("{error} {}", debug.unwrap_or_default())
        .to_ascii_lowercase()
        .contains("alpha buffer")
}

/// Process-wide `video_alpha_opaque_fallback`; playback and probe workers lack app config.
pub(crate) static ALPHA_FALLBACK_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_alpha_opaque_fallback_enabled(enabled: bool) {
    ALPHA_FALLBACK_ENABLED.store(enabled, Ordering::Release);
}

pub fn alpha_opaque_fallback_enabled() -> bool {
    ALPHA_FALLBACK_ENABLED.load(Ordering::Acquire)
}

/// `Some("{error} src={factory|?}")` when this is the alpha-path failure; playback and
/// thumbnail extraction share this detector.
pub(crate) fn alpha_decode_error_reason(
    src_factory: Option<&str>,
    error: &str,
    debug: Option<&str>,
) -> Option<String> {
    is_alpha_decode_error(src_factory, error, debug)
        .then(|| format!("{error} src={}", src_factory.unwrap_or("?")))
}

/// Record `path` as needing opaque decoding after an alpha failure and bump the `AlphaFallback`
/// diag counter; `true` only when newly memoized (one `[video-alpha]` line per path+mtime).
pub(crate) fn note_alpha_opaque_fallback(path: &Path, reason: &str) -> bool {
    let fresh = remember_alpha_opaque(path, reason);
    if fresh {
        crate::diag::count(crate::diag::Counter::AlphaFallback, 1);
    }
    fresh
}

/// File needing opaque decoding, keyed by path + mtime so an edited file is retried with alpha.
pub(crate) struct AlphaMemo {
    pub(crate) path: PathBuf,
    pub(crate) modified: Option<std::time::SystemTime>,
    /// Why the alpha path failed, as `--probe-video` reports it.
    pub(crate) reason: String,
}

/// Bounded: the oldest entry makes room once full.
pub(crate) const ALPHA_MEMO_CAP: usize = 64;

pub(crate) static ALPHA_MEMO: Mutex<Vec<AlphaMemo>> = Mutex::new(Vec::new());

pub(crate) fn alpha_memo_key(path: &Path, reason: &str) -> AlphaMemo {
    let modified = std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok());
    AlphaMemo {
        path: path.to_path_buf(),
        modified,
        reason: reason.to_string(),
    }
}

pub(crate) fn alpha_memo_matches(
    entry: &AlphaMemo,
    path: &Path,
    modified: Option<std::time::SystemTime>,
) -> bool {
    entry.path == path && entry.modified == modified
}

/// True when `path` is memoized as needing opaque decoding (skip the known-failing attempt).
pub fn alpha_opaque_memoized(path: &Path) -> bool {
    alpha_opaque_reason(path).is_some()
}

/// The alpha failure recorded for `path` while it still has the same mtime.
pub fn alpha_opaque_reason(path: &Path) -> Option<String> {
    let key = alpha_memo_key(path, "");
    ALPHA_MEMO
        .lock()
        .iter()
        .find(|entry| alpha_memo_matches(entry, &key.path, key.modified))
        .map(|entry| entry.reason.clone())
}

/// Record `path` as needing opaque decoding (FIFO at `ALPHA_MEMO_CAP`) and write its
/// `[video-alpha]` diag line; `true` only on first insert, so one line per path+mtime.
pub(crate) fn remember_alpha_opaque(path: &Path, reason: &str) -> bool {
    let key = alpha_memo_key(path, reason);
    let mut memo = ALPHA_MEMO.lock();
    if memo
        .iter()
        .any(|entry| alpha_memo_matches(entry, &key.path, key.modified))
    {
        return false;
    }
    if memo.len() >= ALPHA_MEMO_CAP {
        memo.remove(0);
    }
    memo.push(key);
    drop(memo);
    crate::diag::write_line(&format!(
        "[video-alpha] path={} fallback=opaque reason={reason}",
        path.display()
    ));
    true
}

/// Restores the alpha decodebins' previous ranks on drop. By then the attempt has already
/// autoplugged, so the files that do decode keep their alpha support.
pub(crate) struct AlphaRankGuard(Vec<(&'static str, gst::Rank)>);

impl Drop for AlphaRankGuard {
    fn drop(&mut self) {
        for (name, rank) in self.0.drain(..) {
            if let Some(factory) = gst::ElementFactory::find(name) {
                factory.set_rank(rank);
            }
        }
    }
}

/// Rank the alpha decodebins `NONE` for one attempt, so autoplug picks the plain VP8/VP9 decoder
/// and the stream decodes opaque. The returned guard restores the ranks on drop.
pub(crate) fn demote_alpha_decodebins() -> AlphaRankGuard {
    let mut saved = Vec::new();
    for &name in ALPHA_DECODEBINS {
        let Some(factory) = gst::ElementFactory::find(name) else {
            continue;
        };
        let previous = factory.rank();
        if previous == gst::Rank::NONE {
            continue;
        }
        factory.set_rank(gst::Rank::NONE);
        saved.push((name, previous));
    }
    AlphaRankGuard(saved)
}

/// Build the player for one attempt and run `start`, surfacing any alpha-path error this attempt
/// hit: on `Ok` waits `ALPHA_PREROLL_WINDOW` for a post-state-change bus error (dropping the player
/// and returning `Err(reason)`); on `Err` takes `alpha_decode_error` before drop.
#[allow(clippy::too_many_arguments)]
pub(crate) fn alpha_attempt<F>(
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
    start: F,
    alpha_error: &mut Option<String>,
) -> Result<VideoPlayer, String>
where
    F: Fn(&mut VideoPlayer) -> Result<(), String>,
{
    let mut player = VideoPlayer::new_with_keyframes(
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
        seek_keyframes_ns,
    )?;
    match start(&mut player) {
        Ok(()) => {
            if let Some(reason) = player.preroll_alpha_error(ALPHA_PREROLL_WINDOW) {
                *alpha_error = Some(reason.clone());
                return Err(reason);
            }
            Ok(player)
        }
        Err(err) => {
            *alpha_error = player.take_alpha_decode_error();
            Err(err)
        }
    }
}

/// `--probe-video` line: live ranks of every `ALPHA_PATH_ELEMENTS` factory, which alpha-path
/// elements the pipeline autoplugged, and whether (why) the opaque fallback applies to `path`.
pub fn alpha_state_line(path: &Path, pipeline: &gst::Pipeline) -> String {
    let ranks: Vec<String> = ALPHA_PATH_ELEMENTS
        .iter()
        .map(|name| format!("{name}={:?}", live_decoder_rank(name)))
        .collect();
    let autoplugged: Vec<String> = pipeline
        .iterate_recurse()
        .into_iter()
        .flatten()
        .filter_map(|element| element.factory().map(|factory| factory.name().to_string()))
        .filter(|name| ALPHA_PATH_ELEMENTS.contains(&name.as_str()))
        .collect();
    let fallback = match (alpha_opaque_fallback_enabled(), alpha_opaque_reason(path)) {
        (false, _) => "disabled by config".to_string(),
        (true, Some(reason)) => format!("applied (opaque) reason={reason}"),
        (true, None) => "not needed".to_string(),
    };
    format!(
        "alpha: ranks [{}] autoplug={} fallback={fallback}",
        ranks.join(" "),
        if autoplugged.is_empty() {
            "none".to_string()
        } else {
            autoplugged.join(",")
        },
    )
}

/// Substring match for the timeout/wedge error strings ("Timed out", "unresponsive", "decoder
/// hang") that should demote a hardware tier; ordinary playback errors return false.
pub(crate) fn is_timeout_like_error(err: &str) -> bool {
    err.contains("Timed out") || err.contains("unresponsive") || err.contains("decoder hang")
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        // Close the control queue first so no new state change can be enqueued while the teardown
        // below moves the pipeline to NULL. The worker owns pipeline/state clones, and a command
        // already queued (or woken by a buffered token before Disconnected) still drains from the
        // shared VecDeque, so it can overlap this teardown (flagged race, not fixed here).
        self.control_queue = None;
        // Closing supersedes any in-flight decode-through seek and leaves no gate armed.
        self.state.next_seek_generation();
        self.state.disarm_seek_decode_gate();
        // A player that froze while playing demotes its own decoders NOW, so the next navigation
        // skips the state-change timeout and the race before per-frame stall detection fired is
        // covered. Only trust frame timestamps while actively polled (solo/focused video): grid
        // previews only pull a frame at load time and would otherwise look "stalled" mid-decode.
        let recently_polled = self
            .last_polled_at
            .get()
            .is_some_and(|at| at.elapsed() < STALL_DETECTION_NO_FRAME_TIMEOUT);
        let stalled_while_playing = self.state.is_wedged()
            || (recently_polled
                && self.is_playing
                && !self.buffering_paused
                && !self.eos_seen
                && self.buffering_pause_suppressed_until.is_none()
                && self
                    .last_frame_at
                    .get()
                    .is_some_and(|at| at.elapsed() > STALL_DETECTION_NO_FRAME_TIMEOUT));
        if stalled_while_playing {
            demote_active_decoders(&self.pipeline);
        }

        let pipeline = self.pipeline.clone();
        let shutdown = move || {
            // Some decoders/drivers can block during teardown. Keep this work off the UI thread.
            let _ = pipeline.set_state(gst::State::Ready);
            let _ = pipeline.set_state(gst::State::Null);
        };

        if std::thread::Builder::new()
            .name("riv-gst-shutdown".to_string())
            .spawn(shutdown)
            .is_err()
        {
            // Extremely rare fallback when the teardown thread cannot be spawned: run Ready/Null
            // through `run_gst_with_timeout` (its own helper thread + timeout) instead; if that
            // spawn also fails the call runs inline and unbounded.
            let pipeline_ready = self.pipeline.clone();
            let _ = run_gst_with_timeout("state-ready", STATE_CHANGE_TIMEOUT, move || {
                pipeline_ready.set_state(gst::State::Ready)
            });
            let pipeline_null = self.pipeline.clone();
            let _ = run_gst_with_timeout("state-null", STATE_CHANGE_TIMEOUT, move || {
                pipeline_null.set_state(gst::State::Null)
            });
        }
    }
}
