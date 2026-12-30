//! Help-tab label formatting: InputBinding -> display string, action binding lists, and shortcut help rows.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn binding_to_help_label(binding: &InputBinding) -> String {
        match binding {
            InputBinding::Key(key) => Self::key_to_help_label(*key),
            InputBinding::KeyWithCtrl(key) => {
                format!("Ctrl + {}", Self::key_to_help_label(*key))
            }
            InputBinding::KeyWithShift(key) => {
                format!("Shift + {}", Self::key_to_help_label(*key))
            }
            InputBinding::KeyWithAlt(key) => {
                format!("Alt + {}", Self::key_to_help_label(*key))
            }
            InputBinding::KeyWithModifiers(key, modifiers) => {
                let mut parts: Vec<&str> = Vec::new();
                if modifiers.ctrl {
                    parts.push("Ctrl");
                }
                if modifiers.shift {
                    parts.push("Shift");
                }
                if modifiers.alt {
                    parts.push("Alt");
                }
                format!("{} + {}", parts.join(" + "), Self::key_to_help_label(*key))
            }
            InputBinding::NumpadKey(key, modifiers) => {
                let mut parts: Vec<&str> = Vec::new();
                if modifiers.ctrl {
                    parts.push("Ctrl");
                }
                if modifiers.shift {
                    parts.push("Shift");
                }
                if modifiers.alt {
                    parts.push("Alt");
                }
                parts.push(key.help_label());
                parts.join(" + ")
            }
            InputBinding::MouseLeft => "Left Click".to_string(),
            InputBinding::MouseRight => "Right Click".to_string(),
            InputBinding::MouseMiddle => "Middle Click".to_string(),
            InputBinding::MouseLeftDouble => "Left Double Click".to_string(),
            InputBinding::MouseLeftTriple => "Left Triple Click".to_string(),
            InputBinding::MouseRightDouble => "Right Double Click".to_string(),
            InputBinding::MouseRightTriple => "Right Triple Click".to_string(),
            InputBinding::MouseMiddleDouble => "Middle Double Click".to_string(),
            InputBinding::MouseMiddleTriple => "Middle Triple Click".to_string(),
            InputBinding::MouseWithModifiers(gesture, modifiers) => {
                let mut parts: Vec<&str> = Vec::new();
                if modifiers.ctrl {
                    parts.push("Ctrl");
                }
                if modifiers.shift {
                    parts.push("Shift");
                }
                if modifiers.alt {
                    parts.push("Alt");
                }
                parts.push(gesture.help_label());
                parts.join(" + ")
            }
            InputBinding::Mouse4 => "Mouse 4".to_string(),
            InputBinding::Mouse5 => "Mouse 5".to_string(),
            InputBinding::ScrollUp => "Wheel Up".to_string(),
            InputBinding::ScrollDown => "Wheel Down".to_string(),
            InputBinding::ScrollLeft => "Wheel Left".to_string(),
            InputBinding::ScrollRight => "Wheel Right".to_string(),
            InputBinding::CtrlScrollUp => "Ctrl + Wheel Up".to_string(),
            InputBinding::CtrlScrollDown => "Ctrl + Wheel Down".to_string(),
            InputBinding::CtrlScrollLeft => "Ctrl + Wheel Left".to_string(),
            InputBinding::CtrlScrollRight => "Ctrl + Wheel Right".to_string(),
            InputBinding::ShiftScrollUp => "Shift + Wheel Up".to_string(),
            InputBinding::ShiftScrollDown => "Shift + Wheel Down".to_string(),
            InputBinding::ShiftScrollLeft => "Shift + Wheel Left".to_string(),
            InputBinding::ShiftScrollRight => "Shift + Wheel Right".to_string(),
            InputBinding::ScrollWithModifiers(direction, modifiers) => {
                let mut parts: Vec<&str> = Vec::new();
                if modifiers.ctrl {
                    parts.push("Ctrl");
                }
                if modifiers.shift {
                    parts.push("Shift");
                }
                if modifiers.alt {
                    parts.push("Alt");
                }
                parts.push(direction.help_label());
                parts.join(" + ")
            }
        }
    }

    pub(crate) fn action_bindings_help_label(&self, action: Action) -> String {
        let bindings = self.config.get_bindings(action);
        if bindings.is_empty() {
            "Unbound".to_string()
        } else {
            bindings
                .iter()
                .map(Self::binding_to_help_label)
                .collect::<Vec<_>>()
                .join("  |  ")
        }
    }

    pub(crate) fn draw_shortcuts_help_section_header(
        ui: &mut egui::Ui,
        title: &str,
        subtitle: &str,
    ) {
        let palette = ui_palette_for_ui(ui);
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(title)
                .color(palette.text_strong)
                .size(15.0),
        );
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(subtitle)
                .color(palette.text_dim)
                .size(12.0),
        );
        ui.add_space(10.0);
    }

    pub(crate) fn draw_shortcuts_help_row(
        ui: &mut egui::Ui,
        trigger: &str,
        title: &str,
        detail: &str,
    ) {
        let palette = ui_palette_for_ui(ui);
        // Inside `ui.horizontal_top` labels never wrap on their own, and a long binding CSV used
        // to stretch the whole dialog. Bound both columns explicitly and wrap the text.
        let total_width = ui.available_width();
        let trigger_width = 248.0_f32.min((total_width * 0.42).max(120.0));
        let text_width = (total_width - trigger_width - 16.0).max(160.0);
        ui.horizontal_top(|ui| {
            // Filled chip, no stroke, 11px horizontal inner margin: the old 1px stroke frame
            // aliased and left text almost touching the border. Widths below subtract 2*11 to match.
            egui::Frame::NONE
                .fill(palette.surface)
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(11, 7))
                .show(ui, |ui| {
                    ui.set_min_width(trigger_width - 22.0);
                    ui.set_max_width(trigger_width - 22.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(trigger)
                                .monospace()
                                .color(palette.text)
                                .size(12.0),
                        )
                        .wrap(),
                    );
                });

            ui.add_space(16.0);

            ui.allocate_ui_with_layout(
                egui::vec2(text_width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(text_width);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(title)
                                .color(palette.text_strong)
                                .size(13.0),
                        )
                        .wrap(),
                    );
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(detail)
                                .color(palette.text_dim)
                                .size(12.0),
                        )
                        .wrap(),
                    );
                },
            );
        });
        ui.add_space(9.0);
    }
}
