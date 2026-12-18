//! Input binding types and their text form.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

impl ImageFilter {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Nearest => "nearest",
            Self::Triangle => "triangle",
            Self::CatmullRom => "catmullrom",
            Self::Gaussian => "gaussian",
            Self::Lanczos3 => "lanczos3",
        }
    }
}

impl TextureFilter {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Nearest => "nearest",
            Self::Linear => "linear",
        }
    }
}

/// Represents all possible input types for shortcuts
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InputBinding {
    // Keyboard keys
    Key(egui::Key),
    // Mouse buttons
    MouseLeft,
    MouseRight,
    MouseMiddle,
    Mouse4,
    Mouse5,
    // Multi-click mouse buttons
    MouseLeftDouble,
    MouseLeftTriple,
    MouseRightDouble,
    MouseRightTriple,
    MouseMiddleDouble,
    MouseMiddleTriple,
    // Scroll wheel
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
    // Scroll wheel with modifiers
    CtrlScrollUp,
    CtrlScrollDown,
    CtrlScrollLeft,
    CtrlScrollRight,
    ShiftScrollUp,
    ShiftScrollDown,
    ShiftScrollLeft,
    ShiftScrollRight,
    // Key modifiers
    KeyWithCtrl(egui::Key),
    KeyWithShift(egui::Key),
    KeyWithAlt(egui::Key),
    /// A key with a modifier combination (e.g. Ctrl+Shift+A). Single modifiers keep
    /// the dedicated `KeyWith*` variants so existing configs and presets stay canonical.
    KeyWithModifiers(egui::Key, ShortcutModifier),
    /// A distinct numpad key (e.g. `numpad1`, `ctrl+numpad_add`) with its modifier
    /// combination; never merged with the main-keyboard key that shares an egui key.
    NumpadKey(NumpadKey, ShortcutModifier),
}

impl InputBinding {
    /// Builds a key binding from a modifier combination, folding single modifiers
    /// into their dedicated variants and an empty set into plain `Key`.
    pub fn key_with_modifiers(key: egui::Key, modifiers: ShortcutModifier) -> Self {
        match (modifiers.ctrl, modifiers.shift, modifiers.alt) {
            (false, false, false) => Self::Key(key),
            (true, false, false) => Self::KeyWithCtrl(key),
            (false, true, false) => Self::KeyWithShift(key),
            (false, false, true) => Self::KeyWithAlt(key),
            _ => Self::KeyWithModifiers(key, modifiers),
        }
    }

    /// Builds a key binding from either a main-keyboard key or a numpad key.
    pub fn shortcut_key_with_modifiers(key: ShortcutKey, modifiers: ShortcutModifier) -> Self {
        match key {
            ShortcutKey::Main(key) => Self::key_with_modifiers(key, modifiers),
            ShortcutKey::Numpad(key) => Self::NumpadKey(key, modifiers),
        }
    }
}

/// A modifier combination held for a shortcut (e.g. Ctrl alone, or Ctrl+Shift).
/// Text form joins the held modifiers with `+` in ctrl/shift/alt order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShortcutModifier {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl ShortcutModifier {
    pub const NONE: Self = Self {
        ctrl: false,
        shift: false,
        alt: false,
    };

    pub const CTRL: Self = Self {
        ctrl: true,
        shift: false,
        alt: false,
    };

    pub fn is_empty(&self) -> bool {
        !self.ctrl && !self.shift && !self.alt
    }

    pub fn as_str(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.alt {
            parts.push("alt");
        }
        parts.join("+")
    }
}

