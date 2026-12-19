//! Preset files: render, parse, rewrite, and the built-in/user preset lifecycle.

#![allow(unused_imports)]

use super::*;

use crate::config::{
    optional_binding_to_string, optional_mark_key_to_string, optional_shortcut_modifier_to_string,
    parse_binding_list, parse_bool, parse_optional_binding, parse_optional_mark_key,
    parse_optional_shortcut_modifier, parse_rgb_triplet, Action, Config, ImageFilter,
    MangaVirtualizationBackend, StartupWindowMode, TextureFilter, VideoSeekPolicy,
    WindowTitlePathMode,
};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

const CANONICAL_SECTIONS: [&str; 5] = ["Settings", "Image", "Video", "Performance", "Shortcuts"];

/// Maps a deprecated `gallery_*` preset key to its canonical `masonry_*` setting key.
pub(crate) fn deprecated_gallery_alias(key: &str) -> Option<&'static str> {
    match key.to_ascii_lowercase().as_str() {
        "gallery_pan" => Some("masonry_pan"),
        "gallery_goto_file" => Some("masonry_goto_file"),
        "gallery_freehand_autoscroll" => Some("masonry_freehand_autoscroll"),
        "gallery_mark_file" => Some("masonry_mark_file"),
        "gallery_toggle_mark_file" => Some("masonry_toggle_mark_file"),
        "gallery_pan_up" => Some("masonry_pan_up"),
        "gallery_pan_down" => Some("masonry_pan_down"),
        "gallery_pan_left" => Some("masonry_pan_left"),
        "gallery_pan_right" => Some("masonry_pan_right"),
        "gallery_pan_up_2" => Some("masonry_pan_up_2"),
        "gallery_pan_down_2" => Some("masonry_pan_down_2"),
        "gallery_pan_up_3" => Some("masonry_pan_up_3"),
        "gallery_pan_down_3" => Some("masonry_pan_down_3"),
        "gallery_scroll_up" => Some("masonry_scroll_up"),
        "gallery_scroll_down" => Some("masonry_scroll_down"),
        "gallery_zoom_in" => Some("masonry_zoom_in"),
        "gallery_zoom_out" => Some("masonry_zoom_out"),
        _ => None,
    }
}

/// Resolves a preset key to `(setting_id, is_deprecated_alias)`.
pub(crate) fn resolve_preset_key(key: &str) -> Option<(usize, bool)> {
    if let Some(id) = setting_index_for_key(key) {
        return Some((id, false));
    }
    let canonical = deprecated_gallery_alias(key)?;
    setting_index_for_key(canonical).map(|id| (id, true))
}

fn canonical_section_header(name: &str) -> Option<&'static str> {
    CANONICAL_SECTIONS
        .iter()
        .copied()
        .find(|section| section.eq_ignore_ascii_case(name.trim()))
}

pub fn render_preset(name: &str, builtin: bool, values: &[(usize, SettingValue)]) -> String {
    let kind = if builtin {
        "builtin (read-only)"
    } else {
        "user"
    };
    let mut out = String::with_capacity(6144);
    out.push_str("; rust-image-viewer settings preset\n");
    out.push_str(&format!("; preset: {name}\n"));
    out.push_str(&format!("; kind: {kind}\n"));
    out.push_str("; This file is the live app config while the preset is loaded.\n");
    out.push_str("; [State] is never stored here; it lives in state.ini.\n");
    out.push_str("; Hand-editing is safe: bad values are clamped and unknown keys disabled.\n");

    for target_section in CANONICAL_SECTIONS {
        let mut section_written = false;
        let mut group = "";
        for setting in SETTINGS
            .iter()
            .filter(|setting| section_of(setting) == target_section)
        {
            let Some((_, value)) = values.iter().find(|(id, _)| *id == setting.id) else {
                continue;
            };
            if !section_written {
                out.push_str(&format!("\n[{target_section}]\n"));
                section_written = true;
            }
            if group != setting.group {
                if !group.is_empty() {
                    out.push('\n');
                }
                group = setting.group;
            }
            out.push_str(setting.key);
            let text = value_text(setting, value);
            if text.is_empty() {
                // Empty binding list stays `key =` so it parses back to an empty list, not defaults.
                out.push_str(" =\n");
            } else {
                out.push_str(" = ");
                out.push_str(&text);
                out.push('\n');
            }
        }
    }
    out
}

