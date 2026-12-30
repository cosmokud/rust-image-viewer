//! Container chunk extraction for JPEG, PNG, WebP, GIF, TIFF-based RAW and ISOBMFF.
//!
//! Container walking uses [`Read`] + [`Seek`] so large payloads (`IDAT`, `VP8`, post-`SOS`
//! scan data) are skipped, never buffered. [`MetadataOptions`] gates what is kept,
//! decompressed and parsed: a disabled standard is never decompressed or returned, though
//! JPEG APP1 segments and Canon CR3 `CMT*` boxes are read into bounded memory first.

use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use super::makernotes::locate_maker_note;
use super::types::{MakerNoteBlob, MetadataOptions};

// Per-standard hard caps so a hostile length field cannot force unbounded reads/allocation.
const MAX_EXIF_BYTES: usize = 32 * 1024 * 1024;
const MAX_XMP_BYTES: usize = 16 * 1024 * 1024;
const MAX_IPTC_BYTES: usize = 8 * 1024 * 1024;
const MAX_ICC_BYTES: usize = 8 * 1024 * 1024;
const MAX_C2PA_BYTES: usize = 16 * 1024 * 1024;
const MAX_MAKERNOTE_BYTES: usize = 8 * 1024 * 1024;
// Structural bounds for IFD entries and ISOBMFF box recursion/walk.
const MAX_IFD_ENTRIES: usize = 512;
const MAX_ISO_DEPTH: usize = 8;
const MAX_ISO_BOXES: usize = 2048;

// ISOBMFF `uuid` box identifiers: Canon CR3 metadata container and Adobe XMP.
const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
const XMP_UUID: [u8; 16] = [
    0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf, 0xac,
];

/// Unparsed metadata payloads keyed by standard; the sibling parsers summarize them.
/// `exif` is always a TIFF stream with any `Exif\0\0` container prefix already stripped.
#[derive(Clone, Debug, Default)]
pub struct RawMetadataChunks {
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    pub iptc: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
    pub c2pa: Option<Vec<u8>>,
    pub makernote: Option<MakerNoteBlob>,
}

pub fn extract_metadata_chunks_from_path(path: &Path, opts: &MetadataOptions) -> RawMetadataChunks {
    let Ok(file) = File::open(path) else {
        return RawMetadataChunks::default();
    };
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    extract_metadata_chunks_from_reader(&mut reader, opts)
}

pub fn extract_metadata_chunks_from_bytes(
    bytes: &[u8],
    opts: &MetadataOptions,
) -> RawMetadataChunks {
    let mut reader = Cursor::new(bytes);
    extract_metadata_chunks_from_reader(&mut reader, opts)
}

pub fn extract_metadata_chunks_from_reader<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
) -> RawMetadataChunks {
    let mut out = RawMetadataChunks::default();
    if !opts.any_enabled() {
        return out;
    }
    let file_len = match reader.seek(SeekFrom::End(0)) {
        Ok(len) => len,
        Err(_) => return out,
    };
    if file_len < 12 {
        return out;
    }
    if reader.seek(SeekFrom::Start(0)).is_err() {
        return out;
    }
    let mut header = [0u8; 16];
    let read = match reader.read(&mut header) {
        Ok(n) => n,
        Err(_) => return out,
    };
    if read < 12 {
        return out;
    }
    let _ = reader.seek(SeekFrom::Start(0));

    let result = if header[0] == 0xFF && header[1] == 0xD8 {
        extract_jpeg(reader, opts, file_len, &mut out)
    } else if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        extract_png(reader, opts, file_len, &mut out)
    } else if &header[0..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        extract_webp(reader, opts, file_len, &mut out)
    } else if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        extract_gif(reader, opts, file_len, &mut out)
    } else if is_tiff_header(&header) {
        extract_tiff(reader, opts, file_len, &mut out)
    } else if &header[4..8] == b"ftyp" {
        extract_isobmff(reader, opts, file_len, &mut out)
    } else {
        Ok(())
    };
    // Walkers bail on the first malformed structure; whatever `out` already holds is returned.
    let _ = result;
    out
}

fn is_tiff_header(header: &[u8]) -> bool {
    if header.len() < 8 {
        return false;
    }
    matches!(
        &header[0..4],
        b"II*\0" | b"MM\0*" | b"IIRO" | b"IIRS" | b"IIU\0"
    )
}

fn read_array<const N: usize, R: Read>(reader: &mut R) -> io::Result<[u8; N]> {
    let mut buf = [0u8; N];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

fn read_bounded<R: Read>(reader: &mut R, len: usize, cap: usize) -> io::Result<Option<Vec<u8>>> {
    if len > cap {
        return Ok(None);
    }
    let mut data = vec![0u8; len];
    reader.read_exact(&mut data)?;
    Ok(Some(data))
}

fn read_range<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    cap: usize,
) -> io::Result<Option<Vec<u8>>> {
    let len = end.saturating_sub(start);
    if len > cap as u64 {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(start))?;
    let mut data = vec![0u8; len as usize];
    reader.read_exact(&mut data)?;
    Ok(Some(data))
}

fn trim_trailing_nuls(mut data: Vec<u8>) -> Vec<u8> {
    while data.last() == Some(&0) {
        data.pop();
    }
    data
}

fn strip_exif_prefix(data: &[u8]) -> &[u8] {
    data.strip_prefix(b"Exif\0\0").unwrap_or(data)
}

