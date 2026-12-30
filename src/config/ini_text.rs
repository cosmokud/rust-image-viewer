//! Value parsers and formatters shared by the registry, legacy INI reader, and state writer.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Strips a leading UTF-8 BOM and, when the first line is a bare `[major.minor.patch]` legacy
/// config-version tag (not a real INI section), that line plus following newlines. Returns
/// `(content, stripped_version_tag)`.
pub(crate) fn strip_legacy_config_version_tag(content: &str) -> (Cow<'_, str>, bool) {
    let content = content.trim_start_matches('\u{feff}');
    let Some(first_line) = content.lines().next() else {
        return (Cow::Borrowed(content), false);
    };

    if !is_config_version_tag_line(first_line) {
        return (Cow::Borrowed(content), false);
    }

    let remaining = &content[first_line.len()..];
    let remaining = remaining.trim_start_matches(&['\r', '\n'][..]);
    (Cow::Owned(remaining.to_string()), true)
}

/// True when the trimmed line is exactly `[x.y.z]` with three numeric parts.
pub(crate) fn is_config_version_tag_line(line: &str) -> bool {
    let trimmed = line.trim();
    if !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
        return false;
    }

    let version = &trimmed[1..trimmed.len() - 1];
    is_semver_triplet(version)
}

pub(crate) fn is_semver_triplet(version: &str) -> bool {
    let mut parts = version.split('.');

    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(major), Some(minor), Some(patch), None) => [major, minor, patch]
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit())),
        _ => false,
    }
}

/// `Display` text, appending `.0` when there is no `.` or exponent (`0` -> `0.0`, `1` -> `1.0`)
/// so the state-file volume always stays float-shaped.
pub(crate) fn format_with_optional_trailing_zero_f64(value: f64) -> String {
    let mut value_str = format!("{}", value);
    if !value_str.contains('.') && !value_str.contains('e') && !value_str.contains('E') {
        value_str.push_str(".0");
    }
    value_str
}

/// Case-insensitive `1/true/yes/y/on` or `0/false/no/n/off`; anything else is `None`.
pub(crate) fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_lowercase().as_str() {
        "1" | "true" | "yes" | "y" | "on" => Some(true),
        "0" | "false" | "no" | "n" | "off" => Some(false),
        _ => None,
    }
}

/// `none`/`off`/`disabled` (case-insensitive) -> `Some(None)`; a valid binding ->
/// `Some(Some(_))`; an invalid token -> `None`, telling callers to keep the previous value.
pub(crate) fn parse_optional_binding(value: &str) -> Option<Option<InputBinding>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none")
        || value.eq_ignore_ascii_case("off")
        || value.eq_ignore_ascii_case("disabled")
    {
        return Some(None);
    }

    parse_input_binding(value).map(Some)
}

/// `none`/`off`/`disabled` -> `Some(None)`; otherwise parses a `ShortcutKey` (numpad first).
/// Invalid tokens -> `None` so the caller keeps the previous value.
pub(crate) fn parse_optional_mark_key(value: &str) -> Option<Option<ShortcutKey>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none")
        || value.eq_ignore_ascii_case("off")
        || value.eq_ignore_ascii_case("disabled")
    {
        return Some(None);
    }

    ShortcutKey::parse(value).map(Some)
}

/// `none`/`off`/`disabled` -> `Some(None)`; otherwise parses a non-empty `ShortcutModifier`.
/// Invalid tokens -> `None` so the caller keeps the previous value.
pub(crate) fn parse_optional_shortcut_modifier(value: &str) -> Option<Option<ShortcutModifier>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none")
        || value.eq_ignore_ascii_case("off")
        || value.eq_ignore_ascii_case("disabled")
    {
        return Some(None);
    }

    ShortcutModifier::from_str(value).map(Some)
}

/// `r, g, b` with three `u8` (0-255) parts. Empty comma-separated segments are ignored
/// (so trailing commas are tolerated); anything other than exactly three parts fails.
pub(crate) fn parse_rgb_triplet(value: &str) -> Option<[u8; 3]> {
    let parts: Vec<&str> = value
        .split(',')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let r = parts[0].parse::<u8>().ok()?;
    let g = parts[1].parse::<u8>().ok()?;
    let b = parts[2].parse::<u8>().ok()?;
    Some([r, g, b])
}
