//! Which frame is on screen and the dimensions it occupies.

#![allow(unused_imports)]

use super::*;

use crate::image_metadata::EffectiveVisualMetadata;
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
    /// RGBA of one composited screen, resized to the target dimensions.
    #[allow(dead_code)]
    pub(crate) fn screen_frame(
        screen: &mut gif_dispose::Screen,
        target_width: u32,
        target_height: u32,
        gif_filter: FilterType,
        delay_ms: u32,
    ) -> Result<ImageFrame, String> {
        Self::screen_frame_with_visual(
            screen,
            target_width,
            target_height,
            gif_filter,
            delay_ms,
            &EffectiveVisualMetadata::default(),
        )
    }

    /// [`Self::screen_frame`] with orientation/crop/ICC/XMP applied before the target resize.
    pub(crate) fn screen_frame_with_visual(
        screen: &mut gif_dispose::Screen,
        target_width: u32,
        target_height: u32,
        gif_filter: FilterType,
        delay_ms: u32,
        visual: &EffectiveVisualMetadata,
    ) -> Result<ImageFrame, String> {
        let rgba = screen.pixels_rgba();
        let (contiguous, src_w, src_h) = rgba.to_contiguous_buf();

        let mut pixels = Vec::with_capacity(src_w.saturating_mul(src_h).saturating_mul(4));
        for px in contiguous.iter() {
            pixels.push(px.r);
            pixels.push(px.g);
            pixels.push(px.b);
            pixels.push(px.a);
        }

        let src_w_u32 = src_w as u32;
        let src_h_u32 = src_h as u32;
        // The target was derived from the display size, so orienting and cropping first lands
        // exactly on it.
        let max_side = target_width.max(target_height).max(1);
        let (final_w, final_h, final_pixels) = apply_visual_metadata(
            pixels,
            src_w_u32,
            src_h_u32,
            Some(max_side),
            gif_filter,
            visual,
        )?;

        Ok(ImageFrame::from_rgba(
            final_pixels,
            final_w,
            final_h,
            delay_ms,
        ))
    }

    /// Fast load for animated WebP: decode only the first frame so the UI can
    /// show something immediately.  Returns a single-frame `LoadedImage` that
    /// appears static.  Call `load_full_animated_webp` later to get all frames.
    ///
    /// For GIF or non-animated WebP files this falls through to the normal loader.
    #[allow(dead_code)]
    pub fn load_first_frame_only(
        path: &Path,
        max_texture_side: Option<u32>,
        downscale_filter: FilterType,
        gif_filter: FilterType,
    ) -> Result<Self, String> {
        Self::load_first_frame_only_with_options(
            path,
            max_texture_side,
            downscale_filter,
            gif_filter,
            &crate::image_metadata::MetadataOptions::default(),
            false,
        )
    }

    /// [`Self::load_first_frame_only`] with metadata options and the RAW thumbnail preference.
    pub fn load_first_frame_only_with_options(
        path: &Path,
        max_texture_side: Option<u32>,
        downscale_filter: FilterType,
        gif_filter: FilterType,
        opts: &crate::image_metadata::MetadataOptions,
        prefer_raw_thumbnail_or_scaled: bool,
    ) -> Result<Self, String> {
        if extension_is(path, "gif") {
            // One composited frame now; the caller streams the rest in the background when
            // `animation_stream_kind` qualifies the file (over-budget GIFs take the windowed
            // loader instead). Decoding the whole animation here is what made large GIFs
            // spin for seconds before showing anything.
            return Self::load_gif_first_frame_with_options(
                path,
                max_texture_side,
                gif_filter,
                opts,
            );
        }
        if extension_is(path, "png") && Self::is_animated_png(path) {
            // Animated PNG first frame (composited), like the WebP fast path below.
            return match Self::load_apng_first_frame_with_options(
                path,
                max_texture_side,
                gif_filter,
                opts,
            ) {
                Ok(img) => Ok(img),
                Err(_) => Self::load_static_with_options(
                    path,
                    max_texture_side,
                    downscale_filter,
                    opts,
                    prefer_raw_thumbnail_or_scaled,
                    None,
                ),
            };
        }
        if extension_is(path, "webp") {
            // Try to decode just the first frame of an animated WebP.
            match Self::load_webp_first_frame_with_options(path, max_texture_side, gif_filter, opts)
            {
                Ok(img) => Ok(img),
                // Fall back to the normal static path if the fast path fails.
                Err(_) => Self::load_static_with_options(
                    path,
                    max_texture_side,
                    downscale_filter,
                    opts,
                    prefer_raw_thumbnail_or_scaled,
                    None,
                ),
            }
        } else {
            // Everything else: the normal full loader.
            Self::load_with_max_texture_side_and_options(
                path,
                max_texture_side,
                downscale_filter,
                gif_filter,
                opts,
                prefer_raw_thumbnail_or_scaled,
                None,
            )
        }
    }
}