fn inflate_zlib(data: &[u8], cap: usize) -> Option<Vec<u8>> {
    use flate2::read::ZlibDecoder;
    let mut out = Vec::new();
    let mut decoder = ZlibDecoder::new(data).take(cap as u64 + 1);
    if decoder.read_to_end(&mut out).is_err() || out.len() > cap {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// JPEG
// ---------------------------------------------------------------------------

fn extract_jpeg<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
    file_len: u64,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    reader.seek(SeekFrom::Start(2))?;
    let want_exif = opts.exif || opts.makernotes;
    let want_xmp = opts.xmp;
    let mut icc_parts: Vec<(u8, u8, Vec<u8>)> = Vec::new();
    // (box instance, packet sequence, fragment): a JUMBF stream is split across APP11
    // segments and must be reassembled in sequence order.
    let mut jumbf_parts: Vec<(u16, u32, Vec<u8>)> = Vec::new();
    let mut pos = 2u64;

    loop {
        if pos + 2 > file_len {
            break;
        }
        let mut byte = [0u8; 1];
        // Advance to the next 0xFF marker prefix.
        loop {
            if reader.read(&mut byte)? == 0 {
                return Ok(());
            }
            pos += 1;
            if byte[0] == 0xFF {
                break;
            }
        }
        let marker = loop {
            if reader.read(&mut byte)? == 0 {
                return Ok(());
            }
            pos += 1;
            if byte[0] != 0xFF {
                break byte[0];
            }
        };
        if marker == 0x00 {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        let len = u16::from_be_bytes(read_array::<2, _>(reader)?) as usize;
        pos += 2;
        if len < 2 {
            break;
        }
        let payload_len = len - 2;
        let payload_start = pos;
        let payload_end = payload_start.saturating_add(payload_len as u64);
        if payload_end > file_len {
            break;
        }

        match marker {
            0xE1 if want_exif || want_xmp => {
                if let Some(data) =
                    read_bounded(reader, payload_len, MAX_EXIF_BYTES.max(MAX_XMP_BYTES))?
                {
                    if data.starts_with(b"Exif\0\0") {
                        let tiff = &data[6..];
                        if want_exif {
                            out.exif = Some(tiff.to_vec());
                        }
                        if opts.makernotes {
                            out.makernote = locate_maker_note(tiff);
                        }
                    } else if want_xmp {
                        if let Some(xmp) = data.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0") {
                            out.xmp = Some(trim_trailing_nuls(xmp.to_vec()));
                        }
                    }
                }
            }
            0xE2 if opts.icc => {
                if let Some(data) = read_bounded(reader, payload_len, MAX_ICC_BYTES)? {
                    if let Some(rest) = data.strip_prefix(b"ICC_PROFILE\0") {
                        if rest.len() >= 2 {
                            let seq = rest[0];
                            let total = rest[1];
                            if total > 0 && seq > 0 && seq <= total && icc_parts.len() < 255 {
                                icc_parts.push((seq, total, rest[2..].to_vec()));
                            }
                        }
                    }
                }
            }
            0xED if opts.iptc => {
                if let Some(data) = read_bounded(reader, payload_len, MAX_IPTC_BYTES)? {
                    if let Some(iptc) = extract_photoshop_iptc(&data) {
                        if out.iptc.is_none() {
                            out.iptc = Some(iptc);
                        }
                    }
                }
            }
            0xEB if opts.c2pa => {
                if let Some(data) = read_bounded(reader, payload_len, MAX_C2PA_BYTES)? {
                    // ISO 19566-5: "JP", 2-byte box instance, 4-byte packet sequence,
                    // then a fragment of the JUMBF stream.
                    if let Some(rest) = data.strip_prefix(b"JP") {
                        if rest.len() >= 6 {
                            let instance = u16::from_be_bytes([rest[0], rest[1]]);
                            let seq = u32::from_be_bytes([rest[2], rest[3], rest[4], rest[5]]);
                            jumbf_parts.push((instance, seq, rest[6..].to_vec()));
                        }
                    }
                }
            }
            _ => {}
        }
        pos = payload_end;
        reader.seek(SeekFrom::Start(pos))?;
    }

    if opts.icc {
        out.icc = assemble_icc(&mut icc_parts);
    }
    if opts.c2pa {
        out.c2pa = assemble_jumbf(&mut jumbf_parts);
    }
    Ok(())
}

/// Reassembles a JUMBF stream split over JPEG APP11 segments.
///
/// Fragments sort by `(instance, sequence)`. A fragment starting with the first fragment's
/// 8-byte box header (some writers repeat it) has it stripped; a known header's declared
/// length then truncates padding past the box end.
fn assemble_jumbf(parts: &mut [(u16, u32, Vec<u8>)]) -> Option<Vec<u8>> {
    if parts.is_empty() {
        return None;
    }
    parts.sort_by_key(|(instance, sequence, _)| (*instance, *sequence));
    let mut data = Vec::new();
    let mut header: Option<[u8; 8]> = None;
    for (_, _, part) in parts.iter() {
        let repeated_header = header.is_some_and(|known| part.starts_with(&known));
        let payload = if repeated_header {
            &part[8..]
        } else {
            &part[..]
        };
        if header.is_none() && part.len() >= 8 {
            header = part[..8].try_into().ok();
        }
        if data.len() + payload.len() > MAX_C2PA_BYTES {
            return None;
        }
        data.extend_from_slice(payload);
    }
    if let Some(header) = header {
        let declared = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if declared >= 8 && declared <= data.len() {
            data.truncate(declared);
        }
    }
    (!data.is_empty()).then_some(data)
}

fn assemble_icc(parts: &mut [(u8, u8, Vec<u8>)]) -> Option<Vec<u8>> {
    if parts.is_empty() {
        return None;
    }
    let total = parts[0].1;
    if total == 0 || parts.iter().any(|part| part.1 != total) {
        return None;
    }
    parts.sort_by_key(|part| part.0);
    let mut data = Vec::new();
    let mut expected: u16 = 1;
    for (seq, _, part) in parts.iter() {
        if u16::from(*seq) != expected {
            return None;
        }
        expected += 1;
        if data.len() + part.len() > MAX_ICC_BYTES {
            return None;
        }
        data.extend_from_slice(part);
    }
    if expected == u16::from(total) + 1 {
        Some(data)
    } else {
        None
    }
}

/// Pulls the first `0x0404` (IPTC-NAA) `8BIM` resource out of a Photoshop resource payload;
/// the leading `Photoshop 3.0\0` signature is optional.
fn extract_photoshop_iptc(data: &[u8]) -> Option<Vec<u8>> {
    let mut i = data
        .strip_prefix(b"Photoshop 3.0\0")
        .map(|_| 14usize)
        .unwrap_or(0);
    while i + 12 <= data.len() {
        if &data[i..i + 4] != b"8BIM" {
            break;
        }
        let id = u16::from_be_bytes([data[i + 4], data[i + 5]]);
        let mut p = i + 6;
        let name_len = *data.get(p)? as usize;
        p += 1;
        if p + name_len > data.len() {
            break;
        }
        p += name_len;
        if (1 + name_len) % 2 == 1 {
            p += 1;
        }
        if p + 4 > data.len() {
            break;
        }
        let size = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
        p += 4;
        let end = p.checked_add(size)?;
        if end > data.len() {
            break;
        }
        if id == 0x0404 {
            return Some(data[p..end].to_vec());
        }
        i = end + (size & 1);
    }
    None
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

fn extract_png<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
    file_len: u64,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    reader.seek(SeekFrom::Start(8))?;
    let mut pos = 8u64;
    while pos + 8 <= file_len {
        let header = read_array::<8, _>(reader)?;
        pos += 8;
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        let ty = &header[4..8];
        if ty == b"IEND" {
            break;
        }
        let data_end = match pos.checked_add(len) {
            Some(end) => end,
            None => break,
        };
        if data_end + 4 > file_len {
            break;
        }
        let len_usize = len as usize;
        match ty {
            b"IDAT" => {}
            b"eXIf" if opts.exif || opts.makernotes => {
                if let Some(data) = read_bounded(reader, len_usize, MAX_EXIF_BYTES)? {
                    let tiff = strip_exif_prefix(&data);
                    if opts.exif {
                        out.exif = Some(tiff.to_vec());
                    }
                    if opts.makernotes {
                        out.makernote = locate_maker_note(tiff);
                    }
                }
            }
            b"iCCP" if opts.icc => {
                if let Some(data) = read_bounded(reader, len_usize, MAX_ICC_BYTES)? {
                    out.icc = inflate_iccp(&data);
                }
            }
            b"iTXt" if opts.xmp => {
                if let Some(data) = read_bounded(reader, len_usize, MAX_XMP_BYTES)? {
                    out.xmp = parse_itxt_xmp(&data);
                }
            }
            b"caBX" if opts.c2pa => {
                if let Some(data) = read_bounded(reader, len_usize, MAX_C2PA_BYTES)? {
                    out.c2pa = Some(data);
                }
            }
            _ => {}
        }
        pos = data_end + 4;
        reader.seek(SeekFrom::Start(pos))?;
    }
    Ok(())
}

fn inflate_iccp(data: &[u8]) -> Option<Vec<u8>> {
    let name_end = data.iter().take(80).position(|&b| b == 0)?;
    if name_end == 0 || name_end >= 80 {
        return None;
    }
    let method = *data.get(name_end + 1)?;
    if method != 0 {
        return None;
    }
    inflate_zlib(data.get(name_end + 2..)?, MAX_ICC_BYTES)
}

fn parse_itxt_xmp(data: &[u8]) -> Option<Vec<u8>> {
    let keyword_end = data.iter().position(|&b| b == 0)?;
    if &data[..keyword_end] != b"XML:com.adobe.xmp" {
        return None;
    }
    let mut i = keyword_end + 1;
    let compression_flag = *data.get(i)?;
    let compression_method = *data.get(i + 1)?;
    i += 2;
    let lang_end = data.get(i..)?.iter().position(|&b| b == 0)?;
    i += lang_end + 1;
    let translated_end = data.get(i..)?.iter().position(|&b| b == 0)?;
    i += translated_end + 1;
    let text = data.get(i..)?;
    let xmp = if compression_flag == 1 {
        if compression_method != 0 {
            return None;
        }
        inflate_zlib(text, MAX_XMP_BYTES)?
    } else {
        text.to_vec()
    };
    let xmp = trim_trailing_nuls(xmp);
    if xmp.is_empty() {
        None
    } else {
        Some(xmp)
    }
}

// ---------------------------------------------------------------------------
// WebP
// ---------------------------------------------------------------------------

fn extract_webp<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
    file_len: u64,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    reader.seek(SeekFrom::Start(0))?;
    let header = read_array::<12, _>(reader)?;
    let riff_size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
    let end = if riff_size < 4 {
        file_len
    } else {
        (8 + riff_size).min(file_len)
    };
    let mut pos = 12u64;
    while pos + 8 <= end {
        reader.seek(SeekFrom::Start(pos))?;
        let chunk = read_array::<8, _>(reader)?;
        let fourcc = &chunk[0..4];
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
        let data_start = pos + 8;
        let data_end = match data_start.checked_add(size) {
            Some(end) => end,
            None => break,
        };
        if data_end > end {
            break;
        }
        match fourcc {
            b"EXIF" if opts.exif || opts.makernotes => {
                if let Some(data) = read_range(reader, data_start, data_end, MAX_EXIF_BYTES)? {
                    let tiff = strip_exif_prefix(&data);
                    if opts.exif {
                        out.exif = Some(tiff.to_vec());
                    }
                    if opts.makernotes {
                        out.makernote = locate_maker_note(tiff);
                    }
                }
            }
            b"XMP " if opts.xmp => {
                if let Some(data) = read_range(reader, data_start, data_end, MAX_XMP_BYTES)? {
                    out.xmp = Some(trim_trailing_nuls(data));
                }
            }
            b"ICCP" if opts.icc => {
                if let Some(data) = read_range(reader, data_start, data_end, MAX_ICC_BYTES)? {
                    out.icc = Some(data);
                }
            }
            b"C2PA" | b"JUMB" if opts.c2pa => {
                if let Some(data) = read_range(reader, data_start, data_end, MAX_C2PA_BYTES)? {
                    out.c2pa = Some(data);
                }
            }
            _ => {}
        }
        pos = data_end + (size & 1);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// GIF
// ---------------------------------------------------------------------------

fn extract_gif<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
    file_len: u64,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    reader.seek(SeekFrom::Start(0))?;
    let header = read_array::<13, _>(reader)?;
    let mut pos = 13u64;
    let packed = header[10];
    if packed & 0x80 != 0 {
        let table_len = 3usize << ((packed & 0x07) + 1);
        reader.seek(SeekFrom::Current(table_len as i64))?;
        pos += table_len as u64;
    }
    while pos < file_len {
        let block = read_array::<1, _>(reader)?[0];
        pos += 1;
        match block {
            0x21 => {
                let label = read_array::<1, _>(reader)?[0];
                pos += 1;
                if label == 0xFF {
                    let size = read_array::<1, _>(reader)?[0] as usize;
                    pos += 1 + size as u64;
                    let mut app = vec![0u8; size];
                    reader.read_exact(&mut app)?;
                    let (cap, keep) = if app.len() >= 11 {
                        let id = &app[..8];
                        let auth = &app[8..11];
                        if id == b"XMP Data" && auth == b"XMP" && opts.xmp {
                            (MAX_XMP_BYTES, true)
                        } else if id == b"ICCRGBG1" && auth == b"012" && opts.icc {
                            (MAX_ICC_BYTES, true)
                        } else {
                            (0, false)
                        }
                    } else {
                        (0, false)
                    };
                    if keep {
                        if let Some(data) = read_gif_sub_blocks(reader, cap, &mut pos)? {
                            if app.starts_with(b"XMP Data") {
                                out.xmp = Some(trim_gif_xmp(data));
                            } else {
                                out.icc = Some(data);
                            }
                        }
                    } else {
                        skip_gif_sub_blocks(reader, &mut pos)?;
                    }
                } else {
                    skip_gif_sub_blocks(reader, &mut pos)?;
                }
            }
            0x2C => {
                let descriptor = read_array::<9, _>(reader)?;
                pos += 9;
                let packed = descriptor[8];
                if packed & 0x80 != 0 {
                    let table_len = 3usize << ((packed & 0x07) + 1);
                    reader.seek(SeekFrom::Current(table_len as i64))?;
                    pos += table_len as u64;
                }
                let _lzw_min = read_array::<1, _>(reader)?;
                pos += 1;
                skip_gif_sub_blocks(reader, &mut pos)?;
            }
            0x3B => break,
            0x00 => {}
            _ => break,
        }
    }
    Ok(())
}

fn read_gif_sub_blocks<R: Read + Seek>(
    reader: &mut R,
    cap: usize,
    pos: &mut u64,
) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let mut overflow = false;
    loop {
        let len = read_array::<1, _>(reader)?[0] as usize;
        *pos += 1;
        if len == 0 {
            break;
        }
        if !overflow && out.len() + len <= cap {
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf)?;
            out.extend_from_slice(&buf);
        } else {
            overflow = true;
            reader.seek(SeekFrom::Current(len as i64))?;
        }
        *pos += len as u64;
    }
    Ok((!overflow && !out.is_empty()).then_some(out))
}

