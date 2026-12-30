//! Multi-standard metadata fixtures (EXIF + IPTC + XMP + C2PA + ICC + MakerNotes in one
//! image) and the option-matrix audits built on them.
//!
//! Embedded chunks per container: JPEG carries all six standards; PNG/WebP carry EXIF (incl.
//! MakerNotes), XMP, ICC and C2PA, but no IPTC chunk - their `iptc` summary appears only via
//! XMP IPTC-Core when both `iptc` and `xmp` are enabled; TIFF carries EXIF, IPTC, XMP, ICC and
//! MakerNotes, with no C2PA tag. Builders are `pub(crate)` so the decode-side audits in
//! `image_loader` (and the app tests) use the exact same bytes.

use super::extract::{serialize_tiff, LoadedEntry};
use super::*;

// ---------------------------------------------------------------------------
// TIFF entry helpers
// ---------------------------------------------------------------------------

fn loaded(tag: u16, field_type: u16, count: u32, data: Vec<u8>) -> LoadedEntry {
    LoadedEntry {
        tag,
        field_type,
        count,
        data,
    }
}

fn short_entry(tag: u16, value: u16) -> LoadedEntry {
    loaded(tag, 3, 1, value.to_le_bytes().to_vec())
}

fn ascii_entry(tag: u16, text: &str) -> LoadedEntry {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    let count = data.len() as u32;
    loaded(tag, 2, count, data)
}

fn rational_entry(tag: u16, numerator: u32, denominator: u32) -> LoadedEntry {
    let mut data = numerator.to_le_bytes().to_vec();
    data.extend(denominator.to_le_bytes());
    loaded(tag, 5, 1, data)
}

fn undefined_entry(tag: u16, data: Vec<u8>) -> LoadedEntry {
    let count = data.len() as u32;
    loaded(tag, 7, count, data)
}

// ---------------------------------------------------------------------------
// MakerNotes
// ---------------------------------------------------------------------------

/// Little-endian IFD blob: `[count][12-byte entries][u32 next=0][data area]`. Entries with
/// >4-byte payloads store offsets relative to the IFD start; note `resolve_entry_data`
/// interprets offsets as blob-relative, so once this IFD follows an 8-byte vendor header
/// (Nikon fixture) only inline values resolve as intended - the out-of-line "ISO 4\0" bytes
/// are never asserted.
fn ifd_le(entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
    let count = entries.len() as u16;
    let ifd_size = 2 + entries.len() * 12 + 4;
    let mut data_area: Vec<u8> = Vec::new();
    let mut out = count.to_le_bytes().to_vec();
    for (tag, field_type, value_count, data) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(field_type.to_le_bytes());
        out.extend(value_count.to_le_bytes());
        if data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..data.len()].copy_from_slice(data);
            out.extend(inline);
        } else {
            out.extend(((ifd_size + data_area.len()) as u32).to_le_bytes());
            data_area.extend_from_slice(data);
        }
    }
    out.extend(0u32.to_le_bytes());
    out.extend(data_area);
    out
}

/// A Nikon-signature maker note: vendor header, then one IFD with Orientation and ISO.
pub(crate) fn nikon_maker_note() -> Vec<u8> {
    let mut out = b"Nikon\0".to_vec();
    out.extend([0u8, 0u8]); // pad the signature to the IFD start at offset 8
    out.extend(ifd_le(&[
        (0x0112, 3, 1, 6u16.to_le_bytes().to_vec()),
        (0x0002, 2, 6, b"ISO 4\0".to_vec()),
    ]));
    out
}

