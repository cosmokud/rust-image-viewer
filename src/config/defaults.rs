//! Hardcoded `Config` defaults, default bindings (`set_defaults`), and legacy binding migrations.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

impl Config {
    /// Non-binding defaults; `Default` adds `set_defaults()`, `parse_ini` fills missing actions.
    pub(crate) fn default_without_bindings() -> Self {
        Self {
            action_bindings: HashMap::new(),
            controls_hide_delay: 0.5,
            bottom_overlay_hide_delay: 0.5,
            cursor_idle_hide_delay: 3.0,
            double_click_grace_period: 0.50,
            show_fps: false,
            show_fps_update_interval_ms: 500,
            resize_border_size: 6.0,
            theme: UiTheme::System,
            background_rgb: [0, 0, 0],
            marked_file_border_rgb: [94, 214, 255],
            fullscreen_mode: FullscreenMode::Borderless,
            fullscreen_reset_fit_on_mode_switch: true,
            manga_long_strip_reset_fit_on_fullscreen_exit: true,
            fullscreen_remember_view_state_in_ram: true,
            fullscreen_native_window_transition: true,
            maximize_to_borderless_fullscreen: true,
            floating_mode_remember_position: true,
            confirm_delete_to_recycle_bin: true,
            auto_unmark_after_paste: true,
            mark_file: Some(ShortcutKey::main(egui::Key::Space)),
            toggle_mark_file: Some(ShortcutModifier::CTRL),
            manga_mark_file: Some(ShortcutKey::main(egui::Key::Space)),
            manga_toggle_mark_file: Some(ShortcutModifier::CTRL),
            masonry_mark_file: Some(ShortcutKey::main(egui::Key::Space)),
            masonry_toggle_mark_file: Some(ShortcutModifier::CTRL),
            zoom_animation_speed: 20.0,
            precise_rotation_step_degrees: 2.0,
            zoom_step: 1.02,
            max_zoom_percent: 1000.0,
            ctrl_scroll_up_pan_speed_px_per_step: 20.0,
            ctrl_scroll_down_pan_speed_px_per_step: 20.0,
            shift_scroll_up_pan_speed_px_per_step: 20.0,
            shift_scroll_down_pan_speed_px_per_step: 20.0,
            scroll_vertical_power: 1.0,
            scroll_horizontal_power: 1.0,
            scroll_vertical_max_steps_per_event: 6.0,
            scroll_horizontal_max_steps_per_event: 6.0,
            scroll_vertical_points_per_tick: 50.0,
            scroll_horizontal_points_per_tick: 50.0,
            invert_vertical_scroll: false,
            invert_horizontal_scroll: false,
            manga_drag_pan_speed: 1.0,
            manga_wheel_impulse_per_step: 2400.0,
            manga_wheel_decay_rate: 11.0,
            manga_wheel_max_velocity: 9000.0,
            manga_wheel_edge_spring_hz: 4.5,
            manga_inertial_friction: 0.33,
            manga_arrow_scroll_speed: 140.0,
            masonry_items_per_row: 5,
            masonry_items_per_row_max: 10,
            manga_virtualization_backend: MangaVirtualizationBackend::RTree,
            manga_autoscroll_dead_zone_px: 14.0,
            manga_autoscroll_base_speed_multiplier: 5.0,
            manga_autoscroll_min_speed_multiplier: 0.6,
            manga_autoscroll_max_speed_multiplier: 14.0,
            manga_autoscroll_curve_power: 2.0,
            manga_autoscroll_min_speed_px_per_sec: 80.0,
            manga_autoscroll_max_speed_px_per_sec: 14000.0,
            manga_autoscroll_horizontal_speed_multiplier: 1.0,
            manga_autoscroll_vertical_speed_multiplier: 1.0,
            manga_autoscroll_circle_fill_alpha: 50,
            manga_autoscroll_arrow_rgb: [140, 190, 255],
            manga_autoscroll_arrow_alpha: 50,
            video_muted_by_default: true,
            video_muted_remember: true,
            video_default_volume: 0.0,
            video_volume_remember: true,
            state_muted: true,
            state_volume: 0.0,
            state_show_breadcrumb_bar: true,
            state_last_update_check_unix: None,
            video_loop: true,
            video_seek_policy: VideoSeekPolicy::Adaptive,
            video_prefer_hardware_decode: true,
            video_disable_hardware_decode: false,
            videos_only_navigation: true,
            video_priority_previous_file_binding: Some(InputBinding::Key(egui::Key::PageUp)),
            video_priority_next_file_binding: Some(InputBinding::Key(egui::Key::PageDown)),
            video_priority_play_pause_binding: Some(InputBinding::Key(egui::Key::Space)),
            subtitle_font_family: SubtitleFontFamily::Default,
            subtitle_font_size_percent: 100,
            subtitle_text_color: [255, 255, 255],
            subtitle_text_opacity: 100,
            subtitle_bold: false,
            subtitle_italic: false,
            subtitle_underline: false,
            subtitle_text_edge: SubtitleTextEdge::None,
            subtitle_bg_color: [0, 0, 0],
            subtitle_bg_opacity: 71,
            subtitle_bottom_margin_percent: 3,
            subtitle_exact_ass: true,
            startup_window_mode: StartupWindowMode::Floating,
            single_instance: true,
            check_for_updates: true,
            update_check_interval_hours: 6,
            window_title_show_full_path: WindowTitlePathMode::Auto,
            copy_path_separator: CopyPathSeparator::ForwardSlash,
            vsync: true,
            use_hardware_acceleration: true,
            enable_d3d12: true,
            metadata_cache_max_size_mb: 1024,
            masonry_metadata_ram_cache_limit_mb: 2048,
            texture_cache_vram_limit_mb: 1024,
            max_decode_megapixels: 256,
            large_decode_threshold_megapixels: 16,
            parallel_large_decodes: 1,
            decode_memory_guard: true,
            downscale_filter: ImageFilter::Lanczos3,
            gif_resize_filter: ImageFilter::Triangle,
            texture_filter_static: TextureFilter::Linear,
            texture_filter_animated: TextureFilter::Linear,
            texture_filter_video: TextureFilter::Linear,
            manga_mipmap_static: true,
            manga_mipmap_video_thumbnails: true,
            manga_mipmap_min_side: 128,
            manga_play_button_opacity: 33,
            show_loading_spinners: true,
            solo_navigation_loading_delay_ms: 500,
            solo_navigation_loading_overlay_opacity: 33,
            anim_hover_delay_ms: 0,
            metadata_exif: true,
            metadata_iptc: false,
            metadata_xmp: false,
            metadata_xmp_orientation: false,
            metadata_xmp_adjustments: false,
            metadata_c2pa: false,
            metadata_icc: false,
            metadata_makernotes: false,
            video_alpha_opaque_fallback: true,
            active_preset: None,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut config = Self::default_without_bindings();
        config.set_defaults();
        config
    }
}

impl Config {
    /// Adds the shipped default bindings without clearing existing ones.
    pub(crate) fn set_defaults(&mut self) {
        // General shortcuts
        self.add_binding(InputBinding::Key(egui::Key::F), Action::ToggleFullscreen);
        self.add_binding(InputBinding::Key(egui::Key::F11), Action::ToggleFullscreen);
        self.add_binding(InputBinding::Key(egui::Key::F12), Action::ToggleFullscreen);
        self.add_binding(
            InputBinding::Key(egui::Key::Enter),
            Action::ToggleFullscreen,
        );
        self.add_binding(InputBinding::KeyWithCtrl(egui::Key::W), Action::Exit);
        self.add_binding(InputBinding::Key(egui::Key::Escape), Action::Exit);
        self.add_binding(InputBinding::Key(egui::Key::Home), Action::FirstImage);
        self.add_binding(InputBinding::Key(egui::Key::End), Action::LastImage);
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::Z),
            Action::UndoFileAction,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::Y),
            Action::RedoFileAction,
        );

        // Floating + fullscreen shortcuts
        self.add_binding(InputBinding::MouseLeft, Action::Pan);
        self.add_binding(InputBinding::CtrlScrollUp, Action::PanUp);
        self.add_binding(InputBinding::CtrlScrollDown, Action::PanDown);
        self.add_binding(InputBinding::ShiftScrollDown, Action::PanLeft);
        self.add_binding(InputBinding::ShiftScrollUp, Action::PanRight);
        self.add_binding(InputBinding::MouseRight, Action::SelectArea);
        self.add_binding(InputBinding::MouseRight, Action::GotoFile);
        self.add_binding(InputBinding::MouseMiddle, Action::FreehandAutoscroll);

        self.add_binding(InputBinding::Key(egui::Key::ArrowRight), Action::NextImage);
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowLeft),
            Action::PreviousImage,
        );
        self.add_binding(InputBinding::Key(egui::Key::PageDown), Action::NextImage);
        self.add_binding(InputBinding::Key(egui::Key::PageUp), Action::PreviousImage);
        self.add_binding(InputBinding::Mouse5, Action::NextImage);
        self.add_binding(InputBinding::Mouse4, Action::PreviousImage);

        // Rotation
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowUp),
            Action::RotateClockwise,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowDown),
            Action::RotateCounterClockwise,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::ArrowUp),
            Action::PreciseRotationClockwise,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::ArrowDown),
            Action::PreciseRotationCounterClockwise,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::ArrowLeft),
            Action::FlipVertically,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::ArrowRight),
            Action::FlipHorizontally,
        );

        // Zoom
        self.add_binding(InputBinding::ScrollUp, Action::ZoomIn);
        self.add_binding(InputBinding::ScrollDown, Action::ZoomOut);
        self.add_binding(InputBinding::MouseLeftDouble, Action::ResetZoom);

        // Video controls
        self.add_binding(InputBinding::Key(egui::Key::Space), Action::VideoPlayPause);
        self.add_binding(InputBinding::Key(egui::Key::M), Action::VideoMute);

        // Long strip shortcuts
        self.add_binding(InputBinding::MouseLeft, Action::MangaPan);
        self.add_binding(InputBinding::ShiftScrollDown, Action::MangaPanLeft);
        self.add_binding(InputBinding::ShiftScrollUp, Action::MangaPanRight);
        self.add_binding(InputBinding::MouseRight, Action::MangaGotoFile);
        self.add_binding(InputBinding::MouseMiddle, Action::MangaFreehandAutoscroll);
        self.add_binding(InputBinding::Key(egui::Key::ArrowUp), Action::MangaPanUp);
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowDown),
            Action::MangaPanDown,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowRight),
            Action::MangaNextImageFit,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowLeft),
            Action::MangaPreviousImageFit,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::PageDown),
            Action::MangaNextImage,
        );
        self.add_binding(InputBinding::Mouse5, Action::MangaNextImage);
        self.add_binding(
            InputBinding::Key(egui::Key::PageUp),
            Action::MangaPreviousImage,
        );
        self.add_binding(InputBinding::Mouse4, Action::MangaPreviousImage);
        self.add_binding(InputBinding::ScrollUp, Action::MangaScrollUp);
        self.add_binding(InputBinding::ScrollDown, Action::MangaScrollDown);
        self.add_binding(InputBinding::CtrlScrollUp, Action::MangaZoomIn);
        self.add_binding(InputBinding::CtrlScrollDown, Action::MangaZoomOut);
        self.add_binding(InputBinding::MouseLeftDouble, Action::MangaResetZoom);

        // Masonry shortcuts
        self.add_binding(InputBinding::MouseLeft, Action::MasonryPan);
        self.add_binding(InputBinding::ShiftScrollDown, Action::MasonryPanLeft);
        self.add_binding(InputBinding::ShiftScrollUp, Action::MasonryPanRight);
        self.add_binding(InputBinding::MouseRight, Action::MasonryGotoFile);
        self.add_binding(InputBinding::MouseMiddle, Action::MasonryFreehandAutoscroll);
        self.add_binding(InputBinding::Key(egui::Key::ArrowUp), Action::MasonryPanUp);
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowDown),
            Action::MasonryPanDown,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowLeft),
            Action::MasonryPanUp2,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowRight),
            Action::MasonryPanDown2,
        );
        self.add_binding(InputBinding::Key(egui::Key::PageUp), Action::MasonryPanUp3);
        self.add_binding(InputBinding::Mouse4, Action::MasonryPanUp3);
        self.add_binding(
            InputBinding::Key(egui::Key::PageDown),
            Action::MasonryPanDown3,
        );
        self.add_binding(InputBinding::Mouse5, Action::MasonryPanDown3);
        self.add_binding(InputBinding::ScrollUp, Action::MasonryScrollUp);
        self.add_binding(InputBinding::ScrollDown, Action::MasonryScrollDown);
        self.add_binding(InputBinding::CtrlScrollUp, Action::MasonryZoomIn);
        self.add_binding(InputBinding::CtrlScrollDown, Action::MasonryZoomOut);
        self.add_binding(InputBinding::MouseLeftDouble, Action::MasonryResetZoom);

        // Stash window keyboard actions (navigation, selection, clipboard)
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowLeft),
            Action::StashNavigateLeft,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowRight),
            Action::StashNavigateRight,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowUp),
            Action::StashNavigateUp,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::ArrowDown),
            Action::StashNavigateDown,
        );
        self.add_binding(InputBinding::Key(egui::Key::PageUp), Action::StashPageUp);
        self.add_binding(
            InputBinding::Key(egui::Key::PageDown),
            Action::StashPageDown,
        );
        self.add_binding(InputBinding::Key(egui::Key::Home), Action::StashFirst);
        self.add_binding(InputBinding::Key(egui::Key::End), Action::StashLast);
        self.add_binding(InputBinding::Key(egui::Key::Enter), Action::StashOpen);
        self.add_binding(InputBinding::Key(egui::Key::Delete), Action::StashRemove);
        self.add_binding(
            InputBinding::KeyWithShift(egui::Key::Delete),
            Action::StashDeleteFiles,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::A),
            Action::StashSelectAll,
        );
        self.add_binding(
            InputBinding::KeyWithModifiers(
                egui::Key::A,
                ShortcutModifier {
                    ctrl: true,
                    shift: true,
                    alt: false,
                },
            ),
            Action::StashClearSelection,
        );
        self.add_binding(InputBinding::KeyWithCtrl(egui::Key::C), Action::StashCopy);
        self.add_binding(InputBinding::KeyWithCtrl(egui::Key::X), Action::StashCut);

        // Marked-file keyboard actions in the viewer
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::C),
            Action::MarkedFileCopy,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::X),
            Action::MarkedFileCut,
        );
        self.add_binding(
            InputBinding::KeyWithCtrl(egui::Key::V),
            Action::MarkedFilePaste,
        );
        self.add_binding(
            InputBinding::Key(egui::Key::Delete),
            Action::MarkedFileDelete,
        );
    }

    /// Pre-reset-row presets shipped empty `reset_zoom` with double-click still resetting;
    /// runs only without `manga_reset_zoom`/`masonry_reset_zoom`, appending `MouseLeftDouble` once.
    pub(crate) fn migrate_legacy_reset_zoom_default(&mut self) {
        let mut bindings = self.get_bindings(Action::ResetZoom);
        if !bindings.contains(&InputBinding::MouseLeftDouble) {
            bindings.push(InputBinding::MouseLeftDouble);
        }
        self.replace_action_bindings(Action::ResetZoom, &bindings);
    }

    pub(crate) fn add_binding(&mut self, input: InputBinding, action: Action) {
        let bindings = self.action_bindings.entry(action).or_default();
        if !bindings.contains(&input) {
            bindings.push(input);
        }
    }

    /// Replaces the action's binding list, dropping duplicates in first-seen order.
    pub(crate) fn replace_action_bindings(&mut self, action: Action, bindings: &[InputBinding]) {
        let mut unique_bindings = Vec::with_capacity(bindings.len());
        for binding in bindings {
            if !unique_bindings.contains(binding) {
                unique_bindings.push(binding.clone());
            }
        }

        self.action_bindings.insert(action, unique_bindings);
    }

    /// Rewrites the two legacy shipped `toggle_fullscreen` defaults (MouseMiddle+F/F12/Enter,
    /// MouseRight+F/F11/F12/Enter) to F/F11/F12/Enter; customized lists are untouched.
    pub(crate) fn migrate_legacy_toggle_fullscreen_binding(&mut self) {
        let Some(existing_bindings) = self.action_bindings.get(&Action::ToggleFullscreen).cloned()
        else {
            return;
        };

        let legacy_bindings = [
            InputBinding::MouseMiddle,
            InputBinding::Key(egui::Key::F),
            InputBinding::Key(egui::Key::F12),
            InputBinding::Key(egui::Key::Enter),
        ];

        if existing_bindings.len() != legacy_bindings.len()
            || legacy_bindings
                .iter()
                .any(|binding| !existing_bindings.contains(binding))
        {
            let previous_default_bindings = [
                InputBinding::MouseRight,
                InputBinding::Key(egui::Key::F),
                InputBinding::Key(egui::Key::F11),
                InputBinding::Key(egui::Key::F12),
                InputBinding::Key(egui::Key::Enter),
            ];

            if existing_bindings.len() != previous_default_bindings.len()
                || previous_default_bindings
                    .iter()
                    .any(|binding| !existing_bindings.contains(binding))
            {
                return;
            }
        }

        let replacement_bindings = [
            InputBinding::Key(egui::Key::F),
            InputBinding::Key(egui::Key::F11),
            InputBinding::Key(egui::Key::F12),
            InputBinding::Key(egui::Key::Enter),
        ];

        self.replace_action_bindings(Action::ToggleFullscreen, &replacement_bindings);
    }

    /// Order-insensitive set equality with `expected`; an absent action matches only `[]`.
    pub(crate) fn action_bindings_match_exact(
        &self,
        action: Action,
        expected: &[InputBinding],
    ) -> bool {
        let Some(actual_bindings) = self.action_bindings.get(&action) else {
            return expected.is_empty();
        };

        if actual_bindings.len() != expected.len() {
            return false;
        }

        expected
            .iter()
            .all(|binding| actual_bindings.contains(binding))
    }

    /// Rewrites the old modifier-wheel defaults (pan rows carried arrow+Ctrl+wheel, zoom rows
    /// were empty) per mode only when all four rows match; result splits arrow pan from Ctrl+wheel zoom.
    pub(crate) fn migrate_legacy_modifier_wheel_defaults(&mut self) {
        let is_legacy_manga_defaults = self.action_bindings_match_exact(
            Action::MangaPanUp,
            &[
                InputBinding::Key(egui::Key::ArrowUp),
                InputBinding::CtrlScrollUp,
            ],
        ) && self.action_bindings_match_exact(
            Action::MangaPanDown,
            &[
                InputBinding::Key(egui::Key::ArrowDown),
                InputBinding::CtrlScrollDown,
            ],
        ) && self
            .action_bindings_match_exact(Action::MangaZoomIn, &[])
            && self.action_bindings_match_exact(Action::MangaZoomOut, &[]);

        let is_legacy_masonry_defaults = self.action_bindings_match_exact(
            Action::MasonryPanUp,
            &[
                InputBinding::Key(egui::Key::ArrowUp),
                InputBinding::CtrlScrollUp,
            ],
        ) && self.action_bindings_match_exact(
            Action::MasonryPanDown,
            &[
                InputBinding::Key(egui::Key::ArrowDown),
                InputBinding::CtrlScrollDown,
            ],
        ) && self
            .action_bindings_match_exact(Action::MasonryZoomIn, &[])
            && self.action_bindings_match_exact(Action::MasonryZoomOut, &[]);

        if is_legacy_manga_defaults {
            self.replace_action_bindings(
                Action::MangaPanUp,
                &[InputBinding::Key(egui::Key::ArrowUp)],
            );
            self.replace_action_bindings(
                Action::MangaPanDown,
                &[InputBinding::Key(egui::Key::ArrowDown)],
            );
            self.replace_action_bindings(Action::MangaZoomIn, &[InputBinding::CtrlScrollUp]);
            self.replace_action_bindings(Action::MangaZoomOut, &[InputBinding::CtrlScrollDown]);
        }

        if is_legacy_masonry_defaults {
            self.replace_action_bindings(
                Action::MasonryPanUp,
                &[InputBinding::Key(egui::Key::ArrowUp)],
            );
            self.replace_action_bindings(
                Action::MasonryPanDown,
                &[InputBinding::Key(egui::Key::ArrowDown)],
            );
            self.replace_action_bindings(Action::MasonryZoomIn, &[InputBinding::CtrlScrollUp]);
            self.replace_action_bindings(Action::MasonryZoomOut, &[InputBinding::CtrlScrollDown]);
        }
    }

    /// Splits a legacy single-list pan row into the drag row plus per-direction rows:
    /// wheels move to their direction (`Ctrl+scroll_up`->`PanUp`, `Shift+scroll_down`->`PanLeft`)
    /// and leave drag; single mouse buttons stay on drag; other legacy bindings (keys,
    /// multi-click) join every still-default direction row and stay on drag. Customized
    /// direction rows (order-sensitive Vec compare) are skipped: the new keys win.
    pub(crate) fn migrate_legacy_pan_bindings(&mut self) {
        fn is_wheel(binding: &InputBinding) -> bool {
            matches!(
                binding,
                InputBinding::ScrollUp
                    | InputBinding::ScrollDown
                    | InputBinding::CtrlScrollUp
                    | InputBinding::CtrlScrollDown
                    | InputBinding::ShiftScrollUp
                    | InputBinding::ShiftScrollDown
            )
        }
        let defaults = Config::default();
        let groups: [(Action, [Action; 4], [InputBinding; 4]); 3] = [
            (
                Action::Pan,
                [
                    Action::PanUp,
                    Action::PanDown,
                    Action::PanLeft,
                    Action::PanRight,
                ],
                [
                    InputBinding::CtrlScrollUp,
                    InputBinding::CtrlScrollDown,
                    InputBinding::ShiftScrollDown,
                    InputBinding::ShiftScrollUp,
                ],
            ),
            (
                Action::MangaPan,
                [
                    Action::MangaPanUp,
                    Action::MangaPanDown,
                    Action::MangaPanLeft,
                    Action::MangaPanRight,
                ],
                [
                    InputBinding::CtrlScrollUp,
                    InputBinding::CtrlScrollDown,
                    InputBinding::ShiftScrollDown,
                    InputBinding::ShiftScrollUp,
                ],
            ),
            (
                Action::MasonryPan,
                [
                    Action::MasonryPanUp,
                    Action::MasonryPanDown,
                    Action::MasonryPanLeft,
                    Action::MasonryPanRight,
                ],
                [
                    InputBinding::CtrlScrollUp,
                    InputBinding::CtrlScrollDown,
                    InputBinding::ShiftScrollDown,
                    InputBinding::ShiftScrollUp,
                ],
            ),
        ];
        for (drag, directions, wheels) in groups {
            let legacy = self.get_bindings(drag);
            if !legacy.iter().any(is_wheel) {
                continue;
            }
            let extra: Vec<InputBinding> = legacy
                .iter()
                .filter(|binding| !is_wheel(binding))
                .filter(|binding| {
                    !matches!(
                        binding,
                        InputBinding::MouseLeft
                            | InputBinding::MouseRight
                            | InputBinding::MouseMiddle
                            | InputBinding::Mouse4
                            | InputBinding::Mouse5
                    )
                })
                .cloned()
                .collect();
            for (direction, wheel) in directions.iter().zip(wheels.iter()) {
                let default_bindings = defaults.get_bindings(*direction);
                if self.get_bindings(*direction) != default_bindings {
                    continue;
                }
                let mut next: Vec<InputBinding> = Vec::new();
                if legacy.contains(wheel) {
                    next.push(wheel.clone());
                }
                for binding in default_bindings.iter().filter(|b| !is_wheel(b)) {
                    if !next.contains(binding) {
                        next.push(binding.clone());
                    }
                }
                for binding in &extra {
                    if !next.contains(binding) {
                        next.push(binding.clone());
                    }
                }
                self.replace_action_bindings(*direction, &next);
            }
            let retained: Vec<InputBinding> = legacy
                .iter()
                .filter(|binding| !is_wheel(binding))
                .cloned()
                .collect();
            self.replace_action_bindings(drag, &retained);
        }
    }

    /// Runs every binding migration for a parsed preset or legacy INI (idempotent: each fires
    /// only on its exact legacy shape). `legacy_reset_zoom` is true when the source has neither
    /// `manga_reset_zoom` nor `masonry_reset_zoom`; returns true when bindings changed.
    pub(crate) fn migrate_legacy_bindings(&mut self, legacy_reset_zoom: bool) -> bool {
        let before = self.action_bindings.clone();
        self.migrate_legacy_toggle_fullscreen_binding();
        self.migrate_legacy_modifier_wheel_defaults();
        self.migrate_legacy_pan_bindings();
        if legacy_reset_zoom {
            self.migrate_legacy_reset_zoom_default();
        }
        before != self.action_bindings
    }

    /// Applies a preset file's parsed values onto this config (unmentioned fields unchanged),
    /// then runs every legacy binding migration. Returns `(warnings, migrated)`.
    pub(crate) fn apply_preset_content(&mut self, content: &str) -> (Vec<String>, bool) {
        let parsed = crate::settings_registry::parse_preset_detailed(content);
        let legacy_reset_zoom =
            !parsed.has_key("manga_reset_zoom") && !parsed.has_key("masonry_reset_zoom");
        let mut warnings = parsed.warnings;
        warnings.extend(crate::settings_registry::apply_values(self, &parsed.values));
        let migrated = self.migrate_legacy_bindings(legacy_reset_zoom);
        (warnings, migrated)
    }
}