/// One raw INI token -> typed value. The error text is what `parse_preset` warns with.
pub fn parse_value(setting: &Setting, raw: &str) -> Result<SettingValue, String> {
    if setting.key == "default_volume" {
        if raw.eq_ignore_ascii_case("remember") {
            return Ok(SettingValue::Text("remember".to_string()));
        }
        return match raw.parse::<f64>() {
            Ok(value) if value.is_finite() => {
                let clamped = (value.clamp(0.0, 1.0) * 100.0).round() / 100.0;
                Ok(SettingValue::Num(clamped))
            }
            _ => Err(format!(
                "`{}` needs `remember` or a number (0.0-1.0), got `{raw}`",
                setting.key
            )),
        };
    }
    match setting.kind {
        SettingKind::Bool => parse_bool(raw)
            .map(SettingValue::Bool)
            .ok_or_else(|| format!("`{}` needs true/false, got `{raw}`", setting.key)),
        SettingKind::Int { .. } | SettingKind::Float { .. } => match raw.parse::<f64>() {
            Ok(value) if value.is_finite() => Ok(SettingValue::Num(value)),
            _ => Err(format!("`{}` needs a number, got `{raw}`", setting.key)),
        },
        _ => Ok(SettingValue::Text(raw.to_string())),
    }
}

/// Parse result plus the setting ids the file actually mentioned (comments ignored).
pub(crate) struct ParsedPreset {
    pub values: Vec<(usize, SettingValue)>,
    pub warnings: Vec<String>,
    present: Vec<bool>,
}

impl ParsedPreset {
    pub(crate) fn has_key(&self, key: &str) -> bool {
        setting_index_for_key(key)
            .and_then(|id| self.present.get(id))
            .copied()
            .unwrap_or(false)
    }
}

/// Accepts `key = value` lines anywhere, `;`/`#` comments and `[Section]` headers; unknown or
/// unparsable keys come back as warnings so a partially broken preset still loads.
pub(crate) fn parse_preset_detailed(content: &str) -> ParsedPreset {
    let content = content.trim_start_matches('\u{feff}');
    // Track `(id, value, is_alias)` so an explicit canonical key always beats a deprecated alias.
    let mut entries: Vec<(usize, SettingValue, bool)> = Vec::with_capacity(SETTINGS.len());
    let mut present = vec![false; SETTINGS.len()];
    let mut warnings = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with(';')
            || line.starts_with('#')
            || line.starts_with('[')
        {
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let (key, raw) = (key.trim(), raw.trim());
        let Some((id, is_alias)) = resolve_preset_key(key) else {
            warnings.push(format!("unknown key `{key}` ignored"));
            continue;
        };
        present[id] = true;
        let value = match parse_value(&SETTINGS[id], raw) {
            Ok(value) => value,
            Err(warning) => {
                warnings.push(warning);
                continue;
            }
        };
        if let Some(existing) = entries
            .iter_mut()
            .find(|(existing_id, _, _)| *existing_id == id)
        {
            let is_default_for_id = |val: &SettingValue| {
                let mut probe = Config::default();
                if set_without_cross_guards(&mut probe, id, val).is_err() {
                    return false;
                }
                default_value(id).is_some_and(|def| get(&probe, id) == *def)
            };
            if existing.2 && !is_alias {
                // Earlier entry was a deprecated alias; explicit canonical key wins unless the
                // canonical key is still default while the deprecated alias was customized.
                if !is_default_for_id(&value) || is_default_for_id(&existing.1) {
                    existing.1 = value;
                }
                existing.2 = false;
            } else if !existing.2 && is_alias {
                // Earlier entry was explicit canonical key; deprecated alias only wins if the
                // canonical key is still default while the alias was customized.
                if is_default_for_id(&existing.1) && !is_default_for_id(&value) {
                    existing.1 = value;
                }
            } else {
                warnings.push(format!("duplicate key `{key}` ignored"));
            }
            continue;
        }
        entries.push((id, value, is_alias));
    }
    entries.sort_by_key(|(id, _, _)| *id);
    let values = entries
        .into_iter()
        .map(|(id, value, _)| (id, value))
        .collect();
    ParsedPreset {
        values,
        warnings,
        present,
    }
}

