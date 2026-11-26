//! 90Â° RGBA buffer rotation primitives.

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

fn rotate_pixels_90<T: Copy>(
    src: &[T],
    old_width: usize,
    old_height: usize,
    clockwise: bool,
) -> Vec<T> {
    if old_width == 0 || old_height == 0 || src.len() != old_width * old_height {
        return Vec::new();
    }
    let new_width = old_height;
    let new_height = old_width;
    let mut dst = Vec::with_capacity(new_width * new_height);
    // SAFETY: Every index in `0..new_width * new_height` is written once below before `set_len`.
    let out = dst.spare_capacity_mut();
    for y in 0..old_height {
        for x in 0..old_width {
            let (new_x, new_y) = if clockwise {
                (old_height - 1 - y, x)
            } else {
                (y, old_width - 1 - x)
            };
            out[new_y * new_width + new_x].write(src[y * old_width + x]);
        }
    }
    // SAFETY: All `new_width * new_height` elements were initialized.
    unsafe {
        dst.set_len(new_width * new_height);
    }
    dst
}

fn rotate_frame_90(frame: &ImageFrame, clockwise: bool) -> ImageFrame {
    let old_width = frame.width as usize;
    let old_height = frame.height as usize;
    let new_width = old_height;
    let new_height = old_width;

    let (src_rgba, remainder) = frame.pixels.as_chunks::<4>();
    let new_pixels = if remainder.is_empty() && src_rgba.len() == old_width * old_height {
        let rotated = rotate_pixels_90(src_rgba, old_width, old_height, clockwise);
        let mut bytes = Vec::with_capacity(rotated.len() * 4);
        for px in rotated {
            bytes.extend_from_slice(&px);
        }
        bytes
    } else {
        Vec::new()
    };

    let color_image = frame
        .color_image
        .as_ref()
        .filter(|img| {
            img.size == [old_width, old_height] && img.pixels.len() == old_width * old_height
        })
        .map(|img| {
            let rotated = rotate_pixels_90(&img.pixels, old_width, old_height, clockwise);
            std::sync::Arc::new(egui::ColorImage::new([new_width, new_height], rotated))
        })
        .or_else(|| {
            if !new_pixels.is_empty() && new_width > 0 && new_height > 0 {
                Some(crate::texture_upload::rgba_slice_to_color_image(
                    new_width as u32,
                    new_height as u32,
                    &new_pixels,
                ))
            } else {
                None
            }
        });

    ImageFrame {
        pixels: new_pixels,
        width: new_width as u32,
        height: new_height as u32,
        delay_ms: frame.delay_ms,
        color_image,
    }
}

/// Rotate a frame 90 degrees clockwise
pub(crate) fn rotate_frame_90_cw(frame: &ImageFrame) -> ImageFrame {
    rotate_frame_90(frame, true)
}

/// Rotate a frame 90 degrees counter-clockwise
pub(crate) fn rotate_frame_90_ccw(frame: &ImageFrame) -> ImageFrame {
    rotate_frame_90(frame, false)
}
