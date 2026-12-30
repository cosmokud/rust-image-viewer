//! Config defaults, INI/preset parser, alias and legacy-migration tests.

#![allow(unused_imports)]

use super::*;

use super::{default_config_ini, Config};

/// Every legacy spelling in `INI_ALIASES` must parse to the same `Config` as its registry
/// key, so a hand-edited old file and a preset file can never disagree.
#[test]
pub(crate) fn legacy_alias_spellings_parse_like_their_registry_key() {
    use super::{IniSection, INI_ALIASES};
    use crate::settings_registry::{capture, get, set, SettingKind, SettingValue, SETTINGS};

    fn section_name(section: IniSection) -> &'static str {
        match section {
            IniSection::Settings => "Settings",
            IniSection::Image => "Image",
            IniSection::Video => "Video",
            IniSection::Performance => "Performance",
            IniSection::Shortcuts => "Shortcuts",
            IniSection::State => "State",
            IniSection::Other => "Other",
        }
    }

    /// A value that is not the default, so an ignored alias cannot pass by luck.
    fn probe_text(id: usize) -> String {
        let setting = &SETTINGS[id];
        let default = get(&Config::default(), id);
        if let SettingKind::Bool = setting.kind {
            return match default {
                SettingValue::Bool(true) => "false".to_string(),
                _ => "true".to_string(),
            };
        }
        if let SettingKind::Enum { values } = setting.kind {
            for value in values {
                let mut probe = Config::default();
                if set(&mut probe, id, &SettingValue::Text(value.to_string())).is_ok()
                    && get(&probe, id) != default
                {
                    return value.to_string();
                }
            }
        }
        match setting.kind {
            SettingKind::Int { .. } | SettingKind::Float { .. } => {
                let (min, max) = match setting.kind {
                    SettingKind::Int { min, max, .. } => (min as f64, max as f64),
                    SettingKind::Float { min, max, .. } => (min, max),
                    _ => unreachable!(),
                };
                let current = match default {
                    SettingValue::Num(value) => value,
                    _ => min,
                };
                if current == max {
                    format!("{min}")
                } else {
                    format!("{max}")
                }
            }
            _ => {
                for candidate in [
                    "mouse_right",
                    "ctrl+scroll_up",
                    "12, 34, 56",
                    "12",
                    "ctrl",
                    "none",
                    "a",
                ] {
                    let mut probe = Config::default();
                    if set(&mut probe, id, &SettingValue::Text(candidate.to_string())).is_ok()
                        && get(&probe, id) != default
                    {
                        return candidate.to_string();
                    }
                }
                panic!("no probe value for {}", setting.key);
            }
        }
    }

    for (section, keys, target) in INI_ALIASES {
        let id = crate::settings_registry::setting_index_for_key(target)
            .unwrap_or_else(|| panic!("alias target `{target}` is not in SETTINGS"));
        let probe = probe_text(id);
        let section = section_name(section);
        let canonical = Config::parse_ini(&format!("[{section}]\n{target} = {probe}\n"));
        let reference = capture(&canonical);
        assert_ne!(reference, capture(&Config::default()), "probe for {target}");
        for spelling in keys {
            let parsed = Config::parse_ini(&format!("[{section}]\n{spelling} = {probe}\n"));
            assert_eq!(
                capture(&parsed),
                reference,
                "alias `{spelling}` -> `{target}`"
            );
        }
    }
}

/// Alias-table invariants: every target is a registry key, every target aliases itself,
/// spellings are non-empty lowercase, and no spelling is claimed twice in one section.
#[test]
pub(crate) fn legacy_alias_table_is_a_total_inverse_map() {
    use super::{IniSection, INI_ALIASES};
    use crate::settings_registry::{setting_index_for_key, SETTINGS};

    let mut seen: Vec<(IniSection, &str)> = Vec::new();
    for (section, keys, target) in INI_ALIASES {
        let id = setting_index_for_key(target)
            .unwrap_or_else(|| panic!("`{target}` is not a registry key"));
        assert!(
            !SETTINGS[id].key.is_empty(),
            "empty canonical key for `{target}`"
        );
        assert!(keys.contains(&target), "`{target}` must alias itself");
        for spelling in keys {
            assert!(!spelling.is_empty(), "empty alias for `{target}`");
            assert_eq!(
                spelling,
                &spelling.to_lowercase(),
                "alias must be lowercase"
            );
            assert!(
                !seen.contains(&(section, *spelling)),
                "`{spelling}` is claimed twice in the same section"
            );
            seen.push((section, *spelling));
        }
    }
    // Targets must equal a registry key byte-for-byte, not merely case-insensitively.
    for (section, keys, target) in INI_ALIASES {
        for spelling in keys {
            assert!(
                SETTINGS.iter().any(|setting| *setting.key == *target),
                "`{spelling}` loses its target"
            );
        }
        let _ = section;
    }
}

/// `controls_hide_delay` is section-dependent: controls delay in `[Settings]`, old per-video
/// name for `bottom_overlay_hide_delay` in `[Video]`; spelling-only routing moved the Settings key.
#[test]
pub(crate) fn section_dependent_spellings_keep_their_own_field() {
    let config = Config::parse_ini(
        "[Settings]\ncontrols_hide_delay = 7.0\n\n[Video]\ncontrols_hide_delay = 2.0\n",
    );

    assert_eq!(config.controls_hide_delay, 7.0);
    assert_eq!(config.bottom_overlay_hide_delay, 2.0);
}

/// The shipped legacy template (`assets/config.ini`) and the hardcoded defaults must agree,
/// so switching the app from `config.ini` to preset files cannot change behaviour for anyone.
#[test]
pub(crate) fn shipped_legacy_config_matches_code_defaults() {
    let shipped = Config::parse_ini(include_str!("../../assets/config.ini"));
    let defaults = Config::default();
    let shipped = crate::settings_registry::capture(&shipped);
    let defaults = crate::settings_registry::capture(&defaults);
    let mut diffs = Vec::new();
    for ((id, shipped_value), (_, default_value)) in shipped.iter().zip(defaults.iter()) {
        if shipped_value != default_value {
            diffs.push(format!(
                "{}: shipped={shipped_value:?} default={default_value:?}",
                crate::settings_registry::SETTINGS[*id].key
            ));
        }
    }
    assert!(diffs.is_empty(), "{diffs:#?}");
}

