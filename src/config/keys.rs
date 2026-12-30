//! Key vocabulary: `egui::Key` parsing, distinct physical numpad keys, and `ShortcutKey`.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use crate::settings_registry::{self, SETTINGS};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Numpad keys that share an `egui::Key` with their main-keyboard counterpart.
///
/// egui merges `Numpad0` into `Num0`, `NumpadEnter` into `Enter`, etc., so the
/// shortcut layer keeps the physical numpad key separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NumpadKey {
    Num0,
    Num1,
    Num2,
    Num3,
    Num4,
    Num5,
    Num6,
    Num7,
    Num8,
    Num9,
    Add,
    Subtract,
    Multiply,
    Divide,
    Decimal,
    Comma,
    Equal,
    Enter,
}

impl NumpadKey {
    pub const ALL: [Self; 18] = [
        Self::Num0,
        Self::Num1,
        Self::Num2,
        Self::Num3,
        Self::Num4,
        Self::Num5,
        Self::Num6,
        Self::Num7,
        Self::Num8,
        Self::Num9,
        Self::Add,
        Self::Subtract,
        Self::Multiply,
        Self::Divide,
        Self::Decimal,
        Self::Comma,
        Self::Equal,
        Self::Enter,
    ];

    /// Bit position in the physical numpad state masks.
    pub fn index(self) -> u32 {
        match self {
            Self::Num0 => 0,
            Self::Num1 => 1,
            Self::Num2 => 2,
            Self::Num3 => 3,
            Self::Num4 => 4,
            Self::Num5 => 5,
            Self::Num6 => 6,
            Self::Num7 => 7,
            Self::Num8 => 8,
            Self::Num9 => 9,
            Self::Add => 10,
            Self::Subtract => 11,
            Self::Multiply => 12,
            Self::Divide => 13,
            Self::Decimal => 14,
            Self::Comma => 15,
            Self::Equal => 16,
            Self::Enter => 17,
        }
    }

    pub fn bit_mask(self) -> u32 {
        1 << self.index()
    }

    /// Canonical preset/config spelling. Distinct from the main-keyboard
    /// `num0`-`num9` aliases accepted by `parse_key`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Num0 => "numpad0",
            Self::Num1 => "numpad1",
            Self::Num2 => "numpad2",
            Self::Num3 => "numpad3",
            Self::Num4 => "numpad4",
            Self::Num5 => "numpad5",
            Self::Num6 => "numpad6",
            Self::Num7 => "numpad7",
            Self::Num8 => "numpad8",
            Self::Num9 => "numpad9",
            Self::Add => "numpad_add",
            Self::Subtract => "numpad_subtract",
            Self::Multiply => "numpad_multiply",
            Self::Divide => "numpad_divide",
            Self::Decimal => "numpad_decimal",
            Self::Comma => "numpad_comma",
            Self::Equal => "numpad_equal",
            Self::Enter => "numpad_enter",
        }
    }

    pub fn help_label(self) -> &'static str {
        match self {
            Self::Num0 => "Numpad 0",
            Self::Num1 => "Numpad 1",
            Self::Num2 => "Numpad 2",
            Self::Num3 => "Numpad 3",
            Self::Num4 => "Numpad 4",
            Self::Num5 => "Numpad 5",
            Self::Num6 => "Numpad 6",
            Self::Num7 => "Numpad 7",
            Self::Num8 => "Numpad 8",
            Self::Num9 => "Numpad 9",
            Self::Add => "Numpad +",
            Self::Subtract => "Numpad -",
            Self::Multiply => "Numpad *",
            Self::Divide => "Numpad /",
            Self::Decimal => "Numpad .",
            Self::Comma => "Numpad ,",
            Self::Equal => "Numpad =",
            Self::Enter => "Numpad Enter",
        }
    }

    /// The egui key the numpad key produces with NumLock on; `Multiply` has none (`None`).
    pub fn main_egui_key(self) -> Option<egui::Key> {
        Some(match self {
            Self::Num0 => egui::Key::Num0,
            Self::Num1 => egui::Key::Num1,
            Self::Num2 => egui::Key::Num2,
            Self::Num3 => egui::Key::Num3,
            Self::Num4 => egui::Key::Num4,
            Self::Num5 => egui::Key::Num5,
            Self::Num6 => egui::Key::Num6,
            Self::Num7 => egui::Key::Num7,
            Self::Num8 => egui::Key::Num8,
            Self::Num9 => egui::Key::Num9,
            Self::Add => egui::Key::Plus,
            Self::Subtract => egui::Key::Minus,
            Self::Multiply => return None,
            Self::Divide => egui::Key::Slash,
            Self::Decimal => egui::Key::Period,
            Self::Comma => egui::Key::Comma,
            Self::Equal => egui::Key::Equals,
            Self::Enter => egui::Key::Enter,
        })
    }

    /// The egui key with NumLock off (navigation mode); keys without a navigation meaning fall
    /// back to `main_egui_key`.
    pub fn numlock_off_egui_key(self) -> Option<egui::Key> {
        Some(match self {
            Self::Num0 => egui::Key::Insert,
            Self::Num1 => egui::Key::End,
            Self::Num2 => egui::Key::ArrowDown,
            Self::Num3 => egui::Key::PageDown,
            Self::Num4 => egui::Key::ArrowLeft,
            Self::Num5 => egui::Key::Clear,
            Self::Num6 => egui::Key::ArrowRight,
            Self::Num7 => egui::Key::Home,
            Self::Num8 => egui::Key::ArrowUp,
            Self::Num9 => egui::Key::PageUp,
            Self::Decimal => egui::Key::Delete,
            _ => return self.main_egui_key(),
        })
    }

    /// Whether the main-keyboard `key` may have come from this numpad key.
    pub fn matches_egui_key(self, key: egui::Key) -> bool {
        self.main_egui_key() == Some(key) || self.numlock_off_egui_key() == Some(key)
    }
}

