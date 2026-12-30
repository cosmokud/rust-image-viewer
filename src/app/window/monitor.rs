//! Monitor size/DPI/work-area queries.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

/// Primary monitor size in physical pixels (`GetSystemMetrics`; non-Windows stub 1920x1080).
#[cfg(target_os = "windows")]
pub(crate) fn get_primary_monitor_size() -> egui::Vec2 {
    use winapi::um::winuser::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    // SAFETY: `GetSystemMetrics` is a pure index query with no pointers;
    // SM_CXSCREEN/SM_CYSCREEN return the primary screen dimensions in pixels.
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN) as f32;
        let height = GetSystemMetrics(SM_CYSCREEN) as f32;
        egui::Vec2::new(width, height)
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn get_primary_monitor_size() -> egui::Vec2 {
    egui::Vec2::new(1920.0, 1080.0)
}

/// Windows reports monitor metrics and cursor positions in physical pixels, while every egui
/// window coordinate is a logical point. Divide physical metrics by this factor before using
/// them as window geometry, or the floating window ends up oversized on a 125%/150%/200%
/// display and its title-bar buttons (including Close) land off screen. Returns 1.0 when the
/// screen DC or DPI query fails; clamps to 0.5..=4.0.
#[cfg(target_os = "windows")]
pub(crate) fn system_dpi_scale_factor() -> f32 {
    use winapi::um::wingdi::{GetDeviceCaps, LOGPIXELSY};
    use winapi::um::winuser::{GetDC, ReleaseDC};

    // SAFETY: `GetDC(null)` borrows the screen DC (null-checked below) and every non-null path
    // releases it with `ReleaseDC(null, hdc)`; `GetDeviceCaps` only reads the DC's LOGPIXELSY.
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return 1.0;
        }
        let dpi = GetDeviceCaps(hdc, LOGPIXELSY);
        ReleaseDC(std::ptr::null_mut(), hdc);
        if dpi > 0 {
            (dpi as f32 / 96.0).clamp(0.5, 4.0)
        } else {
            1.0
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub(crate) fn system_dpi_scale_factor() -> f32 {
    1.0
}

/// Primary monitor size in egui logical points (the space window geometry uses).
#[cfg(target_os = "windows")]
pub(crate) fn get_primary_monitor_size_points() -> egui::Vec2 {
    let scale = system_dpi_scale_factor();
    let physical = get_primary_monitor_size();
    egui::Vec2::new(physical.x / scale, physical.y / scale)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn get_primary_monitor_size_points() -> egui::Vec2 {
    get_primary_monitor_size()
}

/// Work area (desktop minus taskbar) of the monitor containing `anchor`, in logical points.
/// `anchor` is in egui viewport points; `scale` is `Context::pixels_per_point` (invalid -> 1.0).
#[cfg(target_os = "windows")]
pub(crate) fn monitor_work_area_points_at(anchor: egui::Pos2, scale: f32) -> Option<egui::Rect> {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    let scale = if scale.is_finite() && scale > 0.01 {
        scale
    } else {
        1.0
    };

    // SAFETY: `MonitorFromPoint` takes the POINT by value; `GetMonitorInfoW` writes into the
    // zeroed `MONITORINFO` whose `cbSize` is set to `size_of::<MONITORINFO>()`, and both the
    // non-null monitor handle and the call result are checked before reading `rcWork`.
    unsafe {
        let point = POINT {
            x: (anchor.x * scale).round() as i32,
            y: (anchor.y * scale).round() as i32,
        };
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return None;
        }

        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }

        let work = info.rcWork;
        Some(egui::Rect::from_min_max(
            egui::pos2(work.left as f32 / scale, work.top as f32 / scale),
            egui::pos2(work.right as f32 / scale, work.bottom as f32 / scale),
        ))
    }
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub(crate) fn monitor_work_area_points_at(_anchor: egui::Pos2, _scale: f32) -> Option<egui::Rect> {
    None
}

/// Refresh rate (Hz) of the current display device, or `None` on failure or outside 24..=1000 Hz.
#[cfg(target_os = "windows")]
pub(crate) fn get_primary_monitor_refresh_hz() -> Option<f32> {
    use std::mem::{size_of, zeroed};
    use std::ptr::null;
    use winapi::um::wingdi::DEVMODEW;
    use winapi::um::winuser::{EnumDisplaySettingsW, ENUM_CURRENT_SETTINGS};

    // SAFETY: `dev_mode` is a zeroed DEVMODEW with `dmSize` set; `EnumDisplaySettingsW` writes
    // into that caller-owned struct (a null device name selects the current display device) and
    // its return value is checked before reading `dmDisplayFrequency`.
    unsafe {
        let mut dev_mode: DEVMODEW = zeroed();
        dev_mode.dmSize = size_of::<DEVMODEW>() as u16;

        if EnumDisplaySettingsW(null(), ENUM_CURRENT_SETTINGS, &mut dev_mode) == 0 {
            return None;
        }

        let hz = dev_mode.dmDisplayFrequency as f32;
        if hz.is_finite() && (24.0..=1000.0).contains(&hz) {
            Some(hz)
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn get_primary_monitor_refresh_hz() -> Option<f32> {
    None
}

/// Refresh rate (Hz) of the monitor currently hosting `hwnd`, falling back to the primary display.
#[cfg(target_os = "windows")]
pub(crate) fn get_monitor_refresh_hz_for_hwnd(hwnd: isize) -> Option<f32> {
    use std::mem::{size_of, zeroed};
    use winapi::shared::windef::HWND;
    use winapi::um::wingdi::DEVMODEW;
    use winapi::um::winuser::{
        EnumDisplaySettingsW, GetMonitorInfoW, IsWindow, MonitorFromWindow, ENUM_CURRENT_SETTINGS,
        MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    };

    let hwnd = hwnd as HWND;
    if !hwnd.is_null() {
        // SAFETY: `IsWindow` validates the handle before `MonitorFromWindow`; `info` is a zeroed
        // `MONITORINFOEXW` with `cbSize` set to its full size (the cast to `*mut MONITORINFO` is
        // the documented prefix layout), `szDevice` is NUL-terminated by the API, and `dev_mode`
        // has `dmSize` set before `EnumDisplaySettingsW` writes into it.
        unsafe {
            if IsWindow(hwnd) != 0 {
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                if !monitor.is_null() {
                    let mut info: MONITORINFOEXW = zeroed();
                    info.cbSize = size_of::<MONITORINFOEXW>() as u32;
                    if GetMonitorInfoW(
                        monitor,
                        (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>(),
                    ) != 0
                    {
                        let mut dev_mode: DEVMODEW = zeroed();
                        dev_mode.dmSize = size_of::<DEVMODEW>() as u16;
                        if EnumDisplaySettingsW(
                            info.szDevice.as_ptr(),
                            ENUM_CURRENT_SETTINGS,
                            &mut dev_mode,
                        ) != 0
                        {
                            let hz = dev_mode.dmDisplayFrequency as f32;
                            if hz.is_finite() && (24.0..=1000.0).contains(&hz) {
                                return Some(hz);
                            }
                        }
                    }
                }
            }
        }
    }

    get_primary_monitor_refresh_hz()
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn get_monitor_refresh_hz_for_hwnd(_hwnd: isize) -> Option<f32> {
    get_primary_monitor_refresh_hz()
}

/// Global cursor position in physical screen pixels (`GetCursorPos`), independent of window
/// position and egui's frame delay; `None` on failure.
#[cfg(target_os = "windows")]
pub(crate) fn get_global_cursor_pos() -> Option<egui::Pos2> {
    use winapi::shared::windef::POINT;
    use winapi::um::winuser::GetCursorPos;

    // SAFETY: `GetCursorPos` writes at most one POINT into the live stack `point`; the return
    // value is checked before reading x/y.
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) != 0 {
            Some(egui::pos2(point.x as f32, point.y as f32))
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn get_global_cursor_pos() -> Option<egui::Pos2> {
    // Non-Windows: None lets callers take their fallback path (egui pointer / StartDrag).
    None
}

/// Win32 virtual-key codes (`VK_LBUTTON`..=`VK_XBUTTON2`) accepted by `global_mouse_button_down`.
pub(crate) const GLOBAL_MOUSE_LEFT: u32 = 0x01;

pub(crate) const GLOBAL_MOUSE_RIGHT: u32 = 0x02;

pub(crate) const GLOBAL_MOUSE_MIDDLE: u32 = 0x04;

pub(crate) const GLOBAL_MOUSE_EXTRA1: u32 = 0x05;

pub(crate) const GLOBAL_MOUSE_EXTRA2: u32 = 0x06;

/// Is `button` (a Win32 virtual-key code: `GLOBAL_MOUSE_*`, or VK_F13..VK_F24 for the settings
/// macro-key probe) still physically held? High bit 0x8000; unlike egui's pointer state it
/// survives the cursor leaving the window and sees macro input winit drops.
#[cfg(target_os = "windows")]
pub(crate) fn global_mouse_button_down(button: u32) -> bool {
    use winapi::um::winuser::GetAsyncKeyState;

    // SAFETY: `GetAsyncKeyState` takes the virtual-key code by value and returns a status SHORT;
    // it has no pointer or handle preconditions.
    unsafe { (GetAsyncKeyState(button as i32) as u16 & 0x8000) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn global_mouse_button_down(_button: u32) -> bool {
    // Non-Windows: false, so callers OR with egui's pointer state (see `input/bindings.rs`).
    false
}
