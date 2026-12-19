//! Physical numpad key state.
//!
//! egui maps winit's numpad keys onto the same `egui::Key` as their
//! main-keyboard counterparts (`NumpadEnter` -> `Enter`, `Numpad1` -> `Num1`),
//! so shortcut matching cannot tell them apart from `InputState` alone. The
//! Windows keyboard hook records the physical numpad keys per frame; this
//! snapshot is what the shortcut layer queries alongside egui's key state.

#![allow(unused_imports)]

use crate::prelude::*;

/// Numpad keys pressed, released, or held during the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NumpadInputState {
    /// Newly pressed this frame.
    pub(crate) pressed: u32,
    /// Released this frame.
    pub(crate) released: u32,
    /// Physically held at the frame snapshot.
    pub(crate) down: u32,
}

impl NumpadInputState {
    pub(crate) fn pressed(&self, key: NumpadKey) -> bool {
        self.pressed & key.bit_mask() != 0
    }

    pub(crate) fn down(&self, key: NumpadKey) -> bool {
        self.down & key.bit_mask() != 0
    }

    pub(crate) fn newly_pressed(&self) -> impl Iterator<Item = NumpadKey> + '_ {
        NumpadKey::ALL
            .into_iter()
            .filter(move |key| self.pressed(*key))
    }
}

pub(crate) fn take_system_numpad_state() -> NumpadInputState {
    #[cfg(target_os = "windows")]
    {
        return crate::windows_env::take_numpad_input_state();
    }
    #[cfg(not(target_os = "windows"))]
    {
        NumpadInputState::default()
    }
}