/// `subtitle_exact_ass` defaults on (also in `default.ini`), parses from `[Video]`, and round-trips through the registry.
#[test]
pub(crate) fn subtitle_exact_ass_defaults_on_and_roundtrips() {
    use crate::settings_registry::{
        capture, default_value, render_preset, set, setting_index_for_key, SettingValue,
    };

    assert!(Config::default().subtitle_exact_ass);
    assert!(default_config_ini().contains("subtitle_exact_ass = true"));

    let parsed = Config::parse_ini("[Video]\nsubtitle_exact_ass = false\n");
    assert!(!parsed.subtitle_exact_ass, "the INI key was not parsed");

    let rendered = render_preset("exact", false, &capture(&parsed));
    assert!(rendered.contains("subtitle_exact_ass = false"));

    let id = setting_index_for_key("subtitle_exact_ass").expect("registered");
    let mut config = Config::default();
    set(&mut config, id, &SettingValue::Bool(false)).expect("set");
    assert!(!config.subtitle_exact_ass);
    let reset = default_value(id).expect("has a default").clone();
    set(&mut config, id, &reset).expect("reset");
    assert!(config.subtitle_exact_ass);
}

#[test]
pub(crate) fn fullscreen_reset_fit_on_mode_switch_defaults_true() {
    let config = Config::default();

    assert!(config.fullscreen_reset_fit_on_mode_switch);
    assert!(default_config_ini().contains("fullscreen_reset_fit_on_mode_switch = true"));
}

#[test]
pub(crate) fn fullscreen_reset_fit_on_mode_switch_parses_false() {
    let config = Config::parse_ini("[settings]\nfullscreen_reset_fit_on_mode_switch = false\n");

    assert!(!config.fullscreen_reset_fit_on_mode_switch);
}

#[test]
pub(crate) fn manga_long_strip_reset_fit_on_fullscreen_exit_defaults_true() {
    let config = Config::default();

    assert!(config.manga_long_strip_reset_fit_on_fullscreen_exit);
    assert!(default_config_ini().contains("manga_long_strip_reset_fit_on_fullscreen_exit = true"));
}

