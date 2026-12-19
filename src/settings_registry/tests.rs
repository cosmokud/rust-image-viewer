//! Registry and preset tests.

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

#[cfg(test)]
mod tests {
    use super::{
        apply_values, capture, format_value, get, get_num, int_setting_value, is_builtin,
        parse_preset, render_preset, rewrite_preset, sanitize_preset_name, set,
        setting_index_for_key, RowControl, SettingKind, SettingValue, SettingsTab, SETTINGS,
    };
    use crate::config::Config;

    pub(crate) const DEFAULT_ASSET: &str = include_str!("../../assets/presets/default.ini");

    pub(crate) fn tab_count(tab: SettingsTab) -> usize {
        SETTINGS.iter().filter(|setting| setting.tab == tab).count()
    }

    #[test]
    pub(crate) fn default_asset_is_byte_identical_to_render() {
        let values = capture(&Config::default());
        assert_eq!(
            DEFAULT_ASSET,
            render_preset("default", true, &values),
            "assets/presets/default.ini is stale"
        );
    }

    /// `default.ini` is rendered from `Config::default()`, so a per-row reset must land on the
    /// value `get(&Config::default(), id)` reports for every key in the table.
    #[test]
    pub(crate) fn default_value_matches_config_default() {
        let defaults = Config::default();
        for setting in SETTINGS {
            assert_eq!(
                crate::settings_registry::default_value(setting.id),
                Some(&get(&defaults, setting.id)),
                "default drift for `{}`",
                setting.key
            );
        }
        assert_eq!(
            crate::settings_registry::default_value(SETTINGS.len()),
            None
        );
    }

    #[test]
    pub(crate) fn render_parse_roundtrip_keeps_every_value() {
        let original = capture(&Config::default());
        let rendered = render_preset("roundtrip", false, &original);
        let (parsed, warnings) = parse_preset(&rendered);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(parsed.len(), SETTINGS.len());
        let mut config = Config::default();
        assert!(apply_values(&mut config, &parsed).is_empty());
        assert_eq!(capture(&config), original);
        assert!(rendered.contains("; kind: user"));
        for section in [
            "[Settings]",
            "[Image]",
            "[Video]",
            "[Performance]",
            "[Shortcuts]",
        ] {
            assert!(rendered.contains(section), "missing {section}");
        }
        assert!(!rendered.contains("\n[State]\n"));
    }

    #[test]
    pub(crate) fn registry_covers_every_tab() {
        assert_eq!(SETTINGS.len(), 198);
        for (tab, expected) in [
            (SettingsTab::General, 6),
            (SettingsTab::Appearance, 6),
            (SettingsTab::ZoomScroll, 16),
            (SettingsTab::Motion, 7),
            (SettingsTab::Autoscroll, 12),
            (SettingsTab::Window, 11),
            (SettingsTab::Files, 3),
            (SettingsTab::Image, 8),
            (SettingsTab::Video, 23),
            (SettingsTab::Performance, 22),
            (SettingsTab::Shortcuts, 84),
        ] {
            assert_eq!(tab_count(tab), expected, "{tab:?}");
        }
        for (index, setting) in SETTINGS.iter().enumerate() {
            assert_eq!(setting.id, index, "id must equal index: {}", setting.key);
            assert_eq!(setting_index_for_key(setting.key), Some(setting.id));
        }
        let unique: std::collections::HashSet<&str> =
            SETTINGS.iter().map(|setting| setting.key).collect();
        assert_eq!(unique.len(), SETTINGS.len());
        assert_eq!(setting_index_for_key("not_a_key"), None);
    }

    #[test]
    pub(crate) fn numeric_defaults_sit_inside_kind_bounds() {
        let config = Config::default();
        for setting in SETTINGS {
            let value = get(&config, setting.id);
            match (&setting.kind, &value) {
                (super::SettingKind::Int { min, max, .. }, SettingValue::Num(value)) => assert!(
                    (*min as f64..=*max as f64).contains(value),
                    "default out of range for {}",
                    setting.key
                ),
                (super::SettingKind::Float { min, max, .. }, SettingValue::Num(value)) => assert!(
                    (*min..=*max).contains(value),
                    "default out of range for {}: {value}",
                    setting.key
                ),
                (super::SettingKind::Bool, SettingValue::Bool(_)) => {}
                // default_volume is enum-shaped but reports its numeric side unless remembering.
                (super::SettingKind::Enum { .. }, SettingValue::Num(value))
                    if setting.key == "default_volume" =>
                {
                    assert!((0.0..=1.0).contains(value), "default volume {value}")
                }
                (
                    super::SettingKind::Enum { .. }
                    | super::SettingKind::Rgb
                    | super::SettingKind::Key
                    | super::SettingKind::Modifier
                    | super::SettingKind::Binding
                    | super::SettingKind::BindingList,
                    SettingValue::Text(_),
                ) => {}
                _ => panic!("value kind mismatch for {}", setting.key),
            }
        }
    }

