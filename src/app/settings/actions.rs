//! Preset loading/reloading, debounced saves, and live app consequences of registry writes.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn refresh_settings_presets(&mut self) {
        let _ = crate::settings_registry::ensure_builtin_presets();
        self.settings.presets = crate::settings_registry::list_presets();
        self.load_selected_preset_values();
    }

    /// Caches the selected preset's file values so the `modified` badge costs no disk read.
    pub(crate) fn load_selected_preset_values(&mut self) {
        self.settings.selected_preset_values = self.settings.selected.as_ref().and_then(|name| {
            let entry = self
                .settings
                .presets
                .iter()
                .find(|entry| &entry.name == name)?;
            let content = std::fs::read_to_string(&entry.path).ok()?;
            Some(crate::settings_registry::parse_preset(&content).0)
        });
    }

    /// True when the live config differs from the selected preset file.
    pub(crate) fn selected_preset_modified(&self) -> bool {
        if self
            .settings
            .selected
            .as_deref()
            .is_some_and(crate::settings_registry::is_builtin)
        {
            return false;
        }
        let Some(values) = self.settings.selected_preset_values.as_ref() else {
            return false;
        };
        values
            .iter()
            .any(|(id, value)| crate::settings_registry::get(&self.config, *id) != *value)
    }

    /// Runs after the debounce window so slider drags produce one preset-file write.
    pub(crate) fn flush_pending_settings_save(&mut self, ctx: &egui::Context) {
        let Some(due_at) = self.settings.save_due_at else {
            return;
        };
        let now = Instant::now();
        if now >= due_at {
            self.settings.save_due_at = None;
            self.config.save();
        } else {
            // Nothing else schedules frames while the viewer is idle.
            ctx.request_repaint_after(due_at - now);
        }
    }

    /// The one place that turns a registry consequence into an app-side setter call.
    pub(crate) fn apply_app_consequences(
        &mut self,
        ctx: &egui::Context,
        ids: impl IntoIterator<Item = usize>,
    ) {
        for consequence in ids
            .into_iter()
            .filter_map(crate::settings_registry::app_consequence)
        {
            match consequence {
                crate::settings_registry::AppConsequence::FullscreenMode => {
                    if self.mode().is_fullscreen() {
                        #[cfg(target_os = "windows")]
                        self.request_borderless_fullscreen_rect(ctx);
                    }
                }
                crate::settings_registry::AppConsequence::MasonryItemsPerRow
                | crate::settings_registry::AppConsequence::MasonryItemsPerRowMax => {
                    self.set_masonry_items_per_row(self.config.masonry_items_per_row)
                }
                crate::settings_registry::AppConsequence::AlphaOpaqueFallback => {
                    crate::video_player::set_alpha_opaque_fallback_enabled(
                        self.config.video_alpha_opaque_fallback,
                    )
                }
                crate::settings_registry::AppConsequence::DecodeMegapixels => {
                    crate::image_loader::set_max_decode_megapixels(
                        self.config.max_decode_megapixels,
                    )
                }
                crate::settings_registry::AppConsequence::LargeDecodeThreshold => {
                    crate::image_loader::set_large_decode_threshold_megapixels(
                        self.config.large_decode_threshold_megapixels,
                    )
                }
                crate::settings_registry::AppConsequence::ParallelLargeDecodes => {
                    crate::image_loader::set_parallel_large_decodes(
                        self.config.parallel_large_decodes,
                    )
                }
                crate::settings_registry::AppConsequence::DecodeMemoryGuard => {
                    crate::image_loader::set_memory_guard_enabled(self.config.decode_memory_guard)
                }
                crate::settings_registry::AppConsequence::TextureCacheBudget => {
                    // A lowered limit must release now; evicted indices need their loaded/retry
                    // bookkeeping forgotten or their tiles are never re-requested.
                    let evicted = self.manga_texture_cache.set_max_bytes(
                        crate::manga_loader::texture_cache_budget_bytes(
                            self.config.texture_cache_vram_limit_mb,
                        ),
                    );
                    if !evicted.is_empty() {
                        if let Some(loader) = self.manga_loader.as_mut() {
                            loader.forget_indices(evicted);
                        }
                    }
                }
                crate::settings_registry::AppConsequence::Theme => {
                    ctx.set_theme(self.config.theme.to_egui_theme_preference());
                    ctx.request_repaint();
                }
                crate::settings_registry::AppConsequence::SubtitleFont => {
                    // Starts the face load (or installs a cached one) in the same frame the
                    // family is picked, so the preview and the video follow immediately.
                    self.sync_egui_subtitle_and_cjk_fonts(ctx);
                }
                crate::settings_registry::AppConsequence::InvalidateMetadata => {
                    self.invalidate_for_metadata_change();
                }
            }
        }
    }

    /// Writes the active preset now (pointer released / keyboard edit) or debounces a drag.
    pub(crate) fn finish_settings_edit(&mut self, write_now: bool) {
        if write_now {
            self.settings.save_due_at = None;
            self.config.save();
        } else {
            self.settings.save_due_at = Some(Instant::now() + Duration::from_millis(300));
        }
    }

    /// Loads a preset file into `self.config` starting from clean defaults (preserving runtime
    /// `state_*` fields), applies live app consequences, updates UI mirrors, and persists only
    /// `state.ini` plus an in-place rewrite when legacy bindings migrated (from clean defaults,
    /// never leaked values from the previous preset).
    pub(crate) fn load_preset_into_config(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        path: &std::path::Path,
    ) -> Result<Vec<String>, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|err| format!("Could not load '{}': {err}", path.display()))?;

        let mut next = Config::default();
        next.state_muted = self.config.state_muted;
        next.state_volume = self.config.state_volume;
        next.state_show_breadcrumb_bar = self.config.state_show_breadcrumb_bar;
        next.state_last_update_check_unix = self.config.state_last_update_check_unix;
        let (warnings, migrated) = next.apply_preset_content(&content);
        next.active_preset = Some(name.to_string());
        self.config = next;
        if migrated && !crate::settings_registry::is_builtin(name) {
            let (repaired, _) = crate::settings_registry::rewrite_preset(
                &content,
                &crate::settings_registry::capture(&self.config),
            );
            if repaired != content {
                let _ = std::fs::write(path, repaired);
            }
        }

        self.apply_app_consequences(
            ctx,
            crate::settings_registry::SETTINGS
                .iter()
                .map(|setting| setting.id),
        );
        self.refresh_settings_mirrors();
        self.settings.selected = Some(name.to_string());
        self.load_selected_preset_values();
        self.config.save_state();
        self.settings.save_due_at = None;
        Ok(warnings)
    }

    pub(crate) fn apply_settings_preset_action(
        &mut self,
        ctx: &egui::Context,
        action: SettingsPresetAction,
    ) {
        match action {
            SettingsPresetAction::Load(name) => {
                let Some(path) = self
                    .settings
                    .presets
                    .iter()
                    .find(|entry| entry.name == name)
                    .map(|entry| entry.path.clone())
                else {
                    return;
                };
                match self.load_preset_into_config(ctx, &name, &path) {
                    Ok(warnings) => {
                        if warnings.is_empty() {
                            self.set_settings_status(format!("Loaded preset '{name}'"), false);
                        } else {
                            self.set_settings_status(
                                format!(
                                    "Loaded '{name}' with {} warning(s): {}",
                                    warnings.len(),
                                    warnings.join("; ")
                                ),
                                true,
                            );
                        }
                    }
                    Err(err) => self.set_settings_status(err, true),
                }
            }
            SettingsPresetAction::BeginRename(name) => {
                self.settings.pending_confirm = None;
                self.settings.rename = Some((name.clone(), name));
            }
            SettingsPresetAction::Rename(old, new) => {
                match crate::settings_registry::sanitize_preset_name(&new) {
                    Ok(clean) => {
                        self.settings.rename = None;
                        if clean == old {
                            return;
                        }
                        match crate::settings_registry::rename_preset(&old, &clean) {
                            Ok(()) => {
                                self.settings.selected = Some(clean.clone());
                                // An active preset whose file is renamed must follow the new name,
                                // or the next save would recreate the old file.
                                if self.config.active_preset.as_deref() == Some(old.as_str()) {
                                    self.config.active_preset = Some(clean.clone());
                                    self.config.save_state();
                                }
                                self.refresh_settings_presets();
                                self.set_settings_status(
                                    format!("Renamed '{old}' to '{clean}'"),
                                    false,
                                );
                            }
                            Err(err) => {
                                self.set_settings_status(format!("Could not rename: {err}"), true)
                            }
                        }
                    }
                    Err(err) => self.set_settings_status(err, true),
                }
            }
            SettingsPresetAction::CancelRename => self.settings.rename = None,
            SettingsPresetAction::ConfirmDelete(name) => {
                self.settings.pending_confirm = None;
                match crate::settings_registry::delete_preset(&name) {
                    Ok(()) => {
                        let selected_was_deleted =
                            self.settings.selected.as_deref() == Some(name.as_str());
                        self.refresh_settings_presets();
                        // Deleting the preset that backs the live config must not resurrect it or
                        // overwrite the fallback preset with the deleted preset's values: actually
                        // load the fallback preset into `self.config`.
                        if self.config.active_preset.as_deref() == Some(name.as_str()) {
                            let fallback = self
                                .settings
                                .presets
                                .iter()
                                .find(|entry| !entry.builtin)
                                .cloned()
                                .or_else(|| {
                                    self.settings
                                        .presets
                                        .iter()
                                        .find(|entry| entry.builtin)
                                        .cloned()
                                });
                            if let Some(entry) = fallback {
                                let _ = self.load_preset_into_config(ctx, &entry.name, &entry.path);
                            } else {
                                self.config.active_preset = Some("default".to_string());
                                self.config.save_state();
                            }
                        } else if selected_was_deleted {
                            self.settings.selected = self.config.active_preset.clone();
                            self.load_selected_preset_values();
                        }
                        self.set_settings_status(format!("Deleted preset '{name}'"), false);
                    }
                    Err(err) => self.set_settings_status(format!("Could not delete: {err}"), true),
                }
            }
            SettingsPresetAction::Reset(name) => {
                match crate::settings_registry::reset_preset(&name) {
                    Ok(_) => {
                        if self.config.active_preset.as_deref() == Some(name.as_str()) {
                            let defaults = crate::settings_registry::capture(&Config::default());
                            let _ =
                                crate::settings_registry::apply_values(&mut self.config, &defaults);
                            self.apply_app_consequences(ctx, defaults.iter().map(|(id, _)| *id));
                            self.refresh_settings_mirrors();
                        }
                        self.refresh_settings_presets();
                        self.set_settings_status(
                            format!("Reset preset '{name}' to default settings"),
                            false,
                        );
                    }
                    Err(err) => self.set_settings_status(format!("Could not reset: {err}"), true),
                }
            }
            SettingsPresetAction::Create => {
                let raw = self.settings.new_name.clone();
                match crate::settings_registry::sanitize_preset_name(&raw) {
                    Ok(name) => {
                        if crate::settings_registry::presets_dir()
                            .join(format!("{name}.ini"))
                            .exists()
                        {
                            self.set_settings_status(
                                format!("Preset '{name}' already exists; pick another name."),
                                true,
                            );
                            return;
                        }
                        let values = crate::settings_registry::capture(&self.config);
                        match crate::settings_registry::save_preset(&name, &values) {
                            Ok(_) => {
                                self.settings.new_name.clear();
                                self.config.active_preset = Some(name.clone());
                                self.config.save_state();
                                self.settings.save_due_at = None;
                                self.settings.selected = Some(name.clone());
                                self.refresh_settings_presets();
                                self.set_settings_status(format!("Created preset '{name}'"), false);
                            }
                            Err(err) => self.set_settings_status(
                                format!("Could not create preset: {err}"),
                                true,
                            ),
                        }
                    }
                    Err(err) => self.set_settings_status(err, true),
                }
            }
        }
    }

    /// Row tooltip: help text, ini key, status hint (restart pending / no reader), and the
    /// read-only note when the preset cannot be edited.
    pub(crate) fn settings_row_tooltip(
        setting: &'static crate::settings_registry::Setting,
        read_only: bool,
    ) -> String {
        let mut tooltip = format!("{}\n\nKey: {}", setting.help, setting.key);
        let hint = setting.status_hint();
        if !hint.is_empty() {
            tooltip.push('\n');
            tooltip.push_str(hint);
        }
        if read_only {
            tooltip.push_str("\n\nThe Default preset is read-only: pick another preset to edit.");
        }
        tooltip
    }
}