#[test]
pub(crate) fn manga_long_strip_reset_fit_on_fullscreen_exit_parses_false() {
    let config =
        Config::parse_ini("[settings]\nmanga_long_strip_reset_fit_on_fullscreen_exit = false\n");

    assert!(!config.manga_long_strip_reset_fit_on_fullscreen_exit);
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_defaults_true() {
    let config = Config::default();

    assert!(config.fullscreen_remember_view_state_in_ram);
    assert!(default_config_ini().contains("fullscreen_remember_view_state_in_ram = true"));
}

#[test]
pub(crate) fn fullscreen_remember_view_state_in_ram_parses_false() {
    let config = Config::parse_ini("[settings]\nfullscreen_remember_view_state_in_ram = false\n");

    assert!(!config.fullscreen_remember_view_state_in_ram);
}

/// A hand-edited `config.ini` is not limited to the slider range: the megapixel keys keep
/// values above it and clamp only at their `hard_min` of 1 (not the slider min of 8).
#[test]
pub(crate) fn decode_limits_in_config_ini_are_not_limited_to_the_slider_range() {
    let config = Config::parse_ini(
        "[Performance]\nmax_decode_megapixels = 10000\nlarge_decode_threshold_megapixels = 5000\n",
    );
    assert_eq!(config.max_decode_megapixels, 10_000);
    assert_eq!(config.large_decode_threshold_megapixels, 5_000);

    let below = Config::parse_ini(
        "[Performance]\nmax_decode_megapixels = 0\nlarge_decode_threshold_megapixels = 0\n",
    );
    assert_eq!(below.max_decode_megapixels, 1);
    assert_eq!(below.large_decode_threshold_megapixels, 1);
}

#[test]
pub(crate) fn solo_navigation_loading_overlay_opacity_defaults_to_33_and_parses() {
    assert_eq!(
        Config::parse_ini("").solo_navigation_loading_overlay_opacity,
        33
    );
    assert_eq!(
        Config::parse_ini("[Performance]\nsolo_navigation_loading_overlay_opacity = 25\n")
            .solo_navigation_loading_overlay_opacity,
        25
    );
    assert_eq!(
        Config::parse_ini("[Performance]\nloading_overlay_opacity = 80\n")
            .solo_navigation_loading_overlay_opacity,
        80
    );
    assert_eq!(
        Config::parse_ini("[Performance]\nloading_overlay_opacity = 500\n")
            .solo_navigation_loading_overlay_opacity,
        100
    );
}

#[test]
pub(crate) fn manga_play_button_opacity_defaults_to_33_and_parses() {
    assert_eq!(Config::parse_ini("").manga_play_button_opacity, 33);
    assert_eq!(
        Config::parse_ini("[Settings]\nmanga_play_button_opacity = 60\n").manga_play_button_opacity,
        60
    );
    assert_eq!(
        Config::parse_ini("[Settings]\nplay_button_opacity = 80\n").manga_play_button_opacity,
        80
    );
    assert_eq!(
        Config::parse_ini("[Settings]\nmanga_play_button_opacity = 500\n")
            .manga_play_button_opacity,
        100
    );
}

#[test]
pub(crate) fn solo_navigation_loading_delay_defaults_to_500_ms_and_parses() {
    assert_eq!(Config::parse_ini("").solo_navigation_loading_delay_ms, 500);
    assert_eq!(
        Config::parse_ini("[Performance]\nsolo_navigation_loading_delay_ms = 750\n")
            .solo_navigation_loading_delay_ms,
        750
    );
    assert_eq!(
        Config::parse_ini("[Performance]\nloading_overlay_delay_ms = 120\n")
            .solo_navigation_loading_delay_ms,
        120
    );
    assert_eq!(
        Config::parse_ini("[Performance]\nnavigation_loading_delay_ms = 0\n")
            .solo_navigation_loading_delay_ms,
        0
    );
}

#[test]
pub(crate) fn anim_hover_delay_defaults_to_zero_and_parses() {
    assert_eq!(Config::parse_ini("").anim_hover_delay_ms, 0);
    assert_eq!(
        Config::parse_ini("[Performance]\nanim_hover_delay_ms = 250\n").anim_hover_delay_ms,
        250
    );
    assert_eq!(
        Config::parse_ini("[Performance]\nanimated_hover_delay_ms = 125\n").anim_hover_delay_ms,
        125
    );
}

/// Retired CUDA keys in old `config.ini` files are ignored without dropping nearby Performance settings.
#[test]
pub(crate) fn retired_cuda_keys_in_ini_are_silently_ignored() {
    let config = Config::parse_ini(
        "[Performance]\nenable_cuda = true\ncuda = false\ncuda_acceleration = true\nenable_d3d12 = false\n",
    );
    assert!(!config.enable_d3d12);
    assert_eq!(
        crate::settings_registry::setting_index_for_key("enable_cuda"),
        None
    );
}

#[test]
pub(crate) fn theme_defaults_to_system_and_roundtrips_case_insensitively() {
    let defaults = Config::default();
    assert_eq!(defaults.theme, UiTheme::System);
    assert_eq!(
        defaults.theme.to_egui_theme_preference(),
        egui::ThemePreference::System
    );
    assert!(default_config_ini().contains("theme = system"));

    let light = Config::parse_ini("[Settings]\ntheme = LIGHT\n");
    assert_eq!(light.theme, UiTheme::Light);
    assert_eq!(
        light.theme.to_egui_theme_preference(),
        egui::ThemePreference::Light
    );

    let dark = Config::parse_ini("[Settings]\ntheme = Dark\n");
    assert_eq!(dark.theme, UiTheme::Dark);
    assert_eq!(
        dark.theme.to_egui_theme_preference(),
        egui::ThemePreference::Dark
    );

    let invalid = Config::parse_ini("[Settings]\ntheme = neon_purple\n");
    assert_eq!(invalid.theme, UiTheme::System);
}

/// A test build must never resolve the real profile directory: `app_dirs` redirects
/// `cfg(test)` to `<temp>/riv-test-config/<pid>`. Otherwise `Config::load()` (creates/repairs
/// the active preset) and `Drop`'s `pending_idle_config_sync` flush (`save()`) let `cargo test`
/// rewrite the live `presets/<name>.ini` with test mutations: a test-only
/// `manga_arrow_scroll_speed = 400` (default 140) once changed how the shipped app scrolled.
#[test]
pub(crate) fn tests_never_resolve_the_real_profile_directory() {
    let config_dir = crate::app_dirs::app_config_dir().expect("a config dir");
    let local_dir = crate::app_dirs::app_local_data_dir().expect("a local data dir");
    let sandbox = std::env::temp_dir().join("riv-test-config");

    assert!(
        config_dir.starts_with(&sandbox),
        "test config dir {config_dir:?} escapes the sandbox {sandbox:?}"
    );
    assert!(
        local_dir.starts_with(&sandbox),
        "test local data dir {local_dir:?} escapes the sandbox {sandbox:?}"
    );
    assert_ne!(
        config_dir,
        std::path::PathBuf::from(crate::app_dirs::APP_DIR_NAME),
        "test config dir resolved to a bare app directory"
    );
}

/// `assets/config.ini` spans `[Settings]`, `[Shortcuts]`, `[Image]`, `[Video]`, `[Performance]`,
/// and `[State]`. Probe every template key with a non-default value across all setting kinds
/// (`[State]` keys against `state_*`) so `Config::parse_ini` cannot silently drop any key.
#[test]
pub(crate) fn every_settings_key_in_the_legacy_template_is_read() {
    use crate::settings_registry::capture;

    let template = include_str!("../../assets/config.ini");
    let mut section = String::new();
    let mut ignored = Vec::new();
    let mut checked = 0usize;
    for line in template.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            section = name.trim().to_string();
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_lowercase();
        if section.eq_ignore_ascii_case("state") {
            let defaults = Config::default();
            let probe = match key.as_str() {
                "muted_state" => "false",
                "volume_state" => "0.5",
                "show_breadcrumb_bar" => "false",
                _ => continue,
            };
            checked += 1;
            let parsed = Config::parse_ini(&format!("[State]\n{key} = {probe}\n"));
            let changed = match key.as_str() {
                "muted_state" => parsed.state_muted != defaults.state_muted,
                "volume_state" => (parsed.state_volume - defaults.state_volume).abs() > 1e-6,
                "show_breadcrumb_bar" => {
                    parsed.state_show_breadcrumb_bar != defaults.state_show_breadcrumb_bar
                }
                _ => false,
            };
            if !changed {
                ignored.push(format!("[State] {key}"));
            }
            continue;
        }
        let Some(id) = crate::settings_registry::setting_index_for_key(&key) else {
            ignored.push(format!("[{section}] {key} (not in SETTINGS)"));
            continue;
        };
        let probe = probe_text_for_template(id)
            .unwrap_or_else(|| panic!("no probe value for [{section}] {key}"));
        checked += 1;
        let parsed = Config::parse_ini(&format!("[{section}]\n{key} = {probe}\n"));
        if capture(&parsed) == capture(&Config::default()) {
            ignored.push(format!("[{section}] {key}"));
        }
    }

    assert!(checked > 100, "expected >100 template keys, got {checked}");
    assert!(
        ignored.is_empty(),
        "assets/config.ini ships keys the legacy reader drops: {ignored:?}"
    );
}

/// Every non-shortcut setting in `SETTINGS` must be shipped in `assets/config.ini` under its
/// canonical section and parsed to a non-default value by `Config::parse_ini`.
#[test]
pub(crate) fn every_non_shortcut_setting_is_in_legacy_template_and_parsed() {
    use crate::settings_registry::{capture, section_of, SettingsTab, SETTINGS};
    use std::collections::HashSet;

    let template = include_str!("../../assets/config.ini");
    let mut shipped: HashSet<(String, String)> = HashSet::new();
    let mut section = String::new();
    for line in template.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        if let Some((key, _)) = line.split_once('=') {
            shipped.insert((section.clone(), key.trim().to_ascii_lowercase()));
        }
    }

    let mut missing = Vec::new();
    for setting in SETTINGS
        .iter()
        .filter(|setting| setting.tab != SettingsTab::Shortcuts)
    {
        let sec = section_of(setting);
        if !shipped.contains(&(sec.to_ascii_lowercase(), setting.key.to_ascii_lowercase())) {
            missing.push(format!("[{sec}] {}", setting.key));
            continue;
        }
        let probe = probe_text_for_template(setting.id)
            .unwrap_or_else(|| panic!("no probe for {}", setting.key));
        let parsed = Config::parse_ini(&format!("[{sec}]\n{} = {probe}\n", setting.key));
        assert_ne!(
            capture(&parsed),
            capture(&Config::default()),
            "parse_ini dropped [{sec}] {}",
            setting.key
        );
    }

    assert!(
        missing.is_empty(),
        "non-shortcut SETTINGS missing from assets/config.ini: {missing:?}"
    );
}

