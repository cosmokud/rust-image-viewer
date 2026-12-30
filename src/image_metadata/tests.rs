//! Unit tests for the metadata pipeline: orientation/apply math, option gating, every
//! container extractor (JPEG/PNG/WebP/GIF/TIFF/ISOBMFF), summary-cache keys, and
//! adversarial/truncated inputs.

use std::io::Write;

use ciborium::value::Value as CborValue;

use super::extract::{serialize_tiff, LoadedEntry};
use super::*;

// ---------------------------------------------------------------------------
// Fixture builders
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

/// Little-endian Canon-style maker note IFD (no signature) carrying Orientation = 6; reused
/// both as the EXIF MakerNote tag body and as CR3 `CMT3`.
fn canon_maker_note() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(1u16.to_le_bytes()); // entry count
    out.extend(0x0112u16.to_le_bytes()); // Orientation
    out.extend(3u16.to_le_bytes()); // SHORT
    out.extend(1u32.to_le_bytes()); // count
    out.extend(6u16.to_le_bytes()); // value
    out.extend([0u8, 0]); // inline padding
    out.extend(0u32.to_le_bytes()); // next IFD
    out
}

fn full_exif_tiff() -> Vec<u8> {
    serialize_tiff(
        true,
        &[
            short_entry(0x0112, 6),
            ascii_entry(0x010F, "TestMake"),
            ascii_entry(0x0110, "TestModel"),
            ascii_entry(0x0131, "TestSoftware"),
        ],
        &[
            rational_entry(0x829A, 1, 125),
            rational_entry(0x829D, 28, 10),
            short_entry(0x8827, 400),
            rational_entry(0x920A, 50, 1),
            undefined_entry(0x927C, canon_maker_note()),
        ],
        &[],
    )
}

fn tiff_with_container_tags() -> Vec<u8> {
    let xmp = xmp_attr_packet(&[("tiff:Orientation", "8"), ("xmp:Rating", "3")]);
    serialize_tiff(
        true,
        &[
            short_entry(274, 8),
            loaded(700, 1, xmp.len() as u32, xmp),
            loaded(33723, 7, sample_iim().len() as u32, sample_iim()),
            loaded(34675, 7, srgb_icc().len() as u32, srgb_icc()),
        ],
        &[undefined_entry(0x927C, canon_maker_note())],
        &[],
    )
}

fn xmp_attr_packet(props: &[(&str, &str)]) -> Vec<u8> {
    let mut text = String::from(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\" xmlns:Iptc4xmpCore=\"http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/\"",
    );
    for (key, value) in props {
        text.push_str(&format!(" {key}=\"{value}\""));
    }
    text.push_str("/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>");
    text.into_bytes()
}

fn xmp_nested_packet() -> Vec<u8> {
    let text = "<?xpacket begin=\"\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"><dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Nested Title</rdf:li></rdf:Alt></dc:title><dc:subject><rdf:Bag><rdf:li>keyword-a</rdf:li><rdf:li>keyword-b</rdf:li></rdf:Bag></dc:subject><xmp:Rating>4</xmp:Rating></rdf:Description></rdf:RDF></x:xmpmeta>";
    text.as_bytes().to_vec()
}

fn sample_iim() -> Vec<u8> {
    let mut out = vec![0x1C, 1, 90, 0, 7];
    out.extend(b"ESC % G");
    let datasets: [(u8, u8, &[u8]); 9] = [
        (2, 105, b"Headline"),
        (2, 25, b"kw1"),
        (2, 25, b"kw2"),
        (2, 120, b"Caption text"),
        (2, 80, b"Creator"),
        (2, 116, b"(c) Test"),
        (2, 90, b"City"),
        (2, 101, b"Country"),
        (2, 55, b"20240101"),
    ];
    for (record, dataset, value) in datasets {
        out.extend([0x1C, record, dataset]);
        out.extend((value.len() as u16).to_be_bytes());
        out.extend(value);
    }
    out
}

fn srgb_icc() -> Vec<u8> {
    moxcms::ColorProfile::new_srgb()
        .encode()
        .expect("encode sRGB profile")
}

fn display_p3_icc() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3()
        .encode()
        .expect("encode Display P3 profile")
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("zlib write");
    encoder.finish().expect("zlib finish")
}

fn jpeg_with_segments(segments: Vec<(u8, Vec<u8>)>) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    for (marker, payload) in segments {
        out.extend([0xFF, marker]);
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
    }
    out.extend([0xFF, 0xD9]);
    out
}

fn exif_app1(tiff: &[u8]) -> (u8, Vec<u8>) {
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(tiff);
    (0xE1, payload)
}

fn xmp_app1(xmp: &[u8]) -> (u8, Vec<u8>) {
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(xmp);
    (0xE1, payload)
}

fn iptc_app13(iim: &[u8]) -> (u8, Vec<u8>) {
    let mut payload = b"Photoshop 3.0\0".to_vec();
    payload.extend_from_slice(b"8BIM");
    payload.extend(0x0404u16.to_be_bytes());
    payload.extend([0u8, 0]); // empty pascal name + pad
    payload.extend((iim.len() as u32).to_be_bytes());
    payload.extend_from_slice(iim);
    if iim.len() % 2 == 1 {
        payload.push(0);
    }
    (0xED, payload)
}

fn icc_app2(icc: &[u8]) -> (u8, Vec<u8>) {
    let mut payload = b"ICC_PROFILE\0".to_vec();
    payload.push(1);
    payload.push(1);
    payload.extend_from_slice(icc);
    (0xE2, payload)
}

