//! Safe, bounded vendor maker-note probing for the EXIF `MakerNote` tag (`0x927C`), plus the
//! TIFF helper that locates the raw blob and its TIFF-absolute offset.

use std::collections::HashSet;

use super::types::{MakerNoteBlob, MakerNotesSummary};

// Caps against malformed/cyclic IFD chains and absurd entry counts.
const MAX_IFDS: usize = 32;
const MAX_ENTRIES_PER_IFD: usize = 512;
const MAX_FIELDS: usize = 64;

/// Locates the EXIF MakerNote inside a TIFF blob, starting at IFD0 and following 0x8769
/// ExifIFD pointers (DFS with a visited set, first 0x927C entry wins).
///
/// `tiff_offset` is the TIFF-absolute offset of the returned bytes (the entry value field for
/// inline <= 4-byte blobs, else the data offset), which `resolve_entry_data` needs to test
/// note-relative offsets. Unlike `parse_maker_notes`, a malformed IFD aborts the whole search
/// (`?`).
pub fn locate_maker_note(tiff: &[u8]) -> Option<MakerNoteBlob> {
    let (le, ifd0) = tiff_header(tiff)?;
    let mut offsets = vec![ifd0 as usize];
    let mut visited = HashSet::new();
    while let Some(ifd) = offsets.pop() {
        if ifd == 0 || !visited.insert(ifd) || visited.len() > MAX_IFDS {
            continue;
        }
        let entries = read_ifd(tiff, ifd, le)?;
        for entry in &entries.entries {
            match entry.tag {
                0x8769 => {
                    if let Some(ptr) = entry.inline_u32(le) {
                        offsets.push(ptr as usize);
                    }
                }
                0x927C => {
                    let size = entry.data_size()?;
                    let (bytes, tiff_offset) = if size <= 4 {
                        (
                            entry.value[..size].to_vec(),
                            (entry.entry_offset + 8) as u64,
                        )
                    } else {
                        let off = entry.inline_u32(le)? as usize;
                        let data = tiff.get(off..off.checked_add(size)?)?;
                        (data.to_vec(), off as u64)
                    };
                    return Some(MakerNoteBlob {
                        bytes,
                        tiff_offset,
                        little_endian: le,
                    });
                }
                _ => {}
            }
        }
    }
    None
}

// Accepts classic TIFF (42) plus RAW magics 0x4F52 (IIRO/ORF), 0x5352 (IIRS) and 0x55 (IIU).
fn tiff_header(data: &[u8]) -> Option<(bool, u32)> {
    if data.len() < 8 {
        return None;
    }
    let le = match &data[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = read_u16(data, 2, le)?;
    if !matches!(magic, 42 | 0x4F52 | 0x5352 | 0x55) {
        return None;
    }
    Some((le, read_u32(data, 4, le)?))
}

struct IfdEntries {
    entries: Vec<MakerEntry>,
}

struct MakerEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    value: [u8; 4],
    entry_offset: usize,
}

impl MakerEntry {
    // Standard TIFF field-type widths (types 1..=13); 14+ (IFD8/LONG8) unsupported -> None.
    fn type_size(&self) -> Option<usize> {
        match self.field_type {
            1 | 2 | 6 | 7 => Some(1),
            3 | 8 => Some(2),
            4 | 9 | 11 | 13 => Some(4),
            5 | 10 | 12 => Some(8),
            _ => None,
        }
    }

    // Caps count * width at 16 MiB so a bogus count cannot force a huge allocation.
    fn data_size(&self) -> Option<usize> {
        self.type_size()?
            .checked_mul(self.count as usize)
            .filter(|size| *size <= 16 * 1024 * 1024)
    }

    fn inline_u32(&self, le: bool) -> Option<u32> {
        read_u32(&self.value, 0, le)
    }

    fn inline_u16(&self, le: bool) -> Option<u16> {
        read_u16(&self.value, 0, le)
    }
}

