//! INI section identities and the lookup into the legacy alias table (`INI_ALIASES` in `ini_aliases`).

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Legacy `config.ini` section: gates which alias spellings are accepted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IniSection {
    Settings,
    Image,
    Video,
    Performance,
    Shortcuts,
    State,
    Other,
}

impl IniSection {
    /// Case-insensitive header match; legacy aliases (`quality`/`image_quality`/`filters`
    /// -> `Performance`, `video_state` -> `State`) map onto the canonical sections.
    pub(crate) fn of(name: &str) -> Self {
        let name = name.trim();
        if name.eq_ignore_ascii_case("shortcuts") {
            Self::Shortcuts
        } else if name.eq_ignore_ascii_case("settings") {
            Self::Settings
        } else if name.eq_ignore_ascii_case("image") {
            Self::Image
        } else if name.eq_ignore_ascii_case("video") {
            Self::Video
        } else if name.eq_ignore_ascii_case("quality")
            || name.eq_ignore_ascii_case("performance")
            || name.eq_ignore_ascii_case("image_quality")
            || name.eq_ignore_ascii_case("filters")
        {
            Self::Performance
        } else if name.eq_ignore_ascii_case("state") || name.eq_ignore_ascii_case("video_state") {
            Self::State
        } else {
            Self::Other
        }
    }
}

/// Returns the registry key for the first `INI_ALIASES` row matching `section` and `key`.
/// `key` must already be lowercased by the caller; matching is exact.
pub(crate) fn alias_target(section: IniSection, key: &str) -> Option<&'static str> {
    INI_ALIASES
        .iter()
        .find(|(sec, keys, _)| *sec == section && keys.iter().any(|alias| *alias == key))
        .map(|(_, _, target)| *target)
}