fn skip_gif_sub_blocks<R: Read + Seek>(reader: &mut R, pos: &mut u64) -> io::Result<()> {
    loop {
        let len = read_array::<1, _>(reader)?[0] as usize;
        *pos += 1;
        if len == 0 {
            return Ok(());
        }
        reader.seek(SeekFrom::Current(len as i64))?;
        *pos += len as u64;
    }
}

fn trim_gif_xmp(data: Vec<u8>) -> Vec<u8> {
    if let Some(start) = find_subslice(&data, b"<?xpacket end=") {
        if let Some(rel_end) = find_subslice(&data[start..], b"?>") {
            let mut out = data;
            out.truncate(start + rel_end + 2);
            return out;
        }
    }
    // Magic trailer: 0x01 followed by 0xFF..0x00 descending.
    if data.len() > 257 {
        let tail = &data[data.len() - 257..];
        let is_magic = tail[0] == 0x01
            && tail[1..]
                .iter()
                .enumerate()
                .all(|(i, b)| *b == (255 - i) as u8);
        if is_magic {
            let mut out = data;
            out.truncate(out.len() - 257);
            return out;
        }
    }
    data
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------------------
// TIFF / TIFF-based RAW
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct TiffEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    value: [u8; 4],
    entry_offset: u64,
}

