//! Win32 layered zoom stage (`WS_EX_LAYERED` + `UpdateLayeredWindow`) for zero-flicker floating
//! zoom. All rects are physical pixels; owned by the UI thread.

#![cfg(target_os = "windows")]

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::Duration;

use winapi::shared::minwindef::{LPARAM, LRESULT, UINT, WPARAM};
use winapi::shared::windef::{HBITMAP, HDC, HGDIOBJ, HWND, POINT, RECT, SIZE};
use winapi::um::wingdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use winapi::um::winuser::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetDoubleClickTime, GetForegroundWindow, GetKeyState, GetSystemMetrics, GetWindow,
    GetWindowLongPtrW, LoadCursorW, RegisterClassExW, SetCursor, SetForegroundWindow, SetWindowPos,
    ShowWindow, UpdateLayeredWindow, CS_DBLCLKS, GWL_EXSTYLE, GW_HWNDPREV, HWND_NOTOPMOST,
    HWND_TOP, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, MK_CONTROL, MK_SHIFT, SM_CXDOUBLECLK,
    SM_CYDOUBLECLK, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    VK_CONTROL, VK_MENU, VK_SHIFT, WM_DPICHANGED, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, XBUTTON1, XBUTTON2,
};

use crate::app::{ZoomStageModifiers, ZoomStageMouseEvent};

const ZOOM_STAGE_CLASS: &str = "RustImageViewerZoomStage";
static REGISTER_CLASS: Once = Once::new();

/// Armed while floating zoom stage owns wheel input (Travelling, Settling, or eligible idle floating mode).
static ZOOM_CAPTURE_ARMED: AtomicBool = AtomicBool::new(false);
/// True only while a `FloatingZoomSession` is actively running (`Travelling` or `Settling`).
static ZOOM_SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Whether Ctrl+wheel should also be captured as zoom notches.
static ZOOM_CAPTURE_CTRL_WHEEL: AtomicBool = AtomicBool::new(false);
/// Signed raw Win32 wheel delta (120 = 1 notch) accumulated from both `zoom_hwnd` and `main_hwnd`.
static ZOOM_WHEEL_DELTA: AtomicI32 = AtomicI32::new(0);
/// Packed physical screen `(x, y)` cursor position from the latest `WM_MOUSEWHEEL` (`x` low 32, `y` high 32).
static ZOOM_WHEEL_CURSOR: AtomicU64 = AtomicU64::new(0);
static ZOOM_WHEEL_CURSOR_VALID: AtomicBool = AtomicBool::new(false);
/// Set on button press/double-click over `zoom_hwnd`, a non-captured modifier wheel during a
/// session, or focus loss, to trigger immediate settle/handoff.
static ZOOM_INTERRUPT: AtomicBool = AtomicBool::new(false);
/// Ordered, 64-entry-capped (oldest dropped) queue of mouse events from `zoom_stage_wndproc`
/// awaiting reveal handoff.
static PENDING_MOUSE_EVENTS: Mutex<VecDeque<ZoomStageMouseEvent>> = Mutex::new(VecDeque::new());
/// Cloned `egui::Context` so WndProc hooks can wake an idle winit/eframe loop immediately.
static EGUI_CTX: Mutex<Option<egui::Context>> = Mutex::new(None);

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn register_egui_ctx(ctx: &egui::Context) {
    let mut guard = EGUI_CTX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        *guard = Some(ctx.clone());
    }
}

pub fn clear_egui_ctx() {
    let mut guard = EGUI_CTX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
}