    #[test]
    pub(crate) fn special_values_roundtrip() {
        let mut config = Config::default();
        let mut preset = String::new();
        // Empty binding list must stay empty instead of falling back to the defaults.
        preset.push_str("[Shortcuts]\nvideo_play_pause =\n");
        // `none` optional bindings.
        preset.push_str("priority_play_pause_binding = none\n");
        // Tri-state video keys.
        preset.push_str("[Video]\nmuted_by_default = remember\ndefault_volume = remember\n");
        // RGB triplet + gallery/masonry alias pair writing one action.
        preset.push_str("[Settings]\nbackground_rgb = 12, 34, 56\n");
        preset.push_str("[Shortcuts]\ngallery_zoom_in = alt+z\n");
        let (values, warnings) = parse_preset(&preset);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(apply_values(&mut config, &values).is_empty());
        assert_eq!(config.background_rgb, [12, 34, 56]);
        assert_eq!(config.marked_file_border_rgb, [94, 214, 255]);
        assert!(config
            .action_bindings
            .get(&crate::config::Action::VideoPlayPause)
            .is_some_and(|bindings| bindings.is_empty()));
        assert_eq!(config.video_priority_play_pause_binding, None);
        assert!(config.video_muted_remember);
        assert!(config.video_volume_remember);
        assert!(config
            .action_bindings
            .get(&crate::config::Action::MasonryZoomIn)
            .is_some_and(|bindings| bindings.len() == 1));
        let captured = capture(&config);
        let (id, value) = captured
            .iter()
            .find(|(id, _)| SETTINGS[*id].key == "muted_by_default")
            .unwrap();
        assert_eq!(SETTINGS[*id].key, "muted_by_default");
        assert_eq!(value, &SettingValue::Text("remember".to_string()));
        let (_, volume) = captured
            .iter()
            .find(|(id, _)| SETTINGS[*id].key == "default_volume")
            .unwrap();
        assert_eq!(volume, &SettingValue::Text("remember".to_string()));

        // Deprecated gallery_* alias normalizes to canonical masonry_*, and empty list stays `key =`.
        let rendered = render_preset("aliases", false, &captured);
        assert!(rendered.contains("\nvideo_play_pause =\n"), "{rendered}");
        assert!(
            rendered.contains("\nmasonry_zoom_in = alt+z\n"),
            "{rendered}"
        );
        assert!(!rendered.contains("\ngallery_zoom_in"), "{rendered}");
        assert!(
            rendered.contains("\nbackground_rgb = 12, 34, 56\n"),
            "{rendered}"
        );
    }

    #[test]
    pub(crate) fn set_clamps_and_rejects_bad_values() {
        let mut config = Config::default();
        let zoom_step = setting_index_for_key("zoom_step").unwrap();
        set(&mut config, zoom_step, &SettingValue::Num(10.0)).unwrap();
        assert!((config.zoom_step - 2.0).abs() < 1e-6);
        set(&mut config, zoom_step, &SettingValue::Num(0.0)).unwrap();
        assert!((config.zoom_step - 1.01).abs() < 1e-6);

        let fps_interval = setting_index_for_key("show_fps_update_interval_ms").unwrap();
        set(&mut config, fps_interval, &SettingValue::Num(1.0)).unwrap();
        assert_eq!(config.show_fps_update_interval_ms, 50);

        let seek = setting_index_for_key("seek_policy").unwrap();
        let err = set(&mut config, seek, &SettingValue::Text("bogus".to_string())).unwrap_err();
        assert!(err.contains("seek_policy"), "{err}");
        set(
            &mut config,
            seek,
            &SettingValue::Text("keyframe".to_string()),
        )
        .unwrap();
        assert_eq!(
            config.video_seek_policy,
            crate::config::VideoSeekPolicy::Keyframe
        );

        // Unknown ids are an error, not a panic.
        assert!(set(&mut config, 999, &SettingValue::Num(1.0)).is_err());

        // Every bounded kind clamps both ends; the value read back is the clamped one. Slider-only
        // integer rows are excluded: their `max` bounds the slider, not the value (see
        // `slider_only_integer_bounds_do_not_clamp_the_value`).
        for setting in SETTINGS.iter().filter(|setting| !setting.slider_only()) {
            let (min, max) = match setting.kind {
                SettingKind::Int { min, max, .. } => (min as f64, max as f64),
                SettingKind::Float { min, max, .. } => (min, max),
                _ => continue,
            };
            let mut config = Config::default();
            let expected_high = if setting.key == "masonry_items_per_row" {
                config.masonry_items_per_row_max as f64
            } else {
                max
            };
            set(&mut config, setting.id, &SettingValue::Num(min - 1.0)).unwrap();
            let low = get_num(&config, setting.id);
            assert!((low - min).abs() < 1e-6, "{} low clamp: {low}", setting.key);
            set(&mut config, setting.id, &SettingValue::Num(max + 1.0)).unwrap();
            let high = get_num(&config, setting.id);
            assert!(
                (high - expected_high).abs() < 1e-6,
                "{} high clamp: {high}",
                setting.key
            );
            assert!(
                set(&mut config, setting.id, &SettingValue::Num(f64::NAN)).is_err(),
                "{} accepted NaN",
                setting.key
            );
        }

        // Enum membership, single-binding and rgb kinds reject garbage text. A binding *list*
        // accepts anything: unparsable entries are dropped, so it ends at "unbound".
        for setting in SETTINGS {
            let garbage = match setting.kind {
                SettingKind::Enum { .. }
                | SettingKind::Key
                | SettingKind::Modifier
                | SettingKind::Binding
                | SettingKind::Rgb => "not a value",
                _ => continue,
            };
            let mut config = Config::default();
            let before = get(&config, setting.id);
            let err = match set(
                &mut config,
                setting.id,
                &SettingValue::Text(garbage.to_string()),
            ) {
                Ok(()) => panic!("{} accepted `{garbage}`", setting.key),
                Err(err) => err,
            };
            assert!(err.contains(setting.key), "{}: {err}", setting.key);
            assert_eq!(get(&config, setting.id), before, "{} changed", setting.key);
        }
    }

    #[test]
    pub(crate) fn set_keeps_autoscroll_min_max_pairs_ordered() {
        let mut config = Config::default();
        let min_mult = setting_index_for_key("manga_autoscroll_min_speed_multiplier").unwrap();
        let max_mult = setting_index_for_key("manga_autoscroll_max_speed_multiplier").unwrap();
        set(&mut config, max_mult, &SettingValue::Num(1.0)).unwrap();
        set(&mut config, min_mult, &SettingValue::Num(4.0)).unwrap();
        assert!((config.manga_autoscroll_max_speed_multiplier - 4.0).abs() < 1e-6);
        set(&mut config, max_mult, &SettingValue::Num(2.0)).unwrap();
        assert!((config.manga_autoscroll_min_speed_multiplier - 2.0).abs() < 1e-6);

        let min_px = setting_index_for_key("manga_autoscroll_min_speed_px_per_sec").unwrap();
        let max_px = setting_index_for_key("manga_autoscroll_max_speed_px_per_sec").unwrap();
        set(&mut config, max_px, &SettingValue::Num(600.0)).unwrap();
        set(&mut config, min_px, &SettingValue::Num(3000.0)).unwrap();
        assert!((config.manga_autoscroll_max_speed_px_per_sec - 3000.0).abs() < 1e-3);
        set(&mut config, max_px, &SettingValue::Num(600.0)).unwrap();
        assert!((config.manga_autoscroll_min_speed_px_per_sec - 600.0).abs() < 1e-3);
    }

