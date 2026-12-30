//! Module map for the split of `image_loader.rs`.
//!
//! `LoadedImage` ([`loaded`]) is the decoded payload every consumer shares; `ImageFrame`,
//! `MediaType`, animation storage and the extension tables live in [`types`]. The rest of the
//! module is the decode path that produces it.
//!
//! | Concern | Where |
//! | --- | --- |
//! | Decode allocation budget | [`budget`] |
//! | Oversized-decode gate | [`large_decode`] |
//! | Available-RAM guard | [`memory_budget`] |
//! | Extension sets and decode constants | [`constants`] |
//! | Reader abstraction over files | [`reader`] |
//! | Static decode routing, metadata pipeline | [`decode_static`] |
//! | `zune-image` static path | [`zune`] |
//! | `image`-crate fallback | [`image_decode`] |
//! | Optional libjpeg-turbo JPEG path (feature `turbojpeg`, module is cfg-gated) | `turbojpeg_decode` |
//! | Native libwebp static WebP | [`webp_native`] |
//! | Dimension/metadata probing (no pixel decode) | [`probe`] |
//! | EXIF IFD1 thumbnail fast path | [`exif`] |
//! | Pure-Rust embedded RAW JPEG previews | [`raw_preview`] |
//! | Extension helpers and `.lnk` folder shortcuts | [`extensions`], [`shortcuts`] |
//! | Media type, extension tables, frames, animation storage | [`types`] |
//! | Directory enumeration (folders first, natural order) | [`directory`] |
//! | Loading entry points | [`load`], [`constructors`] |
//! | On-screen frame, first-frame load, display size, rotation | [`screen_frame`], [`display`], [`rotation`], [`rotate`] |
//! | Natural filename ordering | [`sorting`] |
//! | GIF decode and disposal | [`gif_decode`] |
//! | Animated-format stream dispatch | [`anim_stream`] |
//! | Animated WebP (streamed) | [`webp_stream`], [`webp_frames`] |
//! | Animated PNG | [`apng`] |
//! | Camera RAW via Windows WIC | [`wic_raw`] |
//! | Shared animation interface (GIF, APNG, WebP) | [`animation`] |

#![allow(unused_imports)]

pub(crate) mod anim_stream;
pub(crate) mod animation;
pub(crate) mod apng;
pub(crate) mod budget;
pub(crate) mod constants;
pub(crate) mod constructors;
pub(crate) mod decode_static;
pub(crate) mod directory;
pub(crate) mod display;
pub(crate) mod exif;
pub(crate) mod extensions;
pub(crate) mod gif_decode;
pub(crate) mod image_decode;
pub(crate) mod large_decode;
pub(crate) mod load;
pub(crate) mod loaded;
pub(crate) mod memory_budget;
#[cfg(test)]
mod metadata_tests;
#[cfg(test)]
mod multi_metadata_tests;
pub(crate) mod probe;
pub(crate) mod raw_preview;
pub(crate) mod reader;
pub(crate) mod rotate;
pub(crate) mod rotation;
pub(crate) mod screen_frame;
pub(crate) mod shortcuts;
pub(crate) mod sorting;
pub(crate) mod tests;
#[cfg(feature = "turbojpeg")]
pub(crate) mod turbojpeg_decode;
pub(crate) mod types;
pub(crate) mod webp_frames;
pub(crate) mod webp_native;
pub(crate) mod webp_stream;
pub(crate) mod wic_raw;
pub(crate) mod zune;

pub(crate) use anim_stream::*;
pub(crate) use animation::*;
pub(crate) use apng::*;
pub(crate) use budget::*;
pub(crate) use constants::*;
pub(crate) use constructors::*;
pub(crate) use decode_static::*;
pub(crate) use directory::*;
pub(crate) use display::*;
pub(crate) use exif::*;
pub(crate) use extensions::*;
pub(crate) use gif_decode::*;
pub(crate) use image_decode::*;
pub(crate) use large_decode::*;
pub(crate) use load::*;
pub(crate) use loaded::*;
pub(crate) use memory_budget::*;
pub(crate) use probe::*;
pub(crate) use raw_preview::*;
pub(crate) use reader::*;
pub(crate) use rotate::*;
pub(crate) use rotation::*;
pub(crate) use screen_frame::*;
pub(crate) use shortcuts::*;
pub(crate) use sorting::*;
pub(crate) use tests::*;
#[cfg(feature = "turbojpeg")]
pub(crate) use turbojpeg_decode::*;
pub(crate) use types::*;
pub(crate) use webp_frames::*;
pub(crate) use webp_native::*;
pub(crate) use webp_stream::*;
pub(crate) use wic_raw::*;
pub(crate) use zune::*;
