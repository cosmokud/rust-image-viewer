//! Image metadata probing and visual application.
//!
//! A single gated pipeline: [`extract`] pulls raw chunks out of the container, the
//! per-standard parsers summarize them, and [`apply`] turns orientation, XMP
//! adjustments and ICC profiles into display-ready pixels.

// Wired into the app by a later issue; keep the module's surface warning-free until then.
#![allow(dead_code, unused_imports)]

mod apply;
mod c2pa;
mod cache;
mod exif_parse;
mod extract;
mod icc;
mod iptc;
mod makernotes;
mod types;
mod xmp;

#[cfg(test)]
pub(crate) mod multi_tests;
#[cfg(test)]
mod tests;

pub use apply::{
    apply_icc_to_srgb_rgba8, apply_orientation_dims, apply_orientation_rgba8,
    apply_xmp_adjustments_rgba8, apply_xmp_crop_rgba8, apply_xmp_tonal_rgba8,
    effective_display_dims, xmp_crop_display_dims,
};
pub use cache::{clear_metadata_summary_cache, probe_metadata_cached};
pub use extract::{
    extract_metadata_chunks_from_bytes, extract_metadata_chunks_from_path,
    extract_metadata_chunks_from_reader, RawMetadataChunks,
};
pub use types::{
    probe_flags, C2paSummary, EffectiveVisualMetadata, ExifSummary, IccSummary,
    ImageMetadataSummary, IptcSummary, MakerNoteBlob, MakerNotesSummary, MetadataOptions,
    XmpAdjustments, XmpSummary,
};

use std::path::Path;

/// Probes all enabled metadata standards from a file.
pub fn probe_metadata_from_path(path: &Path, opts: &MetadataOptions) -> ImageMetadataSummary {
    if !opts.any_enabled() {
        return ImageMetadataSummary::default();
    }
    let chunks = extract_metadata_chunks_from_path(path, opts);
    let mut summary = summarize_chunks(&chunks, opts);
    merge_wic_raw_fallback(&mut summary, path, opts);
    summary
}

/// Proprietary RAW containers (CR3, RAF, X3F, IIQ, ...) hide their EXIF/XMP/ICC where our
/// container parsers cannot reach it. WIC exposes it through the installed codec, so it fills
/// only the enabled standards that are still missing, and only for RAW extensions.
fn merge_wic_raw_fallback(summary: &mut ImageMetadataSummary, path: &Path, opts: &MetadataOptions) {
    if !crate::image_loader::is_raw_image(path) {
        return;
    }
    let exif_needs_orientation = opts.exif
        && summary
            .exif
            .as_ref()
            .is_some_and(|exif| exif.orientation.is_none());
    let any_missing = (opts.exif && summary.exif.is_none())
        || (opts.xmp && summary.xmp.is_none())
        || (opts.iptc && summary.iptc.is_none())
        || (opts.icc && summary.icc.is_none())
        || exif_needs_orientation;
    if !any_missing {
        return;
    }

    let wic = crate::image_loader::probe_wic_raw_metadata(path, opts);

    if opts.exif {
        if let Some(exif) = &mut summary.exif {
            if exif.orientation.is_none() {
                exif.orientation = wic.orientation;
            }
        } else if wic.orientation.is_some() || !wic.exif_fields.is_empty() {
            summary.exif = Some(ExifSummary {
                orientation: wic.orientation,
                fields: wic.exif_fields.clone(),
                ..ExifSummary::default()
            });
        }
    }
    if opts.xmp && summary.xmp.is_none() && !wic.xmp_fields.is_empty() {
        summary.xmp = Some(XmpSummary {
            tiff_orientation: if opts.xmp_orientation {
                wic.orientation
            } else {
                None
            },
            fields: wic.xmp_fields.clone(),
            ..XmpSummary::default()
        });
    }
    if opts.iptc && summary.iptc.is_none() && !wic.iptc_fields.is_empty() {
        summary.iptc = Some(IptcSummary {
            fields: wic.iptc_fields.clone(),
            ..IptcSummary::default()
        });
    }
    if opts.icc && summary.icc.is_none() {
        if let Some(profile) = &wic.icc_profile {
            summary.icc = icc::parse_icc(profile);
        }
    }
}