    #[test]
    pub(crate) fn parse_reports_noise_instead_of_failing() {
        let content = "; comment\n# comment\n[Settings]\nunknown_key = 5\nzoom_step = nope\nzoom_step = 9.5\n";
        let (parsed, warnings) = parse_preset(content);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(parsed.len(), 1);
        let mut config = Config::default();
        assert!(apply_values(&mut config, &parsed).is_empty());
        assert!((config.zoom_step - 2.0).abs() < 1e-6);
    }

    #[test]
    pub(crate) fn only_declared_keys_have_an_app_consequence() {
        use super::{app_consequence, AppConsequence};

        for setting in SETTINGS {
            let expected = match setting.key {
                "fullscreen_mode" => Some(AppConsequence::FullscreenMode),
                "masonry_items_per_row" => Some(AppConsequence::MasonryItemsPerRow),
                "masonry_items_per_row_max" => Some(AppConsequence::MasonryItemsPerRowMax),
                "video_alpha_opaque_fallback" => Some(AppConsequence::AlphaOpaqueFallback),
                "max_decode_megapixels" => Some(AppConsequence::DecodeMegapixels),
                "large_decode_threshold_megapixels" => Some(AppConsequence::LargeDecodeThreshold),
                "parallel_large_decodes" => Some(AppConsequence::ParallelLargeDecodes),
                "decode_memory_guard" => Some(AppConsequence::DecodeMemoryGuard),
                "texture_cache_vram_limit_mb" => Some(AppConsequence::TextureCacheBudget),
                "theme" => Some(AppConsequence::Theme),
                "subtitle_font_family" => Some(AppConsequence::SubtitleFont),
                "metadata_exif"
                | "metadata_iptc"
                | "metadata_xmp"
                | "metadata_xmp_orientation"
                | "metadata_xmp_adjustments"
                | "metadata_c2pa"
                | "metadata_icc"
                | "metadata_makernotes" => Some(AppConsequence::InvalidateMetadata),
                _ => None,
            };
            assert_eq!(app_consequence(setting.id), expected, "{}", setting.key);
        }
        assert_eq!(app_consequence(999), None);
    }

    #[test]
    pub(crate) fn id_dispatch_is_total_and_roundtrips_every_setting() {
        let defaults = Config::default();
        let values = capture(&defaults);
        assert_eq!(values.len(), SETTINGS.len());
        for setting in SETTINGS {
            let value = get(&defaults, setting.id);
            let kind_matches = match (&setting.kind, &value) {
                (SettingKind::Bool, SettingValue::Bool(_)) => true,
                (SettingKind::Int { .. } | SettingKind::Float { .. }, SettingValue::Num(_)) => true,
                (
                    SettingKind::Enum { .. }
                    | SettingKind::Rgb
                    | SettingKind::Key
                    | SettingKind::Modifier
                    | SettingKind::Binding
                    | SettingKind::BindingList,
                    SettingValue::Text(_),
                ) => true,
                // default_volume reports its numeric side unless the remember flag is set.
                (SettingKind::Enum { .. }, SettingValue::Num(_)) => setting.key == "default_volume",
                _ => false,
            };
            assert!(kind_matches, "{} returned {value:?}", setting.key);

            let mut config = Config::default();
            set(&mut config, setting.id, &value).unwrap();
            assert_eq!(get(&config, setting.id), value, "{}", setting.key);
        }
        assert_eq!(capture(&defaults), values);
    }

    #[test]
    pub(crate) fn every_kind_has_exactly_one_control() {
        // Kind -> control is a bijection: a kind maps to exactly one control and no arm is dead.
        let mut kinds = Vec::new();
        for setting in SETTINGS {
            let control = setting.control();
            match (&setting.kind, control) {
                (SettingKind::Bool, RowControl::Toggle) => {}
                (
                    SettingKind::Int { .. } | SettingKind::Float { .. },
                    RowControl::Slider { .. },
                ) => {}
                (SettingKind::Enum { values }, RowControl::Choice(shown)) => {
                    assert_eq!(*shown, **values, "{}", setting.key)
                }
                (SettingKind::Rgb, RowControl::RgbText) => {}
                (SettingKind::Key, RowControl::KeyText) => {}
                (SettingKind::Modifier, RowControl::ModifierText) => {}
                (SettingKind::Binding, RowControl::BindingText) => {}
                (SettingKind::BindingList, RowControl::BindingListText) => {}
                _ => panic!("{} maps to a mismatched control", setting.key),
            }
            let tag = std::mem::discriminant(&control);
            if !kinds.contains(&tag) {
                kinds.push(tag);
            }
        }
        assert_eq!(
            kinds.len(),
            SETTINGS
                .iter()
                .map(|setting| std::mem::discriminant(&setting.control()))
                .collect::<std::collections::HashSet<_>>()
                .len()
        );

        // Slider bounds come straight from `kind`, including integer kinds.
        for setting in SETTINGS {
            let (min, max, decimals) = match setting.kind {
                SettingKind::Int { min, max, .. } => (min as f64, max as f64, 0),
                SettingKind::Float { min, max, decimals } => (min, max, decimals),
                _ => continue,
            };
            match setting.control() {
                RowControl::Slider {
                    min: row_min,
                    max: row_max,
                    decimals: row_decimals,
                } => {
                    assert_eq!((row_min, row_max, row_decimals), (min, max, decimals))
                }
                _ => panic!("{} is not a slider", setting.key),
            }
            assert_eq!(setting.decimals(), decimals, "{}", setting.key);
        }
    }

