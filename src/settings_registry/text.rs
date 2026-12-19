//! Value formatting, section names and cross-setting guards.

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

pub(crate) fn value_text(setting: &Setting, value: &SettingValue) -> String {
    match value {
        SettingValue::Bool(value) => {
            if *value {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        SettingValue::Num(value) => format_value(*value, setting.decimals()),
        SettingValue::Text(text) => text.clone(),
    }
}

pub(crate) fn section_of(setting: &Setting) -> &'static str {
    // Keep existing INI sections stable when settings move between UI tabs.
    match setting.key {
        "show_loading_spinners"
        | "solo_navigation_loading_delay_ms"
        | "solo_navigation_loading_overlay_opacity" => return "Performance",
        "vsync"
        | "metadata_cache_max_size_mb"
        | "masonry_metadata_ram_cache_limit_mb"
        | "manga_virtualization_backend" => return "Settings",
        _ => {}
    }
    match setting.tab {
        SettingsTab::Image => "Image",
        SettingsTab::Video => "Video",
        SettingsTab::Performance => "Performance",
        SettingsTab::Shortcuts => "Shortcuts",
        _ => "Settings",
    }
}

/// Human-readable display label for an enum setting option in the Settings UI.
/// Raw canonical INI values remain unchanged on disk and in `SettingKind::Enum`.
pub fn format_enum_option<'a>(setting_key: &str, raw: &'a str) -> &'a str {
    match (setting_key, raw) {
        ("theme", "system") => "System (follow Windows)",
        ("theme", "light") => "Light",
        ("theme", "dark") => "Dark",
        ("startup_window_mode", "floating") => "Floating",
        ("startup_window_mode", "fullscreen") => "Fullscreen",
        ("window_title_show_full_path", "auto") => "Auto",
        ("window_title_show_full_path", "true") => "Always",
        ("window_title_show_full_path", "false") => "Never",
        ("copy_path_separator", "forward_slash") => "Forward slashes ( / )",
        ("copy_path_separator", "native") => "Native",
        ("fullscreen_mode", "borderless") => "Borderless",
        ("fullscreen_mode", "windowed") => "Windowed",
        ("manga_virtualization_backend", "auto") => "Auto",
        ("manga_virtualization_backend", "linear") => "Linear",
        ("manga_virtualization_backend", "rtree") => "R-tree",
        ("muted_by_default", "true") => "Always",
        ("muted_by_default", "false") => "Never",
        ("muted_by_default", "remember") => "Remember",
        ("default_volume", "remember") => "Remember",
        ("default_volume", "number") => "Fixed level",
        ("seek_policy", "adaptive") => "Adaptive",
        ("seek_policy", "accurate") => "Accurate",
        ("seek_policy", "keyframe") => "Keyframe",
        ("downscale_filter" | "gif_resize_filter", "nearest") => "Nearest",
        ("downscale_filter" | "gif_resize_filter", "triangle") => "Triangle",
        ("downscale_filter" | "gif_resize_filter", "catmullrom") => "Catmull-Rom",
        ("downscale_filter" | "gif_resize_filter", "gaussian") => "Gaussian",
        ("downscale_filter" | "gif_resize_filter", "lanczos3") => "Lanczos3",
        (
            "texture_filter_static" | "texture_filter_animated" | "texture_filter_video",
            "nearest",
        ) => "Nearest",
        (
            "texture_filter_static" | "texture_filter_animated" | "texture_filter_video",
            "linear",
        ) => "Linear",
        ("subtitle_font_family", "default") => "Default (built-in)",
        ("subtitle_font_family", "sans_serif") => "Sans serif (Segoe UI)",
        ("subtitle_font_family", "clean_sans") => "Clean sans (Arial)",
        ("subtitle_font_family", "wide_sans") => "Wide sans (Verdana)",
        ("subtitle_font_family", "serif") => "Serif (Georgia)",
        ("subtitle_font_family", "monospace") => "Monospace (Hack)",
        ("subtitle_text_edge", "none") => "None",
        ("subtitle_text_edge", "shadow") => "Shadow",
        ("subtitle_text_edge", "outline") => "Outline",
        _ => raw,
    }
}

