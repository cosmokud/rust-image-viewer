//! Coordinator thread: drains the shared priority `WorkQueue` onto `decode_pool` and records outcomes.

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

impl MangaLoader {
    /// Coordinator loop: keeps up to `max_workers` (= pool threads, floored at 2 so the one-thread
    /// fallback pool can still queue one slot) tasks in flight on `decode_pool`, popping the
    /// highest-urgency (lowest numeric priority) `WorkQueue` entry when a slot frees. Single-slot
    /// dispatch (not full-wave `scope` barriers) so a slow item never stalls the wave; each
    /// worker's `SlotGuard` sends on `done_rx` on drop (also on panic unwind), waking the loop.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn coordinator_loop(
        scheduler: Arc<WorkQueue<usize, LoadRequest>>,
        wake_rx: Receiver<()>,
        result_tx: Sender<DecodedImage>,
        loading_indices: Arc<RwLock<HashMap<usize, usize>>>,
        loaded_levels: Arc<RwLock<HashMap<usize, u32>>>,
        retry_state: Arc<RwLock<HashMap<usize, RetryState>>>,
        shutdown: Arc<AtomicBool>,
        generation: Arc<AtomicUsize>,
        decode_pool: Arc<rayon::ThreadPool>,
        urgent_in_flight: Arc<AtomicUsize>,
    ) {
        set_current_thread_below_normal();
        let max_workers = decode_pool.current_num_threads().max(2);
        let (done_tx, done_rx) = crossbeam_channel::unbounded::<()>();
        let disconnected = Arc::new(AtomicBool::new(false));
        let mut in_flight: usize = 0;

        struct SlotGuard {
            done_tx: Sender<()>,
            urgent_in_flight: Option<Arc<AtomicUsize>>,
        }

        impl Drop for SlotGuard {
            fn drop(&mut self) {
                if let Some(counter) = self.urgent_in_flight.take() {
                    counter.fetch_sub(1, Ordering::AcqRel);
                }
                let _ = self.done_tx.send(());
            }
        }

        struct LoadingGuard {
            loading_indices: Arc<RwLock<HashMap<usize, usize>>>,
            index: usize,
            generation: usize,
            cleared: bool,
        }

        impl LoadingGuard {
            fn clear_now(&mut self) {
                if !self.cleared {
                    self.cleared = true;
                    MangaLoader::clear_loading_if_generation(
                        &self.loading_indices,
                        self.index,
                        self.generation,
                    );
                }
            }
        }

        impl Drop for LoadingGuard {
            fn drop(&mut self) {
                self.clear_now();
            }
        }

        enum DecodeOutcome {
            Skipped,
            /// Decode returned nothing; carries the file shape it failed at.
            Failed(Option<FileStamp>),
            Decoded(DecodedImage),
        }

        loop {
            while done_rx.try_recv().is_ok() {
                in_flight = in_flight.saturating_sub(1);
            }

            if shutdown.load(Ordering::Relaxed) || disconnected.load(Ordering::Acquire) {
                break;
            }

            while in_flight < max_workers {
                if shutdown.load(Ordering::Relaxed) || disconnected.load(Ordering::Acquire) {
                    return;
                }

                let Some(scheduled) = scheduler.pop_one() else {
                    break;
                };

                // On-screen band: `urgent_in_flight` makes the dim worker yield background probes.
                let is_urgent = scheduled.priority < PRIORITY_OFF_SCREEN_BASE;
                if is_urgent {
                    urgent_in_flight.fetch_add(1, Ordering::AcqRel);
                }
                in_flight += 1;

                let req = scheduled.item;
                let done_tx = done_tx.clone();
                let urgent_guard = is_urgent.then(|| Arc::clone(&urgent_in_flight));
                let result_tx = result_tx.clone();
                let loading_indices = Arc::clone(&loading_indices);
                let loaded_levels = Arc::clone(&loaded_levels);
                let retry_state = Arc::clone(&retry_state);
                let shutdown = Arc::clone(&shutdown);
                let generation = Arc::clone(&generation);
                let disconnected = Arc::clone(&disconnected);

                decode_pool.spawn(move || {
                    let _slot_guard = SlotGuard {
                        done_tx,
                        urgent_in_flight: urgent_guard,
                    };

                    let req_generation = req.generation;
                    let mut loading_guard = LoadingGuard {
                        loading_indices,
                        index: req.index,
                        generation: req_generation,
                        cleared: false,
                    };
                    let current_gen = generation.load(Ordering::Acquire);

                    let outcome =
                        if shutdown.load(Ordering::Relaxed) || req_generation != current_gen {
                            DecodeOutcome::Skipped
                        } else if loaded_levels
                            .read()
                            .get(&req.index)
                            .is_some_and(|side| *side >= req.target_texture_side)
                        {
                            DecodeOutcome::Skipped
                        } else {
                            let queue_wait = req.queued_at.elapsed();
                            if queue_wait >= DECODE_QUEUE_WAIT_TRACE {
                                crate::diag::trace(
                                    "decode-queue",
                                    &format!(
                                        "idx={} wait={}ms file={}",
                                        req.index,
                                        queue_wait.as_millis(),
                                        diag_file_label(&req.path)
                                    ),
                                );
                            }
                            let decode_started = Instant::now();
                            let decoded = Self::load_single_image(&req, &generation);
                            let decode_time = decode_started.elapsed();

                            match decoded {
                                Some(mut decoded) => {
                                    decoded.queue_wait = queue_wait;
                                    decoded.decode_time = decode_time;
                                    DecodeOutcome::Decoded(decoded)
                                }
                                None => DecodeOutcome::Failed(FileStamp::of_path(&req.path)),
                            }
                        };

                    // Clear before publishing so it is re-requestable at once; the RAII guard
                    // also clears it on panic unwind.
                    loading_guard.clear_now();

                    if generation.load(Ordering::SeqCst) != req_generation {
                        return;
                    }

                    match outcome {
                        DecodeOutcome::Skipped => {}
                        DecodeOutcome::Failed(stamp) => {
                            let mut loaded = loaded_levels.write();
                            let mut retry = retry_state.write();
                            if generation.load(Ordering::SeqCst) != req_generation {
                                return;
                            }
                            Self::register_decode_failure_locked(
                                &mut loaded,
                                &mut retry,
                                req.index,
                                stamp,
                            );
                        }
                        DecodeOutcome::Decoded(decoded) => {
                            let stamp = FileStamp::of_path(decoded.path.as_path());
                            let has_usable_pixels =
                                !decoded.is_empty() && decoded.width > 0 && decoded.height > 0;
                            let deferred = decoded.deferred;

                            let loaded_side = if decoded.tiles.is_some() {
                                // Tiled: full source width = fully loaded (`width.max(height)`
                                // satisfies any LOD); a downscaled strip records only the requested LOD.
                                if decoded.width >= decoded.original_width
                                    && decoded.original_width > 0
                                {
                                    decoded.width.max(decoded.height)
                                } else {
                                    decoded.requested_side.max(decoded.width)
                                }
                            } else if decoded.media_type == MangaMediaType::Video {
                                // Video thumbnails may cap below `requested_side` (thumbnailer max,
                                // e.g. Windows shell preview); recording `requested_side` stops the
                                // loader re-decoding the same capped frame in a loop.
                                decoded
                                    .width
                                    .max(decoded.height)
                                    .max(decoded.requested_side)
                            } else {
                                decoded.width.max(decoded.height)
                            };

                            match result_tx.try_send(decoded) {
                                Ok(_) => {
                                    let mut loaded = loaded_levels.write();
                                    let mut retry = retry_state.write();
                                    // Re-check generation under the lock: `cancel_all()` bumps it and
                                    // drains `result_rx`, so a payload it dropped must not leave a
                                    // stale `loaded_levels` entry (SeqCst pairs with that drain).
                                    if generation.load(Ordering::SeqCst) != req_generation {
                                        return;
                                    }
                                    if has_usable_pixels {
                                        loaded
                                            .entry(req.index)
                                            .and_modify(|side| *side = (*side).max(loaded_side))
                                            .or_insert(loaded_side);
                                        retry.remove(&req.index);
                                    } else if deferred {
                                        // Gated probe did not run: no retry spent;
                                        // `ProbeBlockedState` backoff paces the next try.
                                        loaded.remove(&req.index);
                                    } else {
                                        Self::register_decode_failure_locked(
                                            &mut loaded,
                                            &mut retry,
                                            req.index,
                                            stamp,
                                        );
                                    }
                                }
                                Err(TrySendError::Full(_decoded)) => {
                                    // Channel full: drop the payload, do NOT mark loaded (clear any
                                    // older level) so the main thread re-requests it.
                                    let mut loaded = loaded_levels.write();
                                    if generation.load(Ordering::SeqCst) == req_generation {
                                        loaded.remove(&req.index);
                                    }
                                }
                                Err(TrySendError::Disconnected(_decoded)) => {
                                    disconnected.store(true, Ordering::Release);
                                }
                            }
                        }
                    }
                });
            }

            if shutdown.load(Ordering::Relaxed) || disconnected.load(Ordering::Acquire) {
                break;
            }

            if in_flight >= max_workers {
                match done_rx.recv_timeout(crate::work_queue::WORK_QUEUE_PARK_POLL) {
                    Ok(()) => in_flight = in_flight.saturating_sub(1),
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            } else if scheduler.is_empty() {
                crossbeam_channel::select! {
                    recv(done_rx) -> msg => {
                        if msg.is_ok() {
                            in_flight = in_flight.saturating_sub(1);
                        }
                    }
                    recv(wake_rx) -> msg => {
                        if msg.is_err() {
                            break;
                        }
                    }
                    default(crate::work_queue::WORK_QUEUE_PARK_POLL) => {}
                }
            }
        }
    }

    /// Remove `index` from `loading_indices` only if the stored generation matches (a stale worker
    /// cannot clear a newer request's in-flight marker).
    pub(crate) fn clear_loading_if_generation(
        loading_indices: &Arc<RwLock<HashMap<usize, usize>>>,
        index: usize,
        generation: usize,
    ) {
        let mut loading = loading_indices.write();
        if loading.get(&index).copied() == Some(generation) {
            loading.remove(&index);
        }
    }
}