#[test]
pub(crate) fn parse_ini_defers_masonry_max_clamp_and_preserves_background_rgb() {
    // masonry_items_per_row before masonry_items_per_row_max must survive > 10 (guards run after all lines).
    let parsed = Config::parse_ini(
        "[Settings]\nmasonry_items_per_row = 15\nmasonry_items_per_row_max = 20\n",
    );
    assert_eq!(parsed.masonry_items_per_row_max, 20);
    assert_eq!(parsed.masonry_items_per_row, 15);

    // background_rgb edited in the shipped template survives; commented `; background_r/g/b` lines stay inert.
    let edited = include_str!("../../assets/config.ini").replacen(
        "background_rgb = 0, 0, 0",
        "background_rgb = 12, 34, 56",
        1,
    );
    let parsed = Config::parse_ini(&edited);
    assert_eq!(parsed.background_rgb, [12, 34, 56]);
}

#[test]
pub(crate) fn multi_modifier_key_bindings_roundtrip_canonically() {
    use crate::config::{binding_to_string, parse_input_binding, InputBinding, ShortcutModifier};

    let ctrl_shift = ShortcutModifier {
        ctrl: true,
        shift: true,
        alt: false,
    };
    let all = ShortcutModifier {
        ctrl: true,
        shift: true,
        alt: true,
    };
    let shift_alt = ShortcutModifier {
        ctrl: false,
        shift: true,
        alt: true,
    };
    for (text, key, modifiers) in [
        ("ctrl+w", egui::Key::W, ShortcutModifier::CTRL),
        ("ctrl+shift+a", egui::Key::A, ctrl_shift),
        ("ctrl+shift+alt+f3", egui::Key::F3, all),
        ("shift+alt+arrowleft", egui::Key::ArrowLeft, shift_alt),
    ] {
        let binding = parse_input_binding(text).unwrap_or_else(|| panic!("parse {text}"));
        assert_eq!(
            binding,
            InputBinding::key_with_modifiers(key, modifiers),
            "{text}"
        );
        assert_eq!(binding_to_string(&binding), text, "{text}");
    }

    // Any modifier order parses to the canonical ctrl/shift/alt order.
    assert_eq!(
        binding_to_string(&parse_input_binding("alt+shift+ctrl+k").unwrap()),
        "ctrl+shift+alt+k"
    );
    // Single modifiers keep their dedicated variants.
    assert_eq!(
        parse_input_binding("ctrl+k"),
        Some(InputBinding::KeyWithCtrl(egui::Key::K))
    );
}

#[test]
pub(crate) fn mouse_multi_click_bindings_roundtrip() {
    use crate::config::{
        binding_to_string, parse_input_binding, InputBinding, MouseGesture, ShortcutModifier,
    };

    for (text, binding) in [
        ("mouse_left_double", InputBinding::MouseLeftDouble),
        ("mouse_left_triple", InputBinding::MouseLeftTriple),
        ("mouse_right_double", InputBinding::MouseRightDouble),
        ("mouse_right_triple", InputBinding::MouseRightTriple),
        ("mouse_middle_double", InputBinding::MouseMiddleDouble),
        ("mouse_middle_triple", InputBinding::MouseMiddleTriple),
    ] {
        assert_eq!(parse_input_binding(text), Some(binding.clone()), "{text}");
        assert_eq!(binding_to_string(&binding), text, "{text}");
    }
    assert_eq!(
        parse_input_binding("double_click_right"),
        Some(InputBinding::MouseRightDouble)
    );
    assert_eq!(
        parse_input_binding("triple_click_middle"),
        Some(InputBinding::MouseMiddleTriple)
    );
    // Multi-click bindings take modifier prefixes too.
    assert_eq!(
        parse_input_binding("ctrl+mouse_left_double"),
        Some(InputBinding::MouseWithModifiers(
            MouseGesture::LeftDouble,
            ShortcutModifier::CTRL,
        ))
    );
}

#[test]
pub(crate) fn modifier_mouse_bindings_roundtrip() {
    use crate::config::{
        binding_to_string, parse_input_binding, InputBinding, MouseGesture, ShortcutModifier,
    };

    let shift = ShortcutModifier {
        ctrl: false,
        shift: true,
        alt: false,
    };
    let all = ShortcutModifier {
        ctrl: true,
        shift: true,
        alt: true,
    };
    for (text, binding) in [
        (
            "ctrl+mouse_left",
            InputBinding::MouseWithModifiers(MouseGesture::Left, ShortcutModifier::CTRL),
        ),
        (
            "shift+mouse_middle_triple",
            InputBinding::MouseWithModifiers(MouseGesture::MiddleTriple, shift),
        ),
        (
            "ctrl+shift+alt+mouse5",
            InputBinding::MouseWithModifiers(MouseGesture::Mouse5, all),
        ),
    ] {
        assert_eq!(parse_input_binding(text), Some(binding.clone()), "{text}");
        assert_eq!(binding_to_string(&binding), text, "{text}");
    }
    // Any modifier order parses; canonical text emits ctrl, shift, alt.
    assert_eq!(
        binding_to_string(&parse_input_binding("alt+shift+ctrl+mouse_right_double").unwrap()),
        "ctrl+shift+alt+mouse_right_double"
    );
    // Aliases work with modifiers too.
    assert_eq!(
        parse_input_binding("shift+triple_click_middle"),
        Some(InputBinding::MouseWithModifiers(
            MouseGesture::MiddleTriple,
            shift
        ))
    );
    assert_eq!(
        parse_input_binding("alt+xbutton1"),
        Some(InputBinding::MouseWithModifiers(
            MouseGesture::Mouse4,
            ShortcutModifier {
                ctrl: false,
                shift: false,
                alt: true,
            },
        ))
    );
    // No modifier prefix keeps the plain canonical variants.
    assert_eq!(
        parse_input_binding("mouse_left"),
        Some(InputBinding::MouseLeft)
    );
    assert_eq!(
        binding_to_string(&InputBinding::mouse_with_modifiers(
            MouseGesture::MiddleTriple,
            shift
        )),
        "shift+mouse_middle_triple"
    );
}

