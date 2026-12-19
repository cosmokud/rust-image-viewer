//! Generic read/write of a setting value against a `Config` (`value_of`, `set_*`).

#![allow(unused_imports)]

use super::*;

use crate::config::{
    optional_binding_to_string, optional_mark_key_to_string, optional_shortcut_modifier_to_string,
    parse_binding_list, parse_bool, parse_optional_binding, parse_optional_mark_key,
    parse_optional_shortcut_modifier, parse_rgb_triplet, Action, Config, CopyPathSeparator,
    FullscreenMode, ImageFilter, MangaVirtualizationBackend, StartupWindowMode, SubtitleFontFamily,
    SubtitleTextEdge, TextureFilter, UiTheme, VideoSeekPolicy, WindowTitlePathMode,
};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

pub(crate) fn value_of(config: &Config, id: usize) -> SettingValue {
    match id {
        0 => SettingValue::Num(config.controls_hide_delay as f64),
        1 => SettingValue::Num(config.bottom_overlay_hide_delay as f64),
        2 => SettingValue::Num(config.cursor_idle_hide_delay as f64),
        3 => SettingValue::Num(config.double_click_grace_period as f64),
        4 => SettingValue::Num(config.resize_border_size as f64),
        5 => SettingValue::Text(rgb_text(config.background_rgb)),
        6 => SettingValue::Text(rgb_text(config.marked_file_border_rgb)),
        7 => SettingValue::Num(config.zoom_animation_speed as f64),
        8 => SettingValue::Num(config.precise_rotation_step_degrees as f64),
        9 => SettingValue::Num(config.zoom_step as f64),
        10 => SettingValue::Num(config.ctrl_scroll_up_pan_speed_px_per_step as f64),
        11 => SettingValue::Num(config.ctrl_scroll_down_pan_speed_px_per_step as f64),
        12 => SettingValue::Num(config.shift_scroll_up_pan_speed_px_per_step as f64),
        13 => SettingValue::Num(config.shift_scroll_down_pan_speed_px_per_step as f64),
        14 => SettingValue::Num(config.max_zoom_percent as f64),
        15 => SettingValue::Num(config.manga_drag_pan_speed as f64),
        16 => SettingValue::Num(config.manga_wheel_impulse_per_step as f64),
        17 => SettingValue::Num(config.manga_wheel_decay_rate as f64),
        18 => SettingValue::Num(config.manga_wheel_max_velocity as f64),
        19 => SettingValue::Num(config.manga_wheel_edge_spring_hz as f64),
        20 => SettingValue::Num(config.manga_inertial_friction as f64),
        21 => SettingValue::Num(config.manga_arrow_scroll_speed as f64),
        22 => SettingValue::Num(config.manga_autoscroll_dead_zone_px as f64),
        23 => SettingValue::Num(config.manga_autoscroll_base_speed_multiplier as f64),
        24 => SettingValue::Num(config.manga_autoscroll_min_speed_multiplier as f64),
        25 => SettingValue::Num(config.manga_autoscroll_max_speed_multiplier as f64),
        26 => SettingValue::Num(config.manga_autoscroll_curve_power as f64),
        27 => SettingValue::Num(config.manga_autoscroll_min_speed_px_per_sec as f64),
        28 => SettingValue::Num(config.manga_autoscroll_max_speed_px_per_sec as f64),
        29 => SettingValue::Num(config.manga_autoscroll_horizontal_speed_multiplier as f64),
        30 => SettingValue::Num(config.manga_autoscroll_vertical_speed_multiplier as f64),
        31 => SettingValue::Num(config.manga_autoscroll_circle_fill_alpha as f64),
        32 => SettingValue::Text(rgb_text(config.manga_autoscroll_arrow_rgb)),
        33 => SettingValue::Num(config.manga_autoscroll_arrow_alpha as f64),
        34 => SettingValue::Text(config.startup_window_mode.as_str().to_string()),
        35 => SettingValue::Bool(config.single_instance),
        36 => SettingValue::Text(config.window_title_show_full_path.as_str().to_string()),
        37 => SettingValue::Bool(config.vsync),
        38 => SettingValue::Text(config.fullscreen_mode.as_str().to_string()),
        39 => SettingValue::Bool(config.fullscreen_reset_fit_on_mode_switch),
        40 => SettingValue::Bool(config.manga_long_strip_reset_fit_on_fullscreen_exit),
        41 => SettingValue::Bool(config.fullscreen_remember_view_state_in_ram),
        42 => SettingValue::Bool(config.fullscreen_native_window_transition),
        43 => SettingValue::Bool(config.maximize_to_borderless_fullscreen),
        44 => SettingValue::Num(config.metadata_cache_max_size_mb as f64),
        45 => SettingValue::Num(config.masonry_metadata_ram_cache_limit_mb as f64),
        130 => SettingValue::Num(config.texture_cache_vram_limit_mb as f64),
        49 => SettingValue::Num(config.masonry_items_per_row_max as f64),
        46 => SettingValue::Bool(config.confirm_delete_to_recycle_bin),
        47 => SettingValue::Bool(config.auto_unmark_after_paste),
        48 => SettingValue::Num(config.masonry_items_per_row as f64),
        50 => SettingValue::Text(config.manga_virtualization_backend.as_str().to_string()),
        51 => SettingValue::Text(if config.video_muted_remember {
            "remember".to_string()
        } else if config.video_muted_by_default {
            "true".to_string()
        } else {
            "false".to_string()
        }),
        52 => {
            if config.video_volume_remember {
                SettingValue::Text("remember".to_string())
            } else {
                SettingValue::Num(config.video_default_volume)
            }
        }
        53 => SettingValue::Bool(config.video_loop),
        54 => SettingValue::Text(config.video_seek_policy.as_str().to_string()),
        55 => SettingValue::Bool(config.video_prefer_hardware_decode),
        56 => SettingValue::Bool(config.video_disable_hardware_decode),
        57 => SettingValue::Bool(config.videos_only_navigation),
        58 => SettingValue::Text(optional_binding_to_string(
            config.video_priority_previous_file_binding.as_ref(),
        )),
        59 => SettingValue::Text(optional_binding_to_string(
            config.video_priority_next_file_binding.as_ref(),
        )),
        60 => SettingValue::Text(optional_binding_to_string(
            config.video_priority_play_pause_binding.as_ref(),
        )),
        61 => SettingValue::Bool(config.show_fps),
        62 => SettingValue::Num(config.show_fps_update_interval_ms as f64),
        63 => SettingValue::Bool(config.show_loading_spinners),
        64 => SettingValue::Bool(config.use_hardware_acceleration),
        65 => SettingValue::Bool(config.enable_d3d12),
        66 => SettingValue::Num(config.max_decode_megapixels as f64),
        67 => SettingValue::Num(config.large_decode_threshold_megapixels as f64),
        68 => SettingValue::Num(config.parallel_large_decodes as f64),
        69 => SettingValue::Bool(config.decode_memory_guard),
        70 => SettingValue::Text(config.downscale_filter.as_str().to_string()),
        71 => SettingValue::Text(config.gif_resize_filter.as_str().to_string()),
        72 => SettingValue::Text(config.texture_filter_static.as_str().to_string()),
        73 => SettingValue::Text(config.texture_filter_animated.as_str().to_string()),
        74 => SettingValue::Text(config.texture_filter_video.as_str().to_string()),
        75 => SettingValue::Bool(config.manga_mipmap_static),
        76 => SettingValue::Bool(config.manga_mipmap_video_thumbnails),
        77 => SettingValue::Num(config.manga_mipmap_min_side as f64),
        78 => SettingValue::Text(config.action_bindings_csv(Action::ToggleFullscreen)),
        79 => SettingValue::Text(config.action_bindings_csv(Action::Exit)),
        80 => SettingValue::Text(config.action_bindings_csv(Action::Pan)),
        81 => SettingValue::Text(config.action_bindings_csv(Action::SelectArea)),
        82 => SettingValue::Text(config.action_bindings_csv(Action::GotoFile)),
        83 => SettingValue::Text(config.action_bindings_csv(Action::FreehandAutoscroll)),
        84 => SettingValue::Text(optional_mark_key_to_string(config.mark_file.as_ref())),
        85 => SettingValue::Text(optional_shortcut_modifier_to_string(
            config.toggle_mark_file.as_ref(),
        )),
        86 => SettingValue::Text(config.action_bindings_csv(Action::NextImage)),
        87 => SettingValue::Text(config.action_bindings_csv(Action::PreviousImage)),
        88 => SettingValue::Text(config.action_bindings_csv(Action::RotateClockwise)),
        89 => SettingValue::Text(config.action_bindings_csv(Action::RotateCounterClockwise)),
        90 => SettingValue::Text(config.action_bindings_csv(Action::PreciseRotationClockwise)),
        91 => {
            SettingValue::Text(config.action_bindings_csv(Action::PreciseRotationCounterClockwise))
        }
        92 => SettingValue::Text(config.action_bindings_csv(Action::FlipVertically)),
        93 => SettingValue::Text(config.action_bindings_csv(Action::FlipHorizontally)),
        94 => SettingValue::Text(config.action_bindings_csv(Action::ZoomIn)),
        95 => SettingValue::Text(config.action_bindings_csv(Action::ZoomOut)),
        96 => SettingValue::Text(config.action_bindings_csv(Action::MangaPan)),
        97 => SettingValue::Text(config.action_bindings_csv(Action::MangaGotoFile)),
        98 => SettingValue::Text(config.action_bindings_csv(Action::MangaFreehandAutoscroll)),
        99 => SettingValue::Text(optional_mark_key_to_string(config.manga_mark_file.as_ref())),
        100 => SettingValue::Text(optional_shortcut_modifier_to_string(
            config.manga_toggle_mark_file.as_ref(),
        )),
        101 => SettingValue::Text(config.action_bindings_csv(Action::MangaPanUp)),
        102 => SettingValue::Text(config.action_bindings_csv(Action::MangaPanDown)),
        103 => SettingValue::Text(config.action_bindings_csv(Action::MangaNextImageFit)),
        104 => SettingValue::Text(config.action_bindings_csv(Action::MangaPreviousImageFit)),
        105 => SettingValue::Text(config.action_bindings_csv(Action::MangaNextImage)),
        106 => SettingValue::Text(config.action_bindings_csv(Action::MangaPreviousImage)),
        107 => SettingValue::Text(config.action_bindings_csv(Action::MangaScrollUp)),
        108 => SettingValue::Text(config.action_bindings_csv(Action::MangaScrollDown)),
        109 => SettingValue::Text(config.action_bindings_csv(Action::MangaZoomIn)),
        110 => SettingValue::Text(config.action_bindings_csv(Action::MangaZoomOut)),
        111 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPan)),
        112 => SettingValue::Text(config.action_bindings_csv(Action::MasonryGotoFile)),
        113 => SettingValue::Text(config.action_bindings_csv(Action::MasonryFreehandAutoscroll)),
        114 => SettingValue::Text(optional_mark_key_to_string(
            config.masonry_mark_file.as_ref(),
        )),
        115 => SettingValue::Text(optional_shortcut_modifier_to_string(
            config.masonry_toggle_mark_file.as_ref(),
        )),
        116 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPanUp)),
        117 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPanDown)),
        118 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPanUp2)),
        119 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPanDown2)),
        120 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPanUp3)),
        121 => SettingValue::Text(config.action_bindings_csv(Action::MasonryPanDown3)),
        122 => SettingValue::Text(config.action_bindings_csv(Action::MasonryScrollUp)),
        123 => SettingValue::Text(config.action_bindings_csv(Action::MasonryScrollDown)),
        124 => SettingValue::Text(config.action_bindings_csv(Action::MasonryZoomIn)),
        125 => SettingValue::Text(config.action_bindings_csv(Action::MasonryZoomOut)),
        126 => SettingValue::Text(config.action_bindings_csv(Action::VideoPlayPause)),
        127 => SettingValue::Text(config.action_bindings_csv(Action::VideoMute)),
        128 => SettingValue::Bool(config.video_alpha_opaque_fallback),
        129 => SettingValue::Bool(config.floating_mode_remember_position),
        131 => SettingValue::Bool(config.check_for_updates),
        132 => SettingValue::Text(config.theme.as_str().to_string()),
        133 => SettingValue::Num(config.update_check_interval_hours as f64),
        134 => SettingValue::Text(config.copy_path_separator.as_str().to_string()),
        135 => SettingValue::Text(config.action_bindings_csv(Action::ResetZoom)),
        136 => SettingValue::Text(config.subtitle_font_family.as_str().to_string()),
        137 => SettingValue::Num(config.subtitle_font_size_percent as f64),
        138 => SettingValue::Text(rgb_text(config.subtitle_text_color)),
        139 => SettingValue::Num(config.subtitle_text_opacity as f64),
        140 => SettingValue::Bool(config.subtitle_bold),
        141 => SettingValue::Bool(config.subtitle_italic),
        142 => SettingValue::Bool(config.subtitle_underline),
        143 => SettingValue::Text(config.subtitle_text_edge.as_str().to_string()),
        144 => SettingValue::Text(rgb_text(config.subtitle_bg_color)),
        145 => SettingValue::Num(config.subtitle_bg_opacity as f64),
        146 => SettingValue::Num(config.subtitle_bottom_margin_percent as f64),
        147 => SettingValue::Bool(config.subtitle_exact_ass),
        148 => SettingValue::Bool(config.metadata_exif),
        149 => SettingValue::Bool(config.metadata_iptc),
        150 => SettingValue::Bool(config.metadata_xmp),
        151 => SettingValue::Bool(config.metadata_xmp_orientation),
        152 => SettingValue::Bool(config.metadata_xmp_adjustments),
        153 => SettingValue::Bool(config.metadata_c2pa),
        154 => SettingValue::Bool(config.metadata_icc),
        155 => SettingValue::Bool(config.metadata_makernotes),
        156 => SettingValue::Num(config.anim_hover_delay_ms as f64),
        157 => SettingValue::Num(config.solo_navigation_loading_delay_ms as f64),
        158 => SettingValue::Num(config.solo_navigation_loading_overlay_opacity as f64),
        _ => SettingValue::Num(0.0),
    }
}

