//! Binding list text round-trip helpers.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Comma-separated list -> deduped bindings in first-seen order. Invalid tokens are silently
/// skipped (legacy INI tolerance; the registry's `set_text` rejects them instead).
pub(crate) fn parse_binding_list(value: &str) -> Vec<InputBinding> {
    let mut bindings = Vec::new();

    for binding_str in value.split(',') {
        let trimmed = binding_str.trim();
        if let Some(binding) = parse_input_binding(trimmed) {
            if !bindings.contains(&binding) {
                bindings.push(binding);
            }
        }
    }

    bindings
}

/// Canonical text form: modifiers in ctrl/shift/alt order, keys as lowercase `Debug`.
/// Empty modifier sets collapse to the bare token (`NumpadKey` always carries a modifier
/// struct, so this is what keeps plain `numpad1` round-tripping).
pub(crate) fn binding_to_string(binding: &InputBinding) -> String {
    match binding {
        InputBinding::Key(key) => key_to_string(key),
        InputBinding::MouseLeft => "mouse_left".to_string(),
        InputBinding::MouseRight => "mouse_right".to_string(),
        InputBinding::MouseMiddle => "mouse_middle".to_string(),
        InputBinding::MouseLeftDouble => "mouse_left_double".to_string(),
        InputBinding::MouseLeftTriple => "mouse_left_triple".to_string(),
        InputBinding::MouseRightDouble => "mouse_right_double".to_string(),
        InputBinding::MouseRightTriple => "mouse_right_triple".to_string(),
        InputBinding::MouseMiddleDouble => "mouse_middle_double".to_string(),
        InputBinding::MouseMiddleTriple => "mouse_middle_triple".to_string(),
        InputBinding::MouseWithModifiers(gesture, modifiers) => {
            if modifiers.is_empty() {
                gesture.as_str().to_string()
            } else {
                format!("{}+{}", modifiers.as_str(), gesture.as_str())
            }
        }
        InputBinding::Mouse4 => "mouse4".to_string(),
        InputBinding::Mouse5 => "mouse5".to_string(),
        InputBinding::ScrollUp => "scroll_up".to_string(),
        InputBinding::ScrollDown => "scroll_down".to_string(),
        InputBinding::ScrollLeft => "scroll_left".to_string(),
        InputBinding::ScrollRight => "scroll_right".to_string(),
        InputBinding::CtrlScrollUp => "ctrl+scroll_up".to_string(),
        InputBinding::CtrlScrollDown => "ctrl+scroll_down".to_string(),
        InputBinding::CtrlScrollLeft => "ctrl+scroll_left".to_string(),
        InputBinding::CtrlScrollRight => "ctrl+scroll_right".to_string(),
        InputBinding::ShiftScrollUp => "shift+scroll_up".to_string(),
        InputBinding::ShiftScrollDown => "shift+scroll_down".to_string(),
        InputBinding::ShiftScrollLeft => "shift+scroll_left".to_string(),
        InputBinding::ShiftScrollRight => "shift+scroll_right".to_string(),
        InputBinding::ScrollWithModifiers(direction, modifiers) => {
            if modifiers.is_empty() {
                direction.as_str().to_string()
            } else {
                format!("{}+{}", modifiers.as_str(), direction.as_str())
            }
        }
        InputBinding::KeyWithCtrl(key) => format!("ctrl+{}", key_to_string(key)),
        InputBinding::KeyWithShift(key) => format!("shift+{}", key_to_string(key)),
        InputBinding::KeyWithAlt(key) => format!("alt+{}", key_to_string(key)),
        InputBinding::KeyWithModifiers(key, modifiers) => {
            format!("{}+{}", modifiers.as_str(), key_to_string(key))
        }
        InputBinding::NumpadKey(key, modifiers) => {
            if modifiers.is_empty() {
                numpad_key_to_string(*key)
            } else {
                format!("{}+{}", modifiers.as_str(), numpad_key_to_string(*key))
            }
        }
    }
}

pub(crate) fn optional_binding_to_string(binding: Option<&InputBinding>) -> String {
    binding
        .map(binding_to_string)
        .unwrap_or_else(|| "none".to_string())
}

pub(crate) fn optional_mark_key_to_string(key: Option<&ShortcutKey>) -> String {
    key.map(shortcut_key_to_string)
        .unwrap_or_else(|| "none".to_string())
}

pub(crate) fn optional_shortcut_modifier_to_string(modifier: Option<&ShortcutModifier>) -> String {
    modifier
        .map(|modifier| modifier.as_str())
        .unwrap_or_else(|| "none".to_string())
}

/// `Debug` lowercased must stay inside `parse_key`'s vocabulary for round-trips; keys whose
/// egui name `parse_key` lacks (e.g. Comma/Period/Slash) would not parse back.
pub(crate) fn key_to_string(key: &egui::Key) -> String {
    format!("{:?}", key).to_lowercase()
}

pub(crate) fn numpad_key_to_string(key: NumpadKey) -> String {
    key.as_str().to_string()
}

pub(crate) fn shortcut_key_to_string(key: &ShortcutKey) -> String {
    match key {
        ShortcutKey::Main(key) => key_to_string(key),
        ShortcutKey::Numpad(key) => numpad_key_to_string(*key),
    }
}

pub(crate) fn bool_to_ini(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}
