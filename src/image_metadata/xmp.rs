//! XMP (RDF/XML) parsing with `quick-xml`, tolerant of malformed packets.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use super::types::{IptcSummary, XmpAdjustments, XmpSummary};

const MAX_EVENTS: usize = 200_000;

type Props = HashMap<String, Vec<String>>;

/// Parses an XMP packet. When `include_iptc` is set the IPTC Core fields carried in
/// XMP are also returned (only used when both the IPTC and XMP toggles are on).
pub fn parse_xmp(xml: &[u8], include_iptc: bool) -> Option<(XmpSummary, Option<IptcSummary>)> {
    let text = decode_xmp_text(xml);
    let text = text.trim_end_matches('\0');
    let mut reader = Reader::from_reader(text.as_bytes());
    reader.config_mut().trim_text(false);
    let props = collect_properties(&mut reader);
    if props.is_empty() {
        return None;
    }

    let mut summary = XmpSummary {
        tiff_orientation: uint8_prop(&props, "tiff:Orientation"),
        crs_orientation: uint8_prop(&props, "crs:Orientation"),
        rating: int_prop(&props, "xmp:Rating"),
        label: string_prop(&props, "xmp:Label"),
        creator_tool: string_prop(&props, "xmp:CreatorTool"),
        title: string_prop(&props, "dc:title"),
        description: string_prop(&props, "dc:description"),
        rights: string_prop(&props, "dc:rights"),
        keywords: props.get("dc:subject").cloned().unwrap_or_default(),
        ..Default::default()
    };
    summary.keywords.retain(|k| !k.trim().is_empty());
    summary.adjustments = adjustments_from(&props);
    for (key, values) in &props {
        for value in values {
            if summary.fields.len() >= 256 {
                break;
            }
            summary.fields.push((key.clone(), value.clone()));
        }
    }
    summary.fields.sort();

    let iptc = if include_iptc {
        iptc_core_from(&props)
    } else {
        None
    };
    Some((summary, iptc))
}

/// XMP packets are UTF-8 in practice, but the spec allows UTF-16 (with or without a BOM),
/// and ExifTool's own samples are big-endian UTF-16.
fn decode_xmp_text(xml: &[u8]) -> String {
    if let Some(rest) = xml.strip_prefix(&[0xFE, 0xFF]) {
        return utf16_to_string(rest, u16::from_be_bytes);
    }
    if let Some(rest) = xml.strip_prefix(&[0xFF, 0xFE]) {
        return utf16_to_string(rest, u16::from_le_bytes);
    }
    if let Some(rest) = xml.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    // No BOM: a NUL in every other byte is UTF-16, not binary noise in UTF-8 text. The last
    // unit may be incomplete because a caller trimmed a trailing NUL.
    if xml.len() >= 4 {
        let pairs = xml.len() / 2;
        let even_nuls = xml
            .iter()
            .step_by(2)
            .take(pairs)
            .filter(|byte| **byte == 0)
            .count();
        let odd_nuls = xml
            .iter()
            .skip(1)
            .step_by(2)
            .take(pairs)
            .filter(|byte| **byte == 0)
            .count();
        if odd_nuls * 2 >= pairs && even_nuls == 0 {
            return utf16_to_string(xml, u16::from_le_bytes);
        }
        if even_nuls * 2 >= pairs && odd_nuls == 0 {
            return utf16_to_string(xml, u16::from_be_bytes);
        }
    }
    String::from_utf8_lossy(xml).into_owned()
}

