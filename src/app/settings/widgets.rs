//! Slider/toggle/number widgets for settings rows.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Custom track + knob slider; drag maps pointer x to the value, Shift makes it 4x finer.
    pub(crate) fn draw_settings_slider(
        ui: &mut egui::Ui,
        value: &mut f64,
        min: f64,
        max: f64,
        width: f32,
    ) -> (egui::Response, bool) {
        let enabled = ui.is_enabled();
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(width, 26.0),
            if enabled {
                egui::Sense::click_and_drag()
            } else {
                egui::Sense::hover()
            },
        );
        let track_left = rect.left() + 9.0;
        let track_right = (rect.right() - 9.0).max(track_left + 1.0);
        let span = max - min;
        let normalized = |value: f64| {
            if span > 0.0 {
                ((value - min) / span).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        let mut changed = false;
        if let Some(pointer) = response.interact_pointer_pos() {
            if enabled && (response.dragged() || response.clicked()) {
                let target = (((pointer.x - track_left) / (track_right - track_left)) as f64)
                    .clamp(0.0, 1.0);
                let current = normalized(*value);
                // Shift: the value trails the pointer instead of snapping to it (4x finer).
                let next = if ui.input(|i| i.modifiers.shift) {
                    current + (target - current) * 0.25
                } else {
                    target
                };
                let next_value = min + next * span;
                if (next_value - *value).abs() > span * 1e-6 {
                    *value = next_value;
                    changed = true;
                }
            }
        }

        let palette = ui_palette_for_ui(ui);
        let t = normalized(*value) as f32;
        let y = rect.center().y;
        let knob = egui::pos2(track_left + (track_right - track_left) * t, y);
        let painter = ui.painter();
        let track = egui::Rect::from_min_max(
            egui::pos2(track_left, y - 2.0),
            egui::pos2(track_right, y + 2.0),
        );
        painter.rect_filled(track, 2.0, palette.surface_active);
        if knob.x > track_left {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(track_left, y - 2.0),
                    egui::pos2(knob.x, y + 2.0),
                ),
                2.0,
                if enabled {
                    palette.accent
                } else {
                    ui_alpha(palette.accent, 70)
                },
            );
        }
        let hovered = enabled && (response.hovered() || response.dragged());
        let knob_fill = if !enabled {
            ui_alpha(palette.text_faint, 110)
        } else if hovered {
            palette.text_strong
        } else {
            palette.accent
        };
        painter.circle_filled(knob, if hovered { 8.0 } else { 7.0 }, knob_fill);
        painter.circle_filled(
            knob,
            2.5,
            if hovered {
                palette.accent
            } else {
                palette.window
            },
        );
        (response, changed)
    }

    pub(crate) fn draw_settings_toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
        let enabled = ui.is_enabled();
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(40.0, 22.0),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        if enabled && response.clicked() {
            *on = !*on;
        }
        let t = ui
            .ctx()
            .animate_value_with_time(response.id, if *on { 1.0 } else { 0.0 }, 0.12);
        let palette = ui_palette_for_ui(ui);
        let hovered = enabled && response.hovered();
        let track = if !enabled {
            palette.surface_active
        } else if *on {
            if hovered {
                palette.text_strong
            } else {
                palette.accent
            }
        } else if hovered {
            palette.toggle_off_track_hover
        } else {
            palette.toggle_off_track
        };
        let painter = ui.painter();
        painter.rect_filled(rect, rect.height() * 0.5, track);
        painter.circle_filled(
            egui::pos2(
                egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t),
                rect.center().y,
            ),
            8.0,
            if *on {
                palette.accent_text
            } else {
                palette.text_dim
            },
        );
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// Slider track + number box for a numeric row; the box may exceed the slider range on a
    /// slider-only setting, so a value above it has to reach the registry as typed.
    pub(crate) fn draw_settings_number_control(
        &mut self,
        ui: &mut egui::Ui,
        setting: &'static crate::settings_registry::Setting,
        min: f64,
        max: f64,
        decimals: usize,
        controls_width: f32,
    ) -> (bool, bool) {
        let id = setting.id;
        let mut value = self.settings.values[id];
        let step = 10f64.powi(-(decimals as i32)) * 5.0;
        // The number box is not limited to the slider range: typing 10000 into a slider-only
        // setting (see `SettingKind::Int { slider_only }`) is how a value above the handy range is
        // set. The registry clamps what the backend cannot hold, so the box can stay open.
        let typed_max = if setting.slider_only() {
            f64::INFINITY
        } else {
            max
        };
        let number_box_width = 84.0_f32.min((controls_width * 0.45).max(56.0));
        // Percentage settings print their unit in the box; the label stays short.
        let suffix = match setting.key {
            "subtitle_font_size_percent"
            | "subtitle_text_opacity"
            | "subtitle_bg_opacity"
            | "subtitle_bottom_margin_percent"
            | "solo_navigation_loading_overlay_opacity"
            | "manga_play_button_opacity" => "%",
            _ => "",
        };
        let drag_response = ui
            .scope(|ui| {
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Button, egui::FontId::monospace(12.0));
                ui.add_sized(
                    [number_box_width, SETTINGS_INPUT_HEIGHT],
                    egui::DragValue::new(&mut value)
                        .fixed_decimals(decimals)
                        .range(min..=typed_max)
                        .suffix(suffix)
                        .speed(step),
                )
            })
            .inner;
        ui.add_space(10.0);
        let slider_width = (controls_width - number_box_width - 10.0).max(56.0);
        let (slider_response, slider_changed) =
            Self::draw_settings_slider(ui, &mut value, min, max, slider_width);
        if !slider_changed && !drag_response.changed() {
            return (false, false);
        }
        // Release and keyboard edits write at once: the idle viewer runs no frames, so a
        // timer-only debounce could leave the last drag unsaved.
        let write_now = slider_response.drag_stopped()
            || drag_response.drag_stopped()
            || !ui.input(|i| i.pointer.any_down());
        match crate::settings_registry::set_num(&mut self.config, id, value) {
            Ok(()) => {
                // Registry clamps and keeps paired keys ordered, so remirror every number.
                self.settings.values = Self::settings_values_from_config(&self.config);
                self.apply_app_consequences(ui.ctx(), std::iter::once(id));
                (true, write_now)
            }
            Err(err) => {
                self.set_settings_status(err, true);
                (false, false)
            }
        }
    }

    /// One settings row; `Some(write_now)` when `config` changed.
    pub(crate) fn draw_setting_row(
        &mut self,
        ui: &mut egui::Ui,
        setting: &'static crate::settings_registry::Setting,
        label_column: f32,
        read_only: bool,
    ) -> Option<bool> {
        let id = setting.id;
        let tooltip = Self::settings_row_tooltip(setting, read_only);
        let tooltip_width = ui.spacing().tooltip_width.min(420.0);
        // A sub-toggle is drawn indented under its parent and stays disabled while the parent
        // is off, so the XMP children cannot be turned on while XMP itself is off.
        let parent = crate::settings_registry::setting_parent(setting.key);
        let parent_enabled = parent.is_none_or(|parent| {
            crate::settings_registry::setting_index_for_key(parent).is_some_and(|parent_id| {
                matches!(
                    crate::settings_registry::get(&self.config, parent_id),
                    crate::settings_registry::SettingValue::Bool(true)
                )
            })
        });
        let row_enabled = !read_only && parent_enabled;
        let mut tooltip = tooltip;
        if !parent_enabled && !read_only {
            tooltip.push_str("\n\nDisabled while the XMP toggle above is off.");
        }
        let row_width = ui.available_width();
        // Fits the widest label of this tab, so labels are not cut while there is room. On a
        // narrow dialog the label elides first, but only against what this row's control
        // actually needs: holding the full controls minimum back for a 40 pt toggle elided
        // labels while the space sat empty beside the toggle.
        let controls_min = match setting.control() {
            crate::settings_registry::RowControl::Toggle => 64.0,
            _ => SETTINGS_CONTROLS_MIN_WIDTH,
        };
        let label_slot = label_column.min((row_width - controls_min).max(90.0));
        let mut changed = false;
        let mut write_now = false;
        let mut capture_requested = false;

        let palette = ui_palette_for_ui(ui);
        // A sub-toggle is indented one tab stop (28 pt) under its parent. The label keeps its
        // full slot width: shrinking it by the indent to keep a common right edge truncated
        // "Orientation"/"Adjustments" with an ellipsis. The rect is invisible, so the glyphs
        // simply shift right by the indent, into the slack before the control.
        let indent = if parent.is_some() { 28.0 } else { 0.0 };
        let row = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if parent.is_some() {
                ui.add_space(indent);
            }
            // The label takes the row height so the row itself is tall enough to right-click.
            let label_response = ui.add_sized(
                [(label_slot - 6.0).max(40.0), SETTINGS_ROW_HEIGHT],
                egui::Label::new(egui::RichText::new(setting.label).size(13.0).color(
                    if row_enabled {
                        palette.text
                    } else {
                        palette.text_faint
                    },
                ))
                .truncate()
                // Selectable so the label can be highlighted and copied; the response rect is the
                // galley, so it doubles as the tooltip hit region (text only, not the row).
                .selectable(true),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(row_enabled, |ui| {
                    let controls = ui.available_width().max(80.0);
                    match setting.control() {
                        crate::settings_registry::RowControl::Slider { min, max, decimals } => {
                            // The column count stops at the cap set by its own row.
                            let max = if setting.key == "masonry_items_per_row" {
                                self.masonry_items_per_row_cap() as f64
                            } else {
                                max
                            };
                            let (row_changed, row_write_now) = self.draw_settings_number_control(
                                ui, setting, min, max, decimals, controls,
                            );
                            changed |= row_changed;
                            write_now |= row_write_now;
                        }
                        crate::settings_registry::RowControl::Toggle => {
                            let before = self.settings.values[id] != 0.0;
                            let mut on = before;
                            if Self::draw_settings_toggle(ui, &mut on).clicked() && on != before {
                                match crate::settings_registry::set(
                                    &mut self.config,
                                    id,
                                    &crate::settings_registry::SettingValue::Bool(on),
                                ) {
                                    Ok(()) => {
                                        self.settings.values =
                                            Self::settings_values_from_config(&self.config);
                                        self.apply_app_consequences(ui.ctx(), std::iter::once(id));
                                        changed = true;
                                        write_now = true;
                                    }
                                    Err(err) => self.set_settings_status(err, true),
                                }
                            }
                        }
                        crate::settings_registry::RowControl::Choice(values) => {
                            if setting.key == "default_volume" {
                                let is_remember = self.config.video_volume_remember;
                                let current_mode = if is_remember { "remember" } else { "number" };
                                let mut draft_mode = current_mode.to_string();
                                let current_label = crate::settings_registry::format_enum_option(
                                    setting.key,
                                    current_mode,
                                );
                                // Right-to-left layout: render the numeric control first when in
                                // fixed-level mode so it sits beside the mode selector.
                                if !is_remember {
                                    let mut vol = self.config.video_default_volume;
                                    let number_width = 72.0_f32.min((controls * 0.35).max(52.0));
                                    let drag_response = ui
                                        .scope(|ui| {
                                            ui.style_mut().text_styles.insert(
                                                egui::TextStyle::Button,
                                                egui::FontId::monospace(12.0),
                                            );
                                            ui.add_sized(
                                                [number_width, SETTINGS_INPUT_HEIGHT],
                                                egui::DragValue::new(&mut vol)
                                                    .fixed_decimals(2)
                                                    .range(0.0..=1.0)
                                                    .speed(0.01),
                                            )
                                        })
                                        .inner;
                                    if drag_response.changed() {
                                        let row_write_now = drag_response.drag_stopped()
                                            || !ui.input(|i| i.pointer.any_down());
                                        match crate::settings_registry::set(
                                            &mut self.config,
                                            id,
                                            &crate::settings_registry::SettingValue::Num(vol),
                                        ) {
                                            Ok(()) => {
                                                self.settings.values[id] =
                                                    crate::settings_registry::get_num(
                                                        &self.config,
                                                        id,
                                                    );
                                                self.settings.texts[id] =
                                                    Self::settings_text_value(&self.config, id);
                                                changed = true;
                                                write_now |= row_write_now;
                                            }
                                            Err(err) => self.set_settings_status(err, true),
                                        }
                                    }
                                    ui.add_space(8.0);
                                }
                                let combo_max_w = if is_remember {
                                    196.0_f32
                                } else {
                                    (controls - 84.0).clamp(90.0, 140.0)
                                };
                                egui::ComboBox::from_id_salt(("settings_enum", id))
                                    .width(combo_max_w.min(controls.max(90.0)))
                                    .selected_text(
                                        egui::RichText::new(current_label)
                                            .size(12.0)
                                            .color(palette.text),
                                    )
                                    .show_ui(ui, |ui| {
                                        for entry in values {
                                            let label =
                                                crate::settings_registry::format_enum_option(
                                                    setting.key,
                                                    entry,
                                                );
                                            ui.selectable_value(
                                                &mut draft_mode,
                                                (*entry).to_string(),
                                                label,
                                            );
                                        }
                                    });
                                if draft_mode != current_mode {
                                    let next_value = if draft_mode == "remember" {
                                        crate::settings_registry::SettingValue::Text(
                                            "remember".to_string(),
                                        )
                                    } else {
                                        let initial =
                                            if self.config.video_default_volume.is_finite()
                                                && self.config.video_default_volume > 0.0
                                            {
                                                self.config.video_default_volume.clamp(0.0, 1.0)
                                            } else {
                                                0.5
                                            };
                                        crate::settings_registry::SettingValue::Num(initial)
                                    };
                                    match crate::settings_registry::set(
                                        &mut self.config,
                                        id,
                                        &next_value,
                                    ) {
                                        Ok(()) => {
                                            self.settings.values[id] =
                                                crate::settings_registry::get_num(&self.config, id);
                                            self.settings.texts[id] =
                                                Self::settings_text_value(&self.config, id);
                                            changed = true;
                                            write_now = true;
                                        }
                                        Err(err) => self.set_settings_status(err, true),
                                    }
                                }
                            } else {
                                let current = Self::settings_text_value(&self.config, id);
                                let mut draft = current.clone();
                                let current_label = crate::settings_registry::format_enum_option(
                                    setting.key,
                                    &current,
                                );
                                egui::ComboBox::from_id_salt(("settings_enum", id))
                                    .width(196.0_f32.min(controls.max(90.0)))
                                    .selected_text(
                                        egui::RichText::new(current_label)
                                            .size(12.0)
                                            .color(palette.text),
                                    )
                                    .show_ui(ui, |ui| {
                                        for entry in values {
                                            let label =
                                                crate::settings_registry::format_enum_option(
                                                    setting.key,
                                                    entry,
                                                );
                                            ui.selectable_value(
                                                &mut draft,
                                                (*entry).to_string(),
                                                label,
                                            );
                                        }
                                    });
                                if draft != current {
                                    match crate::settings_registry::set(
                                        &mut self.config,
                                        id,
                                        &crate::settings_registry::SettingValue::Text(draft),
                                    ) {
                                        Ok(()) => {
                                            self.settings.texts[id] =
                                                Self::settings_text_value(&self.config, id);
                                            self.apply_app_consequences(
                                                ui.ctx(),
                                                std::iter::once(id),
                                            );
                                            changed = true;
                                            write_now = true;
                                        }
                                        Err(err) => self.set_settings_status(err, true),
                                    }
                                }
                            }
                        }
                        crate::settings_registry::RowControl::RgbText => {
                            let mut rgb = [0u8; 3];
                            for (slot, part) in
                                rgb.iter_mut().zip(self.settings.texts[id].split(','))
                            {
                                *slot = part.trim().parse::<u8>().unwrap_or(0);
                            }
                            if ui.color_edit_button_srgb(&mut rgb).changed() {
                                let text = format!("{}, {}, {}", rgb[0], rgb[1], rgb[2]);
                                match crate::settings_registry::set(
                                    &mut self.config,
                                    id,
                                    &crate::settings_registry::SettingValue::Text(text),
                                ) {
                                    Ok(()) => {
                                        self.settings.texts[id] =
                                            Self::settings_text_value(&self.config, id);
                                        changed = true;
                                        write_now = true;
                                    }
                                    Err(err) => self.set_settings_status(err, true),
                                }
                            }
                            ui.label(
                                egui::RichText::new(format!(
                                    "#{:02X}{:02X}{:02X}",
                                    rgb[0], rgb[1], rgb[2]
                                ))
                                .monospace()
                                .size(11.5)
                                .color(palette.text_dim),
                            );
                        }
                        crate::settings_registry::RowControl::KeyText
                        | crate::settings_registry::RowControl::ModifierText
                        | crate::settings_registry::RowControl::BindingText
                        | crate::settings_registry::RowControl::BindingListText => {
                            let hint = if matches!(
                                setting.control(),
                                crate::settings_registry::RowControl::BindingListText
                            ) {
                                "empty = unbound"
                            } else {
                                "none"
                            };
                            // Right-to-left layout: add the capture button first so it sits at
                            // the right edge and the field takes the remaining width beside it.
                            let capture_button = settings_icon_button(
                                ui,
                                SettingsButtonIcon::ScanSquare,
                                egui::vec2(SETTINGS_INPUT_HEIGHT, SETTINGS_INPUT_HEIGHT),
                                row_enabled,
                                SettingsButtonKind::Secondary,
                            )
                            .on_hover_text("Capture Input");
                            let gap = ui.spacing().item_spacing.x;
                            let field_width = (controls - SETTINGS_INPUT_HEIGHT - gap).max(80.0);
                            let mut layouter = text_field_layouter(
                                egui::FontId::monospace(11.5),
                                SETTINGS_INPUT_HEIGHT,
                            );
                            let mut output =
                                egui::TextEdit::singleline(&mut self.settings.texts[id])
                                    .hint_text(hint)
                                    .align(egui::Align2::LEFT_CENTER)
                                    .font(egui::FontId::monospace(11.5))
                                    .margin(egui::vec2(TEXT_FIELD_PADDING_X, 0.0))
                                    .min_size(egui::vec2(0.0, SETTINGS_INPUT_HEIGHT))
                                    .desired_width(field_width)
                                    .layouter(&mut layouter)
                                    .show(ui);
                            if capture_button.clicked() {
                                capture_requested = true;
                            }
                            tame_triple_click(ui, &mut output);
                            let response = output.response;
                            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                            // Commit only on Enter/focus loss: a half-typed binding must never be
                            // written, so rejected text stays in the box for the user to fix.
                            if response.lost_focus() || (response.has_focus() && enter) {
                                let text = self.settings.texts[id].clone();
                                match crate::settings_registry::set(
                                    &mut self.config,
                                    id,
                                    &crate::settings_registry::SettingValue::Text(text),
                                ) {
                                    Ok(()) => {
                                        self.settings.texts[id] =
                                            Self::settings_text_value(&self.config, id);
                                        changed = true;
                                        write_now = true;
                                    }
                                    Err(err) => self.set_settings_status(err, true),
                                }
                            }
                        }
                    }
                });
            });
            label_response
        });
        if capture_requested {
            self.close_settings_row_menu();
            self.begin_settings_capture(ui.ctx(), id);
        }
        // The row is registered by rect for the right-click menu (`open_settings_row_menu`):
        // its controls allocate their own hit areas and sink the pointer, so widget hover only
        // ever covers the label and the empty body, never the slider, box or toggle.
        self.settings.row_rects.push((id, row.response.rect));
        // Paint the tooltip on the hover frame instead of `on_hover_text`: that delayed path needs a
        // frame after `interaction.tooltip_delay`, and an idle viewer only wakes the dialog's own
        // viewport on input, so the deadline frame usually never arrives and nothing is shown.
        // Only the label galley hovers: an empty part of the row must not spawn a tooltip.
        if row.inner.hovered() && !ui.ctx().input(|i| i.pointer.any_down()) {
            row.inner.show_tooltip_ui(|ui| {
                ui.set_max_width(tooltip_width);
                ui.label(tooltip.as_str());
            });
        }
        if changed {
            Some(write_now)
        } else {
            None
        }
    }
}