fn c2pa_app11(jumbf: &[u8]) -> (u8, Vec<u8>) {
    let mut payload = b"JP".to_vec();
    payload.extend(0x0211u16.to_be_bytes()); // box instance
    payload.extend(1u32.to_be_bytes()); // packet sequence
    payload.extend_from_slice(jumbf);
    (0xEB, payload)
}

fn full_jpeg() -> Vec<u8> {
    let xmp = xmp_attr_packet(&[
        ("tiff:Orientation", "6"),
        ("crs:Orientation", "90"),
        ("crs:Exposure2012", "1.5"),
        ("crs:HasCrop", "True"),
        ("crs:CropTop", "0.1"),
        ("crs:CropLeft", "0.2"),
        ("crs:CropBottom", "0.9"),
        ("crs:CropRight", "0.8"),
        ("xmp:Rating", "4"),
        ("dc:title", "XMP Title"),
    ]);
    jpeg_with_segments(vec![
        exif_app1(&full_exif_tiff()),
        xmp_app1(&xmp),
        iptc_app13(&sample_iim()),
        icc_app2(&srgb_icc()),
        c2pa_app11(&c2pa_jumbf()),
    ])
}

fn png_chunk(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend(ty);
    out.extend(data);
    out.extend([0u8; 4]); // CRC (not validated by the extractor)
    out
}

fn riff_chunk(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = ty.to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn webp_with_chunks(chunks: Vec<Vec<u8>>) -> Vec<u8> {
    let body: Vec<u8> = chunks.concat();
    let mut out = b"RIFF".to_vec();
    out.extend(((body.len() + 4) as u32).to_le_bytes());
    out.extend(b"WEBP");
    out.extend(body);
    out
}

fn jumb_box(label: &str, children: Vec<Vec<u8>>) -> Vec<u8> {
    let mut content = jumd_box(label);
    for child in children {
        content.extend(child);
    }
    data_box(b"jumb", &content)
}

fn jumd_box(label: &str) -> Vec<u8> {
    let mut content = vec![0x11u8; 16]; // UUID
    content.push(0x03); // requestable + has label
    content.extend(label.as_bytes());
    content.push(0);
    data_box(b"jumd", &content)
}

fn data_box(ty: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = ((8 + data.len()) as u32).to_be_bytes().to_vec();
    out.extend(ty);
    out.extend(data);
    out
}

fn cbor_bytes(value: &CborValue) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::ser::into_writer(value, &mut out).expect("encode CBOR");
    out
}