/// A maker note whose IFD points at itself, so a naive walker loops forever.
pub(crate) fn cyclic_maker_note() -> Vec<u8> {
    let mut out = b"Nikon\0".to_vec();
    out.extend([0u8, 0u8]);
    // One entry: ExifIFD pointer (0x8769) back to this same IFD (offset 8).
    out.extend(1u16.to_le_bytes());
    out.extend(0x8769u16.to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend(8u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out
}

// ---------------------------------------------------------------------------
// EXIF / XMP / IPTC / C2PA payloads
// ---------------------------------------------------------------------------

pub(crate) fn multi_exif_tiff() -> Vec<u8> {
    serialize_tiff(
        true,
        &[
            short_entry(0x0112, 6),
            ascii_entry(0x010F, "MultiMake"),
            ascii_entry(0x0110, "MultiModel"),
            ascii_entry(0x0131, "MultiSoftware"),
        ],
        &[
            rational_entry(0x829A, 1, 250),
            rational_entry(0x829D, 28, 10),
            short_entry(0x8827, 400),
            undefined_entry(0x927C, nikon_maker_note()),
        ],
        &[],
    )
}

pub(crate) fn multi_exif_tiff_with(orientation: u16, makernote: Vec<u8>) -> Vec<u8> {
    serialize_tiff(
        true,
        &[
            short_entry(0x0112, orientation),
            ascii_entry(0x010F, "MultiMake"),
        ],
        &[undefined_entry(0x927C, makernote)],
        &[],
    )
}

/// RDF/XML packet with each prop as an attribute on `rdf:Description`; values are
/// interpolated without XML escaping, so fixture values must stay free of `"`, `&` and `<`.
pub(crate) fn xmp_packet(props: &[(&str, &str)]) -> Vec<u8> {
    let mut text = String::from(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\"",
    );
    for (key, value) in props {
        text.push_str(&format!(" {key}=\"{value}\""));
    }
    text.push_str("/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>");
    text.into_bytes()
}

/// The XMP every multi-standard fixture carries: `tiff:Orientation` 8 (overrides EXIF 6 only
/// when `xmp && xmp_orientation`), a `crs:*` crop (left 0.2, top 0.1, right 0.8, bottom 0.9)
/// and tonal block (`Exposure2012` 0.5, `Saturation` 20) exposed only when `xmp_adjustments`,
/// rating 4, label Blue, `dc:title`, `dc:subject` (a keyword) and `photoshop:Headline` (feeds
/// XMP IPTC Core).
pub(crate) fn multi_xmp() -> Vec<u8> {
    xmp_packet(&[
        ("tiff:Orientation", "8"),
        ("crs:HasCrop", "True"),
        ("crs:CropTop", "0.1"),
        ("crs:CropLeft", "0.2"),
        ("crs:CropBottom", "0.9"),
        ("crs:CropRight", "0.8"),
        ("crs:Exposure2012", "0.5"),
        ("crs:Saturation", "20"),
        ("xmp:Rating", "4"),
        ("xmp:Label", "Blue"),
        ("dc:title", "Multi Title"),
        ("dc:subject", "multi-keyword"),
        ("photoshop:Headline", "XMP Headline"),
    ])
}

/// UTF-8-declared IIM stream (`1:90 = "ESC % G"`) with nine record-2 datasets: headline,
/// caption, keyword, creator, copyright, credit, city, country and date created.
pub(crate) fn multi_iim() -> Vec<u8> {
    let mut out = vec![0x1C, 1, 90, 0, 7];
    out.extend(b"ESC % G");
    let datasets: [(u8, u8, &[u8]); 9] = [
        (2, 105, b"Multi Headline"),
        (2, 120, b"Multi caption"),
        (2, 25, b"multi-keyword"),
        (2, 80, b"Multi Creator"),
        (2, 116, b"(c) Multi"),
        (2, 110, b"Multi Credit"),
        (2, 90, b"Multi City"),
        (2, 101, b"Multi Country"),
        (2, 55, b"20240202"),
    ];
    for (record, dataset, value) in datasets {
        out.extend([0x1C, record, dataset]);
        out.extend((value.len() as u16).to_be_bytes());
        out.extend(value);
    }
    out
}

/// Display P3 (RGB) profile encoded by moxcms; the ICC every container fixture embeds.
pub(crate) fn multi_icc() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3()
        .encode()
        .expect("encode Display P3 profile")
}

// ISO BMFF box: u32 BE size (including the 8-byte header) + 4-byte type + payload.
fn data_box(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = ((8 + data.len()) as u32).to_be_bytes().to_vec();
    out.extend(ty);
    out.extend(data);
    out
}

// JUMBF description: 16-byte UUID, toggle byte 0x03 (requestable + label present), then the
// NUL-terminated label.
fn jumd_box(label: &str) -> Vec<u8> {
    let mut content = vec![0x11u8; 16]; // UUID
    content.push(0x03); // requestable + has label
    content.extend(label.as_bytes());
    content.push(0);
    data_box(b"jumd", &content)
}

// JUMBF superbox: jumd description followed by the child boxes.
fn jumb_box(label: &str, children: Vec<Vec<u8>>) -> Vec<u8> {
    let mut content = jumd_box(label);
    for child in children {
        content.extend(child);
    }
    data_box(b"jumb", &content)
}

fn cbor_bytes(value: &ciborium::value::Value) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::ser::into_writer(value, &mut out).expect("encode CBOR");
    out
}