/// Parses a numpad token (`numpad1`, `numpad_enter`, `kpenter`, ...). Case and separators
/// (`_`, `-`, space) are ignored; modifier prefixes are stripped by the caller.
pub(crate) fn parse_numpad_key(s: &str) -> Option<NumpadKey> {
    let compact: String = s
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != '_' && *c != '-' && *c != ' ')
        .collect();
    Some(match compact.as_str() {
        "numpad0" | "kp0" => NumpadKey::Num0,
        "numpad1" | "kp1" => NumpadKey::Num1,
        "numpad2" | "kp2" => NumpadKey::Num2,
        "numpad3" | "kp3" => NumpadKey::Num3,
        "numpad4" | "kp4" => NumpadKey::Num4,
        "numpad5" | "kp5" => NumpadKey::Num5,
        "numpad6" | "kp6" => NumpadKey::Num6,
        "numpad7" | "kp7" => NumpadKey::Num7,
        "numpad8" | "kp8" => NumpadKey::Num8,
        "numpad9" | "kp9" => NumpadKey::Num9,
        "numpadadd" | "numpadplus" | "kpadd" | "kpplus" => NumpadKey::Add,
        "numpadsubtract" | "numpadsub" | "numpadminus" | "kpsubtract" | "kpsub" | "kpminus" => {
            NumpadKey::Subtract
        }
        "numpadmultiply" | "numpadmul" | "numpadstar" | "kpmultiply" | "kpmul" | "kpstar" => {
            NumpadKey::Multiply
        }
        "numpaddivide" | "numpaddiv" | "kpdivide" | "kpdiv" => NumpadKey::Divide,
        "numpaddecimal" | "numpaddec" | "numpadperiod" | "numpaddot" | "kpdecimal" | "kpdec"
        | "kpperiod" => NumpadKey::Decimal,
        "numpadcomma" | "kpcomma" => NumpadKey::Comma,
        "numpadequal" | "numpadequals" | "kpequal" | "kpequals" => NumpadKey::Equal,
        "numpadenter" | "numpadreturn" | "kpenter" | "kpret" => NumpadKey::Enter,
        _ => return None,
    })
}

/// A single key shortcut: a main-keyboard key or a distinct numpad key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutKey {
    Main(egui::Key),
    Numpad(NumpadKey),
}

impl ShortcutKey {
    pub const fn main(key: egui::Key) -> Self {
        Self::Main(key)
    }

    pub const fn numpad(key: NumpadKey) -> Self {
        Self::Numpad(key)
    }

    /// Tries a numpad token first, then a main-keyboard key (`parse_key`).
    pub fn parse(s: &str) -> Option<Self> {
        parse_numpad_key(s)
            .map(Self::numpad)
            .or_else(|| parse_key(s).map(Self::main))
    }
}