/// Container parsers only, without the WIC codec fallback. RAW probing that opens WIC itself
/// uses this so the file is opened once.
pub(crate) fn probe_metadata_from_path_without_wic(
    path: &Path,
    opts: &MetadataOptions,
) -> ImageMetadataSummary {
    if !opts.any_enabled() {
        return ImageMetadataSummary::default();
    }
    let chunks = extract_metadata_chunks_from_path(path, opts);
    summarize_chunks(&chunks, opts)
}

/// Probes all enabled metadata standards from an in-memory container.
pub fn probe_metadata_from_bytes(bytes: &[u8], opts: &MetadataOptions) -> ImageMetadataSummary {
    if !opts.any_enabled() {
        return ImageMetadataSummary::default();
    }
    let chunks = extract_metadata_chunks_from_bytes(bytes, opts);
    summarize_chunks(&chunks, opts)
}

/// The orientation/crop/ICC subset used for display, from a file.
pub fn probe_effective_visual_from_path(
    path: &Path,
    opts: &MetadataOptions,
) -> EffectiveVisualMetadata {
    if !opts.any_enabled() {
        return EffectiveVisualMetadata::default();
    }
    let summary = probe_metadata_from_path(path, opts);
    effective_from_summary(&summary, opts)
}

/// The orientation/crop/ICC subset used for display, from memory.
pub fn probe_effective_visual_from_bytes(
    bytes: &[u8],
    opts: &MetadataOptions,
) -> EffectiveVisualMetadata {
    if !opts.any_enabled() {
        return EffectiveVisualMetadata::default();
    }
    let summary = probe_metadata_from_bytes(bytes, opts);
    effective_from_summary(&summary, opts)
}

fn summarize_chunks(chunks: &RawMetadataChunks, opts: &MetadataOptions) -> ImageMetadataSummary {
    let mut summary = ImageMetadataSummary::default();

    if opts.exif {
        if let Some(tiff) = &chunks.exif {
            summary.exif = exif_parse::parse_exif(tiff);
        }
    }
    if opts.makernotes {
        if let Some(blob) = &chunks.makernote {
            summary.makernotes = makernotes::parse_maker_notes(blob);
        }
    }
    if opts.iptc {
        if let Some(data) = &chunks.iptc {
            summary.iptc = iptc::parse_iptc(data);
        }
    }
    if opts.xmp {
        if let Some(xml) = &chunks.xmp {
            if let Some((xmp, iptc_core)) = xmp::parse_xmp(xml, opts.iptc) {
                summary.xmp = Some(xmp);
                if let Some(core) = iptc_core {
                    summary.iptc = merge_iptc(summary.iptc.take(), Some(core));
                }
            }
        }
    }
    if opts.c2pa {
        if let Some(data) = &chunks.c2pa {
            summary.c2pa = c2pa::parse_c2pa(data);
        }
    }
    if opts.icc {
        if let Some(data) = &chunks.icc {
            summary.icc = icc::parse_icc(data);
        }
    }
    summary
}

fn merge_iptc(primary: Option<IptcSummary>, secondary: Option<IptcSummary>) -> Option<IptcSummary> {
    match (primary, secondary) {
        (None, None) => None,
        (Some(primary), None) => Some(primary),
        (None, Some(secondary)) => Some(secondary),
        (Some(mut primary), Some(secondary)) => {
            fill_iptc(&mut primary, &secondary);
            for keyword in secondary.keywords {
                if !primary.keywords.contains(&keyword) {
                    primary.keywords.push(keyword);
                }
            }
            for (key, value) in secondary.fields {
                if !primary.fields.iter().any(|(existing_key, existing_value)| {
                    existing_key == &key && existing_value == &value
                }) {
                    primary.fields.push((key, value));
                }
            }
            Some(primary)
        }
    }
}

