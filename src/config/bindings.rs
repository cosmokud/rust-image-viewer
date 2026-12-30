//! Input binding model (keys, mouse, wheel, modifiers) and its canonical text form.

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

/// A mouse click gesture without modifiers: which button and how many clicks.
/// Plain clicks keep the dedicated `InputBinding::Mouse*` variants; a non-empty
/// modifier combination lives in `InputBinding::MouseWithModifiers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseGesture {
    Left,
    Right,
    Middle,
    LeftDouble,
    LeftTriple,
    RightDouble,
    RightTriple,
    MiddleDouble,
    MiddleTriple,
    Mouse4,
    Mouse5,
}

impl MouseGesture {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "mouse_left",
            Self::Right => "mouse_right",
            Self::Middle => "mouse_middle",
            Self::LeftDouble => "mouse_left_double",
            Self::LeftTriple => "mouse_left_triple",
            Self::RightDouble => "mouse_right_double",
            Self::RightTriple => "mouse_right_triple",
            Self::MiddleDouble => "mouse_middle_double",
            Self::MiddleTriple => "mouse_middle_triple",
            Self::Mouse4 => "mouse4",
            Self::Mouse5 => "mouse5",
        }
    }

    /// Human-readable label used in the shortcuts help overlay.
    pub fn help_label(self) -> &'static str {
        match self {
            Self::Left => "Left Click",
            Self::Right => "Right Click",
            Self::Middle => "Middle Click",
            Self::LeftDouble => "Left Double Click",
            Self::LeftTriple => "Left Triple Click",
            Self::RightDouble => "Right Double Click",
            Self::RightTriple => "Right Triple Click",
            Self::MiddleDouble => "Middle Double Click",
            Self::MiddleTriple => "Middle Triple Click",
            Self::Mouse4 => "Mouse 4",
            Self::Mouse5 => "Mouse 5",
        }
    }

    /// Pointer button this gesture watches.
    pub fn pointer_button(self) -> egui::PointerButton {
        match self {
            Self::Left | Self::LeftDouble | Self::LeftTriple => egui::PointerButton::Primary,
            Self::Right | Self::RightDouble | Self::RightTriple => egui::PointerButton::Secondary,
            Self::Middle | Self::MiddleDouble | Self::MiddleTriple => egui::PointerButton::Middle,
            Self::Mouse4 => egui::PointerButton::Extra1,
            Self::Mouse5 => egui::PointerButton::Extra2,
        }
    }

    /// Click count: 1 = single, 2 = double click, 3 = triple click.
    pub fn click_count(self) -> u8 {
        match self {
            Self::Left | Self::Right | Self::Middle | Self::Mouse4 | Self::Mouse5 => 1,
            Self::LeftDouble | Self::RightDouble | Self::MiddleDouble => 2,
            Self::LeftTriple | Self::RightTriple | Self::MiddleTriple => 3,
        }
    }
}

/// A mouse wheel direction without modifiers. Plain, Ctrl-only and Shift-only wheel bindings
/// keep the dedicated `Scroll*`/`CtrlScroll*`/`ShiftScroll*` variants; Alt-only and
/// multi-modifier combinations live in `InputBinding::ScrollWithModifiers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl ScrollDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Up => "scroll_up",
            Self::Down => "scroll_down",
            Self::Left => "scroll_left",
            Self::Right => "scroll_right",
        }
    }

    /// Human-readable label used in the shortcuts help overlay.
    pub fn help_label(self) -> &'static str {
        match self {
            Self::Up => "Wheel Up",
            Self::Down => "Wheel Down",
            Self::Left => "Wheel Left",
            Self::Right => "Wheel Right",
        }
    }
}

