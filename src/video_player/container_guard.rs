//! Cheap ISO-BMFF structure guard run before a file reaches `qtdemux`.
//!
//! `qtdemux` walks nested boxes recursively on its streaming thread; boxes nested thousands
//! deep overflow that stack (`STATUS_STACK_OVERFLOW`) before any Rust panic handler or GStreamer
//! bus error runs. This walk is iterative and bounded (depth and box count), rejecting the file
//! before a pipeline exists.
//!
//! Only files whose first box is a known QuickTime/MP4 type are walked, so Matroska, AVI, Ogg
//! and friends pay one header read and pass through untouched.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Shown when a container nests past what `qtdemux` can walk safely.
pub(crate) const PATHOLOGICAL_CONTAINER_MESSAGE: &str =
    "This video's container is nested too deeply to open safely.";

/// Deepest container nesting accepted (`moov` counting as level 1). Real files stay
/// below ten; the demuxer's stack gives out in the low thousands.
const MAX_CONTAINER_DEPTH: usize = 64;

/// Boxes visited before the walk stops and accepts. `qtdemux` walks a flat box list
/// iteratively, so a long list is not itself dangerous; stopping keeps a hostile file
/// from turning the guard into the expensive part of opening it.
const MAX_CONTAINER_BOXES: usize = 200_000;

/// First-box types that identify an ISO-BMFF file.
const ISO_TOP_LEVEL_TYPES: &[&[u8; 4]] = &[
    b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"styp", b"moof", b"uuid", b"pnot",
    b"junk", b"pdin",
];

/// Box types `qtdemux` parses as containers. `meta` and `stsd` have a fixed
/// header before their first child, handled by [`first_child_offset`].
const CONTAINER_TYPES: &[&[u8; 4]] = &[
    b"moov", b"trak", b"mdia", b"minf", b"stbl", b"dinf", b"edts", b"udta", b"mvex", b"moof",
    b"traf", b"mfra", b"meta", b"ilst", b"tref", b"stsd", b"sinf", b"schi", b"ipro", b"clip",
    b"matt", b"rmra", b"rmda", b"gmhd", b"load", b"imap", b"wave",
];

/// `Err` when the file is an ISO-BMFF container nested past the limit. Unreadable files and
/// non-ISO-BMFF input are left for GStreamer to report: a stack-safety guard, not a validator.
pub(crate) fn reject_pathological_container(path: &Path) -> Result<(), String> {
    let Ok(file) = File::open(path) else {
        return Ok(());
    };
    let Ok(length) = file.metadata().map(|meta| meta.len()) else {
        return Ok(());
    };
    if length < 8 {
        return Ok(());
    }

    let mut reader = BufReader::new(file);
    if !starts_like_iso_bmff(&mut reader, length) {
        return Ok(());
    }
    if container_nesting_exceeds_limit(&mut reader, length) {
        crate::diag::trace(
            "video-container-guard",
            &format!(
                "Refused deeply nested container (limit {} levels): {}",
                MAX_CONTAINER_DEPTH,
                path.display()
            ),
        );
        return Err(PATHOLOGICAL_CONTAINER_MESSAGE.to_string());
    }
    Ok(())
}

fn starts_like_iso_bmff<R: Read + Seek>(reader: &mut R, length: u64) -> bool {
    let Some((_, kind, _)) = read_box_header(reader, 0, length) else {
        return false;
    };
    ISO_TOP_LEVEL_TYPES.iter().any(|known| **known == kind)
}

/// Explicit-stack walk over container boxes only, so the guard itself cannot recurse.
/// `true` once container nesting exceeds `MAX_CONTAINER_DEPTH`.
fn container_nesting_exceeds_limit<R: Read + Seek>(reader: &mut R, length: u64) -> bool {
    let mut stack: Vec<(u64, u64, usize)> = vec![(0, length, 0)];
    let mut visited = 0usize;

    while let Some((mut position, end, depth)) = stack.pop() {
        while position.saturating_add(8) <= end {
            let Some((size, kind, header)) = read_box_header(reader, position, end) else {
                // Malformed from here on: `qtdemux` stops at the same place, so
                // there is no deeper nesting left for it to walk into.
                break;
            };
            visited += 1;
            if visited > MAX_CONTAINER_BOXES {
                return false;
            }

            if CONTAINER_TYPES.iter().any(|known| **known == kind) {
                if depth + 1 > MAX_CONTAINER_DEPTH {
                    return true;
                }
                let box_end = position + size;
                let child = (position + header + first_child_offset(&kind)).min(box_end);
                if child < box_end {
                    stack.push((child, box_end, depth + 1));
                }
            }

            position += size;
        }
    }
    false
}