/// Accepts `key = value` lines anywhere, `;`/`#` comments and `[Section]` headers; unknown or
/// unparsable keys come back as warnings so a partially broken preset still loads.
pub fn parse_preset(content: &str) -> (Vec<(usize, SettingValue)>, Vec<String>) {
    let parsed = parse_preset_detailed(content);
    (parsed.values, parsed.warnings)
}

pub(crate) fn split_line_ending(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    }
}

/// Rewrites only what is wrong: a known key whose text differs from the canonical value gets that
/// value back (this is what clamps `zoom_step = 999`), unknown or duplicate keys are commented out
/// with the reason instead of deleted, and keys missing from the file are inserted under their
/// existing section (or appended if the section is absent). Comments, blank lines and ordering
/// are kept byte-for-byte.
pub fn rewrite_preset(content: &str, values: &[(usize, SettingValue)]) -> (String, Vec<String>) {
    let content = content.trim_start_matches('\u{feff}');
    let mut wanted: Vec<Option<String>> = SETTINGS.iter().map(|_| None).collect();
    for (id, value) in values {
        if let Some(slot) = wanted.get_mut(*id) {
            *slot = Some(value_text(&SETTINGS[*id], value));
        }
    }

    // Pre-scan explicit (non-alias) keys so deprecated `gallery_*` lines can be commented out
    // when their canonical `masonry_*` key is already present in the file.
    let mut has_explicit = vec![false; SETTINGS.len()];
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with(';')
            || trimmed.starts_with('#')
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        {
            continue;
        }
        if let Some((lhs, _)) = trimmed.split_once('=') {
            if let Some((id, false)) = resolve_preset_key(lhs.trim()) {
                has_explicit[id] = true;
            }
        }
    }

    let mut seen = vec![false; SETTINGS.len()];
    let mut warnings = Vec::new();
    let mut lines_out: Vec<String> = Vec::new();
    let mut current_section: Option<&'static str> = None;
    let mut section_insert_pos: Vec<(&'static str, usize)> = Vec::new();

    let update_section_pos =
        |positions: &mut Vec<(&'static str, usize)>, sec: &'static str, pos: usize| {
            if let Some((_, existing)) = positions.iter_mut().find(|(s, _)| *s == sec) {
                *existing = pos;
            } else {
                positions.push((sec, pos));
            }
        };

    for line in content.split_inclusive('\n') {
        let (body, ending) = split_line_ending(line);
        let trimmed = body.trim();
        if trimmed.is_empty() {
            lines_out.push(format!("{body}{ending}"));
            continue;
        }
        if trimmed.starts_with(';') || trimmed.starts_with('#') {
            lines_out.push(format!("{body}{ending}"));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current_section = canonical_section_header(&trimmed[1..trimmed.len() - 1]);
            lines_out.push(format!("{body}{ending}"));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        }

        let Some((lhs, rhs)) = body.split_once('=') else {
            warnings.push(format!(
                "disabled a line that is not `key = value`: {trimmed}"
            ));
            lines_out.push(format!(
                "; {body}   ; disabled: not a key = value line{ending}"
            ));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        };
        let key = lhs.trim();
        let Some((id, is_alias)) = resolve_preset_key(key) else {
            warnings.push(format!("disabled unknown setting key `{key}`"));
            lines_out.push(format!(
                "; {body}   ; disabled: unknown setting key `{key}`{ending}"
            ));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        };
        if is_alias && (has_explicit[id] || seen[id]) {
            let canonical = SETTINGS[id].key;
            warnings.push(format!(
                "disabled deprecated alias `{key}` (use `{canonical}`)"
            ));
            lines_out.push(format!(
                "; {body}   ; disabled: replaced by `{canonical}`{ending}"
            ));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        }
        if seen[id] {
            warnings.push(format!("disabled duplicate setting key `{key}`"));
            lines_out.push(format!(
                "; {body}   ; disabled: duplicate setting key `{key}`{ending}"
            ));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        }
        seen[id] = true;
        let Some(want) = wanted[id].as_deref() else {
            lines_out.push(format!("{body}{ending}"));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        };
        if is_alias {
            let canonical = SETTINGS[id].key;
            warnings.push(format!("renamed deprecated alias `{key}` to `{canonical}`"));
            if want.is_empty() {
                lines_out.push(format!("{canonical} ={ending}"));
            } else {
                lines_out.push(format!("{canonical} = {want}{ending}"));
            }
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        }
        if rhs.trim() == want {
            lines_out.push(format!("{body}{ending}"));
            if let Some(sec) = current_section {
                update_section_pos(&mut section_insert_pos, sec, lines_out.len());
            }
            continue;
        }
        warnings.push(format!("`{key}` set to `{want}`"));
        let mut rewritten_line = String::with_capacity(body.len() + want.len() + 4);
        rewritten_line.push_str(lhs);
        rewritten_line.push('=');
        let spacing = &rhs[..rhs.len() - rhs.trim_start().len()];
        if spacing.is_empty() && !want.is_empty() {
            rewritten_line.push(' ');
        } else {
            rewritten_line.push_str(spacing);
        }
        rewritten_line.push_str(want);
        rewritten_line.push_str(ending);
        lines_out.push(rewritten_line);
        if let Some(sec) = current_section {
            update_section_pos(&mut section_insert_pos, sec, lines_out.len());
        }
    }

    // Collect missing keys grouped by canonical section.
    let mut insertions: Vec<(usize, Vec<String>)> = Vec::new();
    let mut appended_sections: Vec<(&'static str, Vec<String>)> = Vec::new();
    for target_section in CANONICAL_SECTIONS {
        let mut missing_lines = Vec::new();
        for setting in SETTINGS
            .iter()
            .filter(|setting| section_of(setting) == target_section)
        {
            if seen[setting.id] || wanted[setting.id].is_none() {
                continue;
            }
            let text = wanted[setting.id].as_deref().unwrap_or_default();
            if text.is_empty() {
                missing_lines.push(format!("{} =\n", setting.key));
            } else {
                missing_lines.push(format!("{} = {text}\n", setting.key));
            }
        }
        if missing_lines.is_empty() {
            continue;
        }
        if let Some(&(_, pos)) = section_insert_pos
            .iter()
            .find(|(s, _)| *s == target_section)
        {
            insertions.push((pos, missing_lines));
        } else {
            appended_sections.push((target_section, missing_lines));
        }
    }

    // Insert into existing sections from bottom to top so earlier indices stay valid.
    insertions.sort_by(|a, b| b.0.cmp(&a.0));
    for (pos, missing_lines) in insertions {
        if pos > 0 && !lines_out[pos - 1].ends_with('\n') {
            lines_out[pos - 1].push('\n');
        }
        lines_out.splice(pos..pos, missing_lines);
    }

    let mut out = String::with_capacity(content.len() + 256);
    for line in lines_out {
        out.push_str(&line);
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for (target_section, missing_lines) in appended_sections {
        out.push_str(&format!("\n[{target_section}]\n"));
        for line in missing_lines {
            out.push_str(&line);
        }
    }
    (out, warnings)
}

/// Resolved once per process: callers hit this every frame from the modal header, so the
/// `create_dir_all` must not run per call.
pub fn presets_dir() -> PathBuf {
    pub(crate) static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Config::config_dir().join("presets");
        let _ = fs::create_dir_all(&dir);
        dir
    })
    .clone()
}

pub fn preset_path(name: &str) -> PathBuf {
    presets_dir().join(format!("{name}.ini"))
}

pub fn default_preset_path() -> PathBuf {
    preset_path("default")
}

/// Built-ins are immutable by regeneration: any edit or deletion on disk is overwritten
/// with the embedded template.
pub fn ensure_builtin_presets() -> io::Result<()> {
    ensure_builtin_presets_in(&presets_dir())
}

pub(crate) fn ensure_builtin_presets_in(dir: &std::path::Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    for (name, template) in BUILTIN_PRESETS {
        let path = dir.join(format!("{name}.ini"));
        if fs::read(&path).ok().as_deref() != Some(template.as_bytes()) {
            fs::write(&path, template)?;
        }
    }
    Ok(())
}

pub fn is_builtin(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("default")
}

pub(crate) fn builtin_rank(name: &str) -> u8 {
    if is_builtin(name) {
        0
    } else {
        1
    }
}

pub fn list_presets() -> Vec<PresetEntry> {
    list_presets_in(&presets_dir())
}

pub(crate) fn list_presets_in(dir: &std::path::Path) -> Vec<PresetEntry> {
    let mut entries = Vec::new();
    if let Ok(read_dir) = fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            let is_ini = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ini"));
            if !is_ini {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let name = name.to_string();
            let builtin = is_builtin(&name);
            entries.push(PresetEntry {
                name,
                builtin,
                path,
            });
        }
    }
    entries.sort_by(|a, b| {
        builtin_rank(&a.name)
            .cmp(&builtin_rank(&b.name))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
    });
    entries
}