#[test]
pub(crate) fn scroll_multi_modifier_bindings_roundtrip() {
    use crate::config::{
        binding_to_string, parse_input_binding, InputBinding, ScrollDirection, ShortcutModifier,
    };

    let ctrl_shift = ShortcutModifier {
        ctrl: true,
        shift: true,
        alt: false,
    };
    let all = ShortcutModifier {
        ctrl: true,
        shift: true,
        alt: true,
    };
    for (text, binding) in [
        ("scroll_up", InputBinding::ScrollUp),
        ("ctrl+scroll_left", InputBinding::CtrlScrollLeft),
        ("shift+scroll_down", InputBinding::ShiftScrollDown),
        (
            "alt+scroll_up",
            InputBinding::ScrollWithModifiers(
                ScrollDirection::Up,
                ShortcutModifier {
                    ctrl: false,
                    shift: false,
                    alt: true,
                },
            ),
        ),
        (
            "ctrl+shift+scroll_right",
            InputBinding::ScrollWithModifiers(ScrollDirection::Right, ctrl_shift),
        ),
        (
            "ctrl+shift+alt+scroll_down",
            InputBinding::ScrollWithModifiers(ScrollDirection::Down, all),
        ),
    ] {
        assert_eq!(parse_input_binding(text), Some(binding.clone()), "{text}");
        assert_eq!(binding_to_string(&binding), text, "{text}");
    }
    // Any modifier order parses; canonical text emits ctrl, shift, alt.
    assert_eq!(
        binding_to_string(&parse_input_binding("alt+shift+ctrl+wheel_up").unwrap()),
        "ctrl+shift+alt+scroll_up"
    );
}

#[test]
pub(crate) fn numpad_keys_roundtrip_distinct_from_main_keys() {
    use crate::config::{
        binding_to_string, parse_input_binding, parse_optional_mark_key, InputBinding, NumpadKey,
        ShortcutKey, ShortcutModifier,
    };

    let plain_pairs: &[(&str, NumpadKey, Option<&str>)] = &[
        ("numpad0", NumpadKey::Num0, Some("num0")),
        ("numpad1", NumpadKey::Num1, Some("num1")),
        ("numpad2", NumpadKey::Num2, Some("num2")),
        ("numpad3", NumpadKey::Num3, Some("num3")),
        ("numpad4", NumpadKey::Num4, Some("num4")),
        ("numpad5", NumpadKey::Num5, Some("num5")),
        ("numpad6", NumpadKey::Num6, Some("num6")),
        ("numpad7", NumpadKey::Num7, Some("num7")),
        ("numpad8", NumpadKey::Num8, Some("num8")),
        ("numpad9", NumpadKey::Num9, Some("num9")),
        ("numpad_add", NumpadKey::Add, None),
        ("numpad_subtract", NumpadKey::Subtract, Some("minus")),
        ("numpad_multiply", NumpadKey::Multiply, None),
        ("numpad_divide", NumpadKey::Divide, None),
        ("numpad_decimal", NumpadKey::Decimal, None),
        ("numpad_comma", NumpadKey::Comma, None),
        ("numpad_equal", NumpadKey::Equal, Some("equals")),
        ("numpad_enter", NumpadKey::Enter, Some("enter")),
    ];
    for (text, key, main_text) in plain_pairs {
        let binding = parse_input_binding(text).unwrap_or_else(|| panic!("parse {text}"));
        assert_eq!(
            binding,
            InputBinding::NumpadKey(*key, ShortcutModifier::NONE),
            "{text}"
        );
        assert_eq!(binding_to_string(&binding), *text, "{text}");
        if let Some(main_text) = main_text {
            let main = parse_input_binding(main_text).expect("main counterpart parses");
            assert_ne!(main, binding, "{text} must not equal {main_text}");
        }
    }

    let combo = ShortcutModifier {
        ctrl: true,
        shift: true,
        alt: false,
    };
    let combined = parse_input_binding("shift+ctrl+numpad1").unwrap();
    assert_eq!(combined, InputBinding::NumpadKey(NumpadKey::Num1, combo));
    assert_eq!(binding_to_string(&combined), "ctrl+shift+numpad1");
    assert_eq!(
        parse_input_binding("ctrl+shift+alt+numpad_add"),
        Some(InputBinding::NumpadKey(
            NumpadKey::Add,
            ShortcutModifier {
                ctrl: true,
                shift: true,
                alt: true,
            }
        ))
    );

    // Single-key rows keep the same numpad/main distinction.
    assert_eq!(
        parse_optional_mark_key("numpad1"),
        Some(Some(ShortcutKey::Numpad(NumpadKey::Num1)))
    );
    assert_eq!(
        parse_optional_mark_key("1"),
        Some(Some(ShortcutKey::Main(egui::Key::Num1)))
    );
    assert_eq!(
        parse_optional_mark_key("num1"),
        Some(Some(ShortcutKey::Main(egui::Key::Num1)))
    );
}

/// Customized canonical `masonry_*` wins; a default `masonry_*` yields to a customized
/// deprecated `gallery_*` alias, for pan and mark keys alike.
#[test]
pub(crate) fn parse_ini_resolves_masonry_and_gallery_shortcut_precedence() {
    let edited_masonry = Config::parse_ini(
        "[Shortcuts]\nmasonry_pan = mouse_middle\ngallery_pan = mouse_left, shift+scroll_up, shift+scroll_down\n",
    );
    assert_eq!(
        edited_masonry.get_bindings(Action::MasonryPan),
        vec![InputBinding::MouseMiddle]
    );

    let edited_gallery =
        Config::parse_ini("[Shortcuts]\nmasonry_pan = mouse_left\ngallery_pan = mouse_middle\n");
    assert_eq!(
        edited_gallery.get_bindings(Action::MasonryPan),
        vec![InputBinding::MouseMiddle]
    );

    let edited_mark =
        Config::parse_ini("[Shortcuts]\nmasonry_mark_file = m\ngallery_mark_file = space\n");
    assert_eq!(
        edited_mark.masonry_mark_file,
        Some(ShortcutKey::Main(egui::Key::M))
    );
    let edited_gallery_mark =
        Config::parse_ini("[Shortcuts]\nmasonry_mark_file = space\ngallery_mark_file = m\n");
    assert_eq!(
        edited_gallery_mark.masonry_mark_file,
        Some(ShortcutKey::Main(egui::Key::M))
    );
}

#[test]
pub(crate) fn parse_ini_accepts_legacy_enum_aliases() {
    let parsed = Config::parse_ini(
        "[Settings]\ntheme = auto\nfullscreen_mode = work_area\ncopy_path_separator = slash\n\n[Video]\nmuted_by_default = yes\n",
    );
    assert_eq!(parsed.theme, UiTheme::System);
    assert_eq!(parsed.fullscreen_mode, FullscreenMode::Windowed);
    assert_eq!(parsed.copy_path_separator, CopyPathSeparator::ForwardSlash);
    // Explicit bool (yes/true) clears the muted-remember flag; only "remember" sets it.
    assert!(!parsed.video_muted_remember);
    assert!(parsed.video_muted_by_default);
}

