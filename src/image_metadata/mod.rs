//! Image metadata probing and visual application.
//!
//! A single gated pipeline: [`extract`] pulls raw chunks out of the container, the
//! per-standard parsers summarize them, and [`apply`] turns orientation, XMP
//! adjustments and ICC profiles into display-ready pixels.

// Wired into the app by a later issue; keep the module's surface warning-free until then.
#![allow(dead_code, unused_imports)]

mod apply;
mod c2pa;
mod exif_parse;
mod extract;
mod icc;
mod iptc;
mod makernotes;
mod types;
mod xmp;

#[cfg(test)]
mod tests;

pub use apply::{
    apply_icc_to_srgb_rgba8, apply_orientation_dims, apply_orientation_rgba8,
    apply_xmp_adjustments_rgba8, effective_display_dims,
};
pub use extract::{
    extract_metadata_chunks_from_bytes, extract_metadata_chunks_from_path,
    extract_metadata_chunks_from_reader, RawMetadataChunks,
};
pub use types::{
    C2paSummary, EffectiveVisualMetadata, ExifSummary, IccSummary, ImageMetadataSummary,
    IptcSummary, MakerNoteBlob, MakerNotesSummary, MetadataOptions, XmpAdjustments, XmpSummary,
};

use std::path::Path;

/// Probes all enabled metadata standards from a file.
pub fn probe_metadata_from_path(path: &Path, opts: &MetadataOptions) -> ImageMetadataSummary {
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

/// Maps a `crs:Orientation` rotation in degrees onto an EXIF orientation.
fn orientation_from_degrees(degrees: u8) -> u8 {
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