fn request_egui_repaint() {
    if let Ok(guard) = EGUI_CTX.try_lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

/// Wakes an idle eframe loop immediately (used by covered transition message handlers).
pub fn request_repaint_now() {
    request_egui_repaint();
}

#[cfg(test)]
pub fn is_zoom_capture_armed() -> bool {
    ZOOM_CAPTURE_ARMED.load(Ordering::SeqCst)
}

/// Marks a floating zoom session active; clearing it also drops the `windows_env` settle
/// target rect so later geometry passes stop treating the zoom target as authoritative.
pub fn set_zoom_session_active(active: bool) {
    ZOOM_SESSION_ACTIVE.store(active, Ordering::SeqCst);
    if !active {
        crate::windows_env::set_zoom_settle_target_rect(None);
    }
}

pub fn is_zoom_session_active() -> bool {
    ZOOM_SESSION_ACTIVE.load(Ordering::SeqCst)
}

pub fn signal_interrupt() {
    ZOOM_INTERRUPT.store(true, Ordering::SeqCst);
    request_egui_repaint();
}

pub fn clear_mouse_events() {
    let mut guard = PENDING_MOUSE_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.clear();
}

pub fn drain_mouse_events() -> Vec<ZoomStageMouseEvent> {
    let mut guard = PENDING_MOUSE_EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.drain(..).collect()
}

pub fn double_click_time_and_tolerance(pixels_per_point: f32) -> (Duration, (i32, i32)) {
    let ppp = pixels_per_point.max(0.5);
    let min_tol = (12.0 * ppp).round() as i32;
    // SAFETY: `GetDoubleClickTime`/`GetSystemMetrics` take no pointers or handles and are
    // valid on any thread; `SM_CXDOUBLECLK`/`SM_CYDOUBLECLK` return integer metrics.
    unsafe {
        let ms = GetDoubleClickTime();
        let interval = if ms == 0 {
            Duration::from_millis(500)
        } else {
            Duration::from_millis(u64::from(ms).clamp(500, 1500))
        };
        let half_x = (GetSystemMetrics(SM_CXDOUBLECLK) / 2).max(min_tol).max(12);
        let half_y = (GetSystemMetrics(SM_CYDOUBLECLK) / 2).max(min_tol).max(12);
        (interval, (half_x, half_y))
    }
}

pub fn click_drag_tolerance(pixels_per_point: f32) -> (i32, i32) {
    let tol = ((12.0 * pixels_per_point.max(0.5)).round() as i32).max(12);
    (tol, tol)
}

fn current_modifiers() -> ZoomStageModifiers {
    // SAFETY: `GetKeyState` takes a virtual-key constant and returns a SHORT; called from the
    // stage WndProc/message path on the UI thread that owns this thread's input state.
    unsafe {
        ZoomStageModifiers {
            ctrl: GetKeyState(VK_CONTROL) < 0,
            shift: GetKeyState(VK_SHIFT) < 0,
            alt: GetKeyState(VK_MENU) < 0,
        }
    }
}

fn push_mouse_event(event: ZoomStageMouseEvent, interrupt: bool) {
    {
        let mut guard = PENDING_MOUSE_EVENTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() >= 64 {
            guard.pop_front();
        }
        guard.push_back(event);
    }
    if interrupt {
        signal_interrupt();
    } else {
        request_egui_repaint();
    }
}

/// Arms/disarms wheel capture and stores the Ctrl+wheel flag. Disarming also clears session
/// state, wheel delta/cursor validity, interrupt, and queued mouse events (full cancel path;
/// use `set_zoom_capture_armed_preserving_queues` on reveal/idle sync).
pub fn set_zoom_capture_armed(armed: bool, allow_ctrl_wheel: bool) {
    ZOOM_CAPTURE_CTRL_WHEEL.store(allow_ctrl_wheel, Ordering::SeqCst);
    ZOOM_CAPTURE_ARMED.store(armed, Ordering::SeqCst);
    if !armed {
        ZOOM_SESSION_ACTIVE.store(false, Ordering::SeqCst);
        ZOOM_WHEEL_DELTA.store(0, Ordering::SeqCst);
        ZOOM_WHEEL_CURSOR_VALID.store(false, Ordering::SeqCst);
        ZOOM_INTERRUPT.store(false, Ordering::SeqCst);
        clear_mouse_events();
    }
}

/// Arms or disarms wheel capture WITHOUT discarding any queued wheel deltas or mouse events.
/// Used on reveal and idle floating-mode sync so zero wheel ticks are dropped or leaked into egui.
pub fn set_zoom_capture_armed_preserving_queues(armed: bool, allow_ctrl_wheel: bool) {
    ZOOM_CAPTURE_CTRL_WHEEL.store(allow_ctrl_wheel, Ordering::SeqCst);
    ZOOM_CAPTURE_ARMED.store(armed, Ordering::SeqCst);
}

/// Test helper mirroring the reveal handoff: disarms capture and clears `ZOOM_INTERRUPT` while
/// preserving queued mouse events and wheel deltas for draining after `dwm_flush()` + `hide()`.
#[cfg(test)]
pub fn disarm_zoom_capture_preserving_mouse_events() {
    ZOOM_CAPTURE_CTRL_WHEEL.store(false, Ordering::SeqCst);
    ZOOM_CAPTURE_ARMED.store(false, Ordering::SeqCst);
    ZOOM_INTERRUPT.store(false, Ordering::SeqCst);
}

/// Called from `main_hwnd`'s WndProc hook on `WM_MOUSEWHEEL`.
/// Returns `true` if the wheel message was consumed by the active floating zoom stage.
pub fn try_consume_main_wheel(wparam: WPARAM, lparam: LPARAM) -> bool {
    if !ZOOM_CAPTURE_ARMED.load(Ordering::SeqCst) {
        return false;
    }
    record_wheel_wparam(wparam, lparam)
}

/// Swaps `ZOOM_WHEEL_DELTA` to 0 and returns it with the last packed wheel cursor if valid.
/// Cursor validity stays latched until `set_zoom_capture_armed(false)`.
pub fn take_wheel_delta_and_cursor() -> (i32, Option<(i32, i32)>) {
    let delta = ZOOM_WHEEL_DELTA.swap(0, Ordering::SeqCst);
    let cursor = if ZOOM_WHEEL_CURSOR_VALID.load(Ordering::SeqCst) {
        let packed = ZOOM_WHEEL_CURSOR.load(Ordering::SeqCst);
        Some((packed as u32 as i32, (packed >> 32) as u32 as i32))
    } else {
        None
    };
    (delta, cursor)
}

pub fn cursor_screen_point() -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a live, properly aligned stack `POINT`; `GetCursorPos` writes it on
    // success and its return value is checked before reading.
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

pub fn peek_wheel_delta() -> i32 {
    ZOOM_WHEEL_DELTA.load(Ordering::SeqCst)
}

pub fn take_interrupt() -> bool {
    ZOOM_INTERRUPT.swap(false, Ordering::SeqCst)
}

fn record_wheel_wparam(wparam: WPARAM, lparam: LPARAM) -> bool {
    let keys = wparam & 0xFFFF;
    let ctrl = (keys & MK_CONTROL) != 0;
    let shift = (keys & MK_SHIFT) != 0;
    // SAFETY: `GetKeyState` takes the `VK_MENU` constant and has no pointer/handle preconditions;
    // this runs on the UI thread from the wheel message handlers.
    let alt = unsafe { GetKeyState(VK_MENU) < 0 };
    if shift || alt || (ctrl && !ZOOM_CAPTURE_CTRL_WHEEL.load(Ordering::SeqCst)) {
        if ZOOM_SESSION_ACTIVE.load(Ordering::SeqCst) {
            signal_interrupt();
        }
        return false;
    }
    let delta = ((wparam >> 16) as i16) as i32;
    if delta != 0 {
        // WM_MOUSEWHEEL lparam carries physical screen coordinates (signed 16-bit x, y).
        let x = (lparam & 0xFFFF) as i16 as i32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        let packed = (x as u32 as u64) | ((y as u32 as u64) << 32);
        ZOOM_WHEEL_CURSOR.store(packed, Ordering::SeqCst);
        ZOOM_WHEEL_CURSOR_VALID.store(true, Ordering::SeqCst);
        ZOOM_WHEEL_DELTA.fetch_add(delta, Ordering::SeqCst);
        request_egui_repaint();
    }
    true
}

// SAFETY: Valid `WNDPROC` for the class registered in `ZoomStageWindow::new`: USER32 calls it on
// the UI thread with the live window HWND and message params. The implicit-unsafe body only
// passes constants or nullable handles to Win32 (`LoadCursorW`/`SetCursor`, `GetKeyState`,
// `GetCursorPos`, `DefWindowProcW`) and never dereferences `wparam`/`lparam` as pointers.
unsafe extern "system" fn zoom_stage_wndproc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
            1
        }
        WM_MOUSEWHEEL => {
            if ZOOM_CAPTURE_ARMED.load(Ordering::SeqCst) {
                record_wheel_wparam(wparam, lparam);
            } else {
                request_egui_repaint();
            }
            0
        }
        WM_LBUTTONDOWN => {
            if let Some(screen_pt) = cursor_screen_point() {
                push_mouse_event(
                    ZoomStageMouseEvent::PrimaryDown {
                        screen_pt,
                        modifiers: current_modifiers(),
                    },
                    true,
                );
            } else {
                signal_interrupt();
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some(screen_pt) = cursor_screen_point() {
                push_mouse_event(
                    ZoomStageMouseEvent::PrimaryUp {
                        screen_pt,
                        modifiers: current_modifiers(),
                    },
                    false,
                );
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            if let Some(screen_pt) = cursor_screen_point() {
                push_mouse_event(
                    ZoomStageMouseEvent::PrimaryDoubleClick {
                        screen_pt,
                        modifiers: current_modifiers(),
                    },
                    true,
                );
            } else {
                signal_interrupt();
            }
            0
        }
        WM_RBUTTONDOWN => {
            if let Some(screen_pt) = cursor_screen_point() {
                push_mouse_event(
                    ZoomStageMouseEvent::SecondaryDown {
                        screen_pt,
                        modifiers: current_modifiers(),
                    },
                    true,
                );
            } else {
                signal_interrupt();
            }
            0
        }
        WM_RBUTTONUP => {
            if let Some(screen_pt) = cursor_screen_point() {
                push_mouse_event(
                    ZoomStageMouseEvent::SecondaryUp {
                        screen_pt,
                        modifiers: current_modifiers(),
                    },
                    false,
                );
            }
            0
        }
        WM_MBUTTONDOWN => {
            if let Some(screen_pt) = cursor_screen_point() {
                push_mouse_event(
                    ZoomStageMouseEvent::MiddleDown {
                        screen_pt,
                        modifiers: current_modifiers(),
                    },
                    true,
                );
            } else {
                signal_interrupt();
            }
            0
        }
        WM_MBUTTONUP => {
            push_mouse_event(ZoomStageMouseEvent::MiddleUp, false);
            0
        }
        WM_XBUTTONDOWN => {
            let xbutton = ((wparam >> 16) & 0xFFFF) as u16;
            if let Some(screen_pt) = cursor_screen_point() {
                let modifiers = current_modifiers();
                if xbutton == XBUTTON1 {
                    push_mouse_event(
                        ZoomStageMouseEvent::Extra1Down {
                            screen_pt,
                            modifiers,
                        },
                        true,
                    );
                } else if xbutton == XBUTTON2 {
                    push_mouse_event(
                        ZoomStageMouseEvent::Extra2Down {
                            screen_pt,
                            modifiers,
                        },
                        true,
                    );
                } else {
                    signal_interrupt();
                }
            } else {
                signal_interrupt();
            }
            1
        }
        WM_XBUTTONUP => 1,
        // Stage rects are always placed in physical pixels via `UpdateLayeredWindow`;
        // letting `DefWindowProcW` apply the OS-suggested rect would misplace/resize the
        // stage across mixed-DPI monitors.
        WM_DPICHANGED => 0,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Rounds a requested DIB dimension up to a 256px capacity bucket (minimum 256px) so
/// Phase 1 window resizing reuses the existing kernel `CreateDIBSection` without reallocating.
pub(crate) fn dib_capacity_bucket(dim: u32) -> u32 {
    (dim.saturating_add(255) & !255).max(256)
}

struct DibSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    cap_w: u32,
    cap_h: u32,
}

impl DibSurface {
    fn create(cap_w: u32, cap_h: u32) -> Option<Self> {
        if cap_w == 0 || cap_h == 0 {
            return None;
        }
        // SAFETY: `BITMAPINFO` is a C POD struct of integers; all-zero is valid and `bmiHeader`
        // is fully overwritten immediately below.
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: cap_w as i32,
            biHeight: -(cap_h as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        // SAFETY: cap_w/cap_h are non-zero. `CreateCompatibleDC(NULL)` and null hSection/offset
        // are allowed; `bmi` is a valid 32bpp top-down BITMAPINFO outside the call, and `bits`
        // is a writable stack out-pointer. On success `bits` addresses cap_w*cap_h*4 bytes owned
        // by `bitmap`; on failure every created object is deleted. `SelectObject` stores the old
        // bitmap so `Drop` restores it before deleting the DIB (never deletes a selected bitmap).
        unsafe {
            let mem_dc = CreateCompatibleDC(std::ptr::null_mut());
            if mem_dc.is_null() {
                return None;
            }
            let mut bits: *mut winapi::ctypes::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap as *mut _);
                }
                DeleteDC(mem_dc);
                return None;
            }
            let old_bitmap = SelectObject(mem_dc, bitmap as *mut _);
            Some(Self {
                mem_dc,
                bitmap,
                old_bitmap,
                bits: bits as *mut u8,
                cap_w,
                cap_h,
            })
        }
    }

    fn as_slice_mut(&mut self) -> &mut [u8] {
        let len = self.cap_w as usize * self.cap_h as usize * 4;
        // SAFETY: `self.bits` is the live non-null DIB pointer from `CreateDIBSection`, valid
        // for exactly `cap_w * cap_h * 4` bytes until `Drop` deletes `bitmap`; `&mut self`
        // guarantees unique access for the returned lifetime and `u8` needs no stronger align.
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        // SAFETY: `mem_dc` and `bitmap` are live GDI handles created and owned by
        // `DibSurface::create` (not selected/deleted elsewhere); `old_bitmap` is the object that
        // was selected before `bitmap`, restored here without deletion. Restoring before
        // `DeleteObject(bitmap)` avoids deleting a selected object; `DeleteDC` frees `mem_dc`.
        unsafe {
            if !self.old_bitmap.is_null() {
                SelectObject(self.mem_dc, self.old_bitmap);
            }
            DeleteObject(self.bitmap as *mut _);
            DeleteDC(self.mem_dc);
        }
    }
}