    /// A slider-only integer range is the slider's range, not the value's: what a caller writes
    /// through the registry (the number box, `config.ini`, a preset) is stored as it stands above
    /// the slider's `max`, and only `hard_min` holds it down.
    #[test]
    pub(crate) fn slider_only_integer_bounds_do_not_clamp_the_value() {
        let mut config = Config::default();
        let decode = setting_index_for_key("max_decode_megapixels").unwrap();
        let threshold = setting_index_for_key("large_decode_threshold_megapixels").unwrap();
        assert!(SETTINGS[decode].slider_only());
        assert!(SETTINGS[threshold].slider_only());

        // Above the slider, far above the old 1024 MP clamp, and below the slider.
        for megapixels in [4096.0, 10_000.0, 50_000.0, 2.0] {
            set(&mut config, decode, &SettingValue::Num(megapixels)).unwrap();
            assert_eq!(
                config.max_decode_megapixels, megapixels as u64,
                "typed {megapixels} MP must be stored as typed"
            );
            assert_eq!(get_num(&config, decode), megapixels);
            set(&mut config, threshold, &SettingValue::Num(megapixels)).unwrap();
            assert_eq!(config.large_decode_threshold_megapixels, megapixels as u32);
        }

        // The slider still stops at `max`, and a value no backend can hold is clamped, not wrapped.
        assert_eq!(
            int_setting_value(SETTINGS[decode].kind, 100_000.0),
            100_000.0
        );
        assert_eq!(
            int_setting_value(SETTINGS[threshold].kind, 9_999.0),
            9_999.0
        );
        assert_eq!(int_setting_value(SETTINGS[decode].kind, 0.0), 1.0);
        assert_eq!(int_setting_value(SETTINGS[decode].kind, -5.0), 1.0);
        set(&mut config, decode, &SettingValue::Num(1e30)).unwrap();
        assert_eq!(config.max_decode_megapixels, u64::MAX);
        set(&mut config, threshold, &SettingValue::Num(1e30)).unwrap();
        assert_eq!(config.large_decode_threshold_megapixels, u32::MAX);

        // Every other integer row keeps both bounds, so the setting file still cannot push a
        // slider value out of the range its reader was written for.
        for setting in SETTINGS.iter().filter(|setting| !setting.slider_only()) {
            let (min, max) = match setting.kind {
                SettingKind::Int { min, max, .. } => (min as f64, max as f64),
                _ => continue,
            };
            let mut config = Config::default();
            let expected_high = if setting.key == "masonry_items_per_row" {
                config.masonry_items_per_row_max as f64
            } else {
                max
            };
            set(&mut config, setting.id, &SettingValue::Num(max + 1.0)).unwrap();
            assert!(
                (get_num(&config, setting.id) - expected_high).abs() < 1e-6,
                "{}",
                setting.key
            );
            set(&mut config, setting.id, &SettingValue::Num(min - 1.0)).unwrap();
            assert!(
                (get_num(&config, setting.id) - min).abs() < 1e-6,
                "{}",
                setting.key
            );
        }
    }

    #[test]
    pub(crate) fn settings_search_covers_registry_data_only() {
        use super::{settings_matches, settings_search_results};

        for setting in SETTINGS {
            assert!(settings_matches(setting.key, setting), "{}", setting.key);
            assert!(settings_matches(&setting.label.to_uppercase(), setting));
        }
        assert!(!settings_matches("", &SETTINGS[0]));
        assert!(!settings_matches("   ", &SETTINGS[0]));
        assert!(!settings_matches("zzz-no-such-setting", &SETTINGS[0]));
        let ids = settings_search_results("WHEEL");
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
        for id in &ids {
            assert_eq!(SETTINGS[*id].id, *id);
        }
        assert!(settings_search_results("").is_empty());
        assert!(settings_search_results("   ").is_empty());
        assert_eq!(
            settings_search_results("zoom_step"),
            vec![setting_index_for_key("zoom_step").unwrap()]
        );
    }

    #[test]
    pub(crate) fn format_value_trims_trailing_zeros() {
        assert_eq!(format_value(1.02, 2), "1.02");
        assert_eq!(format_value(4.5, 1), "4.5");
        assert_eq!(format_value(2.0, 2), "2");
        assert_eq!(format_value(2400.0, 0), "2400");
        assert_eq!(format_value(0.30000001192092896, 2), "0.3");
    }

    #[test]
    pub(crate) fn sanitize_accepts_plain_names() {
        assert_eq!(sanitize_preset_name("my-fast 2").unwrap(), "my-fast 2");
        assert_eq!(sanitize_preset_name("  reading  ").unwrap(), "reading");
    }

    #[test]
    pub(crate) fn sanitize_rejects_empty_reserved_illegal_and_long() {
        for bad in [
            "",
            "   ",
            "../evil",
            "a/b",
            "a\\b",
            "dev",
            "DEFAULT",
            "con",
            "LPT1",
            "trailing.",
            ".hidden",
            "re:name",
        ] {
            assert!(sanitize_preset_name(bad).is_err(), "should reject {bad:?}");
        }
        let long = "x".repeat(60);
        assert!(sanitize_preset_name(&long).is_err());
        assert!(sanitize_preset_name(&"x".repeat(48)).is_ok());
    }

    #[test]
    pub(crate) fn default_is_the_only_builtin() {
        assert!(is_builtin("Default"));
        assert!(!is_builtin("dev"));
        assert!(!is_builtin("dev2"));
    }

    #[test]
    pub(crate) fn rewrite_preset_repairs_only_broken_lines() {
        let content = "; my preset\n[Settings]\n; keep me\nzoom_step = 999\nunknown_thing = 4\nzoom_step = 1.5\ncursor_idle_hide_delay = 3.0\n";
        let (parsed, _) = parse_preset(content);
        let mut config = Config::default();
        assert!(apply_values(&mut config, &parsed).is_empty());
        let (rewritten, warnings) = rewrite_preset(content, &capture(&config));
        assert!(
            rewritten.starts_with("; my preset\n[Settings]\n; keep me\n"),
            "{rewritten}"
        );
        assert!(rewritten.contains("\nzoom_step = 2\n"), "{rewritten}");
        assert!(
            rewritten
                .contains("; unknown_thing = 4   ; disabled: unknown setting key `unknown_thing`"),
            "{rewritten}"
        );
        assert!(
            rewritten.contains("; zoom_step = 1.5   ; disabled: duplicate setting key `zoom_step`"),
            "{rewritten}"
        );
        assert!(
            rewritten.contains("\ncursor_idle_hide_delay = 3\n"),
            "{rewritten}"
        );
        assert_eq!(
            warnings.len(),
            4,
            "clamped, normalized, unknown and duplicate each warn once: {warnings:?}"
        );
    }