fn fill_iptc(target: &mut IptcSummary, source: &IptcSummary) {
    macro_rules! fill {
        ($($field:ident),*) => {
            $(
                if target.$field.is_none() {
                    target.$field = source.$field.clone();
                }
            )*
        };
    }
    fill!(
        creator,
        copyright,
        headline,
        caption,
        credit,
        source,
        city,
        country,
        date_created
    );
}

fn effective_from_summary(
    summary: &ImageMetadataSummary,
    opts: &MetadataOptions,
) -> EffectiveVisualMetadata {
    let mut visual = EffectiveVisualMetadata::default();
    if let Some(exif) = &summary.exif {
        if let Some(orientation) = exif.orientation {
            visual.orientation = orientation;
        }
    }
    if opts.xmp_orientation {
        if let Some(xmp) = &summary.xmp {
            if let Some(orientation) = xmp.tiff_orientation {
                visual.orientation = orientation;
            } else if let Some(degrees) = xmp.crs_orientation {
                visual.orientation = orientation_from_degrees(degrees);
            }
        }
    }
    visual.orientation = visual.orientation.clamp(1, 8);
    if opts.xmp_adjustments {
        visual.xmp_adjustments = summary.xmp.as_ref().and_then(|xmp| xmp.adjustments.clone());
    }
    if opts.icc {
        visual.icc_profile = summary.icc.as_ref().map(|icc| icc.profile_bytes.clone());
    }
    visual
}

/// The display-affecting subset of a probed summary, gated by `opts`.
pub fn effective_visual_metadata(
    summary: &ImageMetadataSummary,
    opts: &MetadataOptions,
) -> EffectiveVisualMetadata {
    effective_from_summary(summary, opts)
}

/// The orientation a summary describes, without applying it.
///
/// Returns `(exif_orientation, xmp_orientation)` where `0` means absent and EXIF wins unless
/// XMP orientation is enabled in `opts`.
pub fn summary_orientations(summary: &ImageMetadataSummary, opts: &MetadataOptions) -> (u8, u8) {
    let exif = summary
        .exif
        .as_ref()
        .and_then(|exif| exif.orientation)
        .filter(|value| (1..=8).contains(value))
        .unwrap_or(0);
    let xmp = summary
        .xmp
        .as_ref()
        .and_then(|xmp| {
            xmp.tiff_orientation
                .or_else(|| xmp.crs_orientation.map(orientation_from_degrees))
        })
        .filter(|value| (1..=8).contains(value))
        .unwrap_or(0);
    let exif = if opts.exif { exif } else { 0 };
    let xmp = if opts.xmp && opts.xmp_orientation {
        xmp
    } else {
        0
    };
    (exif, xmp)
}

/// The crop rectangle a summary carries, as final `(width, height)` after orientation,
/// or `None` when no usable crop is present (or XMP adjustments are disabled).
pub fn summary_crop_display_dims(
    summary: &ImageMetadataSummary,
    opts: &MetadataOptions,
    raw_w: u32,
    raw_h: u32,
) -> Option<(u32, u32)> {
    if !opts.xmp_adjustments {
        return None;
    }
    let adjustments = summary.xmp.as_ref()?.adjustments.as_ref()?;
    let orientation = effective_from_summary(summary, opts).orientation;
    xmp_crop_display_dims(raw_w, raw_h, orientation, adjustments)
}

/// Maps a `crs:Orientation` rotation in degrees onto an EXIF orientation.
pub fn orientation_from_degrees(degrees: u8) -> u8 {
    match u16::from(degrees) {
        90 => 6,
        180 => 3,
        // 270 cannot be stored in a u8; some writers use quarter turns instead.
        1 => 6,
        2 => 3,
        3 => 8,
        _ => 1,
    }
}
