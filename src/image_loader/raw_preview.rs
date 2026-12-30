//! Pure-Rust embedded JPEG preview extraction from camera RAW containers.
//!
//! RAW files almost always carry a full-size JPEG preview next to the sensor data; decoding it
//! is far cheaper than demosaicing and is the only way to render containers WIC rejects.
//! Candidates come from the TIFF IFD tree (JPEG-compressed strips, `JPEGInterchangeFormat`,
//! Sony's preview tags), format pointers (RAF's header, CR3's `PRVW`/`THMB`/`mdat` boxes) and a
//! bounded header marker scan; they are deduped by offset, sorted by area then length, capped at
//! `MAX_DECODE_ATTEMPTS`, and the first that decodes wins.
//!
//! Every read is bounded and every offset is checked against the file length, so a truncated or
//! hostile file yields `None`, never a panic or a giant allocation.

#![allow(unused_imports)]

use super::*;

use crate::image_resize::resize_rgba;
use image::imageops::FilterType;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_image::codecs::jpeg::JpegDecoder;

/// Read window for the marker scan and `PRVW`/`THMB`/`mdat` payloads: enough for TIFF IFD0,
/// maker previews and CR3's early boxes without touching a huge file's sensor data.
const SCAN_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
/// Smallest preview worth showing: anything under this is a postage stamp.
const MIN_PREVIEW_WIDTH: u32 = 320;
const MIN_PREVIEW_HEIGHT: u32 = 240;
/// Upper bound on one preview, so a hostile length field cannot make us read gigabytes.
const MAX_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
/// JPEG headers end at the first SOF, far before this; a bigger probe buys nothing.
const HEADER_PROBE_BYTES: usize = 256 * 1024;
/// Marker-scan bounds: total SOI pushes and nested-open-SOI stack depth.
const MAX_SCAN_SOI: usize = 4096;
const MAX_SCAN_DEPTH: usize = 8;
/// TIFF IFD walk bounds: visited IFDs (cycles also rejected via `visited`), entries/IFD, candidates.
const MAX_TIFF_IFDS: usize = 32;
const MAX_TIFF_ENTRIES: usize = 512;
const MAX_TIFF_CANDIDATES: usize = 128;
/// How many candidates one decode request tries before giving up.
const MAX_DECODE_ATTEMPTS: usize = 4;

const JPEG_SOI: [u8; 3] = [0xFF, 0xD8, 0xFF];

const TIFF_TAG_COMPRESSION: u16 = 0x0103;
const TIFF_TAG_STRIP_OFFSETS: u16 = 0x0111;
const TIFF_TAG_STRIP_BYTE_COUNTS: u16 = 0x0117;
const TIFF_TAG_SUB_IFDS: u16 = 0x014A;
const TIFF_TAG_JPEG_OFFSET: u16 = 0x0201;
const TIFF_TAG_JPEG_LENGTH: u16 = 0x0202;
const TIFF_TAG_EXIF_IFD: u16 = 0x8769;
const TIFF_TAG_SONY_PREVIEW_OFFSET: u16 = 0x7020;
const TIFF_TAG_SONY_PREVIEW_LENGTH: u16 = 0x7021;

/// An embedded preview decoded to RGBA, with the JPEG's own size before scaling.
#[derive(Clone, Debug)]
pub(crate) struct RawPreviewImage {
    /// Texture dimensions after respecting `max_texture_side`.
    pub width: u32,
    pub height: u32,
    /// The preview JPEG's dimensions, before any downscale.
    pub preview_width: u32,
    pub preview_height: u32,
    pub rgba: Vec<u8>,
}

/// A JPEG preview found in a RAW container, before it is read.
#[derive(Clone, Copy, Debug)]
struct PreviewCandidate {
    offset: u64,
    len: u64,
    width: u32,
    height: u32,
}

