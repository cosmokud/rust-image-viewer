//! High-performance Image & Video Viewer for Windows 10/11
//! Built with Rust + egui (eframe) + GStreamer
//!
//! Crate-root wiring only: module declarations and the conditional mimalloc
//! `#[global_allocator]`; `main()` is [`app::bootstrap::main`], pulled into the crate root via
//! `pub(crate) use app::*;`. Everything else lives in [`app`].

#![windows_subsystem = "windows"]

mod app;
mod prelude;

pub(crate) use app::*;

mod app_dirs;

mod async_runtime;

mod cache_key;

mod config;

mod diag;

mod first_frame;

mod folder_travel_cache;

mod image_loader;

mod image_metadata;

mod image_resize;

mod manga_loader;

mod manga_spatial;

mod media_index;

mod metadata_cache;

mod perf_metrics;

mod probe_gpu;
mod probe_video;

mod settings_registry;

#[cfg(target_os = "windows")]
mod single_instance;

mod texture_upload;

mod updater;

mod video_player;

mod video_thumbnail;

mod viewer_mode;

mod wgpu_shaders;

mod work_queue;

mod window_geometry;

#[cfg(target_os = "windows")]
mod windows_env;

#[cfg(target_os = "windows")]
mod windows_zoom_stage;

#[cfg(all(target_os = "windows", feature = "mimalloc-allocator"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;
