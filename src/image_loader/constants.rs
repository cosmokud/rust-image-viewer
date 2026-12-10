//! Decode constants: extension sets, channel capacities, GIF window thresholds.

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

pub(crate) const ZUNE_STATIC_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "psd"];

/// Camera RAW extensions decoded through Windows WIC (Microsoft Raw Image Extension).
/// Installed codecs vary per machine, so a listed extension is a request, not a promise:
/// an undecodable file returns an `Err` instead of being treated as non-media.
pub(crate) const RAW_IMAGE_EXTENSIONS: &[&str] = &[
    "3fr", "ari", "arq", "arw", "bay", "cap", "cr2", "cr3", "crw", "dcr", "dcs", "dng", "drf",
    "eip", "erf", "fff", "iiq", "k25", "kdc", "mdc", "mef", "mos", "mrw", "nef", "nrw", "obm",
    "orf", "pef", "ptx", "pxn", "r3d", "raf", "raw", "rw2", "rwl", "rwz", "sr2", "srf", "srw",
    "x3f",
];

pub(crate) const ZUNE_JPEG_EXTENSIONS: &[&str] = &["jpg", "jpeg"];

pub(crate) const WEBP_STREAM_CHANNEL_CAPACITY: usize = 96;

/// Up to this texture side a RAW load is a grid/thumbnail request, so WIC may serve the
/// embedded preview or a codec-scaled decode instead of a full demosaic. Solo and fullscreen
/// requests above it get the full frame (scaled by the codec when it exceeds the limit).
pub(crate) const RAW_THUMBNAIL_PREFERENCE_MAX_SIDE: u32 = 2048;

pub(crate) const GIF_FRAME_WINDOW_SIZE: usize = 72;

/// Estimated decoded bytes (RGBA pixels + pre-built ColorImage, 8 bytes/px summed over all
/// frames) up to which a GIF is decoded in full up front — the same all-frames-in-RAM model
/// animated WebP streaming uses, which makes seeking a plain frame swap. Only above this
/// budget does the sliding window keep RAM bounded for monster GIFs.
pub(crate) const GIF_FULL_DECODE_BUDGET_BYTES: usize = 1024 * 1024 * 1024;