impl PreviewCandidate {
    fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// Reads exactly `len` bytes at `offset`; `None` on seek/short-read instead of panicking.
fn read_at(file: &mut File, offset: u64, len: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut data = vec![0_u8; len];
    file.read_exact(&mut data).ok()?;
    Some(data)
}

/// Validates one (offset, length) pointer: a JPEG SOI start, a header parsing to a
/// preview-sized image, and `len` clamped to the remaining file and `MAX_PREVIEW_BYTES`.
fn inspect_candidate(
    file: &mut File,
    file_len: u64,
    offset: u64,
    len: u64,
) -> Option<PreviewCandidate> {
    let remaining = file_len.checked_sub(offset)?;
    let probe_len = remaining.min(HEADER_PROBE_BYTES as u64) as usize;
    let len = len.min(remaining).min(MAX_PREVIEW_BYTES);
    if probe_len < 4 || len < 4 {
        return None;
    }
    let head = read_at(file, offset, probe_len)?;
    if !head.starts_with(&JPEG_SOI) {
        return None;
    }
    let size = imagesize::blob_size(&head).ok()?;
    let width = u32::try_from(size.width).ok()?;
    let height = u32::try_from(size.height).ok()?;
    if width < MIN_PREVIEW_WIDTH || height < MIN_PREVIEW_HEIGHT {
        return None;
    }
    Some(PreviewCandidate {
        offset,
        len,
        width,
        height,
    })
}

/// Records a pointer when it yields a usable preview; dedups by offset and stops at
/// `MAX_TIFF_CANDIDATES`. Callers must supply a known length: previews are never read unbounded.
fn push_pointer(
    file: &mut File,
    file_len: u64,
    offset: u64,
    len: u64,
    out: &mut Vec<PreviewCandidate>,
) {
    if out.len() >= MAX_TIFF_CANDIDATES || out.iter().any(|known| known.offset == offset) {
        return;
    }
    if let Some(candidate) = inspect_candidate(file, file_len, offset, len) {
        out.push(candidate);
    }
}

// ---------------------------------------------------------------------------
// Bounded JPEG marker scan
// ---------------------------------------------------------------------------

/// Walks a JPEG header in `data[start..end]`: every segment must fit the range, a SOF marker
/// supplies the dimensions. Random `FF D8 FF` runs in sensor data almost never pass this.
fn jpeg_dimensions(data: &[u8], start: usize, end: usize) -> Option<(u32, u32)> {
    if start >= end || end > data.len() {
        return None;
    }
    let mut position = start.checked_add(2)?;
    let mut dims = None;
    while position.checked_add(4)? <= end {
        if data[position] != 0xFF {
            return None;
        }
        let marker = data[position + 1];
        if marker == 0xFF {
            position += 1;
            continue;
        }
        match marker {
            0xD9 => return dims,
            // Standalone markers carry no length.
            0xD8 | 0x01 | 0xD0..=0xD7 => {
                position += 2;
                continue;
            }
            // Entropy-coded data follows; the range already ends at the EOI.
            0xDA => return dims,
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([
            *data.get(position + 2)?,
            *data.get(position + 3)?,
        ]));
        if len < 2 {
            return None;
        }
        let segment_end = position.checked_add(2)?.checked_add(len)?;
        if segment_end > end {
            return None;
        }
        // SOF0/1/2/3/...: baseline, progressive and lossless all carry the frame size.
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) && len >= 7 {
            let height = u16::from_be_bytes([data[position + 5], data[position + 6]]);
            let width = u16::from_be_bytes([data[position + 7], data[position + 8]]);
            if width > 0 && height > 0 {
                dims = Some((u32::from(width), u32::from(height)));
            }
        }
        position = segment_end;
    }
    None
}

/// Pairs SOI..EOI markers on a stack (a nested thumbnail still yields both). Only streams whose
/// first marker is APP0/APP1/DQT/SOF0 qualify; depth <= `MAX_SCAN_DEPTH`, pushes <= `MAX_SCAN_SOI`.
fn scan_jpeg_candidates(data: &[u8], base: u64, out: &mut Vec<PreviewCandidate>) {
    let mut open: Vec<usize> = Vec::new();
    let mut soi_seen = 0_usize;
    let mut position = 0_usize;
    while position + 3 < data.len() {
        if data[position] == 0xFF
            && data[position + 1] == 0xD8
            && data[position + 2] == 0xFF
            && matches!(data[position + 3], 0xE0 | 0xE1 | 0xDB | 0xC0)
        {
            if open.len() < MAX_SCAN_DEPTH && soi_seen < MAX_SCAN_SOI {
                open.push(position);
                soi_seen += 1;
            }
            position += 3;
            continue;
        }
        if data[position] == 0xFF && data[position + 1] == 0xD9 && !open.is_empty() {
            let start = open.pop().unwrap_or(position);
            let end = position + 2;
            if let Some((width, height)) = jpeg_dimensions(data, start, end) {
                if width >= MIN_PREVIEW_WIDTH && height >= MIN_PREVIEW_HEIGHT {
                    out.push(PreviewCandidate {
                        offset: base.saturating_add(start as u64),
                        len: (end - start) as u64,
                        width,
                        height,
                    });
                }
            }
            position = end;
            continue;
        }
        position += 1;
    }
}

