//! `parse_ini`: legacy `config.ini` reader. Alias rows resolve through `INI_ALIASES` into the
//! registry parse/clamp path; keys absent from the table use the inline legacy handlers below.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

impl Config {
    /// Parses legacy `config.ini` text into a `Config`, filling actions missing from `[Shortcuts]`
    /// with defaults and running the legacy binding migrations.
    pub(crate) fn parse_ini(content: &str) -> Self {
        let mut config = Self::default_without_bindings();
        let mut applied_registry_keys: Vec<&'static str> = Vec::new();
        let mut masonry_actions_explicit: HashMap<Action, Vec<InputBinding>> = HashMap::new();
        let mut gallery_actions_alias: HashMap<Action, Vec<InputBinding>> = HashMap::new();
        let mut masonry_mark_explicit: Option<Option<ShortcutKey>> = None;
        let mut gallery_mark_alias: Option<Option<ShortcutKey>> = None;
        let mut masonry_toggle_explicit: Option<Option<ShortcutModifier>> = None;
        let mut gallery_toggle_alias: Option<Option<ShortcutModifier>> = None;
        let mut has_new_reset_keys = false;

        let mut section = IniSection::Other;
        for line in content.lines() {
            let line = line.trim();

            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }

            if line.starts_with('[') && line.ends_with(']') {
                section = IniSection::of(&line[1..line.len() - 1]);
                continue;
            }

            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_lowercase();
            let value = value.trim();

            // Registry keys take the same parse/clamp/alias path as the preset files, with
            // cross-setting guards deferred until after all lines are parsed.
            if let Some(target) = alias_target(section, &key) {
                if let Some(id) = settings_registry::setting_index_for_key(target) {
                    if let Ok(parsed) = settings_registry::parse_value(&SETTINGS[id], value) {
                        if settings_registry::set_without_cross_guards(&mut config, id, &parsed)
                            .is_ok()
                        {
                            applied_registry_keys.push(SETTINGS[id].key);
                        }
                    }
                }
                continue;
            }

            match section {
                IniSection::Shortcuts => {
                    if key.eq_ignore_ascii_case("select_file")
                        || key.eq_ignore_ascii_case("strip_item_open")
                        || key.eq_ignore_ascii_case("strip_item_open_binding")
                        || key.eq_ignore_ascii_case("manga_item_open_binding")
                    {
                        let bindings = parse_binding_list(value);
                        config.replace_action_bindings(Action::MangaGotoFile, &bindings);
                        config.replace_action_bindings(Action::MasonryGotoFile, &bindings);
                        continue;
                    }

                    if key.eq_ignore_ascii_case("mark_file") {
                        if let Some(mark_key) = parse_optional_mark_key(value) {
                            config.mark_file = mark_key;
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("toggle_mark_file") {
                        if let Some(modifier) = parse_optional_shortcut_modifier(value) {
                            config.toggle_mark_file = modifier;
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("manga_mark_file") {
                        if let Some(mark_key) = parse_optional_mark_key(value) {
                            config.manga_mark_file = mark_key;
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("manga_toggle_mark_file") {
                        if let Some(modifier) = parse_optional_shortcut_modifier(value) {
                            config.manga_toggle_mark_file = modifier;
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("masonry_mark_file") {
                        if let Some(mark_key) = parse_optional_mark_key(value) {
                            masonry_mark_explicit = Some(mark_key);
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("gallery_mark_file") {
                        if let Some(mark_key) = parse_optional_mark_key(value) {
                            gallery_mark_alias = Some(mark_key);
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("masonry_toggle_mark_file") {
                        if let Some(modifier) = parse_optional_shortcut_modifier(value) {
                            masonry_toggle_explicit = Some(modifier);
                        }
                        continue;
                    }

                    if key.eq_ignore_ascii_case("gallery_toggle_mark_file") {
                        if let Some(modifier) = parse_optional_shortcut_modifier(value) {
                            gallery_toggle_alias = Some(modifier);
                        }
                        continue;
                    }

                    if let Some(action) = Action::from_str(&key) {
                        if matches!(action, Action::MangaResetZoom | Action::MasonryResetZoom) {
                            has_new_reset_keys = true;
                        }
                        let bindings = parse_binding_list(value);
                        if key.starts_with("gallery_") {
                            gallery_actions_alias.insert(action, bindings);
                        } else if key.starts_with("masonry_") || key.starts_with("masony_") {
                            masonry_actions_explicit.insert(action, bindings);
                        } else {
                            config.replace_action_bindings(action, &bindings);
                        }
                    }
                }
                IniSection::Settings | IniSection::Video | IniSection::Performance => {
                    match key.as_str() {
                        // Enum keys absent from `INI_ALIASES` fall through to these legacy
                        // `from_str` handlers; they are the same tolerant parsers the registry
                        // calls, so aliases like `bilinear`, `auto`, and `default` work here too.
                        "startup_window_mode" | "startup_mode" | "window_mode" => {
                            if let Some(mode) = StartupWindowMode::from_str(value) {
                                config.startup_window_mode = mode;
                            }
                        }
                        "window_title_show_full_path"
                        | "show_full_path_in_title"
                        | "title_show_full_path"
                        | "window_title_full_path" => {
                            if let Some(mode) = WindowTitlePathMode::from_str(value) {
                                config.window_title_show_full_path = mode;
                            }
                        }
                        "manga_virtualization_backend"
                        | "manga_viewport_backend"
                        | "manga_spatial_backend"
                        | "manga_virtualization_mode" => {
                            if let Some(mode) = MangaVirtualizationBackend::from_str(value) {
                                config.manga_virtualization_backend = mode;
                            }
                        }
                        "seek_policy" | "seek_mode" | "seek_behavior" => {
                            if let Some(policy) = VideoSeekPolicy::from_str(value) {
                                config.video_seek_policy = policy;
                            }
                        }
                        "downscale_filter" => {
                            if let Some(f) = ImageFilter::from_str(value) {
                                config.downscale_filter = f;
                            }
                        }
                        "gif_resize_filter" => {
                            if let Some(f) = ImageFilter::from_str(value) {
                                config.gif_resize_filter = f;
                            }
                        }
                        "texture_filter_static" => {
                            if let Some(f) = TextureFilter::from_str(value) {
                                config.texture_filter_static = f;
                            }
                        }
                        "texture_filter_animated" => {
                            if let Some(f) = TextureFilter::from_str(value) {
                                config.texture_filter_animated = f;
                            }
                        }
                        "texture_filter_video" => {
                            if let Some(f) = TextureFilter::from_str(value) {
                                config.texture_filter_video = f;
                            }
                        }
                        // Retired keys are ignored. Legacy per-channel background/border keys
                        // write one channel of `background_rgb` / `marked_file_border_rgb`; the
                        // registry only knows the whole `r, g, b` triplet key.
                        "upscale_filter"
                        | "manga_hover_autoplay_resume_delay_ms"
                        | "masonry_hover_autoplay_resume_delay_ms"
                        | "hover_autoplay_resume_delay_ms"
                        | "enable_cuda"
                        | "cuda"
                        | "cuda_acceleration" => {}
                        "background_r" => {
                            if let Ok(v) = value.parse::<u8>() {
                                config.background_rgb[0] = v;
                            }
                        }
                        "background_g" => {
                            if let Ok(v) = value.parse::<u8>() {
                                config.background_rgb[1] = v;
                            }
                        }
                        "background_b" => {
                            if let Ok(v) = value.parse::<u8>() {
                                config.background_rgb[2] = v;
                            }
                        }
                        "marked_file_border_r" => {
                            if let Ok(v) = value.parse::<u8>() {
                                config.marked_file_border_rgb[0] = v;
                            }
                        }
                        "marked_file_border_g" => {
                            if let Ok(v) = value.parse::<u8>() {
                                config.marked_file_border_rgb[1] = v;
                            }
                        }
                        "marked_file_border_b" => {
                            if let Ok(v) = value.parse::<u8>() {
                                config.marked_file_border_rgb[2] = v;
                            }
                        }
                        "strip_item_open_binding"
                        | "strip_item_open_trigger"
                        | "manga_item_open_binding"
                        | "manga_item_open_trigger" => {
                            if let Some(binding) = parse_input_binding(value) {
                                if is_strip_item_open_binding(&binding) {
                                    config.replace_action_bindings(
                                        Action::MangaGotoFile,
                                        &[binding.clone()],
                                    );
                                    config.replace_action_bindings(
                                        Action::MasonryGotoFile,
                                        &[binding],
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
                // Every `[Image]` key in the legacy template is a metadata_* registry key
                // handled above; unknown keys in this section are ignored.
                IniSection::Image => {}
                IniSection::State => match key.as_str() {
                    "muted_state" | "muted" => {
                        if let Some(v) = parse_bool(value) {
                            config.state_muted = v;
                        }
                    }
                    "volume_state" | "volume" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.state_volume = v.clamp(0.0, 1.0);
                        }
                    }
                    "show_breadcrumb_bar" | "breadcrumb_bar" | "breadcrumb" => {
                        if let Some(v) = parse_bool(value) {
                            config.state_show_breadcrumb_bar = v;
                        }
                    }
                    _ => {}
                },
                IniSection::Other => {}
            }
        }

        // Resolve deferred cross-setting guards now that all keys have been parsed.
        for key in applied_registry_keys {
            settings_registry::enforce_cross_guards(&mut config, key);
        }

        // Masonry vs deprecated `gallery_*` shortcuts: a customized `masonry_*` wins; if
        // `masonry_*` is absent or set-equal to the shipped default while `gallery_*` differs,
        // `gallery_*` applies. An order-only difference in `masonry_*` still picks `masonry_*`.
        let default_config = Config::default();
        if let Some(mark) = match (masonry_mark_explicit, gallery_mark_alias) {
            (Some(m), Some(g)) => {
                if m != default_config.masonry_mark_file {
                    Some(m)
                } else if g != default_config.masonry_mark_file {
                    Some(g)
                } else {
                    Some(m)
                }
            }
            (Some(m), None) => Some(m),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        } {
            config.masonry_mark_file = mark;
        }
        if let Some(modifier) = match (masonry_toggle_explicit, gallery_toggle_alias) {
            (Some(m), Some(g)) => {
                if m != default_config.masonry_toggle_mark_file {
                    Some(m)
                } else if g != default_config.masonry_toggle_mark_file {
                    Some(g)
                } else {
                    Some(m)
                }
            }
            (Some(m), None) => Some(m),
            (None, Some(g)) => Some(g),
            (None, None) => None,
        } {
            config.masonry_toggle_mark_file = modifier;
        }
        let mut merged_masonry_actions: Vec<Action> = masonry_actions_explicit
            .keys()
            .chain(gallery_actions_alias.keys())
            .copied()
            .collect();
        merged_masonry_actions.sort_by_key(|a| *a as usize);
        merged_masonry_actions.dedup();
        for action in merged_masonry_actions {
            let explicit = masonry_actions_explicit.get(&action);
            let alias = gallery_actions_alias.get(&action);
            let default_bindings = default_config
                .action_bindings
                .get(&action)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let chosen = match (explicit, alias) {
                (Some(m), Some(g)) => {
                    if !default_config.action_bindings_match_exact(action, m) {
                        m
                    } else if !default_config.action_bindings_match_exact(action, g) {
                        g
                    } else if m.as_slice() != default_bindings {
                        m
                    } else {
                        m
                    }
                }
                (Some(m), None) => m,
                (None, Some(g)) => g,
                (None, None) => continue,
            };
            config.replace_action_bindings(action, chosen);
        }

        // Fill in defaults for any missing actions
        for (action, default_bindings) in default_config.action_bindings.iter() {
            if !config.action_bindings.contains_key(action) {
                for binding in default_bindings {
                    config.add_binding(binding.clone(), *action);
                }
            }
        }

        config.migrate_legacy_bindings(!has_new_reset_keys);

        config
    }
}