impl TiffEntry {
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

    fn inline_u32(&self, le: bool) -> Option<u32> {
        u32_at(&self.value, 0, le)
    }
}

fn u16_at(data: &[u8], offset: usize, le: bool) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    })
}

fn u32_at(data: &[u8], offset: usize, le: bool) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}

fn read_tiff_ifd<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    le: bool,
    file_len: u64,
) -> io::Result<Vec<TiffEntry>> {
    if offset
        .checked_add(2)
        .map(|end| end > file_len)
        .unwrap_or(true)
    {
        return Ok(Vec::new());
    }
    reader.seek(SeekFrom::Start(offset))?;
    let count = u16_from(read_array::<2, _>(reader)?, le) as usize;
    if count == 0 || count > MAX_IFD_ENTRIES {
        return Ok(Vec::new());
    }
    let entries_len = count * 12;
    if offset
        .checked_add(2 + entries_len as u64)
        .map(|end| end > file_len)
        .unwrap_or(true)
    {
        return Ok(Vec::new());
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let raw = read_array::<12, _>(reader)?;
        entries.push(TiffEntry {
            tag: u16_from([raw[0], raw[1]], le),
            field_type: u16_from([raw[2], raw[3]], le),
            count: u32_from([raw[4], raw[5], raw[6], raw[7]], le),
            value: [raw[8], raw[9], raw[10], raw[11]],
            entry_offset: offset + 2 + (i * 12) as u64,
        });
    }
    Ok(entries)
}