    #[test]
    pub(crate) fn rewrite_preset_appends_missing_keys_under_their_section() {
        let content = "[Settings]\nzoom_step = 1.5\n";
        let mut config = Config::default();
        set(
            &mut config,
            setting_index_for_key("zoom_step").unwrap(),
            &SettingValue::Num(1.5),
        )
        .unwrap();
        let (rewritten, warnings) = rewrite_preset(content, &capture(&config));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(rewritten.contains("\nzoom_step = 1.5\n"), "{rewritten}");
        assert!(
            rewritten.contains("\ncontrols_hide_delay = 0.5\n"),
            "{rewritten}"
        );
        assert!(rewritten.contains("\n[Shortcuts]\n"), "{rewritten}");
        assert!(
            rewritten.contains("\nvideo_play_pause = space\n"),
            "{rewritten}"
        );
        // Re-running the rewriter on its own output is a no-op.
        let (again, warnings) = rewrite_preset(&rewritten, &capture(&config));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(again, rewritten);
    }

    #[test]
    pub(crate) fn tooltips_are_clean_and_shortcuts_have_no_split_marking_groups() {
        for setting in SETTINGS {
            assert!(
                !setting.help.is_empty(),
                "empty tooltip for {}",
                setting.key
            );
            assert_eq!(
                setting.help,
                setting.help.trim(),
                "leading/trailing whitespace in tooltip for {}",
                setting.key
            );
            assert!(
                !setting.help.contains("  "),
                "double spaces in tooltip for {}",
                setting.key
            );
            assert!(
                setting.help.ends_with('.') || setting.help.ends_with('?'),
                "tooltip must end with '.' or '?' for {}: {:?}",
                setting.key,
                setting.help
            );
            if setting.tab == SettingsTab::Shortcuts {
                assert_ne!(
                    setting.group, "Marking",
                    "shortcut {} should belong to its owning mode group, not a split Marking group",
                    setting.key
                );
            }
        }
    }

    #[test]
    pub(crate) fn theme_setting_roundtrips_and_formats_enum_labels() {
        use super::format_enum_option;

        let id = setting_index_for_key("theme").unwrap();
        assert_eq!(id, 140);
        assert_eq!(SETTINGS[id].tab, SettingsTab::Appearance);
        assert_eq!(SETTINGS[id].group, "Theme");

        let mut config = Config::default();
        assert_eq!(get(&config, id), SettingValue::Text("system".to_string()));

        for (raw, expected_label) in [
            ("system", "System (follow Windows)"),
            ("light", "Light"),
            ("dark", "Dark"),
        ] {
            assert_eq!(format_enum_option("theme", raw), expected_label);
            set(&mut config, id, &SettingValue::Text(raw.to_string())).unwrap();
            assert_eq!(get(&config, id), SettingValue::Text(raw.to_string()));
        }
    }

    #[test]
    pub(crate) fn default_volume_fractional_values_roundtrip_and_match_get() {
        let id = setting_index_for_key("default_volume").unwrap();
        for (raw, expected_num, expected_text) in [
            ("0.3", 0.3, "0.3"),
            ("0.35", 0.35, "0.35"),
            ("0.7", 0.7, "0.7"),
            ("1.0", 1.0, "1"),
            ("0.0", 0.0, "0"),
        ] {
            let preset = format!("[Video]\ndefault_volume = {raw}\n");
            let (values, warnings) = parse_preset(&preset);
            assert!(warnings.is_empty(), "{raw}: {warnings:?}");
            let mut config = Config::default();
            assert!(apply_values(&mut config, &values).is_empty());
            assert!(!config.video_volume_remember);
            assert!((config.video_default_volume - expected_num).abs() < 1e-6);
            // `parse_preset` value matches `get()` so the Modified badge stays clear.
            assert_eq!(values[0].1, get(&config, id));

            let rendered = render_preset("vol", false, &capture(&config));
            assert!(
                rendered.contains(&format!("\ndefault_volume = {expected_text}\n")),
                "{rendered}"
            );
            let (rewritten, _) = rewrite_preset(&preset, &capture(&config));
            assert!(
                rewritten.contains(&format!("default_volume = {expected_text}\n")),
                "{rewritten}"
            );
        }

        let mut config = Config::default();
        assert!(set(&mut config, id, &SettingValue::Text("number".to_string())).is_err());
    }

    #[test]
    pub(crate) fn masonry_items_per_row_above_default_max_roundtrips_through_preset() {
        let preset = "[Settings]\nmasonry_items_per_row = 15\nmasonry_items_per_row_max = 20\n";
        let (values, warnings) = parse_preset(preset);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut config = Config::default();
        assert!(apply_values(&mut config, &values).is_empty());
        assert_eq!(config.masonry_items_per_row_max, 20);
        assert_eq!(config.masonry_items_per_row, 15);

        let rendered = render_preset("masonry", false, &capture(&config));
        let (reparsed, warnings) = parse_preset(&rendered);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut roundtripped = Config::default();
        assert!(apply_values(&mut roundtripped, &reparsed).is_empty());
        assert_eq!(roundtripped.masonry_items_per_row_max, 20);
        assert_eq!(roundtripped.masonry_items_per_row, 15);
    }

    #[test]
    pub(crate) fn gallery_alias_maps_to_masonry_and_explicit_masonry_wins() {
        // Explicit masonry_* wins over gallery_* regardless of line order.
        for content in [
            "[Shortcuts]\nmasonry_pan = mouse_middle\ngallery_pan = mouse_left\n",
            "[Shortcuts]\ngallery_pan = mouse_left\nmasonry_pan = mouse_middle\n",
        ] {
            let (values, warnings) = parse_preset(content);
            assert!(warnings.is_empty(), "{warnings:?}");
            let mut config = Config::default();
            assert!(apply_values(&mut config, &values).is_empty());
            assert_eq!(
                config.get_bindings(crate::config::Action::MasonryPan),
                vec![crate::config::InputBinding::MouseMiddle]
            );
            let (rewritten, _) = rewrite_preset(content, &capture(&config));
            assert!(rewritten.contains("masonry_pan = mouse_middle\n"));
            assert!(rewritten
                .contains("; gallery_pan = mouse_left   ; disabled: replaced by `masonry_pan`"));
        }

        // When masonry_* is still default and gallery_* was customized, gallery_* wins.
        let gallery_edited = "[Shortcuts]\nmasonry_pan = mouse_left\ngallery_pan = mouse_middle\n";
        let (values, warnings) = parse_preset(gallery_edited);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut config = Config::default();
        assert!(apply_values(&mut config, &values).is_empty());
        assert_eq!(
            config.get_bindings(crate::config::Action::MasonryPan),
            vec![crate::config::InputBinding::MouseMiddle]
        );
    }