/// Case-insensitive main-keyboard key parser; does not trim or parse modifiers (callers do).
pub(crate) fn parse_key(s: &str) -> Option<egui::Key> {
    match s.to_lowercase().as_str() {
        // Letters
        "a" => Some(egui::Key::A),
        "b" => Some(egui::Key::B),
        "c" => Some(egui::Key::C),
        "d" => Some(egui::Key::D),
        "e" => Some(egui::Key::E),
        "f" => Some(egui::Key::F),
        "g" => Some(egui::Key::G),
        "h" => Some(egui::Key::H),
        "i" => Some(egui::Key::I),
        "j" => Some(egui::Key::J),
        "k" => Some(egui::Key::K),
        "l" => Some(egui::Key::L),
        "m" => Some(egui::Key::M),
        "n" => Some(egui::Key::N),
        "o" => Some(egui::Key::O),
        "p" => Some(egui::Key::P),
        "q" => Some(egui::Key::Q),
        "r" => Some(egui::Key::R),
        "s" => Some(egui::Key::S),
        "t" => Some(egui::Key::T),
        "u" => Some(egui::Key::U),
        "v" => Some(egui::Key::V),
        "w" => Some(egui::Key::W),
        "x" => Some(egui::Key::X),
        "y" => Some(egui::Key::Y),
        "z" => Some(egui::Key::Z),
        // Numbers
        "0" | "num0" => Some(egui::Key::Num0),
        "1" | "num1" => Some(egui::Key::Num1),
        "2" | "num2" => Some(egui::Key::Num2),
        "3" | "num3" => Some(egui::Key::Num3),
        "4" | "num4" => Some(egui::Key::Num4),
        "5" | "num5" => Some(egui::Key::Num5),
        "6" | "num6" => Some(egui::Key::Num6),
        "7" | "num7" => Some(egui::Key::Num7),
        "8" | "num8" => Some(egui::Key::Num8),
        "9" | "num9" => Some(egui::Key::Num9),
        // Function keys
        "f1" => Some(egui::Key::F1),
        "f2" => Some(egui::Key::F2),
        "f3" => Some(egui::Key::F3),
        "f4" => Some(egui::Key::F4),
        "f5" => Some(egui::Key::F5),
        "f6" => Some(egui::Key::F6),
        "f7" => Some(egui::Key::F7),
        "f8" => Some(egui::Key::F8),
        "f9" => Some(egui::Key::F9),
        "f10" => Some(egui::Key::F10),
        "f11" => Some(egui::Key::F11),
        "f12" => Some(egui::Key::F12),
        // Macro keys (macro software / extra keyboard buttons send F13-F24)
        "f13" => Some(egui::Key::F13),
        "f14" => Some(egui::Key::F14),
        "f15" => Some(egui::Key::F15),
        "f16" => Some(egui::Key::F16),
        "f17" => Some(egui::Key::F17),
        "f18" => Some(egui::Key::F18),
        "f19" => Some(egui::Key::F19),
        "f20" => Some(egui::Key::F20),
        "f21" => Some(egui::Key::F21),
        "f22" => Some(egui::Key::F22),
        "f23" => Some(egui::Key::F23),
        "f24" => Some(egui::Key::F24),
        // Arrow keys
        "left" | "arrow_left" | "arrowleft" => Some(egui::Key::ArrowLeft),
        "right" | "arrow_right" | "arrowright" => Some(egui::Key::ArrowRight),
        "up" | "arrow_up" | "arrowup" => Some(egui::Key::ArrowUp),
        "down" | "arrow_down" | "arrowdown" => Some(egui::Key::ArrowDown),
        // Special keys
        "escape" | "esc" => Some(egui::Key::Escape),
        "enter" | "return" => Some(egui::Key::Enter),
        "space" | "spacebar" => Some(egui::Key::Space),
        "tab" => Some(egui::Key::Tab),
        "backspace" => Some(egui::Key::Backspace),
        "delete" | "del" => Some(egui::Key::Delete),
        "insert" | "ins" => Some(egui::Key::Insert),
        "home" => Some(egui::Key::Home),
        "end" => Some(egui::Key::End),
        "pageup" | "page_up" => Some(egui::Key::PageUp),
        "pagedown" | "page_down" => Some(egui::Key::PageDown),
        // Punctuation (`plus` is an accepted legacy alias for `Equals`)
        "minus" | "-" => Some(egui::Key::Minus),
        "plus" | "=" | "equals" => Some(egui::Key::Equals),
        _ => None,
    }
}