fn u16_from(bytes: [u8; 2], le: bool) -> u16 {
    if le {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    }
}

fn u32_from(bytes: [u8; 4], le: bool) -> u32 {
    if le {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    }
}

/// Writes `value` in TIFF byte order into `out[..2]`; callers pass the exact 2-byte slot.
fn put_u16(out: &mut [u8], value: u16, le: bool) {
    out[..2].copy_from_slice(&if le {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    });
}

fn put_u32(out: &mut [u8], value: u32, le: bool) {
    out[..4].copy_from_slice(&if le {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    });
}

/// Reads an entry payload as `(bytes, offset)`, where `offset` is the file position of
/// `bytes[0]`. Inline payloads (<= 4 bytes) report the 4-byte value slot
/// (`entry_offset + 8`), which is what MakerNote `tiff_offset` must subtract.
fn read_tiff_entry_data<R: Read + Seek>(
    reader: &mut R,
    entry: &TiffEntry,
    le: bool,
    file_len: u64,
    cap: usize,
) -> io::Result<Option<(Vec<u8>, u64)>> {
    let Some(size) = entry.data_size() else {
        return Ok(None);
    };
    if size > cap as u64 {
        return Ok(None);
    }
    let size = size as usize;
    if size <= 4 {
        return Ok(Some((entry.value[..size].to_vec(), entry.entry_offset + 8)));
    }
    let Some(offset) = entry.inline_u32(le).map(u64::from) else {
        return Ok(None);
    };
    if offset
        .checked_add(size as u64)
        .map(|end| end > file_len)
        .unwrap_or(true)
    {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0u8; size];
    reader.read_exact(&mut data)?;
    Ok(Some((data, offset)))
}

fn find_entry(entries: &[TiffEntry], tag: u16) -> Option<&TiffEntry> {
    entries.iter().find(|entry| entry.tag == tag)
}

const KEEP_IFD0_TAGS: [u16; 13] = [
    270, 271, 272, 274, 305, 306, 315, 700, 33723, 33432, 34377, 34675, 37500,
];

