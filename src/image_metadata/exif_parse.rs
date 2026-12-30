//! EXIF parsing on top of `kamadak-exif`, with a direct IFD0 Orientation fallback for quirky
//! RAW TIFF variants (`IIU\0`, `IIRO`, `IIRS`) that the generic parser rejects.
//!
//! `parse_exif` returns `None` only for input shorter than 8 bytes; an 8+ byte blob kamadak
//! rejects still yields `Some(ExifSummary)` carrying just the fallback orientation (and empty
//! fields), so `summary.exif.is_some()` alone does not mean any EXIF field parsed.

use exif::{In, Tag, Value};

use super::types::ExifSummary;

// Cap on rendered `(tag (ifd), value)` rows; the structured summary fields are extracted before
// the rendered-rows loop.
const MAX_FIELDS: usize = 128;

pub fn parse_exif(tiff: &[u8]) -> Option<ExifSummary> {
    if tiff.len() < 8 {
        return None;
    }
    let reader = exif::Reader::new();
    let parsed = reader.read_raw(tiff.to_vec());
    // Salvage kamadak's PartialResult (e.g. a malformed trailing IFD) instead of dropping all
    // fields; other errors fall through to the fallback orientation only.
    let exif = match parsed {
        Ok(exif) => Some(exif),
        Err(exif::Error::PartialResult(partial)) => Some(partial.into_inner().0),
        Err(_) => None,
    };

    let mut summary = ExifSummary {
        orientation: fallback_orientation(tiff),
        ..Default::default()
    };
    let Some(exif) = exif else {
        return Some(summary);
    };

    // Orientation only overrides the fallback when kamadak yields a value in 1..=8.
    if let Some(field) = exif.get_field(Tag::Orientation, In::PRIMARY) {
        if let Some(value) = field.value.get_uint(0) {
            if (1..=8).contains(&value) {
                summary.orientation = Some(value as u8);
            }
        }
    }
    summary.make = text_field(&exif, Tag::Make);
    summary.model = text_field(&exif, Tag::Model);
    summary.lens_make = text_field(&exif, Tag::LensMake);
    summary.lens_model = text_field(&exif, Tag::LensModel);
    summary.software = text_field(&exif, Tag::Software);
    // Precedence: DateTimeOriginal > DateTime > DateTimeDigitized.
    summary.date_time = text_field(&exif, Tag::DateTimeOriginal)
        .or_else(|| text_field(&exif, Tag::DateTime))
        .or_else(|| text_field(&exif, Tag::DateTimeDigitized));
    summary.exposure_time = exif
        .get_field(Tag::ExposureTime, In::PRIMARY)
        .map(|f| f.display_value().to_string());
    summary.f_number = exif
        .get_field(Tag::FNumber, In::PRIMARY)
        .and_then(|f| rational_to_f32(&f.value));
    summary.iso = exif
        .get_field(Tag::PhotographicSensitivity, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0));
    summary.focal_length = exif
        .get_field(Tag::FocalLength, In::PRIMARY)
        .and_then(|f| rational_to_f32(&f.value));
    summary.color_space_tag = exif
        .get_field(Tag::ColorSpace, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .and_then(|v| u16::try_from(v).ok());
    summary.gps = gps_string(&exif);

    for field in exif.fields() {
        if summary.fields.len() >= MAX_FIELDS {
            break;
        }
        let value = field.display_value().with_unit(&exif).to_string();
        if value.is_empty() {
            continue;
        }
        summary
            .fields
            .push((format!("{:?} ({:?})", field.tag, field.ifd_num), value));
    }

    Some(summary)
}

// ASCII parts join with " "; non-ASCII values fall back to `display_as(tag)`. Trims NUL and
// space, and treats an all-blank result as absent.
fn text_field(exif: &exif::Exif, tag: Tag) -> Option<String> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let text = match &field.value {
        Value::Ascii(parts) => parts
            .iter()
            .filter_map(|part| std::str::from_utf8(part).ok())
            .collect::<Vec<_>>()
            .join(" "),
        other => other.display_as(tag).to_string(),
    };
    let text = text.trim_matches(['\0', ' ']).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

// Zero denominator maps to 0.0 (never NaN); Rational/SRational use the first element, and
// Short/Long are accepted as direct numeric values.
fn rational_to_f32(value: &Value) -> Option<f32> {
    match value {
        Value::Rational(values) => values.first().map(|r| {
            if r.denom == 0 {
                0.0
            } else {
                r.num as f32 / r.denom as f32
            }
        }),
        Value::SRational(values) => values.first().map(|r| {
            if r.denom == 0 {
                0.0
            } else {
                r.num as f32 / r.denom as f32
            }
        }),
        Value::Short(values) => values.first().map(|v| f32::from(*v)),
        Value::Long(values) => values.first().map(|v| *v as f32),
        _ => None,
    }
}

// Some only when both latitude and longitude parse; formatted with 6 decimals.
fn gps_string(exif: &exif::Exif) -> Option<String> {
    let lat = gps_coordinate(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef)?;
    let lon = gps_coordinate(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef)?;
    Some(format!("{lat:.6}, {lon:.6}"))
}

// DMS rationals in In::PRIMARY, denom 0 -> 0.0; the ref value (via display_value) negates on
// S/W case-insensitively. Only Value::Rational (not SRational) with >= 3 components is read.
fn gps_coordinate(exif: &exif::Exif, value_tag: Tag, ref_tag: Tag) -> Option<f64> {
    let field = exif.get_field(value_tag, In::PRIMARY)?;
    let Value::Rational(parts) = &field.value else {
        return None;
    };
    if parts.len() < 3 {
        return None;
    }
    let component = |r: &exif::Rational| {
        if r.denom == 0 {
            0.0
        } else {
            f64::from(r.num) / f64::from(r.denom)
        }
    };
    let mut degrees =
        component(&parts[0]) + component(&parts[1]) / 60.0 + component(&parts[2]) / 3600.0;
    let reference = exif
        .get_field(ref_tag, In::PRIMARY)
        .map(|f| f.display_value().to_string())
        .unwrap_or_default();
    if reference.trim().eq_ignore_ascii_case("S") || reference.trim().eq_ignore_ascii_case("W") {
        degrees = -degrees;
    }
    Some(degrees)
}

/// Minimal direct IFD0 Orientation reader for TIFF variants kamadak-exif rejects. Checks only
/// the `II`/`MM` byte order (no magic validation), requires IFD0 count in `1..=512`, and reads
/// tag 0x0112's inline value as a u16 regardless of field type.
fn fallback_orientation(tiff: &[u8]) -> Option<u8> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let ifd0 = read_u32(tiff, 4, le)? as usize;
    let count = read_u16(tiff, ifd0, le)? as usize;
    if count == 0 || count > 512 {
        return None;
    }
    for i in 0..count {
        let entry = ifd0.checked_add(2 + i * 12)?;
        let tag = read_u16(tiff, entry, le)?;
        if tag == 0x0112 {
            let value = read_u16(tiff, entry + 8, le)?;
            if (1..=8).contains(&value) {
                return Some(value as u8);
            }
        }
    }
    None
}

fn read_u16(data: &[u8], offset: usize, le: bool) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    })
}

fn read_u32(data: &[u8], offset: usize, le: bool) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}