/// Writes a preset through the surgical rewriter: a preset that already exists on disk keeps its
/// comments and ordering, only the value text of known keys is normalized. Missing files get the
/// full template render.
pub fn save_preset(name: &str, values: &[(usize, SettingValue)]) -> io::Result<PathBuf> {
    let name = sanitize_preset_name(name)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    if is_builtin(&name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "built-in presets are read-only",
        ));
    }
    let path = preset_path(&name);
    let content = match fs::read_to_string(&path) {
        Ok(existing) => rewrite_preset(&existing, values).0,
        Err(_) => render_preset(&name, false, values),
    };
    fs::write(&path, content)?;
    Ok(path)
}

/// Resets an existing user preset to the hardcoded defaults (`default.ini` values).
pub fn reset_preset(name: &str) -> io::Result<PathBuf> {
    let name = sanitize_preset_name(name)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    if is_builtin(&name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "built-in presets are read-only",
        ));
    }
    let path = preset_path(&name);
    let values = capture(&Config::default());
    fs::write(&path, render_preset(&name, false, &values))?;
    Ok(path)
}

/// Creates `user.ini` with the exact bytes of `default.ini` when no user preset exists yet.
/// Returns the name of the preset that should become active.
pub fn ensure_user_preset() -> io::Result<String> {
    ensure_user_preset_in(&presets_dir())
}