fn extract_tiff<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
    file_len: u64,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    reader.seek(SeekFrom::Start(0))?;
    let header = read_array::<8, _>(reader)?;
    let le = match &header[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(()),
    };
    let magic = u16_from([header[2], header[3]], le);
    if !matches!(magic, 42 | 0x4F52 | 0x5352 | 0x55) {
        return Ok(());
    }
    let ifd0_offset = u64::from(u32_from([header[4], header[5], header[6], header[7]], le));
    if ifd0_offset < 8 || ifd0_offset >= file_len {
        return Ok(());
    }

    let ifd0 = read_tiff_ifd(reader, ifd0_offset, le, file_len)?;
    let exif_offset = find_entry(&ifd0, 0x8769)
        .and_then(|entry| entry.inline_u32(le))
        .map(u64::from)
        .filter(|offset| *offset >= 8 && *offset < file_len);
    let gps_offset = find_entry(&ifd0, 0x8825)
        .and_then(|entry| entry.inline_u32(le))
        .map(u64::from)
        .filter(|offset| *offset >= 8 && *offset < file_len);
    let exif_entries = match exif_offset {
        Some(offset) => read_tiff_ifd(reader, offset, le, file_len)?,
        None => Vec::new(),
    };
    let gps_entries = match gps_offset {
        Some(offset) => read_tiff_ifd(reader, offset, le, file_len)?,
        None => Vec::new(),
    };

    if opts.xmp {
        if let Some(entry) = find_entry(&ifd0, 700) {
            if let Some((data, _)) =
                read_tiff_entry_data(reader, entry, le, file_len, MAX_XMP_BYTES)?
            {
                out.xmp = Some(trim_trailing_nuls(data));
            }
        }
    }
    if opts.iptc {
        if let Some(entry) = find_entry(&ifd0, 33723) {
            if let Some((data, _)) =
                read_tiff_entry_data(reader, entry, le, file_len, MAX_IPTC_BYTES)?
            {
                out.iptc = Some(data);
            }
        }
        if out.iptc.is_none() {
            if let Some(entry) = find_entry(&ifd0, 34377) {
                if let Some((data, _)) =
                    read_tiff_entry_data(reader, entry, le, file_len, MAX_IPTC_BYTES)?
                {
                    out.iptc = extract_photoshop_iptc(&data);
                }
            }
        }
    }
    if opts.icc {
        if let Some(entry) = find_entry(&ifd0, 34675) {
            if let Some((data, _)) =
                read_tiff_entry_data(reader, entry, le, file_len, MAX_ICC_BYTES)?
            {
                out.icc = Some(data);
            }
        }
    }
    if opts.makernotes {
        let entry = find_entry(&exif_entries, 0x927C).or_else(|| find_entry(&ifd0, 0x927C));
        if let Some(entry) = entry {
            if let Some((bytes, offset)) =
                read_tiff_entry_data(reader, entry, le, file_len, MAX_MAKERNOTE_BYTES)?
            {
                out.makernote = Some(MakerNoteBlob {
                    bytes,
                    tiff_offset: offset,
                    little_endian: le,
                });
            }
        }
    }

    if opts.exif {
        let ifd0_kept: Vec<&TiffEntry> = ifd0
            .iter()
            .filter(|entry| KEEP_IFD0_TAGS.contains(&entry.tag))
            .collect();
        let loaded0 = load_entries(reader, &ifd0_kept, le, file_len, MAX_EXIF_BYTES)?;
        let exif_kept: Vec<&TiffEntry> = exif_entries
            .iter()
            .filter(|entry| entry.tag != 0xA005)
            .collect();
        let loaded_exif = load_entries(reader, &exif_kept, le, file_len, MAX_EXIF_BYTES)?;
        let gps_kept: Vec<&TiffEntry> = gps_entries.iter().collect();
        let loaded_gps = load_entries(reader, &gps_kept, le, file_len, 1024 * 1024)?;
        out.exif = Some(serialize_tiff(le, &loaded0, &loaded_exif, &loaded_gps));
    }
    Ok(())
}

pub(super) struct LoadedEntry {
    pub(super) tag: u16,
    pub(super) field_type: u16,
    pub(super) count: u32,
    pub(super) data: Vec<u8>,
}

fn load_entries<R: Read + Seek>(
    reader: &mut R,
    entries: &[&TiffEntry],
    le: bool,
    file_len: u64,
    total_cap: usize,
) -> io::Result<Vec<LoadedEntry>> {
    let mut out = Vec::new();
    let mut total = 0usize;
    for entry in entries {
        let Some((data, _)) =
            read_tiff_entry_data(reader, entry, le, file_len, total_cap.saturating_sub(total))?
        else {
            continue;
        };
        if total + data.len() > total_cap {
            continue;
        }
        total += data.len();
        out.push(LoadedEntry {
            tag: entry.tag,
            field_type: entry.field_type,
            count: entry.count,
            data,
        });
    }
    Ok(out)
}

/// Writes a minimal, self-contained TIFF with IFD0 + ExifIFD + GPS IFD.
///
/// Out-of-line payloads are copied verbatim, not relocated, so offsets embedded inside a
/// MakerNote (`0x927C`) no longer resolve; maker-note parsing must use the original
/// [`MakerNoteBlob`]. Entries keep their input order and the `0x8769`/`0x8825` pointers are
/// appended last, so the IFD is not tag-sorted (in-repo parsers do not require that).
pub(super) fn serialize_tiff(
    le: bool,
    ifd0: &[LoadedEntry],
    exif: &[LoadedEntry],
    gps: &[LoadedEntry],
) -> Vec<u8> {
    let has_exif = !exif.is_empty();
    let has_gps = !gps.is_empty();
    let ifd0_count = ifd0.len() + usize::from(has_exif) + usize::from(has_gps);
    let ifd0_size = 2 + ifd0_count * 12 + 4;
    let exif_size = if has_exif { 2 + exif.len() * 12 + 4 } else { 0 };
    let gps_size = if has_gps { 2 + gps.len() * 12 + 4 } else { 0 };

    let ifd0_offset = 8usize;
    let exif_offset = ifd0_offset + ifd0_size;
    let gps_offset = exif_offset + exif_size;
    let mut data_offset = gps_offset + gps_size;

    let sections: [&[LoadedEntry]; 3] = [ifd0, exif, gps];
    let mut entry_offsets: Vec<Vec<u32>> = Vec::with_capacity(3);
    for section in sections {
        let mut offsets = Vec::with_capacity(section.len());
        for entry in section {
            if entry.data.len() <= 4 {
                offsets.push(0);
            } else {
                offsets.push(data_offset as u32);
                data_offset += entry.data.len();
                if data_offset % 2 == 1 {
                    data_offset += 1;
                }
            }
        }
        entry_offsets.push(offsets);
    }

    let mut out = vec![0u8; data_offset];
    out[0..2].copy_from_slice(if le { b"II" } else { b"MM" });
    put_u16(&mut out[2..4], 42, le);
    put_u32(&mut out[4..8], ifd0_offset as u32, le);

    let section_offsets = [ifd0_offset, exif_offset, gps_offset];
    let counts = [ifd0_count, exif.len(), gps.len()];
    let mut data_cursor = gps_offset + gps_size;
    for (section_index, section) in sections.iter().enumerate() {
        let base = section_offsets[section_index];
        if section_index > 0 && section.is_empty() {
            continue;
        }
        let mut position = base;
        put_u16(
            &mut out[position..position + 2],
            counts[section_index] as u16,
            le,
        );
        position += 2;
        for (entry_index, entry) in section.iter().enumerate() {
            let value_offset = entry_offsets[section_index][entry_index];
            write_entry(&mut out, &mut position, le, entry, value_offset);
            if value_offset != 0 {
                let start = data_cursor;
                out[start..start + entry.data.len()].copy_from_slice(&entry.data);
                data_cursor += entry.data.len();
                if data_cursor % 2 == 1 {
                    data_cursor += 1;
                }
            }
        }
        if section_index == 0 {
            if has_exif {
                write_pointer(&mut out, &mut position, le, 0x8769, exif_offset as u32);
            }
            if has_gps {
                write_pointer(&mut out, &mut position, le, 0x8825, gps_offset as u32);
            }
        }
        put_u32(&mut out[position..position + 4], 0, le);
    }
    out
}

