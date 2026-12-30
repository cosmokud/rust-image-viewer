//! File stamps, the Windows Ctrl+V poll and the cached-dims memo key.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Cache-invalidation stamp: file size + mtime (secs, nanos since `UNIX_EPOCH`). Follows
/// symlinks; None on stat/modified/duration error. Not a content hash (same size+mtime collides).
pub(crate) fn file_stamp_for_path(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;

    Some(FileStamp {
        size_bytes: metadata.len(),
        modified_secs: duration.as_secs(),
        modified_nanos: duration.subsec_nanos(),
    })
}

/// OS Ctrl+V poll (V + either Ctrl, no Shift/Alt) as focus-independent fallback when egui misses the key; false off Windows.
#[cfg(target_os = "windows")]
pub(crate) fn windows_ctrl_v_shortcut_down() -> bool {
    use winapi::um::winuser::{
        GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RCONTROL, VK_SHIFT,
    };

    pub(crate) const VK_V_KEY: i32 = 0x56;

    // SAFETY: `GetAsyncKeyState` is a user32 FFI taking an integer virtual-key code and returning
    // a SHORT: no pointers, buffers, handles or lifetimes, and every code passed is a valid
    // virtual-key code (`VK_V_KEY` = 0x56 plus winapi VK_* constants). Results are masked to the
    // 0x8000 "key down" bit (low "pressed" bit ignored); safe from any thread, reads async state.
    unsafe {
        let v_down = (GetAsyncKeyState(VK_V_KEY) as u16 & 0x8000) != 0;
        let ctrl_down = (GetAsyncKeyState(VK_CONTROL) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LCONTROL) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RCONTROL) as u16 & 0x8000) != 0;
        let shift_down = (GetAsyncKeyState(VK_SHIFT) as u16 & 0x8000) != 0;
        let alt_down = (GetAsyncKeyState(VK_MENU) as u16 & 0x8000) != 0;

        v_down && ctrl_down && !shift_down && !alt_down
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn windows_ctrl_v_shortcut_down() -> bool {
    false
}

/// Memo for [`ImageViewer::current_image_cached_dimensions`]; only Some hits are stored (`media/dims.rs`), so misses re-query each frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageCachedDimsMemo {
    pub(crate) list_signature: u64,
    pub(crate) index: usize,
    pub(crate) texture_dims: Option<(u32, u32)>,
    pub(crate) value: Option<(u32, u32)>,
}