// Requires 1..=MAX_ENTRIES_PER_IFD entries and the whole 2 + count*12 table in bounds; the
// next-IFD pointer is deliberately not followed.
fn read_ifd(data: &[u8], offset: usize, le: bool) -> Option<IfdEntries> {
    let count = read_u16(data, offset, le)? as usize;
    if count == 0 || count > MAX_ENTRIES_PER_IFD {
        return None;
    }
    let end = offset.checked_add(2 + count.checked_mul(12)?)?;
    if end > data.len() {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let entry_offset = offset + 2 + i * 12;
        let tag = read_u16(data, entry_offset, le)?;
        let field_type = read_u16(data, entry_offset + 2, le)?;
        let count = read_u32(data, entry_offset + 4, le)?;
        let mut value = [0u8; 4];
        value.copy_from_slice(data.get(entry_offset + 8..entry_offset + 12)?);
        entries.push(MakerEntry {
            tag,
            field_type,
            count,
            value,
            entry_offset,
        });
    }
    Some(IfdEntries { entries })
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

/// Vendor signature plus `(vendor, ifd_start, little_endian)`; offsets are relative to the
/// start of the maker-note blob.
///
/// Fujifilm IFDs are always little-endian; Canon (no header) and Unknown start at 0 with the
/// inherited TIFF byte order. Nikon type 2 embeds a complete TIFF stream at offset 10, with
/// its IFD offset (bytes 14..18) relative to that stream, hence `10 + off`; otherwise Nikon
/// type 1 uses offset 8.
fn detect_vendor(bytes: &[u8], inherited_le: bool) -> (String, usize, bool) {
    let has = |prefix: &[u8]| bytes.starts_with(prefix);
    if has(b"Nikon\0") {
        if bytes.len() >= 18 && (bytes[10..12] == *b"II" || bytes[10..12] == *b"MM") {
            let le = bytes[10..12] == *b"II";
            let off = read_u32(bytes, 14, le).unwrap_or(8) as usize;
            return ("Nikon".to_string(), 10usize.saturating_add(off), le);
        }
        return ("Nikon".to_string(), 8, inherited_le);
    }
    if has(b"FUJIFILM") {
        return ("Fujifilm".to_string(), 12, true);
    }
    if has(b"OLYMPUS\0") {
        return ("Olympus".to_string(), 12, inherited_le);
    }
    if has(b"OLYMP\0") {
        return ("Olympus".to_string(), 8, inherited_le);
    }
    if has(b"Panasonic\0") {
        return ("Panasonic".to_string(), 12, inherited_le);
    }
    if has(b"SONY DSC ") || has(b"SONY CAM ") || has(b"SONY\0") {
        return ("Sony".to_string(), 12, inherited_le);
    }
    if has(b"Apple iOS\0") {
        return ("Apple".to_string(), 14, inherited_le);
    }
    if has(b"AOC\0") {
        return ("Pentax".to_string(), 6, inherited_le);
    }
    if has(b"PENTAX ") {
        return ("Pentax".to_string(), 10, inherited_le);
    }
    if has(b"SIGMA\0") || has(b"FOVEON\0") {
        return ("Sigma".to_string(), 8, inherited_le);
    }
    if has(b"LEICA\0") {
        return ("Leica".to_string(), 8, inherited_le);
    }
    if has(b"KODAK") {
        return ("Kodak".to_string(), 8, inherited_le);
    }
    if has(b"Canon") {
        return ("Canon".to_string(), 0, inherited_le);
    }
    ("Unknown".to_string(), 0, inherited_le)
}

/// Best-effort entry payload resolution. Size <= 4 lives inline; larger payloads try offset
/// candidates `[raw - blob.tiff_offset, raw, raw + 10, raw - 6]` against the blob and return
/// the first in-bounds slice. The heuristics cover note-relative, TIFF-absolute and Nikon
/// embedded-TIFF (+10) offsets, but a wrong candidate can still win when several fit.
fn resolve_entry_data(
    bytes: &[u8],
    blob: &MakerNoteBlob,
    entry: &MakerEntry,
    le: bool,
) -> Option<Vec<u8>> {
    let size = entry.data_size()?;
    if size <= 4 {
        return Some(entry.value[..size].to_vec());
    }
    let raw = entry.inline_u32(le)? as i64;
    let candidates = [raw - blob.tiff_offset as i64, raw, raw + 10, raw - 6];
    for candidate in candidates {
        if candidate < 0 {
            continue;
        }
        let start = candidate as usize;
        if let Some(end) = start.checked_add(size) {
            if let Some(data) = bytes.get(start..end) {
                return Some(data.to_vec());
            }
        }
    }
    None
}

// Type 2 = lossy UTF-8 text, 3 = u16 list (max 8), 4|9 = u32 list (max 8), every other type
// = hex bytes (max 16); all forms are then capped at 80 chars + "...".
fn display_value(field_type: u16, count: u32, data: &[u8], le: bool) -> String {
    const MAX_CHARS: usize = 80;
    let mut text = match field_type {
        2 => String::from_utf8_lossy(data)
            .trim_end_matches(['\0', ' '])
            .to_string(),
        3 => {
            let n = (data.len() / 2).min(count as usize).min(8);
            let mut vals = Vec::with_capacity(n);
            for i in 0..n {
                if let Some(v) = read_u16(data, i * 2, le) {
                    vals.push(v.to_string());
                }
            }
            vals.join(", ")
        }
        4 | 9 => {
            let n = (data.len() / 4).min(count as usize).min(8);
            let mut vals = Vec::with_capacity(n);
            for i in 0..n {
                if let Some(v) = read_u32(data, i * 4, le) {
                    vals.push(v.to_string());
                }
            }
            vals.join(", ")
        }
        _ => data
            .iter()
            .take(16)
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" "),
    };
    if text.chars().count() > MAX_CHARS {
        text = text.chars().take(MAX_CHARS).collect::<String>() + "...";
    }
    text
}