pub(crate) fn set_bool(config: &mut Config, id: usize, value: bool) {
    match id {
        35 => config.single_instance = value,
        37 => config.vsync = value,
        39 => config.fullscreen_reset_fit_on_mode_switch = value,
        40 => config.manga_long_strip_reset_fit_on_fullscreen_exit = value,
        41 => config.fullscreen_remember_view_state_in_ram = value,
        42 => config.fullscreen_native_window_transition = value,
        43 => config.maximize_to_borderless_fullscreen = value,
        46 => config.confirm_delete_to_recycle_bin = value,
        47 => config.auto_unmark_after_paste = value,
        53 => config.video_loop = value,
        55 => config.video_prefer_hardware_decode = value,
        56 => config.video_disable_hardware_decode = value,
        57 => config.videos_only_navigation = value,
        61 => config.show_fps = value,
        63 => config.show_loading_spinners = value,
        64 => config.use_hardware_acceleration = value,
        65 => config.enable_d3d12 = value,
        75 => config.manga_mipmap_static = value,
        76 => config.manga_mipmap_video_thumbnails = value,
        128 => config.video_alpha_opaque_fallback = value,
        69 => config.decode_memory_guard = value,
        129 => config.floating_mode_remember_position = value,
        140 => config.subtitle_bold = value,
        147 => config.subtitle_exact_ass = value,
        141 => config.subtitle_italic = value,
        142 => config.subtitle_underline = value,
        131 => config.check_for_updates = value,
        148 => config.metadata_exif = value,
        149 => config.metadata_iptc = value,
        150 => config.metadata_xmp = value,
        151 => config.metadata_xmp_orientation = value,
        152 => config.metadata_xmp_adjustments = value,
        153 => config.metadata_c2pa = value,
        154 => config.metadata_icc = value,
        155 => config.metadata_makernotes = value,
        _ => {}
    }
}