fn collect_scan_candidates(file: &mut File, file_len: u64, out: &mut Vec<PreviewCandidate>) {
    let window = file_len.min(SCAN_WINDOW_BYTES);
    let Some(data) = read_at(file, 0, usize::try_from(window).unwrap_or(0)) else {
        return;
    };
    scan_jpeg_candidates(&data, 0, out);
}

// ---------------------------------------------------------------------------
// TIFF / TIFF-based RAW IFD walk
// ---------------------------------------------------------------------------

struct TiffEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    value: [u8; 4],
}

impl TiffEntry {
    fn inline_u32(&self, le: bool) -> u32 {
        if le {
            u32::from_le_bytes(self.value)
        } else {
            u32::from_be_bytes(self.value)
        }
    }

    fn type_size(&self) -> Option<u64> {
        match self.field_type {
            1 | 2 | 6 | 7 => Some(1),
            3 | 8 => Some(2),
            4 | 9 | 11 | 13 => Some(4),
            5 | 10 | 12 => Some(8),
            _ => None,
        }
    }

    fn data_size(&self) -> Option<u64> {
        self.type_size()?.checked_mul(u64::from(self.count))
    }
}

fn tiff_u16(file: &mut File, offset: u64, file_len: u64, le: bool) -> Option<u16> {
    if offset.checked_add(2)? > file_len {
        return None;
    }
    let bytes = read_at(file, offset, 2)?;
    Some(if le {
        u16::from_le_bytes([bytes[0], bytes[1]])
    } else {
        u16::from_be_bytes([bytes[0], bytes[1]])
    })
}

fn tiff_u32(file: &mut File, offset: u64, file_len: u64, le: bool) -> Option<u32> {
    if offset.checked_add(4)? > file_len {
        return None;
    }
    let bytes = read_at(file, offset, 4)?;
    let array = [bytes[0], bytes[1], bytes[2], bytes[3]];
    Some(if le {
        u32::from_le_bytes(array)
    } else {
        u32::from_be_bytes(array)
    })
}

/// Reads one IFD's 12-byte entries; `None` for empty/oversized counts or entries past `file_len`.
fn read_tiff_ifd(file: &mut File, file_len: u64, offset: u64, le: bool) -> Option<Vec<TiffEntry>> {
    let count = tiff_u16(file, offset, file_len, le)? as usize;
    if count == 0 || count > MAX_TIFF_ENTRIES {
        return None;
    }
    let entries_len = count.checked_mul(12)?;
    let entries_start = offset.checked_add(2)?;
    if entries_start.checked_add(entries_len as u64)? > file_len {
        return None;
    }
    let data = read_at(file, entries_start, entries_len)?;
    let mut entries = Vec::with_capacity(count);
    for chunk in data.as_chunks::<12>().0 {
        entries.push(TiffEntry {
            tag: if le {
                u16::from_le_bytes([chunk[0], chunk[1]])
            } else {
                u16::from_be_bytes([chunk[0], chunk[1]])
            },
            field_type: if le {
                u16::from_le_bytes([chunk[2], chunk[3]])
            } else {
                u16::from_be_bytes([chunk[2], chunk[3]])
            },
            count: if le {
                u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
            } else {
                u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
            },
            value: [chunk[8], chunk[9], chunk[10], chunk[11]],
        });
    }
    Some(entries)
}

/// The `index`-th `u32` of an entry's value array, inline when the array fits the entry.
fn tiff_entry_u32_at(
    file: &mut File,
    file_len: u64,
    entry: &TiffEntry,
    index: usize,
    le: bool,
) -> Option<u32> {
    let size = entry.data_size()?;
    let wanted = (index as u64).checked_mul(4)?;
    if wanted.checked_add(4)? > size {
        return None;
    }
    if size <= 4 {
        if index != 0 {
            return None;
        }
        return Some(entry.inline_u32(le));
    }
    let array_offset = u64::from(entry.inline_u32(le)).checked_add(wanted)?;
    tiff_u32(file, array_offset, file_len, le)
}