fn c2pa_jumbf() -> Vec<u8> {
    let claim = CborValue::Map(vec![
        (
            CborValue::Text("claim_generator".to_string()),
            CborValue::Text("TestCam 1.0".to_string()),
        ),
        (
            CborValue::Text("dc:title".to_string()),
            CborValue::Text("Unit Test".to_string()),
        ),
    ]);
    let actions = CborValue::Map(vec![(
        CborValue::Text("actions".to_string()),
        CborValue::Array(vec![CborValue::Map(vec![
            (
                CborValue::Text("action".to_string()),
                CborValue::Text("c2pa.created".to_string()),
            ),
            (
                CborValue::Text("digitalSourceType".to_string()),
                CborValue::Text(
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
                    vec![data_box(b"cbor", &cbor_bytes(&CborValue::Map(vec![])))],
                ),
            ],
        )],
    )
}

fn iso_box(ty: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut out = ((8 + content.len()) as u32).to_be_bytes().to_vec();
    out.extend(ty);
    out.extend(content);
    out
}

/// Little-endian IFD with out-of-line values appended after the entry table. Values are not
/// word-aligned (the slice-based CR3 parser resolves them by explicit offset).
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

fn canon_like_cr3() -> Vec<u8> {
    const CANON_UUID: [u8; 16] = [
        0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a,
        0x48,
    ];
    let cmt1 = ifd_le(&[
        (0x0112, 3, 1, 6u16.to_le_bytes().to_vec()),
        (0x010F, 2, 10, b"TestCanon\0".to_vec()),
    ]);
    let mut exposure = 1u32.to_le_bytes().to_vec();
    exposure.extend(125u32.to_le_bytes());
    let cmt2 = ifd_le(&[(0x829A, 5, 1, exposure)]);
    let cmt3 = canon_maker_note();
    let cmt4 = ifd_le(&[(0x0001, 2, 2, b"N\0".to_vec())]);
    let uuid_content: Vec<u8> = [
        iso_box(b"CMT1", &cmt1),
        iso_box(b"CMT2", &cmt2),
        iso_box(b"CMT3", &cmt3),
        iso_box(b"CMT4", &cmt4),
    ]
    .concat();
    let mut uuid_payload = CANON_UUID.to_vec();
    uuid_payload.extend(uuid_content);
    let uuid_box = iso_box(b"uuid", &uuid_payload);
    let moov = iso_box(b"moov", &uuid_box);
    let ftyp = iso_box(b"ftyp", b"crx \0\0\0\0");
    [ftyp, moov].concat()
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[test]
fn metadata_options_default_has_only_exif() {
    let default = MetadataOptions::default();
    assert!(default.exif);
    assert!(!default.iptc);
    assert!(!default.xmp);
    assert!(!default.xmp_orientation);
    assert!(!default.xmp_adjustments);
    assert!(!default.c2pa);
    assert!(!default.icc);
    assert!(!default.makernotes);
    assert_eq!(default.options_mask(), 0b0000_0001);
    assert!(default.any_enabled());
}

#[test]
fn metadata_options_masks_and_dimension_probe() {
    assert_eq!(MetadataOptions::none().options_mask(), 0);
    assert!(!MetadataOptions::none().any_enabled());
    assert_eq!(MetadataOptions::all_enabled().options_mask(), 0xFF);
    assert_eq!(
        MetadataOptions {
            exif: true,
            icc: true,
            ..MetadataOptions::none()
        }
        .options_mask(),
        0b0100_0001
    );

    let dims = MetadataOptions::all_enabled().for_dimension_probe();
    assert!(dims.exif && dims.xmp && dims.xmp_orientation && dims.xmp_adjustments);
    assert!(!dims.iptc && !dims.c2pa && !dims.icc);

    let no_xmp_subflags = MetadataOptions {
        xmp: true,
        ..MetadataOptions::none()
    }
    .for_dimension_probe();
    assert!(!no_xmp_subflags.xmp);
}

// ---------------------------------------------------------------------------
// Orientation / apply
// ---------------------------------------------------------------------------

fn expected_orientation(src: &[u8], w: u32, h: u32, orientation: u8) -> (Vec<u8>, u32, u32) {
    let (new_w, new_h) = if (5..=8).contains(&orientation) {
        (h, w)
    } else {
        (w, h)
    };
    let mut out = vec![0u8; (new_w * new_h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let src_index = ((y * w + x) * 4) as usize;
            let dst_index = ((ny * new_w + nx) * 4) as usize;
            out[dst_index..dst_index + 4].copy_from_slice(&src[src_index..src_index + 4]);
        }
    }
    (out, new_w, new_h)
}

#[test]
fn all_eight_orientations_transform_exact_pixels() {
    let (w, h) = (3u32, 2u32);
    let mut source = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let index = (y * w + x) as u8;
            source.extend([index.wrapping_mul(10), index, 200 - index, 255]);
        }
    }
    for orientation in 1..=8u8 {
        let (actual, actual_w, actual_h) =
            apply_orientation_rgba8(source.clone(), w, h, orientation);
        let (expected, expected_w, expected_h) = expected_orientation(&source, w, h, orientation);
        assert_eq!(
            (actual_w, actual_h),
            (expected_w, expected_h),
            "dims for orientation {orientation}"
        );
        assert_eq!(actual, expected, "pixels for orientation {orientation}");
        assert_eq!(
            apply_orientation_dims(w, h, orientation),
            (expected_w, expected_h)
        );
    }
    // Orientation 0 is out of range: pixels and dims both treat it as identity.
    let (_, nw, nh) = apply_orientation_rgba8(source.clone(), w, h, 0);
    assert_eq!((nw, nh), (w, h));
}

#[test]
fn effective_display_dims_clamps_crop() {
    let mut visual = EffectiveVisualMetadata {
        orientation: 6,
        ..Default::default()
    };
    assert_eq!(effective_display_dims(400, 200, &visual), (200, 400));

    visual.xmp_adjustments = Some(XmpAdjustments {
        has_crop: true,
        crop_left: Some(0.25),
        crop_top: Some(0.25),
        crop_right: Some(0.75),
        crop_bottom: Some(0.75),
        ..Default::default()
    });
    assert_eq!(effective_display_dims(400, 200, &visual), (100, 200));

    // NaN / inverted / out-of-bounds rectangles are ignored.
    for bad in [
        XmpAdjustments {
            has_crop: true,
            crop_left: Some(f32::NAN),
            crop_top: Some(0.0),
            crop_right: Some(1.0),
            crop_bottom: Some(1.0),
            ..Default::default()
        },
        XmpAdjustments {
            has_crop: true,
            crop_left: Some(0.9),
            crop_top: Some(0.0),
            crop_right: Some(0.1),
            crop_bottom: Some(1.0),
            ..Default::default()
        },
        XmpAdjustments {
            has_crop: true,
            crop_left: Some(-2.0),
            crop_top: Some(0.0),
            crop_right: Some(2.0),
            crop_bottom: Some(1.0),
            ..Default::default()
        },
    ] {
        visual.xmp_adjustments = Some(bad);
        assert_eq!(effective_display_dims(400, 200, &visual), (200, 400));
    }
}

#[test]
fn xmp_adjustments_are_safe_and_effectful() {
    // 2x2 image with distinct colours.
    let source = vec![
        200, 40, 20, 255, 10, 180, 90, 255, 30, 60, 240, 128, 250, 250, 250, 0,
    ];

    let grayscale = XmpAdjustments {
        grayscale: true,
        ..Default::default()
    };
    let (out, w, h) = apply_xmp_adjustments_rgba8(source.clone(), 2, 2, &grayscale);
    assert_eq!((w, h), (2, 2));
    for pixel in out.as_chunks::<4>().0 {
        assert_eq!(pixel[0], pixel[1]);
        assert_eq!(pixel[1], pixel[2]);
    }

    let exposure = XmpAdjustments {
        exposure: Some(1.0),
        contrast: Some(20.0),
        highlights: Some(-30.0),
        shadows: Some(25.0),
        saturation: Some(10.0),
        vibrance: Some(20.0),
        temperature: Some(8000.0),
        tint: Some(10.0),
        ..Default::default()
    };
    let (out, w, h) = apply_xmp_adjustments_rgba8(source.clone(), 2, 2, &exposure);
    assert_eq!((w, h), (2, 2));
    assert_eq!(out.len(), source.len());
    assert_ne!(out, source);

    let crop = XmpAdjustments {
        has_crop: true,
        crop_left: Some(0.5),
        crop_top: Some(0.5),
        crop_right: Some(1.0),
        crop_bottom: Some(1.0),
        crop_angle: Some(10.0),
        ..Default::default()
    };
    let (out, w, h) = apply_xmp_adjustments_rgba8(source.clone(), 2, 2, &crop);
    assert!(w >= 1 && h >= 1);
    assert!(!out.is_empty());

    // NaN / infinite inputs and a mismatched buffer must not panic or emit garbage.
    let hostile = XmpAdjustments {
        has_crop: true,
        crop_left: Some(f32::NAN),
        crop_top: Some(f32::INFINITY),
        crop_right: Some(f32::NEG_INFINITY),
        crop_bottom: Some(f32::NAN),
        crop_angle: Some(f32::NAN),
        exposure: Some(f32::NAN),
        contrast: Some(f32::INFINITY),
        ..Default::default()
    };
    let (out, w, h) = apply_xmp_adjustments_rgba8(source.clone(), 2, 2, &hostile);
    assert_eq!((w, h), (2, 2));
    assert_eq!(out, source);
    let (out, w, h) = apply_xmp_adjustments_rgba8(vec![1, 2, 3], 2, 2, &crop);
    assert_eq!((out, w, h), (vec![1, 2, 3], 2, 2));
}

#[test]
fn icc_transform_wide_gamut_and_invalid_inputs() {
    let mut pixels = vec![
        200, 100, 50, 255, 10, 20, 30, 128, 255, 0, 0, 64, 0, 255, 0, 0,
    ];
    let original = pixels.clone();
    let applied = apply_icc_to_srgb_rgba8(&mut pixels, 2, 2, &display_p3_icc())
        .expect("Display P3 profile should transform");
    assert!(applied);
    assert_ne!(pixels, original, "P3 -> sRGB must change colours");
    // Alpha is preserved.
    assert_eq!(pixels[3], original[3]);
    assert_eq!(pixels[7], original[7]);

    let mut untouched = vec![1, 2, 3, 4];
    let error = apply_icc_to_srgb_rgba8(&mut untouched, 1, 1, &[0u8; 64]).unwrap_err();
    assert!(!error.is_empty());
    assert_eq!(untouched, vec![1, 2, 3, 4]);

    let mut untouched = vec![1, 2, 3, 4];
    let error = apply_icc_to_srgb_rgba8(&mut untouched, 1, 1, &[0xAB; 256]).unwrap_err();
    assert!(!error.is_empty());
    assert_eq!(untouched, vec![1, 2, 3, 4]);

    // Valid profile but wrong buffer size.
    let mut short = vec![0u8; 3];
    assert!(apply_icc_to_srgb_rgba8(&mut short, 1, 1, &srgb_icc()).is_err());
}

// ---------------------------------------------------------------------------
// Container extraction
// ---------------------------------------------------------------------------

fn populated_count(summary: &ImageMetadataSummary) -> usize {
    [
        summary.exif.is_some(),
        summary.iptc.is_some(),
        summary.xmp.is_some(),
        summary.c2pa.is_some(),
        summary.icc.is_some(),
        summary.makernotes.is_some(),
    ]
    .iter()
    .filter(|value| **value)
    .count()
}

#[test]
fn toggle_gating_populates_only_enabled_standards() {
    let jpeg = full_jpeg();
    let none = probe_metadata_from_bytes(&jpeg, &MetadataOptions::none());
    assert!(!none.has_any());
    assert_eq!(
        probe_effective_visual_from_bytes(&jpeg, &MetadataOptions::none()),
        EffectiveVisualMetadata::default()
    );

    let cases: [(MetadataOptions, &str); 6] = [
        (
            MetadataOptions {
                exif: true,
                ..MetadataOptions::none()
            },
            "exif",
        ),
        (
            MetadataOptions {
                iptc: true,
                ..MetadataOptions::none()
            },
            "iptc",
        ),
        (
            MetadataOptions {
                xmp: true,
                ..MetadataOptions::none()
            },
            "xmp",
        ),
        (
            MetadataOptions {
                c2pa: true,
                ..MetadataOptions::none()
            },
            "c2pa",
        ),
        (
            MetadataOptions {
                icc: true,
                ..MetadataOptions::none()
            },
            "icc",
        ),
        (
            MetadataOptions {
                makernotes: true,
                ..MetadataOptions::none()
            },
            "makernotes",
        ),
    ];
    for (opts, expected) in cases {
        let summary = probe_metadata_from_bytes(&jpeg, &opts);
        assert_eq!(
            populated_count(&summary),
            1,
            "only {expected} should populate"
        );
        let populated = match expected {
            "exif" => summary.exif.is_some(),
            "iptc" => summary.iptc.is_some(),
            "xmp" => summary.xmp.is_some(),
            "c2pa" => summary.c2pa.is_some(),
            "icc" => summary.icc.is_some(),
            "makernotes" => summary.makernotes.is_some(),
            _ => false,
        };
        assert!(populated, "{expected} should be populated");
    }

    let all = probe_metadata_from_bytes(&jpeg, &MetadataOptions::all_enabled());
    assert_eq!(populated_count(&all), 6);
    assert_eq!(all.exif.as_ref().unwrap().orientation, Some(6));
    assert_eq!(all.exif.as_ref().unwrap().make.as_deref(), Some("TestMake"));
    assert_eq!(
        all.iptc.as_ref().unwrap().headline.as_deref(),
        Some("Headline")
    );
    assert!(all
        .iptc
        .as_ref()
        .unwrap()
        .keywords
        .contains(&"kw1".to_string()));
    let xmp = all.xmp.as_ref().unwrap();
    assert_eq!(xmp.tiff_orientation, Some(6));
    assert_eq!(xmp.rating, Some(4));
    let adjustments = xmp.adjustments.as_ref().unwrap();
    assert!(adjustments.has_crop);
    assert_eq!(adjustments.exposure, Some(1.5));
    let c2pa = all.c2pa.as_ref().unwrap();
    assert!(c2pa.manifest_count >= 1);
    assert_eq!(c2pa.claim_generator.as_deref(), Some("TestCam 1.0"));
    assert!(c2pa.actions.contains(&"c2pa.created".to_string()));
    assert!(c2pa.has_signature);
    assert!(c2pa.has_hard_binding);
    assert!(c2pa
        .ai_flags
        .iter()
        .any(|flag| flag.contains("trainedAlgorithmicMedia")));
    assert_eq!(
        all.icc.as_ref().unwrap().color_space.as_deref(),
        Some("RGB")
    );
    assert_eq!(all.makernotes.as_ref().unwrap().vendor_orientation, Some(6));
    let text = all.to_formatted_text();
    for section in [
        "[EXIF]",
        "[IPTC]",
        "[XMP]",
        "[C2PA]",
        "[ICC Color Profile]",
        "[MakerNotes]",
    ] {
        assert!(text.contains(section), "missing {section}");
    }
    assert!(text.contains("Not cryptographically verified"));
}

#[test]
fn effective_visual_respects_sub_toggles() {
    let jpeg = full_jpeg();
    let exif_only = MetadataOptions {
        exif: true,
        ..MetadataOptions::none()
    };
    let visual = probe_effective_visual_from_bytes(&jpeg, &exif_only);
    assert_eq!(visual.orientation, 6);
    assert!(visual.xmp_adjustments.is_none());
    assert!(visual.icc_profile.is_none());

    let orientation_only = MetadataOptions {
        xmp: true,
        xmp_orientation: true,
        ..MetadataOptions::none()
    };
    let visual = probe_effective_visual_from_bytes(&jpeg, &orientation_only);
    assert_eq!(visual.orientation, 6);
    assert!(visual.xmp_adjustments.is_none());

    let adjustments_only = MetadataOptions {
        xmp: true,
        xmp_adjustments: true,
        ..MetadataOptions::none()
    };
    let visual = probe_effective_visual_from_bytes(&jpeg, &adjustments_only);
    assert_eq!(visual.orientation, 1);
    assert!(visual.xmp_adjustments.is_some());

    let with_icc = MetadataOptions {
        icc: true,
        ..MetadataOptions::none()
    };
    let visual = probe_effective_visual_from_bytes(&jpeg, &with_icc);
    assert!(visual.icc_profile.is_some());

    // crs:Orientation degrees map onto EXIF orientation when tiff:Orientation is absent.
    let jpeg = jpeg_with_segments(vec![xmp_app1(&xmp_attr_packet(&[(
        "crs:Orientation",
        "90",
    )]))]);
    let visual = probe_effective_visual_from_bytes(&jpeg, &orientation_only);
    assert_eq!(visual.orientation, 6);
}

#[test]
fn xmp_nested_element_syntax() {
    let jpeg = jpeg_with_segments(vec![xmp_app1(&xmp_nested_packet())]);
    let opts = MetadataOptions {
        xmp: true,
        ..MetadataOptions::none()
    };
    let summary = probe_metadata_from_bytes(&jpeg, &opts);
    let xmp = summary.xmp.expect("nested XMP should parse");
    assert_eq!(xmp.title.as_deref(), Some("Nested Title"));
    assert_eq!(xmp.rating, Some(4));
    assert_eq!(xmp.keywords, vec!["keyword-a", "keyword-b"]);
}

#[test]
fn xmp_iptc_core_requires_both_toggles() {
    let xmp = xmp_attr_packet(&[
        ("photoshop:Headline", "XMP Headline"),
        ("photoshop:Credit", "XMP Credit"),
        ("dc:creator", "XMP Creator"),
        ("dc:subject", "XMP Keyword"),
    ]);
    let jpeg = jpeg_with_segments(vec![xmp_app1(&xmp)]);

    let both = MetadataOptions {
        xmp: true,
        iptc: true,
        ..MetadataOptions::none()
    };
    let summary = probe_metadata_from_bytes(&jpeg, &both);
    let iptc = summary.iptc.expect("XMP IPTC Core should populate IPTC");
    assert_eq!(iptc.headline.as_deref(), Some("XMP Headline"));
    assert_eq!(iptc.creator.as_deref(), Some("XMP Creator"));

    let xmp_only = MetadataOptions {
        xmp: true,
        ..MetadataOptions::none()
    };
    assert!(probe_metadata_from_bytes(&jpeg, &xmp_only).iptc.is_none());

    let iptc_only = MetadataOptions {
        iptc: true,
        ..MetadataOptions::none()
    };
    assert!(probe_metadata_from_bytes(&jpeg, &iptc_only).iptc.is_none());
}

#[test]
fn iptc_iim_extended_lengths_and_utf8_switch() {
    // Extended length (0x8001 => one length byte) and a Latin-1 caption.
    let mut iim = vec![0x1C, 2, 120, 0x80, 0x01, 0x03, b'C', b'a', b't'];
    // UTF-8 switch, then a multibyte caption.
    iim.extend([0x1C, 1, 90, 0x00, 0x07]);
    iim.extend(b"ESC % G");
    let caption = "Ünïcode".as_bytes();
    iim.extend([0x1C, 2, 120]);
    iim.extend((caption.len() as u16).to_be_bytes());
    iim.extend(caption);
    let jpeg = jpeg_with_segments(vec![iptc_app13(&iim)]);
    let opts = MetadataOptions {
        iptc: true,
        ..MetadataOptions::none()
    };
    let summary = probe_metadata_from_bytes(&jpeg, &opts);
    assert_eq!(summary.iptc.unwrap().caption.as_deref(), Some("Ünïcode"));
}

#[test]
fn png_chunks_are_probed() {
    let xmp = xmp_attr_packet(&[("xmp:Rating", "5")]);
    let mut iccp = b"sRGB\0".to_vec();
    iccp.push(0);
    iccp.extend(zlib(&srgb_icc()));
    let mut itxt = b"XML:com.adobe.xmp\0".to_vec();
    itxt.extend([0u8, 0]); // uncompressed
    itxt.extend([0u8, 0u8]); // empty language + translated keyword
    itxt.extend(&xmp);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(png_chunk(b"eXIf", &full_exif_tiff()));
    png.extend(png_chunk(b"iCCP", &iccp));
    png.extend(png_chunk(b"iTXt", &itxt));
    png.extend(png_chunk(b"caBX", &c2pa_jumbf()));
    png.extend(png_chunk(b"IDAT", &vec![7u8; 4096]));
    png.extend(png_chunk(b"IEND", &[]));

    let summary = probe_metadata_from_bytes(&png, &MetadataOptions::all_enabled());
    assert!(summary.exif.is_some());
    assert!(summary.icc.is_some());
    assert_eq!(summary.xmp.as_ref().unwrap().rating, Some(5));
    assert!(summary.c2pa.is_some());
    assert!(summary.makernotes.is_some());
}

#[test]
fn webp_chunks_are_probed() {
    let xmp = xmp_attr_packet(&[("xmp:Rating", "2")]);
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend(full_exif_tiff());
    let webp = webp_with_chunks(vec![
        riff_chunk(b"VP8 ", &[0u8; 64]),
        riff_chunk(b"EXIF", &exif),
        riff_chunk(b"XMP ", &xmp),
        riff_chunk(b"ICCP", &srgb_icc()),
    ]);
    let summary = probe_metadata_from_bytes(&webp, &MetadataOptions::all_enabled());
    assert_eq!(summary.exif.as_ref().unwrap().orientation, Some(6));
    assert_eq!(summary.xmp.as_ref().unwrap().rating, Some(2));
    assert!(summary.icc.is_some());
    assert!(summary.makernotes.is_some());
}

#[test]
fn tiff_tags_are_probed() {
    let tiff = tiff_with_container_tags();
    let summary = probe_metadata_from_bytes(&tiff, &MetadataOptions::all_enabled());
    assert_eq!(summary.exif.as_ref().unwrap().orientation, Some(8));
    assert!(summary.xmp.is_some());
    assert!(summary.iptc.is_some());
    assert!(summary.icc.is_some());
    assert!(summary.makernotes.is_some());
}

#[test]
fn canon_like_isobmff_is_probed() {
    let cr3 = canon_like_cr3();
    let opts = MetadataOptions {
        exif: true,
        makernotes: true,
        ..MetadataOptions::none()
    };
    let summary = probe_metadata_from_bytes(&cr3, &opts);
    let exif = summary.exif.expect("CR3 CMT boxes should populate EXIF");
    assert_eq!(exif.orientation, Some(6));
    assert_eq!(exif.make.as_deref(), Some("TestCanon"));
    assert_eq!(exif.exposure_time.as_deref(), Some("1/125"));
    assert!(summary.makernotes.is_some());
}

#[test]
fn path_probing_matches_bytes_probing() {
    let jpeg = full_jpeg();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "image_metadata_test_{}_{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("sample.jpg");
    std::fs::write(&path, &jpeg).expect("write temp jpeg");

    let opts = MetadataOptions::all_enabled();
    let from_path = probe_metadata_from_path(&path, &opts);
    let from_bytes = probe_metadata_from_bytes(&jpeg, &opts);
    assert_eq!(populated_count(&from_path), populated_count(&from_bytes));
    assert_eq!(
        probe_effective_visual_from_path(&path, &opts).orientation,
        probe_effective_visual_from_bytes(&jpeg, &opts).orientation
    );

    let missing = dir.join("missing.jpg");
    assert!(!probe_metadata_from_path(&missing, &opts).has_any());
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------------------
// Adversarial inputs: no panics, no hangs
// ---------------------------------------------------------------------------

#[test]
fn adversarial_inputs_never_panic() {
    let opts = MetadataOptions::all_enabled();
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();

    // Truncated JPEG markers.
    cases.push(("truncated jpeg", vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00]));
    cases.push((
        "jpeg zero-length segment",
        vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x00, 0xFF, 0xD9],
    ));
    // ICC with total_chunks = 0.
    let mut app2 = b"ICC_PROFILE\0".to_vec();
    app2.extend([1u8, 0u8]);
    app2.extend([1u8; 32]);
    cases.push((
        "jpeg icc total zero",
        jpeg_with_segments(vec![(0xE2, app2)]),
    ));

    // Cyclic TIFF IFD chain: IFD0's ExifIFD pointer (0x8769) points back at IFD0. Extraction
    // follows a fixed one-hop structure, so the cycle cannot recurse.
    let mut cyclic = b"II*\0".to_vec();
    cyclic.extend(8u32.to_le_bytes());
    cyclic.extend(1u16.to_le_bytes());
    cyclic.extend(0x8769u16.to_le_bytes());
    cyclic.extend(4u16.to_le_bytes());
    cyclic.extend(1u32.to_le_bytes());
    cyclic.extend(8u32.to_le_bytes());
    cyclic.extend(0u32.to_le_bytes());
    cases.push(("cyclic tiff", cyclic));

    // IFD entry count beyond the buffer.
    let mut huge_ifd = b"II*\0".to_vec();
    huge_ifd.extend(8u32.to_le_bytes());
    huge_ifd.extend(0xFFFFu16.to_le_bytes());
    cases.push(("huge ifd count", huge_ifd));

    // PNG with an oversized chunk length.
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(0xFFFF_FFFFu32.to_be_bytes());
    png.extend(b"iCCP");
    png.extend([0u8; 16]);
    cases.push(("png huge chunk", png));

    // Corrupt zlib inside iCCP.
    let mut iccp = b"sRGB\0".to_vec();
    iccp.push(0);
    iccp.extend([0xDE, 0xAD, 0xBE, 0xEF]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(png_chunk(b"iCCP", &iccp));
    png.extend(png_chunk(b"IEND", &[]));
    cases.push(("png corrupt zlib", png));

    // Corrupt ICC bytes.
    let jpeg = jpeg_with_segments(vec![(0xE2, {
        let mut payload = b"ICC_PROFILE\0".to_vec();
        payload.extend([1u8, 1u8]);
        payload.extend([0xAB; 300]);
        payload
    })]);
    cases.push(("corrupt icc", jpeg));

    // Malformed XML.
    let broken_xml = b"<x:xmpmeta><rdf:RDF><rdf:Description tiff:Orientation=\"6\"";
    cases.push((
        "malformed xml",
        jpeg_with_segments(vec![xmp_app1(broken_xml)]),
    ));

    // Truncated JUMBF, then structurally invalid CBOR.
    let mut truncated = c2pa_jumbf();
    truncated.truncate(40);
    cases.push((
        "truncated jumbf",
        jpeg_with_segments(vec![c2pa_app11(&truncated)]),
    ));
    let bad_cbor = jumb_box(
        "c2pa",
        vec![jumb_box(
            "urn:uuid:aaaabbbb-cccc-dddd-eeee-ffff00001111",
            vec![jumb_box(
                "c2pa.claim",
                vec![data_box(b"cbor", &[0x9F, 0xFF, 0x00])],
            )],
        )],
    );
    cases.push(("bad cbor", jpeg_with_segments(vec![c2pa_app11(&bad_cbor)])));

    // Invalid UTF-8 in IPTC.
    let invalid_iim = vec![0x1C, 2, 120, 0, 3, 0xFF, 0xFE, 0x80];
    cases.push((
        "invalid iptc utf8",
        jpeg_with_segments(vec![iptc_app13(&invalid_iim)]),
    ));

    // WebP chunk with an oversized length.
    let mut webp = b"RIFF".to_vec();
    webp.extend(100u32.to_le_bytes());
    webp.extend(b"WEBP");
    webp.extend(b"EXIF");
    webp.extend(0xFFFF_FFFFu32.to_le_bytes());
    cases.push(("webp huge chunk", webp));

    // ISOBMFF box with an oversized length.
    let mut iso = iso_box(b"ftyp", b"heic\0\0\0\0");
    iso.extend(0xFFFF_FFFFu32.to_be_bytes());
    iso.extend(b"meta");
    cases.push(("isobmff huge box", iso));

    for (name, data) in cases {
        let summary = probe_metadata_from_bytes(&data, &opts);
        let _ = summary.to_formatted_text();
        let _ = probe_effective_visual_from_bytes(&data, &opts);
        let _ = extract_metadata_chunks_from_bytes(&data, &opts);
        let _ = name;
    }
}

#[test]
fn truncated_container_prefixes_never_panic() {
    let opts = MetadataOptions::all_enabled();
    let samples = [full_jpeg(), tiff_with_container_tags(), canon_like_cr3()];
    for sample in samples {
        for len in (0..sample.len()).step_by(17) {
            let prefix = &sample[..len];
            let summary = probe_metadata_from_bytes(prefix, &opts);
            let _ = summary.to_formatted_text();
            let _ = probe_effective_visual_from_bytes(prefix, &opts);
        }
    }
}

#[test]
fn random_bytes_never_panic() {
    let opts = MetadataOptions::all_enabled();
    let mut state = 0x1234_5678u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) as u8
    };
    let headers: [&[u8]; 6] = [
        &[0xFF, 0xD8],
        b"\x89PNG\r\n\x1a\n",
        b"RIFF\0\0\0\0WEBP",
        b"GIF89a",
        b"II*\0",
        b"\0\0\0\x10ftyp",
    ];
    for header in headers {
        for _ in 0..64 {
            let len = 32 + (next() as usize % 256);
            let mut data = header.to_vec();
            data.extend((0..len).map(|_| next()));
            let summary = probe_metadata_from_bytes(&data, &opts);
            let _ = summary.to_formatted_text();
            let _ = probe_effective_visual_from_bytes(&data, &opts);
        }
    }
}

// ---------------------------------------------------------------------------
// Additional container coverage
// ---------------------------------------------------------------------------

fn gif_with_xmp_and_icc(xmp: &[u8], icc: &[u8]) -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend([1, 0, 1, 0, 0x80, 0, 0]); // logical screen descriptor + GCT flag
    out.extend([0, 0, 0, 255, 255, 255]); // two-entry global color table
    out.extend([0x21, 0xFF, 11]);
    out.extend(b"XMP DataXMP");
    for chunk in xmp.chunks(255) {
        out.push(chunk.len() as u8);
        out.extend(chunk);
    }
    // Magic trailer: 0x01 followed by 0xFF..0x00.
    out.push(0x01);
    out.extend((0..=255u8).rev());
    out.push(0);
    out.extend([0x21, 0xFF, 11]);
    out.extend(b"ICCRGBG1012");
    for chunk in icc.chunks(255) {
        out.push(chunk.len() as u8);
        out.extend(chunk);
    }
    out.push(0);
    out.extend([0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0]); // image descriptor
    out.push(2); // LZW minimum code size
    out.extend([0x02, 0x4C, 0x01, 0x00]); // compressed data sub-blocks
    out.push(0x3B);
    out
}