/// A value that is not `id`'s default and that the setting accepts, covering every `SettingKind`.
#[cfg(test)]
fn probe_text_for_template(id: usize) -> Option<String> {
    use crate::settings_registry::{get, set, SettingKind, SettingValue, SETTINGS};

    let default = get(&Config::default(), id);
    match SETTINGS[id].kind {
        SettingKind::Bool => Some(match default {
            SettingValue::Bool(true) => "false".to_string(),
            _ => "true".to_string(),
        }),
        SettingKind::Int { min, max, .. } => {
            let current = match default {
                SettingValue::Num(value) => value,
                _ => min as f64,
            };
            Some(if current == max as f64 {
                format!("{min}")
            } else {
                format!("{max}")
            })
        }
        SettingKind::Float { min, max, .. } => {
            let current = match default {
                SettingValue::Num(value) => value,
                _ => min,
            };
            Some(if current == max {
                format!("{min}")
            } else {
                format!("{max}")
            })
        }
        SettingKind::Enum { values } => {
            // Enum-shaped in the registry, but it accepts `remember` or a numeric volume.
            if SETTINGS[id].key == "default_volume" {
                return Some("0.35".to_string());
            }
            values
                .iter()
                .find(|value| {
                    let mut probe = Config::default();
                    set(&mut probe, id, &SettingValue::Text(value.to_string())).is_ok()
                        && get(&probe, id) != default
                })
                .map(|value| value.to_string())
        }
        SettingKind::Rgb => Some("12, 34, 56".to_string()),
        SettingKind::Key => Some("k".to_string()),
        SettingKind::Modifier => Some("alt".to_string()),
        SettingKind::Binding => Some("f9".to_string()),
        SettingKind::BindingList => Some("alt+f9".to_string()),
    }
}