/// Walks IFD0, its chain, the Exif IFD and up to 8 SubIFDs for preview pointers: JPEG-compressed
/// strips (6/7, first 4), the JPEG interchange pair, and Sony's preview pair.
fn collect_tiff_candidates(file: &mut File, file_len: u64, out: &mut Vec<PreviewCandidate>) {
    let Some(header) = read_at(file, 0, 8) else {
        return;
    };
    let le = match &header[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return,
    };
    let magic = if le {
        u16::from_le_bytes([header[2], header[3]])
    } else {
        u16::from_be_bytes([header[2], header[3]])
    };
    // 42 = TIFF; 0x4F52 / 0x5352 = ORF variants, 0x55 = Panasonic RW2 TIFF-based magics.
    if !matches!(magic, 42 | 0x4F52 | 0x5352 | 0x55) {
        return;
    }
    let first_ifd = if le {
        u32::from_le_bytes([header[4], header[5], header[6], header[7]])
    } else {
        u32::from_be_bytes([header[4], header[5], header[6], header[7]])
    };

    let mut queue = vec![u64::from(first_ifd)];
    let mut visited: Vec<u64> = Vec::new();
    while let Some(offset) = queue.pop() {
        if offset == 0 || visited.len() >= MAX_TIFF_IFDS || visited.contains(&offset) {
            continue;
        }
        visited.push(offset);
        let Some(entries) = read_tiff_ifd(file, file_len, offset, le) else {
            continue;
        };
        let find = |tag: u16| entries.iter().find(|entry| entry.tag == tag);

        // Compression 6 (old-style JPEG) or 7 (JPEG) strips typically hold a full-size preview.
        let compression = find(TIFF_TAG_COMPRESSION).map(|entry| entry.inline_u32(le));
        if matches!(compression, Some(6) | Some(7)) {
            if let (Some(offsets), Some(counts)) = (
                find(TIFF_TAG_STRIP_OFFSETS),
                find(TIFF_TAG_STRIP_BYTE_COUNTS),
            ) {
                for index in 0..offsets.count.min(4) as usize {
                    if let (Some(strip), Some(len)) = (
                        tiff_entry_u32_at(file, file_len, offsets, index, le),
                        tiff_entry_u32_at(file, file_len, counts, index, le),
                    ) {
                        push_pointer(file, file_len, u64::from(strip), u64::from(len), out);
                    }
                }
            }
        }

        for (offset_tag, length_tag) in [
            (TIFF_TAG_JPEG_OFFSET, TIFF_TAG_JPEG_LENGTH),
            (TIFF_TAG_SONY_PREVIEW_OFFSET, TIFF_TAG_SONY_PREVIEW_LENGTH),
        ] {
            if let (Some(offset_entry), Some(length_entry)) = (find(offset_tag), find(length_tag)) {
                if let (Some(preview), Some(len)) = (
                    tiff_entry_u32_at(file, file_len, offset_entry, 0, le),
                    tiff_entry_u32_at(file, file_len, length_entry, 0, le),
                ) {
                    push_pointer(file, file_len, u64::from(preview), u64::from(len), out);
                }
            }
        }

        // Follow the next IFD in the chain, the Exif IFD, and up to 8 SubIFDs.
        let next_offset = offset
            .checked_add(2)
            .and_then(|start| start.checked_add((entries.len() as u64).checked_mul(12)?));
        if let Some(next) = next_offset.and_then(|next| tiff_u32(file, next, file_len, le)) {
            queue.push(u64::from(next));
        }
        if let Some(exif) = find(TIFF_TAG_EXIF_IFD).map(|entry| entry.inline_u32(le)) {
            queue.push(u64::from(exif));
        }
        if let Some(sub) = find(TIFF_TAG_SUB_IFDS) {
            for index in 0..sub.count.min(8) as usize {
                if let Some(sub_offset) = tiff_entry_u32_at(file, file_len, sub, index, le) {
                    queue.push(u64::from(sub_offset));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Format-specific pointers
// ---------------------------------------------------------------------------

/// Fujifilm RAF: the JPEG preview offset and length are documented big-endian fields of the
/// directory header (bytes 84..88 and 88..92), so this is an O(1) seek instead of a scan.
fn collect_raf_candidates(file: &mut File, file_len: u64, out: &mut Vec<PreviewCandidate>) {
    let Some(header) = read_at(file, 0, 92) else {
        return;
    };
    if !header.starts_with(b"FUJIFILMCCD-RAW") {
        return;
    }
    let (Some(offset), Some(len)) = (header.get(84..88), header.get(88..92)) else {
        return;
    };
    let offset = u32::from_be_bytes([offset[0], offset[1], offset[2], offset[3]]);
    let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]);
    push_pointer(file, file_len, u64::from(offset), u64::from(len), out);
}

/// Canon CR3 (ISO-BMFF): marker-scans `PRVW`/`THMB` boxes and the leading `SCAN_WINDOW_BYTES`
/// of `mdat`, recursing into `moov`/`trak`/`mdia`/`minf`/`stbl` and the `uuid` vendor tree.
fn collect_cr3_candidates(file: &mut File, file_len: u64, out: &mut Vec<PreviewCandidate>) {
    let mut boxes = 0_usize;
    walk_cr3_boxes(file, 0, file_len, 0, &mut boxes, out);
}

fn walk_cr3_boxes(
    file: &mut File,
    start: u64,
    end: u64,
    depth: usize,
    boxes: &mut usize,
    out: &mut Vec<PreviewCandidate>,
) {
    if depth > 4 || out.len() >= MAX_TIFF_CANDIDATES {
        return;
    }
    let mut position = start;
    while position.saturating_add(8) <= end && *boxes < 512 {
        *boxes += 1;
        let Some(header) = read_at(file, position, 8) else {
            return;
        };
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let ty = [header[4], header[5], header[6], header[7]];
        let (size, header_len) = match size32 {
            0 => (end.saturating_sub(position), 8_u64),
            1 => {
                let Some(extended) = read_at(file, position.saturating_add(8), 8) else {
                    return;
                };
                let size = u64::from_be_bytes([
                    extended[0],
                    extended[1],
                    extended[2],
                    extended[3],
                    extended[4],
                    extended[5],
                    extended[6],
                    extended[7],
                ]);
                (size, 16_u64)
            }
            size if u64::from(size) < 8 => return,
            size => (u64::from(size), 8_u64),
        };
        let Some(content_end) = position.checked_add(size) else {
            return;
        };
        if size < header_len || content_end > end {
            return;
        }
        let content_start = position.saturating_add(header_len);
        match &ty {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                walk_cr3_boxes(file, content_start, content_end, depth + 1, boxes, out)
            }
            // Canon stores its preview box tree inside a vendor uuid box (16-byte UUID first).
            b"uuid" => walk_cr3_boxes(
                file,
                content_start.saturating_add(16).min(content_end),
                content_end,
                depth + 1,
                boxes,
                out,
            ),
            b"PRVW" | b"THMB" | b"mdat" => {
                let len = (content_end - content_start)
                    .min(SCAN_WINDOW_BYTES)
                    .min(MAX_PREVIEW_BYTES);
                if let Some(data) = read_at(file, content_start, len as usize) {
                    scan_jpeg_candidates(&data, content_start, out);
                }
            }
            _ => {}
        }
        position = content_end;
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// The largest embedded JPEG preview in `path`, undecoded (`None` if none). Only tests and
/// corpus benches use the raw bytes; production paths call `decode_raw_embedded_preview`.
#[allow(dead_code)]
pub(crate) fn extract_raw_embedded_preview_jpeg(path: &Path) -> Option<Vec<u8>> {
    let (mut file, candidates) = collect_preview_candidates(path)?;
    let best = candidates.first()?;
    read_at(&mut file, best.offset, usize::try_from(best.len).ok()?)
}

/// Usable preview candidates in `path` (RAF/CR3, TIFF IFDs, marker scan), largest first, deduped, capped.
fn collect_preview_candidates(path: &Path) -> Option<(File, Vec<PreviewCandidate>)> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 16 {
        return None;
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut candidates: Vec<PreviewCandidate> = Vec::new();
    if extension == "raf" {
        collect_raf_candidates(&mut file, file_len, &mut candidates);
    }
    if extension == "cr3" {
        collect_cr3_candidates(&mut file, file_len, &mut candidates);
    }
    collect_tiff_candidates(&mut file, file_len, &mut candidates);
    collect_scan_candidates(&mut file, file_len, &mut candidates);

    candidates.sort_by(|a, b| b.area().cmp(&a.area()).then(b.len.cmp(&a.len)));
    // The IFD walk and the marker scan can both find the same bytes (at different sizes);
    // collapse by offset explicitly.
    let mut unique: Vec<PreviewCandidate> = Vec::new();
    for candidate in candidates {
        if !unique.iter().any(|known| known.offset == candidate.offset) {
            unique.push(candidate);
        }
    }
    unique.truncate(MAX_DECODE_ATTEMPTS);
    (!unique.is_empty()).then_some((file, unique))
}

/// Largest embedded JPEG preview decoded to RGBA and scaled to fit `max_texture_side` (`0` =
/// no limit), largest candidate first, up to `MAX_DECODE_ATTEMPTS`. `Ok(None)` if no preview's
/// long side reaches `min_acceptable_long_side` (`0` accepts any); `Err` if previews existed
/// but none decoded (e.g. a lossless-JPEG sensor strip).
pub(crate) fn decode_raw_embedded_preview(
    path: &Path,
    max_texture_side: u32,
    min_acceptable_long_side: u32,
) -> Result<Option<RawPreviewImage>, String> {
    let Some((mut file, candidates)) = collect_preview_candidates(path) else {
        return Ok(None);
    };
    let mut last_err = None;
    for candidate in candidates {
        if candidate.width.max(candidate.height) < min_acceptable_long_side {
            continue;
        }
        let Ok(len) = usize::try_from(candidate.len) else {
            continue;
        };
        let Some(jpeg) = read_at(&mut file, candidate.offset, len) else {
            continue;
        };
        match decode_preview_jpeg(&jpeg, max_texture_side) {
            Ok((width, height, rgba)) => {
                return Ok(Some(RawPreviewImage {
                    width,
                    height,
                    preview_width: candidate.width,
                    preview_height: candidate.height,
                    rgba,
                }));
            }
            // A bigger candidate can be a sensor strip zune cannot read: try the next one.
            Err(err) => last_err = Some(err),
        }
    }
    match last_err {
        Some(err) => Err(err),
        None => Ok(None),
    }
}

/// Decodes an embedded preview JPEG to RGBA with zune-jpeg, then bounds its long side to
/// `max_texture_side` (`0` = no limit) via Triangle resize. Previews are baseline/progressive.
fn decode_preview_jpeg(jpeg: &[u8], max_texture_side: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let options = DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGBA);
    // A slice reader needs `Seek`, which `Cursor` provides; zune's decoder seeks in the stream.
    let reader = std::io::Cursor::new(jpeg);
    let mut decoder = JpegDecoder::new_with_options(reader, options);
    decoder
        .decode_headers()
        .map_err(|err| format!("Embedded RAW preview header is invalid: {err}"))?;
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| "Embedded RAW preview reports no dimensions".to_string())?;
    let width =
        u32::try_from(width).map_err(|_| "Embedded RAW preview width overflows u32".to_string())?;
    let height = u32::try_from(height)
        .map_err(|_| "Embedded RAW preview height overflows u32".to_string())?;
    if let Some(err) = decode_budget_error(width, height) {
        return Err(err);
    }
    // Oversized previews hold a process-wide large-decode permit across decode and resize.
    let _permit = LargeDecodePermit::for_dimensions(width, height);
    let pixels = decoder
        .decode()
        .map_err(|err| format!("Embedded RAW preview decode failed: {err}"))?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "Embedded RAW preview dimensions overflow".to_string())?;
    if pixels.len() != expected {
        return Err(format!(
            "Embedded RAW preview decoded {} bytes, expected {expected}",
            pixels.len()
        ));
    }
    if max_texture_side > 0 && (width > max_texture_side || height > max_texture_side) {
        let (target_width, target_height) = fit_within(width, height, max_texture_side);
        let resized = resize_rgba(
            width,
            height,
            &pixels,
            target_width,
            target_height,
            FilterType::Triangle,
        )?;
        return Ok((target_width, target_height, resized));
    }
    Ok((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real baseline JPEG, so the marker walk and the decoder see genuine segments.
    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        use zune_image::codecs::jpeg::JpegEncoder;
        use zune_image::image::Image;
        use zune_image::traits::EncoderTrait;
        let pixels = vec![128_u8; (width * height * 3) as usize];
        let image = Image::from_u8(&pixels, width as usize, height as usize, ColorSpace::RGB);
        let mut out = Vec::new();
        JpegEncoder::new()
            .encode(&image, &mut out)
            .expect("encode synthetic JPEG");
        out
    }

    #[test]
    fn marker_walk_reads_dimensions_and_rejects_truncated_headers() {
        let jpeg = jpeg(640, 480);
        assert_eq!(
            jpeg_dimensions(&jpeg, 0, jpeg.len()),
            Some((640, 480)),
            "a real JPEG header must parse"
        );
        // A truncated stream must not be mistaken for a complete preview.
        assert_eq!(jpeg_dimensions(&jpeg, 0, 10), None);
        // Random marker-looking bytes with no valid segments are rejected.
        let garbage = [0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF, 0x00, 0x01, 0x02];
        assert_eq!(jpeg_dimensions(&garbage, 0, garbage.len()), None);
    }

    #[test]
    fn scan_finds_the_largest_nested_jpeg_and_ignores_noise() {
        let big = jpeg(640, 480);
        let small = jpeg(160, 120);
        let mut data = vec![0x11; 32];
        data.extend_from_slice(&small);
        data.extend_from_slice(&[0x22; 16]);
        data.extend_from_slice(&big);
        data.extend_from_slice(&[0x33; 8]);
        let mut found = Vec::new();
        scan_jpeg_candidates(&data, 100, &mut found);
        let best = found
            .iter()
            .max_by_key(|candidate| candidate.area())
            .expect("a preview");
        assert_eq!((best.width, best.height), (640, 480));
        assert_eq!(best.offset, 100 + 32 + small.len() as u64 + 16);
        // Pure noise yields nothing instead of bogus candidates.
        let mut noise = Vec::new();
        scan_jpeg_candidates(&[0xFF, 0xD8, 0xFF, 0xE1, 1, 2, 3, 4, 5], 0, &mut noise);
        assert!(noise.is_empty());
    }

    /// A minimal little-endian TIFF with IFD0 (a JPEG interchange preview) and an IFD1
    /// thumbnail, to exercise the IFD walk without a real RAW file.
    fn tiff_with_previews(primary: &[u8], thumbnail: &[u8]) -> Vec<u8> {
        let ifd0_offset = 8_u32;
        let entries = 2_u16; // 0x0201, 0x0202
        let ifd0_size = 2 + u32::from(entries) * 12 + 4;
        let ifd1_offset = ifd0_offset + ifd0_size;
        let ifd1_size = 2 + 2 * 12 + 4;
        let primary_offset = ifd1_offset + ifd1_size;
        let thumbnail_offset = primary_offset + primary.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"II*\0");
        out.extend_from_slice(&ifd0_offset.to_le_bytes());
        out.extend_from_slice(&entries.to_le_bytes());
        for (tag, value) in [(0x0201_u16, primary_offset), (0x0202, primary.len() as u32)] {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&4_u16.to_le_bytes());
            out.extend_from_slice(&1_u32.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&ifd1_offset.to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        for (tag, value) in [
            (0x0201_u16, thumbnail_offset),
            (0x0202, thumbnail.len() as u32),
        ] {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&4_u16.to_le_bytes());
            out.extend_from_slice(&1_u32.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(primary);
        out.extend_from_slice(thumbnail);
        out
    }

    #[test]
    fn tiff_walk_keeps_the_largest_preview_across_the_ifd_chain() {
        let dir = crate::image_loader::tests::unique_temp_dir("riv_raw_preview_tiff");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("sample.dng");
        let primary = jpeg(640, 480);
        let thumbnail = jpeg(320, 240);
        std::fs::write(&path, tiff_with_previews(&primary, &thumbnail)).expect("write fixture");
        let extracted = extract_raw_embedded_preview_jpeg(&path).expect("a preview");
        assert_eq!(extracted, primary, "the bigger IFD preview must win");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn raf_directory_pointer_is_read_big_endian() {
        let dir = crate::image_loader::tests::unique_temp_dir("riv_raw_preview_raf");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("sample.raf");
        let preview = jpeg(640, 480);
        let mut data = vec![0_u8; 148];
        data[..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
        data[84..88].copy_from_slice(&148_u32.to_be_bytes());
        data[88..92].copy_from_slice(&(preview.len() as u32).to_be_bytes());
        data.extend_from_slice(&preview);
        std::fs::write(&path, &data).expect("write fixture");
        assert_eq!(extract_raw_embedded_preview_jpeg(&path), Some(preview));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_respects_the_texture_side_and_the_minimum_size() {
        let dir = crate::image_loader::tests::unique_temp_dir("riv_raw_preview_decode");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("sample.nef");
        let preview = jpeg(640, 480);
        std::fs::write(&path, tiff_with_previews(&preview, &jpeg(320, 240))).expect("fixture");

        let decoded = decode_raw_embedded_preview(&path, 320, 512)
            .expect("decode")
            .expect("preview");
        assert!(decoded.width <= 320 && decoded.height <= 320);
        assert_eq!((decoded.preview_width, decoded.preview_height), (640, 480));
        assert_eq!(
            decoded.rgba.len(),
            (decoded.width * decoded.height * 4) as usize
        );

        // A preview below the acceptable long side is skipped without decoding.
        assert!(decode_raw_embedded_preview(&path, 320, 1024)
            .expect("skip")
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_and_empty_files_yield_none() {
        let dir = crate::image_loader::tests::unique_temp_dir("riv_raw_preview_hostile");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let empty = dir.join("empty.cr2");
        std::fs::write(&empty, b"").expect("write");
        assert!(extract_raw_embedded_preview_jpeg(&empty).is_none());
        let garbage = dir.join("garbage.arw");
        let mut bytes = vec![0xFFu8; 512 * 1024];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        std::fs::write(&garbage, &bytes).expect("write");
        assert!(extract_raw_embedded_preview_jpeg(&garbage).is_none());
        assert!(
            crate::image_loader::decode_raw_embedded_preview(&garbage, 1024, 0)
                .expect("no preview")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real-corpus report for the embedded preview path: extraction and decode timings with the
    /// recovered size. Files come from `RIV_RAW_CORPUS_DIR`; nothing runs in a normal sweep.
    ///
    /// Run with: `RIV_RAW_CORPUS_DIR=<dir> cargo test --release bench_embedded_raw_preview -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a RAW corpus directory in RIV_RAW_CORPUS_DIR"]
    fn bench_embedded_raw_preview_corpus() {
        use std::time::Instant;
        let Ok(dir) = std::env::var("RIV_RAW_CORPUS_DIR") else {
            eprintln!("set RIV_RAW_CORPUS_DIR to a directory of RAW files");
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("cannot read {dir}");
            return;
        };
        let mut paths: Vec<std::path::PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "corpus directory is empty");

        let mut found = 0_usize;
        for path in &paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let started = Instant::now();
            let jpeg = extract_raw_embedded_preview_jpeg(path);
            let extract_ms = started.elapsed().as_secs_f64() * 1000.0;
            let jpeg_len = jpeg.as_ref().map_or(0, Vec::len);
            let started = Instant::now();
            let decoded = decode_raw_embedded_preview(path, 1024, 0);
            let decode_ms = started.elapsed().as_secs_f64() * 1000.0;
            match decoded {
                Ok(Some(preview)) => {
                    found += 1;
                    println!(
                        "{name:52.52} extract {extract_ms:8.1} ms {:7.2} MiB | decode {decode_ms:8.1} ms  {}x{} from {}x{}",
                        jpeg_len as f64 / (1024.0 * 1024.0),
                        preview.width,
                        preview.height,
                        preview.preview_width,
                        preview.preview_height
                    );
                }
                Ok(None) => println!(
                    "{name:52.52} extract {extract_ms:8.1} ms {:7.2} MiB | no usable preview",
                    jpeg_len as f64 / (1024.0 * 1024.0)
                ),
                Err(err) => println!(
                    "{name:52.52} extract {extract_ms:8.1} ms {:7.2} MiB | decode ERR {err}",
                    jpeg_len as f64 / (1024.0 * 1024.0)
                ),
            }
        }
        println!("previews decoded for {found}/{} files", paths.len());
    }
}