/// Fixed bytes a container's payload carries before its first child box.
fn first_child_offset(kind: &[u8; 4]) -> u64 {
    match kind {
        b"meta" => 4, // version/flags
        b"stsd" => 8, // version/flags + entry_count
        _ => 0,
    }
}

/// `(size, type, header length)` for the box at `position`, bounded by `end`; `None` for
/// truncated, malformed or type-implausible headers. A 32-bit size of 0 means the box runs to
/// the end of the enclosing box (the file for top-level boxes).
fn read_box_header<R: Read + Seek>(
    reader: &mut R,
    position: u64,
    end: u64,
) -> Option<(u64, [u8; 4], u64)> {
    if end.saturating_sub(position) < 8 {
        return None;
    }
    let mut head = [0u8; 16];
    if !read_at(reader, position, &mut head[..8]) {
        return None;
    }
    let size_32 = u32::from_be_bytes(head[0..4].try_into().ok()?);
    let kind = [head[4], head[5], head[6], head[7]];
    if !plausible_box_type(&kind) {
        return None;
    }

    let (size, header) = match size_32 {
        0 => (end - position, 8), // "to end of file"
        1 => {
            if end.saturating_sub(position) < 16 || !read_at(reader, position + 8, &mut head[8..16])
            {
                return None;
            }
            (u64::from_be_bytes(head[8..16].try_into().ok()?), 16)
        }
        size => (u64::from(size), 8),
    };
    if size < header || position.checked_add(size)? > end {
        return None;
    }
    Some((size, kind, header))
}

/// Box types are four printable ASCII bytes, or the QuickTime `©`-prefixed
/// metadata types.
fn plausible_box_type(kind: &[u8; 4]) -> bool {
    let rest = if kind[0] == 0xA9 {
        &kind[1..]
    } else {
        &kind[..]
    };
    rest.iter().all(|byte| (0x20..=0x7E).contains(byte))
}

/// Seek to `position` and read exactly `buffer.len()` bytes; `false` on any I/O error.
fn read_at<R: Read + Seek>(reader: &mut R, position: u64, buffer: &mut [u8]) -> bool {
    reader.seek(SeekFrom::Start(position)).is_ok() && reader.read_exact(buffer).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&u32::try_from(8 + payload.len()).unwrap().to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    fn ftyp() -> Vec<u8> {
        boxed(b"ftyp", b"isom\x00\x00\x02\x00isomiso2avc1mp41")
    }

    fn nested(kind: &[u8; 4], depth: usize) -> Vec<u8> {
        let mut payload = Vec::new();
        for _ in 0..depth {
            payload = boxed(kind, &payload);
        }
        payload
    }

    fn exceeds(bytes: Vec<u8>) -> bool {
        let length = bytes.len() as u64;
        let mut cursor = Cursor::new(bytes);
        assert!(starts_like_iso_bmff(&mut cursor, length));
        container_nesting_exceeds_limit(&mut cursor, length)
    }

    #[test]
    fn normal_nesting_is_accepted() {
        let stbl = boxed(b"stbl", &boxed(b"stsd", &boxed(b"avc1", b"")));
        let minf = boxed(b"minf", &stbl);
        let mdia = boxed(b"mdia", &minf);
        let trak = boxed(b"trak", &mdia);
        assert!(!exceeds([ftyp(), boxed(b"moov", &trak)].concat()));
    }

    #[test]
    fn nesting_past_the_limit_is_rejected() {
        let udta = nested(b"udta", MAX_CONTAINER_DEPTH + 8);
        assert!(exceeds([ftyp(), boxed(b"moov", &udta)].concat()));
    }

    #[test]
    fn nesting_below_the_limit_is_accepted() {
        let udta = nested(b"udta", MAX_CONTAINER_DEPTH - 1);
        assert!(!exceeds([ftyp(), boxed(b"moov", &udta)].concat()));
    }

    #[test]
    fn matroska_is_not_walked_as_iso_bmff() {
        let mut bytes = vec![0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81, 0x01];
        bytes.extend_from_slice(&[0u8; 64]);
        let length = bytes.len() as u64;
        assert!(!starts_like_iso_bmff(&mut Cursor::new(bytes), length));
    }

    #[test]
    fn truncated_box_chain_does_not_count_as_nesting() {
        let bytes = [ftyp(), boxed(b"moov", &nested(b"udta", 40))].concat();
        let truncated = bytes[..bytes.len() / 2].to_vec();
        let length = truncated.len() as u64;
        assert!(!container_nesting_exceeds_limit(
            &mut Cursor::new(truncated),
            length
        ));
    }
}