/// C2PA JUMBF with one `urn:uuid:` manifest: `c2pa.claim` (`claim_generator` "MultiCam 2.0",
/// `dc:title` "Multi Manifest"), `c2pa.actions` (`c2pa.created` + trainedAlgorithmicMedia),
/// `c2pa.signature` and `c2pa.hash.data`. Shared by every container fixture.
pub(crate) fn multi_c2pa_jumbf() -> Vec<u8> {
    use ciborium::value::Value as Cbor;
    let claim = Cbor::Map(vec![
        (
            Cbor::Text("claim_generator".to_string()),
            Cbor::Text("MultiCam 2.0".to_string()),
        ),
        (
            Cbor::Text("dc:title".to_string()),
            Cbor::Text("Multi Manifest".to_string()),
        ),
    ]);
    let actions = Cbor::Map(vec![(
        Cbor::Text("actions".to_string()),
        Cbor::Array(vec![Cbor::Map(vec![
            (
                Cbor::Text("action".to_string()),
                Cbor::Text("c2pa.created".to_string()),
            ),
            (
                Cbor::Text("digitalSourceType".to_string()),
                Cbor::Text(
                    "http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia"
                        .to_string(),
                ),
            ),
        ])]),
    )]);
    jumb_box(
        "c2pa",
        vec![jumb_box(
            "urn:uuid:11111111-2222-3333-4444-555555555555",
            vec![
                jumb_box("c2pa.claim", vec![data_box(b"cbor", &cbor_bytes(&claim))]),
                jumb_box(
                    "c2pa.actions",
                    vec![data_box(b"cbor", &cbor_bytes(&actions))],
                ),
                jumb_box("c2pa.signature", vec![data_box(b"sig ", b"fakesig")]),
                jumb_box(
                    "c2pa.hash.data",
                    vec![data_box(b"cbor", &cbor_bytes(&Cbor::Map(vec![])))],
                ),
            ],
        )],
    )
}

// ---------------------------------------------------------------------------
// Container builders
// ---------------------------------------------------------------------------

fn encode_jpeg(width: u32, height: u32) -> Vec<u8> {
    use zune_core::colorspace::ColorSpace;
    use zune_image::codecs::jpeg::JpegEncoder;
    use zune_image::image::Image as ZuneImage;
    use zune_image::traits::EncoderTrait;

    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            rgb.extend([((x * 4) % 256) as u8, ((y * 4) % 256) as u8, 96]);
        }
    }
    let img = ZuneImage::from_u8(&rgb, width as usize, height as usize, ColorSpace::RGB);
    let mut out = Vec::new();
    JpegEncoder::new()
        .encode(&img, &mut out)
        .expect("encode synthetic JPEG");
    out
}

