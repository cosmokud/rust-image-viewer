//! Settings group cards: subtitle header/reset, default-app card, label column, search results, preset pill.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn draw_settings_group_header(ui: &mut egui::Ui, group: &str) {
        let palette = ui_palette_for_ui(ui);
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(group.to_uppercase())
                .size(11.0)
                .color(palette.text_faint),
        );
        ui.add_space(6.0);
    }

    /// Draws `ids` grouped by `setting.group` (preserving first-seen group order), with one card per group.
    pub(crate) fn draw_settings_groups(
        &mut self,
        ui: &mut egui::Ui,
        ids: &[usize],
        read_only: bool,
    ) {
        let label_column = Self::settings_label_column(ui, ids);
        let mut grouped: Vec<(&'static str, Vec<usize>)> = Vec::new();
        for &id in ids {
            let group = crate::settings_registry::SETTINGS[id].group;
            if let Some((_, list)) = grouped.iter_mut().find(|(name, _)| *name == group) {
                list.push(id);
            } else {
                grouped.push((group, vec![id]));
            }
        }
        for (group, card_ids) in grouped {
            if group == "Subtitles" {
                self.draw_subtitle_group_header(ui, read_only);
            } else {
                Self::draw_settings_group_header(ui, group);
            }
            let mut changed = false;
            let mut write_now = false;
            let palette = ui_palette_for_ui(ui);
            // Two stacked fills give the card a 1px border without a stroke: 1px strokes
            // alias on rounded corners (see `ui_paint_surface`).
            egui::Frame::NONE
                .fill(palette.border)
                .corner_radius(12.0)
                .inner_margin(1)
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .fill(palette.surface)
                        .corner_radius(11.0)
                        .inner_margin(egui::Margin::symmetric(16, 6))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if group == "Subtitles" {
                                Self::paint_subtitle_preview(
                                    ui,
                                    &SubtitleOverlayStyle::from_config(&self.config),
                                );
                                if self.config.subtitle_exact_ass {
                                    ui.label(
                                        egui::RichText::new(
                                            "Custom style applies to SRT/VTT (exact .ASS active for ASS/SSA)",
                                        )
                                        .size(11.0)
                                        .color(palette.text_faint),
                                    );
                                }
                                ui.add_space(6.0);
                            }
                            for (offset, id) in card_ids.iter().enumerate() {
                                if offset > 0 {
                                    ui.add_space(2.0);
                                }
                                let setting = &crate::settings_registry::SETTINGS[*id];
                                if let Some(row_write_now) =
                                    self.draw_setting_row(ui, setting, label_column, read_only)
                                {
                                    changed = true;
                                    write_now |= row_write_now;
                                }
                            }
                            // The Updates card also carries the manual check: an action, not a
                            // preset value, so it is not a registry row.
                            if card_ids.iter().any(|id| {
                                crate::settings_registry::SETTINGS[*id].key == "check_for_updates"
                            }) {
                                ui.add_space(2.0);
                                self.draw_update_check_now_row(ui, label_column);
                            }
                        });
                });
            if changed {
                self.finish_settings_edit(write_now);
            }
            ui.add_space(6.0);
        }
    }

    /// Header for the Subtitles card: the usual group label plus a reset action, since the
    /// preview above the rows makes a one-click way back to the original look worth having.
    pub(crate) fn draw_subtitle_group_header(&mut self, ui: &mut egui::Ui, read_only: bool) {
        let palette = ui_palette_for_ui(ui);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("SUBTITLES")
                    .size(11.0)
                    .color(palette.text_faint),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = "Reset subtitle style";
                let width = settings_button_width(ui, label);
                if settings_button(
                    ui,
                    label,
                    egui::vec2(width, 22.0),
                    !read_only,
                    SettingsButtonKind::Secondary,
                )
                .on_hover_text("Restore every subtitle appearance setting to its default.")
                .clicked()
                {
                    self.reset_subtitle_style();
                }
            });
        });
        ui.add_space(6.0);
    }

    /// Resets every Video-tab `Subtitles` setting to default and saves via `finish_settings_edit(true)`.
    /// Skips `apply_app_consequences`: `SubtitleFont` (id 144) is re-synced every frame in `app_loop`.
    pub(crate) fn reset_subtitle_style(&mut self) {
        for setting in crate::settings_registry::SETTINGS.iter().filter(|setting| {
            setting.tab == crate::settings_registry::SettingsTab::Video
                && setting.group == "Subtitles"
        }) {
            if let Some(value) = crate::settings_registry::default_value(setting.id) {
                let _ = crate::settings_registry::set(&mut self.config, setting.id, value);
            }
        }
        self.refresh_settings_mirrors();
        self.finish_settings_edit(true);
    }

    /// "Default app" card for the Files tab: re-runs the installer's file-association
    /// registration for the running exe. An action, not a preset value, so it is not a
    /// registry row (the Updates card's "Check now" is the same shape).
    pub(crate) fn draw_default_app_card(&mut self, ui: &mut egui::Ui) {
        Self::draw_settings_group_header(ui, "Default app");
        let palette = ui_palette_for_ui(ui);
        egui::Frame::NONE
            .fill(palette.border)
            .corner_radius(12.0)
            .inner_margin(1)
            .show(ui, |ui| {
                egui::Frame::NONE
                    .fill(palette.surface)
                    .corner_radius(11.0)
                    .inner_margin(egui::Margin::symmetric(16, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let palette = ui_palette_for_ui(ui);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let label_slot =
                                (ui.available_width() - SETTINGS_CONTROLS_MIN_WIDTH).max(90.0);
                            ui.add_sized(
                                [(label_slot - 6.0).max(40.0), SETTINGS_ROW_HEIGHT],
                                egui::Label::new(
                                    egui::RichText::new(
                                        "All supported image, video and RAW files",
                                    )
                                    .size(13.0)
                                    .color(palette.text),
                                )
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let label = "Set as default app";
                                    let width = settings_button_width(ui, label);
                                    if settings_button(
                                        ui,
                                        label,
                                        egui::vec2(width, 26.0),
                                        true,
                                        SettingsButtonKind::Secondary,
                                    )
                                    .on_hover_text(
                                        "Register Rust Image Viewer with Windows for every supported image, video and camera RAW file type, like the installer does. Windows may still ask you to confirm the choice in Settings or Open with.",
                                    )
                                    .clicked()
                                    {
                                        self.register_default_app();
                                    }
                                },
                            );
                        });
                    });
            });
        ui.add_space(6.0);
    }

    /// Registers the running exe for every supported file type, then reports in the footer.
    pub(crate) fn register_default_app(&mut self) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => {
                self.set_settings_status(
                    format!("Could not find this app's executable: {err}"),
                    true,
                );
                return;
            }
        };
        match register_supported_file_associations(&exe) {
            Ok(count) => self.set_settings_status(
                format!("Registered Rust Image Viewer for {count} file types"),
                false,
            ),
            Err(err) => {
                self.set_settings_status(format!("Could not register file types: {err}"), true)
            }
        }
    }

    /// Width of the label column that fits the longest label in `ids`, so no row in the tab
    /// truncates its label while the dialog is wide enough to hold it.
    pub(crate) fn settings_label_column(ui: &egui::Ui, ids: &[usize]) -> f32 {
        let palette = ui_palette_for_ui(ui);
        let font = egui::FontId::proportional(13.0);
        let mut widest = 0.0_f32;
        for id in ids {
            let setting = &crate::settings_registry::SETTINGS[*id];
            let needed = ui.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(setting.label.to_owned(), font.clone(), palette.text)
                    .size()
                    .x
            });
            widest = widest.max(needed);
        }
        widest + 16.0
    }

    /// Search results: the same cards, grouped by tab then group.
    pub(crate) fn draw_settings_search_results(
        &mut self,
        ui: &mut egui::Ui,
        ids: &[usize],
        read_only: bool,
    ) {
        let mut index = 0;
        while index < ids.len() {
            let tab = crate::settings_registry::SETTINGS[ids[index]].tab;
            let start = index;
            while index < ids.len() && crate::settings_registry::SETTINGS[ids[index]].tab == tab {
                index += 1;
            }
            if start > 0 {
                ui.add_space(10.0);
            }
            let palette = ui_palette_for_ui(ui);
            ui.label(
                egui::RichText::new(SettingsTabSlot::Tab(tab).label())
                    .size(10.5)
                    .color(palette.text_dim),
            );
            ui.add_space(4.0);
            self.draw_settings_groups(ui, &ids[start..index], read_only);
        }
    }

    /// Right-aligned mini pill for preset rows; returns the width it used.
    pub(crate) fn paint_settings_pill(
        ui: &egui::Ui,
        right_center: egui::Pos2,
        text: &str,
        fill: egui::Color32,
        color: egui::Color32,
        size: f32,
    ) -> f32 {
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_string(), egui::FontId::proportional(size), color);
        // 8x4 padding keeps the text clear of the pill's rounded ends.
        let pad = egui::vec2(8.0, 4.0);
        let width = galley.size().x + pad.x * 2.0;
        let height = galley.size().y + pad.y * 2.0;
        let rect = egui::Rect::from_min_max(
            egui::pos2(right_center.x - width, right_center.y - height * 0.5),
            egui::pos2(right_center.x, right_center.y + height * 0.5),
        );
        let painter = ui.painter();
        painter.rect_filled(rect, height * 0.5, fill);
        painter.galley(
            egui::pos2(rect.left() + pad.x, rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
        width
    }
}
