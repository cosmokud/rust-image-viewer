//! Header-only dimension probing.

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

/// Fast image dimension probe using header-only parsing.
/// Returns `None` when dimensions are unavailable or cannot fit in `u32`.
pub fn probe_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    // RAW containers are often not understood by `imagesize` (CR3 is ISO-BMFF, RAF has its
    // own header), and the WIC codec is the same one the decode path uses, so their answer
    // cannot disagree with what actually gets decoded.
    if is_raw_image(path) {
        if let Ok((width, height)) = probe_wic_raw_dimensions(path) {
            return Some((width, height));
        }
    }

    let size = imagesize::size(path).ok()?;
    let width = u32::try_from(size.width).ok()?;
    let height = u32::try_from(size.height).ok()?;

    if width == 0 || height == 0 {
        return None;
    }

    Some((width, height))
}
