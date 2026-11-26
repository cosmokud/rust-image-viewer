//! Plain data types exchanged with the UI: media type, decoded image, load/dim requests.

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

/// Media type for manga items (extended to include videos/animations)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MangaMediaType {
    /// Static image (JPG, PNG, etc.)
    StaticImage,
    /// Animated image (GIF, animated WebP)
    AnimatedImage,
    /// Video file (MP4, MKV, WEBM, etc.)
    Video,
}

/// A decoded image ready for GPU upload.
#[derive(Clone)]
pub struct DecodedImage {
    pub index: usize,
    pub path: PathBuf,
    /// Pre-converted egui `ColorImage` built on a worker thread for zero-copy upload.
    pub color_image: Option<Arc<egui::ColorImage>>,
    /// Vertical tile strips for tall strip/webtoon images (when `color_image` is `None`).
    pub tiles: Option<Vec<DecodedTile>>,
    pub width: u32,
    pub height: u32,
    /// Original dimensions from file header (may differ from texture dims if downscaled)
    pub original_width: u32,
    pub original_height: u32,
    /// Media type of this item
    pub media_type: MangaMediaType,
    /// Requested target side (LOD bucket) for this decode request.
    pub requested_side: u32,
    /// Time spent waiting in the decode queue before a worker started this request.
    pub queue_wait: Duration,
    /// Total worker decode time for this request.
    pub decode_time: Duration,
    /// Time spent in the final resize/downscale step after decode.
    pub resize_time: Duration,
    /// Payload carries no texture because a gated probe could not run (permit timeout or cooldown),
    /// not because the file failed: it must not spend the index's retry budget.
    pub deferred: bool,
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
}

/// Request sent to the loader thread pool.
#[derive(Clone)]
pub struct LoadRequest {
    /// Generation for cancellation/coalescing.
    /// Requests from older generations are ignored by the coordinator.
    pub generation: usize,
    pub index: usize,
    pub path: PathBuf,
    pub max_texture_side: u32,
    pub target_texture_side: u32,
    pub downscale_filter: FilterType,
    pub gif_filter: FilterType,
    pub priority: i32, // Lower = higher priority
    pub queued_at: Instant,
    /// True in strip/tall mode where tall static images slice into vertical tiles instead of
    /// downscaling height to `max_texture_side`.
    pub allow_vertical_tiling: bool,
}

#[derive(Clone)]
pub(crate) struct DimRequest {
    pub(crate) generation: usize,
    pub(crate) items: Vec<(usize, PathBuf)>,
}

pub(crate) struct DimResult {
    pub(crate) generation: usize,
    pub(crate) items: Vec<(usize, u32, u32, MangaMediaType)>,
}