#[cfg(test)]
fn make_temp_test_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir()
        .join("riv-test-config")
        .join(format!("phase1-{}-{tag}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
pub(crate) fn exe_dir_config_migrates_once_and_never_wipes_state_on_relaunch() {
    let root = make_temp_test_dir("exe-migrate");
    let config_dir = root.join("appdata");
    let presets_dir = config_dir.join("presets");
    let exe_dir = root.join("exe");
    std::fs::create_dir_all(&exe_dir).unwrap();

    // First launch with a legacy config.ini beside the exe.
    std::fs::write(
        exe_dir.join("config.ini"),
        "[Settings]\nzoom_step = 1.25\n\n[State]\nmuted_state = false\nvolume_state = 0.65\nshow_breadcrumb_bar = false\n",
    )
    .unwrap();

    let first = Config::load_from_dirs(&config_dir, &presets_dir, Some(&exe_dir));
    assert!((first.zoom_step - 1.25).abs() < 1e-6);
    assert_eq!(first.active_preset.as_deref(), Some("user"));
    assert!(!first.state_muted);
    assert!((first.state_volume - 0.65).abs() < 1e-6);
    assert!(!first.state_show_breadcrumb_bar);
    assert!(presets_dir.join("user.ini").exists());
    assert!(!config_dir.join("config.ini").exists());

    // Still-present exe_dir/config.ini (read-only dir) plus updated state; state.ini exists, so migration is skipped.
    std::fs::write(
        exe_dir.join("config.ini"),
        "[Settings]\nzoom_step = 1.02\n\n[State]\nmuted_state = true\nvolume_state = 0.0\nshow_breadcrumb_bar = true\n",
    )
    .unwrap();
    std::fs::write(
        presets_dir.join("custom.ini"),
        "[Settings]\nzoom_step = 1.5\n",
    )
    .unwrap();
    Config::write_state_file_to_path(
        &config_dir.join("state.ini"),
        Some("custom"),
        false,
        0.8,
        false,
        Some(1_777_777_777),
    )
    .unwrap();

    // Second launch must NOT re-migrate exe_dir/config.ini or wipe state.ini.
    let second = Config::load_from_dirs(&config_dir, &presets_dir, Some(&exe_dir));
    assert_eq!(second.active_preset.as_deref(), Some("custom"));
    assert!((second.zoom_step - 1.5).abs() < 1e-6);
    assert!(!second.state_muted);
    assert!((second.state_volume - 0.8).abs() < 1e-6);
    assert!(!second.state_show_breadcrumb_bar);
    assert_eq!(second.state_last_update_check_unix, Some(1_777_777_777));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn appdata_legacy_config_preserves_existing_user_preset_and_state() {
    let root = make_temp_test_dir("appdata-nonclobber");
    let config_dir = root.join("appdata");
    let presets_dir = config_dir.join("presets");
    std::fs::create_dir_all(&presets_dir).unwrap();

    std::fs::write(
        presets_dir.join("user.ini"),
        "[Settings]\nzoom_step = 1.4\n",
    )
    .unwrap();
    Config::write_state_file_to_path(
        &config_dir.join("state.ini"),
        Some("user"),
        false,
        0.75,
        false,
        Some(1_700_000_000),
    )
    .unwrap();

    // Drop a custom legacy config.ini into AppData after presets already exist.
    std::fs::write(
        config_dir.join("config.ini"),
        "[Settings]\nzoom_step = 1.15\n\n[State]\nmuted_state = true\nvolume_state = 0.0\n",
    )
    .unwrap();

    let loaded = Config::load_from_dirs(&config_dir, &presets_dir, None);
    // Existing user.ini and state.ini must stay intact.
    assert_eq!(loaded.active_preset.as_deref(), Some("user"));
    assert!((loaded.zoom_step - 1.4).abs() < 1e-6);
    assert!(!loaded.state_muted);
    assert!((loaded.state_volume - 0.75).abs() < 1e-6);
    assert!(!loaded.state_show_breadcrumb_bar);
    assert_eq!(loaded.state_last_update_check_unix, Some(1_700_000_000));
    assert!(!config_dir.join("config.ini").exists());
    // Legacy values are saved to a non-clobbering legacy.ini preset.
    let legacy_content = std::fs::read_to_string(presets_dir.join("legacy.ini")).unwrap();
    assert!(legacy_content.contains("zoom_step = 1.15"));

    // A second legacy drop creates legacy-2.ini instead of clobbering legacy.ini.
    std::fs::write(
        config_dir.join("config.ini"),
        "[Settings]\nzoom_step = 1.35\n",
    )
    .unwrap();
    let _ = Config::load_from_dirs(&config_dir, &presets_dir, None);
    assert!(presets_dir.join("legacy-2.ini").exists());
    assert!(!config_dir.join("config.ini").exists());

    // A default-only legacy drop is removed without creating legacy-3.ini.
    std::fs::write(config_dir.join("config.ini"), "[Settings]\n").unwrap();
    let _ = Config::load_from_dirs(&config_dir, &presets_dir, None);
    assert!(!presets_dir.join("legacy-3.ini").exists());
    assert!(!config_dir.join("config.ini").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn state_file_strips_utf8_bom_and_guards_non_finite_volume() {
    let root = make_temp_test_dir("state-bom");
    let state_path = root.join("state.ini");

    std::fs::write(
        &state_path,
        "\u{feff}active_preset = night\nmuted_state = false\nvolume_state = NaN\nshow_breadcrumb_bar = false\nlast_update_check_unix = 123456\n",
    )
    .unwrap();

    let state = Config::read_state_file_from_path(&state_path);
    assert_eq!(state.active_preset.as_deref(), Some("night"));
    assert_eq!(state.muted, Some(false));
    assert_eq!(state.volume, None);
    assert_eq!(state.show_breadcrumb_bar, Some(false));
    assert_eq!(state.last_update_check_unix, Some(123_456));

    // Reading NaN yields None above; writing a non-finite volume falls back to 0.0.
    Config::write_state_file_to_path(&state_path, Some("user"), false, f64::NAN, true, None)
        .unwrap();
    let written = std::fs::read_to_string(&state_path).unwrap();
    assert!(written.contains("volume_state = 0.0"), "{written}");

    // `update_video_state` ignores a non-finite volume, keeping the last finite value.
    let mut cfg = Config::default();
    cfg.update_video_state(false, 0.5);
    cfg.update_video_state(false, f64::NAN);
    assert!((cfg.state_volume - 0.5).abs() < 1e-6);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
pub(crate) fn unreadable_legacy_config_is_not_deleted() {
    let root = make_temp_test_dir("unreadable");
    let config_dir = root.join("appdata");
    let presets_dir = config_dir.join("presets");
    std::fs::create_dir_all(&config_dir).unwrap();

    let legacy_path = config_dir.join("config.ini");
    // Invalid UTF-8 causes fs::read_to_string to return Err.
    std::fs::write(&legacy_path, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();

    Config::migrate_legacy_config_in_dirs(&config_dir, &presets_dir, None);
    assert!(
        legacy_path.exists(),
        "unreadable legacy config.ini must not be deleted"
    );
    assert!(!config_dir.join("state.ini").exists());

    let _ = std::fs::remove_dir_all(&root);
}

/// Metadata probing ships with only EXIF on; every other standard costs parsing time.
#[test]
pub(crate) fn metadata_defaults_enable_only_exif() {
    let config = Config::default();
    assert!(config.metadata_exif);
    assert!(!config.metadata_iptc);
    assert!(!config.metadata_xmp);
    assert!(!config.metadata_xmp_orientation);
    assert!(!config.metadata_xmp_adjustments);
    assert!(!config.metadata_c2pa);
    assert!(!config.metadata_icc);
    assert!(!config.metadata_makernotes);
    assert_eq!(
        crate::image_metadata::MetadataOptions::from_config(&config),
        crate::image_metadata::MetadataOptions::default()
    );
}

/// The XMP sub-toggles are inert unless XMP itself is on.
#[test]
pub(crate) fn metadata_options_from_config_gate_xmp_subtoggles() {
    use crate::image_metadata::MetadataOptions;

    let mut config = Config {
        metadata_xmp_orientation: true,
        metadata_xmp_adjustments: true,
        ..Config::default()
    };
    let opts = MetadataOptions::from_config(&config);
    assert!(!opts.xmp);
    assert!(!opts.xmp_orientation);
    assert!(!opts.xmp_adjustments);

    config.metadata_xmp = true;
    let opts = MetadataOptions::from_config(&config);
    assert!(opts.xmp);
    assert!(opts.xmp_orientation);
    assert!(opts.xmp_adjustments);
    assert_eq!(
        opts,
        MetadataOptions {
            exif: true,
            xmp: true,
            xmp_orientation: true,
            xmp_adjustments: true,
            ..MetadataOptions::none()
        }
    );
}

/// A legacy `config.ini` `[Image]` section routes its `metadata_*` keys into `Config`.
#[test]
pub(crate) fn image_section_legacy_keys_parse_into_config() {
    let parsed = Config::parse_ini(
        "[Image]\nmetadata_exif = false\nmetadata_xmp = true\nmetadata_xmp_orientation = true\nmetadata_icc = true\n",
    );
    assert!(!parsed.metadata_exif);
    assert!(parsed.metadata_xmp);
    assert!(parsed.metadata_xmp_orientation);
    assert!(parsed.metadata_icc);
    assert!(!parsed.metadata_iptc);
}

#[test]
pub(crate) fn default_shortcuts_cover_reset_navigation_and_actions() {
    let config = Config::default();
    let contains = |action, binding: InputBinding| config.get_bindings(action).contains(&binding);
    // Double-click reset rows for every mode.
    assert!(contains(Action::ResetZoom, InputBinding::MouseLeftDouble));
    assert!(contains(
        Action::MangaResetZoom,
        InputBinding::MouseLeftDouble
    ));
    assert!(contains(
        Action::MasonryResetZoom,
        InputBinding::MouseLeftDouble
    ));
    // Home/End navigation and Ctrl+Z/Y file history.
    assert!(contains(
        Action::FirstImage,
        InputBinding::Key(egui::Key::Home)
    ));
    assert!(contains(
        Action::LastImage,
        InputBinding::Key(egui::Key::End)
    ));
    assert!(contains(
        Action::UndoFileAction,
        InputBinding::KeyWithCtrl(egui::Key::Z)
    ));
    assert!(contains(
        Action::RedoFileAction,
        InputBinding::KeyWithCtrl(egui::Key::Y)
    ));
    // Video play/pause row reflects the Space default (priority binding also Space).
    assert!(contains(
        Action::VideoPlayPause,
        InputBinding::Key(egui::Key::Space)
    ));
    // Stash keyboard defaults and marked-file clipboard actions.
    assert!(contains(
        Action::StashNavigateLeft,
        InputBinding::Key(egui::Key::ArrowLeft)
    ));
    assert!(contains(
        Action::StashDeleteFiles,
        InputBinding::KeyWithShift(egui::Key::Delete)
    ));
    assert!(contains(
        Action::StashClearSelection,
        InputBinding::KeyWithModifiers(
            egui::Key::A,
            ShortcutModifier {
                ctrl: true,
                shift: true,
                alt: false,
            },
        )
    ));
    assert!(contains(
        Action::MarkedFileCopy,
        InputBinding::KeyWithCtrl(egui::Key::C)
    ));
    assert!(contains(
        Action::MarkedFilePaste,
        InputBinding::KeyWithCtrl(egui::Key::V)
    ));
}

#[test]
pub(crate) fn legacy_empty_reset_zoom_migrates_to_double_click_default() {
    let legacy = Config::parse_ini("[Shortcuts]\nreset_zoom =\n");
    assert_eq!(
        legacy.get_bindings(Action::ResetZoom),
        vec![InputBinding::MouseLeftDouble]
    );
    // Old custom reset_zoom bindings keep working and still gain the old double-click reset.
    let custom = Config::parse_ini("[Shortcuts]\nreset_zoom = f9\n");
    let custom_bindings = custom.get_bindings(Action::ResetZoom);
    assert!(custom_bindings.contains(&InputBinding::Key(egui::Key::F9)));
    assert!(custom_bindings.contains(&InputBinding::MouseLeftDouble));
    // Once the new reset keys exist, an explicit empty reset_zoom stays unbound.
    let modern =
        Config::parse_ini("[Shortcuts]\nmanga_reset_zoom = mouse_left_double\nreset_zoom =\n");
    assert!(modern.get_bindings(Action::ResetZoom).is_empty());
    // Comments mentioning the new key do not count as a new-format preset.
    let commented = Config::parse_ini("[Shortcuts]\n; manga_reset_zoom\nreset_zoom =\n");
    assert_eq!(
        commented.get_bindings(Action::ResetZoom),
        vec![InputBinding::MouseLeftDouble]
    );
}

#[test]
pub(crate) fn legacy_preset_content_migrates_reset_zoom_and_respects_new_marker() {
    let mut empty = Config::default();
    let (warnings, migrated) = empty.apply_preset_content("[Shortcuts]\nreset_zoom =\n");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(migrated);
    assert_eq!(
        empty.get_bindings(Action::ResetZoom),
        vec![InputBinding::MouseLeftDouble]
    );

    let mut custom = Config::default();
    let (warnings, migrated) = custom.apply_preset_content("[Shortcuts]\nreset_zoom = f9\n");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(migrated);
    let bindings = custom.get_bindings(Action::ResetZoom);
    assert!(bindings.contains(&InputBinding::Key(egui::Key::F9)));
    assert!(bindings.contains(&InputBinding::MouseLeftDouble));

    // Comment text mentioning the marker does not suppress migration.
    let mut commented = Config::default();
    let (warnings, _) =
        commented.apply_preset_content("[Shortcuts]\n; manga_reset_zoom\nreset_zoom =\n");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        commented.get_bindings(Action::ResetZoom),
        vec![InputBinding::MouseLeftDouble]
    );

    // A new-format preset with an explicit empty reset_zoom stays unbound.
    let mut modern = Config::default();
    let (warnings, migrated) = modern
        .apply_preset_content("[Shortcuts]\nmanga_reset_zoom = mouse_left_double\nreset_zoom =\n");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!migrated);
    assert!(modern.get_bindings(Action::ResetZoom).is_empty());
}

/// A preset with either legacy binding shape migrates in one pass: old `toggle_fullscreen`
/// list -> F/F11/F12/Enter; old modifier-wheel pan/zoom rows -> arrow pan + Ctrl+wheel zoom.
#[test]
pub(crate) fn preset_load_runs_fullscreen_and_modifier_wheel_migrations() {
    let content = "[Shortcuts]\ntoggle_fullscreen = mouse_middle, f, f12, enter\nmanga_pan_up = up, ctrl+scroll_up\nmanga_pan_down = down, ctrl+scroll_down\nmanga_zoom_in =\nmanga_zoom_out =\n";
    let mut config = Config::default();
    let (warnings, migrated) = config.apply_preset_content(content);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(migrated);
    assert_eq!(
        config.get_bindings(Action::ToggleFullscreen),
        vec![
            InputBinding::Key(egui::Key::F),
            InputBinding::Key(egui::Key::F11),
            InputBinding::Key(egui::Key::F12),
            InputBinding::Key(egui::Key::Enter),
        ]
    );
    assert_eq!(
        config.get_bindings(Action::MangaPanUp),
        vec![InputBinding::Key(egui::Key::ArrowUp)]
    );
    assert_eq!(
        config.get_bindings(Action::MangaPanDown),
        vec![InputBinding::Key(egui::Key::ArrowDown)]
    );
    assert_eq!(
        config.get_bindings(Action::MangaZoomIn),
        vec![InputBinding::CtrlScrollUp]
    );
    assert_eq!(
        config.get_bindings(Action::MangaZoomOut),
        vec![InputBinding::CtrlScrollDown]
    );
}

#[test]
pub(crate) fn startup_load_migrates_legacy_reset_zoom_and_persists_once() {
    let root = make_temp_test_dir("legacy-reset-zoom");
    let config_dir = root.join("appdata");
    let presets_dir = config_dir.join("presets");
    std::fs::create_dir_all(&presets_dir).unwrap();
    std::fs::write(
        presets_dir.join("user.ini"),
        "; manga_reset_zoom\n[Shortcuts]\nreset_zoom =\n",
    )
    .unwrap();

    let first = Config::load_from_dirs(&config_dir, &presets_dir, None);
    assert_eq!(first.active_preset.as_deref(), Some("user"));
    assert_eq!(
        first.get_bindings(Action::ResetZoom),
        vec![InputBinding::MouseLeftDouble]
    );
    let rewritten = std::fs::read_to_string(presets_dir.join("user.ini")).unwrap();
    assert!(
        rewritten.contains("reset_zoom = mouse_left_double"),
        "{rewritten}"
    );
    assert!(
        rewritten.contains("manga_reset_zoom = mouse_left_double"),
        "{rewritten}"
    );

    // A new-format preset with an explicit empty reset_zoom stays unbound across reloads.
    std::fs::write(
        presets_dir.join("user.ini"),
        "[Shortcuts]\nmanga_reset_zoom = mouse_left_double\nreset_zoom =\n",
    )
    .unwrap();
    let second = Config::load_from_dirs(&config_dir, &presets_dir, None);
    assert!(second.get_bindings(Action::ResetZoom).is_empty());
    let third = Config::load_from_dirs(&config_dir, &presets_dir, None);
    assert!(third.get_bindings(Action::ResetZoom).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
