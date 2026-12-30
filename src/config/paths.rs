//! Config/state file names (directories live in `io`/`settings_registry`).

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Test-only view of the embedded default preset template.
#[cfg(test)]
pub(crate) const DEFAULT_CONFIG_TEMPLATE: &str = include_str!("../../assets/presets/default.ini");

/// Legacy config file name checked first by `migrate_legacy_config_in_dirs`.
pub(crate) const CONFIG_FILE_NAME: &str = "config.ini";

/// Runtime state file (`Config::load` reads it; `save_state` writes it); never a preset.
pub(crate) const STATE_FILE_NAME: &str = "state.ini";

/// Name of the auto-created working preset (a byte copy of `default.ini`).
pub(crate) const USER_PRESET_NAME: &str = "user";

/// Older legacy config names checked after `CONFIG_FILE_NAME`.
pub(crate) const LEGACY_CONFIG_FILE_NAME: &str = "rust-image-viewer-config.ini";

pub(crate) const LEGACY_SETTINGS_FILE_NAME: &str = "setting.ini";

#[cfg(test)]
pub(crate) fn default_config_ini() -> &'static str {
    DEFAULT_CONFIG_TEMPLATE
}