#[test]
fn gif_extensions_are_probed() {
    let xmp = xmp_attr_packet(&[("xmp:Rating", "1")]);
    let gif = gif_with_xmp_and_icc(&xmp, &srgb_icc());
    let summary = probe_metadata_from_bytes(&gif, &MetadataOptions::all_enabled());
    assert_eq!(summary.xmp.as_ref().unwrap().rating, Some(1));
    assert!(summary.icc.is_some());
}

#[test]
fn jpeg_icc_multi_chunk_assembly() {
    let icc = srgb_icc();
    let split = icc.len() / 2;
    let mut first = b"ICC_PROFILE\0".to_vec();
    first.extend([2u8, 2u8]); // second chunk first on purpose
    first.extend_from_slice(&icc[split..]);
    let mut second = b"ICC_PROFILE\0".to_vec();
    second.extend([1u8, 2u8]);
    second.extend_from_slice(&icc[..split]);
    let jpeg = jpeg_with_segments(vec![(0xE2, first), (0xE2, second.clone())]);
    let opts = MetadataOptions {
        icc: true,
        ..MetadataOptions::none()
    };
    let summary = probe_metadata_from_bytes(&jpeg, &opts);
    assert_eq!(summary.icc.as_ref().unwrap().profile_bytes, icc);

    // Mismatched totals (3 vs 2) reject the whole ICC assembly.
    let mut odd = b"ICC_PROFILE\0".to_vec();
    odd.extend([1u8, 3u8]);
    odd.extend_from_slice(&icc);
    let jpeg = jpeg_with_segments(vec![(0xE2, odd), (0xE2, second)]);
    assert!(probe_metadata_from_bytes(&jpeg, &opts).icc.is_none());
}

