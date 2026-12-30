//! Config-to-UI value/text mirrors, settings status, and opening the settings dialog.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn settings_text_value(config: &Config, id: usize) -> String {
        let decimals = crate::settings_registry::SETTINGS[id].decimals();
        match crate::settings_registry::get(config, id) {
            crate::settings_registry::SettingValue::Text(text) => text,
            crate::settings_registry::SettingValue::Bool(value) => value.to_string(),
            crate::settings_registry::SettingValue::Num(value) => {
                crate::settings_registry::format_value(value, decimals)
            }
        }
    }

    /// Text mirror for every setting (`settings.texts[id]`): raw INI text for text rows,
    /// `true`/`false` for bools, and numbers formatted at each setting's decimals.
    pub(crate) fn settings_texts_from_config(config: &Config) -> Vec<String> {
        crate::settings_registry::SETTINGS
            .iter()
            .map(|setting| Self::settings_text_value(config, setting.id))
            .collect()
    }

    pub(crate) fn refresh_settings_mirrors(&mut self) {
        self.settings.values = Self::settings_values_from_config(&self.config);
        self.settings.texts = Self::settings_texts_from_config(&self.config);
    }

    pub(crate) fn set_settings_status(&mut self, message: String, is_error: bool) {
        self.settings.status = Some((message, Instant::now()));
        self.settings.status_is_error = is_error;
    }

    pub(crate) fn open_settings_modal(&mut self, ctx: &egui::Context, tab: SettingsTabSlot) {
        // Already open: focus the existing dialog, keeping its tab/search/state (`tab` is ignored).
        if self.settings.open {
            ctx.send_viewport_cmd_to(settings_viewport_id(), egui::ViewportCommand::Focus);
            ctx.request_repaint();
            return;
        }
        self.settings.open = true;
        // Geometry is re-resolved from the remembered rectangle on every open (cleared here).
        // Without one (or off Windows): centred default box, tab-strip width, half screen tall.
        self.settings.screen = None;
        self.settings.place_frames = SETTINGS_WINDOW_PLACE_FRAMES;
        self.settings.tab = tab;
        self.settings.search.clear();
        self.settings.focus_search = false;
        self.settings.rename = None;
        self.settings.pending_confirm = None;
        self.settings.status = None;
        self.settings.status_is_error = false;
        self.settings.save_due_at = None;
        self.close_settings_row_menu();
        self.refresh_settings_mirrors();
        self.settings.pending_confirm = None;
        // Defensive seed: startup already creates `user.ini` on first run, but opening Settings
        // re-seeds it as an exact copy of `default.ini` when only `Default` is in the folder.
        let _ = crate::settings_registry::ensure_user_preset();
        self.refresh_settings_presets();
        // Selected = active preset if it is still listed, else the first editable preset.
        self.settings.selected = self
            .config
            .active_preset
            .clone()
            .filter(|name| {
                self.settings
                    .presets
                    .iter()
                    .any(|entry| &entry.name == name)
            })
            .or_else(|| {
                self.settings
                    .presets
                    .iter()
                    .find(|entry| !entry.builtin)
                    .map(|entry| entry.name.clone())
            });
        self.load_selected_preset_values();
    }
}
