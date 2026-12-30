//! Cached capability probes: GStreamer runtime DLLs and `gstd3d12` plugin availability.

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

/// Process-wide capability snapshot, computed once by `detect_video_acceleration_capabilities`.
#[derive(Clone, Copy, Debug, Default)]
pub struct VideoAccelerationCapabilities {
    /// GStreamer runtime DLLs load. Not a hardware-decoder probe (`gstreamer_runtime_available`).
    pub hardware_decode_available: bool,
    /// `hardware_decode_available` && `gstd3d12-1.0-0.dll` loads; no D3D12 device is created.
    pub d3d12_available: bool,
}

#[cfg(target_os = "windows")]
pub(crate) fn detect_d3d12_decode_available() -> bool {
    try_load_library_windows("gstd3d12-1.0-0.dll")
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn detect_d3d12_decode_available() -> bool {
    false
}

pub fn detect_video_acceleration_capabilities() -> VideoAccelerationCapabilities {
    pub(crate) static CAPS: OnceLock<VideoAccelerationCapabilities> = OnceLock::new();
    *CAPS.get_or_init(|| {
        let hardware_decode_available = gstreamer_runtime_available();
        let d3d12_available = hardware_decode_available && detect_d3d12_decode_available();

        VideoAccelerationCapabilities {
            hardware_decode_available,
            d3d12_available,
        }
    })
}

#[cfg(target_os = "windows")]
pub(crate) fn try_load_library_windows(dll_name: &str) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::libloaderapi::{FreeLibrary, LoadLibraryW};

    let wide: Vec<u16> = OsStr::new(dll_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` is a NUL-terminated UTF-16 buffer valid for the call; `LoadLibraryW` returns
    // a module handle or null (null is checked before `FreeLibrary`), and `FreeLibrary` releases
    // the reference `LoadLibraryW` just took. No pointer escapes this block.
    unsafe {
        let module = LoadLibraryW(wide.as_ptr());
        if module.is_null() {
            return false;
        }
        FreeLibrary(module);
    }

    true
}

pub fn gstreamer_runtime_available() -> bool {
    pub(crate) static GST_RUNTIME_AVAILABLE: OnceLock<bool> = OnceLock::new();
    *GST_RUNTIME_AVAILABLE.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            configure_gstreamer_env_windows();

            // Cached by OnceLock above: configure env, then probe the GStreamer runtime DLL list
            // (first missing fails). Mirrors build.rs delay-loads minus unused gstpbutils.
            for dll in [
                "gstreamer-1.0-0.dll",
                "gstbase-1.0-0.dll",
                "gstapp-1.0-0.dll",
                "gstvideo-1.0-0.dll",
                "gstaudio-1.0-0.dll",
                "glib-2.0-0.dll",
                "gobject-2.0-0.dll",
                "gmodule-2.0-0.dll",
                "gthread-2.0-0.dll",
                "gio-2.0-0.dll",
            ] {
                if !try_load_library_windows(dll) {
                    return false;
                }
            }

            true
        }

        #[cfg(not(target_os = "windows"))]
        {
            true
        }
    })
}