#[test]
fn isobmff_uuid_colr_and_jumb_are_probed() {
    const XMP_UUID: [u8; 16] = [
        0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf,
        0xac,
    ];
    let xmp = xmp_attr_packet(&[("xmp:Rating", "7")]);
    let mut xmp_uuid = XMP_UUID.to_vec();
    xmp_uuid.extend_from_slice(&xmp);
    let mut colr = b"prof".to_vec();
    colr.extend(srgb_icc());
    let children: Vec<u8> = [
        iso_box(b"uuid", &xmp_uuid),
        iso_box(b"colr", &colr),
        iso_box(b"jumb", &c2pa_jumbf()),
    ]
    .concat();
    let mut meta = vec![0u8, 0, 0, 0]; // FullBox version/flags
    meta.extend(children);
    let isobmff = [iso_box(b"ftyp", b"heic\0\0\0\0"), iso_box(b"meta", &meta)].concat();
    let summary = probe_metadata_from_bytes(&isobmff, &MetadataOptions::all_enabled());
    assert_eq!(summary.xmp.as_ref().unwrap().rating, Some(7));
    assert!(summary.icc.is_some());
    assert!(summary.c2pa.is_some());
}

#[test]
fn gray_icc_profile_is_applied() {
    let gray = moxcms::ColorProfile::new_gray_with_gamma(2.2)
        .encode()
        .expect("encode gray profile");
    let mut pixels = vec![128, 128, 128, 200, 64, 64, 64, 255];
    let applied = apply_icc_to_srgb_rgba8(&mut pixels, 2, 1, &gray).expect("gray transform");
    assert!(applied);
    assert_eq!(pixels[3], 200);
    assert_eq!(pixels[7], 255);
    assert_ne!(&pixels[0..3], &[128, 128, 128]);
}

