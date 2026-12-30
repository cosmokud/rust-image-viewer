//! Locating, loading, saving and the state file round-trip.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

impl Config {
    /// Config directory: `app_dirs::app_config_dir()` on Windows (AppData/Roaming); on Unix
    /// `$XDG_CONFIG_HOME` else `~/.config`; falls back to the exe dir or `.` when unavailable.
    /// The directory is created if missing.
    pub(crate) fn config_dir() -> PathBuf {
        let config_dir = if cfg!(target_os = "windows") {
            app_dirs::app_config_dir().unwrap_or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|p| p.join(app_dirs::APP_DIR_NAME)))
                    .unwrap_or_else(|| PathBuf::from(".").join(app_dirs::APP_DIR_NAME))
            })
        } else {
            // Unix: $XDG_CONFIG_HOME, else ~/.config, else "."; APP_DIR_NAME is appended below.
            let base_dir = std::env::var("XDG_CONFIG_HOME")
                .ok()
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var("HOME")
                        .ok()
                        .map(|h| PathBuf::from(h).join(".config"))
                })
                .unwrap_or_else(|| PathBuf::from("."));
            base_dir.join(app_dirs::APP_DIR_NAME)
        };

        let _ = fs::create_dir_all(&config_dir);

        config_dir
    }

    /// Path of `state.ini`: runtime `[State]` plus the active preset name (never stored in presets).
    pub fn state_path() -> PathBuf {
        Self::config_dir().join(STATE_FILE_NAME)
    }

    /// Path of the active preset file (`presets/<name>.ini`), when one is loaded.
    pub fn active_preset_path(&self) -> Option<PathBuf> {
        self.active_preset
            .as_deref()
            .map(crate::settings_registry::preset_path)
    }

    /// Loads the active preset (`presets/<name>.ini`).
    ///
    /// Order: one-shot legacy `config.ini` migration, then the preset remembered in `state.ini`
    /// if valid and present, else the first non-built-in preset, else `user.ini` created as an
    /// exact byte copy of `default.ini`.
    pub fn load() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::load_from_dirs(
            &Self::config_dir(),
            &crate::settings_registry::presets_dir(),
            exe_dir.as_deref(),
        )
    }

    pub(crate) fn load_from_dirs(
        config_dir: &Path,
        presets_dir: &Path,
        exe_dir: Option<&Path>,
    ) -> Self {
        let _ = fs::create_dir_all(config_dir);
        let _ = crate::settings_registry::ensure_builtin_presets_in(presets_dir);
        Self::migrate_legacy_config_in_dirs(config_dir, presets_dir, exe_dir);

        let state_path = config_dir.join(STATE_FILE_NAME);
        let state = Self::read_state_file_from_path(&state_path);
        let mut config = Self::default();
        let active =
            Self::resolve_active_preset_in_dir(presets_dir, state.active_preset.as_deref());
        let active_path = presets_dir.join(format!("{active}.ini"));
        if let Ok(content) = fs::read_to_string(&active_path) {
            // Apply values and legacy migrations before repairing the file so the
            // rewritten preset persists the migrated bindings and new keys.
            let _ = config.apply_preset_content(&content);
            // User presets are repaired in place (values clamped, unknown keys disabled,
            // missing keys appended); built-in presets are not rewritten here.
            if !crate::settings_registry::is_builtin(&active) {
                let (repaired, _) = crate::settings_registry::rewrite_preset(
                    &content,
                    &crate::settings_registry::capture(&config),
                );
                if repaired != content {
                    let _ = fs::write(&active_path, repaired);
                }
            }
        }
        config.active_preset = Some(active);
        if let Some(muted) = state.muted {
            config.state_muted = muted;
        }
        if let Some(volume) = state.volume {
            if volume.is_finite() {
                config.state_volume = volume.clamp(0.0, 1.0);
            }
        }
        if let Some(show_breadcrumb_bar) = state.show_breadcrumb_bar {
            config.state_show_breadcrumb_bar = show_breadcrumb_bar;
        }
        if let Some(unix) = state.last_update_check_unix {
            config.state_last_update_check_unix = Some(unix);
        }
        let _ = Self::write_state_file_to_path(
            &state_path,
            config.active_preset.as_deref(),
            config.state_muted,
            config.state_volume,
            config.state_show_breadcrumb_bar,
            config.state_last_update_check_unix,
        );
        config
    }

    /// Returns the remembered name if valid and its file exists; otherwise the first non-built-in
    /// preset, creating `user.ini` from `default.ini` when none exists.
    pub(crate) fn resolve_active_preset_in_dir(
        presets_dir: &Path,
        remembered: Option<&str>,
    ) -> String {
        if let Some(name) = remembered {
            let valid = crate::settings_registry::is_builtin(name)
                || crate::settings_registry::sanitize_preset_name(name).is_ok();
            if valid && presets_dir.join(format!("{name}.ini")).exists() {
                return name.to_string();
            }
        }
        crate::settings_registry::ensure_user_preset_in(presets_dir)
            .unwrap_or_else(|_| USER_PRESET_NAME.to_string())
    }

    fn find_legacy_config_in_dir(dir: &Path) -> Option<PathBuf> {
        for name in [
            CONFIG_FILE_NAME,
            LEGACY_CONFIG_FILE_NAME,
            LEGACY_SETTINGS_FILE_NAME,
        ] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn next_non_clobbering_legacy_preset_name(presets_dir: &Path) -> String {
        if !presets_dir.join("legacy.ini").exists() {
            return "legacy".to_string();
        }
        let mut index = 2usize;
        loop {
            let candidate = format!("legacy-{index}");
            if !presets_dir.join(format!("{candidate}.ini")).exists() {
                return candidate;
            }
            index += 1;
        }
    }

    /// One-shot migration from the deprecated `config.ini` (and older `rust-image-viewer-config.ini`
    /// / `setting.ini` names).
    ///
    /// Checks `config_dir` first; only checks `exe_dir` when both `presets/user.ini` and
    /// `state.ini` are absent (first launch from a legacy portable/exe-adjacent install), reading
    /// that file in place. Non-default legacy values are rendered into `user.ini` (or the next
    /// free `legacy*.ini` when `user.ini` already exists).
    ///
    /// If reading fails, bails out without deleting the file. Existing `user.ini` and existing
    /// `state.ini` values are never clobbered.
    pub(crate) fn migrate_legacy_config_in_dirs(
        config_dir: &Path,
        presets_dir: &Path,
        exe_dir: Option<&Path>,
    ) {
        let state_path = config_dir.join(STATE_FILE_NAME);
        let user_path = presets_dir.join(format!("{USER_PRESET_NAME}.ini"));

        let legacy_path = Self::find_legacy_config_in_dir(config_dir).or_else(|| {
            if !user_path.exists() && !state_path.exists() {
                exe_dir.and_then(Self::find_legacy_config_in_dir)
            } else {
                None
            }
        });

        let Some(legacy_path) = legacy_path else {
            return;
        };

        // Bail out safely if unreadable: never treat a read failure as empty or delete the file.
        let Ok(raw_content) = fs::read_to_string(&legacy_path) else {
            return;
        };

        let (content, _) = strip_legacy_config_version_tag(&raw_content);
        let legacy = Self::parse_ini(content.as_ref());
        let legacy_values = crate::settings_registry::capture(&legacy);
        let differs = legacy_values != crate::settings_registry::capture(&Self::default());

        let state_existed = state_path.exists();
        let user_existed = user_path.exists();

        if !user_existed {
            if differs {
                let rendered = crate::settings_registry::render_preset(
                    USER_PRESET_NAME,
                    false,
                    &legacy_values,
                );
                let _ = fs::create_dir_all(presets_dir);
                if fs::write(&user_path, rendered).is_err() {
                    return;
                }
            }

            if !state_existed {
                let active = if differs {
                    Some(USER_PRESET_NAME)
                } else {
                    None
                };
                let _ = Self::write_state_file_to_path(
                    &state_path,
                    active,
                    legacy.state_muted,
                    legacy.state_volume,
                    legacy.state_show_breadcrumb_bar,
                    None,
                );
            } else if differs {
                let existing = Self::read_state_file_from_path(&state_path);
                let defaults = Self::default();
                let _ = Self::write_state_file_to_path(
                    &state_path,
                    Some(USER_PRESET_NAME),
                    existing.muted.unwrap_or(defaults.state_muted),
                    existing.volume.unwrap_or(defaults.state_volume),
                    existing
                        .show_breadcrumb_bar
                        .unwrap_or(defaults.state_show_breadcrumb_bar),
                    existing.last_update_check_unix,
                );
            }
        } else {
            // `user.ini` already exists: never clobber it, never force `active_preset = user`,
            // and never overwrite an existing `state.ini`.
            if differs {
                let _ = fs::create_dir_all(presets_dir);
                let preset_name = Self::next_non_clobbering_legacy_preset_name(presets_dir);
                let rendered =
                    crate::settings_registry::render_preset(&preset_name, false, &legacy_values);
                if fs::write(presets_dir.join(format!("{preset_name}.ini")), rendered).is_err() {
                    return;
                }
            }
            if !state_existed {
                let _ = Self::write_state_file_to_path(
                    &state_path,
                    None,
                    legacy.state_muted,
                    legacy.state_volume,
                    legacy.state_show_breadcrumb_bar,
                    None,
                );
            }
        }

        // Best-effort removal (exe-adjacent files in read-only dirs may fail; because `state.ini`
        // now exists, exe-dir migration will not re-trigger on subsequent launches).
        let _ = fs::remove_file(&legacy_path);
    }

    /// Tolerant `state.ini` reader: strips a leading BOM, skips comments/blank/`[section]` lines,
    /// matches keys case-insensitively; missing or invalid values stay `None`.
    pub(crate) fn read_state_file_from_path(path: &Path) -> StateFile {
        let mut state = StateFile::default();
        let Ok(content) = fs::read_to_string(path) else {
            return state;
        };
        let content = content.trim_start_matches('\u{feff}');
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty()
                || line.starts_with(';')
                || line.starts_with('#')
                || line.starts_with('[')
            {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "active_preset" => {
                    if !value.is_empty() {
                        state.active_preset = Some(value.to_string());
                    }
                }
                "muted_state" => state.muted = parse_bool(value),
                "volume_state" => {
                    state.volume = value
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map(|v| v.clamp(0.0, 1.0));
                }
                "show_breadcrumb_bar" => state.show_breadcrumb_bar = parse_bool(value),
                "last_update_check_unix" => {
                    state.last_update_check_unix = value.parse::<u64>().ok()
                }
                _ => {}
            }
        }
        state
    }

    pub(crate) fn write_state_file(
        active_preset: Option<&str>,
        muted: bool,
        volume: f64,
        show_breadcrumb_bar: bool,
        last_update_check_unix: Option<u64>,
    ) -> std::io::Result<()> {
        Self::write_state_file_to_path(
            &Self::state_path(),
            active_preset,
            muted,
            volume,
            show_breadcrumb_bar,
            last_update_check_unix,
        )
    }

    pub(crate) fn write_state_file_to_path(
        path: &Path,
        active_preset: Option<&str>,
        muted: bool,
        volume: f64,
        show_breadcrumb_bar: bool,
        last_update_check_unix: Option<u64>,
    ) -> std::io::Result<()> {
        // Non-finite volume writes as 0.0; finite values clamp to 0.0..=1.0.
        // `read_state_file_from_path` is the reader counterpart.
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut content = String::with_capacity(256);
        content.push_str("; rust-image-viewer runtime state (not a preset)\n");
        content.push_str("[State]\n");
        if let Some(name) = active_preset {
            content.push_str(&format!("active_preset = {name}\n"));
        }
        content.push_str(&format!("muted_state = {}\n", bool_to_ini(muted)));
        content.push_str(&format!(
            "volume_state = {}\n",
            format_with_optional_trailing_zero_f64(volume)
        ));
        content.push_str(&format!(
            "show_breadcrumb_bar = {}\n",
            bool_to_ini(show_breadcrumb_bar)
        ));
        if let Some(unix) = last_update_check_unix {
            content.push_str(&format!("last_update_check_unix = {unix}\n"));
        }
        fs::write(path, content)
    }

    /// Persists `[State]` and the active preset name into `state.ini`.
    pub fn save_state(&self) {
        let _ = Self::write_state_file(
            self.active_preset.as_deref(),
            self.state_muted,
            self.state_volume,
            self.state_show_breadcrumb_bar,
            self.state_last_update_check_unix,
        );
    }

    /// Saves the live settings into the active preset file and refreshes `state.ini`.
    ///
    /// The write is surgical: existing lines keep their comments and ordering, only value text
    /// changes, unknown keys are commented out with a reason and missing keys are appended.
    /// A built-in preset (read-only `Default`) is never written.
    pub fn save(&self) {
        if let Some(name) = self.active_preset.as_deref() {
            if !crate::settings_registry::is_builtin(name) {
                let values = crate::settings_registry::capture(self);
                let _ = crate::settings_registry::save_preset(name, &values);
            }
        }
        self.save_state();
    }

    /// Idle-time maintenance alias of `save()`: repairs the active preset on disk and refreshes `state.ini`.
    pub fn sync_disk_file_with_template(&self) {
        self.save();
    }

    pub(crate) fn action_bindings_csv(&self, action: Action) -> String {
        self.action_bindings
            .get(&action)
            .map(|bindings| {
                bindings
                    .iter()
                    .map(binding_to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    }

    /// Check if an input matches a specific action
    pub fn is_action(&self, input: &InputBinding, action: Action) -> bool {
        self.action_bindings
            .get(&action)
            .is_some_and(|bindings| bindings.contains(input))
    }

    /// Get all bindings for an action
    pub fn get_bindings(&self, action: Action) -> Vec<InputBinding> {
        self.action_bindings
            .get(&action)
            .cloned()
            .unwrap_or_default()
    }

    pub fn action_uses_binding(&self, action: Action, binding: &InputBinding) -> bool {
        self.is_action(binding, action)
    }

    pub fn update_video_state(&mut self, muted: bool, volume: f64) {
        self.state_muted = muted;
        if volume.is_finite() {
            self.state_volume = volume.clamp(0.0, 1.0);
        }
    }
}
