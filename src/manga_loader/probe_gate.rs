//! Video-probe permit gate (bounds concurrent gstreamer first-frame probes) + cooldown table;
//! cooldown is test-armed only today — production pacing is `ProbeBlockedState` (backoff.rs).

#![allow(unused_imports)]

use super::*;

use crate::first_frame::FirstFrame;
use crate::image_loader::{
    get_media_type, is_supported_image, is_supported_video, probe_image_dimensions, LoadedImage,
    MediaType,
};
use crate::image_resize::downscale_rgba_if_needed;
use crate::metadata_cache::{
    lookup_cached_dimensions, lookup_cached_dimensions_batch, store_cached_dimensions,
    CachedMediaKind,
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

/// Caps concurrent gstreamer first-frame probes. Each probe opens the video, drives the pipeline
/// to `Paused` and waits up to 1.5s on the bus; several at once saturate disk and starve other
/// reads. `video_probe_permit_count`: cores / 4 clamped 2..=8 (fixed 2 serialized galleries).
pub(crate) const MIN_CONCURRENT_VIDEO_PROBES: usize = 2;

pub(crate) const MAX_CONCURRENT_VIDEO_PROBES: usize = 8;

/// Bounded wait: a rayon worker must never park indefinitely behind the gate.
pub(crate) const VIDEO_PROBE_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(400);

/// Cooldown from a gate timeout: the index keeps cheap dims and skips gated probes. Test-armed
/// only today (`start_probe_cooldown` dead_code outside tests); production uses `ProbeBlockedState`
/// (250ms base / 2.5s cap); a 5s cooldown on normal contention left tiles blank for 5s.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const VIDEO_PROBE_COOLDOWN: Duration = Duration::from_secs(5);

/// Index -> cooldown deadline, global (decode + dimension workers probe the same indices); cleared
/// wholesale on media-list changes (`cancel_all`/`clear_with_dimension_policy`). Test-armed only.
pub(crate) static VIDEO_PROBE_COOLDOWN_UNTIL: std::sync::OnceLock<
    parking_lot::Mutex<HashMap<usize, Instant>>,
> = std::sync::OnceLock::new();

pub(crate) fn probe_cooldown_map() -> &'static parking_lot::Mutex<HashMap<usize, Instant>> {
    VIDEO_PROBE_COOLDOWN_UNTIL.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

/// Remaining cooldown deadline for `index`, or `None` when not in cooldown.
pub(crate) fn probe_cooldown_deadline(index: usize) -> Option<Instant> {
    let mut map = probe_cooldown_map().lock();
    match map.get(&index).copied() {
        Some(deadline) if deadline > Instant::now() => Some(deadline),
        Some(_) => {
            map.remove(&index);
            None
        }
        None => None,
    }
}

/// `true` while this index must skip gated video probes and keep its cheap dimensions.
pub(crate) fn probe_cooldown_active(index: usize) -> bool {
    probe_cooldown_deadline(index).is_some()
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn start_probe_cooldown(index: usize) {
    probe_cooldown_map()
        .lock()
        .insert(index, Instant::now() + VIDEO_PROBE_COOLDOWN);
}

pub(crate) fn clear_probe_cooldown(index: usize) {
    probe_cooldown_map().lock().remove(&index);
}

/// Drop cooldowns outside `[start, end)` so a re-entered video gets a fresh probe chance. Test
/// seam today (dead_code); production uses `clear_probe_cooldowns_outside_visible` (keeps visible Masonry).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn clear_probe_cooldowns_outside(start: usize, end: usize) {
    let mut map = probe_cooldown_map().lock();
    if map.is_empty() {
        return;
    }
    map.retain(|index, _| *index >= start && *index < end);
}

/// Drop cooldowns for indices outside both `[start, end)` and the visible set (`visible_rank` keys).
pub(crate) fn clear_probe_cooldowns_outside_visible(
    start: usize,
    end: usize,
    visible_rank: &HashMap<usize, i32>,
) {
    let mut map = probe_cooldown_map().lock();
    if map.is_empty() {
        return;
    }
    map.retain(|index, _| (*index >= start && *index < end) || visible_rank.contains_key(index));
}

pub(crate) fn clear_all_probe_cooldowns() {
    probe_cooldown_map().lock().clear();
}

pub(crate) fn video_probe_permit_count() -> usize {
    std::thread::available_parallelism()
        .map_or(MIN_CONCURRENT_VIDEO_PROBES, |cores| cores.get() / 4)
        .clamp(MIN_CONCURRENT_VIDEO_PROBES, MAX_CONCURRENT_VIDEO_PROBES)
}

// Video-probe permits held by this thread (diag depth); nested `probe_permit` reuse keeps it at 1.
thread_local! {
    pub(crate) static PROBE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct VideoProbeGate {
    pub(crate) available: parking_lot::Mutex<usize>,
    pub(crate) released: parking_lot::Condvar,
}

impl VideoProbeGate {
    /// Block on the condvar until a permit frees or `timeout` elapses. `None` = gate stayed busy past
    /// the bounded wait (callers degrade to cheap dims / no probe, never block longer). Counts
    /// `ProbeWaits` on success and `ProbeTimeouts` on failure; both log a diag line when enabled.
    pub(crate) fn acquire_timeout(
        self: &std::sync::Arc<Self>,
        timeout: Duration,
    ) -> Option<VideoProbePermit> {
        let started = Instant::now();
        let deadline = started + timeout;
        let mut available = self.available.lock();
        loop {
            if *available > 0 {
                *available -= 1;
                let depth = PROBE_DEPTH.with(|depth| {
                    depth.set(depth.get() + 1);
                    depth.get()
                });
                let waited = started.elapsed();
                crate::diag::count(crate::diag::Counter::ProbeWaits, 1);
                if crate::diag::enabled() {
                    crate::diag::write_line(&format!(
                        "probe permit wait={}ms depth={depth}",
                        waited.as_millis()
                    ));
                }
                return Some(VideoProbePermit {
                    gate: std::sync::Arc::clone(self),
                });
            }
            let now = Instant::now();
            if now >= deadline {
                crate::diag::count(crate::diag::Counter::ProbeTimeouts, 1);
                if crate::diag::enabled() {
                    crate::diag::write_line(&format!(
                        "probe permit timeout after {}ms: degrading to cheap dims",
                        started.elapsed().as_millis()
                    ));
                }
                return None;
            }
            self.released.wait_for(&mut available, deadline - now);
        }
    }

    /// Non-blocking permit for background/dimension probes: succeeds only when
    /// `available > reserve_permits`, keeping slots free for visible thumbnail decodes; never arms cooldown.
    pub(crate) fn try_acquire_reserving(
        self: &std::sync::Arc<Self>,
        reserve_permits: usize,
    ) -> Option<VideoProbePermit> {
        let mut available = self.available.lock();
        if *available > reserve_permits {
            *available -= 1;
            PROBE_DEPTH.with(|depth| depth.set(depth.get() + 1));
            return Some(VideoProbePermit {
                gate: std::sync::Arc::clone(self),
            });
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn available(&self) -> usize {
        *self.available.lock()
    }
}

/// A held video-probe permit. Lifetime-free: callers keep it in a local and pass `Some(&permit)`
/// down (`extract_video_first_frame` reuses it via `probe_permit`). Own gate `Arc` (test gates recover permits).
pub(crate) struct VideoProbePermit {
    pub(crate) gate: std::sync::Arc<VideoProbeGate>,
}

pub(crate) type VideoProbeGateCell = std::sync::OnceLock<std::sync::Arc<VideoProbeGate>>;

pub(crate) static VIDEO_PROBE_GATE: VideoProbeGateCell = std::sync::OnceLock::new();

pub(crate) fn video_probe_gate() -> &'static std::sync::Arc<VideoProbeGate> {
    VIDEO_PROBE_GATE
        .get_or_init(|| std::sync::Arc::new(VideoProbeGate::new(video_probe_permit_count())))
}

/// Permit for one probe chain, bounded by `VIDEO_PROBE_ACQUIRE_TIMEOUT`.
pub(crate) fn acquire_probe_permit() -> Option<VideoProbePermit> {
    video_probe_gate().acquire_timeout(VIDEO_PROBE_ACQUIRE_TIMEOUT)
}

/// Reuse the caller's permit, else take one. `None` = gate busy past the bounded wait.
pub(crate) fn probe_permit<'a>(
    ticket: Option<&'a VideoProbePermit>,
    owned: &'a mut Option<VideoProbePermit>,
) -> Option<&'a VideoProbePermit> {
    if ticket.is_some() {
        return ticket;
    }

    *owned = acquire_probe_permit();
    owned.as_ref()
}

/// Non-blocking dimension-probe permit reserving >= 1 slot for visible thumbnail decodes (`try_acquire_reserving(1)`).
pub(crate) fn acquire_dim_probe_permit() -> Option<VideoProbePermit> {
    video_probe_gate().try_acquire_reserving(1)
}

/// Gate permit for one tile: refuses if `generation` moved (stale worker must not touch new-gen
/// probe state) or cooldown is active, else waits up to `VIDEO_PROBE_ACQUIRE_TIMEOUT`. Contention
/// returns `None` WITHOUT arming the 5s cooldown: the `deferred` payload is paced by
/// `ProbeBlockedState` (250ms base, 2.5s cap), picking up the next freed permit.
pub(crate) fn probe_permit_for_index_if_current(
    index: usize,
    generation: &AtomicUsize,
    req_generation: usize,
) -> Option<VideoProbePermit> {
    if generation.load(Ordering::Acquire) != req_generation {
        return None;
    }
    if probe_cooldown_active(index) {
        return None;
    }

    acquire_probe_permit()
}

/// Run `probe` under the shared video-probe gate; `None` when no permit freed within
/// `VIDEO_PROBE_ACQUIRE_TIMEOUT` (400ms). Worker threads only (placeholder/solo probe workers):
/// never call from the frame loop — UI-thread callers must schedule the probe.
pub fn with_video_probe_gate<T>(probe: impl FnOnce() -> T) -> Option<T> {
    let _permit = acquire_probe_permit()?;
    Some(probe())
}