fn write_entry(
    out: &mut [u8],
    position: &mut usize,
    le: bool,
    entry: &LoadedEntry,
    value_offset: u32,
) {
    put_u16(&mut out[*position..*position + 2], entry.tag, le);
    put_u16(&mut out[*position + 2..*position + 4], entry.field_type, le);
    put_u32(&mut out[*position + 4..*position + 8], entry.count, le);
    if value_offset == 0 {
        let mut inline = [0u8; 4];
        inline[..entry.data.len()].copy_from_slice(&entry.data);
        out[*position + 8..*position + 12].copy_from_slice(&inline);
    } else {
        put_u32(&mut out[*position + 8..*position + 12], value_offset, le);
    }
    *position += 12;
}

fn write_pointer(out: &mut [u8], position: &mut usize, le: bool, tag: u16, offset: u32) {
    put_u16(&mut out[*position..*position + 2], tag, le);
    put_u16(&mut out[*position + 2..*position + 4], 4, le);
    put_u32(&mut out[*position + 4..*position + 8], 1, le);
    put_u32(&mut out[*position + 8..*position + 12], offset, le);
    *position += 12;
}

// ---------------------------------------------------------------------------
// ISOBMFF (Canon CR3, HEIC, AVIF, ...)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CanonBoxes {
    cmt1: Option<Vec<u8>>,
    cmt2: Option<Vec<u8>>,
    cmt3: Option<Vec<u8>>,
    cmt4: Option<Vec<u8>>,
}

fn extract_isobmff<R: Read + Seek>(
    reader: &mut R,
    opts: &MetadataOptions,
    file_len: u64,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    let mut canon = CanonBoxes::default();
    let mut boxes = 0usize;
    walk_iso_boxes(reader, 0, file_len, 0, opts, out, &mut canon, &mut boxes)?;
    if opts.exif || opts.makernotes {
        process_canon_boxes(reader, opts, &canon, out)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk_iso_boxes<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    depth: usize,
    opts: &MetadataOptions,
    out: &mut RawMetadataChunks,
    canon: &mut CanonBoxes,
    box_count: &mut usize,
) -> io::Result<()> {
    if depth > MAX_ISO_DEPTH {
        return Ok(());
    }
    let mut pos = start;
    while pos + 8 <= end && *box_count < MAX_ISO_BOXES {
        *box_count += 1;
        reader.seek(SeekFrom::Start(pos))?;
        let header = read_array::<8, _>(reader)?;
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let ty = [header[4], header[5], header[6], header[7]];
        let (size, header_len) = match size32 {
            0 => (end - pos, 8u64),
            1 => {
                let ext = read_array::<8, _>(reader)?;
                (u64::from_be_bytes(ext), 16u64)
            }
            n if n < 8 => break,
            n => (u64::from(n), 8u64),
        };
        if size < header_len || pos.saturating_add(size) > end {
            break;
        }
        let content_start = pos + header_len;
        let content_end = pos + size;
        match &ty {
            b"moov" | b"iprp" | b"ipco" | b"trak" => walk_iso_boxes(
                reader,
                content_start,
                content_end,
                depth + 1,
                opts,
                out,
                canon,
                box_count,
            )?,
            b"meta" if content_end >= content_start + 4 => walk_iso_boxes(
                reader,
                content_start + 4,
                content_end,
                depth + 1,
                opts,
                out,
                canon,
                box_count,
            )?,
            b"uuid" if content_end >= content_start + 16 => {
                reader.seek(SeekFrom::Start(content_start))?;
                let mut uuid = [0u8; 16];
                reader.read_exact(&mut uuid)?;
                let data_start = content_start + 16;
                if uuid == CANON_UUID {
                    walk_iso_boxes(
                        reader,
                        data_start,
                        content_end,
                        depth + 1,
                        opts,
                        out,
                        canon,
                        box_count,
                    )?;
                } else if uuid == XMP_UUID && opts.xmp {
                    if let Some(data) = read_range(reader, data_start, content_end, MAX_XMP_BYTES)?
                    {
                        out.xmp = Some(trim_trailing_nuls(data));
                    }
                }
            }
            b"colr" if opts.icc && content_end >= content_start + 4 => {
                reader.seek(SeekFrom::Start(content_start))?;
                let color_type = read_array::<4, _>(reader)?;
                if &color_type == b"prof" || &color_type == b"rICC" {
                    if let Some(data) =
                        read_range(reader, content_start + 4, content_end, MAX_ICC_BYTES)?
                    {
                        out.icc = Some(data);
                    }
                }
            }
            b"jumb" if opts.c2pa => {
                if let Some(data) = read_range(reader, content_start, content_end, MAX_C2PA_BYTES)?
                {
                    out.c2pa = Some(data);
                }
            }
            b"CMT1" => canon.cmt1 = read_range(reader, content_start, content_end, MAX_EXIF_BYTES)?,
            b"CMT2" => canon.cmt2 = read_range(reader, content_start, content_end, MAX_EXIF_BYTES)?,
            b"CMT3" => {
                canon.cmt3 = read_range(reader, content_start, content_end, MAX_MAKERNOTE_BYTES)?
            }
            b"CMT4" => canon.cmt4 = read_range(reader, content_start, content_end, MAX_EXIF_BYTES)?,
            _ => {}
        }
        pos = content_end;
    }
    Ok(())
}

#[derive(Clone)]
struct SliceEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    value: [u8; 4],
}