pub(crate) fn set_num_field(config: &mut Config, id: usize, value: f64) {
    match id {
        0 => config.controls_hide_delay = value as f32,
        1 => config.bottom_overlay_hide_delay = value as f32,
        2 => config.cursor_idle_hide_delay = value as f32,
        3 => config.double_click_grace_period = value as f64,
        4 => config.resize_border_size = value as f32,
        7 => config.zoom_animation_speed = value as f32,
        8 => config.precise_rotation_step_degrees = value as f32,
        9 => config.zoom_step = value as f32,
        10 => config.ctrl_scroll_up_pan_speed_px_per_step = value as f32,
        11 => config.ctrl_scroll_down_pan_speed_px_per_step = value as f32,
        12 => config.shift_scroll_up_pan_speed_px_per_step = value as f32,
        13 => config.shift_scroll_down_pan_speed_px_per_step = value as f32,
        14 => config.max_zoom_percent = value as f32,
        15 => config.manga_drag_pan_speed = value as f32,
        16 => config.manga_wheel_impulse_per_step = value as f32,
        17 => config.manga_wheel_decay_rate = value as f32,
        18 => config.manga_wheel_max_velocity = value as f32,
        19 => config.manga_wheel_edge_spring_hz = value as f32,
        20 => config.manga_inertial_friction = value as f32,
        21 => config.manga_arrow_scroll_speed = value as f32,
        22 => config.manga_autoscroll_dead_zone_px = value as f32,
        23 => config.manga_autoscroll_base_speed_multiplier = value as f32,
        24 => config.manga_autoscroll_min_speed_multiplier = value as f32,
        25 => config.manga_autoscroll_max_speed_multiplier = value as f32,
        26 => config.manga_autoscroll_curve_power = value as f32,
        27 => config.manga_autoscroll_min_speed_px_per_sec = value as f32,
        28 => config.manga_autoscroll_max_speed_px_per_sec = value as f32,
        29 => config.manga_autoscroll_horizontal_speed_multiplier = value as f32,
        30 => config.manga_autoscroll_vertical_speed_multiplier = value as f32,
        31 => config.manga_autoscroll_circle_fill_alpha = value as u8,
        33 => config.manga_autoscroll_arrow_alpha = value as u8,
        44 => config.metadata_cache_max_size_mb = value as u64,
        45 => config.masonry_metadata_ram_cache_limit_mb = value as u64,
        130 => config.texture_cache_vram_limit_mb = value.max(32.0) as u64,
        133 => config.update_check_interval_hours = value.max(1.0) as u64,
        49 => config.masonry_items_per_row_max = value as usize,
        48 => config.masonry_items_per_row = value as usize,
        62 => config.show_fps_update_interval_ms = value as u64,
        66 => config.max_decode_megapixels = value.max(1.0) as u64,
        67 => config.large_decode_threshold_megapixels = value.max(1.0) as u32,
        68 => config.parallel_large_decodes = value as u8,
        77 => config.manga_mipmap_min_side = value as u32,
        137 => config.subtitle_font_size_percent = value as u16,
        139 => config.subtitle_text_opacity = value as u8,
        145 => config.subtitle_bg_opacity = value as u8,
        146 => config.subtitle_bottom_margin_percent = value as u8,
        156 => config.anim_hover_delay_ms = value.max(0.0) as u32,
        157 => config.solo_navigation_loading_delay_ms = value.max(0.0) as u32,
        158 => config.solo_navigation_loading_overlay_opacity = value.clamp(0.0, 100.0) as u8,
        _ => {}
    }
}

