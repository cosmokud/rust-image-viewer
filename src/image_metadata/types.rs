//! Metadata option flags, structured summaries and the effective visual result.
//!
//! Also owns the cache-key bit encodings ([`MetadataOptions::options_mask`] and
//! [`probe_flags`]) and the View Metadata card / clipboard rendering in [`ImageMetadataSummary`].

use crate::config::Config;

/// Which metadata standards to probe. Disabled standards are never parsed or included in a summary.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct MetadataOptions {
    pub exif: bool,
    pub iptc: bool,
    pub xmp: bool,
    pub xmp_orientation: bool,
    pub xmp_adjustments: bool,
    pub c2pa: bool,
    pub icc: bool,
    pub makernotes: bool,
}

impl Default for MetadataOptions {
    fn default() -> Self {
        Self {
            exif: true,
            iptc: false,
            xmp: false,
            xmp_orientation: false,
            xmp_adjustments: false,
            c2pa: false,
            icc: false,
            makernotes: false,
        }
    }
}

impl MetadataOptions {
    pub fn all_enabled() -> Self {
        Self {
            exif: true,
            iptc: true,
            xmp: true,
            xmp_orientation: true,
            xmp_adjustments: true,
            c2pa: true,
            icc: true,
            makernotes: true,
        }
    }

    pub fn none() -> Self {
        Self {
            exif: false,
            iptc: false,
            xmp: false,
            xmp_orientation: false,
            xmp_adjustments: false,
            c2pa: false,
            icc: false,
            makernotes: false,
        }
    }

    /// The standards the `Settings -> Image -> Apply Metadata` toggles enable. The two XMP
    /// sub-toggles only count while XMP itself is on.
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            exif: cfg.metadata_exif,
            iptc: cfg.metadata_iptc,
            xmp: cfg.metadata_xmp,
            xmp_orientation: cfg.metadata_xmp && cfg.metadata_xmp_orientation,
            xmp_adjustments: cfg.metadata_xmp && cfg.metadata_xmp_adjustments,
            c2pa: cfg.metadata_c2pa,
            icc: cfg.metadata_icc,
            makernotes: cfg.metadata_makernotes,
        }
    }

    /// Bitmask of the enabled flags: declaration order maps EXIF = bit 0 ... MakerNotes = bit 7.
    /// Embedded in summary/dimension cache keys, so never renumber existing bits.
    pub fn options_mask(&self) -> u16 {
        let mut mask = 0u16;
        mask |= u16::from(self.exif);
        mask |= u16::from(self.iptc) << 1;
        mask |= u16::from(self.xmp) << 2;
        mask |= u16::from(self.xmp_orientation) << 3;
        mask |= u16::from(self.xmp_adjustments) << 4;
        mask |= u16::from(self.c2pa) << 5;
        mask |= u16::from(self.icc) << 6;
        mask |= u16::from(self.makernotes) << 7;
        mask
    }

    /// The subset a dimension probe reads: EXIF, MakerNotes (kept although today's dimension
    /// math ignores `vendor_orientation`; it still drives the `MAKERNOTES` cache flag), and
    /// XMP only when a sub-flag is on. IPTC, C2PA and ICC never affect layout size.
    pub fn for_dimension_probe(&self) -> MetadataOptions {
        MetadataOptions {
            exif: self.exif,
            iptc: false,
            xmp: self.xmp && (self.xmp_orientation || self.xmp_adjustments),
            xmp_orientation: self.xmp_orientation,
            xmp_adjustments: self.xmp_adjustments,
            c2pa: false,
            icc: false,
            makernotes: self.makernotes,
        }
    }

    pub fn any_enabled(&self) -> bool {
        self.options_mask() != 0
    }

    /// The `probe_flags` bits a cached dimension record must carry to answer a lookup made
    /// with these options: a record probed with EXIF off cannot serve an EXIF-on lookup.
    pub fn dimension_probe_flags(&self) -> u8 {
        let opts = self.for_dimension_probe();
        let mut flags = 0_u8;
        if opts.exif {
            flags |= probe_flags::EXIF_ORIENTATION;
        }
        if opts.xmp && opts.xmp_orientation {
            flags |= probe_flags::XMP_ORIENTATION;
        }
        if opts.xmp && opts.xmp_adjustments {
            flags |= probe_flags::XMP_CROP;
        }
        if opts.makernotes {
            flags |= probe_flags::MAKERNOTES;
        }
        flags
    }
}