impl SliceEntry {
    fn type_size(&self) -> Option<usize> {
        match self.field_type {
            1 | 2 | 6 | 7 => Some(1),
            3 | 8 => Some(2),
            4 | 9 | 11 | 13 => Some(4),
            5 | 10 | 12 => Some(8),
            _ => None,
        }
    }

    fn data_size(&self) -> Option<usize> {
        self.type_size()?.checked_mul(self.count as usize)
    }

    fn inline_u32(&self, le: bool) -> Option<u32> {
        u32_at(&self.value, 0, le)
    }
}

fn detect_ifd_endian(data: &[u8]) -> Option<bool> {
    for le in [true, false] {
        if let Some(count) = u16_at(data, 0, le) {
            let count = count as usize;
            if count > 0 && count <= MAX_IFD_ENTRIES && 2 + count * 12 <= data.len() {
                return Some(le);
            }
        }
    }
    None
}

fn parse_ifd_slice(data: &[u8], le: bool) -> Option<Vec<SliceEntry>> {
    let count = u16_at(data, 0, le)? as usize;
    if count == 0 || count > MAX_IFD_ENTRIES || 2 + count * 12 > data.len() {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let position = 2 + i * 12;
        entries.push(SliceEntry {
            tag: u16_at(data, position, le)?,
            field_type: u16_at(data, position + 2, le)?,
            count: u32_at(data, position + 4, le)?,
            value: data.get(position + 8..position + 12)?.try_into().ok()?,
        });
    }
    Some(entries)
}

fn slice_entries_to_loaded(data: &[u8], entries: &[SliceEntry], le: bool) -> Vec<LoadedEntry> {
    let mut out = Vec::new();
    for entry in entries {
        let Some(size) = entry.data_size() else {
            continue;
        };
        let payload = if size <= 4 {
            entry.value[..size].to_vec()
        } else {
            let Some(offset) = entry.inline_u32(le).map(|v| v as usize) else {
                continue;
            };
            match data.get(offset..offset.saturating_add(size)) {
                Some(slice) => slice.to_vec(),
                None => continue,
            }
        };
        out.push(LoadedEntry {
            tag: entry.tag,
            field_type: entry.field_type,
            count: entry.count,
            data: payload,
        });
    }
    out
}

fn process_canon_boxes<R: Read + Seek>(
    _reader: &mut R,
    opts: &MetadataOptions,
    canon: &CanonBoxes,
    out: &mut RawMetadataChunks,
) -> io::Result<()> {
    let mut endian = true;
    let mut ifd0 = Vec::new();
    let mut exif = Vec::new();
    let mut gps = Vec::new();
    if let Some(data) = &canon.cmt1 {
        if let Some(le) = detect_ifd_endian(data) {
            endian = le;
            if let Some(entries) = parse_ifd_slice(data, le) {
                ifd0 = slice_entries_to_loaded(data, &entries, le);
            }
        }
    }
    if let Some(data) = &canon.cmt2 {
        if let Some(entries) = parse_ifd_slice(data, endian) {
            exif = slice_entries_to_loaded(data, &entries, endian);
        }
    }
    if let Some(data) = &canon.cmt4 {
        if let Some(entries) = parse_ifd_slice(data, endian) {
            gps = slice_entries_to_loaded(data, &entries, endian);
        }
    }
    let makernote = canon.cmt3.as_ref().and_then(|data| {
        detect_ifd_endian(data).map(|le| MakerNoteBlob {
            bytes: data.clone(),
            tiff_offset: 0,
            little_endian: le,
        })
    });
    if opts.makernotes {
        out.makernote = makernote;
    }
    if opts.exif {
        let mut exif_with_maker = exif;
        if let Some(data) = &canon.cmt3 {
            exif_with_maker.push(LoadedEntry {
                tag: 0x927C,
                field_type: 7,
                count: data.len() as u32,
                data: data.clone(),
            });
        }
        out.exif = Some(serialize_tiff(endian, &ifd0, &exif_with_maker, &gps));
    }
    Ok(())
}