pub(crate) fn set_text(config: &mut Config, setting: &Setting, text: &str) -> Result<(), String> {
    if let SettingKind::BindingList = setting.kind {
        let action = setting
            .action
            .ok_or_else(|| format!("`{}` has no action", setting.key))?;
        let mut bindings = Vec::new();
        for token in text.split(',') {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            let binding = crate::config::parse_input_binding(trimmed)
                .ok_or_else(|| format!("unknown binding `{trimmed}`"))?;
            if !bindings.contains(&binding) {
                bindings.push(binding);
            }
        }
        config.replace_action_bindings(action, &bindings);
        return Ok(());
    }
    match setting.id {
        5 => config.background_rgb = parse_rgb(text)?,
        6 => config.marked_file_border_rgb = parse_rgb(text)?,
        32 => config.manga_autoscroll_arrow_rgb = parse_rgb(text)?,
        34 => config.startup_window_mode = parse_or_err(text, StartupWindowMode::from_str(text))?,
        36 => {
            config.window_title_show_full_path =
                parse_or_err(text, WindowTitlePathMode::from_str(text))?
        }
        38 => config.fullscreen_mode = parse_or_err(text, FullscreenMode::from_str(text))?,
        50 => {
            config.manga_virtualization_backend =
                parse_or_err(text, MangaVirtualizationBackend::from_str(text))?
        }
        51 => set_video_muted(config, text)?,
        52 => set_video_volume(config, text)?,
        54 => config.video_seek_policy = parse_or_err(text, VideoSeekPolicy::from_str(text))?,
        58 => {
            config.video_priority_previous_file_binding =
                parse_or_err(text, parse_optional_binding(text))?
        }
        59 => {
            config.video_priority_next_file_binding =
                parse_or_err(text, parse_optional_binding(text))?
        }
        60 => {
            config.video_priority_play_pause_binding =
                parse_or_err(text, parse_optional_binding(text))?
        }
        70 => config.downscale_filter = parse_or_err(text, ImageFilter::from_str(text))?,
        71 => config.gif_resize_filter = parse_or_err(text, ImageFilter::from_str(text))?,
        72 => config.texture_filter_static = parse_or_err(text, TextureFilter::from_str(text))?,
        73 => config.texture_filter_animated = parse_or_err(text, TextureFilter::from_str(text))?,
        74 => config.texture_filter_video = parse_or_err(text, TextureFilter::from_str(text))?,
        84 => config.mark_file = parse_or_err(text, parse_optional_mark_key(text))?,
        85 => config.toggle_mark_file = parse_or_err(text, parse_optional_shortcut_modifier(text))?,
        99 => config.manga_mark_file = parse_or_err(text, parse_optional_mark_key(text))?,
        100 => {
            config.manga_toggle_mark_file =
                parse_or_err(text, parse_optional_shortcut_modifier(text))?
        }
        114 => config.masonry_mark_file = parse_or_err(text, parse_optional_mark_key(text))?,
        115 => {
            config.masonry_toggle_mark_file =
                parse_or_err(text, parse_optional_shortcut_modifier(text))?
        }
        132 => config.theme = parse_or_err(text, UiTheme::from_str(text))?,
        134 => config.copy_path_separator = parse_or_err(text, CopyPathSeparator::from_str(text))?,
        136 => {
            config.subtitle_font_family = parse_or_err(text, SubtitleFontFamily::from_str(text))?
        }
        138 => config.subtitle_text_color = parse_rgb(text)?,
        143 => config.subtitle_text_edge = parse_or_err(text, SubtitleTextEdge::from_str(text))?,
        144 => config.subtitle_bg_color = parse_rgb(text)?,
        _ => return Err(format!("`{}` has no text form", setting.key)),
    }
    Ok(())
}