    #[test]
    pub(crate) fn legacy_single_list_pan_splits_into_drag_and_directions() {
        use crate::config::{Action, InputBinding};
        // A pre-split preset: one list per mode holding drag + wheel bindings.
        let content = "[Shortcuts]\npan = mouse_left, ctrl+scroll_up, ctrl+scroll_down, shift+scroll_up, shift+scroll_down\nmanga_pan = mouse_left, shift+scroll_up, shift+scroll_down\nmasonry_pan = mouse_left, shift+scroll_up, shift+scroll_down\n";
        let (values, warnings) = parse_preset(content);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut config = Config::default();
        assert!(apply_values(&mut config, &values).is_empty());
        // Drag rows keep only the mouse button.
        assert_eq!(
            config.get_bindings(Action::Pan),
            vec![InputBinding::MouseLeft]
        );
        assert_eq!(
            config.get_bindings(Action::MangaPan),
            vec![InputBinding::MouseLeft]
        );
        assert_eq!(
            config.get_bindings(Action::MasonryPan),
            vec![InputBinding::MouseLeft]
        );
        // Wheel bindings land on their direction row (viewport naming).
        assert_eq!(
            config.get_bindings(Action::PanUp),
            vec![InputBinding::CtrlScrollUp]
        );
        assert_eq!(
            config.get_bindings(Action::PanDown),
            vec![InputBinding::CtrlScrollDown]
        );
        assert_eq!(
            config.get_bindings(Action::PanLeft),
            vec![InputBinding::ShiftScrollDown]
        );
        assert_eq!(
            config.get_bindings(Action::PanRight),
            vec![InputBinding::ShiftScrollUp]
        );
        assert_eq!(
            config.get_bindings(Action::MangaPanLeft),
            vec![InputBinding::ShiftScrollDown]
        );
        assert_eq!(
            config.get_bindings(Action::MangaPanRight),
            vec![InputBinding::ShiftScrollUp]
        );
        assert_eq!(
            config.get_bindings(Action::MasonryPanLeft),
            vec![InputBinding::ShiftScrollDown]
        );
        assert_eq!(
            config.get_bindings(Action::MasonryPanRight),
            vec![InputBinding::ShiftScrollUp]
        );
        // The pre-existing continuous arrow pans are untouched.
        assert_eq!(
            config.get_bindings(Action::MangaPanUp),
            vec![InputBinding::Key(egui::Key::ArrowUp)]
        );
        // Saving writes the split back out.
        let rendered = render_preset("split", false, &capture(&config));
        assert!(rendered.contains("\npan = mouse_left\n"), "{rendered}");
        assert!(rendered.contains("\npan_left = shift+scroll_down\n"));

        // A customized new-format key wins over the migrated wheel binding.
        let content =
            "[Shortcuts]\npan = mouse_left, ctrl+scroll_up, ctrl+scroll_down\npan_up = alt+u\n";
        let (values, warnings) = parse_preset(content);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut config = Config::default();
        assert!(apply_values(&mut config, &values).is_empty());
        assert_eq!(
            config.get_bindings(Action::PanUp),
            vec![InputBinding::KeyWithAlt(egui::Key::U)]
        );
        assert_eq!(
            config.get_bindings(Action::PanDown),
            vec![InputBinding::CtrlScrollDown]
        );
    }

    #[test]
    pub(crate) fn enum_legacy_aliases_normalize_through_set() {
        let mut config = Config::default();
        for (key, alias, expected) in [
            ("theme", "auto", "system"),
            ("fullscreen_mode", "work_area", "windowed"),
            ("fullscreen_mode", "borderless_fullscreen", "borderless"),
            ("copy_path_separator", "slash", "forward_slash"),
            ("copy_path_separator", "\\", "native"),
            ("muted_by_default", "yes", "true"),
            ("muted_by_default", "0", "false"),
        ] {
            let id = setting_index_for_key(key).unwrap();
            set(&mut config, id, &SettingValue::Text(alias.to_string()))
                .unwrap_or_else(|e| panic!("{key} = {alias} failed: {e}"));
            assert_eq!(
                get(&config, id),
                SettingValue::Text(expected.to_string()),
                "{key} = {alias}"
            );
        }
    }

    #[test]
    pub(crate) fn preset_sections_are_unique_and_bom_is_stripped() {
        let rendered = render_preset("clean", false, &capture(&Config::default()));
        for header in [
            "[Settings]",
            "[Image]",
            "[Video]",
            "[Performance]",
            "[Shortcuts]",
        ] {
            assert_eq!(
                rendered.matches(header).count(),
                1,
                "expected exactly one {header} in:\n{rendered}"
            );
        }

        let with_bom = format!("\u{feff}; comment\n[Settings]\nzoom_step = 1.5\n");
        let (parsed, warnings) = parse_preset(&with_bom);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut config = Config::default();
        assert!(apply_values(&mut config, &parsed).is_empty());
        assert!((config.zoom_step - 1.5).abs() < 1e-6);

        let (rewritten, rw_warnings) = rewrite_preset(&with_bom, &capture(&config));
        assert!(rw_warnings.is_empty(), "{rw_warnings:?}");
        assert!(rewritten.starts_with("; comment\n[Settings]\n"));
        for header in [
            "[Settings]",
            "[Image]",
            "[Video]",
            "[Performance]",
            "[Shortcuts]",
        ] {
            assert_eq!(
                rewritten.matches(header).count(),
                1,
                "rewrite duplicated {header} in:\n{rewritten}"
            );
        }
    }

