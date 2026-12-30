//! `LoadedImage::from_single_frame` (the `load_*` entry points live in `load.rs` and
//! `decode_static.rs`).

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

impl LoadedImage {
    /// Wrap one already-decoded frame as a single-frame `FullyDecoded` image. `original_*` are
    /// the on-screen display dimensions (orientation/crop applied) the caller computed; no
    /// metadata or scaling is applied here.
    pub fn from_single_frame(
        path: PathBuf,
        frame: ImageFrame,
        original_width: u32,
        original_height: u32,
    ) -> Self {
        Self {
            path,
            frames: vec![frame],
            current_frame: 0,
            last_frame_time: Instant::now(),
            original_width,
            original_height,
            animation_storage: AnimationStorage::FullyDecoded,
        }
    }
}
