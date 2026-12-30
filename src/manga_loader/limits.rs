//! Constants and capacity limits for the loader (queue sizes, preload multipliers, revive delays).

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

/// Max decoded images buffered awaiting GPU upload (bounds memory if the main thread is slow).
pub(crate) const MAX_PENDING_UPLOADS: usize = 128;

/// Decode priorities: lower is served first, and the bands are what make the viewport win.
///
/// A visible tile sits far below every speculative request, so a scroll that leaves stale work
/// queued cannot delay what the screen shows. `retry_visible` keeps its own band above the
/// viewport band: it repairs a tile the loader believes is already done.
pub(crate) const PRIORITY_URGENT_RETRY: i32 = -200_000;

/// A jump destination (`prime`): the tile the viewport is travelling to outranks even the tiles
/// still on screen, because they are about to be replaced.
pub(crate) const PRIORITY_JUMP_TARGET: i32 = -150_000;

pub(crate) const PRIORITY_ON_SCREEN_BASE: i32 = -100_000;

pub(crate) const PRIORITY_OFF_SCREEN_BASE: i32 = 0;

/// Viewports of runway kept queued around the visible band. Pending work beyond this is dropped
/// and re-requested if it returns: two viewports keep a small reversal instant while a fling
/// stops paying for the region it left behind.
pub(crate) const SCREEN_DROP_RADIUS_SCREENS: usize = 2;

/// Hard bound on queued (not started) decodes: insurance against a pathological layout.
pub(crate) const MAX_PENDING_REQUESTS: usize = 512;

/// Directional preload window multipliers from the visible item count: 2x in the scroll direction
/// and 1x against it (`prefetch` swaps ahead/behind by `scroll_direction`).
pub(crate) const PRELOAD_LOOK_AHEAD_MULTIPLIER: usize = 2;

pub(crate) const PRELOAD_LOOK_BEHIND_MULTIPLIER: usize = 1;

/// Strip mode uses viewport coverage instead of whole-item counts so partial pages do not
/// inflate preload windows. Example: 1.5 visible pages -> 3 ahead, 2 behind.
pub(crate) const STRIP_PRELOAD_LOOK_AHEAD_MULTIPLIER: f32 = PRELOAD_LOOK_AHEAD_MULTIPLIER as f32;

pub(crate) const STRIP_PRELOAD_LOOK_BEHIND_MULTIPLIER: f32 = PRELOAD_LOOK_BEHIND_MULTIPLIER as f32;

/// Directional preload window bounds: floors avoid gaps at small visible counts, ceilings keep
/// memory bounded.
pub(crate) const MIN_PRELOAD_AHEAD: usize = 12;

pub(crate) const MIN_PRELOAD_BEHIND: usize = 6;

pub(crate) const MAX_PRELOAD_AHEAD: usize = 256;

pub(crate) const MAX_PRELOAD_BEHIND: usize = 128;

/// Maximum number of dimension probe items in a single `DimRequest` (batching and burstiness cap).
pub(crate) const DIM_REQUEST_BATCH_SIZE: usize = 64;

/// Maximum number of items bundled into a single `DimResult` message.
pub(crate) const DIM_RESULT_CHUNK_SIZE: usize = 64;

/// Bounded tries for handing a dimension chunk to the (64-slot) result channel before the
/// chunk is parked for the next pass: a blocking `send` here parks the only dim worker and
/// stalls every later probe behind it until the main thread happens to drain.
pub(crate) const DIM_RESULT_SEND_MAX_ATTEMPTS: u32 = 100;

pub(crate) const DIM_RESULT_SEND_RETRY_SLEEP_MS: u64 = 2;