// Tag 0x0112 is Orientation for every vendor; unknown tags render as "Tag 0xNNNN".
fn maker_tag_name(vendor: &str, tag: u16) -> String {
    let name = match (vendor, tag) {
        (_, 0x0112) => "Orientation",
        ("Canon", 0x0001) => "CameraSettings",
        ("Canon", 0x0004) => "ShotInfo",
        ("Canon", 0x0006) => "ImageType",
        ("Canon", 0x0007) => "FirmwareVersion",
        ("Canon", 0x0008) => "FileNumber",
        ("Canon", 0x0009) => "OwnerName",
        ("Nikon", 0x0001) => "Version",
        ("Nikon", 0x0002) => "ISO",
        ("Nikon", 0x0003) => "ColorMode",
        ("Nikon", 0x0004) => "Quality",
        ("Nikon", 0x0005) => "WhiteBalance",
        ("Nikon", 0x0006) => "Sharpness",
        ("Nikon", 0x0007) => "FocusMode",
        ("Sony", 0x2001) => "PreviewImage",
        ("Sony", 0xB000) => "FileFormat",
        ("Sony", 0xB001) => "SonyModelId",
        ("Fujifilm", 0x0000) => "Version",
        ("Fujifilm", 0x0010) => "InternalSerialNumber",
        ("Fujifilm", 0x1000) => "Quality",
        ("Fujifilm", 0x1001) => "Sharpness",
        ("Fujifilm", 0x1002) => "WhiteBalance",
        ("Olympus", 0x0200) => "SpecialMode",
        ("Olympus", 0x0201) => "JpegQuality",
        ("Panasonic", 0x0001) => "PanasonicQuality",
        ("Panasonic", 0x0002) => "FirmwareVersion",
        ("Apple", 0x0001) => "MakerNoteVersion",
        ("Apple", 0x0003) => "RunTime",
        _ => "",
    };
    if name.is_empty() {
        format!("Tag 0x{tag:04X}")
    } else {
        name.to_string()
    }
}

/// Parses a located maker note into a summary; `None` only when the blob is shorter than 8
/// bytes.
///
/// Byte order is inherited from the TIFF unless a plausible IFD table exists only in the
/// flipped order (falls back to inherited if neither is plausible). DFS over IFD pointers
/// (0x8769/0x927C/0x8825/0xA005) with a visited set, so self/cyclic pointers terminate.
/// `vendor_orientation` is a SHORT 0x0112 inside the maker note, clamped to 1..=8 (first
/// wins), and is informational only - it is not merged into the visual orientation.
pub fn parse_maker_notes(blob: &MakerNoteBlob) -> Option<MakerNotesSummary> {
    let bytes = &blob.bytes;
    if bytes.len() < 8 {
        return None;
    }
    let (vendor, ifd_start, inherited_le) = detect_vendor(bytes, blob.little_endian);

    // Pick the byte order that yields a plausible IFD at the detected start; if neither does,
    // keep the inherited order so vendor/byte_len are still reported.
    let plausible = |le: bool| -> bool {
        read_u16(bytes, ifd_start, le)
            .map(|count| {
                let count = count as usize;
                count > 0
                    && count <= MAX_ENTRIES_PER_IFD
                    && ifd_start + 2 + count * 12 <= bytes.len()
            })
            .unwrap_or(false)
    };
    let le = if plausible(inherited_le) {
        inherited_le
    } else if plausible(!inherited_le) {
        !inherited_le
    } else {
        inherited_le
    };

    let mut summary = MakerNotesSummary {
        vendor,
        byte_len: bytes.len(),
        ..Default::default()
    };
    let mut visited = HashSet::new();
    let mut queue = vec![ifd_start];
    while let Some(ifd) = queue.pop() {
        if !visited.insert(ifd) || visited.len() > MAX_IFDS {
            continue;
        }
        let Some(entries) = read_ifd(bytes, ifd, le) else {
            continue;
        };
        for entry in &entries.entries {
            summary.tag_count += 1;
            // Inner break only: the outer loop still drains queued IFDs, each adding one count.
            if summary.tag_count > MAX_ENTRIES_PER_IFD * MAX_IFDS {
                break;
            }
            // 0x927C is the MakerNote tag itself (not an IFD pointer) but is followed here as
            // a heuristic; only in-blob pointers are queued.
            match entry.tag {
                0x8769 | 0x927C | 0x8825 | 0xA005 => {
                    if let Some(ptr) = entry.inline_u32(le) {
                        if (ptr as usize) < bytes.len() {
                            queue.push(ptr as usize);
                        }
                    }
                }
                // SHORT 0x0112 only; clamp(1, 8) turns 0 into 1 and >8 into 8 (EXIF parsing
                // drops out-of-range instead); the first value wins.
                0x0112 if entry.field_type == 3 => {
                    if let Some(value) = entry.inline_u16(le) {
                        let value = value.clamp(1, 8) as u8;
                        summary.vendor_orientation.get_or_insert(value);
                    }
                }
                _ => {}
            }
            if summary.fields.len() < MAX_FIELDS {
                let name = maker_tag_name(&summary.vendor, entry.tag);
                let value = resolve_entry_data(bytes, blob, entry, le)
                    .map(|data| display_value(entry.field_type, entry.count, &data, le))
                    .unwrap_or_else(|| format!("(unresolved, type {})", entry.field_type));
                summary
                    .fields
                    .push((format!("{name} [0x{:04X}]", entry.tag), value));
            }
        }
    }
    Some(summary)
}