fn utf16_to_string(bytes: &[u8], to_unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| to_unit([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

fn collect_properties(reader: &mut Reader<&[u8]>) -> Props {
    let mut map: Props = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut text_stack: Vec<(String, String)> = Vec::new();
    let mut li_text = String::new();
    let mut events = 0usize;

    loop {
        events += 1;
        if events > MAX_EVENTS {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = element_name(&e);
                collect_attributes(&e, &mut map);
                if is_li(&name) {
                    li_text.clear();
                } else if !is_rdf_container(&name) && !inside_li(&stack) {
                    text_stack.push((name.clone(), String::new()));
                }
                stack.push(name);
            }
            Ok(Event::Empty(e)) => {
                // Empty elements have no end event, so they never enter the stack.
                collect_attributes(&e, &mut map);
            }
            Ok(Event::Text(t)) => {
                if let Ok(text) = t.unescape() {
                    append_text(&text, &mut text_stack, &stack, &mut li_text);
                }
            }
            Ok(Event::CData(t)) => {
                let text = String::from_utf8_lossy(t.as_ref());
                append_text(&text, &mut text_stack, &stack, &mut li_text);
            }
            Ok(Event::End(_)) => {
                let popped = stack.pop();
                if popped.as_deref().map(is_li).unwrap_or(false) {
                    let key = stack
                        .iter()
                        .rev()
                        .find(|name| !is_rdf_container(name))
                        .cloned();
                    let value = li_text.trim().to_string();
                    if let Some(key) = key {
                        push_value(&mut map, &key, value);
                    }
                    li_text.clear();
                } else if let Some((key, value)) = text_stack.pop() {
                    let value = value.trim().to_string();
                    if !value.is_empty() {
                        push_value(&mut map, &key, value);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    map
}

fn append_text(
    text: &str,
    text_stack: &mut [(String, String)],
    stack: &[String],
    li_text: &mut String,
) {
    if stack.last().map(|name| is_li(name)).unwrap_or(false) {
        li_text.push_str(text);
    } else if let Some((_, buffer)) = text_stack.last_mut() {
        buffer.push_str(text);
    }
}

fn push_value(map: &mut Props, key: &str, value: String) {
    let value = value.trim_matches(['\0', ' ']).trim().to_string();
    if value.is_empty() {
        return;
    }
    let values = map.entry(key.to_string()).or_default();
    if values.len() < 512 {
        values.push(value);
    }
}

fn collect_attributes(element: &BytesStart<'_>, map: &mut Props) {
    for attr in element.attributes().flatten() {
        let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
        if key == "xmlns" || key.starts_with("xmlns:") {
            continue;
        }
        let local = local_name(&key);
        if matches!(
            local,
            "about" | "parseType" | "resource" | "ID" | "nodeID" | "datatype" | "lang"
        ) {
            continue;
        }
        if let Ok(value) = attr.unescape_value() {
            push_value(map, &key, value.into_owned());
        }
    }
}

fn element_name(element: &BytesStart<'_>) -> String {
    String::from_utf8_lossy(element.name().as_ref()).into_owned()
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn is_li(name: &str) -> bool {
    local_name(name) == "li"
}

fn is_rdf_container(name: &str) -> bool {
    matches!(
        local_name(name),
        "RDF" | "Description" | "Bag" | "Seq" | "Alt" | "li"
    )
}

fn inside_li(stack: &[String]) -> bool {
    stack.iter().any(|name| is_li(name))
}

fn string_prop(props: &Props, key: &str) -> Option<String> {
    props.get(key).and_then(|values| {
        values
            .iter()
            .find(|value| !value.trim().is_empty())
            .cloned()
    })
}

fn uint8_prop(props: &Props, key: &str) -> Option<u8> {
    string_prop(props, key)?.trim().parse::<u8>().ok()
}

fn int_prop(props: &Props, key: &str) -> Option<i32> {
    string_prop(props, key)?.trim().parse::<i32>().ok()
}

fn f32_prop(props: &Props, key: &str) -> Option<f32> {
    let value = string_prop(props, key)?.trim().parse::<f32>().ok()?;
    value.is_finite().then_some(value)
}

fn bool_prop(props: &Props, key: &str) -> Option<bool> {
    match string_prop(props, key)?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn adjustments_from(props: &Props) -> Option<XmpAdjustments> {
    let has_crs = props.keys().any(|key| key.starts_with("crs:"));
    if !has_crs {
        return None;
    }
    let mut adj = XmpAdjustments {
        crop_top: f32_prop(props, "crs:CropTop"),
        crop_left: f32_prop(props, "crs:CropLeft"),
        crop_bottom: f32_prop(props, "crs:CropBottom"),
        crop_right: f32_prop(props, "crs:CropRight"),
        crop_angle: f32_prop(props, "crs:CropAngle"),
        exposure: f32_prop(props, "crs:Exposure2012"),
        contrast: f32_prop(props, "crs:Contrast2012"),
        highlights: f32_prop(props, "crs:Highlights2012"),
        shadows: f32_prop(props, "crs:Shadows2012"),
        saturation: f32_prop(props, "crs:Saturation"),
        vibrance: f32_prop(props, "crs:Vibrance"),
        temperature: f32_prop(props, "crs:Temperature"),
        tint: f32_prop(props, "crs:Tint"),
        ..Default::default()
    };
    adj.grayscale = bool_prop(props, "crs:ConvertToGrayscale").unwrap_or(false);
    let crop_present = adj.crop_top.is_some()
        && adj.crop_left.is_some()
        && adj.crop_bottom.is_some()
        && adj.crop_right.is_some();
    adj.has_crop = bool_prop(props, "crs:HasCrop").unwrap_or(crop_present) && crop_present;
    Some(adj)
}

fn iptc_core_from(props: &Props) -> Option<IptcSummary> {
    let mut summary = IptcSummary {
        creator: string_prop(props, "dc:creator")
            .or_else(|| string_prop(props, "photoshop:Credit")),
        copyright: string_prop(props, "dc:rights"),
        headline: string_prop(props, "photoshop:Headline"),
        caption: string_prop(props, "dc:description"),
        keywords: props.get("dc:subject").cloned().unwrap_or_default(),
        credit: string_prop(props, "photoshop:Credit"),
        source: string_prop(props, "photoshop:Source"),
        city: string_prop(props, "photoshop:City")
            .or_else(|| string_prop(props, "Iptc4xmpCore:Location")),
        country: string_prop(props, "photoshop:Country")
            .or_else(|| string_prop(props, "Iptc4xmpCore:CountryCode")),
        date_created: string_prop(props, "photoshop:DateCreated")
            .or_else(|| string_prop(props, "xmp:CreateDate")),
        ..Default::default()
    };
    summary.keywords.retain(|k| !k.trim().is_empty());
    for (key, values) in props {
        if !(key.starts_with("Iptc4xmpCore:")
            || key.starts_with("photoshop:")
            || key.starts_with("dc:"))
        {
            continue;
        }
        for value in values {
            if summary.fields.len() >= 128 {
                break;
            }
            summary.fields.push((key.clone(), value.clone()));
        }
    }
    summary.fields.sort();
    let populated = summary.creator.is_some()
        || summary.copyright.is_some()
        || summary.headline.is_some()
        || summary.caption.is_some()
        || !summary.keywords.is_empty()
        || summary.credit.is_some()
        || summary.source.is_some()
        || summary.city.is_some()
        || summary.country.is_some()
        || summary.date_created.is_some()
        || !summary.fields.is_empty();
    populated.then_some(summary)
}
