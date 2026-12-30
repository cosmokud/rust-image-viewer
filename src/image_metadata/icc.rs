//! ICC profile summary via `moxcms`.
//!
//! The structured values are display-only; `profile_bytes` keeps the original blob
//! byte-identical because the pixel pipeline re-parses it with `moxcms`.

use moxcms::{ColorProfile, DataColorSpace, ProfileClass, ProfileText, RenderingIntent};

use super::types::IccSummary;

/// Returns `None` for profiles shorter than the 128-byte ICC header or ones `moxcms`
/// rejects. `fields` lists `Description` first (when present), then the fixed attributes,
/// then optional `DeviceModel`/`DeviceManufacturer`/`Copyright`.
pub fn parse_icc(bytes: &[u8]) -> Option<IccSummary> {
    if bytes.len() < 128 {
        return None;
    }
    let profile = ColorProfile::new_from_slice(bytes).ok()?;
    let description = profile.description.as_ref().map(profile_text);
    let color_space = data_color_space_name(profile.color_space).to_string();
    let pcs = data_color_space_name(profile.pcs).to_string();
    let profile_class = profile_class_name(profile.profile_class).to_string();
    let rendering_intent = rendering_intent_name(profile.rendering_intent).to_string();

    let mut fields = vec![
        ("ColorSpace".to_string(), color_space.clone()),
        ("PCS".to_string(), pcs.clone()),
        ("ProfileClass".to_string(), profile_class.clone()),
        ("RenderingIntent".to_string(), rendering_intent.clone()),
        ("Version".to_string(), format!("{:?}", profile.version())),
    ];
    if let Some(description) = &description {
        fields.insert(0, ("Description".to_string(), description.clone()));
    }
    if let Some(model) = &profile.device_model {
        fields.push(("DeviceModel".to_string(), profile_text(model)));
    }
    if let Some(manufacturer) = &profile.device_manufacturer {
        fields.push(("DeviceManufacturer".to_string(), profile_text(manufacturer)));
    }
    if let Some(copyright) = &profile.copyright {
        fields.push(("Copyright".to_string(), profile_text(copyright)));
    }

    Some(IccSummary {
        description,
        color_space: Some(color_space),
        pcs: Some(pcs),
        profile_class: Some(profile_class),
        rendering_intent: Some(rendering_intent),
        size_bytes: bytes.len(),
        profile_bytes: bytes.to_vec(),
        fields,
    })
}

/// Flattens a `moxcms` text field: `Description` prefers `unicode_string` when non-empty,
/// falling back to `ascii_string`, trimmed of NUL/space padding; `Localizable` values are
/// joined with `" / "` (untrimmed).
fn profile_text(text: &ProfileText) -> String {
    match text {
        ProfileText::PlainString(value) => value.clone(),
        ProfileText::Description(value) => {
            let text = if value.unicode_string.is_empty() {
                &value.ascii_string
            } else {
                &value.unicode_string
            };
            text.trim_matches(['\0', ' ']).to_string()
        }
        ProfileText::Localizable(values) => values
            .iter()
            .map(|value| value.value.clone())
            .collect::<Vec<_>>()
            .join(" / "),
    }
}

fn data_color_space_name(space: DataColorSpace) -> &'static str {
    match space {
        DataColorSpace::Xyz => "XYZ",
        DataColorSpace::Lab => "Lab",
        DataColorSpace::Luv => "Luv",
        DataColorSpace::YCbr => "YCbCr",
        DataColorSpace::Yxy => "Yxy",
        DataColorSpace::Rgb => "RGB",
        DataColorSpace::Gray => "Gray",
        DataColorSpace::Hsv => "HSV",
        DataColorSpace::Hls => "HLS",
        DataColorSpace::Cmyk => "CMYK",
        DataColorSpace::Cmy => "CMY",
        DataColorSpace::Color2 => "2-color",
        DataColorSpace::Color3 => "3-color",
        DataColorSpace::Color4 => "4-color",
        other => {
            // Color5..=Color15 (N-colorant ink spaces) and any future variants.
            let _ = other;
            "Other"
        }
    }
}

fn profile_class_name(class: ProfileClass) -> &'static str {
    match class {
        ProfileClass::InputDevice => "Input",
        ProfileClass::DisplayDevice => "Display",
        ProfileClass::OutputDevice => "Output",
        ProfileClass::DeviceLink => "DeviceLink",
        ProfileClass::ColorSpace => "ColorSpace",
        ProfileClass::Abstract => "Abstract",
        ProfileClass::Named => "Named",
    }
}

fn rendering_intent_name(intent: RenderingIntent) -> &'static str {
    match intent {
        RenderingIntent::Perceptual => "Perceptual",
        RenderingIntent::RelativeColorimetric => "Relative colorimetric",
        RenderingIntent::Saturation => "Saturation",
        RenderingIntent::AbsoluteColorimetric => "Absolute colorimetric",
    }
}
