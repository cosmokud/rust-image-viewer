//! The setting vocabulary: tabs, kinds, controls, values, and one setting's metadata.

#![allow(unused_imports)]

use super::*;

use crate::config::{
    optional_binding_to_string, optional_mark_key_to_string, optional_shortcut_modifier_to_string,
    parse_binding_list, parse_bool, parse_optional_binding, parse_optional_mark_key,
    parse_optional_shortcut_modifier, parse_rgb_triplet, Action, Config, ImageFilter,
    MangaVirtualizationBackend, StartupWindowMode, TextureFilter, VideoSeekPolicy,
    WindowTitlePathMode,
};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Appearance,
    ZoomScroll,
    Motion,
    Autoscroll,
    Window,
    Files,
    Image,
    Video,
    Performance,
    Shortcuts,
}

/// Whether a changed value takes effect immediately or needs an app restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applies {
    Live,
    Restart,
}

#[derive(Clone, Copy, Debug)]
pub enum SettingKind {
    Bool,
    /// `min`/`max` bound the slider and, unless `slider_only`, clamp written values. `slider_only`
    /// keeps the slider on `min..=max` but clamps values only to `hard_min` (the high end
    /// saturates in the field's integer type), so typed or INI values above `max` are honoured.
    Int {
        min: u64,
        max: u64,
        slider_only: bool,
        hard_min: u64,
    },
    Float {
        min: f64,
        max: f64,
        decimals: usize,
    },
    Enum {
        values: &'static [&'static str],
    },
    Rgb,
    Key,
    Modifier,
    Binding,
    BindingList,
}

/// What the settings dialog draws for one row; the dialog dispatches on this, not `SettingKind`.
#[derive(Clone, Copy, Debug)]
pub enum RowControl {
    Slider { min: f64, max: f64, decimals: usize },
    Toggle,
    Choice(&'static [&'static str]),
    RgbText,
    KeyText,
    ModifierText,
    BindingText,
    BindingListText,
}

/// App-side effects a registry write must trigger; `apply_app_consequences` is the only matcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppConsequence {
    FullscreenMode,
    MasonryItemsPerRow,
    MasonryItemsPerRowMax,
    AlphaOpaqueFallback,
    DecodeMegapixels,
    ParallelLargeDecodes,
    LargeDecodeThreshold,
    DecodeMemoryGuard,
    TextureCacheBudget,
    Theme,
    SubtitleFont,
    /// A `metadata_*` toggle changed: re-probe and reload under the new standards.
    InvalidateMetadata,
}

/// Raw INI spelling for `Enum`/`Rgb`/`Key`/`Modifier`/`Binding`/`BindingList`; `muted_by_default`
/// is always `Text` (`true`/`false`/`remember`), `default_volume` only for `remember` else `Num`.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingValue {
    Bool(bool),
    Num(f64),
    Text(String),
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub id: usize,
    pub key: &'static str,
    pub tab: SettingsTab,
    pub label: &'static str,
    pub group: &'static str,
    pub help: &'static str,
    pub kind: SettingKind,
    pub applies: Applies,
    pub unused: bool,
    pub action: Option<Action>,
}

impl Setting {
    pub fn control(&self) -> RowControl {
        match self.kind {
            SettingKind::Bool => RowControl::Toggle,
            SettingKind::Int { min, max, .. } => RowControl::Slider {
                min: min as f64,
                max: max as f64,
                decimals: 0,
            },
            SettingKind::Float { min, max, decimals } => RowControl::Slider { min, max, decimals },
            SettingKind::Enum { values } => RowControl::Choice(values),
            SettingKind::Rgb => RowControl::RgbText,
            SettingKind::Key => RowControl::KeyText,
            SettingKind::Modifier => RowControl::ModifierText,
            SettingKind::Binding => RowControl::BindingText,
            SettingKind::BindingList => RowControl::BindingListText,
        }
    }

    /// Digits shown for numeric rows; `0` renders integer text (`default_volume` hardcodes 2).
    pub fn decimals(&self) -> usize {
        if self.key == "default_volume" {
            return 2;
        }
        match self.kind {
            SettingKind::Float { decimals, .. } => decimals,
            _ => 0,
        }
    }

    /// True when the integer range is slider-only: the slider stops at `max`, while the number
    /// box is unbounded above and `config.ini`/presets may set any value (floored at `hard_min`).
    pub fn slider_only(&self) -> bool {
        matches!(
            self.kind,
            SettingKind::Int {
                slider_only: true,
                ..
            }
        )
    }

    /// Suffix the settings row tooltip appends: unused warning, else restart note, else "" (live).
    pub fn status_hint(&self) -> &'static str {
        if self.unused {
            return "No reader: changing this has no effect.";
        }
        match self.applies {
            Applies::Restart => "Restart required: takes effect on the next launch.",
            Applies::Live => "",
        }
    }
}