    #[test]
    pub(crate) fn horizontal_scroll_f13_and_modifier_combos_roundtrip() {
        use crate::config::{Action, InputBinding, ShortcutModifier};
        let preset = "[Shortcuts]\nnext_image = scroll_right, ctrl+scroll_left, f13\ntoggle_mark_file = ctrl+shift\n";
        let (values, warnings) = parse_preset(preset);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut config = Config::default();
        assert!(apply_values(&mut config, &values).is_empty());
        assert_eq!(
            config.get_bindings(Action::NextImage),
            vec![
                InputBinding::ScrollRight,
                InputBinding::CtrlScrollLeft,
                InputBinding::Key(egui::Key::F13),
            ]
        );
        assert_eq!(
            config.toggle_mark_file,
            Some(ShortcutModifier {
                ctrl: true,
                shift: true,
                alt: false,
            })
        );
        let rendered = render_preset("horiz", false, &capture(&config));
        assert!(rendered.contains("\nnext_image = scroll_right, ctrl+scroll_left, f13\n"));
        assert!(rendered.contains("\ntoggle_mark_file = ctrl+shift\n"));
        // An unknown modifier token rejects the whole value.
        let toggle_id = setting_index_for_key("toggle_mark_file").unwrap();
        assert!(set(
            &mut config,
            toggle_id,
            &SettingValue::Text("ctrl+bogus".to_string())
        )
        .is_err());
    }

    #[test]
    pub(crate) fn binding_list_rejects_invalid_tokens_and_reset_zoom_roundtrips() {
        let mut config = Config::default();
        let exit_id = setting_index_for_key("exit").unwrap();
        let before = get(&config, exit_id);
        assert!(set(
            &mut config,
            exit_id,
            &SettingValue::Text("ctrl+boguskey".to_string())
        )
        .is_err());
        assert_eq!(get(&config, exit_id), before);

        // Empty binding list is still valid (unbound).
        set(&mut config, exit_id, &SettingValue::Text(String::new())).unwrap();
        assert_eq!(get(&config, exit_id), SettingValue::Text(String::new()));

        let reset_id = setting_index_for_key("reset_zoom").unwrap();
        set(
            &mut config,
            reset_id,
            &SettingValue::Text("r, ctrl+0".to_string()),
        )
        .unwrap();
        let rendered = render_preset("rz", false, &capture(&config));
        let (parsed, warnings) = parse_preset(&rendered);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut roundtripped = Config::default();
        assert!(apply_values(&mut roundtripped, &parsed).is_empty());
        assert_eq!(
            roundtripped.get_bindings(crate::config::Action::ResetZoom),
            vec![
                crate::config::InputBinding::Key(egui::Key::R),
                crate::config::InputBinding::KeyWithCtrl(egui::Key::Num0),
            ]
        );
    }

    #[test]
    pub(crate) fn full_non_default_preset_roundtrip_preserves_every_setting() {
        let defaults = Config::default();
        let mut custom = Config::default();
        // Set masonry_items_per_row_max first so masonry_items_per_row = 15 is allowed.
        set(
            &mut custom,
            setting_index_for_key("masonry_items_per_row_max").unwrap(),
            &SettingValue::Num(20.0),
        )
        .unwrap();
        for setting in SETTINGS {
            let def = get(&defaults, setting.id);
            let next = match setting.key {
                "masonry_items_per_row_max" => SettingValue::Num(20.0),
                "masonry_items_per_row" => SettingValue::Num(15.0),
                "default_volume" => SettingValue::Num(0.35),
                "reset_zoom" => SettingValue::Text("ctrl+0".to_string()),
                // Keep autoscroll min/max pairs ordered while moving both away from defaults.
                "manga_autoscroll_min_speed_multiplier" => SettingValue::Num(1.2),
                "manga_autoscroll_max_speed_multiplier" => SettingValue::Num(25.0),
                "manga_autoscroll_min_speed_px_per_sec" => SettingValue::Num(120.0),
                "manga_autoscroll_max_speed_px_per_sec" => SettingValue::Num(18000.0),
                _ => match setting.kind {
                    SettingKind::Bool => {
                        SettingValue::Bool(!matches!(def, SettingValue::Bool(true)))
                    }
                    SettingKind::Int { min, max, .. } => {
                        let cur = match def {
                            SettingValue::Num(v) => v,
                            _ => min as f64,
                        };
                        SettingValue::Num(if (cur - max as f64).abs() < 1e-6 {
                            min as f64
                        } else {
                            max as f64
                        })
                    }
                    SettingKind::Float { min, max, .. } => {
                        let cur = match def {
                            SettingValue::Num(v) => v,
                            _ => min,
                        };
                        SettingValue::Num(if (cur - max).abs() < 1e-6 { min } else { max })
                    }
                    SettingKind::Enum { values } => {
                        let alt = values
                            .iter()
                            .find(|v| SettingValue::Text((*v).to_string()) != def)
                            .unwrap_or_else(|| panic!("no alt enum value for {}", setting.key));
                        SettingValue::Text((*alt).to_string())
                    }
                    SettingKind::Rgb => SettingValue::Text("12, 34, 56".to_string()),
                    SettingKind::Key => SettingValue::Text("k".to_string()),
                    SettingKind::Modifier => SettingValue::Text("alt".to_string()),
                    SettingKind::Binding => SettingValue::Text("f9".to_string()),
                    SettingKind::BindingList => SettingValue::Text("alt+f9".to_string()),
                },
            };
            set(&mut custom, setting.id, &next)
                .unwrap_or_else(|e| panic!("failed setting {}: {e}", setting.key));
            assert_ne!(
                get(&custom, setting.id),
                def,
                "{} did not move away from default",
                setting.key
            );
        }

        let expected = capture(&custom);
        let rendered = render_preset("custom", false, &expected);
        for header in [
            "[Settings]",
            "[Image]",
            "[Video]",
            "[Performance]",
            "[Shortcuts]",
        ] {
            assert_eq!(rendered.matches(header).count(), 1, "duplicate {header}");
        }

        let (parsed, warnings) = parse_preset(&rendered);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(parsed.len(), SETTINGS.len());

        let mut roundtripped = Config::default();
        let apply_warnings = apply_values(&mut roundtripped, &parsed);
        assert!(apply_warnings.is_empty(), "{apply_warnings:?}");
        assert_eq!(capture(&roundtripped), expected);

        let (rewritten, rw_warnings) = rewrite_preset(&rendered, &capture(&roundtripped));
        assert!(rw_warnings.is_empty(), "{rw_warnings:?}");
        assert_eq!(rewritten, rendered);
    }

