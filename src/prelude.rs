//! Crate-wide re-export surface: many modules start with `use crate::prelude::*;` instead of
//! repeating std/crate/third-party imports. `#![allow(unused_imports)]` is required because each
//! importer uses only a subset; adding a name here is crate-wide API (watch for glob collisions).

#![allow(unused_imports)]

pub(crate) use crate::config::{
    Action, Config, CopyPathSeparator, InputBinding, MangaVirtualizationBackend, MouseGesture,
    NumpadKey, ScrollDirection, ShortcutKey, ShortcutModifier, StartupWindowMode, VideoSeekPolicy,
    WindowTitlePathMode,
};

pub(crate) use crate::first_frame::FirstFrame;

pub(crate) use crate::folder_travel_cache::{
    lookup_folder_travel_position, store_folder_travel_position, FolderTravelLayoutMode,
    FolderTravelPosition,
};

pub(crate) use hashbrown::{HashMap, HashSet};

pub(crate) use crate::image_loader::{
    get_media_in_directory, get_media_type, is_supported_video, probe_image,
    probe_image_dimensions, probe_image_dimensions_with_options, resolve_folder_shortcut_target,
    ImageFrame, LoadedImage, MediaType, FOLDER_UP_ENTRY_NAME,
};

pub(crate) use crate::image_resize::downscale_rgba_if_needed;

pub(crate) use crate::manga_loader::{
    compute_tall_tiled_dimensions, eviction_keep_tile_range, should_tile_vertically,
    slice_rgba_into_vertical_tiles, visible_tile_range, DecodedImage, DecodedTile, MangaLoader,
    MangaMediaType, MangaTextureCache, MangaTileSlot, RetryRepair, TiledMangaTexture, VisibleRetry,
    LOD_SIDE_BUCKETS, MANGA_TALL_ASPECT_RATIO, MANGA_TALL_TILE_MIN_HEIGHT, MANGA_TILE_HEIGHT,
    PRIORITY_JUMP_TARGET, PRIORITY_OFF_SCREEN_BASE, PRIORITY_ON_SCREEN_BASE, PRIORITY_URGENT_RETRY,
};

pub(crate) use crate::manga_spatial::{MangaSpatialIndex, SpatialRect, STRIP_QUERY_HALF_WIDTH};

pub(crate) use crate::media_index::{DirectoryScanResult, MediaDirectoryIndex};

pub(crate) use crate::metadata_cache::{
    configure_metadata_cache_size_limit, lookup_cached_dimensions,
    lookup_cached_dimensions_batch_with_options, lookup_cached_dimensions_with_options,
    metadata_cache_stats, set_metadata_cache_enabled, store_cached_dimensions,
    store_probed_dimensions, CachedMediaKind, CachedProbedDims,
};

pub(crate) use crate::image_metadata::{probe_metadata_cached, MetadataOptions};

pub(crate) use crate::perf_metrics::{Metric, PerfMetrics};

#[cfg(target_os = "windows")]
pub(crate) use crate::single_instance::{FileReceiver, SingleInstanceResult};

pub(crate) use crate::video_player::{
    create_video_player_with_fallback, detect_video_acceleration_capabilities, format_duration,
    frame_has_pixels, gstreamer_runtime_available, run_gst_with_timeout, short_language_tag,
    video_frame_to_rgba, AssFontAttachment, AssOverlayRenderer, AssRawEvent, AssRenderedFrame,
    AssTrackPayload, ParsedSubtitleTrack, SharedGpuBackend, SharedGpuVideoFrame, SubtitleCue,
    SubtitleSpan, VideoAudioSelection, VideoColorMatrix, VideoColorRange, VideoFrame,
    VideoPixelFormat, VideoPlayer, VideoSeekMode, VideoSubtitleSelection, VideoTrackInfo,
    VideoTrackSelectionSnapshot,
};

pub(crate) use crate::video_thumbnail::{
    extract_video_first_frame_without_gstreamer, probe_video_dimensions_with_gstreamer,
    probe_video_dimensions_without_gstreamer,
};

pub(crate) use crate::viewer_mode::{
    MangaLayoutMode, Mode, ModeEvent, ModeState, TitlebarToggleReturnMode,
};

pub(crate) use eframe::egui;

pub(crate) use image::imageops::FilterType;

pub(crate) use parking_lot::Mutex;

pub(crate) use smallvec::SmallVec;

pub(crate) use std::cell::{Cell, RefCell};

pub(crate) use std::collections::{hash_map::DefaultHasher, VecDeque};

pub(crate) use std::fs;

pub(crate) use std::hash::{Hash, Hasher};

#[cfg(target_os = "windows")]
pub(crate) use std::os::windows::ffi::OsStrExt;

#[cfg(target_os = "windows")]
pub(crate) use std::os::windows::process::CommandExt;

pub(crate) use std::path::{Path, PathBuf};

pub(crate) use std::sync::{Arc, OnceLock};

pub(crate) use std::time::{Duration, Instant, UNIX_EPOCH};

#[cfg(target_os = "windows")]
pub(crate) use windows::{
    core::PCWSTR,
    Win32::Foundation::RPC_E_CHANGED_MODE,
    Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
    Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems},
};