pub(crate) fn as_num(value: &SettingValue) -> Result<f64, String> {
    match value {
        SettingValue::Bool(value) => Ok(if *value { 1.0 } else { 0.0 }),
        SettingValue::Num(value) => Ok(*value),
        SettingValue::Text(text) => text
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("`{text}` is not a number")),
    }
}

pub(crate) fn as_bool(value: &SettingValue) -> Result<bool, String> {
    match value {
        SettingValue::Bool(value) => Ok(*value),
        SettingValue::Num(value) => Ok(*value != 0.0),
        SettingValue::Text(text) => {
            parse_bool(text).ok_or_else(|| format!("`{text}` is not true/false"))
        }
    }
}

pub(crate) fn as_text(value: &SettingValue, decimals: usize) -> Result<String, String> {
    match value {
        SettingValue::Bool(value) => Ok(if *value { "true" } else { "false" }.to_string()),
        SettingValue::Num(value) => Ok(format_value(*value, decimals)),
        SettingValue::Text(text) => Ok(text.clone()),
    }
}

pub(crate) fn set_value(
    config: &mut Config,
    setting: &Setting,
    value: &SettingValue,
) -> Result<(), String> {
    match setting.kind {
        SettingKind::Bool => set_bool(config, setting.id, as_bool(value)?),
        SettingKind::Int { .. } => {
            let value = as_num(value)?;
            if !value.is_finite() {
                return Err("value must be finite".to_string());
            }
            set_num_field(config, setting.id, int_setting_value(setting.kind, value));
        }
        SettingKind::Float { min, max, .. } => {
            let value = as_num(value)?;
            if !value.is_finite() {
                return Err("value must be finite".to_string());
            }
            set_num_field(config, setting.id, value.clamp(min, max));
        }
        _ => set_text(config, setting, &as_text(value, setting.decimals())?)?,
    }
    Ok(())
}

/// The value an integer setting actually stores for a requested `value`. Slider bounds clamp by
/// default. A `slider_only` kind clamps its slider and nothing else: only `hard_min` holds a
/// typed or hand-edited value, so `max_decode_megapixels = 10000` in `config.ini` means 10000.
/// `f64` -> `u64` saturates, so a typed `1e30` lands on `u64::MAX` instead of wrapping to 0.
pub(crate) fn int_setting_value(kind: SettingKind, value: f64) -> f64 {
    let rounded = value.round();
    if let SettingKind::Int {
        min,
        max,
        slider_only,
        hard_min,
    } = kind
    {
        if slider_only {
            return rounded.max(hard_min as f64);
        }
        return rounded.clamp(min as f64, max as f64);
    }
    rounded
}

/// Keeps paired settings ordered: the autoscroll min/max pairs, and the masonry column count
/// under its own cap. The key the caller just wrote wins.
pub(crate) fn enforce_cross_guards(config: &mut Config, key: &str) {
    match key {
        "manga_autoscroll_min_speed_multiplier" | "manga_autoscroll_max_speed_multiplier" => {
            let min = config.manga_autoscroll_min_speed_multiplier;
            let max = config.manga_autoscroll_max_speed_multiplier;
            if min > max {
                if key == "manga_autoscroll_min_speed_multiplier" {
                    config.manga_autoscroll_max_speed_multiplier = min;
                } else {
                    config.manga_autoscroll_min_speed_multiplier = max;
                }
            }
        }
        "masonry_items_per_row" | "masonry_items_per_row_max" => {
            // The cap wins over the column count: lowering it pulls the current value down.
            if config.masonry_items_per_row > config.masonry_items_per_row_max {
                config.masonry_items_per_row = config.masonry_items_per_row_max;
            }
        }
        "manga_autoscroll_min_speed_px_per_sec" | "manga_autoscroll_max_speed_px_per_sec" => {
            let min = config.manga_autoscroll_min_speed_px_per_sec;
            let max = config.manga_autoscroll_max_speed_px_per_sec;
            if min > max {
                if key == "manga_autoscroll_min_speed_px_per_sec" {
                    config.manga_autoscroll_max_speed_px_per_sec = min;
                } else {
                    config.manga_autoscroll_min_speed_px_per_sec = max;
                }
            }
        }
        _ => {}
    }
}
