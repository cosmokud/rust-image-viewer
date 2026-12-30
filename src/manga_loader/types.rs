//! UI-facing loader data (media type, decoded image, load/dim requests) plus worker-thread/drop helpers.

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MangaMediaType {
    StaticImage,
    AnimatedImage,
    Video,
}

/// One decode result for the UI (may be empty/deferred: see `is_empty`/`deferred`).
#[derive(Clone)]
pub struct DecodedImage {
    pub index: usize,
    pub path: PathBuf,
    /// Pre-converted egui `ColorImage` built on the decode worker; `Arc` avoids UI-side cloning.
    pub color_image: Option<Arc<egui::ColorImage>>,
    /// Vertical tile strips for tall strip/webtoon images (when `color_image` is `None`).
    pub tiles: Option<Vec<DecodedTile>>,
    pub width: u32,
    pub height: u32,
    /// Original dimensions from file header (may differ from texture dims if downscaled)
    pub original_width: u32,
    pub original_height: u32,
    pub media_type: MangaMediaType,
    /// Requested target side (LOD bucket) for this decode request.
    pub requested_side: u32,
    /// Time spent waiting in the decode queue before a worker started this request.
    pub queue_wait: Duration,
    /// Total worker decode time for this request (includes `resize_time`).
    pub decode_time: Duration,
    /// Time spent in the final resize/downscale step after decode.
    pub resize_time: Duration,
    /// Payload carries no texture because a gated probe could not run (permit timeout or cooldown),
    /// not because the file failed: it must not spend the index's retry budget.
    pub deferred: bool,
    /// Loader generation that produced this decode (0 for synthetic/test payloads).
    pub generation: usize,
}

impl DecodedImage {
    pub fn is_empty(&self) -> bool {
        let single_empty = self
            .color_image
            .as_ref()
            .map_or(true, |img| img.pixels.is_empty());
        let tiles_empty = self.tiles.as_ref().map_or(true, |tiles| {
            tiles.is_empty() || tiles.iter().all(|t| t.color_image.pixels.is_empty())
        });
        single_empty && tiles_empty
    }

    pub fn memory_bytes(&self) -> usize {
        let single_bytes = self
            .color_image
            .as_ref()
            .map_or(0, |img| img.pixels.len().saturating_mul(4));
        let tile_bytes: usize = self
            .tiles
            .as_ref()
            .map_or(0, |tiles| tiles.iter().map(|t| t.rgba_byte_len()).sum());
        single_bytes.saturating_add(tile_bytes)
    }

    pub fn rgba_byte_len(&self) -> usize {
        self.memory_bytes()
    }

    #[inline]
    pub fn pixel_bytes(&self) -> usize {
        self.memory_bytes()
    }
}

/// Minimum allocation size routed to the background free thread (~512 KiB).
pub(crate) const LARGE_DROP_MIN_BYTES: usize = 512 * 1024;

/// Lowers the current worker thread priority so background decode/probe/free work never
/// starves the UI, GPU upload, or DWM compositor threads at high refresh rates.
pub(crate) fn set_current_thread_below_normal() {
    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle to the calling thread (never
    // closed, valid for the call); `THREAD_PRIORITY_BELOW_NORMAL` is a valid `SetThreadPriority`
    // constant, and failure only leaves the priority unchanged (`BOOL` result deliberately ignored).
    #[cfg(windows)]
    unsafe {
        winapi::um::processthreadsapi::SetThreadPriority(
            winapi::um::processthreadsapi::GetCurrentThread(),
            winapi::um::winbase::THREAD_PRIORITY_BELOW_NORMAL as winapi::ctypes::c_int,
        );
    }
}

/// Decode-pool workers: `available_parallelism().unwrap_or(4) - 2`, clamped to 1..=6 (UI/GPU/DWM headroom).
pub(crate) fn decode_worker_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .saturating_sub(2)
        .clamp(1, 6)
}

/// Drops an owned large buffer on a dedicated below-normal-priority thread so the UI never stalls in
/// synchronous OS deallocation (`VirtualFree`); spawned once, `send` never blocks, failed dropper drops inline.
pub(crate) fn defer_large_drop<T: Send + 'static>(item: T) {
    use std::any::Any;
    use std::sync::mpsc::{self, Sender};
    use std::sync::OnceLock;

    static DROP_TX: OnceLock<Sender<Box<dyn Any + Send>>> = OnceLock::new();
    let tx = DROP_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Box<dyn Any + Send>>();
        let _ = std::thread::Builder::new()
            .name("bg-large-dropper".to_string())
            .spawn(move || {
                set_current_thread_below_normal();
                while let Ok(boxed) = rx.recv() {
                    drop(boxed);
                }
            });
        tx
    });
    let _ = tx.send(Box::new(item));
}

pub(crate) fn drop_color_image_off_thread(image: Option<Arc<egui::ColorImage>>) {
    let bytes = image
        .as_ref()
        .map_or(0, |img| img.pixels.len().saturating_mul(4));
    if bytes >= LARGE_DROP_MIN_BYTES {
        defer_large_drop(image);
    }
}

pub(crate) fn drop_decoded_batch_off_thread(items: Vec<DecodedImage>) {
    let total_bytes: usize = items.iter().map(DecodedImage::memory_bytes).sum();
    if total_bytes >= LARGE_DROP_MIN_BYTES {
        defer_large_drop(items);
    }
}

/// Request sent to the loader thread pool.
#[derive(Clone)]
pub struct LoadRequest {
    /// Generation for cancellation; older-generation requests are ignored by the coordinator.
    pub generation: usize,
    /// Metadata standards to probe and apply for this decode.
    pub metadata_options: crate::image_metadata::MetadataOptions,
    pub index: usize,
    pub path: PathBuf,
    pub max_texture_side: u32,
    pub target_texture_side: u32,
    pub downscale_filter: FilterType,
    pub gif_filter: FilterType,
    /// Set at enqueue; `merge_load_request` keeps the earlier time for queue-wait traces.
    pub queued_at: Instant,
    /// True in strip/tall mode: tall static images slice into vertical tiles instead of downscaling height.
    pub allow_vertical_tiling: bool,
}

#[derive(Clone)]
pub(crate) struct DimRequest {
    pub(crate) generation: usize,
    pub(crate) metadata_options: crate::image_metadata::MetadataOptions,
    /// True for batches with visible indices (never yields); off-screen batches yield while urgent decodes run.
    pub(crate) is_visible: bool,
    pub(crate) items: Vec<(usize, PathBuf)>,
}

pub(crate) struct DimResult {
    pub(crate) generation: usize,
    pub(crate) items: Vec<(usize, u32, u32, MangaMediaType)>,
    /// Indices whose entry in `items` came from a synthetic fallback rather than a real probe.
    pub(crate) fallback: Vec<usize>,
    /// Indices deferred (e.g. off-screen video while urgent visible decodes are active or
    /// probe slots are saturated) so `dim_pending` is released without poisoning
    /// `dimension_cache` with fake fallback dimensions.
    pub(crate) deferred: Vec<usize>,
}
