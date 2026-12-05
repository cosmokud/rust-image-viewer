//! The loader's coordinator thread loop and its per-message handling.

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
    /// Coordinator loop that processes requests in parallel using Rayon.
    ///
    /// The shared queue hands out the lowest priority first, so the batch is already ordered by
    /// the screen: the visible band, then the speculative runway. It is popped in waves of one
    /// pool width, which keeps the work that has left the queue (and can no longer be retargeted)
    /// to at most one wave.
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
    ) {
        set_current_thread_below_normal();
        // One wave is one full pool. A deeper batch would only make queued work staler before a
        // worker starts it: after a wave finishes, the next pop sees the freshly re-keyed queue.
        let wave = decode_pool.current_num_threads().max(2);

        loop {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            if scheduler.is_empty() && !crate::work_queue::park_for_work(&wake_rx) {
                break;
            }
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            let mut batch = scheduler.pop_batch(wave);
            if batch.is_empty() {
                continue;
            }

            // Get current generation for filtering stale requests
            let current_gen = generation.load(Ordering::Acquire);

            enum DecodeOutcome {
                Skipped,
                /// Decode returned nothing; carries the file shape it failed at.
                Failed(Option<FileStamp>),
                Decoded(DecodedImage),
            }

            let process_one = |req: &LoadRequest| -> (usize, usize, DecodeOutcome) {
                let req_generation = req.generation;

                // Skip if already loaded or if we've been shut down
                if shutdown.load(Ordering::Relaxed) {
                    return (req.index, req_generation, DecodeOutcome::Skipped);
                }

                // Skip stale requests (e.g., after fast scrollbar jumps / cancel).
                if req_generation != current_gen {
                    return (req.index, req_generation, DecodeOutcome::Skipped);
                }

                // Check if already in loaded set
                {
                    let loaded = loaded_levels.read();
                    if loaded
                        .get(&req.index)
                        .is_some_and(|side| *side >= req.target_texture_side)
                    {
                        return (req.index, req_generation, DecodeOutcome::Skipped);
                    }
                }

                // Load the image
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
                let decoded = Self::load_single_image(req, &generation);
                let decode_time = decode_started.elapsed();

                let outcome = match decoded {
                    Some(mut decoded) => {
                        decoded.queue_wait = queue_wait;
                        decoded.decode_time = decode_time;
                        DecodeOutcome::Decoded(decoded)
                    }
                    None => DecodeOutcome::Failed(FileStamp::of_path(&req.path)),
                };

                (req.index, req_generation, outcome)
            };

            let publish_one = |idx: usize, req_generation: usize, outcome: DecodeOutcome| {
                // Request has finished one way or another; allow it to be re-requested if needed.
                Self::clear_loading_if_generation(&loading_indices, idx, req_generation);

                if generation.load(Ordering::SeqCst) != req_generation {
                    return true;
                }

                match outcome {
                    DecodeOutcome::Skipped => {}
                    DecodeOutcome::Failed(stamp) => {
                        let mut loaded = loaded_levels.write();
                        let mut retry = retry_state.write();
                        if generation.load(Ordering::SeqCst) != req_generation {
                            return true;
                        }
                        Self::register_decode_failure_locked(&mut loaded, &mut retry, idx, stamp);
                    }
                    DecodeOutcome::Decoded(decoded) => {
                        let stamp = FileStamp::of_path(decoded.path.as_path());
                        // A decoded payload with empty pixels/dimensions is still useful for metadata
                        // (e.g., video dimension fallback), but does not satisfy texture preloading.
                        let has_usable_pixels =
                            !decoded.is_empty() && decoded.width > 0 && decoded.height > 0;
                        // A gated-probe miss is not a file failure: counting it spent the whole
                        // video retry budget in one or two frame passes and the tile then never
                        // re-requested itself for the session.
                        let deferred = decoded.deferred;

                        let loaded_side = if decoded.tiles.is_some() {
                            if decoded.width >= decoded.original_width && decoded.original_width > 0
                            {
                                decoded.width.max(decoded.height)
                            } else {
                                decoded.requested_side.max(decoded.width)
                            }
                        } else {
                            decoded.width.max(decoded.height)
                        };

                        match result_tx.try_send(decoded) {
                            Ok(_) => {
                                let mut loaded = loaded_levels.write();
                                let mut retry = retry_state.write();
                                // Re-check generation inside the lock so `cancel_all()` cannot
                                // bump the generation and drain `result_rx` between `try_send`
                                // and this bookkeeping update, leaving a stale `loaded_levels`
                                // entry for a dropped payload.
                                if generation.load(Ordering::SeqCst) != req_generation {
                                    return true;
                                }
                                if has_usable_pixels {
                                    loaded
                                        .entry(idx)
                                        .and_modify(|side| *side = (*side).max(loaded_side))
                                        .or_insert(loaded_side);
                                    retry.remove(&idx);
                                } else if deferred {
                                    // The probe cooldown already paces the next attempt.
                                    loaded.remove(&idx);
                                } else {
                                    Self::register_decode_failure_locked(
                                        &mut loaded,
                                        &mut retry,
                                        idx,
                                        stamp,
                                    );
                                }
                            }
                            Err(TrySendError::Full(_decoded)) => {
                                // Channel full: drop decoded result.
                                // We intentionally do NOT mark as loaded so the main thread can re-request.
                                let mut loaded = loaded_levels.write();
                                if generation.load(Ordering::SeqCst) == req_generation {
                                    loaded.remove(&idx);
                                }
                            }
                            Err(TrySendError::Disconnected(_decoded)) => {
                                return false; // Main thread gone, exit
                            }
                        }
                    }
                }

                true
            };

            // The on-screen head is decoded here, on the coordinator thread, instead of on the
            // pool: it then starts even while every pool thread is still busy with the previous
            // wave. That is what makes a tile that just scrolled into view appear immediately
            // rather than one wave late.
            let head = if batch.len() > 1 && batch[0].priority < PRIORITY_OFF_SCREEN_BASE {
                Some(batch.remove(0).item)
            } else {
                None
            };

            let parallel_len = batch.len();
            let (outcome_tx, outcome_rx) = crossbeam_channel::unbounded();
            let mut disconnected = false;

            decode_pool.scope(|scope| {
                for scheduled in batch.iter() {
                    let req = &scheduled.item;
                    let outcome_tx = outcome_tx.clone();
                    scope.spawn(move |_| {
                        let outcome = process_one(req);
                        let _ = outcome_tx.send(outcome);
                    });
                }

                drop(outcome_tx);

                if let Some(head) = head.as_ref() {
                    let (idx, req_generation, outcome) = process_one(head);
                    if !publish_one(idx, req_generation, outcome) {
                        disconnected = true;
                    }
                }

                if !disconnected {
                    for _ in 0..parallel_len {
                        let Ok((idx, req_generation, outcome)) = outcome_rx.recv() else {
                            break;
                        };

                        if !publish_one(idx, req_generation, outcome) {
                            disconnected = true;
                            break;
                        }
                    }
                }
            });

            if disconnected {
                return;
            }
        }
    }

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
