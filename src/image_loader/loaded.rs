//! `LoadedImage`: the decoded image payload shared by every loader and consumer.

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

/// A decoded image. `frames` holds every frame for `FullyDecoded` storage, or only the
/// current window for `GifWindow` (where `current_frame` is window-relative and
/// `frame_count()`/`current_frame_index()` route through `AnimationStorage`).
/// `original_width`/`original_height` are the on-screen display size (orientation/crop
/// applied) and are swapped in place by each 90-degree rotation; `last_frame_time` drives
/// `update_animation`.
pub struct LoadedImage {
    pub path: PathBuf,
    pub frames: Vec<ImageFrame>,
    pub current_frame: usize,
    pub last_frame_time: Instant,
    pub original_width: u32,
    pub original_height: u32,
    pub(crate) animation_storage: AnimationStorage,
}