    /// The subtitle rows are a normal part of the registry: each one takes a non-default
    /// value, survives a preset render/parse round-trip, and its per-row reset lands back on
    /// the shipped default.
    #[test]
    pub(crate) fn subtitle_settings_roundtrip_and_reset_per_row() {
        use super::{default_value, get, set, SettingValue};
        let mut config = Config::default();
        let defaults = Config::default();
        for setting in SETTINGS
            .iter()
            .filter(|setting| setting.group == "Subtitles")
        {
            assert_eq!(setting.tab, SettingsTab::Video, "{}", setting.key);
            let custom = match setting.kind {
                SettingKind::Bool => {
                    SettingValue::Bool(get(&defaults, setting.id) != SettingValue::Bool(true))
                }
                SettingKind::Int { min, max, .. } => {
                    // Pick whichever bound differs from the shipped default.
                    if get(&defaults, setting.id) == SettingValue::Num(max as f64) {
                        SettingValue::Num(min as f64)
                    } else {
                        SettingValue::Num(max as f64)
                    }
                }
                SettingKind::Enum { values } => {
                    SettingValue::Text(values[values.len() - 1].to_string())
                }
                SettingKind::Rgb => SettingValue::Text("12, 34, 56".to_string()),
                other => panic!("unexpected subtitle kind for {}: {other:?}", setting.key),
            };
            set(&mut config, setting.id, &custom).unwrap();
            assert_ne!(
                get(&config, setting.id),
                get(&defaults, setting.id),
                "{} did not take its custom value",
                setting.key
            );

            let rendered = render_preset("subtitle", false, &capture(&config));
            let (parsed, warnings) = parse_preset(&rendered);
            assert!(warnings.is_empty(), "{warnings:?}");
            let mut reloaded = Config::default();
            assert!(apply_values(&mut reloaded, &parsed).is_empty());
            assert_eq!(
                get(&reloaded, setting.id),
                get(&config, setting.id),
                "{}",
                setting.key
            );

            let reset = default_value(setting.id).unwrap().clone();
            set(&mut config, setting.id, &reset).unwrap();
            assert_eq!(get(&config, setting.id), get(&defaults, setting.id));
        }
    }

    /// The Image tab sits directly left of Video, and every row in it is a live Metadata toggle.
    #[test]
    pub(crate) fn image_tab_sits_left_of_video_with_metadata_group() {
        assert_eq!(SettingsTab::Image as usize + 1, SettingsTab::Video as usize);

        let image_rows: Vec<_> = SETTINGS
            .iter()
            .filter(|setting| setting.tab == SettingsTab::Image)
            .collect();
        assert_eq!(image_rows.len(), 8);
        for setting in image_rows {
            assert_eq!(setting.group, "Apply Metadata", "{}", setting.key);
            assert_eq!(setting.applies, super::Applies::Live, "{}", setting.key);
            assert!(matches!(setting.kind, SettingKind::Bool), "{}", setting.key);
            assert!(
                matches!(setting.control(), RowControl::Toggle),
                "{}",
                setting.key
            );
        }
    }

    /// Only XMP's two sub-toggles have a parent, and both are declared after it in its group.
    #[test]
    pub(crate) fn xmp_sub_toggles_declare_their_parent() {
        use super::setting_parent;

        let xmp = setting_index_for_key("metadata_xmp").unwrap();
        for key in ["metadata_xmp_orientation", "metadata_xmp_adjustments"] {
            assert_eq!(setting_parent(key), Some("metadata_xmp"), "{key}");
            let id = setting_index_for_key(key).unwrap();
            assert!(id > xmp, "{key} must render below its parent");
            assert_eq!(SETTINGS[id].group, SETTINGS[xmp].group);
        }
        assert_eq!(setting_parent("metadata_exif"), None);
        assert_eq!(setting_parent("metadata_xmp"), None);
    }

    /// Search reaches the sub-toggles by label and by the standard's name, even though their
    /// labels alone are just "Orientation" / "Adjustments".
    #[test]
    pub(crate) fn xmp_sub_toggles_are_searchable() {
        for (query, key) in [
            ("XMP Orientation", "metadata_xmp_orientation"),
            ("Orientation", "metadata_xmp_orientation"),
            ("Adjustments", "metadata_xmp_adjustments"),
        ] {
            let ids = super::settings_search_results(query);
            assert!(
                ids.contains(&setting_index_for_key(key).unwrap()),
                "`{query}` does not find {key}: {ids:?}"
            );
        }
    }

    /// The [Image] section carries every metadata toggle and roundtrips both the shipped
    /// defaults and a fully flipped set of values.
    #[test]
    pub(crate) fn image_section_roundtrips_default_and_custom_values() {
        let mut custom = Config::default();
        for key in [
            "metadata_exif",
            "metadata_iptc",
            "metadata_xmp",
            "metadata_xmp_orientation",
            "metadata_xmp_adjustments",
            "metadata_c2pa",
            "metadata_icc",
            "metadata_makernotes",
        ] {
            let id = setting_index_for_key(key).unwrap();
            let flipped = match get(&custom, id) {
                SettingValue::Bool(on) => !on,
                other => panic!("{key} is not a bool: {other:?}"),
            };
            set(&mut custom, id, &SettingValue::Bool(flipped)).unwrap();
        }

        for config in [Config::default(), custom] {
            let rendered = render_preset("image", false, &capture(&config));
            assert_eq!(rendered.matches("[Image]").count(), 1, "{rendered}");
            let (parsed, warnings) = parse_preset(&rendered);
            assert!(warnings.is_empty(), "{warnings:?}");
            let mut reloaded = Config::default();
            assert!(apply_values(&mut reloaded, &parsed).is_empty());
            assert_eq!(capture(&reloaded), capture(&config));
        }
    }
}
