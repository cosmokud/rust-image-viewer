//! Extension matching helpers (case-insensitive, extension only, no filesystem access).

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

/// Case-insensitive match of the path's extension against any candidate; `false` when there
/// is no extension or it is not valid UTF-8.
pub(crate) fn extension_matches(path: &Path, candidates: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            candidates
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        })
        .unwrap_or(false)
}

/// `true` for a camera RAW extension, whether or not this machine has the WIC codec for it.
pub(crate) fn is_raw_extension(path: &Path) -> bool {
    extension_matches(path, RAW_IMAGE_EXTENSIONS)
}

/// Alias of [`is_raw_extension`] for callers that ask about the file rather than its extension.
pub(crate) fn is_raw_image(path: &Path) -> bool {
    is_raw_extension(path)
}

/// Case-insensitive single-extension check; `false` when there is no extension or it is not
/// valid UTF-8.
pub(crate) fn extension_is(path: &Path, candidate: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case(candidate))
        .unwrap_or(false)
}