// JPEG marker segment: FF + marker, u16 BE length (includes the 2 length bytes), payload.
fn app_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend(((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

// APP1 with the `Exif\0\0` magic followed by the TIFF stream the extractor stores.
fn exif_segment(tiff: &[u8]) -> Vec<u8> {
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(tiff);
    app_segment(0xE1, &payload)
}

// APP1 with the XMP namespace NUL terminator, matching `extract`'s prefix strip.
fn xmp_segment(xmp: &[u8]) -> Vec<u8> {
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(xmp);
    app_segment(0xE1, &payload)
}

// APP13 Photoshop 3.0 resource: "8BIM", resource id 0x0404 (IPTC-NAA), empty Pascal name
// padded to even ([0, 0]), u32 BE size, IIM bytes padded to even.
fn iptc_segment(iim: &[u8]) -> Vec<u8> {
    let mut payload = b"Photoshop 3.0\0".to_vec();
    payload.extend_from_slice(b"8BIM");
    payload.extend(0x0404u16.to_be_bytes());
    payload.extend([0u8, 0]);
    payload.extend((iim.len() as u32).to_be_bytes());
    payload.extend_from_slice(iim);
    if iim.len() % 2 == 1 {
        payload.push(0);
    }
    app_segment(0xED, &payload)
}

// APP2 ICC chunk: "ICC_PROFILE\0", sequence 1, total 1, raw profile bytes.
fn icc_segment(icc: &[u8]) -> Vec<u8> {
    let mut payload = b"ICC_PROFILE\0".to_vec();
    payload.extend([1u8, 1u8]);
    payload.extend_from_slice(icc);
    app_segment(0xE2, &payload)
}

// Single-fragment APP11 JUMBF segment.
fn c2pa_segment(jumbf: &[u8]) -> Vec<u8> {
    c2pa_fragment(1, jumbf)
}

// APP11 JUMBF fragment: "JP", box instance 0x0211, u32 BE sequence, payload; `assemble_jumbf`
// sorts fragments by (instance, sequence).
fn c2pa_fragment(sequence: u32, data: &[u8]) -> Vec<u8> {
    let mut payload = b"JP".to_vec();
    payload.extend(0x0211u16.to_be_bytes()); // box instance
    payload.extend(sequence.to_be_bytes());
    payload.extend_from_slice(data);
    app_segment(0xEB, &payload)
}

// Splices segments directly after the encoder's SOI marker (FF D8).
fn jpeg_with(width: u32, height: u32, segments: &[Vec<u8>]) -> Vec<u8> {
    let jpeg = encode_jpeg(width, height);
    let mut out = jpeg[..2].to_vec();
    for segment in segments {
        out.extend_from_slice(segment);
    }
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// A minimal valid JPEG carrying only `icc`, for auditing a real ICC profile file.
pub(crate) fn jpeg_with_icc(icc: &[u8]) -> Vec<u8> {
    jpeg_with(16, 16, &[icc_segment(icc)])
}

/// One JPEG carrying EXIF (Orientation 6 + MakerNotes), IPTC, XMP (Orientation 8 + crop +
/// tonal), C2PA and an ICC profile at the same time.
pub(crate) fn multi_jpeg() -> Vec<u8> {
    jpeg_with(
        96,
        64,
        &[
            exif_segment(&multi_exif_tiff()),
            xmp_segment(&multi_xmp()),
            iptc_segment(&multi_iim()),
            icc_segment(&multi_icc()),
            c2pa_segment(&multi_c2pa_jumbf()),
        ],
    )
}

/// EXIF plus the C2PA JUMBF split over two APP11 fragments stored out of order (sequence 2
/// before 1), proving the extractor reassembles by sequence.
pub(crate) fn multi_jpeg_with_split_c2pa() -> Vec<u8> {
    let jumbf = multi_c2pa_jumbf();
    let split = jumbf.len() / 2;
    jpeg_with(
        96,
        64,
        &[
            exif_segment(&multi_exif_tiff()),
            c2pa_fragment(2, &jumbf[split..]),
            c2pa_fragment(1, &jumbf[..split]),
        ],
    )
}

/// A 480x64 JPEG whose Orientation (EXIF 6, or XMP 8 when enabled) makes it a 64x480 tall
/// page for vertical tiling.
pub(crate) fn multi_wide_jpeg() -> Vec<u8> {
    jpeg_with(
        480,
        64,
        &[
            exif_segment(&multi_exif_tiff()),
            xmp_segment(&multi_xmp()),
            iptc_segment(&multi_iim()),
            icc_segment(&multi_icc()),
            c2pa_segment(&multi_c2pa_jumbf()),
        ],
    )
}

/// Valid pixels plus corrupt metadata for every standard: garbage ICC, truncated C2PA,
/// broken XML XMP, a cyclic maker note and IPTC lengths past the payload.
pub(crate) fn corrupt_multi_jpeg() -> Vec<u8> {
    let mut bad_iim = vec![0x1C, 2, 120, 0xFF, 0xFF];
    bad_iim.extend(b"short");
    let mut truncated_c2pa = multi_c2pa_jumbf();
    truncated_c2pa.truncate(40);
    jpeg_with(
        96,
        64,
        &[
            exif_segment(&multi_exif_tiff_with(6, cyclic_maker_note())),
            xmp_segment(b"<x:xmpmeta><rdf:RDF><rdf:Description tiff:Orientation=\"6\""),
            iptc_segment(&bad_iim),
            icc_segment(&[0xAB; 300]),
            c2pa_segment(&truncated_c2pa),
        ],
    )
}

/// Valid pixels and metadata, except the XMP crop/tonal values are NaN/infinite/out of
/// bounds. `f32_prop` drops the non-finite ones; finite out-of-range values are kept and the
/// appliers must clamp or ignore them.
pub(crate) fn hostile_xmp_jpeg() -> Vec<u8> {
    let xmp = xmp_packet(&[
        ("tiff:Orientation", "6"),
        ("crs:HasCrop", "True"),
        ("crs:CropTop", "NaN"),
        ("crs:CropLeft", "-100"),
        ("crs:CropBottom", "1e30"),
        ("crs:CropRight", "inf"),
        ("crs:CropAngle", "NaN"),
        ("crs:Exposure2012", "NaN"),
        ("crs:Contrast2012", "inf"),
        ("crs:Saturation", "-1e30"),
    ]);
    jpeg_with(
        96,
        64,
        &[
            exif_segment(&multi_exif_tiff()),
            xmp_segment(&xmp),
            icc_segment(&multi_icc()),
        ],
    )
}

// PNG chunk: u32 BE data length, 4CC type, data, 4-byte CRC (written as zeros).
fn png_chunk(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend(ty);
    out.extend(data);
    out.extend([0u8; 4]); // CRC: the extractor does not validate it
    out
}

fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("zlib write");
    encoder.finish().expect("zlib finish")
}

fn encode_png(width: u32, height: u32) -> Vec<u8> {
    use zune_core::colorspace::ColorSpace;
    use zune_image::codecs::png::PngEncoder;
    use zune_image::image::Image as ZuneImage;
    use zune_image::traits::EncoderTrait;

    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            rgba.extend([((x * 5) % 256) as u8, ((y * 5) % 256) as u8, 128, 255]);
        }
    }
    let img = ZuneImage::from_u8(&rgba, width as usize, height as usize, ColorSpace::RGBA);
    let mut out = Vec::new();
    PngEncoder::new()
        .encode(&img, &mut out)
        .expect("encode synthetic PNG");
    out
}

fn insert_png_chunks(png: &[u8], chunks: &[Vec<u8>]) -> Vec<u8> {
    // 33 = 8-byte PNG signature + IHDR chunk (4 len + 4 type + 13 data + 4 CRC).
    let mut out = png[..33].to_vec();
    for chunk in chunks {
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&png[33..]);
    out
}

/// PNG with EXIF (incl. MakerNotes), XMP, ICC and C2PA; no IPTC chunk (an `iptc` summary can
/// still appear from XMP IPTC-Core when both toggles are on).
pub(crate) fn multi_png() -> Vec<u8> {
    let mut iccp = b"sRGB\0".to_vec();
    iccp.push(0);
    iccp.extend(zlib(&multi_icc()));
    let mut itxt = b"XML:com.adobe.xmp\0".to_vec();
    itxt.extend([0u8, 0u8, 0u8, 0u8]);
    itxt.extend(multi_xmp());
    insert_png_chunks(
        &encode_png(64, 48),
        &[
            png_chunk(b"eXIf", &multi_exif_tiff()),
            png_chunk(b"iCCP", &iccp),
            png_chunk(b"iTXt", &itxt),
            png_chunk(b"caBX", &multi_c2pa_jumbf()),
        ],
    )
}

// RIFF chunk: 4CC + u32 LE size + data + pad byte when the data length is odd.
fn riff_chunk(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = ty.to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn encode_webp(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            rgba.extend([((x * 5) % 256) as u8, ((y * 5) % 256) as u8, 64, 255]);
        }
    }
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .encode(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .expect("encode synthetic WebP");
    out
}

fn insert_webp_chunks(webp: &[u8], chunks: &[Vec<u8>]) -> Vec<u8> {
    // RIFF header is 12 bytes ("RIFF" + u32 LE size covering payload + "WEBP"); metadata
    // chunks are inserted right after it, before the existing image chunk(s).
    let body: Vec<u8> = chunks.concat();
    let existing = &webp[12..];
    let mut payload = body;
    payload.extend_from_slice(existing);
    let mut out = b"RIFF".to_vec();
    out.extend(((payload.len() + 4) as u32).to_le_bytes());
    out.extend(b"WEBP");
    out.extend(payload);
    out
}

/// WebP with EXIF (incl. MakerNotes), XMP, ICC and C2PA; no IPTC chunk (an `iptc` summary
/// can still appear from XMP IPTC-Core when both toggles are on).
pub(crate) fn multi_webp() -> Vec<u8> {
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend(multi_exif_tiff());
    // A metadata-bearing WebP is an extended file: VP8X declares the canvas size and which
    // metadata chunks follow, exactly like a real encoder writes it.
    let mut vp8x = vec![0x20 | 0x08 | 0x04, 0, 0, 0];
    vp8x.extend((64u32 - 1).to_le_bytes()[..3].to_vec());
    vp8x.extend((48u32 - 1).to_le_bytes()[..3].to_vec());
    insert_webp_chunks(
        &encode_webp(64, 48),
        &[
            riff_chunk(b"VP8X", &vp8x),
            riff_chunk(b"ICCP", &multi_icc()),
            riff_chunk(b"EXIF", &exif),
            riff_chunk(b"XMP ", &multi_xmp()),
            riff_chunk(b"C2PA", &multi_c2pa_jumbf()),
        ],
    )
}

/// Little-endian TIFF carrying EXIF/IFD0 (64x48, Orientation 8), XMP (700), IPTC (33723),
/// ICC (34675) and MakerNotes (ExifIFD 0x927C). C2PA has no TIFF tag.
pub(crate) fn multi_tiff() -> Vec<u8> {
    serialize_tiff(
        true,
        &[
            loaded(256, 4, 1, 64u32.to_le_bytes().to_vec()),
            loaded(257, 4, 1, 48u32.to_le_bytes().to_vec()),
            short_entry(274, 8),
            loaded(700, 1, multi_xmp().len() as u32, multi_xmp()),
            loaded(33723, 7, multi_iim().len() as u32, multi_iim()),
            loaded(34675, 7, multi_icc().len() as u32, multi_icc()),
        ],
        &[undefined_entry(0x927C, nikon_maker_note())],
        &[],
    )
}

// ---------------------------------------------------------------------------
// Option matrix
// ---------------------------------------------------------------------------

/// All 256 combinations of the eight metadata booleans; bit order is exif, iptc, xmp,
/// xmp_orientation, xmp_adjustments, c2pa, icc, makernotes (same order as `options_mask`).
/// Update this if `MetadataOptions` gains or reorders a field.
pub(crate) fn all_option_combinations() -> Vec<MetadataOptions> {
    (0u16..256)
        .map(|mask| MetadataOptions {
            exif: mask & 1 != 0,
            iptc: mask & 2 != 0,
            xmp: mask & 4 != 0,
            xmp_orientation: mask & 8 != 0,
            xmp_adjustments: mask & 16 != 0,
            c2pa: mask & 32 != 0,
            icc: mask & 64 != 0,
            makernotes: mask & 128 != 0,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn multi_metadata_jpeg_gates_every_standard() {
    let jpeg = multi_jpeg();

    let none = probe_metadata_from_bytes(&jpeg, &MetadataOptions::none());
    assert!(!none.has_any(), "no toggle means nothing is parsed");
    assert_eq!(
        probe_effective_visual_from_bytes(&jpeg, &MetadataOptions::none()),
        EffectiveVisualMetadata::default()
    );

    let default = probe_metadata_from_bytes(&jpeg, &MetadataOptions::default());
    assert_eq!(default.exif.as_ref().unwrap().orientation, Some(6));
    assert_eq!(
        default.exif.as_ref().unwrap().make.as_deref(),
        Some("MultiMake")
    );
    assert!(default.iptc.is_none(), "IPTC is off by default");
    assert!(default.xmp.is_none(), "XMP is off by default");
    assert!(default.c2pa.is_none(), "C2PA is off by default");
    assert!(default.icc.is_none(), "ICC is off by default");
    assert!(
        default.makernotes.is_none(),
        "MakerNotes are off by default"
    );
    let default_visual = probe_effective_visual_from_bytes(&jpeg, &MetadataOptions::default());
    assert_eq!(default_visual.orientation, 6);

    let all = MetadataOptions::all_enabled();
    let summary = probe_metadata_from_bytes(&jpeg, &all);
    assert_eq!(summary.exif.as_ref().unwrap().orientation, Some(6));
    assert_eq!(
        summary.iptc.as_ref().unwrap().headline.as_deref(),
        Some("Multi Headline")
    );
    assert_eq!(summary.xmp.as_ref().unwrap().tiff_orientation, Some(8));
    assert_eq!(summary.xmp.as_ref().unwrap().rating, Some(4));
    assert!(summary.c2pa.as_ref().unwrap().has_signature);
    assert!(summary.c2pa.as_ref().unwrap().has_hard_binding);
    assert_eq!(
        summary.icc.as_ref().unwrap().color_space.as_deref(),
        Some("RGB")
    );
    assert_eq!(summary.makernotes.as_ref().unwrap().vendor, "Nikon");
    assert_eq!(
        summary.makernotes.as_ref().unwrap().vendor_orientation,
        Some(6)
    );

    // XMP orientation only wins when both XMP and its Orientation sub-toggle are on.
    assert_eq!(
        probe_effective_visual_from_bytes(&jpeg, &all).orientation,
        8
    );
    let exif_only = MetadataOptions {
        exif: true,
        ..MetadataOptions::none()
    };
    assert_eq!(
        probe_effective_visual_from_bytes(&jpeg, &exif_only).orientation,
        6
    );
    let xmp_without_subtoggle = MetadataOptions {
        exif: true,
        xmp: true,
        ..MetadataOptions::none()
    };
    assert_eq!(
        probe_effective_visual_from_bytes(&jpeg, &xmp_without_subtoggle).orientation,
        6
    );
    let xmp_orientation_only = MetadataOptions {
        xmp: true,
        xmp_orientation: true,
        ..MetadataOptions::none()
    };
    assert_eq!(
        probe_effective_visual_from_bytes(&jpeg, &xmp_orientation_only).orientation,
        8
    );
}

#[test]
fn every_toggle_combination_populates_exactly_its_standard() {
    let jpeg = multi_jpeg();
    for opts in all_option_combinations() {
        let summary = probe_metadata_from_bytes(&jpeg, &opts);
        // A single JPEG carries every standard, so presence is exactly the toggle.
        assert_eq!(summary.exif.is_some(), opts.exif, "EXIF for {opts:?}");
        assert_eq!(summary.iptc.is_some(), opts.iptc, "IPTC for {opts:?}");
        assert_eq!(summary.xmp.is_some(), opts.xmp, "XMP for {opts:?}");
        assert_eq!(summary.c2pa.is_some(), opts.c2pa, "C2PA for {opts:?}");
        assert_eq!(summary.icc.is_some(), opts.icc, "ICC for {opts:?}");
        assert_eq!(
            summary.makernotes.is_some(),
            opts.makernotes,
            "MakerNotes for {opts:?}"
        );

        let visual = probe_effective_visual_from_bytes(&jpeg, &opts);
        let expected_orientation = if opts.xmp && opts.xmp_orientation {
            8
        } else if opts.exif {
            6
        } else {
            1
        };
        assert_eq!(
            visual.orientation, expected_orientation,
            "orientation for {opts:?}"
        );
        assert_eq!(
            visual.xmp_adjustments.is_some(),
            opts.xmp && opts.xmp_adjustments,
            "adjustments for {opts:?}"
        );
        assert_eq!(
            visual.icc_profile.is_some(),
            opts.icc,
            "ICC visual for {opts:?}"
        );
        // The summary text renders every enabled section without panicking.
        let _ = summary.to_formatted_text();
    }
}

#[test]
fn utf16_xmp_packets_parse_like_utf8() {
    let text = String::from_utf8(xmp_packet(&[
        ("xmp:Rating", "5"),
        ("tiff:Orientation", "3"),
    ]))
    .expect("XMP is ASCII here");
    let be: Vec<u8> = [0xFEu8, 0xFF]
        .into_iter()
        .chain(text.encode_utf16().flat_map(|unit| unit.to_be_bytes()))
        .collect();
    let le: Vec<u8> = [0xFFu8, 0xFE]
        .into_iter()
        .chain(text.encode_utf16().flat_map(|unit| unit.to_le_bytes()))
        .collect();
    // No BOM: the NUL pattern alone must be recognized.
    let be_no_bom = be[2..].to_vec();
    let le_no_bom = le[2..].to_vec();
    for (name, packet) in [
        ("utf8", text.as_bytes().to_vec()),
        ("utf16be", be),
        ("utf16le", le),
        ("utf16be-no-bom", be_no_bom),
        ("utf16le-no-bom", le_no_bom),
    ] {
        let jpeg = jpeg_with(16, 16, &[xmp_segment(&packet)]);
        let summary = probe_metadata_from_bytes(
            &jpeg,
            &MetadataOptions {
                xmp: true,
                ..MetadataOptions::none()
            },
        );
        let xmp = summary
            .xmp
            .unwrap_or_else(|| panic!("{name} XMP must parse"));
        assert_eq!(xmp.rating, Some(5), "{name}");
        assert_eq!(xmp.tiff_orientation, Some(3), "{name}");
    }
}

#[test]
fn extractor_skips_disabled_standards() {
    let jpeg = multi_jpeg();
    for opts in all_option_combinations() {
        let chunks = extract_metadata_chunks_from_bytes(&jpeg, &opts);
        // The EXIF APP1 segment is also where maker notes live, so it is read for either.
        assert_eq!(
            chunks.exif.is_some(),
            opts.exif || opts.makernotes,
            "EXIF chunk for {opts:?}"
        );
        assert_eq!(chunks.xmp.is_some(), opts.xmp, "XMP chunk for {opts:?}");
        assert_eq!(chunks.iptc.is_some(), opts.iptc, "IPTC chunk for {opts:?}");
        assert_eq!(chunks.icc.is_some(), opts.icc, "ICC chunk for {opts:?}");
        assert_eq!(chunks.c2pa.is_some(), opts.c2pa, "C2PA chunk for {opts:?}");
        assert_eq!(
            chunks.makernote.is_some(),
            opts.makernotes,
            "MakerNote chunk for {opts:?}"
        );
    }
}

#[test]
fn png_webp_and_tiff_carry_every_standard_their_container_supports() {
    let all = MetadataOptions::all_enabled();
    // PNG and WebP have no IPTC chunk, but their XMP IPTC-Core block still fills the
    // IPTC summary when both toggles are on. TIFF has no C2PA tag.
    for (name, bytes, expected) in [
        ("png", multi_png(), 6usize),
        ("webp", multi_webp(), 6),
        ("tiff", multi_tiff(), 5),
    ] {
        let summary = probe_metadata_from_bytes(&bytes, &all);
        let populated = [
            summary.exif.is_some(),
            summary.iptc.is_some(),
            summary.xmp.is_some(),
            summary.c2pa.is_some(),
            summary.icc.is_some(),
            summary.makernotes.is_some(),
        ]
        .iter()
        .filter(|present| **present)
        .count();
        assert_eq!(populated, expected, "{name}: {summary:?}");
        assert!(summary.exif.is_some(), "{name} EXIF");
        assert!(summary.xmp.is_some(), "{name} XMP");
        assert!(summary.icc.is_some(), "{name} ICC");
        assert!(summary.makernotes.is_some(), "{name} MakerNotes");

        let none = probe_metadata_from_bytes(&bytes, &MetadataOptions::none());
        assert!(!none.has_any(), "{name} must honor the all-off mask");
    }
}

#[test]
fn c2pa_app11_fragments_are_reassembled_in_sequence_order() {
    let opts = MetadataOptions {
        c2pa: true,
        ..MetadataOptions::none()
    };
    let summary = probe_metadata_from_bytes(&multi_jpeg_with_split_c2pa(), &opts);
    let c2pa = summary.c2pa.expect("split JUMBF must reassemble");
    assert_eq!(c2pa.claim_generator.as_deref(), Some("MultiCam 2.0"));
    assert!(c2pa.has_signature);
}

#[test]
fn icc_apply_is_safe_across_color_models_and_corrupt_profiles() {
    let mut pixels = vec![200u8, 100, 50, 255, 10, 20, 30, 128];
    let original = pixels.clone();

    // RGB profile converts.
    assert_eq!(
        apply_icc_to_srgb_rgba8(&mut pixels, 2, 1, &multi_icc()),
        Ok(true)
    );
    // Alpha survives.
    assert_eq!(pixels[3], 255);
    assert_eq!(pixels[7], 128);

    // Grayscale profile converts through the Gray -> RGBA path.
    let gray = moxcms::ColorProfile::new_gray_with_gamma(2.2)
        .encode()
        .expect("encode gray profile");
    let mut gray_pixels = vec![128u8, 128, 128, 200];
    assert_eq!(
        apply_icc_to_srgb_rgba8(&mut gray_pixels, 1, 1, &gray),
        Ok(true)
    );
    assert_eq!(gray_pixels[3], 200);

    // A CMYK profile cannot be applied to RGBA data: refused, pixels untouched.
    let mut cmyk = multi_icc();
    cmyk[16..20].copy_from_slice(b"CMYK");
    let mut untouched = original.clone();
    assert_eq!(
        apply_icc_to_srgb_rgba8(&mut untouched, 2, 1, &cmyk),
        Ok(false)
    );
    assert_eq!(untouched, original);

    // Truncated / garbage / header-only profiles never panic.
    for bad in [vec![0u8; 128], vec![0xAB; 4096], cmyk[..40].to_vec()] {
        let mut untouched = original.clone();
        assert!(apply_icc_to_srgb_rgba8(&mut untouched, 2, 1, &bad).is_err());
        assert_eq!(untouched, original);
    }
    // Buffer-size and dimension validation runs before profile parsing.
    let mut short = vec![0u8; 3];
    assert!(apply_icc_to_srgb_rgba8(&mut short, 1, 1, &multi_icc()).is_err());
    let mut empty = Vec::new();
    assert!(apply_icc_to_srgb_rgba8(&mut empty, 0, 0, &multi_icc()).is_err());
}

#[test]
fn corrupt_multi_metadata_never_panics_and_keeps_good_standards() {
    let all = MetadataOptions::all_enabled();
    let summary = probe_metadata_from_bytes(&corrupt_multi_jpeg(), &all);
    // EXIF survives: the cyclic maker note only starves the MakerNotes parser.
    assert!(summary.exif.is_some(), "EXIF must still parse");
    let makernotes = summary
        .makernotes
        .as_ref()
        .expect("the vendor header is still recognized");
    assert_eq!(makernotes.vendor, "Nikon");
    assert_eq!(
        makernotes.tag_count, 1,
        "the self-pointer is visited once, not followed"
    );
    assert!(summary.xmp.is_none(), "broken XML is dropped");
    assert!(summary.c2pa.is_none(), "truncated JUMBF is dropped");
    assert!(summary.icc.is_none(), "garbage ICC is dropped");
    let _ = summary.to_formatted_text();
    let visual = probe_effective_visual_from_bytes(&corrupt_multi_jpeg(), &all);
    assert_eq!(visual.orientation, 6);
    let _ = apply_xmp_adjustments_rgba8(
        vec![0u8; 4],
        1,
        1,
        &XmpAdjustments {
            has_crop: true,
            crop_left: Some(f32::NAN),
            crop_top: Some(f32::NEG_INFINITY),
            crop_right: Some(1e30),
            crop_bottom: Some(-1e30),
            crop_angle: Some(f32::NAN),
            ..Default::default()
        },
    );

    let hostile = probe_metadata_from_bytes(&hostile_xmp_jpeg(), &all);
    let adjustments = hostile.xmp.as_ref().and_then(|xmp| xmp.adjustments.clone());
    assert!(adjustments.is_some(), "finite XMP fields still parse");
    // CropTop was NaN so has_crop ended up false; the NaN crop angle is skipped and the
    // finite out-of-range Saturation is clamped, leaving a 1x1 buffer.
    let (pixels, width, height) =
        apply_xmp_adjustments_rgba8(vec![10u8; 4], 1, 1, adjustments.as_ref().unwrap());
    assert_eq!((width, height, pixels.len()), (1, 1, 4));
}