/// Reusable `WS_EX_LAYERED` window + capacity-bucketed DIB section for atomic floating-zoom commits.
pub(crate) struct ZoomStageWindow {
    hwnd: HWND,
    surface: Option<DibSurface>,
    last_w: u32,
    last_h: u32,
    visible: bool,
}

impl ZoomStageWindow {
    pub(crate) fn new() -> Option<Self> {
        let class_w = wide(ZOOM_STAGE_CLASS);
        // SAFETY: `class_w` is a live NUL-terminated UTF-16 buffer until the block returns, and
        // `wc` is a zeroed-then-filled WNDCLASSEXW whose class-name pointer and `WNDPROC` match
        // its `cbSize` and stay valid for the call. `GetModuleHandleW(NULL)` returns this
        // process's HINSTANCE; null create args are documented optionals. The `CreateWindowExW`
        // HWND is checked for null before use; `ZoomStageWindow` holds raw HWNDs (so `!Send`),
        // keeping creation and Drop's `DestroyWindow` on the creating UI thread.
        unsafe {
            let hinstance = winapi::um::libloaderapi::GetModuleHandleW(std::ptr::null());
            REGISTER_CLASS.call_once(|| {
                let mut wc: WNDCLASSEXW = std::mem::zeroed();
                wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
                wc.style = CS_DBLCLKS;
                wc.lpfnWndProc = Some(zoom_stage_wndproc);
                wc.hInstance = hinstance;
                wc.lpszClassName = class_w.as_ptr();
                wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
                RegisterClassExW(&wc);
            });

            // No WS_EX_TRANSPARENT: opaque pixels intercept wheel & click events directly.
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_w.as_ptr(),
                class_w.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return None;
            }
            crate::windows_env::disable_window_transitions(hwnd);
            Some(Self {
                hwnd,
                surface: None,
                last_w: 0,
                last_h: 0,
                visible: false,
            })
        }
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    /// Places `zoom_hwnd` immediately above `main_hwnd` in Z-order (preserving topmost if set).
    pub(crate) fn place_above(&self, main_hwnd: HWND) {
        if self.hwnd.is_null() || main_hwnd.is_null() {
            return;
        }
        // SAFETY: both HWNDs were checked non-null and are live windows used on the UI thread.
        // `GetWindowLongPtrW`/`GetWindow` accept any live HWND and may return null
        // (checked/handled); `SetWindowPos` with NOMOVE|NOSIZE|NOACTIVATE ignores x/y/cx/cy, and
        // `insert_after` is HWND_NOTOPMOST/HWND_TOPMOST/HWND_TOP or a live `GetWindow` result.
        unsafe {
            let main_topmost =
                (GetWindowLongPtrW(main_hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST as isize) != 0;
            let self_topmost =
                (GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST as isize) != 0;
            if !main_topmost && self_topmost {
                // Demote out of topmost band first; HWND_TOP alone does not clear WS_EX_TOPMOST.
                SetWindowPos(
                    self.hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let insert_after = if main_topmost {
                HWND_TOPMOST
            } else {
                let prev = GetWindow(main_hwnd, GW_HWNDPREV);
                if prev.is_null() || prev == self.hwnd {
                    HWND_TOP
                } else {
                    prev
                }
            };
            SetWindowPos(
                self.hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// Ensures DIB capacity covers `(width, height)`, calls `paint(dst_bgra, dst_stride_pixels)`
    /// to fill premultiplied BGRA in `(0..width, 0..height)`, then commits position, size, and
    /// pixels atomically via `UpdateLayeredWindow`.
    pub(crate) fn commit(
        &mut self,
        left: i32,
        top: i32,
        width: u32,
        height: u32,
        paint: impl FnOnce(&mut [u8], usize),
    ) -> bool {
        if self.hwnd.is_null() || width == 0 || height == 0 {
            return false;
        }
        let needs_alloc = self
            .surface
            .as_ref()
            .is_none_or(|s| s.cap_w < width || s.cap_h < height);
        if needs_alloc {
            let (cur_w, cur_h) = self.surface.as_ref().map_or((0, 0), |s| (s.cap_w, s.cap_h));
            let new_cap_w = cur_w.max(dib_capacity_bucket(width));
            let new_cap_h = cur_h.max(dib_capacity_bucket(height));
            self.surface = DibSurface::create(new_cap_w, new_cap_h);
        }
        let Some(surface) = self.surface.as_mut() else {
            return false;
        };
        self.last_w = width;
        self.last_h = height;

        let stride_pixels = surface.cap_w as usize;
        paint(surface.as_slice_mut(), stride_pixels);

        self.present(left, top, width, height)
    }

    /// Re-presents the DIB already painted for the same `(width, height)` at `(left, top)`
    /// without repainting: a pure window move skips the CPU resample and only pays
    /// `UpdateLayeredWindow`. Returns `false` if no surface or the size differs from the last
    /// commit.
    pub(crate) fn reposition(&mut self, left: i32, top: i32, width: u32, height: u32) -> bool {
        if self.hwnd.is_null() || width == 0 || height == 0 {
            return false;
        }
        if self.surface.is_none() || self.last_w != width || self.last_h != height {
            return false;
        }
        self.present(left, top, width, height)
    }

    fn present(&mut self, left: i32, top: i32, width: u32, height: u32) -> bool {
        let Some(surface) = self.surface.as_ref() else {
            return false;
        };

        let mut dst_pt = POINT { x: left, y: top };
        let mut size = SIZE {
            cx: width as i32,
            cy: height as i32,
        };
        let mut src_pt = POINT { x: 0, y: 0 };
        let mut blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA,
        };

        // SAFETY: `self.hwnd` is the live WS_EX_LAYERED window owned by `self` (callers checked
        // non-null), and `surface.mem_dc` is a compatible DC with a live top-down 32bpp DIB
        // selected. `dst_pt`/`size`/`src_pt`/`blend` are initialized stack structs alive for the
        // call; width/height are positive and within `surface`'s cap_w/cap_h (`commit` allocates
        // them, `reposition` requires matching last_w/last_h). `ShowWindow` uses the same live
        // HWND with a valid show command.
        unsafe {
            let ok = UpdateLayeredWindow(
                self.hwnd,
                std::ptr::null_mut(),
                &mut dst_pt,
                &mut size,
                surface.mem_dc,
                &mut src_pt,
                0,
                &mut blend,
                ULW_ALPHA,
            ) != 0;
            if ok && !self.visible {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            ok
        }
    }

    pub(crate) fn hide(&mut self) {
        if !self.hwnd.is_null() && self.visible {
            // SAFETY: `self.hwnd` is a live window owned by `self` (checked non-null) and
            // `ShowWindow(SW_HIDE)` is valid on any live HWND on its owning UI thread.
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
        // Reclaim DIB capacity when idle if cap area > max(4x last used area, 512x512 px).
        if let Some(surface) = self.surface.as_ref() {
            let cap_area = u64::from(surface.cap_w).saturating_mul(u64::from(surface.cap_h));
            let used_area = u64::from(self.last_w).saturating_mul(u64::from(self.last_h));
            if cap_area > used_area.saturating_mul(4).max(512 * 512) {
                self.surface = None;
            }
        }
    }
}

impl Drop for ZoomStageWindow {
    fn drop(&mut self) {
        self.hide();
        self.surface = None;
        if !self.hwnd.is_null() {
            // SAFETY: `self.hwnd` is the live HWND created in `new`, exclusively owned here;
            // `ZoomStageWindow` is !Send so this `Drop` runs on the creating UI thread, and the
            // field is nulled immediately after so it is destroyed once.
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = std::ptr::null_mut();
        }
    }
}

/// Places `main_hwnd` directly underneath `zoom_hwnd` at `(left, top, width, height)` without
/// activating; a null `zoom_hwnd` behaves as `HWND_TOP`.
pub(crate) fn place_main_under_stage(
    main_hwnd: HWND,
    zoom_hwnd: HWND,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> bool {
    if main_hwnd.is_null() || width <= 0 || height <= 0 {
        return false;
    }
    // SAFETY: `main_hwnd` is non-null (checked) and width/height are positive; a null
    // `zoom_hwnd` is allowed (= HWND_TOP), otherwise it is the live stage HWND. Both are
    // app windows driven from the UI thread; `SWP_NOACTIVATE` keeps focus unchanged.
    unsafe {
        SetWindowPos(
            main_hwnd,
            zoom_hwnd,
            left,
            top,
            width,
            height,
            SWP_NOACTIVATE,
        ) != 0
    }
}

pub(crate) fn client_size(hwnd: HWND) -> Option<(i32, i32)> {
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: `hwnd` was checked non-null and `rect` is a live zeroed stack `RECT`; the call
    // writes it on success, and the non-zero return is checked before reading fields.
    unsafe {
        let mut rect: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut rect) == 0 {
            return None;
        }
        Some((rect.right - rect.left, rect.bottom - rect.top))
    }
}

pub(crate) fn dwm_flush() {
    // SAFETY: `DwmFlush` takes no arguments or handles; an unavailable composition returns an
    // error HRESULT which is ignored.
    unsafe {
        winapi::um::dwmapi::DwmFlush();
    }
}

/// Returns DWM's monotonically increasing desktop composition refresh counter (`cRefresh`),
/// or `None` if DWM composition timing is unavailable.
pub(crate) fn dwm_composition_refresh_count() -> Option<u64> {
    // SAFETY: `DWM_TIMING_INFO` is a POD struct and all-zero is valid before `cbSize` is set;
    // `DwmGetCompositionTimingInfo(NULL, &mut info)` targets desktop composition with a valid
    // writable out pointer, and `cRefresh` is read only when the returned HRESULT >= 0.
    unsafe {
        let mut info: winapi::um::dwmapi::DWM_TIMING_INFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<winapi::um::dwmapi::DWM_TIMING_INFO>() as u32;
        if winapi::um::dwmapi::DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut info) >= 0 {
            Some(info.cRefresh)
        } else {
            None
        }
    }
}

pub(crate) fn ensure_foreground(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: `hwnd` was checked non-null and is a live window used on the UI thread. Both
    // calls take only an HWND (or none) and `SetForegroundWindow`'s BOOL result is intentionally
    // ignored; the OS may refuse focus, which is not UB.
    unsafe {
        if GetForegroundWindow() != hwnd {
            SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disarm_preserving_mouse_events_retains_clicks_queued_during_reveal() {
        set_zoom_capture_armed(true, false);
        push_mouse_event(
            ZoomStageMouseEvent::SecondaryDown {
                screen_pt: (320, 240),
                modifiers: ZoomStageModifiers::default(),
            },
            false,
        );
        push_mouse_event(
            ZoomStageMouseEvent::SecondaryUp {
                screen_pt: (320, 240),
                modifiers: ZoomStageModifiers::default(),
            },
            false,
        );

        disarm_zoom_capture_preserving_mouse_events();
        assert!(!is_zoom_capture_armed());

        let drained = drain_mouse_events();
        assert_eq!(drained.len(), 2);
        assert!(matches!(
            drained[0],
            ZoomStageMouseEvent::SecondaryDown {
                screen_pt: (320, 240),
                ..
            }
        ));
        assert!(matches!(
            drained[1],
            ZoomStageMouseEvent::SecondaryUp {
                screen_pt: (320, 240),
                ..
            }
        ));
        assert!(drain_mouse_events().is_empty());
    }

    #[test]
    fn dib_capacity_bucket_rounds_to_256px_multiples() {
        assert_eq!(dib_capacity_bucket(1), 256);
        assert_eq!(dib_capacity_bucket(256), 256);
        assert_eq!(dib_capacity_bucket(257), 512);
        assert_eq!(dib_capacity_bucket(1440), 1536);
        assert_eq!(dib_capacity_bucket(1920), 2048);
    }
}
