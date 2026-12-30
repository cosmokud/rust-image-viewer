//! IPTC IIM (Information Interchange Model) parser: `0x1C <record> <dataset> <u16 BE len>`.
//! A length with bit 0x8000 set is the extended form: the low 15 bits give how many following
//! bytes (1..=4) hold the big-endian actual length.

use super::types::IptcSummary;

const MARKER: u8 = 0x1C;
// Hard stop after 4096 parsed datasets; also bounds bytewise resync scans on garbage.
const MAX_DATASETS: usize = 4096;

pub fn parse_iptc(data: &[u8]) -> Option<IptcSummary> {
    if data.is_empty() {
        return None;
    }
    let mut summary = IptcSummary::default();
    let mut utf8 = false;
    let mut i = 0usize;
    let mut datasets = 0usize;

    // Resync bytewise on MARKER so leading/trailing garbage does not abort the whole stream.
    while i < data.len() && datasets < MAX_DATASETS {
        if data[i] != MARKER {
            i += 1;
            continue;
        }
        if i + 2 >= data.len() {
            break;
        }
        let record = data[i + 1];
        let dataset = data[i + 2];
        i += 3;
        if i + 2 > data.len() {
            break;
        }
        let mut length = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        i += 2;
        if length & 0x8000 != 0 {
            let length_bytes = length & 0x7FFF;
            if length_bytes == 0 || length_bytes > 4 || i + length_bytes > data.len() {
                break;
            }
            let mut value = 0usize;
            for byte in &data[i..i + length_bytes] {
                value = (value << 8) | usize::from(*byte);
            }
            length = value;
            i += length_bytes;
        }
        // Truncated payload: stop here but keep the datasets already parsed.
        if i + length > data.len() {
            break;
        }
        let value = &data[i..i + length];
        i += length;
        datasets += 1;

        // Record 1:90 is CodedCharacterSet; only the exact UTF-8 escape "ESC % G" flips
        // decoding. Only record 2 (Application Record) contributes summary fields.
        if record == 1 && dataset == 90 {
            utf8 = value == b"ESC % G";
            continue;
        }
        if record != 2 || value.is_empty() {
            continue;
        }
        let text = decode_text(value, utf8);
        let text = text.trim_matches(['\0', ' ']).trim().to_string();
        if text.is_empty() {
            continue;
        }
        // Record-2 scalars are last-wins; keywords accumulate.
        match dataset {
            25 => summary.keywords.push(text.clone()),
            120 => summary.caption = Some(text.clone()),
            105 => summary.headline = Some(text.clone()),
            80 => summary.creator = Some(text.clone()),
            116 => summary.copyright = Some(text.clone()),
            110 => summary.credit = Some(text.clone()),
            115 => summary.source = Some(text.clone()),
            90 => summary.city = Some(text.clone()),
            101 => summary.country = Some(text.clone()),
            55 => summary.date_created = Some(text.clone()),
            _ => {}
        }
        summary.fields.push((
            format!("{} ({record}:{dataset:02})", dataset_name(record, dataset)),
            text,
        ));
    }

    if summary.fields.is_empty() && summary.keywords.is_empty() {
        None
    } else {
        Some(summary)
    }
}

// UTF-8 lossy only when the coded charset announced it; otherwise Windows-1252.
fn decode_text(value: &[u8], utf8: bool) -> String {
    if utf8 {
        return String::from_utf8_lossy(value).into_owned();
    }
    value.iter().map(|b| cp1252_char(*b)).collect()
}

// Windows-1252 0x80..=0x9F table; undefined slots map to the matching C1 control char (the
// table keeps the raw code point, e.g. 0x81 -> U+0081, rather than replacing it).
fn cp1252_char(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{8D}',
        '\u{017D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}',
        '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}',
        '\u{9D}', '\u{017E}', '\u{0178}',
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        other => char::from(other),
    }
}

// Subset of record 1/2 dataset names; unknown pairs render as "Dataset".
fn dataset_name(record: u8, dataset: u8) -> &'static str {
    match (record, dataset) {
        (2, 5) => "ObjectName",
        (2, 10) => "Urgency",
        (2, 15) => "Category",
        (2, 20) => "SupplementalCategories",
        (2, 25) => "Keywords",
        (2, 30) => "ReleaseDate",
        (2, 35) => "ReleaseTime",
        (2, 40) => "SpecialInstructions",
        (2, 55) => "DateCreated",
        (2, 60) => "TimeCreated",
        (2, 62) => "DigitalCreationDate",
        (2, 63) => "DigitalCreationTime",
        (2, 65) => "OriginatingProgram",
        (2, 70) => "ProgramVersion",
        (2, 80) => "Byline",
        (2, 85) => "BylineTitle",
        (2, 90) => "City",
        (2, 92) => "Sublocation",
        (2, 95) => "ProvinceState",
        (2, 100) => "CountryCode",
        (2, 101) => "CountryName",
        (2, 103) => "OriginalTransmissionReference",
        (2, 105) => "Headline",
        (2, 110) => "Credit",
        (2, 115) => "Source",
        (2, 116) => "CopyrightNotice",
        (2, 118) => "Contact",
        (2, 120) => "CaptionAbstract",
        (2, 122) => "WriterEditor",
        (2, 125) => "RasterizedCaption",
        (2, 131) => "ImageOrientation",
        (2, 135) => "LanguageID",
        (2, 150) => "AudioType",
        (2, 200) => "ObjectPreviewFileFormat",
        (1, 5) => "Destination",
        (1, 20) => "FileFormat",
        (1, 22) => "FileFormatVersion",
        (1, 30) => "ServiceIdentifier",
        (1, 40) => "EnvelopeNumber",
        (1, 50) => "ProductID",
        (1, 70) => "EnvelopePriority",
        (1, 90) => "CodedCharacterSet",
        (1, 100) => "UniqueObjectName",
        _ => "Dataset",
    }
}