pub(crate) fn ensure_user_preset_in(dir: &std::path::Path) -> io::Result<String> {
    ensure_builtin_presets_in(dir)?;
    if let Some(entry) = list_presets_in(dir)
        .into_iter()
        .find(|entry| !entry.builtin)
    {
        return Ok(entry.name);
    }
    let default_bytes = fs::read(dir.join("default.ini"))
        .unwrap_or_else(|_| BUILTIN_PRESETS[0].1.as_bytes().to_vec());
    fs::write(dir.join("user.ini"), default_bytes)?;
    Ok("user".to_string())
}

pub fn delete_preset(name: &str) -> io::Result<()> {
    let name = sanitize_preset_name(name)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    if is_builtin(&name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "built-in presets are read-only",
        ));
    }
    fs::remove_file(presets_dir().join(format!("{name}.ini")))
}

pub fn rename_preset(old: &str, new: &str) -> io::Result<()> {
    let old = sanitize_preset_name(old)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let new = sanitize_preset_name(new)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    if is_builtin(&old) || is_builtin(&new) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "built-in presets are read-only",
        ));
    }
    let dir = presets_dir();
    fs::rename(
        dir.join(format!("{old}.ini")),
        dir.join(format!("{new}.ini")),
    )
}

pub(crate) fn is_reserved_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "default" | "dev" | "config" | "con" | "prn" | "aux" | "nul"
    ) {
        return true;
    }
    for prefix in ["com", "lpt"] {
        if let Some(digit) = lower.strip_prefix(prefix) {
            if digit.len() == 1 && matches!(digit.as_bytes()[0], b'1'..=b'9') {
                return true;
            }
        }
    }
    false
}

pub fn sanitize_preset_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Preset name cannot be empty.".to_string());
    }
    if name.chars().count() > 48 {
        return Err("Preset name is too long (max 48 characters).".to_string());
    }
    if name.starts_with('.') {
        return Err("Preset name cannot start with a dot.".to_string());
    }
    if name.ends_with('.') || name.ends_with(char::is_whitespace) {
        return Err("Preset name cannot end with a dot or a space.".to_string());
    }
    let illegal = |c: char| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
    if name.contains(illegal) || name.contains(char::is_control) {
        return Err(
            "Preset name cannot contain < > : \" / \\ | ? * or control characters.".to_string(),
        );
    }
    if is_reserved_name(name) {
        return Err(format!("'{name}' is a reserved preset name."));
    }
    Ok(name.to_string())
}

#[derive(Clone, Debug)]
pub struct PresetEntry {
    pub name: String,
    pub builtin: bool,
    pub path: PathBuf,
}

/// Built-in presets, embedded so they cannot drift from the code defaults.
pub(crate) const BUILTIN_PRESETS: [(&str, &str); 1] =
    [("default", include_str!("../../assets/presets/default.ini"))];
