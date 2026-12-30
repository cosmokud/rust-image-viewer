//! Decode constants: extension sets, streaming channel capacity, RAW preview side gate,
//! GIF window/budget thresholds.

#![allow(unused_imports)]

use super::*;

use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use jwalk::WalkDir;
use memmap2::MmapOptions;
use rayon::slice::ParallelSliceMut;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
#[cfg(target_os = "windows")]
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
        },
        UI::Shell::{IShellLinkW, SHGetPathFromIDListEx, ShellLink, GPFIDL_DEFAULT},
    },
};
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_image::image::Image as ZuneImage;

/// Extensions routed to the `zune-image` static path (`should_decode_static_with_zune`):
/// jpg/jpeg/png direct interleaved fast paths, bmp/psd generic; no WebP (libwebp, `image`).
pub(crate) const ZUNE_STATIC_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "bmp", "psd"];

/// Camera RAW extensions decoded through Windows WIC (Microsoft Raw Image Extension).
/// Installed codecs vary per machine, so a listed extension is a request, not a promise:
/// an undecodable file returns an `Err` instead of being treated as non-media.
pub(crate) const RAW_IMAGE_EXTENSIONS: &[&str] = &[
    "3fr", "ari", "arq", "arw", "bay", "cap", "cr2", "cr3", "crw", "dcr", "dcs", "dng", "drf",
    "eip", "erf", "fff", "iiq", "k25", "kdc", "mdc", "mef", "mos", "mrw", "nef", "nrw", "obm",
    "orf", "pef", "ptx", "pxn", "r3d", "raf", "raw", "rw2", "rwl", "rwz", "sr2", "srf", "srw",
    "x3f",
];

/// Extensions treated as JPEG: `turbojpeg` fast path, zune-jpeg RGBA output, EXIF IFD1
/// thumbnail fast path, and the `image`-crate fallback.
pub(crate) const ZUNE_JPEG_EXTENSIONS: &[&str] = &["jpg", "jpeg"];

/// Streaming channel bound shared by the GIF/APNG/WebP workers: decoded frames buffered
/// between producer and UI before `send` blocks (each is RGBA + pre-built `ColorImage`).
pub(crate) const WEBP_STREAM_CHANNEL_CAPACITY: usize = 96;

/// Side gate in `decode_raw_primary`: at or below this side a WIC RAW decode may use the
/// embedded preview or a codec-scaled decode instead of a full demosaic. NOTE: that RAW
/// branch is unreachable today; live callers pass `prefer_raw_thumbnail_or_scaled` explicitly
/// (true for grid/thumbnail decodes, false for Solo/Floating loads).
pub(crate) const RAW_THUMBNAIL_PREFERENCE_MAX_SIDE: u32 = 2048;

/// Frames kept in the GIF sliding window (`AnimationStorage::GifWindow`) once a GIF exceeds
/// `GIF_FULL_DECODE_BUDGET_BYTES`; seeks re-decode a window and prefetch the next at halfway.
pub(crate) const GIF_FRAME_WINDOW_SIZE: usize = 72;

/// Estimated decoded bytes (RGBA pixels + pre-built `ColorImage`, 8 bytes/px summed over all
/// frames) under which GIF and APNG load/stream in full — the all-frames-in-RAM model (the UI
/// appends streamed frames to `LoadedImage::frames`), so seeking is a plain frame swap.
/// `gif_decode` switches to the sliding window at `>=`, `animation_stream_kind` only streams
/// below it, and the GIF/APNG stream workers stop sending at `>=` as a safety net.
pub(crate) const GIF_FULL_DECODE_BUDGET_BYTES: usize = 1024 * 1024 * 1024;