/// Bits stored in the metadata cache recording which standards a dimension probe consulted.
/// A lookup requires a superset: `probed_flags & opts.dimension_probe_flags() == required`.
/// A record probed with EXIF off therefore cannot serve an EXIF-on lookup.
pub mod probe_flags {
    pub const EXIF_ORIENTATION: u8 = 1 << 0;
    pub const XMP_ORIENTATION: u8 = 1 << 1;
    pub const XMP_CROP: u8 = 1 << 2;
    pub const MAKERNOTES: u8 = 1 << 3;

    pub const ALL: u8 = EXIF_ORIENTATION | XMP_ORIENTATION | XMP_CROP | MAKERNOTES;
}

/// A maker note blob together with where it sat inside the original TIFF stream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MakerNoteBlob {
    pub bytes: Vec<u8>,
    /// Offset of `bytes[0]` relative to the start of the TIFF header (inline notes report the
    /// 4-byte value slot in the entry). Value offsets inside the note are TIFF-absolute,
    /// note-relative, or embedded-TIFF/Nikon adjustments (+10/-6); consumers try each.
    pub tiff_offset: u64,
    /// Byte order of the maker-note IFD; inherited from the outer TIFF except CR3 `CMT3`,
    /// whose standalone IFD has its endianness detected directly.
    pub little_endian: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ExifSummary {
    pub orientation: Option<u8>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens_make: Option<String>,
    pub lens_model: Option<String>,
    pub software: Option<String>,
    pub date_time: Option<String>,
    pub exposure_time: Option<String>,
    pub f_number: Option<f32>,
    pub iso: Option<u32>,
    pub focal_length: Option<f32>,
    pub gps: Option<String>,
    pub color_space_tag: Option<u16>,
    pub fields: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct IptcSummary {
    pub creator: Option<String>,
    pub copyright: Option<String>,
    pub headline: Option<String>,
    pub caption: Option<String>,
    pub keywords: Vec<String>,
    pub credit: Option<String>,
    pub source: Option<String>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub date_created: Option<String>,
    pub fields: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct XmpAdjustments {
    pub crop_top: Option<f32>,
    pub crop_left: Option<f32>,
    pub crop_bottom: Option<f32>,
    pub crop_right: Option<f32>,
    pub crop_angle: Option<f32>,
    pub has_crop: bool,
    pub exposure: Option<f32>,
    pub contrast: Option<f32>,
    pub highlights: Option<f32>,
    pub shadows: Option<f32>,
    pub saturation: Option<f32>,
    pub vibrance: Option<f32>,
    pub temperature: Option<f32>,
    pub tint: Option<f32>,
    pub grayscale: bool,
}

#[derive(Clone, Debug, Default)]
pub struct XmpSummary {
    pub tiff_orientation: Option<u8>,
    pub crs_orientation: Option<u8>,
    pub rating: Option<i32>,
    pub label: Option<String>,
    pub creator_tool: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub rights: Option<String>,
    pub keywords: Vec<String>,
    pub adjustments: Option<XmpAdjustments>,
    pub fields: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct C2paSummary {
    pub manifest_count: usize,
    pub active_label: Option<String>,
    pub claim_generator: Option<String>,
    pub title: Option<String>,
    pub assertions: Vec<String>,
    pub actions: Vec<String>,
    pub ai_flags: Vec<String>,
    pub has_signature: bool,
    pub has_hard_binding: bool,
    pub fields: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct IccSummary {
    pub description: Option<String>,
    pub color_space: Option<String>,
    pub pcs: Option<String>,
    pub profile_class: Option<String>,
    pub rendering_intent: Option<String>,
    /// `profile_bytes.len()`; kept separate for the metadata card.
    pub size_bytes: usize,
    /// Original ICC blob, byte-identical to the file; re-parsed by the pixel pipeline.
    pub profile_bytes: Vec<u8>,
    pub fields: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct MakerNotesSummary {
    pub vendor: String,
    pub byte_len: usize,
    pub tag_count: usize,
    pub vendor_orientation: Option<u8>,
    pub fields: Vec<(String, String)>,
}

/// The metadata that actually changes how an image is displayed.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveVisualMetadata {
    /// EXIF-style orientation, always in `1..=8` (clamped by the summarizer).
    pub orientation: u8,
    /// Only set when the `xmp_adjustments` option is on and XMP carried adjustments.
    pub xmp_adjustments: Option<XmpAdjustments>,
    /// Raw ICC blob; only set when the `icc` option is on and a profile was found.
    pub icc_profile: Option<Vec<u8>>,
}

impl Default for EffectiveVisualMetadata {
    fn default() -> Self {
        Self {
            orientation: 1,
            xmp_adjustments: None,
            icc_profile: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ImageMetadataSummary {
    pub exif: Option<ExifSummary>,
    pub iptc: Option<IptcSummary>,
    pub xmp: Option<XmpSummary>,
    pub c2pa: Option<C2paSummary>,
    pub icc: Option<IccSummary>,
    pub makernotes: Option<MakerNotesSummary>,
}

impl ImageMetadataSummary {
    pub fn has_any(&self) -> bool {
        self.exif.is_some()
            || self.iptc.is_some()
            || self.xmp.is_some()
            || self.c2pa.is_some()
            || self.icc.is_some()
            || self.makernotes.is_some()
    }

    /// Clipboard text: every [`Self::sections`] card rendered as `[Title]\nbody` and
    /// concatenated with no separator (non-empty bodies end in `\n`).
    pub fn to_formatted_text(&self) -> String {
        self.sections()
            .into_iter()
            .map(|(title, body)| format!("[{title}]\n{body}"))
            .collect()
    }

    /// One card per present standard, in fixed order EXIF, IPTC, XMP, C2PA, ICC, MakerNotes:
    /// the title the View Metadata dialog shows verbatim, and the plain-text body of
    /// `Name: value` lines (absent/empty values are skipped via `push_opt`).
    pub fn sections(&self) -> Vec<(&'static str, String)> {
        let mut sections: Vec<(&'static str, String)> = Vec::new();
        if let Some(exif) = &self.exif {
            let mut out = String::new();
            push_opt(
                &mut out,
                "Orientation",
                exif.orientation.map(|v| v.to_string()),
            );
            push_opt(&mut out, "Make", exif.make.clone());
            push_opt(&mut out, "Model", exif.model.clone());
            push_opt(&mut out, "LensMake", exif.lens_make.clone());
            push_opt(&mut out, "LensModel", exif.lens_model.clone());
            push_opt(&mut out, "Software", exif.software.clone());
            push_opt(&mut out, "DateTime", exif.date_time.clone());
            push_opt(&mut out, "ExposureTime", exif.exposure_time.clone());
            push_opt(&mut out, "FNumber", exif.f_number.map(|v| v.to_string()));
            push_opt(&mut out, "ISO", exif.iso.map(|v| v.to_string()));
            push_opt(
                &mut out,
                "FocalLength",
                exif.focal_length.map(|v| v.to_string()),
            );
            push_opt(&mut out, "GPS", exif.gps.clone());
            push_opt(
                &mut out,
                "ColorSpace",
                exif.color_space_tag.map(|v| v.to_string()),
            );
            for (k, v) in &exif.fields {
                out.push_str(&format!("{k}: {v}\n"));
            }
            sections.push(("EXIF", out));
        }
        if let Some(iptc) = &self.iptc {
            let mut out = String::new();
            push_opt(&mut out, "Creator", iptc.creator.clone());
            push_opt(&mut out, "Copyright", iptc.copyright.clone());
            push_opt(&mut out, "Headline", iptc.headline.clone());
            push_opt(&mut out, "Caption", iptc.caption.clone());
            push_opt(&mut out, "Credit", iptc.credit.clone());
            push_opt(&mut out, "Source", iptc.source.clone());
            push_opt(&mut out, "City", iptc.city.clone());
            push_opt(&mut out, "Country", iptc.country.clone());
            push_opt(&mut out, "DateCreated", iptc.date_created.clone());
            for keyword in &iptc.keywords {
                out.push_str(&format!("Keyword: {keyword}\n"));
            }
            for (k, v) in &iptc.fields {
                out.push_str(&format!("{k}: {v}\n"));
            }
            sections.push(("IPTC", out));
        }
        if let Some(xmp) = &self.xmp {
            let mut out = String::new();
            push_opt(
                &mut out,
                "tiff:Orientation",
                xmp.tiff_orientation.map(|v| v.to_string()),
            );
            push_opt(
                &mut out,
                "crs:Orientation",
                xmp.crs_orientation.map(|v| v.to_string()),
            );
            push_opt(&mut out, "Rating", xmp.rating.map(|v| v.to_string()));
            push_opt(&mut out, "Label", xmp.label.clone());
            push_opt(&mut out, "CreatorTool", xmp.creator_tool.clone());
            push_opt(&mut out, "Title", xmp.title.clone());
            push_opt(&mut out, "Description", xmp.description.clone());
            push_opt(&mut out, "Rights", xmp.rights.clone());
            for keyword in &xmp.keywords {
                out.push_str(&format!("Keyword: {keyword}\n"));
            }
            for (k, v) in &xmp.fields {
                out.push_str(&format!("{k}: {v}\n"));
            }
            sections.push(("XMP", out));
        }
        if let Some(c2pa) = &self.c2pa {
            let mut out = String::new();
            out.push_str(&format!("Manifests: {}\n", c2pa.manifest_count));
            push_opt(&mut out, "ActiveLabel", c2pa.active_label.clone());
            push_opt(&mut out, "ClaimGenerator", c2pa.claim_generator.clone());
            push_opt(&mut out, "Title", c2pa.title.clone());
            out.push_str(&format!("HasSignature: {}\n", c2pa.has_signature));
            out.push_str(&format!("HasHardBinding: {}\n", c2pa.has_hard_binding));
            for assertion in &c2pa.assertions {
                out.push_str(&format!("Assertion: {assertion}\n"));
            }
            for action in &c2pa.actions {
                out.push_str(&format!("Action: {action}\n"));
            }
            for flag in &c2pa.ai_flags {
                out.push_str(&format!("AI: {flag}\n"));
            }
            out.push_str("Signature: Not cryptographically verified (lightweight probe)\n");
            for (k, v) in &c2pa.fields {
                out.push_str(&format!("{k}: {v}\n"));
            }
            sections.push(("C2PA", out));
        }
        if let Some(icc) = &self.icc {
            let mut out = String::new();
            push_opt(&mut out, "Description", icc.description.clone());
            push_opt(&mut out, "ColorSpace", icc.color_space.clone());
            push_opt(&mut out, "PCS", icc.pcs.clone());
            push_opt(&mut out, "ProfileClass", icc.profile_class.clone());
            push_opt(&mut out, "RenderingIntent", icc.rendering_intent.clone());
            out.push_str(&format!("Size: {} bytes\n", icc.size_bytes));
            for (k, v) in &icc.fields {
                out.push_str(&format!("{k}: {v}\n"));
            }
            sections.push(("ICC Color Profile", out));
        }
        if let Some(mn) = &self.makernotes {
            let mut out = String::new();
            out.push_str(&format!("Vendor: {}\n", mn.vendor));
            out.push_str(&format!("Bytes: {}\n", mn.byte_len));
            out.push_str(&format!("Tags: {}\n", mn.tag_count));
            push_opt(
                &mut out,
                "Orientation",
                mn.vendor_orientation.map(|v| v.to_string()),
            );
            for (k, v) in &mn.fields {
                out.push_str(&format!("{k}: {v}\n"));
            }
            sections.push(("MakerNotes", out));
        }
        sections
    }
}

/// Appends `Name: value\n` unless the value is absent or empty.
fn push_opt(out: &mut String, name: &str, value: Option<String>) {
    if let Some(value) = value {
        if !value.is_empty() {
            out.push_str(&format!("{name}: {value}\n"));
        }
    }
}