// ---------------------------------------------------------------------------
// Summary cache
// ---------------------------------------------------------------------------

#[test]
fn summary_cache_keys_on_options_and_file_identity() {
    let dir = std::env::temp_dir().join(format!(
        "riv-metadata-summary-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cached.jpg");
    std::fs::write(&path, full_jpeg()).unwrap();

    let exif_only = MetadataOptions::default();
    let first = probe_metadata_cached(&path, &exif_only);
    let second = probe_metadata_cached(&path, &exif_only);
    assert!(first.exif.is_some(), "EXIF is on by default");
    assert!(first.xmp.is_none(), "XMP is off by default");
    assert_eq!(
        first.exif.as_ref().and_then(|exif| exif.orientation),
        second.exif.as_ref().and_then(|exif| exif.orientation)
    );

    // Same file, different options: the option mask is part of the key, so XMP appears.
    let with_xmp = MetadataOptions {
        xmp: true,
        ..exif_only
    };
    let xmp = probe_metadata_cached(&path, &with_xmp);
    assert!(
        xmp.xmp.is_some(),
        "the XMP-enabled probe is not served by the EXIF-only entry"
    );

    // Rewriting the file changes its identity (size + mtime nanos): the cached EXIF summary
    // must not survive.
    std::fs::write(&path, jpeg_with_segments(Vec::new())).unwrap();
    let after = probe_metadata_cached(&path, &exif_only);
    assert!(after.exif.is_none(), "stale summary after the file changed");

    let _ = std::fs::remove_dir_all(&dir);
}
