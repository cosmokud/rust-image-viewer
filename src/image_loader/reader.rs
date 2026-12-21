//! The reader abstraction used for media files, plus WebP animation buffering.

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

pub(crate) trait BufReadSeek: BufRead + Seek {}

impl<T: BufRead + Seek> BufReadSeek for T {}

pub(crate) fn open_media_reader(path: &Path) -> Result<Box<dyn BufReadSeek>, String> {
    let file = File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;

    // SAFETY: We keep the mapping owned inside `Cursor<Mmap>` and never mutate through it.
    // If memory mapping fails (e.g. permission/platform constraints), we fall back to buffered I/O.
    match unsafe { MmapOptions::new().map(&file) } {
        Ok(mapped) => Ok(Box::new(Cursor::new(mapped))),
        Err(_) => Ok(Box::new(BufReader::new(file))),
    }
}

/// Whole-file bytes for an in-memory decoder: a read-only memory map when one can be created,
/// an owned copy otherwise (empty files, permission/platform constraints).
pub(crate) enum MediaBytes {
    Mapped(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl MediaBytes {
    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Self::Mapped(mapped) => mapped,
            Self::Owned(bytes) => bytes,
        }
    }
}

/// Opens `path` as a contiguous byte slice without copying when memory mapping succeeds; a
/// `std::io::Cursor` over the slice implements the `BufRead + Seek` bound the zune decoders take.
pub(crate) fn open_media_bytes(path: &Path) -> Result<MediaBytes, String> {
    let file = File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;
    // SAFETY: the map is read-only and owned by the returned value; the file is never mutated.
    match unsafe { MmapOptions::new().map(&file) } {
        Ok(mapped) => Ok(MediaBytes::Mapped(mapped)),
        Err(_) => {
            let bytes = std::fs::read(path).map_err(|e| format!("Failed to read file: {}", e))?;
            Ok(MediaBytes::Owned(bytes))
        }
    }
}

pub(crate) fn read_webp_animation_buffer(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("Failed to read WEBP file: {}", e))
}

pub(crate) fn webp_frame_delay_ms(prev_timestamp: i32, current_timestamp: i32) -> u32 {
    let delay = current_timestamp.saturating_sub(prev_timestamp);
    if delay <= 0 {
        100
    } else {
        delay as u32
    }
}