/// All shortcut input bindings; the builders below fold combinations into canonical variants.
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
    /// A mouse click with a held modifier combination (e.g. Ctrl+left click,
    /// Shift+middle triple click). Plain clicks keep the dedicated `Mouse*` variants.
    MouseWithModifiers(MouseGesture, ShortcutModifier),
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
    /// A wheel scroll with a held modifier combination that has no dedicated
    /// variant (e.g. Alt+wheel, Ctrl+Shift+wheel, Ctrl+Shift+Alt+wheel).
    ScrollWithModifiers(ScrollDirection, ShortcutModifier),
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

    /// Builds a wheel binding from a direction and modifier combination, folding no modifier,
    /// Ctrl-only, or Shift-only into the dedicated `Scroll*`/`CtrlScroll*`/`ShiftScroll*` variants.
    pub fn scroll_with_modifiers(direction: ScrollDirection, modifiers: ShortcutModifier) -> Self {
        match (modifiers.ctrl, modifiers.shift, modifiers.alt) {
            (false, false, false) => match direction {
                ScrollDirection::Up => Self::ScrollUp,
                ScrollDirection::Down => Self::ScrollDown,
                ScrollDirection::Left => Self::ScrollLeft,
                ScrollDirection::Right => Self::ScrollRight,
            },
            (true, false, false) => match direction {
                ScrollDirection::Up => Self::CtrlScrollUp,
                ScrollDirection::Down => Self::CtrlScrollDown,
                ScrollDirection::Left => Self::CtrlScrollLeft,
                ScrollDirection::Right => Self::CtrlScrollRight,
            },
            (false, true, false) => match direction {
                ScrollDirection::Up => Self::ShiftScrollUp,
                ScrollDirection::Down => Self::ShiftScrollDown,
                ScrollDirection::Left => Self::ShiftScrollLeft,
                ScrollDirection::Right => Self::ShiftScrollRight,
            },
            _ => Self::ScrollWithModifiers(direction, modifiers),
        }
    }

    /// Builds a mouse binding from a gesture and modifier combination, folding an
    /// empty modifier set into the dedicated plain `Mouse*` variants.
    pub fn mouse_with_modifiers(gesture: MouseGesture, modifiers: ShortcutModifier) -> Self {
        if !modifiers.is_empty() {
            return Self::MouseWithModifiers(gesture, modifiers);
        }
        match gesture {
            MouseGesture::Left => Self::MouseLeft,
            MouseGesture::Right => Self::MouseRight,
            MouseGesture::Middle => Self::MouseMiddle,
            MouseGesture::LeftDouble => Self::MouseLeftDouble,
            MouseGesture::LeftTriple => Self::MouseLeftTriple,
            MouseGesture::RightDouble => Self::MouseRightDouble,
            MouseGesture::RightTriple => Self::MouseRightTriple,
            MouseGesture::MiddleDouble => Self::MouseMiddleDouble,
            MouseGesture::MiddleTriple => Self::MouseMiddleTriple,
            MouseGesture::Mouse4 => Self::Mouse4,
            MouseGesture::Mouse5 => Self::Mouse5,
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

    pub const SHIFT: Self = Self {
        ctrl: false,
        shift: true,
        alt: false,
    };

    pub fn is_empty(&self) -> bool {
        !self.ctrl && !self.shift && !self.alt
    }

    /// Combines two modifier snapshots (logical OR). While capturing a modifier-row
    /// combo, releasing keys one at a time must not shrink the recorded combination,
    /// so each frame's held set is unioned into the peak set seen during the hold.
    pub fn union(self, other: Self) -> Self {
        Self {
            ctrl: self.ctrl || other.ctrl,
            shift: self.shift || other.shift,
            alt: self.alt || other.alt,
        }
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

/// Parses one binding token: lowercased/trimmed, `+`-separated ctrl/shift/alt modifiers in any
/// position plus exactly one base token (key, mouse gesture, wheel direction, or numpad key).
pub fn parse_input_binding(s: &str) -> Option<InputBinding> {
    let s = s.trim().to_lowercase();

    // Split on `+` and collect ctrl/shift/alt tokens from any position; exactly one
    // non-modifier base token must remain. Canonical output order is ctrl, shift, alt.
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

    // Mouse buttons: plain clicks keep their dedicated variants, while held
    // ctrl/shift/alt combinations record `MouseWithModifiers` (e.g. `ctrl+mouse_left`,
    // `shift+mouse_middle_triple`).
    if let Some(gesture) = parse_mouse_gesture(base) {
        return Some(InputBinding::mouse_with_modifiers(gesture, modifiers));
    }

    // Scroll wheel bindings take any ctrl/shift/alt combination; plain, Ctrl-only and
    // Shift-only keep their dedicated variants while the rest use
    // `ScrollWithModifiers` (e.g. `alt+scroll_up`, `ctrl+shift+scroll_up`).
    let scroll_direction = match *base {
        "scroll_up" | "wheel_up" => Some(ScrollDirection::Up),
        "scroll_down" | "wheel_down" => Some(ScrollDirection::Down),
        "scroll_left" | "wheel_left" => Some(ScrollDirection::Left),
        "scroll_right" | "wheel_right" => Some(ScrollDirection::Right),
        _ => None,
    };
    if let Some(direction) = scroll_direction {
        return Some(InputBinding::scroll_with_modifiers(direction, modifiers));
    }

    // Distinct numpad keys use their own physical tokens (`numpad1`, `numpad_enter`, ...).
    if let Some(numpad) = parse_numpad_key(base) {
        return Some(InputBinding::NumpadKey(numpad, modifiers));
    }

    // Regular key, optionally with a modifier combination.
    parse_key(base).map(|key| InputBinding::key_with_modifiers(key, modifiers))
}

/// Parses a mouse token (button plus optional single/double/triple click) into its
/// gesture. Modifier prefixes are handled by the caller.
fn parse_mouse_gesture(base: &str) -> Option<MouseGesture> {
    Some(match base {
        "mouse_left" | "left_click" | "lmb" => MouseGesture::Left,
        "mouse_right" | "right_click" | "rmb" => MouseGesture::Right,
        "mouse_middle" | "middle_click" | "mmb" => MouseGesture::Middle,
        "mouse_left_double" | "double_mouse_left" | "double_click_left" | "left_double_click" => {
            MouseGesture::LeftDouble
        }
        "mouse_left_triple" | "triple_mouse_left" | "triple_click_left" | "left_triple_click" => {
            MouseGesture::LeftTriple
        }
        "mouse_right_double" | "double_mouse_right" | "double_click_right"
        | "right_double_click" => MouseGesture::RightDouble,
        "mouse_right_triple" | "triple_mouse_right" | "triple_click_right"
        | "right_triple_click" => MouseGesture::RightTriple,
        "mouse_middle_double"
        | "double_mouse_middle"
        | "double_click_middle"
        | "middle_double_click" => MouseGesture::MiddleDouble,
        "mouse_middle_triple"
        | "triple_mouse_middle"
        | "triple_click_middle"
        | "middle_triple_click" => MouseGesture::MiddleTriple,
        "mouse4" | "mouse_4" | "xbutton1" => MouseGesture::Mouse4,
        "mouse5" | "mouse_5" | "xbutton2" => MouseGesture::Mouse5,
        _ => return None,
    })
}

/// Gate for legacy strip/masonry "click item to open" keys: right/middle mouse gestures
/// (with or without modifiers) or any key binding; left-click and wheel are rejected so
/// pan/zoom defaults stay unambiguous.
pub(crate) fn is_strip_item_open_binding(binding: &InputBinding) -> bool {
    if let InputBinding::MouseWithModifiers(gesture, _) = binding {
        return matches!(
            gesture,
            MouseGesture::Right
                | MouseGesture::Middle
                | MouseGesture::RightDouble
                | MouseGesture::RightTriple
                | MouseGesture::MiddleDouble
                | MouseGesture::MiddleTriple
        );
    }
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
    // Canonical INI spellings keep the legacy boolean `true`/`false` for FullPath/Filename.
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