/// Parse an input binding from string
pub fn parse_input_binding(s: &str) -> Option<InputBinding> {
    let s = s.trim().to_lowercase();

    // Split the `+`-joined modifier prefix from the input token. Any order is accepted;
    // the canonical text form always emits ctrl, shift, alt in that order.
    let mut modifiers = ShortcutModifier::NONE;
    let mut base_tokens: Vec<&str> = Vec::new();
    for token in s.split('+').map(str::trim) {
        match token {
            "ctrl" => modifiers.ctrl = true,
            "shift" => modifiers.shift = true,
            "alt" => modifiers.alt = true,
            other => base_tokens.push(other),
        }
    }
    let [base] = base_tokens.as_slice() else {
        return None;
    };

    // Mouse buttons have no modifier variants.
    if modifiers.is_empty() {
        match *base {
            "mouse_left" | "left_click" | "lmb" => return Some(InputBinding::MouseLeft),
            "mouse_right" | "right_click" | "rmb" => return Some(InputBinding::MouseRight),
            "mouse_middle" | "middle_click" | "mmb" => return Some(InputBinding::MouseMiddle),
            "mouse_left_double" | "double_mouse_left" | "double_click_left"
            | "left_double_click" => return Some(InputBinding::MouseLeftDouble),
            "mouse_left_triple" | "triple_mouse_left" | "triple_click_left"
            | "left_triple_click" => return Some(InputBinding::MouseLeftTriple),
            "mouse_right_double" | "double_mouse_right" | "double_click_right"
            | "right_double_click" => return Some(InputBinding::MouseRightDouble),
            "mouse_right_triple" | "triple_mouse_right" | "triple_click_right"
            | "right_triple_click" => return Some(InputBinding::MouseRightTriple),
            "mouse_middle_double"
            | "double_mouse_middle"
            | "double_click_middle"
            | "middle_double_click" => return Some(InputBinding::MouseMiddleDouble),
            "mouse_middle_triple"
            | "triple_mouse_middle"
            | "triple_click_middle"
            | "middle_triple_click" => return Some(InputBinding::MouseMiddleTriple),
            "mouse4" | "mouse_4" | "xbutton1" => return Some(InputBinding::Mouse4),
            "mouse5" | "mouse_5" | "xbutton2" => return Some(InputBinding::Mouse5),
            _ => {}
        }
    }

    // Scroll wheel bindings accept no modifier, ctrl, or shift.
    let scroll = match *base {
        "scroll_up" | "wheel_up" => Some((
            InputBinding::ScrollUp,
            InputBinding::CtrlScrollUp,
            InputBinding::ShiftScrollUp,
        )),
        "scroll_down" | "wheel_down" => Some((
            InputBinding::ScrollDown,
            InputBinding::CtrlScrollDown,
            InputBinding::ShiftScrollDown,
        )),
        "scroll_left" | "wheel_left" => Some((
            InputBinding::ScrollLeft,
            InputBinding::CtrlScrollLeft,
            InputBinding::ShiftScrollLeft,
        )),
        "scroll_right" | "wheel_right" => Some((
            InputBinding::ScrollRight,
            InputBinding::CtrlScrollRight,
            InputBinding::ShiftScrollRight,
        )),
        _ => None,
    };
    if let Some((plain, ctrl, shift)) = scroll {
        return match (modifiers.ctrl, modifiers.shift, modifiers.alt) {
            (false, false, false) => Some(plain),
            (true, false, false) => Some(ctrl),
            (false, true, false) => Some(shift),
            _ => None,
        };
    }

    // Distinct numpad keys use their own physical tokens (`numpad1`, `numpad_enter`, ...).
    if let Some(numpad) = parse_numpad_key(base) {
        return Some(InputBinding::NumpadKey(numpad, modifiers));
    }

    // Regular key, optionally with a modifier combination.
    parse_key(base).map(|key| InputBinding::key_with_modifiers(key, modifiers))
}

pub(crate) fn is_strip_item_open_binding(binding: &InputBinding) -> bool {
    matches!(
        binding,
        InputBinding::MouseRight
            | InputBinding::MouseMiddle
            | InputBinding::MouseRightDouble
            | InputBinding::MouseRightTriple
            | InputBinding::MouseMiddleDouble
            | InputBinding::MouseMiddleTriple
            | InputBinding::Key(_)
            | InputBinding::KeyWithCtrl(_)
            | InputBinding::KeyWithShift(_)
            | InputBinding::KeyWithAlt(_)
            | InputBinding::KeyWithModifiers(_, _)
            | InputBinding::NumpadKey(_, _)
    )
}

impl VideoSeekPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Adaptive => "adaptive",
            Self::Accurate => "accurate",
            Self::Keyframe => "keyframe",
        }
    }
}

impl MangaVirtualizationBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Linear => "linear",
            Self::RTree => "rtree",
        }
    }
}

impl StartupWindowMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Floating => "floating",
            Self::Fullscreen => "fullscreen",
        }
    }
}

impl FullscreenMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Borderless => "borderless",
            Self::Windowed => "windowed",
        }
    }
}

impl WindowTitlePathMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::FullPath => "true",
            Self::Filename => "false",
        }
    }
}

impl CopyPathSeparator {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ForwardSlash => "forward_slash",
            Self::Native => "native",
        }
    }
}

impl UiTheme {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

impl SubtitleFontFamily {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::SansSerif => "sans_serif",
            Self::CleanSans => "clean_sans",
            Self::WideSans => "wide_sans",
            Self::Serif => "serif",
            Self::Monospace => "monospace",
        }
    }
}

impl SubtitleTextEdge {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Shadow => "shadow",
            Self::Outline => "outline",
        }
    }
}
